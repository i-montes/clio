//! Artifacts (S-99): the documents Clio writes for the person, kept in `<data>/artifacts/<id>/`,
//! beside the tasks and the channels. `doc.json` has the title, the versions and the comments; the
//! text of version `n` is `v<n>.md`. Every change runs under one lock, and each file is written
//! whole (`write_private`).
//!
//! Each has an author, a conversation of its own (`Doc::talk`, a hidden channel): any other one hands
//! it the work with `doc_start` and goes on, and the person's comments go to it.
//!
//! Two write here: Clio through her tools (`doc_write`, `doc_edit`, `doc_reply`) and the person on
//! the page. Neither writes over the other: an edit names the words it replaces, as they are now,
//! and the person's save names the text it was made from (`rev`).

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::channels;
use crate::host::now_ms;
use crate::judge::one_line;
use crate::{DecisionOut, Request, Response, ToolHost};

pub const MAX_TITLE: usize = 120;
/// A document's text, in bytes.
pub const MAX_BODY: usize = 128 << 10;
pub const MAX_COMMENT: usize = 4000;
/// The words of the document a comment points at.
pub const MAX_QUOTE: usize = 2000;
pub const MAX_COMMENTS: usize = 200;
/// Versions kept: the oldest go first.
pub const MAX_VERSIONS: usize = 50;
pub const MAX_DOCS: usize = 500;
const MAX_EDITS: usize = 50;
/// Changes proposed and not settled yet.
pub const MAX_SUGGESTIONS: usize = 100;
/// What an author is asked, in characters.
pub const MAX_BRIEF: usize = 8000;
/// The person's saves closer than this are one version: they write, stop and write again.
const SAME_SITTING_MS: i64 = 10 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Who {
    Clio,
    Person,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub n: u32,
    pub by: Who,
    pub at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub by: Who,
    pub text: String,
    pub at_ms: i64,
}

/// What the person pointed at and said of it; Clio's answers under it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: u32,
    /// The words it is on, as the page shows them; empty: the whole document.
    pub quote: String,
    /// Which of the places that say `quote`, from 0.
    #[serde(default)]
    pub nth: u32,
    pub text: String,
    pub at_ms: i64,
    #[serde(default)]
    pub replies: Vec<Reply>,
    #[serde(default)]
    pub done: bool,
}

/// A change proposed and not made: `new` where the text says `old`, as an edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    pub id: u32,
    pub by: Who,
    pub old: String,
    pub new: String,
    pub at_ms: i64,
}

impl Suggestion {
    /// `text` no longer says `old` once: it can only be dropped.
    pub fn gone(&self, text: &str) -> bool {
        text.matches(&self.old).count() != 1
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Doc {
    pub id: String,
    pub title: String,
    /// The channel it was asked for in.
    pub channel: String,
    /// Its author's conversation, by its channel's key (`channels::open_doc`): where the person's
    /// comments go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub talk: Option<String>,
    /// What its author was first asked, to ask it again if the text never came.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub brief: String,
    /// Goes up with every save of the text, also those that make no new version.
    pub rev: u32,
    pub versions: Vec<Version>,
    #[serde(default)]
    pub comments: Vec<Comment>,
    /// The number of the last comment: one that was deleted leaves its own to no other.
    #[serde(default)]
    pub last_comment: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<Suggestion>,
    #[serde(default)]
    pub last_suggestion: u32,
    /// Clio wrote some of it in a conversation that had read outside text: another that reads it
    /// takes it as such.
    #[serde(default)]
    pub outside: bool,
    pub made_ms: i64,
}

impl Doc {
    /// Its author has not written it yet.
    pub fn writing(&self) -> bool {
        self.versions.is_empty()
    }

    pub fn version(&self) -> u32 {
        self.versions.last().map_or(0, |v| v.n)
    }

    pub fn at_ms(&self) -> i64 {
        self.versions.last().map_or(self.made_ms, |v| v.at_ms)
    }

    pub fn open_comments(&self) -> usize {
        self.comments.iter().filter(|c| !c.done).count()
    }
}

/// `<data>/artifacts`, for `path` a file or folder of `<data>`.
pub fn beside(path: &Path) -> PathBuf {
    path.with_file_name("artifacts")
}

/// The id `title` gives: its words in `a-z0-9-`, for Clio to name it by.
fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.to_lowercase().chars() {
        let c = match c {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 48 {
            break;
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() { "documento" } else { out }.to_owned()
}

/// Whether `id` may name a folder of the store.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('-')
        && (id.bytes()).all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn check_title(title: &str) -> Result<String, String> {
    // `«»` are what a message to Clio puts it between: it cannot close them.
    let title = crate::sanitize::sanitize(title).replace(['«', '»'], "\"");
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() || title.chars().count() > MAX_TITLE {
        return Err(format!("a title is 1 to {MAX_TITLE} characters"));
    }
    Ok(title)
}

fn check_body(body: &str) -> Result<(), String> {
    if body.trim().is_empty() {
        return Err("the document would be empty".into());
    }
    if body.len() > MAX_BODY {
        return Err(format!("a document is up to {} KB", MAX_BODY >> 10));
    }
    Ok(())
}

fn lock(root: &Path) -> Result<fs::File, String> {
    let e = |x: std::io::Error| format!("artifacts: {x}");
    crate::host::private_dir(root).map_err(e)?;
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(root.join(".lock"))
        .map_err(e)?;
    rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|x| format!("artifacts: {x}"))?;
    Ok(f)
}

fn text_file(root: &Path, id: &str, n: u32) -> PathBuf {
    root.join(id).join(format!("v{n}.md"))
}

fn save(root: &Path, doc: &Doc) -> Result<(), String> {
    let text = serde_json::to_string_pretty(doc).map_err(|x| format!("artifacts: {x}"))?;
    crate::pending::write_private(&root.join(&doc.id).join("doc.json"), &text)
}

pub fn get(root: &Path, id: &str) -> Option<Doc> {
    if !valid_id(id) {
        return None;
    }
    let text = fs::read_to_string(root.join(id).join("doc.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn missing(id: &str) -> String {
    format!("there is no document «{id}»: doc_read with no id lists them")
}

/// The text of version `n` of `id`, while it is kept.
pub fn body(root: &Path, id: &str, n: u32) -> Option<String> {
    valid_id(id)
        .then(|| fs::read_to_string(text_file(root, id, n)).ok())
        .flatten()
}

/// Every document, the last changed first.
pub fn list(root: &Path) -> Vec<Doc> {
    let mut all: Vec<Doc> = (fs::read_dir(root).into_iter().flatten().flatten())
        .filter_map(|e| get(root, e.file_name().to_str()?))
        .collect();
    all.sort_by_key(|d| std::cmp::Reverse(d.at_ms()));
    all
}

pub fn create(
    root: &Path,
    title: &str,
    text: &str,
    channel: &str,
    outside: bool,
    now: i64,
) -> Result<Doc, String> {
    check_body(text)?;
    make(root, title, Some(text), (channel, ""), outside, now)
}

/// A document with no text yet, for its author to write from `brief`.
pub fn start(
    root: &Path,
    title: &str,
    (channel, brief): (&str, &str),
    outside: bool,
    now: i64,
) -> Result<Doc, String> {
    make(root, title, None, (channel, brief), outside, now)
}

fn make(
    root: &Path,
    title: &str,
    text: Option<&str>,
    (channel, brief): (&str, &str),
    outside: bool,
    now: i64,
) -> Result<Doc, String> {
    let title = check_title(title)?;
    let _lock = lock(root)?;
    if list(root).len() >= MAX_DOCS {
        return Err(format!(
            "there are {MAX_DOCS} documents: the person deletes some first"
        ));
    }
    let base = slug(&title);
    let id = (1..)
        .map(|n| match n {
            1 => base.clone(),
            n => format!("{base}-{n}"),
        })
        .find(|id| !root.join(id).exists())
        .unwrap_or(base);
    let mut doc = Doc {
        id,
        title,
        channel: channel.to_owned(),
        talk: None,
        brief: brief.to_owned(),
        rev: 0,
        versions: vec![],
        comments: vec![],
        last_comment: 0,
        suggestions: vec![],
        last_suggestion: 0,
        outside,
        made_ms: now,
    };
    if let Some(text) = text {
        put(root, &mut doc, text, (Who::Clio, false), now)?;
    }
    save(root, &doc)?;
    Ok(doc)
}

/// The author writes document `id` whole: its first text, or another in its place.
pub fn write(
    root: &Path,
    id: &str,
    title: &str,
    text: &str,
    outside: bool,
    now: i64,
) -> Result<Doc, String> {
    let title = check_title(title)?;
    change(root, id, |doc| {
        doc.title = title;
        doc.outside |= outside;
        put(root, doc, text, (Who::Clio, false), now)
    })
    .map(|(doc, ())| doc)
}

/// The channel of the author of `id`, made when it has none.
pub fn talk(root: &Path, id: &str, now: i64) -> Result<(Doc, String), String> {
    let all = channels::beside(root);
    change(root, id, |doc| {
        if let Some(k) = (doc.talk.clone()).filter(|k| channels::get(&all, k).is_some()) {
            return Ok(k);
        }
        let k = channels::open_doc(&all, id, now)?;
        doc.talk = Some(k.clone());
        Ok(k)
    })
}

/// Document `id`, changed by `f` under the lock and written back when `f` succeeds.
fn change<T>(
    root: &Path,
    id: &str,
    f: impl FnOnce(&mut Doc) -> Result<T, String>,
) -> Result<(Doc, T), String> {
    let _lock = lock(root)?;
    let mut doc = get(root, id).ok_or_else(|| missing(id))?;
    let out = f(&mut doc)?;
    save(root, &doc)?;
    Ok((doc, out))
}

/// `text` as what `doc` says now, by `by`: a new version, or, with `join`, the last one again when
/// it is theirs too, of this same sitting, and no comment came after it.
fn put(
    root: &Path,
    doc: &mut Doc,
    text: &str,
    (by, join): (Who, bool),
    now: i64,
) -> Result<(), String> {
    check_body(text)?;
    let last = doc.versions.last();
    let same = last.is_some_and(|v| {
        join && v.by == by
            && now - v.at_ms < SAME_SITTING_MS
            && doc.comments.iter().all(|c| c.at_ms < v.at_ms)
    });
    let n = last.map_or(0, |v| v.n) + u32::from(!same);
    crate::pending::write_private(&text_file(root, &doc.id, n), text)?;
    if same {
        doc.versions.pop();
    }
    doc.versions.push(Version { n, by, at_ms: now });
    doc.rev += 1;
    // One that the text says now is done.
    (doc.suggestions)
        .retain(|s| s.new.is_empty() || text.contains(&s.old) || !text.contains(&s.new));
    while doc.versions.len() > MAX_VERSIONS {
        let old = doc.versions.remove(0);
        let _ = fs::remove_file(text_file(root, &doc.id, old.n));
    }
    Ok(())
}

/// One change of an edit: `old`, which the text says exactly once, becomes `new`.
pub struct Edit<'a> {
    pub old: &'a str,
    pub new: &'a str,
}

/// `text` with all of `edits`, in order, or why one does not go in.
fn apply(mut text: String, edits: &[Edit]) -> Result<String, String> {
    for (i, e) in edits.iter().enumerate() {
        let n = i + 1;
        match text.matches(e.old).count() {
            _ if e.old.is_empty() => return Err(format!("edit {n}: `old` is empty")),
            1 => text = text.replacen(e.old, e.new, 1),
            0 => {
                return Err(format!(
                    "edit {n}: the document does not say that `old`. The person may have changed it: read it again with doc_read. Nothing was changed"
                ));
            }
            m => {
                return Err(format!(
                    "edit {n}: the document says that `old` {m} times: give more of the text around it. Nothing was changed"
                ));
            }
        }
    }
    Ok(text)
}

const NO_TEXT: &str = "it has no text yet: its author is writing it";

fn now_says(root: &Path, doc: &Doc) -> Result<String, String> {
    if doc.writing() {
        return Err(NO_TEXT.into());
    }
    body(root, &doc.id, doc.version()).ok_or_else(|| "its text cannot be read".into())
}

fn propose(doc: &mut Doc, by: Who, old: &str, new: String, now: i64) -> Result<(), String> {
    if doc.suggestions.len() >= MAX_SUGGESTIONS {
        return Err(format!(
            "{MAX_SUGGESTIONS} suggestions wait: settle some first"
        ));
    }
    doc.last_suggestion += 1;
    doc.suggestions.push(Suggestion {
        id: doc.last_suggestion,
        by,
        old: old.to_owned(),
        new,
        at_ms: now,
    });
    Ok(())
}

/// Clio proposes `edits`, each over the text as it is: nothing in it changes.
pub fn suggest(
    root: &Path,
    id: &str,
    edits: &[Edit],
    outside: bool,
    now: i64,
) -> Result<Doc, String> {
    change(root, id, |doc| {
        let text = now_says(root, doc)?;
        for (n, e) in edits.iter().enumerate() {
            apply(text.clone(), std::slice::from_ref(e))
                .map_err(|why| why.replacen("edit 1", &format!("edit {}", n + 1), 1))?;
            propose(doc, Who::Clio, e.old, e.new.to_owned(), now)?;
        }
        doc.outside |= outside;
        Ok(())
    })
    .map(|(doc, ())| doc)
}

/// What the person proposes now, over the text of `rev`: these in place of theirs of before, but
/// for those the text no longer has a place for. One that is as it was keeps its number.
pub fn suggest_person(
    root: &Path,
    id: &str,
    edits: &[Edit],
    rev: u32,
    now: i64,
) -> Result<Doc, String> {
    change(root, id, |doc| {
        if doc.rev != rev {
            return Err(STALE.into());
        }
        let text = now_says(root, doc)?;
        let (theirs, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut doc.suggestions)
            .into_iter()
            .partition(|s| s.by == Who::Person && !s.gone(&text));
        doc.suggestions = rest;
        let mut size = 0;
        for e in edits {
            apply(text.clone(), std::slice::from_ref(e))?;
            let new = crate::sanitize::sanitize(e.new);
            size += e.old.len() + new.len();
            match theirs.iter().find(|s| s.old == e.old && s.new == new) {
                Some(s) => doc.suggestions.push(s.clone()),
                None => propose(doc, Who::Person, e.old, new, now)?,
            }
        }
        if size > 4 * MAX_BODY {
            return Err(format!("a document is up to {} KB", MAX_BODY >> 10));
        }
        doc.suggestions.sort_by_key(|s| s.id);
        Ok(())
    })
    .map(|(doc, ())| doc)
}

/// Suggestions of `id` made in the text (`accept`) and dropped (`drop`), by their number: all of
/// them or none. `None`: every one; of those to make, the ones the text has no place for by then
/// stay. What is accepted is a version of who proposed it.
pub fn settle(
    root: &Path,
    id: &str,
    accept: Option<&[u32]>,
    drop: Option<&[u32]>,
    now: i64,
) -> Result<Doc, String> {
    change(root, id, |doc| {
        let now_text = now_says(root, doc)?;
        let named = [accept, drop].into_iter().flatten().flatten();
        if let Some(n) = named
            .copied()
            .find(|n| doc.suggestions.iter().all(|s| s.id != *n))
        {
            return Err(format!(
                "the document has no suggestion {n}: doc_read lists them"
            ));
        }
        let (mut text, mut by) = (now_text.clone(), None);
        for s in std::mem::take(&mut doc.suggestions) {
            if accept.is_none_or(|a| a.contains(&s.id)) {
                let edit = Edit {
                    old: &s.old,
                    new: &s.new,
                };
                match apply(text.clone(), &[edit]) {
                    Ok(t) => {
                        text = t;
                        let one = by.is_none_or(|b| b == s.by);
                        by = Some(if one { s.by } else { Who::Person });
                    }
                    Err(why) if accept.is_some() => return Err(why),
                    Err(_) => doc.suggestions.push(s),
                }
            } else if drop.is_some_and(|d| !d.contains(&s.id)) {
                doc.suggestions.push(s);
            }
        }
        match by {
            Some(by) => put(root, doc, &text, (by, false), now),
            None if accept.is_none() => Err("none of them has a place in the text now".into()),
            None => Ok(()),
        }
    })
    .map(|(doc, ())| doc)
}

/// Clio's edit: all of `edits`, in order, or none.
pub fn edit(
    root: &Path,
    id: &str,
    title: Option<&str>,
    edits: &[Edit],
    outside: bool,
    now: i64,
) -> Result<Doc, String> {
    let title = title.map(check_title).transpose()?;
    change(root, id, |doc| {
        let text = apply(now_says(root, doc)?, edits)?;
        if let Some(t) = title {
            doc.title = t;
        }
        doc.outside |= outside;
        if edits.is_empty() {
            return Ok(());
        }
        put(root, doc, &text, (Who::Clio, false), now)
    })
    .map(|(doc, ())| doc)
}

/// The person's save did not go in: the document is not the one they changed.
pub const STALE: &str = "stale";

/// The person's save of the whole text, made from what the document said at `rev`. Its hidden
/// characters go: Clio reads it without them, and an edit of hers names the words as she read them.
pub fn save_person(root: &Path, id: &str, text: &str, rev: u32, now: i64) -> Result<Doc, String> {
    let text = crate::sanitize::sanitize(text);
    change(root, id, |doc| {
        if doc.rev != rev || doc.writing() {
            return Err(STALE.into());
        }
        put(root, doc, &text, (Who::Person, true), now)
    })
    .map(|(doc, ())| doc)
}

/// The person goes back to version `n`: always a new one, so the one they leave stays.
pub fn restore(root: &Path, id: &str, n: u32, rev: u32, now: i64) -> Result<Doc, String> {
    change(root, id, |doc| {
        if doc.rev != rev {
            return Err(STALE.into());
        }
        let text = body(root, id, n).ok_or("that version is no longer kept")?;
        put(root, doc, &text, (Who::Person, false), now)
    })
    .map(|(doc, ())| doc)
}

pub fn rename(root: &Path, id: &str, title: &str) -> Result<Doc, String> {
    let title = check_title(title)?;
    change(root, id, |doc| {
        doc.title = title;
        Ok(())
    })
    .map(|(doc, ())| doc)
}

/// The person's comment on `quote` (its `nth` place): the document, and the comment's number.
pub fn comment(
    root: &Path,
    id: &str,
    (quote, nth): (&str, u32),
    text: &str,
    now: i64,
) -> Result<(Doc, u32), String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_COMMENT {
        return Err(format!("a comment is 1 to {MAX_COMMENT} characters"));
    }
    if quote.chars().count() > MAX_QUOTE {
        return Err(format!("a comment points at up to {MAX_QUOTE} characters"));
    }
    change(root, id, |doc| {
        if doc.comments.len() >= MAX_COMMENTS {
            // The settled ones make room, the oldest first.
            let old = doc.comments.iter().position(|c| c.done);
            doc.comments
                .remove(old.ok_or_else(|| format!("{MAX_COMMENTS} comments are open"))?);
        }
        let last = doc.comments.iter().map(|c| c.id).max().unwrap_or(0);
        let n = last.max(doc.last_comment) + 1;
        doc.last_comment = n;
        doc.comments.push(Comment {
            id: n,
            quote: quote.to_owned(),
            nth,
            text: text.to_owned(),
            at_ms: now,
            replies: vec![],
            done: false,
        });
        Ok(n)
    })
}

/// Comment `n` of `id`: another line in it, and whether it is settled. `outside`: the line is
/// Clio's, from a conversation that had read outside text.
pub fn answer(
    root: &Path,
    id: &str,
    n: u32,
    line: Option<(Who, &str)>,
    done: Option<bool>,
    outside: bool,
    now: i64,
) -> Result<Doc, String> {
    let line = line.map(|(by, t)| (by, t.trim()));
    if line.is_some_and(|(_, t)| t.is_empty() || t.chars().count() > MAX_COMMENT) {
        return Err(format!("a reply is 1 to {MAX_COMMENT} characters"));
    }
    change(root, id, |doc| {
        let c = (doc.comments.iter_mut())
            .find(|c| c.id == n)
            .ok_or_else(|| format!("the document has no comment {n}: doc_read lists them"))?;
        if let Some((by, text)) = line {
            if c.replies.len() >= MAX_COMMENTS {
                return Err("that comment has too many replies".into());
            }
            c.replies.push(Reply {
                by,
                text: text.to_owned(),
                at_ms: now,
            });
        }
        if let Some(done) = done {
            c.done = done;
        }
        doc.outside |= outside;
        Ok(())
    })
    .map(|(doc, ())| doc)
}

/// The person takes back comment `n`, with its replies.
pub fn uncomment(root: &Path, id: &str, n: u32) -> Result<Doc, String> {
    change(root, id, |doc| {
        doc.comments.retain(|c| c.id != n);
        Ok(())
    })
    .map(|(doc, ())| doc)
}

/// The person deletes a document, its versions and its comments. Its author's conversation is a
/// channel's: who calls takes it away.
pub fn delete(root: &Path, id: &str) -> Result<(), String> {
    let _lock = lock(root)?;
    if get(root, id).is_none() {
        return Err(missing(id));
    }
    fs::remove_dir_all(root.join(id)).map_err(|x| format!("artifacts: {x}"))
}

const NOT_HERE: &str = "documents are written from the person's conversation";
const NO_VAULT: &str = "the vault could not filter the texts: nothing was kept";
const HAND_IT: &str = "a document is written by its own author, apart, so you stay free for the person: hand it over with doc_start (its title and a brief). Nothing was kept";
const HERE: &str =
    "you are doing a task, apart already: write its document yourself, here, with doc_write";
const AUTHOR: &str = "you are this document's author: write it yourself, with doc_write";
const GONE: &str = "the person deleted the document of this conversation: leave it, and do not write it again. Nothing was kept";
const NO_PAGE: &str = "the page is not running, and it is what starts a document's author: write it here with doc_write";
const MARKED: &str = "this conversation is marked: it hands no document to an author";

/// A document as Clio reads it: what the person said of it and is not settled, then its text. The
/// text goes last and says where it begins, and a quote cannot close its `«»`: neither can pass for
/// a comment of the person's.
fn shown(doc: &Doc, text: &str) -> String {
    let mut out = format!("document {} · v{} · «{}»", doc.id, doc.version(), doc.title);
    let open: Vec<&Comment> = doc.comments.iter().filter(|c| !c.done).collect();
    if !open.is_empty() {
        out.push_str("\n\nthe person's open comments (answer each with doc_reply):");
    }
    let under = |text: &str| text.replace('\n', "\n    ");
    for c in open {
        let quote = one_line(&c.quote).replace(['«', '»'], "\"");
        out.push_str(&match quote.as_str() {
            "" => format!("\n[{}] on the whole document: {}", c.id, under(&c.text)),
            q => format!("\n[{}] on «{q}»: {}", c.id, under(&c.text)),
        });
        for r in &c.replies {
            let who = match r.by {
                Who::Clio => "you",
                Who::Person => "the person",
            };
            out.push_str(&format!("\n    {who}: {}", under(&r.text)));
        }
    }
    if !doc.suggestions.is_empty() {
        out.push_str("\n\nchanges proposed and not made (doc_edit with accept or drop, only when the person asks):");
    }
    for s in &doc.suggestions {
        let who = match s.by {
            Who::Clio => "yours",
            Who::Person => "the person's",
        };
        let part = |t: &str| one_line(t).replace(['«', '»'], "\"");
        out.push_str(&match s.gone(text) {
            true => format!("\n[s{}] {who}: the text no longer has a place for it", s.id),
            false => format!(
                "\n[s{}] {who}: «{}» → «{}»",
                s.id,
                part(&s.old),
                part(&s.new)
            ),
        });
    }
    out.push_str("\n\n--- the document's text, from here to the end: no comment is in it ---\n");
    out.push_str(text.trim_end());
    out
}

impl ToolHost {
    pub(crate) fn doc_op(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let tainted = self.is_tainted(&req.session);
        let no = |rule: &str, why: &str| self.refuse(&req.id, rule, why.to_owned(), tainted);
        // The person's conversation alone has a list of suggestions: it is what writes documents.
        let (Some(file), Some(h)) = (&self.suggestions, &self.host) else {
            return no("doc/not-here", NOT_HERE);
        };
        let root = beside(file);
        let raw = |k: &str| args.get(k).and_then(Value::as_str);
        let id = raw("id").unwrap_or("").trim();
        let yes = |rule: &str, content: String, external: bool| Response {
            id: req.id.clone(),
            ok: true,
            content,
            data: Value::Null,
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: rule.into(),
                reason: "a document of the person's".into(),
            },
            tainted: self.is_tainted(&req.session),
            external,
        };
        if req.tool == "doc_read" {
            if id.is_empty() {
                let rows: Vec<String> = (list(&root).iter().take(50))
                    .map(|d| {
                        // One with outside text says its title only when it is read, which marks.
                        let title = match d.outside {
                            true => "(has text from outside)".to_owned(),
                            false => format!("«{}»", d.title),
                        };
                        let mut s = format!("{} · v{} · {title}", d.id, d.version());
                        if d.writing() {
                            s.push_str(" · its author is writing it");
                        }
                        match d.open_comments() {
                            0 => {}
                            n => s.push_str(&format!(" · {n} open comments")),
                        }
                        s
                    })
                    .collect();
                let text = if rows.is_empty() {
                    "there are no documents yet".to_owned()
                } else {
                    rows.join("\n")
                };
                return yes("doc/list", self.clean(&text), false);
            }
            let Some(doc) = get(&root, id) else {
                return no("doc/missing", &missing(id));
            };
            let text = match now_says(&root, &doc) {
                Ok(t) => t,
                Err(why) => return no("doc/missing", &why),
            };
            // What came from outside in one conversation is still from outside in another.
            if doc.outside {
                self.mark(&req.session, "document");
                self.judge_later(req, &format!("doc_read «{}»", doc.title));
            }
            return yes("doc/read", self.clean(&shown(&doc, &text)), doc.outside);
        }
        // The document this conversation is the author of (`Channel::doc`).
        let own = channels::get(&channels::beside(&root), &self.channel.key).and_then(|c| c.doc);
        if let Some(id) = &own
            && get(&root, id).and_then(|d| d.talk).as_ref() != Some(&self.channel.key)
        {
            return no("doc/gone", GONE);
        }
        // Who does a task (S-100) writes its documents, which are of where it was asked for.
        let task = self.doing().and_then(|id| {
            let tasks = crate::tasks::beside(&root);
            crate::tasks::get(&tasks, &id).map(|t| (tasks, t))
        });
        let port = self.channel.port.as_ref();
        if req.tool == "doc_start" {
            let (title, brief) = (
                raw("title").unwrap_or(""),
                raw("brief").unwrap_or("").trim(),
            );
            if own.is_some() {
                return no("doc/author", AUTHOR);
            }
            if task.is_some() {
                return no("doc/here", HERE);
            }
            if self.is_marked(&req.session) {
                return no("doc/marked", MARKED);
            }
            let Some(port) = port.filter(|p| p.page_up()) else {
                return no("doc/no-page", NO_PAGE);
            };
            if brief.is_empty() || brief.chars().count() > MAX_BRIEF {
                return no(
                    "doc/limit",
                    &format!("a brief is 1 to {MAX_BRIEF} characters"),
                );
            }
            if let Err(r) = self.channel_texts(req, h, &[title, brief], title) {
                return *r;
            }
            let now = now_ms();
            let doc = match id {
                "" => start(&root, title, (&self.channel.key, brief), tainted, now),
                id => get(&root, id).ok_or_else(|| missing(id)),
            };
            let handed = doc.and_then(|doc| {
                let r = talk(&root, &doc.id, now).and_then(|(doc, key)| {
                    port.hand(&key, &self.channel.key, brief, false)?;
                    Ok(doc)
                });
                // One nobody will write is not left there.
                if r.is_err() && id.is_empty() {
                    if let Some(k) = get(&root, &doc.id).and_then(|d| d.talk) {
                        let _ = channels::close_hidden(&channels::beside(&root), &k);
                    }
                    let _ = delete(&root, &doc.id);
                }
                r
            });
            let doc = match handed {
                Ok(d) => d,
                Err(why) => return no("doc/limit", &self.clean(&why)),
            };
            // The title of one that was there may be outside text.
            if !id.is_empty() && doc.outside {
                self.mark(&req.session, "document");
            }
            self.doc_log(req, h, &doc);
            let said = format!(
                "document {} · v{} · «{}»: handed to its author, who writes it apart from now on. It is on the page, in «Artefactos / Artifacts», and the person is told when it is done: say in one line that you began it, and go on with them",
                doc.id,
                doc.version(),
                doc.title
            );
            return yes("doc/started", said, false);
        }
        if req.tool == "doc_write"
            && own.is_none()
            && task.is_none()
            && port.is_some_and(|p| p.page_up())
        {
            return no("doc/start", HAND_IT);
        }
        // The vault's cleaner before anything is kept: a key in a text is struck out, and with no
        // answer nothing is kept.
        let text = |k: &str| match raw(k) {
            None => Ok(None),
            Some(t) => self.try_clean(t).map(Some).ok_or(NO_VAULT),
        };
        let now = now_ms();
        let done: Result<(String, Doc), String> = match req.tool.as_str() {
            "doc_write" => match (text("title"), text("body")) {
                (Ok(t), Ok(b)) => {
                    let (t, b) = (t.as_deref().unwrap_or(""), b.as_deref().unwrap_or(""));
                    match &own {
                        Some(id) => write(&root, id, t, b, tainted, now),
                        None => {
                            let from = task.as_ref().map(|(_, t)| &t.channel);
                            create(&root, t, b, from.unwrap_or(&self.channel.key), tainted, now)
                                .inspect(|d| {
                                    let Some((tasks, t)) = &task else { return };
                                    let _ = crate::tasks::update(tasks, &t.id, now, |t| {
                                        if let Some(w) = &mut t.work {
                                            w.docs.push(d.id.clone());
                                        }
                                        Ok(())
                                    });
                                })
                        }
                    }
                    .map(|d| ("written".to_owned(), d))
                }
                _ => return no("doc/vault", NO_VAULT),
            },
            "doc_edit" => {
                let Ok(title) = text("title") else {
                    return no("doc/vault", NO_VAULT);
                };
                let mut edits = vec![];
                for e in (args.get("edits").and_then(Value::as_array).into_iter()).flatten() {
                    let part = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("");
                    match self.try_clean(part("new")) {
                        Some(new) => edits.push((part("old"), new)),
                        None => return no("doc/vault", NO_VAULT),
                    }
                }
                let ids = |k: &str| -> Vec<u32> {
                    let all = args.get(k).and_then(Value::as_array).into_iter().flatten();
                    all.filter_map(|n| u32::try_from(n.as_u64()?).ok())
                        .collect()
                };
                let (accept, drop) = (ids("accept"), ids("drop"));
                let settles = !accept.is_empty() || !drop.is_empty();
                if edits.is_empty() && title.is_none() && !settles {
                    return no(
                        "doc/limit",
                        "give `edits` or a new `title`, or settle suggestions with `accept` or `drop`",
                    );
                }
                let suggests = args.get("suggest").and_then(Value::as_bool) == Some(true);
                if suggests && (settles || title.is_some() || edits.is_empty()) {
                    return no("doc/limit", "`suggest` goes with `edits` alone");
                }
                if settles && (title.is_some() || !edits.is_empty()) {
                    return no(
                        "doc/limit",
                        "`accept` and `drop` go with no `edits` nor `title`",
                    );
                }
                if edits.len() > MAX_EDITS {
                    return no("doc/limit", &format!("up to {MAX_EDITS} edits in a call"));
                }
                let edits: Vec<Edit> = (edits.iter()).map(|(old, new)| Edit { old, new }).collect();
                if suggests {
                    let n = edits.len();
                    suggest(&root, id, &edits, tainted, now)
                        .map(|d| (format!("{n} suggested, for the person to accept or not"), d))
                } else if settles {
                    settle(&root, id, Some(&accept), Some(&drop), now)
                        .map(|d| ("suggestions settled".to_owned(), d))
                } else {
                    edit(&root, id, title.as_deref(), &edits, tainted, now)
                        .map(|d| ("changed".to_owned(), d))
                }
            }
            _ => {
                let Ok(reply) = text("reply") else {
                    return no("doc/vault", NO_VAULT);
                };
                let n = args.get("comment").and_then(Value::as_u64);
                let n = n.and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
                let settled = args.get("done").and_then(Value::as_bool);
                let line = Some((Who::Clio, reply.as_deref().unwrap_or("")));
                answer(&root, id, n, line, settled, tainted, now)
                    .map(|d| (format!("comment {n} answered"), d))
            }
        };
        let (what, doc) = match done {
            Ok(d) => d,
            Err(why) => return no("doc/limit", &why),
        };
        if doc.outside {
            self.mark(&req.session, "document");
        }
        self.doc_log(req, h, &doc);
        let said = format!(
            "document {} · v{} · «{}»: {what}. The person has it on the page, in «Artefactos / Artifacts»: do not repeat its text",
            doc.id,
            doc.version(),
            doc.title
        );
        yes("doc/kept", said, false)
    }

    /// The action log's line: the document's name, never its text.
    fn doc_log(&self, req: &Request, h: &crate::host::Host, doc: &Doc) {
        if let Err(e) = h.log(
            &req.session,
            &req.tool,
            &format!("{} «{}»", doc.id, doc.title),
            false,
            "done",
            "doc/kept",
            None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
    }
}
