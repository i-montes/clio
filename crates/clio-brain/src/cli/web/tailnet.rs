//! The page on the machine's tailnet: `tailscale serve` (never Funnel) proxies
//! `https://<machine>.<tailnet>.ts.net:8443` to the page's own Unix socket
//! (`<data>/web/tailnet.sock`, 0600) while `clio web` runs. Tailscale says who sends each request
//! (`Tailscale-User-Login`, after deleting any the browser sent), and only what comes through that
//! socket trusts it: on 127.0.0.1 any local program could write it. Tailscale serves a socket only
//! for root (1.104), so for anyone else the page falls back to a port of its own on 127.0.0.1
//! (its port + 1), where only the connections that `tailscaled` opened (as `/proc` says, a user
//! that is not the page's) trust it. Without Tailscale, without a person who owns the machine on
//! the tailnet, or when Tailscale refuses, the page stays on 127.0.0.1 alone, and says why once.

use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

/// The tailnet port of the page.
pub(crate) const PORT: u16 = 8443;
/// Who sent a request through `tailscale serve`, as Tailscale says it.
pub(crate) const LOGIN: &str = "Tailscale-User-Login";
/// A `tailscaled` that hangs does not hang `clio web`.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Runs `tailscale` with these arguments: its output when it ended well in time, or what it said
/// when it did not (a test's own, so none runs the real one).
pub(crate) type Run = fn(&[&str]) -> Result<String, String>;

/// The real `tailscale`, from `PATH`, killed after [`TIMEOUT`].
pub(crate) fn tailscale(args: &[&str]) -> Result<String, String> {
    use std::process::Stdio;
    let mut child = clio_core::child::command("tailscale")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("tailscale: {e}"))?;
    let out = child.stdout.take().map(drain);
    let err = child.stderr.take().map(drain);
    let text = |h: Option<std::thread::JoinHandle<String>>| {
        h.and_then(|h| h.join().ok()).unwrap_or_default()
    };
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => return Ok(text(out)),
            Ok(Some(st)) => {
                let said = text(err).trim().to_owned();
                return Err(if said.is_empty() {
                    format!("tailscale {}: {st}", args.join(" "))
                } else {
                    said
                });
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "tailscale {}: no answer in {} s",
                    args.join(" "),
                    TIMEOUT.as_secs()
                ));
            }
        }
    }
}

fn drain(mut p: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = p.read_to_string(&mut s);
        s
    })
}

/// The machine's tailnet name, from `tailscale status --json`, when Tailscale is running.
pub(crate) fn dns(status: &str) -> Option<String> {
    let v: Value = serde_json::from_str(status).ok()?;
    if v["BackendState"] != "Running" {
        return None;
    }
    let name = v["Self"]["DNSName"].as_str()?.trim_end_matches('.');
    let ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    ok.then(|| name.to_ascii_lowercase())
}

/// The login of the person who owns this machine on the tailnet (`User[Self.UserID].LoginName`
/// of `tailscale status --json`): none for a tagged machine, which no person owns.
pub(crate) fn owner(status: &str) -> Option<String> {
    let v: Value = serde_json::from_str(status).ok()?;
    let me = &v["Self"];
    if me["Tags"].as_array().is_some_and(|t| !t.is_empty()) {
        return None;
    }
    let Value::Number(id) = &me["UserID"] else {
        return None;
    };
    let login = v["User"][id.to_string()]["LoginName"].as_str()?;
    (!login.is_empty() && login != "tagged-devices").then(|| login.to_owned())
}

/// `login` (a request's `Tailscale-User-Login`) is the machine's owner: never just anyone on the
/// tailnet, which may be shared.
// shortcut: Tailscale Q-encodes a login that is not ASCII, which then never matches (fails
// closed); decode RFC 2047 here if a person with such a login needs the tailnet.
pub(crate) fn is_owner(login: Option<&str>, owner: Option<&str>) -> bool {
    matches!((login, owner), (Some(l), Some(o)) if !o.is_empty() && l == o)
}

/// This node's own tailnet addresses (`Self.TailscaleIPs` of `tailscale status --json`).
pub(crate) fn own_ips(status: &str) -> Vec<IpAddr> {
    let v: Value = serde_json::from_str(status).unwrap_or_default();
    v["Self"]["TailscaleIPs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|ip| ip.as_str()?.parse::<IpAddr>().ok())
        .map(|ip| ip.to_canonical())
        .collect()
}

/// The request comes from another device of the tailnet, so Tailscale's word on who sent it may
/// count: the client `tailscale serve` names (the last `X-Forwarded-For` value, the one
/// `tailscaled` sets; any before it the client may have written) is none of this node's own
/// addresses (`own`). Tailscale names this node's owner for a program of this same machine that
/// reaches its tailnet address (its name, its IPs, v4 or v6): that comes in with the code, as on
/// 127.0.0.1. No client, one that does not read, or no addresses to compare with: no.
pub(crate) fn from_another_device<'a>(
    forwarded: impl IntoIterator<Item = &'a str>,
    own: &[IpAddr],
) -> bool {
    let client = forwarded
        .into_iter()
        .last()
        .and_then(|v| v.rsplit(',').next()?.trim().parse::<IpAddr>().ok());
    client.is_some_and(|ip| !own.is_empty() && !own.contains(&ip.to_canonical()))
}

/// What the tailnet's port 8443 serves now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Serve {
    Free,
    /// This page's socket, exactly as `up` sets it.
    Ours,
    /// This page's fallback port (its port + 1), exactly as `up` sets it.
    Fallback,
    /// This page's 127.0.0.1 port, as a `clio` before the socket set it: `up` replaces it.
    Before,
    /// Anything else: left as it is.
    Theirs,
}

/// From `tailscale serve status --json`: only the entries of port 8443 count.
pub(crate) fn serve_state(status: &str, dns: &str, port: u16, sock: &Path) -> Option<Serve> {
    let v: Value = if status.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(status).ok()?
    };
    let of_8443 = |m: &Value| -> Value {
        let keep = |k: &str| k == PORT.to_string() || k.ends_with(&format!(":{PORT}"));
        let m = m.as_object().map(|o| {
            o.iter()
                .filter(|(k, _)| keep(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect::<Map<_, _>>()
        });
        Value::Object(m.unwrap_or_default())
    };
    let now = json!([
        of_8443(&v["TCP"]),
        of_8443(&v["Web"]),
        of_8443(&v["AllowFunnel"])
    ]);
    let ours = |to: String| {
        json!([
            {PORT.to_string(): {"HTTPS": true}},
            {format!("{dns}:{PORT}"): {"Handlers": {"/": {"Proxy": to}}}},
            {},
        ])
    };
    Some(if now == json!([{}, {}, {}]) {
        Serve::Free
    } else if now == ours(target(sock)) {
        Serve::Ours
    } else if fallback_port(port).is_some_and(|p| now == ours(local(p))) {
        Serve::Fallback
    } else if now == ours(local(port)) {
        Serve::Before
    } else {
        Serve::Theirs
    })
}

pub(crate) fn target(sock: &Path) -> String {
    format!("unix:{}", sock.display())
}

fn local(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// The fallback's port, beside the page's: where `tailscale serve` sends the tailnet when it
/// serves no socket for this user (Tailscale lets only root do that).
pub(crate) fn fallback_port(port: u16) -> Option<u16> {
    port.checked_add(1)
}

/// The page's address on the tailnet.
pub(crate) fn origin(dns: &str) -> String {
    format!("https://{dns}:{PORT}")
}

/// Tailscale's own status, when it answers.
pub(crate) fn status(run: Run) -> Result<String, String> {
    run(&["status", "--json", "--peers=false"])
}

/// The tailnet name, Tailscale's status and what its port 8443 serves, or why Tailscale gave
/// none (not there, not connected).
fn state(run: Run, port: u16, sock: &Path) -> Result<(String, String, Serve), String> {
    let st = status(run)?;
    let dns = dns(&st)
        .ok_or_else(|| crate::tr!("Tailscale no está conectado", "Tailscale is not connected"))?;
    let serve = run(&["serve", "status", "--json"])?;
    let serve = serve_state(&serve, &dns, port, sock)
        .ok_or_else(|| "tailscale serve status --json: not JSON".to_owned())?;
    Ok((dns, st, serve))
}

/// The tailnet name, when its port 8443 serves this page already (its socket or its fallback).
pub(crate) fn served_to(run: Run, port: u16, sock: &Path) -> Option<String> {
    let (dns, _, s) = state(run, port, sock).ok()?;
    matches!(s, Serve::Ours | Serve::Fallback).then_some(dns)
}

/// What `/proc` says, for the fallback (a test's own).
#[derive(Clone, Copy)]
pub(crate) struct Proc {
    /// The uid of the socket that opened the TCP connection `peer` → `local` on this machine,
    /// while it is open.
    pub opener: fn(SocketAddr, SocketAddr) -> Option<u32>,
    /// The uid `tailscaled` runs as, or why none can be trusted.
    pub tailscaled: fn() -> Result<u32, String>,
}

/// The real `/proc`.
pub(crate) const PROC: Proc = Proc { opener, tailscaled };

/// `/proc`; in a debug build with the tests' system (`CLIO_TEST_SYSTEM`), its `proc` folder.
fn proc_root() -> PathBuf {
    super::super::setup::test_system().map_or_else(|| PathBuf::from("/proc"), |s| s.join("proc"))
}

fn opener(peer: SocketAddr, local: SocketAddr) -> Option<u32> {
    let root = proc_root();
    ["net/tcp", "net/tcp6"].into_iter().find_map(|t| {
        let table = std::fs::read_to_string(root.join(t)).ok()?;
        opener_in(&table, peer, local)
    })
}

/// In a table of `/proc/net/tcp` (or `tcp6`): the uid of the established connection whose own
/// end is `peer` and whose other end is `local`. One that is closing counts for nothing: the
/// kernel shows those as root's, whoever opened them.
pub(crate) fn opener_in(table: &str, peer: SocketAddr, local: SocketAddr) -> Option<u32> {
    let (peer, local) = (canonical(peer), canonical(local));
    table.lines().skip(1).find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let (Some(me), Some(to), Some(&"01"), Some(uid)) = (f.get(1), f.get(2), f.get(3), f.get(7))
        else {
            return None;
        };
        (proc_addr(me)? == peer && proc_addr(to)? == local)
            .then(|| uid.parse().ok())
            .flatten()
    })
}

fn canonical(a: SocketAddr) -> SocketAddr {
    SocketAddr::new(a.ip().to_canonical(), a.port())
}

/// An address of `/proc/net/tcp*` (`0100007F:1C95`: the address's 32-bit words in this
/// machine's byte order, then the port).
fn proc_addr(s: &str) -> Option<SocketAddr> {
    let (ip, port) = s.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let mut bytes = Vec::new();
    for i in (0..ip.len()).step_by(8) {
        bytes.extend(
            u32::from_str_radix(ip.get(i..i + 8)?, 16)
                .ok()?
                .to_ne_bytes(),
        );
    }
    let ip = match <[u8; 4]>::try_from(bytes.as_slice()) {
        Ok(v4) => IpAddr::from(v4),
        Err(_) => IpAddr::from(<[u8; 16]>::try_from(bytes.as_slice()).ok()?),
    };
    Some(canonical(SocketAddr::new(ip, port)))
}

fn tailscaled() -> Result<u32, String> {
    // shortcut: no `/proc` elsewhere, so no fallback; macOS keeps the socket alone. Read who
    // opened a connection there (`lsof`, `proc_pidinfo`) if its Tailscale refuses the socket too.
    if !cfg!(target_os = "linux") {
        return Err(crate::tr!(
            "el respaldo existe solo en Linux",
            "the fallback exists on Linux only"
        ));
    }
    tailscaled_in(&proc_root())
}

/// The one uid every process named `tailscaled` under `root` (`/proc`) runs as. Any process may
/// take that name: two of them with different users trust neither.
pub(crate) fn tailscaled_in(root: &Path) -> Result<u32, String> {
    let mut uids = std::collections::BTreeSet::new();
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let comm = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default();
        if comm.trim_end() != "tailscaled" {
            continue;
        }
        let status = std::fs::read_to_string(e.path().join("status")).unwrap_or_default();
        // Its effective uid, the one its sockets carry.
        let uid = status
            .lines()
            .find_map(|l| l.strip_prefix("Uid:"))
            .and_then(|u| u.split_whitespace().nth(1)?.parse::<u32>().ok());
        uids.extend(uid);
    }
    let mut uids = uids.into_iter();
    match (uids.next(), uids.next()) {
        (Some(uid), None) => Ok(uid),
        (None, _) => Err(crate::tr!(
            "no encuentro el proceso tailscaled",
            "no tailscaled process found"
        )),
        _ => Err(crate::tr!(
            "hay procesos llamados tailscaled de usuarios distintos",
            "processes named tailscaled run as different users"
        )),
    }
}

/// How the tailnet reaches the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Through {
    /// Its socket: whatever comes through it is Tailscale's.
    Socket,
    /// Its fallback port: only the connections `tailscaled` opened, as this uid.
    Tcp(u32),
}

/// The page on the tailnet.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct On {
    pub dns: String,
    pub owner: String,
    pub through: Through,
    /// This node's own tailnet addresses: Tailscale's word does not count from them.
    pub ips: Vec<IpAddr>,
}

/// Why the page is not on the tailnet.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Off {
    /// No Tailscale here, or not connected: tried again.
    Absent(String),
    /// Tailscale refused to serve the page: tried again.
    Refused(String),
    /// Port 8443 serves something else, or no person owns the machine: left as it is.
    Left(String),
}

impl Off {
    /// What the service's log (and `clio doctor`) says, once.
    pub(crate) fn said(&self) -> String {
        match self {
            Self::Absent(why) => crate::tr!(
                "sin Tailscale ({why}): la página queda solo en esta máquina y lo intenta de nuevo cada 30 s",
                "no Tailscale ({why}): the page stays on this machine only and tries again every 30 s"
            ),
            Self::Refused(why) => crate::tr!(
                "Tailscale no sirvió la página ({why}): queda solo en esta máquina y lo intenta de nuevo cada 30 s",
                "Tailscale did not serve the page ({why}): it stays on this machine only and tries again every 30 s"
            ),
            Self::Left(why) => why.clone(),
        }
    }
}

/// Puts the page on the tailnet: through its socket `sock`, or, when Tailscale serves no socket
/// for this user, through its fallback port (`fallback`: the port the page holds, or why it holds
/// none). Take it down with [`down`]. An 8443 that already serves the page is not served again;
/// one that points at a port of 127.0.0.1 the page cannot use (a `clio` before this one's, a
/// fallback it cannot trust) comes off first: any program may listen there.
pub(crate) fn up(
    run: Run,
    proc: Proc,
    port: u16,
    sock: &Path,
    fallback: Result<u16, &str>,
) -> Result<On, Off> {
    let (dns, st, serve) = state(run, port, sock).map_err(Off::Absent)?;
    let (owner, ips) = (owner(&st), own_ips(&st));
    if serve == Serve::Theirs {
        return Err(Off::Left(crate::tr!(
            "El puerto {PORT} de Tailscale ya sirve otra cosa: la página queda solo en esta máquina.",
            "Tailscale's port {PORT} already serves something else: the page stays on this machine only."
        )));
    }
    let Some(owner) = owner else {
        if matches!(serve, Serve::Before | Serve::Fallback) {
            down(run);
        }
        return Err(Off::Left(crate::tr!(
            "Esta máquina no es de una persona en la tailnet (tiene etiquetas): la página queda solo en esta máquina.",
            "No person owns this machine on the tailnet (it is tagged): the page stays on this machine only."
        )));
    };
    let through = match serve {
        Serve::Ours => Through::Socket,
        Serve::Fallback => match trusted(proc, fallback) {
            Ok((_, uid)) => Through::Tcp(uid),
            Err(_) => {
                down(run);
                serve_now(run, proc, sock, fallback)?
            }
        },
        Serve::Before => {
            down(run);
            serve_now(run, proc, sock, fallback)?
        }
        Serve::Free | Serve::Theirs => serve_now(run, proc, sock, fallback)?,
    };
    Ok(On {
        dns,
        owner,
        through,
        ips,
    })
}

/// `tailscale serve` of 8443 to the socket; when Tailscale lets only root do that, to the
/// fallback port.
fn serve_now(
    run: Run,
    proc: Proc,
    sock: &Path,
    fallback: Result<u16, &str>,
) -> Result<Through, Off> {
    let https = format!("--https={PORT}");
    let why = match run(&["serve", "--bg", &https, &target(sock)]) {
        Ok(_) => return Ok(Through::Socket),
        Err(why) if !why.contains("must be root") => return Err(Off::Refused(why)),
        Err(why) => why,
    };
    let (port, uid) = trusted(proc, fallback).map_err(|no| {
        Off::Refused(crate::tr!(
            "{why}; y el respaldo por 127.0.0.1 no sirve: {no}",
            "{why}; and the fallback through 127.0.0.1 does not work: {no}"
        ))
    })?;
    run(&["serve", "--bg", &https, &local(port)]).map_err(Off::Refused)?;
    Ok(Through::Tcp(uid))
}

/// The fallback's port and `tailscaled`'s uid, when the page can tell `tailscaled`'s connections
/// from any other program's: not when it runs as the page's own user.
fn trusted(proc: Proc, fallback: Result<u16, &str>) -> Result<(u16, u32), String> {
    let port = fallback.map_err(str::to_owned)?;
    let uid = (proc.tailscaled)()?;
    if uid == rustix::process::getuid().as_raw() {
        return Err(crate::tr!(
            "tailscaled corre con el mismo usuario que la página, así que sus conexiones no se distinguen de las de cualquier programa tuyo",
            "tailscaled runs as the page's own user, so its connections cannot be told from any program of yours"
        ));
    }
    Ok((port, uid))
}

/// Takes the page off the tailnet (port 8443 alone).
pub(crate) fn down(run: Run) {
    let _ = run(&["serve", &format!("--https={PORT}"), "off"]);
}
