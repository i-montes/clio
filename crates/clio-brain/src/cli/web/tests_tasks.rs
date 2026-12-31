//! Who runs the tasks that are done apart (S-100, `cli::task_work`): what each end of a turn leads to,
//! with the clock given and no Pi.
#![allow(clippy::unwrap_used)]

use clio_toolhost::tasks::{self, By, Task, TaskState};
use clio_toolhost::work::{End, Phase, Question, Step, Work};
use clio_toolhost::{channels, wakes};
use serde_json::{Value, json};

use super::super::super::away::{MAX_TRIES, Outcome, WAITS_MS};
use super::super::super::channels as person_channels;
use super::super::super::home::Dirs;
use super::super::super::services::tests::dirs_in;
use super::super::super::tui::todo::Status;
use super::super::super::{now_ms, task_work};
use super::super::chat::{self, Go, Taken};
use super::super::tests_parts;
use super::{append, session};

/// Clio's data with a channel, `viajes`, that asked for a task, `t1`, and who does it.
struct Env {
    _t: tempfile::TempDir,
    d: Dirs,
    key: String,
}

fn env() -> Env {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let all = person_channels::dir(&d);
    channels::create(&all, "viajes", "", "", 1).unwrap();
    let root = super::super::super::tasks::dir(&d);
    let mut task = Task::new("Buscar hotel", "r1", TaskState::Trabajando, By::Person);
    task.channel = "viajes".into();
    let task = tasks::add(&root, task, 1).unwrap();
    let key = channels::open_task(&all, &task.id, 1).unwrap();
    let e = Env { _t: t, d, key };
    e.change(|t| {
        t.work = Some(Work {
            key: e.key.clone(),
            words: vec!["búscame un hotel en Pasto".into()],
            brief: "que tenga parqueadero".into(),
            done: vec!["trae el precio".into()],
            ordered: true,
            ..Work::default()
        });
    });
    chat::hand(&e.d, &e.key, "viajes", "el encargo", Some(Go::First)).unwrap();
    e
}

impl Env {
    fn change(&self, f: impl FnOnce(&mut Task)) {
        let root = super::super::super::tasks::dir(&self.d);
        let r = tasks::update(&root, "t1", 1, |t| {
            f(t);
            Ok(())
        });
        r.unwrap();
    }
    fn task(&self) -> Task {
        tasks::get(&super::super::super::tasks::dir(&self.d), "t1").unwrap()
    }
    fn is(&self) -> (TaskState, Phase) {
        let t = self.task();
        (t.state, t.work.unwrap().phase)
    }
    fn steps(&self, of: &[&str]) {
        let step = |s: &&str| Step {
            text: "x".into(),
            state: (*s).into(),
        };
        self.change(|t| t.work.as_mut().unwrap().steps = of.iter().map(step).collect());
    }
    /// The next turn of channel `key`, as `away::web` takes it.
    fn takes(&self, key: &str) -> Option<Taken> {
        let t = chat::take(&self.d, key).unwrap()?;
        task_work::begins(&self.d, key);
        Some(t)
    }
    /// Who does the task has a turn that ends as `o`: what it was handed.
    fn works(&self, o: &Outcome) -> Go {
        let t = self.takes(&self.key).unwrap();
        let go = t.brief().unwrap().go.unwrap();
        chat::ended(&self.d, &self.key, t, o);
        go
    }
    /// The page's look, `ms` from now.
    fn tick(&self, ms: i64) {
        task_work::tick_at(&self.d, now_ms() + ms);
    }
    /// What channel `key`'s chat was told by the page.
    fn notes(&self, key: &str) -> Vec<String> {
        let f = self.d.data.join(format!("web/chat/{key}.json"));
        let Ok(text) = std::fs::read_to_string(f) else {
            return vec![];
        };
        let v: Value = serde_json::from_str(&text).unwrap();
        (v["notes"].as_array().into_iter().flatten())
            .map(|n| n["text"].as_str().unwrap().to_owned())
            .collect()
    }
}

// S-100: what is done goes to be looked at where it was asked for, after what the person wrote there,
// with all that was asked and the report; and one nobody settled is told as it is.
#[test]
fn a_task_that_is_done_is_looked_at_where_it_was_asked_for() {
    let e = env();
    e.tick(0);
    assert_eq!(e.is(), (TaskState::Trabajando, Phase::Queued));
    let file = session(
        &e.d,
        "20261201-aaaa",
        Some(&e.key),
        None,
        &[("user", "haz")],
    );
    let report =
        json!({"role": "assistant", "content": [{"type": "text", "text": "Hotel a 120."}]});
    append(&file, "e9", report);
    assert_eq!(e.works(&Outcome::Done), Go::First);
    chat::queue(&e.d, "viajes", "y otra cosa", "c1").unwrap();
    e.tick(0);
    e.tick(0);
    assert_eq!(e.is(), (TaskState::Trabajando, Phase::Reviewing));
    let first = e.takes("viajes").unwrap();
    assert_eq!(
        (first.text().as_str(), first.review()),
        ("y otra cosa", None)
    );
    chat::ended(&e.d, "viajes", first, &Outcome::Done);
    let look = e.takes("viajes").unwrap();
    assert_eq!((look.review(), look.no_words()), (Some("t1"), true));
    let turn = task_work::looks(&e.d, "t1").unwrap();
    assert!(turn.ordered && turn.review.as_deref() == Some("t1"));
    for part in [
        "búscame un hotel en Pasto",
        "que tenga parqueadero",
        "- trae el precio",
        "Hotel a 120.",
    ] {
        assert!(turn.data.contains(part), "{part}: {}", turn.data);
    }
    e.tick(0);
    assert!(e.notes("viajes").is_empty(), "it is being looked at");
    // Whatever it said to the person, nobody settled it.
    let there = session(
        &e.d,
        "20261201-bbbb",
        Some("viajes"),
        None,
        &[("user", "x")],
    );
    let said = json!({"role": "assistant", "content": [{"type": "text", "text": "Está listo."}]});
    append(&there, "e9", said);
    chat::ended(&e.d, "viajes", look, &Outcome::Done);
    assert!(e.takes("viajes").is_none(), "once");
    e.tick(0);
    assert_eq!(e.is(), (TaskState::ListoParaTi, Phase::Over));
    let said = e.notes("viajes");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("«Buscar hotel» is done, but I could not check it"));
    e.tick(0);
    assert_eq!(e.notes("viajes").len(), 1);
    assert!(e.notes(&e.key).is_empty());
}

// A failure goes on by itself, each time later, and then the person is told once; the look at a result
// too.
#[test]
fn a_failed_turn_goes_on_by_itself_and_then_it_is_told() {
    let e = env();
    let broke = Outcome::Failed("the model is out".into());
    for n in 0..usize::from(MAX_TRIES) - 1 {
        let go = e.works(&broke);
        assert_eq!(go, if n == 0 { Go::First } else { Go::On }, "{n}");
        let wait = WAITS_MS[n.min(WAITS_MS.len() - 1)];
        e.tick(wait - 5_000);
        assert!(!chat::asked(&e.d, &e.key), "{n}: not yet");
        e.tick(wait + 1);
        assert!(chat::asked(&e.d, &e.key), "{n}");
    }
    assert!(chat::take(&e.d, "viajes").unwrap().is_none());
    let again = task_work::does(&e.d, &e.key, &brief(), Go::On).unwrap();
    assert!(
        again.data.contains("que tenga parqueadero"),
        "{}",
        again.data
    );
    e.works(&broke);
    e.tick(0);
    assert_eq!(e.is(), (TaskState::ListoParaTi, Phase::Over));
    let said = e.notes("viajes");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("I could not finish «Buscar hotel»"));
    // Nobody does it any more: what is left there runs nothing.
    assert!(task_work::does(&e.d, &e.key, &brief(), Go::On).is_none());

    let e = env();
    e.works(&Outcome::Done);
    e.tick(0);
    let look = e.takes("viajes").unwrap();
    chat::ended(&e.d, "viajes", look, &broke);
    e.tick(0);
    assert!(e.takes("viajes").is_none());
    e.tick(WAITS_MS[0] + 1);
    assert_eq!(e.takes("viajes").unwrap().review(), Some("t1"));
}

fn brief() -> chat::Brief {
    chat::Brief {
        text: String::new(),
        from: "viajes".into(),
        go: Some(Go::On),
    }
}

// Its own time, turns or steps were up: with work left it goes on, with none it is looked at, as cut. A
// limit on what is spent (S-47), or one that cannot be read, holds it: it is looked at as it is.
#[test]
fn a_limit_goes_on_only_with_work_left() {
    let up = Outcome::Stopped("her time was up (away.max_seconds: 3600)".into());
    let e = env();
    e.steps(&["done", "now"]);
    e.works(&up);
    e.tick(0);
    assert_eq!(e.works(&up), Go::On);
    e.steps(&["done", "done"]);
    e.tick(0);
    assert_eq!(e.is().1, Phase::Reviewing);
    assert!(e.task().work.unwrap().cut);
    let data = task_work::looks(&e.d, "t1").unwrap().data;
    assert!(data.contains("a limit cut it"), "{data}");

    let cut = |stop: &str| {
        let e = env();
        let run = "20261201-aaaa";
        session(&e.d, run, Some(&e.key), None, &[("user", "haz")]);
        e.works(&Outcome::Stopped("a limit cut her turn: x".into()));
        let file = e.d.runs.join(run).join("stopped.json");
        std::fs::write(&file, stop).unwrap();
        e.tick(0);
        (e.is().1, file.exists())
    };
    // With no checklist too; and its next turn, Clio's own, is not refused for that stop.
    assert_eq!(cut("\"Steps\""), (Phase::Queued, false));
    assert_eq!(cut("\"Time\""), (Phase::Queued, false));
    assert_eq!(cut("\"DayCost\""), (Phase::Reviewing, true));
    assert_eq!(cut("{}"), (Phase::Reviewing, true));
}

// Cut again and again it goes on while it gets somewhere, and `MAX_TRIES` times when it does not.
#[test]
fn cut_turns_count_only_while_nothing_gets_done() {
    let up = Outcome::Stopped("a limit cut her turn: x".into());
    let e = env();
    let list = |done: usize| -> Vec<(Status, String)> {
        let state = |n| {
            if n < done {
                Status::Done
            } else {
                Status::Pending
            }
        };
        (0..9).map(|n| (state(n), format!("paso {n}"))).collect()
    };
    for done in 1..8 {
        task_work::steps(&e.d, &e.key, &list(done));
        e.works(&up);
        e.tick(0);
        assert_eq!(e.is().1, Phase::Queued, "{done}");
    }
    // A checklist begun again gets nowhere.
    for n in 0..MAX_TRIES - 1 {
        task_work::steps(&e.d, &e.key, &list(0));
        task_work::steps(&e.d, &e.key, &list(usize::from(n % 7) + 1));
        e.works(&up);
        e.tick(0);
    }
    assert_eq!(e.is().1, Phase::Reviewing);
}

/// The task waits for the person's yes to item `id`: where the items are.
fn waits_for_a_yes(e: &Env, id: &str) -> std::path::PathBuf {
    let held = super::super::super::pending::state(&e.d).join("pending");
    std::fs::create_dir_all(&held).unwrap();
    let item = json!({"id": id, "class": "send", "tool": "exec", "args": {}, "hash": "", "what": "",
        "run": "r1", "session": "s", "created_ms": now_ms(), "expires_ms": now_ms() + 3_600_000,
        "state": "waiting"});
    std::fs::write(held.join(format!("{id}.json")), item.to_string()).unwrap();
    e.change(|t| t.pending = vec![id.to_owned()]);
    held
}

// What an approval ran when Clio ended is nobody's to finish: its task does not wait for it for ever.
#[test]
fn what_was_cut_while_it_ran_does_not_hold_its_task() {
    let e = env();
    let id = "ab12".to_owned();
    let held = waits_for_a_yes(&e, &id);
    e.works(&Outcome::Failed("its process died".into()));
    e.tick(0);
    assert_eq!(
        e.task().pending,
        *std::slice::from_ref(&id),
        "it waits for the person"
    );
    std::fs::write(held.join("ab12.ran"), "").unwrap();
    e.tick(WAITS_MS[0] + 1);
    assert!(e.task().pending.is_empty());
    assert!(chat::asked(&e.d, &e.key), "it goes on");
    // Nor for one that is not kept any more.
    e.change(|t| t.pending = vec!["cd34".into()]);
    e.tick(WAITS_MS[0] + 1);
    assert!(e.task().pending.is_empty());
}

// Its process died: what it had not begun waits again as it was, and what it had goes on after a while.
#[test]
fn one_that_died_goes_on() {
    let e = env();
    drop(e.takes(&e.key).unwrap());
    super::all_die_in(&e.d, &e.key);
    e.tick(0);
    let t = e.takes(&e.key).unwrap();
    assert_eq!(t.brief().unwrap().go, Some(Go::First));
    chat::sent(&e.d, &e.key, &t).unwrap();
    chat::push(&e.d, &e.key, json!({"kind": "text_delta", "text": "Voy"}));
    super::all_die_in(&e.d, &e.key);
    e.tick(0);
    assert_eq!(e.task().work.unwrap().ended, Some(End::Failed));
    e.tick(WAITS_MS[0] + 5_000);
    assert_eq!(e.works(&Outcome::Done), Go::On);
}

// What the person stopped stays stopped; what waits for their yes, for a wake or for a sign-in is not
// looked at yet, and the sign-in is told once.
#[test]
fn what_waits_for_the_person_is_not_looked_at_yet() {
    let e = env();
    e.works(&Outcome::Stopped("you stopped her (the page)".into()));
    e.tick(0);
    assert_eq!(e.is(), (TaskState::Detenida, Phase::Over));
    assert!(e.notes("viajes").is_empty());

    let e = env();
    waits_for_a_yes(&e, "ab12");
    e.works(&Outcome::Left(1));
    e.tick(0);
    assert_eq!(e.is().1, Phase::Working);
    e.change(|t| t.pending.clear());
    e.tick(0);
    assert_eq!(e.is().1, Phase::Reviewing);

    let e = env();
    let root = super::super::super::away::wakes_dir(&e.d);
    let w = wakes::Wake {
        id: String::new(),
        name: "x".into(),
        run: "r1".into(),
        session: "s".into(),
        at_ms: now_ms() + 3_600_000,
        until_ms: None,
        note: "n".into(),
        created_ms: 1,
        chain: 0,
        state: wakes::WakeState::Waiting,
        from: None,
    };
    let w = wakes::set(&root, w, now_ms()).unwrap();
    e.change(|t| t.wake = Some(w.id));
    e.works(&Outcome::Done);
    e.tick(0);
    assert_eq!(e.is().1, Phase::Working);

    let e = env();
    tests_parts::waits_for_sign_in(&e.d, "notion");
    session(
        &e.d,
        "20261201-aaaa",
        Some(&e.key),
        None,
        &[("user", "haz")],
    );
    let t = e.takes(&e.key).unwrap();
    chat::sign_ins(&e.d, &e.key, &["notion".into()]);
    chat::ended(&e.d, &e.key, t, &Outcome::Done);
    e.tick(0);
    e.tick(0);
    assert_eq!(e.is(), (TaskState::ListoParaTi, Phase::Working));
    let said = e.notes("viajes");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("you have to sign in to notion"),
        "{said:?}"
    );
}

// S-100: what the person stops there stays stopped, begun or not, and nothing takes it up again by
// itself: a failure, an answer, a sign-in, a wake, their words.
#[test]
fn what_the_person_stops_stays_stopped() {
    let stop = |e: &Env| {
        let at = format!("/api/channels/{}/stop", e.key);
        assert_eq!(
            chat::route(&e.d, "POST", &at, "", &json!({})).unwrap().0,
            200
        );
        assert_eq!(e.is(), (TaskState::Detenida, Phase::Over));
    };
    let idle = |e: &Env| {
        e.tick(WAITS_MS[0] + 5_000);
        assert_eq!(e.is(), (TaskState::Detenida, Phase::Over));
        assert!(!chat::asked(&e.d, &e.key));
        assert!(e.takes("viajes").is_none());
    };
    // In line, and before its first word.
    let e = env();
    stop(&e);
    idle(&e);
    let e = env();
    let t = e.takes(&e.key).unwrap();
    stop(&e);
    chat::ended(&e.d, &e.key, t, &Outcome::NotRun("cut".into()));
    idle(&e);

    // While it waits for their yes, and with a wake of its own.
    let e = env();
    session(
        &e.d,
        "20261201-aaaa",
        Some(&e.key),
        None,
        &[("user", "haz")],
    );
    let root = super::super::super::away::wakes_dir(&e.d);
    let wake = |run: &str| {
        let w = json!({"id": "", "name": "x", "run": run, "session": "s", "note": "n",
            "at_ms": now_ms() + 3_600_000, "until_ms": null, "created_ms": 1, "chain": 0,
            "state": wakes::WakeState::Waiting});
        wakes::set(&root, serde_json::from_value(w).unwrap(), now_ms()).unwrap()
    };
    let (its, other) = (wake("20261201-aaaa"), wake("r1"));
    e.works(&Outcome::Left(1));
    e.change(|t| (t.pending, t.wake) = (vec!["p1".into()], Some(its.id.clone())));
    stop(&e);
    idle(&e);
    let state = |id: &str| wakes::get(&root, id).unwrap().state;
    assert_ne!(state(&its.id), wakes::WakeState::Waiting);
    e.change(|t| t.wake = Some(other.id.clone()));
    idle(&e);
    assert_eq!(state(&other.id), wakes::WakeState::Waiting, "not its own");
    // What they answer there, or write, begins nothing.
    chat::queue(&e.d, &e.key, "gracias", "c1").unwrap();
    let t = e.takes(&e.key).unwrap();
    chat::ended(&e.d, &e.key, t, &Outcome::Done);
    idle(&e);
}

// A task whose file cannot be read now loses nothing; and nothing of a conversation the judge flagged
// goes into the one that asked: the person is told it was not checked.
#[test]
fn what_cannot_be_read_or_trusted_goes_nowhere() {
    let e = env();
    let f = super::super::super::tasks::dir(&e.d).join("t1.json");
    let kept = std::fs::read(&f).unwrap();
    std::fs::write(&f, "{").unwrap();
    e.tick(0);
    std::fs::write(&f, kept).unwrap();
    let c = channels::get(&person_channels::dir(&e.d), &e.key).unwrap();
    assert!(!c.archived && chat::asked(&e.d, &e.key));

    let run = "20261201-aaaa";
    session(&e.d, run, Some(&e.key), None, &[("user", "haz")]);
    e.works(&Outcome::Done);
    let marks = e.d.runs.join(run).join("toolhost");
    std::fs::create_dir_all(&marks).unwrap();
    std::fs::write(marks.join("tainted.json"), r#"{"s1":"suspect"}"#).unwrap();
    e.tick(0);
    assert_eq!(e.is(), (TaskState::ListoParaTi, Phase::Over));
    assert!(e.takes("viajes").is_none());
    assert!(e.notes("viajes")[0].contains("could not check it"));
}

// A task that is closed closes its conversation: nothing waits there, it can be read, and nothing more
// is written in it. Of a channel's other verbs, one of Clio's own work takes none.
#[test]
fn a_closed_task_closes_its_conversation() {
    let e = env();
    let ask = |method: &str, verb: &str| {
        let at = format!("/api/channels/{}/{verb}", e.key);
        let body = json!({"text": "hola", "client_id": "c1", "name": "x", "yes": true});
        chat::route(&e.d, method, &at, "", &body).unwrap().0
    };
    for verb in [
        "new",
        "delete",
        "edit",
        "rename",
        "archive",
        "unarchive",
        "unread",
    ] {
        assert_eq!(ask("POST", verb), 404, "{verb}");
    }
    assert_eq!((ask("GET", "messages"), ask("POST", "send")), (200, 200));
    let root = super::super::super::tasks::dir(&e.d);
    tasks::close(&root, "t1", "done by the person", 2).unwrap();
    e.tick(0);
    let c = channels::get(&person_channels::dir(&e.d), &e.key).unwrap();
    assert!(c.archived);
    assert!(chat::take(&e.d, &e.key).unwrap().is_none(), "nothing waits");
    assert_eq!((ask("GET", "messages"), ask("GET", "events")), (200, 200));
    assert_eq!((ask("POST", "send"), ask("POST", "stop")), (422, 404));
}

// S-100: what is asked of it meanwhile joins the turn that works, but nothing Clio asked for by herself
// joins as the person's.
#[test]
fn a_change_joins_the_turn_that_works() {
    let e = env();
    let t = e.takes(&e.key).unwrap();
    assert!(!chat::asked(&e.d, &e.key));
    chat::hand(&e.d, &e.key, "viajes", "con desayuno", Some(Go::More)).unwrap();
    assert!(chat::asked(&e.d, &e.key));
    let got = chat::join_brief(&e.d, &e.key, t.turn);
    assert_eq!(got.as_deref(), Some("con desayuno"));
    assert_eq!(chat::join_brief(&e.d, &e.key, t.turn), None);
    assert_eq!(chat::whole(&e.d, &e.key, &t).queued.len(), 2);
    assert!(task_work::may_join(&e.d, &e.key, true));
    e.change(|t| t.work.as_mut().unwrap().ordered = false);
    assert!(!task_work::may_join(&e.d, &e.key, true));
    assert!(task_work::may_join(&e.d, &e.key, false));
}

impl Env {
    /// Who does the task asks something (`task_update`).
    fn asks(&self, text: &str) {
        self.change(|t| {
            t.work.as_mut().unwrap().question = Some(Question {
                text: text.into(),
                ..Question::default()
            });
        });
    }
    fn question(&self) -> Option<Question> {
        self.task().work.unwrap().question
    }
}

// S-100: what who does it asks goes, while they work, to the conversation that asked for it, once;
// a result is not looked at before the answer, and with none they are told to decide.
#[test]
fn a_question_goes_where_the_task_was_asked_for() {
    let e = env();
    let works = e.takes(&e.key).unwrap();
    e.asks("¿con desayuno o sin él?");
    assert!(task_work::asks(&e.d, &e.key));
    e.tick(0);
    e.tick(0);
    let turn = e.takes("viajes").unwrap();
    assert_eq!((turn.review(), turn.no_words()), (Some("t1"), true));
    let what = task_work::looks(&e.d, "t1").unwrap();
    assert_eq!(what.ask, clio_brain::pi::preprompt::QUESTION_ASK);
    assert!(what.ordered && what.data.ends_with("¿con desayuno o sin él?"));
    assert!(what.data.contains("búscame un hotel en Pasto"));
    // Done with all else meanwhile, it waits.
    chat::ended(&e.d, &e.key, works, &Outcome::Done);
    e.tick(0);
    assert_eq!(e.is(), (TaskState::Trabajando, Phase::Working));
    assert!(e.question().is_some() && !chat::asked(&e.d, &e.key));
    chat::ended(&e.d, "viajes", turn, &Outcome::Done);
    assert!(e.takes("viajes").is_none(), "once");
    e.tick(0);
    e.tick(0);
    assert!(e.question().is_none());
    let told = e.takes(&e.key).unwrap();
    let brief = told.brief().unwrap();
    assert_eq!(
        (brief.text.as_str(), brief.go),
        (clio_brain::pi::preprompt::NO_ANSWER, Some(Go::More))
    );
    chat::ended(&e.d, &e.key, told, &Outcome::Done);
    e.tick(0);
    assert_eq!(e.is().1, Phase::Reviewing);
}

// A turn there that failed is tried again, each time later, and then they decide.
#[test]
fn a_question_whose_turn_failed_goes_again() {
    let e = env();
    e.takes(&e.key).unwrap();
    e.asks("¿?");
    let broke = Outcome::Failed("the model is out".into());
    for n in 0..usize::from(MAX_TRIES) {
        let wait = n.checked_sub(1).map_or(0, |n| WAITS_MS[n]);
        if n > 0 {
            e.tick(wait - 5_000);
            assert!(e.takes("viajes").is_none(), "{n}: not yet");
        }
        e.tick(wait + 1);
        let turn = e.takes("viajes").unwrap();
        chat::ended(&e.d, "viajes", turn, &broke);
    }
    assert!(e.question().is_some());
    e.tick(0);
    assert!(e.question().is_none() && chat::asked(&e.d, &e.key));
}

// What only the person can answer waits for them, however long; what they write where it is done
// answers it too.
#[test]
fn a_question_left_for_the_person_waits_for_them() {
    let e = env();
    e.asks("¿cuál de los dos?");
    e.change(|t| {
        t.state = TaskState::ListoParaTi;
        t.work.as_mut().unwrap().question.as_mut().unwrap().person = true;
    });
    // It goes on with the rest, and the board says still that it waits for them.
    e.works(&Outcome::Done);
    e.tick(0);
    e.tick(WAITS_MS[0]);
    assert_eq!(e.is(), (TaskState::ListoParaTi, Phase::Working));
    assert!(e.takes("viajes").is_none() && !chat::asked(&e.d, &e.key));
    let word = task_work::word(&e.task().work.unwrap());
    assert_eq!(word.as_deref(), Some("waits for your answer"));
    task_work::heard(&e.d, &e.key);
    assert!(e.question().is_none());
    assert_eq!(e.is().0, TaskState::Trabajando);
    e.tick(0);
    assert_eq!(e.is().1, Phase::Reviewing);
}

// Stopped by the person, nothing of what it asked is left.
#[test]
fn a_stopped_task_asks_nothing() {
    let e = env();
    e.asks("¿?");
    task_work::stop(&e.d, &e.key);
    assert_eq!(e.is(), (TaskState::Detenida, Phase::Over));
    assert!(e.question().is_none() && task_work::looks(&e.d, "t1").is_none());
}

// S-100: a turn that ends while the page looks at its task, read before that, did not die: its result
// is looked at now, not after the wait of a failure; and one settled meanwhile is left as it is.
#[test]
fn a_turn_that_ends_during_the_look_did_not_die() {
    let e = env();
    let works = e.takes(&e.key).unwrap();
    let before = e.task();
    chat::ended(&e.d, &e.key, works, &Outcome::Done);
    task_work::look(&e.d, &before, now_ms());
    assert_eq!(e.is().1, Phase::Reviewing);
    let look = e.takes("viajes").unwrap();
    assert_eq!(look.review(), Some("t1"));
    let before = e.task();
    e.change(|t| {
        t.state = TaskState::Resuelta;
        t.work.as_mut().unwrap().phase = Phase::Over;
    });
    chat::ended(&e.d, "viajes", look, &Outcome::Done);
    task_work::look(&e.d, &before, now_ms());
    assert_eq!(e.is(), (TaskState::Resuelta, Phase::Over));
    assert!(e.task().work.unwrap().ended.is_none());
}

// S-100: the person's yes came while a turn worked and a limit cut that turn: the answer, held there for
// their next message, is nobody at work. The task goes on by itself, or is looked at, as with no answer.
#[test]
fn an_answer_that_a_limit_holds_does_not_hold_its_task() {
    let run = "20261201-aaaa";
    let cut = |o: &Outcome, stop: &str| {
        let e = env();
        session(&e.d, run, Some(&e.key), None, &[("user", "haz")]);
        waits_for_a_yes(&e, "ab12");
        let t = e.takes(&e.key).unwrap();
        let p = super::super::super::pending::state(&e.d).join("pending/ab12.json");
        let mut p: Value = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
        p["run"] = json!(run);
        chat::answered(&e.d, &serde_json::from_value(p).unwrap(), true);
        e.change(|t| t.pending.clear());
        std::fs::write(e.d.runs.join(run).join("stopped.json"), stop).unwrap();
        chat::ended(&e.d, &e.key, t, o);
        e
    };
    let stopped = |e: &Env| e.d.runs.join(run).join("stopped.json").exists();
    let up = Outcome::Stopped("a limit cut her turn: x".into());
    let broke = Outcome::Failed("Prompt is too long".into());

    let e = cut(&up, "\"Time\"");
    e.tick(0);
    assert_eq!((e.is().1, stopped(&e)), (Phase::Queued, false));
    let t = e.takes(&e.key).unwrap();
    assert!(t.after_yes(), "the answer goes first");
    chat::ended(&e.d, &e.key, t, &Outcome::Done);
    assert_eq!(e.works(&Outcome::Done), Go::On);

    // Its model failed at the end of its time, and Clio asked for a change since (`task_start`).
    let e = cut(&broke, "\"Time\"");
    e.change(|t| {
        let w = t.work.as_mut().unwrap();
        (w.ended, w.tries, w.next_ms) = (None, 0, 0);
    });
    chat::hand(&e.d, &e.key, "viajes", "otra cosa", Some(Go::More)).unwrap();
    e.tick(0);
    e.tick(WAITS_MS[0] + 5_000);
    assert_eq!((e.is().1, stopped(&e)), (Phase::Queued, false));

    // A limit on what is spent holds it still: it is looked at as it is.
    let e = cut(&up, "\"DayCost\"");
    e.tick(0);
    assert_eq!((e.is().1, stopped(&e)), (Phase::Reviewing, true));
}
