//! `clio run --harness pi "instruction"`: one prompt on a new session, no terminal. The same
//! session code as the interface (a copy of the project, the toolhost, Pi with the guard); the
//! text streams to stdout, one line per tool, and the run is a normal run folder, so
//! `clio diff|apply|undo <id>` work on what Pi changed.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use clio_brain::pi::rpc::{Cancel, Event};

use super::local::LocalSource;
use super::{SessionSource, Target};
use crate::cli::home::{Dirs, Mode};
use crate::cli::tui::{sanitize, todo};
use crate::cli::usage;
use crate::cli::{Res, pending};
use clio_toolhost::pending::Pending;

/// `debug` (`--debug`): the program's own notes too (the level the request was judged at).
pub fn run(
    dirs: Dirs,
    workspace: PathBuf,
    instruction: &str,
    mode: Option<Mode>,
    debug: bool,
) -> Res<i32> {
    let source = LocalSource::new(Arc::new(dirs)).one_shot().with_mode(mode);
    let opened = source.open(&Target::New { project: workspace })?;
    println!("run: {}", opened.id);
    let mut out = std::io::stdout();
    let mut mid_line = false;
    let r = opened
        .session
        .run_prompt(instruction, &Cancel::new(), &mut |e| match e {
            Event::MessageUpdate {
                kind,
                delta: Some(d),
                ..
            } if kind == "text_delta" => {
                let d = sanitize::multiline(d);
                mid_line = !d.ends_with('\n');
                let _ = write!(out, "{d}");
                let _ = out.flush();
            }
            Event::ToolEnd {
                name,
                is_error,
                duration_ms,
                ..
            } => {
                if mid_line {
                    println!();
                    mid_line = false;
                }
                println!(
                    "  [{}] {}{}",
                    sanitize::line(name),
                    if *is_error { "failed" } else { "ok" },
                    duration_ms.map_or_else(String::new, |m| format!(" ({})", usage::ms_label(m)))
                );
            }
            // The checklist, whenever the model changes it.
            Event::ExtensionUiRequest {
                method,
                widget_key,
                widget_lines,
                ..
            } if method == "setWidget" && widget_key == todo::KEY => {
                if mid_line {
                    println!();
                    mid_line = false;
                }
                let items = todo::from_lines(widget_lines.as_deref().unwrap_or_default());
                println!("  checklist:");
                for l in todo::plain(&items) {
                    println!("  {l}");
                }
            }
            _ => {}
        });
    if mid_line {
        println!();
    }
    let refresh = opened.session.refresh().ok();
    // Nobody is here to answer: what was set aside is said at the end and waits.
    let aside = opened.session.new_pending();
    opened.session.shutdown();
    let r = r.map_err(|e| e.to_string())?;
    if let Some(note) = level_note(&r, debug) {
        println!("{note}");
    }
    if let Some(lines) = stop_lines(&r) {
        println!("{lines}");
    }
    if let Some(f) = refresh {
        println!(
            "usage: ↑{} ↓{} tok · {}{} · {} tools{}",
            usage::tokens(f.stats.usage.input),
            usage::tokens(f.stats.usage.output),
            usage::worth(&f.stats.usage),
            usage::covered(&f.stats.usage),
            r.tool_calls,
            if f.tainted {
                " · read outside content"
            } else {
                ""
            }
        );
    }
    if opened.host {
        print!("{}", aside_report(&aside, crate::cli::now_ms()));
        println!(
            "next: clio actions --run {0} · undo: clio undo {0}",
            opened.id
        );
    } else {
        println!("next: clio diff {}", opened.id);
    }
    Ok(exit_code(&r))
}

/// What a host run set aside for the person; nothing when it set nothing aside.
fn aside_report(aside: &[Pending], now: i64) -> String {
    if aside.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "set aside {} action(s) waiting for your approval:\n",
        aside.len()
    );
    for p in aside {
        out.push_str(&format!("  {}\n", pending::line(p, now)));
    }
    out.push_str("clio approve <id> runs it · clio reject <id> drops it\n");
    out
}

/// The level the request was judged at: the program's bookkeeping, printed only with `--debug`.
fn level_note(r: &clio_brain::pi::rpc::RunSummary, debug: bool) -> Option<String> {
    let a = r.assessment.as_ref().filter(|_| debug)?;
    Some(format!("request judged as {}", a.notice()))
}

/// What a run cut by a cap prints: `clio run` has no next message, so it says where to say it.
fn stop_lines(r: &clio_brain::pi::rpc::RunSummary) -> Option<String> {
    r.stop_notice().map(|n| {
        format!("{n}\nto say it: open clio, choose this session (Ctrl-S) and write it there")
    })
}

/// 0 only for a run that ended by itself: aborted, with errors from the model, or cut by a budget
/// cap (S-47) is a failure for whoever scripts `clio run`.
fn exit_code(r: &clio_brain::pi::rpc::RunSummary) -> i32 {
    i32::from(r.aborted || r.stopped.is_some() || !r.errors.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clio_brain::control::Stop;
    use clio_brain::pi::rpc::RunSummary;

    // S-47: `clio run` has no next message: it says where "go on" is said.
    #[test]
    fn a_run_cut_by_a_cap_says_where_to_go_on() {
        assert_eq!(stop_lines(&RunSummary::default()), None);
        let cut = RunSummary {
            stopped: Some(Stop::Steps),
            ..RunSummary::default()
        };
        let l = stop_lines(&cut).unwrap();
        assert!(l.starts_with("the task was stopped: "), "{l}");
        assert!(l.contains("open clio, choose this session"), "{l}");
    }

    // The level a request was judged at is printed only with `--debug`.
    #[test]
    fn the_level_note_prints_only_with_debug() {
        use clio_brain::pi::level::Assessor;
        let judged = RunSummary {
            assessment: Some(
                Assessor::new(std::sync::Arc::new(clio_core::SystemClock))
                    .assess("Borra la carpeta de pruebas"),
            ),
            ..RunSummary::default()
        };
        let note = level_note(&judged, true).unwrap();
        assert!(note.starts_with("request judged as level 2"), "{note}");
        assert_eq!(level_note(&judged, false), None);
        assert_eq!(level_note(&RunSummary::default(), true), None);
    }

    #[test]
    fn only_a_run_that_ended_by_itself_exits_zero() {
        assert_eq!(exit_code(&RunSummary::default()), 0);
        let stopped = RunSummary {
            stopped: Some(Stop::Steps),
            ..RunSummary::default()
        };
        assert_eq!(
            exit_code(&stopped),
            1,
            "cut by a cap, even if Pi had settled"
        );
        let aborted = RunSummary {
            aborted: true,
            ..RunSummary::default()
        };
        assert_eq!(exit_code(&aborted), 1);
        let errors = RunSummary {
            errors: vec!["x".into()],
            ..RunSummary::default()
        };
        assert_eq!(exit_code(&errors), 1);
    }
}
