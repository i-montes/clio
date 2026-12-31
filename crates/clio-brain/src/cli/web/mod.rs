//! `clio web`: Clio's page, served on 127.0.0.1 by a service of the person's (`clio web --serve`,
//! set up and started by their own `/web` or `clio web`: `timer::web_*`), and on the machine's
//! tailnet when Tailscale runs there (`tailnet`), through a Unix socket of its own. It runs apart
//! from the chat and the terminal, also after a restart, until its own button turns it off, which
//! keeps it off until the person's next `/web`.
//!
//! The model's `bash` reaches 127.0.0.1 too, so the address protects nothing: every request
//! proves it is the person's (`auth`): `Host` is exactly this server's (on the tailnet, the
//! machine's owner sent it, as Tailscale says), a session (cookie and CSRF key) for all of `/api`
//! but the login, and `Origin` and a JSON body for what changes something. No CORS header is ever
//! sent.

mod api;
mod artifacts;
mod assets;
mod auth;
mod browser;
pub(crate) mod chat;
mod config;
pub(crate) mod files;
mod memory;
mod parts;
pub(crate) mod push;
mod status;
pub(crate) mod tailnet;
mod voice;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_artifacts;
#[cfg(test)]
mod tests_browser;
#[cfg(test)]
mod tests_chat;
#[cfg(test)]
mod tests_config;
#[cfg(test)]
mod tests_learned;
#[cfg(test)]
mod tests_notes;
#[cfg(test)]
mod tests_parts;
#[cfg(test)]
mod tests_push;
#[cfg(test)]
mod tests_status;

use std::collections::HashMap;
use std::io::{IsTerminal, Read, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response};

use super::doctor::{self, Report};
use super::home::{Config, Dirs};
use super::setup::{fetch, text::M};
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
const SECURITY: [(&str, &str); 4] = [
    (
        "Content-Security-Policy",
        "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
    ),
    ("X-Content-Type-Options", "nosniff"),
    ("Cross-Origin-Resource-Policy", "same-origin"),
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
        push::forget(dirs, false)?;
        browser::forget(dirs, false)?;
        println!(
            "{}",
            tr!(
                "cerradas todas las sesiones de la página",
                "every session of the page is closed"
            )
        );
        return Ok(0);
    }
    println!("{}", open_here(dirs, !no_browser && !remote(), true)?);
    Ok(0)
}

/// `/web` in the chat: what `clio web` does, its words for the chat's notes, the person's screen
/// and nothing else: the address with its one-time code never reaches the model, the session or
/// a log.
pub(crate) fn from_chat(dirs: &Dirs) -> Res<String> {
    open_here(dirs, !remote(), false)
}

/// The end of `clio setup`, on its terminal: what `clio web` does and says.
pub(crate) fn from_setup(dirs: &Dirs) -> Res<String> {
    open_here(dirs, !remote(), true)
}

/// Starts the page anew, so that it asks Tailscale as it is now (by itself it tries only every
/// 30 s), and says what [`to_allow`] does. Its code is shown to nobody: the next `open` makes
/// another.
pub(crate) fn start_anew(dirs: &Dirs) -> Option<String> {
    let _ = super::timer::web_restart(&dirs.home, tool().as_deref());
    open_here(dirs, false, false).ok()?;
    to_allow(dirs)
}

/// `open` with this `clio`, the person's service manager and their `PATH`.
fn open_here(dirs: &Dirs, browser: bool, terminal: bool) -> Res<String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = std::env::var("PATH").ok();
    open(
        dirs,
        &exe,
        tool().as_deref(),
        path.as_deref(),
        browser,
        terminal,
        START_WAIT,
    )
}

/// Where the person allows the page on their tailnet, while Tailscale refuses it for that.
pub(crate) fn to_allow(dirs: &Dirs) -> Option<String> {
    let why = std::fs::read_to_string(tailnet_off(dirs)).ok()?;
    tailnet::to_allow(&why).map(str::to_owned)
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
/// the settings of now, and the words that show the person its address; on a `terminal`, also the
/// tailnet address as a QR code, or how their phone gets one. No code is shown for a page that
/// does not prove it is Clio's (`auth::proof`): a program that took the port gets none.
pub(crate) fn open(
    dirs: &Dirs,
    exe: &std::path::Path,
    sc: Option<&std::path::Path>,
    path: Option<&str>,
    browser: bool,
    terminal: bool,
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
    // The person's own `/web` turns the page on again.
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
    let url = format!("{}/login#{secret}", auth::origin(cfg.port));
    if browser {
        mcp_login::open_browser(&url);
    }
    // On the tailnet the person comes in as who they are there, with no code, but not from this
    // machine itself (`from_another_device`): its own browser takes the code.
    if !dns.is_empty() {
        let shared = tailnet::origin(&dns);
        let mut out = vec![
            tr!(
                "La página de Clio, en tu tailnet:",
                "Clio's page, on your tailnet:"
            ),
            format!("  {shared}"),
        ];
        if terminal {
            out.extend(super::qr::shown(&shared));
            out.push(tr!(
                "En tu celular necesitas la app de Tailscale, con la misma cuenta.",
                "Your phone needs the Tailscale app, with the same account."
            ));
        }
        out.push(tr!(
            "Ábrela en cualquiera de tus dispositivos: entras con tu cuenta de Tailscale, sin código. Sigue corriendo aparte, también tras un reinicio.",
            "Open it on any of your devices: you come in with your Tailscale account, no code. It keeps running apart, also after a restart."
        ));
        if browser {
            out.push(tr!(
                "En esta máquina se abrió en tu navegador. Si no, esta dirección, solo en tu pantalla (sirve una vez y durante 2 minutos):",
                "On this machine it opened in your browser. If it did not, this address, on your screen only (it works once and for 2 minutes):"
            ));
            out.push(format!("  {url}"));
        }
        out.extend(super::timer::web_after_logout());
        return Ok(out.join("\n"));
    }
    let mut out = Vec::new();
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
    if !browser {
        let port = cfg.port;
        out.push(tr!(
            "Desde otra máquina, en la tuya: ssh -L {port}:127.0.0.1:{port} <esta máquina>, y abre la dirección allí (otro puerto local no sirve).",
            "From another machine, on yours: ssh -L {port}:127.0.0.1:{port} <this machine>, then open the address there (another local port does not work)."
        ));
    }
    if terminal && cfg.tailnet {
        out.push(for_a_phone(dirs));
    }
    out.extend(super::timer::web_after_logout());
    Ok(out.join("\n"))
}

/// What a page that is on this machine only needs to open on the person's phone.
fn for_a_phone(dirs: &Dirs) -> String {
    if let Some(at) = to_allow(dirs) {
        return tr!(
            "Para abrirla en tu celular falta un permiso en Tailscale: actívalo en {at} y, en un minuto, ejecuta «clio web».",
            "To open it on your phone, Tailscale needs one more yes: turn it on at {at} and, in a minute, run `clio web`."
        );
    }
    // Tailscale's own words, when it refused for something else.
    if let Ok(why) = std::fs::read_to_string(tailnet_off(dirs)) {
        return sanitize::line(why.trim());
    }
    let option = M::Phone.get(words::lang());
    tr!(
        "Para abrirla en tu celular, ejecuta «clio setup» y elige «{option}».",
        "To open it on your phone, run `clio setup` and choose “{option}”."
    )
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

/// `clio doctor`'s line on the page: whether its service runs, where, and how one comes in there,
/// never its code; the `bool` is whether it is a warning (Tailscale refused the page).
pub(crate) fn doctor_line(dirs: &Dirs) -> (bool, String) {
    let cfg = Config::load(dirs).map(|c| c.web).unwrap_or_default();
    if super::timer::web_on(&dirs.home, tool().as_deref()) {
        let at = auth::origin(cfg.port);
        let dns = cfg
            .tailnet
            .then(|| tailnet::served_to(tailnet::tailscale, cfg.port, &sock(dirs)))
            .flatten();
        let refused = cfg.tailnet && dns.is_none();
        if let Some(why) = refused
            .then(|| std::fs::read_to_string(tailnet_off(dirs)).ok())
            .flatten()
        {
            return (
                true,
                tr!(
                    "la página corre como servicio en {at} (entras con el código de /web), pero no en tu tailnet: {}",
                    "the page runs as a service at {at} (you come in with the code of /web), but not on your tailnet: {}",
                    sanitize::line(why.trim())
                ),
            );
        }
        let also = dns.map_or_else(String::new, |d| {
            tr!(
                " y en tu tailnet, {} (entras con tu cuenta de Tailscale)",
                " and on your tailnet, {} (you come in with your Tailscale account)",
                tailnet::origin(&d)
            )
        });
        return (
            false,
            tr!(
                "la página corre como servicio en {at} (entras con el código de /web){also}",
                "the page runs as a service at {at} (you come in with the code of /web){also}"
            ),
        );
    }
    match kept_off(dirs).as_deref() {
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

/// `<data>/web/off`: the page's service was turned off from the page (`asked`) and stays off, at
/// boot too, until the person's next `/web`.
fn off_file(dirs: &Dirs) -> std::path::PathBuf {
    dirs.data.join("web/off")
}

/// What an older `clio` wrote there when the code was used twice: the alarm no longer turns the
/// page off, so it keeps nothing off.
const ALARM: &str = "alarm";

/// Why the page's service is kept off, when it is.
pub(crate) fn kept_off(dirs: &Dirs) -> Option<String> {
    std::fs::read_to_string(off_file(dirs))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| s != ALARM)
}

/// `<data>/web/tailnet.sock`: the page's own socket, where `tailscale serve` sends the tailnet.
pub(crate) fn sock(dirs: &Dirs) -> std::path::PathBuf {
    dirs.data.join("web/tailnet.sock")
}

/// `<data>/web/browser.sock`: where the tool host hands its orders for the person's browsers.
fn browser_sock(dirs: &Dirs) -> std::path::PathBuf {
    dirs.data.join("web/browser.sock")
}

/// `<data>/web/tailnet-off`: why Tailscale did not take the page (its words, never the owner's
/// login), while it does not, for `clio doctor`.
fn tailnet_off(dirs: &Dirs) -> std::path::PathBuf {
    dirs.data.join("web/tailnet-off")
}

/// The page's notices (the code's alarm) no chat has shown yet, now marked seen.
pub fn take_notices(dirs: &Dirs) -> Vec<String> {
    super::services::take_from(&dirs.data.join("web"), "notices.json", |n| {
        sanitize::line(&n.text)
    })
}

fn remove(p: &std::path::Path) -> Res<()> {
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(super::io_err(p, &e)),
    }
}

/// `clio web --serve`: the page, served until it is asked to stop (its button, a signal). Its
/// button keeps it off until the person's next `/web` (it ends well, so the service manager does
/// not start it again); a signal does not (a restart, a stop).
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
        proc: tailnet::PROC,
        stop,
        turn: super::away::start_apart,
        push: push::node,
    };
    let why = match serve(listener, dirs.clone(), &opts)? {
        Stop::Signal => return Ok(0),
        Stop::Asked => "asked",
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

/// A socket of the page's, 0600 in Clio's private data folder (0700, out of the model's reach): the
/// one for `tailscale serve`, since only what comes through it trusts Tailscale's word on who sent
/// it, and the tool host's (`browser`). One left by a page that did not end well is replaced (the
/// port, taken first, says no other page runs).
fn listen_at(p: &std::path::Path) -> Res<UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = p.parent() {
        mkdir_private(dir)?;
    }
    remove(p)?;
    let l = UnixListener::bind(p).map_err(|e| super::io_err(p, &e))?;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| super::io_err(p, &e))?;
    Ok(l)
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

/// An answer whose reader takes nothing for 30 seconds is dropped, with its connection: each one
/// `l` accepts inherits this. (The tailnet's socket cannot: there it is `tailscaled` that closes
/// the connection of a device that is gone.)
fn give_up(l: &TcpListener) {
    use rustix::net::sockopt::{Timeout, set_socket_timeout};
    let _ = set_socket_timeout(l, Timeout::Send, Some(Duration::from_secs(30)));
}

fn up_file(d: &Dirs) -> std::path::PathBuf {
    d.data.join("web/up.lock")
}

/// Whether the page is up: it is what starts the turns its messages wait for.
pub(crate) fn is_up(d: &Dirs) -> bool {
    std::fs::File::open(up_file(d)).is_ok_and(|f| !super::lock_now(&f))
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
    /// `/proc`, for the tailnet's fallback port (a test's own).
    pub proc: tailnet::Proc,
    /// Set by a signal: the server stops at its next turn.
    pub stop: Arc<AtomicBool>,
    /// Starts a channel's turn apart, for the messages the page left (`chat::tick`).
    pub turn: chat::Start,
    /// Sends a notification to the person's devices (`push`).
    pub push: push::Run,
}

/// Which of the page's listeners a request came through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Via {
    /// 127.0.0.1 and the page's port: the person's browser, with the code.
    Local,
    /// The tailnet's socket.
    Sock,
    /// The tailnet's fallback port, on 127.0.0.1: any program may connect there.
    Tcp,
}

/// Why the server stopped.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Asked,
    Signal,
}

/// How often the page tries the tailnet again while Tailscale is not up yet (after a boot).
const TAILNET_RETRY: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 30 });
/// How often the page asks Tailscale again who owns the machine (it may change hands).
const OWNER_AGAIN: Duration = Duration::from_secs(60);
/// How often the page looks for what waited past its time.
const EXPIRED_AGAIN: Duration = Duration::from_secs(60);
/// How often it looks at the tasks that are done apart (`task_work::tick`).
const TASKS_AGAIN: Duration = Duration::from_secs(2);

/// An answer, before the headers every answer carries.
struct Reply {
    status: u16,
    ctype: &'static str,
    cache: &'static str,
    body: Vec<u8>,
    cookie: Option<String>,
    /// A file of the page: whether this is its Brotli copy. `None` is the API, never compressed:
    /// a secret and others' words together in one answer would show in its size.
    br: Option<bool>,
    /// What gives the answer, when it takes its time: run apart, so the page goes on (`apart`).
    later: Option<Box<dyn FnOnce() -> Reply + Send>>,
}

impl Reply {
    fn json(status: u16, v: &Value) -> Self {
        Self {
            status,
            ctype: "application/json",
            cache: "no-store",
            body: v.to_string().into_bytes(),
            cookie: None,
            br: None,
            later: None,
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

    /// `body` is the file `path`, or with `br` its Brotli copy.
    fn file(path: &str, body: &[u8], br: bool) -> Self {
        Self {
            status: 200,
            ctype: assets::mime(path),
            cache: assets::cache(path),
            body: body.to_vec(),
            cookie: None,
            br: Some(br),
            later: None,
        }
    }

    /// An image Clio showed (S-101): its id is of its bytes, so the browser keeps it.
    fn image(mime: &'static str, body: Vec<u8>) -> Self {
        Self {
            status: 200,
            ctype: mime,
            cache: "private, max-age=31536000, immutable",
            body,
            cookie: None,
            br: None,
            later: None,
        }
    }

    fn into_response(self) -> Response<std::io::Cursor<Vec<u8>>> {
        let mut headers = vec![
            ("Content-Type", self.ctype.to_owned()),
            ("Cache-Control", self.cache.to_owned()),
        ];
        headers.extend(SECURITY.iter().map(|(k, v)| (*k, (*v).to_owned())));
        headers.extend(self.cookie.map(|c| ("Set-Cookie", c)));
        headers.extend(self.br.map(|_| ("Vary", "Accept-Encoding".to_owned())));
        if self.br == Some(true) {
            headers.push(("Content-Encoding", "br".to_owned()));
        }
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
    /// The login of the machine's owner on the tailnet, while the page is served there: the one
    /// person the tailnet lets in. Kept in memory only, never written or logged.
    owner: Option<String>,
    /// How the tailnet reaches the page, while it does.
    through: Option<tailnet::Through>,
    /// This node's own tailnet addresses, read with the owner: from them Tailscale's word on who
    /// sent a request counts for nothing (a program of this machine).
    own_ips: Vec<std::net::IpAddr>,
    /// The fallback port's address, or why the page holds none.
    fallback: Result<std::net::SocketAddr, String>,
    proc: tailnet::Proc,
    log: fn(&str),
    doctor: Arc<Mutex<api::Doctor>>,
    collect: fn(&Dirs) -> Report,
    memory: memory::Explorer,
    parts: parts::Live,
    push: push::Push,
    pusher: push::Run,
    voice: voice::Voice,
    browsers: Arc<browser::Hub>,
    /// The approvals that run now, each apart: they end before the page does.
    apart: Vec<std::thread::JoinHandle<()>>,
}

/// Serves until the page asks to stop or a signal comes. With `opts.tailnet` the page goes on the
/// tailnet too, through its own socket, tried again while Tailscale is not up yet, and comes off
/// it when this ends, however it ends.
pub(crate) fn serve(listener: TcpListener, dirs: Dirs, opts: &Opts) -> Res<Stop> {
    give_up(&listener);
    mkdir_private(&dirs.data.join("web"))?;
    // Held while the page is up (`is_up`).
    let _up = std::fs::File::create(up_file(&dirs)).ok().filter(|f| {
        // One that looks holds it for an instant.
        (0..20).any(|_| {
            super::lock_now(f) || {
                std::thread::sleep(Duration::from_millis(10));
                false
            }
        })
    });
    let http = tiny_http::Server::from_listener(listener, None).map_err(|e| e.to_string())?;
    let mut try_tailnet = opts.tailnet;
    let unix = match try_tailnet.map(|_| listen_at(&sock(&dirs))) {
        Some(Ok(l)) => Some(tiny_http::Server::from_listener(l, None).map_err(|e| e.to_string())?),
        Some(Err(why)) => {
            (opts.log)(&why);
            try_tailnet = None;
            None
        }
        None => None,
    };
    // The fallback port, held while the page may go on the tailnet: what 8443 points at is
    // never left for another program to take.
    let fallback = match try_tailnet.map(|_| tailnet::fallback_port(opts.port)) {
        None => Err(String::new()),
        Some(None) => Err(tr!(
            "no hay puerto tras el {}",
            "no port after {}",
            opts.port
        )),
        Some(Some(p)) => TcpListener::bind((Ipv4Addr::LOCALHOST, p)).map_err(|e| {
            tr!(
                "el puerto {p} de 127.0.0.1 no está libre ({e})",
                "port {p} of 127.0.0.1 is not free ({e})"
            )
        }),
    };
    let fallback_at = fallback
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|l| l.local_addr().map_err(|e| e.to_string()));
    let tcp = match fallback {
        Ok(l) => {
            give_up(&l);
            Some(tiny_http::Server::from_listener(l, None).map_err(|e| e.to_string())?)
        }
        Err(_) => None,
    };
    let model = (opts.model)(&dirs);
    let mut s = Server {
        dirs,
        port: opts.port,
        tailnet: None,
        tailnet_on: opts.tailnet.is_some(),
        owner: None,
        through: None,
        own_ips: Vec::new(),
        fallback: fallback_at,
        proc: opts.proc,
        log: opts.log,
        doctor: Arc::default(),
        collect: opts.doctor,
        memory: memory::Explorer::new(model),
        parts: parts::Live::default(),
        push: push::Push::default(),
        pusher: opts.push,
        voice: voice::Voice::new(fetch::Pins::from_env()),
        browsers: Arc::default(),
        apart: Vec::new(),
    };
    let orders = browser_sock(&s.dirs);
    match listen_at(&orders) {
        Ok(l) => browser::listen(l, &s.browsers, &s.dirs),
        Err(why) => (opts.log)(&why),
    }
    // Each listener hands its requests over, marked with the one they came through, until this
    // ends.
    let (tx, rx) = std::sync::mpsc::channel();
    let done = AtomicBool::new(false);
    let dead = std::sync::OnceLock::new();
    std::thread::scope(|scope| {
        let all = [
            (Some(&http), Via::Local),
            (unix.as_ref(), Via::Sock),
            (tcp.as_ref(), Via::Tcp),
        ];
        for (srv, via) in all {
            let (Some(srv), tx, done, dead) = (srv, tx.clone(), &done, &dead) else {
                continue;
            };
            scope.spawn(move || {
                while !done.load(Ordering::SeqCst) {
                    match srv.recv_timeout(Duration::from_millis(200)) {
                        Ok(Some(rq)) => take_in(rq, via, tx.clone()),
                        Ok(None) => {}
                        // It takes no connection ever again (`tiny_http` stops at the first
                        // `accept` that fails): this ends badly, so the service starts anew.
                        Err(e) => {
                            let _ = dead.set(e.to_string());
                            return opts.stop.store(true, Ordering::SeqCst);
                        }
                    }
                }
            });
        }
        let stop = s.run(&rx, opts, try_tailnet);
        browser::stop(&s.browsers, &orders);
        for t in s.apart.drain(..) {
            let _ = t.join();
        }
        done.store(true, Ordering::SeqCst);
        dead.get().map_or(Ok(stop), |e| {
            Err(tr!(
                "la página dejó de recibir conexiones: {e}",
                "the page stopped taking connections: {e}"
            ))
        })
    })
}

/// A request, the way it came through and its body: `None` for one with no end, or too large.
type Came = (Request, Via, Option<Vec<u8>>);

/// Hands `rq` to the page once its body is here, read in a thread of its own: the page answers one
/// request at a time, and one whose body never comes (a phone that lost its signal, a program that
/// stopped half way) must not hold the others, the turns and the notices. No read timeout on the
/// listener instead: `accept` takes it too, and `tiny_http` stops accepting at its first error.
fn take_in(mut rq: Request, via: Via, tx: std::sync::mpsc::Sender<Came>) {
    if matches!(rq.method(), Method::Get | Method::Head) {
        let _ = tx.send((rq, via, Some(Vec::new())));
        return;
    }
    std::thread::spawn(move || {
        let mut body = Vec::new();
        let whole = rq.body_length().is_none_or(|n| n <= MAX_BODY)
            && rq
                .as_reader()
                .take(MAX_BODY as u64 + 1)
                .read_to_end(&mut body)
                .is_ok()
            && body.len() <= MAX_BODY;
        let _ = tx.send((rq, via, whole.then_some(body)));
    });
}

fn header<'a>(rq: &'a Request, name: &'static str) -> Option<&'a str> {
    rq.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

impl Server {
    fn run(
        &mut self,
        rx: &std::sync::mpsc::Receiver<Came>,
        opts: &Opts,
        mut try_tailnet: Option<tailnet::Run>,
    ) -> Stop {
        let now = std::time::Instant::now;
        let (mut next_try, mut next_owner, mut next_expired) = (now(), now(), now());
        let mut next_tasks = now();
        let mut down: Option<Down> = None;
        let (mut kicked, mut begun) = (HashMap::new(), HashMap::new());
        // Why the page is not on the tailnet, as last said: said again only when it changes.
        let mut said: Option<tailnet::Off> = None;
        loop {
            // The page's messages: a turn started for a channel where they wait and nothing
            // holds it. With none, a new channel begins by itself (S-92).
            if chat::tick(&self.dirs, &mut kicked, opts.turn) {
                super::away::initiative::tick(&self.dirs, &mut begun, opts.turn);
            }
            if now() >= next_tasks {
                super::task_work::tick(&self.dirs);
                next_tasks = now() + TASKS_AGAIN;
            }
            self.push.tick(&self.dirs, opts.push);
            if now() >= next_expired {
                super::away::tell_expired(&self.dirs, super::now_ms());
                next_expired = now() + EXPIRED_AGAIN;
            }
            if let Some(run) = try_tailnet
                && now() >= next_try
            {
                self.try_tailnet(run, opts, &mut said, &mut down);
                if down.is_some() {
                    next_owner = now() + OWNER_AGAIN;
                    try_tailnet = None;
                } else if matches!(said, Some(tailnet::Off::Left(_))) {
                    try_tailnet = None;
                } else {
                    next_try = now() + TAILNET_RETRY;
                }
            }
            // Who owns the machine, again: when Tailscale answers, its word replaces the last.
            if let Some(Down(run)) = down
                && now() >= next_owner
            {
                if let Ok(st) = tailnet::status(run) {
                    self.owner = tailnet::owner(&st);
                    self.own_ips = tailnet::own_ips(&st);
                }
                next_owner = now() + OWNER_AGAIN;
            }
            if opts.stop.load(Ordering::SeqCst) {
                return Stop::Signal;
            }
            // A failed connection is that connection's: the server goes on.
            let Ok((rq, via, body)) = rx.recv_timeout(Duration::from_secs(1)) else {
                continue;
            };
            let path = rq.url().split(['?', '#']).next().unwrap_or("").to_owned();
            if let Some(op @ ("next" | "done" | "leave")) = path.strip_prefix("/api/browser/") {
                self.extension(rq, op, via, body);
                continue;
            }
            let (mut reply, stop) = self.answer(&rq, &path, via, body);
            // The path is whatever the request said: no escape of it reaches the terminal.
            let line = format!("{} {}", rq.method(), sanitize::line(&path));
            let log = opts.log;
            if let Some(work) = reply.later.take() {
                self.apart.retain(|t| !t.is_finished());
                self.apart.push(std::thread::spawn(move || {
                    let reply = work();
                    log(&format!("{line} {}", reply.status));
                    let _ = rq.respond(reply.into_response());
                }));
                continue;
            }
            log(&format!("{line} {}", reply.status));
            if path == voice::FILE && reply.status == 200 {
                self.voice.send(rq, reply);
            } else if stop.is_some() {
                let _ = rq.respond(reply.into_response());
            } else {
                // Apart too: one that takes nothing of its answer holds nobody else.
                std::thread::spawn(move || rq.respond(reply.into_response()));
            }
            if let Some(stop) = stop {
                return stop;
            }
        }
    }

    /// Puts the page on the tailnet (`down` then takes it off), or says why not: in the log, and
    /// for `clio doctor` when Tailscale refused it, once for each new reason.
    fn try_tailnet(
        &mut self,
        run: tailnet::Run,
        opts: &Opts,
        said: &mut Option<tailnet::Off>,
        down: &mut Option<Down>,
    ) {
        let fallback = self.fallback.as_ref().map(std::net::SocketAddr::port);
        let off = tailnet_off(&self.dirs);
        match tailnet::up(
            run,
            self.proc,
            self.port,
            &sock(&self.dirs),
            fallback.map_err(String::as_str),
        ) {
            Ok(on) => {
                (opts.log)(&match on.through {
                    tailnet::Through::Socket => {
                        "clio web: on the tailnet, through its socket".to_owned()
                    }
                    tailnet::Through::Tcp(_) => format!(
                        "clio web: on the tailnet, through 127.0.0.1:{} (Tailscale serves no socket without root): only tailscaled's connections count there",
                        fallback.unwrap_or_default()
                    ),
                });
                let _ = remove(&off);
                *down = Some(Down(run));
                self.tailnet = Some(on.dns);
                self.owner = Some(on.owner);
                self.through = Some(on.through);
                self.own_ips = on.ips;
            }
            Err(why) if said.as_ref() != Some(&why) => {
                let text = sanitize::line(&why.said());
                (opts.log)(&format!("clio web: {text}"));
                let _ = match why {
                    tailnet::Off::Absent(_) => remove(&off),
                    _ => write_private(&off, text.as_bytes()),
                };
                *said = Some(why);
            }
            Err(_) => {}
        }
    }

    /// Where the request is from, as the page's own `Origin`, when it may come in at all: on
    /// 127.0.0.1, with exactly its `Host`; through the way the tailnet reaches the page, with
    /// exactly the tailnet's name (`tailscale serve` sends `localhost` as `Host` to a socket, and
    /// the browser's own as `X-Forwarded-Host`), and only from the machine's owner on another
    /// device of the tailnet. Tailscale's word on who sent it is taken there alone: through its
    /// socket, or through the fallback port on a connection that `tailscaled` opened; on 127.0.0.1
    /// any program could write it, and from this node's own tailnet address any program of this
    /// machine gets it.
    fn site(&self, rq: &Request, via: Via) -> Option<String> {
        match (via, self.through) {
            (Via::Local, _) => {
                let host = format!("127.0.0.1:{}", self.port);
                return (header(rq, "Host") == Some(host.as_str()))
                    .then(|| auth::origin(self.port));
            }
            (Via::Sock, Some(tailnet::Through::Socket)) => {}
            (Via::Tcp, Some(tailnet::Through::Tcp(uid))) => {
                let (peer, at) = (rq.remote_addr()?, self.fallback.as_ref().ok()?);
                if (self.proc.opener)(*peer, *at) != Some(uid) {
                    return None;
                }
            }
            _ => return None,
        }
        let dns = self.tailnet.as_deref()?;
        let name = format!("{dns}:{}", tailnet::PORT);
        let forwarded = rq
            .headers()
            .iter()
            .filter(|h| h.field.equiv("X-Forwarded-For"))
            .map(|h| h.value.as_str());
        (header(rq, "X-Forwarded-Host") == Some(name.as_str())
            && tailnet::from_another_device(forwarded, &self.own_ips)
            && tailnet::is_owner(header(rq, tailnet::LOGIN), self.owner.as_deref()))
        .then(|| tailnet::origin(dns))
    }

    /// A request of the extension's, with its browser's key: none of them is the page's, and its
    /// key opens nothing else. `next` waits, so it is answered apart. Not logged when it is well:
    /// one comes every few seconds.
    fn extension(&self, rq: Request, op: &str, via: Via, body: Option<Vec<u8>>) {
        let site = self.site(&rq, via);
        let from = auth::write_ok(
            header(&rq, "Origin"),
            header(&rq, "Content-Type"),
            browser::ORIGIN,
        );
        let id = (site.is_some() && from && rq.method() == &Method::Post)
            .then(|| header(&rq, browser::HEADER))
            .flatten()
            .and_then(|key| browser::known(&self.dirs, key, via != Via::Local));
        let refused = match (&site, &id, &body) {
            (Some(_), Some(_), Some(_)) => None,
            (Some(_), Some(_), None) => Some(413),
            (Some(_), None, _) if from => Some(401),
            _ => Some(403),
        };
        let (Some(id), None) = (id, refused) else {
            let status = refused.unwrap_or(401);
            (self.log)(&format!("POST /api/browser/{op} {status}"));
            std::thread::spawn(move || {
                rq.respond(Reply::error(status, "forbidden").into_response())
            });
            return;
        };
        let said = serde_json::from_slice(&body.unwrap_or_default()).unwrap_or(Value::Null);
        let hub = Arc::clone(&self.browsers);
        let v = match op {
            "next" => {
                let mut hers = vec![auth::origin(self.port)];
                hers.extend(self.tailnet.as_deref().map(tailnet::origin));
                std::thread::spawn(move || {
                    let v = hub.next(&id, &said, &hers);
                    rq.respond(Reply::json(200, &v).into_response())
                });
                return;
            }
            "done" => {
                hub.done(&id, said);
                Ok(json!({}))
            }
            _ => hub.take_off(&self.dirs, &id).map(|()| json!({})),
        };
        std::thread::spawn(move || rq.respond(Reply::of(v).into_response()));
    }

    fn answer(
        &mut self,
        rq: &Request,
        path: &str,
        via: Via,
        body: Option<Vec<u8>>,
    ) -> (Reply, Option<Stop>) {
        let Some(site) = self.site(rq, via) else {
            return (Reply::error(403, "forbidden"), None);
        };
        let via_tailnet = via != Via::Local;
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
            let br = header(rq, "Accept-Encoding")
                .is_some_and(|v| v.split(',').any(|e| e.trim() == "br"));
            return (static_file(path, br), None);
        }
        if !read && !auth::write_ok(header(rq, "Origin"), header(rq, "Content-Type"), &site) {
            return (Reply::error(403, "forbidden"), None);
        }
        let Some(mut body) = body else {
            return (
                Reply::error(413, words::pick("demasiado grande", "too large")),
                None,
            );
        };
        if (rq.method(), path) == (&Method::Post, "/api/login") {
            return (self.login(&body, via_tailnet), None);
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
        if let (Method::Get, Some(id)) = (rq.method(), path.strip_prefix("/api/image/"))
            && auth::sees(&self.dirs, &tokens, via_tailnet)
        {
            let images = self.dirs.data.join("images");
            return match clio_toolhost::images::get(&images, id) {
                Some((mime, bytes)) => (Reply::image(mime, bytes), None),
                None => (
                    Reply::error(404, words::pick("no existe", "not found")),
                    None,
                ),
            };
        }
        let csrf = header(rq, auth::HEADER).unwrap_or("");
        if !auth::valid(&self.dirs, &tokens, csrf, via_tailnet) {
            return (
                Reply::error(401, words::pick("sin sesión", "no session")),
                None,
            );
        }
        match (rq.method(), path) {
            (Method::Get, "/api/session") => (Reply::json(200, &json!({"ok": true})), None),
            (Method::Get, "/api/state") => {
                let doctor = api::doctor(&self.doctor, &self.dirs, self.collect);
                let mut v = api::state(&self.dirs, doctor);
                // The tailnet's address alone, to open the page on another device: never a code.
                v["tailnet"] = self.tailnet.as_deref().map(tailnet::origin).into();
                (Reply::json(200, &v), None)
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
            (Method::Get, "/api/browser/extension") => (browser::download(), None),
            (Method::Post, p) if api::approves(p) => {
                let (dirs, path) = (self.dirs.clone(), p.to_owned());
                let mut r = Reply::json(200, &Value::Null);
                r.later = Some(Box::new(move || {
                    let v = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let (status, v) = api::approval(&dirs, &path, &v);
                    Reply::json(status, &v)
                }));
                (r, None)
            }
            (m, p) if p == "/api/memory" || p.starts_with("/api/memory/") => {
                let query = rq.url().split_once('?').map_or("", |(_, q)| q);
                let query = query.split('#').next().unwrap_or("");
                (self.memory.answer(&self.dirs, m, p, query, &body), None)
            }
            (m, p) if p == "/api/voice" || p.starts_with("/api/voice/") => {
                let query = rq.url().split_once('?').map_or("", |(_, q)| q);
                (self.voice.answer(&self.dirs, m, p, query, &body), None)
            }
            (m, _) => {
                // A key, a passphrase, a secret's value or a sign-in's address: taken out of the
                // body, which is then zeroed (`api::delicate`).
                if let Some((status, v)) =
                    api::delicate(&self.dirs, &self.parts, m.as_str(), path, &mut body)
                {
                    return (Reply::json(status, &v), None);
                }
                let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let query = rq.url().split_once('?').map_or("", |(_, q)| q);
                let query = query.split('#').next().unwrap_or("");
                let at = (m.as_str(), path);
                match self
                    .push
                    .route(&self.dirs, self.pusher, at, &body, via_tailnet)
                    .or_else(|| parts::route(&self.parts, &self.dirs, m.as_str(), path, &body))
                    .or_else(|| parts::tasks_route(&self.dirs, m.as_str(), path, query))
                    .or_else(|| artifacts::route(&self.dirs, m.as_str(), path, &body))
                    .or_else(|| self.browsers.route(&self.dirs, at, &body, via_tailnet))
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

    /// `POST /api/login`: on 127.0.0.1 `{"code": …}`, a session for the code, once; through the
    /// tailnet's socket (the owner, as `site` checked), a session of the tailnet's, with no code
    /// (the code is never taken there). The cookie goes in its header, the CSRF key in the body:
    /// the page keeps it, and it is never handed out again.
    fn login(&mut self, body: &[u8], via_tailnet: bool) -> Reply {
        if via_tailnet {
            return self.session(true);
        }
        let given = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v["code"].as_str().map(str::to_owned))
            .unwrap_or_default();
        match auth::take(&self.dirs, &given) {
            auth::Login::Ok => self.session(false),
            auth::Login::Refused => Reply::error(
                403,
                words::pick("código equivocado o vencido", "wrong or expired code"),
            ),
            auth::Login::Alarm => {
                self.alarm();
                Reply::error(403, words::pick("el código ya se usó", "the code was used"))
            }
        }
    }

    fn session(&self, tailnet: bool) -> Reply {
        match auth::open(&self.dirs, tailnet) {
            Ok((token, csrf)) => {
                let mut r = Reply::json(200, &json!({ "csrf": csrf }));
                r.cookie = Some(auth::set_cookie(&token));
                r
            }
            Err(e) => Reply::error(500, &e),
        }
    }

    /// The code used again (or another after it): whoever came first may not be the person. The
    /// code is void already (`auth::take`); the sessions opened with a code close, as one of them
    /// may be theirs, and the tailnet's stay (each needs the owner's Tailscale account on every
    /// request, which no code gives). The page goes on; the log and the person's next chat say so.
    fn alarm(&self) {
        let closed = auth::clear_code_sessions(&self.dirs)
            .and_then(|()| push::forget(&self.dirs, true))
            .and_then(|()| browser::forget(&self.dirs, true));
        (self.log)(match closed {
            Ok(()) => {
                "clio web: alarm: the code was used again; it is void and the code's sessions are closed"
            }
            Err(_) => {
                "clio web: alarm: the code was used again; it is void, but the code's sessions could not be closed"
            }
        });
        super::services::notice(
            &self.dirs.data.join("web"),
            "clio web",
            &tr!(
                "El código de entrada de la página se usó por segunda vez (o llegó otro tras el válido): quedó anulado y se cerraron las sesiones abiertas con código; las de tu tailnet siguen. Si no lo abriste tú dos veces, algo en esta máquina leyó el código.",
                "The page's code was used a second time (or another came after the valid one): it is void now and the sessions opened with a code are closed; your tailnet's go on. If you did not open it twice, something on this machine read the code."
            ),
        );
    }
}

/// A file of the page; any other address is one of the page's own routes (`index.html`), but
/// under `assets/`, where a missing file is missing. With `br` (the browser takes Brotli) its
/// compressed copy, when `npm run build` left one.
fn static_file(path: &str, br: bool) -> Reply {
    let rel = match path.trim_start_matches('/') {
        "" => "index.html",
        r if assets::find(r).is_some() => r,
        r if r.starts_with("assets/") => {
            return Reply::error(404, words::pick("no existe", "not found"));
        }
        _ => "index.html",
    };
    if br && let Some(b) = assets::find(&format!("{rel}.br")) {
        return Reply::file(rel, b, true);
    }
    let whole = assets::find(rel).unwrap_or(assets::NOT_BUILT.as_bytes());
    Reply::file(rel, whole, false)
}
