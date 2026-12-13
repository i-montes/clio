//! macOS: no host launcher yet (fase 1 of the macOS plan builds it with Seatbelt): `with` and
//! `detect` refuse, so no job runs, never unmasked.

use std::path::PathBuf;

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

/// No watch can be made here, so a job with walls is not started.
pub(super) struct Watch {
    pub(super) fired: std::cell::Cell<bool>,
}

impl Watch {
    pub(super) fn new(paths: &[PathBuf]) -> Result<Option<Self>, String> {
        let _ = paths;
        Err("the files it is kept from can only be watched on Linux, so it was not started".into())
    }

    pub(super) fn fired(&self) -> bool {
        self.fired.get()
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
