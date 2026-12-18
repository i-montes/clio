//! macOS: one launcher, `Seatbelt`. A job runs under `sandbox-exec` with a profile written for
//! it (`seatbelt::Profile`): the machine's programs and the person's home readable, the home and
//! the working folder writable, Clio's folders and the credential stores walled, a `TMPDIR` of its
//! own, the network only when asked. No setuid program runs inside (no `sudo`). With no pid
//! namespace, a guard (`jail::guard`) kills what it started when it ends, and when Clio dies.

use std::path::{Path, PathBuf};

use super::{HostJob, JOB_ENV_KEYS, Launcher, SERVICE_TASKS, ServiceRun};
use crate::jail::guard::Guard;
use crate::jail::{Limits, ScratchDir, find_in_trusted};
use crate::seatbelt::Profile;

pub(super) const JAILED: Launcher = Launcher::Seatbelt;

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
const ENV: &str = "/usr/bin/env";
const BASH: &str = "/bin/bash";
/// The system's own `PATH` (`/etc/paths`); a login shell builds the person's from it.
const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
/// Readable besides the system: the programs installed for the whole machine.
const READABLE: [&str; 2] = ["/Applications", "/Library"];
/// Written, as everything this user may write under bwrap's `--bind / /` (the kernel's permissions
/// still hold): the homes, the disks, Homebrew's folders. Read-only for a review or a round.
const WRITABLE: [&str; 4] = ["/Users", "/Volumes", "/opt", "/usr/local"];

#[derive(Debug, Clone)]
pub(super) enum Tools {
    Seatbelt {
        /// Apple's command line tools (`xcode-select -p`), when installed: readable, and named in
        /// `DEVELOPER_DIR` so `/usr/bin/git` and the like find them without `xcrun`'s cache.
        developer: Option<PathBuf>,
    },
}

#[derive(Debug, Clone)]
pub struct HostJail {
    pub(super) tools: Tools,
    pub(super) kill: Option<PathBuf>,
    pub(super) scope: Option<PathBuf>,
    user: String,
}

/// A run's own folder, removed when it ends: its profile, its `TMPDIR` and its key.
pub(super) struct Kept(ScratchDir);

impl Kept {
    /// Left on disk: its key finds what outlived the run.
    pub(super) fn keep(self) {
        self.0.keep();
    }
}

/// A job's walled paths, watched from outside its jail while it runs (S-75, S-76). Seatbelt's
/// rules follow the path, not the file: a file replaced under a walled name is still walled. What
/// would slip out is what a rule no longer names: a walled folder moved away by another program
/// (its contents then sit at a path no rule covers) or a link on the way retargeted. So each path,
/// folder or file, there or not yet, is checked for what it is and where it leads; when any of
/// that changes, the job is stopped.
pub(super) struct Watch {
    paths: Vec<(PathBuf, Seen)>,
    /// When the paths were last looked at: every `EVERY`, not on each call.
    looked: std::cell::Cell<std::time::Instant>,
    pub(super) fired: std::cell::Cell<bool>,
}

/// How often the paths are looked at.
const EVERY: std::time::Duration = std::time::Duration::from_millis(20);

/// What is at a path: the entry itself (a link is not followed), and where it really leads.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    entry: Option<(u64, u64)>,
    leads: Option<(PathBuf, u64, u64)>,
}

fn seen(p: &Path) -> Seen {
    use std::os::unix::fs::MetadataExt;
    Seen {
        entry: p.symlink_metadata().ok().map(|m| (m.dev(), m.ino())),
        leads: p
            .canonicalize()
            .ok()
            .and_then(|c| c.metadata().ok().map(|m| (c, m.dev(), m.ino()))),
    }
}

impl Watch {
    /// A watch on each of `paths`. `None`: nothing to watch. Polling, not kqueue: a few `stat`s
    /// every 20 ms, with nothing `unsafe` and no dependency.
    pub(super) fn new(paths: &[PathBuf]) -> Result<Option<Self>, String> {
        if paths.is_empty() {
            return Ok(None);
        }
        Ok(Some(Self {
            paths: paths.iter().map(|p| (p.clone(), seen(p))).collect(),
            looked: std::cell::Cell::new(std::time::Instant::now()),
            fired: std::cell::Cell::new(false),
        }))
    }

    /// Whether a walled path changed under its name: once true, always.
    pub(super) fn fired(&self) -> bool {
        if !self.fired.get() && self.looked.get().elapsed() >= EVERY {
            self.looked.set(std::time::Instant::now());
            self.fired.set(self.changed());
        }
        self.fired.get()
    }

    fn changed(&self) -> bool {
        self.paths.iter().any(|(p, was)| seen(p) != *was)
    }
}

/// Nothing is left behind here: no launcher ever ran.
pub fn stop_started_by(_pid: u32) {}

/// Nothing is left behind here: no launcher ever ran.
pub fn clean_up_leftovers() {}

// shortcut: no scope for services' runs on macOS; fase 0, tarea 6 gives it a neutral name.
pub fn systemd_run() -> Option<PathBuf> {
    None
}

impl HostJail {
    pub fn detect() -> Result<Self, String> {
        Self::with(Launcher::Seatbelt)
    }

    /// `Seatbelt`, if its programs are there and Clio is not inside a sandbox already (one cannot
    /// be put inside another).
    pub fn with(launcher: Launcher) -> Result<Self, String> {
        if launcher != Launcher::Seatbelt {
            return Err(format!("the {launcher:?} launcher is Linux's: not here"));
        }
        for p in [SANDBOX_EXEC, ENV, BASH, "/bin/sh"] {
            if !Path::new(p).is_file() {
                return Err(format!("{p} is missing: the console needs it"));
            }
        }
        if clio_seatbelt_check::sandboxed(std::process::id()) == Some(true) {
            return Err(
                "Clio itself runs inside a sandbox, and one cannot be put inside another".into(),
            );
        }
        let developer = find_in_trusted("xcode-select").and_then(|s| {
            let out = clio_core::child::command(&s)
                .arg("-p")
                .env_clear()
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
                .ok()?;
            let d = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            (out.status.success() && d.is_absolute() && d.is_dir()).then_some(d)
        });
        let uid = clio_core::sys::uid();
        let user = clio_core::sys::user_name().ok_or_else(|| format!("uid {uid} has no name"))?;
        Ok(Self {
            tools: Tools::Seatbelt { developer },
            kill: find_in_trusted("kill"),
            scope: None,
            user,
        })
    }

    pub(super) fn scope_starts(&self, _run: &ServiceRun) -> bool {
        false
    }

    pub fn launcher(&self) -> Launcher {
        Launcher::Seatbelt
    }

    /// Nothing to start beside it, and no unit to stop.
    pub(super) fn pre_run(
        &self,
        _job: &HostJob,
        _unit: &str,
        _args: &mut Vec<String>,
    ) -> Result<(Option<std::fs::File>, Vec<String>), String> {
        Ok((None, vec![]))
    }

    pub(super) fn prepare(
        &self,
        job: &HostJob,
        _unit: &str,
        svc: Option<&ServiceRun>,
        _scoped: bool,
    ) -> Result<super::Built, String> {
        let Tools::Seatbelt { developer } = &self.tools;
        // A service's run (and an MCP server's): the system read-only, writable only its own
        // paths, no network, a time limit; memory and processes by the guard, CPU time by
        // `ulimit -t` (its share of the time limit), `nice` when it waits for nobody.
        if let Some(s) = svc {
            if job.network || job.timeout.is_none() || job.read_only {
                return Err("a service runs with no network of its own and a time limit".into());
            }
            if s.cpu_percent == 0 || s.memory_mb == 0 {
                return Err("a service needs a processor and a memory limit".into());
            }
        }
        let read_only = job.read_only || svc.is_some();
        // Each writable path must exist and be named as it is (no link in it).
        let mut writable = Vec::new();
        for w in svc.map_or(&[][..], |s| &s.writable[..]) {
            let c = w
                .canonicalize()
                .map_err(|e| format!("writable path {}: {e}", w.display()))?;
            if c != system_named(w) {
                return Err(format!(
                    "writable path {} is not absolute or goes through a link",
                    w.display()
                ));
            }
            writable.push(c);
        }
        // A path shown at another is a mount: Seatbelt has none (the design, C).
        if !job.binds.is_empty() {
            return Err("on macOS a path cannot be shown at another (binds)".into());
        }
        let cwd = job
            .cwd
            .canonicalize()
            .map_err(|e| format!("working folder {}: {e}", job.cwd.display()))?;
        if !cwd.is_dir() {
            return Err(format!("{} is not a folder", cwd.display()));
        }
        let home = job
            .home
            .canonicalize()
            .map_err(|e| format!("home {}: {e}", job.home.display()))?;
        // Canonical only to tell a window from a read-only path: the walls get each path as
        // given, so a link on the way stays in place and one not there yet is not made.
        let masks = job
            .masks
            .iter()
            .map(|m| crate::seatbelt::canonical(m))
            .collect::<Result<Vec<_>, _>>()?;

        let run = ScratchDir::new("host")?;
        let at = |n: &str| run.path().join(n);
        let (tmp, canary, sibling, file) =
            (at("tmp"), at("canary"), at("sibling"), at("profile.sb"));
        std::fs::create_dir(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        // `/tmp` is every program's: a job sent there works in its own instead.
        let cwd = if cwd == Path::new("/private/tmp") {
            tmp.canonicalize()
                .map_err(|e| format!("{}: {e}", tmp.display()))?
        } else {
            cwd
        };
        // A missing file reads as denied to every process: both must exist.
        for f in [&canary, &sibling] {
            std::fs::write(f, "").map_err(|e| format!("{}: {e}", f.display()))?;
        }

        let mut p = Profile::base();
        p.no_new_session();
        // The network first: a `deny` or a wall after it closes the unix sockets under it.
        if job.network {
            p.network();
        }
        if job.read_only && job.sockets {
            p.unix_sockets();
        }
        // A review's command: Seatbelt cannot refuse making a unix socket (bwrap's seccomp filter
        // does), but the base refuses binding or connecting one, which is what that filter is for.
        // The folders every user's programs share (other programs' sockets, `tmux`'s and
        // `screen`'s among them) are closed: what is allowed later inside them opens.
        p.deny(Path::new("/private/tmp"))?
            .deny(Path::new("/private/var/folders"))?;
        for r in READABLE.iter().map(Path::new).filter(|r| r.exists()) {
            p.read(r)?;
        }
        for w in WRITABLE.iter().map(Path::new).filter(|w| w.exists()) {
            if read_only {
                p.read(w)?;
            } else {
                p.read_write(w)?;
            }
        }
        if let Some(d) = developer {
            p.read(d)?;
        }
        p.fixed(
            "(allow file-read* file-write-data file-ioctl (subpath \"/dev/fd\"))\n\
             (allow mach-lookup (global-name \"com.apple.system.opendirectoryd.membership\"))",
        );
        if read_only {
            p.read(&home)?.read(&cwd)?;
        } else {
            // Its sockets too, as under bwrap (a wall closes those under it again): the shared
            // `deny`s above closed them where the home or the folder sit inside one.
            p.read_write(&home)?
                .read_write(&cwd)?
                .sockets_in(&home)?
                .sockets_in(&cwd)?;
        }
        // The run's own: open even where a mask covers the temporary folder. A service's writable
        // paths too, inside a mask or not (a state folder sits under Clio's data).
        p.own(&tmp)?.sockets_in(&tmp)?.read(&canary)?;
        for w in &writable {
            p.own(w)?;
        }
        for m in &job.masks {
            p.wall(m)?;
        }
        for s in job.shows.iter().filter(|s| s.exists()) {
            if masks
                .iter()
                .any(|m| crate::seatbelt::canonical(s).is_ok_and(|c| c.starts_with(m)))
            {
                p.read(s)?;
            } else {
                p.read_only(s)?;
            }
        }
        // A service with hosts: the loopback is the machine's, so only its forwarder's port, and
        // the proxy's socket (after the walls and the shared `deny`s, which close it).
        if let Some((port, socket)) = svc.and_then(|s| s.egress.as_ref()) {
            p.loopback_port(*port);
            if let Some(dir) = socket.parent() {
                p.sockets_in(dir)?;
            }
        }
        // Where the home is writable, each path to hold stays where it is, there or not yet: its
        // deepest folder that exists, and the folders above it. A view (a folder holding a walled
        // file) needs nothing more: Seatbelt's walls follow the path, so a file replaced under a
        // walled name is walled still.
        if !read_only {
            for h in &job.holds {
                if let Some(d) = h
                    .ancestors()
                    .find_map(|a| a.canonicalize().ok().filter(|c| c.is_dir()))
                {
                    p.hold(&d)?;
                }
            }
        }
        // In a file only this user reads: any user of the machine reads a process's arguments.
        crate::jail::write_new(&file, p.text().as_bytes())
            .map_err(|e| format!("{}: {e}", file.display()))?;

        let lossy = |p: &Path| p.to_string_lossy().into_owned();
        let mut env: Vec<(String, String)> = vec![
            ("HOME".into(), lossy(&job.home)),
            ("USER".into(), self.user.clone()),
            ("LOGNAME".into(), self.user.clone()),
            ("LANG".into(), "C.UTF-8".into()),
            ("PATH".into(), PATH.into()),
            ("TMPDIR".into(), lossy(&tmp)),
        ];
        if let Some(d) = developer {
            env.push(("DEVELOPER_DIR".into(), lossy(d)));
        }
        env.extend(svc.iter().flat_map(|s| s.env.iter().cloned()));
        for (k, v) in &job.env {
            if !JOB_ENV_KEYS.contains(&k.as_str()) {
                return Err(format!("variable {k:?} is not one a job may set"));
            }
            if v.contains(['\n', '\0']) {
                return Err(format!("variable {k:?} has a new line or NUL in its value"));
            }
            env.push((k.clone(), v.clone()));
        }
        // A service's CPU time: its share of its time limit, per process (as `prlimit --cpu`).
        let cpu = svc.map_or(String::new(), |s| {
            let secs = job.timeout.map_or(0, |t| t.as_secs());
            let cpu = (secs * u64::from(s.cpu_percent)).div_ceil(100).max(1);
            format!(" && ulimit -t {cpu}")
        });
        let mut args = vec!["-i".to_owned()];
        args.extend(env.into_iter().map(|(k, v)| format!("{k}={v}")));
        args.extend([
            SANDBOX_EXEC.into(),
            "-f".into(),
            lossy(&file),
            "/bin/sh".into(),
            "-c".into(),
            format!("cd -- \"$1\" && shift{cpu} && exec \"$@\""),
            "sh".into(),
            lossy(&cwd),
        ]);
        if svc.is_some_and(|s| s.nice) {
            args.extend(["/usr/bin/nice".into(), "-n".into(), "19".into()]);
        }
        args.extend([
            BASH.into(),
            if job.login && svc.is_none() {
                "-lc"
            } else {
                "-c"
            }
            .into(),
            job.command.clone(),
        ]);
        // A command has no limits of memory or processes: the guard only watches it die whole.
        // A service's are its own, for the whole run.
        let limits = match svc {
            Some(s) => Limits {
                mem_bytes: s.memory_mb.saturating_mul(1024 * 1024),
                procs: u64::from(SERVICE_TASKS),
                ..Limits::default()
            },
            None => Limits {
                mem_bytes: u64::MAX,
                procs: u64::MAX,
                ..Limits::default()
            },
        };
        let guard = Guard::with_key(&limits, &canary, &sibling)?;
        Ok(super::Built {
            program: PathBuf::from(ENV),
            args,
            kept: Kept(run),
            guard: Some(guard),
        })
    }
}

/// `path` with macOS's own links at the root resolved (`/var`, `/tmp` and `/etc` are in
/// `/private`): the system's, not one a program could have put on the way.
fn system_named(path: &Path) -> PathBuf {
    for root in ["/var", "/tmp", "/etc"] {
        if let Ok(rest) = path.strip_prefix(root) {
            return Path::new("/private")
                .join(root.trim_start_matches('/'))
                .join(rest);
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    // S-75, S-76: a walled path that changes under its name (made where it was missing, replaced,
    // removed, renamed away, a walled folder moved, a link on the way retargeted) fires the watch;
    // work beside it in the same folder, and a file written in place, do not.
    #[test]
    fn a_walled_path_changing_under_its_name_fires_the_watch_and_work_beside_it_does_not() {
        use std::fs;
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("home");
        fs::create_dir(&d).unwrap();
        let (cred, show, store, dir) = (
            d.join("cred"),
            d.join("conf"),
            d.join("store"),
            d.join("ssh"),
        );
        let (real, other, link) = (t.path().join("real"), t.path().join("other"), d.join("gh"));
        let reset = || {
            for f in [&cred, &show] {
                fs::write(f, "x").unwrap();
            }
            let _ = fs::remove_file(&store);
            let _ = fs::create_dir(&dir);
            for r in [&real, &other] {
                let _ = fs::create_dir(r);
            }
            let _ = fs::remove_file(&link);
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let w = super::Watch::new(&[
                cred.clone(),
                show.clone(),
                store.clone(),
                dir.clone(),
                link.clone(),
            ]);
            w.unwrap().unwrap()
        };
        let look = |w: &super::Watch| {
            std::thread::sleep(super::EVERY);
            w.fired()
        };
        let w = reset();
        fs::write(d.join("other.tmp"), "y").unwrap();
        fs::rename(d.join("other.tmp"), d.join("other")).unwrap();
        fs::write(d.join("conf.lock"), "y").unwrap();
        fs::remove_file(d.join("other")).unwrap();
        fs::write(dir.join("inside"), "y").unwrap();
        fs::write(&cred, "written in place").unwrap();
        assert!(!look(&w), "work beside the walls fired the watch");
        type Change<'a> = Box<dyn Fn() + 'a>;
        let changes: [(&str, Change); 8] = [
            (
                "a missing one made",
                Box::new(|| fs::write(&store, "new").unwrap()),
            ),
            (
                "replaced",
                Box::new(|| fs::rename(d.join("conf.lock"), &show).unwrap()),
            ),
            ("removed", Box::new(|| fs::remove_file(&cred).unwrap())),
            (
                "renamed away",
                Box::new(|| fs::rename(&show, d.join("old")).unwrap()),
            ),
            (
                "a walled folder moved",
                Box::new(|| fs::rename(&dir, d.join("ssh-old")).unwrap()),
            ),
            (
                "a link retargeted",
                Box::new(|| {
                    fs::remove_file(&link).unwrap();
                    std::os::unix::fs::symlink(&other, &link).unwrap();
                }),
            ),
            (
                "the folder a link leads to moved",
                Box::new(|| {
                    fs::rename(&real, t.path().join("real2")).unwrap();
                    fs::create_dir(&real).unwrap();
                }),
            ),
            (
                "its folder moved",
                Box::new(|| fs::rename(&d, t.path().join("h2")).unwrap()),
            ),
        ];
        for (what, change) in changes {
            if !d.exists() {
                fs::rename(t.path().join("h2"), &d).unwrap();
            }
            let _ = fs::remove_dir_all(d.join("ssh-old"));
            let _ = fs::remove_dir_all(t.path().join("real2"));
            fs::write(d.join("conf.lock"), "y").unwrap();
            let w = reset();
            assert!(!look(&w), "{what}: fired before");
            change();
            assert!(look(&w) && w.fired(), "{what}: did not fire");
        }
        assert!(super::Watch::new(&[]).unwrap().is_none());
    }
}
