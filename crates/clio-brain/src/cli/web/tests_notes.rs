//! The lines of Clio's own code in a channel's conversation: a turn that did not finish, what ran out
//! of time.
#![allow(clippy::unwrap_used)]

use serde_json::{Value, json};

use super::super::away::Outcome;
use super::super::channels as person_channels;
use super::super::home::Dirs;
use super::super::services::tests::dirs_in;
use super::tests_chat::session;
use super::*;

fn read(d: &Dirs, what: &str, query: &str) -> Value {
    let path = format!("/api/channels/principal/{what}");
    chat::route(d, "GET", &path, query, &Value::Null).unwrap().1
}

/// The newest page of `principal`: each line's role and text.
fn page(d: &Dirs, query: &str) -> Vec<(String, String)> {
    let v = read(d, "messages", query);
    let s = |m: &Value, k: &str| m[k].as_str().unwrap_or("").to_owned();
    (v["items"].as_array().unwrap().iter())
        .map(|m| (s(m, "role"), s(m, "text")))
        .collect()
}

fn unread(d: &Dirs) -> bool {
    let v = chat::route(d, "GET", "/api/channels", "", &Value::Null);
    v.unwrap().1["channels"][0]["unread"] == true
}

fn ends(d: &Dirs, o: &Outcome) -> Value {
    let t = chat::begin(d, "principal", "hola").unwrap();
    let after = read(d, "events", "after=0")["events"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["seq"]
        .clone();
    chat::ended(d, "principal", t, o);
    read(d, "events", &format!("after={after}"))["events"].clone()
}

// A turn that did not finish leaves one line in the conversation, there now and whenever it is opened,
// that does not say why, whatever cut it: also when it is Clio's own business. The person's own stop
// is only said to who looks, and one that left something for their yes says so.
#[test]
fn a_turn_that_did_not_finish_says_so_in_the_conversation() {
    let hers = "the judge flagged this conversation";
    assert!(super::super::away::hers(hers));
    for (o, outcome, cut) in [
        (Outcome::Done, "done", false),
        (Outcome::Left(1), "left", false),
        (Outcome::Failed("socket closed".into()), "stopped", true),
        (
            Outcome::Stopped("a limit cut her turn: steps".into()),
            "stopped",
            true,
        ),
        (Outcome::Stopped(hers.into()), "stopped", true),
        (
            Outcome::Stopped("you stopped her (the page)".into()),
            "stopped",
            false,
        ),
    ] {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        person_channels::all(&d);
        session(&d, "20261201-aaaa", None, None, &[("user", "hola")]);
        let before = page(&d, "");
        let ev = ends(&d, &o);
        let last = ev.as_array().unwrap().last().unwrap();
        assert_eq!(last["outcome"], outcome, "{o:?}: {ev}");
        assert_eq!(unread(&d), cut, "{o:?}");
        let mut want = before;
        if cut {
            want.push(("note".into(), chat::cut_note().into()));
        }
        assert_eq!(page(&d, ""), want, "{o:?}");
        assert_eq!(page(&d, ""), want, "read again: {o:?}");
        assert!(!unread(&d), "read: {o:?}");
        let all = format!("{ev} {}", read(&d, "messages", ""));
        for why in ["socket", "limit", "judge", "you stopped her"] {
            assert!(!all.contains(why), "{why}: {all}");
        }
    }
}

// Each line goes where it came among the messages; a page that begins after it does not show it, so
// the page never takes it for a message that joins two pages.
#[test]
fn a_line_is_drawn_where_it_came() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let said = [("user", "uno"), ("assistant", "dos"), ("user", "tres")];
    session(&d, "20261201-aaaa", None, None, &said);
    let ts = |n: usize| {
        let v = read(&d, "messages", "");
        v["items"][n]["ts"].as_i64().unwrap()
    };
    let (second, third) = (ts(1), ts(2));
    assert!(second < third);
    chat::note(&d, "principal", "vencido");
    let file = d.data.join("web/chat/principal.json");
    let mut s: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    s["notes"][0]["at_ms"] = json!(second);
    std::fs::write(&file, s.to_string()).unwrap();
    let roles = |q: &str| -> Vec<String> { page(&d, q).into_iter().map(|(r, _)| r).collect() };
    assert_eq!(roles(""), ["person", "clio", "note", "person"]);
    assert_eq!(roles("limit=1"), ["person"]);
}

// A line that comes with no turn running has every page open on the channel read it again; with one, its
// end does.
#[test]
fn a_line_reaches_the_page_open_on_the_channel() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    chat::note(&d, "principal", "vencido");
    let ends = |d: &Dirs| {
        let v = read(d, "events", "after=0");
        let all = v["events"].as_array().unwrap().clone();
        all.iter().filter(|e| e["kind"] == "turn_end").count()
    };
    assert_eq!(ends(&d), 1);
    let turn = chat::begin(&d, "principal", "hola").unwrap();
    chat::note(&d, "principal", "otro");
    assert_eq!(ends(&d), 1);
    chat::ended(&d, "principal", turn, &Outcome::Done);
    assert_eq!(ends(&d), 2);
    // At most the last ones are kept.
    for n in 0..30 {
        chat::note(&d, "principal", &format!("n{n}"));
    }
    let file = std::fs::read(d.data.join("web/chat/principal.json")).unwrap();
    let s: Value = serde_json::from_slice(&file).unwrap();
    let kept = s["notes"].as_array().unwrap();
    assert_eq!((kept.len(), &kept[19]["text"]), (20, &json!("n29")));
    let mut ids: Vec<i64> = kept.iter().map(|n| n["at_ms"].as_i64().unwrap()).collect();
    ids.dedup();
    assert_eq!(ids.len(), 20, "no two of one time");
}
