//! macOS: the broker is not signalled yet.

use std::path::Path;

/// shortcut: no `/proc` to check the pid against, so nothing is signalled; the broker sees its
/// record gone within 30 s and ends. Upgrade if Clio's ssh agent runs on macOS.
pub(super) fn signal(_pid: u32, _dir: &Path) -> bool {
    false
}
