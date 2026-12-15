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

pub(super) fn process_alive(pid: u32) -> bool {
    process_start(pid).is_some()
}

/// The boot's time names the boot.
pub(super) fn boot_id() -> Option<String> {
    said(SYSCTL, &["-n", "kern.boottime"])
}

// shortcut: no addresses yet, so the egress proxy does not know this machine's public ones;
// fase 2 of the macOS plan reads them with `ifconfig`.
pub(super) fn local_addrs() -> Vec<IpAddr> {
    Vec::new()
}

// shortcut: not known yet (`doctor` says it could not check); fase 2 of the macOS plan reads them
// with `lsof`.
pub(super) fn tcp_listeners(_name_prefix: &str) -> Option<Vec<Listener>> {
    None
}

pub(super) fn session_program() -> Option<&'static Path> {
    None
}

pub(super) fn runtime_parent() -> Option<&'static Path> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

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
