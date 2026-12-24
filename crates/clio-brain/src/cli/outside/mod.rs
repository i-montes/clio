//! Runs a command in the background where something outside it stops it past its time, so a run
//! that hangs never outlives its limit (services, rounds, away runs, the sealed vault's start),
//! and starts the vault's server where a service that started it does not take it down with it.
//! How is the system's (`linux.rs`: a transient user scope through `systemd-run`, or a service for a
//! turn, where `sudo` works; `macos.rs`: Clio's own guard, `guard.rs`).

use std::path::PathBuf;

pub mod guard;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;

pub(crate) use os::{
    MISSING, no_new_privileges, out_of_ours, out_of_service, run_apart, start_detached, start_turn,
};

/// The program that does it, if this machine has one. `CLIO_SYSTEMD_RUN` names the tests' double,
/// and only a debug build (what the tests run) reads it, as `CLIO_NOTIFY_SEND`: a release build
/// never lets the environment pick the program.
pub(crate) fn tool() -> Option<PathBuf> {
    tool_of(cfg!(debug_assertions), || {
        std::env::var_os("CLIO_SYSTEMD_RUN")
    })
}

fn tool_of(debug: bool, var: impl FnOnce() -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    debug
        .then(var)
        .flatten()
        .map(PathBuf::from)
        .or_else(os::tool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scopes_launcher_of_run_due_is_the_machines_in_a_release_build() {
        assert_eq!(
            tool_of(true, || Some("/tmp/double".into())),
            Some(PathBuf::from("/tmp/double"))
        );
        assert_eq!(tool_of(true, || None), os::tool());
        assert_eq!(
            tool_of(false, || panic!("a release build read CLIO_SYSTEMD_RUN")),
            os::tool()
        );
    }
}
