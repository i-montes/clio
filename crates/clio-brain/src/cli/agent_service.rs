//! One run of an agent service (S-78, `docs/specs/2026-12-06-agent-services-design.md`): an
//! unattended session of its own, as a round's (`round.rs`): its run folder (`meta.instruction`
//! `instruction_of`) with Pi inside, never in the sessions drawer; the prompt
//! `clio-agent-service@1`; a writer's tool host held to the service's scope (`--child write
//! --scope <run>/scope.json`); the manifest's caps and the day's budget. Its only message is built
//! here, as data the judge must clear first (`request`). What it leaves (its report, the files it
//! changed, what its scope refused) makes the run's record, and `outcome` says what it ended as.
//!
//! - **Not ready** (the judge off, the vault locked or without the model's key, the day's budget
//!   spent): a `waiting` run, and no session.
//! - **A judge flag or a judge that does not answer** ends it at once (`round::ender`), and the
//!   run failed.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use clio_brain::control::{Budget, DayBudget, Stop};
use clio_brain::pi::round::cap;
use clio_brain::pi::rpc::{Cancel, RunSummary};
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
/// the day's budget not spent. Why not.
pub(crate) fn ready(d: &Dirs) -> Result<(), String> {
    let cfg = Config::load(d)?;
    if !cfg.jev.enabled {
        return Err("the judge is off (jev.enabled): an agent service reads outside content with nobody watching, so it runs only with the judge on".into());
    }
    round::key_ready(d, &cfg)?;
    // The day host mode keeps (`LocalSource::open`), which the run spends from.
    let mut day = DayBudget::kept(
        &d.day_file(),
        cfg.limits.day_cost_micro_usd,
        cfg.limits.day_steps,
    );
    if day.spent(now_ms()) >= day.max_cost_micro {
        return Err(format!("{} is spent", Stop::DayCost.name()));
    }
    if day.steps() >= day.max_steps {
        return Err(format!("{} is spent", Stop::DaySteps.name()));
    }
    Ok(())
}

/// A run's caps: the manifest's `limits`, with the task's anti-loop and retries, as
/// `round::budget` sets a round's; the day's budget is shared.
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

/// The notice of `run`: its report's first line (a failed run: why it failed), the files it
/// wrote, what was refused, and the Obsidian warning.
pub(crate) fn notice_of(name: &str, run: &Run, at_hhmm: &str, obsidian: Option<&str>) -> String {
    let first = if run.outcome == "failed" {
        format!("failed: {}", run.why)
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
            let text = std::fs::read_to_string(a.join(".obsidian/community-plugins.json")).ok()?;
            // Anything but an empty list counts as plugins.
            let none = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.as_array().map(Vec::is_empty))
                .unwrap_or(false);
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
    let n = super::services::Notice {
        at_ms: now_ms(),
        name: name.into(),
        text: notice_of(
            name,
            run,
            &round::hhmm(run.start_ms),
            obsidian_warning(writes).as_deref(),
        ),
        seen: false,
    };
    if let Err(e) = super::services::with_notices_in(root, NOTICES, |all| all.push(n)) {
        eprintln!("clio services: a notice was lost: {e}");
    }
}

/// The agent services' notices no chat has shown yet, now marked seen.
pub fn take_notices(d: &Dirs) -> Vec<String> {
    super::services::take_from(&super::services::root(d), NOTICES, |n| {
        super::tui::sanitize::line(&format!("agent service {}", n.text))
    })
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

    fn agent(name: &str) -> Manifest {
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
}
