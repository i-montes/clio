#![allow(clippy::unwrap_used)]
//! `clio away run` end to end (S-81): the REAL `clio`, Pi with the `clio-guard` extension and the
//! tool host, the fake model of `testing/fake-provider/`, a fake judge on loopback and a real
//! vault, all in a temporary HOME. Needs Node, `npm ci` in `adapters/pi` and `python3` (skipped
//! with a message otherwise; `CLIO_REQUIRE_PI=1` turns the skip into a failure).
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

mod pi_support;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use pi_support::{FakeProvider, need, repo};
use serde_json::{Value, json};

const CLIO: &str = env!("CARGO_BIN_EXE_clio");
const PASS: &str = "correct horse battery staple";

fn decoy() -> String {
    format!("decoy-{}-{}", "key", "8181")
}

/// A program written by a child, never through a descriptor of this process (a fork elsewhere
/// would hold it and running it would fail with ETXTBSY).
fn script(p: &Path, body: &str) {
    let st = Command::new("sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
        ])
        .arg(body)
        .arg(p)
        .status()
        .unwrap();
    assert!(st.success());
}

/// The binary of `clio-vault`, next to this test's executable, built if missing.
fn vault_bin() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let profile = exe.parent().unwrap().parent().unwrap().to_path_buf();
    let mut c = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    c.args(["build", "-q", "-p", "clio-vault", "--bin", "clio-vault"]);
    if profile.file_name().is_some_and(|n| n == "release") {
        c.arg("--release");
    }
    assert!(c.status().unwrap().success(), "cannot build clio-vault");
    profile.join("clio-vault")
}

struct Killed(std::process::Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A real vault, open, on the sockets `clio` looks at, holding the judge's key.
fn vault(home: &Path, run: &Path) -> Killed {
    use clio_vault::proto::Request;
    use clio_vault::{Dest, Kind, Scope, SecretSpec, VaultClient};
    let file = home.join(".local/share/clio/vault.bin");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let (v, cap) = clio_vault::Vault::init(
        Some(&file),
        PASS,
        std::sync::Arc::new(clio_core::SystemClock),
    )
    .unwrap();
    v.put(
        &cap,
        SecretSpec {
            name: "jev".into(),
            value: format!("jev-test-{}-{}", "key", "8181"),
            kind: Kind::ApiKey,
            destinations: vec![Dest::new("jev", "api.typesafe.ai")],
            scope: Scope::Personal,
            rotate_every_ms: None,
            expires_at_ms: None,
        },
    )
    .unwrap();
    drop(v);
    let run = run.join("clio");
    std::fs::create_dir_all(&run).unwrap();
    std::fs::set_permissions(&run, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let child = Command::new(vault_bin())
        .args(["serve", "--vault"])
        .arg(&file)
        .arg("--gateway-sock")
        .arg(run.join("vault-gateway.sock"))
        .arg("--person-sock")
        .arg(run.join("vault-person.sock"))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let person = VaultClient::new(&run.join("vault-person.sock"));
    let t = std::time::Instant::now();
    while person.call(&Request::Status).is_err() {
        assert!(t.elapsed().as_secs() < 20, "vault never came up");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let unlock = Request::Unlock {
        passphrase: PASS.into(),
        eager: vec![],
    };
    assert!(person.call(&unlock).unwrap().ok);
    Killed(child)
}

/// A judge on loopback that reads everything clean and says no to every other question.
fn judge() -> String {
    judge_seen().0
}

/// `judge`, and the bodies of the requests it was sent.
fn judge_seen() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = seen.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut c) = conn else { return };
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; len];
            let _ = r.read_exact(&mut body);
            kept.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&body).into_owned());
            let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let mut answers = serde_json::Map::new();
            for (q, def) in req["questions"].as_object().into_iter().flatten() {
                let a = if def["type"] == "choice" {
                    json!({"type": "choice", "choice": "none", "confidence": 0.95})
                } else {
                    json!({"type": "noul", "noul": if q == "read" { 0.9 } else { 0.1 }})
                };
                answers.insert(q.clone(), a);
            }
            let reply = json!({"model": "jev-fake-1", "answers": answers}).to_string();
            let _ = write!(
                c,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    (base, seen)
}

fn printed(o: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

// S-81: a run with nobody there goes on in the same conversation: Pi's file of that conversation
// has one more turn (Clio's own, with the fixed resume request), and no session is new. Its tool
// host keeps what the person's `away.keeps` names (here `delete` too), bypass on or not.
#[test]
fn away_goes_on_in_the_same_conversation() {
    if need("away_same_conversation", true).is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    for d in ["home", "run", "proj"] {
        std::fs::create_dir(r.join(d)).unwrap();
    }
    std::fs::set_permissions(
        r.join("run"),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let home = r.join("home");
    let model = json!([
        {"text": "primera respuesta"},
        {"tool_calls": [{"name": "write", "arguments": {"reason": "limpiar", "path": "old.sql", "content": "nada\n"}}]},
        {"text": "sigo sin bypass"},
        {"tool_calls": [{"name": "write", "arguments": {"reason": "seguir", "path": "backup.sql", "content": "nada\n"}}]},
        {"text": "Seguí donde quedé.\nEl respaldo espera tu sí."},
        {"tool_calls": [{"name": "todo_write", "arguments": {"reason": "lista",
            "items": [{"text": "a", "status": "in_progress"}]}}]},
        {"text": "paso uno"},
        {"hang": true}
    ]);
    let provider = FakeProvider::start_with(r, &model.to_string(), Some(&decoy()), &["--log-body"]);
    let notify = r.join("notify-send");
    script(
        &notify,
        &format!(
            "#!/bin/sh\necho \"$@\" >> {}\n",
            r.join("notified").display()
        ),
    );
    let command = |args: &[&str]| {
        let mut c = Command::new(CLIO);
        c.args(args)
            .env_clear()
            .env("HOME", &home)
            .env("XDG_RUNTIME_DIR", r.join("run"))
            .env("CLIO_SKIP_PI_INSTALL", "1")
            .env("OPENCODE_API_KEY", decoy())
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("LANG", "C.UTF-8")
            .env("CLIO_JAIL", "off")
            .env("CLIO_NOTIFY_SEND", &notify)
            .current_dir(r.join("proj"))
            .stdin(Stdio::null());
        c
    };
    let clio = |args: &[&str]| {
        let o = command(args).output().unwrap();
        assert!(o.status.success(), "clio {args:?}: {}", printed(&o));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    clio(&["init"]);
    let cfg_path = home.join(".config/clio/config.json");
    let mut cfg: Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    cfg["model"]["provider"] = json!("opencode-go");
    cfg["model"]["model"] = json!("fm");
    cfg["model"]["base_url"] = json!(provider.base_url);
    cfg["mode"] = json!("host");
    cfg["jev"] =
        json!({"enabled": true, "memory": false, "tool_hints": false, "base_url": judge()});
    // Not `delete` yet: the first away run sets a write over a file aside as any session would,
    // with no stamp.
    cfg["away"] = json!({"keeps": ["send", "spend"]});
    std::fs::write(&cfg_path, cfg.to_string()).unwrap();
    let pi = home.join(".local/share/clio/pi");
    std::fs::create_dir_all(&pi).unwrap();
    let version = clio_brain::pi::install::pinned_version().unwrap();
    std::os::unix::fs::symlink(repo().join("adapters/pi"), pi.join(version)).unwrap();
    let _vault = vault(&home, &r.join("run"));
    let data = home.join(".local/share/clio");
    std::fs::write(
        data.join("answers.json"),
        json!({"away": {"answer": "yes", "version": "0"}}).to_string(),
    )
    .unwrap();
    std::fs::write(home.join("backup.sql"), "datos\n").unwrap();
    std::fs::write(home.join("old.sql"), "viejo\n").unwrap();

    // A `clio run` is told nothing of bypass, on or not: nothing there acts at its turn's end.
    let host = data.join("host");
    clio_toolhost::grant::bypass_on(&host).unwrap();
    clio(&["run", "--harness", "pi", "--host", "empieza la tarea"]);
    clio_toolhost::grant::Kind::Bypass
        .close(&host, "test")
        .unwrap();
    let sessions = |clio: &dyn Fn(&[&str]) -> String| -> Vec<Value> {
        let v: Value = serde_json::from_str(&clio(&["pi", "sessions", "--json"])).unwrap();
        v["sessions"].as_array().unwrap().clone()
    };
    let before = sessions(&clio);
    assert_eq!(before.len(), 1, "{before:#?}");
    let id = before[0]["id"].as_str().unwrap().to_owned();
    let lines = |s: &Value| {
        std::fs::read_to_string(s["path"].as_str().unwrap())
            .unwrap()
            .lines()
            .count()
    };
    let (msgs, file) = (before[0]["messages"].as_u64().unwrap(), lines(&before[0]));

    // A resume goes on only for a turn a restart cut: the mark another boot left.
    let cut = || {
        std::fs::write(
            data.join("runs").join(&id).join("turn.json"),
            json!({"started_ms": 1, "boot": "another-boot", "pid": 1, "pid_start": 0,
                "by": "clio", "resumes": 0})
            .to_string(),
        )
        .unwrap();
    };

    // Bypass off: its own turn, told nothing of bypass; the write over old.sql waits, unstamped.
    cut();
    let out = clio(&["away", "run", &id, "resume"]);
    assert!(out.contains("away: done, 1 decisions"), "{out}");

    // Bypass on, `away.keeps` now names `delete`: it holds the write over the backup and the one
    // set aside before; bypass answers neither with nobody there.
    cfg["away"] = json!({"keeps": ["send", "spend", "delete"]});
    std::fs::write(&cfg_path, cfg.to_string()).unwrap();
    clio_toolhost::grant::bypass_on(&host).unwrap();
    cut();
    let out = clio(&["away", "run", &id, "resume"]);
    assert!(
        out.contains("away: done, 2 decisions wait for you"),
        "{out}"
    );

    let after = sessions(&clio);
    assert_eq!(after.len(), 1, "no new session: {after:#?}");
    assert_eq!(after[0]["id"], json!(id));
    assert!(after[0]["messages"].as_u64().unwrap() > msgs, "{after:#?}");
    assert!(lines(&after[0]) > file);
    // Its request was Clio's fixed resume, in that conversation's history; bypass on, the model is
    // told so, as in the chat (off, it is not).
    let asked: Vec<String> = provider
        .requests()
        .into_iter()
        .map(|r| r["body"].to_string())
        .filter(|b| b.contains(clio_brain::pi::preprompt::RESUME_ASK))
        .collect();
    assert!(asked[0].contains("primera respuesta"), "{asked:?}");
    // Up to its first quote: the same however the body escapes it.
    let bypass = clio_brain::pi::envelope::BYPASS_ON
        .split('"')
        .next()
        .unwrap();
    let first = provider.requests()[0]["body"].to_string();
    assert!(
        first.contains("empieza la tarea") && !first.contains(bypass),
        "{first}"
    );
    assert!(!asked[0].contains(bypass), "{}", asked[0]);
    let on = asked.last().unwrap();
    assert!(
        on.contains("sigo sin bypass") && on.contains(bypass),
        "{on}"
    );

    assert_eq!(
        std::fs::read_to_string(home.join("backup.sql")).unwrap(),
        "datos\n"
    );
    assert_eq!(
        std::fs::read_to_string(home.join("old.sql")).unwrap(),
        "viejo\n"
    );
    let kept: Vec<_> = clio_toolhost::pending::list(&data.join("host"))
        .into_iter()
        .filter(|p| p.run == id)
        .collect();
    assert_eq!(kept.len(), 2, "{kept:#?}");
    assert!(
        kept.iter()
            .all(|p| matches!(p.state, clio_toolhost::pending::State::Waiting)),
        "{kept:#?}"
    );
    let (backup, old): (Vec<_>, Vec<_>) = kept.iter().partition(|p| {
        p.args["path"]
            .as_str()
            .is_some_and(|f| f.ends_with("backup.sql"))
    });
    assert_eq!(
        backup[0].reason.as_deref(),
        Some(clio_toolhost::grant::AWAY_KEPT),
        "{kept:#?}"
    );
    assert_eq!(
        (old[0].class, old[0].reason.as_deref()),
        (clio_toolhost::ask::Class::Delete, None),
        "{kept:#?}"
    );
    // What it left: a line in `clio away`, a notice, the desktop's fixed words; nothing running.
    let listed = clio(&["away"]);
    assert!(
        listed.contains(&format!("resume · run {id} · done, 2 decisions")),
        "{listed}"
    );
    assert!(listed.contains("Seguí donde quedé."), "{listed}");
    let notified = std::fs::read_to_string(r.join("notified")).unwrap();
    assert!(
        notified
            .lines()
            .all(|l| l == "-a Clio -- Clio Clio: decisions wait for you"),
        "{notified}"
    );
    assert!(!data.join("away/running.json").exists());
    assert!(!data.join("runs").join(&id).join("turn.json").exists());

    // A restart that cuts a later turn of a resumed run (here, its signal in the onward turn the
    // open checklist starts) finds the resume counted: that turn's mark carries the count, though
    // the first turn's mark went as it ended.
    let mark = data.join("runs").join(&id).join("turn.json");
    std::fs::write(
        &mark,
        json!({"started_ms": 1, "boot": "another-boot", "pid": 1, "pid_start": 0,
            "by": "clio", "resumes": 1})
        .to_string(),
    )
    .unwrap();
    let mut run = command(&["away", "run", &id, "resume"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let onward = format!("Clio's request: {}", clio_brain::pi::preprompt::ONWARD_ASK);
    let mut tries = 0;
    while !provider
        .requests()
        .iter()
        .any(|q| q["last_user"].as_str().is_some_and(|u| u.contains(&onward)))
    {
        tries += 1;
        assert!(tries < 600, "the onward turn never started");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let term = Command::new("kill")
        .args(["-TERM", &run.id().to_string()])
        .status()
        .unwrap();
    assert!(term.success());
    let mut tries = 0;
    while run.try_wait().unwrap().is_none() {
        tries += 1;
        if tries > 300 {
            let _ = run.kill();
            panic!("the away run did not end after its signal");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let m: Value = serde_json::from_str(&std::fs::read_to_string(&mark).unwrap()).unwrap();
    assert_eq!(
        (m["by"].as_str(), m["resumes"].as_u64()),
        (Some("clio"), Some(1)),
        "{m}"
    );
}

/// A `clio` in the temporary HOME of `r`, with a notify double.
fn clio_in(r: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(CLIO);
    c.args(args)
        .env_clear()
        .env("HOME", r.join("home"))
        .env("XDG_RUNTIME_DIR", r.join("run"))
        .env("CLIO_SKIP_PI_INSTALL", "1")
        .env("OPENCODE_API_KEY", decoy())
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("LANG", "C.UTF-8")
        .env("CLIO_JAIL", "off")
        .env("CLIO_NOTIFY_SEND", r.join("notify-send"))
        .current_dir(r.join("proj"))
        .stdin(Stdio::null());
    c
}

// S-82: a due wake runs once, in its own conversation, with nobody there. Two runs for it at once
// and a third after: one takes the claim and gives the conversation ONE new turn (Clio's fixed
// request, the wake as data after it); the others find the claim and do nothing; the wake is
// fired. A wake's turn that a signal cuts leaves its mark in the wake's chain, so a restart
// resumes it there (the note of a wake that was run twice would be a second order).
#[test]
fn a_wake_runs_once_in_its_own_conversation() {
    if need("a_wake_runs_once", true).is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    for d in ["home", "run", "proj"] {
        std::fs::create_dir(r.join(d)).unwrap();
    }
    std::fs::set_permissions(
        r.join("run"),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let home = r.join("home");
    let model = json!([
        {"text": "primera respuesta"},
        {"text": "Revisé el build.\nTodo bien."},
        {"hang": true}
    ]);
    let provider = FakeProvider::start_with(r, &model.to_string(), Some(&decoy()), &["--log-body"]);
    script(&r.join("notify-send"), "#!/bin/sh\nexit 0\n");
    let clio = |args: &[&str]| {
        let o = clio_in(r, args).output().unwrap();
        assert!(o.status.success(), "clio {args:?}: {}", printed(&o));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    clio(&["init"]);
    let cfg_path = home.join(".config/clio/config.json");
    let mut cfg: Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    cfg["model"]["provider"] = json!("opencode-go");
    cfg["model"]["model"] = json!("fm");
    cfg["model"]["base_url"] = json!(provider.base_url);
    cfg["mode"] = json!("host");
    let (jev, judged) = judge_seen();
    cfg["jev"] = json!({"enabled": true, "memory": false, "tool_hints": false, "base_url": jev});
    std::fs::write(&cfg_path, cfg.to_string()).unwrap();
    let pi = home.join(".local/share/clio/pi");
    std::fs::create_dir_all(&pi).unwrap();
    let version = clio_brain::pi::install::pinned_version().unwrap();
    std::os::unix::fs::symlink(repo().join("adapters/pi"), pi.join(version)).unwrap();
    let _vault = vault(&home, &r.join("run"));
    let data = home.join(".local/share/clio");

    clio(&["run", "--harness", "pi", "--host", "empieza la tarea"]);
    let sessions = || -> Vec<Value> {
        let v: Value = serde_json::from_str(&clio(&["pi", "sessions", "--json"])).unwrap();
        v["sessions"].as_array().unwrap().clone()
    };
    let before = sessions();
    assert_eq!(before.len(), 1, "{before:#?}");
    let id = before[0]["id"].as_str().unwrap().to_owned();
    let msgs = before[0]["messages"].as_u64().unwrap();

    // Two wakes of that conversation, due long ago (the second one is the third in a chain).
    let store = data.join("wakes");
    let long_ago = 1_700_000_000_000_i64;
    for (name, note, chain) in [
        ("check-build", "mira el build de la rama nueva", 0),
        ("second-look", "segunda mirada al build", 2),
    ] {
        let w = clio_toolhost::wakes::Wake {
            id: String::new(),
            name: name.into(),
            run: id.clone(),
            session: "s".into(),
            at_ms: long_ago,
            until_ms: None,
            note: note.into(),
            created_ms: 0,
            chain,
            from: None,
            state: clio_toolhost::wakes::WakeState::Waiting,
        };
        clio_toolhost::wakes::set(&store, w, long_ago - 3_600_000).unwrap();
    }

    let asks = || -> Vec<Value> {
        provider
            .requests()
            .into_iter()
            .filter(|q| {
                q["last_user"]
                    .as_str()
                    .is_some_and(|u| u.contains(clio_brain::pi::preprompt::WAKE_ASK))
            })
            .collect()
    };
    let spawn = || {
        clio_in(r, &["away", "run", &id, "wake", "w1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let (a, b) = (spawn(), spawn());
    let outs: Vec<String> = [a, b]
        .into_iter()
        .map(|c| printed(&c.wait_with_output().unwrap()))
        .collect();
    let ran = outs.iter().filter(|o| o.contains("away: done")).count();
    let idle = outs.iter().filter(|o| o.contains("away: busy")).count();
    assert_eq!((ran, idle), (1, 1), "{outs:?}");
    // A third, after: the wake is fired, nobody runs it again.
    let third = clio(&["away", "run", &id, "wake", "w1"]);
    assert!(third.contains("away: busy"), "{third}");
    assert_eq!(asks().len(), 1, "one turn, one request");
    let after = sessions();
    assert_eq!(after.len(), 1, "no new session: {after:#?}");
    assert_eq!(
        after[0]["messages"].as_u64().unwrap(),
        msgs + 2,
        "{after:#?}"
    );
    let w1 = clio_toolhost::wakes::get(&store, "w1").unwrap();
    assert!(
        matches!(w1.state, clio_toolhost::wakes::WakeState::Fired { .. }),
        "{w1:?}"
    );
    // The request is Clio's fixed words, and the wake, as data, comes with it.
    let last = asks()[0]["last_user"].as_str().unwrap().to_owned();
    let ask = format!("Clio's request: {}", clio_brain::pi::preprompt::WAKE_ASK);
    assert!(last.contains(&ask), "{last}");
    assert_eq!(
        last.matches("mira el build de la rama nueva").count(),
        1,
        "{last}"
    );
    assert!(
        last.contains("wake «check-build»") && last.contains("late by"),
        "{last}"
    );
    assert!(!clio_brain::pi::preprompt::WAKE_ASK.contains("mira el build"));
    // The note was read by the judge once, strictly, and not again on its way to the turn.
    let reads = judged
        .lock()
        .unwrap()
        .iter()
        .filter(|b| b.contains("mira el build de la rama nueva"))
        .count();
    assert_eq!(reads, 1, "{:#?}", judged.lock().unwrap());
    let listed = clio(&["away"]);
    assert!(
        listed.contains(&format!("wake w1 · run {id} · done")),
        "{listed}"
    );

    // The second wake's turn is cut by a signal: its mark says where in the chain it was.
    let mut run = clio_in(r, &["away", "run", &id, "wake", "w2"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut tries = 0;
    while asks().len() < 2 {
        tries += 1;
        assert!(tries < 600, "the second wake's turn never started");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let mark = data.join("runs").join(&id).join("turn.json");
    let m: Value = serde_json::from_str(&std::fs::read_to_string(&mark).unwrap()).unwrap();
    assert_eq!(m["chain"], json!(2), "{m}");
    let term = Command::new("kill")
        .args(["-TERM", &run.id().to_string()])
        .status()
        .unwrap();
    assert!(term.success());
    let mut tries = 0;
    while run.try_wait().unwrap().is_none() {
        tries += 1;
        if tries > 300 {
            let _ = run.kill();
            panic!("the wake's run did not end after its signal");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let m: Value = serde_json::from_str(&std::fs::read_to_string(&mark).unwrap()).unwrap();
    assert_eq!(m["chain"], json!(2), "the cut turn keeps its chain: {m}");
    let w2 = clio_toolhost::wakes::get(&store, "w2").unwrap();
    assert!(
        matches!(w2.state, clio_toolhost::wakes::WakeState::Fired { .. }),
        "it ran, though it was cut: {w2:?}"
    );
}

// S-84: `clio away run <run> news` acts on what the round found. Without bypass it takes nothing
// and runs nothing. Under bypass it gives the conversation ONE turn of Clio's own: her fixed
// request, the round's findings as data after it, read by the judge once; the findings are taken
// (a second run finds nothing to act on) and Clio's own lines of a round stay for the chat.
#[test]
fn the_rounds_news_run_once_in_the_conversation() {
    if need("round_news", true).is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    for d in ["home", "run", "proj"] {
        std::fs::create_dir(r.join(d)).unwrap();
    }
    std::fs::set_permissions(
        r.join("run"),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let home = r.join("home");
    let model = json!([
        {"text": "primera respuesta"},
        {"text": "Propuse el evento del viernes.\nEspera tu sí."},
        {"hang": true}
    ]);
    let provider = FakeProvider::start_with(r, &model.to_string(), Some(&decoy()), &["--log-body"]);
    script(&r.join("notify-send"), "#!/bin/sh\nexit 0\n");
    let clio = |args: &[&str]| {
        let o = clio_in(r, args).output().unwrap();
        assert!(o.status.success(), "clio {args:?}: {}", printed(&o));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    clio(&["init"]);
    let cfg_path = home.join(".config/clio/config.json");
    let mut cfg: Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    cfg["model"]["provider"] = json!("opencode-go");
    cfg["model"]["model"] = json!("fm");
    cfg["model"]["base_url"] = json!(provider.base_url);
    cfg["mode"] = json!("host");
    let (jev, judged) = judge_seen();
    cfg["jev"] = json!({"enabled": true, "memory": false, "tool_hints": false, "base_url": jev});
    std::fs::write(&cfg_path, cfg.to_string()).unwrap();
    let pi = home.join(".local/share/clio/pi");
    std::fs::create_dir_all(&pi).unwrap();
    let version = clio_brain::pi::install::pinned_version().unwrap();
    std::os::unix::fs::symlink(repo().join("adapters/pi"), pi.join(version)).unwrap();
    let _vault = vault(&home, &r.join("run"));
    let data = home.join(".local/share/clio");

    clio(&["run", "--harness", "pi", "--host", "empieza la tarea"]);
    let v: Value = serde_json::from_str(&clio(&["pi", "sessions", "--json"])).unwrap();
    let id = v["sessions"][0]["id"].as_str().unwrap().to_owned();
    // What a round left: a finding, and a line of Clio's own.
    let notices = data.join("round/notices.json");
    std::fs::create_dir_all(data.join("round")).unwrap();
    std::fs::write(
        &notices,
        json!([
            {"at_ms": 1, "name": "meeting-friday", "text": "Reunión el viernes a las 10.", "seen": false},
            {"at_ms": 1, "name": "", "text": "it was cut short: x", "seen": false}
        ])
        .to_string(),
    )
    .unwrap();
    let asks = || -> Vec<Value> {
        provider
            .requests()
            .into_iter()
            .filter(|q| {
                q["last_user"]
                    .as_str()
                    .is_some_and(|u| u.contains(clio_brain::pi::preprompt::NEWS_ASK))
            })
            .collect()
    };
    let said = clio(&["away", "run", &id, "news"]);
    assert!(said.contains("away: not run: bypass is off"), "{said}");
    assert!(asks().is_empty());

    clio_toolhost::grant::bypass_on(&data.join("host")).unwrap();
    let said = clio(&["away", "run", &id, "news"]);
    assert!(said.contains("away: done"), "{said}");
    let again = clio(&["away", "run", &id, "news"]);
    assert!(
        again.contains("away: busy"),
        "nothing left to act on: {again}"
    );
    assert_eq!(asks().len(), 1, "one turn, one request");
    let last = asks()[0]["last_user"].as_str().unwrap().to_owned();
    let ask = format!("Clio's request: {}", clio_brain::pi::preprompt::NEWS_ASK);
    assert!(last.contains(&ask), "{last}");
    assert_eq!(
        last.matches("Reunión el viernes a las 10.").count(),
        1,
        "{last}"
    );
    assert!(
        last.contains("the person may not have seen them yet")
            && !last.contains("it was cut short"),
        "{last}"
    );
    let reads = judged
        .lock()
        .unwrap()
        .iter()
        .filter(|b| b.contains("viernes a las 10."))
        .count();
    assert_eq!(reads, 1, "{:#?}", judged.lock().unwrap());
    let left: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(&notices).unwrap()).unwrap();
    assert_eq!(left[0]["seen"], json!(true), "{left:?}");
    assert_eq!(
        left[1]["seen"],
        json!(false),
        "Clio's own line waits for the chat: {left:?}"
    );
    assert!(
        clio(&["away"]).contains(&format!("news · run {id} · done")),
        "{}",
        clio(&["away"])
    );
}

// S-82: `clio services run-due` (the timer's each minute) looks at the wakes: a due wake of a
// conversation nobody holds is started as `clio away run <run> wake <id>` in a scope of its own,
// and the look does not claim it (the run does). `systemd-run` is a double that writes what it was
// asked and runs nothing (`CLIO_SYSTEMD_RUN`, read only by a debug build): the line is the arm's
// call of `away::due`, which no other test reaches through the binary. Nothing is started on the
// person's machine, and no round is due (nothing reaches the network).
#[test]
fn run_due_looks_at_the_wakes_and_starts_a_due_one_in_a_scope() {
    if need("run_due_wake", true).is_none() {
        return;
    }
    // A release build never reads `CLIO_SYSTEMD_RUN`: it would start the machine's own.
    if !cfg!(debug_assertions) {
        eprintln!("SKIPPED run_due_wake: the systemd-run double only exists in debug builds");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    for d in ["home", "run", "proj"] {
        std::fs::create_dir(r.join(d)).unwrap();
    }
    std::fs::set_permissions(
        r.join("run"),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let home = r.join("home");
    let model = json!([{"text": "primera respuesta"}, {"hang": true}]);
    let _provider =
        FakeProvider::start_with(r, &model.to_string(), Some(&decoy()), &["--log-body"]);
    script(&r.join("notify-send"), "#!/bin/sh\nexit 0\n");
    let scopes = r.join("scopes");
    script(
        &r.join("systemd-run"),
        &format!("#!/bin/sh\necho \"$@\" >> {}\n", scopes.display()),
    );
    let clio = |args: &[&str]| {
        let o = clio_in(r, args).output().unwrap();
        assert!(o.status.success(), "clio {args:?}: {}", printed(&o));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    clio(&["init"]);
    let cfg_path = home.join(".config/clio/config.json");
    let mut cfg: Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    cfg["model"]["provider"] = json!("opencode-go");
    cfg["model"]["model"] = json!("fm");
    cfg["model"]["base_url"] = json!(_provider.base_url);
    cfg["round"]["every_hours"] = json!(0);
    cfg["mode"] = json!("host");
    cfg["jev"] =
        json!({"enabled": true, "memory": false, "tool_hints": false, "base_url": judge()});
    std::fs::write(&cfg_path, cfg.to_string()).unwrap();
    let pi = home.join(".local/share/clio/pi");
    std::fs::create_dir_all(&pi).unwrap();
    let version = clio_brain::pi::install::pinned_version().unwrap();
    std::os::unix::fs::symlink(repo().join("adapters/pi"), pi.join(version)).unwrap();
    let _vault = vault(&home, &r.join("run"));
    clio(&["run", "--harness", "pi", "--host", "empieza la tarea"]);
    let v: Value = serde_json::from_str(&clio(&["pi", "sessions", "--json"])).unwrap();
    let id = v["sessions"][0]["id"].as_str().unwrap().to_owned();
    let store = home.join(".local/share/clio/wakes");
    let long_ago = 1_700_000_000_000_i64;
    for name in ["check-build", "second-look"] {
        let w = clio_toolhost::wakes::Wake {
            id: String::new(),
            name: name.into(),
            run: id.clone(),
            session: "s".into(),
            at_ms: long_ago,
            until_ms: None,
            note: "mira el build".into(),
            created_ms: 0,
            chain: 0,
            from: None,
            state: clio_toolhost::wakes::WakeState::Waiting,
        };
        clio_toolhost::wakes::set(&store, w, long_ago - 3_600_000).unwrap();
    }

    // The person turned the timer off (`clio services disable`): what still calls `run-due` (a
    // LaunchDaemon on a Mac, root's, which Clio cannot remove) runs nothing.
    let off = home.join(".local/share/clio/services/timer-off");
    std::fs::create_dir_all(off.parent().unwrap()).unwrap();
    std::fs::write(&off, "off").unwrap();
    let o = clio_in(r, &["services", "run-due"])
        .env("CLIO_SYSTEMD_RUN", r.join("systemd-run"))
        .output()
        .unwrap();
    assert!(
        o.status.success() && printed(&o).trim().is_empty(),
        "{}",
        printed(&o)
    );
    assert!(!scopes.exists(), "nothing started");
    std::fs::remove_file(&off).unwrap();
    let o = clio_in(r, &["services", "run-due"])
        .env("CLIO_SYSTEMD_RUN", r.join("systemd-run"))
        .output()
        .unwrap();
    let said = printed(&o);
    // One run in all, for the first wake (the lowest id): the line is the look's.
    let starts: Vec<&str> = said
        .lines()
        .filter(|l| l.starts_with("away: the wake ") || l.starts_with("away: started the wake "))
        .collect();
    assert_eq!(starts.len(), 1, "{said}");
    assert_eq!(starts[0], "away: started the wake «check-build»", "{said}");
    // On macOS the guard is started and not waited for: its line comes a moment later.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !scopes.exists() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    let asked = std::fs::read_to_string(&scopes).unwrap();
    assert_eq!(asked.lines().count(), 1, "{asked}");
    let outside = if cfg!(target_os = "macos") {
        "outside-guard --secs "
    } else {
        "--user --scope "
    };
    assert!(
        asked.starts_with(outside)
            && asked
                .trim_end()
                .ends_with(&format!("away run {id} wake w1")),
        "{asked}"
    );
    // The look claims nothing: the run it would have started does.
    for w in clio_toolhost::wakes::list(&store) {
        assert_eq!(w.state, clio_toolhost::wakes::WakeState::Waiting, "{w:?}");
    }
    assert!(!store.join("w1.fired").exists(), "the look took no claim");
}

// A page's message whose turn dies is neither lost nor run twice (E2). The page's turn is a real
// `clio away web`, killed (`kill -9`): before its words went to the model they wait again, and the
// next turn answers them once; once the model has them the turn ends with an error that says so,
// and they are never sent again. The state it starts from is as the Clio before wrote it.
#[test]
fn a_page_message_survives_the_death_of_its_turn() {
    if need("a_page_message_survives", true).is_none() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    for d in ["home", "run", "proj"] {
        std::fs::create_dir(r.join(d)).unwrap();
    }
    std::fs::set_permissions(
        r.join("run"),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let home = r.join("home");
    let model = json!([{"text": "Hola, aquí estoy."}, {"hang": true}]);
    let provider = FakeProvider::start_with(r, &model.to_string(), Some(&decoy()), &["--log-body"]);
    script(&r.join("notify-send"), "#!/bin/sh\nexit 0\n");
    let clio = |args: &[&str]| {
        let o = clio_in(r, args).output().unwrap();
        assert!(o.status.success(), "clio {args:?}: {}", printed(&o));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    clio(&["init"]);
    let cfg_path = home.join(".config/clio/config.json");
    let mut cfg: Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    cfg["model"]["provider"] = json!("opencode-go");
    cfg["model"]["model"] = json!("fm");
    cfg["model"]["base_url"] = json!(provider.base_url);
    cfg["mode"] = json!("host");
    cfg["jev"] =
        json!({"enabled": true, "memory": false, "tool_hints": false, "base_url": judge()});
    std::fs::write(&cfg_path, cfg.to_string()).unwrap();
    let data = home.join(".local/share/clio");
    std::fs::create_dir_all(data.join("pi")).unwrap();
    let version = clio_brain::pi::install::pinned_version().unwrap();
    std::os::unix::fs::symlink(repo().join("adapters/pi"), data.join("pi").join(version)).unwrap();
    let _vault = vault(&home, &r.join("run"));

    let dir = data.join("web/chat");
    std::fs::create_dir_all(&dir).unwrap();
    let state = || -> Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join("principal.json")).unwrap()).unwrap()
    };
    let events = || -> Vec<Value> {
        std::fs::read_to_string(dir.join("principal.events.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    // The page's `send`, on the state as it is.
    let queue = |mut s: Value, id: &str, text: &str| {
        s["queue"] = json!([{"client_id": id, "text": text, "at_ms": 1}]);
        std::fs::write(dir.join("principal.json"), s.to_string()).unwrap();
    };
    let asked = |text: &str| {
        let has = |q: &Value| q["last_user"].as_str().is_some_and(|u| u.contains(text));
        provider.requests().iter().filter(|q| has(q)).count()
    };
    // The page's turn, sent the signal `sig` as soon as `now` says, to its end.
    let killed = |sig: &str, now: &dyn Fn() -> bool| {
        let mut turn = Killed(
            clio_in(r, &["away", "web", "principal"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let t = std::time::Instant::now();
        while !now() {
            assert!(t.elapsed().as_secs() < 60, "the turn never got there");
            assert!(turn.0.try_wait().unwrap().is_none(), "the turn ended");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let pid = turn.0.id().to_string();
        assert!(
            Command::new("kill")
                .args([sig, &pid])
                .status()
                .unwrap()
                .success()
        );
        turn.0.wait().unwrap();
    };

    // As v0.21.0 leaves it: a turn before, and a message that waits.
    let old = json!({"next_turn": 4, "seq": 0, "queue": [],
        "seen": [{"client_id": "c0", "turn": 3}], "read_ms": 5, "open": 0, "page": true});
    queue(old, "c1", "dime hola");
    // Its `turn_start`, written once the state is: killed between the two, only that is missing.
    let took = || events().last().is_some_and(|e| e["kind"] == "turn_start");
    // A restart's signal: the turn gives them back itself. A kill: the next look does.
    killed("-TERM", &took);
    assert_eq!(state()["queue"][0]["client_id"], "c1", "{}", state());
    killed("-KILL", &took);
    assert_eq!(asked("dime hola"), 0, "killed before the model had it");
    let said = clio(&["away", "web", "principal"]);
    assert!(said.contains("away: done"), "{said}");
    assert_eq!(asked("dime hola"), 1);
    let kinds: Vec<(Value, Value, Value)> = events()
        .iter()
        .filter(|e| e["kind"] != "text_delta")
        .map(|e| (e["kind"].clone(), e["turn"].clone(), e["outcome"].clone()))
        .collect();
    assert_eq!(
        kinds,
        [
            (json!("turn_start"), json!(4), Value::Null),
            (json!("turn_end"), json!(4), json!("waiting")),
            (json!("turn_start"), json!(5), Value::Null),
            (json!("turn_end"), json!(5), json!("waiting")),
            (json!("turn_start"), json!(6), Value::Null),
            (json!("turn_end"), json!(6), json!("done")),
        ]
    );

    // Stopped by the person while it opens: not sent, and it does not wait.
    queue(state(), "c3", "para ya");
    let mut turn = Killed(clio_in(r, &["away", "web", "principal"]).spawn().unwrap());
    let running = data.join("away/running.json");
    let t = std::time::Instant::now();
    let run = loop {
        assert!(t.elapsed().as_secs() < 60, "the turn never began to open");
        if let Ok(b) = std::fs::read(&running)
            && let Ok(v) = serde_json::from_slice::<Value>(&b)
        {
            break v["run"].as_str().unwrap().to_owned();
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    std::fs::write(data.join("runs").join(run).join("away.cut"), "").unwrap();
    turn.0.wait().unwrap();
    assert_eq!(asked("para ya"), 0);
    let all = events();
    let [.., error, end] = all.as_slice() else {
        panic!("{all:?}")
    };
    assert_eq!(error["client_ids"], json!(["c3"]), "{all:?}");
    assert_eq!(
        (&end["turn"], &end["outcome"]),
        (&json!(7), &json!("not_run"))
    );
    assert_eq!(state()["queue"], json!([]));

    queue(state(), "c2", "manda el correo");
    killed("-KILL", &|| asked("manda el correo") > 0);
    let said = clio(&["away", "web", "principal"]);
    assert!(said.contains("away: busy"), "nothing waits: {said}");
    assert_eq!(asked("manda el correo"), 1, "never sent again");
    let all = events();
    let [.., error, end] = all.as_slice() else {
        panic!("{all:?}")
    };
    assert_eq!(
        (&error["kind"], &error["turn"]),
        (&json!("error"), &json!(8))
    );
    assert!(
        error["text"].as_str().unwrap().contains("manda el correo"),
        "{error}"
    );
    assert_eq!(
        (&end["kind"], &end["turn"], &end["outcome"]),
        (&json!("turn_end"), &json!(8), &json!("stopped"))
    );
    assert_eq!(state()["queue"], json!([]));
}
