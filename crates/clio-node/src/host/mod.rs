//! The host launcher: ONE shell command on the person's real machine (`/` as it is, the network
//! only when asked), with Clio's own folders shown empty and read-only. How it is built is the
//! system's (`linux.rs`: `Systemd` or `Bwrap`; `macos.rs`: `Seatbelt`); what a job is, running
//! it, watching its walls and the self-test are common. Everything fails closed: if the launcher cannot be built, nothing
//! runs, never unmasked.
//!
//! The masks are not a wall against the command: with `Systemd` it has `sudo`. They keep Clio's
//! folders out of an ordinary command's sight, not out of root's reach.

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::jail::{JailOutput, Sink, run_command};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;

pub use os::HostJail;
use os::Watch;
pub use os::{clean_up_leftovers, stop_started_by, systemd_run};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launcher {
    /// Linux, with passwordless `sudo`: a transient unit. The console has `sudo`.
    Systemd,
    /// Linux: `bwrap`, a pid namespace of its own, no new privileges.
    Bwrap,
    /// macOS: `sandbox-exec`, no setuid program runs (no `sudo`).
    Seatbelt,
}

impl Launcher {
    /// This system's launcher with no `sudo` and nothing of the person's other processes in
    /// reach: a review's, a round's and every child's commands, and services' runs.
    pub const JAILED: Self = os::JAILED;
}

/// What a run needs, built: the program and its arguments, what it keeps until it ends (on macOS
/// the run's folder: its profile, its `TMPDIR`, its key) and the guard that watches it (macOS).
struct Built {
    program: PathBuf,
    args: Vec<String>,
    kept: os::Kept,
    guard: Option<crate::jail::guard::Guard>,
}

/// The most processes a service's run may have at once.
pub const SERVICE_TASKS: u32 = 256;

/// The only variables a job may add (`HostJob::env`): `SSH_AUTH_SOCK`, for a line Clio's ssh
/// agent serves; `CHROME_CONFIG_HOME`, the browser profile Clio gives a command while the
/// person's is walled. Never one of the launcher's own, never one that makes a shell run a file.
pub const JOB_ENV_KEYS: [&str; 2] = ["SSH_AUTH_SOCK", "CHROME_CONFIG_HOME"];

/// One command to run on the host.
#[derive(Debug, Clone)]
pub struct HostJob {
    /// Goes to `bash -lc` (a service's to `bash -c`: no login files).
    pub command: String,
    pub cwd: PathBuf,
    pub home: PathBuf,
    pub network: bool,
    /// `None`: no time limit; it runs until it ends or is stopped (`run_until`).
    pub timeout: Option<Duration>,
    /// Bytes kept per stream (the tail).
    pub max_output: usize,
    /// Clio's folders and the person's credential stores (S-75): a folder shown empty and
    /// read-only, a file or a socket as an empty one (`/dev/null` with `Bwrap`, inaccessible with
    /// `Systemd`). Absolute; one that does not exist is skipped. One inside a shown path is
    /// applied after it. Where the root is writable, each folder above a mask or a shown path
    /// stays where it is: it cannot be renamed or removed, and a rename or hard link between it
    /// and another folder fails as across file systems.
    pub masks: Vec<PathBuf>,
    /// Paths shown as they are, read-only: inside a mask, a window into it (Clio's registered
    /// skills); outside one, what a command may run but not change (Clio's programs in
    /// `~/.local/bin`). One that does not exist is skipped.
    pub shows: Vec<PathBuf>,
    /// Absolute paths that stay where they are like a mask's folders, whether they exist or not
    /// (a wall that may appear while the job runs): each one's deepest folder that exists, and
    /// every folder above it. Only where the root is writable.
    pub holds: Vec<PathBuf>,
    /// Folders that hold a walled file (S-75, S-76), each a read-only view in the jail of what
    /// it held when the job started: every entry bound back as it is (as writable as it was, a
    /// link made again), but a mask or shown path among them, made on the view's own entry, and
    /// a masked file, which is not there. Nothing can be added, renamed or removed in it, and a
    /// change of an entry made from outside (a rename onto it) does not reach the job. Only where
    /// the root is writable; one that does not exist, or is inside a mask, is skipped.
    pub views: Vec<PathBuf>,
    /// A review's command: everything read-only, a `/tmp` and `/dev` of its own, `/run` hidden,
    /// no new privileges (no `sudo`) and, with `Bwrap`, no Unix socket of its own (a seccomp
    /// filter refuses `socket(AF_UNIX, ...)`): a socket anywhere it can see cannot be connected to.
    pub read_only: bool,
    /// With `read_only`, a round's command (nobody watches it, S-71): `/run` stays visible and
    /// Unix sockets can be made, so `systemctl status` and the like read through them; the rest
    /// of `read_only` holds (read-only root, its own `/tmp`, no new privileges).
    pub sockets: bool,
    /// `bash -lc` (the person's login files, their `PATH`); `false`: `bash -c` with the system's
    /// `PATH` only, for a line that runs with a credential store open (S-75): no file an earlier
    /// command could write runs before it. A service's run never reads them.
    pub login: bool,
    /// Variables besides the launcher's own, only those of `JOB_ENV_KEYS`. Never a secret. Any
    /// other key, or a value with a new line or NUL: `Err`.
    pub env: Vec<(String, String)>,
    /// `(source, destination)`: `source` shown read-only at `destination`, after every mask and
    /// shown path (Clio's stand-in for `~/.ssh`). Absolute; skipped when either does not exist: a
    /// mount point is never created on the host. `Err` for a destination strictly inside a mask,
    /// at a mask that is not a folder, or at or above a shown or writable path: the launchers
    /// would differ there.
    pub binds: Vec<(PathBuf, PathBuf)>,
}

/// A service's run (stage 3, S-69): `job` (its command, its files' folder as `cwd`, masks, the
/// windows it may read and its time limit) with the whole machine read-only but `writable`, a
/// private `/tmp` (and `/dev/shm`) the size of its memory and a `/dev` of its own, no new
/// privileges and no network of its own: `job.network` must be false, and its only way out is a
/// proxy socket in one of `job.shows`. Limits: with `Systemd`, `CPUQuota`, `MemoryMax` (no swap)
/// and `RuntimeMaxSec`; with `Bwrap`, inside a transient user scope when one starts
/// (`with_scope`: `MemoryMax`, `MemorySwapMax=0`, `CPUQuota`, `TasksMax`, cgroup limits for the
/// whole run), else `prlimit --as`, `--cpu` and `--nproc` on each process (per process, not for
/// the whole run); `nice -n 19` when `nice`.
#[derive(Debug, Clone)]
pub struct ServiceRun {
    pub job: HostJob,
    /// Its state folder and the paths it declared: the only ones it may write. Absolute, existing.
    pub writable: Vec<PathBuf>,
    pub cpu_percent: u32,
    pub memory_mb: u64,
    /// Variables besides the launcher's own. Never a secret: they are in the arguments.
    pub env: Vec<(String, String)>,
    /// The lowest priority (`nice -n 19`): what runs with nobody waiting for it. Off for what the
    /// person waits on (an MCP server's install and its calls), which a busy machine would starve.
    pub nice: bool,
    /// Its way out when it has hosts (`clio pi-net`): the loopback port its forwarder listens on
    /// and the proxy's socket. Under bwrap the run's loopback is its own and the socket's folder
    /// is one of `job.shows`; Seatbelt opens this one port of the machine's shared loopback and
    /// that socket's folder, and nothing else of the network.
    pub egress: Option<(u16, PathBuf)>,
}

/// Starts `c` from one thread that lives as long as this process. `bwrap --die-with-parent` ties
/// a jail to the THREAD that started it, and a service outlives the call (and the thread) that
/// started it: from this thread it dies with the process alone, also when it is killed. `Err`:
/// that thread could not be made or is gone; else how the start went.
fn spawn_kept(
    c: clio_core::child::Command,
) -> std::io::Result<std::io::Result<std::process::Child>> {
    type Start = (
        clio_core::child::Command,
        std::sync::mpsc::Sender<std::io::Result<std::process::Child>>,
    );
    static KEEPER: std::sync::Mutex<Option<std::sync::mpsc::Sender<Start>>> =
        std::sync::Mutex::new(None);
    let keeper = {
        let mut k = KEEPER
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match &*k {
            Some(tx) => tx.clone(),
            None => {
                let (tx, rx) = std::sync::mpsc::channel::<Start>();
                std::thread::Builder::new()
                    .name("clio-starter".into())
                    .spawn(move || {
                        for (mut c, back) in rx {
                            let _ = back.send(c.spawn());
                        }
                    })?;
                k.insert(tx).clone()
            }
        }
    };
    let gone = || std::io::Error::other("the thread that starts services is gone");
    let (back, started) = std::sync::mpsc::channel();
    keeper.send((c, back)).map_err(|_| gone())?;
    started.recv().map_err(|_| gone())
}

fn unit_name() -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!(
        "clio-host-{}-{}-{nanos}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    )
}

impl HostJail {
    /// Services' runs (with `Bwrap`) go in a transient user scope through `systemd_run`, when one
    /// starts; `with_user_scopes` finds it in the system folders. Nothing else uses it.
    #[must_use]
    pub fn with_scope(mut self, systemd_run: Option<PathBuf>) -> Self {
        self.scope = systemd_run;
        self
    }

    /// The `systemd-run` services' runs go through, if any (`with_scope`).
    pub fn scope(&self) -> Option<&Path> {
        self.scope.as_deref()
    }

    /// `with_scope` with the system's `systemd-run`, if it is installed.
    #[must_use]
    pub fn with_user_scopes(self) -> Self {
        self.with_scope(systemd_run())
    }

    /// The program and argv that would run `job`. Public so tests (and a reviewer) can read them:
    /// what they name (on macOS the profile's file) stays on disk.
    pub fn args(&self, job: &HostJob) -> Result<(PathBuf, Vec<String>), String> {
        let b = self.prepare(job, &unit_name(), None, false)?;
        b.kept.keep();
        Ok((b.program, b.args))
    }

    /// The program and argv that would run a service's `run`; `scoped`: in a transient scope.
    pub fn service_args(
        &self,
        run: &ServiceRun,
        scoped: bool,
    ) -> Result<(PathBuf, Vec<String>), String> {
        let b = self.prepare(&run.job, &unit_name(), Some(run), scoped)?;
        b.kept.keep();
        Ok((b.program, b.args))
    }

    /// Runs the job and waits for it. `Err` means the launcher could not be built or started;
    /// a command that fails or is killed is an `Ok` with its outcome.
    pub fn run(&self, job: &HostJob) -> Result<JailOutput, String> {
        self.run_until(job, &|| false)
    }

    /// `run`, but stopped as soon as `cancel` says so (asked every 10 ms): the process group is
    /// killed and, with `Systemd`, the unit stopped. The output then says `stopped`.
    pub fn run_until(
        &self,
        job: &HostJob,
        cancel: &dyn Fn() -> bool,
    ) -> Result<JailOutput, String> {
        self.run_inner(job, cancel, None)
    }

    /// `run_until`, and every piece of output also goes to `sink` as it comes (a background
    /// job's file). No flood stop: the sink keeps its own capped record.
    pub fn run_streaming(
        &self,
        job: &HostJob,
        cancel: &dyn Fn() -> bool,
        sink: Sink,
    ) -> Result<JailOutput, String> {
        self.run_inner(job, cancel, Some(&sink))
    }

    /// Runs a service's `run` and waits for it; `input` is its standard input (the secrets it
    /// reads into its variables: never an argument, never a file). With it, whether its limits
    /// were a cgroup's (a scope started) or each process's.
    pub fn run_service(
        &self,
        run: &ServiceRun,
        input: Vec<u8>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(JailOutput, bool), String> {
        let scoped = self.scope_starts(run);
        self.run_inner_with(&run.job, cancel, None, Some(run), Some(input), scoped)
            .map(|o| (o, scoped))
    }

    /// Starts a service's `run` and does not wait for it (an MCP server, stage 4): the same jail
    /// and limits as `run_service`, its standard input, output and error piped, in a session
    /// and a process group of its own, with an empty environment. The caller writes the secrets first on its
    /// input (as `run_service` does), talks to it, and kills it (`kill_group`); `job.timeout` only
    /// sizes the per-process processor limit. With it, whether its limits were a cgroup's.
    pub fn spawn_service(&self, run: &ServiceRun) -> Result<(std::process::Child, bool), String> {
        let scoped = self.scope_starts(run);
        let Built {
            program,
            args,
            kept,
            ..
        } = self.prepare(&run.job, &unit_name(), Some(run), scoped)?;
        // It outlives this call: what it needs stays on disk.
        kept.keep();
        let mut c = clio_core::child::command(&program);
        // From a folder every jail may read (as `run_command`): `sh` asks where it is before it
        // goes to its own, and Clio's folder may be walled.
        c.args(args)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        spawn_kept(c)
            .map_err(|e| format!("Clio's thread that starts services failed: {e}"))?
            .map(|c| (c, scoped))
            .map_err(|e| format!("could not start {}: {e}", program.display()))
    }

    fn run_inner(
        &self,
        job: &HostJob,
        cancel: &dyn Fn() -> bool,
        sink: Option<&Sink>,
    ) -> Result<JailOutput, String> {
        self.run_inner_with(job, cancel, sink, None, None, false)
    }

    fn run_inner_with(
        &self,
        job: &HostJob,
        cancel: &dyn Fn() -> bool,
        sink: Option<&Sink>,
        svc: Option<&ServiceRun>,
        input: Option<Vec<u8>>,
        scoped: bool,
    ) -> Result<JailOutput, String> {
        // Set before the jail is built, from here, outside it: what its command does cannot
        // reach it. A read-only job's shown files are read-only anyway; a service hides folders.
        // A walled file in a view does not change under the job, and nothing made in a view
        // later is there: only walls outside the views are watched (a file a link leads to
        // outside the home, a socket in a folder every user shares, there or not yet). A
        // read-only job has no views: all its walls are watched.
        let views: Vec<PathBuf> = job
            .views
            .iter()
            .filter_map(|v| v.canonicalize().ok())
            .collect();
        let outside = |list: &[PathBuf]| -> Vec<PathBuf> {
            list.iter()
                .filter(|p| {
                    let c = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
                    !c.parent()
                        .and_then(|d| d.canonicalize().ok())
                        .is_some_and(|d| views.contains(&d))
                })
                .cloned()
                .collect()
        };
        let watch = match svc {
            Some(_) => None,
            None if job.read_only => Watch::new(&job.masks)?,
            None => Watch::new(&outside(&[&job.masks[..], &job.shows[..]].concat()))?,
        };
        let cancel = || watch.as_ref().is_some_and(Watch::fired) || cancel();
        let unit = unit_name();
        let Built {
            program,
            mut args,
            kept,
            guard,
        } = self.prepare(job, &unit, svc, scoped)?;
        // Kept open until it has started.
        let (_filter, stop) = self.pre_run(job, &unit, &mut args)?;
        let mut o = run_command(
            &program,
            &args,
            job.timeout,
            job.max_output,
            self.kill.as_deref(),
            (!stop.is_empty()).then_some(&stop[..]),
            &cancel,
            sink,
            input,
            guard.as_ref(),
        )?;
        o.wall_changed = watch.as_ref().is_some_and(|w| w.fired.get());
        // Part of it outlived every kill: its key stays for the next `clio` to sweep it.
        if o.over_limit == Some(crate::jail::LEFT_RUNNING) {
            kept.keep();
        }
        Ok(o)
    }

    /// Proves, in a fresh folder of its own inside `parent` (removed after), that a masked folder
    /// is empty and read-only, that a masked file (a credential store, S-75) reads empty, by its
    /// path and through a link the command makes, also inside a shown folder, that a shown folder
    /// (another agent's home, S-76) is read-only, that a folder holding a mask stays where it is,
    /// that the network is cut unless asked for, and (with `Systemd`) that `sudo` works. An error
    /// means no `exec`.
    pub fn self_test(&self, parent: &Path) -> Result<(), String> {
        let dir = crate::jail::ScratchDir::new_in(parent, "host-selftest")?;
        let scratch = dir.path();
        let mask = scratch.join("clio-mask");
        let shown = scratch.join("clio-home");
        let held = scratch.join("clio-held/mask");
        // Private like everything under Clio's data, whatever the umask (S-23); each one new.
        for d in [&mask, &shown, &scratch.join("clio-held"), &held] {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(d)
                .map_err(|e| format!("{}: {e}", d.display()))?;
        }
        let (store, cred) = (scratch.join("clio-store"), shown.join("clio-cred"));
        for f in [mask.join("decoy"), store.clone(), cred.clone()] {
            crate::jail::write_new(&f, b"decoy").map_err(|e| format!("decoy: {e}"))?;
        }
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("listen: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("listen: {e}"))?
            .port();
        let sudo = if self.launcher() == Launcher::Systemd {
            "sudo -n true || exit 13; "
        } else {
            ""
        };
        let command = format!(
            "test -e clio-mask/decoy && exit 10; touch clio-mask/new 2>/dev/null && exit 11; \
             grep -qs decoy clio-store && exit 12; ln -sfn \"$PWD/clio-store\" clio-link; \
             grep -qs decoy clio-link && exit 12; grep -qs decoy clio-home/clio-cred && exit 12; \
             touch clio-home/new 2>/dev/null && exit 14; \
             mv clio-held clio-moved 2>/dev/null && exit 15; {sudo}\
             (echo > /dev/tcp/127.0.0.1/{port}) 2>/dev/null && exit 20; exit 21"
        );
        for network in [false, true] {
            let out = self.run(&HostJob {
                command: command.clone(),
                cwd: scratch.to_path_buf(),
                home: scratch.to_path_buf(),
                network,
                timeout: Some(Duration::from_secs(20)),
                max_output: 4096,
                masks: vec![mask.clone(), store.clone(), cred.clone(), held.clone()],
                shows: vec![shown.clone()],
                read_only: false,
                sockets: false,
                login: true,
                env: vec![],
                binds: vec![],
                holds: vec![],
                views: vec![],
            })?;
            let why = match (out.exit_code, network) {
                (Some(21), false) | (Some(20), true) => continue,
                (Some(10), _) => "a masked folder is visible",
                (Some(11), _) => "a masked folder is writable",
                (Some(12), _) => "a masked file is readable",
                (Some(14), _) => "a shown folder is writable",
                (Some(15), _) => "a folder that holds a mask can be moved",
                (Some(13), _) => "sudo does not work inside",
                (Some(20), false) => "the network is not cut",
                (Some(21), true) => "the network is not reachable when asked for",
                _ => "the launcher did not run the probe",
            };
            let detail = out.stderr.lines().next().unwrap_or("").trim().to_owned();
            return Err(format!("host launcher self test: {why} ({detail})"));
        }
        Ok(())
    }
}
