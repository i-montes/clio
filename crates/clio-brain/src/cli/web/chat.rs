//! The page's chat (plan 2026-12-21, fase 6a): the channels, their history, and the person's
//! messages, each turn run apart as an away run (`away::web`, S-81) and read back by polling.
//!
//! `<data>/web/chat/<key>.json` holds, under one lock, what waits for the channel's next turn
//! (`queue`), what a turn took until it ends (`taken`: a turn whose process died gives it back, or
//! ends with an error once the model had it, `recover`), the client ids already taken (`seen`), the
//! turn and event counters and when the page last read the channel; `<key>.events.jsonl` is what
//! the turn writes as it goes, one JSON line per event with its `seq`. The server only reads and
//! writes these files: the turn is a process of its own, started by `tick` when nothing else holds
//! the channel's conversation.
//! A sign-in that ended on the page waits there too (`signed`), and so does what the person answered
//! on it (`answered`, S-94), for a turn Clio starts by herself.
//! What the person writes while the page's turn works on their words is not a turn of its own: that
//! turn is cut at the first safe point and goes on with it (`join`).
//! While the terminal holds it, the terminal takes what waits (`taken_by`) and runs it as its next
//! turn; every turn of the terminal writes the same events (`begin`, `push`, `ended`), and a
//! terminal that opens the channel while the page's turn runs shows it as it goes (`follow`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use clio_brain::pi::envelope;
use clio_brain::pi::preprompt::{
    CLOSING_ASK, COMPACTED_ASK, ONWARD_ASK, ONWARD_REPEATS_ASK, TASK_MISSING_ASK, is_nothing,
    is_reaction,
};
use clio_brain::pi::rpc::Event;
use clio_brain::pi::sessions::{parse_iso_ms, read_history, read_turns};
use clio_toolhost::channels::{self, MAIN};
use clio_toolhost::notify;
use clio_toolhost::pending::{Pending, State::Waiting, list as set_aside};
use clio_toolhost::wakes::{self, Claimant};
use clio_vault::Scrubber;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::chat::carry::{joined, person_words};
use super::super::chat::local::{
    STOPPED, SUMMARY_AFTER_PROMPTS, channel_head, closer_alive, starting,
};
use super::super::home::Dirs;
use super::super::tui::chat::{content_text, new_session_note};
use super::super::tui::sanitize;
use super::super::{
    Res, away, channels as person_channels, mcp_login, now_ms, pending, suggestions, task_work,
    words,
};
use super::files;

/// The most one message may hold, in bytes.
pub(crate) const MAX_TEXT: usize = 16 * 1024;
/// Messages waiting for a channel's next turn, at most.
pub(crate) const MAX_QUEUED: usize = 8;
/// A client id: what the page made to send a message once, however often it retries.
const MAX_CLIENT_ID: usize = 64;
/// Client ids remembered per channel.
const SEEN: usize = 64;
/// Events one answer gives, at most.
const MAX_EVENTS: usize = 1000;
/// Past this size the events file keeps only its last `KEEP_EVENTS` lines (at a turn's start).
const EVENTS_CAP: u64 = 512 * 1024;
const KEEP_EVENTS: usize = 1000;
/// Turns one page of history gives, by default and at most.
const TURNS: usize = 20;
const MAX_TURNS: usize = 40;
/// How long a sign-in's button stays in a chat: what an approval waits.
const SIGN_IN_KEPT_MS: i64 = 24 * 3600 * 1000;
/// How long after the person's last yes its turn waits for the other cards of the conversation
/// (`answering`): several answers in a row make one turn.
const MORE_ANSWERS_MS: i64 = 20_000;
/// How long `tick` waits before it starts a turn again for the same message (its process takes the
/// queue at once; one that has not yet is starting, and one that gave it back found it held).
pub(crate) const KICK_AGAIN: Duration = Duration::from_secs(15);

/// Turns in a row that may die before their words went to the model: then these are left as not
/// sent.
const MAX_DEATHS: u8 = 3;
/// Lines of Clio's own code kept in a channel (`note`).
const NOTES: usize = 20;

/// Starts a turn of channel `key` apart: the page's (`clio away web <key>`) or Clio's own; a test's
/// own.
pub(crate) type Start = fn(&Dirs, &str, &away::AwayWhy) -> Res<()>;

/// A message waiting for its turn, the end of a sign-in (`signed`) or an answer (`answered`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queued {
    pub client_id: String,
    /// The person's words, never empty in a message of theirs (`send`). Any other kind of item
    /// leaves them empty, so a Clio that does not know that kind drops it (`recover`).
    pub text: String,
    pub at_ms: i64,
    /// The remote server whose sign-in ended on the page: no words of the person's, the model
    /// hears of it in Clio's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<String>,
    /// The item the person answered on the page, by its id: no words of theirs, the model hears
    /// what came of it (`Session::answered`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// Of an answer: it starts no turn by itself, it goes with the next one (a no, a call that could
    /// not run, or a yes whose own turn could not).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// The idea of Clio's the person started on the page, by its number (S-85): no words of theirs,
    /// and a turn of its own, after everything else that waits (`waits`, `take`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idea: Option<u32>,
    /// What another conversation of Clio's asks of a document's author (S-99) or of who does a task
    /// (S-100): her words, in a turn of its own, as an idea's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<Brief>,
    /// The task whose result is looked at (S-100), by its id: no words, and a turn of its own, as an
    /// idea's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<String>,
    /// Of an idea: she had begun it when the person wrote, and goes on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub again: bool,
}

impl Queued {
    /// The person's yes on the page, which starts a turn.
    fn yes(&self) -> bool {
        self.answer.is_some() && !self.quiet
    }

    /// Clio's own work, with no words of the person's: a turn apart (`waits`, `take`).
    fn hers(&self) -> bool {
        self.idea.is_some() || self.brief.is_some() || self.review.is_some()
    }

    /// Of a task that is done apart: how it went is told by `cli::task_work`.
    fn of_task(&self) -> bool {
        self.review.is_some() || self.brief.as_ref().is_some_and(|b| b.go.is_some())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Seen {
    client_id: String,
    turn: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    /// The number of the next turn a queue is taken for (from 1).
    #[serde(default)]
    next_turn: u64,
    /// The last event's `seq`, as of the last turn's start or end: an event alone is written only
    /// in the events file (`last_seq`). A model's words come a hundred a second, and each write of
    /// this file waits for the disk.
    #[serde(default, rename = "seq")]
    kept_seq: u64,
    /// The last event's `seq` now.
    #[serde(skip)]
    seq: u64,
    /// The events to write once this is on the disk (`append`, `with_state`), one a line.
    #[serde(skip)]
    out: String,
    #[serde(default)]
    queue: Vec<Queued>,
    #[serde(default)]
    seen: Vec<Seen>,
    #[serde(default)]
    taken: Vec<Took>,
    /// Turns in a row whose process died before their words went to the model (`recover`).
    #[serde(default)]
    died: u8,
    /// When the page last opened the channel's newest messages.
    #[serde(default)]
    read_ms: i64,
    /// The `seq` of the `turn_start` of the turn running now (0: none).
    #[serde(default)]
    open: u64,
    /// The terminal's turn the page asked to stop, by its number: never a later one.
    #[serde(default)]
    stop: u64,
    /// The person's last words in the channel came from the page: Clio notifies them there
    /// (`clio_toolhost::notify::on_page` reads it).
    #[serde(default)]
    page: bool,
    /// When the person last said something in the channel, from the page or the terminal, or ended
    /// on the page a sign-in it waited on, or answered there what waited for them.
    #[serde(default)]
    word_ms: i64,
    /// The session the person left for a new conversation (`new_session`), and one starting then,
    /// by run: whoever runs the channel's next turn opens the one after it.
    #[serde(default)]
    left: Vec<String>,
    /// The remote servers whose sign-in Clio would open at a terminal, by name, and since when: the
    /// page shows a button for each (`sign_ins`).
    #[serde(default)]
    sign_ins: BTreeMap<String, i64>,
    /// What Clio's own code said in the conversation, oldest first (`keep_note`).
    #[serde(default)]
    notes: Vec<Note>,
    /// The channel that waits to be told how the document's author did.
    #[serde(default)]
    asker: Option<String>,
    /// A turn whose process died was closed now, not finished (`recover`, `with_state`).
    #[serde(skip)]
    died_now: bool,
    /// The channel's events and the host's log (`with_state`), where `recover` looks at what came
    /// of a dead turn.
    #[serde(skip)]
    traces: [PathBuf; 2],
}

/// A line of Clio's own code in the conversation, which Pi's history does not have.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Note {
    at_ms: i64,
    text: String,
}

/// What a document's author, or who does a task, is asked, and the channel it was asked in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    pub text: String,
    pub from: String,
    /// Of a task (S-100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub go: Option<Go>,
}

/// What a task's brief is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Go {
    First,
    /// Something more, or that its result was not right.
    More,
    /// It was cut: all of it again.
    On,
}

/// A turn that took messages and has not ended.
#[derive(Debug, Serialize, Deserialize)]
struct Took {
    of: Taken,
    /// The process that runs it.
    by: Claimant,
    /// Its words went to the model, or were about to: once anything came of them they are never sent
    /// again.
    sent: bool,
}

/// What a turn took from the queue (none, for a turn the terminal started).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Taken {
    pub turn: u64,
    pub queued: Vec<Queued>,
}

impl Taken {
    /// The person's words of the turn: each message, in order.
    pub fn text(&self) -> String {
        self.queued
            .iter()
            .map(|q| q.text.as_str())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// The servers whose sign-in ended (`signed`).
    pub(crate) fn sign_ins(&self) -> impl Iterator<Item = &str> {
        self.queued.iter().filter_map(|q| q.sign_in.as_deref())
    }

    /// The idea the turn is for, and whether she had begun it.
    pub(crate) fn idea(&self) -> Option<(u32, bool)> {
        self.queued.iter().find_map(|q| Some((q.idea?, q.again)))
    }

    /// What a document's author, or who does a task, is asked in the turn.
    pub(crate) fn brief(&self) -> Option<&Brief> {
        self.queued.iter().find_map(|q| q.brief.as_ref())
    }

    /// The task whose result the turn looks at.
    pub(crate) fn review(&self) -> Option<&str> {
        self.queued.iter().find_map(|q| q.review.as_deref())
    }

    fn of_task(&self) -> bool {
        self.queued.iter().any(Queued::of_task)
    }

    /// It took no message of the person's, only other items (ends of sign-ins, answers, an idea).
    pub(crate) fn no_words(&self) -> bool {
        !self.queued.is_empty() && self.queued.iter().all(|q| q.text.is_empty())
    }

    /// The turn starts from the person's yes on the page, with no words of theirs (S-94): Clio's
    /// own turn, which goes on with something they asked for.
    pub(crate) fn after_yes(&self) -> bool {
        self.no_words() && self.queued.iter().any(Queued::yes)
    }

    fn ids(&self) -> Vec<&str> {
        self.queued.iter().map(|q| q.client_id.as_str()).collect()
    }
}

fn dir(d: &Dirs) -> PathBuf {
    d.data.join("web/chat")
}

fn events_file(d: &Dirs, key: &str) -> PathBuf {
    dir(d).join(format!("{key}.events.jsonl"))
}

/// Reads, changes and writes channel `key`'s state under the folder's lock.
fn with_state<R>(d: &Dirs, key: &str, f: impl FnOnce(&mut State) -> R) -> Res<R> {
    if !channels::valid_name(key) {
        return Err("not a channel".into());
    }
    away::with_json_then(
        &dir(d),
        &format!("{key}.json"),
        |s: &mut State| {
            s.seq = s.kept_seq.max(last_seq(d, key));
            let acts = crate::cli::pending::state(d).join("actions.jsonl");
            s.traces = [events_file(d, key), acts];
            f(s)
        },
        |s| {
            if let Err(e) = write_events(d, key, &s.out) {
                eprintln!("clio: the page's event was lost: {e}");
            }
            // Its own process told nobody, and kept no record.
            if s.died_now {
                eprintln!("clio: a turn in «{key}» did not finish: its process died");
                if s.page {
                    let _ = notify::leave(&d.data.join("web"), key, &away::cut_notice(d, key));
                }
            }
        },
    )
}

/// The `seq` of the last whole event in `key`'s events file (0: none).
fn last_seq(d: &Dirs, key: &str) -> u64 {
    const TAIL: i64 = 64 * 1024;
    let Ok(mut f) = fs::File::open(events_file(d, key)) else {
        return 0;
    };
    let mut last = |from: SeekFrom| {
        let mut b = Vec::new();
        // A file shorter than the tail refuses the seek, and is read from its start.
        let _ = f.seek(from);
        f.read_to_end(&mut b).ok()?;
        b.rsplit(|c| *c == b'\n')
            .find_map(|l| serde_json::from_slice::<Value>(l).ok()?["seq"].as_u64())
    };
    // All of it when an event is longer than the tail.
    last(SeekFrom::End(-TAIL))
        .or_else(|| last(SeekFrom::Start(0)))
        .unwrap_or(0)
}

/// Writes `out` (whole lines, maybe none) at the end of `key`'s events.
fn write_events(d: &Dirs, key: &str, out: &str) -> std::io::Result<()> {
    if out.is_empty() {
        return Ok(());
    }
    let mut f = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .mode(0o600)
        .open(events_file(d, key))?;
    // A line left half written (a full disk, a power cut) ends here: these are read apart.
    let mut end = *b"\n";
    if f.seek(SeekFrom::End(-1)).is_ok() {
        f.read_exact(&mut end)?;
    }
    let nl = if end == *b"\n" { "" } else { "\n" };
    f.write_all(format!("{nl}{out}").as_bytes())
}

/// Whether the person's words wait in channel `key`, and when their last ones there were (0: none
/// known). A state that cannot be read counts as words that wait.
pub(crate) fn said_in(d: &Dirs, key: &str) -> (bool, i64) {
    with_state(d, key, |s| (waits(s).is_some(), s.word_ms)).unwrap_or((true, 0))
}

/// When something was last written in the session file at `path`.
fn file_ms(path: &str) -> Option<i64> {
    let t = fs::metadata(path).and_then(|m| m.modified()).ok()?;
    let ms = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
    i64::try_from(ms).ok()
}

/// Whether the page shows channel `key` as read: nothing was said there since it was last opened.
pub(crate) fn is_read(d: &Dirs, key: &str) -> bool {
    let (read_ms, noted) =
        with_state(d, key, |s| (s.read_ms, s.notes.last().map(|n| n.at_ms))).unwrap_or((0, None));
    channel_head(d, key)
        .and_then(|(_, f)| file_ms(&f))
        .max(noted)
        .is_none_or(|l| l <= read_ms)
}

/// Whether the person, who reads channel `key` on the page, has not opened it since the last thing
/// said there. What is read at the terminal is not known: `false`.
pub(crate) fn left_unread(d: &Dirs, key: &str) -> bool {
    with_state(d, key, |s| s.page && s.read_ms > 0).unwrap_or(false) && !is_read(d, key)
}

/// What was said in channel `key` until now is nothing the person has to read.
pub(crate) fn mark_read(d: &Dirs, key: &str) {
    if let Err(e) = with_state(d, key, |s| s.read_ms = now_ms()) {
        eprintln!("clio: a channel shows as new with nothing new in it: {e}");
    }
}

/// Whether the person left `head`, channel `key`'s current session, for a new conversation: the
/// next turn, anybody's, opens a clean session after it.
pub(crate) fn is_left(d: &Dirs, key: &str, head: &str) -> bool {
    with_state(d, key, |s| {
        let left = s.left.iter().any(|r| r == head);
        if !left {
            // The new one came.
            s.left.clear();
        }
        left
    })
    .unwrap_or(false)
}

/// The same of `run`, which the terminal holds.
pub(crate) fn left_here(d: &Dirs, run: &str) -> bool {
    person_channels::of_run(d, run).is_some_and(|(key, _)| {
        with_state(d, &key, |s| s.left.iter().any(|r| r == run)).unwrap_or(false)
    })
}

/// Adds `ev` to the channel's events with the next `seq` (`s` is the state, under its lock).
fn append(s: &mut State, mut ev: Value) {
    s.seq += 1;
    match ev["kind"].as_str() {
        // `join`: the turn is open since its own start.
        Some("turn_start") if ev["joined"] == true => s.kept_seq = s.seq,
        Some("turn_start") => (s.open, s.kept_seq) = (s.seq, s.seq),
        Some("turn_end") => (s.open, s.kept_seq) = (0, s.seq),
        _ => {}
    }
    ev["seq"] = json!(s.seq);
    ev["at_ms"] = json!(now_ms());
    s.out.push_str(&format!("{ev}\n"));
}

/// One event of channel `key`'s turn, for the page.
pub(crate) fn push(d: &Dirs, key: &str, ev: Value) {
    if let Err(e) = with_state(d, key, |s| append(s, ev)) {
        eprintln!("clio: the page's event was lost: {e}");
    }
}

/// Keeps `text` in the conversation: the page draws it where it came, now and whenever it is opened
/// (`messages`).
fn keep_note(s: &mut State, text: &str) {
    // Its time is its id.
    let at_ms = now_ms().max(s.notes.last().map_or(0, |n| n.at_ms + 1));
    let text = text.to_owned();
    s.notes.push(Note { at_ms, text });
    let over = s.notes.len().saturating_sub(NOTES);
    s.notes.drain(..over);
}

/// `keep_note` in channel `key`, said outside the page's turns.
pub(crate) fn note(d: &Dirs, key: &str, text: &str) {
    let r = with_state(d, key, |s| {
        keep_note(s, text);
        if s.open == 0 {
            // No turn's end to come: every page open on the channel reads its messages again.
            append(s, json!({"kind": "turn_end", "turn": null}));
        }
    });
    if let Err(e) = r {
        eprintln!("clio: a note in the chat was lost: {e}");
    }
}

/// What the chat says of a turn that did not finish: never why, which is in the record.
pub(crate) fn cut_note() -> &'static str {
    words::pick(
        "No pude terminar esto. Escríbeme «sigue» y lo retomo",
        "I could not finish this. Write me «go on» and I take it up again",
    )
}

/// The sign-ins due in channel `key`'s conversation (`Session::sign_ins_due`): its messages end with
/// a button for each until it is signed in (`messages`). Never an address: the page's own dialog
/// starts the sign-in once the person presses it.
pub(crate) fn sign_ins(d: &Dirs, key: &str, names: &[String]) {
    if names.is_empty() {
        return;
    }
    let r = with_state(d, key, |s| {
        for n in names {
            s.sign_ins.insert(n.clone(), now_ms());
        }
        if s.open == 0 {
            // No turn runs to show it: every page open on the channel reads its messages again.
            return append(s, json!({"kind": "turn_end", "turn": null}));
        }
        for n in names {
            append(s, json!({"kind": "card", "sign_in": n}));
        }
    });
    if let Err(e) = r {
        eprintln!("clio: the page's sign-in button was lost: {e}");
    }
}

/// The person approved `p` on the page: Clio goes on with what came of it (`answered`). When its
/// server waits for a sign-in now, that is what comes first: a button in the chat it came from.
/// None for a conversation a marked text holds, nor one a terminal has open, which opens it there
/// itself (`HostSide::sign_ins_due`, `outside_news`).
pub(crate) fn approved(d: &Dirs, p: &Pending) {
    let name = super::super::chat::local::sign_in_of(p).map(|(name, _)| name);
    let Some(name) = name.filter(|n| mcp_login::can_start(d, n)) else {
        // A call that could not run starts no turn, as in the chat.
        return answered(d, p, !clio_toolhost::pending::not_run(p));
    };
    if !marked(d, &p.run)
        && (!held(d, &p.run) || away::working_in(d, &p.run).is_some())
        && let Some((key, _)) = person_channels::of_run(d, &p.run)
    {
        sign_ins(d, &key, &[name]);
    }
}

/// The person's yes on the page ran `p`: what it taught (S-95), one line in the chat it came from.
pub(crate) fn taught(d: &Dirs, p: &clio_toolhost::pending::Pending, always: bool) {
    if let Some(line) = super::super::learned::after(d, p, always)
        && let Some((key, _)) = person_channels::of_run(d, &p.run)
    {
        note(d, &key, &line);
    }
}

/// The person answered `p` on the page (`yes`: it was done; else their no), S-94: what came of it
/// waits for the conversation it was set aside in, for a turn Clio starts by herself (`tick`, or the
/// terminal that holds it) or their next message, whichever is first; a no starts none. Nothing
/// for a conversation a mark holds, one the person left, or one the channel is no longer in.
pub(crate) fn answered(d: &Dirs, p: &Pending, yes: bool) {
    let Some(key) = channel_of(d, &p.run) else {
        return;
    };
    if is_left(d, &key, &p.run) || marked(d, &p.run) {
        return;
    }
    let work = goes_again(d, &key, &p.run);
    let r = with_state(d, &key, |s| {
        // The person is at the page: they answered it there now.
        s.page = true;
        s.word_ms = now_ms();
        s.queue.push(Queued {
            client_id: format!("answer:{}", p.id),
            text: String::new(),
            at_ms: s.word_ms,
            sign_in: None,
            answer: Some(p.id.clone()),
            // Who does a task (S-100) goes on after a no too: nobody writes to them there. One that
            // is over does not begin again for it.
            quiet: !work.unwrap_or(yes),
            idea: None,
            brief: None,
            ..Queued::default()
        });
    });
    if let Err(e) = r {
        eprintln!("clio: the page's answer was not told to Clio: {e}");
    }
}

/// The person did something for the task of channel `key`, in conversation `run`: a limit that stopped
/// it lets it go on (S-47). Whether anybody is on it; `None` for no task's channel.
fn goes_again(d: &Dirs, key: &str, run: &str) -> Option<bool> {
    let on = task_work::task_of(d, key).map(|t| task_work::on(&t))?;
    if on {
        let _ = fs::remove_file(d.runs.join(run).join(STOPPED));
    }
    Some(on)
}

/// Of `items`, the ids of the answers to what conversation `run` set aside: what came of them is
/// for it alone.
pub(crate) fn answers_of<'a>(d: &Dirs, items: &'a [Queued], run: &str) -> Vec<&'a str> {
    let ids: Vec<&str> = items.iter().filter_map(|q| q.answer.as_deref()).collect();
    if ids.is_empty() {
        return ids;
    }
    let all = set_aside(&pending::state(d));
    let here = |id: &&str| all.iter().any(|p| p.id == **id && p.run == run);
    ids.into_iter().filter(here).collect()
}

/// The answers that wait in the channel of conversation `run`: told by the turn that takes them,
/// never as approved elsewhere (`outside_news`).
pub(crate) fn answers_waiting(d: &Dirs, run: &str) -> Vec<String> {
    let ids = |s: &mut State| s.queue.iter().filter_map(|q| q.answer.clone()).collect();
    person_channels::of_run(d, run)
        .and_then(|(key, _)| with_state(d, &key, ids).ok())
        .unwrap_or_default()
}

/// The person is still answering the cards of conversation `run`: only answers wait, their last yes
/// is recent and another item of it waits, or runs.
fn answering(d: &Dirs, run: &str, queue: &[Queued]) -> bool {
    let now = now_ms();
    let yes = (queue.iter().filter(|q| q.yes()).map(|q| q.at_ms)).max();
    (queue.iter().filter(|q| !q.hers())).all(|q| q.answer.is_some())
        && yes.is_some_and(|at| (0..MORE_ANSWERS_MS).contains(&(now - at)))
        && (set_aside(&pending::state(d)).iter())
            .any(|p| p.run == run && p.state == Waiting && now < p.expires_ms)
}

/// The answers among `items`, whose turn does not run, wait for the person's next message.
fn keep_answers(s: &mut State, items: &[Queued]) {
    let answers = items.iter().filter(|q| q.answer.is_some()).cloned();
    s.queue
        .splice(0..0, answers.map(|q| Queued { quiet: true, ..q }));
}

/// Whether a mark of the judge holds conversation `run`: nothing of a sign-in goes on in it (S-70),
/// nor of an answer (S-94).
pub(crate) fn marked(d: &Dirs, run: &str) -> bool {
    pending::suspect_run(d, run) || pending::unjudged_run(d, run)
}

/// The conversations that wait on the sign-in of remote server `name`, or of another it turns on
/// with it (`mcp_login::profile_of`): those whose chat has a button for it (`sign_ins`), by channel
/// and run.
pub(crate) fn waiting_on(d: &Dirs, name: &str) -> Vec<(String, String)> {
    let all = mcp_login::profile_of(d, name);
    let since = now_ms() - SIGN_IN_KEPT_MS;
    let waits = |s: &mut State| {
        let mut due = s.sign_ins.iter();
        due.any(|(n, at)| *at > since && all.contains(n))
    };
    keys(d)
        .into_iter()
        .filter(|k| with_state(d, k, waits).unwrap_or(false))
        .filter_map(|k| channel_head(d, &k).map(|(run, _)| (k, run)))
        .collect()
}

/// The sign-in of remote server `name` ended on the page, well or not (its key given there, or
/// declined, too): each conversation that waited on it hears of it in a turn Clio starts by
/// herself (`away::web`, or the terminal that holds it), as at the terminal
/// (`tui::signed`), once for all it turned on. `before`: those that waited when it began
/// (`waiting_on`), whose button a page open meanwhile may have taken away (`messages`). Nothing for
/// one the person left meanwhile, nor one a mark holds.
pub(crate) fn signed(d: &Dirs, name: &str, before: Vec<(String, String)>) {
    let mut told = waiting_on(d, name);
    told.extend(before);
    told.sort();
    told.dedup();
    let all = mcp_login::profile_of(d, name);
    for (key, run) in told {
        if channel_head(d, &key).is_none_or(|(now, _)| now != run)
            || is_left(d, &key, &run)
            || marked(d, &run)
            || goes_again(d, &key, &run) == Some(false)
        {
            continue;
        }
        let r = with_state(d, &key, |s| {
            s.sign_ins.retain(|n, _| !mcp_login::is_on(d, n));
            let again = |q: &Queued| q.sign_in.as_ref().is_some_and(|n| all.contains(n));
            // The last one says how they are now.
            s.queue.retain(|q| !again(q));
            // The person is at the page: they ended it there now.
            s.page = true;
            s.word_ms = now_ms();
            s.queue.push(Queued {
                client_id: format!("signin:{name}"),
                text: String::new(),
                at_ms: s.word_ms,
                sign_in: Some(name.to_owned()),
                answer: None,
                quiet: false,
                idea: None,
                brief: None,
                ..Queued::default()
            });
        });
        if let Err(e) = r {
            eprintln!("clio: the page's sign-in was not told to Clio: {e}");
        }
    }
}

/// The terminal holds conversation `run`: the sign-ins that ended on the page for it and what the
/// person answered there, taken for its own turn (`Session::signed_in`, `Session::answered`). A
/// page's turn takes them with its messages (`take`).
pub(crate) fn signed_here(d: &Dirs, run: &str) -> Vec<Queued> {
    let Some((key, _)) = person_channels::of_run(d, run) else {
        return vec![];
    };
    let ends = |s: &mut State| -> Vec<Queued> {
        recover(s);
        if answering(d, run, &s.queue) {
            return vec![];
        }
        // An idea waits for the page's own turn.
        let wordless = (s.queue.iter()).filter(|q| q.text.is_empty() && !q.hers());
        wordless.cloned().collect()
    };
    // Looked at first, as in `taken_by`.
    if with_state(d, &key, ends).is_ok_and(|e| e.is_empty()) || channel_of(d, run).is_none() {
        return vec![];
    }
    with_state(d, &key, |s| {
        let all = ends(s);
        s.queue.retain(|q| !all.contains(q));
        all
    })
    .unwrap_or_default()
}

/// The person's message from the page: queued for channel `key`'s next turn. The turn it goes
/// in and the `seq` to read events after; a client id already taken gives what it gave then.
pub(crate) fn queue(d: &Dirs, key: &str, text: &str, client_id: &str) -> Result<(u64, u64), Out> {
    let r = with_state(d, key, |s| {
        // A retry of one whose turn died is answered as what it is now: waiting, or cut off.
        recover(s);
        if let Some(x) = s.seen.iter().find(|x| x.client_id == client_id) {
            return Ok((x.turn, s.seq));
        }
        if s.queue.iter().any(|q| q.client_id == client_id) {
            return Ok((s.next_turn.max(1), s.seq));
        }
        if theirs(s) >= MAX_QUEUED {
            return Err(err(
                429,
                &crate::tr!(
                    "ya esperan {} mensajes en este canal: espera a que Clio los tome",
                    "{} messages already wait in this channel: wait for Clio to take them",
                    MAX_QUEUED
                ),
            ));
        }
        s.queue.push(Queued {
            client_id: client_id.to_owned(),
            text: text.to_owned(),
            at_ms: now_ms(),
            sign_in: None,
            answer: None,
            quiet: false,
            idea: None,
            brief: None,
            ..Queued::default()
        });
        Ok((s.next_turn.max(1), s.seq))
    });
    r.map_err(|e| err(500, &e))?
}

/// The person started idea `n` of Clio's on the page (S-85): it waits for a turn of its own in the
/// channel whose conversation left it, and stays among the open ones until that turn's words go to
/// the model. That channel.
pub(crate) fn begin_idea(d: &Dirs, n: &str) -> Res<String> {
    let (n, _) = suggestions::start(d, n)?;
    let key = suggestions::channel(d, n);
    if away::working_now(d).is_none()
        && channel_head(d, &key).is_some_and(|(run, _)| taken_there(d, &key, &run))
    {
        return Err(crate::tr!(
            "ese chat está abierto en la terminal: empieza la idea allí con /start {n}",
            "that chat is open in the terminal: start the idea there with /start {n}"
        ));
    }
    with_state(d, &key, |s| {
        let its = |q: &Queued| q.idea == Some(n);
        if s.queue.iter().any(its) || s.taken.iter().any(|t| t.of.queued.iter().any(its)) {
            return;
        }
        // The person is at the page: they started it there now.
        s.page = true;
        s.word_ms = now_ms();
        s.queue.push(Queued {
            client_id: format!("idea:{n}"),
            text: String::new(),
            at_ms: s.word_ms,
            sign_in: None,
            answer: None,
            quiet: false,
            idea: Some(n),
            brief: None,
            ..Queued::default()
        });
    })?;
    Ok(key)
}

/// The ideas the person started that are not done, by number: whether a turn works on it now.
pub(crate) fn ideas(d: &Dirs) -> BTreeMap<u32, bool> {
    let of = |s: &mut State| -> Vec<(u32, bool)> {
        let on = (s.taken.iter())
            .filter(|t| wakes::alive(&t.by))
            .filter_map(|t| Some((t.of.idea()?.0, true)));
        let waits = s.queue.iter().filter_map(|q| Some((q.idea?, false)));
        waits.chain(on).collect()
    };
    keys(d)
        .iter()
        .filter_map(|k| with_state(d, k, of).ok())
        .flatten()
        .collect()
}

/// Whether the turn that works in conversation `run` is for an idea, or looks at a task's result: the
/// person's words come first.
pub(crate) fn on_idea(d: &Dirs, run: &str) -> bool {
    let on =
        |s: &mut State| (s.taken.iter()).any(|t| t.of.idea().is_some() || t.of.review().is_some());
    person_channels::of_run(d, run).is_some_and(|(key, _)| with_state(d, &key, on).unwrap_or(false))
}

/// What waits for channel `key`'s next turn, taken for turn `turn` (said in a `turn_start`
/// event); `None` when nothing waits. An idea goes alone, once nothing else waits: its turn is
/// Clio's own, never one with the person's words in it. The events file is cut here when it grew
/// too big.
pub(crate) fn take(d: &Dirs, key: &str) -> Res<Option<Taken>> {
    with_state(d, key, |s| {
        let first = waits(s)?;
        trim(d, key);
        let turn = s.next_turn.max(1);
        s.next_turn = turn + 1;
        let (queued, later) =
            (std::mem::take(&mut s.queue).into_iter()).partition(|q| match first.hers() {
                true => *q == first,
                false => !q.hers(),
            });
        s.queue = later;
        let t = Taken { turn, queued };
        if !t.no_words() {
            s.page = true;
            s.word_ms = now_ms();
        }
        for id in t.ids() {
            s.seen.push(Seen {
                client_id: id.to_owned(),
                turn,
            });
        }
        let over = s.seen.len().saturating_sub(SEEN);
        s.seen.drain(..over);
        // Their words too: a page that did not send them (another device, the terminal) shows them.
        let ev =
            json!({"kind": "turn_start", "turn": turn, "client_ids": t.ids(), "text": t.text()});
        append(s, ev);
        s.taken.push(Took {
            of: t.clone(),
            by: wakes::me(),
            sent: false,
        });
        Some(t)
    })
}

/// Whether the person's words wait in channel `key`, for the turn that runs there (`join`).
pub(crate) fn wrote(d: &Dirs, key: &str) -> bool {
    with_state(d, key, |s| theirs(s) > 0).unwrap_or(false)
}

/// What the person wrote in channel `key` since turn `turn` took its messages, taken for that same
/// turn: their words, `None` when nothing waits. The page is told as at a turn's start, marked
/// (`joined`): the turn's own start stays the first.
pub(crate) fn join(d: &Dirs, key: &str, turn: u64) -> Option<String> {
    with_state(d, key, |s| {
        let at = s.taken.iter().position(|t| t.of.turn == turn)?;
        let (queued, later) = (std::mem::take(&mut s.queue).into_iter())
            .partition::<Vec<_>, _>(|q| !q.text.is_empty());
        s.queue = later;
        if queued.is_empty() {
            return None;
        }
        (s.page, s.word_ms) = (true, now_ms());
        for q in &queued {
            s.seen.push(Seen {
                client_id: q.client_id.clone(),
                turn,
            });
        }
        let t = Taken { turn, queued };
        let text = t.text();
        let ev = json!({"kind": "turn_start", "turn": turn, "joined": true,
            "client_ids": t.ids(), "text": text});
        append(s, ev);
        s.taken[at].of.queued.extend(t.queued);
        Some(text)
    })
    .unwrap_or_else(|e| {
        eprintln!("clio: what the person wrote meanwhile waits for its own turn: {e}");
        None
    })
}

/// The next thing Clio asks of who works in channel `key` (`hand`), if one waits (`first`), taken for
/// turn `turn`.
pub(crate) fn join_brief(d: &Dirs, key: &str, turn: u64) -> Option<String> {
    with_state(d, key, |s| {
        let at = s.taken.iter().position(|t| t.of.turn == turn)?;
        let i = s.queue.iter().position(|q| q.brief.is_some())?;
        let q = s.queue.remove(i);
        let text = q.brief.as_ref().map(|b| b.text.clone());
        s.taken[at].of.queued.push(q);
        text
    })
    .unwrap_or_else(|e| {
        eprintln!("clio: what was asked meanwhile waits for its own turn: {e}");
        None
    })
}

/// Whether something Clio asks of who works in channel `key` waits (`join_brief`).
pub(crate) fn asked(d: &Dirs, key: &str) -> bool {
    with_state(d, key, |s| s.queue.iter().any(|q| q.brief.is_some())).unwrap_or(false)
}

/// Turn `t` with all it took, what the person wrote while it worked (`join`) too.
pub(crate) fn whole(d: &Dirs, key: &str, t: &Taken) -> Taken {
    let its = |s: &mut State| {
        s.taken
            .iter()
            .find(|x| x.of.turn == t.turn)
            .map(|x| x.of.clone())
    };
    (with_state(d, key, its).ok().flatten()).unwrap_or_else(|| t.clone())
}

/// The words of `t` go to the model now. Kept first, for from here on only `recover` may send them
/// again; an error (it could not be kept, or the messages wait again already) keeps them from going.
/// Of an idea, the chat says that she began.
pub(crate) fn sent(d: &Dirs, key: &str, t: &Taken) -> Res<()> {
    if t.queued.is_empty() {
        return Ok(());
    }
    let begun = (t.idea().filter(|(_, again)| !again))
        .and_then(|(n, _)| suggestions::get(d, n))
        .map(|i| {
            let title = sanitize::line(&i.title);
            crate::tr!("Ya empecé: {title}", "On it: {title}")
        });
    with_state(d, key, |s| {
        let before = s.taken.iter().find(|x| x.of.turn == t.turn);
        let again = before.is_some_and(|x| x.sent);
        // With what joined it since.
        let of = before.map_or_else(|| t.clone(), |x| x.of.clone());
        if !over(s, t) {
            return Err("the page's message waits again: not sent".to_owned());
        }
        if let Some(text) = begun.filter(|_| !again) {
            keep_note(s, &text);
            // While the turn runs its event has it (`messages`).
            append(s, json!({"kind": "note", "turn": t.turn, "text": text}));
        }
        s.taken.push(Took {
            of,
            by: wakes::me(),
            sent: true,
        });
        Ok(())
    })?
}

/// The lines of a file of events, the last one first.
fn newest_first(p: &PathBuf) -> Vec<Value> {
    let text = fs::read_to_string(p).unwrap_or_default();
    (text.lines().rev())
        .map(|l| serde_json::from_str(l).unwrap_or_default())
        .collect()
}

/// The ids of the messages that joined turn `turn` (`join`) of which nothing had come yet.
fn joined_unread(events: &PathBuf, turn: u64) -> Vec<Value> {
    let last = (newest_first(events).into_iter()).find(|v| {
        matches!(
            v["kind"].as_str(),
            Some("turn_start" | "text_delta" | "tool" | "card")
        )
    });
    last.filter(|v| v["turn"] == turn && v["joined"] == true)
        .and_then(|v| v["client_ids"].as_array().cloned())
        .unwrap_or_default()
}

/// Whether anything came of turn `turn`: by the events, a word of Clio's or a tool; by the host's
/// log, which has each action before it runs, any since the turn began, whoever's. One whose start
/// is not there any more may have.
fn anything_came([events, acts]: &[PathBuf; 2], turn: u64) -> bool {
    for v in newest_first(events) {
        match v["kind"].as_str() {
            Some("turn_start") if v["turn"] == turn && v["joined"] != true => {
                let since = v["at_ms"].as_i64();
                return newest_first(acts)
                    .iter()
                    .any(|l| l["at_ms"].as_i64() >= since);
            }
            Some("text_delta" | "tool" | "card") => return true,
            _ => {}
        }
    }
    true
}

/// The turns whose process died (killed, the machine restarted) end here. One whose words had not
/// gone to the model, or of which nothing had come yet, gives them back (a new conversation is not
/// on disk before the first answer: there they would be lost); `MAX_DEATHS` of those in a row, and
/// they are left as not sent, not tried for ever. Any other may have acted on them: it ends as one
/// that did not finish, and goes on only if the person says so; what joined it last (`join`), of which
/// nothing came, waits again. What waits then is only what this Clio knows:
/// an item with no words and of no kind of its own, which a newer one left, is dropped.
fn recover(s: &mut State) {
    let (alive, dead): (Vec<_>, Vec<_>) = std::mem::take(&mut s.taken)
        .into_iter()
        .partition(|t| wakes::alive(&t.by));
    s.taken = alive;
    // The last one first: the first one's messages are left first.
    for Took { of: t, sent, .. } in dead.into_iter().rev() {
        if sent && (t.queued.is_empty() || anything_came(&s.traces, t.turn)) {
            s.died = 0;
            // A task goes on by itself (`cli::task_work`).
            if !t.of_task() {
                keep_note(s, cut_note());
                s.died_now = true;
            }
            let unread = joined_unread(&s.traces[0], t.turn);
            append(
                s,
                json!({"kind": "turn_end", "turn": t.turn, "outcome": "stopped"}),
            );
            let queued = (t.queued.into_iter())
                .filter(|q| unread.iter().any(|id| *id == q.client_id))
                .collect();
            let back = Taken {
                turn: t.turn,
                queued,
            };
            forget(s, &back);
            s.queue.splice(0..0, back.queued);
            continue;
        }
        s.died += 1;
        if s.died < MAX_DEATHS {
            give_back(s, t);
            continue;
        }
        s.died = 0;
        let why = words::pick(
            "Clio no pudo empezar: se cortó 3 veces",
            "Clio could not start: she was cut off 3 times",
        );
        if !t.no_words() {
            append(s, not_sent(&t, why));
        } else if !t.of_task() && (t.idea().is_some() || t.brief().is_some()) {
            keep_note(s, cut_note());
        }
        forget(s, &t);
        keep_answers(s, &t.queued);
        append(
            s,
            json!({"kind": "turn_end", "turn": t.turn, "outcome": "not_run"}),
        );
    }
    s.queue
        .retain(|q| !q.text.is_empty() || q.sign_in.is_some() || q.answer.is_some() || q.hers());
}

/// The messages of `t` never reached the model: sent again with their ids, they are taken.
fn forget(s: &mut State, t: &Taken) {
    let ids = t.ids();
    s.seen.retain(|x| !ids.contains(&x.client_id.as_str()));
}

/// The messages of `t` wait again, first.
fn give_back(s: &mut State, t: Taken) {
    forget(s, &t);
    append(
        s,
        json!({"kind": "turn_end", "turn": t.turn, "outcome": "waiting"}),
    );
    s.queue.splice(0..0, t.queued);
}

/// Takes turn `t` out of `taken`. Whether its messages were still its own (given back, they are
/// not): `seen` says it, which a Clio 0.21.0 still open keeps when it writes the state again
/// without `taken`.
fn over(s: &mut State, t: &Taken) -> bool {
    s.taken.retain(|x| x.of.turn != t.turn);
    let ids = t.ids();
    (s.seen.iter()).any(|x| x.turn == t.turn && ids.contains(&x.client_id.as_str()))
}

/// A turn of the terminal's own in channel `key` (the person typed `text`, or Clio goes on: empty)
/// begins: its `turn_start`, for the page.
pub(crate) fn begin(d: &Dirs, key: &str, text: &str) -> Res<Taken> {
    with_state(d, key, |s| {
        recover(s);
        trim(d, key);
        let turn = s.next_turn.max(1);
        s.next_turn = turn + 1;
        let mut ev = json!({"kind": "turn_start", "turn": turn, "client_ids": []});
        if !text.trim().is_empty() {
            s.page = false;
            s.word_ms = now_ms();
            ev["text"] = json!(text);
        }
        append(s, ev);
        Taken {
            turn,
            queued: vec![],
        }
    })
}

/// The channel whose conversation run `run` is now (its current session, or the one starting:
/// a channel's first, or one renewed whose Pi file comes with its first reply), if any: the
/// terminal's turns there are the page's to see.
pub(crate) fn channel_of(d: &Dirs, run: &str) -> Option<String> {
    let (key, _) = person_channels::of_run(d, run)?;
    (channel_head(d, &key).is_some_and(|(r, _)| r == run)
        || starting(d, &key).as_deref() == Some(run))
    .then_some(key)
}

/// The terminal holds conversation `run`: what the page left for its channel, taken for its next
/// turn as an away turn takes it (`take`). `None` when nothing waits or the run is no channel's.
pub(crate) fn taken_by(d: &Dirs, run: &str) -> Res<Option<(String, Taken)>> {
    let Some((key, _)) = person_channels::of_run(d, run) else {
        return Ok(None);
    };
    // Looked at first: once a second, nothing more when nothing waits (an idea does for the page's
    // own turn).
    if with_state(d, &key, waits)?.is_none_or(|q| q.hers()) || channel_of(d, run).is_none() {
        return Ok(None);
    }
    Ok(take(d, &key)?.map(|t| (key, t)))
}

/// How often the terminal looks whether the page asked to stop the turn it runs.
const STOP_LOOK: Duration = Duration::from_secs(1);

/// The terminal's turn number `n` of channel `key`, run by `run`: `cut` is called once if the page
/// asks to stop that turn (`stop`) before it ends.
pub(crate) fn stoppable<R>(
    d: &Dirs,
    (key, n): (&str, u64),
    cut: impl FnOnce() + Send,
    run: impl FnOnce() -> R,
) -> R {
    std::thread::scope(|sc| {
        let (ends, ended) = mpsc::channel::<()>();
        sc.spawn(move || {
            while ended.recv_timeout(STOP_LOOK) == Err(RecvTimeoutError::Timeout) {
                if with_state(d, key, |s| s.stop == n).unwrap_or(false) {
                    return cut();
                }
            }
        });
        // Dropped as the turn ends, a panic too: the looker ends at once.
        let _ends = ends;
        run()
    })
}

/// The run of channel `key`'s conversation, its current session or the one starting, if `works`.
fn run_where(d: &Dirs, key: &str, works: impl Fn(&String) -> bool) -> Option<String> {
    channel_head(d, key)
        .map(|(r, _)| r)
        .filter(&works)
        .or_else(|| starting(d, key).filter(works))
}

/// The page's turn (an away run) working in channel `key`'s conversation now: its run.
pub(crate) fn page_turn(d: &Dirs, key: &str) -> Option<String> {
    run_where(d, key, |r| away::working_in(d, r).as_deref() == Some("web"))
}

/// How often `follow` reads the events, and how long it waits for a `turn_end` once the turn's
/// process is gone (it writes it as it leaves).
const FOLLOW_STEP: Duration = Duration::from_millis(300);
const FOLLOW_GRACE: Duration = Duration::from_secs(3);

/// The page's turn in channel `key` (`page_turn`): its events, from its `turn_start`, to `each`
/// as they come, until its `turn_end`, `gone` (the chat left), or a few seconds after its process
/// ended without one.
pub(crate) fn follow(d: &Dirs, key: &str, gone: &dyn Fn() -> bool, each: &mut dyn FnMut(Value)) {
    // From the running turn's start; none begun yet: only what comes.
    let mut after = with_state(d, key, |s| s.open.checked_sub(1).unwrap_or(s.seq)).unwrap_or(0);
    let mut ended: Option<Instant> = None;
    loop {
        let on = page_turn(d, key).is_some();
        for e in events_after(d, key, after).0 {
            after = e["seq"].as_u64().unwrap_or(after);
            let end = e["kind"] == "turn_end";
            each(e);
            if end {
                return;
            }
        }
        if gone() || (!on && ended.get_or_insert_with(Instant::now).elapsed() > FOLLOW_GRACE) {
            return;
        }
        std::thread::sleep(FOLLOW_STEP);
    }
}

/// A turn that could not take the conversation after all (another held it): its messages wait
/// again, first, for the next.
pub(crate) fn put_back(d: &Dirs, key: &str, t: Taken) {
    let r = with_state(d, key, |s| {
        if over(s, &t) {
            give_back(s, t);
        }
    });
    if let Err(e) = r {
        eprintln!("clio: the page's messages wait for this process to end: {e}");
    }
}

/// Keeps the last `KEEP_EVENTS` lines of a big events file (their `seq` with them).
fn trim(d: &Dirs, key: &str) {
    let p = events_file(d, key);
    if fs::metadata(&p).map_or(0, |m| m.len()) <= EVENTS_CAP {
        return;
    }
    let text = fs::read_to_string(&p).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let kept = lines[lines.len().saturating_sub(KEEP_EVENTS)..].join("\n") + "\n";
    let tmp = p.with_extension("tmp");
    if super::super::write_private(&tmp, kept.as_bytes()).is_ok() {
        let _ = fs::rename(&tmp, &p);
    }
}

/// What a turn's event is for the page (`None`: nothing it shows): Clio's words as they come, a
/// tool by its name only (its arguments may hold anything) and, of a call to one of the person's
/// apps, which one (`app_of`), scrubbed of keys, and her reaction.
pub(crate) fn event_of(e: &Event, s: &Scrubber) -> Option<Value> {
    match e {
        Event::MessageUpdate {
            kind,
            delta: Some(t),
            ..
        } if kind == "text_delta" => Some(json!({"kind": "text_delta", "text": s.scrub(t)})),
        Event::ToolStart { name, args, .. } => {
            let app = (args["server"].as_str().filter(|_| name == "mcp_call")).and_then(app_of);
            let mut ev = json!({"kind": "tool", "name": sanitize::line(name), "state": "start"});
            if let Some(app) = app {
                ev["app"] = json!(app);
            }
            Some(ev)
        }
        Event::ToolEnd { name, is_error, .. } => Some(json!({
            "kind": "tool", "name": sanitize::line(name), "state": "end", "error": is_error,
        })),
        Event::MessageEnd(m) if m.role == "assistant" && is_reaction(&m.text) => {
            Some(json!({"kind": "reaction", "text": m.text.trim()}))
        }
        _ => None,
    }
}

/// The person's apps the page names, in its order: what Clio reads as she works, and where her
/// answer came from.
const APPS: [&str; 3] = ["gmail", "google-calendar", "google-drive"];

/// The app server `server` is, a second account's too (`gmail-trabajo`).
fn app_of(server: &str) -> Option<&'static str> {
    APPS.into_iter().find(|a| {
        server
            .strip_prefix(a)
            .is_some_and(|r| r.is_empty() || r.starts_with('-'))
    })
}

/// How an away run of the page ended, for its events (`Busy` gives its messages back first).
pub(crate) fn ended(d: &Dirs, key: &str, t: Taken, o: &away::Outcome) {
    use away::Outcome as O;
    let t = whole(d, key, &t);
    // Kept on its task before the turn is over here: the next look at it finds how it went.
    if let Some(id) = t.review() {
        task_work::reviewed(d, id, o);
    }
    task_work::ended(d, key, o);
    let outcome = match o {
        O::Busy => return put_back(d, key, t),
        O::Done => "done",
        O::Left(_) => "left",
        // Its words are in the conversation: nothing to send again.
        o if o.unfinished() => "stopped",
        O::Stopped(_) | O::Failed(_) => {
            push(d, key, json!({"kind": "note", "text": away::you_stopped()}));
            "stopped"
        }
        // The person wrote while she worked on an idea: it goes on after them.
        O::Yielded if t.queued.iter().any(Queued::hers) => "yielded",
        O::Yielded => {
            let text = words::pick(
                "la terminal tomó el canal: Clio paró al terminar lo que hacía",
                "the terminal took the channel: Clio stopped once done with what she was doing",
            );
            push(d, key, json!({"kind": "note", "text": text}));
            "yielded"
        }
        O::NotRun(why) | O::Withheld(why) => {
            // Its text will not be let through, however often it is tried.
            if let (O::Withheld(_), Some((n, _))) = (o, t.idea()) {
                let _ = suggestions::hide(d, &n.to_string());
            }
            failed(d, key, &t, why);
            "not_run"
        }
        O::Gone => {
            failed(d, key, &t, "its conversation is gone");
            "not_run"
        }
    };
    let r = with_state(d, key, |s| {
        if let Some(b) = t.brief().filter(|b| b.go.is_none()) {
            s.asker = Some(b.from.clone());
        }
        over(s, &t);
        s.died = 0;
        if outcome == "not_run" {
            forget(s, &t);
            keep_answers(s, &t.queued);
        }
        if outcome == "yielded" {
            let ideas = t.queued.iter().filter(|q| q.hers()).cloned();
            s.queue
                .splice(0..0, ideas.map(|q| Queued { again: true, ..q }));
        }
        if o.unfinished() && !t.of_task() {
            keep_note(s, cut_note());
        }
        append(
            s,
            json!({"kind": "turn_end", "turn": t.turn, "outcome": outcome}),
        );
    });
    if let Err(e) = r {
        eprintln!("clio: the end of the page's turn was lost: {e}");
    }
    if outcome != "yielded" {
        tell_asker(d, key, outcome);
    }
}

/// The author of the document of channel `key` ended a turn: the conversation that waits for what it
/// asked is told how it went (S-99), again once it is written when it waited for the person's yes.
fn tell_asker(d: &Dirs, key: &str, outcome: &str) {
    let Some(doc) = person_channels::doc_of(d, key) else {
        return;
    };
    let waits = outcome == "left" && doc.writing();
    let asker = with_state(d, key, |s| match waits {
        true => s.asker.clone(),
        false => s.asker.take(),
    });
    let Ok(Some(from)) = asker else {
        return;
    };
    let title = sanitize::line(&doc.title);
    let text = if waits {
        crate::tr!(
            "Para escribir «{title}» necesito tu visto bueno: está en Tareas",
            "To write «{title}» I need your yes: it is in Tasks"
        )
    } else if matches!(outcome, "done" | "left") && !doc.writing() {
        crate::tr!(
            "«{title}» está listo en Artefactos",
            "«{title}» is ready in Artifacts"
        )
    } else {
        crate::tr!(
            "No pude terminar «{title}». Ábrelo en Artefactos para intentarlo otra vez",
            "I could not finish «{title}». Open it in Artifacts to try again"
        )
    };
    let there = channels::get(&person_channels::dir(d), &from).is_some_and(|c| !c.archived);
    note(d, if there { &from } else { MAIN }, &text);
}

/// Hands `brief`, Clio's own words in channel `from`, to the author of a document (S-99), or to who
/// does a task (S-100, `go`), in its channel `key`.
pub(crate) fn hand(d: &Dirs, key: &str, from: &str, brief: &str, go: Option<Go>) -> Res<()> {
    with_state(d, key, |s| {
        if s.queue.iter().filter(|q| q.brief.is_some()).count() >= MAX_QUEUED {
            return Err(format!("{MAX_QUEUED} briefs already wait there"));
        }
        // What it does is told on the page, where the document is.
        (s.page, s.word_ms) = (true, now_ms());
        s.queue.push(Queued {
            client_id: format!("doc:{:x}-{}", now_ms(), s.next_turn),
            text: String::new(),
            at_ms: now_ms(),
            sign_in: None,
            answer: None,
            quiet: false,
            idea: None,
            brief: Some(Brief {
                text: brief.to_owned(),
                from: from.to_owned(),
                go,
            }),
            ..Queued::default()
        });
        Ok(())
    })?
}

/// The result of task `id` is to be looked at in channel `key` (S-100).
pub(crate) fn ask_look(d: &Dirs, key: &str, id: &str) -> Res<()> {
    with_state(d, key, |s| {
        s.queue.push(Queued {
            client_id: format!("review:{id}-{:x}", now_ms()),
            at_ms: now_ms(),
            review: Some(id.to_owned()),
            ..Queued::default()
        });
    })
}

/// Whether the look at task `id` waits or runs in channel `key`.
pub(crate) fn reviewing(d: &Dirs, key: &str, id: &str) -> bool {
    let of = |q: &Queued| q.review.as_deref() == Some(id);
    // A state that cannot be read now is no look that ended.
    with_state(d, key, |s| {
        recover(s);
        s.queue.iter().any(of) || s.taken.iter().any(|t| t.of.queued.iter().any(of))
    })
    .unwrap_or(true)
}

/// Channel `key`'s work stops now, and what waits there goes (S-100).
pub(crate) fn halt(d: &Dirs, key: &str) {
    let _ = stop(d, key);
}

/// The servers whose sign-in channel `key`'s conversation waits on now (`sign_ins`).
pub(crate) fn due_sign_ins(d: &Dirs, key: &str) -> Vec<String> {
    let since = now_ms() - SIGN_IN_KEPT_MS;
    let due = |s: &mut State| {
        (s.sign_ins.iter())
            .filter(|(n, at)| **at > since && mcp_login::waits_now(d, n))
            .map(|(n, _)| n.clone())
            .collect()
    };
    with_state(d, key, due).unwrap_or_default()
}

/// Whether the conversation of channel `key` is there to go on with: a session, or one that starts.
pub(crate) fn alive(d: &Dirs, key: &str) -> bool {
    channel_head(d, key).is_some() || busy(d, key)
}

/// The turn did not run: why, and which messages it carried (the page has their words); with none
/// of the person's there is nothing for them to send again, and only the log says it.
fn failed(d: &Dirs, key: &str, t: &Taken, why: &str) {
    for i in (t.queued.iter()).filter_map(|q| suggestions::get(d, q.idea?)) {
        let title = sanitize::line(&i.title);
        // Hidden: `ended` left it for good.
        let text = if i.hidden_ms.is_some() {
            crate::tr!(
                "Dejé «{title}»: al revisarla no me pareció segura",
                "I left «{title}»: looking at it again, it did not seem safe"
            )
        } else {
            crate::tr!(
                "No pude empezar «{title}». Sigue en Tareas para intentarlo otra vez",
                "I could not start «{title}». It is still in Tasks, to try again"
            )
        };
        note(d, key, &text);
    }
    if t.no_words() {
        eprintln!("clio: what the person did on the page was not told to Clio: {why}");
        return;
    }
    // A failure of Pi's to start is Clio's own business: the reason goes to the log. Any other (a
    // locked vault) is the person's to settle.
    if why
        .strip_prefix(away::NOT_OPEN)
        .is_some_and(|e| e.starts_with(": Pi "))
    {
        eprintln!(
            "clio: a turn of the page did not start: {}",
            sanitize::line(why)
        );
        let again = words::pick(
            "Clio no pudo empezar ahora. Envíalo otra vez en un momento",
            "Clio could not start now. Send it again in a moment",
        );
        push(d, key, not_sent(t, again));
        return;
    }
    push(d, key, not_sent(t, why));
}

fn not_sent(t: &Taken, why: &str) -> Value {
    json!({"kind": "error", "turn": t.turn, "text": sanitize::line(why), "client_ids": t.ids()})
}

/// The events of channel `key` after `seq`, and whether some of those were cut away.
fn events_after(d: &Dirs, key: &str, after: u64) -> (Vec<Value>, bool) {
    let text = fs::read_to_string(events_file(d, key)).unwrap_or_default();
    let all: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let first = all.first().and_then(|v| v["seq"].as_u64()).unwrap_or(1);
    let gap = after + 1 < first && after > 0;
    let out = all
        .into_iter()
        .filter(|v| v["seq"].as_u64().is_some_and(|s| s > after))
        .take(MAX_EVENTS)
        .collect();
    (out, gap)
}

/// Whether the run folder's session lock is held now (looked at, not kept).
pub(crate) fn held(d: &Dirs, run: &str) -> bool {
    fs::File::open(d.runs.join(run).join("session.lock")).is_ok_and(|f| !super::super::lock_now(&f))
}

/// The channels that have a state here.
fn keys(d: &Dirs) -> Vec<String> {
    fs::read_dir(dir(d))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|n| n.strip_suffix(".json").map(str::to_owned))
        .filter(|k| channels::valid_name(k))
        .collect()
}

/// Whether a message of the person's waits on the page for its turn.
pub(crate) fn any_waits(d: &Dirs) -> bool {
    let said = |s: &mut State| waits(s).is_some() && theirs(s) > 0;
    (keys(d).iter())
        .any(|k| !person_channels::is_hidden(d, k) && with_state(d, k, said).unwrap_or(false))
}

/// Whether another holds conversation `run` of channel `key` (the terminal). One left behind whose
/// summary is being saved keeps nobody waiting.
fn taken_there(d: &Dirs, key: &str, run: &str) -> bool {
    held(d, run) && !(closer_alive(&d.runs.join(run)) && is_left(d, key, run))
}

/// How many messages of the person's wait.
fn theirs(s: &State) -> usize {
    s.queue.iter().filter(|q| !q.text.is_empty()).count()
}

/// The first message that waits for a turn, those of a turn that died among them; an idea only when
/// nothing else does. None when all that waits starts no turn by itself (`Queued::quiet`).
fn waits(s: &mut State) -> Option<Queued> {
    recover(s);
    (s.queue.iter().filter(|q| !q.quiet))
        .min_by_key(|q| q.hers())
        .cloned()
}

/// The page's turns: for each channel whose messages wait, its turn started apart when nothing
/// else holds its conversation (another away run, the terminal) and it was not started just now
/// for the same first message (`kicked`; the same one sent again is another). One at a time, as
/// away runs are. A start that fails says why and drops what waited. A turn Clio began herself gives
/// way to them and to the person's yes, not to the end of a sign-in, which is told once that turn
/// ends; one for an idea, to their words and their yes, and it goes on after them (`ended`). After a
/// limit cut one there, a sign-in's end and a yes go with the person's next message.
/// Whether nothing waits nor works: a new channel may begin (`away::initiative`).
pub(crate) fn tick(
    d: &Dirs,
    kicked: &mut HashMap<String, (Instant, Queued)>,
    start: Start,
) -> bool {
    // Every channel is looked at, also while a turn runs: one that died is closed now.
    let (mut words, mut idea) = (false, false);
    // Who writes a document or does a task works beside the rest (`away::lane`), and holds nobody.
    let mut authors = vec![];
    let mut waiting: Vec<(String, Queued, Vec<Queued>)> = keys(d)
        .into_iter()
        .filter_map(|key| {
            let look = |s: &mut State| (waits(s), theirs(s) > 0, s.queue.clone());
            let (first, said, queue) = with_state(d, &key, look).ok()?;
            idea |= queue.iter().any(|q| q.idea.is_some() || q.review.is_some());
            let first = first.filter(|q| !kept_back(d, &key, q, said))?;
            if person_channels::is_hidden(d, &key) {
                authors.push((key, first, queue));
                return None;
            }
            words |= said || queue.iter().any(Queued::yes);
            Some((key, first, queue))
        })
        .collect();
    let mut on = HashSet::new();
    if !authors.is_empty() {
        on.extend(away::authors_now(d));
        // One started a moment ago took nothing yet.
        let starts = |(k, first, _): &&(String, Queued, Vec<Queued>)| {
            (kicked.get(k)).is_some_and(|(t, q)| q == first && t.elapsed() < KICK_AGAIN)
        };
        on.extend(authors.iter().filter(starts).map(|(k, ..)| k.clone()));
    }
    for (key, first, queue) in authors {
        if on.len() < away::MAX_AUTHORS && !on.contains(&key) {
            on.insert(key.clone());
            begin_turn(d, key, first, &queue, kicked, start);
        }
    }
    if away::working_now(d).is_some() {
        if words || idea {
            away::initiative::give_way(d, words);
        }
        return false;
    }
    if waiting.is_empty() {
        return true;
    }
    // Any channel's words before any idea.
    waiting.sort_by_key(|(_, first, _)| first.hers());
    for (key, first, queue) in waiting {
        if begin_turn(d, key, first, &queue, kicked, start) {
            return false;
        }
    }
    false
}

/// Whether `first`, which waits in channel `key`, starts no turn: a limit cut one there, and it goes
/// with the person's next message (`said`: one waits).
fn kept_back(d: &Dirs, key: &str, first: &Queued, said: bool) -> bool {
    !said
        && !first.hers()
        && channel_head(d, key).is_some_and(|(run, _)| d.runs.join(run).join(STOPPED).exists())
}

/// Starts the turn of what waits in channel `key` (`first`, of `queue`), unless its conversation is
/// held or it was started just now. Whether it did.
fn begin_turn(
    d: &Dirs,
    key: String,
    first: Queued,
    queue: &[Queued],
    kicked: &mut HashMap<String, (Instant, Queued)>,
    start: Start,
) -> bool {
    if (kicked.get(&key)).is_some_and(|(t, q)| *q == first && t.elapsed() < KICK_AGAIN)
        || channel_head(d, &key).is_some_and(|(run, _)| {
            taken_there(d, &key, &run) || answering(d, &run, queue)
        })
        // A session of the channel that the terminal is starting, not listed yet.
        || starting(d, &key).is_some()
    {
        return false;
    }
    kicked.insert(key.clone(), (Instant::now(), first));
    if let Err(e) = start(d, &key, &away::AwayWhy::Web) {
        let dropped = with_state(d, &key, |s| {
            let queued = std::mem::take(&mut s.queue);
            keep_answers(s, &queued);
            Taken {
                turn: s.next_turn.max(1),
                queued,
            }
        });
        if let Ok(t) = dropped {
            failed(d, &key, &t, &e);
            if let Some(b) = t.brief() {
                let _ = with_state(d, &key, |s| s.asker = Some(b.from.clone()));
                tell_asker(d, &key, "not_run");
            }
        }
    }
    true
}

// ---- the API ----------------------------------------------------------------------------------

type Out = (u16, Value);

fn err(status: u16, why: &str) -> Out {
    (status, json!({ "error": sanitize::multiline(why) }))
}

fn said(r: Res<String>) -> Out {
    match r {
        Ok(t) => (200, json!({ "said": sanitize::multiline(&t) })),
        Err(e) => err(422, &e),
    }
}

fn not_found() -> Out {
    err(404, words::pick("no existe", "not found"))
}

/// A query's value of `name`, if any.
fn param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix(name)?.strip_prefix('='))
}

/// `/api/channels…`: `None` for any other address.
pub(crate) fn route(d: &Dirs, method: &str, path: &str, query: &str, body: &Value) -> Option<Out> {
    let rest = path
        .strip_prefix("/api/channels")
        .filter(|r| r.is_empty() || r.starts_with('/'))?;
    let w: Vec<&str> = rest.split('/').skip(1).collect();
    let kept = w
        .first()
        .and_then(|k| channels::get(&person_channels::dir(d), k));
    // Clio's own work (S-99, S-100) is written in, read and stopped, and nothing else of a channel's.
    // One that closed is only read; a document's, not even that.
    if let ([_, verb], Some(c)) = (w.as_slice(), kept.as_ref().filter(|c| c.hidden())) {
        let reads = matches!(*verb, "messages" | "events" | "file");
        if c.archived && c.task.is_some() && *verb == "send" {
            let why = crate::tr!(
                "esa tarea ya está cerrada: pídelo en el chat",
                "that task is closed: ask for it in the chat"
            );
            return Some(err(422, &why));
        }
        if !(reads || !c.archived && matches!(*verb, "send" | "files" | "stop")) {
            return Some(not_found());
        }
    }
    // A page opened for the first time asks for `principal` before the list, which is what makes it.
    if let [key, ..] = w.as_slice()
        && kept.is_none_or(|c| c.doc.is_some() && c.archived)
        && person_channels::all(d).iter().all(|c| c.key != **key)
    {
        return Some(not_found());
    }
    Some(match (method, w.as_slice()) {
        ("GET", []) => (200, list(d)),
        ("POST", []) => create(d, body),
        ("POST", ["principal", "order"]) => order(d, body),
        ("POST", [key, "edit"]) => edit(d, key, body),
        ("POST", [key, "unread"]) => {
            // Read before anything was ever said in it.
            match with_state(d, key, |s| s.read_ms = 0) {
                Ok(()) => (200, json!({ "said": "ok" })),
                Err(e) => err(500, &e),
            }
        }
        ("POST", [key, "delete"]) => delete(d, key, body),
        ("POST", [key, verb @ ("rename" | "archive" | "unarchive")]) => act(d, key, verb, body),
        ("GET", [key, "messages"]) => messages(d, key, query),
        ("POST", [key, "send"]) => send(d, key, body),
        ("POST", [_, "files"]) => match str_field(body, "upload").filter(|i| valid_id(i)) {
            Some(id) => files::put(d, id, body),
            None => err(400, "upload: 1 to 64 of a-z, A-Z, 0-9, - and _"),
        },
        ("GET", [_, "file"]) => files::show(d, param(query, "name")),
        ("GET", [key, "events"]) => match param(query, "after").map(str::parse::<u64>) {
            None => events(d, key, 0),
            Some(Ok(n)) => events(d, key, n),
            Some(Err(_)) => err(400, "after: a number"),
        },
        ("POST", [key, "stop"]) => {
            task_work::stop(d, key);
            stop(d, key)
        }
        ("POST", [key, "new"]) => new_session(d, key, &super::super::tui::hand_summary),
        _ => not_found(),
    })
}

/// The channel's current session, and whether a turn runs in it now: an away run's, or one the
/// terminal began (its `turn_start` with no end yet, while the terminal holds the conversation).
fn where_is(d: &Dirs, key: &str) -> (Option<(String, String)>, bool) {
    let head = channel_head(d, key);
    let away = head
        .as_ref()
        .and_then(|(run, _)| away::working_in(d, run))
        // The judge reading what it left unread is no turn.
        .is_some_and(|why| why != away::READ);
    let running = away
        || (with_state(d, key, |s| s.open != 0).unwrap_or(false)
            && (head.as_ref().is_some_and(|(run, _)| held(d, run)) || starting(d, key).is_some()));
    (head, running)
}

/// Whether Clio works in the channel now, or will as soon as she can: a message waits there.
pub(crate) fn busy(d: &Dirs, key: &str) -> bool {
    // One that took its messages a moment ago may have no session yet.
    let on = |s: &mut State| (waits(s), theirs(s) > 0, !s.taken.is_empty());
    where_is(d, key).1
        || with_state(d, key, on).is_ok_and(|(first, said, taken)| {
            taken || first.is_some_and(|q| !kept_back(d, key, &q, said))
        })
}

/// `POST /api/channels/<key>/new`: the person begins a new conversation of the channel, as with the
/// terminal's `/new`: the current session closes, its summary saved apart (`hand`), and nothing is
/// created until the next message, which opens a clean one after it (`is_left`). As there, it waits
/// for Clio's turn, and so for what was sent to her. A terminal that holds the channel does it
/// itself (`left_here`).
pub(super) fn new_session(d: &Dirs, key: &str, hand: &dyn Fn(&str)) -> Out {
    let (head, running) = where_is(d, key);
    let Some((run, file)) = head else {
        return (200, json!({ "said": "ok" }));
    };
    let works = running || away::working_in(d, &run).is_some();
    let new = starting(d, key);
    let r = with_state(d, key, |s| {
        recover(s);
        if works || theirs(s) > 0 || !s.taken.is_empty() {
            return None;
        }
        if s.left.contains(&run) {
            return Some(false);
        }
        s.left = std::iter::once(run.clone()).chain(new).collect();
        s.sign_ins.clear();
        // Of a sign-in the conversation left waited on, or an answer to what it set aside.
        s.queue.clear();
        // The end of no turn: every page open on the channel reads its messages again, with the line
        // under them.
        append(s, json!({"kind": "turn_end", "turn": null}));
        Some(true)
    });
    match r {
        Err(e) => return err(500, &e),
        Ok(None) => {
            return err(
                409,
                words::pick(
                    "Clio está trabajando en este canal: espera a que termine o párala",
                    "Clio is working in this channel: wait for her to finish, or stop her",
                ),
            );
        }
        Ok(Some(left)) => {
            if left && !held(d, &run) && wants_summary(&file) {
                hand(&file);
            }
        }
    }
    (200, json!({ "said": "ok" }))
}

/// Whether session `file` is worth a summary as it closes, as the terminal reckons it
/// (`Session::wants_summary`): the person's messages since the last one.
fn wants_summary(file: &str) -> bool {
    let Ok(h) = read_history(std::path::Path::new(file), None, MAX_TURNS) else {
        return false;
    };
    let said = (h.entries.iter().rev())
        .filter(|e| e["message"]["role"] == "user")
        .map(|e| content_text(&e["message"]["content"]))
        .take_while(|t| !t.contains(CLOSING_ASK))
        .filter(|t| !person_words(t).is_empty())
        .count();
    said as u64 >= SUMMARY_AFTER_PROMPTS
}

/// `GET /api/channels`: every channel, `principal` first, archived ones too (the page folds them).
fn list(d: &Dirs) -> Value {
    let all: Vec<Value> = person_channels::all(d)
        .iter()
        .map(|c| {
            let (head, running) = where_is(d, &c.key);
            let (read_ms, queued, noted) = with_state(d, &c.key, |s| {
                (s.read_ms, theirs(s), s.notes.last().map(|n| n.at_ms))
            })
            .unwrap_or((0, 0, None));
            let last_ms = head.as_ref().and_then(|(_, f)| file_ms(f)).max(noted);
            // Principal's icon and colour are fixed (its icon, the ink).
            let main = c.key == MAIN;
            json!({
                "key": c.key,
                "name": sanitize::line(&c.name),
                "purpose": sanitize::line(&c.purpose),
                "icon": if main { Some(channels::MAIN_ICON) } else { c.icon.as_deref() },
                "color": if main { None } else { c.color.as_deref() },
                "instructions": sanitize::multiline(&c.instructions),
                "drafted": c.drafted,
                "group": c.group.as_deref().map(sanitize::line),
                "main": main,
                "archived": c.archived,
                "unread": last_ms.is_some_and(|l| l > read_ms),
                "last_ms": last_ms,
                "running": running,
                "queued": queued,
            })
        })
        .collect();
    json!({ "channels": all })
}

fn str_field<'a>(body: &'a Value, k: &str) -> Option<&'a str> {
    body.get(k)?.as_str()
}

/// Field `k` of a style: absent leaves it (`None`), `null` takes it off, text is checked by
/// `channels::edit` against its set.
fn style_field<'a>(body: &'a Value, k: &str) -> Result<Option<Option<&'a str>>, Out> {
    match body.get(k) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(s)) => Ok(Some(Some(s.as_str()))),
        Some(_) => Err(err(400, &format!("{k}: text or null"))),
    }
}

/// `POST /api/channels {name, purpose?, icon?, color?}`: the person makes a channel
/// (`channels::act`), with its icon and colour from their sets (checked before it is made).
fn create(d: &Dirs, body: &Value) -> Out {
    let (Some(name), purpose) = (str_field(body, "name"), body.get("purpose")) else {
        return err(400, "name: the channel's name");
    };
    let purpose = match purpose {
        None | Some(Value::Null) => "",
        Some(Value::String(p)) => p.as_str(),
        Some(_) => return err(400, "purpose: text"),
    };
    let (icon, color) = match (style_field(body, "icon"), style_field(body, "color")) {
        (Ok(i), Ok(c)) => (i.flatten(), c.flatten()),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    if icon.is_some_and(|i| !channels::ICONS.contains(&i))
        || color.is_some_and(|c| !channels::COLORS.contains(&c))
    {
        return err(422, "icon or color: not one of the set");
    }
    let (said, key) = match person_channels::act(d, &["new", name, purpose]) {
        Ok((said, Some(key))) => (said, key),
        Ok((_, None)) => return err(500, "no channel was made"),
        Err(e) => return err(422, &e),
    };
    if (icon.is_some() || color.is_some())
        && let Err(e) = channels::edit(
            &person_channels::dir(d),
            &key,
            channels::Edit {
                icon: Some(icon),
                color: Some(color),
                ..channels::Edit::default()
            },
        )
    {
        return err(500, &e);
    }
    (200, json!({ "said": said, "key": key }))
}

/// `POST /api/channels/<key>/edit {name?, purpose?, instructions?, icon?, color?, group?}`: what the
/// person changes of a channel, all of it or nothing (`null` takes the last three off).
fn edit(d: &Dirs, key: &str, body: &Value) -> Out {
    let text = |k: &str| match body.get(k) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(err(400, &format!("{k}: text"))),
    };
    let e = (|| {
        Ok(channels::Edit {
            name: text("name")?,
            purpose: text("purpose")?,
            instructions: text("instructions")?,
            drafted: false,
            icon: style_field(body, "icon")?,
            color: style_field(body, "color")?,
            group: style_field(body, "group")?,
        })
    })();
    match e.map(|e| channels::edit(&person_channels::dir(d), key, e)) {
        Ok(Ok(_)) => (200, json!({ "said": "ok" })),
        Ok(Err(e)) => err(422, &e),
        Err(out) => out,
    }
}

/// `POST /api/channels/principal/order {keys}`: the channels in the person's order.
fn order(d: &Dirs, body: &Value) -> Out {
    let keys: Option<Vec<&str>> = body["keys"]
        .as_array()
        .and_then(|a| a.iter().map(Value::as_str).collect());
    match keys.map(|k| channels::reorder(&person_channels::dir(d), &k)) {
        Some(Ok(())) => (200, json!({ "said": "ok" })),
        Some(Err(e)) => err(500, &e),
        None => err(400, "keys: the channels' keys"),
    }
}

/// `POST /api/channels/<key>/delete {confirm: true}`: as `clio channels delete <key> --yes` (its
/// sessions to the trash), never while something works or waits in it.
fn delete(d: &Dirs, key: &str, body: &Value) -> Out {
    if body["confirm"] != true {
        return err(409, "confirm: true");
    }
    let (head, running) = where_is(d, key);
    let busy = running
        || starting(d, key).is_some()
        || head.is_some_and(|(run, _)| held(d, &run))
        || with_state(d, key, |s| waits(s).is_some() || !s.taken.is_empty()).unwrap_or(true);
    if busy {
        return err(
            409,
            words::pick(
                "el canal está en uso (Clio trabaja en él o está abierto en la terminal): ciérralo primero",
                "the channel is in use (Clio works in it, or it is open in the terminal): close it first",
            ),
        );
    }
    let r = person_channels::delete(d, key);
    if r.is_ok() {
        clear(d, key);
    }
    said(r)
}

/// What the page kept of channel `key`, deleted: one made later with this key starts clean.
pub(crate) fn clear(d: &Dirs, key: &str) {
    let _ = fs::remove_file(events_file(d, key));
    let _ = fs::remove_file(dir(d).join(format!("{key}.json")));
}

/// `POST /api/channels/<key>/rename {to}`, `archive`, `unarchive`: the channel by its key, which
/// always finds it first.
fn act(d: &Dirs, key: &str, verb: &str, body: &Value) -> Out {
    match verb {
        "rename" => match str_field(body, "to") {
            Some(to) => said(person_channels::act(d, &["rename", key, to]).map(|r| r.0)),
            None => err(400, "to: the new name"),
        },
        _ => said(person_channels::act(d, &[verb, key]).map(|r| r.0)),
    }
}

/// A client id, or an upload's: a file's name too, so nothing else.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_CLIENT_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `POST /api/channels/<key>/send {text, client_id, files?}`: queued for the channel's next turn,
/// which `tick` starts; `files` are names `files::put` gave, and with one the text may be empty. The turn it goes in (a `turn_start` event says which, for sure) and the `seq`
/// to read events after.
fn send(d: &Dirs, key: &str, body: &Value) -> Out {
    let (Some(text), Some(id)) = (str_field(body, "text"), str_field(body, "client_id")) else {
        return err(400, "text and client_id");
    };
    let text = text.trim();
    let names: Option<Vec<&str>> = match body.get("files") {
        None | Some(Value::Null) => Some(vec![]),
        Some(v) => v
            .as_array()
            .and_then(|a| a.iter().map(Value::as_str).collect()),
    };
    let Some(names) = names.filter(|n| n.len() <= files::MAX_FILES) else {
        return err(
            400,
            &crate::tr!(
                "un mensaje lleva hasta {} archivos",
                "a message carries up to {} files",
                files::MAX_FILES
            ),
        );
    };
    if (text.is_empty() && names.is_empty()) || text.len() > MAX_TEXT {
        return err(
            400,
            &crate::tr!(
                "el mensaje va de 1 a {} bytes",
                "a message is 1 to {} bytes",
                MAX_TEXT
            ),
        );
    }
    if !valid_id(id) {
        return err(400, "client_id: 1 to 64 of a-z, A-Z, 0-9, - and _");
    }
    let text = match files::with_files(d, text, &names) {
        Ok(t) => t,
        Err(n) => {
            return err(
                422,
                &crate::tr!("el archivo {n} ya no está", "the file {n} is gone"),
            );
        }
    };
    match queue(d, key, &text, id) {
        Ok((turn, seq)) => {
            let (_, running) = where_is(d, key);
            (200, json!({"turn": turn, "seq": seq, "running": running}))
        }
        Err(o) => o,
    }
}

/// `GET /api/channels/<key>/events?after=<seq>`. After 0 (a page that has read none yet), from the
/// start of the turn running now, whole however long (the next reads bring the rest), or the last
/// `MAX_EVENTS` when none runs: never the oldest, which the page would draw as coming now. `more`:
/// there are others behind these. `waiting`: the person's messages no turn has taken, which are in
/// neither the events nor the history: a page opened again, or another one, draws them from here.
fn events(d: &Dirs, key: &str, after: u64) -> Out {
    let (_, running) = where_is(d, key);
    // Before the events: a message a turn takes meanwhile is in both, never in neither.
    let r = with_state(d, key, |s| {
        let waiting: Vec<Value> = (s.queue.iter())
            .filter(|q| !q.text.is_empty())
            .map(|q| json!({"client_id": q.client_id, "text": q.text, "at_ms": q.at_ms}))
            .collect();
        (s.open, s.seq, waiting)
    });
    let (open, seq, waiting) = match r {
        Ok(r) => r,
        Err(e) => return err(500, &e),
    };
    let from = match after {
        0 if running && open > 0 => open - 1,
        0 => seq.saturating_sub(MAX_EVENTS as u64),
        n => n,
    };
    let (list, gap) = events_after(d, key, from);
    let more = (list.last()).is_some_and(|e| e["seq"].as_u64().is_some_and(|n| n < seq));
    (
        200,
        json!({
            "events": list,
            "gap": gap,
            "more": more,
            "running": running || !waiting.is_empty(),
            "queued": waiting.len(),
            "waiting": waiting,
        }),
    )
}

/// `POST /api/channels/<key>/stop`: what waits is dropped (an answer goes with the person's next
/// message) and the turn working in the channel now is cut: an away run's (`away::cut`), or the
/// terminal's, which looks while it runs (`stoppable`).
fn stop(d: &Dirs, key: &str) -> Out {
    let dropped = with_state(d, key, |s| {
        let queued = std::mem::take(&mut s.queue);
        keep_answers(s, &queued);
        queued.len() - s.queue.len()
    });
    let stopped = match run_where(d, key, |r| away::working_in(d, r).is_some()) {
        Some(run) => away::cut(d, &run).is_ok(),
        None => {
            where_is(d, key).1
                && with_state(d, key, |s| {
                    if s.open > 0 {
                        // The last one that began.
                        s.stop = s.next_turn.saturating_sub(1);
                    }
                    s.open > 0
                })
                .unwrap_or(false)
        }
    };
    match dropped {
        Ok(n) => (200, json!({ "stopped": stopped, "dropped": n })),
        Err(e) => err(500, &e),
    }
}

/// `GET /api/channels/<key>/messages?before=<cursor>&limit=<turns>`: a page of the channel's
/// history across its sessions (`meta.previous`), oldest first, whole turns (`begins_turn`), and the
/// cursor of the one before; a session that has fewer turns than asked is followed by the end of the
/// one before it. The newest page has the lines of Clio's own code (`keep_note`), ends with the
/// cards of what waits in the channel and marks it read.
fn messages(d: &Dirs, key: &str, query: &str) -> Out {
    let turns = match param(query, "limit").map(str::parse::<usize>) {
        None => TURNS,
        Some(Ok(n)) if (1..=MAX_TURNS).contains(&n) => n,
        Some(_) => return err(400, "limit: 1 to 40 turns"),
    };
    let chain = person_channels::chain(d, key);
    let (mut at, mut before) = match param(query, "before") {
        None => (0, None),
        Some(c) => {
            let (run, line) = c.split_once(':').unwrap_or((c, ""));
            let Some(i) = chain.iter().position(|(r, _)| r == run) else {
                return err(400, "before: a cursor this channel gave");
            };
            match line {
                "" => (i, None),
                l => match l.parse::<usize>() {
                    Ok(n) => (i, Some(n)),
                    Err(_) => return err(400, "before: a cursor this channel gave"),
                },
            }
        }
    };
    if chain.is_empty() {
        return (200, json!({ "items": [], "before": null }));
    }
    let s = Scrubber::default();
    let (mut items, mut next, mut left) = (Vec::<Value>::new(), None, turns);
    let mut began = None;
    // A session just renewed has few turns: the page goes on into the one before it, so what the
    // person was reading does not leave their screen.
    while let Some((run, file)) = chain.get(at) {
        let mut h = match read_turns(std::path::Path::new(file), before, left, &begins_turn) {
            Ok(h) => h,
            Err(e) if next.is_none() => return err(500, &e),
            // Its own cursor says it.
            Err(_) => break,
        };
        // Looked at once the newest file is read: a turn that begins meanwhile is not in it.
        if next.is_none() {
            began = running_since(d, key);
        }
        super::super::chat::local::drop_given_back(&mut h.entries);
        if before.is_none() {
            super::super::chat::local::drop_resent(d, file, &mut h.entries);
        }
        // The turn running now is drawn from its events, whole: what Pi wrote of it, not twice.
        if let Some(began) = began {
            (h.entries).retain(|e| written_ms(e).is_none_or(|t| t < began));
        }
        let quiet = drop_quiet(&mut h.entries);
        let earlier = chain.get(at + 1).map(|(r, _)| r.clone());
        let mut page = shown(&h.entries, &s);
        if !h.more && earlier.is_some() {
            let ts = page.first().and_then(|m| m["ts"].as_i64());
            page.insert(
                0,
                json!({"id": format!("sep:{run}"), "role": "separator", "ts": ts}),
            );
        }
        page.append(&mut items);
        items = page;
        let read = h.entries.iter().filter(|e| begins_turn(e));
        left = left.saturating_sub(read.count());
        next = if h.more {
            Some(format!("{run}:{}", h.first))
        } else {
            earlier
        };
        // A page of nothing but quiet turns would look like an empty channel: it goes on.
        if left == 0 || (h.more && !(quiet && items.is_empty())) {
            break;
        }
        (at, before) = if h.more {
            (at, Some(h.first))
        } else {
            (at + 1, None)
        };
    }
    if param(query, "before").is_none() {
        // Each where it came; one older than this page is not shown.
        let from = (next.as_ref()).and_then(|_| items.iter().find_map(|m| m["ts"].as_i64()));
        for n in with_state(d, key, |s| s.notes.clone()).unwrap_or_default() {
            // The running turn's comes with its events.
            if from.is_some_and(|f| n.at_ms < f) || began.is_some_and(|b| n.at_ms >= b) {
                continue;
            }
            let at = (items.iter())
                .rposition(|m| m["ts"].as_i64().is_some_and(|t| t <= n.at_ms))
                .map_or(0, |i| i + 1);
            let id = format!("note:{}", n.at_ms);
            items.insert(
                at,
                json!({"id": id, "role": "note", "ts": n.at_ms, "text": n.text}),
            );
        }
        let runs: Vec<&str> = chain.iter().map(|(r, _)| r.as_str()).collect();
        items.extend(
            pending::waiting(d)
                .iter()
                .filter(|p| runs.contains(&p.run.as_str()))
                // The running turn's come with its events.
                .filter(|p| began.is_none_or(|b| p.created_ms < b))
                .map(|p| {
                    json!({"id": format!("card:{}", p.id), "role": "card", "ts": p.created_ms,
                        "card": {"pending_id": p.id}})
                }),
        );
        let due = with_state(d, key, |s| {
            s.read_ms = now_ms();
            // Signed in, or as old as an approval gets: its button goes for good.
            s.sign_ins
                .retain(|n, at| s.read_ms - *at < SIGN_IN_KEPT_MS && mcp_login::waits_now(d, n));
            s.sign_ins.clone()
        })
        .unwrap_or_default();
        // The running turn's come with its events; one that waits no more has no button.
        let names = due
            .iter()
            .filter(|(n, at)| began.is_none_or(|b| **at < b) && mcp_login::can_start(d, n))
            .map(|(n, _)| n.clone())
            .collect();
        items.extend(mcp_login::one_per_profile(d, names).iter().map(
            |n| json!({"id": format!("signin:{n}"), "role": "card", "ts": due[n], "sign_in": n}),
        ));
        if let Some((run, _)) = chain.first().filter(|(run, _)| is_left(d, key, run)) {
            items.push(json!({"id": format!("new:{run}"), "role": "separator",
                "text": new_session_note()}));
        }
    }
    (200, json!({ "items": items, "before": next }))
}

/// When the turn running in channel `key` now began (its `turn_start`), if one runs.
fn running_since(d: &Dirs, key: &str) -> Option<i64> {
    let open = with_state(d, key, |s| s.open).ok().filter(|o| *o > 0)?;
    if !where_is(d, key).1 {
        return None;
    }
    let first = events_after(d, key, open - 1).0.into_iter().next()?;
    (first["kind"] == "turn_start")
        .then(|| first["at_ms"].as_i64())
        .flatten()
}

/// Leaves out of `entries` each turn Clio started by herself that ended with nothing for the person
/// (`is_nothing`), whole. A turn with words of theirs stays, whatever she answered. Whether there
/// was one.
fn drop_quiet(entries: &mut Vec<Value>) -> bool {
    let all = entries.len();
    let role = |e: &Value, r: &str| e["type"] == "message" && e["message"]["role"] == r;
    let text = |e: &Value| content_text(&e["message"]["content"]);
    let mut end = entries.len();
    while let Some(at) = entries[..end].iter().rposition(|e| role(e, "user")) {
        let last = entries[at..end]
            .iter()
            .rev()
            .filter(|e| role(e, "assistant"))
            .map(text)
            .find(|t| !t.trim().is_empty());
        if person_words(&text(&entries[at])).is_empty() && last.is_some_and(|t| is_nothing(&t)) {
            entries.drain(at..end);
        }
        end = at;
    }
    entries.len() < all
}

/// When history entry `e` was written.
fn written_ms(e: &Value) -> Option<i64> {
    e["message"]["timestamp"]
        .as_i64()
        .or_else(|| parse_iso_ms(e["timestamp"].as_str()?))
}

/// What Clio asks in `stored`, a message she wrote herself: the request of its envelope. `None` for
/// one with words of the person's.
fn own_ask(stored: &str) -> Option<&str> {
    if !person_words(stored).is_empty() {
        return None;
    }
    let head = &stored[..stored.len() - envelope::strip(stored).len()];
    Some(head.rsplit_once("Clio's request: ")?.1)
}

/// Whether history entry `e` begins a turn: a message of the person's, or one Clio starts by
/// herself, but for those she writes to go on with the turn before, and what the person wrote while
/// it worked (`joined`).
fn begins_turn(e: &Value) -> bool {
    if e["type"] != "message" || e["message"]["role"] != "user" {
        return false;
    }
    let onward = [ONWARD_ASK, ONWARD_REPEATS_ASK, TASK_MISSING_ASK];
    // The compaction's request also goes before another's: then that one says what the turn is.
    let compacted =
        |ask: &str| (ask.strip_prefix(COMPACTED_ASK)).is_some_and(|r| r.starts_with('\n'));
    let text = content_text(&e["message"]["content"]);
    !joined(&text)
        && !own_ask(&text)
            .is_some_and(|ask| compacted(ask) || onward.iter().any(|o| ask.contains(o)))
}

/// The id and the title of the document that a line of the host's answer to `doc_start`, `doc_write`,
/// `doc_edit` or `task_update` names (`document <id> · v<n> · «<title>»…`; a title has no `»`).
fn document_of(said: &str) -> Option<(&str, &str)> {
    let (id, rest) = said.strip_prefix("document ")?.split_once(" · v")?;
    Some((id, rest.split_once('«')?.1.split_once('»')?.0))
}

/// The id and the caption of the image that a line of the host's answer to `image_show` names
/// (`image <id> · «<caption>»…`; a caption has no `»`).
fn image_of(said: &str) -> Option<(&str, &str)> {
    let (id, rest) = said.strip_prefix("image ")?.split_once(" · «")?;
    Some((id, rest.split_once('»')?.0))
}

/// The same of the task handed over with `task_start` (`task <id> «<title>»…`).
fn task_of(said: &str) -> Option<(&str, &str)> {
    let (id, rest) = said.strip_prefix("task ")?.split_once(" «")?;
    Some((id, rest.split_once('»')?.0))
}

/// What a turn left of one kind, by the field it goes in; and what names it in a line.
type Left = (&'static str, Vec<Value>);
type NameOf = fn(&str) -> Option<(&str, &str)>;

/// A page's entries as the chat shows them: the person's words (no envelope, nothing Clio
/// appended) and one message of Clio's a turn, the last text she wrote in it, as Markdown the page
/// renders safely. What she wrote between steps, the tools she called and what they gave are never
/// there (S-88), nor what they cut by writing again (`joined`), but for the person's apps that answered her in it (`apps`, by `app_of`) and the
/// documents she wrote or changed in it (`docs`), the images she showed (`images`) and the tasks she
/// handed over (`tasks`). An emoji
/// alone is no message: it is her `reaction` to the person's.
fn shown(entries: &[Value], s: &Scrubber) -> Vec<Value> {
    let mut out = vec![];
    let mut answer = None::<Value>;
    // It is a whole message, not one cut nor one before a step.
    let mut done = false;
    // The turn's calls to an app, by id, and the apps that answered.
    let (mut calls, mut read) = (HashMap::new(), Vec::new());
    let with_apps = |answer: Option<Value>, read: &[&str], left: &mut [Left; 3]| {
        let left = left.each_mut().map(|(k, all)| (*k, std::mem::take(all)));
        let mut a = answer?;
        for (k, all) in left.into_iter().filter(|(_, all)| !all.is_empty()) {
            a[k] = json!(all);
        }
        let apps: Vec<_> = APPS.into_iter().filter(|x| read.contains(x)).collect();
        if !apps.is_empty() {
            a["apps"] = json!(apps);
        }
        Some(a)
    };
    // Its calls that leave something the page draws under the answer, with what reads it in what the
    // host said, and what they left (S-99, S-100, S-101).
    let mut writes = HashMap::<String, (usize, NameOf)>::new();
    let mut left: [Left; 3] = ["docs", "images", "tasks"].map(|k| (k, vec![]));
    // Where the person's message of the turn is, if it has one.
    let mut theirs = None;
    // She is only putting the work on the board: a line about that does not take the answer's place.
    let mut board = false;
    for e in entries.iter().filter(|e| e["type"] == "message") {
        let text = content_text(&e["message"]["content"]);
        let line = |role: &str, text: &str| json!({ "id": e["id"], "role": role, "text": text, "ts": written_ms(e) });
        for c in (e["message"]["content"].as_array().into_iter().flatten())
            .filter(|c| c["type"] == "toolCall")
        {
            let leaves: Option<(usize, NameOf)> = match c["name"].as_str() {
                Some("doc_start" | "doc_write" | "doc_edit" | "task_update") => {
                    Some((0, document_of))
                }
                Some("image_show") => Some((1, image_of)),
                Some("task_start") => Some((2, task_of)),
                _ => None,
            };
            if let Some(of) = leaves {
                writes.insert(c["id"].to_string(), of);
            }
            if c["name"] != "mcp_call" {
                continue;
            }
            if let Some(app) = c["arguments"]["server"].as_str().and_then(app_of) {
                calls.insert(c["id"].to_string(), app);
            }
        }
        match e["message"]["role"].as_str() {
            Some("user") => {
                board = own_ask(&text).is_some_and(|ask| ask.contains(TASK_MISSING_ASK));
                let same = joined(&text);
                // They wrote again before she answered: the turn goes on.
                if same && !done {
                    answer = None;
                }
                if !same && begins_turn(e) || answer.is_some() && same {
                    out.extend(with_apps(answer.take(), &read, &mut left));
                    read.clear();
                }
                if same || begins_turn(e) {
                    let words = person_words(&text);
                    theirs = (!words.is_empty()).then_some(out.len());
                    if theirs.is_some() {
                        out.push(line("person", words));
                    }
                }
            }
            Some("assistant") if let Some(i) = theirs.filter(|_| is_reaction(&text)) => {
                out[i]["reaction"] = json!(text.trim());
            }
            Some("assistant") if !(text.trim().is_empty() || board && answer.is_some()) => {
                answer = Some(line("clio", &s.scrub(text.trim())));
                done = matches!(e["message"]["stopReason"].as_str(), Some("stop" | "length"));
            }
            Some("toolResult") if e["message"]["isError"] != true => {
                let call = e["message"]["toolCallId"].to_string();
                read.extend(calls.get(&call));
                if let Some((n, of)) = writes.get(&call) {
                    let all = &mut left[*n].1;
                    for (id, title) in text.lines().filter_map(of) {
                        all.retain(|x| x["id"] != id);
                        all.push(json!({ "id": id, "title": s.scrub(title) }));
                    }
                }
            }
            _ => {}
        }
    }
    out.extend(with_apps(answer, &read, &mut left));
    out
}
