use std::cell::{Cell, RefCell};
use std::sync::Mutex;

use serde_json::json;

use super::super::tests::{
    Fake, all_but_read, another_works, bypass, ctx, host_run, list, marked, pi_session, quota,
    read_by, said, sent, unread_text, world,
};
use super::*;
use crate::cli::services::tests::fake_systemd_run;

/// Wednesday 2026-12-23, 07:30 in Bogotá.
const WED: Now = Now {
    ms: 1_798_029_000_000,
    offset: -5 * 3600,
};
const MIN: i64 = 60_000;

fn after(now: Now, min: i64) -> Now {
    Now {
        ms: now.ms + min * MIN,
        ..now
    }
}

fn ok(_: Option<&str>) -> Result<(), String> {
    Ok(())
}

fn channel(d: &Dirs, name: &str, purpose: &str) -> Channel {
    channels::create(&person_channels::dir(d), name, purpose, "", WED.ms).unwrap()
}

/// A conversation of channel `key`, run `run`, as Pi keeps it.
fn conversation(d: &Dirs, key: &str, run: &str) {
    host_run(d, run);
    let meta = d.runs.join(run).join("meta.json");
    let mut m: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&meta).unwrap()).unwrap();
    m["channel"] = json!(key);
    fs::write(&meta, m.to_string()).unwrap();
    pi_session(d, run);
}

fn look(d: &Dirs, tool: &Path, now: Now) -> Vec<String> {
    due_with(d, tool, Path::new("/bin/clio"), now, &ok)
}

/// One turn `why` of `key` that ends as `outcome`: what came of it, and what it carried (`None`: it
/// did not run).
fn turn(
    d: &Dirs,
    key: &str,
    why: &AwayWhy,
    now: Now,
    outcome: Outcome,
) -> (Outcome, Option<(String, u8)>) {
    let given = RefCell::new(None);
    let o = one(d, key, why, now, &ok, &|data, chain, _| {
        *given.borrow_mut() = Some((data.to_owned(), chain));
        Ok(Ran {
            spoke: matches!(outcome, Outcome::Done | Outcome::Left(_)),
            outcome: outcome.clone(),
        })
    })
    .unwrap();
    (o, given.into_inner())
}

/// The first turn of channel `key`.
fn ran(d: &Dirs, key: &str, now: Now, outcome: Outcome) -> (Outcome, Option<(String, u8)>) {
    turn(d, key, &AwayWhy::Start, now, outcome)
}

// S-92: a channel with a purpose that nobody has opened begins by itself, once: of two processes
// that look, one runs it, and it is never due again.
#[test]
fn a_new_channel_begins_once_and_only_once() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let tool = fake_systemd_run(t.path(), true);
    assert!(look(&d, &tool, WED).is_empty(), "no channel yet");
    let dir = person_channels::dir(&d);
    channels::create(
        &dir,
        "Contenido",
        "guiones para YouTube",
        "el canal es de IA",
        1,
    )
    .unwrap();
    another_works(&d);
    assert!(look(&d, &tool, WED).is_empty(), "one run at a time");
    fs::remove_file(root(&d).join(RUNNING)).unwrap();
    let out = look(&d, &tool, WED);
    assert_eq!(out, ["away: started the channel «Contenido»"]);
    let l = sent(&tool);
    assert!(
        l[0].ends_with("-- /bin/clio away run contenido start"),
        "{l:?}"
    );
    // Another process has it.
    let claim = try_lock(&root(&d).join(LOCK)).unwrap().unwrap();
    assert_eq!(
        ran(&d, "contenido", WED, Outcome::Done),
        (Outcome::Busy, None)
    );
    drop(claim);
    // Held by a chat or another run: no try was made, and it is due still.
    assert_eq!(ran(&d, "contenido", WED, Outcome::Busy).0, Outcome::Busy);
    let (o, given) = ran(&d, "contenido", WED, Outcome::Done);
    let (data, chain) = given.unwrap();
    assert_eq!((o, chain), (Outcome::Done, 0));
    assert!(data.contains("purpose: guiones para YouTube"), "{data}");
    assert!(
        data.contains("left by principal: el canal es de IA"),
        "{data}"
    );
    for now in [WED, after(WED, 60), after(WED, 24 * 60)] {
        let (o, given) = ran(&d, "contenido", now, Outcome::Done);
        assert_eq!((o, given), (Outcome::NotRun(NOT_DUE.into()), None));
        let said = look(&d, &tool, now).concat();
        assert!(!said.contains("started the channel"), "{said}");
    }
    // Deleted and made again, it is another channel.
    channels::remove(&dir, "contenido").unwrap();
    channel(&d, "Contenido", "otro propósito");
    assert_eq!(look(&d, &tool, WED).len(), 1);
}

// S-92: with no purpose nothing begins, nor in an archived channel; and never one the person
// opened first, is opening, or left words in.
#[test]
fn a_channel_the_person_opened_or_with_no_purpose_never_begins() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let tool = fake_systemd_run(t.path(), true);
    let dir = person_channels::dir(&d);
    channel(&d, "vacio", "");
    channel(&d, "viejo", "algo de antes");
    channels::archive(&dir, "viejo", true).unwrap();
    assert!(look(&d, &tool, WED).is_empty());
    // The person's words wait in it: they go first.
    channel(&d, "casa", "la mudanza");
    chat::queue(&d, "casa", "hola", "c1").unwrap();
    assert!(look(&d, &tool, WED).is_empty());
    chat::take(&d, "casa").unwrap().unwrap();
    // `take` dates them with the real clock: they wrote on the test's day.
    word(&d, "casa", WED);
    // The terminal is opening it: held, with no Pi file yet.
    conversation(&d, "casa", "r2");
    let file = super::super::super::pi::paths(&d)
        .sessions_dir()
        .join("r2.jsonl");
    let text = fs::read_to_string(&file).unwrap();
    fs::remove_file(&file).unwrap();
    let held = try_lock(&d.runs.join("r2/session.lock")).unwrap().unwrap();
    assert!(look(&d, &tool, WED).is_empty());
    drop(held);
    assert_eq!(look(&d, &tool, WED).len(), 1, "they left with no word");
    // They wrote first: never, even once that session is gone.
    fs::write(&file, text).unwrap();
    assert!(look(&d, &tool, WED).is_empty());
    fs::remove_file(&file).unwrap();
    assert!(look(&d, &tool, WED).is_empty());
    assert_eq!(ran(&d, "casa", WED, Outcome::Done).1, None);
}

// S-92: a start that did not run is tried 5 times at most, each after a longer wait, and leaves what
// principal wrote for the channel's first session; one whose data the judge flagged is tried once.
#[test]
fn a_start_that_fails_is_tried_five_times() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let dir = person_channels::dir(&d);
    channels::create(&dir, "casa", "la mudanza", "busca camión", 1).unwrap();
    let no = || Outcome::NotRun("x".into());
    let try_at = |min: i64| {
        let o = one(
            &d,
            "casa",
            &AwayWhy::Start,
            after(WED, min),
            &ok,
            &|_, _, _| {
                // Its session took them as it opened.
                channels::take_notes(&dir, "casa");
                Ok(Ran {
                    outcome: no(),
                    spoke: false,
                })
            },
        );
        o.unwrap()
    };
    assert_eq!(try_at(0), no());
    let notes = || channels::get(&dir, "casa").unwrap().notes;
    assert_eq!(notes(), ["busca camión"]);
    let mut at = 0;
    for wait in [1, 10, 60, 4 * 60] {
        at += wait;
        assert_eq!(try_at(at - 1), Outcome::NotRun(NOT_DUE.into()), "early");
        assert_eq!(try_at(at), no());
    }
    assert_eq!(try_at(48 * 60), Outcome::NotRun(NOT_DUE.into()));
    assert_eq!(notes(), ["busca camión"]);
    // A run that dies in the middle counts too.
    channel(&d, "luz", "las facturas");
    let died = one(&d, "luz", &AwayWhy::Start, WED, &ok, &|_, _, _| {
        Err("x".into())
    });
    assert!(died.is_err());
    assert_eq!(
        own(&kept(&d), &channels::get(&dir, "luz").unwrap()).tries,
        1
    );
    // The judge was silent for its data: again. It flagged it: never.
    assert!(ran(&d, "luz", after(WED, 20), no()).1.is_some());
    assert!(ran(&d, "luz", after(WED, 40), no()).1.is_some());
    channel(&d, "agua", "las facturas");
    let held = Outcome::Withheld("x".into());
    assert!(ran(&d, "agua", WED, held.clone()).1.is_some());
    assert_eq!(ran(&d, "agua", after(WED, 20), held).1, None);
}

/// A channel's first turn, cut as `outcome` before Clio said a word, in run `run`.
fn cut_mute(d: &Dirs, key: &str, run: &str, now: Now, outcome: Outcome) -> bool {
    let went = Cell::new(false);
    let o = one(d, key, &AwayWhy::Start, now, &ok, &|_, _, _| {
        went.set(true);
        conversation(d, key, run);
        Ok(Ran {
            outcome: outcome.clone(),
            spoke: false,
        })
    });
    o.unwrap();
    went.get()
}

/// A message of `role` in run `run`'s Pi file.
fn message(d: &Dirs, run: &str, role: &str, text: &str) {
    let file = super::super::super::pi::paths(d)
        .sessions_dir()
        .join(format!("{run}.jsonl"));
    let before = fs::read_to_string(&file).unwrap();
    // Each one after the one before it; the first line is the file's header.
    let n = before.lines().count();
    let parent = (n > 1).then(|| format!("m{}", n - 1));
    let l = json!({"type": "message", "id": format!("m{n}"), "parentId": parent,
        "message": {"role": role, "content": [{"type": "text", "text": text}]}});
    fs::write(&file, format!("{before}{l}\n")).unwrap();
}

// S-92: a first turn cut before Clio said a word (the judge was silent or flagged what she read, her
// time, a restart, a failure) is owed still: it goes on in the conversation that is there already,
// each try later than the one before and five at most, and is no turn the person did not answer. One
// the person stopped, or that hit a limit of theirs, waits for them.
#[test]
fn a_first_turn_cut_with_nothing_said_is_tried_again() {
    for why in [
        READ_UNREAD,
        READ_FLAGGED,
        "her time was up (away.max_seconds: 3600)",
        SIGNAL,
        "it failed: Pi exited",
    ] {
        let t = tempfile::tempdir().unwrap();
        let d = world(t.path());
        let c = channel(&d, "casa", "la mudanza");
        let cut = || Outcome::Stopped(why.into());
        assert!(cut_mute(&d, "casa", "r2", WED, cut()), "{why}");
        let mut at = 0;
        for wait in [1, 10, 60, 4 * 60] {
            at += wait;
            let early = after(WED, at - 1);
            assert!(!cut_mute(&d, "casa", "r2", early, cut()), "{why}: early");
            assert_eq!(own(&kept(&d), &c).silent, 0, "{why}");
            assert!(cut_mute(&d, "casa", "r2", after(WED, at), cut()), "{why}");
        }
        for min in [at + 24 * 60, at + 48 * 60] {
            let late = after(WED, min);
            assert!(!cut_mute(&d, "casa", "r2", late, cut()), "{why}: for ever");
        }
        assert!(own(&kept(&d), &c).settled);
    }
    for why in ["you stopped her (the page)", "a limit cut her turn: steps"] {
        let t = tempfile::tempdir().unwrap();
        let d = world(t.path());
        channel(&d, "casa", "la mudanza");
        let cut = || Outcome::Stopped(why.into());
        assert!(cut_mute(&d, "casa", "r2", WED, cut()), "{why}");
        assert!(!cut_mute(&d, "casa", "r2", after(WED, 60), cut()), "{why}");
    }
    // It speaks at last: begun, as any.
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let c = channel(&d, "casa", "la mudanza");
    let cut = Outcome::Stopped(READ_UNREAD.into());
    assert!(cut_mute(&d, "casa", "r2", WED, cut.clone()));
    // Words of hers on the way are no first turn.
    message(&d, "r2", "assistant", "Voy a buscar");
    assert!(ran(&d, "casa", after(WED, 1), Outcome::Done).1.is_some());
    let o = own(&kept(&d), &c);
    assert!(o.settled && o.silent == 1, "{o:?}");
    assert_eq!(ran(&d, "casa", after(WED, 60), Outcome::Done).1, None);
    // The person wrote there first: it is theirs.
    channel(&d, "luz", "las facturas");
    assert!(cut_mute(&d, "luz", "r3", WED, cut));
    word(&d, "luz", after(WED, 2));
    assert_eq!(ran(&d, "luz", after(WED, 60), Outcome::Done).1, None);
}

// S-92: a channel an earlier Clio took for begun, where neither she nor the person said a word, begins
// that same day with nobody's hand on its state; one where somebody spoke never does.
#[test]
fn a_channel_left_mute_begins_again() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let tool = fake_systemd_run(t.path(), true);
    let c = channel(&d, "Contenido", "guiones");
    // As that Clio wrote it (no `settled`), an hour before.
    let at = WED.ms - 60 * MIN;
    let state = json!({"contenido": {"of": c.created_ms, "begun": true, "day": WED.day(),
        "done": true, "tries": 0, "tried_ms": at, "clean": false, "last_ms": at, "silent": 1,
        "told": false, "warned": 0}});
    let put = || fs::write(root(&d).join(STATE), state.to_string()).unwrap();
    fs::create_dir_all(root(&d)).unwrap();
    conversation(&d, "contenido", "r2");
    // Her own request, what a tool answered and the turn's cut are nobody's words.
    let pre = clio_brain::pi::preprompt::PrePrompt::time_only();
    pre.reviewed(START_ASK);
    let asked = pre.prepare("", "2026-12-23 06:30 -05:00").text;
    message(&d, "r2", "user", &asked);
    message(&d, "r2", "toolResult", "49 KB");
    message(&d, "r2", "assistant", "");
    for (role, words) in [("", ""), ("assistant", "Hola"), ("user", "hola")] {
        put();
        let file = super::super::super::pi::paths(&d)
            .sessions_dir()
            .join("r2.jsonl");
        let before = fs::read_to_string(&file).unwrap();
        if !role.is_empty() {
            message(&d, "r2", role, words);
        }
        let started = look(&d, &tool, WED).concat();
        assert_eq!(
            started.contains("started the channel «Contenido»"),
            role.is_empty(),
            "{role}: {started}"
        );
        assert_eq!(own(&kept(&d), &c).settled, !role.is_empty(), "{role}");
        fs::write(&file, before).unwrap();
    }
    put();
    // A restart cut that turn: it goes on, bypass or not.
    turn_mark::write(&d.runs.join("r2"), "clio", &Default::default(), None).unwrap();
    let mut m = turn_mark::read(&d.runs.join("r2")).unwrap();
    m.boot = Some("another-boot".into());
    let file = d.runs.join("r2/turn.json");
    fs::write(&file, serde_json::to_vec(&m).unwrap()).unwrap();
    assert!(!free(&d, "contenido", &ok), "held as any cut turn");
    assert!(ran(&d, "contenido", WED, Outcome::Done).1.is_some());
}

// S-92: the turns of each day are owed too when something from outside cut them with nothing said:
// tried again that day; and none counts as one the person did not answer.
#[test]
fn a_daily_turn_cut_with_nothing_said_is_tried_again() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let c = channel(&d, "casa", "la mudanza");
    conversation(&d, "casa", "r2");
    pi_session(&d, "r1");
    let cut = |key: &str, why: AwayWhy, now: Now, how: &str| {
        let went = Cell::new(false);
        one(&d, key, &why, now, &ok, &|_, _, _| {
            went.set(true);
            Ok(Ran {
                outcome: Outcome::Stopped(how.into()),
                spoke: false,
            })
        })
        .unwrap();
        went.get()
    };
    let further = |now, how: &str| cut("casa", AwayWhy::Further, now, how);
    assert!(further(clock(0, 7, 30), READ_UNREAD));
    assert!(!further(clock(0, 7, 30), READ_UNREAD), "at once");
    assert!(further(clock(0, 7, 31), READ_FLAGGED));
    assert_eq!(own(&kept(&d), &c).silent, 0);
    assert!(further(clock(0, 7, 41), "a limit cut her turn: steps"));
    assert!(!further(clock(0, 7, 59), READ_UNREAD), "that day is over");
    let brief = |now, how: &str| cut(MAIN, AwayWhy::Brief, now, how);
    assert!(brief(clock(0, 8, 0), READ_UNREAD));
    assert!(brief(clock(0, 8, 1), "you stopped her (the page)"));
    assert!(!brief(clock(0, 9, 0), READ_UNREAD), "they did not want it");
}

// S-92: once a try was cut with nothing said, every one after it writes with what it has and reads
// nothing more from outside, where the cut came from; the first one, and one after a try that did not
// run, reads as ever. A new day starts over.
#[test]
fn a_try_after_a_cut_one_reads_nothing_more_from_outside() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    channel(&d, "casa", "la mudanza");
    conversation(&d, "casa", "r2");
    pi_session(&d, "r1");
    let asked = |key: &str, why: &AwayWhy, now: Now, outcome: Outcome| {
        let got = Cell::new("not due");
        one(&d, key, why, now, &ok, &|_, _, ask| {
            got.set(ask);
            Ok(Ran {
                outcome: outcome.clone(),
                spoke: false,
            })
        })
        .unwrap();
        got.get()
    };
    let cut = || Outcome::Stopped(READ_FLAGGED.into());
    let not_run = || Outcome::NotRun("the judge did not answer".into());
    for (key, why, hour, first, again) in [
        ("casa", AwayWhy::Further, 7, FURTHER_ASK, AGAIN_ASK),
        (MAIN, AwayWhy::Brief, 8, BRIEF_ASK, BRIEF_AGAIN_ASK),
    ] {
        assert_eq!(asked(key, &why, clock(0, hour, 0), cut()), first);
        assert_eq!(asked(key, &why, clock(0, hour, 1), not_run()), again);
        assert_eq!(asked(key, &why, clock(0, hour, 11), cut()), again, "still");
        assert_eq!(asked(key, &why, clock(1, hour, 0), not_run()), first);
        assert_eq!(asked(key, &why, clock(1, hour, 1), not_run()), first);
    }
    channel(&d, "luz", "las facturas");
    let start = |now, outcome| asked("luz", &AwayWhy::Start, now, outcome);
    assert_eq!(start(WED, not_run()), START_ASK);
    assert_eq!(start(after(WED, 1), cut()), START_ASK);
    assert_eq!(start(after(WED, 11), cut()), AGAIN_ASK);
    // One an earlier Clio left with a session and not a word: cut too.
    channel(&d, "agua", "el riego");
    conversation(&d, "agua", "r3");
    assert_eq!(asked("agua", &AwayWhy::Start, WED, cut()), AGAIN_ASK);
}

// S-92: a turn of hers whose model failed before it said or did anything (a spent quota) did not
// run: it is due again after a wait, in the conversation that try left. One that failed after a tool
// ran is not repeated, but for a summary or a first turn with nothing said, nor is one that died half
// way.
#[test]
fn a_turn_of_hers_that_failed_half_way_is_not_repeated() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    // Its turns end one after another as `turns` says.
    let runs = |key: &str, run: &str, why: AwayWhy, now: Now, turns: Vec<RunSummary>| {
        let open = move || {
            let turns = turns.clone();
            let f = Fake::new(Box::new(move |n, _, w| {
                w(&list(n < turns.len()));
                turns[n - 1].clone()
            }));
            Ok(Arc::new(f) as Arc<dyn Session>)
        };
        let o = one(&d, key, &why, now, &ok, &|data, _, _| {
            let outcome = run_with(&d, run, &why, Some(data), "ask", &ctx(&open))?;
            Ok(Ran {
                spoke: spoke(&d, run, &outcome),
                outcome,
            })
        });
        match o.unwrap() {
            Outcome::NotRun(e) if e == NOT_DUE => "not due",
            Outcome::NotRun(e) if e.contains("its model failed: 429") => "nothing done",
            Outcome::Failed(_) => "failed",
            Outcome::Done => "done",
            o => panic!("{o:?}"),
        }
    };
    let dir = person_channels::dir(&d);
    channels::create(&dir, "casa", "la mudanza", "busca camión", 1).unwrap();
    host_run(&d, "r2");
    let start = |now, tools| runs("casa", "r2", AwayWhy::Start, now, vec![quota(tools)]);
    assert_eq!(start(WED, 0), "nothing done");
    conversation(&d, "casa", "r2");
    assert_eq!(start(WED, 1), "not due", "at once");
    assert_eq!(start(after(WED, 1), 1), "failed");
    assert_eq!(start(after(WED, 2), 1), "not due", "a longer wait");
    let spoke = runs(
        "casa",
        "r2",
        AwayWhy::Start,
        after(WED, 11),
        vec![said("Hola")],
    );
    assert_eq!(spoke, "done");
    assert_eq!(start(after(WED, 80), 1), "not due");
    let further = |now, tools| runs("casa", "r2", AwayWhy::Further, now, vec![quota(tools)]);
    assert_eq!(further(clock(1, 7, 0), 0), "nothing done");
    assert_eq!(further(clock(1, 7, 1), 1), "failed");
    assert_eq!(further(clock(1, 7, 30), 0), "not due");
    // Its process died: nobody knows what it did.
    change(&d, &channels::get(&dir, "casa").unwrap(), |o| {
        (o.day, o.done, o.tries, o.tried_ms) = (WED.day() + 2, false, 1, clock(2, 7, 0).ms);
    })
    .unwrap();
    assert_eq!(further(clock(2, 7, 30), 0), "not due");
    // The person wrote where the first try failed: it is theirs.
    channel(&d, "luz", "las facturas");
    host_run(&d, "r3");
    let start = |now| runs("luz", "r3", AwayWhy::Start, now, vec![quota(0)]);
    assert_eq!(start(WED), "nothing done");
    conversation(&d, "luz", "r3");
    word(&d, "luz", after(WED, 5));
    assert_eq!(start(after(WED, 10)), "not due");
    pi_session(&d, "r1");
    let brief = |now, turns| runs(MAIN, "r1", AwayWhy::Brief, now, turns);
    assert_eq!(brief(clock(0, 8, 0), vec![quota(0)]), "nothing done");
    assert_eq!(brief(clock(0, 8, 1), vec![quota(1)]), "failed");
    let spoke = vec![said("Buenos días"), quota(0)];
    assert_eq!(brief(clock(0, 8, 11), spoke), "failed");
    assert_eq!(
        brief(clock(0, 9, 30), vec![said("x")]),
        "not due",
        "it spoke"
    );
    assert_eq!(brief(clock(1, 8, 0), vec![said("x")]), "done");
}

// S-92: many new channels do not all begin the same day.
#[test]
fn six_channels_begin_in_a_day_at_most() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    for i in 0..8 {
        channel(&d, &format!("c{i}"), "algo");
    }
    let begun = |now: Now| {
        (0..8)
            .filter(|i| ran(&d, &format!("c{i}"), now, Outcome::Done).1.is_some())
            .count()
    };
    assert_eq!(begun(WED), 6);
    assert_eq!(begun(after(WED, 24 * 60)), 2);
}

// S-92 S-81: away off, the judge off or a cap of the day reached: nothing of hers starts.
#[test]
fn nothing_begins_with_away_off_the_judge_off_or_a_cap_reached() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    channel(&d, "casa", "la mudanza");
    let why = |run: Option<&str>| may(&d, run).unwrap_err();
    // All that is missing here is the vault, so what comes before it is seen.
    let vault = why(None);
    assert!(
        !vault.contains("judge") && !vault.contains("cap"),
        "{vault}"
    );
    set_off(&d, true).unwrap();
    for run in [None, Some("r1")] {
        assert!(why(run).contains("you turned it off"), "{}", why(run));
    }
    set_off(&d, false).unwrap();
    assert_eq!(why(None), vault);
    let config = |f: &dyn Fn(&mut Config)| {
        let mut cfg = Config::load(&d).unwrap();
        f(&mut cfg);
        fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
    };
    config(&|c| c.jev.enabled = false);
    for run in [None, Some("r1")] {
        assert!(why(run).contains("the judge is off"), "{}", why(run));
    }
    config(&|c| c.jev.enabled = true);
    let day = now_ms().div_euclid(86_400_000);
    let spent =
        json!({"max_cost_micro": 0, "max_steps": 0, "day": day, "spent_micro": 5, "steps": 1});
    fs::create_dir_all(d.day_file().parent().unwrap()).unwrap();
    fs::write(d.day_file(), spent.to_string()).unwrap();
    config(&|c| c.limits.day_cost_micro_usd = 6);
    assert_eq!(why(None), vault);
    config(&|c| c.limits.day_cost_micro_usd = 5);
    assert!(why(None).contains("cap of the day"), "{}", why(None));
    // Nothing is due when she may not, and a run already started looks again.
    let no = |_: Option<&str>| Err("off".to_owned());
    let tool = fake_systemd_run(t.path(), true);
    assert!(due_with(&d, &tool, Path::new("/bin/clio"), WED, &no).is_empty());
    let went = Cell::new(false);
    let o = one(&d, "casa", &AwayWhy::Start, WED, &no, &|_, _, _| {
        went.set(true);
        Err("x".into())
    });
    assert_eq!(o.unwrap(), Outcome::NotRun(NOT_DUE.into()));
    assert!(!went.get() && sent(&tool).is_empty());
}

static STARTED: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

fn record(d: &Dirs, key: &str, why: &AwayWhy) -> Res<()> {
    let line = format!("{key} {}", why.label());
    STARTED.lock().unwrap().push((d.data.clone(), line));
    Ok(())
}

fn started(d: &Dirs) -> Vec<String> {
    let all = STARTED.lock().unwrap();
    all.iter()
        .filter(|(p, _)| *p == d.data)
        .map(|(_, l)| l.clone())
        .collect()
}

// S-92: a channel made on the page begins at once, and is not started again while it starts.
#[test]
fn a_new_channel_begins_at_once_on_the_page() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let mut kicked = HashMap::new();
    let mut look = || tick_with(&d, &mut kicked, record, &|| Some(WED), &ok);
    look();
    channel(&d, "vacio", "");
    look();
    assert!(started(&d).is_empty());
    channel(&d, "casa", "la mudanza");
    look();
    look();
    assert_eq!(started(&d), ["casa start"]);
}

// S-92: the page's look goes with the person's words first, and a turn Clio began herself (never
// another away run) is asked to give way to them.
#[test]
fn the_persons_words_on_the_page_go_before_a_turn_of_hers() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    channel(&d, "casa", "la mudanza");
    let mut kicked = HashMap::new();
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    chat::tick(&d, &mut kicked, record);
    assert_eq!(started(&d), ["principal web"]);
    // A run of hers works, and the message waits.
    let works = |why: &str| {
        let me = std::process::id();
        let r = Running {
            run: "r1".into(),
            why: why.into(),
            pid: me,
            pid_start: turn_mark::pid_start(me).unwrap(),
            started_ms: 1,
        };
        fs::create_dir_all(root(&d)).unwrap();
        fs::write(root(&d).join(RUNNING), serde_json::to_vec(&r).unwrap()).unwrap();
        chat::tick(&d, &mut HashMap::new(), record);
        yield_wanted(&d.runs.join("r1"))
    };
    assert!(!works("wake w1"));
    assert!(works("start"));
    assert_eq!(started(&d).len(), 1, "nothing else starts meanwhile");
    // Taken by its turn, nothing waits: a run of hers is left alone.
    withdraw_ask(&d.runs.join("r1"));
    chat::take(&d, "principal").unwrap().unwrap();
    assert!(!works("start"));
}

/// `h:m` of the Wednesday, or `days` after it.
fn clock(days: i64, h: i64, m: i64) -> Now {
    after(WED, days * 24 * 60 + h * 60 + m - (7 * 60 + 30))
}

/// Whether the summary runs now (and its turn ends as `outcome`).
fn brief(d: &Dirs, now: Now, outcome: Outcome) -> bool {
    turn(d, MAIN, &AwayWhy::Brief, now, outcome).1.is_some()
}

fn configure(d: &Dirs, f: &dyn Fn(&mut Config)) {
    let mut cfg = Config::load(d).unwrap();
    f(&mut cfg);
    fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
}

// S-92: the summary of the day comes once a day, from its time to noon, Monday to Friday: at 09:10
// when it could not at 08:00, never after 12:00 nor on a Saturday.
#[test]
fn the_summary_comes_once_a_day_on_its_days_until_noon() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let tool = fake_systemd_run(t.path(), true);
    assert!(
        look(&d, &tool, clock(0, 8, 0)).is_empty(),
        "no conversation"
    );
    pi_session(&d, "r1");
    assert!(look(&d, &tool, clock(0, 7, 59)).is_empty());
    let out = look(&d, &tool, clock(0, 8, 0));
    assert_eq!(out, ["away: started the summary of the day"]);
    assert!(sent(&tool)[0].ends_with("-- /bin/clio away run principal brief"));
    // The machine was off, or Clio busy, at 08:00.
    assert!(!brief(&d, clock(0, 7, 59), Outcome::Done));
    assert!(brief(&d, clock(0, 9, 10), Outcome::Done));
    assert!(!brief(&d, clock(0, 9, 11), Outcome::Done), "once a day");
    assert!(look(&d, &tool, clock(0, 11, 0)).is_empty());
    assert!(!brief(&d, clock(1, 12, 0), Outcome::Done), "after noon");
    assert!(brief(&d, clock(1, 11, 59), Outcome::Done));
    for day in 2..=5 {
        assert!(brief(&d, clock(day, 8, 0), Outcome::Done), "every day");
    }
    configure(&d, &|c| c.brief.days = "mon-fri".into());
    assert!(brief(&d, clock(9, 8, 0), Outcome::Done), "Friday");
    for day in [10, 11] {
        assert!(!brief(&d, clock(day, 8, 0), Outcome::Done), "the weekend");
    }
    configure(&d, &|c| c.brief.at = "18:30".into());
    assert!(!brief(&d, clock(12, 8, 0), Outcome::Done));
    assert!(brief(&d, clock(12, 18, 30), Outcome::Done));
    configure(&d, &|c| c.brief.at = String::new());
    for h in 0..24 {
        assert!(!brief(&d, clock(13, h, 0), Outcome::Done), "off");
    }
}

// S-92: the day of the summary is the machine's local one: across a change of hour it comes at its
// time by the clock, once, even when that time is skipped or comes twice.
#[test]
fn a_change_of_hour_moves_the_summary_with_the_clock() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    pi_session(&d, "r1");
    configure(&d, &|c| c.brief.days = "mon-sun".into());
    let (est, edt) = (-5, -4);
    let runs = |s: i64, hours: i64| {
        let now = Now {
            ms: s * 1000,
            offset: hours * 3600,
        };
        brief(&d, now, Outcome::Done)
    };
    // New York, spring: 08:00 comes 23 hours after the last one.
    assert!(runs(1_772_888_400, est));
    assert!(!runs(1_772_971_200 - 60, edt));
    assert!(runs(1_772_971_200, edt));
    // Autumn: 25 hours after, not 24.
    assert!(runs(1_793_448_000, edt));
    assert!(!runs(1_793_448_000 + 24 * 3600, est));
    assert!(runs(1_793_538_000, est));
    // 02:30 does not exist that spring night: it comes when the clock is past it.
    fs::remove_file(root(&d).join(STATE)).unwrap();
    configure(&d, &|c| c.brief.at = "02:30".into());
    assert!(runs(1_772_953_200, edt));
    // 01:30 comes twice that autumn night, the summary once.
    configure(&d, &|c| c.brief.at = "01:30".into());
    assert!(runs(1_793_511_000, edt));
    assert!(!runs(1_793_511_000 + 3600, est));
}

// S-92: a summary the person cut short as it began, or whose model failed, comes again a while
// later, up to four times that morning; their own words go before it.
#[test]
fn a_summary_that_did_not_come_is_tried_again_the_same_morning() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    pi_session(&d, "r1");
    chat::queue(&d, MAIN, "hola", "c1").unwrap();
    assert!(
        !brief(&d, clock(0, 8, 0), Outcome::Done),
        "their words first"
    );
    chat::take(&d, MAIN).unwrap();
    let held = try_lock(&d.runs.join("r1/session.lock")).unwrap().unwrap();
    assert!(!brief(&d, clock(0, 8, 0), Outcome::Done), "a chat holds it");
    drop(held);
    assert!(brief(&d, clock(0, 8, 0), Outcome::Yielded));
    assert!(!brief(&d, clock(0, 8, 0), Outcome::Done));
    assert!(brief(&d, clock(0, 8, 1), Outcome::Failed("x".into())));
    assert!(brief(&d, clock(0, 8, 11), Outcome::NotRun("x".into())));
    assert!(!brief(&d, clock(0, 9, 10), Outcome::Done), "too soon");
    assert!(brief(&d, clock(0, 9, 11), Outcome::NotRun("x".into())));
    assert!(!brief(&d, clock(0, 11, 59), Outcome::Done), "four tries");
    assert!(brief(&d, clock(1, 8, 0), Outcome::Done), "another day");
}

// S-72, S-92: a turn of hers that only waits for the judge to read what its conversation left unread
// has it read, by a run with no turn; read clean, the turn goes. Until then none runs there, and one
// of another channel does not wait for it. Where not every text was kept nothing is left to wait for.
#[test]
fn a_turn_of_hers_has_the_judge_read_what_it_left() {
    use clio_toolhost::TextVerdict;
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let tool = fake_systemd_run(t.path(), true);
    pi_session(&d, "r1");
    unread_text(&d, "the build is green");
    let but_read = all_but_read(&d);
    let may = |r: Option<&str>| r.map_or(Ok(()), &but_read);
    let look = |now| due_with(&d, &tool, Path::new("/bin/clio"), now, &may).concat();
    let runs = |now| {
        let went = Cell::new(false);
        let o = one(&d, MAIN, &AwayWhy::Brief, now, &may, &|_, _, _| {
            went.set(true);
            Err("x".into())
        });
        assert_eq!(o.unwrap(), Outcome::NotRun(NOT_DUE.into()));
        went.get()
    };
    assert_eq!(look(clock(0, 7, 59)), "", "no turn of hers is due");
    assert!(look(clock(0, 8, 0)).starts_with("away: the judge reads"));
    assert!(sent(&tool)[0].ends_with("-- /bin/clio away run r1 read"));
    assert!(!runs(clock(0, 8, 0)), "no turn over an unread text");
    assert_eq!(look(clock(0, 8, 1)), "", "paced");
    channel(&d, "casa", "la mudanza");
    assert_eq!(look(clock(0, 8, 2)), "away: started the channel «casa»");
    // The judge is still silent.
    assert!(look(clock(0, 8, 10)).starts_with("away: the judge reads"));
    let over = d.runs.join("r1/toolhost/unjudged/over");
    fs::write(&over, "").unwrap();
    let out = look(clock(0, 8, 20));
    assert_eq!(
        out, "away: started the summary of the day",
        "in a clean one"
    );
    fs::remove_file(&over).unwrap();
    assert_eq!(read_by(&d, |_| TextVerdict::Clean), Outcome::Done);
    let out = look(clock(0, 8, 30));
    assert_eq!(out, "away: started the summary of the day");
}

// S-92: when only the person can end what holds the summary back (a turn left half done), they are
// told once a day, at its time, with fixed words that say what to do; never of what passes by itself
// (the judge's marks: her turn goes in a clean session), of what they turned off, nor on a day it
// came.
#[test]
fn a_summary_only_the_person_can_free_is_told_once_a_day() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    pi_session(&d, "r1");
    let tool = fake_systemd_run(t.path(), true);
    // The person is on the page: nothing goes to this machine's desktop.
    fs::create_dir_all(d.data.join("web/chat")).unwrap();
    fs::write(d.data.join("web/chat/principal.json"), r#"{"page": true}"#).unwrap();
    let left = d.data.join("web/push/new");
    // What `run-due` leaves for the page at `now`, taken.
    let told = |now| {
        due_with(&d, &tool, Path::new("/bin/clio"), now, &|r| may(&d, r));
        let all: Vec<_> = fs::read_dir(&left)
            .into_iter()
            .flatten()
            .flatten()
            .collect();
        let text = all.iter().map(|f| {
            let n: serde_json::Value =
                serde_json::from_slice(&fs::read(f.path()).unwrap()).unwrap();
            fs::remove_file(f.path()).unwrap();
            assert_eq!((&n["channel"], &n["alert"]), (&json!(MAIN), &json!(true)));
            n["text"].as_str().unwrap().to_owned()
        });
        text.collect::<Vec<_>>()
    };
    let none = Vec::<String>::new();
    assert_eq!(told(clock(0, 8, 0)), none, "the vault is closed: it passes");
    for what in ["suspect", clio_toolhost::LATE, clio_toolhost::UNJUDGED] {
        marked(&d, what);
        assert_eq!(told(clock(0, 8, 1)), none, "{what}");
    }
    fs::remove_file(d.runs.join("r1/toolhost/tainted.json")).unwrap();
    fs::write(d.runs.join("r1").join(STOPPED), "{}").unwrap();
    assert_eq!(told(clock(0, 7, 59)), none, "not its time");
    let said = told(clock(0, 8, 1));
    assert!(
        said.len() == 1 && said[0].ends_with("and I go on"),
        "whole: {said:?}"
    );
    assert_eq!(told(clock(0, 9, 0)), none, "once a day");
    set_off(&d, true).unwrap();
    assert_eq!(told(clock(1, 8, 0)), none, "they turned her off");
    set_off(&d, false).unwrap();
    assert_eq!(told(clock(1, 8, 0)).len(), 1, "another day");
    fs::remove_file(d.runs.join("r1").join(STOPPED)).unwrap();
    // A turn a restart cut: Clio goes on with it by herself only under bypass.
    turn_mark::write(&d.runs.join("r1"), "clio", &Default::default(), None).unwrap();
    let mut m = turn_mark::read(&d.runs.join("r1")).unwrap();
    m.boot = Some("another-boot".into());
    let file = d.runs.join("r1/turn.json");
    fs::write(&file, serde_json::to_vec(&m).unwrap()).unwrap();
    assert!(stuck(&d, "r1", &ok).is_some());
    bypass(&d);
    assert_eq!(stuck(&d, "r1", &ok), None);
    fs::remove_file(&file).unwrap();
    // It came that day, and was left half done later.
    assert!(brief(&d, clock(5, 8, 0), Outcome::Done));
    fs::write(d.runs.join("r1").join(STOPPED), "{}").unwrap();
    assert_eq!(told(clock(5, 9, 0)), none);
}

// S-92: a turn left half done that holds the summary back no longer does once the person begins a new
// conversation there, and they are not told of it; one the terminal is opening is not touched. A
// conversation whose marks nothing ends (S-72) holds nothing back.
#[test]
fn a_new_conversation_frees_the_summary() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let tool = fake_systemd_run(t.path(), true);
    pi_session(&d, "r1");
    fs::write(d.runs.join("r1").join(STOPPED), "{}").unwrap();
    // All but the vault is as `may` says.
    let vault_open = |r: Option<&str>| match r.map(|r| may(&d, Some(r))) {
        Some(Err(e)) if e == HALTED || hers(&e) => Err(e),
        _ => Ok(()),
    };
    let look = || {
        due_with(
            &d,
            &tool,
            Path::new("/bin/clio"),
            clock(0, 8, 0),
            &vault_open,
        )
    };
    assert!(look().is_empty(), "half done");
    let told = d.data.join("web/push/new");
    assert_eq!(fs::read_dir(&told).unwrap().count(), 1);
    fs::remove_dir_all(&told).unwrap();
    change(&d, &principal(&d).unwrap(), |o| *o = Own::default()).unwrap();
    let path = "/api/channels/principal/new";
    assert_eq!(
        chat::route(&d, "POST", path, "", &json!({})).unwrap().0,
        200
    );
    host_run(&d, "r2");
    let lock = d.runs.join("r2/session.lock");
    fs::write(&lock, "").unwrap();
    let held = fs::File::open(&lock).unwrap();
    assert!(crate::cli::lock_now(&held));
    assert!(look().is_empty(), "the terminal is opening it");
    drop(held);
    assert_eq!(look(), ["away: started the summary of the day"]);
    assert!(!told.exists(), "nothing to tell");
    fs::remove_file(d.runs.join("r1").join(STOPPED)).unwrap();
    fs::remove_file(d.data.join("web/chat/principal.json")).unwrap();
    for what in ["suspect", clio_toolhost::LATE] {
        marked(&d, what);
        assert_eq!(look(), ["away: started the summary of the day"], "{what}");
    }
    assert!(!told.exists(), "nothing to tell");
}

// S-92: what Clio knows goes counted to the summary: what waits for the person, her tasks, what ran
// by itself since the last one, the channels and today's wakes; with nothing, it says none.
#[test]
fn the_summary_is_given_what_clio_already_knows() {
    use clio_toolhost::tasks::{By, Task};
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    pi_session(&d, "r1");
    let (empty, _) = facts(&d, clock(0, 8, 0), 0);
    assert!(
        empty.starts_with("now: Wednesday 2026-12-23 08:00"),
        "{empty}"
    );
    assert_eq!(empty.matches(": none").count(), 7, "{empty}");
    channel(&d, "Contenido", "guiones");
    let task = |title: &str, state| {
        let t = Task::new(title, "r1", state, By::Clio);
        clio_toolhost::tasks::add(&tasks::dir(&d), t, WED.ms).unwrap();
    };
    task("leer el contrato", TaskState::ListoParaTi);
    task("buscar vuelos", TaskState::Trabajando);
    let run = |at: Now, why: &str, line: &str| AwayRun {
        at_ms: at.ms,
        run: "r1".into(),
        why: why.into(),
        outcome: "done".into(),
        turns: 1,
        ms: 1,
        first_line: line.into(),
    };
    let log = [
        run(clock(-1, 7, 0), "wake w1", "algo viejo"),
        run(clock(0, 6, 15), "wake w2", "Revisé el build."),
        run(clock(0, 7, 0), "web", "le respondí"),
        run(clock(0, 7, 5), "wake w3", "nothing"),
        AwayRun {
            outcome: "stopped: a limit cut her turn".into(),
            ..run(clock(0, 7, 10), "wake w4", "nothing")
        },
    ];
    fs::create_dir_all(root(&d)).unwrap();
    fs::write(root(&d).join(LOG), serde_json::to_vec(&log).unwrap()).unwrap();
    // One nobody answered in time, now by the machine's own clock: its store forgets old ones.
    let late = json!({"id": "a1", "class": "send", "tool": "exec", "args": {"command": "x"},
        "hash": "h", "what": "x", "run": "r1", "session": "s", "created_ms": 1,
        "expires_ms": now_ms(), "state": "expired"});
    let dir = pending::state(&d).join("pending");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a1.json"), late.to_string()).unwrap();
    let (said, _) = facts(&d, clock(0, 8, 0), clock(-1, 8, 0).ms);
    for line in [
        "waits for the person's yes: none",
        "ran out of time with no answer since the last summary (1):",
        "tasks ready for the person (1):",
        "leer el contrato",
        "other open tasks (1):",
        "buscar vuelos",
        "what you did by yourself since the last summary (2):",
        "- 06:15 · channel principal · done · Revisé el build.",
        "- 07:10 · channel principal · stopped",
        "- Contenido · you begin it today · purpose: guiones",
    ] {
        assert!(said.contains(line), "{line}\n{said}");
    }
    assert!(
        !said.contains("algo viejo") && !said.contains("le respondí"),
        "{said}"
    );
    // B7: it does not greet the person twice in a day.
    let wrote = "the person already wrote to you today";
    word(&d, "contenido", clock(-1, 23, 0));
    assert!(!facts(&d, clock(0, 8, 0), 0).0.contains(wrote));
    word(&d, "contenido", clock(0, 0, 30));
    assert!(facts(&d, clock(0, 8, 0), 0).0.contains(wrote));
}

// S-92, B7: `nothing` is a word of hers: a turn cut after it is not tried again.
#[test]
fn a_turn_that_said_nothing_new_is_not_owed() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    fs::create_dir_all(root(&d)).unwrap();
    let cut = Outcome::Stopped(SIGNAL.into());
    for (line, spoken) in [("", false), ("nothing", true)] {
        let rec = AwayRun {
            at_ms: 1,
            run: "r1".into(),
            why: "further".into(),
            outcome: cut.said(),
            turns: 1,
            ms: 1,
            first_line: line.into(),
        };
        keep(&d, rec).unwrap();
        assert_eq!(spoke(&d, "r1", &cut), spoken, "{line:?}");
    }
}

/// The person says something in channel `key` at `now`.
fn word(d: &Dirs, key: &str, now: Now) {
    let dir = d.data.join("web/chat");
    fs::create_dir_all(&dir).unwrap();
    let state = json!({"word_ms": now.ms});
    fs::write(dir.join(format!("{key}.json")), state.to_string()).unwrap();
}

/// Whether channel `key` gets its daily turn now, and what it carries.
fn further(d: &Dirs, key: &str, now: Now) -> Option<(String, u8)> {
    turn(d, key, &AwayWhy::Further, now, Outcome::Done).1
}

// S-92: a channel the person does not write in goes on once a day, before the summary and on the
// days they work; after 3 turns of hers in a row it is paused, which the summary says once, and a word of the
// person there brings it back.
#[test]
fn a_channel_goes_on_until_three_turns_have_no_answer() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let tool = fake_systemd_run(t.path(), true);
    pi_session(&d, "r1");
    let c = channel(&d, "Contenido", "guiones");
    let key = "contenido";
    assert!(
        ran(&d, key, clock(0, 15, 0), Outcome::Done).1.is_some(),
        "1"
    );
    conversation(&d, key, "r2");
    assert!(
        further(&d, key, clock(1, 6, 59)).is_none(),
        "an hour before"
    );
    let out = look(&d, &tool, clock(1, 7, 0));
    assert_eq!(out, ["away: started her turn in the channel «Contenido»"]);
    assert!(sent(&tool)[0].ends_with("-- /bin/clio away run contenido further"));
    let (data, chain) = further(&d, key, clock(1, 7, 0)).unwrap();
    assert!(data.contains("with this one: 2 of 3"), "{data}");
    assert_eq!(chain, 1, "a chain of wakes does not start over");
    assert!(further(&d, key, clock(1, 7, 30)).is_none(), "once a day");
    let state = |now| facts(&d, now, 0).0;
    assert!(
        state(clock(1, 8, 0)).contains("Contenido · you had your turn there today"),
        "{}",
        state(clock(1, 8, 0))
    );
    assert!(further(&d, key, clock(2, 8, 0)).is_none(), "the summary's");
    assert!(further(&d, key, clock(2, 7, 59)).is_some(), "3");
    for day in [3, 5, 6] {
        assert!(further(&d, key, clock(day, 7, 0)).is_none(), "paused");
    }
    // The summary says it once, with what waits for an answer.
    let ideas: Vec<_> = (1..=2)
        .map(|n| {
            json!({"id": n, "title": format!("idea {n}"), "why": "w", "prompt": "p",
            "at_ms": now_ms(), "run": "r2"})
        })
        .collect();
    let file = suggestions::file(&d);
    fs::write(&file, json!({"items": ideas, "next": 3}).to_string()).unwrap();
    assert_eq!(proposals(&d, key), ["idea 1", "idea 2"]);
    let said = state(clock(5, 8, 0));
    assert!(
        said.contains("Contenido · paused: 2 proposals wait for the person's answer"),
        "{said}"
    );
    assert!(brief(&d, clock(5, 8, 0), Outcome::Done));
    assert!(own(&kept(&d), &c).told);
    assert!(!state(clock(6, 8, 0)).contains("Contenido"));
    // Their word there brings it back, from the next day.
    word(&d, key, clock(6, 10, 0));
    let said = state(clock(7, 8, 0));
    assert!(said.contains("Contenido · you go on there"), "{said}");
    let (data, chain) = further(&d, key, clock(7, 7, 0)).unwrap();
    assert!(data.contains("1 of 3") && chain == 0, "{data}");
    assert!(data.contains("a proposal of yours still open: idea 1"));
    // Written in that same morning, it is the person's.
    word(&d, key, clock(8, 6, 0));
    assert!(further(&d, key, clock(8, 7, 0)).is_none());
    // The summary comes every day; she goes on in the channels on the days the person works.
    assert!(further(&d, key, clock(10, 7, 0)).is_none(), "Saturday");
    configure(&d, &|c| c.hours.days = "mon-sun".into());
    assert!(further(&d, key, clock(10, 7, 0)).is_some(), "they work");
}

// S-92: no channel goes on without a summary to come, archived, with no purpose, while it is held or
// something of it waits for the person's yes.
#[test]
fn a_channel_that_waits_for_the_person_does_not_go_on() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let dir = person_channels::dir(&d);
    channel(&d, "casa", "la mudanza");
    conversation(&d, "casa", "r2");
    message(&d, "r2", "user", "hola");
    // Nobody but the person began it: the look says so first.
    assert!(ran(&d, "casa", clock(0, 6, 0), Outcome::Done).1.is_none());
    let due = |now| next(&d, now, &ok).is_some();
    let at = clock(1, 7, 30);
    assert!(due(at));
    assert!(!due(clock(3, 7, 30)), "Saturday");
    configure(&d, &|c| c.brief.at = String::new());
    assert!(!due(at), "no summary");
    configure(&d, &|c| c.brief.at = "08:00".into());
    channels::archive(&dir, "casa", true).unwrap();
    assert!(!due(at), "archived");
    channels::archive(&dir, "casa", false).unwrap();
    let purpose = |p: &str| {
        let e = channels::Edit {
            purpose: Some(p),
            ..channels::Edit::default()
        };
        channels::edit(&dir, "casa", e).unwrap();
    };
    purpose("");
    assert!(!due(at), "no purpose");
    purpose("la mudanza");
    let held = try_lock(&d.runs.join("r2/session.lock")).unwrap().unwrap();
    assert!(!due(at), "a chat holds it");
    drop(held);
    let item = |run: &str| {
        let p = json!({"id": "ab12", "class": "send", "tool": "exec", "args": {}, "hash": "",
            "what": "mail", "run": run, "session": "s1", "created_ms": 0,
            "expires_ms": i64::MAX, "state": "waiting"});
        let st = pending::state(&d).join("pending");
        fs::create_dir_all(&st).unwrap();
        fs::write(st.join("ab12.json"), p.to_string()).unwrap();
    };
    // Her last message there, left unread on the page: she adds nothing to it until it is opened.
    let page = |read_ms: i64| {
        let state = json!({"page": true, "read_ms": read_ms});
        fs::write(d.data.join("web/chat/casa.json"), state.to_string()).unwrap();
    };
    page(1);
    assert!(!due(at), "unread");
    let said = facts(&d, at, 0).0;
    assert!(
        said.contains("casa · it waits for the person to read your last message there"),
        "{said}"
    );
    page(i64::MAX);
    assert!(due(at), "read");
    item("r2");
    assert_eq!(pending::waiting(&d).len(), 1);
    assert!(!due(at), "it waits for a yes");
    let said = facts(&d, at, 0).0;
    assert!(
        said.contains("casa · it waits for the person's yes to 1"),
        "{said}"
    );
    item("r1");
    assert!(due(at), "another conversation's");
}

// S-92: three channels a day go on at most, those longest without a turn first, and one begun that
// day counts.
#[test]
fn three_channels_a_day_go_on_the_longest_without_a_turn_first() {
    let t = tempfile::tempdir().unwrap();
    let d = world(t.path());
    let sessions = crate::cli::pi::paths(&d).sessions_dir();
    for (i, ago) in [3, 1, 4, 2].into_iter().enumerate() {
        let (key, run) = (format!("c{i}"), format!("s{i}"));
        channel(&d, &key, "algo");
        conversation(&d, &key, &run);
        message(&d, &run, "user", "hola");
        let f = fs::File::options()
            .write(true)
            .open(sessions.join(format!("{run}.jsonl")))
            .unwrap();
        let then = std::time::SystemTime::now() - Duration::from_secs(ago * 86_400);
        f.set_modified(then).unwrap();
    }
    let run_all = |now: Now| -> Vec<String> {
        std::iter::from_fn(|| {
            let (c, why) = next(&d, now, &ok)?;
            assert!(turn(&d, &c.key, &why, now, Outcome::Done).1.is_some());
            Some(format!("{} {}", c.key, why.label()))
        })
        .collect()
    };
    assert_eq!(
        run_all(clock(1, 7, 0)),
        ["c2 further", "c0 further", "c3 further"]
    );
    channel(&d, "nuevo", "algo");
    assert_eq!(
        run_all(clock(2, 7, 0)),
        ["nuevo start", "c2 further", "c0 further"]
    );
}
