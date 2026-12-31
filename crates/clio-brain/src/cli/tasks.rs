//! `clio tasks`, the chat's `/tareas` and the page's `/api/tasks` (S-89): the person's board, of
//! every conversation. The person reads a task, and closes one as done or cancelled (its wake, if
//! it still waits, is cancelled with it). All of it is the person's own command
//! (`clio_toolhost::ask::persons_own`): only the person closes a task.

use std::path::PathBuf;

use clio_toolhost::tasks::{self, Task, TaskState};
use clio_toolhost::wakes;

use super::Res;
use super::away::{local_stamp, wakes_dir};
use super::home::Dirs;
use super::tui::commands::Modal;
use super::tui::sanitize;
use super::words::pick;
use crate::tr;

/// Where the tasks are kept (beside the wakes).
pub fn dir(d: &Dirs) -> PathBuf {
    tasks::beside(&wakes_dir(d))
}

/// The open tasks, those waiting for the person first, then by their last change, newest first.
pub fn open(d: &Dirs) -> Vec<Task> {
    let mut all: Vec<Task> = tasks::list(&dir(d))
        .into_iter()
        .filter(|t| t.state != TaskState::Cerrada)
        .collect();
    all.sort_by_key(|t| (t.state != TaskState::ListoParaTi, -t.updated_ms));
    all
}

/// A state as the person reads it.
pub fn state_word(s: TaskState) -> &'static str {
    match s {
        TaskState::Trabajando => pick("trabajando", "working"),
        TaskState::ListoParaTi => pick("listo para ti", "ready for you"),
        TaskState::Detenida => pick("detenida", "on hold"),
        TaskState::Siguiente => pick("siguiente", "next"),
        TaskState::Resuelta => pick("resuelta", "resolved"),
        TaskState::Cerrada => pick("cerrada", "closed"),
    }
}

/// One line of a task: id, state, title, when it is due, what waits for the person's yes.
pub(crate) fn line(t: &Task) -> String {
    let mut s = format!(
        "{} · {} · {}",
        t.id,
        state_word(t.state),
        sanitize::line(&t.title)
    );
    if let Some(on) = t.work.as_ref().and_then(super::task_work::word) {
        s.push_str(&format!(" · {on}"));
    }
    if let Some(due) = t.due_ms {
        s.push_str(&tr!(" · para {}", " · due {}", local_stamp(due)));
    }
    if !t.pending.is_empty() {
        s.push_str(&tr!(
            " · espera tu visto bueno: {}",
            " · waits for your yes: {}",
            t.pending.join(", ")
        ));
    }
    s
}

/// One line per open task; `all`: the closed ones too, oldest first. Then Clio's open suggestions
/// (S-85), under their own heading: they are not tasks until the person starts one.
pub fn lines(d: &Dirs, all: bool) -> Vec<String> {
    let shown = if all { tasks::list(&dir(d)) } else { open(d) };
    let mut out: Vec<String> = if shown.is_empty() {
        vec![pick("no hay tareas", "no tasks").into()]
    } else {
        shown.iter().map(line).collect()
    };
    let ideas = super::suggestions::open(d);
    if !ideas.is_empty() {
        out.push(String::new());
        out.push(
            pick(
                "Sugerencias de Clio (no son tareas: /start N la empieza)",
                "Clio's suggestions (not tasks: /start N starts one)",
            )
            .into(),
        );
        out.extend(ideas.iter().map(super::suggestions::line));
    }
    out
}

/// The person closes task `id`, as done or as cancelled: what to say. Its wake, if it still
/// waits, is cancelled.
pub(crate) fn close(d: &Dirs, id: &str, done: bool) -> Res<String> {
    let why = if done {
        "done by the person"
    } else {
        "cancelled by the person"
    };
    let t = tasks::close(&dir(d), id, why, super::now_ms())?;
    if let Some(w) = &t.wake
        && wakes::get(&wakes_dir(d), w).is_some_and(|w| w.state == wakes::WakeState::Waiting)
    {
        let _ = wakes::cancel(&wakes_dir(d), w);
    }
    let title = sanitize::line(&t.title);
    Ok(if done {
        tr!("tarea «{}» hecha", "task «{}» done", title)
    } else {
        tr!("tarea «{}» cancelada", "task «{}» cancelled", title)
    })
}

/// A task whole: its line, note and history.
fn show(d: &Dirs, id: &str) -> Res<String> {
    let t = tasks::get(&dir(d), id)
        .ok_or_else(|| tr!("no hay ninguna tarea «{id}»", "there is no task «{id}»"))?;
    let mut out = vec![line(&t)];
    if !t.note.is_empty() {
        out.push(pick("nota:", "note:").into());
        out.push(sanitize::multiline(&t.note));
    }
    if let Some(a) = &t.ask {
        out.push(tr!("pregunta: {}", "asks: {}", sanitize::line(&a.question)));
    }
    for e in &t.log {
        out.push(format!(
            "{} · {}",
            local_stamp(e.at_ms),
            sanitize::line(&e.text)
        ));
    }
    Ok(out.join("\n"))
}

/// `clio tasks [list [--all] | show <id> | done <id> | cancel <id>]`.
pub fn cmd(d: &Dirs, args: &[String]) -> Res<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["list"] => lines(d, false).iter().for_each(|l| println!("{l}")),
        ["list", "--all"] => lines(d, true).iter().for_each(|l| println!("{l}")),
        ["show", id] => println!("{}", show(d, id)?),
        ["done", id] => println!("{}", close(d, id, true)?),
        ["cancel", id] => println!("{}", close(d, id, false)?),
        _ => return Err("clio tasks [list [--all] | show <id> | done <id> | cancel <id>]".into()),
    }
    Ok(())
}

/// `/tareas [done <id> | cancel <id> | show <id>]`: the list, after the change.
pub fn chat_command(d: &Dirs, args: &str) -> Result<Modal, String> {
    let foot = match args.split_whitespace().collect::<Vec<_>>().as_slice() {
        [] => None,
        ["show", id] => {
            return Ok(Modal::text(
                pick("tarea", "task"),
                show(d, id)?.lines().map(str::to_owned).collect(),
            ));
        }
        ["done", id] => Some(close(d, id, true)?),
        ["cancel", id] => Some(close(d, id, false)?),
        _ => {
            return Err(pick(
                "/tareas, o /tareas done|cancel|show <id>",
                "/tasks, or /tasks done|cancel|show <id>",
            )
            .into());
        }
    };
    let mut m = Modal::text(pick("tareas", "tasks"), lines(d, false));
    m.foot = foot.or_else(|| {
        Some(
            pick(
                "/tareas done <id> · /tareas cancel <id> · /tareas show <id>",
                "/tasks done <id> · /tasks cancel <id> · /tasks show <id>",
            )
            .into(),
        )
    });
    Ok(m)
}

/// A task for the page: its texts cleaned for a screen.
pub(crate) fn json_of(t: &Task) -> serde_json::Value {
    serde_json::json!({
        "id": t.id,
        "title": sanitize::line(&t.title),
        "note": sanitize::multiline(&t.note),
        "state": t.state.name(),
        "said": state_word(t.state),
        "channel": sanitize::line(&t.channel),
        "by": t.by,
        "aside": t.aside(),
        "due_ms": t.due_ms,
        "wake": t.wake,
        "pending": t.pending,
        "ask": t.ask.as_ref().map(|a| serde_json::json!({
            "question": sanitize::line(&a.question),
            "options": a.options.iter().map(|o| sanitize::line(o)).collect::<Vec<_>>(),
            "recommended": sanitize::line(&a.recommended),
        })),
        // Done apart (S-100): who is on it, its steps, and what the look at its result said.
        "work": t.work.as_ref().map(|w| serde_json::json!({
            "key": w.key,
            "phase": w.phase,
            "asks": w.on() && w.asks_person(),
            "steps": w.steps.iter().map(|s| serde_json::json!({
                "text": sanitize::line(&s.text),
                "state": s.state,
            })).collect::<Vec<_>>(),
            "checked": w.checked.iter().map(|l| sanitize::line(l)).collect::<Vec<_>>(),
            "unchecked": w.unchecked.iter().map(|l| sanitize::line(l)).collect::<Vec<_>>(),
        })),
        "run": t.run,
        "created_ms": t.created_ms,
        "updated_ms": t.updated_ms,
        "log": t.log.iter().map(|e| serde_json::json!({
            "at_ms": e.at_ms,
            "text": sanitize::line(&e.text),
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use clio_toolhost::tasks::By;

    fn dirs() -> (tempfile::TempDir, Dirs) {
        let t = tempfile::tempdir().unwrap();
        let d = super::super::services::tests::dirs_in(t.path());
        (t, d)
    }

    fn put(d: &Dirs, title: &str, state: TaskState, now: i64) -> Task {
        tasks::add(&dir(d), Task::new(title, "r1", state, By::Person), now).unwrap()
    }

    // S-89: waiting for the person comes first, then the newest; closed ones only when asked.
    #[test]
    fn the_list_puts_what_waits_for_the_person_first() {
        let (_t, d) = dirs();
        assert_eq!(lines(&d, false), [pick("no hay tareas", "no tasks")]);
        put(&d, "old", TaskState::Trabajando, 1);
        put(&d, "new", TaskState::Siguiente, 2);
        put(&d, "yours", TaskState::ListoParaTi, 0);
        put(&d, "gone", TaskState::Trabajando, 3);
        close(&d, "t4", true).unwrap();
        let ids: Vec<_> = open(&d).into_iter().map(|t| t.id).collect();
        assert_eq!(ids, ["t3", "t2", "t1"]);
        assert_eq!(lines(&d, true).len(), 4);
        assert!(lines(&d, false).iter().all(|l| !l.contains("gone")));
    }

    // S-89: a title is cleaned for the terminal; the line says what waits for the person.
    #[test]
    fn a_line_is_clean_and_says_what_waits() {
        let mut t = Task::new(
            "pay\u{1b}[2J the rent",
            "r1",
            TaskState::ListoParaTi,
            By::Clio,
        );
        t.id = "t7".into();
        t.pending = vec!["ab12".into()];
        let l = line(&t);
        assert!(!l.contains('\u{1b}'), "{l:?}");
        assert!(l.starts_with("t7 · "), "{l}");
        assert!(l.contains("ab12"), "{l}");
    }

    /// A suggestion of Clio's (S-85), as `suggest_add` leaves it.
    fn idea(d: &Dirs, title: &str) {
        let s = clio_toolhost::suggest::Suggestion {
            id: 0,
            title: title.into(),
            why: "it\u{1b}[2J saves time".into(),
            prompt: format!("do {title}"),
            at_ms: 1,
            run: "r1".into(),
            hidden_ms: None,
            started_ms: None,
        };
        clio_toolhost::suggest::add(&super::super::suggestions::file(d), s, 1).unwrap();
    }

    // S-85 S-89 (plan 2026-12-20, fase 3b): the board lists Clio's suggestions after the tasks,
    // under a heading that says they are not tasks, cleaned; none, no heading. A task that waits
    // for the person shows what it asks.
    #[test]
    fn the_board_shows_suggestions_apart_and_what_a_task_asks() {
        let (_t, d) = dirs();
        assert_eq!(lines(&d, false).len(), 1, "no tasks, no heading");
        idea(&d, "back up the photos");
        let l = lines(&d, false);
        assert_eq!(l[0], pick("no hay tareas", "no tasks"));
        assert!(l[2].contains("not tasks: /start N"), "{l:?}");
        assert!(l[3].starts_with("1 · back up the photos — it"), "{l:?}");
        assert!(!l[3].contains('\u{1b}'), "{l:?}");
        assert_eq!(open(&d).len(), 0, "a suggestion is no task");
        tasks::pending_saved(&dir(&d), "ab12", "r1", "exec", None, 1);
        let s = show(&d, "t1").unwrap();
        assert!(
            s.contains("asks: ab12 wait for your yes: approve or reject them"),
            "{s}"
        );
        let j = json_of(&tasks::get(&dir(&d), "t1").unwrap());
        assert_eq!(
            j["ask"]["options"],
            serde_json::json!(["approve", "reject"])
        );
    }

    // S-89: closing a task cancels its wake that still waits, and a closed one is not closed again.
    #[test]
    fn closing_a_task_cancels_its_waiting_wake() {
        let (_t, d) = dirs();
        let now = super::super::now_ms();
        let w = wakes::set(
            &wakes_dir(&d),
            wakes::Wake {
                id: String::new(),
                name: "call-ana".into(),
                run: "r1".into(),
                session: "s1".into(),
                at_ms: now + 3_600_000,
                until_ms: None,
                note: "call Ana".into(),
                created_ms: 0,
                chain: 0,
                from: None,
                state: wakes::WakeState::Waiting,
            },
            now,
        )
        .unwrap();
        tasks::hold_for_wake(&dir(&d), None, (&w.id, &w.name), "r1", w.at_ms, now).unwrap();
        assert!(close(&d, "t1", false).unwrap().contains("call-ana"));
        assert_eq!(
            wakes::get(&wakes_dir(&d), &w.id).unwrap().state,
            wakes::WakeState::Cancelled
        );
        let t = tasks::get(&dir(&d), "t1").unwrap();
        assert_eq!(t.state, TaskState::Cerrada);
        assert!(t.log.iter().any(|e| e.text == "cancelled by the person"));
        assert!(close(&d, "t1", true).is_err());
        assert!(close(&d, "t9", true).is_err());
    }
}
