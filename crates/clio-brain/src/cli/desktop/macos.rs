//! macOS: the browser opens with `open`. No notifier and no clipboard image yet (fase 3 of the
//! macOS plan): the notifier's path does not exist here, so `doctor` says so and nothing is shown.

pub(crate) const NOTIFIER: &str = "/usr/bin/notify-send";

pub(crate) fn clipboard_png() -> Result<(&'static str, &'static [&'static str]), String> {
    Err("an image from the clipboard does not work on macOS yet".into())
}

pub(crate) fn browser() -> Option<&'static str> {
    Some("/usr/bin/open")
}
