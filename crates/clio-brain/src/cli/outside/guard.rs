//! `clio outside-guard [--secs N] -- <program> <args…>`: what stops a run from outside where
//! there is no `systemd-run` (macOS). It leaves the session of whoever started it (the timer's
//! job, which launchd cleans up when it ends) and runs the program in a process group of its
//! own; past `N` seconds it kills that whole group, even when whoever started it hangs, is
//! stopped or is gone. Without `--secs` it only leaves the session and becomes the program. It
//! holds time only, as `RuntimeMaxSec` does: memory and processes are the run's jail's.

use std::os::unix::process::CommandExt;
use std::time::{Duration, Instant};

use crate::cli::Res;

/// Its exit code when it stopped the run past its time (`timeout`'s).
pub(crate) const STOPPED: i32 = 124;

#[allow(
    clippy::disallowed_methods,
    reason = "the guard is in a session of its own with no terminal (its starter used child::command), and it needs the run as its own group's leader and `exec`"
)]
pub fn main(args: Vec<String>) -> Res<i32> {
    let (secs, cmd) = parse(&args)?;
    // A new session: out of the group and the session launchd ends with the timer's job. It
    // fails only for a group leader, which is out of its starter's group already.
    let _ = rustix::process::setsid();
    let mut c = std::process::Command::new(&cmd[0]);
    c.args(&cmd[1..]);
    let Some(secs) = secs else {
        return Err(format!("{}: {}", cmd[0], c.exec()));
    };
    let mut child = c
        .process_group(0)
        .spawn()
        .map_err(|e| format!("{}: {e}", cmd[0]))?;
    let group = rustix::process::Pid::from_child(&child);
    let until = Instant::now() + Duration::from_secs(secs);
    let mut status = None;
    loop {
        if status.is_none() {
            status = child.try_wait().map_err(|e| e.to_string())?;
        }
        // Like a scope, it lasts while anything of the group does: what the program left
        // running is held to the same time.
        let held = status.is_none() || rustix::process::test_kill_process_group(group).is_ok();
        if !held {
            use std::os::unix::process::ExitStatusExt;
            let st = status.unwrap_or_default();
            return Ok(st.code().or(st.signal().map(|s| 128 + s)).unwrap_or(1));
        }
        if Instant::now() >= until {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            let _ = child.wait();
            return Ok(STOPPED);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn parse(args: &[String]) -> Res<(Option<u64>, &[String])> {
    const USAGE: &str = "usage: clio outside-guard [--secs N] -- <program> <args…>";
    let (secs, rest) = match args {
        [s, n, rest @ ..] if s == "--secs" => {
            (Some(n.parse::<u64>().map_err(|_| USAGE.to_owned())?), rest)
        }
        rest => (None, rest),
    };
    match rest {
        [dash, cmd @ ..] if dash == "--" && !cmd.is_empty() => Ok((secs, cmd)),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn its_arguments_are_read_as_macos_writes_them() {
        let l = s(&[
            "--secs",
            "5",
            "--",
            "/usr/local/bin/clio",
            "round",
            "run-timer",
        ]);
        let (secs, cmd) = parse(&l).unwrap();
        assert_eq!((secs, cmd), (Some(5), &l[3..]));
        assert_eq!(parse(&s(&["--", "x"])).unwrap().0, None);
        for bad in [&[][..], &["--"], &["--secs", "x", "--", "a"], &["a", "b"]] {
            assert!(parse(&s(bad)).is_err(), "{bad:?}");
        }
    }
}
