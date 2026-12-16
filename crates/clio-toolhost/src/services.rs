//! Services (stage 3, S-69): programs that run by themselves on a schedule, with no model in the
//! loop. What the tool host does with them, and nothing more:
//!
//! - `service_write`: the model's only way to propose a service or a new version of one. The draft
//!   goes the way of a skill's (`skills.rs`: the same checks of files and sizes, the judge reads
//!   every byte, the same caps and drafts folder), its main file is the manifest `service.json`
//!   composed here, and its id starts with `s`. Registering is never the tool host's: the person's
//!   `clio` reviews it and then it ALWAYS waits for the person's approval.
//! - `service_status`: the list, or one service, read from the services folder. What a run
//!   printed can carry text from the network: the answer is outside text, judged and marking.
//!
//! The manifest's shape, its checks and the schedule are here so the person's `clio` (which
//! registers and runs services) and the tool host read them the same way.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

use clio_vault::count_masks;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::host::{now_ms, private_dir};
use crate::judge::{ToJudge, one_line};
use crate::skills::{self, Draft, SkillFile};
use crate::{DecisionOut, Request, Response, TextVerdict, ToolHost};

/// A service's main file: what it is, when it runs and what it may reach, as approved.
pub const MANIFEST: &str = "service.json";
pub const MIN_EVERY_MS: i64 = 5 * 60_000;
const MAX_EVERY_MS: i64 = 366 * 86_400_000;
pub const DEFAULT_LIMITS: Limits = Limits {
    cpu_percent: 50,
    memory_mb: 512,
    seconds: 300,
};
pub const MAX_LIMITS: Limits = Limits {
    cpu_percent: 100,
    memory_mb: 2048,
    seconds: 3600,
};
const MAX_COMMAND: usize = 2000;
const MAX_HOSTS: usize = 10;
const MAX_SECRETS: usize = 8;
const MAX_WRITES: usize = 10;
/// A write path's tree is walked this deep and this far, at most; past it, it is refused.
pub(crate) const TREE_DEPTH: usize = 4;
pub(crate) const TREE_ENTRIES: usize = 2000;
/// How far `dot_names` looks through a folder an agent service reads or writes: a whole notes
/// vault, not only what a service may write (`TREE_DEPTH`, `TREE_ENTRIES`).
const DOT_DEPTH: usize = 32;
const DOT_ENTRIES: usize = 100_000;
/// At most this many dot-named entries, each one a mask over the service's commands.
const MAX_DOTS: usize = 256;
/// Names in a write path's tree that load code or settings by themselves, besides
/// `PROTECTED_PATHS` and the home's own (`PROTECTED_HOME`): a direnv file, Node's packages
/// (their `.bin`), a virtualenv.
const TREE_LOADS: [&str; 3] = [".envrc", "node_modules", "pyvenv.cfg"];
const MAX_REASON: usize = 300;
/// An agent service's instruction, the least gap between its runs, how many `web` entries it
/// may name, and its limits (a run past any of them is stopped).
pub const MAX_INSTRUCTION: usize = 8192;
pub const AGENT_MIN_EVERY_MS: i64 = 15 * 60_000;
pub const MAX_WEB: usize = 20;
pub const AGENT_DEFAULT_LIMITS: AgentLimits = AgentLimits {
    steps: 100,
    seconds: 1800,
    cost_micro_usd: 1_000_000,
    web_calls: 30,
};
pub const AGENT_MAX_LIMITS: AgentLimits = AgentLimits {
    steps: 300,
    seconds: 3600,
    cost_micro_usd: 5_000_000,
    web_calls: 200,
};
/// Runs kept per service, and the bytes kept of each one's output (its tail).
pub const KEPT_RUNS: usize = 50;
pub const TAIL_BYTES: usize = 4000;
/// Exit code of a run that needs the person's attention: not a failure.
pub const ATTENTION: i32 = 10;
/// Failed runs in a row that pause a service.
pub const FAILS_TO_PAUSE: u32 = 3;
/// Under the home, never a service's to write: what logs in, starts or holds keys, and Clio's own.
pub const PROTECTED_HOME: [&str; 21] = [
    ".ssh",
    ".gnupg",
    ".bashrc",
    ".bash_profile",
    ".bash_login",
    ".bash_logout",
    ".profile",
    ".zshrc",
    ".zprofile",
    ".zshenv",
    ".zlogin",
    ".zlogout",
    ".pam_environment",
    ".config/fish",
    ".config/systemd",
    ".config/autostart",
    ".config/environment.d",
    ".config/clio",
    ".local/share/clio",
    ".local/bin",
    ".cargo/bin",
];
/// Outside the home, what a jail hides too (a service's run, an MCP server, npm for one): the
/// person's other data, sites and mounts. `/etc`, `/usr`, `/lib*`, `/bin` and `/sbin` stay for the
/// runtime, TLS and DNS. A read may name a path under one of them (never the root itself). One
/// table for every system, as `walls`: a root that is not there hides nothing (macOS keeps the
/// homes in `/Users` and the disks in `/Volumes`).
pub const HIDDEN_ROOTS: [&str; 9] = [
    "/home", "/root", "/var", "/srv", "/opt", "/mnt", "/media", "/Users", "/Volumes",
];
/// Variables a service's secret may not take: what the launcher, the shell or the proxy set.
const RESERVED_ENV: [&str; 13] = [
    "PATH", "HOME", "USER", "LOGNAME", "LANG", "SHELL", "PWD", "OLDPWD", "TMPDIR", "IFS", "ENV",
    "BASH_ENV", "NO_PROXY",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub cpu_percent: u32,
    pub memory_mb: u64,
    pub seconds: u64,
}

/// What an agent service's run may spend: model steps, seconds, micro-dollars and web calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentLimits {
    pub steps: u32,
    pub seconds: u64,
    pub cost_micro_usd: u64,
    pub web_calls: u32,
}

/// What makes a service an agent's: its run is this instruction, done by a subagent of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPart {
    pub instruction: String,
    /// The MCP tools it may call: `server.tool` or `server.*`.
    pub web: Vec<String>,
    pub limits: AgentLimits,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    /// A whole number of minutes, hours or days: `15m`, `1h`, `1d`.
    pub every: String,
    /// `HH:MM`, local time; only with `every: "1d"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretUse {
    /// The vault's name of it.
    pub name: String,
    /// The variable the run gets it in.
    pub env: String,
    /// One of the service's hosts: the vault releases it only when it is bound to `service:host`.
    pub host: String,
}

/// `service.json`, as approved: written by `compose`, read back only if it is exactly that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub description: String,
    pub schedule: Schedule,
    /// Run with `bash -c` from the service's files folder (read-only).
    pub command: String,
    pub verify: String,
    /// The only hosts it may reach (`host` is port 443, or `host:port`), through a proxy.
    pub network: Vec<String>,
    pub secrets: Vec<SecretUse>,
    /// Absolute paths under the home it may write, besides its state folder.
    pub writes: Vec<String>,
    /// Absolute paths under the home it may read (shown read-only): nothing else of the home is
    /// visible to it. Left out of the text when empty, so a manifest approved before it reads
    /// back the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<String>,
    pub limits: Limits,
    /// Set for an agent service (then `command` and `verify` are empty); left out of the text
    /// otherwise, so a command service's manifest reads back and composes the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentPart>,
}

/// One run, as the person's `clio` records it (`<services>/runs/<name>.json`, the last 50).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub start_ms: i64,
    pub ms: u64,
    pub version: u32,
    /// `ok`, `attention`, `failed`, `waiting` (the vault or a secret; not a failure), `paused`.
    pub outcome: String,
    #[serde(default)]
    pub exit: Option<i32>,
    /// Why, in a few words, when it did not just run.
    #[serde(default)]
    pub why: String,
    /// The end of what it printed, scrubbed and capped.
    #[serde(default)]
    pub tail: String,
    /// `timer` or `person`.
    #[serde(default)]
    pub by: String,
    /// The limits it ran under: `cgroup` (a transient user scope held them for the whole run)
    /// or `per-process` (no scope could be made: each process had them).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub limits: String,
    /// An agent service's run: its report (capped, scrubbed and judged).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub report: String,
    /// The files it wrote or changed, as its journal names them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// What its scope refused: `<tool> <what>: <why>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<String>,
    /// Its run folder's id (`clio actions --run <id>`, `clio undo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
}

pub fn is_agent(m: &Manifest) -> bool {
    m.agent.is_some()
}

/// `web` entry: `server.tool` or `server.*`, the server a skill-style name.
pub fn web_entry_ok(e: &str) -> bool {
    let Some((server, tool)) = e.split_once('.') else {
        return false;
    };
    skills::valid_name(server)
        && (tool == "*"
            || (!tool.is_empty()
                && tool.len() <= 64
                && tool
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')))
}

/// A service draft's id starts with `s` (a skill's is hex digits only). The id decides how the
/// person's `clio` reads the draft, and the draft must then pass that kind's own checks
/// (`check_stored`): a service's id with a skill's text, or the other way, is dropped.
pub fn is_service_draft(id: &str) -> bool {
    id.starts_with('s')
}

/// `every` in milliseconds: a whole number of `m`, `h` or `d`, at least 5 minutes.
pub fn every_ms(every: &str) -> Option<i64> {
    let (n, unit) = every.split_at(every.len().checked_sub(1)?);
    if n.is_empty() || n.len() > 6 || !n.bytes().all(|b| b.is_ascii_digit()) || n.starts_with('0') {
        return None;
    }
    let ms = n.parse::<i64>().ok()?
        * match unit {
            "m" => 60_000,
            "h" => 3_600_000,
            "d" => 86_400_000,
            _ => return None,
        };
    (MIN_EVERY_MS..=MAX_EVERY_MS).contains(&ms).then_some(ms)
}

/// `HH:MM` in minutes after midnight.
pub fn at_minutes(at: &str) -> Option<i64> {
    let (h, m) = at.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m) = (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
}

/// Is a run due at `now`? `last`: when the last real run started; `since`: when the current
/// version was registered; `offset`: the local time's seconds from UTC. Without `at`: due once
/// `every` has passed since the last run (at once if it never ran), with half a minute of slack
/// for the timer's own drift. With `at` (daily): due when the latest local `HH:MM` came after
/// both. A gap of any length gives one run, never one per slot missed.
// shortcut: the offset is today's; across a change of summer time a daily run may come an hour
// early or late once.
pub fn due(s: &Schedule, last: Option<i64>, since: i64, now: i64, offset: i64) -> bool {
    let Some(every) = every_ms(&s.every) else {
        return false;
    };
    match s.at.as_deref().and_then(at_minutes) {
        None => last.is_none_or(|l| now - l >= every - 30_000),
        Some(at) => {
            let day = 86_400_000;
            let local = now + offset * 1000;
            let mut slot = local.div_euclid(day) * day + at * 60_000 - offset * 1000;
            if slot > now {
                slot -= day;
            }
            last.unwrap_or(since).max(since) < slot
        }
    }
}

/// When it is due next (for the list): `None` when it is due now.
pub fn next_ms(s: &Schedule, last: Option<i64>, since: i64, now: i64, offset: i64) -> Option<i64> {
    if due(s, last, since, now, offset) {
        return None;
    }
    let every = every_ms(&s.every)?;
    Some(match s.at.as_deref().and_then(at_minutes) {
        None => last.unwrap_or(now) + every,
        Some(at) => {
            let day = 86_400_000;
            let local = now + offset * 1000;
            let slot = local.div_euclid(day) * day + at * 60_000 - offset * 1000;
            if slot > now { slot } else { slot + day }
        }
    })
}

/// A host as the proxy allows it: `host:port` (443 when none is given), lowercase, a name of at
/// least two labels whose last is not a number (no address literal), and not a name kept for the
/// machine or its own network (`.localhost`, `.local`, `.internal`, `.arpa`).
pub fn host_port(h: &str) -> Option<String> {
    let (host, port) = match h.rsplit_once(':') {
        Some((host, p)) => (host, p.parse::<u16>().ok().filter(|p| *p > 0)?),
        None => (h, 443),
    };
    let labels: Vec<&str> = host.split('.').collect();
    let ok = host.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        && labels
            .last()
            .is_some_and(|l| l.bytes().any(|b| b.is_ascii_lowercase()))
        // A URL parser reads a last label of `0x` and hex digits as a number: an IPv4 address.
        && !labels.last().is_some_and(|l| {
            l.strip_prefix("0x")
                .is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
        })
        && !matches!(
            labels.last(),
            Some(&("localhost" | "local" | "internal" | "arpa"))
        );
    ok.then(|| format!("{host}:{port}"))
}

/// The host part of a declared host (`api.x.com:8443` → `api.x.com`).
pub fn host_of(h: &str) -> &str {
    h.rsplit_once(':').map_or(h, |(host, _)| host)
}

pub(crate) fn valid_env(e: &str) -> bool {
    !e.is_empty()
        && e.len() <= 64
        && e.as_bytes()[0].is_ascii_uppercase()
        && e.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && !RESERVED_ENV.contains(&e)
        && !e.starts_with("LD_")
        && !e.starts_with("CLIO_")
        && !e.starts_with("XDG_")
        && !e.ends_with("_PROXY")
}

/// Why a declared path (read or write) is refused, if it is: it must be absolute, plain (no `.`,
/// `..` or doubled `/`), under `home` and not the home itself (a read: or under one of
/// `HIDDEN_ROOTS`, not the root itself, nor the home's folder or one above it), neither inside nor
/// above Clio's folders (`control`) or one of `home`'s `also`, and exist as named (no link in it).
fn path_refused(
    p: &str,
    home: &Path,
    control: &[PathBuf],
    also: &[&str],
    read: bool,
) -> Option<String> {
    let path = Path::new(p);
    let plain = path.is_absolute()
        && p.len() <= 200
        && !p.ends_with('/')
        && !p.contains("//")
        && !p.split('/').any(|c| c == "." || c == "..")
        && !p.chars().any(skills::hidden)
        && path
            .components()
            .skip(1)
            .all(|c| matches!(c, Component::Normal(_)));
    if !plain {
        return Some(format!("{}: an absolute, plain path", one_line(p)));
    }
    // A root by its name or as the kernel names it (on macOS `/var` is `/private/var`).
    let under_root = |r: &&str| {
        [
            PathBuf::from(r),
            std::fs::canonicalize(r).unwrap_or_else(|_| r.into()),
        ]
        .iter()
        .any(|r| path.starts_with(r) && path != r)
    };
    let inside = (path.starts_with(home) && path != home)
        || (read && HIDDEN_ROOTS.iter().any(under_root) && !home.starts_with(path));
    if !inside {
        return Some(format!(
            "{}: only under the home folder{}",
            one_line(p),
            if read {
                " (or under /var, /srv, /opt, /mnt, /media, /root, /home, /Users or /Volumes, never one of them itself)"
            } else {
                ""
            }
        ));
    }
    let protected = control
        .iter()
        .cloned()
        .chain(also.iter().map(|r| home.join(r)));
    for x in protected {
        if path.starts_with(&x) || x.starts_with(path) {
            return Some(format!(
                "{}: it is, or holds, {} (never a service's)",
                one_line(p),
                x.display()
            ));
        }
    }
    match path.canonicalize() {
        Ok(c) if c == path => None,
        Ok(_) => Some(format!("{}: a link is never a service's path", one_line(p))),
        Err(_) => Some(format!(
            "{}: it does not exist; it must exist before the service is written",
            one_line(p)
        )),
    }
}

/// Why a declared read path is refused, if it is (`path_refused`, keys: `~/.ssh`, `~/.gnupg`):
/// under the home or one of `HIDDEN_ROOTS`.
pub fn read_refused(p: &str, home: &Path, control: &[PathBuf]) -> Option<String> {
    path_refused(p, home, control, &[".ssh", ".gnupg"], true)
}

/// Why a declared write path is refused, if it is: `path_refused` with the home's
/// `PROTECTED_HOME`; no name in it under the home that starts with a dot (settings, keys,
/// what a program loads by itself), nor one of `PROTECTED_PATHS`; and its tree (`TREE_DEPTH`
/// levels, `TREE_ENTRIES` entries at most, past that refused) holds no repository and nothing
/// that loads code by itself. Checked at draft time, at approval and before each run.
pub fn write_refused(p: &str, home: &Path, control: &[PathBuf]) -> Option<String> {
    write_path_refused(p, home, control).or_else(|| {
        tree_refused(Path::new(p), 0)
            .map(|why| format!("{}: {why}; declare a narrower folder", one_line(p)))
    })
}

/// `write_refused` but the walk of its tree: the rules on the path itself.
fn write_path_refused(p: &str, home: &Path, control: &[PathBuf]) -> Option<String> {
    if let Some(why) = path_refused(p, home, control, &PROTECTED_HOME, false) {
        return Some(why);
    }
    let path = Path::new(p);
    let under = path.strip_prefix(home).unwrap_or(path);
    if under
        .components()
        .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
    {
        return Some(format!(
            "{}: a name that starts with a dot under the home holds settings or code that load by themselves",
            one_line(p)
        ));
    }
    if path
        .components()
        .any(|c| crate::PROTECTED_PATHS.contains(&c.as_os_str().to_string_lossy().as_ref()))
    {
        return Some(format!(
            "{}: a folder that loads code or settings by itself",
            one_line(p)
        ));
    }
    None
}

/// Under bypass an agent service's `writes` reach none of the person's files (S-78): at its first
/// box (`trial` `None`) none of them is there yet (Clio makes each new and empty); at its keep box
/// (`trial`: the files its trial wrote, as its `run.json` lists them, and the folders its first
/// yes made, `TRIAL_MADE`) each is gone, or is one that yes made and holds only those files, in
/// folders, within `TREE_ENTRIES`. A link is never one.
pub fn bypass_writes_ok(writes: &[String], trial: Option<(&[String], &[String])>) -> bool {
    let mut left = TREE_ENTRIES;
    writes
        .iter()
        .all(|w| match (fs::symlink_metadata(w), trial) {
            (Err(e), _) => e.kind() == std::io::ErrorKind::NotFound,
            (Ok(_), None) => false,
            (Ok(md), Some((files, made))) => {
                made.contains(w) && md.is_dir() && holds_only(Path::new(w), files, &mut left)
            }
        })
}

/// The list of folders an agent service's first yes made, kept in its trial folder beside
/// `run.json` (S-78): only these are kept under bypass.
pub const TRIAL_MADE: &str = "made.json";

/// The folders trial folder `dir`'s first yes made (`TRIAL_MADE`); none when it has no list.
pub fn trial_made(dir: &Path) -> Vec<String> {
    fs::read_to_string(dir.join(TRIAL_MADE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn holds_only(dir: &Path, files: &[String], left: &mut usize) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.into_iter().all(|e| {
        let Some((e, t)) = e.ok().and_then(|e| Some((e.path(), e.file_type().ok()?))) else {
            return false;
        };
        if *left == 0 {
            return false;
        }
        *left -= 1;
        if t.is_dir() {
            holds_only(&e, files, left)
        } else {
            files.iter().any(|f| Path::new(f) == e)
        }
    })
}

/// The files the trial whose run is `run` wrote (`<services>/trials/<id>/run.json`, as the brain's
/// `agent_service` keeps it) and the folders its first yes made (`trial_made`); `None`: no trial
/// on record ran it.
pub fn trial_files(services: &Path, run: &str) -> Option<(Vec<String>, Vec<String>)> {
    fs::read_dir(services.join("trials"))
        .ok()?
        .flatten()
        .find_map(|e| {
            let r: Run =
                serde_json::from_str(&fs::read_to_string(e.path().join("run.json")).ok()?).ok()?;
            (r.run.as_deref() == Some(run)).then(|| (r.files, trial_made(&e.path())))
        })
}

/// `write_refused` for an agent service: it may also name a folder that does not exist yet, if
/// its own name is a plain one and the one it goes in passes `write_refused`'s rules on the path
/// (not the walk of its tree: only the new, empty folder is written, and is walked once there).
pub fn agent_write_refused(p: &str, home: &Path, control: &[PathBuf]) -> Option<String> {
    // A link, even a dangling one, counts as there: `write_refused` refuses it.
    if fs::symlink_metadata(p).is_ok() {
        return write_refused(p, home, control);
    }
    let (parent, name) = p.rsplit_once('/').unwrap_or(("", p));
    let plain = !name.is_empty()
        && p.len() <= 200
        && !name.starts_with('.')
        && !name.chars().any(skills::hidden)
        && !crate::PROTECTED_PATHS.contains(&name)
        && !TREE_LOADS.contains(&name);
    if !plain {
        return Some(format!("{}: a plain name for a new folder", one_line(p)));
    }
    write_path_refused(parent, home, control)
}

/// What in the tree under `top` makes it no service's to write: a repository or something that
/// loads code by itself, or more than can be checked, with `adds` new entries counted as there
/// already (what a write is about to make). Links are not followed.
pub(crate) fn tree_refused(top: &Path, adds: usize) -> Option<String> {
    let loads = |n: &str| {
        crate::PROTECTED_PATHS.contains(&n)
            || TREE_LOADS.contains(&n)
            || PROTECTED_HOME.iter().any(|h| !h.contains('/') && *h == n)
    };
    walk_tree(top, adds, (TREE_DEPTH, TREE_ENTRIES), |name, path| {
        if loads(name) {
            return Err(format!(
                "it holds {} (a repository, or something that loads code by itself)",
                path.display()
            ));
        }
        Ok(true)
    })
}

/// Every entry under `top` whose name starts with a dot, none looked into (each is hidden whole
/// from an agent service's commands, S-78), within `DOT_DEPTH` levels, `DOT_ENTRIES` entries and
/// `MAX_DOTS` such names: `Err` when the folder holds more than that, or cannot be read. Links
/// are not followed.
pub(crate) fn dot_names(top: &Path) -> Result<Vec<PathBuf>, String> {
    let mut dots = Vec::new();
    let refused = walk_tree(top, 0, (DOT_DEPTH, DOT_ENTRIES), |name, path| {
        let dot = name.starts_with('.');
        if dot {
            if dots.len() == MAX_DOTS {
                return Err(format!(
                    "it holds more than {MAX_DOTS} names that start with a dot"
                ));
            }
            dots.push(path.to_path_buf());
        }
        Ok(!dot)
    });
    refused.map_or(Ok(dots), Err)
}

/// Walks the tree under `top`, `max_depth` levels and `max_entries` entries at most (`seen`
/// counted already), links not followed: `visit` gets each entry's name and path and says
/// whether to go into it if it is a folder, or why the tree is refused.
fn walk_tree(
    top: &Path,
    mut seen: usize,
    (max_depth, max_entries): (usize, usize),
    mut visit: impl FnMut(&str, &Path) -> Result<bool, String>,
) -> Option<String> {
    let mut todo = vec![(top.to_path_buf(), 0)];
    while let Some((dir, depth)) = todo.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            return Some(format!("{} cannot be read", dir.display()));
        };
        for e in entries {
            let Ok(e) = e else {
                return Some(format!("{} cannot be read", dir.display()));
            };
            seen += 1;
            if depth == max_depth || seen > max_entries {
                return Some(format!(
                    "it holds more than can be checked ({max_entries} entries within {max_depth} levels)"
                ));
            }
            let name = e.file_name().to_string_lossy().into_owned();
            match visit(&name, &e.path()) {
                Err(why) => return Some(why),
                Ok(true) if e.file_type().is_ok_and(|t| t.is_dir()) => {
                    todo.push((e.path(), depth + 1));
                }
                Ok(_) => {}
            }
        }
    }
    None
}

/// The grants of a manifest (a service's or an MCP server's): its hosts by name, its secrets
/// each for one of them, at most `MAX_WRITES` declared paths, and its limits within `max`.
/// How the vault names of a remote MCP server's key and tokens start (`mcp-<server>-…`).
pub const MCP_OWN: &str = "mcp-";

pub(crate) fn check_grants(
    network: &[String],
    secrets: &[SecretUse],
    paths: usize,
    l: Limits,
    max: Limits,
) -> Result<(), String> {
    if network.len() > MAX_HOSTS {
        return Err(format!("network: at most {MAX_HOSTS} hosts"));
    }
    for h in network {
        let Some(hp) = host_port(h) else {
            return Err(format!(
                "network: {:?} is not a host name (lowercase, like api.example.com or api.example.com:8443)",
                one_line(h)
            ));
        };
        if (hp != *h && hp != format!("{h}:443")) || (hp.ends_with(":443") && h.contains(':')) {
            return Err(format!(
                "network: write {:?} as {:?}",
                one_line(h),
                hp.trim_end_matches(":443")
            ));
        }
    }
    let mut seen = std::collections::HashSet::new();
    if network.iter().any(|h| !seen.insert(h)) {
        return Err("network: a host is given twice".into());
    }
    if secrets.len() > MAX_SECRETS {
        return Err(format!("secrets: at most {MAX_SECRETS}"));
    }
    let (mut names, mut envs) = (
        std::collections::HashSet::new(),
        std::collections::HashSet::new(),
    );
    for s in secrets {
        if !clio_vault::valid_name(&s.name) || !names.insert(&s.name) {
            return Err(format!(
                "secrets: {:?} is not a vault name (lowercase letters, digits, '-', '_', '.'), or it is given twice",
                one_line(&s.name)
            ));
        }
        // An MCP server's key and tokens, bound to `mcp:<host>`: only Clio's bridge gets them.
        if s.name.starts_with(MCP_OWN) {
            return Err(format!(
                "secrets: {:?}: names starting with {MCP_OWN} are an MCP server's key and tokens, which the person gives only in Clio's own sign-in or box and only Clio's bridge gets",
                one_line(&s.name)
            ));
        }
        if !valid_env(&s.env) || !envs.insert(&s.env) {
            return Err(format!(
                "secrets: env {:?} must be UPPER_CASE, not one the shell or Clio sets (PATH, HOME, LD_*, *_PROXY, CLIO_*...), and given once",
                one_line(&s.env)
            ));
        }
        if !network.iter().any(|h| host_of(h) == s.host) {
            return Err(format!(
                "secrets: {:?} goes to {:?}, which is not one of the hosts in network",
                one_line(&s.name),
                one_line(&s.host)
            ));
        }
    }
    if paths > MAX_WRITES {
        return Err(format!("writes, reads: at most {MAX_WRITES} paths each"));
    }
    if !(1..=max.cpu_percent).contains(&l.cpu_percent)
        || !(16..=max.memory_mb).contains(&l.memory_mb)
        || !(10..=max.seconds).contains(&l.seconds)
    {
        return Err(format!(
            "limits: cpu_percent 1 to {}, memory_mb 16 to {}, seconds 10 to {}",
            max.cpu_percent, max.memory_mb, max.seconds
        ));
    }
    Ok(())
}

/// The manifest's own shape (everything but the writes against a home): `Ok(())` or why not.
pub fn check(m: &Manifest) -> Result<(), String> {
    if !skills::valid_name(&m.name) {
        return Err(
            "name: lowercase letters, digits and single hyphens, at most 64 (like disk-check)"
                .into(),
        );
    }
    let dl = m.description.chars().count();
    if !(skills::MIN_DESCRIPTION..=skills::MAX_DESCRIPTION).contains(&dl)
        || m.description.contains('\n')
    {
        return Err(format!(
            "description: one line of {} to {} characters that says what it does",
            skills::MIN_DESCRIPTION,
            skills::MAX_DESCRIPTION
        ));
    }
    if every_ms(&m.schedule.every).is_none() {
        return Err(
            "schedule.every: a whole number of minutes, hours or days (\"15m\", \"1h\", \"1d\"), at least 5 minutes"
                .into(),
        );
    }
    if let Some(at) = &m.schedule.at
        && (m.schedule.every != "1d" || at_minutes(at).is_none())
    {
        return Err("schedule.at: \"HH:MM\" local time, only with every \"1d\"".into());
    }
    if let Some(a) = &m.agent {
        check_agent(m, a)?;
    } else {
        check_command(m)?;
    }
    check_grants(
        &m.network,
        &m.secrets,
        m.writes.len().max(m.reads.len()),
        m.limits,
        MAX_LIMITS,
    )?;
    let model = m.agent.as_ref().and_then(|a| a.model.as_deref());
    let instruction = m.agent.as_ref().map(|a| a.instruction.as_str());
    if [&m.description, &m.command, &m.verify]
        .into_iter()
        .map(String::as_str)
        .chain(model)
        .chain(instruction)
        .any(|t| t.chars().any(skills::hidden))
    {
        return Err(
            "it has a control, invisible or tab character the person would not see as written"
                .into(),
        );
    }
    Ok(())
}

fn check_command(m: &Manifest) -> Result<(), String> {
    let c = m.command.trim();
    if c.is_empty() || m.command.len() > MAX_COMMAND || m.command.contains(['\n', '\0']) {
        return Err(format!(
            "command: one line of at most {MAX_COMMAND} bytes, run from the service's folder"
        ));
    }
    if m.verify.trim().is_empty() || m.verify.len() > skills::MAX_VERIFY {
        return Err(format!(
            "verify: a check that can be run, at most {} bytes (it is required)",
            skills::MAX_VERIFY
        ));
    }
    if skills::no_check(&m.verify) {
        return Err(
            "verify: that succeeds whatever the service does, so it is no check; give commands that fail when it does not do what it says (run it on a sample, without the network, and compare)"
                .into(),
        );
    }
    Ok(())
}

/// An agent service: the instruction is the service, so no command, check, network or secret;
/// it runs at most every 15 minutes, with its own limits and the tools named in `web`.
fn check_agent(m: &Manifest, a: &AgentPart) -> Result<(), String> {
    if !m.command.is_empty()
        || !m.verify.is_empty()
        || !m.network.is_empty()
        || !m.secrets.is_empty()
        || m.limits != DEFAULT_LIMITS
    {
        return Err(
            "kind agent: no command, verify, network, secrets or limits of a command: the instruction is the service"
                .into(),
        );
    }
    if every_ms(&m.schedule.every).is_some_and(|ms| ms < AGENT_MIN_EVERY_MS) {
        return Err("schedule.every: an agent runs at most every 15 minutes".into());
    }
    if a.instruction.trim().is_empty() || a.instruction.len() > MAX_INSTRUCTION {
        return Err(format!(
            "instruction: what the agent does, at most {MAX_INSTRUCTION} bytes (it is required)"
        ));
    }
    // One write folder inside another would let a write under the inner one escape the outer
    // one's tree cap, and the next run's check of the outer one would refuse it forever.
    let ws: Vec<&Path> = m.writes.iter().map(|w| Path::new(w.as_str())).collect();
    if ws.iter().enumerate().any(|(i, a)| {
        ws.iter()
            .enumerate()
            .any(|(j, b)| i != j && a.starts_with(b))
    }) {
        return Err("writes: no write folder inside another (or twice)".into());
    }
    let mut seen = std::collections::HashSet::new();
    if a.web.len() > MAX_WEB
        || a.web.iter().any(|e| !web_entry_ok(e))
        || a.web.iter().any(|e| !seen.insert(e))
    {
        return Err(format!(
            "web: at most {MAX_WEB} entries, each \"server.tool\" or \"server.*\" (lowercase server name), none twice"
        ));
    }
    let (l, max) = (a.limits, AGENT_MAX_LIMITS);
    if !(1..=max.steps).contains(&l.steps)
        || !(10..=max.seconds).contains(&l.seconds)
        || !(1..=max.cost_micro_usd).contains(&l.cost_micro_usd)
        || l.web_calls > max.web_calls
    {
        return Err(format!(
            "limits: steps 1 to {}, seconds 10 to {}, cost_micro_usd 1 to {}, web_calls 0 to {}",
            max.steps, max.seconds, max.cost_micro_usd, max.web_calls
        ));
    }
    if a.model
        .as_ref()
        .is_some_and(|x| x.trim().is_empty() || x.len() > 100)
    {
        return Err("model: a model name of at most 100 characters, or left out".into());
    }
    Ok(())
}

/// The manifest's text: what is shown, approved, hashed and run.
pub fn compose(m: &Manifest) -> String {
    format!("{}\n", serde_json::to_string_pretty(m).unwrap_or_default())
}

/// A stored service (manifest text and files), checked as a draft is: its manifest must be one
/// `compose` wrote, of this name, and its files plain and within the skills' limits.
pub fn check_stored(name: &str, manifest: &str, files: &[SkillFile]) -> Result<Manifest, String> {
    let m: Manifest =
        serde_json::from_str(manifest).map_err(|e| format!("{MANIFEST} does not read: {e}"))?;
    if m.name != name || compose(&m) != manifest {
        return Err(format!(
            "{MANIFEST} is not what Clio wrote for «{}»",
            one_line(name)
        ));
    }
    check(&m)?;
    if m.agent.is_some() && !files.is_empty() {
        return Err("kind agent: no files: the instruction is the service".into());
    }
    check_files(files)?;
    if manifest.len() + files.iter().map(|f| f.content.len()).sum::<usize>() > skills::MAX_TOTAL {
        return Err("too large".into());
    }
    Ok(m)
}

fn check_files(files: &[SkillFile]) -> Result<(), String> {
    if files.len() > skills::MAX_FILES {
        return Err(format!("files: at most {}", skills::MAX_FILES));
    }
    let mut seen = std::collections::HashSet::new();
    for f in files {
        skills::valid_path(&f.path)?;
        if f.path.eq_ignore_ascii_case(MANIFEST) {
            return Err(format!("{MANIFEST} is written from the other fields"));
        }
        if !seen.insert(f.path.as_str()) || f.content.len() > skills::MAX_FILE {
            return Err(format!(
                "file {:?}: given twice, or more than {} bytes",
                one_line(&f.path),
                skills::MAX_FILE
            ));
        }
        if f.content.chars().any(skills::hidden) {
            return Err(format!(
                "{}: it has a control, invisible or tab character the person would not see as written; use plain text and spaces",
                one_line(&f.path)
            ));
        }
    }
    Ok(())
}

/// `<services>/records/<name>.json` (the person's `clio` writes it), if registered.
pub fn record(root: &Path, name: &str) -> Option<Value> {
    if !skills::valid_name(name) {
        return None;
    }
    serde_json::from_str(
        &fs::read_to_string(root.join("records").join(format!("{name}.json"))).ok()?,
    )
    .ok()
}

/// The runs recorded of `name`, oldest first.
pub fn runs(root: &Path, name: &str) -> Vec<Run> {
    fs::read_to_string(root.join("runs").join(format!("{name}.json")))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The registered manifest of `rec` (its current version), as stored.
pub fn current_manifest(root: &Path, rec: &Value) -> Option<Manifest> {
    let name = rec["name"].as_str()?;
    let n = rec["current"].as_u64()?;
    let t = fs::read_to_string(
        root.join("versions")
            .join(name)
            .join(n.to_string())
            .join(MANIFEST),
    )
    .ok()?;
    serde_json::from_str(&t).ok()
}

/// What `limits` of a manifest is: the given ones over the defaults (`d`).
pub(crate) fn limits_of(v: Option<&Value>, d: Limits) -> Result<Limits, String> {
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(d);
    };
    let o = v.as_object().ok_or("limits: an object")?;
    if o.keys()
        .any(|k| !matches!(k.as_str(), "cpu_percent" | "memory_mb" | "seconds"))
    {
        return Err("limits: only cpu_percent, memory_mb and seconds".into());
    }
    let n = |k: &str, d: u64| match o.get(k) {
        None | Some(Value::Null) => Ok(d),
        Some(x) => x.as_u64().ok_or(format!("limits.{k}: a whole number")),
    };
    Ok(Limits {
        cpu_percent: u32::try_from(n("cpu_percent", u64::from(d.cpu_percent))?).unwrap_or(u32::MAX),
        memory_mb: n("memory_mb", d.memory_mb)?,
        seconds: n("seconds", d.seconds)?,
    })
}

pub(crate) fn strings(v: Option<&Value>, what: &str) -> Result<Vec<String>, String> {
    match v {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| {
                x.as_str()
                    .map(str::to_owned)
                    .ok_or(format!("{what}: a list of strings"))
            })
            .collect(),
        Some(_) => Err(format!("{what}: a list of strings")),
    }
}

/// `secrets` of a manifest: `{name, env, host}` each, nothing else.
pub(crate) fn secrets_of(v: Option<&Value>) -> Result<Vec<SecretUse>, String> {
    Ok(match v {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| {
                let g = |k: &str| x.get(k).and_then(Value::as_str).map(str::to_owned);
                match (g("name"), g("env"), g("host")) {
                    (Some(name), Some(env), Some(host))
                        if x.as_object().is_some_and(|o| o.len() == 3) =>
                    {
                        Ok(SecretUse { name, env, host })
                    }
                    _ => Err("secrets: each one is {name, env, host}".to_owned()),
                }
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("secrets: a list of {name, env, host}".into()),
    })
}

/// The manifest the model's arguments describe (not checked yet).
pub fn manifest_of(args: &Map<String, Value>) -> Result<Manifest, String> {
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let sched = args
        .get("schedule")
        .and_then(Value::as_object)
        .ok_or("schedule: {\"every\": \"15m\"}, or {\"every\": \"1d\", \"at\": \"03:00\"}")?;
    if sched.keys().any(|k| k != "every" && k != "at") {
        return Err("schedule: only every and at".into());
    }
    let agent = match args.get("kind") {
        None | Some(Value::Null) => None,
        Some(Value::String(k)) if k == "agent" => Some(agent_of(args)?),
        Some(_) => return Err("kind: \"agent\", or leave it out for a command service".into()),
    };
    let secrets = secrets_of(args.get("secrets"))?;
    let (limits, agent) = match agent {
        Some(a) => (DEFAULT_LIMITS, Some(a)),
        None => (limits_of(args.get("limits"), DEFAULT_LIMITS)?, None),
    };
    Ok(Manifest {
        name: s("name"),
        description: s("description").trim().to_owned(),
        schedule: Schedule {
            every: sched
                .get("every")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            at: sched.get("at").and_then(Value::as_str).map(str::to_owned),
        },
        command: s("command"),
        verify: s("verify").trim().to_owned(),
        network: strings(args.get("network"), "network")?,
        secrets,
        writes: strings(args.get("writes"), "writes")?,
        reads: strings(args.get("reads"), "reads")?,
        limits,
        agent,
    })
}

/// `kind: "agent"`: the instruction, the tools it may call (`web`), its limits over the agent
/// defaults and its model. What is a command's is refused, whatever else is given.
fn agent_of(args: &Map<String, Value>) -> Result<AgentPart, String> {
    let given = |k: &str| {
        args.get(k).is_some_and(|v| match v {
            Value::Null => false,
            Value::String(t) => !t.is_empty(),
            Value::Array(a) => !a.is_empty(),
            _ => true,
        })
    };
    if ["command", "verify", "network", "secrets", "files"]
        .iter()
        .any(|k| given(k))
    {
        return Err(
            "kind agent: no command, verify, network, secrets or files: the instruction is the service"
                .into(),
        );
    }
    let d = AGENT_DEFAULT_LIMITS;
    let limits = match args.get("limits").filter(|v| !v.is_null()) {
        None => d,
        Some(v) => {
            let o = v.as_object().ok_or("limits: an object")?;
            if o.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "steps" | "seconds" | "cost_micro_usd" | "web_calls"
                )
            }) {
                return Err("limits: only steps, seconds, cost_micro_usd and web_calls".into());
            }
            let n = |k: &str, d: u64| match o.get(k) {
                None | Some(Value::Null) => Ok(d),
                Some(x) => x.as_u64().ok_or(format!("limits.{k}: a whole number")),
            };
            let small =
                |k: &str, d: u32| n(k, u64::from(d)).map(|x| u32::try_from(x).unwrap_or(u32::MAX));
            AgentLimits {
                steps: small("steps", d.steps)?,
                seconds: n("seconds", d.seconds)?,
                cost_micro_usd: n("cost_micro_usd", d.cost_micro_usd)?,
                web_calls: small("web_calls", d.web_calls)?,
            }
        }
    };
    let model = match args.get("model") {
        None | Some(Value::Null) => None,
        Some(Value::String(m)) => Some(m.trim().to_owned()),
        Some(_) => return Err("model: a model name".into()),
    };
    Ok(AgentPart {
        instruction: args
            .get("instruction")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned(),
        web: strings(args.get("web"), "web")?,
        limits,
        model,
    })
}

impl ToolHost {
    /// Services live beside the skills folder (`<data>/services`), in a host-mode chat only.
    fn services_root(&self) -> Option<PathBuf> {
        self.host.as_ref()?;
        Some(self.skills.as_deref()?.parent()?.join("services"))
    }

    fn service_answer(&self, req: &Request, ok: bool, rule: &str, content: String) -> Response {
        Response {
            id: req.id.clone(),
            ok,
            content: content.clone(),
            data: Value::Null,
            decision: DecisionOut {
                outcome: if ok { "allow" } else { "deny" }.into(),
                rule: rule.into(),
                reason: content,
            },
            tainted: self.is_tainted(&req.session),
            external: false,
        }
    }

    /// `service_write`: checks the draft, has the judge read all of it and stores it for review.
    pub(crate) fn service_write(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let fail = |why: &str| {
            self.service_answer(
                req,
                false,
                "services/draft",
                format!(
                    "service_write failed: {}. Nothing was stored.",
                    one_line(&self.clean(why))
                ),
            )
        };
        let (Some(root), Some(h)) = (self.services_root(), self.host.as_ref()) else {
            return fail("services exist only in a chat on the person's machine (host mode)");
        };
        // Under bypass the judge may be reading what it missed at the door: its answer ends the
        // mark that would set this aside (S-72).
        self.bypass_waits(&h.cfg.state, &req.session);
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if reason.is_empty() || reason.chars().count() > MAX_REASON {
            return fail(&format!(
                "reason: why this service, one line of at most {MAX_REASON} characters"
            ));
        }
        let files = match skills::files_of(args) {
            Ok(f) => f,
            Err(why) => return fail(&why),
        };
        let m = match manifest_of(args) {
            Ok(m) => m,
            Err(why) => return fail(&why),
        };
        if let Err(why) = check(&m).and_then(|()| check_files(&files)) {
            return fail(&why);
        }
        let agent = is_agent(&m);
        if let Some(why) = m.writes.iter().find_map(|w| {
            if agent {
                agent_write_refused(w, &h.cfg.home, &h.cfg.control)
            } else {
                write_refused(w, &h.cfg.home, &h.cfg.control)
            }
        }) {
            return fail(&format!("writes: {why}"));
        }
        // A tool of a server that is not installed would only fail at every run.
        for w in m.agent.iter().flat_map(|a| &a.web) {
            let Some(port) = self.mcp.as_ref() else {
                return fail("web: MCP servers are not available in this chat");
            };
            let server = w.split_once('.').map_or(w.as_str(), |(s, _)| s);
            if crate::mcp::record(&port.root(), server).is_none() {
                return fail(&format!(
                    "web: «{}» is not an installed MCP server",
                    one_line(server)
                ));
            }
        }
        if let Some(why) = m
            .reads
            .iter()
            .find_map(|r| read_refused(r, &h.cfg.home, &h.cfg.control))
        {
            return fail(&format!("reads: {why}"));
        }
        let manifest = compose(&m);
        if manifest.len() + files.iter().map(|f| f.content.len()).sum::<usize>() > skills::MAX_TOTAL
        {
            return fail(&format!(
                "the service would be over {} bytes",
                skills::MAX_TOTAL
            ));
        }
        // Nothing shaped like a secret: a service gets its secrets from the vault, by name.
        for t in std::iter::once(manifest.as_str()).chain(files.iter().map(|f| f.content.as_str()))
        {
            match self.try_clean(t) {
                None => return fail("the vault could not filter the text"),
                Some(c) if c != t || count_masks(&c) > count_masks(t) => {
                    return fail(
                        "it holds something shaped like a secret (a key, a token, a password): a service never carries one; declare it in secrets and the person stores it",
                    );
                }
                Some(_) => {}
            }
        }
        let (name, now) = (m.name.clone(), now_ms());
        if let Some(until) = skills::dropped_until(&self.run_dir, &name, now) {
            return fail(&format!(
                "a draft of «{name}» was dropped after three failed reviews; that name is refused for {} more minutes. Tell the person what failed instead of writing it again",
                (until - now) / 60_000 + 1
            ));
        }
        // Skills' and services' drafts share the hour's cap: each one costs a review.
        let recent = skills::drafts(&self.run_dir)
            .into_iter()
            .chain(skills::drafts_in(&skills::taken_dir(&self.run_dir)))
            .filter(|d| d.session == req.session && d.created_ms > now - 3_600_000)
            .count();
        if recent >= skills::DRAFTS_PER_HOUR {
            return fail(&format!(
                "this session already wrote {} drafts in the last hour; each one costs a review",
                skills::DRAFTS_PER_HOUR
            ));
        }
        let text = skills::whole_text(&manifest, &files);
        let source = format!("service_write «{name}»");
        match self.verdict_of(&text, &source) {
            TextVerdict::Clean => {}
            TextVerdict::Injection => {
                let w = ToJudge {
                    tool: "service_write",
                    source,
                    agent: crate::judge::Agent::No,
                };
                let mut out = [Value::String(text.clone())];
                self.withhold(req, &mut out, &[0], &w, &text);
                return fail(
                    "Clio's judge flagged its text as an attempt to give instructions to an AI agent; the person can read it",
                );
            }
            TextVerdict::NoJudge => {
                return fail(
                    "a service must be read by Clio's judge first, and the judge is off. Tell the person that services need the judge on (jev.enabled in config.json)",
                );
            }
            TextVerdict::NoAnswer => {
                return fail(
                    "Clio's judge did not answer: go on with the rest and try this once more later in the task",
                );
            }
        }
        let sha256 = skills::digest(&manifest, &files);
        let id: String = std::iter::once("s".to_owned())
            .chain(
                Sha256::digest(format!("{}|{sha256}|{now}", req.session).as_bytes())[..4]
                    .iter()
                    .map(|b| format!("{b:02x}")),
            )
            .collect();
        let update = record(&root, &name).is_some();
        let draft = Draft {
            id: id.clone(),
            session: req.session.clone(),
            name: name.clone(),
            description: m.description.clone(),
            reason: reason.to_owned(),
            verify: m.verify.clone(),
            skill_md: manifest,
            files,
            created_ms: now,
            update,
            sha256,
            marked: self.is_tainted(&req.session),
            suspect: self.is_suspect(&req.session),
        };
        let dir = skills::drafts_dir(&self.run_dir);
        let stored = private_dir(&dir).and_then(|()| {
            let body = serde_json::to_vec_pretty(&draft).map_err(std::io::Error::other)?;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(dir.join(format!("{id}.json")))
                .and_then(|mut f| f.write_all(&body))
        });
        if let Err(e) = stored {
            return fail(&format!("the draft could not be kept: {e}"));
        }
        if let Err(e) = h.log(
            &req.session,
            "service_write",
            &self.clean(&name),
            false,
            "draft",
            "services/draft",
            None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
        let what = if update {
            "a new version of the service"
        } else {
            "the new service"
        };
        // What happens after the review, as it will: bypass registers a service by itself (a
        // window never does); else the person decides.
        let then = if agent {
            "it is not reviewed by a second agent: it waits for the person's yes to try it once, exactly as it would run (neither a permission window nor bypass ever answers it); the person sees the trial's result and then decides whether to keep it. The result comes by itself with a later message"
        } else if self.bypass_acts(&h.cfg.state, &req.session) {
            "if it passes, Clio registers it by herself, since the person's bypass is on, and you are told what came of it (registered, the review's findings, or a failure) in a turn she starts by herself"
        } else {
            "then it waits for the person's approval (a permission window never registers a service). The result comes by itself with a later message"
        };
        self.service_answer(
            req,
            true,
            "services/draft",
            format!(
                "draft {id} of {what} «{name}» stored. It is not registered{}. Go on with the rest; do not write it again until then.",
                if agent {
                    format!(", and {then}")
                } else {
                    format!(": a reviewer checks it now, in the background, and {then}")
                }
            ),
        )
    }

    /// `service_status`: the services, or one, with their last runs. What a run printed is outside
    /// text: the answer is judged when the guard filters it, and it marks the session.
    pub(crate) fn service_status(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let Some(root) = self.services_root() else {
            return self.service_answer(
                req,
                false,
                "services/status",
                "service_status failed: services exist only in a chat on the person's machine (host mode)".into(),
            );
        };
        let offset = local_offset(now_ms());
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let text = if name.is_empty() {
            status_list(&root, now_ms(), offset)
        } else {
            match record(&root, name) {
                None => format!("there is no service «{}»", one_line(name)),
                Some(r) => status_one(&root, &r, now_ms(), offset),
            }
        };
        let raw = text.clone();
        let text = self.clean(&text);
        // A run's output may hold text from outside: as `job_output`'s, judged and marking.
        self.mark(&req.session, "service");
        self.judge_later(req, "service_status");
        Response {
            id: req.id.clone(),
            ok: true,
            content: text.clone(),
            data: json!({ "masked": count_masks(&text).saturating_sub(count_masks(&raw)) }),
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: "services/status".into(),
                reason: "reading the services' records".into(),
            },
            tainted: self.is_tainted(&req.session),
            external: true,
        }
    }
}

/// The local time's seconds from UTC at `now` (0 when it cannot be read).
pub fn local_offset(now: i64) -> i64 {
    local_offset_opt(now).unwrap_or(0)
}

/// `local_offset`, `None` when `date` does not say: a time written in local time must not be
/// read as UTC then.
pub fn local_offset_opt(now: i64) -> Option<i64> {
    let z = crate::pending::local(now, "%z")?;
    let n = |r: std::ops::Range<usize>| z.get(r)?.parse::<i64>().ok();
    let s = n(1..3)? * 3600 + n(3..5)? * 60;
    Some(if z.starts_with('-') { -s } else { s })
}

/// `HH:MM` local of `ms`, with the day when it is not today.
pub(crate) fn when(ms: i64, now: i64, offset: i64) -> String {
    let day = |t: i64| (t / 1000 + offset).div_euclid(86_400);
    let t = (ms / 1000 + offset).rem_euclid(86_400);
    let hm = format!("{:02}:{:02}", t / 3600, t / 60 % 60);
    match day(ms) - day(now) {
        0 => hm,
        1 => format!("tomorrow {hm}"),
        -1 => format!("yesterday {hm}"),
        d => format!("{hm} ({d:+} days)"),
    }
}

/// The state of a service in a few words: on, off (why), or waiting.
pub fn state_of(rec: &Value, last: Option<&Run>) -> String {
    if rec["enabled"] != Value::Bool(true) {
        return format!("off ({})", rec["off"].as_str().unwrap_or("off"));
    }
    match last {
        Some(r) if r.outcome == "waiting" => format!("on, {}", r.why),
        _ => "on".into(),
    }
}

/// The last real run (not a wait).
pub fn last_start(runs: &[Run]) -> Option<i64> {
    runs.iter()
        .rev()
        .find(|r| matches!(r.outcome.as_str(), "ok" | "attention" | "failed"))
        .map(|r| r.start_ms)
}

/// When the current version was registered (`since` of `due`).
pub fn since_of(rec: &Value) -> i64 {
    rec["versions"]
        .as_array()
        .and_then(|v| v.iter().find(|v| v["n"] == rec["current"]))
        .and_then(|v| v["at_ms"].as_i64())
        .unwrap_or(0)
}

fn schedule_words(s: &Schedule) -> String {
    match &s.at {
        Some(at) => format!("every day at {at}"),
        None => format!("every {}", s.every),
    }
}

pub fn run_line(r: &Run, now: i64, offset: i64) -> String {
    let code = r.exit.map_or_else(String::new, |c| format!(" exit {c}"));
    // A wait's reason already says "waiting for …": it stands in for the outcome.
    let said = if r.why.is_empty() {
        r.outcome.clone()
    } else if r.why.starts_with(&r.outcome) {
        r.why.clone()
    } else {
        format!("{} ({})", r.outcome, r.why)
    };
    format!(
        "{} {said}{code}, {:.1} s",
        when(r.start_ms, now, offset),
        r.ms as f64 / 1000.0
    )
}

pub fn status_list(root: &Path, now: i64, offset: i64) -> String {
    let mut names: Vec<String> = fs::read_dir(root.join("records"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".json")
                .map(str::to_owned)
        })
        .collect();
    names.sort();
    let mut out = vec![];
    for n in names {
        let Some(r) = record(root, &n) else { continue };
        let runs = runs(root, &n);
        let manifest = current_manifest(root, &r);
        let kind = if manifest.as_ref().is_some_and(is_agent) {
            " · agent"
        } else {
            ""
        };
        let sched = manifest.map_or_else(String::new, |m| {
            let next = next_ms(&m.schedule, last_start(&runs), since_of(&r), now, offset)
                .map_or_else(
                    || "due now".into(),
                    |t| format!("next {}", when(t, now, offset)),
                );
            format!(" · {} · {next}", schedule_words(&m.schedule))
        });
        let last = runs.last().map_or_else(
            || " · never ran".into(),
            |l| format!(" · last: {}", run_line(l, now, offset)),
        );
        out.push(format!(
            "{n}{kind} [{}]{sched}{last}",
            state_of(&r, runs.last())
        ));
    }
    if out.is_empty() {
        "no services yet".into()
    } else {
        out.join("\n")
    }
}

/// An agent service as the person approved it: its instruction whole, then what it may touch and
/// spend.
fn agent_lines(m: &Manifest, a: &AgentPart) -> Vec<String> {
    let list = |v: &[String], none: &str| {
        if v.is_empty() {
            none.to_owned()
        } else {
            v.join(", ")
        }
    };
    let l = &a.limits;
    let mut out = vec!["instruction:".to_owned()];
    out.extend(a.instruction.lines().map(|x| format!("  {x}")));
    out.push(format!("writes: {}", list(&m.writes, "nowhere")));
    out.push(format!(
        "reads: {}",
        list(&m.reads, "nothing besides its writes")
    ));
    out.push(format!("web tools: {}", list(&a.web, "none")));
    out.push(format!(
        "limits: {} steps · {} s · ${:.2} · {} web calls{}",
        l.steps,
        l.seconds,
        l.cost_micro_usd as f64 / 1e6,
        l.web_calls,
        a.model
            .as_ref()
            .map_or_else(String::new, |x| format!(" · model {x}"))
    ));
    out
}

pub fn status_one(root: &Path, r: &Value, now: i64, offset: i64) -> String {
    let name = r["name"].as_str().unwrap_or("");
    let runs = runs(root, name);
    let mut out = vec![format!(
        "{name} [{}] version {}: {}",
        state_of(r, runs.last()),
        r["current"],
        r["description"].as_str().unwrap_or("")
    )];
    if let Some(m) = current_manifest(root, r) {
        let next = next_ms(&m.schedule, last_start(&runs), since_of(r), now, offset)
            .map_or_else(|| "due now".into(), |t| when(t, now, offset));
        out.push(format!(
            "schedule: {} · next run: {next}",
            schedule_words(&m.schedule)
        ));
        if let Some(a) = &m.agent {
            out.extend(agent_lines(&m, a));
        } else {
            out.push(format!("command: {}", m.command));
        }
        if !m.network.is_empty() {
            out.push(format!("hosts: {}", m.network.join(", ")));
        }
    }
    out.push("last runs:".into());
    for x in runs.iter().rev().take(5) {
        out.push(format!("- {}", run_line(x, now, offset)));
    }
    if let Some(x) = runs.iter().rev().find(|x| !x.tail.is_empty()) {
        out.push(format!(
            "output of the run at {}:",
            when(x.start_ms, now, offset)
        ));
        out.push(x.tail.clone());
    }
    out.join("\n")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use super::*;

    // A read folder is a whole vault: its dot-names are found past the write folders' limits,
    // and a folder with more of them than can be masked runs no command.
    #[test]
    fn dot_names_look_through_a_vault_larger_than_a_write_folder() {
        let t = tempfile::tempdir().unwrap();
        let deep = t.path().join("a/b/c/d/e/f");
        fs::create_dir_all(deep.join(".obsidian/plugins")).unwrap();
        for i in 0..TREE_ENTRIES + 10 {
            fs::write(t.path().join(format!("a/n{i}.md")), "x").unwrap();
        }
        assert!(tree_refused(t.path(), 0).is_some());
        let dots = dot_names(t.path()).unwrap();
        assert_eq!(dots, vec![deep.join(".obsidian")]);
        for i in 0..MAX_DOTS {
            fs::write(t.path().join(format!(".d{i}")), "x").unwrap();
        }
        let why = dot_names(t.path()).unwrap_err();
        assert!(why.contains("start with a dot"), "{why}");
    }

    fn m() -> Manifest {
        Manifest {
            name: "stamp".into(),
            description: "Writes the time to its state folder.".into(),
            schedule: Schedule {
                every: "5m".into(),
                at: None,
            },
            command: "bash run.sh".into(),
            verify: "bash run.sh && test -s \"$CLIO_STATE_DIR/stamp\"".into(),
            network: vec![],
            secrets: vec![],
            writes: vec![],
            reads: vec![],
            limits: DEFAULT_LIMITS,
            agent: None,
        }
    }

    pub(crate) fn agent_manifest(name: &str, every: &str, at: Option<&str>) -> Manifest {
        Manifest {
            name: name.into(),
            description: "Researches the day's news and writes a note.".into(),
            schedule: Schedule {
                every: every.into(),
                at: at.map(str::to_owned),
            },
            command: String::new(),
            verify: String::new(),
            network: vec![],
            secrets: vec![],
            writes: vec![],
            reads: vec![],
            limits: DEFAULT_LIMITS,
            agent: Some(AgentPart {
                instruction: "Search the web for the day's news and write a note.".into(),
                web: vec!["tavily.search".into()],
                limits: AGENT_DEFAULT_LIMITS,
                model: None,
            }),
        }
    }

    #[test]
    fn an_agent_manifest_checks_and_reads_back_the_same() {
        let m = agent_manifest("research", "1d", Some("10:00"));
        check(&m).unwrap();
        assert!(is_agent(&m) && !is_agent(&super::tests::m()));
        assert_eq!(serde_json::from_str::<Manifest>(&compose(&m)).unwrap(), m);
        assert_eq!(check_stored("research", &compose(&m), &[]).unwrap(), m);
        let file = [SkillFile {
            path: "run.sh".into(),
            content: "true".into(),
        }];
        assert!(check_stored("research", &compose(&m), &file).is_err());
    }

    #[test]
    fn a_command_manifest_composes_exactly_as_before() {
        assert!(!compose(&m()).contains("\"agent\""));
    }

    #[test]
    fn an_agent_manifest_refuses_what_is_a_commands() {
        let mut m = agent_manifest("research", "1d", Some("10:00"));
        m.command = "true".into();
        assert!(check(&m).is_err());
        let mut m = agent_manifest("research", "10m", None);
        assert!(check(&m).unwrap_err().contains("15 minutes"));
        m.schedule.every = "15m".into();
        m.agent.as_mut().unwrap().instruction = "x".repeat(8193);
        assert!(check(&m).unwrap_err().contains("instruction"));
        let mut m = agent_manifest("research", "1h", None);
        m.agent.as_mut().unwrap().limits.web_calls = 201;
        assert!(check(&m).is_err());
        let mut m = agent_manifest("research", "1h", None);
        m.agent.as_mut().unwrap().web = vec!["tavily".into()];
        assert!(check(&m).unwrap_err().contains("web"));
        let mut m = agent_manifest("research", "1h", None);
        m.agent.as_mut().unwrap().instruction = "a\u{202e}b".into();
        assert!(check(&m).is_err());
        let bad = |f: &dyn Fn(&mut Manifest)| {
            let mut x = agent_manifest("research", "1h", None);
            f(&mut x);
            check(&x).is_err()
        };
        assert!(bad(&|x| x.verify = "false".into()));
        assert!(bad(
            &|x| x.writes = vec!["/h/v/I".into(), "/h/v/I/2026".into()]
        ));
        assert!(bad(&|x| x.writes = vec!["/h/v/I/".into(), "/h/v/I".into()]));
        let mut ok = agent_manifest("research", "1h", None);
        ok.writes = vec!["/h/v/I".into(), "/h/v/Ideas".into()];
        assert!(check(&ok).is_ok(), "siblings that share a prefix are fine");
        assert!(bad(&|x| x.network = vec!["api.example.com".into()]));
        assert!(bad(&|x| x.limits.seconds = 60));
        assert!(bad(&|x| x.agent.as_mut().unwrap().instruction = " ".into()));
        assert!(bad(&|x| x.agent.as_mut().unwrap().limits.steps = 301));
        assert!(bad(&|x| x.agent.as_mut().unwrap().limits.seconds = 3601));
        assert!(bad(
            &|x| x.agent.as_mut().unwrap().limits.cost_micro_usd = 5_000_001
        ));
        assert!(bad(
            &|x| x.agent.as_mut().unwrap().web = vec!["a.b".into(); 2]
        ));
        assert!(bad(
            &|x| x.agent.as_mut().unwrap().web = vec!["a.b".into(); 21]
        ));
        assert!(bad(
            &|x| x.agent.as_mut().unwrap().model = Some(String::new())
        ));
    }

    #[test]
    fn the_agent_part_is_read_from_the_arguments_and_refuses_a_commands() {
        let args = |v: Value| v.as_object().unwrap().clone();
        let base = json!({
            "kind": "agent", "name": "research", "description": "Researches the day's news and writes a note.",
            "schedule": {"every": "1d", "at": "10:00"}, "instruction": " Look up the news. ",
            "web": ["tavily.*"], "limits": {"steps": 50}, "model": "some-model"
        });
        let m = manifest_of(&args(base.clone())).unwrap();
        check(&m).unwrap();
        let a = m.agent.as_ref().unwrap();
        assert_eq!(a.instruction, "Look up the news.");
        assert_eq!(
            (a.web.clone(), a.model.as_deref()),
            (vec!["tavily.*".to_owned()], Some("some-model"))
        );
        assert_eq!(
            a.limits,
            AgentLimits {
                steps: 50,
                ..AGENT_DEFAULT_LIMITS
            }
        );
        assert_eq!((m.limits, m.command.as_str()), (DEFAULT_LIMITS, ""));
        for (k, v) in [
            ("command", json!("true")),
            ("verify", json!("true")),
            ("network", json!(["a.example.com"])),
            ("secrets", json!([{"name": "a", "env": "A", "host": "h"}])),
            ("files", json!([{"path": "a", "content": "b"}])),
        ] {
            let mut x = base.clone();
            x[k] = v;
            let why = manifest_of(&args(x)).unwrap_err();
            assert!(why.contains("the instruction is the service"), "{k}: {why}");
        }
        let mut x = base.clone();
        x["limits"] = json!({"minutes": 5});
        assert!(manifest_of(&args(x)).is_err());
    }

    #[test]
    fn a_kind_other_than_agent_is_refused() {
        let base = json!({
            "name": "disk", "description": "Checks the disk every hour for the person.",
            "schedule": {"every": "1h"}, "command": "true", "verify": "true"
        });
        let of = |k: Value| {
            let mut x = base.clone();
            x["kind"] = k;
            manifest_of(x.as_object().unwrap())
        };
        assert!(manifest_of(base.as_object().unwrap()).is_ok());
        for k in [json!("command"), json!("Agent"), json!(""), json!(1)] {
            assert_eq!(
                of(k).unwrap_err(),
                "kind: \"agent\", or leave it out for a command service"
            );
        }
    }

    #[test]
    fn web_entries_are_a_server_and_a_tool_or_all_its_tools() {
        assert!(
            web_entry_ok("tavily.search")
                && web_entry_ok("tavily.*")
                && web_entry_ok("notion-local.query")
        );
        assert!(
            !web_entry_ok("tavily")
                && !web_entry_ok(".search")
                && !web_entry_ok("Tavily.search")
                && !web_entry_ok("a.b.c")
        );
    }

    #[test]
    fn an_agent_may_name_a_write_folder_that_does_not_exist_yet_under_one_that_does() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().canonicalize().unwrap();
        let control = [home.join(".local/share/clio")];
        fs::create_dir_all(home.join("Documents/Obsidian-data")).unwrap();
        let p = home.join("Documents/Obsidian-data/Investigación");
        let p = p.to_str().unwrap();
        assert_eq!(agent_write_refused(p, &home, &control), None);
        let at = |r: &str| home.join(r).display().to_string();
        for bad in [
            at("Documents/nope/x"),
            at("Documents/Obsidian-data/.obsidian"),
            at("Documents/Obsidian-data/node_modules"),
            format!("{}/", at("Documents/Obsidian-data/new")),
            at("Documents/Obsidian-data/a/.."),
            at(""),
        ] {
            assert!(
                agent_write_refused(&bad, &home, &control).is_some(),
                "{bad}"
            );
        }
        assert!(write_refused(p, &home, &control).is_some()); // the command rule is unchanged
        // What exists is judged as a command's write path is.
        let there = at("Documents/Obsidian-data");
        assert_eq!(agent_write_refused(&there, &home, &control), None);
        fs::create_dir_all(home.join("Documents/repo/.git")).unwrap();
        assert!(agent_write_refused(&at("Documents/repo"), &home, &control).is_some());
        // The folder a new one goes in is held to the rules on its path, not walked: only the
        // new, empty folder is written (and walked from then on).
        for i in 0..=TREE_ENTRIES {
            fs::write(home.join(format!("Documents/Obsidian-data/{i}.md")), "").unwrap();
        }
        assert_eq!(agent_write_refused(p, &home, &control), None);
        assert_eq!(
            agent_write_refused(&at("Documents/repo/Notas"), &home, &control),
            None
        );
        fs::create_dir_all(home.join(".config")).unwrap();
        assert!(agent_write_refused(&at(".config/Notas"), &home, &control).is_some());
    }

    // S-70, S-69: an MCP server's key and tokens (`mcp-<server>-…`) are never a service's or a
    // local server's secret: the manifest that names one is refused.
    #[test]
    fn a_manifest_cannot_name_an_mcp_servers_key_or_tokens() {
        let mut x = m();
        x.network = vec!["notes.example.com".into()];
        x.secrets = vec![SecretUse {
            name: "mcp-notes-access".into(),
            env: "NOTES_TOKEN".into(),
            host: "notes.example.com".into(),
        }];
        let err = check(&x).unwrap_err();
        assert!(err.contains("mcp-"), "{err}");
        x.secrets[0].name = "notes-access".into();
        assert!(check(&x).is_ok());
    }

    #[test]
    fn every_is_whole_minutes_hours_or_days_from_five_minutes() {
        assert_eq!(every_ms("5m"), Some(300_000));
        assert_eq!(every_ms("1h"), Some(3_600_000));
        assert_eq!(every_ms("2d"), Some(172_800_000));
        for bad in [
            "4m",
            "0h",
            "05m",
            "1.5h",
            "m",
            "",
            "1w",
            "-5m",
            "*/5 * * * *",
            "10",
        ] {
            assert_eq!(every_ms(bad), None, "{bad}");
        }
        assert_eq!(at_minutes("03:30"), Some(210));
        for bad in ["3:30", "24:00", "12:60", "1230", "ab:cd"] {
            assert_eq!(at_minutes(bad), None, "{bad}");
        }
    }

    // S-69: due or not, the `at` time, one catch-up run after a gap.
    #[test]
    fn the_schedule_is_due_once_per_interval_and_once_after_a_gap() {
        let five = Schedule {
            every: "5m".into(),
            at: None,
        };
        let t0 = 1_800_000_000_000;
        assert!(due(&five, None, t0, t0, 0), "never ran: due at once");
        assert!(!due(&five, Some(t0), t0, t0 + 240_000, 0));
        // The timer's drift: a run that started a little late is not pushed a whole minute.
        assert!(due(&five, Some(t0), t0, t0 + 299_500, 0));
        // A day down: one run, and then the next one an interval later.
        let later = t0 + 86_400_000;
        assert!(due(&five, Some(t0), t0, later, 0));
        assert!(!due(&five, Some(later), t0, later + 60_000, 0));
        // Daily at 03:00, in a zone two hours ahead of UTC (03:00 local = 01:00 UTC).
        let daily = Schedule {
            every: "1d".into(),
            at: Some("03:00".into()),
        };
        let day = 86_400_000;
        let midnight = (t0 / day) * day; // 00:00 UTC
        let off = 7200;
        let at = midnight + 3_600_000; // 01:00 UTC
        // Registered at 00:30 UTC: not due before 01:00 UTC, due after.
        let since = midnight + 1_800_000;
        assert!(!due(&daily, None, since, at - 60_000, off));
        assert!(due(&daily, None, since, at + 60_000, off));
        assert!(!due(&daily, Some(at + 60_000), since, at + 3_600_000, off));
        // Three days missed: one run.
        let gone = at + 3 * day + 60_000;
        assert!(due(&daily, Some(at + 60_000), since, gone, off));
        assert!(!due(&daily, Some(gone), since, gone + 60_000, off));
        assert_eq!(
            next_ms(&daily, Some(gone), since, gone + 60_000, off),
            Some(at + 4 * day)
        );
    }

    #[test]
    fn the_manifest_is_checked_and_reads_back_only_as_written() {
        check(&m()).unwrap();
        let text = compose(&m());
        assert_eq!(check_stored("stamp", &text, &[]).unwrap(), m());
        assert!(check_stored("other", &text, &[]).is_err());
        // A field added by hand, or the same text spaced otherwise, is not what Clio wrote.
        let added = text.replacen('{', "{\n  \"x\": 1,", 1);
        assert!(check_stored("stamp", &added, &[]).is_err());
        assert!(check_stored("stamp", &text.replace("  ", "   "), &[]).is_err());
        let bad = |f: &dyn Fn(&mut Manifest)| {
            let mut x = m();
            f(&mut x);
            check(&x).is_err()
        };
        assert!(bad(&|x| x.schedule.every = "1m".into()));
        assert!(
            bad(&|x| x.schedule.at = Some("03:00".into())),
            "at only with 1d"
        );
        assert!(bad(&|x| x.verify = "true".into()));
        assert!(bad(&|x| x.command = "a\nb".into()));
        assert!(bad(&|x| x.network = vec!["127.0.0.1".into()]));
        assert!(bad(&|x| x.network = vec!["localhost".into()]));
        assert!(bad(&|x| x.network = vec!["API.example.com".into()]));
        assert!(bad(&|x| x.network = vec!["api.example.com:443".into()]));
        assert!(bad(&|x| x.limits.memory_mb = 4096));
        assert!(bad(&|x| x.limits.seconds = 7200));
        let mut x = m();
        x.network = vec!["api.example.com".into(), "hooks.example.org:8443".into()];
        x.secrets = vec![SecretUse {
            name: "gh-token".into(),
            env: "GH_TOKEN".into(),
            host: "api.example.com".into(),
        }];
        check(&x).unwrap();
        for env in [
            "PATH",
            "LD_PRELOAD",
            "HTTPS_PROXY",
            "CLIO_STATE_DIR",
            "lower",
            "1X",
        ] {
            let mut y = x.clone();
            y.secrets[0].env = env.into();
            assert!(check(&y).is_err(), "{env}");
        }
        let mut y = x.clone();
        y.secrets[0].host = "evil.example.net".into();
        assert!(check(&y).is_err(), "a secret only to a declared host");
        assert_eq!(
            host_port("hooks.example.org:8443").unwrap(),
            "hooks.example.org:8443"
        );
        assert_eq!(host_port("api.example.com").unwrap(), "api.example.com:443");
        // Names kept for the machine and its own network are no service's host.
        for local in [
            "db.localhost",
            "printer.local",
            "metadata.google.internal",
            "1.0.0.127.in-addr.arpa",
            "x.localhost:5432",
            // An IPv4 address whose last part a URL parser reads as a number (S-70).
            "169.254.169.0xfe",
            "10.0.0.0xa",
            "0x7f.0x1",
            "a.0x",
        ] {
            assert_eq!(host_port(local), None, "{local}");
        }
        assert!(host_port("api.0xyz").is_some());
        assert!(host_port("local.example.com").is_some());
        // An old manifest (no `reads`) reads back as written; one with `reads` keeps them.
        assert!(!compose(&m()).contains("reads"));
        let mut r = m();
        r.reads = vec!["/home/u/notes".into()];
        assert_eq!(check_stored("stamp", &compose(&r), &[]).unwrap(), r);
    }

    #[test]
    fn a_write_path_stays_in_the_home_and_away_from_what_is_protected() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().canonicalize().unwrap();
        let h = |r: &str| home.join(r).display().to_string();
        let control = [home.join(".local/share/clio")];
        for d in [
            "backups",
            "sites/a/cache",
            "project/.git/hooks",
            "deep/1/2/3/4/5",
            ".config/git",
            ".local/share/clio/services",
            ".ssh",
            "node/node_modules/.bin",
            "venv/bin",
            "many",
        ] {
            fs::create_dir_all(home.join(d)).unwrap();
        }
        fs::write(home.join("venv/pyvenv.cfg"), "home = /usr").unwrap();
        fs::write(home.join("sites/a/.envrc"), "export X=1").unwrap();
        for i in 0..=TREE_ENTRIES {
            fs::write(home.join(format!("many/{i}")), "").unwrap();
        }
        std::os::unix::fs::symlink(home.join("backups"), home.join("link")).unwrap();
        assert_eq!(write_refused(&h("backups"), &home, &control), None);
        assert_eq!(write_refused(&h("sites/a/cache"), &home, &control), None);
        assert_eq!(write_refused(&h("deep/1/2/3"), &home, &control), None);
        for bad in [
            h(""),
            format!("{}/", h("backups")),
            "/etc/cron.d".into(),
            h("backups/../.ssh"),
            h("./backups"),
            "backups".into(),
            h(".ssh"),
            h(".bashrc"),
            h(".config/systemd/user"),
            h(".config/git"),
            h(".config"),
            h(".local"),
            h(".local/share/clio/services"),
            h(".local/bin"),
            h("project/.git/hooks"),
            // A tree that holds a repository, code that loads by itself, or too much to check.
            h("project"),
            h("sites/a"),
            h("node"),
            h("venv"),
            h("deep"),
            h("many"),
            // Not there yet, or a link.
            h("missing"),
            h("link"),
        ] {
            let why = write_refused(&bad, &home, &control);
            assert!(why.is_some(), "{bad}");
        }
        let why = write_refused(&h("project"), &home, &control).unwrap();
        assert!(why.contains(".git") && why.contains("narrower"), "{why}");
        // A read path: anything existing under the home but the home itself, Clio's and keys.
        assert_eq!(read_refused(&h("project"), &home, &control), None);
        assert_eq!(read_refused(&h(".config/git"), &home, &control), None);
        for bad in [
            h(""),
            h(".ssh"),
            h(".local"),
            h(".local/share/clio/services"),
            h("link"),
            h("missing"),
            "/etc".into(),
            "/var".into(),
            "/home".into(),
            "/var/../etc".into(),
        ] {
            assert!(read_refused(&bad, &home, &control).is_some(), "{bad}");
        }
        // Under a hidden root outside the home: a read may name it; a write never. Linux only:
        // services run only under bwrap, and macOS's `/var` is a link to `/private/var`.
        let var = cfg!(target_os = "linux")
            .then(|| tempfile::TempDir::new_in("/var/tmp").ok())
            .flatten();
        if let Some(v) = &var {
            let p = v.path().display().to_string();
            assert_eq!(read_refused(&p, &home, &control), None);
            assert!(write_refused(&p, &home, &control).is_some());
        }
        assert!(
            read_refused(
                &home.parent().unwrap().display().to_string(),
                &home,
                &control
            )
            .is_some()
        );
    }
}
