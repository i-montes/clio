//! Host mode: what the list (`ask`) sets aside waits here for the person, in
//! `state/pending/<id>.json`. Nothing set aside runs until the person approves it, and then it
//! runs as it was saved (same hash), once, and never after it expired (24 hours). The person's yes
//! and a permission window's (`grant`) go through the same functions here; `granted` says which.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use clio_node::Action;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::ask::Class;
use crate::host::{Host, MAX_TIMEOUT_SECS, log_line, now_ms};
use crate::{BlockEdit, DecisionOut, Judging, MemoryPort, Request, Response, ToolHost, lock};

const DAY_MS: i64 = 24 * 3600 * 1000;
/// How many items of one session may wait for the person at once.
pub const MAX_WAITING: usize = 100;
/// An item this long past its time (answered or not) is removed when the store is read.
const KEEP_MS: i64 = 7 * DAY_MS;
/// What is kept of an approved action's output.
const TAIL_BYTES: usize = 4000;
/// How long the reason of a secret request may be.
const MAX_WHY: usize = 200;

/// What an approved call ran into: ok, its text, its data, and whether that text is outside text.
pub(crate) type Ran = (bool, String, Value, bool);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub id: String,
    pub class: Class,
    pub tool: String,
    /// As the action was asked for, paths absolute.
    pub args: Value,
    /// Over tool and canonical args: an action changed on disk does not run.
    pub hash: String,
    /// The command or the path, scrubbed, as it was set aside: for the log. What is shown and
    /// approved is `shown`, from `args`; `approve` refuses when the two no longer agree.
    pub what: String,
    pub run: String,
    pub session: String,
    pub created_ms: i64,
    /// The order it was set aside in this store, for items of the same millisecond (filled by
    /// `set_aside`; 0 in items older than it, which then go by id).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub seq: u64,
    pub expires_ms: i64,
    pub state: State,
    /// Why it waits when its class alone would not say it (a suspect session reaching out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What kind of act it is (`learned`, S-95), when it is one whose yes counts and the
    /// conversation is one where it does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<crate::learned::Kind>,
    /// Approved by the permission window of this id (`grant`), not by the person's own yes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Waiting,
    Done {
        exit_code: Option<i64>,
        /// The tail of the output, cleaned.
        output_tail: String,
    },
    Rejected,
    Expired,
    /// A secret request the person answered: the value went to the vault (and nowhere else).
    Stored,
}

/// `request_secret`: where its requests wait (`state`, as the actions set aside), the run they
/// belong to and the vault's person socket (only `Status` and `List` are asked, at request time).
#[derive(Debug, Clone)]
pub struct SecretCfg {
    pub state: PathBuf,
    pub run: String,
    pub person: PathBuf,
}

/// What a secret request asks for: name, destination (`tool:domain`) and why.
pub fn secret_of(p: &Pending) -> Option<(&str, &str, &str)> {
    let s = |k: &str| p.args.get(k).and_then(Value::as_str).unwrap_or("");
    (p.class == Class::Secret).then(|| (s("name"), s("destination"), s("why")))
}

/// A change to one of the person's blocks, as it was set aside: the block, the action (`add`,
/// `replace`, `remove`), the text to write and, for replace and remove, the entry and what it said
/// then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockChange<'a> {
    pub name: &'a str,
    pub action: &'a str,
    pub text: Option<&'a str>,
    pub id: Option<i64>,
    pub old: Option<&'a str>,
}

/// What block change `p` would write, read from its arguments (never from `what`).
pub fn block_of(p: &Pending) -> Option<BlockChange<'_>> {
    let s = |k: &str| p.args.get(k).and_then(Value::as_str);
    (p.class == Class::Memory).then(|| BlockChange {
        name: s("name").unwrap_or(""),
        action: s("action").unwrap_or(""),
        text: s("text"),
        id: p.args.get("id").and_then(Value::as_i64),
        old: s("old"),
    })
}

/// The person approves block change `id`: it is written as it was stored (same hash), with the
/// person's authority, through the same port a clean session writes with, and once. A replace or
/// a remove whose entry is gone or no longer says what it said when it was asked writes nothing.
/// The model has no way here: only the person's `clio` calls this, outside the jail.
pub fn approve_block(
    state: &Path,
    id: &str,
    now_ms: i64,
    port: &dyn MemoryPort,
    granted: Option<&str>,
) -> Result<Pending, String> {
    let mut p = check(state, id, now_ms)?;
    if let Some(why) = crate::grant::origin_refuses(state, &p, granted) {
        return Err(why);
    }
    let Some(b) = block_of(&p) else {
        return Err(format!("{id} is not a change to a block"));
    };
    if hash_of(&p.tool, &p.args) != p.hash {
        return Err(format!(
            "{id} changed after it was set aside: nothing was written"
        ));
    }
    let edit = match (b.action, b.id, b.text) {
        ("add", None, Some(t)) => BlockEdit::Add(t.to_owned()),
        ("replace", Some(n), Some(t)) => BlockEdit::Replace(n, t.to_owned()),
        ("remove", Some(n), None) => BlockEdit::Remove(n),
        _ => return Err(format!("{id} is damaged: nothing was written")),
    };
    let name = b.name.to_owned();
    if let Some(n) = b.id {
        let now = port.block(&name)?;
        if !now
            .iter()
            .any(|e| e.id == n && Some(e.text.as_str()) == b.old)
        {
            return Err(format!(
                "entry m{n} of «{name}» changed or is gone since this was asked: nothing was written"
            ));
        }
    }
    // Claimed before it is written: a second approval, even from another process, finds it.
    let _taken = claim(state, id).map_err(|_| format!("{id} was already answered"))?;
    let judging = Judging {
        tainted: false,
        session: p.session.clone(),
    };
    let written = port.block_edit(&name, &edit, &judging).inspect_err(|_| {
        // Nothing was written: it still waits.
        let _ = fs::remove_file(dir(state).join(format!("{id}.ran")));
    })?;
    let done = if matches!(edit, BlockEdit::Remove(_)) {
        format!(
            "removed from «{name}»: m{} is in quarantine, the person can restore it",
            written.id
        )
    } else {
        format!("saved in «{name}» as m{}", written.id)
    };
    p.state = State::Done {
        exit_code: None,
        output_tail: done,
    };
    p.granted = granted.map(str::to_owned);
    save(state, &p)?;
    if let Err(e) = log_line(
        state,
        &p.run,
        &p.session,
        &p.tool,
        &p.what,
        false,
        "approved",
        approved_rule(granted, "host/approved"),
        None,
    ) {
        eprintln!("clio-toolhost: the action log lost a line: {e}");
    }
    Ok(p)
}

/// Name, description, SKILL.md and the other files (`path`, `content`) of a skill set aside.
pub type SkillOf<'a> = (&'a str, &'a str, &'a str, Vec<(&'a str, &'a str)>);

/// What a skill waiting to be registered is, read from its arguments: name, description, SKILL.md
/// and its files (`path`, `content`).
pub fn skill_of(p: &Pending) -> Option<SkillOf<'_>> {
    made_of(p, Class::Skill)
}

/// A service waiting to be registered (S-69), read the same way: name, description, its
/// `service.json` (kept as `skill_md`) and its files.
pub fn service_of(p: &Pending) -> Option<SkillOf<'_>> {
    made_of(p, Class::Service)
}

/// An agent service waiting (S-78): a service item whose manifest is an agent's. The person's
/// own yes answers it, never a window's; bypass's only for one that reads (`approve_made`).
pub fn is_agent(p: &Pending) -> bool {
    service_of(p).is_some_and(|(_, _, md, _)| {
        serde_json::from_str::<crate::services::Manifest>(md)
            .is_ok_and(|m| crate::services::is_agent(&m))
    })
}

/// Agent service `p` reaches none of the person's files (S-78): no `reads`; its `writes` new at
/// the first box and, at the keep box, made by its first yes and holding only what its trial wrote
/// (`services::bypass_writes_ok`); every web tool only reads, on a server with no files
/// (`mcp::web_reads_only`). Its servers and trials are looked up beside `state` (`<data>/host`,
/// `<data>/mcp`, `<data>/services`): anywhere else none is found and it is no.
fn agent_reaches_no_files(state: &Path, p: &Pending) -> bool {
    let (Some(m), Some(data)) = (
        service_of(p)
            .and_then(|(_, _, md, _)| serde_json::from_str::<crate::services::Manifest>(md).ok()),
        state.parent(),
    ) else {
        return false;
    };
    let trial = match trial_of(p) {
        None => None,
        Some(run) => match crate::services::trial_files(&data.join("services"), run) {
            Some(t) => Some(t),
            None => return false,
        },
    };
    m.reads.is_empty()
        && crate::services::bypass_writes_ok(
            &m.writes,
            trial.as_ref().map(|(f, made)| (&f[..], &made[..])),
        )
        && m.agent
            .is_some_and(|a| crate::mcp::web_reads_only(&data.join("mcp"), &a.web))
}

/// An agent service's trial (`args["trial"]`): the trial's run id (the keep box), or
/// `unchanged` (only its schedule, limits or model changed: no trial); `None`: the first box,
/// whose yes tries it.
pub fn trial_of(p: &Pending) -> Option<&str> {
    p.args.get("trial").and_then(Value::as_str)
}

/// An MCP server waiting to be installed (S-70): name, description, its `mcp.json` (kept as
/// `skill_md`) and no files. npm's facts about it are `p.args["npm"]`.
pub fn mcp_of(p: &Pending) -> Option<SkillOf<'_>> {
    made_of(p, Class::Mcp)
}

fn made_of(p: &Pending, class: Class) -> Option<SkillOf<'_>> {
    let s = |k: &str| p.args.get(k).and_then(Value::as_str).unwrap_or("");
    let files = p.args["files"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|f| {
                    let g = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("");
                    (g("path"), g("content"))
                })
                .collect()
        })
        .unwrap_or_default();
    // A request about what Clio created (`manage`) shares the class, never the shape.
    (p.class == class && !crate::manage::is_manage(p))
        .then(|| (s("name"), s("description"), s("skill_md"), files))
}

/// The person's `clio` sets aside a reviewed skill draft (S-68): `args` holds the whole draft
/// (name, description, `skill_md`, `files`, `sha256`, `draft`), `reason` why it waits. Same store
/// as the rest; the model has no way here.
pub fn set_aside_skill(
    state: &Path,
    run: &str,
    session: &str,
    args: Value,
    reason: &str,
) -> Result<Pending, String> {
    set_aside_made(
        state,
        (run, session),
        args,
        reason,
        (Class::Skill, "skill_write"),
    )
}

/// A reviewed service draft, as `set_aside_skill` (S-69): it always waits for the person.
pub fn set_aside_service(
    state: &Path,
    run: &str,
    session: &str,
    args: Value,
    reason: &str,
) -> Result<Pending, String> {
    set_aside_made(
        state,
        (run, session),
        args,
        reason,
        (Class::Service, "service_write"),
    )
}

/// A skill from outside (`skill_add`, the design of 2026-11-20): `args` as
/// `skill_add::prepare` made them. It waits for the person's own yes, always.
pub fn set_aside_added(
    state: &Path,
    run: &str,
    session: &str,
    args: Value,
) -> Result<Pending, String> {
    set_aside_made(
        state,
        (run, session),
        args,
        crate::skill_add::WAITS,
        (Class::Skill, crate::skill_add::TOOL),
    )
}

/// The tool of a request for a catalog server's token (S-70): class `secret`, answered in the chat's
/// box as any secret, every word of it from Clio's catalog.
pub const TOKEN_TOOL: &str = "mcp_token";

/// Leaves, for `session` of `run`, the request for secret `s` of catalog server `e`, bound to
/// `mcp:<its host>`: one waits per secret (this session's is kept; another's gives way to it).
pub fn request_token(
    state: &Path,
    (run, session): (&str, &str),
    e: &crate::catalog::Entry,
    s: &crate::catalog::Secret,
) -> Result<Pending, String> {
    let why = crate::catalog::token_why(e, s);
    request_server_secret(state, (run, session), &e.name, (&s.name, &s.host), &why)
}

/// Leaves, for `session` of `run`, the request for secret `name` of MCP server `server`, bound to
/// `mcp:<host>`, with `why` (Clio's words, never the model's or a server's): one waits per secret
/// (this session's is kept; another's gives way to it). A catalog server's token and a remote
/// server's key alike.
pub fn request_server_secret(
    state: &Path,
    (run, session): (&str, &str),
    server: &str,
    (name, host): (&str, &str),
    why: &str,
) -> Result<Pending, String> {
    for o in list(state) {
        if o.tool == TOKEN_TOOL
            && o.state == State::Waiting
            && o.args["name"] == name
            && (o.run != run || o.session != session)
        {
            let _ = reject(state, &o.id);
        }
    }
    let now = now_ms();
    set_aside(
        state,
        Pending {
            id: String::new(),
            class: Class::Secret,
            tool: TOKEN_TOOL.into(),
            args: json!({
                "name": name,
                "destination": format!("mcp:{host}"),
                "why": why,
                "server": server,
            }),
            hash: String::new(),
            what: name.to_owned(),
            run: run.to_owned(),
            session: session.to_owned(),
            created_ms: now,
            seq: 0,
            expires_ms: now + DAY_MS,
            state: State::Waiting,
            reason: None,
            kinds: vec![],
            granted: None,
        },
    )
}

/// One waiting `secret` item (tool `ssh::UNLOCK_TOOL`) for `key`, unless one for this key and
/// `start_ms` exists in any state: `Ok(None)`. So a key is asked for once per start of Clio's ssh
/// agent, every word of the box Clio's own.
pub fn request_ssh_unlock(
    state: &Path,
    (run, session): (&str, &str),
    key: &Path,
    start_ms: i64,
) -> Result<Option<Pending>, String> {
    let path = key.to_string_lossy();
    if list(state).iter().any(|o| {
        o.tool == crate::ssh::UNLOCK_TOOL && o.args["key"] == *path && o.args["start"] == start_ms
    }) {
        return Ok(None);
    }
    let now = now_ms();
    set_aside(
        state,
        Pending {
            id: String::new(),
            class: Class::Secret,
            tool: crate::ssh::UNLOCK_TOOL.into(),
            args: json!({
                "name": key.file_name().unwrap_or_default().to_string_lossy(),
                "destination": crate::ssh::UNLOCK_DESTINATION,
                "why": crate::ssh::UNLOCK_WHY,
                "key": path,
                "start": start_ms,
            }),
            hash: String::new(),
            what: key
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            run: run.to_owned(),
            session: session.to_owned(),
            created_ms: now,
            seq: 0,
            expires_ms: now + DAY_MS,
            state: State::Waiting,
            reason: None,
            kinds: vec![],
            granted: None,
        },
    )
    .map(Some)
}

/// The names the vault on the person's socket holds; `Err`: why nothing can be stored now.
pub(crate) fn vault_names(cfg: &SecretCfg) -> Result<Vec<String>, String> {
    // The person's socket, and only to ask whether the vault is open and what names it has.
    let vault =
        clio_vault::VaultClient::new(&cfg.person).with_timeout(std::time::Duration::from_secs(5));
    let open = vault
        .call(&clio_vault::proto::Request::Status)
        .ok()
        .and_then(|r| r.data)
        .map(|d| d["locked"].as_bool() == Some(false));
    match open {
        None => return Err(
            "the vault is not running, so nothing can be stored: only the person can start it, with their passphrase; say so once and go on with what does not need it".into(),
        ),
        Some(false) => return Err(
            "the vault is locked, so nothing can be stored: only the person can unlock it, with their passphrase; say so once and go on with what does not need it".into(),
        ),
        Some(true) => {}
    }
    vault
        .call(&clio_vault::proto::Request::List)
        .ok()
        .filter(|r| r.ok)
        .and_then(|r| r.data)
        .and_then(|d| {
            d.as_array().map(|a| {
                a.iter()
                    .filter_map(|m| m["name"].as_str().map(str::to_owned))
                    .collect()
            })
        })
        .ok_or_else(|| "the vault did not say which secrets it has: go on with the rest and try this once more later in the task".into())
}

/// An MCP server the model proposed, with npm's facts (S-70): it always waits for the person.
pub fn set_aside_mcp(
    state: &Path,
    run: &str,
    session: &str,
    args: Value,
    reason: &str,
) -> Result<Pending, String> {
    set_aside_made(
        state,
        (run, session),
        args,
        reason,
        (Class::Mcp, "mcp_propose"),
    )
}

fn set_aside_made(
    state: &Path,
    (run, session): (&str, &str),
    args: Value,
    reason: &str,
    (class, tool): (Class, &str),
) -> Result<Pending, String> {
    let rule = match class {
        Class::Service => "services/aside",
        Class::Mcp => "mcp/aside",
        _ => "skills/aside",
    };
    let now = now_ms();
    let name = args["name"].as_str().unwrap_or("").to_owned();
    let p = Pending {
        id: String::new(),
        class,
        tool: tool.into(),
        args,
        hash: String::new(),
        what: name,
        run: run.to_owned(),
        session: session.to_owned(),
        created_ms: now,
        seq: 0,
        expires_ms: now + DAY_MS,
        state: State::Waiting,
        reason: Some(reason.to_owned()),
        kinds: vec![],
        granted: None,
    };
    let p = set_aside(state, p)?;
    if let Err(e) = log_line(
        state, run, session, &p.tool, &p.what, false, "aside", rule, None,
    ) {
        eprintln!("clio-toolhost: the action log lost a line: {e}");
    }
    Ok(p)
}

/// The person approves skill `id`: `register` (the person's `clio`) writes it to the skills
/// folder as it was stored (same hash), once; a failed registration leaves it waiting.
pub fn approve_skill(
    state: &Path,
    id: &str,
    (now_ms, granted): (i64, Option<&str>),
    register: impl FnOnce(&Pending) -> Result<String, String>,
) -> Result<Pending, String> {
    approve_made(state, id, (now_ms, granted), Class::Skill, register)
}

/// The person approves MCP server `id` (S-70), as `approve_skill`: `install` downloads, checks,
/// probes and registers it, off.
pub fn approve_mcp(
    state: &Path,
    id: &str,
    (now_ms, granted): (i64, Option<&str>),
    install: impl FnOnce(&Pending) -> Result<String, String>,
) -> Result<Pending, String> {
    approve_made(state, id, (now_ms, granted), Class::Mcp, install)
}

/// The person approves service `id` (S-69), as `approve_skill`.
pub fn approve_service(
    state: &Path,
    id: &str,
    (now_ms, granted): (i64, Option<&str>),
    register: impl FnOnce(&Pending) -> Result<String, String>,
) -> Result<Pending, String> {
    approve_made(state, id, (now_ms, granted), Class::Service, register)
}

/// The person (or, when `granted`, their permission window) approves request `id` about what Clio
/// created (`manage`): `act` (the person's `clio`, with the person's own commands' functions)
/// carries it out as it was stored (same hash), once; a failure leaves it waiting.
pub fn approve_manage(
    state: &Path,
    id: &str,
    (now_ms, granted): (i64, Option<&str>),
    act: impl FnOnce(&Pending) -> Result<String, String>,
) -> Result<Pending, String> {
    let p = check(state, id, now_ms)?;
    if !crate::manage::is_manage(&p) {
        return Err(format!("{id} is not a request about what Clio created"));
    }
    approve_made(state, id, (now_ms, granted), p.class, act)
}

/// The action log's rule for an approval: the person's own (`rule`), bypass's, the first day's,
/// the install's (S-87) or a permission window's.
fn approved_rule<'a>(granted: Option<&str>, rule: &'a str) -> &'a str {
    match granted {
        Some(g) if g.starts_with(crate::grant::BYPASS_ID) => "bypass/approved",
        Some(crate::grant::FIRST_DAY_ID) => "first-day/approved",
        Some(crate::grant::INSTALL_ID) => "install/approved",
        Some(crate::learned::LEARNED_ID) => "learned/approved",
        Some(_) => "grant/approved",
        None => rule,
    }
}

fn approve_made(
    state: &Path,
    id: &str,
    (now_ms, granted): (i64, Option<&str>),
    class: Class,
    register: impl FnOnce(&Pending) -> Result<String, String>,
) -> Result<Pending, String> {
    let mut p = check(state, id, now_ms)?;
    if p.class != class {
        return Err(format!("{id} is not a {class}"));
    }
    // S-87: the first day's and the install's yes answer only their closed lists.
    if let Some(why) = crate::grant::origin_refuses(state, &p, granted) {
        return Err(why);
    }
    // Second lock (`grant` is the first): a skill from outside is the person's own yes, or
    // bypass's for one the judge read clean in their place, or the install's (on its list);
    // never a window's.
    let bypass = granted.is_some_and(|g| g.starts_with(crate::grant::BYPASS_ID));
    if p.tool == crate::skill_add::TOOL
        && granted.is_some()
        && granted != Some(crate::grant::INSTALL_ID)
        && !(bypass && p.args["judge"] == "clean" && p.run != crate::skill_add::SHARED_RUN)
    {
        return Err(format!(
            "{id} is a skill from outside: only the person's own yes adds it, or bypass's once the judge read it clean"
        ));
    }
    // An agent service acts alone on the person's files (S-78): their own yes, or bypass's for
    // one that reaches none of their files, from a draft written in a turn the person's own
    // message started (`by_turn`, written by the brain). Checked here again, whatever the brain
    // decided.
    if granted.is_some()
        && is_agent(&p)
        && !(bypass && p.args["by_turn"] == "person" && agent_reaches_no_files(state, &p))
    {
        return Err(format!(
            "{id} is an agent service: a window never answers it, and bypass only one that reaches none of the person's files (no reads, writes only a new folder that holds only what its trial wrote, web tools that only read on servers with no files) and whose draft was written in a turn the person's own message started"
        ));
    }
    // Freeing a tool (`mcp_manage allow`, S-84) is the person's own yes, or the first day's for
    // the one on its list (S-87): never bypass's or a window's, whatever let it here.
    if granted.is_some()
        && granted != Some(crate::grant::FIRST_DAY_ID)
        && crate::manage::is_manage(&p)
        && p.args["action"] == "allow"
    {
        return Err(format!("{id} frees a tool: {}", crate::manage::ALLOW_TOOL));
    }
    if hash_of(&p.tool, &p.args) != p.hash {
        return Err(format!(
            "{id} changed after it was set aside: nothing was registered"
        ));
    }
    let _taken = claim(state, id).map_err(|_| format!("{id} was already answered"))?;
    let done = register(&p).inspect_err(|_| {
        let _ = fs::remove_file(dir(state).join(format!("{id}.ran")));
    })?;
    p.state = State::Done {
        exit_code: None,
        output_tail: done,
    };
    p.granted = granted.map(str::to_owned);
    save(state, &p)?;
    if let Err(e) = log_line(
        state,
        &p.run,
        &p.session,
        &p.tool,
        &p.what,
        false,
        "approved",
        approved_rule(
            granted,
            match class {
                Class::Service => "services/approved",
                Class::Mcp => "mcp/approved",
                _ => "skills/approved",
            },
        ),
        None,
    ) {
        eprintln!("clio-toolhost: the action log lost a line: {e}");
    }
    Ok(p)
}

/// The person typed the value of secret request `id`: `store` puts it in the vault. Claimed
/// first, so it is stored once; a failed store leaves it waiting.
pub fn answer_secret(
    state: &Path,
    id: &str,
    now_ms: i64,
    store: impl FnOnce(&Pending) -> Result<(), String>,
) -> Result<Pending, String> {
    let mut p = check(state, id, now_ms)?;
    if p.class != Class::Secret {
        return Err(format!("{id} is not a secret request"));
    }
    if hash_of(&p.tool, &p.args) != p.hash {
        return Err(format!(
            "{id} changed after it was asked: nothing was stored"
        ));
    }
    let _taken = claim(state, id).map_err(|_| format!("{id} was already answered"))?;
    if let Err(e) = store(&p) {
        let _ = fs::remove_file(dir(state).join(format!("{id}.ran")));
        return Err(e);
    }
    p.state = State::Stored;
    save(state, &p)?;
    Ok(p)
}

/// The exact answer to the model.
pub(crate) fn aside_text(p: &Pending) -> String {
    let why = p
        .reason
        .as_deref()
        .map_or_else(String::new, |r| format!(" (reason: {r})"));
    let limit = if unlimited(p) {
        format!(
            " If the person approves it, it runs with a time limit of {MAX_TIMEOUT_SECS} s, since it asked for none."
        )
    } else {
        String::new()
    };
    format!(
        "set aside {}: «{}» needs the person's approval{why}. Do not try it another way. Go on with the rest.{limit}",
        p.id, p.class
    )
}

/// The answer to the model when the same MCP call already waits (`p`): one id, one outcome.
pub(crate) fn already_text(p: &Pending) -> String {
    let min = p.created_ms.div_euclid(60_000);
    format!(
        "already waiting as {} (set aside at {:02}:{:02} UTC): it is not set aside twice. Go on with the rest.",
        p.id,
        min.div_euclid(60).rem_euclid(24),
        min.rem_euclid(60)
    )
}

/// What the model is told of a line that would wait for the person and that their yes would not
/// make work: `sudo` where commands get no new privileges.
pub const NO_SUDO_HERE: &str = "there is no sudo here, and the person's approval would not change that, so they were not asked: do it without sudo, or tell them the exact command to run in their own terminal";
/// The same for this machine's Docker, its socket hidden from the line.
pub const NO_DOCKER_HERE: &str = "this command does not reach this machine's Docker, and the person's approval would not change that, so they were not asked: run docker alone on its line (a cd before it is fine; no pipe, `;`, script or sudo), or tell them the exact command to run in their own terminal";

/// Why `command` would not work here even with the person's yes, from how this host runs its
/// commands now: `sudo` under a launcher that gives no new privileges, or this machine's Docker
/// with its socket hidden from this very line (`docker_hidden`). `None`: it may work, or it is not
/// sure that the line runs one of them (it waits, as anything else).
fn cannot_work_here(
    launcher: clio_node::Launcher,
    command: &str,
    docker_hidden: impl FnOnce() -> bool,
) -> Option<&'static str> {
    let runs = crate::ask::surely_runs(command);
    if launcher != clio_node::Launcher::Systemd && runs.iter().any(|(sudo, _)| *sudo) {
        return Some(NO_SUDO_HERE);
    }
    // Another daemon may be named by a variable or an option (`-H ssh://host`).
    let own_docker = |w: &[String]| {
        matches!(
            w.first().map(String::as_str),
            Some("docker" | "docker-compose")
        ) && w.get(1).is_some_and(|a| !a.starts_with('-'))
            && !w.iter().any(|a| {
                a.starts_with("-H") || matches!(a.split('=').next(), Some("--host" | "--context"))
            })
    };
    (!command.contains("DOCKER_") && runs.iter().any(|(_, w)| own_docker(w)) && docker_hidden())
        .then_some(NO_DOCKER_HERE)
}

/// What follows the words of an MCP call closed as not run (`not_run`), wherever it is told.
pub const NOT_RUN_CLOSED: &str = "it is closed, and the same call asked again is a new item";

/// `p` is asked of someone else's program, an MCP server or the person's browser (S-102): its
/// answer is outside text, and one that cannot run is closed.
pub fn reaches(p: &Pending) -> bool {
    matches!(p.tool.as_str(), "mcp_call" | crate::browser::TOOL)
}

/// `p` is such a call the person approved that could not run: closed as `not run`, never again.
pub fn not_run(p: &Pending) -> bool {
    reaches(p)
        && matches!(
            p.state,
            State::Done {
                exit_code: None,
                ..
            }
        )
}

/// What `p` does, its command or its path (a secret request: its name), read from its arguments
/// every time it is shown or approved: never from the stored `what`, which a rewritten file could
/// make say something else.
pub fn shown(p: &Pending) -> &str {
    p.args
        .get("command")
        .or_else(|| p.args.get("path"))
        .or_else(|| p.args.get("call"))
        .or_else(|| p.args.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// The source the judge reads with an act it answers for under the person's bypass.
pub fn bypass_source(tool: &str) -> String {
    format!("an act asked under the person's bypass ({tool})")
}

/// What the judge reads of `p` when it answers in the person's place under bypass (S-72): what
/// `shown` gives, then every other argument it carries (a block's new text and the entry it
/// replaces, a write's content), as the box shows them.
pub fn judged_text(p: &Pending) -> String {
    let mut text = shown(p).to_owned();
    if let Some(args) = p.args.as_object() {
        for (k, v) in args {
            if v.as_str() == Some(shown(p)) {
                continue;
            }
            let v = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            text.push_str(&format!("\n{k}: {v}"));
        }
    }
    text
}

/// `p` was taken for an answer: it runs now, or was cut while it did (`interrupted`). Either way it
/// does not wait any more, and is never offered again.
pub fn taken(state: &Path, p: &Pending) -> bool {
    p.state == State::Waiting && dir(state).join(format!("{}.ran", p.id)).exists()
}

/// `p` was taken for an answer that never wrote what came of it, and nobody is on it now (Clio ended
/// while it ran): it may have run in part.
pub fn interrupted(state: &Path, p: &Pending) -> bool {
    p.state == State::Waiting
        && fs::File::open(dir(state).join(format!("{}.ran", p.id)))
            .is_ok_and(|f| crate::locks::try_lock(&f, true, crate::locks::INSTANT))
}

/// Takes `id` for one answer: an approval and a rejection racing each other, even from two
/// processes, cannot both have it. Its lock is held while what comes back is: the system lets it go
/// if the process dies (`interrupted`).
fn claim(state: &Path, id: &str) -> std::io::Result<fs::File> {
    let f = mark(state, id, "ran")?;
    // Free but for whoever looks at it this instant; without it, it is only said to be cut.
    crate::locks::try_lock(&f, false, std::time::Duration::from_secs(1));
    Ok(f)
}

/// Makes `<id>.<what>`, which only one of all who try can.
fn mark(state: &Path, id: &str, what: &str) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir(state).join(format!("{id}.{what}")))
}

/// The items past their time at `now_ms` nobody has told the person of yet, now `Expired`: each is
/// given once, to one caller, whoever marked it (`check` and `list` do too) and however many
/// processes look at a time. One an answer has taken is not touched.
pub fn take_expired(state: &Path, now_ms: i64) -> Vec<Pending> {
    list(state)
        .into_iter()
        .filter_map(|mut p| {
            if p.state == State::Waiting && now_ms >= p.expires_ms {
                let _taken = claim(state, &p.id).ok()?;
                p.state = State::Expired;
                if let Err(e) = save(state, &p) {
                    // Not left as one an answer took and never finished (`interrupted`).
                    let _ = fs::remove_file(dir(state).join(format!("{}.ran", p.id)));
                    eprintln!("clio-toolhost: {e}");
                    return None;
                }
            }
            (p.state == State::Expired && mark(state, &p.id, "told").is_ok()).then_some(p)
        })
        .collect()
}

fn hash_of(tool: &str, args: &Value) -> String {
    Action {
        id: String::new(),
        tool: tool.into(),
        args: args.clone(),
    }
    .hash()
}

/// `date` in the local time zone: there is no date crate here.
pub fn local(ms: i64, fmt: &str) -> Option<String> {
    let secs = ms.div_euclid(1000).to_string();
    // GNU `date` (Linux) takes `--date=@<secs>`, BSD's (macOS) `-r <secs>`; `/bin/date` is on both.
    [vec![format!("--date=@{secs}")], vec!["-r".to_owned(), secs]]
        .iter()
        .find_map(|args| {
            let o = clio_core::child::command("/bin/date")
                .args(args)
                .arg(format!("+{fmt}"))
                .stderr(std::process::Stdio::null())
                .output()
                .ok()?;
            o.status
                .success()
                .then(|| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        })
}

fn dir(state: &Path) -> PathBuf {
    state.join("pending")
}

fn file(state: &Path, id: &str) -> Result<PathBuf, String> {
    if id.is_empty() || id.len() > 32 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(format!("no pending item {id:?}"));
    }
    Ok(dir(state).join(format!("{id}.json")))
}

/// Written whole (temporary file, then rename), 0600.
pub(crate) fn write_private(path: &Path, text: &str) -> Result<(), String> {
    let e = |x: std::io::Error| format!("{}: {x}", path.display());
    if let Some(d) = path.parent() {
        crate::host::private_dir(d).map_err(e)?;
    }
    let tmp = path.with_extension("tmp");
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(e)
}

fn save(state: &Path, p: &Pending) -> Result<(), String> {
    // A skill from outside, answered or past its time: its text (up to 1 MiB) is not kept.
    let mut p = p.clone();
    if p.tool == crate::skill_add::TOOL
        && p.state != State::Waiting
        && let Some(a) = p.args.as_object_mut()
    {
        for k in ["skill_md", "files", "resources", "staged"] {
            a.remove(k);
        }
    }
    let text = serde_json::to_string_pretty(&p).map_err(|e| e.to_string())?;
    write_private(&file(state, &p.id)?, &text)?;
    // Its task waits for the person, or goes on once answered (S-89).
    let answer = match p.state {
        State::Waiting => None,
        State::Done { .. } => Some(!not_run(&p)),
        State::Stored => Some(true),
        State::Rejected | State::Expired => Some(false),
    };
    let root = crate::tasks::beside(state);
    crate::tasks::pending_saved(&root, &p.id, &p.run, &p.tool, answer, now_ms());
    Ok(())
}

/// What was cut while it ran (`interrupted`), or is no longer kept (`list` drops the old ones), is
/// over for its task, which nobody would let go on otherwise.
pub fn free_tasks(state: &Path) {
    let root = crate::tasks::beside(state);
    for t in crate::tasks::list(&root) {
        if t.state == crate::tasks::TaskState::Cerrada {
            continue;
        }
        for id in &t.pending {
            let gone = file(state, id).is_ok_and(|f| matches!(f.try_exists(), Ok(false)));
            if gone || load(state, id).is_ok_and(|p| interrupted(state, &p)) {
                crate::tasks::pending_saved(&root, id, "", "", Some(false), now_ms());
            }
        }
    }
}

fn load(state: &Path, id: &str) -> Result<Pending, String> {
    let text = fs::read_to_string(file(state, id)?).map_err(|_| format!("no pending item {id}"))?;
    serde_json::from_str(&text).map_err(|e| format!("pending item {id} is damaged: {e}"))
}

/// Every pending action of this machine, oldest first (of one millisecond, in the order they
/// were set aside). One more than 7 days past its time is removed here (with its marks), best
/// effort.
pub fn list(state: &Path) -> Vec<Pending> {
    let now = now_ms();
    let mut all: Vec<Pending> = fs::read_dir(dir(state))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_str(&fs::read_to_string(e.path()).ok()?).ok())
        .filter(|p: &Pending| {
            // Past its time every item is over, answered or not.
            if now.saturating_sub(p.expires_ms) > KEEP_MS {
                for x in ["json", "ran", "told"] {
                    let _ = fs::remove_file(dir(state).join(format!("{}.{x}", p.id)));
                }
                return false;
            }
            true
        })
        .map(|mut p| {
            // A skill from outside past its time: expired here, its text dropped (`save`).
            if p.tool == crate::skill_add::TOOL && p.state == State::Waiting && now >= p.expires_ms
            {
                p.state = State::Expired;
                let _ = save(state, &p);
            }
            p
        })
        .collect();
    all.sort_by(|a, b| (a.created_ms, a.seq, &a.id).cmp(&(b.created_ms, b.seq, &b.id)));
    all
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Why a pending that is not waiting does not run.
fn not_waiting(p: &Pending) -> String {
    match p.state {
        State::Waiting => format!("{} is waiting", p.id),
        State::Done { .. } if not_run(p) => format!("{} was not run; {NOT_RUN_CLOSED}", p.id),
        State::Done { .. } => format!("{} already ran", p.id),
        State::Rejected => format!("{} was rejected: it does not run", p.id),
        State::Expired => format!("{} expired: it did not run", p.id),
        State::Stored => format!("{} was already answered", p.id),
    }
}

/// `id` as saved, if it still waits and has not expired at `now_ms` (one past its time is marked
/// `Expired` here). Nothing is run.
pub fn check(state: &Path, id: &str, now_ms: i64) -> Result<Pending, String> {
    let mut p = load(state, id)?;
    if p.state != State::Waiting {
        return Err(not_waiting(&p));
    }
    if now_ms >= p.expires_ms {
        p.state = State::Expired;
        save(state, &p)?;
        let when = local(p.expires_ms, "%Y-%m-%d %H:%M")
            .unwrap_or_else(|| format!("{} (ms)", p.expires_ms));
        return Err(format!("expired on {when}: it did not run"));
    }
    Ok(p)
}

pub fn reject(state: &Path, id: &str) -> Result<Pending, String> {
    let mut p = load(state, id)?;
    if p.state != State::Waiting {
        return Err(not_waiting(&p));
    }
    let _taken = claim(state, id).map_err(|_| format!("{id} was already answered"))?;
    p.state = State::Rejected;
    save(state, &p)?;
    // S-95: a no takes back what the yeses to its kinds taught.
    crate::learned::forget(state, &p.kinds)?;
    if matches!(
        p.class,
        Class::Memory | Class::Skill | Class::Service | Class::Mcp
    ) && let Err(e) = log_line(
        state,
        &p.run,
        &p.session,
        &p.tool,
        &p.what,
        false,
        "rejected",
        "host/rejected",
        None,
    ) {
        eprintln!("clio-toolhost: the action log lost a line: {e}");
    }
    Ok(p)
}

/// Saves `p` (id and hash are filled here), or returns the one already waiting for the same
/// action in the same session. A session with `MAX_WAITING` items waiting gets no more.
pub(crate) fn set_aside(state: &Path, p: Pending) -> Result<Pending, String> {
    set_aside_or_found(state, p).map(|(p, _)| p)
}

/// `set_aside`, and whether what it gives back is the one already waiting (`true`).
fn set_aside_or_found(state: &Path, mut p: Pending) -> Result<(Pending, bool), String> {
    p.hash = hash_of(&p.tool, &p.args);
    let all = list(state);
    p.seq = all.iter().map(|o| o.seq).max().unwrap_or(0) + 1;
    let waiting: Vec<Pending> = all
        .into_iter()
        .filter(|o| {
            o.session == p.session && o.state == State::Waiting && o.expires_ms > p.created_ms
        })
        .collect();
    if let Some(old) = waiting.iter().find(|o| o.hash == p.hash) {
        return Ok((old.clone(), true));
    }
    if waiting.len() >= MAX_WAITING {
        // What the model is told past the cap.
        return Err(format!(
            "too many actions wait for the person's approval (at most {MAX_WAITING}): go on with what does not need it; nothing more is set aside until they answer"
        ));
    }
    for n in 0u32.. {
        let seed = format!("{}|{}|{}|{n}", p.session, p.hash, p.created_ms);
        let h = Sha256::digest(seed.as_bytes());
        p.id = h[..4].iter().map(|b| format!("{b:02x}")).collect();
        if !file(state, &p.id)?.exists() {
            break;
        }
    }
    save(state, &p)?;
    Ok((p, false))
}

/// A secret's destination, strict: the vault binds the value to the host and every name under it,
/// so `http_fetch:com` would hand it to every `.com`. The tool is `[a-z_]+`; the host is
/// `[a-z0-9.-]+` with at least two labels, none empty (no leading, trailing or double dot).
// shortcut: no public suffix list, so `co.uk` passes; add one if hosts like that get asked for.
fn destination(s: &str) -> Option<clio_vault::Dest> {
    let (tool, host) = s.split_once(':')?;
    // A host name has no case: `API.example.com` is `api.example.com`.
    let host = host.to_ascii_lowercase();
    let tool_ok = !tool.is_empty() && tool.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    let host_ok = host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        && host.split('.').count() >= 2
        && host.split('.').all(|l| !l.is_empty());
    (tool_ok && host_ok).then(|| clio_vault::Dest::new(tool, &host))
}

/// A command that asked for no time limit.
fn unlimited(p: &Pending) -> bool {
    p.tool == "exec" && !p.args.get("timeout").is_some_and(Value::is_u64)
}

/// What an approved action runs with: as saved, but a command with no limit gets the longest,
/// since nobody in the chat can stop it.
fn run_args(p: &Pending) -> Value {
    let mut args = p.args.clone();
    if unlimited(p)
        && let Some(a) = args.as_object_mut()
    {
        a.insert("timeout".into(), Value::from(MAX_TIMEOUT_SECS));
    }
    args
}

fn tail(s: &str) -> String {
    let mut i = s.len().saturating_sub(TAIL_BYTES);
    while !s.is_char_boundary(i) {
        i += 1;
    }
    s[i..].to_owned()
}

/// What bypass does with an act it cannot answer (S-72): `Refuse` (the judge's flag: not done and
/// not kept) or `Aside` (kept for the person, or for the judge's later reading); the words are
/// what the model hears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Held {
    Refuse(&'static str),
    Aside(&'static str),
}

impl ToolHost {
    /// Sets the action aside instead of running it, logs it, and gives the model the exact answer.
    pub(crate) fn aside(
        &self,
        h: &Host,
        req: &Request,
        class: Class,
        reason: Option<&str>,
        cancel: &dyn Fn() -> bool,
    ) -> Response {
        let at = (h.cfg.state.as_path(), h.cfg.run.as_str());
        self.aside_at(at, req, req.args.clone(), (class, reason), cancel)
    }

    /// In a review (it cannot ask the person) the action is refused outright, nothing is stored as
    /// pending, and the refusal goes to the action log (`at`: its state folder and run).
    pub(crate) fn refuse_in_review(
        &self,
        at: Option<(&Path, &str)>,
        req: &Request,
        args: &Value,
        rule: &str,
        why: &str,
    ) -> Response {
        if let Some((state, run)) = at
            && crate::host::LOGGED.contains(&req.tool.as_str())
        {
            let what = args["command"].as_str().or(args["path"].as_str());
            let what = self.clean(what.unwrap_or(""));
            let network = args["network"].as_bool() == Some(true);
            if let Err(e) = log_line(
                state,
                run,
                &req.session,
                &req.tool,
                &what,
                network,
                "deny",
                rule,
                None,
            ) {
                eprintln!("clio-toolhost: the action log lost a line: {e}");
            }
        }
        let content = format!("[toolhost] {} was not run: {why}", self.clean(&req.tool));
        Response {
            id: req.id.clone(),
            ok: false,
            content: content.clone(),
            data: Value::Null,
            decision: DecisionOut {
                outcome: "deny".into(),
                rule: rule.into(),
                reason: content,
            },
            tainted: self.is_tainted(&req.session),
            external: false,
        }
    }

    /// `aside` with where it waits given apart (`state`, `run`) and the arguments it keeps: a
    /// block change waits in a chat that is not in host mode too.
    pub(crate) fn aside_at(
        &self,
        (state, run): (&Path, &str),
        req: &Request,
        args: Value,
        (class, reason): (Class, Option<&str>),
        cancel: &dyn Fn() -> bool,
    ) -> Response {
        // Nobody can be asked by a review or a child (S-67, S-73), with or without a window or
        // bypass: refused, never stored.
        if self.review || self.writer() {
            return self.refuse_in_review(
                Some((state, run)),
                req,
                &args,
                self.rule("aside"),
                self.cannot_ask(),
            );
        }
        // Nor does a round leave anything waiting (S-71): what it would set aside goes in its notice.
        if self.unattended {
            let why = crate::ROUND_ONLY_READS;
            return self.refuse_in_review(Some((state, run)), req, &args, "round/read-only", why);
        }
        let now = now_ms();
        let network = args["network"].as_bool() == Some(true);
        // Nobody is at the chat, or the turn is Clio's own (S-81): what `away.keeps` names is the
        // person's, whatever bypass or a window would do, and its reason keeps it theirs later.
        let away = self.kept_here(&req.session, class);
        let mut draft = Pending {
            id: String::new(),
            class,
            tool: req.tool.clone(),
            args,
            hash: String::new(),
            what: String::new(),
            run: run.to_owned(),
            session: req.session.clone(),
            created_ms: now,
            seq: 0,
            expires_ms: now + DAY_MS,
            state: State::Waiting,
            reason: reason.map(str::to_owned),
            kinds: vec![],
            granted: None,
        };
        draft.what = self.clean(shown(&draft));
        // One with a reason of its own is asked for that reason, each time (S-95).
        let teaches = [crate::mcp::ASK_TOOL, crate::ask::DOCKER_DELETES];
        if reason.is_none_or(|r| teaches.contains(&r)) && self.may_learn(&draft.session) {
            draft.kinds = self.kinds_of(&draft);
        }
        // Under bypass the judge answers in the person's place; an act it flags is refused, and
        // one it could not read, or one of a conversation it flagged or did not read, is set
        // aside: not answered now (S-72).
        // Kept for the person, only the judge's flag still counts (asked as bypass would ask it,
        // with the item's own reason).
        let stands_in = match self.bypass_stands_in(state, req, &draft) {
            Err(Held::Refuse(why)) => Err(Held::Refuse(why)),
            _ if away => Ok(false),
            other => other,
        };
        if away {
            draft.reason = Some(crate::grant::AWAY_KEPT.into());
        }
        let (judged, held) = match stands_in {
            Ok(j) => (j, None),
            Err(Held::Refuse(why)) => {
                return self.refuse_in_review(
                    Some((state, run)),
                    req,
                    &draft.args,
                    "bypass/refused",
                    why,
                );
            }
            Err(Held::Aside(text)) => (false, Some(text)),
        };
        // Nobody is asked for a yes that cannot help (S-81). What bypass or a window answers now
        // asks nobody, and runs as it did.
        let asks = held.is_some() || !(judged || crate::grant::answering(state, &draft).is_some());
        let command = draft.args["command"].as_str().unwrap_or("");
        if req.tool == "exec"
            && asks
            && let Some(h) = &self.host
            && let Some(jail) = &h.jail
            && let Some(why) = cannot_work_here(jail.launcher(), command, || {
                let hidden = self.job_walls(h, command, true).hidden;
                hidden.iter().any(|p| p.ends_with("run/docker.sock"))
            })
        {
            return self.refuse_in_review(
                Some((state, run)),
                req,
                &draft.args,
                "host/cannot-work",
                why,
            );
        }
        let (content, rule) = match set_aside_or_found(state, draft) {
            Ok((p, found)) => {
                if let Err(e) = log_line(
                    state,
                    run,
                    &req.session,
                    &req.tool,
                    &p.what,
                    network,
                    "aside",
                    "host/aside",
                    None,
                ) {
                    eprintln!("clio-toolhost: the action log lost a line: {e}");
                }
                // Set aside for the person, or for the judge's later reading: nothing runs now.
                let ran = match held {
                    Some(_) => Err(None),
                    None if self.answers_learned(state, &p) => self.learned(req, &p, cancel),
                    None if away => Err(None),
                    None => self.granted(state, req, &p, judged, cancel),
                };
                match ran {
                    Ok(done) => return done,
                    Err(None) if held.is_some() => {
                        (held.unwrap_or_default().to_owned(), "host/aside")
                    }
                    // `set_aside` gave back the same call, already waiting.
                    Err(None) if found && reaches(&p) => (already_text(&p), "host/aside"),
                    Err(None) => (self.kept_text(state, &p), "host/aside"),
                    Err(Some(why)) => (
                        format!(
                            "{} (It could not run under the person's {}: {why}.)",
                            aside_text(&p),
                            if self.answers_learned(state, &p) {
                                "earlier yeses"
                            } else if crate::grant::Kind::Bypass.current(state).is_some() {
                                "bypass"
                            } else {
                                "permission window"
                            }
                        ),
                        "host/aside",
                    ),
                }
            }
            // Fails closed: it was not set aside, and it does not run either.
            Err(e) => (
                format!(
                    "[toolhost] {} was not run: it needs the person's approval and could not be set aside ({e})",
                    req.tool
                ),
                "host/aside-failed",
            ),
        };
        Response {
            id: req.id.clone(),
            ok: false,
            content: content.clone(),
            data: Value::Null,
            decision: DecisionOut {
                outcome: "ask".into(),
                rule: rule.into(),
                reason: content,
            },
            tainted: self.is_tainted(&req.session),
            external: false,
        }
    }

    /// Bypass is on, the judge on, and this is a conversation it acts for (a person's chat or a
    /// `clio run`; never a review, a round or a child, S-73), whatever this session read.
    pub(crate) fn bypass_here(&self, state: &Path) -> bool {
        !(self.review || self.writer() || self.unattended)
            && self.memory.as_ref().is_some_and(|m| m.judge_on())
            && crate::grant::Kind::Bypass.current(state).is_some()
    }

    /// Under bypass (`bypass_here`) the judge may be reading what `session` missed at the door: its
    /// answer ends the mark, so what is decided next sees it.
    pub(crate) fn bypass_waits(&self, state: &Path, session: &str) {
        if self.bypass_here(state) {
            self.wait_reader(session);
        }
    }

    /// Bypass is on here (`bypass_here`) and `session` is one the judge flagged or did not answer
    /// for: what would wait is set aside in these fixed words, not answered now (S-72): a flagged
    /// conversation's stays the person's; an unjudged one's is looked at again by the chat's check
    /// once its mark ends.
    fn bypass_holds(&self, state: &Path, session: &str) -> Option<&'static str> {
        if !self.bypass_here(state) {
            return None;
        }
        self.bypass_waits(state, session);
        if self.is_suspect(session) {
            Some(crate::grant::HELD_SUSPECT)
        } else if self.is_unjudged(session) {
            Some(crate::grant::HELD_UNJUDGED)
        } else {
            None
        }
    }

    /// Bypass is on here (`bypass_here`) and `draft` would wait (S-72): `Err(Held::Aside)` with the
    /// fixed words the model hears when the conversation is `suspect` or `unjudged`, or when it is
    /// an act the judge answers for in the person's place (`grant::bypass_judges`) and the judge
    /// did not answer; `Err(Held::Refuse)` when the judge flagged it (the flag path: the
    /// conversation becomes `suspect`, and bypass answers nothing more in it).
    /// `Ok(true)`: the judge read it clean, and bypass answers it as the person's own yes;
    /// `Ok(false)`: bypass does not act here, or answers it with no judge asked.
    fn bypass_stands_in(&self, state: &Path, req: &Request, draft: &Pending) -> Result<bool, Held> {
        if let Some(text) = self.bypass_holds(state, &draft.session) {
            return Err(Held::Aside(text));
        }
        if !self.bypass_here(state) || !crate::grant::bypass_judges(draft) {
            return Ok(false);
        }
        let source = bypass_source(&draft.tool);
        match self.verdict_of(&self.clean(&judged_text(draft)), &source) {
            crate::TextVerdict::Clean => Ok(true),
            crate::TextVerdict::Injection => {
                self.flagged(
                    state,
                    (&draft.run, &req.session),
                    (&req.tool, &draft.what),
                    "bypass/flagged",
                );
                Err(Held::Refuse(self.refused_flagged()))
            }
            crate::TextVerdict::NoJudge | crate::TextVerdict::NoAnswer => {
                Err(Held::Aside(crate::grant::HELD_SILENT))
            }
        }
    }

    /// What the model is told of what the judge refused in the person's place.
    pub(crate) fn refused_flagged(&self) -> &'static str {
        if self.opinion() {
            crate::grant::REFUSED_OPINION
        } else {
            crate::grant::REFUSED_FLAGGED
        }
    }

    /// The judge flagged an act of Clio's own (`(tool, what)` of conversation `(run, session)`):
    /// she acted on orders she read. The conversation is `suspect` and `late` (no text was
    /// withheld, so the person's yes does not end this; only a fresh session), the permission window
    /// closes for every conversation, and the action log says so under `rule`. As an opinion
    /// (`opinion`) only the log says so.
    pub(crate) fn flagged(
        &self,
        state: &Path,
        (run, session): (&str, &str),
        (tool, what): (&str, &str),
        rule: &str,
    ) {
        if !self.opinion() {
            self.mark(session, "suspect");
            self.mark(session, crate::late::LATE);
            self.close_window_flagged();
        }
        if let Err(e) = log_line(
            state, run, session, tool, what, false, "flagged", rule, None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
    }

    /// Bypass is on, or a permission window is open (`grant`): what was just set aside (`p`, for
    /// call `req`) is approved by it at once when it may answer it (`grant::answering`; or bypass,
    /// for an act the judge just read clean in the person's place: `judged`; a window never
    /// control, a service or an MCP server; neither ever a block change, `grant::BLOCK_KEPT`,
    /// nor one of the person's own Clio commands, `grant::OWN_KEPT`), through the same path as the person's
    /// yes, recorded in its record before it runs, and its real result goes back as the call's
    /// own. Never in a `suspect` session, never in a review or a round, never with the judge off
    /// (it then closes). `Err(None)`: it waits; `Err(Some(why))`: it could not do it, and it waits.
    fn granted(
        &self,
        state: &Path,
        req: &Request,
        p: &Pending,
        judged: bool,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Response, Option<String>> {
        // A window is open (bypass waited already, in `bypass_holds`): the judge may be
        // reading what it missed at the door, and its answer ends the mark that holds this.
        if crate::grant::current(state).is_some() && !self.bypass_here(state) {
            self.wait_reader(&req.session);
        }
        // A block change waits for the person's own yes (`grant::BLOCK_KEPT`): `answering` and
        // `bypass_judges` never give it; said here too, so no change below can write one.
        if !self.acts_unasked(&req.session) || p.class == Class::Memory {
            return Err(None);
        }
        let w = crate::grant::answering(state, p)
            .or_else(|| {
                (judged && crate::grant::bypass_judges(p))
                    .then(|| crate::grant::Kind::Bypass.current(state))
                    .flatten()
            })
            .ok_or(None)?;
        let kind = crate::grant::Kind::of(&w);
        if !self.memory.as_ref().is_some_and(|m| m.judge_on()) {
            if let Err(e) = kind.close(state, crate::grant::JUDGE_OFF) {
                eprintln!(
                    "clio-toolhost: the {} could not be closed: {e}",
                    kind.name()
                );
            }
            return Err(None);
        }
        let w = kind.begin(state, p, &p.what).ok_or(None)?;
        let now = now_ms();
        let ran = self
            .approve_as(&p.id, now, Some(&w.id), Some((req, cancel)))
            .map(|(_, ran)| ran);
        let (ok, content, data, external) = ran.map_err(|e| {
            crate::grant::done(state, &w, &p.id, crate::grant::NOT_RUN);
            Some(e)
        })?;
        let code = data.get("exit_code").and_then(Value::as_i64);
        // An MCP call that could not run (Clio's own words, not the server's) was closed.
        let closed = reaches(p) && !external;
        crate::grant::done(
            state,
            &w,
            &p.id,
            &if closed {
                crate::grant::NOT_RUN.to_owned()
            } else {
                crate::grant::outcome(ok, code)
            },
        );
        let rule = approved_rule(Some(&w.id), "");
        if reaches(p) && external {
            return Ok(self.mcp_outside(req, ok, rule, &content, &p.what));
        }
        let ran = if closed {
            "but it could not run"
        } else {
            "so it ran"
        };
        let reason = if w.bypass {
            format!("approved under the person's bypass (their standing yes), {ran}")
        } else {
            let left = crate::grant::left_text(w.ends_ms - now);
            format!("approved under the person's permission window ({left} left), {ran}")
        };
        Ok(Response {
            id: req.id.clone(),
            ok,
            content: if closed {
                format!("approved {}: {}\n{content}", p.id, p.what)
            } else {
                content
            },
            data,
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: rule.into(),
                reason,
            },
            tainted: self.is_tainted(&req.session),
            external,
        })
    }

    /// S-95: the kinds of `p` as things are now (where a remote goes, what the catalog says of a
    /// tool): none when it is not one the person's yes teaches.
    fn kinds_of(&self, p: &Pending) -> Vec<crate::learned::Kind> {
        let Some(h) = &self.host else {
            return vec![];
        };
        match p.tool.as_str() {
            // One in the background is asked each time.
            "exec"
                if matches!(p.class, Class::Send | Class::Delete)
                    && p.args["background"] != true =>
            {
                crate::learned::kinds(shown(p), &h.cfg.home, &h.cfg.rules).unwrap_or_default()
            }
            "mcp_call" => self
                .mcp
                .as_ref()
                .and_then(|m| crate::learned::tool(&m.root(), p))
                .into_iter()
                .collect(),
            _ => vec![],
        }
    }

    /// S-95: a yes in `session` teaches, and what was taught answers there: a conversation
    /// bypass could act for (`acts_unasked`), with the judge on, and no agent service's nor any
    /// child's.
    fn may_learn(&self, session: &str) -> bool {
        self.scope.is_none()
            && self.child.is_none()
            && self.memory.as_ref().is_some_and(|m| m.judge_on())
            && self.acts_unasked(session)
            && self.clean_here(session)
    }

    /// S-95: no conversation of this run is flagged and none waits to be read, as its folder says
    /// too: a host built only to run the person's yes holds no marks of its own.
    fn clean_here(&self, session: &str) -> bool {
        !(self.is_unjudged(session) || self.marked("suspect") || self.marked(crate::late::LATE))
    }

    /// S-95: `p` ran by the person's own yes: it counts for its kinds.
    fn teach(&self, state: &Path, p: &Pending) {
        if p.granted.is_none()
            && !p.kinds.is_empty()
            && !not_run(p)
            && let Err(e) = crate::learned::yes(state, p)
        {
            eprintln!("clio-toolhost: a yes was not counted: {e}");
        }
    }

    /// S-95: every kind of `p`, just set aside, is one the person's yeses taught, and it was asked
    /// where that answers.
    fn answers_learned(&self, state: &Path, p: &Pending) -> bool {
        if !crate::learned::covers(state, &p.kinds) {
            return false;
        }
        // The judge may be reading what it missed at the door: its answer ends the mark.
        self.wait_reader(&p.session);
        self.may_learn(&p.session)
    }

    /// S-95: runs `p` by what the person's yeses taught, through the path of every yes, as the
    /// result of the call `req` that asked for it.
    fn learned(
        &self,
        req: &Request,
        p: &Pending,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Response, Option<String>> {
        let id = crate::learned::LEARNED_ID;
        let (_, (ok, content, data, external)) = self
            .approve_as(&p.id, now_ms(), Some(id), Some((req, cancel)))
            .map_err(Some)?;
        let rule = approved_rule(Some(id), "");
        if reaches(p) && external {
            return Ok(self.mcp_outside(req, ok, rule, &content, &p.what));
        }
        Ok(Response {
            id: req.id.clone(),
            ok,
            content,
            data,
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: rule.into(),
                reason: "the person said yes to this kind of act before, and asked not to be asked again".into(),
            },
            tainted: self.is_tainted(&req.session),
            external,
        })
    }

    /// Bypass or a window may act for `session` at all: never in a review, a round or a child
    /// (S-73), nor in a session the judge flagged or did not answer for (S-72).
    pub(crate) fn acts_unasked(&self, session: &str) -> bool {
        !(self.review
            || self.writer()
            || self.unattended
            || self.is_suspect(session)
            || self.is_unjudged(session))
    }

    /// What answers `p` by itself once this turn ends (the chat checks what waits): bypass or the
    /// window, as `granted` decides, with the judge on. `None`: it waits for the person. What the
    /// model is told follows it.
    pub(crate) fn answered_later(&self, state: &Path, p: &Pending) -> Option<crate::grant::Kind> {
        self.acts_later(&p.session)
            .then(|| crate::grant::answering(state, p))
            .flatten()
            .map(|w| crate::grant::Kind::of(&w))
    }

    /// The chat may answer what `session` sets aside once this turn ends, without the person's
    /// box: the judge on, in a person's chat, a session bypass or a window may act for. Also
    /// when the person's word may add a server of Clio's verified list.
    pub(crate) fn acts_later(&self, session: &str) -> bool {
        self.memory.as_ref().is_some_and(|m| m.judge_on())
            && self.in_chat()
            && self.acts_unasked(session)
    }

    /// The person's conversation: a chat may be asked a secret (`Config.secrets`, never in a
    /// `clio run`, a round or a review), and it, or a turn of the page's or of Clio's own (they
    /// have its wakes and nobody to ask a secret), checks what waits after a turn. Anywhere else
    /// nothing is promised for later.
    fn in_chat(&self) -> bool {
        self.secrets.is_some() || self.wakes.is_some()
    }

    /// Bypass is on and acts for `session` (the judge on, in a chat): what it answers is done by
    /// itself.
    pub(crate) fn bypass_acts(&self, state: &Path, session: &str) -> bool {
        self.acts_later(session) && crate::grant::Kind::Bypass.current(state).is_some()
    }

    /// `aside_text`, and, while bypass is on, why it leaves `p` to the person
    /// (`grant::bypass_keeps`, from the facts it decided on).
    pub(crate) fn kept_text(&self, state: &Path, p: &Pending) -> String {
        let text = aside_text(p);
        if crate::grant::Kind::Bypass.current(state).is_none() {
            return text;
        }
        let c = crate::grant::Conversation {
            suspect: self.is_suspect(&p.session),
            unjudged: self.is_unjudged(&p.session),
            round: self.unattended,
        };
        match crate::grant::bypass_keeps(p, c) {
            Some(why) => {
                format!("{text} The person's bypass is on, and leaves this to them: {why}.")
            }
            None => text,
        }
    }

    /// The person approves `id`: it runs as it was saved, through the same path as an allowed
    /// action (log, copy before change) and without being classified again. Only a waiting,
    /// unexpired, unchanged pending of this host's run runs, and only once. Works from a fresh
    /// `ToolHost` built in host mode with that run's `run_dir` and `HostCfg.run`.
    pub fn approve(&self, id: &str, now_ms: i64) -> Result<Pending, String> {
        self.approve_by(id, now_ms, None)
    }

    /// `approve`, saying who approved: the person (`None`) or the permission window `granted`
    /// (the brain approves what waits while one is open).
    pub fn approve_by(
        &self,
        id: &str,
        now_ms: i64,
        granted: Option<&str>,
    ) -> Result<Pending, String> {
        let _one_at_a_time = lock(&self.busy);
        self.approve_as(id, now_ms, granted, None).map(|(p, _)| p)
    }

    /// The one path of every yes: the person's (`granted` is `None`), or a permission window's
    /// (`granted`: its id). `call`: the call it answers when the window approves it inline, while
    /// that call holds the host, so the result is that call's own (judged and marked as any), it
    /// stops when that call is cancelled, and a command keeps its own time limit and runs in the
    /// background when it asked to, as an unwindowed run would. What ran, and its result (ok,
    /// text, data, outside text).
    pub(crate) fn approve_as(
        &self,
        id: &str,
        now_ms: i64,
        granted: Option<&str>,
        call: Option<(&Request, &dyn Fn() -> bool)>,
    ) -> Result<(Pending, Ran), String> {
        let h = self
            .host
            .as_ref()
            .ok_or("this service is not in host mode")?;
        let rule = approved_rule(granted, "host/approved");
        let granted = granted.map(str::to_owned);
        let state = &h.cfg.state;
        let mut p = check(state, id, now_ms)?;
        if let Some(why) = crate::grant::origin_refuses(state, &p, granted.as_deref()) {
            return Err(why);
        }
        if p.class == Class::Secret {
            return Err(format!(
                "{id} asks for a secret: it is answered with the value, not run"
            ));
        }
        if p.class == Class::Memory {
            return Err(format!(
                "{id} changes one of your blocks: it is written when approved, not run"
            ));
        }
        if matches!(p.class, Class::Skill | Class::Service | Class::Mcp) {
            return Err(format!(
                "{id} is a {}: it is registered by `clio approve`, not run",
                p.class
            ));
        }
        if p.run != h.cfg.run {
            return Err(format!("{id} belongs to another session ({})", p.run));
        }
        if hash_of(&p.tool, &p.args) != p.hash || self.clean(shown(&p)) != p.what {
            return Err(format!(
                "{id} changed after it was set aside: it does not run"
            ));
        }
        // S-95: its kinds are read again now, just before it runs: where a remote goes may have
        // changed since. A learned kind answers only the same ones; the person's yes counts only
        // for them, and in a conversation that is still clean.
        if granted
            .as_deref()
            .is_none_or(|g| g == crate::learned::LEARNED_ID)
        {
            let same = !p.kinds.is_empty() && self.kinds_of(&p) == p.kinds;
            if granted.is_none() {
                if !same || !self.clean_here(&p.session) {
                    p.kinds.clear();
                }
            } else if !same || !crate::learned::covers(state, &p.kinds) {
                return Err(format!("{id} is not of a kind the person taught"));
            }
        }
        // An MCP call: the exact server, tool and arguments shown, through the session's client. Or
        // an order for the person's browser, as shown.
        if reaches(&p) {
            let _taken = claim(state, id).map_err(|_| format!("{id} already ran"))?;
            // One that cannot run is closed, its claim kept: the same call again is a new item.
            let done = if p.tool == crate::browser::TOOL {
                self.browser_approved(&p.args)
            } else {
                self.mcp_approved(&p.args, granted.is_none())
            };
            let (ran, exit_code, outcome) = match done {
                Ok((ok, raw)) => (
                    (ok, raw, Value::Null, true),
                    Some(i64::from(!ok)),
                    if ok { "approved" } else { "failed" },
                ),
                Err(why) => (
                    (
                        false,
                        self.clean(&format!("not run: {why}")),
                        Value::Null,
                        false,
                    ),
                    None,
                    "not run",
                ),
            };
            if let Err(e) = log_line(
                state, &p.run, &p.session, &p.tool, &p.what, false, outcome, rule, None,
            ) {
                eprintln!("clio-toolhost: the action log lost a line: {e}");
            }
            p.state = State::Done {
                exit_code,
                output_tail: tail(&self.clean(&ran.1)),
            };
            p.granted = granted;
            save(state, &p)?;
            self.teach(state, &p);
            return Ok((p, ran));
        }
        if p.tool == "exec" {
            self.exec_available()
                .map_err(|why| format!("no console: {why}"))?;
            // What a compose file says may have changed while it waited: looked at again.
            if matches!(
                self.docker_look(h, shown(&p)),
                Some(crate::docker::Look::Refused | crate::docker::Look::Unread)
            ) {
                return Err(crate::docker::CHANGED.into());
            }
        }
        let real = match p.args.get("path").and_then(Value::as_str) {
            Some(raw) => Some(h.path(raw).map_err(|(_, why)| why)?),
            None => None,
        };
        // Set aside before nobody could get into this machine from the chat (S-96): it does not
        // run, and it waits no more.
        let command = p.args.get("command").and_then(Value::as_str);
        if h.rules()
            .call_gives_access(&p.tool, command, real.as_deref())
        {
            reject(state, id)?;
            if let Err(e) = log_line(
                state,
                &p.run,
                &p.session,
                &p.tool,
                &p.what,
                p.args["network"].as_bool() == Some(true),
                "deny",
                "access/refused",
                None,
            ) {
                eprintln!("clio-toolhost: the action log lost a line: {e}");
            }
            return Err(format!(
                "{id} would let somebody into this machine: nobody gets in from the chat, so it does not run"
            ));
        }
        // Claimed before it runs: a second approval, even from another process, finds it.
        let _taken = claim(state, id).map_err(|_| format!("{id} already ran"))?;
        // Under a window, as the call it answers: its result is judged when the guard filters it.
        let (rid, call_id, args) = call.map_or_else(
            || (id.to_owned(), "approve".to_owned(), run_args(&p)),
            |(r, _)| (r.id.clone(), r.call_id.clone(), p.args.clone()),
        );
        let req = Request {
            id: rid,
            tool: p.tool.clone(),
            args,
            session: p.session.clone(),
            call_id,
            tainted: false,
        };
        let background = req.args.get("background").and_then(Value::as_bool) == Some(true);
        let ran = match call {
            Some(_) if p.tool == "exec" && background => {
                let r = self.job_start(
                    h,
                    &req,
                    DecisionOut {
                        outcome: "allow".into(),
                        rule: rule.into(),
                        reason: "approved under the person's permission window".into(),
                    },
                );
                Ok((r.ok, r.content, r.data, r.external))
            }
            _ => self.host_run(
                h,
                &req,
                format!("approve:{id}"),
                rule,
                real.as_deref(),
                call.map_or(&|| false, |(_, c)| c),
            ),
        };
        // It did not run (its line before could not be logged): it still waits.
        let ran = ran.inspect_err(|_| {
            let _ = fs::remove_file(dir(state).join(format!("{id}.ran")));
        })?;
        p.state = State::Done {
            exit_code: ran.2.get("exit_code").and_then(Value::as_i64),
            output_tail: tail(&ran.1),
        };
        p.granted = granted;
        save(state, &p)?;
        self.teach(state, &p);
        Ok((p, ran))
    }

    /// `request_secret`: checks the name, the destination and the vault now, and stores the
    /// request for the person; the chat asks for the value (when it opens the boxes, or at once
    /// with `/pending`), and it never comes through here.
    pub(crate) fn request_secret(
        &self,
        req: &Request,
        args: &Map<String, Value>,
        tainted: bool,
    ) -> Response {
        let refuse = |why: String| self.refuse(&req.id, "request_secret", why, tainted);
        let Some(cfg) = &self.secrets else {
            return refuse("nobody can be asked for a secret here".into());
        };
        let arg = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").trim();
        let name = arg("name");
        if !clio_vault::valid_name(name) {
            return refuse(
                "`name` must be 1 to 64 lowercase letters, digits, '-', '_' or '.'".into(),
            );
        }
        // An MCP server's key and tokens are Clio's own names: only the person gives them, with
        // `/mcp login` (S-70).
        if name.starts_with(crate::services::MCP_OWN) {
            return refuse(
                "names starting with mcp- are an MCP server's key and tokens: Clio asks the person for them herself, on her own screen (mcp_manage sign-in opens it); do not ask for them".into(),
            );
        }
        let Some(dest) = destination(arg("destination")) else {
            return refuse(
                "`destination` must be TOOL:HOST, as in http_fetch:api.github.com: the tool in a-z and '_', the host a full name with a dot inside (a-z, 0-9, '-' and '.'), never a bare suffix such as com".into(),
            );
        };
        let why: String = self
            .clean(arg("why"))
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(MAX_WHY)
            .collect();
        if why.trim().is_empty() {
            return refuse("`why` must say in one line what the secret is for".into());
        }
        let names = match vault_names(cfg) {
            Ok(n) => n,
            Err(why) => return refuse(why),
        };
        if names.iter().any(|n| n == name) {
            return refuse(format!(
                "a secret named {name} is already in the vault: use it (its destination is fixed), or pick another name for a new one"
            ));
        }
        let now = now_ms();
        let draft = Pending {
            id: String::new(),
            class: Class::Secret,
            tool: "request_secret".into(),
            args: json!({
                "name": name,
                "destination": format!("{}:{}", dest.tool, dest.domain),
                "why": why.trim(),
            }),
            hash: String::new(),
            what: name.to_owned(),
            run: cfg.run.clone(),
            session: req.session.clone(),
            created_ms: now,
            seq: 0,
            expires_ms: now + DAY_MS,
            state: State::Waiting,
            reason: None,
            kinds: vec![],
            granted: None,
        };
        let content = match set_aside(&cfg.state, draft) {
            Ok(p) => format!(
                "requested {}: the person is asked for it in the chat when this turn ends (a permission window never answers a secret), and their answer reaches you in a later turn; go on with what does not need it",
                p.id
            ),
            Err(e) => return refuse(format!("the request could not be stored ({e})")),
        };
        Response {
            id: req.id.clone(),
            ok: true,
            content: content.clone(),
            data: Value::Null,
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: "request_secret".into(),
                reason: content,
            },
            tainted,
            external: false,
        }
    }
}

/// A waiting delete of `session`, for tests.
#[cfg(test)]
pub(crate) fn tests_item(session: &str) -> Pending {
    tests_item_at(session, 0, now_ms())
}

#[cfg(test)]
fn tests_item_at(session: &str, n: usize, now: i64) -> Pending {
    Pending {
        id: String::new(),
        class: Class::Delete,
        tool: "exec".into(),
        args: json!({"command": format!("rm -r /srv/old{n}")}),
        hash: String::new(),
        what: String::new(),
        run: "r".into(),
        session: session.into(),
        created_ms: now,
        seq: 0,
        expires_ms: now + DAY_MS,
        state: State::Waiting,
        reason: None,
        kinds: vec![],
        granted: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // What waited past its time is expired and given to be told once, however many look at the same
    // moment and whoever marked it; one that still waits, or that an answer took, is left as it is.
    #[test]
    fn what_expired_is_given_once_to_be_told() {
        let t = tempfile::tempdir().unwrap();
        let state = t.path();
        let now = now_ms();
        let put = |n: usize, at: i64| set_aside(state, tests_item_at("s", n, at)).unwrap().id;
        let old: Vec<String> = (0..20).map(|n| put(n, now - DAY_MS - 1)).collect();
        let (fresh, taken) = (put(20, now), put(21, now - DAY_MS - 1));
        // Someone tried to answer the first one too late.
        assert!(
            check(state, &old[0], now)
                .unwrap_err()
                .starts_with("expired")
        );
        claim(state, &taken).unwrap();
        let start = std::sync::Barrier::new(4);
        let mut told: Vec<String> = std::thread::scope(|s| {
            let look = || {
                start.wait();
                take_expired(state, now)
            };
            let all: Vec<_> = (0..4).map(|_| s.spawn(look)).collect();
            (all.into_iter())
                .flat_map(|h| h.join().unwrap())
                .map(|p| p.id)
                .collect()
        });
        told.sort();
        let mut want = old.clone();
        want.sort();
        assert_eq!(told, want, "each once");
        assert!(take_expired(state, now).is_empty(), "nor later");
        assert!(
            old.iter()
                .all(|id| load(state, id).unwrap().state == State::Expired)
        );
        for id in [&fresh, &taken] {
            assert_eq!(load(state, id).unwrap().state, State::Waiting);
        }
        // Gone with its marks a week later.
        assert_eq!(
            take_expired(state, now + 8 * DAY_MS).len(),
            1,
            "the fresh one"
        );
        let mut p = load(state, &old[0]).unwrap();
        p.expires_ms = now - KEEP_MS - 1;
        save(state, &p).unwrap();
        list(state);
        for x in ["json", "ran", "told"] {
            assert!(!dir(state).join(format!("{}.{x}", old[0])).exists(), "{x}");
        }
    }

    /// The source the judge reads with an act under bypass is the old literal, byte for byte.
    #[test]
    fn the_bypass_source_is_the_old_words() {
        assert_eq!(
            bypass_source("exec"),
            "an act asked under the person's bypass (exec)"
        );
    }

    #[test]
    fn an_approved_command_without_a_limit_gets_the_longest_and_the_model_is_told() {
        let mut p = Pending {
            id: "ab12".into(),
            class: Class::Delete,
            tool: "exec".into(),
            args: json!({"command": "rm -rf ~/x"}),
            hash: String::new(),
            what: String::new(),
            run: "r".into(),
            session: "s".into(),
            created_ms: 0,
            seq: 0,
            expires_ms: 1,
            state: State::Waiting,
            reason: None,
            kinds: vec![],
            granted: None,
        };
        assert_eq!(run_args(&p)["timeout"], MAX_TIMEOUT_SECS);
        assert!(aside_text(&p).contains("time limit of 3600 s"));
        p.args = json!({"command": "rm -rf ~/x", "timeout": 20});
        assert_eq!(run_args(&p)["timeout"], 20);
        assert!(!aside_text(&p).contains("time limit"));
        p.tool = "fs_write".into();
        p.args = json!({"path": "/x", "content": ""});
        assert!(run_args(&p).get("timeout").is_none());
    }

    // One id, one outcome: a call already waiting says its id and when it was set aside (UTC);
    // only an MCP call closed without running reads as "not run".
    #[test]
    fn a_call_already_waiting_says_its_id_and_time_and_only_an_mcp_call_is_not_run() {
        let mut p = tests_item("s");
        p.id = "ab12".into();
        p.created_ms = 3 * DAY_MS + (13 * 60 + 5) * 60_000 + 59_999;
        assert_eq!(
            already_text(&p),
            "already waiting as ab12 (set aside at 13:05 UTC): it is not set aside twice. Go on with the rest."
        );
        p.state = State::Done {
            exit_code: None,
            output_tail: "not run: x".into(),
        };
        assert!(!not_run(&p), "a command is not an MCP call");
        p.tool = "mcp_call".into();
        assert!(not_run(&p));
        p.state = State::Done {
            exit_code: Some(1),
            output_tail: "it failed".into(),
        };
        assert!(!not_run(&p), "it ran");
    }

    /// Items written before the classes had English names (`borrar`, `gastar`, `enviar`) still
    /// load, and are written back with the English name.
    #[test]
    fn a_pending_item_written_with_a_spanish_class_still_loads() {
        let state = std::env::temp_dir().join(format!("clio-pending-old-{}", std::process::id()));
        let _ = fs::remove_dir_all(&state);
        for (old, class, new) in [
            ("borrar", Class::Delete, "delete"),
            ("gastar", Class::Spend, "spend"),
            ("enviar", Class::Send, "send"),
            ("control", Class::Control, "control"),
        ] {
            let id = format!("a{old}");
            let item = format!(
                r#"{{"id":"{id}","class":"{old}","tool":"exec","args":{{"command":"x"}},"hash":"h","what":"x","run":"r","session":"s","created_ms":0,"expires_ms":1,"ask":true,"state":"waiting"}}"#
            );
            write_private(&file(&state, &id).unwrap(), &item).unwrap();
            let p = load(&state, &id).unwrap();
            assert_eq!(p.class, class, "{old}");
            save(&state, &p).unwrap();
            let again = fs::read_to_string(file(&state, &id).unwrap()).unwrap();
            assert!(again.contains(&format!("\"class\": \"{new}\"")), "{again}");
        }
        let _ = fs::remove_dir_all(&state);
    }

    fn item(session: &str, n: usize, now: i64) -> Pending {
        super::tests_item_at(session, n, now)
    }

    // A session has at most 100 items waiting: the 101st is refused with a text for the model
    // that says the number, the same action again still gets its id, and another session is not
    // counted.
    #[test]
    fn a_hundred_items_wait_and_the_next_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let now = now_ms();
        let ids: Vec<String> = (0..100)
            .map(|n| set_aside(t.path(), item("s", n, now)).unwrap().id)
            .collect();
        assert_eq!(MAX_WAITING, 100);
        assert_eq!(
            set_aside(t.path(), item("s", 100, now)).unwrap_err(),
            "too many actions wait for the person's approval (at most 100): go on with what does not need it; nothing more is set aside until they answer"
        );
        assert_eq!(set_aside(t.path(), item("s", 3, now)).unwrap().id, ids[3]);
        assert!(set_aside(t.path(), item("other", 100, now)).is_ok());
        // One answered makes room.
        reject(t.path(), &ids[0]).unwrap();
        assert!(set_aside(t.path(), item("s", 100, now)).is_ok());
    }

    // Items of the same millisecond are listed in the order they were set aside, whatever their
    // ids; an older item without a sequence goes first, by time.
    #[test]
    fn items_of_one_millisecond_are_listed_as_they_were_set_aside() {
        let t = tempfile::tempdir().unwrap();
        let now = now_ms();
        let mut old = item("s", 100, now - 1);
        old.id = "ffffffff".into();
        save(t.path(), &old).unwrap();
        let ids: Vec<String> = (0..8)
            .map(|n| set_aside(t.path(), item("s", n, now)).unwrap().id)
            .collect();
        let listed: Vec<String> = list(t.path()).into_iter().map(|p| p.id).collect();
        assert_eq!(listed[0], "ffffffff");
        assert_eq!(listed[1..], ids[..]);
    }

    // S-78: an agent service waits for the person's own yes: a window's or bypass's is refused
    // and leaves it waiting; the person's goes through.
    #[test]
    fn an_agent_service_is_never_approved_by_a_window_or_bypass() {
        let t = tempfile::tempdir().unwrap();
        let m = crate::services::tests::agent_manifest("research", "1d", Some("10:00"));
        let md = crate::services::compose(&m);
        let args = json!({"name": "research", "description": m.description, "skill_md": md,
            "files": [], "sha256": crate::skills::digest(&md, &[]), "verdict": "trial"});
        let p = set_aside_service(t.path(), "r", "s", args, "tried first").unwrap();
        assert!(is_agent(&p) && trial_of(&p).is_none());
        for g in ["w1", "bypass-1"] {
            let e = approve_service(t.path(), &p.id, (now_ms(), Some(g)), |_| Ok("x".into()))
                .unwrap_err();
            assert!(e.contains("a window never answers it"), "{e}");
        }
        let done = approve_service(t.path(), &p.id, (now_ms(), None), |_| Ok("tried".into()));
        assert!(done.is_ok(), "{done:?}");
    }

    // A permission window never answers a secret request: the value is the person's to type.
    #[test]
    fn a_window_never_answers_a_secret() {
        let t = tempfile::tempdir().unwrap();
        let st = t.path().join("state");
        std::fs::create_dir_all(t.path().join("home")).unwrap();
        let host = ToolHost::new(crate::Config::new(
            &t.path().join("home"),
            &t.path().join("scratch"),
            &t.path().join("run"),
        ))
        .unwrap();
        crate::grant::open(&st, 4, &["a1".into()]).unwrap().unwrap();
        let mut p = super::tests_item("s");
        p.class = Class::Secret;
        p.tool = "request_secret".into();
        p.args = json!({"name": "t", "destination": "http_fetch:api.example.com", "why": "x"});
        let req = Request {
            id: "i".into(),
            tool: "request_secret".into(),
            args: p.args.clone(),
            session: "s".into(),
            call_id: "c".into(),
            tainted: false,
        };
        assert!(matches!(
            host.granted(&st, &req, &p, true, &|| false),
            Err(None)
        ));
        assert!(
            crate::grant::record(&st, &crate::grant::read(&st).unwrap().id)
                .unwrap()
                .1
                .is_empty()
        );
    }

    // S-81: what is refused instead of asked follows how the host runs the line now: `sudo` only
    // where the launcher gives no new privileges, Docker only with its socket hidden from it, and
    // never a line that may reach another daemon or only names one of them.
    #[test]
    fn what_cannot_work_follows_how_the_host_runs_it() {
        use clio_node::Launcher::{Bwrap, Seatbelt, Systemd};
        for l in [Bwrap, Seatbelt] {
            let why = cannot_work_here(l, "sudo -n du /x", || false);
            assert_eq!(why, Some(NO_SUDO_HERE), "{l:?}");
        }
        assert_eq!(cannot_work_here(Systemd, "sudo -n du /x", || true), None);
        for l in [Bwrap, Systemd] {
            for c in [
                "docker logs x",
                "cd p && docker compose up -d",
                "docker-compose up",
            ] {
                assert_eq!(cannot_work_here(l, c, || true), Some(NO_DOCKER_HERE), "{c}");
                assert_eq!(cannot_work_here(l, c, || false), None, "{c}");
            }
            for c in [
                "docker -H ssh://otra ps",
                "docker --context otra ps",
                "docker compose -H ssh://otra ps",
                "DOCKER_HOST=ssh://otra docker ps",
                "export DOCKER_HOST=ssh://otra; docker ps",
                "bash -c 'sudo docker ps'",
                "ssh host docker ps",
                "rm -r docker",
            ] {
                assert_eq!(cannot_work_here(l, c, || true), None, "{c}");
            }
        }
    }

    // Reading the store removes what is more than a week past its time, answered or not, with
    // its claim; what is younger stays.
    #[test]
    fn items_a_week_past_their_time_are_removed_when_the_store_is_read() {
        let t = tempfile::tempdir().unwrap();
        let now = now_ms();
        let mut old = item("s", 1, now - 9 * DAY_MS);
        old.id = "aa11".into();
        old.state = State::Rejected;
        save(t.path(), &old).unwrap();
        fs::write(dir(t.path()).join("aa11.ran"), "").unwrap();
        let mut stale = item("s", 2, now - 9 * DAY_MS);
        stale.id = "bb22".into();
        save(t.path(), &stale).unwrap();
        let mut recent = item("s", 3, now - 3 * DAY_MS);
        recent.id = "cc33".into();
        recent.state = State::Rejected;
        save(t.path(), &recent).unwrap();
        let ids: Vec<String> = list(t.path()).into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["cc33"]);
        assert!(!dir(t.path()).join("aa11.ran").exists());
        assert!(!dir(t.path()).join("bb22.json").exists());
    }
}
