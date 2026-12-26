#![allow(clippy::unwrap_used)]
//! What is watched for the person (S-93), from the timer's own command with the real `clio`, in a
//! temporary HOME. `systemd-run` is a double that writes what it was asked and runs nothing.
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn clio(r: &Path, args: &[&str]) -> String {
    let o = Command::new(env!("CARGO_BIN_EXE_clio"))
        .args(args)
        .env_clear()
        .env("HOME", r.join("home"))
        .env("XDG_RUNTIME_DIR", r.join("run"))
        .env("CLIO_SKIP_PI_INSTALL", "1")
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("LANG", "C.UTF-8")
        .env("CLIO_SYSTEMD_RUN", r.join("systemd-run"))
        .current_dir(r)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

// S-93: outside the person's hours, with nobody there, nothing is asked and its time stays; in them
// one look starts, in a scope of its own that is stopped from outside, and not again before its
// time; with the timer kept off, none. A look with no vault asks nothing, tells nothing, counts no
// failure and opens no conversation. The hours are none or all, so the clock of the day the test
// runs decides nothing.
#[test]
fn run_due_looks_only_in_the_persons_hours_and_with_no_model() {
    // A release build never reads `CLIO_SYSTEMD_RUN`: it would start the machine's own.
    if !cfg!(debug_assertions) {
        eprintln!("SKIPPED run_due_watch: the systemd-run double only exists in debug builds");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    for d in ["home", "run"] {
        std::fs::create_dir(r.join(d)).unwrap();
    }
    std::fs::set_permissions(r.join("run"), PermissionsExt::from_mode(0o700)).unwrap();
    // Written by a child: a fork elsewhere would hold a descriptor of ours (ETXTBSY).
    let double = format!("#!/bin/sh\necho \"$@\" >> {}\n", r.join("scopes").display());
    let st = Command::new("sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
        ])
        .arg(double)
        .arg(r.join("systemd-run"))
        .status()
        .unwrap();
    assert!(st.success());
    clio(r, &["init"]);
    let config = r.join("home/.config/clio/config.json");
    let data = r.join("home/.local/share/clio");
    let hours = |work: &str| {
        let mut cfg: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
        cfg["hours"] = json!({"work": work, "days": "mon-sun"});
        cfg["brief"] = json!({"at": ""});
        cfg["round"]["every_hours"] = json!(0);
        std::fs::write(&config, cfg.to_string()).unwrap();
    };
    let kept = data.join("watch/notion.json");
    let on = json!({"on": true, "server": "notion", "person": "a1",
        "places": [{"id": "d1", "prop": "p1", "name": "Work · Owner"}]});
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    std::fs::write(&kept, on.to_string()).unwrap();
    let state = || -> Value { serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap() };
    let looks = || -> Vec<String> {
        std::fs::read_to_string(r.join("scopes"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("run-watch"))
            .map(str::to_owned)
            .collect()
    };

    hours("00:00-00:00");
    clio(r, &["services", "run-due"]);
    assert!(looks().is_empty() && state() == on, "{}", state());

    hours("");
    let off = data.join("services/timer-off");
    std::fs::create_dir_all(off.parent().unwrap()).unwrap();
    std::fs::write(&off, "off").unwrap();
    clio(r, &["services", "run-due"]);
    assert!(looks().is_empty(), "the timer is kept off");
    std::fs::remove_file(&off).unwrap();

    let said = clio(r, &["services", "run-due"]);
    assert!(said.contains("watch: notion: started"), "{said}");
    clio(r, &["services", "run-due"]);
    let looks = looks();
    assert_eq!(looks.len(), 1, "{looks:?}");
    // On macOS `outside-guard` stops it.
    let limit = if cfg!(target_os = "macos") {
        "--secs 300 "
    } else {
        "RuntimeMaxSec=300"
    };
    assert!(
        looks[0].contains(limit) && looks[0].ends_with("services run-watch notion"),
        "{looks:?}"
    );

    let before = state();
    assert!(before["next_ms"].as_i64().unwrap() > 0);
    let said = clio(r, &["services", "run-watch", "notion"]);
    assert!(said.contains("notion: nothing to look at now"), "{said}");
    assert_eq!(state(), before);
    assert!(!data.join("web/push/new").exists());
    let runs = std::fs::read_dir(data.join("runs")).map_or(0, Iterator::count);
    assert_eq!(runs, 0, "no conversation of any kind");
}
