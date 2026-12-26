//! Linux: `/proc`, `/etc/passwd`, util-linux's `setsid`.

use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;

use super::Listener;

/// Where `setsid(1)` (util-linux) is looked for; never the `PATH`.
const SETSID: [&str; 2] = ["/usr/bin/setsid", "/bin/setsid"];

/// Linux counts suspend in `CLOCK_BOOTTIME`, not in `CLOCK_MONOTONIC`.
pub(super) const BOOT_CLOCK: rustix::time::ClockId = rustix::time::ClockId::Boottime;

pub(super) fn user_name(uid: u32) -> Option<String> {
    name_in(&fs::read_to_string("/etc/passwd").ok()?, uid)
}

/// The name of `uid` in a `passwd` text: the first field of the line whose third field it is.
fn name_in(passwd: &str, uid: u32) -> Option<String> {
    let uid = uid.to_string();
    passwd
        .lines()
        .map(|l| l.split(':').collect::<Vec<_>>())
        .find(|f| f.get(2) == Some(&uid.as_str()))
        .map(|f| f[0].to_owned())
}

pub(super) fn process_name(pid: u32) -> Option<String> {
    let c = fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(c.trim().to_owned())
}

pub(super) fn process_start(pid: u32) -> Option<u64> {
    start_of(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// Field 22 of `/proc/<pid>/stat` (the start, in clock ticks since boot), read after the name's
/// last `)`: a name may hold spaces and parentheses.
fn start_of(stat: &str) -> Option<u64> {
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

pub(super) fn process_program(pid: u32) -> Option<fs::File> {
    fs::File::open(format!("/proc/{pid}/exe")).ok()
}

pub(super) fn process_alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

pub(super) fn boot_id() -> Option<String> {
    fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()
}

/// `/proc/net/fib_trie`'s local addresses, and `/proc/net/if_inet6`'s.
pub(super) fn local_addrs() -> Vec<IpAddr> {
    let mut out = Vec::new();
    if let Ok(t) = fs::read_to_string("/proc/net/fib_trie") {
        let mut last = None;
        for l in t.lines().map(str::trim) {
            if let Some(a) = l.strip_prefix("|-- ").or_else(|| l.strip_prefix("+-- ")) {
                last = a.split('/').next().and_then(|a| a.parse::<Ipv4Addr>().ok());
            } else if l == "/32 host LOCAL"
                && let Some(a) = last
            {
                out.push(IpAddr::V4(a));
            }
        }
    }
    if let Ok(t) = fs::read_to_string("/proc/net/if_inet6") {
        out.extend(
            t.lines()
                .filter_map(|l| u128::from_str_radix(l.split_whitespace().next()?, 16).ok())
                .map(|n| IpAddr::V6(Ipv6Addr::from(n))),
        );
    }
    out
}

/// `/proc/net/tcp` and `tcp6`'s listening sockets, matched by inode to the open files of the
/// processes named `name_prefix…`.
pub(super) fn tcp_listeners(name_prefix: &str) -> Option<Vec<Listener>> {
    let mut by_inode: Vec<(String, SocketAddr)> = Vec::new();
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(text) = fs::read_to_string(file) {
            by_inode.extend(listening(&text));
        }
    }
    let mut out = Vec::new();
    let procs = fs::read_dir("/proc").ok()?;
    for p in procs.filter_map(Result::ok) {
        let Some(pid) = p.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let path = p.path();
        let Ok(comm) = fs::read_to_string(path.join("comm")) else {
            continue;
        };
        let name = comm.trim();
        if !name.starts_with(name_prefix) {
            continue;
        }
        let Ok(fds) = fs::read_dir(path.join("fd")) else {
            continue;
        };
        for fd in fds.filter_map(Result::ok) {
            let Ok(t) = fs::read_link(fd.path()) else {
                continue;
            };
            let t = t.to_string_lossy();
            for (inode, addr) in &by_inode {
                if t == format!("socket:[{inode}]") {
                    out.push(Listener {
                        addr: *addr,
                        pid,
                        name: name.to_owned(),
                    });
                }
            }
        }
    }
    Some(out)
}

/// The listening sockets (state `0A`) of a `/proc/net/tcp` or `tcp6` text: (inode, address).
fn listening(text: &str) -> Vec<(String, SocketAddr)> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 10 || f[3] != "0A" {
                return None;
            }
            let (ip, port) = f[1].split_once(':')?;
            let addr = SocketAddr::new(proc_ip(ip)?, u16::from_str_radix(port, 16).ok()?);
            Some((f[9].to_owned(), addr))
        })
        .collect()
}

/// An address as `/proc/net/tcp*` writes it: each 32-bit word in the machine's own byte order
/// (little-endian on every machine Clio is built for).
fn proc_ip(hex: &str) -> Option<IpAddr> {
    let word = |i: usize| -> Option<[u8; 4]> {
        Some(
            u32::from_str_radix(hex.get(i * 8..i * 8 + 8)?, 16)
                .ok()?
                .to_le_bytes(),
        )
    };
    match hex.len() {
        8 => Some(IpAddr::V4(Ipv4Addr::from(word(0)?))),
        32 => {
            let mut b = [0u8; 16];
            for i in 0..4 {
                b[i * 4..i * 4 + 4].copy_from_slice(&word(i)?);
            }
            Some(IpAddr::V6(Ipv6Addr::from(b)))
        }
        _ => None,
    }
}

/// util-linux's `script` takes one shell command: `umask 077`, then the program quoted.
pub(super) fn pty_args(program: &Path, arg: &str, before: &str) -> Vec<std::ffi::OsString> {
    let q = program.display().to_string().replace('\'', r"'\''");
    let cmd = format!("{before}umask 077; '{q}' {arg}");
    vec![
        "-q".into(),
        "-e".into(),
        "-c".into(),
        cmd.into(),
        "/dev/null".into(),
    ]
}

pub(super) fn session_program() -> Option<&'static Path> {
    SETSID.iter().map(Path::new).find(|p| p.is_file())
}

/// Without `XDG_RUNTIME_DIR`: a private `clio-<uid>` in the temporary folder, as before.
pub(super) const RUNTIME_IN_DATA: bool = false;

pub(super) fn runtime_parent() -> Option<&'static Path> {
    Some(Path::new("/run/user"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // S-82
    #[test]
    fn the_start_time_is_read_after_the_names_last_paren() {
        // The shape of /proc/<pid>/stat: field 22 is the 20th after the name's last ')'.
        let rest = "S 1 1 1 0 -1 4194560 100 0 0 0 0 0 0 0 20 0 1 0 777 1 2";
        assert_eq!(start_of(&format!("42 (a b) c) {rest}")), Some(777));
        assert_eq!(start_of("garbage"), None);
    }

    #[test]
    fn proc_net_tcp_addresses_are_read_word_by_word() {
        let v4 = |h: &str| proc_ip(h).unwrap().to_string();
        assert_eq!(v4("0100007F"), "127.0.0.1");
        assert_eq!(v4("00000000"), "0.0.0.0");
        assert_eq!(v4("0F02000A"), "10.0.2.15");
        assert_eq!(v4("00000000000000000000000001000000"), "::1");
        assert_eq!(v4("0000000000000000FFFF00000100007F"), "::ffff:127.0.0.1");
        assert_eq!(proc_ip("12"), None);
        assert_eq!(proc_ip("zzzzzzzz"), None);
    }

    #[test]
    fn only_listening_sockets_are_taken_with_their_inode() {
        let text = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   \
            0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1 0 100 0 0 10 0\n   \
            1: 0F02000A:D2A4 0101A8C0:01BB 01 00000000:00000000 00:00000000 00000000  1000        0 4343 1 0 100 0 0 10 0\n";
        assert_eq!(
            listening(text),
            vec![("4242".to_owned(), "127.0.0.1:8080".parse().unwrap())]
        );
    }

    #[test]
    fn a_users_name_is_found_by_its_uid_not_its_gid() {
        let passwd = "root:x:0:0::/root:/bin/sh\nana:x:1001:1000::/home/ana:/bin/bash\nbo:x:1000:1001::/home/bo:/bin/sh\n";
        assert_eq!(name_in(passwd, 1001).as_deref(), Some("ana"));
        assert_eq!(name_in(passwd, 1000).as_deref(), Some("bo"));
        assert_eq!(name_in(passwd, 7), None);
    }

    #[test]
    fn this_user_has_a_name() {
        assert!(user_name(super::super::uid()).is_some_and(|n| !n.is_empty()));
    }

    #[test]
    fn a_listener_of_this_process_is_found() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let me = process_name(std::process::id()).unwrap();
        let found = tcp_listeners(&me).unwrap();
        assert!(
            found
                .iter()
                .any(|x| x.addr == addr && x.pid == std::process::id()),
            "{found:?}"
        );
    }
}
