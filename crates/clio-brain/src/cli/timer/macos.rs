//! macOS: no services timer yet (fase 2 of the macOS plan builds it with launchd): nothing is
//! written, and `clio services enable` says so.

use std::path::{Path, PathBuf};

use crate::cli::Res;

pub(crate) fn tool() -> Option<PathBuf> {
    None
}

pub(crate) fn enable_in(_home: &Path, _exe: &Path, _tool: Option<&Path>) -> Res<Vec<String>> {
    Err("the services timer does not exist on macOS yet: services run only with clio services run <name>".into())
}

pub(crate) fn disable_in(_home: &Path, _tool: Option<&Path>) -> Res<Vec<String>> {
    Ok(vec![
        "there is no services timer on macOS: services run only with clio services run <name>"
            .into(),
    ])
}

pub(crate) fn files_exist(_home: &Path) -> bool {
    false
}

pub(crate) fn on(_home: &Path, _tool: Option<&Path>) -> bool {
    false
}

pub(crate) fn ready(_tool: &Path) -> bool {
    false
}

pub(crate) fn restart(_tool: &Path) -> bool {
    false
}
