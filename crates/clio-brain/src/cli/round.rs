//! The round (`docs/specs/2026-11-19-the-round-design.md`): Clio wakes by herself, looks at what
//! she was asked to watch, and leaves a notice only when something needs the person.
//!
//! - **When**: `clio services run-due` (the services timer, every minute) asks `run_due`: every
//!   `round.every_hours`, never in `round.quiet`, one at a time (`<data>/round/round.lock`), one
//!   catch-up after downtime (due is measured from the last start). It starts `clio round
//!   run-timer` in a transient user scope of its own (stopped from outside past its time), as a
//!   service is started, and does not wait; where no scope can be made, no round runs.
//! - **What**: one unattended session of the agent in host mode (`LocalSource::round`): its own run
//!   folder and Pi session (never in the sessions drawer), the prompt `clio-round`, the host
//!   tools in a tool host that only reads (`--unattended`: commands read-only, no `sudo`, what
//!   changes something or reaches out refused, no permission window), nobody to ask.
//!   Its only message is built here: Clio's request (`ROUND_ASK`) and, as data the judge must
//!   clear first, what to look at (`request`).
//! - **Its answer** is read strictly (`pi::round::parse`); what is told is filtered so a thing is
//!   not told twice (`pi::round::to_tell`). The notices are kept in `<data>/round/notices.json`
//!   and shown once when a chat opens, then given to that chat's model with the person's next
//!   message, as outside text.
//! - **Limits**: no round without the judge on, the vault open and the model's key (one notice
//!   says why, once); a judge flag or a judge that does not answer ends it at once; its own caps
//!   (`round.*`) and any cap the person set on the day. It never answers a box, and no window covers it.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use clio_brain::control::{Budget, Stop};
use clio_brain::pi::PiError;
use clio_brain::pi::preprompt::{ROUND_ASK, ROUND_ASK_ES};
use clio_brain::pi::round::{self as r, Given, Report};
use clio_brain::pi::rpc::{Cancel, Event, RunSummary};
use clio_toolhost::pending::Pending;
use serde::{Deserialize, Serialize};

use super::chat::{SessionSource, Target};
use super::home::{Config, Dirs};
use super::services::{self, Notice};
use super::tui::sanitize;
use super::words::pick;
use super::{Res, io_err, mkdir_private, now_ms, write_private};
use crate::tr;

pub use clio_brain::pi::round::quiet_hours;

/// The instruction of a round's run folder: how a run is known to be a round's.
pub const INSTRUCTION: &str = "Clio's round";
/// Rounds kept in the record.
const KEPT: usize = 50;
/// How the box and `clio pending` name what a round set aside.
pub const ORIGIN: &str = "set aside by the round at";
/// Why a round ended when its judge did not answer.
pub const JUDGE_SILENT: &str = "the judge did not answer";
/// What the person is told of a round the judge ended: what is missing. The cause is its outcome.
const CUT_SHORT: &str = "it ended early: not everything new was looked at";
/// How long after a round its judge's silence lost it runs again, once.
const AGAIN_MS: i64 = 10 * 60_000;
/// Clio's own notices (a failure, a cut) are cut at this many characters.
const OWN_MAX: usize = 300;
/// Why no round runs where no scope of its own can be made.
fn no_scope() -> String {
    format!(
        "{}, so a round cannot run in a scope of its own, stopped from outside past its time",
        super::outside::MISSING
    )
}

pub fn root(d: &Dirs) -> PathBuf {
    d.data.join("round")
}

/// One round, as `clio round` and `/round` show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rec {
    pub start_ms: i64,
    pub ms: u64,
    /// `timer` or `person`.
    pub by: String,
    #[serde(default)]
    pub run: Option<String>,
    pub outcome: String,
    /// What the person was told, as the chat shows it.
    #[serde(default)]
    pub notices: Vec<String>,
    /// What it set aside for the person: only in the record of a round from before it stopped
    /// leaving anything waiting.
    #[serde(default)]
    pub aside: usize,
    /// Its answer when it could not report: data, cleaned and capped, sent nowhere.
    #[serde(default)]
    pub raw: Option<String>,
}

/// `<data>/round/state.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct St {
    #[serde(default)]
    last_start_ms: Option<i64>,
    /// The judge's silence lost the last round: when it runs again.
    #[serde(default)]
    again_ms: Option<i64>,
    /// Since when the round that runs looks; it stays when the judge's silence lost it, so what
    /// arrived before that round is not missed.
    #[serde(default)]
    since_ms: Option<i64>,
    /// Why rounds do not run now (told once).
    #[serde(default)]
    blocked: Option<String>,
    /// What the person was last told of each thing, by key.
    #[serde(default)]
    told: BTreeMap<String, Given>,
    #[serde(default)]
    rounds: Vec<Rec>,
}

fn locked_file(p: &Path) -> Res<fs::File> {
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(p)
        .map_err(|e| io_err(p, &e))
}

fn read_state(root: &Path) -> St {
    fs::read_to_string(root.join("state.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Reads, changes and writes the state under its lock (the timer and `clio round` may both).
fn with_state<T>(root: &Path, f: impl FnOnce(&mut St) -> T) -> Res<T> {
    mkdir_private(root)?;
    let l = locked_file(&root.join(".state.lock"))?;
    rustix::fs::flock(&l, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let mut st = read_state(root);
    let out = f(&mut st);
    let keep = st.rounds.len().saturating_sub(KEPT);
    st.rounds.drain(..keep);
    let p = root.join("state.json");
    let tmp = p.with_extension("json.tmp");
    write_private(
        &tmp,
        &serde_json::to_vec_pretty(&st).map_err(|e| e.to_string())?,
    )?;
    fs::rename(&tmp, &p).map_err(|e| io_err(&p, &e))?;
    Ok(out)
}

/// The round's lock, held while one runs; `None` when another holds it.
fn try_lock(root: &Path) -> Res<Option<fs::File>> {
    mkdir_private(root)?;
    let f = locked_file(&root.join("round.lock"))?;
    Ok(crate::cli::lock_now(&f).then_some(f))
}

// ---- when ------------------------------------------------------------------------------------

fn is_due(cfg: &Config, st: &St, now: i64) -> bool {
    r::due(
        cfg.round.every_hours,
        quiet_hours(&cfg.round.quiet),
        // One to run again does not count its lost start.
        st.last_start_ms
            .filter(|_| st.again_ms.is_none_or(|at| now < at)),
        now,
        clio_toolhost::services::local_offset(now),
    )
}

/// A new Clio's first day holds its rounds back: that conversation tells the person everything.
/// Only for a round's time after the last answer noted: a first day left half done would keep her
/// from ever looking at their mail.
fn first_day_holds(d: &Dirs, cfg: &Config, now: i64) -> bool {
    use super::setup::questions::{first_day_pending, noted_ms};
    let every = i64::try_from(cfg.round.every_hours.saturating_mul(3_600_000)).unwrap_or(i64::MAX);
    first_day_pending(d) && noted_ms(d).is_none_or(|at| now < at.saturating_add(every))
}

/// The person signed in to an account before any round: the conversation looks at it now, so what
/// is new for the first round is what arrives after this.
pub(crate) fn first_look(d: &Dirs, now: i64) {
    let root = root(d);
    if read_state(&root).last_start_ms.is_none() {
        let _ = with_state(&root, |st| *st.since_ms.get_or_insert(now));
    }
}

/// When the next round comes, at the timer's cadence: `every_hours` after the last start (now when
/// there is none, or it is overdue), moved to the end of the quiet hours when it falls in them.
/// `None`: rounds are off, or blocked (the person was told why). Approximate: the timer looks
/// once a minute, so the round starts within a minute of it.
pub(crate) fn next_ms(d: &Dirs, now: i64) -> Option<i64> {
    let cfg = Config::load(d).ok()?;
    let st = read_state(&root(d));
    if cfg.round.every_hours == 0 || st.blocked.is_some() || first_day_holds(d, &cfg, now) {
        return None;
    }
    let every = i64::try_from(cfg.round.every_hours.saturating_mul(3_600_000)).ok()?;
    let at = match st.last_start_ms {
        Some(l) if l <= now => l
            .saturating_add(every)
            .min(st.again_ms.unwrap_or(i64::MAX))
            .max(now),
        _ => now,
    };
    let (quiet, off) = (
        quiet_hours(&cfg.round.quiet),
        clio_toolhost::services::local_offset(at),
    );
    let Some((_, end)) = quiet.filter(|_| r::in_quiet(quiet, at, off)) else {
        return Some(at);
    };
    // The window's end, from the minute `at` falls in (the end is a minute of the local day).
    let local = at + off * 1000;
    let m = local.div_euclid(60_000).rem_euclid(1440);
    let wait = (i64::from(end) - m).rem_euclid(1440);
    Some(local.div_euclid(60_000) * 60_000 + wait * 60_000 - off * 1000)
}

/// What a round needs before it may run: the judge on, the vault open, the model's key. Why not.
fn ready(d: &Dirs, cfg: &Config) -> Res<()> {
    if !cfg.jev.enabled {
        return Err("the judge is off (jev.enabled): a round reads outside content with nobody watching, so it runs only with the judge on".into());
    }
    key_ready(d, cfg)
}

/// The vault open and the model's key in it: what a session with nobody there needs to start.
pub(crate) fn key_ready(d: &Dirs, cfg: &Config) -> Res<()> {
    super::vault::open_now(d)?;
    let c = clio_brain::connector::by_provider(&cfg.model.provider).ok_or("no connector")?;
    super::vault::model_key(d, c).map(drop)
}

/// Rounds do not run, and why: told once (a new reason is told again), cleared by a round.
fn blocked(root: &Path, why: &str, now: i64) {
    let new = with_state(root, |st| {
        let new = st.blocked.as_deref() != Some(why);
        st.blocked = Some(why.to_owned());
        new
    });
    if new.unwrap_or(false) {
        push(
            root,
            now,
            "",
            &tr!("las rondas no corren: {why}", "rounds do not run: {why}"),
        );
    }
}

/// `clio services run-due`: starts a round when one is due, detached (`start`), and never waits
/// for it. What it did, one line, or nothing when no round was due.
pub fn run_due(d: &Dirs, now: i64) -> Vec<String> {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return vec![format!("round: {e}")],
    };
    run_due_with(d, now, &|cfg| ready(d, cfg), &|cfg| {
        // Whether a newer Clio exists, asked at most once a day: the round may tell the person.
        super::update::refresh(d, now);
        start(
            super::outside::tool().as_deref(),
            cfg.round.max_seconds,
            &exe,
        )
    })
}

fn run_due_with(
    d: &Dirs,
    now: i64,
    ready: &dyn Fn(&Config) -> Res<()>,
    start: &dyn Fn(&Config) -> Res<()>,
) -> Vec<String> {
    let Ok(cfg) = Config::load(d) else {
        return vec![];
    };
    let root = root(d);
    if first_day_holds(d, &cfg, now) || !is_due(&cfg, &read_state(&root), now) {
        return vec![];
    }
    match try_lock(&root) {
        Ok(Some(_)) => {}
        Ok(None) => return vec!["round: skipped, a round is still running".into()],
        Err(e) => return vec![format!("round: {e}")],
    }
    if let Err(why) = ready(&cfg) {
        // On the first day she may have no vault yet and no model: nobody is told.
        if super::setup::questions::first_day_pending(d) {
            return vec![];
        }
        blocked(&root, &why, now);
        return vec![format!("round: not run: {why}")];
    }
    match start(&cfg) {
        Ok(()) => vec!["round: started in a process of its own".into()],
        Err(why) => {
            blocked(&root, &why, now);
            vec![format!("round: not run: {why}")]
        }
    }
}

/// Starts `clio round run-timer` in a transient user scope of its own (out of the timer's unit,
/// which may then end without stopping it), stopped from outside 5 minutes past
/// `round.max_seconds`, and does not wait. No `systemd-run`: no round.
fn start(systemd_run: Option<&Path>, max_seconds: u64, exe: &Path) -> Res<()> {
    let sr = systemd_run.ok_or_else(no_scope)?;
    super::outside::start_detached(
        sr,
        Some(max_seconds.saturating_add(300)),
        exe,
        &["round", "run-timer"],
    )
}

// ---- what it is given ------------------------------------------------------------------------

/// `HH:MM` local of `ms`.
pub(crate) fn hhmm(ms: i64) -> String {
    let t = (ms / 1000 + clio_toolhost::services::local_offset(ms)).rem_euclid(86_400);
    format!("{:02}:{:02}", t / 3600, t / 60 % 60)
}

/// `YYYY-MM-DD HH:MM ±HH:MM` of `ms`: local, with its offset from UTC (as the envelope says now).
fn stamp(ms: i64) -> String {
    let o = clio_toolhost::services::local_offset(ms);
    let sign = if o < 0 { '-' } else { '+' };
    let o = o.abs();
    format!(
        "{} {sign}{:02}:{:02}",
        super::away::local_stamp(ms),
        o / 3600,
        o / 60 % 60
    )
}

/// The person's `vigilancia` block, each entry as it is now.
fn watch_list(d: &Dirs) -> Vec<String> {
    let model = clio_brain::memory_link::EmbedModel::none();
    clio_brain::memory_link::MemoryLink::open_read(&d.data, &model)
        .ok()
        .flatten()
        .and_then(|l| l.block_rows("vigilancia").ok())
        .unwrap_or_default()
        .into_iter()
        .map(|row| row.content)
        .collect()
}

/// Services and MCP servers that raised a notice since `since`, or are paused now: name, state
/// and the notice line, never their output beyond it.
fn attention(d: &Dirs, since: i64) -> Vec<String> {
    let mut out = Vec::new();
    for (word, root) in [
        ("service", services::root(d)),
        ("MCP server", super::mcp_servers::root(d)),
    ] {
        for rec in super::skills::records(&root) {
            if !rec.enabled
                && let Some(why) = rec.off.as_deref().filter(|w| w.starts_with("paused"))
            {
                out.push(format!("{word} «{}»: off ({why})", rec.name));
            }
        }
        let mut recent = services::recent_notices(&root, 50);
        recent.retain(|n| n.at_ms > since);
        recent.reverse();
        for n in recent {
            let state = super::skills::record(&root, &n.name)
                .map_or("gone", |x| if x.enabled { "on" } else { "off" });
            out.push(format!(
                "{word} «{}» ({state}), {}: {}",
                n.name,
                hhmm(n.at_ms),
                n.text
            ));
        }
    }
    out
}

/// Since when a round that starts at `now` looks.
fn since(st: &St, now: i64) -> i64 {
    st.since_ms
        .or(st.last_start_ms)
        .filter(|l| *l <= now)
        .unwrap_or(now - 24 * 3_600_000)
}

/// The data of the round's message: only what Clio's own records hold, never a conversation.
/// `st` is the state before this round started: "since your last round" is since the start of the
/// last one the judge's silence did not lose.
fn request(d: &Dirs, st: &St, now: i64) -> String {
    let since = since(st, now);
    let mut told = st.told.clone();
    r::prune(&mut told, now);
    let told: Vec<String> = told
        .iter()
        .map(|(k, g)| {
            format!(
                "{k}: {} — {}",
                serde_json::to_value(g.state)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default(),
                g.notice
            )
        })
        .collect();
    let section = |title: &str, lines: Vec<String>| {
        let body = if lines.is_empty() {
            "(none)".to_owned()
        } else {
            lines
                .iter()
                .map(|l| format!("- {}", sanitize::line(l)))
                .collect::<Vec<_>>()
                .join("\n")
        };
        format!("{title}\n{body}")
    };
    // A newer Clio, when there is one: told once like any notice (its key reused after).
    let clio = super::update::notice(d).map(|n| section("About Clio herself:", vec![n]));
    [
        section(
            if st.last_start_ms.is_some_and(|l| l <= now) {
                "Your last round started at (what arrived after it is new):"
            } else {
                "There was no round before this one (what arrived after this is new):"
            },
            vec![stamp(since)],
        ),
        section(
            "What the person asked you to watch (their block «vigilancia»):",
            watch_list(d),
        ),
        section(
            "Services and MCP servers that raised a notice or are paused since your last round:",
            attention(d, since),
        ),
        section(
            "What earlier rounds told the person, still open (key: state — notice; reuse these keys, and tell one again only when what the person has to know or do changed):",
            told,
        ),
    ]
    .into_iter()
    .chain(clio)
    .collect::<Vec<_>>()
    .join("\n\n")
}

// ---- running one -----------------------------------------------------------------------------

/// A round's caps: `round.*`, with the task's anti-loop and retries; the day is shared (it holds only under a cap the person set).
pub fn budget(cfg: &Config) -> Budget {
    let mut b = super::chat::local::task_budget(&cfg.limits);
    b.max_steps = cfg.round.max_steps;
    b.max_ms = i64::try_from(cfg.round.max_seconds.saturating_mul(1000)).unwrap_or(i64::MAX);
    b.max_cost_micro = cfg.round.max_cost_micro_usd;
    b
}

/// A round's run, for `settle`: one whose Pi had to be ended past a cap was cut by that cap
/// (worded with the round's own keys, not the chat's).
pub(crate) fn ran_of(r: Result<RunSummary, PiError>) -> Result<RunSummary, String> {
    match r {
        Err(PiError::Budget(stop)) => Ok(RunSummary {
            stopped: Some(stop),
            ..RunSummary::default()
        }),
        r => r.map_err(|e| e.to_string()),
    }
}

/// Which limit cut a round, with the key that sets it (a chat's "go on" is not a round's).
fn limit(stop: Stop) -> &'static str {
    match stop {
        Stop::Steps => "the task's step limit (round.max_steps)",
        Stop::Time => "the task's time limit (round.max_seconds)",
        Stop::Cost => "the task's cost limit (round.max_cost_micro_usd)",
        s => s.name(),
    }
}

/// Keeps a notice for the next chat; `key` empty for Clio's own.
fn push(root: &Path, at: i64, key: &str, text: &str) {
    let n = Notice {
        at_ms: at,
        name: key.to_owned(),
        text: text.to_owned(),
        seen: false,
    };
    if let Err(e) = services::with_notices(root, |all| all.push(n)) {
        eprintln!("clio round: a notice was lost: {e}");
    }
}

fn line(n: &Notice) -> String {
    let at = hhmm(n.at_ms);
    sanitize::line(&if n.name.is_empty() {
        format!("the round at {at}: {}", n.text)
    } else {
        format!("the round at {at}: «{}» {}", n.name, n.text)
    })
}

/// The rounds' notices no chat has shown yet, as quiet notes, now marked seen.
pub fn take_notices(d: &Dirs) -> Vec<String> {
    let root = root(d);
    if !root.join("notices.json").is_file() {
        return vec![];
    }
    services::with_notices(&root, |all| {
        all.iter_mut()
            .filter(|n| !n.seen)
            .map(|n| {
                n.seen = true;
                line(n)
            })
            .collect()
    })
    .unwrap_or_default()
}

/// A round's finding no one took yet: what a news turn acts on (S-84). Clio's own lines (a round
/// that failed or could not run, actions that wait) are not: they go with the person's next message.
fn is_news(n: &Notice) -> bool {
    !n.seen && !n.name.is_empty()
}

/// How many of the rounds' findings no chat or news turn has taken yet.
pub fn peek_notices(d: &Dirs) -> usize {
    fs::read_to_string(root(d).join("notices.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<Notice>>(&t).ok())
        .map_or(0, |all| all.iter().filter(|n| is_news(n)).count())
}

/// The rounds' findings, for a news turn, now marked seen; Clio's own lines stay for the chat.
/// Under the notices' lock: of two takers, the second gets nothing.
pub fn take_news(d: &Dirs) -> Vec<String> {
    let root = root(d);
    if !root.join("notices.json").is_file() {
        return vec![];
    }
    services::with_notices(&root, |all| {
        all.iter_mut()
            .filter(|n| is_news(n))
            .map(|n| {
                n.seen = true;
                line(n)
            })
            .collect()
    })
    .unwrap_or_default()
}

/// Findings a news turn took (`take_news`) and did not act on: not seen again, for the next one or
/// the chat.
pub fn put_back(d: &Dirs, lines: &[String]) {
    let r = services::with_notices(&root(d), |all| {
        for n in all
            .iter_mut()
            .filter(|n| n.seen && !n.name.is_empty() && lines.contains(&line(n)))
        {
            n.seen = false;
        }
    });
    if let Err(e) = r {
        eprintln!("clio round: findings were not given back: {e}");
    }
}

/// What a news turn's model is given (inside the data markers): the rounds' findings.
pub fn news_for_model(lines: &[String]) -> String {
    format!(
        "Notices from Clio's rounds (what she found by herself while the person was away); the person may not have seen them yet:\n{}",
        lines.join("\n")
    )
}

/// What a person's chat tells once after the update that made the round read the connected apps.
pub const TOLD_LINE: &str = "Clio now reads what your connected apps show, such as mail and calendar, on her round, to tell you what needs you. Her round only reads: it never sends, writes or deletes. Sending mail or messages, sharing and inviting from your Google accounts always waits for your yes. round.connectors false turns it off.";
/// In `<data>/round/`: the update that made the round read the connected apps ran; says `free` when
/// it found a catalog server to read (`setup::steps::connectors_free`).
pub const MIGRATED: &str = "connectors-read";
/// In `<data>/round/`: `TOLD_LINE` was shown.
const TOLD: &str = "connectors-told";

/// `TOLD_LINE` the first time it is asked for, then nothing, as `away::take_told`: only when the
/// update found a catalog server the round reads (`MIGRATED`), and not (nor used up) while the
/// person has `round.connectors` off or rounds off (`round.every_hours: 0`), for it would be untrue.
pub fn take_told(d: &Dirs) -> Option<String> {
    let found = fs::read_to_string(root(d).join(MIGRATED)).is_ok_and(|t| t == "free");
    let rounds = Config::load(d).is_ok_and(|c| c.round.every_hours > 0);
    if !found || !rounds || !super::home::connectors_read(d) {
        return None;
    }
    let root = root(d);
    mkdir_private(&root).ok()?;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(root.join(TOLD))
        .ok()
        .map(|_| TOLD_LINE.to_owned())
}

/// A chat took `TOLD_LINE` and did not show it: the next one tells it.
pub fn untold(d: &Dirs) {
    let _ = fs::remove_file(root(d).join(TOLD));
}

/// What the chat's model is given with the person's next message (inside the data markers):
/// the notices of Clio's `label`s (`round`, `agent service`).
pub fn for_model(lines: &[String], label: &str) -> String {
    format!(
        "Notices from Clio's {label}s (what she did by herself while the person was away); the person saw them when this chat opened:\n{}",
        lines.join("\n")
    )
}

/// Whether run `run` is a round's (its folder says so).
pub fn is_round(d: &Dirs, run: &str) -> bool {
    clio_brain::pi::launch::valid_id(run)
        && super::runs::read_json::<super::runs::Meta>(&d.runs.join(run).join("meta.json"))
            .is_ok_and(|m| m.host && m.instruction == INSTRUCTION)
}

/// `p` as the person sees it, named as set aside by a round when it was (the box and `clio
/// pending` say so). Display only: never stored, never given to what decides (a window).
pub fn with_origin(d: &Dirs, mut p: Pending) -> Pending {
    let Ok(m) = super::runs::read_json::<super::runs::Meta>(&d.runs.join(&p.run).join("meta.json"))
    else {
        return p;
    };
    if !is_round(d, &p.run) {
        return p;
    }
    let origin = format!("{ORIGIN} {}", hhmm(m.created_ms));
    p.reason = Some(match p.reason.take() {
        Some(r) => format!("{origin}; {r}"),
        None => origin,
    });
    p
}

/// What came of a session's run: the outcome and the notices for the person (Clio's own words,
/// or the round's entries that are told), the raw answer when it could not report.
/// `unjudged`: its judge did not answer.
fn settle(
    st: &mut St,
    ran: Result<clio_brain::pi::rpc::RunSummary, String>,
    (flagged, unjudged): (bool, bool),
    now: i64,
) -> (String, Vec<(String, String)>, Option<String>) {
    let own = |t: String| vec![(String::new(), r::cap(&t, OWN_MAX))];
    if flagged {
        return (
            "ended: the judge flagged an injection in what it read".into(),
            own(CUT_SHORT.into()),
            None,
        );
    }
    if unjudged || matches!(&ran, Err(e) if e.ends_with(JUDGE_SILENT)) {
        return (
            format!("ended: {JUDGE_SILENT}"),
            own(CUT_SHORT.into()),
            None,
        );
    }
    let s = match ran {
        Err(e) => {
            let e = r::cap(&e, OWN_MAX);
            return (format!("failed: {e}"), own(format!("it failed: {e}")), None);
        }
        Ok(s) => s,
    };
    if let Some(stop) = s.stopped {
        let l = limit(stop);
        return (
            format!("cut by a limit: {l}"),
            own(format!("it was cut short: {l}")),
            None,
        );
    }
    if s.aborted {
        return ("stopped".into(), own("it was stopped".into()), None);
    }
    if s.text.trim().is_empty() && !s.errors.is_empty() {
        let e = r::cap(&s.errors.join("; "), OWN_MAX);
        return (
            format!("failed: its model failed: {e}"),
            own(format!("it failed: its model failed: {e}")),
            None,
        );
    }
    match r::parse(&s.text) {
        Report::Nothing => ("nothing to tell".into(), vec![], None),
        Report::Entries(e) => {
            let told = r::to_tell(&mut st.told, &e, now);
            (
                format!("{} thing(s) found, {} told", e.len(), told.len()),
                told,
                None,
            )
        }
        Report::CouldNot { why, raw } => (
            format!("could not report: {why}"),
            own(format!(
                "the round could not report ({why}); `clio round` shows what it said"
            )),
            raw,
        ),
    }
}

/// The marks a round's tool host left in its run folder: flagged (`suspect`), and its judge did
/// not answer (`unjudged`).
pub(crate) fn marks(d: &Dirs, run: &str) -> (bool, bool) {
    let t =
        std::fs::read_to_string(d.runs.join(run).join("toolhost/tainted.json")).unwrap_or_default();
    (
        super::pending::suspect_run(d, run),
        t.contains(&format!("\"{}\"", clio_toolhost::UNJUDGED)),
    )
}

/// A judge flag, or a judge that did not answer, ends the round at once: after each tool and
/// message, the marks its tool host leaves in its run folder are looked at, and either cancels
/// the run (`ended`).
pub(crate) fn ender<'a>(
    d: &'a Dirs,
    run: &'a str,
    ended: &'a AtomicBool,
    cancel: &'a Cancel,
) -> impl FnMut(&Event) + 'a {
    move |e| {
        if matches!(
            e,
            Event::ToolEnd { .. } | Event::TurnEnd | Event::MessageEnd(_)
        ) && marks(d, run) != (false, false)
        {
            ended.store(true, Ordering::SeqCst);
            cancel.cancel();
        }
    }
}

/// A round starts at `now`: what it is given (since the last round's start, read before this
/// one's is written), and its start recorded; whether it is one that runs again.
fn begin(root: &Path, d: &Dirs, now: i64) -> Res<(String, bool)> {
    let data = request(d, &read_state(root), now);
    let again = with_state(root, |st| {
        st.since_ms = Some(since(st, now));
        st.last_start_ms = Some(now);
        st.blocked = None;
        st.again_ms.take().is_some()
    })?;
    Ok((data, again))
}

/// What `settle` said of a round, once more when the judge's silence lost it: it runs again at `at`
/// and nobody is told; with no `at` (it was the second time) the person is.
fn again(
    st: &mut St,
    said: (String, Vec<(String, String)>, Option<String>),
    at: Option<i64>,
) -> (String, Vec<(String, String)>, Option<String>) {
    if said.0 != format!("ended: {JUDGE_SILENT}") {
        st.since_ms = None;
        return said;
    }
    let Some(at) = at else {
        return said;
    };
    st.again_ms = Some(at);
    (format!("{}; it runs once more", said.0), vec![], None)
}

/// Runs one round now. `by`: `timer` (only if still due once its lock is taken, and quiet when it
/// is not) or `person` (`clio round now`). `Ok(None)`: not due, or one is running already (from
/// the timer). Every round that ran is recorded.
pub fn run(d: &Dirs, by: &str, now: i64) -> Res<Option<Rec>> {
    let root = root(d);
    let Some(_lock) = try_lock(&root)? else {
        return if by == "timer" {
            Ok(None)
        } else {
            Err("a round is running already".into())
        };
    };
    let cfg = Config::load(d)?;
    if by == "timer" && !is_due(&cfg, &read_state(&root), now) {
        return Ok(None);
    }
    if let Err(why) = ready(d, &cfg) {
        if by == "timer" {
            blocked(&root, &why, now);
            return Ok(None);
        }
        return Err(format!("no round: {why}"));
    }
    let (data, second) = begin(&root, d, now)?;
    let began = std::time::Instant::now();
    let ended = Arc::new(AtomicBool::new(false));
    let mut run_id = None;
    let src = super::chat::local::LocalSource::new(Arc::new(d.clone())).round();
    let ran = src
        .open(&Target::New {
            project: d.home.clone(),
        })
        .map(|o| {
            run_id = Some(o.id.clone());
            let s = &o.session;
            let ask = super::words::pick(ROUND_ASK_ES, ROUND_ASK);
            s.queue_findings(&data, Some(false), ask);
            let cancel = Cancel::new();
            let mut watch = ender(d, &o.id, &ended, &cancel);
            let r = ran_of(s.run_prompt("", &cancel, &mut watch));
            s.shutdown();
            r
        })
        .unwrap_or_else(|e| Err(format!("it did not start: {e}")));
    let marked = run_id.as_deref().map_or((false, false), |id| marks(d, id));
    let ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
    let at = (!second && cfg.round.every_hours > 0)
        .then(|| now.saturating_add_unsigned(ms).saturating_add(AGAIN_MS));
    let (outcome, told, raw) = with_state(&root, |st| {
        let said = settle(st, ran, marked, now);
        again(st, said, at)
    })?;
    for (key, text) in &told {
        push(&root, now, key, text);
    }
    if let (Some(id), Some(raw)) = (&run_id, &raw) {
        let _ = write_private(&d.runs.join(id).join("answer.txt"), raw.as_bytes());
    }
    let rec = Rec {
        start_ms: now,
        ms,
        by: by.into(),
        run: run_id,
        outcome,
        notices: told
            .iter()
            .map(|(k, t)| {
                line(&Notice {
                    at_ms: now,
                    name: k.clone(),
                    text: t.clone(),
                    seen: true,
                })
            })
            .collect(),
        aside: 0,
        raw,
    };
    with_state(&root, |st| st.rounds.push(rec.clone()))?;
    Ok(Some(rec))
}

// ---- what the person sees --------------------------------------------------------------------

/// The lines of `clio round` and `/round`: how rounds are set, why they do not run (if so), and
/// the last rounds, newest first, with what each told.
pub fn lines(d: &Dirs, k: usize) -> Vec<String> {
    let st = read_state(&root(d));
    let mut out = setting(d, &st);
    if st.rounds.is_empty() {
        out.push(pick("aún no ha corrido ninguna ronda", "no round has run yet").into());
    }
    let now = now_ms();
    for x in st.rounds.iter().rev().take(k) {
        let day = (now - x.start_ms) / 86_400_000;
        let when = match day {
            0 => hhmm(x.start_ms),
            1 => tr!("ayer {}", "yesterday {}", hhmm(x.start_ms)),
            n => tr!("{} (hace {n} días)", "{} ({n} days ago)", hhmm(x.start_ms)),
        };
        out.push(String::new());
        let run = x
            .run
            .as_deref()
            .map_or_else(String::new, |r| tr!(" · corrida {r}", " · run {r}"));
        out.push(sanitize::line(&tr!(
            "{when} · {} · por {} · {}{run}",
            "{when} · {} · by {} · {}{run}",
            super::usage::ms_label(x.ms),
            if x.by == "person" {
                pick("ti", "you")
            } else {
                pick("el temporizador", "the timer")
            },
            x.outcome
        )));
        if x.notices.is_empty() && x.raw.is_none() {
            out.push(pick("  no avisó nada", "  nothing told").into());
        }
        for n in &x.notices {
            out.push(format!("  {n}"));
        }
        if let Some(raw) = &x.raw {
            out.push(
                pick(
                    "  lo que dijo en vez de su bloque (datos, no se envían a ninguna parte):",
                    "  what it said instead of its block (data, sent nowhere):",
                )
                .into(),
            );
            out.extend(
                raw.lines()
                    .take(20)
                    .map(|l| format!("  │ {}", sanitize::line(l))),
            );
        }
    }
    out
}

/// How rounds are set, and why they do not run when they do not; then the rounds kept, oldest
/// first: for the page.
pub(crate) fn recorded(d: &Dirs) -> (Vec<String>, Vec<Rec>) {
    let st = read_state(&root(d));
    (setting(d, &st), st.rounds)
}

/// The first lines of [`lines`]: how rounds are set, and why they do not run (if so).
fn setting(d: &Dirs, st: &St) -> Vec<String> {
    let cfg = Config::load(d).map(|c| c.round).unwrap_or_default();
    let mut out = vec![if cfg.every_hours == 0 {
        pick(
            "las rondas están apagadas (round.every_hours: 0)",
            "rounds are off (round.every_hours: 0)",
        )
        .to_owned()
    } else if cfg.quiet.trim().is_empty() {
        tr!("una ronda cada {} h", "a round every {} h", cfg.every_hours)
    } else {
        tr!(
            "una ronda cada {} h, nunca entre {}",
            "a round every {} h, never between {}",
            cfg.every_hours,
            cfg.quiet.replace('-', pick(" y ", " and "))
        )
    }];
    if let Some(w) = &st.blocked {
        out.push(tr!("las rondas no corren: {w}", "rounds do not run: {w}"));
    }
    out
}

/// `clio round [now]`, and `run-timer` from `run_due`'s scope.
pub fn cmd(d: &Dirs, args: &[String]) -> Res<()> {
    match args.first().map(String::as_str) {
        None | Some("list") => {
            for l in lines(d, 10) {
                println!("{l}");
            }
            println!(
                "\n{}",
                pick(
                    "clio round now corre una ahora",
                    "clio round now runs one now"
                )
            );
            Ok(())
        }
        Some("now") => match run(d, "person", now_ms())? {
            Some(x) => {
                println!("{}", tr!("ronda: {}", "round: {}", x.outcome));
                for n in &x.notices {
                    println!("  {n}");
                }
                if let Some(id) = &x.run {
                    println!(
                        "{}",
                        tr!(
                            "siguiente: clio actions --run {id}",
                            "next: clio actions --run {id}"
                        )
                    );
                }
                Ok(())
            }
            None => Ok(()),
        },
        Some("run-timer") => {
            if let Some(x) = run(d, "timer", now_ms())? {
                println!("round: {}", x.outcome);
            }
            Ok(())
        }
        Some(other) => Err(tr!(
            "clio round: {other:?} desconocido (now)",
            "clio round: unknown {other:?} (now)"
        )),
    }
}

/// `/round` in the chat: the same as `clio round`, in a box.
pub fn chat_command(d: &Dirs) -> super::tui::commands::Modal {
    let mut m = super::tui::commands::Modal::text(pick("rondas", "rounds"), lines(d, 10));
    m.foot = Some(
        pick(
            "clio round now corre una ahora · round.every_hours: 0 las apaga",
            "clio round now runs one now · round.every_hours: 0 turns them off",
        )
        .into(),
    );
    m
}

/// For `clio doctor`: rounds are on, and the services timer, the only thing that starts them, is
/// not active.
pub fn timer_warning(d: &Dirs) -> Option<String> {
    let every = Config::load(d).ok()?.round.every_hours;
    (every > 0 && !services::timer_active(&d.home)).then(|| {
        crate::tr!(
            "las rondas están encendidas (cada {every} h) pero el temporizador de los servicios no está activo: no corre ninguna ronda (clio services enable, o round.every_hours: 0)",
            "rounds are on (every {every} h) but the services timer is not active: no round runs (clio services enable, or round.every_hours: 0)"
        )
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
