//! What the panel shows, read from disk off the drawing: today's spend, the services, the next
//! round, the wakes, the away run, the suggestions. Each source is read on its own: one that
//! cannot be read leaves its own field empty and the others stay.
//!
//! Text that did not come from Clio (wake names, conversation titles, service names, suggestion
//! titles) is kept raw here: the drawing cleans it (`sanitize::line`) and cuts it to the width.

use clio_toolhost::suggest;
use clio_toolhost::wakes::{self, WakeState};

use super::super::home::Dirs;
use super::super::round::hhmm;
use super::super::{away, pi, round, services, suggestions};

/// The panel's data at `at_ms`. Times are local `HH:MM`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))] // its reader is Task 3's drawing
pub struct PanelData {
    pub day_cost_micro_usd: u64,
    pub day_steps: u64,
    /// (name, next run).
    pub services: Vec<(String, String)>,
    pub round_next: Option<String>,
    /// Waiting ones, soonest first: (name, when, title of its conversation).
    pub wakes: Vec<(String, String, String)>,
    /// The away run working now: (why, since).
    pub away: Option<(String, String)>,
    /// Open ones: (number, title).
    pub suggestions: Vec<(u32, String)>,
    pub at_ms: i64,
}

#[cfg_attr(not(test), allow(dead_code))] // its caller is Task 2's worker
pub fn load(d: &Dirs, now_ms: i64) -> PanelData {
    let (day_cost_micro_usd, day_steps) = clio_brain::control::today(&d.day_file(), now_ms);
    let mut waiting: Vec<_> = wakes::list(&away::wakes_dir(d))
        .into_iter()
        .filter(|w| w.state == WakeState::Waiting)
        .collect();
    waiting.sort_by_key(|w| w.at_ms);
    // The sessions are listed once, and only when a wake needs a title.
    let titles = if waiting.is_empty() {
        vec![]
    } else {
        clio_brain::pi::sessions::list_sessions(&pi::paths(d).sessions_dir()).sessions
    };
    let wakes = waiting
        .into_iter()
        .map(|w| {
            let title = titles
                .iter()
                .find(|s| s.id == w.run)
                .map_or(w.run, |s| s.title.clone());
            (w.name, hhmm(w.at_ms), title)
        })
        .collect();
    PanelData {
        day_cost_micro_usd,
        day_steps,
        services: services::next_runs(d, now_ms)
            .into_iter()
            .map(|(n, at)| (n, hhmm(at)))
            .collect(),
        round_next: round::next_ms(d, now_ms).map(hhmm),
        wakes,
        away: away::working_now(d).map(|(why, since)| (why, hhmm(since))),
        suggestions: suggest::open(&suggestions::file(d), now_ms)
            .into_iter()
            .map(|s| (s.id, s.title))
            .collect(),
        at_ms: now_ms,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use clio_toolhost::suggest::{self, Suggestion};
    use clio_toolhost::wakes::{self, Wake, WakeState};
    use serde_json::json;

    use super::*;
    use crate::cli::services::tests::{approve, dirs_in, manifest};
    use crate::cli::{away, suggestions, turn_mark};

    const NOW: i64 = 1_800_000_000_000;
    const MIN: i64 = 60_000;

    fn hhmm(ms: i64) -> String {
        crate::cli::round::hhmm(ms)
    }

    fn wake(d: &Dirs, name: &str, run: &str, at_ms: i64) -> Wake {
        let w = Wake {
            id: String::new(),
            name: name.into(),
            run: run.into(),
            session: run.into(),
            at_ms,
            until_ms: None,
            note: "n".into(),
            created_ms: 0,
            chain: 0,
            state: WakeState::Waiting,
        };
        wakes::set(&away::wakes_dir(d), w, NOW).unwrap()
    }

    /// A conversation of Pi with this name.
    fn session(d: &Dirs, id: &str, name: &str) {
        let dir = crate::cli::pi::paths(d).sessions_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{id}.jsonl")),
            format!(
                "{}\n{}\n",
                json!({"type": "session", "id": id, "cwd": "/"}),
                json!({"type": "session_info", "name": name})
            ),
        )
        .unwrap();
    }

    fn suggest_one(d: &Dirs, title: &str) {
        let s = Suggestion {
            id: 0,
            title: title.into(),
            why: "w".into(),
            prompt: "p".into(),
            at_ms: NOW,
            run: "r1".into(),
            hidden_ms: None,
            started_ms: None,
        };
        suggest::add(&suggestions::file(d), s, NOW).unwrap();
    }

    fn running(d: &Dirs, pid: u32, start: u64) {
        let dir = d.data.join("away");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("running.json"),
            json!({"run": "r1", "why": "wake w3", "pid": pid, "pid_start": start,
                "started_ms": NOW - 5 * MIN})
            .to_string(),
        )
        .unwrap();
    }

    fn me_running(d: &Dirs) {
        let pid = std::process::id();
        running(d, pid, turn_mark::pid_start(pid).unwrap());
    }

    fn spent_today(d: &Dirs) {
        std::fs::create_dir_all(d.day_file().parent().unwrap()).unwrap();
        let day = NOW.div_euclid(86_400_000);
        std::fs::write(
            d.day_file(),
            format!(r#"{{"max_cost_micro":0,"day":{day},"spent_micro":1250000,"steps":37}}"#),
        )
        .unwrap();
    }

    #[test]
    fn nothing_on_disk_is_an_empty_panel() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        assert_eq!(
            load(&d, NOW),
            PanelData {
                at_ms: NOW,
                ..PanelData::default()
            }
        );
    }

    #[test]
    fn load_reads_each_source() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        spent_today(&d);
        session(&d, "r1", "the build");
        wake(&d, "check-build", "r1", NOW + 90 * MIN);
        suggest_one(&d, "Tidy the notes");
        me_running(&d);
        approve(&d, &manifest("hourly", "true"), &[]);
        let p = load(&d, NOW);
        assert_eq!((p.day_cost_micro_usd, p.day_steps), (1_250_000, 37));
        assert_eq!(
            p.wakes,
            [(
                "check-build".into(),
                hhmm(NOW + 90 * MIN),
                "the build".into()
            )]
        );
        assert_eq!(p.suggestions, [(1, "Tidy the notes".to_owned())]);
        assert_eq!(p.away, Some(("wake w3".into(), hhmm(NOW - 5 * MIN))));
        assert_eq!(p.services, [("hourly".into(), hhmm(NOW))]);
        assert_eq!(p.at_ms, NOW);
    }

    #[test]
    fn the_round_is_there_when_rounds_are_on() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        // No config: nothing is read from one, no round is told.
        assert_eq!(load(&d, NOW).round_next, None);
        let mut cfg = crate::cli::home::Config::default_with(vec!["pi".into()]);
        cfg.round.every_hours = 8;
        cfg.round.quiet = String::new();
        std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(load(&d, NOW).round_next, Some(hhmm(NOW)));
    }

    #[test]
    fn a_broken_file_empties_only_its_own_section() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        wake(&d, "check-build", "r1", NOW + 90 * MIN);
        suggest_one(&d, "Tidy the notes");
        spent_today(&d);
        std::fs::write(suggestions::file(&d), "}{ not json").unwrap();
        let p = load(&d, NOW);
        assert!(p.suggestions.is_empty());
        assert_eq!(p.wakes.len(), 1);
        assert_eq!(p.day_steps, 37);
    }

    #[test]
    fn a_half_written_or_empty_running_file_shows_no_away_run_and_nothing_else_goes() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        wake(&d, "check-build", "r1", NOW + 90 * MIN);
        suggest_one(&d, "Tidy the notes");
        let file = d.data.join("away").join("running.json");
        for text in ["", r#"{"run":"r1","why":"wa"#, "[]"] {
            std::fs::create_dir_all(d.data.join("away")).unwrap();
            std::fs::write(&file, text).unwrap();
            let p = load(&d, NOW);
            assert_eq!(p.away, None, "{text:?}");
            assert_eq!((p.wakes.len(), p.suggestions.len()), (1, 1), "{text:?}");
        }
        // A run whose process is gone (a crash left the file): not shown as working.
        running(&d, std::process::id(), 1);
        assert_eq!(load(&d, NOW).away, None);
    }

    #[test]
    fn a_broken_wake_file_leaves_out_that_wake_only() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        wake(&d, "first", "r1", NOW + 10 * MIN);
        wake(&d, "second", "r1", NOW + 20 * MIN);
        std::fs::write(away::wakes_dir(&d).join("w1.json"), "{\"id\":\"w1\",").unwrap();
        suggest_one(&d, "Tidy the notes");
        let p = load(&d, NOW);
        let names: Vec<_> = p.wakes.iter().map(|w| w.0.as_str()).collect();
        assert_eq!(names, ["second"]);
        assert_eq!(p.suggestions.len(), 1);
    }

    #[test]
    fn wakes_come_soonest_first_and_only_those_waiting() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        session(&d, "r1", "the build");
        let late = wake(&d, "late", "r1", NOW + 300 * MIN);
        let soon = wake(&d, "soon", "r2", NOW + 5 * MIN);
        let mid = wake(&d, "mid", "r1", NOW + 60 * MIN);
        let gone = wake(&d, "cancelled", "r1", NOW + 2 * MIN);
        let fired = wake(&d, "fired", "r1", NOW + 3 * MIN);
        wakes::cancel(&away::wakes_dir(&d), &gone.id).unwrap();
        wakes::settle(
            &away::wakes_dir(&d),
            &fired.id,
            WakeState::Fired { at_ms: NOW },
        )
        .unwrap();
        let _ = (late, soon, mid);
        let p = load(&d, NOW);
        let rows: Vec<_> = p
            .wakes
            .iter()
            .map(|w| (w.0.as_str(), w.2.as_str()))
            .collect();
        // A conversation Pi does not list shows by its id.
        assert_eq!(
            rows,
            [("soon", "r2"), ("mid", "the build"), ("late", "the build")]
        );
    }

    #[test]
    fn outside_text_is_kept_raw_for_the_drawing_to_clean() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        session(&d, "r1", "a title");
        suggest_one(&d, "Tidy \u{1b}[31mthe\u{1b}[0m notes");
        let p = load(&d, NOW);
        assert!(p.suggestions[0].1.contains('\u{1b}'));
    }
}
