//! Who runs the tasks that are done apart (S-100, `clio_toolhost::work`). Each is done in a hidden
//! channel of its own, beside the chats (`away::lane`), and then looked at in a turn of the
//! conversation that asked for it, which is the one that tells the person.
//!
//! The page's loop looks at every task (`tick`): one whose turn ended goes to be looked at, or waits
//! for the person's yes; one that a failure or a restart cut goes on, `MAX_TRIES` times, and then
//! the person is told; one that was closed closes its conversation. What each turn came to is kept
//! as it ends (`ended`, `reviewed`), so a machine that restarts takes up where it was.
//!
//! What who does it asks meanwhile (`Work::question`) goes to that conversation too, in a turn of its
//! own (`consult`): the answer is one more thing asked of them, and until it comes a turn of theirs
//! that ended is not looked at.

use std::path::Path;

use clio_brain::control::Stop;
use clio_brain::pi::preprompt::{
    NO_ANSWER, QUESTION_ASK, RESULT_ASK, WORK_ASK, WORK_MORE_ASK, WORK_ON_ASK,
};
use clio_brain::pi::sessions::read_history;
use clio_toolhost::channels::{self, MAIN};
use clio_toolhost::tasks::{self, Task, TaskState};
use clio_toolhost::wakes::{self, WakeState};
use clio_toolhost::work::{self, End, Phase, Step, Work};

use super::away::{self, MAX_TRIES, Outcome, WAITS_MS};
use super::channels as person_channels;
use super::chat::local::{STOPPED, channel_head, kept_stop};
use super::home::Dirs;
use super::now_ms;
use super::tui::sanitize;
use super::tui::todo::{Item, Status};
use super::web::chat::{self, Brief, Go};
use crate::tr;

/// The task that is done in channel `key`.
pub(crate) fn task_of(d: &Dirs, key: &str) -> Option<Task> {
    let id = channels::get(&person_channels::dir(d), key)?.task?;
    tasks::get(&super::tasks::dir(d), &id).filter(|t| t.work.as_ref().is_some_and(|w| w.key == key))
}

/// Whether anybody is on it: neither over nor closed.
pub(crate) fn on(t: &Task) -> bool {
    t.state != TaskState::Cerrada && t.work.as_ref().is_some_and(Work::on)
}

fn change(d: &Dirs, id: &str, f: impl FnOnce(&mut Task, &mut Work)) {
    let r = tasks::update(&super::tasks::dir(d), id, now_ms(), |t| {
        if let Some(mut w) = t.work.take() {
            f(t, &mut w);
            t.work = Some(w);
        }
        Ok(())
    });
    if let Err(e) = r {
        eprintln!("clio: task {id} was not changed: {e}");
    }
}

/// What a session where task `t` is done is told of itself.
pub(crate) fn ask_of(t: &Task) -> String {
    format!(
        "this session does one task of the person's, {}, asked for in your channel {} (channel_read reads it when you need more than what you were told). It is on their board, which follows your checklist by itself. What they write here is about this task.",
        t.id,
        if t.channel.is_empty() {
            MAIN
        } else {
            &t.channel
        }
    )
}

/// What a turn of a task's is given (`away::web`).
pub(crate) struct Turn {
    pub data: String,
    pub ask: &'static str,
    /// It goes on with what the person asked for in a turn of theirs, and no more than that.
    pub ordered: bool,
    /// The task whose result it looks at, or whose question it answers.
    pub review: Option<String>,
}

/// The turn of who does the task of channel `key`, handed `brief`; `None` when nobody is to do it any
/// more.
pub(crate) fn does(d: &Dirs, key: &str, brief: &Brief, go: Go) -> Option<Turn> {
    let t = task_of(d, key)?;
    let w = t.work.as_ref().filter(|w| w.on())?;
    let (data, ask) = match go {
        Go::First => (brief.text.clone(), WORK_ASK),
        Go::More => (brief.text.clone(), WORK_MORE_ASK),
        Go::On => (work::whole(&t, w), WORK_ON_ASK),
    };
    Some(Turn {
        data,
        ask,
        ordered: w.ordered,
        review: None,
    })
}

/// The turn that looks at the result of task `id`, or that answers what who does it asked; `None`
/// when there is neither.
pub(crate) fn looks(d: &Dirs, id: &str) -> Option<Turn> {
    let t = tasks::get(&super::tasks::dir(d), id)?;
    let w = t.work.as_ref().filter(|w| w.on())?;
    let (data, ask) = match &w.question {
        Some(q) if !q.person => (work::to_answer(&t, w, &q.text), QUESTION_ASK),
        _ if w.phase == Phase::Reviewing => {
            let report = last_words(d, &w.key).unwrap_or_default();
            (work::to_review(&t, w, &report), RESULT_ASK)
        }
        _ => return None,
    };
    Some(Turn {
        data,
        ask,
        ordered: w.ordered,
        review: Some(id.to_owned()),
    })
}

/// Clio's last words in channel `key`, whole.
fn last_words(d: &Dirs, key: &str) -> Option<String> {
    let (_, file) = channel_head(d, key)?;
    let history = read_history(Path::new(&file), None, 2).ok()?.entries;
    (history.iter().rev())
        .filter(|e| e["type"] == "message" && e["message"]["role"] == "assistant")
        .map(|e| super::tui::chat::content_text(&e["message"]["content"]))
        .find(|t| !t.trim().is_empty())
}

/// Whether what channel `key` does may take a change that Clio asks for now, in its turn (`ordered`):
/// one she asked for by herself never gets what the person's own has.
pub(crate) fn may_join(d: &Dirs, key: &str, ordered: bool) -> bool {
    !ordered || task_of(d, key).is_some_and(|t| t.work.is_some_and(|w| w.ordered))
}

/// A turn begins in channel `key`. Once the task is over that is only talk: what takes it up again is
/// `task_start`.
pub(crate) fn begins(d: &Dirs, key: &str) {
    let Some(t) = task_of(d, key).filter(on) else {
        return;
    };
    change(d, &t.id, |t, w| {
        if !w.on() {
            return;
        }
        (w.phase, w.ended) = (Phase::Working, None);
        if t.pending.is_empty() && !w.asks_person() {
            t.state = TaskState::Trabajando;
        }
    });
}

/// Whether what who works in channel `key` asked has no answer yet.
pub(crate) fn asks(d: &Dirs, key: &str) -> bool {
    task_of(d, key).is_some_and(|t| t.work.is_some_and(|w| w.question.is_some()))
}

/// The person wrote where the task of channel `key` is done: what waited for their answer there does
/// not wait any more.
pub(crate) fn heard(d: &Dirs, key: &str) {
    let asks = |t: &Task| t.work.as_ref().is_some_and(Work::asks_person);
    let Some(t) = task_of(d, key).filter(asks) else {
        return;
    };
    change(d, &t.id, |t, w| {
        w.question = None;
        if t.pending.is_empty() && w.on() {
            t.state = TaskState::Trabajando;
        }
    });
}

/// The checklist of who works in channel `key`, as it changes.
pub(crate) fn steps(d: &Dirs, key: &str, list: &[Item]) {
    // Cleared once all is done: the board keeps the last one.
    if list.is_empty() {
        return;
    }
    let Some(t) = task_of(d, key) else { return };
    change(d, &t.id, |_, w| {
        w.steps = (list.iter())
            .map(|(s, text)| Step {
                text: text.clone(),
                state: match s {
                    Status::Done => "done",
                    Status::InProgress => "now",
                    Status::Pending => "next",
                }
                .to_owned(),
            })
            .collect();
        // It gets somewhere: a limit that ends its next turn is not one more in a row.
        let done = w.progress().0;
        if done > w.most {
            (w.most, w.tries) = (done, 0);
        }
    });
}

/// What a turn came to, for its task; `None` when it gave what it took back.
fn end_of(o: &Outcome) -> Option<End> {
    Some(match o {
        Outcome::Busy | Outcome::Yielded => return None,
        Outcome::Done | Outcome::Left(_) => End::Done,
        Outcome::Stopped(why) if away::by_person(why) => End::Stopped,
        Outcome::Stopped(why) if away::limited(why) => End::Limit,
        Outcome::Withheld(_) => End::Withheld,
        Outcome::Stopped(_) | Outcome::Failed(_) | Outcome::NotRun(_) | Outcome::Gone => {
            End::Failed
        }
    })
}

/// How long after failed try `n` (from 1) the next one waits.
fn wait_ms(n: u8) -> i64 {
    let last = WAITS_MS.len() - 1;
    WAITS_MS[usize::from(n.saturating_sub(1)).min(last)]
}

fn keep(w: &mut Work, end: End, now: i64) {
    w.ended = Some(end);
    match end {
        End::Done => w.tries = 0,
        End::Failed | End::Limit => {
            w.tries = w.tries.saturating_add(1);
            w.next_ms = now
                + if end == End::Failed {
                    wait_ms(w.tries)
                } else {
                    0
                };
        }
        End::Stopped | End::Withheld => {}
    }
}

/// A turn ended in channel `key`: kept for the next look.
pub(crate) fn ended(d: &Dirs, key: &str, o: &Outcome) {
    let (Some(t), Some(end)) = (task_of(d, key), end_of(o)) else {
        return;
    };
    change(d, &t.id, |_, w| {
        if w.phase == Phase::Working {
            keep(w, end, now_ms());
        }
    });
}

/// The turn that looked at the result of task `id`, or was to answer who does it, ended: kept when it
/// did not settle it.
pub(crate) fn reviewed(d: &Dirs, id: &str, o: &Outcome) {
    let Some(end) = end_of(o) else { return };
    change(d, id, |_, w| {
        if w.phase == Phase::Reviewing {
            keep(w, end, now_ms());
        } else if let Some(q) = w.question.as_mut().filter(|q| q.put && end == End::Failed) {
            q.tries = q.tries.saturating_add(1);
            q.next_ms = now_ms() + wait_ms(q.tries);
            q.put = q.tries >= MAX_TRIES;
        }
    });
}

/// The person stops, on the page, what is done in channel `key`: nobody goes on with it, not even one
/// that had not begun, or that waits for their yes.
pub(crate) fn stop(d: &Dirs, key: &str) {
    let working = |t: &Task| on(t) && t.work.as_ref().is_some_and(|w| w.phase != Phase::Reviewing);
    if let Some(t) = task_of(d, key).filter(working) {
        over(d, &t, TaskState::Detenida, "stopped by the person");
    }
}

/// The page's look at every task that is done apart.
pub(crate) fn tick(d: &Dirs) {
    tick_at(d, now_ms());
}

pub(crate) fn tick_at(d: &Dirs, now: i64) {
    clio_toolhost::pending::free_tasks(&super::pending::state(d));
    let (root, all) = (super::tasks::dir(d), person_channels::dir(d));
    for c in channels::every(&all) {
        let Some(id) = c.task.as_deref().filter(|_| !c.archived) else {
            continue;
        };
        match tasks::get(&root, id) {
            Some(t) if t.state != TaskState::Cerrada => {
                if !on(&t) {
                    no_wake(d, &t, &c.key);
                }
                look(d, &t, now);
            }
            // It is there and cannot be read now: nothing of it goes.
            None if root.join(format!("{id}.json")).exists() => {}
            t => {
                if let Some(t) = &t {
                    no_wake(d, t, &c.key);
                }
                chat::halt(d, &c.key);
                chat::clear(d, &c.key);
                if let Err(e) = channels::close_hidden(&all, &c.key) {
                    eprintln!("clio: a task's conversation did not close: {e}");
                }
            }
        }
    }
}

/// The wake that who did `t` in channel `key` set does not take it up again.
fn no_wake(d: &Dirs, t: &Task, key: &str) {
    let root = away::wakes_dir(d);
    let theirs = |w: &wakes::Wake| channel_head(d, key).is_some_and(|(run, _)| run == w.run);
    if let Some(w) = (t.wake.as_deref()).and_then(|id| wakes::get(&root, id))
        && w.state == WakeState::Waiting
        && theirs(&w)
        && let Err(e) = wakes::cancel(&root, &w.id)
    {
        eprintln!("clio: the wake of task {} was not cancelled: {e}", t.id);
    }
}

/// The conversation that asked for `t`: the main one when it is gone.
fn asker(d: &Dirs, t: &Task) -> String {
    let there = |c: &channels::Channel| !c.archived && !c.hidden();
    match channels::get(&person_channels::dir(d), &t.channel) {
        Some(c) if there(&c) => c.key,
        _ => MAIN.to_owned(),
    }
}

/// What task `t` needs now, if anything.
pub(crate) fn look(d: &Dirs, t: &Task, now: i64) {
    let Some(w) = t.work.as_ref().filter(|w| w.on()) else {
        return;
    };
    let from = asker(d, t);
    let looked_at = w.phase == Phase::Reviewing;
    if !looked_at {
        consult(d, t, w, &from, now);
    }
    if match looked_at {
        true => chat::reviewing(d, &from, &t.id),
        // It waits for its turn, or works.
        false => chat::busy(d, &w.key),
    } {
        return;
    }
    // Read again: a turn that ended since `t` was read said how before it was over, and is not one
    // that died.
    let Some(t) = &tasks::get(&super::tasks::dir(d), &t.id) else {
        return;
    };
    let Some(w) =
        (t.work.as_ref()).filter(|w| w.on() && looked_at == (w.phase == Phase::Reviewing))
    else {
        return;
    };
    if looked_at {
        return unsettled(d, t, w, &from, now);
    }
    // It waits for a wake it set, or the person's yes.
    if waits_for_wake(d, t) || !t.pending.is_empty() {
        return;
    }
    let open = w.steps.is_empty() || w.steps.iter().any(|s| s.state != "done");
    match w.ended {
        Some(End::Done | End::Limit) if sign_in(d, t, w, &from) => {}
        // Its turn's steps or time were up, with work left: it goes on.
        Some(End::Limit) if open && w.tries < MAX_TRIES && !capped(d, &w.key) => go_on(d, t, w),
        // It waits for the answer to what it asked.
        Some(End::Done | End::Limit) if w.question.is_some() => {}
        // The judge flagged that conversation: nothing of it goes into the one that asked.
        Some(End::Done | End::Limit) if suspect(d, &w.key) => unchecked(d, t, &from),
        Some(End::Done | End::Limit) => ask_look(d, t, &from),
        Some(End::Stopped) => over(d, t, TaskState::Detenida, "stopped by the person"),
        Some(End::Failed) if w.tries < MAX_TRIES => {
            if now >= w.next_ms {
                go_on(d, t, w);
            }
        }
        Some(End::Failed | End::Withheld) => {
            over(d, t, TaskState::ListoParaTi, "it could not be finished");
            let title = sanitize::line(&t.title);
            tell(
                d,
                &from,
                &tr!(
                    "No pude terminar «{title}». Dime que siga con eso y lo retomo",
                    "I could not finish «{title}». Tell me to go on with it and I take it up again"
                ),
            );
        }
        // Its process died and said nothing.
        None => change(d, &t.id, |_, w| keep(w, End::Failed, now)),
    }
}

/// What who does `t` asked goes to conversation `from`, which asked for the task. When that turn
/// ended with no answer, and left it to nobody, they decide; nothing of a flagged conversation goes.
fn consult(d: &Dirs, t: &Task, w: &Work, from: &str, now: i64) {
    let Some(q) = w.question.as_ref().filter(|q| !q.person) else {
        return;
    };
    if chat::reviewing(d, from, &t.id) {
        return;
    }
    let flagged = suspect(d, &w.key);
    if !flagged && !q.put {
        if now >= q.next_ms {
            change(d, &t.id, |_, w| {
                if let Some(q) = &mut w.question {
                    q.put = true;
                }
            });
            if let Err(e) = chat::ask_look(d, from, &t.id) {
                eprintln!("clio: the question of task {} did not go: {e}", t.id);
            }
        }
        return;
    }
    // Answered, or left for the person, since `t` was read: not this.
    let mut none = false;
    change(d, &t.id, |_, w| {
        none = w.question.as_ref().is_some_and(|q| !q.person);
        if none {
            w.question = None;
        }
    });
    if none
        && !flagged
        && let Err(e) = chat::hand(d, &w.key, &t.channel, NO_ANSWER, Some(Go::More))
    {
        eprintln!("clio: task {} was not told to decide: {e}", t.id);
    }
}

/// A limit on what is spent stopped it (S-47): nothing goes on there until the person says so. The
/// turn's own steps and time only end the turn, and one that cannot be read holds it.
fn capped(d: &Dirs, key: &str) -> bool {
    channel_head(d, key).is_some_and(|(run, _)| {
        let dir = d.runs.join(run);
        dir.join(STOPPED).exists() && !kept_stop(&dir).is_some_and(Stop::of_the_turn)
    })
}

fn suspect(d: &Dirs, key: &str) -> bool {
    channel_head(d, key).is_some_and(|(run, _)| super::pending::suspect_run(d, &run))
}

fn waits_for_wake(d: &Dirs, t: &Task) -> bool {
    (t.wake.as_deref())
        .and_then(|id| wakes::get(&away::wakes_dir(d), id))
        .is_some_and(|w| w.state == WakeState::Waiting)
}

/// A sign-in of the person's is due there: they are told once where they ask for it.
fn sign_in(d: &Dirs, t: &Task, w: &Work, from: &str) -> bool {
    let due = chat::due_sign_ins(d, &w.key);
    if due.is_empty() {
        return false;
    }
    if t.state != TaskState::ListoParaTi {
        change(d, &t.id, |t, _| t.state = TaskState::ListoParaTi);
        let (title, names) = (sanitize::line(&t.title), sanitize::line(&due.join(", ")));
        tell(
            d,
            from,
            &tr!(
                "Para seguir con «{title}» falta que entres a {names}: ábrela en Tareas",
                "To go on with «{title}» you have to sign in to {names}: open it in Tasks"
            ),
        );
    }
    true
}

/// It goes on from where it was.
fn go_on(d: &Dirs, t: &Task, w: &Work) {
    // A turn of Clio's own is not run while a stop is kept: the turn's own is over with it.
    if let Some((run, _)) = channel_head(d, &w.key)
        && !capped(d, &w.key)
    {
        let _ = std::fs::remove_file(d.runs.join(run).join(STOPPED));
    }
    change(d, &t.id, |_, w| (w.phase, w.ended) = (Phase::Queued, None));
    if let Err(e) = chat::hand(d, &w.key, &t.channel, "", Some(Go::On)) {
        eprintln!("clio: task {} did not go on: {e}", t.id);
    }
}

/// Its result goes to be looked at where it was asked for.
fn ask_look(d: &Dirs, t: &Task, from: &str) {
    change(d, &t.id, |_, w| {
        if w.phase != Phase::Reviewing {
            (w.phase, w.tries) = (Phase::Reviewing, 0);
            w.cut = w.ended == Some(End::Limit);
        }
        w.ended = None;
    });
    if let Err(e) = chat::ask_look(d, from, &t.id) {
        eprintln!("clio: task {} is not looked at yet: {e}", t.id);
    }
}

/// The turn that looked at it ended, or never was, and it is not settled.
fn unsettled(d: &Dirs, t: &Task, w: &Work, from: &str, now: i64) {
    match w.ended {
        // It was dropped with what waited there, or its process died.
        None => return change(d, &t.id, |_, w| keep(w, End::Failed, now)),
        Some(End::Failed) if w.tries < MAX_TRIES => {
            if now >= w.next_ms {
                ask_look(d, t, from);
            }
            return;
        }
        _ => {}
    }
    unchecked(d, t, from);
}

/// The person is told that `t` is done and that nobody checked it, whatever was said of it.
fn unchecked(d: &Dirs, t: &Task, from: &str) {
    over(d, t, TaskState::ListoParaTi, "its result was not checked");
    let title = sanitize::line(&t.title);
    tell(
        d,
        from,
        &tr!(
            "«{title}» está terminada, pero no alcancé a revisarla: ábrela en Tareas",
            "«{title}» is done, but I could not check it: open it in Tasks"
        ),
    );
}

/// Nobody is on it any more.
fn over(d: &Dirs, t: &Task, state: TaskState, why: &str) {
    change(d, &t.id, |t, w| {
        (w.phase, w.question) = (Phase::Over, None);
        t.state = state;
        t.say(now_ms(), why);
    });
}

/// Said in channel `from`'s chat, and where the person is.
fn tell(d: &Dirs, from: &str, text: &str) {
    chat::note(d, from, text);
    away::tell(d, from, text);
}

/// What a line of the board says of who is on it.
pub(crate) fn word(w: &Work) -> Option<String> {
    let (n, of) = w.progress();
    Some(match w.phase {
        Phase::Queued | Phase::Working if w.asks_person() => {
            tr!("espera tu respuesta", "waits for your answer")
        }
        Phase::Queued => tr!("en fila", "in line"),
        Phase::Working if of > 0 => tr!("trabajando · {n} de {of}", "working · {n} of {of}"),
        Phase::Working => tr!("trabajando", "working"),
        Phase::Reviewing => tr!("revisando", "checking"),
        Phase::Over => return None,
    })
}
