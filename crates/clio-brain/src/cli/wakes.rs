//! `clio wakes` and the chat's `/wakes` (S-82): every wake Clio set, in every conversation, with
//! its conversation's title; the person cancels one, or reads its note. All of it is the person's
//! own command (`clio_toolhost::ask::persons_own`): a note may hold what another conversation
//! read, so the model's `bash` never reads it.

use clio_toolhost::wakes::{self, Wake, WakeState};

use super::Res;
use super::away::{local_stamp, title, wakes_dir};
use super::home::Dirs;
use super::tui::commands::Modal;
use super::tui::sanitize;

/// One line per wake, oldest first: id, name, when (local time), state, its conversation.
pub fn lines(d: &Dirs) -> Vec<String> {
    let all = wakes::list(&wakes_dir(d));
    if all.is_empty() {
        return vec!["no wakes".into()];
    }
    all.iter().map(|w| line(d, w)).collect()
}

fn line(d: &Dirs, w: &Wake) -> String {
    let state = match &w.state {
        WakeState::Waiting => "waiting".to_owned(),
        WakeState::Fired { at_ms } => format!("ran {}", local_stamp(*at_ms)),
        WakeState::Dropped { why } => format!("dropped: {}", sanitize::line(why)),
        WakeState::Cancelled => "cancelled".to_owned(),
    };
    format!(
        "{} · {} · {} · {state} · «{}»",
        w.id,
        sanitize::line(&w.name),
        local_stamp(w.at_ms),
        title(d, &w.run)
    )
}

/// Cancels wake `id`: what to say.
fn cancel(d: &Dirs, id: &str) -> Result<String, String> {
    wakes::cancel(&wakes_dir(d), id).map(|w| format!("wake «{}» cancelled", w.name))
}

/// `clio wakes [list | cancel <id> | show <id>]`.
pub fn cmd(d: &Dirs, args: &[String]) -> Res<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] | ["list"] => {
            for l in lines(d) {
                println!("{l}");
            }
        }
        ["cancel", id] => println!("{}", cancel(d, id)?),
        ["show", id] => {
            let w =
                wakes::get(&wakes_dir(d), id).ok_or_else(|| format!("there is no wake «{id}»"))?;
            println!("{}\nnote:\n{}", line(d, &w), sanitize::multiline(&w.note));
        }
        _ => return Err("clio wakes [list | cancel <id> | show <id>]".into()),
    }
    Ok(())
}

/// `/wakes [cancel <id>]`: the list, after the cancel.
pub fn chat_command(d: &Dirs, args: &str) -> Result<Modal, String> {
    let foot = match args.split_whitespace().collect::<Vec<_>>().as_slice() {
        [] => None,
        ["cancel", id] => Some(cancel(d, id)?),
        _ => return Err("/wakes, or /wakes cancel <id>".into()),
    };
    let mut m = Modal::text("wakes", lines(d));
    m.foot = foot.or_else(|| Some("/wakes cancel <id> · clio wakes show <id> reads a note".into()));
    Ok(m)
}
