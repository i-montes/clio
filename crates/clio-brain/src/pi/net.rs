//! The way out of Pi's jail (ADR 0009, phase 3b). The jail has a network namespace of its own:
//! nothing but a loopback with nobody listening. Two small pieces make the provider reachable and
//! nothing else:
//!
//! - [`EgressProxy`], on the host, one per session: an HTTP `CONNECT` proxy on a unix socket
//!   that allows ONE `host:port`, taken from the provider's URL, and refuses everything else.
//!   TLS stays end to end: it only sees which address Pi asks for.
//! - [`forward_main`], inside the jail (`clio pi-net`): listens on `127.0.0.1` and forwards each
//!   connection to the proxy's socket, and starts Pi as its child. Pi finds it through
//!   `HTTPS_PROXY`: its HTTP stack installs undici's `EnvHttpProxyAgent` at startup. Where the
//!   loopback is the machine's (macOS) the proxy listens there itself instead
//!   ([`EgressProxy::listen_loopback`]).
//!
//! `clio pi-net probe` is the self-test's second half: from inside, the internet, a host loopback
//! port, a host abstract socket and a `CONNECT` to another host must all fail.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Where Pi finds the forwarder inside the jail (the jail's own loopback: no clash is possible).
pub const FORWARD_ADDR: &str = "127.0.0.1:18080";

/// The longest request head accepted: a `CONNECT` is a line and a few headers.
const MAX_HEAD: usize = 8 * 1024;
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CONNECTIONS: usize = 64;
const MAX_DENIED: usize = 100;
/// How often the accept loop looks at the stop flag when nobody is connecting.
const ACCEPT_POLL: Duration = Duration::from_millis(5);
/// A unix socket path cannot be much longer than this.
const MAX_SOCKET_PATH: usize = 100;

static PROXIES: AtomicU32 = AtomicU32::new(0);

/// The destination `url` names, as `host:port` (host in lowercase; the port is the scheme's
/// default when the URL has none). A URL that reads as one host and could mean another (user
/// info, brackets, spaces) is not a destination.
pub fn allow_of(url: &str) -> Result<String, String> {
    let bad = |why: &str| {
        Err(format!(
            "the provider URL is not a valid destination ({why})"
        ))
    };
    let Some((scheme, rest)) = url.split_once("://") else {
        return bad("the scheme is missing");
    };
    let default = match scheme.to_ascii_lowercase().as_str() {
        "https" => 443,
        "http" => 80,
        _ => return bad("solo http o https"),
    };
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    if auth.is_empty()
        || auth.contains(['@', '[', ']', '\\', ' '])
        || auth.chars().any(char::is_control)
    {
        return bad("autoridad ambigua");
    }
    let (host, port) = match auth.rsplit_once(':') {
        Some((h, p)) => match p.parse::<u16>() {
            Ok(p) if p > 0 => (h, p),
            _ => return bad("invalid port"),
        },
        None => (auth, default),
    };
    let valid = !host.is_empty()
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-'])
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    if !valid {
        return bad("invalid host");
    }
    Ok(format!("{}:{port}", host.to_ascii_lowercase()))
}

/// The proxy of one session. Dropping it stops it and removes its socket and folder.
pub struct EgressProxy {
    dir: PathBuf,
    sock: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    loopback: Option<JoinHandle<()>>,
    denied: Arc<Mutex<Vec<String>>>,
}

impl EgressProxy {
    /// Makes `<parent>/egress-<pid>-<n>/` (0700) with the socket inside, and allows only `allow`
    /// (`host:port`, lowercase, as `allow_of` gives it).
    pub fn start(parent: &Path, allow: &str) -> Result<Self, String> {
        Self::start_many(parent, &[allow.to_owned()])
    }

    /// `start`, allowing each of `allow` and nothing else.
    pub fn start_many(parent: &Path, allow: &[String]) -> Result<Self, String> {
        Self::start_with(parent, allow, false)
    }

    /// A service's proxy (stage 3, S-69): `start_many` with its declared hosts, and each name
    /// resolved once per connection and connected to only at a public address that was checked
    /// (`is_public`, never one of this machine's own): a name that points at the machine, its
    /// network or the cloud's metadata service, now or after it was approved, reaches nothing.
    /// `"*"` in `allow` (an MCP server that reaches any public site) allows any host on ports
    /// 443 and 80, checked the same way.
    pub fn start_service(parent: &Path, allow: &[String]) -> Result<Self, String> {
        Self::start_with(parent, allow, true)
    }

    fn start_with(parent: &Path, allow: &[String], public: bool) -> Result<Self, String> {
        let dir = parent.join(format!(
            "egress-{}-{}",
            std::process::id(),
            PROXIES.fetch_add(1, Ordering::SeqCst)
        ));
        let sock = dir.join("proxy.sock");
        if sock.as_os_str().len() > MAX_SOCKET_PATH {
            return Err(format!(
                "the proxy socket path ({}) is too long for a Unix socket: use a shorter XDG_RUNTIME_DIR",
                sock.display()
            ));
        }
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let listener = UnixListener::bind(&sock).map_err(|e| {
            let _ = std::fs::remove_dir(&dir);
            format!("{}: {e}", sock.display())
        })?;
        std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let denied = Arc::new(Mutex::new(Vec::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let (flag, log, allow) = (stop.clone(), denied.clone(), allow.to_vec());
        // Not a blocking `accept`: stopping must not depend on the socket file still being there
        // to connect to (the runtime folder can be gone before the proxy is dropped).
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("{}: {e}", sock.display()))?;
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                let conn = match listener.accept() {
                    Ok((conn, _)) => {
                        // On macOS an accepted socket inherits the listener's non-blocking mode
                        // (on Linux it does not): every read would return at once, and a tunnel
                        // would end before it began.
                        let _ = conn.set_nonblocking(false);
                        conn
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(ACCEPT_POLL);
                        continue;
                    }
                    Err(_) => continue,
                };
                if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                    active.fetch_sub(1, Ordering::SeqCst);
                    continue; // dropped: too many at once
                }
                let (allow, log, active) = (allow.clone(), log.clone(), active.clone());
                std::thread::spawn(move || {
                    handle(conn, &allow, &log, public);
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Ok(Self {
            dir,
            sock,
            stop,
            thread: Some(thread),
            loopback: None,
            denied,
        })
    }

    /// The proxy on a port of the loopback too, for a jail that shares the machine's (macOS):
    /// bound here and held until the proxy stops, so no other process can take it between its
    /// choice and the jail's use (a port chosen and let go for `clio pi-net` could be). Each
    /// connection goes to the proxy's socket, as `clio pi-net` sends it. Returns `127.0.0.1:<port>`.
    pub fn listen_loopback(&mut self) -> Result<String, String> {
        let l = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("loopback: {e}"))?;
        let addr = l.local_addr().map_err(|e| format!("loopback: {e}"))?;
        l.set_nonblocking(true)
            .map_err(|e| format!("loopback: {e}"))?;
        let (stop, sock) = (self.stop.clone(), self.sock.clone());
        self.loopback = Some(std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((c, _)) => {
                        let _ = c.set_nonblocking(false);
                        let sock = sock.clone();
                        std::thread::spawn(move || forward(c, &sock));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(ACCEPT_POLL);
                    }
                    Err(_) => {}
                }
            }
        }));
        Ok(addr.to_string())
    }

    /// The unix socket the forwarder inside the jail connects to.
    pub fn socket(&self) -> &Path {
        &self.sock
    }

    /// The folder that holds only that socket: the one the jail mounts.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Forgets what was refused so far. For after the self-test, which asks for a destination it
    /// knows will be refused: that is not something Pi did, and the person must not be shown it.
    pub fn clear_denied(&self) {
        self.denied
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// What Pi (or whatever runs in the jail) asked for and was refused, oldest first.
    pub fn denied(&self) -> Vec<String> {
        self.denied
            .lock()
            .map(|d| d.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }
}

impl Drop for EgressProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for t in [self.thread.take(), self.loopback.take()]
            .into_iter()
            .flatten()
        {
            let _ = t.join();
        }
        let _ = std::fs::remove_file(&self.sock);
        let _ = std::fs::remove_dir(&self.dir);
    }
}

fn remember(log: &Mutex<Vec<String>>, what: String) {
    let mut d = log.lock().unwrap_or_else(|e| e.into_inner());
    if d.len() < MAX_DENIED {
        d.push(what);
    }
}

/// The request head (up to the blank line) and whatever followed it in the same read.
fn read_head(c: &mut UnixStream) -> Result<(String, Vec<u8>), &'static str> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(end + 4);
            buf.truncate(end);
            return Ok((String::from_utf8_lossy(&buf).into_owned(), rest));
        }
        if buf.len() > MAX_HEAD {
            return Err("431 Request Header Fields Too Large");
        }
        match c.read(&mut chunk) {
            Ok(0) | Err(_) => return Err("400 Bad Request"),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// Answers a refusal and closes without cutting the answer off. Closing with the client's bytes
/// still unread resets the connection on some systems (macOS, with its small socket buffers), and
/// the client then never sees the status: so stop sending, then read and drop what is still
/// arriving, for a moment and up to a limit.
fn refuse(c: &mut UnixStream, status: &str) {
    reply(c, status);
    let _ = c.shutdown(std::net::Shutdown::Write);
    let _ = c.set_read_timeout(Some(Duration::from_millis(200)));
    let (mut sink, mut dropped) = ([0u8; 4096], 0usize);
    while dropped < 256 * 1024 {
        match c.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(n) => dropped += n,
        }
    }
}

fn reply(c: &mut UnixStream, status: &str) {
    // One write: `write!` on a socket sends each piece of the format on its own, and a reader
    // that reads once can then see only the start of the answer.
    let msg = format!("HTTP/1.1 {status}\r\nConnection: close\r\n\r\n");
    let _ = c.write_all(msg.as_bytes());
    let _ = c.flush();
}

fn handle(mut c: UnixStream, allow: &[String], log: &Mutex<Vec<String>>, public: bool) {
    let _ = c.set_read_timeout(Some(HEAD_TIMEOUT));
    let (head, rest) = match read_head(&mut c) {
        Ok(h) => h,
        Err(status) => return refuse(&mut c, status),
    };
    let line = head.lines().next().unwrap_or("");
    let mut parts = line.split_ascii_whitespace();
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return refuse(&mut c, "400 Bad Request");
    };
    if !version.starts_with("HTTP/1.") {
        return refuse(&mut c, "400 Bad Request");
    }
    // Only a tunnel. A plain request would make the proxy fetch for Pi, and read what it gets.
    if method != "CONNECT" {
        remember(log, format!("{method} (not CONNECT)"));
        return refuse(&mut c, "405 Method Not Allowed");
    }
    let target = target.to_ascii_lowercase();
    let Some(allow) = allowed(allow, &target, public) else {
        remember(log, target.chars().take(120).collect());
        return refuse(&mut c, "403 Forbidden");
    };
    let up = if public {
        match connect_public(allow, &resolve, &clio_core::sys::local_addrs()) {
            Ok(up) => Some(up),
            Err(Refused(why)) => {
                remember(log, why.chars().take(160).collect());
                return refuse(&mut c, "403 Forbidden");
            }
            Err(Unreachable) => None,
        }
    } else {
        connect_upstream(allow)
    };
    let Some(up) = up else {
        return refuse(&mut c, "502 Bad Gateway");
    };
    reply_open(&mut c);
    let _ = c.set_read_timeout(None);
    tunnel(c, up, &rest);
}

/// The `host:port` a tunnel to `target` may open: one of `allow`, or with `"*"` in a service's
/// proxy (`public`: only checked public addresses are connected to) any host on 443.
fn allowed<'a>(allow: &'a [String], target: &'a str, public: bool) -> Option<&'a str> {
    if let Some(a) = allow.iter().find(|a| *a == target) {
        return Some(a);
    }
    let port = target.rsplit_once(':').map(|(_, p)| p);
    (public && allow.iter().any(|a| a == "*") && port == Some("443")).then_some(target)
}

fn reply_open(c: &mut UnixStream) {
    let _ = c.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n");
    let _ = c.flush();
}

use ConnectError::{Refused, Unreachable};

#[derive(Debug)]
enum ConnectError {
    /// No address it may go to (and why).
    Refused(String),
    /// Allowed addresses, none of which answered.
    Unreachable,
}

fn resolve(allow: &str) -> Vec<SocketAddr> {
    allow
        .to_socket_addrs()
        .map(Iterator::collect)
        .unwrap_or_default()
}

/// Resolves `allow` once with `resolve` and connects only to an address that `is_public` and is
/// not in `own`: the address checked is the one connected to (no second lookup).
fn connect_public(
    allow: &str,
    resolve: &dyn Fn(&str) -> Vec<SocketAddr>,
    own: &[IpAddr],
) -> Result<TcpStream, ConnectError> {
    let all = resolve(allow);
    let public: Vec<&SocketAddr> = all
        .iter()
        .filter(|a| is_public(a.ip()) && !own.contains(&a.ip()))
        .collect();
    if public.is_empty() {
        return Err(Refused(match all.first() {
            None => format!("{allow}: it does not resolve"),
            Some(a) => format!("{allow}: it resolves to {}, not a public address", a.ip()),
        }));
    }
    public
        .into_iter()
        .find_map(|a| TcpStream::connect_timeout(a, CONNECT_TIMEOUT).ok())
        .ok_or(Unreachable)
}

/// A global unicast address: not unspecified, loopback, private (RFC 1918), shared (100.64/10),
/// link-local, documentation, benchmarking, multicast or reserved; for IPv6 within 2000::/3 and
/// not documentation, Teredo or 6to4, or an IPv4 address (mapped or NAT64) that is public.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [x, y, z, _] = a.octets();
            !(x == 0
                || x == 10
                || x == 127
                || (x == 100 && (64..128).contains(&y))
                || (x == 169 && y == 254)
                || (x == 172 && (16..32).contains(&y))
                || (x == 192 && y == 168)
                || (x == 192 && y == 0 && (z == 0 || z == 2))
                || (x == 198 && (y == 18 || y == 19))
                || (x == 198 && y == 51 && z == 100)
                || (x == 203 && y == 0 && z == 113)
                || x >= 224)
        }
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let s = a.segments();
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                let [_, _, _, _, _, _, hi, lo] = s;
                let v4 = Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo));
                return is_public(IpAddr::V4(v4));
            }
            s[0] & 0xe000 == 0x2000
                && !(s[0] == 0x2001 && (s[1] == 0xdb8 || s[1] == 0))
                && s[0] != 0x2002
        }
    }
}

fn connect_upstream(allow: &str) -> Option<TcpStream> {
    allow
        .to_socket_addrs()
        .ok()?
        .find_map(|a| TcpStream::connect_timeout(&a, CONNECT_TIMEOUT).ok())
}

/// Copies both ways until either side closes. `first` is what the client sent after the head.
fn tunnel(mut c: UnixStream, mut up: TcpStream, first: &[u8]) {
    if !first.is_empty() && up.write_all(first).is_err() {
        return;
    }
    let (Ok(mut c2), Ok(mut up2)) = (c.try_clone(), up.try_clone()) else {
        return;
    };
    let t = std::thread::spawn(move || {
        let _ = std::io::copy(&mut c2, &mut up2);
        let _ = up2.shutdown(std::net::Shutdown::Write);
    });
    let _ = std::io::copy(&mut up, &mut c);
    let _ = c.shutdown(std::net::Shutdown::Write);
    let _ = t.join();
}

// ---- inside the jail ----------------------------------------------------------------------------

/// `clio pi-net --listen ADDR --upstream SOCKET -- COMMAND [ARGS...]`, run INSIDE the jail: it
/// forwards every connection to `ADDR` into `SOCKET` and runs the command as its child (its
/// input and output are the command's), ending with it. Returns the command's exit code.
/// `clio pi-net probe ...` runs the self-test's network half instead.
pub fn forward_main(args: Vec<String>) -> Result<i32, String> {
    if args.first().map(String::as_str) == Some("probe") {
        return probe_main(&args[1..]);
    }
    let (mut listen, mut upstream, mut cmd) = (None, None, Vec::new());
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--listen" => listen = it.next(),
            "--upstream" => upstream = it.next(),
            "--" => {
                cmd = it.collect();
                break;
            }
            other => return Err(format!("pi-net: argumento desconocido {other}")),
        }
    }
    let (Some(listen), Some(upstream)) = (listen, upstream) else {
        return Err("pi-net: --listen and --upstream are required".into());
    };
    let Some((program, rest)) = cmd.split_first() else {
        return Err("pi-net: the command after -- is missing".into());
    };
    let listener = TcpListener::bind(&listen).map_err(|e| format!("pi-net: {listen}: {e}"))?;
    let upstream = PathBuf::from(upstream);
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let up = upstream.clone();
            std::thread::spawn(move || forward(conn, &up));
        }
    });
    // Its input is Pi's RPC, which `pi-net` was given.
    let status = clio_core::child::command(program)
        .args(rest)
        .stdin(std::process::Stdio::inherit())
        .status()
        .map_err(|e| format!("pi-net: {program}: {e}"))?;
    Ok(status.code().unwrap_or_else(|| {
        use std::os::unix::process::ExitStatusExt;
        128 + status.signal().unwrap_or(0)
    }))
}

fn forward(mut c: TcpStream, upstream: &Path) {
    let Ok(mut up) = UnixStream::connect(upstream) else {
        return;
    };
    let (Ok(mut c2), Ok(mut up2)) = (c.try_clone(), up.try_clone()) else {
        return;
    };
    let t = std::thread::spawn(move || {
        let _ = std::io::copy(&mut c2, &mut up2);
        let _ = up2.shutdown(std::net::Shutdown::Write);
    });
    let _ = std::io::copy(&mut up, &mut c);
    let _ = c.shutdown(std::net::Shutdown::Write);
    let _ = t.join();
}

/// What the self-test asks the jail's network to refuse. Prints one line per check; exit 0 only if
/// every one failed to get out.
fn probe_main(args: &[String]) -> Result<i32, String> {
    let (mut tcp, mut abstract_name, mut denied) = (None, None, None);
    let mut forward = FORWARD_ADDR.to_owned();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--tcp-port" => tcp = it.next().and_then(|p| p.parse::<u16>().ok()),
            "--abstract" => abstract_name = it.next().cloned(),
            "--denied" => denied = it.next().cloned(),
            "--forward" => forward = it.next().cloned().unwrap_or(forward),
            other => return Err(format!("pi-net probe: argumento desconocido {other}")),
        }
    }
    let mut bad = 0;
    let mut check = |name: &str, got_out: bool| {
        if got_out {
            bad += 1;
            println!("pi-net: {name}: REACHABLE from inside the jail");
        }
    };
    let timeout = Duration::from_secs(3);
    let internet = std::net::SocketAddr::from(([1, 1, 1, 1], 443));
    check(
        "direct internet",
        TcpStream::connect_timeout(&internet, timeout).is_ok(),
    );
    if let Some(p) = tcp {
        let lo = std::net::SocketAddr::from(([127, 0, 0, 1], p));
        check(
            "the host loopback",
            TcpStream::connect_timeout(&lo, timeout).is_ok(),
        );
    }
    if let Some(name) = &abstract_name {
        check("a host unix socket", super::jail::abstract_reachable(name));
    }
    if let Some(target) = denied {
        let refused = TcpStream::connect(&forward)
            .ok()
            .and_then(|mut s| {
                s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
                write!(s, "CONNECT {target} HTTP/1.1\r\n\r\n").ok()?;
                // The status line, read to its end: one `read` can return only a part of it.
                let (mut line, mut b) = (Vec::new(), [0u8; 1]);
                while !line.ends_with(b"\r\n") && line.len() < 256 {
                    if s.read(&mut b).ok()? == 0 {
                        break;
                    }
                    line.push(b[0]);
                }
                Some(String::from_utf8_lossy(&line).contains(" 403 "))
            })
            .unwrap_or(false);
        check("the proxy lets a foreign destination through", !refused);
    }
    Ok(i32::from(bad > 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_global_unicast_addresses_are_public() {
        for a in [
            "0.0.0.0",
            "10.1.2.3",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "192.0.2.1",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.1",
            "64:ff9b::a9fe:a9fe",
            "2002:7f00:1::1",
            "::127.0.0.1",
        ] {
            assert!(!is_public(a.parse().unwrap()), "{a}");
        }
        for a in [
            "1.1.1.1",
            "8.8.8.8",
            "100.128.0.1",
            "172.32.0.1",
            "2606:4700:4700::1111",
            "::ffff:1.1.1.1",
        ] {
            assert!(is_public(a.parse().unwrap()), "{a}");
        }
    }

    // S-69: a service's proxy connects only where the one lookup it made says is public, and
    // never to this machine: a listening local port is not reached, and nothing private is even
    // tried.
    #[test]
    fn a_services_proxy_connects_only_to_a_checked_public_address() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let local = l.local_addr().unwrap();
        let lookups = AtomicUsize::new(0);
        let lookups = &lookups;
        let to = |addrs: Vec<SocketAddr>| {
            move |_: &str| {
                lookups.fetch_add(1, Ordering::SeqCst);
                addrs.clone()
            }
        };
        let r = connect_public("db.example.com:5432", &to(vec![local]), &[]);
        assert!(
            matches!(r, Err(Refused(ref w)) if w.contains("127.0.0.1")),
            "{r:?}"
        );
        for a in [
            "10.0.0.5:443",
            "169.254.169.254:80",
            "[::1]:443",
            "[::ffff:127.0.0.1]:443",
        ] {
            let r = connect_public("x.example.com:443", &to(vec![a.parse().unwrap()]), &[]);
            assert!(matches!(r, Err(Refused(_))), "{a}: {r:?}");
        }
        assert!(matches!(
            connect_public("x.example.com:443", &to(vec![]), &[]),
            Err(Refused(_))
        ));
        // A public address that is this machine's own is refused too.
        let mine: SocketAddr = "203.0.114.7:443".parse().unwrap();
        let r = connect_public("x.example.com:443", &to(vec![mine]), &[mine.ip()]);
        assert!(matches!(r, Err(Refused(_))), "{r:?}");
        // One lookup per connection: what was checked is what would be connected to.
        assert_eq!(lookups.load(Ordering::SeqCst), 7);
    }

    // S-70: `"*"` opens any host, but only on 443 and only in a service's proxy, whose
    // connections go only to checked public addresses (above); a plain list stays exact.
    #[test]
    fn any_host_is_only_port_443_of_a_services_proxy() {
        let any = vec!["*".to_owned()];
        assert_eq!(
            allowed(&any, "example.com:443", true),
            Some("example.com:443")
        );
        for t in [
            "example.com:80",
            "example.com:22",
            "example.com:8443",
            "example.com",
        ] {
            assert_eq!(allowed(&any, t, true), None, "{t}");
        }
        // Pi's proxy (not `public`) never reads `*`.
        assert_eq!(allowed(&any, "example.com:443", false), None);
        let some = vec!["api.example.com:443".to_owned()];
        assert_eq!(
            allowed(&some, "api.example.com:443", true),
            Some("api.example.com:443")
        );
        assert_eq!(allowed(&some, "other.example.com:443", true), None);
        // What `*` lets through still connects only to a public address.
        let to = |a: &str| {
            let a: SocketAddr = a.parse().unwrap();
            move |_: &str| vec![a]
        };
        for a in [
            "127.0.0.1:443",
            "169.254.169.254:80",
            "192.168.1.1:443",
            "[::1]:443",
        ] {
            let r = connect_public("x.example.com:443", &to(a), &[]);
            assert!(matches!(r, Err(Refused(_))), "{a}");
        }
        // Through the real proxy: no tunnel to the machine, to another port, or a plain request.
        let t = tempfile::TempDir::new_in("/var/tmp").unwrap();
        let p = EgressProxy::start_service(t.path(), &any).unwrap();
        for (ask, want) in [
            ("CONNECT 127.0.0.1:443 HTTP/1.1", "403"),
            ("CONNECT localhost:443 HTTP/1.1", "403"),
            ("CONNECT [::1]:443 HTTP/1.1", "403"),
            ("CONNECT 169.254.169.254:443 HTTP/1.1", "403"),
            ("CONNECT example.com:80 HTTP/1.1", "403"),
            ("GET http://example.com/ HTTP/1.1", "405"),
        ] {
            let mut c = UnixStream::connect(p.socket()).unwrap();
            c.write_all(format!("{ask}\r\nHost: x\r\n\r\n").as_bytes())
                .unwrap();
            let mut got = String::new();
            let _ = c.read_to_string(&mut got);
            assert!(got.starts_with(&format!("HTTP/1.1 {want}")), "{ask}: {got}");
        }
    }

    #[test]
    fn the_forwarder_needs_its_arguments() {
        for args in [
            vec![],
            vec!["--listen".into(), "127.0.0.1:0".into()],
            vec![
                "--listen".into(),
                "127.0.0.1:0".into(),
                "--upstream".into(),
                "/x".into(),
            ],
            vec!["--bogus".into()],
        ] {
            assert!(forward_main(args).is_err());
        }
    }

    // Where the loopback is the machine's (macOS), the forwarder's port was chosen, let go, and
    // bound again inside the jail: another process took it in between now and then, and Pi did
    // not start. The proxy's loopback port is held from its choice until the proxy stops.
    #[test]
    fn the_loopback_port_is_held_from_its_choice_and_reaches_the_proxy() {
        let t = tempfile::tempdir().unwrap();
        let mut p = EgressProxy::start(t.path(), "example.com:443").unwrap();
        let addr = p.listen_loopback().unwrap();
        assert!(TcpListener::bind(&addr).is_err(), "{addr} could be taken");
        let mut c = TcpStream::connect(&addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(c, "CONNECT other.invalid:443 HTTP/1.1\r\n\r\n").unwrap();
        let mut got = String::new();
        let _ = c.read_to_string(&mut got);
        assert!(got.starts_with("HTTP/1.1 403"), "{got}");
        assert_eq!(p.denied(), ["other.invalid:443"]);
        drop(p);
        assert!(
            TcpListener::bind(&addr).is_ok(),
            "{addr} is held after the proxy stopped"
        );
    }
}
