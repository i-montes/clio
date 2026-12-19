//! The page's way in: the one-time code, the sessions and the checks every request passes.
//!
//! The model's `bash` can talk to 127.0.0.1 like any program, so listening there proves nothing:
//! each request has to show it comes from the person's browser. The code is printed at the
//! person's terminal and opened in their browser; it buys one session. A session is two secrets:
//! the cookie (`HttpOnly`, so no script reads it) and the CSRF key the page keeps in its own
//! storage and sends as `X-Clio-Web`. A browser sends 127.0.0.1's cookies to every port of it,
//! a server the model started among them; the page's storage stays with this exact origin, so a
//! cookie seen elsewhere is half a session and opens nothing.

use std::io::Read;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::super::home::Dirs;
use super::super::{Res, mkdir_private, now_ms, sha_hex, write_private};
use super::tailnet;

/// The session cookie's name.
pub(crate) const COOKIE: &str = "clio_web";
/// The header that carries the session's CSRF key.
pub(crate) const HEADER: &str = "X-Clio-Web";
/// How long a session lasts: an installed page does not ask to come in every time.
pub(crate) const SESSION_DAYS: i64 = 30;
const DAY_MS: i64 = 86_400_000;

/// 32 bytes from `/dev/urandom`, as hex (as `pi::session::random_token` makes its key).
pub(crate) fn random_hex() -> Res<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("could not make a random key: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// What a login with the code came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Login {
    /// The code, fresh and unused: a session opens.
    Ok,
    /// A wrong or old code before any valid use: refused, nothing else.
    Refused,
    /// The code was used already and someone tries again (with it or with another): whoever
    /// came first may not be the person.
    Alarm,
}

/// The one-time code of this `clio web`. Only its hash is kept; it is never written anywhere.
pub(crate) struct Code {
    hash: String,
    made: Instant,
    ttl: Duration,
    used: bool,
}

impl Code {
    /// A new code valid for `ttl`, and its value (for the terminal and the browser only).
    pub(crate) fn new(ttl: Duration) -> Res<(Self, String)> {
        let value = random_hex()?;
        let code = Self {
            hash: sha_hex(value.as_bytes()),
            made: Instant::now(),
            ttl,
            used: false,
        };
        Ok((code, value))
    }

    /// Valid once and for its time. Hashes are compared, so the comparison's time tells nothing
    /// about the code.
    pub(crate) fn take(&mut self, given: &str) -> Login {
        if self.used {
            return Login::Alarm;
        }
        if sha_hex(given.as_bytes()) != self.hash || self.made.elapsed() > self.ttl {
            return Login::Refused;
        }
        self.used = true;
        Login::Ok
    }
}

/// A session as the server keeps it: hashes only, never the cookie or the key.
#[derive(Debug, Serialize, Deserialize)]
struct Session {
    token: String,
    csrf: String,
    made_ms: i64,
}

/// `<data>/web/sessions.json` (0600 in a 0700 folder; Clio's data is out of the model's reach).
pub(crate) fn file(dirs: &Dirs) -> PathBuf {
    dirs.data.join("web/sessions.json")
}

/// The sessions still in their time. A file that cannot be read is no session (fails closed).
fn read(dirs: &Dirs) -> Vec<Session> {
    let now = now_ms();
    std::fs::read(file(dirs))
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<Session>>(&b).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|s| now - s.made_ms < SESSION_DAYS * DAY_MS)
        .collect()
}

fn write(dirs: &Dirs, sessions: &[Session]) -> Res<()> {
    let path = file(dirs);
    if let Some(dir) = path.parent() {
        mkdir_private(dir)?;
    }
    let text = serde_json::to_vec_pretty(sessions).map_err(|e| e.to_string())?;
    write_private(&path, &text)
}

/// A new session: its cookie and its CSRF key, each handed out once.
pub(crate) fn open(dirs: &Dirs) -> Res<(String, String)> {
    let (token, csrf) = (random_hex()?, random_hex()?);
    let mut all = read(dirs);
    all.push(Session {
        token: sha_hex(token.as_bytes()),
        csrf: sha_hex(csrf.as_bytes()),
        made_ms: now_ms(),
    });
    write(dirs, &all)?;
    Ok((token, csrf))
}

/// Every session closed (`clio web --logout`, and the alarm).
pub(crate) fn clear(dirs: &Dirs) -> Res<()> {
    write(dirs, &[])
}

/// One of `tokens` (every `clio_web` cookie the browser sent) and `csrf` are the same live
/// session's.
pub(crate) fn valid(dirs: &Dirs, tokens: &[&str], csrf: &str) -> bool {
    let csrf = sha_hex(csrf.as_bytes());
    let tokens: Vec<String> = tokens.iter().map(|t| sha_hex(t.as_bytes())).collect();
    read(dirs)
        .iter()
        .any(|s| s.csrf == csrf && tokens.contains(&s.token))
}

/// The `Set-Cookie` of a new session.
pub(crate) fn set_cookie(token: &str) -> String {
    format!(
        "{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        SESSION_DAYS * DAY_MS / 1000
    )
}

/// Every `clio_web` value of a `Cookie` header.
pub(crate) fn cookies(header: &str) -> Vec<&str> {
    header
        .split(';')
        .filter_map(|c| c.trim().split_once('='))
        .filter(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v)
        .collect()
}

/// The page's own address, exactly: anything else is another name for this machine (DNS
/// rebinding) or another page.
pub(crate) fn origin(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// `Host` is this server's address and nothing else: 127.0.0.1's, or the tailnet's when the page
/// is served there (`tailscale serve` passes the browser's `Host` on as it came).
pub(crate) fn host_ok(host: Option<&str>, port: u16, tailnet: Option<&str>) -> bool {
    host == Some(format!("127.0.0.1:{port}").as_str())
        || tailnet.is_some_and(|dns| host == Some(format!("{dns}:{}", tailnet::PORT).as_str()))
}

/// A request that changes something: from the page itself (`Origin`, 127.0.0.1's or the
/// tailnet's), as JSON (which no plain form can send).
pub(crate) fn write_ok(
    origin: Option<&str>,
    content_type: Option<&str>,
    port: u16,
    tailnet: Option<&str>,
) -> bool {
    let json = content_type.is_some_and(|c| {
        c.split(';')
            .next()
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"))
    });
    json && (origin == Some(self::origin(port).as_str())
        || tailnet.is_some_and(|dns| origin == Some(tailnet::origin(dns).as_str())))
}
