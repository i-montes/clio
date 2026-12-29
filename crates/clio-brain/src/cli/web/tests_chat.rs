//! The page's chat through the real server (plan 2026-12-21, fase 6a): channels, the person's
//! messages queued for a turn run apart, its events after a `seq`, and the history across a
//! channel's sessions. No Pi runs here: the turn's start is a test's own.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use clio_toolhost::tasks::{self as store, By, Task, TaskState};
use serde_json::{Value, json};

use super::super::channels as person_channels;
use super::super::home::Dirs;
use super::super::services::tests::dirs_in;
use super::super::{Res, lock_now, tasks};
use super::tests::{Got, Running, call, get, login};
use super::*;

#[path = "tests_answers.rs"]
mod answers;
#[path = "tests_tasks.rs"]
mod tests_tasks;

/// The turns the tests' server started, by data folder and channel.
static STARTED: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

pub(super) fn record(d: &Dirs, key: &str, _: &super::super::away::AwayWhy) -> Res<()> {
    STARTED
        .lock()
        .unwrap()
        .push((d.data.clone(), key.to_owned()));
    Ok(())
}

fn refuse(_: &Dirs, _: &str, _: &super::super::away::AwayWhy) -> Res<()> {
    Err("no service manager here".into())
}

pub(super) fn started(d: &Dirs) -> Vec<String> {
    STARTED
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| *p == d.data)
        .map(|(_, k)| k.clone())
        .collect()
}

pub(super) fn serve_with(d: &Dirs, turn: chat::Start) -> Running {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let code = auth::mint(d, CODE_TTL).unwrap();
    let opts = Opts {
        port,
        doctor: |_| super::super::doctor::Report::default(),
        log: |_| {},
        model: |_| EmbedModel::none(),
        tailnet: None,
        proc: tailnet::PROC,
        stop: Arc::default(),
        turn,
        push: |_, _| Err("no push in tests".into()),
    };
    let dd = d.clone();
    let done = std::thread::spawn(move || serve(l, dd, &opts));
    Running { port, code, done }
}

pub(super) fn post(r: &Running, path: &str, (cookie, csrf): (&str, &str), body: &Value) -> Got {
    let origin = auth::origin(r.port);
    call(
        r.port,
        "POST",
        path,
        &[
            ("Cookie", cookie),
            (auth::HEADER, csrf),
            ("Origin", &origin),
            ("Content-Type", "application/json"),
        ],
        &body.to_string(),
    )
}

fn json_of(g: &Got) -> Value {
    serde_json::from_str(&g.body).unwrap()
}

/// A host-mode run `id` of `channel` (`None`: principal) going on from the session `previous`,
/// and its Pi file with `messages` (role, text), each entry the child of the one before.
pub(super) fn session(
    d: &Dirs,
    id: &str,
    channel: Option<&str>,
    previous: Option<&str>,
    messages: &[(&str, &str)],
) -> String {
    let dir = d.runs.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let mut meta = json!({"id": id, "workspace": d.home, "instruction": "Pi session",
        "created_ms": 0, "host": true, "channel": channel, "previous": previous});
    if channel.is_none() {
        meta.as_object_mut().unwrap().remove("channel");
    }
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    let sessions = super::super::pi::paths(d).sessions_dir();
    std::fs::create_dir_all(&sessions).unwrap();
    let mut lines = vec![
        json!({"type": "session", "version": 3, "id": id,
            "timestamp": "2026-12-01T10:00:00.000Z", "cwd": d.home})
        .to_string(),
    ];
    let mut parent = Value::Null;
    for (n, (role, text)) in messages.iter().enumerate() {
        let eid = format!("{id}-{n}");
        lines.push(
            json!({"type": "message", "id": eid, "parentId": parent,
                "timestamp": "2026-12-01T10:00:01.000Z",
                "message": {"role": role, "content": [{"type": "text", "text": text}],
                    "timestamp": 1_000 + n}})
            .to_string(),
        );
        parent = json!(eid);
    }
    let file = sessions.join(format!("{id}.jsonl"));
    std::fs::write(&file, lines.join("\n") + "\n").unwrap();
    file.display().to_string()
}

/// An item set aside by run `run`, waiting.
fn set_aside(d: &Dirs, id: &str, run: &str) {
    let dir = super::super::pending::state(d).join("pending");
    std::fs::create_dir_all(&dir).unwrap();
    let now = super::super::now_ms();
    let p = json!({
        "id": id, "class": "send", "tool": "exec", "args": {"command": "ls"}, "hash": "h",
        "what": "", "run": run, "session": "s1", "created_ms": now,
        "expires_ms": now + 3_600_000, "state": "waiting",
    });
    std::fs::write(dir.join(format!("{id}.json")), p.to_string()).unwrap();
}

/// Waits (5 s at most) until `f` holds.
fn soon(f: impl Fn() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

// The person makes, renames and archives a channel from the page through `channels::act`, the
// terminal's own path; a write without the page's `Origin`, a bad name or a bad body does nothing.
#[test]
fn the_person_makes_renames_and_archives_channels_from_the_page() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let r = serve_with(&d, record);
    let (cookie, csrf) = login(&r);
    let s = (cookie.as_str(), csrf.as_str());
    let all = json_of(&get(&r, "/api/channels", &cookie, &csrf));
    assert_eq!(all["channels"][0]["key"], "principal", "{all}");
    assert_eq!(all["channels"][0]["main"], true);
    // No `Origin`: refused, nothing made.
    let got = call(
        r.port,
        "POST",
        "/api/channels",
        &[
            ("Cookie", &cookie),
            (auth::HEADER, &csrf),
            ("Content-Type", "application/json"),
        ],
        r#"{"name":"contador"}"#,
    );
    assert_eq!(got.status, 403);
    assert!(person_channels::key_of(&d, "contador").is_err());
    let made = post(
        &r,
        "/api/channels",
        s,
        &json!({"name": "contador", "purpose": "las facturas"}),
    );
    assert_eq!(made.status, 200, "{}", made.body);
    assert_eq!(json_of(&made)["key"], "contador");
    for bad in [
        json!({"name": "Mal\nnombre"}),
        json!({"name": "Contador"}),
        json!({"name": "casa", "purpose": 5}),
        json!({"name": "casa", "icon": "bomb"}),
        json!({"name": "casa", "color": "red"}),
        json!({"name": "casa", "color": 3}),
    ] {
        let got = post(&r, "/api/channels", s, &bad);
        assert!(matches!(got.status, 400 | 422), "{bad}: {}", got.body);
    }
    assert!(person_channels::key_of(&d, "casa").is_err(), "nothing made");
    // A free name, its icon and colour: the key comes from the name.
    let made = post(
        &r,
        "/api/channels",
        s,
        &json!({"name": "Planificación del cuarto trimestre", "icon": "calendar", "color": "teal"}),
    );
    assert_eq!(made.status, 200, "{}", made.body);
    let key = "planificacion-del-cuarto-trimestre";
    assert_eq!(json_of(&made)["key"], key);
    let all = json_of(&get(&r, "/api/channels", &cookie, &csrf));
    let c = &all["channels"][2];
    assert_eq!(
        (&c["name"], &c["icon"], &c["color"]),
        (
            &json!("Planificación del cuarto trimestre"),
            &json!("calendar"),
            &json!("teal")
        ),
        "{all}"
    );
    assert_eq!(
        (&all["channels"][0]["icon"], &all["channels"][0]["color"]),
        (&json!("chat"), &Value::Null)
    );
    let style = |k: &str, b: Value| post(&r, &format!("/api/channels/{k}/edit"), s, &b).status;
    assert_eq!(style(key, json!({"color": "lilac"})), 200);
    assert_eq!(style(key, json!({"icon": null})), 200);
    assert_eq!(style(key, json!({"icon": "../x"})), 422);
    assert_eq!(style(key, json!({"color": 1})), 400);
    let c = clio_toolhost::channels::get(&person_channels::dir(&d), key).unwrap();
    assert_eq!((c.icon, c.color.as_deref()), (None, Some("lilac")));
    assert_eq!(style("principal", json!({"color": "blue"})), 422);
    // Name, purpose, instructions and group at once, or nothing.
    let e = json!({"name": "Plan", "purpose": "metas", "instructions": "Sin tablas.", "group": "Trabajo"});
    assert_eq!(style(key, e), 200);
    assert_eq!(style(key, json!({"name": "Otro", "purpose": "a\nb"})), 422);
    assert_eq!(style(key, json!({"name": null})), 400);
    let order = json!({"keys": [key, "contador"]});
    assert_eq!(
        post(&r, "/api/channels/principal/order", s, &order).status,
        200
    );
    let all = json_of(&get(&r, "/api/channels", &cookie, &csrf));
    let c = &all["channels"][1];
    assert_eq!(
        (
            &c["key"],
            &c["name"],
            &c["purpose"],
            &c["instructions"],
            &c["group"]
        ),
        (
            &json!(key),
            &json!("Plan"),
            &json!("metas"),
            &json!("Sin tablas."),
            &json!("Trabajo")
        ),
        "{all}"
    );
    assert_eq!(style(key, json!({"group": null})), 200);
    assert_eq!(
        post(
            &r,
            "/api/channels/principal/order",
            s,
            &json!({"keys": ["contador"]})
        )
        .status,
        200
    );
    // Deleted only when said so, never with a message waiting, and never principal.
    let delete = |k: &str, b: Value| post(&r, &format!("/api/channels/{k}/delete"), s, &b).status;
    let yes = json!({"confirm": true});
    assert_eq!(delete(key, json!({})), 409);
    assert_eq!(delete("principal", yes.clone()), 422);
    let m = json!({"text": "hola", "client_id": "c1"});
    assert_eq!(
        post(&r, &format!("/api/channels/{key}/send"), s, &m).status,
        200
    );
    assert_eq!(delete(key, yes.clone()), 409);
    // Taken, it is not over until its turn ends.
    let taken = chat::take(&d, key).unwrap().unwrap();
    assert_eq!(delete(key, yes.clone()), 409);
    chat::ended(&d, key, taken, &super::super::away::Outcome::Done);
    assert_eq!(delete(key, yes), 200);
    assert!(person_channels::key_of(&d, key).is_err());
    assert!(!d.data.join(format!("web/chat/{key}.json")).exists());
    assert_eq!(post(&r, "/api/channels", s, &json!({"x": 1})).status, 400);
    let got = post(
        &r,
        "/api/channels/contador/rename",
        s,
        &json!({"to": "cuentas"}),
    );
    assert_eq!(got.status, 200, "{}", got.body);
    assert_eq!(
        post(&r, "/api/channels/contador/archive", s, &json!({})).status,
        200
    );
    let all = json_of(&get(&r, "/api/channels", &cookie, &csrf));
    let c = &all["channels"][1];
    assert_eq!(
        (&c["key"], &c["name"], &c["archived"]),
        (&json!("contador"), &json!("cuentas"), &json!(true)),
        "{all}"
    );
    assert_eq!(c["purpose"], "las facturas");
    assert_eq!(
        post(&r, "/api/channels/contador/unarchive", s, &json!({})).status,
        200
    );
    assert_eq!(
        post(&r, "/api/channels/casa/archive", s, &json!({})).status,
        404
    );
    assert_eq!(
        post(&r, "/api/channels/principal/archive", s, &json!({})).status,
        422
    );
    assert_eq!(post(&r, "/api/shutdown", s, &json!({})).status, 200);
}

// A message goes in once however often the page retries it (its client id), waits with at most
// 8 others, and its turn is started apart; a stop drops what waits. What is not a message is
// refused before anything is kept.
#[test]
fn a_message_is_queued_once_and_its_turn_is_started_apart() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::act(&d, &["new", "contador"]).unwrap();
    let r = serve_with(&d, record);
    let (cookie, csrf) = login(&r);
    let s = (cookie.as_str(), csrf.as_str());
    let send = |text: &str, id: &str| {
        post(
            &r,
            "/api/channels/contador/send",
            s,
            &json!({"text": text, "client_id": id}),
        )
    };
    let long = "x".repeat(chat::MAX_TEXT + 1);
    for (text, id) in [
        ("  ", "c1"),
        (long.as_str(), "c1"),
        ("hola", "a b"),
        ("hola", ""),
    ] {
        assert_eq!(send(text, id).status, 400, "{id}");
    }
    assert_eq!(
        post(
            &r,
            "/api/channels/contador/send",
            s,
            &json!({"text": "hola"})
        )
        .status,
        400
    );
    assert_eq!(
        post(
            &r,
            "/api/channels/casa/send",
            s,
            &json!({"text": "hola", "client_id": "c1"})
        )
        .status,
        404
    );
    let first = send("hola", "c1");
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(json_of(&first)["turn"], 1);
    assert_eq!(
        json_of(&send("hola", "c1"))["turn"],
        1,
        "the retry is the same"
    );
    // The server's own look starts the channel's turn apart, once.
    assert!(soon(|| started(&d) == ["contador"]), "{:?}", started(&d));
    for n in 2..=8 {
        assert_eq!(send("más", &format!("c{n}")).status, 200);
    }
    assert_eq!(send("una de más", "c9").status, 429);
    let ev = json_of(&get(
        &r,
        "/api/channels/contador/events?after=0",
        &cookie,
        &csrf,
    ));
    assert_eq!(
        (&ev["queued"], &ev["running"]),
        (&json!(8), &json!(true)),
        "{ev}"
    );
    let stop = post(&r, "/api/channels/contador/stop", s, &json!({}));
    assert_eq!(json_of(&stop), json!({"stopped": false, "dropped": 8}));
    let ev = json_of(&get(
        &r,
        "/api/channels/contador/events?after=0",
        &cookie,
        &csrf,
    ));
    assert_eq!(ev["queued"], 0);
    assert_eq!(
        get(&r, "/api/channels/contador/events?after=x", &cookie, &csrf).status,
        400
    );
    assert_eq!(post(&r, "/api/shutdown", s, &json!({})).status, 200);
}

// While the terminal holds the channel's conversation the page's server starts no turn: the
// terminal takes what waits (once per client id) as its next turn. Once it lets go the turn starts
// apart (not again while it starts), and a start that fails says why and drops what waited.
#[test]
fn a_turn_waits_for_the_terminal_and_a_failed_start_says_why() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    session(&d, "20261201-aaaa", None, None, &[("user", "hola")]);
    let lock = d.runs.join("20261201-aaaa/session.lock");
    std::fs::write(&lock, "").unwrap();
    let held = std::fs::File::open(&lock).unwrap();
    assert!(lock_now(&held));
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    let mut kicked = HashMap::new();
    chat::tick(&d, &mut kicked, record);
    assert!(started(&d).is_empty(), "the terminal holds it");
    let all = chat::route(&d, "GET", "/api/channels", "", &Value::Null)
        .unwrap()
        .1;
    assert!(all["channels"][0].get("open_elsewhere").is_none(), "{all}");
    // The terminal takes it; a run that is not the channel's conversation takes nothing.
    assert!(chat::taken_by(&d, "20261201-zzzz").unwrap().is_none());
    let (key, taken) = chat::taken_by(&d, "20261201-aaaa").unwrap().unwrap();
    assert_eq!((key.as_str(), taken.turn), ("principal", 1));
    assert!(chat::taken_by(&d, "20261201-aaaa").unwrap().is_none());
    // The page retries the same message: its turn, and it does not wait again.
    assert_eq!(chat::queue(&d, "principal", "hola", "c1").unwrap().0, 1);
    chat::tick(&d, &mut kicked, record);
    assert!(started(&d).is_empty(), "the terminal took it");
    let ev = chat::route(
        &d,
        "GET",
        "/api/channels/principal/events",
        "",
        &Value::Null,
    )
    .unwrap()
    .1;
    assert_eq!(
        (&ev["events"][0]["client_ids"], &ev["events"][0]["text"]),
        (&json!(["c1"]), &json!("hola")),
        "{ev}"
    );
    assert_eq!((&ev["running"], &ev["queued"]), (&json!(true), &json!(0)));
    chat::ended(&d, &key, taken, &super::super::away::Outcome::Done);
    chat::queue(&d, "principal", "otra", "c2").unwrap();
    drop(held);
    chat::tick(&d, &mut kicked, record);
    chat::tick(&d, &mut kicked, record);
    assert_eq!(started(&d), ["principal"], "once");
    // A start that fails: an error event with the messages it carried, and nothing waits.
    person_channels::act(&d, &["new", "casa"]).unwrap();
    chat::queue(&d, "casa", "hola", "k1").unwrap();
    // The same `kicked`: `principal` (still waiting, just started) is skipped, whatever order
    // the folder lists the channels in (APFS and ext4 differ).
    chat::tick(&d, &mut kicked, refuse);
    let ev = chat::route(
        &d,
        "GET",
        "/api/channels/casa/events",
        "after=0",
        &Value::Null,
    )
    .unwrap()
    .1;
    let e = &ev["events"][0];
    assert_eq!(
        (&e["kind"], &e["client_ids"]),
        (&json!("error"), &json!(["k1"])),
        "{ev}"
    );
    assert!(e["text"].as_str().unwrap().contains("no service manager"));
    assert_eq!(ev["queued"], 0);
}

// S-90: a new conversation begun on the page is the terminal's `/new`: it waits for Clio's turn and
// for what was sent, the current session closes with its summary when there is enough to say, and
// what was there stays above a line, until the next message brings the new session. With the summary
// being saved, that message does not wait; with the terminal there, it does.
#[test]
fn a_new_conversation_begins_from_the_page() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let handed = std::cell::RefCell::new(Vec::<String>::new());
    let new = || chat::new_session(&d, "principal", &|f| handed.borrow_mut().push(f.into())).0;
    let news = || page_events(&d).1["events"].as_array().unwrap().len();
    assert_eq!((new(), news()), (200, 0), "nothing to leave yet");
    let four = [("user", "uno"), ("assistant", "ok"), ("user", "dos")];
    let four = [&four[..], &[("user", "tres"), ("user", "cuatro")]].concat();
    let old = session(&d, "20261201-aaaa", None, None, &four);
    // As `/new`, it waits for the agent: for what was sent, and for the turn that took it.
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    assert_eq!(new(), 409);
    let turn = chat::take(&d, "principal").unwrap().unwrap();
    assert_eq!(new(), 409);
    chat::ended(&d, "principal", turn, &super::super::away::Outcome::Done);
    assert!(!chat::is_left(&d, "principal", "20261201-aaaa"));
    assert!(handed.borrow().is_empty());
    let had = news();
    assert_eq!((new(), new()), (200, 200));
    assert_eq!(*handed.borrow(), std::slice::from_ref(&old), "once");
    assert_eq!(news(), had + 1, "the open pages read it again");
    let line = format!("separator {}", crate::cli::tui::chat::new_session_note());
    let all = newest(&d);
    assert_eq!(
        (all.len(), &all[5]),
        (6, &line),
        "all of it, above the line"
    );
    // Its summary is being saved: the next message does not wait for it.
    let dir = d.runs.join("20261201-aaaa");
    std::fs::write(dir.join("session.lock"), "").unwrap();
    let held = std::fs::File::open(dir.join("session.lock")).unwrap();
    assert!(lock_now(&held));
    chat::queue(&d, "principal", "otra cosa", "c2").unwrap();
    let mut kicked = HashMap::new();
    chat::tick(&d, &mut kicked, record);
    assert!(started(&d).is_empty(), "the terminal holds it");
    assert!(chat::left_here(&d, "20261201-aaaa"), "and does it there");
    std::fs::write(dir.join("closer.pid"), std::process::id().to_string()).unwrap();
    chat::tick(&d, &mut kicked, record);
    assert_eq!(started(&d), ["principal"]);
    // The new one came.
    session(&d, "20261202-bbbb", None, Some(&old), &[("user", "nueva")]);
    let texts = chat::route(
        &d,
        "GET",
        "/api/channels/principal/messages",
        "",
        &json!({}),
    );
    let texts = texts.unwrap().1;
    let ids = texts["items"].as_array().unwrap().iter().map(|m| &m["id"]);
    let ids: Vec<_> = ids.map(|i| i.as_str().unwrap()).collect();
    assert_eq!(
        ids[4..],
        ["20261201-aaaa-4", "sep:20261202-bbbb", "20261202-bbbb-0"]
    );
    assert!(!chat::left_here(&d, "20261201-aaaa"), "done with");
}

// As the terminal reckons it, a session with little said closes with no summary, and one whose
// summary was saved needs as much again.
#[test]
fn a_short_conversation_closes_with_no_summary() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let ask = format!(
        "<clio-context>\nClio's request: {}\n</clio-context>",
        clio_brain::pi::preprompt::CLOSING_ASK
    );
    let said = |n: usize| vec![("user", "hola"); n];
    let after = |n: usize| [said(9), vec![("user", ask.as_str())], said(n)].concat();
    for (messages, hands) in [(said(3), 0), (said(4), 1), (after(3), 0), (after(4), 1)] {
        session(&d, "20261201-aaaa", None, None, &messages);
        let _ = std::fs::remove_file(d.data.join("web/chat/principal.json"));
        let handed = std::cell::Cell::new(0);
        let new = chat::new_session(&d, "principal", &|_| handed.set(handed.get() + 1));
        assert_eq!((new.0, handed.get()), (200, hands), "{}", messages.len());
    }
}

// A channel's first session has its run, held, from the start, but Pi writes its file only with
// the first reply: until then the page's turn waits for the terminal starting it, instead of
// starting a second first session beside it (2026-12-22, run `20261222-015102-4635`). A round's
// run is no channel's session.
#[test]
fn a_turn_waits_for_a_session_the_terminal_is_starting() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let run = |id: &str, instruction: &str| {
        let dir = d.runs.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let meta = json!({"id": id, "workspace": d.home, "instruction": instruction,
            "created_ms": 0, "host": true});
        std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
        std::fs::write(dir.join("session.lock"), "").unwrap();
        let f = std::fs::File::open(dir.join("session.lock")).unwrap();
        assert!(lock_now(&f));
        f
    };
    let _round = run("20261222-015000-0000", "Clio's round");
    let terminal = run("20261222-015102-4635", "Pi session");
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    let mut kicked = HashMap::new();
    chat::tick(&d, &mut kicked, record);
    assert!(
        started(&d).is_empty(),
        "the terminal is starting principal's session"
    );
    drop(terminal);
    chat::tick(&d, &mut kicked, record);
    assert_eq!(started(&d), ["principal"]);
}

// A turn takes what waits (said in `turn_start`), its events come after their `seq`, a turn
// that found the conversation held gives its messages back first, and a turn's event is Clio's
// text or a tool by its name, scrubbed of keys.
#[test]
fn a_turns_events_come_after_their_seq() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    chat::queue(&d, "principal", "uno", "c1").unwrap();
    chat::queue(&d, "principal", "dos", "c2").unwrap();
    let taken = chat::take(&d, "principal").unwrap().unwrap();
    assert_eq!((taken.turn, taken.text()), (1, "uno\n\ndos".to_owned()));
    assert!(chat::take(&d, "principal").unwrap().is_none());
    let key = format!("sk-ant-api03-{}", "K4".repeat(24));
    let delta = clio_brain::pi::rpc::Event::MessageUpdate {
        usage: None,
        kind: "text_delta".into(),
        delta: Some(format!("la llave es {key}")),
    };
    let s = clio_vault::Scrubber::default();
    chat::push(&d, "principal", chat::event_of(&delta, &s).unwrap());
    let tool = clio_brain::pi::rpc::Event::ToolStart {
        id: "1".into(),
        name: "bash".into(),
        args: json!({"command": format!("echo {key}")}),
    };
    chat::push(&d, "principal", chat::event_of(&tool, &s).unwrap());
    assert!(chat::event_of(&clio_brain::pi::rpc::Event::TurnEnd, &s).is_none());
    chat::put_back(&d, "principal", taken);
    let events = |after: &str| {
        chat::route(
            &d,
            "GET",
            "/api/channels/principal/events",
            after,
            &Value::Null,
        )
        .unwrap()
        .1
    };
    let all = events("after=0");
    assert!(!all.to_string().contains(&key), "{all}");
    let kinds: Vec<&str> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["turn_start", "text_delta", "tool", "turn_end"],
        "{all}"
    );
    assert_eq!(all["events"][0]["client_ids"], json!(["c1", "c2"]));
    assert_eq!(
        all["events"][2],
        json!({"kind": "tool", "name": "bash", "state": "start",
        "seq": 3, "at_ms": all["events"][2]["at_ms"]})
    );
    assert_eq!(all["events"][3]["outcome"], "waiting");
    assert_eq!(all["queued"], 2, "given back");
    assert_eq!(events("after=3")["events"].as_array().unwrap().len(), 1);
    // Taken again: a new turn, and its end.
    let again = chat::take(&d, "principal").unwrap().unwrap();
    assert_eq!(again.turn, 2);
    chat::ended(&d, "principal", again, &super::super::away::Outcome::Done);
    let last = events("after=4");
    assert_eq!(last["events"][1]["outcome"], "done", "{last}");
    assert_eq!(last["running"], false);
    // A turn whose model failed: the turn stopped, and why is not the page's to say.
    chat::queue(&d, "principal", "tres", "c3").unwrap();
    let failed = chat::take(&d, "principal").unwrap().unwrap();
    let why = format!("prompt-capture: no capture {}", "x".repeat(400));
    chat::ended(
        &d,
        "principal",
        failed,
        &super::super::away::Outcome::Failed(why),
    );
    let last = events("after=6");
    let ev = last["events"].as_array().unwrap();
    assert_eq!(
        (ev.len(), &ev[1]["outcome"]),
        (2, &json!("stopped")),
        "{last}"
    );
    assert!(!last.to_string().contains("prompt-capture"), "{last}");
}

// A page that opens the channel starts at the last events, not at the oldest ones (drawn as if they
// came now); with a turn running, at that turn's start, however many events it has: the next reads
// bring the rest of it.
#[test]
fn a_first_read_starts_at_the_latest() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    session(&d, "20261201-aaaa", None, None, &[("user", "hola")]);
    let lock = d.runs.join("20261201-aaaa/session.lock");
    std::fs::write(&lock, "").unwrap();
    let held = std::fs::File::open(&lock).unwrap();
    assert!(lock_now(&held));
    let events = |after: u64| {
        let q = format!("after={after}");
        let path = "/api/channels/principal/events";
        chat::route(&d, "GET", path, &q, &Value::Null).unwrap().1
    };
    let seqs = |v: &Value| -> Vec<u64> {
        let all = v["events"].as_array().unwrap();
        all.iter().map(|e| e["seq"].as_u64().unwrap()).collect()
    };
    let long = |words: &str| {
        let turn = chat::begin(&d, "principal", words).unwrap();
        for _ in 0..1100 {
            chat::push(&d, "principal", json!({"kind": "text_delta", "text": "a"}));
        }
        turn
    };
    let old = long("vieja");
    chat::ended(&d, "principal", old, &super::super::away::Outcome::Done);
    let first = events(0);
    assert_eq!(first["running"], false);
    assert_eq!(seqs(&first), (103..=1102).collect::<Vec<_>>());
    assert_eq!(first["events"][999]["kind"], "turn_end");
    assert_eq!(
        (&first["gap"], &first["more"]),
        (&json!(false), &json!(false))
    );
    // The turn running now, whole from its start.
    let _now = long("nueva");
    let first = events(0);
    assert_eq!(
        (&first["running"], &first["gap"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(
        first["events"][0]["text"], "nueva",
        "{}",
        first["events"][0]
    );
    assert_eq!(seqs(&first), (1103..=2102).collect::<Vec<_>>());
    assert_eq!(first["more"], true);
    let rest = events(2102);
    assert_eq!(seqs(&rest), (2103..=2203).collect::<Vec<_>>());
    assert_eq!(rest["more"], false);
}

// A turn of the terminal's own in a channel's conversation (the person typed, or Clio goes on)
// writes the page's events as the page's turn does: its words in `turn_start`, Clio's text scrubbed,
// its end; the page sees it run while the terminal holds the conversation. A run that is not the
// channel's current session is no channel's to write for.
#[test]
fn a_terminal_turn_writes_the_pages_events() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let a = session(&d, "20261201-aaaa", None, None, &[("user", "hola")]);
    let b = session(&d, "20261201-bbbb", None, Some(&a), &[("user", "y")]);
    // Written in the same moment (a fast disk): the head comes from the chain, not from mtimes.
    let same = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    for f in [&a, &b] {
        let f = std::fs::File::options().write(true).open(f).unwrap();
        f.set_modified(same).unwrap();
    }
    assert_eq!(chat::channel_of(&d, "20261201-aaaa"), None, "not its head");
    assert_eq!(
        chat::channel_of(&d, "20261201-bbbb").as_deref(),
        Some("principal")
    );
    let lock = d.runs.join("20261201-bbbb/session.lock");
    std::fs::write(&lock, "").unwrap();
    let held = std::fs::File::open(&lock).unwrap();
    assert!(lock_now(&held));
    let typed = chat::begin(&d, "principal", "desde la terminal").unwrap();
    let own = |d: &Dirs| chat::begin(d, "principal", "").unwrap();
    let key = format!("sk-ant-api03-{}", "K4".repeat(24));
    let delta = clio_brain::pi::rpc::Event::MessageUpdate {
        usage: None,
        kind: "text_delta".into(),
        delta: Some(format!("la llave es {key}")),
    };
    let s = clio_vault::Scrubber::default();
    chat::push(&d, "principal", chat::event_of(&delta, &s).unwrap());
    let events = || {
        chat::route(
            &d,
            "GET",
            "/api/channels/principal/events",
            "",
            &Value::Null,
        )
        .unwrap()
        .1
    };
    assert_eq!(events()["running"], true, "the terminal runs it");
    chat::ended(&d, "principal", typed, &super::super::away::Outcome::Done);
    let mine = own(&d);
    chat::ended(
        &d,
        "principal",
        mine,
        &super::super::away::Outcome::NotRun("pi".into()),
    );
    let all = events();
    assert!(!all.to_string().contains(&key), "{all}");
    let shown: Vec<(&str, &Value)> = all["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["kind"].as_str().unwrap(), &e["text"]))
        .collect();
    assert_eq!(
        shown[..3],
        [
            ("turn_start", &json!("desde la terminal")),
            (
                "text_delta",
                &json!(format!("la llave es {}", s.scrub(&key)))
            ),
            ("turn_end", &Value::Null),
        ],
        "{all}"
    );
    assert_eq!(
        (shown[3], shown[4].0, shown[5].0),
        (("turn_start", &Value::Null), "error", "turn_end"),
        "Clio's own turn has no words of the person: {all}"
    );
    assert_eq!(all["events"][2]["outcome"], "done");
    assert_eq!(all["running"], false);
    drop(held);
    // A session renewed from it (`meta.previous`), held and with no Pi file until its first reply,
    // is the channel's too.
    let next = d.runs.join("20261201-cccc");
    std::fs::create_dir_all(&next).unwrap();
    let meta = json!({"id": "20261201-cccc", "workspace": d.home, "instruction": "Pi session",
        "created_ms": 0, "host": true, "previous": b});
    std::fs::write(next.join("meta.json"), meta.to_string()).unwrap();
    std::fs::write(next.join("session.lock"), "").unwrap();
    let held = std::fs::File::open(next.join("session.lock")).unwrap();
    assert!(lock_now(&held));
    assert_eq!(
        chat::channel_of(&d, "20261201-cccc").as_deref(),
        Some("principal")
    );
}

// The page's stop cuts the turn the terminal runs in the channel, while it runs and with nothing
// said in it, in a session just begun (`/new`: no Pi file yet) too. One that came as its turn ended stays
// behind and never cuts a later turn, and with no turn running the page is told so.
#[test]
fn the_pages_stop_cuts_the_terminals_turn_and_no_later_one() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    session(&d, "20261130-aaaa", None, None, &[("user", "hola")]);
    let file = session(&d, "20261201-aaaa", None, None, &[("user", "hola")]);
    std::fs::remove_file(file).unwrap();
    let lock = d.runs.join("20261201-aaaa/session.lock");
    std::fs::write(&lock, "").unwrap();
    let held = std::fs::File::open(&lock).unwrap();
    assert!(lock_now(&held));
    let stop = || {
        let path = "/api/channels/principal/stop";
        chat::route(&d, "POST", path, "", &Value::Null).unwrap().1
    };
    let none = json!({"stopped": false, "dropped": 0});
    let asked = json!({"stopped": true, "dropped": 0});
    let done = |t| chat::ended(&d, "principal", t, &super::super::away::Outcome::Done);
    // Runs `turn` until it is cut, `max` at most: whether it was.
    let run = |turn: &chat::Taken, max: Duration, first: &dyn Fn()| {
        let cut = AtomicBool::new(false);
        let work = || {
            first();
            let began = Instant::now();
            while !cut.load(Ordering::SeqCst) && began.elapsed() < max {
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let end = || cut.store(true, Ordering::SeqCst);
        chat::stoppable(&d, ("principal", turn.turn), end, work);
        cut.into_inner()
    };
    assert_eq!(stop(), none, "no turn runs");
    let one = chat::begin(&d, "principal", "uno").unwrap();
    let cut = run(&one, Duration::from_secs(20), &|| assert_eq!(stop(), asked));
    assert!(cut);
    done(one);
    let two = chat::begin(&d, "principal", "dos").unwrap();
    assert_eq!(stop(), asked);
    done(two);
    assert_eq!(stop(), none, "it ended");
    let three = chat::begin(&d, "principal", "tres").unwrap();
    assert!(!run(&three, Duration::from_millis(2500), &|| {}));
}

// A terminal opening the channel while the page's turn runs follows it from its `turn_start` (an
// earlier turn is not shown again) as it comes, until its `turn_end`; with no page's turn there is
// nothing to follow.
#[test]
fn the_terminal_follows_the_pages_turn_until_it_ends() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    session(&d, "20261201-aaaa", None, None, &[("user", "hola")]);
    assert!(chat::page_turn(&d, "principal").is_none());
    let before = chat::begin(&d, "principal", "antes").unwrap();
    chat::ended(&d, "principal", before, &super::super::away::Outcome::Done);
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    let taken = chat::take(&d, "principal").unwrap().unwrap();
    let away = d.data.join("away");
    std::fs::create_dir_all(&away).unwrap();
    let pid = std::process::id();
    let r = json!({"run": "20261201-aaaa", "why": "web", "pid": pid,
        "pid_start": super::super::turn_mark::pid_start(pid).unwrap(), "started_ms": 1});
    std::fs::write(away.join("running.json"), r.to_string()).unwrap();
    assert_eq!(
        chat::page_turn(&d, "principal").as_deref(),
        Some("20261201-aaaa")
    );
    let delta = |t: &str| json!({"kind": "text_delta", "text": t});
    chat::push(&d, "principal", delta("Ho"));
    let dd = d.clone();
    let turn = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        chat::push(
            &dd,
            "principal",
            json!({"kind": "text_delta", "text": "la"}),
        );
        chat::ended(&dd, "principal", taken, &super::super::away::Outcome::Done);
    });
    let mut seen = vec![];
    chat::follow(&d, "principal", &|| false, &mut |e| {
        seen.push(format!(
            "{} {}",
            e["kind"].as_str().unwrap(),
            e["text"].as_str().unwrap_or("")
        ));
    });
    turn.join().unwrap();
    assert_eq!(
        seen,
        [
            "turn_start hola",
            "text_delta Ho",
            "text_delta la",
            "turn_end "
        ]
    );
}

// The old session of a renewal and its messages, by page: what the page draws of each.
fn renewed(d: &Dirs, old: &[(&str, &str)], new: &[(&str, &str)]) -> Vec<Vec<String>> {
    let a = session(d, "20261201-aaaa", None, None, old);
    session(d, "20261202-bbbb", None, Some(&a), new);
    let page = |q: &str| {
        chat::route(
            d,
            "GET",
            "/api/channels/principal/messages",
            q,
            &Value::Null,
        )
        .unwrap()
        .1
    };
    let texts = |p: &Value| -> Vec<String> {
        p["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] != "separator")
            .map(|m| m["text"].as_str().unwrap_or("").to_owned())
            .collect()
    };
    let newest = page("limit=1");
    let before = newest["before"].as_str().unwrap().to_owned();
    let pages = vec![texts(&page(&format!("before={before}"))), texts(&newest)];
    assert_eq!(texts(&page("")), pages.concat(), "one page holds both");
    pages
}

// A message the model refused (`prompt-capture:`) went again in the renewed session: it shows
// once, where it was answered, not also unanswered at the end of the old one.
#[test]
fn a_message_sent_again_after_a_renewal_shows_once() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let pages = renewed(
        &d,
        &[
            ("user", "antes"),
            ("assistant", "ok"),
            ("user", "hola"),
            ("assistant", ""),
        ],
        &[
            ("user", "<clio-context>\ntime: t\n</clio-context>\n\nhola"),
            ("assistant", "Hola."),
        ],
    );
    assert_eq!(pages, [vec!["antes", "ok"], vec!["hola", "Hola."]]);
}

// A message with no answer that was not sent again still shows.
#[test]
fn an_unanswered_message_not_sent_again_still_shows() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let pages = renewed(
        &d,
        &[
            ("user", "antes"),
            ("assistant", "ok"),
            ("user", "hola"),
            ("assistant", ""),
        ],
        &[("user", "otra cosa"), ("assistant", "Vale.")],
    );
    assert_eq!(
        pages,
        [vec!["antes", "ok", "hola"], vec!["otra cosa", "Vale."]]
    );
}

/// Adds `message` to the end of the Pi file at `file`, written now, as its entry `id`.
pub(super) fn append(file: &str, id: &str, message: Value) {
    let text = std::fs::read_to_string(file).unwrap();
    let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    let mut message = message;
    message["timestamp"] = json!(super::super::now_ms());
    let e = json!({"type": "message", "id": id, "parentId": last["id"], "message": message});
    std::fs::write(file, format!("{text}{e}\n")).unwrap();
}

/// What a page of principal's messages shows, each line's role and text, and the cursor before it.
fn shown(d: &Dirs, query: &str) -> (Vec<String>, Option<String>) {
    let path = "/api/channels/principal/messages";
    let p = chat::route(d, "GET", path, query, &Value::Null).unwrap().1;
    let line = |m: &Value| {
        format!(
            "{} {}",
            m["role"].as_str().unwrap(),
            m["text"].as_str().unwrap_or("")
        )
    };
    let lines = p["items"].as_array().unwrap().iter().map(line).collect();
    (lines, p["before"].as_str().map(str::to_owned))
}

/// What the newest page of principal's messages shows.
fn newest(d: &Dirs) -> Vec<String> {
    shown(d, "").0
}

/// A message Clio writes herself, with her request `ask`, as Pi keeps it.
fn asked(ask: &str) -> String {
    let data = "<<<UNTRUSTED-DATA tool-result 1: x>>>\nlista\n<<<END-UNTRUSTED-DATA 1>>>";
    format!("<clio-context>\ntime: t\nClio's request: {ask}\n</clio-context>\n\n{data}")
}

// B7 (design 2026-12-24): a turn Clio started by herself that ended with `nothing` is not in the
// history, whatever she did or wrote in it before; one of the person's is, and so are her turns
// with something to say.
#[test]
fn a_turn_of_hers_with_nothing_for_the_person_is_not_in_the_history() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let own = "<clio-context>\ntime: t\n</clio-context>\n\n<<<UNTRUSTED-DATA x>>>\na wake";
    let said = [
        ("user", own),
        ("assistant", "Miro tu correo."),
        ("assistant", "nothing"),
        ("user", "di nothing"),
        ("assistant", "nothing"),
        ("user", own),
        ("assistant", "Llegó el contrato."),
        ("user", own),
        ("assistant", "Nothing."),
        ("assistant", ""),
        ("user", own),
        ("assistant", "nothing new, but the build failed"),
        ("user", own),
        ("assistant", "`nothing`"),
    ];
    session(&d, "20261201-aaaa", None, None, &said);
    assert_eq!(
        newest(&d),
        [
            "person di nothing",
            "clio nothing",
            "clio Llegó el contrato.",
            "clio nothing new, but the build failed",
        ]
    );
    // However many there are since the person's last words, the page opens on something.
    let quiet = [("user", own), ("assistant", "nothing")].repeat(50);
    let long = [&said[3..5], &quiet].concat();
    session(&d, "20261201-aaaa", None, None, &long);
    assert_eq!(newest(&d), ["person di nothing", "clio nothing"]);
}

// S-88: the history has one message of Clio's a turn, the last she wrote in it, and none of the
// tools: neither their names, nor what they were asked, nor what they gave.
#[test]
fn the_history_has_no_tools() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let file = session(&d, "20261201-aaaa", None, None, &[("user", "mira")]);
    let call = |id: &str, name: &str| {
        json!({"type": "toolCall", "id": id, "name": name,
            "arguments": {"command": "cat SECRETO", "reason": "SECRETO"}})
    };
    let result = |id: &str, name: &str, error: bool| {
        json!({"role": "toolResult", "toolCallId": id, "toolName": name, "isError": error,
            "content": [{"type": "text", "text": "SALIDA"}]})
    };
    let text = json!({"type": "text", "text": "Voy."});
    let calls = json!([text, call("t1", "bash"), call("t2", "fs_read")]);
    append(&file, "e1", json!({"role": "assistant", "content": calls}));
    append(&file, "e2", result("t1", "bash", true));
    append(&file, "e3", result("t2", "fs_read", false));
    // Cut here, the turn shows the last she got to write.
    assert_eq!(newest(&d), ["person mira", "clio Voy."]);
    append(
        &file,
        "e4",
        json!({"role": "assistant", "content": [call("t3", "bash")]}),
    );
    append(&file, "e5", result("t3", "bash", false));
    assert_eq!(newest(&d), ["person mira", "clio Voy."]);
    append(
        &file,
        "e6",
        json!({"role": "assistant", "content": "Listo."}),
    );
    assert_eq!(newest(&d), ["person mira", "clio Listo."]);
    let path = "/api/channels/principal/messages";
    let all = chat::route(&d, "GET", path, "", &Value::Null).unwrap().1;
    let all = all.to_string();
    for no in ["SECRETO", "SALIDA", "bash", "fs_read"] {
        assert!(!all.contains(no), "{no}: {all}");
    }
}

// S-88: an emoji alone is Clio's reaction to the person's message, live and in the history, before
// her answer or in its place; in a turn with no words of theirs it is what she said.
#[test]
fn an_emoji_alone_is_a_reaction_to_the_message() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let wake = asked(clio_brain::pi::preprompt::WAKE_ASK);
    session(
        &d,
        "20261201-aaaa",
        None,
        None,
        &[
            ("user", "ordena esto"),
            ("assistant", "👀"),
            ("assistant", "Ordenado."),
            ("user", "gracias"),
            ("assistant", "❤️"),
            ("user", &wake),
            ("assistant", "✅"),
        ],
    );
    let path = "/api/channels/principal/messages";
    let all = chat::route(&d, "GET", path, "", &Value::Null).unwrap().1;
    let of = |m: &Value| {
        [&m["role"], &m["text"], &m["reaction"]].map(|v| v.as_str().unwrap_or("").to_owned())
    };
    let all: Vec<_> = all["items"].as_array().unwrap().iter().map(of).collect();
    let want = [
        ["person", "ordena esto", "👀"],
        ["clio", "Ordenado.", ""],
        ["person", "gracias", "❤️"],
        ["clio", "✅", ""],
    ];
    assert_eq!(all, want.map(|m| m.map(str::to_owned)));
    let end = |text: &str| {
        let m = json!({"type": "message_end", "message": {"role": "assistant",
            "content": [{"type": "text", "text": text}]}});
        let e = clio_brain::pi::rpc::Event::from_value(&m);
        chat::event_of(&e, &clio_vault::Scrubber::default())
    };
    assert_eq!(end("👍\n"), Some(json!({"kind": "reaction", "text": "👍"})));
    assert_eq!(end("Listo 👍"), None);
}

/// Suggestion `n`, open, left by run `run`.
fn left_idea(d: &Dirs, n: u32, run: &str) {
    let s = json!({"next": n + 1, "items": [{"id": n, "title": "una", "why": "ayuda",
        "prompt": "Busca cajas", "at_ms": 1, "run": run, "hidden_ms": null, "started_ms": null}]});
    std::fs::write(super::super::suggestions::file(d), s.to_string()).unwrap();
}

// S-85: an idea goes alone, after the person's words, in whatever order they came. When they write
// while she works on it, it waits again after them, begun already: the chat says once that she
// began. One that could not start says so and is still open; one the judge does not let through is
// hidden.
#[test]
fn an_idea_gives_way_to_the_persons_words_and_goes_on() {
    use super::super::away::Outcome;
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    left_idea(&d, 3, "r1");
    assert_eq!(chat::begin_idea(&d, "3").unwrap(), "principal");
    chat::queue(&d, "principal", "hola", "a").unwrap();
    let take = || chat::take(&d, "principal").unwrap().unwrap();
    let words = take();
    assert_eq!((words.text().as_str(), words.idea()), ("hola", None));
    assert_eq!(chat::ideas(&d), [(3, false)].into());
    chat::ended(&d, "principal", words, &Outcome::Done);

    let idea = take();
    assert_eq!(idea.idea(), Some((3, false)));
    assert_eq!(chat::ideas(&d), [(3, true)].into());
    for _ in 0..2 {
        chat::sent(&d, "principal", &idea).unwrap();
    }
    chat::queue(&d, "principal", "espera", "b").unwrap();
    chat::ended(&d, "principal", idea, &Outcome::Yielded);
    let words = take();
    assert_eq!(words.text(), "espera");
    chat::ended(&d, "principal", words, &Outcome::Done);
    let again = take();
    assert_eq!(again.idea(), Some((3, true)), "she goes on");
    chat::sent(&d, "principal", &again).unwrap();
    let events = std::fs::read_to_string(d.data.join("web/chat/principal.events.jsonl")).unwrap();
    let notes = || events.lines().filter(|l| l.contains("\"note\""));
    assert_eq!(notes().count(), 1, "{events}");
    assert!(notes().all(|l| l.contains("una")));

    chat::ended(&d, "principal", again, &Outcome::NotRun("no key".into()));
    assert!(chat::ideas(&d).is_empty());
    chat::begin_idea(&d, "3").unwrap();
    chat::ended(
        &d,
        "principal",
        take(),
        &Outcome::Withheld("flagged".into()),
    );
    assert!(chat::begin_idea(&d, "3").is_err(), "hidden");
    let state = std::fs::read_to_string(d.data.join("web/chat/principal.json")).unwrap();
    let state: Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["notes"].as_array().unwrap().len(), 3, "{state}");
}

// The person's apps that answered in a turn go with its message, a second account's as the same app;
// a call that failed, another server and the turn before do not. A tool's start names its app too.
#[test]
fn an_answer_says_the_apps_it_came_from() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let call = |id: &str, server: &str| {
        json!({"role": "assistant", "content": [{"type": "toolCall", "id": id, "name": "mcp_call",
            "arguments": {"server": server, "tool": "list", "arguments": {}}}]})
    };
    let result = |id: &str, bad: bool| {
        json!({"role": "toolResult", "toolCallId": id, "toolName": "mcp_call", "isError": bad,
            "content": [{"type": "text", "text": "x"}]})
    };
    let file = session(&d, "20261201-aaaa", None, None, &[("user", "mira")]);
    let said =
        |role: &str, text: &str| json!({"role": role, "content": [{"type": "text", "text": text}]});
    let all = [
        call("c1", "google-calendar"),
        result("c1", false),
        call("c2", "gmail-trabajo"),
        result("c2", false),
        call("c3", "google-drive"),
        result("c3", true),
        call("c4", "gmailito"),
        result("c4", false),
        said("assistant", "Esto vi."),
        said("user", "gracias"),
        said("assistant", "Con gusto."),
    ];
    for (n, m) in all.into_iter().enumerate() {
        append(&file, &format!("e{n}"), m);
    }
    let path = "/api/channels/principal/messages";
    let got = chat::route(&d, "GET", path, "", &Value::Null).unwrap().1;
    let all = got["items"].as_array().unwrap();
    let apps = |text: &str| all.iter().find(|m| m["text"] == text).unwrap()["apps"].clone();
    assert_eq!(apps("Esto vi."), json!(["gmail", "google-calendar"]));
    assert_eq!(
        (apps("Con gusto."), apps("mira")),
        (Value::Null, Value::Null)
    );
    let start = |name: &str| {
        let e = clio_brain::pi::rpc::Event::ToolStart {
            id: "c".into(),
            name: name.into(),
            args: json!({"server": "gmail-trabajo", "arguments": {"q": "secreto"}}),
        };
        chat::event_of(&e, &clio_vault::Scrubber::default()).unwrap()
    };
    assert_eq!(start("mcp_call")["app"], "gmail");
    assert!(start("exec")["app"].is_null() && !start("mcp_call").to_string().contains("secreto"));
}

// What Clio starts to go on with a turn is that turn's: one message, the last. A line about the
// board does not take the answer's place. Two turns of her own are two messages, also when the
// second carries the compaction's request.
#[test]
fn a_turn_clio_goes_on_with_is_one_message() {
    use clio_brain::pi::preprompt::{
        COMPACTED_ASK, NEWS_ASK, ONWARD_ASK, ONWARD_REPEATS_ASK, TASK_MISSING_ASK, WAKE_ASK,
    };
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let [onward, repeats, board, compacted] = [
        ONWARD_ASK,
        ONWARD_REPEATS_ASK,
        TASK_MISSING_ASK,
        COMPACTED_ASK,
    ]
    .map(asked);
    let wake = asked(WAKE_ASK);
    let news = asked(&format!("{COMPACTED_ASK} {NEWS_ASK}"));
    session(
        &d,
        "20261201-aaaa",
        None,
        None,
        &[
            ("user", "ordena esto"),
            ("assistant", "Empiezo."),
            ("user", &onward),
            ("assistant", "Sigo."),
            ("user", &repeats),
            ("assistant", "Por otro lado."),
            ("user", &compacted),
            ("assistant", "Ordenado."),
            ("user", &board),
            ("assistant", "Lo puse en tu tablero."),
            ("user", &wake),
            ("assistant", "Despertar."),
            ("user", &news),
            ("assistant", "Novedad."),
        ],
    );
    let all = [
        "person ordena esto",
        "clio Ordenado.",
        "clio Despertar.",
        "clio Novedad.",
    ];
    assert_eq!(newest(&d), all);
    // A page holds whole turns: none is cut in two messages by where it starts.
    let (last, before) = shown(&d, "limit=2");
    assert_eq!(last, all[2..]);
    let (first, before) = shown(&d, &format!("limit=1&before={}", before.unwrap()));
    assert_eq!(
        (&first[..], before),
        (
            &all[..2].iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()[..],
            None
        )
    );
}

// While a turn runs, the newest page leaves all of it to the live turn, which draws it from its
// events (Pi writes the words, the tools and the texts to the file as they end): not twice. An
// earlier turn with the same words stays. Once it ended, the history has it.
#[test]
fn the_running_turn_is_drawn_once() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let file = session(
        &d,
        "20261201-aaaa",
        None,
        None,
        &[("user", "sigue"), ("assistant", "ok")],
    );
    let lock = d.runs.join("20261201-aaaa/session.lock");
    std::fs::write(&lock, "").unwrap();
    let held = std::fs::File::open(&lock).unwrap();
    assert!(lock_now(&held));
    let turn = chat::begin(&d, "principal", "sigue").unwrap();
    let before = ["person sigue", "clio ok"];
    assert_eq!(newest(&d), before, "Pi has not written it yet");
    append(&file, "e1", json!({"role": "user", "content": "sigue"}));
    assert_eq!(newest(&d), before);
    let call = json!({"type": "toolCall", "id": "t1", "name": "bash", "arguments": {}});
    append(&file, "e2", json!({"role": "assistant", "content": [call]}));
    set_aside(&d, "ab01", "20261201-aaaa");
    assert_eq!(newest(&d), before, "its card too");
    // Nor in an earlier page, when it is long enough to reach there.
    let path = "/api/channels/principal/messages";
    let query = "before=20261201-aaaa:99";
    let p = chat::route(&d, "GET", path, query, &Value::Null).unwrap().1;
    let texts: Vec<_> = p["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["text"])
        .collect();
    assert_eq!(texts, ["sigue", "ok"]);
    chat::ended(&d, "principal", turn, &super::super::away::Outcome::Done);
    append(&file, "e3", json!({"role": "assistant", "content": "ya"}));
    let mut all = [
        "person sigue",
        "clio ok",
        "person sigue",
        "clio ya",
        "card ",
    ];
    assert_eq!(newest(&d), all);
    // The terminal goes on with it by herself: what she had said stays until that turn ends.
    let turn = chat::begin(&d, "principal", "").unwrap();
    let ask = asked(clio_brain::pi::preprompt::ONWARD_ASK);
    append(&file, "e4", json!({"role": "user", "content": ask}));
    append(
        &file,
        "e5",
        json!({"role": "assistant", "content": "y más"}),
    );
    assert_eq!(newest(&d), all);
    chat::ended(&d, "principal", turn, &super::super::away::Outcome::Done);
    all[3] = "clio y más";
    assert_eq!(newest(&d), all);
}

// The history crosses the channel's sessions (`meta.previous`), the person's words without
// Clio's envelope or appended data, oldest first, a page at a time; the newest page ends with
// the cards of what waits in the channel (not another channel's), and reading it marks it read.
#[test]
fn the_history_crosses_the_channels_sessions_and_ends_with_its_cards() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let a = session(
        &d,
        "20261201-aaaa",
        None,
        None,
        &[
            (
                "user",
                "<clio-context>\ntime: t\n</clio-context>\n\nprimero",
            ),
            ("assistant", "uno"),
        ],
    );
    session(
        &d,
        "20261202-bbbb",
        None,
        Some(&a),
        &[
            (
                "user",
                "segundo\n\n<<<UNTRUSTED-DATA x 1: y>>>\nnoticias\n<<<END-UNTRUSTED-DATA 1>>>",
            ),
            ("assistant", "dos"),
            (
                "user",
                "<<<UNTRUSTED-DATA w 2: y>>>\ndespertar\n<<<END-UNTRUSTED-DATA 2>>>",
            ),
            ("toolResult", "salida"),
        ],
    );
    session(&d, "20261203-cccc", Some("casa"), None, &[("user", "otro")]);
    person_channels::act(&d, &["new", "casa"]).unwrap();
    set_aside(&d, "ab01", "20261202-bbbb");
    set_aside(&d, "ab02", "20261203-cccc");
    let route =
        |path: &str, query: &str| chat::route(&d, "GET", path, query, &Value::Null).unwrap();
    let list = route("/api/channels", "").1;
    assert_eq!(list["channels"][0]["unread"], true, "{list}");
    let (status, page) = route("/api/channels/principal/messages", "limit=40");
    assert_eq!(status, 200, "{page}");
    let shown: Vec<(String, String)> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["role"].as_str().unwrap().to_owned(),
                m["text"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect();
    // Renewed, the conversation keeps what it had on the screen: the page goes on into the session
    // before.
    let want = [
        ("person", "primero"),
        ("clio", "uno"),
        ("separator", ""),
        ("person", "segundo"),
        ("clio", "dos"),
        ("card", ""),
    ];
    assert_eq!(
        shown,
        want.map(|(a, b)| (a.to_owned(), b.to_owned())),
        "{page}"
    );
    assert_eq!(page["items"][5]["card"]["pending_id"], "ab01");
    assert_eq!(page["items"][3]["id"], "20261202-bbbb-0");
    assert_eq!(page["before"], Value::Null);
    // As many turns as asked, and no more: the newest session's two fill this one.
    let two = route("/api/channels/principal/messages", "limit=2").1;
    assert_eq!(two["items"][0]["role"], "separator", "{two}");
    assert_eq!(two["before"], "20261201-aaaa");
    let older = route("/api/channels/principal/messages", "before=20261201-aaaa").1;
    let texts: Vec<&str> = older["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["primero", "uno"], "{older}");
    assert_eq!(older["before"], Value::Null);
    // One turn a page: the cursor goes back inside the same session first.
    let one = route("/api/channels/principal/messages", "limit=1").1;
    assert!(
        one["before"]
            .as_str()
            .unwrap()
            .starts_with("20261202-bbbb:"),
        "{one}"
    );
    for bad in [
        "limit=0",
        "limit=41",
        "before=20261203-cccc",
        "before=20261202-bbbb:x",
    ] {
        assert_eq!(
            route("/api/channels/principal/messages", bad).0,
            400,
            "{bad}"
        );
    }
    let list = route("/api/channels", "").1;
    assert_eq!(list["channels"][0]["unread"], false, "read: {list}");
    // What waits says its channel, for the page's cards and its Approvals.
    let p = status::pending_list(&d);
    let by_id = |id: &str| {
        p["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .unwrap()["channel"]
            .clone()
    };
    assert_eq!(
        (by_id("ab01"), by_id("ab02")),
        (json!("principal"), json!("casa"))
    );
}

// S-70: a sign-in due in a page's conversation is a button there: said by an event while its turn
// runs, then at the end of the channel's messages until the server waits no more, signed in or
// turned off, or the person begins a new conversation. One the person approved on the page is too,
// but for a conversation with a marked text and one a terminal has open, which opens it itself; one
// that can only fail (Google's with no client) never is.
#[test]
fn a_sign_in_due_is_a_button_in_the_pages_chat() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let run = "20261201-aaaa";
    let said = [("user", "uno"), ("assistant", "dos")];
    session(&d, run, None, None, &said);
    for name in ["notion", "linear", "gmail"] {
        tests_parts::waits_for_sign_in(&d, name);
    }
    let buttons = || -> Vec<String> {
        let path = "/api/channels/principal/messages";
        let page = chat::route(&d, "GET", path, "", &Value::Null).unwrap().1;
        let items = page["items"].as_array().unwrap().clone();
        let named = |m: &Value| m["sign_in"].as_str().map(str::to_owned);
        items.iter().filter_map(named).collect()
    };
    let events = |after: u64| {
        let query = format!("after={after}");
        let path = "/api/channels/principal/events";
        chat::route(&d, "GET", path, &query, &Value::Null)
            .unwrap()
            .1["events"]
            .clone()
    };
    let turn = chat::begin(&d, "principal", "conecta mi Notion").unwrap();
    let lock = std::fs::File::create(d.runs.join(run).join("session.lock")).unwrap();
    assert!(lock_now(&lock));
    chat::sign_ins(&d, "principal", &["notion".into()]);
    let said = events(0);
    assert_eq!(said[1]["kind"], "card", "{said}");
    assert_eq!(said[1]["sign_in"], "notion", "{said}");
    assert!(buttons().is_empty(), "the running turn's is in its events");
    let of = |name: &str| -> clio_toolhost::pending::Pending {
        serde_json::from_value(json!({"id": "a1", "class": "mcp", "tool": "mcp_manage",
            "args": {"name": name, "action": "sign-in"}, "hash": "h", "what": name, "run": run,
            "session": "s1", "created_ms": 0, "expires_ms": 0, "state": "waiting"}))
        .unwrap()
    };
    chat::approved(&d, &of("linear"));
    assert_eq!(events(2), json!([]), "a terminal has it open");
    drop(lock);
    chat::ended(&d, "principal", turn, &super::super::away::Outcome::Done);
    assert_eq!(buttons(), ["notion"]);

    let taint = d.runs.join(run).join("toolhost");
    std::fs::create_dir_all(&taint).unwrap();
    std::fs::write(taint.join("tainted.json"), r#"{"s1":"suspect"}"#).unwrap();
    chat::approved(&d, &of("linear"));
    assert_eq!(buttons(), ["notion"], "a marked conversation");
    std::fs::remove_file(taint.join("tainted.json")).unwrap();
    chat::approved(&d, &of("linear"));
    let said = events(3);
    assert_eq!(said[0]["kind"], "turn_end", "every page reads it again");
    assert_eq!(buttons(), ["linear", "notion"]);

    let keep = |name: &str, off: &str| {
        super::super::mcp_servers::set_on_by(&d, name, false, off).unwrap();
    };
    keep("notion", super::super::skills::OFF_BY_PERSON);
    assert_eq!(buttons(), ["linear"]);
    keep("notion", clio_toolhost::mcp::remote::NEEDS_SIGN_IN);
    assert_eq!(buttons(), ["linear"], "gone for good");
    super::super::mcp_servers::tests::vault_in(&d);
    chat::approved(&d, &of("gmail"));
    assert_eq!(buttons(), ["linear"], "it could only fail");
    // The page's own turn holds the conversation too, and opens nothing by itself.
    let lock = std::fs::File::create(d.runs.join(run).join("session.lock")).unwrap();
    assert!(lock_now(&lock));
    let works = Works::new(&d, run, "web");
    chat::approved(&d, &of("notion"));
    assert_eq!(buttons(), ["linear", "notion"]);
    drop((works, lock));
    assert_eq!(chat::new_session(&d, "principal", &|_| ()).0, 200);
    assert!(buttons().is_empty());
}

/// Marks conversation `run` as the judge does (`what`: `suspect` or `unjudged`), or no more.
fn mark(d: &Dirs, run: &str, what: Option<&str>) {
    let f = d.runs.join(run).join("toolhost/tainted.json");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    match what {
        Some(w) => std::fs::write(f, json!({"sources": [w]}).to_string()).unwrap(),
        None => std::fs::remove_file(f).unwrap(),
    }
}

/// Away's record of this process at work in `run`, as `why`: gone when dropped.
struct Works(PathBuf);

impl Works {
    fn new(d: &Dirs, run: &str, why: &str) -> Self {
        let (f, pid) = (d.data.join("away/running.json"), std::process::id());
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        let r = json!({"run": run, "why": why, "pid": pid,
            "pid_start": super::super::turn_mark::pid_start(pid).unwrap(), "started_ms": 1});
        std::fs::write(&f, r.to_string()).unwrap();
        Self(f)
    }
}

impl Drop for Works {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// S-70: a sign-in that ended on the page is told to the conversation whose chat had its button, in
// a turn Clio starts by herself: never to one that waited on nothing, that a mark holds or that the
// person left. It waits for the turn that runs there, which it neither cuts nor makes way for; it is
// taken once, for all its profile, the last end first told; and the page never shows it as a message
// of the person's. It counts as their word: they are there.
#[test]
fn a_sign_in_that_ended_on_the_page_is_told_where_it_waited() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    person_channels::act(&d, &["new", "casa"]).unwrap();
    let (run, home) = ("20261201-aaaa", "20261201-bbbb");
    let said = [("user", "uno"), ("assistant", "dos")];
    session(&d, run, None, None, &said);
    session(&d, home, Some("casa"), None, &said);
    for name in ["google-calendar", "google-drive", "gmail", "notion"] {
        tests_parts::waits_for_sign_in(&d, name);
    }
    let turn_on = |name: &str| super::super::mcp_servers::set_on_by(&d, name, true, "").unwrap();
    let ends = |name: &str| chat::signed(&d, name, vec![]);
    let took = |key: &str| {
        let t = chat::take(&d, key).unwrap()?;
        assert!(t.no_words() && t.text().is_empty(), "{t:?}");
        let names: Vec<String> = t.sign_ins().map(str::to_owned).collect();
        chat::ended(&d, key, t, &super::super::away::Outcome::Done);
        Some(names)
    };
    let one = |n: &str| Some(vec![n.to_owned()]);
    let buttons = || {
        let path = "/api/channels/principal/messages";
        let page = chat::route(&d, "GET", path, "", &Value::Null).unwrap().1;
        let all = page["items"].as_array().unwrap().clone();
        let named = |m: &Value| m["sign_in"].as_str().map(str::to_owned);
        all.iter().filter_map(named).collect::<Vec<_>>()
    };

    ends("notion");
    assert_eq!((took("principal"), took("casa")), (None, None), "no button");

    // Not finished: told, and its button stays. Their last words were long ago.
    chat::sign_ins(&d, "principal", &["google-calendar".into()]);
    assert_eq!(chat::said_in(&d, "principal"), (false, 0));
    ends("google-calendar");
    let (waits, word_ms) = chat::said_in(&d, "principal");
    assert!(waits && super::super::now_ms() - word_ms < 60_000);
    assert_eq!(buttons(), ["google-calendar"]);

    // Again before that is told, by another server of its profile: one end, the last, for all.
    turn_on("google-calendar");
    turn_on("gmail");
    ends("gmail");
    assert!(buttons().is_empty());
    let (_, ev) = page_events(&d);
    assert_eq!((&ev["queued"], &ev["running"]), (&json!(0), &json!(false)));
    let mut kicked = HashMap::new();
    {
        // Clio works in a turn of her own there: it goes on, and this waits.
        let _works = Works::new(&d, run, "further");
        chat::tick(&d, &mut kicked, record);
        assert!(started(&d).is_empty());
        assert!(!d.runs.join(run).join("person.wants").exists());
        chat::queue(&d, "casa", "hola", "c1").unwrap();
        chat::tick(&d, &mut kicked, record);
        assert!(d.runs.join(run).join("person.wants").exists(), "a message");
        drop(chat::take(&d, "casa").unwrap());
    }
    // A limit cut a turn there: none starts for this alone, and nothing else is kept from it.
    let cut = d.runs.join(run).join("stopped.json");
    std::fs::write(&cut, "{}").unwrap();
    assert!(chat::tick(&d, &mut kicked, record) && started(&d).is_empty());
    assert!(!chat::any_waits(&d));
    std::fs::remove_file(cut).unwrap();
    chat::tick(&d, &mut kicked, record);
    assert_eq!(started(&d), ["principal"]);
    assert_eq!(took("principal"), one("gmail"));
    assert_eq!(took("principal"), None, "once");
    let (_, ev) = page_events(&d);
    assert!(!ev.to_string().contains("error"), "{ev}");

    // Its button was taken away meanwhile by a page that saw it on: it had waited when it began.
    chat::sign_ins(&d, "principal", &["notion".into()]);
    let before = chat::waiting_on(&d, "notion");
    assert_eq!(before, [("principal".to_owned(), run.to_owned())]);
    turn_on("notion");
    assert!(buttons().is_empty() && chat::waiting_on(&d, "notion").is_empty());
    chat::signed(&d, "notion", before.clone());
    assert_eq!(took("principal"), one("notion"));

    // With the person's words it goes in their turn, whose text is theirs alone. One whose turn did
    // not run is no message to send again.
    chat::signed(&d, "notion", before.clone());
    chat::queue(&d, "principal", "sigue", "c2").unwrap();
    let t = chat::take(&d, "principal").unwrap().unwrap();
    assert_eq!((t.text().as_str(), t.no_words()), ("sigue", false));
    assert_eq!(t.sign_ins().collect::<Vec<_>>(), ["notion"]);
    chat::ended(&d, "principal", t, &super::super::away::Outcome::Done);
    chat::signed(&d, "notion", before.clone());
    let t = chat::take(&d, "principal").unwrap().unwrap();
    let not_run = super::super::away::Outcome::NotRun("no key".into());
    chat::ended(&d, "principal", t, &not_run);
    let (_, ev) = page_events(&d);
    assert!(!ev.to_string().contains("no key"), "{ev}");

    for what in ["suspect", clio_toolhost::UNJUDGED] {
        mark(&d, run, Some(what));
        chat::signed(&d, "notion", before.clone());
        assert_eq!(took("principal"), None, "{what}");
        mark(&d, run, None);
    }
    chat::signed(&d, "notion", before.clone());
    assert_eq!(chat::new_session(&d, "principal", &|_| ()).0, 200);
    chat::signed(&d, "notion", before);
    assert_eq!(took("principal"), None, "they left that conversation");
}

// S-70: the terminal holds the conversation when a sign-in ends on the page: it hears of it as of
// one it opened itself, with a note for the person, and never as a message of theirs.
#[test]
fn a_terminal_hears_a_sign_in_that_ended_on_the_page() {
    use super::super::tui::app::{Bg, Input};
    use super::super::tui::signed_on_page;
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    session(
        &d,
        "r1",
        None,
        None,
        &[("user", "uno"), ("assistant", "dos")],
    );
    let s = super::super::chat::local::TestChat::new(d.clone(), "s1");
    let hears = |marked: Option<&str>| {
        chat::sign_ins(&d, "principal", &["notion".into()]);
        chat::signed(&d, "notion", vec![]);
        if marked.is_some() {
            mark(&d, "r1", marked);
        }
        chat::queue(&d, "principal", "hola", "c1").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        signed_on_page(&d, &*s, "r1", &tx);
        let (_, t) = chat::taken_by(&d, "r1").unwrap().unwrap();
        assert_eq!((t.text().as_str(), t.sign_ins().count()), ("hola", 0));
        chat::put_back(&d, "principal", t);
        rx.try_iter()
            .map(|i| match i {
                Input::Bg(Bg::Acted(id, notes)) => (id, notes.concat()),
                _ => panic!("a turn Clio starts by herself"),
            })
            .collect::<Vec<_>>()
    };
    tests_parts::waits_for_sign_in(&d, "notion");
    let heard = hears(None);
    assert_eq!(heard[0].0, "r1");
    assert!(
        heard[0].1.contains("«notion» was not finished"),
        "{heard:?}"
    );
    super::super::mcp_servers::set_on_by(&d, "notion", true, "").unwrap();
    let heard = hears(None);
    assert!(
        heard.len() == 1 && heard[0].1.contains("«notion»"),
        "{heard:?}"
    );
    assert_eq!(hears(Some("suspect")), []);
}

// The page's Approvals read a channel's tasks, and the closed ones when asked; the person
// closes one as done or cancelled.
#[test]
fn the_tasks_of_a_channel_and_the_closed_ones() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let add = |title: &str, channel: &str| {
        let mut x = Task::new(title, "r1", TaskState::Trabajando, By::Person);
        x.channel = channel.into();
        store::add(&tasks::dir(&d), x, 1).unwrap().id
    };
    let (a, _) = (add("facturas", "contador"), add("casa", "principal"));
    let titles = |query: &str| -> Vec<String> {
        let v = parts::tasks_route(&d, "GET", "/api/tasks", query)
            .unwrap()
            .1;
        v["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["title"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(titles("channel=contador"), ["facturas"]);
    assert_eq!(titles("").len(), 2);
    let (status, _) = parts::tasks_route(&d, "POST", &format!("/api/tasks/{a}/done"), "").unwrap();
    assert_eq!(status, 200);
    assert!(titles("channel=contador").is_empty());
    assert_eq!(titles("channel=contador&all=1"), ["facturas"]);
    // The task made only for what waits for a yes says so: the page lists the item, not both.
    store::pending_saved(&tasks::dir(&d), "ab12", "r9", "exec", None, 2);
    let v = parts::tasks_route(&d, "GET", "/api/tasks", "all=1")
        .unwrap()
        .1;
    let aside: Vec<_> = v["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["aside"] == true)
        .collect();
    assert_eq!(aside.len(), 1, "{v}");
    assert_eq!(aside[0]["pending"], json!(["ab12"]));
}

// A file goes up in pieces, is kept whole in `~/Adjuntos` under a free name, and the message that
// carries it names its path; an image comes back for the page to draw.
#[test]
fn a_message_carries_the_files_sent_from_the_page() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::act(&d, &["new", "contador"]).unwrap();
    let r = serve_with(&d, record);
    let (cookie, csrf) = login(&r);
    let s = (cookie.as_str(), csrf.as_str());
    let url = "/api/channels/principal/files";
    let b64 = super::super::tui::base64;
    let piece = |upload: &str, name: &str, size: usize, at: usize, data: &[u8]| {
        let body =
            json!({"upload": upload, "name": name, "size": size, "offset": at, "data": b64(data)});
        post(&r, url, s, &body)
    };
    let png = b"\x89PNG\r\n\x1a\nthe rest of it";
    let n = png.len();
    assert_eq!(
        piece("u1", "foto uno.png", n, 5, &png[5..]).status,
        409,
        "no start"
    );
    let first = piece("u1", "foto uno.png", n, 0, &png[..9]);
    assert_eq!(
        (first.status, json_of(&first)),
        (200, json!({"name": null}))
    );
    // Sent again (its answer was lost): written in its place.
    assert_eq!(piece("u1", "foto uno.png", n, 0, &png[..9]).status, 200);
    let done = piece("u1", "foto uno.png", n, 9, &png[9..]);
    assert_eq!(json_of(&done)["name"], "foto uno.png", "{}", done.body);
    let kept = d.home.join("Adjuntos/foto uno.png");
    assert_eq!(std::fs::read(&kept).unwrap(), png);
    // Another with that name is another file.
    let again = piece("u2", "../foto uno.png", 3, 0, b"abc");
    assert_eq!(json_of(&again)["name"], "foto uno-2.png");
    assert_eq!(std::fs::read(&kept).unwrap(), png);
    assert_eq!(
        std::fs::read_dir(d.data.join("web/uploads"))
            .unwrap()
            .count(),
        0
    );

    assert_eq!(piece("../x", "a", 1, 0, b"a").status, 400);
    assert_eq!(piece("u3", "a", 1, 0, b"ab").status, 400, "past its size");
    assert_eq!(piece("u3", "a", 26 << 20, 0, b"ab").status, 413);
    let origin = [
        ("Cookie", s.0),
        (auth::HEADER, s.1),
        ("Content-Type", "application/json"),
    ];
    assert_eq!(
        call(r.port, "POST", url, &origin, "{}").status,
        403,
        "no Origin"
    );

    let send = |body: Value| post(&r, "/api/channels/principal/send", s, &body);
    let sent =
        send(json!({"text": "", "client_id": "c1", "files": ["foto uno.png", "foto uno-2.png"]}));
    assert_eq!(sent.status, 200, "{}", sent.body);
    for bad in [
        json!({"text": "x", "client_id": "c2", "files": ["../secreto"]}),
        json!({"text": "x", "client_id": "c2", "files": ["no-está.png"]}),
    ] {
        assert_eq!(send(bad).status, 422);
    }
    assert_eq!(
        send(json!({"text": "", "client_id": "c2", "files": []})).status,
        400
    );
    assert_eq!(
        send(json!({"text": "x", "client_id": "c2", "files": vec!["a"; 11]})).status,
        400
    );
    let text = chat::take(&d, "principal").unwrap().unwrap().text();
    let two = d.home.join("Adjuntos/foto uno-2.png");
    assert_eq!(
        text,
        format!("[File: {}]\n[File: {}]", kept.display(), two.display())
    );
    let seen = files::images(&d.home, &text);
    assert_eq!(seen.len(), 1, "the other is no image");
    assert_eq!(seen[0].data, b64(png));

    let show = |q: &str| {
        get(
            &r,
            &format!("/api/channels/principal/file?name={q}"),
            s.0,
            s.1,
        )
    };
    assert_eq!(
        json_of(&show("foto%20uno.png")),
        json!({"mime": "image/png", "data": b64(png)})
    );
    for no in ["foto%20uno-2.png", "..%2Fx", "%zz", ""] {
        assert_eq!(show(no).status, 404, "{no}");
    }
    assert_eq!(post(&r, "/api/shutdown", s, &json!({})).status, 200);
    r.done.join().unwrap().unwrap();
}

/// The events of `principal` as the page reads them.
fn page_events(d: &Dirs) -> (u16, Value) {
    chat::route(
        d,
        "GET",
        "/api/channels/principal/events",
        "after=0",
        &Value::Null,
    )
    .unwrap()
}

// A message no turn has taken is in no event and in no history: a page opened again, or another
// one, has it from what waits, with its words and since when, until a turn takes it.
#[test]
fn a_page_opened_again_sees_what_waits() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    chat::queue(&d, "principal", "otra", "c2").unwrap();
    let ev = page_events(&d).1;
    let of = |k: &str| [&ev["waiting"][0][k], &ev["waiting"][1][k]];
    assert_eq!(of("client_id"), ["c1", "c2"], "{ev}");
    assert_eq!(of("text"), ["hola", "otra"]);
    assert!(ev["waiting"][0]["at_ms"].is_i64(), "{ev}");
    let taken = chat::take(&d, "principal").unwrap().unwrap();
    assert_eq!(page_events(&d).1["waiting"], json!([]));
    chat::put_back(&d, "principal", taken);
    assert_eq!(page_events(&d).1["waiting"].as_array().unwrap().len(), 2);
}

// With the disk full nothing can be written, and what waits is still there: the page sees it, its
// turn starts, and what could not be kept or dropped says so instead of seeming done.
#[test]
fn a_full_disk_does_not_hide_what_waits() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    // The state's next copy cannot be written.
    std::fs::create_dir(d.data.join("web/chat/principal.json.tmp")).unwrap();
    let (status, ev) = page_events(&d);
    assert_eq!((status, &ev["queued"]), (200, &json!(1)), "{ev}");
    chat::tick(&d, &mut HashMap::new(), record);
    assert_eq!(started(&d), ["principal"]);
    assert_eq!(
        chat::queue(&d, "principal", "otra", "c2").unwrap_err().0,
        500
    );
    let stop = "/api/channels/principal/stop";
    let (status, said) = chat::route(&d, "POST", stop, "", &Value::Null).unwrap();
    assert_eq!(status, 500, "{said}");
    assert!(chat::take(&d, "principal").is_err());
    let (_, ev) = page_events(&d);
    assert_eq!(
        (&ev["queued"], ev["events"].as_array().unwrap().len()),
        (&json!(1), 0),
        "nothing said of a turn that took nothing: {ev}"
    );
}

// Clio's words come a hundred a second: each is a line of the events file, and the state, which
// waits for the disk, is not written for them. Their `seq` goes on all the same, also after a line
// left half written.
#[test]
fn an_event_writes_only_the_events_file() {
    use std::io::Write as _;
    use std::os::unix::fs::MetadataExt;
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    let taken = chat::take(&d, "principal").unwrap().unwrap();
    let dir = d.data.join("web/chat");
    let ino = || std::fs::metadata(dir.join("principal.json")).unwrap().ino();
    let before = ino();
    let delta = |t: &str| json!({"kind": "text_delta", "text": t});
    chat::push(&d, "principal", delta("a"));
    let mut f = std::fs::File::options()
        .append(true)
        .open(dir.join("principal.events.jsonl"))
        .unwrap();
    f.write_all(br#"{"kind":"text_del"#).unwrap();
    chat::push(&d, "principal", delta("b"));
    assert_eq!(chat::queue(&d, "principal", "hola", "c1").unwrap(), (1, 3));
    assert_eq!(ino(), before, "the state is as it was");
    chat::ended(&d, "principal", taken, &super::super::away::Outcome::Done);
    let (_, ev) = page_events(&d);
    let seen: Vec<(u64, &str)> = ev["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["seq"].as_u64().unwrap(), e["kind"].as_str().unwrap()))
        .collect();
    assert_eq!(
        seen,
        [
            (1, "turn_start"),
            (2, "text_delta"),
            (3, "text_delta"),
            (4, "turn_end")
        ],
        "{ev}"
    );
}

/// The processes that took what `principal`'s turns carry are dead: their pids are others' now.
fn all_die(d: &Dirs) {
    all_die_in(d, "principal");
}

fn all_die_in(d: &Dirs, key: &str) {
    let p = d.data.join(format!("web/chat/{key}.json"));
    let mut s: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    for t in s["taken"].as_array_mut().unwrap() {
        t["by"]["pid_start"] = json!(0);
    }
    std::fs::write(&p, s.to_string()).unwrap();
}

// The very first thing a page asks for is the main channel: it is there, with nothing made before.
#[test]
fn the_main_channel_is_there_from_the_first_request() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let get = |key: &str| {
        let path = format!("/api/channels/{key}/messages");
        chat::route(&d, "GET", &path, "", &Value::Null).unwrap().0
    };
    assert_eq!((get("principal"), get("other")), (200, 404));
}

// A turn that took messages and died before they went to the model gives them back, first and once
// (the page's retry with the same id finds them waiting), and they are taken again; one that lives
// keeps them. The state is one that Clio 0.21.0 wrote.
#[test]
fn a_dead_turns_messages_wait_again_once() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let dir = d.data.join("web/chat");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("principal.json"),
        r#"{"next_turn": 3, "seq": 9, "queue": [{"client_id": "c1", "text": "uno", "at_ms": 1}],
            "seen": [{"client_id": "c0", "turn": 2}], "read_ms": 7, "open": 0, "page": true}"#,
    )
    .unwrap();
    assert_eq!(chat::queue(&d, "principal", "cero", "c0").unwrap(), (2, 9));
    let taken = chat::take(&d, "principal").unwrap().unwrap();
    assert_eq!((taken.turn, taken.text().as_str()), (3, "uno"));
    chat::queue(&d, "principal", "dos", "c2").unwrap();
    chat::tick(&d, &mut HashMap::new(), record);
    let (_, ev) = page_events(&d);
    assert_eq!(ev["queued"], 1, "a live turn keeps its own: {ev}");
    all_die(&d);
    assert_eq!(chat::queue(&d, "principal", "uno", "c1").unwrap().0, 4);
    let (_, ev) = page_events(&d);
    assert_eq!(ev["queued"], 2, "{ev}");
    assert_eq!(ev["events"][1]["outcome"], "waiting", "{ev}");
    // Whoever comes late to it: nothing is given back twice, and it may not go to the model.
    assert!(chat::sent(&d, "principal", &taken).is_err());
    chat::put_back(&d, "principal", taken);
    let again = chat::take(&d, "principal").unwrap().unwrap();
    assert_eq!((again.turn, again.text().as_str()), (4, "uno\n\ndos"));
    chat::sent(&d, "principal", &again).unwrap();
    chat::ended(&d, "principal", again, &super::super::away::Outcome::Done);
    all_die(&d);
    assert!(chat::take(&d, "principal").unwrap().is_none(), "it ended");
}

// What a newer Clio left in the queue, of a kind this one does not know (no words, a field it
// ignores), is dropped unsaid, also when a turn that died gives it back: no message of the person's,
// none that failed, no place of theirs taken, no turn started, on the page or at the terminal.
#[test]
fn an_item_of_a_kind_this_clio_does_not_know_is_dropped() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    session(
        &d,
        "r1",
        None,
        None,
        &[("user", "uno"), ("assistant", "dos")],
    );
    let p = d.data.join("web/chat/principal.json");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let new = json!({"client_id": "new:1", "text": "", "at_ms": 1, "later": "x"});
    let newer = |taken: &Value| {
        let s = json!({"next_turn": 3, "queue": vec![new.clone(); chat::MAX_QUEUED],
            "taken": taken, "seen": [{"client_id": "new:1", "turn": 2}]});
        std::fs::write(&p, s.to_string()).unwrap();
    };
    let dead = |sent: bool| {
        json!([{"of": {"turn": 2, "queued": [new.clone()]}, "sent": sent,
            "by": {"pid": std::process::id(), "pid_start": 0}}])
    };
    for taken in [json!([]), dead(false), dead(true)] {
        newer(&taken);
        let (_, ev) = page_events(&d);
        assert_eq!(ev["queued"], 0, "{ev}");
        assert!(!chat::any_waits(&d));
        newer(&taken);
        assert!(chat::tick(&d, &mut HashMap::new(), record) && started(&d).is_empty());
        newer(&taken);
        assert_eq!(chat::take(&d, "principal").unwrap(), None);
        newer(&taken);
        assert_eq!(chat::taken_by(&d, "r1").unwrap(), None);
        // The person's own goes, alone.
        newer(&taken);
        chat::queue(&d, "principal", "hola", "c1").unwrap();
        let (_, t) = chat::taken_by(&d, "r1").unwrap().unwrap();
        assert_eq!((t.text().as_str(), t.queued.len()), ("hola", 1));
        let (_, ev) = page_events(&d);
        assert!(!ev.to_string().contains(r#""kind":"error""#), "{ev}");
    }
}

// A turn that died before anything came of its words, sent or not, gives them back: a new
// conversation is not on disk before the first answer, and they would be lost. Not for ever.
#[test]
fn a_dead_turn_nothing_came_of_gives_its_messages_back() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    for turn in 1..=3 {
        let taken = chat::take(&d, "principal").unwrap().unwrap();
        assert_eq!((taken.turn, taken.text().as_str()), (turn, "hola"));
        chat::sent(&d, "principal", &taken).unwrap();
        // What Clio's own code says there is not an answer.
        chat::push(&d, "principal", json!({"kind": "note", "text": "bypass"}));
        all_die(&d);
    }
    assert!(chat::take(&d, "principal").unwrap().is_none());
    let (_, ev) = page_events(&d);
    let all = ev["events"].as_array().unwrap();
    assert_eq!(all[all.len() - 1]["outcome"], "not_run", "{ev}");
}

// The host's log has an action before it runs, the page's event may come after: with one there since
// the turn began, its words are not sent again.
#[test]
fn a_dead_turn_the_host_acted_in_never_sends_its_messages_again() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let host = crate::cli::pending::state(&d);
    std::fs::create_dir_all(&host).unwrap();
    let acted =
        || clio_toolhost::host::log_line(&host, "r", "s", "exec", "x", false, "run", "r", None);
    // One of before says nothing of it.
    acted().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    chat::queue(&d, "principal", "manda el correo", "c1").unwrap();
    for act in [false, true] {
        let taken = chat::take(&d, "principal").unwrap().unwrap();
        chat::sent(&d, "principal", &taken).unwrap();
        if act {
            acted().unwrap();
        }
        all_die(&d);
    }
    assert!(chat::take(&d, "principal").unwrap().is_none());
    let (_, ev) = page_events(&d);
    let all = ev["events"].as_array().unwrap();
    assert_eq!(all[all.len() - 1]["outcome"], "stopped", "{ev}");
}

// A turn that died once something came of its words ends as one that did not finish, which the chat
// and the person's devices say, and its words are never sent again, not even when the page sends them
// again with the same id.
#[test]
fn a_dead_turn_that_had_sent_its_messages_never_sends_them_again() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    chat::queue(&d, "principal", "manda el correo", "c1").unwrap();
    let taken = chat::take(&d, "principal").unwrap().unwrap();
    chat::sent(&d, "principal", &taken).unwrap();
    let tool = json!({"kind": "tool", "name": "bash", "state": "start"});
    chat::push(&d, "principal", tool);
    all_die(&d);
    chat::tick(&d, &mut HashMap::new(), record);
    assert!(started(&d).is_empty());
    let (_, ev) = page_events(&d);
    let last = ev["events"].as_array().unwrap();
    assert_eq!(
        (last.len(), &last[2]["outcome"]),
        (3, &json!("stopped")),
        "{ev}"
    );
    let state = std::fs::read_to_string(d.data.join("web/chat/principal.json")).unwrap();
    assert_eq!(state.matches(chat::cut_note()).count(), 1, "{state}");
    let told = d.data.join("web/push/new");
    assert_eq!(std::fs::read_dir(&told).unwrap().count(), 1, "told once");
    assert_eq!(
        chat::queue(&d, "principal", "manda el correo", "c1").unwrap(),
        (1, 3)
    );
    assert!(chat::take(&d, "principal").unwrap().is_none());
}

// Messages whose turn dies each time it starts are not tried for ever; those, and the ones of a
// turn that did not run, are not sent: sent again by the page with their id, they go.
#[test]
fn messages_not_sent_go_when_they_are_sent_again() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let send = || chat::queue(&d, "principal", "hola", "c1").unwrap().0;
    send();
    for _ in 0..3 {
        chat::take(&d, "principal").unwrap().unwrap();
        all_die(&d);
    }
    assert!(chat::take(&d, "principal").unwrap().is_none());
    let (_, ev) = page_events(&d);
    let last = ev["events"].as_array().unwrap();
    assert_eq!(last[last.len() - 2]["client_ids"], json!(["c1"]), "{ev}");
    assert_eq!(last[last.len() - 1]["outcome"], "not_run", "{ev}");
    assert_eq!(send(), 4);
    let taken = chat::take(&d, "principal").unwrap().unwrap();
    let why = super::super::away::Outcome::NotRun("the vault is closed".into());
    chat::ended(&d, "principal", taken, &why);
    assert_eq!(send(), 5);
    assert!(chat::take(&d, "principal").unwrap().is_some());
}

// A turn whose session did not start: when it is Pi's failure the person reads that they may send
// it again, never how Clio starts; what they can settle is said.
#[test]
fn a_turn_that_did_not_open_says_only_what_is_the_persons_to_settle() {
    use super::super::away::{NOT_OPEN, Outcome};
    let slow = clio_brain::pi::PiError::Timeout {
        what: "comando get_state".into(),
        secs: 120,
    };
    let locked = "the vault is locked: clio vault start";
    for (e, told) in [(slow.to_string(), false), (locked.to_owned(), true)] {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        person_channels::all(&d);
        chat::queue(&d, "principal", "hola", "c1").unwrap();
        let taken = chat::take(&d, "principal").unwrap().unwrap();
        let why = Outcome::NotRun(format!("{NOT_OPEN}: {e}"));
        chat::ended(&d, "principal", taken, &why);
        let (_, ev) = page_events(&d);
        let all = ev["events"].as_array().unwrap();
        let said = all.iter().find(|e| e["kind"] == "error").unwrap();
        assert_eq!(said["client_ids"], json!(["c1"]), "{ev}");
        assert_eq!(said["text"].as_str().unwrap().contains(&e), told, "{ev}");
    }
}

// A Clio 0.21.0 still open (the page's service before its restart) writes the state again without
// what it does not know, `taken`: what a live turn took still goes, or waits again, once.
#[test]
fn an_older_clio_beside_a_turn_loses_no_message() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let older = || {
        let p = d.data.join("web/chat/principal.json");
        let mut s: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        s.as_object_mut().unwrap().remove("taken");
        std::fs::write(&p, s.to_string()).unwrap();
    };
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    let taken = chat::take(&d, "principal").unwrap().unwrap();
    older();
    chat::put_back(&d, "principal", taken.clone());
    chat::put_back(&d, "principal", taken);
    let again = chat::take(&d, "principal").unwrap().unwrap();
    assert_eq!((again.turn, again.text().as_str()), (2, "hola"));
    older();
    chat::sent(&d, "principal", &again).unwrap();
    chat::push(
        &d,
        "principal",
        json!({"kind": "text_delta", "text": "Hola"}),
    );
    all_die(&d);
    assert!(chat::take(&d, "principal").unwrap().is_none());
    let (_, ev) = page_events(&d);
    let last = ev["events"].as_array().unwrap().last().unwrap();
    assert_eq!(last["outcome"], "stopped", "kept as sent: {ev}");
}

// The 15 s before a second start are for the message whose turn is starting, or gave it back: one
// sent after a short turn starts at once, and so does one sent again because it was not sent.
#[test]
fn only_the_same_message_waits_to_start_again() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let mut kicked = HashMap::new();
    let mut starts = || {
        chat::tick(&d, &mut kicked, record);
        chat::tick(&d, &mut kicked, record);
        started(&d).len()
    };
    let send = |id: &str| chat::queue(&d, "principal", "hola", id).unwrap();
    let take = || chat::take(&d, "principal").unwrap().unwrap();
    send("c1");
    assert_eq!(starts(), 1);
    chat::put_back(&d, "principal", take());
    assert_eq!(starts(), 1, "given back: the same one");
    take();
    all_die(&d);
    assert_eq!(starts(), 1, "its turn died: the same one");
    chat::ended(&d, "principal", take(), &super::super::away::Outcome::Done);
    send("c2");
    assert_eq!(starts(), 2);
    // Its page sends it again later, with its id.
    std::thread::sleep(std::time::Duration::from_millis(2));
    let why = super::super::away::Outcome::NotRun("no".into());
    chat::ended(&d, "principal", take(), &why);
    send("c2");
    assert_eq!(starts(), 3);
}

// What the person writes while a turn works on their words joins it (`join`): the page is told in the
// same turn, whose start does not move; it is not sent again when the turn ends; if the process dies
// before anything came of it, it waits again, and the turn's own words do not.
#[test]
fn a_message_written_meanwhile_joins_the_running_turn() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let tool = json!({"kind": "tool", "name": "bash", "state": "start"});
    let begin = |first: &str, then: &str| {
        chat::queue(&d, "principal", first, first).unwrap();
        let taken = chat::take(&d, "principal").unwrap().unwrap();
        chat::sent(&d, "principal", &taken).unwrap();
        chat::push(&d, "principal", tool.clone());
        assert!(!chat::wrote(&d, "principal"));
        assert_eq!(chat::join(&d, "principal", taken.turn), None);
        chat::queue(&d, "principal", then, then).unwrap();
        assert!(chat::wrote(&d, "principal"));
        assert_eq!(
            chat::join(&d, "principal", taken.turn).as_deref(),
            Some(then)
        );
        taken
    };
    let taken = begin("uno", "dos");
    let ev = page_events(&d).1;
    assert_eq!(
        (&ev["queued"], &ev["events"][2]["turn"]),
        (&json!(0), &json!(1)),
        "{ev}"
    );
    assert_eq!(ev["events"][2]["client_ids"], json!(["dos"]), "{ev}");
    let state = || {
        let s = std::fs::read(d.data.join("web/chat/principal.json")).unwrap();
        serde_json::from_slice::<Value>(&s).unwrap()
    };
    assert_eq!(state()["open"], 1, "the turn began before");
    // It goes again in another session: with both.
    assert_eq!(chat::whole(&d, "principal", &taken).text(), "uno\n\ndos");
    chat::sent(&d, "principal", &taken).unwrap();
    assert_eq!(chat::whole(&d, "principal", &taken).text(), "uno\n\ndos");
    chat::ended(&d, "principal", taken, &super::super::away::Outcome::Done);
    assert!(chat::take(&d, "principal").unwrap().is_none());
    // The page's retry with its id is answered as taken.
    assert_eq!(chat::queue(&d, "principal", "dos", "dos").unwrap().0, 1);
    assert!(!chat::wrote(&d, "principal"));

    begin("tres", "cuatro");
    all_die(&d);
    let again = chat::take(&d, "principal").unwrap().unwrap();
    assert_eq!(again.text(), "cuatro");
    chat::ended(&d, "principal", again, &super::super::away::Outcome::Done);
    begin("cinco", "seis");
    chat::push(&d, "principal", tool.clone());
    all_die(&d);
    assert!(
        chat::take(&d, "principal").unwrap().is_none(),
        "it was read"
    );
}

// In the history too it is one turn: the person's messages, and one answer. What she had written
// before a step, or was writing when they wrote again, is not a message; one that was whole is.
#[test]
fn a_turn_the_person_wrote_in_again_has_one_answer() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let ask = clio_brain::pi::preprompt::JOINED_ASK;
    let joins = |w: &str| {
        let text =
            format!("<clio-context>\ntime: t\nClio's request: {ask}\n</clio-context>\n\n{w}");
        json!({"role": "user", "content": text})
    };
    let clio =
        |text: &str, stop: &str| json!({"role": "assistant", "content": text, "stopReason": stop});
    let file = session(&d, "20261201-aaaa", None, None, &[("user", "hola")]);
    for (n, m) in [
        clio("Hola.", "stop"),
        json!({"role": "user", "content": "un viaje"}),
        clio("Voy a mirar.", "toolUse"),
        clio("El viaje val", "aborted"),
        joins("un viaje"),
        clio("Miro otra vez.", "toolUse"),
        clio("", "aborted"),
        joins("en marzo"),
        clio("En marzo vale 3.", "stop"),
        joins("gracias"),
        clio("Con gusto.", "stop"),
    ]
    .into_iter()
    .enumerate()
    {
        append(&file, &format!("e{n}"), m);
    }
    let all = [
        "person hola",
        "clio Hola.",
        "person un viaje",
        "person un viaje",
        "person en marzo",
        "clio En marzo vale 3.",
        "person gracias",
        "clio Con gusto.",
    ];
    assert_eq!(newest(&d), all);
    assert_eq!(
        shown(&d, "limit=1").0,
        all[2..],
        "a turn is never cut in two"
    );
}
