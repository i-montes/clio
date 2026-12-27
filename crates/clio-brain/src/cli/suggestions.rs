//! The chat's `/suggestions`, `/start N` and `/hide N` (S-85): the ideas Clio left the person
//! (`clio_toolhost::suggest`). `/start N` puts the prompt in the person's message line and sends
//! nothing: the text is the model's, so it goes out only when the person sends it. On the page one
//! tap starts it, in a turn of Clio's own (`web::chat::begin_idea`).

use std::path::PathBuf;

use clio_toolhost::channels::{self, MAIN};
use clio_toolhost::suggest;

use super::home::Dirs;
use super::tui::commands::Modal;
use super::tui::sanitize;

/// How many the note at a chat's opening shows.
const AT_OPEN: usize = 3;

/// `<data>/suggestions.json`.
pub fn file(d: &Dirs) -> PathBuf {
    d.data.join("suggestions.json")
}

pub(crate) fn open(d: &Dirs) -> Vec<suggest::Suggestion> {
    suggest::open(&file(d), super::now_ms())
}

/// One suggestion, cleaned: `N · title — why`.
pub(crate) fn line(s: &suggest::Suggestion) -> String {
    format!(
        "{} · {} — {}",
        s.id,
        sanitize::line(&s.title),
        sanitize::line(&s.why)
    )
}

/// One line per open suggestion, oldest first.
fn lines(d: &Dirs) -> Vec<String> {
    let all = open(d);
    if all.is_empty() {
        return vec!["no suggestions".into()];
    }
    all.iter().map(line).collect()
}

/// Suggestion `n`, open or not, while it is kept.
pub(crate) fn get(d: &Dirs, n: u32) -> Option<suggest::Suggestion> {
    suggest::get(&file(d), n)
}

fn number(n: &str) -> Result<u32, String> {
    n.trim()
        .parse()
        .map_err(|_| format!("«{}» is not a suggestion's number", sanitize::line(n)))
}

/// The channel of the conversation that left suggestion `n`, where the page opens it; the main chat
/// when that conversation or its channel is gone.
pub(crate) fn channel(d: &Dirs, n: u32) -> String {
    open(d)
        .iter()
        .find(|s| s.id == n)
        .and_then(|s| super::channels::of_run(d, &s.run))
        .map(|(key, _)| key)
        .filter(|key| channels::get(&super::channels::dir(d), key).is_some())
        .unwrap_or_else(|| MAIN.into())
}

/// The person hides suggestion `n` (`/hide N`, the page): what they are told.
pub(crate) fn hide(d: &Dirs, n: &str) -> Result<String, String> {
    let n = number(n)?;
    suggest::hide(&file(d), n, super::now_ms())?;
    Ok(crate::tr!(
        "la idea {n} quedó oculta: Clio no la vuelve a sugerir en 30 días",
        "suggestion {n} is hidden: Clio does not suggest it again for 30 days"
    ))
}

/// `/suggestions` or `/hide N`: the open ones, after the hide.
pub fn chat_command(d: &Dirs, args: &str) -> Result<Modal, String> {
    let foot = match args.split_whitespace().collect::<Vec<_>>().as_slice() {
        [] => "/start N puts one in your message line · /hide N hides it".to_owned(),
        ["hide", n] => hide(d, n)?,
        _ => return Err("/suggestions, or /hide N".into()),
    };
    let mut m = Modal::text("suggestions", lines(d));
    m.foot = Some(foot);
    Ok(m)
}

/// `/start N`: open suggestion N's number and prompt, cleaned for the message line; never one that
/// would be a command once sent.
pub fn start(d: &Dirs, args: &str) -> Result<(u32, String), String> {
    let n = number(args)?;
    let s = open(d)
        .into_iter()
        .find(|s| s.id == n)
        .ok_or_else(|| format!("there is no open suggestion {n}: /suggestions lists them"))?;
    let prompt = sanitize::multiline(s.prompt.trim());
    if suggest::is_command(&prompt) || suggest::is_command(&s.title) {
        return Err(format!(
            "suggestion {n} is a command, and a suggestion never is: hide it with /hide {n}"
        ));
    }
    Ok((n, prompt))
}

/// The person sent suggestion `n`'s message: it is no longer open. One that is gone meanwhile
/// (hidden from another chat) has nothing to mark.
pub fn started(d: &Dirs, n: u32) {
    let _ = suggest::started(&file(d), n, super::now_ms());
}

/// The note a person's chat opens with when suggestions are open: the first `AT_OPEN` and where
/// the rest are.
pub fn opening_note(d: &Dirs) -> Option<String> {
    let all = open(d);
    if all.is_empty() {
        return None;
    }
    let shown = all
        .iter()
        .take(AT_OPEN)
        .map(|s| format!("{} · {}", s.id, sanitize::line(&s.title)))
        .collect::<Vec<_>>()
        .join("; ");
    let n = all.len();
    let what = if n == 1 { "suggestion" } else { "suggestions" };
    Some(format!(
        "Clio left you {n} {what}: {shown} · /suggestions shows all"
    ))
}
