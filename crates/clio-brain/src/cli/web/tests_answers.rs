//! What the person answers on the page goes on in the conversation that asked for it (S-94): how it
//! waits in its channel's queue (`chat::answered`) and which turn takes it. No Pi runs here.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;

use clio_toolhost::pending::Pending;
use serde_json::{Value, json};

use super::super::super::away::Outcome;
use super::super::super::channels as person_channels;
use super::super::super::home::Dirs;
use super::super::super::services::tests::dirs_in;
use super::super::super::{lock_now, now_ms, pending};
use super::super::chat;
use super::super::tests::login;
use super::{
    Works, all_die, json_of, mark, page_events, post, record, refuse, serve_with, session,
    set_aside, started,
};

const RUN: &str = "r1";
const SAID: [(&str, &str); 2] = [("user", "uno"), ("assistant", "dos")];

/// Clio's data, principal's conversation in it.
fn world() -> (tempfile::TempDir, Dirs) {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    session(&d, RUN, None, None, &SAID);
    (t, d)
}

/// `run` set `id` aside and the person answers it on the page, as `api` tells it once it is done.
fn answers(d: &Dirs, id: &str, run: &str, yes: bool) {
    set_aside(d, id, run);
    let f = pending::state(d).join("pending").join(format!("{id}.json"));
    let mut v: Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
    v["state"] = if yes {
        json!({"done": {"exit_code": 0, "output_tail": "42 files"}})
    } else {
        json!("rejected")
    };
    std::fs::write(&f, v.to_string()).unwrap();
    let p: Pending = serde_json::from_value(v).unwrap();
    if yes {
        chat::approved(d, &p);
    } else {
        chat::answered(d, &p, false);
    }
}

/// The page's look with nothing kept from before, as the first of a server that just started:
/// whether it starts `principal`'s turn.
fn starts(d: &Dirs) -> bool {
    let before = started(d).len();
    chat::tick(d, &mut HashMap::new(), record);
    started(d).len() > before
}

/// The next turn's: its text, whether the person's yes alone starts it, and the answers it carries.
fn next(d: &Dirs) -> Option<(String, bool, Vec<String>)> {
    let t = chat::take(d, "principal").unwrap()?;
    let ids = t.queued.iter().filter_map(|q| q.answer.clone()).collect();
    let all = (t.text(), t.after_yes(), ids);
    chat::ended(d, "principal", t, &Outcome::Done);
    Some(all)
}

fn hers(ids: &[&str]) -> Option<(String, bool, Vec<String>)> {
    Some((String::new(), true, owned(ids)))
}

fn theirs(text: &str, ids: &[&str]) -> Option<(String, bool, Vec<String>)> {
    Some((text.into(), false, owned(ids)))
}

fn owned(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|i| (*i).to_owned()).collect()
}

/// What waits in principal was answered `ago` ms ago.
fn answered_ago(d: &Dirs, ago: i64) {
    let f = d.data.join("web/chat/principal.json");
    let mut s: Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
    for q in s["queue"].as_array_mut().unwrap() {
        q["at_ms"] = json!(now_ms() - ago);
    }
    std::fs::write(&f, s.to_string()).unwrap();
}

// S-94: a yes on the page starts one turn of Clio's own in the conversation that asked, with no
// message of the person's on the page; they count as there. What waits is on disk, so the page's
// server that restarted in between starts it, and a turn that died before the model heard gives it
// back; once told, it is never told again.
#[test]
fn a_yes_on_the_page_has_clio_go_on_once() {
    let (_t, d) = world();
    assert!(!starts(&d) && chat::said_in(&d, "principal") == (false, 0));
    answers(&d, "a1", RUN, true);
    let (waits, word_ms) = chat::said_in(&d, "principal");
    assert!(waits && now_ms() - word_ms < 60_000);
    assert!(!chat::any_waits(&d), "no message of theirs");
    let (_, ev) = page_events(&d);
    assert_eq!((&ev["queued"], &ev["running"]), (&json!(0), &json!(false)));
    let mut kicked = HashMap::new();
    assert!(!chat::tick(&d, &mut kicked, record));
    chat::tick(&d, &mut kicked, record);
    assert_eq!(started(&d), ["principal"], "once while it starts");

    assert!(starts(&d), "a server that just started");
    drop(chat::take(&d, "principal").unwrap().unwrap());
    all_die(&d);
    assert!(starts(&d), "the turn died before it was told");
    assert_eq!(next(&d), hers(&["a1"]));
    assert!(next(&d).is_none() && !starts(&d));
    let (_, ev) = page_events(&d);
    assert!(!ev.to_string().contains(r#""kind":"error""#), "{ev}");
}

// S-94: several answers in a row make one turn. It waits while another item of the conversation
// waits for the person, 20 s after their last yes at most (never for a clock that went back), and
// the terminal that holds the conversation waits the same.
#[test]
fn a_yes_waits_for_the_other_cards_of_its_conversation() {
    let (_t, d) = world();
    set_aside(&d, "o1", "another");
    answers(&d, "a1", RUN, true);
    assert!(starts(&d), "another conversation's card is nothing of it");

    set_aside(&d, "w1", RUN);
    assert!(!starts(&d) && chat::signed_here(&d, RUN).is_empty());
    answers(&d, "w1", RUN, false);
    assert!(starts(&d));
    assert_eq!(next(&d), hers(&["a1", "w1"]), "the no goes with it");

    set_aside(&d, "w2", RUN);
    answers(&d, "a2", RUN, true);
    answered_ago(&d, 15_000);
    assert!(!starts(&d));
    answers(&d, "a3", RUN, true);
    answered_ago(&d, 21_000);
    assert!(starts(&d), "w2 waits still");
    answered_ago(&d, -3_600_000);
    assert!(starts(&d), "the clock went back");
    // The person's message waits for nobody, and takes what came of the answers with it.
    answered_ago(&d, 0);
    chat::queue(&d, "principal", "sigue", "c1").unwrap();
    assert!(starts(&d));
    assert_eq!(next(&d), theirs("sigue", &["a2", "a3"]));
}

// S-94: a no starts nothing, holds nothing of the channel, and goes with whatever turn comes next.
#[test]
fn a_no_alone_starts_nothing() {
    let (_t, d) = world();
    answers(&d, "n1", RUN, false);
    assert!(chat::tick(&d, &mut HashMap::new(), record) && started(&d).is_empty());
    assert!(next(&d).is_none() && !chat::said_in(&d, "principal").0);
    chat::queue(&d, "principal", "otra cosa", "c1").unwrap();
    assert_eq!(next(&d), theirs("otra cosa", &["n1"]));
    answers(&d, "n2", RUN, false);
    answers(&d, "a1", RUN, true);
    assert!(starts(&d));
    assert_eq!(next(&d), hers(&["n2", "a1"]));

    person_channels::act(&d, &["new", "casa"]).unwrap();
    session(&d, "r2", Some("casa"), None, &SAID);
    let gone = || {
        let path = "/api/channels/casa/delete";
        chat::route(&d, "POST", path, "", &json!({"confirm": true}))
            .unwrap()
            .0
    };
    answers(&d, "a2", "r2", true);
    assert_eq!(gone(), 409, "its turn waits");
    std::fs::remove_file(d.data.join("web/chat/casa.json")).unwrap();
    answers(&d, "n3", "r2", false);
    assert_eq!(gone(), 200, "a no keeps no channel");
}

// S-94: what came of an answer is only for the conversation that set the item aside, while it is its
// channel's: nothing when a mark holds it, when the channel went on in another, or when the person
// began a new one, before the answer or after.
#[test]
fn an_answer_never_reaches_another_conversation() {
    let (_t, d) = world();
    for what in ["suspect", clio_toolhost::UNJUDGED] {
        mark(&d, RUN, Some(what));
        answers(&d, "a1", RUN, true);
        assert!(!starts(&d) && next(&d).is_none(), "{what}");
        mark(&d, RUN, None);
    }
    answers(&d, "a2", "nobody", true);
    assert!(next(&d).is_none(), "no channel's");

    answers(&d, "a3", RUN, true);
    assert_eq!(chat::new_session(&d, "principal", &|_| ()).0, 200);
    answers(&d, "a4", RUN, true);
    assert!(!starts(&d) && next(&d).is_none(), "they left it");
    session(&d, "r2", None, Some(RUN), &SAID);
    answers(&d, "a5", RUN, true);
    assert!(!starts(&d) && next(&d).is_none(), "the channel is in r2");

    answers(&d, "a6", "r2", true);
    let t = chat::take(&d, "principal").unwrap().unwrap();
    assert_eq!(chat::answers_of(&d, &t.queued, "r2"), ["a6"]);
    assert!(chat::answers_of(&d, &t.queued, RUN).is_empty());
}

// S-94: a turn that runs in the channel is not cut for a yes nor runs with it at once: its turn
// comes after. One Clio began with nobody asking gives way to it, as to a message.
#[test]
fn a_yes_waits_for_the_turn_that_runs_there() {
    let (_t, d) = world();
    let wants = d.runs.join(RUN).join("person.wants");
    let works = Works::new(&d, RUN, "web");
    answers(&d, "a1", RUN, true);
    assert!(!starts(&d) && !wants.exists());
    drop(works);
    let works = Works::new(&d, RUN, "further");
    assert!(!starts(&d) && wants.exists());
    drop(works);
    assert!(starts(&d));
    // A limit cut a turn there: it goes with the person's next message, and holds nothing.
    let cut = d.runs.join(RUN).join("stopped.json");
    std::fs::write(&cut, "{}").unwrap();
    assert!(chat::tick(&d, &mut HashMap::new(), record) && !starts(&d));
}

// S-94: an answer whose turn could not run, or was dropped by the person's stop, is not lost nor
// tried for ever: it goes with their next message. No error of it is on the page.
#[test]
fn an_answer_whose_turn_did_not_run_goes_with_the_next_message() {
    let (_t, d) = world();
    let not_run = || {
        let t = chat::take(&d, "principal").unwrap().unwrap();
        chat::ended(&d, "principal", t, &Outcome::NotRun("no key".into()));
    };
    let dies = || {
        for _ in 0..3 {
            drop(chat::take(&d, "principal").unwrap().unwrap());
            all_die(&d);
        }
    };
    let no_start = || {
        chat::tick(&d, &mut HashMap::new(), refuse);
    };
    let stop = || {
        let path = "/api/channels/principal/stop";
        chat::route(&d, "POST", path, "", &json!({})).unwrap();
    };
    let fails: [&dyn Fn(); 4] = [&not_run, &dies, &no_start, &stop];
    for (n, fail) in fails.into_iter().enumerate() {
        let (id, c) = (format!("a{n}"), format!("c{n}"));
        answers(&d, &id, RUN, true);
        fail();
        assert!(!starts(&d) && next(&d).is_none(), "{n}");
        let (_, ev) = page_events(&d);
        assert!(!ev.to_string().contains(r#""kind":"error""#), "{n}: {ev}");
        chat::queue(&d, "principal", "sigue", &c).unwrap();
        assert_eq!(next(&d), theirs("sigue", &[&id]), "{n}");
    }
}

// A queue an older Clio left on disk, whose items say nothing of answers, reads as it was, and an
// answer joins it.
#[test]
fn an_older_queue_reads_and_an_answer_joins_it() {
    let (_t, d) = world();
    let f = d.data.join("web/chat/principal.json");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    let old = json!({"next_turn": 3, "seq": 9, "queue": [
        {"client_id": "signin:notion", "text": "", "at_ms": 1, "sign_in": "notion"},
        {"client_id": "c1", "text": "uno", "at_ms": 1}]});
    std::fs::write(&f, old.to_string()).unwrap();
    answers(&d, "a1", RUN, true);
    let t = chat::take(&d, "principal").unwrap().unwrap();
    assert_eq!(
        (t.turn, t.text().as_str(), t.after_yes()),
        (3, "uno", false)
    );
    assert_eq!(t.sign_ins().collect::<Vec<_>>(), ["notion"]);
    assert_eq!(chat::answers_of(&d, &t.queued, RUN), ["a1"]);
}

// S-94: the terminal holds the conversation: the page starts no turn there, and the chat hears of
// the answers as of its own boxes', a yes starting its turn and a no not. Once, and none in a marked
// conversation; the person's message still waits for it as theirs.
#[test]
fn the_terminal_takes_the_answers_of_its_conversation() {
    use super::super::super::chat::local::TestChat;
    use super::super::super::tui::app::{Bg, Input};
    use super::super::super::tui::signed_on_page;
    let (_t, d) = world();
    let s = TestChat::new(d.clone(), "s1");
    let hears = || {
        let (tx, rx) = std::sync::mpsc::channel();
        signed_on_page(&d, &*s, RUN, &tx);
        drop(tx);
        rx.iter()
            .map(|i| match i {
                Input::Bg(Bg::ChatAnswered(Ok(note), yes)) => (note, yes),
                _ => panic!("an answer"),
            })
            .collect::<Vec<_>>()
    };
    let lock = std::fs::File::create(d.runs.join(RUN).join("session.lock")).unwrap();
    assert!(lock_now(&lock));
    answers(&d, "n1", RUN, false);
    answers(&d, "a1", RUN, true);
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    assert!(!starts(&d));
    let heard = hears();
    assert_eq!(heard.len(), 2, "{heard:?}");
    assert!(heard[0].0.contains("n1") && !heard[0].1, "{heard:?}");
    let (note, yes) = &heard[1];
    assert!(note.contains("a1") && note.contains("42 files") && *yes);
    assert_eq!(hears(), []);
    let (_, t) = chat::taken_by(&d, RUN).unwrap().unwrap();
    assert_eq!((t.text().as_str(), t.queued.len()), ("hola", 1));

    answers(&d, "a2", RUN, true);
    mark(&d, RUN, Some("suspect"));
    assert_eq!(hears(), []);
}

// S-94: through the page's own routes: two yeses at once to one card (a double click, two windows)
// run it once and are one answer, and a no is one too.
#[test]
fn a_double_click_is_one_answer() {
    let (_t, d) = world();
    let st = pending::state(&d);
    set_aside(&d, "n1", RUN);
    let item = |id: &str, tool: &str, args: Value| {
        let action = clio_node::Action {
            id: String::new(),
            tool: tool.into(),
            args: args.clone(),
        };
        let now = now_ms();
        let mut v = json!({"id": id, "class": "delete", "tool": tool, "args": args,
            "hash": action.hash(), "what": "", "run": RUN, "session": "s1", "created_ms": now,
            "expires_ms": now + 3_600_000, "state": "waiting"});
        let p: Pending = serde_json::from_value(v.clone()).unwrap();
        v["what"] = json!(clio_toolhost::pending::shown(&p));
        std::fs::write(st.join(format!("pending/{id}.json")), v.to_string()).unwrap();
    };
    std::fs::create_dir_all(&d.home).unwrap();
    let write = json!({"path": d.home.join("nota.txt"), "content": "hola"});
    item("a1", "fs_write", write);

    let r = serve_with(&d, record);
    let (cookie, csrf) = login(&r);
    let who = (cookie.as_str(), csrf.as_str());
    let no = post(&r, "/api/pending/n1/reject", who, &json!({}));
    assert_eq!(no.status, 200, "{}", no.body);
    // As the page showed the one that waits.
    let shown = || {
        let list = super::super::status::pending_list(&d);
        json!({"digest": list["items"][0]["digest"], "window": false})
    };
    let yes = shown();
    let click = || post(&r, "/api/pending/a1/approve", who, &yes);
    let (one, two) = std::thread::scope(|s| {
        let other = s.spawn(click);
        (click(), other.join().unwrap())
    });
    let ran = |g: &super::Got| g.status == 200 && json_of(g)["done"][0]["said"].is_string();
    assert!(ran(&one) != ran(&two), "{} {}", one.body, two.body);
    let written = std::fs::read_to_string(d.home.join("nota.txt"));
    assert_eq!(written.unwrap(), "hola");
    assert_eq!(next(&d), hers(&["n1", "a1"]));

    // A call to a server that is not there is closed as not run: it starts nothing, as a no.
    let call = clio_toolhost::mcp::call_text("time", "now", &json!({}));
    let args = json!({"server": "time", "tool": "now", "arguments": {}, "version": "1",
        "call": call});
    item("m1", "mcp_call", args);
    let said = post(&r, "/api/pending/m1/approve", who, &shown());
    assert!(said.body.contains("not run"), "{}", said.body);
    assert!(!starts(&d) && next(&d).is_none());
    chat::queue(&d, "principal", "sigue", "c1").unwrap();
    assert_eq!(next(&d), theirs("sigue", &["m1"]));
}
