//! The page's files, inside the binary: `build.rs` makes a table of `web/dist` (committed, so
//! `cargo build` needs no Node). Only the table is served, never a file of the disk.

include!(concat!(env!("OUT_DIR"), "/web_assets.rs"));

/// What a binary built without `web/dist` answers.
pub(crate) const NOT_BUILT: &str = "<!doctype html><meta charset=utf-8><title>Clio</title><p>This clio was built without its page (web/dist): run <code>npm ci &amp;&amp; npm run build</code> in <code>web/</code> and build clio again.</p>";

/// A file of the table by its path (`assets/x.js`).
pub(crate) fn find(path: &str) -> Option<&'static [u8]> {
    ASSETS.iter().find(|(p, _)| *p == path).map(|(_, b)| *b)
}

pub(crate) fn mime(path: &str) -> &'static str {
    match path.rsplit_once('.').map_or("", |(_, e)| e) {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Vite names what is under `assets/` by its content, so it never changes under its name; the
/// rest (`index.html`, the service worker, the manifest) is asked again each time.
pub(crate) fn cache(path: &str) -> &'static str {
    if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}
