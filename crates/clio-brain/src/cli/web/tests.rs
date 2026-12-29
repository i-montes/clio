//! The page's server for real, on a port of 127.0.0.1 picked by the system, with a temporary
//! home: requests are written by hand, as a hostile local program would write them.
#![allow(clippy::unwrap_used)]

mod delicate;
mod memory;
mod open;
mod tailnet;
mod voice;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::thread::JoinHandle;
use std::time::Duration;

use super::super::doctor::{Check, Report};
use super::super::home::Dirs;
use super::super::services::tests::dirs_in;
use super::super::ui::Level;
use super::*;

/// Every server's access log in these tests: a test reads it whole.
pub(super) static LOG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub(super) struct Got {
    pub(super) status: u16,
    pub(super) head: String,
    pub(super) body: String,
}

impl Got {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }
}

/// One request on its own connection. `Host` is the server's unless `headers` names one (an
/// empty one is left out).
pub(super) fn call(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Got {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    exchange(s, &format!("127.0.0.1:{port}"), method, path, headers, body)
}

/// `call` through the page's tailnet socket, as `tailscale serve` speaks to it: `Host` is
/// `localhost` unless `headers` names one.
pub(super) fn call_sock(
    sock: &std::path::Path,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Got {
    let s = std::os::unix::net::UnixStream::connect(sock).unwrap();
    exchange(s, "localhost", method, path, headers, body)
}

fn exchange(
    mut s: impl Read + Write,
    host: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Got {
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(k, _)| *k == "Host") {
        req.push_str(&format!("Host: {host}\r\n"));
    }
    for (k, v) in headers.iter().filter(|(_, v)| !v.is_empty()) {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    // A refused body may be cut short: the answer is what counts.
    let _ = s.write_all(req.as_bytes());
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let at = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&out[..at]).into_owned();
    let mut body = out[at + 4..].to_vec();
    // A big answer comes in chunks.
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let (mut rest, mut whole) = (&body[..], Vec::new());
        while let Some(eol) = rest.windows(2).position(|w| w == b"\r\n") {
            let size = std::str::from_utf8(&rest[..eol]).unwrap().trim();
            let n = usize::from_str_radix(size, 16).unwrap();
            if n == 0 {
                break;
            }
            whole.extend_from_slice(&rest[eol + 2..eol + 2 + n]);
            rest = &rest[eol + 2 + n + 2..];
        }
        body = whole;
    }
    Got {
        status: head[9..12].parse().unwrap(),
        head,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

fn doctor_says(_: &Dirs) -> Report {
    Report {
        checks: vec![
            Check {
                level: Level::Pass,
                msg: "the folders are private".into(),
                hint: None,
            },
            Check {
                level: Level::Warn,
                msg: "the timer is off".into(),
                hint: Some("clio services enable".into()),
            },
        ],
        ..Report::default()
    }
}

pub(super) struct Running {
    pub(super) port: u16,
    pub(super) code: String,
    pub(super) done: JoinHandle<Res<Stop>>,
}

fn start_with(d: &Dirs, ttl: Duration) -> Running {
    start_on(TcpListener::bind("127.0.0.1:0").unwrap(), d, ttl)
}

fn start_on(l: TcpListener, d: &Dirs, ttl: Duration) -> Running {
    let port = l.local_addr().unwrap().port();
    let secret = auth::mint(d, ttl).unwrap();
    let opts = Opts {
        port,
        doctor: doctor_says,
        log: |l| LOG.lock().unwrap().push(l.to_owned()),
        model: |_| EmbedModel::none(),
        tailnet: None,
        proc: super::tailnet::PROC,
        stop: Arc::default(),
        turn: |_, _, _| Ok(()),
        push: |_, _| Err("no push in tests".into()),
    };
    let d = d.clone();
    let done = std::thread::spawn(move || serve(l, d, &opts));
    Running {
        port,
        code: secret,
        done,
    }
}

pub(super) fn start(d: &Dirs) -> Running {
    start_with(d, CODE_TTL)
}

pub(super) fn json_post(port: u16) -> Vec<(&'static str, String)> {
    vec![
        ("Origin", auth::origin(port)),
        ("Content-Type", "application/json".into()),
    ]
}

pub(super) fn login_with(r: &Running, code: &str) -> Got {
    let h = json_post(r.port);
    let h: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
    call(
        r.port,
        "POST",
        "/api/login",
        &h,
        &json!({ "code": code }).to_string(),
    )
}

/// The session's cookie header and CSRF key.
pub(super) fn login(r: &Running) -> (String, String) {
    let got = login_with(r, &r.code);
    assert_eq!(got.status, 200, "{}", got.body);
    let cookie = got.header("Set-Cookie").unwrap();
    let token = cookie.split(';').next().unwrap().to_owned();
    let csrf: Value = serde_json::from_str(&got.body).unwrap();
    (token, csrf["csrf"].as_str().unwrap().to_owned())
}

pub(super) fn get(r: &Running, path: &str, cookie: &str, csrf: &str) -> Got {
    call(
        r.port,
        "GET",
        path,
        &[("Cookie", cookie), (auth::HEADER, csrf)],
        "",
    )
}

/// The server is gone: nothing listens on its port any more.
pub(super) fn stopped(r: Running) -> Stop {
    let stop = r.done.join().unwrap().unwrap();
    // tiny_http's own thread lets the port go a moment after the server is dropped.
    let gone = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        TcpStream::connect(("127.0.0.1", r.port)).is_err()
    });
    assert!(gone, "still listening");
    stop
}

// The page listens on 127.0.0.1 alone, never on every address, and a port taken says so.
#[test]
fn the_page_listens_only_on_loopback_and_a_taken_port_says_so() {
    let l = listen(0).unwrap();
    let at = l.local_addr().unwrap();
    assert_eq!(at.ip(), std::net::Ipv4Addr::LOCALHOST);
    let e = listen(at.port()).unwrap_err();
    assert!(
        e.contains(&at.port().to_string()) && e.contains("web.port"),
        "{e}"
    );
}

// DNS rebinding: a request whose `Host` is not exactly 127.0.0.1:<port> is refused, the page's
// files included.
#[test]
fn a_foreign_host_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let r = start(&dirs_in(t.path()));
    assert_eq!(call(r.port, "GET", "/", &[], "").status, 200);
    for host in [
        "evil.example:80".to_owned(),
        format!("localhost:{}", r.port),
        "127.0.0.1".to_owned(),
        format!("127.0.0.1:{}", r.port + 1),
        String::new(),
    ] {
        let got = call(r.port, "GET", "/", &[("Host", &host)], "");
        assert_eq!(got.status, 403, "{host:?}");
        let got = call(r.port, "GET", "/api/state", &[("Host", &host)], "");
        assert_eq!(got.status, 403, "{host:?}");
    }
}

// CSRF: what changes something needs the page's own `Origin`, a JSON body, the session's key and
// its cookie; a cookie alone (one a browser sent to another port of 127.0.0.1) opens nothing,
// reading included.
#[test]
fn a_write_needs_origin_json_the_key_and_the_cookie() {
    let t = tempfile::tempdir().unwrap();
    let r = start(&dirs_in(t.path()));
    let (cookie, csrf) = login(&r);
    let origin = auth::origin(r.port);
    let shut = |h: &[(&str, &str)]| call(r.port, "POST", "/api/shutdown", h, "{}").status;
    let json = ("Content-Type", "application/json");
    let (c, k) = (("Cookie", cookie.as_str()), (auth::HEADER, csrf.as_str()));
    assert_eq!(shut(&[json, c, k]), 403, "no Origin");
    assert_eq!(shut(&[("Origin", "http://evil.example"), json, c, k]), 403);
    assert_eq!(shut(&[("Origin", "http://localhost"), json, c, k]), 403);
    assert_eq!(
        shut(&[("Origin", &origin), ("Content-Type", "text/plain"), c, k]),
        403
    );
    assert_eq!(shut(&[("Origin", &origin), c, k]), 403, "no content type");
    assert_eq!(shut(&[("Origin", &origin), json, c]), 401, "no key");
    assert_eq!(shut(&[("Origin", &origin), json, k]), 401, "no cookie");
    assert_eq!(
        shut(&[
            ("Origin", &origin),
            json,
            c,
            (auth::HEADER, &"0".repeat(64))
        ]),
        401
    );
    assert_eq!(get(&r, "/api/state", &cookie, "").status, 401);
    assert_eq!(get(&r, "/api/session", &cookie, "").status, 401);
    assert_eq!(get(&r, "/api/session", "", &csrf).status, 401);
    assert_eq!(get(&r, "/api/session", &cookie, &csrf).status, 200);
    // No CORS, ever.
    let got = call(
        r.port,
        "OPTIONS",
        "/api/shutdown",
        &[("Origin", "http://evil.example")],
        "",
    );
    assert!(got.header("Access-Control-Allow-Origin").is_none());
    assert_eq!(shut(&[("Origin", &origin), json, c, k]), 200);
    assert_eq!(stopped(r), Stop::Asked);
}

// S-101: an image opens with the session's cookie and its id, as an `<img>` asks for it, only in
// the page itself; nothing else under it does, and a cookie of nobody's opens none.
#[test]
fn an_image_opens_with_the_cookie_and_its_id() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let r = start(&d);
    let (cookie, csrf) = login(&r);
    let id = "0123456789abcdef0123456789abcdef";
    std::fs::create_dir_all(d.data.join("images")).unwrap();
    std::fs::write(d.data.join("images").join(id), b"\x89PNG\r\n\x1a\nx").unwrap();
    std::fs::write(d.data.join("images/nota"), "x").unwrap();
    let path = format!("/api/image/{id}");
    let got = call(r.port, "GET", &path, &[("Cookie", &cookie)], "");
    assert_eq!(got.status, 200);
    assert_eq!(got.header("Content-Type"), Some("image/png"));
    let kept = got.header("Cache-Control").unwrap();
    assert!(kept.starts_with("private") && kept.ends_with("immutable"));
    let from = got.header("Cross-Origin-Resource-Policy");
    assert_eq!(from, Some("same-origin"));
    assert_eq!(get(&r, &path, "", &csrf).status, 401);
    assert_eq!(get(&r, &path, "clio_web=00", &csrf).status, 401);
    let evil = [("Host", "evil.example"), ("Cookie", cookie.as_str())];
    assert_eq!(call(r.port, "GET", &path, &evil, "").status, 403);
    for not in ["nota", "", "..%2Fsuggestions.json", &id[1..]] {
        let path = format!("/api/image/{not}");
        assert_eq!(get(&r, &path, &cookie, &csrf).status, 404, "{not}");
    }
}

// The code works once and for its time; a wrong one before that is only refused.
#[test]
fn the_code_works_once_and_expires() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let r = start_with(&d, Duration::from_millis(300));
    assert_eq!(login_with(&r, &"a".repeat(64)).status, 403);
    assert_eq!(login_with(&r, "").status, 403);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(login_with(&r, &r.code).status, 403, "expired");
    // Still serving, with no session made.
    assert_eq!(call(r.port, "GET", "/", &[], "").status, 200);
    assert!(!auth::file(&d).exists());
    let r = start(&d);
    let (cookie, csrf) = login(&r);
    assert_eq!(get(&r, "/api/session", &cookie, &csrf).status, 200);
}

// The code read by someone else: its second use, or another code after it, makes it void and
// closes the sessions opened with a code, says so in the log and to the person's next chat, and
// the page goes on serving: a tailnet session stays, and the code opens nothing again (nor sets
// the alarm off twice). An empty ask is no use of the code.
#[test]
fn a_second_use_of_the_code_voids_it_and_closes_the_codes_sessions_only() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    for again in [None, Some("b".repeat(64))] {
        let r = start(&d);
        let (cookie, csrf) = login(&r);
        let (tn_token, tn_csrf) = auth::open(&d, true).unwrap();
        assert_eq!(login_with(&r, "").status, 403);
        assert_eq!(
            get(&r, "/api/session", &cookie, &csrf).status,
            200,
            "no alarm"
        );
        let code = again.unwrap_or_else(|| r.code.clone());
        let alarms = || {
            LOG.lock()
                .unwrap()
                .iter()
                .filter(|l| l.contains("alarm"))
                .count()
        };
        let before = alarms();
        assert_eq!(login_with(&r, &code).status, 403);
        assert_eq!(get(&r, "/api/session", &cookie, &csrf).status, 401);
        assert!(!auth::valid(
            &d,
            &[&cookie["clio_web=".len()..]],
            &csrf,
            false
        ));
        assert!(
            auth::valid(&d, &[&tn_token], &tn_csrf, true),
            "the tailnet's stay"
        );
        assert_eq!(alarms(), before + 1);
        assert!(!LOG.lock().unwrap().join("\n").contains(&r.code));
        assert_eq!(login_with(&r, &r.code).status, 403, "void");
        assert_eq!(alarms(), before + 1, "one alarm");
        let told = take_notices(&d);
        assert!(
            told.len() == 1 && told[0].contains("used a second time"),
            "{told:?}"
        );
        assert!(take_notices(&d).is_empty(), "once");
        // Still serving.
        assert_eq!(call(r.port, "GET", "/", &[], "").status, 200);
        assert!(!r.done.is_finished());
    }
}

// The cookie no script reads and no other site sends; the server keeps hashes only, in a file
// only the person reads.
#[test]
fn the_cookie_is_http_only_and_strict_and_the_server_keeps_only_hashes() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let r = start(&d);
    let got = login_with(&r, &r.code);
    let set = got.header("Set-Cookie").unwrap();
    let attrs: Vec<&str> = set.split(';').map(str::trim).collect();
    for a in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=2592000"] {
        assert!(attrs.contains(&a), "{set}");
    }
    let token = &attrs[0]["clio_web=".len()..];
    assert_eq!(token.len(), 64);
    let csrf: Value = serde_json::from_str(&got.body).unwrap();
    let csrf = csrf["csrf"].as_str().unwrap();
    let file = auth::file(&d);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("made_ms"), "{text}");
    assert!(!text.contains(token) && !text.contains(csrf), "{text}");
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(file.parent().unwrap()), 0o700);
    // `clio web --logout`.
    auth::clear(&d).unwrap();
    assert_eq!(get(&r, "/api/session", attrs[0], csrf).status, 401);
}

// Every answer carries the page's security headers: the page, its files, the API and a refusal.
#[test]
fn every_answer_carries_the_security_headers() {
    let t = tempfile::tempdir().unwrap();
    let r = start(&dirs_in(t.path()));
    let (cookie, csrf) = login(&r);
    let asset = assets::ASSETS
        .iter()
        .map(|(p, _)| *p)
        .find(|p| p.starts_with("assets/"))
        .unwrap();
    let answers = [
        call(r.port, "GET", "/", &[], ""),
        call(r.port, "GET", &format!("/{asset}"), &[], ""),
        get(&r, "/api/state", &cookie, &csrf),
        call(r.port, "GET", "/api/state", &[], ""),
        call(r.port, "GET", "/", &[("Host", "evil.example")], ""),
    ];
    for got in &answers {
        for (k, v) in SECURITY {
            assert_eq!(got.header(k), Some(v), "{k}: {}", got.head);
        }
        assert!(got.header("Access-Control-Allow-Origin").is_none());
    }
    assert_eq!(answers[2].header("Cache-Control"), Some("no-store"));
    assert_eq!(answers[3].header("Cache-Control"), Some("no-store"));
    assert_eq!(answers[0].header("Cache-Control"), Some("no-cache"));
    assert!(
        answers[1]
            .header("Cache-Control")
            .unwrap()
            .contains("immutable")
    );
    assert!(
        answers[1]
            .header("Content-Type")
            .unwrap()
            .starts_with("text/")
    );
}

// The page's text files go compressed to a browser that takes Brotli, and whole to one that does
// not; the API never does, whatever is asked (its size would tell of what it holds).
#[test]
fn only_the_pages_files_go_compressed() {
    let t = tempfile::tempdir().unwrap();
    let r = start(&dirs_in(t.path()));
    let (cookie, csrf) = login(&r);
    let takes = ("Accept-Encoding", "gzip, deflate, br, zstd");
    let texts = assets::ASSETS.iter().filter(|(p, _)| {
        p.starts_with("assets/") && (p.ends_with(".js") || p.ends_with(".css"))
            || *p == "index.html"
    });
    for (p, whole) in texts {
        let small = assets::find(&format!("{p}.br"))
            .unwrap_or_else(|| panic!("{p} has no compressed copy: npm run build in web/"));
        assert!(small.len() < whole.len(), "{p}");
        let path = format!("/{p}");
        let got = call(r.port, "GET", &path, &[takes], "");
        assert_eq!(got.header("Content-Encoding"), Some("br"), "{p}");
        assert_eq!(got.body, String::from_utf8_lossy(small), "{p}");
        assert_eq!(got.header("Content-Type"), Some(assets::mime(p)));
        for h in [&[][..], &[("Accept-Encoding", "gzip, br;q=0")]] {
            let got = call(r.port, "GET", &path, h, "");
            assert_eq!(got.header("Content-Encoding"), None, "{p}");
            assert_eq!(got.header("Vary"), Some("Accept-Encoding"), "{p}");
            assert_eq!(got.body, String::from_utf8_lossy(whole), "{p}");
        }
    }
    for path in ["/api/state", "/api/config", "/api/nothing"] {
        let auth = [("Cookie", cookie.as_str()), (auth::HEADER, &csrf), takes];
        let got = call(r.port, "GET", path, &auth, "");
        assert_eq!(got.header("Content-Encoding"), None, "{path}");
        assert!(serde_json::from_str::<Value>(&got.body).is_ok(), "{path}");
    }
}

// `/api/state` says what Clio is, never a key: not the one in the model's command, nor the one
// in what waits for approval.
#[test]
fn the_state_tells_how_clio_stands_and_holds_no_key() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    // Made here, not written in the source: no scanner should take it for a real one.
    let key = format!("sk-ant-api03-{}", "Q7".repeat(24));
    let mut cfg = super::super::home::Config::default_with(vec![
        "python3".into(),
        "adapter.py".into(),
        "--key".into(),
        key.clone(),
    ]);
    cfg.ui.language = Some("es".into());
    std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
    clio_toolhost::pending::set_aside_skill(
        &super::super::pending::state(&d),
        "r1",
        "s1",
        json!({"name": "x", "content": key}),
        "a skill",
    )
    .unwrap();
    let r = start(&d);
    let (cookie, csrf) = login(&r);
    let got = get(&r, "/api/state", &cookie, &csrf);
    assert_eq!(got.status, 200);
    assert!(
        !got.body.contains(&key) && !got.body.contains("Q7Q7"),
        "{}",
        got.body
    );
    let v: Value = serde_json::from_str(&got.body).unwrap();
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["language"], "es");
    assert_eq!(v["mode"], "host");
    assert_eq!(v["provider"], cfg.model.provider);
    assert_eq!(v["model"], cfg.model.model);
    assert_eq!(v["vault"], "missing");
    assert_eq!(v["setup"], "vault", "what a new Clio lacks first");
    assert_eq!(v["first_day"], false, "no new install");
    assert_eq!(v["waiting"], 1);
    assert!(
        v["tailnet"].is_null(),
        "not on the tailnet: no address to share"
    );
    assert!(v["bypass"].is_null() && v["window"].is_null());
    // The doctor's summary comes in the background, then stays.
    let mut doctor = v["doctor"].clone();
    for _ in 0..50 {
        if !doctor.is_null() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        let got = get(&r, "/api/state", &cookie, &csrf);
        doctor = serde_json::from_str::<Value>(&got.body).unwrap()["doctor"].clone();
    }
    assert_eq!(
        doctor,
        json!({"ok": 1, "warn": 1, "fail": 0, "issues": [
            {"level": "warn", "msg": "the timer is off", "hint": "clio services enable"}
        ]})
    );
}

// A route of the page is `index.html`; an unknown address of the API or of `assets/` is a 404,
// and a body past the limit is refused.
#[test]
fn a_page_route_is_the_index_and_an_unknown_api_is_not_found() {
    let t = tempfile::tempdir().unwrap();
    let r = start(&dirs_in(t.path()));
    let (cookie, csrf) = login(&r);
    let index = call(r.port, "GET", "/", &[], "");
    let route = call(r.port, "GET", "/ajustes/modelo?x=1", &[], "");
    assert_eq!(route.status, 200);
    assert_eq!(route.body, index.body);
    assert!(
        route
            .header("Content-Type")
            .unwrap()
            .starts_with("text/html")
    );
    let got = get(&r, "/api/nothing", &cookie, &csrf);
    assert_eq!(got.status, 404);
    assert_eq!(got.header("Content-Type"), Some("application/json"));
    assert_eq!(call(r.port, "GET", "/assets/gone.js", &[], "").status, 404);
    let h = json_post(r.port);
    let mut h: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
    h.extend([("Cookie", cookie.as_str()), (auth::HEADER, csrf.as_str())]);
    let big = format!("{{\"x\":\"{}\"}}", "a".repeat(MAX_BODY));
    assert_eq!(call(r.port, "POST", "/api/shutdown", &h, &big).status, 413);
}

// One request whose body stops half way (a phone that lost its signal, a program that ended) holds
// nobody else: the page answers the others meanwhile, and that one once the rest of it comes.
#[test]
fn a_request_that_stops_half_way_does_not_hold_the_page() {
    use std::io::{Read, Write};
    let t = tempfile::tempdir().unwrap();
    let r = start(&dirs_in(t.path()));
    // Past what the HTTP library reads by itself before it hands a request over.
    let body = json!({"code": r.code, "pad": "x".repeat(5_000)}).to_string();
    let at = format!("127.0.0.1:{}", r.port);
    let half = || {
        let mut s = std::net::TcpStream::connect(&at).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        write!(
            s,
            "POST /api/login HTTP/1.1\r\nHost: {at}\r\nOrigin: http://{at}\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            &body[..100]
        )
        .unwrap();
        s
    };
    let mut slow = half();
    let _gone = half();
    std::thread::sleep(Duration::from_millis(500));
    let began = std::time::Instant::now();
    assert_eq!(call(r.port, "GET", "/", &[], "").status, 200);
    assert!(began.elapsed() < Duration::from_secs(5));
    slow.write_all(&body.as_bytes()[100..]).unwrap();
    let mut got = String::new();
    slow.read_to_string(&mut got).unwrap();
    assert!(got.starts_with("HTTP/1.1 200"), "{got}");
}

// A page that can take no more connections ends, and badly, so the service starts it anew: it does
// not stay up answering nobody.
#[cfg(target_os = "linux")]
#[test]
fn a_page_that_takes_no_more_connections_ends() {
    let t = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let same = l.try_clone().unwrap();
    let r = start_on(l, &dirs_in(t.path()), Duration::from_secs(60));
    assert_eq!(call(r.port, "GET", "/", &[], "").status, 200);
    rustix::net::shutdown(&same, rustix::net::Shutdown::Both).unwrap();
    assert!(r.done.join().unwrap().is_err());
}
