//! `/web` and `clio web` (`open`): a new code in Clio's data folder, the page's service set up
//! with a stand-in service manager, and the address shown only for a page that proves it is
//! Clio's own; what turned the page off (its button, the code's alarm) keeps it off until then.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::super::super::home::{Config, Dirs};
use super::super::super::services::tests::dirs_in;
use super::super::{doctor_line, kept_off, open, service};
use super::{login_with, start};

pub(super) fn with_web(d: &Dirs, port: u16, tailnet: bool) {
    let mut cfg = Config::default_with(Vec::new());
    cfg.web.port = port;
    cfg.web.tailnet = tailnet;
    fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
}

/// A service manager that answers yes to everything and writes what it was asked to `log`: it
/// starts nothing (the tests start the page themselves).
pub(super) fn fake_systemctl(d: &Dirs) -> (PathBuf, PathBuf) {
    let dir = d.home.join("fake-system");
    fs::create_dir_all(&dir).unwrap();
    let (fake, log) = (dir.join("systemctl"), dir.join("log"));
    fs::write(
        &fake,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", log.display()),
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
    (fake, log)
}

/// The page's service was (re)started: `systemctl --user restart`, or launchd's `bootstrap`.
fn restarted(log: &Path) -> bool {
    let asked = fs::read_to_string(log).unwrap_or_default();
    asked.contains("restart") || asked.contains("bootstrap")
}

const EXE: &str = "/usr/local/bin/clio";

fn web(d: &Dirs, sc: &Path) -> Result<String, String> {
    open(
        d,
        Path::new(EXE),
        Some(sc),
        None,
        false,
        Duration::from_secs(1),
    )
}

/// A program on 127.0.0.1 that answers every request as the page would, with a proof it cannot
/// have.
fn impostor() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { break };
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let body = format!(r#"{{"proof":"{}","tailnet":null}}"#, "0".repeat(64));
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    port
}

// S-72: `/web` makes a new code, sets the page's service up with the person's own service manager
// and shows the address only once the page on the port proves it is Clio's own, run with the
// settings of now: a page started with other settings is started again, and a program that took
// the port is shown no code at all (it would have the way in).
#[test]
fn web_shows_a_code_only_for_clios_own_page() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let (sc, log) = fake_systemctl(&d);
    let r = start(&d);
    with_web(&d, r.port, false);
    let said = web(&d, &sc).unwrap();
    let at = format!("  http://127.0.0.1:{}/login#", r.port);
    let code = said
        .lines()
        .find_map(|l| l.strip_prefix(&at))
        .unwrap_or_else(|| panic!("{said}"));
    assert!(said.contains("once and for 2 minutes"), "{said}");
    let tunnel = format!("ssh -L {0}:127.0.0.1:{0}", r.port);
    assert!(said.contains(&tunnel), "{said}");
    assert!(!restarted(&log), "it runs as Clio's own: left as it is");
    assert_eq!(login_with(&r, code).status, 200);
    if cfg!(target_os = "linux") {
        let unit = d.home.join(".config/systemd/user/clio-web.service");
        let text = fs::read_to_string(unit).unwrap();
        assert!(text.contains(&format!("ExecStart={EXE} web --serve")));
        assert!(
            fs::read_to_string(&log)
                .unwrap()
                .contains("enable clio-web.service")
        );
    }

    // A setting changed since it started (the tailnet on): started again. The stand-in starts
    // nothing, so nothing proves itself and no code is shown.
    with_web(&d, r.port, true);
    let err = web(&d, &sc).unwrap_err();
    assert!(restarted(&log), "{err}");
    assert!(
        err.contains("did not start") && !err.contains("login#"),
        "{err}"
    );

    // Another program on the port, answering as the page would: no code.
    let port = impostor();
    with_web(&d, port, false);
    let err = web(&d, &sc).unwrap_err();
    assert!(
        err.contains(&format!("127.0.0.1:{port}")) && !err.contains("login#"),
        "{err}"
    );
    // Without a service manager that answers, nothing is set up and no code is made.
    let none = Path::new("/nonexistent/systemctl");
    let before = fs::read(d.data.join("web/code.json")).unwrap();
    let err = open(&d, Path::new(EXE), Some(none), None, false, Duration::ZERO).unwrap_err();
    assert!(err.contains("service manager"), "{err}");
    assert_eq!(fs::read(d.data.join("web/code.json")).unwrap(), before);
}

fn keep_off(d: &Dirs, why: &str) {
    fs::create_dir_all(d.data.join("web")).unwrap();
    fs::write(d.data.join("web/off"), why).unwrap();
}

// What turned the page off keeps it off, at boot too (the service ends well and serves nothing),
// until the person's next `/web`, which says when it was the code's alarm and turns it on again;
// the doctor says which, with no code.
#[test]
fn the_page_stays_off_until_the_next_web_which_says_why() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let (sc, _log) = fake_systemctl(&d);
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    with_web(&d, port, false);
    keep_off(&d, "alarm");
    let (warn, said) = doctor_line(&d);
    assert!(warn && said.contains("used a second time"), "{said}");
    assert_eq!(service(&d).unwrap(), 0);
    assert!(
        TcpListener::bind(("127.0.0.1", port)).is_ok(),
        "it served nothing"
    );

    let r = start(&d);
    with_web(&d, r.port, false);
    let said = web(&d, &sc).unwrap();
    assert!(said.starts_with("The page had stopped"), "{said}");
    assert_eq!(kept_off(&d), None);
    let (warn, said) = doctor_line(&d);
    assert!(!warn && said.contains("not running"), "{said}");
    assert!(!said.contains("login#"));

    keep_off(&d, "asked");
    let (warn, said) = doctor_line(&d);
    assert!(!warn && said.contains("turned off from it"), "{said}");
    let said = web(&d, &sc).unwrap();
    assert!(!said.contains("had stopped"), "{said}");
    assert_eq!(kept_off(&d), None);
}
