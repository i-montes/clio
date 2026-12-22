//! The page on the tailnet (`tailscale serve`, never Funnel, to the page's own socket), with
//! stand-ins for `tailscale`: none of these runs the real one.
#![allow(clippy::unwrap_used)]

use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::time::Duration;

use serde_json::Value;

use super::super::super::home::Dirs;
use super::super::super::services::tests::dirs_in;
use super::super::tailnet::{self, Serve, dns, owner, serve_state};
use super::super::{CODE_TTL, Opts, Stop, auth, open, serve, sock};
use super::{Got, Running, call, call_sock, doctor_says, stopped};
use clio_brain::memory_link::EmbedModel;

const DNS: &str = "vps.tail1234.ts.net";
const OWNER: &str = "owner@example.com";
const ORIGIN: &str = "https://vps.tail1234.ts.net:8443";
const NAME: &str = "vps.tail1234.ts.net:8443";

/// What every stand-in was asked, in order (the tests share it: each takes it under `ONE`).
static CALLS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static ONE: Mutex<()> = Mutex::new(());

/// Tailscale running, the machine owned by `OWNER` (another person shares the tailnet).
fn status() -> String {
    r#"{"BackendState":"Running","Self":{"DNSName":"vps.tail1234.ts.net.","UserID":123},"User":{"123":{"LoginName":"owner@example.com"},"456":{"LoginName":"guest@example.com"}}}"#.into()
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

/// A tagged machine: no person owns it.
fn tagged(args: &[&str]) -> Option<String> {
    match record(args).as_str() {
        "status --json --peers=false" => {
            Some(status().replace(r#""UserID":123"#, r#""UserID":123,"Tags":["tag:server"]"#))
        }
        "serve status --json" => Some("{}".into()),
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

/// The page's port for `before`.
static PAGE: AtomicU16 = AtomicU16::new(4321);

fn serving(to: &str) -> String {
    format!(
        r#"{{"TCP":{{"8443":{{"HTTPS":true}}}},"Web":{{"vps.tail1234.ts.net:8443":{{"Handlers":{{"/":{{"Proxy":"{to}"}}}}}}}}}}"#
    )
}

/// Port 8443 serves 127.0.0.1:`PAGE`, as a `clio` before the socket left it.
fn before(args: &[&str]) -> Option<String> {
    let p = PAGE.load(Ordering::SeqCst);
    match record(args).as_str() {
        "status --json --peers=false" => Some(status()),
        "serve status --json" => Some(serving(&format!("http://127.0.0.1:{p}"))),
        _ => Some(String::new()),
    }
}

/// `before`, on a tagged machine.
fn before_tagged(args: &[&str]) -> Option<String> {
    match args.join(" ").as_str() {
        "status --json --peers=false" => tagged(args),
        _ => before(args),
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

const SOCK: &str = "/home/x/.local/share/clio/web/tailnet.sock";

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

// The one person the tailnet lets in is who owns this machine there (`User[Self.UserID]`), never
// another person of a shared tailnet, and nobody for a tagged machine.
#[test]
fn the_owner_is_the_machines_person_and_nobody_for_a_tagged_one() {
    assert_eq!(owner(&status()).as_deref(), Some(OWNER));
    let tagged = status().replace(r#""UserID":123"#, r#""UserID":123,"Tags":["tag:x"]"#);
    for s in [
        tagged,
        status().replace(r#""UserID":123"#, r#""UserID":789"#),
        status().replace(r#""UserID":123"#, r#""UserID":"123""#),
        status().replace(r#","UserID":123"#, ""),
        status().replace("owner@example.com", ""),
        status().replace("owner@example.com", "tagged-devices"),
        "not json".into(),
    ] {
        assert_eq!(owner(&s), None, "{s}");
    }
    assert!(tailnet::is_owner(Some(OWNER), Some(OWNER)));
    for (login, owner) in [
        (None, Some(OWNER)),
        (Some("guest@example.com"), Some(OWNER)),
        (Some(""), Some("")),
        (Some(OWNER), None),
        (Some("OWNER@example.com"), Some(OWNER)),
        (Some("owner@example.com "), Some(OWNER)),
    ] {
        assert!(!tailnet::is_owner(login, owner), "{login:?} {owner:?}");
    }
}

#[test]
fn only_port_8443_counts_and_only_exactly_ours_is_ours() {
    let sock = Path::new(SOCK);
    let s = |j: &str| serve_state(j, DNS, 4321, sock);
    assert_eq!(s(""), Some(Serve::Free));
    assert_eq!(s("{}"), Some(Serve::Free));
    assert_eq!(s(FUNNEL_443), Some(Serve::Free), "443 is not ours to judge");
    let ours = serving(&format!("unix:{SOCK}"));
    assert_eq!(s(&ours), Some(Serve::Ours));
    let old = serving("http://127.0.0.1:4321");
    assert_eq!(s(&old), Some(Serve::Before));
    for other in [
        // Another socket, another port of 127.0.0.1.
        ours.replace("tailnet.sock", "other.sock"),
        old.replace("4321", "4322"),
        // Funnel on 8443.
        ours.replace(
            r#"}}}}}"#,
            r#"}}}},"AllowFunnel":{"vps.tail1234.ts.net:8443":true}}"#,
        ),
        // A raw TCP forward.
        r#"{"TCP":{"8443":{"TCPForward":"127.0.0.1:4321"}}}"#.into(),
        // Another path beside ours.
        ours.replace(
            &format!(r#""/":{{"Proxy":"unix:{SOCK}"}}"#),
            &format!(r#""/":{{"Proxy":"unix:{SOCK}"}},"/x":{{"Proxy":"http://127.0.0.1:1"}}"#),
        ),
        // Another name on 8443.
        ours.replace("vps.tail1234", "other.tail1234"),
    ] {
        assert_eq!(s(&other), Some(Serve::Theirs), "{other}");
    }
    assert_eq!(s("not json"), None);
}

// S-88: what changes something comes from the page's exact origin, as JSON: no other name, port,
// scheme or a name that only starts or ends like it.
#[test]
fn the_tailnet_origin_is_taken_exactly() {
    let json = Some("application/json");
    assert!(auth::write_ok(Some(ORIGIN), json, ORIGIN));
    assert!(!auth::write_ok(Some(ORIGIN), Some("text/plain"), ORIGIN));
    assert!(!auth::write_ok(Some(ORIGIN), json, "http://127.0.0.1:7317"));
    for origin in [
        "http://vps.tail1234.ts.net:8443",
        "https://vps.tail1234.ts.net",
        "https://vps.tail1234.ts.net:443",
        "https://other.tail1234.ts.net:8443",
        "https://vps.tail1234.ts.net.evil.com:8443",
        "https://vps.tail1234.ts.net:8443.evil.com",
        "https://evil.vps.tail1234.ts.net:8443",
        "http://127.0.0.1:7317",
        "null",
    ] {
        assert!(!auth::write_ok(Some(origin), json, ORIGIN), "{origin}");
    }
}

// S-88: `up` serves 8443 alone to the page's socket, never through Funnel, leaves a port 8443
// that serves something else as it is, replaces what a `clio` before left (8443 to the page's
// port), goes nowhere on a tagged machine, and without Tailscale (or when `serve` fails) the page
// stays local.
#[test]
fn up_serves_8443_alone_to_the_socket_and_never_funnels() {
    let _one = ONE.lock().unwrap();
    let sock = Path::new(SOCK);
    calls();
    let up = tailnet::up(free, 4321, sock).unwrap().unwrap();
    assert_eq!(up, (DNS.to_owned(), OWNER.to_owned()));
    assert_eq!(
        calls(),
        [
            "status --json --peers=false".to_owned(),
            "serve status --json".into(),
            format!("serve --bg --https=8443 unix:{SOCK}")
        ]
    );
    tailnet::down(free);
    assert_eq!(calls(), ["serve --https=8443 off"]);

    let why = tailnet::up(theirs, 4321, sock).unwrap_err();
    assert!(why.contains("8443"), "{why}");
    assert!(
        !calls().iter().any(|c| c.starts_with("serve --")),
        "nothing changed"
    );

    // The update: 8443 to the page's port is taken off, then served to the socket.
    PAGE.store(4321, Ordering::SeqCst);
    assert!(tailnet::up(before, 4321, sock).unwrap().is_some());
    assert_eq!(
        calls()[2..],
        [
            "serve --https=8443 off".to_owned(),
            format!("serve --bg --https=8443 unix:{SOCK}")
        ]
    );

    // A tagged machine: nobody to let in, so the tailnet is not served (and a `clio` before's
    // 8443 is taken off).
    let why = tailnet::up(tagged, 4321, sock).unwrap_err();
    assert!(why.contains("tagged"), "{why}");
    assert!(!calls().iter().any(|c| c.starts_with("serve --")));
    assert!(tailnet::up(before_tagged, 4321, sock).is_err());
    assert_eq!(calls().last().unwrap(), "serve --https=8443 off");

    assert_eq!(tailnet::up(serve_fails, 4321, sock), Ok(None));
    assert_eq!(tailnet::up(none, 4321, sock), Ok(None));
    assert_eq!(calls().last().unwrap(), "status --json --peers=false");
}

/// A page served with `tailnet` (a stand-in `tailscale`) and a stop flag the test holds, on a
/// port of its own, in `d` (with a fresh code).
fn start_on(d: &Dirs, tailnet: Option<tailnet::Run>, stop: Arc<AtomicBool>) -> Running {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    PAGE.store(port, Ordering::SeqCst);
    let secret = auth::mint(d, CODE_TTL).unwrap();
    let opts = Opts {
        port,
        doctor: doctor_says,
        log: |_| {},
        model: |_| EmbedModel::none(),
        tailnet,
        stop,
        turn: |_, _| Ok(()),
    };
    let d = d.clone();
    let done = std::thread::spawn(move || serve(l, d, &opts));
    Running {
        port,
        code: secret,
        done,
    }
}

fn dirs() -> Dirs {
    let t = tempfile::tempdir().unwrap();
    dirs_in(Box::leak(Box::new(t)).path())
}

/// Waits until the page is on the tailnet (it answers its socket as such).
fn on_tailnet(d: &Dirs) -> bool {
    (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        sock(d).exists() && via(d, "GET", "/", Some(OWNER), &[], "").status == 200
    })
}

/// A request through the socket as `tailscale serve` sends it: the browser's name as
/// `X-Forwarded-Host`, and who sent it when Tailscale knows (`login`).
fn via(
    d: &Dirs,
    method: &str,
    path: &str,
    login: Option<&str>,
    more: &[(&str, &str)],
    body: &str,
) -> Got {
    let mut h = vec![("X-Forwarded-Host", NAME)];
    h.extend(login.map(|l| (tailnet::LOGIN, l)));
    h.extend_from_slice(more);
    call_sock(&sock(d), method, path, &h, body)
}

const JSON: (&str, &str) = ("Content-Type", "application/json");

/// The cookie and key of a session from a login's answer.
fn session_of(got: &Got) -> (String, String) {
    assert_eq!(got.status, 200, "{}", got.body);
    let cookie = got.header("Set-Cookie").unwrap();
    let csrf: Value = serde_json::from_str(&got.body).unwrap();
    (
        cookie.split(';').next().unwrap().to_owned(),
        csrf["csrf"].as_str().unwrap().to_owned(),
    )
}

// S-88: through the socket the machine's owner comes in with no code: the page asks for a
// session and gets one, of the tailnet's. Nobody else does: no `Tailscale-User-Login` (a Funnel
// request, a tagged device), another person of the tailnet, another name; and Tailscale's word
// is taken there alone, never on 127.0.0.1, where any program could write it.
#[test]
fn only_the_owner_comes_in_through_the_socket_and_never_by_the_header_on_tcp() {
    let _one = ONE.lock().unwrap();
    let d = dirs();
    let stop = Arc::new(AtomicBool::new(false));
    let r = start_on(&d, Some(free), stop.clone());
    assert!(on_tailnet(&d), "{:?}", calls());
    let mode = std::fs::metadata(sock(&d)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let ask = [("Origin", ORIGIN), JSON];

    // Not the owner: nothing, the page's files included.
    for login in [None, Some("guest@example.com"), Some("")] {
        assert_eq!(via(&d, "GET", "/", login, &[], "").status, 403, "{login:?}");
        let got = via(&d, "POST", "/api/login", login, &ask, "{}");
        assert_eq!(got.status, 403, "{login:?}");
        assert!(got.header("Set-Cookie").is_none());
    }
    // Another name, or none: nothing.
    for name in ["other.tail1234.ts.net:8443", "vps.tail1234.ts.net", ""] {
        let h = [("X-Forwarded-Host", name), (tailnet::LOGIN, OWNER)];
        assert_eq!(
            call_sock(&sock(&d), "GET", "/", &h, "").status,
            403,
            "{name}"
        );
    }
    // The owner, from another origin: no session.
    let evil = [("Origin", "https://evil.example"), JSON];
    assert_eq!(
        via(&d, "POST", "/api/login", Some(OWNER), &evil, "{}").status,
        403
    );

    // On 127.0.0.1 the header is anyone's: no session without the code, and it opens nothing.
    let local = auth::origin(r.port);
    let h = [(tailnet::LOGIN, OWNER), ("Origin", local.as_str()), JSON];
    assert_eq!(call(r.port, "POST", "/api/login", &h, "{}").status, 403);
    let h = [
        ("Host", NAME),
        (tailnet::LOGIN, OWNER),
        ("X-Forwarded-Host", NAME),
    ];
    assert_eq!(call(r.port, "GET", "/", &h, "").status, 403);
    let h = [(tailnet::LOGIN, OWNER)];
    assert_eq!(call(r.port, "GET", "/api/state", &h, "").status, 401);

    // The owner: a session with no code, which reads the state through the socket only.
    let (cookie, csrf) = session_of(&via(&d, "POST", "/api/login", Some(OWNER), &ask, "{}"));
    let with = [("Cookie", cookie.as_str()), (auth::HEADER, csrf.as_str())];
    assert_eq!(
        via(&d, "GET", "/api/state", Some(OWNER), &with, "").status,
        200
    );
    assert_eq!(call(r.port, "GET", "/api/state", &with, "").status, 401);
    // A cookie that leaked is nothing without the owner's account.
    assert_eq!(via(&d, "GET", "/api/state", None, &with, "").status, 403);
    // A session of the code opens nothing through the socket.
    let code = super::login(&r);
    let with = [("Cookie", code.0.as_str()), (auth::HEADER, code.1.as_str())];
    assert_eq!(
        via(&d, "GET", "/api/state", Some(OWNER), &with, "").status,
        401
    );
    stop.store(true, Ordering::SeqCst);
    assert_eq!(stopped(r), Stop::Signal);
}

// The page tells its tailnet address, to open it on another device, on 127.0.0.1 too: the
// address alone, never a code.
#[test]
fn the_state_gives_the_tailnet_address_to_share_and_no_code() {
    let _one = ONE.lock().unwrap();
    let d = dirs();
    let stop = Arc::new(AtomicBool::new(false));
    let r = start_on(&d, Some(free), stop.clone());
    assert!(on_tailnet(&d));
    let (cookie, csrf) = super::login(&r);
    let local = super::get(&r, "/api/state", &cookie, &csrf);
    let ask = [("Origin", ORIGIN), JSON];
    let (cookie, csrf) = session_of(&via(&d, "POST", "/api/login", Some(OWNER), &ask, "{}"));
    let with = [("Cookie", cookie.as_str()), (auth::HEADER, csrf.as_str())];
    let remote = via(&d, "GET", "/api/state", Some(OWNER), &with, "");
    for got in [local, remote] {
        assert_eq!(got.status, 200, "{}", got.body);
        let v: Value = serde_json::from_str(&got.body).unwrap();
        assert_eq!(v["tailnet"], ORIGIN, "{v}");
        assert!(!got.body.contains(&r.code) && !got.body.contains("login#"));
    }
    stop.store(true, Ordering::SeqCst);
    assert_eq!(stopped(r), Stop::Signal);
}

// S-88: the code is never taken through the socket: it neither opens a session there nor sets
// its alarm off.
#[test]
fn the_code_is_not_taken_through_the_socket() {
    let _one = ONE.lock().unwrap();
    let d = dirs();
    let stop = Arc::new(AtomicBool::new(false));
    let r = start_on(&d, Some(free), stop.clone());
    assert!(on_tailnet(&d));
    let body = serde_json::json!({ "code": r.code }).to_string();
    let ask = [("Origin", ORIGIN), JSON];
    for login in [None, Some("guest@example.com")] {
        assert_eq!(
            via(&d, "POST", "/api/login", login, &ask, &body).status,
            403
        );
    }
    let _ = session_of(&via(&d, "POST", "/api/login", Some(OWNER), &ask, &body));
    // Still fresh for 127.0.0.1.
    let _ = super::login(&r);
    stop.store(true, Ordering::SeqCst);
    assert_eq!(stopped(r), Stop::Signal);
}

// S-88: however the page ends it comes off the tailnet: a proxy left up would serve whatever
// takes the socket's name next. Without `web.tailnet` there is no socket and Tailscale is never
// asked.
#[test]
fn the_page_comes_off_the_tailnet_when_it_stops() {
    let _one = ONE.lock().unwrap();
    calls();
    let d = dirs();
    let stop = Arc::new(AtomicBool::new(false));
    let r = start_on(&d, Some(free), stop.clone());
    assert!(on_tailnet(&d));
    stop.store(true, Ordering::SeqCst);
    assert_eq!(stopped(r), Stop::Signal);
    let did = calls();
    assert_eq!(
        did[..3],
        [
            "status --json --peers=false".to_owned(),
            "serve status --json".into(),
            format!("serve --bg --https=8443 unix:{}", sock(&d).display()),
        ]
    );
    assert_eq!(did.last().unwrap(), "serve --https=8443 off");

    let d = dirs();
    let r = start_on(&d, None, Arc::default());
    assert_eq!(call(r.port, "GET", "/", &[], "").status, 200);
    assert!(!sock(&d).exists());
    assert!(
        calls().is_empty(),
        "web.tailnet off: tailscale is never asked"
    );
}

/// Whether the stand-in Tailscale of `later` is up yet.
static UP: AtomicBool = AtomicBool::new(false);

/// Tailscale not running until `UP` (a boot where the page starts first), then as `free`.
fn later(args: &[&str]) -> Option<String> {
    if UP.load(Ordering::SeqCst) {
        free(args)
    } else {
        none(args)
    }
}

// After a boot the page may start before Tailscale: it serves on 127.0.0.1 and tries the tailnet
// again until it is up, and lets nobody through its socket until then.
#[test]
fn the_page_goes_on_the_tailnet_once_tailscale_is_up() {
    let _one = ONE.lock().unwrap();
    UP.store(false, Ordering::SeqCst);
    let d = dirs();
    let stop = Arc::new(AtomicBool::new(false));
    let r = start_on(&d, Some(later), stop.clone());
    assert_eq!(call(r.port, "GET", "/", &[], "").status, 200);
    assert_eq!(via(&d, "GET", "/", Some(OWNER), &[], "").status, 403);
    UP.store(true, Ordering::SeqCst);
    assert!(on_tailnet(&d), "{:?}", calls());
    stop.store(true, Ordering::SeqCst);
    assert_eq!(stopped(r), Stop::Signal);
    assert_eq!(calls().last().unwrap(), "serve --https=8443 off");
}

// `/web` with the page on the tailnet: its tailnet address alone, with no code and no ssh tunnel.
#[test]
fn web_shows_the_tailnet_address_with_no_code() {
    let _one = ONE.lock().unwrap();
    let d = dirs();
    let r = start_on(&d, Some(free), Arc::default());
    let (sc, _log) = super::open::fake_systemctl(&d);
    super::open::with_web(&d, r.port, true);
    let exe = std::path::Path::new("/usr/local/bin/clio");
    let said = open(&d, exe, Some(&sc), None, false, Duration::from_secs(2)).unwrap();
    assert!(said.contains(&format!("  {ORIGIN}\n")), "{said}");
    assert!(said.contains("Tailscale account"), "{said}");
    for not in ["login#", "ssh -L", "127.0.0.1", "2 minutes"] {
        assert!(!said.contains(not), "{not}: {said}");
    }
}
