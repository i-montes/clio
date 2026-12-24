//! What is new where the person works, told almost at once: a light look every few minutes, made by
//! code alone (S-93). No model, no judge and no conversation sees what it reads: it compares with
//! what it saw, and one notice says what is new.
//!
//! - **Whose**: with its connection on, Clio finds by herself who the person is there and where
//!   they are assigned tasks, and looks again for that once a day (`find`). It is on unless they
//!   turn it off, or choose otherwise, in the page.
//! - **When**: `clio services run-due` (every minute) asks `run_due`: each row of `SOURCES`, once
//!   its time came and only at a good moment (`good_moment`). At any other nothing is asked: the
//!   first look after it brings all of what came meanwhile, in one notice.
//! - **What**: `clio services run-watch <source>`, a process of its own stopped from outside past
//!   its time; its source says what is new (`notion`).
//! - **Kept**: `<data>/watch/<source>.json` (`State`): what was seen, and no title nor text.

use std::collections::BTreeSet;
use std::path::PathBuf;

use clio_brain::pi::round::{in_quiet, quiet_hours};
use clio_toolhost::channels::MAIN;
use clio_toolhost::mcp as m;
use serde::{Deserialize, Serialize};

use super::home::{Config, Dirs};
use super::{Res, away, io_err, mcp_servers, mkdir_private, now_ms, vault, web};
use crate::tr;

pub(crate) mod notion;
#[cfg(test)]
mod tests;

/// What is watched, and how often.
const SOURCES: &[(&str, i64)] = &[(notion::SOURCE, 5 * MIN_MS)];
const MIN_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MIN_MS;
/// The longest a look lasts, in seconds.
const MAX_SECONDS: u64 = 300;

/// What is kept of one source.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    on: bool,
    /// The person decided: off, or on where they chose. Otherwise Clio finds it by herself.
    chosen: bool,
    /// When she last found it.
    found_ms: i64,
    /// The connection it is read through, by the name it is installed under.
    server: String,
    /// Who they are there.
    person: String,
    /// Whose changes are never news: their own, and Clio's.
    own: Vec<String>,
    places: Vec<Place>,
    next_ms: i64,
    /// Looks that failed in a row, and when the first one did.
    fails: u32,
    failing_ms: Option<i64>,
    /// They were told that it fails.
    told: bool,
}

/// One place of a source that is looked at: in Notion, a property of a base.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Place {
    id: String,
    prop: String,
    name: String,
    /// When the last look that read it began.
    since_ms: i64,
    /// Everything of theirs found there.
    seen: BTreeSet<String>,
}

impl State {
    fn same_choice(&self, other: &Self) -> bool {
        let at = |s: &Self| -> Vec<(String, String)> {
            (s.places.iter().map(|p| (p.id.clone(), p.prop.clone()))).collect()
        };
        (&self.server, &self.person) == (&other.server, &other.person) && at(self) == at(other)
    }
}

fn dir(d: &Dirs) -> PathBuf {
    d.data.join("watch")
}

/// Reads, changes and writes what is kept of `source`.
fn change<R>(d: &Dirs, source: &str, f: impl FnOnce(&mut State) -> R) -> Res<R> {
    away::with_json(&dir(d), &format!("{source}.json"), f)
}

fn state(d: &Dirs, source: &str) -> Res<State> {
    if !dir(d).join(format!("{source}.json")).exists() {
        return Ok(State::default());
    }
    change(d, source, |s| s.clone())
}

// ---- when ------------------------------------------------------------------------------------

/// Whether this is a moment to tell the person something new, whatever it comes from: a working
/// day of theirs and within their hours, or they are here (they wrote in a channel a moment ago).
fn good_moment(d: &Dirs, cfg: &Config, now: i64) -> bool {
    let offset = clio_toolhost::services::local_offset(now);
    at_work(&cfg.hours.work, &cfg.brief.days, now, offset)
        || super::channels::all(d)
            .iter()
            .any(|c| here(web::chat::said_in(d, &c.key).1, now))
}

/// Whether `now` (`offset_s` east of UTC) falls in `work` (`HH:MM-HH:MM`; empty: any hour) of one
/// of `days` (`home::BRIEF_DAYS`). Hours that cross midnight belong to the day they began.
fn at_work(work: &str, days: &str, now: i64, offset_s: i64) -> bool {
    let hours = quiet_hours(work);
    let back = hours.map_or(
        0,
        |(from, to)| if from > to { i64::from(to) * 60 } else { 0 },
    );
    let day = (now.div_euclid(1000) + offset_s - back).div_euclid(86_400);
    // 1970-01-01 was a Thursday: 0 is Monday.
    (days == "mon-sun" || (day + 3).rem_euclid(7) < 5)
        && (work.trim().is_empty() || in_quiet(hours, now, offset_s))
}

/// Whether the person's last words, at `word_ms` (0: none known), are recent.
fn here(word_ms: i64, now: i64) -> bool {
    (0..=super::chat::local::HERE_MS).contains(&(now - word_ms))
}

/// `clio services run-due`: starts the looks whose time came, and never waits for them.
pub fn run_due(d: &Dirs, now: i64) -> Vec<String> {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return vec![format!("watch: {e}")],
    };
    run_due_with(d, now, &|source| {
        let tool = super::outside::tool().ok_or(super::outside::MISSING)?;
        let args = ["services", "run-watch", source];
        super::outside::start_detached(&tool, Some(MAX_SECONDS), &exe, &args)
    })
}

fn run_due_with(d: &Dirs, now: i64, start: &dyn Fn(&str) -> Res<()>) -> Vec<String> {
    let mut out = vec![];
    for &(source, every) in SOURCES {
        let started = state(d, source).and_then(|s| {
            // A next time over a day ahead: the clock was set back.
            let due = now >= s.next_ms || s.next_ms - now > DAY_MS;
            // Not on yet: to find where to look tells nothing, so any moment is good for it.
            let ready = if s.on {
                due && good_moment(d, &Config::load(d)?, now)
            } else {
                due && !s.chosen && notion::connection(d).is_some()
            };
            if !ready {
                return Ok(false);
            }
            // Kept before it starts: one that hangs or dies waits its turn too.
            change(d, source, |s| s.next_ms = now + every)?;
            start(source).map(|()| true)
        });
        match started {
            Ok(true) => out.push(format!("watch: {source}: started in a process of its own")),
            Ok(false) => {}
            Err(e) => out.push(format!("watch: {source}: {e}")),
        }
    }
    out
}

// ---- one look --------------------------------------------------------------------------------

/// `clio services run-watch <source>`: one look, only at a good moment and one at a time; the first
/// one finds where to look. With the vault closed or its connection off there is nothing to look
/// with, and it is no failure.
pub fn run(d: &Dirs, source: &str) -> Res<String> {
    if !SOURCES.iter().any(|(s, _)| *s == source) {
        return Err(tr!(
            "clio services run-watch: no conozco {source:?}",
            "clio services run-watch: unknown {source:?}"
        ));
    }
    // Before it reads what was seen: another look may be about to change it.
    mkdir_private(&dir(d))?;
    let lock = dir(d).join("run.lock");
    let held = std::fs::File::create(&lock).map_err(|e| io_err(&lock, &e))?;
    if !super::lock_now(&held) {
        return Ok(format!("{source}: a look is still going"));
    }
    let now = now_ms();
    let mut s = state(d, source)?;
    let server = if notion::usable(d, &s.server) {
        Some(s.server.clone())
    } else if s.chosen {
        None
    } else {
        notion::connection(d)
    };
    let wanted = if s.on {
        good_moment(d, &Config::load(d)?, now)
    } else {
        !s.chosen
    };
    let Some(server) = server.filter(|_| wanted && vault::open_now(d).is_ok()) else {
        return Ok(format!("{source}: nothing to look at now"));
    };
    let mut ask = notion::open(d, &server);
    if !s.chosen && (server != s.server || now - s.found_ms >= DAY_MS) {
        let found = match &mut ask {
            Ok(ask) => notion::find(d, ask, &server, &s, now),
            Err(e) => Err(e.clone()),
        };
        match find(d, source, &server, &s, now, found)? {
            Ok(Some(new)) => s = new,
            Ok(None) => return Ok(format!("{source}: nothing to look at yet")),
            Err(e) => ask = Err(e),
        }
    }
    let clean = cleaner(d);
    match ask {
        Ok(mut ask) => look(d, source, &s, now, &clean, &mut |p| {
            notion::found(&mut ask, &s.person, p)
        }),
        Err(e) => look(d, source, &s, now, &clean, &mut |_| Err(e.clone())),
    }
}

/// Keeps what came of looking for where to look (`found`; `None`: nothing certain), and says what
/// to look at now: nothing when it is still off, and a failure of one that is on is its look's.
fn find(
    d: &Dirs,
    source: &str,
    server: &str,
    s: &State,
    now: i64,
    found: Result<Option<State>, Fail>,
) -> Res<Result<Option<State>, Fail>> {
    let found = match found {
        Err(e) if s.on => return Ok(Err(e)),
        Err(e) => {
            m::log_event(&mcp_servers::root(d), server, "watch", "failed", &e.why);
            change(d, source, |k| {
                k.fails = k.fails.saturating_add(1);
                k.next_ms = now + e.wait_ms.max(wait_after(k.fails));
            })?;
            return Ok(Ok(None));
        }
        Ok(found) => found,
    };
    change(d, source, |k| {
        // They turned it off, or chose, meanwhile.
        if k.chosen {
            return Ok(None);
        }
        match found {
            Some(new) => *k = new,
            // Asked again tomorrow; one that is on goes on where it was.
            None => {
                k.found_ms = now;
                if !k.on {
                    k.next_ms = now + DAY_MS;
                }
            }
        }
        Ok(k.on.then(|| k.clone()))
    })
}

/// Something of the person's that a source has: which, its title, and who changed it last.
struct Item {
    id: String,
    title: String,
    by: String,
}

/// Why a source did not answer: its words, for its connection's log only; its status; and how long
/// it asks to be left alone.
#[derive(Debug, Default, Clone)]
struct Fail {
    why: String,
    status: u64,
    wait_ms: i64,
}

impl From<String> for Fail {
    fn from(why: String) -> Self {
        Self {
            why,
            ..Self::default()
        }
    }
}

/// Text from outside with nothing of a terminal's, nothing hidden and nothing secret-shaped, on
/// one line; `None`: the vault cannot say.
type Clean<'a> = dyn Fn(&str) -> Option<String> + 'a;

fn cleaner(d: &Dirs) -> impl Fn(&str) -> Option<String> {
    let gateway = vault::gateway_socket(d)
        .ok()
        .map(|s| clio_vault::VaultClient::new(&s).with_timeout(std::time::Duration::from_secs(2)));
    move |t: &str| {
        let t = gateway.as_ref()?.scrub(&clio_toolhost::sanitize(t)).ok()?;
        Some(super::tui::sanitize::line(&t))
    }
}

/// One look of `source`, kept as `s` when it began: what each place has (`found`) against what was
/// seen, one notice for all that is new, and what is kept for the next.
fn look(
    d: &Dirs,
    source: &str,
    s: &State,
    now: i64,
    clean: &Clean<'_>,
    found: &mut dyn FnMut(&Place) -> Result<Vec<Item>, Fail>,
) -> Res<String> {
    let mut read: Vec<Option<Vec<Item>>> = vec![];
    let mut fail = None;
    for p in &s.places {
        match found(p) {
            Ok(items) => read.push(Some(items)),
            // One place that cannot be read does not silence the others.
            Err(e) => {
                read.push(None);
                let wait = e.wait_ms > 0;
                fail = Some(e);
                if wait {
                    break;
                }
            }
        }
    }
    let mut known: BTreeSet<&str> = (s.places.iter())
        .flat_map(|p| p.seen.iter().map(String::as_str))
        .collect();
    let mut titles = vec![];
    for i in read.iter().flatten().flatten() {
        if !known.insert(&i.id) || s.own.contains(&i.by) {
            continue;
        }
        let Some(title) = clean(&i.title) else {
            return Ok(format!("{source}: the vault closed meanwhile"));
        };
        titles.push(title);
    }
    let web = d.data.join("web");
    let tell = |text: String| clio_toolhost::notify::alert(&web, MAIN, &text);
    // Told, then kept: one cut in between is told twice at most, and never lost.
    if !titles.is_empty() {
        tell(notion::news(&titles))?;
    }
    // Three in a row at least: one failure on a Friday and one on Monday are no day of them.
    let late = fail.is_some()
        && !s.told
        && s.fails >= 2
        && s.failing_ms.is_some_and(|f| now - f >= DAY_MS);
    if late {
        tell(notion::unread())?;
    }
    let root = mcp_servers::root(d);
    match &fail {
        Some(e) => m::log_event(&root, &s.server, "watch", "failed", &e.why),
        None if s.fails > 0 => m::log_event(&root, &s.server, "watch", "ok", ""),
        None => {}
    }
    change(d, source, |k| {
        // They chose again, or turned it off, while it looked.
        if !k.on || !k.same_choice(s) {
            return;
        }
        for (p, items) in k.places.iter_mut().zip(&read) {
            if let Some(items) = items {
                p.since_ms = now;
                p.seen.extend(items.iter().map(|i| i.id.clone()));
            }
        }
        match &fail {
            None => (k.fails, k.failing_ms, k.told) = (0, None, false),
            Some(e) => {
                k.fails = k.fails.saturating_add(1);
                k.failing_ms.get_or_insert(now);
                k.told |= late;
                k.next_ms = now + e.wait_ms.max(wait_after(k.fails));
            }
        }
    })?;
    Ok(format!("{source}: {} new", titles.len()))
}

/// How long after `fails` failures in a row it is looked at again: 5, 10, 20, 40 and 60 minutes.
fn wait_after(fails: u32) -> i64 {
    ((5 * MIN_MS) << fails.saturating_sub(1).min(4)).min(60 * MIN_MS)
}
