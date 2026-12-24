//! Docker in Clio's own environment (S-75, S-81). A line that is nothing but Docker's client
//! reaches this machine's daemon (`walls::line`: its socket is hidden from everything else), and
//! the daemon is root: what a line asks of it is read here before it runs, and again when the
//! person's yes runs it. A container that opens the machine (its system folders, the home, a wall,
//! the socket, its namespaces or devices) is refused whoever asks; what Clio cannot tell waits.
//!
//! This is a list, not a wall: whoever can start a container can be root on the machine another
//! way (docs/threat-model.md, "Docker is root").

use std::path::{Path, PathBuf};
use std::time::Duration;

use clio_node::HostJob;
use serde_json::Value;

use crate::ToolHost;
use crate::ask::{Class, HostRules, squash, unquoted, without_data};
use crate::host::{Host, programs, real};
use crate::walls::{WALLS, path_of};

pub(crate) const PROGRAMS: [&str; 3] = ["docker", "docker-compose", "podman"];

/// Why a line waits that Clio cannot read whole: an option, a command of Docker's or a key of a
/// compose file it does not know, or a project it could not resolve in time.
pub const UNSEEN: &str =
    "Clio cannot tell what this Docker command would start or open on the machine";

/// What the model is told when Docker itself cannot read the project: nothing waits, since the
/// person's yes would run into the same error.
pub const UNREAD: &str = "Docker cannot read this compose project as it is, so Clio cannot see what it would start: not done. Run `docker compose config` alone on its line (with the same -f), fix what it says (an included project must be a file of this machine, and none is read from standard input) and try again";

/// What the person is told when their yes comes after what the line starts changed.
pub const CHANGED: &str = "what this Docker command would start is not what it was when it was set aside: as it is now, Docker cannot read it or it opens the machine, and Clio does not run it, not even with your yes";

/// The longest a question to Docker may take.
const ASK_SECS: u64 = 20;

/// What `docker_look` says of a command that reaches this machine's daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    /// Nothing it asks for opens the machine.
    Runs,
    /// Clio cannot tell (`UNSEEN`).
    Waits,
    /// It opens the machine (`ask::ACCESS_REFUSED`): no yes runs it.
    Refused,
    /// `UNREAD`.
    Unread,
}

/// What one Docker command asks for, by its words or by what Docker resolved of a project.
#[derive(Debug, Default)]
pub(crate) struct Asks {
    /// It deletes volumes (`delete`) or publishes an image or a project (`send`).
    pub(crate) class: Option<Class>,
    /// It names another machine's daemon, or another folder of settings: never this socket.
    pub(crate) elsewhere: bool,
    /// It opens the machine whatever it mounts.
    pub(crate) opens: bool,
    unknown: bool,
    /// The folders of the machine it mounts, and whether read-only.
    mounts: Vec<(String, bool)>,
    /// The containers it goes into, or whose mounts or namespace it takes.
    containers: Vec<String>,
    /// `docker compose` and its own options, of a line that makes the project's containers.
    project: Option<Vec<String>>,
    /// The same, and the service it goes into.
    service: Option<(Vec<String>, String)>,
}

/// Options that lead a client to another daemon.
const ELSEWHERE: [&str; 10] = [
    "-H",
    "--host",
    "-c",
    "--context",
    "--config",
    "--tls",
    "--tlsverify",
    "--tlscacert",
    "--tlscert",
    "--tlskey",
];
const GLOBAL_FLAGS: &[&str] = &[
    "-D",
    "--debug",
    "-v",
    "--version",
    "--help",
    "--tls",
    "--tlsverify",
];
const GLOBAL_VALUED: &[&str] = &[
    "-l",
    "--log-level",
    "-H",
    "--host",
    "-c",
    "--context",
    "--config",
    "--tlscacert",
    "--tlscert",
    "--tlskey",
];
const COMPOSE_FLAGS: &[&str] = &[
    "--all-resources",
    "--compatibility",
    "--dry-run",
    "--verbose",
    "-v",
    "--version",
    "--help",
    "--tls",
    "--tlsverify",
];
const COMPOSE_VALUED: &[&str] = &[
    "--ansi",
    "--env-file",
    "-f",
    "--file",
    "--parallel",
    "--profile",
    "--progress",
    "--project-directory",
    "-p",
    "--project-name",
    "-H",
    "--host",
    "-c",
    "--context",
    "--tlscacert",
    "--tlscert",
    "--tlskey",
];
/// `run`, `create`, `exec` and `attach`, compose's too: the options with no value.
const FLAGS: &[&str] = &[
    "-d",
    "--detach",
    "-i",
    "--interactive",
    "-t",
    "--tty",
    "-T",
    "--no-tty",
    "--no-TTY",
    "--no-stdin",
    "--rm",
    "--init",
    "-P",
    "--publish-all",
    "--service-ports",
    "--read-only",
    "--no-healthcheck",
    "--oom-kill-disable",
    "--sig-proxy",
    "-q",
    "--quiet",
    "--quiet-build",
    "--quiet-pull",
    "--build",
    "--no-deps",
    "--no-recreate",
    "--remove-orphans",
    "--use-aliases",
    "--dry-run",
    "--help",
    "--privileged",
    "--use-api-socket",
];
/// … and those that take one. One in neither list is not known: the line waits.
const VALUED: &[&str] = &[
    "-a",
    "--attach",
    "--add-host",
    "--blkio-weight",
    "-c",
    "--cpu-shares",
    "--cap-add",
    "--cap-drop",
    "--cgroupns",
    "--cidfile",
    "--cpu-period",
    "--cpu-quota",
    "--cpus",
    "--cpuset-cpus",
    "--cpuset-mems",
    "--detach-keys",
    "--device",
    "--device-cgroup-rule",
    "--dns",
    "--dns-option",
    "--dns-search",
    "--domainname",
    "--entrypoint",
    "-e",
    "--env",
    "--env-file",
    "--env-from-file",
    "--expose",
    "--gpus",
    "--group-add",
    "--health-cmd",
    "--health-interval",
    "--health-retries",
    "--health-start-interval",
    "--health-start-period",
    "--health-timeout",
    "-h",
    "--hostname",
    "--index",
    "--ip",
    "--ip6",
    "--ipc",
    "-l",
    "--label",
    "--label-file",
    "--link",
    "--log-driver",
    "--log-opt",
    "--mac-address",
    "-m",
    "--memory",
    "--memory-reservation",
    "--memory-swap",
    "--memory-swappiness",
    "--mount",
    "--name",
    "--net",
    "--net-alias",
    "--network",
    "--network-alias",
    "--oom-score-adj",
    "--pid",
    "--pids-limit",
    "--platform",
    "-p",
    "--publish",
    "--pull",
    "--restart",
    "--security-opt",
    "--shm-size",
    "--stop-signal",
    "--stop-timeout",
    "--sysctl",
    "--tmpfs",
    "-u",
    "--ulimit",
    "--umask",
    "--user",
    "--userns",
    "--uts",
    "-v",
    "--volume",
    "--volumes-from",
    "-w",
    "--workdir",
];
/// Commands that start nothing new and go into no container, whatever their options.
const PLAIN: [&str; 36] = [
    "commit", "diff", "events", "export", "help", "history", "images", "import", "info", "inspect",
    "kill", "list", "load", "logs", "ls", "pause", "port", "prune", "ps", "pull", "rename",
    "restart", "rm", "remove", "rmi", "save", "search", "start", "stats", "stop", "tag", "top",
    "unpause", "update", "version", "wait",
];
const COMPOSE_PLAIN: [&str; 23] = [
    "config", "convert", "down", "events", "export", "help", "images", "kill", "logs", "ls",
    "pause", "port", "ps", "pull", "restart", "rm", "start", "stats", "stop", "top", "unpause",
    "version", "wait",
];
/// What a container has anyway: naming one again, after `--cap-drop=ALL`, gives nothing more.
const PLAIN_CAPS: [&str; 14] = [
    "AUDIT_WRITE",
    "CHOWN",
    "DAC_OVERRIDE",
    "FOWNER",
    "FSETID",
    "KILL",
    "MKNOD",
    "NET_BIND_SERVICE",
    "NET_RAW",
    "SETFCAP",
    "SETGID",
    "SETPCAP",
    "SETUID",
    "SYS_CHROOT",
];
/// The keys of a service that open nothing. One that is neither here nor in `resolved` waits.
const SERVICE_KEYS: [&str; 64] = [
    "annotations",
    "attach",
    "blkio_config",
    "cap_drop",
    "command",
    "configs",
    "container_name",
    "cpu_count",
    "cpu_percent",
    "cpu_period",
    "cpu_quota",
    "cpu_shares",
    "cpus",
    "cpuset",
    "depends_on",
    "deploy",
    "develop",
    "dns",
    "dns_opt",
    "dns_search",
    "domainname",
    "entrypoint",
    "env_file",
    "environment",
    "expose",
    "external_links",
    "extra_hosts",
    "gpus",
    "group_add",
    "healthcheck",
    "hostname",
    "image",
    "init",
    "label_file",
    "labels",
    "links",
    "mac_address",
    "mem_limit",
    "mem_reservation",
    "mem_swappiness",
    "memswap_limit",
    "network_mode",
    "networks",
    "oom_kill_disable",
    "oom_score_adj",
    "pids_limit",
    "platform",
    "ports",
    "profiles",
    "pull_policy",
    "read_only",
    "restart",
    "scale",
    "secrets",
    "shm_size",
    "stdin_open",
    "stop_grace_period",
    "stop_signal",
    "sysctls",
    "tmpfs",
    "tty",
    "ulimits",
    "user",
    "working_dir",
];

/// The system's own folders, and the daemons': mounting one, one inside it or one above it hands
/// a container the machine. `/home` but for the person's own (`opens_machine`).
const SYSTEM: [&str; 18] = [
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/home",
    "/lib",
    "/lib32",
    "/lib64",
    "/proc",
    "/root",
    "/run",
    "/sbin",
    "/sys",
    "/usr",
    "/var/backups",
    "/var/lib",
    "/var/run",
    "/var/spool",
];
/// What containers mount of them to know the time and the certificates: fine read-only.
const SHOWN: [&str; 5] = [
    "/etc/localtime",
    "/etc/ssl/certs",
    "/etc/timezone",
    "/usr/share/ca-certificates",
    "/usr/share/zoneinfo",
];

/// A capability a container has anyway.
fn plain_cap(c: &str) -> bool {
    let c = c.to_uppercase();
    PLAIN_CAPS.contains(&c.trim_start_matches("CAP_"))
}

/// The one security option that only takes away.
fn hardens(o: &str) -> bool {
    o.starts_with("no-new-privileges")
}

/// A log sent to a Unix socket of the machine: the daemon connects to it, as root.
fn to_socket(o: &str) -> bool {
    o.contains("unix://") || o.contains("unixgram://")
}

/// A word that is a path of the machine, not a volume's name.
fn is_path(w: &str) -> bool {
    w.starts_with(['/', '.', '~'])
}

/// `long` or the short option `short`, alone or in a cluster (`-fv`).
fn has(w: &[&str], short: char, long: &str) -> bool {
    w.iter().any(|a| match a.strip_prefix("--") {
        Some(_) => a.split('=').next() == Some(long),
        None => a.strip_prefix('-').is_some_and(|c| c.contains(short)),
    })
}

/// The options of `w` before its first other word (`all`: wherever they are), each with its value
/// (`true` for one with none); the words from there on; and whether every option is in `flags` or
/// `valued`.
fn options<'a>(
    w: &[&'a str],
    flags: &[&str],
    valued: &[&str],
    all: bool,
) -> (Vec<(String, &'a str)>, Vec<&'a str>, bool) {
    let (mut got, mut rest, mut known) = (Vec::new(), Vec::new(), true);
    let mut i = 0;
    while let Some(a) = w.get(i).copied() {
        i += 1;
        if !a.starts_with('-') || a == "-" || (a == "--" && !all) {
            if a != "--" {
                rest.push(a);
            }
            if all {
                continue;
            }
            rest.extend(&w[i..]);
            break;
        }
        let mut next = || {
            i += 1;
            w.get(i - 1).copied().unwrap_or("")
        };
        if a.starts_with("--") {
            let (name, value) = a.split_once('=').map_or((a, None), |(n, v)| (n, Some(v)));
            let takes = valued.contains(&name);
            known &= takes || flags.contains(&name);
            let value = value.unwrap_or_else(|| if takes { next() } else { "true" });
            got.push((name.to_owned(), value));
            continue;
        }
        for (at, c) in a.char_indices().skip(1) {
            let name = format!("-{c}");
            if valued.contains(&name.as_str()) {
                let glued = &a[at + c.len_utf8()..];
                let value = if glued.is_empty() {
                    next()
                } else {
                    glued.strip_prefix('=').unwrap_or(glued)
                };
                got.push((name, value));
                break;
            }
            known &= flags.contains(&name.as_str());
            got.push((name, "true"));
        }
    }
    (got, rest, known)
}

/// The container (or service) of each `name:path` of a `cp`.
fn copied<'a>(w: &[&'a str]) -> Vec<&'a str> {
    w.iter()
        .filter(|a| !a.starts_with('-'))
        .filter_map(|a| a.split_once(':'))
        .map(|(c, _)| c)
        .filter(|c| !c.contains('/') && !is_path(c))
        .collect()
}

/// What `w` (one simple command whose program is one of `PROGRAMS`) asks for, by its words alone.
pub(crate) fn read(w: &[&str]) -> Asks {
    let mut a = Asks::default();
    if w[0] == "docker-compose" {
        a.compose(w, 1);
        return a;
    }
    let (got, rest, known) = options(&w[1..], GLOBAL_FLAGS, GLOBAL_VALUED, false);
    a.unknown = !known;
    a.elsewhere = got.iter().any(|(n, _)| ELSEWHERE.contains(&n.as_str()));
    let Some((sub, args)) = rest.split_first() else {
        return a;
    };
    // `container run` is `run`, `image push` is `push`: the word that groups them, then the verb.
    const GROUPS: [&str; 9] = [
        "builder",
        "buildx",
        "container",
        "context",
        "image",
        "network",
        "plugin",
        "system",
        "volume",
    ];
    let (group, verb, args) = match args.split_first() {
        Some((v, more)) if GROUPS.contains(sub) => (*sub, *v, more),
        _ => ("", *sub, args),
    };
    match (group, verb) {
        ("", "compose") => a.compose(w, w.len() - args.len()),
        ("" | "container", "run" | "create") => {
            a.container(args, false);
        }
        ("" | "container", "exec" | "attach") => {
            let rest = a.container(args, false);
            a.containers.extend(rest.first().map(|c| (*c).to_owned()));
        }
        ("" | "container", "cp") => a
            .containers
            .extend(copied(args).into_iter().map(str::to_owned)),
        // `start -ai` goes into it as `attach` does.
        ("" | "container", "start") if has(args, 'i', "--interactive") => a.containers.extend(
            args.iter()
                .filter(|c| !c.starts_with('-'))
                .map(|c| (*c).to_owned()),
        ),
        ("" | "container", "rm" | "remove") if has(args, 'v', "--volumes") => {
            a.class = Some(Class::Delete);
        }
        ("" | "builder" | "buildx" | "image", "build" | "b") => a.build(args),
        ("" | "image" | "plugin", "push") => (a.class, a.unknown) = (Some(Class::Send), true),
        ("volume", "create") => a.volume_create(args),
        ("volume", "rm" | "remove" | "prune") | ("system", "prune" | "reset") => {
            a.class = Some(Class::Delete);
        }
        ("" | "builder" | "container" | "image", v) if PLAIN.contains(&v) => {}
        ("network", _)
        | ("volume" | "plugin" | "context", "ls" | "list" | "inspect" | "show")
        | ("system", "df" | "info" | "events")
        | ("buildx", "ls" | "inspect" | "du" | "version" | "prune" | "history") => {}
        // A plugin runs as root on the machine, a builder of one's own is a privileged container,
        // and `dial-stdio` is the socket itself.
        ("plugin", _) | ("buildx", "create") | (_, "dial-stdio") => a.opens = true,
        _ => {
            a.unknown = true;
            a.container(args, true);
        }
    }
    a
}

impl Asks {
    /// The options of `run`, `create`, `exec` or `attach` (`all`: of a command Clio does not know,
    /// wherever they are), and the words after them.
    fn container<'a>(&mut self, w: &[&'a str], all: bool) -> Vec<&'a str> {
        let (mut got, rest, known) = options(w, FLAGS, VALUED, all);
        if !known {
            // Where its own words end is not known: any that would open the machine counts.
            self.unknown = true;
            got = options(w, FLAGS, VALUED, true).0;
        }
        for (name, v) in got {
            match name.as_str() {
                "--privileged" | "--use-api-socket" => self.opens |= v != "false",
                "--device" | "--device-cgroup-rule" => self.opens = true,
                "--cap-add" => self.opens |= !plain_cap(v),
                "--security-opt" => self.opens |= !hardens(v),
                "--pid" | "--ipc" | "--uts" | "--userns" | "--cgroupns" => self.namespace(v),
                "--volumes-from" => self
                    .containers
                    .extend(v.split(':').next().map(str::to_owned)),
                "--log-opt" => self.opens |= to_socket(v),
                "-v" | "--volume" => self.volume(v),
                "--mount" => self.mount(v),
                _ => {}
            }
        }
        rest
    }

    /// `host` is the machine's; another container's is as open as that container.
    fn namespace(&mut self, v: &str) {
        self.opens |= v == "host";
        self.containers
            .extend(v.strip_prefix("container:").map(str::to_owned));
    }

    /// `source:target[:options]`; one word alone is a volume with no name.
    fn volume(&mut self, v: &str) {
        let mut parts = v.split(':');
        let source = parts.next().unwrap_or("");
        if parts.next().is_some() && is_path(source) {
            let ro = parts.any(|o| o.split(',').any(|o| o == "ro"));
            self.mounts.push((source.to_owned(), ro));
        }
    }

    /// `--mount key=value,…`.
    fn mount(&mut self, v: &str) {
        let pairs: Vec<(String, &str)> = v
            .split(',')
            .map(|p| p.trim_matches('"'))
            .map(|p| p.split_once('=').unwrap_or((p, "true")))
            .map(|(k, v)| (k.to_lowercase(), v))
            .collect();
        let is = |k: &str, v: &str| pairs.iter().any(|(a, b)| a == k && *b == v);
        let ro = is("readonly", "true") || is("ro", "true");
        for (k, v) in &pairs {
            match k.as_str() {
                "source" | "src" if is("type", "bind") || is_path(v) => {
                    self.mounts.push(((*v).to_owned(), ro));
                }
                "volume-driver" => self.unknown |= *v != "local",
                "volume-opt" => self.driver_opt(v.split_once('=').unwrap_or((v, ""))),
                _ => {}
            }
        }
    }

    /// An option of a local volume, which may be any folder of the machine by another name.
    fn driver_opt(&mut self, (k, v): (&str, &str)) {
        match k {
            "type" => self.unknown |= !["", "none", "bind", "tmpfs"].contains(&v),
            "o" => self.unknown |= v.contains('/') || v.contains("addr"),
            "device" if v == "tmpfs" => {}
            // The daemon works from `/`.
            "device" => self.mounts.push((format!("/{v}"), false)),
            _ => self.unknown = true,
        }
    }

    fn volume_create(&mut self, w: &[&str]) {
        let valued = ["-d", "--driver", "--label", "--name", "-o", "--opt"];
        let (got, _, known) = options(w, &["--help"], &valued, true);
        self.unknown |= !known;
        for (name, v) in got {
            match name.as_str() {
                "-d" | "--driver" => self.unknown |= v != "local",
                "-o" | "--opt" => self.driver_opt(v.split_once('=').unwrap_or((v, ""))),
                _ => {}
            }
        }
    }

    /// A build's steps run closed in, with no folder of the machine; its client, which reads the
    /// context, the secrets and the keys it is given, runs in the jail as any command.
    fn build(&mut self, w: &[&str]) {
        let text = w.join(" ");
        let long = |o: &str| w.iter().any(|a| a.split('=').next() == Some(o));
        self.opens |= text.contains("security.insecure") || long("--security-opt");
        if long("--push") || text.contains("type=registry") || text.contains("push=true") {
            (self.class, self.unknown) = (Some(Class::Send), true);
        }
        self.unknown |= long("--builder") || (long("--allow") && !text.contains("network.host"));
    }

    /// `docker compose …` or `docker-compose …`, its own words from `from` on.
    fn compose(&mut self, w: &[&str], from: usize) {
        let (got, rest, known) = options(&w[from..], COMPOSE_FLAGS, COMPOSE_VALUED, false);
        self.unknown |= !known;
        self.elsewhere |= got.iter().any(|(n, _)| ELSEWHERE.contains(&n.as_str()));
        let Some((sub, args)) = rest.split_first() else {
            return;
        };
        let head: Vec<String> = w[..w.len() - rest.len()]
            .iter()
            .map(|x| (*x).to_owned())
            .collect();
        match *sub {
            "up" | "create" | "build" | "scale" | "watch" | "run" => {
                match *sub {
                    "up" if has(args, 'V', "--renew-anon-volumes") => {
                        self.class = Some(Class::Delete);
                    }
                    "build" => self.build(args),
                    "run" => {
                        self.container(args, false);
                    }
                    _ => {}
                }
                self.project = Some(head);
            }
            "exec" | "attach" => {
                let rest = self.container(args, false);
                self.service = rest.first().map(|s| (head, (*s).to_owned()));
            }
            "cp" => self.service = copied(args).first().map(|s| (head, (*s).to_owned())),
            "down" | "rm" if has(args, 'v', "--volumes") => self.class = Some(Class::Delete),
            "push" | "publish" => (self.class, self.unknown) = (Some(Class::Send), true),
            s if COMPOSE_PLAIN.contains(&s) || s == "volumes" => {}
            _ => self.unknown = true,
        }
    }

    /// What `docker compose config` resolved: each service, volume, secret and config of it.
    fn resolved(v: &Value) -> Self {
        let mut a = Self::default();
        let map = |v: &Value| v.as_object().cloned().unwrap_or_default();
        let text = |v: &Value| v.as_str().unwrap_or("").to_owned();
        let list =
            |v: &Value| -> Vec<String> { v.as_array().into_iter().flatten().map(&text).collect() };
        for (k, v) in map(v) {
            match k.as_str() {
                "name" | "networks" | "models" => {}
                "services" => {}
                "volumes" => {
                    for (_, vol) in map(&v) {
                        a.unknown |= !["", "local"].contains(&text(&vol["driver"]).as_str());
                        for (k, v) in map(&vol["driver_opts"]) {
                            a.driver_opt((&k, &text(&v)));
                        }
                    }
                }
                // The daemon mounts the file: it reads what the person cannot.
                "configs" | "secrets" => a.mounts.extend(
                    map(&v)
                        .values()
                        .filter_map(|s| s["file"].as_str())
                        .map(|f| (f.to_owned(), false)),
                ),
                k => a.unknown |= !k.starts_with("x-"),
            }
        }
        for (k, v) in map(&v["services"]).values().flat_map(map) {
            match k.as_str() {
                _ if v.is_null() => {}
                "privileged" | "use_api_socket" => a.opens |= v == true,
                // It starts a program of the machine's, with the socket open.
                "provider" => a.opens = true,
                "devices" | "device_cgroup_rules" => {
                    a.opens |= v.as_array().is_none_or(|l| !l.is_empty());
                }
                "cap_add" => a.opens |= list(&v).iter().any(|c| !plain_cap(c)),
                "logging" => a.opens |= to_socket(&v.to_string()),
                "security_opt" => a.opens |= list(&v).iter().any(|o| !hardens(o)),
                "pid" | "ipc" | "uts" | "userns_mode" | "cgroup" => a.namespace(&text(&v)),
                "volumes" => {
                    for m in v.as_array().into_iter().flatten() {
                        match m["type"].as_str() {
                            Some("bind") => {
                                a.mounts.push((text(&m["source"]), m["read_only"] == true));
                            }
                            Some("volume" | "tmpfs" | "image") => {}
                            _ => a.unknown = true,
                        }
                    }
                }
                "volumes_from" => a.containers.extend(
                    list(&v)
                        .iter()
                        .filter_map(|c| c.strip_prefix("container:"))
                        .filter_map(|c| c.split(':').next())
                        .map(str::to_owned),
                ),
                "build" => {
                    a.opens |= v["privileged"] == true
                        || list(&v["entitlements"]).iter().any(|e| e != "network.host");
                    a.unknown |= list(&v["cache_to"]).iter().any(|c| c.contains("registry"));
                }
                "post_start" | "pre_stop" => {
                    a.opens |= v
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|h| h["privileged"] == true);
                }
                k => {
                    a.unknown |= !(SERVICE_KEYS.contains(&k) || k.starts_with("x-"));
                }
            }
        }
        a
    }

    /// What `docker inspect` says of the containers it goes into: one that opens the machine is
    /// a door to it, whoever made it.
    fn inspected(v: &Value) -> Self {
        let mut a = Self::default();
        for c in v.as_array().into_iter().flatten() {
            let h = &c["HostConfig"];
            let list = |k: &str| h[k].as_array().cloned().unwrap_or_default();
            let not = |k: &str, fine: fn(&str) -> bool| {
                list(k).iter().any(|x| !fine(x.as_str().unwrap_or("")))
            };
            a.opens |= h["Privileged"] == true
                || !list("Devices").is_empty()
                || !list("DeviceCgroupRules").is_empty()
                || not("CapAdd", plain_cap)
                || not("SecurityOpt", hardens)
                || ["PidMode", "IpcMode", "UTSMode", "UsernsMode"]
                    .iter()
                    .any(|k| h[*k] == "host");
            for m in c["Mounts"].as_array().into_iter().flatten() {
                if m["Type"] == "bind" {
                    let source = m["Source"].as_str().unwrap_or("/").to_owned();
                    a.mounts.push((source, m["RW"] == false));
                }
            }
        }
        a
    }
}

/// Bash would change Docker's words before Docker reads them: a glob or a brace it expands, or a
/// redirection anywhere but at the end. Such a line is no line of Docker's own (`walls::line`).
/// `w`: the words of its one command.
pub(crate) fn reshaped(command: &str, w: &[String]) -> bool {
    let outside = unquoted(command);
    if outside.contains(['*', '?', '['])
        || (outside.contains('{') && (outside.contains(',') || outside.contains("..")))
    {
        return true;
    }
    let past_fd = |x: &str| {
        x.trim_start_matches(|c: char| c.is_ascii_digit())
            .to_owned()
    };
    let redirects = |x: &String| past_fd(x).starts_with(['<', '>']);
    let from = w.iter().position(redirects).unwrap_or(w.len());
    let (mut target_next, mut told) = (false, 0);
    for x in &w[from..] {
        if target_next {
            target_next = false;
            continue;
        }
        if !redirects(x) {
            return true;
        }
        told += x.matches(['<', '>']).count();
        target_next = past_fd(x)
            .trim_start_matches(['<', '>', '&', '|'])
            .is_empty();
    }
    // One among the words that `split` left glued to them (`-e>x`).
    told != outside.matches(['<', '>']).count()
}

/// What a line of Docker's client runs after: this machine's daemon whatever a project's `.env`
/// says, and a settings folder of its own for the builds, since `~/.docker` is a wall.
pub(crate) fn exports(home: &Path) -> String {
    let socket = WALLS
        .iter()
        .filter(|w| w.opens.contains(&"docker"))
        .flat_map(|w| path_of(w, home))
        .find(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("/var/run/docker.sock"));
    format!(
        "export DOCKER_HOST=unix://{} BUILDX_CONFIG=\"$(mktemp -d)\"\ntrap 'rm -rf \"$BUILDX_CONFIG\"' EXIT\n",
        socket.display()
    )
}

/// `word` quoted for the shell, with a leading `~` as bash reads it.
fn quoted(word: &str, home: &Path) -> String {
    let word = match word.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", home.display())
        }
        _ => word.to_owned(),
    };
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// Mounting `source` (from `cwd`) in a container hands it the machine: a system folder, the whole
/// home, a wall, Clio's own folders or programs, a start-up file, or a folder above any of them.
fn opens_machine(h: &Host, rules: &HostRules, cwd: &Path, (source, ro): &(String, bool)) -> bool {
    let home = real(&h.cfg.home).unwrap_or_else(|| h.cfg.home.clone());
    let source = squash(source);
    // `~user`, `~+`: the shell's to say. A link that leads nowhere: the daemon's.
    if source.starts_with('~') && source != "~" && !source.starts_with("~/") {
        return true;
    }
    let Some(p) = real(&rules.resolve(cwd, &source)) else {
        return true;
    };
    if *ro && SHOWN.iter().any(|s| p.starts_with(s)) {
        return false;
    }
    let below_home = p.starts_with(&home) && p != home;
    let own = WALLS
        .iter()
        .flat_map(|w| path_of(w, &home))
        .chain(programs(&home))
        .chain(h.cfg.control.iter().cloned())
        .chain([home.clone()]);
    (!below_home && SYSTEM.iter().any(|s| p.starts_with(s)))
        || h.cfg.control.iter().any(|c| p.starts_with(c))
        || rules.classify_write(&p) == Some(Class::Control)
        || SYSTEM
            .iter()
            .map(PathBuf::from)
            .chain(own)
            .any(|q| q.starts_with(&p) || real(&q).is_some_and(|q| q.starts_with(&p)))
}

/// `source` is out of the home and not this user's (`/opt`, a site's data): the container would
/// reach there what the person cannot, so only their yes mounts it.
fn anothers(h: &Host, rules: &HostRules, cwd: &Path, (source, ro): &(String, bool)) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some(p) = real(&rules.resolve(cwd, &squash(source))) else {
        return true;
    };
    let home = real(&h.cfg.home).unwrap_or_else(|| h.cfg.home.clone());
    let shown = *ro && SHOWN.iter().any(|s| p.starts_with(s));
    // One that is not there yet is made where it is asked for, by the daemon.
    let there = p.ancestors().find_map(|a| a.metadata().ok());
    !shown && !p.starts_with(home) && there.is_none_or(|m| m.uid() != crate::walls::uid())
}

impl ToolHost {
    /// What `command` asks of this machine's Docker, looked at right before it runs. `None`: it
    /// asks nothing of it (no Docker in it, or not a line the socket opens for).
    ///
    /// shortcut: a project's files, or a link in a folder it mounts, can still change between
    /// this look and Docker's own; run what was resolved, not the files, if that ever matters
    /// more than the other ways a container has (docs/threat-model.md).
    pub(crate) fn docker_look(&self, h: &Host, command: &str) -> Option<Look> {
        let rules = h.rules();
        let opens = |cwd: &Path, a: &Asks| {
            a.opens || a.mounts.iter().any(|m| opens_machine(h, &rules, cwd, m))
        };
        let mut asked: Vec<(PathBuf, Asks)> = rules
            .walk(&without_data(command))
            .into_iter()
            .filter(|(_, w)| PROGRAMS.contains(&w[0].as_str()))
            .map(|(cwd, w)| (cwd, read(&w.iter().map(String::as_str).collect::<Vec<_>>())))
            .collect();
        if asked.iter().any(|(cwd, a)| opens(cwd, a)) {
            return Some(Look::Refused);
        }
        let (cwd, mut a) = asked.pop()?;
        let alone = !(self.review || self.unattended || self.child.is_some())
            && crate::walls::line_trusting(command, &h.cfg.home, true, &self.system_path)
                .is_some_and(|l| l.keys.contains(&"docker"));
        if !alone {
            return None;
        }
        // The `cd`s before it, as written: the same shell, the same variables for the project.
        let lead: String = command
            .split_inclusive("&&")
            .take_while(|s| s.trim_start().starts_with("cd "))
            .collect();
        let outside = unquoted(command);
        let tildes = outside.matches('~').count() == command.matches('~').count();
        let mut head = |words: &[String]| {
            let odd = |x: &String| x.starts_with('~') && (!tildes || !x.starts_with("~/"));
            a.unknown |= words.iter().any(odd);
            let words: Vec<String> = words.iter().map(|x| quoted(x, &h.cfg.home)).collect();
            words.join(" ")
        };
        let project = a.project.take().map(|w| head(&w));
        let service = a
            .service
            .take()
            .map(|(w, s)| (head(&w), quoted(&s, &h.cfg.home)));
        let mut looks: Vec<Asks> = Vec::new();
        if let Some(head) = project {
            // Every profile's: naming a service starts it whatever its profile.
            let ask = format!("{lead}{head} --profile '*' config --format json");
            match self.ask_docker(h, &ask) {
                Some((true, out)) if !outside.contains('<') => match serde_json::from_str(&out) {
                    Ok(v) => looks.push(Asks::resolved(&v)),
                    Err(_) => a.unknown = true,
                },
                Some(_) => return Some(Look::Unread),
                None => a.unknown = true,
            }
        }
        let foreign = looks
            .iter()
            .chain([&a])
            .flat_map(|l| &l.mounts)
            .any(|m| anothers(h, &rules, &cwd, m));
        a.unknown |= foreign;
        a.containers.extend(
            looks
                .iter_mut()
                .flat_map(|l| std::mem::take(&mut l.containers)),
        );
        let names: Vec<String> = a
            .containers
            .iter()
            .map(|c| quoted(c, &h.cfg.home))
            .collect();
        let inside = [
            (!names.is_empty())
                .then(|| format!("docker inspect --type container {} || true", names.join(" "))),
            service.map(|(head, s)| {
                format!("{lead}ids=$({head} ps -aq {s}) || exit 1; [ -z \"$ids\" ] || docker inspect --type container $ids")
            }),
        ];
        for ask in inside.into_iter().flatten() {
            match self.ask_docker(h, &ask) {
                // No such container, or none yet: the line itself will say so.
                Some((true, out)) if out.trim().is_empty() => {}
                Some((true, out)) => match serde_json::from_str(&out) {
                    Ok(v) => looks.push(Asks::inspected(&v)),
                    Err(_) => a.unknown = true,
                },
                Some(_) => return Some(Look::Unread),
                None => a.unknown = true,
            }
        }
        if looks.iter().any(|l| opens(&cwd, l)) {
            return Some(Look::Refused);
        }
        Some(if a.unknown || looks.iter().any(|l| l.unknown) {
            Look::Waits
        } else {
            Look::Runs
        })
    }

    /// `question` (one of Clio's own, which starts nothing) as a line of Docker's client would
    /// run: the same jail and variables, no network. Whether it ended well, and what it printed;
    /// `None` when it did not end in time or could not start.
    fn ask_docker(&self, h: &Host, question: &str) -> Option<(bool, String)> {
        let walls = self.job_walls(h, "docker ps", false);
        let job = HostJob {
            command: format!("{}{question}", walls.prefix),
            cwd: h.cfg.home.clone(),
            home: h.cfg.home.clone(),
            network: false,
            timeout: Some(Duration::from_secs(ASK_SECS)),
            max_output: 4 << 20,
            masks: [h.cfg.control.clone(), walls.hidden].concat(),
            read_only: false,
            sockets: false,
            shows: [self.windows(), walls.read_only].concat(),
            login: walls.login,
            env: walls.env,
            binds: walls.binds,
            holds: walls.holds,
            views: walls.views,
        };
        let out = h.jail.as_ref()?.run(&job).ok()?;
        (!out.timed_out && !out.truncated).then(|| (out.success(), out.stdout))
    }
}
