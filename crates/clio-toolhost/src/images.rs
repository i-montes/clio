//! The images Clio shows the person (S-101): `image_show` keeps a copy of a file she may read in
//! `<data>/images/`, and the page draws it under her answer, or in a document that names it
//! (`![…](image:<id>)`). An image's id is of its bytes: the same one shown again is one file.
//!
//! shortcut: the copies stay for good; when they add up, sweep the ones no chat nor document names.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::judge::one_line;
use crate::{DecisionOut, Request, Response, ToolHost, ops};

pub const MAX_CAPTION: usize = 200;
const ID: usize = 32;

const NOT_HERE: &str = "images are shown from the person's conversation";
const NO_VAULT: &str = "the vault could not filter the caption: nothing was kept";

/// `<data>/images`, beside another of Clio's folders or files in `<data>`.
pub fn beside(path: &Path) -> PathBuf {
    path.with_file_name("images")
}

fn keep(root: &Path, bytes: &[u8]) -> std::io::Result<String> {
    let hash = Sha256::digest(bytes);
    let id: String = hash
        .iter()
        .take(ID / 2)
        .map(|b| format!("{b:02x}"))
        .collect();
    let to = root.join(&id);
    if to.is_file() {
        return Ok(id);
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)?;
    // Whole or not at all: the page may ask for it at once.
    let part = root.join(format!("{id}.{}", std::process::id()));
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&part)?
        .write_all(bytes)?;
    fs::rename(&part, &to)?;
    Ok(id)
}

/// The image `id`, with its type, which its bytes say.
pub fn get(root: &Path, id: &str) -> Option<(&'static str, Vec<u8>)> {
    let ok = id.len() == ID && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let bytes = ok.then(|| fs::read(root.join(id)).ok())??;
    Some((ops::image_mime(&bytes)?, bytes))
}

impl ToolHost {
    pub(crate) fn image_op(
        &self,
        req: &Request,
        args: &Map<String, Value>,
        cancel: &dyn Fn() -> bool,
        queued: &dyn Fn(bool),
    ) -> Response {
        let no = |rule: &str, why: &str| {
            self.refuse(&req.id, rule, why.to_owned(), self.is_tainted(&req.session))
        };
        // As a document (S-99): only the person's conversation has a list of suggestions.
        let (Some(file), Some(h)) = (&self.suggestions, &self.host) else {
            return no("image/not-here", NOT_HERE);
        };
        let raw = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").trim();
        let Some(caption) = self.try_clean(raw("caption")) else {
            return no("image/vault", NO_VAULT);
        };
        // It neither closes the brackets it goes in nor hides them (`\`, a code mark).
        let caption = one_line(&caption).replace(['[', ']', '«', '»', '\\', '`'], "");
        if caption.is_empty() || caption.chars().count() > MAX_CAPTION {
            let why = format!("a caption is 1 to {MAX_CAPTION} characters");
            return no("image/limit", &why);
        }
        // What she may show is what she may read: the same rules, walls and limits.
        let read = Request {
            tool: "fs_read".into(),
            args: json!({ "path": raw("path"), "image": true }),
            ..req.clone()
        };
        let read = self.handle_call(read, cancel, queued);
        if !read.ok {
            return read;
        }
        let kept = ops::decode(&read.content)
            .ok_or_else(|| "it could not be read whole".to_owned())
            .and_then(|b| keep(&beside(file), &b).map_err(|e| e.to_string()));
        let id = match kept {
            Ok(id) => id,
            Err(why) => return no("image/kept", &format!("the image was not kept: {why}")),
        };
        if let Err(e) = h.log(
            &req.session,
            &req.tool,
            &format!("{id} «{caption}»"),
            false,
            "done",
            "image/kept",
            None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
        let content = if args.get("document").and_then(Value::as_bool) == Some(true) {
            format!(
                "kept. Write this where it goes in the document's text, on a line of its own: ![{caption}](image:{id})"
            )
        } else {
            format!(
                "image {id} · «{caption}»: the person sees it under your answer, by itself. Say in a line what it shows, with neither its id nor its path"
            )
        };
        Response {
            id: req.id.clone(),
            ok: true,
            content,
            data: Value::Null,
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: "image/kept".into(),
                reason: "an image for the person".into(),
            },
            tainted: self.is_tainted(&req.session),
            external: false,
        }
    }
}
