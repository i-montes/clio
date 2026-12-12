//! macOS: no jail yet (fase 1 of the macOS plan builds it with Seatbelt), so nothing is run.

use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use super::{Job, Limits};

/// No launcher can be made here: `detect` always says why.
#[derive(Debug, Clone)]
pub(super) enum Launcher {}

impl Launcher {
    pub(super) fn detect() -> Result<Self, String> {
        Err("the jail exists only on Linux (it needs bubblewrap)".into())
    }

    pub(super) fn program(&self) -> &Path {
        match *self {}
    }

    pub(super) fn describe(&self) -> String {
        match *self {}
    }

    pub(super) fn work_inside(&self, _work: &Path) -> PathBuf {
        match *self {}
    }

    pub(super) fn args(&self, _job: &Job, _lim: &Limits) -> Result<Vec<String>, String> {
        match *self {}
    }
}

pub(super) fn probe_failed(why: &str) -> String {
    format!("the jail cannot start here ({why})")
}

// shortcut: the host launcher (host.rs) still names bwrap until fase 0, tarea 4 moves it.
pub(crate) fn bwrap_version(_bwrap: &Path) -> Result<(u32, u32, u32), String> {
    Err("bwrap exists only on Linux".into())
}

pub(crate) fn bind_abstract(_name: &str) -> Result<UnixListener, String> {
    Err("abstract unix sockets exist only on Linux".into())
}
