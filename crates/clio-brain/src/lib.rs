//! The brain: control layer, verification and model catalog. No I/O: time comes from a `Clock`.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod agent;
pub mod connector;
pub mod control;
pub mod memory_daemon;
pub mod memory_judge;
pub mod memory_link;
pub mod memory_port;
pub mod models;
pub mod opinions;
pub mod pi;
pub mod primordial;
pub mod sleep_merger;
pub mod spend;
/// Which project a folder is: the memory library's own detection (one for Clio and clio-memory).
pub use clio_memory::agent::project;
pub mod vault_link;
pub mod verify;
