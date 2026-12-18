//! The person's desktop: the notifier, an image on the clipboard, the browser. Which program does
//! each is the system's (`linux.rs`: `notify-send`, `wl-paste` or `xclip`, `wl-copy`, `xclip` or `xsel`, `xdg-open`; `macos.rs`:
//! `osascript`, `open`, `pbcopy`).

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;

/// `NOTIFIER`: the desktop notifier, by its fixed path. `clipboard_png`: the program and arguments
/// that print the clipboard's PNG, or why there is none; `clipboard_bytes`: the PNG in what it
/// printed. `browser`: the program that opens an
/// address in the person's browser, when there is a desktop to open it on. `COPY`: the programs
/// that put their standard input on the clipboard, the first that works wins.
pub(crate) use os::{COPY, NOTIFIER, browser, clipboard_bytes, clipboard_png};
