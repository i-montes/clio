//! Puts the page of `clio web` (`web/dist`, the output of `npm run build` in `web/`, committed)
//! into the binary as a table of `include_bytes!`, so building Clio needs no Node. Without
//! `web/dist` the table is empty and the server says the page was not built. The browser extension
//! (`apps/extension`), which the page hands over, goes in the same way.

use std::path::{Path, PathBuf};

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        if path.is_dir() {
            walk(root, &path, out);
        } else if let (Some(rel), Some(abs)) = (
            path.strip_prefix(root).ok().and_then(Path::to_str),
            path.to_str(),
        ) {
            out.push((rel.to_owned(), abs.to_owned()));
        }
    }
}

/// The files under `dir`, as `static NAME: &[(path, bytes)]` in `OUT_DIR/out`.
fn table(dir: &Path, name: &str, out: &str, take: fn(&str) -> bool) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files = Vec::new();
    walk(dir, dir, &mut files);
    files.retain(|(rel, _)| take(rel));
    files.sort();
    let mut table = format!("pub(crate) static {name}: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in files {
        table.push_str(&format!("    ({rel:?}, include_bytes!({abs:?})),\n"));
    }
    table.push_str("];\n");
    let to = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(to.join(out), table).expect("OUT_DIR is writable");
}

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let root = Path::new(&manifest).join("../..");
    println!("cargo:rerun-if-changed=build.rs");
    table(&root.join("web/dist"), "ASSETS", "web_assets.rs", |_| true);
    let mine = |rel: &str| !rel.starts_with("test/") && !rel.ends_with(".md");
    table(
        &root.join("apps/extension"),
        "EXTENSION",
        "extension.rs",
        mine,
    );
}
