//! macOS: no jail for Pi yet (fase 1 of the macOS plan builds it with Seatbelt). `SUPPORTED` is
//! false, so `prepare` never builds a `PiJail` here: Pi runs without one, and the claude connector
//! does not start.

use super::{Launch, PiJail};

pub(super) const SUPPORTED: bool = false;

pub(super) const NEEDS: &str = "the Pi jail does not exist on macOS yet";

// shortcut: no PiJail is ever built here (SUPPORTED is false); fase 1 writes the Seatbelt profile.
pub(super) fn args(_j: &PiJail, _l: &Launch) -> Vec<String> {
    Vec::new()
}

pub(super) fn abstract_listener() -> Option<(String, std::os::unix::net::UnixListener)> {
    None
}

/// There are no abstract unix sockets here.
pub(crate) fn abstract_reachable(_: &str) -> bool {
    false
}
