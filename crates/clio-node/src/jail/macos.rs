//! macOS: the jail is Seatbelt (`sandbox-exec -p <profile>`), with `ulimit` for the limits it
//! cuts and a guard from outside for memory, processes and the death with `clio` (`guard.rs`).
//! What it does not give, against Linux: no size limit on the private `TMPDIR`, and the working
//! folder is seen at its real path (there is no `/work`).

use std::ffi::CStr;
use std::path::{Path, PathBuf};

use super::guard::{Guard, own_processes, ulimits};
use super::{Job, Limits, ScratchDir, find_in_trusted};
use crate::seatbelt::Profile;

/// Where Clio takes the programs it relies on: the system's own folders (sealed by SIP), never
/// `/usr/local` or `/opt`, which Homebrew and other installers write without root.
pub(super) const TRUSTED_DIRS: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
const ENV: &str = "/usr/bin/env";

#[derive(Debug, Clone)]
pub(super) struct Launcher {
    /// The developer dir (`xcode-select -p`): git, python3 and the rest without the `/usr/bin`
    /// trampolines, which do not start in a jail.
    developer: PathBuf,
    /// The interpreter itself, inside `Python3.framework`. The developer dir's `python3` starts it
    /// with `posix_spawn`, which the jail denies (`Profile::sealed_group`).
    python: PathBuf,
}

/// A run's own folder: its `HOME` and its `TMPDIR`, and the jail's key (`guard::Key`): a
/// canary the run may read and its sibling it may not, both out of its reach. Removed with it.
pub(super) struct RunDir {
    dir: ScratchDir,
    home: PathBuf,
    tmp: PathBuf,
    canary: PathBuf,
    sibling: PathBuf,
    /// First in the run's `PATH`: `python3` and `python`, the interpreter itself.
    bin: PathBuf,
}

impl RunDir {
    /// Left on disk, the key with it.
    pub(super) fn keep(self) {
        self.dir.keep();
    }
}

impl Launcher {
    /// Finds Seatbelt and the developer tools. This does NOT prove a jail starts here (inside
    /// another sandbox it cannot): `Jail::probe` does.
    pub(super) fn detect() -> Result<Self, String> {
        for p in [SANDBOX_EXEC, ENV, "/bin/sh", "/bin/ps", "/bin/kill"] {
            if !Path::new(p).is_file() {
                return Err(format!("{p} is missing: the jail needs it"));
            }
        }
        let select = find_in_trusted("xcode-select").ok_or("xcode-select is missing")?;
        let out = clio_core::child::command(&select)
            .arg("-p")
            .env_clear()
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .map_err(|e| format!("xcode-select: {e}"))?;
        let developer = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        if !out.status.success() || !developer.join("usr/bin/python3").is_file() {
            return Err(
                "Apple's command line tools are not installed (they bring python3 and git): \
                 run xcode-select --install"
                    .into(),
            );
        }
        let python = interpreter(&developer).ok_or(
            "the command line tools' Python3.framework is missing: run xcode-select --install",
        )?;
        Ok(Self { developer, python })
    }

    pub(super) fn program(&self) -> &Path {
        Path::new(ENV)
    }

    /// `Seatbelt (sandbox-exec), macOS 15.5`: the version says which Seatbelt it is.
    pub(super) fn describe(&self) -> String {
        let version = clio_core::child::command("/usr/bin/sw_vers")
            .arg("-productVersion")
            .env_clear()
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|v| !v.is_empty());
        match version {
            Some(v) => format!("Seatbelt (sandbox-exec), macOS {v}"),
            None => "Seatbelt (sandbox-exec)".into(),
        }
    }

    /// The real, canonical path: Seatbelt shows no folder at another path.
    pub(super) fn work_inside(&self, work: &Path) -> PathBuf {
        std::fs::canonicalize(work).unwrap_or_else(|_| work.to_path_buf())
    }

    pub(super) fn run_dir(&self) -> Result<RunDir, String> {
        let dir = ScratchDir::new("jail")?;
        let at = |n| dir.path().join(n);
        let (home, tmp, canary, sibling) = (at("home"), at("tmp"), at("canary"), at("sibling"));
        let bin = at("bin");
        for d in [&home, &tmp, &bin] {
            std::fs::create_dir(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        for name in ["python3", "python"] {
            std::os::unix::fs::symlink(&self.python, bin.join(name))
                .map_err(|e| format!("{}: {e}", bin.display()))?;
        }
        // A missing file reads as denied to every process: both must exist.
        for f in [&canary, &sibling] {
            std::fs::write(f, "").map_err(|e| format!("{}: {e}", f.display()))?;
        }
        Ok(RunDir {
            dir,
            home,
            tmp,
            canary,
            sibling,
            bin,
        })
    }

    pub(super) fn guard(&self, lim: &Limits, run: &RunDir) -> Result<Option<Guard>, String> {
        Guard::with_key(lim, &run.canary, &run.sibling).map(Some)
    }

    /// `env -i <fixed variables> sandbox-exec -f <profile> sh <ulimit…> <argv>` for `job`, its
    /// profile written in `run`.
    pub(super) fn args(
        &self,
        job: &Job,
        lim: &Limits,
        run: &RunDir,
    ) -> Result<Vec<String>, String> {
        let work = job
            .work
            .canonicalize()
            .map_err(|e| format!("working folder {}: {e}", job.work.display()))?;
        if !work.is_dir() {
            return Err(format!("{} is not a folder", work.display()));
        }
        // The key must stay out of the run's reach.
        let dir = run.dir.path().canonicalize().map_err(|e| e.to_string())?;
        if dir.starts_with(&work) || work.starts_with(&dir) {
            return Err(format!(
                "{} cannot be the working folder: it holds the jail's own folder",
                work.display()
            ));
        }
        let mut p = Profile::base();
        p.sealed_group().read(&self.developer)?;
        if job.work_read_only {
            p.read(&work)?;
        } else {
            p.read_write(&work)?;
        }
        for rel in &job.read_only {
            let host = work.join(rel);
            if host.exists() && !rel.contains("..") {
                p.read_only(&host)?;
            }
        }
        for (host, inside) in &job.mounts {
            if host.canonicalize().ok().as_ref() != Some(inside) {
                return Err(format!(
                    "{} cannot be shown at {} here: Seatbelt shows a folder only where it is",
                    host.display(),
                    inside.display()
                ));
            }
            p.read(host)?;
        }
        p.read_write(&run.home)?
            .read_write(&run.tmp)?
            .read(&run.canary)?
            .read(&run.bin)?;

        let mut a = vec!["-i".to_owned()];
        let dev_bin = self.developer.join("usr/bin");
        let fixed = [
            (
                "PATH",
                format!("{}:{}:/usr/bin:/bin", run.bin.display(), dev_bin.display()),
            ),
            ("HOME", run.home.to_string_lossy().into_owned()),
            ("LANG", "C.UTF-8".into()),
            ("TMPDIR", run.tmp.to_string_lossy().into_owned()),
        ];
        for (k, v) in fixed
            .iter()
            .map(|(k, v)| (*k, v.as_str()))
            .chain(job.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        {
            if k.is_empty() || k.contains('=') {
                return Err(format!("{k:?} is not a variable's name"));
            }
            a.push(format!("{k}={v}"));
        }
        // In a file of the run's own (0600): any user of the machine reads a process's arguments.
        let profile = run.dir.path().join("profile.sb");
        crate::jail::write_new(&profile, p.text().as_bytes())
            .map_err(|e| format!("{}: {e}", profile.display()))?;
        a.extend([
            SANDBOX_EXEC.into(),
            "-f".into(),
            profile.to_string_lossy().into_owned(),
        ]);
        let mut argv = job.argv.clone();
        // `/usr/bin/python3` and the like are trampolines into the developer dir that do not
        // start in a jail; the developer dir's own program is the same tool.
        // Python's is itself a launcher (`posix_spawn`): the interpreter runs instead.
        if let Some(name) = argv
            .first()
            .and_then(|a| a.strip_prefix("/usr/bin/"))
            .filter(|n| !n.contains('/'))
            && dev_bin.join(name).is_file()
        {
            argv[0] = if name == "python3" {
                self.python.to_string_lossy().into_owned()
            } else {
                dev_bin.join(name).to_string_lossy().into_owned()
            };
        }
        // The user's processes now, the run's own, and a margin for what starts meanwhile.
        // Below this `clio`'s own limit, with room left for it: a jail that fills the user's
        // count must not leave `clio` unable to start `ps` for its guard.
        let own = own_processes()?;
        let room = max_user_processes().saturating_sub(64);
        if room <= own + 16 {
            return Err(format!(
                "this user runs {own} processes, too near the system's limit to start a jail"
            ));
        }
        let user_procs = (own + lim.procs + 64).min(room);
        a.extend(ulimits(lim, user_procs, &work, &argv));
        Ok(a)
    }
}

/// The interpreter inside the developer dir's `Python3.framework` (its current version).
fn interpreter(developer: &Path) -> Option<PathBuf> {
    let versions = developer.join("Library/Frameworks/Python3.framework/Versions");
    let app = |v: &Path| v.join("Resources/Python.app/Contents/MacOS/Python");
    let current = app(&versions.join("Current"));
    if current.is_file() {
        return current.canonicalize().ok();
    }
    let mut found: Vec<PathBuf> = std::fs::read_dir(&versions)
        .ok()?
        .flatten()
        .map(|e| app(&e.path()))
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found.pop()
}

/// Process `pid` is in the jail whose key is `canary` and `sibling`. Two-sided: a process of any
/// other sandbox, or of none, is denied the canary or allowed the sibling.
pub(super) fn in_jail(pid: u32, canary: &CStr, sibling: &CStr) -> bool {
    use clio_seatbelt_check::{read_denied, sandboxed};
    sandboxed(pid) == Some(true)
        && read_denied(pid, canary) == Some(false)
        && read_denied(pid, sibling) == Some(true)
}

/// What process `pid` is charged with in memory, swap included.
/// Every process now, straight from the system (`ps` is too slow to catch a process that keeps
/// starting another and dying).
pub(super) fn all_pids() -> Option<Vec<u32>> {
    clio_seatbelt_check::all_pids()
}

pub(super) fn footprint(pid: u32) -> Option<u64> {
    clio_seatbelt_check::footprint(pid)
}

/// Seatbelt shows a folder only where it is.
pub(super) fn shown_at(host: &Path, _fixed: &str) -> Result<PathBuf, String> {
    host.canonicalize()
        .map_err(|e| format!("{}: {e}", host.display()))
}

/// Called by the `clio` binary first thing. A jail's processes can leave its group, so a watcher
/// runs this binary again (`CLIO_JAIL_SWEEP=1 clio <canary> <sibling>`) to kill them by their
/// jail when its `clio` is gone: that run ends here, with its exit code. Otherwise it tells the
/// jail how, sweeps what a `clio` that died left running (`marks`: a folder no jail writes), and
/// returns `None`.
pub fn at_start(marks: Option<PathBuf>) -> Option<i32> {
    if std::env::var_os("CLIO_JAIL_SWEEP").is_some() {
        let a: Vec<PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
        return Some(match &a[..] {
            [c, s] => i32::from(super::guard::sweep_jail(c, s).is_err()),
            _ => 2,
        });
    }
    let exe = std::env::current_exe().ok()?;
    super::guard::set_home(
        vec![
            "/usr/bin/env".into(),
            "CLIO_JAIL_SWEEP=1".into(),
            exe.to_string_lossy().into_owned(),
        ],
        marks,
    );
    None
}

/// Why the probe failed, in words.
pub(super) fn probe_failed(why: &str) -> String {
    if why.contains("Operation not permitted") {
        return format!(
            "the jail cannot start here: Clio itself runs inside a sandbox, and one cannot be \
             put inside another ({why})"
        );
    }
    format!("the jail cannot start here ({why})")
}

/// This process's limit on the user's processes (its soft one, which is what stops its own
/// forks).
fn max_user_processes() -> u64 {
    rustix::process::getrlimit(rustix::process::Resource::Nproc)
        .current
        .unwrap_or(u64::MAX)
}
