//! macOS: notices through `osascript` (the text an argument of a fixed script, never inside it:
//! `clio_toolhost::notify::show`), the browser with `open`. No clipboard image yet.

pub(crate) const NOTIFIER: &str = "/usr/bin/osascript";

pub(crate) fn clipboard_png() -> Result<(&'static str, &'static [&'static str]), String> {
    Err("an image from the clipboard does not work on macOS yet".into())
}

pub(crate) fn browser() -> Option<&'static str> {
    Some("/usr/bin/open")
}
