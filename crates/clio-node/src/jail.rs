//! A jail for ONE command, built on `bwrap` (bubblewrap). Nothing here runs a shell: the caller
//! hands over an explicit argv. Everything fails closed: if `bwrap`, `prlimit` or unprivileged
//! namespaces are missing, `Jail::detect` / `Jail::probe` return an error and nothing runs with
//! less jail than asked for.
//!
//! What the command sees: a new root made of the read-only `/usr` (plus the symlinks or folders
//! `/bin`, `/lib`, `/lib64` and the loader cache), a private `/proc`, `/dev` and `/tmp`, and the
//! working folder at `/work` (read and write). Nothing else of the person's machine is mounted.
//! No network, no other processes, an empty environment with a fixed `PATH`.
//!
//! What it does NOT do (see docs/threat-model.md): no seccomp filter (the kernel's whole syscall
//! surface stays reachable), no CPU-time accounting beyond `prlimit`, no disk quota on `/work`,
//! no protection against a kernel bug or a side channel.

use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Oldest `bwrap` accepted: 0.8.0 added `--disable-userns`, which we require.
pub const MIN_BWRAP: (u32, u32, u32) = (0, 8, 0);
/// `--size` for `--tmpfs` arrived in 0.9.0; older versions run with an unbounded `/tmp`.
const SIZE_BWRAP: (u32, u32, u32) = (0, 9, 0);
/// The environment of the jailed command. Nothing else exists in it.
const FIXED_PATH: &str = "/usr/bin:/bin";
const TRUSTED_DIRS: [&str; 3] = ["/usr/bin", "/bin", "/usr/local/bin"];

#[derive(Debug, Clone)]
pub struct Limits {
    /// Wall-clock time; the whole jail is killed when it passes.
    pub timeout: Duration,
    /// Bytes kept per stream (the tail). Far more output than this kills the command.
    pub max_output: usize,
    /// `RLIMIT_CPU`, seconds.
    pub cpu_secs: u64,
    /// `RLIMIT_AS`, bytes.
    pub mem_bytes: u64,
    /// `RLIMIT_NPROC` (counts threads too), inside the jail's own user namespace.
    pub procs: u64,
    /// `RLIMIT_FSIZE`: the largest file the command can write.
    pub file_bytes: u64,
    pub open_files: u64,
    /// Size of the `/tmp` tmpfs (only enforced when `bwrap` is 0.9 or newer).
    pub tmp_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(120),
            max_output: 64 * 1024,
            cpu_secs: 120,
            mem_bytes: 2 << 30,
            procs: 128,
            file_bytes: 64 << 20,
            open_files: 512,
            tmp_bytes: 256 << 20,
        }
    }
}

/// One command to run.
#[derive(Debug, Clone, Default)]
pub struct Job {
    /// The working folder, mounted read-write at `/work`. Must be an existing directory.
    pub work: PathBuf,
    /// Paths relative to `work` that must stay read-only inside the jail (if they exist).
    pub read_only: Vec<String>,
    /// The whole working folder is mounted read-only (a review: it reads, and writes only `/tmp`).
    pub work_read_only: bool,
    /// `argv[0]` must be an absolute path inside the jail (for example `/usr/bin/python3`).
    pub argv: Vec<String>,
    /// Variables of the jailed command, besides the fixed ones.
    pub env: Vec<(String, String)>,
    /// Extra read-only mounts `(host, inside)`, for a toolchain that lives outside `/usr`.
    pub mounts: Vec<(PathBuf, PathBuf)>,
    /// Overrides the jail's limits for this job.
    pub limits: Option<Limits>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JailOutput {
    pub exit_code: Option<i32>,
    /// The signal that ended the command, when it did not exit by itself.
    pub signal: Option<i32>,
    pub timed_out: bool,
    /// Stopped because it wrote far more than `max_output`.
    pub flooded: bool,
    /// Stopped because the caller asked (the person aborted, the session ended).
    pub stopped: bool,
    /// Stopped (with `stopped`) because a file it was kept from, hidden or read-only, was
    /// replaced, created or removed under its name outside its jail while it ran (S-75, S-76).
    pub wall_changed: bool,
    pub stdout: String,
    pub stderr: String,
    /// Some output was dropped (only the tail is kept).
    pub truncated: bool,
    pub elapsed_ms: u64,
}

impl JailOutput {
    pub fn success(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out && !self.flooded
    }
}

#[derive(Debug, Clone)]
pub struct Jail {
    bwrap: PathBuf,
    prlimit: PathBuf,
    kill: Option<PathBuf>,
    version: (u32, u32, u32),
    pub limits: Limits,
}

/// `name` in the system folders (`TRUSTED_DIRS`), never on the `PATH`.
pub fn find_in_trusted(name: &str) -> Option<PathBuf> {
    TRUSTED_DIRS
        .iter()
        .map(|d| Path::new(d).join(name))
        .find(|p| p.is_file())
}

fn push(a: &mut Vec<String>, xs: &[&str]) {
    a.extend(xs.iter().map(|s| (*s).to_owned()));
}

fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let v = text.split_whitespace().last()?;
    let mut it = v.split('.').map(|n| n.parse::<u32>().ok());
    Some((it.next()??, it.next()??, it.next().flatten().unwrap_or(0)))
}

/// The version of `bwrap`, refused when older than `MIN_BWRAP`.
pub(crate) fn bwrap_version(bwrap: &Path) -> Result<(u32, u32, u32), String> {
    let out = clio_core::child::command(bwrap)
        .arg("--version")
        .env_clear()
        .output()
        .map_err(|e| format!("could not run {}: {e}", bwrap.display()))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let version = parse_version(&text)
        .ok_or_else(|| format!("could not read the bwrap version from {text:?}"))?;
    if version < MIN_BWRAP {
        return Err(format!(
            "bwrap {}.{}.{} is too old, 0.8.0 or newer is needed (--disable-userns)",
            version.0, version.1, version.2
        ));
    }
    Ok(version)
}

/// Where a command's output goes as it comes (a background job's file), besides its tail.
pub type Sink = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// Keeps the last `cap` bytes of a stream and counts all of them.
struct Tail {
    buf: Mutex<Vec<u8>>,
    total: AtomicUsize,
    done: AtomicBool,
}

fn drain(
    mut r: impl Read,
    tail: &Tail,
    cap: usize,
    over: &AtomicBool,
    flood_at: usize,
    sink: Option<&Sink>,
) {
    let mut chunk = [0u8; 8192];
    while let Ok(n) = r.read(&mut chunk) {
        if n == 0 {
            break;
        }
        if let Some(s) = sink {
            s(&chunk[..n]);
        }
        let total = tail.total.fetch_add(n, Ordering::SeqCst) + n;
        if total > flood_at {
            over.store(true, Ordering::SeqCst);
        }
        if let Ok(mut b) = tail.buf.lock() {
            b.extend_from_slice(&chunk[..n]);
            if b.len() > cap * 2 {
                let cut = b.len() - cap;
                b.drain(..cut);
            }
        }
    }
    tail.done.store(true, Ordering::SeqCst);
}

/// Kills the jail when dropped, so a failing caller leaves nothing running.
struct Reaper<'a> {
    child: Child,
    kill: Option<&'a Path>,
    /// A command that stops what the child started elsewhere (a systemd unit), run after the kill.
    stop: Option<&'a [String]>,
}

impl Reaper<'_> {
    fn kill_all(&mut self) {
        // The jail's own pid namespace dies with its first process; the group kill is a belt.
        if let Some(k) = self.kill {
            let _ = clio_core::child::command(k)
                .args(["-KILL", "--"])
                .arg(format!("-{}", self.child.id()))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.child.kill();
        if let Some([prog, args @ ..]) = self.stop {
            let _ = clio_core::child::command(prog)
                .args(args)
                .env_clear()
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

impl Drop for Reaper<'_> {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            self.kill_all();
        }
        let _ = self.child.wait();
    }
}

impl Jail {
    /// Finds `bwrap` and `prlimit` in the system folders and checks the `bwrap` version. This
    /// does NOT prove namespaces work on this kernel: `probe` does.
    pub fn detect() -> Result<Self, String> {
        if !cfg!(target_os = "linux") {
            return Err("the jail exists only on Linux (it needs bubblewrap)".into());
        }
        let bwrap = find_in_trusted("bwrap")
            .ok_or("bwrap (bubblewrap) is not installed in /usr/bin, /bin or /usr/local/bin")?;
        let prlimit = find_in_trusted("prlimit")
            .ok_or("prlimit (util-linux) is not installed: there would be no resource limits")?;
        let version = bwrap_version(&bwrap)?;
        if !Path::new("/usr").is_dir() {
            return Err("there is no /usr to mount read-only".into());
        }
        Ok(Self {
            bwrap,
            prlimit,
            kill: find_in_trusted("kill"),
            version,
            limits: Limits::default(),
        })
    }

    /// Where `bwrap` is (always in a system folder: `find_in_trusted`).
    pub fn bwrap(&self) -> &Path {
        &self.bwrap
    }

    pub fn bwrap_version(&self) -> String {
        format!("{}.{}.{}", self.version.0, self.version.1, self.version.2)
    }

    /// Runs a trivial command in the jail. An error means the jail cannot start here (the kernel
    /// forbids unprivileged user namespaces, AppArmor blocks `bwrap`, ...): do not offer tools.
    pub fn probe(&self) -> Result<(), String> {
        let work = ScratchDir::new("probe")?;
        let true_bin = find_in_trusted("true").ok_or("no /usr/bin/true to probe with")?;
        let job = Job {
            work: work.path().to_path_buf(),
            argv: vec![true_bin.to_string_lossy().into_owned()],
            limits: Some(Limits {
                timeout: Duration::from_secs(20),
                ..self.limits.clone()
            }),
            ..Job::default()
        };
        let out = self.run(&job)?;
        if out.success() {
            return Ok(());
        }
        let why = out.stderr.lines().next().unwrap_or("").trim().to_owned();
        Err(format!(
            "bwrap cannot start here ({}): the kernel or the system policy probably forbids unprivileged user namespaces",
            if why.is_empty() {
                "no message".into()
            } else {
                why
            }
        ))
    }

    /// The exact argv of `bwrap`. Public so tests (and a reviewer) can read what the jail is.
    pub fn bwrap_args(&self, job: &Job) -> Result<Vec<String>, String> {
        let work = job
            .work
            .canonicalize()
            .map_err(|e| format!("working folder {}: {e}", job.work.display()))?;
        if !work.is_dir() {
            return Err(format!("{} is not a folder", work.display()));
        }
        let lim = job.limits.as_ref().unwrap_or(&self.limits);
        let mut a: Vec<String> = Vec::new();
        push(
            &mut a,
            &[
                "--unshare-all",
                "--unshare-user", // `--unshare-all` only tries this one: we require it
                "--unshare-cgroup",
                "--disable-userns",
                "--cap-drop",
                "ALL",
                "--die-with-parent",
                "--new-session",
                "--clearenv",
                "--setenv",
                "PATH",
                FIXED_PATH,
                "--setenv",
                "HOME",
                "/tmp/home",
                "--setenv",
                "LANG",
                "C.UTF-8",
                "--setenv",
                "TMPDIR",
                "/tmp",
            ],
        );
        for (k, v) in &job.env {
            a.extend(["--setenv".into(), k.clone(), v.clone()]);
        }
        push(&mut a, &["--ro-bind", "/usr", "/usr"]);
        for top in ["/bin", "/sbin", "/lib", "/lib32", "/lib64"] {
            match std::fs::symlink_metadata(top) {
                Ok(m) if m.is_symlink() => {
                    let t = std::fs::read_link(top).map_err(|e| format!("{top}: {e}"))?;
                    a.extend([
                        "--symlink".into(),
                        t.to_string_lossy().into_owned(),
                        top.into(),
                    ]);
                }
                Ok(m) if m.is_dir() => {
                    a.extend(["--ro-bind".into(), top.into(), top.into()]);
                }
                _ => {}
            }
        }
        if Path::new("/etc/ld.so.cache").is_file() {
            push(
                &mut a,
                &["--ro-bind", "/etc/ld.so.cache", "/etc/ld.so.cache"],
            );
        }
        push(&mut a, &["--proc", "/proc", "--dev", "/dev"]);
        if self.version >= SIZE_BWRAP {
            a.extend(["--size".into(), lim.tmp_bytes.to_string()]);
        }
        a.extend([
            "--tmpfs".into(),
            "/tmp".into(),
            "--dir".into(),
            "/tmp/home".into(),
        ]);
        for (host, inside) in &job.mounts {
            a.extend([
                "--ro-bind".into(),
                host.to_string_lossy().into_owned(),
                inside.to_string_lossy().into_owned(),
            ]);
        }
        let w = work.to_string_lossy().into_owned();
        let bind = if job.work_read_only {
            "--ro-bind"
        } else {
            "--bind"
        };
        a.extend([bind.into(), w.clone(), "/work".into()]);
        for rel in &job.read_only {
            let host = work.join(rel);
            if host.exists() && !rel.contains("..") {
                a.extend([
                    "--ro-bind".into(),
                    host.to_string_lossy().into_owned(),
                    format!("/work/{rel}"),
                ]);
            }
        }
        // The root is a tmpfs; nothing may be created in it outside the mounts above.
        a.extend([
            "--remount-ro".into(),
            "/".into(),
            "--chdir".into(),
            "/work".into(),
        ]);
        a.push("--".into());
        a.extend([
            self.prlimit.to_string_lossy().into_owned(),
            format!("--cpu={}", lim.cpu_secs),
            format!("--as={}", lim.mem_bytes),
            format!("--nproc={}", lim.procs),
            format!("--fsize={}", lim.file_bytes),
            format!("--nofile={}", lim.open_files),
            "--core=0".into(),
            "--".into(),
        ]);
        let first = job.argv.first().ok_or("empty command")?;
        if !first.starts_with('/') {
            return Err(format!("{first:?} is not an absolute path inside the jail"));
        }
        a.extend(job.argv.iter().cloned());
        Ok(a)
    }

    /// Runs the job and waits for it. `Err` means the jail itself could not be built or started
    /// as a process; a command that fails or is killed is an `Ok` with its outcome.
    pub fn run(&self, job: &Job) -> Result<JailOutput, String> {
        let lim = job.limits.as_ref().unwrap_or(&self.limits);
        let args = self.bwrap_args(job)?;
        run_command(
            &self.bwrap,
            &args,
            Some(lim.timeout),
            lim.max_output,
            self.kill.as_deref(),
            None,
            &|| false,
            None,
            None,
        )
    }
}

/// Runs `program` with `args` and waits for it, keeping the tails of its output. `Err` means it
/// could not start; a command that fails or is killed is an `Ok`.
/// Runs it to its end, or until `timeout` (none: no limit), a flood of output, or `cancel`
/// says so (asked every 10 ms); then kills everything it started.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_command(
    program: &Path,
    args: &[String],
    timeout: Option<Duration>,
    max_output: usize,
    kill: Option<&Path>,
    stop: Option<&[String]>,
    cancel: &dyn Fn() -> bool,
    sink: Option<&Sink>,
    input: Option<Vec<u8>>,
) -> Result<JailOutput, String> {
    // In a session and a process group of its own (`child::command`): the group kill reaches
    // everything it started, and nothing of it has the chat's terminal.
    let mut cmd = clio_core::child::command(program);
    cmd.args(args)
        .env_clear()
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // The launcher gets an EMPTY environment too: `bwrap`'s own environment stays readable
    // inside the jail as /proc/1/environ, so nothing of the caller's may be in it.
    let started = Instant::now();
    let mut reaper = Reaper {
        child: cmd
            .spawn()
            .map_err(|e| format!("could not start {}: {e}", program.display()))?,
        kill,
        stop,
    };
    // What it reads on its input, written from a thread of its own and then closed.
    if let (Some(bytes), Some(mut pipe)) = (input, reaper.child.stdin.take()) {
        std::thread::spawn(move || {
            let mut bytes = bytes;
            let _ = std::io::Write::write_all(&mut pipe, &bytes);
            bytes.fill(0);
        });
    }
    // A command with a sink keeps its own capped record of what it wrote: no flood to stop.
    let flood_at = if sink.is_some() {
        usize::MAX
    } else {
        max_output.saturating_mul(8).max(1 << 20)
    };
    let over = Arc::new(AtomicBool::new(false));
    let mk = || {
        Arc::new(Tail {
            buf: Mutex::new(Vec::new()),
            total: AtomicUsize::new(0),
            done: AtomicBool::new(false),
        })
    };
    let (so, se) = (mk(), mk());
    for (pipe, tail) in [
        (
            reaper
                .child
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
            so.clone(),
        ),
        (
            reaper
                .child
                .stderr
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
            se.clone(),
        ),
    ] {
        let (over, cap, sink) = (over.clone(), max_output, sink.cloned());
        match pipe {
            Some(p) => {
                std::thread::spawn(move || drain(p, &tail, cap, &over, flood_at, sink.as_ref()));
            }
            None => tail.done.store(true, Ordering::SeqCst),
        }
    }
    let (mut timed_out, mut flooded, mut stopped) = (false, false, false);
    let status = loop {
        if let Some(s) = reaper.child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if timeout.is_some_and(|t| started.elapsed() >= t) {
            timed_out = true;
        } else if over.load(Ordering::SeqCst) {
            flooded = true;
        } else if cancel() {
            stopped = true;
        }
        if timed_out || flooded || stopped {
            reaper.kill_all();
            break reaper.child.wait().map_err(|e| e.to_string())?;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // The pipes close with the jail; give the readers a moment, never wait on them forever.
    let until = Instant::now() + Duration::from_secs(2);
    while !(so.done.load(Ordering::SeqCst) && se.done.load(Ordering::SeqCst))
        && Instant::now() < until
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    let text = |t: &Tail| {
        let b = t.buf.lock().map(|b| b.clone()).unwrap_or_default();
        let keep = &b[b.len().saturating_sub(max_output)..];
        String::from_utf8_lossy(keep).into_owned()
    };
    let truncated = so.total.load(Ordering::SeqCst) > max_output
        || se.total.load(Ordering::SeqCst) > max_output;
    Ok(JailOutput {
        exit_code: status.code(),
        signal: status.signal(),
        timed_out,
        flooded,
        stopped,
        wall_changed: false,
        stdout: text(&so),
        stderr: text(&se),
        truncated,
        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

/// A private temporary folder (mode 0700) that is removed when dropped.
pub struct ScratchDir(PathBuf);

impl ScratchDir {
    pub fn new(label: &str) -> Result<Self, String> {
        Self::new_in(&std::env::temp_dir(), label)
    }

    /// Made fresh inside `parent` under a name nobody can guess: `mkdir` fails on any name already
    /// there, a link too, so it is never a folder someone else made.
    pub fn new_in(parent: &Path, label: &str) -> Result<Self, String> {
        use std::os::unix::fs::DirBuilderExt;
        let mut bytes = [0u8; 16];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut bytes))
            .map_err(|e| format!("/dev/urandom: {e}"))?;
        let name: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let p = parent.join(format!("clio-jail-{label}-{name}"));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&p)
            .map_err(|e| format!("{}: {e}", p.display()))?;
        Ok(Self(p))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// Writes a new file (0600): never one already there, never through a link.
pub(crate) fn write_new(p: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
        .open(p)
        .and_then(|mut f| std::io::Write::write_all(&mut f, bytes))
}

impl Drop for ScratchDir {
    // `remove_dir_all` removes a link inside, never what it points to.
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every jailed command and every launcher run (`bwrap`, `sudo systemd-run`) goes through
    // `run_command`: run inside a terminal of its own, what it starts cannot open that terminal;
    // stopped, the group kill ends what it started too, and the launcher's stop runs after it.
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_jailed_command_has_no_terminal_and_its_stop_reaches_what_it_started() {
        let Some(kill) = find_in_trusted("kill") else {
            eprintln!("SKIPPED (no kill in the system folders; nothing was tested)");
            return;
        };
        if std::env::var_os("CLIO_TTY_CHILD").is_some() {
            assert!(
                clio_core::child::testing::has_terminal(),
                "no terminal to try with"
            );
            let t = tempfile::tempdir().unwrap();
            let (pidfile, stopped) = (t.path().join("pid"), t.path().join("stopped"));
            let script = format!(
                "{}; sleep 1000 & echo $! > '{}'; wait",
                clio_core::child::testing::TRY_TTY,
                pidfile.display()
            );
            let stop = [
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                format!("echo stopped > '{}'", stopped.display()),
            ];
            let o = run_command(
                Path::new("/bin/sh"),
                &["-c".into(), script],
                None,
                4096,
                Some(&kill),
                Some(&stop),
                // Stopped once what it started is there: a condition, not a clock.
                &|| std::fs::read_to_string(&pidfile).is_ok_and(|p| p.ends_with('\n')),
                None,
                None,
            )
            .unwrap();
            let pid = std::fs::read_to_string(&pidfile).unwrap().trim().to_owned();
            let end = Instant::now() + Duration::from_secs(10);
            let dead = || {
                std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |s| {
                    s.rsplit(')')
                        .next()
                        .unwrap_or("")
                        .trim_start()
                        .starts_with('Z')
                })
            };
            while !dead() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
            println!(
                "{} stopped={} grandchild_dead={} stop_ran={}",
                o.stdout.trim(),
                o.stopped,
                dead(),
                stopped.exists()
            );
            return;
        }
        let name = module_path!().split_once("::").unwrap().1;
        let name = format!(
            "{name}::a_jailed_command_has_no_terminal_and_its_stop_reaches_what_it_started"
        );
        let Some(out) = clio_core::child::testing::in_a_terminal(&name) else {
            return;
        };
        assert!(out.contains("1 passed"), "{out}");
        assert!(
            out.contains("CHILD-NO-TTY stopped=true grandchild_dead=true stop_ran=true"),
            "{out}"
        );
    }

    // No child of clio inherits its input, which in the chat is the person's terminal: the group
    // kill of a command that ran out of time gets /dev/null. The test runs again as a child of
    // itself whose input is a pipe, so that an inherited input would show as that pipe.
    // Linux only: it reads where the child's input is from /proc.
    #[cfg(target_os = "linux")]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_kill_of_a_command_out_of_time_does_not_inherit_the_input() {
        let Some(real) = find_in_trusted("kill") else {
            eprintln!("SKIPPED (no kill in the system folders; nothing was tested)");
            return;
        };
        if let Some(marker) = std::env::var_os("CLIO_STDIN_MARKER") {
            let marker = PathBuf::from(marker);
            let kill = marker.with_file_name("kill");
            std::fs::write(
                &kill,
                format!(
                    "#!/bin/sh\nreadlink /proc/self/fd/0 > '{}'\nexec '{}' \"$@\"\n",
                    marker.display(),
                    real.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&kill, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
            let o = run_command(
                Path::new("/bin/sh"),
                &["-c".into(), "sleep 30".into()],
                Some(Duration::from_millis(300)),
                1024,
                Some(&kill),
                None,
                &|| false,
                None,
                None,
            )
            .unwrap();
            assert!(o.timed_out, "{o:?}");
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let marker = t.path().join("stdin");
        let name = module_path!().split_once("::").unwrap().1;
        let o = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{name}::the_kill_of_a_command_out_of_time_does_not_inherit_the_input"),
            ])
            .env("CLIO_STDIN_MARKER", &marker)
            .stdin(Stdio::piped())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&o.stdout);
        assert!(o.status.success() && said.contains("1 passed"), "{said}");
        assert_eq!(
            std::fs::read_to_string(&marker).unwrap().trim(),
            "/dev/null"
        );
    }

    #[test]
    fn versions_parse() {
        assert_eq!(parse_version("bubblewrap 0.13.1\n"), Some((0, 13, 1)));
        assert_eq!(parse_version("bubblewrap 0.8"), Some((0, 8, 0)));
        assert_eq!(parse_version("nonsense"), None);
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_relative_binary_is_refused_before_anything_starts() {
        let Ok(j) = Jail::detect() else { return };
        let d = ScratchDir::new("t").unwrap();
        let job = Job {
            work: d.path().into(),
            argv: vec!["python3".into()],
            ..Job::default()
        };
        assert!(j.bwrap_args(&job).is_err());
    }

    // A self-test's file is always new: a file or a link already at its name is refused and
    // left as it was, and so is what the link points to.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_new_file_is_never_one_already_there_nor_written_through_a_link() {
        let d = ScratchDir::new("t").unwrap();
        let (kept, link) = (d.path().join("kept"), d.path().join("link"));
        std::fs::write(&kept, "the person's").unwrap();
        std::os::unix::fs::symlink(&kept, &link).unwrap();
        assert!(write_new(&kept, b"decoy").is_err());
        assert!(write_new(&link, b"decoy").is_err());
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "the person's");
        let fresh = ScratchDir::new_in(d.path(), "t").unwrap();
        write_new(&fresh.path().join("new"), b"decoy").unwrap();
        assert_ne!(
            fresh.path(),
            ScratchDir::new_in(d.path(), "t").unwrap().path()
        );
    }
}
