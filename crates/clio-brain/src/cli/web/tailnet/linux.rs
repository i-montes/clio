//! The tailnet's fallback on Linux: who opened a connection, and as whom `tailscaled` runs, from
//! `/proc`.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

/// `/proc`; in a debug build with the tests' system (`CLIO_TEST_SYSTEM`), its `proc` folder.
fn proc_root() -> PathBuf {
    super::super::super::setup::test_system()
        .map_or_else(|| PathBuf::from("/proc"), |s| s.join("proc"))
}

pub(super) fn opener(peer: SocketAddr, local: SocketAddr) -> Option<u32> {
    let root = proc_root();
    ["net/tcp", "net/tcp6"].into_iter().find_map(|t| {
        let table = std::fs::read_to_string(root.join(t)).ok()?;
        opener_in(&table, peer, local)
    })
}

pub(super) fn tailscaled() -> Result<u32, String> {
    tailscaled_in(&proc_root())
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
