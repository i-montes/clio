//! The page on the tailnet (`tailscale serve`, never Funnel), with stand-ins for `tailscale`: none
//! of these runs the real one.
#![allow(clippy::unwrap_used)]

use std::net::TcpListener;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::time::Duration;

use super::super::super::services::tests::dirs_in;
use super::super::tailnet::{self, Serve, dns, serve_state};
use super::super::{CODE_TTL, Opts, Stop, auth, from_chat, serve};
use super::{Running, call, doctor_says, stopped};
use clio_brain::memory_link::EmbedModel;

const DNS: &str = "vps.tail1234.ts.net";

/// What every stand-in was asked, in order (the tests share it: each takes it under `ONE`).
static CALLS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static ONE: Mutex<()> = Mutex::new(());

fn status() -> String {
    r#"{"BackendState":"Running","Self":{"DNSName":"vps.tail1234.ts.net."}}"#.into()
}

/// The VPS's own: a Funnel on 443 that belongs to something else.
const FUNNEL_443: &str = r#"{"TCP":{"443":{"HTTPS":true}},"Web":{"vps.tail1234.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:7340"}}}},"AllowFunnel":{"vps.tail1234.ts.net:443":true}}"#;

fn record(args: &[&str]) -> String {
    let line = args.join(" ");
    CALLS.lock().unwrap().push(line.clone());
    line
}

/// Tailscale running, its 443 funnelled to something else and 8443 free.
fn free(args: &[&str]) -> Option<String> {
    match record(args).as_str() {
        "status --json --peers=false" => Some(status()),
        "serve status --json" => Some(FUNNEL_443.into()),
        _ => Some(String::new()),
    }
}

/// Port 8443 serves another program.
fn theirs(args: &[&str]) -> Option<String> {
    match record(args).as_str() {
        "status --json --peers=false" => Some(status()),
        "serve status --json" => Some(
            r#"{"TCP":{"8443":{"HTTPS":true}},"Web":{"vps.tail1234.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:9999"}}}}}"#
                .into(),
        ),
        _ => Some(String::new()),
    }
}

/// The page's port for `ours`.
static PAGE: AtomicU16 = AtomicU16::new(4321);

/// Port 8443 serves 127.0.0.1:`PAGE` already.
fn ours(args: &[&str]) -> Option<String> {
    let p = PAGE.load(Ordering::SeqCst);
    match record(args).as_str() {
        "status --json --peers=false" => Some(status()),
        "serve status --json" => Some(format!(
            r#"{{"TCP":{{"8443":{{"HTTPS":true}}}},"Web":{{"vps.tail1234.ts.net:8443":{{"Handlers":{{"/":{{"Proxy":"http://127.0.0.1:{p}"}}}}}}}}}}"#
        )),
        _ => Some(String::new()),
    }
}

/// Running, but `serve` fails (no operator rights, HTTPS off in the tailnet, a hang killed).
fn serve_fails(args: &[&str]) -> Option<String> {
    match record(args).as_str() {
        "status --json --peers=false" => Some(status()),
        "serve status --json" => Some("{}".into()),
        _ => None,
    }
}

fn none(args: &[&str]) -> Option<String> {
    record(args);
    None
}

fn calls() -> Vec<String> {
    std::mem::take(&mut *CALLS.lock().unwrap())
}

#[test]
fn the_tailnet_name_comes_only_from_a_running_tailscale() {
    assert_eq!(dns(&status()).as_deref(), Some(DNS));
    for s in [
        r#"{"BackendState":"Stopped","Self":{"DNSName":"vps.tail1234.ts.net."}}"#,
        r#"{"BackendState":"NeedsLogin","Self":{"DNSName":""}}"#,
        r#"{"BackendState":"Running","Self":{"DNSName":""}}"#,
        r#"{"BackendState":"Running","Self":{"DNSName":"."}}"#,
        r#"{"BackendState":"Running","Self":{"DNSName":"a b.ts.net."}}"#,
        r#"{"BackendState":"Running","Self":{"DNSName":"vps.ts.net/x"}}"#,
        r#"{"BackendState":"Running"}"#,
        "",
        "not json",
    ] {
        assert_eq!(dns(s), None, "{s}");
    }
}

#[test]
fn only_port_8443_counts_and_only_exactly_ours_is_ours() {
    let s = |j: &str| serve_state(j, DNS, 4321);
    assert_eq!(s(""), Some(Serve::Free));
    assert_eq!(s("{}"), Some(Serve::Free));
    assert_eq!(s(FUNNEL_443), Some(Serve::Free), "443 is not ours to judge");
    let ours = r#"{"TCP":{"8443":{"HTTPS":true}},"Web":{"vps.tail1234.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:4321"}}}}}"#;
    assert_eq!(s(ours), Some(Serve::Ours));
    for other in [
        // Another port of 127.0.0.1.
        ours.replace("4321", "4322"),
        // Funnel on 8443.
        ours.replace(
            r#"}}}}}"#,
            r#"}}}},"AllowFunnel":{"vps.tail1234.ts.net:8443":true}}"#,
        ),
        // A raw TCP forward.
        r#"{"TCP":{"8443":{"TCPForward":"127.0.0.1:4321"}}}"#.into(),
        // Another path beside ours.
        ours.replace(
            r#""/":{"Proxy":"http://127.0.0.1:4321"}"#,
            r#""/":{"Proxy":"http://127.0.0.1:4321"},"/x":{"Proxy":"http://127.0.0.1:1"}"#,
        ),
        // Another name on 8443.
        ours.replace("vps.tail1234", "other.tail1234"),
    ] {
        assert_eq!(s(&other), Some(Serve::Theirs), "{other}");
    }
    assert_eq!(s("not json"), None);
}

// S-88: on the tailnet the page answers its tailnet name too, exactly: no other name, port,
// scheme or a name that only starts or ends like it.
#[test]
fn the_tailnet_origin_and_host_are_taken_exactly() {
    let t = Some(DNS);
    assert!(auth::host_ok(Some("vps.tail1234.ts.net:8443"), 7317, t));
    assert!(auth::host_ok(Some("127.0.0.1:7317"), 7317, t));
    assert!(!auth::host_ok(Some("vps.tail1234.ts.net:8443"), 7317, None));
    for host in [
        "vps.tail1234.ts.net",
        "vps.tail1234.ts.net:443",
        "vps.tail1234.ts.net:7317",
        "other.tail1234.ts.net:8443",
        "vps.tail1234.ts.net.evil.com:8443",
        "evil.vps.tail1234.ts.net:8443",
        "VPS.tail1234.ts.net:8443x",
        "100.79.255.49:8443",
        "",
    ] {
        assert!(!auth::host_ok(Some(host), 7317, t), "{host}");
    }
    let json = Some("application/json");
    assert!(auth::write_ok(
        Some("https://vps.tail1234.ts.net:8443"),
        json,
        7317,
        t
    ));
    assert!(auth::write_ok(Some("http://127.0.0.1:7317"), json, 7317, t));
    assert!(!auth::write_ok(
        Some("https://vps.tail1234.ts.net:8443"),
        json,
        7317,
        None
    ));
    assert!(!auth::write_ok(
        Some("https://vps.tail1234.ts.net:8443"),
        Some("text/plain"),
        7317,
        t
    ));
    for origin in [
        "http://vps.tail1234.ts.net:8443",
        "https://vps.tail1234.ts.net",
        "https://vps.tail1234.ts.net:443",
        "https://other.tail1234.ts.net:8443",
        "https://vps.tail1234.ts.net.evil.com:8443",
        "https://vps.tail1234.ts.net:8443.evil.com",
        "https://evil.vps.tail1234.ts.net:8443",
        "null",
    ] {
        assert!(!auth::write_ok(Some(origin), json, 7317, t), "{origin}");
    }
}

// S-88: `up` serves 8443 alone to this page, never through Funnel, leaves a port 8443 that serves
// something else as it is, and without Tailscale (or when `serve` fails) the page stays local.
#[test]
fn up_serves_8443_alone_and_never_funnels() {
    let _one = ONE.lock().unwrap();
    calls();
    assert_eq!(tailnet::up(free, 4321).unwrap().as_deref(), Some(DNS));
    let did = calls();
    assert_eq!(
        did,
        [
            "status --json --peers=false",
            "serve status --json",
            "serve --bg --https=8443 http://127.0.0.1:4321"
        ]
    );
    tailnet::down(free);
    assert_eq!(calls(), ["serve --https=8443 off"]);

    let why = tailnet::up(theirs, 4321).unwrap_err();
    assert!(why.contains("8443"), "{why}");
    assert!(
        !calls().iter().any(|c| c.starts_with("serve --")),
        "nothing changed"
    );
    PAGE.store(4321, Ordering::SeqCst);
    assert_eq!(tailnet::up(ours, 4321).unwrap().as_deref(), Some(DNS));
    assert_eq!(
        calls().last().unwrap(),
        "serve --bg --https=8443 http://127.0.0.1:4321"
    );
    calls();
    assert_eq!(tailnet::up(serve_fails, 4321), Ok(None));
    assert_eq!(tailnet::up(none, 4321), Ok(None));
    assert_eq!(calls().last().unwrap(), "status --json --peers=false");
}

/// A page served with `tailnet` set and a stop flag the test holds.
fn start_on(tailnet: Option<&str>, stop: Arc<AtomicBool>) -> Running {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(Box::leak(Box::new(t)).path());
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (code, secret) = auth::Code::new(CODE_TTL).unwrap();
    let opts = Opts {
        port,
        idle: Duration::from_secs(60),
        doctor: doctor_says,
        log: |_| {},
        model: |_| EmbedModel::none(),
        tailnet: tailnet.map(str::to_owned),
        stop,
    };
    let done = std::thread::spawn(move || serve(l, d, &opts, code));
    Running {
        port,
        code: secret,
        done,
    }
}

// S-88: through `tailscale serve` the browser's `Host` and `Origin` are the tailnet's: the page
// answers them, and only when it is on the tailnet. A signal stops it as the page's button does.
#[test]
fn the_page_answers_its_tailnet_name_and_stops_on_a_signal() {
    let host = [("Host", "vps.tail1234.ts.net:8443")];
    let stop = Arc::new(AtomicBool::new(false));
    let r = start_on(Some(DNS), stop.clone());
    assert_eq!(call(r.port, "GET", "/", &host, "").status, 200);
    let login = |origin: &str| {
        let h = [
            host[0],
            ("Origin", origin),
            ("Content-Type", "application/json"),
        ];
        let body = serde_json::json!({ "code": r.code }).to_string();
        call(r.port, "POST", "/api/login", &h, &body).status
    };
    assert_eq!(login("https://vps.tail1234.ts.net.evil.com:8443"), 403);
    assert_eq!(login("https://vps.tail1234.ts.net:8443"), 200);
    let other = [("Host", "other.tail1234.ts.net:8443")];
    assert_eq!(call(r.port, "GET", "/", &other, "").status, 403);
    stop.store(true, Ordering::SeqCst);
    assert_eq!(stopped(r), Stop::Signal);

    let r = start_on(None, Arc::default());
    assert_eq!(call(r.port, "GET", "/", &host, "").status, 403);
}

// From the chat: the tailnet's address is taken as the page's, with no ssh tunnel to explain; a
// page already running names its tailnet address when 8443 serves it, with no code.
#[test]
fn from_the_chat_the_tailnet_address_needs_no_tunnel() {
    use super::super::super::home::Config;
    use std::os::unix::fs::PermissionsExt;
    let _one = ONE.lock().unwrap();
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let free_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut cfg = Config::default_with(Vec::new());
    cfg.web.port = free_port;
    std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
    let exe = t.path().join("clio");
    let url = "https://vps.tail1234.ts.net:8443/login#c0ffee";
    std::fs::write(&exe, format!("#!/bin/sh\necho \"{url}\"\nsleep 0.2\n")).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let said = from_chat(&d, &exe, true, Box::new(|_| {}), none).unwrap();
    assert!(said.contains(&format!("  {url}")), "{said}");
    assert!(!said.contains("ssh -L"), "{said}");

    // A page running, served on the tailnet.
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    PAGE.store(port, Ordering::SeqCst);
    cfg.web.port = port;
    std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
    let said = from_chat(&d, &exe, true, Box::new(|_| {}), ours).unwrap();
    assert!(
        said.contains("already runs at https://vps.tail1234.ts.net:8443 "),
        "{said}"
    );
    assert!(
        !said.contains("ssh -L") && !said.contains("login#"),
        "{said}"
    );
    // The tailnet off: neither asked nor named.
    cfg.web.tailnet = false;
    std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
    calls();
    let said = from_chat(&d, &exe, true, Box::new(|_| {}), ours).unwrap();
    assert!(
        said.contains(&format!("already runs at http://127.0.0.1:{port} ")),
        "{said}"
    );
    assert!(
        said.contains(&format!("ssh -L {port}:127.0.0.1:{port}")),
        "{said}"
    );
    assert!(calls().is_empty());
    drop(taken);
}
