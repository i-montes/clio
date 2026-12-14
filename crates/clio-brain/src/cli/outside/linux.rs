//! Linux: a transient user scope (`systemd-run --user --scope`), stopped by systemd past
//! `RuntimeMaxSec`.

use std::path::{Path, PathBuf};

use crate::cli::Res;

/// What is said when there is none.
pub(crate) const MISSING: &str = "systemd-run is not here";

pub(super) fn tool() -> Option<PathBuf> {
    clio_node::host::systemd_run()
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
