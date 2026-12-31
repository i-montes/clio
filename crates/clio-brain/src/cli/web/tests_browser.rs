//! The person's browsers (S-102) through the page's server for real: the extension's requests by
//! hand, and the tool host's orders through its socket.
#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;

use super::super::home::Dirs;
use super::super::services::tests::dirs_in;
use super::tests::{Got, Running, call, get, json_post, login, start};
use super::*;

fn page_post(r: &Running, path: &str, (cookie, csrf): &(String, String), body: &Value) -> Got {
    let mut h = json_post(r.port);
    h.push(("Cookie", cookie.clone()));
    h.push((auth::HEADER, csrf.clone()));
    let h: Vec<_> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
    call(r.port, "POST", path, &h, &body.to_string())
}

/// A request of the extension's.
fn ext(port: u16, op: &str, key: &str, body: &Value) -> Got {
    let h = [
        ("Origin", browser::ORIGIN),
        ("Content-Type", "application/json"),
        (browser::HEADER, key),
    ];
    let path = format!("/api/browser/{op}");
    call(port, "POST", &path, &h, &body.to_string())
}

fn value(g: &Got) -> Value {
    serde_json::from_str(&g.body).unwrap_or_else(|e| panic!("{e}: {}", g.body))
}

/// An order of the tool host's, and its answer.
fn order(d: &Dirs, v: &Value) -> Value {
    let mut s = UnixStream::connect(browser_sock(d)).unwrap();
    s.write_all(format!("{v}\n").as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// Connects a browser: its key and its id.
fn connect(r: &Running, session: &(String, String), name: &str) -> (String, String) {
    let got = page_post(r, "/api/browser/connect", session, &json!({ "name": name }));
    assert_eq!(got.status, 200, "{}", got.body);
    let v = value(&got);
    let s = |k: &str| v[k].as_str().unwrap().to_owned();
    (s("token"), s("id"))
}

/// A browser that answers its next order with what it was asked.
fn answers_one(port: u16, key: &str, focused_ms: u64) -> std::thread::JoinHandle<Value> {
    let key = key.to_owned();
    std::thread::spawn(move || {
        let said =
            json!({ "version": browser::version(), "paused": false, "focused_ms": focused_ms });
        for _ in 0..10 {
            let job = value(&ext(port, "next", &key, &said));
            if job["n"].is_u64() {
                let text = format!("{} {}", job["op"].as_str().unwrap(), job["args"]);
                let done = json!({ "n": job["n"], "ok": true, "text": text });
                assert_eq!(ext(port, "done", &key, &done).status, 200);
                return job;
            }
        }
        panic!("no order came");
    })
}

// S-102: a browser is connected by the person's session alone; its key opens only its own three
// requests, only from the extension's origin, and only until the person takes it off.
#[test]
fn only_the_persons_session_connects_a_browser_and_its_key_opens_nothing_else() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let r = start(&d);
    let who = login(&r);
    let port = r.port;
    let none = (String::new(), String::new());
    let refused = page_post(&r, "/api/browser/connect", &none, &json!({}));
    assert_eq!(refused.status, 401);
    let (key, id) = connect(&r, &who, "Chrome · macOS\u{202e}");
    let kept = d.data.join("web/browsers.json");
    let text = std::fs::read_to_string(&kept).unwrap();
    assert!(!text.contains(&key) && text.contains(&id), "{text}");
    let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let mode = std::fs::metadata(browser_sock(&d))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    assert_eq!(ext(port, "next", &key, &json!({})).status, 200);
    assert_eq!(ext(port, "next", &"0".repeat(64), &json!({})).status, 401);
    assert_eq!(ext(port, "next", "", &json!({})).status, 401);
    // The page's own origin, another extension's and none are not the extension.
    for from in [auth::origin(port).as_str(), "chrome-extension://otra", ""] {
        let h = [
            ("Origin", from),
            ("Content-Type", "application/json"),
            (browser::HEADER, key.as_str()),
        ];
        let got = call(port, "POST", "/api/browser/next", &h, "{}");
        assert_eq!(got.status, 403, "{from:?}");
    }
    // Its key is no session: not in its header, nor in the page's.
    let h = [
        (browser::HEADER, key.as_str()),
        (auth::HEADER, key.as_str()),
    ];
    assert_eq!(call(port, "GET", "/api/state", &h, "").status, 401);
    assert_eq!(call(port, "GET", "/api/browsers", &h, "").status, 401);

    let list = value(&get(&r, "/api/browsers", &who.0, &who.1));
    let b = &list["browsers"][0];
    assert_eq!(
        b["name"], "Chrome · macOS\u{fffd}",
        "a control character is shown, not kept"
    );
    assert_eq!(
        (&b["on"], &b["old"]),
        (&json!(true), &json!(true)),
        "no version is an old one"
    );
    let got = page_post(&r, "/api/browsers/forget", &who, &json!({ "id": id }));
    assert_eq!(got.status, 200, "{}", got.body);
    assert_eq!(ext(port, "next", &key, &json!({})).status, 401);
    let said = order(&d, &json!({ "op": "tabs" }));
    assert_eq!(said["ok"], false);
    assert!(
        said["text"].as_str().unwrap().contains("no browser"),
        "{said}"
    );
}

// S-102: an order goes to the browser it names, or to the one the person last had in front, and
// each gives back only what it was handed; one that does not answer holds nobody.
#[test]
fn an_order_goes_to_its_browser_and_its_answer_comes_back() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let r = start(&d);
    let who = login(&r);
    let port = r.port;
    let (old, old_id) = connect(&r, &who, "Brave · Linux");
    let (new, new_id) = connect(&r, &who, "Chrome · macOS");
    // Both here, the second one in front.
    let hers = value(&ext(port, "next", &old, &json!({ "focused_ms": 60_000 })))["hers"].clone();
    assert_eq!(hers, json!([auth::origin(port)]));
    ext(port, "next", &new, &json!({ "focused_ms": 0 }));

    let b = answers_one(port, &new, 0);
    let said = order(
        &d,
        &json!({ "op": "open", "args": { "url": "https://a.example/" } }),
    );
    assert_eq!(said["text"], "open {\"url\":\"https://a.example/\"}");
    b.join().unwrap();
    let b = answers_one(port, &old, 60_000);
    let said = order(
        &d,
        &json!({ "op": "see", "browser": old_id, "args": { "tab": 7 } }),
    );
    assert_eq!(said["text"], "see {\"tab\":7}");
    let n = b.join().unwrap()["n"].clone();
    // An answer nobody waits for, or of another browser's order, is nothing.
    ext(
        port,
        "done",
        &new,
        &json!({ "n": n, "ok": true, "text": "x" }),
    );
    let both = [answers_one(port, &old, 60_000), answers_one(port, &new, 0)];
    let said = order(&d, &json!({ "op": "tabs" }));
    let text = said["text"].as_str().unwrap();
    assert!(text.starts_with("Chrome · macOS\ntabs {}") && text.contains("Brave · Linux\ntabs {}"));
    both.into_iter().for_each(|b| drop(b.join().unwrap()));

    // Nobody asks any more: said soon, and the browser counts as gone.
    let said = order(&d, &json!({ "op": "see", "browser": new_id }));
    assert!(
        said["text"].as_str().unwrap().contains("nothing was done"),
        "{said}"
    );
    let said = order(&d, &json!({ "op": "see", "browser": new_id }));
    assert!(
        said["text"].as_str().unwrap().contains("not reachable"),
        "{said}"
    );
    let said = order(&d, &json!("nada"));
    assert_eq!(said["ok"], false);
}

// S-102: an order waits for the browser to end what it is doing, also when that takes longer than
// a free one has to answer (an approved act behind a long wait is not lost).
#[test]
fn an_order_behind_a_long_one_is_not_lost() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let r = start(&d);
    let who = login(&r);
    let port = r.port;
    let (key, id) = connect(&r, &who, "Chrome · macOS");
    ext(port, "next", &key, &json!({ "focused_ms": 0 }));
    std::thread::scope(|s| {
        let first = s.spawn(|| order(&d, &json!({ "op": "wait", "browser": id })));
        let job = value(&ext(port, "next", &key, &json!({ "focused_ms": 0 })));
        assert_eq!(job["op"], "wait");
        let second = s.spawn(|| order(&d, &json!({ "op": "click", "browser": id })));
        std::thread::sleep(Duration::from_millis(2500));
        ext(
            port,
            "done",
            &key,
            &json!({ "n": job["n"], "ok": true, "text": "waited" }),
        );
        // It takes a moment to ask again.
        std::thread::sleep(Duration::from_millis(600));
        answers_one(port, &key, 0).join().unwrap();
        assert_eq!(first.join().unwrap()["text"], "waited");
        assert_eq!(second.join().unwrap()["ok"], true);
    });
}

// The extension comes from the page as a zip its reader opens, for the person's session only.
#[test]
fn the_page_hands_over_the_extension() {
    let t = tempfile::tempdir().unwrap();
    let r = start(&dirs_in(t.path()));
    let (cookie, csrf) = login(&r);
    assert_eq!(get(&r, "/api/browser/extension", "", "").status, 401);
    let got = get(&r, "/api/browser/extension", &cookie, &csrf);
    assert_eq!(got.status, 200);
    assert!(got.head.contains("application/zip"));
    assert!(got.body.starts_with("PK\u{3}\u{4}"));
    for f in [
        "manifest.json",
        "background.js",
        "content.js",
        "popup.html",
        "_locales/es/messages.json",
    ] {
        assert!(got.body.contains(&format!("clio-navegador/{f}")), "{f}");
    }
    assert!(!got.body.contains("test/run.mjs"));
    assert_eq!(browser::crc32(b"123456789"), 0xCBF4_3926);
    let m: Value =
        serde_json::from_str(include_str!("../../../../../apps/extension/manifest.json")).unwrap();
    assert_eq!(m["version"], browser::version());
    // What it may ask of the browser: a new permission is looked at here first.
    let may = json!([
        "debugger",
        "tabs",
        "tabGroups",
        "scripting",
        "storage",
        "alarms"
    ]);
    assert_eq!(m["permissions"], may);
    assert_eq!(m["incognito"], "not_allowed");
    assert!(m["content_scripts"].is_null() && m["externally_connectable"].is_null());
}

// S-102: the person's yes in the page to an act in their browser: the browser answers through this
// same page, which goes on meanwhile. The card says what the extension saw.
#[test]
fn a_yes_on_the_page_is_done_in_the_browser_while_the_page_goes_on() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let cfg = super::super::home::Config::default_with(Vec::new());
    std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
    let r = start(&d);
    let who = login(&r);
    let (key, id) = connect(&r, &who, "Chrome · macOS");
    let look = json!({ "role": "button", "name": "Seguir", "text": "Enviar",
        "site": "correo.example", "host": "otro.example", "fields": [["Para", "ana@example.com"]] });
    let call = "click button «Seguir» on correo.example (it says «Enviar») with [[\"Para\",\"ana@example.com\"]]";
    let args = json!({ "action": "click", "browser": id, "call": call,
        "args": { "tab": 7, "ref": "e2", "same": look, "whole": true } });
    let action = clio_node::Action {
        id: String::new(),
        tool: "browser".into(),
        args: args.clone(),
    };
    let now = super::super::now_ms();
    let p = json!({ "id": "ab01", "class": "send", "tool": "browser", "args": args,
        "hash": action.hash(), "what": call, "run": "r1", "session": "s1", "created_ms": now,
        "expires_ms": now + 3_600_000, "state": "waiting",
        "reason": clio_toolhost::grant::PAGE_ACT });
    let dir = super::super::pending::state(&d).join("pending");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ab01.json"), p.to_string()).unwrap();

    let list = value(&get(&r, "/api/pending", &who.0, &who.1));
    let shown = &list["items"][0];
    let rows: Vec<&str> = (shown["rows"].as_array().unwrap().iter())
        .map(|r| r["text"].as_str().unwrap())
        .collect();
    for said in [
        "«Seguir» on correo.example",
        "says «Enviar»",
        "frame of otro.example",
        "Para: ana@example.com",
    ] {
        assert!(rows.iter().any(|r| r.contains(said)), "{said}: {rows:?}");
    }
    let b = answers_one(r.port, &key, 0);
    let yes = json!({ "digest": shown["digest"], "window": false });
    let got = page_post(&r, "/api/pending/ab01/approve", &who, &yes);
    assert!(
        got.status == 200 && got.body.contains("click {"),
        "{}",
        got.body
    );
    let job = b.join().unwrap();
    assert_eq!(
        (&job["op"], &job["args"]["ref"]),
        (&json!("click"), &json!("e2"))
    );
    let again = page_post(&r, "/api/pending/ab01/approve", &who, &yes);
    assert_eq!(again.status, 404, "once");
}
