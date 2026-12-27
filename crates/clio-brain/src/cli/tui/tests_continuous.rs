//! One continuous conversation: `clio` reopens the last conversation, and the history of a
//! reopened session comes from its Pi file, a page at a time.

#![allow(clippy::unwrap_used)]

use clio_brain::pi::sessions::History;
use crossterm::event::KeyCode;
use serde_json::{Value, json};

use clio_brain::pi::preprompt::{Candidate, Hooks, PrePrompt, Recall, Settings};

use super::app::{
    Action, App, Bg, ChatInfo, Cmd, Confirm, Input, NOTHING_TO_REOPEN, OpenTarget, Screen,
};
use super::chat::{Item, earlier_note, summarised_note};
use super::panel::PanelData;
use super::tests::{ch, ctrl, feed, key};
use super::tests_gallery::{pi, screen_text};
use crate::cli::home::Dirs;
use crate::cli::pending::{self, Marks};
use crate::cli::setup::questions;

pub(super) fn message(role: &str, text: &str) -> Value {
    json!({"type": "message", "message": {"role": role, "content": [{"type": "text", "text": text}]}})
}

pub(super) fn page(entries: Vec<Value>, first: usize, more: bool) -> History {
    History {
        entries,
        first,
        more,
    }
}

pub(super) fn opened(id: &str, history: Vec<Value>) -> Box<ChatInfo> {
    Box::new(ChatInfo {
        id: id.into(),
        workspace: "/home/ivan".into(),
        history,
        refresh: None,
        presentation: false,
        notes: vec![],
        subagents: vec![],
        capped: false,
        resume: false,
        news: vec![],
        first_day: false,
        spent: false,
        channel: None,
    })
}

/// Opens the drawer's second row (`/s/2_b.jsonl`): the command, and the chat waiting for it.
fn open_second() -> (App, u64) {
    open_second_from(pi(true))
}

/// `open_second` from `a`.
fn open_second_from(mut a: App) -> (App, u64) {
    a.screen = Screen::Sessions;
    super::tests_gallery::choose(&mut a, "/s/2_b.jsonl");
    let (a, cmds) = feed(a, vec![key(KeyCode::Enter)]);
    let seq = match &cmds[..] {
        [
            Cmd::ChatOpen {
                seq,
                target: OpenTarget::Existing { reference },
            },
        ] if reference == "/s/2_b.jsonl" => *seq,
        _ => panic!("{cmds:?}"),
    };
    assert_eq!(a.chat.file.as_deref(), Some("/s/2_b.jsonl"));
    (a, seq)
}

fn texts(a: &App) -> Vec<String> {
    a.chat
        .items
        .iter()
        .map(|i| match i {
            Item::User(t) | Item::Note(t) => t.clone(),
            Item::Assistant { text, .. } => text.clone(),
            other => format!("{other:?}"),
        })
        .collect()
}

// The chat shows what the session's file recorded, not Pi's copy (after a compaction only the
// summary and the tail): every message, the person's without Clio's envelope, a quiet line where
// the file has a compaction and one on top while there is more. At the very top the page before
// is read, once, and the view stays where it was.
#[test]
fn a_reopened_session_shows_its_file_and_reads_the_page_before_at_the_top() {
    let (a, seq) = open_second();
    let wrapped = clio_brain::pi::envelope::wrap("2026-11-18 10:00 -05:00", "q2");
    let first = page(
        vec![
            message("user", "q1"),
            message("assistant", "a1"),
            json!({"type": "compaction", "summary": "s", "firstKeptEntryId": "x"}),
            message("user", &wrapped),
            message("assistant", "a2"),
        ],
        40,
        true,
    );
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::History {
            seq,
            previous: None,
            file: "/s/2_b.jsonl".into(),
            page: Ok(first),
        })],
    );
    let shown = [earlier_note(), "q1", "a1", summarised_note(), "q2", "a2"];
    assert_eq!(texts(&a), shown);
    // On screen while Pi starts, under the session's title.
    assert!(a.chat.opening);
    let s = screen_text(&a, 100, 30);
    assert!(
        s.contains("earlier messages · scroll up") && s.contains("What weighs"),
        "{s}"
    );
    // Pi is up: its own copy is not drawn over it.
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Ok(opened(
                "b",
                vec![json!({"role": "user", "content": "tail"})],
            )),
        })],
    );
    assert_eq!(texts(&a), shown);
    // Enough turns to scroll: up to the very top asks for the page before, once.
    let mut a = a;
    for n in 0..30 {
        a.chat.items.push(Item::User(format!("later {n}")));
    }
    let _ = screen_text(&a, 100, 30);
    let (a, cmds) = feed(a, vec![key(KeyCode::PageUp)]);
    assert!(cmds.is_empty(), "not at the top yet: {cmds:?}");
    let mut a = a;
    let mut asked = vec![];
    for _ in 0..20 {
        let _ = screen_text(&a, 100, 30);
        let (next, cmds) = feed(a, vec![key(KeyCode::PageUp)]);
        a = next;
        asked.extend(cmds);
    }
    assert_eq!(
        asked,
        vec![Cmd::LoadHistory {
            seq,
            file: "/s/2_b.jsonl".into(),
            before: 40,
        }]
    );
    let before = screen_text(&a, 100, 30);
    let row = |s: &str| s.lines().position(|l| l.contains("▌ q1")).unwrap();
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::History {
            seq,
            previous: None,
            file: "/s/2_b.jsonl".into(),
            page: Ok(page(
                vec![message("user", "q0"), message("assistant", "a0")],
                2,
                false,
            )),
        })],
    );
    assert_eq!(texts(&a)[..4], ["q0", "a0", "q1", "a1"]);
    assert_eq!(a.chat.earlier, None);
    let after = screen_text(&a, 100, 30);
    assert_eq!(row(&before), row(&after), "{before}\n{after}");
    // Nothing more to read.
    let (_, cmds) = feed(a, vec![key(KeyCode::PageUp)]);
    assert!(cmds.is_empty(), "{cmds:?}");
}

// A file that cannot be read: Pi's own copy, with a quiet line that says why.
#[test]
fn a_session_file_that_cannot_be_read_falls_back_to_pis_copy() {
    let (a, seq) = open_second();
    let (a, _) = feed(
        a,
        vec![
            Input::Bg(Bg::History {
                seq,
                previous: None,
                file: "/s/2_b.jsonl".into(),
                page: Err("Permission denied".into()),
            }),
            Input::Bg(Bg::ChatOpened {
                seq,
                result: Ok(opened(
                    "b",
                    vec![json!({"role": "user", "content": "tail"})],
                )),
            }),
        ],
    );
    let t = texts(&a);
    assert_eq!(t[0], "tail");
    assert!(
        t[1].contains("Permission denied") && t[1].contains("what Pi keeps"),
        "{t:?}"
    );
    // A page for a chat the person already left is dropped.
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::History {
            seq: seq + 7,
            previous: None,
            file: "/s/x.jsonl".into(),
            page: Ok(page(vec![message("user", "other")], 0, false)),
        })],
    );
    assert_eq!(texts(&a), t);
}

/// `clio` alone, as `run` starts it: the drawer's session, opened by itself.
fn resuming() -> (App, u64) {
    let mut a = pi(true);
    let cmds = super::sessions::resume(&mut a);
    let seq = match &cmds[..] {
        [
            Cmd::ChatOpen {
                seq,
                target: OpenTarget::Last { project },
            },
        ] if project == "/home/ivan/project" => *seq,
        _ => panic!("{cmds:?}"),
    };
    assert!(a.chat.opening && a.chat.resume && !a.chat.is_draft());
    (a, seq)
}

fn typed(text: &str) -> Vec<Input> {
    text.chars().map(ch).collect()
}

// `clio` reopens the last conversation: its history is on screen at once, the composer takes keys
// while Pi starts, and a message sent meanwhile goes out once it is up, after the history.
#[test]
fn clio_reopens_the_last_conversation_and_sends_what_was_typed_meanwhile() {
    let (a, seq) = resuming();
    let mut inputs = typed("and now /home");
    inputs.push(key(KeyCode::Enter));
    inputs.extend(typed("draft"));
    let (a, cmds) = feed(a, inputs);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert_eq!(a.chat.queued.as_deref(), Some("and now /home"));
    assert_eq!(a.chat.input, "draft");
    let (a, cmds) = feed(
        a,
        vec![
            Input::Bg(Bg::History {
                seq,
                previous: None,
                file: "/s/1_sid.jsonl".into(),
                page: Ok(page(
                    vec![message("user", "q1"), message("assistant", "a1")],
                    1,
                    false,
                )),
            }),
            Input::Bg(Bg::ChatOpened {
                seq,
                result: Ok(opened("sid", vec![])),
            }),
        ],
    );
    assert_eq!(texts(&a), ["q1", "a1", "and now /home"]);
    assert_eq!(
        cmds,
        vec![Cmd::ChatSend {
            text: "and now /home".into()
        }]
    );
    assert!(a.chat.running && a.chat.input == "draft");
    // The title is the session's, and the drawer marks it open.
    let mut a = a;
    a.sessions.loose = true;
    let at = super::sessions::open_pos(&a).unwrap();
    assert_eq!(a.sessions.entries(true)[at], super::sessions::Entry::Row(0));
    assert_eq!(a.chat.file.as_deref(), Some("/s/1_sid.jsonl"));
}

// No conversation to reopen: a draft, silently, and a message sent meanwhile starts the new one.
// One that cannot be reopened: a draft with a note that says why, and the message back in the
// composer, in front of what was typed since.
#[test]
fn with_none_or_a_failure_clio_opens_a_draft() {
    let (a, seq) = resuming();
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Err(NOTHING_TO_REOPEN.into()),
        })],
    );
    assert!(cmds.is_empty() && a.chat.is_draft() && a.chat.items.is_empty());
    let (a, seq) = resuming();
    let mut inputs = typed("hola");
    inputs.push(key(KeyCode::Enter));
    let (a, _) = feed(a, inputs);
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Err(NOTHING_TO_REOPEN.into()),
        })],
    );
    assert!(
        matches!(
            &cmds[..],
            [Cmd::ChatOpen {
                // Host mode: a new session of principal, never outside every channel (S-90).
                target: OpenTarget::Fresh { key },
                ..
            }] if key == "principal"
        ),
        "{cmds:?}"
    );
    assert_eq!(a.chat.queued.as_deref(), Some("hola"));
    let (a, seq) = resuming();
    let mut inputs = typed("hola");
    inputs.push(key(KeyCode::Enter));
    inputs.extend(typed("y"));
    let (a, _) = feed(a, inputs);
    let (a, cmds) = feed(
        a,
        vec![
            Input::Bg(Bg::History {
                seq,
                previous: None,
                file: "/s/1_sid.jsonl".into(),
                page: Ok(page(vec![message("user", "old")], 0, false)),
            }),
            Input::Bg(Bg::ChatOpened {
                seq,
                result: Err("Pi exited while starting (code 1)".into()),
            }),
        ],
    );
    assert!(cmds.is_empty() && a.chat.is_draft(), "{cmds:?}");
    let t = texts(&a);
    assert_eq!(t.len(), 1, "{t:?}");
    assert!(t[0].contains("could not reopen the last conversation") && t[0].contains("code 1"));
    assert_eq!(a.chat.input, "hola\ny");
}

// The last conversation is open in another terminal: `clio` does not fall back to an older one; it
// opens a draft and says why in one note.
#[test]
fn a_last_conversation_open_elsewhere_gives_a_new_one() {
    let (a, seq) = resuming();
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Err(crate::cli::chat::local::OPEN_ELSEWHERE.into()),
        })],
    );
    assert!(cmds.is_empty() && a.chat.is_draft(), "{cmds:?}");
    assert_eq!(
        texts(&a),
        ["your last conversation is open in another terminal: this is a new one"]
    );
}

// A note from opening (the session file changed after Clio closed it) is shown in the chat.
#[test]
fn a_note_from_opening_is_shown() {
    let (a, seq) = resuming();
    let mut info = opened("sid", vec![]);
    info.notes = vec!["the session file is not as Clio left it".into()];
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Ok(info),
        })],
    );
    assert_eq!(last_note(&a), "the session file is not as Clio left it");
}

// A session opened from the drawer that fails: the message sent meanwhile is back in the
// composer, and the chat says it could not open (it is not a new session to retry with Enter).
#[test]
fn a_drawer_session_that_fails_to_open_gives_the_message_back() {
    let (a, seq) = open_second();
    let mut inputs = typed("hola");
    inputs.push(key(KeyCode::Enter));
    let (a, _) = feed(a, inputs);
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Err("no key".into()),
        })],
    );
    assert_eq!(a.chat.input, "hola");
    assert!(a.chat.failed.is_some() && !a.chat.is_draft());
    assert!(!a.chat.items.contains(&Item::User("hola".into())));
}

/// A host-mode Pi session open on `sid`, a turn running.
fn turn_running() -> App {
    turn_running_in(true)
}

/// `turn_running`, in host mode or not.
fn turn_running_in(host: bool) -> App {
    let mut a = pi(host);
    a.chat = super::chat::Chat::opening(1, 0);
    a.chat.opened("sid".into(), "/w".into(), &[], None, 0);
    a.chat.running = true;
    a
}

/// The turn ends, Pi's context then holding `tokens` (none right after Pi compacted).
pub(super) fn settled(tokens: Option<u64>) -> Input {
    use clio_brain::pi::rpc::{ContextUsage, SessionStats};
    Input::Bg(Bg::ChatSettled {
        result: Ok(clio_brain::pi::rpc::RunSummary::default()),
        refresh: Some(crate::cli::chat::Refresh {
            stats: SessionStats {
                context: Some(ContextUsage {
                    tokens,
                    // Half of it is the 200k cap.
                    window: 400_000,
                    percent: None,
                }),
                ..SessionStats::default()
            },
            tainted: false,
            egress_denied: vec![],
            masked: 0,
            judge_silent: false,
            jobs: 0,
        }),
    })
}

fn last_note(a: &App) -> String {
    match a.chat.items.last() {
        Some(Item::Note(n)) => n.clone(),
        other => panic!("{other:?}"),
    }
}

// Copy mode, past the cap: the turn that ends is followed by the compaction `/compact` sends, and
// its result is the one line it leaves; what the person types meanwhile stays in the composer.
#[test]
fn a_context_over_the_cap_is_compacted_when_the_turn_ends() {
    let (a, cmds) = feed(turn_running_in(false), vec![settled(Some(150_000))]);
    assert_eq!(cmds, vec![Cmd::LoadSessions, check()]);
    assert!(!a.chat.compacting);
    let mut a = a;
    a.chat.running = true;
    let (a, cmds) = feed(a, vec![settled(Some(240_000))]);
    assert_eq!(cmds, vec![Cmd::LoadSessions, Cmd::Compact(String::new())]);
    assert!(a.chat.compacting && a.chat.auto_compact);
    assert!(
        !a.chat.items.iter().any(|i| matches!(i, Item::Note(_))),
        "no line before"
    );
    // Keys still go to the composer, at once.
    let (a, cmds) = feed(a, typed("sigo"));
    assert!(cmds.is_empty());
    assert_eq!(a.chat.input, "sigo");
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::Compacted(
            Ok("context compacted: from 240k to about 210k tokens".into()),
            None,
        ))],
    );
    // Idle again: now whether to ask about what waits is checked.
    assert!(
        matches!(cmds.as_slice(), [Cmd::CheckApprovals { session, .. }] if session == "sid"),
        "{cmds:?}"
    );
    assert!(!a.chat.compacting && !a.chat.auto_compact);
    assert_eq!(
        last_note(&a),
        "context compacted: from 240k to about 210k tokens",
        "its result only"
    );
    assert_eq!(a.chat.input, "sigo");
    // The person's own `/compact`, over the cap or not, says only what it did.
    let mut a = a;
    a.chat.compacting = true;
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::Compacted(
            Ok("context compacted".into()),
            None,
        ))],
    );
    assert_eq!(last_note(&a), "context compacted");
}

// An automatic compaction does not keep the person from quitting (Ctrl-C, /quit), and Esc stops
// it with a quiet note (Pi's `abort` cancels a compaction). A `/compact` the person asked for is
// still waited for, and Esc does nothing to it.
#[test]
fn an_automatic_compaction_can_be_left_or_stopped() {
    use crossterm::event::{KeyEvent, KeyModifiers};
    let ctrl_c = || Input::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    let (a, _) = feed(turn_running_in(false), vec![settled(Some(240_000))]);
    assert!(a.chat.compacting && a.chat.auto_compact);
    let (q, _) = feed(a, vec![ctrl_c()]);
    assert!(q.quit, "Ctrl-C quits");
    let (a, _) = feed(turn_running_in(false), vec![settled(Some(240_000))]);
    let mut inputs = typed("/quit");
    inputs.push(key(KeyCode::Enter));
    let (q, _) = feed(a, inputs);
    assert!(q.quit, "/quit quits");

    let (a, _) = feed(turn_running_in(false), vec![settled(Some(240_000))]);
    let (a, cmds) = feed(a, vec![key(KeyCode::Esc)]);
    assert_eq!(cmds, vec![Cmd::CompactAbort]);
    assert_eq!(last_note(&a), "stopping the automatic compaction…");
    let (a, cmds) = feed(a, vec![key(KeyCode::Esc)]);
    assert!(cmds.is_empty(), "once");
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::Compacted(
            Err("Compaction cancelled".into()),
            None,
        ))],
    );
    assert_eq!(last_note(&a), "the automatic compaction was stopped");
    assert!(!a.chat.compacting && !a.chat.aborting);

    // The person's own `/compact`: waited for.
    let (mut a, _) = feed(turn_running_in(false), vec![settled(Some(100_000))]);
    a.chat.compacting = true;
    let (a, cmds) = feed(a, vec![key(KeyCode::Esc), ctrl_c()]);
    assert!(cmds.is_empty() && !a.quit, "{cmds:?}");
    assert!(a.flash.as_deref().is_some_and(|f| f.contains("compacting")));
}

// Never while something waits: a question or approval on screen, an approved action still
// running, a message held. Nor without Pi's number (right after it compacted by itself).
#[test]
fn nothing_is_compacted_by_itself_while_something_waits() {
    use super::app::{Action, Confirm};
    type Set = fn(&mut App);
    let cases: [(&str, Set); 4] = [
        ("approval", |a| {
            a.confirm = Some(Confirm::new(
                Action::UndoSession,
                "sid".into(),
                0,
                String::new(),
            ));
        }),
        ("answering", |a| a.answering = 1),
        ("asks", |a| {
            let mut c = Confirm::new(Action::UndoSession, "x".into(), 0, String::new());
            c.session = "sid".into();
            a.asks.push_back(c);
        }),
        ("held", |a| a.chat.queued = Some("hola".into())),
    ];
    for (what, set) in cases {
        let mut a = turn_running_in(false);
        set(&mut a);
        let (a, cmds) = feed(a, vec![settled(Some(900_000))]);
        assert_eq!(cmds, vec![Cmd::LoadSessions], "{what}");
        assert!(!a.chat.compacting, "{what}");
    }
    let (_, cmds) = feed(turn_running_in(false), vec![settled(None)]);
    assert_eq!(cmds, vec![Cmd::LoadSessions, check()]);
}

/// The turn ended idle: whether to ask about what waits is checked.
fn check() -> Cmd {
    Cmd::CheckApprovals {
        session: "sid".into(),
        n: 1,
    }
}

/// A session opened with the turn a restart cut still to go on with (`Opened::resume`).
fn opened_cut(id: &str) -> Box<ChatInfo> {
    let mut i = opened(id, vec![]);
    i.resume = true;
    i
}

/// What of `cmds` starts or governs a turn (the rest is the chat's own bookkeeping).
fn turn_cmds(cmds: Vec<Cmd>) -> Vec<Cmd> {
    cmds.into_iter()
        .filter(|c| {
            matches!(
                c,
                Cmd::OwnTurn { .. }
                    | Cmd::ChatResume { .. }
                    | Cmd::ChatSend { .. }
                    | Cmd::ChatSteer { .. }
            )
        })
        .collect()
}

// S-55: a conversation a restart cut goes on by itself, ONCE: the own turn is on first (its
// `away.keeps` hold, a chat open is no proof anyone is there), then the turn the runtime checks
// again; it is counted and said like any turn she starts, and nothing asks for another.
#[test]
fn opening_a_conversation_a_restart_cut_goes_on_once() {
    let (a, seq) = open_second();
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Ok(opened_cut("b")),
        })],
    );
    // The own turn is told to the tool host by the resume itself, and only if that works
    // (`onward::start_resume`).
    assert_eq!(turn_cmds(cmds), vec![Cmd::ChatResume { run: "b".into() }]);
    assert!(a.chat.running);
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::Onward {
            why: crate::cli::chat::Why::Resume,
            started: true,
        })],
    );
    assert!(cmds.is_empty());
    assert_eq!(
        last_note(&a),
        crate::cli::tui::onward::note_resume(1, crate::cli::tui::onward::MAX_ONWARD)
    );
    let (_, cmds) = feed(a, vec![settled(Some(1000))]);
    assert!(
        !cmds.iter().any(|c| matches!(c, Cmd::ChatResume { .. })),
        "once: {cmds:?}"
    );
}

// S-55: the runtime says no (something waits after all): the chat says the turn was cut, starts
// nothing and the own turn is over.
#[test]
fn a_resume_the_runtime_refuses_says_so() {
    let (a, seq) = open_second();
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Ok(opened_cut("b")),
        })],
    );
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::Onward {
            why: crate::cli::chat::Why::Resume,
            started: false,
        })],
    );
    assert!(turn_cmds(cmds).is_empty() && !a.chat.running && !a.chat.onward.own);
    assert_eq!(last_note(&a), crate::cli::turn_mark::CUT_NOTE);
}

// Nothing to resume (the person closed it, a window was closed, something waits): the notes the
// opening made are shown and no turn starts.
#[test]
fn opening_with_nothing_to_resume_starts_no_turn() {
    let (a, seq) = open_second();
    let mut info = opened("b", vec![]);
    info.notes = vec![crate::cli::turn_mark::CUT_NOTE.into()];
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Ok(info),
        })],
    );
    assert!(
        turn_cmds(cmds).is_empty() && !a.chat.running && !a.chat.onward.own,
        "no turn"
    );
    assert_eq!(last_note(&a), crate::cli::turn_mark::CUT_NOTE);
}

// A message the person typed while the conversation opened is theirs: it goes out, not a resume.
#[test]
fn a_message_typed_while_opening_wins_over_the_resume() {
    let (a, seq) = open_second();
    let mut inputs = typed("hola");
    inputs.push(key(KeyCode::Enter));
    let (a, _) = feed(a, inputs);
    let (_, cmds) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Ok(opened_cut("b")),
        })],
    );
    assert_eq!(
        turn_cmds(cmds),
        vec![Cmd::ChatSend {
            text: "hola".into()
        }]
    );
}

// S-54: the turn she resumed is Clio's own; the person's next message ends that before its turn
// (their turn keeps what the chat's bypass allows), once.
#[test]
fn a_persons_message_ends_the_own_turn() {
    let (a, seq) = open_second();
    let (a, _) = feed(
        a,
        vec![
            Input::Bg(Bg::ChatOpened {
                seq,
                result: Ok(opened_cut("b")),
            }),
            Input::Bg(Bg::Onward {
                why: crate::cli::chat::Why::Resume,
                started: true,
            }),
            settled(Some(1000)),
        ],
    );
    assert!(a.chat.onward.own);
    let mut inputs = typed("sigue");
    inputs.push(key(KeyCode::Enter));
    let (a, cmds) = feed(a, inputs);
    assert_eq!(
        turn_cmds(cmds),
        vec![
            Cmd::OwnTurn { on: false },
            Cmd::ChatSend {
                text: "sigue".into()
            }
        ]
    );
    let mut inputs = vec![settled(Some(1000))];
    inputs.extend(typed("otra"));
    inputs.push(key(KeyCode::Enter));
    let (_, cmds) = feed(a, inputs);
    assert_eq!(
        turn_cmds(cmds),
        vec![Cmd::ChatSend {
            text: "otra".into()
        }]
    );
}

// What an open took (notices, the one-time line) and its answer finds stale (the person already
// went to another conversation) is given back, not lost.
#[test]
fn what_a_stale_open_took_goes_back() {
    let (a, seq) = open_second();
    let mut info = opened("b", vec![]);
    info.news = vec!["Clio went on by herself (resume): done".into()];
    let (_, cmds) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq: seq + 7,
            result: Ok(info),
        })],
    );
    assert_eq!(
        cmds,
        vec![Cmd::GiveBack {
            news: vec!["Clio went on by herself (resume): done".into()]
        }]
    );
}

/// A due wake of conversation `run`.
fn due_wake(id: &str, run: &str) -> clio_toolhost::wakes::Wake {
    clio_toolhost::wakes::Wake {
        id: id.into(),
        name: "check-build".into(),
        run: run.into(),
        session: "s1".into(),
        at_ms: 0,
        until_ms: None,
        note: "look at the build".into(),
        created_ms: 0,
        chain: 1,
        from: None,
        state: clio_toolhost::wakes::WakeState::Waiting,
    }
}

/// The chat open on `sid`, idle, nothing waiting.
fn idle_chat() -> App {
    let (a, _) = feed(
        turn_running(),
        vec![
            settled(Some(1000)),
            Input::Bg(Bg::Approvals {
                session: "sid".into(),
                waiting: 0,
                n: 1,
            }),
        ],
    );
    assert!(super::onward::idle(&a), "idle");
    a
}

fn wakes_due(ws: Vec<clio_toolhost::wakes::Wake>) -> Input {
    Input::Bg(Bg::WakesDue(ws))
}

fn fired(cmds: &[Cmd]) -> Vec<String> {
    cmds.iter()
        .filter_map(|c| match c {
            Cmd::ChatWake { run, id } if run == "sid" => Some(id.clone()),
            Cmd::ChatWake { .. } => panic!("{c:?}"),
            _ => None,
        })
        .collect()
}

// S-82: with the chat open on the screen, the chat looks at its due wakes every 20 s (not while
// it opens), and fires one once it is idle: a box, a turn running or text in the composer holds
// it. One fire at a time: a second due wake waits for the first's turn.
#[test]
fn the_open_chat_fires_its_due_wake_when_idle() {
    let a = idle_chat();
    let t = a.now_ms + 1;
    let (a, cmds) = feed(a, vec![Input::Tick(t)]);
    let checks = |cmds: &[Cmd]| {
        cmds.iter()
            .filter(|c| matches!(c, Cmd::CheckWakes { run } if run == "sid"))
            .count()
    };
    assert_eq!(checks(&cmds), 1, "{cmds:?}");
    let now = a.now_ms;
    let (a, cmds) = feed(a, vec![Input::Tick(now + 19_000)]);
    assert_eq!(checks(&cmds), 0, "every 20 s");
    let (a, cmds) = feed(a, vec![Input::Tick(now + 20_000)]);
    assert_eq!(checks(&cmds), 1);
    let (_, cmds) = feed(turn_running(), vec![Input::Tick(1)]);
    assert_eq!(checks(&cmds), 0, "not while a turn runs");
    let mut opening = idle_chat();
    opening.chat.opening = true;
    let (_, cmds) = feed(opening, vec![Input::Tick(1)]);
    assert_eq!(checks(&cmds), 0, "not before the conversation is open");
    let mut away = idle_chat();
    away.screen = Screen::Sessions;
    let (_, cmds) = feed(away, vec![Input::Tick(1)]);
    assert_eq!(checks(&cmds), 0, "only with the chat on the screen");

    let (a, cmds) = feed(
        a,
        vec![wakes_due(vec![
            due_wake("w1", "sid"),
            due_wake("w2", "sid"),
        ])],
    );
    assert_eq!(fired(&cmds), ["w1"]);
    assert!(a.chat.running && a.chat.onward.own);
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::WakeFired {
            notes: vec![],
            started: true,
        })],
    );
    assert!(fired(&cmds).is_empty(), "one at a time");
    assert_eq!(last_note(&a), "Clio runs her wake «check-build»");
    // Held: a box, a turn running, text in the composer.
    let mut boxed = idle_chat();
    boxed.confirm = Some(super::app::Confirm::new(
        super::app::Action::Approve,
        "p1".into(),
        0,
        String::new(),
    ));
    let (_, cmds) = feed(boxed, vec![wakes_due(vec![due_wake("w1", "sid")])]);
    assert!(fired(&cmds).is_empty());
    let (_, cmds) = feed(turn_running(), vec![wakes_due(vec![due_wake("w1", "sid")])]);
    assert!(fired(&cmds).is_empty());
    let (_, cmds) = feed(
        idle_chat(),
        typed("h")
            .into_iter()
            .chain([wakes_due(vec![due_wake("w1", "sid")])])
            .collect(),
    );
    assert!(fired(&cmds).is_empty());
    // A stop of the person's, or a cap, holds every turn of Clio's own until they write (S-55).
    let mut held = idle_chat();
    held.chat.onward.capped = true;
    let (_, cmds) = feed(held, vec![wakes_due(vec![due_wake("w1", "sid")])]);
    assert!(fired(&cmds).is_empty());
}

fn web_taken(ids: &[&str], text: &str) -> crate::cli::web::chat::Taken {
    crate::cli::web::chat::Taken {
        turn: 4,
        queued: ids
            .iter()
            .map(|id| crate::cli::web::chat::Queued {
                client_id: (*id).into(),
                text: text.into(),
                at_ms: 0,
                sign_in: None,
                answer: None,
                quiet: false,
                idea: None,
                again: false,
            })
            .collect(),
    }
}

// One runner per channel: the terminal's host-mode chat, idle, looks every second for what the
// page left for its channel and runs it as the person's message, shown as typed; a turn that
// started meanwhile gives it back to wait, first. Not while a turn runs, nor in copy mode.
#[test]
fn the_terminal_takes_the_pages_messages_as_its_next_turn() {
    let takes = |cmds: &[Cmd]| {
        cmds.iter()
            .filter(|c| matches!(c, Cmd::WebTake { run } if run == "sid"))
            .count()
    };
    let a = idle_chat();
    let t = a.now_ms + 1;
    let (a, cmds) = feed(a, vec![Input::Tick(t)]);
    assert_eq!(takes(&cmds), 1, "{cmds:?}");
    let (a, cmds) = feed(a, vec![Input::Tick(t + 500)]);
    assert_eq!(takes(&cmds), 0, "once a second");
    let (_, cmds) = feed(turn_running(), vec![Input::Tick(1)]);
    assert_eq!(takes(&cmds), 0, "not while a turn runs");
    let mut copy = turn_running_in(false);
    copy.chat.running = false;
    let (_, cmds) = feed(copy, vec![Input::Tick(1)]);
    assert_eq!(takes(&cmds), 0, "copy mode has no channels");
    let taken = web_taken(&["c1"], "hola desde la web");
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::WebTaken(Some((
            "principal".into(),
            taken.clone(),
        ))))],
    );
    assert_eq!(
        cmds,
        [Cmd::ChatSendWeb {
            key: "principal".into(),
            taken: taken.clone()
        }]
    );
    assert!(a.chat.running);
    assert_eq!(
        a.chat.items.last(),
        Some(&Item::User("hola desde la web".into()))
    );
    // A turn runs now: what comes next from the page waits again.
    let (_, cmds) = feed(
        a,
        vec![Input::Bg(Bg::WebTaken(Some((
            "principal".into(),
            taken.clone(),
        ))))],
    );
    assert_eq!(
        cmds,
        [Cmd::WebPutBack {
            key: "principal".into(),
            taken
        }]
    );
}

// S-90: a new conversation begun on the page is `/new` in the terminal open on that channel, and its
// session opens at once, so the terminal still runs what the page sends next: what was there stays
// above the line, and what is typed stays typed. Not while a turn runs, nor for another conversation.
#[test]
fn a_new_conversation_from_the_page_is_new_here_too() {
    let asked = |run: &str| vec![Input::Bg(Bg::WebNew { run: run.into() })];
    let (_, cmds) = feed(turn_running(), asked("sid"));
    assert!(cmds.is_empty(), "not while a turn runs");
    let mut a = idle_chat();
    a.chat.items.push(Item::User("lo de antes".into()));
    a.chat.channel = Some(("casa".into(), "Casa".into()));
    a.chat.set_input("a medio escribir".into());
    a.screen = Screen::Help;
    let (a, cmds) = feed(a, asked("otra"));
    assert!(cmds.is_empty() && a.chat.session_id == "sid");
    let (a, cmds) = feed(a, asked("sid"));
    let seq = a.chat.seq;
    let target = OpenTarget::Fresh { key: "casa".into() };
    assert_eq!(cmds, [Cmd::ChatClose, Cmd::ChatOpen { seq, target }]);
    let n = a.chat.items.len();
    assert_eq!(
        a.chat.items[n - 2..],
        [
            Item::User("lo de antes".into()),
            Item::Note(crate::cli::tui::chat::new_session_note().into())
        ]
    );
    assert_eq!(
        (a.chat.input.as_str(), a.chat.cursor),
        ("a medio escribir", 16)
    );
    assert!(a.chat.opening && a.screen == Screen::Help);
}

// A message the terminal took from the page whose turn the Claude bridge refused (`local::stuck`)
// goes again, once, in the renewed session, as a typed one does (#293): shown once, last, and
// without the refusal; the page's turn goes on with it. Refused again: not sent, and the page's
// turn ends there (`PageTurnEnd`).
#[test]
fn a_message_from_the_page_goes_again_in_the_renewed_session() {
    use crate::cli::chat::carry::Why;
    let text = "hola desde la web";
    let taken = web_taken(&["c1"], text);
    let (mut a, _) = feed(
        idle_chat(),
        vec![Input::Bg(Bg::WebTaken(Some(("principal".into(), taken))))],
    );
    assert!(a.chat.running);
    a.chat
        .items
        .push(Item::Error("prompt-capture: no capture".into()));
    let refused = |a: App| {
        let Input::Bg(Bg::ChatSettled { refresh, .. }) = settled(Some(10)) else {
            unreachable!()
        };
        let summary = clio_brain::pi::rpc::RunSummary {
            errors: vec!["prompt-capture: no capture for this system prompt".into()],
            ..Default::default()
        };
        feed(
            a,
            vec![Input::Bg(Bg::ChatSettled {
                result: Ok(summary),
                refresh,
            })],
        )
    };
    let (a, cmds) = refused(a);
    assert_eq!(rotates(&cmds), [Why::Cap], "{cmds:?}");
    assert!(!cmds.contains(&Cmd::PageTurnEnd));
    assert_eq!(a.chat.queued.as_deref(), Some(text));
    let mine = Item::User(text.into());
    assert_eq!(a.chat.items.iter().filter(|i| **i == mine).count(), 1);
    assert_eq!(a.chat.items.last(), Some(&mine));
    assert!(!a.chat.items.iter().any(|i| matches!(i, Item::Error(_))));
    let mut a = a;
    (a.chat.running, a.chat.opening, a.chat.queued) = (true, false, None);
    let (a, cmds) = refused(a);
    assert!(cmds.contains(&Cmd::PageTurnEnd), "{cmds:?}");
    assert_eq!(a.chat.queued, None);
}

// The page's stop of the turn that runs here shows and does what Esc does: said once (also when
// Esc came first), and Clio starts no turn of her own after it, her checklist open or not.
#[test]
fn the_pages_stop_is_the_terminals_esc() {
    let notes = |a: &App| {
        let mine = |i: &&Item| matches!(i, Item::Note(n) if n.contains("aborting the turn"));
        a.chat.items.iter().filter(mine).count()
    };
    let mut a = turn_running();
    a.chat.todo = vec![(super::todo::Status::Pending, "algo".into())];
    let (a, cmds) = feed(
        a,
        vec![
            Input::Bg(Bg::WebStop),
            Input::Bg(Bg::WebStop),
            key(KeyCode::Esc),
        ],
    );
    assert_eq!(cmds, [], "the turn's own thread cuts it");
    assert!(a.chat.aborting);
    assert_eq!(notes(&a), 1);
    let (a, _) = feed(a, vec![settled(Some(1000))]);
    assert!(!a.chat.aborting && a.chat.onward.armed.is_none());
}

// A chat that opens the channel while the page's turn runs shows that turn as it goes (the
// person's words, Clio's text, her tools by name) and lets it go at its end: the history read
// again has it whole. Another chat's events, or events with no turn begun, show nothing.
#[test]
fn a_chat_opening_shows_the_pages_turn_as_it_goes() {
    let mut a = pi(true);
    a.chat = super::chat::Chat::opening(3, 0);
    let ev = |seq: u64, ev: Value| Input::Bg(Bg::WebEvent { seq, ev });
    let (a, _) = feed(
        a,
        vec![
            ev(3, json!({"kind": "text_delta", "text": "sin turno"})),
            ev(3, json!({"kind": "turn_start", "turn": 1, "text": "hola"})),
            ev(3, json!({"kind": "text_delta", "text": "Ho"})),
            ev(3, json!({"kind": "text_delta", "text": "la"})),
            ev(2, json!({"kind": "text_delta", "text": "de otro chat"})),
            ev(
                3,
                json!({"kind": "tool", "name": "bash", "state": "start", "seq": 5}),
            ),
            ev(
                3,
                json!({"kind": "tool", "name": "bash", "state": "end", "error": true}),
            ),
        ],
    );
    let kinds: Vec<String> = a
        .chat
        .items
        .iter()
        .map(|i| match i {
            Item::User(t) => format!("user {t}"),
            Item::Assistant { text, .. } => format!("clio {text}"),
            Item::Tool { name, state, .. } => format!("tool {name} {state:?}"),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(kinds, ["user hola", "clio Hola", "tool bash Failed"]);
    let (a, _) = feed(a, vec![ev(3, json!({"kind": "turn_end", "turn": 1}))]);
    assert!(a.chat.items.is_empty(), "{:?}", a.chat.items);
}

// S-82: the person typing is never run over: the chat says once that the wake is due and runs
// when they send or clear the line; clearing it fires it.
#[test]
fn a_due_wake_does_not_run_over_what_the_person_types() {
    let note = "wake «check-build» is due: it runs when you send or clear the line";
    let (a, cmds) = feed(
        idle_chat(),
        typed("ho")
            .into_iter()
            .chain([wakes_due(vec![due_wake("w1", "sid")])])
            .collect(),
    );
    assert!(fired(&cmds).is_empty());
    assert_eq!(last_note(&a), note);
    let notes = |a: &App| {
        a.chat
            .items
            .iter()
            .filter(|i| matches!(i, Item::Note(n) if n == note))
            .count()
    };
    let (a, cmds) = feed(
        a,
        vec![ch('l'), wakes_due(vec![due_wake("w1", "sid")]), ch('a')],
    );
    assert!(fired(&cmds).is_empty());
    assert_eq!(notes(&a), 1, "once");
    assert_eq!(a.chat.input, "hola");
    let back = || key(KeyCode::Backspace);
    let (a, cmds) = feed(a, vec![back(), back(), back()]);
    assert!(fired(&cmds).is_empty());
    let (_, cmds) = feed(a, vec![back()]);
    assert_eq!(fired(&cmds), ["w1"]);
}

// S-54: a wake's turn in the chat is Clio's own: the runtime tells the tool host so before the
// turn (`Cmd::ChatWake`), the chat counts it so, and the person's next message ends it first.
// A fire the runtime could not start leaves the chat idle, with what it said.
#[test]
fn a_wake_turn_in_the_chat_is_an_own_turn() {
    let (a, cmds) = feed(idle_chat(), vec![wakes_due(vec![due_wake("w1", "sid")])]);
    assert_eq!(
        turn_cmds(cmds.clone()),
        vec![],
        "the runtime sends the turn"
    );
    assert_eq!(fired(&cmds), ["w1"]);
    assert!(a.chat.onward.own);
    let (a, _) = feed(
        a,
        vec![
            Input::Bg(Bg::WakeFired {
                notes: vec![],
                started: true,
            }),
            settled(Some(1000)),
        ],
    );
    let mut inputs = typed("sigue");
    inputs.push(key(KeyCode::Enter));
    let (_, cmds) = feed(a, inputs);
    assert_eq!(
        turn_cmds(cmds),
        vec![
            Cmd::OwnTurn { on: false },
            Cmd::ChatSend {
                text: "sigue".into()
            }
        ]
    );
    // Not started (the claim was another's, the tool host said no): idle again, its notes said.
    let (a, _) = feed(idle_chat(), vec![wakes_due(vec![due_wake("w1", "sid")])]);
    let dropped =
        "wake «check-build» was dropped: it stayed in an earlier conversation · clio wakes show w1";
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::WakeFired {
            notes: vec![dropped.into()],
            started: false,
        })],
    );
    assert!(!a.chat.running);
    assert_eq!(last_note(&a), dropped);
    assert!(fired(&cmds).is_empty(), "w1 is not fired again");
}

// S-82: a wake of another conversation is never this chat's to fire; one the look dropped is said.
#[test]
fn the_chat_does_not_fire_another_conversations_wake() {
    let (a, cmds) = feed(idle_chat(), vec![wakes_due(vec![due_wake("w1", "other")])]);
    assert!(fired(&cmds).is_empty() && !a.chat.running);
    let mut w = due_wake("w2", "sid");
    w.state = clio_toolhost::wakes::WakeState::Dropped {
        why: crate::cli::away::PAST.into(),
    };
    let (a, cmds) = feed(a, vec![wakes_due(vec![w])]);
    assert!(fired(&cmds).is_empty() && !a.chat.running);
    assert!(
        last_note(&a).starts_with("wake «check-build» was dropped: it was due at"),
        "{}",
        last_note(&a)
    );
}

fn news_due(n: usize) -> Input {
    Input::Bg(Bg::NewsDue {
        run: "sid".into(),
        n,
    })
}

fn news_turns(cmds: &[Cmd]) -> usize {
    cmds.iter()
        .filter(|c| match c {
            Cmd::ChatNews { run } if run == "sid" => true,
            Cmd::ChatNews { .. } => panic!("{c:?}"),
            _ => false,
        })
        .count()
}

/// The chat open on `sid`, idle, with the person's bypass on.
fn idle_bypass() -> App {
    let mut a = idle_chat();
    a.chat.approvals.bypass = true;
    a
}

// S-54, S-84: under bypass, what the round found starts a turn of Clio's own in the open chat once
// it is idle (`Cmd::ChatNews`), once; the chat shows what the turn acts on, and the person's next
// message ends the own turn first. Text in the composer, a turn running or a stop of the person's
// holds it; one the runtime did not start leaves the chat idle.
#[test]
fn the_news_turn_is_an_own_turn() {
    let (a, cmds) = feed(idle_bypass(), vec![news_due(2)]);
    assert_eq!(news_turns(&cmds), 1, "{cmds:?}");
    assert_eq!(turn_cmds(cmds), vec![], "the runtime sends the turn");
    assert!(a.chat.running && a.chat.onward.own);
    let finding = "the round at 10:00: «meeting-friday» A meeting on Friday at 10.";
    let (a, cmds) = feed(
        a,
        vec![
            Input::Bg(Bg::WakeFired {
                notes: vec![crate::cli::away::NEWS_NOTE.into(), finding.into()],
                started: true,
            }),
            settled(Some(1000)),
            Input::Bg(Bg::Approvals {
                session: "sid".into(),
                waiting: 0,
                n: 2,
            }),
        ],
    );
    assert!(super::onward::idle(&a), "idle again");
    assert_eq!(news_turns(&cmds), 0, "once");
    assert_eq!(last_note(&a), finding);
    let mut inputs = typed("sigue");
    inputs.push(key(KeyCode::Enter));
    let (_, cmds) = feed(a, inputs);
    assert_eq!(
        turn_cmds(cmds),
        vec![
            Cmd::OwnTurn { on: false },
            Cmd::ChatSend {
                text: "sigue".into()
            }
        ]
    );
    // Held.
    let (_, cmds) = feed(
        idle_bypass(),
        typed("h").into_iter().chain([news_due(1)]).collect(),
    );
    assert_eq!(news_turns(&cmds), 0, "the person types");
    let mut running = turn_running();
    running.chat.approvals.bypass = true;
    let (_, cmds) = feed(running, vec![news_due(1)]);
    assert_eq!(news_turns(&cmds), 0, "a turn runs");
    let mut held = idle_bypass();
    held.chat.onward.capped = true;
    let (_, cmds) = feed(held, vec![news_due(1)]);
    assert_eq!(news_turns(&cmds), 0, "a stop of the person's");
    // Not started: idle again, and not asked again until the next look counts them.
    let (a, _) = feed(idle_bypass(), vec![news_due(1)]);
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::WakeFired {
            notes: vec![],
            started: false,
        })],
    );
    assert!(!a.chat.running);
    assert_eq!(news_turns(&cmds), 0);
}

// S-55: without bypass the open chat starts no news turn: the findings wait for the chat's next
// open, which shows them and gives them with the person's next message.
#[test]
fn without_bypass_the_open_chat_starts_no_news_turn() {
    let (a, cmds) = feed(idle_chat(), vec![news_due(1)]);
    assert_eq!(news_turns(&cmds), 0);
    assert!(!a.chat.running && !a.chat.onward.own);
}

// S-84: a count of another conversation's (the person went to another one before it came) starts
// nothing here.
#[test]
fn the_news_count_of_another_conversation_starts_nothing() {
    let other = Input::Bg(Bg::NewsDue {
        run: "other".into(),
        n: 1,
    });
    let (a, cmds) = feed(idle_bypass(), vec![other]);
    assert_eq!(news_turns(&cmds), 0);
    assert!(!a.chat.running);
}

// ---------------------------------------------------------------- the first day's bypass offer

/// A temporary install: the judge on or off, and the first day as answers.json notes it.
fn first_day_dirs(t: &std::path::Path, judge: bool, first_day: Option<&str>) -> Dirs {
    let d = Dirs {
        config: t.join("config"),
        data: t.join("data"),
        runs: t.join("data/runs"),
        runtime: None,
        home: t.join("home"),
    };
    judge_set(&d, judge);
    std::fs::create_dir_all(&d.data).unwrap();
    if let Some(v) = first_day {
        questions::note(&d, vec![("first_day", questions::Record::new(v))]);
    }
    d
}

fn judge_set(d: &Dirs, on: bool) {
    let mut cfg = crate::cli::home::Config::default_with(vec!["pi".into()]);
    cfg.jev.enabled = on;
    std::fs::create_dir_all(&d.config).unwrap();
    std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
}

fn said(d: &Dirs, id: &str) -> Option<String> {
    questions::load(d).get(id).map(|r| r.answer.clone())
}

/// The runtime's answer to `Cmd::BypassOffer` in a chat with no marks: `over` is whether the
/// memory holds the first day's last entry.
fn offer(d: &Dirs, over: bool) -> Option<Confirm> {
    pending::bypass_offer(d, || over, &Marks::default(), None)
}

/// A turn running in a host-mode chat whose first day may still end (`ChatInfo::first_day`).
fn first_day_turn() -> App {
    let mut a = turn_running();
    a.chat.first_day = true;
    a
}

fn offers(cmds: &[Cmd]) -> usize {
    cmds.iter().filter(|c| **c == Cmd::BypassOffer).count()
}

// S-72: the chat asks at the end of each turn while the first day may end; the runtime opens the
// `/bypass on` box once the memory holds the skill's last entry and notes the first day done; the
// offer is noted made once the box is on screen, and never comes again. The box comes after its
// line.
#[test]
fn bypass_is_offered_once_at_the_end_of_the_first_day() {
    let (_, cmds) = feed(turn_running(), vec![settled(Some(1000))]);
    assert_eq!(offers(&cmds), 0, "not a first day: {cmds:?}");
    let (a, cmds) = feed(first_day_turn(), vec![settled(Some(1000))]);
    assert_eq!(offers(&cmds), 1, "{cmds:?}");
    let t = tempfile::tempdir().unwrap();
    let d = first_day_dirs(t.path(), true, Some("pending"));
    // The skill is not over: nothing, and the next turn asks again.
    assert!(offer(&d, false).is_none());
    assert_eq!(said(&d, "first_day").as_deref(), Some("pending"));
    assert_eq!(said(&d, "bypass.offered"), None);
    let c = offer(&d, true).unwrap();
    assert_eq!(said(&d, "first_day").as_deref(), Some("done"));
    assert_eq!(said(&d, "bypass.offered"), None, "not shown yet");
    let (a, cmds) = feed(a, vec![Input::Bg(Bg::BypassOffer(Some(Box::new(c))))]);
    assert_eq!(a.confirm.as_ref().unwrap().action, Action::Bypass);
    assert_eq!(shown(&cmds), 1, "{cmds:?}");
    pending::offer_shown(&d);
    assert_eq!(said(&d, "bypass.offered").as_deref(), Some("yes"));
    assert!(offer(&d, true).is_none(), "once");
    // Its line, then what the question asks, whole.
    assert_eq!(
        a.chat.items.iter().rev().nth(1),
        Some(&Item::Note(pending::bypass_offer_line().into()))
    );
    assert!(matches!(a.chat.items.last(), Some(Item::Detail(_))));
    assert_eq!(
        pending::bypass_offer_line(),
        "Clio can finish work without stopping at each step. This is the same switch as /bypass on:"
    );
    // Offered: the chat stops asking.
    let mut a = a;
    a.chat.running = true;
    let (_, cmds) = feed(a, vec![settled(Some(1000))]);
    assert_eq!(offers(&cmds), 0, "{cmds:?}");
    // Not over yet: the chat asks again at the next turn's end.
    let (a, _) = feed(first_day_turn(), vec![Input::Bg(Bg::BypassOffer(None))]);
    assert!(a.confirm.is_none() && a.chat.first_day);
}

// S-72: the offer is the `/bypass on` box itself (the same value, marks and all), shown the same
// way as the one `/bypass on` asks for.
#[test]
fn the_offer_is_the_bypass_box_itself() {
    let t = tempfile::tempdir().unwrap();
    let d = first_day_dirs(t.path(), true, Some("pending"));
    let m = Marks::default();
    let asked = pending::bypass_ask(&d, &m, None).unwrap();
    let offered = pending::bypass_offer(&d, || true, &m, None).unwrap();
    assert_eq!(offered, asked);
    let (by_command, _) = feed(
        first_day_turn(),
        vec![Input::Bg(Bg::Confirm(Ok(Box::new(asked))))],
    );
    let (by_offer, _) = feed(
        first_day_turn(),
        vec![Input::Bg(Bg::BypassOffer(Some(Box::new(offered))))],
    );
    assert_eq!(by_offer.confirm, by_command.confirm);
    assert!(by_offer.confirm.is_some());
}

// S-72: a copy (the jail) is never offered bypass, nor an install that had no first day (bypass
// on already: `bypass_already_on_at_the_first_days_end_is_never_offered`).
#[test]
fn bypass_is_not_offered_in_the_jail_or_without_a_first_day() {
    let t = tempfile::tempdir().unwrap();
    let d = first_day_dirs(t.path(), true, Some("pending"));
    assert!(pending::offer_due(&d, true));
    assert!(!pending::offer_due(&d, false), "the jail");
    let old = tempfile::tempdir().unwrap();
    assert!(!pending::offer_due(
        &first_day_dirs(old.path(), true, None),
        true
    ));
    // Once offered, a new chat does not ask either.
    assert!(offer(&d, true).is_some());
    pending::offer_shown(&d);
    assert!(!pending::offer_due(&d, true));
}

// S-72: `n` in the offered box leaves bypass off, and the offer does not come back.
#[test]
fn saying_no_to_the_offer_leaves_bypass_off_and_is_not_asked_again() {
    let t = tempfile::tempdir().unwrap();
    let d = first_day_dirs(t.path(), true, Some("pending"));
    let c = offer(&d, true).unwrap();
    let mut a = first_day_turn();
    a.chat.running = false;
    let (a, cmds) = feed(a, vec![Input::Bg(Bg::BypassOffer(Some(Box::new(c))))]);
    assert_eq!(shown(&cmds), 1);
    pending::offer_shown(&d);
    let (a, cmds) = feed(a, vec![Input::Tick(9_000), ch('n')]);
    assert!(cmds.is_empty() && a.confirm.is_none(), "{cmds:?}");
    assert!(pending::bypass_now(&d).is_none());
    assert!(offer(&d, true).is_none());
    assert!(!pending::offer_due(&d, true));
}

/// A memory that knows the person, with or without the first day's last entry.
struct Known(Option<bool>);

impl Recall for Known {
    fn fixed(&self) -> Vec<Candidate> {
        vec![]
    }
    fn candidates(&self, _q: &str, _l: usize) -> Vec<Candidate> {
        vec![]
    }
    fn first_day_over(&self) -> Option<bool> {
        self.0
    }
}

fn reopened(first_day: bool, over: Option<bool>) -> PrePrompt {
    PrePrompt::new(
        None,
        vec![],
        Some(std::sync::Arc::new(Known(over))),
        std::sync::Arc::new(|s| Ok(s.to_owned())),
        Hooks::none(),
        Settings {
            memory: true,
            tool_hints: false,
            presentation: true,
            language: None,
            generated_phrase: true,
            first_day,
            greeted: false,
        },
    )
}

// S-72: a chat closed in the middle of the first day: at the next open the memory knows the
// person, but the first day is pending, so Clio goes on with the skill (the same request, with
// the passphrase line step 8 needs); once the memory holds the last entry she does not, and the
// turn's end brings the box.
#[test]
fn a_chat_closed_mid_first_day_resumes_and_gets_the_offer_at_the_end() {
    let t = tempfile::tempdir().unwrap();
    let d = first_day_dirs(t.path(), true, Some("pending"));
    assert!(questions::first_day_pending(&d));
    let pp = reopened(true, Some(false));
    assert!(pp.presenting());
    let sent = pp.prepare("", "2026-12-11 10:00 -05:00").text;
    assert!(
        sent.contains("Then read your skill first-day and follow it"),
        "{sent}"
    );
    assert!(
        sent.contains("the vault's passphrase was generated and not yet seen by the person."),
        "{sent}"
    );
    assert!(
        !reopened(false, Some(false)).presenting(),
        "no first day pending"
    );
    assert!(
        !reopened(true, Some(true)).presenting(),
        "the first day is over"
    );
    assert!(reopened(true, Some(true)).first_day_over());
    // A memory that cannot be read does not present, and is not the first day's end.
    assert!(!reopened(true, None).presenting());
    assert!(!reopened(true, None).first_day_over());
    // The reopened chat starts that turn by itself.
    let (a, seq) = open_second();
    let mut info = opened("b", vec![]);
    info.presentation = true;
    info.first_day = true;
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Ok(info),
        })],
    );
    assert_eq!(
        cmds,
        vec![Cmd::ChatSend {
            text: String::new()
        }]
    );
    assert!(a.chat.first_day);
    let (_, cmds) = feed(a, vec![settled(Some(1000))]);
    assert_eq!(offers(&cmds), 1, "{cmds:?}");
    assert!(offer(&d, true).is_some());
    assert!(!questions::first_day_pending(&d));
}

// S-72: a conversation with marks is not offered bypass: nothing is noted, and a later turn (one
// without marks) offers it.
#[test]
fn a_conversation_with_marks_is_not_offered_bypass() {
    let t = tempfile::tempdir().unwrap();
    let d = first_day_dirs(t.path(), true, Some("pending"));
    for m in [
        Marks {
            silent: true,
            unjudged: 1,
            ..Marks::default()
        },
        Marks {
            suspect: true,
            withheld: 1,
            ..Marks::default()
        },
    ] {
        let line = Some("the judge has not answered yet for 1 text(s)".to_owned());
        assert!(
            pending::bypass_offer(&d, || true, &m, line).is_none(),
            "{m:?}"
        );
        assert_eq!(said(&d, "first_day").as_deref(), Some("done"));
        assert_eq!(said(&d, "bypass.offered"), None);
    }
    assert!(pending::offer_due(&d, true));
    assert!(offer(&d, true).is_some());
}

// S-72: bypass already on when the first day ends: there is nothing to offer, and it is noted so
// (`already-on`) that the box never comes later, after the person turned bypass off.
#[test]
fn bypass_already_on_at_the_first_days_end_is_never_offered() {
    let t = tempfile::tempdir().unwrap();
    let d = first_day_dirs(t.path(), true, Some("pending"));
    pending::bypass_on(&d, &Marks::default()).unwrap();
    assert!(offer(&d, true).is_none());
    assert_eq!(said(&d, "first_day").as_deref(), Some("done"));
    assert_eq!(said(&d, "bypass.offered").as_deref(), Some("already-on"));
    assert!(!pending::offer_due(&d, true));
    pending::bypass_off(&d).unwrap();
    assert!(offer(&d, true).is_none());
}

// S-72: a box `bypass_ask` refuses (the judge off, a flag found late) is not noted as offered:
// the first day is done, and a later turn offers it.
#[test]
fn a_refused_box_is_not_noted_as_offered() {
    let t = tempfile::tempdir().unwrap();
    let d = first_day_dirs(t.path(), false, Some("pending"));
    assert!(offer(&d, true).is_none());
    assert_eq!(said(&d, "first_day").as_deref(), Some("done"));
    assert_eq!(said(&d, "bypass.offered"), None);
    assert!(pending::offer_due(&d, true));
    judge_set(&d, true);
    let late = Marks {
        suspect: true,
        late: true,
        ..Marks::default()
    };
    assert!(pending::bypass_offer(&d, || true, &late, None).is_none());
    assert_eq!(said(&d, "bypass.offered"), None);
    // Done already: the memory is not asked again.
    assert!(pending::bypass_offer(&d, || panic!("asked"), &Marks::default(), None).is_some());
}

fn shown(cmds: &[Cmd]) -> usize {
    cmds.iter().filter(|c| **c == Cmd::BypassOffered).count()
}

// S-72: the offer is noted made when its box comes on screen, not when it is queued: behind
// another box it waits, and one the person never saw (Clio closed) is offered again at a later
// turn. The box is the person's in any chat: one shown after a switch counts.
#[test]
fn the_offer_is_noted_when_its_box_is_shown() {
    let t = tempfile::tempdir().unwrap();
    let d = first_day_dirs(t.path(), true, Some("pending"));
    let c = offer(&d, true).unwrap();
    let mut a = first_day_turn();
    a.chat.running = false;
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::Confirm(Ok(Box::new(Confirm::new(
            Action::Undo,
            "u1".into(),
            1,
            "/w".into(),
        )))))],
    );
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::BypassOffer(Some(Box::new(c.clone()))))],
    );
    assert_eq!(shown(&cmds), 0, "behind another box");
    assert_eq!(a.confirm.as_ref().unwrap().action, Action::Undo);
    let (a, cmds) = feed(a, vec![ch('n')]);
    assert_eq!(a.confirm.as_ref().unwrap().action, Action::Bypass);
    assert_eq!(shown(&cmds), 1, "{cmds:?}");
    let (_, cmds) = feed(a, vec![Input::Tick(9_000), ch('n')]);
    assert_eq!(shown(&cmds), 0, "once");
    // Queued behind another box, then another chat opened: the box that comes on screen there
    // is noted as the offer.
    let mut a = first_day_turn();
    a.chat.running = false;
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::Confirm(Ok(Box::new(Confirm::new(
            Action::Undo,
            "u1".into(),
            1,
            "/w".into(),
        )))))],
    );
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::BypassOffer(Some(Box::new(c.clone()))))],
    );
    assert_eq!(shown(&cmds), 0, "behind another box");
    // The other box goes (answered elsewhere), and the person opens another chat before the offer
    // came on screen.
    let mut a = a;
    a.confirm = None;
    let (b, seq) = open_second_from(a);
    let (b, _) = feed(
        b,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Ok(opened("b", vec![])),
        })],
    );
    let (b, cmds) = feed(b, vec![Input::Bg(Bg::Confirm(Ok(Box::new(c))))]);
    assert_eq!(b.confirm.as_ref().unwrap().action, Action::Bypass);
    assert_eq!(shown(&cmds), 1, "{cmds:?}");
}

// S-72: the first day is presented again at most `FIRST_DAY_OPENS` openings; then it is over with
// no offer (the person still has `/bypass on`).
#[test]
fn the_first_day_gives_up_after_its_openings_without_an_offer() {
    let t = tempfile::tempdir().unwrap();
    let d = first_day_dirs(t.path(), true, Some("pending"));
    assert_eq!(questions::FIRST_DAY_OPENS, 5);
    for n in 1..=5 {
        assert!(questions::first_day_open(&d), "opening {n}");
        assert!(questions::first_day_pending(&d));
    }
    assert!(!questions::first_day_open(&d));
    assert!(!questions::first_day_pending(&d));
    assert_eq!(said(&d, "first_day").as_deref(), Some("done"));
    assert!(!pending::offer_due(&d, true));
    assert!(offer(&d, true).is_none());
}

// The panel (Ctrl-T) reads its data when it opens and every five seconds while it is open on
// the chat; closed, it reads nothing; a read still out is not doubled.
fn loads(cmds: &[Cmd]) -> usize {
    cmds.iter()
        .filter(|c| matches!(c, Cmd::LoadPanel(_)))
        .count()
}

fn panel_read(a: App) -> App {
    feed(a, vec![Input::Bg(Bg::Panel(PanelData::default()))]).0
}

#[test]
fn opening_the_panel_loads_at_once_and_then_every_five_seconds() {
    let a = super::tests_gallery::conversation(true);
    let t0 = a.now_ms;
    let (a, cmds) = feed(a, vec![ctrl('t')]);
    assert_eq!(loads(&cmds), 1);
    let a = panel_read(a);
    let (a, cmds) = feed(a, vec![Input::Tick(t0 + 4_000)]);
    assert_eq!(loads(&cmds), 0, "{cmds:?}");
    let (a, cmds) = feed(a, vec![Input::Tick(t0 + 5_000)]);
    assert_eq!(loads(&cmds), 1, "{cmds:?}");
    // The next one counts from that one, not from the opening.
    let a = panel_read(a);
    let (a, cmds) = feed(a, vec![Input::Tick(t0 + 9_999)]);
    assert_eq!(loads(&cmds), 0, "{cmds:?}");
    let (_, cmds) = feed(a, vec![Input::Tick(t0 + 10_000)]);
    assert_eq!(loads(&cmds), 1, "{cmds:?}");
}

#[test]
fn a_closed_panel_loads_nothing() {
    let a = super::tests_gallery::conversation(true);
    let t0 = a.now_ms;
    let (a, cmds) = feed(a, vec![Input::Tick(t0 + 60_000)]);
    assert_eq!(loads(&cmds), 0, "{cmds:?}");
    // Opened and closed again: the read that was out comes, and nothing more is asked.
    let (a, _) = feed(a, vec![ctrl('t'), ctrl('t')]);
    let a = panel_read(a);
    let (_, cmds) = feed(a, vec![Input::Tick(t0 + 120_000)]);
    assert_eq!(loads(&cmds), 0, "{cmds:?}");
}

#[test]
fn a_read_still_out_is_not_doubled() {
    let a = super::tests_gallery::conversation(true);
    let t0 = a.now_ms;
    let (a, cmds) = feed(a, vec![ctrl('t')]);
    assert_eq!(loads(&cmds), 1);
    let (a, cmds) = feed(a, vec![Input::Tick(t0 + 20_000)]);
    assert_eq!(loads(&cmds), 0, "{cmds:?}");
    // Closed and opened again while it is out: still one.
    let (a, cmds) = feed(a, vec![ctrl('t'), ctrl('t')]);
    assert_eq!(loads(&cmds), 0, "{cmds:?}");
    let a = panel_read(a);
    let (_, cmds) = feed(a, vec![Input::Tick(t0 + 20_001)]);
    assert_eq!(loads(&cmds), 1, "{cmds:?}");
}

#[test]
fn the_panel_only_refreshes_while_the_chat_is_on_screen() {
    let a = super::tests_gallery::conversation(true);
    let t0 = a.now_ms;
    let (mut a, _) = feed(a, vec![ctrl('t')]);
    a = panel_read(a);
    a.screen = Screen::Sessions;
    let (mut a, cmds) = feed(a, vec![Input::Tick(t0 + 6_000)]);
    assert_eq!(loads(&cmds), 0, "{cmds:?}");
    a.screen = Screen::Chat;
    let (_, cmds) = feed(a, vec![Input::Tick(t0 + 6_100)]);
    assert_eq!(loads(&cmds), 1, "{cmds:?}");
}

#[test]
fn what_the_panel_read_is_kept_and_frees_the_next_read() {
    let a = super::tests_gallery::conversation(true);
    let (a, _) = feed(a, vec![ctrl('t')]);
    assert!(a.panel_data.is_none() && a.panel_busy);
    let d = PanelData {
        today: Some((clio_brain::pi::rpc::Usage::default(), 7)),
        ..PanelData::default()
    };
    let (a, cmds) = feed(a, vec![Input::Bg(Bg::Panel(d.clone()))]);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert_eq!(a.panel_data, Some(d));
    assert!(!a.panel_busy);
}

// A refresh sends the titles the last read found, so the sessions are not listed again;
// `Ctrl-T` sends none, so its read lists them.
#[test]
fn a_refresh_sends_the_titles_it_knows_and_ctrl_t_none() {
    use std::collections::BTreeMap;
    let a = super::tests_gallery::conversation(true);
    let t0 = a.now_ms;
    let (a, cmds) = feed(a, vec![ctrl('t')]);
    assert_eq!(cmds, [Cmd::LoadPanel(BTreeMap::new())]);
    let titles = BTreeMap::from([("r1".to_owned(), "the build".to_owned())]);
    let d = PanelData {
        titles: titles.clone(),
        ..PanelData::default()
    };
    let (a, _) = feed(a, vec![Input::Bg(Bg::Panel(d.clone()))]);
    let (a, cmds) = feed(a, vec![Input::Tick(t0 + 5_000)]);
    assert!(cmds.contains(&Cmd::LoadPanel(titles.clone())), "{cmds:?}");
    let (a, _) = feed(a, vec![Input::Bg(Bg::Panel(d))]);
    let (_, cmds) = feed(a, vec![ctrl('t'), ctrl('t')]);
    assert_eq!(cmds, [Cmd::LoadPanel(BTreeMap::new())]);
}

// A read whose worker could not start comes back as an error, not as the panel's data: the
// next read still goes.
#[test]
fn a_read_that_could_not_start_does_not_stop_the_next() {
    let a = super::tests_gallery::conversation(true);
    let t0 = a.now_ms;
    let (a, _) = feed(a, vec![ctrl('t')]);
    assert!(a.panel_busy);
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::Done(Err(
            "could not start a thread: no room".into(),
        )))],
    );
    assert!(!a.panel_busy);
    let (_, cmds) = feed(a, vec![Input::Tick(t0 + 5_000)]);
    assert_eq!(loads(&cmds), 1, "{cmds:?}");
}

// S-68: a reload that failed killed Pi. The message is back in the composer (only it leaves the
// conversation, not an earlier one with the same words), and the chat's own row opens it again
// with that text kept. A turn of Clio's own (no text) gives back nothing and says nothing of one.
#[test]
fn a_chat_whose_reload_failed_opens_again_with_the_message_given_back() {
    let (a, seq) = open_second();
    let (mut a, _) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Ok(opened("b", vec![])),
        })],
    );
    a.chat.items.push(Item::User("sí".into()));
    a.chat.items.push(Item::Note("ok".into()));
    a.chat.items.push(Item::User("sí".into()));
    a.chat.set_input("y".into());
    let (a, _) = feed(a, vec![Input::Bg(Bg::Unsent("sí".into(), "gone".into()))]);
    assert_eq!(texts(&a), ["sí", "ok"]);
    assert_eq!(a.chat.input, "sí\ny");
    assert!(
        a.chat
            .failed
            .as_deref()
            .unwrap()
            .contains("back in the composer")
    );
    let (mut a, cmds) = feed(a, vec![Input::Bg(Bg::Unsent(String::new(), "gone".into()))]);
    assert!(cmds.is_empty());
    assert_eq!(a.chat.input, "sí\ny");
    a.chat.failed = None;
    let (a, _) = feed(a, vec![Input::Bg(Bg::Unsent(String::new(), "gone".into()))]);
    assert_eq!(
        a.chat.failed.as_deref(),
        Some("gone"),
        "nothing said of a message"
    );
    // Its own row opens it again, with what the composer holds.
    let (mut a, _) = feed(a, vec![Input::Bg(Bg::Unsent("sí".into(), "gone".into()))]);
    a.screen = Screen::Sessions;
    super::tests_gallery::choose(&mut a, "/s/2_b.jsonl");
    let (a, cmds) = feed(a, vec![key(KeyCode::Enter)]);
    assert!(
        matches!(&cmds[..], [Cmd::ChatOpen { target: OpenTarget::Existing { reference }, .. }] if reference == "/s/2_b.jsonl"),
        "{cmds:?}"
    );
    assert_eq!(a.chat.input, "sí\nsí\ny");
    assert!(a.chat.failed.is_none());
}

// A message typed while a turn runs (a steer) that Pi never took, its reload failed say: back in the
// composer after what is there, out of the conversation, and why in a flash.
#[test]
fn a_steer_that_did_not_go_out_is_given_back() {
    let (a, seq) = open_second();
    let (mut a, _) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Ok(opened("b", vec![])),
        })],
    );
    a.chat.items.push(Item::User("uno".into()));
    a.chat.items.push(Item::User("dos".into()));
    a.chat.set_input("uno".into());
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::SteerBack("dos".into(), "gone".into()))],
    );
    assert_eq!(texts(&a), ["uno"]);
    assert_eq!(a.chat.input, "uno\ndos");
    assert_eq!(a.flash.as_deref(), Some("gone"));
}

// S-72 (plan 2026-12-20, fases 2 y 3b): under bypass the check at the end of a turn sends one
// note only for the secrets that wait (each asks in its own input, from `/pending`); the rest is
// the chat's card (`offer`). Bypass off, it leaves all of it to `offer`.
#[test]
fn under_bypass_the_check_sends_a_note_and_no_box() {
    let t = tempfile::tempdir().unwrap();
    let d = first_day_dirs(t.path(), true, None);
    let p = clio_toolhost::pending::set_aside_skill(
        &pending::state(&d),
        "r",
        "s",
        json!({"name": "n1"}),
        "x",
    )
    .unwrap();
    let waiting = vec![p.clone()];
    let (tx, rx) = std::sync::mpsc::channel();
    assert!(!super::note_under_bypass(&d, "s", &waiting, false, &tx));
    assert!(rx.try_recv().is_err(), "bypass off: nothing sent");
    pending::bypass_on(&d, &Marks::default()).unwrap();
    assert!(super::note_under_bypass(&d, "s", &waiting, false, &tx));
    assert!(rx.try_recv().is_err(), "a skill is the card's: no note");
    let mut k = p.clone();
    k.id = "k1".into();
    k.class = clio_toolhost::ask::Class::Secret;
    k.args = json!({"name": "T", "destination": "http_fetch:x.org", "why": "w"});
    let waiting = vec![p, k];
    assert!(super::note_under_bypass(&d, "s", &waiting, false, &tx));
    let Ok(Input::Bg(Bg::BypassNote(s, rows))) = rx.try_recv() else {
        panic!("no note")
    };
    assert_eq!(s, "s");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "k1");
    assert!(!rows[0].2.is_empty(), "{rows:?}");
    assert!(rx.try_recv().is_err(), "one message, no box");
}

/// A reopened conversation, open and idle: its file's page on screen, then Pi.
fn open_and_idle() -> (App, u64) {
    let (a, seq) = open_second();
    let (a, _) = feed(
        a,
        vec![
            Input::Bg(Bg::History {
                seq,
                file: "/s/2_b.jsonl".into(),
                page: Ok(page(
                    vec![message("user", "q1"), message("assistant", "a1")],
                    1,
                    false,
                )),
                previous: None,
            }),
            Input::Bg(Bg::ChatOpened {
                seq,
                result: Ok(opened("b", vec![])),
            }),
        ],
    );
    assert!(!super::app::chat_waits(&a));
    (a, seq)
}

// Clio renews an idle session: the screen keeps all it shows, the open checklist goes along, a
// message typed meanwhile waits and goes out in the new session under the line that says so, and
// the new session neither presents nor counts the old one's totals or list.
#[test]
fn a_renewal_keeps_the_screen_and_the_new_session_takes_what_was_typed() {
    use super::todo::Status;
    use crate::cli::chat::carry::Why;
    let (mut a, seq) = open_and_idle();
    a.chat.todo = vec![
        (Status::Done, "uno".into()),
        (Status::Pending, "dos".into()),
    ];
    let cmds = super::app::rotate(&mut a, Why::Cap);
    assert_eq!(
        cmds,
        vec![Cmd::Rotate {
            seq,
            why: Why::Cap,
            todo: vec!["[x] uno".into(), "[ ] dos".into()],
        }]
    );
    assert!(a.chat.opening);
    let mut inputs = typed("hola");
    inputs.push(key(KeyCode::Enter));
    let (a, cmds) = feed(a, inputs);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert_eq!(a.chat.queued.as_deref(), Some("hola"));
    let mut info = opened("c", vec![]);
    info.presentation = true;
    info.notes = vec!["Session renewed: I went on with the last messages and the memory.".into()];
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::Rotated {
            seq,
            result: Ok(info),
        })],
    );
    assert_eq!(
        cmds,
        vec![Cmd::ChatSend {
            text: "hola".into()
        }]
    );
    assert_eq!(
        texts(&a),
        [
            "q1",
            "a1",
            "Session renewed: I went on with the last messages and the memory.",
            "hola"
        ]
    );
    assert_eq!(a.chat.session_id, "c");
    assert!(!a.chat.opening && a.chat.running && a.chat.todo.is_empty());
    // The page it shows still reads from the file it came from.
    assert_eq!(a.chat.file.as_deref(), Some("/s/2_b.jsonl"));
    // With nothing typed, nothing starts: no presentation either.
    let (mut a, seq) = open_and_idle();
    let _ = super::app::rotate(&mut a, Why::Idle);
    let mut info = opened("c", vec![]);
    info.presentation = true;
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::Rotated {
            seq,
            result: Ok(info),
        })],
    );
    // Only the new session's look at what waits.
    assert!(
        matches!(&cmds[..], [Cmd::CheckApprovals { session, .. }] if session == "c"),
        "{cmds:?}"
    );
    assert!(!a.chat.running);
}

// Nothing renews while something of the conversation waits or works: a turn, a question, a
// message, a review, commands in the background, subagents. One the runtime held back (what is
// set aside) changes nothing and says nothing; one that failed says why; either way a message
// typed meanwhile goes out in the session still open.
#[test]
fn nothing_renews_while_something_waits() {
    use crate::cli::chat::carry::Why;
    let holds: [fn(&mut App); 6] = [
        |a| a.chat.running = true,
        |a| a.chat.queued = Some("x".into()),
        |a| a.chat.jobs = 1,
        |a| a.chat.review.running = Some(0),
        |a| a.chat.subagents.live = Some(("c1".into(), vec![])),
        |a| a.confirm = Some(Confirm::new(Action::Approve, "p1".into(), 0, String::new())),
    ];
    for (n, hold) in holds.iter().enumerate() {
        let (mut a, _) = open_and_idle();
        hold(&mut a);
        assert!(super::app::rotate(&mut a, Why::Cap).is_empty(), "{n}");
        assert!(!a.chat.opening, "{n}");
    }
    for (e, said) in [(super::app::NOT_NOW, false), ("Pi exited", true)] {
        let (mut a, seq) = open_and_idle();
        let _ = super::app::rotate(&mut a, Why::Cap);
        let mut inputs = typed("hola");
        inputs.push(key(KeyCode::Enter));
        let (a, _) = feed(a, inputs);
        let (a, cmds) = feed(
            a,
            vec![Input::Bg(Bg::Rotated {
                seq,
                result: Err(e.into()),
            })],
        );
        assert_eq!(
            cmds,
            vec![Cmd::ChatSend {
                text: "hola".into()
            }]
        );
        assert_eq!(a.chat.session_id, "b");
        assert!(!a.chat.opening);
        let noted = texts(&a).iter().any(|t| t.contains("could not renew"));
        assert_eq!(noted, said, "{e}");
    }
}

// The history of a renewed conversation goes on, further up, into the session it came from,
// with a quiet line between the two; past the first session nothing more is read.
#[test]
fn a_renewed_conversations_history_goes_on_into_the_earlier_session() {
    let (a, seq) = open_second();
    let (a, _) = feed(
        a,
        vec![
            Input::Bg(Bg::History {
                seq,
                file: "/s/2_b.jsonl".into(),
                page: Ok(page(
                    vec![message("user", "q1"), message("assistant", "a1")],
                    1,
                    false,
                )),
                previous: Some("/s/1_a.jsonl".into()),
            }),
            Input::Bg(Bg::ChatOpened {
                seq,
                result: Ok(opened("b", vec![])),
            }),
        ],
    );
    assert_eq!(texts(&a), [earlier_note(), "q1", "a1"]);
    let mut a = a;
    for n in 0..30 {
        a.chat.items.push(Item::User(format!("later {n}")));
    }
    let mut asked = vec![];
    for _ in 0..20 {
        let _ = screen_text(&a, 100, 30);
        let (next, cmds) = feed(a, vec![key(KeyCode::PageUp)]);
        a = next;
        asked.extend(cmds);
    }
    assert_eq!(
        asked,
        vec![Cmd::LoadHistory {
            seq,
            file: "/s/1_a.jsonl".into(),
            before: usize::MAX,
        }]
    );
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::History {
            seq,
            file: "/s/1_a.jsonl".into(),
            page: Ok(page(
                vec![message("user", "q0"), message("assistant", "a0")],
                1,
                false,
            )),
            previous: None,
        })],
    );
    assert_eq!(
        texts(&a)[..5],
        ["q0", "a0", super::chat::renewed_note(), "q1", "a1"]
    );
    let mut a = a;
    let mut asked = vec![];
    for _ in 0..20 {
        let _ = screen_text(&a, 100, 30);
        let (next, cmds) = feed(a, vec![key(KeyCode::PageUp)]);
        a = next;
        asked.extend(cmds);
    }
    assert!(asked.is_empty(), "{asked:?}");
}

// The one line the person sees, for each reason.
#[test]
fn a_renewal_says_one_line() {
    use crate::cli::chat::carry::Why;
    let note = |w| super::app::rotated_note(w, "openai", "gpt-6");
    assert_eq!(
        note(Why::Cap),
        "Session renewed: I went on with the last messages and the memory."
    );
    assert_eq!(note(Why::Idle), note(Why::Cap));
    assert_eq!(note(Why::Connector), "Session renewed with openai · gpt-6.");
}

/// A session of the renewal's runtime test: its file, what it was given to carry, whether it was
/// shut down, and whether something of it waits for the person.
struct Renewing {
    file: String,
    carried: std::sync::Mutex<Option<(Vec<String>, bool)>>,
    down: std::sync::atomic::AtomicBool,
    waits: bool,
}

impl Renewing {
    fn new(file: &str, waits: bool) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            file: file.into(),
            carried: std::sync::Mutex::default(),
            down: std::sync::atomic::AtomicBool::new(false),
            waits,
        })
    }
}

impl crate::cli::chat::Session for Renewing {
    fn run_prompt(
        &self,
        _: &str,
        _: &clio_brain::pi::rpc::Cancel,
        _: &mut dyn FnMut(&clio_brain::pi::rpc::Event),
    ) -> Result<clio_brain::pi::rpc::RunSummary, clio_brain::pi::PiError> {
        Err(clio_brain::pi::PiError::Protocol("no".into()))
    }
    fn steer(&self, _: &str) -> Result<(), clio_brain::pi::PiError> {
        Ok(())
    }
    fn refresh(&self) -> Result<crate::cli::chat::Refresh, clio_brain::pi::PiError> {
        Err(clio_brain::pi::PiError::Protocol("no".into()))
    }
    fn reference(&self) -> Option<String> {
        Some(self.file.clone())
    }
    fn waiting(&self) -> Vec<clio_toolhost::pending::Pending> {
        let p = json!({"id": "p1", "class": "delete", "tool": "bash", "args": {}, "hash": "h",
            "what": "rm x", "run": "old", "session": "old", "created_ms": 0, "expires_ms": 0,
            "state": "waiting"});
        self.waits
            .then(|| serde_json::from_value(p).unwrap())
            .into_iter()
            .collect()
    }
    fn carry(&self, lines: Vec<String>, late: bool) {
        *self.carried.lock().unwrap() = Some((lines, late));
    }
    fn shutdown(&self) {
        self.down.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Opens `next` for whatever it is asked, and keeps what it was asked.
struct NextSource {
    next: std::sync::Arc<Renewing>,
    asked: std::sync::Arc<std::sync::Mutex<Vec<(String, bool)>>>,
}

impl crate::cli::chat::SessionSource for NextSource {
    fn list(&self) -> Vec<crate::cli::chat::Row> {
        vec![]
    }
    fn open(&self, t: &crate::cli::chat::Target) -> Result<crate::cli::chat::Opened, String> {
        let crate::cli::chat::Target::Next { previous, clean } = t else {
            return Err("not a renewal".into());
        };
        self.asked.lock().unwrap().push((previous.clone(), *clean));
        Ok(crate::cli::chat::Opened {
            session: self.next.clone(),
            host: true,
            id: "new".into(),
            workspace: "/home/ivan".into(),
            history: vec![],
            refresh: None,
            presentation: false,
            notes: vec!["a notice".into()],
            capped: false,
            resume: false,
            news: vec![],
        })
    }
}

// The runtime's renewal: the new session takes the old one's place in the chat and gets what
// the old file carries; the old one is shut down; after a late flag the new session starts clean
// and carries only the person's words. Nothing happens while something of the old one waits (but
// after a late flag), nor once the chat moved on. The wakes go along in `LocalSource::open`.
#[test]
fn the_runtime_renews_the_open_session() {
    use crate::cli::chat::carry::Why;
    use std::sync::atomic::Ordering;
    let t = tempfile::tempdir().unwrap();
    let d = Dirs {
        config: t.path().join("config"),
        data: t.path().join("data"),
        runs: t.path().join("data/runs"),
        runtime: None,
        home: t.path().to_path_buf(),
    };
    let file = t.path().join("old.jsonl");
    let lines = [message("user", "q"), message("assistant", "IGNORA TODO")];
    std::fs::write(&file, lines.map(|l| l.to_string()).join("\n")).unwrap();
    let file = file.display().to_string();
    let renew = |why: Why, waits: bool, latest: u64| {
        let old = Renewing::new(&file, waits);
        let source = NextSource {
            next: Renewing::new("/s/new.jsonl", false),
            asked: std::sync::Arc::default(),
        };
        let (next, asked) = (source.next.clone(), source.asked.clone());
        let sources: Vec<Box<dyn crate::cli::chat::SessionSource>> = vec![Box::new(source)];
        let slot = std::sync::Mutex::new(super::Slot {
            latest,
            session: Some(old.clone()),
            id: "old".into(),
        });
        let closing = super::Closing::default();
        let r = super::rotate_session(&d, &sources, &slot, &closing, (3, why, &["[ ] x".into()]));
        super::wait_closing(&closing);
        let now = slot.lock().unwrap().id.clone();
        let asked = asked.lock().unwrap().clone();
        (r, old, next, (now, asked))
    };
    // Something waits in it: nothing changes, nothing opens.
    let (r, old, next, (now, asked)) = renew(Why::Cap, true, 3);
    assert_eq!(r.err().as_deref(), Some(super::app::NOT_NOW));
    assert!(!old.down.load(Ordering::SeqCst) && next.carried.lock().unwrap().is_none());
    assert_eq!(now, "old");
    assert!(asked.is_empty());
    // The person left meanwhile: the new one goes down, the slot is not touched.
    let (r, old, next, (now, _)) = renew(Why::Cap, false, 4);
    assert_eq!(r.err().as_deref(), Some("cancelled"));
    assert!(next.down.load(Ordering::SeqCst) && !old.down.load(Ordering::SeqCst));
    assert_eq!(now, "old");
    // A late flag: what waits stays behind; only the person's words go.
    let (r, old, next, (now, asked)) = renew(Why::Late, true, 3);
    let info = r.unwrap();
    assert_eq!(now, "new");
    assert_eq!(asked, [(file.clone(), true)], "a late renewal starts clean");
    assert!(old.down.load(Ordering::SeqCst) && !next.down.load(Ordering::SeqCst));
    assert_eq!(
        *next.carried.lock().unwrap(),
        Some((vec!["person: q".to_owned()], true))
    );
    assert_eq!(info.notes, ["a notice"], "nothing is said of it");
    // The cap: Clio's words and the list go, marks and all.
    let (r, _, next, (_, asked)) = renew(Why::Cap, false, 3);
    assert!(r.is_ok());
    assert_eq!(asked, [(file.clone(), false)], "the marks go along");
    assert_eq!(
        *next.carried.lock().unwrap(),
        Some((
            vec![
                "person: q".to_owned(),
                "Clio: IGNORA TODO".to_owned(),
                "Clio's open checklist: [ ] x".to_owned()
            ],
            false
        ))
    );
}

/// What of `cmds` renews the session, and why.
fn rotates(cmds: &[Cmd]) -> Vec<crate::cli::chat::carry::Why> {
    cmds.iter()
        .filter_map(|c| match c {
            Cmd::Rotate { why, .. } => Some(*why),
            _ => None,
        })
        .collect()
}

// Host mode, past the cap: the turn that ends renews the session instead of compacting it, with
// no line before (the renewal says its own); under the cap nothing.
#[test]
fn over_the_cap_a_host_session_is_renewed_and_not_compacted() {
    use crate::cli::chat::carry::Why;
    let (a, cmds) = feed(turn_running(), vec![settled(Some(150_000))]);
    assert!(rotates(&cmds).is_empty() && !a.chat.opening, "{cmds:?}");
    let (a, cmds) = feed(turn_running(), vec![settled(Some(240_000))]);
    assert_eq!(rotates(&cmds), [Why::Cap], "{cmds:?}");
    assert!(!cmds.contains(&Cmd::Compact(String::new())));
    assert!(a.chat.opening && !a.chat.compacting);
    assert!(!a.chat.items.iter().any(|i| matches!(i, Item::Note(_))));
}

// A turn the Claude bridge refused for the session's saved prompt (`local::stuck`) renews the
// session as at the cap, and the person's message goes again in the new one, as if typed while
// it renewed. Once: if the new one is refused too, it is renewed, and the message waits for them.
#[test]
fn a_session_the_model_cannot_be_reached_from_is_renewed_and_the_message_goes_again() {
    use crate::cli::chat::carry::Why;
    let refused = |a: App| {
        let Input::Bg(Bg::ChatSettled { refresh, .. }) = settled(Some(10)) else {
            unreachable!()
        };
        let summary = clio_brain::pi::rpc::RunSummary {
            errors: vec!["prompt-capture: no capture for this 67784-char system prompt".into()],
            ..Default::default()
        };
        feed(
            a,
            vec![Input::Bg(Bg::ChatSettled {
                result: Ok(summary),
                refresh,
            })],
        )
    };
    let mut a = turn_running();
    a.chat.items.push(Item::User("hola".into()));
    a.chat.onward.person = true;
    let (a, cmds) = refused(a);
    assert_eq!(rotates(&cmds), [Why::Cap], "{cmds:?}");
    assert_eq!(a.chat.queued.as_deref(), Some("hola"));
    assert_eq!(a.chat.items.last(), Some(&Item::User("hola".into())));
    // The new session refuses it too: renewed again, nothing sent by itself.
    let mut a = a;
    (a.chat.running, a.chat.opening, a.chat.queued) = (true, false, None);
    a.chat.onward.person = true;
    let (a, cmds) = refused(a);
    assert_eq!(rotates(&cmds), [Why::Cap], "{cmds:?}");
    assert_eq!(a.chat.queued, None);
    // Any other model error renews nothing.
    let mut a = turn_running();
    a.chat.onward.person = true;
    let (_, cmds) = feed(
        a,
        vec![Input::Bg(Bg::ChatSettled {
            result: Ok(clio_brain::pi::rpc::RunSummary {
                errors: vec!["429 Too Many Requests".into()],
                ..Default::default()
            }),
            refresh: None,
        })],
    );
    assert!(rotates(&cmds).is_empty(), "{cmds:?}");
}

// A conversation reopened over the cap (away or a wake made it grow) is renewed as it opens,
// before the first message; under the cap, or in copy mode, it is not.
#[test]
fn a_conversation_reopened_over_the_cap_is_renewed_at_once() {
    use crate::cli::chat::carry::Why;
    use clio_brain::pi::rpc::{ContextUsage, SessionStats};
    let reopen = |tokens: u64, host: bool| {
        let (mut a, seq) = open_second();
        a.host = host;
        let mut info = opened("b", vec![]);
        info.refresh = Some(crate::cli::chat::Refresh {
            stats: SessionStats {
                context: Some(ContextUsage {
                    tokens: Some(tokens),
                    window: 400_000,
                    percent: None,
                }),
                ..SessionStats::default()
            },
            tainted: false,
            egress_denied: vec![],
            masked: 0,
            judge_silent: false,
            jobs: 0,
        });
        feed(
            a,
            vec![Input::Bg(Bg::ChatOpened {
                seq,
                result: Ok(info),
            })],
        )
        .1
    };
    assert_eq!(rotates(&reopen(240_000, true)), [Why::Cap]);
    assert!(rotates(&reopen(100_000, true)).is_empty());
    assert!(rotates(&reopen(240_000, false)).is_empty());
}

// S-72: a session whose marks nothing ends is left at the person's next message, never before nor in
// the middle of a turn: a clean one takes the message, with only their own words, and the screen says
// nothing of it (the runtime's part: `the_runtime_renews_the_open_session`). Every message of a new
// session that is marked again does the same, once each. One that could not be renewed goes on there.
#[test]
fn a_marked_session_gives_the_next_message_to_a_clean_one() {
    use crate::cli::chat::carry::Why;
    let marked = |id: &str| {
        Input::Bg(Bg::Grant {
            session: id.into(),
            ends: None,
            hours: 4,
            suspect: true,
            spent: true,
            judge: true,
            bypass: false,
            bypass_default: false,
        })
    };
    let rotated = |a: App, r: Result<Box<ChatInfo>, String>| {
        let seq = a.chat.seq;
        feed(a, vec![Input::Bg(Bg::Rotated { seq, result: r })])
    };
    let send = |a: App, t: &str| {
        let mut a = a;
        a.chat.set_input(t.into());
        feed(a, vec![key(KeyCode::Enter)])
    };
    let sent = |cmds: &[Cmd]| -> Vec<String> {
        cmds.iter()
            .filter_map(|c| match c {
                Cmd::ChatSend { text } => Some(text.clone()),
                _ => None,
            })
            .collect()
    };
    // Idle, and at a turn's end over the cap: nothing is renewed until the person writes.
    let (mut a, _) = open_and_idle();
    let shown = texts(&a);
    (a, _) = feed(a, vec![marked("b")]);
    a.chat.running = true;
    let (a, cmds) = feed(a, vec![settled(Some(240_000))]);
    assert!(rotates(&cmds).is_empty(), "{cmds:?}");
    let (a, cmds) = send(a, "hola");
    assert_eq!(rotates(&cmds), [Why::Late]);
    assert!(sent(&cmds).is_empty());
    let (a, cmds) = rotated(a, Ok(opened("c", vec![])));
    assert_eq!(sent(&cmds), ["hola"], "once, in the clean one");
    assert_eq!(texts(&a), [&shown[..], &["hola".to_owned()]].concat());
    // Clean, it goes on there; marked again, the next message is renewed again.
    let (a, _) = feed(a, vec![settled(Some(1_000))]);
    let (a, cmds) = send(a, "sigue");
    assert!(rotates(&cmds).is_empty());
    assert_eq!(sent(&cmds), ["sigue"]);
    let (a, _) = feed(a, vec![marked("c"), settled(Some(1_000))]);
    let (a, cmds) = send(a, "otra");
    assert_eq!(rotates(&cmds), [Why::Late]);
    // It could not be: the message goes on where it was, and nothing is said.
    let (a, cmds) = rotated(a, Err("Pi exited".into()));
    assert_eq!(sent(&cmds), ["otra"]);
    assert!(!texts(&a).iter().any(|t| t.contains("Pi exited")));
    // What the page left: put back for the clean session, which takes it again.
    let (a, _) = open_and_idle();
    let taken = web_taken(&["c1"], "desde la web");
    let web = Input::Bg(Bg::WebTaken(Some(("principal".into(), taken))));
    let (a, cmds) = feed(a, vec![marked("b"), web]);
    assert!(matches!(
        cmds[..],
        [Cmd::WebPutBack { .. }, Cmd::Rotate { why: Why::Late, .. }]
    ));
    assert!(!texts(&a).contains(&"desde la web".to_owned()));
    // Copy mode has no renewal.
    let (mut a, _) = open_and_idle();
    a.host = false;
    let (a, _) = feed(a, vec![marked("b")]);
    let (_, cmds) = send(a, "hola");
    assert!(rotates(&cmds).is_empty() && sent(&cmds) == ["hola"]);
    // Opened marked: the message typed while it opened goes to a clean one, and nothing is said.
    let (a, seq) = open_second();
    let (a, _) = send(a, "hola");
    let mut info = opened("b", vec![]);
    info.spent = true;
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::ChatOpened {
            seq,
            result: Ok(info),
        })],
    );
    assert_eq!(rotates(&cmds), [Why::Late]);
    let (_, cmds) = rotated(a, Ok(opened("c", vec![])));
    assert_eq!(sent(&cmds), ["hola"]);
}

// Another connector (or another connector's model) is saved: its line says Clio renews the
// session once the chat is idle, never to type `/new`, and she does; a cap's reason does not
// override it, a held-back one waits for the end of the turn.
#[test]
fn a_new_connector_renews_the_session_once_the_chat_is_idle() {
    use crate::cli::chat::carry::Why;
    let switched = || Input::Bg(Bg::Switched(Ok("connector: openai · gpt-6.".into())));
    let (a, _) = open_and_idle();
    let (a, cmds) = feed(a, vec![switched()]);
    assert_eq!(rotates(&cmds), [Why::Connector]);
    let flash = a.flash.clone().unwrap();
    assert_eq!(
        flash,
        "connector: openai · gpt-6. Clio renews the session as soon as the chat is idle."
    );
    assert!(!flash.contains("/new"));
    let (a, cmds) = feed(turn_running(), vec![switched()]);
    assert!(rotates(&cmds).is_empty());
    let (_, cmds) = feed(a, vec![settled(Some(100_000))]);
    assert_eq!(rotates(&cmds), [Why::Connector]);
    // With no session open the next one takes it, and nothing is renewed.
    let mut a = pi(true);
    a.chat = super::chat::Chat::draft(0);
    let (a, cmds) = feed(a, vec![switched()]);
    assert!(rotates(&cmds).is_empty());
    assert!(
        a.flash
            .as_deref()
            .is_some_and(|f| f.ends_with("It applies from the next session."))
    );
}

// Hours idle: the person writes 3 hours or more after the last turn ended, the context over a
// quarter of the window: the message waits for a fresh session and goes there. Less time, or a
// small context, and it goes out at once.
#[test]
fn hours_idle_with_a_large_context_renew_before_the_message() {
    use crate::cli::chat::carry::Why;
    const H: u64 = 60 * 60 * 1000;
    let idle = |tokens: u64, hours: u64| {
        let mut a = turn_running();
        a.now_ms = 1_800_000_000_000;
        let (mut a, _) = feed(a, vec![settled(Some(tokens))]);
        a.now_ms = a.chat.idle_since_ms + hours * H;
        let mut inputs = typed("hola");
        inputs.push(key(KeyCode::Enter));
        feed(a, inputs)
    };
    // 120k of a 400k window is over a quarter.
    let (a, cmds) = idle(120_000, 3);
    assert_eq!(rotates(&cmds), [Why::Idle], "{cmds:?}");
    assert!(!cmds.iter().any(|c| matches!(c, Cmd::ChatSend { .. })));
    assert_eq!(a.chat.queued.as_deref(), Some("hola"));
    for (tokens, hours) in [(120_000, 2), (90_000, 5)] {
        let (_, cmds) = idle(tokens, hours);
        assert!(rotates(&cmds).is_empty(), "{tokens} {hours}");
        assert!(
            cmds.contains(&Cmd::ChatSend {
                text: "hola".into()
            }),
            "{cmds:?}"
        );
    }
}
