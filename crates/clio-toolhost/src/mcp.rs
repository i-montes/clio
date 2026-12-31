//! MCP servers (stage 4, S-70): someone else's program, from npm at an exact version, that the
//! person approved and that runs in a service's jail behind the tool host. What the tool host
//! does with them:
//!
//! - `mcp_propose`: the model's only way to ask for a server (or a new version of one). Checked
//!   here (a package name by npm's rules, an exact version, hosts by name, each secret for one of
//!   them, read and write paths, limits), with npm's facts about it fetched by the person's npm
//!   in its jail (`McpPort::npm_view`), and set aside for the person as class `mcp`. Nothing is
//!   downloaded or run on the model's say-so; installing, probing, turning on and the tools'
//!   modes are the person's `clio`'s alone. A remote server is proposed by its address instead
//!   (`remote`): Clio's bridge looks at it (`McpPort::look`) and the person approves what it saw.
//! - `mcp_tools`: the servers that are on and their tools (outside text: judged, marking).
//! - `mcp_call`: one tool of one server. A `free` tool runs; an `ask` one, a tool that changed
//!   since the person confirmed it, or any call of a `suspect` session is set aside (`send`)
//!   with the exact server, tool and arguments. The result is outside text.
//!
//! The client is here too: JSON-RPC 2.0 over the server's standard input and output, one message
//! a line; `initialize`, `notifications/initialized`, `tools/list` and `tools/call`, nothing else.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};

use clio_gateway::wrap_untrusted;
use clio_vault::{Scrubber, count_masks};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::ask::Class;
use crate::host::{now_ms, private_dir};
use crate::judge::one_line;
use crate::services::{self, Limits, SecretUse};
use crate::{DecisionOut, Request, Response, SUSPECT_REASON, ToolHost, lock, sanitize, skills};

pub mod remote;
pub use remote::{Remote, RemoteAuth};

/// A server's main file in its versions folder: what the person approved.
pub const MANIFEST: &str = "mcp.json";
/// Why a call of an `ask` tool waits: the one MCP call a permission window may answer.
pub const ASK_TOOL: &str = "this tool of the server may change something";
/// Why a call of a tool that changed since the person confirmed it waits (`flagged`).
pub const TOOL_CHANGED: &str = "the tool changed since the person confirmed it";
/// S-84: why a call naming guests, a notice to them or a folder waits (Clio's catalog's
/// `rules`): the item's own reason, so neither bypass nor a window answers it
/// (`grant::bypass_keeps`).
pub const ASK_ARGS: &str =
    "this call reaches other people (guests, a notice to them, or a folder that may be theirs)";
/// S-86: what a call that was not the person's own yes is told when the server asked to confirm.
const SERVER_CONFIRMED_NOT: &str = "the server asked the person to confirm this call, and only their own yes in Clio's box confirms it: nothing was done";
/// The only host npm reaches, for the facts and the install.
pub const REGISTRY: &str = "registry.npmjs.org";
/// `network: ["*"]`: any public host on ports 443 and 80, for a server that holds nothing to take
/// there (no secrets, no writes, no reads but Clio's browser).
pub const ANY_HOST: &str = "*";
pub const DEFAULT_LIMITS: Limits = Limits {
    cpu_percent: 50,
    memory_mb: 1024,
    seconds: 300,
};
/// `seconds` is a call's time limit here.
pub const MAX_LIMITS: Limits = Limits {
    cpu_percent: 100,
    memory_mb: 2048,
    seconds: 300,
};
/// The least memory a server gets: Node does not start in less.
pub const MIN_MEMORY_MB: u64 = 512;
/// A server nobody called for this long is stopped.
pub const IDLE: Duration = Duration::from_secs(600);
/// The protocol version Clio asks for; the server answers with its own.
pub const PROTOCOL: &str = "2025-06-18";
/// A line from a server longer than this ends it.
pub const MAX_LINE: usize = 2 << 20;
/// What a call may read from a server in all, and how many messages, before it is ended.
const MAX_CALL_BYTES: usize = 16 << 20;
const MAX_MESSAGES: usize = 10_000;
/// Lines that are not JSON, and requests of the server's, a call puts up with.
const MAX_BAD: usize = 100;
/// A call's arguments, as JSON, at most.
pub const MAX_ARGS: usize = 32 * 1024;
/// What reaches the model of a result.
const MAX_RESULT: usize = 48 * 1024;
/// What is kept of a tool: its description, its schema as JSON; how many tools, pages.
const MAX_DESCRIPTION: usize = 2000;
const MAX_SCHEMA: usize = 16 * 1024;
const MAX_TOOLS: usize = 100;
const MAX_PAGES: usize = 10;
const MAX_REASON: usize = 300;
/// What is kept of the registry's text: each string, the maintainers listed.
const MAX_FACT: usize = 200;
/// What is kept of the package's own `license` (its words, not the registry's).
const MAX_LICENSE: usize = 40;
/// The fields `npm view` is asked for: only these, so its answer stays small (no `versions` or
/// `time` of the whole package).
pub const NPM_FIELDS: [&str; 10] = [
    "name",
    "version",
    "dist.integrity",
    "dist.tarball",
    "maintainers",
    "_npmUser",
    "license",
    "repository",
    "deprecated",
    "dependencies",
];
/// A server's fixed arguments and settings: how many, and how long each.
const MAX_ARGS_N: usize = 20;
const MAX_ARG: usize = 200;
const MAX_ENV_N: usize = 20;
const MAX_ENV_VALUE: usize = 500;
/// Proposals a session may make in an hour (counted before npm runs).
pub const PROPOSALS_PER_HOUR: usize = 6;
const MAX_MAINTAINERS: usize = 10;
/// Events kept in a server's log.
const KEPT_EVENTS: usize = 50;

/// `mcp.json`, as approved: written by `compose`, read back only if it is exactly that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub description: String,
    /// The npm package, by npm's rules (`@scope/name` or `name`).
    pub package: String,
    /// Exact: `1.2.3` or `1.2.3-beta.1`, never a range, a tag, a URL or a path.
    pub version: String,
    /// Fixed arguments, passed after the entry point (never a secret).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Settings that are not secret, as variables (never `NODE_*`, `PATH`, `HOME`, `LD_*`, nor a
    /// secret's variable).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The only hosts it may reach, through the proxy (none: no network).
    pub network: Vec<String>,
    pub secrets: Vec<SecretUse>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<String>,
    /// Processor and memory for the process; `seconds` for each call.
    pub limits: Limits,
    /// A remote server (reached through Clio's bridge): then `package` and `version` are empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<Remote>,
}

impl Manifest {
    /// What tells this server from another under its name: the package, or the address.
    pub fn identity(&self) -> &str {
        self.remote.as_ref().map_or(&self.package, |r| &r.url)
    }

    /// Where it comes from, for the person and the model: `package@version`, or the address.
    pub fn source(&self) -> String {
        match &self.remote {
            Some(r) => r.url.clone(),
            None => format!("{}@{}", self.package, self.version),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Runs when the model calls it.
    Free,
    /// Waits for the person each time.
    #[default]
    Ask,
}

/// One tool of a server, as it described itself (outside text, cleaned and capped) and as the
/// person set it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub schema: Value,
    /// The server says it only reads (`annotations.readOnlyHint`).
    #[serde(default)]
    pub read_only: bool,
    pub mode: Mode,
    /// New or changed since the person confirmed the list: it asks, whatever its mode.
    #[serde(default)]
    pub flagged: bool,
    /// The catalog's rule (`catalog::ToolRule`): a call naming one of these keys waits for the
    /// person.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forbid_args: Vec<String>,
    /// The catalog's rule: a call must name each key with this value, else it waits.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub require_args: BTreeMap<String, String>,
    /// The catalog's rule: it reaches other people; only the person's yes runs it, never `free`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub person: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// `<mcp>/state/<name>.json`: what the person's `clio` installed and probed, and what the person
/// confirmed. Written by the person's `clio`; the tool host only flags a changed tool here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub name: String,
    pub package: String,
    pub version: String,
    /// The file `node` starts, relative to the installed folder.
    pub entry: String,
    /// The installed tree's digest: checked before each start.
    pub tree: String,
    /// The tarball's integrity, as the registry gave it and the lockfile recorded it.
    pub integrity: String,
    /// How many packages npm installed in all (the package and every dependency).
    #[serde(default)]
    pub packages: usize,
    /// The digest of the catalog's lockfile it was installed from (`npm ci`), or empty.
    #[serde(default)]
    pub lock: String,
    /// The person confirmed the tool list: only then can it be turned on.
    pub confirmed: bool,
    pub tools: Vec<Tool>,
    /// A remote server's credential marker: moved by the person's `clio` at each new credential
    /// stored (a sign-in, a key, a renewal, a sign-out), so a copy started with an older one is
    /// started again (Ruling M). A local server's is 0, and not written.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub credential: u64,
    /// When a remote server's access token expires (ms since 1970), as its authorization server
    /// said when it gave it; 0: not known. A copy is not started with it once it has.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expires_ms: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// One line of a server's log (`<mcp>/logs/<name>.json`): never arguments, never results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub at_ms: i64,
    pub what: String,
    pub outcome: String,
    #[serde(default)]
    pub why: String,
}

/// A started server's process, from the port: the tool host talks to it and kills it.
pub struct Proc {
    pub child: Child,
    /// Whatever must live as long as the process (the proxy of its hosts).
    pub keep: Option<Box<dyn Send>>,
    /// Its secrets' values: struck out of everything it says.
    pub scrub: Scrubber,
    /// Written first on its input (its secrets, NUL-terminated), then zeroed.
    pub input: Vec<u8>,
}

/// What only the person's `clio` can do, for the tool host (the binary's `cli::mcp_servers`).
pub trait McpPort: Send + Sync {
    /// `<data>/mcp`: records, versions, state, logs.
    fn root(&self) -> PathBuf;
    /// npm's facts about `package@version` (`npm view --json`) for server `name`, from the
    /// person's npm in its jail with only the registry reachable. Outside text. Nothing is
    /// downloaded but this. A failure is said in fixed words; npm's own go to `name`'s log.
    fn npm_view(&self, name: &str, package: &str, version: &str) -> Result<Value, String>;
    /// What the remote server at `url` says of itself (the bridge's `look`, with no credential),
    /// for server `name`: run in a service's jail that reaches the address's host, then the
    /// authorization server's host it names, for its metadata only (at most two starts). Outside
    /// text, bounded. A failure is said in fixed words; the bridge's own go to `name`'s log.
    fn look(&self, name: &str, url: &str) -> Result<Value, String>;
    /// Starts server `name` in its jail: only one that is on, whose tools the person confirmed
    /// and whose installed files are as they were (else it is turned off, with a notice).
    fn start(&self, name: &str) -> Result<Proc, String>;
    /// Remote server `name`'s server refused the credential its copy started with (`since`: the
    /// marker of its state then, `State::credential`): its sign-in renewed (the bridge's `token` with
    /// the refresh token, one renewal at a time across the machine), unless another one renewed
    /// it meanwhile. `Err` in fixed words: not now, or never (it then waits for the person's
    /// sign-in or key, the person told).
    fn refresh(&self, name: &str, since: u64) -> Result<(), String>;
    /// Remote server `m` is of a family that registers no client for Clio (Google's) and has none
    /// to sign in with, neither its own nor the family's. A vault that does not answer does not say
    /// it lacks it.
    fn lacks_client(&self, _m: &Manifest) -> bool {
        false
    }
}

/// A package name by npm's rules, narrowed: `name` or `@scope/name`, each part lowercase letters,
/// digits, `-`, `.` and `_`, starting with a letter or a digit, at most 214 in all. Nothing that
/// npm would read as a URL, a git source, a path, a tag, a range or an option.
pub fn valid_package(p: &str) -> bool {
    let part = |s: &str| {
        !s.is_empty()
            && !s.starts_with(['.', '_', '-'])
            && s.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.' | b'_')
            })
    };
    let name = match p.strip_prefix('@') {
        Some(rest) => match rest.split_once('/') {
            Some((scope, name)) if part(scope) => name,
            _ => return false,
        },
        None => p,
    };
    p.len() <= 214
        && part(name)
        && !name.contains('/')
        && !matches!(name, "node_modules" | "favicon.ico")
}

/// An exact semantic version: `MAJOR.MINOR.PATCH`, numbers without leading zeros, and maybe a
/// `-prerelease` of dot-separated identifiers. No `v`, no build part, no range, no tag.
pub fn exact_version(v: &str) -> bool {
    let num = |s: &str| {
        !s.is_empty()
            && s.len() <= 9
            && s.bytes().all(|b| b.is_ascii_digit())
            && (s == "0" || !s.starts_with('0'))
    };
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    v.len() <= 64
        && parts.len() == 3
        && parts.iter().all(|p| num(p))
        && pre.is_none_or(|p| {
            p.split('.').all(|id| {
                !id.is_empty()
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    && (!id.bytes().all(|b| b.is_ascii_digit()) || num(id))
            })
        })
}

/// The manifest's own shape (the paths are checked against a home apart).
pub fn check(m: &Manifest) -> Result<(), String> {
    if !skills::valid_name(&m.name) {
        return Err(
            "name: lowercase letters, digits and single hyphens, at most 64 (like time)".into(),
        );
    }
    let dl = m.description.chars().count();
    if !(skills::MIN_DESCRIPTION..=skills::MAX_DESCRIPTION).contains(&dl)
        || m.description.chars().any(skills::hidden)
        || m.description.contains('\n')
    {
        return Err(format!(
            "description: one line of {} to {} characters that says what it is for",
            skills::MIN_DESCRIPTION,
            skills::MAX_DESCRIPTION
        ));
    }
    if let Some(r) = &m.remote {
        return remote::check(m, r);
    }
    if !valid_package(&m.package) {
        return Err(format!(
            "package: {:?} is not an npm package name (lowercase, like mcp-server-time or @scope/server-name; no URL, git source, path or tag)",
            one_line(&m.package)
        ));
    }
    if !exact_version(&m.version) {
        return Err(format!(
            "version: {:?} is not an exact version (like 1.2.3, never a range, a tag or latest)",
            one_line(&m.version)
        ));
    }
    check_settings(m)?;
    // Node does not start in less.
    if m.limits.memory_mb < MIN_MEMORY_MB {
        return Err(format!(
            "limits: memory_mb at least {MIN_MEMORY_MB} (Node needs it)"
        ));
    }
    // `"*"`'s own rule is `any_host_refused`, with the paths (`check_paths`).
    let any = m.network.iter().any(|h| h == ANY_HOST);
    services::check_grants(
        if any { &[] } else { &m.network },
        &m.secrets,
        m.writes.len().max(m.reads.len()),
        m.limits,
        MAX_LIMITS,
    )
}

/// `args` and `env`: few, short, one line each, no hidden character; the variables' names by the
/// secrets' rules, never Node's own (`NODE_*`: options, CA files, TLS checks), and never a
/// secret's. Text shaped like a secret is refused with the whole manifest (`mcp_propose`).
fn check_settings(m: &Manifest) -> Result<(), String> {
    let plain = |t: &str, max: usize| {
        t.chars().count() <= max && !t.chars().any(|c| c.is_control() || skills::hidden(c))
    };
    if m.args.len() > MAX_ARGS_N || m.args.iter().any(|a| a.is_empty() || !plain(a, MAX_ARG)) {
        return Err(format!(
            "args: at most {MAX_ARGS_N}, each one line of 1 to {MAX_ARG} characters (never a secret: declare it in secrets)"
        ));
    }
    if m.env.len() > MAX_ENV_N {
        return Err(format!("env: at most {MAX_ENV_N} settings"));
    }
    for (k, v) in &m.env {
        if !services::valid_env(k)
            || k.starts_with("NODE_")
            || m.secrets.iter().any(|s| s.env == *k)
        {
            return Err(format!(
                "env: {:?} must be UPPER_CASE, not one the shell, Node or Clio sets (PATH, HOME, LD_*, NODE_*, *_PROXY, CLIO_*...) and not a secret's",
                one_line(k)
            ));
        }
        if !plain(v, MAX_ENV_VALUE) {
            return Err(format!(
                "env: {:?} is one line of at most {MAX_ENV_VALUE} characters (never a secret: declare it in secrets)",
                one_line(k)
            ));
        }
    }
    Ok(())
}

/// Why a server's declared read is refused, if it is: Clio's own Chromium of the catalog's
/// revision (`catalog::browser_dir`, beside `root`) may be read, before it is downloaded too (the
/// install fetches it); anything else by the services' rule.
pub fn read_refused(p: &str, home: &Path, control: &[PathBuf], root: &Path) -> Option<String> {
    if Path::new(p) == crate::catalog::browser_dir(root) {
        return None;
    }
    services::read_refused(p, home, control)
}

/// Why a server that reaches any public site is refused, if it is: it holds no secret, writes
/// nothing and reads nothing but Clio's browser (beside `root`): it has nothing to take there.
pub fn any_host_refused(
    network: &[String],
    secrets: &[SecretUse],
    reads: &[String],
    writes: &[String],
    root: &Path,
) -> Option<String> {
    let browser = crate::catalog::browser_dir(root);
    (network.iter().any(|h| h == ANY_HOST)
        && (network.len() > 1
            || !secrets.is_empty()
            || !writes.is_empty()
            || reads.iter().any(|r| Path::new(r) != browser)))
        .then(|| {
            format!(
                "a server that reaches any public site ({ANY_HOST:?}) stands alone in network, holds no secret, writes nothing and reads nothing but Clio's browser: name its hosts instead"
            )
        })
}

/// The manifest's paths against the home: its writes and reads by their rules, and the rule of a
/// server that reaches any public site. `root`: `<data>/mcp`.
pub fn check_paths(
    m: &Manifest,
    home: &Path,
    control: &[PathBuf],
    root: &Path,
) -> Result<(), String> {
    if let Some(why) = m
        .writes
        .iter()
        .find_map(|w| services::write_refused(w, home, control))
    {
        return Err(format!("writes: {why}"));
    }
    if let Some(why) = m
        .reads
        .iter()
        .find_map(|r| read_refused(r, home, control, root))
    {
        return Err(format!("reads: {why}"));
    }
    match any_host_refused(&m.network, &m.secrets, &m.reads, &m.writes, root) {
        Some(why) => Err(format!("network: {why}")),
        None => Ok(()),
    }
}

/// What `mcp_propose` and the person's `clio mcp add` do alike before a server is set aside: the
/// manifest's shape and paths, that its name is no other package's server and that it is not
/// exactly what is installed, `brake` (counted before npm runs), and npm's facts (the catalog's
/// integrity, when it is exactly a catalog entry). The pending item's arguments.
pub fn proposal(
    port: &dyn McpPort,
    m: &Manifest,
    (home, control): (&Path, &[PathBuf]),
    clean: &dyn Fn(&str) -> String,
    brake: &dyn Fn() -> Result<(), String>,
) -> Result<Value, String> {
    check(m)?;
    let root = port.root();
    check_paths(m, home, control, &root)?;
    let now = current_manifest(&root, &m.name);
    let installed = load_state(&root, &m.name).map(|s| s.package);
    // Installed under this name as another catalog entry (even behind its version), found by its
    // package, and this proposal is something else: an old `notion` is `notion-local`. An
    // update of that same package goes on.
    if let Some(e) = now
        .as_ref()
        .filter(|n| n.identity() != m.identity())
        .and_then(|n| crate::catalog::for_installed(n, &root))
        && let Some(c) = crate::catalog::under(&m.name)
            .into_iter()
            .find(|c| c.package == e.package)
            .filter(|c| c.name != m.name)
    {
        return Err(format!(
            "«{}» is installed already, as Clio's catalog server {} ({}): nothing was proposed; it is the one to use (mcp_tools lists it while it is on)",
            m.name, c.name, c.title.en
        ));
    }
    if let Some(other) = now
        .as_ref()
        .map(|n| n.identity().to_owned())
        .or(installed)
        .filter(|p| p != m.identity())
    {
        return Err(format!(
            "that name is the server {other}; choose another name or remove it first"
        ));
    }
    // The same package and version with other hosts, secrets, paths or settings is a new
    // proposal; exactly the same one is not.
    if now.as_ref() == Some(m) {
        return Err(format!(
            "«{}» is installed at {} already, exactly so: the person turns it on with /mcp",
            m.name,
            m.source()
        ));
    }
    brake()?;
    if m.remote.is_some() {
        return remote::proposal(port, m, now.as_ref());
    }
    let facts = port
        .npm_view(&m.name, &m.package, &m.version)
        .and_then(|v| npm_facts(&v, &m.package, &m.version, clean))?;
    let catalog = crate::catalog::of(m, &root);
    if let Some(e) = &catalog
        && facts["integrity"] != e.integrity.as_str()
    {
        return Err(format!(
            "the registry's integrity of {}@{} is not the one Clio's catalog pins: nothing was proposed",
            m.package, m.version
        ));
    }
    let manifest = compose(m);
    Ok(json!({
        // Exactly a catalog entry (the box names the tools it frees).
        "catalog": catalog.map(|e| e.name),
        "name": m.name,
        "description": m.description,
        "skill_md": manifest,
        "files": [],
        "sha256": skills::digest(&manifest, &[]),
        "update": now.is_some(),
        "npm": facts,
    }))
}

/// The manifest holds nothing shaped like a secret and no hidden character, by `try_clean` (the
/// vault's filter; `None`: it could not filter): a server's secrets come from the vault by name,
/// and a key is typed by the person, never written in the manifest. The model's proposal and the
/// person's alike.
pub fn secret_free(m: &Manifest, try_clean: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
    let manifest = compose(m);
    match try_clean(&manifest) {
        None => Err("the vault could not filter the text".into()),
        Some(c) if c != manifest || count_masks(&c) > count_masks(&manifest) => Err(
            "it holds something shaped like a secret, or a hidden character: a server's secrets come from the vault by name (declare them in secrets)".into(),
        ),
        Some(_) => Ok(()),
    }
}

/// The manifest's text: what is shown, approved, hashed and installed.
pub fn compose(m: &Manifest) -> String {
    format!("{}\n", serde_json::to_string_pretty(m).unwrap_or_default())
}

/// A stored manifest: one `compose` wrote, of this name, that checks.
pub fn check_stored(
    name: &str,
    manifest: &str,
    files: &[skills::SkillFile],
) -> Result<Manifest, String> {
    let m: Manifest =
        serde_json::from_str(manifest).map_err(|e| format!("{MANIFEST} does not read: {e}"))?;
    if m.name != name || compose(&m) != manifest || !files.is_empty() {
        return Err(format!(
            "{MANIFEST} is not what Clio wrote for «{}»",
            one_line(name)
        ));
    }
    check(&m)?;
    Ok(m)
}

/// A call's time limit, in seconds: a remote server's is the most a call may have, whatever its
/// manifest says (servers added before kept 60); a local server's is its manifest's.
pub fn call_seconds(m: &Manifest) -> u64 {
    if m.remote.is_some() {
        MAX_LIMITS.seconds
    } else {
        m.limits.seconds
    }
}

/// The manifest the model's arguments describe (not checked yet).
pub fn manifest_of(args: &Map<String, Value>) -> Result<Manifest, String> {
    let s = |k: &str| {
        args.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    Ok(Manifest {
        name: s("name"),
        description: s("description"),
        package: s("package"),
        version: s("version"),
        args: services::strings(args.get("args"), "args")?,
        env: match args.get("env") {
            None | Some(Value::Null) => BTreeMap::new(),
            Some(Value::Object(o)) => o
                .iter()
                .map(|(k, v)| {
                    v.as_str()
                        .map(|v| (k.clone(), v.to_owned()))
                        .ok_or_else(|| "env: an object of text values".to_owned())
                })
                .collect::<Result<_, _>>()?,
            Some(_) => return Err("env: an object of text values".into()),
        },
        network: services::strings(args.get("network"), "network")?,
        secrets: services::secrets_of(args.get("secrets"))?,
        reads: services::strings(args.get("reads"), "reads")?,
        writes: services::strings(args.get("writes"), "writes")?,
        limits: services::limits_of(args.get("limits"), DEFAULT_LIMITS)?,
        remote: None,
    })
}

/// What is shown of npm's facts (`npm view <package>@<version> <NPM_FIELDS> --json`: an object
/// whose `dist` fields come as `"dist.integrity"`, maintainers as `"name <email>"`): outside text,
/// each string cleaned by `clean` and cut, people by name only, the maintainers capped, the
/// package's own `license` cut to 40. `Err` when it is not the asked version or has no integrity.
pub fn npm_facts(
    v: &Value,
    package: &str,
    version: &str,
    clean: &dyn Fn(&str) -> String,
) -> Result<Value, String> {
    // `npm view` of several versions answers a list: the asked one only.
    let v = match v {
        Value::Array(a) => a
            .iter()
            .find(|x| x["version"] == version)
            .unwrap_or(&Value::Null),
        v => v,
    };
    if v["name"] != package || v["version"] != version {
        return Err(format!(
            "the registry has no {package}@{version} (check the name and that the version exists)"
        ));
    }
    let cut = |s: &str, max: usize| -> String { clean(s).chars().take(max).collect() };
    let text = |x: &Value, key: &str| -> String {
        match x {
            Value::String(s) => cut(s, MAX_FACT),
            Value::Object(o) => o
                .get(key)
                .and_then(Value::as_str)
                .map(|s| cut(s, MAX_FACT))
                .unwrap_or_default(),
            _ => String::new(),
        }
    };
    // A person: `name <email> (url)` or `{name, email}`; the name only.
    let person = |x: &Value| -> String {
        let t = text(x, "name");
        t.split(['<', '(']).next().unwrap_or("").trim().to_owned()
    };
    let integrity = v
        .get("dist.integrity")
        .unwrap_or(&v["dist"]["integrity"])
        .as_str()
        .unwrap_or("");
    if !integrity.starts_with("sha512-")
        || !integrity[7..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    {
        return Err(format!(
            "the registry gave no sha512 integrity for {package}@{version}: it is not installed"
        ));
    }
    let maintainers: Vec<String> = match &v["maintainers"] {
        Value::Array(a) => a.iter().map(person).filter(|s| !s.is_empty()).collect(),
        x => Some(person(x))
            .filter(|s| !s.is_empty())
            .into_iter()
            .collect(),
    };
    Ok(json!({
        "publisher": person(&v["_npmUser"]),
        "maintainers": maintainers.iter().take(MAX_MAINTAINERS).collect::<Vec<_>>(),
        "more_maintainers": maintainers.len().saturating_sub(MAX_MAINTAINERS),
        "integrity": integrity,
        "dependencies": v["dependencies"].as_object().map_or(0, Map::len),
        "license": cut(&text(&v["license"], "type"), MAX_LICENSE),
        "repository": text(&v["repository"], "url"),
        "deprecated": text(&v["deprecated"], ""),
    }))
}

// ---- the folder ------------------------------------------------------------------------------

/// The person's `clio` and the tool host change a server's files one at a time (`<mcp>/.lock`,
/// the lock `skills::lock_in` takes for this folder too).
pub fn lock_root(root: &Path) -> Result<fs::File, String> {
    private_dir(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let p = root.join(".lock");
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&p)
        .map_err(|e| format!("{}: {e}", p.display()))?;
    rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(f)
}

/// One npm at a time on the machine (`<mcp>/npm.lock`): `wait` for it (an install, the person's),
/// or `None` at once when another npm runs (a proposal: the model's, within its tool's time).
pub fn lock_npm(root: &Path, wait: bool) -> Result<Option<fs::File>, String> {
    private_dir(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let p = root.join("npm.lock");
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&p)
        .map_err(|e| format!("{}: {e}", p.display()))?;
    if !wait {
        // Not fooled by a copy a child of this process holds for an instant (`locks`).
        return Ok(crate::locks::try_lock(&f, false, crate::locks::INSTANT).then_some(f));
    }
    match rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive) {
        Ok(()) => Ok(Some(f)),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

fn write_json(p: &Path, v: &impl Serialize) -> Result<(), String> {
    let e = |x: std::io::Error| format!("{}: {x}", p.display());
    if let Some(d) = p.parent() {
        private_dir(d).map_err(e)?;
    }
    let tmp = p.with_extension("json.tmp");
    let body = serde_json::to_vec_pretty(v).map_err(|x| x.to_string())?;
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(&body))
        .and_then(|()| fs::rename(&tmp, p))
        .map_err(e)
}

fn state_path(root: &Path, name: &str) -> PathBuf {
    root.join("state").join(format!("{name}.json"))
}

pub fn load_state(root: &Path, name: &str) -> Option<State> {
    if !skills::valid_name(name) {
        return None;
    }
    serde_json::from_str(&fs::read_to_string(state_path(root, name)).ok()?).ok()
}

/// Written whole; the caller holds `lock_root`.
pub fn save_state(root: &Path, s: &State) -> Result<(), String> {
    write_json(&state_path(root, &s.name), s)
}

/// `<mcp>/records/<name>.json` (the person's `clio` writes it), if registered.
pub fn record(root: &Path, name: &str) -> Option<Value> {
    if !skills::valid_name(name) {
        return None;
    }
    serde_json::from_str(
        &fs::read_to_string(root.join("records").join(format!("{name}.json"))).ok()?,
    )
    .ok()
}

/// The approved manifest of `name`'s current version.
pub fn current_manifest(root: &Path, name: &str) -> Option<Manifest> {
    let rec = record(root, name)?;
    let n = rec["current"].as_u64()?;
    let t = fs::read_to_string(
        root.join("versions")
            .join(name)
            .join(n.to_string())
            .join(MANIFEST),
    )
    .ok()?;
    check_stored(name, &t, &[]).ok()
}

/// Whether `name` may start: on, and its tools confirmed.
pub fn is_on(root: &Path, name: &str) -> bool {
    record(root, name).is_some_and(|r| r["enabled"] == Value::Bool(true))
        && load_state(root, name).is_some_and(|s| s.confirmed)
}

/// Tool `tool` of server `m` (installed under `root`) only reads: not changed since the person
/// confirmed it, not set to ask by the person (`Mode::Free`), and the server says so
/// (`read_only`) or Clio's catalog does (`modes`, `catalog::installed_reads`).
pub fn reads(root: &Path, m: &Manifest, tool: &Tool) -> bool {
    !tool.flagged
        && tool.mode == Mode::Free
        && (tool.read_only
            || crate::catalog::installed_reads(m, root)
                .is_some_and(|e| e.modes.contains(&tool.name)))
}

/// Every entry of an agent service's `web` is one tool (`server.tool`, never `server.*`) of a
/// server that is on and reads and writes none of the person's files (no `reads`, no `writes`),
/// and that tool reads (`reads`).
pub fn web_reads_only(root: &Path, web: &[String]) -> bool {
    web.iter().all(|w| {
        let Some((server, name)) = w.split_once('.') else {
            return false;
        };
        name != "*"
            && is_on(root, server)
            && current_manifest(root, server)
                .zip(load_state(root, server))
                // A server that reads or writes files of the person's reaches them (S-78).
                .filter(|(m, _)| m.reads.is_empty() && m.writes.is_empty())
                .is_some_and(|(m, s)| s.tools.iter().any(|t| t.name == name && reads(root, &m, t)))
    })
}

/// Every registered server's name, sorted.
pub fn names(root: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(root.join("records"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_str()?.strip_suffix(".json")?.to_owned();
            skills::valid_name(&n).then_some(n)
        })
        .collect();
    v.sort();
    v
}

pub fn events(root: &Path, name: &str) -> Vec<Event> {
    fs::read_to_string(root.join("logs").join(format!("{name}.json")))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// `s` cleaned, on one line, its last `max` characters (`from_end`) or its first.
fn flat(s: &str, max: usize, from_end: bool) -> String {
    let flat: String = sanitize(s)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let n = flat.chars().count();
    let kept: String = if from_end {
        flat.chars().skip(n.saturating_sub(max)).collect()
    } else {
        flat.chars().take(max).collect()
    };
    kept.trim().to_owned()
}

/// One line in `name`'s log (the last 50 are kept), its `why` cleaned and cut. Best effort.
pub fn log_event(root: &Path, name: &str, what: &str, outcome: &str, why: &str) {
    log_line(root, name, what, outcome, one_line(&sanitize(why)));
}

fn log_line(root: &Path, name: &str, what: &str, outcome: &str, why: String) {
    if !skills::valid_name(name) {
        return;
    }
    let Ok(_l) = lock_root(root) else { return };
    let mut all = events(root, name);
    all.push(Event {
        at_ms: now_ms(),
        what: what.into(),
        outcome: outcome.into(),
        why,
    });
    let keep = all.len().saturating_sub(KEPT_EVENTS);
    all.drain(..keep);
    if let Err(e) = write_json(&root.join("logs").join(format!("{name}.json")), &all) {
        eprintln!("clio-toolhost: a server's log lost a line: {e}");
    }
}

/// The tools a start found, against the stored ones: one whose description or schema changed, or
/// a new one, is `ask` and flagged; the others keep their mode and flag. Gone ones are dropped.
pub fn observe(stored: &[Tool], seen: Vec<Tool>) -> Vec<Tool> {
    seen.into_iter()
        .map(|mut t| {
            match stored.iter().find(|s| s.name == t.name) {
                Some(s) if s.description == t.description && s.schema == t.schema => {
                    t.mode = s.mode;
                    t.flagged = s.flagged;
                }
                _ => {
                    t.mode = Mode::Ask;
                    t.flagged = true;
                }
            }
            t
        })
        .collect()
}

/// The digest of a tool list as the person is shown it to confirm (names, descriptions, schemas,
/// modes, flags): confirming is refused if the stored list is no longer this.
pub fn tools_digest(tools: &[Tool]) -> String {
    skills::digest(&serde_json::to_string(tools).unwrap_or_default(), &[])
}

/// The modes a first probe gives, and the catalog's `rules` on each tool. For a catalog entry
/// that names the tools that read (`also`) the catalog decides: only those start `free`, whatever
/// a server says of its own (a tool Google renames asks); else `free` where the server says the
/// tool only reads. A tool for the person (`rules`) is never `free`; every other, `ask`.
pub fn first_modes(
    seen: Vec<Tool>,
    also: &[String],
    rules: &BTreeMap<String, crate::catalog::ToolRule>,
) -> Vec<Tool> {
    with_rules(seen, rules)
        .into_iter()
        .map(|mut t| {
            let reads = if also.is_empty() {
                t.read_only
            } else {
                also.contains(&t.name)
            };
            t.mode = if reads && !t.person {
                Mode::Free
            } else {
                Mode::Ask
            };
            t.flagged = false;
            t
        })
        .collect()
}

/// `tools` with the catalog's rule on each (`rules` by tool name; none for the others, so a rule
/// the catalog dropped goes too). A tool for the person is `ask` whatever mode it had.
pub fn with_rules(
    tools: Vec<Tool>,
    rules: &BTreeMap<String, crate::catalog::ToolRule>,
) -> Vec<Tool> {
    tools
        .into_iter()
        .map(|mut t| {
            let r = rules.get(&t.name).cloned().unwrap_or_default();
            (t.forbid_args, t.require_args, t.person) = (r.forbid_args, r.require_args, r.person);
            if t.person {
                t.mode = Mode::Ask;
            }
            t
        })
        .collect()
}

/// The rules of the catalog entry of server `m` (`catalog::rules_for`: a profile's server too), or
/// none.
fn catalog_rules(root: &Path, m: &Manifest) -> BTreeMap<String, crate::catalog::ToolRule> {
    crate::catalog::rules_for(m, root)
        .map(|e| e.rules)
        .unwrap_or_default()
}

/// The tools a first look of `m`, whose tarball is `integrity` (a remote server's: empty), saves:
/// their first modes, with what the catalog says reads in it (`catalog::reads_for`) and its rules.
pub fn first_look(root: &Path, m: &Manifest, integrity: &str, seen: Vec<Tool>) -> Vec<Tool> {
    let modes = crate::catalog::reads_for(m, integrity, root).map(|e| e.modes);
    first_modes(seen, &modes.unwrap_or_default(), &catalog_rules(root, m))
}

/// The tools a later look of `m` finds, against the stored ones (`observe`), with the entry's
/// rules (`first_look`): what a new version of Clio's catalog says arrives without a question.
pub fn next_look(root: &Path, m: &Manifest, stored: &[Tool], seen: Vec<Tool>) -> Vec<Tool> {
    with_rules(observe(stored, seen), &catalog_rules(root, m))
}

/// The tools a start of installed server `server` found, against the stored ones: `next_look`
/// with its approved manifest (the catalog's rules, a profile's too), else `observe`.
pub fn observe_for(root: &Path, server: &str, stored: &[Tool], seen: Vec<Tool>) -> Vec<Tool> {
    match current_manifest(root, server) {
        Some(m) => next_look(root, &m, stored, seen),
        None => observe(stored, seen),
    }
}

/// An argument key as a server may read it: no case, no `_` or `-` (Google's servers take
/// `attendee_emails` for `attendeeEmails`).
fn key_form(k: &str) -> String {
    k.chars()
        .filter(|c| !matches!(c, '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

/// S-84: some key of `keys` (in any spelling, `key_form`) names something at any depth of `v`:
/// its value is not null, `false`, `""`, `[]` or `"none"` (any case).
pub fn names_key(v: &Value, keys: &[String]) -> bool {
    let empty = |x: &Value| match x {
        Value::Null | Value::Bool(false) => true,
        Value::String(s) => s.is_empty() || s.eq_ignore_ascii_case("none"),
        Value::Array(a) => a.is_empty(),
        _ => false,
    };
    match v {
        Value::Object(o) => o.iter().any(|(k, x)| {
            (keys.iter().any(|f| key_form(f) == key_form(k)) && !empty(x)) || names_key(x, keys)
        }),
        Value::Array(a) => a.iter().any(|x| names_key(x, keys)),
        _ => false,
    }
}

/// S-84: each key of `req` is given at the top of `v` with its value (any case), and every
/// spelling of it there (`key_form`) says the same: a server may read either.
fn requires_met(v: &Value, req: &BTreeMap<String, String>) -> bool {
    req.iter().all(|(k, want)| {
        let given: Vec<&Value> = v
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(g, _)| key_form(g) == key_form(k))
            .map(|(_, x)| x)
            .collect();
        !given.is_empty()
            && given
                .iter()
                .all(|x| x.as_str().is_some_and(|x| x.eq_ignore_ascii_case(want)))
    })
}

/// S-84: why a call of `t` (its rules applied, `ruled_now`) with `arguments` is the person's
/// alone, whatever bypass or a window would do: a tool for the person, an unlisted one that waits
/// (`unlisted`), or a call that reaches other people. `None`: no rule keeps it.
fn persons(t: &Tool, unlisted: bool, arguments: &Value) -> Option<&'static str> {
    if t.person {
        Some(crate::grant::PERSON_TOOL)
    } else if unlisted {
        Some(crate::grant::UNLISTED_KEPT)
    } else if names_key(arguments, &t.forbid_args) || !requires_met(arguments, &t.require_args) {
        Some(ASK_ARGS)
    } else {
        None
    }
}

/// S-84: why `mcp_call` item `p`, as Clio's catalog says now, is the person's alone (`persons`;
/// an unlisted tool's item waited, so it is kept). An item set aside before a rule existed keeps
/// the weaker reason it was stored with: bypass and a window ask this before answering it.
pub fn kept_now(root: &Path, p: &crate::pending::Pending) -> Option<&'static str> {
    if p.tool != "mcp_call" {
        return None;
    }
    let server = p.args["server"].as_str()?;
    let t = Tool {
        name: p.args["tool"].as_str()?.to_owned(),
        ..Default::default()
    };
    let (t, unlisted) = ruled_now(root, server, &t);
    persons(&t, unlisted, &p.args["arguments"])
}

/// Tool `tool` of installed server `server` as stored (its mode and flag), with the rules Clio's
/// catalog gives it now and whether the catalog leaves it unlisted (`ruled_now`); `None`: no such
/// server or tool.
pub fn tool_now(root: &Path, server: &str, tool: &str) -> Option<(Tool, bool)> {
    let st = load_state(root, server)?;
    let t = st.tools.iter().find(|t| t.name == tool)?;
    Some(ruled_now(root, server, t))
}

/// Tool `t` of installed server `server` with the rules Clio's catalog gives it now
/// (`catalog::rules_for`, a profile's too): a list stored before a rule existed is tightened at
/// the call, not only at the server's next start. `true` too when the entry is ruled
/// (`Entry::ruled`) and names the tool neither in `modes` nor in `rules`: it may be a sender
/// Google renamed or added, or a writer into someone else's file.
fn ruled_now(root: &Path, server: &str, t: &Tool) -> (Tool, bool) {
    match current_manifest(root, server).and_then(|m| crate::catalog::rules_for(&m, root)) {
        Some(e) => {
            let unlisted =
                e.ruled() && !e.modes.contains(&t.name) && !e.rules.contains_key(&t.name);
            let ruled = with_rules(vec![t.clone()], &e.rules).into_iter().next();
            (ruled.unwrap_or_else(|| t.clone()), unlisted)
        }
        None => (t.clone(), false),
    }
}

/// `server · tool {arguments}`: what a call set aside shows, and must still say when approved.
pub fn call_text(server: &str, tool: &str, arguments: &Value) -> String {
    format!(
        "MCP server «{server}», tool «{tool}», arguments {}",
        serde_json::to_string(arguments).unwrap_or_default()
    )
}

/// A small check of `arguments` against a tool's input schema: an object, no larger than
/// `MAX_ARGS`, every required field there, each top-level field of the type the schema gives,
/// and no other field when the schema says so.
pub fn check_arguments(schema: &Value, arguments: &Value) -> Result<(), String> {
    let Some(a) = arguments.as_object() else {
        return Err("arguments: a JSON object".into());
    };
    if serde_json::to_string(arguments).map_or(usize::MAX, |s| s.len()) > MAX_ARGS {
        return Err(format!("arguments: at most {MAX_ARGS} bytes as JSON"));
    }
    for r in schema["required"].as_array().into_iter().flatten() {
        if let Some(r) = r.as_str()
            && !a.contains_key(r)
        {
            return Err(format!("arguments: {:?} is required", one_line(r)));
        }
    }
    let props = schema["properties"].as_object();
    for (k, v) in a {
        let Some(p) = props.and_then(|p| p.get(k)) else {
            if schema["additionalProperties"] == Value::Bool(false) {
                return Err(format!(
                    "arguments: {:?} is not one of the tool's",
                    one_line(k)
                ));
            }
            continue;
        };
        let types: Vec<&str> = match &p["type"] {
            Value::String(t) => vec![t.as_str()],
            Value::Array(t) => t.iter().filter_map(Value::as_str).collect(),
            _ => continue,
        };
        let fits = |t: &str| match t {
            "string" => v.is_string(),
            "integer" => v.is_i64() || v.is_u64(),
            "number" => v.is_number(),
            "boolean" => v.is_boolean(),
            "object" => v.is_object(),
            "array" => v.is_array(),
            "null" => v.is_null(),
            _ => true,
        };
        if !types.iter().any(|t| fits(t)) {
            return Err(format!(
                "arguments: {:?} must be {}",
                one_line(k),
                types.join(" or ")
            ));
        }
    }
    Ok(())
}

// ---- a failed call's words ---------------------------------------------------------------------

/// Where a call was when it failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Waiting for another call of the same server.
    Waiting,
    /// Starting the server's copy.
    Starting,
    /// The request was written to the copy.
    Handed,
    /// Clio's bridge said the request left.
    Sent,
    /// Clio's bridge said the answer began.
    Answering,
}

/// What ended a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    /// No answer within the call's window, of so many seconds.
    Limit(u64),
    /// Another call held the server for the whole window.
    Busy(u64),
    /// The copy did not start, and Clio's reason.
    NoStart(String),
    /// The port refused to start a copy (nothing was started), and its reason.
    Refused(String),
    /// The process ended.
    Exit(std::process::ExitStatus),
    /// The server answered an error: its text, not cleaned yet.
    Error(String),
    /// The server broke the protocol (Clio's phrase).
    Broke(String),
}

/// A failed call, for `told`.
#[derive(Clone, Debug)]
pub struct Failure {
    pub server: String,
    pub tool: String,
    pub secs: u64,
    pub ended: Ended,
    pub phase: Phase,
    pub remote: bool,
    /// The copy is Clio's bridge and says when a request leaves (`Server::stages`): at `Handed`,
    /// it had not sent the request.
    pub stages: bool,
}

/// Today's phrases, for the start path (`Server::start`).
impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Limit(_) => f.write_str("it did not answer within its time limit"),
            Self::Busy(_) => f.write_str("it was busy with another call for its whole time limit"),
            Self::NoStart(w) | Self::Refused(w) | Self::Broke(w) => f.write_str(w),
            Self::Exit(c) => write!(f, "it ended ({c})"),
            Self::Error(t) => write!(f, "it answered with an error: {}", one_line(&sanitize(t))),
        }
    }
}

/// How a process ended, in a few words: `exit code 3`, `signal 9`.
fn exit_words(c: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (c.code(), c.signal()) {
        (Some(n), _) => format!("exit code {n}"),
        (None, Some(n)) => format!("signal {n}"),
        _ => c.to_string(),
    }
}

/// What ended a call, in Clio's words (the server's own text is not in them).
fn what(e: &Ended, server: &str) -> String {
    use std::os::unix::process::ExitStatusExt;
    match e {
        Ended::Limit(n) => format!("no answer within its {n} s limit"),
        Ended::Busy(n) => format!("another call of «{server}» held it for the whole {n} s"),
        Ended::NoStart(w) | Ended::Refused(w) => format!("it did not start ({w})"),
        // A server runs in a bwrap jail, which reports a process inside it ended by signal n as
        // exit code 128 + n, and its own exit code as it is: a code says what happened, a signal
        // only maybe. Which of Clio's limits kills depends on the launcher (per process: the
        // processor time; in a scope: the memory), so the words name none. Only the jail's own
        // process ends by a signal, and nothing inside the jail can reach it.
        Ended::Exit(c) => match (c.code(), c.signal()) {
            (Some(n @ 129..=192), _) => {
                let how = match n {
                    137 => {
                        ", the way one of Clio's limits on the server or a kill from outside Clio ends a process"
                    }
                    133 => ", the way Node ends on some fatal errors, such as being refused memory",
                    _ => "",
                };
                let by = match n {
                    137 => "killed (signal 9)".to_owned(),
                    _ => format!("ended by signal {}", n - 128),
                };
                format!(
                    "its process ended (exit code {n}): a jail reports a process {by} with this code{how}, and a program can also return it by itself"
                )
            }
            (_, Some(n)) => {
                format!("the process of its jail was killed (signal {n}) from outside the jail")
            }
            _ => format!("its process ended ({})", exit_words(*c)),
        },
        Ended::Error(_) => "it answered an error".into(),
        Ended::Broke(p) => p.clone(),
    }
}

/// A failed call in Clio's fixed words: what ended it, after how long, whether the request was
/// sent, and what Clio did. A server's error text comes last, cleaned, one line, cut, and marked
/// as its own: nothing it says can stand where Clio's words are.
pub fn told(f: &Failure) -> String {
    let stopped = f.ended == Ended::Broke(STOPPED.into());
    // The bridge said no `sent`, and what it wrote was read up to the failure (not so when it
    // broke the protocol).
    let unsent = f.phase == Phase::Handed && f.stages && !matches!(f.ended, Ended::Broke(_));
    let not_sent = matches!(f.phase, Phase::Waiting | Phase::Starting) || unsent;
    let sent = match f.phase {
        Phase::Waiting | Phase::Starting => "The request was not sent.",
        // Its input closed: the request may not have been written, or not read whole.
        Phase::Handed if stopped => "Clio cannot tell whether it read the request.",
        Phase::Handed if unsent => "Clio's bridge had not sent the request.",
        // A bridge that cannot say whether it sent the request: no claim either way.
        Phase::Handed if f.remote => "The request was handed to Clio's bridge.",
        Phase::Handed => "The request was handed to it.",
        Phase::Sent => "The request was sent and the server had not answered.",
        Phase::Answering => "The server had begun to answer.",
    };
    // Nothing was started: no copy to stop.
    let done = if matches!(f.ended, Ended::Busy(_) | Ended::Refused(_)) {
        "It did not run."
    } else if not_sent {
        "Clio stopped it; the next call starts it again. It did not run."
    } else {
        "Clio stopped it; the next call starts it again. Clio did not repeat it: it may have run."
    };
    let theirs = match &f.ended {
        Ended::Error(t) => format!(" Its error: {}", flat(t.trim(), MAX_REASON, false)),
        _ => String::new(),
    };
    format!(
        "«{}» {} failed after {} s: {}. {sent} {done}{theirs}",
        f.server,
        f.tool,
        f.secs,
        what(&f.ended, &f.server)
    )
}

// ---- the client ------------------------------------------------------------------------------

enum Msg {
    Line(Vec<u8>),
    TooLong,
    End,
}

/// A running server and the client's side of its pipes. Dropped, it is killed.
pub struct Server {
    child: Child,
    _keep: Option<Box<dyn Send>>,
    pub scrub: Scrubber,
    tx: Sender<Vec<u8>>,
    rx: Receiver<Msg>,
    stderr: Arc<Mutex<Vec<u8>>>,
    /// The thread that keeps `stderr`: finished once the error stream closed.
    tail_thread: std::thread::JoinHandle<()>,
    next: u64,
    pub last_use: Instant,
    /// What `tools/list` gave at its start (cleaned, capped; modes not set).
    pub tools: Vec<Tool>,
    /// The last request's answer was Clio's bridge's unauthorized error (`BRIDGE_UNAUTHORIZED`).
    refused: bool,
    /// A remote server's copy: Clio's bridge (set by `mcp_try`). Only its notifications of a
    /// call's stage are read; a local server's are dropped.
    pub(crate) bridge: bool,
    /// The bridge declared, at its start, that it says a call's stages; cleared when Clio can no
    /// longer tell (its output was not read to its end).
    stages: bool,
    /// Where the last request is: `Handed`, or what the bridge said of it.
    phase: Phase,
}

/// Clio's bridge's notification of a call's stage (`{"stage": "sent" | "answering"}`), and the
/// capability with which it declares it says them.
const STAGE: &str = "notifications/clio/stage";
const STAGE_CAPABILITY: &str = "clio/stage";

/// How much of a server's error stream is kept: well over 4 bytes for each character of the
/// longest tail shown (1000).
const TAIL_KEPT: usize = 8192;

/// A server whose input closed: said as it is, since Clio cannot tell how much it read.
const STOPPED: &str = "the server stopped reading";

/// Clio's bridge's answer when a remote server refused its credential to a request's first HTTP
/// request (nothing of it ran): its code and words. A server's own error never comes out of the
/// bridge with this code.
const BRIDGE_UNAUTHORIZED: (i64, &str) = (-32001, "clio-bridge: unauthorized");

impl Drop for Server {
    fn drop(&mut self) {
        self.kill();
    }
}

fn read_lines(out: ChildStdout, tx: SyncSender<Msg>) {
    let mut r = BufReader::new(out);
    let mut line = Vec::new();
    loop {
        let buf = match r.fill_buf() {
            Ok([]) | Err(_) => {
                let _ = tx.send(Msg::End);
                return;
            }
            Ok(b) => b,
        };
        let (take, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        line.extend_from_slice(&buf[..take]);
        r.consume(take);
        if line.len() > MAX_LINE {
            let _ = tx.send(Msg::TooLong);
            return;
        }
        if done && tx.send(Msg::Line(std::mem::take(&mut line))).is_err() {
            return;
        }
    }
}

fn keep_tail(mut err: ChildStderr, tail: Arc<Mutex<Vec<u8>>>) {
    let mut buf = [0u8; 4096];
    while let Ok(n) = err.read(&mut buf) {
        if n == 0 {
            return;
        }
        let mut t = lock(&tail);
        t.extend_from_slice(&buf[..n]);
        let cut = t.len().saturating_sub(TAIL_KEPT);
        t.drain(..cut);
    }
}

impl Server {
    /// Takes the process, says `initialize` and `notifications/initialized`, and lists its tools,
    /// all within `limit`. Any failure kills it.
    pub fn start(p: Proc, limit: Duration) -> Result<Self, String> {
        let mut s = Self::spawn(p)?;
        match s.handshake(Instant::now() + limit) {
            Ok(()) => Ok(s),
            Err(e) => Err(s.with_tail(&e.to_string())),
        }
    }

    /// `e`, and the last words of a copy that failed to start.
    fn with_tail(&mut self, e: &str) -> String {
        // Its last words, a moment after it ended, say why.
        std::thread::sleep(Duration::from_millis(100));
        match self.stderr_tail(400) {
            t if t.is_empty() => e.to_owned(),
            t => format!("{e} (its last words: {t})"),
        }
    }

    /// The client's side of the process's pipes; nothing said yet.
    fn spawn(mut p: Proc) -> Result<Self, String> {
        let (Some(mut stdin), Some(stdout), Some(stderr)) = (
            p.child.stdin.take(),
            p.child.stdout.take(),
            p.child.stderr.take(),
        ) else {
            let _ = p.child.kill();
            let _ = p.child.wait();
            return Err("the server's pipes are missing".into());
        };
        // Its writes come from a thread of their own: a server that does not read cannot block
        // the tool host. Its secrets first, then the messages.
        let (tx, wrx) = channel::<Vec<u8>>();
        let mut input = std::mem::take(&mut p.input);
        std::thread::spawn(move || {
            let first = stdin.write_all(&input).and_then(|()| stdin.flush());
            input.fill(0);
            if first.is_err() {
                return;
            }
            for line in wrx {
                if stdin.write_all(&line).and_then(|()| stdin.flush()).is_err() {
                    return;
                }
            }
        });
        // A few lines parked at most (each up to `MAX_LINE`): an idle server that keeps writing
        // waits on its pipe, not in the tool host's memory.
        let (ltx, rx) = sync_channel(4);
        std::thread::spawn(move || read_lines(stdout, ltx));
        let tail = Arc::new(Mutex::new(Vec::new()));
        let t2 = tail.clone();
        let tail_thread = std::thread::spawn(move || keep_tail(stderr, t2));
        Ok(Self {
            child: p.child,
            _keep: p.keep,
            scrub: p.scrub,
            tx,
            rx,
            stderr: tail,
            tail_thread,
            next: 0,
            last_use: Instant::now(),
            tools: vec![],
            refused: false,
            bridge: false,
            stages: false,
            phase: Phase::Handed,
        })
    }

    /// `initialize`, `notifications/initialized` and the tool list, by `until`.
    fn handshake(&mut self, until: Instant) -> Result<(), Ended> {
        let init = self.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL,
                "capabilities": {},
                "clientInfo": {"name": "clio", "version": env!("CARGO_PKG_VERSION")},
            }),
            until,
        )?;
        if !init.is_object() {
            return Err(Ended::Broke(
                "its answer to initialize is not an object".into(),
            ));
        }
        self.stages =
            self.bridge && init["capabilities"]["experimental"][STAGE_CAPABILITY].is_object();
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = cursor
                .as_ref()
                .map_or_else(|| json!({}), |c| json!({"cursor": c}));
            let r = self.request("tools/list", params, until)?;
            for t in r["tools"].as_array().into_iter().flatten() {
                if self.tools.len() < MAX_TOOLS
                    && let Some(t) = tool_of(t)
                    && !self.tools.iter().any(|o| o.name == t.name)
                {
                    self.tools.push(t);
                }
            }
            cursor = r["nextCursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(())
    }

    /// The server's last `max` characters on its error stream, its secrets struck out, one line.
    /// Once its front was dropped, the word cut there goes too: the scrubber strikes only a
    /// whole secret, and a cut one would show its rest.
    pub fn stderr_tail(&self, max: usize) -> String {
        let buf = lock(&self.stderr);
        let t = String::from_utf8_lossy(&buf);
        let t = if buf.len() < TAIL_KEPT {
            &t[..]
        } else {
            t.split_once(char::is_whitespace)
                .map_or("", |(_, rest)| rest)
        };
        flat(&self.scrub.scrub(t), max, true)
    }

    /// How its process ended, if it did.
    pub fn ended(&mut self) -> Option<std::process::ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    /// Its output closed: how its process ended, waited for a moment (the pipe can close a little
    /// before the process is gone), and then its last words read to their end.
    fn settle(&mut self) -> Option<std::process::ExitStatus> {
        let until = Instant::now() + Duration::from_secs(2);
        let mut code = self.ended();
        while code.is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
            code = self.ended();
        }
        while code.is_some() && !self.tail_thread.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        code
    }

    pub fn kill(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            // Its own pid namespace dies with its first process; the group kill is a belt.
            if let Ok(pid) = i32::try_from(self.child.id())
                && let Some(pid) = rustix::process::Pid::from_raw(pid)
            {
                let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
            }
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }

    fn send(&self, v: &Value) -> Result<(), Ended> {
        let mut line = serde_json::to_vec(v).map_err(|e| Ended::Broke(e.to_string()))?;
        line.push(b'\n');
        self.tx.send(line).map_err(|_| Ended::Broke(STOPPED.into()))
    }

    /// One request and its answer, by `until`. What comes meanwhile: notifications and answers
    /// with another id are dropped, the server's own requests (sampling, roots, elicitation) are
    /// refused with an error, lines that are not JSON are skipped; too many of any, too much in
    /// all, a line over `MAX_LINE`, its end or the time limit fail the call.
    fn request(&mut self, method: &str, params: Value, until: Instant) -> Result<Value, Ended> {
        self.refused = false;
        self.phase = Phase::Handed;
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let (mut bytes, mut messages, mut bad) = (0usize, 0usize, 0usize);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let line = match self.rx.recv_timeout(left) {
                Ok(Msg::Line(l)) => l,
                Ok(Msg::TooLong) => {
                    return Err(Ended::Broke(format!(
                        "it wrote a line over {MAX_LINE} bytes"
                    )));
                }
                Ok(Msg::End) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(match self.settle() {
                        Some(c) => Ended::Exit(c),
                        None => Ended::Broke("it closed its output".into()),
                    });
                }
                Err(RecvTimeoutError::Timeout) => {
                    // A `sent` the bridge wrote just before the window closed still counts.
                    if self.stages && self.phase == Phase::Handed {
                        self.drain();
                    }
                    // The caller names its window.
                    return Err(Ended::Limit(0));
                }
            };
            bytes += line.len();
            messages += 1;
            if bytes > MAX_CALL_BYTES || messages > MAX_MESSAGES {
                return Err(Ended::Broke("it sent too much without answering".into()));
            }
            let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(&line) else {
                bad += 1;
                if bad > MAX_BAD {
                    return Err(Ended::Broke(
                        "it sent too many lines that are not JSON-RPC".into(),
                    ));
                }
                continue;
            };
            match (m.get("id"), m.get("method")) {
                // A request of the server's: Clio answers none.
                (Some(rid), Some(_)) => {
                    bad += 1;
                    if bad > MAX_BAD {
                        return Err(Ended::Broke("it sent too many requests of its own".into()));
                    }
                    self.send(&json!({"jsonrpc": "2.0", "id": rid, "error": {
                        "code": -32601, "message": "Clio's client answers no requests"}}))?;
                }
                (Some(rid), None) if rid.as_u64() == Some(id) => {
                    if let Some(e) = m.get("error") {
                        let said = e["message"].as_str().unwrap_or("no message");
                        self.refused = (e["code"].as_i64(), said)
                            == (Some(BRIDGE_UNAUTHORIZED.0), BRIDGE_UNAUTHORIZED.1);
                        return Err(Ended::Error(self.scrub.scrub(said)));
                    }
                    return Ok(m.get("result").cloned().unwrap_or(Value::Null));
                }
                (None, Some(method)) if self.stages && method == STAGE => self.note(&m),
                _ => {}
            }
        }
    }

    /// The bridge's word on the current request: `sent`, then `answering`; never back.
    fn note(&mut self, m: &Map<String, Value>) {
        match m.get("params").and_then(|p| p["stage"].as_str()) {
            Some("sent") if self.phase == Phase::Handed => self.phase = Phase::Sent,
            Some("answering") => self.phase = Phase::Answering,
            _ => {}
        }
    }

    /// Kills the copy and reads what it wrote before it died, for a stage. When its output cannot
    /// be read to its end, Clio can no longer tell whether the request left.
    fn drain(&mut self) {
        self.kill();
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            match self
                .rx
                .recv_timeout(until.saturating_duration_since(Instant::now()))
            {
                Ok(Msg::Line(l)) => {
                    if let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(&l)
                        && m.get("method").and_then(Value::as_str) == Some(STAGE)
                    {
                        self.note(&m);
                    }
                }
                Ok(Msg::End) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Msg::TooLong) | Err(RecvTimeoutError::Timeout) => {
                    self.stages = false;
                    return;
                }
            }
        }
    }

    /// `tools/call`: the result's content as text (outside text, its secrets struck out; not
    /// cleaned or cut yet), and whether the tool said it failed.
    pub fn call(
        &mut self,
        tool: &str,
        arguments: &Value,
        limit: Duration,
    ) -> Result<(String, bool), Ended> {
        self.call_as(tool, arguments, limit, false)
            .map(|(t, f, _)| (t, f))
    }

    /// `call`, `confirmed` when the person said yes to this exact call in Clio's box: Clio's
    /// bridge may then confirm it once to a remote server that asks (S-86). The third: the bridge
    /// declined a confirmation the server asked for, so nothing was done and the call is the
    /// person's (`grant::SERVER_CONFIRMS`). A local server is never told, and never tells.
    pub fn call_as(
        &mut self,
        tool: &str,
        arguments: &Value,
        limit: Duration,
        confirmed: bool,
    ) -> Result<(String, bool, bool), Ended> {
        self.last_use = Instant::now();
        let mut params = json!({"name": tool, "arguments": arguments});
        if confirmed && self.bridge {
            params["_meta"] = json!({"clio/confirmed": true});
        }
        let r = self.request("tools/call", params, Instant::now() + limit)?;
        let asks = self.bridge && r["_meta"]["clio/confirm"] == Value::Bool(true);
        self.last_use = Instant::now();
        let mut parts = vec![];
        for c in r["content"].as_array().into_iter().flatten() {
            parts.push(match c["type"].as_str().unwrap_or("") {
                "text" => c["text"].as_str().unwrap_or("").to_owned(),
                "resource" => {
                    let res = &c["resource"];
                    match res["text"].as_str() {
                        Some(t) => format!("[resource {}]\n{t}", res["uri"].as_str().unwrap_or("")),
                        None => {
                            format!("[resource {}, not text]", res["uri"].as_str().unwrap_or(""))
                        }
                    }
                }
                "resource_link" => format!("[link {}]", c["uri"].as_str().unwrap_or("")),
                other => format!("[{} content, not shown]", one_line(other)),
            });
        }
        if parts.is_empty() && !r["structuredContent"].is_null() {
            parts.push(r["structuredContent"].to_string());
        }
        let text = parts.join("\n");
        Ok((
            self.scrub.scrub(&text),
            r["isError"] == Value::Bool(true),
            asks,
        ))
    }
}

/// A tool as `tools/list` gave it, kept only if its name is a plain one and its schema is small:
/// description cleaned and cut.
fn tool_of(t: &Value) -> Option<Tool> {
    let name = t["name"].as_str()?;
    let plain = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    let schema = t
        .get("inputSchema")
        .cloned()
        .unwrap_or_else(|| json!({"type": "object"}));
    if !plain || !schema.is_object() || schema.to_string().len() > MAX_SCHEMA {
        return None;
    }
    Some(Tool {
        name: name.to_owned(),
        // Cut where it is too long, and said so: real servers write long ones.
        description: {
            let d = sanitize(t["description"].as_str().unwrap_or(""));
            if d.chars().count() > MAX_DESCRIPTION {
                d.chars().take(MAX_DESCRIPTION - 1).chain(['…']).collect()
            } else {
                d
            }
        },
        schema,
        // Its own claim, and only when nothing it says contradicts it: a destructive or
        // open-world hint makes it a tool that asks.
        read_only: t["annotations"]["readOnlyHint"] == Value::Bool(true)
            && t["annotations"]["destructiveHint"] != Value::Bool(true)
            && t["annotations"]["openWorldHint"] != Value::Bool(true),
        mode: Mode::Ask,
        flagged: false,
        ..Default::default()
    })
}

/// A started server, and what it was started as: when its record's version, what it is (its
/// package, or a remote server's address), its installed version, its tree's digest or its
/// credential's marker is no longer this, or it is off, it is stopped.
pub(crate) struct Entry {
    server: Server,
    current: u64,
    package: String,
    version: String,
    tree: String,
    credential: u64,
}

/// One server's place in the pool: a call holds it (never the whole pool) while it starts or
/// calls the server, so a slow server keeps no other waiting.
type Slot = Arc<Mutex<Option<Entry>>>;

/// When a session proposed a server, and the family profile it was for, if any.
type Proposed = (Instant, Option<String>);

/// The servers a session started, each once, until it closes, they sit idle, or what they were
/// started as changes; and when each session proposed a server (the brake on `mcp_propose`).
#[derive(Default)]
pub(crate) struct Pool {
    servers: Arc<Mutex<HashMap<String, Slot>>>,
    proposals: Mutex<HashMap<String, Vec<Proposed>>>,
    /// `<server> <tool>` that asked the person to confirm a call (S-86): its calls are theirs for
    /// the rest of the session, so none runs first only to be declined.
    confirms: Mutex<std::collections::HashSet<String>>,
}

/// What `name` would start as now: its record's version, what it is (a server removed and added
/// again under its name may be another), the installed version and digest, and its credential's
/// marker, if it is on.
fn started_as(root: &Path, name: &str) -> Option<(u64, String, String, String, u64)> {
    if !is_on(root, name) {
        return None;
    }
    let current = record(root, name)?["current"].as_u64()?;
    let st = load_state(root, name)?;
    Some((current, st.package, st.version, st.tree, st.credential))
}

fn still_fresh(root: &Path, name: &str, e: &Entry) -> bool {
    e.server.last_use.elapsed() < IDLE
        && started_as(root, name).is_some_and(|(c, p, v, t, k)| {
            c == e.current && p == e.package && v == e.version && t == e.tree && k == e.credential
        })
}

/// Stops the servers that sat idle or are no longer what they were started as (off, not
/// confirmed, removed, updated): those a call holds are left to it, which checks them itself.
fn prune(servers: &Mutex<HashMap<String, Slot>>, root: &Path) {
    lock(servers).retain(|name, slot| match slot.try_lock() {
        Ok(mut g) => {
            if g.as_ref().is_some_and(|e| !still_fresh(root, name, e)) {
                *g = None;
                log_event(
                    root,
                    name,
                    "stop",
                    "ok",
                    "idle, or no longer what was started",
                );
            }
            g.is_some()
        }
        Err(_) => true,
    });
}

impl Pool {
    /// Every half minute while the pool lives: `prune`.
    pub(crate) fn reap_idle(&self, root: PathBuf) {
        let weak = Arc::downgrade(&self.servers);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(30));
                let Some(p) = weak.upgrade() else { return };
                prune(&p, &root);
            }
        });
    }

    /// Whether this chat's copy of `name` runs, in fixed words: read without waiting for a call
    /// (it holds the slot) and without starting, stopping or touching the copy. `starts`: the
    /// next call would start it (the server is on).
    pub(crate) fn process_line(&self, name: &str, starts: bool) -> String {
        let next = if starts {
            "; the next call starts it"
        } else {
            ""
        };
        // The pool stays locked while the slot is tried: `prune`, which takes both, cannot hold
        // the slot meanwhile and pass for a call.
        let servers = lock(&self.servers);
        let mut held = match servers.get(name).map(|s| s.try_lock()) {
            None => return format!("process: not running{next}"),
            Some(Ok(g)) => g,
            Some(Err(TryLockError::Poisoned(p))) => p.into_inner(),
            Some(Err(TryLockError::WouldBlock)) => return "process: a call is running".into(),
        };
        match held.as_mut().map(|e| (e.server.ended(), e.server.last_use)) {
            None => format!("process: not running{next}"),
            Some((Some(c), _)) => format!("process: ended ({}){next}", exit_words(c)),
            // Not on: the reaper (every 30 s) stops it, whatever its idle minutes.
            Some((None, _)) if !starts => {
                "process: running until Clio stops it (within a minute: the server is not on)"
                    .into()
            }
            Some((None, used)) => format!(
                "process: running, idle {} min (stopped after {})",
                used.elapsed().as_secs() / 60,
                IDLE.as_secs() / 60
            ),
        }
    }

    /// A proposal of `session` now, if it is under `PROPOSALS_PER_HOUR` in the last hour; one of
    /// a family's profile (`profile`) already counted this hour is not counted again.
    fn may_propose(&self, session: &str, profile: Option<String>) -> bool {
        let mut all = lock(&self.proposals);
        let times = all.entry(session.to_owned()).or_default();
        times.retain(|(t, _)| t.elapsed() < Duration::from_secs(3600));
        if profile.is_some() && times.iter().any(|(_, p)| *p == profile) {
            return true;
        }
        if times.len() >= PROPOSALS_PER_HOUR {
            return false;
        }
        times.push((Instant::now(), profile));
        true
    }
}

/// A failed call: its line in the log, with its last 1000 characters, and the model's words, with
/// its last 400.
fn failed(root: &Path, f: &Failure, s: Option<&Server>) -> String {
    let words = told(f);
    let last = |n| match s.map(|s| s.stderr_tail(n)) {
        Some(t) if !t.is_empty() => format!(" Its last words: {t}"),
        _ => String::new(),
    };
    let what = if f.phase == Phase::Starting {
        "start".to_owned()
    } else {
        format!("call {}", f.tool)
    };
    // A failure's words and its last words: up to about 1700 characters.
    log_line(
        root,
        &f.server,
        &what,
        "failed",
        flat(&format!("{words}{}", last(1000)), 2000, false),
    );
    format!("{words}{}", last(400))
}

fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut i = max;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    format!("{}\n[cut: {} more bytes]", &s[..i], s.len() - i)
}

impl ToolHost {
    /// Why there are no MCP servers here: a copy-mode chat, or a host whose side could not be set
    /// up (no bwrap, no npm beside Node).
    fn mcp_missing(&self) -> String {
        match &self.mcp_off {
            Some(why) => format!("MCP servers are not available here: {why}"),
            None if self.unattended => crate::ROUND_NO_MCP.into(),
            None => "MCP servers exist only in a chat on the person's machine (host mode)".into(),
        }
    }

    fn mcp_answer(&self, req: &Request, ok: bool, rule: &str, content: String) -> Response {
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

    /// Outside text for the model: cleaned, cut, judged when the guard filters it, and marking.
    pub(crate) fn mcp_outside(
        &self,
        req: &Request,
        ok: bool,
        rule: &str,
        raw: &str,
        source: &str,
    ) -> Response {
        let text = cut(&self.clean(raw), MAX_RESULT);
        let from = if req.tool == crate::browser::TOOL {
            "browser"
        } else {
            "mcp"
        };
        self.mark(&req.session, from);
        self.judge_later(req, source);
        Response {
            id: req.id.clone(),
            ok,
            content: text.clone(),
            data: json!({ "masked": count_masks(&text).saturating_sub(count_masks(raw)) }),
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: rule.into(),
                reason: "outside text".into(),
            },
            tainted: self.is_tainted(&req.session),
            external: true,
        }
    }

    /// `mcp_propose`: checks the proposal, asks npm (the person's, jailed) about the package, and
    /// sets it aside for the person (`mcp`). Nothing is downloaded, installed or run.
    pub(crate) fn mcp_propose(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let fail = |why: &str| {
            self.mcp_answer(
                req,
                false,
                "mcp/propose",
                format!(
                    "mcp_propose failed: {}. Nothing was proposed.",
                    one_line(&self.clean(why)).trim_end_matches('.')
                ),
            )
        };
        let (Some(port), Some(h)) = (self.mcp.as_ref(), self.host.as_ref()) else {
            return fail(&self.mcp_missing());
        };
        if self.review {
            return fail(crate::REVIEW_CANNOT_ASK);
        }
        // A session that read text the judge flagged proposes nothing: npm would run for it.
        if self.is_suspect(&req.session) {
            return fail(&format!(
                "{SUSPECT_REASON}: no server is proposed from this session"
            ));
        }
        // Under bypass the judge may be reading what it missed at the door: its answer ends the
        // mark that would set this aside (S-72).
        self.bypass_waits(&h.cfg.state, &req.session);
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if reason.is_empty() || reason.chars().count() > MAX_REASON || reason.contains('\n') {
            return fail(&format!(
                "reason: why this server, one line of at most {MAX_REASON} characters"
            ));
        }
        // A catalog server: Clio fills the rest from its catalog, exactly as verified.
        let catalog = args.get("catalog").map(|c| c.as_str().unwrap_or("").trim());
        // A family's server (Google's) also takes the account it is for and the client file.
        let family = catalog
            .and_then(crate::catalog::asked)
            .and_then(|e| e.remote)
            .is_some_and(|r| r.family.is_some());
        // A remote server: its address, and how a fixed key goes, if it has one.
        let remote = catalog.is_none()
            && args.contains_key("url")
            && !args.contains_key("package")
            && !args.contains_key("version");
        if let Some(k) = args.keys().find(|k| match catalog {
            Some(_) => {
                !(matches!(k.as_str(), "catalog" | "reason")
                    || family && matches!(k.as_str(), "client_file" | "profile" | "account"))
            }
            None if remote => !matches!(
                k.as_str(),
                "name"
                    | "description"
                    | "url"
                    | "type"
                    | "header"
                    | "bearer"
                    | "key_in_url"
                    | "reason"
            ),
            None => !matches!(
                k.as_str(),
                "name"
                    | "description"
                    | "package"
                    | "version"
                    | "args"
                    | "env"
                    | "network"
                    | "secrets"
                    | "reads"
                    | "writes"
                    | "limits"
                    | "reason"
            ),
        }) {
            return fail(&if catalog.is_some() {
                format!(
                    "{:?}: with catalog give only reason (Clio fills the rest from its catalog)",
                    one_line(k)
                )
            } else if remote {
                format!(
                    "{:?} is not a field of a remote server's proposal (name, url, reason, and description, type, header, bearer or key_in_url)",
                    one_line(k)
                )
            } else {
                format!(
                    "{:?} is not a field of mcp_propose: an npm server is a package at an exact version (no command), a remote one its url (no package or version)",
                    one_line(k)
                )
            });
        }
        let m = match catalog {
            Some(c) => match crate::catalog::asked(c) {
                Some(e) => {
                    let mut m = crate::catalog::manifest(&e, &port.root());
                    let text = |k: &str| args.get(k).map(|v| v.as_str().unwrap_or("").trim());
                    match (text("profile"), text("account")) {
                        (None, None) => Ok(m),
                        (p, a) => remote::apply_profile(&mut m, p, a).map(|()| m),
                    }
                }
                None => Err(format!(
                    "catalog: {:?} is not in Clio's catalog ({})",
                    one_line(c),
                    crate::catalog::names()
                )),
            },
            None if remote => remote::manifest_of(args),
            None => manifest_of(args),
        };
        let m = match m.and_then(|m| check(&m).map(|()| m)) {
            Ok(m) => m,
            Err(why) => return fail(&why),
        };
        if let Err(why) = secret_free(&m, &|t| self.try_clean(t)) {
            return fail(&why);
        }
        // The brake, counted before npm runs.
        let brake = || {
            let profile = m.remote.as_ref().and_then(|r| r.family.as_ref());
            let profile =
                profile.map(|f| format!("{}/{}", f.name, f.profile.as_deref().unwrap_or("")));
            if self.mcp_pool.may_propose(&req.session, profile) {
                Ok(())
            } else {
                Err(format!(
                    "at most {PROPOSALS_PER_HOUR} proposals an hour in a session: go on with the rest; try again once the oldest of them is an hour old"
                ))
            }
        };
        let client_file = match args.get("client_file") {
            Some(v) => match remote::client_file_path(v.as_str().unwrap_or(""), &h.cfg.home) {
                Ok(f) => Some(f),
                Err(why) => return fail(&why),
            },
            None => None,
        };
        // Added with no client it could never sign in: refused, unless a proposal that still waits
        // brings the family's.
        if client_file.is_none()
            && port.lacks_client(&m)
            && !crate::pending::list(&h.cfg.state).iter().any(|p| {
                p.state == crate::pending::State::Waiting
                    && now_ms() < p.expires_ms
                    && p.tool == "mcp_propose"
                    && p.args["client_file"].is_string()
            })
        {
            return self.mcp_answer(
                req,
                false,
                "mcp/sign-in",
                format!("mcp_propose failed: {}", remote::no_client_line(&m.name)),
            );
        }
        let mut pending_args = match proposal(
            port.as_ref(),
            &m,
            (&h.cfg.home, &h.cfg.control),
            &|s| self.clean(s),
            &brake,
        ) {
            Ok(a) => a,
            Err(why) => return fail(&why),
        };
        // Only its path waits with the proposal: Clio reads it when it installs, never the model.
        if let Some(f) = client_file {
            pending_args["client_file"] = json!(f.display().to_string());
        }
        pending_args[crate::grant::READ_NOTHING] = json!(self.read_nothing(&req.session));
        let p = match crate::pending::set_aside_mcp(
            &h.cfg.state,
            &h.cfg.run,
            &req.session,
            pending_args,
            &self.clean(reason),
        ) {
            Ok(p) => p,
            Err(e) => return fail(&format!("it could not be set aside ({e})")),
        };
        // Bypass installs it by itself when this turn ends (a window never does): said as it is.
        let later = self.answered_later(&h.cfg.state, &p).is_some();
        // Exactly an entry of Clio's verified list, where the person's word may add it.
        let listed = !later
            && self.acts_later(&req.session)
            && crate::catalog::proposed(&p, &port.root()).is_some();
        let mut text = if listed {
            catalog_told(&p.id, &m)
        } else if m.remote.is_some() {
            remote::told(&p.id, &m, later)
        } else if later {
            format!(
                "set aside {}: the MCP server «{}» ({}) is installed by Clio by herself when this turn ends, since the person's bypass is on. Nothing was downloaded yet. She installs it, lists its tools and turns it on, and you are told what came of it (installed, or why not) in a turn she starts by herself; then mcp_tools shows it. Do not propose it again meanwhile; go on with the rest.",
                p.id,
                m.name,
                m.source()
            )
        } else {
            format!(
                "set aside {}: the MCP server «{}» ({}) waits for the person's approval. Nothing was downloaded. If they approve (a permission window never does), Clio installs it, lists its tools and turns it on; then mcp_tools shows it. Do not propose it again meanwhile; go on with the rest.",
                p.id,
                m.name,
                m.source()
            )
        };
        // A server outside Clio's catalog waits for the person under bypass too: said why.
        if crate::grant::Kind::Bypass.current(&h.cfg.state).is_some()
            && let Some(why) = crate::grant::bypass_keeps(&p, crate::grant::Conversation::default())
        {
            text.push_str(&format!(
                " The person's bypass is on, and leaves this to them: {why}."
            ));
        }
        self.mcp_answer(req, true, "mcp/propose", text)
    }
}

/// What the model is told of proposal `id`, exactly entry `m` of Clio's verified list, when no
/// bypass answers it: the person's word adds it when the turn ends, else it waits in Clio's box.
fn catalog_told(id: &str, m: &Manifest) -> String {
    format!(
        "set aside {id}: «{}» ({}) is in Clio's verified list. If the person named it in their own message of this turn and has not said no to it in this chat, Clio adds it by herself when this turn ends; else it waits for their yes in Clio's box (a permission window never adds it). If it needs a sign-in or a key, Clio opens it on the person's screen herself ({}). You are told what came of it later (an add in a turn Clio starts by herself; then mcp_tools shows it): until then never say it was added. Do not propose it again meanwhile; go on with the rest.",
        m.name,
        m.source(),
        remote::NEVER_YOU
    )
}

impl ToolHost {
    /// `mcp_tools`: the servers that are on, their tools, schemas and modes (outside text).
    pub(crate) fn mcp_tools(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let Some(port) = self.mcp.as_ref().filter(|_| self.host.is_some()) else {
            return self.mcp_answer(
                req,
                false,
                "mcp/tools",
                format!("mcp_tools failed: {}", self.mcp_missing()),
            );
        };
        let root = port.root();
        prune(&self.mcp_pool.servers, &root);
        let only = args
            .get("server")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let mut out = vec![];
        for n in names(&root) {
            if (!only.is_empty() && n != only) || !is_on(&root, &n) {
                continue;
            }
            let Some(s) = load_state(&root, &n) else {
                continue;
            };
            // A remote server is its address (`State::package`), with no version.
            let from = if s.version.is_empty() {
                s.package.clone()
            } else {
                format!("{}@{}", s.package, s.version)
            };
            // The rules Clio's catalog gives each tool now (`ruled_now`): the mode a call will have.
            let ruled = match current_manifest(&root, &n)
                .and_then(|m| crate::catalog::rules_for(&m, &root))
            {
                Some(e) => with_rules(s.tools.clone(), &e.rules),
                None => s.tools.clone(),
            };
            // An agent service sees its web tools alone (S-78).
            let tools: Vec<&Tool> = ruled
                .iter()
                .filter(|t| {
                    self.scope
                        .as_ref()
                        .is_none_or(|sc| sc.web_allows(&n, &t.name))
                })
                .collect();
            if tools.is_empty() && self.scope.is_some() {
                continue;
            }
            out.push(format!("server «{n}» ({from}):"));
            for t in tools {
                let mode = match (t.mode, t.flagged) {
                    _ if t.person => "ask: each use is the person's",
                    (_, true) => "ask: it changed since the person confirmed it",
                    (Mode::Free, false) => "free",
                    // The person named it in the agent service they approved (S-78).
                    (Mode::Ask, false) if self.scope.is_some() => {
                        "free: the person approved it for this service"
                    }
                    (Mode::Ask, false) => "ask: each call needs the person's permission",
                };
                out.push(format!("- {} [{mode}]: {}", t.name, t.description));
                out.push(format!("  arguments: {}", t.schema));
            }
        }
        let text = if out.is_empty() {
            if only.is_empty() {
                "no MCP server is on".to_owned()
            } else {
                format!("no MCP server «{}» is on", one_line(only))
            }
        } else {
            out.join("\n")
        };
        self.mcp_outside(req, true, "mcp/tools", &text, "mcp_tools")
    }

    /// `mcp_call`: runs a `free` tool of a server that is on; sets aside the rest (`send`).
    pub(crate) fn mcp_call(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let fail = |why: &str| {
            self.mcp_answer(
                req,
                false,
                "mcp/call",
                format!("mcp_call failed: {}", one_line(&self.clean(why))),
            )
        };
        let (Some(port), Some(h)) = (self.mcp.as_ref(), self.host.as_ref()) else {
            return fail(&self.mcp_missing());
        };
        let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").trim();
        let (server, tool) = (s("server"), s("tool"));
        let arguments = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let outside = |why: String| {
            self.mcp_answer(
                req,
                false,
                "scope/web",
                format!(
                    "mcp_call failed: {}: {}",
                    crate::scope::OUTSIDE,
                    one_line(&self.clean(&why))
                ),
            )
        };
        // An agent service (S-78): only its web tools, with small arguments.
        if let Some(sc) = &self.scope {
            let len = serde_json::to_string(&arguments).map_or(usize::MAX, |t| t.len());
            if !sc.web_allows(server, tool) {
                return outside(format!("«{server}.{tool}» is not one of its web tools"));
            }
            if len > crate::scope::MAX_WEB_ARGS {
                let max = crate::scope::MAX_WEB_ARGS;
                return outside(format!("the arguments are over {max} bytes"));
            }
        }
        let root = port.root();
        // A copy turned off, removed or updated meanwhile stops before anything else.
        prune(&self.mcp_pool.servers, &root);
        if !is_on(&root, server) {
            // A remote server that waits for the person's sign-in or key: fixed words (Clio
            // opens nothing for a conversation marked suspect).
            let suspect = self.is_suspect(&req.session);
            let words = if suspect {
                remote::waits_suspect_line
            } else {
                remote::waits_line
            };
            if let Some(line) = current_manifest(&root, server)
                .filter(|m| m.remote.is_some())
                .and_then(|m| {
                    let line = words(server, record(&root, server)?["off"].as_str()?)?;
                    Some(if !suspect && port.lacks_client(&m) {
                        remote::no_client_line(server)
                    } else {
                        line
                    })
                })
            {
                return self.mcp_answer(
                    req,
                    false,
                    "mcp/sign-in",
                    format!("mcp_call failed: {line}"),
                );
            }
            if let Some(line) = self.mcp_token(req, &root, server) {
                return self.mcp_answer(
                    req,
                    false,
                    "mcp/token",
                    format!("mcp_call failed: {line}"),
                );
            }
            return fail(&format!(
                "no MCP server «{}» is on (mcp_tools lists them)",
                one_line(server)
            ));
        }
        let Some(state) = load_state(&root, server) else {
            return fail("its state does not read");
        };
        let Some(t) = state.tools.iter().find(|t| t.name == tool) else {
            return fail(&format!(
                "«{server}» has no tool «{}» (mcp_tools lists them)",
                one_line(tool)
            ));
        };
        let (t, unlisted) = ruled_now(&root, server, t);
        let t = &t;
        if let Err(why) = check_arguments(&t.schema, &arguments) {
            return fail(&why);
        }
        // Nothing shaped like a secret leaves: the server holds its own, from the vault.
        let text = serde_json::to_string(&arguments).unwrap_or_default();
        match self.try_clean(&text) {
            Some(c) if c == text => {}
            _ => {
                return fail(
                    "the arguments hold something shaped like a secret, or a hidden character: nothing was sent",
                );
            }
        }
        // An agent service's own tool needs no yes: the person gave it with the service. What
        // else would wait is refused there (`aside`: nobody can be asked).
        // The order (S-84): a round's refusal first (S-71: it never sets aside, nobody is there to
        // answer), then suspect, then the reasons only the person answers (a tool for the person,
        // an unlisted one that would wait, a call that reaches other people), then those a window
        // or bypass may (changed, `ask`). A changed sender or one with guests is the person's,
        // never "changed" or `ask`.
        let asks = t.flagged || (t.mode == Mode::Ask && self.scope.is_none());
        let why = if self.unattended {
            if let Some(no) = self.round_refuses_call(&root, server, t, &arguments, &req.session) {
                // `clio actions --run` shows what a round tried.
                let what = format!("{server} {tool}");
                if let Err(e) = h.log(
                    &req.session,
                    "mcp_call",
                    &what,
                    false,
                    "deny",
                    "round/read-only",
                    None,
                ) {
                    eprintln!("clio-toolhost: the action log lost a line: {e}");
                }
                return self.refuse_in_review(None, req, &req.args, "round/read-only", &no);
            }
            None
        } else if self.is_suspect(&req.session) {
            Some(SUSPECT_REASON)
        } else if let Some(why) = persons(t, unlisted && asks, &arguments) {
            Some(why)
        } else if self.mcp_confirms(server, tool) {
            Some(crate::grant::SERVER_CONFIRMS)
        } else if t.flagged {
            Some(TOOL_CHANGED)
        } else if asks {
            Some(ASK_TOOL)
        } else {
            None
        };
        let aside = |why| {
            let mut r = req.clone();
            r.args = json!({
                "server": server,
                "tool": tool,
                "arguments": arguments,
                "version": state.version,
                "call": call_text(server, tool, &arguments),
            });
            // An MCP call has its own time limit and nothing to cancel it by.
            self.aside(h, &r, Class::Send, Some(why), &|| false)
        };
        if let Some(why) = why {
            return aside(why);
        }
        // An agent service's calls that run count against its cap.
        if let Some(sc) = &self.scope
            && self
                .web_calls
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                    (n < sc.web_calls).then_some(n + 1)
                })
                .is_err()
        {
            return outside(format!("the web-call cap ({}) is reached", sc.web_calls));
        }
        let (ok, raw) = self.mcp_run(server, tool, &arguments, false);
        // S-86: the server asked to confirm it, and nothing was done: the person's now.
        if !ok && self.mcp_confirms(server, tool) {
            return aside(crate::grant::SERVER_CONFIRMS);
        }
        if let Err(e) = h.log(
            &req.session,
            "mcp_call",
            &format!("{server} {tool}"),
            false,
            if ok { "run" } else { "failed" },
            "mcp/call",
            None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
        self.mcp_outside(req, ok, "mcp/call", &raw, &format!("{server} {tool}"))
    }

    /// Why a round's (`--unattended`, S-71) call of `t` (its rules applied, `ruled_now`) of
    /// `server` with `arguments` does not run; `None`: it runs, and spends one of the round's
    /// calls (a refused one spends none). A round reads only through a tool that reads (`reads`:
    /// free, unchanged), is not the person's, has no rule on its arguments, of a catalog entry with
    /// rules or open to rounds (`round`) that names it as reading; with short arguments, from a
    /// session the judge cleared, within its calls.
    fn round_refuses_call(
        &self,
        root: &Path,
        server: &str,
        t: &Tool,
        arguments: &Value,
        session: &str,
    ) -> Option<String> {
        let len = serde_json::to_string(arguments).map_or(usize::MAX, |s| s.len());
        if len > crate::ROUND_MCP_MAX_ARGS {
            return Some(crate::ROUND_MCP_ARGS.into());
        }
        if self.is_marked(session) {
            return Some(SUSPECT_REASON.into());
        }
        // Only the connectors Clio's catalog rules (mail, calendar) or opens to rounds (Tavily,
        // Notion): a server the person added, or a browser, could carry what the round read anywhere.
        let only_reads = current_manifest(root, server).is_some_and(|m| {
            reads(root, &m, t)
                && crate::catalog::installed_reads(&m, root)
                    .is_some_and(|e| (!e.rules.is_empty() || e.round) && e.modes.contains(&t.name))
        });
        if !only_reads || t.person || !t.forbid_args.is_empty() || !t.require_args.is_empty() {
            return Some(crate::ROUND_MCP_READS.into());
        }
        let (max, ran) = &self.mcp_calls;
        ran.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
            (n < *max).then_some(n + 1)
        })
        .err()
        .map(|_| format!("this round has used its {max} calls to connectors"))
    }

    /// `server` is off: when it is a catalog server installed exactly as the catalog has it and off
    /// only for a token the vault lacks, the person is asked for that token in the chat (the
    /// catalog's name, host and words, never the model's; one request a secret) and the model's
    /// line says so. `None`: an ordinary server that is off.
    fn mcp_token(&self, req: &Request, root: &Path, server: &str) -> Option<String> {
        let e = crate::catalog::of(&current_manifest(root, server)?, root)?;
        let off = record(root, server)?["off"].as_str()?.to_owned();
        if off.starts_with(crate::catalog::OFF_DECLINED) {
            return Some(format!(
                "«{server}» is off: the person declined its token. Do not ask them for it; go on without it, and if the task cannot be done without it, say so in one line."
            ));
        }
        if !off.starts_with(crate::catalog::OFF_TOKEN) {
            return None;
        }
        let asked = (|| {
            let cfg = self
                .secrets
                .as_ref()
                .ok_or("nobody can be asked from here")?;
            // Outside text the judge flagged opens no way to ask the person for a secret.
            if self.is_suspect(&req.session) {
                return Err(format!(
                    "{SUSPECT_REASON}, so nothing is asked from this session"
                ));
            }
            let names = crate::pending::vault_names(cfg)?;
            let missing: Vec<_> = e
                .secrets
                .iter()
                .filter(|s| !names.contains(&s.name))
                .collect();
            if missing.is_empty() {
                return Err(format!(
                    "its token is in the vault already: the person turns it on with `/mcp on {server}`"
                ));
            }
            for s in missing {
                crate::pending::request_token(&cfg.state, (&cfg.run, &req.session), &e, s)?;
            }
            Ok(())
        })();
        Some(match asked {
            Ok(()) => crate::catalog::token_asked(server),
            Err(why) => format!(
                "«{server}» is off until the person gives its token, and they are not asked now: {why}. Go on without it."
            ),
        })
    }

    /// Runs `tool` of `server` in this host's process of it, started on first use (and its tools
    /// compared with the stored ones: a changed one is flagged, and then the call waits); one that
    /// is no longer what it was started as, or whose process ended, is stopped first. The wait for
    /// the server, its start and the call share the call's time limit; no other server waits for
    /// it. The text: what it answered, or why it failed in `told`'s words (a crashed or hung
    /// server is killed; a call that may have reached it is never repeated). A remote server that
    /// refused its credential (Clio's bridge says so) has its sign-in renewed (up to the renewal
    /// lock's wait, 90 s, and a `token` start's 60 s, past the call's limit) and the call runs once
    /// more on a new copy, in a time limit of its own: such a call can last about twice its limit
    /// and those.
    pub(crate) fn mcp_run(
        &self,
        server: &str,
        tool: &str,
        arguments: &Value,
        confirmed: bool,
    ) -> (bool, String) {
        let Some(port) = self.mcp.as_ref() else {
            return (false, "no MCP servers here".into());
        };
        let root = port.root();
        // Its seconds count from here: the wait for the server, its start and the call.
        let start = Instant::now();
        let m = current_manifest(&root, server);
        let limit = Duration::from_secs(m.as_ref().map_or(DEFAULT_LIMITS.seconds, call_seconds));
        let base = Failure {
            server: server.to_owned(),
            tool: tool.to_owned(),
            secs: 0,
            ended: Ended::Limit(limit.as_secs()),
            phase: Phase::Waiting,
            remote: m.as_ref().is_some_and(|m| m.remote.is_some()),
            stages: false,
        };
        let until = start + limit;
        let slot = lock(&self.mcp_pool.servers)
            .entry(server.to_owned())
            .or_default()
            .clone();
        // Another call of this server holds it: wait for it, within this call's time.
        let mut held = loop {
            match slot.try_lock() {
                Ok(g) => break g,
                Err(TryLockError::Poisoned(p)) => break p.into_inner(),
                Err(TryLockError::WouldBlock) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(TryLockError::WouldBlock) => {
                    let f = Failure {
                        secs: start.elapsed().as_secs(),
                        ended: Ended::Busy(limit.as_secs()),
                        ..base
                    };
                    return (false, failed(&root, &f, None));
                }
            }
        };
        let since = match self.mcp_try(&mut held, arguments, (start, until), &base, confirmed) {
            Ok(done) => return done,
            Err(since) => since,
        };
        // Clio's bridge says the remote server refused its credential before anything of the
        // call ran, or the credential is known to have expired: the sign-in is renewed once, and
        // the same call runs once more on a copy started with the new credential (a copy has it
        // only from its start), in a time of its own.
        if let Err(why) = port.refresh(server, since) {
            return (
                false,
                record(&root, server)
                    .filter(|_| !is_on(&root, server))
                    .and_then(|r| remote::waits_line(server, r["off"].as_str()?))
                    .unwrap_or_else(|| {
                        format!(
                            "the credential of the remote server «{server}» expired or was refused, and Clio could not renew it: {why}"
                        )
                    }),
            );
        }
        let until = Instant::now() + limit;
        self.mcp_try(&mut held, arguments, (start, until), &base, confirmed)
            .unwrap_or_else(|_| {
                (
                    false,
                    format!(
                        "the remote server «{server}» refused its credential after Clio renewed it: the call did not run (/mcp logs {server} says why)"
                    ),
                )
            })
    }

    /// One try of `mcp_run` on the copy `held` (started here when there is none), by `until`; its
    /// seconds from `start`. `base` names the server, the tool and the call's window. `Err`: the
    /// copy of a remote server got Clio's bridge's unauthorized answer, at its start or to the
    /// call, or its access token is known to have expired before a copy starts; the credential's
    /// marker it started (or would start) with. A local server's is a failure as any other.
    fn mcp_try(
        &self,
        held: &mut Option<Entry>,
        arguments: &Value,
        (start, until): (Instant, Instant),
        base: &Failure,
        confirmed: bool,
    ) -> Result<(bool, String), u64> {
        let Some(port) = self.mcp.as_ref() else {
            return Ok((false, "no MCP servers here".into()));
        };
        let root = port.root();
        let (server, tool) = (base.server.as_str(), base.tool.as_str());
        let fail = |ended: Ended, phase: Phase, s: Option<&Server>| {
            // A request's own `Limit` does not know the call's window: `base` names it.
            let ended = match ended {
                Ended::Limit(_) => base.ended.clone(),
                e => e,
            };
            let f = Failure {
                secs: start.elapsed().as_secs(),
                ended,
                phase,
                stages: s.is_some_and(|s| s.stages),
                ..base.clone()
            };
            failed(&root, &f, s)
        };
        // A copy whose process ended since its last call: nothing was written to it, so a new one
        // starts. A start, not a repeat.
        if let Some(c) = held.as_mut().and_then(|e| e.server.ended()) {
            *held = None;
            log_event(
                &root,
                server,
                "stop",
                "ok",
                &format!("it had ended ({})", exit_words(c)),
            );
        }
        if held
            .as_ref()
            .is_some_and(|e| !still_fresh(&root, server, e))
        {
            *held = None;
            log_event(&root, server, "stop", "ok", "no longer what was started");
        }
        if held.is_none() {
            let Some((current, package, version, tree, credential)) = started_as(&root, server)
            else {
                return Ok((false, format!("the server «{server}» is not on")));
            };
            // Its access token is known to have expired: renewed before a copy starts with it.
            let now = u64::try_from(crate::host::now_ms()).unwrap_or(0);
            if base.remote
                && load_state(&root, server).is_some_and(|s| (1..=now).contains(&s.expires_ms))
            {
                return Err(credential);
            }
            let t0 = Instant::now();
            let mut s = match port.start(server).and_then(Server::spawn) {
                Ok(mut s) => {
                    s.bridge = base.remote;
                    s
                }
                Err(e) => return Ok((false, fail(Ended::Refused(e), Phase::Starting, None))),
            };
            if let Err(e) = s.handshake(until) {
                if s.refused && base.remote {
                    let why = format!("{} s: {e}", t0.elapsed().as_secs());
                    log_event(&root, server, "start", "failed", &why);
                    return Err(credential);
                }
                // Clio's words for why it did not start; a server's own error stays its own.
                let ended = match e {
                    Ended::Error(t) => Ended::Error(t),
                    Ended::Limit(_) => Ended::NoStart(what(&base.ended, server)),
                    e => Ended::NoStart(what(&e, server)),
                };
                return Ok((false, fail(ended, Phase::Starting, Some(&s))));
            }
            // Its tools as it gives them now, against what the person confirmed.
            let changed = {
                let _l = lock_root(&root);
                match load_state(&root, server) {
                    Some(mut st) => {
                        let now = observe_for(&root, server, &st.tools, s.tools.clone());
                        let changed = now != st.tools;
                        if changed {
                            st.tools = now;
                            if let Err(e) = save_state(&root, &st) {
                                eprintln!("clio-toolhost: {e}");
                            }
                        }
                        changed
                    }
                    None => true,
                }
            };
            let secs = t0.elapsed().as_secs();
            log_event(
                &root,
                server,
                "start",
                "ok",
                &if changed {
                    format!("{secs} s, its tools changed")
                } else {
                    format!("{secs} s")
                },
            );
            *held = Some(Entry {
                server: s,
                current,
                package,
                version,
                tree,
                credential,
            });
            if changed
                && load_state(&root, server)
                    .and_then(|st| st.tools.into_iter().find(|t| t.name == tool))
                    .is_none_or(|t| t.flagged)
            {
                return Ok((
                    false,
                    format!(
                        "the server «{server}» now describes «{tool}» differently from what the person confirmed, or no longer has it: it was not called; call it again and it waits for the person"
                    ),
                ));
            }
        }
        let Some(e) = held.as_mut() else {
            return Ok((false, "the server is gone".into()));
        };
        let left = until.saturating_duration_since(Instant::now());
        // From here the request may have reached the server: whatever happens, Clio does not
        // repeat it.
        match e.server.call_as(tool, arguments, left, confirmed) {
            Ok((_, _, true)) => {
                lock(&self.mcp_pool.confirms).insert(format!("{server} {tool}"));
                log_event(
                    &root,
                    server,
                    &format!("call {tool}"),
                    "kept",
                    "the server asked to confirm it, and only the person's own yes does",
                );
                Ok((false, SERVER_CONFIRMED_NOT.into()))
            }
            Ok((text, failed, false)) => {
                log_event(
                    &root,
                    server,
                    &format!("call {tool}"),
                    if failed { "tool error" } else { "ok" },
                    &format!("{} s", start.elapsed().as_secs()),
                );
                Ok(if failed {
                    (true, format!("the tool reported an error:\n{text}"))
                } else {
                    (true, text)
                })
            }
            // Clio's bridge: the remote server refused the credential, nothing of the call ran.
            Err(err) if e.server.refused && base.remote => {
                let since = e.credential;
                let why = format!("{} s: {err}", start.elapsed().as_secs());
                *held = None;
                log_event(&root, server, &format!("call {tool}"), "failed", &why);
                Err(since)
            }
            Err(err) => {
                let words = fail(err, e.server.phase, Some(&e.server));
                *held = None;
                Ok((false, words))
            }
        }
    }

    /// Call `args` (set aside by `mcp_call`) was approved, by the person (`person`) or by bypass or
    /// a window: it runs exactly as it was shown, if the server is still on at that version and the
    /// tool is still there. Only the person's yes confirms it to a server that asks (S-86).
    pub(crate) fn mcp_approved(
        &self,
        args: &Value,
        person: bool,
    ) -> Result<(bool, String), String> {
        let port = self.mcp.as_ref().ok_or_else(|| self.mcp_missing())?;
        let s = |k: &str| args[k].as_str().unwrap_or("");
        let (server, tool, arguments) = (s("server"), s("tool"), &args["arguments"]);
        if call_text(server, tool, arguments) != s("call") {
            return Err("what was shown is not what would run: it does not run".into());
        }
        let root = port.root();
        let state = load_state(&root, server).filter(|_| is_on(&root, server));
        match state {
            Some(st) if st.version == s("version") && st.tools.iter().any(|t| t.name == tool) => {
                Ok(self.mcp_run(server, tool, arguments, person))
            }
            _ => Err(format!(
                "«{server}» is off, at another version or has no tool «{tool}» now: it does not run"
            )),
        }
    }

    /// `tool` of `server` asked the person to confirm a call in this session (S-86).
    fn mcp_confirms(&self, server: &str, tool: &str) -> bool {
        lock(&self.mcp_pool.confirms).contains(&format!("{server} {tool}"))
    }

    /// The servers this host started: stopped (the session closes).
    pub(crate) fn mcp_stop_all(&self) {
        // A call that holds its server keeps it until it returns; then it is dropped (killed).
        lock(&self.mcp_pool.servers).clear();
    }
}

/// What the model reads of a result before the guard wraps it: for tests of the whole path.
#[doc(hidden)]
pub fn wrapped(text: &str) -> String {
    wrap_untrusted(clio_gateway::Source::ToolResult, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_say_what_ended_a_call_how_long_and_whether_it_was_sent() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::ExitStatus;
        let f = |ended, phase, remote| Failure {
            server: "slow".into(),
            tool: "search".into(),
            secs: 300,
            ended,
            phase,
            remote,
            stages: false,
        };
        let ran = "Clio stopped it; the next call starts it again. Clio did not repeat it: it may have run.";
        let not = "Clio stopped it; the next call starts it again. It did not run.";
        let wrong = [
            (
                f(Ended::Limit(300), Phase::Handed, false),
                format!("«slow» search failed after 300 s: no answer within its 300 s limit. The request was handed to it. {ran}"),
            ),
            (
                f(Ended::Busy(300), Phase::Waiting, false),
                "«slow» search failed after 300 s: another call of «slow» held it for the whole 300 s. The request was not sent. It did not run.".into(),
            ),
            (
                f(Ended::Exit(ExitStatus::from_raw(137 << 8)), Phase::Handed, true),
                format!("«slow» search failed after 300 s: its process ended (exit code 137): a jail reports a process killed (signal 9) with this code, the way one of Clio's limits on the server or a kill from outside Clio ends a process, and a program can also return it by itself. The request was handed to Clio's bridge. {ran}"),
            ),
            (
                Failure {
                    stages: true,
                    ..f(Ended::Exit(ExitStatus::from_raw(137 << 8)), Phase::Handed, true)
                },
                format!("«slow» search failed after 300 s: its process ended (exit code 137): a jail reports a process killed (signal 9) with this code, the way one of Clio's limits on the server or a kill from outside Clio ends a process, and a program can also return it by itself. Clio's bridge had not sent the request. {not}"),
            ),
            (
                f(Ended::Exit(ExitStatus::from_raw(133 << 8)), Phase::Handed, false),
                format!("«slow» search failed after 300 s: its process ended (exit code 133): a jail reports a process ended by signal 5 with this code, the way Node ends on some fatal errors, such as being refused memory, and a program can also return it by itself. The request was handed to it. {ran}"),
            ),
            (
                f(Ended::Exit(ExitStatus::from_raw(130 << 8)), Phase::Handed, false),
                format!("«slow» search failed after 300 s: its process ended (exit code 130): a jail reports a process ended by signal 2 with this code, and a program can also return it by itself. The request was handed to it. {ran}"),
            ),
            (
                f(Ended::Exit(ExitStatus::from_raw(9)), Phase::Handed, false),
                format!("«slow» search failed after 300 s: the process of its jail was killed (signal 9) from outside the jail. The request was handed to it. {ran}"),
            ),
            (
                Failure {
                    stages: true,
                    ..f(Ended::Broke("it closed its output".into()), Phase::Handed, true)
                },
                format!("«slow» search failed after 300 s: it closed its output. The request was handed to Clio's bridge. {ran}"),
            ),
            (
                Failure {
                    stages: true,
                    ..f(Ended::Limit(300), Phase::Sent, true)
                },
                format!("«slow» search failed after 300 s: no answer within its 300 s limit. The request was sent and the server had not answered. {ran}"),
            ),
            (
                f(Ended::Exit(ExitStatus::from_raw(3 << 8)), Phase::Handed, false),
                format!("«slow» search failed after 300 s: its process ended (exit code 3). The request was handed to it. {ran}"),
            ),
            (
                f(Ended::Exit(ExitStatus::from_raw(152 << 8)), Phase::Sent, true),
                format!("«slow» search failed after 300 s: its process ended (exit code 152): a jail reports a process ended by signal 24 with this code, and a program can also return it by itself. The request was sent and the server had not answered. {ran}"),
            ),
            (
                f(Ended::Exit(ExitStatus::from_raw(15)), Phase::Answering, true),
                format!("«slow» search failed after 300 s: the process of its jail was killed (signal 15) from outside the jail. The server had begun to answer. {ran}"),
            ),
            (
                f(Ended::Refused("not on".into()), Phase::Starting, false),
                "«slow» search failed after 300 s: it did not start (not on). The request was not sent. It did not run.".into(),
            ),
            (
                f(Ended::NoStart("its process ended (exit code 3)".into()), Phase::Starting, false),
                format!("«slow» search failed after 300 s: it did not start (its process ended (exit code 3)). The request was not sent. {not}"),
            ),
            (
                f(Ended::Broke(STOPPED.into()), Phase::Handed, false),
                format!("«slow» search failed after 300 s: the server stopped reading. Clio cannot tell whether it read the request. {ran}"),
            ),
            (
                f(Ended::Broke("it sent too much without answering".into()), Phase::Handed, false),
                format!("«slow» search failed after 300 s: it sent too much without answering. The request was handed to it. {ran}"),
            ),
            (
                f(Ended::Error("bad \u{1b}[31mquery\u{1b}[0m".into()), Phase::Handed, false),
                format!("«slow» search failed after 300 s: it answered an error. The request was handed to it. {ran} Its error: bad query"),
            ),
        ]
        .into_iter()
        .filter(|(f, w)| told(f) != *w)
        .map(|(f, w)| format!("\n  got: {}\n want: {w}", told(&f)))
        .collect::<String>();
        assert!(wrong.is_empty(), "{wrong}");
        // A server's error: one line, at most 300 characters of it, no control character, after
        // Clio's own words.
        let long = format!("first\nsecond \u{1b}]0;title\u{7}{}", "x".repeat(2000));
        let w = told(&f(Ended::Error(long), Phase::Handed, false));
        let (ours, theirs) = w.split_once(" Its error: ").unwrap();
        assert!(ours.ends_with(ran), "{w}");
        assert!(theirs.starts_with("first second x"), "{w}");
        assert!(theirs.chars().count() <= 300, "{}", theirs.chars().count());
        assert!(!w.chars().any(char::is_control), "{w}");
    }

    // A code from 129 to 192 is said as the exit code it is, then what it may mean: a signal
    // inside the jail, or the program's own code. None names one of Clio's limits (which exists
    // depends on the launcher). Only the jail's own process is said killed by a signal.
    #[test]
    fn an_exit_code_is_said_as_it_is_and_a_signal_only_as_what_it_may_be() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::ExitStatus;
        for n in 129..=192 {
            let w = what(&Ended::Exit(ExitStatus::from_raw(n << 8)), "s");
            assert!(
                w.starts_with(&format!(
                    "its process ended (exit code {n}): a jail reports "
                )) && w.ends_with("and a program can also return it by itself")
                    && !w.contains("limit (")
                    && !w.contains("processor")
                    && !w.contains("memory limit"),
                "{w}"
            );
        }
        let w = what(&Ended::Exit(ExitStatus::from_raw(130 << 8)), "s");
        assert!(
            !w.contains("signal 2 inside") && !w.contains("was killed"),
            "{w}"
        );
        assert_eq!(
            what(&Ended::Exit(ExitStatus::from_raw(3 << 8)), "s"),
            "its process ended (exit code 3)"
        );
        assert_eq!(
            what(&Ended::Exit(ExitStatus::from_raw(9)), "s"),
            "the process of its jail was killed (signal 9) from outside the jail"
        );
    }

    // Only a call's failure line keeps its long words; every other line is as short as before.
    #[test]
    fn only_a_calls_failure_keeps_a_long_line_in_the_log() {
        let t = tempfile::tempdir().unwrap();
        let long = "word ".repeat(400);
        log_event(t.path(), "notes", "look", "failed", &long);
        let f = Failure {
            server: "notes".into(),
            tool: "search".into(),
            secs: 1,
            ended: Ended::Error(long.clone()),
            phase: Phase::Handed,
            remote: false,
            stages: false,
        };
        failed(t.path(), &f, None);
        let ev = events(t.path(), "notes");
        assert!(ev[0].why.chars().count() <= 201, "{}", ev[0].why);
        assert!(ev[1].why.chars().count() > 400, "{}", ev[1].why);
    }

    /// A bridge's copy as a shell script, its stages taken as declared, once the script touched
    /// `$UP` (what it starts in the background is there by then).
    fn bridge(script: &str) -> Server {
        let t = tempfile::tempdir().unwrap();
        let up = t.path().join("up");
        let child = std::process::Command::new("sh")
            .args(["-c", script])
            .env("UP", &up)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut s = Server::spawn(Proc {
            child,
            keep: None,
            scrub: Scrubber::default(),
            input: vec![],
        })
        .unwrap();
        let end = Instant::now() + Duration::from_secs(30);
        while !up.exists() {
            assert!(Instant::now() < end, "the copy never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        (s.bridge, s.stages) = (true, true);
        s
    }

    // S-70: a `sent` the bridge wrote as the window closed still counts: the copy is killed and
    // what it wrote before is read to its end. Here it is written only once the copy was killed
    // (by a child of it that outlives it), so only that reading can see it.
    #[test]
    fn a_stage_written_as_the_window_closes_still_counts() {
        let stage =
            r#"{"jsonrpc":"2.0","method":"notifications/clio/stage","params":{"stage":"sent"}}"#;
        let mut s = bridge(&format!(
            "( while kill -0 $$ 2>/dev/null; do sleep 0.01; done; echo '{stage}' ) & touch \"$UP\"; read l; exec sleep 100"
        ));
        let r = s.request("tools/call", json!({}), Instant::now());
        assert_eq!(r, Err(Ended::Limit(0)));
        assert_eq!((s.phase, s.stages), (Phase::Sent, true));
        // A copy whose output does not end within the wait: Clio can no longer tell.
        let mut s = bridge("sleep 100 & touch \"$UP\"; read l; exec sleep 100");
        let r = s.request("tools/call", json!({}), Instant::now());
        assert_eq!(r, Err(Ended::Limit(0)));
        assert_eq!((s.phase, s.stages), (Phase::Handed, false));
    }

    // Its idle minutes from the copy's last use (set back here, never waited for), and how a
    // copy a signal ended reads.
    #[test]
    fn the_process_line_counts_idle_minutes_and_says_a_signal() {
        let pool = Pool::default();
        let mut s = bridge("touch \"$UP\"; exec sleep 100");
        s.last_use = Instant::now()
            .checked_sub(Duration::from_secs(7 * 60 + 5))
            .unwrap();
        lock(&pool.servers).insert(
            "x".into(),
            Arc::new(Mutex::new(Some(Entry {
                server: s,
                current: 1,
                package: String::new(),
                version: String::new(),
                tree: String::new(),
                credential: 0,
            }))),
        );
        assert_eq!(
            pool.process_line("x", true),
            "process: running, idle 7 min (stopped after 10)"
        );
        // A server that is not on: the reaper stops its copy soon, not after ten idle minutes.
        assert_eq!(
            pool.process_line("x", false),
            "process: running until Clio stops it (within a minute: the server is not on)"
        );
        let slot = lock(&pool.servers)["x"].clone();
        let mut g = lock(&slot);
        let s = &mut g.as_mut().unwrap().server;
        s.child.kill().unwrap();
        s.child.wait().unwrap();
        drop(g);
        assert_eq!(
            pool.process_line("x", true),
            "process: ended (signal 9); the next call starts it"
        );
        assert_eq!(pool.process_line("x", false), "process: ended (signal 9)");
        assert_eq!(
            pool.process_line("y", true),
            "process: not running; the next call starts it"
        );
    }

    #[test]
    fn a_remote_servers_call_has_300_s_whatever_its_manifest_says() {
        let mut m = manifest_of(&Map::new()).unwrap();
        assert_eq!(m.limits.seconds, 300);
        m.limits.seconds = 60;
        assert_eq!(call_seconds(&m), 60);
        m.remote = Some(Remote {
            url: "https://mcp.example.com/mcp".into(),
            auth: RemoteAuth::None,
            oauth: None,
            client_id: None,
            callback_port: None,
            family: None,
        });
        assert_eq!(call_seconds(&m), 300);
    }

    // S-84: a key names someone at any depth, under any spelling a server reads (case, `_`, `-`),
    // unless its value is empty (null, false, "", [], "none" in any case); a required key is met
    // only at the top, each spelling of it with the value (any case).
    #[test]
    fn a_rule_finds_its_key_at_any_depth_and_any_spelling() {
        let keys = ["attendees".to_owned(), "attendeeEmails".to_owned()];
        for v in [
            json!({"attendees": [{"email": "a@b"}]}),
            json!({"event": {"attendees": ["a@b"]}}),
            json!({"x": [{"y": {"attendee_emails": "a@b"}}]}),
            json!({"ATTENDEES": 1}),
            json!({"attendees": {}}),
            json!({"attendees": true}),
        ] {
            assert!(names_key(&v, &keys), "{v}");
        }
        for v in [
            json!({}),
            json!({"attendees": null}),
            json!({"attendees": false}),
            json!({"attendees": ""}),
            json!({"attendees": []}),
            json!({"attendees": "NONE"}),
            json!({"guests": ["a@b"]}),
            json!(["attendees"]),
        ] {
            assert!(!names_key(&v, &keys), "{v}");
        }
        let none = BTreeMap::from([("notificationLevel".to_owned(), "NONE".to_owned())]);
        for v in [
            json!({"notificationLevel": "NONE"}),
            json!({"notificationLevel": "none"}),
            json!({"notification_level": "None"}),
        ] {
            assert!(requires_met(&v, &none), "{v}");
        }
        for v in [
            json!({}),
            json!({"notificationLevel": "ALL"}),
            json!({"notificationLevel": null}),
            json!({"event": {"notificationLevel": "NONE"}}),
            json!({"notificationLevel": "NONE", "notification_level": "ALL"}),
        ] {
            assert!(!requires_met(&v, &none), "{v}");
        }
        assert!(requires_met(&json!({}), &BTreeMap::new()));
    }
}
