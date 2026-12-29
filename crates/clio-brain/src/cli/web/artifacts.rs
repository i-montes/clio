//! The page's documents (S-99): the ones Clio wrote (`clio_toolhost::artifacts`), read, edited and
//! commented on by the person. A comment is a message of theirs to the document's author, in its own
//! conversation (`Doc::talk`, made with the first one when it has none): it goes through the chat's
//! own queue, and says its number, never the words it is on (Clio reads those as data, with
//! `doc_read`).

use std::path::PathBuf;

use clio_toolhost::artifacts::{self as store, Doc, Edit, Who};
use serde_json::{Value, json};

use super::super::home::Dirs;
use super::super::tui::sanitize;
use super::super::{channels as person_channels, now_ms, words};
use super::chat;

type Out = (u16, Value);

fn err(status: u16, why: &str) -> Out {
    (status, json!({ "error": sanitize::multiline(why) }))
}

fn root(d: &Dirs) -> PathBuf {
    person_channels::docs_dir(d)
}

fn gone() -> Out {
    err(
        404,
        words::pick("ese documento ya no está", "that document is gone"),
    )
}

/// The conversation of `doc`'s author, while there is one to go on with: a run nobody used for 14
/// days is cleared away (`runs::clean_old`), and then there are only the comments.
fn talk_of(d: &Dirs, doc: &Doc) -> Option<String> {
    doc.talk.clone().filter(|k| chat::alive(d, k))
}

/// Whether the author of `doc` works, or a message waits for it.
fn working(d: &Dirs, doc: &Doc) -> bool {
    doc.talk.as_deref().is_some_and(|k| chat::busy(d, k))
}

/// `doc` as the page shows it.
fn shown(d: &Dirs, doc: &Doc) -> Out {
    let body = if doc.writing() {
        String::new()
    } else {
        match store::body(&root(d), &doc.id, doc.version()) {
            Some(b) => b,
            None => return gone(),
        }
    };
    let suggestions: Vec<Value> = (doc.suggestions.iter())
        .map(|s| {
            json!({
                "id": s.id, "by": s.by, "old": s.old, "new": s.new, "at_ms": s.at_ms,
                "gone": s.gone(&body),
            })
        })
        .collect();
    (
        200,
        json!({
            "id": doc.id, "title": doc.title, "channel": doc.channel, "rev": doc.rev,
            "versions": doc.versions, "comments": doc.comments, "body": body,
            "writing": doc.writing(), "talk": talk_of(d, doc), "suggestions": suggestions,
            "working": working(d, doc),
        }),
    )
}

/// Why what the person sent does not fit, in their language; `None`: it does.
fn too_much(what: &str, text: &str) -> Option<Out> {
    let (empty, long) = (text.trim().is_empty(), text.trim().chars().count());
    let why = match what {
        "save" if empty => words::pick(
            "el documento quedaría vacío. Escribe algo, o elimínalo en el menú ⋯",
            "the document would be empty. Write something, or delete it in the ⋯ menu",
        )
        .to_owned(),
        "save" if text.len() > store::MAX_BODY => crate::tr!(
            "un documento llega hasta {} KB",
            "a document is up to {} KB",
            store::MAX_BODY >> 10
        ),
        "rename" if empty || long > store::MAX_TITLE => crate::tr!(
            "un título tiene de 1 a {} letras",
            "a title is 1 to {} characters",
            store::MAX_TITLE
        ),
        "comments" if empty || long > store::MAX_COMMENT => crate::tr!(
            "un comentario tiene de 1 a {} letras",
            "a comment is 1 to {} characters",
            store::MAX_COMMENT
        ),
        "quote" if text.chars().count() > store::MAX_QUOTE => crate::tr!(
            "señala un trozo más corto: hasta {} letras",
            "point at less: up to {} characters",
            store::MAX_QUOTE
        ),
        _ => return None,
    };
    Some(err(422, &why))
}

/// What the store said of a change, as an answer.
fn changed(d: &Dirs, r: Result<Doc, String>) -> Out {
    match r {
        Ok(doc) => shown(d, &doc),
        Err(e) if e == store::STALE => err(
            409,
            words::pick(
                "el documento cambió mientras tanto",
                "the document changed meanwhile",
            ),
        ),
        Err(e) => err(422, &e),
    }
}

fn list(d: &Dirs) -> Value {
    let docs: Vec<Value> = (store::list(&root(d)).iter())
        .map(|doc| {
            json!({
                "id": doc.id, "title": doc.title, "at_ms": doc.at_ms(), "version": doc.version(),
                "by": doc.versions.last().map_or(Who::Clio, |v| v.by),
                "comments": doc.open_comments(), "writing": doc.writing(),
                "talk": doc.talk, "working": working(d, doc),
            })
        })
        .collect();
    json!({ "docs": docs })
}

/// Sends its author what the person said in comment `n`: a message of theirs in its conversation.
fn tell(d: &Dirs, doc: &Doc, n: u32, text: &str) -> Result<Doc, Out> {
    let said = crate::tr!(
        "En el documento «{}», comentario {n}: {text}\n\n[doc:{}#{n}]",
        "In the document «{}», comment {n}: {text}\n\n[doc:{}#{n}]",
        doc.title,
        doc.id
    );
    // Each sending is one: the page does not send a comment again by itself.
    let id = format!("doc-{n}-{:x}", now_ms());
    let (doc, key) = store::talk(&root(d), &doc.id, now_ms()).map_err(|e| err(500, &e))?;
    chat::queue(d, &key, &said, &id).map(|_| doc)
}

/// `/api/artifacts…`: `None` for any other address.
pub(crate) fn route(d: &Dirs, method: &str, path: &str, body: &Value) -> Option<Out> {
    let rest = path
        .strip_prefix("/api/artifacts")
        .filter(|r| r.is_empty() || r.starts_with('/'))?;
    let w: Vec<&str> = rest.split('/').skip(1).collect();
    let root = &root(d);
    let (now, text) = (now_ms(), |k: &str| body[k].as_str().unwrap_or(""));
    let num = |k: &str| body[k].as_u64().and_then(|n| u32::try_from(n).ok());
    if (method, w.as_slice()) == ("GET", &[]) {
        return Some((200, list(d)));
    }
    let Some(doc) = w.first().and_then(|id| store::get(root, id)) else {
        return Some(gone());
    };
    let id = doc.id.as_str();
    let no = match (method, &w[1..]) {
        ("POST", ["save"]) => too_much("save", text("body")),
        ("POST", ["rename"]) => too_much("rename", text("title")),
        ("POST", ["comments"]) => {
            too_much("comments", text("text")).or_else(|| too_much("quote", text("quote")))
        }
        ("POST", ["comments", _, "reply"]) => too_much("comments", text("text")),
        _ => None,
    };
    if no.is_some() {
        return no;
    }
    Some(match (method, &w[1..]) {
        ("GET", []) => shown(d, &doc),
        ("GET", ["v", n]) => match n.parse().ok().and_then(|n| store::body(root, id, n)) {
            Some(b) => (200, json!({ "body": b })),
            None => gone(),
        },
        ("POST", ["save"]) => match num("rev") {
            Some(rev) => changed(d, store::save_person(root, id, text("body"), rev, now)),
            None => err(400, "body and rev"),
        },
        ("POST", ["restore"]) => match (num("n"), num("rev")) {
            (Some(n), Some(_)) if store::body(root, id, n).is_none() => gone(),
            (Some(n), Some(rev)) => changed(d, store::restore(root, id, n, rev, now)),
            _ => err(400, "n and rev"),
        },
        ("POST", ["rename"]) => changed(d, store::rename(root, id, text("title"))),
        ("POST", ["delete"]) if body["confirm"] == true => {
            let talk = doc.talk.as_deref();
            match (talk.map_or(Ok(()), |k| person_channels::close_doc(d, k)))
                .and_then(|()| store::delete(root, id))
            {
                Ok(()) => (200, json!({ "said": "ok" })),
                Err(e) => err(500, &e),
            }
        }
        ("POST", ["suggest"]) => {
            let items = body["items"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            let edits: Vec<Edit> = (items.iter())
                .filter_map(|i| {
                    Some(Edit {
                        old: i["old"].as_str()?,
                        new: i["new"].as_str()?,
                    })
                })
                .collect();
            match num("rev") {
                Some(rev) if edits.len() == items.len() => {
                    changed(d, store::suggest_person(root, id, &edits, rev, now))
                }
                _ => err(400, "items and rev"),
            }
        }
        ("POST", ["suggestions", n, verb @ ("accept" | "drop")]) => {
            let one = n.parse::<u32>().ok().map(|n| [n]);
            if one.is_none() && *n != "all" {
                return Some(gone());
            }
            let these = one.as_ref().map(|n| &n[..]);
            let none = Some(&[][..]);
            let (accept, drop) = match *verb {
                "accept" => (these, none),
                _ => (none, these),
            };
            match store::settle(root, id, accept, drop, now) {
                Ok(doc) => shown(d, &doc),
                Err(_) => err(
                    409,
                    words::pick(
                        "ese texto ya cambió: descarta la sugerencia",
                        "that text changed: discard the suggestion",
                    ),
                ),
            }
        }
        // Its author did not write it: asked again.
        ("POST", ["again"]) if doc.writing() && !doc.brief.is_empty() => {
            if working(d, &doc) {
                return Some(shown(d, &doc));
            }
            match store::talk(root, id, now).and_then(|(doc, k)| {
                chat::hand(d, &k, &doc.channel, &doc.brief, None)?;
                Ok(doc)
            }) {
                Ok(doc) => shown(d, &doc),
                Err(e) => err(500, &e),
            }
        }
        ("POST", ["comments"]) => {
            let at = (text("quote"), num("nth").unwrap_or(0));
            match store::comment(root, id, at, text("text"), now) {
                Ok((doc, n)) => match tell(d, &doc, n, text("text").trim()) {
                    Ok(doc) => shown(d, &doc),
                    // One Clio never got is not left there as if she had.
                    Err(o) => {
                        let _ = store::uncomment(root, id, n);
                        o
                    }
                },
                Err(e) => err(422, &e),
            }
        }
        ("POST", ["comments", n, verb]) => {
            let Some(c) = (n.parse().ok())
                .and_then(|n: u32| doc.comments.iter().find(|c| c.id == n))
                .cloned()
            else {
                return Some(gone());
            };
            match *verb {
                "reply" => {
                    let line = text("text").trim();
                    if let Err(o) = tell(d, &doc, c.id, line) {
                        return Some(o);
                    }
                    let said = Some((Who::Person, line));
                    changed(
                        d,
                        store::answer(root, id, c.id, said, Some(false), false, now),
                    )
                }
                "send" => {
                    // The last thing the person said in it.
                    let last = (c.replies.iter().rev()).find(|r| r.by == Who::Person);
                    match tell(d, &doc, c.id, last.map_or(&c.text, |r| &r.text)) {
                        Ok(doc) => shown(d, &doc),
                        Err(o) => o,
                    }
                }
                "done" => {
                    let done = body["done"].as_bool().unwrap_or(true);
                    changed(
                        d,
                        store::answer(root, id, c.id, None, Some(done), false, now),
                    )
                }
                "delete" => changed(d, store::uncomment(root, id, c.id)),
                _ => gone(),
            }
        }
        _ => gone(),
    })
}
