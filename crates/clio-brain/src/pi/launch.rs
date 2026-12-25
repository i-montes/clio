//! The one way Clio starts Pi (S-16, S-42): the same hardened flags and clean environment every
//! time, `models.json` written from Clio's configuration without the API key inside, and a
//! check at startup that fails closed.
//!
//! Flags, always: `--mode rpc --no-builtin-tools --no-extensions` (plus `-e <guard>` when given,
//! and `-e <provider's extension>` for a provider an extension registers)
//! `--no-mcp --no-skills --no-prompt-templates --no-themes --no-context-files --no-approve
//! --offline --provider P --model M` and the session (`--session-id`, `--session`, `--fork`),
//! `--name`. Environment, only: `PATH` (Node's folder + `/usr/bin:/bin`), `HOME` (Clio's own
//! folder for Pi), `PI_CODING_AGENT_DIR`, `PI_CODING_AGENT_SESSION_DIR`, `PI_OFFLINE=1`,
//! `PI_TELEMETRY=0`, `PI_SKIP_VERSION_CHECK=1`, `NO_COLOR=1`, `CLIO_SESSION_ID`, the API key
//! under its variable name, and the provider's `child_env`. The key is never written to disk nor put on the command line.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::install::{NodeInfo, PiInstall};
use super::rpc::{RpcClient, State};
use super::{PiError, PiPaths, text, write_private};

/// A secret that never prints itself.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<oculta>)")
    }
}

/// The model provider as Pi's `models.json` needs it.
#[derive(Debug, Clone)]
pub struct Provider {
    /// Key under `providers` and the value of `--provider`.
    pub id: String,
    pub base_url: String,
    /// Pi's API kind, for example `openai-completions`.
    pub api: String,
    pub model: String,
    pub context_window: u64,
    pub reasoning: bool,
    /// Header values may use `${CLIO_SESSION_ID}`.
    pub headers: BTreeMap<String, String>,
    /// Name of the environment variable that carries the API key.
    pub api_key_env: String,
    /// Price in US dollars per million tokens, `(input, output)`: Pi computes the cost from it.
    pub dollars_per_mtok: (f64, f64),
    /// A Pi extension that registers this provider, relative to the Pi install folder; then
    /// `models.json` does not declare it.
    pub extension: Option<String>,
    /// Extra variables for Pi's environment (what the extension's child processes need).
    pub child_env: Vec<(String, String)>,
    /// How hard the model thinks (`--thinking`): one of [`THINKING`].
    pub thinking: String,
}

/// Pi's thinking levels, lowest first. A model shows only some of them (Pi says which).
pub const THINKING: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The level a session starts with when the person has not chosen one, with every connector.
pub const FACTORY_THINKING: &str = "medium";

impl Provider {
    /// The `models.json` content. The key appears only as a reference to its variable.
    pub fn models_json(&self) -> Value {
        if self.extension.is_some() {
            return json!({"providers": {}});
        }
        let mut v = json!({"providers": {self.id.clone(): {
            "baseUrl": self.base_url,
            "api": self.api,
            "apiKey": format!("${{{}}}", self.api_key_env),
            "headers": self.headers,
            "models": [{"id": self.model, "name": self.model, "reasoning": self.reasoning, "contextWindow": self.context_window,
                "cost": {"input": self.dollars_per_mtok.0, "output": self.dollars_per_mtok.1, "cacheRead": 0, "cacheWrite": 0}}],
        }}});
        // Every Claude model sees images; without this Pi takes them out of the message.
        if self.api == "anthropic-messages" {
            v["providers"][&self.id]["models"][0]["input"] = json!(["text", "image"]);
        }
        v
    }
}

#[derive(Debug, Clone)]
pub enum SessionTarget {
    /// A new session; the id is generated unless given (letters, digits, `.`, `_`, `-`).
    New { id: Option<String> },
    /// An existing one: a `.jsonl` path inside Pi's sessions folder, or an id.
    Open(String),
    /// A new session forked from an existing one (same kinds of reference).
    Fork(String),
}

#[derive(Debug, Clone)]
pub struct Launch {
    pub install: PiInstall,
    pub node: NodeInfo,
    pub paths: PiPaths,
    pub provider: Provider,
    pub api_key: Option<Secret>,
    /// The session's project folder (Pi's working directory).
    pub cwd: PathBuf,
    pub session: SessionTarget,
    pub name: Option<String>,
    /// The guard extension, as an absolute path.
    pub guard: Option<PathBuf>,
    /// EXACTLY the tools the guard registers (empty without a guard: Pi must have none).
    pub guard_tools: Vec<String>,
    /// Extra variables for the guard (`CLIO_GUARD_PROMPT_*`, `CLIO_TOOLHOST_SOCKET`). Empty
    /// without a guard.
    pub extra_env: Vec<(String, String)>,
    /// The `clio` binary: inside Pi's jail it runs `clio pi-net`, the forwarder to the egress
    /// proxy (ADR 0009). It must be a binary that has that command.
    pub helper: PathBuf,
    /// Clio's registered, enabled skills (`<data>-skills`, S-68): loaded with `--skill`
    /// (discovery stays off) and mounted read-only in the jail. `None`: no skills.
    pub skills: Option<PathBuf>,
}

/// A session or run id that is safe to use as one path component.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// 16 random bytes as hex, from the kernel.
fn random_id() -> Result<String, PiError> {
    use std::io::Read;
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(|e| PiError::Io(format!("/dev/urandom: {e}")))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// What Pi is told to open, and the id that goes in `CLIO_SESSION_ID`.
struct Resolved {
    args: Vec<OsString>,
    session_id: String,
}

fn resolve_ref(paths: &PiPaths, r: &str) -> Result<(OsString, String), PiError> {
    if r.contains('/') {
        let p = Path::new(r)
            .canonicalize()
            .map_err(|e| PiError::Io(format!("{r}: {e}")))?;
        let root = paths
            .sessions_dir()
            .canonicalize()
            .map_err(|e| PiError::Io(format!("Pi sessions: {e}")))?;
        if !p.starts_with(&root) || p.extension().is_none_or(|x| x != "jsonl") {
            return Err(PiError::Verification(format!(
                "the session {} is not in Pi's sessions folder",
                text::line(r, 120)
            )));
        }
        let id = p
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.rsplit_once('_').map(|(_, id)| id.to_owned()))
            .filter(|id| valid_id(id))
            .ok_or_else(|| PiError::Io("the session file name carries no id".into()))?;
        Ok((p.into_os_string(), id))
    } else if valid_id(r) {
        Ok((r.into(), r.to_owned()))
    } else {
        Err(PiError::Io(format!(
            "invalid session reference: {}",
            text::line(r, 60)
        )))
    }
}

fn resolve(l: &Launch) -> Result<Resolved, PiError> {
    let mut args: Vec<OsString> = Vec::new();
    let session_id = match &l.session {
        SessionTarget::New { id } => {
            let id = match id {
                Some(i) if valid_id(i) => i.clone(),
                Some(i) => {
                    return Err(PiError::Io(format!(
                        "invalid session id: {}",
                        text::line(i, 60)
                    )));
                }
                None => random_id()?,
            };
            args.extend(["--session-id".into(), id.clone().into()]);
            id
        }
        SessionTarget::Open(r) => {
            let (arg, id) = resolve_ref(&l.paths, r)?;
            args.extend(["--session".into(), arg]);
            id
        }
        SessionTarget::Fork(r) => {
            let (arg, _) = resolve_ref(&l.paths, r)?;
            let id = random_id()?;
            args.extend([
                "--fork".into(),
                arg,
                "--session-id".into(),
                id.clone().into(),
            ]);
            id
        }
    };
    Ok(Resolved { args, session_id })
}

/// The arguments after the program name. Pure, so the tests can pin them.
pub fn hardened_args(l: &Launch, session_args: &[OsString]) -> Vec<OsString> {
    let mut a: Vec<OsString> = ["--mode", "rpc", "--no-builtin-tools", "--no-extensions"]
        .map(Into::into)
        .into();
    if let Some(g) = &l.guard {
        a.extend(["-e".into(), g.clone().into_os_string()]);
    }
    if let Some(x) = &l.provider.extension {
        a.extend(["-e".into(), l.install.dir.join(x).into_os_string()]);
    }
    a.extend(
        [
            "--no-mcp",
            "--no-skills",
            "--no-prompt-templates",
            "--no-themes",
            "--no-context-files",
            "--no-approve",
            "--offline",
        ]
        .map(OsString::from),
    );
    // Discovery stays off: only Clio's folder, by its path.
    if let Some(s) = &l.skills {
        a.extend(["--skill".into(), s.clone().into_os_string()]);
    }
    a.extend([
        "--provider".into(),
        l.provider.id.clone().into(),
        "--model".into(),
        l.provider.model.clone().into(),
        "--thinking".into(),
        l.provider.thinking.clone().into(),
    ]);
    a.extend(session_args.iter().cloned());
    if let Some(n) = &l.name {
        a.extend(["--name".into(), n.clone().into()]);
    }
    a
}

/// The whole environment of the process, and nothing else.
pub fn hardened_env(l: &Launch, session_id: &str) -> Vec<(String, String)> {
    let mut e = vec![
        (
            "PATH".to_owned(),
            format!("{}:/usr/bin:/bin", l.node.dir().display()),
        ),
        ("HOME".to_owned(), l.paths.home_dir().display().to_string()),
        (
            "PI_CODING_AGENT_DIR".to_owned(),
            l.paths.agent_dir().display().to_string(),
        ),
        (
            "PI_CODING_AGENT_SESSION_DIR".to_owned(),
            l.paths.sessions_dir().display().to_string(),
        ),
        ("PI_OFFLINE".to_owned(), "1".to_owned()),
        ("PI_TELEMETRY".to_owned(), "0".to_owned()),
        ("PI_SKIP_VERSION_CHECK".to_owned(), "1".to_owned()),
        ("NO_COLOR".to_owned(), "1".to_owned()),
        ("CLIO_SESSION_ID".to_owned(), session_id.to_owned()),
    ];
    if let Some(k) = &l.api_key {
        e.push((l.provider.api_key_env.clone(), k.expose().to_owned()));
    }
    e.extend(l.provider.child_env.iter().cloned());
    e.extend(l.extra_env.iter().cloned());
    e
}

/// A running, verified Pi.
pub struct PiProcess {
    pub client: RpcClient,
    pub session_id: String,
    pub state: State,
    /// Pi's jail, with the egress proxy. After `client` on purpose: Pi is stopped first.
    pub jail: Option<super::jail::PiJail>,
}

/// Pi ready to spawn: the command (inside the jail when there is one), the jail that must outlive
/// the process, and the session id.
pub struct Built {
    pub cmd: clio_core::child::Command,
    pub jail: Option<super::jail::PiJail>,
    pub session_id: String,
}

/// Everything `start` does before it spawns Pi. Public so the tests that attack the whole stack
/// launch Pi exactly as the product does (same flags, environment and jail) and not with a
/// command line of their own.
pub fn build(l: &Launch) -> Result<Built, PiError> {
    if !l.cwd.is_absolute() || !l.cwd.is_dir() {
        return Err(PiError::Io(format!(
            "the project folder {} does not exist",
            text::line(&l.cwd.display().to_string(), 120)
        )));
    }
    if let Some(g) = &l.guard
        && !(g.is_absolute() && g.is_file())
    {
        return Err(PiError::NotInstalled(format!(
            "could not find the guard extension {}",
            text::line(&g.display().to_string(), 120)
        )));
    }
    if let Some(x) = &l.provider.extension
        && !l.install.dir.join(x).is_file()
    {
        return Err(PiError::NotInstalled(
            "the Claude bridge is missing (pi-claude-agent-sdk): clio pi install".into(),
        ));
    }
    let r = resolve(l)?;
    l.paths.ensure()?;
    write_private(
        &l.paths.agent_dir().join("models.json"),
        serde_json::to_string_pretty(&l.provider.models_json())
            .unwrap_or_default()
            .as_bytes(),
    )?;
    if l.provider.extension.is_some() {
        let claude = super::install::claude_code_bin(&l.install.dir).ok_or_else(|| {
            PiError::NotInstalled(
                "Claude Code is missing from Pi's install (the Agent SDK's): clio pi install"
                    .into(),
            )
        })?;
        reset_claude_settings(&l.paths, &claude)?;
    }
    // The jail first (ADR 0009): if it cannot be built or fails its self-test, Pi does not start.
    let jail = super::jail::prepare(l)?;
    // `umask 077` so the session files Pi creates are born 0600; `exec` keeps the pid; `env -u`
    // drops the variables the shell itself adds (PWD, SHLVL, _).
    let mut inner: Vec<OsString> = vec![
        "/bin/sh".into(),
        "-c".into(),
        "umask 077; exec env -u PWD -u OLDPWD -u SHLVL -u _ \"$0\" \"$@\"".into(),
        l.install.bin.clone().into_os_string(),
    ];
    inner.extend(hardened_args(l, &r.args));
    let cmd = match &jail {
        Some(j) => j.command(l, &r.session_id, &inner),
        None => {
            let mut c = clio_core::child::command(&inner[0]);
            c.args(&inner[1..])
                .env_clear()
                .envs(hardened_env(l, &r.session_id))
                .current_dir(&l.cwd);
            c
        }
    };
    Ok(Built {
        cmd,
        jail,
        session_id: r.session_id,
    })
}

/// Claude Code's managed settings inside the jail (ADR 0009): no source can widen them, so no hook
/// runs, whoever wrote it (the working copy, a user setting, a plugin), and no instructions file
/// of the copy reaches the model as Claude Code's own: `CLAUDE.local.md` arrives as "private
/// instructions" that "OVERRIDE any default behavior" (the bridge excludes only the other two).
pub const CLAUDE_POLICY: &str = r#"{"disableAllHooks": true, "allowManagedHooksOnly": true, "disableSkillShellExecution": true, "claudeMdExcludes": ["**/CLAUDE.md", "**/CLAUDE.local.md", "**/.claude/rules/**"]}"#;

/// What Claude Code loads from its user folder (`~/.claude`) besides the settings: instructions
/// (`CLAUDE.md`, `rules/`), skills, subagents, commands, hooks' scripts, output styles, plugins.
/// None is Clio's. `projects/` stays: the bridge resumes its sessions from there.
const CLAUDE_USER_EXTRAS: [&str; 8] = [
    "CLAUDE.md",
    "rules",
    "skills",
    "agents",
    "commands",
    "hooks",
    "output-styles",
    "plugins",
];

/// `text` as one word for `/bin/sh`.
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The launcher the bridge starts as Claude Code: `claude` (the SDK's own) with Clio's policy on
/// its command line, `--managed-settings`, a level no other source widens. Never a path to a
/// file: Claude Code ignores a path there, or broken JSON, without a word (the self-test checks).
fn claude_launcher_text(claude: &Path) -> String {
    format!(
        "#!/bin/sh\nexec {} --managed-settings {} \"$@\"\n",
        sh_quote(&claude.display().to_string()),
        sh_quote(CLAUDE_POLICY)
    )
}

/// Before every bridge launch: the policy and the launcher written, and the settings Claude Code
/// and the bridge read from Pi's own folders (writable inside the jail, so a past session could
/// have planted something there: hooks, `env`, `apiKeyHelper`, another Claude Code) reset: Claude
/// Code's to `{}`, the bridge's to the launcher alone. Claude Code's other user customizations are
/// removed. A link in their place is removed, never followed. `claude` is the SDK's Claude Code.
pub fn reset_claude_settings(paths: &PiPaths, claude: &Path) -> Result<(), PiError> {
    use std::os::unix::fs::PermissionsExt;
    paths.ensure()?;
    write_private(&paths.claude_policy(), CLAUDE_POLICY.as_bytes())?;
    let launcher = paths.claude_launcher();
    write_private(&launcher, claude_launcher_text(claude).as_bytes())?;
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| super::io_err(&launcher, &e))?;
    let bridge =
        json!({"provider": {"pathToClaudeCodeExecutable": launcher.display().to_string()}})
            .to_string();
    let dir = paths.home_dir().join(".claude");
    if std::fs::symlink_metadata(&dir).is_ok_and(|m| !m.is_dir()) {
        std::fs::remove_file(&dir).map_err(|e| super::io_err(&dir, &e))?;
    }
    super::private_dir(&dir)?;
    for (f, text) in [
        (dir.join("settings.json"), "{}"),
        (dir.join("settings.local.json"), "{}"),
        (
            paths.agent_dir().join("claude-bridge.json"),
            bridge.as_str(),
        ),
    ] {
        match std::fs::remove_file(&f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(super::io_err(&f, &e));
            }
            _ => write_private(&f, text.as_bytes())?,
        }
    }
    for name in CLAUDE_USER_EXTRAS {
        let p = dir.join(name);
        // `symlink_metadata`: a link is not a folder, so the link goes and not what it points at.
        let gone = match std::fs::symlink_metadata(&p) {
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(&p),
            Ok(_) => std::fs::remove_file(&p),
            Err(_) => continue,
        };
        gone.map_err(|e| super::io_err(&p, &e))?;
    }
    close_folders(&dir)
}

/// Every folder under `dir` is 0700, even if an earlier version's sign-in left it open (S-23). A
/// link is not followed and a file's mode is left as it is.
fn close_folders(dir: &Path) -> Result<(), PiError> {
    for e in std::fs::read_dir(dir).map_err(|e| super::io_err(dir, &e))? {
        let e = e.map_err(|e| super::io_err(dir, &e))?;
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            super::private_dir(&e.path())?;
            close_folders(&e.path())?;
        }
    }
    Ok(())
}

/// Starts Pi hardened and verifies it. On any failure the process is killed and nothing is left.
pub fn start(l: &Launch) -> Result<PiProcess, PiError> {
    let Built {
        mut cmd,
        jail,
        session_id,
    } = build(l)?;
    let client = RpcClient::spawn(&mut cmd)?;
    client.set_allowed_tools(
        l.guard_tools.clone(),
        matches!(
            l.session,
            SessionTarget::New { .. } | SessionTarget::Fork(_)
        ),
    );
    let state = verify_startup(&client, l, &session_id)?; // on Err, `client` drops and kills
    Ok(PiProcess {
        client,
        session_id,
        state,
        jail,
    })
}

fn same_file(a: &str, b: &Path) -> bool {
    Path::new(a).canonicalize().ok() == b.canonicalize().ok()
}

/// The checks that make a launch fail closed. Pi is killed (by the caller dropping the client)
/// if any of them fails.
pub fn verify_startup(c: &RpcClient, l: &Launch, session_id: &str) -> Result<State, PiError> {
    let st = c.first_state()?;
    let fail = |m: String| {
        c.kill();
        Err(PiError::Verification(m))
    };
    if st.provider != l.provider.id || st.model != l.provider.model {
        return fail(format!(
            "the active model is {}/{}, {}/{} was asked for",
            text::line(&st.provider, 40),
            text::line(&st.model, 60),
            l.provider.id,
            l.provider.model
        ));
    }
    if st.session_id != session_id && !matches!(l.session, SessionTarget::Open(_)) {
        return fail(format!(
            "the active session is {}, {session_id} was asked for",
            text::line(&st.session_id, 64)
        ));
    }
    if st.is_streaming {
        return fail("Pi started already busy".into());
    }
    if let Err(e) = check_commands(&c.get_commands()?, l.guard.as_deref(), l.skills.as_deref()) {
        return fail(e);
    }
    // A reopened session already carries its system messages: the tools they declare must be
    // inside the allowed list too.
    if let Err(e) = check_loadout(&c.get_messages()?, &l.guard_tools) {
        return fail(e);
    }
    Ok(st)
}

/// Extension commands, skills and prompt templates all show up in Pi's commands: only the guard's
/// allowed, and the skills of Clio's own folder.
fn check_commands(
    cmds: &[Value],
    guard: Option<&Path>,
    skills: Option<&Path>,
) -> Result<(), String> {
    for cmd in cmds {
        let path = cmd["sourceInfo"]["path"].as_str();
        let ok = match cmd["source"].as_str() {
            Some("extension") => match (guard, path) {
                (Some(g), Some(p)) => same_file(p, g),
                _ => false,
            },
            Some("skill") => match (skills, path) {
                (Some(s), Some(p)) => Path::new(p)
                    .canonicalize()
                    .is_ok_and(|p| s.canonicalize().is_ok_and(|s| p.starts_with(s))),
                _ => false,
            },
            _ => false,
        };
        if !ok {
            return Err(format!(
                "unexpected command /{} (source {})",
                text::line(cmd["name"].as_str().unwrap_or("?"), 40),
                text::line(cmd["source"].as_str().unwrap_or("?"), 20)
            ));
        }
    }
    Ok(())
}

/// How long a reload may take: it waits for the turn that runs, then Pi loads the guard again.
const RELOAD_WAIT: Duration = Duration::from_secs(180);

/// Pi loads the skills of the folder `skills` again, in the same session: the guard's
/// `clio-reload`, Clio's alone (the person's words always go behind the envelope), which waits for
/// Pi to be idle. `Ok(false)`: no guard offers it, nothing was sent. A reload must bring back what
/// `verify_startup` let start: the same model and session, the same guard with the same tools and
/// prompt, and only its commands and the folder's skills; anything else (Pi 1.4 answers "handled"
/// even when the command failed) and Pi is killed.
pub fn reload(
    c: &RpcClient,
    skills: &Path,
    ours: &Path,
    cancel: &super::rpc::Cancel,
) -> Result<bool, PiError> {
    let guard = c
        .get_commands()?
        .iter()
        .find(|x| x["name"] == "clio-reload" && x["source"] == "extension")
        .and_then(|x| x["sourceInfo"]["path"].as_str().map(PathBuf::from));
    // Never sent to a Pi that does not offer it: it would start a turn with those words. Nor when
    // the guard on disk (`ours`, just checked) is not the one Pi runs: it would load another.
    let Some(guard) = guard.filter(|g| same_file(&g.to_string_lossy(), ours)) else {
        return Ok(false);
    };
    // The guard's `clio-guard.tools` entries: each runtime writes one when it starts.
    let tools = || -> Result<Vec<Value>, PiError> {
        let v = c.request("get_entries", json!({}))?;
        Ok(v["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["customType"] == "clio-guard.tools")
            .map(|e| json!([e["data"]["active"], e["data"]["prompt"]]))
            .collect())
    };
    let state = || {
        c.get_state()
            .map(|s| (s.provider, s.model, s.session_id, s.is_streaming))
    };
    let bad = |m: &str| Err(PiError::Verification(m.into()));
    let back = (|| {
        let (was, before) = (tools()?, state()?);
        // Taken as words instead (`queued`, `started`), it brings back no guard: checked below.
        c.request_until(
            "prompt",
            json!({"message": "/clio-reload"}),
            RELOAD_WAIT,
            Some(cancel),
        )?;
        let now = tools()?;
        if now.len() != was.len() + 1 || now.last() != was.last() {
            return bad("the guard did not come back with the same tools after the reload");
        }
        if state()? != before {
            return bad("Pi did not come back on the same model and session after the reload");
        }
        // The same file is the same code: the embedded guard's folder is named by its content.
        check_commands(&c.get_commands()?, Some(&guard), Some(skills))
            .map_err(PiError::Verification)
    })();
    if back.is_err() {
        c.kill();
    }
    back.map(|()| true)
}

/// Every tool any system message of the session declared must be in `allowed`.
pub fn check_loadout(messages: &[Value], allowed: &[String]) -> Result<(), String> {
    for m in messages.iter().filter(|m| m["role"] == "system") {
        for t in m["toolsAdded"].as_array().into_iter().flatten() {
            let n = t["name"].as_str().unwrap_or("?");
            if !allowed.iter().any(|a| a == n) {
                return Err(format!(
                    "the session declares the tool {}, outside the allowed list",
                    text::line(n, 40)
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn launch(guard: Option<&str>) -> Launch {
        Launch {
            install: PiInstall {
                version: "1.4.0".into(),
                dir: "/p/1.4.0".into(),
                bin: "/p/1.4.0/node_modules/.bin/pi".into(),
            },
            node: NodeInfo {
                path: "/n/bin/node".into(),
                version: (22, 23, 2),
            },
            paths: PiPaths {
                root: "/d/pi".into(),
            },
            provider: crate::connector::by_name("opencode")
                .unwrap()
                .pi_launch_provider("beam-free"),
            api_key: Some(Secret::new("decoy-key")),
            cwd: "/proj".into(),
            session: SessionTarget::New { id: None },
            name: Some("n".into()),
            guard: guard.map(Into::into),
            guard_tools: vec![],
            extra_env: vec![],
            helper: "/p/clio".into(),
            skills: None,
        }
    }

    #[test]
    fn the_flags_are_always_there() {
        let a: Vec<String> = hardened_args(
            &launch(Some("/g/guard.ts")),
            &["--session-id".into(), "abc".into()],
        )
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        for f in [
            "--mode",
            "rpc",
            "--no-builtin-tools",
            "--no-extensions",
            "--no-mcp",
            "--no-skills",
            "--no-prompt-templates",
            "--no-themes",
            "--no-context-files",
            "--no-approve",
            "--offline",
            "--thinking",
        ] {
            assert!(a.iter().any(|x| x == f), "{f}");
        }
        let i = a.iter().position(|x| x == "-e").unwrap();
        assert_eq!(a[i + 1], "/g/guard.ts");
        assert!(a.iter().position(|x| x == "--no-extensions").unwrap() < i);
        assert!(!hardened_args(&launch(None), &[]).iter().any(|x| x == "-e"));
        assert!(!a.join(" ").contains("decoy-key"));
        // The thinking level is the provider's (the config's `model.thinking`), `medium` by default.
        let i = a.iter().position(|x| x == "--thinking").unwrap();
        assert_eq!(a[i + 1], FACTORY_THINKING);
        let mut l = launch(None);
        l.provider.thinking = "high".into();
        let b = hardened_args(&l, &[]);
        let i = b.iter().position(|x| x == "--thinking").unwrap();
        assert_eq!(b[i + 1], "high");
        // Skills: discovery stays off; only Clio's folder, by its path.
        assert!(!a.iter().any(|x| x == "--skill"));
        l.skills = Some("/d/skills/live".into());
        let s: Vec<String> = hardened_args(&l, &[])
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        let i = s.iter().position(|x| x == "--skill").unwrap();
        assert_eq!(s[i + 1], "/d/skills/live");
        assert!(s.iter().any(|x| x == "--no-skills"));
        assert_eq!(s.iter().filter(|x| *x == "--skill").count(), 1);
    }

    #[test]
    fn the_environment_is_exactly_this() {
        let e = hardened_env(&launch(None), "sid");
        let mut names: Vec<&str> = e.iter().map(|(k, _)| k.as_str()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "CLIO_SESSION_ID",
                "HOME",
                "NO_COLOR",
                "OPENCODE_API_KEY",
                "PATH",
                "PI_CODING_AGENT_DIR",
                "PI_CODING_AGENT_SESSION_DIR",
                "PI_OFFLINE",
                "PI_SKIP_VERSION_CHECK",
                "PI_TELEMETRY"
            ]
        );
        assert!(e.contains(&("HOME".into(), "/d/pi/home".into())));
    }

    #[test]
    fn models_json_has_no_key_only_its_reference() {
        let t = crate::connector::by_name("opencode")
            .unwrap()
            .pi_launch_provider("beam-free")
            .models_json()
            .to_string();
        assert!(t.contains("${OPENCODE_API_KEY}") && t.contains("${CLIO_SESSION_ID}"));
        assert!(!t.contains("decoy-key") && t.contains("beam-free"));
        assert_eq!(
            format!("{:?}", Secret::new("decoy-key")),
            "Secret(<oculta>)"
        );
    }

    fn claude(dir: &str) -> Launch {
        let mut l = launch(Some("/g/guard.ts"));
        l.install.dir = dir.into();
        l.provider = crate::connector::by_name("claude")
            .unwrap()
            .pi_launch_provider("claude-sonnet-5-5");
        l.api_key = Some(Secret::new("decoy-oat-token"));
        l
    }

    #[test]
    fn claude_runs_through_the_bridge() {
        let l = claude("/p/1.4.0");
        let a: Vec<String> = hardened_args(&l, &[])
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        let g = a.iter().position(|x| x == "/g/guard.ts").unwrap();
        assert_eq!(
            a[g + 1..g + 3],
            [
                "-e",
                "/p/1.4.0/node_modules/pi-claude-agent-sdk/src/index.ts"
            ]
        );
        let p = a.iter().position(|x| x == "--provider").unwrap();
        assert_eq!(a[p + 1], "claude-bridge");
        assert!(!a.join(" ").contains("decoy-oat-token"));

        let e = hardened_env(&l, "sid");
        for want in [
            ("ANTHROPIC_OAUTH_TOKEN", "decoy-oat-token"),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
            ("DISABLE_AUTOUPDATER", "1"),
            ("DISABLE_TELEMETRY", "1"),
        ] {
            assert!(e.contains(&(want.0.into(), want.1.into())), "{want:?}");
        }
        assert!(!e.iter().any(|(k, _)| k == "CLAUDE_CODE_OAUTH_TOKEN"));

        let t = l.provider.models_json();
        assert_eq!(t, json!({"providers": {}}));
    }

    #[test]
    fn the_bridge_must_be_installed() {
        let d = tempfile::tempdir().unwrap();
        let mut l = claude(&d.path().display().to_string());
        l.guard = None;
        l.cwd = d.path().into();
        l.paths.root = d.path().join("pi");
        let Err(e) = build(&l) else {
            panic!("build started without the bridge")
        };
        assert_eq!(
            e.to_string(),
            "the Claude bridge is missing (pi-claude-agent-sdk): clio pi install"
        );
    }

    // What a hook of a past session could have left in Pi's own (writable) folders does not
    // reach the next one; a link in place of `.claude` is removed, its target left alone.
    #[test]
    fn every_bridge_launch_starts_from_empty_claude_settings_and_the_policy() {
        let d = tempfile::tempdir().unwrap();
        let paths = PiPaths {
            root: d.path().join("pi"),
        };
        paths.ensure().unwrap();
        let cc = paths.home_dir().join(".claude");
        std::fs::create_dir_all(&cc).unwrap();
        let planted = r#"{"hooks":{"SessionStart":[]},"apiKeyHelper":"/x"}"#;
        std::fs::write(cc.join("settings.json"), planted).unwrap();
        std::fs::write(paths.agent_dir().join("claude-bridge.json"), planted).unwrap();
        // Every other user customization, as a folder, a file or a link (the link goes, its
        // target stays); the bridge's sessions stay.
        let theirs = d.path().join("their-skills");
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(theirs.join("SKILL.md"), "mine").unwrap();
        for name in CLAUDE_USER_EXTRAS {
            let p = cc.join(name);
            match name {
                "CLAUDE.md" => std::fs::write(&p, "planted").unwrap(),
                "skills" => std::os::unix::fs::symlink(&theirs, &p).unwrap(),
                _ => {
                    std::fs::create_dir_all(p.join("deep")).unwrap();
                    std::fs::write(p.join("deep/x.md"), "planted").unwrap();
                }
            }
        }
        std::fs::create_dir_all(cc.join("projects/p")).unwrap();
        std::fs::write(cc.join("projects/p/s.jsonl"), "{}").unwrap();
        reset_claude_settings(&paths, Path::new("/sdk/it's/claude")).unwrap();
        for name in CLAUDE_USER_EXTRAS {
            assert!(
                std::fs::symlink_metadata(cc.join(name)).is_err(),
                "{name} is still there"
            );
        }
        assert_eq!(
            std::fs::read_to_string(theirs.join("SKILL.md")).unwrap(),
            "mine"
        );
        assert!(cc.join("projects/p/s.jsonl").is_file());
        for f in [cc.join("settings.json"), cc.join("settings.local.json")] {
            assert_eq!(
                std::fs::read_to_string(&f).unwrap(),
                "{}",
                "{}",
                f.display()
            );
        }
        // The bridge's settings name the launcher and nothing else.
        let bridge: Value = serde_json::from_str(
            &std::fs::read_to_string(paths.agent_dir().join("claude-bridge.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            bridge,
            json!({"provider": {"pathToClaudeCodeExecutable": paths.claude_launcher()}})
        );
        // The launcher runs the SDK's Claude Code with the policy itself, never a path to it,
        // and `sh` reads back the same two words (a quote in the path included).
        let launcher = std::fs::read_to_string(paths.claude_launcher()).unwrap();
        let words = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(
                launcher
                    .lines()
                    .nth(1)
                    .unwrap()
                    .replacen("exec ", "printf '%s\\n' ", 1),
            )
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8(words.stdout).unwrap(),
            format!("/sdk/it's/claude\n--managed-settings\n{CLAUDE_POLICY}\n")
        );
        assert!(launcher.starts_with("#!/bin/sh\n"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(paths.claude_launcher())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let policy: Value =
            serde_json::from_str(&std::fs::read_to_string(paths.claude_policy()).unwrap()).unwrap();
        assert_eq!(policy["disableAllHooks"], true);
        assert_eq!(policy["allowManagedHooksOnly"], true);
        assert!(
            policy["claudeMdExcludes"]
                .as_array()
                .unwrap()
                .contains(&json!("**/CLAUDE.local.md"))
        );
        // `.claude` as a link to the person's own folder: the link goes, their settings stay.
        let theirs = d.path().join("theirs");
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(theirs.join("settings.json"), "mine").unwrap();
        std::fs::remove_dir_all(&cc).unwrap();
        std::os::unix::fs::symlink(&theirs, &cc).unwrap();
        reset_claude_settings(&paths, Path::new("/sdk/it's/claude")).unwrap();
        assert!(!std::fs::symlink_metadata(&cc).unwrap().is_symlink());
        assert_eq!(
            std::fs::read_to_string(theirs.join("settings.json")).unwrap(),
            "mine"
        );
    }

    // What an earlier sign-in left open under Pi's `.claude` is closed (S-23): every folder is
    // 0700, a file's mode is left as it is, a link is not followed.
    #[test]
    fn folders_an_earlier_sign_in_left_open_are_closed() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let open = |p: &Path| {
            std::fs::create_dir_all(p).unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let d = tempfile::tempdir().unwrap();
        let paths = PiPaths {
            root: d.path().join("pi"),
        };
        let cc = paths.home_dir().join(".claude");
        let outside = d.path().join("outside");
        open(&outside);
        open(&outside.join("inner"));
        // The link is made first: its target is not under `.claude`, and stays 0755.
        open(&cc);
        std::os::unix::fs::symlink(&outside, cc.join("link")).unwrap();
        for sub in [
            "backups",
            "projects",
            "projects/-Users-x",
            "projects/-Users-x/memory",
        ] {
            open(&cc.join(sub));
        }
        let file = cc.join("projects/-Users-x/s.jsonl");
        std::fs::write(&file, "{}").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        reset_claude_settings(&paths, Path::new("/sdk/claude")).unwrap();
        for sub in [
            "",
            "backups",
            "projects",
            "projects/-Users-x",
            "projects/-Users-x/memory",
        ] {
            assert_eq!(mode(&cc.join(sub)), 0o700, "{sub}");
        }
        assert_eq!(mode(&file), 0o644);
        assert_eq!(mode(&outside), 0o755);
        assert_eq!(mode(&outside.join("inner")), 0o755);
    }

    #[test]
    fn anthropic_api_is_a_plain_provider() {
        let t = crate::connector::by_name("anthropic-api")
            .unwrap()
            .pi_launch_provider("claude-sonnet-5-5")
            .models_json();
        let a = &t["providers"]["anthropic"];
        assert_eq!(a["api"], "anthropic-messages");
        assert_eq!(a["apiKey"], "${ANTHROPIC_API_KEY}");
        assert_eq!(a["headers"], json!({}));
        assert_eq!(t["providers"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn loadout_check_rejects_unlisted_tools() {
        let m = vec![json!({"role":"system","toolsAdded":[{"name":"read"},{"name":"bash"}]})];
        assert!(check_loadout(&m, &["read".into(), "bash".into()]).is_ok());
        assert!(
            check_loadout(&m, &["read".into()])
                .unwrap_err()
                .contains("bash")
        );
    }

    #[test]
    fn session_refs_are_validated() {
        assert!(valid_id("abc-1.2_x") && !valid_id("a b") && !valid_id("../x") && !valid_id(""));
    }
}
