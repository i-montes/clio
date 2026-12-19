//! `/web` in the chat (`from_chat`), with a stand-in for `clio web`: it is started as a process of
//! its own with `web --chat`, its address comes back for the person's screen only, its later
//! lines come as notes, and a port already taken starts nothing.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

use super::super::super::home::{Config, Dirs};
use super::super::super::services::tests::dirs_in;
use super::super::from_chat;

fn with_port(d: &Dirs, port: u16) {
    let mut cfg = Config::default_with(Vec::new());
    cfg.web.port = port;
    fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
}

/// A `clio` that writes its arguments to `args` and runs `body`.
fn stand_in(dir: &Path, body: &str) -> PathBuf {
    let exe = dir.join("clio");
    let args = dir.join("args");
    fs::write(
        &exe,
        format!("#!/bin/sh\necho \"$@\" > '{}'\n{body}\n", args.display()),
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

/// No Tailscale here.
fn no_tailscale(_: &[&str]) -> Option<String> {
    None
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

// S-72: the chat starts `clio web --chat` (the person's own command for the model's bash, as
// `clio web` is) apart, takes its address for the person's screen, and hands on what it says
// later (it stopped, the code was used twice); over SSH it opens no browser here and says how to
// reach the page.
#[test]
fn web_from_the_chat_starts_clio_web_apart_and_brings_its_address_back() {
    assert!(clio_toolhost::ask::persons_own("clio web --chat"));
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let port = free_port();
    with_port(&d, port);
    let url = format!("http://127.0.0.1:{port}/login#c0ffee");
    for remote in [false, true] {
        let exe = stand_in(
            t.path(),
            &format!("echo \"{url}\"\nsleep 0.2\necho 'clio web stopped from the page'"),
        );
        let (tx, rx) = channel();
        let note = Box::new(move |n: String| tx.send(n).unwrap());
        let said = from_chat(&d, &exe, remote, note, no_tailscale).unwrap();
        assert!(said.contains(&format!("  {url}")), "{said}");
        assert!(said.contains("once and for 2 minutes"), "{said}");
        let tunnel = format!("ssh -L {port}:127.0.0.1:{port}");
        assert_eq!(said.contains(&tunnel), remote, "{said}");
        // The line it wrote after the address, as a note; the address is not among them.
        let later = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(later, "clio web stopped from the page");
        let args = fs::read_to_string(t.path().join("args")).unwrap();
        let want = if remote {
            "web --chat --no-browser"
        } else {
            "web --chat"
        };
        assert_eq!(args.trim(), want);
    }
}

// A page already on the port (another `clio web`) is pointed to, with no code and nothing started;
// a `clio web` that refuses to start says why.
#[test]
fn web_from_the_chat_points_to_a_running_page_and_says_why_one_did_not_start() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    with_port(&d, port);
    let exe = stand_in(t.path(), "echo started");
    let said = from_chat(&d, &exe, false, Box::new(|_| {}), no_tailscale).unwrap();
    assert!(
        said.contains(&format!("already runs at http://127.0.0.1:{port}")),
        "{said}"
    );
    assert!(!said.contains("login#"), "{said}");
    assert!(!t.path().join("args").exists(), "nothing was started");
    let said = from_chat(&d, &exe, true, Box::new(|_| {}), no_tailscale).unwrap();
    assert!(
        said.contains(&format!("ssh -L {port}:127.0.0.1:{port}")),
        "{said}"
    );
    drop(taken);

    let exe = stand_in(
        t.path(),
        "echo 'clio web opens only at a terminal, as your own command' >&2\nexit 1",
    );
    let err = from_chat(&d, &exe, false, Box::new(|_| {}), no_tailscale).unwrap_err();
    assert!(err.contains("opens only at a terminal"), "{err}");
}
