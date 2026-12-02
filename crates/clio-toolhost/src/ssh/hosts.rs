//! The hosts that are the person's (design sections 1 and 4): the names their own `known_hosts`
//! answers for, and what a jail gets from them: a copy of those lines, a `config` of concrete
//! blocks, and which key may sign for which host. Read by the person-side process; every run of
//! `ssh -G` on the person's config (which runs its `Match exec` commands) goes in a read-only jail
//! of its own (`Reader`), since a command could have planted one in a file the config includes.
//! A name can come from the model (`named`): no program sees one `valid_candidate` refused, and a
//! value `ssh -G` gives is written into the jail's config only when it is plain.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use clio_node::{HostJail, HostJob, find_in_trusted};

use crate::walls::is_self;

/// Why nothing is permitted when the person's config cannot be read in a jail.
pub const NO_JAIL: &str = "Clio reads the person's ssh config only in a jail of its own, and that jail cannot run here, so Clio's ssh agent permits no host";
/// Why nothing is permitted when reading the person's files took longer than `BUDGET`.
pub const TOO_LONG: &str = "reading the person's ssh files took longer than Clio allows, so Clio's ssh agent permits no host until one of them changes or the person runs clio ssh reload";

/// The most one file of the person's ssh files may hold: a larger one is refused, not read.
pub(crate) const MAX_FILE: u64 = 1 << 20;
/// The most the config and every file it includes may hold together.
const MAX_CONFIG: u64 = 4 << 20;
/// The most entries of a folder the config includes from, or of one the stamp lists.
pub(crate) const MAX_LISTED: usize = 1000;
/// The most names looked at in one build (they go to one jail's command line).
const MAX_CANDIDATES: usize = 1000;
/// How long a whole refresh may take, from its lock. A key program already running when it ends
/// may take 10 s more (`agent::KEY_DEADLINE`), and taking every key out 10 s: 35 s in all, under
/// the 40 s a line waits for that lock (`agent::LOCK_PATIENCE`).
pub(crate) const BUDGET: Duration = Duration::from_secs(15);

/// A file of the person's, read as a file and nothing else: opened without blocking (a FIFO
/// returns at once), checked on the opened descriptor to be a regular file (not a FIFO, a device
/// a link leads to, a socket or a folder), and refused when it holds more than `MAX_FILE`.
pub(crate) fn read_file(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(path)?;
    let m = f.metadata()?;
    let refuse = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_owned());
    if !m.is_file() {
        return Err(refuse("not a regular file"));
    }
    let mut b = Vec::new();
    f.take(MAX_FILE + 1).read_to_end(&mut b)?;
    if b.len() as u64 > MAX_FILE {
        return Err(refuse("larger than 1 MiB"));
    }
    Ok(b)
}

/// What a build may use, and until when.
pub(crate) struct Within<'a> {
    /// The launcher the person's config is read under, Clio's folders hidden there.
    pub(crate) jail: &'a HostJail,
    pub(crate) control: &'a [PathBuf],
    /// A folder of Clio's own: what that jail sees of `~/.ssh` is copied into it.
    pub(crate) stage: &'a Path,
    /// The longest one program may take, and the end of the whole build.
    pub(crate) per_run: Duration,
    pub(crate) until: Instant,
    /// The SSH lab's own throwaway servers on `127.0.0.1` (only `SshCfg::test_lab_loopback_ports`
    /// gives any): they pass the by-name check for this machine, every other check still runs.
    pub(crate) test_lab_ports: &'a [u16],
    /// FOR TESTS ONLY: run with the stage's path right after the batch (product code: `None`).
    pub(crate) after_batch: Option<fn(&Path)>,
}

/// Why nothing is permitted when Clio's own copies went away while a build read them (another
/// process removed them): never a list built on less than the person's files.
pub const VANISHED: &str = "Clio's own copies of the person's ssh files went away while it read them, so Clio's ssh agent permits no host until the next line reads them again";

pub const FORGES: [&str; 4] = ["github.com", "gitlab.com", "bitbucket.org", "codeberg.org"];
/// The only keywords the jail's config may hold.
pub const KEYWORDS: [&str; 13] = [
    "host",
    "hostname",
    "user",
    "port",
    "hostkeyalias",
    "proxyjump",
    "hostkeyalgorithms",
    "pubkeyacceptedalgorithms",
    "kexalgorithms",
    "ciphers",
    "macs",
    "identityfile",
    "identitiesonly",
]; // plus the one `updatehostkeys no` under `Host *`

/// How long one run of `ssh -G` or `ssh-keygen -F` may take (the person's `Match exec`, a name
/// lookup); past it the host is left out.
pub(crate) const DEADLINE: Duration = Duration::from_secs(10);
/// The most recent names of `named` that are looked at.
const MAX_NAMED: usize = 200;

/// What `ssh -G` names a keyword, and how the jail's config writes it, in the block's order.
const WRITTEN: [(&str, &str); 10] = [
    ("hostname", "HostName"),
    ("user", "User"),
    ("port", "Port"),
    ("hostkeyalias", "HostKeyAlias"),
    ("proxyjump", "ProxyJump"),
    ("hostkeyalgorithms", "HostKeyAlgorithms"),
    ("pubkeyacceptedalgorithms", "PubkeyAcceptedAlgorithms"),
    ("kexalgorithms", "KexAlgorithms"),
    ("ciphers", "Ciphers"),
    ("macs", "MACs"),
];

/// A plain host name (`[A-Za-z0-9][A-Za-z0-9._-]*`) or `[name]:port`, at most 255 bytes.
pub fn valid_candidate(s: &str) -> bool {
    if s.len() > 255 {
        return false;
    }
    match s.strip_prefix('[').and_then(|r| r.split_once("]:")) {
        Some((name, port)) => plain(name) && valid_port(port),
        None => plain(s),
    }
}

fn plain(s: &str) -> bool {
    s.len() <= 255
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn valid_port(s: &str) -> bool {
    s.parse::<u16>().is_ok_and(|p| p > 0 && p.to_string() == s)
}

/// A value `ssh -G` gave for a keyword the jail's config writes: plain, or it is not written.
fn valid_value(keyword: &str, v: &str) -> bool {
    match keyword {
        "port" => valid_port(v),
        "proxyjump" => v.split(',').all(plain),
        "hostname" | "user" | "hostkeyalias" => plain(v),
        // An algorithm list, as `ssh -G` prints it in full.
        _ => {
            v.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"@.,_+-".contains(&b))
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub private: PathBuf,
    pub public: PathBuf,
    pub hosts: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct List {
    /// The `known_hosts` lookups permitted (`name` or `[name]:port`), sorted.
    pub hosts: Vec<String>,
    /// Their lines only: the jail's copy and `ssh-add -H`'s file.
    pub known_hosts: String,
    /// The jail's `config`.
    pub config: String,
    /// Each identity with the lookups it may sign for.
    pub keys: Vec<Key>,
    /// Identities not used: no `.pub` beside them, or a file name an identity before them has.
    pub skipped: Vec<PathBuf>,
    /// Every file read, and the folders whose files were looked for (`~/.ssh`, an `Include`d
    /// `<dir>/*`, `own_keys`): for the stamp.
    pub read: Vec<PathBuf>,
    /// Why nothing is permitted although the files may name hosts: a host key of this machine
    /// could not be read, so its own sshd could not be kept out.
    pub problem: Option<String>,
}

/// One candidate the person's `known_hosts` answers for.
struct Host {
    /// The candidate: the jail's `Host` line.
    name: String,
    lookup: String,
    /// Its known_hosts lines.
    lines: Vec<String>,
    /// The block's lines (none for a `[name]:port` candidate), identities apart.
    block: Vec<String>,
    /// The person's config names this host's identities.
    own_ids: bool,
    jumps: Vec<String>,
    /// The identity files that exist.
    ids: Vec<PathBuf>,
}

/// Candidates (config `Host`/`HostName` names, `Include`d files that are a path or `<dir>/*`,
/// `FORGES`, `named`), kept only where the person's `known_hosts`/`known_hosts2` answer
/// (`ssh-keygen -F`), this machine left out by name and by `own_keys/ssh_host_*_key.pub`.
/// `named` is oldest first; only its 200 most recent names are looked at. A host whose `ssh -G`
/// or `ssh-keygen -F` takes longer than 10 s is left out.
/// `ssh -G` on the person's config runs under `jail` (`Reader`), `control` (Clio's own folders)
/// hidden there and `stage` (Clio's own folder) holding its copy of `~/.ssh`; at most `BUDGET`.
pub fn build(
    home: &Path,
    named: &[String],
    own_keys: &Path,
    jail: &HostJail,
    control: &[PathBuf],
    stage: &Path,
) -> List {
    let w = Within {
        jail,
        control,
        stage,
        per_run: DEADLINE,
        until: Instant::now() + BUDGET,
        test_lab_ports: &[],
        after_batch: None,
    };
    build_within(home, named, own_keys, &w)
}

pub(crate) fn build_within(home: &Path, named: &[String], own_keys: &Path, w: &Within) -> List {
    let dir = home.join(".ssh");
    let config = dir.join("config");
    let files = [dir.join("known_hosts"), dir.join("known_hosts2")];
    let mut read = vec![
        config.clone(),
        files[0].clone(),
        files[1].clone(),
        dir.clone(),
        own_keys.to_owned(),
    ];

    let mut candidates = BTreeSet::new();
    let mut got = Got::default();
    // The config itself is read wherever it really lies (a dotfiles link out of `~/.ssh`
    // included), always through the second lock (`secret_like`); but `config_names` judges it as
    // any file (`within`), so when it lies outside, everything it includes is untrusted.
    config_names(
        &config,
        home,
        (0, true),
        &mut read,
        &mut candidates,
        &mut got,
    );
    if let Some(problem) = got.problem.take() {
        return List {
            read,
            problem: Some(problem),
            ..List::default()
        };
    }
    candidates.extend(FORGES.iter().map(|s| (*s).to_owned()));
    candidates.extend(
        named[named.len().saturating_sub(MAX_NAMED)..]
            .iter()
            .cloned(),
    );
    candidates.retain(|c| valid_candidate(c));
    // shortcut: past MAX_CANDIDATES the names sorted last are not looked at; a person with more
    // hosts than that would need a larger jail command line (or several).
    let candidates: Vec<String> = candidates.into_iter().take(MAX_CANDIDATES).collect();

    let (Some(ssh), Some(keygen)) = (find_in_trusted("ssh"), find_in_trusted("ssh-keygen")) else {
        return List {
            read,
            ..List::default()
        };
    };

    // Lines carrying a key the person revoked, or one of this machine's own, are never copied.
    // A known_hosts file that is not a plain file of at most 1 MiB, or that really lies outside
    // `~/.ssh` (a link to a file any command could write), is not used.
    let known: Vec<(PathBuf, Vec<u8>)> = files
        .iter()
        .filter(|f| within(&dir, f))
        .filter_map(|f| read_file(f).ok().map(|b| (f.clone(), b)))
        .collect();
    let mut banned = BTreeSet::new();
    for (_, b) in &known {
        let text = String::from_utf8_lossy(b);
        // ssh reads a marker after leading blanks too.
        for l in text
            .lines()
            .filter(|l| l.trim_start().starts_with("@revoked"))
        {
            banned.extend(l.split_whitespace().nth(3).map(str::to_owned));
        }
    }
    // The one thing that keeps this machine's own sshd out: a key of it that cannot be read
    // permits nothing. No folder, or no host key in it (no sshd here), is no error.
    let refuse = |read: Vec<PathBuf>, why: String| List {
        read,
        problem: Some(format!(
            "this machine's own ssh host keys cannot be read, so Clio's ssh agent permits no \
             host: {why}"
        )),
        ..List::default()
    };
    let mut own = Vec::new();
    match std::fs::read_dir(own_keys) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return refuse(read, format!("{}: {e}", own_keys.display())),
        Ok(entries) => {
            for e in entries {
                let p = match e {
                    Ok(e) => e.path(),
                    Err(e) => return refuse(read, format!("{}: {e}", own_keys.display())),
                };
                let host_key = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("ssh_host_") && n.ends_with("_key.pub"));
                if host_key {
                    own.push(p);
                }
            }
        }
    }
    own.sort();
    for p in own {
        read.push(p.clone());
        let key = match read_file(&p) {
            Ok(b) => String::from_utf8_lossy(&b)
                .split_whitespace()
                .nth(1)
                .map(str::to_owned),
            Err(e) => return refuse(read, format!("{}: {e}", p.display())),
        };
        match key {
            Some(k) => banned.insert(k),
            None => return refuse(read, format!("{}: no key in it", p.display())),
        };
    }

    // What the config's jail sees of `~/.ssh`, and the copies ssh-keygen reads: gone when the
    // build ends, the jail's view as soon as the batch has run (on every path, a panic too).
    let _staged = Gone(w.stage.to_owned());
    let view = Gone(w.stage.join("ssh"));
    let staged = match stage(w.stage, &dir, &got, &known) {
        Ok(s) => s,
        Err(e) => {
            return List {
                read,
                problem: Some(format!("{NO_JAIL} ({e})")),
                ..List::default()
            };
        }
    };
    let cfg = if got
        .texts
        .iter()
        .any(|(p, _, copied)| *p == config && *copied)
        && w.stage.join("ssh/config").is_file()
    {
        config.as_path()
    } else {
        Path::new("/dev/null")
    };
    // Every name's `ssh -G` on the person's config, in one jail.
    let runs: Vec<(&str, &str, Option<&str>)> = candidates
        .iter()
        .filter_map(|c| {
            let (name, port) = split_port(c);
            (!is_self(name)).then_some((c.as_str(), name, port))
        })
        .collect();
    let reader = Reader::new(w, home, &got.refused);
    let given = reader.batch(&ssh, cfg, &runs);
    if let Some(hook) = w.after_batch {
        hook(w.stage);
    }
    // The jail's view gone before its run (bwrap then binds nothing, and ssh reads no config):
    // never taken for the person's own empty config.
    let view_gone = !w.stage.join("ssh/config").is_file() && cfg != Path::new("/dev/null");
    drop(view);
    let given = match given {
        Ok(g) => g,
        Err(problem) => {
            return List {
                read,
                problem: Some(problem),
                ..List::default()
            };
        }
    };
    let late = std::cell::Cell::new(false);
    let left = || {
        let rest = w.until.saturating_duration_since(Instant::now());
        late.set(late.get() || rest.is_zero());
        (!rest.is_zero()).then(|| rest.min(w.per_run))
    };
    let found = |lookup: &str| {
        left().map_or_else(Vec::new, |limit| {
            known_lines(&keygen, &staged, lookup, &banned, limit)
        })
    };
    let mut kept: Vec<Host> = Vec::new();
    for c in &candidates {
        let Some(p) = given.get(c.as_str()) else {
            continue;
        };
        let Some(limit) = left() else { break };
        kept.extend(resolve(p, &ssh, home, c, &found, limit, w.test_lab_ports));
    }
    if late.get() {
        return List {
            read,
            problem: Some(TOO_LONG.to_owned()),
            ..List::default()
        };
    }
    // ssh-keygen's copies (or the whole stage) gone under the build: it found fewer hosts than the
    // person's files hold, and must not be saved as their list.
    if view_gone || !w.stage.join("empty").is_file() || staged.iter().any(|p| !p.is_file()) {
        return List {
            read,
            problem: Some(VANISHED.to_owned()),
            ..List::default()
        };
    }

    // A jump is reached through the jail's own block for it: it must be kept too.
    loop {
        let names: BTreeSet<String> = kept
            .iter()
            .filter(|h| !h.name.starts_with('['))
            .map(|h| h.name.clone())
            .collect();
        let before = kept.len();
        kept.retain(|h| h.jumps.iter().all(|j| names.contains(j)));
        if kept.len() == before {
            break;
        }
    }

    // The jail's `~/.ssh/<name>.pub` holds one public half per file name: the first one wins it.
    let mut keys: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
    let mut taken: BTreeMap<&std::ffi::OsStr, &Path> = BTreeMap::new();
    let mut skipped = BTreeSet::new();
    for h in &kept {
        for id in &h.ids {
            let name = id.file_name().unwrap_or_default();
            if public(id).is_file() && taken.get(name).is_none_or(|p| *p == id.as_path()) {
                taken.insert(name, id);
                keys.entry(id.clone()).or_default().insert(h.lookup.clone());
            } else {
                skipped.insert(id.clone());
            }
        }
    }

    let mut list = List::default();
    let mut config = String::new();
    for h in &kept {
        list.hosts.push(h.lookup.clone());
        for l in &h.lines {
            if !list.known_hosts.lines().any(|x| x == l) {
                list.known_hosts.push_str(l);
                list.known_hosts.push('\n');
            }
        }
        let mut block = h.block.clone();
        if h.own_ids {
            let used: Vec<&PathBuf> = h.ids.iter().filter(|id| keys.contains_key(*id)).collect();
            for id in &used {
                let name = id.file_name().unwrap_or_default().to_string_lossy();
                block.push(format!("IdentityFile ~/.ssh/{name}.pub"));
            }
            if !used.is_empty() {
                block.push("IdentitiesOnly yes".to_owned());
            }
        }
        if !block.is_empty() {
            config.push_str(&format!("Host {}\n", h.name));
            for l in &block {
                config.push_str(&format!("  {l}\n"));
            }
            config.push('\n');
        }
    }
    config.push_str("Host *\n  UpdateHostKeys no\n");
    list.config = config;
    list.hosts.sort();
    list.hosts.dedup();
    for (private, hosts) in keys {
        read.extend([private.clone(), public(&private)]);
        list.keys.push(Key {
            public: public(&private),
            private,
            hosts: hosts.into_iter().collect(),
        });
    }
    read.extend(skipped.iter().cloned());
    list.skipped = skipped.into_iter().collect();
    list.read = read;
    list
}

fn public(private: &Path) -> PathBuf {
    let mut s = private.as_os_str().to_owned();
    s.push(".pub");
    PathBuf::from(s)
}

/// `name` and its port of a `[name]:port` candidate.
fn split_port(cand: &str) -> (&str, Option<&str>) {
    match cand.strip_prefix('[').and_then(|r| r.split_once("]:")) {
        Some((n, p)) => (n, Some(p)),
        None => (cand, None),
    }
}

/// `cand` as the person's own `ssh` would reach it (`p`: what the config's jail said of it), if
/// their `known_hosts` answers for it and every value the jail's block needs is plain; otherwise
/// `None` (the host is left out).
fn resolve(
    p: &[(String, String)],
    ssh: &Path,
    home: &Path,
    cand: &str,
    found: &dyn Fn(&str) -> Vec<String>,
    limit: Duration,
    test_lab_ports: &[u16],
) -> Option<Host> {
    let (name, port) = split_port(cand);
    if is_self(name) {
        return None;
    }
    // What ssh resolves the name to (lowercase, numbers made plain: `0x7f000001` is
    // `127.0.0.1`), with a port or without.
    let this_machine = |hostname: &str, port: &str| {
        let lab = hostname == "127.0.0.1"
            && port
                .parse::<u16>()
                .is_ok_and(|p| test_lab_ports.contains(&p));
        is_self(hostname) && !lab
    };
    let ids = identities(p, home)?;
    if port.is_some() {
        if this_machine(one(p, "hostname")?, one(p, "port")?) {
            return None;
        }
        // A lookup of its own: ssh's port option, with no block of the jail's.
        let lines = found(cand);
        return (!lines.is_empty()).then(|| Host {
            name: cand.to_owned(),
            lookup: cand.to_owned(),
            lines,
            block: Vec::new(),
            own_ids: false,
            jumps: Vec::new(),
            ids,
        });
    }
    if one(p, "proxycommand").is_some_and(|v| v != "none") {
        return None;
    }
    let (hostname, port) = (one(p, "hostname")?, one(p, "port")?);
    if !plain(hostname) || !valid_port(port) || this_machine(hostname, port) {
        return None;
    }
    let lookup = match one(p, "hostkeyalias") {
        Some(alias) => alias.to_owned(),
        None if port == "22" => hostname.to_owned(),
        None => format!("[{hostname}]:{port}"),
    };
    // A `[name]:port` alias is refused below (its block value is not plain).
    if !valid_candidate(&lookup) || is_self(&lookup) {
        return None;
    }
    let lines = found(&lookup);
    if lines.is_empty() {
        return None;
    }
    // What the person's config changes for this name, against no config at all (no file read,
    // no `Match`: it needs no jail).
    let d = ssh_g(ssh, name, None, limit)?;
    let mut block = Vec::new();
    for (k, word) in WRITTEN {
        match one(p, k) {
            Some(v) if one(&d, k) != Some(v) => {
                if !valid_value(k, v) {
                    return None;
                }
                block.push(format!("{word} {v}"));
            }
            _ => {}
        }
    }
    let jumps = one(p, "proxyjump")
        .map(|v| v.split(',').map(str::to_owned).collect())
        .unwrap_or_default();
    Some(Host {
        name: cand.to_owned(),
        lookup,
        lines,
        block,
        own_ids: all(p, "identityfile") != all(&d, "identityfile"),
        jumps,
        ids,
    })
}

/// The identity files `ssh -G` names that exist, `~/` against `home`; `None` when one that
/// exists has a name the jail's `~/.ssh/<name>.pub` cannot carry plainly.
fn identities(g: &[(String, String)], home: &Path) -> Option<Vec<PathBuf>> {
    let mut ids = Vec::new();
    for v in all(g, "identityfile") {
        let path = match v.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None if v.starts_with('/') => PathBuf::from(v),
            None => continue,
        };
        if !path.is_file() {
            continue;
        }
        if !path.file_name()?.to_str().is_some_and(plain) {
            return None;
        }
        ids.push(path);
    }
    Some(ids)
}

/// Where `ssh -G` reads the person's config: ONE launcher job per build (a review's shape): the
/// machine read-only, a private `/tmp` and `/dev`, `/run` hidden, no new privileges, no network
/// (and under bwrap no Unix socket: a seccomp filter; under systemd a socket outside `/run` and
/// `/tmp` can still be opened); Clio's folders (`control`), every credential row of the walls but
/// `~/.ssh`, and under bwrap the system's ssh drop-ins (`walls::UNMAPPED`) hidden. `~/.ssh` (the
/// home's, and the passwd home's when it is another) is Clio's copy (`stage`): the config, the
/// files it includes from inside `~/.ssh`, `known_hosts{,2}` and the `*.pub` files that hold a
/// public key, nothing else. An included file elsewhere that `read_file` refused shows empty.
struct Reader<'a> {
    w: &'a Within<'a>,
    home: PathBuf,
    masks: Vec<PathBuf>,
    binds: Vec<(PathBuf, PathBuf)>,
}

impl<'a> Reader<'a> {
    fn new(w: &'a Within<'a>, home: &Path, refused: &[PathBuf]) -> Self {
        let mut masks = w.control.to_vec();
        masks.extend(crate::walls::closed(home, &["ssh"], &[]).0);
        masks.extend(crate::walls::unmapped(
            Some(w.jail.launcher()),
            crate::walls::UNMAPPED,
        ));
        let mut dests = vec![home.join(".ssh")];
        dests.extend(super::jail_ssh_dir());
        dests.dedup_by(|a, b| a.canonicalize().ok() == b.canonicalize().ok());
        masks.extend(dests.iter().cloned());
        let mut binds: Vec<(PathBuf, PathBuf)> = dests
            .into_iter()
            .map(|d| (w.stage.join("ssh"), d))
            .collect();
        // A refused file the config includes from elsewhere reads empty (a FIFO would hang ssh,
        // `/dev/null` would be refused as nobody's); a folder ssh passes over by itself.
        binds.extend(
            refused
                .iter()
                .filter(|p| !p.starts_with("/tmp") && !p.is_dir())
                .map(|p| (w.stage.join("empty"), p.clone())),
        );
        Self {
            w,
            home: home.to_owned(),
            masks,
            binds,
        }
    }

    /// `ssh -G -F cfg [-p port] -- name` for each of `runs` (`(candidate, name, port)`) in one
    /// jail, each cut at `per_run` (`timeout -s KILL`), the whole at `until`; the parsed output of
    /// each candidate whose run ended well. `Err`: the problem that permits nothing (no jail, too
    /// long, too much output).
    fn batch(
        &self,
        ssh: &Path,
        cfg: &Path,
        runs: &[(&str, &str, Option<&str>)],
    ) -> Result<BTreeMap<String, Vec<(String, String)>>, String> {
        let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
        let cut = find_in_trusted("timeout").map_or_else(String::new, |t| {
            format!(
                "{} -s KILL {} ",
                q(&t.to_string_lossy()),
                self.w.per_run.as_secs().max(1)
            )
        });
        let (ssh, cfg) = (q(&ssh.to_string_lossy()), q(&cfg.to_string_lossy()));
        let mut script = String::new();
        for (i, (_, name, port)) in runs.iter().enumerate() {
            let p = port.map_or_else(String::new, |p| format!(" -p {}", q(p)));
            script.push_str(&format!(
                "echo '@@clio {i}'; {cut}{ssh} -G -F {cfg}{p} -- {}; echo \"@@end {i} $?\"\n",
                q(name)
            ));
        }
        let rest = self.w.until.saturating_duration_since(Instant::now());
        if rest.is_zero() {
            return Err(TOO_LONG.to_owned());
        }
        let job = HostJob {
            command: script,
            cwd: self.home.clone(),
            home: self.home.clone(),
            network: false,
            timeout: Some(rest),
            max_output: 8 << 20,
            masks: self.masks.clone(),
            read_only: true,
            sockets: false,
            shows: vec![],
            login: false,
            env: vec![],
            binds: self.binds.clone(),
        };
        let o = self
            .w
            .jail
            .run(&job)
            .map_err(|e| format!("{NO_JAIL} ({e})"))?;
        if o.timed_out {
            return Err(TOO_LONG.to_owned());
        }
        if o.truncated || o.flooded || !o.success() {
            return Err(format!(
                "{NO_JAIL} (the jail that reads the config did not end well: {})",
                o.stderr.lines().last().unwrap_or("").trim()
            ));
        }
        // Between our own markers: OpenSSH sends an exec's output to /dev/null, and every line
        // `ssh -G` prints starts with a keyword, never with `@`.
        let mut out = BTreeMap::new();
        let (mut at, mut lines): (Option<usize>, Vec<&str>) = (None, Vec::new());
        for l in o.stdout.lines() {
            if let Some(i) = l.strip_prefix("@@clio ").and_then(|n| n.parse().ok()) {
                (at, lines) = (Some(i), Vec::new());
            } else if let Some((i, rc)) = l.strip_prefix("@@end ").and_then(|r| r.split_once(' ')) {
                if at.is_some_and(|a| a.to_string() == i) && rc == "0" {
                    let cand = runs[at.unwrap_or(0)].0.to_owned();
                    out.insert(cand, parse_g(lines.join("\n").as_bytes()));
                }
                at = None;
            } else if at.is_some() {
                lines.push(l);
            }
        }
        Ok(out)
    }
}

/// Clio's copy of what the config's jail may see of `dir` (`~/.ssh`), in `stage/ssh`, made anew:
/// the config and the files it includes from inside `dir` (as `config_names` read them, never a
/// path through `..`), `known_hosts{,2}` (`known`), and each `*.pub` of `dir` that holds only
/// public keys; and `stage/empty`. Every file 0600. The paths of the known_hosts copies.
fn stage(
    stage: &Path,
    dir: &Path,
    got: &Got,
    known: &[(PathBuf, Vec<u8>)],
) -> Result<Vec<PathBuf>, String> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let e = |p: &Path, x: std::io::Error| format!("{}: {x}", p.display());
    match std::fs::remove_dir_all(stage) {
        Err(x) if x.kind() != std::io::ErrorKind::NotFound => return Err(e(stage, x)),
        _ => {}
    }
    let mk = |d: &Path| {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(d)
            .map_err(|x| e(d, x))
    };
    let put_in = |under: &str, rel: &Path, bytes: &[u8]| -> Result<PathBuf, String> {
        let to = stage.join(under).join(rel);
        if let Some(parent) = to.parent() {
            mk(parent)?;
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&to)
            .and_then(|mut f| std::io::Write::write_all(&mut f, bytes))
            .map_err(|x| e(&to, x))?;
        Ok(to)
    };
    let put = |rel: &Path, bytes: &[u8]| put_in("ssh", rel, bytes);
    mk(&stage.join("ssh"))?;
    let plain = |rel: &Path| {
        rel.components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    };
    let mut done: BTreeSet<PathBuf> = BTreeSet::new();
    for (p, bytes, copied) in &got.texts {
        if *copied
            && let Ok(rel) = p.strip_prefix(dir)
            && plain(rel)
            && !secret_like(p, bytes, &got.identities, dir)
            && done.insert(rel.to_owned())
        {
            put(rel, bytes)?;
        }
    }
    // ssh-keygen's copies apart: they outlive the jail's view.
    let mut copies = Vec::new();
    for (p, bytes) in known {
        if let Ok(rel) = p.strip_prefix(dir)
            && !secret_like(p, bytes, &got.identities, dir)
            && done.insert(rel.to_owned())
        {
            put(rel, bytes)?;
            copies.push(put_in("kh", rel, bytes)?);
        }
    }
    for entry in std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .take(1000)
    {
        let name = entry.file_name();
        let rel = Path::new(&name);
        if rel.extension().is_some_and(|x| x == "pub")
            && !done.contains(rel)
            && let Ok(bytes) = read_file(&entry.path())
            && public_only(&bytes)
        {
            put(rel, &bytes)?;
        }
    }
    let empty = stage.join("empty");
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&empty)
        .map_err(|x| e(&empty, x))?;
    Ok(copies)
}

/// The file names ssh tries in `~/.ssh` when the config names no identity.
const DEFAULT_IDENTITIES: [&str; 7] = [
    "id_rsa",
    "id_ecdsa",
    "id_ecdsa_sk",
    "id_ed25519",
    "id_ed25519_sk",
    "id_dsa",
    "id_xmss",
];

/// The second lock: whatever named it, a file is never copied into the config's jail when it
/// looks like a private key: a private-key header anywhere in it (OpenSSH, PEM, PKCS#8, RFC 4716
/// all say `PRIVATE KEY`; PuTTY its own), a `.pub` beside it, or a name the config gives as an
/// identity file (or ssh's own default names in `~/.ssh`).
fn secret_like(p: &Path, bytes: &[u8], identities: &[PathBuf], dir: &Path) -> bool {
    let has = |n: &[u8]| bytes.windows(n.len()).any(|w| w == n);
    let real = p.canonicalize().ok();
    let named = |q: &Path| q == p || (real.is_some() && q.canonicalize().ok() == real);
    has(b"PRIVATE KEY")
        || has(b"PuTTY-User-Key-File")
        || std::fs::symlink_metadata(public(p)).is_ok()
        || identities.iter().any(|q| named(q))
        || DEFAULT_IDENTITIES.iter().any(|n| named(&dir.join(n)))
}

/// Removes its folder when dropped: on every way out, a panic too.
struct Gone(PathBuf);

impl Drop for Gone {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Every line of `b` that is not blank is `<key type> <base64> [comment]`: a public key file.
fn public_only(b: &[u8]) -> bool {
    let text = String::from_utf8_lossy(b);
    let mut any = false;
    for l in text.lines().filter(|l| !l.trim().is_empty()) {
        let mut w = l.split_whitespace();
        let (Some(kind), Some(blob)) = (w.next(), w.next()) else {
            return false;
        };
        let kind_ok = ["ssh-", "ecdsa-sha2-", "sk-ssh-", "sk-ecdsa-"]
            .iter()
            .any(|k| kind.starts_with(k));
        let blob_ok = blob.len() >= 16
            && blob
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='));
        if !kind_ok || !blob_ok {
            return false;
        }
        any = true;
    }
    any
}

fn parse_g(out: &[u8]) -> Vec<(String, String)> {
    String::from_utf8_lossy(out)
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// `ssh -G -F /dev/null` for `name`, outside any jail: no config file is read (not the system's
/// either), so no `Match` runs. The person's config goes only through `Reader::ssh_g`.
fn ssh_g(
    ssh: &Path,
    name: &str,
    port: Option<&str>,
    limit: Duration,
) -> Option<Vec<(String, String)>> {
    let mut c = clio_core::child::command(ssh);
    c.env_clear().arg("-G").arg("-F").arg("/dev/null");
    if let Some(p) = port {
        c.arg("-p").arg(p);
    }
    let out = run(c.arg("--").arg(name), limit)?;
    Some(parse_g(&out))
}

fn one<'a>(g: &'a [(String, String)], k: &str) -> Option<&'a str> {
    g.iter().find(|(x, _)| x == k).map(|(_, v)| v.as_str())
}

fn all<'a>(g: &'a [(String, String)], k: &str) -> Vec<&'a str> {
    g.iter()
        .filter(|(x, _)| x == k)
        .map(|(_, v)| v.as_str())
        .collect()
}

/// The lines of `files` that answer for `lookup` (`ssh-keygen -F`, hashed ones too), with no
/// marker line (`@cert-authority`, `@revoked`) and none carrying a `banned` key. A plain line is
/// written for `lookup` alone (`<lookup> <type> <key>`), so the copy names no other host; a
/// hashed one names one host already.
fn known_lines(
    keygen: &Path,
    files: &[PathBuf],
    lookup: &str,
    banned: &BTreeSet<String>,
    limit: Duration,
) -> Vec<String> {
    let mut lines = Vec::new();
    for f in files.iter().filter(|f| f.is_file()) {
        let mut c = clio_core::child::command(keygen);
        c.env_clear().arg("-f").arg(f).arg("-F").arg(lookup);
        let Some(out) = run(&mut c, limit) else {
            continue;
        };
        for l in String::from_utf8_lossy(&out).lines() {
            // ssh reads a marker after leading blanks too.
            let l = l.trim_start();
            if l.is_empty() || l.starts_with('#') || l.starts_with('@') {
                continue;
            }
            let f: Vec<&str> = l.split_whitespace().collect();
            let (Some(name), Some(kind), Some(key)) = (f.first(), f.get(1), f.get(2)) else {
                continue;
            };
            if banned.contains(*key) {
                continue;
            }
            let name = if name.starts_with("|1|") {
                name
            } else {
                lookup
            };
            lines.push(format!("{name} {kind} {key}"));
        }
    }
    lines
}

/// The run's standard output, when it ended well within `limit`. Past it, the run's whole
/// process group (the person's `Match exec` commands too) is killed and the run counts as failed.
fn run(c: &mut clio_core::child::Command, limit: Duration) -> Option<Vec<u8>> {
    let mut child = c
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    // The end of its output is the event waited for: no polling.
    std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        let _ = tx.send(b);
    });
    match rx.recv_timeout(limit) {
        Ok(b) => child.wait().ok()?.success().then_some(b),
        Err(_) => {
            // `child::command` makes the child the leader of a process group of its own.
            let _ = rustix::process::kill_process_group(
                rustix::process::Pid::from_child(&child),
                rustix::process::Signal::KILL,
            );
            let _ = child.wait();
            None
        }
    }
}

/// What `config_names` read.
#[derive(Default)]
struct Got {
    /// Each file read, its bytes, and whether it may be copied into the config's jail: the
    /// config itself, or a file reached from it through includes that never left `~/.ssh` (a
    /// file outside it is any command's to write, so nothing it names is copied).
    texts: Vec<(PathBuf, Vec<u8>, bool)>,
    /// Included files it refused (not a regular file, too large, past `MAX_CONFIG`).
    refused: Vec<PathBuf>,
    total: u64,
    /// The identity files the config names in a form Clio reads exactly: never copied.
    identities: Vec<PathBuf>,
    /// Why nothing may be permitted (an included folder too large to list).
    problem: Option<String>,
}

/// The `Host` and `HostName` names of the person's config and of the files it includes, as
/// candidates, and its `IdentityFile`s. An `Include` is followed only in the forms `words` reads
/// as OpenSSH does (a path, `~/…`, a path relative to `~/.ssh`, `*` and `?` in the last part);
/// any other is not followed (what it names is absent from the config's jail: its hosts left
/// out). Each file through `read_file`; an included file it refuses is not read (and reads empty
/// in the config's jail). `trusted`: every file on the way here lies inside `~/.ssh`.
fn config_names(
    path: &Path,
    home: &Path,
    (depth, trusted): (usize, bool),
    read: &mut Vec<PathBuf>,
    out: &mut BTreeSet<String>,
    got: &mut Got,
) {
    let bytes = match read_file(path) {
        Ok(b) if got.total + b.len() as u64 <= MAX_CONFIG => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        _ => {
            got.refused.push(path.to_owned());
            if depth > 0 {
                read.push(path.to_owned());
            }
            return;
        }
    };
    got.total += bytes.len() as u64;
    if depth > 0 {
        read.push(path.to_owned());
    }
    let inside = trusted && within(&home.join(".ssh"), path);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    got.texts
        .push((path.to_owned(), bytes, depth == 0 || inside));
    for line in text.lines() {
        // Names are only candidates: any word counts.
        let mut plain = line
            .trim()
            .splitn(2, |c: char| c.is_whitespace() || c == '=');
        if matches!(
            plain.next().unwrap_or("").to_lowercase().as_str(),
            "host" | "hostname"
        ) {
            out.extend(
                plain
                    .next()
                    .unwrap_or("")
                    .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
                    .split_whitespace()
                    .map(|a| a.trim_matches('"').to_owned()),
            );
        }
        let Some((keyword, args)) = words(line) else {
            continue;
        };
        match keyword.as_str() {
            "identityfile" => {
                for a in &args {
                    got.identities.extend(identity(a, home));
                }
            }
            // OpenSSH's own bound on nested includes.
            "include" if depth < 16 => {
                for a in &args {
                    let (folder, files) = match included(a, home) {
                        Ok(x) => x,
                        Err(e) => {
                            got.problem.get_or_insert(e);
                            continue;
                        }
                    };
                    read.extend(folder.filter(|f| !read.contains(f)));
                    for p in files {
                        if !read.contains(&p) {
                            config_names(&p, home, (depth + 1, inside), read, out, got);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// `path`, as named, never leaves `dir`: it is written under `dir` (no `..`), and every step of
/// it below `dir` (each folder it is listed in, and the file itself) really lies in `dir`. So no
/// link is followed across the border either way: a link in `dir` leading out is out, and so is
/// an entry of a folder outside `dir` (one a link of `dir` leads to) leading back in, since that
/// entry is any command's to change. `dir` itself may be a link (see `ssh::check_home`).
fn within(dir: &Path, path: &Path) -> bool {
    let (Ok(real), Ok(rel)) = (dir.canonicalize(), path.strip_prefix(dir)) else {
        return false;
    };
    let mut at = dir.to_path_buf();
    for c in rel.components() {
        let std::path::Component::Normal(c) = c else {
            return false;
        };
        at.push(c);
        if !at.canonicalize().is_ok_and(|r| r.starts_with(&real)) {
            return false;
        }
    }
    true
}

/// A config line's keyword (lowercase) and arguments, only where Clio reads them exactly as
/// OpenSSH does (checked against OpenSSH 10.6, see the task 6 report): words split on spaces and
/// tabs only, a word starting with `#` ending the line, the keyword followed by blanks and at most
/// one `=`. `None` for a blank or comment line, and for any line ssh may read otherwise, skip
/// (with `IgnoreUnknown`) or read with quoting, escapes or expansions Clio does not follow: a byte
/// that is not ASCII (a no-break space), a control character but a tab (a form feed, a CR left
/// inside the line), a quote, a backslash, `$`, `%`, a backtick, `[`, `]`, `{`, `}`, a second
/// `=`, or a word starting with `~` but not `~/`.
fn words(line: &str) -> Option<(String, Vec<String>)> {
    if line
        .bytes()
        .any(|b| !b.is_ascii() || (b.is_ascii_control() && b != b'\t'))
    {
        return None;
    }
    let line = line.trim_start_matches([' ', '\t']);
    let end = line.find([' ', '\t', '='])?;
    let (keyword, rest) = line.split_at(end);
    if keyword.is_empty() || keyword.starts_with('#') {
        return None;
    }
    let rest = rest.trim_start_matches([' ', '\t']);
    let rest = rest
        .strip_prefix('=')
        .map_or(rest, |r| r.trim_start_matches([' ', '\t']));
    if rest.starts_with('=') {
        return None;
    }
    let mut args = Vec::new();
    for w in rest.split([' ', '\t']).filter(|w| !w.is_empty()) {
        if w.starts_with('#') {
            break;
        }
        let unsure = w.contains(['"', '\'', '\\', '$', '%', '`', '[', ']', '{', '}'])
            || (w.starts_with('~') && !w.starts_with("~/"));
        if unsure {
            return None;
        }
        args.push(w.to_owned());
    }
    Some((keyword.to_lowercase(), args))
}

/// Where an `IdentityFile` argument read plainly lands: `~/` against `home`, absolute as is, a
/// bare name both in `~/.ssh` and as written.
fn identity(arg: &str, home: &Path) -> Vec<PathBuf> {
    match arg.strip_prefix("~/") {
        Some(rest) => vec![home.join(rest)],
        None if arg.starts_with('/') => vec![PathBuf::from(arg)],
        None => vec![home.join(".ssh").join(arg), PathBuf::from(arg)],
    }
}

/// An `Include` argument (as `words` gave it): its files, a path or the entries of `<dir>` its
/// last part matches (`*` and `?`; a name starting with `.` only when the pattern does, as ssh's
/// glob), with that folder (whose new entries are a change). A pattern elsewhere in the path is
/// not followed. `Err`: a folder with more than 1000 entries, refused rather than read in part.
fn included(arg: &str, home: &Path) -> Result<(Option<PathBuf>, Vec<PathBuf>), String> {
    let path = match arg.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if arg.starts_with('/') => PathBuf::from(arg),
        None if arg.starts_with('~') => return Ok((None, Vec::new())),
        None => home.join(".ssh").join(arg),
    };
    let glob = |s: &str| s.contains(['*', '?', '[']);
    if !glob(arg) {
        return Ok((None, vec![path]));
    }
    let (Some(parent), Some(pattern)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
    else {
        return Ok((None, Vec::new()));
    };
    if glob(&parent.to_string_lossy()) || pattern.contains('[') {
        return Ok((None, Vec::new()));
    }
    let entries: Vec<std::fs::DirEntry> = std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .take(MAX_LISTED + 1)
        .collect();
    if entries.len() > MAX_LISTED {
        return Err(format!(
            "{} holds more than {MAX_LISTED} entries, so Clio's ssh agent permits no host",
            parent.display()
        ));
    }
    let mut files: Vec<PathBuf> = entries
        .iter()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            (pattern.starts_with('.') || !name.starts_with('.')) && matches(pattern, &name)
        })
        .map(std::fs::DirEntry::path)
        .collect();
    files.sort();
    Ok((Some(parent.to_owned()), files))
}

/// `name` against a pattern of `*` (any run) and `?` (one character).
fn matches(pattern: &str, name: &str) -> bool {
    match pattern.chars().next() {
        None => name.is_empty(),
        Some('*') => (0..=name.len())
            .filter(|i| name.is_char_boundary(*i))
            .any(|i| matches(&pattern[1..], &name[i..])),
        Some(c) => {
            let mut n = name.chars();
            n.next().is_some_and(|x| c == '?' || c == x)
                && matches(&pattern[c.len_utf8()..], n.as_str())
        }
    }
}

/// `<passwd home>/.ssh`, from `ssh -G -F /dev/null -- localhost`'s `userknownhostsfile`.
pub fn passwd_ssh_dir() -> Option<PathBuf> {
    let ssh = find_in_trusted("ssh")?;
    let g = ssh_g(&ssh, "localhost", None, DEADLINE)?;
    let file = PathBuf::from(one(&g, "userknownhostsfile")?.split_whitespace().next()?);
    let dir = file.parent()?;
    (dir.is_absolute() && dir.ends_with(".ssh")).then(|| dir.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clio_node::find_in_trusted;
    use std::fs;
    use tempfile::TempDir;

    /// A home of the test's own. `ssh -G` and `ssh-keygen` only ever read files under it.
    struct Fx {
        dir: TempDir,
        home: PathBuf,
        /// Where `ssh -G` reads the config.
        jail: HostJail,
    }

    /// The fixture, or `None` (SKIPPED; a failure under `CLIO_REQUIRE_JAIL`) without the tools.
    fn fx() -> Option<Fx> {
        if find_in_trusted("ssh").is_none() || find_in_trusted("ssh-keygen").is_none() {
            assert!(
                std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
                "CLIO_REQUIRE_JAIL is set and ssh or ssh-keygen is not in the system folders"
            );
            eprintln!("SKIPPED (no ssh or ssh-keygen in the system folders)");
            return None;
        }
        let jail = match HostJail::with(clio_node::Launcher::Bwrap) {
            Ok(j) => j,
            Err(why) => {
                assert!(
                    std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
                    "CLIO_REQUIRE_JAIL is set and bwrap is not here: {why}"
                );
                eprintln!("SKIPPED (no bwrap to read the config in): {why}");
                return None;
            }
        };
        // Beside the test binary, not in `/tmp`: the jail that reads the config has its own.
        let exe = std::env::current_exe().unwrap();
        let dir = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(home.join(".ssh")).unwrap();
        Some(Fx { dir, home, jail })
    }

    impl Fx {
        fn ssh(&self) -> PathBuf {
            self.home.join(".ssh")
        }

        /// A throwaway key at `path` (no passphrase); its `type blob`.
        fn key_at(&self, path: &Path) -> String {
            let out = clio_core::child::command(find_in_trusted("ssh-keygen").unwrap())
                .env_clear()
                .args(["-q", "-t", "ed25519", "-N", "", "-C", "", "-f"])
                .arg(path)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            let public = fs::read_to_string(path.with_extension("pub")).unwrap();
            public
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ")
        }

        fn key(&self, name: &str) -> String {
            fs::create_dir_all(self.dir.path().join("keys")).unwrap();
            self.key_at(&self.dir.path().join("keys").join(name))
        }

        fn write(&self, name: &str, text: &str) {
            let p = self.ssh().join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }

        fn own(&self) -> PathBuf {
            self.dir.path().join("own")
        }

        /// Clio's own folder for the config jail's copy of `~/.ssh`.
        fn stage(&self) -> PathBuf {
            self.dir.path().join("stage")
        }

        /// What a build would copy into the config's jail (made, listed: the build itself
        /// removes it).
        fn copy(&self) -> Vec<String> {
            let dir = self.ssh();
            let config = dir.join("config");
            let (mut read, mut out, mut got) = (Vec::new(), BTreeSet::new(), Got::default());
            config_names(
                &config,
                &self.home,
                (0, true),
                &mut read,
                &mut out,
                &mut got,
            );
            let known: Vec<(PathBuf, Vec<u8>)> = ["known_hosts", "known_hosts2"]
                .iter()
                .map(|n| dir.join(n))
                .filter_map(|p| read_file(&p).ok().map(|b| (p, b)))
                .collect();
            stage(&self.stage(), &dir, &got, &known).unwrap();
            let copy = self.stage().join("ssh");
            let mut seen: Vec<String> = Vec::new();
            let mut todo = vec![copy.clone()];
            while let Some(d) = todo.pop() {
                for e in fs::read_dir(&d).unwrap().flatten() {
                    if e.file_type().unwrap().is_dir() {
                        todo.push(e.path());
                    } else {
                        seen.push(e.path().strip_prefix(&copy).unwrap().display().to_string());
                    }
                }
            }
            seen.sort();
            seen
        }

        fn build(&self, named: &[&str]) -> List {
            let named: Vec<String> = named.iter().map(|s| (*s).to_owned()).collect();
            build(
                &self.home,
                &named,
                &self.own(),
                &self.jail,
                &[],
                &self.stage(),
            )
        }
    }

    /// The lines of `host`'s block in the jail's config, or `None` without one.
    fn block<'a>(config: &'a str, host: &str) -> Option<Vec<&'a str>> {
        let mut lines = config.lines();
        lines.find(|l| *l == format!("Host {host}"))?;
        Some(
            lines
                .take_while(|l| !l.trim().is_empty() && !l.starts_with("Host "))
                .map(str::trim)
                .collect(),
        )
    }

    fn sorted_lines(s: &str) -> Vec<&str> {
        let mut v: Vec<&str> = s.lines().collect();
        v.sort_unstable();
        v
    }

    /// `a.example` plain, `b` at `[b.example]:2222` through an `Include`d `<dir>/*`.
    fn plain_and_port(f: &Fx) -> (String, String) {
        let (k1, k2) = (f.key("k1"), f.key("k2"));
        f.write(
            "known_hosts",
            &format!("a.example {k1}\n[b.example]:2222 {k2}\n"),
        );
        let conf_d = f.ssh().join("conf.d");
        f.write("config", &format!("Include {}/*\n", conf_d.display()));
        f.write("conf.d/b", "Host b\n  HostName b.example\n  Port 2222\n");
        (k1, k2)
    }

    #[test]
    fn plain_and_port_entries_become_lookups() {
        let Some(f) = fx() else { return };
        let (k1, k2) = plain_and_port(&f);
        let list = f.build(&["a.example"]);
        assert_eq!(list.hosts, ["[b.example]:2222", "a.example"]);
        let want = format!("[b.example]:2222 {k2}\na.example {k1}\n");
        assert_eq!(sorted_lines(&list.known_hosts), sorted_lines(&want));
        assert_eq!(
            block(&list.config, "b").unwrap(),
            ["HostName b.example", "Port 2222"]
        );
        assert!(list.read.contains(&f.ssh().join("conf.d/b")), "{list:?}");
    }

    #[test]
    fn hashed_entries_are_found_by_name() {
        let Some(f) = fx() else { return };
        plain_and_port(&f);
        let kh = f.ssh().join("known_hosts");
        let out = clio_core::child::command(find_in_trusted("ssh-keygen").unwrap())
            .env_clear()
            .arg("-H")
            .arg("-f")
            .arg(&kh)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        fs::remove_file(f.ssh().join("known_hosts.old")).unwrap();
        let hashed = fs::read_to_string(&kh).unwrap();
        assert!(hashed.lines().all(|l| l.starts_with("|1|")), "{hashed}");
        let list = f.build(&["a.example"]);
        assert_eq!(list.hosts, ["[b.example]:2222", "a.example"]);
        assert_eq!(sorted_lines(&list.known_hosts), sorted_lines(&hashed));
    }

    #[test]
    fn this_machine_is_never_permitted() {
        let Some(f) = fx() else { return };
        let (k1, k2, own) = (f.key("k1"), f.key("k2"), f.key("own"));
        let name = fs::read_to_string("/etc/hostname").unwrap_or_default();
        let name = name.trim();
        let mut selves = vec![
            "localhost",
            "127.0.0.1",
            "[127.0.0.1]:2201",
            "[localhost]:2201",
            "::1",
            "localhost.",
            "localhost.localdomain",
            "ip6-localhost",
            "ip6-loopback",
            "foo.localhost",
        ];
        if !name.is_empty() {
            selves.push(name);
        }
        let mut kh: String = selves.iter().map(|s| format!("{s} {k1}\n")).collect();
        kh.push_str(&format!("own.example {own}\na.example {k2}\n"));
        f.write("known_hosts", &kh);
        f.write(
            "config",
            "Host loop\n  HostName localhost\n  Port 2201\n\
             Host alias\n  HostName a.example\n  HostKeyAlias localhost\n",
        );
        fs::create_dir_all(f.own()).unwrap();
        fs::write(
            f.own().join("ssh_host_ed25519_key.pub"),
            format!("{own} root@here\n"),
        )
        .unwrap();
        let mut named = selves.clone();
        named.extend(["own.example", "a.example"]);
        let list = f.build(&named);
        assert_eq!(list.hosts, ["a.example"]);
        assert_eq!(list.known_hosts, format!("a.example {k2}\n"));
        assert!(block(&list.config, "loop").is_none(), "{}", list.config);
        assert!(block(&list.config, "alias").is_none(), "{}", list.config);
    }

    #[test]
    fn revoked_and_ca_lines_are_left_out() {
        let Some(f) = fx() else { return };
        let (k1, k2, k3) = (f.key("k1"), f.key("k2"), f.key("k3"));
        let (k4, k5) = (f.key("k4"), f.key("k5"));
        // ssh reads a marker after leading blanks too; `b` keeps the key that is not revoked.
        f.write(
            "known_hosts",
            &format!(
                "# a note\na.example {k1}\nc.example {k2}\nb.example {k4}\nb.example {k5}\n  \
                 @revoked * {k5}\n\t@cert-authority *.example {k3}\n"
            ),
        );
        f.write("known_hosts2", &format!("@revoked * {k1}\n"));
        let list = f.build(&["a.example", "b.example", "c.example"]);
        assert_eq!(list.hosts, ["b.example", "c.example"]);
        let want = format!("b.example {k4}\nc.example {k2}\n");
        assert_eq!(sorted_lines(&list.known_hosts), sorted_lines(&want));
    }

    #[test]
    fn the_config_holds_only_the_allowed_keywords() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.write(
            "known_hosts",
            &format!("p.example {k1}\nq.example {k1}\nr.example {k1}\n"),
        );
        f.write(
            "config",
            "Host p\n  HostName p.example\n  ProxyCommand nc %h %p\n\
             Host q\n  HostName q.example\n  LocalCommand echo hi\n  PermitLocalCommand yes\n  \
             ControlPath /tmp/x\n  IdentityAgent /tmp/agent\n  LocalForward 8080 localhost:80\n\
             Match exec \"false\"\n  User nobody\n\
             Host r\n  HostName r.example\n  User git\n",
        );
        let list = f.build(&[]);
        let mut under_star = false;
        for line in list.config.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line == "Host *" {
                under_star = true;
                continue;
            }
            if under_star {
                assert_eq!(line, "UpdateHostKeys no", "{}", list.config);
                continue;
            }
            let word = line.split_whitespace().next().unwrap().to_lowercase();
            assert!(KEYWORDS.contains(&word.as_str()), "{line}\n{}", list.config);
        }
        assert!(under_star, "{}", list.config);
        let lower = list.config.to_lowercase();
        for bad in [
            "proxycommand",
            "localcommand",
            "exec",
            "controlpath",
            "identityagent",
            "localforward",
            "permitlocalcommand",
        ] {
            assert!(!lower.contains(bad), "{bad}\n{}", list.config);
        }
        assert_eq!(block(&list.config, "q").unwrap(), ["HostName q.example"]);
        assert_eq!(
            block(&list.config, "r").unwrap(),
            ["HostName r.example", "User git"]
        );
        // A host that needs a program to reach it is not Clio's commands' to reach.
        assert!(block(&list.config, "p").is_none(), "{}", list.config);
    }

    #[test]
    fn proxyjump_only_to_a_permitted_host() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.write(
            "known_hosts",
            &format!("a.example {k1}\nc.example {k1}\nd.example {k1}\n"),
        );
        f.write(
            "config",
            "Host a\n  HostName a.example\n\
             Host c\n  HostName c.example\n  ProxyJump a\n\
             Host d\n  HostName d.example\n  ProxyJump z\n\
             Host z\n  HostName z.example\n",
        );
        let list = f.build(&[]);
        assert_eq!(
            block(&list.config, "c").unwrap(),
            ["HostName c.example", "ProxyJump a"]
        );
        assert!(block(&list.config, "d").is_none(), "{}", list.config);
    }

    #[test]
    fn identity_only_where_the_person_names_one() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.key_at(&f.ssh().join("work"));
        // A default key, which `a` and `w.example` use without naming it.
        f.key_at(&f.ssh().join("id_ed25519"));
        f.write("known_hosts", &format!("w.example {k1}\na.example {k1}\n"));
        f.write(
            "config",
            "Host w\n  HostName w.example\n  IdentityFile ~/.ssh/work\n\
             Host a\n  HostName a.example\n",
        );
        let list = f.build(&[]);
        let w = block(&list.config, "w").unwrap();
        assert!(w.contains(&"IdentityFile ~/.ssh/work.pub"), "{w:?}");
        assert!(w.contains(&"IdentitiesOnly yes"), "{w:?}");
        let a = block(&list.config, "a").unwrap();
        assert!(
            a.iter().all(|l| !l.starts_with("Identit")),
            "{}",
            list.config
        );
        let work = list.keys.iter().find(|k| k.private == f.ssh().join("work"));
        assert_eq!(
            work,
            Some(&Key {
                private: f.ssh().join("work"),
                public: f.ssh().join("work.pub"),
                hosts: vec!["w.example".into()],
            })
        );
    }

    #[test]
    fn algorithms_only_where_the_person_changes_them() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.write(
            "known_hosts",
            &format!("old.example {k1}\na.example {k1}\n"),
        );
        f.write(
            "config",
            "Host old\n  HostName old.example\n  HostKeyAlgorithms +ssh-rsa\n\
             Host a\n  HostName a.example\n",
        );
        let list = f.build(&[]);
        let old = block(&list.config, "old").unwrap();
        assert!(
            old.iter()
                .any(|l| l.starts_with("HostKeyAlgorithms ") && l.contains("ssh-rsa")),
            "{old:?}"
        );
        const ALGORITHMS: [&str; 5] = [
            "hostkeyalgorithms",
            "pubkeyacceptedalgorithms",
            "kexalgorithms",
            "ciphers",
            "macs",
        ];
        let mut host = "";
        for line in list.config.lines() {
            if let Some(h) = line.strip_prefix("Host ") {
                host = h;
            }
            let word = line.split_whitespace().next().unwrap_or("").to_lowercase();
            if ALGORITHMS.contains(&word.as_str()) {
                assert_eq!(host, "old", "{}", list.config);
            }
        }
    }

    #[test]
    fn wildcards_and_match_give_concrete_blocks_only() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.write("known_hosts", &format!("a.example {k1}\nx.example {k1}\n"));
        f.write(
            "config",
            "Match host x.example\n  User y\n\
             Host *.example !n.example\n  User git\n\
             Host x?y\n  Port 2200\n",
        );
        let list = f.build(&["a.example", "x.example"]);
        for line in list.config.lines() {
            if let Some(h) = line.strip_prefix("Host ")
                && h != "*"
            {
                assert!(!h.contains(['*', '?', '!']), "{}", list.config);
            }
        }
        assert_eq!(list.config.matches("Host *").count(), 1, "{}", list.config);
        assert_eq!(block(&list.config, "a.example").unwrap(), ["User git"]);
        assert_eq!(block(&list.config, "x.example").unwrap(), ["User y"]);
    }

    #[test]
    fn a_key_without_its_public_half_is_skipped() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        let private = f.ssh().join("id_ed25519");
        f.key_at(&private);
        fs::remove_file(f.ssh().join("id_ed25519.pub")).unwrap();
        f.write("known_hosts", &format!("a.example {k1}\n"));
        let list = f.build(&["a.example"]);
        assert_eq!(list.hosts, ["a.example"]);
        assert!(list.keys.is_empty(), "{:?}", list.keys);
        assert_eq!(list.skipped, [private]);
    }

    #[test]
    fn a_candidate_that_is_not_a_plain_host_name_is_never_used() {
        let long = "a".repeat(300);
        let bad = [
            "-oProxyCommand=x",
            "a;b",
            "$(x)",
            "%h",
            "a b",
            "`x`",
            long.as_str(),
            "[a]:99999",
        ];
        for b in bad {
            assert!(!valid_candidate(b), "{b}");
        }
        for good in ["github.com", "my-host_1", "[h.example]:2222"] {
            assert!(valid_candidate(good), "{good}");
        }
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        let mut kh: String = bad
            .iter()
            .filter(|b| !b.contains(' '))
            .map(|b| format!("{b} {k1}\n"))
            .collect();
        kh.push_str(&format!("a.example {k1}\n"));
        f.write("known_hosts", &kh);
        let mut named = bad.to_vec();
        named.push("a.example");
        let list = f.build(&named);
        assert_eq!(list.hosts, ["a.example"]);
    }

    #[test]
    fn the_copy_names_only_the_permitted_hosts() {
        let Some(f) = fx() else { return };
        let (k1, k2) = (f.key("k1"), f.key("k2"));
        f.write(
            "known_hosts",
            &format!("a.example,localhost,other.example {k1}\n*.wild {k2}\n"),
        );
        let list = f.build(&["a.example", "x.wild"]);
        assert_eq!(list.hosts, ["a.example", "x.wild"]);
        let want = format!("a.example {k1}\nx.wild {k2}\n");
        assert_eq!(sorted_lines(&list.known_hosts), sorted_lines(&want));
    }

    #[test]
    fn a_slow_match_exec_is_cut_at_the_deadline() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.write("known_hosts", &format!("slow.example {k1}\n"));
        f.write(
            "config",
            "Match host slow.example exec \"sleep 120\"\n  User slowpoke\n",
        );
        let named = vec!["slow.example".to_owned()];
        // Past the deadline the run is killed and the host left out; without one, the sleep
        // ends, the match holds and the host is permitted.
        let stage = f.stage();
        let w = Within {
            jail: &f.jail,
            control: &[],
            stage: &stage,
            per_run: Duration::from_secs(1),
            until: Instant::now() + BUDGET,
            test_lab_ports: &[],
            after_batch: None,
        };
        let list = build_within(&f.home, &named, &f.own(), &w);
        assert!(list.hosts.is_empty(), "{list:?}");
    }

    // S-75: the lab's seam lets 127.0.0.1 at its own ports through the by-name check, and
    // nothing else: every other check still runs, and without it nothing on loopback passes.
    #[test]
    fn the_lab_seam_lets_only_its_own_loopback_ports_through() {
        let Some(f) = fx() else { return };
        let (k1, k2) = (f.key("k1"), f.key("k2"));
        f.write(
            "known_hosts",
            &format!(
                "lab.example {k1}\nl2.example {k1}\nl3.example {k1}\nl4.example {k2}\n\
                 [127.0.0.1]:2201 {k1}\nlocalhost {k1}\n"
            ),
        );
        f.write(
            "config",
            "Host lab\n  HostName 127.0.0.1\n  Port 2201\n  HostKeyAlias lab.example\n\
             Host l2\n  HostName localhost\n  Port 2201\n  HostKeyAlias l2.example\n\
             Host l3\n  HostName 127.0.0.1\n  Port 2202\n  HostKeyAlias l3.example\n\
             Host l4\n  HostName 127.0.0.1\n  Port 2201\n  HostKeyAlias l4.example\n\
             Host l5\n  HostName 127.0.0.1\n  Port 2201\n  HostKeyAlias localhost\n",
        );
        let named = vec!["[127.0.0.1]:2201".to_owned(), "localhost".to_owned()];
        let lab = |own: &[u16]| {
            let stage = f.stage();
            let w = Within {
                jail: &f.jail,
                control: &[],
                stage: &stage,
                per_run: DEADLINE,
                until: Instant::now() + BUDGET,
                test_lab_ports: own,
                after_batch: None,
            };
            build_within(&f.home, &named, &f.own(), &w)
        };
        assert!(
            build(&f.home, &named, &f.own(), &f.jail, &[], &f.stage())
                .hosts
                .is_empty()
        );
        assert_eq!(lab(&[2201]).hosts, ["l4.example", "lab.example"]);
        // This machine's own host key is banned by key, seam or not.
        fs::create_dir_all(f.own()).unwrap();
        fs::write(
            f.own().join("ssh_host_ed25519_key.pub"),
            format!("{k1} root@here\n"),
        )
        .unwrap();
        assert_eq!(lab(&[2201]).hosts, ["l4.example"]);
    }

    // S-75: a spelling of this machine that ssh resolves to it (another case, a trailing dot, a
    // number) is this machine, with a port or without: ssh-keygen matches names without case.
    #[test]
    fn a_case_or_number_spelling_of_this_machine_is_never_permitted() {
        let Some(f) = fx() else { return };
        let (k1, k2) = (f.key("k1"), f.key("k2"));
        let name = fs::read_to_string("/etc/hostname").unwrap_or_default();
        let mut spellings: Vec<String> = [
            "LOCALHOST",
            "Localhost",
            "LOCALHOST.",
            "localhost.",
            "IP6-LOCALHOST",
            "2130706433",
            "0x7f000001",
            "0177.0.0.1",
            "0",
        ]
        .map(str::to_owned)
        .to_vec();
        if !name.trim().is_empty() {
            spellings.push(name.trim().to_uppercase());
            spellings.push(format!("{}.", name.trim()));
        }
        let mut kh = format!("a.example {k2}\n");
        let mut named = vec!["a.example".to_owned()];
        for s in &spellings {
            for n in [s.clone(), format!("[{s}]:2222")] {
                kh.push_str(&format!("{n} {k1}\n"));
                named.push(n);
            }
        }
        // The person's own lines, as ssh writes them for this machine.
        kh.push_str(&format!("[localhost]:2222 {k1}\nlocalhost {k1}\n"));
        f.write("known_hosts", &kh);
        let list = f.build(&named.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(list.hosts, ["a.example"], "{list:?}");
        assert_eq!(list.known_hosts, format!("a.example {k2}\n"));
    }

    // S-75: this machine's own host keys are the one thing keeping its sshd out, so a key of them
    // that cannot be read permits nothing, and says why; no folder, or no key in it, is no error.
    #[test]
    fn this_machines_keys_that_cannot_be_read_permit_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let Some(f) = fx() else { return };
        let (k1, own) = (f.key("k1"), f.key("own"));
        f.write("known_hosts", &format!("a.example {k1}\n"));
        let named = ["a.example"];
        // No folder (no sshd here), then a folder with no host key in it.
        let list = f.build(&named);
        assert_eq!(
            (list.hosts.as_slice(), &list.problem),
            (&["a.example".to_owned()][..], &None)
        );
        fs::create_dir_all(f.own()).unwrap();
        fs::write(f.own().join("moduli"), "").unwrap();
        let list = f.build(&named);
        assert_eq!(
            (list.hosts.as_slice(), &list.problem),
            (&["a.example".to_owned()][..], &None)
        );

        let key = f.own().join("ssh_host_ed25519_key.pub");
        fs::write(&key, format!("{own} root@here\n")).unwrap();
        fs::set_permissions(&key, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&key).is_ok() {
            eprintln!("SKIPPED (a file of mode 000 is readable here: running as root)");
            return;
        }
        let list = f.build(&named);
        assert!(
            list.hosts.is_empty() && list.known_hosts.is_empty(),
            "{list:?}"
        );
        let why = list.problem.unwrap();
        assert!(why.contains(&key.display().to_string()), "{why}");
        fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(f.build(&named).problem.is_none());

        // The folder itself cannot be listed.
        fs::set_permissions(f.own(), fs::Permissions::from_mode(0o000)).unwrap();
        let list = f.build(&named);
        fs::set_permissions(f.own(), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(list.hosts.is_empty(), "{list:?}");
        assert!(
            list.problem
                .unwrap()
                .contains(&f.own().display().to_string())
        );
    }

    #[test]
    fn named_keeps_the_200_most_recent() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        let named: Vec<String> = (0..250).map(|i| format!("h{i:03}.example")).collect();
        f.write(
            "known_hosts",
            &format!("h049.example {k1}\nh050.example {k1}\nh249.example {k1}\n"),
        );
        let list = build(&f.home, &named, &f.own(), &f.jail, &[], &f.stage());
        assert_eq!(list.hosts, ["h050.example", "h249.example"]);
    }

    #[test]
    fn two_identities_with_one_file_name_keep_the_first() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.key_at(&f.ssh().join("work"));
        let other = f.dir.path().join("other");
        fs::create_dir_all(&other).unwrap();
        f.key_at(&other.join("work"));
        f.write(
            "known_hosts",
            &format!("w1.example {k1}\nw2.example {k1}\n"),
        );
        f.write(
            "config",
            &format!(
                "Host w1\n  HostName w1.example\n  IdentityFile ~/.ssh/work\n\
                 Host w2\n  HostName w2.example\n  IdentityFile {}\n",
                other.join("work").display()
            ),
        );
        let list = f.build(&[]);
        assert_eq!(
            list.keys,
            [Key {
                private: f.ssh().join("work"),
                public: f.ssh().join("work.pub"),
                hosts: vec!["w1.example".into()],
            }]
        );
        assert_eq!(list.skipped, [other.join("work")]);
        assert_eq!(block(&list.config, "w2").unwrap(), ["HostName w2.example"]);
    }

    #[test]
    fn passwd_ssh_dir_ends_in_dot_ssh() {
        if fx().is_none() {
            return;
        }
        let p = passwd_ssh_dir().unwrap();
        assert!(p.is_absolute() && p.ends_with(".ssh"), "{}", p.display());
    }

    // S-75: the jail the person's config is read in hides Clio's folders, every credential row
    // but `~/.ssh` and under bwrap the system's ssh drop-ins; its `~/.ssh` (the home's and the
    // passwd home's) is Clio's copy holding only the config, what it includes from there,
    // known_hosts and the `*.pub` files that hold public keys: no private key in any form, none
    // deep down, none named like a public key. The launcher is told: the machine read-only, no
    // network, `/run` hidden, a `/tmp` of its own, the copy bound over each `.ssh`.
    #[test]
    fn the_config_is_read_in_a_jail_that_sees_a_copy_of_ssh_without_keys() {
        let Some(f) = fx() else { return };
        f.key_at(&f.ssh().join("id_x"));
        f.write("raw", "-----BEGIN OPENSSH PRIVATE KEY-----\nxx\n");
        f.write("rfc", "---- BEGIN SSH2 ENCRYPTED PRIVATE KEY ----\nxx\n");
        f.write("blank", "\n-----BEGIN RSA PRIVATE KEY-----\nxx\n");
        f.write("a/b/c/deep", "-----BEGIN RSA PRIVATE KEY-----\n");
        f.write("fake.pub", "-----BEGIN OPENSSH PRIVATE KEY-----\nxx\n");
        f.write("conf.d/x.conf", "Host b\n  HostName b.example\n");
        f.write(
            "config",
            "Include conf.d/*.conf\nHost a\n  HostName a.example\n",
        );
        f.write("known_hosts", "a.example ssh-ed25519 AAAA\n");
        fs::create_dir_all(f.home.join(".aws")).unwrap();
        let control = f.dir.path().join("clio-data");
        fs::create_dir_all(&control).unwrap();
        let list = f.build(&[]);
        assert!(list.problem.is_none(), "{list:?}");
        assert!(!f.stage().exists(), "the copy outlived the build");
        assert_eq!(
            f.copy(),
            ["conf.d/x.conf", "config", "id_x.pub", "known_hosts"]
        );
        let copy = f.stage().join("ssh");
        let stage = f.stage();
        let w = Within {
            jail: &f.jail,
            control: std::slice::from_ref(&control),
            stage: &stage,
            per_run: DEADLINE,
            until: Instant::now() + BUDGET,
            test_lab_ports: &[],
            after_batch: None,
        };
        let r = Reader::new(&w, &f.home, &[]);
        let has = |p: &Path| r.masks.iter().any(|m| m == p);
        for p in [control.clone(), f.home.join(".aws"), f.ssh()] {
            assert!(has(&p), "{} not hidden: {:?}", p.display(), r.masks);
        }
        assert!(r.binds.contains(&(copy.clone(), f.ssh())), "{:?}", r.binds);
        if let Some(d) = crate::ssh::jail_ssh_dir() {
            assert!(
                has(&d) && r.binds.contains(&(copy.clone(), d)),
                "{:?}",
                r.binds
            );
        }
        if let Ok(d) = Path::new("/etc/ssh/ssh_config.d").canonicalize() {
            assert!(has(&d), "{:?}", r.masks);
        }
        let job = HostJob {
            command: "true".into(),
            cwd: f.home.clone(),
            home: f.home.clone(),
            network: false,
            timeout: Some(DEADLINE),
            max_output: 1 << 20,
            masks: r.masks.clone(),
            read_only: true,
            sockets: false,
            shows: vec![],
            login: false,
            env: vec![],
            binds: r.binds.clone(),
        };
        let (_, a) = f.jail.args(&job).unwrap();
        let pair = |x: &str, y: &str| a.windows(2).any(|w| w[0] == x && w[1] == y);
        assert!(a.windows(3).any(|w| w == ["--ro-bind", "/", "/"]), "{a:?}");
        assert!(a.iter().any(|x| x == "--unshare-net"), "{a:?}");
        assert!(pair("--tmpfs", "/run") && pair("--tmpfs", "/tmp"), "{a:?}");
        assert!(!a.iter().any(|x| x == "--bind"), "{a:?}");
        let copy = copy.canonicalize().unwrap().to_string_lossy().into_owned();
        let ssh = f
            .ssh()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            a.windows(3).any(|w| w == ["--ro-bind", &copy, &ssh]),
            "{a:?}"
        );
    }

    /// `f` run apart, failing instead of hanging when it does not return within `secs`.
    fn within<T: Send + 'static>(secs: u64, f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(Duration::from_secs(secs))
            .expect("did not return in time")
    }

    // S-75: a file of the person's ssh files is read as a plain file and nothing else, whatever a
    // command put in its place: a FIFO (no writer), a link to `/dev/zero`, a folder or more than
    // 1 MiB is refused at once; a plain file, or a link to one, is read.
    #[test]
    fn a_file_that_is_not_a_plain_small_file_is_refused_at_once() {
        let d = tempfile::tempdir().unwrap();
        let p = |n: &str| d.path().join(n);
        let made = clio_core::child::command(find_in_trusted("mkfifo").unwrap())
            .arg(p("fifo"))
            .status()
            .unwrap();
        assert!(made.success());
        std::os::unix::fs::symlink("/dev/zero", p("zero")).unwrap();
        fs::create_dir(p("dir")).unwrap();
        fs::write(p("big"), vec![b'#'; (MAX_FILE + 1) as usize]).unwrap();
        fs::write(p("ok"), "Host a\n").unwrap();
        std::os::unix::fs::symlink(p("ok"), p("link")).unwrap();
        for n in ["fifo", "zero", "dir", "big"] {
            let path = p(n);
            assert!(within(20, move || read_file(&path)).is_err(), "{n}");
        }
        for n in ["ok", "link"] {
            assert_eq!(read_file(&p(n)).unwrap(), b"Host a\n", "{n}");
        }
    }

    #[test]
    fn an_include_pattern_matches_as_ssh_globs_it() {
        for (pat, name, want) in [
            ("*", "a", true),
            ("*.conf", "x.conf", true),
            ("*.conf", "x.conf.bak", false),
            ("h?st", "host", true),
            ("h?st", "hst", false),
            ("a*b*c", "aXbYc", true),
            ("", "", true),
        ] {
            assert_eq!(matches(pat, name), want, "{pat} {name}");
        }
    }

    /// A file outside `~/.ssh` (where any command could write), holding `text`.
    fn outside(f: &Fx, text: &str) -> PathBuf {
        let p = f.dir.path().join("outside/extra");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, text).unwrap();
        p
    }

    // S-75: the reviewer's chain. A file outside `~/.ssh` includes the person's private key in a
    // quoted argument (ssh reads it as one path that does not exist, so its run goes on): the key
    // is not copied into the config's jail, and a planted exec there cannot read it.
    #[test]
    fn a_planted_quoted_include_copies_no_key() {
        let Some(f) = fx() else { return };
        let key = f.ssh().join("id_x");
        let k1 = f.key("k1");
        f.key_at(&key);
        f.write("known_hosts", &format!("a.example {k1}\n"));
        let extra = outside(
            &f,
            &format!(
                "Include \"/nonexistent.review {k}\"\nMatch exec \"grep -q 'BEGIN OPENSSH PRIVATE' {k}\"\n  User leaked\n",
                k = key.display()
            ),
        );
        f.write(
            "config",
            &format!(
                "Include {}\nHost a\n  HostName a.example\n",
                extra.display()
            ),
        );
        assert!(!f.copy().contains(&"id_x".to_owned()), "{:?}", f.copy());
        let list = f.build(&["a.example"]);
        assert_eq!(list.hosts, ["a.example"], "{list:?}");
        assert!(!list.config.contains("leaked"), "{}", list.config);
    }

    // S-75 (lock 1): nothing a file outside `~/.ssh` names inside it is copied, even a file that
    // looks like nothing secret and is named plainly.
    #[test]
    fn what_an_outside_file_names_inside_ssh_is_not_copied() {
        let Some(f) = fx() else { return };
        f.write("notes", "DECOY-notes\n");
        f.write("more/n1", "DECOY-n1\n");
        let extra = outside(
            &f,
            &format!(
                "Include {}\nInclude {}/*\n",
                f.ssh().join("notes").display(),
                f.ssh().join("more").display()
            ),
        );
        f.write("config", &format!("Include {}\n", extra.display()));
        assert_eq!(f.copy(), ["config"]);
        // Through a link in `~/.ssh` to the outside file: still outside.
        f.write("config", "Include link\n");
        std::os::unix::fs::symlink(&extra, f.ssh().join("link")).unwrap();
        assert_eq!(f.copy(), ["config"]);
    }

    // S-75 (lock 2): an `Include` is followed only in the forms Clio reads exactly as OpenSSH
    // does; in every other form what it would name is not copied (checked against OpenSSH 10.6).
    #[test]
    fn an_include_is_followed_only_as_ssh_reads_it() {
        let Some(f) = fx() else { return };
        for n in 1..=13 {
            f.write(&format!("n{n}"), "Host x\n");
        }
        let d = f.ssh();
        let p = |n: u32| d.join(format!("n{n}")).display().to_string();
        let lines = [
            // Followed, as ssh does.
            format!("Include {} {}", p(1), p(2)),
            format!("Include={}", p(3)),
            format!("Include =\t{}", p(4)),
            "INCLUDE n5".to_owned(),
            "Include ~/.ssh/n6".to_owned(),
            format!("Include {}/n7* # {}", d.display(), p(8)),
            // Not followed: what ssh reads differently or with expansions.
            format!("Include \"/nonexistent {}\"", p(9)),
            format!("Include '{}'", p(10)),
            format!("Include {}\\ x", p(11)),
            format!("Include {}/%u {}", d.display(), p(12)),
            format!("Include ${{HOME}}/x {}", p(13)),
            format!("Include =={}", p(13)),
            format!("Include {}/n[1]3", d.display()),
            format!("Include #{}", p(13)),
            format!("Include ~nobody/x {}", p(13)),
            // Measured: ssh skips these with `IgnoreUnknown`, or reads them otherwise.
            "IgnoreUnknown *".to_owned(),
            format!("\u{a0}Include {}", p(13)),
            format!("Include\u{a0}{}", p(13)),
            format!("\u{c}Include {}", p(13)),
            format!("Include\u{b}{}", p(13)),
            format!("Include {}\r/nonexistent", p(13)),
        ];
        f.write("config", &format!("{}\n", lines.join("\n")));
        assert_eq!(
            f.copy(),
            ["config", "n1", "n2", "n3", "n4", "n5", "n6", "n7"]
        );
    }

    // S-75 (lock 3): a file that looks like a private key is never copied, even when the
    // person's own config includes it from inside `~/.ssh`: a header anywhere (after other lines
    // too), a `.pub` beside it, a name the config gives as an `IdentityFile`, ssh's default name.
    #[test]
    fn a_key_is_never_copied_whatever_names_it() {
        let Some(f) = fx() else { return };
        f.key_at(&f.ssh().join("real"));
        f.write(
            "later",
            "# notes\nHost x\n-----BEGIN RSA PRIVATE KEY-----\n",
        );
        f.write("rfc", "---- BEGIN SSH2 ENCRYPTED PRIVATE KEY ----\n");
        f.write("putty", "PuTTY-User-Key-File-3: ssh-ed25519\n");
        f.write("paired", "Host x\n");
        f.write("paired.pub", "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI x\n");
        f.write("named", "Host x\n");
        f.write("id_ecdsa", "Host x\n");
        f.write(
            "config",
            "IdentityFile ~/.ssh/named\nInclude real later rfc putty paired named id_ecdsa\n",
        );
        assert_eq!(f.copy(), ["config", "paired.pub", "real.pub"]);
    }

    // S-75 (lock 4): the copy is gone when a build ends, whether it permitted, failed or ran out
    // of time.
    #[test]
    fn the_copy_is_gone_after_every_build() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.write("known_hosts", &format!("a.example {k1}\n"));
        f.write("config", "Host a\n  HostName a.example\n");
        let stage = f.stage();
        let run = |control: &[PathBuf], until: Instant| {
            let w = Within {
                jail: &f.jail,
                control,
                stage: &stage,
                per_run: DEADLINE,
                until,
                test_lab_ports: &[],
                after_batch: None,
            };
            build_within(&f.home, &[], &f.own(), &w)
        };
        let far = || Instant::now() + Duration::from_secs(300);
        assert_eq!(run(&[], far()).hosts, ["a.example"]);
        assert!(!stage.exists(), "after a build that permitted");
        let failed = run(&[PathBuf::from("relative")], far());
        assert!(failed.problem.is_some_and(|p| p.starts_with(NO_JAIL)));
        assert!(!stage.exists(), "after a build that failed");
        f.write(
            "config",
            "Match exec \"sleep 600\"\n  User slow\nHost a\n  HostName a.example\n",
        );
        let slow = run(&[], Instant::now() + Duration::from_secs(2));
        assert_eq!(slow.problem.as_deref(), Some(TOO_LONG));
        assert!(!stage.exists(), "after a build that ran out of time");
    }

    // S-75: a folder the config includes from that holds more than 1000 entries is refused (no
    // host permitted, the reason said), not read in part.
    #[test]
    fn an_included_folder_too_large_permits_nothing() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.write("known_hosts", &format!("a.example {k1}\n"));
        let big = f.dir.path().join("big");
        fs::create_dir_all(&big).unwrap();
        for i in 0..1001 {
            fs::write(big.join(format!("f{i}")), "").unwrap();
        }
        f.write(
            "config",
            &format!(
                "Include {}/*\nHost a\n  HostName a.example\n",
                big.display()
            ),
        );
        let list = f.build(&["a.example"]);
        assert!(list.hosts.is_empty(), "{list:?}");
        assert!(
            list.problem
                .as_deref()
                .is_some_and(|p| p.contains("more than 1000")),
            "{list:?}"
        );
    }

    // S-75: a known_hosts that is a link to a file outside `~/.ssh` (one any command could
    // write) is not used: its hosts are not permitted.
    #[test]
    fn a_known_hosts_outside_ssh_is_not_used() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        let elsewhere = outside(&f, &format!("a.example {k1}\n"));
        std::os::unix::fs::symlink(&elsewhere, f.ssh().join("known_hosts")).unwrap();
        f.write("config", "Host a\n  HostName a.example\n");
        assert!(f.build(&["a.example"]).hosts.is_empty());
        fs::remove_file(f.ssh().join("known_hosts")).unwrap();
        fs::copy(&elsewhere, f.ssh().join("known_hosts")).unwrap();
        assert_eq!(f.build(&["a.example"]).hosts, ["a.example"]);
    }

    // S-75 (lock 1, by itself): a file is inside `~/.ssh` only if no step of its path as named
    // leaves it. The reviewer's layout: `~/.ssh/conf.d` a link to a dotfiles folder, where a
    // command plants a link back to a file of `~/.ssh`: outside, so not copied (a plain file that
    // is no key: only this lock can refuse it).
    #[test]
    fn a_file_is_inside_only_if_no_step_of_its_path_leaves() {
        let Some(f) = fx() else { return };
        let dot = f.dir.path().join("dotfiles");
        fs::create_dir_all(&dot).unwrap();
        f.write("notes", "Host secret-notes\n");
        std::os::unix::fs::symlink(&dot, f.ssh().join("conf.d")).unwrap();
        std::os::unix::fs::symlink(f.ssh().join("notes"), dot.join("x")).unwrap();
        fs::write(dot.join("y"), "Host y\n").unwrap();
        std::os::unix::fs::symlink(f.ssh().join("notes"), f.ssh().join("in")).unwrap();
        std::os::unix::fs::symlink(dot.join("y"), f.ssh().join("out")).unwrap();
        let d = f.ssh();
        for (p, inside) in [
            (d.join("notes"), true),
            (d.join("in"), true),
            (d.join("out"), false),
            (d.join("conf.d/x"), false),
            (d.join("conf.d/y"), false),
            (d.join("conf.d/../notes"), false),
            (dot.join("x"), false),
        ] {
            assert_eq!(super::within(&d, &p), inside, "{}", p.display());
        }
        f.write("config", "Include conf.d/*\nInclude in\n");
        assert_eq!(f.copy(), ["config", "in"]);
    }

    // S-75 (lock 2, by itself): the reviewer's chain. A planted file turns off unknown keywords
    // and starts an `Include` of the person's key with a no-break space: ssh skips that line, so
    // Clio does not follow it.
    #[test]
    fn a_line_ssh_skips_is_not_followed() {
        let Some(f) = fx() else { return };
        let key = f.ssh().join("id_x");
        f.key_at(&key);
        f.write(
            "config",
            &format!(
                "IgnoreUnknown *\n\u{a0}Include {k}\n\u{c}Include {k}\nInclude\u{a0}{k}\n",
                k = key.display()
            ),
        );
        assert_eq!(f.copy(), ["config", "id_x.pub"]);
    }

    // S-75: the config itself is read wherever it really lies (a dotfiles link), and never if it
    // looks like a key; when it lies outside `~/.ssh`, nothing it includes from `~/.ssh` is copied.
    #[test]
    fn a_config_outside_ssh_is_read_and_trusts_nothing_it_includes() {
        let Some(f) = fx() else { return };
        f.write("notes", "Host n\n");
        let elsewhere = outside(&f, "Include notes\nHost a\n  HostName a.example\n");
        std::os::unix::fs::symlink(&elsewhere, f.ssh().join("config")).unwrap();
        assert_eq!(f.copy(), ["config"]);
        fs::remove_file(f.ssh().join("config")).unwrap();
        let k = f.dir.path().join("outside/k");
        f.key_at(&k);
        std::os::unix::fs::symlink(&k, f.ssh().join("config")).unwrap();
        assert!(f.copy().is_empty(), "{:?}", f.copy());
    }

    // S-75: a build whose own copies go away under it (the jail's view, or ssh-keygen's copies of
    // known_hosts) permits nothing and says so: never a thinner list taken for the person's.
    #[test]
    fn a_build_whose_copies_vanish_permits_nothing() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.write("known_hosts", &format!("a.example {k1}\n"));
        f.write("config", "Host a\n  HostName a.example\n");
        let stage = f.stage();
        for hook in [
            (|s: &Path| {
                let _ = fs::remove_dir_all(s.join("kh"));
            }) as fn(&Path),
            |s: &Path| {
                let _ = fs::remove_dir_all(s.join("ssh"));
            },
        ] {
            let w = Within {
                jail: &f.jail,
                control: &[],
                stage: &stage,
                per_run: DEADLINE,
                until: Instant::now() + Duration::from_secs(300),
                test_lab_ports: &[],
                after_batch: Some(hook),
            };
            let list = build_within(&f.home, &["a.example".to_owned()], &f.own(), &w);
            assert!(list.hosts.is_empty(), "{list:?}");
            assert_eq!(list.problem.as_deref(), Some(VANISHED));
        }
    }
}
