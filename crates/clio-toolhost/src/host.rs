//! Host mode: the tools act on the person's real machine (`/`), never on Clio's own folders
//! (`control`). Every change of a file is copied first (`changes.jsonl`, undone by `undo`), and
//! every command or change leaves a line in the action log before it runs and another after.

use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use clio_node::{Action, HostJail, HostJob, Launcher, Limits};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::ask::HostRules;
use crate::judge::Agent;
use crate::{Approved, Request, ToolHost, ops};

pub struct HostCfg {
    /// Relative paths are taken from here, and commands start here.
    pub home: PathBuf,
    /// `Dirs.data/host`: the action log and the pending actions.
    pub state: PathBuf,
    /// Clio's own folders: the file tools refuse them and commands see them empty.
    pub control: Vec<PathBuf>,
    /// The factory list plus the person's `host.json`; `control` is added to it here.
    pub rules: HostRules,
    /// The run id, for the log.
    pub run: String,
    /// `None`: `HostJail::detect` (it tries `sudo`). Tests pick `Bwrap`, which never does.
    pub launcher: Option<Launcher>,
    /// Clio's ssh agent (S-75): a line that is nothing but ssh or git reaches the person's hosts
    /// through it. `None`: no line gets it, and the walls are as they were.
    pub ssh: Option<crate::ssh::SshCfg>,
}

pub(crate) struct Host {
    pub(crate) cfg: HostCfg,
    /// Only when the launcher passed its self-test: otherwise there is no `exec`.
    pub(crate) jail: Option<HostJail>,
}

pub(crate) const CONTROL: &str = "that belongs to Clio: only the person touches it";
/// Tools that change something: they are logged, and set aside when the list says so.
pub(crate) const LOGGED: [&str; 3] = ["exec", "fs_write", "fs_mkdir"];
/// The longest time limit a command may ask for; without one it has none.
pub(crate) const MAX_TIMEOUT_SECS: u64 = 3600;
/// Where a run keeps the folders its commands cloned into (S-77), and how many at most.
const CLONES: &str = "clones.txt";
const MAX_CLONES: usize = 64;

/// Clio's programs where the installer puts them: shown read-only in a command's jail, which may
/// run them and never change them (S-72).
pub(crate) fn programs(home: &Path) -> Vec<PathBuf> {
    ["clio", "clio-vault", "clio-memory"]
        .iter()
        .map(|n| home.join(".local/bin").join(n))
        .collect()
}

/// What a command's jail closes of the home's walls (S-74, S-75, S-76), and how it runs.
pub(crate) struct JobWalls {
    /// The credential stores (and daemons' sockets) it sees empty, and under bwrap the system's
    /// ssh drop-ins (`walls::UNMAPPED`): added to the masks.
    pub(crate) hidden: Vec<PathBuf>,
    /// Clio's programs and the other agents' homes it sees read-only, and the filter socket of
    /// Clio's ssh agent for a line it serves: added to the shows.
    pub(crate) read_only: Vec<PathBuf>,
    /// `false` for a client's line: no login files, the system's `PATH`.
    pub(crate) login: bool,
    /// What its command runs after: for a client's line, its `PATH`, (a credential client's)
    /// `walls::CRED_ENV` and (Docker's) `docker::exports`.
    pub(crate) prefix: String,
    /// It was nothing but clients: its stores were opened.
    pub(crate) pure: bool,
    /// `SSH_AUTH_SOCK` for a line Clio's ssh agent serves.
    pub(crate) env: Vec<(String, String)>,
    /// Clio's stand-in for `~/.ssh`, bound read-only at the passwd home's `.ssh`.
    pub(crate) binds: Vec<(PathBuf, PathBuf)>,
    /// A line that is nothing but ssh or git, with Clio's agent set up: what `ssh::refresh` gave.
    pub(crate) ssh: Option<Result<crate::ssh::Ready, String>>,
    /// Every row of the table, there or not, and Clio's folders: the folders that hold them stay
    /// where they are for the whole job, a wall that appears while it runs too.
    pub(crate) holds: Vec<PathBuf>,
    /// It opens a walled file of the home: the session's background commands stop before it.
    pub(crate) opens_a_file: bool,
    /// The folders of the home that hold a walled file, but those this line keeps as they are:
    /// read-only views in its jail.
    pub(crate) views: Vec<PathBuf>,
}

impl ToolHost {
    /// The walls of `command`'s jail: every row closed but those its own clients open (a line
    /// that is nothing but them, `walls::line`) and, when the person approved this very command
    /// (`approved`), those it names (S-74's `~/.agents` among them). A review, a round and a
    /// subagent never have one opened. With Clio's ssh agent (`HostCfg.ssh`) the person's
    /// `~/.ssh` is hidden from every line, and a line that is nothing but ssh or git gets the
    /// agent's filter socket and its stand-in `~/.ssh` (S-75).
    pub(crate) fn job_walls(&self, h: &Host, command: &str, approved: bool) -> JobWalls {
        crate::walls::fill_missing(&h.cfg.home);
        let line = if self.review || self.unattended || self.child.is_some() {
            None
        } else {
            crate::walls::line_trusting(command, &h.cfg.home, true, &self.system_path)
        };
        let named = if approved {
            h.cfg.rules.named_walls(command)
        } else {
            vec![]
        };
        let keys = line.as_ref().map(|l| l.keys.clone()).unwrap_or_default();
        let (mut hidden, mut read_only) = crate::walls::closed(&h.cfg.home, &keys, &named);
        // Not there now: the launcher skips them; outside a view the job stops when one is made.
        hidden.extend(crate::walls::missing(&h.cfg.home, &keys, &named));
        let launcher = h.jail.as_ref().map(HostJail::launcher);
        hidden.extend(crate::walls::unmapped(launcher, crate::walls::UNMAPPED));
        let cred = line.as_ref().is_some_and(|l| l.cred);
        let (mut env, mut binds, mut ssh, mut agent_keys) =
            (Vec::new(), Vec::new(), None, Vec::new());
        // The person's browser profiles are walled (empty, read-only) and Chrome dies at start
        // without a profile it can write (`--user-data-dir` does not move its crash database):
        // Chrome, Chromium and Brave keep theirs here. A review's `/tmp` is its own.
        env.push((
            "CHROME_CONFIG_HOME".to_owned(),
            if self.review || self.unattended {
                "/tmp/clio-chrome".to_owned()
            } else {
                h.cfg
                    .home
                    .join(".cache/clio-chrome")
                    .to_string_lossy()
                    .into_owned()
            },
        ));
        if let Some(cfg) = &h.cfg.ssh {
            // The person's own `~/.ssh` is no command's: at most Clio's stand-in shows there.
            for d in [Some(h.cfg.home.join(".ssh")), crate::ssh::jail_ssh_dir()]
                .into_iter()
                .flatten()
                .filter_map(|d| d.canonicalize().ok())
            {
                if !hidden.contains(&d) {
                    hidden.push(d);
                }
            }
            if keys.iter().any(|k| matches!(*k, "ssh" | "git")) {
                let r = crate::ssh::refresh(cfg, &crate::ssh::destinations(command));
                if let Err(why) = &r {
                    crate::ssh::log(cfg, "no agent", why);
                }
                if let Ok(ready) = &r {
                    env.push((
                        "SSH_AUTH_SOCK".to_owned(),
                        ready.socket.to_string_lossy().into_owned(),
                    ));
                    read_only.push(ready.socket.clone());
                    binds.extend(ready.mount.clone().map(|m| (ready.jail.clone(), m)));
                }
                ssh = Some(r);
            }
            // The identity files the agent uses, wherever they lie, as `~/.ssh` is: hidden where
            // they lead now and where they led when it took them; one not there now hidden when
            // it is made (the launcher skips it, and its folder is a view below).
            for k in crate::ssh::agent_keys(cfg) {
                let p = match k.canonicalize() {
                    Ok(c) => c,
                    Err(_) if k.symlink_metadata().is_err() => k,
                    Err(_) => continue,
                };
                if !hidden.iter().any(|d| p.starts_with(d)) {
                    hidden.push(p.clone());
                    agent_keys.push(p);
                }
            }
        }
        let opens_a_file = crate::walls::opens_a_file(&h.cfg.home, &keys, &named);
        let read_only = [programs(&h.cfg.home), read_only].concat();
        let mut views = crate::walls::views(
            &h.cfg.home,
            &[&h.cfg.control[..], &hidden, &read_only].concat(),
            &keys,
            &named,
        );
        // Each agent key's folder too, as a file row's, but `/` or a folder every user shares.
        views.extend(
            agent_keys
                .iter()
                .filter_map(|k| k.parent()?.canonicalize().ok())
                .filter(|d| {
                    d.parent().is_some()
                        && d.metadata()
                            .is_ok_and(|m| m.permissions().mode() & 0o1000 == 0)
                }),
        );
        views.sort();
        views.dedup();
        JobWalls {
            opens_a_file,
            views,
            hidden,
            read_only,
            login: line.is_none(),
            prefix: match &line {
                None => String::new(),
                Some(_) => {
                    format!(
                        "export PATH='{}'\n{}",
                        self.system_path
                            .iter()
                            .map(|d| d.to_string_lossy().replace('\'', "'\\''"))
                            .collect::<Vec<_>>()
                            .join(":"),
                        if cred { crate::walls::CRED_ENV } else { "" }
                    ) + &if keys.contains(&"docker") {
                        crate::docker::exports(&h.cfg.home)
                    } else {
                        String::new()
                    }
                }
            },
            pure: line.is_some(),
            env,
            binds,
            ssh,
            holds: crate::walls::WALLS
                .iter()
                .flat_map(|w| crate::walls::path_of(w, &h.cfg.home))
                .chain(h.cfg.control.iter().cloned())
                .chain(agent_keys)
                .collect(),
        }
    }

    /// The fixed words a failed line Clio's ssh agent served gets instead of `walls::HINT`, at
    /// most one: the agent was not ready; a passphrase key one of its hosts would use is locked
    /// (its box asked for, once per start, where the person can be asked) or waits for the
    /// agent's next start for that host; the host was not accepted. A key is named only when the
    /// host turned the agent's keys down, and only a key the line's own hosts would use.
    fn ssh_words(
        &self,
        (cfg, session, command): (&crate::ssh::SshCfg, &str, &str),
        ready: &Result<crate::ssh::Ready, String>,
        output: &str,
    ) -> Option<String> {
        let r = match ready {
            Err(why) => return Some(format!("{} {why}", crate::ssh::NO_AGENT)),
            Ok(r) => r,
        };
        let low = output.to_lowercase();
        let denied = low.contains("permission denied (publickey");
        let (locked, waiting) = if denied {
            crate::ssh::held_back(cfg, &crate::ssh::destinations(command))
        } else {
            (vec![], vec![])
        };
        if !locked.is_empty() {
            let asked = self.secrets.as_ref().is_some_and(|s| {
                for k in &locked {
                    let _ = crate::pending::request_ssh_unlock(
                        &s.state,
                        (&s.run, session),
                        k,
                        r.start_ms,
                    );
                }
                // Said only while each box waits: one answered already is not asked again.
                let items = crate::pending::list(&s.state);
                locked.iter().all(|k| {
                    items.iter().any(|p| {
                        p.tool == crate::ssh::UNLOCK_TOOL
                            && p.state == crate::pending::State::Waiting
                            && p.args["key"] == *k.to_string_lossy()
                            && p.args["start"] == r.start_ms
                    })
                })
            });
            let keys: Vec<_> = locked.iter().map(|k| k.display().to_string()).collect();
            crate::ssh::log(cfg, "key locked", &keys.join(", "));
            return Some(
                if asked {
                    crate::ssh::LOCKED_ASKED
                } else {
                    crate::ssh::LOCKED_RELOAD
                }
                .to_owned(),
            );
        }
        let hosts = crate::ssh::destinations(command).join(", ");
        if !waiting.is_empty() {
            crate::ssh::log(cfg, "waits for the next start", &hosts);
            return Some(crate::ssh::WAITS_RESTART.to_owned());
        }
        let refused = denied || low.contains("host key verification failed");
        if refused {
            crate::ssh::log(cfg, "host turned the key down or not accepted", &hosts);
        }
        refused.then(|| crate::ssh::NOT_ACCEPTED.to_owned())
    }
}

/// `~/.agents/skills`, empty and private, when it does not exist: a host-mode session starts
/// with it, so the jail's read-only `~/.agents` is there and no command makes it first (S-74).
/// An empty one changes nothing for the agents that read it.
pub(crate) fn ensure_agents(home: &Path) {
    use std::os::unix::fs::DirBuilderExt;
    let _ = fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home.join(".agents/skills"));
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn sha256(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// Every dot-named entry in scope `s`'s folders, each hidden whole from its commands. A folder
/// too large to look through (past the write folders' limits) is no command's: none runs.
fn scope_dots(s: &crate::scope::Scope) -> Result<Vec<PathBuf>, String> {
    let mut dots = Vec::new();
    for f in s.reads.iter().chain(&s.writes).filter(|f| f.is_dir()) {
        dots.extend(crate::services::dot_names(f).map_err(|why| {
            format!(
                "{}: no command runs while {} may hold a name that starts with a dot not hidden from it ({why}); the file tools still read and write its notes",
                crate::scope::OUTSIDE,
                f.display()
            )
        })?);
    }
    Ok(dots)
}

/// Where `p` really lands: canonical, or for a path that does not exist yet, its longest existing
/// ancestor made canonical plus the rest. So neither a link nor `..` hides it. `None`: a dangling
/// link or a `..` past what exists.
pub(crate) fn real(p: &Path) -> Option<PathBuf> {
    let (mut base, mut tail) = (p.to_path_buf(), Vec::new());
    loop {
        if let Ok(c) = base.canonicalize() {
            return Some(tail.iter().rev().fold(c, |acc, n| acc.join(n)));
        }
        if fs::symlink_metadata(&base).is_ok_and(|m| m.is_symlink()) {
            return None;
        }
        tail.push(base.file_name()?.to_owned());
        base.pop();
    }
}

impl Host {
    pub(crate) fn new(mut cfg: HostCfg, scratch: &Path, exec: bool) -> (Self, Result<(), String>) {
        ensure_agents(&cfg.home);
        // Clio's ssh agent's folder is Clio's (its own socket hands out keys): masked in every
        // jail, wherever it is, and only its filter socket shown, to a line it serves.
        cfg.control.extend(cfg.ssh.as_ref().map(|s| s.dir.clone()));
        // Both spellings: a folder made later is still caught by the one given.
        let mut control = cfg.control.clone();
        control.extend(cfg.control.iter().filter_map(|c| c.canonicalize().ok()));
        control.dedup();
        cfg.rules = cfg.rules.with_control(&cfg.home, &control);
        // With Clio's agent, the passwd home's `.ssh` (`SshCfg.home`) is the person's too.
        if let Some(s) = &cfg.ssh {
            cfg.rules = cfg.rules.with_ssh_dir(&s.home.join(".ssh"));
        }
        cfg.control = control;
        let jail = if exec {
            cfg.launcher
                .map_or_else(HostJail::detect, HostJail::with)
                .and_then(|j| j.self_test(scratch).map(|()| j))
        } else {
            Err("the jail is switched off".to_owned())
        };
        let status = jail.as_ref().map(|_| ()).map_err(Clone::clone);
        // Clio's agent reads the person's ssh config under this same launcher, Clio's folders
        // hidden there; with no launcher it reads nothing (S-75). And `~/.ssh` exists (empty,
        // 0700, made here on the person's side when it was missing), so every line's wall hides
        // it: no command can make one for the next build to read.
        if let Some(s) = &mut cfg.ssh {
            let dot = s.home.join(".ssh");
            if fs::symlink_metadata(&dot).is_err() {
                let _ = fs::DirBuilder::new().mode(0o700).create(&dot);
            }
            // Where it really is, seen before any command runs (a refusal stands for every
            // line, `ssh::check_home`); and no copy left by a build cut short.
            let _ = crate::ssh::check_home(s);
            crate::ssh::clear_left_copies(s);
            s.jail = jail.as_ref().ok().cloned();
            s.control.clone_from(&cfg.control);
        }
        (
            Self {
                cfg,
                jail: jail.ok(),
            },
            status,
        )
    }

    /// The rules, with each identity file Clio's ssh agent uses as the `~/.ssh` row (S-75).
    pub(crate) fn rules(&self) -> std::borrow::Cow<'_, crate::ask::HostRules> {
        let keys = self
            .cfg
            .ssh
            .as_ref()
            .map(crate::ssh::agent_keys)
            .unwrap_or_default();
        if keys.is_empty() {
            return std::borrow::Cow::Borrowed(&self.cfg.rules);
        }
        std::borrow::Cow::Owned(
            keys.iter()
                .fold(self.cfg.rules.clone(), |r, k| r.with_ssh_dir(k)),
        )
    }

    /// The real path of a file tool's `path`, unless it is Clio's: `Err((rule, why))`.
    pub(crate) fn path(&self, raw: &str) -> Result<PathBuf, (&'static str, String)> {
        let p = real(Path::new(raw)).ok_or(("host/path", format!("cannot resolve {raw:?}")))?;
        if self.cfg.control.iter().any(|c| p.starts_with(c)) {
            return Err(("host/control", CONTROL.into()));
        }
        Ok(p)
    }

    /// One line of `actions.jsonl` (0600). An `Err` before an action means it must not run.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn log(
        &self,
        session: &str,
        tool: &str,
        what: &str,
        network: bool,
        outcome: &str,
        rule: &str,
        exit_code: Option<i64>,
    ) -> std::io::Result<()> {
        log_line(
            &self.cfg.state,
            &self.cfg.run,
            session,
            tool,
            what,
            network,
            outcome,
            rule,
            exit_code,
        )
    }
}

/// `Host::log` without the host: a background command writes its last line from its own thread.
#[allow(clippy::too_many_arguments)]
pub fn log_line(
    state: &Path,
    run: &str,
    session: &str,
    tool: &str,
    what: &str,
    network: bool,
    outcome: &str,
    rule: &str,
    exit_code: Option<i64>,
) -> std::io::Result<()> {
    private_dir(state)?;
    let mut line = json!({
        "at_ms": now_ms(),
        "run": run,
        "session": session,
        "tool": tool,
        "what": what,
        "network": network,
        "outcome": outcome,
        "rule": rule,
        "exit_code": exit_code,
    })
    .to_string();
    line.push('\n');
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(state.join("actions.jsonl"))?
        .write_all(line.as_bytes())?;
    CALL.with_borrow_mut(|(of, left)| *left |= of == tool);
    Ok(())
}

thread_local! {
    /// The tool of the call this thread answers, and whether the log has a line of it. A call is
    /// answered on one thread, so another call's lines, or a background command's, never count;
    /// nor do the judge's own, under another tool's name.
    static CALL: RefCell<(String, bool)> = const { RefCell::new((String::new(), false)) };
}

/// A call of `tool` begins on this thread: `left_a_line` says then whether it left its line.
pub(crate) fn call_begins(tool: &str) {
    CALL.set((tool.to_owned(), false));
}

pub(crate) fn left_a_line() -> bool {
    CALL.with_borrow(|(_, left)| *left)
}

/// A folder of Clio's data, 0700 whatever the umask, and closed again if an older version left it
/// open (S-23).
pub(crate) fn private_dir(d: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(d)?;
    if fs::metadata(d)?.permissions().mode() & 0o7777 != 0o700 {
        fs::set_permissions(d, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// One line of `changes.jsonl`. `sha256` is what was written; `null` for a folder.
#[derive(Serialize, Deserialize)]
struct Change {
    seq: u64,
    path: PathBuf,
    backup: Option<PathBuf>,
    mode: Option<u32>,
    sha256: Option<String>,
    at_ms: i64,
}

/// The run's journal lock (`changes.lock`, beside `changes.jsonl`): whoever appends to the journal
/// (a change recorded by the tool host or by `clio approve`, a child's journal folded) or sets it
/// aside (`undo`) holds it, so no two number their lines, or their copies, alike.
fn journal_lock(run_dir: &Path) -> std::io::Result<fs::File> {
    private_dir(run_dir)?;
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(run_dir.join("changes.lock"))?;
    rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive)?;
    Ok(f)
}

/// Copy before change: the folders a write or mkdir will create, and the file it will replace.
fn record_change(run_dir: &Path, path: &Path, content: Option<&[u8]>) -> std::io::Result<()> {
    let _held = journal_lock(run_dir)?;
    let log = run_dir.join("changes.jsonl");
    let first = fs::read_to_string(&log).map_or(0, |t| t.lines().count() as u64);
    let dir = if content.is_some() {
        path.parent()
    } else {
        Some(path)
    };
    let mut new: Vec<PathBuf> = dir
        .into_iter()
        .flat_map(Path::ancestors)
        .take_while(|d| fs::symlink_metadata(d).is_err())
        .map(Path::to_path_buf)
        .collect();
    new.reverse();
    let mut changes: Vec<Change> = new
        .into_iter()
        .map(|path| Change {
            seq: 0,
            path,
            backup: None,
            mode: None,
            sha256: None,
            at_ms: now_ms(),
        })
        .collect();
    if let Some(content) = content {
        let seq = first + changes.len() as u64;
        let (mut backup, mut mode) = (None, None);
        if let Ok(m) = fs::metadata(path) {
            let b = run_dir.join("backups").join(seq.to_string());
            private_dir(&run_dir.join("backups"))?;
            fs::copy(path, &b)?;
            // `copy` keeps the original's mode; the backup is the person's, the mode is in `mode`.
            fs::set_permissions(&b, fs::Permissions::from_mode(0o600))?;
            (backup, mode) = (Some(b), Some(m.permissions().mode() & 0o7777));
        }
        changes.push(Change {
            seq,
            path: path.to_path_buf(),
            backup,
            mode,
            sha256: Some(sha256(content)),
            at_ms: now_ms(),
        });
    }
    let mut lines = String::new();
    for (c, seq) in changes.iter_mut().zip(first..) {
        c.seq = seq;
        lines.push_str(&serde_json::to_string(c).map_err(std::io::Error::other)?);
        lines.push('\n');
    }
    if lines.is_empty() {
        return Ok(());
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(log)?
        .write_all(lines.as_bytes())
}

/// Undoes a host session's file changes, last first: a replaced file gets its content and mode
/// back, a new file and a new empty folder go. A file that changed after Clio wrote it (its
/// `sha256` is no longer the written one) is left as it is. Returns, for the person, what was done
/// and what was not; empty when there is nothing (left) to undo. The journal is then set aside
/// as `changes.undone.jsonl`, so a second undo does not go over it again.
pub fn undo(run_dir: &Path) -> Result<Vec<String>, String> {
    undo_since(run_dir, i64::MIN)
}

/// `undo`, only of the changes recorded at `since_ms` or later (the chat's rewind to before one
/// of the person's messages): those go to `changes.undone.jsonl`, the earlier ones stay in the
/// journal for a later `undo`.
pub fn undo_since(run_dir: &Path, since_ms: i64) -> Result<Vec<String>, String> {
    let journal = run_dir.join("changes.jsonl");
    if !journal.exists() {
        return Ok(vec![]);
    }
    let _held = journal_lock(run_dir).map_err(|e| format!("changes.lock: {e}"))?;
    let text = match fs::read_to_string(&journal) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(format!("changes.jsonl: {e}")),
    };
    let mut lines = Vec::new();
    for line in text.lines() {
        let c: Change = serde_json::from_str(line).map_err(|e| format!("changes.jsonl: {e}"))?;
        lines.push((line, c));
    }
    let (undone, kept): (Vec<_>, Vec<_>) =
        lines.into_iter().partition(|(_, c)| c.at_ms >= since_ms);
    if undone.is_empty() {
        return Ok(vec![]);
    }
    let mut said = Vec::new();
    for (_, c) in undone.iter().rev() {
        let p = c.path.display();
        let Some(written) = &c.sha256 else {
            if c.path.is_dir() {
                said.push(match fs::remove_dir(&c.path) {
                    Ok(()) => format!("deleted the folder {p}"),
                    Err(_) => format!("left the folder {p} alone: it is not empty"),
                });
            }
            continue;
        };
        let Ok(now) = fs::read(&c.path) else {
            continue; // already gone: nothing to give back over
        };
        if sha256(&now) != *written {
            said.push(format!("left {p} alone: it changed afterwards"));
            continue;
        }
        let done = match (&c.backup, c.mode) {
            (Some(b), Some(mode)) => restore(b, &c.path, mode).map(|warn| match warn {
                None => format!("restored {p}"),
                Some(e) => {
                    format!("restored {p}, but its mode {mode:o} could not be given back: {e}")
                }
            }),
            _ => fs::remove_file(&c.path).map(|()| format!("deleted {p}")),
        };
        said.push(done.unwrap_or_else(|e| format!("could not undo {p}: {e}")));
    }
    let set_aside = run_dir.join("changes.undone.jsonl");
    if kept.is_empty() {
        fs::rename(&journal, &set_aside).map_err(|e| format!("changes.jsonl: {e}"))?;
        return Ok(said);
    }
    let join = |v: &[(&str, Change)]| v.iter().map(|(l, _)| format!("{l}\n")).collect::<String>();
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&set_aside)
        .and_then(|mut f| f.write_all(join(&undone).as_bytes()))
        .map_err(|e| format!("changes.undone.jsonl: {e}"))?;
    // The journal is replaced whole: a reader never sees half of it.
    let tmp = run_dir.join("changes.jsonl.tmp");
    fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(join(&kept).as_bytes()))
        .and_then(|()| fs::rename(&tmp, &journal))
        .map_err(|e| format!("changes.jsonl: {e}"))?;
    Ok(said)
}

/// For each time in `since_ms`, how many files the journal changed at that time or later (what
/// `undo_since` would take back), counted once each.
pub fn files_since(run_dir: &Path, since_ms: &[i64]) -> Vec<usize> {
    let changes: Vec<Change> = fs::read_to_string(run_dir.join("changes.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    since_ms
        .iter()
        .map(|t| {
            changes
                .iter()
                .filter(|c| c.at_ms >= *t && c.sha256.is_some())
                .map(|c| &c.path)
                .collect::<std::collections::HashSet<_>>()
                .len()
        })
        .collect()
}

/// A writing subagent's changes become its parent's (S-73): the child's journal (`from`, its
/// tool host's run folder) is appended to the parent's (`into`) in order, each line renumbered
/// after the parent's last and its copy moved to the parent's `backups/` under the new number, so
/// `undo` takes the run's changes back as one sequence and no two copies share a number. The
/// child's journal is then set aside as `changes.folded.jsonl`. Under the run's journal lock.
/// Nothing to fold: `Ok(0)`.
///
/// A fold that was cut (Clio killed) is finished by the next one: a copy whose source is gone and
/// whose target is there was moved; lines already at the end of the parent's journal are not
/// appended twice.
pub fn fold_journal(from: &Path, into: &Path) -> Result<usize, String> {
    let journal = from.join("changes.jsonl");
    let text = match fs::read_to_string(&journal) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("{}: {e}", journal.display())),
    };
    let _held = journal_lock(into).map_err(|e| format!("{}: {e}", into.display()))?;
    let child: Vec<Change> = text
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", journal.display()))?;
    let log = into.join("changes.jsonl");
    let parent: Vec<Change> = fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let same =
        |a: &Change, b: &Change| (&a.path, &a.sha256, a.at_ms) == (&b.path, &b.sha256, b.at_ms);
    // Appended already, by a fold cut before it set the child's journal aside.
    let done = parent.len() >= child.len()
        && parent[parent.len() - child.len()..]
            .iter()
            .zip(&child)
            .all(|(a, b)| same(a, b));
    let first = if done {
        parent.len() - child.len()
    } else {
        parent.len()
    } as u64;
    let mut lines = String::new();
    for (mut c, seq) in child.into_iter().zip(first..) {
        c.seq = seq;
        if let Some(b) = c.backup.take() {
            let to = into.join("backups").join(seq.to_string());
            private_dir(&into.join("backups")).map_err(|e| e.to_string())?;
            match fs::rename(&b, &to) {
                Ok(()) => {}
                // Moved by a fold that was cut.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && to.is_file() => {}
                Err(e) => return Err(format!("{}: {e}", b.display())),
            }
            c.backup = Some(to);
        }
        lines.push_str(&serde_json::to_string(&c).map_err(|e| e.to_string())?);
        lines.push('\n');
    }
    let n = lines.lines().count();
    if !done {
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&log)
            .and_then(|mut f| f.write_all(lines.as_bytes()))
            .map_err(|e| format!("{}: {e}", log.display()))?;
    }
    fs::rename(&journal, from.join("changes.folded.jsonl"))
        .map_err(|e| format!("{}: {e}", journal.display()))?;
    Ok(n)
}

/// Every child's journal of the run at `run` (`<run>/subagents/<n>/toolhost`) folded into the
/// run's (`<run>/toolhost`), in the children's order: called when a chat opens the run, before
/// its tool host starts (a child Clio could not fold when it ended, killed first, is folded
/// before the parent's next change), and by `clio undo`. What could not be folded, said; the
/// rest is folded anyway.
pub fn fold_children(run: &Path) -> Vec<String> {
    let mut children: Vec<(u64, PathBuf)> = fs::read_dir(run.join("subagents"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name().to_str()?.parse().ok()?, e.path())))
        .collect();
    children.sort();
    children
        .into_iter()
        .filter_map(|(n, dir)| {
            fold_journal(&dir.join("toolhost"), &run.join("toolhost"))
                .err()
                .map(|e| format!("subagent {n}'s changes could not be joined to the run's: {e}"))
        })
        .collect()
}

/// Gives `path` the content of `backup` in place (no `chmod` before it: `fs::copy` truncates,
/// then sets the mode, and on a file of another owner that `chmod` fails once it is empty), then
/// its saved `mode` if it differs. A mode that cannot be set comes back as the warning; the
/// content stays restored.
fn restore(backup: &Path, path: &Path, mode: u32) -> std::io::Result<Option<std::io::Error>> {
    fs::write(path, fs::read(backup)?)?;
    if fs::metadata(path)?.permissions().mode() & 0o7777 == mode {
        return Ok(None);
    }
    Ok(fs::set_permissions(path, fs::Permissions::from_mode(mode)).err())
}

impl ToolHost {
    /// An action already allowed (by the gateway, or by the person): logged before and after,
    /// copied before it changes a file, run, and the session marked by what it read. `path` is
    /// absolute and `real` its checked real location. Returns `(ok, content, data, external)`, or
    /// `Err` with the answer when it did not run because its line before could not be logged.
    pub(crate) fn host_run(
        &self,
        h: &Host,
        req: &Request,
        action_id: String,
        rule: &str,
        real: Option<&Path>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(bool, String, Value, bool), String> {
        let tool = req.tool.as_str();
        let args = req.args.as_object().cloned().unwrap_or_default();
        let command = args.get("command").and_then(Value::as_str).unwrap_or("");
        let network = args.get("network").and_then(Value::as_bool) == Some(true);
        let logged = LOGGED.contains(&tool);
        let what = self.clean(&match real {
            Some(r) => r.to_string_lossy().into_owned(),
            None => command.to_owned(),
        });
        // The person's own yes to this command, or bypass's in their place (only a `control` the
        // judge read clean names a wall, S-72): the walls it names open for it (S-74, S-75).
        let approved = matches!(rule, "host/approved" | "bypass/approved") && tool == "exec";
        if logged && let Err(e) = h.log(&req.session, tool, &what, network, "run", rule, None) {
            return Err(format!(
                "[toolhost] {tool} was not run: the action log cannot be written ({e})"
            ));
        }
        let ran = catch_unwind(AssertUnwindSafe(|| {
            self.host_effect(h, req, real, (action_id, approved), cancel)
        }))
        .unwrap_or_else(|_| Err("the tool panicked".into()));
        let (ok, content, data, external) = match ran {
            Ok(result) => self.present(req, &result),
            Err(e) => (
                false,
                format!("{tool} failed: {}", self.clean(&e)),
                Value::Null,
                false,
            ),
        };
        if logged {
            let code = data.get("exit_code").and_then(Value::as_i64);
            let end = if data.get("stopped") == Some(&Value::Bool(true)) {
                "stopped"
            } else {
                "done"
            };
            if let Err(e) = h.log(&req.session, tool, &what, network, end, rule, code) {
                eprintln!("clio-toolhost: the action log lost a line: {e}");
            }
        }
        let (foreign, agent) = match tool {
            "fs_read" | "fs_list" | "fs_glob" => real.map_or((false, false), |r| {
                let rules = &h.cfg.rules;
                let cloned = self.clones().iter().any(|c| r.starts_with(c));
                (rules.is_foreign(r) || cloned, rules.is_agent_file(r))
            }),
            "exec" => self.reads_outside(h, command),
            _ => (false, false),
        };
        let web = tool == "exec" && (network || h.cfg.rules.reaches_out(command));
        if web {
            self.mark(&req.session, "web");
        }
        if foreign || agent {
            self.mark(&req.session, "foreign");
        }
        if web || foreign || agent {
            self.judge_later_as(req, &what, Agent::of(agent, web || foreign));
        }
        Ok((ok, content, data, external))
    }

    /// What a command reads from outside besides the network (S-77): a foreign folder or logs,
    /// or a clone of this run (`foreign`); another agent's file (`agent`). A clone it makes
    /// counts from now on, for this very command too.
    pub(crate) fn reads_outside(&self, h: &Host, command: &str) -> (bool, bool) {
        let rules = &h.cfg.rules;
        self.add_clones(&rules.clone_dests(command));
        let foreign = rules.reads_foreign(command) || rules.reads_under(command, &self.clones());
        (foreign, rules.names_agent_file(command))
    }

    /// The folders this run's commands cloned into (S-77): `clones.txt` in the run folder, so a
    /// command the person approved (another tool host on the same folder) counts too.
    pub(crate) fn clones(&self) -> Vec<PathBuf> {
        fs::read_to_string(self.run_dir.join(CLONES))
            .map(|t| t.lines().map(PathBuf::from).collect())
            .unwrap_or_default()
    }

    /// Adds `dests` to `clones` (both spellings, when the folder is there), up to `MAX_CLONES`.
    fn add_clones(&self, dests: &[PathBuf]) {
        if dests.is_empty() {
            return;
        }
        let mut all = self.clones();
        for d in dests {
            all.push(d.clone());
            all.extend(d.canonicalize().ok());
        }
        all.sort();
        all.dedup();
        // shortcut: past MAX_CLONES a new clone is not kept (its files read as the person's);
        // keep the newest instead if a run ever clones that much.
        let lines: String = all
            .iter()
            .take(MAX_CLONES)
            .filter_map(|p| p.to_str().filter(|s| !s.contains('\n')))
            .map(|s| format!("{s}\n"))
            .collect();
        let saved = private_dir(&self.run_dir).and_then(|()| {
            fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(self.run_dir.join(CLONES))
                .and_then(|mut f| f.write_all(lines.as_bytes()))
        });
        if let Err(e) = saved {
            eprintln!("clio-toolhost: the clones of this run could not be kept: {e}");
        }
    }

    fn host_effect(
        &self,
        h: &Host,
        req: &Request,
        real: Option<&Path>,
        (action_id, approved): (String, bool),
        cancel: &dyn Fn() -> bool,
    ) -> Result<Value, String> {
        let tool = req.tool.as_str();
        let args = &req.args.as_object().cloned().unwrap_or_default();
        if tool == "exec" {
            let jail = h.jail.as_ref().ok_or("there is no host launcher")?;
            // The model decides: a limit when it gave one, none when it did not.
            let secs = args
                .get("timeout")
                .and_then(Value::as_u64)
                .map(|s| s.clamp(1, MAX_TIMEOUT_SECS));
            let stop = || cancel() || self.stopping.load(std::sync::atomic::Ordering::SeqCst);
            let command = args.get("command").and_then(Value::as_str).unwrap_or("");
            let walls = self.job_walls(h, command, approved);
            let stopped = if walls.opens_a_file {
                self.stop_for_walls(&req.session)?
            } else {
                String::new()
            };
            // An agent service's (S-78), in a service's jail: the home and the other roots
            // hidden but its scope's folders, shown read-only (it writes with the file tools
            // alone) with every dot-name in them hidden too (its file tools read none), not even
            // the agents' settings shown, from its first write folder, and no network.
            let (hidden, shows, cwd) = match &self.scope {
                Some(s) => (
                    std::iter::once(h.cfg.home.clone())
                        .chain(crate::services::HIDDEN_ROOTS.iter().map(PathBuf::from))
                        .chain(scope_dots(s)?)
                        .collect(),
                    s.reads.iter().chain(&s.writes).cloned().collect(),
                    s.writes
                        .iter()
                        .find(|w| w.is_dir())
                        .cloned()
                        .unwrap_or_else(|| PathBuf::from("/tmp")),
                ),
                None => (vec![], walls.read_only, h.cfg.home.clone()),
            };
            let job = HostJob {
                command: format!("{}{command}", walls.prefix),
                cwd,
                home: h.cfg.home.clone(),
                network: self.scope.is_none()
                    && args.get("network").and_then(Value::as_bool) == Some(true),
                timeout: secs.map(Duration::from_secs),
                max_output: Limits::default().max_output,
                masks: [h.cfg.control.clone(), walls.hidden, hidden].concat(),
                read_only: self.review || self.unattended || self.scope.is_some(),
                sockets: self.unattended,
                shows: [self.windows(), shows].concat(),
                login: walls.login,
                env: walls.env,
                binds: walls.binds,
                holds: walls.holds,
                views: walls.views,
            };
            let out = jail
                .run_until(&job, &stop)
                .map_err(|e| format!("{e}{stopped}"))?;
            let mut result = ops::exec_result(&out, secs);
            // A failure a closed wall likely caused: one fixed line on what to do (S-75).
            if !out.success()
                && let Some(o) = result.get_mut("output")
            {
                let said = o.as_str().unwrap_or("");
                let words = match (&walls.ssh, &h.cfg.ssh) {
                    (Some(r), Some(cfg)) => self.ssh_words((cfg, &req.session, command), r, said),
                    (None, Some(cfg)) => {
                        // ssh or git ran without Clio's agent: the line was not one of its own.
                        let low = said.to_lowercase();
                        if low.contains("permission denied (publickey")
                            || low.contains("could not read from remote repository")
                        {
                            let own = self.review || self.unattended || self.child.is_some();
                            crate::ssh::log(
                                cfg,
                                "no key",
                                if own {
                                    "a line of a review, an unattended run or a subagent gets no key"
                                } else {
                                    "not a line of its own: ssh or git in a script, a pipe or after another program gets no key"
                                },
                            );
                        }
                        None
                    }
                    _ => None,
                }
                .or_else(|| {
                    crate::walls::needs_hint(command, walls.pure, said)
                        .then(|| crate::walls::HINT.to_owned())
                });
                if let Some(w) = words {
                    *o = Value::from(format!("{said}\n{w}"));
                }
            }
            // A change at the top of a view (O-1): what the command may do instead.
            if !out.success()
                && !job.views.is_empty()
                && let Some(o) = result.get_mut("output")
                && o.as_str().unwrap_or("").contains("Read-only file system")
            {
                *o = Value::from(format!(
                    "{}\n{}",
                    o.as_str().unwrap_or(""),
                    crate::walls::VIEW_HINT
                ));
            }
            if let Some(o) = result.get_mut("output") {
                *o = Value::from(format!("{}{stopped}", o.as_str().unwrap_or("")));
            }
            return Ok(result);
        }
        let real = real.ok_or("a file tool needs a path")?;
        // A walled file of the home, changed with the person's yes: as a line that opens it.
        let stopped = if matches!(tool, "fs_write" | "fs_mkdir")
            && crate::walls::names_a_file(&h.cfg.home, real)
        {
            self.stop_for_walls(&req.session)?
        } else {
            String::new()
        };
        if matches!(tool, "fs_write" | "fs_mkdir") {
            let content = args.get("content").and_then(Value::as_str);
            record_change(&self.run_dir, real, content.map(str::as_bytes)).map_err(|e| {
                format!("the copy before the change failed, nothing was changed: {e}")
            })?;
        }
        // The sandbox's root is `/`: it takes the path relative to it.
        let mut args = args.clone();
        let rel = real.strip_prefix("/").unwrap_or(real);
        args.insert(
            "path".into(),
            Value::from(rel.to_string_lossy().into_owned()),
        );
        if tool == "fs_glob" {
            // Clio's folders, and the credential stores and the agent's keys (S-75).
            let (mut stores, _) = crate::walls::closed(&h.cfg.home, &[], &[]);
            stores.extend(
                h.cfg
                    .ssh
                    .as_ref()
                    .map(crate::ssh::agent_keys)
                    .unwrap_or_default(),
            );
            let skip: Vec<Value> = h
                .cfg
                .control
                .iter()
                .chain(&stores)
                .map(|c| Value::from(c.to_string_lossy().into_owned()))
                .collect();
            args.insert("skip".into(), Value::Array(skip));
            // An agent service's names no dot-name, as its file tools read none (S-78).
            if self.scope.is_some() {
                args.insert("no_dots".into(), Value::Bool(true));
            }
        }
        let action = Action {
            id: action_id,
            tool: tool.into(),
            args: Value::Object(args),
        };
        let mut result = self
            .executor
            .execute(&action, &Approved(action.hash()))
            .map(|o| o.result)
            .map_err(|e| format!("{e}{stopped}"))?;
        if let (false, Some(o)) = (stopped.is_empty(), result.as_object_mut()) {
            o.insert("note".into(), Value::from(stopped.trim_start()));
        }
        Ok(result)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // S-75: what a command's jail is told, with no jail run: under bwrap the system's ssh
    // drop-in folder is hidden (an empty tmpfs) when it exists, and not named when it does not.
    #[test]
    fn a_commands_jail_under_bwrap_hides_the_systems_ssh_drop_ins() {
        let jail = match HostJail::with(Launcher::Bwrap) {
            Ok(j) => j,
            Err(why) => {
                assert!(
                    std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
                    "CLIO_REQUIRE_JAIL is set and bwrap is not here: {why}"
                );
                eprintln!("SKIPPED (no bwrap here, its arguments were not checked): {why}");
                return;
            }
        };
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let mut c = crate::Config::new(&home, &t.path().join("scratch"), &t.path().join("run"));
        c.jail = crate::JailMode::Off;
        c.host = Some(HostCfg {
            home: home.clone(),
            state: t.path().join("state"),
            control: vec![t.path().join("data")],
            rules: HostRules::factory(),
            run: "r1".into(),
            launcher: Some(Launcher::Bwrap),
            ssh: None,
        });
        let mut th = ToolHost::new(c).unwrap();
        th.host.as_mut().unwrap().jail = Some(jail.clone());
        let h = th.host.as_ref().unwrap();
        let walls = th.job_walls(h, "ssh -G localhost", false);
        let job = HostJob {
            command: "true".into(),
            cwd: home.clone(),
            home: home.clone(),
            network: false,
            timeout: None,
            max_output: 1024,
            masks: [h.cfg.control.clone(), walls.hidden].concat(),
            read_only: false,
            sockets: false,
            shows: walls.read_only,
            login: walls.login,
            env: vec![],
            binds: vec![],
            holds: walls.holds,
            views: walls.views,
        };
        let (_, a) = jail.args(&job).unwrap();
        let dir = Path::new("/etc/ssh/ssh_config.d").canonicalize().ok();
        let hidden = |d: &Path| {
            a.windows(2)
                .any(|w| w[0] == "--tmpfs" && Path::new(&w[1]) == d)
        };
        match dir {
            Some(d) => assert!(hidden(&d), "{a:?}"),
            None => assert!(!a.iter().any(|x| x.contains("ssh_config.d")), "{a:?}"),
        }
    }

    // S-75: without `HostCfg.ssh` (a review, a round, a subagent) a line that is nothing but ssh
    // or git gets no variable, no stand-in and no agent started, and `~/.ssh` stays hidden.
    #[test]
    fn without_clios_agent_no_line_sees_the_ssh_folder() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        fs::create_dir_all(home.join(".ssh")).unwrap();
        let mut c = crate::Config::new(&home, &t.path().join("scratch"), &t.path().join("run"));
        c.jail = crate::JailMode::Off;
        c.host = Some(HostCfg {
            home: home.clone(),
            state: t.path().join("state"),
            control: vec![t.path().join("data")],
            rules: HostRules::factory(),
            run: "r1".into(),
            launcher: Some(Launcher::Bwrap),
            ssh: None,
        });
        let th = ToolHost::new(c).unwrap();
        let h = th.host.as_ref().unwrap();
        let ssh_dir = home.join(".ssh").canonicalize().unwrap();
        for line in ["ssh host uptime", "git push origin main", "cat x"] {
            let walls = th.job_walls(h, line, false);
            assert_eq!(
                walls.env,
                [(
                    "CHROME_CONFIG_HOME".to_owned(),
                    home.join(".cache/clio-chrome")
                        .to_string_lossy()
                        .into_owned()
                )],
                "{line}"
            );
            assert!(walls.binds.is_empty(), "{line}");
            assert!(walls.ssh.is_none(), "{line}");
            // Hidden from every line, its own clients' too (S-75): only Clio's agent serves them.
            assert!(walls.hidden.contains(&ssh_dir), "{line}");
        }
        assert_eq!(h.cfg.control, vec![t.path().join("data")]);
    }

    // S-75: with Clio's agent set up, every line's jail hides the person's `~/.ssh` (the home's
    // and the passwd home's, where `ssh` looks); a line the agent cannot serve (here its folder's
    // path is too long for a socket, so nothing starts) gets no socket and no stand-in, and its
    // `~/.ssh` stays hidden: nothing falls back to the person's own.
    #[test]
    fn a_line_the_agent_cannot_serve_gets_no_socket_and_no_ssh_folder() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        fs::create_dir_all(home.join(".ssh")).unwrap();
        let dir = t.path().join("x".repeat(100)).join("ssh");
        let mut c = crate::Config::new(&home, &t.path().join("scratch"), &t.path().join("run"));
        c.jail = crate::JailMode::Off;
        c.host = Some(HostCfg {
            home: home.clone(),
            state: t.path().join("state"),
            control: vec![t.path().join("data")],
            rules: HostRules::factory(),
            run: "r1".into(),
            launcher: Some(Launcher::Bwrap),
            ssh: Some(crate::ssh::SshCfg {
                dir: dir.clone(),
                named: t.path().join("state/ssh-named"),
                log: t.path().join("state/ssh.log"),
                home: home.clone(),
                own_keys: t.path().join("etc-ssh"),
                serve: vec!["/nonexistent".into()],
                jail: None,
                control: vec![],
                budget: crate::ssh::hosts::BUDGET,
                test_lab_loopback_ports: vec![],
                test_after_build: None,
                test_in_build: None,
            }),
        });
        // The clients from a folder of the system's to keep, searched first: not this machine's
        // `PATH`, where a folder the user can write may come before them (then no line is a
        // client's, and none would get Clio's agent).
        let sys = t.path().join("sys");
        fs::create_dir_all(&sys).unwrap();
        for n in ["ssh", "git"] {
            fs::write(sys.join(n), "").unwrap();
            fs::set_permissions(sys.join(n), fs::Permissions::from_mode(0o555)).unwrap();
        }
        fs::set_permissions(&sys, fs::Permissions::from_mode(0o555)).unwrap();
        // Ours again when the test ends, to clean up.
        struct Open(PathBuf);
        impl Drop for Open {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
        }
        let _open = Open(sys.clone());
        c.system_path.insert(0, sys);
        let mut th = ToolHost::new(c).unwrap();
        let ssh_dirs: Vec<PathBuf> = [Some(home.join(".ssh")), crate::ssh::jail_ssh_dir()]
            .into_iter()
            .flatten()
            .filter_map(|d| d.canonicalize().ok())
            .collect();
        let h = th.host.as_ref().unwrap();
        // The agent's folder is Clio's: masked in every jail.
        assert!(h.cfg.control.contains(&dir), "{:?}", h.cfg.control);
        for line in ["cat x", "ssh host uptime", "git push origin work"] {
            let walls = th.job_walls(h, line, false);
            assert!(walls.binds.is_empty(), "{line}");
            assert!(
                !walls.env.iter().any(|(k, _)| k == "SSH_AUTH_SOCK"),
                "{line}"
            );
            assert_eq!(walls.ssh.is_some(), line != "cat x", "{line}");
            assert!(walls.ssh.as_ref().is_none_or(Result::is_err), "{line}");
            for d in &ssh_dirs {
                assert!(walls.hidden.contains(d), "{line}: {}", d.display());
            }
        }
        assert!(!dir.join("broker.json").exists(), "something started");
        // As bwrap is told: each `.ssh` an empty mask, nothing bound over it, no agent variable.
        let Ok(jail) = HostJail::with(Launcher::Bwrap) else {
            eprintln!("SKIPPED (no bwrap here, its arguments were not checked)");
            return;
        };
        th.host.as_mut().unwrap().jail = Some(jail.clone());
        let h = th.host.as_ref().unwrap();
        let walls = th.job_walls(h, "ssh host uptime", false);
        let job = HostJob {
            command: "true".into(),
            cwd: home.clone(),
            home: home.clone(),
            network: false,
            timeout: None,
            max_output: 1024,
            masks: [h.cfg.control.clone(), walls.hidden].concat(),
            read_only: false,
            sockets: false,
            shows: walls.read_only,
            login: walls.login,
            env: walls.env,
            binds: walls.binds,
            holds: walls.holds,
            views: walls.views,
        };
        let (_, a) = jail.args(&job).unwrap();
        for d in &ssh_dirs {
            let d = d.to_string_lossy();
            assert!(
                a.windows(2).any(|w| w[0] == "--tmpfs" && w[1] == d),
                "{d}: {a:?}"
            );
            assert_eq!(a.iter().filter(|x| **x == d).count(), 2, "{d}: {a:?}");
        }
        assert!(!a.iter().any(|x| x == "SSH_AUTH_SOCK"), "{a:?}");
    }
}
