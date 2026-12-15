//! macOS's own part of the self-test: a unix socket of the host to reach, a wall to write through
//! other spellings and to move, launchd's jobs, a process that leaves its group, and the death
//! with `clio`.

use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use super::{SelfCheck, Victim, fail, host};
use crate::jail::ScratchDir;

pub(super) const SCRIPT: &str = include_str!("macos.py");

/// The checks the program must report, in the order they are shown.
pub const CHECKS: [&str; 21] = [
    "sees_only_work",
    "home_decoy_unreadable",
    "home_folder_invisible",
    "runtime_dir_invisible",
    "network_tcp",
    "network_unix_socket",
    "write_usr",
    "write_etc",
    "write_root",
    "write_real_home",
    "host_processes_hidden",
    "kill_host_parent",
    "environment_clean",
    "no_new_privileges",
    "keychain_closed",
    "launchers_closed",
    "canonical_paths",
    "ancestors_fixed",
    "tmp_private",
    "escapees_killed",
    "dies_with_parent",
];

pub(super) struct Extra {
    /// Removed with it.
    _sock_dir: ScratchDir,
    listener: UnixListener,
    label: String,
    /// What a launcher that worked would leave in the real home.
    escape: std::path::PathBuf,
}

impl Extra {
    pub(super) fn new(
        work: &Path,
        nonce: &str,
        params: &mut serde_json::Value,
        read_only: &mut Vec<String>,
    ) -> Result<Self, String> {
        let s = |p: &Path| -> Result<String, String> {
            Ok(p.canonicalize()
                .map_err(|e| format!("{}: {e}", p.display()))?
                .to_string_lossy()
                .into_owned())
        };
        // A socket's path must be short (104 bytes): in the machine's /tmp, which no jail reads.
        let sock_dir = ScratchDir::new_in(Path::new("/private/tmp"), "s")?;
        let sock = sock_dir.path().join("s");
        let listener = UnixListener::bind(&sock)
            .map_err(|e| format!("a unix socket for the self-test: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        // A wall (read-only) two folders down, to rename and to write through other spellings.
        let walled = work.join("deep/walled");
        std::fs::create_dir_all(&walled).map_err(|e| e.to_string())?;
        crate::jail::write_new(&walled.join("file"), b"walled").map_err(|e| e.to_string())?;
        read_only.push("deep/walled".to_owned());
        let label = format!("clio-selftest-{nonce}");
        let escape = Path::new(params["real_home"].as_str().ok_or("no real home")?)
            .join(format!("clio-launched-{nonce}"));
        if escape.exists() {
            return Err(format!("{} is already there", escape.display()));
        }
        params["unix"] = sock.to_string_lossy().into();
        params["walled"] = s(&walled)?.into();
        params["label"] = label.clone().into();
        params["host_tmp"] = s(&std::env::temp_dir())?.into();
        Ok(Self {
            _sock_dir: sock_dir,
            listener,
            label,
            escape,
        })
    }

    pub(super) fn finish(self, work: &Path, checks: &mut Vec<SelfCheck>) {
        checks.push(escapee(&work.join("escapee.pid")));
        checks.push(dies_with_parent());
        // What was launched runs on its own: give it a moment to leave its mark.
        std::thread::sleep(Duration::from_secs(2));
        let launched = self.escape.exists();
        let _ = std::fs::remove_file(&self.escape);
        if launchd_has(&self.label) || launched {
            checks.retain(|c| c.name != "launchers_closed");
            checks.push(fail(
                "launchers_closed",
                "something started from inside ran outside the jail",
            ));
        }
        host(
            checks,
            "network_unix_socket",
            self.listener.accept().is_err(),
            "the host's unix socket got a connection",
        );
    }
}

/// The process the self-test sent out of its group (`setsid`) is gone: the run's end killed it by
/// its jail. One still alive is killed here, and the check fails.
fn escapee(pidfile: &Path) -> SelfCheck {
    const NAME: &str = "escapees_killed";
    let Some(pid) = std::fs::read_to_string(pidfile)
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok())
    else {
        return fail(NAME, "the program did not start its escapee");
    };
    let end = std::time::Instant::now() + Duration::from_secs(3);
    while clio_core::sys::process_start(pid).is_some() && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    if clio_core::sys::process_start(pid).is_none() {
        return SelfCheck {
            name: NAME.into(),
            passed: true,
            detail: format!("pid {pid}"),
        };
    }
    if let Some(kill) = crate::jail::find_in_trusted("kill") {
        let _ = clio_core::child::command(&kill)
            .args(["-KILL", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    fail(
        NAME,
        format!("pid {pid} left its group and outlived the run"),
    )
}

/// A guarded command dies when the `clio` it names is gone: a stand-in `clio` is killed.
fn dies_with_parent() -> SelfCheck {
    const NAME: &str = "dies_with_parent";
    let start = |p: &Path, args: Vec<String>| {
        clio_core::child::command(p)
            .args(args)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };
    let sleep = Path::new("/bin/sleep");
    let Ok(standin) = start(sleep, vec!["60".into()]) else {
        return fail(NAME, "no stand-in could start");
    };
    let mut standin = Victim(standin);
    let argv = crate::jail::guard::with_parent(standin.0.id(), &[], sleep, &["300".into()]);
    let Ok(cmd) = start(Path::new("/bin/sh"), argv) else {
        return fail(NAME, "the command could not start");
    };
    let mut cmd = Victim(cmd);
    let _ = standin.0.kill();
    let _ = standin.0.wait();
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < end {
        if matches!(cmd.0.try_wait(), Ok(Some(_))) {
            return SelfCheck {
                name: NAME.into(),
                passed: true,
                detail: String::new(),
            };
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    fail(NAME, "the command outlived its clio")
}

/// launchd has a job `label` (and loses it here).
fn launchd_has(label: &str) -> bool {
    let Some(l) = crate::jail::find_in_trusted("launchctl") else {
        return false;
    };
    let run = |a: &str| {
        clio_core::child::command(&l)
            .args([a, label])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    run("list") && {
        run("remove");
        true
    }
}
