//! Linux: `notify-send` (libnotify), `wl-paste` on Wayland or else `xclip`, and `xdg-open` in a
//! desktop session.

pub(crate) const NOTIFIER: &str = "/usr/bin/notify-send";

pub(crate) fn clipboard_png() -> Result<(&'static str, &'static [&'static str]), String> {
    Ok(if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        ("wl-paste", &["--no-newline", "--type", "image/png"])
    } else {
        (
            "xclip",
            &["-selection", "clipboard", "-target", "image/png", "-out"],
        )
    })
}

/// What the clipboard program printed is the PNG itself.
pub(crate) fn clipboard_bytes(out: Vec<u8>) -> Vec<u8> {
    out
}

/// `xdg-open`, in a desktop session (`DISPLAY`, `WAYLAND_DISPLAY`) that has it on the `PATH`.
pub(crate) fn browser() -> Option<&'static str> {
    let desktop =
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
    (desktop
        && std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("xdg-open").is_file())))
    .then_some("xdg-open")
}
