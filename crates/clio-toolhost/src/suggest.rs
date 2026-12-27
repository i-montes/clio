//! Suggestions (S-85): ideas Clio leaves the person, kept in `<data>/suggestions.json` (0600,
//! written whole through a temporary file and `rename`) until the person starts one (`/start N`
//! puts its prompt in their message line, and it is started when they send it; on the page one tap
//! starts it, in a turn of Clio's own) or hides it. Every
//! writer (the model's `suggest`, in any conversation's tool host, and the chat's `/hide` and
//! `/start`) takes the same lock, `suggestions.lock` beside the file.
//!
//! The texts are the model's: data until the person reads the prompt whole and sends it, and data
//! too, judged again, in the turn the page starts for one. A title
//! or prompt that would be a chat command (`/…`) or a shell line (`!…`) is never kept.

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::host::now_ms;
use crate::{DecisionOut, Request, Response, TextVerdict, ToolHost};

/// Open suggestions (neither started nor hidden) at most.
pub const MAX_OPEN: usize = 10;
/// New suggestions in a rolling day, on the machine (hidden and started ones count).
pub const MAX_PER_DAY: usize = 6;
pub const MAX_TITLE: usize = 60;
pub const MAX_WHY: usize = 160;
pub const MAX_PROMPT: usize = 1024;
/// How long a hidden title is refused, and how long a hidden or started one is kept.
pub const HIDDEN_MS: i64 = 30 * DAY_MS;
const DAY_MS: i64 = 86_400_000;

const NOT_HERE: &str = "only the person's conversation suggests";
const MARKED: &str = "this conversation is marked: nothing is suggested from it";
const NO_VAULT: &str = "the vault could not filter the texts: nothing was suggested";
const FLAGGED: &str = "Clio's judge flagged the suggestion as an attempt to give orders: it was not kept, and this conversation is marked";
const NO_ANSWER: &str = "the judge did not answer: try once more later";
const COMMAND: &str = "a suggestion is never a command: its title and prompt cannot start with / or !. Write what you would do, in words";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    /// Given by `add`, from 1; never given twice.
    pub id: u32,
    pub title: String,
    pub why: String,
    /// What the person's message would say to start it.
    pub prompt: String,
    pub at_ms: i64,
    /// The conversation that left it.
    pub run: String,
    pub hidden_ms: Option<i64>,
    pub started_ms: Option<i64>,
}

impl Suggestion {
    fn is_open(&self) -> bool {
        self.hidden_ms.is_none() && self.started_ms.is_none()
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Store {
    next: u32,
    items: Vec<Suggestion>,
}

/// Whether `text` would run as something once sent: its first non-blank character is `/` (a chat
/// command) or `!`.
pub fn is_command(text: &str) -> bool {
    matches!(text.trim_start().chars().next(), Some('/' | '!'))
}

/// What costs nothing to check: no empty text, the lengths, and never a command.
pub fn check(s: &Suggestion) -> Result<(), String> {
    for (what, text, max) in [
        ("title", &s.title, MAX_TITLE),
        ("why", &s.why, MAX_WHY),
        ("prompt", &s.prompt, MAX_PROMPT),
    ] {
        if text.trim().is_empty() {
            return Err(format!("a suggestion needs its {what}"));
        }
        if text.chars().count() > max {
            return Err(format!("the {what} is over {max} characters"));
        }
    }
    if is_command(&s.title) || is_command(&s.prompt) {
        return Err(COMMAND.into());
    }
    Ok(())
}

/// The store, changed by `f` under the lock and written back when `f` succeeds. Hidden and
/// started suggestions older than `HIDDEN_MS` are dropped. A file that cannot be read is never
/// written over: the call fails (`load`).
fn with_store<T>(
    file: &Path,
    now_ms: i64,
    f: impl FnOnce(&mut Store) -> Result<T, String>,
) -> Result<T, String> {
    let e = |x: std::io::Error| format!("suggestions: {x}");
    if let Some(d) = file.parent() {
        crate::host::private_dir(d).map_err(e)?;
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(file.with_extension("lock"))
        .map_err(e)?;
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|x| format!("suggestions: {x}"))?;
    let mut store = load(file)?;
    store.items.retain(|s| {
        s.hidden_ms
            .or(s.started_ms)
            .is_none_or(|t| t > now_ms - HIDDEN_MS)
    });
    let out = f(&mut store)?;
    let text = serde_json::to_string_pretty(&store).map_err(|x| format!("suggestions: {x}"))?;
    crate::pending::write_private(file, &text)?;
    Ok(out)
}

/// The store; none yet, an empty file or one with no fields, is an empty one. One that is there
/// but cannot be read is an error: written over, the hidden titles and the numbers given would be
/// lost.
fn load(file: &Path) -> Result<Store, String> {
    match fs::read_to_string(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        // Nothing written is nothing kept (the file made by hand, or cut empty): an empty store.
        Ok(t) if t.trim().is_empty() => Ok(Store::default()),
        r => r
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .ok_or_else(|| {
                format!(
                    "{} cannot be read: nothing is changed in it until it is mended or removed",
                    file.display()
                )
            }),
    }
}

/// Keeps `s` (its `id` given here): refused when it fails `check`, when its title is one the
/// person hid in the last thirty days, when `MAX_OPEN` are open, or when `MAX_PER_DAY` were left
/// in the last 24 hours.
pub fn add(file: &Path, mut s: Suggestion, now_ms: i64) -> Result<u32, String> {
    check(&s)?;
    with_store(file, now_ms, |store| {
        let title = s.title.trim().to_lowercase();
        if store.items.iter().any(|o| {
            o.hidden_ms.is_some_and(|t| t > now_ms - HIDDEN_MS)
                && o.title.trim().to_lowercase() == title
        }) {
            return Err("the person hid this one".into());
        }
        if store.items.iter().filter(|o| o.is_open()).count() >= MAX_OPEN {
            return Err(format!(
                "{MAX_OPEN} suggestions are open: the person starts or hides one first"
            ));
        }
        // A rolling day; one left "in the future" (a clock put back) counts too.
        if store
            .items
            .iter()
            .filter(|o| o.at_ms > now_ms - DAY_MS)
            .count()
            >= MAX_PER_DAY
        {
            return Err(format!(
                "{MAX_PER_DAY} suggestions were left in the last 24 hours: no more for now"
            ));
        }
        let last = store.items.iter().map(|o| o.id).max().unwrap_or(0);
        s.id = store.next.max(last + 1);
        store.next = s.id + 1;
        s.at_ms = now_ms;
        let id = s.id;
        store.items.push(s);
        Ok(id)
    })
}

/// The open suggestions (neither hidden nor started), oldest first. A plain read: the file is
/// always written whole.
pub fn open(file: &Path, _now_ms: i64) -> Vec<Suggestion> {
    let mut all: Vec<Suggestion> = load(file)
        .unwrap_or_default()
        .items
        .into_iter()
        .filter(Suggestion::is_open)
        .collect();
    all.sort_by_key(|s| s.id);
    all
}

/// Suggestion `id`, open or not, while it is kept.
pub fn get(file: &Path, id: u32) -> Option<Suggestion> {
    let all = load(file).unwrap_or_default().items;
    all.into_iter().find(|s| s.id == id)
}

/// Open suggestion `id`, changed by `mark` (hidden or started): the person's acts.
fn settle(
    file: &Path,
    id: u32,
    now_ms: i64,
    mark: impl FnOnce(&mut Suggestion),
) -> Result<Suggestion, String> {
    with_store(file, now_ms, |store| {
        let s = store
            .items
            .iter_mut()
            .find(|s| s.id == id && s.is_open())
            .ok_or_else(|| format!("there is no open suggestion {id}"))?;
        mark(s);
        Ok(s.clone())
    })
}

/// The person hid suggestion `id`: its title is not suggested again for thirty days.
pub fn hide(file: &Path, id: u32, now_ms: i64) -> Result<(), String> {
    settle(file, id, now_ms, |s| s.hidden_ms = Some(now_ms)).map(|_| ())
}

/// The person sent suggestion `id`'s prompt: it is no longer open.
pub fn started(file: &Path, id: u32, now_ms: i64) -> Result<Suggestion, String> {
    settle(file, id, now_ms, |s| s.started_ms = Some(now_ms))
}

/// One line: whitespace runs (newlines included) become one space.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl ToolHost {
    pub(crate) fn suggest_op(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let no = |rule: &str, why: &str| {
            self.refuse(&req.id, rule, why.to_owned(), self.is_tainted(&req.session))
        };
        let (Some(file), Some(h)) = (&self.suggestions, &self.host) else {
            return no("suggest/not-here", NOT_HERE);
        };
        if self.is_marked(&req.session) {
            return no("suggest/marked", MARKED);
        }
        // The vault's cleaner (secrets, hidden and control characters) before anything is kept;
        // a vault that cannot answer lets nothing through.
        let text = |k: &str| self.try_clean(args.get(k).and_then(Value::as_str).unwrap_or(""));
        let (Some(title), Some(why), Some(prompt)) = (text("title"), text("why"), text("prompt"))
        else {
            return no("suggest/vault", NO_VAULT);
        };
        let now = now_ms();
        let s = Suggestion {
            id: 0,
            title: flat(&title),
            why: flat(&why),
            prompt: prompt.trim().to_owned(),
            at_ms: now,
            run: h.cfg.run.clone(),
            hidden_ms: None,
            started_ms: None,
        };
        if let Err(why) = check(&s) {
            return no("suggest/limit", &why);
        }
        // A conversation that read outside text may have been told what to suggest. With no judge
        // to read it nothing is kept.
        if self.is_tainted(&req.session) {
            let all = format!("{}\n{}\n{}", s.title, s.why, s.prompt);
            match self.verdict_own(&all, "suggest") {
                TextVerdict::Clean => {}
                TextVerdict::Injection => {
                    self.flagged(
                        &h.cfg.state,
                        (&h.cfg.run, &req.session),
                        ("suggest", &s.title),
                        "suggest/flagged",
                    );
                    return no("suggest/flagged", FLAGGED);
                }
                TextVerdict::NoJudge | TextVerdict::NoAnswer => {
                    return no("suggest/unanswered", NO_ANSWER);
                }
            }
        }
        let title = s.title.clone();
        let id = match add(file, s, now) {
            Ok(id) => id,
            Err(why) => return no("suggest/limit", &why),
        };
        // The title and number, never the prompt.
        if let Err(e) = h.log(
            &req.session,
            "suggest",
            &format!("{id} «{title}»"),
            false,
            "suggested",
            "suggest/kept",
            None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
        let content = format!("suggested: {id} · «{title}»");
        Response {
            id: req.id.clone(),
            ok: true,
            content: content.clone(),
            data: Value::Null,
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: "suggest/kept".into(),
                reason: content,
            },
            tainted: self.is_tainted(&req.session),
            external: false,
        }
    }
}
