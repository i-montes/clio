//! The Pi harness seen from the interface (ADR 0007): sessions come from a [`SessionSource`], and
//! an open one is a [`Session`]. The TUI and `clio run --harness pi` only know these two traits.
//!
//! - [`local`]: this machine. Pi runs here, one `pi --mode rpc` per open session, with its own
//!   `clio toolhost` (the only thing that touches the working copy) beside it; both die with the
//!   session, with the interface, or with the process.
//! - [`RemoteSource`]: the same protocol over `ssh <host> clio serve-rpc` stdio. A placeholder:
//!   the trait exists, it lists nothing (a row nobody can open is noise), and opening says
//!   `remote: pending`.
//! - [`run`]: `clio run --harness pi`, a whole prompt without a terminal.

pub mod carry;
pub mod local;
pub mod review;
pub mod run;
pub mod subagent;

use std::path::PathBuf;
use std::sync::Arc;

use clio_brain::pi::PiError;
use clio_brain::pi::rpc::{Cancel, Event, RunSummary, SessionStats};
use serde_json::Value;

use super::Res;
use super::home::{Dirs, Mode};

/// Why Clio goes on by herself after a turn ended (`Cmd::ChatOnward`, design 2026-11-29 §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The model's own checklist still has open items.
    Checklist,
    /// The anti-loop stopped the last turn (`Stop::Repeats`).
    Repeats,
    /// The turn was cut (the machine restarted) and is taken up again: only a driver with nobody
    /// at the chat arms it (`away`).
    Resume,
    /// The person's message started work that takes time and no task holds it: once, to put it
    /// on their board (`onward::arm`, the chat only).
    TaskMissing,
}

/// Which agent runs under the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    Pi,
    Builtin,
}

/// ONE LINE to change what `clio` and `clio run` use when nobody says: `true` is Pi when it is
/// installed, and the builtin loop otherwise; `false` is always the builtin loop. `--harness` and
/// `CLIO_HARNESS` override it either way.
pub const TUI_PI_WHEN_INSTALLED: bool = true;

/// `--harness`, then `CLIO_HARNESS`, then the default above. Asking for `pi` when it cannot run
/// is an error that says why; the default falls back to the builtin loop and says so on stderr
/// (the builtin loop is not the jailed one, so a Pi that broke must not go unnoticed).
pub fn resolve(flag: Option<&str>, dirs: &Dirs) -> Res<Harness> {
    let env = std::env::var("CLIO_HARNESS").ok().filter(|v| !v.is_empty());
    match flag.or(env.as_deref()) {
        Some("builtin") => Ok(Harness::Builtin),
        Some("pi") => local::ready(dirs).map(|()| Harness::Pi),
        None if TUI_PI_WHEN_INSTALLED => Ok(match local::ready(dirs) {
            Ok(()) => Harness::Pi,
            Err(why) => {
                eprintln!(
                    "warning: Pi is not available ({why}); using Clio's own loop, which does not run in Pi's jail. `--harness builtin` silences this warning."
                );
                Harness::Builtin
            }
        }),
        None => Ok(Harness::Builtin),
        Some(other) => Err(format!("--harness: {other:?} is not valid (pi or builtin)")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Session,
    /// One of the person's channels (S-90): its current session, or (`local::CHANNEL_REF`) the
    /// channel not opened yet.
    Channel,
    /// An archived channel, as `Channel` (the drawer keeps them behind one row).
    Archived,
    /// A row of the remote source, once it lists any (the drawer already draws them).
    #[allow(dead_code)]
    Remote,
}

/// One line of the selector (the "new session" line belongs to the screen, not to a source).
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub kind: RowKind,
    pub title: String,
    /// The folder (or the host) the session is about; a channel's row, the channel's key.
    pub detail: String,
    pub messages: u32,
    pub last_ms: Option<i64>,
    /// What to hand back to [`SessionSource::open`].
    pub reference: String,
    /// Why this row cannot be opened (shown, not hidden).
    pub unavailable: Option<String>,
    /// A channel's colour (one of `channels::COLORS`), for its mark in the drawer.
    pub color: Option<String>,
}

pub enum Target {
    /// A new session on a copy of this project.
    New { project: PathBuf },
    /// A listed one (`Row::reference`).
    Existing { reference: String },
    /// The same conversation in a fresh session (host mode only): `previous` is the listed file
    /// of the one it goes on from, written in the new run's `meta.previous`. `clean`: a renewal
    /// for a late flag, whose new session starts unmarked (it carries only the person's words);
    /// any other takes the old session's marks along, as it carries Clio's own words too.
    Next { previous: String, clean: bool },
    /// The first session of channel `key` (host mode only, S-90): its run's `meta.channel`.
    Channel { key: String },
    /// The first session of run `id`, a channel's that `local::prepare_channel` made without one
    /// (the page's first message to a channel, `away::web`) or `LocalSource::next_run`; `clean` as in
    /// `Next`.
    First { id: String, clean: bool },
}

/// What the status bar needs after a run: Pi's own totals and whether the guard marked the session
/// as having read outside content, and what the jail refused Pi to connect to (the whole list).
#[derive(Debug, Clone)]
pub struct Refresh {
    pub stats: SessionStats,
    pub tainted: bool,
    pub egress_denied: Vec<String>,
    /// How many values the host has struck out of what Pi read, in the whole session.
    pub masked: u32,
    /// The judge is on and did not answer at least once in this session.
    pub judge_silent: bool,
    /// Host mode: commands of this session still running in the background.
    pub jobs: usize,
}

pub struct Opened {
    pub session: Arc<dyn Session>,
    /// A host-mode session: the tools act on the real machine.
    pub host: bool,
    pub id: String,
    /// The folder the session works on (its copy).
    pub workspace: String,
    /// Pi's messages so far (a reopened session has them).
    pub history: Vec<Value>,
    pub refresh: Option<Refresh>,
    /// Clio speaks first: the interface starts the first turn itself, with no words of the person.
    pub presentation: bool,
    /// Quiet notes for the chat (the session file changed after it was closed).
    pub notes: Vec<String>,
    /// A cap's stop is kept from its last turn (`stopped.json`): the chat starts no turn by itself
    /// until the person writes.
    pub capped: bool,
    /// A turn a restart cut is to go on in this chat (`Why::Resume`, already allowed by the
    /// runtime): the interface starts it, as Clio's own turn.
    pub resume: bool,
    /// Of `notes`, what the open took from away's notices (kept for the next chat if this one
    /// never shows them: `away::give_back`).
    pub news: Vec<String>,
}

/// An open session. Every method may be called from any thread: `steer` comes while another
/// thread waits in `run_prompt`.
pub trait Session: Send + Sync {
    /// Sends a prompt and pumps events until Pi settles (or `cancel` aborts it).
    fn run_prompt(
        &self,
        text: &str,
        cancel: &Cancel,
        on_event: &mut dyn FnMut(&Event),
    ) -> Result<RunSummary, PiError>;
    /// The next `run_prompt` carries what the person wrote while the last one worked, which was cut
    /// for it: the model is told to answer both at once (`JOINED_ASK`).
    fn joins(&self) {}
    /// Adds a message to the run in progress.
    fn steer(&self, text: &str) -> Result<(), PiError>;
    /// The images the person pasted go with the next `run_prompt` or `steer`.
    fn attach(&self, _images: Vec<clio_brain::pi::rpc::Image>) {}
    /// The person's answer to one of the guard's dialogs (`ask_person`): the value, or `None`
    /// when they skipped it.
    fn ui_respond(&self, _id: &str, _value: Option<&str>) {}
    fn refresh(&self) -> Result<Refresh, PiError>;
    /// Whether a session the person worked in is due its summary when it closes: the chat hands
    /// that turn to a `clio close-session` of its own and gives the terminal back at once.
    fn wants_summary(&self) -> bool {
        false
    }
    /// The closing turn: asks the model, under a short cap, to save the session's summary. The
    /// chat that closed the conversation decided it was due (`wants_summary`). Runs once.
    fn summarize_anyway(&self) {}
    /// A renewed session (`Target::Next`): what it carries from the one before
    /// (`carry::carry`) goes in front of its first message, as data (`PrePrompt::carried`).
    fn carry(&self, _lines: Vec<String>, _late: bool) {}
    /// The session's file, as `SessionSource::open` takes it (`Target::Existing`).
    fn reference(&self) -> Option<String> {
        None
    }
    /// Host mode: what this session set aside for the person since the last call, each once.
    fn new_pending(&self) -> Vec<clio_toolhost::pending::Pending> {
        Vec::new()
    }
    /// Host mode: everything of this session that still waits for the person, oldest first; each
    /// may be answered here from now on.
    fn waiting(&self) -> Vec<clio_toolhost::pending::Pending> {
        Vec::new()
    }
    /// The person's answer at the terminal to one of `new_pending` or `waiting`: yes runs it (its result goes
    /// to the model with the next message), no rejects it. Says what happened.
    fn answer(&self, id: &str, _yes: bool) -> Result<String, String> {
        Err(format!("{id} is not of this session"))
    }
    /// Under bypass or an open permission window: approves item `id` of this session as it,
    /// through the same path as the person's yes, recorded in its record before it runs, if it
    /// may answer it (`grant::answering`: bypass never Clio's own guards, a secret or a block
    /// change; a window only what was set aside after it opened, and never control, a service or
    /// an MCP server either). Never in a `suspect` session or for a round, never with the judge
    /// off. What the chat says.
    fn grant(&self, id: &str) -> Result<String, String> {
        Err(format!("{id} is not of this session"))
    }
    /// Item `id` of this session added on the person's word (S-70): a server of Clio's verified
    /// list this turn proposed and the person named in their own message of it, approved as
    /// their yes, once. `None`: not such an item. What the chat says, or why it failed.
    fn on_word(&self, _id: &str) -> Option<Result<String, String>> {
        None
    }
    /// Item `id` approved by itself on the first day or at the install (S-87): on their closed
    /// lists (`grant::first_day_covers`, `grant::install_covers`), with every condition taken from
    /// Clio's own state (`HostSide::first_day`), once. `None`: not such an item. What the chat
    /// says, or why it failed.
    fn first_day(&self, _id: &str) -> Option<Result<String, String>> {
        None
    }
    /// What the permission window or bypass approved in this session that the chat has not said
    /// yet, one quiet note each.
    fn granted_news(&self) -> Vec<String> {
        Vec::new()
    }
    /// The remote MCP servers whose sign-in (or key's box) Clio opens by herself now, one after
    /// another (`SignIns::due`): this conversation added, called or asked to sign in to each, and
    /// each waits for it.
    fn sign_ins_due(&self) -> Vec<String> {
        Vec::new()
    }
    /// A sign-in of remote server `name` ended (`on`: it is on now; `clio`: Clio opened it by
    /// herself): whether the model hears of it in a turn Clio starts by herself (`SignIns::ended`,
    /// its fixed words queued for that turn).
    fn signed_in(&self, _name: &str, _on: bool, _clio: bool) -> bool {
        false
    }
    /// A permission window that ended (`w`, with `acts`): its record goes with the next turn Clio
    /// starts by herself, as data, with her request to sum it up for the person, if this
    /// conversation may tell it (`pending::may_tell`). Whether it was queued.
    fn queue_summary(
        &self,
        _w: &clio_toolhost::grant::Window,
        _acts: &[clio_toolhost::grant::Act],
    ) -> bool {
        false
    }
    /// The person's answer to a secret the model asked for (`request_secret`): the value goes to
    /// the vault, `None` declines it. What the model is told with the next message.
    fn answer_secret(
        &self,
        id: &str,
        _value: Option<&clio_vault::SecretValue>,
    ) -> Result<String, String> {
        Err(format!("{id} is not of this session"))
    }
    /// The person answered item `id` of this conversation on the page (S-94): the model hears what
    /// came of it with the next message, as of an answer in the chat's own box. What the chat shows,
    /// and whether it was a yes and was done; `None` when it was told already, or is gone.
    fn answered(&self, _id: &str) -> Option<(String, bool)> {
        None
    }
    /// Whether Clio may start an onward turn now (`Why`): checked again by the runtime before it
    /// runs, and a yes lets the next empty-text `run_prompt` go on with its fixed request.
    fn go_on(&self, _why: Why) -> bool {
        false
    }
    /// The turns from now on are Clio's own (`on`), or the person's again: the tool host keeps
    /// what `away.keeps` names for the person in Clio's own (S-81). Whether it took it.
    fn own_turn(&self, _on: bool) -> bool {
        false
    }
    /// `own_turn(true)` for a turn a wake started: `chain` wakes in a row led to it, so a wake it
    /// sets is the next in the chain (S-82). Whether the tool host took it.
    fn own_turn_chain(&self, _chain: u8) -> bool {
        self.own_turn(true)
    }
    /// `own_turn(true)` for a turn that goes on with something of the person's (their turn a restart
    /// cut, the one after their yes): it counts as asked for (S-81, `ToolHost::ordered`), so `sudo`
    /// works in it as in theirs. Whether the tool host took it.
    fn ordered_turn(&self) -> bool {
        self.own_turn(true)
    }
    /// `own_turn(true)` for the turn that looks at the result of `task` (S-100), the only one that may
    /// leave it done; `ordered`, as in `ordered_turn`. Whether the tool host took it.
    fn review_turn(&self, _task: &str, _ordered: bool) -> bool {
        false
    }
    /// The memory holds the first day's last entry (`FIRST_DAY_DONE`, S-72).
    fn first_day_over(&self) -> bool {
        false
    }
    /// The judge flagged this session (`suspect`): a secret box says so.
    fn suspect(&self) -> bool {
        false
    }
    /// The conversation's marks as its run folder holds them, and the line the `/bypass on` box
    /// says first when there are any.
    fn marks(&self) -> (crate::cli::pending::Marks, Option<String>) {
        (crate::cli::pending::Marks::default(), None)
    }
    /// The person's yes in the `/bypass on` box ends this conversation's marks (the tool host's
    /// `clear_marks`, asked with the brain's token): which ended.
    fn clear_marks(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// One of Pi's commands (`set_model`, `compact`...) for the chat's slash commands, sent only
    /// while no turn runs; Pi's `data`, or why not.
    fn command(&self, kind: &str, _fields: Value) -> Result<Value, String> {
        Err(format!("{kind}: not available in this session"))
    }
    /// Cancels a compaction in flight (Pi's `abort`), beside the `command` that waits for it.
    fn abort_compaction(&self) {}
    /// The subagents of this session's run so far, oldest first (S-73).
    fn subagents(&self) -> Vec<Value> {
        vec![]
    }
    /// A person's chat: the shared skills folder is looked at beside it once it is open (S-74).
    fn looks_at_shared(&self) -> bool {
        false
    }
    /// Stops everything that belongs to the session now. Safe to repeat.
    fn shutdown(&self);
    /// What the last turn changed (files written, commands run, as the action log records
    /// them), or `None` when it changed nothing (a read-only turn).
    fn last_work(&self) -> Option<TurnWork> {
        None
    }
    /// The judge's closed question after a turn that changed something: does this work need an
    /// independent review? `Judged::yes` only when the judge said so; every decision is kept in
    /// the run's `reviews/judged.jsonl`.
    fn needs_review(&self, _work: &TurnWork) -> review::Judged {
        review::Judged::JudgeOff
    }
    /// A review by a second agent (`review::run`): its own Pi, tool host and run folder, the
    /// marks and the day's budget of this session. Runs beside a turn; `cancel` stops it.
    fn review(&self, _req: &ReviewRequest, _cancel: &Cancel) -> Result<Reviewed, String> {
        Err("reviews are not available in this session".into())
    }
    /// A review's findings go with the next message, as data, with Clio's request to answer
    /// them, once the judge read them like any outside text; `marked`: the reviewer ended marked
    /// (`Some(suspect)`), so they mark this session the same way, and are not given when the
    /// mark cannot be made. `ask` is Clio's request that goes with them.
    fn queue_findings(&self, _findings: &str, _marked: Option<bool>, _ask: &'static str) {}
    /// `queue_findings` for what `judged` already let through (a wake's note in an away run): it
    /// goes with the next turn as it is, not read again.
    fn queue_judged(&self, _shown: &str, _ask: &'static str) {}
    /// Notices of what Clio did by herself (`round::for_model`), shown in this chat now: they go
    /// with the person's next message, once, judged, as those shown when it opened.
    fn add_news(&self, _news: String) {}
    /// Text for this session or of it, that goes with Clio's request `ask`, read by its judge
    /// strictly (`jev::judged_strictly`): what may be used, or why not (a flag, a judge or a host
    /// that did not answer).
    fn judged(&self, _text: &str, _ask: &str) -> Result<String, String> {
        Err("this session has no judge".into())
    }
    /// Skills (S-68), after a turn: the drafts `skill_write` stored since the last call (each
    /// once: id and name), and what the person is told of the skills' reports (one turned off).
    fn skill_news(&self) -> (Vec<(String, String, bool)>, Vec<String>) {
        (Vec::new(), Vec::new())
    }
    /// What the model asked of what it created, free (S-69), after a turn or when the chat opens:
    /// the chat's notes of what was done now (`off`, or not done), and the runs, each for
    /// `manage_run` on a thread of its own. The model hears each outcome as data.
    fn manage_news(&self) -> (Vec<String>, Vec<crate::cli::manage::Request>) {
        (Vec::new(), Vec::new())
    }
    /// Runs one of `manage_news`'s runs; the chat's note of what came of it.
    fn manage_run(&self, _r: &crate::cli::manage::Request) -> String {
        String::new()
    }
    /// Reviews skill draft `id` (`review::run` on its text and check) and acts on the verdict:
    /// registers it, sets it aside for the person, or gives the findings back to the model.
    fn review_skill(&self, id: &str, _cancel: &Cancel) -> Result<Reviewed, String> {
        Err(format!("{id}: skills are not available in this session"))
    }
}

/// What came of a skill draft's review.
#[derive(Debug, Clone)]
pub enum SkillOutcome {
    /// Registered as version `n`: the chat says so in one line. `notes`: what the review that
    /// passed it still found, for the model once (as a review's findings).
    Registered {
        name: String,
        description: String,
        n: u32,
        notes: Option<String>,
    },
    /// Set aside (`pending` id): its Approval box, when Clio asks; `by`: bypass or the
    /// permission window (`grant::Kind::name`) answers it by itself at the chat's next check.
    Waits {
        id: String,
        ask: Box<Option<super::tui::ask::BlockAsk>>,
        by: Option<&'static str>,
    },
    /// Not registered (the review failed): the findings go to the model (`to_model`); `dropped`
    /// after the third failure in a row.
    Rejected {
        name: String,
        attempt: u32,
        dropped: bool,
        to_model: String,
    },
    /// A service draft's review failed (S-69): as `Rejected`, and the person is never asked.
    ServiceRejected {
        name: String,
        attempt: u32,
        dropped: bool,
        to_model: String,
    },
}

/// What a turn did that a review can check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnWork {
    /// What the person asked (empty for a turn Clio started).
    pub request: String,
    pub commands: Vec<String>,
    pub files: Vec<String>,
    /// The model's final message.
    pub answer: String,
}

/// What a review is asked: a description, the subject (text and paths) and a check (may be
/// empty: the reviewer designs one).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewRequest {
    pub what: String,
    pub subject: String,
    pub paths: Vec<String>,
    pub check: String,
}

impl ReviewRequest {
    /// `/review [what]` or the judge: the last turn's work, described by `what` or by the
    /// person's request.
    pub fn of_work(what: Option<&str>, work: Option<&TurnWork>) -> Self {
        let Some(w) = work else {
            return Self {
                what: what.unwrap_or_default().to_owned(),
                ..Self::default()
            };
        };
        let mut subject = format!("What the person asked:\n{}\n\nWhat was done:\n", w.request);
        for c in &w.commands {
            subject.push_str(&format!("- ran: {c}\n"));
        }
        for f in &w.files {
            subject.push_str(&format!("- wrote: {f}\n"));
        }
        subject.push_str(&format!("\nWhat the agent said at the end:\n{}", w.answer));
        Self {
            what: what.map_or_else(
                || format!("the work done for this request: {}", w.request),
                str::to_owned,
            ),
            subject,
            paths: w.files.clone(),
            check: String::new(),
        }
    }
}

/// A review's result: the answer, and how it ran.
#[derive(Debug, Clone)]
pub struct Reviewed {
    pub answer: clio_brain::pi::review::Answer,
    /// The model it ran on.
    pub model: String,
    /// Why it did not run on the reviewer's model (the connector does not offer it).
    pub fallback: Option<String>,
    pub secs: u64,
    /// The commands it ran (`bash` calls).
    pub commands: usize,
    /// The reviewer ended marked (it read what is not the person's): `Some(suspect)`.
    pub marked: Option<bool>,
    /// The reviewer's whole answer, kept in the review's folder.
    pub full: Option<String>,
    pub usage: clio_brain::pi::rpc::Usage,
    /// A skill draft's review: what came of it.
    pub skill: Option<SkillOutcome>,
    /// No reviewer ran: an agent service's draft, tried before it is kept (S-78). Only `skill`
    /// says anything.
    pub unreviewed: bool,
}

pub trait SessionSource: Send + Sync {
    fn list(&self) -> Vec<Row>;
    fn open(&self, target: &Target) -> Result<Opened, String>;
    /// The conversation `clio` reopens (a `Row::reference`): the first listed session that is
    /// Clio's, of the mode a new session would have and, in copy mode, of `project`. `None`: none.
    fn last(&self, _project: &std::path::Path) -> Option<String> {
        None
    }
}

/// The same Pi protocol over `ssh <host> clio serve-rpc` stdio. Not built yet: the source is
/// there so the selector, the keys and the trait do not change when it is; until then it lists
/// no row, since none could be opened.
pub struct RemoteSource;

const REMOTE_PENDING: &str = "remote: pending (ssh <host> clio serve-rpc does not exist yet)";

impl SessionSource for RemoteSource {
    fn list(&self) -> Vec<Row> {
        Vec::new()
    }

    fn open(&self, _: &Target) -> Result<Opened, String> {
        Err(REMOTE_PENDING.into())
    }
}

/// The sources of this process: this machine, and the remote placeholder. `mode`: `--host` or
/// `--copy`, over the configuration.
pub fn sources(dirs: Arc<Dirs>, mode: Option<Mode>) -> Vec<Box<dyn SessionSource>> {
    vec![
        Box::new(local::LocalSource::new(dirs).with_mode(mode)),
        Box::new(RemoteSource),
    ]
}

/// The remote MCP servers a conversation waits on (S-70): each it added, called or asked to sign in
/// to (`mcp_manage` `sign-in`), until it is signed in and on. Clio opens only what the turn that
/// just ended touched (its calls, its approvals, its sign-in requests), and a server's sign-in at
/// most once for each message of the person's: one that did not end well opens again only when a
/// turn of a later message needs it.
#[derive(Debug, Default)]
pub struct SignIns {
    waits: std::collections::BTreeSet<String>,
    touched: std::collections::BTreeSet<String>,
    asked: std::collections::BTreeSet<String>,
    opened: std::collections::BTreeSet<String>,
}

impl SignIns {
    /// The conversation added or called `name` (`asked`: asked to sign in to it).
    pub fn wait(&mut self, name: &str, asked: bool) {
        self.waits.insert(name.to_owned());
        self.touched.insert(name.to_owned());
        if asked {
            self.asked.insert(name.to_owned());
        }
    }

    /// A sign-in Clio opened for this message of the person's still `waits` (its sign-in or key):
    /// nothing goes on by itself meanwhile.
    pub fn waiting(&self, waits: impl Fn(&str) -> bool) -> bool {
        self.opened.iter().any(|n| waits(n))
    }

    /// The person wrote: a new message, in which Clio may open again what she opened before.
    pub fn person_spoke(&mut self) {
        self.opened.clear();
    }

    /// What Clio opens now, of what was touched since the last call: each that waits for its
    /// sign-in or key (`waits`), not opened for this message yet; one whose key's box is open
    /// already (`boxed`: its approval's) counts as opened and is left to it. And what the model
    /// asked for again though it was opened for this message (nothing opens for it).
    pub fn due(
        &mut self,
        waits: impl Fn(&str) -> bool,
        boxed: impl Fn(&str) -> bool,
    ) -> (Vec<String>, Vec<String>) {
        let (touched, asked) = (
            std::mem::take(&mut self.touched),
            std::mem::take(&mut self.asked),
        );
        let (mut open, mut again) = (vec![], vec![]);
        for n in touched.into_iter().filter(|n| waits(n)) {
            if !self.opened.insert(n.clone()) {
                if asked.contains(&n) {
                    again.push(n);
                }
            } else if !boxed(&n) {
                open.push(n);
            }
        }
        (open, again)
    }

    /// A sign-in of the first of `names` ended (`on`: it is on, and the rest, of its profile, with
    /// it: `mcp_login::on_with`; `clio`: Clio opened it): the model's fixed words for a turn Clio
    /// starts by herself, once for all of them, when the conversation waited on one and it is on, or
    /// Clio opened it and it is not; `None`: nothing to tell (the person signed in to one this
    /// conversation does not wait on, or theirs failed).
    pub fn ended(&mut self, names: &[String], on: bool, clio: bool) -> Option<String> {
        if on {
            let waited = self.waits.len();
            self.waits.retain(|n| !names.contains(n));
            (self.waits.len() < waited || clio).then(|| crate::cli::mcp_login::signed_words(names))
        } else {
            (names.first().filter(|_| clio)).map(|n| crate::cli::mcp_login::unfinished_words(n))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // S-70: Clio opens what the turn just ended touched and that waits (one whose key's box is
    // open already is left to it), once for a message of the person's: a new message alone opens
    // nothing, the model asking again for one opened for this message opens nothing (it is said),
    // and a turn of a later message that needs it opens it again. A sign-in that ends with the
    // server on goes on with fixed words when the conversation waited on it; one Clio opened that
    // did not, with the words that it was not finished; the person's own sign-in of a server the
    // conversation never waited on, nothing.
    #[test]
    fn clio_opens_what_the_turn_touched_once_a_message() {
        let mut s = SignIns::default();
        let none = |_: &str| false;
        let names = |all: &[&str]| all.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        let waits = |n: &str| n != "gone";
        let boxed = |n: &str| n == "keyed";
        let nothing: (Vec<String>, Vec<String>) = (vec![], vec![]);
        assert_eq!(s.due(waits, none), nothing, "it touched nothing");
        for n in ["notes", "keyed", "gone"] {
            s.wait(n, false);
        }
        assert_eq!(s.due(waits, boxed), (vec!["notes".into()], vec![]));
        assert_eq!(s.due(waits, none), nothing, "only what the turn touched");
        s.wait("notes", true);
        assert_eq!(
            s.due(waits, none),
            (vec![], vec!["notes".into()]),
            "not again"
        );
        assert_eq!(
            s.ended(&names(&["notes"]), false, true),
            Some(crate::cli::mcp_login::unfinished_words("notes"))
        );
        s.person_spoke();
        assert_eq!(s.due(waits, none), nothing, "a new message alone");
        s.wait("notes", false);
        assert_eq!(s.due(waits, none), (vec!["notes".into()], vec![]));
        let words = s.ended(&names(&["notes"]), true, false).unwrap();
        assert_eq!(
            words,
            "«notes» is signed in and on: the person approved it, and mcp_tools lists its tools. Go on with the person's request now; if «notes» is their mail, calendar or files, with your first look at them."
        );
        assert_eq!(s.ended(&names(&["notes"]), true, false), None, "once");
        assert_eq!(s.ended(&names(&["other"]), true, false), None);
        assert_eq!(s.ended(&names(&["keyed"]), false, false), None);
        // One sign-in of a profile, of a server it did not wait on: all told at once, once.
        s.wait("drive", false);
        s.wait("calendar", false);
        let all = names(&["gmail", "calendar", "drive"]);
        assert_eq!(
            s.ended(&all, true, false).unwrap(),
            "«gmail», «calendar» and «drive» are signed in and on: the person approved it, and mcp_tools lists their tools. Go on with the person's request now; if «gmail», «calendar» and «drive» are their mail, calendar or files, with your first look at them."
        );
        assert_eq!(
            s.ended(&names(&["drive"]), true, false),
            None,
            "told already"
        );
    }

    #[test]
    fn the_remote_source_lists_nothing_and_never_opens() {
        let r = RemoteSource;
        assert!(r.list().is_empty());
        let e = r.open(&Target::Existing {
            reference: "x".into(),
        });
        assert!(e.err().unwrap().contains("remote: pending"));
    }
}
