//! How Clio starts a program: in a session of its own, so that it has no controlling terminal.
//! A child that has the chat's terminal can read the keys the person types, or throw them away
//! (`tcflush`, `TCSAFLUSH`), while the chat waits for them: a key typed then never shows (the CI
//! failure of 2026-11-29). In a session of its own, `/dev/tty` does not open (`ENXIO`).

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Output, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether a terminal interface of Clio (the chat, the installer's screens) holds the terminal.
static HELD: AtomicBool = AtomicBool::new(false);

/// Said by the terminal interface when it takes the terminal (`true`) and gives it back. While
/// it is held, a program started with `spawn` or `status` gets the null device for a standard
/// output or error the caller did not set, not the terminal.
pub fn terminal_held(held: bool) {
    HELD.store(held, Ordering::SeqCst);
}

/// The person's variables that say where a host-mode command's walls are (S-75): their ssh-agent
/// and their terminal multiplexers. A tool host starts with an empty environment, so the
/// person's `clio` hands each over as `CLIO_PERSON_<name>`, a name nothing else reads.
pub const PERSON_VARS: [&str; 3] = ["SSH_AUTH_SOCK", "TMUX", "SCREENDIR"];

/// `name` (one of [`PERSON_VARS`]) as the person has it: handed over, this process's own, or
/// both when they differ. A wall hides each: a stale handed-over value never uncovers the real one.
pub fn person_vars(name: &str) -> Vec<OsString> {
    person_vars_from(name, |k| std::env::var_os(k))
}

fn person_vars_from(name: &str, get: impl Fn(&str) -> Option<OsString>) -> Vec<OsString> {
    let mut v: Vec<OsString> = [format!("CLIO_PERSON_{name}"), name.to_owned()]
        .iter()
        .filter_map(|k| get(k))
        .collect();
    v.dedup();
    v
}

/// What the person's `clio` hands a tool host: each of [`PERSON_VARS`] it has, renamed.
pub fn person_env() -> Vec<(String, OsString)> {
    PERSON_VARS
        .iter()
        .filter_map(|n| std::env::var_os(n).map(|v| (format!("CLIO_PERSON_{n}"), v)))
        .collect()
}

/// A program for Clio to start: [`command`] or [`command_foreground`]. The builder methods are
/// `std::process::Command`'s; `spawn`, `output` and `status` first check, as `execvp` would with
/// the child's `PATH`, that the program is there and can be run, so a missing one (or one without
/// the execute bit, or a folder) fails to start with the same error as without `setsid(1)` in
/// front, and nothing is started. Two cases differ, as `setsid(1)`'s own `execvp` decides them: a
/// script whose interpreter is missing starts and exits 127, and an executable file with neither
/// `#!` nor a binary header is run by `/bin/sh` (glibc's fallback) instead of failing with "Exec
/// format error". `output` after `spawn` or `status` on the same command captures nothing for
/// an output the caller did not set (those two set it to inherit, or to null while held).
pub struct Command {
    inner: std::process::Command,
    program: OsString,
    /// Whether `setsid(1)` is in front (the check is only needed then).
    setsid: bool,
    /// The child's `PATH`, when the caller set (`Some`) or removed (`None`) it.
    path: Option<Option<OsString>>,
    cleared: bool,
    cwd: Option<PathBuf>,
    /// Whether the caller set the standard output, and the standard error.
    outputs_set: [bool; 2],
}

/// What makes `clio` a session helper: `clio __clio-session -- <program> <args…>`.
pub const SESSION_ARG: &str = "__clio-session";

/// The binary that puts a program in a session of its own where the system has no `setsid(1)`
/// (macOS): `clio` itself, once its `main` called [`session_main`].
static SESSION_HELPER: OnceLock<PathBuf> = OnceLock::new();

/// The first thing `clio`'s `main` does. Started as `clio __clio-session -- <program> <args…>`, it
/// makes a session of its own and becomes `program` (same pid, `PATH` searched as `execvp`
/// does): what `setsid(1)` does on Linux. It returns only with the code to exit with, 127 when
/// `program` cannot be started. Otherwise it returns `None` and this binary is the helper
/// [`command`] puts in front where there is no `setsid(1)`. In a jail that denies new sessions
/// (Pi's) the program runs in the session it is in: there is no terminal there.
#[allow(clippy::disallowed_methods)]
pub fn session_main() -> Option<i32> {
    use std::os::unix::process::CommandExt;
    let mut a = std::env::args_os().skip(1);
    if a.next().as_deref() != Some(OsStr::new(SESSION_ARG)) {
        if let Ok(exe) = std::env::current_exe() {
            let _ = SESSION_HELPER.set(exe);
        }
        return None;
    }
    let (Some(dash), Some(program)) = (a.next(), a.next()) else {
        return Some(127);
    };
    if dash != "--" {
        return Some(127);
    }
    let _ = rustix::process::setsid();
    let e = std::process::Command::new(&program).args(a).exec();
    eprintln!("clio: {}: {e}", Path::new(&program).display());
    Some(127)
}

/// What goes in front of a program for a session of its own: `setsid --` (Linux) or `clio
/// __clio-session --`; `None` where there is neither.
fn session_front() -> Option<(PathBuf, &'static [&'static str])> {
    crate::sys::session_program()
        .map(|s| (s.to_path_buf(), &["--"][..]))
        .or_else(|| {
            SESSION_HELPER
                .get()
                .map(|c| (c.clone(), &[SESSION_ARG, "--"][..]))
        })
}

/// Waits, a second at most, until `child` (of [`command`]) has left this process's group. `spawn`
/// returns while `setsid(1)` still starts: a `clio` that ended then would have the terminal's
/// hangup take the child too. For a caller that ends right after it starts something to outlive it.
pub fn wait_apart(child: &mut Child) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
    let pid = i32::try_from(child.id())
        .ok()
        .and_then(rustix::process::Pid::from_raw);
    while rustix::process::getpgid(pid).is_ok_and(|group| Some(group) != pid)
        && matches!(child.try_wait(), Ok(None))
        && std::time::Instant::now() < until
    {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// A `Command` for `program`, in a session (and a process group) of its own, its standard input
/// empty unless the caller sets another. Every program Clio starts is built here or by
/// [`command_foreground`] (clippy's `disallowed-methods` refuses `Command::new` elsewhere); the
/// few that must talk to the person on the terminal say why where they are built. Its process
/// group is its pid, as with `process_group(0)`: a group kill reaches what it started.
///
/// On Linux `setsid(1)` goes in front, on macOS `clio` itself ([`session_main`]): the standard
/// library makes a session only with `unsafe` (`pre_exec`) or on nightly (`CommandExt::setsid`).
/// It runs `program` the way the standard library would (`execvp`, the child's `PATH`), with the
/// same pid (`setsid(1)` forks only when it leads its process group, which nothing here asks
/// for). Without either (a binary other than `clio` on macOS, whose own children have no terminal
/// to reach: `clio` started it in a session of its own) a process group of its own: there a child
/// cannot read the terminal (`SIGTTIN`), but one that ignores `SIGTTOU` can still change it.
#[allow(clippy::disallowed_methods)]
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let program = program.as_ref().to_owned();
    let (mut inner, setsid) = match session_front() {
        Some((s, front)) => {
            let mut c = std::process::Command::new(s);
            c.args(front).arg(&program);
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
        outputs_set: [false; 2],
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
        outputs_set: [false; 2],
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
        self.outputs_set[0] = true;
        self.inner.stdout(s);
        self
    }

    pub fn stderr(&mut self, s: impl Into<Stdio>) -> &mut Self {
        self.outputs_set[1] = true;
        self.inner.stderr(s);
        self
    }

    pub fn spawn(&mut self) -> io::Result<Child> {
        self.runnable()?;
        self.outputs();
        self.inner.spawn()
    }

    pub fn output(&mut self) -> io::Result<Output> {
        self.runnable()?;
        self.inner.output()
    }

    pub fn status(&mut self) -> io::Result<ExitStatus> {
        self.runnable()?;
        self.outputs();
        self.inner.status()
    }

    /// For `spawn` and `status` (`output` pipes what the caller did not set): while a terminal
    /// interface of Clio holds the terminal, a standard output or error the caller did not set is
    /// the null device, since a program in another session could still read or flush the
    /// terminal through it; otherwise it is inherited, as by default.
    fn outputs(&mut self) {
        let held = HELD.load(Ordering::SeqCst);
        let unset = || {
            if held {
                Stdio::null()
            } else {
                Stdio::inherit()
            }
        };
        if !self.outputs_set[0] {
            self.inner.stdout(unset());
        }
        if !self.outputs_set[1] {
            self.inner.stderr(unset());
        }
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
        // ENOENT and EACCES are 2 and 13 on Linux and on macOS.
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
    /// `/dev/tty` opens for itself, then starts the programs under test. Past 60 s the child and
    /// every process under it are killed, and what it printed so far comes back with a line
    /// that says so: a test that hangs there fails instead.
    pub fn in_a_terminal(name: &str) -> Option<String> {
        within(name, std::time::Duration::from_secs(60))
    }

    /// [`in_a_terminal`] with `deadline` in place of its 60 s.
    #[allow(clippy::disallowed_methods)]
    pub(crate) fn within(name: &str, deadline: std::time::Duration) -> Option<String> {
        const RUN: &str = r#"import os, pty, select, signal, subprocess, sys, time
end = time.monotonic() + float(sys.argv[1])
pid, fd = pty.fork()
if pid == 0:
    os.execv(sys.argv[2], sys.argv[2:])
out = b''
while True:
    left = end - time.monotonic()
    if left <= 0 or not select.select([fd], [], [], left)[0]:
        ps = subprocess.run(['ps', '-A', '-o', 'pid=', '-o', 'ppid='],
                            capture_output=True, text=True).stdout.split()
        kids = {}
        for p, pp in zip(ps[::2], ps[1::2]):
            kids.setdefault(int(pp), []).append(int(p))
        todo, tree = [pid], []
        while todo:
            p = todo.pop()
            tree.append(p)
            todo += kids.get(p, [])
        for p in tree:
            try:
                os.kill(p, signal.SIGKILL)
            except OSError:
                pass
        out += ('\nin_a_terminal: past the deadline (%s s), killed %s\n' % (sys.argv[1], tree)).encode()
        break
    try:
        d = os.read(fd, 65536)
    except OSError:
        break
    if not d:
        break
    out += d
os.waitpid(pid, 0)
sys.stdout.write(out.decode('utf8', 'replace'))
"#;
        let exe = std::env::current_exe().ok()?;
        let Ok(o) = std::process::Command::new("python3")
            .args(["-I", "-c", RUN])
            .arg(deadline.as_secs().to_string())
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

    /// Makes `clio` (the binary at `exe`) the session helper of this test process, as its `main`
    /// does for `clio` itself.
    pub fn sessions_through(exe: std::path::PathBuf) {
        let _ = super::SESSION_HELPER.set(exe);
    }

    /// Whether [`super::command`] gives a session here.
    pub fn gives_sessions() -> bool {
        super::session_front().is_some()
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
    // The summary of a closed conversation was lost when the terminal went before its closer had a
    // session of its own.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_child_is_waited_for_until_it_is_apart() {
        let sh = |line: &str| {
            std::process::Command::new("/bin/sh")
                .args(["-c", line])
                .spawn()
                .unwrap()
        };
        let group = |c: &Child| {
            let pid = rustix::process::Pid::from_raw(i32::try_from(c.id()).unwrap());
            (rustix::process::getpgid(pid).ok(), pid)
        };
        let mut own = command("sleep").arg("5").spawn().unwrap();
        wait_apart(&mut own);
        let (its, pid) = group(&own);
        assert_eq!(its, pid);
        own.kill().unwrap();
        own.wait().unwrap();
        // One that never leaves, and one that ends, hold nobody.
        let t = std::time::Instant::now();
        let mut stays = sh("exec sleep 5");
        wait_apart(&mut stays);
        assert!(t.elapsed() >= std::time::Duration::from_secs(1));
        stays.kill().unwrap();
        stays.wait().unwrap();
        let t = std::time::Instant::now();
        wait_apart(&mut sh("exit 0"));
        assert!(t.elapsed() < std::time::Duration::from_secs(1));
    }

    // S-75: both the handed-over value and the process's own count, each once.
    #[test]
    fn the_persons_variables_are_both_values_each_once() {
        use std::ffi::OsString;
        let of = |pairs: &'static [(&str, &str)]| {
            super::person_vars_from("TMUX", move |k| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| OsString::from(v))
            })
        };
        assert!(of(&[]).is_empty());
        assert_eq!(of(&[("TMUX", "/a")]), ["/a"]);
        assert_eq!(of(&[("CLIO_PERSON_TMUX", "/b")]), ["/b"]);
        assert_eq!(
            of(&[("CLIO_PERSON_TMUX", "/b"), ("TMUX", "/a")]),
            ["/b", "/a"]
        );
        assert_eq!(of(&[("CLIO_PERSON_TMUX", "/a"), ("TMUX", "/a")]), ["/a"]);
    }

    use super::testing::*;
    use super::*;

    /// Whether [`command`] gives a session here (Linux, `setsid(1)` found); if not, a SKIPPED
    /// line saying that `what` was not tested.
    fn sessions(what: &str) -> bool {
        let yes = gives_sessions();
        if !yes {
            eprintln!(
                "SKIPPED ({what}: not tested, a child here gets only a process group of its own, not a session: not Linux, or no setsid(1))"
            );
        }
        yes
    }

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
        if sessions("the child cannot open the terminal") {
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
            // In a process group only, the child gets `SIGTTOU` and stops: nothing to run.
            if !sessions("the child cannot flush or change the terminal") {
                return;
            }
            let o = command("python3").args(["-I", "-c", TRY]).output().unwrap();
            print!("{}", String::from_utf8_lossy(&o.stdout));
            return;
        }
        let name = "child::tests::a_child_cannot_flush_or_change_the_terminal_its_parent_controls";
        let Some(out) = in_a_terminal(name) else {
            return;
        };
        assert!(out.contains("1 passed"), "{out}");
        if sessions("the child cannot flush or change the terminal") {
            assert!(
                out.contains("CHILD flush open ENXIO") && out.contains("CHILD mode open ENXIO"),
                "{out}"
            );
        }
    }

    // A child in another session that has the terminal as its output could still read or flush
    // it there: while a terminal interface holds it, an output the caller did not set is the
    // null device, by `status` and by `spawn`. Without one, the output is still the terminal.
    // `HELD` is one flag for the whole process: it is set only in the child, which runs this test
    // alone.
    #[test]
    fn under_a_held_terminal_a_child_does_not_get_it_as_its_output() {
        if std::env::var_os("CLIO_TTY_CHILD").is_some() {
            let d = tempfile::tempdir().unwrap();
            let f = d.path().join("fds");
            const FDS: &str =
                "r=; test -t 1 && r=\"$r 1\"; test -t 2 && r=\"$r 2\"; echo \"[${r# }]\" > \"$0\"";
            for held in [true, false] {
                terminal_held(held);
                let mut c = command("sh");
                c.args(["-c", FDS]).arg(&f);
                c.status().unwrap();
                let by_status = std::fs::read_to_string(&f).unwrap();
                c.spawn().unwrap().wait().unwrap();
                let by_spawn = std::fs::read_to_string(&f).unwrap();
                // What the caller set stays as set: pipes the parent reads, files.
                const BOTH: [&str; 2] = ["-c", "echo out; echo err >&2"];
                let o = command("sh")
                    .args(BOTH)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
                    .wait_with_output()
                    .unwrap();
                let piped =
                    [o.stdout, o.stderr].map(|b| String::from_utf8_lossy(&b).trim().to_owned());
                let files = [d.path().join("out"), d.path().join("err")];
                command("sh")
                    .args(BOTH)
                    .stdout(std::fs::File::create(&files[0]).unwrap())
                    .stderr(std::fs::File::create(&files[1]).unwrap())
                    .status()
                    .unwrap();
                let filed = files.map(|f| std::fs::read_to_string(f).unwrap().trim().to_owned());
                terminal_held(false);
                println!(
                    "held={held} status={} spawn={} set: spawn={} status={}",
                    by_status.trim(),
                    by_spawn.trim(),
                    piped.join("/"),
                    filed.join("/")
                );
            }
            return;
        }
        let name = "child::tests::under_a_held_terminal_a_child_does_not_get_it_as_its_output";
        let Some(out) = in_a_terminal(name) else {
            return;
        };
        assert!(out.contains("1 passed"), "{out}");
        let set = "set: spawn=out/err status=out/err";
        assert!(
            out.contains(&format!("held=true status=[] spawn=[] {set}")),
            "{out}"
        );
        assert!(
            out.contains(&format!("held=false status=[1 2] spawn=[1 2] {set}")),
            "{out}"
        );
    }

    // A test that never ends in its terminal (here a program it waits for stops itself, as one
    // in a background group does on `SIGTTOU`) is ended at the deadline: what it printed comes
    // back, and what it started is killed.
    #[test]
    fn a_test_in_a_terminal_that_never_ends_is_ended_at_the_deadline() {
        if std::env::var_os("CLIO_TTY_CHILD").is_some() {
            let _ = command("sh")
                .args(["-c", "echo STOPPING $$; kill -STOP $$"])
                .status();
            return;
        }
        let name = "child::tests::a_test_in_a_terminal_that_never_ends_is_ended_at_the_deadline";
        let Some(out) = within(name, std::time::Duration::from_secs(5)) else {
            return;
        };
        assert!(
            !out.contains("1 passed")
                && out.contains("\nin_a_terminal: past the deadline (5 s), killed ["),
            "{out}"
        );
        let pid = out
            .lines()
            .find_map(|l| l.split("STOPPING ").nth(1).map(str::trim))
            .unwrap_or_else(|| panic!("{out}"));
        let gone = || {
            !command("sh")
                .args(["-c", "kill -0 \"$0\" 2>/dev/null", pid])
                .status()
                .unwrap()
                .success()
        };
        let t = std::time::Instant::now();
        while !gone() {
            assert!(t.elapsed().as_secs() < 10, "{pid} still runs: {out}");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// What a child sees: its session, its group and its pid, and whether `/dev/tty` opens.
    fn seen(c: &mut Command) -> String {
        let o = c.output().unwrap();
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    // The group from `ps` (Linux and macOS); the session from `/proc` (Linux only, empty elsewhere).
    #[test]
    fn a_child_leads_a_session_and_a_group_of_its_own_with_an_empty_input() {
        let script = "read -r line; echo \"in=$line\"; echo $(ps -o pgid= -p $$) $$; \
            cut -d' ' -f6 /proc/$$/stat 2>/dev/null";
        let mut c = command("sh");
        c.args(["-c", script]);
        let out = seen(&mut c);
        let mut lines = out.lines();
        assert_eq!(lines.next(), Some("in="), "{out}");
        let ids: Vec<&str> = lines.next().unwrap_or("").split(' ').collect();
        assert_eq!(ids.len(), 2, "{out}");
        assert_eq!(ids[0], ids[1], "its own process group: {out}");
        if sessions("its own session") {
            assert_eq!(lines.next(), Some(ids[1]), "its own session: {out}");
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
