//! Linux: a transient user scope (`systemd-run --user --scope`), or for a turn a transient user
//! service (`start_turn`), stopped by systemd past `RuntimeMaxSec`.

use std::ffi::OsString;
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

/// What systemd sets for one unit alone, and what the new unit has its own of: not carried.
const OF_ONE_UNIT: [&str; 22] = [
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "SYSTEMD_EXEC_PID",
    "MANAGERPID",
    "MANAGERPIDFDID",
    "MAINPID",
    "NOTIFY_SOCKET",
    "LISTEN_PID",
    "LISTEN_FDS",
    "LISTEN_FDNAMES",
    "WATCHDOG_PID",
    "WATCHDOG_USEC",
    "CREDENTIALS_DIRECTORY",
    "RUNTIME_DIRECTORY",
    "STATE_DIRECTORY",
    "MEMORY_PRESSURE_WATCH",
    "MEMORY_PRESSURE_WRITE",
    "TRIGGER_UNIT",
    "PWD",
    "OLDPWD",
    "SHLVL",
    "_",
];

/// What never holds a secret, given with its value (`LC_…` and `XDG_…` too).
const PLAIN: [&str; 14] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LANGUAGE",
    "TZ",
    "TERM",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "SSH_AUTH_SOCK",
    "SSH_AGENT_PID",
];

/// `vars` as `systemd-run`'s arguments: a scope inherits them, a service begins with the user
/// manager's. Only `PLAIN` travels with its value; any other may hold a key, which every user of
/// the machine would read on the command line, so `systemd-run` is given its name and takes the
/// value from its own environment. What systemd would refuse (which would stop the start) stays out.
/// shortcut: only systemd 250 and later take a name alone; before it, a variable that is not in
/// `PLAIN` makes the start fail and the turn runs in a scope (`start_turn`), with no `sudo`.
fn carried(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<String> {
    vars.filter_map(|(n, v)| Some((n.into_string().ok()?, v.into_string().ok()?)))
        .filter(|(n, v)| {
            !OF_ONE_UNIT.contains(&n.as_str())
                && !n.is_empty()
                && !n.starts_with(|c: char| c.is_ascii_digit())
                && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !v.contains(|c: char| c.is_control() && !matches!(c, '\t' | '\n'))
        })
        .map(|(n, v)| {
            let plain =
                PLAIN.contains(&n.as_str()) || n.starts_with("LC_") || n.starts_with("XDG_");
            if plain {
                format!("--setenv={n}={v}")
            } else {
                format!("--setenv={n}")
            }
        })
        .collect()
}

/// `<exe> <args>` in a transient user service: the user manager starts it, so it inherits nothing of
/// this process, `NoNewPrivileges` above all (the units of the page and of the services' timer
/// carry it, a scope started from them inherits it, and `sudo` can do nothing under it). What a
/// scope has of this process is given back: its environment (`carried`), `UMask=0077` as those
/// units, no output (to the journal otherwise), and a kill for memory that takes only its process.
/// `systemd-run` returns once the program runs (`Type=exec`), or with `wait` once it ended.
fn service(
    systemd_run: &Path,
    stop_after: u64,
    wait: bool,
    exe: &Path,
    args: &[&str],
) -> clio_core::child::Command {
    let mut c = clio_core::child::command(systemd_run);
    c.args(["--user", "--quiet", "--collect"])
        .args(wait.then_some("--wait"))
        .args(["-p", "Type=exec", "-p"])
        .arg(format!("RuntimeMaxSec={stop_after}"))
        .args(["-p", "UMask=0077", "-p", "OOMPolicy=continue"])
        .args(["-p", "StandardOutput=null", "-p", "StandardError=null"])
        .args(carried(std::env::vars_os()))
        .arg("--")
        .arg(exe)
        // systemd reads `$X` in a service's arguments as a variable.
        .args(args.iter().map(|a| a.replace('$', "$$")))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    c
}

/// Starts a turn (`clio away run|web …`) and does not wait for it, as `start_detached`, but in a
/// transient service (`service`), where `sudo` works as at a terminal (S-81). Where no service
/// starts (it ran nothing), in a scope.
pub(crate) fn start_turn(
    systemd_run: &Path,
    stop_after: u64,
    exe: &Path,
    args: &[&str],
) -> Res<()> {
    start(service(systemd_run, stop_after, false, exe, args))
        .or_else(|_| start_detached(systemd_run, Some(stop_after), exe, args))
}

/// Runs `<exe> <args>` in a transient service (`service`) and waits for its end, well or not.
pub(crate) fn run_apart(systemd_run: &Path, stop_after: u64, exe: &Path, args: &[&str]) {
    let _ = service(systemd_run, stop_after, true, exe, args).status();
}

/// This process can gain no privileges (`NoNewPrivileges`), nor what it starts: no `sudo`.
pub(crate) fn no_new_privileges() -> bool {
    std::fs::read_to_string("/proc/self/status").is_ok_and(|s| no_new_privileges_in(&s))
}

fn no_new_privileges_in(status: &str) -> bool {
    status
        .lines()
        .filter_map(|l| l.strip_prefix("NoNewPrivs:"))
        .any(|v| v.trim() == "1")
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
    let mut c = clio_core::child::command(systemd_run);
    c.args(["--user", "--scope", "--quiet", "--collect"])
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
        .stderr(std::process::Stdio::null());
    start(c)
}

/// Starts `systemd_run` and waits until what it runs is out of this process's unit (`out_of_ours`).
fn start(mut systemd_run: clio_core::child::Command) -> Res<()> {
    let mut child = systemd_run
        .spawn()
        .map_err(|e| format!("systemd-run: {e}"))?;
    out_of_ours(&mut child)
}

/// Waits until `child` (a `systemd-run`) is in a scope of its own or ended well (a scope's program
/// did, a service started), 10 s at most: before it, the end of this process's unit would take it
/// too.
pub(crate) fn out_of_ours(child: &mut std::process::Child) -> Res<()> {
    let mine = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            return if st.success() {
                Ok(())
            } else {
                Err(format!("its unit did not start ({st})"))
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
            return Err("its unit did not start in 10 s".into());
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

    // S-81: a turn's line is a service, never a scope (which inherits `NoNewPrivileges`), with its
    // time, `UMask` and what systemd reads as a variable kept as written; where no service starts, a
    // scope with the same time.
    #[test]
    fn a_turn_starts_in_a_service_of_its_own_and_in_a_scope_where_none_starts() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let log = t.path().join("log");
        let double = |name: &str, body: &str| {
            let p = t.path().join(name);
            let line = format!("#!/bin/sh\necho \"$*\" >> {}\n{body}\n", log.display());
            std::fs::write(&p, line).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let lines = || {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            let _ = std::fs::remove_file(&log);
            text.lines().map(str::to_owned).collect::<Vec<_>>()
        };
        let (exe, args) = (Path::new("/x/clio"), ["away", "web", "a$b"]);
        start_turn(&double("ok", "exit 0"), 60, exe, &args).unwrap();
        let said = lines();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("--user --quiet --collect -p Type=exec "));
        for has in [
            " -p RuntimeMaxSec=60 ",
            " -p UMask=0077 ",
            " -p OOMPolicy=continue ",
            " -p StandardOutput=null ",
            " -p StandardError=null ",
            " --setenv=PATH=/",
        ] {
            assert!(said[0].contains(has), "{has}: {said:?}");
        }
        assert!(!said[0].contains("--scope") && !said[0].contains("--wait"));
        assert!(said[0].ends_with(" -- /x/clio away web a$$b"), "{said:?}");
        run_apart(&t.path().join("ok"), 60, exe, &["approve", "x1"]);
        assert!(lines()[0].starts_with("--user --quiet --collect --wait "));
        let only_scopes = double("scopes", "case \"$*\" in *--scope*) exit 0;; esac; exit 1");
        start_turn(&only_scopes, 60, exe, &args).unwrap();
        assert_eq!(
            lines()[1],
            "--user --scope --quiet --collect -p RuntimeMaxSec=60 -- /x/clio away web a$b"
        );
        assert!(start_turn(&double("none", "exit 1"), 60, exe, &args).is_err());
    }

    // What a turn hands over as it ends (`hand_summary`) is waited for until it is in a scope of its
    // own or ended: the turn's service takes what is still in it.
    #[test]
    fn what_is_still_in_this_unit_is_waited_for() {
        let sh = |line: &str| {
            let mut c = clio_core::child::command("sh");
            c.args(["-c", line]).spawn().unwrap()
        };
        let began = std::time::Instant::now();
        out_of_ours(&mut sh("sleep 0.5")).unwrap();
        assert!(began.elapsed() >= std::time::Duration::from_millis(500));
        assert!(out_of_ours(&mut sh("exit 3")).is_err());
    }

    // S-81: what may hold a key never goes by value on a command line any user reads.
    #[test]
    fn only_plain_variables_travel_with_their_value() {
        let vars = [
            ("PATH", "/a:/b"),
            ("LC_ALL", "C.UTF-8"),
            ("XDG_RUNTIME_DIR", "/run/user/1"),
            ("SOME_API_KEY", "a-value"),
            ("DATABASE_URL", "a-value"),
            ("TWO", "a\nb"),
            ("INVOCATION_ID", "x"),
            ("PWD", "/x"),
            ("BASH_FUNC_f%%", "() { :; }"),
            ("1X", "x"),
            ("ESC", "a\u{1b}b"),
        ];
        let got = carried(vars.iter().map(|(n, v)| ((*n).into(), (*v).into())));
        assert_eq!(
            got,
            [
                "--setenv=PATH=/a:/b",
                "--setenv=LC_ALL=C.UTF-8",
                "--setenv=XDG_RUNTIME_DIR=/run/user/1",
                "--setenv=SOME_API_KEY",
                "--setenv=DATABASE_URL",
                "--setenv=TWO",
            ]
        );
    }

    #[test]
    fn no_new_privileges_is_read_from_the_status() {
        assert!(no_new_privileges_in(
            "Name:\tclio\nNoNewPrivs:\t1\nSeccomp:\t0\n"
        ));
        assert!(!no_new_privileges_in("Name:\tclio\nNoNewPrivs:\t0\n"));
        assert!(!no_new_privileges_in(""));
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
