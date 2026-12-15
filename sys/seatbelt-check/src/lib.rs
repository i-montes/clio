//! The one place Clio calls C with `unsafe` (S-41's only exception): macOS's `sandbox_check`,
//! which says what a process's Seatbelt sandbox allows. Clio asks it to find the processes of one
//! job's jail even after they left its process group (`setsid`), which nothing on macOS prevents.
//! Elsewhere the crate is empty.
#![cfg(target_os = "macos")]

use std::ffi::{CStr, c_char, c_int};

const SANDBOX_FILTER_NONE: c_int = 0;
const SANDBOX_FILTER_PATH: c_int = 1;
/// Asks without logging a sandbox violation for each "denied" (WebKit does the same).
const SANDBOX_CHECK_NO_REPORT: c_int = 0x4000_0000;

#[allow(unsafe_code)]
unsafe extern "C" {
    // In libsystem_sandbox, part of libSystem. 0: allowed, 1: denied, -1: no answer.
    fn sandbox_check(pid: i32, operation: *const c_char, filter: c_int, ...) -> c_int;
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
