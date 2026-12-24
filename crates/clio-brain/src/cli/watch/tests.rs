//! When what is new is told, and what a look keeps, with a source made here and fixed times.

use std::cell::{Cell, RefCell};
use std::fs;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::super::services::tests::dirs_in;
use super::*;

/// 2026-07-01, a Wednesday, 00:00 UTC.
const WED: i64 = 1_782_864_000_000;
const HOUR: i64 = 60 * MIN_MS;

/// A Clio whose person works in `work` every day of the week.
pub(super) fn home(work: &str) -> (TempDir, Dirs) {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let mut cfg = Config::default_with(Vec::new());
    cfg.hours.work = work.into();
    cfg.brief.days = "mon-sun".into();
    fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
    (t, d)
}

/// The person's last words in channel `key`.
fn wrote(d: &Dirs, key: &str, at_ms: i64) {
    let dir = d.data.join("web/chat");
    fs::create_dir_all(&dir).unwrap();
    let state = json!({"word_ms": at_ms}).to_string();
    fs::write(dir.join(format!("{key}.json")), state).unwrap();
}

/// The notices left for the page since the last time, in order.
pub(super) fn notices(d: &Dirs) -> Vec<String> {
    let dir = d.data.join("web/push/new");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .map(|r| r.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default();
    files.sort();
    files
        .iter()
        .map(|f| {
            let v: Value = serde_json::from_slice(&fs::read(f).unwrap()).unwrap();
            fs::remove_file(f).unwrap();
            assert_eq!((&v["channel"], &v["alert"]), (&json!(MAIN), &json!(true)));
            v["text"].as_str().unwrap().to_owned()
        })
        .collect()
}

#[test]
fn the_persons_hours_are_any_and_a_night_belongs_to_the_day_it_began() {
    // Days from Wednesday, and the hour, in UTC.
    let at = |day: i64, h: i64, m: i64| WED + day * DAY_MS + h * HOUR + m * MIN_MS;
    let (week, all) = ("mon-fri", "mon-sun");
    for (work, days, now, offset, yes) in [
        ("08:00-18:00", week, at(0, 8, 0), 0, true),
        ("08:00-18:00", week, at(0, 17, 59), 0, true),
        ("08:00-18:00", week, at(0, 7, 59), 0, false),
        ("08:00-18:00", week, at(0, 18, 0), 0, false),
        // The machine's own time counts: 20:00 in UTC is 15:00 five hours west.
        ("08:00-18:00", week, at(0, 20, 0), -5 * 3600, true),
        ("08:00-18:00", week, at(0, 9, 0), -5 * 3600, false),
        // Monday at 01:00 in UTC is still Sunday there.
        ("", week, at(5, 1, 0), -5 * 3600, false),
        // Saturday and Sunday.
        ("08:00-18:00", week, at(3, 10, 0), 0, false),
        ("08:00-18:00", week, at(4, 10, 0), 0, false),
        ("08:00-18:00", week, at(5, 10, 0), 0, true),
        ("08:00-18:00", all, at(3, 10, 0), 0, true),
        // A night: Friday's ends on Saturday, Sunday's never began.
        ("22:00-06:00", week, at(2, 23, 0), 0, true),
        ("22:00-06:00", week, at(3, 5, 59), 0, true),
        ("22:00-06:00", week, at(3, 6, 0), 0, false),
        ("22:00-06:00", week, at(3, 23, 0), 0, false),
        ("22:00-06:00", week, at(5, 2, 0), 0, false),
        ("22:00-06:00", all, at(5, 2, 0), 0, true),
        // No hours: any of those days.
        ("", week, at(0, 3, 0), 0, true),
        ("", week, at(3, 3, 0), 0, false),
        ("", all, at(3, 3, 0), 0, true),
    ] {
        assert_eq!(at_work(work, days, now, offset), yes, "{work} {days} {now}");
    }
}

// Out of their hours they are told while they are here: they wrote ten minutes ago or less, in any
// channel. A chat that cannot be read, or words of the future, do not say they are.
#[test]
fn out_of_hours_only_someone_who_just_wrote_is_told() {
    let (_t, d) = home("00:00-00:00");
    let cfg = Config::load(&d).unwrap();
    let key = clio_toolhost::channels::create(&super::super::channels::dir(&d), "Notes", "", "", 1)
        .unwrap()
        .key;
    let good = |now| good_moment(&d, &cfg, now);
    assert!(!good(WED), "nobody wrote yet");
    wrote(&d, &key, WED);
    assert!(good(WED + 10 * MIN_MS));
    assert!(!good(WED + 10 * MIN_MS + 1));
    assert!(!good(WED - 1));
    let broken = d.data.join(format!("web/chat/{key}.json"));
    fs::remove_file(&broken).unwrap();
    fs::create_dir(&broken).unwrap();
    assert!(!good(WED));
    // Their hours do not need the chat.
    let mut cfg = cfg.clone();
    cfg.hours.work = String::new();
    assert!(good_moment(&d, &cfg, WED));
}

fn place(id: &str, seen: &[&str]) -> Place {
    Place {
        id: id.into(),
        seen: seen.iter().map(|s| (*s).to_owned()).collect(),
        ..Place::default()
    }
}

/// On, looking at bases `a` and `b`; `e1` and `e2` were theirs already.
fn watching(d: &Dirs) {
    let s = State {
        on: true,
        server: "notes".into(),
        person: "me".into(),
        own: vec!["me".into(), "bot".into()],
        places: vec![place("a", &["e1"]), place("b", &["e2"])],
        ..State::default()
    };
    change(d, "notion", |k| *k = s).unwrap();
}

// `run-due` starts a look only once its time came and at a good moment. Out of it nothing is asked
// and its time stays, so the first minute the person is back is the one.
#[test]
fn a_look_waits_for_its_time_and_a_good_moment() {
    let (_t, d) = home("00:00-00:00");
    let started = Cell::new(0);
    let due = |now| {
        run_due_with(&d, now, &|source| {
            assert_eq!(source, "notion");
            started.set(started.get() + 1);
            Ok(())
        });
        started.take()
    };
    let next = || state(&d, "notion").unwrap().next_ms;
    assert_eq!(due(WED), 0);
    assert!(!dir(&d).exists(), "off: nothing is written");
    watching(&d);
    assert_eq!((due(WED), next()), (0, 0));
    wrote(&d, MAIN, WED + HOUR);
    assert_eq!((due(WED + HOUR), next()), (1, WED + HOUR + 5 * MIN_MS));
    assert_eq!(due(WED + HOUR + 4 * MIN_MS), 0);
    assert_eq!(due(WED + HOUR + 5 * MIN_MS), 1);
    // The clock was set back two days: not two days of silence.
    wrote(&d, MAIN, WED - 2 * DAY_MS);
    assert_eq!(due(WED - 2 * DAY_MS), 1);
    // One that cannot start waits its turn as well, and says so.
    wrote(&d, MAIN, WED);
    change(&d, "notion", |s| s.next_ms = 0).unwrap();
    let said = run_due_with(&d, WED, &|_| Err("no scope".into()));
    assert_eq!(said, ["watch: notion: no scope"]);
    assert_eq!(next(), WED + 5 * MIN_MS);
    change(&d, "notion", |s| (s.on, s.next_ms) = (false, 0)).unwrap();
    assert_eq!(due(WED), 0);
}

// Notion connected is enough for the first look, at any hour: it only finds where. Off is off.
#[test]
fn a_connection_begins_to_be_watched_with_nobody_asking() {
    let (_t, d) = home("00:00-00:00");
    let starts = |now| run_due_with(&d, now, &|_| Ok(())).len();
    assert_eq!(starts(WED), 0);
    super::super::mcp_servers::tests::old_notion(&d, "2.0.0");
    assert_eq!(starts(WED), 0, "its tools wait for the person's yes");
    let confirmed = json!({"name": "notion", "package": "", "version": "", "entry": "", "tree": "",
        "integrity": "", "tools": [], "confirmed": true});
    let confirmed: m::State = serde_json::from_value(confirmed).unwrap();
    m::save_state(&mcp_servers::root(&d), &confirmed).unwrap();
    assert_eq!((starts(WED), starts(WED + MIN_MS)), (1, 0));
    assert_eq!(starts(WED + 5 * MIN_MS), 1);
    notion::turn_off(&d).unwrap();
    assert_eq!(starts(WED + HOUR), 0);
    // On again, it waits for a good moment like any other.
    change(&d, "notion", |s| (s.on, s.chosen) = (true, false)).unwrap();
    assert_eq!(starts(WED + HOUR), 0);
}

fn item(id: &str, title: &str, by: &str) -> Item {
    Item {
        id: id.into(),
        title: title.into(),
        by: by.into(),
    }
}

/// One look at `now`, with what each base answers.
fn looked(
    d: &Dirs,
    now: i64,
    found: impl Fn(&str) -> Result<Vec<Item>, Fail>,
) -> (Res<String>, Vec<String>, State) {
    let s = state(d, "notion").unwrap();
    let r = look(d, "notion", &s, now, &|t| Some(t.to_owned()), &mut |p| {
        found(&p.id)
    });
    (r, notices(d), state(d, "notion").unwrap())
}

#[test]
fn what_is_new_is_told_once_and_in_one_notice() {
    let (_t, d) = home("");
    watching(&d);
    // Known already, whatever changed in it.
    let (_, told, s) = looked(&d, WED, |b| {
        Ok(if b == "a" {
            vec![item("e1", "Old", "ana")]
        } else {
            vec![]
        })
    });
    assert_eq!((told.len(), s.places[0].since_ms), (0, WED));
    // Three new ones; one of them in both bases, one the person's own doing, one Clio's.
    let new = |b: &str| {
        Ok(match b {
            "a" => vec![item("n1", "Plan", "ana"), item("n2", "Mine", "me")],
            _ => vec![
                item("n1", "Plan", "ana"),
                item("n3", "Draft", "leo"),
                item("n4", "Hers", "bot"),
            ],
        })
    };
    let (_, told, s) = looked(&d, WED + HOUR, new);
    assert_eq!(told, ["You have 2 new tasks in Notion: “Plan” and “Draft”"]);
    assert_eq!((s.places[0].seen.len(), s.places[1].seen.len()), (3, 4));
    assert!(looked(&d, WED + 2 * HOUR, new).1.is_empty());
}

// Told, then kept: a look cut in between tells it again, and one that cannot tell keeps nothing.
#[test]
fn what_is_new_is_never_lost() {
    let (_t, d) = home("");
    watching(&d);
    let new = |_: &str| Ok(vec![item("n1", "Plan", "ana")]);
    let before = state(&d, "notion").unwrap();
    fs::create_dir_all(d.data.join("web")).unwrap();
    fs::write(d.data.join("web/push"), "").unwrap();
    let (r, _, s) = looked(&d, WED, new);
    assert!(r.is_err() && s == before);
    fs::remove_file(d.data.join("web/push")).unwrap();
    assert_eq!(looked(&d, WED, new).1.len(), 1);
    change(&d, "notion", |k| *k = before.clone()).unwrap();
    assert_eq!(looked(&d, WED, new).1.len(), 1);
    assert!(looked(&d, WED, new).1.is_empty());

    // The vault cannot clean a title: nothing is told nor kept, and it is no failure.
    change(&d, "notion", |k| *k = before.clone()).unwrap();
    look(&d, "notion", &before, WED, &|_| None, &mut |_| new("")).unwrap();
    assert!(notices(&d).is_empty() && state(&d, "notion").unwrap() == before);

    // Turned off, or chosen again, while it looked: what it found is not kept in the new choice.
    let other = State {
        places: vec![place("c", &[])],
        ..before.clone()
    };
    for now_kept in [
        State {
            on: false,
            ..before.clone()
        },
        other,
    ] {
        change(&d, "notion", |k| *k = now_kept.clone()).unwrap();
        look(&d, "notion", &before, WED, &|t| Some(t.into()), &mut |_| {
            new("")
        })
        .unwrap();
        assert_eq!(state(&d, "notion").unwrap(), now_kept);
    }
}

#[test]
fn a_source_that_fails_is_left_alone_longer_and_told_once_after_a_day() {
    let (_t, d) = home("");
    watching(&d);
    let down = |_: &str| Err("no connection".to_owned().into());
    let mut now = WED;
    for minutes in [5, 10, 20, 40, 60, 60] {
        let (_, told, s) = looked(&d, now, down);
        assert_eq!((told.len(), s.next_ms - now), (0, minutes * MIN_MS));
        assert_eq!((s.failing_ms, s.places[0].since_ms), (Some(WED), 0));
        now = s.next_ms;
    }
    assert!(looked(&d, WED + DAY_MS - 1, down).1.is_empty());
    let (_, told, _) = looked(&d, WED + DAY_MS, down);
    assert_eq!(told.len(), 1);
    assert!(told[0].starts_with("For over a day"), "{told:?}");
    assert!(looked(&d, WED + 2 * DAY_MS, down).1.is_empty());
    let log = |n: usize| {
        let e = m::events(&mcp_servers::root(&d), "notes");
        let e = &e[e.len() - n];
        (e.what.clone(), e.outcome.clone(), e.why.clone())
    };
    assert_eq!(
        log(1),
        ("watch".into(), "failed".into(), "no connection".into())
    );

    // It answers again: the failures are forgotten, and its log says it works.
    let (_, _, s) = looked(&d, WED + 3 * DAY_MS, |_| Ok(vec![]));
    assert_eq!((s.fails, s.failing_ms, s.told), (0, None, false));
    assert_eq!(log(1).1, "ok");
}

// Nothing is looked at from Friday's evening to Monday: a failure at each end is two, not a day of
// them. A third one is told.
#[test]
fn two_failures_with_a_weekend_between_are_not_told() {
    let (_t, d) = home("");
    watching(&d);
    let down = |_: &str| Err("no connection".to_owned().into());
    let monday = WED + 3 * DAY_MS;
    assert!(looked(&d, WED, down).1.is_empty());
    assert!(looked(&d, monday, down).1.is_empty());
    assert_eq!(looked(&d, monday + 10 * MIN_MS, down).1.len(), 1);
}

#[test]
fn a_base_that_fails_does_not_silence_the_others_and_a_wait_asked_for_is_kept() {
    let (_t, d) = home("");
    watching(&d);
    let (_, told, s) = looked(&d, WED, |b| match b {
        "a" => Err("gone".to_owned().into()),
        _ => Ok(vec![item("n1", "", "ana")]),
    });
    assert_eq!(told, ["You have a new task in Notion, untitled"]);
    assert_eq!((s.places[0].since_ms, s.places[1].since_ms), (0, WED));
    assert_eq!(s.fails, 1);

    // Too many questions: the next base is not asked, and not before what it says.
    let asked = RefCell::new(vec![]);
    let (_, _, s) = looked(&d, WED + HOUR, |b| {
        asked.borrow_mut().push(b.to_owned());
        Err(Fail {
            wait_ms: 90 * MIN_MS,
            ..Fail::default()
        })
    });
    assert_eq!(asked.take(), ["a"]);
    assert_eq!(s.next_ms, WED + HOUR + 90 * MIN_MS);
}

/// What Clio finds by herself in base `a`, with `e1` theirs already.
fn found_by_her(now: i64) -> State {
    State {
        on: true,
        found_ms: now,
        server: "notes".into(),
        person: "me".into(),
        places: vec![place("a", &["e1"])],
        ..State::default()
    }
}

// Nobody turned it on: she finds it, waits a day when it is in doubt and less when it failed; and
// off, or a place they chose, is never touched, not even when they said so while she looked.
#[test]
fn what_the_person_decided_stays() {
    let (_t, d) = home("");
    let none = State::default();
    let kept = || state(&d, "notion").unwrap();
    let find = |s: &State, found| super::find(&d, "notion", "notes", s, WED, found).unwrap();

    assert!(matches!(find(&none, Ok(None)), Ok(None)));
    assert_eq!((kept().on, kept().next_ms), (false, WED + DAY_MS));
    let down = || Err("no connection".to_owned().into());
    assert!(matches!(find(&none, down()), Ok(None)));
    assert_eq!((kept().fails, kept().next_ms), (1, WED + 5 * MIN_MS));
    assert!(notices(&d).is_empty());
    let new = found_by_her(WED);
    assert_eq!(
        find(&none, Ok(Some(new.clone()))).unwrap(),
        Some(new.clone())
    );
    assert_eq!(kept(), new);

    // On: a doubt changes nothing until tomorrow, and a failure is its look's to count.
    assert!(find(&new, down()).is_err());
    assert_eq!(kept(), new);
    let on = find(&new, Ok(None)).unwrap().unwrap();
    assert_eq!((on.found_ms, on.places), (WED, new.places.clone()));

    for on in [false, true] {
        let theirs = State {
            on,
            chosen: true,
            places: vec![place("mine", &[])],
            ..new.clone()
        };
        change(&d, "notion", |k| *k = theirs.clone()).unwrap();
        for found in [Ok(Some(new.clone())), Ok(None)] {
            assert_eq!(find(&new, found).unwrap(), None);
            assert_eq!(kept(), theirs);
        }
    }
}

// With the vault closed or its connection off nothing is looked at, and it counts as no failure.
#[test]
fn with_nothing_to_look_with_there_is_no_failure() {
    let (_t, d) = home("");
    assert!(run(&d, "mail").is_err());
    watching(&d);
    let before = state(&d, "notion").unwrap();
    assert_eq!(run(&d, "notion").unwrap(), "notion: nothing to look at now");
    assert_eq!(state(&d, "notion").unwrap(), before);
    assert!(notices(&d).is_empty());
}
