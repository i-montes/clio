//! The person's own Claude Code (S-97): with their one yes (`claude.own`) Clio thinks with its
//! session, has its skills and follows its `CLAUDE.md`, and proposes its MCP servers one by one.
//! She only reads it: its session is renewed by its own program, and its hooks and permissions are
//! never taken (they would go around Clio's own). The one thing it gains is the shared memory, put
//! there by clio-memory's own setup when it has none (`share_memory`). No skill replaces another:
//! neither there nor here, a name that is taken stays with who had it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clio_brain::pi::launch::Secret;
use clio_toolhost::skill_add as sa;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::home::{Config, Dirs};
use super::skills::{self, Kind};
use super::{Res, now_ms, write_private};
use crate::tr;

/// The person said yes to it.
pub fn on(d: &Dirs) -> bool {
    Config::load(d).is_ok_and(|c| c.claude.own)
}

/// Clio thinks with its session, not with a key of her own.
pub fn session_on(d: &Dirs) -> bool {
    Config::load(d).is_ok_and(|c| c.claude.session)
}

/// What there is of it to use, for the question.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Found {
    pub session: bool,
    pub skills: usize,
}

pub fn found(home: &Path) -> Option<Found> {
    // Before their yes the keychain is not touched: there, only whether an account is named.
    let session = match on_file(home) {
        Some(text) => parsed(&text).is_some_and(|s| s.works()),
        None => super::vault_seal::CLAUDE_CODE_ELSEWHERE && names_account(home),
    };
    let f = Found {
        session,
        skills: skill_dirs(home).len(),
    };
    (f.session || f.skills > 0).then_some(f)
}

// ---- its session -----------------------------------------------------------------------------

/// How long before its end a session is renewed: Claude Code's own margin.
const MARGIN_MS: i64 = 5 * 60_000;
const RENEW: Duration = Duration::from_secs(40);

struct Session {
    token: String,
    until_ms: i64,
    renews: bool,
}

impl Session {
    /// It works, or its own program renews it.
    fn works(&self) -> bool {
        self.renews || self.until_ms > now_ms()
    }
}

fn on_file(home: &Path) -> Option<String> {
    std::fs::read_to_string(home.join(".claude/.credentials.json")).ok()
}

/// Claude Code's own settings name the account it is signed in with.
fn names_account(home: &Path) -> bool {
    std::fs::read_to_string(home.join(".claude.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|v| v["oauthAccount"].is_object())
}

/// Where Claude Code keeps it: a file, or macOS's keychain.
fn session(home: &Path) -> Option<Session> {
    parsed(&on_file(home).or_else(super::vault_seal::claude_code)?)
}

fn parsed(text: &str) -> Option<Session> {
    let v: Value = serde_json::from_str(text).ok()?;
    let v = &v["claudeAiOauth"];
    Some(Session {
        token: v["accessToken"].as_str().filter(|t| !t.is_empty())?.into(),
        until_ms: v["expiresAt"].as_i64()?,
        renews: v["refreshToken"].as_str().is_some_and(|t| !t.is_empty()),
    })
}

/// It has a session that works, or that its own program renews.
pub fn signed_in(home: &Path) -> bool {
    session(home).is_some_and(|s| s.works())
}

/// When the session's present token ends.
pub fn until_ms(home: &Path) -> Option<i64> {
    session(home).map(|s| s.until_ms)
}

/// The session's token, renewed first by the person's own Claude Code when it is about to end.
pub fn key(d: &Dirs) -> Res<Secret> {
    key_with(&d.home, program(&d.home).as_deref())
}

fn key_with(home: &Path, claude: Option<&Path>) -> Res<Secret> {
    let mut s = session(home).ok_or_else(signed_out)?;
    if s.until_ms - now_ms() < MARGIN_MS && s.renews {
        if let Some(p) = claude {
            renew(home, p);
        }
        s = session(home).ok_or_else(signed_out)?;
    }
    if s.until_ms <= now_ms() {
        return Err(signed_out());
    }
    Ok(Secret::new(&s.token))
}

fn signed_out() -> String {
    tr!(
        "tu Claude Code no tiene la sesión abierta, y Clio usa esa: ábrela con `claude` en tu terminal, o entra con tu cuenta en Ajustes → Llaves",
        "your Claude Code is signed out, and Clio uses its session: sign in with `claude` in your terminal, or with your account in Settings → Keys"
    )
}

/// `claude auth status`: renews a session that ended, under Claude Code's own lock, and saves it
/// where it keeps it. No model is called.
fn renew(home: &Path, claude: &Path) {
    finish(
        clio_core::child::command(claude)
            .args(["auth", "status"])
            .env("HOME", home)
            .env_remove("CLAUDE_CODE_OAUTH_TOKEN")
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ANTHROPIC_AUTH_TOKEN")
            .current_dir(home),
        RENEW,
    );
}

/// Runs `c` in silence, stopped at `most`.
fn finish(c: &mut clio_core::child::Command, most: Duration) {
    use std::process::Stdio;
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = c.spawn() else { return };
    let until = Instant::now() + most;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The person's `claude`: a service's PATH does not name where it is installed.
fn program(home: &Path) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    [home.join(".local/bin"), home.join(".claude/local")]
        .into_iter()
        .chain(["/usr/local/bin", "/opt/homebrew/bin"].map(PathBuf::from))
        .chain(std::env::split_paths(&path))
        .map(|p| p.join("claude"))
        .find(|p| p.is_file())
}

/// Both remember the same: its Claude Code gets clio-memory's skill, unless there is one with that
/// name already, whoever put it there.
pub fn share_memory(d: &Dirs) {
    let bin = d.home.join(".local/bin/clio-memory");
    if d.home
        .join(".claude/skills/clio-memory")
        .symlink_metadata()
        .is_ok()
        || !bin.is_file()
    {
        return;
    }
    finish(
        clio_core::child::command(bin)
            .args(["setup", "--yes", "--agents", "claude-code"])
            .arg("--no-instructions")
            .env("CLIO_MEMORY_DATA", &d.data)
            .env("CLIO_MEMORY_AS_PERSON", "1"),
        Duration::from_secs(60),
    );
}

// ---- its CLAUDE.md ---------------------------------------------------------------------------

/// Its `CLAUDE.md` as Clio's prompt takes it, at most.
const MAX_INSTRUCTIONS: usize = 16 * 1024;

/// How the person wants to be worked with, as they told their Claude Code.
pub fn instructions(d: &Dirs) -> Option<String> {
    if !on(d) {
        return None;
    }
    let t = std::fs::read_to_string(d.home.join(".claude/CLAUDE.md")).ok()?;
    let t = t.trim();
    let end = (0..=MAX_INSTRUCTIONS.min(t.len()))
        .rev()
        .find(|i| t.is_char_boundary(*i))?;
    (end > 0).then(|| {
        format!(
            "The person's own instructions, from their Claude Code (~/.claude/CLAUDE.md); Clio's rules come first:\n{}",
            &t[..end]
        )
    })
}

// ---- its skills ------------------------------------------------------------------------------

/// Skills that drive what only Claude's own apps have; and the memory's, for agents that call it as a
/// command: Clio has its tools.
const NOT_FOR_CLIO: [&str; 8] = [
    "built-in-browser",
    "chrome-browser",
    "computer-use",
    "docs",
    "google-workspace",
    "import-memory",
    "morning",
    "clio-memory",
];

/// Its skills, each with where Clio says it comes from (the same when a plugin's new version is in
/// another folder): the person's, those of their account, and those of the plugins they have on. Of
/// two with one name, the first.
fn skill_dirs(home: &Path) -> Vec<(String, PathBuf)> {
    let base = home.join(".claude");
    let json = |p: PathBuf| -> Value {
        std::fs::read_to_string(p)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    };
    // The folders of a folder, by name.
    let inside = |p: &Path| -> Vec<(String, PathBuf)> {
        let mut l: Vec<_> = std::fs::read_dir(p)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.file_name().to_str()?.to_owned(), e.path())))
            .filter(|(n, p)| !n.starts_with('.') && p.is_dir())
            .collect();
        l.sort();
        l
    };
    let mut groups = vec![("skills".to_owned(), base.join("skills"))];
    for (_, account) in inside(&base.join("skills/synced")) {
        groups.push(("skills".into(), account));
    }
    let enabled = &json(base.join("settings.json"))["enabledPlugins"];
    let installed = json(base.join("plugins/installed_plugins.json"));
    for (id, places) in installed["plugins"].as_object().into_iter().flatten() {
        let user = places
            .as_array()
            .into_iter()
            .flatten()
            .find(|p| p["scope"] == "user")
            .and_then(|p| p["installPath"].as_str());
        // Only under its own folder, which no command of Clio's can write.
        if let Some(p) = user.map(Path::new).filter(|p| p.starts_with(&base))
            && enabled[id] != false
        {
            groups.push((format!("plugins/{id}"), p.join("skills")));
        }
    }
    for (_, account) in inside(&base.join("plugins/synced")) {
        for (plugin, p) in inside(&account) {
            groups.push((format!("plugins/{plugin}"), p.join("skills")));
        }
    }
    let mut out: Vec<(String, PathBuf)> = vec![];
    let mut names = std::collections::HashSet::new();
    for (group, at) in groups {
        for (name, p) in inside(&at) {
            // One linked from the shared folder is taken from there (S-74).
            let shared = p
                .canonicalize()
                .is_ok_and(|p| p.starts_with(home.join(sa::SHARED)));
            if p.join("SKILL.md").is_file()
                && !shared
                && !NOT_FOR_CLIO.contains(&name.as_str())
                && names.insert(name.clone())
            {
                out.push((format!("~/.claude/{group}/{name}"), p));
            }
        }
    }
    out
}

/// What `<data>/skills/claude.json` keeps: what was there at the last look, by origin.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Seen {
    #[serde(default)]
    skills: BTreeMap<String, Was>,
    /// The MCP servers proposed, by name.
    #[serde(default)]
    servers: Vec<String>,
    /// When something was left for the next look (the judge did not answer).
    #[serde(default)]
    later_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Was {
    stamp: String,
    /// Why Clio does not have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    not: Option<String>,
}

fn seen_file(d: &Dirs) -> PathBuf {
    skills::root(d).join("claude.json")
}

fn seen(d: &Dirs) -> Seen {
    std::fs::read_to_string(seen_file(d))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// What the folder of a skill holds, by its files' names, sizes and times.
fn stamp(dir: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    let mut rows = vec![];
    let mut left = vec![dir.to_path_buf()];
    while let Some(p) = left.pop() {
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                left.push(e.path());
            }
            rows.push(format!(
                "{} {} {}.{}",
                e.path().display(),
                m.len(),
                m.mtime(),
                m.mtime_nsec()
            ));
            if rows.len() > clio_toolhost::skills::MAX_SKILL_FILES {
                break;
            }
        }
    }
    rows.sort();
    clio_toolhost::skills::sha256_hex(rows.join("\n").as_bytes())
}

/// The person's own MCP servers (`~/.claude.json`), not a project's nor a plugin's.
fn servers(home: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(home.join(".claude.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["mcpServers"].as_object().cloned())
        .into_iter()
        .flatten()
        .filter(|(n, _)| !NOT_FOR_CLIO.contains(&n.as_str()))
        .map(|(n, v)| (n, v.to_string()))
        .collect()
}

/// How long until what was left is looked at again.
const AGAIN_MS: i64 = 10 * 60_000;

/// Whether it has something Clio has not looked at.
fn news(d: &Dirs, now: i64) -> bool {
    let seen = seen(d);
    if seen.later_ms.is_some_and(|t| now < t) {
        return false;
    }
    let dirs = skill_dirs(&d.home);
    dirs.len() != seen.skills.len()
        || dirs
            .iter()
            .any(|(o, p)| seen.skills.get(o).is_none_or(|w| w.stamp != stamp(p)))
        || servers(&d.home)
            .iter()
            .any(|(n, _)| !seen.servers.contains(n))
}

/// `clio services run-due`: what changed there is taken in a process of its own, never waited for.
pub fn run_due(d: &Dirs, now: i64) -> Vec<String> {
    if !on(d) || super::vault::open_now(d).is_err() || !news(d, now) {
        return vec![];
    }
    let started = std::env::current_exe()
        .map_err(|e| e.to_string())
        .and_then(|exe| {
            let tool = super::outside::tool().ok_or(super::outside::MISSING)?;
            super::outside::start_detached(&tool, Some(3600), &exe, &["skills", "claude"])
        });
    vec![match started {
        Ok(()) => "claude code: its skills are being read".into(),
        Err(e) => format!("claude code: {e}"),
    }]
}

/// `clio skills claude`: what is new or changed there becomes Clio's, what is gone is off, and
/// each new MCP server waits for the person's yes. One line for each thing done.
pub fn take(d: &Dirs) -> Res<Vec<String>> {
    if !on(d) {
        return Err(tr!(
            "Clio no usa tu Claude Code: `clio connect claude --own`",
            "Clio does not use your Claude Code: `clio connect claude --own`"
        ));
    }
    let (port, clean) = skills::outside(d, &Config::load(d)?);
    let judge = |t: &str, from: &str| {
        if !port.judge_on() {
            return Ok(clio_toolhost::TextVerdict::NoJudge);
        }
        clio_toolhost::verdict(&port, t, from, &|| false, &|_, _| {})
    };
    take_with(d, &judge, &*clean, &|name, json| {
        let a = super::mcp_args::parse_add_json(name, json)?;
        super::mcp_servers::propose_add(&super::mcp_servers::Port::new(d.clone(), None)?, a)
            .map(drop)
    })
}

fn take_with(
    d: &Dirs,
    judge: &dyn Fn(&str, &str) -> Result<clio_toolhost::TextVerdict, String>,
    clean: &dyn Fn(&str) -> Option<String>,
    propose: &dyn Fn(&str, &str) -> Res<()>,
) -> Res<Vec<String>> {
    let root = skills::root(d);
    let Some(_held) = skills::look_lock(&root, false)? else {
        return Ok(vec![]);
    };
    let mut seen = seen(d);
    seen.later_ms = None;
    let save = |s: &Seen| {
        let t = serde_json::to_vec_pretty(s).map_err(|e| e.to_string())?;
        write_private(&seen_file(d), &t)
    };
    let cx = sa::Ctx {
        home: &d.home,
        base: &d.home,
        root: &root,
        staging: &d.data.join("staging"),
        judge,
        most: None,
        clean,
        get: &|_, _| Err(sa::Miss::NotFound),
    };
    let mut out = vec![];
    let dirs = skill_dirs(&d.home);
    for (origin, dir) in &dirs {
        let now = stamp(dir);
        if seen.skills.get(origin).is_some_and(|w| w.stamp == now) {
            continue;
        }
        let took = match one(d, origin, dir, &cx) {
            Ok(t) => t,
            // The judge takes no call now: this one and the rest, at the next look.
            Err(why) => {
                seen.later_ms = Some(now_ms() + AGAIN_MS);
                out.push(format!("{origin}: {why}"));
                break;
            }
        };
        out.push(match &took {
            Ok(line) => line.clone(),
            Err(why) => format!("{origin}: {why}"),
        });
        seen.skills.insert(
            origin.clone(),
            Was {
                stamp: now,
                not: took.err(),
            },
        );
        save(&seen)?;
    }
    for r in skills::records(&root) {
        let origin = r.versions.iter().min_by_key(|v| v.n);
        let origin = origin.and_then(|v| v.origin.as_deref()).unwrap_or("");
        if origin.starts_with("~/.claude/") && !dirs.iter().any(|(o, _)| o == origin) {
            let off = skills::set_enabled_when(
                &root,
                Kind::Skill,
                &r.name,
                (false, skills::GONE),
                &|r| r.enabled,
            )?;
            out.extend(off);
        }
    }
    seen.skills.retain(|o, _| dirs.iter().any(|(x, _)| x == o));
    for (name, json) in servers(&d.home) {
        if !seen.servers.contains(&name) {
            if let Err(e) = propose(&name, &json) {
                out.push(format!("MCP «{name}»: {e}"));
            }
            seen.servers.push(name);
        }
    }
    save(&seen)?;
    Ok(out)
}

/// One skill of it, taken as `clio skills add` takes a folder, on the yes the person gave to all.
/// One the judge flags waits for a yes of its own: a skill is orders by nature, and only the person
/// tells the ones they want. `Err`: nothing could be said of it now; `Ok(Err)`: why Clio does not
/// have it.
fn one(d: &Dirs, origin: &str, dir: &Path, cx: &sa::Ctx) -> Res<Result<String, String>> {
    let root = cx.root;
    let silent = std::cell::RefCell::new(None);
    let judge = |t: &str, from: &str| {
        let v = (cx.judge)(t, from);
        match &v {
            Err(e) => *silent.borrow_mut() = Some(e.clone()),
            Ok(clio_toolhost::TextVerdict::NoAnswer) => {
                *silent.borrow_mut() = Some("the judge did not answer".into());
            }
            Ok(_) => {}
        }
        v
    };
    let cx = sa::Ctx {
        judge: &judge,
        ..*cx
    };
    let found = sa::prepare_as(&dir.display().to_string(), &[], &cx, Some(origin));
    if let Some(why) = silent.into_inner() {
        return Err(why);
    }
    Ok(found.and_then(|items| {
        let a = items.first().ok_or("no skill there")?;
        if a["judge"] == sa::judge_word(clio_toolhost::TextVerdict::Injection) {
            let st = super::pending::state(d);
            for p in super::pending::waiting(d) {
                if p.args["origin"] == origin {
                    let _ = clio_toolhost::pending::reject(&st, &p.id);
                }
            }
            let who = super::mcp_servers::PERSON;
            clio_toolhost::pending::set_aside_added(&st, who, who, a.clone())?;
            return Err(tr!(
                "espera tu sí: el juez vio en ella texto que da órdenes",
                "it waits for your yes: the judge saw text in it that gives orders"
            ));
        }
        // One the person turned off stays off, as it was.
        let name = a["name"].as_str().unwrap_or("");
        if skills::records(root)
            .iter()
            .any(|r| r.name == name && !r.enabled && r.off.as_deref() != Some(skills::GONE))
        {
            return Err("the person turned it off".into());
        }
        skills::register_found(root, a)
    }))
}

/// What of it Clio does not have, and why, for `clio skills`.
pub fn left_out(d: &Dirs) -> Vec<String> {
    let has: Vec<_> = skills::records(&skills::root(d))
        .into_iter()
        .filter(|r| r.enabled)
        .flat_map(|r| r.versions.into_iter().filter_map(|v| v.origin))
        .collect();
    seen(d)
        .skills
        .into_iter()
        .filter(|(o, _)| !has.contains(o))
        .filter_map(|(o, w)| Some(format!("{o}: {}", w.not?)))
        .collect()
}

#[cfg(test)]
mod tests;
