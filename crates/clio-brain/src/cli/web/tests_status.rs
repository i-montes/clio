//! The page's Estado, through the real server: what waits comes whole and with no key, and every
//! address of it is the person's alone.
#![allow(clippy::unwrap_used)]

use serde_json::{Value, json};

use super::super::home::{Config, Dirs};
use super::super::pending;
use super::super::services::tests::dirs_in;
use super::auth;
use super::tests::{call, get, login, start};

const PATHS: [&str; 8] = [
    "/api/doctor",
    "/api/pending",
    "/api/actions",
    "/api/runs",
    "/api/rounds",
    "/api/grant",
    "/api/bypass",
    "/api/usage",
];

/// A key made here, not written in the source: no scanner should take it for a real one.
fn key() -> String {
    format!("sk-ant-api03-{}", "K4".repeat(24))
}

/// An item of the action `tool` set aside in the store the chat and `clio pending` read.
fn set_aside(d: &Dirs, id: &str, tool: &str, args: Value) {
    let dir = pending::state(d).join("pending");
    std::fs::create_dir_all(&dir).unwrap();
    let now = super::super::now_ms();
    let p = json!({
        "id": id, "class": "send", "tool": tool, "args": args, "hash": "h", "what": "",
        "run": "r1", "session": "s1", "created_ms": now, "expires_ms": now + 3_600_000,
        "state": "waiting",
    });
    std::fs::write(dir.join(format!("{id}.json")), p.to_string()).unwrap();
}

fn read(d: &Dirs, path: &str) -> (String, Value) {
    let r = start(d);
    let (cookie, csrf) = login(&r);
    let got = get(&r, path, &cookie, &csrf);
    assert_eq!(got.status, 200, "{}", got.body);
    let v = serde_json::from_str(&got.body).unwrap();
    (got.body, v)
}

// The Approvals badge counts what its tab lists as waiting: the items set aside and the tasks Clio
// left ready for the person. The task of an item that waits is that item, not one more.
#[test]
fn the_badge_counts_the_tasks_ready_for_the_person() {
    use clio_toolhost::tasks::{By, Task, TaskState, add};
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let waiting = || super::api::state(&d, None)["waiting"].clone();
    let board = super::super::tasks::dir(&d);
    let task = |title: &str, run: &str, state| {
        add(&board, Task::new(title, run, state, By::Clio), 1).unwrap()
    };
    task("en marcha", "r3", TaskState::Trabajando);
    assert_eq!(waiting(), 0);
    task("elige el título", "r2", TaskState::ListoParaTi);
    assert_eq!(waiting(), 1);
    let args = json!({"name": "x", "content": "y"});
    clio_toolhost::pending::set_aside_skill(&pending::state(&d), "r1", "s1", args, "a skill")
        .unwrap();
    let ready = |aside: bool| {
        let all = super::super::tasks::open(&d);
        let ready = all.iter().filter(|t| t.state == TaskState::ListoParaTi);
        ready.filter(|t| t.aside() == aside).count()
    };
    assert_eq!(
        (ready(true), ready(false)),
        (1, 1),
        "the item made a task of its own"
    );
    assert_eq!(waiting(), 2);
    // One set aside in a conversation with a task joins it (it waits for the person now too).
    let args = json!({"name": "z", "content": "y"});
    clio_toolhost::pending::set_aside_skill(&pending::state(&d), "r3", "s3", args, "a skill")
        .unwrap();
    assert_eq!((ready(true), ready(false)), (1, 2), "no task of its own");
    assert_eq!(waiting(), 3);
    // While what was approved runs, nothing of it waits for the person: its task does not come and go.
    let items = pending::waiting(&d);
    let of = |run: &str| items.iter().find(|p| p.run == run).unwrap().id.clone();
    let on_it = pending::state(&d).join(format!("pending/{}.ran", of("r3")));
    std::fs::write(on_it, "").unwrap();
    assert_eq!(waiting(), 2);
}

// S-36: what waits comes with its whole detail, however long, as the chat's box shows it; a
// key-looking value in its arguments, a command's or a skill's file's, never comes out.
#[test]
fn what_waits_comes_whole_and_with_no_key() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let key = key();
    let tail: String = (0..600).map(|n| format!("w{n} ")).collect();
    let command = format!("curl -H 'x-api-key: {key}' https://api.example.com/v1 && echo {tail}");
    set_aside(&d, "aa01", "exec", json!({ "command": command }));
    let mut lines: Vec<String> = (0..300).map(|n| format!("step {n} of the skill")).collect();
    lines.push(
        (0..400)
            .map(|n| format!("x{n}"))
            .collect::<Vec<_>>()
            .join("-"),
    );
    let content = format!(
        "---\nname: long\ndescription: a long one\n---\n{}\nexport KEY={key}\n",
        lines.join("\n")
    );
    clio_toolhost::pending::set_aside_skill(
        &pending::state(&d),
        "r1",
        "s1",
        json!({"name": "long", "description": "a long one", "skill_md": content, "files": []}),
        "a skill",
    )
    .unwrap();
    let (body, v) = read(&d, "/api/pending");
    assert!(!body.contains(&key) && !body.contains("K4K4"), "{body}");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{body}");
    let exec = items.iter().find(|i| i["id"] == "aa01").unwrap();
    let what = exec["what"].as_str().unwrap();
    assert!(what.contains(tail.trim_end()), "{what}");
    assert!(what.starts_with("curl -H 'x-api-key: "), "{what}");
    assert_eq!(exec["class"], "send");
    assert!(exec["rows"].is_null());
    let skill = items.iter().find(|i| i["id"] != "aa01").unwrap();
    let rows: Vec<&str> = skill["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["text"].as_str().unwrap())
        .collect();
    let all = rows.join("\n");
    for l in &lines {
        assert!(all.contains(l.as_str()), "{l} missing");
    }
    assert!(all.contains("export KEY="), "{all}");
}

// Every address of the Estado needs the session's cookie and its key, as the rest of the API.
#[test]
fn the_estado_needs_the_session() {
    let t = tempfile::tempdir().unwrap();
    let r = start(&dirs_in(t.path()));
    let (cookie, csrf) = login(&r);
    for path in PATHS {
        assert_eq!(get(&r, path, &cookie, "").status, 401, "{path}");
        assert_eq!(get(&r, path, "", &csrf).status, 401, "{path}");
        assert_eq!(
            call(
                r.port,
                "GET",
                path,
                &[("Cookie", &cookie), (auth::HEADER, &"0".repeat(64))],
                ""
            )
            .status,
            401,
            "{path}"
        );
        assert_eq!(get(&r, path, &cookie, &csrf).status, 200, "{path}");
    }
}

// The log, the rounds and the day come from the files the command line reads: newest first, a
// review's entry marked as the review's, the caps as config.json sets them.
#[test]
fn the_estado_reads_what_the_command_line_reads() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let mut cfg = Config::default_with(Vec::new());
    cfg.limits.day_steps = 400;
    std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
    let st = pending::state(&d);
    std::fs::create_dir_all(&st).unwrap();
    let row = |at: i64, run: &str, what: &str| {
        json!({"at_ms": at, "run": run, "tool": "exec", "what": what, "outcome": "done", "exit_code": 0})
            .to_string()
    };
    std::fs::write(
        st.join("actions.jsonl"),
        [row(1, "r1", "make"), row(2, "r1.review-2", "cat a")].join("\n"),
    )
    .unwrap();
    let rounds = d.data.join("round");
    std::fs::create_dir_all(&rounds).unwrap();
    std::fs::write(
        rounds.join("state.json"),
        json!({"rounds": [
            {"start_ms": 10, "ms": 5, "by": "timer", "outcome": "ok", "notices": ["mail from Ana"], "aside": 1},
            {"start_ms": 20, "ms": 5, "by": "person", "outcome": "ok"}
        ]})
        .to_string(),
    )
    .unwrap();
    let (_, v) = read(&d, "/api/actions");
    assert_eq!(v["total"], 2);
    assert_eq!(v["entries"][0]["what"], "cat a");
    assert_eq!(v["entries"][0]["second"], "review 2");
    assert!(v["entries"][1]["second"].is_null());
    let (_, v) = read(&d, "/api/rounds");
    assert_eq!(v["rounds"][0]["by"], "person");
    assert_eq!(v["rounds"][1]["notices"], json!(["mail from Ana"]));
    assert!(!v["setting"].as_array().unwrap().is_empty());
    let (_, v) = read(&d, "/api/usage");
    assert_eq!(v["caps"]["steps"], 400);
    assert_eq!(v["today"], json!({"cost_micro_usd": 0, "steps": 0}));
    assert_eq!(v["spend"]["month"]["value_micro_usd"], 0);
    assert_eq!(v["spend"]["by_model"], json!({}));
    let (_, v) = read(&d, "/api/grant");
    assert_eq!(v["line"], pending::grant_line(&d));
    let (_, v) = read(&d, "/api/bypass");
    assert_eq!(v["line"], pending::bypass_line(&d));
    assert!(v["on"].is_null());
}

// What Clio approved by herself under a window or bypass comes as the chat lists it, and a
// key-looking value in an act never comes out.
#[test]
fn the_acts_of_a_window_and_of_bypass_come_with_no_key() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let key = key();
    let st = pending::state(&d);
    std::fs::create_dir_all(&st).unwrap();
    set_aside(&d, "bb01", "exec", json!({ "command": "true" }));
    let p: clio_toolhost::pending::Pending =
        serde_json::from_str(&std::fs::read_to_string(st.join("pending/bb01.json")).unwrap())
            .unwrap();
    let act = format!("curl -H 'x-api-key: {key}' https://api.example.com/v1");
    use clio_toolhost::grant;
    grant::open(&st, 2, &["person".into()]).unwrap();
    grant::begin(&st, &p, &act).unwrap();
    grant::bypass_on(&st).unwrap();
    grant::Kind::Bypass.begin(&st, &p, &act).unwrap();
    for (path, list) in [("/api/grant", "windows"), ("/api/bypass", "history")] {
        let (body, v) = read(&d, path);
        assert!(!body.contains(&key) && !body.contains("K4K4"), "{body}");
        let acts = v[list][0]["acts"].to_string();
        assert!(acts.contains("curl -H 'x-api-key: "), "{path}: {acts}");
    }
}

// `/api/bypass` with `ui.language = es`: the page's box, its line and what still asks come in
// the person's Spanish, not the server's English.
#[test]
fn the_page_reads_bypass_in_the_persons_language() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    std::fs::create_dir_all(pending::state(&d)).unwrap();
    super::super::words::here(Some(super::super::setup::text::Lang::Es));
    let v = super::status::bypass(&d);
    super::super::words::here(None);
    assert!(
        v["line"]
            .as_str()
            .unwrap()
            .starts_with("bypass está apagado (el juez está apagado"),
        "{v}"
    );
    assert!(
        v["box"]
            .as_str()
            .unwrap()
            .starts_with("Con bypass encendido Clio no te pregunta nada"),
        "{v}"
    );
    assert!(
        v["keeps"]
            .as_str()
            .unwrap()
            .starts_with("Lo que te sigue esperando, sin que Clio te pregunte"),
        "{v}"
    );
}
