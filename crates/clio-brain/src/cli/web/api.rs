//! The page's API: what each address answers, as JSON. Every answer comes from the same functions
//! the command line and the chat call; nothing here decides anything of its own.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::doctor::{self, Report};
use super::super::home::{Config, Dirs};
use super::super::setup::text::Lang;
use super::super::ui::Level;
use super::super::{now_ms, pending, vault, words};

/// How long the doctor's summary is shown before it is made again: it reads Clio's files and
/// starts the jail's self-test, far too much for every refresh of the page.
const DOCTOR_FRESH: Duration = Duration::from_secs(300);

/// The doctor's report, made in the background: the page never waits for it.
#[derive(Default)]
pub(crate) struct Doctor {
    made: Option<Instant>,
    /// When it was made, for the page.
    made_ms: i64,
    running: bool,
    report: Option<Report>,
}

/// The last report (`None` while the first is made) and when it was made; a new one is started
/// when it is old.
fn last(
    cache: &Arc<Mutex<Doctor>>,
    dirs: &Dirs,
    collect: fn(&Dirs) -> Report,
) -> (Option<Report>, i64) {
    let mut c = cache.lock().unwrap_or_else(PoisonError::into_inner);
    if !c.running && c.made.is_none_or(|m| m.elapsed() > DOCTOR_FRESH) {
        c.running = true;
        let (cache, dirs) = (Arc::clone(cache), dirs.clone());
        std::thread::spawn(move || {
            let report = collect(&dirs);
            let mut c = cache.lock().unwrap_or_else(PoisonError::into_inner);
            *c = Doctor {
                made: Some(Instant::now()),
                made_ms: now_ms(),
                running: false,
                report: Some(report),
            };
        });
    }
    (c.report.clone(), c.made_ms)
}

/// The doctor's summary for `/api/state` (`None` while the first report is made).
pub(crate) fn doctor(
    cache: &Arc<Mutex<Doctor>>,
    dirs: &Dirs,
    collect: fn(&Dirs) -> Report,
) -> Option<Value> {
    last(cache, dirs, collect).0.as_ref().map(summary)
}

/// `GET /api/doctor`: the whole report, as `clio doctor --json` gives it, and when it was made.
pub(crate) fn doctor_report(
    cache: &Arc<Mutex<Doctor>>,
    dirs: &Dirs,
    collect: fn(&Dirs) -> Report,
) -> Value {
    match last(cache, dirs, collect) {
        (Some(r), at) => json!({ "made_ms": at, "report": doctor::report_json(&r) }),
        (None, _) => json!({ "made_ms": null, "report": null }),
    }
}

/// How many checks passed, warned and failed, and what the ones that did not pass say.
fn summary(r: &Report) -> Value {
    let issues: Vec<Value> = r
        .checks
        .iter()
        .filter(|c| c.level != Level::Pass)
        .map(|c| {
            json!({
                "level": if c.level == Level::Fail { "fail" } else { "warn" },
                "msg": c.msg,
                "hint": c.hint,
            })
        })
        .collect();
    json!({
        "ok": r.count(Level::Pass),
        "warn": r.count(Level::Warn),
        "fail": r.count(Level::Fail),
        "issues": issues,
    })
}

/// `GET /api/state`: what Clio is and how she stands. The model by name only: never a key.
pub(crate) fn state(dirs: &Dirs, doctor: Option<Value>) -> Value {
    let cfg = Config::load(dirs);
    let language = cfg
        .as_ref()
        .ok()
        .and_then(|c| c.ui.language.as_deref())
        .and_then(Lang::from_code)
        .unwrap_or_else(words::lang);
    let vault = match vault::state(dirs) {
        vault::State::Missing => "missing",
        vault::State::Stopped => "stopped",
        vault::State::Locked => "locked",
        vault::State::Open => "open",
    };
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "language": language.code(),
        "config_error": cfg.as_ref().err(),
        "mode": cfg.as_ref().ok().map(|c| c.mode),
        "provider": cfg.as_ref().ok().map(|c| &c.model.provider),
        "model": cfg.as_ref().ok().map(|c| &c.model.model),
        "vault": vault,
        "bypass": pending::bypass_now(dirs).map(|w| json!({"since_ms": w.opened_ms})),
        "window": pending::window_now(dirs).map(|w| json!({"ends_ms": w.ends_ms})),
        "waiting": pending::waiting(dirs).len(),
        "doctor": doctor,
    })
}
