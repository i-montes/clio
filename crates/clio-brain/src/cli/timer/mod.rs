//! The services timer: what runs `clio services run-due` every minute as the person, set up by
//! their own clio, never the model. How is the system's (`linux.rs`: a systemd user timer); when,
//! and the person's choice of off, are `services.rs`'s.

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;

/// `tool()`: the system's scheduler program, if this machine has one (under `CLIO_TEST_SYSTEM`,
/// the tests' double). `enable_in` / `disable_in`: set the timer up or take it away (`None`:
/// the files only). `files_exist`, `on`: whether it is there, and running. `ready`: whether the
/// scheduler answers. `restart`: after the binary it runs was replaced.
pub(crate) use os::{disable_in, enable_in, files_exist, on, ready, restart, tool};
