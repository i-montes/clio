//! `clio web`: Clio's page, served on 127.0.0.1 by a service of the person's (`clio web --serve`,
//! set up and started by their own `/web` or `clio web`: `timer::web_*`), and on the machine's
//! tailnet when Tailscale runs there (`tailnet`). It runs apart from the chat and the terminal,
//! also after a restart, until its own button turns it off or its code is used twice; either
//! keeps it off until the person's next `/web`.
//!
//! The model's `bash` reaches 127.0.0.1 too, so the address protects nothing: every request
//! proves it is the person's (`auth`): `Host` is exactly this server's, a session (cookie and
//! CSRF key) for all of `/api` but the login, and `Origin` and a JSON body for what changes
//! something. No CORS header is ever sent.

mod api;
mod assets;
mod auth;
pub(crate) mod chat;
mod config;
mod memory;
mod parts;
mod status;
mod tailnet;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_chat;
#[cfg(test)]
mod tests_config;
#[cfg(test)]
mod tests_parts;
#[cfg(test)]
mod tests_status;

use std::io::{IsTerminal, Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response};

use super::doctor::{self, Report};
use super::home::{Config, Dirs};
use super::tui::sanitize;
use super::{Args, Res, mcp_login, mkdir_private, words, write_private};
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
    let serve = args.flag("--serve");
    if !args.rest()?.is_empty() {
        return Err(words::pick(
            "uso: clio web [--logout] [--no-browser]",
            "usage: clio web [--logout] [--no-browser]",
        )
        .into());
    }
    // The page's service, as the service manager starts it: it makes no code and shows none, it
    // takes the one the person's own `/web` left in Clio's data folder.
    if serve {
        return service(dirs);
    }
    // The person's own command (S-72): its output holds the way in.
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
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
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = std::env::var("PATH").ok();
    let browser = !no_browser && !remote();
    let said = open(
        dirs,
        &exe,
        tool().as_deref(),
        path.as_deref(),
        browser,
        START_WAIT,
    )?;
    println!("{said}");
    Ok(0)
}

/// `/web` in the chat: what `clio web` does, its words for the chat's notes, the person's screen
/// and nothing else: the address with its one-time code never reaches the model, the session or
/// a log.
pub(crate) fn from_chat(dirs: &Dirs) -> Res<String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = std::env::var("PATH").ok();
    open(
        dirs,
        &exe,
        tool().as_deref(),
        path.as_deref(),
        !remote(),
        START_WAIT,
    )
}

/// Over SSH, or with no desktop here, the browser is on another machine.
fn remote() -> bool {
    ["SSH_CONNECTION", "SSH_TTY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some())
        || super::desktop::browser().is_none()
}

/// The person's service manager, for the page's service. A debug build (tests, a checkout) uses
/// only the tests' fake one (`CLIO_TEST_SYSTEM`), never the person's.
fn tool() -> Option<std::path::PathBuf> {
    if cfg!(debug_assertions) && super::setup::test_system().is_none() {
        return None;
    }
    super::timer::tool()
}

/// The most `/web` waits for the page's service to answer once (re)started.
const START_WAIT: Duration = Duration::from_secs(20);

/// `/web` and `clio web`: a new one-time code in Clio's data folder, the page's service set up
/// (`sc`, the person's service manager) and (re)started unless it already runs as Clio's own with
/// the settings of now, and the words that show the person its address. No code is shown for a
/// page that does not prove it is Clio's (`auth::proof`): a program that took the port gets none.
pub(crate) fn open(
    dirs: &Dirs,
    exe: &std::path::Path,
    sc: Option<&std::path::Path>,
    path: Option<&str>,
    browser: bool,
    wait: Duration,
) -> Res<String> {
    let cfg = Config::load(dirs)?.web;
    let Some(sc) = sc.filter(|s| super::timer::ready(s)) else {
        return Err(tr!(
            "la página corre como servicio de tu usuario, y aquí no hay gestor de servicios que responda ({})",
            "the page runs as a service of your user, and no service manager answers here ({})",
            super::timer::TOOL
        ));
    };
    // The person's own `/web` turns the page on again, whatever turned it off.
    let alarm = kept_off(dirs).as_deref() == Some(ALARM);
    remove(&off_file(dirs))?;
    let secret = auth::mint(dirs, CODE_TTL)?;
    super::timer::web_install(&dirs.home, exe, path, Some(sc))?;
    let mut dns = proven(dirs, &cfg);
    if dns.is_none() {
        super::timer::web_restart(&dirs.home, Some(sc))?;
        let start = std::time::Instant::now();
        while dns.is_none() && start.elapsed() < wait {
            std::thread::sleep(Duration::from_millis(200));
            dns = proven(dirs, &cfg);
        }
    }
    let Some(dns) = dns else {
        return Err(tr!(
            "la página no arrancó en 127.0.0.1:{}: ¿otro programa usa ese puerto? clio doctor dice más",
            "the page did not start on 127.0.0.1:{}: does another program use that port? clio doctor says more",
            cfg.port
        ));
    };
    let origin = if dns.is_empty() {
        auth::origin(cfg.port)
    } else {
        tailnet::origin(&dns)
    };
    let url = format!("{origin}/login#{secret}");
    if browser {
        mcp_login::open_browser(&url);
    }
    let mut out = Vec::new();
    if alarm {
        out.push(tr!(
            "La página se había apagado: su código se usó por segunda vez (o llegó otro tras el válido) y se cerraron todas las sesiones. Si no lo abriste tú dos veces, algo en esta máquina leyó el código.",
            "The page had stopped: its code was used a second time (or another came after the valid one) and every session was closed. If you did not open it twice, something on this machine read the code."
        ));
    }
    out.push(if browser {
        tr!(
            "La página de Clio se abrió en tu navegador. Si no, esta dirección, solo en tu pantalla:",
            "Clio's page opened in your browser. If it did not, this address, on your screen only:"
        )
    } else {
        tr!(
            "La página de Clio, solo en tu pantalla: ábrela en tu navegador.",
            "Clio's page, on your screen only: open it in your browser."
        )
    });
    out.push(format!("  {url}"));
    out.push(tr!(
        "Sirve una vez y durante 2 minutos. La página sigue corriendo aparte, también tras un reinicio; su botón de apagar la apaga hasta el próximo /web.",
        "It works once and for 2 minutes. The page keeps running apart, also after a restart; its power button turns it off until the next /web."
    ));
    if !browser && dns.is_empty() {
        let port = cfg.port;
        out.push(tr!(
            "Desde otra máquina, en la tuya: ssh -L {port}:127.0.0.1:{port} <esta máquina>, y abre la dirección allí (otro puerto local no sirve).",
            "From another machine, on yours: ssh -L {port}:127.0.0.1:{port} <this machine>, then open the address there (another local port does not work)."
        ));
    }
    out.extend(super::timer::web_after_logout());
    Ok(out.join("\n"))
}

/// The tailnet name (`""`: none) of the page's service on `cfg.port`, when it proves it is Clio's
/// own, run with `cfg` and this version; `None` when nothing answers, or not that.
fn proven(dirs: &Dirs, cfg: &super::home::WebCfg) -> Option<String> {
    use std::net::{SocketAddr, TcpStream};
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, cfg.port));
    let mut s = TcpStream::connect_timeout(&at, Duration::from_secs(1)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let ask = format!(
        "GET /api/ping HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        cfg.port
    );
    s.write_all(ask.as_bytes()).ok()?;
    let mut got = Vec::new();
    s.take(64 * 1024).read_to_end(&mut got).ok()?;
    let at = got.windows(4).position(|w| w == b"\r\n\r\n")?;
    let v: Value = serde_json::from_slice(&got[at + 4..]).ok()?;
    let dns = v["tailnet"].as_str().unwrap_or("").to_owned();
    let want = auth::proof(dirs, &seen(cfg.port, cfg.tailnet, &dns))?;
    (v["proof"].as_str() == Some(want.as_str())).then_some(dns)
}

/// What the page's service runs with, for its proof: a change of any (a setting, a new `clio`)
/// makes the next `/web` start it again.
fn seen(port: u16, tailnet: bool, dns: &str) -> String {
    format!("{port}\n{tailnet}\n{}\n{dns}", env!("CARGO_PKG_VERSION"))
}

/// `clio doctor`'s line on the page: whether its service runs and where, never its code; `true`
/// when it is a warning (the code's alarm turned it off).
pub(crate) fn doctor_line(dirs: &Dirs) -> (bool, String) {
    let cfg = Config::load(dirs).map(|c| c.web).unwrap_or_default();
    if super::timer::web_on(&dirs.home, tool().as_deref()) {
        let at = auth::origin(cfg.port);
        let dns = cfg
            .tailnet
            .then(|| tailnet::served_to(tailnet::tailscale, cfg.port))
            .flatten();
        let also = dns.map_or_else(String::new, |d| {
            tr!(
                " y en tu tailnet, {}",
                " and on your tailnet, {}",
                tailnet::origin(&d)
            )
        });
        return (
            false,
            tr!(
                "la página corre como servicio en {at}{also}",
                "the page runs as a service at {at}{also}"
            ),
        );
    }
    match kept_off(dirs).as_deref() {
        Some(ALARM) => (
            true,
            tr!(
                "la página está apagada: su código se usó por segunda vez y se cerraron todas las sesiones. /web (o clio web) la enciende con uno nuevo",
                "the page is off: its code was used a second time and every session was closed. /web (or clio web) turns it on with a new one"
            ),
        ),
        Some(_) => (
            false,
            tr!(
                "la página está apagada (desde ella): /web (o clio web) la enciende",
                "the page is off (turned off from it): /web (or clio web) turns it on"
            ),
        ),
        None => (
            false,
            tr!(
                "la página no corre: /web (o clio web) la arranca",
                "the page is not running: /web (or clio web) starts it"
            ),
        ),
    }
}

/// `<data>/web/off`: the page's service was turned off (`asked`: from the page; [`ALARM`]: its
/// code was used twice) and stays off, at boot too, until the person's next `/web`.
fn off_file(dirs: &Dirs) -> std::path::PathBuf {
    dirs.data.join("web/off")
}

const ALARM: &str = "alarm";

/// Why the page's service is kept off, when it is.
pub(crate) fn kept_off(dirs: &Dirs) -> Option<String> {
    std::fs::read_to_string(off_file(dirs))
        .ok()
        .map(|s| s.trim().to_owned())
}

fn remove(p: &std::path::Path) -> Res<()> {
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(super::io_err(p, &e)),
    }
}

/// `clio web --serve`: the page, served until it is asked to stop (its button, a signal) or its
/// code is used twice. The first two keep it off until the person's next `/web` (it ends well,
/// so the service manager does not start it again); a signal does not (a restart, a stop).
fn service(dirs: &Dirs) -> Res<i32> {
    if let Some(why) = kept_off(dirs) {
        eprintln!("clio web: off ({why}) until the next /web");
        return Ok(0);
    }
    let cfg = Config::load(dirs)?.web;
    let listener = listen(cfg.port)?;
    let stop = Arc::new(AtomicBool::new(false));
    {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        for s in [SIGINT, SIGTERM, SIGHUP] {
            let _ = signal_hook::flag::register(s, stop.clone());
        }
    }
    let opts = Opts {
        port: cfg.port,
        doctor: |d| doctor::collect_with(d, false),
        // The service's log (the journal): method, path and status.
        log: |l| eprintln!("{l}"),
        model: |d| memory_daemon::shared(&d.data, EmbedModel::of_home(&d.home)),
        tailnet: cfg.tailnet.then_some(tailnet::tailscale as tailnet::Run),
        stop,
        turn: super::away::start_web,
    };
    let why = match serve(listener, dirs.clone(), &opts)? {
        Stop::Signal => return Ok(0),
        Stop::Asked => "asked",
        Stop::Alarm => ALARM,
    };
    mkdir_private(&dirs.data.join("web"))?;
    write_private(&off_file(dirs), why.as_bytes())?;
    eprintln!("clio web: off ({why}) until the next /web");
    Ok(0)
}

/// Takes the page off the tailnet when the server ends, however it ends.
struct Down(tailnet::Run);

impl Drop for Down {
    fn drop(&mut self) {
        tailnet::down(self.0);
    }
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
    /// The doctor's checks (a test's own, so none runs the real one).
    pub doctor: fn(&Dirs) -> Report,
    /// The access log (the service's): method, path and status, never a body or a cookie.
    pub log: fn(&str),
    /// The memory's embedding model, for the map's «near» edges (loaded when first asked).
    pub model: fn(&Dirs) -> Arc<EmbedModel>,
    /// `tailscale`, when the page goes on the tailnet too (`web.tailnet`; a test's own).
    pub tailnet: Option<tailnet::Run>,
    /// Set by a signal: the server stops at its next turn.
    pub stop: Arc<AtomicBool>,
    /// Starts a channel's turn apart, for the messages the page left (`chat::tick`).
    pub turn: chat::Start,
}

/// Why the server stopped.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Asked,
    Alarm,
    Signal,
}

/// How often the page tries the tailnet again while Tailscale is not up yet (after a boot).
const TAILNET_RETRY: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 30 });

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
    /// The machine's tailnet name, while the page is served there too.
    tailnet: Option<String>,
    /// Whether the page goes on the tailnet too (`web.tailnet`), for its proof.
    tailnet_on: bool,
    doctor: Arc<Mutex<api::Doctor>>,
    collect: fn(&Dirs) -> Report,
    memory: memory::Explorer,
    parts: parts::Live,
}

/// Serves until the page asks to stop, a signal comes, or the code is used twice. With
/// `opts.tailnet` the page goes on the tailnet too, tried again while Tailscale is not up yet,
/// and comes off it when this ends, however it ends: a proxy left pointing at the port would
/// serve whatever binds it next (the model's bash) under the name where the page's key lives.
pub(crate) fn serve(listener: TcpListener, dirs: Dirs, opts: &Opts) -> Res<Stop> {
    let http = tiny_http::Server::from_listener(listener, None).map_err(|e| e.to_string())?;
    let model = (opts.model)(&dirs);
    let mut s = Server {
        dirs,
        port: opts.port,
        tailnet: None,
        tailnet_on: opts.tailnet.is_some(),
        doctor: Arc::default(),
        collect: opts.doctor,
        memory: memory::Explorer::new(model),
        parts: parts::Live::default(),
    };
    let (mut try_tailnet, mut next_try) = (opts.tailnet, std::time::Instant::now());
    let mut _down = None;
    let mut kicked = std::collections::HashMap::new();
    loop {
        // The page's messages: a turn started for a channel where they wait and nothing holds it.
        chat::tick(&s.dirs, &mut kicked, opts.turn);
        if let Some(run) = try_tailnet
            && std::time::Instant::now() >= next_try
        {
            match tailnet::up(run, opts.port) {
                Ok(Some(dns)) => {
                    _down = Some(Down(run));
                    s.tailnet = Some(dns);
                    try_tailnet = None;
                }
                Ok(None) => next_try = std::time::Instant::now() + TAILNET_RETRY,
                Err(why) => {
                    (opts.log)(&why);
                    try_tailnet = None;
                }
            }
        }
        if opts.stop.load(Ordering::SeqCst) {
            return Ok(Stop::Signal);
        }
        // A failed connection is that connection's: the server goes on.
        let Ok(Some(mut rq)) = http.recv_timeout(Duration::from_secs(1)) else {
            continue;
        };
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
        if (rq.method(), path) == (&Method::Get, "/api/ping") {
            let dns = self.tailnet.clone().unwrap_or_default();
            let seen = seen(self.port, self.tailnet_on, &dns);
            let tailnet = self.tailnet.clone().map_or(Value::Null, Value::from);
            return match auth::proof(&self.dirs, &seen) {
                Some(p) => (
                    Reply::json(200, &json!({"proof": p, "tailnet": tailnet})),
                    None,
                ),
                None => (
                    Reply::error(404, words::pick("no existe", "not found")),
                    None,
                ),
            };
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
                let query = rq.url().split_once('?').map_or("", |(_, q)| q);
                let query = query.split('#').next().unwrap_or("");
                match parts::route(&self.parts, &self.dirs, m.as_str(), path, &body)
                    .or_else(|| parts::tasks_route(&self.dirs, m.as_str(), path, query))
                    .or_else(|| chat::route(&self.dirs, m.as_str(), path, query, &body))
                {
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
        match auth::take(&self.dirs, &given) {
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
