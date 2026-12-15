//! macOS: no host launcher yet (fase 1 of the macOS plan builds it with Seatbelt): `with` and
//! `detect` refuse, so no job runs, never unmasked.

use std::path::{Path, PathBuf};

use super::{HostJob, Launcher, ServiceRun};

/// No launcher can be made here: a `HostJail` cannot exist.
#[derive(Debug, Clone)]
pub(super) enum Tools {}

#[derive(Debug, Clone)]
pub struct HostJail {
    pub(super) tools: Tools,
    pub(super) kill: Option<PathBuf>,
    pub(super) scope: Option<PathBuf>,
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
        Err("no host launcher: the host launcher exists only on Linux".into())
    }

    pub fn with(_launcher: Launcher) -> Result<Self, String> {
        Err("the host launcher exists only on Linux".into())
    }

    pub(super) fn scope_starts(&self, _run: &ServiceRun) -> bool {
        match self.tools {}
    }

    pub fn launcher(&self) -> Launcher {
        match self.tools {}
    }

    pub(super) fn pre_run(
        &self,
        _job: &HostJob,
        _unit: &str,
        _args: &mut Vec<String>,
    ) -> Result<(Option<std::fs::File>, Vec<String>), String> {
        match self.tools {}
    }

    pub(super) fn build(
        &self,
        _job: &HostJob,
        _unit: &str,
        _svc: Option<&ServiceRun>,
        _scoped: bool,
    ) -> Result<(PathBuf, Vec<String>), String> {
        match self.tools {}
    }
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
