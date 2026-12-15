//! The one place Clio calls C with `unsafe` (S-41's only exception), for what the macOS jail
//! cannot learn otherwise: `sandbox_check`, which says what a process's Seatbelt sandbox allows
//! (Clio finds the processes of one job's jail by it, even after they left its process group),
//! `proc_pid_rusage`, a process's memory footprint, what is swapped out included (macOS has
//! no limit on it to set), and `proc_listallpids`, every process now, fast enough to catch a
//! jail's process that keeps starting another and dying (`ps` is not). Elsewhere the crate is
//! empty.
#![cfg(target_os = "macos")]

use std::ffi::{CStr, c_char, c_int, c_void};

const SANDBOX_FILTER_NONE: c_int = 0;
const SANDBOX_FILTER_PATH: c_int = 1;
/// Asks without logging a sandbox violation for each "denied" (WebKit does the same).
const SANDBOX_CHECK_NO_REPORT: c_int = 0x4000_0000;

#[allow(unsafe_code)]
unsafe extern "C" {
    // In libsystem_sandbox, part of libSystem. 0: allowed, 1: denied, -1: no answer.
    fn sandbox_check(pid: i32, operation: *const c_char, filter: c_int, ...) -> c_int;
}

/// `proc_pid_rusage`'s first form (`rusage_info_v0`, `<sys/resource.h>`): every later form
/// starts with these fields, in this order.
#[repr(C)]
#[derive(Default)]
struct RusageInfoV0 {
    uuid: [u8; 16],
    user_time: u64,
    system_time: u64,
    pkg_idle_wkups: u64,
    interrupt_wkups: u64,
    pageins: u64,
    wired_size: u64,
    resident_size: u64,
    phys_footprint: u64,
    proc_start_abstime: u64,
    proc_exit_abstime: u64,
}

const RUSAGE_INFO_V0: c_int = 0;

#[allow(unsafe_code)]
unsafe extern "C" {
    // In libproc, part of libSystem. 0 on success, -1 with errno.
    fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut RusageInfoV0) -> c_int;
}

/// The memory process `pid` is charged with, in bytes: its footprint, which counts what was
/// compressed or swapped out (its resident size does not). `None`: no such process, or not this
/// user's.
#[allow(unsafe_code)]
pub fn footprint(pid: u32) -> Option<u64> {
    let pid = c_int::try_from(pid).ok()?;
    let mut info = RusageInfoV0::default();
    // SAFETY: `info` is a `rusage_info_v0`, the layout the V0 flavor writes, and lives through
    // the call; nothing else is read.
    let r = unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V0, &raw mut info) };
    (r == 0).then_some(info.phys_footprint)
}

#[allow(unsafe_code)]
unsafe extern "C" {
    // In libproc, part of libSystem. With a NULL buffer, about how many processes there are;
    // else how many pids it wrote, at most `size` bytes of them.
    fn proc_listallpids(buffer: *mut c_void, size: c_int) -> c_int;
}

/// The pid of every process now (of every user); `None`: the system did not say.
#[allow(unsafe_code)]
pub fn all_pids() -> Option<Vec<u32>> {
    // SAFETY: a NULL buffer of size 0 is only a count; nothing is written.
    let about = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    let mut room = usize::try_from(about).ok()?.saturating_add(256);
    for _ in 0..4 {
        let mut pids = vec![0i32; room];
        let size = c_int::try_from(room * std::mem::size_of::<i32>()).ok()?;
        // SAFETY: `pids` holds `room` i32s, `size` bytes, and lives through the call, which
        // writes at most `size` bytes.
        let n = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), size) };
        let n = usize::try_from(n).ok()?;
        // Full: processes started meanwhile may be missing; ask again with more room.
        if n < room {
            pids.truncate(n);
            return Some(
                pids.into_iter()
                    .filter_map(|p| u32::try_from(p).ok())
                    .collect(),
            );
        }
        room *= 2;
    }
    None
}

fn said(r: c_int) -> Option<bool> {
    match r {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Whether process `pid` runs in a Seatbelt sandbox; `None`: no such process, or no answer.
/// It answers for any user's process, and a pid can be another process by the time the answer
/// is used: both are the caller's to rule out.
#[allow(unsafe_code)]
pub fn sandboxed(pid: u32) -> Option<bool> {
    let pid = i32::try_from(pid).ok()?;
    // SAFETY: no pointer is read (the operation is NULL) and the NONE filter takes no argument.
    said(unsafe { sandbox_check(pid, std::ptr::null(), SANDBOX_FILTER_NONE) })
}

/// Whether the sandbox of `pid` denies reading the file `path`, which must exist (a missing one
/// reads as denied everywhere); `None`: no such process, or no answer.
#[allow(unsafe_code)]
pub fn read_denied(pid: u32, path: &CStr) -> Option<bool> {
    let pid = i32::try_from(pid).ok()?;
    // SAFETY: both strings end in NUL and outlive the call; the PATH filter takes exactly one
    // `const char *`.
    said(unsafe {
        sandbox_check(
            pid,
            c"file-read-data".as_ptr(),
            SANDBOX_FILTER_PATH | SANDBOX_CHECK_NO_REPORT,
            path.as_ptr(),
        )
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::disallowed_methods)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::time::{Duration, Instant};

    // A jailed process is told apart by what its own profile lets it read: its canary, never the
    // sibling beside it. This process, with no sandbox, is not.
    // The footprint counts memory written, not memory reserved, and is there only for a process
    // that exists.
    // Every process is listed: this one and a child started just before.
    #[test]
    fn every_process_is_listed_this_one_and_a_new_child() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let pids = all_pids().unwrap();
        assert!(pids.contains(&std::process::id()) && pids.contains(&child.id()));
        assert!(pids.len() > 10, "{}", pids.len());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn a_footprint_grows_with_what_is_written() {
        let me = std::process::id();
        let before = footprint(me).unwrap();
        let block = vec![1u8; 256 << 20];
        let after = footprint(me).unwrap();
        assert!(after >= before + (200 << 20), "{before} {after}");
        assert_eq!(block.iter().map(|&b| u64::from(b)).sum::<u64>(), 256 << 20);
        assert_eq!(footprint(u32::MAX), None);
        assert_eq!(footprint(999_999), None);
    }

    #[test]
    fn a_jailed_process_is_found_by_its_canary_and_this_one_is_not() {
        let t = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(t.path()).unwrap();
        let (canary, sibling) = (root.join("canary"), root.join("sibling"));
        std::fs::write(&canary, "").unwrap();
        std::fs::write(&sibling, "").unwrap();
        let profile = format!(
            "(version 1)(deny default)(allow process-exec)(allow file-read-metadata)\
             (allow file-read* (literal \"/\") (subpath \"/usr\") (subpath \"/bin\") \
             (subpath \"/System\") (subpath \"/private/var/db/dyld\"))\
             (allow file-read* (literal \"{}\"))",
            canary.display()
        );
        let mut c = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/bin/sleep", "30"])
            .spawn()
            .unwrap();
        let pid = c.id();
        let (canary, sibling) = (
            CString::new(canary.to_str().unwrap()).unwrap(),
            CString::new(sibling.to_str().unwrap()).unwrap(),
        );
        // `sandbox-exec` applies the profile and then execs: wait for that.
        let end = Instant::now() + Duration::from_secs(10);
        while sandboxed(pid) != Some(true) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(sandboxed(pid), Some(true));
        assert_eq!(read_denied(pid, &canary), Some(false));
        assert_eq!(read_denied(pid, &sibling), Some(true));
        let me = std::process::id();
        assert_eq!(sandboxed(me), Some(false));
        assert_eq!(read_denied(me, &sibling), Some(false));
        let _ = c.kill();
        let _ = c.wait();
    }
}
