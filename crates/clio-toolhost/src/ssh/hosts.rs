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
use std::time::Duration;

use clio_node::{HostJail, HostJob, find_in_trusted};

use crate::walls::is_self;

/// Why nothing is permitted when the person's config cannot be read in a jail.
pub const NO_JAIL: &str = "Clio reads the person's ssh config only in a jail of its own, and that jail cannot run here, so Clio's ssh agent permits no host";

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
/// hidden there.
pub fn build(
    home: &Path,
    named: &[String],
    own_keys: &Path,
    jail: &HostJail,
    control: &[PathBuf],
) -> List {
    build_within(home, named, own_keys, DEADLINE, &[], (jail, control))
}

/// `build`, with `test_lab_ports`: the SSH lab's own throwaway servers, which listen on
/// `127.0.0.1` at these ports, pass the by-name check for this machine (every other check still
/// runs). Only `SshCfg::test_lab_loopback_ports` gives it any; product code gives none.
pub(crate) fn build_within(
    home: &Path,
    named: &[String],
    own_keys: &Path,
    limit: Duration,
    test_lab_ports: &[u16],
    (jail, control): (&HostJail, &[PathBuf]),
) -> List {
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
    config_names(&config, home, 0, &mut read, &mut candidates);
    candidates.extend(FORGES.iter().map(|s| (*s).to_owned()));
    candidates.extend(
        named[named.len().saturating_sub(MAX_NAMED)..]
            .iter()
            .cloned(),
    );
    candidates.retain(|c| valid_candidate(c));

    let (Some(ssh), Some(keygen)) = (find_in_trusted("ssh"), find_in_trusted("ssh-keygen")) else {
        return List {
            read,
            ..List::default()
        };
    };

    // Lines carrying a key the person revoked, or one of this machine's own, are never copied.
    let mut banned = BTreeSet::new();
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap_or_default();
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
        let key = match std::fs::read_to_string(&p) {
            Ok(text) => text.split_whitespace().nth(1).map(str::to_owned),
            Err(e) => return refuse(read, format!("{}: {e}", p.display())),
        };
        match key {
            Some(k) => banned.insert(k),
            None => return refuse(read, format!("{}: no key in it", p.display())),
        };
    }

    let cfg = if config.is_file() {
        config.as_path()
    } else {
        Path::new("/dev/null")
    };
    let found = |lookup: &str| known_lines(&keygen, &files, lookup, &banned, limit);
    let reader = Reader::new(jail, home, control);
    let mut kept: Vec<Host> = candidates
        .iter()
        .filter_map(|c| resolve(&reader, &ssh, cfg, c, &found, limit, test_lab_ports))
        .collect();
    // A run the jail could not start read nothing: never a list built without it.
    if let Some(e) = reader.failed.into_inner() {
        return List {
            read,
            problem: Some(format!("{NO_JAIL} ({e})")),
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

/// `cand` as the person's own `ssh` would reach it, if their `known_hosts` answers for it and
/// every value the jail's block needs is plain; otherwise `None` (the host is left out).
fn resolve(
    reader: &Reader,
    ssh: &Path,
    cfg: &Path,
    cand: &str,
    found: &dyn Fn(&str) -> Vec<String>,
    limit: Duration,
    test_lab_ports: &[u16],
) -> Option<Host> {
    let (name, port) = match cand.strip_prefix('[').and_then(|r| r.split_once("]:")) {
        Some((n, p)) => (n, Some(p)),
        None => (cand, None),
    };
    if is_self(name) {
        return None;
    }
    let home = reader.home.as_path();
    let p = reader.ssh_g(ssh, cfg, name, port, limit)?;
    // What ssh resolves the name to (lowercase, numbers made plain: `0x7f000001` is
    // `127.0.0.1`), with a port or without.
    let this_machine = |hostname: &str, port: &str| {
        let lab = hostname == "127.0.0.1"
            && port
                .parse::<u16>()
                .is_ok_and(|p| test_lab_ports.contains(&p));
        is_self(hostname) && !lab
    };
    let ids = identities(&p, home)?;
    if port.is_some() {
        if this_machine(one(&p, "hostname")?, one(&p, "port")?) {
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
    if one(&p, "proxycommand").is_some_and(|v| v != "none") {
        return None;
    }
    let (hostname, port) = (one(&p, "hostname")?, one(&p, "port")?);
    if !plain(hostname) || !valid_port(port) || this_machine(hostname, port) {
        return None;
    }
    let lookup = match one(&p, "hostkeyalias") {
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
        match one(&p, k) {
            Some(v) if one(&d, k) != Some(v) => {
                if !valid_value(k, v) {
                    return None;
                }
                block.push(format!("{word} {v}"));
            }
            _ => {}
        }
    }
    let jumps = one(&p, "proxyjump")
        .map(|v| v.split(',').map(str::to_owned).collect())
        .unwrap_or_default();
    Some(Host {
        name: cand.to_owned(),
        lookup,
        lines,
        block,
        own_ids: all(&p, "identityfile") != all(&d, "identityfile"),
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

/// Where `ssh -G` reads the person's config: the launcher's read-only job (a review's): the
/// machine read-only, a private `/tmp` and `/dev`, `/run` hidden, no new privileges, no network,
/// no Unix socket under bwrap; Clio's folders (`control`), every credential row of the walls but
/// `~/.ssh`, the system's ssh drop-ins under bwrap (`walls::UNMAPPED`), the passwd home's `.ssh`
/// when it is not this home's, and every private key file of `~/.ssh` hidden. What a `Match exec`
/// there can still learn is what the config itself needs: `~/.ssh` without its private keys, and
/// the rest of the readable machine.
struct Reader<'a> {
    jail: &'a HostJail,
    home: PathBuf,
    masks: Vec<PathBuf>,
    /// Why a run could not start in the jail: the build then permits nothing.
    failed: std::cell::RefCell<Option<String>>,
}

impl<'a> Reader<'a> {
    fn new(jail: &'a HostJail, home: &Path, control: &[PathBuf]) -> Self {
        let mut masks = control.to_vec();
        masks.extend(crate::walls::closed(home, &["ssh"], &[]).0);
        masks.extend(crate::walls::unmapped(
            Some(jail.launcher()),
            crate::walls::UNMAPPED,
        ));
        let own = home.join(".ssh");
        masks.extend(
            super::jail_ssh_dir().filter(|d| d.canonicalize().ok() != own.canonicalize().ok()),
        );
        masks.extend(private_keys(&own));
        Self {
            jail,
            home: home.to_owned(),
            masks,
            failed: std::cell::RefCell::new(None),
        }
    }

    /// `ssh -G -F cfg [-p port] -- name` in the jail; its standard output when it ended well
    /// within `limit` (the launcher kills its own process group, and stops its unit, past it).
    fn ssh_g(
        &self,
        ssh: &Path,
        cfg: &Path,
        name: &str,
        port: Option<&str>,
        limit: Duration,
    ) -> Option<Vec<(String, String)>> {
        let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
        let mut line = format!(
            "exec {} -G -F {}",
            q(&ssh.to_string_lossy()),
            q(&cfg.to_string_lossy())
        );
        if let Some(p) = port {
            line.push_str(&format!(" -p {}", q(p)));
        }
        line.push_str(&format!(" -- {}", q(name)));
        let job = HostJob {
            command: line,
            cwd: self.home.clone(),
            home: self.home.clone(),
            network: false,
            timeout: Some(limit),
            max_output: 1 << 20,
            masks: self.masks.clone(),
            read_only: true,
            sockets: false,
            shows: vec![],
            login: false,
            env: vec![],
            binds: vec![],
        };
        match self.jail.run(&job) {
            Err(e) => {
                self.failed.borrow_mut().get_or_insert(e);
                None
            }
            Ok(o) => (o.success() && !o.truncated).then(|| parse_g(o.stdout.as_bytes())),
        }
    }
}

/// The private key files of `dir` (two levels down at most): a file with a `<file>.pub` beside
/// it, or one whose first line says it is a private key. `ssh -G` reads none of them.
fn private_keys(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![(dir.to_path_buf(), 0)];
    while let Some((d, depth)) = todo.pop() {
        for e in std::fs::read_dir(&d)
            .into_iter()
            .flatten()
            .flatten()
            .take(1000)
        {
            let p = e.path();
            match std::fs::metadata(&p) {
                Ok(m) if m.is_dir() && depth < 2 => todo.push((p, depth + 1)),
                Ok(m) if m.is_file() && p.extension().is_none_or(|x| x != "pub") => {
                    let mut head = [0u8; 64];
                    let n = std::fs::File::open(&p)
                        .and_then(|mut f| f.read(&mut head))
                        .unwrap_or(0);
                    let head = String::from_utf8_lossy(&head[..n]);
                    let key = (head.starts_with("-----BEGIN ") && head.contains("PRIVATE KEY"))
                        || head.starts_with("PuTTY-User-Key-File");
                    if key || public(&p).is_file() {
                        out.push(p);
                    }
                }
                _ => {}
            }
        }
    }
    out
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

/// The `Host` and `HostName` names of the person's config and of the files it includes (a path,
/// or every file of `<dir>/*`), as candidates.
fn config_names(
    path: &Path,
    home: &Path,
    depth: usize,
    read: &mut Vec<PathBuf>,
    out: &mut BTreeSet<String>,
) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    if depth > 0 {
        read.push(path.to_owned());
    }
    for line in text.lines() {
        let line = line.trim();
        let mut it = line.splitn(2, |c: char| c.is_whitespace() || c == '=');
        let keyword = it.next().unwrap_or("").to_lowercase();
        let rest = it.next().unwrap_or("");
        let args = rest
            .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
            .split_whitespace()
            .map(|a| a.trim_matches('"'));
        match keyword.as_str() {
            "host" | "hostname" => out.extend(args.map(str::to_owned)),
            // OpenSSH's own bound on nested includes.
            "include" if depth < 16 => {
                for a in args {
                    let (folder, files) = included(a, home);
                    read.extend(folder.filter(|f| !read.contains(f)));
                    for p in files {
                        if !read.contains(&p) {
                            config_names(&p, home, depth + 1, read, out);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// An `Include` argument's files: a path, or every file of `<dir>/*` (and that folder, whose new
/// files are a change); any other pattern is not followed.
fn included(arg: &str, home: &Path) -> (Option<PathBuf>, Vec<PathBuf>) {
    let path = match arg.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => home.join(".ssh").join(arg),
    };
    let glob = |s: &str| s.contains(['*', '?', '[']);
    if !glob(arg) {
        return (None, vec![path]);
    }
    let (Some(parent), Some("*")) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
    else {
        return (None, Vec::new());
    };
    if glob(&parent.to_string_lossy()) {
        return (None, Vec::new());
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    (Some(parent.to_owned()), files)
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

        fn build(&self, named: &[&str]) -> List {
            let named: Vec<String> = named.iter().map(|s| (*s).to_owned()).collect();
            build(&self.home, &named, &self.own(), &self.jail, &[])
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
        let list = build_within(
            &f.home,
            &named,
            &f.own(),
            Duration::from_secs(1),
            &[],
            (&f.jail, &[]),
        );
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
        let lab =
            |own: &[u16]| build_within(&f.home, &named, &f.own(), DEADLINE, own, (&f.jail, &[]));
        assert!(
            build(&f.home, &named, &f.own(), &f.jail, &[])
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
        let list = build(&f.home, &named, &f.own(), &f.jail, &[]);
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
    // but `~/.ssh`, the private keys inside `~/.ssh` (by a `.pub` beside them or by their first
    // line), the passwd home's `.ssh` when it is another, and under bwrap the system's ssh
    // drop-ins; the config, its known_hosts and the public halves stay readable. The launcher is
    // told: the machine read-only, no network, `/run` hidden, a `/tmp` of its own.
    #[test]
    fn the_config_is_read_in_a_jail_that_hides_keys_and_clio() {
        let Some(f) = fx() else { return };
        f.key_at(&f.ssh().join("id_x"));
        f.write("raw", "-----BEGIN OPENSSH PRIVATE KEY-----\nxx\n");
        f.write("config", "Host a\n  HostName a.example\n");
        f.write("known_hosts", "a.example ssh-ed25519 AAAA\n");
        f.write("conf.d/deep_key", "-----BEGIN RSA PRIVATE KEY-----\n");
        fs::create_dir_all(f.home.join(".aws")).unwrap();
        let control = f.dir.path().join("clio-data");
        fs::create_dir_all(&control).unwrap();
        let r = Reader::new(&f.jail, &f.home, std::slice::from_ref(&control));
        let has = |p: &Path| r.masks.iter().any(|m| m == p);
        for p in [
            control.clone(),
            f.home.join(".aws"),
            f.ssh().join("id_x"),
            f.ssh().join("raw"),
            f.ssh().join("conf.d/deep_key"),
        ] {
            assert!(has(&p), "{} not hidden: {:?}", p.display(), r.masks);
        }
        for p in ["config", "known_hosts", "id_x.pub", "conf.d"] {
            assert!(!has(&f.ssh().join(p)), "{p} hidden");
        }
        assert!(!has(&f.ssh()));
        if let Some(d) = crate::ssh::jail_ssh_dir() {
            assert!(has(&d), "the passwd home's .ssh is readable");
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
            binds: vec![],
        };
        let (_, a) = f.jail.args(&job).unwrap();
        let pair = |x: &str, y: &str| a.windows(2).any(|w| w[0] == x && w[1] == y);
        assert!(a.windows(3).any(|w| w == ["--ro-bind", "/", "/"]), "{a:?}");
        assert!(a.iter().any(|x| x == "--unshare-net"), "{a:?}");
        assert!(pair("--tmpfs", "/run") && pair("--tmpfs", "/tmp"), "{a:?}");
        assert!(!a.iter().any(|x| x == "--bind"), "{a:?}");
    }
}
