//! What the person sends with a message from the page (S-88): each file goes up in pieces, as JSON
//! under the page's own limit and guards, and is kept whole in `~/Adjuntos`, a folder of theirs
//! that Clio's tools read (Clio's data folder is closed to them). The message names each one on a
//! line of its own, `[File: <path>]`, and the model also sees the images (`images`).
//!
//! The folder's name leaves `clio` out: a command that names Clio is held to her own rules.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use clio_brain::pi::rpc::Image;
use serde_json::{Value, json};

use super::super::home::Dirs;
use super::super::tui::{IMAGE_MAX, base64};
use super::super::{Res, io_err, mkdir_private, words};

/// The largest file, and the most a message carries.
const MAX_FILE: u64 = 25 << 20;
pub(crate) const MAX_FILES: usize = 10;
/// The images one message shows the model add up to this at most; the others it has by their path.
const IMAGES_MAX: usize = 15 << 20;
/// An upload left half way is swept after this.
const STALE: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_NAME: usize = 120;

type Out = (u16, Value);

fn err(status: u16, why: &str) -> Out {
    (status, json!({ "error": why }))
}

fn folder(home: &Path) -> PathBuf {
    home.join("Adjuntos")
}

/// A file's name as it is kept: its last component, with nothing that hides text, breaks the
/// message's line or makes it a hidden file or an option, and cut with its extension whole.
fn clean_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let ok: String = last
        .chars()
        .filter(|c| !c.is_control() && !clio_brain::pi::text::is_deceptive(*c))
        .map(|c| if matches!(c, '[' | ']') { '_' } else { c })
        .collect();
    let ok = ok.trim().trim_start_matches(['.', '-', ' ']);
    let (stem, ext) = parts(ok);
    let ext = if ext.len() > 16 { "" } else { ext };
    let mut end = stem.len().min(MAX_NAME - ext.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let stem = stem[..end].trim_end();
    format!("{}{ext}", if stem.is_empty() { "archivo" } else { stem })
}

/// `foto.png` as `foto` and `.png`.
fn parts(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

/// The file `name` of the folder, if it is one there and no link out of it.
fn find(home: &Path, name: &str) -> Option<PathBuf> {
    let p = folder(home).join(name);
    (!name.is_empty()
        && !name.contains('/')
        && name != ".."
        && fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()))
    .then_some(p)
}

/// Standard base64, padded, and nothing else.
pub(super) fn decode(text: &str) -> Option<Vec<u8>> {
    let b = text.as_bytes();
    if !b.len().is_multiple_of(4) {
        return None;
    }
    let pad = b.iter().rev().take_while(|c| **c == b'=').count();
    if pad > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4 * 3);
    for chunk in b[..b.len() - pad].chunks(4) {
        let mut n = 0u32;
        for c in chunk {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            n = n << 6 | u32::from(v);
        }
        n <<= 6 * (4 - chunk.len());
        out.extend_from_slice(&n.to_be_bytes()[1..chunk.len()]);
    }
    Some(out)
}

/// `POST …/files {upload, name, size, offset, data}`: a piece of a file, in base64, at `offset` of
/// upload `upload` (a client id). The last one answers the `name` it was kept with. A piece sent
/// again is written again in its place.
pub(crate) fn put(d: &Dirs, upload: &str, body: &Value) -> Out {
    let (Some(name), Some(size), Some(at), Some(data)) = (
        body["name"].as_str(),
        body["size"].as_u64(),
        body["offset"].as_u64(),
        body["data"].as_str().and_then(decode),
    ) else {
        return err(400, "upload, name, size, offset and data (base64)");
    };
    if size > MAX_FILE {
        return err(
            413,
            &crate::tr!(
                "el archivo pasa de {} MB",
                "the file is over {} MB",
                MAX_FILE >> 20
            ),
        );
    }
    let end = at.saturating_add(data.len() as u64);
    if end > size || (data.is_empty() && size > 0) {
        return err(400, "offset, size: the piece does not fit");
    }
    match piece(d, upload, at, &data) {
        Ok(true) if end < size => (200, json!({ "name": null })),
        Ok(true) => match keep(d, upload, name) {
            Ok(n) => (200, json!({ "name": n })),
            Err(e) => err(500, &e),
        },
        Ok(false) => err(
            409,
            words::pick(
                "la subida se cortó: envía el archivo otra vez",
                "the upload was cut: send the file again",
            ),
        ),
        Err(e) => err(500, &e),
    }
}

fn uploads(d: &Dirs) -> PathBuf {
    d.data.join("web/uploads")
}

/// Writes a piece where it goes. `false`: what comes before it is not there.
fn piece(d: &Dirs, upload: &str, at: u64, data: &[u8]) -> Res<bool> {
    let dir = uploads(d);
    mkdir_private(&dir)?;
    if at == 0 {
        sweep(&dir);
    }
    let p = dir.join(upload);
    let e = |e: &std::io::Error| io_err(&p, e);
    let opened = fs::OpenOptions::new()
        .append(true)
        .create(at == 0)
        .mode(0o600)
        .open(&p);
    let mut f = match opened {
        Ok(f) => f,
        Err(x) if x.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(x) => return Err(e(&x)),
    };
    if f.metadata().map_err(|x| e(&x))?.len() < at {
        return Ok(false);
    }
    f.set_len(at).map_err(|x| e(&x))?;
    f.write_all(data).map_err(|x| e(&x))?;
    Ok(true)
}

fn sweep(dir: &Path) {
    for f in fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = f
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| SystemTime::now().duration_since(t).is_ok_and(|a| a > STALE));
        if old {
            let _ = fs::remove_file(f.path());
        }
    }
}

/// The whole upload, copied to the folder under a name free there: nothing is written over.
fn keep(d: &Dirs, upload: &str, name: &str) -> Res<String> {
    let dir = folder(&d.home);
    if !dir.is_dir() {
        mkdir_private(&dir)?;
    }
    let part = uploads(d).join(upload);
    let name = clean_name(name);
    let (stem, ext) = parts(&name);
    for n in 1..10_000 {
        let name = if n == 1 {
            name.clone()
        } else {
            format!("{stem}-{n}{ext}")
        };
        let to = dir.join(&name);
        let mut out = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&to)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_err(&to, &e)),
        };
        let copied = fs::File::open(&part).and_then(|mut i| std::io::copy(&mut i, &mut out));
        if let Err(e) = copied {
            let _ = fs::remove_file(&to);
            return Err(io_err(&to, &e));
        }
        let _ = fs::remove_file(&part);
        return Ok(name);
    }
    Err(format!("{}: no free name", dir.display()))
}

/// The person's message `text` with the files it carries, each on its line. `Err`: one is not in
/// the folder.
pub(crate) fn with_files(d: &Dirs, text: &str, names: &[&str]) -> Result<String, String> {
    let mut out = vec![];
    for n in names {
        let p = find(&d.home, n).ok_or_else(|| (*n).to_owned())?;
        out.push(format!("[File: {}]", p.display()));
    }
    let files = out.join("\n");
    Ok(match (text.is_empty(), files.is_empty()) {
        (_, true) => text.to_owned(),
        (true, _) => files,
        _ => format!("{text}\n\n{files}"),
    })
}

/// An image the model can see, by its bytes and no larger than it takes.
fn image(p: &Path) -> Option<(&'static str, Vec<u8>)> {
    let mut b = Vec::new();
    fs::File::open(p)
        .ok()?
        .take(IMAGE_MAX as u64 + 1)
        .read_to_end(&mut b)
        .ok()?;
    let mime = clio_toolhost::image_mime(&b)?;
    (b.len() <= IMAGE_MAX).then_some((mime, b))
}

/// The images among the files the person's message names, for the model to see. Only the folder's
/// own files, so no other text can show it anything else.
pub(crate) fn images(home: &Path, text: &str) -> Vec<Image> {
    let dir = folder(home);
    let mut total = 0;
    text.lines()
        .filter_map(|l| l.strip_prefix("[File: ")?.strip_suffix(']'))
        .filter_map(|p| find(home, Path::new(p).strip_prefix(&dir).ok()?.to_str()?))
        .take(MAX_FILES)
        .filter_map(|p| image(&p))
        .filter(|(_, b)| {
            total += b.len();
            total <= IMAGES_MAX
        })
        .map(|(mime, b)| Image {
            mime,
            data: base64(&b),
        })
        .collect()
}

/// `GET …/file?name=<name>`: an image of the folder, for the page to draw it in the message.
pub(crate) fn show(d: &Dirs, name: Option<&str>) -> Out {
    match name
        .and_then(unescape)
        .and_then(|n| image(&find(&d.home, &n)?))
    {
        Some((mime, b)) => (200, json!({ "mime": mime, "data": base64(&b) })),
        None => err(404, words::pick("no existe", "not found")),
    }
}

/// A query's value, as `encodeURIComponent` wrote it.
fn unescape(v: &str) -> Option<String> {
    let mut out = vec![];
    let mut it = v.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let hex = [it.next()?, it.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn base64_goes_and_comes_back_and_nothing_else_is_taken() {
        for n in 0..70usize {
            let b: Vec<u8> = (0..n).map(|i| (i * 37 + 200) as u8).collect();
            assert_eq!(decode(&base64(&b)).unwrap(), b);
        }
        for bad in ["a", "ab=c", "====", "ab c", "ab\n=", "a==="] {
            let _ = decode(bad).map(|b| assert!(b.is_empty(), "{bad}: {b:?}"));
        }
        assert_eq!(decode("ab-_"), None);
    }

    #[test]
    fn a_files_name_is_only_a_name() {
        for (from, to) in [
            ("foto de hoy.PNG", "foto de hoy.PNG"),
            ("../../.ssh/config", "config"),
            ("C:\\x\\informe.pdf", "informe.pdf"),
            (".bashrc", "bashrc"),
            ("-rf", "rf"),
            (
                "a]\n[File: b.png",
                "a_[File: b.png".replace('[', "_").as_str(),
            ),
            ("a\u{202e}gnp.exe", "agnp.exe"),
            ("", "archivo"),
            ("..", "archivo"),
        ] {
            assert_eq!(clean_name(from), to, "{from:?}");
        }
        let long = clean_name(&format!("{}.pdf", "ñ".repeat(200)));
        assert!(long.len() <= MAX_NAME && long.ends_with("ñ.pdf"), "{long}");
    }

    // Only a file of the folder is shown to the model: no path out of it, no link, no other type.
    #[test]
    fn the_model_sees_only_the_folders_images() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path();
        let dir = folder(home);
        fs::create_dir_all(&dir).unwrap();
        let png = b"\x89PNG\r\n\x1a\nx";
        fs::write(dir.join("a.png"), png).unwrap();
        fs::write(dir.join("b.png"), "text").unwrap();
        fs::write(home.join("out.png"), png).unwrap();
        std::os::unix::fs::symlink(home.join("out.png"), dir.join("l.png")).unwrap();
        let mut big = png.to_vec();
        big.resize(IMAGE_MAX + 1, 0);
        fs::write(dir.join("big.png"), big).unwrap();
        let line = |p: &Path| format!("[File: {}]", p.display());
        let text = [
            "mira".to_owned(),
            line(&dir.join("a.png")),
            line(&dir.join("b.png")),
            line(&dir.join("l.png")),
            line(&dir.join("big.png")),
            line(&dir.join("../out.png")),
            line(&home.join("out.png")),
        ]
        .join("\n");
        let got = images(home, &text);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(
            (got[0].mime, got[0].data.clone()),
            ("image/png", base64(png))
        );
    }
}
