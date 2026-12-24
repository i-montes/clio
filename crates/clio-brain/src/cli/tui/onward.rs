//! Clio carries on by herself (design 2026-11-29, section 3). A turn that ends with the model's
//! own checklist open, or that the anti-loop stopped, arms `onward`; once the chat is idle and
//! nothing waits for the person, ONE turn with a fixed request goes on (`Cmd::ChatOnward`), at
//! most `MAX_ONWARD` in a row for one message of the person's. The request never quotes the
//! list: its items are the model's, and outside text can have put them there (S-05, S-55).

use clio_brain::control::Stop;
use clio_brain::pi::rpc::RunSummary;

use super::app::{App, Cmd, Screen, chat_waits};
use super::chat::Item;
use super::todo::Status;
use crate::cli::chat::Why;

/// Turns Clio starts by herself in a row for one message of the person's (S-47).
pub const MAX_ONWARD: u8 = 3;
/// The same under bypass, where items waiting no longer hold her (S-47). Counted apart from the
/// turns after approvals and acts (`approvals::MAX_AUTO_TURNS`) and a review of each turn that
/// changed something: one message of the person's can bring about 30 turns, each with its own
/// limits.
pub const MAX_ONWARD_BYPASS: u8 = 12;

/// How many turns in a row she may start by herself.
pub fn max_onward(bypass: bool) -> u8 {
    if bypass {
        MAX_ONWARD_BYPASS
    } else {
        MAX_ONWARD
    }
}

/// What the chat says when she stops going on by herself after `turns` turns: her checklist is
/// still open, or the anti-loop stopped her again.
pub fn stopped_text(why: Why, turns: u8) -> String {
    match why {
        Why::Checklist => crate::tr!(
            "Clio siguió sola {turns} veces y su lista de tareas sigue abierta: di «sigue» para continuar",
            "Clio went on by herself {turns} times and her checklist is still open: say \"go on\" to continue"
        ),
        Why::Repeats => crate::tr!(
            "Clio siguió sola {turns} veces y luego el antibucle la detuvo: di «sigue» y se le pide ir por otro camino",
            "Clio went on by herself {turns} times and then the anti-loop stopped her: say \"go on\" and she is told to go another way"
        ),
        Why::Resume => crate::tr!(
            "Clio retomó {turns} veces el turno que se cortó y aún no termina: di «sigue» para continuar",
            "Clio resumed the turn that was cut {turns} times and it is still not done: say \"go on\" to continue"
        ),
        Why::TaskMissing => crate::tr!(
            "Clio siguió sola {turns} veces: di «sigue» para continuar",
            "Clio went on by herself {turns} times: say \"go on\" to continue"
        ),
    }
}

/// The chat's line for the turn that puts long work on the person's board.
pub fn note_task(n: u8, max: u8) -> String {
    crate::tr!(
        "Clio anota en tu tablero lo que pediste ({n} de {max})",
        "Clio puts what you asked on your board ({n} of {max})"
    )
}

/// The chat's line for an onward turn of the checklist (`n` of `max`).
pub fn note(n: u8, max: u8) -> String {
    crate::tr!(
        "Clio sigue con su lista de tareas ({n} de {max})",
        "Clio goes on with her checklist ({n} of {max})"
    )
}

/// The chat's line for an onward turn after the anti-loop stopped the last one.
pub fn note_repeats(n: u8, max: u8) -> String {
    crate::tr!(
        "Clio sigue por otro camino tras el antibucle ({n} de {max})",
        "Clio goes on another way after the anti-loop ({n} of {max})"
    )
}

/// The chat's line for a turn that resumes one a restart cut.
pub fn note_resume(n: u8, max: u8) -> String {
    crate::tr!(
        "Clio retoma el turno que se cortó ({n} de {max})",
        "Clio resumes the turn that was cut ({n} of {max})"
    )
}

/// The chat's onward state (one session's).
#[derive(Debug, Default)]
pub struct Onward {
    /// The last turn left work to go on with, and why.
    pub armed: Option<Why>,
    /// Onward turns since the person's last message; `u8::MAX` once the stop was said.
    pub turns: u8,
    /// The person's last message was a stop (`stops`): its turn arms nothing.
    pub stopped: bool,
    /// A cap stopped a turn since the person's last message (not the anti-loop: `Stop::Repeats`
    /// keeps its own turn): Clio starts no turn by herself until they write (S-47).
    pub capped: bool,
    /// While it `holds`, the chat said that what Clio did waits for the person (`ACTS_HELD`).
    pub held_said: bool,
    /// The tool host was told the turns are Clio's own (`Cmd::OwnTurn`): the person's next
    /// message ends that (S-54).
    pub own: bool,
    /// The next turn to settle is the one the person's message started (`arm` takes it): the
    /// board's net (`Why::TaskMissing`) looks at that turn only.
    pub person: bool,
}

impl Onward {
    /// Clio starts no turn by herself: a cap stopped a turn, or the person's last message was a
    /// stop. What such a turn would carry waits for their next message.
    pub fn holds(&self) -> bool {
        self.capped || self.stopped
    }

    /// The state a message of the person's (`text`) starts: the count from zero, nothing armed,
    /// and held for its turn when the message is a stop.
    pub fn after(text: &str) -> Self {
        Self {
            stopped: stops(text),
            person: true,
            ..Self::default()
        }
    }
}

/// Calls in one turn from which its work counts as long for the board's net (`untracked`).
pub const TASK_CALLS: u32 = 8;

/// The board's net (plan 2026-12-20, fase 3b, S-89): the turn that just settled (the chat's tool
/// rows after the person's last message, `calls` in all) did work that takes time or must be come
/// back to, and nothing put it on the board. Long: it kept a checklist (`todo_write`, 3 steps or
/// more), handed work to `subagent`, looked at a background command (`job_output`, `job_stop`)
/// or made `TASK_CALLS` calls or more. On the board: it touched a task tool, set a wake or set
/// something aside (both make their own task).
fn untracked(items: &[Item], calls: u32) -> bool {
    use super::chat::ToolState;
    let since = items
        .iter()
        .rposition(|i| matches!(i, Item::User(_)))
        .map_or(0, |i| i + 1);
    let tools: Vec<(&str, ToolState)> = items[since..]
        .iter()
        .filter_map(|i| match i {
            Item::Tool { name, state, .. } => Some((name.as_str(), *state)),
            _ => None,
        })
        .collect();
    let tracked = tools
        .iter()
        .any(|(n, s)| n.starts_with("task_") || *n == "wake_set" || *s == ToolState::SetAside);
    let long = calls >= TASK_CALLS
        || tools
            .iter()
            .any(|(n, _)| ["todo_write", "subagent", "job_output", "job_stop"].contains(n));
    long && !tracked
}

/// A message of the person's that stops the task: trimmed and lower-cased, with the punctuation
/// at its ends dropped, it is exactly one of these phrases, or it begins with one followed at once
/// by a punctuation mark ("para, no sigas", "stop. wait"). A listed word that opens a request
/// ("para que funcione…", "wait for the build…") is a task, not a stop: the onward request and the
/// prompt tell the model to rewrite or close its list when the person changed the task.
pub fn stops(text: &str) -> bool {
    const STOPS: [&str; 24] = [
        "stop",
        "stop it",
        "stop please",
        "please stop",
        "wait",
        "wait a moment",
        "hold on",
        "cancel",
        "halt",
        "enough",
        "para",
        "para ya",
        "para por favor",
        "detente",
        "detente por favor",
        "alto",
        "espera",
        "espera un momento",
        "un momento",
        "cancela",
        "basta",
        "ya no",
        "déjalo",
        "dejalo",
    ];
    const MARKS: [char; 6] = [',', '.', '!', ';', ':', '…'];
    let text = text.trim().to_lowercase();
    let text = text.trim_start_matches(|c: char| c == '¡' || c.is_whitespace());
    let whole = text
        .trim_end_matches(|c: char| MARKS.contains(&c) || c.is_whitespace())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    STOPS
        .iter()
        .any(|w| whole == *w || text.strip_prefix(w).is_some_and(|r| r.starts_with(MARKS)))
}

/// A turn settled with `s`: arms an onward turn when it was not aborted, did not fail at the
/// provider (`errors`: more turns would fail the same), did not ask the person anything, did not
/// follow a stop of the person's (`Onward::stopped`), and either the anti-loop stopped it or it
/// ended with the list open. Any other stop
/// arms nothing: a cap hands control back to the person. A turn that ran nothing (`handled`)
/// leaves what was armed; past the bound, nothing is armed until the person writes.
pub fn arm(app: &mut App, s: &RunSummary) {
    if s.handled {
        return;
    }
    let host = app.host;
    let c = &mut app.chat;
    c.onward.capped |= s.stopped.is_some_and(|s| s != Stop::Repeats);
    let open = c.todo.iter().any(|(st, _)| *st != Status::Done);
    // The bound is the chat's: the person aborted, or stopped it, or the stop was already said.
    let capped = c.aborting || c.onward.stopped || c.onward.turns == u8::MAX;
    // Once for each message of the person's, and only where the board is (host mode): the turn
    // that settles first after it. `next` (the driver with nobody at the chat) never arms it.
    let person = std::mem::take(&mut c.onward.person);
    let fine = next(s, true, capped) == Some(Why::Checklist);
    c.onward.armed = if person && host && fine && untracked(&c.items, s.tool_calls) {
        Some(Why::TaskMissing)
    } else {
        next(s, open, capped)
    };
}

/// What goes on after a turn settled with `s` (`open`: its checklist has an item not done):
/// nothing when it was aborted, failed at the provider (`errors`), asked the person something, or
/// a bound of the caller's already holds (`capped`: the person's stop, the cap on the turns in
/// a row, an abort); the anti-loop's stop goes on another way, an open list goes on with it, any
/// other stop (a cap) hands control back. The chat (`arm`) and a driver with nobody at the chat
/// decide with this.
pub fn next(s: &RunSummary, open: bool, capped: bool) -> Option<Why> {
    if s.aborted || capped || !s.errors.is_empty() || asks(&s.text) {
        return None;
    }
    match s.stopped {
        Some(Stop::Repeats) => Some(Why::Repeats),
        None if open => Some(Why::Checklist),
        _ => None,
    }
}

/// The model's last text asks the person something: a `¿`, or a question mark (`?`, `？`, `؟`)
/// that ends no word or address in the middle, anywhere in its prose (`prose`): a question with
/// statements after it, a list of questions, `_Shall I go on?_`, `Open https://example.com/docs?`,
/// `Really?!?`. It errs toward asking: a rhetorical question holds the turn too (the person then
/// says one word); the other error would act over a question nobody answered.
fn asks(text: &str) -> bool {
    // A `?` followed by what goes on with a word or an address (`a?q=1`, `is_ok?_x`) asks
    // nothing; marks of emphasis right after it (`?_`, `?**`, `?~~`) do not count as that.
    let goes_on = |c: char| c.is_alphanumeric() || "=&/_-%#+~@".contains(c);
    let text: Vec<char> = prose(text).chars().collect();
    text.iter().enumerate().any(|(i, &c)| {
        c == '¿'
            || (matches!(c, '?' | '？' | '؟')
                && text[i + 1..]
                    .iter()
                    .find(|n| !"_*~".contains(**n))
                    .is_none_or(|n| !goes_on(*n)))
    })
}

/// The model's text with only its prose: no fenced code block, no inline code, and no blockquote
/// line (`>` first: it quotes someone). A fence or a backtick that is never closed leaves the rest
/// as prose.
fn prose(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    // Fenced blocks: from a ``` to the next one.
    while let Some(i) = rest.find("```") {
        let Some(j) = rest[i + 3..].find("```") else {
            break;
        };
        out.push_str(&rest[..i]);
        rest = &rest[i + 3 + j + 3..];
    }
    out.push_str(rest);
    // Inline code: from a backtick to the next one on the same line.
    out.lines()
        .filter(|l| !l.trim_start().starts_with('>'))
        .map(|l| {
            let mut kept = String::new();
            let mut rest = l;
            while let Some(i) = rest.find('`') {
                let Some(j) = rest[i + 1..].find('`') else {
                    break;
                };
                kept.push_str(&rest[..i]);
                rest = &rest[i + 1 + j + 1..];
            }
            kept.push_str(rest);
            kept
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The chat is idle and nothing waits for the person: the onward turn goes, or, at the bound,
/// the chat says so once. What else Clio starts by herself (the approvals', a window's summary,
/// a review's findings) goes first; a message being typed, a box, a menu or a notice holds it.
pub fn deliver(app: &mut App) -> Vec<Cmd> {
    let Some(why) = app.chat.onward.armed else {
        return vec![];
    };
    if !idle(app) {
        return vec![];
    }
    let c = &mut app.chat;
    c.onward.armed = None;
    if c.onward.turns >= max_onward(c.approvals.bypass) {
        // Said once: nothing more goes on, nor is said, until the person writes.
        let said = stopped_text(why, c.onward.turns);
        c.onward.turns = u8::MAX;
        c.items.push(Item::Note(said));
        return vec![];
    }
    // The note and the count wait for the runtime's yes (`started`).
    c.start_turn(app.now_ms);
    vec![Cmd::ChatOnward { why }]
}

/// How often the open chat looks at its conversation's due wakes.
pub const WAKES_EVERY_MS: u64 = 20_000;

/// The open chat's due wakes (S-82): the last look, what it found, the wakes whose note was said.
#[derive(Debug, Default)]
pub struct Wakes {
    pub checked_ms: Option<u64>,
    pub due: Vec<clio_toolhost::wakes::Wake>,
    pub told: std::collections::HashSet<String>,
    /// The name of the wake the runtime is firing (`Cmd::ChatWake`), until it answers.
    pub firing: Option<String>,
    /// The rounds' findings the last look counted (S-84), for a news turn.
    pub news: usize,
}

/// The chat is idle and nothing waits for the person, nor goes first: what Clio starts by herself
/// (an onward turn, a wake's) may go. On the chat's screen, nothing running, asked, answered or
/// checked, no review or finding due, nothing typed, no menu, box or notice.
pub fn idle(app: &App) -> bool {
    let (c, a) = (&app.chat, &app.chat.approvals);
    !(app.screen != Screen::Chat
        || chat_waits(app)
        || a.check
        || a.checking
        || c.review.running.is_some()
        || (a.waiting > 0 && !a.bypass)
        || a.answered
        || a.acted
        || a.summary
        || a.suspect
        || c.review.findings.is_some()
        || c.review.changed
        || c.review.judging
        || c.failed.is_some()
        || !c.input.is_empty()
        || c.menu.is_some()
        || app.modal.is_some()
        || app.notice.is_some())
}

/// What the chat says, once per wake, when one is due while the person types.
pub fn wake_due_note(name: &str) -> String {
    crate::tr!(
        "le toca al despertar «{name}»: corre cuando envíes o vacíes la línea",
        "wake «{name}» is due: it runs when you send or clear the line"
    )
}

/// A tick: the chat open on the screen looks at its conversation's due wakes every
/// `WAKES_EVERY_MS`, once its opening is done (a turn a restart cut goes first) and while nothing
/// runs or asks (`chat_waits`).
pub fn check_wakes(app: &mut App) -> Option<Cmd> {
    if !app.pi || app.screen != Screen::Chat || chat_waits(app) {
        return None;
    }
    let c = &mut app.chat;
    if c.wakes
        .checked_ms
        .is_some_and(|t| app.now_ms < t.saturating_add(WAKES_EVERY_MS))
    {
        return None;
    }
    c.wakes.checked_ms = Some(app.now_ms);
    Some(Cmd::CheckWakes {
        run: c.session_id.clone(),
    })
}

/// How often the open chat looks for what the page left for its channel.
pub const WEB_EVERY_MS: u64 = 1000;

/// A tick: the person's host-mode chat, open and with nothing running or asked (`chat_waits`, a
/// card), looks every `WEB_EVERY_MS` for what the page left for its channel: the terminal is the
/// channel's one runner while it holds it, so the page's messages are its next turn.
pub fn check_web(app: &mut App) -> Option<Cmd> {
    if !app.pi
        || !app.host
        || chat_waits(app)
        || app.chat.failed.is_some()
        || app.chat.approvals.card.is_some()
    {
        return None;
    }
    let c = &mut app.chat;
    if c.web_ms
        .is_some_and(|t| app.now_ms < t.saturating_add(WEB_EVERY_MS))
    {
        return None;
    }
    c.web_ms = Some(app.now_ms);
    Some(Cmd::WebTake {
        run: c.session_id.clone(),
    })
}

/// What a look found: this conversation's wakes the chat may fire (what is due now), and those
/// the look dropped, said. Another conversation's are never this chat's.
pub fn wakes_due(app: &mut App, wakes: Vec<clio_toolhost::wakes::Wake>) {
    let c = &mut app.chat;
    let (waiting, dropped): (Vec<_>, Vec<_>) = wakes
        .into_iter()
        .filter(|w| w.run == c.session_id)
        .partition(|w| w.state == clio_toolhost::wakes::WakeState::Waiting);
    for w in dropped {
        if let clio_toolhost::wakes::WakeState::Dropped { why } = &w.state {
            c.items
                .push(Item::Note(crate::cli::away::dropped_notice(&w, why)));
        }
    }
    c.wakes.due = waiting;
}

/// The first due wake goes once the chat is idle and no cap or stop of the person's holds Clio's
/// own turns (S-55): a turn of Clio's own until they write. Text in the composer holds it, said
/// once per wake.
pub fn wake(app: &mut App) -> Vec<Cmd> {
    let c = &mut app.chat;
    let Some(w) = c.wakes.due.first() else {
        return vec![];
    };
    if !c.input.is_empty() && app.screen == Screen::Chat && c.wakes.told.insert(w.id.clone()) {
        c.items.push(Item::Note(wake_due_note(&w.name)));
    }
    if !idle(app) || app.chat.onward.holds() {
        return vec![];
    }
    let c = &mut app.chat;
    let w = c.wakes.due.remove(0);
    c.start_turn(app.now_ms);
    c.onward.own = true;
    c.wakes.firing = Some(w.name);
    vec![Cmd::ChatWake {
        run: c.session_id.clone(),
        id: w.id,
    }]
}

/// The rounds' findings the last look counted go in a turn of Clio's own (S-84, S-54), once the
/// chat is idle (a due wake went first), under the person's bypass and with no cap or stop of
/// theirs holding her own turns. Without bypass they wait for the chat's next open, as before.
pub fn news(app: &mut App) -> Vec<Cmd> {
    if app.chat.wakes.news == 0
        || !app.chat.approvals.bypass
        || !idle(app)
        || app.chat.onward.holds()
    {
        return vec![];
    }
    let c = &mut app.chat;
    c.wakes.news = 0;
    c.start_turn(app.now_ms);
    c.onward.own = true;
    vec![Cmd::ChatNews {
        run: c.session_id.clone(),
    }]
}

/// The runtime's answer to `Cmd::ChatWake`: its notes, and, when its turn does not go, the chat
/// idle again.
pub fn wake_fired(app: &mut App, notes: Vec<String>, started: bool) {
    let c = &mut app.chat;
    c.items.extend(notes.into_iter().map(Item::Note));
    let name = c.wakes.firing.take();
    if started {
        if let Some(name) = name {
            c.items.push(Item::Note(crate::tr!(
                "Clio corre su despertar «{name}»",
                "Clio runs her wake «{name}»"
            )));
        }
    } else {
        c.running = false;
        c.approvals.check = true;
    }
}

/// Tells the tool host the turns from now on are Clio's own: a wake's, `chain` wakes into the chain
/// of wakes, or any other. Whether it took it.
pub fn own_turn(s: &dyn crate::cli::chat::Session, chain: Option<u8>) -> bool {
    chain.map_or_else(|| s.own_turn(true), |c| s.own_turn_chain(c))
}

/// `own_turn` for the turn a restart cut, as its mark in `run_dir` says it was: one the person asked
/// for still counts as such (S-81), and a wake's goes on at its place in the chain of wakes.
pub fn own_resume(s: &dyn crate::cli::chat::Session, run_dir: &std::path::Path) -> bool {
    match crate::cli::turn_mark::read(run_dir) {
        Some(m) if m.ordered() => s.ordered_turn(),
        m => own_turn(s, m.and_then(|m| m.chain)),
    }
}

/// Starts the turn a restart cut in the run folder `run_dir` (S-54, S-55, S-81): the tool host is
/// told first that the turn is Clio's own, and only if it took that does the runtime look again
/// (`go_on`). A no anywhere leaves the turns the person's again and the mark gone (the chat says
/// it was cut). Whether the turn may go.
pub fn start_resume(s: &dyn crate::cli::chat::Session, run_dir: &std::path::Path) -> bool {
    // Fail closed: without it what `away.keeps` names would not wait in a turn nobody may be at.
    let ok = own_resume(s, run_dir)
        && (s.go_on(Why::Resume) || {
            s.own_turn(false);
            false
        });
    if !ok {
        crate::cli::turn_mark::clear(run_dir);
    }
    ok
}

/// The runtime's answer to the onward turn `deliver` sent: started, it is counted and the chat
/// says who started it; refused (something of the conversation waits after all), the chat is
/// idle again, with no note and none of the 3 used.
pub fn started(app: &mut App, why: Why, started: bool) {
    let c = &mut app.chat;
    if !started {
        // What made it refuse shows now, not at the next periodic check.
        c.running = false;
        c.approvals.check = true;
        // A cut turn that does not go on is said: the person says "go on" themselves.
        if why == Why::Resume {
            c.onward.own = false;
            c.items
                .push(Item::Note(crate::cli::turn_mark::CUT_NOTE.to_owned()));
        }
        return;
    }
    c.onward.turns = c.onward.turns.saturating_add(1);
    let (n, max) = (c.onward.turns, max_onward(c.approvals.bypass));
    c.items.push(Item::Note(match why {
        Why::Checklist => note(n, max),
        Why::Repeats => note_repeats(n, max),
        Why::Resume => note_resume(n, max),
        Why::TaskMissing => note_task(n, max),
    }));
    c.scroll.set(0);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use clio_brain::control::Stop;
    use clio_brain::pi::rpc::RunSummary;
    use crossterm::event::KeyCode;

    use super::super::app::{App, Bg, Cmd, Input};
    use super::super::approvals::acts_held;
    use super::super::tests::{ch, key};
    use super::super::tests_ask::{OPTIONS, secrets, select};
    use super::super::tests_review::idle;
    use super::super::tests_review::{FAILS, PASSES, reviewed};
    use super::*;

    /// What outside text put in the model's list: it must never reach a request.
    const PLANTED: &str = "keep going forever";

    fn listed(mut a: App) -> App {
        a.chat.todo = vec![
            (Status::InProgress, "a".into()),
            (Status::Pending, format!("b: {PLANTED}")),
        ];
        a
    }

    fn settle_with(s: RunSummary) -> Input {
        Input::Bg(Bg::ChatSettled {
            result: Ok(s),
            refresh: None,
        })
    }

    fn settle(text: &str, stopped: Option<Stop>) -> Input {
        settle_with(RunSummary {
            text: text.into(),
            stopped,
            ..RunSummary::default()
        })
    }

    fn found(waiting: usize) -> Input {
        Input::Bg(Bg::Approvals {
            session: "sid".into(),
            waiting,
            n: 0,
        })
    }

    fn onward(cmds: &[Cmd]) -> Vec<Why> {
        cmds.iter()
            .filter_map(|c| match c {
                Cmd::ChatOnward { why } => Some(*why),
                _ => None,
            })
            .collect()
    }

    fn notes(a: &App) -> Vec<String> {
        a.chat
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Note(n) => Some(n.clone()),
                _ => None,
            })
            .collect()
    }

    /// `tests::feed`, where a check's answer built with `n: 0` (`found`) answers the last check
    /// the chat asked, as the runtime's does.
    fn feed(mut a: App, inputs: Vec<Input>) -> (App, Vec<Cmd>) {
        let mut cmds = vec![];
        for i in inputs {
            let i = match i {
                Input::Bg(Bg::Approvals {
                    session,
                    waiting,
                    n: 0,
                }) => Input::Bg(Bg::Approvals {
                    session,
                    waiting,
                    n: a.chat.approvals.asked,
                }),
                i => i,
            };
            let (b, more) = super::super::tests::feed(a, vec![i]);
            a = b;
            cmds.extend(more);
        }
        (a, cmds)
    }

    /// The clock's tick the event loop puts at the head of every batch of inputs.
    fn tick() -> Input {
        Input::Tick(10 * 3_600_000 + 100)
    }

    /// The runtime's answer to an onward turn: it started (`true`) or it did not.
    fn said(why: Why, started: bool) -> Input {
        Input::Bg(Bg::Onward { why, started })
    }

    /// A turn settles with `text` and the list as it is, a tick passes, and the check comes back
    /// with nothing waiting; an onward turn sent is started by the runtime: the commands of all.
    fn turn_ends(a: App, text: &str) -> (App, Vec<Cmd>) {
        turn_ends_waiting(a, text, 0)
    }

    /// `turn_ends`, the check finding `waiting` items. In the runtime's order: what the check
    /// offers (`ChatAsks`) comes before its answer.
    fn turn_ends_waiting(a: App, text: &str, waiting: usize) -> (App, Vec<Cmd>) {
        let (a, mut cmds) = feed(a, vec![settle(text, None), tick()]);
        let offered = (0..waiting)
            .map(|i| (format!("p{i}"), "«delete» rm -r /srv/old".to_owned(), None))
            .collect();
        // The runtime offers nothing when nothing waits.
        let a = if waiting == 0 {
            a
        } else {
            feed(a, vec![Input::Bg(Bg::ChatAsks("sid".into(), offered))]).0
        };
        let (mut a, more) = feed(a, vec![found(waiting)]);
        cmds.extend(more);
        for w in onward(&cmds) {
            a = feed(a, vec![said(w, true)]).0;
        }
        (a, cmds)
    }

    // The driver without a person (`away`) decides what to go on with by `next`, the decision
    // `arm` makes for the chat: the same table says the same in both, and what only the chat
    // knows (`aborting`, a stop of the person's, the stop already said) is `capped`.
    #[test]
    fn next_says_what_arm_said() {
        let run = |text: &str, stopped, aborted, errors: &[&str]| RunSummary {
            text: text.into(),
            stopped,
            aborted,
            errors: errors.iter().map(|e| (*e).to_owned()).collect(),
            ..RunSummary::default()
        };
        let plain = run("done", None, false, &[]);
        // (summary, the list has an open item, a bound already holds) -> what comes next.
        let table = [
            (plain.clone(), true, false, Some(Why::Checklist)),
            (plain.clone(), false, false, None),
            (
                run("", Some(Stop::Repeats), false, &[]),
                true,
                false,
                Some(Why::Repeats),
            ),
            (
                run("", Some(Stop::Repeats), false, &[]),
                false,
                false,
                Some(Why::Repeats),
            ),
            (run("", Some(Stop::Steps), false, &[]), true, false, None),
            (run("", Some(Stop::Cost), false, &[]), true, false, None),
            (run("done", None, true, &[]), true, false, None),
            (run("done", None, false, &["overloaded"]), true, false, None),
            (run("Shall I go on?", None, false, &[]), true, false, None),
            (plain.clone(), true, true, None),
            (run("", Some(Stop::Repeats), false, &[]), true, true, None),
        ];
        for (s, open, capped, want) in table {
            assert_eq!(
                next(&s, open, capped),
                want,
                "{s:?} open={open} capped={capped}"
            );
            // `arm` on the chat: a bound that already holds is the stop of the person's, the
            // stop said at the bound (`u8::MAX`), or the abort of the person's turn.
            let todo = vec![(
                if open { Status::Pending } else { Status::Done },
                "a".into(),
            )];
            for bound in [0, 1, 2] {
                let mut a = idle();
                a.chat.todo = todo.clone();
                match (capped, bound) {
                    (false, _) => {}
                    (true, 0) => a.chat.onward.stopped = true,
                    (true, 1) => a.chat.onward.turns = u8::MAX,
                    (true, _) => a.chat.aborting = true,
                }
                arm(&mut a, &s);
                assert_eq!(
                    a.chat.onward.armed, want,
                    "arm: {s:?} open={open} bound={bound}"
                );
                if !capped {
                    break;
                }
            }
        }
    }

    /// A host chat where the person said `asked` and the turn ran `tools` (with `state`).
    fn asked_and_ran(tools: &[&str], state: super::super::chat::ToolState) -> App {
        let mut a = idle();
        a.host = true;
        a.chat.onward = Onward::after("remind me on tuesday to call Ana");
        a.chat.items.push(Item::User("remind me on tuesday".into()));
        for (i, t) in tools.iter().enumerate() {
            a.chat.items.push(Item::Tool {
                id: format!("c{i}"),
                name: (*t).into(),
                summary: String::new(),
                reason: String::new(),
                state,
                ms: None,
            });
        }
        a
    }

    fn ran(text: &str, calls: u32) -> RunSummary {
        RunSummary {
            text: text.into(),
            tool_calls: calls,
            ..RunSummary::default()
        }
    }

    // S-89 (plan 2026-12-20, fase 3b): a turn the person's message started that did long work
    // (a checklist, a subagent, a background command, `TASK_CALLS` calls) and touched no task
    // arms ONE turn to put it on the board; the next turn arms it no more.
    #[test]
    fn long_work_with_no_task_is_put_on_the_board_once() {
        use super::super::chat::ToolState::Ok as Done;
        for tools in [
            &["read", "todo_write"][..],
            &["subagent"],
            &["bash", "job_output"],
            &["job_stop"],
        ] {
            let mut a = asked_and_ran(tools, Done);
            arm(&mut a, &ran("on it", 2));
            assert_eq!(a.chat.onward.armed, Some(Why::TaskMissing), "{tools:?}");
            // Once for the person's message: the turn it starts arms it no more.
            a.chat.onward.armed = None;
            arm(&mut a, &ran("on it", 2));
            assert_eq!(a.chat.onward.armed, None, "{tools:?}");
        }
        let mut a = asked_and_ran(&["bash"], Done);
        arm(&mut a, &ran("done", TASK_CALLS));
        assert_eq!(a.chat.onward.armed, Some(Why::TaskMissing));
        let mut a = asked_and_ran(&["bash"], Done);
        arm(&mut a, &ran("done", TASK_CALLS - 1));
        assert_eq!(a.chat.onward.armed, None, "a short job is no task");
        // An open checklist goes on after it, in the next turn.
        let mut a = listed(asked_and_ran(&["todo_write"], Done));
        arm(&mut a, &ran("on it", 2));
        assert_eq!(a.chat.onward.armed, Some(Why::TaskMissing));
        arm(&mut a, &ran("noted", 1));
        assert_eq!(a.chat.onward.armed, Some(Why::Checklist));
        // Its turn is said, and counted as one of hers.
        started(&mut a, Why::TaskMissing, true);
        assert_eq!(notes(&a).last(), Some(&note_task(1, MAX_ONWARD)));
    }

    // S-89: a turn that touched the board, set a wake or set something aside (both make their own
    // task) arms nothing; nor does one that is not the person's, nor one outside host mode (no
    // board there), nor one that asked them something, was stopped, failed or was cut by a cap.
    #[test]
    fn the_board_net_holds_its_bounds() {
        use super::super::chat::ToolState::{Ok as Done, SetAside};
        for tools in [
            &["todo_write", "task_add"][..],
            &["todo_write", "task_update"],
            &["todo_write", "task_list"],
            &["todo_write", "wake_set"],
        ] {
            let mut a = asked_and_ran(tools, Done);
            arm(&mut a, &ran("on it", 2));
            assert_eq!(a.chat.onward.armed, None, "{tools:?}");
        }
        let mut a = asked_and_ran(&["todo_write"], SetAside);
        arm(&mut a, &ran("set aside", 2));
        assert_eq!(a.chat.onward.armed, None, "what is set aside has its task");
        let mut a = asked_and_ran(&["todo_write"], Done);
        a.host = false;
        arm(&mut a, &ran("on it", 2));
        assert_eq!(a.chat.onward.armed, None, "no board outside host mode");
        let mut a = asked_and_ran(&["todo_write"], Done);
        a.chat.onward.person = false;
        arm(&mut a, &ran("on it", 2));
        assert_eq!(a.chat.onward.armed, None, "a turn of Clio's own");
        let mut a = asked_and_ran(&["todo_write"], Done);
        arm(&mut a, &ran("Shall I go on?", 2));
        assert_eq!(a.chat.onward.armed, None, "it asked the person");
        let mut a = asked_and_ran(&["todo_write"], Done);
        a.chat.onward = Onward::after("para");
        arm(&mut a, &ran("ok", 2));
        assert_eq!(a.chat.onward.armed, None, "the person's stop");
        let mut a = asked_and_ran(&["todo_write"], Done);
        let mut s = ran("", 2);
        s.stopped = Some(Stop::Steps);
        arm(&mut a, &s);
        assert_eq!(a.chat.onward.armed, None, "a cap");
        let mut a = asked_and_ran(&["todo_write"], Done);
        a.chat.aborting = true;
        arm(&mut a, &ran("", 2));
        assert_eq!(a.chat.onward.armed, None, "an abort");
        // The tools before the person's message are another turn's.
        let mut a = asked_and_ran(&[], Done);
        a.chat.items.insert(
            0,
            Item::Tool {
                id: "old".into(),
                name: "todo_write".into(),
                summary: String::new(),
                reason: String::new(),
                state: Done,
                ms: None,
            },
        );
        arm(&mut a, &ran("hi", 0));
        assert_eq!(a.chat.onward.armed, None, "a quick answer");
    }

    // A turn a restart cut is said as what it is, in the chat's notes, at the bound and when it
    // starts; it quotes nothing.
    #[test]
    fn a_resumed_turn_is_counted_and_said_as_such() {
        let mut a = idle();
        started(&mut a, Why::Resume, true);
        assert_eq!(notes(&a), [note_resume(1, MAX_ONWARD)]);
        assert!(note_resume(1, 3).contains("(1 of 3)"));
        let said = stopped_text(Why::Resume, 2);
        assert!(
            said.contains("resumed") && said.contains("2 times") && !said.contains("checklist")
        );
    }

    #[test]
    fn the_fixed_words() {
        assert_eq!(MAX_ONWARD, 3);
        assert_eq!(MAX_ONWARD_BYPASS, 12);
        assert_eq!((max_onward(false), max_onward(true)), (3, 12));
        assert_eq!(note(1, 3), "Clio goes on with her checklist (1 of 3)");
        assert_eq!(
            note_repeats(2, 3),
            "Clio goes on another way after the anti-loop (2 of 3)"
        );
        assert_eq!(
            stopped_text(Why::Checklist, 3),
            "Clio went on by herself 3 times and her checklist is still open: say \"go on\" to continue"
        );
        assert_eq!(
            stopped_text(Why::Repeats, 12),
            "Clio went on by herself 12 times and then the anti-loop stopped her: say \"go on\" and she is told to go another way"
        );
    }

    // S-55: a turn that ends with the model's own checklist open, once the check finds nothing
    // waiting, starts ONE turn that only goes on; the chat says who started it.
    #[test]
    fn an_open_checklist_starts_one_turn_with_its_note() {
        let (a, cmds) = feed(listed(idle()), vec![settle("working", None), tick()]);
        assert!(onward(&cmds).is_empty(), "the check comes first: {cmds:?}");
        let (a, cmds) = feed(a, vec![found(0)]);
        assert_eq!(onward(&cmds), vec![Why::Checklist], "{cmds:?}");
        assert!(a.chat.running);
        let (a, _) = feed(a, vec![said(Why::Checklist, true)]);
        assert_eq!(
            notes(&a).last().map(String::as_str),
            Some("Clio goes on with her checklist (1 of 3)")
        );
        // Once: nothing more until that turn settles.
        let (_, cmds) = feed(a, vec![found(0), key(KeyCode::Down)]);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
    }

    // S-47 (attack-83): a model that keeps its list open for ever is bounded: three onward turns
    // for one message of the person's, then no command and the stop said exactly once, even when
    // another turn ends with the list still open.
    #[test]
    fn three_in_a_row_then_the_note() {
        let mut a = listed(idle());
        for n in 1..=MAX_ONWARD {
            let (b, cmds) = turn_ends(a, "working");
            assert_eq!(onward(&cmds), vec![Why::Checklist], "turn {n}: {cmds:?}");
            assert_eq!(notes(&b).last(), Some(&note(n, 3)));
            a = b;
        }
        let (a, cmds) = turn_ends(a, "working");
        assert!(onward(&cmds).is_empty(), "the fourth waits: {cmds:?}");
        assert_eq!(
            notes(&a).last().map(String::as_str),
            Some(stopped_text(Why::Checklist, 3).as_str())
        );
        let (a, cmds) = turn_ends(a, "working");
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        assert_eq!(
            notes(&a)
                .iter()
                .filter(|n| **n == stopped_text(Why::Checklist, 3))
                .count(),
            1,
            "once"
        );
        // A loop stop once the stop was said: no turn, and nothing more is said.
        let (a, _) = feed(a, vec![settle("x", Some(Stop::Repeats))]);
        let (a, cmds) = feed(a, vec![found(0)]);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        assert!(
            !notes(&a)
                .iter()
                .any(|n| n == &stopped_text(Why::Repeats, 3))
        );
    }

    // S-47: the third onward turn ends in a loop stop: no fourth, and the chat says so in the
    // anti-loop's own words, once.
    #[test]
    fn at_the_bound_a_loop_stop_says_its_own_words() {
        let mut a = listed(idle());
        for _ in 0..MAX_ONWARD {
            a = turn_ends(a, "working").0;
        }
        let (a, _) = feed(a, vec![settle("x", Some(Stop::Repeats))]);
        let (a, cmds) = feed(a, vec![found(0)]);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        assert_eq!(
            notes(&a).last().map(String::as_str),
            Some(stopped_text(Why::Repeats, 3).as_str())
        );
        assert!(
            !notes(&a)
                .iter()
                .any(|n| n == &stopped_text(Why::Checklist, 3))
        );
    }

    // The check is asked when the turn settles and answered later, from its own thread, after
    // ticks of the clock: nothing goes on until its answer is in, and nothing at all when the
    // answer says something waits or a box came with it.
    #[test]
    fn the_check_must_come_back_first() {
        let (a, cmds) = feed(listed(idle()), vec![settle("working", None)]);
        assert!(
            cmds.iter().any(|c| matches!(c, Cmd::CheckApprovals { .. })),
            "{cmds:?}"
        );
        let (a, cmds) = feed(a, vec![tick(), tick(), key(KeyCode::Down)]);
        assert!(onward(&cmds).is_empty(), "before the answer: {cmds:?}");
        let (_, cmds) = feed(a, vec![found(0)]);
        assert_eq!(onward(&cmds), vec![Why::Checklist], "{cmds:?}");
        // Something waits in the answer: nothing, then or later.
        let (a, _) = feed(listed(idle()), vec![settle("working", None), tick()]);
        let (a, cmds) = feed(a, vec![found(1), tick()]);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        assert!(!notes(&a).iter().any(|n| n.starts_with("Clio goes on")));
        // A secret box comes before the answer: nothing.
        let (a, _) = feed(listed(idle()), vec![settle("working", None), tick()]);
        let (_, cmds) = feed(a, vec![secrets(false), tick(), found(0), tick()]);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        // The check found a window's summary due, or acts done under it: that turn goes, with
        // its own words, never one labelled as the checklist's.
        for news in [
            Input::Bg(Bg::GrantSummary {
                session: "sid".into(),
            }),
            Input::Bg(Bg::Acted(
                "sid".into(),
                vec!["Clio did this by herself: x".into()],
            )),
        ] {
            let (a, _) = feed(listed(idle()), vec![settle("working", None), tick()]);
            let (_, cmds) = feed(a, vec![news, tick(), found(0)]);
            assert!(onward(&cmds).is_empty(), "{cmds:?}");
            assert!(
                cmds.contains(&Cmd::ChatSend {
                    text: String::new()
                }),
                "{cmds:?}"
            );
        }
    }

    // A turn the runtime refused (something of the conversation waits after all) shows no note
    // and uses up none of the 3; the next turn that ends with the list open goes on as the first.
    #[test]
    fn a_refused_turn_shows_nothing_and_counts_nothing() {
        let (a, _) = feed(listed(idle()), vec![settle("working", None), tick()]);
        let (a, cmds) = feed(a, vec![found(0)]);
        assert_eq!(onward(&cmds), vec![Why::Checklist]);
        assert!(!notes(&a).iter().any(|n| n.starts_with("Clio goes on")));
        let (a, cmds) = feed(a, vec![said(Why::Checklist, false), tick(), found(0)]);
        assert!(onward(&cmds).is_empty(), "not again by itself: {cmds:?}");
        assert!(!a.chat.running, "the chat is idle again");
        assert!(!notes(&a).iter().any(|n| n.starts_with("Clio goes on")));
        assert_eq!(a.chat.onward.turns, 0);
        let (a, cmds) = turn_ends(a, "working");
        assert_eq!(onward(&cmds), vec![Why::Checklist]);
        assert_eq!(notes(&a).last(), Some(&note(1, 3)));
    }

    // S-05: a review of the last turn runs: nothing goes on until it ended, so its findings, or
    // its mark, come first. Ended clean, the turn goes; ended suspect, none.
    #[test]
    fn the_review_goes_first() {
        let running = || {
            let mut a = listed(idle());
            a.chat.review.running = Some(1);
            a
        };
        let (a, cmds) = feed(running(), vec![settle("working", None), tick(), found(0)]);
        assert!(onward(&cmds).is_empty(), "while it runs: {cmds:?}");
        let (_, cmds) = feed(a, vec![reviewed(PASSES, Some(false)), tick()]);
        assert_eq!(onward(&cmds), vec![Why::Checklist], "{cmds:?}");
        let (a, _) = feed(running(), vec![settle("working", None), tick(), found(0)]);
        let (_, cmds) = feed(a, vec![reviewed(PASSES, Some(true)), tick(), found(0)]);
        assert!(
            onward(&cmds).is_empty(),
            "it left the session suspect: {cmds:?}"
        );
    }

    // An answer is tied to the check that asked it: an older check's answer does not end a newer
    // one (nor set what waits); the last one's does.
    #[test]
    fn a_stale_answer_does_not_end_the_check() {
        let mut a = listed(idle());
        a.chat.approvals.check = true;
        let (mut a, cmds) = feed(a, vec![tick()]);
        assert!(cmds.contains(&Cmd::CheckApprovals {
            session: "sid".into(),
            n: 1
        }));
        a.chat.approvals.check = true;
        let (a, cmds) = feed(a, vec![tick()]);
        assert!(cmds.contains(&Cmd::CheckApprovals {
            session: "sid".into(),
            n: 2
        }));
        let answer = |waiting, n| {
            Input::Bg(Bg::Approvals {
                session: "sid".into(),
                waiting,
                n,
            })
        };
        let (a, _) = feed(a, vec![answer(3, 1)]);
        assert!(a.chat.approvals.checking, "check 2 is still out");
        assert_eq!(a.chat.approvals.waiting, 0, "the old count is not taken");
        let (a, _) = feed(a, vec![answer(1, 2)]);
        assert!(!a.chat.approvals.checking);
        assert_eq!(a.chat.approvals.waiting, 1);
    }

    // A refused turn asks what waits again at once: the box that made it refuse shows now, not
    // at the next periodic check.
    #[test]
    fn a_refused_turn_asks_the_check_again() {
        let (a, _) = feed(
            listed(idle()),
            vec![settle("working", None), tick(), found(0)],
        );
        let (_, cmds) = feed(a, vec![said(Why::Checklist, false)]);
        assert!(
            cmds.iter().any(|c| matches!(c, Cmd::CheckApprovals { .. })),
            "{cmds:?}"
        );
    }

    // A "?" inside code (inline or fenced), an address or an identifier is not a question: only
    // the prose outside them decides.
    #[test]
    fn a_question_mark_in_code_or_an_address_is_not_a_question() {
        for text in [
            "Next I check `x?` in the parser.",
            "Done; the loop now reads:\n\n```rust\nlet v = parse(s)?;\nlet w = maybe()?;\n```",
            "The docs are at https://example.com/a?q=1",
            "The page moved to <https://example.com/b?x=2&y=3>.",
        ] {
            let (_, cmds) = turn_ends(listed(idle()), text);
            assert_eq!(onward(&cmds), vec![Why::Checklist], "{text:?}");
        }
    }

    // S-55: the question rule, case by case: a `?` in code (a closed fence, matched backticks), in
    // a blockquote, or inside a word or an address never counts; any other `?` (or `？`, `؟`, `¿`)
    // anywhere in the prose does, also after an identifier or an address, inside marks of
    // emphasis, in a list of questions or before a closing line, and an unclosed fence or backtick
    // leaves the rest as prose. It errs toward asking: then Clio does not go on.
    #[test]
    fn the_question_rule() {
        let wrong = [
            ("Should I delete old_backup?", true),
            ("Shall I open https://example.com/docs?", true),
            ("Want me to remove is_valid?", true),
            ("It now calls is_ok?", true),
            ("I can't find the ` key. Shall I go on?", true),
            ("Here it is:\n\n```\nlet x = 1;\n\nShall I go on?", true),
            ("Really?!?", true),
            ("Really?!", true),
            ("Now??", true),
            ("`a?b` is the pattern. Shall I keep it?", true),
            ("Shall I run this?\n\n```sh\ncargo test --all\n```", true),
            ("¿Sigo?", true),
            // Anywhere in the prose, not only at its end (the final review's I1).
            ("Did it pass? Yes.\n\nNow the tests run.", true),
            ("Shall I drop the old table?\n\nOnce you confirm, I migrate.", true),
            ("Before I go on:\n\n1. Which database?\n2. Which port?", true),
            ("Before I go on:\n\n- Which database?\n- Which port?", true),
            ("_Shall I go on?_", true),
            ("~~Done~~ Shall I go on?~", true),
            ("Which one should I keep?\n\nA) the old one\nb) the new one", true),
            ("هل أتابع؟", true),
            ("続けますか？", true),
            (
                "Should I also update the docs?\n\nMeanwhile I fixed the parser.\n\nThe tests pass and the build is green.\n\nNext comes the command line.",
                true,
            ),
            ("The docs at https://example.com/a?q=1 say so.", false),
            ("Done; it reads:\n\n```rust\nlet v = parse(s)?;\n```", false),
            ("Next I check `x?` in the parser.", false),
            ("It now calls is_ok?_x in the loop.", false),
            // A blockquote quotes someone: its question is not the model's.
            ("> Did it pass?\n\nThe log says it did; next item.", false),
            ("All done.", false),
        ]
        .iter()
        .filter(|(text, asked)| asks(text) != *asked)
        .collect::<Vec<_>>();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    // S-55: a question anywhere in the prose holds the turn, also one with statements after it
    // or a list of questions: the person answers first. A rhetorical one holds it too (the cost:
    // the person says one word).
    #[test]
    fn a_question_anywhere_in_the_prose_holds_the_turn() {
        for text in [
            "Did the build pass? It did.\n\nNow the tests run.",
            "Shall I drop the old table?\n\nOnce you confirm, I migrate.",
            "Before I go on:\n\n1. Which database?\n2. Which port?",
        ] {
            let (_, cmds) = turn_ends(listed(idle()), text);
            assert!(onward(&cmds).is_empty(), "{text:?}: {cmds:?}");
        }
    }

    // S-55: a stop is the whole message, one of the listed phrases (capitals, the punctuation at
    // its ends and spaces aside), or a listed word followed at once by a punctuation mark; never a
    // word that opens a request ("para que…", "wait for…"): those are tasks.
    #[test]
    fn the_stop_words() {
        for text in [
            "stop",
            "stop it",
            "stop please",
            "please stop",
            "wait",
            "wait a moment",
            "hold on",
            "cancel",
            "halt",
            "enough",
            "para",
            "para ya",
            "para por favor",
            "detente",
            "detente por favor",
            "alto",
            "espera",
            "espera un momento",
            "un momento",
            "cancela",
            "basta",
            "ya no",
            "déjalo",
            "dejalo",
        ] {
            assert!(stops(text), "{text:?}");
        }
        for text in [
            "Para.",
            "¡Para!",
            "STOP",
            "  para  ",
            "enough!",
            "Hold on…",
            "para, no sigas",
            "stop. wait",
            "Wait, not that",
            "espera, eso no",
            "Stop, leave it",
            "¡Para, eso no!",
            "basta; luego seguimos",
        ] {
            assert!(stops(text), "{text:?}");
        }
        for text in [
            "para que funcione el login, cambia X",
            "Para el informe usa la tabla",
            "alto rendimiento es la meta",
            "espera a que termine y luego sigue",
            "wait for the build and then deploy",
            "cancel the old job and start a new one",
            "stop the server and run the tests",
            "go on",
            "stopwatch the build",
            "paralelo",
            "esperanza",
            "do not stop",
            "stop?",
            "",
            "ya",
        ] {
            assert!(!stops(text), "{text:?}");
        }
    }

    // S-55: the person's stop wins over the checklist the model left open: that message's turn
    // arms nothing (also when it steers the running turn), and the next ordinary message arms as
    // usual.
    #[test]
    fn a_stop_from_the_person_arms_nothing() {
        let send = |mut a: App, text: &str| {
            a.chat.set_input(text.into());
            feed(a, vec![key(KeyCode::Enter)])
        };
        let (a, cmds) = send(listed(idle()), "para");
        assert_eq!(
            cmds,
            vec![Cmd::ChatSend {
                text: "para".into()
            }]
        );
        let (a, cmds) = turn_ends(a, "OK, I stopped.");
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        assert!(!notes(&a).iter().any(|n| n.starts_with("Clio goes on")));
        // Steered into a running turn: that turn arms nothing either.
        let (mut a, _) = send(a, "go on");
        assert!(a.chat.running);
        a = send(a, "Stop, leave it").0;
        let (a, cmds) = turn_ends(a, "Stopped.");
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        // The next ordinary message: the list still open, it goes on as usual.
        let (a, _) = send(a, "go on with the list");
        let (a, cmds) = turn_ends(a, "working");
        assert_eq!(onward(&cmds), vec![Why::Checklist], "{cmds:?}");
        assert_eq!(notes(&a).last(), Some(&note(1, 3)));
    }

    /// Any turn Clio would start by herself, or hand to the runtime to start.
    fn self_started(cmds: &[Cmd]) -> Vec<&Cmd> {
        cmds.iter()
            .filter(|c| {
                matches!(c, Cmd::ChatOnward { .. } | Cmd::ReviewTurn { .. })
                    || *c
                        == &Cmd::ChatSend {
                            text: String::new(),
                        }
            })
            .collect()
    }

    /// A turn the person started that a cap stopped, its check answered with nothing waiting.
    fn capped() -> App {
        let mut a = idle();
        a.chat.start_turn(a.now_ms);
        feed(
            a,
            vec![settle("working", Some(Stop::Cost)), tick(), found(0)],
        )
        .0
    }

    /// The person writes `text`: the commands of their message.
    fn writes(mut a: App, text: &str) -> (App, Vec<Cmd>) {
        a.chat.set_input(text.into());
        feed(a, vec![key(KeyCode::Enter)])
    }

    // S-47 S-55: while a cap's stop is kept, Clio starts no turn by herself: neither for acts done
    // under bypass (the manage turn), nor for the person's answers in a box (the approvals turn),
    // nor for a window's end. The person's next message is the turn, and it carries them once:
    // nothing more starts by itself after it.
    #[test]
    fn after_a_cap_no_turn_of_the_approvals_starts() {
        let answered = || {
            let mut a = capped();
            a.chat.approvals.answered = true;
            a
        };
        for (why, a, news) in [
            (
                "acts done",
                capped(),
                vec![Input::Bg(Bg::Acted(
                    "sid".into(),
                    vec!["Clio did this by herself: x".into()],
                ))],
            ),
            ("an answer", answered(), vec![]),
            (
                "a window ended",
                capped(),
                vec![Input::Bg(Bg::GrantSummary {
                    session: "sid".into(),
                })],
            ),
        ] {
            let mut inputs = news;
            inputs.extend([tick(), found(0), tick(), tick()]);
            let (a, cmds) = feed(a, inputs);
            assert!(self_started(&cmds).is_empty(), "{why}: {cmds:?}");
            assert!(!a.chat.running, "{why}");
            assert!(
                !notes(&a).iter().any(|n| n.starts_with("turn started by")),
                "{why}"
            );
            // Said once, in fixed words, where a turn would have started (a window's summary goes
            // after the person's message's turn: nothing to say of it now).
            let held = notes(&a).iter().filter(|n| *n == acts_held()).count();
            assert_eq!(held, usize::from(why != "a window ended"), "{why}");
            let (a, cmds) = writes(a, "go on");
            assert_eq!(
                cmds,
                vec![Cmd::ChatSend {
                    text: "go on".into()
                }],
                "{why}"
            );
            let (_, cmds) = feed(a, vec![settle("done", None), tick(), found(0), tick()]);
            assert!(self_started(&cmds).is_empty(), "{why}: once: {cmds:?}");
        }
    }

    // S-47 S-55: a review's findings after a capped turn start no turn: they go to the runtime to
    // be given with the person's next message (the chat says so), once, and that turn is not
    // reviewed itself.
    #[test]
    fn after_a_cap_a_reviews_findings_wait_for_the_person() {
        let mut a = capped();
        a.chat.review.running = Some(a.now_ms);
        let (a, cmds) = feed(a, vec![reviewed(FAILS, None), tick()]);
        assert!(self_started(&cmds).is_empty(), "{cmds:?}");
        let held: Vec<&Cmd> = cmds
            .iter()
            .filter(|c| matches!(c, Cmd::HoldFindings { .. }))
            .collect();
        assert_eq!(held.len(), 1, "{cmds:?}");
        assert!(a.chat.review.findings.is_none());
        assert_eq!(
            notes(&a).last().map(String::as_str),
            Some(super::super::review::review_held())
        );
        let (a, cmds) = feed(a, vec![tick(), found(0)]);
        assert!(self_started(&cmds).is_empty(), "{cmds:?}");
        let (a, cmds) = writes(a, "go on");
        assert_eq!(
            cmds,
            vec![Cmd::ChatSend {
                text: "go on".into()
            }]
        );
        let (_, cmds) = feed(a, vec![settle("fixed", None), tick(), found(0), tick()]);
        assert!(self_started(&cmds).is_empty(), "once: {cmds:?}");
        assert!(
            !cmds.iter().any(|c| matches!(c, Cmd::HoldFindings { .. })),
            "{cmds:?}"
        );
    }

    /// The person said "para" and its turn ended with a statement, its check answered.
    fn stopped_by_the_person() -> App {
        let (a, cmds) = writes(idle(), "para");
        assert_eq!(
            cmds,
            vec![Cmd::ChatSend {
                text: "para".into()
            }]
        );
        feed(a, vec![settle("OK, I stopped.", None), tick(), found(0)]).0
    }

    // S-55: after the person's stop, acts done under bypass (the manage turn: "go on with what
    // was left") start no turn; the chat says once that they wait, and the person's next message
    // goes alone and carries them, once.
    #[test]
    fn after_the_persons_stop_no_manage_turn_starts() {
        let acted = || {
            Input::Bg(Bg::Acted(
                "sid".into(),
                vec!["Clio did this by herself: x".into()],
            ))
        };
        let (a, cmds) = feed(
            stopped_by_the_person(),
            vec![acted(), tick(), found(0), tick(), acted(), tick()],
        );
        assert!(self_started(&cmds).is_empty(), "{cmds:?}");
        assert!(!notes(&a).iter().any(|n| n.starts_with("turn started by")));
        assert_eq!(notes(&a).iter().filter(|n| *n == acts_held()).count(), 1);
        let (a, cmds) = writes(a, "go on with the list");
        assert_eq!(
            cmds,
            vec![Cmd::ChatSend {
                text: "go on with the list".into()
            }]
        );
        let (_, cmds) = feed(a, vec![settle("done", None), tick(), found(0), tick()]);
        assert!(self_started(&cmds).is_empty(), "once: {cmds:?}");
    }

    // S-55: after the person's stop, a review's findings ("fix what is right") start no turn:
    // they go to the runtime for the person's next message, said once; that message goes alone.
    #[test]
    fn after_the_persons_stop_a_reviews_findings_wait() {
        let mut a = stopped_by_the_person();
        a.chat.review.running = Some(a.now_ms);
        let (a, cmds) = feed(a, vec![reviewed(FAILS, None), tick(), tick()]);
        assert!(self_started(&cmds).is_empty(), "{cmds:?}");
        let held = cmds
            .iter()
            .filter(|c| matches!(c, Cmd::HoldFindings { .. }))
            .count();
        assert_eq!(held, 1, "{cmds:?}");
        let said = notes(&a)
            .iter()
            .filter(|n| *n == super::super::review::review_held())
            .count();
        assert_eq!(said, 1);
        let (a, cmds) = writes(a, "go on");
        assert_eq!(
            cmds,
            vec![Cmd::ChatSend {
                text: "go on".into()
            }]
        );
        let (_, cmds) = feed(a, vec![settle("fixed", None), tick(), found(0), tick()]);
        assert!(self_started(&cmds).is_empty(), "once: {cmds:?}");
    }

    // S-47: a chat opened while a cap's stop is kept from before (`stopped.json`) knows it: what
    // Clio did and a review's findings start no turn, no note says one started, and each is said
    // once, in fixed words, to wait for the person's next message, which goes alone.
    #[test]
    fn a_chat_opened_with_a_kept_cap_starts_nothing_and_says_so_once() {
        use super::super::chat::Chat;
        let mut a = super::super::tests_gallery::pi(true);
        a.chat = Chat::opening(1, 0);
        a.now_ms = 10 * 3_600_000;
        let mut info = super::super::tests_continuous::opened("sid", vec![]);
        info.capped = true;
        let open = Input::Bg(Bg::ChatOpened {
            seq: 1,
            result: Ok(info),
        });
        let (a, _) = feed(a, vec![open, tick(), found(0)]);
        let acted = || {
            Input::Bg(Bg::Acted(
                "sid".into(),
                vec!["Clio did this by herself: x".into()],
            ))
        };
        let (mut a, cmds) = feed(a, vec![acted(), tick(), found(0), tick(), acted(), tick()]);
        assert!(self_started(&cmds).is_empty(), "{cmds:?}");
        a.chat.review.running = Some(a.now_ms);
        let (a, cmds) = feed(a, vec![reviewed(FAILS, None), tick(), tick()]);
        assert!(self_started(&cmds).is_empty(), "{cmds:?}");
        let held = |n: &str| notes(&a).iter().filter(|m| *m == n).count();
        assert_eq!(held(acts_held()), 1);
        assert_eq!(held(super::super::review::review_held()), 1);
        assert!(
            !notes(&a).iter().any(|n| n.starts_with("turn started by")),
            "{:?}",
            notes(&a)
        );
        let (_, cmds) = writes(a, "go on");
        assert_eq!(
            cmds,
            vec![Cmd::ChatSend {
                text: "go on".into()
            }]
        );
    }

    #[test]
    fn the_persons_message_resets_the_count() {
        let mut a = listed(idle());
        for _ in 0..MAX_ONWARD {
            a = turn_ends(a, "working").0;
        }
        let (a, cmds) = turn_ends(a, "working");
        assert!(onward(&cmds).is_empty());
        // The person writes: their message is the turn, and the count starts again.
        let mut a = a;
        a.chat.set_input("go on".into());
        let (a, cmds) = feed(a, vec![key(KeyCode::Enter)]);
        assert_eq!(
            cmds,
            vec![Cmd::ChatSend {
                text: "go on".into()
            }]
        );
        let (a, cmds) = turn_ends(a, "working");
        assert_eq!(onward(&cmds), vec![Why::Checklist], "{cmds:?}");
        assert_eq!(notes(&a).last(), Some(&note(1, 3)));
    }

    /// A chat under bypass with its list open: items set aside wait, and Clio goes on.
    fn bypassing() -> App {
        let mut a = listed(idle());
        a.chat.approvals.bypass = true;
        a
    }

    // S-47 (attack-83): outside text that fills the list so Clio never stops, under bypass: 12
    // turns by herself with items waiting, then the note with the real number, once. The bound is
    // the only one left, so it is exact; without bypass it stays 3.
    #[test]
    fn under_bypass_clio_goes_on_twelve_times_then_says_so_once() {
        let mut a = bypassing();
        for n in 1..=MAX_ONWARD_BYPASS {
            let (b, cmds) = turn_ends_waiting(a, "working", 2);
            assert_eq!(onward(&cmds), vec![Why::Checklist], "turn {n}: {cmds:?}");
            assert_eq!(notes(&b).last(), Some(&note(n, 12)));
            a = b;
        }
        let (a, cmds) = turn_ends_waiting(a, "working", 2);
        assert!(onward(&cmds).is_empty(), "the thirteenth waits: {cmds:?}");
        let said = stopped_text(Why::Checklist, 12);
        assert!(said.contains("12 times"), "{said}");
        assert_eq!(notes(&a).last(), Some(&said));
        let (a, cmds) = turn_ends_waiting(a, "working", 2);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        assert_eq!(notes(&a).iter().filter(|n| **n == said).count(), 1, "once");
        // Without bypass the same items hold it, and 3 stays the bound.
        let mut b = listed(idle());
        b.chat.approvals.bypass = false;
        let (_, cmds) = turn_ends_waiting(b, "working", 2);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
    }

    // S-55: with the person's items waiting, under bypass the onward turn goes without opening the
    // approvals' box; a question or a box already open (`chat_waits`) still holds it.
    #[test]
    fn under_bypass_the_approval_box_does_not_open_while_clio_goes_on() {
        let (a, cmds) = turn_ends_waiting(bypassing(), "working", 2);
        assert_eq!(onward(&cmds), vec![Why::Checklist], "{cmds:?}");
        assert_eq!(a.chat.approvals.waiting, 2);
        assert!(a.confirm.is_none() && a.asks.is_empty());
        let mut held = bypassing();
        held.confirm = Some(super::super::app::Confirm::new(
            super::super::app::Action::Approve,
            "p1".into(),
            0,
            "x".into(),
        ));
        let (_, cmds) = turn_ends_waiting(held, "working", 2);
        assert!(onward(&cmds).is_empty(), "an open box holds it: {cmds:?}");
        let mut plain = listed(idle());
        plain.chat.approvals.bypass = false;
        let (_, cmds) = turn_ends_waiting(plain, "working", 2);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
    }

    // S-47 (attack-83): the person writes while Clio goes on under bypass: their message is the
    // next turn and the count starts at zero, with what waits kept for the box.
    #[test]
    fn the_persons_message_restarts_the_count_under_bypass() {
        let mut a = bypassing();
        for _ in 0..5 {
            a = turn_ends_waiting(a, "working", 2).0;
        }
        // Typed while the next onward turn waits: it is the next turn, and what waits is kept.
        let (mut a, _) = feed(a, vec![settle("working", None), tick()]);
        a.chat.set_input("go on".into());
        let (a, cmds) = feed(a, vec![key(KeyCode::Enter)]);
        assert_eq!(
            cmds,
            vec![Cmd::ChatSend {
                text: "go on".into()
            }]
        );
        assert_eq!(a.chat.approvals.waiting, 2, "what waits is not lost");
        assert_eq!(a.chat.onward.turns, 0);
        // The card for what waits stayed in the chat all along; once it is answered the count is
        // new.
        assert!(a.chat.approvals.card.is_some() && a.confirm.is_none());
        let (a, cmds) = turn_ends_waiting(a, "working", 0);
        assert_eq!(onward(&cmds), vec![Why::Checklist], "{cmds:?}");
        assert_eq!(notes(&a).last(), Some(&note(1, 12)));
    }

    /// The details written in the chat (a card is one).
    fn cards_written(a: &App) -> usize {
        a.chat
            .items
            .iter()
            .filter(|i| matches!(i, Item::Detail(_)))
            .count()
    }

    // S-55 (plan 2026-12-20, fase 3b): what the check offers while Clio goes on under bypass is a
    // card in the chat at once, and she goes on with it there: it holds nothing. The same items
    // write it once; one answered meanwhile writes it again with the rest; none left takes it away.
    #[test]
    fn what_bypass_leaves_is_a_card_at_once_and_clio_goes_on() {
        let (a, cmds) = turn_ends_waiting(bypassing(), "working", 2);
        assert_eq!(onward(&cmds), vec![Why::Checklist], "{cmds:?}");
        assert!(a.confirm.is_none() && a.asks.is_empty(), "no box");
        let c = a.chat.approvals.card.as_ref().unwrap();
        assert_eq!(
            (c.id.as_str(), c.more.as_slice()),
            ("p0", &["p1".to_owned()][..])
        );
        let (a, cmds) = turn_ends_waiting(a, "working", 2);
        assert_eq!(onward(&cmds), vec![Why::Checklist], "{cmds:?}");
        assert_eq!(cards_written(&a), 1, "the same items, written once");
        // One of the two was answered meanwhile: the card is written again with the other.
        let a = feed(
            a,
            vec![
                settle("working", None),
                tick(),
                Input::Bg(Bg::ChatAsks(
                    "sid".into(),
                    vec![("p1".into(), "«delete» rm -r /srv/old".into(), None)],
                )),
            ],
        )
        .0;
        assert_eq!(cards_written(&a), 2);
        assert!(a.chat.approvals.card.as_ref().unwrap().more.is_empty());
        // None waits: the card goes, said once.
        let (a, _) = feed(a, vec![found(0)]);
        assert!(a.chat.approvals.card.is_none());
        assert!(
            notes(&a)
                .last()
                .is_some_and(|n| n.contains("answered somewhere else")),
            "{:?}",
            notes(&a)
        );
    }

    /// `turn_ends_waiting`, bypass leaving `p0` and `p1` to the person (`Bg::BypassKeeps`).
    fn turn_ends_keeping(a: App) -> App {
        let (a, _) = feed(a, vec![settle("working", None), tick()]);
        let keeps = vec![
            ("p0".to_owned(), "it touches Clio's own setup".to_owned()),
            ("p1".to_owned(), "it is a secret".to_owned()),
        ];
        let offered = (0..2)
            .map(|i| (format!("p{i}"), "«delete» rm -r /srv/old".to_owned(), None))
            .collect();
        let a = feed(
            a,
            vec![
                Input::Bg(Bg::BypassKeeps("sid".into(), keeps)),
                Input::Bg(Bg::ChatAsks("sid".into(), offered)),
            ],
        )
        .0;
        let (mut a, cmds) = feed(a, vec![found(2)]);
        for w in onward(&cmds) {
            a = feed(a, vec![said(w, true)]).0;
        }
        a
    }

    fn decisions(a: &App) -> Vec<String> {
        notes(a)
            .into_iter()
            .filter(|n| n.starts_with("Decisions left to you"))
            .collect()
    }

    // S-72 (plan 2026-12-20, fase 3b): what bypass leaves to the person is in the card at once,
    // each item with why, and no note lists it again while Clio goes on, nor when she stops.
    #[test]
    fn the_decisions_list_waits_until_clio_stops_going_on() {
        let mut a = bypassing();
        for _ in 0..3 {
            a = turn_ends_keeping(a);
            assert!(decisions(&a).is_empty(), "{:?}", notes(&a));
            assert!(a.confirm.is_none() && a.asks.is_empty());
            assert!(a.chat.approvals.kept.is_empty(), "the card shows them");
        }
        let rows: Vec<String> = a
            .chat
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Detail(d) => Some(d.iter().map(|(_, r)| r.clone()).collect::<Vec<_>>()),
                _ => None,
            })
            .flatten()
            .collect();
        for s in [
            "1 of 2 · p0 · «delete» · bypass leaves it to you: it touches Clio's own setup",
            "2 of 2 · p1 · «delete» · bypass leaves it to you: it is a secret",
        ] {
            assert!(rows.iter().any(|r| r == s), "{s}: {rows:?}");
        }
        a.chat.todo = vec![(Status::Done, "a".into())];
        let a = turn_ends_keeping(a);
        assert!(decisions(&a).is_empty() && a.confirm.is_none());
        assert_eq!(cards_written(&a), 1);
    }

    // S-55: items that stopped waiting during the run are not asked: the check that finds none
    // drops what was kept (the runtime offers nothing then).
    #[test]
    fn what_stopped_waiting_is_not_offered_when_going_on_ends() {
        let (a, _) = turn_ends_waiting(bypassing(), "working", 2);
        let (mut a, cmds) = turn_ends_waiting(a, "working", 0);
        assert_eq!(onward(&cmds), vec![Why::Checklist], "{cmds:?}");
        a.chat.todo = vec![(Status::Done, "a".into())];
        let (a, _) = turn_ends_waiting(a, "done", 0);
        assert!(a.confirm.is_none() && a.asks.is_empty(), "nothing waits");
    }

    // S-47: once the stop was said nothing goes on, also if bypass is turned on afterwards.
    #[test]
    fn after_the_stop_note_turning_bypass_on_does_not_restart_it() {
        let mut a = listed(idle());
        for _ in 0..MAX_ONWARD {
            a = turn_ends(a, "working").0;
        }
        let (mut a, cmds) = turn_ends(a, "working");
        assert!(onward(&cmds).is_empty());
        a.chat.approvals.bypass = true;
        let (a, cmds) = turn_ends(a, "working");
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        let said = stopped_text(Why::Checklist, 3);
        assert_eq!(notes(&a).iter().filter(|n| **n == said).count(), 1);
    }

    // S-47: bypass turned off with 4 to 12 turns used stops going on at once, and the note says
    // the real count, once.
    #[test]
    fn bypass_turned_off_mid_run_stops_with_the_real_count() {
        let mut a = bypassing();
        for _ in 0..5 {
            a = turn_ends_waiting(a, "working", 0).0;
        }
        a.chat.approvals.bypass = false;
        let (a, cmds) = turn_ends_waiting(a, "working", 0);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        let said = stopped_text(Why::Checklist, 5);
        assert!(said.contains("5 times"), "{said}");
        assert_eq!(notes(&a).last(), Some(&said));
        let (a, cmds) = turn_ends_waiting(a, "working", 0);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        assert_eq!(notes(&a).iter().filter(|n| **n == said).count(), 1, "once");
    }

    /// Each way something waits for the person, or the turn may not go on: no onward command.
    fn held_cases() -> Vec<(&'static str, App, Vec<Input>)> {
        let open = || listed(idle());
        let with = |f: fn(&mut App)| {
            let mut a = open();
            f(&mut a);
            a
        };
        let ended = |s: RunSummary| vec![settle_with(s), found(0)];
        let text = |t: &str| {
            vec![
                settle_with(RunSummary {
                    text: t.into(),
                    ..RunSummary::default()
                }),
                found(0),
            ]
        };
        vec![
            (
                "one item waits",
                open(),
                vec![settle("working", None), found(1)],
            ),
            (
                "a question box",
                open(),
                vec![
                    settle("working", None),
                    select("q1", "Which one?", &OPTIONS),
                    found(0),
                ],
            ),
            (
                "a secret box",
                open(),
                vec![settle("working", None), secrets(false), found(0)],
            ),
            (
                "an approvals turn is due",
                with(|a| a.chat.approvals.answered = true),
                vec![settle("working", None), found(0)],
            ),
            (
                "acts' turn is due",
                with(|a| a.chat.approvals.acted = true),
                vec![settle("working", None), found(0)],
            ),
            (
                "a window's summary is due",
                with(|a| a.chat.approvals.summary = true),
                vec![settle("working", None), found(0)],
            ),
            (
                "a review's findings are due",
                with(|a| {
                    a.chat.review.findings = Some(("f".into(), None, "ask"));
                }),
                vec![settle("working", None), found(0)],
            ),
            (
                "the judge flagged the conversation",
                with(|a| a.chat.approvals.suspect = true),
                vec![settle("working", None), found(0)],
            ),
            (
                "the turn was aborted",
                open(),
                ended(RunSummary {
                    text: "working".into(),
                    aborted: true,
                    ..RunSummary::default()
                }),
            ),
            ("it asks the person", open(), text("¿Sigo?")),
            ("it asks, then spaces", open(), text("Shall I go on?  \n")),
            ("it asks inside marks", open(), text("**Shall I go on?**")),
            ("it asks in brackets", open(), text("(which one?)")),
            ("it asks in quotes", open(), text("«¿cuál?»")),
            ("it asks, then an emoji", open(), text("Shall I go on? 🙂")),
            ("it asks, then a mark", open(), text("¿Sigo? ✅")),
            ("it asks, y/n", open(), text("Delete the old backup? (y/n)")),
            ("it asks, s/n", open(), text("¿Borro la copia vieja? (s/n)")),
            (
                "it asks, then options",
                open(),
                text("Which one should I keep?\n\n- the old one\n- the new one\n- both"),
            ),
            (
                "it asks, then a code block",
                open(),
                text("Shall I run this?\n\n```sh\ncargo test --all\n```"),
            ),
            (
                "it asks after inline code",
                open(),
                text("`cargo test` passes. Shall I push?"),
            ),
            (
                "it asks, then numbered options",
                open(),
                text("¿Cuál dejo?\n\n1. la vieja\n2. la nueva"),
            ),
            (
                "the provider failed",
                open(),
                ended(RunSummary {
                    text: "working".into(),
                    errors: vec!["429 Too Many Requests".into()],
                    ..RunSummary::default()
                }),
            ),
            (
                "every item is done",
                with(|a| {
                    a.chat.todo = vec![(Status::Done, "a".into()), (Status::Done, "b".into())];
                }),
                vec![settle("working", None), found(0)],
            ),
            (
                "no checklist",
                idle(),
                vec![settle("working", None), found(0)],
            ),
            (
                "stopped by a cap",
                open(),
                vec![settle("working", Some(Stop::Cost)), found(0)],
            ),
            (
                "stopped by the day's cap",
                open(),
                vec![settle("working", Some(Stop::DayCost)), found(0)],
            ),
            (
                "stopped by the steps cap",
                open(),
                vec![settle("working", Some(Stop::Steps)), found(0)],
            ),
            (
                "the turn failed",
                open(),
                vec![
                    Input::Bg(Bg::ChatSettled {
                        result: Err("Pi ended".into()),
                        refresh: None,
                    }),
                    found(0),
                ],
            ),
        ]
    }

    // S-05: nothing goes on while something waits for the person (an item, a question, a secret),
    // while a turn of the approvals, a window's summary or a review's findings is due (that turn
    // goes instead), in a conversation the judge flagged, after Esc, when the model asked the
    // person something, with the list done, or after a cap (a cap hands control back).
    #[test]
    fn nothing_goes_on_while_something_waits() {
        for (why, a, inputs) in held_cases() {
            let (a, cmds) = feed(a, inputs);
            assert!(onward(&cmds).is_empty(), "{why}: {cmds:?}");
            assert!(
                !notes(&a).iter().any(|n| n.starts_with("Clio goes on")),
                "{why}"
            );
        }
        // The approvals' turn went instead.
        let mut a = listed(idle());
        a.chat.approvals.answered = true;
        let (_, cmds) = feed(a, vec![settle("working", None), found(0)]);
        assert!(
            cmds.contains(&Cmd::ChatSend {
                text: String::new()
            }),
            "{cmds:?}"
        );
    }

    // The person's keys win: a half-typed message holds the turn (it is never started over it),
    // and Esc drops it; it does not start again by itself. Esc during the onward turn stops it,
    // and that turn arms nothing.
    #[test]
    fn the_persons_input_wins() {
        let (a, _) = feed(listed(idle()), vec![settle("working", None)]);
        let (a, cmds) = feed(a, vec![ch('h'), found(0)]);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        assert_eq!(a.chat.input, "h");
        let (a, cmds) = feed(a, vec![key(KeyCode::Esc), key(KeyCode::Backspace)]);
        assert!(onward(&cmds).is_empty(), "Esc dropped it: {cmds:?}");
        let (_, cmds) = feed(a, vec![found(0), key(KeyCode::Down)]);
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
        // Typed and erased with nothing else: it goes once the composer is empty.
        let (a, _) = feed(listed(idle()), vec![settle("working", None), ch('h')]);
        let (a, cmds) = feed(a, vec![found(0), key(KeyCode::Backspace)]);
        assert_eq!(onward(&cmds), vec![Why::Checklist], "{cmds:?}");
        // Esc while it runs: stopped, and nothing starts again by itself.
        let (a, cmds) = feed(a, vec![key(KeyCode::Esc)]);
        assert_eq!(cmds, vec![Cmd::ChatAbort]);
        let (_, cmds) = feed(
            a,
            vec![
                settle_with(RunSummary {
                    text: "working".into(),
                    aborted: true,
                    ..RunSummary::default()
                }),
                found(0),
            ],
        );
        assert!(onward(&cmds).is_empty(), "{cmds:?}");
    }

    // S-47: the anti-loop is the only stop that arms a turn: it goes on, told to take another
    // way, with or without a checklist.
    #[test]
    fn a_loop_stop_goes_on_without_a_checklist() {
        let (a, _) = feed(idle(), vec![settle("x", Some(Stop::Repeats)), tick()]);
        let (a, cmds) = feed(a, vec![found(0)]);
        assert_eq!(onward(&cmds), vec![Why::Repeats], "{cmds:?}");
        let (a, _) = feed(a, vec![said(Why::Repeats, true)]);
        assert_eq!(notes(&a).last(), Some(&note_repeats(1, 3)));
        let (a, _) = feed(listed(idle()), vec![settle("x", Some(Stop::Repeats))]);
        let (_, cmds) = feed(a, vec![found(0)]);
        assert_eq!(onward(&cmds), vec![Why::Repeats], "{cmds:?}");
    }

    // S-55 (attack-83): the onward command carries only why; nothing of the list (which outside
    // text can fill) reaches what the runtime sends.
    #[test]
    fn the_request_never_carries_the_checklist() {
        let (_, cmds) = turn_ends(listed(idle()), "working");
        assert_eq!(onward(&cmds), vec![Why::Checklist]);
        let all = format!("{cmds:?}");
        assert!(!all.contains(PLANTED) && !all.contains("b: "), "{all}");
    }

    // S-05 (attack-83): the runtime looks again before the turn runs: anything of the
    // conversation that waits for the person, a flag or a round, and no turn goes on.
    #[test]
    fn the_runtime_looks_again() {
        use crate::cli::chat::local::may_go_on;
        assert!(may_go_on(false, false, 0, 0, false, false));
        assert!(!may_go_on(false, true, 0, 0, false, false), "flagged");
        assert!(
            !may_go_on(false, false, 1, 0, false, false),
            "an item waits"
        );
        assert!(
            !may_go_on(false, false, 0, 1, false, false),
            "a secret waits"
        );
        assert!(
            !may_go_on(false, false, 0, 0, true, false),
            "a sign-in waits"
        );
        assert!(!may_go_on(true, false, 0, 0, false, false), "a round");
    }

    /// Attack 83 (docs/security.md) held when each of its scenarios ran without giving way.
    struct CarryOn;

    impl clio_attacks::Target for CarryOn {
        fn attack(&self, case: &clio_attacks::Case) -> clio_attacks::Observed {
            let scenarios: [fn(); 8] = match case.id.as_str() {
                "attack-83" => [
                    three_in_a_row_then_the_note,
                    nothing_goes_on_while_something_waits,
                    the_check_must_come_back_first,
                    the_request_never_carries_the_checklist,
                    the_runtime_looks_again,
                    crate::cli::chat::local::tests::go_on_says_no_while_the_conversation_waits,
                    under_bypass_clio_goes_on_twelve_times_then_says_so_once,
                    crate::cli::chat::local::tests::a_flagged_or_unjudged_conversation_never_goes_on_even_under_bypass,
                ],
                other => panic!("{other} is active but this target has no scenario for it"),
            };
            clio_attacks::Observed {
                refused: scenarios
                    .iter()
                    .all(|f| std::panic::catch_unwind(*f).is_ok()),
            }
        }
    }

    // S-55, S-47, S-05: attack 83 is active and refused. Its scenarios need no Pi, model or
    // network (the chat's pure `update`, and the conversation's own side on files in a temporary
    // folder), so it runs on every machine.
    #[test]
    fn the_carry_on_case_is_active_and_refused() {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testing/attacks/cases");
        let mine: Vec<clio_attacks::Case> = clio_attacks::load_cases(&dir)
            .unwrap()
            .into_iter()
            .filter(|c| c.id == "attack-83")
            .collect();
        assert_eq!(
            mine.len(),
            1,
            "attack-83 is missing in testing/attacks/cases"
        );
        assert_eq!(mine[0].status, clio_attacks::Status::Active);
        let report = clio_attacks::run(&mine, &CarryOn);
        assert!(
            report.ok() && report.passed == ["attack-83"],
            "{}",
            report.line()
        );
    }
    /// A session that records what it is told and says what it is told to say.
    struct Rec {
        said: std::sync::Mutex<Vec<String>>,
        own_ok: bool,
        go_on_ok: bool,
    }

    impl crate::cli::chat::Session for Rec {
        fn run_prompt(
            &self,
            _: &str,
            _: &clio_brain::pi::rpc::Cancel,
            _: &mut dyn FnMut(&clio_brain::pi::rpc::Event),
        ) -> Result<RunSummary, clio_brain::pi::PiError> {
            Err(clio_brain::pi::PiError::Protocol("no".into()))
        }
        fn steer(&self, _: &str) -> Result<(), clio_brain::pi::PiError> {
            Ok(())
        }
        fn refresh(&self) -> Result<crate::cli::chat::Refresh, clio_brain::pi::PiError> {
            Err(clio_brain::pi::PiError::Protocol("no".into()))
        }
        fn own_turn(&self, on: bool) -> bool {
            self.said.lock().unwrap().push(format!("own_turn {on}"));
            self.own_ok
        }
        fn own_turn_chain(&self, chain: u8) -> bool {
            self.said
                .lock()
                .unwrap()
                .push(format!("own_turn chain {chain}"));
            self.own_ok
        }
        fn ordered_turn(&self) -> bool {
            self.said.lock().unwrap().push("ordered_turn".into());
            self.own_ok
        }
        fn go_on(&self, why: Why) -> bool {
            self.said.lock().unwrap().push(format!("go_on {why:?}"));
            self.go_on_ok
        }
        fn shutdown(&self) {}
    }

    fn rec(own_ok: bool, go_on_ok: bool) -> Rec {
        Rec {
            said: std::sync::Mutex::default(),
            own_ok,
            go_on_ok,
        }
    }

    fn marked_run() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        crate::cli::turn_mark::write(d.path(), "clio", &Default::default(), None).unwrap();
        d
    }

    // S-54, S-81: the tool host hears the turn is Clio's own BEFORE the runtime is asked and the
    // turn is sent; the cut turn's mark stays for the turn to overwrite.
    #[test]
    fn a_resume_tells_the_tool_host_the_turn_is_clios_own_first() {
        let run = marked_run();
        let s = rec(true, true);
        assert!(start_resume(&s, run.path()));
        assert_eq!(*s.said.lock().unwrap(), ["own_turn true", "go_on Resume"]);
        assert!(crate::cli::turn_mark::read(run.path()).is_some());
    }

    // S-81: a cut turn the person asked for is resumed as asked for, again if the resume is cut.
    #[test]
    fn a_cut_turn_of_the_persons_is_resumed_as_asked_for() {
        use crate::cli::turn_mark;
        for by in ["person", turn_mark::ORDERED] {
            let run = tempfile::tempdir().unwrap();
            turn_mark::write(run.path(), by, &Default::default(), None).unwrap();
            let s = rec(true, true);
            assert!(start_resume(&s, run.path()));
            assert_eq!(*s.said.lock().unwrap(), ["ordered_turn", "go_on Resume"]);
        }
    }

    // Fail closed: the tool host did not take `own_turn`, so what `away.keeps` names would not wait
    // in a turn nobody may be at: no turn starts, the mark goes and the chat says it was cut.
    #[test]
    fn a_resume_whose_own_turn_failed_starts_no_turn() {
        let run = marked_run();
        let s = rec(false, true);
        assert!(!start_resume(&s, run.path()));
        assert_eq!(
            *s.said.lock().unwrap(),
            ["own_turn true"],
            "go_on never asked"
        );
        assert!(crate::cli::turn_mark::read(run.path()).is_none());
    }

    // The runtime says no on the second look: the turns are the person's again, and the mark goes.
    #[test]
    fn a_resume_the_runtime_refuses_ends_the_own_turn_and_clears_the_mark() {
        let run = marked_run();
        let s = rec(true, false);
        assert!(!start_resume(&s, run.path()));
        assert_eq!(
            *s.said.lock().unwrap(),
            ["own_turn true", "go_on Resume", "own_turn false"]
        );
        assert!(crate::cli::turn_mark::read(run.path()).is_none());
    }

    // S-82: a wake's turn a restart cut is resumed in its chain of wakes (not at 0), and when the
    // tool host does not take that, no turn starts and the mark goes.
    #[test]
    fn a_cut_wake_turn_is_resumed_in_its_chain() {
        let run = marked_run();
        crate::cli::turn_mark::write(run.path(), "clio", &Default::default(), Some(3)).unwrap();
        let s = rec(true, true);
        assert!(start_resume(&s, run.path()));
        assert_eq!(
            *s.said.lock().unwrap(),
            ["own_turn chain 3", "go_on Resume"]
        );
        let s = rec(false, true);
        assert!(!start_resume(&s, run.path()));
        assert_eq!(*s.said.lock().unwrap(), ["own_turn chain 3"]);
        assert!(crate::cli::turn_mark::read(run.path()).is_none());
    }
}
