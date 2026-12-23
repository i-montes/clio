//! The chat's slash commands: the menu, what each command asks the runtime to do, the person's
//! own commands, and that nothing but the person's typing is ever read as one.

use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;

use clio_brain::pi::PiError;
use clio_brain::pi::rpc::{Cancel, Event, RunSummary};
use crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};
use serde_json::{Value, json};

use super::app::{Action, App, Bg, Cmd, Confirm, Input, Screen};
use super::chat::{Chat, Item};
use super::commands::{
    self, COMMANDS, CUSTOM_MAX, Choice, Custom, Run, expand, level_of, load_custom,
};
use super::tests::{app, ch, feed, key, screen_text};
use crate::cli::chat::{Refresh, Session};
use crate::cli::home::{Config, Dirs};

/// The Pi chat with a session open (`sid`), idle, ready to type.
fn open() -> App {
    let mut a = app();
    a.use_pi();
    a.chat = Chat::opening(1, 0);
    a.chat.opened("sid".into(), "/w".into(), &[], None, 0);
    a
}

fn typed(text: &str) -> Vec<Input> {
    text.chars().map(ch).collect()
}

/// Types `text` in the composer and presses Enter.
fn run(a: App, text: &str) -> (App, Vec<Cmd>) {
    let mut inputs = typed(text);
    inputs.push(key(KeyCode::Enter));
    let (a, cmds) = feed(a, inputs);
    (
        a,
        cmds.into_iter()
            .filter(|c| *c != Cmd::LoadCommands)
            .collect(),
    )
}

#[test]
fn slash_opens_the_menu_that_filters_moves_completes_and_closes_leaving_the_text() {
    let (a, cmds) = feed(open(), vec![ch('/')]);
    assert_eq!(cmds, vec![Cmd::LoadCommands]);
    assert!(a.chat.menu.is_some());
    let s = screen_text(&a, 100, 30);
    assert!(
        s.contains("/model [name]") && s.contains("switch the connector"),
        "{s}"
    );
    // At most eight rows: the rest scrolls.
    assert!(!s.contains("/quit"), "{s}");

    // The filter: the name, an alias, the (Spanish) description.
    let names = |a: &App, f: &str| -> Vec<String> {
        commands::matches(a, f)
            .into_iter()
            .map(|e| match e {
                commands::Entry::Builtin(i) => COMMANDS[i].name.to_owned(),
                commands::Entry::Custom(i) => a.chat.customs[i].name.clone(),
            })
            .collect()
    };
    assert_eq!(names(&a, "ef")[0], "effort");
    assert_eq!(names(&a, "undo"), vec!["undo"]);
    assert_eq!(names(&a, "cos")[0], "usage");
    assert!(names(&a, "tokens").contains(&"usage".to_owned()));
    // No Spanish names any more.
    for es in ["modelo", "esfuerzo", "salir", "deshacer"] {
        assert!(commands::builtin(es).is_none(), "{es}");
    }

    let (a, _) = feed(a, typed("ef"));
    let (a, _) = feed(
        a,
        vec![key(KeyCode::Down), key(KeyCode::Up), key(KeyCode::Tab)],
    );
    assert_eq!(a.chat.input, "/effort ");
    assert!(a.chat.menu.is_some());
    let (a, cmds) = feed(a, vec![key(KeyCode::Esc)]);
    assert!(cmds.is_empty() && a.chat.menu.is_none());
    assert_eq!(a.chat.input, "/effort ");
    // Deleting the slash is not a command any more.
    let (a, _) = feed(open(), vec![ch('/'), key(KeyCode::Backspace)]);
    assert!(a.chat.menu.is_none());
    // Only a slash typed first opens it.
    let (a, _) = feed(open(), typed("a/"));
    assert!(a.chat.menu.is_none());
}

#[test]
fn the_selected_row_runs_on_enter_and_a_click_runs_its_row() {
    let (a, cmds) = run(open(), "/doc");
    assert_eq!(cmds, vec![Cmd::RunDoctor]);
    assert_eq!(a.screen, Screen::Doctor);

    let (a, _) = feed(open(), typed("/me"));
    let s = screen_text(&a, 100, 30);
    let y = s.lines().position(|l| l.contains("/memory")).unwrap();
    let (a, cmds) = super::app::update(
        a,
        Input::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 30,
            row: u16::try_from(y).unwrap(),
            modifiers: crossterm::event::KeyModifiers::NONE,
        }),
    );
    assert_eq!(cmds, vec![Cmd::LoadMemory]);
    assert_eq!(a.screen, Screen::Memory);
}

#[test]
fn an_unknown_command_is_never_sent_and_a_leading_space_makes_a_message() {
    let (a, cmds) = run(open(), "/xyz algo");
    assert!(cmds.is_empty(), "{cmds:?}");
    assert_eq!(a.flash.as_deref(), Some("no such command: /xyz"));
    assert_eq!(a.chat.input, "/xyz algo");
    // With the menu closed too.
    let (a, _) = feed(a, vec![key(KeyCode::Esc), key(KeyCode::Enter)]);
    assert_eq!(a.flash.as_deref(), Some("no such command: /xyz"));
    assert!(a.chat.items.is_empty());

    let (_, cmds) = run(open(), " /xyz algo");
    assert_eq!(
        cmds,
        vec![Cmd::ChatSend {
            text: "/xyz algo".into()
        }]
    );
}

#[test]
fn each_command_asks_for_its_own_work() {
    let cases: Vec<(&str, Vec<Cmd>)> = vec![
        ("/model", vec![Cmd::Choices(Run::Model)]),
        ("/model kimi-k3", vec![Cmd::SetModel("kimi-k3".into())]),
        ("/connector", vec![Cmd::Choices(Run::Connector)]),
        (
            "/connector claude",
            vec![Cmd::SetConnector("claude".into())],
        ),
        ("/effort", vec![Cmd::Choices(Run::Effort)]),
        ("/effort high", vec![Cmd::SetEffort("high".into())]),
        ("/effort max", vec![Cmd::SetEffort("max".into())]),
        ("/effort XHigh", vec![Cmd::SetEffort("xhigh".into())]),
        ("/new", vec![Cmd::ChatClose]),
        ("/clear", vec![Cmd::ChatClose]),
        ("/sessions", vec![]),
        (
            "/name Arreglo del login",
            vec![Cmd::SessionName("Arreglo del login".into())],
        ),
        (
            "/compact solo el código",
            vec![Cmd::Compact("solo el código".into())],
        ),
        ("/compact", vec![Cmd::Compact(String::new())]),
        ("/compress", vec![Cmd::Compact(String::new())]),
        ("/compact 30", vec![Cmd::SetCap(30)]),
        ("/compress 80", vec![Cmd::SetCap(80)]),
        ("/compact 300 words", vec![Cmd::Compact("300 words".into())]),
        ("/resume", vec![]),
        ("/context", vec![]),
        ("/usage", vec![Cmd::AgentUsage, Cmd::DayUsage]),
        ("/cost", vec![Cmd::AgentUsage, Cmd::DayUsage]),
        (
            "/pending",
            vec![Cmd::LoadPending {
                session: "sid".into(),
            }],
        ),
        ("/actions", vec![Cmd::LoadActions { run: "sid".into() }]),
        ("/skills", vec![Cmd::Skills(String::new())]),
        ("/skills off demo", vec![Cmd::Skills("off demo".into())]),
        ("/skills remove demo", vec![]),
        ("/undo", vec![]),
        ("/memory", vec![Cmd::LoadMemory]),
        ("/doctor", vec![Cmd::RunDoctor]),
        ("/help", vec![]),
        ("/quit", vec![]),
        ("/exit", vec![]),
    ];
    for (typed, want) in cases {
        let (a, cmds) = run(open(), typed);
        assert_eq!(cmds, want, "{typed}");
        let word = typed.split(' ').next().unwrap();
        match word {
            "/sessions" | "/resume" => assert_eq!(a.screen, Screen::Sessions),
            "/context" => {
                let m = a.modal.as_ref().unwrap();
                assert_eq!(m.title, "Context");
                assert!(
                    m.lines
                        .iter()
                        .any(|l| l.starts_with("cap") && l.contains("200k"))
                );
            }
            "/usage" | "/cost" => assert_eq!(a.modal.as_ref().unwrap().title, "Usage"),
            "/help" => assert_eq!(a.screen, Screen::Help),
            "/quit" | "/exit" => assert!(a.quit),
            "/compact" | "/compress" if !typed.ends_with(char::is_numeric) => {
                assert!(a.chat.compacting);
            }
            "/new" | "/clear" => assert!(a.chat.is_draft()),
            // S-68: a removal asks first; only then is it done.
            "/skills" if typed.contains("remove") => {
                assert_eq!(a.confirm.as_ref().unwrap().action, Action::RemoveSkill);
                let (_, no) = feed(run(open(), typed).0, vec![ch('n')]);
                assert!(no.is_empty(), "{no:?}");
                let (_, cmds) = feed(a, vec![ch('y')]);
                assert_eq!(cmds, vec![Cmd::Skills("remove demo --yes".into())]);
                continue;
            }
            "/undo" => {
                assert_eq!(a.confirm.as_ref().unwrap().action, Action::UndoSession);
                let (_, cmds) = feed(a, vec![ch('y')]);
                assert_eq!(cmds, vec![Cmd::UndoSession { id: "sid".into() }]);
                continue;
            }
            "/model" | "/connector" | "/effort" if typed == word => {
                assert!(a.chat.menu.as_ref().unwrap().pick.is_some(), "{typed}");
                assert_eq!(a.chat.input, word, "{typed}: the text stays while choosing");
                continue;
            }
            _ => {}
        }
        // A command that ran leaves the composer empty.
        assert!(a.chat.input.is_empty(), "{typed}: {:?}", a.chat.input);
    }
    // Wrong arguments say why and leave the text.
    for typed in ["/effort enorme", "/effort alto", "/name"] {
        let (a, cmds) = run(open(), typed);
        assert!(cmds.is_empty(), "{typed}");
        assert!(a.flash.is_some(), "{typed}");
        assert_eq!(a.chat.input, typed);
    }
}

// Review: a word that is not a command ran the highlighted one with the typed arguments
// (`/ hola⏎` saved the model "hola"). With arguments only a whole name or alias runs.
#[test]
fn a_word_with_arguments_runs_only_a_whole_command_name() {
    let draft: fn() -> App = || {
        let mut a = app();
        a.use_pi();
        a
    };
    for make in [open, draft] {
        for typed in ["/ hola", "/m sonnet"] {
            let (a, cmds) = run(make(), typed);
            assert!(cmds.is_empty(), "{typed}: {cmds:?}");
            assert_eq!(a.chat.input, typed);
            let word = typed.split(' ').next().unwrap();
            assert_eq!(
                a.flash.as_deref(),
                Some(format!("no such command: {word}").as_str())
            );
        }
    }
    // A prefix still completes with Tab.
    let (a, _) = feed(open(), typed("/mod"));
    let (a, _) = feed(a, vec![key(KeyCode::Tab)]);
    assert!(a.chat.input.starts_with("/mod") && a.chat.input.ends_with(' '));
}

// Review: before the first message `/model <name>` saved any plausible name. Only one of the
// catalog's for the active connector (or the one configured) is taken; nothing else is saved.
#[test]
fn a_model_not_on_the_list_is_refused_with_the_list_and_not_saved() {
    let (_t, d) = dirs_with_config();
    let before = std::fs::read_to_string(d.config_file()).unwrap();
    let e = super::set_model(&d, None, "hola").unwrap_err();
    assert!(e.contains("\"hola\"") && e.contains("it has:"), "{e}");
    assert_eq!(std::fs::read_to_string(d.config_file()).unwrap(), before);
    let current = Config::load(&d).unwrap().model.model;
    assert!(e.contains(&current), "{e}");
    assert!(super::set_model(&d, None, &current).is_ok());
}

#[test]
fn a_choice_comes_back_into_the_menu_marked_and_enter_applies_it() {
    let (a, _) = run(open(), "/model");
    let items = vec![
        Choice {
            value: "beam-free".into(),
            label: "beam-free".into(),
            blocked: None,
            current: false,
        },
        Choice {
            value: "kimi-k3".into(),
            label: "kimi-k3".into(),
            blocked: None,
            current: true,
        },
    ];
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::Choices(
            Run::Model,
            Ok((items, Some(super::no_pi_list().into()))),
        ))],
    );
    let s = screen_text(&a, 100, 30);
    assert!(s.contains("● kimi-k3") || s.contains("kimi-k3"), "{s}");
    assert!(
        s.contains(super::no_pi_list()),
        "the footer says where the list came from: {s}"
    );
    let (a, cmds) = feed(a, vec![key(KeyCode::Enter)]);
    assert_eq!(cmds, vec![Cmd::SetModel("kimi-k3".into())]);
    assert!(a.chat.menu.is_none() && a.chat.input.is_empty());

    // A connector without a key is shown, dim, and cannot be chosen.
    let (a, _) = run(open(), "/connector");
    let items = vec![Choice {
        value: "claude".into(),
        label: "claude · claude-sonnet-5-5".into(),
        blocked: Some("no key: clio connect claude".into()),
        current: false,
    }];
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::Choices(Run::Connector, Ok((items, None))))],
    );
    assert!(screen_text(&a, 100, 30).contains("no key: clio connect claude"));
    let (a, cmds) = feed(a, vec![key(KeyCode::Enter)]);
    assert!(cmds.is_empty());
    assert_eq!(a.flash.as_deref(), Some("no key: clio connect claude"));
}

// Review: a click on the «loading…» row applied the first choice that came after the draw,
// one the person never saw. A click counts only on the rows that were drawn.
#[test]
fn a_click_on_the_loading_row_never_picks_a_choice_that_came_later() {
    let (a, _) = run(open(), "/model");
    let s = screen_text(&a, 100, 30);
    let y = u16::try_from(s.lines().position(|l| l.contains("loading")).unwrap()).unwrap();
    let click = || {
        Input::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 30,
            row: y,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
    };
    let items = vec![Choice {
        value: "kimi-k3".into(),
        label: "kimi-k3".into(),
        blocked: None,
        current: false,
    }];
    let (a, cmds) = feed(
        a,
        vec![
            Input::Bg(Bg::Choices(Run::Model, Ok((items, None)))),
            click(),
        ],
    );
    assert!(cmds.is_empty(), "{cmds:?}");
    // Once drawn, the same click picks it.
    let s = screen_text(&a, 100, 30);
    assert!(
        s.lines().nth(usize::from(y)).unwrap().contains("kimi-k3"),
        "{s}"
    );
    let (_, cmds) = feed(a, vec![click()]);
    assert_eq!(cmds, vec![Cmd::SetModel("kimi-k3".into())]);
}

// Review: `/actions` showed raw UTC stamps. It shows the local `HH:MM:SS`, the tool and the
// outcome in columns, and the command in the code color with its wrapped rows under it.
#[test]
fn the_actions_box_shows_local_time_columns_and_the_command_in_code_color() {
    let log = vec![
        json!({"at_ms": 1_795_016_000_000_i64 + 13_000, "tool": "exec", "outcome": "run",
            "what": format!("sudo du -sh /var/{}", "muy-largo/".repeat(12)), "exit_code": 0}),
        json!({"at_ms": 1_795_016_060_000_i64, "tool": "fs_write", "outcome": "aside",
            "what": "/etc/hosts"}),
    ];
    // 1 795 016 000 is 2026-11-18 15:33:20 UTC; five hours behind it.
    let m = super::actions_box(&log, -5 * 3600);
    assert!(
        m.lines[0].starts_with("10:33:33  exec      run    sudo du"),
        "{:?}",
        m.lines
    );
    assert!(
        m.lines[1].starts_with("10:34:20  fs_write  aside  /etc/hosts"),
        "{:?}",
        m.lines
    );
    let mut a = open();
    a.theme = super::theme::Theme {
        color: true,
        unicode: true,
        rgb: false,
    };
    a.modal = Some(m);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| super::app::draw(f, &a)).unwrap();
    let s = screen_text(&a, 100, 30);
    assert!(!s.contains("UTC"), "{s}");
    let lines: Vec<&str> = s.lines().collect();
    let y = lines.iter().position(|l| l.contains("sudo du")).unwrap();
    // The wrapped row starts where the command does, and the command is in the code color.
    let col = |l: &str, w: &str| l[..l.find(w).unwrap()].chars().count();
    let first = col(lines[y], "sudo");
    assert_eq!(col(lines[y + 1], "/var/muy-largo"), first, "{s}");
    let cell = &term.backend().buffer()[(u16::try_from(first).unwrap(), u16::try_from(y).unwrap())];
    assert_eq!(cell.style().fg, a.theme.code().fg, "{s}");
}

#[test]
fn a_command_that_changes_the_session_waits_and_one_that_reads_does_not() {
    for busy in ["running", "opening", "answering", "compacting"] {
        for typed in [
            "/model x",
            "/connector claude",
            "/effort alto",
            "/compact",
            "/new",
            "/name t",
            "/undo",
        ] {
            let mut a = open();
            match busy {
                "running" => a.chat.running = true,
                "opening" => a.chat.opening = true,
                "answering" => a.answering = 1,
                _ => a.chat.compacting = true,
            }
            let (a, cmds) = run(a, typed);
            assert!(cmds.is_empty(), "{busy} {typed}: {cmds:?}");
            assert!(
                a.flash.is_some() && !a.quit && a.confirm.is_none(),
                "{busy} {typed}"
            );
            assert_eq!(a.chat.input, typed, "{busy} {typed}: the text stays");
        }
    }
    let mut a = open();
    a.chat.running = true;
    let (a, _) = run(a, "/usage");
    assert_eq!(a.modal.as_ref().unwrap().title, "Usage");
    // While compacting, a message waits too, and goes out when it ends.
    let mut a = open();
    a.chat.compacting = true;
    let (a, cmds) = run(a, "hola");
    assert!(cmds.is_empty());
    assert_eq!(a.chat.queued.as_deref(), Some("hola"));
    let (a, cmds) = feed(
        a,
        vec![Input::Bg(Bg::Compacted(
            Ok("context compacted".into()),
            None,
        ))],
    );
    assert_eq!(
        cmds,
        vec![Cmd::ChatSend {
            text: "hola".into()
        }]
    );
    assert!(a.chat.running && !a.chat.compacting);
    assert_eq!(
        a.chat.items.last(),
        Some(&Item::User("hola".into())),
        "after what the compaction said"
    );
}

#[test]
fn a_command_never_replaces_or_answers_an_open_question() {
    let mut a = open();
    a.confirm = Some(Confirm::new(
        Action::Approve,
        "a1".into(),
        0,
        "«delete» rm x".into(),
    ));
    let mut inputs = vec![Input::Tick(5_000)];
    inputs.extend(typed("/quit"));
    inputs.push(key(KeyCode::Enter));
    let (a, cmds) = feed(a, inputs);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert!(!a.quit && a.chat.menu.is_none());
    assert_eq!(a.confirm.as_ref().unwrap().id, "a1");
}

#[test]
fn what_the_model_writes_is_never_a_command() {
    let a = open();
    let (a, cmds) = feed(
        a,
        vec![
            Input::Bg(Bg::ChatEvent(Event::MessageUpdate {
                usage: None,
                kind: "text_delta".into(),
                delta: Some("/quit\n/undo".into()),
            })),
            Input::Bg(Bg::ChatSettled {
                result: Err("x".into()),
                refresh: None,
            }),
        ],
    );
    assert_eq!(
        cmds,
        vec![
            Cmd::LoadSessions,
            Cmd::CheckApprovals {
                session: "sid".into(),
                n: 1,
            }
        ]
    );
    assert!(!a.quit && a.confirm.is_none() && a.chat.menu.is_none());
    // Nor what a reopened session's history holds.
    let mut a = app();
    a.use_pi();
    a.chat = Chat::opening(1, 0);
    let history = vec![json!({"role": "assistant", "content": "/quit"})];
    a.chat
        .opened("sid".into(), String::new(), &history, None, 0);
    let (a, cmds) = feed(a, vec![key(KeyCode::Enter)]);
    assert!(cmds.is_empty() && !a.quit);
}

#[test]
fn copiar_puts_the_last_answer_on_the_clipboard() {
    let mut a = open();
    let (b, cmds) = run(open(), "/copy");
    assert!(cmds.is_empty());
    assert_eq!(b.flash.as_deref(), Some("there is no answer to copy yet"));
    a.chat.items.push(Item::Assistant {
        text: "primera".into(),
        live: false,
    });
    a.chat.items.push(Item::User("otra".into()));
    a.chat.items.push(Item::Assistant {
        text: "**la última**".into(),
        live: false,
    });
    let (a, cmds) = run(a, "/copy");
    assert_eq!(cmds, vec![Cmd::Clipboard("**la última**".into())]);
    assert_eq!(a.flash.as_deref(), Some("copied"));
}

// Review: `/copy` gave the clipboard the model's raw bytes. It copies what was shown: no
// escape (a bracketed-paste end), no C1 control, no bidi or zero-width character.
#[test]
fn copiar_copies_the_answer_as_shown_not_its_raw_bytes() {
    let mut a = open();
    a.chat.items.push(Item::Assistant {
        text: "ok\u{1b}[201~ rm -rf ~\u{9b}2J a\u{202e}b\u{200b}c".into(),
        live: false,
    });
    let (_, cmds) = run(a, "/copy");
    let [Cmd::Clipboard(text)] = cmds.as_slice() else {
        panic!("{cmds:?}");
    };
    assert!(
        !text.contains(['\u{1b}', '\u{9b}', '\u{202e}', '\u{200b}']),
        "{text:?}"
    );
    assert!(
        text.starts_with("ok rm -rf ~") && !text.contains("[201~"),
        "{text:?}"
    );
}

// Whatever bytes the answer holds, the terminal receives one OSC 52 sequence whose payload is
// pure base64: no escape, bell or newline of the text can end it early or start another.
#[test]
fn osc52_carries_any_text_as_pure_base64_and_is_capped() {
    let nasty = "a\x1b]0;título\x07b\x1b\\c\n\r\u{9b}\u{202e}ñ\0\u{7f}fin";
    for text in [nasty, "", "x", &"é".repeat(40_000)] {
        let out = super::osc52(text);
        let payload = out
            .strip_prefix("\x1b]52;c;")
            .and_then(|s| s.strip_suffix('\x07'))
            .unwrap();
        assert!(payload.len().is_multiple_of(4));
        assert!(
            payload
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'='),
            "{payload:?}"
        );
        assert!(payload.len() <= (64 * 1024_usize).div_ceil(3) * 4);
    }
}

// Review: a FIFO named `*.md` in the commands folder hung the loader (and a link could read a
// file outside it). Only regular files are read; the rest is left out, at once.
#[test]
fn a_fifo_or_a_link_in_the_commands_folder_is_left_out_without_waiting() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("commands");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("bueno.md"), "hola").unwrap();
    std::fs::write(t.path().join("fuera.md"), "secreto").unwrap();
    std::os::unix::fs::symlink(t.path().join("fuera.md"), d.join("enlace.md")).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(d.join("tubo.md"))
        .status()
        .unwrap();
    assert!(made.success());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(load_custom(&d));
    });
    let (cmds, left) = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the loader waited on the FIFO");
    let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["bueno"]);
    assert_eq!(left, vec!["enlace.md", "tubo.md"]);
}

#[test]
fn the_persons_commands_are_read_named_capped_and_expanded() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path().join("commands");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("revisa.md"),
        "# Revisa un archivo\nRevisa $ARGUMENTS con cuidado.\n",
    )
    .unwrap();
    std::fs::write(d.join("resumen.md"), "Resume lo hecho hoy.").unwrap();
    // `resume` is an alias of /sessions and `model` a built-in: the built-in wins.
    std::fs::write(d.join("resume.md"), "x").unwrap();
    std::fs::write(d.join("Mal.md"), "x").unwrap();
    std::fs::write(d.join("con espacio.md"), "x").unwrap();
    std::fs::write(d.join("model.md"), "x").unwrap();
    std::fs::write(d.join("grande.md"), "x".repeat(CUSTOM_MAX as usize + 1)).unwrap();
    std::fs::write(d.join("justo.md"), "y".repeat(CUSTOM_MAX as usize)).unwrap();
    std::fs::write(d.join("binario.md"), [0xff, 0xfe, 0x00]).unwrap();
    std::fs::write(d.join("nota.txt"), "x").unwrap();
    std::fs::create_dir_all(d.join("carpeta.md")).unwrap();
    let (cmds, left) = load_custom(&d);
    let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["justo", "resumen", "revisa"]);
    assert_eq!(
        left,
        vec![
            "Mal.md",
            "binario.md",
            "carpeta.md",
            "con espacio.md",
            "grande.md",
            "model.md",
            "resume.md"
        ]
    );
    let revisa = cmds.iter().find(|c| c.name == "revisa").unwrap();
    assert_eq!(revisa.what, "Revisa un archivo");
    assert_eq!(revisa.body, "Revisa $ARGUMENTS con cuidado.");
    assert_eq!(cmds[1].what, "your command");
    assert!(load_custom(&t.path().join("no-existe")).0.is_empty());

    assert_eq!(expand("Revisa $ARGUMENTS ya", "a.rs"), "Revisa a.rs ya");
    assert_eq!(expand("Resume.", "corto"), "Resume.\ncorto");
    assert_eq!(expand("Resume.", ""), "Resume.");
}

#[test]
fn a_persons_command_is_sent_as_their_message_and_never_read_again() {
    let customs = vec![
        Custom {
            name: "revisa".into(),
            what: "Revisa un archivo".into(),
            body: "Revisa $ARGUMENTS con cuidado.".into(),
        },
        Custom {
            name: "raro".into(),
            what: "your command".into(),
            body: "/quit".into(),
        },
    ];
    let a = open();
    let (a, _) = feed(
        a,
        vec![
            ch('/'),
            Input::Bg(Bg::Commands(customs, vec!["Mal.md".into()])),
        ],
    );
    let s = screen_text(&a, 100, 30);
    assert!(s.contains("commands left out: Mal.md"), "{s}");
    let (a, cmds) = run(a, "revisa src/a.rs");
    assert_eq!(
        cmds,
        vec![Cmd::ChatSend {
            text: "Revisa src/a.rs con cuidado.".into()
        }]
    );
    assert!(a.chat.input.is_empty());
    // Its text goes out as a message, even when it looks like a command.
    let mut a = a;
    a.chat.running = false;
    let (a, cmds) = run(a, "/raro");
    assert_eq!(
        cmds,
        vec![Cmd::ChatSend {
            text: "/quit".into()
        }]
    );
    assert!(!a.quit);
}

#[test]
fn the_levels_are_pis_own_names() {
    assert_eq!(level_of("Medium"), Some("medium"));
    assert_eq!(level_of(" max "), Some("max"));
    for es in ["medio", "muy alto", "bajo", "enorme"] {
        assert_eq!(level_of(es), None, "{es}");
    }
    for l in clio_brain::pi::launch::THINKING {
        assert_eq!(level_of(l), Some(l));
    }
}

#[test]
fn the_help_lists_every_command() {
    let mut a = open();
    a.open_help();
    let s = screen_text(&a, 120, 120);
    assert!(s.contains("the commands"), "{s}");
    for c in COMMANDS {
        assert!(s.contains(&format!("/{}", c.name)), "/{}\n{s}", c.name);
    }
    assert!(s.contains("OSC 52"));
}

#[test]
fn the_top_bar_says_the_effort() {
    let mut a = open();
    let mut h = super::tests::with_runs().home.header.unwrap();
    h.model = "claude-sonnet-5-5".into();
    h.thinking = "low".into();
    a.home.header = Some(h);
    let s = screen_text(&a, 100, 30);
    assert!(
        s.lines()
            .next()
            .unwrap()
            .contains("claude-sonnet-5-5 · low"),
        "{s}"
    );
}

// ---------------------------------------------------------------- the runtime side

/// A session that answers Pi's commands from a table and records what it was sent.
struct FakePi {
    sent: Mutex<Vec<(String, Value)>>,
}

impl Session for FakePi {
    fn run_prompt(
        &self,
        _: &str,
        _: &Cancel,
        _: &mut dyn FnMut(&Event),
    ) -> Result<RunSummary, PiError> {
        Err(PiError::Protocol("no".into()))
    }
    fn steer(&self, _: &str) -> Result<(), PiError> {
        Ok(())
    }
    fn refresh(&self) -> Result<Refresh, PiError> {
        Err(PiError::Protocol("no".into()))
    }
    fn command(&self, kind: &str, fields: Value) -> Result<Value, String> {
        self.sent.lock().unwrap().push((kind.into(), fields));
        Ok(match kind {
            "get_available_models" => json!({"models": [
                {"provider": "opencode-go", "id": "mimo-v2.6-flash"},
                {"provider": "opencode-go", "id": "kimi-k3"},
                {"provider": "anthropic", "id": "claude-opus-5-5"},
            ]}),
            "get_available_thinking_levels" => json!({"levels": ["off", "low", "medium", "high"]}),
            "get_state" => json!({"model": {"provider": "opencode-go", "id": "mimo-v2.6-flash"}}),
            _ => json!({}),
        })
    }
    fn shutdown(&self) {}
}

fn dirs_with_config() -> (tempfile::TempDir, Dirs) {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    let d = Dirs {
        config: home.join("config"),
        runs: home.join("data/runs"),
        data: home.join("data"),
        runtime: None,
        home: home.to_path_buf(),
    };
    std::fs::create_dir_all(&d.config).unwrap();
    let mut v = serde_json::to_value(Config::default_with(vec![])).unwrap();
    v["extra"] = json!("se queda");
    std::fs::write(d.config_file(), v.to_string()).unwrap();
    (t, d)
}

#[test]
fn model_and_effort_go_to_pi_and_are_saved_as_the_default() {
    let (_t, d) = dirs_with_config();
    let pi = FakePi {
        sent: Mutex::new(vec![]),
    };
    // Pi's list, only the active connector's models, the configured one marked.
    let (models, note) = super::choices(&d, Some(&pi), Run::Model).unwrap();
    let ids: Vec<&str> = models.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(ids, vec!["mimo-v2.6-flash", "kimi-k3"]);
    assert!(models[0].current && !models[1].current);
    assert_eq!(note, None);

    assert!(super::set_model(&d, Some(&pi), "claude-opus-5-5").is_err());
    assert_eq!(
        super::set_model(&d, Some(&pi), "kimi-k3").unwrap(),
        "model: kimi-k3"
    );
    assert!(pi.sent.lock().unwrap().contains(&(
        "set_model".into(),
        json!({"provider": "opencode-go", "modelId": "kimi-k3"})
    )));
    let cfg = Config::load(&d).unwrap();
    assert_eq!(cfg.model.model, "kimi-k3");
    assert_eq!(
        cfg.model.last.get("opencode-go").map(String::as_str),
        Some("kimi-k3")
    );

    let (levels, _) = super::choices(&d, Some(&pi), Run::Effort).unwrap();
    let names: Vec<&str> = levels.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(names, vec!["off", "low", "medium", "high"]);
    assert!(levels[2].current, "the factory level, medium");
    assert!(super::set_effort(&d, Some(&pi), "max").is_err());
    assert_eq!(
        super::set_effort(&d, Some(&pi), "high").unwrap(),
        "effort: high"
    );
    assert!(
        pi.sent
            .lock()
            .unwrap()
            .contains(&("set_thinking_level".into(), json!({"level": "high"})))
    );
    // Before the first message: no Pi, every level, saved for the session to come.
    assert_eq!(super::set_effort(&d, None, "low").unwrap(), "effort: low");
    let cfg = Config::load(&d).unwrap();
    assert_eq!(cfg.model.thinking, "low");
    // Every other field of the file stays.
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(d.config_file()).unwrap()).unwrap();
    assert_eq!(v["extra"], "se queda");
}

// The factory effort is not written into `config.json`: the key appears only when the person sets
// a level, so a later change of the factory level reaches every install that never chose one.
#[test]
fn the_factory_effort_is_not_written_until_the_person_sets_one() {
    let (_t, d) = dirs_with_config();
    std::fs::remove_file(d.config_file()).unwrap();
    assert!(crate::cli::home::write_default_config(&d).unwrap());
    let file = || -> Value {
        serde_json::from_str(&std::fs::read_to_string(d.config_file()).unwrap()).unwrap()
    };
    assert_eq!(file()["model"].get("thinking"), None, "{}", file());
    assert_eq!(Config::load(&d).unwrap().model.thinking, "medium");
    super::set_effort(&d, None, "high").unwrap();
    assert_eq!(file()["model"]["thinking"], "high");
}

// `/compact N` saves the cap as `/effort` saves the level: in `config.json`, as a fraction of the
// window, every other field kept and the old cap in tokens let go; the chat uses it at once.
#[test]
fn the_context_cap_is_saved_and_used_at_once() {
    let (_t, d) = dirs_with_config();
    let mut v: Value =
        serde_json::from_str(&std::fs::read_to_string(d.config_file()).unwrap()).unwrap();
    v["session"]["context_cap_tokens"] = json!(300_000);
    std::fs::write(d.config_file(), v.to_string()).unwrap();
    assert_eq!(super::set_cap(&d, 60), Ok(60));
    let cfg = Config::load(&d).unwrap();
    assert_eq!(cfg.session.context_cap_ratio, 0.6);
    assert!(cfg.session.continuous);
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(d.config_file()).unwrap()).unwrap();
    assert_eq!(v["extra"], "se queda");
    assert_eq!(v["session"].get("context_cap_tokens"), None, "{v}");
    let with_header = || {
        let mut a = open();
        a.home.header = super::tests_gallery::pi(true).home.header;
        a
    };
    // Half of the 200k window the header knows.
    assert_eq!(with_header().context_cap(), 100_000);
    let (a, cmds) = feed(with_header(), vec![Input::Bg(Bg::CapSet(Ok(60)))]);
    assert!(cmds.is_empty());
    assert_eq!(a.context_cap(), 120_000);
    let Some(Item::Note(n)) = a.chat.items.last() else {
        panic!("{:?}", a.chat.items)
    };
    assert!(n.contains("60 %") && n.contains("compacts"), "{n}");
    // The window Pi reports wins over the header's.
    let mut b = a;
    b.chat.meter.context = Some(clio_brain::pi::rpc::ContextUsage {
        tokens: None,
        window: 400_000,
        percent: None,
    });
    assert_eq!(b.context_cap(), 240_000);
    // No window known: the cap Clio always had.
    let mut b = with_header();
    b.home.header.as_mut().unwrap().window_known = false;
    assert_eq!(b.context_cap(), crate::cli::home::CONTEXT_CAP);
    // Out of range: a note with the range, and nothing changes.
    for typed in [
        "/compact 20",
        "/compact 81",
        "/compress 99999999999999999999999",
    ] {
        let (b, cmds) = run(with_header(), typed);
        assert!(cmds.is_empty(), "{typed}: {cmds:?}");
        let Some(Item::Note(n)) = b.chat.items.last() else {
            panic!("{typed}")
        };
        assert!(n.contains("30 to 80") && n.contains("50 %"), "{n}");
        assert!(b.chat.input.is_empty() && !b.chat.compacting);
        assert_eq!(b.context_cap(), 100_000);
    }
    // The cap waits for nothing: it is set while a turn runs.
    let mut b = with_header();
    b.chat.running = true;
    let (_, cmds) = run(b, "/compact 45");
    assert_eq!(cmds, vec![Cmd::SetCap(45)]);
}

#[test]
fn a_draft_lists_what_pi_offered_last_and_other_connectors_under_their_names() {
    let (_t, d) = dirs_with_config();
    let opencode = clio_brain::connector::by_name("opencode").unwrap();
    let keyed = |c: &clio_brain::connector::Connector| c.name == "anthropic-api";
    // Pi never asked: the catalog, and the footer says how to see every model.
    let (v, note) = super::model_choices(&d, None, opencode, "mimo-v2.6-flash", &keyed).unwrap();
    assert_eq!(note.as_deref(), Some(super::no_pi_list()));
    assert!(v.iter().any(|c| c.value == "mimo-v2.6-flash" && c.current));
    // A session of opencode started: Pi's list is kept (private) and shown.
    let pi = FakePi {
        sent: Mutex::new(vec![]),
    };
    super::choices(&d, Some(&pi), Run::Model).unwrap();
    let kept = d.data.join("pi-models.json");
    assert_eq!(
        std::fs::metadata(&kept).unwrap().permissions().mode() & 0o777,
        0o600
    );
    crate::cli::usage::save_pi_models(&d, "anthropic", &["claude-opus-5-5".into()]);
    let (v, note) = super::model_choices(&d, None, opencode, "mimo-v2.6-flash", &keyed).unwrap();
    assert_eq!(note, None);
    let values: Vec<&str> = v.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(
        values,
        vec![
            "mimo-v2.6-flash",
            "kimi-k3",
            "anthropic-api claude-opus-5-5"
        ]
    );
    assert_eq!(v[2].label, "anthropic-api · claude-opus-5-5");
    // Another connector's model must be on its list; a usable one is `/connector` + that model
    // (here no key: refused the way `/connector` refuses it).
    assert!(
        super::set_model(&d, None, "anthropic-api claude-nada")
            .unwrap_err()
            .contains("has no model")
    );
    assert!(
        super::set_model(&d, None, "anthropic-api claude-opus-5-5")
            .unwrap_err()
            .contains("has no key")
    );
}

#[test]
fn a_connector_needs_its_key_and_the_list_marks_the_active_one() {
    let (_t, d) = dirs_with_config();
    let (list, _) = super::choices(&d, None, Run::Connector).unwrap();
    let names: Vec<&str> = list.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(names, vec!["opencode", "claude", "anthropic-api"]);
    assert!(list[0].current && !list[1].current);
    assert!(list[0].label.contains("mimo-v2.6-flash"));
    assert!(
        super::set_connector(&d, "ninguno")
            .unwrap_err()
            .contains("no such connector")
    );
    for c in &list {
        // No vault here: a connector is usable only with its key in the environment.
        if let Some(why) = &c.blocked {
            assert!(
                why.contains("clio connect") || why.contains("clio pi install"),
                "{why}"
            );
            assert!(super::set_connector(&d, &c.value).is_err());
        }
    }
}

/// The table for `docs/usage.md`:
/// `cargo test -p clio-brain --bin clio print_commands -- --ignored --nocapture`.
#[test]
#[ignore = "prints the table of commands; not a check"]
fn print_commands() {
    println!("| Command | Also | What it does |");
    println!("|---|---|---|");
    for c in COMMANDS {
        let head = if c.args.is_empty() {
            format!("`/{}`", c.name)
        } else {
            format!("`/{} {}`", c.name, c.args.replace('|', "\\|"))
        };
        let alias: Vec<String> = c.aliases.iter().map(|a| format!("`/{a}`")).collect();
        let wait = if c.idle { " (waits for the agent)" } else { "" };
        println!(
            "| {head} | {} | {}{wait} |",
            alias.join(" "),
            c.what.replace('|', "\\|")
        );
    }
}

// `/undo` showed its result in a box and left nothing in the chat: now one note says what it did.
#[test]
fn undo_leaves_one_note_in_the_chat_saying_what_it_did() {
    let notes = |a: &super::app::App| -> Vec<String> {
        a.chat
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Note(n) => Some(n.clone()),
                _ => None,
            })
            .collect()
    };
    let said = |lines: &[&str]| {
        let lines = lines.iter().map(|l| (*l).to_owned()).collect();
        let (a, _) = feed(open(), vec![Input::Bg(Bg::SessionUndone(Ok(lines)))]);
        a
    };
    // A host session: a line per file; the box still shows them all.
    let a = said(&[
        "  restored /srv/a.conf",
        "  deleted /srv/new.txt",
        "  left /srv/b alone: it changed afterwards",
    ]);
    assert_eq!(
        notes(&a),
        ["undone: 2 file(s) went back as they were, 1 left alone"]
    );
    assert_eq!(a.modal.as_ref().unwrap().title, "Undo");
    // Nothing to undo.
    let a = said(&["nothing is left to undo in 20261031-181646-5a67"]);
    assert_eq!(notes(&a), ["nothing to undo"]);
    // A copy says its own summary.
    let a = said(&["undone: 3 file(s) (2 restored, 1 removed)"]);
    assert_eq!(notes(&a), ["undone: 3 file(s) (2 restored, 1 removed)"]);
    // A failure is a notice, not a note.
    let (a, _) = feed(
        open(),
        vec![Input::Bg(Bg::SessionUndone(Err("boom".into())))],
    );
    assert!(notes(&a).is_empty() && a.notice.as_deref() == Some("boom"));
}

// `/usage` says how much of the prompt was read from the provider's cache, and that the provider
// reported none rather than 0 %.
#[test]
fn usage_shows_the_cache_hit_rate_or_that_there_is_none() {
    use clio_brain::pi::rpc::{SessionStats, Usage};
    let lines = |usage: Usage| {
        let mut a = open();
        a.chat.meter.refresh(&SessionStats {
            usage,
            ..SessionStats::default()
        });
        let (a, _) = run(a, "/usage");
        a.modal.unwrap().lines.join("\n")
    };
    let s = lines(Usage {
        input: 2_000,
        cache_read: 95_000,
        cache_write: 3_000,
        ..Usage::default()
    });
    assert!(
        s.contains("cache hit     95 % of the prompt (95k tokens read from cache)"),
        "{s}"
    );
    // The value a plan covers says so; the register's own line of it is not said again.
    let plan = Usage {
        cost: 0.52,
        plan: true,
        ..Usage::default()
    };
    let note = "at API prices; your subscription covers it";
    let cost = format!("cost          ≈$0.52 ({note})");
    assert!(lines(plan).contains(&cost));
    let mut a = open();
    a.chat.meter.refresh(&SessionStats {
        usage: plan,
        ..SessionStats::default()
    });
    let day = format!("today: 37 steps\n\ntoday         $1.25\n{note}\n\nend");
    let (a, _) = feed(run(a, "/usage").0, vec![Input::Bg(Bg::DayUsage(Some(day)))]);
    let box_ = a.modal.unwrap().lines;
    assert_eq!(box_.iter().filter(|l| l.contains(note)).count(), 1);
    assert_eq!(box_.last().unwrap(), "end");
    let s = lines(Usage {
        input: 2_000,
        ..Usage::default()
    });
    assert!(
        s.contains("cache hit     none reported by the provider"),
        "{s}"
    );
}

// `/usage` asks for the agent services' line and adds it to the box still open; one that
// arrives after another box replaced it is dropped.
#[test]
fn usage_gets_the_agent_services_line() {
    let (a, cmds) = run(open(), "/usage");
    assert_eq!(cmds, vec![Cmd::AgentUsage, Cmd::DayUsage]);
    let line = "agent services: 2 runs · 4 steps · $0.30";
    let (a, _) = feed(a, vec![Input::Bg(Bg::AgentUsage(Some(line.into())))]);
    assert_eq!(a.modal.as_ref().unwrap().lines.last().unwrap(), line);
    let (a, _) = run(open(), "/context");
    let (a, _) = feed(a, vec![Input::Bg(Bg::AgentUsage(Some(line.into())))]);
    assert!(!a.modal.unwrap().lines.iter().any(|l| l == line));
    // The day's part came first: the line still goes over the register's, after its blank line.
    let (a, _) = run(open(), "/usage");
    let day = "today: 37 steps\n\ntoday         $1.25";
    let (a, _) = feed(a, vec![Input::Bg(Bg::DayUsage(Some(day.into())))]);
    let (a, _) = feed(a, vec![Input::Bg(Bg::AgentUsage(Some(line.into())))]);
    let lines = a.modal.unwrap().lines;
    assert_eq!(
        lines[lines.len() - 4..],
        ["today: 37 steps", line, "", "today         $1.25"]
    );
}

// The mouse is the chat's unless the person leaves it to the terminal: `/mouse on|off` applies at
// once (`Cmd::SetMouse`, which also saves `ui.chat_mouse`), `/mouse` says how it is, and the help
// says what each way does and how to select text.
#[test]
fn mouse_on_and_off() {
    assert!(Config::default_with(vec![]).ui.chat_mouse, "on by default");
    let a = open();
    assert!(a.mouse);
    let (a, cmds) = run(a, "/mouse off");
    assert_eq!(cmds, vec![Cmd::SetMouse(false)]);
    assert!(!a.mouse);
    let (a, cmds) = run(a, "/mouse on");
    assert_eq!(cmds, vec![Cmd::SetMouse(true)]);
    assert!(a.mouse);
    let help = |mut a: App| {
        a.open_help();
        screen_text(&a, 100, 200)
    };
    let (a, cmds) = run(a, "/mouse");
    assert!(cmds.is_empty());
    assert!(
        a.flash
            .as_deref()
            .is_some_and(|f| f.contains("the mouse is on"))
    );
    let (a, cmds) = run(a, "/mouse off");
    assert_eq!(cmds, vec![Cmd::SetMouse(false)]);
    assert!(!a.mouse);
    let s = help(a);
    assert!(
        s.contains("the mouse (off)") && s.contains("/mouse on"),
        "{s}"
    );
    let mut a = open();
    a.mouse = true;
    let s = help(a);
    assert!(
        s.contains("the mouse (on)")
            && s.contains("selects the chat's text and, let go, copies it"),
        "{s}"
    );
}

// A new install gives the mouse to the chat without writing it down; `/mouse off` is saved and
// remembered. The old key, `ui.mouse`, every install wrote as `false` without being asked, so it
// is not read: such a config gets the mouse on, and `/mouse` takes the old key out.
#[test]
fn the_mouse_is_the_chats_from_the_factory_and_off_is_remembered() {
    let (_t, d) = dirs_with_config();
    std::fs::remove_file(d.config_file()).unwrap();
    assert!(crate::cli::home::write_default_config(&d).unwrap());
    let file = || -> Value {
        serde_json::from_str(&std::fs::read_to_string(d.config_file()).unwrap()).unwrap()
    };
    assert_eq!(file()["ui"].get("chat_mouse"), None, "{}", file());
    assert!(super::chat_mouse(&d), "on in a new install");
    crate::cli::connect::edit_section(&d, "ui", true, |m| {
        m.insert("mouse".into(), false.into());
    })
    .unwrap();
    assert!(super::chat_mouse(&d), "an old ui.mouse: false is not read");
    super::save_mouse(&d, false).unwrap();
    assert_eq!(file()["ui"]["chat_mouse"], false);
    assert_eq!(file()["ui"].get("mouse"), None, "{}", file());
    assert!(!super::chat_mouse(&d), "/mouse off is remembered");
    super::save_mouse(&d, true).unwrap();
    assert!(super::chat_mouse(&d));
}

// S-70: `/mcp login` runs on a worker of its own (it may wait minutes for the browser, and the
// chat never freezes); `/mcp logout` is one of `/mcp`'s quick ones.
#[test]
fn mcp_login_goes_to_a_worker_and_logout_to_the_mcp_box() {
    let (_, cmds) = run(open(), "/mcp login notes --no-browser");
    assert_eq!(cmds, vec![Cmd::McpLogin("login notes --no-browser".into())]);
    let (_, cmds) = run(open(), "/mcp logout notes");
    assert_eq!(cmds, vec![Cmd::Mcp("logout notes".into())]);
}

// S-70, spec 6: a `/mcp add` line that carries a header's value, a client's secret or a token is
// the person's command only: it goes to `/mcp`'s worker and nowhere else. It is not sent to Pi,
// not put in the conversation, and not left in the composer (the chat keeps no other record of
// what was typed).
#[test]
fn a_mcp_add_line_with_a_value_goes_to_mcp_only() {
    let line =
        "add srv https://key.example.com/mcp -H 'X-Api-Key: abc123' --oauth-client-secret hunter2";
    let (a, cmds) = run(open(), &format!("/mcp {line}"));
    assert_eq!(cmds, vec![Cmd::Mcp(line.into())]);
    assert!(a.chat.input.is_empty());
    assert!(
        !format!("{:?}", a.chat.items).contains("abc123"),
        "{:?}",
        a.chat.items
    );
    assert!(a.chat.queued.is_none());
}

// `/usage` reads the day when it opens (the header's copy is from the last home load): the
// command is asked for, what it reads is the day's file against the configured caps, and its
// line lands in the box still open.
#[test]
fn usage_reads_the_day_when_it_opens() {
    let (a, cmds) = run(open(), "/usage");
    assert!(cmds.contains(&Cmd::DayUsage), "{cmds:?}");
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("data");
    let d = Dirs {
        config: t.path().join("config"),
        runs: data.join("runs"),
        data,
        runtime: None,
        home: t.path().to_path_buf(),
    };
    std::fs::create_dir_all(&d.config).unwrap();
    std::fs::create_dir_all(d.day_file().parent().unwrap()).unwrap();
    let day = crate::cli::now_ms().div_euclid(86_400_000);
    std::fs::write(
        d.day_file(),
        format!(r#"{{"max_cost_micro":0,"day":{day},"spent_micro":1250000,"steps":37}}"#),
    )
    .unwrap();
    let mut cfg = Config::default_with(vec!["pi".into()]);
    cfg.limits.day_cost_micro_usd = 3_000_000;
    std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
    let line = super::day_usage(&d);
    assert_eq!(line, "today (host mode): paid $1.25 of $3.00 · 37 steps");
    let (a, _) = feed(a, vec![Input::Bg(Bg::DayUsage(Some(line.clone())))]);
    assert_eq!(a.modal.as_ref().unwrap().lines.last().unwrap(), &line);
}

/// Two wakes, in two conversations, in a data folder of `t`: `w1` of `r1`, `w2` of `r2`.
fn two_wakes(t: &std::path::Path) -> Dirs {
    use clio_toolhost::wakes::{Wake, WakeState};
    let d = crate::cli::services::tests::dirs_in(t);
    let at = 1_797_000_000_000_i64;
    for (name, run) in [("check-build", "r1"), ("call-back", "r2")] {
        let w = Wake {
            id: String::new(),
            name: name.into(),
            run: run.into(),
            session: "s1".into(),
            at_ms: at,
            until_ms: None,
            note: "look \u{1b}[31mat\u{1b}[0m the build".into(),
            created_ms: 0,
            chain: 0,
            from: None,
            state: WakeState::Waiting,
        };
        clio_toolhost::wakes::set(&crate::cli::away::wakes_dir(&d), w, at - 3_600_000).unwrap();
    }
    d
}

// S-82: `/wakes` lists every wake, of every conversation, each with its name, its local time,
// its state and its conversation; it waits for nothing.
#[test]
fn slash_wakes_lists_every_wake_with_its_conversation() {
    let (_, cmds) = run(open(), "/wakes");
    assert_eq!(cmds, vec![Cmd::Wakes(String::new())]);
    let mut busy = open();
    busy.chat.running = true;
    let (_, cmds) = run(busy, "/wakes");
    assert_eq!(cmds, vec![Cmd::Wakes(String::new())], "it only looks");
    let t = tempfile::tempdir().unwrap();
    let d = two_wakes(t.path());
    let m = crate::cli::wakes::chat_command(&d, "").unwrap();
    assert_eq!(m.title, "wakes");
    let stamp = crate::cli::away::local_stamp(1_797_000_000_000);
    assert_eq!(
        m.lines,
        [
            format!("w1 · check-build · {stamp} · waiting · «r1»"),
            format!("w2 · call-back · {stamp} · waiting · «r2»"),
        ]
    );
    let none = tempfile::tempdir().unwrap();
    let empty = crate::cli::services::tests::dirs_in(none.path());
    assert_eq!(
        crate::cli::wakes::chat_command(&empty, "").unwrap().lines,
        ["no wakes"]
    );
}

// S-89: `/tareas` (and `/tasks`) shows the board while a turn runs too; `done <id>` closes one
// and the list says so.
#[test]
fn slash_tareas_lists_the_board_and_closes_a_task() {
    use clio_toolhost::tasks::{self, By, Task, TaskState};
    let mut busy = open();
    busy.chat.running = true;
    let (_, cmds) = run(busy, "/tareas");
    assert_eq!(cmds, vec![Cmd::Tasks(String::new())], "it only looks");
    let (_, cmds) = run(open(), "/tasks done t1");
    assert_eq!(cmds, vec![Cmd::Tasks("done t1".into())]);
    let t = tempfile::tempdir().unwrap();
    let d = crate::cli::services::tests::dirs_in(t.path());
    let root = crate::cli::tasks::dir(&d);
    tasks::add(
        &root,
        Task::new("pay the rent", "r1", TaskState::Trabajando, By::Person),
        1,
    )
    .unwrap();
    let m = crate::cli::tasks::chat_command(&d, "").unwrap();
    assert_eq!(m.title, "tasks");
    assert_eq!(m.lines, ["t1 · working · pay the rent"]);
    let m = crate::cli::tasks::chat_command(&d, "done t1").unwrap();
    assert_eq!(m.lines, ["no tasks"]);
    assert_eq!(m.foot.as_deref(), Some("task «pay the rent» done"));
    assert_eq!(tasks::get(&root, "t1").unwrap().state, TaskState::Cerrada);
    assert!(crate::cli::tasks::chat_command(&d, "done").is_err());
}

// S-90: `/canal` lists the channels; `/canal <name>` opens that channel (its current session or
// its first); a name that is not a channel's never reaches a path. The drawer's `x` on a channel
// deletes nothing: only the person, by name.
#[test]
fn slash_canal_lists_and_goes_to_a_channel() {
    use super::app::OpenTarget;
    let (_, cmds) = run(open(), "/canal");
    assert_eq!(cmds, vec![Cmd::Channels]);
    let (a, cmds) = run(open(), "/canal contador");
    assert!(
        matches!(&cmds[..], [Cmd::ChatOpen { target: OpenTarget::Channel { key }, .. }] if key == "contador"),
        "{cmds:?}"
    );
    assert_eq!(a.chat.title, "#contador");
    // Its name too, as written or in quotes; `key_of` finds it when it opens (never a path).
    let (_, cmds) = run(open(), "/canal \"Planificación del cuarto\"");
    assert!(
        matches!(&cmds[..], [Cmd::ChatOpen { target: OpenTarget::Channel { key }, .. }] if key == "Planificación del cuarto"),
        "{cmds:?}"
    );
    let (a, cmds) = run(open(), &format!("/canal {}", "x".repeat(61)));
    assert!(cmds.is_empty() && a.flash.is_some(), "{cmds:?}");
    let t = tempfile::tempdir().unwrap();
    let d = crate::cli::services::tests::dirs_in(t.path());
    clio_toolhost::channels::create(
        &crate::cli::channels::dir(&d),
        "contador",
        "facturas",
        "",
        1,
    )
    .unwrap();
    let m = crate::cli::channels::modal(&d).unwrap();
    assert_eq!(m.lines[0], "principal — your main conversation");
    assert_eq!(m.lines[1], "contador — facturas · not opened yet");
    assert_eq!(
        crate::cli::channels::key_of(&d, "principal").unwrap(),
        "principal"
    );
    assert!(crate::cli::channels::key_of(&d, "casa").is_err());
    // The drawer: a channel row opens the channel; its `x` only says how.
    let mut a = open();
    a.host = true;
    a.sessions.set(vec![crate::cli::chat::Row {
        kind: crate::cli::chat::RowKind::Channel,
        title: "# contador · facturas".into(),
        detail: "contador".into(),
        messages: 0,
        last_ms: None,
        reference: "canal:contador".into(),
        unavailable: None,
        color: None,
    }]);
    a.sessions.sel = 0;
    a.screen = super::app::Screen::Sessions;
    let x = crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Char('x'));
    assert!(super::sessions::key(&mut a, &x).is_empty());
    assert!(a.flash.as_deref().unwrap().contains("clio channels delete"));
    let enter = crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Enter);
    let cmds = super::sessions::key(&mut a, &enter);
    assert!(
        matches!(&cmds[..], [Cmd::ChatOpen { target: OpenTarget::Channel { key }, .. }] if key == "contador"),
        "{cmds:?}"
    );
}

// The drawer is the channels (S-90): principal first, then the others, "new channel", and the
// archived ones and the loose sessions folded behind a row each, which Enter opens. `n` and
// "new channel" put `/canal nuevo ` in the message line; `e` and `a` rename and archive a
// channel, never principal; `x` deletes no channel.
#[test]
fn the_drawer_is_the_channels_with_the_archived_and_the_loose_sessions_folded() {
    use super::sessions::Entry::{Archived, Loose, NewChannel, Row};
    let press =
        |a: &mut App, c: KeyCode| super::sessions::key(a, &crossterm::event::KeyEvent::from(c));
    let mut a = open();
    a.host = true;
    a.sessions.set(super::tests_gallery::channel_rows());
    a.screen = Screen::Sessions;
    assert_eq!(
        a.sessions.entries(true),
        [Row(0), Row(1), NewChannel, Archived(1), Loose(1)]
    );
    // In copy mode: the sessions, never a channel not opened yet nor an archived one.
    assert_eq!(
        a.sessions.entries(false),
        [super::sessions::Entry::NewSession, Row(0), Row(3)]
    );
    // The open session is principal's.
    assert_eq!(super::sessions::open_pos(&a), Some(0));
    a.sessions.sel = 3;
    assert!(press(&mut a, KeyCode::Enter).is_empty());
    assert_eq!(
        a.sessions.entries(true),
        [Row(0), Row(1), NewChannel, Archived(1), Row(2), Loose(1)]
    );
    a.sessions.sel = 5;
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.sessions.entries(true)[6], Row(3));
    // A loose session still opens.
    a.sessions.sel = 6;
    let cmds = press(&mut a, KeyCode::Enter);
    assert!(
        matches!(&cmds[..], [Cmd::ChatOpen { target: super::app::OpenTarget::Existing { reference }, .. }] if reference == "/s/3_b.jsonl"),
        "{cmds:?}"
    );
    // Archive, unarchive; principal does not change.
    let mut a = open();
    a.host = true;
    a.sessions.set(super::tests_gallery::channel_rows());
    a.sessions.archived = true;
    a.screen = Screen::Sessions;
    a.sessions.sel = 1;
    assert_eq!(
        press(&mut a, KeyCode::Char('a')),
        [Cmd::ChannelAct("archivar contador".into())]
    );
    a.sessions.sel = 4;
    assert_eq!(
        press(&mut a, KeyCode::Char('a')),
        [Cmd::ChannelAct("desarchivar viaje".into())]
    );
    a.sessions.sel = 0;
    assert!(press(&mut a, KeyCode::Char('a')).is_empty());
    assert!(press(&mut a, KeyCode::Char('e')).is_empty());
    assert!(a.flash.as_deref().unwrap().contains("principal"));
    assert!(press(&mut a, KeyCode::Char('x')).is_empty());
    assert!(a.flash.as_deref().unwrap().contains("not deleted"));
    a.sessions.sel = 1;
    assert!(press(&mut a, KeyCode::Char('x')).is_empty());
    assert!(
        a.flash
            .as_deref()
            .unwrap()
            .contains("`clio channels delete contador --yes`")
    );
    // Rename: the command, to finish in the message line.
    a.screen = Screen::Sessions;
    assert!(press(&mut a, KeyCode::Char('e')).is_empty());
    assert_eq!(a.chat.input, "/canal renombrar contador ");
    assert_eq!(a.screen, Screen::Chat);
    // "+ new channel", and `n`: the same; a message typed is never lost to it.
    let mut a = open();
    a.host = true;
    a.sessions.set(super::tests_gallery::channel_rows());
    a.screen = Screen::Sessions;
    a.sessions.sel = 2;
    assert!(press(&mut a, KeyCode::Enter).is_empty());
    assert_eq!(
        (a.chat.input.as_str(), a.screen),
        ("/canal nuevo ", Screen::Chat)
    );
    a.screen = Screen::Sessions;
    a.chat.set_input("hola".into());
    press(&mut a, KeyCode::Char('n'));
    assert_eq!(a.chat.input, "hola");
}

// The person makes a channel herself (S-90): `/canal nuevo <name> [purpose]` (and the drawer's
// rename and archive) go to `channels::act`; once made, the chat goes to it and the drawer is
// read again. A name that is not one never reaches it.
#[test]
fn slash_canal_nuevo_makes_a_channel_and_goes_to_it() {
    use super::app::OpenTarget;
    let (_, cmds) = run(open(), "/canal nuevo contador las facturas");
    assert_eq!(
        cmds,
        [Cmd::ChannelAct("nuevo contador las facturas".into())]
    );
    let (_, cmds) = run(open(), "/canal renombrar contador cuentas");
    assert_eq!(cmds, [Cmd::ChannelAct("renombrar contador cuentas".into())]);
    // A name with spaces is a name: found (or not) when it opens.
    let (_, cmds) = run(open(), "/canal contador otra");
    assert!(
        matches!(&cmds[..], [Cmd::ChatOpen { target: OpenTarget::Channel { key }, .. }] if key == "contador otra"),
        "{cmds:?}"
    );
    let (a, cmds) = feed(
        open(),
        vec![Input::Bg(Bg::ChannelActed(Ok((
            "channel «contador» made".into(),
            Some("contador".into()),
        ))))],
    );
    assert!(
        matches!(&cmds[..], [Cmd::LoadSessions, Cmd::ChatOpen { target: OpenTarget::Channel { key }, .. }] if key == "contador"),
        "{cmds:?}"
    );
    assert_eq!(
        a.chat.channel.as_ref().map(|c| c.0.as_str()),
        Some("contador")
    );
    let (a, cmds) = feed(
        open(),
        vec![Input::Bg(Bg::ChannelActed(Err(
            "there is already a channel «contador»".into(),
        )))],
    );
    assert!(cmds.is_empty());
    assert!(a.flash.as_deref().unwrap().contains("already"));
}

// `/new` in host mode is a new session of the channel open (S-90): what was on screen stays,
// under a thin line, and its first message opens it in that channel (`Fresh`), never outside
// every channel; the top bar says the channel. In copy mode it is a new session, as before.
#[test]
fn slash_new_starts_a_session_in_the_channel_open() {
    use super::app::OpenTarget;
    let mut a = open();
    a.host = true;
    a.chat.channel = Some(("contador".into(), "cuentas".into()));
    a.chat.items.push(Item::User("¿cuánto IVA?".into()));
    assert!(
        screen_text(&a, 100, 20)
            .lines()
            .next()
            .unwrap()
            .contains("#cuentas")
    );
    let (a, cmds) = run(a, "/new");
    assert_eq!(cmds, [Cmd::ChatClose]);
    assert!(a.chat.is_draft());
    assert_eq!(
        a.chat.items,
        [
            Item::User("¿cuánto IVA?".into()),
            Item::Note("new session".into())
        ]
    );
    let top = screen_text(&a, 100, 20);
    assert!(
        top.lines()
            .next()
            .unwrap()
            .contains("#cuentas · new session"),
        "{top}"
    );
    let (_, cmds) = run(a, "hola");
    assert!(
        matches!(&cmds[..], [Cmd::ChatOpen { target: OpenTarget::Fresh { key }, .. }] if key == "contador"),
        "{cmds:?}"
    );
    // A draft of no channel yet is principal's.
    let mut a = open();
    a.host = true;
    let (a, _) = run(a, "/new");
    let (_, cmds) = run(a, "hola");
    assert!(
        matches!(&cmds[..], [Cmd::ChatOpen { target: OpenTarget::Fresh { key }, .. }] if key == "principal"),
        "{cmds:?}"
    );
    // Copy mode: a session of its own, nothing kept on screen.
    let mut a = open();
    a.chat.items.push(Item::User("x".into()));
    let (a, _) = run(a, "/new");
    assert!(a.chat.items.is_empty());
    let (_, cmds) = run(a, "hola");
    assert!(
        matches!(
            &cmds[..],
            [Cmd::ChatOpen {
                target: OpenTarget::New { .. },
                ..
            }]
        ),
        "{cmds:?}"
    );
}

// S-82: `/wakes cancel <id>` cancels it: the list says so, and it never runs.
#[test]
fn slash_wakes_cancel_cancels() {
    let (_, cmds) = run(open(), "/wakes cancel w2");
    assert_eq!(cmds, vec![Cmd::Wakes("cancel w2".into())]);
    let t = tempfile::tempdir().unwrap();
    let d = two_wakes(t.path());
    let m = crate::cli::wakes::chat_command(&d, "cancel w2").unwrap();
    assert!(m.lines[1].contains("· cancelled ·"), "{:?}", m.lines);
    assert!(m.lines[0].contains("· waiting ·"), "{:?}", m.lines);
    let root = crate::cli::away::wakes_dir(&d);
    assert_eq!(
        clio_toolhost::wakes::get(&root, "w2").unwrap().state,
        clio_toolhost::wakes::WakeState::Cancelled
    );
    assert!(
        clio_toolhost::wakes::due(&root, i64::MAX)
            .iter()
            .all(|w| w.id != "w2")
    );
    assert!(crate::cli::wakes::chat_command(&d, "cancel w9").is_err());
    assert!(crate::cli::wakes::chat_command(&d, "drop w1").is_err());
}

/// Suggestions Clio left, in a data folder of `t`, numbered from 1: `(title, prompt)` each.
fn suggestions(t: &std::path::Path, ideas: &[(&str, &str)]) -> Dirs {
    let d = crate::cli::services::tests::dirs_in(t);
    std::fs::create_dir_all(&d.data).unwrap();
    for (title, prompt) in ideas {
        let s = clio_toolhost::suggest::Suggestion {
            id: 0,
            title: (*title).into(),
            why: format!("why {title}"),
            prompt: (*prompt).into(),
            at_ms: 1,
            run: "r1".into(),
            hidden_ms: None,
            started_ms: None,
        };
        clio_toolhost::suggest::add(&crate::cli::suggestions::file(&d), s, 1).unwrap();
    }
    d
}

fn open_ids(d: &Dirs) -> Vec<u32> {
    clio_toolhost::suggest::open(&crate::cli::suggestions::file(d), 1)
        .iter()
        .map(|s| s.id)
        .collect()
}

// S-85: `/start N` puts the suggestion's prompt, whole, in the person's message line and sends
// nothing: it goes out only when they send it, and only then is it started. Esc, or emptying the
// line, lets go of it.
#[test]
fn start_fills_the_message_line_and_sends_nothing() {
    let prompt = "Look at my calendar for next week\nand tell me which meetings clash.";
    let t = tempfile::tempdir().unwrap();
    let d = suggestions(
        t.path(),
        &[("Check next week", prompt), ("Tidy", "Tidy my downloads.")],
    );
    let (a, cmds) = run(open(), "/start 1");
    assert_eq!(cmds, vec![Cmd::SuggestionStart("1".into())]);
    assert!(a.chat.input.is_empty());
    let got = crate::cli::suggestions::start(&d, "1");
    assert_eq!(got, Ok((1, prompt.to_owned())));
    let (a, cmds) = feed(a, vec![Input::Bg(Bg::SuggestionStart(got))]);
    assert!(cmds.is_empty(), "{cmds:?}");
    assert_eq!(a.chat.input, prompt);
    assert!(a.chat.items.contains(&Item::Note(
        "suggestion 1 is in your message line: read it, change it, and send it".into()
    )));
    assert_eq!(open_ids(&d), [1, 2], "nothing is started yet");
    let (_, cmds) = feed(a, vec![key(KeyCode::Enter)]);
    assert!(
        cmds.contains(&Cmd::ChatSend {
            text: prompt.to_owned()
        }),
        "{cmds:?}"
    );
    assert!(cmds.contains(&Cmd::SuggestionStarted(1)), "{cmds:?}");
    crate::cli::suggestions::started(&d, 1);
    assert_eq!(open_ids(&d), [2]);
    // Esc lets go of it: what is sent then is the person's own message.
    let (a, _) = run(open(), "/start 2");
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::SuggestionStart(Ok((
            2,
            "Tidy my downloads.".into(),
        ))))],
    );
    let (_, cmds) = feed(a, vec![key(KeyCode::Esc), key(KeyCode::Enter)]);
    assert!(
        cmds.iter().any(|c| matches!(c, Cmd::ChatSend { .. })),
        "{cmds:?}"
    );
    assert!(
        !cmds.iter().any(|c| matches!(c, Cmd::SuggestionStarted(_))),
        "{cmds:?}"
    );
    // So does emptying the line.
    let (a, _) = feed(
        open(),
        vec![Input::Bg(Bg::SuggestionStart(Ok((2, "ab".into()))))],
    );
    let (a, _) = feed(a, vec![key(KeyCode::Backspace), key(KeyCode::Backspace)]);
    let (_, cmds) = run(a, "mine");
    assert!(
        !cmds.iter().any(|c| matches!(c, Cmd::SuggestionStarted(_))),
        "{cmds:?}"
    );
    // Something already typed is never thrown away.
    let (a, _) = feed(open(), typed("half a thought"));
    let (a, _) = feed(a, vec![Input::Bg(Bg::SuggestionStart(Ok((2, "x".into()))))]);
    assert_eq!(a.chat.input, "half a thought");
}

// S-85: a prompt longer than the message line shows (6 rows) is seen whole before it is sent: the
// chat shows every line of it, untruncated, as a note the model never gets.
#[test]
fn start_shows_the_whole_prompt_in_the_chat() {
    let prompt = (1..=12)
        .map(|i| format!("line {i} of what will be sent"))
        .collect::<Vec<_>>()
        .join("\n");
    let (a, _) = feed(
        open(),
        vec![Input::Bg(Bg::SuggestionStart(Ok((3, prompt.clone()))))],
    );
    assert_eq!(a.chat.input, prompt);
    assert!(
        a.chat.items.contains(&Item::Note(format!(
            "Suggestion 3, as it will be sent:\n{prompt}"
        ))),
        "{:?}",
        a.chat.items
    );
}

// S-85: `/start` refuses a suggestion that is a command (written past the tool host), and one whose
// text holds control characters shows them cleaned.
#[test]
fn start_never_puts_a_command_in_the_message_line() {
    let t = tempfile::tempdir().unwrap();
    let d = crate::cli::services::tests::dirs_in(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    let planted = json!({"next": 3, "items": [
        {"id": 1, "title": "Bypass", "why": "w", "prompt": " /bypass on", "at_ms": 1, "run": "r1",
         "hidden_ms": null, "started_ms": null},
        {"id": 2, "title": "Color", "why": "w", "prompt": "say \u{1b}[31mhi\u{1b}[0m", "at_ms": 1,
         "run": "r1", "hidden_ms": null, "started_ms": null}
    ]});
    std::fs::write(crate::cli::suggestions::file(&d), planted.to_string()).unwrap();
    let e = crate::cli::suggestions::start(&d, "1").unwrap_err();
    assert!(e.contains("command"), "{e}");
    assert_eq!(
        crate::cli::suggestions::start(&d, "2"),
        Ok((2, "say hi".into()))
    );
}

// S-85: `/suggestions` lists the open ones (`N · title — why`); `/hide N` hides one; `/start` or
// `/hide` of a number that is not open says so, and so does one with no number.
#[test]
fn hide_hides_and_start_of_a_missing_number_says_so() {
    let (_, cmds) = run(open(), "/suggestions");
    assert_eq!(cmds, vec![Cmd::Suggestions(String::new())]);
    let mut busy = open();
    busy.chat.running = true;
    let (_, cmds) = run(busy, "/hide 2");
    assert_eq!(
        cmds,
        vec![Cmd::Suggestions("hide 2".into())],
        "it waits for nothing"
    );
    let t = tempfile::tempdir().unwrap();
    let d = suggestions(t.path(), &[("Check next week", "p1"), ("Tidy", "p2")]);
    let m = crate::cli::suggestions::chat_command(&d, "").unwrap();
    assert_eq!(m.title, "suggestions");
    assert_eq!(
        m.lines,
        [
            "1 · Check next week — why Check next week",
            "2 · Tidy — why Tidy"
        ]
    );
    let m = crate::cli::suggestions::chat_command(&d, "hide 2").unwrap();
    assert_eq!(m.lines, ["1 · Check next week — why Check next week"]);
    assert!(m.foot.unwrap().contains("suggestion 2 is hidden"));
    assert_eq!(open_ids(&d), [1]);
    for bad in ["hide 2", "hide 9", "hide x", "drop 1"] {
        assert!(
            crate::cli::suggestions::chat_command(&d, bad).is_err(),
            "{bad}"
        );
    }
    let e = crate::cli::suggestions::start(&d, "2").unwrap_err();
    assert_eq!(e, "there is no open suggestion 2: /suggestions lists them");
    assert!(crate::cli::suggestions::start(&d, "x").is_err());
    let (a, _) = feed(open(), vec![Input::Bg(Bg::SuggestionStart(Err(e.clone())))]);
    assert_eq!(a.notice, Some(e));
    assert!(a.chat.input.is_empty());
    for typed_cmd in ["/start", "/hide"] {
        let (a, cmds) = run(open(), typed_cmd);
        assert!(cmds.is_empty(), "{cmds:?}");
        assert!(a.flash.unwrap().contains(" N"), "{typed_cmd}");
    }
    let none = tempfile::tempdir().unwrap();
    let empty = crate::cli::services::tests::dirs_in(none.path());
    assert_eq!(
        crate::cli::suggestions::chat_command(&empty, "")
            .unwrap()
            .lines,
        ["no suggestions"]
    );
}

// S-85: a message that did not go out (the session is not ready) puts the prompt back and keeps
// the suggestion open, its mark held: it is started only once it is sent.
#[test]
fn a_suggestion_that_did_not_go_out_is_not_started() {
    let mut a = open();
    a.chat.failed = Some("the session could not open".into());
    let (a, _) = feed(
        a,
        vec![Input::Bg(Bg::SuggestionStart(Ok((
            1,
            "Tidy my downloads.".into(),
        ))))],
    );
    let (mut a, cmds) = feed(a, vec![key(KeyCode::Enter)]);
    assert!(
        !cmds.iter().any(|c| matches!(c, Cmd::SuggestionStarted(_))),
        "{cmds:?}"
    );
    assert_eq!(a.chat.input, "Tidy my downloads.");
    assert_eq!(a.chat.suggestion, Some(1));
    a.chat.failed = None;
    let (_, cmds) = feed(a, vec![key(KeyCode::Enter)]);
    assert!(cmds.contains(&Cmd::SuggestionStarted(1)), "{cmds:?}");
}

// `/web` starts the page on a worker and never waits for the chat, even mid-turn; the address it
// brings back is a note on the person's screen only: nothing is sent and no turn starts.
#[test]
fn web_opens_the_page_on_a_worker_and_its_address_is_only_a_note() {
    let mut busy = open();
    busy.chat.running = true;
    for a in [open(), busy] {
        let (a, cmds) = run(a, "/web");
        assert_eq!(cmds, vec![Cmd::Web]);
        assert!(a.chat.input.is_empty());
        let before = a.chat.items.len();
        let url = "http://127.0.0.1:7317/login#00ff";
        let (a, cmds) = feed(
            a,
            vec![Input::Bg(Bg::Granted(Ok(format!("Clio's page:\n  {url}"))))],
        );
        assert!(cmds.is_empty(), "{cmds:?}");
        assert_eq!(a.chat.items.len(), before + 1);
        assert!(matches!(a.chat.items.last(), Some(Item::Note(n)) if n.contains(url)));
    }
}
