//! What a jail with no cgroups and no pid namespace of its own (macOS) needs from outside: the
//! limits `ulimit` does cut, a guard for those it does not (memory, processes), and the death of
//! the whole command with the `clio` that started it. Nothing here is a system's own.
// Only the macOS jail runs under a guard; on Linux what it has is tested, not called.
#![allow(dead_code)]

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;

use super::{Limits, find_in_trusted};

/// `argv`, run in `dir`, under the limits `ulimit` cuts: CPU seconds, file size (in 512-byte
/// blocks), open files, no core, and `user_procs` processes of the whole user (`ulimit -u`
/// counts them all: a brake on a process bomb before the guard sees it). One `ulimit` per limit
/// (some `sh` take only one), and a limit that cannot be set, or a `dir` it cannot enter, stops
/// the command before it starts.
pub(crate) fn ulimits(lim: &Limits, user_procs: u64, dir: &Path, argv: &[String]) -> Vec<String> {
    let blocks = lim.file_bytes.div_ceil(512).max(1);
    let script = format!(
        "cd -- \"$1\" && shift && ulimit -t {} && ulimit -f {blocks} && ulimit -n {} && ulimit -c 0 && ulimit -u {user_procs} && exec \"$@\"",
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
/// signal and its input are its own. No descriptor of `clio` reaches it. `first`, when there is
/// one, runs before the group kill: what kills the jail's processes that left the group.
pub(crate) fn with_parent(
    clio: u32,
    first: &[String],
    program: &Path,
    args: &[String],
) -> Vec<String> {
    let first: String = first.iter().map(|a| quote(a) + " ").collect();
    let first = if first.is_empty() {
        first
    } else {
        first + "; "
    };
    let script = format!(
        "{{ while kill -0 {clio} 2>/dev/null; do /bin/sleep 1; done; {first}kill -KILL 0; }} </dev/null >/dev/null 2>&1 &\nexec \"$@\""
    );
    let mut out = vec!["-c".into(), script, "sh".into()];
    out.push(program.to_string_lossy().into_owned());
    out.extend(args.iter().cloned());
    out
}

/// How many processes this user has now.
pub(crate) fn own_processes() -> Result<u64, String> {
    let ps = find_in_trusted("ps").ok_or("no ps in the system folders")?;
    let out = clio_core::child::command(&ps)
        .args(["-o", "uid=", "-A"])
        .env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("ps: {e}"))?;
    let me = clio_core::sys::uid().to_string();
    let n = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.trim() == me)
        .count();
    match u64::try_from(n) {
        Ok(n) if out.status.success() && n > 0 => Ok(n),
        _ => Err("ps did not count this user's processes".into()),
    }
}

/// One word for `sh`, whatever it holds.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// What the `clio` binary sets once: how a watcher runs it to kill a jail by its key when this
/// `clio` is gone (`<argv> <canary> <sibling>`), and where runs leave their marks.
struct Home {
    sweeper: Vec<String>,
    marks: Option<PathBuf>,
}

static HOME: OnceLock<Home> = OnceLock::new();

/// Set by the `clio` binary when it starts: `sweeper` is how to run it to kill a jail by its
/// key (it then calls `sweep_jail`), `marks` a folder no jail can write. Also sweeps what a
/// `clio` that died left running. Without it (a test, a library user) a jail whose `clio` died
/// loses its group, but what left the group lives on.
pub(crate) fn set_home(sweeper: Vec<String>, marks: Option<PathBuf>) {
    if let (Some(kill), Some(m)) = (find_in_trusted("kill"), &marks) {
        sweep(m, &kill);
    }
    let _ = HOME.set(Home { sweeper, marks });
}

/// Removes the run folder a jail that outlived its run left behind (`Jail::run`), found by its
/// canary: only a `clio-jail-jail-*` folder right inside the temporary folder.
fn remove_kept_run(canary: &Path) {
    let Some(run) = canary.parent() else { return };
    let ours = run
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("clio-jail-jail-"));
    let in_tmp = run.parent().and_then(|p| p.canonicalize().ok())
        == std::env::temp_dir().canonicalize().ok();
    if ours && in_tmp {
        let _ = std::fs::remove_dir_all(run);
    }
}

/// Kills every process of the jail whose key is `canary` and `sibling`.
pub fn sweep_jail(canary: &Path, sibling: &Path) -> Result<(), String> {
    let mut g = Guard::new(&Limits::default())?;
    g.key = Some(Key::new(canary, sibling)?);
    if g.kill_jail(None) {
        Ok(())
    } else {
        Err("some of the jail is still running".into())
    }
}

/// How the processes of one jail are found wherever they went, out of its group too (macOS):
/// its profile, and no other, lets them read the canary and not its sibling in the same folder.
/// The folder is out of reach of every jail, so neither file can be taken away or swapped.
#[derive(Debug, Clone)]
pub(crate) struct Key {
    canary: CString,
    sibling: CString,
}

impl Key {
    pub(crate) fn new(canary: &Path, sibling: &Path) -> Result<Self, String> {
        let c = |p: &Path| {
            p.to_str()
                .filter(|s| !s.contains('\n'))
                .and_then(|s| CString::new(s).ok())
                .ok_or(format!("{} cannot be a jail's key", p.display()))
        };
        Ok(Self {
            canary: c(canary)?,
            sibling: c(sibling)?,
        })
    }

    fn paths(&self) -> [&str; 2] {
        [
            self.canary.to_str().unwrap_or_default(),
            self.sibling.to_str().unwrap_or_default(),
        ]
    }

    /// Process `pid` is in this jail (`os::in_jail`).
    fn holds(&self, pid: u32) -> bool {
        super::os::in_jail(pid, &self.canary, &self.sibling)
    }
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
    /// The jail it watches, when its processes can leave the group (macOS).
    pub(crate) key: Option<Key>,
    /// Run by the watcher before its group kill, when `clio` is gone.
    sweeper: Vec<String>,
    /// `ps` failures in a row.
    ps_failed: std::cell::Cell<u32>,
}

impl Guard {
    pub(crate) fn new(lim: &Limits) -> Result<Self, String> {
        Ok(Self {
            ps: find_in_trusted("ps")
                .ok_or("no ps in the system folders: nothing would watch memory")?,
            mem_bytes: lim.mem_bytes,
            procs: lim.procs,
            marks: HOME.get().and_then(|h| h.marks.clone()),
            key: None,
            sweeper: Vec::new(),
            ps_failed: std::cell::Cell::new(0),
        })
    }

    /// The guard of the jail whose key is `canary` and `sibling`.
    pub(crate) fn with_key(lim: &Limits, canary: &Path, sibling: &Path) -> Result<Self, String> {
        let key = Key::new(canary, sibling)?;
        let sweeper = HOME.get().map_or_else(Vec::new, |h| {
            let mut a = h.sweeper.clone();
            a.extend(key.paths().map(String::from));
            a
        });
        Ok(Self {
            key: Some(key),
            sweeper,
            ..Self::new(lim)?
        })
    }

    pub(crate) fn sweeper(&self) -> &[String] {
        &self.sweeper
    }

    fn ps(&self) -> Option<String> {
        let out = clio_core::child::command(&self.ps)
            .args(["-o", "pid=,rss=,pgid=,uid=", "-A"])
            .env_clear()
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Of the jail (by its key, this user's processes only) or, without a key, of group `pgid`.
    fn member(&self, pgid: u32) -> impl Fn(u32, u32, u32) -> bool + '_ {
        let me = clio_core::sys::uid();
        move |pid, g, uid| match &self.key {
            Some(k) => uid == me && k.holds(pid),
            None => g == pgid,
        }
    }

    /// What the run whose group is `pgid` is over, if anything. A `ps` that fails once is not a
    /// reason to kill; one that keeps failing leaves the run unwatched, which is (`watch`).
    pub(crate) fn over(&self, pgid: u32) -> Option<&'static str> {
        let Some(ps) = self.ps() else {
            let n = self.ps_failed.get() + 1;
            self.ps_failed.set(n);
            return (n >= 3).then_some("watch");
        };
        self.ps_failed.set(0);
        let member = self.member(pgid);
        // Where the system tells it (macOS), what a process is charged with, swap included;
        // otherwise what it has in memory.
        let (bytes, count) = rows(&ps)
            .filter(|&(pid, _, g, uid)| member(pid, g, uid))
            .fold((0u64, 0u64), |(b, n), (pid, rss, ..)| {
                let used = super::os::footprint(pid).unwrap_or(rss.saturating_mul(1024));
                (b.saturating_add(used), n + 1)
            });
        if bytes > self.mem_bytes {
            Some("memory")
        } else if count > self.procs.saturating_add(WATCHER) {
            Some("processes")
        } else {
            None
        }
    }
}

impl Guard {
    /// Kills every process of the jail and says whether none is left. Its group first, again
    /// and again (until it is gone, or 1000 times): the jail cannot leave it
    /// (`Profile::sealed_group`), and a group kill reaches every member at once. Then, by its key, whatever is of the jail outside it.
    pub(crate) fn kill_jail(&self, pgid: Option<u32>) -> bool {
        use rustix::process::{Pid, Signal, kill_process, kill_process_group};
        let pid = |n: u32| i32::try_from(n).ok().and_then(Pid::from_raw);
        if let Some(g) = pgid.and_then(pid) {
            for _ in 0..1000 {
                if kill_process_group(g, Signal::KILL).is_err() {
                    break;
                }
            }
        }
        let Some(key) = &self.key else { return true };
        // By its key: every process now, from the system, until it has found none of the jail
        // for 10 rounds in a row (a process that keeps starting another and dying is caught
        // between two of them). Each one is asked again right before its kill, which goes
        // straight to the system; only that pid is killed, never a group it may have joined.
        let me = std::process::id();
        let (mut empty, until) = (
            0,
            std::time::Instant::now() + std::time::Duration::from_secs(10),
        );
        while empty < 10 {
            if std::time::Instant::now() > until {
                return false;
            }
            let pids = match super::os::all_pids() {
                Some(p) => p,
                None => match self.ps() {
                    Some(ps) => rows(&ps).map(|(p, ..)| p).collect(),
                    None => return false,
                },
            };
            let mut found = false;
            for p in pids.into_iter().filter(|&p| p != me && p > 1) {
                if key.holds(p)
                    && let Some(q) = pid(p)
                {
                    found = true;
                    let _ = kill_process(q, Signal::KILL);
                }
            }
            empty = if found { 0 } else { empty + 1 };
        }
        true
    }
}

/// Process `pid` exists (of any user): `kill(pid, 0)` says so without signalling it.
pub(crate) fn exists(pid: u32) -> bool {
    let Some(p) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return false;
    };
    !matches!(
        rustix::process::test_kill_process(p),
        Err(rustix::io::Errno::SRCH)
    )
}

/// `pid rss pgid uid` rows of `ps -o pid=,rss=,pgid=,uid=`.
fn rows(ps: &str) -> impl Iterator<Item = (u32, u64, u32, u32)> + '_ {
    ps.lines().filter_map(|l| {
        let mut w = l.split_whitespace();
        Some((
            w.next()?.parse().ok()?,
            w.next()?.parse().ok()?,
            w.next()?.parse().ok()?,
            w.next()?.parse().ok()?,
        ))
    })
}

/// The memory (bytes) and the number of the processes `member(pid, pgid, uid)` takes, from
/// `ps -o pid=,rss=,pgid=,uid=` (resident size in KiB).
pub(crate) fn tally(ps: &str, member: impl Fn(u32, u32, u32) -> bool) -> (u64, u64) {
    rows(ps)
        .filter(|&(pid, _, g, uid)| member(pid, g, uid))
        .fold((0, 0), |(b, n), (_, rss, ..)| {
            (b.saturating_add(rss.saturating_mul(1024)), n + 1)
        })
}

/// A run's mark in `dir`: its group, the group leader's start, the `clio` that started it, and
/// the jail's key when it has one.
pub(crate) fn mark(dir: &Path, pgid: u32, key: Option<&Key>) -> Result<PathBuf, String> {
    let me = std::process::id();
    // A start that cannot be read would make a living run look like a dead `clio`'s.
    let start =
        |pid| clio_core::sys::process_start(pid).ok_or(format!("no start for process {pid}"));
    let mut text = format!("{me} {} {}\n", start(me)?, start(pgid)?);
    for p in key.map(Key::paths).into_iter().flatten() {
        text += &format!("{p}\n");
    }
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
    }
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
        let mut lines = text.lines();
        let n: Vec<u64> = lines
            .next()
            .unwrap_or_default()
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
        // A start that cannot be read is not a dead `clio`: only a pid that is gone, or that is
        // another process now, is.
        let owner_gone = u32::try_from(owner).is_ok_and(|p| {
            clio_core::sys::process_start(p).is_some_and(|s| s != owner_start) || !exists(p)
        });
        if alive(owner, owner_start) || !owner_gone {
            continue;
        }
        // A key's canary still there is a jail that may still have processes.
        if let (Some(c), Some(s)) = (lines.next(), lines.next())
            && Path::new(c).is_file()
        {
            // Still running: the mark stays for the next start.
            if sweep_jail(Path::new(c), Path::new(s)).is_err() {
                continue;
            }
            remove_kept_run(Path::new(c));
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
        // macOS's `sh` (bash) takes `ulimit -u`; dash (Linux's, which runs no guard) does not.
        if std::process::Command::new("/bin/sh")
            .args(["-c", "ulimit -u"])
            .output()
            .is_ok_and(|o| !o.status.success())
        {
            eprintln!("SKIPPED (this sh has no ulimit -u; nothing was tested)");
            return;
        }
        let lim = Limits {
            cpu_secs: 7,
            file_bytes: 1000,
            open_files: 33,
            ..Limits::default()
        };
        let t = tempfile::tempdir().unwrap();
        let argv = ulimits(
            &lim,
            1000,
            t.path(),
            &[
                "/bin/sh".into(),
                "-c".into(),
                "ulimit -t; ulimit -f; ulimit -n; ulimit -c; ulimit -u; pwd -P".into(),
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
        assert_eq!(
            said,
            ["7", "2", "33", "0", "1000", here.to_str().unwrap()],
            "{o:?}"
        );
    }

    #[test]
    fn a_groups_memory_and_processes_are_summed_from_ps() {
        let ps = "1  2048  77 5\n2 100 78 5\n3  1024 77 6\nbad line\n4 5 77 5\n";
        assert_eq!(tally(ps, |_, g, _| g == 77), ((2048 + 1024 + 5) * 1024, 3));
        assert_eq!(
            tally(ps, |_, g, u| g == 77 && u == 5),
            ((2048 + 5) * 1024, 2)
        );
        assert_eq!(tally(ps, |_, g, _| g == 1), (0, 0));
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
                "#!/bin/sh\n'{}' -o pid=,pgid=,uid= -A | while read p g u; do echo \"$p 1000000 $g $u\"; done\n",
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
            key: None,
            sweeper: Vec::new(),
            ps_failed: std::cell::Cell::new(0),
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
                &[],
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
                &[],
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
        let m = mark(t.path(), pgid, None).unwrap();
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
