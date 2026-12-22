//! The tailnet's fallback on macOS: none, the page keeps its socket alone.
// shortcut: no `/proc` here, so no fallback; read who opened a connection (`lsof`,
// `proc_pidinfo`) if macOS's Tailscale also refuses the socket.

use std::net::SocketAddr;

pub(super) fn opener(_: SocketAddr, _: SocketAddr) -> Option<u32> {
    None
}

pub(super) fn tailscaled() -> Result<u32, String> {
    Err(crate::tr!(
        "el respaldo existe solo en Linux",
        "the fallback exists on Linux only"
    ))
}
