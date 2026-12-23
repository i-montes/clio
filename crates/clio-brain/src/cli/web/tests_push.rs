//! Clio's notifications on the page: a page looked at takes them, else they go to the person's
//! devices, and the sender's real script against a push service of the test's own.
#![allow(clippy::unwrap_used)]

use std::sync::Mutex;
use std::time::{Duration, Instant};

use clio_toolhost::notify::{leave, on_page};
use serde_json::{Value, json};

use super::super::Res;
use super::super::home::Dirs;
use super::super::services::tests::dirs_in;
use super::*;

/// What the tests' sender was asked to send, by data folder.
static SENT: Mutex<Vec<(std::path::PathBuf, Value)>> = Mutex::new(Vec::new());

/// The first device answers 201, one whose address says `gone` 410.
fn fake(d: &Dirs, o: &Value) -> Res<Value> {
    if o["op"] == "keys" {
        return Ok(json!({"public": "PUB", "private": "PRIV"}));
    }
    SENT.lock().unwrap().push((d.data.clone(), o.clone()));
    let results: Vec<Value> = o["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            let gone = x["endpoint"].as_str().unwrap().contains("gone");
            json!({"endpoint": x["endpoint"], "status": if gone { 410 } else { 201 }})
        })
        .collect();
    Ok(json!({ "results": results }))
}

fn sent(d: &Dirs, n: usize) -> Vec<Value> {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let all: Vec<Value> = SENT
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| *p == d.data)
            .map(|(_, o)| o.clone())
            .collect();
        if all.len() >= n || Instant::now() > end {
            return all;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn device(endpoint: &str) -> Value {
    json!({"endpoint": endpoint, "p256dh": "B".repeat(87), "auth": "a".repeat(22), "quiet": true})
}

fn new_files(d: &Dirs) -> usize {
    std::fs::read_dir(d.data.join("web/push/new")).map_or(0, Iterator::count)
}

// S-83: a page looked at takes what Clio notifies, once, and nothing goes to the devices; with
// none looked at it goes to every device, and one its browser dropped is forgotten.
#[test]
fn a_page_looked_at_takes_the_notification_else_the_devices_do() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let web = d.data.join("web");
    let mut p = push::Push::default();
    let mut ask = |at: (&str, &str), body: &Value| p.route(&d, fake, at, body, true).unwrap();
    assert_eq!(ask(("GET", "/api/push"), &Value::Null).1["key"], "PUB");
    for e in [
        "https://fcm.googleapis.com/a",
        "https://x.push.apple.com/gone",
    ] {
        assert_eq!(ask(("POST", "/api/push/on"), &device(e)).0, 200, "{e}");
    }
    leave(&web, "principal", "a &lt;b&gt;").unwrap();
    let got = ask(("POST", "/api/notices"), &Value::Null).1;
    assert_eq!(
        got["notices"],
        json!([{"channel": "principal", "name": "Clio", "text": "a <b>", "alert": false}])
    );
    assert_eq!(
        ask(("POST", "/api/notices"), &Value::Null).1["notices"],
        json!([])
    );
    leave(&web, "principal", "otra").unwrap();
    p.tick(&d, fake);
    assert_eq!((sent(&d, 0).len(), new_files(&d)), (0, 1), "somebody looks");
    // A page not looked at for a while (a new server has seen none).
    let mut p = push::Push::default();
    p.tick(&d, fake);
    let all = sent(&d, 1);
    assert_eq!(all[0]["payload"]["text"], "otra");
    assert_eq!(all[0]["devices"].as_array().unwrap().len(), 2);
    let end = Instant::now() + Duration::from_secs(5);
    while new_files(&d) > 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(new_files(&d), 0, "taken by a push service");
    leave(&web, "principal", "tercera").unwrap();
    p.tick(&d, fake);
    assert_eq!(sent(&d, 2)[1]["devices"].as_array().unwrap().len(), 1);
}

// S-83: Clio's own alert is one line with no link, says it is one (the page shows it in the
// channel open too), and waits a week for a page: no terminal says it again. What the model
// notifies waits a day.
#[test]
fn an_alert_of_clios_waits_longer_than_a_notification() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let web = d.data.join("web");
    clio_toolhost::notify::alert(&web, "principal", "ve\nhttps://evil.example/x <ya>").unwrap();
    let mut p = push::Push::default();
    let mut ask = || {
        let r = p.route(&d, fake, ("POST", "/api/notices"), &Value::Null, true);
        r.unwrap().1["notices"].clone()
    };
    assert_eq!(
        ask(),
        json!([{"channel": "principal", "name": "Clio", "text": "ve [link] <ya>", "alert": true}])
    );
    let days = |n: i64| super::super::now_ms() - n * 24 * 3_600_000;
    for (name, at, alert) in [("a", 2, true), ("b", 2, false), ("c", 8, true)] {
        let n = json!({"at_ms": days(at), "channel": "principal", "text": name, "alert": alert});
        std::fs::write(web.join(format!("push/new/{name}.json")), n.to_string()).unwrap();
    }
    let got = ask();
    assert_eq!(
        (got.as_array().unwrap().len(), &got[0]["text"]),
        (1, &json!("a"))
    );
    assert_eq!(new_files(&d), 0);
}

// S-83: a page left alone does not eat what Clio notifies: one of the channel on its screen waits
// until the page is touched, and with the page not touched for a minute it goes to the devices.
#[test]
fn a_page_left_alone_leaves_the_notification_to_the_devices() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let web = d.data.join("web");
    let mut p = push::Push::default();
    let e = device("https://fcm.googleapis.com/a");
    p.route(&d, fake, ("POST", "/api/push/on"), &e, true)
        .unwrap();
    let ask = |p: &mut push::Push, idle: i64| {
        let body = json!({"open": "principal", "idle_ms": idle});
        let r = p.route(&d, fake, ("POST", "/api/notices"), &body, true);
        r.unwrap().1["notices"].as_array().unwrap().len()
    };
    leave(&web, "principal", "una").unwrap();
    leave(&web, "contador", "otra").unwrap();
    assert_eq!(ask(&mut p, 30_000), 1, "only the other channel's");
    assert_eq!(new_files(&d), 1, "the open one's waits");
    p.tick(&d, fake);
    assert_eq!(
        sent(&d, 0).len(),
        0,
        "the page was touched half a minute ago"
    );
    std::thread::sleep(Duration::from_millis(5));
    assert_eq!(ask(&mut p, 0), 1, "touched: seen");
    assert_eq!(new_files(&d), 0);
    leave(&web, "principal", "tercera").unwrap();
    let mut p = push::Push::default();
    assert_eq!(ask(&mut p, 60_000), 0);
    p.tick(&d, fake);
    assert_eq!(sent(&d, 1)[0]["payload"]["text"], "tercera");
}

// S-83: the page sends only to the browsers' own push services, whatever it is given; the code's
// alarm forgets the devices a code turned on, and closing every session forgets them all.
#[test]
fn a_device_is_a_browsers_push_service_and_goes_with_its_session() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let mut p = push::Push::default();
    let mut on = |e: &str, tailnet| {
        p.route(&d, fake, ("POST", "/api/push/on"), &device(e), tailnet)
            .unwrap()
            .0
    };
    for bad in [
        "http://fcm.googleapis.com/a",
        "https://127.0.0.1/a",
        "https://evil.example/fcm.googleapis.com/",
        "https://fcm.googleapis.com@evil.example/a",
        "https://fcm.googleapis.com:8443/a",
        "https://evilfcm.googleapis.com/a",
        "https://push.apple.com.evil.example/a",
    ] {
        assert_eq!(on(bad, true), 422, "{bad}");
    }
    assert_eq!(
        on("https://updates.push.services.mozilla.com/a", false),
        200
    );
    assert_eq!(on("https://fcm.googleapis.com/b", true), 200);
    let kept = || std::fs::read_to_string(d.data.join("web/push/devices.json")).unwrap();
    push::forget(&d, true).unwrap();
    assert!(!kept().contains("mozilla") && kept().contains("fcm"));
    push::forget(&d, false).unwrap();
    assert!(!kept().contains("fcm"));
}

// S-83: where the person last wrote in a channel is where they are notified: the page's message
// taken for a turn, or the terminal's own.
#[test]
fn the_persons_last_words_say_where_they_are_notified() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let web = d.data.join("web");
    assert!(!on_page(&web, "principal"), "never written from the page");
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    chat::take(&d, "principal").unwrap().unwrap();
    assert!(on_page(&web, "principal"));
    chat::begin(&d, "principal", "").unwrap();
    assert!(on_page(&web, "principal"), "Clio went on by herself");
    chat::begin(&d, "principal", "desde la terminal").unwrap();
    assert!(!on_page(&web, "principal"));
    assert!(!on_page(&web, "../principal"));
}

// S-83: the real sender: the push service gets the text sealed for the browser alone (which opens
// it, RFC 8291) and signed by the page's key (RFC 8292).
#[test]
fn the_push_service_carries_what_only_the_browser_opens() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let Ok(browser) = push::node(&d, &json!({"op": "keys"})) else {
        assert!(std::env::var_os("CLIO_REQUIRE_PI").is_none(), "no Node");
        return;
    };
    let page = push::node(&d, &json!({"op": "keys"})).unwrap();
    let srv = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/device", srv.server_addr());
    let auth = "a".repeat(22);
    let order = json!({"op": "send", "public": page["public"], "private": page["private"],
        "devices": [{"endpoint": url, "p256dh": browser["public"], "auth": auth}],
        "payload": {"text": "la reunión es a las 3"}});
    let dd = d.clone();
    let sender = std::thread::spawn(move || push::node(&dd, &order).unwrap());
    let mut rq = srv.recv_timeout(Duration::from_secs(20)).unwrap().unwrap();
    let mut body = Vec::new();
    rq.as_reader().read_to_end(&mut body).unwrap();
    let signed = header(&rq, "Authorization").unwrap().to_owned();
    assert_eq!(header(&rq, "Content-Encoding"), Some("aes128gcm"));
    rq.respond(tiny_http::Response::empty(201)).unwrap();
    assert_eq!(
        sender.join().unwrap()["results"],
        json!([{"endpoint": url, "status": 201}])
    );
    assert!(!String::from_utf8_lossy(&body).contains("reuni"));
    // The browser's side, written from the RFCs apart from the sender.
    let open = r#"
const c = require("node:crypto"), i = JSON.parse(process.argv[1]), b = (s) => Buffer.from(s, "base64url");
const m = Buffer.from(i.body, "hex"), salt = m.subarray(0, 16), from = m.subarray(21, 86), sealed = m.subarray(86);
const e = c.createECDH("prime256v1"); e.setPrivateKey(b(i.private));
const h = (k, s, info, n) => Buffer.from(c.hkdfSync("sha256", k, s, info, n));
const ikm = h(e.computeSecret(from), b(i.auth), Buffer.concat([Buffer.from("WebPush: info\0"), b(i.public), from]), 32);
const o = c.createDecipheriv("aes-128-gcm", h(ikm, salt, "Content-Encoding: aes128gcm\0", 16), h(ikm, salt, "Content-Encoding: nonce\0", 12));
o.setAuthTag(sealed.subarray(-16));
const text = Buffer.concat([o.update(sealed.subarray(0, -16)), o.final()]).toString();
const [, t, k] = i.signed.match(/^vapid t=(\S+), k=(\S+)$/), [a, claims, sig] = t.split("."), p = b(k);
const jwk = { kty: "EC", crv: "P-256", x: p.subarray(1, 33).toString("base64url"), y: p.subarray(33).toString("base64url") };
const key = { key: c.createPublicKey({ key: jwk, format: "jwk" }), dsaEncoding: "ieee-p1363" };
console.log(JSON.stringify({ text, k, ok: c.verify("sha256", Buffer.from(a + "." + claims), key, b(sig)), aud: JSON.parse(b(claims)).aud }));
"#;
    let hex: String = body.iter().map(|b| format!("{b:02x}")).collect();
    let given = json!({"body": hex, "private": browser["private"], "public": browser["public"],
        "auth": auth, "signed": signed});
    let out = std::process::Command::new("node")
        .args(["-e", open, &given.to_string()])
        .output()
        .unwrap();
    let got: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(got["text"], "{\"text\":\"la reunión es a las 3\"}\u{2}");
    assert_eq!((&got["ok"], &got["k"]), (&json!(true), &page["public"]));
    assert_eq!(got["aud"], url.trim_end_matches("/device"));
}
