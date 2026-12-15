//! What a jail with no cgroups and no pid namespace of its own (macOS) needs from outside: the
//! limits `ulimit` does cut, a guard for those it does not (memory, processes), and the death of
//! the whole command with the `clio` that started it. Nothing here is a system's own.
// shortcut: no caller until the macOS jail uses it (fase 1, tareas 5-9).
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Stdio;

use super::{Limits, find_in_trusted};

/// `argv`, run in `dir`, under the limits `ulimit` cuts: CPU seconds, file size (in 512-byte
/// blocks), open files, no core. One `ulimit` per limit (some `sh` take only one), and a limit
/// that cannot be set, or a `dir` it cannot enter, stops the command before it starts.
pub(crate) fn ulimits(lim: &Limits, dir: &Path, argv: &[String]) -> Vec<String> {
    let blocks = lim.file_bytes.div_ceil(512).max(1);
    let script = format!(
        "cd -- \"$1\" && shift && ulimit -t {} && ulimit -f {blocks} && ulimit -n {} && ulimit -c 0 && exec \"$@\"",
        lim.cpu_secs.max(1),
        lim.open_files.max(1),
    );
    let mut out = vec!["/bin/sh".into(), "-c".into(), script, "sh".into()];
    out.push(dir.to_string_lossy().into_owned());
    out.extend(argv.iter().cloned());
    out
}

/// The command `program args` with its whole group killed when the `clio` with pid `clio`
/// is gone. A watcher in the command's own process group asks every second (`kill -0`: a pid
/// now another user's counts as gone); the command replaces the shell, so its status, its
/// signal and its input are its own. No descriptor of `clio` reaches it.
pub(crate) fn with_parent(clio: u32, program: &Path, args: &[String]) -> Vec<String> {
    let script = format!(
        "{{ while kill -0 {clio} 2>/dev/null; do /bin/sleep 1; done; kill -KILL 0; }} </dev/null >/dev/null 2>&1 &\nexec \"$@\""
    );
    let mut out = vec!["-c".into(), script, "sh".into()];
    out.push(program.to_string_lossy().into_owned());
    out.extend(args.iter().cloned());
    out
}

/// The watcher of `with_parent` and its `sleep`, in the group but not the command's.
const WATCHER: u64 = 2;

/// Watches a command's process group for what `ulimit` does not cut.
#[derive(Debug, Clone)]
pub(crate) struct Guard {
    ps: PathBuf,
    mem_bytes: u64,
    procs: u64,
    /// Where each run leaves its mark (`mark`), for `sweep` after a `clio` that died.
    pub(crate) marks: Option<PathBuf>,
}

impl Guard {
    pub(crate) fn new(lim: &Limits) -> Result<Self, String> {
        Ok(Self {
            ps: find_in_trusted("ps")
                .ok_or("no ps in the system folders: nothing would watch memory")?,
            mem_bytes: lim.mem_bytes,
            procs: lim.procs,
            marks: None,
        })
    }

    /// What group `pgid` is over, if anything. `ps` failing is not a reason to kill.
    pub(crate) fn over(&self, pgid: u32) -> Option<&'static str> {
        let out = clio_core::child::command(&self.ps)
            .args(["-o", "rss=,pgid=", "-A"])
            .env_clear()
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let (bytes, count) = tally(&String::from_utf8_lossy(&out.stdout), pgid);
        if bytes > self.mem_bytes {
            Some("memory")
        } else if count > self.procs.saturating_add(WATCHER) {
            Some("processes")
        } else {
            None
        }
    }
}

/// The memory (bytes) and the number of processes of group `pgid`, from `ps -o rss=,pgid=`
/// (resident size in KiB).
pub(crate) fn tally(ps: &str, pgid: u32) -> (u64, u64) {
    ps.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let rss: u64 = w.next()?.parse().ok()?;
            let g: u32 = w.next()?.parse().ok()?;
            (g == pgid).then_some(rss)
        })
        .fold((0, 0), |(b, n), rss| {
            (b.saturating_add(rss.saturating_mul(1024)), n + 1)
        })
}

/// A run's mark in `dir`: its group, the group leader's start, and the `clio` that started it.
pub(crate) fn mark(dir: &Path, pgid: u32) -> Result<PathBuf, String> {
    let me = std::process::id();
    // A start that cannot be read would make a living run look like a dead `clio`'s.
    let start =
        |pid| clio_core::sys::process_start(pid).ok_or(format!("no start for process {pid}"));
    let text = format!("{me} {} {}\n", start(me)?, start(pgid)?);
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let p = dir.join(pgid.to_string());
    std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(p)
}

/// Kills what a `clio` that is gone left running, and forgets every mark of a run that ended.
/// A group is killed only while its leader is the very process that was marked: a pid used
/// again by another program is never touched (so a group whose leader died is left alone).
pub(crate) fn sweep(dir: &Path, kill: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Some(pgid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let text = std::fs::read_to_string(e.path()).unwrap_or_default();
        let n: Vec<u64> = text
            .split_whitespace()
            .filter_map(|w| w.parse().ok())
            .collect();
        let [owner, owner_start, leader_start] = n[..] else {
            let _ = std::fs::remove_file(e.path());
            continue;
        };
        let alive = |pid: u64, start: u64| {
            u32::try_from(pid)
                .ok()
                .and_then(clio_core::sys::process_start)
                == Some(start)
        };
        if alive(owner, owner_start) {
            continue;
        }
        if alive(u64::from(pgid), leader_start) {
            let _ = clio_core::child::command(kill)
                .args(["-KILL", "--"])
                .arg(format!("-{pgid}"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = std::fs::remove_file(e.path());
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn the_limits_reach_ulimit_in_its_units_and_the_command_runs_under_them() {
        let lim = Limits {
            cpu_secs: 7,
            file_bytes: 1000,
            open_files: 33,
            ..Limits::default()
        };
        let t = tempfile::tempdir().unwrap();
        let argv = ulimits(
            &lim,
            t.path(),
            &[
                "/bin/sh".into(),
                "-c".into(),
                "ulimit -t; ulimit -f; ulimit -n; ulimit -c; pwd -P".into(),
            ],
        );
        assert_eq!(argv[..2], ["/bin/sh".to_owned(), "-c".to_owned()]);
        let o = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .unwrap();
        let said: Vec<String> = String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(str::to_owned)
            .collect();
        // 1000 bytes is 2 blocks of 512: never less than asked.
        let here = std::fs::canonicalize(t.path()).unwrap();
        assert_eq!(said, ["7", "2", "33", "0", here.to_str().unwrap()], "{o:?}");
    }

    #[test]
    fn a_groups_memory_and_processes_are_summed_from_ps() {
        let ps = "  2048  77\n 100 78\n  1024 77\nbad line\n 5 77\n";
        assert_eq!(tally(ps, 77), ((2048 + 1024 + 5) * 1024, 3));
        assert_eq!(tally(ps, 1), (0, 0));
    }

    /// Gone, or a zombie nobody reaped yet: `ps` says so on every system.
    fn gone(pid: &str) -> bool {
        let o = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let st = String::from_utf8_lossy(&o.stdout);
        st.trim().is_empty() || st.trim_start().starts_with('Z')
    }

    fn wait_for(what: impl Fn() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while !what() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        what()
    }

    fn sh(script: String) -> Vec<String> {
        vec!["-c".into(), script]
    }

    // A guarded command over its memory dies with its group and says why; one that ends leaves
    // nothing of its group behind.
    #[test]
    fn the_guard_kills_a_group_over_its_memory_and_what_an_ended_command_left() {
        let (Some(kill), Some(ps)) = (find_in_trusted("kill"), find_in_trusted("ps")) else {
            eprintln!("SKIPPED (no kill or ps in the system folders; nothing was tested)");
            return;
        };
        let t = tempfile::tempdir().unwrap();
        // A `ps` that says every group uses about 1 GiB.
        let fake = t.path().join("ps");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\n'{}' -o pgid= -A | while read g; do echo \"1000000 $g\"; done\n",
                ps.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let g = Guard {
            ps: fake,
            mem_bytes: 1 << 20,
            procs: 1000,
            marks: Some(t.path().join("marks")),
        };
        let started = Instant::now();
        let o = super::super::run_command(
            Path::new("/bin/sh"),
            &sh("exec /bin/sleep 30".into()),
            None,
            1024,
            Some(&kill),
            None,
            &|| false,
            None,
            None,
            Some(&g),
        )
        .unwrap();
        assert_eq!(o.over_limit, Some("memory"), "{o:?}");
        assert!(!o.success() && started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            std::fs::read_dir(t.path().join("marks")).unwrap().count(),
            0
        );
        // Within its limits it runs, and what it left running dies with it.
        let pidfile = t.path().join("pid");
        let g = Guard::new(&Limits::default()).unwrap();
        let o = super::super::run_command(
            Path::new("/bin/sh"),
            &sh(format!(
                "/bin/sleep 300 & echo $! > '{}'",
                pidfile.display()
            )),
            None,
            1024,
            Some(&kill),
            None,
            &|| false,
            None,
            None,
            Some(&g),
        )
        .unwrap();
        assert!(o.success(), "{o:?}");
        let pid = std::fs::read_to_string(&pidfile).unwrap().trim().to_owned();
        assert!(
            wait_for(|| gone(&pid)),
            "the background sleep {pid} outlived its command"
        );
    }

    // The `clio` that started a guarded command dies by SIGKILL: the command dies too. The test
    // runs again as a child of itself, which is that `clio`.
    #[test]
    fn a_guarded_command_dies_with_the_clio_that_started_it() {
        let Some(kill) = find_in_trusted("kill") else {
            eprintln!("SKIPPED (no kill in the system folders; nothing was tested)");
            return;
        };
        if let Some(pidfile) = std::env::var_os("CLIO_GUARD_PIDFILE") {
            let g = Guard::new(&Limits::default()).unwrap();
            let _ = super::super::run_command(
                Path::new("/bin/sh"),
                &sh(format!(
                    "echo $$ > '{}'; exec /bin/sleep 300",
                    Path::new(&pidfile).display()
                )),
                None,
                1024,
                Some(&kill),
                None,
                &|| false,
                None,
                None,
                Some(&g),
            );
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let pidfile = t.path().join("pid");
        let name = module_path!().split_once("::").unwrap().1;
        let mut clio = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{name}::a_guarded_command_dies_with_the_clio_that_started_it"),
            ])
            .env("CLIO_GUARD_PIDFILE", &pidfile)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let read = || std::fs::read_to_string(&pidfile).unwrap_or_default();
        assert!(
            wait_for(|| read().ends_with('\n')),
            "the command never started"
        );
        let pid = read().trim().to_owned();
        assert!(!gone(&pid));
        clio.kill().unwrap();
        let _ = clio.wait();
        assert!(
            wait_for(|| gone(&pid)),
            "the command {pid} outlived its clio"
        );
    }

    // Under the watcher the command keeps its input, its output and how it ended (a signal
    // stays a signal); when the `clio` it names is gone, the command dies.
    #[test]
    fn the_watcher_keeps_the_command_whole_and_kills_it_when_clio_is_gone() {
        use std::os::unix::process::ExitStatusExt;
        let me = std::process::id();
        let mut c = clio_core::child::command(Path::new("/bin/sh"))
            .args(with_parent(
                me,
                Path::new("/bin/sh"),
                &sh("read x; echo \"got $x\"; kill -TERM $$".into()),
            ))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(c.stdin.as_mut().unwrap(), b"hi\n").unwrap();
        let o = c.wait_with_output().unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout), "got hi\n");
        assert_eq!(o.status.signal(), Some(15), "{:?}", o.status);
        // A stand-in `clio`, then its end: the command itself (not only the shell) dies.
        let t = tempfile::tempdir().unwrap();
        let pidfile = t.path().join("pid");
        let mut clio = clio_core::child::command(Path::new("/bin/sleep"))
            .arg("60")
            .spawn()
            .unwrap();
        let mut c = clio_core::child::command(Path::new("/bin/sh"))
            .args(with_parent(
                clio.id(),
                Path::new("/bin/sh"),
                &sh(format!(
                    "/bin/sleep 300 & echo $! > '{}'; wait",
                    pidfile.display()
                )),
            ))
            .spawn()
            .unwrap();
        let read = || std::fs::read_to_string(&pidfile).unwrap_or_default();
        assert!(wait_for(|| read().ends_with('\n')));
        let inner = read().trim().to_owned();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!gone(&inner), "killed while its clio lived");
        clio.kill().unwrap();
        let _ = clio.wait();
        assert!(
            wait_for(|| gone(&inner)),
            "the command's {inner} outlived its clio"
        );
        let _ = c.wait();
    }

    #[test]
    fn a_mark_of_a_living_clio_is_kept_and_one_of_a_dead_clio_is_swept() {
        let Some(kill) = find_in_trusted("kill") else {
            eprintln!("SKIPPED (no kill in the system folders; nothing was tested)");
            return;
        };
        let t = tempfile::tempdir().unwrap();
        let mut c = clio_core::child::command(Path::new("/bin/sleep"))
            .arg("30")
            .spawn()
            .unwrap();
        let pgid = c.id();
        let m = mark(t.path(), pgid).unwrap();
        sweep(t.path(), &kill);
        assert!(
            m.exists() && c.try_wait().unwrap().is_none(),
            "this clio is alive"
        );
        // The same mark, owned by a process that is gone (pid 1 never started at time 1).
        let text = std::fs::read_to_string(&m).unwrap();
        let rest = text
            .split_once(' ')
            .unwrap()
            .1
            .split_once(' ')
            .unwrap()
            .1
            .to_owned();
        std::fs::write(&m, format!("1 1 {rest}")).unwrap();
        sweep(t.path(), &kill);
        let end = Instant::now() + Duration::from_secs(10);
        while c.try_wait().unwrap().is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(c.try_wait().unwrap().is_some() && !m.exists());
        // A mark whose leader is now another process (another start) kills nothing.
        let mut other = clio_core::child::command(Path::new("/bin/sleep"))
            .arg("30")
            .spawn()
            .unwrap();
        std::fs::write(t.path().join(other.id().to_string()), "1 1 1\n").unwrap();
        sweep(t.path(), &kill);
        assert!(other.try_wait().unwrap().is_none());
        let _ = other.kill();
        let _ = other.wait();
    }
}
