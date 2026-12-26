//! The page on the tailnet (`tailscale serve`, never Funnel, to the page's own socket), with
//! stand-ins for `tailscale`: none of these runs the real one.
#![allow(clippy::unwrap_used)]

use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};
use std::time::Duration;

use serde_json::Value;

use super::super::super::home::Dirs;
use super::super::super::services::tests::dirs_in;
use super::super::tailnet::{self, Off, On, Serve, Through, dns, owner, serve_state};
use super::super::{CODE_TTL, Opts, Stop, auth, open, serve, sock, tailnet_off};
use super::{Got, Running, call, call_sock, doctor_says, stopped};
use clio_brain::memory_link::EmbedModel;

const DNS: &str = "vps.tail1234.ts.net";
const OWNER: &str = "owner@example.com";
const ORIGIN: &str = "https://vps.tail1234.ts.net:8443";
const NAME: &str = "vps.tail1234.ts.net:8443";
/// This node's own tailnet addresses (`status`'s `Self.TailscaleIPs`).
const SELF_V4: &str = "100.79.0.1";
const SELF_V6: &str = "fd7a:115c:a1e0::1";
/// Another device of the tailnet (the owner's phone), as `tailscale serve` names the client.
const PEER_IP: &str = "100.64.0.2";

/// What every stand-in was asked, in order (the tests share it: each takes it under `ONE`).
static CALLS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// The log of the page `start_on` started last.
static TLOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
static ONE: Mutex<()> = Mutex::new(());

/// Tailscale running, the machine owned by `OWNER` (another person shares the tailnet).
fn status() -> String {
    r#"{"BackendState":"Running","Self":{"DNSName":"vps.tail1234.ts.net.","TailscaleIPs":["100.79.0.1","fd7a:115c:a1e0::1"],"UserID":123},"User":{"123":{"LoginName":"owner@example.com"},"456":{"LoginName":"guest@example.com"}}}"#.into()
}

/// The VPS's own: a Funnel on 443 that belongs to something else.
const FUNNEL_443: &str = r#"{"TCP":{"443":{"HTTPS":true}},"Web":{"vps.tail1234.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:7340"}}}},"AllowFunnel":{"vps.tail1234.ts.net:443":true}}"#;

fn record(args: &[&str]) -> String {
    let line = args.join(" ");
    CALLS.lock().unwrap().push(line.clone());
    line
}

type Out = Result<String, String>;

/// Tailscale running, its 443 funnelled to something else and 8443 free.
fn free(args: &[&str]) -> Out {
    match record(args).as_str() {
        "status --json --peers=false" => Ok(status()),
        "serve status --json" => Ok(FUNNEL_443.into()),
        _ => Ok(String::new()),
    }
}

/// What the real `tailscale` 1.104 says to a user that is not root serving a socket.
const NO_ROOT: &str = "sending serve config: 401 Unauthorized: must be root, or be an operator and able to run 'sudo tailscale' to serve a path or Unix socket";

/// `free`, as a user that is not root: no socket served.
fn no_root(args: &[&str]) -> Out {
    match args {
        ["serve", "--bg", _, to] if to.starts_with("unix:") => {
            record(args);
            Err(NO_ROOT.into())
        }
        _ => free(args),
    }
}

/// A tagged machine: no person owns it.
fn tagged(args: &[&str]) -> Out {
    match record(args).as_str() {
        "status --json --peers=false" => {
            Ok(status().replace(r#""UserID":123"#, r#""UserID":123,"Tags":["tag:server"]"#))
        }
        "serve status --json" => Ok("{}".into()),
        _ => Ok(String::new()),
    }
}

/// Port 8443 serves another program.
fn theirs(args: &[&str]) -> Out {
    match record(args).as_str() {
        "status --json --peers=false" => Ok(status()),
        "serve status --json" => Ok(
            r#"{"TCP":{"8443":{"HTTPS":true}},"Web":{"vps.tail1234.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:9999"}}}}}"#
                .into(),
        ),
        _ => Ok(String::new()),
    }
}

/// `tailscaled`'s uid for the stand-in `/proc` (never a test's own).
const TS_UID: u32 = 4_000_000_001;
/// The uid the stand-in `/proc` says opened every connection to the fallback port.
static PEER: AtomicU32 = AtomicU32::new(0);

fn me() -> u32 {
    rustix::process::getuid().as_raw()
}

/// `/proc` with `tailscaled` running as `TS_UID`, and every connection opened by `PEER`.
const FAKE_PROC: tailnet::Proc = tailnet::Proc {
    opener: |_, _| Some(PEER.load(Ordering::SeqCst)),
    tailscaled: || Ok(TS_UID),
};

/// `tailscaled` running as the test's own user.
const SAME_USER: tailnet::Proc = tailnet::Proc {
    opener: |_, _| None,
    tailscaled: || Ok(me()),
};

/// No `tailscaled` (or not Linux).
const NO_TAILSCALED: tailnet::Proc = tailnet::Proc {
    opener: |_, _| None,
    tailscaled: || Err("no tailscaled process found".into()),
};

fn on(through: Through) -> On {
    On {
        dns: DNS.into(),
        owner: OWNER.into(),
        through,
        ips: vec![SELF_V4.parse().unwrap(), SELF_V6.parse().unwrap()],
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
fn before(args: &[&str]) -> Out {
    let p = PAGE.load(Ordering::SeqCst);
    match record(args).as_str() {
        "status --json --peers=false" => Ok(status()),
        "serve status --json" => Ok(serving(&format!("http://127.0.0.1:{p}"))),
        _ => Ok(String::new()),
    }
}

/// `before`, on a tagged machine.
fn before_tagged(args: &[&str]) -> Out {
    match args.join(" ").as_str() {
        "status --json --peers=false" => tagged(args),
        _ => before(args),
    }
}

/// Port 8443 serves the page's socket already.
fn on_sock(args: &[&str]) -> Out {
    match record(args).as_str() {
        "status --json --peers=false" => Ok(status()),
        "serve status --json" => Ok(serving(&format!("unix:{SOCK}"))),
        _ => Ok(String::new()),
    }
}

/// Port 8443 serves the page's fallback (127.0.0.1:`PAGE` + 1) already, and no socket for
/// this user.
fn on_fallback(args: &[&str]) -> Out {
    let p = PAGE.load(Ordering::SeqCst) + 1;
    match args.join(" ").as_str() {
        "serve status --json" => {
            record(args);
            Ok(serving(&format!("http://127.0.0.1:{p}")))
        }
        _ => no_root(args),
    }
}

const HTTPS_OFF: &str = "serve config denied: HTTPS is not enabled for this tailnet";

/// Running, but `serve` fails for another reason (HTTPS off in the tailnet).
fn serve_fails(args: &[&str]) -> Out {
    match record(args).as_str() {
        "status --json --peers=false" => Ok(status()),
        "serve status --json" => Ok("{}".into()),
        _ => Err(HTTPS_OFF.into()),
    }
}

fn none(args: &[&str]) -> Out {
    record(args);
    Err("tailscale: No such file or directory (os error 2)".into())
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

// S-88: Tailscale's identity counts only for a request from another device of the tailnet. The
// client is the last `X-Forwarded-For` value (`tailscaled` sets it; any before it the client may
// have written), and none of this node's own addresses, v4, v6 or v4 mapped into v6. No client,
// one that does not read, or no own addresses to compare with: no.
#[test]
fn tailscales_identity_counts_only_from_another_device() {
    let own = tailnet::own_ips(&status());
    assert_eq!(own.len(), 2);
    let ok = |xff: &[&str]| tailnet::from_another_device(xff.iter().copied(), &own);
    assert!(ok(&[PEER_IP]));
    assert!(ok(&["fd7a:115c:a1e0::2"]));
    // A program of this machine, as `tailscaled` names it.
    for me in [SELF_V4, SELF_V6, "::ffff:100.79.0.1"] {
        assert!(!ok(&[me]), "{me}");
        // Whatever the client wrote before it changes nothing.
        assert!(!ok(&[&format!("{PEER_IP}, {me}")]), "{me}");
        assert!(!ok(&[PEER_IP, me]), "{me}: two headers");
    }
    for bad in [
        &[][..],
        &[""],
        &["not an ip"],
        &["100.64.0.2:443"],
        &["100.64.0.2,"],
    ] {
        assert!(!ok(bad), "{bad:?}");
    }
    assert!(
        !tailnet::from_another_device([PEER_IP], &[]),
        "nothing to compare with"
    );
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
    assert_eq!(s(&old.replace("4321", "4322")), Some(Serve::Fallback));
    for other in [
        // Another socket, another port of 127.0.0.1.
        ours.replace("tailnet.sock", "other.sock"),
        old.replace("4321", "4323"),
        old.replace("4321", "4320"),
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
    let up = |run: tailnet::Run| tailnet::up(run, NO_TAILSCALED, 4321, sock, Ok(4322));
    calls();
    assert_eq!(up(free), Ok(on(Through::Socket)));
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

    let Err(Off::Left(why)) = up(theirs) else {
        panic!("left as it is")
    };
    assert!(why.contains("8443"), "{why}");
    assert!(
        !calls().iter().any(|c| c.starts_with("serve --")),
        "nothing changed"
    );

    // The update: 8443 to the page's port is taken off, then served to the socket.
    PAGE.store(4321, Ordering::SeqCst);
    assert_eq!(up(before), Ok(on(Through::Socket)));
    assert_eq!(
        calls()[2..],
        [
            "serve --https=8443 off".to_owned(),
            format!("serve --bg --https=8443 unix:{SOCK}")
        ]
    );

    // A tagged machine: nobody to let in, so the tailnet is not served (and a `clio` before's
    // 8443 is taken off).
    let Err(Off::Left(why)) = up(tagged) else {
        panic!("left")
    };
    assert!(why.contains("tagged"), "{why}");
    assert!(!calls().iter().any(|c| c.starts_with("serve --")));
    assert!(matches!(up(before_tagged), Err(Off::Left(_))));
    assert_eq!(calls().last().unwrap(), "serve --https=8443 off");

    // Tailscale refused: its own words, apart from no Tailscale at all.
    assert_eq!(up(serve_fails), Err(Off::Refused(HTTPS_OFF.into())));
    assert_eq!(
        calls().last().unwrap(),
        &format!("serve --bg --https=8443 unix:{SOCK}"),
        "no fallback for a refusal that is not about root"
    );
    let Err(Off::Absent(why)) = up(none) else {
        panic!("no Tailscale")
    };
    assert!(why.contains("No such file"), "{why}");
    assert_eq!(calls(), ["status --json --peers=false"]);
}

// Tailscale 1.104 serves a socket only for root: then 8443 goes to the fallback port, once the
// page can tell `tailscaled`'s connections from its own user's; when it cannot, it says why, with
// Tailscale's words, and serves nothing.
#[test]
fn without_root_up_falls_back_to_tcp_only_with_a_tailscaled_of_another_user() {
    let _one = ONE.lock().unwrap();
    let sock = Path::new(SOCK);
    calls();
    assert_eq!(
        tailnet::up(no_root, FAKE_PROC, 4321, sock, Ok(4322)),
        Ok(on(Through::Tcp(TS_UID)))
    );
    assert_eq!(
        calls()[2..],
        [
            format!("serve --bg --https=8443 unix:{SOCK}"),
            "serve --bg --https=8443 http://127.0.0.1:4322".into()
        ],
        "the socket first"
    );
    for (proc, fallback, says) in [
        (SAME_USER, Ok(4322), "own user"),
        (NO_TAILSCALED, Ok(4322), "no tailscaled"),
        (
            FAKE_PROC,
            Err("port 4322 of 127.0.0.1 is not free"),
            "not free",
        ),
    ] {
        let Err(Off::Refused(why)) = tailnet::up(no_root, proc, 4321, sock, fallback) else {
            panic!("{says}")
        };
        assert!(why.contains(says), "{why}");
        assert!(why.contains(NO_ROOT), "Tailscale's own words: {why}");
        assert!(
            !calls().iter().any(|c| c.contains("http://")),
            "nothing served: {says}"
        );
    }
}

// An 8443 that serves the page already is not served again: `up` only reads the name and the
// owner. A fallback the page cannot trust (or does not hold) comes off first.
#[test]
fn up_does_not_serve_again_what_already_serves_the_page() {
    let _one = ONE.lock().unwrap();
    let sock = Path::new(SOCK);
    PAGE.store(4321, Ordering::SeqCst);
    calls();
    let up = |run, proc| tailnet::up(run, proc, 4321, sock, Ok(4322));
    assert_eq!(up(on_sock, NO_TAILSCALED), Ok(on(Through::Socket)));
    assert_eq!(calls().len(), 2, "status and serve status alone");
    assert_eq!(up(on_fallback, FAKE_PROC), Ok(on(Through::Tcp(TS_UID))));
    assert_eq!(calls().len(), 2, "status and serve status alone");

    assert!(matches!(up(on_fallback, SAME_USER), Err(Off::Refused(_))));
    assert_eq!(
        calls()[2..],
        [
            "serve --https=8443 off".to_owned(),
            format!("serve --bg --https=8443 unix:{SOCK}")
        ]
    );
}

// `/proc/net/tcp`: the uid of the open connection from `peer` to `local`, never of one that is
// closing (the kernel shows those as root's, whoever opened them), nor of another connection.
#[cfg(target_os = "linux")]
#[test]
fn the_opener_is_read_from_an_established_connection_only() {
    let at = |s: &str| s.parse::<std::net::SocketAddr>().unwrap();
    let (peer, local) = (at("127.0.0.1:54321"), at("127.0.0.1:7318"));
    let row = |me: &str, to: &str, st: &str, uid: u32| {
        let hex = |a: std::net::SocketAddr| match a.ip() {
            std::net::IpAddr::V4(ip) => {
                format!("{:08X}:{:04X}", u32::from_ne_bytes(ip.octets()), a.port())
            }
            std::net::IpAddr::V6(ip) => {
                let o = ip.octets();
                let w: String = o
                    .chunks(4)
                    .map(|c| format!("{:08X}", u32::from_ne_bytes([c[0], c[1], c[2], c[3]])))
                    .collect();
                format!("{w}:{:04X}", a.port())
            }
        };
        format!(
            "   0: {} {} {st} 00000000:00000000 00:00000000 00000000 {uid:>5}        0 1 1 0 20 4 30 10 -1",
            hex(at(me)),
            hex(at(to))
        )
    };
    let head = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode";
    let table = |rows: &[String]| format!("{head}\n{}\n", rows.join("\n"));
    let opener = |t: &str| tailnet::opener_in(t, peer, local);
    // The page's own end of the same connection, then the peer's.
    let ok = table(&[
        row("127.0.0.1:7318", "127.0.0.1:54321", "01", 1001),
        row("127.0.0.1:54321", "127.0.0.1:7318", "01", 0),
    ]);
    assert_eq!(opener(&ok), Some(0));
    for (t, why) in [
        (
            table(&[row("127.0.0.1:54321", "127.0.0.1:7318", "06", 0)]),
            "TIME_WAIT",
        ),
        (
            table(&[row("127.0.0.1:54321", "127.0.0.1:7318", "05", 0)]),
            "FIN_WAIT2",
        ),
        (
            table(&[row("127.0.0.1:54322", "127.0.0.1:7318", "01", 0)]),
            "another port",
        ),
        (
            table(&[row("127.0.0.1:7318", "127.0.0.1:54321", "01", 0)]),
            "the page's end",
        ),
        (String::new(), "empty"),
    ] {
        assert_eq!(opener(&t), None, "{why}");
    }
    // `tcp6`, with the address mapped from IPv4.
    let v6 = table(&[row(
        "[::ffff:127.0.0.1]:54321",
        "[::ffff:127.0.0.1]:7318",
        "01",
        7,
    )]);
    assert_eq!(opener(&v6), Some(7));
}

// The real `/proc`: this test's own connection is its own uid's.
#[cfg(target_os = "linux")]
#[test]
fn the_real_proc_says_who_opened_a_connection() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let c = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (_s, peer) = l.accept().unwrap();
    assert_eq!(peer, c.local_addr().unwrap());
    let opener = tailnet::PROC.opener;
    assert_eq!(opener(peer, l.local_addr().unwrap()), Some(me()));
}

// `tailscaled`'s uid: one user for every process of that name, or none to trust.
#[cfg(target_os = "linux")]
#[test]
fn tailscaled_is_one_user_or_none() {
    let t = tempfile::tempdir().unwrap();
    let pid = |n: u32, comm: &str, uid: u32| {
        let p = t.path().join(n.to_string());
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("comm"), format!("{comm}\n")).unwrap();
        let status = format!("Name:\t{comm}\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n");
        std::fs::write(p.join("status"), status).unwrap();
    };
    assert!(tailnet::tailscaled_in(t.path()).is_err(), "none");
    pid(1, "systemd", 0);
    pid(1253, "tailscaled", 0);
    pid(2000, "clio", 1001);
    assert_eq!(tailnet::tailscaled_in(t.path()), Ok(0));
    // Anyone may name a process `tailscaled`.
    pid(2001, "tailscaled", 1002);
    assert!(tailnet::tailscaled_in(t.path()).is_err(), "two users");
}

/// A page served with `tailnet` (a stand-in `tailscale`) and a stop flag the test holds, on a
/// port of its own, in `d` (with a fresh code).
fn start_on(d: &Dirs, tailnet: Option<tailnet::Run>, stop: Arc<AtomicBool>) -> Running {
    // A port whose next one (the fallback's) is free too.
    let l = loop {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let next = l.local_addr().unwrap().port().checked_add(1);
        if next.is_some_and(|p| TcpListener::bind(("127.0.0.1", p)).is_ok()) {
            break l;
        }
    };
    let port = l.local_addr().unwrap().port();
    PAGE.store(port, Ordering::SeqCst);
    let secret = auth::mint(d, CODE_TTL).unwrap();
    TLOG.lock().unwrap().clear();
    let opts = Opts {
        port,
        doctor: doctor_says,
        log: |l| TLOG.lock().unwrap().push(l.to_owned()),
        model: |_| EmbedModel::none(),
        tailnet,
        proc: FAKE_PROC,
        stop,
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
    let mut h = vec![("X-Forwarded-Host", NAME), ("X-Forwarded-For", PEER_IP)];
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
fn later(args: &[&str]) -> Out {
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
    assert_eq!(call(r.port, "GET", "/", &[], "").status, 200);
    UP.store(true, Ordering::SeqCst);
    assert!(on_tailnet(&d), "{:?}", calls());
    stop.store(true, Ordering::SeqCst);
    assert_eq!(stopped(r), Stop::Signal);
    assert_eq!(calls().last().unwrap(), "serve --https=8443 off");
    // No Tailscale is said once (not at each try), and is no refusal for the doctor.
    let log = TLOG.lock().unwrap().clone();
    let absent = log.iter().filter(|l| l.contains("no Tailscale")).count();
    assert_eq!(absent, 1, "{log:?}");
    assert!(
        log.iter().any(|l| l.contains("through its socket")),
        "{log:?}"
    );
    assert!(!tailnet_off(&d).exists());
}

/// A request to the fallback port as `tailscale serve` sends it (the browser's name as `Host`
/// and `X-Forwarded-Host`), on a connection the stand-in `/proc` says `PEER` opened.
fn via_tcp(
    r: &Running,
    method: &str,
    path: &str,
    login: Option<&str>,
    more: &[(&str, &str)],
    body: &str,
) -> Got {
    let mut h = vec![
        ("Host", NAME),
        ("X-Forwarded-Host", NAME),
        ("X-Forwarded-For", PEER_IP),
    ];
    h.extend(login.map(|l| (tailnet::LOGIN, l)));
    h.extend_from_slice(more);
    call(r.port + 1, method, path, &h, body)
}

// S-88: when Tailscale serves no socket for this user, 8443 goes to the fallback port, where
// Tailscale's word counts only on a connection that `tailscaled` opened (as `/proc` says), never
// on one of the page's own user (any program of the person's, the model's commands among them);
// and there too only the owner comes in.
#[test]
fn through_the_fallback_only_tailscaleds_connections_take_the_header() {
    let _one = ONE.lock().unwrap();
    let d = dirs();
    let stop = Arc::new(AtomicBool::new(false));
    PEER.store(TS_UID, Ordering::SeqCst);
    let r = start_on(&d, Some(no_root), stop.clone());
    let up = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        via_tcp(&r, "GET", "/", Some(OWNER), &[], "").status == 200
    });
    assert!(up, "{:?} {:?}", calls(), TLOG.lock().unwrap());
    let fallback = format!("through 127.0.0.1:{}", r.port + 1);
    assert!(
        TLOG.lock().unwrap().iter().any(|l| l.contains(&fallback)),
        "{:?}",
        TLOG.lock().unwrap()
    );
    let ask = [("Origin", ORIGIN), JSON];

    // Opened by the page's own user: Tailscale's word is anyone's there.
    PEER.store(me(), Ordering::SeqCst);
    assert_eq!(via_tcp(&r, "GET", "/", Some(OWNER), &[], "").status, 403);
    let got = via_tcp(&r, "POST", "/api/login", Some(OWNER), &ask, "{}");
    assert_eq!(got.status, 403);
    assert!(got.header("Set-Cookie").is_none());

    // Opened by `tailscaled`, but not for the owner: nothing.
    PEER.store(TS_UID, Ordering::SeqCst);
    for login in [None, Some("guest@example.com"), Some("")] {
        assert_eq!(
            via_tcp(&r, "GET", "/", login, &[], "").status,
            403,
            "{login:?}"
        );
        let got = via_tcp(&r, "POST", "/api/login", login, &ask, "{}");
        assert_eq!(got.status, 403, "{login:?}");
        assert!(got.header("Set-Cookie").is_none());
    }

    // The owner, through `tailscaled`: a session of the tailnet's, good there alone.
    let (cookie, csrf) = session_of(&via_tcp(&r, "POST", "/api/login", Some(OWNER), &ask, "{}"));
    let with = [("Cookie", cookie.as_str()), (auth::HEADER, csrf.as_str())];
    assert_eq!(
        via_tcp(&r, "GET", "/api/state", Some(OWNER), &with, "").status,
        200
    );
    assert_eq!(call(r.port, "GET", "/api/state", &with, "").status, 401);
    // The session on a connection of the page's own user: nothing.
    PEER.store(me(), Ordering::SeqCst);
    assert_eq!(
        via_tcp(&r, "GET", "/api/state", Some(OWNER), &with, "").status,
        403
    );
    // The socket is not how the tailnet comes now: nothing through it.
    assert_eq!(via(&d, "GET", "/", Some(OWNER), &[], "").status, 403);
    stop.store(true, Ordering::SeqCst);
    assert_eq!(stopped(r), Stop::Signal);
    assert_eq!(calls().last().unwrap(), "serve --https=8443 off");
}

// Tailscale's refusal goes to the log with its own words once, not at every try, and to the file
// `clio doctor` reads; the page stays on 127.0.0.1 and tries again.
#[test]
fn a_refusal_is_said_once_with_tailscales_words() {
    let _one = ONE.lock().unwrap();
    let d = dirs();
    let stop = Arc::new(AtomicBool::new(false));
    calls();
    let r = start_on(&d, Some(serve_fails), stop.clone());
    // Each request turns the page's loop once more, and each turn tries again (at once in tests).
    for _ in 0..5 {
        assert_eq!(call(r.port, "GET", "/", &[], "").status, 200);
    }
    stop.store(true, Ordering::SeqCst);
    assert_eq!(stopped(r), Stop::Signal);
    let did = calls();
    let tries = did.iter().filter(|c| c.starts_with("serve --bg")).count();
    assert!(tries >= 2, "{did:?}");
    assert!(
        !did.iter().any(|c| c.ends_with(" off")),
        "nothing to take off"
    );
    let log = TLOG.lock().unwrap().clone();
    let said = log.iter().filter(|l| l.contains(HTTPS_OFF)).count();
    assert_eq!(said, 1, "{log:?}");
    let file = std::fs::read_to_string(tailnet_off(&d)).unwrap();
    assert!(file.contains(HTTPS_OFF), "{file}");
}

// A new tailnet serves nothing until its owner allows it, once: the real CLI (1.104) says where on
// its standard output and then waits there, or ends well having served nothing. Both are a refusal
// with that address, at once; the address is taken alone, with nothing a terminal would act on.
#[test]
fn a_tailnet_that_must_be_allowed_first_says_where() {
    const AT: &str = "https://login.tailscale.com/f/serve?node=nAbC123CNTRL";
    let t = tempfile::tempdir().unwrap();
    for then in ["exec sleep 30", "exit 0"] {
        let p = t.path().join("tailscale");
        let body = format!(
            "#!/bin/sh\nprintf '\\nServe is not enabled on your tailnet.\\nTo enable, visit:\\n\\n         {AT}\\n\\n'\n{then}\n"
        );
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t0 = std::time::Instant::now();
        let why = tailnet::run_at(&p, &["serve", "--bg"]).unwrap_err();
        assert!(t0.elapsed() < Duration::from_secs(4), "{then}");
        assert!(why.starts_with("Serve is not enabled"), "{why}");
        assert_eq!(tailnet::to_allow(&why), Some(AT));
    }
    assert_eq!(tailnet::to_allow(&format!("({AT})\u{1b}[2J")), Some(AT));
    assert_eq!(tailnet::to_allow(HTTPS_OFF), None);
}

// Where to sign in, from Tailscale's own status: an https address and nothing else.
#[test]
fn the_sign_in_address_is_tailscales_own() {
    let at = |url: &str| {
        tailnet::sign_in_at(&format!(
            r#"{{"BackendState":"NeedsLogin","AuthURL":{url:?}}}"#
        ))
    };
    let url = "https://login.tailscale.com/a/1a2b3c";
    assert_eq!(at(url).as_deref(), Some(url));
    for no in ["", "http://login.tailscale.com/a/1", "https://x/\t"] {
        assert_eq!(at(no), None, "{no:?}");
    }
    assert_eq!(tailnet::sign_in_at(&status()), None);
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
    let said = open(
        &d,
        exe,
        Some(&sc),
        None,
        false,
        true,
        Duration::from_secs(2),
    )
    .unwrap();
    assert!(said.contains(&format!("  {ORIGIN}\n")), "{said}");
    assert!(said.contains("Tailscale account"), "{said}");
    // On a terminal, what the phone needs; the chat's notes keep to the address.
    assert!(said.contains("needs the Tailscale app"), "{said}");
    let chat = open(
        &d,
        exe,
        Some(&sc),
        None,
        false,
        false,
        Duration::from_secs(2),
    );
    assert!(!chat.unwrap().contains("the Tailscale app"));
    for not in ["login#", "ssh -L", "127.0.0.1", "2 minutes"] {
        assert!(!said.contains(not), "{not}: {said}");
    }
}

// S-88: through the socket and through the fallback alike, Tailscale's identity counts only for a
// request from another device of the tailnet: a program of this machine that reaches its tailnet
// address (Tailscale names it as the owner) gets nothing, not with an `X-Forwarded-For` of its
// own put in front, nor with none.
#[test]
fn the_owner_from_this_machine_itself_does_not_come_in() {
    let _one = ONE.lock().unwrap();
    PEER.store(TS_UID, Ordering::SeqCst);
    for (run, fallback) in [(free as tailnet::Run, false), (no_root, true)] {
        let d = dirs();
        let stop = Arc::new(AtomicBool::new(false));
        let r = start_on(&d, Some(run), stop.clone());
        let ask = |more: &[(&str, &str)], method: &str, path: &str| {
            if fallback {
                via_tcp(&r, method, path, Some(OWNER), more, "{}")
            } else {
                via(&d, method, path, Some(OWNER), more, "{}")
            }
        };
        let up = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            ask(&[], "GET", "/").status == 200
        });
        assert!(up, "{:?} {:?}", calls(), TLOG.lock().unwrap());
        let login = [("Origin", ORIGIN), JSON];
        let front = format!("{PEER_IP}, {SELF_V4}");
        for me in [SELF_V4, SELF_V6, "::ffff:100.79.0.1", front.as_str()] {
            let xff = [("X-Forwarded-For", me)];
            assert_eq!(ask(&xff, "GET", "/").status, 403, "{me}");
            let mut more = login.to_vec();
            more.extend(xff);
            let got = ask(&more, "POST", "/api/login");
            assert_eq!(got.status, 403, "{me}");
            assert!(got.header("Set-Cookie").is_none());
        }
        // No `X-Forwarded-For` at all: nothing.
        let h = [
            ("Host", NAME),
            ("X-Forwarded-Host", NAME),
            (tailnet::LOGIN, OWNER),
        ];
        let none = if fallback {
            call(r.port + 1, "GET", "/", &h, "")
        } else {
            call_sock(&sock(&d), "GET", "/", &h[1..], "")
        };
        assert_eq!(none.status, 403, "fallback: {fallback}");
        // From another device: in.
        assert_eq!(ask(&login, "POST", "/api/login").status, 200);
        stop.store(true, Ordering::SeqCst);
        assert_eq!(stopped(r), Stop::Signal);
    }
}

// A phone that stops taking the voice model holds its own download and nothing else: with four
// like it the page still answers, a fifth download is told to wait, and their places come back.
#[test]
fn a_stuck_download_of_the_voice_model_does_not_hold_the_page() {
    use std::io::{Read, Write};
    const PIECE: &str = "/api/voice/file?name=weights-000.bin&at=0";
    let _one = ONE.lock().unwrap();
    let d = dirs();
    let model = d
        .home
        .join(".cache/clio-models/cohere-transcribe-2-nano-g128");
    std::fs::create_dir_all(&model).unwrap();
    std::fs::write(model.join("weights-000.bin"), vec![7u8; 3 << 20]).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let r = start_on(&d, Some(free), stop.clone());
    assert!(on_tailnet(&d));
    let ask = [("Origin", ORIGIN), JSON];
    let (cookie, csrf) = session_of(&via(&d, "POST", "/api/login", Some(OWNER), &ask, "{}"));
    let with = [("Cookie", cookie.as_str()), (auth::HEADER, csrf.as_str())];
    let get = |path: &str| via(&d, "GET", path, Some(OWNER), &with, "").status;

    let stuck: Vec<_> = (0..4)
        .map(|_| {
            let mut s = std::os::unix::net::UnixStream::connect(sock(&d)).unwrap();
            write!(
                s,
                "GET {PIECE} HTTP/1.1\r\nHost: localhost\r\nX-Forwarded-Host: {NAME}\r\n\
                 X-Forwarded-For: {PEER_IP}\r\n{}: {OWNER}\r\nCookie: {cookie}\r\n{}: {csrf}\r\n\r\n",
                tailnet::LOGIN,
                auth::HEADER
            )
            .unwrap();
            // Its answer began, and it takes no more of it.
            let mut head = [0u8; 12];
            s.read_exact(&mut head).unwrap();
            assert_eq!(&head, b"HTTP/1.1 200");
            s
        })
        .collect();
    let from = std::time::Instant::now();
    assert_eq!(get("/api/state"), 200);
    assert!(from.elapsed() < Duration::from_secs(10));
    assert_eq!(get(PIECE), 503);

    drop(stuck);
    let back = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        get(PIECE) == 200
    });
    assert!(back, "the places did not come back");
    stop.store(true, Ordering::SeqCst);
    assert_eq!(stopped(r), Stop::Signal);
}
