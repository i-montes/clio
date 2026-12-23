#![allow(clippy::unwrap_used)]
//! `clio web` end to end, with the real binary and no network: a temporary HOME, `clio web` in a
//! pseudo-terminal (it opens only at a terminal), a stand-in service manager that runs the page's
//! service as the real one would, and plain HTTP from here. The address it prints lets the test
//! in; then the state, a setting, a fake approval, the files that make it an installable app, the
//! page's own button, which keeps the page off until the next one, and the second use of the
//! code, which does not; on the tailnet, its owner comes in with no code.
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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

/// The person's terminal as its input, its output a pipe (this program's own).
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
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    exchange(s, &format!("127.0.0.1:{port}"), method, path, headers, body)
}

/// `call` through the page's tailnet socket, as `tailscale serve` speaks to it (`Host` is
/// `localhost`).
fn call_sock(sock: &Path, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Got {
    let s = std::os::unix::net::UnixStream::connect(sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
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

/// A service manager for the tests (`CLIO_TEST_SYSTEM`), as `systemctl --user` or `launchctl`:
/// it writes what it was asked to `calls` beside it, and runs the page's service as the real one
/// would: the command of the unit (or the agent's program) in the background, its output to
/// `out`, its pid in `pid`; `is-active` (and the doctor's `print`) answers whether it runs.
const FAKE_MANAGER: &str = r#"#!/bin/sh
D="$(dirname "$0")"
echo "$*" >> "$D/calls"
[ "$1" = --user ] && shift
alive() { [ -f "$D/pid" ] && kill -0 "$(cat "$D/pid")" 2>/dev/null; }
stop() {
  if alive; then kill "$(cat "$D/pid")"; while alive; do sleep 0.05; done; fi
  rm -f "$D/pid"
}
start() {
  unit="$HOME/.config/systemd/user/clio-web.service"
  if [ -f "$unit" ]; then
    cmd="$(sed -n 's/^ExecStart=//p' "$unit")"
  else
    agent="$HOME/Library/LaunchAgents/com.clio.web.plist"
    cmd="$(sed -n '/<array>/,/<\/array>/s|.*<string>\(.*\)</string>.*|\1|p' "$agent" | tr '\n' ' ')"
  fi
  $cmd </dev/null >>"$D/out" 2>&1 &
  echo $! > "$D/pid"
}
case "$1" in
  restart) stop; start ;;
  bootstrap) start ;;
  bootout) stop ;;
  is-active) alive ;;
  print) case "$2" in */com.clio.web) alive && echo "state = running" ;; esac ;;
esac
exit 0
"#;

/// The page's service as `clio web` left it, in a fresh install.
struct Web {
    tmp: tempfile::TempDir,
    port: u16,
    /// The tests' system: the service manager, its `calls`, `out` and `pid`.
    sys: PathBuf,
    /// A stand-in `tailscale`'s folder, first in `PATH`.
    tailscale: Option<PathBuf>,
    /// What the last `clio web` printed.
    seen: String,
}

impl Drop for Web {
    fn drop(&mut self) {
        let _ = self.command(CLIO).args(["vault", "stop"]).output();
        if let Some(pid) = self.pid() {
            let _ = Command::new("kill").args(["-KILL", &pid]).status();
        }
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
        .env_remove("SSH_CONNECTION")
        .env_remove("SSH_TTY")
        .env_remove("OPENCODE_API_KEY")
        .env_remove("CLAUDE_CODE_OAUTH_TOKEN");
}

/// A free port for a page that starts later, and the next one, its fallback for the tailnet. Never
/// ones the system gives to connections (from 32768 on Linux, 49152 on macOS): another test's
/// could take them before the page does.
fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let from = 20_000 + (std::process::id() % 600) as u16 * 20;
    let free = |p: u16| TcpListener::bind(("127.0.0.1", p)).is_ok();
    std::iter::repeat_with(|| from + NEXT.fetch_add(2, Ordering::Relaxed))
        .find(|p| free(*p) && free(p + 1))
        .unwrap()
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

    /// A fresh install, its page on a free port, and `clio web --no-browser` run at a terminal;
    /// with the code it printed.
    fn start() -> (Self, String) {
        Self::start_on(None)
    }

    /// `start`; with `tailscale`, the folder of a stand-in `tailscale` put first in `PATH` and the
    /// tailnet on (off otherwise: no test runs the real one).
    fn start_on(tailscale: Option<&Path>) -> (Self, String) {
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
        let port = free_port();
        let cfg_path = home.join(".config/clio/config.json");
        let mut cfg: Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
        cfg["web"] = json!({"port": port, "tailnet": tailscale.is_some()});
        std::fs::write(&cfg_path, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();
        let sys = tmp.path().join("sys");
        std::fs::create_dir_all(&sys).unwrap();
        if tailscale.is_some() {
            fake_proc(&sys);
        }
        let manager = sys.join(if cfg!(target_os = "macos") {
            "launchctl"
        } else {
            "systemctl"
        });
        std::fs::write(&manager, FAKE_MANAGER).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&manager, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut w = Self {
            tmp,
            port,
            sys,
            tailscale: tailscale.map(Path::to_path_buf),
            seen: String::new(),
        };
        let code = w.web();
        (w, code)
    }

    /// A command of the person's, with this home, the tests' system and the stand-in tailscale.
    fn command(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        env(&mut c, &self.home(), &self.tmp.path().join("run"));
        c.env("CLIO_TEST_SYSTEM", &self.sys)
            .env("CLIO_VAULT_BIN", self.tmp.path().join("clio-vault"))
            .current_dir(self.tmp.path());
        if let Some(dir) = &self.tailscale {
            let path = std::env::var("PATH").unwrap_or_default();
            c.env("PATH", format!("{}:{path}", dir.display()));
        }
        c
    }

    /// `clio web --no-browser` at a terminal: what it printed, and the code of its address
    /// (127.0.0.1 and this port; on the tailnet its address alone, with no code: "").
    fn web(&mut self) -> String {
        let o = self
            .command("python3")
            .args(["-I", "-c", PTY, CLIO, "web", "--no-browser"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        self.seen = String::from_utf8_lossy(&o.stdout).replace('\r', "");
        assert!(
            o.status.success(),
            "{}\nthe page said: {}",
            self.seen,
            std::fs::read_to_string(self.sys.join("out")).unwrap_or_default()
        );
        if self.tailscale.is_some() {
            assert!(
                self.seen.contains("\n  https://box.tail0.ts.net:8443\n")
                    && !self.seen.contains("login#"),
                "{}",
                self.seen
            );
            return String::new();
        }
        let origin = format!("http://127.0.0.1:{}", self.port);
        let line = self
            .seen
            .lines()
            .find(|l| l.contains("/login#"))
            .unwrap_or_else(|| panic!("no address: {}", self.seen));
        let code = line.split_once("/login#").unwrap().1.trim().to_owned();
        assert_eq!(
            line.trim(),
            format!("{origin}/login#{code}"),
            "the address is 127.0.0.1 and this port, or the tailnet's"
        );
        code
    }

    /// The page's service, while it runs.
    fn pid(&self) -> Option<String> {
        let pid = std::fs::read_to_string(self.sys.join("pid")).ok()?;
        let pid = pid.trim().to_owned();
        let alive = Command::new("kill")
            .args(["-0", &pid])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        alive.then_some(pid)
    }

    /// The page's service ended by itself (within 30 s), and nothing listens on its port.
    fn ended(&self) -> bool {
        let gone = (0..600).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            self.pid().is_none()
        });
        gone && (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            TcpStream::connect(("127.0.0.1", self.port)).is_err()
        })
    }

    /// What the page's service wrote (its log).
    fn out(&self) -> String {
        std::fs::read_to_string(self.sys.join("out")).unwrap_or_default()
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

// The whole way in and through, with the binary as the person runs it: `clio web` sets the page's
// service up and starts it, and is done; the page goes on without it. The printed address's code
// buys a session (cookie and key), the session reads the state, changes a setting and approves
// exactly what it was shown, and the code's second use makes it void and closes the code's
// sessions, while the page goes on. (S-88)
#[test]
fn the_page_end_to_end_with_the_real_binary() {
    let (mut w, code) = Web::start();
    assert!(w.pid().is_some(), "the service runs: {}", w.seen);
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

    // The code a second time: void, the code's sessions closed, the log says so, and the page
    // goes on.
    let again = login(&w, &code);
    assert_eq!(again.status, 403, "{}", again.text());
    assert_eq!(s.get(&w, "/api/state").status, 401);
    let sessions = std::fs::read_to_string(w.data().join("web/sessions.json")).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&sessions).unwrap(),
        json!([]),
        "{sessions}"
    );
    assert_eq!(login(&w, &code).status, 403, "void");
    assert!(w.pid().is_some() && w.get("/").status == 200, "it goes on");
    assert!(!w.data().join("web/off").exists());
    assert!(w.out().contains("alarm"), "{}", w.out());
    assert!(!w.out().contains(&code), "the code is in no log");

    // The person's next `clio web` gives a new code.
    let code = w.web();
    assert_eq!(login(&w, &code).status, 200);
}

// S-72: `clio web` opens only at the person's terminal, input and output: without it (a model's
// command, a pipe) it is refused and no code is made or shown. Its page runs apart from it, as
// the person's service; the page's own button turns it off, and it stays off (it ends well, so
// the service manager does not start it again, nor at boot) until the next `clio web`.
#[test]
fn the_page_runs_apart_and_its_button_keeps_it_off_until_the_next_web() {
    let (mut w, code) = Web::start();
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
    assert!(w.ended(), "{}", w.out());
    assert_eq!(
        std::fs::read_to_string(w.data().join("web/off")).unwrap(),
        "asked"
    );
    // At boot the service starts, finds it kept off and ends well, serving nothing.
    let o = w.command(CLIO).args(["web", "--serve"]).output().unwrap();
    assert!(o.status.success(), "{o:?}");
    assert!(TcpStream::connect(("127.0.0.1", w.port)).is_err());

    let code = w.web();
    assert!(!w.seen.contains("had stopped"), "{}", w.seen);
    assert!(w.pid().is_some());
    let s = login(&w, &code);
    assert_eq!(s.status, 200, "{}", s.text());
    let calls = std::fs::read_to_string(w.sys.join("calls")).unwrap();
    assert!(!calls.contains("sudo"), "{calls}");

    // Without the person's terminal: refused, and no code made.
    let before = std::fs::read(w.data().join("web/code.json")).unwrap();
    for (driver, stdin) in [(None, Stdio::null()), (Some(CHAT), Stdio::null())] {
        let mut c = match driver {
            Some(d) => {
                let mut c = w.command("python3");
                c.args(["-I", "-c", d, CLIO]);
                c
            }
            None => w.command(CLIO),
        };
        let o = c
            .args(["web", "--no-browser"])
            .stdin(stdin)
            .output()
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        assert!(!o.status.success(), "{said}");
        assert!(said.contains("opens only at a terminal"), "{said}");
        assert!(!said.contains("login#"), "{said}");
    }
    assert_eq!(
        std::fs::read(w.data().join("web/code.json")).unwrap(),
        before
    );
}

// S-72: a program that took the page's port (the model's bash can bind 127.0.0.1) is never shown
// the code: `clio web` asks the page there to prove it is Clio's own, and it cannot.
#[test]
fn a_program_on_the_port_is_never_shown_the_code() {
    let (mut w, _code) = Web::start();
    let pid = w.pid().unwrap();
    let _ = Command::new("kill").args(["-KILL", &pid]).status();
    assert!(w.ended());
    let taken = TcpListener::bind(("127.0.0.1", w.port)).unwrap();
    std::thread::spawn(move || {
        for s in taken.incoming() {
            let Ok(mut s) = s else { break };
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let body = format!(r#"{{"proof":"{}","tailnet":null}}"#, "0".repeat(64));
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let o = w
        .command("python3")
        .args(["-I", "-c", PTY, CLIO, "web", "--no-browser"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&o.stdout);
    assert!(!o.status.success(), "{said}");
    assert!(said.contains("did not start"), "{said}");
    assert!(!said.contains("login#"), "{said}");
    w.seen.clear();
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
        // The memory's map is big: it comes when it is opened, not on the first visit.
        assert!(!u.contains("memory-") && !u.contains("worker-"), "{u}");
    }
    // An update takes over at once: else a reload gives the page of before, whose map is gone.
    assert!(js.contains("self.skipWaiting()"), "{js}");
    assert!(!js.contains("SKIP_WAITING"), "{js}");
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

/// A stand-in `tailscale`: Tailscale running as `box.tail0.ts.net`, port 8443 free until served
/// (what it serves is kept in `serving`); every call is written to `calls` beside it. As the real
/// one (1.104) on Linux, it serves a Unix socket for root alone.
const FAKE_TAILSCALE: &str = r#"#!/bin/sh
D="$(dirname "$0")"
echo "$*" >> "$D/calls"
case "$*" in
  "status --json --peers=false") echo '{"BackendState":"Running","Self":{"DNSName":"box.tail0.ts.net.","TailscaleIPs":["100.80.0.1","fd7a:115c:a1e0::7"],"UserID":7},"User":{"7":{"LoginName":"owner@example.com"}}}' ;;
  "serve status --json") cat "$D/serving" 2>/dev/null || echo '{}' ;;
  "serve --bg --https=8443 "*)
    # The last argument, the target (not `${*##* }`: bash, macOS's sh, strips each argument).
    for a in "$@"; do target="$a"; done
    case "$target" in unix:*)
      if [ "$(uname)" = Linux ] && [ "$(id -u)" != 0 ]; then
        echo "sending serve config: 401 Unauthorized: must be root, or be an operator and able to run 'sudo tailscale' to serve a path or Unix socket" >&2
        exit 1
      fi ;;
    esac
    printf '{"TCP":{"8443":{"HTTPS":true}},"Web":{"box.tail0.ts.net:8443":{"Handlers":{"/":{"Proxy":"%s"}}}}}' "$target" > "$D/serving" ;;
  "serve --https=8443 off") rm -f "$D/serving" ;;
esac
"#;

/// `tailscaled`'s uid in the tests' `/proc` (`<sys>/proc`, read by a debug build only).
const TAILSCALED_UID: u32 = 4_000_000_001;

/// The tests' `/proc` with `tailscaled` running as `TAILSCALED_UID`.
fn fake_proc(sys: &Path) {
    let p = sys.join("proc/1253");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::create_dir_all(sys.join("proc/net")).unwrap();
    std::fs::write(p.join("comm"), "tailscaled\n").unwrap();
    let u = TAILSCALED_UID;
    std::fs::write(
        p.join("status"),
        format!("Name:\ttailscaled\nUid:\t{u}\t{u}\t{u}\t{u}\n"),
    )
    .unwrap();
}

/// `call` to the page's fallback port (its port + 1) as `tailscale serve` sends it, on a
/// connection that the tests' `/proc/net/tcp` says `uid` opened (none: not there at all).
fn call_fallback(
    w: &Web,
    uid: Option<u32>,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Got {
    let s = TcpStream::connect(("127.0.0.1", w.port + 1)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let hex = |a: std::net::SocketAddr| match a.ip() {
        std::net::IpAddr::V4(ip) => {
            format!("{:08X}:{:04X}", u32::from_ne_bytes(ip.octets()), a.port())
        }
        std::net::IpAddr::V6(_) => unreachable!("127.0.0.1"),
    };
    let row = uid.map_or_else(String::new, |u| {
        format!(
            "   0: {} {} 01 00000000:00000000 00:00000000 00000000 {u:>5}        0 1 1 0 20 4 30 10 -1\n",
            hex(s.local_addr().unwrap()),
            hex(s.peer_addr().unwrap())
        )
    });
    let head = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n";
    std::fs::write(w.sys.join("proc/net/tcp"), format!("{head}{row}")).unwrap();
    exchange(s, "box.tail0.ts.net:8443", method, path, headers, body)
}

// S-88: with Tailscale running, the page's service serves it on the tailnet too (8443 alone,
// never Funnel): to its own socket, or, when Tailscale serves a socket for root alone (Linux, as
// here), to its fallback port, where only `tailscaled`'s connections take its word. `clio web`
// prints that address with no code, and the machine's owner comes in there with no code; an 8443
// that an older `clio` pointed at the page's port is moved; and however the service ends (from
// the page, a signal), it takes 8443 off the tailnet. The doctor says where it runs and how one
// comes in, with no code, or why Tailscale did not take it.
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

    let (mut w, _) = Web::start_on(Some(fake.path()));
    let sock = w.data().join("web/tailnet.sock");
    let to_sock = format!("serve --bg --https=8443 unix:{}", sock.display());
    let to_tcp = format!("serve --bg --https=8443 http://127.0.0.1:{}", w.port + 1);
    // The socket first; the fallback when Tailscale refuses it.
    assert!(calls().lines().any(|l| l == to_sock), "{}", calls());
    let fallback = calls().lines().any(|l| l == to_tcp);
    assert_eq!(fallback, cfg!(target_os = "linux"), "{}", calls());
    let serve = if fallback { &to_tcp } else { &to_sock };
    // In through the way the tailnet comes, from `tailscaled`.
    let enter = |method: &str, path: &str, h: &[(&str, &str)], body: &str| {
        if fallback {
            call_fallback(&w, Some(TAILSCALED_UID), method, path, h, body)
        } else {
            call_sock(&sock, method, path, h, body)
        }
    };
    let o = w.command(CLIO).arg("doctor").output().unwrap();
    let doctor = String::from_utf8_lossy(&o.stdout);
    assert!(
        doctor.contains(&format!(
            "the page runs as a service at http://127.0.0.1:{} (you come in with the code of /web) and on your tailnet, https://box.tail0.ts.net:8443 (you come in with your Tailscale account)",
            w.port
        )),
        "{doctor}"
    );
    assert!(!doctor.contains("login#") && !doctor.contains("owner@example.com"));
    let tailnet = "https://box.tail0.ts.net:8443";
    let mut h = vec![
        ("X-Forwarded-Host", "box.tail0.ts.net:8443"),
        ("Tailscale-User-Login", "owner@example.com"),
        ("Origin", tailnet),
        ("Content-Type", "application/json"),
    ];
    if fallback {
        // A connection of this user's (the page's), or one `/proc` does not know: the header
        // is anyone's there.
        for uid in [Some(rustix::process::getuid().as_raw()), None] {
            let no = call_fallback(&w, uid, "POST", "/api/login", &h, "{}");
            assert_eq!(no.status, 403, "{uid:?}");
        }
    }
    // A program of this machine at its own tailnet address (Tailscale names it as the owner):
    // nothing, nor with another address of its own put in front; nor with no client at all.
    let mut me = h.clone();
    me.push(("X-Forwarded-For", "100.64.0.2, 100.80.0.1"));
    assert_eq!(enter("POST", "/api/login", &me, "{}").status, 403);
    assert_eq!(enter("POST", "/api/login", &h, "{}").status, 403);
    // The owner on another device of the tailnet.
    h.push(("X-Forwarded-For", "100.64.0.2"));
    let ok = enter("POST", "/api/login", &h, "{}");
    assert_eq!(ok.status, 200, "{}", ok.text());
    let cookie = ok
        .header("Set-Cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let csrf = ok.json()["csrf"].as_str().unwrap().to_owned();
    h.extend([("Cookie", cookie.as_str()), ("X-Clio-Web", csrf.as_str())]);
    assert_eq!(enter("POST", "/api/shutdown", &h, "{}").status, 200);
    assert!(w.ended(), "{}", w.out());
    assert!(off(1), "{}", calls());
    assert!(!sock.exists(), "the socket goes with the page");
    assert!(!w.out().contains("owner@example.com"), "{}", w.out());

    // An older `clio` left 8443 pointed at the page's port: moved to the page's way in.
    std::fs::write(
        fake.path().join("serving"),
        format!(
            r#"{{"TCP":{{"8443":{{"HTTPS":true}}}},"Web":{{"box.tail0.ts.net:8443":{{"Handlers":{{"/":{{"Proxy":"http://127.0.0.1:{}"}}}}}}}}}}"#,
            w.port
        ),
    )
    .unwrap();
    w.web();
    assert!(off(2), "{}", calls());
    assert_eq!(calls().lines().last(), Some(serve.as_str()), "{}", calls());

    // Stopped by a signal (the service manager's stop, a shutdown): taken off too.
    let pid = w.pid().unwrap();
    let _ = Command::new("kill").args(["-TERM", &pid]).status();
    assert!(w.ended(), "{}", w.out());
    assert!(off(3), "{}", calls());
    assert!(!calls().contains("funnel"), "{}", calls());
    assert!(
        calls()
            .lines()
            .all(|l| !l.starts_with("serve --") || l.contains("--https=8443")),
        "no other port: {}",
        calls()
    );
    if !fallback {
        return;
    }

    // No `tailscaled` to tell apart: Tailscale's refusal and why there is no fallback, once in
    // the log and in the doctor; the page is on 127.0.0.1 alone, with the code.
    std::fs::remove_dir_all(w.sys.join("proc/1253")).unwrap();
    let o = w
        .command("python3")
        .args(["-I", "-c", PTY, CLIO, "web", "--no-browser"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&o.stdout);
    assert!(said.contains("/login#"), "{said}");
    let refused = "must be root";
    let once = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        w.out().contains("no tailscaled process found")
    });
    assert!(once, "{}", w.out());
    let o = w.command(CLIO).arg("doctor").output().unwrap();
    let doctor = String::from_utf8_lossy(&o.stdout);
    assert!(
        doctor.contains("but not on your tailnet")
            && doctor.contains(refused)
            && doctor.contains("no tailscaled process found"),
        "{doctor}"
    );
    assert_eq!(
        w.out().matches("no tailscaled process found").count(),
        1,
        "{}",
        w.out()
    );
    assert_eq!(calls().matches(&to_tcp).count(), 2, "{}", calls());
}

/// The `clio-vault` binary (another package): next to this test's executable, built if missing.
fn vault_bin() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let profile = exe.parent().unwrap().parent().unwrap();
    let mut c = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    c.args(["build", "-q", "-p", "clio-vault", "--bin", "clio-vault"]);
    if profile.file_name().is_some_and(|n| n == "release") {
        c.arg("--release");
    }
    assert!(c.status().unwrap().success(), "cannot build clio-vault");
    profile.join("clio-vault")
}

// S-88: the vault, a real one, restarted from the page. No vault: none is made. A wrong
// passphrase leaves the server as it was, open and with its pid; the right one changes it for the
// installed program with every secret kept. The page and the doctor say when the server runs an
// earlier program (Linux tells). One that dies is said to be stopped, though the page, which
// started it, lives on; and a server another process just started is opened, never stopped.
#[test]
fn the_vault_restarts_from_the_page_only_with_its_passphrase() {
    const PASS: &str = "correct horse battery staple";
    let linux = cfg!(target_os = "linux");
    let (w, code) = Web::start();
    let built = std::fs::read(vault_bin()).unwrap();
    // Two builds of the same size. macOS, which tells no build apart, runs no edited binary.
    let install = |build: &[u8; 1]| {
        let new = w.tmp.path().join("clio-vault.new");
        let mut bytes = built.clone();
        bytes.extend_from_slice(if linux { build } else { &[] });
        std::fs::write(&new, bytes).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&new, w.tmp.path().join("clio-vault")).unwrap();
    };
    install(b"1");
    let ok = login(&w, &code);
    let cookie = ok.header("Set-Cookie").unwrap().split(';').next().unwrap();
    let s = Session {
        cookie: cookie.to_owned(),
        csrf: ok.json()["csrf"].as_str().unwrap().to_owned(),
    };
    let post = |verb: &str, body: Value| s.send(&w, "POST", &format!("/api/vault/{verb}"), &body);
    let restart = |pass: &str| post("restart", json!({ "passphrase": pass }));
    let vault = || s.get(&w, "/api/vault").json();
    let run = w.tmp.path().join("run/clio");
    let pid = || std::fs::read_to_string(run.join("vault.pid")).unwrap_or_default();

    let none = restart(PASS);
    assert_eq!(none.status, 422, "{}", none.text());
    assert!(!w.data().join("vault.bin").exists(), "none was made");

    let r = post("open", json!({ "passphrase": PASS }));
    assert_eq!(r.status, 200, "{}", r.text());
    let secret = json!({"name": "github", "dest": "http_fetch:api.github.com",
        "value": "ghp_ValueOfTheSecret0123456789"});
    assert_eq!(post("put", secret).status, 200);
    let (first, was) = (pid(), vault());
    assert_eq!(was["state"], "open");
    assert_eq!(was["outdated"], false);

    install(b"2");
    assert_eq!(vault()["outdated"], linux);
    assert_eq!(s.get(&w, "/api/state").json()["vault_outdated"], linux);
    let doctor = w.command(CLIO).arg("doctor").output().unwrap();
    let doctor = String::from_utf8_lossy(&doctor.stdout).into_owned();
    assert_eq!(
        doctor.contains("runs an earlier program"),
        linux,
        "{doctor}"
    );

    let wrong = restart("not the one at all");
    assert_eq!(wrong.status, 422, "{}", wrong.text());
    assert!(
        wrong.text().contains("wrong passphrase"),
        "{}",
        wrong.text()
    );
    assert_eq!(pid(), first, "the same server");
    assert_eq!(vault()["secrets"], was["secrets"], "still open");

    let r = restart(PASS);
    assert_eq!(r.status, 200, "{}", r.text());
    let kill = |sig: &str, pid: &str| {
        let o = Command::new("kill").args([sig, pid]).output().unwrap();
        o.status.success()
    };
    let second = pid();
    assert!(!kill("-0", &first) && kill("-0", &second));
    let now = vault();
    assert_eq!(now["state"], "open");
    assert_eq!(now["secrets"], was["secrets"], "every secret kept");
    assert_eq!(now["outdated"], false);

    assert!(kill("-KILL", &second));
    let stopped = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        vault()["state"] == "stopped"
    });
    assert!(stopped, "{}", vault());
    assert_eq!(restart(PASS).status, 200, "a stopped one is opened");
    let third = pid();

    // While a restart waits its turn, another process (this one) changes the server.
    let lock = std::fs::File::create(run.join("vault-start.lock")).unwrap();
    assert!(clio_toolhost::locks::try_lock(
        &lock,
        false,
        Duration::from_secs(5)
    ));
    let mut other = std::thread::scope(|t| {
        let waits = t.spawn(|| restart(PASS));
        std::thread::sleep(Duration::from_secs(1));
        assert!(kill("-KILL", &third));
        // Gone, not only told to go: until then it may still take the connection meant for the other.
        while kill("-0", &third) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let person = run.join("vault-person.sock");
        let other = Command::new(w.tmp.path().join("clio-vault"))
            .arg("serve")
            .arg("--vault")
            .arg(w.data().join("vault.bin"))
            .arg("--gateway-sock")
            .arg(run.join("vault-gateway.sock"))
            .arg("--person-sock")
            .arg(&person)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        while std::os::unix::net::UnixStream::connect(&person).is_err() {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::write(run.join("vault.pid"), other.id().to_string()).unwrap();
        drop(lock);
        let r = waits.join().unwrap();
        assert_eq!(r.status, 200, "{}", r.text());
        other
    });
    assert_eq!(pid(), other.id().to_string());
    assert!(other.try_wait().unwrap().is_none(), "left alone");
    assert_eq!(vault()["secrets"], was["secrets"], "and opened");
    let _ = other.kill();
    let _ = other.wait();
    assert!(!w.out().contains(PASS) && !w.out().contains("not the one at all"));
}
