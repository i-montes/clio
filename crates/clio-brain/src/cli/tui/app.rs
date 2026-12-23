//! The state of the TUI and the one function that changes it: `update(app, input) -> (app, cmds)`.
//! It never touches the terminal, the disk or a thread: anything that must happen outside is
//! returned as a `Cmd` for the runtime (`mod.rs`) to carry out, and its result comes back as an
//! `Input::Bg`. That is what lets every screen be tested without a terminal.
//!
//! The frame is always the same: a top bar and a rule under it, the screen, and one footer line
//! with the keys on the left and the use of the run and its context on the right. The chat of
//! the Pi harness draws its own column under the top bar (`chat::draw_screen`).

use clio_brain::agent::Event;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Padding, Paragraph, Wrap};

use super::chat::Chat;
use super::commands::{Choice, Custom, Modal, Run};
use super::detail::Detail;
use super::doctor::DoctorView;
use super::home::{Header, Home};
use super::keys::{self, Act, Ctx};
use super::live::Live;
use super::memory::{MemoryData, MemoryView};
use super::new_run::{NewRun, Preview};
use super::sessions::Sessions;
use super::theme::Theme;
use super::{meter, status};
use super::{sanitize, text};
use crate::cli::chat::local::OPEN_ELSEWHERE;
use crate::cli::chat::{Opened, Refresh, Row};
use crate::cli::doctor::Report;
use crate::cli::runs::{RunInfo, RunSummary};
use crate::cli::usage::{self, DEFAULT_WINDOW, RunLimits, RunUsage, Snapshot};
use crate::cli::words::pick;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    NewRun,
    Live,
    Detail,
    Doctor,
    Help,
    Context,
    Usage,
    Memory,
    /// The Pi harness: one screen, the sessions beside the chat; the keys go to the list
    /// (`Sessions`) or to the chat (`Chat`).
    Sessions,
    Chat,
}

/// What to open in a Pi chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenTarget {
    New {
        project: String,
    },
    Existing {
        reference: String,
    },
    /// The last conversation of this mode and place (`SessionSource::last`), as the drawer
    /// would open it.
    Last {
        project: String,
    },
    /// Channel `key` (S-90): its current session, or its first one.
    Channel {
        key: String,
    },
    /// A new session of channel `key` (`/new` in host mode, S-90): its conversation goes on in a
    /// fresh session that carries nothing (`Target::Next`, clean); its first if it has none.
    Fresh {
        key: String,
    },
}

/// Why the last conversation was not reopened when there was none: no note, a plain draft.
pub const NOTHING_TO_REOPEN: &str = "no conversation to reopen";
/// Why a renewal did not happen when something of the old session still waits: no note, it is
/// tried again later.
pub const NOT_NOW: &str = "the session still has something waiting";

/// Something to do outside of `update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd {
    LoadHome,
    RunDoctor,
    /// Puts text on the terminal's clipboard (OSC 52): the terminal does it, nothing is run.
    Clipboard(String),
    Check {
        dir: String,
        seq: u64,
    },
    Start {
        dir: String,
        instruction: String,
    },
    Cancel,
    LoadDetail {
        id: String,
        diff: bool,
    },
    PlanApply {
        id: String,
    },
    Apply {
        id: String,
    },
    Undo {
        id: String,
    },
    LoadMemory,
    MemoryPromote {
        id: String,
    },
    MemoryArchive {
        id: String,
    },
    /// Works out what deleting a session removes, to ask before.
    PlanSessionDelete {
        reference: String,
    },
    DeleteSession {
        reference: String,
    },
    /// Useful (true) or wrong (false) for one memory a run recalled.
    MemoryFeedback {
        id: i64,
        useful: bool,
    },
    LoadSessions,
    /// Reads what the panel shows (`panel::load`), off the screen, with the titles already known
    /// (none on the read `Ctrl-T` asks for).
    LoadPanel(std::collections::BTreeMap<String, String>),
    /// Open a Pi session; `seq` says which request the answer belongs to.
    ChatOpen {
        seq: u64,
        target: OpenTarget,
    },
    /// Renew the open conversation's session (`rotate`): a new one under the same conversation
    /// (`Target::Next`) carrying what `carry::carry` gives (`todo`: the open checklist's lines);
    /// the old one closes with its summary. `Bg::Rotated` answers.
    Rotate {
        seq: u64,
        why: crate::cli::chat::carry::Why,
        todo: Vec<String>,
    },
    ChatSend {
        text: String,
    },
    /// What the page left for this chat's channel (`web::chat::taken_by`) goes as the person's
    /// message: a turn like `ChatSend`, its events written for the page under the turn it took.
    ChatSendWeb {
        key: String,
        taken: crate::cli::web::chat::Taken,
    },
    /// The turn the model refused (`local::stuck`) was not sent again: what the page sees of it
    /// ends, failed. One sent again goes on in the renewed session under the same turn.
    PageTurnEnd,
    /// Looks whether the page left messages for the open conversation's channel (`run`) and takes
    /// them (`Bg::WebTaken`), or began a new conversation there (`Bg::WebNew`).
    WebTake {
        run: String,
    },
    /// What was taken from the page and could not go now waits again, first.
    WebPutBack {
        key: String,
        taken: crate::cli::web::chat::Taken,
    },
    /// Clio goes on by herself (`onward`): a turn with no words of the person, if the runtime
    /// agrees nothing waits (`Session::go_on`).
    ChatOnward {
        why: crate::cli::chat::Why,
    },
    /// The tool host is told the turns from now on are Clio's own (`on`), or the person's again
    /// (S-81): what `away.keeps` names waits for the person in Clio's own.
    OwnTurn {
        on: bool,
    },
    /// The turn a restart cut, in conversation `run`, goes on: the tool host is told it is Clio's
    /// own, the runtime looks again (`onward::start_resume`), then a turn with no words.
    ChatResume {
        run: String,
    },
    /// Conversation `run`'s due wakes (S-82): `Bg::WakesDue`.
    CheckWakes {
        run: String,
    },
    /// The chat fires wake `id` of its conversation `run` (`away::chat_wake`), then a turn with
    /// no words of the person; its end settles the wake.
    ChatWake {
        run: String,
        id: String,
    },
    /// The open chat's news turn (S-84, `away::chat_news`): the rounds' findings shown, given to
    /// the model as data in a turn of Clio's own, then a turn with no words of the person.
    ChatNews {
        run: String,
    },
    /// `/wakes [cancel <id>]`: the person's.
    Wakes(String),
    /// `/tareas [done|cancel|show <id>]` (S-89): the person's.
    Tasks(String),
    /// `/canal` with no name (S-90): the person's channels.
    Channels,
    /// `/canal nuevo|renombrar|archivar|desarchivar …` and the drawer's keys (S-90): the person's
    /// own act on a channel (`channels::act`).
    ChannelAct(String),
    /// `/suggestions` or `/hide N` (S-85): the person's.
    Suggestions(String),
    /// `/start N`: suggestion N's prompt, for the composer (`Bg::SuggestionStart`).
    SuggestionStart(String),
    /// The person sent the composer `/start N` filled: suggestion N is started.
    SuggestionStarted(u32),
    /// Away's notices an abandoned open took and never showed: kept for the next chat.
    GiveBack {
        news: Vec<String>,
    },
    /// A message to the run in progress.
    ChatSteer {
        text: String,
    },
    ChatAbort,
    /// Ctrl-V in the chat: the image on the system clipboard, read in the background.
    PasteImage,
    /// The images the next `ChatSend` or `ChatSteer` names (`[Image #N]`), sent with it.
    ChatAttach {
        images: Vec<clio_brain::pi::rpc::Image>,
    },
    /// Esc during an automatic compaction: Pi's `abort` cancels it.
    CompactAbort,
    /// The person's answer to an action the session set aside (host mode). `window`: the yes
    /// of option 2, which also opens the permission window.
    ChatAnswer {
        id: String,
        yes: bool,
        window: bool,
    },
    /// The person's answer to ONE question that listed several items: each is answered in turn,
    /// in the order shown.
    ChatAnswers {
        ids: Vec<String>,
        yes: bool,
        window: bool,
    },
    /// `/grant` (`""`: show the permission window) or `/grant off` (close it now).
    Grant {
        arg: String,
        session: String,
    },
    /// `/bypass` (`""`: its state and what it approved), `/bypass on` (its box) or `/bypass off`.
    Bypass {
        arg: String,
        session: String,
    },
    /// The person said yes in the `/bypass on` box: bypass turns on.
    BypassOn {
        session: String,
    },
    /// A turn ended in a chat whose first day may end: the runtime opens the `/bypass on` box
    /// if the first day is over (`pending::bypass_offer`, S-72).
    BypassOffer,
    /// The first day's `/bypass on` box came on screen: the offer is noted made (S-72).
    BypassOffered,
    /// The person's answer to one of Pi's dialogs (a question of `ask_person`); `None` skips it.
    ChatUi {
        id: String,
        value: Option<String>,
    },
    /// The person's answer to a secret the model asked for: the value goes to the vault, `None`
    /// declines it.
    ChatSecret {
        id: String,
        name: String,
        value: Option<super::ask::SecretBox>,
    },
    /// Leave the chat: stop its Pi and its toolhost.
    ChatClose,
    /// The chat's slash commands (`commands.rs`): read the person's own commands again.
    LoadCommands,
    /// What a command picks from (models, connectors, levels).
    Choices(Run),
    SetModel(String),
    SetConnector(String),
    SetEffort(String),
    /// `/mouse on|off`: the terminal at once, `ui.chat_mouse` in `config.json`.
    SetMouse(bool),
    SessionName(String),
    /// `/rewind`: back to before the person's message with this entry id, in the same session
    /// (`chat`), and what the session changed in files from then on given back (`files`).
    Rewind {
        session: String,
        entry: String,
        chat: bool,
        files: bool,
    },
    /// Pi's compaction, with the person's instructions (may be empty).
    Compact(String),
    /// `/compact N`: the context cap, in percent of the window, saved in `config.json`.
    SetCap(u64),
    /// What this session set aside and still waits.
    LoadPending {
        session: String,
    },
    /// What this session has waiting for the person, at the end of a turn: under an open
    /// permission window it is approved by it, else ONE box lists it; an ended window's summary
    /// is queued. `Bg::Approvals` says what was found.
    CheckApprovals {
        session: String,
        /// Which check this is (`Approvals::asked`): its answer carries it back.
        n: u64,
    },
    /// The action log of one run (a host session).
    LoadActions {
        run: String,
    },
    /// Undo what a chat's session changed (asked first).
    UndoSession {
        id: String,
    },
    /// The page of a session's file that ends before line `before`.
    LoadHistory {
        seq: u64,
        file: String,
        before: usize,
    },
    /// A review of the session `session` (`/review`, or the judge's when `auto`: the judge is
    /// asked first). `what`: the description; `work`: the last turn that changed something.
    Review {
        session: String,
        what: Option<String>,
        work: Option<crate::cli::chat::TurnWork>,
        auto: bool,
    },
    /// The review of skill draft `id` (`name`) the model wrote in `session` (S-68).
    SkillReview {
        session: String,
        id: String,
        name: String,
    },
    /// `/skills [off|on|undo|remove <name>]`: the person's (a removal was confirmed already).
    Skills(String),
    /// `/services [...]`: the person's (a removal was confirmed already).
    Services(String),
    /// `/round`: the last rounds.
    Round,
    /// `/usage`: the agent services' line, read from their runs.
    AgentUsage,
    /// `/usage`: what the day has counted, read now (the header's copy is from the last home load).
    DayUsage,
    /// `/mcp [...]`: the person's (a removal or a confirmation was confirmed already).
    Mcp(String),
    /// `/mcp confirm <name>`: its tools are read, then asked about (`Action::ConfirmMcp`).
    McpConfirm(String),
    /// `/web`: Clio's page, a service of the person's that outlives the chat; the address with
    /// its one-time code goes to the chat's notes (the person's screen), never to Pi (`web::from_chat`).
    Web,
    /// `/mcp login ...`: the person signs in to a remote server, on a worker (it may wait for the
    /// browser for minutes); its boxes are the secret box (`mcp_login::ASK_ID`).
    McpLogin(String),
    /// `/review stop`.
    ReviewStop,
    /// The automatic turn that gives a review's findings to the model (as data), and the
    /// reviewer's mark.
    ReviewTurn {
        findings: String,
        marked: Option<bool>,
        /// Clio's request that goes with them (`preprompt::REVIEW_ASK`).
        ask: &'static str,
    },
    /// A review's findings after a capped turn: kept by the runtime for the person's next
    /// message, with no turn of their own (`ReviewTurn`'s fields).
    HoldFindings {
        findings: String,
        marked: Option<bool>,
        ask: &'static str,
    },
    /// Debug was switched; the agent reads the switch at every call.
    Debug(bool),
    /// Clear the terminal and draw everything again.
    Redraw,
}

/// This session's actions waiting, the line and the box of each; the lines of those an answer
/// began and never finished; and how many of other sessions wait.
pub type Waiting = (Vec<(String, super::commands::Pick)>, Vec<String>, usize);

/// A page of a session's file as the chat reads it: the file, the page, and the session a
/// renewed conversation went on from when the page is the file's first (`local::previous_of`).
pub type Page = (
    String,
    Result<clio_brain::pi::sessions::History, String>,
    Option<String>,
);

/// A rewind: when the conversation went back, what the message said (back in the composer) and
/// the history as the file has it now; what was done to the files, one line each; Pi's totals.
pub type Rewound = (Option<(String, Page)>, Vec<String>, Option<Refresh>);

/// What a worker thread reports back.
pub enum Bg {
    /// The clipboard's image (Ctrl-V), or why there is none.
    ClipImage(Result<clio_brain::pi::rpc::Image, String>),
    /// The header, the runs (newest first) and the usage saved for the newest one.
    Home(Box<(Header, Vec<RunInfo>, RunUsage)>),
    Doctor(Report),
    Checked {
        seq: u64,
        result: Result<Preview, String>,
    },
    Started {
        id: String,
        files: usize,
        workspace: String,
        /// Empty, with the limits and the window this run goes by.
        usage: RunUsage,
    },
    Agent(Event),
    Finished(Result<Box<RunSummary>, String>),
    Detail {
        detail: Result<Box<Detail>, String>,
        diff: bool,
    },
    Planned(Result<Planned, String>),
    Memory(Result<Box<MemoryData>, String>),
    Done(Result<String, String>),
    Sessions(Vec<Row>),
    /// What the panel shows, read by `Cmd::LoadPanel`.
    Panel(super::panel::PanelData),
    /// What deleting a session removes: its file, its title, one line on what goes.
    SessionPlan(Result<(String, String, String), String>),
    /// A session deleted (or why not), and the list as it is now.
    SessionDeleted(Result<String, String>, Vec<Row>),
    /// `/undo` ran: what it said, one line each. The box shows them; the chat keeps one note.
    SessionUndone(Result<Vec<String>, String>),
    /// The look at the shared skills folder beside the chat ended (S-74): its notes; what it set
    /// aside is asked once the chat is idle.
    SharedLooked(Vec<String>),
    ChatOpened {
        seq: u64,
        result: Result<Box<ChatInfo>, String>,
    },
    /// The session of chat `seq` was renewed (`Cmd::Rotate`): the new one, its notes the line
    /// that says so first; or why not (`NOT_NOW`: something of it still waits), the old one
    /// still open.
    Rotated {
        seq: u64,
        result: Result<Box<ChatInfo>, String>,
    },
    /// A quiet note while chat `seq` opens (away is finishing before it gives the conversation up).
    OpenNote {
        seq: u64,
        note: String,
    },
    /// A page of the history of the chat `seq`, read from its session file; `previous`: the
    /// session a renewed conversation went on from, when the page is the file's first.
    History {
        seq: u64,
        file: String,
        page: Result<clio_brain::pi::sessions::History, String>,
        previous: Option<String>,
    },
    ChatEvent(clio_brain::pi::rpc::Event),
    /// What the page left for the open conversation's channel, taken (`Cmd::WebTake`).
    WebTaken(Option<(String, crate::cli::web::chat::Taken)>),
    /// The person began a new conversation of the open one's channel on the page (`Cmd::WebTake`
    /// of `run`).
    WebNew {
        run: String,
    },
    /// The page asked to stop the turn that runs, which is being cut (`web::chat::stoppable`).
    WebStop,
    /// An event of the page's turn that chat `seq` shows while it waits to open (`web::chat::follow`).
    WebEvent {
        seq: u64,
        ev: serde_json::Value,
    },
    /// Host mode: what the turn of conversation `.0` set aside, one question each: (id, «class»
    /// and what, and the change itself when it is one to the person's blocks).
    ChatAsks(String, Vec<(String, String, Option<super::ask::BlockAsk>)>),
    /// Why bypass leaves each of what waits in conversation `.0` to the person (id, why): before
    /// `ChatAsks`.
    BypassKeeps(String, Vec<(String, String)>),
    /// Under bypass, everything that waits in conversation `.0` (id, what, why): no box opens,
    /// one note lists what is new (`approvals::bypass_note`).
    BypassNote(String, Vec<(String, String, String)>),
    /// What came of an answer to one of them, and whether the person said yes.
    ChatAnswered(Result<String, String>, bool),
    /// The secrets conversation `.0` asked the person for: (id, (name, destination, why)) each,
    /// and whether the session is suspect.
    ChatSecrets(String, Vec<(String, (String, String, String))>, bool),
    /// The person's commands (`<config>/commands/*.md`) and the files left out.
    Commands(Vec<Custom>, Vec<String>),
    /// A command's choices and the picker's footer.
    Choices(Run, Result<(Vec<Choice>, Option<String>), String>),
    /// The session's new title.
    Named(Result<String, String>),
    Rewound(Result<Rewound, String>),
    /// What a compaction did, and Pi's totals after it.
    Compacted(Result<String, String>, Option<Refresh>),
    /// The context cap `/compact N` saved, in percent of the window.
    CapSet(Result<u64, String>),
    /// This session's actions waiting, and how many of other sessions wait too.
    Pending(Result<Waiting, String>),
    /// What `Cmd::CheckApprovals` number `n` found: how many wait.
    Approvals {
        session: String,
        waiting: usize,
        n: u64,
    },
    /// The permission window as read now: when it ends (wall clock, ms), the hours a yes is
    /// worth, whether the session is `suspect` (its boxes open no window) and whether the judge
    /// is on (off: no window opens).
    Grant {
        session: String,
        ends: Option<i64>,
        hours: u64,
        suspect: bool,
        /// Nothing ends its marks (`Marks::spent`).
        spent: bool,
        judge: bool,
        /// Bypass is on.
        bypass: bool,
        /// It is on by Clio's default, not the person's yes.
        bypass_default: bool,
    },
    /// What the permission window approved: a quiet note (or why it could not).
    Granted(Result<String, String>),
    /// `/connector`, or `/model` of another connector, was saved: its line. The open session keeps
    /// its own, so Clio renews it once the chat is idle.
    Switched(Result<String, String>),
    /// What the person is told of the permission window (opened by their yes, `/grant`): a
    /// quiet note, and what waits is looked at again (a window closed now is summed up).
    GrantSaid(Result<String, String>),
    /// A permission window ended: its record waits in the session for the turn that sums it up.
    GrantSummary {
        session: String,
    },
    /// Lines to show in a box with that title.
    Modal(Result<Modal, String>),
    /// What `Cmd::ChannelAct` did, and the channel to go to (a new one).
    ChannelActed(Result<(String, Option<String>), String>),
    /// The agent services' `/usage` line: added to the usage box if it is still the one open.
    AgentUsage(Option<String>),
    /// The day's `/usage` line: added to the usage box like the agent services' one.
    DayUsage(Option<String>),
    /// A question that needs a `y`, built from what was read (`/mcp confirm`).
    Confirm(Result<Box<Confirm>, String>),
    /// What `Cmd::BypassOffer` found: the `/bypass on` box the first day ends with, or nothing yet.
    BypassOffer(Option<Box<Confirm>>),
    /// What the turn about to settle changed (it changed something).
    TurnWork(Box<crate::cli::chat::TurnWork>),
    /// Skills, after a turn: the drafts to review (id, name) and notes for the person.
    SkillNews(Vec<(String, String, bool)>, Vec<String>),
    /// Acts on what Clio created, done when a turn ended (free, or under the permission window):
    /// their notes, for conversation `.0`; once the chat is idle, a turn tells the model what came
    /// of them.
    Acted(String, Vec<String>),
    /// An agent service's trial this chat (`session`) started ended (S-78): what it did, then
    /// its keep box comes with the approvals' check.
    Trial {
        session: String,
        notes: Vec<String>,
    },
    /// A review of `session` started (`auto`: the judge asked for it, `why` its reason).
    ReviewStarted {
        session: String,
        auto: bool,
        why: String,
    },
    /// No review: the judge said no or could not be asked, or it was stopped first (`why`).
    ReviewSkipped {
        session: String,
        why: String,
    },
    Reviewed {
        session: String,
        result: Result<Box<crate::cli::chat::Reviewed>, String>,
    },
    /// What the runtime said to an onward turn (`Cmd::ChatOnward`): it started, or it did not
    /// (something of the conversation waits for the person).
    Onward {
        why: crate::cli::chat::Why,
        started: bool,
    },
    /// The due wakes `Cmd::CheckWakes` found: those the chat may fire, and those dropped there.
    WakesDue(Vec<clio_toolhost::wakes::Wake>),
    /// What `Cmd::SuggestionStart` found: the number and the prompt, cleaned, or why not.
    SuggestionStart(Result<(u32, String), String>),
    /// How many of the rounds' findings wait for a news turn (S-84), as `Cmd::CheckWakes` found:
    /// none when the conversation may not go on by itself (`away::ready`).
    NewsDue {
        run: String,
        n: usize,
    },
    /// What the runtime said to `Cmd::ChatWake`: its turn goes (`started`) or not, and its notes;
    /// `started` too for what the end of its turn said (`WakeTurn::end`).
    WakeFired {
        notes: Vec<String>,
        started: bool,
    },
    /// A message that never reached Pi, which is gone (`PiError::Reload`): back in the composer
    /// (none for a turn of Clio's own), and the chat waits to be opened again (its row keeps it).
    Unsent(String, String),
    /// A message typed while a turn ran that Pi never took, and why.
    SteerBack(String, String),
    /// The run ended; `refresh` is Pi's own totals if it could still give them.
    ChatSettled {
        result: Result<clio_brain::pi::rpc::RunSummary, String>,
        refresh: Option<Refresh>,
    },
}

/// What the screen keeps of an opened session (the session itself stays with the runtime).
pub struct ChatInfo {
    pub id: String,
    pub workspace: String,
    pub history: Vec<serde_json::Value>,
    pub refresh: Option<Refresh>,
    /// Clio speaks first.
    pub presentation: bool,
    /// Quiet notes for the chat, from opening it.
    pub notes: Vec<String>,
    /// The subagents of its run so far (`subagent.json` each, oldest first), for `/subagents`.
    pub subagents: Vec<serde_json::Value>,
    /// A cap's stop is kept from before it was opened (`Onward::capped`).
    pub capped: bool,
    /// A turn a restart cut goes on now (`Opened::resume`).
    pub resume: bool,
    /// What the open took of away's notices (`Opened::news`).
    pub news: Vec<String>,
    /// A host-mode chat whose first day may still end with the bypass offer (`pending::offer_due`).
    pub first_day: bool,
    /// Nothing ends its marks (`Marks::spent`): the first message goes to a clean session.
    pub spent: bool,
    /// A host-mode session's channel (S-90): its key and its name.
    pub channel: Option<(String, String)>,
}

impl From<&Opened> for ChatInfo {
    fn from(o: &Opened) -> Self {
        Self {
            id: o.id.clone(),
            workspace: o.workspace.clone(),
            history: o.history.clone(),
            refresh: o.refresh.clone(),
            presentation: o.presentation,
            notes: o.notes.clone(),
            subagents: vec![],
            capped: o.capped,
            resume: o.resume,
            news: o.news.clone(),
            // Set by the runtime, which reads answers.json (`pending::offer_due`).
            first_day: false,
            spent: false,
            channel: None,
        }
    }
}

/// Files an apply dialog names before it says "and N more".
const CONFIRM_FILES: usize = 8;

pub struct Planned {
    pub id: String,
    pub files: usize,
    pub workspace: String,
    /// One line per file about to be written: a mark (`M` changed, `+` new, `-` deleted) and the path.
    pub names: Vec<String>,
    /// Whether the agent read outside content; `None` when the run kept no record of it.
    pub tainted: Option<bool>,
}

// One value per frame or event, moved once: boxing `Bg` would only add an allocation per agent event.
#[allow(clippy::large_enum_variant)]
pub enum Input {
    Key(KeyEvent),
    /// Only with the Pi harness, which turns the mouse on.
    Mouse(MouseEvent),
    Paste(String),
    Tick(u64),
    /// The terminal changed size: only a redraw.
    Resize,
    Bg(Bg),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Apply,
    Undo,
    /// A memory: `Confirm::id` is its number and `Confirm::workspace` its text.
    Promote,
    Archive,
    /// A Pi session: `Confirm::id` is its file and `Confirm::workspace` what goes with it.
    DeleteSession,
    /// Host mode: run an action the session set aside. `Confirm::id` is its id and
    /// `Confirm::workspace` its class and what it does.
    Approve,
    /// `/undo`: what the chat's session changed goes back. `Confirm::id` is the session.
    UndoSession,
    /// `/skills remove`: `Confirm::id` is the skill's name.
    RemoveSkill,
    /// `/services remove`: `Confirm::id` is the service's name.
    RemoveService,
    /// `/mcp remove`: `Confirm::id` is the server's name.
    RemoveMcp,
    /// `/mcp confirm`: `Confirm::id` is the server's name, `Confirm::names` its tools as it
    /// described them. A yes confirms them and turns it on.
    ConfirmMcp,
    /// `/bypass on`: the only way bypass turns on (`pending::bypass_ask`).
    Bypass,
}

/// An answer of a question under the approval timing rule (`Action::timed`), in the order
/// shown: a yes, the yes that also opens the permission window (only where one would open), no.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Yes,
    Window,
    No,
}

/// A question that needs a `y`, or under the approval timing rule one of its `Reply`s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    pub action: Action,
    pub id: String,
    pub files: usize,
    pub workspace: String,
    /// What an apply is about to write, one line each (empty for the other actions).
    pub names: Vec<String>,
    /// A warning to read before answering.
    pub note: Option<String>,
    /// Under the approval timing rule: a key was taken after the quiet second (an arrow), so
    /// the next ones answer at once; a key that is no answer lets go of it.
    pub ready: bool,
    /// Under the approval timing rule: the choice marked (`choices`), the first at the start.
    pub sel: usize,
    /// An approval whose yes may open a permission window: its hours (the window's option).
    pub window: Option<u64>,
    /// An action set aside: the session it belongs to (only that session can answer it).
    pub session: String,
    /// When it came on screen (its quiet second starts then, not when it was queued).
    pub shown_ms: u64,
    /// An approval box that lists several items: the ids after `id`, answered with it.
    pub more: Vec<String>,
    /// What is asked, row by row: drawn whole in the chat when the question opens (S-36).
    pub block: Option<super::ask::BlockAsk>,
}

/// A set-aside question takes an answer only after this long with no key at all, so the tail of
/// what the person was typing when it opened never answers it.
pub const QUIET_MS: u64 = 1000;

/// How often the open panel reads its data again.
const PANEL_REFRESH_MS: u64 = 5000;

impl Action {
    /// Under the approval timing rule: what it asks goes whole into the chat, and the question
    /// under it takes keys only after a quiet second (`QUIET_MS`).
    pub fn timed(self) -> bool {
        matches!(self, Self::Approve | Self::ConfirmMcp | Self::Bypass)
    }
}

impl Confirm {
    pub fn new(action: Action, id: String, files: usize, workspace: String) -> Self {
        Self {
            action,
            id,
            files,
            workspace,
            names: vec![],
            note: None,
            ready: false,
            sel: 0,
            window: None,
            session: String::new(),
            shown_ms: 0,
            more: Vec::new(),
            block: None,
        }
    }

    /// Its answers, in the order shown.
    pub fn choices(&self) -> Vec<Reply> {
        let mut v = vec![Reply::Yes];
        if self.window.is_some() {
            v.push(Reply::Window);
        }
        v.push(Reply::No);
        v
    }
}

pub struct App {
    pub screen: Screen,
    /// Where `?` came from.
    pub before_help: Screen,
    /// Where the context and usage views came from: they show that run's data.
    pub back: Screen,
    pub quit: bool,
    pub now_ms: u64,
    pub theme: Theme,
    pub cwd: String,
    pub debug: bool,
    pub home: Home,
    pub new_run: NewRun,
    pub live: Live,
    pub detail: Option<Detail>,
    pub doctor: DoctorView,
    pub memory: MemoryView,
    /// The Pi harness is on: the selector replaces the list of runs as the first screen.
    pub pi: bool,
    /// A new session works on this machine (host mode), not on a copy.
    pub host: bool,
    pub sessions: Sessions,
    pub chat: Chat,
    pub chat_seq: u64,
    pub confirm: Option<Confirm>,
    /// A box of lines over the chat (`/usage`, `/pending`...), under any question.
    pub modal: Option<Modal>,
    /// Host mode: the questions waiting behind the one on screen.
    pub asks: std::collections::VecDeque<Confirm>,
    /// The first day's box is queued, not yet on screen (`Cmd::BypassOffered` once a `/bypass on`
    /// box is, in any chat: the box is the person's).
    pub offer_queued: bool,
    /// What Clio asks the person (`ask.rs`): never at the same time as an approval; each waits
    /// for the other to close.
    pub prompt: Option<super::ask::Prompt>,
    pub prompts: std::collections::VecDeque<super::ask::Prompt>,
    /// Host mode: answers to set-aside actions still running (an approved one can take a while).
    pub answering: usize,
    /// What was done by itself for a conversation that was not the open one when it was told
    /// (`Bg::Acted`), by its id: its notes, shown when it opens.
    pub elsewhere: std::collections::HashMap<String, Vec<String>>,
    /// When the last key (or paste) came, for the quiet rule of a set-aside question.
    pub last_key_ms: Option<u64>,
    /// The chat: the last key was a Ctrl-C that did not quit, so the next one quits.
    pub quit_armed: bool,
    /// The chat takes the mouse (`ui.chat_mouse`, `/mouse`); off, the terminal selects text.
    pub mouse: bool,
    /// When the judge's reviews of the last hour started (`review.max_per_hour`).
    pub reviews_at: Vec<u64>,
    /// A short line of feedback at the bottom.
    pub flash: Option<String>,
    /// An error or a longer message in a box, closed by any key.
    pub notice: Option<String>,
    pub check_seq: u64,
    /// The panel is open (Ctrl-T). Not remembered between runs.
    pub panel: bool,
    /// The last read of the panel's data; none until the first one comes.
    pub panel_data: Option<super::panel::PanelData>,
    /// When the last `Cmd::LoadPanel` was sent (the chat's own clock).
    pub panel_at: u64,
    /// A `Cmd::LoadPanel` is out and its `Bg::Panel` has not come: no second one goes.
    pub panel_busy: bool,
    /// Scroll of the context, usage and help views, and how far the last draw let it go.
    pub view_scroll: usize,
    pub view_max: std::cell::Cell<usize>,
}

impl App {
    pub fn new(cwd: &str, theme: Theme) -> Self {
        Self {
            screen: Screen::Home,
            before_help: Screen::Home,
            back: Screen::Home,
            quit: false,
            now_ms: 0,
            theme,
            cwd: cwd.to_owned(),
            debug: false,
            home: Home::default(),
            new_run: NewRun::new(cwd),
            live: Live::default(),
            detail: None,
            doctor: DoctorView::default(),
            memory: MemoryView::default(),
            pi: false,
            host: false,
            sessions: Sessions::default(),
            chat: Chat::default(),
            chat_seq: 0,
            confirm: None,
            modal: None,
            asks: std::collections::VecDeque::new(),
            offer_queued: false,
            prompt: None,
            prompts: std::collections::VecDeque::new(),
            answering: 0,
            elsewhere: std::collections::HashMap::new(),
            last_key_ms: None,
            quit_armed: false,
            mouse: true,
            reviews_at: Vec::new(),
            flash: None,
            notice: None,
            check_seq: 0,
            panel: false,
            panel_data: None,
            panel_at: 0,
            panel_busy: false,
            view_scroll: 0,
            view_max: std::cell::Cell::new(0),
        }
    }

    /// The commands to run when the TUI opens.
    pub fn start_cmds(&self) -> Vec<Cmd> {
        let mut v = vec![Cmd::LoadHome, Cmd::RunDoctor];
        if self.pi {
            v.push(Cmd::LoadSessions);
        }
        v
    }

    /// Turns the Pi harness on: the first screen is the sessions beside a new chat, ready to type.
    pub fn use_pi(&mut self) {
        self.pi = true;
        self.screen = Screen::Chat;
        self.chat = Chat::draft(self.now_ms);
        self.sessions.loading = true;
    }

    /// A read of the panel's data, unless one is still out. `fresh` (the one `Ctrl-T` asks for)
    /// lists the sessions again; a refresh lists them only for a wake whose title is not known.
    pub fn load_panel(&mut self, fresh: bool) -> Option<Cmd> {
        if self.panel_busy {
            return None;
        }
        self.panel_busy = true;
        self.panel_at = self.now_ms;
        let known = match &self.panel_data {
            Some(d) if !fresh => d.titles.clone(),
            _ => std::collections::BTreeMap::new(),
        };
        Some(Cmd::LoadPanel(known))
    }

    pub fn go_home(&mut self) -> Vec<Cmd> {
        if self.pi {
            self.screen = Screen::Sessions;
            return vec![Cmd::LoadHome, Cmd::LoadSessions];
        }
        self.screen = Screen::Home;
        vec![Cmd::LoadHome]
    }

    /// The screen as the key map sees it.
    pub fn ctx(&self) -> Ctx {
        self.ctx_of(self.screen)
    }

    pub fn ctx_of(&self, s: Screen) -> Ctx {
        match s {
            Screen::Home if self.home.filtering => Ctx::Filter,
            Screen::Home => Ctx::Home,
            Screen::NewRun => Ctx::NewRun,
            Screen::Live if self.live.outcome.is_some() => Ctx::LiveDone,
            Screen::Live => Ctx::LiveRun,
            Screen::Detail if self.detail.as_ref().is_some_and(|d| d.in_diff) => Ctx::DetailDiff,
            Screen::Detail => Ctx::DetailList,
            Screen::Doctor => Ctx::Doctor,
            Screen::Context => Ctx::Context,
            Screen::Usage => Ctx::Usage,
            Screen::Help => Ctx::Help,
            Screen::Memory if self.memory.filtering => Ctx::MemoryFilter,
            Screen::Memory => Ctx::Memory,
            Screen::Sessions => Ctx::Sessions,
            Screen::Chat if self.chat.running => Ctx::ChatRun,
            Screen::Chat => Ctx::Chat,
        }
    }

    /// Past this many tokens of context, Clio compacts between turns: `session.context_cap_ratio`
    /// of the window Pi reports, else of the one the header knows, else `CONTEXT_CAP`.
    pub fn context_cap(&self) -> u64 {
        let (window, known, _) = self.fallback();
        let window = self
            .chat
            .meter
            .context
            .map(|c| c.window)
            .filter(|w| *w > 0)
            .or(known.then_some(window));
        crate::cli::home::context_cap(window, self.context_cap_ratio())
    }

    /// `session.context_cap_ratio`.
    pub fn context_cap_ratio(&self) -> f64 {
        self.home
            .header
            .as_ref()
            .map_or(crate::cli::home::CONTEXT_CAP_RATIO, |h| h.context_cap_ratio)
    }

    /// The window, the limits and the name of the model Clio is set up with, for what a run did
    /// not record.
    pub(super) fn fallback(&self) -> (u64, bool, RunLimits) {
        self.home
            .header
            .as_ref()
            .map_or((DEFAULT_WINDOW, false, RunLimits::default()), |h| {
                (h.window, h.window_known, h.limits)
            })
    }

    /// The screen whose run the views show: for the overlays, the one they were opened from.
    pub fn data_screen(&self) -> Screen {
        match self.screen {
            Screen::Memory | Screen::Sessions => Screen::Home,
            Screen::Context | Screen::Usage => self.back,
            Screen::Help if matches!(self.before_help, Screen::Context | Screen::Usage) => {
                self.back
            }
            Screen::Help if matches!(self.before_help, Screen::Memory | Screen::Sessions) => {
                Screen::Home
            }
            Screen::Help => self.before_help,
            s => s,
        }
    }

    /// The numbers of the run on screen, and its per-call usage. `None` where no run is shown.
    pub fn run_data(&self) -> Option<(Snapshot, &RunUsage)> {
        let fb = self.fallback();
        match self.data_screen() {
            Screen::Live if self.live.id.is_some() || self.live.outcome.is_some() => {
                Some((self.live.snapshot(self.now_ms, fb), &self.live.usage))
            }
            Screen::Detail => {
                let d = self.detail.as_ref()?;
                let s = d.info.summary.as_ref()?;
                Some((Snapshot::of_summary(s, &d.usage, fb), &d.usage))
            }
            Screen::Home => {
                let s = self.home.runs.first()?.summary.as_ref()?;
                Some((
                    Snapshot::of_summary(s, &self.home.last_usage, fb),
                    &self.home.last_usage,
                ))
            }
            _ => None,
        }
    }

    /// Opens the context or the usage view of the run on this screen.
    pub fn open_view(&mut self, view: Screen) {
        if self.run_data().is_none() {
            self.flash = Some(if self.screen == Screen::Home {
                pick("aún no hay corridas", "no runs yet").into()
            } else {
                pick(
                    "esta corrida no tiene datos de uso",
                    "this run has no usage data",
                )
                .into()
            });
            return;
        }
        if !matches!(self.screen, Screen::Context | Screen::Usage) {
            self.back = self.screen;
        }
        self.screen = view;
        self.view_scroll = 0;
    }

    /// No key for `QUIET_MS`, and the question on screen shown for at least as long: a
    /// set-aside question may take an answer. A key typed for something else, even one well
    /// before the question appeared, never answers it.
    pub fn quiet(&self) -> bool {
        let since = |t: u64| self.now_ms.saturating_sub(t) >= QUIET_MS;
        self.last_key_ms.is_none_or(since)
            && self.confirm.as_ref().is_none_or(|c| since(c.shown_ms))
            && self.prompt.as_ref().is_none_or(|p| since(p.shown_ms()))
    }

    /// Set-aside item `id` has its box on screen or in line.
    pub fn asking(&self, id: &str) -> bool {
        let secret =
            |p: &super::ask::Prompt| matches!(p, super::ask::Prompt::Secret(s) if s.id == id);
        let mine = |c: &Confirm| c.id == id || c.more.iter().any(|m| m == id);
        self.confirm.as_ref().is_some_and(mine)
            || self.asks.iter().any(mine)
            || self.prompt.as_ref().is_some_and(secret)
            || self.prompts.iter().any(secret)
    }

    /// Something Clio asks: on screen if nothing else is, else in line.
    pub fn offer(&mut self, p: super::ask::Prompt) {
        self.prompts.push_back(p);
        next_ask(self);
    }

    /// Something on screen moves or counts by itself (a spinner, the seconds of a turn or a run,
    /// the quiet second of a question): only then does the clock alone redraw the screen.
    pub fn animating(&self) -> bool {
        let waiting = self
            .confirm
            .as_ref()
            .is_some_and(|c| c.action.timed() && !c.ready)
            || self.prompt.as_ref().is_some_and(|p| !p.ready());
        let waiting = waiting && !self.quiet();
        let chat = matches!(self.screen, Screen::Chat | Screen::Sessions)
            && (self.chat.opening || self.chat.running || self.chat.review.running.is_some());
        let live = (self.screen == Screen::Live
            || matches!(self.screen, Screen::Context | Screen::Usage) && self.back == Screen::Live)
            && self.live.outcome.is_none();
        waiting || chat || live
    }

    /// How long a frame may stay on screen with nothing coming in: the sessions drawer shows ages
    /// ("3 min ago") that go stale without a redraw. `None`: until something comes in.
    pub fn stale_after(&self) -> Option<std::time::Duration> {
        (self.screen == Screen::Sessions).then(|| std::time::Duration::from_secs(30))
    }

    /// Whether the chat cannot be left now (quit, another session, a new one, a delete); when
    /// it cannot, the flash says why.
    pub fn busy(&mut self) -> bool {
        self.busy_unless(false)
    }

    /// `busy`, but an automatic compaction does not keep the person from quitting: closing stops
    /// Pi as it always does, and a compaction in flight is simply not recorded (the file is
    /// append-only). A `/compact` the person asked for is still waited for.
    pub fn busy_to_quit(&mut self) -> bool {
        self.busy_unless(true)
    }

    fn busy_unless(&mut self, quitting: bool) -> bool {
        let why = if self.chat.running {
            pick(
                "el agente está trabajando: Esc en el chat corta el turno; luego cambia de sesión",
                "the agent is working: Esc in the chat aborts the turn; then switch session",
            )
        } else if self.answering > 0 {
            pick(
                "Clio aún está corriendo lo que aprobaste: espera a que termine; luego cambia de sesión",
                "Clio is still running what you approved: wait for it to finish; then switch session",
            )
        } else if self.chat.opening {
            pick(
                "la sesión se está abriendo: espera a que empiece; luego cambia de sesión",
                "the session is opening: wait for it to start; then switch session",
            )
        } else if self.chat.compacting && !(quitting && self.chat.auto_compact) {
            pick(
                "Pi está compactando el contexto: espera a que termine",
                "Pi is compacting the context: wait for it to finish",
            )
        } else {
            return false;
        };
        self.flash = Some(why.into());
        true
    }

    pub fn open_help(&mut self) {
        self.before_help = self.screen;
        self.screen = Screen::Help;
        self.view_scroll = 0;
    }
}

pub fn update(mut app: App, input: Input) -> (App, Vec<Cmd>) {
    let mut cmds = step(&mut app, input);
    // The judge's question about a turn and a review's findings wait for the chat to be idle:
    // whatever made it so, they go now.
    if app.pi {
        cmds.extend(super::review::next_skill(&mut app));
        cmds.extend(super::review::after_turn(&mut app));
        cmds.extend(super::review::deliver(&mut app));
        cmds.extend(super::approvals::deliver(&mut app));
        cmds.extend(super::onward::deliver(&mut app));
        cmds.extend(super::onward::wake(&mut app));
        cmds.extend(super::onward::news(&mut app));
        cmds.extend(super::approvals::check(&mut app));
        // The first day's box is on screen: only now is the offer made (S-72).
        if app.offer_queued
            && app
                .confirm
                .as_ref()
                .is_some_and(|c| c.action == Action::Bypass)
        {
            app.offer_queued = false;
            cmds.push(Cmd::BypassOffered);
        }
    }
    let cmds = super::chat::with_images(&app, cmds);
    (app, cmds)
}

fn step(app: &mut App, input: Input) -> Vec<Cmd> {
    match input {
        Input::Tick(ms) => {
            app.now_ms = ms;
            // Pi gave up on the question (it answered the model by itself): the box goes.
            if app.prompt.as_ref().is_some_and(|p| p.expired(ms)) {
                app.prompt = None;
                app.flash = Some(
                    pick(
                        "sin respuesta a tiempo: Clio sigue con su mejor criterio",
                        "no answer in time: Clio goes on with her best judgment",
                    )
                    .into(),
                );
                next_ask(app);
            }
            let mut cmds: Vec<Cmd> = super::onward::check_wakes(app).into_iter().collect();
            cmds.extend(super::onward::check_web(app));
            if app.panel && app.screen == Screen::Chat && ms >= app.panel_at + PANEL_REFRESH_MS {
                cmds.extend(app.load_panel(false));
            }
            cmds
        }
        Input::Resize => vec![],
        Input::Paste(text) => {
            let quiet = app.quiet();
            app.last_key_ms = Some(app.now_ms);
            if app.confirm.is_none() && app.notice.is_none() {
                super::ask::paste(app, &text, quiet);
            }
            if app.confirm.is_some()
                || app.prompt.is_some()
                || app.notice.is_some()
                || app.modal.is_some()
            {
                vec![]
            } else if app.screen == Screen::NewRun {
                super::new_run::paste(app, &text)
            } else {
                if app.screen == Screen::Chat {
                    super::chat::paste(app, &text);
                }
                vec![]
            }
        }
        Input::Bg(bg) => background(app, bg),
        // A click never answers a question or closes a message: only keys do.
        Input::Mouse(m) => {
            use crossterm::event::MouseEventKind as M;
            if let Some(cmds) = super::select::mouse(app, &m) {
                return cmds;
            }
            // Moves and releases are not acts of the person (the terminal reports every move).
            if app.prompt.is_some() && app.confirm.is_none() && app.notice.is_none() {
                super::ask::click(app, &m);
                return vec![];
            }
            // Under an approval's question the wheel moves the chat, where what it asks is.
            if app.confirm.as_ref().is_some_and(|c| c.action.timed())
                && matches!(m.kind, M::ScrollUp | M::ScrollDown)
                && app.notice.is_none()
                && app.modal.is_none()
                && matches!(app.screen, Screen::Sessions | Screen::Chat)
            {
                return super::sessions::mouse(app, &m);
            }
            if !matches!(m.kind, M::Down(_) | M::ScrollUp | M::ScrollDown)
                || app.confirm.is_some()
                || app.notice.is_some()
                || app.modal.is_some()
                || !matches!(app.screen, Screen::Sessions | Screen::Chat)
            {
                return vec![];
            }
            app.flash = None;
            super::sessions::mouse(app, &m)
        }
        Input::Key(k) => {
            // A release, or a modifier alone, is not a key: it must not disarm or answer anything.
            let Some(k) = keys::person_key(k) else {
                return vec![];
            };
            // The chat: Ctrl-C twice always quits, whatever runs or is on screen (leaving stops
            // it, as closing does).
            let ctrl_c = app.pi && keys::Key::Ctrl('c').matches(&k);
            if ctrl_c && app.quit_armed {
                app.quit = true;
                return vec![];
            }
            let cmds = key(app, k);
            app.quit_armed = ctrl_c && !app.quit;
            if app.quit_armed {
                app.flash = Some(match app.flash.take() {
                    Some(f) => crate::tr!("{f} · Ctrl-C otra vez sale", "{f} · Ctrl-C again quits"),
                    None => pick("Ctrl-C otra vez sale", "Ctrl-C again quits").into(),
                });
            }
            cmds
        }
    }
}

/// A key the person pressed: what it does where they are.
fn key(app: &mut App, k: KeyEvent) -> Vec<Cmd> {
    app.flash = None;
    // Esc first lets go of a selection, and does nothing else.
    if k.code == KeyCode::Esc && app.chat.sel.take().is_some() {
        return vec![];
    }
    // Every key counts for the quiet rule, even one pressed before the question opened;
    // and the question itself must have been on screen for the quiet second.
    let quiet = app.quiet();
    app.last_key_ms = Some(app.now_ms);
    // The keys that work everywhere, even over a message.
    match keys::lookup(app.ctx(), &k) {
        Some(Act::Debug) => {
            app.debug = !app.debug;
            app.flash = Some(if app.debug {
                pick(
                    "depuración encendida (Tab para en vivo; debug.log se escribe en la carpeta de la corrida)",
                    "debug on (Tab for live; debug.log is written in the run folder)",
                )
                .into()
            } else {
                pick("depuración apagada", "debug off").into()
            });
            return vec![Cmd::Debug(app.debug)];
        }
        Some(Act::Redraw) => return vec![Cmd::Redraw],
        _ => {}
    }
    // Ctrl-T over a box or a question does nothing: it neither opens the panel nor answers,
    // cancels or closes what is on screen.
    let boxed = app.notice.is_some()
        || app.confirm.is_some()
        || app.prompt.is_some()
        || app.modal.is_some();
    if boxed && keys::lookup(Ctx::Chat, &k) == Some(Act::Panel) {
        return vec![];
    }
    if app.notice.take().is_some() {
        return vec![];
    }
    if app.confirm.is_some() {
        let cmds = answer(app, &k, quiet);
        next_ask(app);
        return cmds;
    }
    if app.prompt.is_some() {
        let cmds = super::ask::key(app, &k, quiet);
        next_ask(app);
        return cmds;
    }
    if app.modal.is_some() {
        return super::commands::modal_key(app, &k);
    }
    match app.screen {
        Screen::Home => super::home::key(app, &k),
        Screen::NewRun => super::new_run::key(app, &k),
        Screen::Live => super::live::key(app, &k),
        Screen::Detail => super::detail::key(app, &k),
        Screen::Doctor => super::doctor::key(app, &k),
        Screen::Memory => super::memory::key(app, &k),
        Screen::Sessions => super::sessions::key(app, &k),
        Screen::Chat => super::chat::key(app, &k),
        Screen::Context | Screen::Usage | Screen::Help => meter::key(app, &k),
    }
}

/// The one line `/undo` leaves in the chat, from the lines `apply::undo_lines` said: a copy
/// says `undone: N file(s) (…)`, a host session one line per file it gave back or left alone,
/// and `nothing is left to undo in …` when there was nothing.
fn undo_note(lines: &[String]) -> String {
    let first = lines.first().map_or("", |l| l.trim());
    if first.starts_with("nothing is left to undo") {
        return crate::cli::words::pick("nada que deshacer", "nothing to undo").to_owned();
    }
    if let Some(done) = first.strip_prefix("undone: ") {
        return crate::tr!("deshecho: {done}", "undone: {done}");
    }
    fn said(l: &str) -> &str {
        l.trim().split(' ').next().unwrap_or("")
    }
    let back = lines
        .iter()
        .filter(|l| {
            matches!(said(l), "restored" | "deleted") && !l.trim().starts_with("deleted the folder")
        })
        .count();
    let left = lines
        .iter()
        .filter(|l| matches!(said(l), "left" | "could"))
        .count();
    if left == 0 {
        crate::tr!(
            "deshecho: {back} archivo(s) volvieron a como estaban",
            "undone: {back} file(s) went back as they were"
        )
    } else {
        crate::tr!(
            "deshecho: {back} archivo(s) volvieron a como estaban, {left} se dejaron como están",
            "undone: {back} file(s) went back as they were, {left} left alone"
        )
    }
}

/// The reply to a confirmation: only `y` (or `s`, still accepted) goes ahead. A question under
/// the approval timing rule (`Action::timed`), which is asked when a turn ends while the person
/// may be typing, hears its first key only once it has been on screen for `QUIET_MS` and no key
/// came for as long (`quiet`): then ↑/↓ mark a choice (and the next keys answer at once), Enter
/// takes the marked one, a digit its own, `y` the first and `n` or Esc the no. Any other key
/// takes nothing, and the quiet second starts again. PgUp/PgDn move the chat at any time.
fn answer(app: &mut App, k: &KeyEvent, quiet: bool) -> Vec<Cmd> {
    let Some(mut c) = app.confirm.take() else {
        return vec![];
    };
    // A plain letter: Ctrl-S (save, by habit) or Alt-Y are not an answer.
    let plain = (k.modifiers - KeyModifiers::SHIFT).is_empty();
    let yes_key = plain && matches!(k.code, KeyCode::Char('y' | 'Y' | 's' | 'S'));
    let mut window = false;
    let yes = if c.action.timed() {
        let choices = c.choices();
        let page = isize::try_from(app.chat.view_h.get().max(2) - 1).unwrap_or(1);
        let picked = match k.code {
            KeyCode::PageUp => {
                app.chat.scroll_by(page);
                None
            }
            KeyCode::PageDown => {
                app.chat.scroll_by(-page);
                None
            }
            _ if !(quiet || c.ready) => None,
            KeyCode::Up => {
                c.sel = c.sel.saturating_sub(1);
                c.ready = true;
                None
            }
            KeyCode::Down => {
                c.sel = (c.sel + 1).min(choices.len() - 1);
                c.ready = true;
                None
            }
            KeyCode::Enter if plain => choices.get(c.sel).copied(),
            KeyCode::Esc => Some(Reply::No),
            KeyCode::Char('n' | 'N') if plain => Some(Reply::No),
            _ if yes_key => Some(Reply::Yes),
            KeyCode::Char(d @ '1'..='9')
                if plain && usize::from(d as u8 - b'1') < choices.len() =>
            {
                Some(choices[usize::from(d as u8 - b'1')])
            }
            _ => {
                c.ready = false;
                None
            }
        };
        let Some(choice) = picked else {
            app.confirm = Some(c);
            return vec![];
        };
        window = choice == Reply::Window;
        choice != Reply::No
    } else {
        yes_key
    };
    if !yes && c.action != Action::Approve {
        app.flash = Some(
            pick(
                "cancelado: no se cambió nada",
                "cancelled: nothing was changed",
            )
            .into(),
        );
        return vec![];
    }
    match c.action {
        Action::Apply => vec![Cmd::Apply { id: c.id }],
        Action::Undo => vec![Cmd::Undo { id: c.id }],
        Action::Promote => vec![Cmd::MemoryPromote { id: c.id }],
        Action::Archive => vec![Cmd::MemoryArchive { id: c.id }],
        Action::DeleteSession => vec![Cmd::DeleteSession { reference: c.id }],
        Action::UndoSession => vec![Cmd::UndoSession { id: c.id }],
        Action::RemoveSkill => vec![Cmd::Skills(format!("remove {} --yes", c.id))],
        Action::RemoveService => vec![Cmd::Services(format!("remove {} --yes", c.id))],
        Action::RemoveMcp => vec![Cmd::Mcp(format!("remove {} --yes", c.id))],
        // With the digest of the list shown: refused if it changed meanwhile.
        Action::ConfirmMcp => vec![Cmd::Mcp(format!("confirm {} {} --yes", c.id, c.workspace))],
        Action::Bypass => vec![Cmd::BypassOn { session: c.session }],
        Action::Approve if c.more.is_empty() => {
            app.answering += 1;
            vec![Cmd::ChatAnswer {
                id: c.id,
                yes,
                window,
            }]
        }
        Action::Approve => {
            let mut ids = vec![c.id];
            ids.extend(c.more);
            app.answering += ids.len();
            vec![Cmd::ChatAnswers { ids, yes, window }]
        }
    }
}

/// Once no question is on screen, the next set-aside one; one of a session no longer open cannot
/// be answered here and waits in `clio pending`.
pub(super) fn next_ask(app: &mut App) {
    // What Clio asks goes first: Pi waits for it, and only for so long.
    while app.confirm.is_none()
        && app.prompt.is_none()
        && let Some(mut p) = app.prompts.pop_front()
    {
        // Pi already gave up on it, or its session is no longer open: nobody waits for it.
        if p.session() == app.chat.session_id && !p.expired(app.now_ms) {
            p.show(app.now_ms);
            app.prompt = Some(p);
        }
    }
    while app.confirm.is_none()
        && app.prompt.is_none()
        && let Some(mut c) = app.asks.pop_front()
    {
        if c.session == app.chat.session_id {
            c.shown_ms = app.now_ms;
            if c.action.timed() {
                super::approvals::to_chat(app, &c);
            }
            app.confirm = Some(c);
        } else {
            app.flash = Some(crate::tr!(
                "{} es de otra sesión: espera en `clio pending`",
                "{} belongs to another session: it waits in `clio pending`",
                c.id
            ));
        }
    }
}

/// Something keeps the chat from being idle: a turn, a compaction, an open, a message waiting,
/// an approval running, a question on screen or waiting. What Clio starts between turns (the
/// automatic compaction, a review, its findings) waits for none of them to be there.
pub fn chat_waits(app: &App) -> bool {
    let c = &app.chat;
    c.running
        || c.compacting
        || c.opening
        || c.queued.is_some()
        || c.session_id.is_empty()
        || app.answering > 0
        || app.confirm.is_some()
        || !app.asks.is_empty()
        || app.prompt.is_some()
        || !app.prompts.is_empty()
}

/// Whether Clio may renew the session now: nothing `chat_waits` counts, no review, no command in
/// the background and no subagent at work. What waits in the tool host (set aside, away) the
/// runtime looks at (`NOT_NOW`). Otherwise its trigger tries again later.
pub fn may_rotate(app: &App) -> bool {
    let c = &app.chat;
    !chat_waits(app)
        && c.failed.is_none()
        && c.review.running.is_none()
        && c.jobs == 0
        && c.subagents.live.is_none()
}

/// Clio renews the open session (`why`) when she may (`may_rotate`): the screen keeps all it
/// shows, and what is typed meanwhile is queued for the new session.
pub fn rotate(app: &mut App, why: crate::cli::chat::carry::Why) -> Vec<Cmd> {
    use super::todo::Status;
    if !may_rotate(app) {
        return vec![];
    }
    let c = &mut app.chat;
    c.opening = true;
    let open = c.todo.iter().any(|(s, _)| *s != Status::Done);
    let todo = c
        .todo
        .iter()
        .filter(|_| open)
        .map(|(s, t)| {
            let mark = match s {
                Status::Done => "[x]",
                Status::InProgress => "[>]",
                Status::Pending => "[ ]",
            };
            format!("{mark} {t}")
        })
        .collect();
    vec![Cmd::Rotate {
        seq: c.seq,
        why,
        todo,
    }]
}

/// The one line the person sees when Clio renewed the session.
pub fn rotated_note(why: crate::cli::chat::carry::Why, connector: &str, model: &str) -> String {
    use crate::cli::chat::carry::Why;
    match why {
        Why::Cap | Why::Idle | Why::Late => pick(
            "Sesión renovada: seguí con los últimos mensajes y la memoria.",
            "Session renewed: I went on with the last messages and the memory.",
        )
        .to_owned(),
        Why::Connector => crate::tr!(
            "Sesión renovada con {} · {}.",
            "Session renewed with {} · {}.",
            connector,
            model
        ),
    }
}

/// Clio renews a host-mode session for `why` now if she may, else at the end of the next turn
/// (`rotate_due`). One whose marks nothing ends waits for the person's next message, which goes to a
/// clean session (`rotate_clean`): any other would take the marks along. Copy mode has no renewal.
pub fn renew(app: &mut App, why: crate::cli::chat::carry::Why) -> Vec<Cmd> {
    if !app.host || app.chat.session_id.is_empty() {
        return vec![];
    }
    let due = *app.chat.rotate_due.get_or_insert(why);
    if app.chat.approvals.spent {
        return vec![];
    }
    if may_rotate(app) {
        rotate(app, due)
    } else {
        vec![]
    }
}

/// The person's message is about to go to a session whose marks nothing ends: a clean one takes it,
/// with only their own words (`Why::Late`), and nothing is said of it.
pub fn rotate_clean(app: &mut App) -> Vec<Cmd> {
    if !app.host || !app.chat.approvals.spent {
        return vec![];
    }
    rotate(app, crate::cli::chat::carry::Why::Late)
}

/// The context holds more than the cap.
fn over(app: &App) -> Option<u64> {
    let tokens = app.chat.meter.context.and_then(|x| x.tokens)?;
    (tokens > app.context_cap()).then_some(tokens)
}

/// A turn ended, or a session opened: in host mode a context over the cap, or a renewal that is
/// due, renews the session; in copy mode a context over the cap is compacted, as `/compact` does.
/// Only when nothing waits (a question, an approval, a message, an action still running).
fn over_cap(app: &mut App) -> Vec<Cmd> {
    if app.host {
        if over(app).is_some() {
            return renew(app, crate::cli::chat::carry::Why::Cap);
        }
        return app.chat.rotate_due.map_or_else(Vec::new, |w| renew(app, w));
    }
    if over(app).is_none() || chat_waits(app) {
        return vec![];
    }
    app.chat.compacting = true;
    app.chat.auto_compact = true;
    vec![Cmd::Compact(String::new())]
}

/// `clio` could not reopen the last conversation: a draft, as when there is none, with what was
/// typed meanwhile kept. With none, a message sent meanwhile starts the new one; a failure says why
/// in a note and gives the message back to the composer.
fn reopen_failed(app: &mut App, e: String, queued: Option<String>) -> Vec<Cmd> {
    let typed = std::mem::take(&mut app.chat.input);
    app.chat = Chat::draft(app.now_ms);
    app.chat.set_input(typed);
    if e == NOTHING_TO_REOPEN {
        return queued.map_or_else(Vec::new, |text| super::chat::send_text(app, text));
    }
    app.chat
        .items
        .push(super::chat::Item::Note(if e == OPEN_ELSEWHERE {
            pick(
                "tu última conversación está abierta en otra terminal: esta es una nueva",
                "your last conversation is open in another terminal: this is a new one",
            )
            .to_owned()
        } else {
            crate::tr!(
                "no se pudo reabrir la última conversación ({e}): esta es una nueva",
                "could not reopen the last conversation ({e}): this is a new one"
            )
        }));
    if let Some(text) = queued {
        app.chat.unsend(text);
    }
    vec![]
}

/// A question that comes back late never takes the place of the one on screen.
fn dropped(app: &mut App, what: &str) -> bool {
    if app.confirm.is_none() && app.prompt.is_none() {
        return false;
    }
    app.flash = Some(crate::tr!(
        "{what} llegó con otra pregunta abierta: pídelo otra vez",
        "{what} arrived while another question was open: ask again"
    ));
    true
}

/// The run on screen: the selected one on the list, or the one open in the detail.
fn looking_at(app: &App, id: &str) -> bool {
    match app.screen {
        Screen::Home => app.home.selected().is_some_and(|r| r.id == id),
        Screen::Detail => app.detail.as_ref().is_some_and(|d| d.info.id == id),
        _ => false,
    }
}

fn background(app: &mut App, bg: Bg) -> Vec<Cmd> {
    match bg {
        Bg::ClipImage(r) => {
            match r {
                Ok(image) if app.screen == Screen::Chat => super::chat::pasted_image(app, image),
                Ok(_) => {}
                Err(e) => app.flash = Some(e),
            }
            vec![]
        }
        Bg::Home(b) => {
            let (header, runs, last) = *b;
            app.home.header = Some(header);
            app.home.runs = runs;
            app.home.last_usage = last;
            let n = app.home.visible().len();
            app.home.sel = app.home.sel.min(n.saturating_sub(1));
            vec![]
        }
        Bg::Doctor(r) => {
            app.home.doctor = Some(super::home::counts(&r));
            app.doctor.set(r);
            vec![]
        }
        Bg::Checked { seq, result } => {
            if seq == app.check_seq {
                app.new_run.check = Some(result);
            }
            vec![]
        }
        Bg::Started {
            id,
            files,
            workspace,
            usage,
        } => {
            app.live.begin(id, files, workspace, usage);
            vec![]
        }
        Bg::Agent(e) => {
            app.live.on_event(&e);
            vec![]
        }
        Bg::Finished(r) => {
            app.live.finish(r.map(|b| *b));
            vec![Cmd::LoadHome]
        }
        Bg::Detail { detail, diff } => match detail {
            Ok(d) => {
                let same = app.screen == Screen::Detail
                    && app.detail.as_ref().is_some_and(|o| o.info.id == d.info.id);
                let mut d = *d;
                if same && let Some(old) = &app.detail {
                    d.keep_position(old);
                } else {
                    d.in_diff = diff && !d.rows.is_empty();
                }
                app.detail = Some(d);
                app.screen = Screen::Detail;
                vec![]
            }
            Err(e) => {
                app.notice = Some(e);
                vec![]
            }
        },
        Bg::Planned(Ok(p)) => {
            if dropped(app, &crate::tr!("el plan de {}", "the plan for {}", p.id)) {
                return vec![];
            }
            // The plan takes a while. If the person is no longer looking at that run, a dialog
            // popping up now would turn the next key they type into an answer.
            if !looking_at(app, &p.id) {
                app.flash = Some(crate::tr!(
                    "el plan de {} estaba listo, pero cambiaste de pantalla: pídelo otra vez",
                    "the plan for {} was ready, but you changed screen: ask again",
                    p.id
                ));
                return vec![];
            }
            let mut c = Confirm::new(Action::Apply, p.id, p.files, p.workspace);
            c.names = p.names;
            c.note = match p.tainted {
                Some(true) => Some(
                    pick(
                        "El agente leyó contenido de fuera: revisa el diff con cuidado.",
                        "The agent read outside content: check the diff carefully.",
                    )
                    .into(),
                ),
                None => Some(
                    pick(
                        "No hay registro de lo que leyó el agente: revisa el diff.",
                        "No record of what the agent read: check the diff.",
                    )
                    .into(),
                ),
                Some(false) => None,
            };
            app.confirm = Some(c);
            vec![]
        }
        Bg::Planned(Err(e)) => {
            app.notice = Some(e);
            vec![]
        }
        Bg::Memory(r) => {
            app.memory.loading = false;
            match r {
                Ok(d) => {
                    app.memory.error = None;
                    app.memory.data = Some(*d);
                    let n = app.memory.visible().len();
                    app.memory.sel = app.memory.sel.min(n.saturating_sub(1));
                }
                Err(e) => app.memory.error = Some(e),
            }
            vec![]
        }
        Bg::Done(Ok(msg)) => {
            app.flash = Some(msg);
            let mut cmds = vec![Cmd::LoadHome];
            if app.screen == Screen::Memory {
                cmds.push(Cmd::LoadMemory);
            }
            if let (Screen::Detail, Some(d)) = (app.screen, &app.detail) {
                cmds.push(Cmd::LoadDetail {
                    id: d.info.id.clone(),
                    diff: false,
                });
            }
            cmds
        }
        Bg::Done(Err(e)) => {
            app.notice = Some(e);
            // A worker that could not start says so here: a panel read it took is not out.
            app.panel_busy = false;
            vec![]
        }
        Bg::Sessions(rows) => {
            app.sessions.set(rows);
            vec![]
        }
        Bg::Panel(d) => {
            app.panel_data = Some(d);
            app.panel_busy = false;
            vec![]
        }
        Bg::SessionPlan(r) => {
            match r {
                // A turn, an open or an approval that started meanwhile: no delete now.
                Ok(_)
                    if dropped(app, pick("lo que se borraría", "what would be deleted"))
                        || app.busy() => {}
                Ok((file, title, what)) if app.screen == Screen::Sessions => {
                    // The title whole (the dialog wraps it), then what the drawer row shows.
                    let when = app
                        .sessions
                        .rows
                        .iter()
                        .find(|r| r.reference == file)
                        .map(|r| {
                            super::sessions::age_and_count(r, crate::cli::now_ms(), app.theme.dot())
                        })
                        .unwrap_or_default();
                    let when = if when.is_empty() {
                        String::new()
                    } else {
                        format!(" {} {when}", app.theme.dot())
                    };
                    app.confirm = Some(Confirm::new(
                        Action::DeleteSession,
                        file,
                        0,
                        format!("\"{title}\"{when}: {what}"),
                    ));
                }
                Ok(_) => {}
                Err(e) => app.flash = Some(e),
            }
            vec![]
        }
        Bg::SessionDeleted(r, rows) => {
            app.sessions.set(rows);
            app.flash = Some(match r {
                Ok(m) => {
                    app.chat.items.push(super::chat::Item::Note(m));
                    pick(
                        "sesión borrada: está en la papelera",
                        "session deleted: it is in the trash",
                    )
                    .to_owned()
                }
                Err(m) => m,
            });
            vec![]
        }
        Bg::OpenNote { seq, note } => {
            if seq == app.chat.seq {
                app.chat.items.push(super::chat::Item::Note(note));
            }
            vec![]
        }
        Bg::ChatOpened { seq, result } => {
            // An answer for a chat the person already left: the runtime has closed it.
            if seq != app.chat.seq {
                return match result {
                    Ok(info) if !info.news.is_empty() => vec![Cmd::GiveBack { news: info.news }],
                    _ => vec![],
                };
            }
            let queued = app.chat.queued.take();
            match result {
                Ok(info) => {
                    // Read from the session's file already; Pi's copy only when it could not be.
                    let history = if app.chat.from_file {
                        &[][..]
                    } else {
                        &info.history[..]
                    };
                    let told = app.elsewhere.remove(&info.id).unwrap_or_default();
                    app.chat
                        .opened(info.id, info.workspace, history, info.refresh, app.now_ms);
                    app.chat.subagents.past = info.subagents;
                    app.chat.first_day = info.first_day;
                    if info.channel.is_some() {
                        app.chat.channel = info.channel;
                    }
                    // A cap's stop kept from before: nothing starts by itself until they write.
                    app.chat.onward.capped = info.capped;
                    app.chat
                        .items
                        .extend(info.notes.into_iter().map(super::chat::Item::Note));
                    // Done by itself while another conversation was open (or while this one
                    // opened): told now, as notes; no turn starts for it.
                    app.chat
                        .items
                        .extend(told.into_iter().map(super::chat::Item::Note));
                    // What waits from before: asked about once the chat is idle, if it is time.
                    app.chat.approvals.check = true;
                    app.chat.approvals.spent = info.spent;
                    // A new session's first message: the presentation, if any, is asked in
                    // front of it (`PrePrompt`), so Clio introduces herself and answers.
                    if let Some(text) = queued {
                        let clean = rotate_clean(app);
                        if !clean.is_empty() {
                            app.chat.queued = Some(text);
                            return clean;
                        }
                        app.chat.start_turn(app.now_ms);
                        app.chat.onward = super::onward::Onward::after(&text);
                        return vec![Cmd::ChatSend { text }];
                    }
                    // Clio introduces herself: a turn with no words of the person, so nothing
                    // of hers goes into the chat.
                    if info.presentation {
                        app.chat.start_turn(app.now_ms);
                        return vec![Cmd::ChatSend {
                            text: String::new(),
                        }];
                    }
                    // A turn a restart cut: Clio goes on, as her own turn until they write
                    // (S-55, S-54). The runtime looks again before it runs (`Cmd::ChatResume`).
                    if info.resume {
                        app.chat.start_turn(app.now_ms);
                        app.chat.onward.own = true;
                        return vec![Cmd::ChatResume {
                            run: app.chat.session_id.clone(),
                        }];
                    }
                    // Reopened over the cap (away or a wake made it grow): renewed now, before the
                    // first message. Copy mode compacts at a turn's end only.
                    if app.host {
                        return over_cap(app);
                    }
                }
                Err(e) => {
                    app.chat.opening = false;
                    if app.chat.resume {
                        return reopen_failed(app, e, queued);
                    }
                    if let Some(text) = queued {
                        app.chat.unsend(text);
                        // Still a new session: Enter tries again.
                        if app.chat.file.is_none() {
                            app.chat.items.push(super::chat::Item::Error(e));
                            return vec![];
                        }
                    }
                    app.chat.failed = Some(e);
                }
            }
            vec![]
        }
        Bg::Rotated { seq, result } => {
            if seq != app.chat.seq {
                return match result {
                    Ok(info) if !info.news.is_empty() => vec![Cmd::GiveBack { news: info.news }],
                    _ => vec![],
                };
            }
            let queued = app.chat.queued.take();
            let c = &mut app.chat;
            match result {
                Ok(info) => {
                    // Everything on screen stays: the new session goes on below it.
                    c.renewed(info.id, info.workspace, info.refresh, app.now_ms);
                    // Its line goes above a message typed meanwhile, which the new session takes.
                    let at = c.items.len().saturating_sub(usize::from(queued.is_some()));
                    let notes = info.notes.into_iter().map(super::chat::Item::Note);
                    c.items.splice(at..at, notes);
                    c.approvals.check = true;
                    // What waits in one left for its marks stays there (`clio pending`).
                    (c.approvals.suspect, c.approvals.spent, c.approvals.card) =
                        (false, false, None);
                    c.rotate_due = None;
                }
                Err(e) => {
                    c.opening = false;
                    // Held back: tried again at the end of the next turn.
                    if e != NOT_NOW {
                        c.rotate_due = None;
                    }
                    // The clean one could not be: the message goes on here, nothing is said, and the
                    // next check says `spent` again.
                    let clean = std::mem::take(&mut c.approvals.spent);
                    if e != NOT_NOW && !clean {
                        c.items.push(super::chat::Item::Note(crate::tr!(
                            "no se pudo renovar la sesión ({e}): sigue la misma",
                            "could not renew the session ({e}): the same one goes on"
                        )));
                    }
                }
            }
            // A message sent meanwhile goes out now, in whichever session is open.
            queued.map_or_else(Vec::new, |text| {
                app.chat.start_turn(app.now_ms);
                app.chat.onward = super::onward::Onward::after(&text);
                vec![Cmd::ChatSend { text }]
            })
        }
        Bg::History {
            seq,
            file,
            page,
            previous,
        } => {
            if seq != app.chat.seq {
                return vec![];
            }
            let c = &mut app.chat;
            let earlier = std::mem::replace(&mut c.loading_earlier, false);
            match page {
                Ok(h) => {
                    // A page of the session this conversation went on from: a line between.
                    if c.file.as_ref().is_some_and(|f| *f != file) {
                        let hint = super::chat::Item::Note(super::chat::earlier_note().into());
                        if c.items.first() == Some(&hint) {
                            c.items.remove(0);
                        }
                        let line = super::chat::renewed_note().into();
                        c.items.insert(0, super::chat::Item::Note(line));
                    }
                    c.previous = previous;
                    c.add_page(&h.entries, h.more.then_some(h.first));
                }
                Err(e) if earlier => {
                    // Not asked again at every scroll: the conversation shows from here.
                    c.previous = None;
                    app.flash = Some(crate::tr!(
                        "no se pudieron leer los mensajes anteriores: {e}",
                        "could not read the earlier messages: {e}"
                    ));
                }
                Err(e) => c.items.push(super::chat::Item::Note(crate::tr!(
                    "no se pudo leer el archivo de la sesión ({e}): se muestra lo que Pi guarda de la conversación",
                    "the session file could not be read ({e}): showing what Pi keeps of the conversation"
                ))),
            }
            if c.title.is_empty()
                && let Some(r) = app.sessions.rows.iter().find(|r| r.reference == file)
            {
                c.title.clone_from(&r.title);
            }
            c.file = Some(file);
            vec![]
        }
        Bg::WebTaken(taken) => {
            taken.map_or_else(Vec::new, |(key, t)| super::chat::web_taken(app, key, t))
        }
        Bg::WebNew { run } => super::sessions::new_from_page(app, &run),
        Bg::WebStop => {
            if !app.chat.aborting {
                super::chat::stopping(&mut app.chat);
            }
            vec![]
        }
        Bg::WebEvent { seq, ev } => {
            if seq == app.chat.seq {
                app.chat.on_web(&ev);
            }
            vec![]
        }
        Bg::ChatEvent(e) => {
            if matches!(e, clio_brain::pi::rpc::Event::AgentStart) && !app.chat.running {
                app.chat.turn_ms = app.now_ms;
            }
            app.chat.on_event(&e);
            if let clio_brain::pi::rpc::Event::ExtensionUiRequest {
                id,
                method,
                title,
                options,
                timeout_ms,
                ..
            } = &e
            {
                return super::ask::on_request(app, id, method, title, options, *timeout_ms);
            }
            vec![]
        }
        // A check of another conversation that ended after the person opened this one: nothing
        // of it here. Its items still wait in the store and its next check offers them there.
        Bg::ChatAsks(s, _)
        | Bg::BypassKeeps(s, _)
        | Bg::BypassNote(s, _)
        | Bg::ChatSecrets(s, ..)
            if s != app.chat.session_id =>
        {
            vec![]
        }
        // What was done by itself is told there when it opens.
        Bg::Acted(s, notes) if s != app.chat.session_id => {
            app.elsewhere.entry(s).or_default().extend(notes);
            vec![]
        }
        // They come before the turn settles, so from the session open now.
        // ONE box for everything that waits and is not in a box yet.
        Bg::ChatAsks(_, asks) => {
            super::approvals::offer_box(app, asks);
            vec![]
        }
        Bg::BypassNote(_, rows) => {
            super::approvals::bypass_note(app, rows);
            vec![]
        }
        Bg::BypassKeeps(_, keeps) => {
            // What is in a box or the card already was listed with it.
            let carded = |id: &str| {
                let c = app.chat.approvals.card.as_ref();
                c.is_some_and(|c| c.id == id || c.more.iter().any(|m| m == id))
            };
            let new: Vec<_> = keeps
                .iter()
                .filter(|(id, _)| {
                    !app.asking(id)
                        && !carded(id)
                        && !app.chat.approvals.kept.iter().any(|(k, _)| k == id)
                })
                .cloned()
                .collect();
            app.chat.approvals.kept.extend(new);
            app.chat.approvals.keeps.extend(keeps);
            vec![]
        }
        Bg::ChatSecrets(session, asks, suspect) => {
            for (id, what) in asks {
                if app.asking(&id) {
                    continue;
                }
                let ask =
                    super::ask::SecretAsk::new(&id, &session, (&what.0, &what.1, &what.2), suspect);
                app.offer(super::ask::Prompt::Secret(ask));
            }
            vec![]
        }
        Bg::ChatAnswered(r, yes) => {
            app.answering = app.answering.saturating_sub(1);
            let a = &mut app.chat.approvals;
            a.waiting = a.waiting.saturating_sub(1);
            // Only something done starts a turn; a rejection or a failure rides with the next
            // message of the person.
            a.answered |= yes && r.is_ok();
            app.chat.items.push(match r {
                Ok(m) => super::chat::Item::Note(m),
                Err(e) => super::chat::Item::Error(e),
            });
            vec![]
        }
        Bg::Commands(customs, left) => {
            app.chat.customs = customs;
            if !left.is_empty() && app.chat.menu.is_some() {
                app.flash = Some(crate::tr!(
                    "comandos que quedaron fuera: {} (el nombre usa a-z, 0-9 y -, no debe chocar con uno de Clio, y el archivo es de 32 kB como mucho)",
                    "commands left out: {} (the name uses a-z, 0-9 and -, must not clash with one of Clio's, and the file is at most 32 kB)",
                    clean(&left.join(", "))
                ));
            }
            vec![]
        }
        Bg::Choices(run, r) => {
            let Some(m) = app
                .chat
                .menu
                .as_mut()
                .filter(|m| m.pick == Some((run, None)))
            else {
                return vec![];
            };
            match r {
                Ok((items, note)) => {
                    m.sel = items.iter().position(|c| c.current).unwrap_or(0);
                    m.pick = Some((run, Some(items)));
                    m.note = note;
                }
                Err(e) => {
                    m.pick = None;
                    app.flash = Some(e);
                }
            }
            vec![]
        }
        Bg::Rewound(r) => {
            let c = &mut app.chat;
            match r {
                Ok((back, said, refresh)) => {
                    if let Some((text, (file, page, previous))) = back {
                        c.items.clear();
                        c.rendered.take();
                        c.scroll.set(0);
                        c.earlier = None;
                        // The open session's file: after a renewal, not the one paged before.
                        c.file = Some(file);
                        c.previous = previous;
                        match page {
                            Ok(h) => c.add_page(&h.entries, h.more.then_some(h.first)),
                            Err(e) => c.items.push(super::chat::Item::Note(crate::tr!(
                                "no se pudo leer el archivo de la sesión ({e})",
                                "the session file could not be read ({e})"
                            ))),
                        }
                        c.set_input(text);
                        app.flash = Some(
                            pick(
                                "de vuelta a antes de ese mensaje: edítalo y pulsa Enter, o bórralo",
                                "back to before that message: edit it and press Enter, or clear it",
                            )
                            .into(),
                        );
                    }
                    if let Some(r) = refresh {
                        c.refresh(&r);
                    }
                    if !said.is_empty() {
                        c.items.push(super::chat::Item::Note(undo_note(&said)));
                        app.modal = Some(Modal::text(pick("Deshacer", "Undo"), said));
                    }
                }
                Err(e) => {
                    app.notice = Some(crate::tr!(
                        "no se pudo volver atrás: {e}",
                        "could not go back: {e}"
                    ));
                }
            }
            vec![]
        }
        Bg::Named(r) => match r {
            Ok(title) => {
                app.flash = Some(crate::tr!("título: {}", "title: {}", clean(&title)));
                app.chat.title = title;
                vec![Cmd::LoadSessions]
            }
            Err(e) => {
                app.notice = Some(e);
                vec![]
            }
        },
        Bg::Compacted(r, refresh) => {
            let c = &mut app.chat;
            c.compacting = false;
            let auto = std::mem::take(&mut c.auto_compact);
            let stopped = std::mem::take(&mut c.aborting) && auto;
            c.items.push(match r {
                Ok(m) => super::chat::Item::Note(m),
                Err(_) if stopped => super::chat::Item::Note(
                    pick(
                        "se detuvo la compactación automática",
                        "the automatic compaction was stopped",
                    )
                    .into(),
                ),
                Err(e) => super::chat::Item::Error(crate::tr!(
                    "no se pudo compactar: {e}",
                    "could not compact: {e}"
                )),
            });
            if let Some(r) = refresh {
                c.refresh(&r);
            }
            // A message sent meanwhile goes out now, after what the compaction said.
            let c = &mut app.chat;
            let Some(text) = c.queued.take() else {
                return vec![];
            };
            let mine = super::chat::Item::User(text.clone());
            if let Some(i) = c.items.iter().rposition(|i| *i == mine) {
                c.items.remove(i);
                c.items.push(mine);
                c.rendered.take();
            }
            c.start_turn(app.now_ms);
            c.approvals.auto_turns = 0;
            c.onward = super::onward::Onward::after(&text);
            vec![Cmd::ChatSend { text }]
        }
        Bg::CapSet(r) => {
            match r {
                Ok(percent) => {
                    if let Some(h) = &mut app.home.header {
                        h.context_cap_ratio = percent as f64 / 100.0;
                    }
                    app.chat.items.push(super::chat::Item::Note(crate::tr!(
                        "tope de contexto: {percent} % de la ventana; pasado él, Clio compacta entre turnos (se guarda en config.json)",
                        "context cap: {percent} % of the window; past it Clio compacts between turns (saved in config.json)"
                    )));
                }
                Err(e) => app.notice = Some(e),
            }
            vec![]
        }
        Bg::Approvals {
            session,
            waiting,
            n,
        } => {
            super::approvals::checked(app, &session, waiting, n);
            vec![]
        }
        Bg::Grant {
            session,
            ends,
            hours,
            suspect,
            spent,
            judge,
            bypass,
            bypass_default,
        } => {
            let state = (suspect, judge, bypass, bypass_default);
            super::approvals::grant_state(app, &session, ends, hours, state);
            if session == app.chat.session_id {
                app.chat.approvals.spent = spent;
            }
            vec![]
        }
        // An act approved inline, in the turn that asked for it (or one that could not be done):
        // no turn of its own; it rides with the next message. What bypass or a window answered
        // after a turn is `Bg::Acted`. The count of what waits comes with the check
        // (`Bg::Approvals`): an act approved inline was never counted.
        Bg::SharedLooked(notes) => {
            app.chat
                .items
                .extend(notes.into_iter().map(super::chat::Item::Note));
            app.chat.approvals.check = true;
            vec![]
        }
        Bg::Granted(r) => {
            app.chat.items.push(match r {
                Ok(m) => super::chat::Item::Note(m),
                Err(e) => super::chat::Item::Error(e),
            });
            vec![]
        }
        Bg::Switched(Err(e)) => {
            app.notice = Some(e);
            vec![]
        }
        Bg::Switched(Ok(m)) => {
            let host = app.host && !app.chat.session_id.is_empty();
            app.flash = Some(format!(
                "{m} {}",
                if host {
                    pick(
                        "Clio renueva la sesión en cuanto el chat quede quieto.",
                        "Clio renews the session as soon as the chat is idle.",
                    )
                } else {
                    pick(
                        "Vale desde la próxima sesión.",
                        "It applies from the next session.",
                    )
                }
            ));
            // As `Bg::Done`: the header shows the new model.
            let mut cmds = vec![Cmd::LoadHome];
            cmds.extend(renew(app, crate::cli::chat::carry::Why::Connector));
            cmds
        }
        Bg::GrantSaid(r) => {
            app.chat.approvals.check = true;
            app.chat.items.push(match r {
                Ok(m) => super::chat::Item::Note(m),
                Err(e) => super::chat::Item::Error(e),
            });
            vec![]
        }
        Bg::GrantSummary { session } => {
            if session == app.chat.session_id {
                app.chat.approvals.summary = true;
            }
            vec![]
        }
        Bg::Pending(r) => {
            match r {
                Ok((rows, cut, others)) => {
                    // The count of the status line, from what was just read.
                    app.chat.approvals.waiting = rows.len();
                    let (mut lines, picks): (Vec<String>, _) = rows.into_iter().unzip();
                    if lines.is_empty() {
                        lines.push(
                            pick(
                                "nada de esta sesión espera tu aprobación",
                                "nothing in this session waits for your approval",
                            )
                            .into(),
                        );
                    }
                    // After the picks: none of them can be picked.
                    lines.extend(cut);
                    let mut m = Modal::text(pick("Pendientes", "Pending"), lines);
                    m.picks = picks;
                    if others > 0 {
                        m.foot = Some(crate::tr!(
                            "y {others} de otras sesiones: clio pending en una terminal",
                            "and {others} from other sessions: clio pending in a terminal"
                        ));
                    }
                    app.modal = Some(m);
                }
                Err(e) => app.notice = Some(e),
            }
            vec![]
        }
        Bg::AgentUsage(line) | Bg::DayUsage(line) => {
            if let (Some(m), Some(l)) = (app.modal.as_mut(), line)
                && m.title == crate::cli::words::pick("Uso", "Usage")
            {
                // Before the register's part (after a blank line), whichever came first.
                let at = m.lines.iter().position(String::is_empty);
                let at = at.unwrap_or(m.lines.len());
                // What a plan covers is said once in the box.
                let note = usage::plan_note();
                let said = m.lines.iter().any(|x| x.contains(note));
                let new = l.lines().filter(|x| !(said && *x == note));
                m.lines.splice(at..at, new.map(str::to_owned));
            }
            vec![]
        }
        Bg::SuggestionStart(r) => {
            match r {
                // Never over what the person is typing: nothing of theirs is thrown away.
                Ok(_) if !app.chat.input.is_empty() => {
                    app.flash = Some(
                        pick(
                            "vacía primero tu línea de mensaje, luego /start otra vez",
                            "empty your message line first, then /start again",
                        )
                        .into(),
                    );
                }
                Ok((n, prompt)) => {
                    // The message line shows a few rows: the chat shows all of it (never sent).
                    app.chat.items.push(super::chat::Item::Note(crate::tr!(
                        "Sugerencia {n}, tal como se enviará:\n{prompt}",
                        "Suggestion {n}, as it will be sent:\n{prompt}"
                    )));
                    app.chat.set_input(prompt);
                    app.chat.suggestion = Some(n);
                    app.chat.items.push(super::chat::Item::Note(crate::tr!(
                        "la sugerencia {n} está en tu línea de mensaje: léela, cámbiala y envíala",
                        "suggestion {n} is in your message line: read it, change it, and send it"
                    )));
                }
                Err(e) => app.notice = Some(e),
            }
            vec![]
        }
        Bg::ChannelActed(r) => {
            let (said, go) = match r {
                Ok(x) => x,
                Err(e) => {
                    app.flash = Some(e);
                    return vec![];
                }
            };
            app.flash = Some(said);
            app.sessions.loading = true;
            let mut cmds = vec![Cmd::LoadSessions];
            if let Some(key) = go {
                cmds.extend(super::sessions::open_channel(app, &key));
            }
            cmds
        }
        Bg::Modal(r) => {
            match r {
                Ok(m) => app.modal = Some(m),
                Err(e) => app.notice = Some(e),
            }
            vec![]
        }
        // In line with the other questions: never over one already open.
        Bg::Confirm(r) => {
            match r {
                Ok(mut c) => {
                    c.session.clone_from(&app.chat.session_id);
                    app.asks.push_back(*c);
                    next_ask(app);
                }
                Err(e) => app.notice = Some(e),
            }
            vec![]
        }
        // The first day ended: its line, then the `/bypass on` box itself, as `/bypass on` gives.
        Bg::BypassOffer(Some(c)) => {
            app.chat.first_day = false;
            app.offer_queued = true;
            app.chat.items.push(super::chat::Item::Note(
                crate::cli::pending::bypass_offer_line().into(),
            ));
            background(app, Bg::Confirm(Ok(c)))
        }
        Bg::BypassOffer(None) => vec![],
        Bg::SessionUndone(r) => {
            match r {
                Ok(lines) => {
                    app.chat
                        .items
                        .push(super::chat::Item::Note(undo_note(&lines)));
                    app.modal = Some(Modal::text(pick("Deshacer", "Undo"), lines));
                }
                Err(e) => app.notice = Some(e),
            }
            vec![]
        }
        Bg::TurnWork(w) => {
            app.chat.review.work = Some(*w);
            app.chat.review.changed = true;
            vec![]
        }
        Bg::Acted(_, notes) => {
            app.chat
                .items
                .extend(notes.into_iter().map(super::chat::Item::Note));
            app.chat.approvals.acted = true;
            vec![]
        }
        Bg::Trial { session, notes } => {
            if session == app.chat.session_id {
                app.chat
                    .items
                    .extend(notes.into_iter().map(super::chat::Item::Note));
                app.chat.approvals.check = true;
            }
            vec![]
        }
        Bg::SkillNews(drafts, notes) => {
            for n in notes {
                app.chat.items.push(super::chat::Item::Note(n));
            }
            app.chat.review.skills.extend(drafts);
            vec![]
        }
        Bg::ReviewStarted { session, auto, why } => {
            super::review::started(app, &session, auto, &why);
            vec![]
        }
        Bg::ReviewSkipped { session, why } => {
            super::review::skipped(app, &session, &why);
            vec![]
        }
        Bg::Reviewed { session, result } => {
            super::review::ended(app, &session, result);
            vec![]
        }
        Bg::Onward { why, started } => {
            super::onward::started(app, why, started);
            vec![]
        }
        Bg::WakesDue(wakes) => {
            super::onward::wakes_due(app, wakes);
            vec![]
        }
        // Another conversation's count (the person went to another one meanwhile) is not this one's.
        Bg::NewsDue { run, n } => {
            if run == app.chat.session_id {
                app.chat.wakes.news = n;
            }
            vec![]
        }
        Bg::WakeFired { notes, started } => {
            super::onward::wake_fired(app, notes, started);
            vec![]
        }
        Bg::Unsent(text, e) => {
            // A turn of Clio's own has no message to give back.
            app.chat.failed = Some(if text.is_empty() {
                e
            } else {
                app.chat.unsend(text);
                crate::tr!(
                    "{e}; tu mensaje no salió: está de vuelta donde escribes",
                    "{e}; your message did not go out: it is back in the composer"
                )
            });
            vec![]
        }
        Bg::SteerBack(text, e) => {
            // After what is there: the turn's own message, given back too, may come first or later.
            let c = &mut app.chat;
            if let Some(i) = c
                .items
                .iter()
                .rposition(|i| *i == super::chat::Item::User(text.clone()))
            {
                c.items.remove(i);
                c.rendered.take();
            }
            let typed = std::mem::take(&mut c.input);
            c.set_input(if typed.is_empty() {
                text
            } else {
                format!("{typed}\n{text}")
            });
            app.flash = Some(e);
            vec![]
        }
        Bg::ChatSettled { result, refresh } => {
            app.chat.running = false;
            // A question lives inside its turn: Pi answered it by itself if the turn ended. A
            // secret request waits for its answer.
            use super::ask::Prompt;
            if matches!(app.prompt, Some(Prompt::Question(_))) {
                app.prompt = None;
            }
            app.prompts.retain(|p| matches!(p, Prompt::Secret(_)));
            next_ask(app);
            // The model can no longer be reached from this session (`local::stuck`): it is renewed
            // as at the cap, and the person's message of the turn goes again there, once.
            let stuck = app.host
                && matches!(&result, Ok(s) if s.errors.iter().any(|e| crate::cli::chat::local::stuck(e)));
            let again = (stuck && app.chat.onward.person && !app.chat.healing)
                .then(|| {
                    app.chat.items.iter().rev().find_map(|i| match i {
                        super::chat::Item::User(t) => Some(t.clone()),
                        _ => None,
                    })
                })
                .flatten();
            app.chat.healing = stuck && (app.chat.healing || again.is_some());
            if stuck {
                app.chat
                    .rotate_due
                    .get_or_insert(crate::cli::chat::carry::Why::Cap);
            }
            // Before `aborting` is cleared: an Esc arms nothing.
            match &result {
                Ok(s) => super::onward::arm(app, s),
                Err(_) => {
                    app.chat.onward.armed = None;
                }
            }
            app.chat.aborting = false;
            app.chat.stop_tools();
            match result {
                // `Bg::Unsent` already says it.
                Err(_) if app.chat.failed.is_some() => {}
                Err(e) => app.chat.items.push(super::chat::Item::Error(e)),
                Ok(summary) => {
                    // The program's bookkeeping, for `/debug` only.
                    if let Some(a) = summary.assessment.as_ref().filter(|_| app.debug) {
                        app.chat.items.push(super::chat::Item::Note(crate::tr!(
                            "pedido juzgado como {}",
                            "request judged as {}",
                            a.notice()
                        )));
                    }
                    if let Some(notice) = summary.stop_notice() {
                        app.chat.items.push(super::chat::Item::Error(notice));
                    }
                }
            }
            let refreshed = refresh.is_some();
            if let Some(r) = refresh {
                app.chat.refresh(&r);
                if r.jobs > 0 {
                    let n = r.jobs;
                    app.chat.items.push(super::chat::Item::Note(if n == 1 {
                        pick(
                            "1 comando en segundo plano sigue corriendo; todos se detienen cuando termina la sesión",
                            "1 background command is still running; all stop when the session ends",
                        )
                        .to_owned()
                    } else {
                        crate::tr!(
                            "{n} comandos en segundo plano siguen corriendo; todos se detienen cuando termina la sesión",
                            "{n} background commands are still running; all stop when the session ends"
                        )
                    }));
                }
            }
            // The list beside the chat: a new session shows up, a title changes.
            if app.pi {
                app.chat.approvals.check = true;
                let mut cmds = vec![Cmd::LoadSessions];
                if app.chat.first_day {
                    cmds.push(Cmd::BypassOffer);
                }
                // Before the compaction or the renewal: either would make the chat look busy.
                cmds.extend(super::review::turn_ended(app));
                app.chat.idle_since_ms = app.now_ms;
                // A renewal held back (`NOT_NOW`) is tried again here.
                if refreshed || app.chat.rotate_due.is_some() {
                    let renewal = over_cap(app);
                    // Sent again as if typed while the session renews: the new one takes it.
                    let rotates = renewal.iter().any(|c| matches!(c, Cmd::Rotate { .. }));
                    let again = again.filter(|_| rotates);
                    // The refused turn the page sees goes on with the message sent again; one
                    // not sent again ends there, failed (`Cmd::PageTurnEnd`).
                    if stuck && again.is_none() {
                        cmds.push(Cmd::PageTurnEnd);
                    }
                    if let Some(text) = again {
                        // Shown once, last, where it will be answered; the refusal is not shown.
                        let c = &mut app.chat;
                        let mine = super::chat::Item::User(text.clone());
                        if let Some(i) = c.items.iter().rposition(|i| *i == mine) {
                            let after = c.items.split_off(i + 1);
                            c.items.pop();
                            c.items.extend(
                                after
                                    .into_iter()
                                    .filter(|i| !matches!(i, super::chat::Item::Error(_))),
                            );
                            c.rendered.take();
                        }
                        c.items.push(mine);
                        c.queued = Some(text);
                    }
                    cmds.extend(renewal);
                }
                return cmds;
            }
            vec![]
        }
    }
}

// ---------------------------------------------------------------- drawing

/// Text that is not ours, ready to be drawn (one line).
pub fn clean(s: &str) -> String {
    sanitize::line(s)
}

pub fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// A thin labeled line: `─ title ──────────`.
pub fn section(t: Theme, title: &str, width: u16) -> Line<'static> {
    let used = text::width(title) + 3;
    let tail = t.rule().repeat(usize::from(width).saturating_sub(used));
    Line::from(vec![
        Span::styled(format!("{} ", t.rule()), t.faint()),
        Span::styled(title.to_owned(), t.bold()),
        Span::styled(format!(" {tail}"), t.faint()),
    ])
}

pub const MIN_W: u16 = 60;
pub const MIN_H: u16 = 16;

fn screen_name(app: &App) -> &'static str {
    match app.screen {
        Screen::Home => pick("inicio", "home"),
        Screen::NewRun => pick("corrida nueva", "new run"),
        Screen::Live => pick("en vivo", "live"),
        Screen::Detail => pick("detalle", "detail"),
        Screen::Doctor => "doctor",
        Screen::Help => pick("ayuda", "help"),
        Screen::Context => pick("contexto", "context"),
        Screen::Usage => pick("uso", "usage"),
        Screen::Memory => pick("memoria", "memory"),
        Screen::Sessions | Screen::Chat => "chat",
    }
}

fn folder_name(path: &str) -> String {
    let p = std::path::Path::new(path);
    p.file_name()
        .map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned())
}

/// The chat's title: the session's, as the list has it, or "new session" for a draft; in host
/// mode after its channel (`#principal · …`, S-90).
fn chat_title(app: &App) -> String {
    use crate::cli::chat::RowKind;
    let c = &app.chat;
    let entries = app.sessions.entries(app.host);
    let row = super::sessions::open_pos(app).and_then(|p| match entries.get(p) {
        Some(super::sessions::Entry::Row(i)) => app.sessions.rows.get(*i),
        _ => None,
    });
    let title = if c.is_draft() {
        Some(crate::cli::words::pick("sesión nueva", "new session").to_owned())
    } else if row.is_some_and(|r| r.kind != RowKind::Session) {
        // A channel's row is the channel itself: its name says it.
        None
    } else {
        Some(
            row.map(|r| r.title.clone())
                .filter(|t| !t.is_empty())
                .or_else(|| (!c.title.is_empty()).then(|| c.title.clone()))
                .unwrap_or_else(|| super::home::short_id(&c.session_id)),
        )
    };
    let channel = match &c.channel {
        Some((_, name)) => Some(format!("#{name}")),
        None if app.host => Some(format!("#{}", clio_toolhost::channels::MAIN)),
        None => None,
    };
    match (channel, title) {
        (Some(ch), Some(t)) if !t.starts_with('#') => format!("{ch} {} {t}", app.theme.dot()),
        (Some(ch), _) => ch,
        (None, t) => t.unwrap_or_default(),
    }
}

/// What is wrong, for the top bar: only what is wrong, and nothing about what is fine.
fn warnings(app: &App) -> Vec<String> {
    let mut v = Vec::new();
    if let Some(h) = &app.home.header {
        if h.config_error.is_some() {
            v.push(
                crate::cli::words::pick("la configuración no carga", "config does not load")
                    .to_owned(),
            );
        } else if h.key == super::home::KeyState::Missing {
            v.push(
                crate::cli::words::pick("falta la llave del modelo", "model key missing")
                    .to_owned(),
            );
        }
        if h.vault.starts_with(pick("creado", "created")) {
            v.push(crate::cli::words::pick("baúl detenido", "vault stopped").to_owned());
        }
    }
    if let Some((_, _, fail)) = app.home.doctor
        && fail > 0
    {
        v.push(crate::tr!(
            "doctor: {}",
            "doctor: {}",
            plural(
                fail,
                crate::cli::words::pick("fallo", "failure"),
                crate::cli::words::pick("fallos", "failures")
            )
        ));
    }
    if app.debug {
        v.push(crate::cli::words::pick("depuración", "debug").to_owned());
    }
    v
}

/// `clio · title` on the left; on the right what is wrong, in the warning color, and the model.
fn draw_top(f: &mut Frame, area: Rect, app: &App) {
    let t = app.theme;
    let w = usize::from(area.width);
    let pi_chat = app.pi && matches!(app.screen, Screen::Chat | Screen::Sessions);
    let title = if pi_chat {
        chat_title(app)
    } else {
        let folder = match app.screen {
            Screen::Live if !app.live.workspace.is_empty() => {
                Some(folder_name(&app.live.workspace))
            }
            Screen::Detail => app.detail.as_ref().map(|d| folder_name(&d.info.workspace)),
            Screen::Home | Screen::NewRun | Screen::Live => Some(folder_name(&app.cwd)),
            _ => None,
        };
        match folder {
            Some(f) => format!("{} {} {f}", screen_name(app), t.dot()),
            None => screen_name(app).to_owned(),
        }
    };
    let sep = format!(" {} ", t.dot());
    let warns = warnings(app).join(&sep);
    // With Pi, how hard the model thinks too: `claude-sonnet-5-5 · medium`.
    let model = app
        .home
        .header
        .as_ref()
        .filter(|h| h.config_error.is_none())
        .map_or_else(String::new, |h| {
            match super::commands::level_of(&h.thinking) {
                Some(level) if app.pi => format!("{} {} {level}", clean(&h.model), t.dot()),
                _ => clean(&h.model),
            }
        });
    let lead = 1 + 4 + text::width(&sep);
    // The model gives way to what is wrong, and that is cut before it pushes "clio" out.
    let both = text::width(&warns) + 3 + text::width(&model);
    let mut right: Vec<Span> = Vec::new();
    if warns.is_empty() || both + 5 <= w {
        if !warns.is_empty() {
            right.push(Span::styled(warns, t.warn()));
            right.push(Span::raw("   "));
        }
        right.push(Span::styled(model, t.dim()));
    } else {
        right.push(Span::styled(
            text::fit(&warns, w.saturating_sub(6), t.ellipsis()),
            t.warn(),
        ));
    }
    let right_w: usize = right.iter().map(|s| text::width(&s.content)).sum();
    // The title gives way to the right side.
    let room = w.saturating_sub(lead + right_w + 3);
    let title = if room >= 6 {
        text::fit(&clean(&title), room, t.ellipsis())
    } else {
        String::new()
    };
    let mut left = vec![Span::raw(" "), Span::styled("clio", t.accent())];
    if !title.is_empty() {
        left.push(Span::styled(sep, t.dim()));
        left.push(Span::styled(title, t.dim()));
    }
    let left_w: usize = left.iter().map(|s| text::width(&s.content)).sum();
    if left_w + right_w < w {
        left.push(Span::raw(" ".repeat(w - left_w - right_w - 1)));
        left.extend(right);
    }
    f.render_widget(Paragraph::new(Line::from(left)), area);
}

/// One footer line: the keys of this screen on the left (at most `max_hints`, the help one
/// always) and on the right the first of `rights` that leaves room for them (or the last one).
pub fn footer(
    f: &mut Frame,
    area: Rect,
    app: &App,
    max_hints: usize,
    rights: Vec<Vec<Span<'static>>>,
) {
    let t = app.theme;
    let sep = format!(" {} ", t.dot());
    let width = |h: &keys::Bind| text::width(h.shown) + 1 + text::width(h.said());
    // The keys to leave and to get help are always shown, last; the others give way to them.
    let (pinned, rest): (Vec<&keys::Bind>, Vec<&keys::Bind>) = keys::hints(app.ctx())
        .into_iter()
        .partition(|h| matches!(h.act, Act::Help | Act::Quit));
    let rest = &rest[..rest.len().min(max_hints.saturating_sub(pinned.len()))];
    let sep_w = text::width(&sep);
    let all: usize = rest.iter().chain(&pinned).map(|h| width(h) + sep_w).sum();
    let span_w = |v: &[Span]| v.iter().map(|s| text::width(&s.content)).sum::<usize>();
    let n = rights.len();
    let right = rights
        .into_iter()
        .enumerate()
        .find(|(i, r)| all + span_w(r) + 2 <= usize::from(area.width) + sep_w || i + 1 == n)
        .map(|(_, r)| r)
        .unwrap_or_default();
    let right_w = span_w(&right);
    let room = usize::from(area.width).saturating_sub(right_w + 2);
    let mut used = 0;
    let mut kept: Vec<&keys::Bind> = Vec::new();
    for h in pinned.iter().rev() {
        let need = width(h) + sep_w;
        if used + need > room + sep_w {
            break;
        }
        used += need;
        kept.insert(0, *h);
    }
    let mut shown: Vec<&keys::Bind> = Vec::new();
    for h in rest {
        let need = width(h) + sep_w;
        if used + need > room + sep_w {
            break;
        }
        used += need;
        shown.push(h);
    }
    shown.extend(kept);
    let mut spans: Vec<Span> = Vec::new();
    for (i, h) in shown.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(sep.clone(), t.dim()));
        }
        spans.push(Span::styled(h.shown, t.key()));
        spans.push(Span::styled(format!(" {}", h.said()), t.dim()));
    }
    let left_w: usize = spans.iter().map(|s| text::width(&s.content)).sum();
    spans.push(Span::raw(
        " ".repeat(usize::from(area.width).saturating_sub(left_w + right_w)),
    ));
    spans.extend(right);
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The use of the run on screen (or the chat's), at most `w` columns.
fn usage_line(app: &App, w: usize) -> Vec<Span<'static>> {
    let t = app.theme;
    let line = match app.run_data() {
        Some((snap, _)) => status::line(t, &snap, w),
        None if matches!(app.screen, Screen::NewRun | Screen::Doctor) => Line::default(),
        None => Line::from(Span::styled(pick("aún sin uso", "no usage yet"), t.dim())),
    };
    line.spans
}

pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    if area.width < MIN_W || area.height < MIN_H {
        f.render_widget(
            Paragraph::new(crate::tr!(
                "Terminal muy pequeña: necesita al menos {MIN_W}x{MIN_H} y esta es de {}x{}. Agrándala.",
                "Terminal too small: it needs at least {MIN_W}x{MIN_H} and this one is {}x{}. Make it larger.",
                area.width, area.height
            ))
            .wrap(Wrap { trim: true }),
            area,
        );
        return;
    }
    let t = app.theme;
    let [top, rule, rest] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
    ])
    .areas(area);
    draw_top(f, top, app);
    f.render_widget(
        Paragraph::new(Span::styled(
            t.rule().repeat(usize::from(rule.width)),
            t.faint(),
        )),
        rule,
    );
    if app.pi && matches!(app.screen, Screen::Sessions | Screen::Chat) {
        super::chat::draw_screen(f, rest, app);
    } else {
        let [_, body, flash, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(rest);
        // One column of air on each side.
        let body = Rect::new(
            body.x + 1,
            body.y,
            body.width.saturating_sub(2),
            body.height,
        );
        match app.screen {
            Screen::Home => super::home::draw(f, body, app),
            Screen::NewRun => super::new_run::draw(f, body, app),
            Screen::Live => super::live::draw(f, body, app),
            Screen::Detail => super::detail::draw(f, body, app),
            Screen::Doctor => super::doctor::draw(f, body, app),
            Screen::Context => meter::draw_context(f, body, app),
            Screen::Usage => meter::draw_usage(f, body, app),
            Screen::Memory => super::memory::draw(f, body, app),
            Screen::Sessions | Screen::Chat => {}
            Screen::Help => meter::draw_help(f, body, app),
        }
        if let Some(msg) = &app.flash {
            f.render_widget(
                Paragraph::new(Span::styled(format!(" {}", clean(msg)), t.accent_line())),
                flash,
            );
        }
        let foot = Rect::new(foot.x + 1, foot.y, foot.width.saturating_sub(2), 1);
        // The help opened from the chat shows the chat's use.
        let right = if app.pi
            && matches!(app.before_help, Screen::Chat | Screen::Sessions)
            && app.screen == Screen::Help
        {
            super::chat::meter(app)
        } else {
            let w = usize::from(foot.width);
            vec![
                usage_line(app, w * 3 / 5),
                usage_line(app, w / 2),
                usage_line(app, w * 2 / 5),
                usage_line(app, 0),
            ]
        };
        footer(f, foot, app, 6, right);
    }
    if let Some(m) = &app.modal {
        // Under the top bar and its rule, which always stay.
        super::commands::draw_modal(f, rest, app, m);
    }
    if let Some(c) = &app.confirm {
        if !c.action.timed() {
            confirm_dialog(f, area, app, c);
        } else if !(app.pi && matches!(app.screen, Screen::Sessions | Screen::Chat)) {
            // The chat draws it where its composer is; any other screen, at its foot.
            let h = super::approvals::question_height(app, c, rest.width).min(rest.height);
            let at = Rect::new(rest.x, rest.bottom() - h, rest.width, h);
            f.render_widget(Clear, at);
            super::approvals::draw_question(f, at, app, c);
        }
    } else if let Some(p) = &app.prompt {
        // Under the top bar and its rule, like the boxes of the commands.
        match p {
            super::ask::Prompt::Question(q) => super::ask::draw(f, rest, app, q),
            super::ask::Prompt::Secret(s) => super::ask::draw_secret(f, rest, app, s),
        }
    } else if let Some(n) = &app.notice {
        let lines: Vec<Line> = sanitize::multiline(n)
            .lines()
            .map(|l| Line::from(l.to_owned()))
            .collect();
        let hint = Line::from(Span::styled(
            crate::cli::words::pick("cualquier tecla cierra", "any key closes"),
            t.dim(),
        ));
        dialog(
            f,
            area,
            t,
            crate::cli::words::pick(" Aviso ", " Notice "),
            lines,
            hint,
            t.fail(),
        );
    }
}

fn confirm_dialog(f: &mut Frame, area: Rect, app: &App, c: &Confirm) {
    let t = app.theme;
    let verb = match c.action {
        Action::Apply => crate::tr!("Aplicar {} archivo(s) en", "Apply {} file(s) in", c.files),
        Action::Undo => crate::tr!(
            "Deshacer lo aplicado ({} archivo(s)) en",
            "Undo what was applied ({} file(s)) in",
            c.files
        ),
        Action::Promote => crate::tr!(
            "Aprobar la memoria m{} (queda activa y se recordará)",
            "Approve memory m{} (it becomes active and will be remembered)",
            c.id
        ),
        Action::Archive => crate::tr!(
            "Archivar la memoria m{} (ya no se recordará)",
            "Archive memory m{} (it will no longer be remembered)",
            c.id
        ),
        Action::DeleteSession => {
            crate::cli::words::pick("¿Borrar la sesión? Todo va a la papelera durante 30 días, y `clio sessions restore` la devuelve entera:", "Delete the session? All of it goes to the trash for 30 days, and `clio sessions restore` brings it back whole:").to_owned()
        }
        Action::UndoSession => {
            crate::cli::words::pick("Deshacer los cambios de archivos de esta sesión en", "Undo this session's file changes in").to_owned()
        }
        Action::RemoveSkill => crate::tr!(
            "¿Quitar la skill «{}»? Pi deja de cargarla desde el próximo mensaje; sus versiones se guardan.",
            "Remove the skill «{}»? Pi stops loading it from the next message; its versions are kept.",
            clean(&c.id)
        ),
        Action::RemoveService => crate::tr!(
            "¿Quitar el servicio «{}»? Deja de correr; sus versiones se guardan.",
            "Remove the service «{}»? It stops running; its versions are kept.",
            clean(&c.id)
        ),
        Action::RemoveMcp => crate::tr!(
            "¿Quitar el servidor MCP «{}»? Sus archivos, datos y registro van a removed/.",
            "Remove the MCP server «{}»? Its files, data and record go to removed/.",
            clean(&c.id)
        ),
        // Asked under the chat (`approvals::draw_question`), never here.
        Action::Approve | Action::ConfirmMcp | Action::Bypass => String::new(),
    };
    let mut lines = vec![Line::from(Span::styled(verb, t.bold())), Line::from("")];
    lines.push(Line::from(clean(&c.workspace)));
    for n in c.names.iter().take(CONFIRM_FILES) {
        lines.push(Line::from(format!("  {}", clean(n))));
    }
    if c.names.len() > CONFIRM_FILES {
        lines.push(Line::from(Span::styled(
            crate::tr!(
                "  … y {} más",
                "  … and {} more",
                c.names.len() - CONFIRM_FILES
            ),
            t.dim(),
        )));
    }
    if let Some(n) = &c.note {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(clean(n), t.warn())));
    }
    let d = format!("   {}   ", t.dot());
    let hint = Line::from(vec![
        Span::styled("y", t.key()),
        Span::styled(
            crate::cli::words::pick(" sí, sigue", " yes, go on"),
            t.dim(),
        ),
        Span::styled(d, t.dim()),
        Span::styled(
            crate::cli::words::pick("cualquier otra tecla", "any other key"),
            t.key(),
        ),
        Span::styled(crate::cli::words::pick(" cancela", " cancels"), t.dim()),
    ]);
    let border = if c.action == Action::DeleteSession {
        t.warn()
    } else {
        t.accent_line()
    };
    let title = crate::cli::words::pick(" Confirmar ", " Confirm ");
    dialog(f, area, t, title, lines, hint, border);
}

/// A centered box over the screen: a question or a message that needs a key. The text is wrapped
/// to the box, with a column and a row of air inside the border, and the keys on the last row.
fn dialog(
    f: &mut Frame,
    area: Rect,
    t: Theme,
    title: &str,
    lines: Vec<Line<'static>>,
    hint: Line<'static>,
    border: ratatui::style::Style,
) {
    let inner = dialog_inner(area);
    let mut rows: Vec<Line> = Vec::new();
    for l in lines.into_iter().chain([Line::from(""), hint]) {
        rows.extend(wrap_line(l, inner));
    }
    dialog_box(f, area, t, title, rows, border);
}

/// The columns of text inside a dialog on `area`.
pub(super) fn dialog_inner(area: Rect) -> usize {
    usize::from(area.width.saturating_sub(6).min(72).saturating_sub(6)).max(1)
}

/// One line wrapped to `w` columns, its styles kept.
pub(super) fn wrap_line(l: Line<'static>, w: usize) -> Vec<Line<'static>> {
    let segs: Vec<(String, ratatui::style::Style)> = l
        .spans
        .into_iter()
        .map(|s| (s.content.into_owned(), s.style))
        .collect();
    let none = (Vec::new(), 0);
    super::markdown::wrap_spans(&segs, w, none.clone(), none)
}

/// Draws rows already wrapped to `dialog_inner` in a centered box, a row of air above and below
/// when the terminal has the rows for it. Returns where the first row went (x, y, width).
pub(super) fn dialog_box(
    f: &mut Frame,
    area: Rect,
    t: Theme,
    title: &str,
    mut rows: Vec<Line<'static>>,
    border: ratatui::style::Style,
) -> Rect {
    let w = area.width.saturating_sub(6).min(72);
    let air = area.height >= 24;
    if air {
        rows.insert(0, Line::from(""));
        rows.push(Line::from(""));
    }
    let h = (u16::try_from(rows.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2))
    .min(area.height);
    let r = centered(area, w, h);
    // A column of space around it, so the text under it does not touch its border.
    f.render_widget(
        Clear,
        Rect::new(r.x.saturating_sub(1), r.y, r.width + 2, r.height).intersection(area),
    );
    f.render_widget(Clear, r);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_set(t.border())
        .border_style(border)
        .padding(Padding::horizontal(2))
        .title(Span::styled(title.to_owned(), t.bold()));
    f.render_widget(Paragraph::new(rows).block(block), r);
    Rect::new(
        r.x + 3,
        r.y + 1 + u16::from(air),
        r.width.saturating_sub(6),
        r.height.saturating_sub(2 + 2 * u16::from(air)),
    )
}

/// Counts by label, for the home header and the live panel.
pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
