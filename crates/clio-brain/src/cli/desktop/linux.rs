//! Linux: `notify-send` (libnotify), `wl-paste` on Wayland or else `xclip`, and `xdg-open` in a
//! desktop session.

pub(crate) const NOTIFIER: &str = "/usr/bin/notify-send";

/// Text to the clipboard, from the `PATH`: Wayland's `wl-copy` (it fails without a Wayland
/// session), then X11's `xclip` or `xsel`.
pub(crate) const COPY: &[(&str, &[&str])] = &[
    ("wl-copy", &[]),
    ("xclip", &["-selection", "clipboard"]),
    ("xsel", &["-b"]),
];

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

/// The system's `xdg-open` (`/usr/bin`, else `/bin`; never one the `PATH` finds first, which
/// would be handed the address with `clio web`'s code), in a desktop session (`DISPLAY`,
/// `WAYLAND_DISPLAY`).
pub(crate) fn browser() -> Option<&'static str> {
    let desktop =
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
    ["/usr/bin/xdg-open", "/bin/xdg-open"]
        .into_iter()
        .find(|p| desktop && std::path::Path::new(p).is_file())
}
