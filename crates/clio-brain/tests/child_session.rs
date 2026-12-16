#![cfg(unix)]
#![allow(clippy::unwrap_used)]
//! A program `clio` starts gets a session of its own, so it cannot reach the chat's terminal: on
//! Linux through `setsid(1)`, on macOS (which has none) through `clio __clio-session` itself.
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use clio_core::child::testing::{
    TRY_TTY, gives_sessions, has_terminal, in_a_terminal, sessions_through,
};
use clio_core::child::{SESSION_ARG, command};

fn clio() -> std::path::PathBuf {
    env!("CARGO_BIN_EXE_clio").into()
}

// The CI failure of 2026-11-29: on macOS a child had only a process group of its own, and one
// that ignores `SIGTTOU` could change the chat's terminal. With `clio` as the helper, a child
// built by `command` cannot even open it, on both systems.
#[test]
fn a_child_of_clio_cannot_open_the_terminal_clio_controls() {
    sessions_through(clio());
    assert!(gives_sessions());
    if std::env::var_os("CLIO_TTY_CHILD").is_some() {
        assert!(has_terminal(), "the test has no terminal to try with");
        let o = command("sh").args(["-c", TRY_TTY]).output().unwrap();
        print!("{}", String::from_utf8_lossy(&o.stdout));
        return;
    }
    let Some(out) = in_a_terminal("a_child_of_clio_cannot_open_the_terminal_clio_controls") else {
        return;
    };
    assert!(out.contains("1 passed"), "{out}");
    assert!(
        out.contains("CHILD-NO-TTY") && !out.contains("CHILD-OPENED"),
        "{out}"
    );
}

// `clio __clio-session -- <program>` is `setsid(1)`: the program leads a session of its own, with
// the same pid (no fork), its arguments and the `PATH` search as given; one that cannot start
// is a clear error with code 127.
#[test]
fn clio_starts_a_program_in_a_session_of_its_own() {
    let o = std::process::Command::new(clio())
        .args([
            SESSION_ARG,
            "--",
            "sh",
            "-c",
            "echo $$ $(ps -o sess= -p $$ 2>/dev/null || true) \"$0\"",
            "arg0",
        ])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(o.status.success(), "{said}");
    let words: Vec<&str> = said.split_whitespace().collect();
    assert_eq!(words.last(), Some(&"arg0"), "{said}");
    if cfg!(target_os = "linux") {
        // `ps -o sess=` is the session id on Linux (on macOS it is not a pid).
        assert_eq!(
            words[0], words[1],
            "the program does not lead its session: {said}"
        );
    }
    let o = std::process::Command::new(clio())
        .args([SESSION_ARG, "--", "/nowhere/at-all"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(127));
    assert!(String::from_utf8_lossy(&o.stderr).contains("/nowhere/at-all"));
}
