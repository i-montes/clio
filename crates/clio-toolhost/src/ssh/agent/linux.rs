//! Linux: the broker is signalled through a pidfd, checked against `/proc` first.

use std::fs;
use std::path::Path;

use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};

/// SIGTERM to process `pid`, only while it is still the broker of `dir`. `true`: signalled.
pub(super) fn signal(pid: u32, dir: &Path) -> bool {
    if pid <= 1 || pid == std::process::id() {
        return false;
    }
    let Some(p) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return false;
    };
    // The process is held first: the one checked is the one signalled, even if the pid is
    // reused in between.
    let Ok(fd) = pidfd_open(p, PidfdFlags::empty()) else {
        return false;
    };
    is_broker(pid, dir) && holds(&fd, pid) && pidfd_send_signal(&fd, Signal::TERM).is_ok()
}

/// The pidfd `fd` holds a live process that `/proc` numbers `pid` (its `fdinfo` says so): the
/// `/proc` read above was of the process held.
fn holds(fd: &std::os::fd::OwnedFd, pid: u32) -> bool {
    use std::os::fd::AsRawFd;
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()));
    info.is_ok_and(|t| {
        t.lines()
            .any(|l| l.strip_prefix("Pid:").map(str::trim) == Some(&pid.to_string()))
    })
}

/// Process `pid` is the broker of `dir`: a `clio…` program run as `… ssh serve <dir>`.
fn is_broker(pid: u32, dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    let line = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let args: Vec<&[u8]> = line.split(|c| *c == 0).collect();
    comm.starts_with("clio") && args.ends_with(&[b"ssh", b"serve", dir.as_os_str().as_bytes(), b""])
}
