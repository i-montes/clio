//! `clio web`: Clio's page, served on 127.0.0.1 while the command runs, in the foreground, and on
//! the machine's tailnet when Tailscale runs there (`tailnet`). It stops with Ctrl-C, from the
//! page, or after `web.idle_minutes` without a request.
//!
//! The model's `bash` reaches 127.0.0.1 too, so the address protects nothing: every request
//! proves it is the person's (`auth`): `Host` is exactly this server's, a session (cookie and
//! CSRF key) for all of `/api` but the login, and `Origin` and a JSON body for what changes
//! something. No CORS header is ever sent.

mod api;
mod assets;
mod auth;
mod config;
mod memory;
mod parts;
mod status;
mod tailnet;

pub(crate) use tailnet::tailscale;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_config;
#[cfg(test)]
mod tests_parts;
#[cfg(test)]
mod tests_status;

use std::io::{BufRead, IsTerminal, Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response};

use super::doctor::{self, Report};
use super::home::{Config, Dirs};
use super::tui::sanitize;
use super::{Args, Res, mcp_login, words};
use crate::tr;
use clio_brain::memory_daemon;
use clio_brain::memory_link::EmbedModel;

/// How long the code of the address opened in the browser is good for.
const CODE_TTL: Duration = Duration::from_secs(120);
/// The most a request may send.
const MAX_BODY: usize = 1 << 20;

/// What every answer carries. No script or style but the page's own files: the page has none
/// inline.
const SECURITY: [(&str, &str); 3] = [
    (
        "Content-Security-Policy",
        "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
    ),
    ("X-Content-Type-Options", "nosniff"),
    ("Referrer-Policy", "no-referrer"),
];

pub fn run(dirs: &Dirs, args: Vec<String>) -> Res<i32> {
    let mut args = Args::new(args);
    let (logout, no_browser) = (args.flag("--logout"), args.flag("--no-browser"));
    // Started by the chat's `/web` (`from_chat`): its output is the chat's, which shows the
    // address on the person's screen only.
    let chat = args.flag("--chat");
    if !args.rest()?.is_empty() {
        return Err(words::pick(
            "uso: clio web [--logout] [--no-browser]",
            "usage: clio web [--logout] [--no-browser]",
        )
        .into());
    }
    // The person's own command (S-72): its output holds the way in. From the chat, the input is
    // still the person's terminal.
    if !(std::io::stdin().is_terminal() && (chat || std::io::stdout().is_terminal())) {
        return Err(tr!(
            "clio web se abre solo en una terminal, como comando tuyo",
            "clio web opens only at a terminal, as your own command"
        ));
    }
    if logout {
        auth::clear(dirs)?;
        println!(
            "{}",
            tr!(
                "cerradas todas las sesiones de la página",
                "every session of the page is closed"
            )
        );
        return Ok(0);
    }
    let cfg = Config::load(dirs)?.web;
    let listener = listen(cfg.port)?;
    let (dns, taken) = match cfg
        .tailnet
        .then(|| tailnet::up(tailnet::tailscale, cfg.port))
    {
        Some(Ok(dns)) => (dns, None),
        Some(Err(why)) => (None, Some(why)),
        None => (None, None),
    };
    // Left up after clio web dies, the proxy would serve whatever binds the port next (the
    // model's bash) under the tailnet origin, where the page's CSRF key lives and its cookie goes.
    let _down = dns.as_ref().map(|_| Down(tailnet::tailscale));
    let stop = Arc::new(AtomicBool::new(false));
    if dns.is_some() {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        for s in [SIGINT, SIGTERM, SIGHUP] {
            let _ = signal_hook::flag::register(s, stop.clone());
        }
    }
    let (code, secret) = auth::Code::new(CODE_TTL)?;
    let shown = dns
        .as_deref()
        .map_or_else(|| auth::origin(cfg.port), tailnet::origin);
    let url = format!("{shown}/login#{secret}");
    if chat {
        println!("{url}");
    } else {
        println!(
            "{}\n  {url}\n{}",
            tr!(
                "La página de Clio, en tu navegador:",
                "Clio's page, in your browser:"
            ),
            tr!(
                "La dirección sirve una vez y durante 2 minutos. Se apaga con Ctrl-C, desde la página o tras {} min sin uso.",
                "The address works once and for 2 minutes. It stops with Ctrl-C, from the page, or after {} min unused.",
                cfg.idle_minutes
            )
        );
    }
    // After the address: from the chat, a later line is a note on the person's screen.
    if let Some(why) = taken {
        println!("{why}");
    }
    if !no_browser {
        mcp_login::open_browser(&url);
    }
    let opts = Opts {
        port: cfg.port,
        idle: Duration::from_secs(cfg.idle_minutes * 60),
        doctor: |d| doctor::collect_with(d, false),
        // The chat shows no request log: it outlives what reads it.
        log: if chat { |_| {} } else { |l| println!("{l}") },
        model: |d| memory_daemon::shared(&d.data, EmbedModel::of_home(&d.home)),
        tailnet: dns,
        stop,
    };
    // From the chat nobody may read these any more (it closed): a write that fails is no panic.
    let say = |line: String| {
        let _ = writeln!(std::io::stdout(), "{line}");
    };
    match serve(listener, dirs.clone(), &opts, code)? {
        Stop::Idle => say(tr!(
            "clio web se apagó: {} min sin uso",
            "clio web stopped: {} min unused",
            cfg.idle_minutes
        )),
        Stop::Asked => say(tr!(
            "clio web se apagó desde la página",
            "clio web stopped from the page"
        )),
        Stop::Alarm => {
            let _ = writeln!(
                std::io::stderr(),
                "{}",
                tr!(
                    "clio web: el código de entrada se usó por segunda vez (o llegó otro tras el válido). Se cerraron todas las sesiones y la página se apagó. Si no lo abriste tú dos veces, algo en esta máquina leyó el código.",
                    "clio web: the entry code was used a second time (or another came after the valid one). Every session is closed and the page stopped. If you did not open it twice, something on this machine read the code."
                )
            );
            return Ok(1);
        }
        Stop::Signal => return Ok(130),
    }
    Ok(0)
}

/// Takes the page off the tailnet when `clio web` ends, however it ends.
struct Down(tailnet::Run);

impl Drop for Down {
    fn drop(&mut self) {
        tailnet::down(self.0);
    }
}

/// `/web` in the chat: `clio web --chat` (`exe`) as a process of its own, so the chat goes on and
/// the page outlives it; it opens the browser itself unless `remote` (an SSH session, or no
/// desktop here). What comes back is for the chat's notes, the person's screen and nothing else:
/// the address with its one-time code never reaches the model, the session or a log. Its later
/// lines (it stopped, or the code was used twice) go to `note`. When the port is taken, it says
/// where the page already is, with no code.
pub(crate) fn from_chat(
    dirs: &Dirs,
    exe: &std::path::Path,
    remote: bool,
    note: Box<dyn Fn(String) + Send>,
    ts: tailnet::Run,
) -> Res<String> {
    let cfg = Config::load(dirs)?.web;
    let (port, idle) = (cfg.port, cfg.idle_minutes);
    let origin = auth::origin(port);
    let tunnel = tr!(
        "Desde otra máquina, en la tuya: ssh -L {port}:127.0.0.1:{port} <esta máquina>, y abre la dirección allí (otro puerto local no sirve).",
        "From another machine, on yours: ssh -L {port}:127.0.0.1:{port} <this machine>, then open the address there (another local port does not work)."
    );
    if TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err() {
        let dns = cfg.tailnet.then(|| tailnet::served_to(ts, port)).flatten();
        let at = dns
            .as_deref()
            .map_or_else(|| origin.clone(), tailnet::origin);
        return Ok(tr!(
            "clio web ya corre en {at} (o algo más usa el puerto {port}): ábrela ahí. Para entrar con un código nuevo, apágala desde la página y vuelve a escribir /web.{}",
            "clio web already runs at {at} (or something else uses port {port}): open it there. To come in with a new code, stop it from the page and type /web again.{}",
            if remote && dns.is_none() {
                format!("\n{tunnel}")
            } else {
                String::new()
            }
        ));
    }
    let (read, write) = std::io::pipe().map_err(|e| e.to_string())?;
    let mut cmd = clio_core::child::command(exe);
    cmd.args(["web", "--chat"])
        .args(remote.then_some("--no-browser"))
        // The person's terminal, never read: `clio web` opens only with one (S-72).
        .stdin(std::process::Stdio::inherit())
        .stdout(write.try_clone().map_err(|e| e.to_string())?)
        .stderr(write);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    // Our copies of the pipe's end go with the command: the child's end alone keeps it open.
    drop(cmd);
    let mut lines = std::io::BufReader::new(read).lines().map_while(Result::ok);
    let mut said = Vec::new();
    let Some(url) = lines.by_ref().find(|l| {
        let hit = l.starts_with(&format!("{origin}/login#")) || tailnet_login(l);
        if !hit {
            said.push(sanitize::line(l));
        }
        hit
    }) else {
        let _ = child.wait();
        return Err(tr!(
            "clio web no arrancó: {}",
            "clio web did not start: {}",
            said.join(" ")
        ));
    };
    std::thread::spawn(move || {
        for l in lines.filter(|l| !l.trim().is_empty()) {
            note(sanitize::line(&l));
        }
        let _ = child.wait();
    });
    let mut out = vec![
        if remote {
            tr!(
                "La página de Clio, solo en tu pantalla: ábrela en tu navegador.",
                "Clio's page, on your screen only: open it in your browser."
            )
        } else {
            tr!(
                "La página de Clio se abrió en tu navegador. Si no, esta dirección, solo en tu pantalla:",
                "Clio's page opened in your browser. If it did not, this address, on your screen only:"
            )
        },
        format!("  {}", sanitize::line(&url)),
        tr!(
            "Sirve una vez y durante 2 minutos. La página se apaga desde ella o tras {idle} min sin uso.",
            "It works once and for 2 minutes. The page stops from itself or after {idle} min unused."
        ),
    ];
    if remote && !tailnet_login(&url) {
        out.push(tunnel);
    }
    Ok(out.join("\n"))
}

/// The address `clio web` prints when the page is on the tailnet: `https://<name>:8443/login#…`.
fn tailnet_login(line: &str) -> bool {
    line.strip_prefix("https://")
        .and_then(|r| r.split_once(&format!(":{}/login#", tailnet::PORT)))
        .is_some_and(|(host, _)| !host.is_empty() && !host.contains('/'))
}

/// 127.0.0.1 alone, never every address: `port`, or a clear word when it is taken.
fn listen(port: u16) -> Res<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|e| {
        tr!(
            "el puerto {port} de 127.0.0.1 no está libre ({e}): ¿otro clio web? Cámbialo con web.port en config.json",
            "port {port} of 127.0.0.1 is not free ({e}): another clio web? Change it with web.port in config.json"
        )
    })
}

pub(crate) struct Opts {
    pub port: u16,
    pub idle: Duration,
    /// The doctor's checks (a test's own, so none runs the real one).
    pub doctor: fn(&Dirs) -> Report,
    /// The access log (the terminal's): method, path and status, never a body or a cookie.
    pub log: fn(&str),
    /// The memory's embedding model, for the map's «near» edges (loaded when first asked).
    pub model: fn(&Dirs) -> Arc<EmbedModel>,
    /// The machine's tailnet name, when the page is served there too.
    pub tailnet: Option<String>,
    /// Set by a signal (Ctrl-C, the terminal closing): the server stops at its next turn.
    pub stop: Arc<AtomicBool>,
}

/// Why the server stopped.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Idle,
    Asked,
    Alarm,
    Signal,
}

/// An answer, before the headers every answer carries.
struct Reply {
    status: u16,
    ctype: &'static str,
    cache: &'static str,
    body: Vec<u8>,
    cookie: Option<String>,
}

impl Reply {
    fn json(status: u16, v: &Value) -> Self {
        Self {
            status,
            ctype: "application/json",
            cache: "no-store",
            body: v.to_string().into_bytes(),
            cookie: None,
        }
    }

    /// 200 with `r`'s JSON, or 500 with why it failed.
    fn of(r: Result<Value, String>) -> Self {
        match r {
            Ok(v) => Self::json(200, &v),
            Err(e) => Self::error(500, &e),
        }
    }

    fn error(status: u16, why: &str) -> Self {
        Self::json(status, &json!({ "error": why }))
    }

    fn file(path: &str, body: &[u8]) -> Self {
        Self {
            status: 200,
            ctype: assets::mime(path),
            cache: assets::cache(path),
            body: body.to_vec(),
            cookie: None,
        }
    }

    fn into_response(self) -> Response<std::io::Cursor<Vec<u8>>> {
        let mut headers = vec![
            ("Content-Type", self.ctype.to_owned()),
            ("Cache-Control", self.cache.to_owned()),
        ];
        headers.extend(SECURITY.iter().map(|(k, v)| (*k, (*v).to_owned())));
        headers.extend(self.cookie.map(|c| ("Set-Cookie", c)));
        headers.into_iter().fold(
            Response::from_data(self.body).with_status_code(self.status),
            |r, (k, v)| match Header::from_bytes(k.as_bytes(), v.as_bytes()) {
                Ok(h) => r.with_header(h),
                Err(()) => r,
            },
        )
    }
}

struct Server {
    dirs: Dirs,
    port: u16,
    tailnet: Option<String>,
    code: auth::Code,
    doctor: Arc<Mutex<api::Doctor>>,
    collect: fn(&Dirs) -> Report,
    memory: memory::Explorer,
    parts: parts::Live,
}

/// Serves until the page asks to stop, nothing comes for `opts.idle`, or the code is used twice.
pub(crate) fn serve(listener: TcpListener, dirs: Dirs, opts: &Opts, code: auth::Code) -> Res<Stop> {
    let http = tiny_http::Server::from_listener(listener, None).map_err(|e| e.to_string())?;
    let model = (opts.model)(&dirs);
    let mut s = Server {
        dirs,
        port: opts.port,
        tailnet: opts.tailnet.clone(),
        code,
        doctor: Arc::default(),
        collect: opts.doctor,
        memory: memory::Explorer::new(model),
        parts: parts::Live::default(),
    };
    let mut last = std::time::Instant::now();
    loop {
        let left = opts.idle.saturating_sub(last.elapsed());
        if left.is_zero() {
            return Ok(Stop::Idle);
        }
        if opts.stop.load(Ordering::SeqCst) {
            return Ok(Stop::Signal);
        }
        // A failed connection is that connection's: the server goes on.
        let Ok(Some(mut rq)) = http.recv_timeout(left.min(Duration::from_secs(1))) else {
            continue;
        };
        last = std::time::Instant::now();
        let path = rq.url().split(['?', '#']).next().unwrap_or("").to_owned();
        let (reply, stop) = s.answer(&mut rq, &path);
        // The path is whatever the request said: no escape of it reaches the terminal.
        (opts.log)(&format!(
            "{} {} {}",
            rq.method(),
            sanitize::line(&path),
            reply.status
        ));
        let _ = rq.respond(reply.into_response());
        if let Some(stop) = stop {
            if stop == Stop::Alarm {
                auth::clear(&s.dirs)?;
            }
            return Ok(stop);
        }
    }
}

fn header<'a>(rq: &'a Request, name: &'static str) -> Option<&'a str> {
    rq.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

impl Server {
    fn answer(&mut self, rq: &mut Request, path: &str) -> (Reply, Option<Stop>) {
        if !auth::host_ok(header(rq, "Host"), self.port, self.tailnet.as_deref()) {
            return (Reply::error(403, "forbidden"), None);
        }
        let read = matches!(rq.method(), Method::Get | Method::Head);
        if path != "/api" && !path.starts_with("/api/") {
            if !read {
                return (
                    Reply::error(
                        405,
                        words::pick("método no permitido", "method not allowed"),
                    ),
                    None,
                );
            }
            return (static_file(path), None);
        }
        let mut body = Vec::new();
        if !read {
            if !auth::write_ok(
                header(rq, "Origin"),
                header(rq, "Content-Type"),
                self.port,
                self.tailnet.as_deref(),
            ) {
                return (Reply::error(403, "forbidden"), None);
            }
            if rq.body_length().is_some_and(|n| n > MAX_BODY)
                || rq
                    .as_reader()
                    .take(MAX_BODY as u64 + 1)
                    .read_to_end(&mut body)
                    .is_err()
                || body.len() > MAX_BODY
            {
                return (
                    Reply::error(413, words::pick("demasiado grande", "too large")),
                    None,
                );
            }
        }
        if (rq.method(), path) == (&Method::Post, "/api/login") {
            return self.login(&body);
        }
        let tokens = header(rq, "Cookie").map(auth::cookies).unwrap_or_default();
        let csrf = header(rq, auth::HEADER).unwrap_or("");
        if !auth::valid(&self.dirs, &tokens, csrf) {
            return (
                Reply::error(401, words::pick("sin sesión", "no session")),
                None,
            );
        }
        match (rq.method(), path) {
            (Method::Get, "/api/session") => (Reply::json(200, &json!({"ok": true})), None),
            (Method::Get, "/api/state") => {
                let doctor = api::doctor(&self.doctor, &self.dirs, self.collect);
                (Reply::json(200, &api::state(&self.dirs, doctor)), None)
            }
            (Method::Get, "/api/doctor") => {
                let v = api::doctor_report(&self.doctor, &self.dirs, self.collect);
                (Reply::json(200, &v), None)
            }
            (Method::Get, "/api/pending") => {
                (Reply::json(200, &status::pending_list(&self.dirs)), None)
            }
            (Method::Get, "/api/actions") => (Reply::of(status::actions(&self.dirs)), None),
            (Method::Get, "/api/runs") => (Reply::of(status::runs_list(&self.dirs)), None),
            (Method::Get, "/api/rounds") => (Reply::json(200, &status::rounds(&self.dirs)), None),
            (Method::Get, "/api/grant") => (Reply::json(200, &status::grant(&self.dirs)), None),
            (Method::Get, "/api/bypass") => (Reply::json(200, &status::bypass(&self.dirs)), None),
            (Method::Get, "/api/usage") => (Reply::json(200, &status::usage(&self.dirs)), None),
            (Method::Get, "/api/config") => {
                (Reply::json(200, &config::get_config(&self.dirs)), None)
            }
            (Method::Patch, "/api/config") => {
                let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
                match config::patch_config(&self.dirs, &body) {
                    Ok(v) => (Reply::json(200, &v), None),
                    Err(r) => (Reply::json(r.status, &r.body), None),
                }
            }
            (Method::Post, "/api/shutdown") => {
                (Reply::json(200, &json!({"ok": true})), Some(Stop::Asked))
            }
            (m, p) if p == "/api/memory" || p.starts_with("/api/memory/") => {
                let query = rq.url().split_once('?').map_or("", |(_, q)| q);
                let query = query.split('#').next().unwrap_or("");
                (self.memory.answer(&self.dirs, m, p, query, &body), None)
            }
            (m, _) => {
                // A key, a passphrase or a secret's value: taken out of the body, which is then
                // zeroed (`api::delicate`).
                if let Some((status, v)) = api::delicate(&self.dirs, m.as_str(), path, &mut body) {
                    return (Reply::json(status, &v), None);
                }
                let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
                match parts::route(&self.parts, &self.dirs, m.as_str(), path, &body) {
                    Some((status, v)) => (Reply::json(status, &v), None),
                    None => (
                        Reply::error(404, words::pick("no existe", "not found")),
                        None,
                    ),
                }
            }
        }
    }

    /// `POST /api/login {"code": …}`: a session for the code, once. The cookie goes in its
    /// header, the CSRF key in the body: the page keeps it, and it is never handed out again.
    fn login(&mut self, body: &[u8]) -> (Reply, Option<Stop>) {
        let given = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v["code"].as_str().map(str::to_owned))
            .unwrap_or_default();
        match self.code.take(&given) {
            auth::Login::Ok => match auth::open(&self.dirs) {
                Ok((token, csrf)) => {
                    let mut r = Reply::json(200, &json!({ "csrf": csrf }));
                    r.cookie = Some(auth::set_cookie(&token));
                    (r, None)
                }
                Err(e) => (Reply::error(500, &e), None),
            },
            auth::Login::Refused => (
                Reply::error(
                    403,
                    words::pick("código equivocado o vencido", "wrong or expired code"),
                ),
                None,
            ),
            auth::Login::Alarm => (
                Reply::error(403, words::pick("el código ya se usó", "the code was used")),
                Some(Stop::Alarm),
            ),
        }
    }
}

/// A file of the page; any other address is one of the page's own routes (`index.html`), but
/// under `assets/`, where a missing file is missing.
fn static_file(path: &str) -> Reply {
    let rel = match path.trim_start_matches('/') {
        "" => "index.html",
        r => r,
    };
    if let Some(b) = assets::find(rel) {
        return Reply::file(rel, b);
    }
    if rel.starts_with("assets/") {
        return Reply::error(404, words::pick("no existe", "not found"));
    }
    match assets::find("index.html") {
        Some(b) => Reply::file("index.html", b),
        None => Reply::file("index.html", assets::NOT_BUILT.as_bytes()),
    }
}
