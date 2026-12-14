//! One run of an agent service (S-78, `docs/specs/2026-12-06-agent-services-design.md`): an
//! unattended session of its own, as a round's (`round.rs`): its run folder (`meta.instruction`
//! `instruction_of`) with Pi inside, never in the sessions drawer; the prompt
//! `clio-agent-service@1`; a writer's tool host held to the service's scope (`--child write
//! --scope <run>/scope.json`); the manifest's caps and the day's (counted, and a cap only if the
//! person set one). Its only message is built here, as data the judge must clear first
//! (`request`). What it leaves (its report, the files it changed, what its scope refused) makes
//! the run's record, and `outcome` says what it ended as.
//!
//! - **Not ready** (the judge off, the vault locked or without the model's key, the day's budget
//!   spent under a cap the person set): a `waiting` run, and no session.
//! - **A judge flag or a judge that does not answer** ends it at once (`round::ender`), and the
//!   run failed.

use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use clio_brain::control::{Budget, DayBudget, Stop};
use clio_brain::pi::round::cap;
use clio_brain::pi::rpc::{Cancel, RunSummary};
use clio_toolhost::grant;
use clio_toolhost::pending::Pending;
use clio_toolhost::scope::{self, Refusal, Scope};
use clio_toolhost::services::{AgentLimits, Manifest, Run};

use super::chat::local::{AgentRun, LocalSource};
use super::chat::{SessionSource, Target};
use super::home::{Config, Dirs};
use super::{Res, io_err, mkdir_private, now_ms, round, write_private};

/// The report kept of a run, and the part of it the next run is given.
pub const MAX_REPORT: usize = 16 * 1024;
pub const PREVIOUS_REPORT: usize = 4 * 1024;
/// Clio's request that goes with the run's data.
pub const ASK: &str = "This is a run of a service the person scheduled: nobody is here. Carry out the instruction in the data that follows, within its scope, then end with your report.";
/// Why a run ended, cut at this many characters.
const WHY_MAX: usize = 300;

/// The instruction of an agent service's run folder: how a run is known to be that service's.
pub fn instruction_of(name: &str) -> String {
    format!("service «{name}»")
}

/// What a run needs before it may start: the judge on, the vault open with the model's key, and
/// the day's budget not spent (it can be only under a cap the person set). Why not.
pub(crate) fn ready(d: &Dirs) -> Result<(), String> {
    let cfg = Config::load(d)?;
    if !cfg.jev.enabled {
        return Err("the judge is off (jev.enabled): an agent service reads outside content with nobody watching, so it runs only with the judge on".into());
    }
    round::key_ready(d, &cfg)?;
    day_open(&cfg.limits, &d.day_file(), now_ms())
}

/// The day host mode keeps (`LocalSource::open`), which the run spends from: why it is spent, if it
/// is. A cap of 0 (the factory's) is no cap, so it is never spent.
pub(crate) fn day_open(l: &super::home::Limits, file: &Path, now: i64) -> Result<(), String> {
    let mut day = DayBudget::kept(
        file,
        super::home::cap(l.day_cost_micro_usd),
        super::home::cap(l.day_steps),
    );
    if day.spent(now) >= day.max_cost_micro {
        return Err(format!("{} is spent", Stop::DayCost.name()));
    }
    if day.steps() >= day.max_steps {
        return Err(format!("{} is spent", Stop::DaySteps.name()));
    }
    Ok(())
}

/// A run's caps: the manifest's `limits`, with the task's anti-loop and retries, as
/// `round::budget` sets a round's; the day is shared (it holds only under a cap the person set).
pub(crate) fn budget(cfg: &Config, l: &AgentLimits) -> Budget {
    let mut b = super::chat::local::task_budget(&cfg.limits);
    b.max_steps = l.steps;
    b.max_ms = i64::try_from(l.seconds.saturating_mul(1000)).unwrap_or(i64::MAX);
    b.max_cost_micro = l.cost_micro_usd;
    b
}

/// `s` cut to at most `max` bytes, at a character's edge, an ellipsis marking the cut.
fn head(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut i = max.saturating_sub('…'.len_utf8());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    format!("{}…", &s[..i])
}

/// The data of the run's message: the person's instruction, its scope in plain words, the
/// previous run's report (capped) and today's date.
pub(crate) fn request(m: &Manifest, prev: Option<&Run>, now: i64) -> String {
    let list = |v: &[String]| {
        if v.is_empty() {
            "none".to_owned()
        } else {
            v.join(", ")
        }
    };
    let (instruction, web, calls) = m.agent.as_ref().map_or(("", "none".to_owned(), 0), |a| {
        (a.instruction.as_str(), list(&a.web), a.limits.web_calls)
    });
    let previous = prev
        .map(|r| r.report.as_str())
        .filter(|r| !r.trim().is_empty())
        .map_or_else(
            || "(none: this is its first run)".to_owned(),
            |r| head(r, PREVIOUS_REPORT),
        );
    let today = clio_toolhost::pending::local(now, "%Y-%m-%d").unwrap_or_default();
    format!(
        "The person's instruction:\n{instruction}\n\nYour scope:\n- you write files only under: {}\n- you also read: {}\n- your web tools: {web} (at most {calls} calls in this run)\nNothing else of the person's home is yours: the rest is refused.\n\nThe previous run's report:\n{previous}\n\nToday is {today}.",
        list(&m.writes),
        list(&m.reads),
    )
}

/// Which limit cut a run, with the manifest's key that sets it (`round::limit`'s, for a service).
fn limit(stop: Stop) -> &'static str {
    match stop {
        Stop::Steps => "the run's step limit (limits.steps)",
        Stop::Time => "the run's time limit (limits.seconds)",
        Stop::Cost => "the run's cost limit (limits.cost_micro_usd)",
        s => s.name(),
    }
}

/// What a run ended as, and why in a few words: `failed` when it ended in error or on a limit,
/// when the judge flagged or did not answer (`flagged`), or on the web-call cap; `attention` on
/// any other refusal or a report whose first line is `look:`; `ok` otherwise.
pub(crate) fn outcome(
    ran: &Result<RunSummary, String>,
    refused: &[Refusal],
    report: &str,
    flagged: bool,
) -> (&'static str, String) {
    if flagged {
        return (
            "failed",
            "it was ended: the judge flagged what it read, or did not answer".into(),
        );
    }
    let s = match ran {
        Err(e) => return ("failed", cap(e, WHY_MAX)),
        Ok(s) => s,
    };
    if let Some(stop) = s.stopped {
        return ("failed", format!("cut by a limit: {}", limit(stop)));
    }
    if s.aborted {
        return ("failed", "it was stopped".into());
    }
    if s.text.trim().is_empty() && !s.errors.is_empty() {
        return (
            "failed",
            cap(
                &format!("its model failed: {}", s.errors.join("; ")),
                WHY_MAX,
            ),
        );
    }
    if let Some(r) = refused.iter().find(|r| r.why.contains("web-call cap")) {
        return ("failed", cap(&r.why, WHY_MAX));
    }
    if let Some(r) = refused.first() {
        return (
            "attention",
            cap(&format!("{} refused: {}", refused.len(), r.why), WHY_MAX),
        );
    }
    match report
        .lines()
        .next()
        .and_then(|l| l.trim().strip_prefix("look:"))
    {
        Some(l) => ("attention", cap(l.trim(), WHY_MAX)),
        None => ("ok", String::new()),
    }
}

/// The files a run wrote or changed, once each, as its journal (`changes.jsonl`) names them.
fn changed_files(toolhost: &std::path::Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for v in std::fs::read_to_string(toolhost.join("changes.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
    {
        // A folder has no `sha256`.
        if let (Some(p), true) = (v["path"].as_str(), v["sha256"].is_string())
            && !out.iter().any(|o| o == p)
        {
            out.push(p.to_owned());
        }
    }
    out
}

/// `<services>/agent-notices.json`: one notice per run, shown when a chat opens and given to its
/// model with the person's next message (the services' quiet notices are never given to it).
const NOTICES: &str = "agent-notices.json";
/// A notice names at most this many files, and this many refusals.
const NOTICE_FILES: usize = 10;
const NOTICE_REFUSED: usize = 5;

/// `v`, at most `max` of them, then how many more.
fn some_of(v: &[String], max: usize) -> String {
    let mut s = v.iter().take(max).cloned().collect::<Vec<_>>().join(", ");
    if v.len() > max {
        s.push_str(&format!(" and {} more", v.len() - max));
    }
    s
}

/// The notice of `run`: its report's first line (a failed or waiting run: why), the files it
/// wrote, what was refused, and the Obsidian warning.
pub(crate) fn notice_of(name: &str, run: &Run, at_hhmm: &str, obsidian: Option<&str>) -> String {
    let first = if run.outcome == "failed" || run.outcome == "waiting" {
        format!("{}: {}", run.outcome, run.why)
    } else {
        run.report
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map_or_else(|| "(it left no report)".to_owned(), |l| cap(l, WHY_MAX))
    };
    let mut parts = vec![format!("«{name}» ({at_hhmm}): {first}")];
    if !run.files.is_empty() {
        let names: Vec<String> = run
            .files
            .iter()
            .map(|f| f.rsplit('/').next().unwrap_or(f).to_owned())
            .collect();
        parts.push(format!("wrote: {}", some_of(&names, NOTICE_FILES)));
    }
    if !run.refused.is_empty() {
        parts.push(format!(
            "refused: {}",
            some_of(&run.refused, NOTICE_REFUSED)
        ));
    }
    parts.extend(obsidian.map(str::to_owned));
    parts.join("; ")
}

/// When a write folder is inside an Obsidian vault (a `.obsidian` above it) with community
/// plugins: those can run what is written in a note. Nothing is blocked; the person is told.
pub(crate) fn obsidian_warning(writes: &[String]) -> Option<String> {
    writes.iter().find_map(|w| {
        std::path::Path::new(w).ancestors().find_map(|a| {
            // Anything but an empty list counts as plugins, a file that cannot be read too.
            let none = match std::fs::read_to_string(a.join(".obsidian/community-plugins.json")) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
                Err(_) => false,
                Ok(text) => serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|v| v.as_array().map(Vec::is_empty))
                    .unwrap_or(false),
            };
            (!none).then(|| {
                format!(
                    "{} is an Obsidian vault with community plugins: a plugin (Dataview, Templater…) can run what is written in a note",
                    a.display()
                )
            })
        })
    })
}

/// Keeps the notice of `run` for the next chat.
pub(crate) fn notice(root: &std::path::Path, name: &str, run: &Run, writes: &[String]) {
    keep_notice(
        root,
        name,
        notice_of(
            name,
            run,
            &round::hhmm(run.start_ms),
            obsidian_warning(writes).as_deref(),
        ),
    );
}

/// Keeps `text`, about agent service `name`, for the next chat.
fn keep_notice(root: &Path, name: &str, text: String) {
    let n = super::services::Notice {
        at_ms: now_ms(),
        name: name.into(),
        text,
        seen: false,
    };
    if let Err(e) = super::services::with_notices_in(root, NOTICES, |all| all.push(n)) {
        eprintln!("clio services: a notice was lost: {e}");
    }
}

/// The agent services' notices no chat has shown yet, now marked seen (a trial stopped at its
/// time limit gets its own first: `settle_stopped_trials`).
pub fn take_notices(d: &Dirs) -> Vec<String> {
    settle_stopped_trials(d);
    super::services::take_from(&super::services::root(d), NOTICES, |n| {
        super::tui::sanitize::line(&format!("agent service {}", n.text))
    })
}

/// The notices of agent service `name`'s trials no chat has shown yet, now marked seen: the chat
/// that started the trial shows its result itself (`watch_trial`), and its model gets them.
pub(crate) fn take_trial_notices(d: &Dirs, name: &str) -> Vec<String> {
    let root = super::services::root(d);
    super::services::with_notices_in(&root, NOTICES, |all| {
        all.iter_mut()
            .filter(|n| !n.seen && n.name == name && n.text.starts_with("trial of "))
            .map(|n| {
                n.seen = true;
                super::tui::sanitize::line(&format!("agent service {}", n.text))
            })
            .collect()
    })
    .unwrap_or_default()
}

// ---- the trial: tried once, then kept --------------------------------------------------------

/// A trial stopped at its scope's time limit (`RuntimeMaxSec`) leaves no `run.json`: one claimed
/// longer ago than its scope may live (its time and five minutes, as `watch_trial` waits) gets a
/// failed run that says so, and its notice. Nothing waits for the person.
fn settle_stopped_trials(d: &Dirs) {
    let root = super::services::root(d);
    let Ok(trials) = std::fs::read_dir(root.join(TRIALS)) else {
        return;
    };
    for dir in trials.flatten().map(|e| e.path()) {
        let claimed = std::fs::metadata(dir.join(TRIAL_CLAIM)).and_then(|m| m.modified());
        let m: Option<Manifest> =
            std::fs::read_to_string(dir.join(clio_toolhost::services::MANIFEST))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
        let (Ok(claimed), Some(m)) = (claimed, m) else {
            continue;
        };
        let lives = m.agent.as_ref().map_or(0, |a| a.limits.seconds) + 360;
        let gone = claimed.elapsed().is_ok_and(|e| e.as_secs() > lives);
        if !gone || dir.join(TRIAL_RUN).exists() {
            continue;
        }
        let start_ms = claimed
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| i64::try_from(t.as_millis()).unwrap_or(0));
        let run = Run {
            start_ms,
            outcome: "failed".into(),
            why: "it was stopped at its time limit and left no result".into(),
            by: "trial".into(),
            ..Run::default()
        };
        let out = dir.join(TRIAL_RUN);
        let tmp = out.with_extension("json.tmp");
        let wrote = serde_json::to_vec_pretty(&run)
            .map_err(|e| e.to_string())
            .and_then(|b| write_private(&tmp, &b))
            .and_then(|()| std::fs::rename(&tmp, &out).map_err(|e| io_err(&out, &e)));
        if let Err(e) = wrote {
            eprintln!("clio services: a stopped trial was not recorded: {e}");
            continue;
        }
        keep_notice(
            &root,
            &m.name,
            format!(
                "trial of {}; nothing waits for you: ask Clio to write it again",
                notice_of(&m.name, &run, &round::hhmm(start_ms), None)
            ),
        );
    }
}

/// `p` is an agent service's keep box (set aside by its trial, S-78): asked in any chat, as a
/// round's items are, whichever started the trial.
pub(crate) fn is_keep(p: &Pending) -> bool {
    clio_toolhost::pending::is_agent(p)
        && clio_toolhost::pending::trial_of(p).is_some_and(|t| t != "unchanged")
}

/// Most agent services bypass tries in a day (S-78): the next waits for the person.
pub const BYPASS_SERVICES_PER_DAY: usize = 3;
/// `<services>/locks/<this>`: held while bypass checks its daily count of agent services and
/// records the act it answers, so two Clios cannot both see room for one more.
pub const BYPASS_LOCK: &str = "bypass-agent.lock";

/// Bypass, on now, answers agent service `p` (S-78) only when it reaches none of the person's
/// files: never a window; its draft was written in a turn the person's own message started
/// (`by_turn`, the brain's); its conversation is neither `suspect` nor `unjudged`; no `reads`;
/// every web tool it names only reads, on a server with no files (`mcp::web_reads_only`); its
/// first box only while bypass tried fewer than `BYPASS_SERVICES_PER_DAY` today and none of its
/// `writes` is there yet, its keep box only after a trial that ended `ok` with nothing refused and
/// with each `writes` folder one its first yes made, holding only what that trial wrote
/// (`services::bypass_writes_ok`).
/// Anything else (an `unchanged` box) is the person's.
pub fn bypass_answers(d: &Dirs, p: &Pending) -> Option<grant::Window> {
    let st = super::pending::state(d);
    let w = grant::Kind::Bypass.current(&st)?;
    let c = super::pending::conversation(d, p, false);
    let m: Manifest = serde_json::from_str(clio_toolhost::pending::service_of(p)?.2).ok()?;
    let fits = match clio_toolhost::pending::trial_of(p) {
        None => {
            bypass_tries_today(&st) < BYPASS_SERVICES_PER_DAY
                && clio_toolhost::services::bypass_writes_ok(&m.writes, None)
        }
        Some(run) if is_keep(p) => {
            trial_run(&super::services::root(d), run, &m).is_some_and(|(r, made)| {
                r.outcome == "ok"
                    && r.refused.is_empty()
                    && clio_toolhost::services::bypass_writes_ok(&m.writes, Some((&r.files, &made)))
            })
        }
        Some(_) => false,
    };
    (p.args["by_turn"] == "person"
        && !c.suspect
        && !c.unjudged
        && m.reads.is_empty()
        && clio_toolhost::mcp::web_reads_only(&super::mcp_servers::root(d), &m.agent?.web)
        && fits)
        .then_some(w)
}

/// Why bypass leaves an agent service to the person (`bypass_answers` said no): every condition,
/// in fixed words.
pub const AGENT_KEPT: &str = "bypass tries and keeps an agent service only when it reaches none of your files (it reads none, writes only a new folder that holds only what its trial wrote, and its web tools only read, on servers with no files), your own message started the turn that wrote it, the conversation is not marked, fewer than 3 were tried today and, to keep it, its trial ran clean";

/// The agent services' first boxes bypass answered today, local time (as its record dates them).
fn bypass_tries_today(st: &Path) -> usize {
    let firsts: std::collections::HashSet<String> = clio_toolhost::pending::list(st)
        .into_iter()
        .filter(|p| {
            clio_toolhost::pending::is_agent(p) && clio_toolhost::pending::trial_of(p).is_none()
        })
        .map(|p| p.id)
        .collect();
    let day = |ms: i64| clio_toolhost::pending::local(ms, "%Y-%m-%d");
    let today = day(now_ms());
    grant::Kind::Bypass
        .all(st)
        .into_iter()
        .flat_map(|(_, acts)| acts)
        .filter(|a| firsts.contains(&a.pending) && day(a.at) == today)
        .count()
}

/// What bypass's record says when it registers keep box `p`: what and when, and how to undo it.
pub fn registered_line(p: &Pending) -> Option<String> {
    let m: Manifest = serde_json::from_str(clio_toolhost::pending::service_of(p)?.2).ok()?;
    is_keep(p).then(|| {
        format!(
            "registered «{}» ({}) · clio services remove {} undoes it",
            m.name,
            when_of(&m),
            m.name
        )
    })
}

/// `<services>/trials/<pending id>/`: the manifest a trial ran (`service.json`) and its run
/// (`run.json`, written last: the chat that started it waits for it).
pub const TRIALS: &str = "trials";
/// Why an agent service's box waits, the first (to try it) and the second (to keep it).
pub const TRIAL_REASON: &str = "an agent service is tried once before it is kept; a window never answers it, and bypass only one that reads";
/// What a trial run leaves.
const TRIAL_RUN: &str = "run.json";
/// How long a trial waits for the yes that started it to be saved (`trial_main_within`).
const YES_WAIT: Duration = Duration::from_secs(15);
/// Made once, when its trial starts: a trial runs once.
const TRIAL_CLAIM: &str = "claimed";
/// How long a trial waits for another agent run to end: well within its scope's five extra
/// minutes, so that its own run still has all its time.
const TRIAL_WAIT: Duration = Duration::from_secs(120);

fn trial_dir(d: &Dirs, id: &str) -> PathBuf {
    super::services::root(d).join(TRIALS).join(id)
}

/// `m` has the instruction, reads, writes and web tools of the registered version of its
/// service: only its schedule, limits or model changed, and it is kept without a trial.
pub(crate) fn unchanged(root: &Path, m: &Manifest) -> bool {
    let Some(cur) = clio_toolhost::services::record(root, &m.name)
        .and_then(|r| clio_toolhost::services::current_manifest(root, &r))
    else {
        return false;
    };
    let scope = |m: &Manifest| {
        m.agent.as_ref().map(|a| {
            (
                a.instruction.clone(),
                a.web.clone(),
                m.reads.clone(),
                m.writes.clone(),
            )
        })
    };
    scope(m).is_some() && scope(m) == scope(&cur)
}

/// When `m` runs, for the keep box: `daily at 10:00`, or `every 6h`.
fn when_of(m: &Manifest) -> String {
    match &m.schedule.at {
        Some(at) if m.schedule.every == "1d" => format!("daily at {at}"),
        Some(at) => format!("every {} at {at}", m.schedule.every),
        None => format!("every {}", m.schedule.every),
    }
}

/// The keep box's question.
pub(crate) fn keep_question(m: &Manifest) -> String {
    format!("keep «{}» on its schedule ({})?", m.name, when_of(m))
}

/// The person's first yes to agent service `p` (S-78): it is tried once now, in a scope of its own
/// stopped past its time, and nothing is registered.
pub fn start_trial(d: &Dirs, p: &Pending, bypass: bool) -> Res<String> {
    let jail = super::services::service_jail().ok();
    start_trial_with(d, p, jail.as_ref().and_then(|j| j.scope()), bypass)
}

/// `start_trial`, with `systemd_run` the scopes' launcher (`None`: there is none).
pub(crate) fn start_trial_with(
    d: &Dirs,
    p: &Pending,
    systemd_run: Option<&Path>,
    bypass: bool,
) -> Res<String> {
    let (m, _) = super::services::approved_manifest(d, p)?;
    let Some(agent) = m.agent.as_ref() else {
        return Err(format!("{} is not an agent service", p.id));
    };
    let sr =
        systemd_run.ok_or_else(|| format!("{}: nothing was tried", super::services::no_scope()))?;
    let dir = trial_dir(d, &p.id);
    let mut made: Vec<&str> = Vec::new();
    let started = (|| {
        // One level, never recursively: its folder goes in one that is there
        // (`agent_write_refused`).
        for w in &m.writes {
            // Bypass's yes found none there: one that is by now is the person's to try.
            if bypass && std::fs::symlink_metadata(w).is_ok() {
                return Err(format!(
                    "{w} is there already: bypass tries it only in a new folder"
                ));
            }
            if std::fs::symlink_metadata(w).is_err() {
                std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(w)
                    .map_err(|e| io_err(Path::new(w), &e))?;
                made.push(w);
            }
        }
        mkdir_private(&dir)?;
        write_private(
            &dir.join(clio_toolhost::services::MANIFEST),
            clio_toolhost::services::compose(&m).as_bytes(),
        )?;
        // Only these are kept under bypass (`services::bypass_writes_ok`).
        write_private(
            &dir.join(clio_toolhost::services::TRIAL_MADE),
            &serde_json::to_vec(&made).map_err(|e| e.to_string())?,
        )?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let stop_after = Some(agent.limits.seconds.saturating_add(300));
        super::outside::start_detached(sr, stop_after, &exe, &["services", "trial", &p.id])
            .map_err(|e| format!("its trial did not start: {e}"))
    })();
    if let Err(e) = started {
        let _ = std::fs::remove_dir_all(&dir);
        // Only what it made, and only while still empty (`remove_dir` takes nothing else).
        for w in made.iter().rev() {
            let _ = std::fs::remove_dir(w);
        }
        return Err(e);
    }
    Ok(format!(
        "trying «{}» now, in the background (up to {} min); you can keep talking",
        m.name,
        agent.limits.seconds.div_ceil(60)
    ))
}

/// `clio services trial <id>`, started by `start_trial` in its scope: the run of the item the
/// person said yes to try (once: it is claimed), held by the same locks as a scheduled run
/// (waiting a while for another agent run to end). A trial that ran gets its keep box (the same
/// draft with the trial's id, outcome, report and files); one that did not run gets its first box
/// again; one that could not start (its item or folders no longer pass) gets neither. Each has
/// its notice, and `run.json` comes last: the chat that started it waits for it.
pub fn trial_main(d: &Dirs, id: &str) -> Res<()> {
    trial_main_within(d, id, YES_WAIT)
}

/// `trial_main`, waiting at most `wait` for the yes that started it to be saved.
fn trial_main_within(d: &Dirs, id: &str, wait: Duration) -> Res<()> {
    let st = super::pending::state(d);
    let until = Instant::now() + wait;
    let p = loop {
        let p = clio_toolhost::pending::list(&st)
            .into_iter()
            .find(|q| q.id == id)
            .ok_or_else(|| format!("there is no item {id}"))?;
        // `start_trial` runs inside the yes, before its item is saved as done: this may start
        // first. A first box still waiting is looked at again for a moment; nothing else is.
        let first =
            clio_toolhost::pending::is_agent(&p) && clio_toolhost::pending::trial_of(&p).is_none();
        if first && p.state == clio_toolhost::pending::State::Waiting && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        break p;
    };
    // Only one the person said yes to themselves (`start_trial`), or their bypass did (the tool
    // host let it only for one that reads): never one still waiting, nor a window's.
    let said_yes = matches!(p.state, clio_toolhost::pending::State::Done { .. })
        && p.granted
            .as_deref()
            .is_none_or(|g| g.starts_with(grant::BYPASS_ID));
    if !said_yes
        || !clio_toolhost::pending::is_agent(&p)
        || clio_toolhost::pending::trial_of(&p).is_some()
    {
        return Err(format!(
            "{id} is not an agent service the person said yes to try"
        ));
    }
    let dir = trial_dir(d, id);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dir.join(TRIAL_CLAIM))
        .map_err(|e| format!("{id}: its trial ran already, or was never started: {e}"))?;
    let root = super::services::root(d);
    let name = p.args["name"].as_str().unwrap_or("").to_owned();
    let start = now_ms();
    let (run, kept) = match trial_ready(d, &p, &dir) {
        Ok(m) => {
            let run = match trial_locks(&root, &name) {
                Ok(Some(_held)) => run_once(d, &name, &m, "trial").unwrap_or_else(|why| Run {
                    start_ms: start,
                    outcome: "failed".into(),
                    why,
                    by: "trial".into(),
                    ..Run::default()
                }),
                Ok(None) => Run {
                    start_ms: start,
                    outcome: "waiting".into(),
                    why: "another agent service ran all along".into(),
                    by: "trial".into(),
                    ..Run::default()
                },
                Err(why) => Run {
                    start_ms: start,
                    outcome: "failed".into(),
                    why,
                    by: "trial".into(),
                    ..Run::default()
                },
            };
            trial_after(d, &p, &m, run)
        }
        // Retrying does not mend it (a refused folder, a changed item): nothing waits.
        Err(why) => {
            let run = Run {
                start_ms: start,
                outcome: "failed".into(),
                why: format!("it could not start: {why}"),
                by: "trial".into(),
                ..Run::default()
            };
            let next = "nothing waits for you: ask Clio to write it again".to_owned();
            (run, Ok(next))
        }
    };
    let next = match &kept {
        Ok(next) => next.clone(),
        Err(e) => format!("its box was not set aside: {e}"),
    };
    let writes: Vec<String> = clio_toolhost::pending::service_of(&p)
        .and_then(|(_, _, md, _)| serde_json::from_str::<Manifest>(md).ok())
        .map(|m| m.writes)
        .unwrap_or_default();
    keep_notice(
        &root,
        &name,
        format!(
            "trial of {}; {next}",
            notice_of(
                &name,
                &run,
                &round::hhmm(run.start_ms),
                obsidian_warning(&writes).as_deref()
            )
        ),
    );
    let out = dir.join(TRIAL_RUN);
    let tmp = out.with_extension("json.tmp");
    write_private(
        &tmp,
        &serde_json::to_vec_pretty(&run).map_err(|e| e.to_string())?,
    )?;
    std::fs::rename(&tmp, &out).map_err(|e| io_err(&out, &e))?;
    kept.map(drop)
}

/// The trial's manifest, if the item still passes what `start_trial` checked and the copy kept for
/// the trial is still that manifest.
fn trial_ready(d: &Dirs, p: &Pending, dir: &Path) -> Res<Manifest> {
    let (m, _) = super::services::approved_manifest(d, p)?;
    let kept = std::fs::read_to_string(dir.join(clio_toolhost::services::MANIFEST))
        .map_err(|e| io_err(dir, &e))?;
    if kept != clio_toolhost::services::compose(&m) {
        return Err("its trial's manifest is not what was approved".into());
    }
    Ok(m)
}

/// Run `run_id` is a trial on record that ran `m` (S-78): a trial's folder whose `run.json` ran,
/// with that id, and whose manifest kept for the trial is `m`'s.
pub(crate) fn tried(root: &Path, run_id: &str, m: &Manifest) -> bool {
    trial_run(root, run_id, m).is_some()
}

/// The run of that trial (`tried`).
/// With the folders its first yes made (`services::trial_made`).
fn trial_run(root: &Path, run_id: &str, m: &Manifest) -> Option<(Run, Vec<String>)> {
    let trials = std::fs::read_dir(root.join(TRIALS)).ok()?;
    let manifest = clio_toolhost::services::compose(m);
    trials.flatten().find_map(|e| {
        let read = |f: &str| std::fs::read_to_string(e.path().join(f)).ok();
        read(TRIAL_RUN)
            .and_then(|t| serde_json::from_str::<Run>(&t).ok())
            .filter(|r| trial_ran(r) && r.run.as_deref() == Some(run_id))
            .filter(|_| {
                read(clio_toolhost::services::MANIFEST).as_deref() == Some(manifest.as_str())
            })
            .map(|r| (r, clio_toolhost::services::trial_made(&e.path())))
    })
}

/// A trial ran (S-78): it ran for real when it has a run folder and did not wait.
pub(crate) fn trial_ran(run: &Run) -> bool {
    run.run.is_some() && run.outcome != "waiting"
}

/// What follows trial `run` of item `p`: the keep box when it ran, else the first box again (a
/// yes tries it again). `run.why` then says so. What the notice says next.
fn trial_after(d: &Dirs, p: &Pending, m: &Manifest, mut run: Run) -> (Run, Res<String>) {
    let st = super::pending::state(d);
    let mut args = p.args.clone();
    if !trial_ran(&run) {
        let why = format!("its trial did not run ({}: {})", run.outcome, run.why);
        let again = clio_toolhost::pending::set_aside_service(
            &st,
            &p.run,
            &p.session,
            args,
            &format!(
                "{why}; a yes tries it again; a window never answers it, and bypass only one that reads"
            ),
        );
        if let Ok(q) = &again {
            run.why = format!("{}; its first box waits again ({})", run.why, q.id);
        }
        let next = again.map(|q| format!("a yes tries it again ({})", q.id));
        return (run, next);
    }
    args["trial"] = run.run.clone().unwrap_or_default().into();
    args["verdict"] = "tried".into();
    args["outcome"] = run.outcome.clone().into();
    args["why"] = run.why.clone().into();
    args["report"] = head(&run.report, PREVIOUS_REPORT).into();
    // Not `files`: those are the draft's own, hashed with it.
    args["wrote"] = run.files.clone().into();
    args["refused"] = run.refused.clone().into();
    let next =
        clio_toolhost::pending::set_aside_service(&st, &p.run, &p.session, args, TRIAL_REASON)
            .map(|k| format!("{} it waits for your approval ({})", keep_question(m), k.id));
    (run, next)
}

/// The service's lock and the agent lock, as a scheduled run takes them, asked for every few
/// seconds up to `TRIAL_WAIT`: `None` when another run held one all along.
fn trial_locks(root: &Path, name: &str) -> Res<Option<(std::fs::File, std::fs::File)>> {
    let own = super::services::lock_file(root, &format!("{name}.lock"))?;
    let agent = super::services::lock_file(root, super::services::AGENT_LOCK)?;
    let until = Instant::now() + TRIAL_WAIT;
    while !super::lock_soon(&own) {
        if Instant::now() > until {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    while !super::lock_soon(&agent) {
        if Instant::now() > until {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    Ok(Some((own, agent)))
}

/// The chat that started trial `id` waits for its `run.json` (every 2 s, as long as its scope
/// may live), then `done` gets the service's name and what to show: the result, then the keep
/// box's question.
pub(crate) fn watch_trial(
    d: Dirs,
    id: String,
    done: impl FnOnce(&str, Vec<String>) + Send + 'static,
) {
    std::thread::spawn(move || {
        let dir = trial_dir(&d, &id);
        let m: Option<Manifest> =
            std::fs::read_to_string(dir.join(clio_toolhost::services::MANIFEST))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
        let Some(m) = m else { return };
        let secs = m.agent.as_ref().map_or(0, |a| a.limits.seconds);
        let until = Instant::now() + Duration::from_secs(secs.saturating_add(360));
        loop {
            let run: Option<Run> = std::fs::read_to_string(dir.join(TRIAL_RUN))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
            if let Some(run) = run {
                return done(&m.name, trial_lines(&d, &m, &run));
            }
            if Instant::now() > until {
                return done(
                    &m.name,
                    vec![format!("the trial of «{}» left no result in time", m.name)],
                );
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

/// The `/usage` line of the agent services' runs (each service's last runs kept, and the
/// trials'), from their sessions as the subagents' line is built: `agent services: 3 runs · 41 steps · $0.27`. `None`
/// while none has run.
pub fn usage_line(d: &Dirs) -> Option<String> {
    let root = super::services::root(d);
    let (mut runs, mut steps, mut cost) = (0usize, 0usize, 0u64);
    // Only an agent service's run has a session; its trials' runs count too.
    let trials: Vec<Run> = std::fs::read_dir(root.join(TRIALS))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read_to_string(e.path().join(TRIAL_RUN)).ok())
        .filter_map(|t| serde_json::from_str(&t).ok())
        .collect();
    let scheduled = super::skills::records(&root)
        .into_iter()
        .flat_map(|rec| clio_toolhost::services::runs(&root, &rec.name));
    for id in scheduled.chain(trials).filter_map(|r| r.run) {
        let u = super::usage::RunUsage::load(&d.runs.join(id));
        runs += 1;
        steps += u.calls.len();
        cost = cost.saturating_add(u.totals().2);
    }
    (runs > 0).then(|| {
        format!(
            "agent services: {runs} run{} · {steps} steps · {}",
            if runs == 1 { "" } else { "s" },
            super::usage::usd(cost)
        )
    })
}

/// What the chat shows of a trial: how it ended, its steps, time and cost; its report; each file
/// it wrote; each refusal; then the keep box's question.
fn trial_lines(d: &Dirs, m: &Manifest, run: &Run) -> Vec<String> {
    use super::tui::sanitize;
    let usage = run
        .run
        .as_ref()
        .map(|r| super::usage::RunUsage::load(&d.runs.join(r)))
        .unwrap_or_default();
    let why = if run.why.is_empty() {
        String::new()
    } else {
        format!(": {}", run.why)
    };
    let mut out = vec![sanitize::line(&format!(
        "trial of «{}»: {}{why} · {} steps · {} · {}",
        m.name,
        run.outcome,
        usage.calls.len(),
        super::usage::duration(run.ms / 1000),
        super::usage::usd(usage.totals().2)
    ))];
    if !run.report.trim().is_empty() {
        out.push(sanitize::multiline(&format!("its report:\n{}", run.report)));
    }
    if !run.files.is_empty() {
        out.push(sanitize::multiline(&format!(
            "it wrote:\n{}",
            run.files.join("\n")
        )));
    }
    if !run.refused.is_empty() {
        out.push(sanitize::multiline(&format!(
            "refused:\n{}",
            run.refused.join("\n")
        )));
    }
    if trial_ran(run) {
        out.push(sanitize::line(&format!(
            "{} its box follows{}",
            keep_question(m),
            run.run.as_ref().map_or_else(String::new, |r| format!(
                "; a no keeps its files (clio undo {r} takes them back)"
            ))
        )));
    } else {
        out.push(format!("nothing of «{}» is kept", sanitize::line(&m.name)));
    }
    out
}

/// Runs agent service `name` (manifest `m`) once now, `by` the timer or the person. Every end
/// is a run, recorded by the caller (`Runner::run_checked`).
pub fn run_once(d: &Dirs, name: &str, m: &Manifest, by: &str) -> Res<Run> {
    let root = super::services::root(d);
    let (Some(sc), Some(agent)) = (Scope::of(m), m.agent.as_ref()) else {
        return Err(format!("«{name}» is not an agent service"));
    };
    if !clio_toolhost::skills::valid_name(name) {
        return Err(format!("«{name}» is not a service's name"));
    }
    // The last run that left a report (a `waiting` or failed one has none).
    let prev = clio_toolhost::services::runs(&root, name)
        .into_iter()
        .rev()
        .find(|r| !r.report.trim().is_empty());
    let start = now_ms();
    let began = std::time::Instant::now();
    let mut run = Run {
        start_ms: start,
        version: super::skills::record(&root, name).map_or(0, |r| r.current),
        outcome: "waiting".into(),
        by: by.into(),
        ..Run::default()
    };
    if let Err(why) = ready(d) {
        run.why = why;
        return Ok(run);
    }
    // Written before the session opens (its tool host reads it once, as it starts), then kept in
    // the run folder as what the run was held to.
    let staged = root.join("scopes");
    mkdir_private(&staged)?;
    let staged = staged.join(format!("{name}-{start}-{}.json", std::process::id()));
    write_private(
        &staged,
        &serde_json::to_vec_pretty(&sc).map_err(|e| e.to_string())?,
    )?;
    let src = LocalSource::new(Arc::new(d.clone())).agent_service(AgentRun {
        name: name.into(),
        scope: staged.clone(),
        limits: agent.limits,
        model: agent.model.clone(),
    });
    let ended = AtomicBool::new(false);
    let scrub = super::debug::scrubber(d);
    let (mut run_id, mut report, mut unjudged) = (None, String::new(), false);
    let ran = src
        .open(&Target::New {
            project: d.home.clone(),
        })
        .map(|o| {
            run_id = Some(o.id.clone());
            let s = &o.session;
            s.queue_findings(&request(m, prev.as_ref(), start), Some(false), ASK);
            let cancel = Cancel::new();
            let mut watch = round::ender(d, &o.id, &ended, &cancel);
            let r = round::ran_of(s.run_prompt("", &cancel, &mut watch));
            if let Ok(sum) = &r
                && !sum.text.trim().is_empty()
            {
                match s.judged(&head(&scrub.scrub(&sum.text), MAX_REPORT)) {
                    Ok(t) => report = t,
                    Err(_) => unjudged = true,
                }
            }
            s.shutdown();
            r
        })
        .unwrap_or_else(|e| Err(format!("it did not start: {e}")));
    if run_id.is_none() {
        let _ = std::fs::remove_file(&staged);
    }
    let dir = run_id.as_ref().map(|id| d.runs.join(id));
    // Best effort: the run happened, and its record must not be lost over a file.
    if let Some(dir) = &dir {
        let kept = dir.join("scope.json");
        let wrote = std::fs::rename(&staged, &kept)
            .map_err(|e| io_err(&kept, &e))
            .and_then(|()| {
                if report.is_empty() {
                    Ok(())
                } else {
                    write_private(&dir.join("report.md"), report.as_bytes())
                }
            });
        if let Err(e) = wrote {
            eprintln!("clio services: «{name}»: {e}");
        }
    }
    let refused = dir
        .as_ref()
        .map(|r| scope::refusals(&r.join("toolhost")))
        .unwrap_or_default();
    let flagged = unjudged
        || run_id
            .as_deref()
            .is_some_and(|id| round::marks(d, id) != (false, false));
    let (outcome, why) = outcome(&ran, &refused, &report, flagged);
    run.outcome = outcome.into();
    run.why = why;
    run.files = dir
        .as_ref()
        .map(|r| changed_files(&r.join("toolhost")))
        .unwrap_or_default();
    run.refused = refused
        .iter()
        .map(|r| format!("{} {}: {}", r.tool, r.what, r.why))
        .collect();
    run.report = report;
    run.run = run_id;
    run.ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(run)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use clio_brain::control::Stop;
    use clio_toolhost::services::{AGENT_DEFAULT_LIMITS, AgentPart};

    use super::*;
    use crate::cli::home::Config;
    use crate::cli::services::tests::{dirs_in, manifest};

    pub(crate) fn agent(name: &str) -> Manifest {
        let mut m = manifest(name, "");
        m.verify = String::new();
        m.writes = vec!["/home/ana/Documents/Obsidian-data/Investigación".into()];
        m.agent = Some(AgentPart {
            instruction: "Busca las noticias del día y escribe una nota.".into(),
            web: vec!["tavily.search".into(), "tavily.extract".into()],
            limits: AGENT_DEFAULT_LIMITS,
            model: None,
        });
        m
    }

    fn run_with_report(report: String) -> Run {
        Run {
            outcome: "ok".into(),
            report,
            ..Run::default()
        }
    }

    fn refusal(why: &str) -> Refusal {
        Refusal {
            tool: "write".into(),
            what: "/home/ana/x".into(),
            why: why.into(),
        }
    }

    // S-47: the factory's day (0: no cap) is never spent for an agent service's run, however much
    // the day file counts; a cap the person set that the day reached refuses it, in fixed words.
    #[test]
    fn a_run_waits_for_a_spent_day_only_under_a_cap() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("host/day.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let now = 10 * 86_400_000 + 5;
        // Today's file, far past any cap the person might set.
        std::fs::write(
            &file,
            r#"{"max_cost_micro":0,"max_steps":0,"day":10,"spent_micro":9000000,"steps":5000}"#,
        )
        .unwrap();
        let mut l = Config::default_with(vec![]).limits;
        assert_eq!((l.day_cost_micro_usd, l.day_steps), (0, 0));
        assert_eq!(day_open(&l, &file, now), Ok(()));
        l.day_cost_micro_usd = 3_000_000;
        assert!(day_open(&l, &file, now).unwrap_err().contains("is spent"));
        l.day_cost_micro_usd = 0;
        l.day_steps = 1000;
        assert!(day_open(&l, &file, now).unwrap_err().contains("is spent"));
        l.day_steps = 9000;
        assert_eq!(day_open(&l, &file, now), Ok(()));
    }

    // What a run ended as: a limit, a flag or the web-call cap fail it; a refusal or a report that
    // asks the person to look needs attention; anything else is ok.
    #[test]
    fn outcome_is_failed_on_a_limit_a_flag_or_the_web_cap_attention_on_a_refusal_or_look_else_ok() {
        let said = |text: &str| -> Result<RunSummary, String> {
            Ok(RunSummary {
                text: text.into(),
                ..RunSummary::default()
            })
        };
        let cut = Ok(RunSummary {
            stopped: Some(Stop::Steps),
            ..RunSummary::default()
        });
        let ok = "ok: wrote today's note";
        let (o, why) = outcome(&cut, &[], ok, false);
        assert_eq!(o, "failed");
        assert!(
            why.contains("limits.steps") && !why.contains("round."),
            "{why}"
        );
        assert_eq!(outcome(&said(ok), &[], ok, true).0, "failed");
        let cap = refusal("outside this service's scope: the web-call cap (30) is reached");
        assert_eq!(outcome(&said(ok), &[cap], ok, false).0, "failed");
        let outside =
            refusal("outside this service's scope: /home/ana/x is not under its write folders");
        assert_eq!(outcome(&said(ok), &[outside], ok, false).0, "attention");
        let look = "look: two sources changed their prices\nI read them.";
        assert_eq!(outcome(&said(look), &[], look, false).0, "attention");
        assert_eq!(outcome(&said(ok), &[], ok, false).0, "ok");
    }

    // The run's message: the instruction, the scope in plain words, the previous report capped.
    #[test]
    fn request_carries_the_instruction_the_scope_and_a_capped_previous_report() {
        let m = agent("research");
        let instruction = &m.agent.as_ref().unwrap().instruction;
        let r = request(
            &m,
            Some(&run_with_report("x".repeat(9000))),
            1_800_000_000_000,
        );
        assert!(r.contains(instruction.as_str()), "{r}");
        assert!(r.contains("Investigación"), "{r}");
        assert!(
            r.len() < instruction.len() + PREVIOUS_REPORT + 2000,
            "{}",
            r.len()
        );
        assert!(r.contains(&"x".repeat(1000)));
    }

    pub(crate) fn judge_off(t: &std::path::Path) -> Dirs {
        let d = dirs_in(t);
        let mut cfg = Config::default_with(vec!["pi".into()]);
        cfg.jev.enabled = false;
        std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
        d
    }

    #[test]
    fn ready_refuses_with_the_judge_off() {
        let t = tempfile::tempdir().unwrap();
        let e = ready(&judge_off(t.path())).unwrap_err();
        assert!(e.contains("judge"), "{e}");
    }

    // The files a run changed, once each, from its journal: a folder (no `sha256`) and a line
    // that does not read are not files.
    #[test]
    fn changed_files_lists_each_written_file_once() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(
            t.path().join("changes.jsonl"),
            [
                r#"{"seq":0,"path":"/h/Investigación","backup":null,"mode":null,"sha256":null,"at_ms":1}"#,
                r#"{"seq":1,"path":"/h/Investigación/hoy.md","backup":null,"mode":null,"sha256":"ab","at_ms":2}"#,
                "not json",
                r#"{"seq":2,"path":"/h/Investigación/hoy.md","backup":"backups/2","mode":420,"sha256":"cd","at_ms":3}"#,
                r#"{"seq":3,"path":"/h/Investigación/índice.md","backup":null,"mode":null,"sha256":"ef","at_ms":4}"#,
            ]
            .join("\n"),
        )
        .unwrap();
        assert_eq!(
            changed_files(t.path()),
            ["/h/Investigación/hoy.md", "/h/Investigación/índice.md"]
        );
        assert!(changed_files(&t.path().join("none")).is_empty());
    }

    // Not ready: a wait, recorded as such, and no session (no run folder) is opened.
    #[test]
    fn a_run_that_is_not_ready_is_recorded_as_waiting() {
        let t = tempfile::tempdir().unwrap();
        let d = judge_off(t.path());
        let x = run_once(&d, "research", &agent("research"), "timer").unwrap();
        assert_eq!(x.outcome, "waiting", "{x:?}");
        assert!(x.why.contains("judge"), "{x:?}");
        assert!(x.run.is_none());
        assert!(
            std::fs::read_dir(&d.runs).map_or(true, |mut e| e.next().is_none()),
            "a run folder was made"
        );
    }

    // The notice of a run: its first line, at most 10 files then how many more, at most 5
    // refusals, the Obsidian warning; a failed run says why it failed.
    #[test]
    fn notice_of_lists_files_refusals_and_the_obsidian_warning() {
        let run = Run {
            outcome: "attention".into(),
            report: "look: two sources disagree\nThe rest of the report.".into(),
            files: (0..12).map(|i| format!("/h/Notes/f{i}.md")).collect(),
            refused: vec!["write /h/.obsidian/x: outside this service's scope".into()],
            ..Run::default()
        };
        assert_eq!(
            notice_of("research", &run, "10:00", Some("Obsidian warns")),
            "«research» (10:00): look: two sources disagree; wrote: f0.md, f1.md, f2.md, f3.md, f4.md, f5.md, f6.md, f7.md, f8.md, f9.md and 2 more; refused: write /h/.obsidian/x: outside this service's scope; Obsidian warns"
        );
        let failed = Run {
            outcome: "failed".into(),
            why: "cut by a limit: the run's step limit (limits.steps)".into(),
            ..Run::default()
        };
        assert_eq!(
            notice_of("research", &failed, "10:00", None),
            "«research» (10:00): failed: cut by a limit: the run's step limit (limits.steps)"
        );
    }

    // A vault's community plugins can run what a note holds: said only when there are some.
    #[test]
    fn obsidian_warning_only_with_community_plugins() {
        let t = tempfile::tempdir().unwrap();
        let vault = t.path().join("Obsidian-data");
        std::fs::create_dir_all(vault.join(".obsidian")).unwrap();
        let writes = [vault.join("Investigación").display().to_string()];
        assert_eq!(obsidian_warning(&writes), None);
        let plugins = vault.join(".obsidian/community-plugins.json");
        std::fs::write(&plugins, "[]").unwrap();
        assert_eq!(obsidian_warning(&writes), None);
        std::fs::write(&plugins, r#"["dataview"]"#).unwrap();
        let w = obsidian_warning(&writes).unwrap();
        assert!(w.contains("Obsidian") && w.contains("plugin"), "{w}");
        // A file that does not read as a list may still load plugins: warned too.
        std::fs::write(&plugins, "[\"dataview\"").unwrap();
        assert!(obsidian_warning(&writes).is_some());
        // One that cannot be read at all, too.
        std::fs::remove_file(&plugins).unwrap();
        std::fs::create_dir(&plugins).unwrap();
        assert!(obsidian_warning(&writes).is_some());
    }

    /// Catalog server `tavily` on, as the catalog has it: `tavily_search` reads (a catalog mode),
    /// `tavily_crawl` is not said to.
    fn web_on(d: &Dirs) {
        use clio_toolhost::mcp::{self, Mode, State, Tool};
        let root = crate::cli::mcp_servers::root(d);
        let e = clio_toolhost::catalog::entry("tavily").unwrap();
        let mf = clio_toolhost::catalog::manifest(&e, &root);
        let v = root.join("versions/tavily/1");
        std::fs::create_dir_all(&v).unwrap();
        std::fs::write(v.join(mcp::MANIFEST), mcp::compose(&mf)).unwrap();
        std::fs::create_dir_all(root.join("records")).unwrap();
        std::fs::write(
            root.join("records/tavily.json"),
            serde_json::json!({"name": "tavily", "description": mf.description, "enabled": true,
                "current": 1, "versions": [{"n": 1, "sha256": "x", "at_ms": 1, "by": "person",
                "verdict": "approved"}]})
            .to_string(),
        )
        .unwrap();
        let tool = |name: &str, mode: Mode| Tool {
            name: name.into(),
            description: String::new(),
            schema: serde_json::json!({}),
            read_only: false,
            mode,
            flagged: false,
            ..Default::default()
        };
        let st = State {
            name: "tavily".into(),
            package: mf.package.clone(),
            version: mf.version.clone(),
            entry: "node_modules/tavily-mcp/build/index.js".into(),
            tree: "t".into(),
            integrity: e.integrity.clone(),
            packages: 1,
            lock: String::new(),
            confirmed: true,
            tools: vec![
                tool("tavily_search", Mode::Free),
                tool("tavily_crawl", Mode::Ask),
            ],
            credential: 0,
            expires_ms: 0,
        };
        let _l = mcp::lock_root(&root).unwrap();
        mcp::save_state(&root, &st).unwrap();
    }

    /// Dirs with the judge on, `tavily` on, and bypass on when `bypass` (else a permission window
    /// open).
    pub(crate) fn on(t: &Path, bypass: bool) -> Dirs {
        let d = crate::cli::services::tests::dirs_in(t);
        let mut cfg = crate::cli::home::Config::default_with(vec!["pi".into()]);
        cfg.jev.enabled = true;
        cfg.approvals.grant_hours = 4;
        std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
        std::fs::create_dir_all(crate::cli::pending::state(&d)).unwrap();
        web_on(&d);
        if bypass {
            crate::cli::pending::bypass_on(&d, &crate::cli::pending::Marks::default()).unwrap();
        } else {
            assert!(crate::cli::pending::person_said_yes(&d, &["a1".into()], false).is_some());
        }
        d
    }

    /// An agent service of `d` that writes `<home>/vault/Investigación` (its `vault` there).
    pub(crate) fn agent_in(d: &Dirs) -> Manifest {
        std::fs::create_dir_all(d.home.join("vault")).unwrap();
        let mut m = agent("research");
        m.limits = clio_toolhost::services::DEFAULT_LIMITS;
        m.schedule.every = "1d".into();
        m.schedule.at = Some("10:00".into());
        m.writes = vec![d.home.join("vault/Investigación").display().to_string()];
        m
    }

    /// A trial of `m` on record, as `trial_main` leaves one that ran: its run's id.
    pub(crate) fn tried_in(d: &Dirs, m: &Manifest) -> String {
        let trials = super::super::services::root(d).join(TRIALS);
        std::fs::create_dir_all(&trials).unwrap();
        let n = std::fs::read_dir(&trials).unwrap().count();
        let dir = trials.join(format!("p{n}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(clio_toolhost::services::MANIFEST),
            clio_toolhost::services::compose(m),
        )
        .unwrap();
        let id = format!("20261206-100000-ab{n:02}");
        let run = Run {
            outcome: "ok".into(),
            by: "trial".into(),
            run: Some(id.clone()),
            ..Run::default()
        };
        std::fs::write(dir.join(TRIAL_RUN), serde_json::to_vec(&run).unwrap()).unwrap();
        id
    }

    /// `m` set aside as the chat does with an agent draft, with `extra` in its arguments.
    pub(crate) fn agent_item(
        d: &Dirs,
        m: &Manifest,
        extra: serde_json::Value,
    ) -> clio_toolhost::pending::Pending {
        let md = clio_toolhost::services::compose(m);
        let mut args = serde_json::json!({"name": m.name, "description": m.description,
            "skill_md": md, "files": [], "sha256": clio_toolhost::skills::digest(&md, &[]),
            "draft": "s1", "update": false, "verdict": "trial"});
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        clio_toolhost::pending::set_aside_service(
            &crate::cli::pending::state(d),
            "r1",
            "sid",
            args,
            TRIAL_REASON,
        )
        .unwrap()
    }

    /// The person's first yes to `p`, the trial started by a stand-in `systemd-run` that logs its
    /// arguments (`<it>.log`) and exits 0: what the yes said, or why it failed.
    #[cfg(target_os = "linux")] // the outside limit's double is `systemd-run`
    fn first_yes(
        d: &Dirs,
        p: &clio_toolhost::pending::Pending,
        sr: &std::path::Path,
    ) -> Result<String, String> {
        clio_toolhost::pending::approve_service(
            &crate::cli::pending::state(d),
            &p.id,
            (now_ms(), None),
            |p| start_trial_with(d, p, Some(sr), false),
        )
        .map(|p| match p.state {
            clio_toolhost::pending::State::Done { output_tail, .. } => output_tail,
            s => panic!("{s:?}"),
        })
    }

    // S-78: the first yes tries it, in a scope stopped past its time plus five minutes, from a
    // copy of its manifest kept for the trial (0600); nothing is registered.
    #[cfg(target_os = "linux")] // the outside limit's double is `systemd-run`
    #[test]
    fn the_first_yes_starts_a_trial_and_registers_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        let p = agent_item(&d, &agent_in(&d), serde_json::json!({}));
        let sr = crate::cli::services::tests::fake_systemd_run(t.path(), true);
        let said = first_yes(&d, &p, &sr).unwrap();
        assert_eq!(
            said,
            "trying «research» now, in the background (up to 30 min); you can keep talking"
        );
        let root = crate::cli::services::root(&d);
        assert!(crate::cli::skills::record(&root, "research").is_none());
        let kept = root.join(TRIALS).join(&p.id).join("service.json");
        assert_eq!(
            std::fs::read_to_string(&kept).unwrap(),
            p.args["skill_md"].as_str().unwrap()
        );
        assert_eq!(
            std::fs::metadata(&kept).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let log = std::fs::read_to_string(format!("{}.log", sr.display())).unwrap();
        assert!(log.contains("-p RuntimeMaxSec=2100 --"), "{log}");
        assert!(
            log.trim_end()
                .ends_with(&format!("services trial {}", p.id)),
            "{log}"
        );
        // No scope: it says why, and it is not tried.
        let q = agent_item(&d, &agent_in(&d), serde_json::json!({"draft": "s2"}));
        let e = clio_toolhost::pending::approve_service(
            &crate::cli::pending::state(&d),
            &q.id,
            (now_ms(), None),
            |p| start_trial_with(&d, p, None, false),
        )
        .unwrap_err();
        assert!(e.contains("systemd-run"), "{e}");
        assert!(!root.join(TRIALS).join(&q.id).exists());
    }

    // S-78: a write folder that is not there yet is made, one level only, its name as written.
    #[cfg(target_os = "linux")] // the outside limit's double is `systemd-run`
    #[test]
    fn the_first_yes_creates_a_missing_write_folder_with_its_accented_name() {
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        let m = agent_in(&d);
        let p = agent_item(&d, &m, serde_json::json!({}));
        let sr = crate::cli::services::tests::fake_systemd_run(t.path(), true);
        first_yes(&d, &p, &sr).unwrap();
        let made = d.home.join("vault/Investigación");
        assert!(made.is_dir());
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(
                &std::fs::metadata(&made).unwrap().permissions()
            ) & 0o777,
            0o700
        );
        // The folders it made are kept with its trial (`TRIAL_MADE`): bypass keeps only these.
        let trial = crate::cli::services::root(&d).join(TRIALS).join(&p.id);
        assert_eq!(
            clio_toolhost::services::trial_made(&trial),
            vec![made.display().to_string()]
        );
        let mut deep = m.clone();
        deep.writes = vec![d.home.join("none/Investigación").display().to_string()];
        let q = agent_item(&d, &deep, serde_json::json!({}));
        assert!(first_yes(&d, &q, &sr).is_err());
        assert!(!d.home.join("none").exists(), "never recursively");
        // Its scope did not start: the folder it made is taken away, still empty.
        let other = agent_item(&d, &m, serde_json::json!({"draft": "s4"}));
        std::fs::remove_dir(&made).unwrap();
        let fails = crate::cli::services::tests::fake_systemd_run(t.path(), false);
        assert!(first_yes(&d, &other, &fails).is_err());
        assert!(!made.exists());
        assert!(
            !crate::cli::services::root(&d)
                .join(TRIALS)
                .join(&other.id)
                .exists()
        );
    }

    // S-78: the keep yes registers exactly what was tried, recorded as tried.
    #[test]
    fn the_keep_yes_registers_what_was_tried() {
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        let m = agent_in(&d);
        let p = agent_item(
            &d,
            &m,
            serde_json::json!({"trial": tried_in(&d, &m), "verdict": "tried"}),
        );
        crate::cli::pending::approve(&d, &p.id).unwrap();
        let rec = crate::cli::skills::record(&crate::cli::services::root(&d), "research").unwrap();
        assert_eq!(rec.versions.last().unwrap().verdict, "tried, approved");
    }

    // S-78: a keep box registers only a trial on record that ran its very manifest: not one of
    // another manifest, nor one that did not run.
    #[test]
    fn the_keep_yes_needs_its_trial_on_record() {
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        let m = agent_in(&d);
        let mut other = m.clone();
        other
            .agent
            .as_mut()
            .unwrap()
            .instruction
            .push_str(" And more.");
        let theirs = tried_in(&d, &other);
        let waited = tried_in(&d, &m);
        let dir = crate::cli::services::root(&d).join(TRIALS).join("p1");
        let mut run: Run =
            serde_json::from_str(&std::fs::read_to_string(dir.join(TRIAL_RUN)).unwrap()).unwrap();
        run.outcome = "waiting".into();
        std::fs::write(dir.join(TRIAL_RUN), serde_json::to_vec(&run).unwrap()).unwrap();
        for (i, id) in [theirs, waited].into_iter().enumerate() {
            let p = agent_item(
                &d,
                &m,
                serde_json::json!({"trial": id, "verdict": "tried", "draft": format!("k{i}")}),
            );
            let e = crate::cli::pending::approve(&d, &p.id).unwrap_err();
            assert!(e.contains("only after its trial ran"), "{e}");
        }
        assert!(crate::cli::skills::record(&crate::cli::services::root(&d), "research").is_none());
    }

    // S-78: only the schedule, limits or model changed: the first yes registers it, no trial.
    #[test]
    fn an_unchanged_scope_registers_on_the_first_yes() {
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        let root = crate::cli::services::root(&d);
        let m = agent_in(&d);
        assert!(!unchanged(&root, &m), "nothing registered yet");
        let p = agent_item(
            &d,
            &m,
            serde_json::json!({"trial": tried_in(&d, &m), "verdict": "tried"}),
        );
        crate::cli::pending::approve(&d, &p.id).unwrap();
        let mut later = m.clone();
        later.schedule.at = Some("18:00".into());
        later.agent.as_mut().unwrap().limits.steps = 10;
        assert!(unchanged(&root, &later));
        let mut other = later.clone();
        other
            .agent
            .as_mut()
            .unwrap()
            .instruction
            .push_str(" And a summary.");
        assert!(!unchanged(&root, &other));
        let mut web = later.clone();
        web.agent.as_mut().unwrap().web.pop();
        assert!(!unchanged(&root, &web));
        let q = agent_item(&d, &later, serde_json::json!({"trial": "unchanged"}));
        crate::cli::pending::approve(&d, &q.id).unwrap();
        let rec = crate::cli::skills::record(&root, "research").unwrap();
        assert_eq!(rec.current, 2);
        assert_eq!(
            rec.versions.last().unwrap().verdict,
            "unchanged scope, approved"
        );
        assert_eq!(
            std::fs::read_dir(root.join(TRIALS)).unwrap().count(),
            1,
            "no trial but the first"
        );
    }

    // S-78: a trial that did not run (the judge off) leaves no keep box: its run says why, its
    // first box waits again (a yes tries it again) and the notice says so; a trial runs once.
    #[cfg(target_os = "linux")] // the outside limit's double is `systemd-run`
    #[test]
    fn a_trial_that_did_not_run_sets_its_first_box_aside_again_and_runs_once() {
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        let p = agent_item(&d, &agent_in(&d), serde_json::json!({}));
        let sr = crate::cli::services::tests::fake_systemd_run(t.path(), true);
        first_yes(&d, &p, &sr).unwrap();
        trial_main(&d, &p.id).unwrap();
        let dir = crate::cli::services::root(&d).join(TRIALS).join(&p.id);
        let read = || -> Run {
            serde_json::from_str(&std::fs::read_to_string(dir.join("run.json")).unwrap()).unwrap()
        };
        let run = read();
        assert_eq!(
            (run.outcome.as_str(), run.by.as_str()),
            ("waiting", "trial")
        );
        assert!(run.why.contains("its first box waits again"), "{run:?}");
        let waiting = crate::cli::pending::waiting(&d);
        assert_eq!(waiting.len(), 1, "{waiting:?}");
        let again = &waiting[0];
        assert!(clio_toolhost::pending::is_agent(again));
        assert_eq!(clio_toolhost::pending::trial_of(again), None, "a first box");
        assert_eq!(again.args["sha256"], p.args["sha256"]);
        assert_eq!((again.run.as_str(), again.session.as_str()), ("r1", "sid"));
        assert!(
            again
                .reason
                .as_deref()
                .unwrap()
                .contains("its trial did not run")
        );
        let told = take_notices(&d);
        assert!(
            told.iter()
                .any(|n| n.contains("trial of «research»") && n.contains("tries it again")),
            "{told:?}"
        );
        assert!(
            trial_lines(&d, &agent_in(&d), &run)
                .last()
                .unwrap()
                .contains("nothing of «research» is kept")
        );
        // Once only, and never an item still waiting.
        let e = trial_main(&d, &p.id).unwrap_err();
        assert!(e.contains("ran already"), "{e}");
        assert_eq!(read(), run);
        assert!(trial_main_within(&d, &again.id, Duration::from_millis(300)).is_err());
    }

    // S-78: the trial may start before the yes that started it is saved: it waits for it a
    // moment, and runs once it is; an item never said yes to is refused after that moment.
    #[cfg(target_os = "linux")] // the outside limit's double is `systemd-run`
    #[test]
    fn a_trial_waits_a_moment_for_its_yes_to_be_saved() {
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        let p = agent_item(&d, &agent_in(&d), serde_json::json!({}));
        let sr = crate::cli::services::tests::fake_systemd_run(t.path(), true);
        let mut trial = None;
        clio_toolhost::pending::approve_service(
            &crate::cli::pending::state(&d),
            &p.id,
            (now_ms(), None),
            |q| {
                let said = start_trial_with(&d, q, Some(&sr), false);
                let (d, id) = (d.clone(), q.id.clone());
                trial = Some(std::thread::spawn(move || trial_main(&d, &id)));
                std::thread::sleep(Duration::from_secs(1));
                said
            },
        )
        .unwrap();
        trial.unwrap().join().unwrap().unwrap();
        let dir = crate::cli::services::root(&d).join(TRIALS).join(&p.id);
        let run: Run =
            serde_json::from_str(&std::fs::read_to_string(dir.join("run.json")).unwrap()).unwrap();
        assert_eq!(run.outcome, "waiting", "it ran (the judge is off)");
        assert_eq!(
            crate::cli::pending::waiting(&d).len(),
            1,
            "its first box again"
        );
        assert!(
            take_notices(&d)
                .iter()
                .any(|n| n.contains("trial of «research»"))
        );
        let never = agent_item(&d, &agent_in(&d), serde_json::json!({"draft": "s5"}));
        let e = trial_main_within(&d, &never.id, Duration::from_millis(300)).unwrap_err();
        assert!(e.contains("said yes"), "{e}");
    }

    // S-78: a trial whose item no longer passes (here its kept manifest changed) cannot start:
    // a failed run that says why, a notice, and nothing waits (trying again would not mend it).
    #[cfg(target_os = "linux")] // the outside limit's double is `systemd-run`
    #[test]
    fn a_trial_that_cannot_start_leaves_a_failed_run_and_a_notice_and_nothing_waits() {
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        let p = agent_item(&d, &agent_in(&d), serde_json::json!({}));
        let sr = crate::cli::services::tests::fake_systemd_run(t.path(), true);
        first_yes(&d, &p, &sr).unwrap();
        let dir = crate::cli::services::root(&d).join(TRIALS).join(&p.id);
        std::fs::write(dir.join("service.json"), "{}").unwrap();
        trial_main(&d, &p.id).unwrap();
        let run: Run =
            serde_json::from_str(&std::fs::read_to_string(dir.join("run.json")).unwrap()).unwrap();
        assert_eq!(run.outcome, "failed");
        assert!(run.why.contains("it could not start"), "{run:?}");
        assert!(crate::cli::pending::waiting(&d).is_empty());
        let told = take_notices(&d);
        assert!(
            told.iter()
                .any(|n| n.contains("trial of «research»") && n.contains("failed")),
            "{told:?}"
        );
    }

    // S-78: the keep box says how its trial ended, a failure plainly with why; a no says its files
    // stay; a keep item without its run's id never registers.
    #[test]
    fn the_keep_box_says_how_the_trial_ended_and_needs_its_run() {
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        let m = agent_in(&d);
        let keep = agent_item(
            &d,
            &m,
            serde_json::json!({"trial": "20261206-100000-ab12", "verdict": "tried",
                "outcome": "failed", "why": "cut by a limit: the run's step limit (limits.steps)",
                "report": "", "wrote": ["/h/a.md"], "refused": []}),
        );
        let b = crate::cli::tui::ask::BlockAsk::new(&keep, false).unwrap();
        let text = b
            .parts()
            .into_iter()
            .map(|(_, t)| t)
            .collect::<Vec<_>>()
            .join("\n");
        for s in [
            "keep «research» on its schedule (daily at 10:00)? Its trial: failed.",
            "its trial failed: cut by a limit: the run's step limit (limits.steps)",
            "it wrote: /h/a.md",
        ] {
            assert!(text.contains(s), "{s}: {text}");
        }
        assert_eq!(b.yes(), " yes, keep it");
        assert_eq!(
            crate::cli::pending::service_no(&keep).unwrap(),
            "the service «research» is not registered; the trial's files stay: clio undo 20261206-100000-ab12 takes them back"
        );
        let empty = agent_item(&d, &m, serde_json::json!({"trial": "", "verdict": "tried"}));
        let e = crate::cli::pending::approve(&d, &empty.id).unwrap_err();
        assert!(e.contains("only after its trial ran"), "{e}");
        let first = agent_item(&d, &m, serde_json::json!({"draft": "s3"}));
        assert!(crate::cli::services::register_approved(&d, &first).is_err());
        assert!(crate::cli::skills::record(&crate::cli::services::root(&d), "research").is_none());
    }

    // S-78: the chat that started a trial sees its result once its run is written.
    #[test]
    fn the_trial_watcher_shows_the_result_when_its_run_is_written() {
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        let m = agent_in(&d);
        let dir = crate::cli::services::root(&d).join(TRIALS).join("ab12");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("service.json"),
            clio_toolhost::services::compose(&m),
        )
        .unwrap();
        let run = Run {
            outcome: "attention".into(),
            report: "look: two sources disagree\nThe rest.".into(),
            files: vec!["/h/vault/Investigación/hoy.md".into()],
            refused: vec!["write /h/x: outside this service's scope".into()],
            ms: 65_000,
            run: Some("20261206-100000-ab12".into()),
            ..Run::default()
        };
        std::fs::write(dir.join("run.json"), serde_json::to_vec(&run).unwrap()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        watch_trial(d.clone(), "ab12".into(), move |_, lines| {
            let _ = tx.send(lines);
        });
        let lines = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap()
            .join("\n");
        for s in [
            "trial of «research»: attention",
            "look: two sources disagree",
            "/h/vault/Investigación/hoy.md",
            "outside this service's scope",
            "1 min",
            "keep «research» on its schedule (daily at 10:00)?",
        ] {
            assert!(lines.contains(s), "{s}: {lines}");
        }
    }

    // S-78: the chat that started a trial takes its notice as it shows the result (for its
    // model): no chat shows it again; a scheduled run's notice is left for the next chat.
    #[test]
    fn a_trials_notice_is_taken_by_the_chat_that_shows_it() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        let root = super::super::services::root(&d);
        notice(&root, "research", &run_with_report("ok: a run".into()), &[]);
        keep_notice(&root, "research", "trial of «research»: ok".into());
        keep_notice(&root, "other", "trial of «other»: ok".into());
        let taken = take_trial_notices(&d, "research");
        assert_eq!(taken, ["agent service trial of «research»: ok"]);
        assert!(take_trial_notices(&d, "research").is_empty(), "once");
        let next = take_notices(&d);
        assert_eq!(next.len(), 2, "{next:?}");
        assert!(
            next.iter().all(|n| !n.contains("trial of «research»")),
            "{next:?}"
        );
    }

    // A run's notice is taken once, by the chat that opens next.
    #[test]
    fn agent_notices_reach_the_model_once() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        assert!(take_notices(&d).is_empty());
        let run = run_with_report("ok: wrote today's note".into());
        notice(&super::super::services::root(&d), "research", &run, &[]);
        let shown = take_notices(&d);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(
            shown[0].contains("«research»") && shown[0].contains("ok: wrote today's note"),
            "{shown:?}"
        );
        assert!(take_notices(&d).is_empty(), "once");
    }

    // `/usage`: one line for the agent services, from their runs' sessions.
    #[test]
    fn usage_line_adds_up_the_runs_sessions() {
        use super::super::usage::RunUsage;
        use clio_brain::agent::CallUsage;
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        assert_eq!(usage_line(&d), None);
        let root = super::super::services::root(&d);
        let usage = |cost| RunUsage {
            calls: vec![
                CallUsage {
                    call: 1,
                    input_tokens: 0,
                    output_tokens: 0,
                    cost_micro: cost,
                    model_ms: 0,
                    at_ms: 0,
                    retries: 0,
                };
                2
            ],
            ..RunUsage::default()
        };
        for (id, cost) in [("r1", 100_000), ("r2", 50_000)] {
            std::fs::create_dir_all(d.runs.join(id)).unwrap();
            std::fs::write(
                d.runs.join(id).join("usage.json"),
                serde_json::to_vec(&usage(cost)).unwrap(),
            )
            .unwrap();
        }
        let m = agent_in(&d);
        super::super::services::tests::approve(&d, &m, &[]);
        let runs: Vec<Run> = ["r1", "r2"]
            .into_iter()
            .map(|id| Run {
                run: Some(id.into()),
                ..Run::default()
            })
            .collect();
        std::fs::create_dir_all(root.join("runs")).unwrap();
        std::fs::write(
            root.join("runs/research.json"),
            serde_json::to_vec(&runs).unwrap(),
        )
        .unwrap();
        // The trial that kept it counts as a run too (its session spent nothing here).
        assert_eq!(
            usage_line(&d).as_deref(),
            Some("agent services: 3 runs · 4 steps · $0.30")
        );
        // A trial's run counts with what it spent.
        std::fs::create_dir_all(d.runs.join("r3")).unwrap();
        std::fs::write(
            d.runs.join("r3").join("usage.json"),
            serde_json::to_vec(&usage(20_000)).unwrap(),
        )
        .unwrap();
        let trial = root.join(TRIALS).join("p9");
        std::fs::create_dir_all(&trial).unwrap();
        let ran = Run {
            run: Some("r3".into()),
            ..Run::default()
        };
        std::fs::write(trial.join(TRIAL_RUN), serde_json::to_vec(&ran).unwrap()).unwrap();
        assert_eq!(
            usage_line(&d).as_deref(),
            Some("agent services: 4 runs · 6 steps · $0.34")
        );
    }

    // S-78: a trial stopped at its scope's time limit left no run: once its scope cannot live any
    // longer, the next chat records it failed and says so; one still in its time is left alone.
    #[test]
    fn a_trial_stopped_at_its_time_limit_is_recorded_at_the_next_chat() {
        let t = crate::cli::services::tests::tmp();
        let d = judge_off(t.path());
        let m = agent_in(&d);
        let trials = crate::cli::services::root(&d).join(TRIALS);
        for (id, ago) in [("old", 1800 + 361), ("new", 60)] {
            let dir = trials.join(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join(clio_toolhost::services::MANIFEST),
                clio_toolhost::services::compose(&m),
            )
            .unwrap();
            let f = std::fs::File::create(dir.join(TRIAL_CLAIM)).unwrap();
            f.set_modified(std::time::SystemTime::now() - Duration::from_secs(ago))
                .unwrap();
        }
        let told = take_notices(&d);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(
            told[0].contains("trial of «research»") && told[0].contains("time limit"),
            "{told:?}"
        );
        let run: Run =
            serde_json::from_str(&std::fs::read_to_string(trials.join("old/run.json")).unwrap())
                .unwrap();
        assert_eq!((run.outcome.as_str(), run.by.as_str()), ("failed", "trial"));
        assert!(!trials.join("new/run.json").exists());
        assert!(take_notices(&d).is_empty(), "once");
    }
}

// The red team of 2026-12-06 (S-78): attacks on the trial and keep boxes.
#[cfg(test)]
#[path = "agent_service_red_team_tests.rs"]
mod red_team;
