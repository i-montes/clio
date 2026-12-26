//! macOS: no `systemd-run`, so Clio's own guard (`clio outside-guard`, `guard.rs`) stops a run
//! from outside past its time: it runs in a session of its own, out of the timer's job.

use std::path::{Path, PathBuf};

use crate::cli::Res;

/// What is said when there is none.
pub(crate) const MISSING: &str = "clio could not find its own program to guard the run";

/// This `clio`: the guard is one of its commands.
pub(super) fn tool() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// launchd ends only its job's own process group, and what Clio starts has one of its own.
pub(crate) fn out_of_service(_exe: &Path) -> Option<clio_core::child::Command> {
    None
}

/// Nothing to wait for: `out_of_service` starts nothing here.
pub(crate) fn out_of_ours(_child: &mut std::process::Child) -> Res<()> {
    Ok(())
}

/// macOS has no such flag.
pub(crate) fn no_new_privileges() -> bool {
    false
}

/// Never needed: nothing here takes `sudo` from the page's server (`no_new_privileges`).
pub(crate) fn run_apart(_clio: &Path, _stop_after: u64, _exe: &Path, _args: &[&str]) {}

/// A turn starts as any other run.
pub(crate) fn start_turn(clio: &Path, stop_after: u64, exe: &Path, args: &[&str]) -> Res<()> {
    start_detached(clio, Some(stop_after), exe, args)
}

/// Starts `<exe> <args>` under the guard and does not wait for it: `Ok` once the guard started
/// (it then leaves this session, so the timer's job may end without stopping it); `stop_after`:
/// seconds past which the guard kills the run's whole group. `Err`: nothing started.
pub(crate) fn start_detached(
    clio: &Path,
    stop_after: Option<u64>,
    exe: &Path,
    args: &[&str],
) -> Res<()> {
    let secs = stop_after.map(|s| s.to_string());
    clio_core::child::command(clio)
        .arg("outside-guard")
        .args(secs.iter().flat_map(|s| ["--secs", s.as_str()]))
        .arg("--")
        .arg(exe)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("{}: {e}", clio.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    // The guard's line: the run's program and arguments after `--`, its time before, and
    // nothing when there is no limit; nothing is waited for.
    #[test]
    fn a_run_starts_under_the_guard_with_its_time() {
        let t = tempfile::tempdir().unwrap();
        let log = t.path().join("log");
        let fake = t.path().join("clio");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\necho \"$@\" >> {}\n", log.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let exe = Path::new("/usr/local/bin/clio");
        start_detached(&fake, Some(900), exe, &["round", "run-timer"]).unwrap();
        start_detached(&fake, None, exe, &["vault", "start", "--sealed"]).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .count()
            < 2
        {
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let mut lines: Vec<String> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        lines.sort();
        assert_eq!(
            lines,
            [
                "outside-guard -- /usr/local/bin/clio vault start --sealed",
                "outside-guard --secs 900 -- /usr/local/bin/clio round run-timer",
            ]
        );
        assert!(start_detached(&t.path().join("none"), None, exe, &[]).is_err());
    }
}
