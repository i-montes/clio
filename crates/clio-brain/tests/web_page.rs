#![allow(clippy::unwrap_used)]
//! `clio web` end to end, with the real binary and no network: a temporary HOME, the server in a
//! pseudo-terminal (it opens only at a terminal), and plain HTTP from here. The address it prints
//! lets the test in; then the state, a setting, a fake approval, the files that make it an
//! installable app, and the second use of the code that closes everything.
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};

const CLIO: &str = env!("CARGO_BIN_EXE_clio");

/// Runs its arguments in a pseudo-terminal (stdlib only, Linux and macOS) and copies what the
/// terminal shows to its own output; its exit code is the program's.
const PTY: &str = r"import os, pty, sys
pid, fd = pty.fork()
if pid == 0:
    os.execv(sys.argv[1], sys.argv[1:])
while True:
    try:
        b = os.read(fd, 4096)
    except OSError:
        break
    if not b:
        break
    sys.stdout.buffer.write(b)
    sys.stdout.flush()
_, st = os.waitpid(pid, 0)
sys.exit(os.waitstatus_to_exitcode(st))
";

/// As the chat's `/web` starts it: the person's terminal as its input, its output a pipe (this
/// program's own).
const CHAT: &str = r"import os, pty, subprocess, sys
m, s = pty.openpty()
sys.exit(subprocess.call(sys.argv[1:], stdin=s, stderr=subprocess.STDOUT))
";

struct Got {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Got {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// One HTTP/1.1 request to 127.0.0.1:`port`, as the page's browser sends it (`Host` is
/// 127.0.0.1's unless `headers` names one).
fn call(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Got {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(k, _)| *k == "Host") {
        req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n{body}", body.len()));
    s.write_all(req.as_bytes()).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let at = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&out[..at]).into_owned();
    let mut body = out[at + 4..].to_vec();
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let (mut rest, mut whole) = (&body[..], Vec::new());
        while let Some(eol) = rest.windows(2).position(|w| w == b"\r\n") {
            let n = usize::from_str_radix(std::str::from_utf8(&rest[..eol]).unwrap().trim(), 16)
                .unwrap();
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
        body,
    }
}

struct Web {
    tmp: tempfile::TempDir,
    port: u16,
    child: Child,
    out: Receiver<String>,
    seen: String,
}

impl Drop for Web {
    fn drop(&mut self) {
        // The driver and `clio web` are one process group (its own): both go.
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", self.child.id())])
            .stderr(Stdio::null())
            .status();
        let _ = self.child.wait();
    }
}

fn env(c: &mut Command, home: &Path, run: &Path) {
    c.env("HOME", home)
        .env("XDG_RUNTIME_DIR", run)
        .env("CLIO_SKIP_PI_INSTALL", "1")
        .env("LANG", "C.UTF-8")
        .env_remove("LANGUAGE")
        .env_remove("LC_ALL")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("OPENCODE_API_KEY")
        .env_remove("CLAUDE_CODE_OAUTH_TOKEN");
}

impl Web {
    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }
    fn data(&self) -> PathBuf {
        self.home().join(".local/share/clio")
    }
    fn config(&self) -> PathBuf {
        self.home().join(".config/clio/config.json")
    }

    /// A fresh install, its page on a free port, and `clio web --no-browser` started at a
    /// terminal; it returns once the address is printed, with the code.
    fn start() -> (Self, String) {
        Self::start_with(PTY, &[])
    }

    /// `start`, with `driver` and these arguments after `clio web --no-browser`.
    fn start_with(driver: &str, more: &[&str]) -> (Self, String) {
        Self::start_on(driver, more, None)
    }

    /// `start_with`; with `tailscale`, the folder of a stand-in `tailscale` put first in `PATH`
    /// and the tailnet on (off otherwise: no test runs the real one).
    fn start_on(driver: &str, more: &[&str], tailscale: Option<&Path>) -> (Self, String) {
        let tmp = tempfile::tempdir().unwrap();
        let (home, run) = (tmp.path().join("home"), tmp.path().join("run"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&run).unwrap();
        let mut init = Command::new(CLIO);
        env(&mut init, &home, &run);
        let o = init
            .arg("init")
            .current_dir(tmp.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let cfg_path = home.join(".config/clio/config.json");
        let mut cfg: Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        // A minute: a server that should have refused to start stops by itself soon.
        cfg["web"] = json!({"port": port, "idle_minutes": 1, "tailnet": tailscale.is_some()});
        std::fs::write(&cfg_path, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();
        let mut c = Command::new("python3");
        env(&mut c, &home, &run);
        std::os::unix::process::CommandExt::process_group(&mut c, 0);
        if let Some(dir) = tailscale {
            let path = std::env::var("PATH").unwrap_or_default();
            c.env("PATH", format!("{}:{path}", dir.display()));
        }
        let origin = match tailscale {
            Some(_) => "https://box.tail0.ts.net:8443".to_owned(),
            None => format!("http://127.0.0.1:{port}"),
        };
        let mut child = c
            .args(["-I", "-c", driver, CLIO, "web", "--no-browser"])
            .args(more)
            .current_dir(tmp.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let (tx, out) = channel();
        let stdout = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut w = Self {
            tmp,
            port,
            child,
            out,
            seen: String::new(),
        };
        let code = loop {
            let line = w.line(Duration::from_secs(120));
            if let Some((_, code)) = line.split_once("/login#") {
                let address = line.trim();
                assert_eq!(
                    address,
                    format!("{origin}/login#{}", code.trim()),
                    "the address is 127.0.0.1 and this port, or the tailnet's"
                );
                break code.trim().to_owned();
            }
        };
        (w, code)
    }

    /// The next line the terminal showed.
    fn line(&mut self, wait: Duration) -> String {
        match self.out.recv_timeout(wait) {
            Ok(l) => {
                self.seen.push_str(&l);
                self.seen.push('\n');
                l
            }
            Err(e) => panic!("clio web said nothing more ({e}); so far:\n{}", self.seen),
        }
    }

    fn get(&self, path: &str) -> Got {
        call(self.port, "GET", path, &[], "")
    }
}

/// What a session sends with every call: its cookie and its key.
struct Session {
    cookie: String,
    csrf: String,
}

impl Session {
    fn get(&self, w: &Web, path: &str) -> Got {
        let h = [
            ("Cookie", self.cookie.as_str()),
            ("X-Clio-Web", self.csrf.as_str()),
        ];
        call(w.port, "GET", path, &h, "")
    }
    fn send(&self, w: &Web, method: &str, path: &str, body: &Value) -> Got {
        let origin = format!("http://127.0.0.1:{}", w.port);
        let h = [
            ("Origin", origin.as_str()),
            ("Content-Type", "application/json"),
            ("Cookie", self.cookie.as_str()),
            ("X-Clio-Web", self.csrf.as_str()),
        ];
        call(w.port, method, path, &h, &body.to_string())
    }
}

fn login(w: &Web, code: &str) -> Got {
    let origin = format!("http://127.0.0.1:{}", w.port);
    let h = [
        ("Origin", origin.as_str()),
        ("Content-Type", "application/json"),
    ];
    call(
        w.port,
        "POST",
        "/api/login",
        &h,
        &json!({ "code": code }).to_string(),
    )
}

/// A PNG's width and height, from its header.
fn png_size(b: &[u8]) -> (u32, u32) {
    assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n", "a PNG");
    let n = |i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
    (n(16), n(20))
}

/// A skill set aside for the person's yes, as `skill_write` sets one aside; its id.
fn set_aside_skill(w: &Web, name: &str) -> String {
    use clio_toolhost::skills::{SkillFile, compose, digest};
    let md = compose(
        name,
        "Says hello. Use when greeting.",
        "1. Say hello.",
        "bash a.sh",
    );
    let files = vec![SkillFile {
        path: "a.sh".into(),
        content: "#!/bin/bash\necho hi\n".into(),
    }];
    let a = json!({"name": name, "description": "Says hello. Use when greeting.",
        "skill_md": md, "files": files, "sha256": digest(&md, &files), "verdict": "could_not_check"});
    clio_toolhost::pending::set_aside_skill(&w.data().join("host"), "r1", "s1", a, "a skill")
        .unwrap()
        .id
}

// The whole way in and through, with the binary as the person runs it: the printed address's code
// buys a session (cookie and key), the session reads the state, changes a setting and approves
// exactly what it was shown, and the code's second use closes every session and stops the page.
// (S-88)
#[test]
fn the_page_end_to_end_with_the_real_binary() {
    let (mut w, code) = Web::start();
    let wrong = login(&w, &"0".repeat(64));
    assert_eq!(
        wrong.status, 403,
        "a wrong code before the right one is refused"
    );

    let ok = login(&w, &code);
    assert_eq!(ok.status, 200, "{}", ok.text());
    let set = ok.header("Set-Cookie").unwrap().to_owned();
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Strict"),
        "{set}"
    );
    let s = Session {
        cookie: set.split(';').next().unwrap().to_owned(),
        csrf: ok.json()["csrf"].as_str().unwrap().to_owned(),
    };

    // The state.
    let state = s.get(&w, "/api/state");
    assert_eq!(state.status, 200, "{}", state.text());
    assert_eq!(state.header("Cache-Control"), Some("no-store"));
    assert_eq!(state.json()["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        call(w.port, "GET", "/api/state", &[("Cookie", &s.cookie)], "").status,
        401,
        "the cookie alone opens nothing"
    );

    // A setting, written to config.json.
    let patched = s.send(
        &w,
        "PATCH",
        "/api/config",
        &json!({"subagent": {"max_per_call": 3}}),
    );
    assert_eq!(patched.status, 200, "{}", patched.text());
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(w.config()).unwrap()).unwrap();
    assert_eq!(cfg["subagent"]["max_per_call"], 3, "{cfg}");

    // A fake approval: what the page was shown, with its digest.
    let id = set_aside_skill(&w, "hello");
    let list = s.get(&w, "/api/pending").json();
    let item = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id.as_str())
        .unwrap_or_else(|| panic!("{list}"))
        .clone();
    let yes = s.send(
        &w,
        "POST",
        &format!("/api/pending/{id}/approve"),
        &json!({"digest": item["digest"], "window": false}),
    );
    assert_eq!(yes.status, 200, "{}", yes.text());
    let skill = w
        .data()
        .join("skills")
        .join(clio_toolhost::skills::VERSIONS)
        .join("hello/1/SKILL.md");
    assert!(
        std::fs::read_to_string(&skill)
            .unwrap_or_default()
            .contains("Say hello"),
        "{} {}",
        skill.display(),
        yes.text()
    );
    let after = s.get(&w, "/api/pending").json();
    assert!(
        !after["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == id.as_str()),
        "{after}"
    );

    // The code a second time: every session closed, the page stopped, the terminal told.
    let again = login(&w, &code);
    assert_eq!(again.status, 403, "{}", again.text());
    let mut said = String::new();
    while !said.contains("second time") {
        said = w.line(Duration::from_secs(30));
    }
    assert!(
        TcpStream::connect(("127.0.0.1", w.port)).is_err() || {
            // tiny_http lets the port go a moment after the server stops.
            std::thread::sleep(Duration::from_millis(500));
            TcpStream::connect(("127.0.0.1", w.port)).is_err()
        },
        "the page stopped"
    );
    let status = w.child.wait().unwrap();
    assert_eq!(status.code(), Some(1), "{}", w.seen);
    let sessions = std::fs::read_to_string(w.data().join("web/sessions.json")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&sessions).unwrap(),
        json!([]),
        "{sessions}"
    );
}

// S-72: `/web` starts `clio web --chat`, whose output is the chat's: it prints the address alone,
// as its first line, and no request log (the chat shows the address on the person's screen and
// nothing else). It still needs the person's terminal as its input, and without `--chat` its
// output must be a terminal too.
#[test]
fn the_page_from_the_chat_prints_its_address_alone_and_no_log() {
    let (mut w, code) = Web::start_with(CHAT, &["--chat"]);
    assert_eq!(
        w.seen,
        format!("http://127.0.0.1:{}/login#{code}\n", w.port),
        "the address alone"
    );
    let ok = login(&w, &code);
    assert_eq!(ok.status, 200, "{}", ok.text());
    let s = Session {
        cookie: ok
            .header("Set-Cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned(),
        csrf: ok.json()["csrf"].as_str().unwrap().to_owned(),
    };
    assert_eq!(s.get(&w, "/api/state").status, 200);
    assert_eq!(s.send(&w, "POST", "/api/shutdown", &json!({})).status, 200);
    assert_eq!(
        w.line(Duration::from_secs(30)),
        "clio web stopped from the page"
    );
    assert_eq!(w.child.wait().unwrap().code(), Some(0), "{}", w.seen);
    assert!(!w.seen.contains("/api/"), "no request log: {}", w.seen);

    // Without the person's terminal: refused, with or without `--chat`.
    let home = w.home();
    let run = w.tmp.path().join("run");
    for (driver, args, stdin) in [
        (None, vec!["web", "--chat", "--no-browser"], Stdio::null()),
        (Some(CHAT), vec!["web", "--no-browser"], Stdio::null()),
    ] {
        let mut c = match driver {
            Some(d) => {
                let mut c = Command::new("python3");
                c.args(["-I", "-c", d, CLIO]);
                c
            }
            None => Command::new(CLIO),
        };
        env(&mut c, &home, &run);
        let o = c.args(&args).stdin(stdin).output().unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(!o.status.success(), "{args:?}: {said}");
        assert!(
            said.contains("opens only at a terminal"),
            "{args:?}: {said}"
        );
        assert!(!said.contains("login#"), "{args:?}: {said}");
    }
}

// What makes the page installable (Chrome, Edge, Safari) is served without a session, with its
// type and under the page's CSP, and the service worker keeps nothing of the API: it precaches
// the page's own files and answers navigations, never /api (whose answers may hold private data).
#[test]
fn the_page_installs_and_its_service_worker_never_keeps_the_api() {
    let (w, _code) = Web::start();
    let csp = |g: &Got| g.header("Content-Security-Policy").unwrap_or("").to_owned();

    let index = w.get("/");
    assert_eq!(index.status, 200);
    let html = index.text();
    for tag in [
        r#"rel="manifest" href="/manifest.webmanifest""#,
        r#"rel="apple-touch-icon""#,
        r#"name="apple-mobile-web-app-capable" content="yes""#,
        r#"name="mobile-web-app-capable" content="yes""#,
        r#"name="apple-mobile-web-app-title" content="Clio""#,
        r#"name="apple-mobile-web-app-status-bar-style""#,
        r#"name="theme-color""#,
        r#"src="/registerSW.js""#,
    ] {
        assert!(html.contains(tag), "{tag}: {html}");
    }

    let m = w.get("/manifest.webmanifest");
    assert_eq!(m.status, 200);
    assert_eq!(m.header("Content-Type"), Some("application/manifest+json"));
    assert!(csp(&m).contains("default-src 'self'"), "{}", m.head);
    let man = m.json();
    for (k, want) in [
        ("id", "/"),
        ("start_url", "/"),
        ("scope", "/"),
        ("display", "standalone"),
        ("name", "Clio"),
        ("short_name", "Clio"),
    ] {
        assert_eq!(man[k], want, "{k}: {man}");
    }
    for k in ["theme_color", "background_color"] {
        assert!(man[k].as_str().is_some_and(|c| c.starts_with('#')), "{k}");
    }
    let mut sizes = Vec::new();
    for icon in man["icons"].as_array().unwrap() {
        let got = w.get(icon["src"].as_str().unwrap());
        assert_eq!(got.status, 200, "{icon}");
        assert_eq!(got.header("Content-Type"), Some("image/png"), "{icon}");
        let (x, y) = png_size(&got.body);
        assert_eq!(icon["sizes"], format!("{x}x{y}"), "{icon}");
        sizes.push((x, icon["purpose"].as_str().unwrap_or("any").to_owned()));
    }
    for need in [(192, "any"), (512, "any"), (512, "maskable")] {
        assert!(
            sizes.iter().any(|(x, p)| (*x, p.as_str()) == need),
            "{need:?}: {sizes:?}"
        );
    }
    let apple = html
        .split(r#"rel="apple-touch-icon" href=""#)
        .nth(1)
        .and_then(|r| r.split('"').next())
        .unwrap();
    assert_eq!(w.get(apple).header("Content-Type"), Some("image/png"));

    let sw = w.get("/sw.js");
    assert_eq!(sw.status, 200);
    assert_eq!(
        sw.header("Content-Type"),
        Some("text/javascript; charset=utf-8")
    );
    // Asked again each time, so a new page reaches an installed one.
    assert_eq!(sw.header("Cache-Control"), Some("no-cache"));
    assert!(csp(&sw).contains("default-src 'self'"), "{}", sw.head);
    let js = sw.text();
    // What it precaches: the page's own files, none of the API's or the login's.
    let urls: Vec<&str> = js
        .split("url:\"")
        .skip(1)
        .filter_map(|r| r.split('"').next())
        .collect();
    assert!(urls.contains(&"index.html"), "{js}");
    for u in &urls {
        let u = u.trim_start_matches('/');
        assert!(!u.starts_with("api") && !u.starts_with("login"), "{u}");
        assert_eq!(w.get(&format!("/{u}")).status, 200, "{u}");
    }
    // One route only, the page's navigations, and never one under /api: no runtime cache.
    assert_eq!(js.matches("registerRoute(").count(), 1, "{js}");
    assert!(js.contains("NavigationRoute("), "{js}");
    assert!(js.contains(r"denylist:[/^\/api\//]"), "{js}");
    for cache in [
        "runtimeCaching",
        "CacheFirst",
        "NetworkFirst",
        "StaleWhileRevalidate",
        "/api",
    ] {
        assert!(
            !js.replace(r"/^\/api\//", "").contains(cache),
            "{cache}: {js}"
        );
    }
    let workbox = js
        .split("define([\"./")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .unwrap();
    let wb = w.get(&format!("/{workbox}.js"));
    assert_eq!(wb.status, 200, "{workbox}");
    assert_eq!(
        wb.header("Content-Type"),
        Some("text/javascript; charset=utf-8")
    );
}

/// A stand-in `tailscale`: Tailscale running as `box.tail0.ts.net`, port 8443 free; every call
/// is written to `calls` beside it.
const FAKE_TAILSCALE: &str = r#"#!/bin/sh
echo "$*" >> "$(dirname "$0")/calls"
case "$*" in
  "status --json --peers=false") echo '{"BackendState":"Running","Self":{"DNSName":"box.tail0.ts.net."}}' ;;
  "serve status --json") echo '{}' ;;
esac
"#;

// S-88: with Tailscale running, the page is served on the tailnet (8443 alone, never Funnel), its
// address is the tailnet's and answers its `Host` and `Origin`; and however `clio web` ends (from
// the page, a signal), it takes 8443 off the tailnet: a proxy left up would serve whatever binds
// the port next under the trusted name.
#[test]
fn on_the_tailnet_the_page_is_taken_off_however_it_ends() {
    use std::os::unix::fs::PermissionsExt;
    let fake = tempfile::tempdir().unwrap();
    let exe = fake.path().join("tailscale");
    std::fs::write(&exe, FAKE_TAILSCALE).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let calls = || std::fs::read_to_string(fake.path().join("calls")).unwrap_or_default();
    let off = |n: usize| {
        (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            calls().matches("serve --https=8443 off").count() == n
        })
    };

    let (mut w, code) = Web::start_on(PTY, &[], Some(fake.path()));
    let serve = format!("serve --bg --https=8443 http://127.0.0.1:{}", w.port);
    assert!(calls().lines().any(|l| l == serve), "{}", calls());
    let tailnet = "https://box.tail0.ts.net:8443";
    let host = ("Host", "box.tail0.ts.net:8443");
    let h = [
        host,
        ("Origin", tailnet),
        ("Content-Type", "application/json"),
    ];
    let body = json!({ "code": code }).to_string();
    let ok = call(w.port, "POST", "/api/login", &h, &body);
    assert_eq!(ok.status, 200, "{}", ok.text());
    let cookie = ok
        .header("Set-Cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let csrf = ok.json()["csrf"].as_str().unwrap().to_owned();
    let h = [
        host,
        ("Origin", tailnet),
        ("Content-Type", "application/json"),
        ("Cookie", cookie.as_str()),
        ("X-Clio-Web", csrf.as_str()),
    ];
    assert_eq!(call(w.port, "POST", "/api/shutdown", &h, "{}").status, 200);
    assert_eq!(w.child.wait().unwrap().code(), Some(0), "{}", w.seen);
    assert!(off(1), "{}", calls());

    // Stopped by a signal (the terminal closing, Ctrl-C, kill): taken off too.
    let (w, _code) = Web::start_on(PTY, &[], Some(fake.path()));
    let _ = Command::new("kill")
        .args(["-TERM", "--", &format!("-{}", w.child.id())])
        .status();
    assert!(off(2), "{}", calls());
    assert!(!calls().contains("funnel"), "{}", calls());
    assert!(
        calls()
            .lines()
            .all(|l| !l.starts_with("serve --") || l.contains("--https=8443")),
        "no other port: {}",
        calls()
    );
}
