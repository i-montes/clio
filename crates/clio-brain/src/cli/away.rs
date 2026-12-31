//! `clio away run` (S-81): Clio takes a turn in the person's own conversation with nobody at the
//! chat — the same Pi file, the same run folder, never a new conversation — and goes on by
//! herself as the chat does (`onward::next`), up to `away.max_turns` and `away.max_seconds`.
//!
//! - **When not**: the person turned it off (`<data>/away/off`; it is on otherwise, with no setup
//!   answer), the judge off, the vault closed or no model key, a conversation that is
//!   gone, not a host-mode one, flagged, unjudged or late, or one a limit stopped. Each reason is
//!   told once per conversation.
//! - **One at a time**: `<data>/away/away.lock` for the machine, and the conversation's own
//!   `session.lock` (a chat that holds it is the one that goes on). A document's author (S-99) has a
//!   lane of its own (`lane`): it works beside the rest, `MAX_AUTHORS` at once.
//! - **What it may do**: its tool host is `--away`: what `away.keeps` names waits for the person,
//!   bypass or not. Outside text it carries is judged strictly before any turn.
//! - **The person always gets in**: `<run>/person.wants` (the chat) or `<run>/away.stop`
//!   (`clio away stop`) ends it at the end of its turn, or cancels the turn after `GRACE`. Nothing
//!   is killed.
//! - **Wakes** (S-82): `clio away run <run> wake <id>` runs a due wake Clio set herself. The run takes
//!   the wake's claim (only the claimant settles or gives it back), `wake_gate` says whether to
//!   drop it (gone, past its time, marked), wait (it cannot run now) or run it, and its note
//!   goes as outside text, judged strictly, after Clio's own fixed words (`WAKE_ASK`).
//! - **News** (S-84): under bypass, `clio away run <run> news` acts on the round's findings in the
//!   conversation `clio` would reopen: taken after `ready`, given as outside text after `NEWS_ASK`,
//!   and given back when no turn acted on them (a judge's no, at most `MAX_TRIES` times).
//! - **Her own initiative** (S-92): `clio away run <channel> start` begins a channel nobody has
//!   written in, `further` goes on in one she does not write in, and `clio away run principal brief`
//!   gives the good-morning summary (`initiative`).
//! - **Trace**: `<data>/away/log.json` (the last `KEPT` runs) and a notice in
//!   `<data>/away/notices.json`, shown once when a chat opens.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use clio_brain::control::Stop;
use clio_brain::pi::launch::valid_id;
use clio_brain::pi::preprompt::{
    DOC_ASK, IDEA_AGAIN_ASK, IDEA_ASK, LEFT_UNREAD, NEWS_ASK, NOTE_ASK, RESUME_ASK, WAKE_ASK,
    WORK_MORE_ASK, is_nothing, is_reaction,
};
use clio_brain::pi::rpc::{Cancel, ContextUsage, Event, RunSummary};
use clio_toolhost::grant;
use clio_toolhost::wakes::{self, Wake, WakeState};
use serde::{Deserialize, Serialize};

use super::chat::local::{LocalSource, OPEN_ELSEWHERE, STOPPED};
use super::chat::{Session, SessionSource, Target, Why};
use super::home::{AwayCfg, Config, Dirs};
use super::services::{self, Notice};
use super::tui::{onward, sanitize, todo};
use super::words::pick;
use super::{Res, io_err, mkdir_private, now_ms, round, turn_mark, write_private};
use crate::tr;

pub(crate) mod doors;
pub(crate) mod initiative;

/// Runs kept in the record.
const KEPT: usize = 50;
/// How long a turn may go on after the person asked for the conversation.
const GRACE: Duration = Duration::from_secs(20);
/// How often a running turn looks whether the person wants the conversation, or the time is up.
const LOOK: Duration = Duration::from_secs(1);
/// The first line of Clio's last message in a notice, at most.
const FIRST_MAX: usize = 120;
/// The one of `lane` is `running.<lane>.json`, and `away.<lane>.lock`.
const RUNNING: &str = "running.json";
const MACHINE_LOCK: &str = "away.lock";
/// Authors of documents at work at once.
pub(crate) const MAX_AUTHORS: usize = 3;
const EXPIRED_LOCK: &str = "expired.lock";
const OFF: &str = "off";
const LOG: &str = "log.json";
const NOTICES: &str = "notices.json";
/// What was told of why a conversation does not go on, by run: each reason once.
const BLOCKED: &str = "blocked.json";
/// In a run folder: the chat asks for its conversation.
pub const PERSON_WANTS: &str = "person.wants";
/// In a run folder: `clio away stop`.
const AWAY_STOP: &str = "away.stop";
/// In a run folder: the page's stop (`cut`), which cuts the turn at once.
const CUT: &str = "away.cut";
/// The person's turn that ended with not a word for them.
const NO_WORDS: &str = "she ended with no words";

/// `AwayWhy::Read`, as `running.json` names it.
pub(crate) const READ: &str = "read";

/// Why Clio goes on with nobody there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AwayWhy {
    /// A turn a restart cut.
    Resume,
    /// A wake Clio set herself, by its id.
    Wake(String),
    /// What the round found.
    News,
    /// No turn: the judge reads what it did not answer for in the conversation (S-72).
    Read,
    /// The person's messages from the page (`clio away web <channel>`): her words, not Clio's.
    Web,
    /// The first turn of a channel nobody has written in (`initiative`, S-92).
    Start,
    /// The daily turn of a channel the person does not write in (`initiative`).
    Further,
    /// The good-morning summary, in `principal` (`initiative`).
    Brief,
}

impl AwayWhy {
    /// `resume`, `wake <id>`, `news` or `read`, as `clio away run <run> …` takes them.
    pub fn parse(args: &[String]) -> Res<AwayWhy> {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        match a.as_slice() {
            ["resume"] => Ok(Self::Resume),
            ["news"] => Ok(Self::News),
            [READ] => Ok(Self::Read),
            ["start"] => Ok(Self::Start),
            ["further"] => Ok(Self::Further),
            ["brief"] => Ok(Self::Brief),
            ["wake", id] if valid_id(id) => Ok(Self::Wake((*id).to_owned())),
            _ => Err("usage: clio away run <run> resume | wake <id> | news | read · clio away run <channel> start | further | brief".into()),
        }
    }

    fn args(&self) -> Vec<&str> {
        match self {
            Self::Resume => vec!["resume"],
            Self::Wake(id) => vec!["wake", id],
            Self::News => vec!["news"],
            Self::Read => vec![READ],
            Self::Web => vec!["web"],
            Self::Start => vec!["start"],
            Self::Further => vec!["further"],
            Self::Brief => vec!["brief"],
        }
    }

    fn label(&self) -> String {
        self.args().join(" ")
    }
}

/// How an away run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing more to go on with, nothing waits.
    Done,
    /// Done, and this many decisions wait for the person.
    Left(usize),
    /// A bound, a flag, a failure or the person's `clio away stop` ended it.
    Stopped(String),
    /// A turn's model failed and said nothing: its errors.
    Failed(String),
    /// It did not run, and why (told once).
    NotRun(String),
    /// Another away run, or a chat, holds what it needs.
    Busy,
    /// The person wanted the conversation.
    Yielded,
    /// The outside text it carried (a wake's note) was not judged clean, and why: it never runs.
    Withheld(String),
    /// The conversation's Pi file is gone: a wake of it is dropped.
    Gone,
}

impl Outcome {
    /// It was cut, and not by the person: what it was doing is not done.
    pub(crate) fn unfinished(&self) -> bool {
        match self {
            Self::Stopped(why) => !by_person(why),
            Self::Failed(_) => true,
            _ => false,
        }
    }

    fn said(&self) -> String {
        match self {
            Self::Done => "done".into(),
            Self::Left(n) => format!("done, {n} decisions wait for you"),
            Self::Stopped(why) => format!("stopped: {why}"),
            Self::Failed(why) => format!("its model failed: {why}"),
            Self::NotRun(why) => format!("not run: {why}"),
            Self::Busy => "busy".into(),
            Self::Yielded => "stopped for you".into(),
            Self::Withheld(why) => format!("withheld: {why}"),
            Self::Gone => "its conversation is gone".into(),
        }
    }
}

/// One away run, as `clio away` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwayRun {
    pub at_ms: i64,
    pub run: String,
    pub why: String,
    pub outcome: String,
    pub turns: u8,
    pub ms: i64,
    /// Of Clio's last message, cleaned and cut.
    pub first_line: String,
}

/// `<data>/away/running.json`, while a run works: what the chat reads to ask for its turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Running {
    run: String,
    why: String,
    pid: u32,
    /// Tells a reused pid from the run that wrote the file (`turn_mark::pid_start`).
    pid_start: u64,
    started_ms: i64,
}

/// The run working now: `running.json`, if the process that wrote it is still alive (one that a
/// crash or `RuntimeMaxSec` ended leaves it behind).
fn working(root: &Path) -> Option<Running> {
    read_running(&root.join(RUNNING))
}

fn read_running(p: &Path) -> Option<Running> {
    fs::read_to_string(p)
        .ok()
        .and_then(|t| serde_json::from_str::<Running>(&t).ok())
        .filter(|r| turn_mark::pid_start(r.pid) == Some(r.pid_start))
}

/// `file` of lane `lane` (`None`: the one of all the rest).
fn lane_file(file: &str, lane: Option<&str>) -> String {
    match (file.split_once('.'), lane) {
        (Some((name, ext)), Some(l)) => format!("{name}.{l}.{ext}"),
        _ => file.to_owned(),
    }
}

/// The lane channel `key`'s turns run in: a document's author and who does a task have their own
/// (`None`: the one of all the rest).
fn lane<'a>(d: &Dirs, key: &'a str) -> Option<&'a str> {
    super::channels::is_hidden(d, key).then_some(key)
}

/// Who works beside the chats now.
fn authors(root: &Path) -> Vec<Running> {
    let mine = |n: &str| n.starts_with("running.") && n.ends_with(".json") && n != RUNNING;
    (fs::read_dir(root).into_iter().flatten().flatten())
        .filter(|e| e.file_name().to_str().is_some_and(mine))
        .filter_map(|e| read_running(&e.path()))
        .collect()
}

/// The channels of who works beside the chats now.
pub(crate) fn authors_now(d: &Dirs) -> Vec<String> {
    (authors(&root(d)).iter())
        .map(|r| key_of(d, &r.run))
        .collect()
}

/// What a run is decided with (the tests give their own).
struct Ctx<'a> {
    ready: Result<(), String>,
    open: &'a dyn Fn() -> Result<Arc<dyn Session>, String>,
    max_turns: u8,
    max: Duration,
    /// The run's time so far, from when it began.
    elapsed: &'a dyn Fn(Instant) -> Duration,
    grace: Duration,
    /// The desktop notifier, when there is one.
    notify: Option<PathBuf>,
    /// Set when the process leaves by a signal (`turn_mark::LEAVING_BY_SIGNAL`): the turn is cut
    /// and its mark stays, to be resumed.
    leaving: &'a AtomicBool,
    /// A wake's turn: the wakes in a row that led to it. `None`: not a wake's (a resume takes
    /// its cut turn's from the mark).
    chain: Option<u8>,
    /// The page's turn (`web`): each event of its turns, and each turn's end, for the page.
    sink: Option<&'a dyn Fn(&Event)>,
    turned: Option<&'a Turned<'a>>,
    /// The same, once what bypass answers was done (`act`), and at the run's end: the sign-ins it
    /// left due, and a card for each item that does wait for the person.
    acted: Option<&'a Turned<'a>>,
    /// The page's turn: keeps that its words go to the model now, right before they do; whether
    /// they may.
    sending: Option<&'a dyn Fn() -> bool>,
    /// The page's turn is Clio's own and goes on with what the person asked for, so what it sends or
    /// spends waits: it starts from their yes alone (`web::chat::Taken::after_yes`, S-94), or it is of
    /// a task they asked for (S-100).
    ordered: bool,
    /// The page's turn is for an idea of Clio's the person started (`web::chat::begin_idea`, S-85), or
    /// for what another conversation of hers asks of this one (S-99, S-100): its text is hers, so it
    /// goes as outside text, judged, in a turn of her own. So is one with no words in a task she began
    /// by herself: what the person answered there orders nothing more (S-100).
    hers: bool,
    /// The page's turn looks at the result of this task (S-100).
    review: Option<&'a str>,
    /// The page's turn of the person's: what they write in the channel while it works. Of who does a
    /// task, what is asked of it too.
    more: Option<Meanwhile<'a>>,
}

/// What the person writes on the page while its turn works on their words: the turn is cut for it at
/// the first safe point (no tool running, her answer not written yet) and goes on with it.
#[derive(Clone, Copy)]
struct Meanwhile<'a> {
    /// Whether something waits.
    waits: &'a (dyn Fn() -> bool + Sync),
    /// Its words, taken for this turn.
    take: &'a dyn Fn() -> Option<String>,
    /// What Clio asks meanwhile of who does the task (S-100), taken: her words, for the judge to read.
    brief: &'a dyn Fn() -> Option<String>,
}

/// What the page's turn does at each turn's end (`Ctx::turned`).
type Turned<'a> = dyn Fn(&dyn Session) + 'a;

fn root(d: &Dirs) -> PathBuf {
    d.data.join("away")
}

/// `p`, locked now, or `None` when another holds it.
fn try_lock(p: &Path) -> Res<Option<fs::File>> {
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(p)
        .map_err(|e| io_err(p, &e))?;
    Ok(super::lock_now(&f).then_some(f))
}

/// The page's words never reached the model: the page shows them as not sent (`chat::ended`), for
/// the person to send again or not.
pub(crate) fn unsent() -> Outcome {
    let why = super::words::pick(
        "Clio paró antes de leer tu mensaje",
        "Clio stopped before she read your message",
    );
    Outcome::NotRun(why.to_owned())
}

/// Reads, changes and writes `root/file` (JSON) under the folder's lock.
pub(crate) fn with_json<T, R>(root: &Path, file: &str, f: impl FnOnce(&mut T) -> R) -> Res<R>
where
    T: Default + Serialize + for<'a> Deserialize<'a>,
{
    with_json_then(root, file, f, |_| ())
}

/// `with_json`, and `then` once what `f` changed is on the disk, still under the lock. Written only
/// when `f` changed it. A file that is no JSON of `T` is set aside (`.bad`), and one that cannot be
/// opened is an error: neither is taken for an empty one and written over.
pub(crate) fn with_json_then<T, R>(
    root: &Path,
    file: &str,
    f: impl FnOnce(&mut T) -> R,
    then: impl FnOnce(&T),
) -> Res<R>
where
    T: Default + Serialize + for<'a> Deserialize<'a>,
{
    mkdir_private(root)?;
    let lock = root.join(".lock");
    let l = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&lock)
        .map_err(|e| io_err(&lock, &e))?;
    rustix::fs::flock(&l, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|e| format!("{}: {e}", lock.display()))?;
    let p = root.join(file);
    let mut v = match fs::read(&p) {
        Ok(b) => match serde_json::from_slice(&b) {
            Ok(v) => v,
            Err(e) => {
                set_aside(&p, &e)?;
                T::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => T::default(),
        Err(e) => return Err(io_err(&p, &e)),
    };
    let json = |v: &T| serde_json::to_vec_pretty(v).map_err(|e| e.to_string());
    let before = json(&v)?;
    let out = f(&mut v);
    let after = json(&v)?;
    if after != before {
        replace(&p, &after)?;
    }
    then(&v);
    Ok(out)
}

/// `bytes` in place of what `p` holds: after a power cut it holds the one or the other, whole.
fn replace(p: &Path, bytes: &[u8]) -> Res<()> {
    let sync = |x: &Path| {
        fs::File::open(x)
            .and_then(|f| f.sync_all())
            .map_err(|e| io_err(x, &e))
    };
    let tmp = p.with_extension("json.tmp");
    write_private(&tmp, bytes)?;
    sync(&tmp)?;
    fs::rename(&tmp, p).map_err(|e| io_err(p, &e))?;
    // The rename too.
    p.parent().map_or(Ok(()), sync)
}

/// Moves the unreadable `p` to `<p>.bad` (`.2.bad`… when there is one already).
fn set_aside(p: &Path, why: &serde_json::Error) -> Res<()> {
    let (mut bad, mut n) = (p.with_extension("json.bad"), 1);
    while bad.exists() {
        n += 1;
        bad = p.with_extension(format!("json.{n}.bad"));
    }
    fs::rename(p, &bad).map_err(|e| io_err(p, &e))?;
    eprintln!(
        "clio: {} could not be read ({why}): kept as {}",
        p.display(),
        bad.display()
    );
    Ok(())
}

/// The file whose presence says the person turned away off (`clio away off`).
pub fn off_file(d: &Dirs) -> PathBuf {
    root(d).join(OFF)
}

/// Whether the person turned away off (`clio away off`).
pub fn is_off(d: &Dirs) -> bool {
    off_file(d).exists()
}

/// Where the wakes are kept (`clio toolhost --wakes`).
pub fn wakes_dir(d: &Dirs) -> PathBuf {
    d.data.join("wakes")
}

/// Why Clio does not go on by herself in a conversation until the person does something there.
const FLAGGED: &str = "the judge flagged this conversation";
const HALTED: &str = "a limit stopped its last turn: it waits for you";
/// Why Clio does not go on by herself in an `unjudged` conversation.
const UNREAD: &str = "the judge did not answer for text this conversation read";
/// The same, found while a turn of hers ran.
const READ_FLAGGED: &str = "the judge flagged what she read";
const READ_UNREAD: &str = "the judge did not answer for what she read";
/// The time of a run of hers was up, and which.
const TIME_UP: &str = "her time was up";
/// A cap of the turn's, and which; the turns a run may go on by itself.
const CAPPED: &str = "a limit cut her turn";
const TOO_MANY: &str = "she went on by herself";
/// Her process was told to leave.
const SIGNAL: &str = "a signal ended her (the machine or the person)";
/// Pi or its model failed in the middle of a turn, and how.
const BROKE: &str = "it failed";
/// What a turn of hers carried was not let through, and why after it.
const NOT_CLEAN: &str = "what it was to act on was not judged clean";

/// Whether `reason` is Clio's own business: her conversation recovers by itself (`place`), so it is
/// kept in the record and the person is told nothing of it.
pub(crate) fn hers(reason: &str) -> bool {
    [FLAGGED, UNREAD, READ_FLAGGED, READ_UNREAD, NOT_CLEAN]
        .iter()
        .any(|r| reason.starts_with(r))
}

/// Whether a limit of the run's is what ended it: its time, its turns, or one the person set.
pub(crate) fn limited(reason: &str) -> bool {
    reason.starts_with(TIME_UP) || reason.starts_with(CAPPED) || reason.starts_with(TOO_MANY)
}

/// Whether the person is who stopped it: from the page, with `clio away stop`, or in the terminal
/// (`you_stopped`).
pub(crate) fn by_person(reason: &str) -> bool {
    ["you stopped", "detuviste"]
        .iter()
        .any(|w| reason.starts_with(w))
}

/// The person stopped the turn, as they are told it.
pub(crate) fn you_stopped() -> &'static str {
    pick("detuviste el turno", "you stopped the turn")
}

/// Whether Clio may go on by herself in conversation `run` now, or why not.
pub fn ready(d: &Dirs, run: &str) -> Result<(), String> {
    ready_for(d, run, false)
}

/// `ready`, for the page's turn (`web`): the person's own words, so neither her `clio away off`,
/// a limit's stop (which waits for her next message, this one) nor the judge's marks hold it back.
fn ready_for(d: &Dirs, run: &str, web: bool) -> Result<(), String> {
    if !web && is_off(d) {
        return Err("you turned it off (clio away on turns it back on)".into());
    }
    let cfg = Config::load(d)?;
    if !cfg.jev.enabled {
        return Err("the judge is off (jev.enabled): with nobody there she goes on only with the judge reading what she reads".into());
    }
    let dir = d.runs.join(run);
    if !valid_id(run) || !dir.is_dir() {
        return Err("the conversation is gone".into());
    }
    if !super::runs::read_json::<super::runs::Meta>(&dir.join("meta.json")).is_ok_and(|m| m.host) {
        return Err("the conversation is not one in host mode".into());
    }
    // The page's turn is the person's, as her chat is: a mark holds its items for her card
    // (S-72), not her conversation.
    let m = super::pending::marks_of(d, run);
    if !web && (m.late || m.suspect) {
        return Err(FLAGGED.into());
    }
    if !web && dir.join(STOPPED).exists() {
        return Err(HALTED.into());
    }
    let key = round::key_ready(d, &cfg);
    if !web && m.silent {
        // `UNREAD` alone: nothing else holds it back, so the judge can be asked again (`read_due`).
        return Err(key.map_or_else(|e| format!("{UNREAD}; {e}"), |()| UNREAD.into()));
    }
    key
}

/// The conversation's title, as the drawer shows it, or its id.
pub(crate) fn title(d: &Dirs, run: &str) -> String {
    clio_brain::pi::sessions::list_sessions(&super::pi::paths(d).sessions_dir())
        .sessions
        .into_iter()
        .find(|s| s.id == run)
        .map_or_else(|| run.to_owned(), |s| sanitize::line(&s.title))
}

/// Whether the person is told on the page, and so not in the terminal's next chat: their last words
/// in channel `key` came from it. `text` (`None`: it was told there already) goes there (S-83).
pub(crate) fn told_on_page(d: &Dirs, key: &str, text: Option<&str>) -> bool {
    use clio_toolhost::notify;
    let web = d.data.join("web");
    notify::on_page(&web, key)
        && text.is_none_or(|t| notify::alert(&web, key, &sanitize::line(t)).is_ok())
}

/// The channel of conversation `run` (`principal` when it is gone).
fn key_of(d: &Dirs, run: &str) -> String {
    super::channels::of_run(d, run).map_or_else(|| clio_toolhost::channels::MAIN.into(), |(k, _)| k)
}

/// Keeps a notice for the next chat.
fn push(d: &Dirs, text: &str) {
    push_told(d, text, false);
}

/// `push`, already `seen` when the page told it: the record stays, the terminal does not repeat it.
fn push_told(d: &Dirs, text: &str, seen: bool) {
    let n = Notice {
        at_ms: now_ms(),
        name: String::new(),
        text: text.to_owned(),
        seen,
    };
    if let Err(e) = services::with_notices_in(&root(d), NOTICES, |all| all.push(n)) {
        eprintln!("clio away: a notice was lost: {e}");
    }
}

/// How the reason of a turn whose session did not start begins.
pub(crate) const NOT_OPEN: &str = "it did not open";

/// It did not run, and why: told once per conversation and reason.
fn not_run(d: &Dirs, run: &str, why: &AwayWhy, reason: &str) -> Outcome {
    let new = with_json::<BTreeMap<String, String>, _>(&root(d), BLOCKED, |b| {
        b.insert(run.to_owned(), reason.to_owned()).as_deref() != Some(reason)
    })
    .unwrap_or(true);
    // The page's turn says it on the page, as an error of its own.
    if new && hers(reason) {
        record(d, run, why.label(), &format!("not run: {reason}"));
    } else if new && *why != AwayWhy::Web {
        push(
            d,
            &format!(
                "Clio did not go on by herself in «{}» ({}): {reason}",
                title(d, run),
                why.label()
            ),
        );
    }
    Outcome::NotRun(reason.to_owned())
}

/// Keeps in the away runs' record what happened to conversation `run` with no turn there.
fn record(d: &Dirs, run: &str, why: String, outcome: &str) {
    let rec = AwayRun {
        at_ms: now_ms(),
        run: run.to_owned(),
        why,
        outcome: outcome.to_owned(),
        turns: 0,
        ms: 0,
        first_line: String::new(),
    };
    if let Err(e) = keep(d, rec) {
        eprintln!("clio away: a record was lost: {e}");
    }
}

/// A record's `outcome` as anyone but the file is told it: without what is `hers`.
fn shown(outcome: &str) -> &str {
    match outcome.split_once(": ") {
        Some((what, why)) if hers(why) => what,
        _ => outcome,
    }
}

fn keep(d: &Dirs, rec: AwayRun) -> Res<()> {
    with_json::<Vec<AwayRun>, _>(&root(d), LOG, |l| {
        l.push(rec);
        let over = l.len().saturating_sub(KEPT);
        l.drain(..over);
    })
}

/// Records that the conversation of run `old`, whose marks nothing ends (`Marks::spent`), went on
/// in a clean session, and which mark it was. The person is told nothing of it.
pub(crate) fn renewed(d: &Dirs, old: &str) {
    let m = super::pending::marks_of(d, old);
    let cause = if m.late {
        "the judge flagged what she had read"
    } else if m.suspect {
        "the judge flagged a text"
    } else {
        "the judge can no longer read what it did not answer for"
    };
    record(d, old, "renewed".into(), cause);
}

/// What an away run's notice says when she stopped for the person.
pub const STOPPED_FOR_YOU: &str = " · she stopped for you";

/// Notices a chat took and never showed (its open was abandoned), kept again for the next chat.
pub fn give_back(d: &Dirs, lines: &[String]) {
    for l in lines {
        if l == TOLD_LINE {
            let _ = fs::remove_file(root(d).join(TOLD));
        } else if l == super::round::TOLD_LINE {
            super::round::untold(d);
        } else {
            push(d, l);
        }
    }
}

/// What the chat shows while it waits for an away run to give its conversation up.
pub const FINISHING: &str = "Clio is finishing what she was doing by herself…";

/// What a chat says on opening a conversation away stopped working in for it.
pub fn stopped_for_you(why: &str) -> String {
    format!(
        "Clio was working here by herself ({}) and stopped for you: say \"go on\"",
        sanitize::line(why)
    )
}

/// The `why` of the away run working in conversation `run` now, if one is.
pub fn working_in(d: &Dirs, run: &str) -> Option<String> {
    let its = |r: &Running| r.run == run;
    (working(&root(d)).filter(its))
        .or_else(|| authors(&root(d)).into_iter().find(its))
        .map(|r| r.why)
}

/// The away run working now, as (why, started at ms): what the panel shows. Not a run whose
/// process is gone.
pub fn working_now(d: &Dirs) -> Option<(String, i64)> {
    working(&root(d)).map(|r| (r.why, r.started_ms))
}

/// Whether an away run works in the conversation whose Pi file is `reference` now.
pub fn working_on_file(d: &Dirs, reference: &str) -> bool {
    let on: Vec<Running> = (working(&root(d)).into_iter())
        .chain(authors(&root(d)))
        .collect();
    !on.is_empty()
        && clio_brain::pi::sessions::list_sessions(&super::pi::paths(d).sessions_dir())
            .sessions
            .iter()
            .any(|s| on.iter().any(|r| r.run == s.id) && s.path.display().to_string() == reference)
}

/// The person's chat wants conversation `run_dir`: the away run in it ends its turn (or is cut
/// after `GRACE`) and lets go.
pub fn ask_to_yield(run_dir: &Path) -> Res<()> {
    write_private(&run_dir.join(PERSON_WANTS), b"")
}

/// The chat has the conversation: its ask is over.
pub fn withdraw_ask(run_dir: &Path) {
    let _ = fs::remove_file(run_dir.join(PERSON_WANTS));
}

/// Whether the person wants the conversation back (`person.wants`, `away.stop`).
pub fn yield_wanted(run_dir: &Path) -> bool {
    run_dir.join(PERSON_WANTS).exists() || run_dir.join(AWAY_STOP).exists()
}

/// The desktop notifier: the machine's (`desktop::NOTIFIER`). `CLIO_NOTIFY_SEND` names the tests' double,
/// and only a debug build (what the tests run) reads it: the notifier runs outside any jail with
/// text the model wrote, so a release build never lets the environment pick the program (as
/// `ssh::enabled` does for `CLIO_TEST_SSH`). The one place that decides it, for the notices here,
/// the doctor and the tool host's `notify` (S-83).
fn notify_path_of(debug: bool, var: impl FnOnce() -> Option<std::ffi::OsString>) -> PathBuf {
    debug
        .then(var)
        .flatten()
        .map_or_else(|| PathBuf::from(super::desktop::NOTIFIER), PathBuf::from)
}

/// `notify_path_of` for this process.
pub(crate) fn notify_path() -> PathBuf {
    notify_path_of(cfg!(debug_assertions), || {
        std::env::var_os("CLIO_NOTIFY_SEND")
    })
}

/// Where the desktop's bus is, which a notifier needs and the tool host's empty environment does
/// not have: only these two variables, and only when they say something.
fn notify_env_of(var: impl Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    clio_toolhost::notify::NOTIFY_ENV
        .iter()
        .filter_map(|k| {
            var(k)
                .filter(|v| !v.is_empty())
                .map(|v| ((*k).to_owned(), v))
        })
        .collect()
}

/// `notify_env_of` for this process.
pub(crate) fn notify_env() -> Vec<(String, String)> {
    notify_env_of(|k| std::env::var(k).ok())
}

/// The notifier, when there is one.
pub(crate) fn notifier() -> Option<PathBuf> {
    Some(notify_path()).filter(|p| p.is_file())
}

/// Channel `key`'s name in a notice; empty for `principal`, whose notices are Clio's own.
fn place_name(d: &Dirs, key: &str) -> String {
    clio_toolhost::channels::get(&super::channels::dir(d), key)
        .filter(|c| c.key != clio_toolhost::channels::MAIN)
        .map_or_else(String::new, |c| {
            let name = (super::channels::doc_of(d, key).map(|doc| doc.title))
                .or_else(|| super::task_work::task_of(d, key).map(|t| t.title))
                .unwrap_or(c.name);
            clio_brain::pi::round::cap(&sanitize::line(&name), 40)
        })
}

/// What the person is told of a turn in channel `place` (`place_name`) that did not finish: never
/// why, which is in the record.
fn cut_words(place: &str) -> String {
    match place {
        "" => tr!(
            "No pude terminar lo que me pediste. Escríbeme «sigue» y lo retomo",
            "I could not finish what you asked. Write me «go on» and I take it up again"
        ),
        name => tr!(
            "No pude terminar lo de {name}. Escríbeme «sigue» y lo retomo",
            "I could not finish what I had in {name}. Write me «go on» and I take it up again"
        ),
    }
}

/// `cut_words` of channel `key`.
pub(crate) fn cut_notice(d: &Dirs, key: &str) -> String {
    cut_words(&place_name(d, key))
}

/// The one notice of a turn that ended, if any (S-83): the person's yes is missing (`kinds`, fixed
/// words), it did not finish, or the first line of what Clio said (`first`). None when she notified
/// them herself in it (`told`), when they stopped it or took the conversation, for the summary, which
/// has its own, and for a turn of hers (`words`: it did not carry the person's) that says there is
/// `nothing` for them.
fn turn_notice(
    place: &str,
    (why, words): (&AwayWhy, bool),
    outcome: &Outcome,
    kinds: &[&str],
    first: &str,
    told: bool,
) -> Option<String> {
    let ended = matches!(outcome, Outcome::Done | Outcome::Left(_)) || outcome.unfinished();
    if told || !ended || *why == AwayWhy::Brief {
        return None;
    }
    if !kinds.is_empty() {
        let what = super::pending::kinds_line(kinds);
        return Some(match place {
            "" => tr!("Falta tu sí: {what}", "Your yes is missing: {what}"),
            name => tr!(
                "Falta tu sí en {name}: {what}",
                "Your yes is missing in {name}: {what}"
            ),
        });
    }
    // What the person asked for: their words, or a turn that goes on with them.
    let theirs = matches!(why, AwayWhy::Web | AwayWhy::Resume | AwayWhy::Wake(_));
    if outcome.unfinished() && theirs {
        return Some(cut_words(place));
    }
    (!first.is_empty() && (words || !is_nothing(first))).then(|| first.to_owned())
}

/// The first line of Clio's Markdown `text`, in plain words.
fn plain_line(text: &str) -> String {
    use pulldown_cmark::{Event as Md, Options, Parser, TagEnd as T};
    let mut line = String::new();
    for e in Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH) {
        match e {
            Md::Text(t) | Md::Code(t) => line.push_str(&t),
            Md::End(T::TableCell) => line.push(' '),
            // A mark inside the line: it goes on.
            Md::End(T::Emphasis | T::Strong | T::Strikethrough | T::Link | T::Image) => {}
            Md::SoftBreak | Md::HardBreak | Md::End(_) if !line.trim().is_empty() => break,
            _ => {}
        }
    }
    // A block of code comes whole.
    line.trim().lines().next().unwrap_or_default().to_owned()
}

/// What a notice says of Clio's `text` in conversation `run` (nothing of a reaction): its first line, plain and with nothing
/// secret (`notify` cuts it). Fixed words in a conversation the judge marked, where the model may have
/// been told what to write, and when the vault cannot clean it.
fn first_told(d: &Dirs, run: &str, text: &str) -> String {
    if is_reaction(text) {
        return String::new();
    }
    let line = plain_line(text);
    if line.is_empty() || is_nothing(&line) {
        return line;
    }
    let m = super::pending::marks_of(d, run);
    let marked = m.suspect || m.silent || m.late;
    let clean = (!marked).then(|| no_secret(d, &line)).flatten();
    clean.unwrap_or_else(|| {
        pick(
            "Te respondí: ábrelo para leerlo",
            "I answered you: open it to read it",
        )
        .to_owned()
    })
}

/// `text` cleaned as what the model notifies is; `None`: the vault, which knows its secrets, cannot
/// say.
fn no_secret(d: &Dirs, text: &str) -> Option<String> {
    use super::vault;
    let t = super::debug::scrubber(d).scrub(&clio_toolhost::sanitize(text));
    if vault::state(d) == vault::State::Missing {
        return Some(t);
    }
    clio_vault::VaultClient::new(&vault::gateway_socket(d).ok()?)
        .with_timeout(Duration::from_secs(2))
        .scrub(&t)
        .ok()
}

/// Tells the person `words`, shaped as what the model notifies is, about channel `key`: on the page,
/// which sends it to their devices when it is not looked at, or on the desktop when they write from
/// the terminal. In a channel they never wrote in, where they write in `principal`.
fn notify(d: &Dirs, key: &str, prog: Option<&Path>, words: &str) {
    use clio_toolhost::notify as to;
    let (web, words) = (d.data.join("web"), to::shape(words));
    let at = if super::web::chat::said_in(d, key).1 == 0 {
        clio_toolhost::channels::MAIN
    } else {
        key
    };
    if to::on_page(&web, at) {
        // Best effort too: the page shows what waits anyway.
        let _ = to::leave(&web, key, &words);
    } else if let Some(p) = prog {
        // Best effort: a desktop that does not show it loses nothing (the notice is kept). Through
        // the tool host's sender: the same command line, the same limit of 3 s.
        let _ = to::show(p, &notify_env(), &words);
    }
}

/// Tells the person `words` about channel `key`, said by Clio's own code (S-100).
pub(crate) fn tell(d: &Dirs, key: &str, words: &str) {
    notify(d, key, notifier().as_deref(), words);
}

/// Says once, in the channel each came from, what waited past its time with no answer (A5): one
/// line a channel in its chat, and in the terminal's next one for who writes there. `run-due` and the
/// page both look; each item is one of theirs alone (`take_expired`).
pub(crate) fn tell_expired(d: &Dirs, now_ms: i64) {
    use clio_toolhost::channels;
    let root = root(d);
    // One look at a time, so what ran out together is one line: another's tells it all.
    let one = mkdir_private(&root).and_then(|()| try_lock(&root.join(EXPIRED_LOCK)));
    let Ok(Some(_one)) = one else { return };
    let mut by = BTreeMap::<String, Vec<&'static str>>::new();
    for p in clio_toolhost::pending::take_expired(&super::pending::state(d), now_ms) {
        let key = Some(key_of(d, &p.run))
            .filter(|k| channels::get(&super::channels::dir(d), k).is_some())
            .unwrap_or_else(|| channels::MAIN.into());
        by.entry(key)
            .or_default()
            .push(super::pending::kind_words(&p));
    }
    for (key, kinds) in by {
        let text = tr!(
            "Se venció lo que esperaba tu sí: {}. Si todavía lo quieres, dímelo",
            "What waited for your yes ran out of time: {}. If you still want it, tell me",
            super::pending::kinds_line(&kinds)
        );
        super::web::chat::note(d, &key, &text);
        push_told(d, &text, told_on_page(d, &key, None));
    }
}

/// What the model notified during a run (S-83): the clean texts of its `notify` lines
/// in the action log, for conversation `run` since `since_ms`, so the chat's notices keep them.
fn notified(d: &Dirs, run: &str, since_ms: i64) -> Vec<String> {
    let log =
        fs::read_to_string(super::pending::state(d).join("actions.jsonl")).unwrap_or_default();
    log.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| {
            v["tool"] == "notify"
                && v["outcome"] == "notified"
                && v["run"] == run
                && v["at_ms"].as_i64().is_some_and(|t| t >= since_ms)
        })
        .filter_map(|v| {
            v["what"].as_str().map(|t| {
                sanitize::line(&clio_toolhost::notify::plain(t))
                    .trim()
                    .to_owned()
            })
        })
        .collect()
}

/// `clio away run`: one away run in conversation `run`. `data`: outside text that goes with it,
/// judged strictly first, with Clio's request `ask` (`None`: the resume, with `RESUME_ASK`).
pub fn run(
    d: &Dirs,
    run: &str,
    why: &AwayWhy,
    data: Option<&str>,
    ask: &'static str,
    chain: Option<u8>,
) -> Res<Outcome> {
    // A shutdown signals the whole group: the turn Pi was cut in must keep its mark (S-81).
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
        signal_hook::flag::register(sig, turn_mark::LEAVING_BY_SIGNAL.clone())
            .map_err(|e| format!("signals: {e}"))?;
    }
    let cfg = Config::load(d).map(|c| c.away).unwrap_or_default();
    let dirs = Arc::new(d.clone());
    let open = || -> Result<Arc<dyn Session>, String> {
        let s = clio_brain::pi::sessions::list_sessions(&super::pi::paths(d).sessions_dir())
            .sessions
            .into_iter()
            .find(|s| s.id == run)
            .ok_or(PI_GONE)?;
        LocalSource::new(dirs.clone())
            .away()
            .open(&Target::Existing {
                reference: s.path.display().to_string(),
            })
            .map(|o| o.session)
    };
    run_with(
        d,
        run,
        why,
        data,
        ask,
        &Ctx {
            ready: ready(d, run),
            open: &open,
            max_turns: cfg.max_turns,
            max: Duration::from_secs(cfg.max_seconds),
            elapsed: &|b: Instant| b.elapsed(),
            grace: GRACE,
            notify: notifier(),
            leaving: &turn_mark::LEAVING_BY_SIGNAL,
            chain,
            sink: None,
            turned: None,
            acted: None,
            sending: None,
            ordered: false,
            hers: false,
            review: None,
            more: None,
        },
    )
}

/// Leaves in `running.json` that this process works in conversation `run`.
fn works(root: &Path, lane: Option<&str>, run: &str, why: &AwayWhy, at_ms: i64) -> Res<()> {
    let pid = std::process::id();
    let running = Running {
        run: run.to_owned(),
        why: why.label(),
        pid,
        pid_start: turn_mark::pid_start(pid).unwrap_or(0),
        started_ms: at_ms,
    };
    write_private(
        &root.join(lane_file(RUNNING, lane)),
        &serde_json::to_vec(&running).map_err(|e| e.to_string())?,
    )
}

/// Takes away `running.json` and what was asked of the run in `dir`.
fn clean(root: &Path, lane: Option<&str>, dir: &Path) {
    for f in [
        root.join(lane_file(RUNNING, lane)),
        dir.join(PERSON_WANTS),
        dir.join(AWAY_STOP),
        dir.join(CUT),
    ] {
        let _ = fs::remove_file(f);
    }
}

fn run_with(
    d: &Dirs,
    run: &str,
    why: &AwayWhy,
    data: Option<&str>,
    ask: &'static str,
    c: &Ctx<'_>,
) -> Res<Outcome> {
    if let Err(reason) = &c.ready {
        return Ok(not_run(d, run, why, reason));
    }
    let root = root(d);
    mkdir_private(&root)?;
    let key = key_of(d, run);
    let lane = lane(d, &key);
    let Some(_machine) = try_lock(&root.join(lane_file(MACHINE_LOCK, lane)))? else {
        return Ok(Outcome::Busy);
    };
    let dir = d.runs.join(run);
    // Looked at, not held: opening takes it (a chat that comes between makes the open say so).
    let free = try_lock(&dir.join("session.lock"))?.is_some();
    if !free {
        return Ok(Outcome::Busy);
    }
    let clean = || clean(&root, lane, &dir);
    // What a run that a crash or `RuntimeMaxSec` ended left behind asks nothing of this one.
    clean();
    doors::sweep(d, c.notify.as_deref());
    let (at_ms, began) = (now_ms(), Instant::now());
    works(&root, lane, run, why, at_ms)?;
    // Who does a task (S-100): what it came to is told by who asked for it.
    let does = super::task_work::task_of(d, &key).is_some();
    if does {
        super::task_work::begins(d, &key);
    }
    let read = super::web::chat::is_read(d, &key);
    // Before the session opens, which writes in it.
    let unread = [WAKE_ASK, NEWS_ASK].contains(&ask) && super::web::chat::left_unread(d, &key);
    let said = data
        .filter(|_| unread)
        .map(|t| format!("{LEFT_UNREAD}\n{t}"));
    let data = said.as_deref().or(data);
    let s = match (c.open)() {
        Ok(s) => s,
        Err(e) => {
            clean();
            if e == OPEN_ELSEWHERE {
                return Ok(Outcome::Busy);
            }
            // A wake of a conversation whose Pi file is gone will never open it: it is dropped.
            if e == PI_GONE && data.is_some() {
                return Ok(Outcome::Gone);
            }
            return Ok(not_run(d, run, why, &format!("{NOT_OPEN}: {e}")));
        }
    };
    let waited: Vec<String> = s.waiting().into_iter().map(|p| p.id).collect();
    // Dropped however this ends, once the session is shut: what changed meanwhile is told (S-96).
    let _doors = doors::watch(d, run, c.notify.as_deref());
    // A resume goes on only with the mark of a turn a restart cut, still there: another resume or
    // a chat that went on in the gap since `run-due` counted it has handled it (no turn, no notice).
    if data.is_none()
        && turn_mark::read(&dir).map(|m| turn_mark::cut(&m)) != Some(turn_mark::Cut::Restart)
    {
        s.shutdown();
        clean();
        return Ok(Outcome::Busy);
    }
    // A wake's turn rewrites the mark and clears it: a turn a restart cut that waits for the chat's
    // or the resume's go is left as it is; one the chat could only have said was cut (a closed window,
    // a chat that fell) is said now, in a notice, before the mark goes. The person's words from the
    // page go on from either, as theirs in the chat do.
    if data.is_some()
        && let Some(m) = turn_mark::read(&dir)
    {
        match turn_mark::cut(&m) {
            turn_mark::Cut::Restart if *why == AwayWhy::Web => {}
            turn_mark::Cut::Restart => {
                s.shutdown();
                clean();
                return Ok(Outcome::Busy);
            }
            turn_mark::Cut::Left | turn_mark::Cut::Orphan => {
                push(d, &format!("«{}»: {}", title(d, run), turn_mark::CUT_NOTE));
                turn_mark::clear(&dir);
            }
            turn_mark::Cut::Running => {}
        }
    }
    // The turns of this run are Clio's own (its tool host is `--away` already): a wake's, at its
    // place in the chain of wakes; a resumed one, as the cut turn's mark says it was. If the
    // tool host does not take that, nothing would wait for the person in the turn: none runs.
    // The page's turn is the person's, as one they type in the chat. The one their yes starts is
    // Clio's own, and goes on with what they asked for (`ordered_turn`, S-94); one for an idea is
    // her own and no more: they asked for it by its title.
    let web = *why == AwayWhy::Web;
    if web && !c.ordered && !c.hers {
        s.own_turn(false);
    } else if !(match c.chain {
        _ if c.review.is_some() => s.review_turn(c.review.unwrap_or_default(), c.ordered),
        _ if c.ordered => s.ordered_turn(),
        None if data.is_none() => onward::own_resume(&*s, &dir),
        chain => onward::own_turn(&*s, chain),
    }) {
        s.shutdown();
        clean();
        return Ok(not_run(
            d,
            run,
            why,
            "the tool host did not take the turn as Clio's own, so nothing would wait for you in it",
        ));
    }
    // `Err((why, final))`: `final` is the judge's own word on what it carried (a flag), which will
    // not change; the tool host not marking it, or the judge not answering (`JUDGE_SILENT`), says
    // nothing of it.
    let starts = match data {
        // The person's own words: her message, never outside text to judge. With none, there is
        // nothing to.
        Some(t) if web && (!c.hers || t.is_empty()) => Ok(()),
        Some(data) => s
            .judged(data, ask)
            .map(|shown| s.queue_judged(&shown, ask))
            .map_err(|e| (format!("{NOT_CLEAN}: {e}"), !transient(&e))),
        None => s.go_on(Why::Resume).then_some(()).ok_or_else(|| {
            (
                "it may not go on by itself now: something waits for you".to_owned(),
                false,
            )
        }),
    };
    if let Err((reason, judged)) = starts {
        s.shutdown();
        clean();
        let o = not_run(d, run, why, &reason);
        // What it carried was not let through: it will not be, however often it is tried.
        return Ok(if judged { Outcome::Withheld(reason) } else { o });
    }
    let words = data.filter(|_| web && !c.hers).unwrap_or("");
    let (outcome, turns, last, joined) = go(d, run, &*s, c, began, words, why);
    // Its first turn failed before any prompt, or its model before it did anything: nothing ran, so
    // nothing of it is settled as run.
    if let Outcome::NotRun(reason) = &outcome {
        s.shutdown();
        clean();
        return Ok(not_run(d, run, why, reason));
    }
    // Only now: a reason it still did not run for is told once, not at each try.
    let _ = with_json::<BTreeMap<String, String>, _>(&root, BLOCKED, |b| b.remove(run));
    let waits = s.waiting();
    let waiting = waits.len();
    // Of a task's nothing is asked by the person here: it may end with `nothing` for them.
    let apart = (does || c.review.is_some()) && !joined && words.trim().is_empty();
    let theirs = !apart && c.hers || joined || !words.trim().is_empty();
    let outcome = match outcome {
        Outcome::Done if waiting > 0 => Outcome::Left(waiting),
        Outcome::Done if theirs && last.trim().is_empty() => Outcome::Failed(NO_WORDS.into()),
        o => o,
    };
    // Before the session lock goes (`shutdown`): a chat that opens then finds nothing of this run
    // but its record and notice. A turn a signal cut keeps its mark, and so does the cut turn a run
    // that ran none was to resume (the chat's open finds it).
    if turns > 0 && !c.leaving.load(Ordering::SeqCst) {
        turn_mark::clear(&dir);
    }
    let first = first_line(d, &last);
    let rec = AwayRun {
        at_ms,
        run: run.to_owned(),
        why: why.label(),
        outcome: outcome.said(),
        turns,
        ms: i64::try_from(began.elapsed().as_millis()).unwrap_or(i64::MAX),
        first_line: first.clone(),
    };
    let logged = keep(d, rec);
    let told = notified(d, run, at_ms);
    // Her turn had nothing for the person: no word of it, no notice, and the channel is as read as it
    // was. What failed, what she notified and what waits for them since are told all the same.
    let nothing = (!web || c.review.is_some()) && is_nothing(&last);
    let quiet = nothing
        && matches!(outcome, Outcome::Done | Outcome::Left(_))
        && told.is_empty()
        && waits.iter().all(|p| waited.contains(&p.id));
    let mut text = format!("Clio went on by herself ({})", why.label());
    if !first.is_empty() && !nothing {
        text = format!("{text}: {first}");
    }
    match &outcome {
        Outcome::Stopped(r) if !hers(r) => text.push_str(&format!(" · she stopped: {r}")),
        Outcome::Failed(r) => text.push_str(&format!(" · her model failed: {r}")),
        Outcome::Yielded => text.push_str(STOPPED_FOR_YOU),
        _ => {}
    }
    if !told.is_empty() {
        text.push_str(&format!(" · she notified you: «{}»", told.join("», «")));
    }
    if waiting > 0 {
        text.push_str(&format!(" · {waiting} decisions wait for you"));
    }
    // Set aside now: what waited before was told by the turn that left it.
    let kinds: Vec<_> = (waits.iter())
        .filter(|p| p.created_ms >= at_ms)
        .map(super::pending::kind_words)
        .collect();
    // Nothing of it began (a signal came first): what it carried waits for its next turn. The page's
    // may also go again in a new session: `web` says what came of it.
    let again =
        turns == 0 || web && matches!(&outcome, Outcome::Failed(e) if super::chat::local::stuck(e));
    // Who does a task tells the person only what waits for their yes; one that was cut goes on.
    let kept = apart && (outcome.unfinished() || does && kinds.is_empty());
    if !again
        && !kept
        && let Some(t) = turn_notice(
            &place_name(d, &key),
            (why, theirs),
            &outcome,
            &kinds,
            &first_told(d, run, &last),
            !told.is_empty(),
        )
    {
        notify(d, &key, c.notify.as_deref(), &t);
    }
    // The page's own turns, and those Clio begins, end with their events (`chat::ended`).
    if turns > 0
        && !does
        && outcome.unfinished()
        && matches!(why, AwayWhy::Resume | AwayWhy::Wake(_) | AwayWhy::News)
    {
        super::web::chat::note(d, &key, super::web::chat::cut_note());
    }
    if does && !web {
        super::task_work::ended(d, &key, &outcome);
    }
    // The page's turn is on the page: no notice for the next chat.
    if !web && !quiet && !does {
        push(d, &text);
    }
    clean();
    s.shutdown();
    if quiet && read {
        super::web::chat::mark_read(d, &key);
    }
    logged?;
    Ok(outcome)
}

/// The first line of Clio's last message, scrubbed, cleaned and cut.
fn first_line(d: &Dirs, text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    sanitize::line(&super::debug::scrubber(d).scrub(line))
        .trim()
        .chars()
        .take(FIRST_MAX)
        .collect()
}

/// What one turn left: how it ran, and what ended it from outside.
struct Ended {
    ran: Result<RunSummary, String>,
    /// The turn sent anything (an event came): it reached its prompt.
    seen: bool,
    /// It was cut for what the person wrote meanwhile (`Meanwhile`), and stopped there.
    joined: bool,
    flagged: bool,
    timed: bool,
}

/// The turns: the first (with the person's `words`, the page's; empty: Clio's own), then each
/// the chat's decision lets go on, or the person by writing again on the page (`Meanwhile`). The
/// outcome, the turns run, Clio's last words, and whether the person wrote again.
fn go(
    d: &Dirs,
    run: &str,
    s: &dyn Session,
    c: &Ctx<'_>,
    began: Instant,
    words: &str,
    why: &AwayWhy,
) -> (Outcome, u8, String, bool) {
    let web = *why == AwayWhy::Web;
    let dir = d.runs.join(run);
    let (mut turns, mut last, mut list) = (0u8, String::new(), Vec::new());
    // Something was done at a turn's end that the model has not been told in a turn of its own.
    let mut owed = false;
    let time = || Outcome::Stopped(format!("{TIME_UP} (away.max_seconds: {})", c.max.as_secs()));
    // Asked before the first turn too: nothing of hers to finish yet.
    let asked = || {
        if dir.join(CUT).exists() {
            Some(Outcome::Stopped("you stopped her (the page)".into()))
        } else if dir.join(AWAY_STOP).exists() {
            Some(Outcome::Stopped("you stopped her (clio away stop)".into()))
        } else {
            yield_wanted(&dir).then_some(Outcome::Yielded)
        }
    };
    if let Some(o) = asked() {
        let o = match o {
            // Not sent yet, they wait for the chat that wants the conversation.
            Outcome::Yielded if web => Outcome::Busy,
            Outcome::Stopped(_) if web => unsent(),
            o => o,
        };
        return (o, 0, last, false);
    }
    let mut words = words.to_owned();
    // What they wrote meanwhile: whether any, whether a turn was cut for it, and the turns until then.
    let (mut joined, mut cut_for_it, mut before) = (false, false, 0u8);
    let signal = || Outcome::Stopped(SIGNAL.into());
    let outcome = loop {
        if c.leaving.load(Ordering::SeqCst) {
            break signal();
        }
        if turns == 0 && c.sending.is_some_and(|f| !f()) {
            break Outcome::Busy;
        }
        if let Some(more) = c.more.and_then(|m| (m.take)()) {
            // Theirs from here, whoever began it.
            if words.is_empty() {
                s.own_turn(false);
            } else {
                words.push_str("\n\n");
            }
            words.push_str(&more);
            (joined, before) = (true, turns);
            if cut_for_it {
                s.joins();
            }
        } else if let Some(more) = (c.more.filter(|_| turns > 0)).and_then(|m| (m.brief)()) {
            // Of a task's: Clio's own words from where it was asked for, read as those it began with, and
            // with the leave it began with, if the person wrote there since.
            let own = || match c.ordered {
                true => s.ordered_turn(),
                false => super::tui::onward::own_turn(s, None),
            };
            if joined && !own() {
                break Outcome::Stopped(format!("{BROKE}: the turn was not taken as Clio's own"));
            }
            match s.judged(&more, WORK_MORE_ASK) {
                Ok(shown) => s.queue_judged(&shown, WORK_MORE_ASK),
                Err(e) if transient(&e) => {
                    break Outcome::Stopped(format!("{BROKE}: {e}"));
                }
                Err(e) => break Outcome::Withheld(format!("{NOT_CLEAN}: {e}")),
            }
            before = turns;
        } else if cut_for_it {
            // Not to be read now: it waits for a turn of its own.
            break Outcome::Stopped("what you wrote meanwhile could not be read".into());
        }
        cut_for_it = false;
        turns = turns.saturating_add(1);
        let t = turn(
            d,
            run,
            s,
            c,
            began,
            &mut list,
            &std::mem::take(&mut words),
            web,
        );
        if let Some(f) = c.turned {
            f(s);
        }
        if t.joined {
            // What she was writing goes: they have read none of it.
            last.clear();
        } else if let Ok(sum) = &t.ran
            // `nothing` after words of hers takes none of them back.
            && !sum.text.trim().is_empty()
            && (last.is_empty() || !is_nothing(&sum.text))
        {
            last.clone_from(&sum.text);
        }
        // Cut (the person, a signal, the time) before anything came of its prompt.
        let cut = c.leaving.load(Ordering::SeqCst) || t.timed || asked().is_some();
        if web && turns == 1 && !t.seen && t.ran.is_err() && cut {
            break unsent();
        }
        if t.flagged {
            break Outcome::Stopped(if round::marks(d, run).0 {
                READ_FLAGGED.into()
            } else {
                READ_UNREAD.into()
            });
        }
        // Read now, not as the turn ended: nothing from here to `act` acts, so nothing is done in
        // the person's place once the process is leaving.
        if c.leaving.load(Ordering::SeqCst) {
            break signal();
        }
        // The looker cancelled for the person's ask: it is still there (`clean` is at the end).
        if let Some(o) = asked() {
            break o;
        }
        if t.timed {
            break time();
        }
        let sum = match t.ran {
            Ok(sum) => sum,
            // The first turn failed before any prompt (what it carried was not given): no run.
            Err(e) if turns == 1 && !t.seen => {
                break Outcome::NotRun(format!(
                    "its turn did not start: {}",
                    clio_brain::pi::round::cap(&e, 300)
                ));
            }
            Err(e) => {
                break Outcome::Stopped(format!(
                    "{BROKE}: {}",
                    clio_brain::pi::round::cap(&e, 300)
                ));
            }
        };
        if t.joined {
            cut_for_it = true;
            continue;
        }
        if sum.text.trim().is_empty() && !sum.errors.is_empty() {
            let e = clio_brain::pi::round::cap(&sum.errors.join("; "), 300);
            let carries = matches!(
                why,
                AwayWhy::Wake(_)
                    | AwayWhy::News
                    | AwayWhy::Start
                    | AwayWhy::Further
                    | AwayWhy::Brief
            );
            break if turns == 1 && carries && unanswered(&sum) {
                Outcome::NotRun(format!("its model failed: {e}"))
            } else {
                Outcome::Failed(e)
            };
        }
        if let Some(stop) = sum.stopped.filter(|s| *s != Stop::Repeats) {
            break Outcome::Stopped(format!("{CAPPED}: {}", stop.name()));
        }
        owed |= act(d, s, c.acted.is_some());
        if let Some(f) = c.acted {
            f(s);
        }
        // What is left hangs on what it asked: it goes on when the answer comes.
        let open = list.iter().any(|(st, _)| *st != todo::Status::Done)
            && !super::task_work::asks(d, &key_of(d, run));
        let next = onward::next(&sum, open, false);
        if next.is_none() && !owed {
            break Outcome::Done;
        }
        if turns - before >= c.max_turns {
            break Outcome::Stopped(format!(
                "{TOO_MANY} {turns} turns and was not done (away.max_turns)"
            ));
        }
        if (c.elapsed)(began) >= c.max {
            break time();
        }
        // Not going on, what was done is told in a turn she starts by herself (the chat's own
        // turn after its check); going on, it waits for the end of that.
        if !next.is_some_and(|n| s.go_on(n)) {
            if !owed {
                break Outcome::Done;
            }
            owed = false;
        }
    };
    // Cut before `act`: what it set aside waits all the same.
    if let Some(f) = c.acted {
        f(s);
    }
    (outcome, turns, last, joined)
}

/// What the chat does once a turn ended and it is idle: what bypass answers of what waits
/// (`tui::grant_waiting`, the same path as the person's yes; `away.keeps` still waits) and Clio's
/// own free requests (`manage_news`). Whether anything was done that the model hears of now. In the
/// page's turn (`button`) a server that only waits for the person's sign-in is not: the chat has its
/// button, and the turn that tells of it is the one after they sign in (`web::chat::signed`).
pub(crate) fn act(d: &Dirs, s: &dyn Session, button: bool) -> bool {
    let before = s.waiting();
    let granted = super::tui::grant_waiting(d, s).unwrap_or_default().len();
    let left: Vec<String> = s.waiting().into_iter().map(|p| p.id).collect();
    let quiet = before
        .iter()
        .filter(|p| button && !left.contains(&p.id))
        .filter_map(super::chat::local::sign_in_of)
        .filter(|(name, _)| super::mcp_login::waits_now(d, name))
        .count();
    let (notes, runs) = s.manage_news();
    for r in &runs {
        s.manage_run(r);
    }
    granted > quiet || !notes.is_empty() || !runs.is_empty()
}

/// One turn: Clio's own (no words) or the page's (the person's `words`, `web`), watched for a
/// judge flag (`round::ender`, not in the page's run: she is there), her checklist, the person
/// wanting the conversation, cutting it from the page or writing there again, and the run's time.
#[allow(clippy::too_many_arguments)]
fn turn(
    d: &Dirs,
    run: &str,
    s: &dyn Session,
    c: &Ctx<'_>,
    began: Instant,
    list: &mut Vec<todo::Item>,
    words: &str,
    web: bool,
) -> Ended {
    let dir = d.runs.join(run);
    let key = key_of(d, run);
    let does = super::channels::is_hidden(d, &key);
    let cancel = Cancel::new();
    let (flagged, timed, done, seen, joined) = (
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
        AtomicBool::new(false),
    );
    // The tools running now, and whether her answer is whole: nothing to cut for what they write.
    let (tools, answered) = (AtomicUsize::new(0), AtomicBool::new(false));
    let (max, grace, leaving, waits) = (c.max, c.grace, c.leaving, c.more.map(|m| m.waits));
    let ran = std::thread::scope(|sc| {
        // Looked at every second, also while a command runs with no event.
        let looker = sc.spawn(|| {
            let mut asked: Option<Instant> = None;
            let mut wrote = false;
            while !done.load(Ordering::SeqCst) {
                if leaving.load(Ordering::SeqCst) {
                    cancel.cancel();
                    return;
                }
                if began.elapsed() >= max {
                    timed.store(true, Ordering::SeqCst);
                    cancel.cancel();
                    return;
                }
                // The page's stop cuts now: the person is the one asking, for this turn.
                if dir.join(CUT).exists() {
                    cancel.cancel();
                    return;
                }
                if yield_wanted(&dir) && asked.get_or_insert_with(Instant::now).elapsed() >= grace {
                    cancel.cancel();
                    return;
                }
                wrote = wrote || waits.is_some_and(|w| w());
                if wrote
                    && seen.load(Ordering::SeqCst)
                    && tools.load(Ordering::SeqCst) == 0
                    && !answered.load(Ordering::SeqCst)
                {
                    joined.store(true, Ordering::SeqCst);
                    cancel.cancel();
                    return;
                }
                // Between one tool and the next there may be little time.
                std::thread::park_timeout(if wrote { LOOK / 10 } else { LOOK });
            }
        });
        let mut ender = round::ender(d, run, &flagged, &cancel);
        let mut watch = |e: &Event| {
            match e {
                Event::ToolStart { .. } => _ = tools.fetch_add(1, Ordering::SeqCst),
                Event::ToolEnd { .. } => {
                    let less = |n: usize| Some(n.saturating_sub(1));
                    _ = tools.fetch_update(Ordering::SeqCst, Ordering::SeqCst, less);
                }
                Event::MessageEnd(m) if m.role == "assistant" => {
                    let whole = matches!(m.stop_reason.as_deref(), Some("stop" | "length"));
                    answered.store(whole, Ordering::SeqCst);
                }
                _ => {}
            }
            // Last: the looker cuts by what the lines above keep.
            seen.store(true, Ordering::SeqCst);
            // The person is at the page: a mark goes on as in her chat (S-72).
            if !web {
                ender(e);
            }
            if let Some(l) = todo::parse(e) {
                if does {
                    super::task_work::steps(d, &key, &l);
                }
                *list = l;
            }
            if let Some(f) = c.sink {
                f(e);
            }
        };
        let r = round::ran_of(s.run_prompt(words, &cancel, &mut watch));
        done.store(true, Ordering::SeqCst);
        looker.thread().unpark();
        r
    });
    Ended {
        // Settled by itself meanwhile: a turn as any other.
        joined: joined.load(Ordering::SeqCst) && ran.as_ref().is_ok_and(|s| s.aborted),
        ran,
        flagged: flagged.load(Ordering::SeqCst),
        timed: timed.load(Ordering::SeqCst),
        seen: seen.load(Ordering::SeqCst),
    }
}

fn read_log(d: &Dirs) -> Vec<AwayRun> {
    fs::read_to_string(root(d).join(LOG))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// What a person's chat tells once, the first time it opens after away became always on.
pub const TOLD_LINE: &str = "Clio now goes on by herself in your conversation when you are not at the chat: with the judge on, she begins your new channels, goes on in them and says good morning with a summary, and with bypass too she resumes a turn a restart cut, runs the wakes she set for herself and acts on what her round found. What sends something out or spends money always waits for you. clio away off turns it off.";
/// In `<data>/away/`: `TOLD_LINE` was shown.
const TOLD: &str = "told";

/// `TOLD_LINE` the first time it is asked for, then nothing: the marker is created exclusively, so
/// of two chats opening together only one tells it. Not told (and not used up) while the person
/// has away off, for it would be untrue.
pub fn take_told(d: &Dirs) -> Option<String> {
    if is_off(d) {
        return None;
    }
    let root = root(d);
    mkdir_private(&root).ok()?;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(root.join(TOLD))
        .ok()
        .map(|_| TOLD_LINE.to_owned())
}

/// The away runs' notices no chat has shown yet, now marked seen.
pub fn take_notices(d: &Dirs) -> Vec<String> {
    services::take_from(&root(d), NOTICES, |n| sanitize::line(&n.text))
}

/// Starts `clio away run <run> <why>` in a transient user service of its own (`outside::start_turn`:
/// `sudo` works in it as at a terminal), stopped from outside 5 minutes past `away.max_seconds`,
/// and does not wait.
pub fn start(d: &Dirs, systemd_run: &Path, exe: &Path, run: &str, why: &AwayWhy) -> Res<()> {
    let max = Config::load(d)
        .map(|c| c.away)
        .unwrap_or_else(|_| AwayCfg::default())
        .max_seconds;
    let mut args = vec!["away", "run", run];
    args.extend(why.args());
    super::outside::start_turn(systemd_run, max.saturating_add(300), exe, &args)
}

/// In `<data>/away/`: the tries of each wake, and of the round's news, that failed for a reason that
/// may pass.
const TRIES: &str = "tries.json";

/// The failed tries of a wake or a batch of news, and when the next one may go.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
struct Failed {
    n: u8,
    next_ms: i64,
}

/// How long after each failed try the next one waits: the last comes after the five hours a spent
/// quota of the model may last.
pub(crate) const WAITS_MS: [i64; 4] = [60_000, 600_000, 3_600_000, 4 * 3_600_000];

/// The failed tries of each waiting wake.
fn tries(d: &Dirs) -> BTreeMap<String, Failed> {
    fs::read_to_string(root(d).join(TRIES))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// One more failed try of wake `id`, at `now_ms`: the count so far, with this one.
fn failed_try(d: &Dirs, id: &str, now_ms: i64) -> u8 {
    with_json::<BTreeMap<String, Failed>, _>(&root(d), TRIES, |m| {
        let f = m.entry(id.to_owned()).or_default();
        let wait = WAITS_MS.get(usize::from(f.n)).copied().unwrap_or(0);
        f.n = f.n.saturating_add(1);
        f.next_ms = now_ms.saturating_add(wait);
        f.n
    })
    .unwrap_or(MAX_TRIES)
}

/// What a look at a due wake decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    Run,
    Wait(String),
    Drop(String),
}

pub const GONE: &str = "its conversation is gone";
pub const PAST: &str = "past its time";
/// The judge marked its conversation, or did not let its note through: told as what it comes to.
pub const MARKED: &str = "it stayed in an earlier conversation";
pub const WITHHELD: &str = "its note could not be used";
/// Tries a wake's run may fail for reasons that may pass before it is dropped: one after each wait
/// of `WAITS_MS`, and the first.
pub const MAX_TRIES: u8 = 5;
pub const TRIED: &str = "it could not run after 5 tries";
/// Why a wake whose last try failed waits.
const LATER: &str = "its last try failed: it waits for the next one";
/// What opening says when the conversation's Pi file is not there.
pub const PI_GONE: &str = "its Pi session is gone";

/// What to do with a wake that is due in `w.run`, decided in one place (the run, the `run-due` look
/// and, in a chat, the chat's own look): drop it for good (its conversation is gone, its time
/// passed, the judge marked the conversation), wait (it cannot run now: the vault, away off, a text
/// the judge has yet to read, a try that failed just now), or run it. `ready` says whether Clio may
/// go on by herself in a conversation now.
pub fn wake_gate(
    d: &Dirs,
    w: &Wake,
    now_ms: i64,
    ready: &dyn Fn(&str) -> Result<(), String>,
) -> Gate {
    if !valid_id(&w.run) || !d.runs.join(&w.run).is_dir() {
        return Gate::Drop(GONE.into());
    }
    if w.until_ms.is_some_and(|u| u < now_ms) {
        return Gate::Drop(PAST.into());
    }
    // Marked, the conversation waits for the person, not for a minute: its wake is dropped. One whose
    // texts the judge has yet to read waits for that (`read_due`): its mark may end.
    let m = super::pending::marks_of(d, &w.run);
    if m.spent() {
        return Gate::Drop(MARKED.into());
    }
    if m.silent {
        return Gate::Wait(UNREAD.into());
    }
    // A turn a restart cut waits for the chat's or the resume's go: a wake's turn would rewrite its
    // mark and lose it.
    let cut = turn_mark::read(&d.runs.join(&w.run)).map(|m| turn_mark::cut(&m));
    if cut == Some(turn_mark::Cut::Restart) {
        return Gate::Wait("a turn a restart cut waits to be resumed".into());
    }
    if tries(d).get(&w.id).is_some_and(|f| f.next_ms > now_ms) {
        return Gate::Wait(LATER.into());
    }
    match ready(&w.run) {
        Ok(()) => Gate::Run,
        Err(why) => Gate::Wait(why),
    }
}

/// `YYYY-MM-DD HH:MM` of `ms` in a local time `offset_s` seconds from UTC.
pub(crate) fn stamp(ms: i64, offset_s: i32) -> String {
    let t = ms.div_euclid(1000) + i64::from(offset_s);
    let (days, secs) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    // Civil date of a day count (Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        secs / 3600,
        secs / 60 % 60
    )
}

/// `YYYY-MM-DD HH:MM` of `ms` in this machine's local time then.
pub(crate) fn local_stamp(ms: i64) -> String {
    stamp(
        ms,
        i32::try_from(clio_toolhost::services::local_offset(ms)).unwrap_or(0),
    )
}

/// What a wake carries to its turn, as data (its note is outside text: judged before it goes):
/// its name, when it was set and due (each in the local time of its own instant: `offset_at(ms)` is
/// seconds from UTC then), how late it runs past two minutes, and the note.
pub fn wake_text(w: &Wake, now_ms: i64, offset_at: &dyn Fn(i64) -> i32) -> String {
    // Its channel's name is `[a-z0-9-]` (the tool host wrote it).
    if let Some(from) = &w.from {
        return format!(
            "note from channel «{from}» · left {}\n{}",
            stamp(w.created_ms, offset_at(w.created_ms)),
            w.note
        );
    }
    let late = now_ms - w.at_ms;
    let late = if late > 120_000 {
        format!(" · late by {} min", late / 60_000)
    } else {
        String::new()
    };
    format!(
        "wake «{}» · set {} · due {}{late}\nnote:\n{}",
        w.name,
        stamp(w.created_ms, offset_at(w.created_ms)),
        stamp(w.at_ms, offset_at(w.at_ms)),
        w.note
    )
}

/// What a wake's turn is asked: another channel's note is not Clio's own wake (S-90).
pub fn wake_ask(w: &Wake) -> &'static str {
    if w.from.is_some() { NOTE_ASK } else { WAKE_ASK }
}

/// What the person is told of a wake that was dropped (its name is a-z, 0-9 and «-»: no outside text).
pub(crate) fn dropped_notice(w: &Wake, why: &str) -> String {
    match why {
        PAST => format!(
            "wake «{}» was dropped: it was due at {} and its time passed",
            w.name,
            round::hhmm(w.at_ms)
        ),
        GONE => format!("wake «{}» was dropped: {why}", w.name),
        _ => format!(
            "wake «{}» was dropped: {why} · clio wakes show {}",
            w.name, w.id
        ),
    }
}

/// Tells the person that wake `w` was dropped, with no chat open to say it: on the page, or in the
/// next chat.
fn tell_dropped(d: &Dirs, w: &Wake, why: &str) {
    let shown = match why {
        PAST => pick("ya pasó su hora", PAST),
        GONE => pick("su conversación ya no está", GONE),
        MARKED => pick("quedó en una conversación anterior", MARKED),
        WITHHELD => pick("su nota no se pudo usar", WITHHELD),
        TRIED => pick("no pudo correr en 3 intentos", TRIED),
        wakes::CUT => pick("se cortó a la mitad", wakes::CUT),
        why => why,
    };
    let text = crate::tr!(
        "se descartó el despertar «{}»: {}",
        "wake «{}» was dropped: {}",
        w.name,
        shown
    );
    let seen = told_on_page(d, &key_of(d, &w.run), Some(&text));
    push_told(d, &dropped_notice(w, why), seen);
}

/// Drops wake `w` and tells the person, if this process may settle it (nobody else holds its claim).
fn drop_wake(d: &Dirs, w: &Wake, why: &str) {
    let to = WakeState::Dropped { why: why.into() };
    if wakes::settle(&wakes_dir(d), &w.id, to).is_ok() {
        tell_dropped(d, w, why);
    }
}

/// One run of wake `id` of conversation `run_id`: the claim, the gate, `go` (the run itself, given
/// the wake's data, Clio's request and the wake's chain) and what came of it. Only the claimant
/// settles or gives back; of two runs that find the wake due only one gets the claim.
fn wake_with(
    d: &Dirs,
    run_id: &str,
    id: &str,
    now_ms: i64,
    ready: &dyn Fn(&str) -> Result<(), String>,
    go: &dyn Fn(&str, &'static str, u8) -> Res<Outcome>,
) -> Res<Outcome> {
    let root = wakes_dir(d);
    let w = wakes::get(&root, id)
        .filter(|w| w.run == run_id)
        .ok_or_else(|| format!("clio away run: no wake «{id}» in this conversation"))?;
    if !wakes::claim(&root, id) {
        return Ok(Outcome::Busy);
    }
    let why = AwayWhy::Wake(id.to_owned());
    match wake_gate(d, &w, now_ms, ready) {
        Gate::Drop(reason) => {
            drop_wake(d, &w, &reason);
            return Ok(Outcome::NotRun(format!("dropped: {reason}")));
        }
        Gate::Wait(reason) => {
            wakes::release(&root, id);
            return Ok(not_run(d, run_id, &why, &reason));
        }
        Gate::Run => {}
    }
    let offset = |ms: i64| i32::try_from(clio_toolhost::services::local_offset(ms)).unwrap_or(0);
    // It did not run for a reason that may pass: it is tried again after a wait, up to `MAX_TRIES`.
    let failed = || {
        if failed_try(d, id, now_ms) >= MAX_TRIES {
            drop_wake(d, &w, TRIED);
        } else {
            wakes::release(&root, id);
        }
    };
    let o = match go(&wake_text(&w, now_ms, &offset), wake_ask(&w), w.chain) {
        Ok(o) => o,
        Err(e) => {
            failed();
            return Err(e);
        }
    };
    match &o {
        // Somebody else holds the machine or the conversation: no try was made.
        Outcome::Busy => {
            wakes::release(&root, id);
        }
        Outcome::NotRun(_) => failed(),
        Outcome::Withheld(_) => drop_wake(d, &w, WITHHELD),
        Outcome::Gone => drop_wake(d, &w, GONE),
        // It ran (to its end, to a limit, or until the person came): it never runs again.
        _ => {
            let fired = WakeState::Fired { at_ms: now_ms };
            if let Err(e) = wakes::settle(&root, id, fired) {
                eprintln!("clio away: {e}");
            }
        }
    }
    Ok(o)
}

/// What `run-due` does about the wakes: the store tidied (what a run that was cut left is dropped
/// and told), each due wake dropped when it must be, and at most one run started: none when `resumed`
/// (a resume started in this pass) or another run works, nor for a conversation a chat holds (the
/// chat fires its wakes). The wake is claimed by the run, not by this look.
fn wakes_with(
    d: &Dirs,
    systemd_run: Option<&Path>,
    exe: &Path,
    now_ms: i64,
    resumed: bool,
    ready: &dyn Fn(&str) -> Result<(), String>,
) -> Vec<String> {
    let root = wakes_dir(d);
    let mut out = Vec::new();
    wakes::purge(&root, now_ms);
    for w in wakes::reap_stale(&root) {
        if let WakeState::Dropped { why } = &w.state {
            tell_dropped(d, &w, why);
        }
    }
    let mut started = resumed || working(&self::root(d)).is_some();
    // The wakes whose runs failed fewest times first: one that always fails cannot hold back the rest.
    let failed = tries(d);
    let mut due = wakes::due(&root, now_ms);
    due.sort_by_key(|w| failed.get(&w.id).map_or(0, |f| f.n));
    for w in due {
        match wake_gate(d, &w, now_ms, ready) {
            Gate::Drop(why) => drop_wake(d, &w, &why),
            Gate::Wait(_) => {}
            Gate::Run => {
                let Some(systemd_run) = systemd_run else {
                    continue;
                };
                if started {
                    continue;
                }
                // Looked at, not held: the run takes it itself.
                let Ok(Some(lock)) = try_lock(&d.runs.join(&w.run).join("session.lock")) else {
                    continue;
                };
                drop(lock);
                started = true;
                out.push(
                    match start(d, systemd_run, exe, &w.run, &AwayWhy::Wake(w.id.clone())) {
                        Ok(()) => format!("away: started the wake «{}»", w.name),
                        Err(e) => format!("away: the wake «{}» did not start: {e}", w.name),
                    },
                );
            }
        }
    }
    out
}

fn due_with(
    d: &Dirs,
    systemd_run: Option<&Path>,
    exe: &Path,
    now_ms: i64,
    ready: &dyn Fn(&str) -> Result<(), String>,
) -> Vec<String> {
    let mut out = resume_with(d, systemd_run, exe, ready);
    let resumed = out.iter().any(|l| l.starts_with(RESUMED));
    out.extend(wakes_with(d, systemd_run, exe, now_ms, resumed, ready));
    // Each line so far is a run this pass started, or tried to: the news wait for the next one.
    let started = !out.is_empty();
    out.extend(news_due(d, systemd_run, exe, now_ms, started, ready));
    let started = !out.is_empty();
    out.extend(read_due(d, systemd_run, exe, now_ms, started, ready));
    out
}

/// In the tries (`TRIES`): the last reading of a conversation's unread texts, before its id.
const READ_TRY: &str = "read ";
/// How long after one such reading the next may start.
const READ_EVERY_MS: i64 = 600_000;
/// How long one may take: a judge that does not answer for a text of a few windows says so before.
const READ_MAX: Duration = Duration::from_secs(120);

/// Whether the only mark of conversation `run` is of texts the judge has yet to read, all kept: it
/// may still end it.
fn unread(d: &Dirs, run: &str) -> bool {
    let m = super::pending::marks_of(d, run);
    m.silent && !(m.over || m.late || m.suspect)
}

/// What `run-due` does about a conversation that a due wake, or the round's news, waits for because
/// the judge did not answer for what it read (S-72): with no chat at it nobody reads that later, so
/// a run that only reads is started, when nothing else did, `READ_EVERY_MS` after the last one.
fn read_due(
    d: &Dirs,
    systemd_run: Option<&Path>,
    exe: &Path,
    now_ms: i64,
    started: bool,
    ready: &dyn Fn(&str) -> Result<(), String>,
) -> Vec<String> {
    let Some(systemd_run) = systemd_run else {
        return vec![];
    };
    if started || working(&root(d)).is_some() {
        return vec![];
    }
    let mut runs: Vec<String> = wakes::due(&wakes_dir(d), now_ms)
        .into_iter()
        .map(|w| w.run)
        .collect();
    if news_now(d, now_ms) > 0 && super::pending::bypass_now(d).is_some() {
        runs.extend(super::chat::local::last_run(d));
    }
    read_first(d, systemd_run, exe, now_ms, runs, ready)
}

/// The run that only reads, started for the first of `runs` that waits for nothing else, has no chat
/// at it and was last read `READ_EVERY_MS` ago.
fn read_first(
    d: &Dirs,
    systemd_run: &Path,
    exe: &Path,
    now_ms: i64,
    runs: Vec<String>,
    ready: &dyn Fn(&str) -> Result<(), String>,
) -> Vec<String> {
    let last = tries(d);
    let Some(run) = runs.into_iter().find(|r| {
        unread(d, r)
            && ready(r).is_err_and(|why| why == UNREAD)
            && last
                .get(&format!("{READ_TRY}{r}"))
                .is_none_or(|f| f.next_ms <= now_ms)
            // Looked at, not held: a chat at it reads by itself.
            && matches!(try_lock(&d.runs.join(r).join("session.lock")), Ok(Some(_)))
    }) else {
        return vec![];
    };
    let _ = with_json::<BTreeMap<String, Failed>, _>(&root(d), TRIES, |m| {
        m.retain(|k, f| !k.starts_with(READ_TRY) || f.next_ms > now_ms);
        let next_ms = now_ms.saturating_add(READ_EVERY_MS);
        m.insert(format!("{READ_TRY}{run}"), Failed { n: 0, next_ms });
    });
    vec![match start(d, systemd_run, exe, &run, &AwayWhy::Read) {
        Ok(()) => format!(
            "away: the judge reads what «{}» left unread",
            title(d, &run)
        ),
        Err(e) => format!("away: the judge's reading did not start: {e}"),
    }]
}

/// `clio away run <run> read`: the judge reads what it did not answer for in conversation `run`,
/// with nobody at it and no turn. As a chat's reader: the mark ends once every text was read clean,
/// a flag comes late, and a judge still silent leaves all as it was.
fn read_run(d: &Dirs, run: &str) -> Res<Outcome> {
    super::vault::open_now(d)?;
    let port = super::jev::port(d, &Config::load(d)?.jev).ok_or("the judge is off")?;
    read_with(d, run, port, READ_MAX)
}

fn read_with(
    d: &Dirs,
    run: &str,
    port: Arc<dyn clio_toolhost::MemoryPort>,
    max: Duration,
) -> Res<Outcome> {
    if !unread(d, run) {
        return Ok(Outcome::Done);
    }
    let (root, dir) = (root(d), d.runs.join(run));
    mkdir_private(&root)?;
    let key = key_of(d, run);
    let lane = lane(d, &key);
    let Some(_machine) = try_lock(&root.join(lane_file(MACHINE_LOCK, lane)))? else {
        return Ok(Outcome::Busy);
    };
    // Held all along: a chat's own host never keeps a text while this one ends the mark.
    let Some(_held) = try_lock(&dir.join("session.lock"))? else {
        return Ok(Outcome::Busy);
    };
    let host = super::pending::reader(d, run, port)?;
    clean(&root, lane, &dir);
    works(&root, lane, run, &AwayWhy::Read, now_ms())?;
    let (began, done) = (Instant::now(), AtomicBool::new(false));
    std::thread::scope(|sc| {
        let looker = sc.spawn(|| {
            // The person's chat, or a message of the page, does not wait for the judge.
            while !done.load(Ordering::SeqCst) {
                if yield_wanted(&dir) || super::web::chat::any_waits(d) || began.elapsed() >= max {
                    return host.stop(Duration::ZERO);
                }
                std::thread::park_timeout(LOOK);
            }
        });
        host.read_unjudged();
        done.store(true, Ordering::SeqCst);
        looker.thread().unpark();
    });
    clean(&root, lane, &dir);
    Ok(if super::pending::marks_of(d, run).silent {
        Outcome::NotRun(UNREAD.into())
    } else {
        Outcome::Done
    })
}

/// In the tries (`TRIES`): the round's news, beside the wakes' ids (never one of them).
const NEWS_TRY: &str = "round news";
/// What the person is told when the round's news could not start a turn `MAX_TRIES` times.
pub const NEWS_DROPPED: &str = "Clio could not act by herself on what her round found (it could not run after 5 tries): clio round lists it";
/// Why a news run started by hand does not go: without bypass the news wait for the person.
pub const NO_BYPASS: &str = "bypass is off: what the round found goes with your next message";
/// What the chat says before the findings its news turn acts on.
pub const NEWS_NOTE: &str = "Clio acts by herself on what her round found:";

/// How many of the rounds' findings a news turn may take at `now_ms`: none while the last try that
/// failed waits for the next one.
pub fn news_now(d: &Dirs, now_ms: i64) -> usize {
    let waits = |(k, f): (&String, &Failed)| k.starts_with(NEWS_TRY) && f.next_ms > now_ms;
    if tries(d).iter().any(waits) {
        return 0;
    }
    round::peek_notices(d)
}

/// What `run-due` does about the rounds' findings (S-84): under bypass, a news run in the
/// conversation `clio` would reopen (`last_run`), when nothing else started in this pass
/// (`started`) and no run works, and that conversation is free, unmarked and `ready`. The look
/// takes nothing (the run does). Without bypass the findings wait for the person's next message.
fn news_due(
    d: &Dirs,
    systemd_run: Option<&Path>,
    exe: &Path,
    now_ms: i64,
    started: bool,
    ready: &dyn Fn(&str) -> Result<(), String>,
) -> Vec<String> {
    let Some(systemd_run) = systemd_run else {
        return vec![];
    };
    if started
        || working(&root(d)).is_some()
        || news_now(d, now_ms) == 0
        || super::pending::bypass_now(d).is_none()
    {
        return vec![];
    }
    let Some(run) = super::chat::local::last_run(d) else {
        return vec![];
    };
    let m = super::pending::marks_of(d, &run);
    if m.late || m.suspect || m.silent || ready(&run).is_err() {
        return vec![];
    }
    // Looked at, not held: the run takes it itself.
    let Ok(Some(lock)) = try_lock(&d.runs.join(&run).join("session.lock")) else {
        return vec![];
    };
    drop(lock);
    vec![match start(d, systemd_run, exe, &run, &AwayWhy::News) {
        Ok(()) => format!("away: started the round's news in «{}»", title(d, &run)),
        Err(e) => format!("away: the round's news did not start: {e}"),
    }]
}

/// The tries of the round's news start over (every batch's).
fn tries_over(d: &Dirs) {
    let _ = with_json::<BTreeMap<String, Failed>, _>(&root(d), TRIES, |m| {
        m.retain(|k, _| !k.starts_with(NEWS_TRY));
    });
}

/// One more failed try of the news `lines`, counted for that batch (a new finding makes a new one,
/// with its own tries): whether they may be tried again. Its last try starts the tries over.
fn news_retry(d: &Dirs, lines: &[String]) -> bool {
    use std::hash::{Hash, Hasher};
    // Fixed keys: the same batch hashes the same in every process of this build.
    let mut h = std::collections::hash_map::DefaultHasher::new();
    lines.hash(&mut h);
    let batch = format!("{NEWS_TRY} {:016x}", h.finish());
    let again = failed_try(d, &batch, now_ms()) < MAX_TRIES;
    if !again {
        tries_over(d);
    }
    again
}

/// One news run in conversation `run`: `ready` first (nothing is taken when it may not go), the
/// rounds' findings taken, `go` (the run itself, given them as data, Clio's request and the chain
/// of a turn of her own), and what came of it. What it took and did not act on goes back: at once
/// when it found the conversation held or gone; for `MAX_TRIES` tries when it did not run or failed,
/// each after a longer wait, then dropped with one notice. What the judge withheld is not tried
/// again: the person reads it as the round left it, and no model does.
fn news_with(
    d: &Dirs,
    run: &str,
    ready: &dyn Fn(&str) -> Result<(), String>,
    go: &dyn Fn(&str, &'static str, u8) -> Res<Outcome>,
) -> Res<Outcome> {
    if let Err(reason) = ready(run) {
        return Ok(not_run(d, run, &AwayWhy::News, &reason));
    }
    let lines = round::take_news(d);
    // Another took them first.
    if lines.is_empty() {
        return Ok(Outcome::Busy);
    }
    let o = go(&round::news_for_model(&lines), NEWS_ASK, 0);
    match &o {
        Ok(Outcome::Busy | Outcome::Gone) => round::put_back(d, &lines),
        Ok(Outcome::Withheld(_)) => {
            tries_over(d);
            let seen = told_on_page(d, &key_of(d, run), None);
            for l in &lines {
                push_told(d, l, seen);
            }
        }
        Ok(Outcome::NotRun(_)) | Err(_) => {
            if news_retry(d, &lines) {
                round::put_back(d, &lines);
            } else {
                let text = pick(
                    "Clio no pudo ocuparse por su cuenta de lo que encontró su ronda, en 3 intentos",
                    "Clio could not act by herself on what her round found, in 3 tries",
                );
                push_told(
                    d,
                    NEWS_DROPPED,
                    told_on_page(d, &key_of(d, run), Some(text)),
                );
            }
        }
        Ok(_) => tries_over(d),
    }
    o
}

/// `clio away run <run> news`.
fn news_run(d: &Dirs, run_id: &str) -> Res<Outcome> {
    news_with(
        d,
        run_id,
        &|r| {
            if super::pending::bypass_now(d).is_none() {
                return Err(NO_BYPASS.into());
            }
            ready(d, r)
        },
        &|data, ask, chain| run(d, run_id, &AwayWhy::News, Some(data), ask, Some(chain)),
    )
}

/// The open chat's news turn (S-84): the rounds' findings taken, the tool host told the turn is
/// Clio's own (chain 0) and the findings queued as data with `NEWS_ASK`, read strictly by the judge
/// when the turn starts. The turn that goes, holding them (`WakeTurn`), and what the chat shows: the
/// findings, so the person sees what it acts on. Nothing is taken when the conversation `run` may
/// not go on by itself now (`ready`); a tool host that does not take the turn gets them given back
/// (`MAX_TRIES` times).
pub fn chat_news(
    d: &Dirs,
    run: &str,
    ready: &dyn Fn(&str) -> Result<(), String>,
    s: &dyn Session,
) -> (Option<WakeTurn>, Vec<String>) {
    // Looked at again now: the conversation may have been marked since the count.
    if ready(run).is_err() {
        return (None, vec![]);
    }
    let lines = round::take_news(d);
    if lines.is_empty() {
        return (None, vec![]);
    }
    // Fail closed: what `away.keeps` names must wait in a turn the person did not ask for. Given
    // back for `MAX_TRIES` tries, then left for the person's next message (shown now).
    if !onward::own_turn(s, Some(0)) {
        if news_retry(d, &lines) {
            round::put_back(d, &lines);
            return (None, vec![]);
        }
        s.add_news(round::news_for_model(&lines));
        return (None, lines);
    }
    s.queue_findings(&round::news_for_model(&lines), Some(false), NEWS_ASK);
    let mut notes = vec![NEWS_NOTE.to_owned()];
    notes.extend(lines.iter().cloned());
    let turn = WakeTurn {
        d: d.clone(),
        what: Carried::News(lines),
        started: false,
        ended: false,
    };
    (Some(turn), notes)
}

/// What `run-due` does about Clio going on by herself: the turns a restart cut, then the wakes
/// that are due, then the round's news, then the turns she begins herself, never two runs in one
/// pass.
pub fn due(d: &Dirs, systemd_run: Option<&Path>, exe: &Path, now_ms: i64) -> Vec<String> {
    // Before the summary of the day, which counts it.
    tell_expired(d, now_ms);
    clio_toolhost::tasks::close_done(&super::tasks::dir(d), now_ms);
    // Before any run of this pass: what a turn that was cut left to compare (S-96).
    doors::sweep(d, notifier().as_deref());
    let mut out = due_with(d, systemd_run, exe, now_ms, &|run| ready(d, run));
    // Each line so far is a run this pass started, or tried to: her own turns wait for the next.
    if let Some(tool) = systemd_run.filter(|_| out.is_empty()) {
        out = initiative::due(d, tool, exe, now_ms);
    }
    out
}

/// `clio away run <run> wake <id>`.
fn wake_run(d: &Dirs, run_id: &str, id: &str) -> Res<Outcome> {
    let why = AwayWhy::Wake(id.to_owned());
    wake_with(
        d,
        run_id,
        id,
        now_ms(),
        &|r| ready(d, r),
        &|text, ask, chain| run(d, run_id, &why, Some(text), ask, Some(chain)),
    )
}

/// Why a wake the chat fired is dropped when its turn failed.
pub const TURN_FAILED: &str = "its turn in the chat failed";

/// The open chat's look at conversation `run`'s due wakes (S-82): those it may fire now; and those
/// `wake_gate` drops, dropped here and given back dropped, for the chat to say. One that cannot run
/// now is left out, waiting. Nothing is claimed.
pub fn chat_due(
    d: &Dirs,
    run: &str,
    now_ms: i64,
    ready: &dyn Fn(&str) -> Result<(), String>,
) -> Vec<Wake> {
    let root = wakes_dir(d);
    wakes::due(&root, now_ms)
        .into_iter()
        .filter(|w| w.run == run)
        .filter_map(|mut w| match wake_gate(d, &w, now_ms, ready) {
            Gate::Run => Some(w),
            Gate::Wait(_) => None,
            // Only its claimant settles a wake: one another process claimed since is theirs.
            Gate::Drop(why) => {
                if !wakes::claim(&root, &w.id) {
                    return None;
                }
                let to = WakeState::Dropped { why };
                if wakes::settle(&root, &w.id, to.clone()).is_err() {
                    wakes::release(&root, &w.id);
                    return None;
                }
                w.state = to;
                Some(w)
            }
        })
        .collect()
}

/// The open chat fires wake `id` of its conversation `run` in its session `s`: claimed, the gate
/// asked again, a cut turn the chat could only say was cut said (its mark cleared), the tool host
/// told the turn is Clio's own in the wake's chain, and the wake's note queued as data with
/// `WAKE_ASK` (read strictly by the judge when the turn starts). A tool host that does not take the
/// turn is a failed try (`try_failed`). Its claim, if its turn may go (`WakeTurn`), and the notes
/// for the chat.
pub fn chat_wake(
    d: &Dirs,
    run: &str,
    id: &str,
    now_ms: i64,
    ready: &dyn Fn(&str) -> Result<(), String>,
    s: &dyn Session,
) -> (Option<WakeTurn>, Vec<String>) {
    let root = wakes_dir(d);
    let Some(w) = wakes::get(&root, id).filter(|w| w.run == run) else {
        return (None, Vec::new());
    };
    if !wakes::claim(&root, id) {
        return (None, Vec::new());
    }
    match wake_gate(d, &w, now_ms, ready) {
        Gate::Run => {}
        Gate::Wait(_) => {
            wakes::release(&root, id);
            return (None, Vec::new());
        }
        Gate::Drop(why) => {
            let said = wakes::settle(&root, id, WakeState::Dropped { why: why.clone() })
                .map(|()| dropped_notice(&w, &why));
            return (None, said.into_iter().collect());
        }
    }
    // As a run with data does (`run_with`): a restart's cut turn made the gate wait; one the chat
    // could only say was cut is said, and its mark goes before the wake's turn writes its own.
    let dir = d.runs.join(run);
    let mut notes = Vec::new();
    if let Some(m) = turn_mark::read(&dir)
        && matches!(
            turn_mark::cut(&m),
            turn_mark::Cut::Left | turn_mark::Cut::Orphan
        )
    {
        notes.push(turn_mark::CUT_NOTE.to_owned());
        turn_mark::clear(&dir);
    }
    // Fail closed: what `away.keeps` names must wait in a turn nobody may be at.
    if !onward::own_turn(s, Some(w.chain)) {
        notes.extend(try_failed(d, &w, now_ms));
        return (None, notes);
    }
    let offset = |ms: i64| i32::try_from(clio_toolhost::services::local_offset(ms)).unwrap_or(0);
    s.queue_findings(&wake_text(&w, now_ms, &offset), Some(false), wake_ask(&w));
    let turn = WakeTurn {
        d: d.clone(),
        what: Carried::Wake(id.to_owned()),
        started: false,
        ended: false,
    };
    (Some(turn), notes)
}

/// A try of the chat's at wake `w`, which it claimed, failed for a reason that may pass: counted
/// with the away runs' tries (`failed_try`), given back to wait, or dropped once it failed
/// `MAX_TRIES` times. What the chat says: the drop, if any.
fn try_failed(d: &Dirs, w: &Wake, now_ms: i64) -> Option<String> {
    let root = wakes_dir(d);
    if failed_try(d, &w.id, now_ms) < MAX_TRIES {
        wakes::release(&root, &w.id);
        return None;
    }
    let to = WakeState::Dropped { why: TRIED.into() };
    match wakes::settle(&root, &w.id, to) {
        Ok(()) => Some(dropped_notice(w, TRIED)),
        Err(e) => {
            eprintln!("clio: {e}");
            None
        }
    }
}

/// A wake the chat claimed for its turn (S-82): never left claimed. Its turn ended, it is fired,
/// given back to wait (the tool host, the judge or the model did not answer: nothing was done of it;
/// the last such try, `MAX_TRIES`, drops it), or dropped (said in the chat). Let go of before that,
/// it waits again if its turn never started (no chat ran it), and is dropped if it did (a worker that
/// failed: part of its work may be done). Only the claimant settles it. The rounds' findings its news
/// turn took (S-84) go back the same way.
#[must_use]
pub struct WakeTurn {
    d: Dirs,
    what: Carried,
    started: bool,
    ended: bool,
}

/// What a turn of the chat's own carries: a wake's id, or the rounds' findings.
enum Carried {
    Wake(String),
    News(Vec<String>),
}

impl WakeTurn {
    pub fn start(&mut self) {
        self.started = true;
    }

    /// Its turn's outcome (`ran`: the turn's error, if it failed). What the chat says of it.
    pub fn end(mut self, ran: Result<(), &str>, now_ms: i64) -> Option<String> {
        self.ended = true;
        let id = match &self.what {
            Carried::Wake(id) => id,
            // As an away run's (`news_with`): what the model was not given goes back, but for what
            // the judge withheld, which this chat shows.
            Carried::News(lines) => {
                match ran {
                    Err(e) if transient(e) => {
                        if !news_retry(&self.d, lines) {
                            return Some(NEWS_DROPPED.to_owned());
                        }
                        round::put_back(&self.d, lines);
                    }
                    _ => tries_over(&self.d),
                }
                return None;
            }
        };
        let root = wakes_dir(&self.d);
        let w = wakes::get(&root, id)?;
        let to = match ran {
            Ok(()) => WakeState::Fired { at_ms: now_ms },
            Err(e) if transient(e) => return try_failed(&self.d, &w, now_ms),
            // The judge's own word on the note: as in an away run.
            Err(super::jev::DATA_WITHHELD) => WakeState::Dropped {
                why: WITHHELD.into(),
            },
            Err(_) => WakeState::Dropped {
                why: TURN_FAILED.into(),
            },
        };
        if let Err(e) = wakes::settle(&root, id, to.clone()) {
            eprintln!("clio: {e}");
            return None;
        }
        match to {
            WakeState::Dropped { why } => Some(dropped_notice(&w, &why)),
            _ => None,
        }
    }
}

impl Drop for WakeTurn {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let root = wakes_dir(&self.d);
        match &self.what {
            Carried::Wake(id) if self.started => {
                let to = WakeState::Dropped {
                    why: TURN_FAILED.into(),
                };
                if let Err(e) = wakes::settle(&root, id, to) {
                    eprintln!("clio: {e}");
                }
            }
            Carried::Wake(id) => {
                wakes::release(&root, id);
            }
            Carried::News(lines) if !self.started => round::put_back(&self.d, lines),
            Carried::News(_) => {}
        }
    }
}

/// What the chat says to `WakeTurn::end` of a turn `unanswered` is true of.
pub const MODEL_FAILED: &str = "its model failed before it did anything";

/// Whether the turn's model failed (a quota spent, a server that is down) with nothing said and no
/// tool run: nothing was done, so what it carried may go again. One that failed after a tool ran
/// may have done part of it, and never does.
pub fn unanswered(s: &RunSummary) -> bool {
    s.text.trim().is_empty() && !s.errors.is_empty() && s.tool_calls == 0 && s.stopped.is_none()
}

/// A failure that says nothing of the wake: the tool host, the judge or the model did not answer,
/// or Pi could not load the skills again before the turn (S-68).
fn transient(e: &str) -> bool {
    matches!(
        e,
        super::jev::NOT_MARKED
            | super::jev::FINDINGS_NOT_MARKED
            | round::JUDGE_SILENT
            | MODEL_FAILED
    ) || e.starts_with(clio_brain::pi::RELOAD_FAILED)
}

/// The line `run-due` prints for a turn it resumed.
const RESUMED: &str = "away: resumed ";

/// How many times a restart's cut turn is resumed before Clio leaves it to the person.
pub const MAX_RESUMES: u8 = 2;

/// What `run-due` does about the turns a restart cut (S-81): under bypass, each one goes on in its
/// own away run, at most `MAX_RESUMES` times, then it is told and left. A mark whose process is
/// just gone (a closed window, a crash) is left for good; without bypass the chat resumes it when
/// it opens. The session lock is held while the mark is read and counted: a chat or another
/// `run-due` that holds it, or has just counted, makes this look do nothing.
/// The look at the cut turns (`due`), with what says whether a run may go on by itself now (the
/// tests give their own).
/// A try that cannot start (the vault sealed, away off, another run working) is no try: the mark
/// stays as it is, uncounted and untold, for the next look or the chat.
fn resume_with(
    d: &Dirs,
    systemd_run: Option<&Path>,
    exe: &Path,
    ready: &dyn Fn(&str) -> Result<(), String>,
) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(&d.runs) else {
        return out;
    };
    for run in entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|r| valid_id(r))
    {
        let dir = d.runs.join(&run);
        if turn_mark::read(&dir).is_none() {
            continue;
        }
        let Ok(Some(lock)) = try_lock(&dir.join("session.lock")) else {
            continue;
        };
        let Some(m) = turn_mark::read(&dir) else {
            continue;
        };
        match turn_mark::cut(&m) {
            turn_mark::Cut::Running | turn_mark::Cut::Left => {}
            // A task's goes on by itself (`task_work::tick`).
            turn_mark::Cut::Restart if super::task_work::task_of(d, &key_of(d, &run)).is_some() => {
            }
            turn_mark::Cut::Orphan => {
                let _ = turn_mark::set_left(&dir);
            }
            turn_mark::Cut::Restart if super::pending::bypass_now(d).is_none() => {}
            turn_mark::Cut::Restart if m.resumes >= MAX_RESUMES => {
                turn_mark::clear(&dir);
                push(
                    d,
                    &format!(
                        "Clio did not go on with «{}» after the restart: she had already tried twice",
                        title(d, &run)
                    ),
                );
            }
            turn_mark::Cut::Restart => {
                let Some(systemd_run) = systemd_run else {
                    continue;
                };
                if ready(&run).is_err() || working(&root(d)).is_some() {
                    continue;
                }
                if let Err(e) = turn_mark::bump(&dir) {
                    out.push(format!("away: «{}» was not resumed: {e}", title(d, &run)));
                    continue;
                }
                // The run takes the lock itself.
                drop(lock);
                out.push(match start(d, systemd_run, exe, &run, &AwayWhy::Resume) {
                    Ok(()) => format!("{RESUMED}«{}» after the restart", title(d, &run)),
                    Err(e) => format!("away: «{}» was not resumed: {e}", title(d, &run)),
                });
            }
        }
    }
    out
}

/// `clio away`: whether Clio goes on by herself, the run working now, the last runs (newest
/// first) and the last notices.
pub fn lines(d: &Dirs) -> Vec<String> {
    let root = root(d);
    let mut out = Vec::new();
    if root.join(OFF).exists() {
        out.push(
            pick(
                "Clio no sigue sola: tú lo apagaste (clio away on)",
                "Clio does not go on by herself: you turned it off (clio away on)",
            )
            .to_owned(),
        );
    }
    for r in working(&root).into_iter().chain(authors(&root)) {
        out.push(sanitize::line(&crate::tr!(
            "trabajando ahora en la corrida {} ({}) desde las {}",
            "working now in run {} ({}) since {}",
            r.run,
            r.why,
            round::hhmm(r.started_ms)
        )));
    }
    // What `record` kept is only in the file.
    let mut log = read_log(d);
    log.retain(|x| (x.turns, x.ms) != (0, 0));
    if log.is_empty() {
        out.push(
            pick(
                "Clio aún no ha seguido sola",
                "Clio has not gone on by herself yet",
            )
            .into(),
        );
    }
    for x in log.iter().rev().take(10) {
        out.push(sanitize::line(&crate::tr!(
            "{} · {} · corrida {} · {} · {} turno(s) · {}",
            "{} · {} · run {} · {} · {} turn(s) · {}",
            round::hhmm(x.at_ms),
            x.why,
            x.run,
            shown(&x.outcome),
            x.turns,
            super::usage::ms_label(u64::try_from(x.ms).unwrap_or(0))
        )));
        if !x.first_line.is_empty() {
            out.push(format!("  {}", sanitize::line(&x.first_line)));
        }
    }
    let notices = services::with_notices_in(&root, NOTICES, |a| a.clone()).unwrap_or_default();
    if !notices.is_empty() {
        out.push(String::new());
        out.push(pick("avisos:", "notices:").into());
    }
    for n in notices.iter().rev().take(10) {
        out.push(sanitize::line(&format!(
            "  {} {}",
            round::hhmm(n.at_ms),
            n.text
        )));
    }
    out
}

/// `clio away stop`: the away run working now is asked to stop. What to say.
pub(crate) fn stop(d: &Dirs) -> Res<String> {
    let on = working(&root(d)).or_else(|| authors(&root(d)).into_iter().next());
    let r = on.filter(|r| valid_id(&r.run)).ok_or(pick(
        "ahora no trabaja ninguna corrida sin ti",
        "no away run is working now",
    ))?;
    write_private(&d.runs.join(&r.run).join(AWAY_STOP), b"")?;
    Ok(crate::tr!(
        "se pidió a la corrida sin ti en {} que pare; termina en menos de 20 s",
        "asked the away run in {} to stop; it ends within 20 s",
        r.run
    ))
}

/// The page's stop: the away run working in conversation `run` now cuts its turn at once and
/// ends. Nothing to do when none does.
pub(crate) fn cut(d: &Dirs, run: &str) -> Res<()> {
    if working_in(d, run).is_none() || !valid_id(run) {
        return Err("no away run is working there".into());
    }
    write_private(&d.runs.join(run).join(CUT), b"")
}

/// Starts `clio away web <key>` apart, or a channel's own turn (`why`), as `start` starts a run (the
/// page's server, `web::chat`).
pub(crate) fn start_apart(d: &Dirs, key: &str, why: &AwayWhy) -> Res<()> {
    let tool = super::outside::tool().ok_or_else(|| {
        crate::tr!(
            "no hay gestor de servicios que corra el turno aparte ({})",
            "no service manager here to run the turn apart ({})",
            super::outside::MISSING
        )
    })?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if *why != AwayWhy::Web {
        return start(d, &tool, &exe, key, why);
    }
    let max = Config::load(d)
        .map(|c| c.away)
        .unwrap_or_default()
        .max_seconds;
    super::outside::start_turn(&tool, max.saturating_add(300), &exe, &["away", "web", key])
}

/// Session `s` of `run`, just opened, holds more than the terminal's cap (`home::context_cap`), and
/// nothing keeps it: no turn cut there to tell of or go on with, nothing that waits for the person.
fn renews(d: &Dirs, run: &str, s: &dyn Session, context: Option<ContextUsage>, ratio: f64) -> bool {
    let Some((tokens, window)) = context.and_then(|c| Some((c.tokens?, c.window))) else {
        return false;
    };
    tokens > super::home::context_cap((window > 0).then_some(window), ratio)
        && turn_mark::read(&d.runs.join(run)).is_none()
        && s.waiting().is_empty()
}

/// Where a turn goes: its run, what opens it, and what the new session takes of the one it renews.
struct Place {
    run: String,
    target: Target,
    carried: Option<Vec<String>>,
}

/// Where channel `key`'s next turn goes, `head` its current session: there; in a clean one after it,
/// once the person left it for a new conversation (`web::chat::is_left`) or nothing ends its marks
/// (`Marks::spent`), and then with only the person's own words; or in its first.
fn place(d: &Dirs, key: &str, head: Option<&(String, String)>) -> Res<Place> {
    use super::chat::carry;
    use super::chat::local::{prepare_channel, starting};
    let Some((old, reference)) = head else {
        let id = prepare_channel(d, key)?;
        let (run, clean) = (id.clone(), false);
        return Ok(Place {
            run,
            target: Target::First { id, clean },
            carried: None,
        });
    };
    let left = super::web::chat::is_left(d, key, old);
    if !left && !super::pending::marks_of(d, old).spent() {
        let reference = reference.clone();
        return Ok(Place {
            run: old.clone(),
            target: Target::Existing { reference },
            carried: None,
        });
    }
    // The terminal, open there, began the next one first, or has this one and renews it itself; or
    // another run of hers works, and none is made for nothing.
    if starting(d, key).is_some()
        || (!left && super::web::chat::held(d, old))
        || match lane(d, key) {
            None => working(&root(d)).is_some(),
            lane => read_running(&root(d).join(lane_file(RUNNING, lane))).is_some(),
        }
    {
        return Err(OPEN_ELSEWHERE.into());
    }
    let carried = (!left).then(|| {
        // Without them her turn still goes: the message matters more than what came before it.
        carry::from_file(reference, carry::Why::Late, &[]).unwrap_or_else(|e| {
            eprintln!("clio away: the person's words were not carried: {e}");
            vec![]
        })
    });
    let (id, _) = LocalSource::new(Arc::new(d.clone())).next_run(reference, true)?;
    let (run, clean) = (id.clone(), true);
    Ok(Place {
        run,
        target: Target::First { id, clean },
        carried,
    })
}

/// Whether channel `key` goes on in a session after run `old`'s.
fn went_on(d: &Dirs, key: &str, old: &str) -> bool {
    super::chat::local::channel_head(d, key).is_some_and(|(run, _)| run != old)
}

/// Whose the page's turn for `taken` is, as `Ctx::ordered` and `Ctx::hers` say it. `hers`: one of
/// Clio's own, and whether the person asked for it; `task`: whether they asked for the task of its
/// channel, if it is one's. With no words of anyone, a task goes on as whoever asked for it (S-100).
fn whose(hers: Option<bool>, task: Option<bool>, taken: &super::web::chat::Taken) -> (bool, bool) {
    match (hers, task) {
        (Some(ordered), _) => (ordered, true),
        (None, Some(theirs)) if taken.no_words() => (theirs, !theirs),
        (None, Some(_)) => (false, false),
        (None, None) => (taken.after_yes(), false),
    }
}

/// `clio away web <key>`: what the page left for channel `key` (`web::chat`) goes as the person's
/// words in one away run in the channel's conversation (its first session, when it has none), with
/// its events written for the page. A conversation another holds gives the messages back. A
/// session over the cap when it opens, or one the model can no longer be reached from
/// (`local::stuck`), is renewed, once a message, as the terminal renews it (`meta.previous`, the
/// last turns carried), and the words go there; one whose marks nothing ends, clean (`place`). A
/// sign-in that ended on the page (`web::chat::signed`) goes with them, or in a turn Clio starts by
/// herself when nothing else waited, as the terminal's chat starts one; and so does what came of what
/// the person answered there (`web::chat::answered`, S-94).
fn web(d: &Dirs, key: &str) -> Res<Outcome> {
    use super::chat::carry;
    use super::task_work::Turn;
    use super::web::chat::{self, Go};
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
        signal_hook::flag::register(sig, turn_mark::LEAVING_BY_SIGNAL.clone())
            .map_err(|e| format!("signals: {e}"))?;
    }
    let Some(taken) = chat::take(d, key)? else {
        return Ok(Outcome::Busy);
    };
    let (cfg, ratio) = Config::load(d)
        .map(|c| (c.away, c.session.context_cap_ratio))
        .unwrap_or((AwayCfg::default(), super::home::CONTEXT_CAP_RATIO));
    let dirs = Arc::new(d.clone());
    let scrub = super::debug::scrubber(d);
    let sink = |e: &Event| {
        if let Some(v) = chat::event_of(e, &scrub) {
            chat::push(d, key, v);
        }
    };
    let turned = |s: &dyn Session| {
        // The first day ends here too (S-72): its box is the terminal's, which offers it there.
        let _ = super::pending::bypass_offer(d, || s.first_day_over(), &s.marks().0, None);
    };
    // Each item set aside in a turn that waits for the person is a card on the page, once.
    let shown = std::cell::RefCell::new(std::collections::HashSet::<String>::new());
    let acted = |s: &dyn Session| {
        for p in s.waiting() {
            if shown.borrow_mut().insert(p.id.clone()) {
                let card = serde_json::json!({"kind": "card", "pending_id": p.id});
                chat::push(d, key, card);
            }
        }
        chat::sign_ins(d, key, &s.sign_ins_due());
    };
    let sent = std::cell::Cell::new(false);
    let sending = || {
        let r = chat::sent(d, key, &taken);
        if let Err(e) = &r {
            eprintln!("clio away: {e}");
        }
        sent.set(sent.get() || r.is_ok());
        if let Some((n, _)) = taken.idea().filter(|_| r.is_ok()) {
            super::suggestions::started(d, n);
        }
        r.is_ok()
    };
    let mut renew = false;
    // The cap is looked at once a message; `full` is the session it closed.
    let (mut look, mut full) = (true, None::<(String, String)>);
    // The run whose marks nothing ends, left behind by a clean session.
    let mut spent = None::<String>;
    // Who does a task takes what Clio asks of it meanwhile too (S-100).
    let works = taken.brief().is_some_and(|b| b.go.is_some());
    let ordered = super::task_work::task_of(d, key).and_then(|t| Some(t.work?.ordered));
    let more = || works && super::task_work::may_join(d, key, ordered == Some(true));
    let wrote = || chat::wrote(d, key) || more() && chat::asked(d, key);
    // What they write to who does a task answers what it had asked them.
    let join = || {
        let said = chat::join(d, key, taken.turn);
        if said.is_some() {
            super::task_work::heard(d, key);
        }
        said
    };
    if !taken.no_words() {
        super::task_work::heard(d, key);
    }
    let brief = || {
        more()
            .then(|| chat::join_brief(d, key, taken.turn))
            .flatten()
    };
    let o = loop {
        // With what they wrote while it worked, when it goes again in another session.
        let taken = &chat::whole(d, key, &taken);
        let head = super::chat::local::channel_head(d, key);
        // How a sign-in ended is only for the conversation that waited on it, while no mark holds it;
        // what came of an answer, for the one that set the item aside.
        let tells = (head.as_ref())
            .is_some_and(|(run, _)| !chat::is_left(d, key, run) && !chat::marked(d, run));
        let answers = (head.as_ref())
            .filter(|_| tells)
            .map_or_else(Vec::new, |(run, _)| chat::answers_of(d, &taken.queued, run));
        let signed = tells && taken.sign_ins().next().is_some();
        // One the person hid meanwhile is not started.
        let idea = (taken.idea())
            .and_then(|(n, again)| Some((super::suggestions::get(d, n)?, again)))
            .filter(|(i, _)| i.hidden_ms.is_none());
        // A turn of hers: the idea, what another conversation of hers asks of this one (a document's
        // author, S-99, or who does a task), or the look at a task's result (S-100).
        let hers = match (&idea, taken.brief(), taken.review()) {
            (Some((i, again)), ..) => Some(Turn {
                data: format!("{}\n\n{}", i.title, i.prompt),
                ask: if *again { IDEA_AGAIN_ASK } else { IDEA_ASK },
                ordered: false,
                review: None,
            }),
            (_, Some(b), _) => match b.go {
                // In another session: all of it.
                Some(go) => super::task_work::does(d, key, b, if renew { Go::On } else { go }),
                None => Some(Turn {
                    data: b.text.clone(),
                    ask: DOC_ASK,
                    ordered: false,
                    review: None,
                }),
            },
            (.., Some(id)) => super::task_work::looks(d, id),
            _ => None,
        };
        if taken.no_words() && answers.is_empty() && !signed && hers.is_none() {
            break Ok(Outcome::Done);
        }
        let mut clean = false;
        let (run, target, carried) = match &head {
            Some((old, reference))
                if renew
                    && !chat::is_left(d, key, old)
                    && !super::pending::marks_of(d, old).spent() =>
            {
                let next = carry::from_file(reference, carry::Why::Cap, &[]).and_then(|lines| {
                    let (id, _) = LocalSource::new(dirs.clone()).next_run(reference, false)?;
                    Ok((id, lines))
                });
                match next {
                    Ok((id, lines)) => {
                        let clean = false;
                        (id.clone(), Target::First { id, clean }, Some(lines))
                    }
                    // Only large: her words still go, in the session as it is.
                    Err(e) if full.take().is_some() => {
                        eprintln!("clio away: the session was not renewed: {e}");
                        renew = false;
                        continue;
                    }
                    Err(e) => break Ok(Outcome::NotRun(e)),
                }
            }
            _ => match place(d, key, head.as_ref()) {
                Ok(p) => {
                    clean = p.carried.is_some();
                    (p.run, p.target, p.carried)
                }
                Err(e) if e == OPEN_ELSEWHERE => break Ok(Outcome::Busy),
                Err(e) => break Ok(Outcome::NotRun(e)),
            },
        };
        let over = std::cell::Cell::new(false);
        let first = matches!(target, Target::First { .. });
        let open = || -> Result<Arc<dyn Session>, String> {
            // A turn of Clio's own may have begun the session while this one waited its turn.
            if first && super::chat::local::channel_head(d, key) != head {
                return Err(OPEN_ELSEWHERE.into());
            }
            let source = LocalSource::new(dirs.clone());
            // Nobody wrote what an idea asks: what it deletes waits too, as in her own turns (S-92). A
            // task's is as whoever asked for it (S-100), after their yes too.
            let source = match &hers {
                Some(t) if works || t.review.is_some() => source.task(t.ordered),
                Some(_) => source.initiative(),
                None if taken.no_words() && ordered == Some(false) => source.task(false),
                None => source,
            };
            let o = source.web().open(&target)?;
            let context = o.refresh.as_ref().and_then(|r| r.stats.context);
            if let Some(lines) = &carried {
                o.session.carry(lines.clone(), clean);
            } else if look && renews(d, &run, &*o.session, context, ratio) {
                o.session.shutdown();
                over.set(true);
                // As one another holds: nothing ran in it, and nothing is said of it.
                return Err(OPEN_ELSEWHERE.into());
            }
            for name in taken.sign_ins().filter(|_| tells) {
                (o.session).signed_in(name, super::mcp_login::is_on(d, name), true);
            }
            for id in &answers {
                o.session.answered(id);
            }
            // As a chat that opens (S-72, S-88): before the person's words go, so it counts for them.
            // Back after a flag that turned it off (before 2026-12-23), nothing is said of it.
            let quiet = grant::Kind::Bypass
                .read(&super::pending::state(d))
                .is_some_and(|w| w.why.as_deref() == Some(grant::FLAGGED));
            let on = super::pending::bypass_default(d, &o.session.marks().0).is_some();
            if on && !quiet {
                // Her switch here is the page's own.
                let text = super::pending::bypass_default_note().replace(
                    "/bypass off",
                    pick("Ajustes → Permisos", "Settings → Permissions"),
                );
                chat::push(d, key, serde_json::json!({"kind": "note", "text": text}));
            }
            Ok(o.session)
        };
        let (data, ask) = match &hers {
            Some(t) => (t.data.clone(), t.ask),
            None => (taken.text(), ""),
        };
        let whose = whose(hers.as_ref().map(|t| t.ordered), ordered, taken);
        let o = run_with(
            d,
            &run,
            &AwayWhy::Web,
            Some(&data),
            ask,
            &Ctx {
                ready: ready_for(d, &run, true),
                open: &open,
                max_turns: cfg.max_turns,
                max: Duration::from_secs(cfg.max_seconds),
                elapsed: &|b: Instant| b.elapsed(),
                grace: GRACE,
                notify: notifier(),
                leaving: &turn_mark::LEAVING_BY_SIGNAL,
                chain: None,
                sink: Some(&sink),
                turned: Some(&turned),
                acted: Some(&acted),
                sending: Some(&sending),
                ordered: whose.0,
                hers: whose.1,
                review: hers.as_ref().and_then(|t| t.review.as_deref()),
                // Another turn of hers gives way to their words instead (`give_way`).
                more: (hers.is_none() || works).then_some(Meanwhile {
                    waits: &wrote,
                    take: &join,
                    brief: &brief,
                }),
            },
        );
        look = false;
        if clean {
            spent = head.as_ref().map(|(old, _)| old.clone());
        }
        if over.get() {
            (renew, full) = (true, head);
            continue;
        }
        if !renew
            && head.is_some()
            && matches!(&o, Ok(Outcome::Failed(e)) if super::chat::local::stuck(e))
        {
            renew = true;
            continue;
        }
        break o;
    };
    // The new session answered: the old one closes as in the terminal, its summary saved apart (none
    // of one left for its marks: it would come back with the memory). The person is told nothing of
    // it: how Clio keeps her sessions is hers.
    let old = spent.clone().or(full.as_ref().map(|(old, _)| old.clone()));
    if let Some(old) = old.filter(|old| went_on(d, key, old)) {
        if spent.is_some() {
            renewed(d, &old);
        } else if let Some((_, reference)) = full {
            super::tui::hand_summary(&reference);
        }
    }
    // A signal (the machine restarts) before her words went: they wait for the next turn.
    let o = if turn_mark::LEAVING_BY_SIGNAL.load(Ordering::SeqCst) && !sent.get() {
        Ok(Outcome::Busy)
    } else {
        o
    };
    let (words, task) = (!taken.no_words(), works || taken.review().is_some());
    let how = o.clone().unwrap_or_else(Outcome::NotRun);
    chat::ended(d, key, taken, &how);
    // What `run_with` left to say: a session that could not be renewed, or a message Clio never read
    // (but for one the person stopped).
    let unread = match &how {
        // A task's goes on by itself.
        Outcome::Failed(e) if super::chat::local::stuck(e) && !task => Some(cut_notice(d, key)),
        Outcome::NotRun(_) if words && how != unsent() => Some(
            pick(
                "No pude leer tu último mensaje. Envíamelo otra vez",
                "I could not read your last message. Send it to me again",
            )
            .to_owned(),
        ),
        _ => None,
    };
    if let Some(t) = unread {
        notify(d, key, notifier().as_deref(), &t);
    }
    o
}

/// `clio away off` (`off`) and `on`: whether Clio goes on by herself while the person is not at
/// the chat. What to say.
pub(crate) fn set_off(d: &Dirs, off: bool) -> Res<String> {
    let root = root(d);
    if off {
        mkdir_private(&root)?;
        write_private(&root.join(OFF), b"")?;
        return Ok(pick(
            "Clio ya no sigue sola mientras no estás en el chat",
            "Clio no longer goes on by herself while you are not at the chat",
        )
        .into());
    }
    match fs::remove_file(root.join(OFF)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(&root.join(OFF), &e)),
    }
    Ok(pick(
        "Clio vuelve a seguir sola mientras no estás en el chat",
        "Clio goes on by herself again while you are not at the chat",
    )
    .into())
}

/// `clio away [stop | off | on | run <run> <why>]`.
pub fn cmd(d: &Dirs, args: &[String]) -> Res<()> {
    match args.first().map(String::as_str) {
        None | Some("list") => {
            for l in lines(d) {
                println!("{l}");
            }
            Ok(())
        }
        Some("stop") => {
            println!("{}", stop(d)?);
            Ok(())
        }
        Some("off") => {
            println!("{}", set_off(d, true)?);
            Ok(())
        }
        Some("on") => {
            println!("{}", set_off(d, false)?);
            Ok(())
        }
        Some("run") => {
            let id = args
                .get(1)
                .ok_or("usage: clio away run <run> resume | wake <id> | news | read · clio away run <channel> start | further | brief")?;
            let why = AwayWhy::parse(&args[2..])?;
            let o = match &why {
                AwayWhy::Resume => run(d, id, &why, None, RESUME_ASK, None)?,
                AwayWhy::Wake(w) => wake_run(d, id, w)?,
                AwayWhy::News => news_run(d, id)?,
                AwayWhy::Read => read_run(d, id)?,
                // `parse` never gives it: the page's turn is `clio away web <channel>`.
                AwayWhy::Web => return Err("usage: clio away web <channel>".into()),
                AwayWhy::Start | AwayWhy::Further | AwayWhy::Brief => initiative::run(d, id, &why)?,
            };
            println!("away: {}", o.said());
            Ok(())
        }
        // The page's turn (`web::chat::tick` starts it): the channel's name is checked first.
        Some("web") => match args.get(1) {
            Some(key) if clio_toolhost::channels::valid_name(key) => {
                println!("away: {}", web(d, key)?.said());
                Ok(())
            }
            _ => Err("usage: clio away web <channel>".into()),
        },
        Some(other) => Err(crate::tr!(
            "clio away: {other:?} desconocido (stop, off, on, run <run> resume | wake <id> | news | read, run <channel> start | further | brief)",
            "clio away: unknown {other:?} (stop, off, on, run <run> resume | wake <id> | news | read, run <channel> start | further | brief)"
        )),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
