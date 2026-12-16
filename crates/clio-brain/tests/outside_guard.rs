#![allow(clippy::unwrap_used)]
//! `clio outside-guard`: what stops a run from outside past its time where there is no
//! `systemd-run` (macOS). Plain Unix, so it is tested on both systems.
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn clio() -> Command {
    Command::new(env!("CARGO_BIN_EXE_clio"))
}

/// Process `pid` is gone (or only waits to be reaped), within `secs`.
fn gone(pid: &str, secs: u64) -> bool {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        let st = Command::new("/bin/ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let s = String::from_utf8_lossy(&st.stdout);
        if s.trim().is_empty() || s.trim().starts_with('Z') {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn read_pid(p: &Path) -> String {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(s) = std::fs::read_to_string(p)
            && s.ends_with('\n')
        {
            return s.trim().to_owned();
        }
        assert!(Instant::now() < until, "{} never written", p.display());
        std::thread::sleep(Duration::from_millis(50));
    }
}

// Past its time the guard kills the run's whole group, what it left in the background too, and
// says so with its code; a run that ends in time keeps its own code.
#[test]
fn a_run_past_its_time_dies_with_all_it_left() {
    let t = tempfile::tempdir().unwrap();
    let bg = t.path().join("bg");
    let start = Instant::now();
    let st = clio()
        .args(["outside-guard", "--secs", "2", "--", "/bin/sh", "-c"])
        .arg(format!(
            "/bin/sleep 600 & echo $! > {}; exec /bin/sleep 600",
            bg.display()
        ))
        .status()
        .unwrap();
    let took = start.elapsed();
    assert_eq!(st.code(), Some(124));
    assert!(
        took >= Duration::from_secs(2) && took < Duration::from_secs(15),
        "{took:?}"
    );
    assert!(
        gone(&read_pid(&bg), 5),
        "what it left in the background lives on"
    );

    let st = clio()
        .args([
            "outside-guard",
            "--secs",
            "30",
            "--",
            "/bin/sh",
            "-c",
            "exit 3",
        ])
        .status()
        .unwrap();
    assert_eq!(st.code(), Some(3));
    let out = clio()
        .args(["outside-guard", "--", "/bin/sh", "-c", "echo ok"])
        .output()
        .unwrap();
    assert!(out.status.success() && out.stdout == b"ok\n", "{out:?}");
    assert!(
        !clio()
            .args(["outside-guard", "/bin/true"])
            .status()
            .unwrap()
            .success()
    );
}

// The guard leaves the session and group of whoever started it: when that whole group is
// killed (launchd ending the timer's job), the run goes on, and the guard still stops it at its
// time. The same when its starter is only stopped.
#[test]
fn the_guard_outlives_its_starter_and_still_stops_the_run() {
    for how in ["-KILL", "-STOP"] {
        let t = tempfile::tempdir().unwrap();
        let run = t.path().join("run");
        let script = format!(
            "{clio} outside-guard --secs 4 -- /bin/sh -c 'echo $$ > {run}; exec /bin/sleep 600' >/dev/null 2>&1 &\n/bin/sleep 1; kill {how} 0",
            clio = env!("CARGO_BIN_EXE_clio"),
            run = run.display()
        );
        let mut starter = Command::new("/bin/sh")
            .args(["-c", &script])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = read_pid(&run);
        std::thread::sleep(Duration::from_millis(1500));
        assert!(
            !gone(&pid, 0),
            "{how}: the run died with its starter's group"
        );
        assert!(
            gone(&pid, 10),
            "{how}: the guard did not stop it at its time"
        );
        // A stopped starter dies of SIGKILL too.
        let _ = starter.kill();
        let _ = starter.wait();
    }
}
