//! S-95 on the page: «Yes, and don't ask again for…» in the server's own words, the line in the
//! chat when it learns, and the list with its way back.
#![allow(clippy::unwrap_used)]
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::path::Path;

use clio_toolhost::ask::HostRules;
use clio_toolhost::learned::{self, Kind};
use serde_json::{Value, json};

use super::super::channels;
use super::super::home::{Config, Dirs};
use super::super::pending;
use super::super::services::tests::dirs_in;
use super::chat;
use super::tests_chat::session;
use super::tests_parts::Page;

const RUN: &str = "20261201-aaaa";

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
}

/// `command` as the tool host sets it aside in a clean conversation, with `kinds`.
fn aside(d: &Dirs, id: &str, command: &str, kinds: &[Kind]) {
    let args = json!({ "command": command });
    let action = clio_node::Action {
        id: String::new(),
        tool: "exec".into(),
        args: args.clone(),
    };
    let now = super::super::now_ms();
    let p = json!({"id": id, "class": "send", "tool": "exec", "args": args, "hash": action.hash(),
        "what": command, "run": RUN, "session": "s1", "created_ms": now,
        "expires_ms": now + 3_600_000, "state": "waiting", "kinds": kinds});
    let dir = pending::state(d).join("pending");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{id}.json")), p.to_string()).unwrap();
}

fn item(p: &Page, id: &str) -> Value {
    let list = p.get("/api/pending");
    let items = list["items"].as_array().unwrap();
    items.iter().find(|i| i["id"] == id).unwrap().clone()
}

fn yes(p: &Page, id: &str, always: bool) -> Value {
    let body = json!({"digest": item(p, id)["digest"], "window": false, "always": always});
    let got = p.post(&format!("/api/pending/{id}/approve"), &body);
    json!({"status": got.status, "body": serde_json::from_str::<Value>(&got.body).unwrap()})
}

/// The lines of Clio's own code in the chat, as a page opened now reads them.
fn notes(d: &Dirs) -> Vec<String> {
    let path = "/api/channels/principal/messages";
    let (_, v) = chat::route(d, "GET", path, "", &Value::Null).unwrap();
    let all = v["items"].as_array().unwrap();
    let text = |e: &Value| e["text"].as_str().unwrap().to_owned();
    all.iter()
        .filter(|e| e["role"] == "note")
        .map(text)
        .collect()
}

// S-95: the button is offered only for an item whose yes counts, its words are part of what the
// yes sends back, and a yes with it to any other runs nothing. What it teaches is one line in the
// chat and one on the list, which the person takes off.
#[test]
fn a_yes_that_teaches_is_offered_only_where_it_counts() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let mut cfg = Config::default_with(Vec::new());
    cfg.jev.enabled = true;
    std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
    channels::all(&d);
    session(
        &d,
        RUN,
        None,
        None,
        &[("user", "uno"), ("assistant", "dos")],
    );
    let proj = d.home.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    git(&d.home, &["init", "-q", "--bare", "a.git"]);
    git(&proj, &["init", "-q", "-b", "main"]);
    git(&proj, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let bare = d.home.join("a.git").display().to_string();
    git(&proj, &["remote", "add", "origin", &bare]);
    let push = "cd proj && git push origin main";
    let rules = HostRules::factory();
    // `git` has five seconds to answer, and a loaded machine may need more: asked again then.
    let kinds = (0..6)
        .find_map(|_| learned::kinds(push, &d.home, &rules))
        .unwrap();
    aside(&d, "ab01", push, &kinds);
    aside(&d, "ab02", "sh subir.sh", &[]);
    let p = Page::new(&d);
    let words = item(&p, "ab01")["always"].as_str().unwrap().to_owned();
    assert!(words.contains("main") && words.contains(&bare), "{words}");
    assert!(item(&p, "ab02")["always"].is_null());
    assert_eq!(yes(&p, "ab02", true)["status"], 400);
    assert_eq!(p.get("/api/pending")["learned"], json!([]));
    // Flagged since: no button. The judge off: none either.
    let marks = d.runs.join(RUN).join("toolhost/tainted.json");
    std::fs::create_dir_all(marks.parent().unwrap()).unwrap();
    std::fs::write(&marks, r#"{"sources":["suspect"]}"#).unwrap();
    assert!(item(&p, "ab01")["always"].is_null());
    std::fs::remove_file(&marks).unwrap();
    // The list says what was taught, and gives it back.
    let state = pending::state(&d);
    let taught: clio_toolhost::pending::Pending = {
        let f = state.join("pending/ab01.json");
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        v["id"] = json!("ab09");
        v["state"] = json!({"done": {"exit_code": 0, "output_tail": ""}});
        serde_json::from_value(v).unwrap()
    };
    chat::taught(&d, &taught, false);
    assert!(notes(&d).is_empty(), "nothing was taught");
    chat::taught(&d, &taught, true);
    let said = notes(&d);
    assert!(said.len() == 1 && said[0].contains(&words), "{said:?}");
    let list = p.get("/api/pending")["learned"].clone();
    assert_eq!(list[0]["what"], words, "{list}");
    p.ok("/api/learned/forget", &json!({"id": list[0]["id"]}));
    assert_eq!(p.get("/api/pending")["learned"], json!([]));
    assert_eq!(
        p.post("/api/learned/forget", &json!({"id": "x"})).status,
        422
    );
    // The whole way, where commands run: the yes runs it, and teaches.
    let got = yes(&p, "ab01", true);
    let done = &got["body"]["done"][0];
    if done["error"]
        .as_str()
        .is_some_and(|e| e.contains("no host launcher"))
    {
        assert!(std::env::var_os("CLIO_REQUIRE_JAIL").is_none(), "{got}");
        eprintln!("SKIPPED (the host launcher cannot run here): {got}");
        return;
    }
    assert!(done["said"].is_string(), "{got}");
    assert_eq!(learned::list(&state), kinds);
    assert_eq!(notes(&d).len(), 2);
}
