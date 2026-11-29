//! How Clio starts a program: in a session of its own, so that it has no controlling terminal.
//! A child that has the chat's terminal can read the keys the person types, or throw them away
//! (`tcflush`, `TCSAFLUSH`), while the chat waits for them: a key typed then never shows (the CI
//! failure of 2026-11-29). In a session of its own, `/dev/tty` does not open (`ENXIO`).

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

/// Where `setsid(1)` (util-linux) is looked for; never the `PATH`.
const SETSID: [&str; 2] = ["/usr/bin/setsid", "/bin/setsid"];

/// Whether a terminal interface of Clio (the chat, the installer's screens) holds the terminal.
static HELD: AtomicBool = AtomicBool::new(false);

/// Said by the terminal interface when it takes the terminal (`true`) and gives it back.
pub fn terminal_held(held: bool) {
    HELD.store(held, Ordering::SeqCst);
}

/// A program for Clio to start: [`command`] or [`command_foreground`]. The builder methods are
/// `std::process::Command`'s; `spawn`, `output` and `status` first check, as `execvp` would with
/// the child's `PATH`, that the program is there and can be run, so a missing one fails to start
/// with the same error as without `setsid(1)` in front, and nothing is started.
pub struct Command {
    inner: std::process::Command,
    program: OsString,
    /// Whether `setsid(1)` is in front (the check is only needed then).
    setsid: bool,
    /// The child's `PATH`, when the caller set (`Some`) or removed (`None`) it.
    path: Option<Option<OsString>>,
    cleared: bool,
    cwd: Option<PathBuf>,
}

/// A `Command` for `program`, in a session (and a process group) of its own, its standard input
/// empty unless the caller sets another. Every program Clio starts is built here or by
/// [`command_foreground`] (clippy's `disallowed-methods` refuses `Command::new` elsewhere); the
/// few that must talk to the person on the terminal say why where they are built. Its process
/// group is its pid, as with `process_group(0)`: a group kill reaches what it started.
///
/// On Linux `setsid(1)` goes in front: the standard library makes a session only with `unsafe`
/// (`pre_exec`) or on nightly (`CommandExt::setsid`). It runs `program` the way the standard
/// library would (`execvp`, the child's `PATH`), with the same pid (it forks only when it leads
/// its process group, which nothing here asks for). Without it (macOS) a process group of its
/// own: there a child cannot read the terminal (`SIGTTIN`), but one that ignores `SIGTTOU` can
/// still change it.
#[allow(clippy::disallowed_methods)]
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let program = program.as_ref().to_owned();
    let setsid = SETSID.iter().map(Path::new).find(|p| p.is_file());
    let (mut inner, setsid) = match setsid {
        Some(s) if cfg!(target_os = "linux") => {
            let mut c = std::process::Command::new(s);
            c.arg("--").arg(&program);
            (c, true)
        }
        _ => {
            let mut c = std::process::Command::new(&program);
            std::os::unix::process::CommandExt::process_group(&mut c, 0);
            (c, false)
        }
    };
    inner.stdin(Stdio::null());
    Command {
        inner,
        program,
        setsid,
        path: None,
        cleared: false,
        cwd: None,
    }
}

/// [`command`] for a plain command at the person's shell that shows its progress (`clio
/// setup`'s downloads, `clio update`, Pi's install): while no terminal interface of Clio holds
/// the terminal, the program stays in Clio's process group, so Ctrl-C there stops it with Clio.
/// Its standard input is still empty. While one does (the chat, the installer's screens), it is
/// [`command`]: a session of its own.
#[allow(clippy::disallowed_methods)]
pub fn command_foreground(program: impl AsRef<OsStr>) -> Command {
    if HELD.load(Ordering::SeqCst) {
        return command(program);
    }
    let program = program.as_ref().to_owned();
    let mut inner = std::process::Command::new(&program);
    inner.stdin(Stdio::null());
    Command {
        inner,
        program,
        setsid: false,
        path: None,
        cleared: false,
        cwd: None,
    }
}

impl Command {
    pub fn arg(&mut self, a: impl AsRef<OsStr>) -> &mut Self {
        self.inner.arg(a);
        self
    }

    pub fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.inner.args(args);
        self
    }

    pub fn env(&mut self, k: impl AsRef<OsStr>, v: impl AsRef<OsStr>) -> &mut Self {
        if k.as_ref() == "PATH" {
            self.path = Some(Some(v.as_ref().to_owned()));
        }
        self.inner.env(k, v);
        self
    }

    pub fn envs<I, K, V>(&mut self, vars: I) -> &mut Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
    {
        for (k, v) in vars {
            self.env(k, v);
        }
        self
    }

    pub fn env_remove(&mut self, k: impl AsRef<OsStr>) -> &mut Self {
        if k.as_ref() == "PATH" {
            self.path = Some(None);
        }
        self.inner.env_remove(k);
        self
    }

    pub fn env_clear(&mut self) -> &mut Self {
        self.cleared = true;
        self.path = None;
        self.inner.env_clear();
        self
    }

    pub fn current_dir(&mut self, d: impl AsRef<Path>) -> &mut Self {
        self.cwd = Some(d.as_ref().to_owned());
        self.inner.current_dir(d);
        self
    }

    pub fn stdin(&mut self, s: impl Into<Stdio>) -> &mut Self {
        self.inner.stdin(s);
        self
    }

    pub fn stdout(&mut self, s: impl Into<Stdio>) -> &mut Self {
        self.inner.stdout(s);
        self
    }

    pub fn stderr(&mut self, s: impl Into<Stdio>) -> &mut Self {
        self.inner.stderr(s);
        self
    }

    pub fn spawn(&mut self) -> io::Result<Child> {
        self.runnable()?;
        self.inner.spawn()
    }

    pub fn output(&mut self) -> io::Result<Output> {
        self.runnable()?;
        self.inner.output()
    }

    pub fn status(&mut self) -> io::Result<ExitStatus> {
        self.runnable()?;
        self.inner.status()
    }

    /// `execvp`'s answer for the program, with the child's `PATH` and folder: `ENOENT` when no
    /// candidate is there, `EACCES` when one is but none can be run (a folder, no execute bit).
    fn runnable(&self) -> io::Result<()> {
        if !self.setsid {
            return Ok(());
        }
        let cwd = self.cwd.clone().unwrap_or_else(|| PathBuf::from("."));
        let program = Path::new(&self.program);
        let candidates: Vec<PathBuf> = if self.program.as_encoded_bytes().contains(&b'/') {
            vec![cwd.join(program)]
        } else {
            let path = match &self.path {
                Some(p) => p.clone(),
                None if self.cleared => None,
                None => std::env::var_os("PATH"),
            };
            // glibc's default (`_CS_PATH`) when the child has no `PATH`.
            let path = path.unwrap_or_else(|| "/bin:/usr/bin".into());
            std::env::split_paths(&path)
                .map(|d| {
                    if d.as_os_str().is_empty() {
                        cwd.clone()
                    } else {
                        cwd.join(d)
                    }
                })
                .map(|d| d.join(program))
                .collect()
        };
        let mut denied = false;
        for c in candidates {
            match std::fs::metadata(&c) {
                Ok(m)
                    if !m.is_dir()
                        && rustix::fs::access(&c, rustix::fs::Access::EXEC_OK).is_ok() =>
                {
                    return Ok(());
                }
                Ok(_) => denied = true,
                Err(e) if e.raw_os_error() == Some(13) => denied = true,
                Err(_) => {}
            }
        }
        // ENOENT and EACCES are 2 and 13 on Linux, the only system with `setsid(1)` here.
        Err(io::Error::from_raw_os_error(if denied { 13 } else { 2 }))
    }
}

/// Test support shared by the crates' tests (feature `test-support`).
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use std::process::Stdio;

    /// Runs this test binary's test `name` again with a terminal of its own as its controlling
    /// terminal (Python's `pty.fork`), `CLIO_TTY_CHILD` set, and gives what it printed; `None`
    /// (a SKIPPED line) without `python3`. The child, seeing `CLIO_TTY_CHILD`, checks that
    /// `/dev/tty` opens for itself, then starts the programs under test.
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
        let Ok(o) = std::process::Command::new("python3")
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
    pub fn has_terminal() -> bool {
        std::fs::File::open("/dev/tty").is_ok()
    }

    /// A shell line that says whether it could open `/dev/tty`.
    pub const TRY_TTY: &str =
        "if true </dev/tty 2>/dev/null; then echo CHILD-OPENED-TTY; else echo CHILD-NO-TTY; fi";
}

#[cfg(test)]
mod tests {
    use super::testing::*;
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

    // The other two ways a child can make typed keys vanish, a flush of the terminal's input and
    // a mode change (`TCSAFLUSH`), both need the terminal open: in a session of its own each
    // fails at the open, with `ENXIO`.
    #[test]
    fn a_child_cannot_flush_or_change_the_terminal_its_parent_controls() {
        const TRY: &str = r#"import errno, os, termios
for what in ('flush', 'mode'):
    try:
        fd = os.open('/dev/tty', os.O_RDWR | os.O_NOCTTY)
    except OSError as e:
        print('CHILD', what, 'open', errno.errorcode[e.errno])
        continue
    if what == 'flush':
        termios.tcflush(fd, termios.TCIFLUSH)
    else:
        termios.tcsetattr(fd, termios.TCSAFLUSH, termios.tcgetattr(fd))
    print('CHILD', what, 'done')
"#;
        if std::env::var_os("CLIO_TTY_CHILD").is_some() {
            assert!(has_terminal(), "the test has no terminal to try with");
            let o = command("python3").args(["-I", "-c", TRY]).output().unwrap();
            print!("{}", String::from_utf8_lossy(&o.stdout));
            return;
        }
        let name = "child::tests::a_child_cannot_flush_or_change_the_terminal_its_parent_controls";
        let Some(out) = in_a_terminal(name) else {
            return;
        };
        assert!(out.contains("1 passed"), "{out}");
        if cfg!(target_os = "linux") && SETSID.iter().any(|p| Path::new(p).is_file()) {
            assert!(
                out.contains("CHILD flush open ENXIO") && out.contains("CHILD mode open ENXIO"),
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

    /// The error `std::process::Command` gives for `program` with `path` as the child's `PATH`.
    #[allow(clippy::disallowed_methods)]
    fn std_error(program: &str, path: Option<&str>) -> std::io::Error {
        let mut c = std::process::Command::new(program);
        if let Some(p) = path {
            c.env_clear().env("PATH", p);
        }
        c.stdin(Stdio::null()).status().unwrap_err()
    }

    // A program that is not there, or cannot be run, fails to start exactly as without the
    // session: same error, same kind, and nothing is started.
    #[test]
    fn a_missing_or_unrunnable_program_fails_to_start_as_it_always_did() {
        let d = tempfile::tempdir().unwrap();
        let plain = d.path().join("clio-plain");
        std::fs::write(&plain, "#!/bin/sh\n").unwrap();
        let dir = d.path().to_str().unwrap();
        for (program, path) in [
            ("clio-no-such-program", None),
            ("clio-no-such-program", Some(dir)),
            ("clio-plain", Some(dir)),
            (plain.to_str().unwrap(), None),
            ("/nonexistent/clio-no-such-program", None),
            (dir, None),
        ] {
            let want = std_error(program, path);
            let mut c = command(program);
            if let Some(p) = path {
                c.env_clear().env("PATH", p);
            }
            let got = c.status().unwrap_err();
            assert_eq!(
                (got.kind(), got.raw_os_error()),
                (want.kind(), want.raw_os_error()),
                "{program} {path:?}: {got} / {want}"
            );
        }
        // Found on the child's PATH, not the caller's: it runs (in its own session).
        std::fs::set_permissions(&plain, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let st = command("clio-plain").env("PATH", dir).status().unwrap();
        assert!(st.success());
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
