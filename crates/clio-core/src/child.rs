//! How Clio starts a program: in a session of its own, so that it has no controlling terminal.
//! A child that has the chat's terminal can read the keys the person types, or throw them away
//! (`tcflush`, `TCSAFLUSH`), while the chat waits for them: a key typed then never shows (the CI
//! failure of 2026-11-29). In a session of its own, `/dev/tty` does not open (`ENXIO`).

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};

/// Where `setsid(1)` (util-linux) is looked for; never the `PATH`.
const SETSID: [&str; 2] = ["/usr/bin/setsid", "/bin/setsid"];

/// A `Command` for `program`, in a session (and a process group) of its own, its standard input
/// empty unless the caller sets another. Every program Clio starts is built here (clippy's
/// `disallowed-methods` refuses `Command::new` elsewhere); the few that must talk to the person
/// on the terminal say why where they are built. Its process group is its pid, as with
/// `process_group(0)`: a group kill reaches what it started. Never add `process_group` to it:
/// a group leader's `setsid(1)` forks, and the pid would no longer be the program's.
///
/// On Linux `setsid(1)` goes in front: the standard library makes a session only with `unsafe`
/// (`pre_exec`) or on nightly (`CommandExt::setsid`). It runs `program` the way the standard
/// library would (`execvp`, the child's `PATH`), with the same pid; a program that is not there
/// exits 127 instead of failing to start, except an absolute path, checked here. Without it
/// (macOS) a process group of its own: there a child cannot read the terminal (`SIGTTIN`), but
/// one that ignores `SIGTTOU` can still change it.
#[allow(clippy::disallowed_methods)]
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let program = program.as_ref();
    let setsid = SETSID.iter().map(Path::new).find(|p| p.is_file());
    // A missing absolute path fails to start, as it would without `setsid(1)`: nothing runs.
    let missing = Path::new(program).is_absolute() && !Path::new(program).exists();
    let mut c = match setsid {
        Some(s) if cfg!(target_os = "linux") && !missing => {
            let mut c = Command::new(s);
            c.arg("--").arg(program);
            c
        }
        _ => {
            let mut c = Command::new(program);
            std::os::unix::process::CommandExt::process_group(&mut c, 0);
            c
        }
    };
    c.stdin(Stdio::null());
    c
}

/// For tests: runs this test binary's test `name` again with a terminal of its own as its
/// controlling terminal (Python's `pty.fork`), `CLIO_TTY_CHILD` set, and gives what it printed;
/// `None` (a SKIPPED line) without `python3`. The child, seeing `CLIO_TTY_CHILD`, checks that
/// `/dev/tty` opens for itself, then starts the programs under test.
#[doc(hidden)]
#[allow(clippy::disallowed_methods)]
pub fn in_a_terminal(name: &str) -> Option<String> {
    const RUN: &str = "import os, pty, sys\n\
pid, fd = pty.fork()\n\
if pid == 0:\n    os.execv(sys.argv[1], sys.argv[1:])\n\
out = b''\n\
while True:\n    try:\n        d = os.read(fd, 65536)\n    except OSError:\n        break\n    if not d:\n        break\n    out += d\n\
os.waitpid(pid, 0)\n\
sys.stdout.write(out.decode('utf8', 'replace'))\n";
    let exe = std::env::current_exe().ok()?;
    let Ok(o) = Command::new("python3")
        .args(["-I", "-c", RUN])
        .arg(exe)
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env("CLIO_TTY_CHILD", "1")
        .stdin(Stdio::null())
        .output()
    else {
        eprintln!("SKIPPED {name}: python3 is missing (nothing was tested)");
        return None;
    };
    Some(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// In the child of [`in_a_terminal`]: whether this process has a controlling terminal.
#[doc(hidden)]
pub fn has_terminal() -> bool {
    std::fs::File::open("/dev/tty").is_ok()
}

/// A shell line that says whether it could open `/dev/tty`.
#[doc(hidden)]
pub const TRY_TTY: &str =
    "if true </dev/tty 2>/dev/null; then echo CHILD-OPENED-TTY; else echo CHILD-NO-TTY; fi";

#[cfg(test)]
mod tests {
    use super::*;

    // The CI failure's door: a child that has the chat's terminal can take the person's keys.
    // Run inside a terminal of its own, a child built here cannot open it.
    #[test]
    fn a_child_cannot_open_the_terminal_its_parent_controls() {
        if std::env::var_os("CLIO_TTY_CHILD").is_some() {
            assert!(has_terminal(), "the test has no terminal to try with");
            let o = command("sh").args(["-c", TRY_TTY]).output().unwrap();
            print!("{}", String::from_utf8_lossy(&o.stdout));
            return;
        }
        let name = "child::tests::a_child_cannot_open_the_terminal_its_parent_controls";
        let Some(out) = in_a_terminal(name) else {
            return;
        };
        assert!(out.contains("1 passed"), "{out}");
        if cfg!(target_os = "linux") && SETSID.iter().any(|p| Path::new(p).is_file()) {
            assert!(
                out.contains("CHILD-NO-TTY") && !out.contains("CHILD-OPENED"),
                "{out}"
            );
        }
    }

    /// What a child sees: its session, its group and its pid, and whether `/dev/tty` opens.
    fn seen(c: &mut Command) -> String {
        let o = c.output().unwrap();
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    #[test]
    fn a_child_leads_a_session_and_a_group_of_its_own_with_an_empty_input() {
        let script = "read -r line; echo \"in=$line\"; \
            echo \"$(cut -d' ' -f6 /proc/$$/stat) $(cut -d' ' -f5 /proc/$$/stat) $$\"";
        let mut c = command("sh");
        c.args(["-c", script]);
        let out = seen(&mut c);
        let mut lines = out.lines();
        assert_eq!(lines.next(), Some("in="), "{out}");
        let ids: Vec<&str> = lines.next().unwrap_or("").split(' ').collect();
        assert_eq!(ids.len(), 3, "{out}");
        assert_eq!(ids[1], ids[2], "its own process group: {out}");
        if cfg!(target_os = "linux") && SETSID.iter().any(|p| Path::new(p).is_file()) {
            assert_eq!(ids[0], ids[2], "its own session: {out}");
        }
    }

    #[test]
    fn the_pid_is_the_programs_and_a_missing_absolute_path_does_not_start() {
        let child = command("sh")
            .args(["-c", "echo $$"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let o = child.wait_with_output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), pid.to_string());
        let e = command("/nonexistent/clio-no-such-program")
            .status()
            .unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
    }
}
