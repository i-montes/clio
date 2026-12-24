//! The page's Estado: what waits, what was done, the rounds, the window and bypass, and the day's
//! spend. Read only, each from the function the command line and the chat show it with; every
//! text cleaned as the chat cleans it, and key-looking values struck out.

use clio_vault::Scrubber;
use serde_json::{Value, json};

use super::super::home::{Config, Dirs, Mode};
use super::super::tui::ask::{BlockAsk, Part};
use super::super::tui::{approvals, panel, sanitize};
use super::super::{learned, now_ms, pending, round, runs};

/// The newest entries of the action log the page gets: the filters work on these.
const ACTIONS: usize = 500;
/// The newest runs the page lists.
const RUNS: usize = 100;
/// The windows the page lists, as `clio grant` does.
const WINDOWS: usize = 10;
/// The acts under bypass the page lists, newest first, as `/bypass` does.
const BYPASS_ACTS: usize = 200;

/// Cleaned for the page: no escape, no key.
fn clean(s: &Scrubber, text: &str) -> String {
    s.scrub(&sanitize::multiline(text))
}

/// `GET /api/pending`: what waits for the person, oldest first, each with its whole detail as
/// the chat's box shows it (S-36): what it does, its rows, the secret it asks for, why bypass
/// leaves it to the person. Never its stored arguments as they are.
pub(crate) fn pending_list(d: &Dirs) -> Value {
    let s = Scrubber::default();
    let judge = pending::judge_on(d);
    let items: Vec<Value> = pending::waiting(d)
        .into_iter()
        .map(|p| {
            let suspect = pending::suspect_run(d, &p.run);
            let keeps = pending::bypass_keeps(d, &p, suspect).map(pending::reason_shown);
            let p = round::with_origin(d, p);
            let rows = BlockAsk::new(&p, suspect).map(|b| {
                b.parts()
                    .into_iter()
                    .map(|(part, text)| {
                        let kind = match part {
                            Part::Head => "head",
                            Part::Label => "label",
                            Part::Text => "text",
                            Part::Warn => "warn",
                        };
                        json!({ "kind": kind, "text": clean(&s, &text) })
                    })
                    .collect::<Vec<_>>()
            });
            let secret = clio_toolhost::pending::secret_of(&p).map(|(name, dest, why)| {
                json!({ "name": clean(&s, name), "dest": clean(&s, dest), "why": clean(&s, why) })
            });
            let mut item = json!({
                "id": p.id,
                "run": sanitize::line(&p.run),
                // The channel whose conversation set it aside: the page's cards go there.
                "channel": super::super::channels::of_run(d, &p.run).map(|(k, _)| k),
                "tool": sanitize::line(&p.tool),
                "class": p.class.to_string(),
                "reason": p.reason.as_deref().map(|r| clean(&s, &pending::reason_shown(r))),
                "what": clean(&s, &pending::what_shown(&p)),
                "rows": rows,
                "secret": secret,
                "suspect": suspect,
                "keeps": keeps.map(|k| clean(&s, &k)),
                // S-95: what «and ask no more for…» would be about, where the yes counts.
                "always": (judge && !suspect && !p.kinds.is_empty())
                    .then(|| clean(&s, &learned::say_all(&p.kinds))),
                "created_ms": p.created_ms,
                "expires_ms": p.expires_ms,
            });
            // What the page showed, bound: a yes or a secret sent back with another digest (the
            // item changed since) runs nothing (`api::approve`).
            item["digest"] = json!(clio_toolhost::skills::sha256_hex(
                item.to_string().as_bytes()
            ));
            item
        })
        .collect();
    let cut: Vec<Value> = pending::interrupted(d)
        .iter()
        .map(|p| json!({ "id": p.id, "line": clean(&s, &pending::interrupted_line(p)) }))
        .collect();
    // The window's option, where a yes would open one now, and what a yes does, as the chat says.
    let hours = pending::grant_hours(d);
    let open = hours > 0 && judge && pending::bypass_now(d).is_none();
    let says = |suspect| clean(&s, &approvals::yes_says(hours, (suspect, !judge)));
    json!({
        "items": items,
        "interrupted": cut,
        "learned": clio_toolhost::learned::list(&pending::state(d))
            .iter()
            .map(|k| json!({ "id": k.id(), "what": clean(&s, &learned::say(k)) }))
            .collect::<Vec<_>>(),
        "window_hours": open.then_some(hours),
        "yes_says": { "clean": says(false), "suspect": says(true) },
    })
}

/// `GET /api/actions`: the action log, newest first, the newest `ACTIONS` of it.
pub(crate) fn actions(d: &Dirs) -> Result<Value, String> {
    let s = Scrubber::default();
    let log = pending::action_log(d, None)?;
    let total = log.len();
    let str_of = |v: &Value| clean(&s, v.as_str().unwrap_or(""));
    let entries: Vec<Value> = log
        .iter()
        .rev()
        .take(ACTIONS)
        .map(|v| {
            let second = pending::review_mark(v);
            json!({
                "at_ms": v["at_ms"].as_i64().unwrap_or(0),
                "run": str_of(&v["run"]),
                "tool": str_of(&v["tool"]),
                "outcome": str_of(&v["outcome"]),
                "what": str_of(&v["what"]),
                "exit_code": v["exit_code"].as_i64(),
                "network": v["network"] == true,
                "second": (!second.is_empty()).then(|| second.trim_end_matches(" · ").to_owned()),
            })
        })
        .collect();
    Ok(json!({ "total": total, "entries": entries }))
}

/// `GET /api/runs`: the newest runs, as `clio runs --json` gives them, cleaned.
pub(crate) fn runs_list(d: &Dirs) -> Result<Value, String> {
    let s = Scrubber::default();
    let list: Vec<Value> = runs::list_info(d, Some(RUNS))?
        .iter()
        .map(|r| {
            let mut v = r.json();
            v["label"] = json!(r.status.label());
            for k in ["id", "ending", "instruction", "workspace"] {
                if let Some(t) = v[k].as_str() {
                    v[k] = json!(clean(&s, t));
                }
            }
            v
        })
        .collect();
    Ok(json!({ "runs": list }))
}

/// `GET /api/rounds`: how rounds are set, when the next is due, and the rounds kept, newest
/// first.
pub(crate) fn rounds(d: &Dirs) -> Value {
    let s = Scrubber::default();
    let (setting, kept) = round::recorded(d);
    let list: Vec<Value> = kept
        .iter()
        .rev()
        .map(|r| {
            json!({
                "start_ms": r.start_ms,
                "ms": r.ms,
                "by": if r.by == "person" { "person" } else { "timer" },
                "run": r.run.as_deref().map(sanitize::line),
                "outcome": clean(&s, &r.outcome),
                "notices": r.notices.iter().map(|n| clean(&s, n)).collect::<Vec<_>>(),
                "aside": r.aside,
                "raw": r.raw.as_deref().map(|t| clean(&s, t)),
            })
        })
        .collect();
    json!({
        "setting": setting.iter().map(|l| clean(&s, l)).collect::<Vec<_>>(),
        "next_ms": round::next_ms(d, now_ms()),
        "rounds": list,
    })
}

fn history(s: &Scrubber, h: Vec<(String, Vec<String>)>) -> Vec<Value> {
    h.into_iter()
        .map(|(head, acts)| {
            let acts: Vec<String> = acts.iter().map(|a| clean(s, a)).collect();
            json!({ "head": clean(s, &head), "acts": acts })
        })
        .collect()
}

/// `GET /api/grant`: the permission window now, as `clio grant` says it, and the last ones with
/// what each approved.
pub(crate) fn grant(d: &Dirs) -> Value {
    let s = Scrubber::default();
    json!({
        "line": clean(&s, &pending::grant_line(d)),
        "open": pending::window_now(d).map(|w| json!({ "ends_ms": w.ends_ms })),
        "hours": pending::grant_hours(d),
        "judge": pending::judge_on(d),
        "windows": history(&s, pending::window_history(d, WINDOWS)),
    })
}

/// `GET /api/bypass`: whether it is on, as `/bypass` says it, and every bypass with what Clio
/// approved under it (those count as seen, as `/bypass` counts them).
pub(crate) fn bypass(d: &Dirs) -> Value {
    let s = Scrubber::default();
    json!({
        "line": clean(&s, &pending::bypass_line(d)),
        "on": pending::bypass_now(d).map(|w| json!({ "since_ms": w.opened_ms })),
        "history": history(&s, pending::bypass_history(d, BYPASS_ACTS)),
        // The `/bypass on` box's own words, for the page's.
        "box": pending::bypass_box(),
        "keeps": pending::bypass_still_asks(),
        "judge": pending::judge_on(d),
    })
}

/// `GET /api/usage`: what the day has spent, in micro-USD and steps, against `limits.day_*` (0:
/// no cap), and what the register holds (`clio usage --json`). Copy mode keeps no day.
pub(crate) fn usage(d: &Dirs) -> Value {
    let cfg = Config::load(d).ok();
    let limits = cfg.as_ref().map(|c| &c.limits);
    let today = panel::today(&d.day_file(), now_ms());
    json!({
        "host": cfg.as_ref().is_none_or(|c| c.mode == Mode::Host),
        "today": today.map(|(cost, steps)| json!({ "cost_micro_usd": cost, "steps": steps })),
        "caps": {
            "cost_micro_usd": limits.map(|l| l.day_cost_micro_usd),
            "steps": limits.map(|l| l.day_steps),
        },
        "run": {
            "cost_micro_usd": limits.map(|l| l.max_cost_micro_usd),
            "steps": limits.map(|l| l.max_steps),
        },
        "spend": super::super::usage::spent(d, now_ms(), None),
    })
}
