//! Lo delicado through the real server: a yes runs exactly what the page showed, the window opens
//! only with its option, bypass only with the judge on, and a key, a passphrase or a secret's
//! value goes in and never comes back.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clio_toolhost::grant;
use clio_toolhost::skills::{SkillFile, compose, digest};
use serde_json::{Value, json};

use super::super::super::home::{Config, Dirs};
use super::super::super::services::tests::dirs_in;
use super::super::super::{pending, skills};
use super::super::auth;
use super::super::tests_parts::Page;
use super::{LOG, call, get, json_post};

const READS: [&str; 5] = [
    "/api/keys",
    "/api/vault",
    "/api/voice",
    "/api/voice/file?name=manifest.json&at=0",
    "/api/voice/write?id=1",
];

const WRITES: [&str; 21] = [
    "/api/pending/approve",
    "/api/pending/p1/approve",
    "/api/pending/p1/reject",
    "/api/pending/p1/secret",
    "/api/bypass",
    "/api/grant/off",
    "/api/learned/forget",
    "/api/keys",
    "/api/vault/open",
    "/api/vault/restart",
    "/api/vault/seal",
    "/api/vault/put",
    "/api/vault/forget",
    "/api/vault/nothing",
    "/api/voice/get",
    "/api/voice/here",
    "/api/voice/write",
    "/api/parts/mcp/srv/login/address",
    "/api/keys/claude/login",
    "/api/keys/claude/login/address",
    "/api/channels/principal/new",
];

fn with_cfg(d: &Dirs, hours: u64, judge: bool) {
    let mut cfg = Config::default_with(Vec::new());
    cfg.approvals.grant_hours = hours;
    cfg.jev.enabled = judge;
    fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
}

/// A skill set aside as `skill_write` sets one aside; its id.
fn skill(d: &Dirs, name: &str, step: &str) -> String {
    let md = compose(name, "Says hello. Use when greeting.", step, "bash a.sh");
    let files = vec![SkillFile {
        path: "a.sh".into(),
        content: "#!/bin/bash\necho hi\n".into(),
    }];
    let a = json!({"name": name, "description": "Says hello. Use when greeting.",
        "skill_md": md, "files": files, "sha256": digest(&md, &files), "verdict": "could_not_check"});
    clio_toolhost::pending::set_aside_skill(&pending::state(d), "r1", "s1", a, "a skill")
        .unwrap()
        .id
}

/// The SKILL.md registered as version 1 of `name`.
fn registered(d: &Dirs, name: &str) -> Option<String> {
    fs::read_to_string(skills::version_dir(&skills::root(d), name, 1).join("SKILL.md")).ok()
}

/// What the page shows of `id`.
fn shown(p: &Page, id: &str) -> Value {
    let list = p.get("/api/pending");
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap()
        .clone()
}

fn waits(d: &Dirs, id: &str) -> bool {
    pending::waiting(d).iter().any(|p| p.id == id)
}

// Every new address needs the session's cookie and its key, as the rest of the API, and one
// refused does nothing. (S-88)
#[test]
fn lo_delicado_needs_the_session() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    with_cfg(&d, 4, true);
    let id = skill(&d, "hi", "1. Say hello.");
    let p = Page::new(&d);
    let digest = shown(&p, &id)["digest"].clone();
    for path in READS {
        assert_eq!(get(&p.r, path, &p.cookie, "").status, 401, "{path}");
        assert_eq!(get(&p.r, path, "", &p.csrf).status, 401, "{path}");
    }
    let h = json_post(p.r.port);
    let body = json!({"items": [{"id": id, "digest": digest}], "window": true, "digest": digest,
        "on": true, "value": "v-123456789", "connector": "opencode", "model": "m",
        "key": "k-123456789", "passphrase": "pass-123456789", "name": "n", "dest": "a:b"})
    .to_string();
    for path in WRITES.iter().map(|w| w.replace("p1", &id)) {
        for (cookie, csrf) in [(p.cookie.as_str(), ""), ("", p.csrf.as_str())] {
            let mut h: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
            h.extend([("Cookie", cookie), (auth::HEADER, csrf)]);
            assert_eq!(
                call(p.r.port, "POST", &path, &h, &body).status,
                401,
                "{path}"
            );
        }
        // The session but another Origin: refused before anything is read.
        let h = [
            ("Origin", "http://evil.example"),
            ("Content-Type", "application/json"),
            ("Cookie", p.cookie.as_str()),
            (auth::HEADER, p.csrf.as_str()),
        ];
        assert_eq!(
            call(p.r.port, "POST", &path, &h, &body).status,
            403,
            "{path}"
        );
    }
    assert!(waits(&d, &id), "nothing was approved");
    assert!(registered(&d, "hi").is_none());
    assert!(pending::bypass_now(&d).is_none() && pending::window_now(&d).is_none());
}

// S-36: the page's yes runs exactly what was set aside and shown, through `approve_as`; an item
// whose detail changed since it was shown runs nothing. Only the window's option opens a window,
// once, for every item of that yes. (S-88)
#[test]
fn a_yes_runs_what_was_shown_and_only_its_option_opens_a_window() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    with_cfg(&d, 4, true);
    let a = skill(&d, "hi", "1. Say hello.");
    let p = Page::new(&d);
    let item = shown(&p, &a);
    assert!(item["rows"].to_string().contains("Say hello"), "{item}");
    // The item changes on disk after the page showed it.
    let file = pending::state(&d).join("pending").join(format!("{a}.json"));
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("Say hello.", "Say goodbye.")).unwrap();
    let stale = p.post(
        &format!("/api/pending/{a}/approve"),
        &json!({"digest": item["digest"], "window": false}),
    );
    assert_eq!(stale.status, 409, "{}", stale.body);
    assert!(waits(&d, &a) && registered(&d, "hi").is_none());
    assert_eq!(
        p.post(
            &format!("/api/pending/{a}/approve"),
            &json!({"digest": item["digest"]})
        )
        .status,
        400,
        "no window option"
    );
    // Shown again, then approved without the window: exactly what was set aside, no window.
    fs::write(&file, text).unwrap();
    let item = shown(&p, &a);
    let r = p.ok(
        &format!("/api/pending/{a}/approve"),
        &json!({"digest": item["digest"], "window": false}),
    );
    assert!(r["done"][0]["said"].as_str().unwrap().contains("hi"), "{r}");
    assert!(r["window"].is_null(), "{r}");
    assert!(registered(&d, "hi").unwrap().contains("1. Say hello."));
    assert!(!waits(&d, &a));
    assert!(grant::current(&pending::state(&d)).is_none());
    // Answered already: nothing again.
    let again = p.post(
        &format!("/api/pending/{a}/approve"),
        &json!({"digest": item["digest"], "window": true}),
    );
    assert_eq!(again.status, 404, "{}", again.body);
    // Two at once with the window's option: both run, and one window opens for both.
    let (b, c) = (
        skill(&d, "two", "1. Say two."),
        skill(&d, "three", "1. Say three."),
    );
    let items: Vec<Value> = [&b, &c]
        .iter()
        .map(|id| json!({"id": id, "digest": shown(&p, id)["digest"]}))
        .collect();
    let r = p.ok(
        "/api/pending/approve",
        &json!({"items": items, "window": true}),
    );
    assert!(r["window"]["ends_ms"].is_i64(), "{r}");
    assert!(registered(&d, "two").is_some() && registered(&d, "three").is_some());
    assert_eq!(grant::current(&pending::state(&d)).unwrap().by, [b, c]);
    // The window closes from the page.
    p.ok("/api/grant/off", &json!({}));
    assert!(grant::current(&pending::state(&d)).is_none());
}

// A no drops only that item; a secret request is answered with its field, only for its own id,
// as shown; a yes never answers one. (S-88)
#[test]
fn a_no_drops_it_and_a_secret_is_answered_only_by_its_own_field() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    with_cfg(&d, 4, true);
    let a = skill(&d, "hi", "1. Say hello.");
    let p = Page::new(&d);
    let (dir, host) = vault_and_host(t.path(), &d);
    let s = request_secret(&host, "linear");
    let item = shown(&p, &s);
    assert_eq!(item["secret"]["name"], "linear");
    let value = "lin_api_SECRETvalue0123456789";
    // Not with a yes, not for another id, not as anything but what was shown.
    let yes = p.post(
        &format!("/api/pending/{s}/approve"),
        &json!({"digest": item["digest"], "window": false}),
    );
    assert_eq!(yes.status, 400, "{}", yes.body);
    let other = p.post(
        &format!("/api/pending/{a}/secret"),
        &json!({"digest": shown(&p, &a)["digest"], "value": value}),
    );
    assert_eq!(other.status, 400, "{}", other.body);
    let stale = p.post(
        &format!("/api/pending/{s}/secret"),
        &json!({"digest": "00", "value": value}),
    );
    assert_eq!(stale.status, 409, "{}", stale.body);
    assert!(waits(&d, &s) && waits(&d, &a));
    let r = p.ok(
        &format!("/api/pending/{s}/secret"),
        &json!({"digest": item["digest"], "value": value}),
    );
    assert!(r["said"].as_str().unwrap().contains("linear"), "{r}");
    assert!(!r.to_string().contains("SECRETvalue"), "{r}");
    assert!(!waits(&d, &s));
    assert!(super::super::super::vault::allows(
        &d,
        "linear",
        "http_fetch",
        "api.linear.app"
    ));
    // A no: the skill is dropped, nothing registered.
    let r = p.ok(&format!("/api/pending/{a}/reject"), &json!({}));
    assert!(r["said"].as_str().unwrap().contains(&a), "{r}");
    assert!(!waits(&d, &a) && registered(&d, "hi").is_none());
    // A secret request declined: dropped, nothing stored.
    let s2 = request_secret(&host, "github");
    p.ok(&format!("/api/pending/{s2}/reject"), &json!({}));
    assert!(!waits(&d, &s2));
    assert!(!super::super::super::vault::allows(
        &d,
        "github",
        "http_fetch",
        "api.linear.app"
    ));
    let log = LOG.lock().unwrap().join("\n");
    assert!(!log.contains("SECRETvalue"));
    drop(dir);
}

// S-72: bypass turns on from the page only with the judge on, as the chat's box; off as `/bypass
// off`. (S-88)
#[test]
fn bypass_is_refused_with_the_judge_off() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    fs::create_dir_all(pending::state(&d)).unwrap();
    with_cfg(&d, 4, false);
    let p = Page::new(&d);
    let r = p.post("/api/bypass", &json!({"on": true}));
    assert_eq!(r.status, 422, "{}", r.body);
    assert!(r.body.contains("judge"), "{}", r.body);
    assert!(grant::Kind::Bypass.current(&pending::state(&d)).is_none());
    assert_eq!(p.post("/api/bypass", &json!({"on": "yes"})).status, 400);
    // The page offers the window's option only where one would open: not with the judge off.
    assert!(p.get("/api/pending")["window_hours"].is_null());
    assert_eq!(p.get("/api/bypass")["judge"], false);
    with_cfg(&d, 4, true);
    assert_eq!(p.get("/api/pending")["window_hours"], 4);
    p.ok("/api/bypass", &json!({"on": true}));
    assert!(pending::bypass_now(&d).is_some());
    assert!(
        p.get("/api/pending")["window_hours"].is_null(),
        "not under bypass"
    );
    let r = p.ok("/api/bypass", &json!({"on": false}));
    assert!(r["said"].as_str().unwrap().contains("bypass is off"), "{r}");
    assert!(pending::bypass_now(&d).is_none());
}

// The page's sign-in with the person's Claude account starts only with an open vault (its token has
// where to go), says how it ends by its kind, and a code nobody waits for goes nowhere. What a new
// Clio lacks is told with her state, in order. (S-88)
#[test]
fn the_claude_sign_in_starts_only_where_its_token_can_be_kept() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    with_cfg(&d, 4, true);
    let p = Page::new(&d);
    let login = "/api/keys/claude/login";
    let setup = || p.get("/api/state")["setup"].clone();
    assert_eq!(setup(), "vault");
    let none = p.post(login, &json!({}));
    assert_eq!(none.status, 422, "no vault yet: {}", none.body);
    assert_eq!(p.get(login)["running"], false);
    let (_dir, _host) = vault_and_host(t.path(), &d);
    assert_eq!(setup(), "model", "a vault with no model's key");
    // No Claude Code here: it starts, and says what is missing.
    p.ok(login, &json!({"model": ""}));
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let end = loop {
        let s = p.get(login);
        if s["running"] == false || std::time::Instant::now() > until {
            break s;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(end["kind"], "missing", "{end}");
    let late = p.post(&format!("{login}/address"), &json!({"address": "co-de#x"}));
    assert_eq!(late.status, 422, "nothing waits for a code any more");
    assert!(!late.body.contains("co-de#x"), "{}", late.body);
}

// A key written in the page goes to the vault and never comes back: not in an answer, not in the
// log, not in an error. The claude connector takes none, it signs in; a key that does not start as
// the connector's is refused. (S-88)
#[test]
fn a_written_key_never_comes_back() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    with_cfg(&d, 4, true);
    let p = Page::new(&d);
    // Made here, not written in the source: no scanner should take it for a real one.
    let key = format!("sk-ant-api03-{}", "Zk".repeat(24));
    let model = clio_brain::connector::by_name("anthropic-api")
        .unwrap()
        .default_model;
    let mut said = Vec::new();
    // No vault yet: refused, without the key.
    said.push(p.post(
        "/api/keys",
        &json!({"connector": "anthropic-api", "model": model, "key": key}),
    ));
    assert_eq!(said[0].status, 422, "{}", said[0].body);
    let claude = p.post(
        "/api/keys",
        &json!({"connector": "claude", "model": "x", "key": key}),
    );
    assert!(
        claude.body.contains("sign in with your Claude account"),
        "{}",
        claude.body
    );
    said.push(claude);
    // With the vault: stored, switched to, and one call tried (no adapter here: it says so).
    let (dir, _host) = vault_and_host(t.path(), &d);
    let c = clio_brain::connector::by_name("anthropic-api").unwrap();
    let bad = p.post(
        "/api/keys",
        &json!({"connector": "anthropic-api", "model": model, "key": format!("x{key}")}),
    );
    assert_eq!(bad.status, 422, "{}", bad.body);
    assert!(
        !super::super::super::vault::has_model_key(&d, c),
        "not stored"
    );
    said.push(bad);
    let r = p.post(
        "/api/keys",
        &json!({"connector": "anthropic-api", "model": model, "key": key}),
    );
    // Refused by the service, it is not kept; with no network to ask it, it is.
    let kept = r.status == 200;
    assert_eq!(super::super::super::vault::has_model_key(&d, c), kept);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    if kept {
        assert_eq!(v["answered"], false, "{v}");
    } else {
        assert_eq!(r.status, 422, "{v}");
        let connect = super::super::super::connect::store_key;
        connect(&d, c, &clio_vault::SecretValue::new(key.clone())).unwrap();
        super::super::super::connect::switch_config(&d, c, model).unwrap();
    }
    said.push(r);
    assert_eq!(
        Config::load(&d).unwrap().model.provider,
        c.provider,
        "switched"
    );
    for path in ["/api/keys", "/api/vault", "/api/state", "/api/config"] {
        said.push(get(&p.r, path, &p.cookie, &p.csrf));
    }
    let keys: Value = serde_json::from_str(&said[4].body).unwrap();
    let k = keys["connectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "anthropic-api")
        .unwrap();
    assert_eq!(k["key"], true);
    for got in &said {
        assert!(
            !got.head.contains("Zk") && !got.body.contains("ZkZk"),
            "{}",
            got.body
        );
    }
    let log = LOG.lock().unwrap().join("\n");
    assert!(log.contains("POST /api/keys 422"), "{log}");
    assert!(!log.contains("ZkZk"), "{log}");
    drop(dir);
}

// The vault from the page: open with its passphrase, put and forget secrets, its list by name
// and destination only; sealing says when this machine cannot. (S-88)
#[test]
fn the_vault_opens_lists_names_only_and_forgets() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    with_cfg(&d, 4, true);
    let p = Page::new(&d);
    let v = p.get("/api/vault");
    assert_eq!(v["state"], "missing");
    assert!(v["secrets"].is_null());
    let (dir, _host) = vault_and_host(t.path(), &d);
    let person = d.runtime.as_ref().unwrap().join("vault-person.sock");
    let lock = clio_vault::VaultClient::new(&person)
        .call(&clio_vault::proto::Request::Lock)
        .unwrap();
    assert!(lock.ok);
    assert_eq!(p.get("/api/vault")["state"], "locked");
    let wrong = p.post(
        "/api/vault/open",
        &json!({"passphrase": "not the one at all"}),
    );
    assert_eq!(wrong.status, 422, "{}", wrong.body);
    p.ok("/api/vault/open", &json!({"passphrase": PASS}));
    assert_eq!(p.get("/api/vault")["state"], "open");
    let value = "ghp_ValueOfTheSecret0123456789";
    p.ok(
        "/api/vault/put",
        &json!({"name": "github", "dest": "http_fetch:api.github.com", "value": value}),
    );
    let bad = p.post(
        "/api/vault/put",
        &json!({"name": "Bad Name", "dest": "http_fetch:x.y", "value": value}),
    );
    assert_eq!(bad.status, 400);
    let v = p.get("/api/vault");
    assert_eq!(
        v["secrets"],
        json!([{"name": "github", "dest": ["http_fetch:api.github.com"], "active": true}])
    );
    assert!(super::super::super::vault::allows(
        &d,
        "github",
        "http_fetch",
        "api.github.com"
    ));
    let r = p.ok("/api/vault/forget", &json!({"name": "github"}));
    assert!(r["said"].as_str().unwrap().contains("forgotten"), "{r}");
    assert!(!super::super::super::vault::allows(
        &d,
        "github",
        "http_fetch",
        "api.github.com"
    ));
    assert_eq!(p.get("/api/vault")["secrets"][0]["active"], false);
    // This test's machine has no sealing tool: it says so, and nothing is sealed.
    let seal = p.post("/api/vault/seal", &json!({"passphrase": PASS}));
    assert_eq!(seal.status, 422, "{}", seal.body);
    assert_eq!(p.get("/api/vault")["sealed"], false);
    let log = LOG.lock().unwrap().join("\n");
    assert!(!log.contains("ValueOfTheSecret") && !log.contains(PASS));
    drop(dir);
}

const PASS: &str = "correct horse battery staple";

/// A vault server for `d`, in this process (open, with `PASS`), counted as running: a stand-in
/// process named `clio-vault` holds its pid file. And a tool host that sets requests aside where
/// the page looks. The returned guard stops the stand-in.
fn vault_and_host(root: &Path, d: &Dirs) -> (Stand, clio_toolhost::ToolHost) {
    use clio_toolhost::pending::SecretCfg;
    use clio_toolhost::{Config as HostCfg, JailMode};
    let rt = d.runtime.clone().unwrap();
    fs::create_dir_all(&rt).unwrap();
    let (v, _) = clio_vault::Vault::init(None, PASS, Arc::new(clio_core::SystemClock)).unwrap();
    let (g, person) = (rt.join("vault-gateway.sock"), rt.join("vault-person.sock"));
    clio_vault::server::start(Arc::new(v), &g, &person).unwrap();
    // The page's `vault::state` counts a vault as running when its pid is a `clio-vault`.
    let sleep = ["/usr/bin/sleep", "/bin/sleep"]
        .into_iter()
        .find(|p| Path::new(p).is_file())
        .unwrap();
    let bin = root.join("clio-vault");
    // Copied by another process: a write handle of this one, inherited by what a test beside it
    // starts, would make the copy "busy" when it is run.
    let copied = std::process::Command::new("cp")
        .args([Path::new(sleep), &bin])
        .status();
    assert!(copied.unwrap().success());
    let child = std::process::Command::new(&bin)
        .arg("120")
        .stdin(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let at = Instant::now();
    while clio_core::sys::process_name(pid).as_deref() != Some("clio-vault") {
        assert!(at.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    fs::write(rt.join("vault.pid"), pid.to_string()).unwrap();
    let work = root.join("work");
    fs::create_dir_all(&work).unwrap();
    let run = d.runs.join("r1");
    let mut cfg = HostCfg::new(&work, &run.join("scratch"), &run.join("toolhost"));
    cfg.jail = JailMode::Off;
    cfg.secrets = Some(SecretCfg {
        state: pending::state(d),
        run: "r1".into(),
        person,
    });
    (Stand(child), clio_toolhost::ToolHost::new(cfg).unwrap())
}

struct Stand(std::process::Child);

impl Drop for Stand {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The model's `request_secret` for `name`, bound to Linear: its pending id.
fn request_secret(h: &clio_toolhost::ToolHost, name: &str) -> String {
    let line = json!({"id": "i", "tool": "request_secret", "args": {"name": name,
        "destination": "http_fetch:api.linear.app", "why": "to read the issues"},
        "session": "s1", "call_id": "c", "tainted": false})
    .to_string();
    let r: Value = serde_json::from_str(&h.handle_line(&line)).unwrap();
    let text = r["content"].as_str().unwrap();
    text.strip_prefix("requested ")
        .and_then(|t| t.split(':').next())
        .unwrap_or_else(|| panic!("{text}"))
        .to_owned()
}
