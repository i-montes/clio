//! Work (S-100): a task that is done apart, in a hidden conversation of its own, and looked at by the
//! conversation that asked for it before it is told as done.
//!
//! `task_start` hands it over: what the person wrote goes with it whole, copied here and never by
//! the model, with the brief and the lines that must hold at the end. The brain runs it beside the
//! chats (`cli::work`), and starts the turn that looks at it. That turn alone may leave the task
//! `resuelta`, once it opened something and said what it looked at and what it did not; or it sends
//! it back, `MAX_RETURNS` times at most.
//!
//! Who does it may ask that conversation something while it works (`task_update`, `question`),
//! `MAX_ASKS` times at most: the answer is one more `task_start`, or the person's.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::artifacts::MAX_BRIEF;
use crate::channels;
use crate::host::now_ms;
use crate::judge::one_line;
use crate::tasks::{self, By, MAX_TITLE, Task, TaskState};
use crate::{Request, Response, ToolHost, lock};

/// What must hold at the end, and what the look at it says: lines, and the length of each.
pub const MAX_LINES: usize = 8;
pub const MAX_LINE: usize = 300;
/// How often the look at it may send it back; what the person asks for starts the count again.
pub const MAX_RETURNS: u8 = 2;
/// How often who does it may ask, and how long a question is; what the person asks for starts the
/// count again.
pub const MAX_ASKS: u8 = 3;
pub const MAX_QUESTION: usize = 2_000;
/// The person's messages that go with a brief: how many, and how much of each and of all.
const MAX_MESSAGES: u64 = 10;
const MAX_MESSAGE: usize = 32_000;
const MAX_WORDS: usize = 64_000;
/// How much of its report the look at it is given.
const MAX_REPORT: usize = 32_000;
/// The briefs after the first that are kept, the newest.
const MAX_CHANGES: usize = 10;
/// The person's messages that are kept with a task, over all its changes.
const MAX_KEPT: usize = 30;

/// Tools that look at something: a turn that used none of them looked at nothing.
const LOOKS: [&str; 8] = [
    "fs_read",
    "exec",
    "doc_read",
    "mcp_call",
    "browser",
    "subagent",
    "job_output",
    "service_status",
];

/// Where the work is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// It waits for its turn.
    #[default]
    Queued,
    Working,
    /// Done: the conversation that asked for it looks at it.
    Reviewing,
    /// Nobody is on it.
    Over,
}

/// How the last turn on it ended (the brain's word).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    /// By itself.
    Done,
    /// A limit cut it (its time, its turns).
    Limit,
    /// Its model or its process failed.
    Failed,
    /// The person stopped it.
    Stopped,
    /// The judge did not let through what it was given.
    Withheld,
}

/// A step of its checklist (`todo_write`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub text: String,
    /// `done`, `now` or `next`.
    pub state: String,
}

/// What who does it asked of the conversation that asked for it, until it is answered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub text: String,
    /// It went there (the brain's word).
    #[serde(default)]
    pub put: bool,
    /// Only the person can answer it, and they were asked.
    #[serde(default)]
    pub person: bool,
    /// Failed turns in a row there, and when the next one may go.
    #[serde(default)]
    pub tries: u8,
    #[serde(default)]
    pub next_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    /// The conversation where it is done (`Channel::task`).
    pub key: String,
    #[serde(default)]
    pub phase: Phase,
    /// The person's own messages that went with it, whole.
    #[serde(default)]
    pub words: Vec<String>,
    pub brief: String,
    /// What was asked after the first brief: a change, or what the look at it found.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<String>,
    /// What must hold at the end.
    pub done: Vec<String>,
    /// The folder it changes: no other work changes it meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// The person asked for it in a turn of theirs: it goes on with that (`ToolHost::ordered`).
    #[serde(default)]
    pub ordered: bool,
    #[serde(default)]
    pub steps: Vec<Step>,
    /// The most steps it ever had done: a checklist begun again gets nowhere.
    #[serde(default)]
    pub most: usize,
    #[serde(default)]
    pub returns: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<Question>,
    /// The questions it asked.
    #[serde(default)]
    pub asks: u8,
    #[serde(default)]
    pub checked: Vec<String>,
    #[serde(default)]
    pub unchecked: Vec<String>,
    /// The documents written in it, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<String>,
    /// How the last turn of its phase ended, until another begins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<End>,
    /// A limit cut the work that is looked at: it may be half done.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    /// Failed turns in a row, and when the next one may go.
    #[serde(default)]
    pub tries: u8,
    #[serde(default)]
    pub next_ms: i64,
}

impl Work {
    /// Somebody is on it, or will be.
    pub fn on(&self) -> bool {
        self.phase != Phase::Over
    }

    /// What it asked waits for the person's answer.
    pub fn asks_person(&self) -> bool {
        self.question.as_ref().is_some_and(|q| q.person)
    }

    /// Its steps done, and all of them.
    pub fn progress(&self) -> (usize, usize) {
        let done = self.steps.iter().filter(|s| s.state == "done").count();
        (done, self.steps.len())
    }
}

const NOT_HERE: &str = "tasks are handed over only from the person's conversation";
const MARKED: &str = "this conversation is marked: it hands no work over";
const APART: &str =
    "this is where a task is done: do it here yourself (subagent helps with parts of it)";
const NO_PAGE: &str = "the page is not running, and it is what starts the work: do it here yourself, and keep the task with task_add";
const NO_VAULT: &str = "the vault could not filter the person's messages: nothing was handed over";
const OWN: &str = "this task is yours to do, and its state is kept by itself: end with your report, and the conversation that asked for it looks at the result";
const LOOKED_AT: &str = "this task is being done apart: only the turn that looks at its result leaves it resuelta. To stop it, detenida; to change what is asked, task_start with its id";
const LOOK: &str = "you have opened nothing of the result in this turn: the report is not the result. Open the file, the page or the document, or run it, and then say what you looked at";
const NO_ASK: &str =
    "only who does a task asks with question, about that task and while it is being done";
const ASKED: &str = "your last question has no answer yet: it reaches you here when it comes";
const SAY: &str = "say what you opened or ran (checked, 1 to 8 lines) and what you did not (unchecked, [] when nothing is left)";

fn missing(id: &str) -> String {
    format!("there is no open task «{id}»")
}

/// `place` as it is compared: absolute, with no `.` or `..`.
fn folder(place: &str) -> Option<PathBuf> {
    let p = Path::new(place);
    (p.is_absolute() && p.components().all(|c| c != Component::ParentDir))
        .then(|| p.components().collect())
}

/// Whether one of the two folders is the other or is in it.
fn nested(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn numbered(words: &[String]) -> String {
    (words.iter().enumerate())
        .map(|(n, w)| format!("[{}] {w}", n + 1))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn dashes(lines: &[String]) -> String {
    (lines.iter())
        .map(|l| format!("- {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What goes to who does it: the person's messages, the brief, and what must hold at the end.
/// `more`: `brief` is a change to what is begun.
fn handed(t: &Task, w: &Work, words: &[String], brief: &str, more: bool) -> String {
    let mut out = format!("the task {}: {}", t.id, t.title);
    if !words.is_empty() {
        out.push_str("\n\nwhat the person wrote where they asked, whole:\n");
        out.push_str(&numbered(words));
    }
    out.push_str(match more {
        true => "\n\nwhat is asked now, over the brief you have:\n",
        false => "\n\nthe brief:\n",
    });
    out.push_str(brief);
    if !w.done.is_empty() {
        out.push_str("\n\nit is done when:\n");
        out.push_str(&dashes(&w.done));
    }
    out
}

/// All that was asked, for who takes it up again, or looks at it.
pub fn whole(t: &Task, w: &Work) -> String {
    let mut out = handed(t, w, &w.words, &w.brief, false);
    if !w.changes.is_empty() {
        out.push_str("\n\nwhat was asked after that brief, in order:\n");
        out.push_str(&dashes(&w.changes));
    }
    out
}

/// What the turn that answers a question of who does it is given.
pub fn to_answer(t: &Task, w: &Work, question: &str) -> String {
    format!(
        "{}\n\nwhat who does it asks, from here to the end:\n{question}",
        whole(t, w)
    )
}

/// What the look at it is given: all that was asked and how it went. `report`: the last message of
/// who did it.
pub fn to_review(t: &Task, w: &Work, report: &str) -> String {
    let mut out = whole(t, w);
    if !w.steps.is_empty() {
        let steps: Vec<String> = (w.steps.iter())
            .map(|s| format!("[{}] {}", s.state, s.text))
            .collect();
        out.push_str("\n\nits steps:\n");
        out.push_str(&dashes(&steps));
    }
    if !w.docs.is_empty() {
        let docs = w.docs.join(", ");
        out.push_str(&format!("\n\nthe documents it wrote (doc_read): {docs}"));
    }
    if w.cut {
        out.push_str("\n\na limit cut it: it may be half done");
    }
    let report: String = report.trim().chars().take(MAX_REPORT).collect();
    out.push_str(&format!(
        "\n\nit went back {} of {MAX_RETURNS} times\n\nits report, from here to the end:\n{}",
        w.returns,
        if report.is_empty() {
            "(it left none)"
        } else {
            &report
        }
    ));
    out
}

/// The lines of argument `k`: cleaned of spaces, the empty ones out. `None` when it is not given.
fn lines_of(args: &Map<String, Value>, k: &str) -> Option<Vec<String>> {
    Some(
        (args.get(k)?.as_array()?.iter())
            .filter_map(Value::as_str)
            .map(|s| one_line(s.trim()))
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

fn fits(k: &str, lines: &[String]) -> Result<(), String> {
    if lines.len() > MAX_LINES || lines.iter().any(|l| l.chars().count() > MAX_LINE) {
        return Err(format!(
            "{k}: {MAX_LINES} lines at most, of {MAX_LINE} characters"
        ));
    }
    Ok(())
}

/// What `task_update` leaves of a task that is done apart.
#[derive(Default)]
pub(crate) struct Settled {
    pub(crate) looked: Option<(Vec<String>, Vec<String>)>,
    pub(crate) over: bool,
    /// What who does it asked is the person's to answer.
    pub(crate) person: bool,
}

impl ToolHost {
    /// A call that ran: a turn that looks at a task's result opened something.
    pub(crate) fn looked(&self, session: &str, tool: &str) {
        if LOOKS.contains(&tool)
            && let Some(t) = lock(&self.sessions).get_mut(session)
        {
            t.looked = t.review.is_some();
        }
    }

    /// The task whose result this turn of `session` looks at (only the brain says so, `own_turn`),
    /// and whether it opened something yet.
    fn reviewing(&self, session: &str) -> Option<(String, bool)> {
        (lock(&self.sessions).get(session)).and_then(|t| Some((t.review.clone()?, t.looked)))
    }

    /// The task this conversation does.
    pub(crate) fn doing(&self) -> Option<String> {
        let root = channels::beside(&self.wakes.as_ref()?.root);
        channels::get(&root, &self.channel.key)?.task
    }

    /// What `task_update` may do on `t`, done apart: `state`, `checked` and `unchecked` as given.
    pub(crate) fn settles(
        &self,
        req: &Request,
        args: &Map<String, Value>,
        t: &Task,
        state: Option<TaskState>,
    ) -> Result<Settled, (&'static str, String)> {
        let question = args.get("question").and_then(Value::as_str);
        let does = self.doing().as_deref() == Some(&t.id);
        if question.is_some() && !(does && t.work.as_ref().is_some_and(Work::on)) {
            return Err(("work/question", NO_ASK.into()));
        }
        let Some(w) = &t.work else {
            return Ok(Settled::default());
        };
        if let Some(q) = question {
            if w.question.is_some() {
                return Err(("work/question", ASKED.into()));
            }
            if w.asks >= MAX_ASKS {
                return Err((
                    "work/question",
                    format!(
                        "you asked {MAX_ASKS} times already: decide what is best for what was asked, and say in your report what you assumed"
                    ),
                ));
            }
            if q.trim().is_empty() || q.chars().count() > MAX_QUESTION {
                return Err((
                    "work/question",
                    format!("a question is 1 to {MAX_QUESTION} characters"),
                ));
            }
        }
        if does {
            return match state.is_some() || args.contains_key("title") {
                true => Err(("work/own", OWN.into())),
                false => Ok(Settled::default()),
            };
        }
        let Some(state) = state else {
            return Ok(Settled::default());
        };
        if !w.on() {
            // Left without a look, it is not done because Clio says so later: only in the person's turn.
            let theirs = self.reviewing(&req.session).is_none() && self.ordered(&req.session);
            return match state == TaskState::Resuelta && t.state != state && !theirs {
                true => Err(("work/looked-at", LOOKED_AT.into())),
                false => Ok(Settled::default()),
            };
        }
        // The turn that answers who does it: it goes on, and that answer is the person's.
        let answers = w.question.is_some()
            && (self.reviewing(&req.session)).is_some_and(|(id, _)| id == t.id);
        if state == TaskState::ListoParaTi && answers {
            return Ok(Settled {
                person: true,
                ..Settled::default()
            });
        }
        // One the person or another conversation changed meanwhile is at work again.
        let review = (self.reviewing(&req.session))
            .filter(|(id, _)| *id == t.id && w.phase == Phase::Reviewing);
        let over = Settled {
            over: true,
            ..Settled::default()
        };
        match (state, review) {
            (TaskState::Detenida, _) | (TaskState::ListoParaTi, Some(_)) => Ok(over),
            (TaskState::Resuelta, Some((_, looked))) => {
                let (checked, unchecked) = (lines_of(args, "checked"), lines_of(args, "unchecked"));
                let (Some(checked), Some(unchecked)) = (checked, unchecked) else {
                    return Err(("work/say", SAY.into()));
                };
                if checked.is_empty() {
                    return Err(("work/say", SAY.into()));
                }
                for (k, l) in [("checked", &checked), ("unchecked", &unchecked)] {
                    fits(k, l).map_err(|e| ("tasks/limit", e))?;
                }
                if !looked {
                    return Err(("work/look", LOOK.into()));
                }
                Ok(Settled {
                    looked: Some((checked, unchecked)),
                    over: true,
                    person: false,
                })
            }
            _ => Err(("work/looked-at", LOOKED_AT.into())),
        }
    }

    /// `task_start`: a task handed over to be done apart, or a change to one that is.
    pub(crate) fn task_start(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let no = |rule: &str, why: &str| {
            self.refuse(&req.id, rule, why.to_owned(), self.is_tainted(&req.session))
        };
        let (Some(cfg), Some(h)) = (&self.wakes, &self.host) else {
            return no("work/not-here", NOT_HERE);
        };
        let (root, all) = (tasks::beside(&cfg.root), channels::beside(&cfg.root));
        if self.is_marked(&req.session) {
            return no("work/marked", MARKED);
        }
        if channels::get(&all, &self.channel.key).is_some_and(|c| c.hidden()) {
            return no("work/apart", APART);
        }
        let Some(port) = self.channel.port.as_ref().filter(|p| p.page_up()) else {
            return no("work/no-page", NO_PAGE);
        };
        let arg = |k: &str| {
            args.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let id = arg("id").unwrap_or("");
        let there = match id {
            "" => None,
            id => match tasks::get(&root, id).filter(|t| t.state != TaskState::Cerrada) {
                Some(t) => Some(t),
                None => return no("tasks/missing", &missing(&one_line(&self.clean(id)))),
            },
        };
        let begun = there.as_ref().and_then(|t| t.work.clone());
        let title = arg("title")
            .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
            .or_else(|| there.as_ref().map(|t| t.title.clone()))
            .unwrap_or_default();
        if title.is_empty() || title.chars().count() > MAX_TITLE {
            return no(
                "tasks/limit",
                &format!("a new task needs a title, of {MAX_TITLE} characters at most"),
            );
        }
        let brief = arg("brief").unwrap_or("");
        if brief.is_empty() || brief.chars().count() > MAX_BRIEF {
            return no(
                "work/limit",
                &format!("a brief is 1 to {MAX_BRIEF} characters"),
            );
        }
        let done = lines_of(args, "done").filter(|l| !l.is_empty());
        if let Err(e) = fits("done", done.as_deref().unwrap_or_default()) {
            return no("work/limit", &e);
        }
        if done.is_none() && begun.is_none() {
            return no(
                "work/limit",
                "say what must hold at the end (done, 1 to 8 lines that can be checked)",
            );
        }
        let place = match arg("place").map(|p| folder(p).ok_or(p)) {
            Some(Err(_)) => {
                return no("work/place", "place is the absolute path of a folder");
            }
            Some(Ok(p)) => Some(p),
            None => None,
        };
        if let Some(p) = &place {
            let same = |t: &Task| {
                (t.work.as_ref().filter(|w| w.on())).is_some_and(|w| {
                    (w.place.as_deref().and_then(folder)).is_some_and(|o| nested(&o, p))
                })
            };
            if let Some(o) = tasks::list(&root)
                .into_iter()
                .find(|o| o.id != id && same(o))
            {
                return no(
                    "work/place",
                    &format!(
                        "task {} is changing that folder now: give this to it (task_start with its id), or begin it once that one is done",
                        o.id
                    ),
                );
            }
        }
        // The look at it sends it back; the person's own change starts the count again.
        let back = (self.reviewing(&req.session)).is_some_and(|(r, _)| r == id && !id.is_empty());
        let theirs = !back && self.ordered(&req.session);
        // The answer to what who does it asked: from the turn that is for it, or the person's.
        let asked = (begun.as_ref().and_then(|w| w.question.as_ref()))
            .filter(|q| back || theirs && q.person)
            .map(|q| q.text.clone());
        if !theirs && asked.is_none() && begun.as_ref().is_some_and(|w| w.returns >= MAX_RETURNS) {
            return no(
                "work/returns",
                &format!(
                    "it went back {MAX_RETURNS} times already: leave it listo_para_ti with task_update, and tell the person what is done and what is missing"
                ),
            );
        }
        let mut texts = vec![title.as_str(), brief];
        texts.extend(done.iter().flatten().map(String::as_str));
        texts.extend(arg("place"));
        if let Err(r) = self.channel_texts(req, h, &texts, &title) {
            return *r;
        }
        // The person's messages, copied by code: the model cannot leave one out nor change it.
        let n = args.get("messages").and_then(Value::as_u64);
        let n = n.map(|n| usize::try_from(n.clamp(1, MAX_MESSAGES)).unwrap_or(1));
        let said = match n {
            None if !theirs => vec![],
            n => port.words(&self.channel.key, n).unwrap_or_default(),
        };
        let (mut words, mut left, mut cut) = (vec![], MAX_WORDS, false);
        for w in said {
            let Some(w) = self.try_clean(w.trim()) else {
                return no("work/vault", NO_VAULT);
            };
            let max = left.min(MAX_MESSAGE);
            let short: String = w.chars().take(max).collect();
            cut |= short.len() < w.len();
            left -= short.chars().count();
            if !short.is_empty() {
                words.push(short);
            }
        }
        let brief = &match &asked {
            Some(q) => format!("you asked: «{q}»\nthe answer: {brief}"),
            None => brief.to_owned(),
        };
        let now = now_ms();
        let more = begun.is_some();
        let new = there.is_none();
        let kept = match there {
            Some(t) => Ok(t),
            None => {
                let mut t = Task::new(&title, &h.cfg.run, TaskState::Trabajando, By::Person);
                t.channel.clone_from(&self.channel.key);
                tasks::add(&root, t, now)
            }
        };
        let handed = kept.and_then(|t| {
            let live = |k: &str| channels::get(&all, k).is_some_and(|c| !c.archived);
            let key = match begun.as_ref().filter(|w| live(&w.key)) {
                Some(w) => w.key.clone(),
                None => channels::open_task(&all, &t.id, now)?,
            };
            // Kept before it is handed: whoever does it finds its task.
            let t = tasks::update(&root, &t.id, now, |t| {
                let w = t.work.get_or_insert_with(|| Work {
                    brief: brief.to_owned(),
                    ..Work::default()
                });
                if more {
                    w.changes.push(brief.to_owned());
                    let over = w.changes.len().saturating_sub(MAX_CHANGES);
                    w.changes.drain(..over);
                }
                for x in &words {
                    if !w.words.contains(x) {
                        w.words.push(x.clone());
                    }
                }
                // What they first asked stays, and the last ones.
                if w.words.len() > MAX_KEPT {
                    let over = w.words.len() - MAX_KEPT;
                    w.words.drain(1..=over);
                }
                if let Some(d) = &done {
                    w.done.clone_from(d);
                }
                if let Some(p) = &place {
                    w.place = Some(p.display().to_string());
                }
                w.key.clone_from(&key);
                // Sent back, it goes on as it was asked; anything else, as who asks now. Only the
                // person's own change starts the count again.
                if !back {
                    w.ordered = theirs;
                }
                if theirs {
                    w.asks = 0;
                }
                w.returns = match theirs || !more {
                    true => 0,
                    false => w.returns + u8::from(asked.is_none()),
                };
                if asked.is_some() {
                    w.question = None;
                }
                if w.phase != Phase::Working {
                    w.phase = Phase::Queued;
                }
                (w.ended, w.tries, w.next_ms, w.most) = (None, 0, 0, 0);
                (w.checked, w.unchecked) = (vec![], vec![]);
                t.title.clone_from(&title);
                t.state = TaskState::Trabajando;
                t.say(
                    now,
                    match (back, more) {
                        _ if asked.is_some() => "what it asked was answered",
                        (true, _) => "sent back: something was not right",
                        (_, true) => "changed while it is done",
                        _ => "begun apart",
                    },
                );
                Ok(())
            })?;
            let w = t.work.clone().unwrap_or_default();
            let text = handed(&t, &w, &words, brief, more);
            if let Err(e) = port.hand(&key, &self.channel.key, &text, more) {
                // One nobody will do is not left there.
                if new {
                    let _ = channels::close_hidden(&all, &key);
                    tasks::forget(&root, &t.id);
                }
                return Err(e);
            }
            Ok(t)
        });
        let t = match handed {
            Ok(t) => t,
            Err(why) => return no("work/limit", &why),
        };
        if let Err(e) = h.log(
            &req.session,
            &req.tool,
            &format!("{} «{}»", t.id, t.title),
            false,
            t.state.name(),
            "work/handed",
            None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
        if back && asked.is_some() {
            return self.task_yes(
                req,
                "work/answered",
                format!(
                    "your answer goes to who does task {}. The person is told nothing of it: end this turn with the word nothing, alone",
                    t.id
                ),
            );
        }
        if back {
            return self.task_yes(
                req,
                "work/back",
                format!(
                    "task {} went back to be put right ({} of {MAX_RETURNS}). The person is told nothing now: end this turn with the word nothing, alone",
                    t.id,
                    t.work.map_or(0, |w| w.returns)
                ),
            );
        }
        let went = match words.len() {
            0 => "no message of the person's went with it (messages: how many of their last ones to send): the brief alone says what they want".to_owned(),
            n => {
                let firsts: Vec<String> = (words.iter())
                    .map(|w| format!("«{}»", one_line(&w.chars().take(80).collect::<String>())))
                    .collect();
                format!(
                    "{n} of the person's messages went with it, whole{}: {}",
                    if cut { " but for the end of a long one" } else { "" },
                    firsts.join(", ")
                )
            }
        };
        let how = if more {
            "it reaches who does it as soon as they can stop, and they go on from where they are"
        } else {
            "it is done apart from now on, and you look at the result before the person is told"
        };
        self.task_yes(
            req,
            "work/handed",
            format!(
                "task {} «{}»: {how}. {went}. Say in one line that you are on it, never that it is done, and go on with them",
                t.id, t.title
            ),
        )
    }
}
