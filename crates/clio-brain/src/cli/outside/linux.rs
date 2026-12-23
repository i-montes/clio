//! Linux: a transient user scope (`systemd-run --user --scope`), stopped by systemd past
//! `RuntimeMaxSec`.

use std::path::{Path, PathBuf};

use crate::cli::Res;

/// What is said when there is none.
pub(crate) const MISSING: &str = "systemd-run is not here";

pub(super) fn tool() -> Option<PathBuf> {
    clio_node::host::systemd_run()
}

/// `exe` in a scope of its own, for a process of a service: a service that stops or restarts
/// (`KillMode=control-group`) kills all it started, in whatever session. `systemd-run` becomes
/// `exe`, with the same pid. `None` out of a service (a terminal), with no `systemd-run` or where it
/// can make no scope.
pub(crate) fn out_of_service(exe: &Path) -> Option<clio_core::child::Command> {
    if !in_a_service(&std::fs::read_to_string("/proc/self/cgroup").ok()?) {
        return None;
    }
    scoped(&super::tool()?, exe)
}

/// `exe` in a scope that `systemd_run` makes, tried first: with no user session (a system service,
/// a container) it starts nothing, and what was to run would be lost with no word.
fn scoped(systemd_run: &Path, exe: &Path) -> Option<clio_core::child::Command> {
    let run = |program: &Path| {
        let mut c = clio_core::child::command(systemd_run);
        c.args(["--user", "--scope", "--quiet", "--collect", "--"])
            .arg(program);
        c
    };
    run(Path::new("/bin/true"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|st| st.success())
        .then(|| run(exe))
}

/// Whether the innermost unit of a `/proc/<pid>/cgroup` is a service: every user unit, scopes
/// too, is somewhere under `user@<uid>.service`.
fn in_a_service(cgroup: &str) -> bool {
    cgroup
        .lines()
        .find_map(|l| l.strip_prefix("0::"))
        .and_then(|path| {
            path.rsplit('/')
                .find(|u| u.ends_with(".service") || u.ends_with(".scope"))
        })
        .is_some_and(|unit| unit.ends_with(".service"))
}

/// Starts `<exe> <args>` (`services run-timer <name>`, `round run-timer`) in a transient user
/// scope of its own and does not wait for it: `Ok` once it is in its scope (out of the timer's
/// unit, which may then end without stopping it) or already ended well; `stop_after`: seconds
/// past which systemd stops it. `Err`: no scope (it ran
/// nothing).
pub(crate) fn start_detached(
    systemd_run: &Path,
    stop_after: Option<u64>,
    exe: &Path,
    args: &[&str],
) -> Res<()> {
    let mut child = clio_core::child::command(systemd_run)
        .args(["--user", "--scope", "--quiet", "--collect"])
        .args(
            stop_after
                .iter()
                .flat_map(|s| ["-p".to_owned(), format!("RuntimeMaxSec={s}")]),
        )
        .arg("--")
        .arg(exe)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", systemd_run.display()))?;
    let mine = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            return if st.success() {
                Ok(())
            } else {
                Err(format!("its scope did not start ({st})"))
            };
        }
        let theirs =
            std::fs::read_to_string(format!("/proc/{}/cgroup", child.id())).unwrap_or_default();
        if !theirs.is_empty() && theirs != mine {
            return Ok(());
        }
        if std::time::Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            return Err("its scope did not start in 10 s".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Where no scope can be made (GitHub's machines, a container) the caller is told, so it starts the
    // program without one: the summary of a closed conversation was lost there.
    #[test]
    fn a_scope_that_cannot_be_made_is_known_before_anything_is_started() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let fake = |name: &str, body: &str| {
            let p = t.path().join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let exe = Path::new("/bin/false");
        assert!(scoped(&fake("no-bus", "exit 1"), exe).is_none());
        assert!(scoped(&t.path().join("none"), exe).is_none());
        let works = fake("works", "shift 5; exec \"$@\"");
        assert!(!scoped(&works, exe).unwrap().status().unwrap().success());
    }

    #[test]
    fn only_a_process_whose_own_unit_is_a_service_is_in_one() {
        let user = "0::/user.slice/user-1001.slice/user@1001.service";
        for (cgroup, is) in [
            (format!("{user}/app.slice/clio-web.service\n"), true),
            (format!("{user}/app.slice/clio-web.service/sub\n"), true),
            (format!("{user}/app.slice/run-r1.scope\n"), false),
            (
                "0::/user.slice/user-1001.slice/session-2.scope\n".into(),
                false,
            ),
            ("1:name=systemd:/x.service\n0::/\n".into(), false),
            (String::new(), false),
        ] {
            assert_eq!(in_a_service(&cgroup), is, "{cgroup}");
        }
    }
}
