//! Linux: two launchers. `Systemd` runs the command in a transient unit through
//! `sudo -n systemd-run`, where `sudo` works; `Bwrap` binds `/` onto itself, where `sudo` does not
//! (`bwrap` sets `no_new_privs`). A review's command under `Bwrap` also gets a seccomp filter that
//! refuses Unix sockets; the walled files are watched with inotify.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use super::{HostJob, JOB_ENV_KEYS, Launcher, SERVICE_TASKS, ServiceRun};
use crate::jail::find_in_trusted;
use crate::jail::linux::bwrap_version;

/// systemd's own default for services; without it `bash` falls back to a `PATH` ending in `.`.
const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

pub(super) const JAILED: Launcher = Launcher::Bwrap;

/// Nothing of a run's stays on disk here: `bwrap` and systemd make what it needs.
pub(super) struct Kept;

impl Kept {
    pub(super) fn keep(self) {}
}

#[derive(Debug, Clone)]
pub(super) enum Tools {
    Systemd {
        sudo: PathBuf,
        run: PathBuf,
        ctl: PathBuf,
    },
    Bwrap(PathBuf),
}

#[derive(Debug, Clone)]
pub struct HostJail {
    pub(super) tools: Tools,
    bash: PathBuf,
    pub(super) kill: Option<PathBuf>,
    uid: u32,
    gid: u32,
    user: String,
    /// `systemd-run`, for a service's run in a transient user scope (`with_scope`); `None`: never.
    pub(super) scope: Option<PathBuf>,
}

fn quiet(cmd: &mut clio_core::child::Command) -> &mut clio_core::child::Command {
    cmd.env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

/// A terminal multiplexer's socket folders: tmux's (`/tmp/tmux-<uid>`, and the one `$TMUX`
/// names), screen's (`/run/screen/S-<user>`, and `$SCREENDIR`, where `$STY`'s socket is). Only
/// folders of theirs by name: a strange `$TMUX` never hides `/` or a home.
fn multiplexer_dirs(uid: u32, user: &str, tmux: &[String], screendir: &[String]) -> Vec<PathBuf> {
    let mut v = vec![
        PathBuf::from(format!("/tmp/tmux-{uid}")),
        PathBuf::from(format!("/run/screen/S-{user}")),
    ];
    let named = |p: &Path, f: &dyn Fn(&str) -> bool| {
        p.is_absolute() && p.file_name().and_then(|n| n.to_str()).is_some_and(f)
    };
    v.extend(
        tmux.iter()
            .filter_map(|t| t.split(',').next())
            .filter_map(|s| Path::new(s).parent())
            .filter(|d| named(d, &|n| n.starts_with("tmux-")))
            .map(Path::to_path_buf),
    );
    v.extend(
        screendir
            .iter()
            .map(Path::new)
            .filter(|d| named(d, &|n| n.starts_with("S-") || n == ".screen"))
            .map(Path::to_path_buf),
    );
    v.sort();
    v.dedup();
    v
}

/// The folders that hold `masks` and `shows` (each folder above them but `/`), and `also` with
/// each folder above it, outermost first; none at or inside a mask or a shown path, which is a
/// mount of its own already.
fn holders(masks: &[String], shows: &[String], also: &[String]) -> Vec<String> {
    let covered = |a: &Path| masks.iter().chain(shows).any(|m| a.starts_with(m));
    let mut v: Vec<&Path> = masks
        .iter()
        .chain(shows)
        .flat_map(|m| Path::new(m).ancestors().skip(1))
        .chain(also.iter().flat_map(|a| Path::new(a).ancestors()))
        .filter(|a| a.parent().is_some() && !covered(a))
        .collect();
    v.sort();
    v.dedup();
    v.into_iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

/// A job's walled files, watched from outside its jail while it runs (S-75, S-76): when another
/// program (the person's own, or a job where that file is open) replaces, creates or removes one,
/// the job is stopped. Folders are not watched: none is replaced while it holds anything.
pub(super) struct Watch {
    fd: rustix::fd::OwnedFd,
    /// Each watched folder and the name of a walled file in it.
    names: Vec<(i32, std::ffi::OsString)>,
    pub(super) fired: std::cell::Cell<bool>,
}

impl Watch {
    /// A watch on the folder of each of `paths` that is a file (or a socket) now, and on the
    /// name of each one that is not there yet in such a folder. `None`: no file among them.
    /// `Err`: it cannot be set up, so the job does not run.
    pub(super) fn new(paths: &[PathBuf]) -> Result<Option<Self>, String> {
        use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
        let files: Vec<PathBuf> = paths
            .iter()
            .filter_map(|p| p.canonicalize().ok())
            .filter(|p| !p.is_dir())
            .collect();
        if files.is_empty() {
            return Ok(None);
        }
        let err = |e: rustix::io::Errno| {
            format!(
                "the files it is kept from cannot be watched while it runs ({e}), so it was not started"
            )
        };
        let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).map_err(err)?;
        let (mut names, mut dirs) = (Vec::new(), Vec::new());
        for f in &files {
            let (Some(dir), Some(name)) = (f.parent(), f.file_name()) else {
                continue;
            };
            let wd = inotify::add_watch(
                &fd,
                dir,
                WatchFlags::CREATE
                    | WatchFlags::MOVED_TO
                    | WatchFlags::MOVED_FROM
                    | WatchFlags::DELETE
                    | WatchFlags::DELETE_SELF
                    | WatchFlags::MOVE_SELF
                    | WatchFlags::ONLYDIR,
            )
            .map_err(err)?;
            names.push((wd, name.to_owned()));
            dirs.push((dir.to_path_buf(), wd));
        }
        // A wall not there when the job starts, in a folder watched already: it is made there
        // while the job runs (a store's first login), so the job stops too.
        for p in paths.iter().filter(
            |p| matches!(p.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
        ) {
            let (Some(dir), Some(name)) = (
                p.parent().and_then(|d| d.canonicalize().ok()),
                p.file_name(),
            ) else {
                continue;
            };
            if let Some((_, wd)) = dirs.iter().find(|(d, _)| *d == dir) {
                names.push((*wd, name.to_owned()));
            }
        }
        Ok(Some(Self {
            fd,
            names,
            fired: std::cell::Cell::new(false),
        }))
    }

    /// Whether a walled file changed under its name, or the watch can no longer tell (its
    /// folder went, events were lost): once true, always.
    pub(super) fn fired(&self) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let mut buf = [std::mem::MaybeUninit::uninit(); 4096];
        let mut events = rustix::fs::inotify::Reader::new(&self.fd, &mut buf);
        while !self.fired.get() {
            match events.next() {
                Err(rustix::io::Errno::AGAIN) => break,
                Err(_) => self.fired.set(true),
                Ok(e) => {
                    let walled = e.file_name().is_none_or(|n| {
                        self.names
                            .iter()
                            .any(|(wd, w)| *wd == e.wd() && w.as_bytes() == n.to_bytes())
                    });
                    if walled {
                        self.fired.set(true);
                    }
                }
            }
        }
        self.fired.get()
    }
}

/// The argv that stops, without waiting, every unit the process `pid` started.
fn stop_units_args(ctl: &Path, pid: u32) -> Vec<String> {
    vec![
        "-n".into(),
        ctl.to_string_lossy().into_owned(),
        "stop".into(),
        "--no-block".into(),
        format!("clio-host-{pid}-*"),
    ]
}

/// Best effort, for whoever started the process `pid` once it is gone: its `Systemd` units
/// outlive it (killing a `sudo systemd-run` client does not stop its unit). Does nothing without
/// `sudo` and `systemctl` in the system folders.
pub fn stop_started_by(pid: u32) {
    if let (Some(sudo), Some(ctl)) = (find_in_trusted("sudo"), find_in_trusted("systemctl")) {
        let _ = quiet(clio_core::child::command(sudo).args(stop_units_args(&ctl, pid))).status();
    }
}

/// The pids of the `clio-host-<pid>-<n>-<nanos>` units in `listing` (`systemctl list-units
/// --plain` lines) for which `alive` says no, each once. Only a name of exactly that shape counts.
fn dead_unit_pids(listing: &str, alive: impl Fn(u32) -> bool) -> Vec<u32> {
    let mut pids: Vec<u32> = listing
        .lines()
        .filter_map(|l| {
            let name = l.split_whitespace().next()?;
            let rest = name.strip_suffix(".service")?.strip_prefix("clio-host-")?;
            let parts: Vec<&str> = rest.split('-').collect();
            let digits = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            if parts.len() != 3 || !parts.iter().all(digits) {
                return None;
            }
            parts[0].parse::<u32>().ok().filter(|p| *p > 0)
        })
        .filter(|p| !alive(*p))
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// When a host-mode session starts: units a `clio` that died without stopping them (SIGKILL, a
/// crash) left running, with no time limit of their own, are stopped (`stop_started_by`). In a
/// thread of its own, best effort and silent: it never holds up or breaks the start.
// shortcut: a pid the system gave to another process since is taken as alive, so that `clio`'s
// units stay until the next start after it ends; checking it is a `clio` (its start time against
// the unit's) would catch those too.
pub fn clean_up_leftovers() {
    let Some(ctl) = find_in_trusted("systemctl") else {
        return;
    };
    std::thread::spawn(move || {
        let listed = quiet(clio_core::child::command(ctl).args([
            "list-units",
            "--all",
            "--plain",
            "--no-legend",
            "--no-pager",
            "--type=service",
            "clio-host-*",
        ]))
        .stdout(Stdio::piped())
        .output();
        let Ok(o) = listed else { return };
        let out = String::from_utf8_lossy(&o.stdout);
        for pid in dead_unit_pids(&out, clio_core::sys::process_alive) {
            stop_started_by(pid);
        }
    });
}

/// The system's `systemd-run`, if it is installed (what `with_user_scopes` uses).
pub fn systemd_run() -> Option<PathBuf> {
    find_in_trusted("systemd-run")
}

impl HostJail {
    /// `Systemd` when `sudo -n true` works and `systemd-run` exists, else `Bwrap`.
    pub fn detect() -> Result<Self, String> {
        let sudo = find_in_trusted("sudo").is_some_and(|s| {
            quiet(clio_core::child::command(s).args(["-n", "true"]))
                .status()
                .is_ok_and(|st| st.success())
        });
        if sudo && let Ok(h) = Self::with(Launcher::Systemd) {
            return Ok(h);
        }
        Self::with(Launcher::Bwrap).map_err(|e| {
            format!("no host launcher: no passwordless sudo with systemd-run, and {e}")
        })
    }

    /// The given launcher, if its programs are in the system folders. Runs nothing with `sudo`.
    pub fn with(launcher: Launcher) -> Result<Self, String> {
        let need = |n: &str| {
            find_in_trusted(n)
                .ok_or_else(|| format!("{n} is not installed in /usr/bin, /bin or /usr/local/bin"))
        };
        let tools = match launcher {
            Launcher::Systemd => Tools::Systemd {
                sudo: need("sudo")?,
                run: need("systemd-run")?,
                ctl: need("systemctl")?,
            },
            Launcher::Bwrap => {
                let bwrap = need("bwrap")?;
                bwrap_version(&bwrap)?;
                Tools::Bwrap(bwrap)
            }
            Launcher::Seatbelt => return Err("Seatbelt is macOS's: not here".into()),
        };
        let (uid, gid) = (clio_core::sys::uid(), clio_core::sys::gid());
        let user = clio_core::sys::user_name()
            .ok_or_else(|| format!("uid {uid} is not in /etc/passwd"))?;
        Ok(Self {
            tools,
            bash: need("bash")?,
            kill: find_in_trusted("kill"),
            uid,
            gid,
            user,
            scope: None,
        })
    }

    /// The program and arguments that put what follows them in a transient user scope with the
    /// service's limits: `env XDG_RUNTIME_DIR=… systemd-run --user --scope … --`. `None` without
    /// a `systemd-run` or `env`. The person's own user manager: no `sudo`, no unit file.
    pub fn scope_prefix(&self, run: &ServiceRun) -> Option<(PathBuf, Vec<String>)> {
        let systemd_run = self.scope.as_ref()?;
        let env = find_in_trusted("env")?;
        let mut a = vec![
            // The user manager's bus; nothing else of the caller's (the environment is cleared).
            format!("XDG_RUNTIME_DIR=/run/user/{}", self.uid),
            systemd_run.to_string_lossy().into_owned(),
            "--user".into(),
            "--scope".into(),
            "--quiet".into(),
            "--collect".into(),
        ];
        for p in [
            format!("MemoryMax={}M", run.memory_mb),
            "MemorySwapMax=0".into(),
            format!("CPUQuota={}%", run.cpu_percent),
            format!("TasksMax={SERVICE_TASKS}"),
        ] {
            a.extend(["-p".into(), p]);
        }
        a.push("--".into());
        Some((env, a))
    }

    /// Whether a scope with `run`'s limits starts now: `true` runs in it. Any failure (no user
    /// manager, no bus, a refused property) is `false`, and the run takes the per-process limits.
    pub(super) fn scope_starts(&self, run: &ServiceRun) -> bool {
        let (Tools::Bwrap(_), Some((env, mut a)), Some(t)) =
            (&self.tools, self.scope_prefix(run), find_in_trusted("true"))
        else {
            return false;
        };
        a.push(t.to_string_lossy().into_owned());
        quiet(clio_core::child::command(env).args(a))
            .status()
            .is_ok_and(|s| s.success())
    }

    pub fn launcher(&self) -> Launcher {
        match self.tools {
            Tools::Systemd { .. } => Launcher::Systemd,
            Tools::Bwrap(_) => Launcher::Bwrap,
        }
    }

    /// What a run needs besides its arguments: a review's seccomp filter under bwrap (on a
    /// descriptor it inherits, put in `args`), and the command that stops its unit.
    pub(super) fn pre_run(
        &self,
        job: &HostJob,
        unit: &str,
        args: &mut Vec<String>,
    ) -> Result<(Option<std::fs::File>, Vec<String>), String> {
        // A review's command under bwrap: its seccomp filter, on a descriptor bwrap inherits. Kept
        // open until it has started; another thread's child may inherit it too (a few bytes of
        // filter, nothing else).
        let filter = match (&self.tools, job.read_only && !job.sockets) {
            (Tools::Bwrap(_), true) => {
                let f = seccomp_fd()?;
                args.splice(
                    0..0,
                    [
                        "--seccomp".into(),
                        std::os::fd::AsRawFd::as_raw_fd(&f).to_string(),
                    ],
                );
                Some(f)
            }
            _ => None,
        };
        // Killing the `sudo` client does not stop the unit: systemd has to.
        let stop = match &self.tools {
            Tools::Systemd { sudo, ctl, .. } => vec![
                sudo.to_string_lossy().into_owned(),
                "-n".into(),
                ctl.to_string_lossy().into_owned(),
                "stop".into(),
                format!("{unit}.service"),
            ],
            Tools::Bwrap(_) => vec![],
        };
        Ok((filter, stop))
    }

    pub(super) fn prepare(
        &self,
        job: &HostJob,
        unit: &str,
        svc: Option<&ServiceRun>,
        scoped: bool,
    ) -> Result<super::Built, String> {
        let (program, args) = self.build(job, unit, svc, scoped)?;
        Ok(super::Built {
            program,
            args,
            kept: Kept,
            guard: None,
        })
    }

    fn build(
        &self,
        job: &HostJob,
        unit: &str,
        svc: Option<&ServiceRun>,
        scoped: bool,
    ) -> Result<(PathBuf, Vec<String>), String> {
        if let Some(s) = svc {
            if job.network || job.timeout.is_none() || job.read_only {
                return Err("a service runs with no network of its own and a time limit".into());
            }
            if s.cpu_percent == 0 || s.memory_mb == 0 {
                return Err("a service needs a processor and a memory limit".into());
            }
        }
        let cwd = job
            .cwd
            .canonicalize()
            .map_err(|e| format!("working folder {}: {e}", job.cwd.display()))?;
        if !cwd.is_dir() {
            return Err(format!("{} is not a folder", cwd.display()));
        }
        let cwd = cwd.to_string_lossy().into_owned();
        let canon = |list: &[PathBuf], what: &str| -> Result<Vec<String>, String> {
            let mut out = Vec::new();
            for m in list {
                if !m.is_absolute() {
                    return Err(format!("{what} {} is not an absolute path", m.display()));
                }
                match m.canonicalize() {
                    Ok(c) => out.push(c.to_string_lossy().into_owned()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("{what} {}: {e}", m.display())),
                }
            }
            Ok(out)
        };
        let mut asked = job.masks.clone();
        // A review's command: `/run` (the person's D-Bus, sockets of what starts programs) too.
        if job.read_only && !job.sockets {
            asked.push(PathBuf::from("/run"));
        }
        // A terminal multiplexer's sockets (its server runs outside the jail and types into the
        // person's terminal), where the command shares the host's `/tmp` and `/run`.
        let private_tmp = job.read_only || svc.is_some();
        let person = |n| -> Vec<String> {
            clio_core::child::person_vars(n)
                .into_iter()
                .filter_map(|v| v.into_string().ok())
                .collect()
        };
        asked.extend(
            multiplexer_dirs(self.uid, &self.user, &person("TMUX"), &person("SCREENDIR"))
                .into_iter()
                .filter(|p| {
                    !(private_tmp && p.starts_with("/tmp")) && p.symlink_metadata().is_ok()
                }),
        );
        // A folder to view that this user cannot list (a daemon's own, as rootful podman's
        // `/run/podman`) cannot be bound back entry by entry: it is hidden whole, as a mask. What
        // the command could have reached in it by a name it knows is lost with it.
        if !(job.read_only || svc.is_some()) {
            asked.extend(job.views.iter().filter(|v| {
                matches!(std::fs::read_dir(v), Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied)
            }).cloned());
        }
        let mut masks = canon(&asked, "mask")?;
        // A review's or a round's `/tmp` is its own: a wall under the host's names nothing there
        // (and systemd fails the unit over a path it cannot find). A service's masks are Clio's
        // folders, the home and `/run`, with windows inside them, and stay.
        masks.retain(|m| !(job.read_only && Path::new(m).starts_with("/tmp")));
        let shows = canon(&job.shows, "shown folder")?;
        // A mask inside another is hidden by it already (Clio's data inside a masked home),
        // unless a shown path inside the outer one holds it: it then goes after that window.
        masks.sort();
        masks.dedup();
        let all = masks.clone();
        masks.retain(|m| {
            !all.iter().any(|o| o != m && Path::new(m).starts_with(o))
                || shows.iter().any(|s| s != m && Path::new(m).starts_with(s))
        });
        let mut binds = Vec::new();
        for (s, d) in &job.binds {
            let one = |p: &PathBuf| canon(std::slice::from_ref(p), "bound path");
            if let ([s], [d]) = (&one(s)?[..], &one(d)?[..]) {
                binds.push((s.clone(), d.clone()));
            }
        }
        // A service's writable paths: each must exist and be named as it is (no link in it).
        let mut writable = Vec::new();
        for w in svc.map_or(&[][..], |s| &s.writable[..]) {
            let c = w
                .canonicalize()
                .map_err(|e| format!("writable path {}: {e}", w.display()))?;
            if !w.is_absolute() || c != *w {
                return Err(format!(
                    "writable path {} is not absolute or goes through a link",
                    w.display()
                ));
            }
            writable.push(c.to_string_lossy().into_owned());
        }
        // bwrap cannot mount inside a read-only mask; systemd keeps a masked file over a bind, and
        // makes a window under a bind's destination in its source on the host.
        for (_, d) in &binds {
            let at = Path::new(d);
            if masks
                .iter()
                .any(|m| (m != d && at.starts_with(m)) || (m == d && !at.is_dir()))
                || shows
                    .iter()
                    .chain(&writable)
                    .any(|w| Path::new(w).starts_with(at))
            {
                return Err(format!(
                    "bound path {d} is inside a mask, a masked file, or holds a shown path"
                ));
            }
        }
        let inside = |w: &str| masks.iter().any(|m| Path::new(w).starts_with(m));
        // Where the root is writable: each folder that holds a mask or a shown path stays where
        // it is (bound onto itself first, writable as it was), so the next job's mask, found by
        // path, still names what this one hid. Elsewhere nothing can be renamed.
        let holds = if job.read_only || svc.is_some() {
            vec![]
        } else {
            // The deepest folder of each that exists, where it really is: never a file, which its
            // own client may replace by rename once its row is open (`git config --global`).
            let also: Vec<String> = job
                .holds
                .iter()
                .filter_map(|p| {
                    p.ancestors()
                        .find_map(|a| a.canonicalize().ok().filter(|c| c.is_dir()))
                })
                .map(|c| c.to_string_lossy().into_owned())
                .collect();
            holders(&masks, &shows, &also)
        };
        let views: Vec<String> = if job.read_only || svc.is_some() {
            vec![]
        } else {
            let mut v: Vec<String> = job
                .views
                .iter()
                .filter_map(|p| p.canonicalize().ok().filter(|c| c.is_dir()))
                .map(|c| c.to_string_lossy().into_owned())
                .filter(|v| !inside(v))
                .collect();
            v.sort();
            v.dedup();
            v
        };
        // A view is a mount of its own already.
        let holds: Vec<String> = holds.into_iter().filter(|h| !views.contains(h)).collect();
        // A masked file in a view is not there; a shown path inside one is bound onto it.
        let gone = |m: &String| {
            !Path::new(m).is_dir()
                && Path::new(m)
                    .parent()
                    .is_some_and(|d| views.iter().any(|v| Path::new(v) == d))
        };
        let under_view = |w: &str| views.iter().any(|v| w != v && Path::new(w).starts_with(v));
        // What a view binds back: each entry (its target too when it is a link), but those made
        // on it later (a mask, a shown path, a holder, a view) and a masked file. Read-only
        // inside a shown path.
        let entries = |v: &str| -> Result<Vec<(String, Option<String>)>, String> {
            let fail = |e: std::io::Error| format!("view {v}: {e}");
            let mut out = Vec::new();
            for e in std::fs::read_dir(v).map_err(fail)? {
                let e = e.map_err(fail)?;
                // shortcut: a name that is not UTF-8 is left out of the view; rare in a home.
                let Some(p) = e.path().to_str().map(str::to_owned) else {
                    continue;
                };
                if [&masks, &shows, &holds, &views]
                    .iter()
                    .any(|l| l.contains(&p))
                {
                    continue;
                }
                let link = e
                    .file_type()
                    .map_err(fail)?
                    .is_symlink()
                    .then(|| std::fs::read_link(e.path()).ok())
                    .flatten()
                    .and_then(|t| t.to_str().map(str::to_owned));
                out.push((p, link));
            }
            out.sort();
            Ok(out)
        };
        let ro_view = |v: &str| shows.iter().any(|s| Path::new(v).starts_with(s));
        let mode = |v: &str| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(v).map_or(0o700, |m| m.permissions().mode() & 0o7777)
        };
        let mut env: Vec<(String, String)> = [
            ("HOME", job.home.to_string_lossy().into_owned()),
            ("USER", self.user.clone()),
            ("LOGNAME", self.user.clone()),
            ("LANG", "C.UTF-8".into()),
            ("PATH", PATH.into()),
            ("XDG_RUNTIME_DIR", format!("/run/user/{}", self.uid)),
        ]
        .map(|(k, v)| (k.to_owned(), v))
        .to_vec();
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
        let mut shell = vec![
            self.bash.to_string_lossy().into_owned(),
            if svc.is_some() || !job.login {
                "-c"
            } else {
                "-lc"
            }
            .into(),
            job.command.clone(),
        ];
        // Bwrap has no cgroup of its own: in a scope the cgroup holds the limits; without one each
        // process gets them. The lowest priority when `nice`.
        if let (Some(s), Tools::Bwrap(_)) = (svc, &self.tools) {
            let need = |n: &str| {
                find_in_trusted(n).ok_or_else(|| {
                    format!("{n} is not installed: a service's limits cannot be enforced")
                })
            };
            let mut pre = vec![];
            if !scoped {
                let secs = job.timeout.map_or(0, |t| t.as_secs());
                let cpu = (secs * u64::from(s.cpu_percent)).div_ceil(100).max(1);
                pre.extend([
                    need("prlimit")?.to_string_lossy().into_owned(),
                    format!("--as={}", s.memory_mb * 1024 * 1024),
                    format!("--cpu={cpu}"),
                    format!("--nproc={SERVICE_TASKS}"),
                    "--".into(),
                ]);
            }
            if s.nice {
                pre.extend([
                    need("nice")?.to_string_lossy().into_owned(),
                    "-n".into(),
                    "19".into(),
                ]);
            }
            pre.append(&mut shell);
            shell = pre;
        }
        let mut a: Vec<String> = Vec::new();
        let program = match &self.tools {
            Tools::Bwrap(bwrap) => {
                // Its own pid namespace: when its first process dies, everything it started dies.
                let root = if job.read_only || svc.is_some() {
                    "--ro-bind"
                } else {
                    "--bind"
                };
                a.extend([root, "/", "/"].map(String::from));
                // A service or a review: a /tmp and a /dev of its own (the host's /tmp holds
                // other programs' sockets, its /dev/shm is writable). A service's are no larger
                // than its memory.
                let size = svc.map(|s| (s.memory_mb * 1024 * 1024).to_string());
                if svc.is_some() || job.read_only {
                    if let Some(n) = &size {
                        a.extend(["--size".into(), n.clone()]);
                    }
                    a.extend(["--tmpfs", "/tmp", "--dev", "/dev"].map(String::from));
                    if let Some(n) = &size {
                        a.extend(["--size".into(), n.clone()]);
                        a.extend(["--tmpfs", "/dev/shm"].map(String::from));
                    }
                    a.push("--unshare-ipc".into());
                } else {
                    a.extend(["--dev-bind", "/dev", "/dev"].map(String::from));
                }
                // Before every mask and window, outermost first: bound later, a holder or a view
                // would cover them.
                let mut tops: Vec<&String> = holds.iter().chain(&views).collect();
                tops.sort_by(|x, y| Path::new(x).cmp(Path::new(y)));
                for t in tops {
                    if !views.contains(t) {
                        a.extend(["--bind".into(), t.clone(), t.clone()]);
                        continue;
                    }
                    a.extend([
                        "--perms".into(),
                        format!("{:04o}", mode(t)),
                        "--tmpfs".into(),
                        t.clone(),
                    ]);
                    let ro = ro_view(t);
                    for (e, link) in entries(t)? {
                        match link {
                            Some(l) => a.extend(["--symlink".into(), l, e]),
                            None if ro => a.extend(["--ro-bind-try".into(), e.clone(), e]),
                            None => a.extend(["--bind-try".into(), e.clone(), e]),
                        }
                    }
                }
                a.extend(
                    [
                        "--unshare-pid",
                        "--proc",
                        "/proc",
                        "--die-with-parent",
                        "--new-session",
                        "--clearenv",
                    ]
                    .map(String::from),
                );
                if !job.network {
                    a.push("--unshare-net".into());
                }
                // A mask inside a shown path (an agent's credentials in its read-only home, S-75)
                // goes after it: bound later, the shown path would cover it again.
                let (late, early): (Vec<&String>, Vec<&String>) = masks
                    .iter()
                    .partition(|m| shows.iter().any(|s| s != *m && Path::new(m).starts_with(s)));
                let mask = |a: &mut Vec<String>, m: &String| {
                    if !Path::new(m).is_dir() {
                        // A file or a socket reads as empty and connects to nothing.
                        a.extend(["--ro-bind".into(), "/dev/null".into(), m.clone()]);
                        return;
                    }
                    a.extend(["--tmpfs".into(), m.clone()]);
                    // A window into the mask, made while the mask can still take its mount point.
                    for w in shows.iter().filter(|w| Path::new(w).starts_with(m)) {
                        a.extend(["--ro-bind".into(), w.clone(), w.clone()]);
                    }
                    for w in writable.iter().filter(|w| Path::new(w).starts_with(m)) {
                        a.extend(["--bind".into(), w.clone(), w.clone()]);
                    }
                    a.extend(["--remount-ro".into(), m.clone()]);
                };
                for m in early.into_iter().filter(|m| !gone(m)) {
                    mask(&mut a, m);
                }
                for w in writable.iter().filter(|w| !inside(w)) {
                    a.extend(["--bind".into(), w.clone(), w.clone()]);
                }
                for w in shows.iter().filter(|w| !inside(w) && !views.contains(w)) {
                    a.extend(["--ro-bind".into(), w.clone(), w.clone()]);
                }
                for m in late.into_iter().filter(|m| !gone(m)) {
                    mask(&mut a, m);
                }
                // Clio's stand-in for `~/.ssh`, over its mask: nothing bound after it covers it.
                for (s, d) in binds {
                    a.extend(["--ro-bind".into(), s, d]);
                }
                // Last: the views made read-only, once every mount point in them is made (a mask,
                // a shown path or a bind above, each on an entry of the view). Not recursive: what
                // is mounted in a view keeps its own mode.
                for v in &views {
                    a.extend(["--remount-ro".into(), v.clone()]);
                }
                for (k, v) in env {
                    a.extend(["--setenv".into(), k, v]);
                }
                a.extend(["--chdir".into(), cwd, "--".into()]);
                bwrap.clone()
            }
            Tools::Systemd { sudo, run, .. } => {
                // `TemporaryFileSystem=` splits on spaces and colons and unquotes: such a path
                // would not be masked as written.
                let unsafe_path = |m: &String| {
                    m.chars().any(|c| {
                        c.is_whitespace() || c.is_control() || matches!(c, ':' | '"' | '\'' | '\\')
                    })
                };
                if let Some(m) = masks
                    .iter()
                    .chain(&shows)
                    .chain(&writable)
                    .chain(&holds)
                    .chain(&views)
                    .chain(binds.iter().flat_map(|(s, d)| [s, d]))
                    .find(|m| unsafe_path(m))
                {
                    return Err(format!("path {m} cannot be passed to systemd safely"));
                }
                a.extend([
                    "-n".into(),
                    run.to_string_lossy().into_owned(),
                    "--quiet".into(),
                    "--wait".into(),
                    "--pipe".into(),
                    "--collect".into(),
                    format!("--unit={unit}"),
                    format!("--uid={}", self.uid),
                    format!("--gid={}", self.gid),
                    format!("--working-directory={cwd}"),
                    "-p".into(),
                    "KillMode=control-group".into(),
                ]);
                // A backstop past our own deadline (which kills first and reports it), for when
                // this process dies and nobody stops the unit. No limit asked: none here either;
                // whoever started it stops its units (`stop_started_by`).
                if let Some(t) = job.timeout {
                    // A service's limit is the unit's own: it does not outlive it.
                    let slack = if svc.is_some() { 0 } else { 10 };
                    a.extend([
                        "-p".into(),
                        format!("RuntimeMaxSec={}", t.as_secs() + slack),
                    ]);
                }
                if let Some(s) = svc {
                    for p in [
                        "ReadOnlyPaths=/".to_owned(),
                        "PrivateTmp=yes".into(),
                        "PrivateDevices=yes".into(),
                        "NoNewPrivileges=yes".into(),
                        format!("CPUQuota={}%", s.cpu_percent),
                        format!("MemoryMax={}M", s.memory_mb),
                        "MemorySwapMax=0".into(),
                    ] {
                        a.extend(["-p".into(), p]);
                    }
                    for w in &writable {
                        let key = if inside(w) {
                            "BindPaths"
                        } else {
                            "ReadWritePaths"
                        };
                        a.extend(["-p".into(), format!("{key}={w}")]);
                    }
                }
                if !job.network {
                    a.extend(["-p".into(), "PrivateNetwork=yes".into()]);
                }
                if job.read_only {
                    for p in [
                        "ReadOnlyPaths=/",
                        "PrivateTmp=yes",
                        "PrivateDevices=yes",
                        "NoNewPrivileges=yes",
                    ] {
                        a.extend(["-p".into(), p.into()]);
                    }
                }
                // systemd orders the mounts by path: a holder comes before what it holds.
                for h in &holds {
                    a.extend(["-p".into(), format!("BindPaths={h}")]);
                }
                for v in &views {
                    a.extend([
                        "-p".into(),
                        format!("TemporaryFileSystem={v}:ro,mode={:04o}", mode(v)),
                    ]);
                    let ro = ro_view(v);
                    // shortcut: an entry systemd cannot be passed safely is left out of the view
                    // (not there); rare in a home.
                    for (e, _) in entries(v)?.into_iter().filter(|(e, _)| !unsafe_path(e)) {
                        // systemd binds what a link leads to, not the link: one that leads to, into
                        // or above a wall would show it as it is, so the command does not run.
                        let link = Path::new(&e)
                            .symlink_metadata()
                            .is_ok_and(|m| m.is_symlink());
                        if let (true, Ok(t)) = (link, Path::new(&e).canonicalize()) {
                            let near =
                                |m: &String| t.starts_with(m) || Path::new(m).starts_with(&t);
                            if masks.iter().chain(&shows).any(near)
                                || views.iter().any(|w| Path::new(w).starts_with(&t))
                            {
                                return Err(format!(
                                    "{e} is a link to {} or to what holds one of the person's \
                                     credential stores or another agent's settings: under the \
                                     Systemd launcher it cannot be shown as a link",
                                    t.display()
                                ));
                            }
                        }
                        let key = if ro { "BindReadOnlyPaths" } else { "BindPaths" };
                        a.extend(["-p".into(), format!("{key}=-{e}")]);
                    }
                }
                // A bind's destination is covered by its source alone: one mount on that path.
                for m in masks
                    .iter()
                    .filter(|m| !gone(m) && !binds.iter().any(|(_, d)| d == *m))
                {
                    // systemd orders the mounts by path: one inside a shown path comes after it.
                    let p = if Path::new(m).is_dir() {
                        format!("TemporaryFileSystem={m}:ro")
                    } else {
                        format!("InaccessiblePaths={m}")
                    };
                    a.extend(["-p".into(), p]);
                }
                // systemd mounts these after the temporary file systems: a window into a mask.
                for w in shows
                    .iter()
                    .filter(|w| masks.iter().any(|m| Path::new(w).starts_with(m)) || under_view(w))
                {
                    a.extend(["-p".into(), format!("BindReadOnlyPaths={w}")]);
                }
                for w in shows
                    .iter()
                    .filter(|w| !inside(w) && !under_view(w) && !views.contains(w))
                {
                    a.extend(["-p".into(), format!("ReadOnlyPaths={w}")]);
                }
                for (s, d) in &binds {
                    a.extend(["-p".into(), format!("BindReadOnlyPaths={s}:{d}")]);
                }
                for (k, v) in env {
                    a.extend(["-E".into(), format!("{k}={v}")]);
                }
                a.push("--".into());
                sudo.clone()
            }
        };
        a.extend(shell);
        // In the scope, the jail exactly as it is.
        if let (true, Some(s), Tools::Bwrap(_)) = (scoped, svc, &self.tools) {
            let (env, mut pre) = self
                .scope_prefix(s)
                .ok_or("a scope needs systemd-run and env")?;
            pre.push(program.to_string_lossy().into_owned());
            pre.append(&mut a);
            return Ok((env, pre));
        }
        Ok((program, a))
    }
}

/// A seccomp program (classic BPF, as `bwrap --seccomp` reads it) that refuses
/// `socket(AF_UNIX, ...)` with `EACCES` and allows every other call; a call of another
/// architecture (or x32) is refused or kills. `None` on an architecture it does not know.
fn no_unix_sockets() -> Option<Vec<u8>> {
    let (arch, socket): (u32, u32) = if cfg!(target_arch = "x86_64") {
        (0xC000_003E, 41)
    } else if cfg!(target_arch = "aarch64") {
        (0xC000_00B7, 198)
    } else {
        return None;
    };
    // The low half of the first argument in `struct seccomp_data` (nr, arch, ip, args[6]).
    let arg0 = if cfg!(target_endian = "little") {
        16
    } else {
        20
    };
    let (ld, jeq, jge, ret) = (0x20u16, 0x15u16, 0x35u16, 0x06u16);
    let program: [(u16, u8, u8, u32); 10] = [
        (ld, 0, 0, 4),                 // the architecture
        (jeq, 1, 0, arch),             // ours: on
        (ret, 0, 0, 0x8000_0000),      // another: kill the process
        (ld, 0, 0, 0),                 // the call's number
        (jge, 4, 0, 0x4000_0000),      // x32: refused
        (jeq, 0, 2, socket),           // not socket(): allowed
        (ld, 0, 0, arg0),              // its domain
        (jeq, 1, 0, 1),                // AF_UNIX: refused
        (ret, 0, 0, 0x7fff_0000),      // allow
        (ret, 0, 0, 0x0005_0000 | 13), // EACCES
    ];
    Some(
        program
            .iter()
            .flat_map(|(c, t, f, k)| {
                let mut b = c.to_ne_bytes().to_vec();
                b.extend([*t, *f]);
                b.extend(k.to_ne_bytes());
                b
            })
            .collect(),
    )
}

/// `no_unix_sockets` in a memory file at its start, open WITHOUT close-on-exec (bwrap reads it).
fn seccomp_fd() -> Result<std::fs::File, String> {
    use std::io::{Seek, Write};
    let program = no_unix_sockets()
        .ok_or("a review's commands need a seccomp filter this architecture does not have")?;
    let fd = rustix::fs::memfd_create("clio-seccomp", rustix::fs::MemfdFlags::empty())
        .map_err(|e| format!("seccomp filter: {e}"))?;
    let mut f = std::fs::File::from(fd);
    f.write_all(&program)
        .and_then(|()| f.rewind())
        .map_err(|e| format!("seccomp filter: {e}"))?;
    Ok(f)
}

#[cfg(test)]
mod tests {
    // S-75 S-76: what stops a job is a walled file changing under its name (replaced, created
    // after it was removed, removed, renamed away, made where it was missing) or the watch
    // losing its folder; work beside
    // it in the same folder (an editor's save, a lock file renamed onto another name) does not.
    #[test]
    #[cfg(target_os = "linux")]
    #[allow(clippy::unwrap_used)]
    fn a_walled_file_changing_under_its_name_fires_the_watch_and_work_beside_it_does_not() {
        use std::fs;
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("home");
        fs::create_dir(&d).unwrap();
        let (cred, show) = (d.join("cred"), d.join("conf"));
        let reset = || {
            for f in [&cred, &show] {
                fs::write(f, "x").unwrap();
            }
            let _ = fs::remove_file(d.join("store"));
            let w = super::Watch::new(&[
                cred.clone(),
                show.clone(),
                t.path().into(),
                d.join("store"),
                t.path().join("elsewhere/store"),
            ]);
            w.unwrap().unwrap()
        };
        let w = reset();
        fs::write(d.join("other.tmp"), "y").unwrap();
        fs::rename(d.join("other.tmp"), d.join("other")).unwrap();
        fs::write(d.join("conf.lock"), "y").unwrap();
        fs::remove_file(d.join("other")).unwrap();
        fs::create_dir(d.join("sub")).unwrap();
        fs::write(&cred, "written in place").unwrap();
        assert!(!w.fired(), "work beside the walls fired the watch");
        type Change<'a> = Box<dyn Fn() + 'a>;
        let changes: [(&str, Change); 6] = [
            (
                "a missing one made",
                Box::new(|| fs::write(d.join("store"), "new").unwrap()),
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
                "made again",
                Box::new(|| {
                    fs::remove_file(&cred).unwrap();
                    fs::write(&cred, "new").unwrap();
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
            fs::write(d.join("conf.lock"), "y").unwrap();
            let w = reset();
            assert!(!w.fired(), "{what}: fired before");
            change();
            assert!(w.fired() && w.fired(), "{what}: did not fire");
        }
        // Nothing to watch: no file among them.
        assert!(
            super::Watch::new(&[t.path().into(), d.join("missing")])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_seccomp_program_is_ten_instructions_ending_in_allow_and_eacces() {
        let p = super::no_unix_sockets().unwrap();
        assert_eq!(p.len(), 10 * 8);
        let k = |i: usize| u32::from_ne_bytes(p[i * 8 + 4..i * 8 + 8].try_into().unwrap());
        assert_eq!((k(8), k(9)), (0x7fff_0000, 0x0005_000d));
    }

    #[test]
    fn a_multiplexers_sockets_are_found_by_name_only() {
        use super::multiplexer_dirs;
        use std::path::PathBuf;
        let d = |v: &[&str]| v.iter().map(PathBuf::from).collect::<Vec<_>>();
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            multiplexer_dirs(1000, "u", &[], &[]),
            d(&["/run/screen/S-u", "/tmp/tmux-1000"])
        );
        assert_eq!(
            multiplexer_dirs(
                1000,
                "u",
                &s(&["/var/tmp/tmux-1000/default,4242,0"]),
                &s(&["/home/u/.screen"])
            ),
            d(&[
                "/home/u/.screen",
                "/run/screen/S-u",
                "/tmp/tmux-1000",
                "/var/tmp/tmux-1000"
            ])
        );
        // Each value counts: the handed-over one and the process's own (S-75).
        assert_eq!(
            multiplexer_dirs(1000, "u", &s(&["/a/tmux-1/x,1,0", "/b/tmux-2/x,1,0"]), &[]),
            d(&[
                "/a/tmux-1",
                "/b/tmux-2",
                "/run/screen/S-u",
                "/tmp/tmux-1000"
            ])
        );
        // Never `/`, a home or a relative path, whatever the variables say.
        for (t, sd) in [
            ("/sock,1,0", "/"),
            ("/home/u/sock,1,0", "/home/u"),
            ("tmux-1/default,1,0", "S-u"),
        ] {
            assert_eq!(
                multiplexer_dirs(1000, "u", &s(&[t]), &s(&[sd])),
                d(&["/run/screen/S-u", "/tmp/tmux-1000"])
            );
        }
    }

    #[test]
    fn the_units_of_a_process_are_stopped_by_its_pid() {
        let a = super::stop_units_args(std::path::Path::new("/usr/bin/systemctl"), 42);
        assert_eq!(
            a,
            [
                "-n",
                "/usr/bin/systemctl",
                "stop",
                "--no-block",
                "clio-host-42-*"
            ]
        );
        // The pattern covers the names `run` gives (`clio-host-<pid>-<n>-<nanos>`).
        assert!(
            crate::host::unit_name().starts_with(&format!("clio-host-{}-", std::process::id()))
        );
    }

    #[test]
    fn leftover_units_are_found_only_for_dead_pids_and_only_by_their_exact_name() {
        let own = format!("{}.service", crate::host::unit_name());
        let listing = format!(
            "clio-host-42-0-123.service loaded active running /bin/bash -lc sleep\n\
             clio-host-42-1-456.service loaded active running x\n\
             clio-host-7-0-1.service loaded active running x\n\
             {own} loaded active running x\n\
             clio-host-9-0-1.service.bak loaded active running x\n\
             clio-host-9-x-1.service loaded active running x\n\
             clio-host-9-0.service loaded active running x\n\
             clio-host--0-1.service loaded active running x\n\
             clio-host-0-0-1.service loaded active running x\n\
             evil;clio-host-9-0-1.service loaded active running x\n\
             clio-host-9-0-1-2.service loaded active running x\n\
             ssh.service loaded active running x\n"
        );
        let me = std::process::id();
        // 42 is dead, 7 alive (a pid given to another process since counts as alive).
        let alive = |p: u32| p == 7 || p == me;
        assert_eq!(super::dead_unit_pids(&listing, alive), [42]);
        assert!(super::dead_unit_pids("", alive).is_empty());
    }
}
