//! macOS: nothing stops a run from outside yet (fase 2 of the macOS plan), so what needs it does
//! not run, and says why.

use std::path::{Path, PathBuf};

use crate::cli::Res;

/// What is said when there is none.
pub(crate) const MISSING: &str = "nothing on macOS stops a run from outside past its time yet";

pub(super) fn tool() -> Option<PathBuf> {
    None
}

pub(crate) fn start_detached(
    _tool: &Path,
    _stop_after: Option<u64>,
    _exe: &Path,
    _args: &[&str],
) -> Res<()> {
    Err(MISSING.into())
}
