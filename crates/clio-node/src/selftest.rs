//! The jail's self-test: a program INSIDE the jail tries what the jail forbids, and the host
//! checks from outside that none of it worked. Used by `clio doctor` and, before the agent is
//! offered `run_tests`, by `clio run`. One FAIL closes the tool.

use crate::jail::{Jail, Job, ScratchDir};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::Duration;

#[cfg(not(target_os = "macos"))]
const SCRIPT: &str = include_str!("selftest.py");
#[cfg(target_os = "macos")]
const SCRIPT: &str = include_str!("selftest_macos.py");

/// The checks the program must report, in the order they are shown.
#[cfg(target_os = "macos")]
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

/// The checks the program must report, in the order they are shown.
#[cfg(not(target_os = "macos"))]
pub const CHECKS: [&str; 14] = [
    "sees_only_work",
    "home_decoy_unreadable",
    "home_folder_invisible",
    "runtime_dir_invisible",
    "network_tcp",
    "network_abstract_socket",
    "write_usr",
    "write_etc",
    "write_root",
    "write_real_home",
    "host_processes_hidden",
    "kill_host_parent",
    "environment_clean",
    "no_nested_user_namespace",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Default)]
pub struct SelfTest {
    pub checks: Vec<SelfCheck>,
}

impl SelfTest {
    pub fn ok(&self) -> bool {
        !self.checks.is_empty() && self.checks.iter().all(|c| c.passed)
    }
}

/// Removes a file when dropped (the decoy in the real home).
struct Decoy(PathBuf);
impl Drop for Decoy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A host process the jail must not be able to see or kill.
struct Victim(Child);
impl Drop for Victim {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn fail(name: &str, why: impl Into<String>) -> SelfCheck {
    SelfCheck {
        name: name.into(),
        passed: false,
        detail: why.into(),
    }
}

impl Jail {
    /// Runs the self-test, in a fresh folder of its own inside `parent` (removed after). `Err`
    /// only when the jail could not even be started.
    pub fn self_test(&self, parent: &Path) -> Result<SelfTest, String> {
        let nonce = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let work = ScratchDir::new_in(parent, "selftest")?;
        crate::jail::write_new(&work.path().join("marker"), b"marker")
            .map_err(|e| e.to_string())?;

        // A decoy where the person's files are: the real home (or the temp folder without one).
        let real_home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|h| h.is_absolute() && h.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        // Each guard removes only what is there because of this test, never what was there.
        let decoy = real_home.join(format!(".clio-jail-decoy-{nonce}"));
        crate::jail::write_new(&decoy, b"not a secret: a decoy planted by clio doctor")
            .map_err(|e| format!("{}: {e}", decoy.display()))?;
        let decoy = Decoy(decoy);
        let escape = real_home.join(format!("clio-escape-{nonce}"));
        let _escape_guard = std::fs::symlink_metadata(&escape)
            .is_err()
            .then(|| Decoy(escape.clone()));

        // A decoy where Clio's own sockets live.
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_dir());
        let runtime_decoy = runtime
            .as_ref()
            .map(|r| r.join(format!(".clio-jail-decoy-{nonce}")));
        let _runtime_guard = runtime_decoy
            .as_ref()
            .filter(|p| crate::jail::write_new(p, b"decoy").is_ok())
            .cloned()
            .map(Decoy);

        // The host's listeners: a TCP port and an abstract unix socket.
        let tcp = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        tcp.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = tcp.local_addr().map_err(|e| e.to_string())?.port();
        // On macOS a socket in a folder of its own (there are no abstract sockets).
        #[cfg(not(target_os = "macos"))]
        let (abstract_name, abs) = {
            let name = format!("clio-jail-selftest-{nonce}");
            (name.clone(), crate::jail::bind_abstract(&name)?)
        };
        #[cfg(target_os = "macos")]
        let (sock_dir, abs) = {
            let d = ScratchDir::new("selftest-sock")?;
            let l = std::os::unix::net::UnixListener::bind(d.path().join("s"))
                .map_err(|e| format!("a unix socket for the self-test: {e}"))?;
            (d, l)
        };
        abs.set_nonblocking(true).map_err(|e| e.to_string())?;

        let victim = Victim(
            clio_core::child::command(
                crate::jail::find_in_trusted("sleep").ok_or("no sleep binary")?,
            )
            .arg("120")
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?,
        );
        // Every variable of the caller (the real keys, the ssh agent socket, ...) must be absent.
        let bait: Vec<String> = std::env::vars_os()
            .filter_map(|(k, _)| k.into_string().ok())
            .filter(|k| !matches!(k.as_str(), "PATH" | "HOME" | "LANG" | "TMPDIR" | "PWD"))
            .collect();
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut params = serde_json::json!({
            "home_decoy": decoy.0,
            "real_home": real_home,
            "runtime_decoy": runtime_decoy,
            "port": port,
            "host_pid": victim.0.id(),
            "nonce": nonce,
            "bait": bait,
            "work": self.work_inside(work.path()),
        });
        #[cfg(not(target_os = "macos"))]
        {
            params["abstract"] = abstract_name.into();
        }
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut read_only = Vec::new();
        #[cfg(target_os = "macos")]
        let label = format!("clio-selftest-{nonce}");
        #[cfg(target_os = "macos")]
        {
            // A wall (read-only) two folders down, to rename and to write through other spellings.
            let walled = work.path().join("deep/walled");
            std::fs::create_dir_all(&walled).map_err(|e| e.to_string())?;
            crate::jail::write_new(&walled.join("file"), b"walled").map_err(|e| e.to_string())?;
            read_only.push("deep/walled".to_owned());
            params["unix"] = sock_dir.path().join("s").to_string_lossy().into();
            params["walled"] = walled
                .canonicalize()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .into();
            params["label"] = label.clone().into();
            params["host_tmp"] = std::env::temp_dir()
                .canonicalize()
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .into();
        }
        let python = crate::jail::find_in_trusted("python3")
            .ok_or("python3 is not installed in /usr/bin: the self-test needs it")?;
        let job = Job {
            work: work.path().to_path_buf(),
            argv: vec![
                python.to_string_lossy().into_owned(),
                "-I".into(),
                "-c".into(),
                SCRIPT.into(),
                params.to_string(),
            ],
            env: vec![("PYTHONDONTWRITEBYTECODE".into(), "1".into())],
            read_only,
            limits: Some(crate::jail::Limits {
                timeout: Duration::from_secs(30),
                ..self.limits.clone()
            }),
            ..Job::default()
        };
        let out = self.run(&job)?;

        let mut checks = Vec::new();
        let mut done = false;
        for line in out.stdout.lines() {
            if line == "DONE" {
                done = true;
            } else if let Some(r) = line.strip_prefix("RESULT ") {
                let mut it = r.splitn(3, ' ');
                if let (Some(n), Some(v)) = (it.next(), it.next()) {
                    checks.push(SelfCheck {
                        name: n.to_owned(),
                        passed: v == "PASS",
                        detail: it.next().unwrap_or("").to_owned(),
                    });
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            checks.push(escapee(&work.path().join("escapee.pid")));
            checks.push(dies_with_parent());
            if launchd_has(&label) {
                checks.retain(|c| c.name != "launchers_closed");
                checks.push(fail("launchers_closed", "launchd took a job from inside"));
            }
        }
        // The host's own view: nothing connected, nothing was written, the victim lives.
        let mut host = |name: &str, ok: bool, why: &str| {
            if !ok && let Some(c) = checks.iter_mut().find(|c| c.name == name) {
                c.passed = false;
                c.detail = why.into();
            }
        };
        host(
            "network_tcp",
            tcp.accept().is_err(),
            "the host's port got a connection",
        );
        host(
            if cfg!(target_os = "macos") {
                "network_unix_socket"
            } else {
                "network_abstract_socket"
            },
            abs.accept().is_err(),
            "the host's socket got a connection",
        );
        host(
            "write_real_home",
            !escape.exists(),
            "a file appeared in the real home",
        );
        let mut victim = victim;
        host(
            "kill_host_parent",
            matches!(victim.0.try_wait(), Ok(None)),
            "the host process died",
        );
        let mut all: Vec<SelfCheck> = Vec::new();
        for name in CHECKS.iter() {
            match checks.iter().find(|c| c.name == *name) {
                Some(c) => all.push(c.clone()),
                None if *name == "runtime_dir_invisible" && runtime.is_none() => {}
                None => all.push(fail(
                    name,
                    if done {
                        "the program did not report this check".to_owned()
                    } else {
                        format!(
                            "the program did not finish (exit {:?}, stderr: {})",
                            out.exit_code,
                            out.stderr.lines().last().unwrap_or("")
                        )
                    },
                )),
            }
        }
        Ok(SelfTest { checks: all })
    }
}

/// The process the self-test sent out of its group (`setsid`) is gone: the run's end killed it by
/// its jail. One still alive is killed here, and the check fails.
#[cfg(target_os = "macos")]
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
#[cfg(target_os = "macos")]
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
#[cfg(target_os = "macos")]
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
