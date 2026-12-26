//! What Clio reads of the system it runs on: who it runs as, its processes, its boot, this
//! machine's addresses and listening sockets, and the program that gives a child a session of its
//! own. One module per system (ADR 0002): a system without one does not compile.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;

use std::net::{IpAddr, SocketAddr};
use std::path::Path;

/// A TCP socket that listens, and the process that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub addr: SocketAddr,
    pub pid: u32,
    pub name: String,
}

/// The user this process runs as.
pub fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The group this process runs as.
pub fn gid() -> u32 {
    rustix::process::getegid().as_raw()
}

/// The name of the user this process runs as; `None` where the system does not say.
pub fn user_name() -> Option<String> {
    os::user_name(uid())
}

/// The command name of process `pid`; `None` when there is no such process.
pub fn process_name(pid: u32) -> Option<String> {
    os::process_name(pid)
}

/// When process `pid` started, as a number that is the same each time it is asked for the same
/// living process and differs for a later process given the same pid; `None`: no such process.
pub fn process_start(pid: u32) -> Option<u64> {
    os::process_start(pid)
}

/// The program process `pid` runs, open to read: the one it started with, even when its file was
/// replaced or deleted since. `None` where the system does not give it.
pub fn process_program(pid: u32) -> Option<std::fs::File> {
    os::process_program(pid)
}

/// Whether process `pid` is there.
pub fn process_alive(pid: u32) -> bool {
    os::process_alive(pid)
}

/// This boot's id; `None` where the system does not say.
pub fn boot_id() -> Option<String> {
    os::boot_id()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// The time since boot, in ms, counting the time the machine was suspended.
pub fn boot_clock_ms() -> Option<i64> {
    let t = rustix::time::clock_gettime(os::BOOT_CLOCK);
    Some(t.tv_sec.checked_mul(1000)? + (t.tv_nsec / 1_000_000))
}

/// This machine's own addresses, on every interface: a public one is still the machine.
pub fn local_addrs() -> Vec<IpAddr> {
    os::local_addrs()
}

/// The TCP sockets that listen, held by a process whose command name starts with `name_prefix`
/// (only the processes of this user can be looked into). `None`: this system cannot tell.
pub fn tcp_listeners(name_prefix: &str) -> Option<Vec<Listener>> {
    os::tcp_listeners(name_prefix)
}

/// The program that starts a command in a session of its own (`setsid(1)`), from the system's
/// folders, never the `PATH`; `None` where there is none.
pub fn session_program() -> Option<&'static Path> {
    os::session_program()
}

/// The arguments of `/usr/bin/script` that run `program arg` under a pseudo-terminal of its own,
/// its record to `/dev/null`: what the program shows comes out on `script`'s standard output. Under
/// `umask 077`, so what the program creates is born private (S-23). `wide`: that terminal has 1000
/// columns, so a long address the program shows is one line (nobody looks at it).
pub fn pty_args(program: &Path, arg: &str, wide: bool) -> Vec<std::ffi::OsString> {
    os::pty_args(program, arg, if wide { "stty cols 1000; " } else { "" })
}

/// Whether Clio's sockets go in its data folder (`<data>/run`) when there is no
/// `XDG_RUNTIME_DIR`: where the temporary folder is cleaned of what is old (macOS).
pub fn runtime_in_data() -> bool {
    os::RUNTIME_IN_DATA
}

/// The folder that holds each user's runtime folder (`/run/user`), where the system has one.
pub fn runtime_parent() -> Option<&'static Path> {
    os::runtime_parent()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_alive_and_has_a_name_and_a_start() {
        let me = std::process::id();
        assert!(process_alive(me));
        assert!(process_name(me).is_some_and(|n| !n.is_empty()));
        let start = process_start(me);
        assert!(start.is_some());
        assert_eq!(process_start(me), start, "the same each time");
    }

    #[test]
    fn a_pid_nobody_has_is_not_alive() {
        assert!(!process_alive(u32::MAX));
        assert_eq!(process_name(u32::MAX), None);
        assert_eq!(process_start(u32::MAX), None);
    }

    #[test]
    fn the_boot_clock_moves_forward() {
        let a = boot_clock_ms().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(boot_clock_ms().unwrap() >= a + 20);
    }

    #[test]
    fn the_boot_id_is_the_same_each_time() {
        assert_eq!(boot_id(), boot_id());
    }
}
