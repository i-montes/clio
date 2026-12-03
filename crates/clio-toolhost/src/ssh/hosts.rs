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
    read_file_id(path).map(|(b, _)| b)
}

/// A file's device and inode.
type Id = (u64, u64);

/// `read_file`, with the (device, inode) of the file it read (from the same descriptor).
fn read_file_id(path: &Path) -> std::io::Result<(Vec<u8>, Id)> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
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
    Ok((b, (m.dev(), m.ino())))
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
    /// Where `~/.ssh` really is (`ssh::check_home`'s record; `None`: it does not exist): the only
    /// folder the walk reads (checked by device and inode on the opened folder), and one the
    /// config's jail hides whatever the `~/.ssh` link says by then.
    pub(crate) home_at: Option<&'a crate::ssh::HomeAt>,
    /// FOR TESTS ONLY (`SshCfg::test_in_build`): run with the home before the walk (`false`) and
    /// between the walk and the jail (`true`). Product code: `None`.
    pub(crate) in_build: Option<fn(&Path, bool)>,
}

/// Why nothing is permitted when `~/.ssh` led elsewhere, or its folder was another, while a build
/// read it (a command can replace a link in the home): never a list from a folder not the
/// person's, and the next line reads it again (`ssh::check_home` then refuses a link that still
/// leads elsewhere).
pub const MOVED: &str = "~/.ssh led to another folder while Clio read it, so Clio's ssh agent permits no host until the next line reads it again";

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
    let at = match crate::ssh::home_now(&home.join(".ssh")) {
        Ok(at) => at,
        Err(why) => {
            return List {
                problem: Some(why),
                ..List::default()
            };
        }
    };
    let w = Within {
        jail,
        control,
        stage,
        per_run: DEADLINE,
        until: Instant::now() + BUDGET,
        test_lab_ports: &[],
        after_batch: None,
        home_at: at.as_ref(),
        in_build: None,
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
    let mut got = Got {
        root: w.home_at.map(|h| h.0.clone()),
        ..Got::default()
    };
    config_names(
        &config,
        home,
        (0, &[]),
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

    // What the config's jail sees of `~/.ssh`, and the copies ssh-keygen reads: gone when the
    // build ends, the jail's view as soon as the batch has run (on every path, a panic too).
    let _staged = Gone(w.stage.to_owned());
    let view = Gone(w.stage.join("ssh"));
    // known_hosts{,2} count only as the walk found them: plain files lying in `~/.ssh` itself
    // (not a link to a file any command could write), of at most 1 MiB.
    if let Some(seam) = w.in_build {
        seam(home, false);
    }
    let walked = stage(
        w.stage,
        &dir,
        w.home_at,
        (&got.identities, &got.chains),
        None,
    );
    if let Some(seam) = w.in_build {
        seam(home, true);
    }
    let Copied { known, kh: staged } = match walked {
        Ok(c) => c,
        Err(problem) => {
            return List {
                read,
                problem: Some(problem),
                ..List::default()
            };
        }
    };
    // Lines carrying a key the person revoked, or one of this machine's own, are never copied.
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

    // The copy's `config` (a link the walk made again is never followed here).
    let in_view = || std::fs::symlink_metadata(w.stage.join("ssh/config")).is_ok();
    let cfg = if in_view() {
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
    // The jail hides the recorded folder by its path: it must still be that folder when the jail
    // starts (moved after that, the jail's mask moves with it).
    let in_place = |(real, id): &crate::ssh::HomeAt| {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(real).is_ok_and(|m| m.is_dir() && (m.dev(), m.ino()) == *id)
    };
    if w.home_at.is_some_and(|h| !in_place(h)) {
        return List {
            read,
            problem: Some(MOVED.to_owned()),
            ..List::default()
        };
    }
    let reader = Reader::new(w, home, &got.refused);
    let given = reader.batch(&ssh, cfg, &runs);
    if let Some(hook) = w.after_batch {
        hook(w.stage);
    }
    // The jail's view gone before its run (bwrap then binds nothing, and ssh reads no config):
    // never taken for the person's own empty config.
    let view_gone = !in_view() && cfg != Path::new("/dev/null");
    drop(view);
    // `~/.ssh` led elsewhere while the jail ran: what it read may not be the person's folder's.
    if crate::ssh::home_now(&dir).ok().flatten().as_ref() != w.home_at {
        return List {
            read,
            problem: Some(MOVED.to_owned()),
            ..List::default()
        };
    }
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
    // The first value ssh reads wins: no system config after this one forwards the agent.
    config.push_str("Host *\n  UpdateHostKeys no\n  ForwardAgent no\n");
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
/// home's, and the passwd home's when it is another) is Clio's copy (`stage`): what really lies in
/// `~/.ssh` but what looks like a key, its links made again as links. An included file elsewhere
/// that `read_file` refused shows empty.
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
        // The folder `check_home` approved, whatever the `~/.ssh` link says by now.
        dests.extend(w.home_at.map(|h| h.0.clone()));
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
            // Its root is read-only: nothing in it can rename a folder, so nothing to hold, and no
            // view (a writable root's).
            holds: vec![],
            views: vec![],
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

/// The deepest a folder of `~/.ssh` may lie in it, and the most entries the walk looks at in all.
const MAX_DEPTH: usize = 8;
const MAX_ENTRIES: usize = 4 * MAX_LISTED;

/// Why nothing is permitted when `~/.ssh` holds more than Clio copies for its config's jail.
pub const TOO_MUCH: &str = "the person's ~/.ssh holds more than Clio copies to read their ssh config (a folder more than 8 deep, more than 1000 entries in one folder or 4000 in all, or more than 4 MiB of files), so Clio's ssh agent permits no host";

/// What `stage` found: `known_hosts{,2}` as they lie in `~/.ssh` itself, and the paths of
/// ssh-keygen's copies of them.
struct Copied {
    known: Vec<(PathBuf, Vec<u8>)>,
    kh: Vec<PathBuf>,
}

/// Clio's copy of `dir` (`~/.ssh`) for the config's jail, in `stage/ssh`, made anew by walking
/// what really lies in `dir`, and by nothing else (no `Include` is read, no link followed):
/// - each entry is opened beneath its folder's descriptor without following any link
///   (`open_beneath`), and judged on that descriptor;
/// - a folder is made again (0700) and walked;
/// - a symlink is made again as a symlink with the same text, never opened or read through by
///   Clio: in the jail it resolves in the jail's own view, where `~/.ssh` is this copy;
/// - a plain file with one link and at most `MAX_FILE` is copied (0600) from the bytes judged,
///   only when parsing the config needs it: a `*.pub` that holds nothing but public keys,
///   `known_hosts{,2}` in `dir` itself, or a file the config reader read (`chains`: each file
///   it read, after the files that included it) through files that are ALL ones this walk found
///   in `dir` (a file a command can write outside, a config linked out, names nothing copied);
///   never one that looks like a key (`secret_like`, a `.pub` beside it, ssh's default names in
///   `dir`, a file the config names as an identity: `identities`). A filter that can only leave
///   out what the walk found (all by device and inode), never add to it;
/// - anything else (a FIFO, a socket, a device) is left out unopened.
///
/// The walk's root is `root` (`ssh::check_home`'s record): that folder, opened and checked by
/// device and inode (another one there: `Err(MOVED)`); `None`: no `~/.ssh`, an empty copy. Past a
/// bound (`MAX_DEPTH`, `MAX_LISTED` in a folder, `MAX_ENTRIES`, `MAX_CONFIG` bytes) it copies
/// nothing: `Err(TOO_MUCH)`. `dir`: `~/.ssh` as named. Also `stage/empty`. `seam`: tests only,
/// run with each entry's path before it is opened (`false`) and between a file's judgement and
/// its copy (`true`).
fn stage(
    stage: &Path,
    dir: &Path,
    root: Option<&crate::ssh::HomeAt>,
    (identities, chains): (&[PathBuf], &[Vec<Id>]),
    seam: Option<fn(&Path, bool)>,
) -> Result<Copied, String> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    let mine = |p: &Path, x: std::io::Error| format!("{NO_JAIL} ({}: {x})", p.display());
    match std::fs::remove_dir_all(stage) {
        Err(x) if x.kind() != std::io::ErrorKind::NotFound => return Err(mine(stage, x)),
        _ => {}
    }
    // A path named under `~/.ssh` is looked up in the recorded folder, whatever the link says.
    let ids = |paths: &[PathBuf]| -> Vec<Id> {
        paths
            .iter()
            .map(|p| match (root, p.strip_prefix(dir)) {
                (Some((real, _)), Ok(rel)) => real.join(rel),
                _ => p.clone(),
            })
            .filter_map(|p| std::fs::metadata(p).ok())
            .map(|m| (m.dev(), m.ino()))
            .collect()
    };
    let mut walk = Walk {
        dir,
        to: stage.join("ssh"),
        ids: ids(identities),
        found: Vec::new(),
        held: Vec::new(),
        entries: 0,
        bytes: 0,
        seam,
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(stage)
        .map_err(|x| mine(stage, x))?;
    walk.folder(Path::new(""))?;
    // No `~/.ssh`: an empty copy.
    if let Some((real, id)) = root {
        use rustix::fs::OFlags;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let f = rustix::fs::open(real, flags, rustix::fs::Mode::empty())
            .map(std::fs::File::from)
            .map_err(|_| MOVED.to_owned())?;
        let m = f.metadata().map_err(|_| MOVED.to_owned())?;
        if (m.dev(), m.ino()) != *id {
            return Err(MOVED.to_owned());
        }
        walk.walk(&f, Path::new(""), 0)?;
    }
    // What the config reader read through files that all lie in `~/.ssh`.
    let wanted: Vec<Id> = chains
        .iter()
        .filter(|c| c.iter().all(|i| walk.found.contains(i)))
        .filter_map(|c| c.last().copied())
        .collect();
    let put = |p: &Path, bytes: &[u8]| {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(p)
            .and_then(|mut f| std::io::Write::write_all(&mut f, bytes))
            .map_err(|x| mine(p, x))
    };
    let mut known = Vec::new();
    for (rel, bytes, id, chained) in walk.held {
        if chained && !wanted.contains(&id) {
            continue;
        }
        put(&walk.to.join(&rel), &bytes)?;
        if rel == Path::new("known_hosts") || rel == Path::new("known_hosts2") {
            known.push((dir.join(&rel), bytes));
        }
    }
    // ssh-keygen's copies apart: they outlive the jail's view.
    let mut kh = Vec::new();
    if !known.is_empty() {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(stage.join("kh"))
            .map_err(|x| mine(stage, x))?;
    }
    for (p, bytes) in &known {
        let to = stage.join("kh").join(p.file_name().unwrap_or_default());
        put(&to, bytes)?;
        kh.push(to);
    }
    put(&stage.join("empty"), b"")?;
    Ok(Copied { known, kh })
}

/// One walk of `~/.ssh` (`stage`).
struct Walk<'a> {
    dir: &'a Path,
    /// `stage/ssh`.
    to: PathBuf,
    /// The files the config names as identities (device, inode).
    ids: Vec<(u64, u64)>,
    /// Every plain file the walk read (device, inode).
    found: Vec<Id>,
    /// The files to copy (path in `dir`, bytes judged, id, and whether the config reader must
    /// have reached it through `dir` alone), written once the walk has found everything.
    held: Vec<(PathBuf, Vec<u8>, Id, bool)>,
    entries: usize,
    bytes: u64,
    seam: Option<fn(&Path, bool)>,
}

impl Walk<'_> {
    fn mine(&self, rel: &Path, x: impl std::fmt::Display) -> String {
        format!("{NO_JAIL} ({}: {x})", self.to.join(rel).display())
    }

    /// `rel` made in the copy, 0700.
    fn folder(&self, rel: &Path) -> Result<(), String> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(self.to.join(rel))
            .map_err(|x| self.mine(rel, x))
    }

    /// The folder `fd` (at `rel`, `depth` folders below `~/.ssh`), entry by entry.
    fn walk(&mut self, fd: &std::fs::File, rel: &Path, depth: usize) -> Result<(), String> {
        use rustix::fs::FileType;
        use std::os::unix::ffi::OsStrExt;
        let unread = |x: rustix::io::Errno| {
            format!(
                "{} cannot be read ({x}), so Clio's ssh agent permits no host",
                self.dir.join(rel).display()
            )
        };
        let mut names = Vec::new();
        for e in rustix::fs::Dir::read_from(fd).map_err(unread)? {
            let e = e.map_err(unread)?;
            let name = e.file_name();
            if name != c"." && name != c".." {
                names.push((name.to_owned(), e.file_type()));
            }
            if names.len() > MAX_LISTED {
                return Err(TOO_MUCH.to_owned());
            }
        }
        self.entries += names.len();
        if self.entries > MAX_ENTRIES {
            return Err(TOO_MUCH.to_owned());
        }
        for (name, kind) in &names {
            let at = rel.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
            let kind = match kind {
                FileType::Unknown => {
                    rustix::fs::statat(fd, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
                        .map_or(FileType::Unknown, |s| FileType::from_raw_mode(s.st_mode))
                }
                k => *k,
            };
            match kind {
                FileType::Symlink => self.link(fd, name, &at)?,
                FileType::Directory | FileType::RegularFile => {
                    if let Some(seam) = self.seam {
                        seam(&self.dir.join(&at), false);
                    }
                    let f = match open_beneath(fd, name) {
                        Ok(f) => std::fs::File::from(f),
                        // Made a link since it was listed.
                        Err(rustix::io::Errno::LOOP) => {
                            self.link(fd, name, &at)?;
                            continue;
                        }
                        // Gone, or not to be opened: left out.
                        Err(_) => continue,
                    };
                    let Ok(m) = f.metadata() else { continue };
                    if m.is_dir() {
                        if depth + 1 > MAX_DEPTH {
                            return Err(TOO_MUCH.to_owned());
                        }
                        self.folder(&at)?;
                        self.walk(&f, &at, depth + 1)?;
                    } else if m.is_file() {
                        let beside = {
                            let mut p = name.to_bytes().to_vec();
                            p.extend(b".pub");
                            names.iter().any(|(n, _)| n.to_bytes() == p)
                        };
                        self.file(f, &m, &at, beside, depth)?;
                    }
                }
                // A FIFO, a socket, a device: never opened.
                _ => {}
            }
        }
        Ok(())
    }

    /// The link `name` of the folder `fd`, made again at `rel` with the same text.
    fn link(&self, fd: &std::fs::File, name: &std::ffi::CStr, rel: &Path) -> Result<(), String> {
        use std::os::unix::ffi::OsStrExt;
        // No longer a link (or gone): left out.
        let Ok(text) = rustix::fs::readlinkat(fd, name, Vec::new()) else {
            return Ok(());
        };
        std::os::unix::fs::symlink(
            std::ffi::OsStr::from_bytes(text.as_bytes()),
            self.to.join(rel),
        )
        .map_err(|x| self.mine(rel, x))
    }

    /// The plain file `f` at `rel`: copied from the bytes read off `f`, when it may be.
    fn file(
        &mut self,
        f: std::fs::File,
        m: &std::fs::Metadata,
        rel: &Path,
        pub_beside: bool,
        depth: usize,
    ) -> Result<(), String> {
        use std::os::unix::fs::MetadataExt;
        // Another name for the same file (a hard link) may be where ssh looks for a key.
        if m.nlink() != 1 || m.len() > MAX_FILE {
            return Ok(());
        }
        let mut b = Vec::new();
        if f.take(MAX_FILE + 1).read_to_end(&mut b).is_err() || b.len() as u64 > MAX_FILE {
            return Ok(());
        }
        self.bytes += b.len() as u64;
        if self.bytes > MAX_CONFIG {
            return Err(TOO_MUCH.to_owned());
        }
        let id = (m.dev(), m.ino());
        self.found.push(id);
        let name = rel.file_name().unwrap_or_default();
        let top = depth == 0;
        let known = top && (name == "known_hosts" || name == "known_hosts2");
        let pubkey = rel.extension().is_some_and(|x| x == "pub");
        let copy = if pubkey {
            public_only(&b)
        } else {
            !(secret_like(&b)
                || pub_beside
                || (top && DEFAULT_IDENTITIES.iter().any(|n| name == *n))
                || self.ids.contains(&id))
        };
        if let Some(seam) = self.seam {
            seam(&self.dir.join(rel), true);
        }
        if copy {
            self.held.push((rel.to_owned(), b, id, !pubkey && !known));
        }
        Ok(())
    }
}

/// `name` of the folder `at`, opened for reading without following a link, without blocking
/// (a FIFO) and without becoming a terminal's: `openat2` beneath `at` with no symlink anywhere
/// (Linux 5.6+), else `openat` with `O_NOFOLLOW` (enough for the one step `name` is).
fn open_beneath(
    at: &std::fs::File,
    name: &std::ffi::CStr,
) -> rustix::io::Result<rustix::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags};
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    #[cfg(target_os = "linux")]
    match rustix::fs::openat2(
        at,
        name,
        flags,
        Mode::empty(),
        rustix::fs::ResolveFlags::BENEATH | rustix::fs::ResolveFlags::NO_SYMLINKS,
    ) {
        Err(rustix::io::Errno::NOSYS) => {}
        r => return r,
    }
    rustix::fs::openat(at, name, flags, Mode::empty())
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

/// A private key's text, whatever its name: a private-key header anywhere in it (OpenSSH, PEM,
/// PKCS#8, RFC 4716 all say `PRIVATE KEY`; PuTTY its own).
fn secret_like(bytes: &[u8]) -> bool {
    let has = |n: &[u8]| bytes.windows(n.len()).any(|w| w == n);
    has(b"PRIVATE KEY") || has(b"PuTTY-User-Key-File")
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
    /// The folder `~/.ssh` was recorded to be (`ssh::check_home`): a path named under `~/.ssh` is
    /// read there, whatever the link says by then.
    root: Option<PathBuf>,
    /// Each file read (device, inode, from the descriptor read), after the files that included
    /// it, the config first.
    chains: Vec<Vec<Id>>,
    /// Included files it refused (not a regular file, too large, past `MAX_CONFIG`).
    refused: Vec<PathBuf>,
    total: u64,
    /// The identity files the config names in a form Clio reads exactly: never copied (a key
    /// check of the walk's, beside the others: one missed here is still judged by them).
    identities: Vec<PathBuf>,
    /// Why nothing may be permitted (an included folder too large to list).
    problem: Option<String>,
}

/// The `Host` and `HostName` names of the person's config and of the files it includes, as
/// candidates, its `IdentityFile`s, and the files and folders it reads (for the stamp). It never
/// decides what the config's jail sees of `~/.ssh` (`stage` walks that): a mistake here leaves a
/// host out or a change unnoticed, never a key copied. An `Include` is followed only in the forms
/// `words` reads as OpenSSH does (a path, `~/…`, a path relative to `~/.ssh`, `*` and `?` in the
/// last part). Each file through `read_file`; an included file it refuses is not read (and reads
/// empty in the config's jail when it lies elsewhere).
fn config_names(
    path: &Path,
    home: &Path,
    (depth, chain): (usize, &[Id]),
    read: &mut Vec<PathBuf>,
    out: &mut BTreeSet<String>,
    got: &mut Got,
) {
    let at = match (&got.root, path.strip_prefix(home.join(".ssh"))) {
        (Some(root), Ok(rel)) => root.join(rel),
        _ => path.to_owned(),
    };
    let (bytes, id) = match read_file_id(&at) {
        Ok((b, id)) if got.total + b.len() as u64 <= MAX_CONFIG => (b, id),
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
    let chain = [chain, &[id]].concat();
    got.chains.push(chain.clone());
    if depth > 0 {
        read.push(path.to_owned());
    }
    let text = String::from_utf8_lossy(&bytes);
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
                            config_names(&p, home, (depth + 1, &chain), read, out, got);
                        }
                    }
                }
            }
            _ => {}
        }
    }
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

        /// The config's identities, and what it reads (for the stamp) under `~/.ssh`.
        fn names(&self) -> (Got, Vec<PathBuf>) {
            let d = self.ssh();
            let mut read = vec![
                d.join("config"),
                d.join("known_hosts"),
                d.join("known_hosts2"),
            ];
            let mut out = BTreeSet::new();
            let mut got = Got {
                root: self.at().map(|h| h.0.clone()),
                ..Got::default()
            };
            config_names(
                &d.join("config"),
                &self.home,
                (0, &[]),
                &mut read,
                &mut out,
                &mut got,
            );
            (got, read)
        }

        /// Where `~/.ssh` is now, as `ssh::check_home` would record it (kept for the test's run).
        fn at(&self) -> Option<&'static crate::ssh::HomeAt> {
            crate::ssh::home_now(&self.ssh())
                .unwrap()
                .map(|h| &*Box::leak(Box::new(h)))
        }

        /// What a build would copy into the config's jail, made with `seam` (and left: the build
        /// itself removes it); its files listed, a link as `name -> text`.
        fn copy_with(&self, seam: Option<fn(&Path, bool)>) -> Result<Vec<String>, String> {
            let (got, _) = self.names();
            let names = (&got.identities[..], &got.chains[..]);
            stage(&self.stage(), &self.ssh(), self.at(), names, seam)?;
            let copy = self.stage().join("ssh");
            let mut seen: Vec<String> = Vec::new();
            let mut todo = vec![copy.clone()];
            while let Some(d) = todo.pop() {
                for e in fs::read_dir(&d).unwrap().flatten() {
                    let rel = e.path().strip_prefix(&copy).unwrap().display().to_string();
                    let t = e.file_type().unwrap();
                    if t.is_dir() {
                        todo.push(e.path());
                    } else if t.is_symlink() {
                        let text = fs::read_link(e.path()).unwrap();
                        seen.push(format!("{rel} -> {}", text.display()));
                    } else {
                        seen.push(rel);
                    }
                }
            }
            seen.sort();
            Ok(seen)
        }

        fn copy(&self) -> Vec<String> {
            self.copy_with(None).unwrap()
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
             ControlPath /tmp/x\n  IdentityAgent /tmp/agent\n  LocalForward 8080 localhost:80\n  \
             ForwardAgent yes\n  RemoteForward /tmp/r.sock /tmp/l.sock\n\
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
                // The agent forwarded by no config the jail's `ssh` reads after it (S-75).
                assert!(
                    ["UpdateHostKeys no", "ForwardAgent no"].contains(&line),
                    "{line}\n{}",
                    list.config
                );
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
            "remoteforward",
            "forwardagent yes",
        ] {
            assert!(!lower.contains(bad), "{bad}\n{}", list.config);
        }
        assert!(
            list.config
                .ends_with("Host *\n  UpdateHostKeys no\n  ForwardAgent no\n"),
            "{}",
            list.config
        );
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
            home_at: f.at(),
            in_build: None,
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
                home_at: f.at(),
                in_build: None,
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
        f.write("raw", "-----BEGIN OPENSSH PRIVATE KEY-----\nxx\n"); // gitleaks:allow (a decoy, not a key)
        f.write("rfc", "---- BEGIN SSH2 ENCRYPTED PRIVATE KEY ----\nxx\n");
        f.write("blank", "\n-----BEGIN RSA PRIVATE KEY-----\nxx\n"); // gitleaks:allow (a decoy, not a key)
        f.write("a/b/c/deep", "-----BEGIN RSA PRIVATE KEY-----\n"); // gitleaks:allow (a decoy, not a key)
        f.write("fake.pub", "-----BEGIN OPENSSH PRIVATE KEY-----\nxx\n"); // gitleaks:allow (a decoy, not a key)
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
            home_at: f.at(),
            in_build: None,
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
            holds: vec![],
            views: vec![],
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
        assert!(keys_in_copy(&f).is_empty(), "{:?}", f.copy());
        assert!(!jail_reads_a_key(&f));
        let list = f.build(&["a.example"]);
        assert_eq!(list.hosts, ["a.example"], "{list:?}");
        assert!(!list.config.contains("leaked"), "{}", list.config);
    }

    // S-75: an `Include` is followed (for candidate names and the stamp) only in the forms Clio
    // reads exactly as OpenSSH does (checked against OpenSSH 10.6). It decides no copy any more.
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
        let mut read: Vec<String> = (f.names().1.iter())
            .filter_map(|p| p.strip_prefix(f.ssh()).ok())
            .map(|p| p.display().to_string())
            .filter(|r| !["", "config", "known_hosts", "known_hosts2"].contains(&r.as_str()))
            .collect();
        read.sort();
        assert_eq!(read, ["n1", "n2", "n3", "n4", "n5", "n6", "n7"]);
    }

    // S-75: a file of `~/.ssh` that looks like a private key is never copied, whatever includes
    // it: a header anywhere (after other lines too), a `.pub` beside it, a name the config gives
    // as an `IdentityFile`, ssh's default name.
    #[test]
    fn a_key_is_never_copied_whatever_names_it() {
        let Some(f) = fx() else { return };
        f.key_at(&f.ssh().join("real"));
        f.write(
            "later",
            "# notes\nHost x\n-----BEGIN RSA PRIVATE KEY-----\n", // gitleaks:allow (a decoy, not a key)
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
                home_at: f.at(),
                in_build: None,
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

    // S-75: a config that is a dotfiles link stays a link in the copy, and its hosts are
    // permitted: the jail's ssh follows it. A file of `~/.ssh` it includes is not copied (it is
    // reached through a file outside `~/.ssh`): the accepted cost.
    #[test]
    fn a_config_linked_out_stays_a_link_and_is_read() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.write("known_hosts", &format!("a.example {k1}\n"));
        f.write("notes", "Host n\n");
        let elsewhere = outside(&f, "Include notes\nHost a\n  HostName a.example\n");
        std::os::unix::fs::symlink(&elsewhere, f.ssh().join("config")).unwrap();
        assert_eq!(
            f.copy(),
            [
                format!("config -> {}", elsewhere.display()),
                "known_hosts".to_owned()
            ]
        );
        assert_eq!(f.build(&["a"]).hosts, ["a.example"]);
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
                home_at: f.at(),
                in_build: None,
            };
            let list = build_within(&f.home, &["a.example".to_owned()], &f.own(), &w);
            assert!(list.hosts.is_empty(), "{list:?}");
            assert_eq!(list.problem.as_deref(), Some(VANISHED));
        }
    }

    /// `command`'s output, run in the config's jail over the copy a build makes of `~/.ssh` now:
    /// what a `Match exec` planted in the person's config would see.
    fn in_jail(f: &Fx, command: &str) -> String {
        in_jail_at(f, f.at(), command)
    }

    /// `in_jail`, the build told that `~/.ssh` is `at` (`ssh::check_home`'s record).
    fn in_jail_at(f: &Fx, at: Option<&'static crate::ssh::HomeAt>, command: &str) -> String {
        let (got, _) = f.names();
        let names = (&got.identities[..], &got.chains[..]);
        stage(&f.stage(), &f.ssh(), at, names, None).unwrap();
        let stage = f.stage();
        let w = Within {
            jail: &f.jail,
            control: &[],
            stage: &stage,
            per_run: DEADLINE,
            until: Instant::now() + BUDGET,
            test_lab_ports: &[],
            after_batch: None,
            home_at: at,
            in_build: None,
        };
        let r = Reader::new(&w, &f.home, &[]);
        let job = HostJob {
            command: command.into(),
            cwd: f.home.clone(),
            home: f.home.clone(),
            network: false,
            timeout: Some(Duration::from_secs(60)),
            max_output: 1 << 20,
            masks: r.masks.clone(),
            read_only: true,
            sockets: false,
            shows: vec![],
            login: false,
            env: vec![],
            binds: r.binds.clone(),
            holds: vec![],
            views: vec![],
        };
        let o = f.jail.run(&job).unwrap();
        fs::remove_dir_all(&stage).unwrap();
        assert!(!o.timed_out, "{o:?}");
        o.stdout
    }

    /// The files of the copy (links not followed) that hold a private key's header.
    fn keys_in_copy(f: &Fx) -> Vec<String> {
        f.copy();
        let copy = f.stage().join("ssh");
        let mut found = Vec::new();
        let mut todo = vec![copy.clone()];
        while let Some(d) = todo.pop() {
            for e in fs::read_dir(&d).unwrap().flatten() {
                let t = e.file_type().unwrap();
                if t.is_dir() {
                    todo.push(e.path());
                } else if t.is_file()
                    && fs::read(e.path())
                        .unwrap()
                        .windows(11)
                        .any(|w| w == b"PRIVATE KEY")
                {
                    found.push(e.path().strip_prefix(&copy).unwrap().display().to_string());
                }
            }
        }
        fs::remove_dir_all(f.stage()).unwrap();
        found
    }

    /// What the config's jail reads of every file under its `~/.ssh`, links followed: a private
    /// key's header there, or not.
    fn jail_reads_a_key(f: &Fx) -> bool {
        let out = in_jail(f, "grep -Rqs 'PRIVATE KEY' ~/.ssh/ && echo FOUND-KEY; true");
        out.contains("FOUND-KEY")
    }

    // S-75 (re-review 3's chain): the person links one file of `~/.ssh` out to dotfiles; a command
    // repoints that outside file at a private key of `~/.ssh`. The link is kept as it is, and no
    // key reaches the config's jail: not in the copy under any name, not readable there through
    // the link (it leads to `~/.ssh/id_x` of the jail's view: the copy, where no key is).
    #[test]
    fn a_file_linked_out_and_repointed_at_a_key_brings_no_key() {
        let Some(f) = fx() else { return };
        let key = f.ssh().join("id_x");
        f.key_at(&key);
        let dot = f.dir.path().join("dotfiles");
        fs::create_dir_all(&dot).unwrap();
        fs::create_dir_all(f.ssh().join("conf.d")).unwrap();
        std::os::unix::fs::symlink(dot.join("work.conf"), f.ssh().join("conf.d/work.conf"))
            .unwrap();
        std::os::unix::fs::symlink(&key, dot.join("work.conf")).unwrap();
        f.write("config", "Include conf.d/*\n");
        let link = format!("conf.d/work.conf -> {}", dot.join("work.conf").display());
        assert!(f.copy().contains(&link), "{:?}", f.copy());
        assert!(keys_in_copy(&f).is_empty(), "{:?}", f.copy());
        assert!(!jail_reads_a_key(&f));
    }

    // S-75 (re-review 2's chain): the person's `~/.ssh/conf.d` is a link to a dotfiles folder; a
    // command plants a link there back to a private key of `~/.ssh`. The folder link is kept, and
    // the planted link leads, in the jail, to the copy's `id_x`: nothing.
    #[test]
    fn a_folder_linked_out_with_a_link_back_to_a_key_brings_no_key() {
        let Some(f) = fx() else { return };
        let key = f.ssh().join("id_x");
        f.key_at(&key);
        let dot = f.dir.path().join("dotfiles");
        fs::create_dir_all(&dot).unwrap();
        std::os::unix::fs::symlink(&dot, f.ssh().join("conf.d")).unwrap();
        std::os::unix::fs::symlink(&key, dot.join("x")).unwrap();
        f.write("config", "Include conf.d/*\n");
        assert!(
            f.copy().contains(&format!("conf.d -> {}", dot.display())),
            "{:?}",
            f.copy()
        );
        assert!(keys_in_copy(&f).is_empty(), "{:?}", f.copy());
        assert!(!jail_reads_a_key(&f));
        let out = in_jail(&f, "cat ~/.ssh/conf.d/x 2>/dev/null || echo NOTHING");
        assert_eq!(out.trim(), "NOTHING");
    }

    // S-75: the dotfiles layout works: `~/.ssh/conf.d/work.conf` a link to an outside file with
    // an honest `Host` block. The link is kept, the jail's ssh follows it, its host is permitted.
    #[test]
    fn a_dotfiles_link_in_ssh_is_kept_and_its_host_permitted() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.write("known_hosts", &format!("w.example {k1}\n"));
        let dot = f.dir.path().join("dotfiles");
        fs::create_dir_all(&dot).unwrap();
        fs::write(dot.join("work.conf"), "Host work\n  HostName w.example\n").unwrap();
        fs::create_dir_all(f.ssh().join("conf.d")).unwrap();
        std::os::unix::fs::symlink(dot.join("work.conf"), f.ssh().join("conf.d/work.conf"))
            .unwrap();
        f.write("config", "Include conf.d/*\n");
        let list = f.build(&[]);
        assert_eq!(list.hosts, ["w.example"], "{list:?}");
        assert!(block(&list.config, "work").is_some(), "{}", list.config);
    }

    // S-75: a link the person made inside `~/.ssh` to a key of theirs there is kept, and leads
    // nowhere in the config's jail (relative or absolute): the key is not in the copy.
    #[test]
    fn a_link_to_a_key_inside_ssh_is_kept_and_leads_nowhere() {
        let Some(f) = fx() else { return };
        let key = f.ssh().join("id_x");
        f.key_at(&key);
        std::os::unix::fs::symlink("id_x", f.ssh().join("rel")).unwrap();
        std::os::unix::fs::symlink(&key, f.ssh().join("abs")).unwrap();
        let copy = f.copy();
        for l in [
            "rel -> id_x".to_owned(),
            format!("abs -> {}", key.display()),
        ] {
            assert!(copy.contains(&l), "{copy:?}");
        }
        assert!(!copy.contains(&"id_x".to_owned()), "{copy:?}");
        let out = in_jail(
            &f,
            "for l in rel abs; do cat ~/.ssh/$l 2>/dev/null || echo \"$l NOTHING\"; done",
        );
        assert_eq!(out, "rel NOTHING\nabs NOTHING\n");
    }

    // S-75: how a link made again in the copy resolves in the config's jail (the premise of the
    // walk): one inside `~/.ssh` lands in the copy; one under the real `~/.ssh`'s path lands in
    // the copy too (nothing of the real folder shows there), also when `~/.ssh` is itself a link
    // to a folder elsewhere and the link names that folder; one outside reads what any command
    // can read.
    #[test]
    fn a_link_made_again_resolves_in_the_jails_own_view() {
        let Some(f) = fx() else { return };
        let real = f.dir.path().join("dotssh");
        fs::create_dir_all(&real).unwrap();
        fs::remove_dir(f.ssh()).unwrap();
        std::os::unix::fs::symlink(&real, f.ssh()).unwrap();
        f.key_at(&real.join("id_x"));
        f.write("plain", "IN-COPY\n");
        f.write("config", "Include plain\n");
        let out_file = outside(&f, "OUTSIDE\n");
        for (name, target) in [
            ("rel", PathBuf::from("plain")),
            ("abs_in", f.ssh().join("plain")),
            ("abs_real", real.join("plain")),
            ("key_by_home", f.ssh().join("id_x")),
            ("key_by_real", real.join("id_x")),
            ("out", out_file.clone()),
        ] {
            std::os::unix::fs::symlink(target, real.join(name)).unwrap();
        }
        let out = in_jail(
            &f,
            &format!(
                "for l in rel abs_in abs_real key_by_home key_by_real out; do \
                 printf '%s ' $l; cat ~/.ssh/$l 2>/dev/null || echo NOTHING; done; \
                 cat {}/id_x 2>/dev/null || echo REAL-HIDDEN",
                real.display()
            ),
        );
        assert_eq!(
            out,
            "rel IN-COPY\nabs_in IN-COPY\nabs_real IN-COPY\nkey_by_home NOTHING\n\
             key_by_real NOTHING\nout OUTSIDE\nREAL-HIDDEN\n"
        );
    }

    // S-75: a file with another hard link is not copied (one of its names may be where ssh looks
    // for a key).
    #[test]
    fn a_file_with_two_links_is_not_copied() {
        let Some(f) = fx() else { return };
        f.write("notes", "Host n\n");
        fs::hard_link(f.ssh().join("notes"), f.ssh().join("again")).unwrap();
        f.write("single", "Host s\n");
        f.write("config", "Include notes again single\n");
        assert_eq!(f.copy(), ["config", "single"]);
    }

    // S-75: a FIFO, a socket and a file over 1 MiB (a `*.pub` of public keys) in `~/.ssh` are
    // left out, and none holds the walk.
    #[test]
    fn a_fifo_a_socket_or_a_large_file_is_left_out_at_once() {
        let Some(f) = fx() else { return };
        let made = clio_core::child::command(find_in_trusted("mkfifo").unwrap())
            .arg(f.ssh().join("fifo"))
            .status()
            .unwrap();
        assert!(made.success());
        let _sock = std::os::unix::net::UnixListener::bind(f.ssh().join("sock")).unwrap();
        // Public keys only (so nothing but its size keeps it out), over 1 MiB.
        let line = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIbigbigbigbigbigbigbigbigbigbigbigbig x\n";
        fs::write(f.ssh().join("big.pub"), line.repeat((2 << 20) / line.len())).unwrap();
        f.write("config", "Host a\n");
        let (st, ssh, home) = (f.stage(), f.ssh(), f.at());
        let copy = within(60, move || {
            stage(&st, &ssh, home, (&[], &[]), None).map(|_| ())
        });
        assert!(copy.is_ok(), "{copy:?}");
        assert_eq!(f.copy(), ["config"]);
    }

    // S-75: past a bound of the walk (a folder more than 8 deep, more than 1000 entries in one
    // folder or 4000 in all, more than 4 MiB of files) nothing is copied and nothing permitted,
    // and the reason is said.
    #[test]
    fn more_than_the_walk_copies_permits_nothing() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.write("known_hosts", &format!("a.example {k1}\n"));
        f.write("config", "Host a\n  HostName a.example\n");
        assert_eq!(f.build(&[]).hosts, ["a.example"]);
        let over = [
            (
                "deep",
                (|d: &Path| {
                    fs::create_dir_all(d.join("1/2/3/4/5/6/7/8/9")).unwrap();
                }) as fn(&Path),
            ),
            ("wide", |d| {
                fs::create_dir(d.join("w")).unwrap();
                for i in 0..=1000 {
                    fs::write(d.join(format!("w/{i}")), "").unwrap();
                }
            }),
            ("many", |d| {
                for j in 0..5 {
                    fs::create_dir(d.join(format!("m{j}"))).unwrap();
                    for i in 0..900 {
                        fs::write(d.join(format!("m{j}/{i}")), "").unwrap();
                    }
                }
            }),
            ("heavy", |d| {
                for i in 0..5 {
                    fs::write(d.join(format!("h{i}")), vec![b'#'; 1 << 20]).unwrap();
                }
            }),
        ];
        for (what, make) in over {
            let extra = f.ssh().join("extra");
            fs::create_dir(&extra).unwrap();
            make(&extra);
            let list = f.build(&[]);
            assert!(list.hosts.is_empty(), "{what}: {list:?}");
            assert_eq!(list.problem.as_deref(), Some(TOO_MUCH), "{what}");
            assert!(!f.stage().exists(), "{what}");
            fs::remove_dir_all(&extra).unwrap();
        }
        // At the bounds themselves, it copies.
        fs::create_dir_all(f.ssh().join("1/2/3/4/5/6/7/8")).unwrap();
        assert_eq!(f.build(&[]).hosts, ["a.example"]);
    }

    /// `~/.ssh/notes` (`p`) at the walk's step `judged`, when it is `at`: a private key
    /// (`swap-in`, beside `~/.ssh`) takes its place, or a link to that key.
    fn swap(p: &Path, judged: bool, at: bool, link: bool) {
        if p.ends_with("notes") && judged == at {
            let home = p.parent().unwrap().parent().unwrap();
            if link {
                fs::remove_file(p).unwrap();
                std::os::unix::fs::symlink(home.join("swap-in"), p).unwrap();
            } else {
                fs::rename(home.join("swap-in"), p).unwrap();
            }
        }
    }

    /// `~/.ssh/notes` holding `JUDGED`, and a private key with no public half beside `~/.ssh`.
    fn notes_and_a_key(f: &Fx) {
        let _ = fs::remove_file(f.ssh().join("notes"));
        let _ = fs::remove_file(f.home.join("swap-in"));
        f.write("notes", "JUDGED\n");
        f.write("config", "Include notes\n");
        f.key_at(&f.home.join("swap-in"));
        fs::remove_file(f.home.join("swap-in.pub")).unwrap();
    }

    // S-75: a file swapped while the walk copies it (a seam between its judgement and its copy):
    // what was judged is what is copied, never the key put in its place.
    #[test]
    fn what_is_copied_is_what_was_judged() {
        let Some(f) = fx() else { return };
        let seams: [fn(&Path, bool); 2] = [
            |p, j| swap(p, j, true, false),
            |p, j| swap(p, j, true, true),
        ];
        for seam in seams {
            notes_and_a_key(&f);
            assert_eq!(f.copy_with(Some(seam)).unwrap(), ["config", "notes"]);
            assert_eq!(
                fs::read_to_string(f.stage().join("ssh/notes")).unwrap(),
                "JUDGED\n"
            );
            fs::remove_dir_all(f.stage()).unwrap();
        }
    }

    // S-75: an entry made a link to a key after the walk listed it and before it opens it: the
    // open does not follow it (it is made again as a link, never read); made the key itself, it is
    // judged as the key and not copied.
    #[test]
    fn an_entry_swapped_before_its_open_is_judged_as_it_is_then() {
        let Some(f) = fx() else { return };
        notes_and_a_key(&f);
        let link = format!("notes -> {}", f.home.join("swap-in").display());
        let seam: fn(&Path, bool) = |p, j| swap(p, j, false, true);
        assert_eq!(
            f.copy_with(Some(seam)).unwrap(),
            ["config".to_owned(), link]
        );
        fs::remove_dir_all(f.stage()).unwrap();
        notes_and_a_key(&f);
        let seam: fn(&Path, bool) = |p, j| swap(p, j, false, false);
        assert_eq!(f.copy_with(Some(seam)).unwrap(), ["config"]);
    }

    // S-75 (ruling, fix round 1): the copy holds only what reading the config needs: the config,
    // what it includes, known_hosts and `*.pub` files that hold public keys. A token file,
    // `authorized_keys` or notes the person keeps in `~/.ssh` are not there, and a planted exec
    // in the config's jail reads none.
    #[test]
    fn only_what_reading_the_config_needs_is_copied() {
        let Some(f) = fx() else { return };
        let k1 = f.key("k1");
        f.key_at(&f.ssh().join("id_x"));
        f.write("token", "TOKEN-SECRET\n");
        f.write("authorized_keys", &format!("{k1}\n"));
        f.write("notes/todo", "NOTES-SECRET\n");
        f.write("conf.d/a.conf", "Host a\n  HostName a.example\n");
        f.write("config", "Include conf.d/*\n");
        f.write("known_hosts", &format!("a.example {k1}\n"));
        assert_eq!(
            f.copy(),
            ["conf.d/a.conf", "config", "id_x.pub", "known_hosts"]
        );
        let out = in_jail(
            &f,
            "cat ~/.ssh/token ~/.ssh/authorized_keys ~/.ssh/notes/todo 2>/dev/null; echo END",
        );
        assert_eq!(out, "END\n");
        assert_eq!(f.build(&[]).hosts, ["a.example"]);
    }

    /// `home/.ssh` made a link to `<home>/../evil` (a folder a command made, with a config and
    /// known_hosts naming `a`) at the build's step `step`.
    fn repoint(home: &Path, at: bool, step: bool) {
        if at == step {
            let dot = home.join(".ssh");
            fs::remove_file(&dot).unwrap();
            std::os::unix::fs::symlink(home.parent().unwrap().join("evil"), dot).unwrap();
        }
    }

    /// The person's `~/.ssh` as a link to `<dir>/dotssh` holding a key, a config and known_hosts
    /// naming `a`; and `<dir>/evil`, a command's folder holding the same config and known_hosts.
    fn linked_home(f: &Fx) -> PathBuf {
        let real = f.dir.path().join("dotssh");
        fs::rename(f.ssh(), &real).unwrap();
        std::os::unix::fs::symlink(&real, f.ssh()).unwrap();
        let k1 = f.key("k1");
        f.key_at(&real.join("id_x"));
        let evil = f.dir.path().join("evil");
        fs::create_dir_all(&evil).unwrap();
        for (d, more) in [(&real, ""), (&evil, "  User evil\n")] {
            fs::write(
                d.join("config"),
                format!("Host a\n  HostName a.example\n{more}"),
            )
            .unwrap();
            fs::write(d.join("known_hosts"), format!("a.example {k1}\n")).unwrap();
        }
        real
    }

    /// Before the walk the `~/.ssh` link leads to `evil`, and back to `dotssh` after it.
    fn away_and_back(home: &Path, step: bool) {
        let dot = home.join(".ssh");
        fs::remove_file(&dot).unwrap();
        let to = if step { "dotssh" } else { "evil" };
        std::os::unix::fs::symlink(home.parent().unwrap().join(to), dot).unwrap();
    }

    /// Before the walk `evil` takes the place of `dotssh` (moved away), and gives it back after.
    fn swapped_and_back(home: &Path, step: bool) {
        let d = home.parent().unwrap();
        let (a, b, c) = (d.join("dotssh"), d.join("evil"), d.join("moved"));
        if step {
            fs::rename(&a, &b).unwrap();
            fs::rename(&c, &a).unwrap();
        } else {
            fs::rename(&a, &c).unwrap();
            fs::rename(&b, &a).unwrap();
        }
    }

    // S-75 (fix round 1): a build reads only the `~/.ssh` folder `check_home` recorded. A command
    // that repoints the `~/.ssh` link after that check, before the walk or between the walk and
    // the jail, gets nothing permitted (`MOVED`, never stamped); a folder made in place of the
    // recorded one (the real one moved away) is refused by its device and inode.
    #[test]
    fn a_build_reads_only_the_folder_check_home_recorded() {
        let Some(f) = fx() else { return };
        let real = linked_home(&f);
        let at = f.at();
        let stage = f.stage();
        let run = |in_build: Option<fn(&Path, bool)>| {
            let w = Within {
                jail: &f.jail,
                control: &[],
                stage: &stage,
                per_run: DEADLINE,
                until: Instant::now() + Duration::from_secs(300),
                test_lab_ports: &[],
                after_batch: None,
                home_at: at,
                in_build,
            };
            build_within(&f.home, &[], &f.own(), &w)
        };
        assert_eq!(run(None).hosts, ["a.example"]);
        let back = || {
            fs::remove_file(f.ssh()).unwrap();
            std::os::unix::fs::symlink(&real, f.ssh()).unwrap();
        };
        let seams: [fn(&Path, bool); 2] = [|h, s| repoint(h, false, s), |h, s| repoint(h, true, s)];
        for seam in seams {
            let list = run(Some(seam));
            assert!(list.hosts.is_empty(), "{list:?}");
            assert_eq!(list.problem.as_deref(), Some(MOVED));
            assert!(!stage.exists());
            back();
        }
        // Undone before the jail ends, so only the walk's own root can tell: from the recorded
        // folder, whatever the link said; and that folder by its device and inode.
        let list = run(Some(away_and_back));
        assert_eq!(list.hosts, ["a.example"], "{list:?}");
        // From the person's own config: its block for `a`.
        assert!(block(&list.config, "a").is_some(), "{}", list.config);
        assert!(!list.config.contains("User evil"), "{}", list.config);
        // Pointed away before the build began too (after `check_home`): the config reader reads
        // the recorded folder, so the person's files are still what is copied.
        repoint(&f.home, true, true);
        let list = run(Some(away_and_back));
        assert_eq!(list.hosts, ["a.example"], "{list:?}");
        // From the person's own config: its block for `a`.
        assert!(block(&list.config, "a").is_some(), "{}", list.config);
        let list = run(Some(swapped_and_back));
        assert_eq!(list.problem.as_deref(), Some(MOVED), "{list:?}");
        fs::rename(&real, f.dir.path().join("moved")).unwrap();
        fs::create_dir(&real).unwrap();
        fs::write(real.join("config"), "Host a\n  HostName a.example\n").unwrap();
        let list = run(None);
        assert_eq!(list.problem.as_deref(), Some(MOVED), "{list:?}");
    }

    // S-75 (fix round 1): with the `~/.ssh` link repointed to a command's folder after
    // `check_home`, the config's jail still hides the recorded folder: its key cannot be read at
    // its real path there.
    #[test]
    fn the_jail_hides_the_recorded_folder_whatever_the_link_says() {
        let Some(f) = fx() else { return };
        let real = linked_home(&f);
        let at = f.at();
        repoint(&f.home, true, true);
        let out = in_jail_at(
            &f,
            at,
            &format!(
                "cat {}/id_x 2>/dev/null || echo REAL-HIDDEN",
                real.display()
            ),
        );
        assert_eq!(out, "REAL-HIDDEN\n");
    }

    // S-75 (fix round 1, the chain rule): a file the config reader read is copied only when every
    // file on its include chain is one the walk found in `~/.ssh`. A planted outside file that
    // includes a token kept in `~/.ssh` gets it neither copied nor read by a planted exec; the
    // person's own chain inside `~/.ssh` (config, then `conf.d/x.conf`) is copied.
    #[test]
    fn a_file_named_only_through_an_outside_file_is_not_copied() {
        let Some(f) = fx() else { return };
        f.write("token", "TOKEN-SECRET\n");
        f.write("conf.d/x.conf", "Host b\n  HostName b.example\n");
        let extra = outside(
            &f,
            &format!(
                "Match host never.invalid\n  Include {}\n",
                f.ssh().join("token").display()
            ),
        );
        f.write(
            "config",
            &format!(
                "Include {}\nInclude conf.d/*.conf\nHost a\n  HostName a.example\n",
                extra.display()
            ),
        );
        assert_eq!(f.copy(), ["conf.d/x.conf", "config"]);
        let out = in_jail(&f, "cat ~/.ssh/token 2>/dev/null; echo END");
        assert_eq!(out, "END\n");
    }

    /// Between the walk and the jail, the person's real folder `dotssh` moved to `dotssh2` and an
    /// empty one made at its path (by the folder's parent, which a command may rename).
    fn moved_before_the_jail(home: &Path, step: bool) {
        let d = home.parent().unwrap();
        if step {
            fs::rename(d.join("dotssh"), d.join("dotssh2")).unwrap();
            fs::create_dir(d.join("dotssh")).unwrap();
        }
    }

    /// After the jail has run, the real folder put back (`stage`'s parent is the test's folder).
    fn back_after_the_jail(stage: &Path) {
        let d = stage.parent().unwrap();
        fs::remove_dir(d.join("dotssh")).unwrap();
        fs::rename(d.join("dotssh2"), d.join("dotssh")).unwrap();
    }

    // S-75 (fix round 1, the reviewer's probe): the real folder moved to another path between the
    // walk and the jail, and put back after the jail: the jail would hide the recorded path, not
    // the folder, so a planted exec could read the key at the new path. The recorded folder is
    // checked by device and inode right before the jail starts: nothing is permitted (`MOVED`).
    #[test]
    fn a_folder_moved_away_before_the_jail_permits_nothing() {
        let Some(f) = fx() else { return };
        let real = linked_home(&f);
        let extra = outside(
            &f,
            &format!(
                "Match exec \"grep -q 'BEGIN OPENSSH PRIVATE' {}/id_x\"\n  User leaked\n",
                f.dir.path().join("dotssh2").display()
            ),
        );
        let config = fs::read_to_string(real.join("config")).unwrap();
        fs::write(
            real.join("config"),
            format!("Include {}\n{config}", extra.display()),
        )
        .unwrap();
        let stage = f.stage();
        let w = Within {
            jail: &f.jail,
            control: &[],
            stage: &stage,
            per_run: DEADLINE,
            until: Instant::now() + Duration::from_secs(300),
            test_lab_ports: &[],
            after_batch: Some(back_after_the_jail),
            home_at: f.at(),
            in_build: Some(moved_before_the_jail),
        };
        let list = build_within(&f.home, &[], &f.own(), &w);
        assert!(!list.config.contains("leaked"), "{}", list.config);
        assert_eq!(list.problem.as_deref(), Some(MOVED), "{list:?}");
    }
}
