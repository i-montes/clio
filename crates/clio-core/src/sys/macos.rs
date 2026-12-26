//! macOS: no `/proc`; `ps` and `sysctl` from the system's folders.

use std::net::IpAddr;
use std::path::Path;

use super::Listener;

const PS: &str = "/bin/ps";
const SYSCTL: &str = "/usr/sbin/sysctl";

/// macOS's `CLOCK_MONOTONIC` counts suspend.
pub(super) const BOOT_CLOCK: rustix::time::ClockId = rustix::time::ClockId::Monotonic;

/// The output of a system program, trimmed; `None` if it failed or said nothing.
fn said(program: &str, args: &[&str]) -> Option<String> {
    let o = crate::child::command(program).args(args).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout).trim().to_owned();
    (o.status.success() && !s.is_empty()).then_some(s)
}

/// macOS lists its users in Directory Services, not in /etc/passwd: `id` asks it.
pub(super) fn user_name(uid: u32) -> Option<String> {
    said("/usr/bin/id", &["-un", &uid.to_string()])
}

/// `ps` gives the command's path: its last part is the name.
pub(super) fn process_name(pid: u32) -> Option<String> {
    let c = said(PS, &["-o", "comm=", "-p", &pid.to_string()])?;
    let name = c.rsplit('/').next()?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// Its start as `ps` writes it, hashed. `ps` writes it in local time and words: in UTC and the
/// C locale every `clio` reads the same start, whatever its own `TZ` or `LC_TIME`.
pub(super) fn process_start(pid: u32) -> Option<u64> {
    let o = crate::child::command(PS)
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .env_clear()
        .env("TZ", "UTC")
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&o.stdout).trim().to_owned();
    (o.status.success() && !s.is_empty()).then(|| fnv(&s))
}

/// FNV-1a: a hash that stays the same across builds, for a value kept on disk.
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// macOS gives a program's path, not the replaced file a process still runs.
pub(super) fn process_program(_pid: u32) -> Option<std::fs::File> {
    None
}

pub(super) fn process_alive(pid: u32) -> bool {
    process_start(pid).is_some()
}

/// The boot's time names the boot.
pub(super) fn boot_id() -> Option<String> {
    said(SYSCTL, &["-n", "kern.boottime"])
}

/// Every address of every interface, as `ifconfig` lists them.
pub(super) fn local_addrs() -> Vec<IpAddr> {
    said("/sbin/ifconfig", &[]).map_or_else(Vec::new, |t| ifconfig_addrs(&t))
}

/// The `inet` and `inet6` lines of `ifconfig`'s output (`inet6 fe80::1%lo0 …`: the zone goes).
fn ifconfig_addrs(text: &str) -> Vec<IpAddr> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            match w.next()? {
                "inet" | "inet6" => w.next()?.split('%').next()?.parse().ok(),
                _ => None,
            }
        })
        .collect()
}

/// `lsof` lists the TCP sockets that listen, of this user's processes only (no root), with the
/// whole command name (`+c 0`) and in fields: `p` pid, `c` command, `t` IPv4 or IPv6, `n` the
/// address. `None` when `lsof` cannot be run.
pub(super) fn tcp_listeners(name_prefix: &str) -> Option<Vec<Listener>> {
    let o = crate::child::command("/usr/sbin/lsof")
        .args(["+c", "0", "-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pctn"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    // Exit 1 with nothing printed: no socket listens.
    (o.status.success() || o.stdout.is_empty())
        .then(|| lsof_listeners(&String::from_utf8_lossy(&o.stdout), name_prefix))
}

/// The listeners in `lsof -F pctn`'s output, of processes whose name starts with `name_prefix`.
/// `*:8080` is every address of its type.
fn lsof_listeners(text: &str, name_prefix: &str) -> Vec<Listener> {
    let (mut out, mut pid, mut name, mut v6) = (Vec::new(), 0u32, String::new(), false);
    for line in text.lines() {
        let (tag, rest) = line.split_at(line.len().min(1));
        match tag {
            "p" => pid = rest.parse().unwrap_or(0),
            "c" => name = rest.to_owned(),
            "t" => v6 = rest == "IPv6",
            "n" if pid > 0 && name.starts_with(name_prefix) => {
                let Some((host, port)) = rest.rsplit_once(':') else {
                    continue;
                };
                let ip: Option<IpAddr> = match host.trim_start_matches('[').trim_end_matches(']') {
                    "*" if v6 => Some(std::net::Ipv6Addr::UNSPECIFIED.into()),
                    "*" => Some(std::net::Ipv4Addr::UNSPECIFIED.into()),
                    h => h.split('%').next().and_then(|h| h.parse().ok()),
                };
                if let (Some(ip), Ok(port)) = (ip, port.parse()) {
                    out.push(Listener {
                        addr: std::net::SocketAddr::new(ip, port),
                        pid,
                        name: name.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// BSD `script`: the file, then the command and its arguments, run by a shell that sets `umask 077`.
pub(super) fn pty_args(program: &Path, arg: &str, before: &str) -> Vec<std::ffi::OsString> {
    vec![
        "-q".into(),
        "/dev/null".into(),
        "/bin/sh".into(),
        "-c".into(),
        format!("{before}umask 077; exec \"$0\" \"$@\"").into(),
        program.into(),
        arg.into(),
    ]
}

pub(super) fn session_program() -> Option<&'static Path> {
    None
}

/// Without `XDG_RUNTIME_DIR`: `/var/folders/…/T` loses what lies unused for days.
pub(super) const RUNTIME_IN_DATA: bool = true;

pub(super) fn runtime_parent() -> Option<&'static Path> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every interface's addresses: the loopback's, and those of a listing like ifconfig's.
    #[test]
    fn the_machines_addresses_are_listed() {
        let live = local_addrs();
        assert!(live.contains(&IpAddr::from([127, 0, 0, 1])), "{live:?}");
        let t = "lo0: flags=8049<UP,LOOPBACK> mtu 16384\n\tinet 127.0.0.1 netmask 0xff000000\n\
                 \tinet6 fe80::1%lo0 prefixlen 64 scopeid 0x1\nen0: flags=8863<UP>\n\
                 \tether 0a:00:00:00:00:01\n\tinet 203.0.113.7 netmask 0xffffff00 broadcast 203.0.113.255\n";
        let want: Vec<IpAddr> = ["127.0.0.1", "fe80::1", "203.0.113.7"]
            .iter()
            .map(|a| a.parse().unwrap())
            .collect();
        assert_eq!(ifconfig_addrs(t), want);
    }

    // `lsof`'s fields: each process's sockets, its name filtered, every kind of address; and the
    // live one finds a socket this test holds.
    #[test]
    fn the_listening_sockets_come_from_lsof() {
        let t = "p101\nccliod\nf5\ntIPv4\nn127.0.0.1:7070\nf6\ntIPv6\nn[::1]:7071\nf7\ntIPv4\nn*:7072\nf8\ntIPv6\nn*:7073\np202\ncsshd\nf3\ntIPv4\nn*:22\n";
        let got: Vec<(String, u32)> = lsof_listeners(t, "clio")
            .into_iter()
            .map(|l| (l.addr.to_string(), l.pid))
            .collect();
        assert_eq!(
            got,
            [
                ("127.0.0.1:7070".to_owned(), 101),
                ("[::1]:7071".to_owned(), 101),
                ("0.0.0.0:7072".to_owned(), 101),
                ("[::]:7073".to_owned(), 101),
            ]
        );
        assert_eq!(lsof_listeners(t, "").len(), 5);
        if Path::new("/usr/sbin/lsof").is_file() {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            let me = std::process::id();
            let found = tcp_listeners("").unwrap();
            assert!(
                found.iter().any(|x| x.pid == me && x.addr.port() == port),
                "{found:?}"
            );
        }
    }

    // This user has a name, and a uid nobody has has none.
    #[test]
    fn a_user_has_a_name() {
        assert!(user_name(super::super::uid()).is_some_and(|n| !n.is_empty() && !n.contains('\n')));
        assert_eq!(user_name(4_000_000_000), None);
    }

    // S-82: with no /proc (macOS) `ps` tells a living process, the same each time, from a gone one.
    #[test]
    fn ps_tells_a_living_process_from_a_gone_one() {
        let me = process_start(std::process::id());
        assert!(me.is_some());
        assert_eq!(process_start(std::process::id()), me);
        assert_eq!(process_start(u32::MAX), None);
    }
}
