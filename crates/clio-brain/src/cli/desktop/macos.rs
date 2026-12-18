//! macOS: notices through `osascript` (the text an argument of a fixed script, never inside it:
//! `clio_toolhost::notify::show`), the browser with `open`. No clipboard image yet.

pub(crate) const NOTIFIER: &str = "/usr/bin/osascript";

/// Text to the clipboard: the system's `pbcopy`, by its fixed path.
pub(crate) const COPY: &[(&str, &[&str])] = &[("/usr/bin/pbcopy", &[])];

/// AppleScript prints the clipboard's PNG as `«data PNGf<hex>»` (and fails, -1700, when it has
/// none): `clipboard_bytes` turns that back into the PNG.
pub(crate) fn clipboard_png() -> Result<(&'static str, &'static [&'static str]), String> {
    Ok((
        "/usr/bin/osascript",
        &["-e", "the clipboard as «class PNGf»"],
    ))
}

/// The PNG in what `osascript` printed; anything else is nothing (no image on the clipboard).
pub(crate) fn clipboard_bytes(out: Vec<u8>) -> Vec<u8> {
    let text = String::from_utf8_lossy(&out);
    let Some(hex) = text
        .trim()
        .strip_prefix("«data PNGf")
        .and_then(|h| h.strip_suffix('»'))
    else {
        return Vec::new();
    };
    if !hex.len().is_multiple_of(2) || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Vec::new();
    }
    (0..hex.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect()
}

pub(crate) fn browser() -> Option<&'static str> {
    Some("/usr/bin/open")
}

#[cfg(test)]
mod tests {
    use super::*;

    // What `osascript` prints for the clipboard's PNG comes back as its bytes; whatever else it
    // prints (an error, text, odd hex) is no image.
    #[test]
    fn the_clipboards_png_comes_back_from_applescripts_text() {
        let png = b"\x89PNG\r\n\x1a\n\x00\xff";
        let hex: String = png.iter().map(|b| format!("{b:02X}")).collect();
        assert_eq!(
            clipboard_bytes(format!("«data PNGf{hex}»\n").into_bytes()),
            png
        );
        for bad in [
            "",
            "texto",
            "«data PNGf89504»",
            "«data PNGfZZ»",
            "«data TIFF4D4D»",
            "execution error: Can’t make some data into the expected type. (-1700)",
        ] {
            assert!(clipboard_bytes(bad.as_bytes().to_vec()).is_empty(), "{bad}");
        }
    }
}
