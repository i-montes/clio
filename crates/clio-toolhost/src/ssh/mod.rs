//! SSH through an agent of Clio's own: the person's keys stay outside every jail, each limited
//! to the hosts the person accepted, and a jail reaches them only through the filter.
//!
//! This part keeps the agent in step with the person's `known_hosts`. At a line that is nothing
//! but an ssh client or git, the tool host calls `refresh`: the broker starts if needed, and when
//! a file the last build read changed (or the agent started again), the host list is built again
//! under `<dir>/lock`, the jail's files are written, and each key is brought in line. No timer.

pub mod agent;
pub mod filter;
pub mod hosts;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use clio_vault::SecretValue;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::locks::try_lock;

/// The tool of a waiting `secret` item that asks a key's passphrase.
pub const UNLOCK_TOOL: &str = "ssh_unlock";

/// What a failed pure ssh or git line is told, at most one of them (`host_effect`).
pub const NOT_ACCEPTED: &str = "[clio] Clio's ssh agent signs only for hosts the person accepted themselves (the host's key in their own known_hosts). If this host is new to them, they accept it by connecting to it once outside Clio: no command can add it. Do not try it another way.";
pub const LOCKED_ASKED: &str = "[clio] A key of the person's has a passphrase and is not unlocked yet: they are asked for it when this turn ends. Go on with the rest and run this line again after their answer.";
pub const LOCKED_RELOAD: &str = "[clio] A key of the person's has a passphrase and is not unlocked: they unlock it with clio ssh reload. Say so once and go on.";
pub const WAITS_RESTART: &str = "[clio] This host was accepted after the person unlocked their key: that key reaches it from the agent's next start (clio ssh reload, which asks the passphrase again). Say so once and go on.";
pub const NO_AGENT: &str = "[clio] Clio's ssh agent could not start here, so this line had no key. Tell the person this reason once, in their words, and go on:";
/// What a command that names `~/.ssh` and is not ssh or git alone on its line is told: it was
/// refused at once, and no yes opens it (S-75).
pub const SSH_DIR_REFUSED: &str = "~/.ssh and the key files Clio's ssh agent uses are the person's alone: no command sees them, even with their yes. Run ssh, scp, sftp, rsync or git as a line of its own (it reaches their keys through Clio's agent); a change there is theirs to make.";
/// What the model reads when a line would forward Clio's agent or a local socket to a remote host.
pub const FORWARD_REFUSED: &str = "Clio's ssh agent and this machine's sockets are never forwarded to another host: no -A or ForwardAgent, and no -R or RemoteForward to a local socket path. A line without them reaches the person's keys through Clio's agent; a TCP port forward from here (-L, -D) is fine.";
/// Where the unlock box says the passphrase goes; a `request_secret`'s destination always has a
/// `:`, so no request of the model's reads as this box.
pub const UNLOCK_DESTINATION: &str = "Clio's ssh agent";
/// Why the unlock box asks (`pending::request_ssh_unlock`).
pub const UNLOCK_WHY: &str = "Clio's ssh agent uses this key only for the hosts in your known_hosts. Type its passphrase to unlock it until the agent stops; it is not stored.";

/// `<passwd home>/.ssh`, where a jail's `ssh` looks (it reads the passwd entry, not `$HOME`):
/// asked once per process.
pub fn jail_ssh_dir() -> Option<PathBuf> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(hosts::passwd_ssh_dir).clone()
}

/// The most destinations kept in `named` (the newest).
const MAX_NAMED: usize = 256;

#[derive(Debug, Clone)]
pub struct SshCfg {
    /// The broker's folder (`<runtime>/ssh`).
    pub dir: PathBuf,
    /// The destinations lines have named, one per line, oldest first.
    pub named: PathBuf,
    /// Why a line that runs ssh or git got no key, or was turned down (`log`): `<state>/ssh.log`,
    /// kept across restarts, unlike `dir`.
    pub log: PathBuf,
    /// The passwd home: where `ssh -G` resolves `~/` and a relative `Include`.
    pub home: PathBuf,
    /// This machine's own host keys (`ssh_host_*_key.pub`).
    pub own_keys: PathBuf,
    /// The broker's command line.
    pub serve: Vec<OsString>,
    /// The launcher the person's config is read under (`hosts::build`'s `ssh -G`): the tool
    /// host's own, once its self-test passed. `None`: no build, no host permitted.
    pub jail: Option<clio_node::HostJail>,
    /// Clio's own folders, hidden in that jail (the tool host's `control`; `new`: this folder and
    /// `state`).
    pub control: Vec<PathBuf>,
    /// How long a refresh may take from its lock (`new`: `hosts::BUDGET`, 15 s); past it nothing
    /// is permitted until a file it read changes or the person reloads. Product code never sets
    /// another; the lab's tests give a generous one, or a small one to show the bound.
    pub budget: std::time::Duration,
    /// FOR THE SSH LAB'S TESTS ONLY, never a product setting: the ports of the lab's own
    /// throwaway `sshd` on `127.0.0.1`, which are let through the by-name check for this machine
    /// (every other check still runs on them). The lab cannot run its servers anywhere but on
    /// loopback. `new`, the only constructor product code uses, leaves it empty, and nothing
    /// outside code (no variable, file or flag) sets it.
    pub test_lab_loopback_ports: Vec<u16>,
    /// FOR TESTS ONLY, never a product setting: run by `refresh` after the build has read the
    /// person's files and before the stamp is taken, so a test can change a file in that moment
    /// without a sleep. `new` leaves it `None`.
    pub test_after_build: Option<fn(&SshCfg)>,
    /// FOR TESTS ONLY, never a product setting: run by `refresh`'s build with the home, after
    /// `check_home` and before the walk of `~/.ssh` (`false`), and between the walk and the jail
    /// that reads the config (`true`), so a test can repoint a `~/.ssh` link in those moments
    /// without a sleep. `new` leaves it `None`.
    pub test_in_build: Option<fn(&Path, bool)>,
}

impl SshCfg {
    /// named = `state/ssh-named`, home = the passwd home (`None` when `ssh` cannot say it),
    /// own_keys = `/etc/ssh`, serve = `[exe, "ssh", "serve", dir]`, no jail yet (whoever has a
    /// launcher that passed its self-test sets it), control = `[dir, state]`.
    pub fn new(dir: PathBuf, state: &Path, exe: PathBuf) -> Option<Self> {
        let home = hosts::passwd_ssh_dir()?.parent()?.to_owned();
        Some(Self {
            named: state.join("ssh-named"),
            log: state.join("ssh.log"),
            home,
            own_keys: PathBuf::from("/etc/ssh"),
            serve: vec![exe.into(), "ssh".into(), "serve".into(), dir.clone().into()],
            jail: None,
            control: vec![dir.clone(), state.to_owned()],
            budget: hosts::BUDGET,
            dir,
            test_lab_loopback_ports: Vec::new(),
            test_after_build: None,
            test_in_build: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ready {
    /// The filter socket.
    pub socket: PathBuf,
    /// `<dir>/jail`.
    pub jail: PathBuf,
    /// `<passwd home>/.ssh`, when it exists.
    pub mount: Option<PathBuf>,
    /// Keys with a passphrase not loaded this start.
    pub locked: Vec<PathBuf>,
    /// Loaded keys whose new hosts wait for the next start.
    pub waiting: Vec<PathBuf>,
    pub start_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Loaded,
    Locked,
    Waiting,
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub running: bool,
    pub keys: Vec<(PathBuf, KeyState, usize)>,
    /// The hosts of those keys, each once.
    pub hosts: usize,
    pub skipped: Vec<PathBuf>,
    pub openssh: Option<(u32, u32)>,
    /// Why no host is permitted, when the last build said so.
    pub problem: Option<String>,
}

/// `keys.json`: what the last build found, and what the agent of `start_ms` holds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct State {
    start_ms: i64,
    stamp: String,
    read: Vec<PathBuf>,
    keys: BTreeMap<PathBuf, KeyRec>,
    #[serde(default)]
    skipped: Vec<PathBuf>,
    /// Why no host is permitted (`hosts::List::problem`).
    #[serde(default)]
    problem: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct KeyRec {
    public: PathBuf,
    /// The key itself (`type blob` of its public half) as of the build: what `loaded` is of.
    #[serde(default)]
    key: String,
    hosts: Vec<String>,
    passphrase: bool,
    /// The hosts the agent holds it for.
    loaded: Vec<String>,
}

impl KeyRec {
    fn state(&self) -> KeyState {
        if self.loaded.is_empty() {
            KeyState::Locked
        } else if self.hosts.iter().all(|h| self.loaded.contains(h)) {
            KeyState::Loaded
        } else {
            KeyState::Waiting
        }
    }
}

fn keys_file(dir: &Path) -> PathBuf {
    dir.join("keys.json")
}

fn jail_dir(dir: &Path) -> PathBuf {
    dir.join("jail")
}

fn load(dir: &Path) -> Option<State> {
    serde_json::from_slice(&fs::read(keys_file(dir)).ok()?).ok()
}

/// Under `<dir>/lock`.
fn lock(dir: &Path) -> Result<fs::File, String> {
    let f = agent::open_lock(dir)?;
    if try_lock(&f, false, agent::LOCK_PATIENCE) {
        Ok(f)
    } else {
        Err(format!("{}: held by another", dir.join("lock").display()))
    }
}

/// `text` written to `<path>.new` (0600), then renamed over `path`.
fn put(path: &Path, text: &[u8]) -> Result<(), String> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".new");
    let tmp = PathBuf::from(tmp);
    fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text))
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn save(dir: &Path, s: &State) -> Result<(), String> {
    put(
        &keys_file(dir),
        &serde_json::to_vec(s).map_err(|e| e.to_string())?,
    )
}

/// What `paths` hold now: a file's text, a folder's names, a missing path as missing. A private
/// key (`private`) counts by its size, times and inode, never its text.
fn stamp(paths: &[PathBuf], private: &[&PathBuf]) -> String {
    let mut h = Sha256::new();
    for p in paths {
        h.update(p.as_os_str().as_encoded_bytes());
        h.update([0]);
        match fs::metadata(p) {
            // At most `MAX_LISTED` + 1 names (a larger folder is refused by the build), and the
            // folder's own times, which change with any entry.
            Ok(m) if m.is_dir() => {
                let mut names: Vec<OsString> = fs::read_dir(p)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .take(hosts::MAX_LISTED + 1)
                    .map(|e| e.file_name())
                    .collect();
                names.sort();
                h.update(format!("d{} {} {}", m.mtime(), m.mtime_nsec(), m.ino()));
                for n in names {
                    h.update(n.as_encoded_bytes());
                    h.update([0]);
                }
            }
            Ok(m) if private.contains(&p) => h.update(format!(
                "k{} {} {} {} {} {}",
                m.len(),
                m.mtime(),
                m.mtime_nsec(),
                m.ctime(),
                m.ctime_nsec(),
                m.ino()
            )),
            // Read as `hosts::read_file` reads it: a FIFO, a device or a file too large is not
            // read, its kind and times count instead.
            Ok(m) => match hosts::read_file(p) {
                Ok(text) => {
                    h.update(b"f");
                    h.update(text);
                }
                Err(_) => h.update(format!(
                    "x{:o} {} {} {} {}",
                    m.mode(),
                    m.len(),
                    m.mtime(),
                    m.mtime_nsec(),
                    m.ino()
                )),
            },
            Err(_) => h.update(b"-"),
        }
        h.update([1]);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn stamp_of(s: &State) -> String {
    let private: Vec<&PathBuf> = s.keys.keys().chain(&s.skipped).collect();
    stamp(&s.read, &private)
}

/// `named` read (oldest first), with the valid ones of `now` it lacks added at the end; at most
/// `MAX_NAMED`, the newest kept. Written only when it changed.
fn remember(path: &Path, now: &[String]) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| hosts::valid_candidate(l))
        .map(str::to_owned)
        .collect();
    let before = names.len();
    for n in now {
        if hosts::valid_candidate(n) && !names.contains(n) {
            names.push(n.clone());
        }
    }
    if names.len() != before {
        names.drain(..names.len().saturating_sub(MAX_NAMED));
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let text: String = names.iter().map(|n| format!("{n}\n")).collect();
        put(path, text.as_bytes())?;
    }
    Ok(names)
}

fn ready(cfg: &SshCfg, s: &State) -> Ready {
    let pass = |want: KeyState| -> Vec<PathBuf> {
        s.keys
            .iter()
            .filter(|(_, r)| r.passphrase && r.state() == want)
            .map(|(k, _)| k.clone())
            .collect()
    };
    Ready {
        socket: agent::filter_socket(&cfg.dir),
        jail: jail_dir(&cfg.dir),
        mount: jail_ssh_dir().filter(|p| p.is_dir()),
        locked: pass(KeyState::Locked),
        waiting: pass(KeyState::Waiting),
        start_ms: s.start_ms,
    }
}

/// `<state>/ssh-home-refused` (Clio's persistent, masked state, beside `named`): why `~/.ssh`
/// was refused; it stands until the person reloads, across restarts too.
fn refused_marker(cfg: &SshCfg) -> PathBuf {
    cfg.named.with_file_name("ssh-home-refused")
}

/// `<state>/ssh-home-at`: where `~/.ssh` really was when Clio first saw it, kept across
/// restarts, so a link a command repointed before one is still refused after it.
fn home_record(cfg: &SshCfg) -> PathBuf {
    cfg.named.with_file_name("ssh-home-at")
}

/// `<state>/ssh-keys`: every identity file a build gave Clio's agent, as named and where it led
/// then, one per line; kept across restarts, made again from the list by the person's reload.
fn keys_record(cfg: &SshCfg) -> PathBuf {
    cfg.named.with_file_name("ssh-keys")
}

/// The identity files Clio's agent uses (`keys_record`), wherever they lie: walled in every
/// command as `~/.ssh` is (S-75).
pub fn agent_keys(cfg: &SshCfg) -> Vec<PathBuf> {
    fs::read_to_string(keys_record(cfg))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with('/'))
        .map(PathBuf::from)
        .collect()
}

/// Adds `keys` (and where each leads now) to `keys_record` (`keep`), or makes it of them alone.
fn record_keys<'a>(
    cfg: &SshCfg,
    keys: impl Iterator<Item = &'a PathBuf>,
    keep: bool,
) -> Result<(), String> {
    let was = agent_keys(cfg);
    let mut all = if keep { was.clone() } else { Vec::new() };
    for k in keys {
        for p in [Some(k.clone()), k.canonicalize().ok()]
            .into_iter()
            .flatten()
        {
            if !all.contains(&p) {
                all.push(p);
            }
        }
    }
    if all == was {
        return Ok(());
    }
    let text: String = all.iter().map(|p| format!("{}\n", p.display())).collect();
    put(&keys_record(cfg), text.as_bytes())
}

/// A folder of this build's own under the agent's folder (masked in every jail): the copies it
/// makes live there and nowhere another build or a tool host's start looks while it runs.
fn own_stage(dir: &Path) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    dir.join(format!("read-{}-{n}", std::process::id()))
}

/// Copies of `~/.ssh` that builds cut short left (`read*` in the agent's folder), removed only
/// when no build runs: the agent's lock taken without waiting; held, they are left for later.
pub(crate) fn clear_left_copies(cfg: &SshCfg) {
    let Ok(entries) = fs::read_dir(&cfg.dir) else {
        return;
    };
    let Ok(f) = agent::open_lock(&cfg.dir) else {
        return;
    };
    if !try_lock(&f, false, std::time::Duration::ZERO) {
        return;
    }
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().starts_with("read") {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

/// Where `~/.ssh` really is: the folder (a link's target) and its (device, inode).
pub type HomeAt = (PathBuf, (u64, u64));

/// Where `dot` (`~/.ssh`) really is now; `None` when it does not exist; `Err` when it is no
/// folder (a link that leads nowhere, or a file).
pub(crate) fn home_now(dot: &Path) -> Result<Option<HomeAt>, String> {
    match fs::symlink_metadata(dot) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", dot.display())),
        Ok(_) => match dot
            .canonicalize()
            .and_then(|r| fs::metadata(&r).map(|m| (r, m)))
        {
            Ok((r, m)) if m.is_dir() => Ok(Some((r, (m.dev(), m.ino())))),
            _ => Err(format!(
                "{} is not a folder (a link that leads nowhere, or a file), so Clio's ssh agent permits no host until the person fixes it and runs clio ssh reload",
                dot.display()
            )),
        },
    }
}

/// `~/.ssh` (`cfg.home/.ssh`) is one Clio may read: missing (no hosts), a folder, or a link to a
/// folder that is still the one (path, device and inode) it was when Clio first saw it. A
/// dangling link, a file, or a link that now leads elsewhere (a command can replace a link in the
/// home, or move the folder away and make another in its place) is refused, never created or
/// followed, and the refusal stands (`home-refused`) until the person runs `clio ssh reload`.
/// Called by the tool host at its start, and by every refresh, which reads only the folder it
/// returns (`hosts::Within::home_at`).
pub fn check_home(cfg: &SshCfg) -> Result<Option<HomeAt>, String> {
    if let Ok(why) = fs::read_to_string(refused_marker(cfg)) {
        return Err(why);
    }
    let dot = cfg.home.join(".ssh");
    let state = cfg.named.parent().unwrap_or(&cfg.dir).to_owned();
    let refuse = |why: String| -> Result<Option<HomeAt>, String> {
        let _ = fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&state);
        put(&refused_marker(cfg), why.as_bytes())?;
        Err(why)
    };
    let home = match home_now(&dot) {
        Ok(Some(h)) => h,
        Ok(None) => return Ok(None),
        Err(why) => return refuse(why),
    };
    let (real, (dev, ino)) = &home;
    let mut at = format!("{dev} {ino}\n").into_bytes();
    at.extend(real.as_os_str().as_encoded_bytes());
    match fs::read(home_record(cfg)) {
        Ok(was) if was == at => Ok(Some(home)),
        Ok(_) => refuse(format!(
            "{} now leads to another folder than when Clio first read it, so Clio's ssh agent permits no host until the person runs clio ssh reload",
            dot.display()
        )),
        Err(_) => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&state)
                .map_err(|e| format!("{}: {e}", state.display()))?;
            put(&home_record(cfg), &at)?;
            Ok(Some(home))
        }
    }
}

/// The person's reload: a refusal of `~/.ssh` and where it was, and the last build's stamp, are
/// forgotten, so everything is read anew.
fn forget(cfg: &SshCfg) -> Result<(), String> {
    for f in [refused_marker(cfg), home_record(cfg)] {
        match fs::remove_file(&f) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                return Err(format!("{}: {e}", f.display()));
            }
            _ => {}
        }
    }
    if cfg.dir.join("lock").exists() {
        let _lock = lock(&cfg.dir)?;
        if let Some(mut s) = load(&cfg.dir) {
            s.stamp.clear();
            save(&cfg.dir, &s)?;
        }
    }
    Ok(())
}

/// Adds `named_now` (valid ones) to `named`; starts the broker if needed; when a file the last
/// build read (or the broker's start) changed, rebuilds under `<dir>/lock`: writes `jail/`
/// (each file to `.new` then renamed; stale `.pub` removed), and brings each key in line.
/// `Err` when no host may be permitted (a host key of this machine cannot be read); the agent
/// then holds no key.
pub fn refresh(cfg: &SshCfg, named_now: &[String]) -> Result<Ready, String> {
    // The person's config is never read outside a jail: without one, nothing starts.
    let jail = cfg.jail.as_ref().ok_or(hosts::NO_JAIL)?;
    let home_at = check_home(cfg)?;
    let b = agent::start(&cfg.dir, &cfg.serve)?;
    let _lock = lock(&cfg.dir)?;
    // The whole build and the keys after it, from here.
    let until = std::time::Instant::now() + cfg.budget;
    let past = || std::time::Instant::now() >= until;
    let named = remember(&cfg.named, named_now)?;
    let mut s = load(&cfg.dir).unwrap_or_default();
    // What the files hold before this build reads them.
    let before = stamp_of(&s);
    if s.start_ms == b.start_ms && !s.stamp.is_empty() && before == s.stamp {
        return match &s.problem {
            Some(why) => Err(why.clone()),
            None => Ok(ready(cfg, &s)),
        };
    }
    if s.start_ms != b.start_ms {
        // A new agent holds nothing.
        for r in s.keys.values_mut() {
            r.loaded.clear();
        }
        s.start_ms = b.start_ms;
    }
    let read_before = std::mem::take(&mut s.read);

    let list = hosts::build_within(
        &cfg.home,
        &named,
        &cfg.own_keys,
        &hosts::Within {
            jail,
            control: &cfg.control,
            stage: &own_stage(&cfg.dir),
            home_at: home_at.as_ref(),
            in_build: cfg.test_in_build,
            after_batch: None,
            per_run: hosts::DEADLINE,
            until,
            test_lab_ports: &cfg.test_lab_loopback_ports,
        },
    );
    // Walled from here on, before the agent holds any of them.
    record_keys(cfg, list.keys.iter().map(|k| &k.private), true)?;
    // A list that permits nothing for a reason is built again at the next line; one that took too
    // long is not (each line would wait the whole budget again): it is stamped, and its reason
    // stands until a file it read changes or the person reloads.
    let mut complete = list.problem.is_none() || list.problem.as_deref() == Some(hosts::TOO_LONG);
    if let Some(after_build) = cfg.test_after_build {
        after_build(cfg);
    }
    let jail = jail_dir(&cfg.dir);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&jail)
        .or_else(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => Ok(()),
            _ => Err(e),
        })
        .map_err(|e| format!("{}: {e}", jail.display()))?;
    put(&jail.join("known_hosts"), list.known_hosts.as_bytes())?;
    put(&jail.join("config"), list.config.as_bytes())?;
    let mut pubs = Vec::new();
    // Each key of the list, by the key its public half holds now.
    let mut now: Vec<(&hosts::Key, String)> = Vec::new();
    for k in &list.keys {
        let name = k.public.file_name().unwrap_or_default().to_owned();
        // A public half that is not a plain file of at most 1 MiB: that key is left out.
        let Ok(text) = hosts::read_file(&k.public) else {
            complete = false;
            continue;
        };
        put(&jail.join(&name), &text)?;
        pubs.push(name);
        match key_text(&String::from_utf8_lossy(&text)) {
            Some(key) => now.push((k, key)),
            None => complete = false,
        }
    }
    for e in fs::read_dir(&jail).into_iter().flatten().flatten() {
        let n = e.file_name();
        if n.to_string_lossy().ends_with(".pub") && !pubs.contains(&n) {
            let _ = fs::remove_file(e.path());
        }
    }

    // Each key in line with its hosts. What the agent holds is named by the key it was given,
    // so a key made again in place takes the old one out.
    let mut old = std::mem::take(&mut s.keys);
    let mut out: Vec<String> = Vec::new();
    let mut keys = BTreeMap::new();
    let mut late = false;
    for (k, key) in now {
        // Past the budget a key is not looked at: left out, as if gone from the list.
        if past() {
            late = true;
            break;
        }
        let loaded = match old.remove(&k.private) {
            Some(o) if o.key == key => o.loaded,
            Some(o) => {
                if !o.loaded.is_empty() {
                    out.push(o.key);
                }
                Vec::new()
            }
            None => Vec::new(),
        };
        let mut hosts = k.hosts.clone();
        hosts.sort();
        let r = KeyRec {
            public: k.public.clone(),
            key,
            hosts,
            passphrase: agent::has_passphrase(&k.private),
            loaded,
        };
        keys.insert(k.private.clone(), r);
    }
    // Keys gone from the list, and passphrase keys with a host gone, leave the agent.
    out.extend(
        old.into_values()
            .filter(|r| !r.loaded.is_empty())
            .map(|r| r.key),
    );
    for r in keys.values_mut() {
        // A host the person removed stops now: out of the agent, asked again when next needed.
        if r.passphrase && r.loaded.iter().any(|h| !r.hosts.contains(h)) {
            out.push(r.key.clone());
            r.loaded.clear();
        }
    }
    let mut failed = false;
    for key in &out {
        failed |= remove_key(&b, &cfg.dir, key).is_err();
    }
    if failed {
        // A key the agent may still hold for a host no longer the person's: every key out.
        agent::remove_all(&b)?;
        for r in keys.values_mut() {
            r.loaded.clear();
        }
    }
    let kh = jail.join("known_hosts");
    let mut wiped = false;
    for (private, r) in &mut keys {
        if !r.passphrase && r.loaded != r.hosts && past() {
            late = true;
        }
        if !r.passphrase && r.loaded != r.hosts && !late {
            r.loaded.clear();
            if agent::add(&b, private, &r.hosts, &kh, None).is_ok() {
                r.loaded = r.hosts.clone();
            } else {
                complete = false;
                // Not held with hosts it should no longer have.
                if remove_key(&b, &cfg.dir, &r.key).is_err() {
                    agent::remove_all(&b)?;
                    wiped = true;
                }
            }
        }
    }
    if wiped {
        for r in keys.values_mut() {
            r.loaded.clear();
        }
    }
    // Too long: no half-done state is kept; every key out, nothing permitted, read again at the
    // next line.
    let mut problem = list.problem;
    if late {
        let _ = agent::remove_all(&b);
        keys.clear();
        problem = Some(hosts::TOO_LONG.to_owned());
        put(&jail.join("known_hosts"), b"")?;
    }

    s.keys = keys;
    s.skipped = list.skipped;
    s.problem = problem;
    s.read = list.read;
    s.read.push(cfg.named.clone());
    // Stamped only when the files this build read are as they were before it read them: an
    // edit made while it ran (or after a failure) makes the next line build again.
    let after = stamp_of(&s);
    s.stamp = if complete && s.read == read_before && after == before {
        after
    } else {
        String::new()
    };
    save(&cfg.dir, &s)?;
    match &s.problem {
        Some(why) => Err(why.clone()),
        None => Ok(ready(cfg, &s)),
    }
}

/// The passphrase keys that keep the agent from signing for one of `destinations` (each as the
/// jail's config resolves it): `(locked, waiting)`, those holding none of their hosts and those
/// loaded for others but not that one. A key no destination would use is in neither.
pub fn held_back(cfg: &SshCfg, destinations: &[String]) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let s = load(&cfg.dir).unwrap_or_default();
    let config = fs::read_to_string(jail_dir(&cfg.dir).join("config")).unwrap_or_default();
    let lookups: Vec<String> = destinations.iter().map(|d| lookup(&config, d)).collect();
    let (mut locked, mut waiting) = (Vec::new(), Vec::new());
    for (k, r) in s.keys.iter().filter(|(_, r)| r.passphrase) {
        if lookups
            .iter()
            .any(|l| r.hosts.contains(l) && !r.loaded.contains(l))
        {
            if r.loaded.is_empty() {
                locked.push(k.clone());
            } else {
                waiting.push(k.clone());
            }
        }
    }
    (locked, waiting)
}

/// The `known_hosts` lookup the jail's `config` (as `hosts::build` writes it: one `Host <name>`
/// per block) makes of `dest`: its `HostKeyAlias`, else its `HostName` (`[name]:port` off 22).
fn lookup(config: &str, dest: &str) -> String {
    if dest.starts_with('[') {
        return dest.to_owned();
    }
    let (mut on, mut alias, mut name, mut port) = (false, None, None, None);
    for l in config.lines() {
        let mut w = l.split_whitespace();
        let (Some(k), Some(v)) = (w.next(), w.next()) else {
            continue;
        };
        match k.to_ascii_lowercase().as_str() {
            // ssh matches a host name whatever its case.
            "host" => on = v.eq_ignore_ascii_case(dest),
            "hostkeyalias" if on => alias = Some(v),
            "hostname" if on => name = Some(v),
            "port" if on => port = Some(v),
            _ => {}
        }
    }
    let name = name.unwrap_or(dest).to_lowercase();
    match (alias, port) {
        (Some(a), _) => a.to_owned(),
        (None, Some(p)) if p != "22" => format!("[{name}]:{p}"),
        _ => name,
    }
}

/// `type blob` of a public key's text.
fn key_text(text: &str) -> Option<String> {
    let mut w = text.split_whitespace();
    Some(format!("{} {}", w.next()?, w.next()?))
}

/// `key` (`type blob`) out of the agent: through a file of Clio's own folder, as `ssh-add -d`
/// takes one.
fn remove_key(b: &agent::Broker, dir: &Path, key: &str) -> Result<(), String> {
    let file = dir.join("remove.pub");
    put(&file, format!("{key}\n").as_bytes())?;
    let r = agent::remove(b, &file);
    let _ = fs::remove_file(&file);
    r
}

/// The broker of `cfg` and its state, when the state is that broker's.
fn live(cfg: &SshCfg) -> Result<(agent::Broker, State), String> {
    let b = agent::running(&cfg.dir).ok_or("Clio's ssh agent is not running")?;
    let s = load(&cfg.dir)
        .filter(|s| s.start_ms == b.start_ms)
        .ok_or("Clio's ssh agent started again since its keys were listed")?;
    Ok((b, s))
}

pub fn unlock(cfg: &SshCfg, key: &Path, pass: &SecretValue, askpass: &Path) -> Result<(), String> {
    let _lock = lock(&cfg.dir)?;
    let (b, mut s) = live(cfg)?;
    let r = s
        .keys
        .get_mut(key)
        .filter(|r| r.passphrase && !r.hosts.is_empty())
        .ok_or_else(|| format!("{}: not a locked key of Clio's agent", key.display()))?;
    // The file must still hold the key the list was built with.
    let now = hosts::read_file(&r.public)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned());
    if now.as_deref().and_then(key_text).as_ref() != Some(&r.key) {
        return Err(format!(
            "{}: changed since Clio's agent listed it; run the line again",
            key.display()
        ));
    }
    let kh = jail_dir(&cfg.dir).join("known_hosts");
    agent::add(&b, key, &r.hosts, &kh, Some((askpass, pass)))?;
    r.loaded = r.hosts.clone();
    save(&cfg.dir, &s)
}

/// Every key out, then every key in again; `ask` gives a passphrase (`None`: left locked). The
/// passphrases are asked before the agent's lock is taken, so a slow answer stops no other line.
pub fn reload(
    cfg: &SshCfg,
    ask: &mut dyn FnMut(&Path) -> Option<SecretValue>,
    askpass: &Path,
) -> Result<Vec<String>, String> {
    // The person's own act: a reason that stood (took too long, `~/.ssh` refused) is looked at
    // again, and `~/.ssh` as it is now is taken as theirs.
    forget(cfg)?;
    refresh(cfg, &[])?;
    let listed = load(&cfg.dir).unwrap_or_default();
    // A key no longer the agent's is no longer walled.
    record_keys(cfg, listed.keys.keys(), false)?;
    let mut answers: BTreeMap<PathBuf, Option<SecretValue>> = BTreeMap::new();
    for (k, r) in &listed.keys {
        if r.passphrase {
            answers.insert(k.clone(), ask(k));
        }
    }
    let _lock = lock(&cfg.dir)?;
    let until = std::time::Instant::now() + cfg.budget;
    let (b, mut s) = live(cfg)?;
    agent::remove_all(&b)?;
    let kh = jail_dir(&cfg.dir).join("known_hosts");
    let mut lines = Vec::new();
    for (k, r) in &mut s.keys {
        if std::time::Instant::now() >= until {
            let name = k.file_name().unwrap_or_default().to_string_lossy();
            lines.push(format!("{name}: not loaded: reloading took too long"));
            r.loaded.clear();
            s.stamp.clear();
            continue;
        }
        r.key = hosts::read_file(&r.public)
            .ok()
            .and_then(|b| key_text(&String::from_utf8_lossy(&b)))
            .unwrap_or_default();
        r.loaded.clear();
        let name = k.file_name().unwrap_or_default().to_string_lossy();
        let pass = match (r.passphrase, answers.get(k)) {
            (false, _) => None,
            (true, Some(Some(p))) => Some((askpass, p)),
            (true, _) => {
                lines.push(format!("{name}: left locked (no passphrase given)"));
                continue;
            }
        };
        match agent::add(&b, k, &r.hosts, &kh, pass) {
            Ok(()) => {
                r.loaded = r.hosts.clone();
                lines.push(format!("{name}: loaded for {} host(s)", r.hosts.len()));
            }
            Err(_) if pass.is_some() => {
                lines.push(format!(
                    "{name}: the passphrase did not unlock it, it stays locked"
                ));
            }
            Err(e) => {
                lines.push(format!("{name}: not loaded: {e}"));
                // A key that should be in is not: the next line builds again.
                s.stamp.clear();
            }
        }
    }
    save(&cfg.dir, &s)?;
    Ok(lines)
}

pub fn status(cfg: &SshCfg) -> Status {
    let b = agent::running(&cfg.dir);
    let s = load(&cfg.dir).unwrap_or_default();
    let live = b.as_ref().is_some_and(|b| b.start_ms == s.start_ms);
    Status {
        running: b.is_some(),
        keys: s
            .keys
            .iter()
            .map(|(k, r)| {
                let st = if live { r.state() } else { KeyState::Locked };
                (k.clone(), st, r.hosts.len())
            })
            .collect(),
        hosts: s
            .keys
            .values()
            .flat_map(|r| &r.hosts)
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        skipped: s.skipped,
        openssh: agent::openssh_version(),
        problem: s.problem,
    }
}

/// ssh's options that take a value (`-p 22`, `-p22`).
const SSH_VALUES: &str = "BbcDEeFIiJLlmOoPpQRSWw";
const SCP_VALUES: &str = "cDFiJloPSX";
const SFTP_VALUES: &str = "BbcDFiJloPRSsX";

/// The destinations a pure ssh/git line names: each word after the program that is not an
/// option, `ssh://`/`user@`/`:path` taken off; with `-p N` (ssh) or `-P N` (scp, sftp) also
/// `[host]:N`. Only `valid_candidate` ones. ssh, ssh-copy-id and sftp name one destination,
/// their first such word; scp, rsync and git only words shaped as a host (`host:path`, a URL).
pub fn destinations(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in crate::ask::split(command) {
        let Some((program, args)) = w.split_first() else {
            continue;
        };
        let (values, port_flag, first_only) = match program.as_str() {
            "ssh" | "ssh-copy-id" => (SSH_VALUES, Some('p'), true),
            "sftp" => (SFTP_VALUES, Some('P'), true),
            "scp" => (SCP_VALUES, Some('P'), false),
            "rsync" | "git" => ("", None, false),
            _ => continue,
        };
        let (words, port) = operands(args, values, port_flag);
        let words = if first_only {
            &words[..words.len().min(1)]
        } else {
            &words[..]
        };
        for w in words {
            let Some((host, url_port)) = host_of(w, first_only) else {
                continue;
            };
            if !hosts::valid_candidate(host) {
                continue;
            }
            out.push(host.to_owned());
            for p in [url_port, port.clone()].into_iter().flatten() {
                let h = format!("[{host}]:{p}");
                if hosts::valid_candidate(&h) {
                    out.push(h);
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// `w` (one simple command) is an ssh client that would carry an agent or a local Unix socket to
/// the remote end (S-75): `-A`, ssh's `-R` whose local side is not a TCP host and port, or `-o`
/// `ForwardAgent` (but `no`) or `RemoteForward` of that kind. Every option word counts, after the
/// destination too.
pub fn forwards(w: &[String]) -> bool {
    any_option(w, |program, _, c, v| match c {
        'A' => program != "ssh-copy-id",
        'R' => program == "ssh" && !tcp_local(v),
        'o' => forwards_option(v),
        _ => false,
    })
}

/// `w` (one simple command) is an `ssh` that opens a way back into this machine from the remote
/// end (S-96): `-R`, whatever it leads to, or `-o RemoteForward`. What runs there (`ssh host ls
/// -R`) has its own options.
pub fn opens_back(w: &[String]) -> bool {
    any_option(w, |program, plain, c, v| {
        plain < 2
            && program == "ssh"
            && (c == 'R'
                || (c == 'o' && v.trim_start().to_lowercase().starts_with("remoteforward")))
    })
}

/// Whether `hit` takes an option of ssh client `w`: its program, how many words that are no option
/// came before (the destination, then what runs there), the letter, and its value (empty when it
/// takes none).
fn any_option(w: &[String], hit: impl Fn(&str, usize, char, &str) -> bool) -> bool {
    let Some((program, args)) = w.split_first() else {
        return false;
    };
    let program = match program.rsplit('/').next().unwrap_or(program) {
        // It hands its options to `ssh`.
        "autossh" => "ssh",
        p => p,
    };
    let values = match program {
        "ssh" => SSH_VALUES,
        // Its `-i` takes a value or none: read as none, a key's name is a plain word.
        "ssh-copy-id" => "pFto",
        "scp" => SCP_VALUES,
        "sftp" => SFTP_VALUES,
        _ => return false,
    };
    let (mut it, mut plain) = (args.iter(), 0);
    while let Some(a) = it.next() {
        if a == "--" {
            break;
        }
        if !a.starts_with('-') || a.starts_with("--") {
            plain += 1;
            continue;
        }
        for (i, c) in a.char_indices().skip(1) {
            if values.contains(c) {
                let rest = &a[i + c.len_utf8()..];
                let v = if rest.is_empty() {
                    it.next().map_or("", String::as_str)
                } else {
                    rest
                };
                if hit(program, plain, c, v) {
                    return true;
                }
                break;
            }
            if hit(program, plain, c, "") {
                return true;
            }
        }
    }
    false
}

/// An `-o` value (`Key=value`, `Key value`) that forwards an agent or a local socket.
fn forwards_option(v: &str) -> bool {
    let v = v.trim();
    let (key, rest) = v
        .split_once(|c: char| c == '=' || c.is_whitespace())
        .unwrap_or((v, ""));
    let rest = rest.trim_start_matches(|c: char| c == '=' || c.is_whitespace());
    match key.to_lowercase().as_str() {
        "forwardagent" => !rest.trim().eq_ignore_ascii_case("no"),
        // Its local side is its last word (`RemoteForward 8080 localhost:80`, or one word).
        "remoteforward" => !tcp_local(rest.split_whitespace().last().unwrap_or("")),
        _ => false,
    }
}

/// A remote forward's spec whose local side is a TCP host and port, or none (a SOCKS proxy): its
/// last field is a port. ssh takes a field with a `/` as a socket path, and the local side is last.
fn tcp_local(spec: &str) -> bool {
    let port = spec.rsplit(':').next().unwrap_or(spec);
    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
}

/// The words that are not options or their values, and the port option's value.
fn operands<'a>(
    args: &'a [String],
    values: &str,
    port_flag: Option<char>,
) -> (Vec<&'a str>, Option<String>) {
    let (mut ops, mut port, mut only_ops) = (Vec::new(), None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if only_ops || !a.starts_with('-') || a == "-" {
            ops.push(a.as_str());
        } else if a == "--" {
            only_ops = true;
        } else if !a.starts_with("--") {
            for (i, c) in a.char_indices().skip(1) {
                if values.contains(c) {
                    let rest = &a[i + c.len_utf8()..];
                    let v = if rest.is_empty() {
                        it.next().cloned()
                    } else {
                        Some(rest.to_owned())
                    };
                    if Some(c) == port_flag {
                        port = v;
                    }
                    break;
                }
            }
        }
    }
    (ops, port)
}

fn without_user(s: &str) -> &str {
    s.rsplit_once('@').map_or(s, |(_, h)| h)
}

/// The host a word names, and a URL's port: `ssh://[user@]host[:port]/…` (also `sftp://`,
/// `scp://`), `[user@]host:path`, or (`bare`) `[user@]host`.
fn host_of(word: &str, bare: bool) -> Option<(&str, Option<String>)> {
    for scheme in ["ssh://", "sftp://", "scp://"] {
        if let Some(rest) = word.strip_prefix(scheme) {
            let authority = without_user(rest.split('/').next().unwrap_or(rest));
            return Some(match authority.split_once(':') {
                Some((h, p)) => (h, Some(p.to_owned())),
                None => (authority, None),
            });
        }
    }
    match word.split_once(':') {
        Some((before, _)) if !before.contains('/') => Some((without_user(before), None)),
        Some(_) => None,
        None => bare.then(|| (without_user(word), None)),
    }
}

/// Most of `ssh.log` kept: past it, the file moves to `ssh.log.1` (the one before is dropped).
const LOG_MAX: u64 = 256 * 1024;

/// One line in `ssh.log` (0600): when, what happened (`event`) and why, in Clio's own words with
/// paths and host names, never a key or a passphrase. A line the log cannot take is dropped.
pub fn log(cfg: &SshCfg, event: &str, why: &str) {
    use std::io::Write;
    if fs::metadata(&cfg.log).is_ok_and(|m| m.len() > LOG_MAX) {
        let _ = fs::rename(&cfg.log, cfg.log.with_extension("log.1"));
    }
    let line = serde_json::json!({"ms": crate::host::now_ms(), "event": event, "why": why});
    let _ = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&cfg.log)
        .and_then(|mut f| writeln!(f, "{line}"));
}

/// The last line of `ssh.log`: (ms, event, why).
pub fn last_logged(cfg: &SshCfg) -> Option<(i64, String, String)> {
    let text = fs::read_to_string(&cfg.log).ok()?;
    let v: serde_json::Value = serde_json::from_str(text.lines().last()?).ok()?;
    Some((
        v["ms"].as_i64()?,
        v["event"].as_str()?.to_owned(),
        v["why"].as_str()?.to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(c: &str) -> Vec<String> {
        c.split_whitespace().map(str::to_owned).collect()
    }

    // S-96: `-R` and `RemoteForward`, whatever they lead to; not what runs at the other end, nor a
    // forward from here.
    #[test]
    fn a_way_back_into_this_machine_is_seen() {
        for c in [
            "ssh -R 2222:localhost:22 h",
            "ssh -R 8080 h",
            "ssh -fNR 8080:localhost:80 h",
            "ssh h -R 8080:localhost:80",
            "ssh -oRemoteForward=8080:localhost:80 h",
            "ssh -o remoteforward=8080:localhost:80 h",
            "autossh -M 0 -N -R 2222:localhost:22 h",
            "/usr/bin/ssh -R 2222:localhost:22 h",
        ] {
            assert!(opens_back(&words(c)), "{c}");
        }
        for c in [
            "ssh h",
            "ssh -L 8080:localhost:80 h",
            "ssh -D 1080 h",
            "ssh h ls -R /srv",
            "ssh h chown -R 1000 /srv",
            "sftp -R 64 h",
            "scp -r a h:",
        ] {
            assert!(!opens_back(&words(c)), "{c}");
        }
    }

    // S-75: what carries an agent or a local socket to the remote end, in every spelling ssh
    // takes; a TCP forward (`opens_back` sees it), a local one and a SOCKS proxy do not.
    #[test]
    fn forwarding_an_agent_or_a_local_socket_is_seen() {
        for c in [
            "ssh -A h",
            "ssh -vA h",
            "ssh -Av h",
            "ssh h -A",
            "ssh -R /r.sock:/l.sock h",
            "ssh -R/r.sock:/l.sock h",
            "ssh -R 8080:/l.sock h",
            "ssh -R 127.0.0.1:8080:/l.sock h",
            "ssh -vR /r:/l h",
            "ssh -o RemoteForward=/r.sock:/l.sock h",
            "ssh -oremoteforward=8080:/l h",
            "ssh -o ForwardAgent=yes h",
            "ssh -oForwardAgent=/tmp/a.sock h",
            "ssh -o forwardagent=yes h",
            "/usr/bin/ssh -A h",
            "scp -A f h:",
            "sftp -A h",
            "scp -o ForwardAgent=yes f h:",
            "ssh-copy-id -o ForwardAgent=yes h",
            "ssh-copy-id -i -o ForwardAgent=yes h",
        ] {
            assert!(forwards(&words(c)), "{c}");
        }
        // `-o` with its value as one word, as the shell hands it over.
        for o in [
            "RemoteForward /r.sock /l.sock",
            "ForwardAgent yes",
            "RemoteForward 80 /l",
        ] {
            let w: Vec<String> = ["ssh", "-o", o, "h"].map(str::to_owned).into();
            assert!(forwards(&w), "{o}");
        }
        for c in [
            "ssh h",
            "ssh -a h",
            "ssh -o ForwardAgent=no h",
            "ssh -o forwardagent=No h",
            "ssh -R 8080:localhost:80 h",
            "ssh -R 0.0.0.0:8080:localhost:80 h",
            "ssh -R /r.sock:localhost:80 h",
            "ssh -R 8080 h",
            "ssh -R localhost:1080 h",
            "ssh -o RemoteForward=8080:localhost:80 h",
            "ssh -L /l.sock:/r.sock h",
            "ssh -L 8080:localhost:80 h",
            "ssh -D 1080 h",
            "ssh -i ~/.ssh/A h",
            "ssh -p 22 h",
            "sftp -R 64 h",
            "rsync -A a h:b",
            "cat -A f",
        ] {
            assert!(!forwards(&words(c)), "{c}");
        }
    }

    // What decides which key a failed line's words name: each destination resolved as the jail's
    // config resolves it.
    #[test]
    fn a_destination_is_looked_up_as_the_jails_config_resolves_it() {
        let config = "Host w\n  HostName git.example\n  Port 2222\n\nHost a\n  HostName 127.0.0.1\n  \
                      Port 2201\n  HostKeyAlias a.example\n\nHost g\n  HostName G.example\n\n\
                      Host *\n  UpdateHostKeys no\n";
        for (dest, want) in [
            ("w", "[git.example]:2222"),
            ("a", "a.example"),
            ("A", "a.example"),
            ("g", "g.example"),
            ("plain.example", "plain.example"),
            ("[h.example]:2201", "[h.example]:2201"),
        ] {
            assert_eq!(lookup(config, dest), want, "{dest}");
        }
    }
}
