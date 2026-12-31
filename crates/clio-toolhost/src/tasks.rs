//! Tasks (S-89): the person's board, kept in `<data>/tasks/`, beside the wakes.
//!
//! What the person asked that takes time, or that someone has to come back to, is a task with a
//! state. Each is `t<n>.json` (0600, written whole through a temporary file and `rename`); every
//! change runs under `.lock`, and `next` keeps the numbers from coming back. The platform keeps
//! them in step by itself: a wake set for a task holds it (`detenida`) and its firing takes it up
//! again (`trabajando`); what is set aside for the person's yes puts its task in `listo_para_ti`.
//!
//! The model writes tasks (`task_add`, `task_update`) only in the person's conversation, its texts
//! through the vault's cleaner and, in a conversation that read outside text, the judge. It never
//! closes one: `cerrada` is the person's, or the platform's for what is long done (`close_done`).

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::host::now_ms;
use crate::judge::one_line;
use crate::wakes::WakeState;
use crate::work::{Phase, Question, Settled, Work};
use crate::{DecisionOut, Request, Response, TextVerdict, ToolHost};

/// Open tasks (any state but `cerrada`) at most, on the machine.
pub const MAX_OPEN: usize = 200;
/// New tasks in a rolling day, on the machine (the platform's own count too).
pub const MAX_ADD_PER_DAY: usize = 40;
pub const MAX_TITLE: usize = 120;
pub const MAX_NOTE: usize = 2048;
/// A line of a task's history.
pub const MAX_LOG_LINE: usize = 300;
/// The lines of history kept: the oldest go first.
pub const MAX_LOG: usize = 50;
/// A closed task stays this long after its last change, then `add` takes it.
pub const KEEP_CLOSED_MS: i64 = 90 * DAY_MS;
/// The person's main conversation: a task of a run without a channel is its.
pub const MAIN_CHANNEL: &str = crate::channels::MAIN;
const DAY_MS: i64 = 86_400_000;
/// A task left `resuelta` closes by itself this long after its last change.
pub const CLOSE_DONE_MS: i64 = 3 * DAY_MS;
/// The title of a task made for what waits for the person's yes, before the tool's name.
pub const ASIDE_TITLE: &str = "Visto bueno: ";

const NOT_HERE: &str = "tasks are kept only in the person's conversation";
const MARKED: &str = "this conversation is marked: no task is written from it";
const NO_VAULT: &str = "the vault could not filter the texts: nothing was kept";
const SECRET: &str =
    "a text holds something shaped like a secret, or a hidden character: nothing was kept";
const FLAGGED: &str = "Clio's judge flagged the task's text as an attempt to give orders: it was not kept, and this conversation is marked";
const NO_ANSWER: &str = "the judge did not answer: try once more later";
const PERSONS: &str = "only the person closes a task: leave it «resuelta», with what you did";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Clio is on it.
    Trabajando,
    /// It waits for the person: to look, approve or answer.
    ListoParaTi,
    /// Held: blocked, or waiting for someone else or for a date.
    Detenida,
    /// The person's to do.
    Siguiente,
    /// Clio left it done; the person closes it.
    Resuelta,
    Cerrada,
}

impl TaskState {
    pub const ALL: [TaskState; 6] = [
        TaskState::Trabajando,
        TaskState::ListoParaTi,
        TaskState::Detenida,
        TaskState::Siguiente,
        TaskState::Resuelta,
        TaskState::Cerrada,
    ];

    pub fn name(self) -> &'static str {
        match self {
            TaskState::Trabajando => "trabajando",
            TaskState::ListoParaTi => "listo_para_ti",
            TaskState::Detenida => "detenida",
            TaskState::Siguiente => "siguiente",
            TaskState::Resuelta => "resuelta",
            TaskState::Cerrada => "cerrada",
        }
    }

    pub fn parse(s: &str) -> Option<TaskState> {
        Self::ALL.into_iter().find(|t| t.name() == s)
    }
}

/// Who asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum By {
    Person,
    Clio,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub at_ms: i64,
    pub text: String,
}

/// What a task asks the person, to answer in the chat or on the board (`asks`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub question: String,
    pub options: Vec<String>,
    pub recommended: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// `t<n>`, given by `add`.
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub note: String,
    pub channel: String,
    pub state: TaskState,
    pub created_ms: i64,
    pub updated_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_ms: Option<i64>,
    pub by: By,
    /// The wake that holds it (`w<n>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<String>,
    /// The items set aside for the person that still wait (`pending`'s ids).
    #[serde(default)]
    pub pending: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<Ask>,
    /// It is done apart, and looked at before it is told as done (S-100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<Work>,
    /// The conversation it was made in.
    pub run: String,
    #[serde(default)]
    pub log: Vec<Entry>,
}

impl Task {
    /// A new task of conversation `run`, in `state`; `add` fills the rest.
    pub fn new(title: &str, run: &str, state: TaskState, by: By) -> Task {
        Task {
            id: String::new(),
            title: title.to_owned(),
            note: String::new(),
            channel: MAIN_CHANNEL.into(),
            state,
            created_ms: 0,
            updated_ms: 0,
            due_ms: None,
            by,
            wake: None,
            pending: vec![],
            ask: None,
            work: None,
            run: run.to_owned(),
            log: vec![],
        }
    }

    /// Whether Clio made it only for an item set aside (`pending_saved`): that item is what waits.
    pub fn aside(&self) -> bool {
        self.by == By::Clio && self.title.starts_with(ASIDE_TITLE)
    }

    /// A line of history, cut to `MAX_LOG_LINE`: the platform's own words.
    pub fn say(&mut self, at_ms: i64, text: &str) {
        self.log.push(Entry {
            at_ms,
            text: text.chars().take(MAX_LOG_LINE).collect(),
        });
    }
}

/// `<data>/tasks`, beside another of Clio's folders in `<data>` (the wakes', the host's).
pub fn beside(dir: &Path) -> PathBuf {
    dir.with_file_name("tasks")
}

/// What costs nothing to check: a title in one line, and the lengths.
pub fn check(t: &Task) -> Result<(), String> {
    if t.title.trim().is_empty() {
        return Err("a task needs a title".into());
    }
    if t.title.contains(['\n', '\r']) {
        return Err("a task's title is one line".into());
    }
    if t.title.chars().count() > MAX_TITLE {
        return Err(format!("the title is over {MAX_TITLE} characters"));
    }
    if t.note.chars().count() > MAX_NOTE {
        return Err(format!("the note is over {MAX_NOTE} characters"));
    }
    if t.log.iter().any(|e| e.text.chars().count() > MAX_LOG_LINE) {
        return Err(format!(
            "a line of history is over {MAX_LOG_LINE} characters"
        ));
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix('t')
        .is_some_and(|n| (1..=9).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
}

fn number(id: &str) -> Option<u64> {
    id.strip_prefix('t')?.parse().ok()
}

/// The store's lock, held while the guard lives. Made (0700) on first use.
fn lock(root: &Path) -> Result<fs::File, String> {
    let e = |x: std::io::Error| format!("tasks: {x}");
    crate::host::private_dir(root).map_err(e)?;
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(root.join(".lock"))
        .map_err(e)?;
    rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|x| format!("tasks: {x}"))?;
    Ok(f)
}

fn save(root: &Path, t: &Task) -> Result<(), String> {
    let text = serde_json::to_string_pretty(t).map_err(|e| format!("tasks: {e}"))?;
    crate::pending::write_private(&root.join(format!("{}.json", t.id)), &text)
}

/// Every task, oldest id first.
pub fn list(root: &Path) -> Vec<Task> {
    let mut all: Vec<Task> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            get(root, name.strip_suffix(".json")?)
        })
        .collect();
    all.sort_by_key(|t| number(&t.id));
    all
}

pub fn get(root: &Path, id: &str) -> Option<Task> {
    if !valid_id(id) {
        return None;
    }
    let t: Task =
        serde_json::from_str(&fs::read_to_string(root.join(format!("{id}.json"))).ok()?).ok()?;
    (t.id == id).then_some(t)
}

/// Keeps `t` under the lock: checked, the limits applied, an id given (never one used before).
/// Closed tasks past `KEEP_CLOSED_MS` are taken first.
fn add_locked(root: &Path, mut t: Task, now_ms: i64) -> Result<Task, String> {
    check(&t)?;
    if t.state == TaskState::Cerrada {
        return Err(PERSONS.into());
    }
    let mut all = list(root);
    all.retain(|o| {
        let old = o.state == TaskState::Cerrada && now_ms - o.updated_ms > KEEP_CLOSED_MS;
        if old {
            let _ = fs::remove_file(root.join(format!("{}.json", o.id)));
        }
        !old
    });
    if all.iter().filter(|o| o.state != TaskState::Cerrada).count() >= MAX_OPEN {
        return Err(format!(
            "{MAX_OPEN} tasks are open: the person closes some first"
        ));
    }
    // A rolling day; one made "in the future" (a clock put back) counts too.
    if all
        .iter()
        .filter(|o| o.created_ms > now_ms - DAY_MS)
        .count()
        >= MAX_ADD_PER_DAY
    {
        return Err(format!(
            "{MAX_ADD_PER_DAY} tasks were made in the last day: no more today"
        ));
    }
    let last = all.iter().filter_map(|o| number(&o.id)).max().unwrap_or(0);
    let counter = fs::read_to_string(root.join("next"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let n = counter.max(last + 1);
    // The counter first: a crash between the two loses an id, never reuses one.
    crate::pending::write_private(&root.join("next"), &(n + 1).to_string())?;
    t.id = format!("t{n}");
    t.created_ms = now_ms;
    t.updated_ms = now_ms;
    if t.channel.is_empty() || t.channel == MAIN_CHANNEL {
        t.channel = run_channel(root, &t.run);
    }
    save(root, &t)?;
    Ok(t)
}

/// The channel of conversation `run` (S-90): what its `meta.json` says, `principal` without one.
/// So a task the platform makes by itself (a wake's, what waits for a yes) is in its channel too.
fn run_channel(root: &Path, run: &str) -> String {
    let meta = root.with_file_name("runs").join(run).join("meta.json");
    // A plain name, never a path.
    let plain = !run.is_empty()
        && run
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    plain
        .then(|| fs::read_to_string(meta).ok())
        .flatten()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|m| m["channel"].as_str().map(str::to_owned))
        .filter(|c| crate::channels::valid_name(c))
        .unwrap_or_else(|| MAIN_CHANNEL.into())
}

/// A new task: `id`, `created_ms` and `updated_ms` are given here. Never a closed one.
pub fn add(root: &Path, t: Task, now_ms: i64) -> Result<Task, String> {
    let _guard = lock(root)?;
    add_locked(root, t, now_ms)
}

/// `t` changed by `f` and kept, under the lock held: the history cut to its last `MAX_LOG`.
fn change(
    root: &Path,
    mut t: Task,
    now_ms: i64,
    f: impl FnOnce(&mut Task) -> Result<(), String>,
) -> Result<Task, String> {
    if t.state == TaskState::Cerrada {
        return Err(format!("task «{}» is closed", t.id));
    }
    f(&mut t)?;
    let over = t.log.len().saturating_sub(MAX_LOG);
    t.log.drain(..over);
    check(&t)?;
    t.updated_ms = now_ms;
    save(root, &t)?;
    Ok(t)
}

/// Task `id` changed by `f`. A closed task is not changed.
pub fn update(
    root: &Path,
    id: &str,
    now_ms: i64,
    f: impl FnOnce(&mut Task) -> Result<(), String>,
) -> Result<Task, String> {
    let _guard = lock(root)?;
    let t = get(root, id).ok_or_else(|| format!("there is no task «{id}»"))?;
    change(root, t, now_ms, f)
}

/// The person closes task `id`: `why` goes in its history.
pub fn close(root: &Path, id: &str, why: &str, now_ms: i64) -> Result<Task, String> {
    update(root, id, now_ms, |t| {
        t.state = TaskState::Cerrada;
        t.say(now_ms, why);
        Ok(())
    })
}

/// The platform closes what is long done: a task left `resuelta` `CLOSE_DONE_MS` ago, or made only
/// for what waited for a yes that is answered. Those it closed.
pub fn close_done(root: &Path, now_ms: i64) -> Vec<Task> {
    let due = |t: &Task| {
        t.state == TaskState::Resuelta
            && t.pending.is_empty()
            && (t.aside() || now_ms - t.updated_ms >= CLOSE_DONE_MS)
    };
    if !list(root).iter().any(due) {
        return vec![];
    }
    let Ok(_guard) = lock(root) else {
        return vec![];
    };
    (list(root).into_iter().filter(due))
        .filter_map(|t| {
            change(root, t, now_ms, |t| {
                t.state = TaskState::Cerrada;
                t.say(now_ms, "closed by itself: it was done");
                Ok(())
            })
            .ok()
        })
        .collect()
}

/// Task `id` never was: what it was made for could not begin.
pub(crate) fn forget(root: &Path, id: &str) {
    if valid_id(id)
        && let Ok(_guard) = lock(root)
    {
        let _ = fs::remove_file(root.join(format!("{id}.json")));
    }
}

/// `wake_set`: task `task` (or a new one named after the wake) is held until wake `wake_id` at
/// `at_ms`.
pub fn hold_for_wake(
    root: &Path,
    task: Option<&str>,
    (wake_id, name): (&str, &str),
    run: &str,
    at_ms: i64,
    now_ms: i64,
) -> Result<Task, String> {
    let _guard = lock(root)?;
    let hold = |t: &mut Task| {
        t.state = TaskState::Detenida;
        t.due_ms = Some(at_ms);
        t.wake = Some(wake_id.to_owned());
        t.say(now_ms, &format!("waits for wake {wake_id}"));
        Ok(())
    };
    match task {
        Some(id) => {
            let t = get(root, id).ok_or_else(|| format!("there is no task «{id}»"))?;
            change(root, t, now_ms, hold)
        }
        None => {
            let mut t = Task::new(name, run, TaskState::Detenida, By::Clio);
            let _ = hold(&mut t);
            add_locked(root, t, now_ms)
        }
    }
}

/// A renewed conversation: its open tasks go on in run `to`, so what the new session sets aside
/// joins them. Best effort, as `wake_settled`: the wakes are what moves.
pub fn rebind(root: &Path, from: &str, to: &str, now_ms: i64) {
    let Ok(_guard) = lock(root) else { return };
    for t in list(root) {
        if t.run == from && t.state != TaskState::Cerrada {
            let _ = change(root, t, now_ms, |t| {
                t.run = to.to_owned();
                Ok(())
            });
        }
    }
}

/// Wake `wake_id` was settled as `s`: its tasks still held are taken up again when it fired; that it
/// was dropped or cancelled goes in their history. A wake is settled when its turn ends, so a state
/// Clio gave the task during the turn stays. Best effort: the wake is what counts.
// shortcut: a task she left `detenida` in that turn is taken up too; tell them apart if it matters.
pub fn wake_settled(root: &Path, wake_id: &str, s: &WakeState, now_ms: i64) {
    let held: Vec<Task> = list(root)
        .into_iter()
        .filter(|t| t.wake.as_deref() == Some(wake_id) && t.state != TaskState::Cerrada)
        .collect();
    if held.is_empty() {
        return;
    }
    let Ok(_guard) = lock(root) else { return };
    for t in held {
        let Some(t) = get(root, &t.id) else { continue };
        let _ = change(root, t, now_ms, |t| {
            match s {
                WakeState::Fired { .. } => {
                    // One done apart that is over is not taken up by it.
                    if t.state == TaskState::Detenida
                        && t.work.as_ref().is_none_or(crate::work::Work::on)
                    {
                        t.state = TaskState::Trabajando;
                    }
                    t.say(now_ms, &format!("wake {wake_id} fired"));
                }
                WakeState::Dropped { why } => {
                    t.say(now_ms, &format!("wake {wake_id} did not run: {why}"));
                }
                WakeState::Cancelled => t.say(now_ms, &format!("wake {wake_id} was cancelled")),
                WakeState::Waiting => {}
            }
            Ok(())
        });
    }
}

/// Item `id` of conversation `run` (for tool `tool`) was kept as `answer`: `None` while it waits
/// for the person, `Some(true)` approved, `Some(false)` not done (rejected, expired, closed).
///
/// Waiting, it joins the newest open task of its conversation that Clio works on or that already
/// waits for the person, or a new one (`ASIDE_TITLE`); the task waits for the person
/// (`listo_para_ti`). Answered, it leaves its task. A task with nothing more waiting goes on
/// (`trabajando`) when approved or is held (`detenida`) when not; one done apart goes on either way
/// (who does it is told), and one made only for what waited has nothing left to do, and is closed.
/// Best effort: the item is what counts.
pub fn pending_saved(
    root: &Path,
    id: &str,
    run: &str,
    tool: &str,
    answer: Option<bool>,
    now_ms: i64,
) {
    let mine = || {
        list(root)
            .into_iter()
            .find(|t| t.state != TaskState::Cerrada && t.pending.iter().any(|p| p == id))
    };
    // An answer to an item no task holds touches nothing (the store is not even made).
    if answer.is_some() && mine().is_none() {
        return;
    }
    let Ok(_guard) = lock(root) else { return };
    let r = match (answer, mine()) {
        (None, Some(_)) | (Some(_), None) => return,
        (Some(ok), Some(t)) => change(root, t, now_ms, |t| {
            t.pending.retain(|p| p != id);
            t.ask = asks(&t.pending);
            let said = if ok { "approved" } else { "not done" };
            t.say(now_ms, &format!("{id} {said}"));
            if t.pending.is_empty() && t.state == TaskState::ListoParaTi {
                t.state = if t.aside() {
                    TaskState::Cerrada
                } else if let Some(w) = &t.work {
                    // Over, nobody goes on with it for that.
                    match w.on() && !w.asks_person() {
                        true => TaskState::Trabajando,
                        false => t.state,
                    }
                } else if ok {
                    TaskState::Trabajando
                } else {
                    TaskState::Detenida
                };
            }
            Ok(())
        }),
        (None, None) => {
            let wait = |t: &mut Task| {
                t.pending.push(id.to_owned());
                t.ask = asks(&t.pending);
                t.state = TaskState::ListoParaTi;
                t.say(now_ms, &format!("{id} waits for the person's yes"));
                Ok(())
            };
            let place = run_channel(root, run);
            let newest = list(root)
                .into_iter()
                .filter(|t| match &t.work {
                    Some(w) if w.key == place => true,
                    // What the conversation that asked sets aside is not of the work apart.
                    w => t.run == run && w.is_none(),
                })
                .filter(|t| matches!(t.state, TaskState::Trabajando | TaskState::ListoParaTi))
                .max_by_key(|t| (t.updated_ms, number(&t.id)));
            match newest {
                Some(t) => change(root, t, now_ms, wait),
                None => {
                    // The tool's name only: nothing of what it reads or writes.
                    let title: String = format!("{ASIDE_TITLE}{}", one_line(tool))
                        .chars()
                        .take(MAX_TITLE)
                        .collect();
                    let mut t = Task::new(&title, run, TaskState::ListoParaTi, By::Clio);
                    let _ = wait(&mut t);
                    add_locked(root, t, now_ms)
                }
            }
        }
    };
    if let Err(e) = r {
        eprintln!("clio-toolhost: the task of {id} was not kept: {e}");
    }
}

/// What a task asks while items of it wait (plan 2026-12-20, fase 3b): the platform's own words,
/// never the model's; the item itself is shown whole only where it is answered (S-36).
fn asks(pending: &[String]) -> Option<Ask> {
    (!pending.is_empty()).then(|| Ask {
        question: format!(
            "{} wait for your yes: approve or reject them in the chat's card or in /pending",
            pending.join(", ")
        ),
        options: vec!["approve".into(), "reject".into()],
        recommended: String::new(),
    })
}

/// One line of a task for the model: id, state, title, and what it waits on.
fn line_of(t: &Task) -> String {
    let mut s = format!("{} [{}] «{}»", t.id, t.state.name(), t.title);
    if t.channel != MAIN_CHANNEL {
        s.push_str(&format!(" · channel {}", t.channel));
    }
    if let Some(d) = t.due_ms {
        s.push_str(&format!(
            " · due {}",
            crate::pending::local(d, "%Y-%m-%d %H:%M").unwrap_or_else(|| format!("{d} ms"))
        ));
    }
    if !t.pending.is_empty() {
        s.push_str(&format!(" · waits for: {}", t.pending.join(", ")));
    }
    if let Some(w) = t.work.as_ref().filter(|w| w.on()) {
        let (n, of) = w.progress();
        s.push_str(match w.phase {
            Phase::Queued => " · done apart: it waits its turn",
            Phase::Reviewing => " · done apart: its result is being looked at",
            _ => " · done apart: on it now",
        });
        if of > 0 {
            s.push_str(&format!(" ({n} of {of} steps)"));
        }
        if let Some(now) = w.steps.iter().find(|s| s.state == "now") {
            s.push_str(&format!(": {}", one_line(&now.text)));
        }
        if let Some(q) = w.question.as_ref().filter(|q| q.person) {
            let q: String = q.text.chars().take(300).collect();
            s.push_str(&format!(
                " · it asked, and waits for the person's answer (task_start with its id takes it there): {}",
                one_line(&q)
            ));
        }
    }
    if !t.note.is_empty() {
        let note: String = t.note.chars().take(200).collect();
        s.push_str(&format!("\n  {}", one_line(&note)));
    }
    s
}

impl ToolHost {
    pub(crate) fn task_op(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let no = |rule: &str, why: &str| {
            self.refuse(&req.id, rule, why.to_owned(), self.is_tainted(&req.session))
        };
        let (Some(cfg), Some(h)) = (&self.wakes, &self.host) else {
            return no("tasks/not-here", NOT_HERE);
        };
        if req.tool == "task_start" {
            return self.task_start(req, args);
        }
        let root = beside(&cfg.root);
        let arg = |k: &str| {
            args.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let state = match arg("state").map(|s| TaskState::parse(s).ok_or(s)) {
            Some(Err(s)) => {
                let names: Vec<_> = TaskState::ALL.iter().map(|t| t.name()).collect();
                return no(
                    "tasks/state",
                    &format!(
                        "«{}» is not a state: {}",
                        one_line(&self.clean(s)),
                        names.join(", ")
                    ),
                );
            }
            Some(Ok(s)) => Some(s),
            None => None,
        };
        if req.tool == "task_list" {
            let all = args.get("all").and_then(Value::as_bool) == Some(true);
            let rows: Vec<String> = list(&root)
                .iter()
                .filter(|t| state.map_or(all || t.state != TaskState::Cerrada, |s| t.state == s))
                .filter(|t| arg("channel").is_none_or(|c| t.channel == c))
                .map(line_of)
                .collect();
            let text = if rows.is_empty() {
                "no tasks".to_owned()
            } else {
                rows.join("\n")
            };
            return self.task_yes(req, "tasks/list", self.clean(&text));
        }
        if self.is_marked(&req.session) {
            return no("tasks/marked", MARKED);
        }
        if state == Some(TaskState::Cerrada) {
            return no("tasks/persons", PERSONS);
        }
        // The vault's cleaner first: a text it would change (a secret, a hidden character) is
        // not kept, and a vault that cannot answer lets nothing through.
        let mut texts = vec![];
        for k in ["title", "note", "log", "question"] {
            let Some(v) = arg(k) else { continue };
            match self.try_clean(v) {
                None => return no("tasks/vault", NO_VAULT),
                Some(c) if c != v => return no("tasks/secret", SECRET),
                Some(_) => texts.push((k, v.to_owned())),
            }
        }
        let text = |k: &str| texts.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        let title = text("title").map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "));
        let now = now_ms();
        let id = arg("id").unwrap_or("");
        let shown_id = one_line(&self.clean(id));
        let mut settled = Settled::default();
        // What costs nothing first: the lengths, and the task there.
        let made = if req.tool == "task_add" {
            let Some(title) = &title else {
                return no("tasks/limit", "a task needs a title");
            };
            let by = if arg("by") == Some("clio") {
                By::Clio
            } else {
                By::Person
            };
            let mut t = Task::new(
                title,
                &h.cfg.run,
                state.unwrap_or(TaskState::Trabajando),
                by,
            );
            t.note = text("note").unwrap_or_default();
            t.channel.clone_from(&self.channel.key);
            if let Some(l) = text("log") {
                t.log.push(Entry {
                    at_ms: now,
                    text: l,
                });
            }
            if let Err(why) = check(&t) {
                return no("tasks/limit", &why);
            }
            Some(t)
        } else {
            let Some(t) = get(&root, id) else {
                return no("tasks/missing", &format!("there is no task «{shown_id}»"));
            };
            if t.state == TaskState::Cerrada {
                return no("tasks/closed", &format!("task «{shown_id}» is closed"));
            }
            if state.is_none() && texts.is_empty() {
                return no(
                    "tasks/limit",
                    "say what changes: state, title, note, log or question",
                );
            }
            settled = match self.settles(req, args, &t, state) {
                Ok(s) => s,
                Err((rule, why)) => return no(rule, &why),
            };
            // What the look at it says is kept with the task: a text as the others.
            for l in settled.looked.iter().flat_map(|(a, b)| a.iter().chain(b)) {
                match self.try_clean(l) {
                    None => return no("tasks/vault", NO_VAULT),
                    Some(c) if c != *l => return no("tasks/secret", SECRET),
                    Some(_) => {}
                }
            }
            None
        };
        let apply = |t: &mut Task| {
            if let Some(s) = state {
                t.state = s;
            }
            if let Some(w) = t.work.as_mut().filter(|_| settled.over) {
                w.phase = Phase::Over;
                if let Some((checked, unchecked)) = &settled.looked {
                    w.checked.clone_from(checked);
                    w.unchecked.clone_from(unchecked);
                }
                w.question = None;
            }
            if let Some(w) = &mut t.work {
                if let Some(q) = w.question.as_mut().filter(|_| settled.person) {
                    q.person = true;
                }
                if let Some(text) = text("question") {
                    w.asks += 1;
                    w.question = Some(Question {
                        text,
                        ..Question::default()
                    });
                    t.say(now, "asked the conversation that handed it over");
                }
            }
            if let Some(x) = &title {
                t.title.clone_from(x);
            }
            if let Some(n) = text("note") {
                t.note = n;
            }
            if let Some(l) = text("log") {
                t.log.push(Entry {
                    at_ms: now,
                    text: l,
                });
            }
            check(t)
        };
        if made.is_none()
            && let Some(mut t) = get(&root, id)
            && let Err(why) = apply(&mut t)
        {
            return no("tasks/limit", &why);
        }
        // A conversation that read outside text may have been told what to write. With no judge
        // to read it nothing is kept.
        if self.is_tainted(&req.session) && !(texts.is_empty() && settled.looked.is_none()) {
            let looked = settled.looked.iter().flat_map(|(a, b)| a.iter().chain(b));
            let all: Vec<&str> = (texts.iter().map(|(_, v)| v.as_str()))
                .chain(looked.map(String::as_str))
                .collect();
            match self.verdict_own(&all.join("\n"), &req.tool) {
                TextVerdict::Clean => {}
                TextVerdict::Injection => {
                    let what = title.clone().unwrap_or_else(|| shown_id.clone());
                    self.flagged(
                        &h.cfg.state,
                        (&h.cfg.run, &req.session),
                        (&req.tool, &what),
                        "tasks/flagged",
                    );
                    return no("tasks/flagged", FLAGGED);
                }
                TextVerdict::NoJudge | TextVerdict::NoAnswer => {
                    return no("tasks/unanswered", NO_ANSWER);
                }
            }
        }
        let kept = match made {
            Some(t) => add(&root, t, now),
            None => update(&root, id, now, apply),
        };
        let t = match kept {
            Ok(t) => t,
            Err(why) => return no("tasks/limit", &why),
        };
        // The id and title, never the note.
        if let Err(e) = h.log(
            &req.session,
            &req.tool,
            &format!("{} «{}»", t.id, t.title),
            false,
            t.state.name(),
            "tasks/kept",
            None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
        let mut said = format!("task {} «{}»: {}", t.id, t.title, t.state.name());
        if text("question").is_some() {
            said.push_str(". Your question goes to the conversation that handed it to you, and the answer reaches you here. Go on with what does not hang on it; with nothing else left, end your turn with one line that says what you wait for: you go on when it comes");
        }
        if settled.person {
            said.push_str(". Ask the person that one thing now, in your last message: what they answer here goes to who does it with task_start and its id");
        }
        if let Some(w) = t.work.as_ref().filter(|_| settled.over) {
            if state == Some(TaskState::Detenida)
                && let Some(port) = &self.channel.port
            {
                port.halt(&w.key);
            }
            // Its documents go under the answer that tells the person (`chat::shown`).
            for d in &w.docs {
                if let Some(d) = crate::artifacts::get(&crate::artifacts::beside(&root), d) {
                    said.push_str(&format!(
                        "\ndocument {} · v{} · «{}»",
                        d.id,
                        d.version(),
                        d.title
                    ));
                }
            }
        }
        self.task_yes(req, "tasks/kept", said)
    }

    pub(crate) fn task_yes(&self, req: &Request, rule: &str, content: String) -> Response {
        Response {
            id: req.id.clone(),
            ok: true,
            content: content.clone(),
            data: Value::Null,
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: rule.into(),
                reason: content,
            },
            tainted: self.is_tainted(&req.session),
            external: false,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const NOW: i64 = 1_797_000_000_000;
    const H: i64 = 3_600_000;

    fn store() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("tasks");
        (t, root)
    }

    fn put(root: &Path, run: &str, now: i64) -> Task {
        add(
            root,
            Task::new("pay the rent", run, TaskState::Trabajando, By::Person),
            now,
        )
        .unwrap()
    }

    // S-89
    #[test]
    fn a_task_is_kept_private_with_what_add_decides() {
        let (_t, root) = store();
        let mut given = Task::new("pay the rent", "r1", TaskState::Siguiente, By::Person);
        given.id = "t77".into();
        given.created_ms = 5;
        given.channel = String::new();
        let t = add(&root, given, NOW).unwrap();
        assert_eq!(t.id, "t1");
        assert_eq!((t.created_ms, t.updated_ms), (NOW, NOW));
        assert_eq!(t.channel, MAIN_CHANNEL);
        assert_eq!(t.state, TaskState::Siguiente);
        assert_eq!(get(&root, "t1").unwrap(), t);
        assert_eq!(list(&root), vec![t]);
        let mode = fs::metadata(root.join("t1.json")).unwrap();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode.permissions()) & 0o777,
            0o600
        );
        // The file says the states as the board names them.
        let raw = fs::read_to_string(root.join("t1.json")).unwrap();
        assert!(raw.contains("\"siguiente\""), "{raw}");
        // A closed one is never made.
        let closed = Task::new("x", "r1", TaskState::Cerrada, By::Clio);
        assert!(add(&root, closed, NOW).is_err());
    }

    // S-89
    #[test]
    fn ids_never_come_back_even_when_the_counter_is_lost() {
        let (_t, root) = store();
        put(&root, "r", NOW);
        put(&root, "r", NOW);
        fs::remove_file(root.join("next")).unwrap();
        assert_eq!(put(&root, "r", NOW).id, "t3");
        for id in ["t1", "t2", "t3"] {
            close(&root, id, "done", NOW).unwrap();
        }
        // Purged after ninety days, the counter still remembers.
        let later = NOW + KEEP_CLOSED_MS + DAY_MS;
        assert_eq!(put(&root, "r", later).id, "t4");
        assert_eq!(list(&root).len(), 1);
    }

    // S-89
    #[test]
    fn closed_tasks_go_after_ninety_days_and_open_ones_stay() {
        let (_t, root) = store();
        for _ in 0..3 {
            put(&root, "r", NOW);
        }
        close(&root, "t1", "done", NOW).unwrap();
        close(&root, "t2", "done", NOW + DAY_MS).unwrap();
        put(&root, "r", NOW + KEEP_CLOSED_MS);
        assert_eq!(list(&root).len(), 4, "not yet ninety days");
        put(&root, "r", NOW + KEEP_CLOSED_MS + 1);
        let left: Vec<_> = list(&root).into_iter().map(|t| t.id).collect();
        assert_eq!(left, ["t2", "t3", "t4", "t5"]);
        // A clock put back purges nothing.
        put(&root, "r", 0);
        assert!(get(&root, "t2").is_some());
    }

    // S-89
    #[test]
    fn the_open_cap_and_the_days_cap_hold() {
        let (_t, root) = store();
        for i in 0..MAX_ADD_PER_DAY {
            put(&root, "r", NOW + i as i64);
        }
        let e = add(
            &root,
            Task::new("one more", "r", TaskState::Trabajando, By::Clio),
            NOW + 100,
        )
        .unwrap_err();
        assert!(e.contains(&MAX_ADD_PER_DAY.to_string()), "{e}");
        // A rolling day: a day after the first, one more fits.
        assert!(
            add(
                &root,
                Task::new("x", "r", TaskState::Trabajando, By::Clio),
                NOW + DAY_MS
            )
            .is_ok()
        );
        // The open ones: made on many days, MAX_OPEN at most; a closed one frees its place.
        let mut day = NOW + DAY_MS;
        while list(&root).len() < MAX_OPEN {
            day += DAY_MS;
            for _ in 0..MAX_ADD_PER_DAY.min(MAX_OPEN - list(&root).len()) {
                put(&root, "r", day);
            }
        }
        day += DAY_MS;
        let e = add(
            &root,
            Task::new("x", "r", TaskState::Trabajando, By::Clio),
            day,
        )
        .unwrap_err();
        assert!(e.contains(&MAX_OPEN.to_string()), "{e}");
        close(&root, "t1", "done", day).unwrap();
        assert!(put_ok(&root, day));
    }

    fn put_ok(root: &Path, now: i64) -> bool {
        add(
            root,
            Task::new("x", "r", TaskState::Trabajando, By::Clio),
            now,
        )
        .is_ok()
    }

    // S-89
    #[test]
    fn texts_are_one_line_titles_and_counted_in_characters() {
        let (_t, root) = store();
        let mut t = Task::new(&"é".repeat(MAX_TITLE), "r", TaskState::Trabajando, By::Clio);
        assert!(check(&t).is_ok());
        t.title.push('é');
        assert!(check(&t).is_err());
        for bad in ["", "  ", "two\nlines", "a\rb"] {
            t.title = bad.into();
            assert!(check(&t).is_err(), "{bad:?}");
        }
        t.title = "ok".into();
        t.note = "é".repeat(MAX_NOTE);
        assert!(check(&t).is_ok());
        t.note.push('x');
        assert!(add(&root, t.clone(), NOW).is_err());
        t.note.clear();
        t.log.push(Entry {
            at_ms: 0,
            text: "x".repeat(MAX_LOG_LINE + 1),
        });
        assert!(check(&t).is_err());
        // The platform's own lines are cut, never refused.
        t.log.clear();
        t.say(0, &"x".repeat(MAX_LOG_LINE * 2));
        assert!(check(&t).is_ok());
        assert!(list(&root).is_empty(), "a refused task leaves nothing");
    }

    // S-89
    #[test]
    fn a_closed_task_does_not_change_and_the_history_keeps_its_last_lines() {
        let (_t, root) = store();
        put(&root, "r", NOW);
        for i in 0..MAX_LOG + 5 {
            update(&root, "t1", NOW + 1, |t| {
                t.say(0, &format!("line {i}"));
                Ok(())
            })
            .unwrap();
        }
        let t = get(&root, "t1").unwrap();
        assert_eq!(t.log.len(), MAX_LOG);
        assert_eq!(t.log[0].text, "line 5");
        assert_eq!(t.updated_ms, NOW + 1);
        close(&root, "t1", "done", NOW + 2).unwrap();
        assert!(update(&root, "t1", NOW + 3, |_| Ok(())).is_err());
        assert!(close(&root, "t1", "again", NOW + 3).is_err());
        assert_eq!(get(&root, "t1").unwrap().state, TaskState::Cerrada);
        // An update `f` refuses leaves the task as it was.
        put(&root, "r", NOW);
        assert!(
            update(&root, "t2", NOW + 9, |t| {
                t.title = "changed".into();
                Err("no".into())
            })
            .is_err()
        );
        assert_eq!(get(&root, "t2").unwrap().title, "pay the rent");
    }

    // S-89
    #[test]
    fn an_id_is_never_a_path() {
        let (_t, root) = store();
        put(&root, "r", NOW);
        for bad in [
            "",
            "..",
            "t",
            "t1/../t1",
            "../t1",
            "w1",
            "t1x",
            "t0123456789",
        ] {
            assert!(get(&root, bad).is_none(), "{bad:?}");
            assert!(update(&root, bad, NOW, |_| Ok(())).is_err(), "{bad:?}");
        }
        // A file whose id does not match its name is not read.
        let mut other = get(&root, "t1").unwrap();
        other.id = "t9".into();
        fs::write(root.join("t2.json"), serde_json::to_string(&other).unwrap()).unwrap();
        assert!(get(&root, "t2").is_none());
    }

    // S-90: what the platform makes by itself is in its conversation's channel.
    #[test]
    fn a_task_is_in_its_runs_channel() {
        let (_t, root) = store();
        let run = root.with_file_name("runs").join("r7");
        fs::create_dir_all(&run).unwrap();
        fs::write(run.join("meta.json"), r#"{"channel":"contador"}"#).unwrap();
        let t = hold_for_wake(&root, None, ("w1", "x"), "r7", NOW + 1, NOW).unwrap();
        assert_eq!(t.channel, "contador");
        // No meta, a bad name, or a run that is a path: principal.
        fs::write(run.join("meta.json"), r#"{"channel":"../x"}"#).unwrap();
        for r in ["r7", "r8", "../runs/r7"] {
            assert_eq!(put(&root, r, NOW).channel, MAIN_CHANNEL, "{r}");
        }
    }

    // S-89
    #[test]
    fn a_wake_holds_its_task_and_its_firing_takes_it_up() {
        let (_t, root) = store();
        // No task given: one named after the wake, Clio's.
        let t = hold_for_wake(&root, None, ("w3", "call-ana"), "r1", NOW + H, NOW).unwrap();
        assert_eq!(
            (t.title.as_str(), t.state, t.by, t.wake.as_deref(), t.due_ms),
            (
                "call-ana",
                TaskState::Detenida,
                By::Clio,
                Some("w3"),
                Some(NOW + H)
            )
        );
        // A task given: that one is held.
        put(&root, "r1", NOW);
        let t = hold_for_wake(&root, Some("t2"), ("w4", "x"), "r1", NOW + 2 * H, NOW).unwrap();
        assert_eq!((t.id.as_str(), t.state), ("t2", TaskState::Detenida));
        assert_eq!(t.title, "pay the rent");
        assert!(hold_for_wake(&root, Some("t9"), ("w5", "x"), "r1", NOW, NOW).is_err());
        // Cancelled: only its history says it.
        wake_settled(&root, "w3", &WakeState::Cancelled, NOW + 1);
        let t1 = get(&root, "t1").unwrap();
        assert_eq!(t1.state, TaskState::Detenida);
        assert!(t1.log.last().unwrap().text.contains("cancelled"));
        // Fired: Clio is on it again.
        wake_settled(&root, "w4", &WakeState::Fired { at_ms: NOW }, NOW + 2);
        assert_eq!(get(&root, "t2").unwrap().state, TaskState::Trabajando);
        assert_eq!(get(&root, "t1").unwrap().state, TaskState::Detenida);
        // What Clio left it as during the wake's turn stays: the wake is settled after it.
        for s in [TaskState::Resuelta, TaskState::ListoParaTi] {
            hold_for_wake(&root, Some("t2"), ("w6", "x"), "r1", NOW + H, NOW).unwrap();
            update(&root, "t2", NOW + 1, |t| {
                t.state = s;
                Ok(())
            })
            .unwrap();
            wake_settled(&root, "w6", &WakeState::Fired { at_ms: NOW }, NOW + 2);
            let t2 = get(&root, "t2").unwrap();
            assert_eq!(t2.state, s);
            assert_eq!(t2.log.last().unwrap().text, "wake w6 fired");
        }
        // A closed task is not taken up.
        close(&root, "t1", "done", NOW + 3).unwrap();
        wake_settled(&root, "w3", &WakeState::Fired { at_ms: NOW }, NOW + 4);
        assert_eq!(get(&root, "t1").unwrap().state, TaskState::Cerrada);
        // No tasks at all: nothing is made.
        let (_u, empty) = store();
        wake_settled(&empty, "w1", &WakeState::Fired { at_ms: NOW }, NOW);
        assert!(!empty.exists());
    }

    // S-89 (plan 2026-12-20, fase 3b): a task that waits for the person says what it asks: the
    // ids that wait, to approve or reject in the chat's card or in /pending; none left, nothing.
    #[test]
    fn a_task_that_waits_says_what_it_asks() {
        let (_t, root) = store();
        pending_saved(&root, "aa01", "r1", "exec", None, NOW);
        pending_saved(&root, "bb02", "r1", "exec", None, NOW + 1);
        let ask = get(&root, "t1").unwrap().ask.unwrap();
        assert_eq!(
            ask.question,
            "aa01, bb02 wait for your yes: approve or reject them in the chat's card or in /pending"
        );
        assert_eq!(ask.options, ["approve", "reject"]);
        assert_eq!(ask.recommended, "");
        pending_saved(&root, "aa01", "r1", "exec", Some(true), NOW + 2);
        let ask = get(&root, "t1").unwrap().ask.unwrap();
        assert!(ask.question.starts_with("bb02 wait"), "{ask:?}");
        pending_saved(&root, "bb02", "r1", "exec", Some(false), NOW + 3);
        assert_eq!(get(&root, "t1").unwrap().ask, None);
    }

    // S-89
    #[test]
    fn what_waits_for_the_person_puts_its_task_in_listo_para_ti_and_the_answer_moves_it_on() {
        let (_t, root) = store();
        // Nothing open in the conversation: a task of its own, named by the tool alone.
        pending_saved(&root, "aa01", "r1", "exec", None, NOW);
        let t = get(&root, "t1").unwrap();
        assert_eq!(
            (t.title.as_str(), t.state, t.by),
            ("Visto bueno: exec", TaskState::ListoParaTi, By::Clio)
        );
        assert_eq!(t.pending, ["aa01"]);
        // Saved again while it waits: nothing new.
        pending_saved(&root, "aa01", "r1", "exec", None, NOW + 1);
        assert_eq!(list(&root).len(), 1);
        // The next one joins the newest open task of its conversation Clio is on.
        put(&root, "r1", NOW + 2);
        put(&root, "r2", NOW + 3);
        pending_saved(&root, "bb02", "r1", "fs_write", None, NOW + 4);
        let t2 = get(&root, "t2").unwrap();
        assert_eq!(
            (t2.state, t2.pending.clone()),
            (TaskState::ListoParaTi, vec!["bb02".into()])
        );
        pending_saved(&root, "cc03", "r1", "exec", None, NOW + 5);
        assert_eq!(get(&root, "t2").unwrap().pending, ["bb02", "cc03"]);
        assert_eq!(
            get(&root, "t3").unwrap().state,
            TaskState::Trabajando,
            "another conversation"
        );
        // One answered while another still waits: it keeps waiting.
        pending_saved(&root, "bb02", "r1", "fs_write", Some(true), NOW + 6);
        let t2 = get(&root, "t2").unwrap();
        assert_eq!(
            (t2.state, t2.pending.clone()),
            (TaskState::ListoParaTi, vec!["cc03".into()])
        );
        // The last one: approved, Clio goes on; not done, it is held.
        pending_saved(&root, "cc03", "r1", "exec", Some(true), NOW + 7);
        assert_eq!(get(&root, "t2").unwrap().state, TaskState::Trabajando);
        pending_saved(&root, "dd04", "r1", "exec", None, NOW + 8);
        pending_saved(&root, "dd04", "r1", "exec", Some(false), NOW + 8);
        assert_eq!(get(&root, "t2").unwrap().state, TaskState::Detenida);
        // A task made only for what waited has nothing left: resolved, approved or not.
        pending_saved(&root, "aa01", "r1", "exec", Some(false), NOW + 9);
        let t1 = get(&root, "t1").unwrap();
        assert_eq!((t1.state, t1.pending.len()), (TaskState::Cerrada, 0));
        assert!(t1.log.last().unwrap().text.contains("not done"));
        pending_saved(&root, "ee05", "r9", "exec", None, NOW + 9);
        pending_saved(&root, "ee05", "r9", "exec", Some(true), NOW + 9);
        assert_eq!(get(&root, "t4").unwrap().state, TaskState::Cerrada);
        // Answered twice, or never linked: nothing changes.
        let before = list(&root);
        pending_saved(&root, "aa01", "r1", "exec", Some(true), NOW + 10);
        pending_saved(&root, "zz99", "r1", "exec", Some(true), NOW + 10);
        assert_eq!(list(&root), before);
    }

    // S-89
    #[test]
    fn a_closed_task_is_never_moved_by_what_it_waited_for() {
        let (_t, root) = store();
        pending_saved(&root, "aa01", "r1", "exec", None, NOW);
        close(&root, "t1", "cancelled", NOW + 1).unwrap();
        pending_saved(&root, "aa01", "r1", "exec", Some(true), NOW + 2);
        assert_eq!(get(&root, "t1").unwrap().state, TaskState::Cerrada);
        // A new item of that conversation does not join a closed task.
        pending_saved(&root, "bb02", "r1", "exec", None, NOW + 3);
        assert_eq!(get(&root, "t2").unwrap().pending, ["bb02"]);
    }

    // S-89
    #[test]
    fn two_threads_adding_at_once_take_different_ids() {
        let (_t, root) = store();
        let root = std::sync::Arc::new(root);
        let go = std::sync::Arc::new(std::sync::Barrier::new(8));
        let hs: Vec<_> = (0..8)
            .map(|_| {
                let (root, go) = (root.clone(), go.clone());
                std::thread::spawn(move || {
                    go.wait();
                    put(&root, "r", NOW).id
                })
            })
            .collect();
        let mut ids: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 8);
    }

    // S-89: what is long done closes by itself, by the clock of the platform.
    #[test]
    fn what_is_done_closes_three_days_later() {
        let (_t, root) = store();
        let done = |now: i64| {
            let t = put(&root, "r1", now);
            update(&root, &t.id, now, |t| {
                t.state = TaskState::Resuelta;
                Ok(())
            })
            .unwrap()
            .id
        };
        let (old, new) = (done(NOW), done(NOW + H));
        let on = put(&root, "r1", NOW).id;
        assert!(close_done(&root, NOW + CLOSE_DONE_MS - 1).is_empty());
        let closed: Vec<_> = (close_done(&root, NOW + CLOSE_DONE_MS).into_iter())
            .map(|t| t.id)
            .collect();
        assert_eq!(closed, std::slice::from_ref(&old));
        let state = |id: &str| get(&root, id).unwrap().state;
        assert_eq!(state(&old), TaskState::Cerrada);
        assert_eq!(state(&new), TaskState::Resuelta);
        assert_eq!(state(&on), TaskState::Trabajando);
        // One made only for a yes, from before they closed as they were answered: at once.
        let aside = Task::new("Visto bueno: bash", "r1", TaskState::Resuelta, By::Clio);
        let id = add(&root, aside, NOW + H).unwrap().id;
        close_done(&root, NOW + H);
        assert_eq!(state(&id), TaskState::Cerrada);
    }

    // A task kept by a Clio from before reads as it was.
    #[test]
    fn a_task_from_before_has_no_work() {
        let (_t, root) = store();
        let t = put(&root, "r1", NOW);
        assert!(
            !fs::read_to_string(root.join("t1.json"))
                .unwrap()
                .contains("work")
        );
        assert!(t.work.is_none());
    }
}
