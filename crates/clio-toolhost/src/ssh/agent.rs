//! Clio's own `ssh-agent` with the broker in front (design section 2), one per user.
//!
//! The broker is the agent's parent: `ssh-agent -a <dir>/agent-<start_ms>.sock <serve…>` binds the
//! agent's socket, forks the agent off and runs the broker in its own pid, and the agent ends
//! within 10 s of the broker (its parent check). So one pid stops both, and a fresh socket name
//! per start keeps an old agent's exit from unlinking a new one's. The broker serves the filter
//! (`filter.sock`), the only socket a jail ever reaches. Keys go in only with `-h` limits; a
//! passphrase goes through a relay that answers once, so a wrong one ends `ssh-add` instead of
//! looping.

use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clio_node::find_in_trusted;
use clio_vault::SecretValue;
use rustix::process::{Pid, WaitOptions};
use serde::{Deserialize, Serialize};

use super::filter;
use crate::locks::try_lock;

/// Set (to the relay's socket) only in the environment of the askpass `ssh-add` runs.
pub const ASKPASS_ENV: &str = "CLIO_SSH_ASKPASS";
/// The oldest OpenSSH with destination limits on agent keys (`ssh-add -h`).
pub const MIN_OPENSSH: (u32, u32) = (8, 9);

/// The house check for a socket path, under the 108-byte `sun_path`.
const MAX_SOCKET: usize = 100;
/// How long a new broker has to say `READY`.
const READY_WITHIN: Duration = Duration::from_secs(30);
/// How often the broker checks that its record is still its own and its agent still there.
const CHECK_EVERY: Duration = Duration::from_secs(30);
/// How long a start waits for another one's lock: that one waits at most `READY_WITHIN`.
pub(super) const LOCK_PATIENCE: Duration = Duration::from_secs(40);
/// The most an askpass answer may hold.
const MAX_ANSWER: u64 = 64 * 1024;

/// The running broker, as `broker.json` records it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Broker {
    pub pid: u32,
    pub start_ms: i64,
    /// The agent's own socket: for Clio's `ssh-add` only, never a jail's.
    pub agent: PathBuf,
}

/// `<dir>/filter.sock`.
pub fn filter_socket(dir: &Path) -> PathBuf {
    dir.join("filter.sock")
}

fn record(dir: &Path) -> PathBuf {
    dir.join("broker.json")
}

fn read(dir: &Path) -> Option<Broker> {
    serde_json::from_slice(&fs::read(record(dir)).ok()?).ok()
}

/// `broker.json` read, and the filter socket accepts.
pub fn running(dir: &Path) -> Option<Broker> {
    let b = read(dir)?;
    UnixStream::connect(filter_socket(dir)).is_ok().then_some(b)
}

/// Under `<dir>/lock`: the running one, or (stale `filter.sock`/`broker.json` removed) a new
/// `ssh-agent -a <dir>/agent-<start_ms>.sock <serve…>` waited for until it says `READY` (30 s).
pub fn start(dir: &Path, serve: &[OsString]) -> Result<Broker, String> {
    let start_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let agent = dir.join(format!("agent-{start_ms}.sock"));
    for p in [filter_socket(dir), agent.clone()] {
        if !p.is_absolute() || p.as_os_str().len() >= MAX_SOCKET {
            return Err(format!(
                "{}: a socket's path must be absolute and shorter than {MAX_SOCKET} bytes",
                p.display()
            ));
        }
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .and_then(|()| fs::set_permissions(dir, fs::Permissions::from_mode(0o700)))
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let lock = open_lock(dir)?;
    if !try_lock(&lock, false, LOCK_PATIENCE) {
        return Err(format!(
            "{}: held by another start",
            dir.join("lock").display()
        ));
    }
    if let Some(b) = running(dir) {
        return Ok(b);
    }
    for p in [filter_socket(dir), record(dir)] {
        unlink(&p)?;
    }
    // What earlier starts left: their agents' sockets, and the askpass relay's folders of a run
    // that ended in the middle (no `add` runs without a broker).
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with("ask-") {
            let _ = fs::remove_dir_all(e.path());
        } else if n.starts_with("agent-") && n.ends_with(".sock") {
            let _ = fs::remove_file(e.path());
        }
    }

    let ssh_agent = find_in_trusted("ssh-agent").ok_or("ssh-agent is not in the system folders")?;
    let mut child = clio_core::child::command(&ssh_agent)
        .arg("-a")
        .arg(&agent)
        .arg("--")
        .args(serve)
        .env_remove("SSH_AUTH_SOCK")
        .env_remove("SSH_AGENT_PID")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", ssh_agent.display()))?;
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let ready = out.is_some_and(|o| {
            BufReader::new(o)
                .lines()
                .map_while(Result::ok)
                .any(|l| l == "READY")
        });
        let _ = tx.send(ready);
    });
    if !rx.recv_timeout(READY_WITHIN).unwrap_or(false) {
        // Ours and not reaped yet: the pid is still this broker.
        let _ = child.kill();
        let _ = child.wait();
        let mut said = String::new();
        if let Some(mut e) = err {
            let _ = e.read_to_string(&mut said);
        }
        return Err(format!("Clio's ssh agent did not start: {}", said.trim()));
    }
    let pid = child.id();
    // Drains what the broker says later, and reaps it when it ends.
    std::thread::spawn(move || {
        if let Some(mut e) = err {
            let _ = io::copy(&mut e, &mut io::sink());
        }
        let _ = child.wait();
    });
    read(dir)
        .filter(|b| b.pid == pid)
        .ok_or_else(|| format!("{}: not the new broker's", record(dir).display()))
}

pub(super) fn open_lock(dir: &Path) -> Result<fs::File, String> {
    let path = dir.join("lock");
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn unlink(p: &Path) -> Result<(), String> {
    match fs::remove_file(p) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{}: {e}", p.display())),
        _ => Ok(()),
    }
}

/// The broker's body: upstream = `$SSH_AUTH_SOCK`, agent = `$SSH_AGENT_PID` (ssh-agent sets
/// both); binds `filter.sock` (0600), writes `broker.json`, prints `READY`, serves; exits when
/// the agent is gone, or (checked every 30 s) when `broker.json` is gone or names another pid.
pub fn serve(dir: &Path) -> Result<(), String> {
    let upstream = PathBuf::from(
        std::env::var_os("SSH_AUTH_SOCK").ok_or("SSH_AUTH_SOCK is not set: run under ssh-agent")?,
    );
    let agent = std::env::var("SSH_AGENT_PID")
        .ok()
        .and_then(|p| p.parse().ok())
        .and_then(Pid::from_raw)
        .ok_or("SSH_AGENT_PID is not set: run under ssh-agent")?;
    let start_ms = upstream
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| {
            n.strip_prefix("agent-")?
                .strip_suffix(".sock")?
                .parse()
                .ok()
        })
        .ok_or_else(|| format!("{}: not an agent socket of start", upstream.display()))?;
    let filter_path = filter_socket(dir);
    let listener =
        UnixListener::bind(&filter_path).map_err(|e| format!("{}: {e}", filter_path.display()))?;
    fs::set_permissions(&filter_path, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("{}: {e}", filter_path.display()))?;
    let pid = std::process::id();
    let me = Broker {
        pid,
        start_ms,
        agent: upstream.clone(),
    };
    let json = serde_json::to_vec(&me).map_err(|e| e.to_string())?;
    let tmp = dir.join("broker.json.new");
    fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(&json))
        .and_then(|()| fs::rename(&tmp, record(dir)))
        .map_err(|e| format!("{}: {e}", record(dir).display()))?;
    let mut out = io::stdout();
    writeln!(out, "READY")
        .and_then(|()| out.flush())
        .map_err(|e| e.to_string())?;

    let watched = dir.to_owned();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(CHECK_EVERY);
            // Its files are another broker's, or gone (stopped): nothing of them is this one's.
            if read(&watched).is_none_or(|b| b.pid != pid) {
                std::process::exit(0);
            }
            if agent_gone(agent) {
                end(&watched, pid);
                std::process::exit(0);
            }
        }
    });
    filter::serve(listener, upstream, move || agent_gone(agent)).map_err(|e| e.to_string())?;
    end(dir, pid);
    Ok(())
}

/// The agent, this broker's child, has ended (reaped already or now).
fn agent_gone(agent: Pid) -> bool {
    !matches!(
        rustix::process::waitpid(Some(agent), WaitOptions::NOHANG),
        Ok(None)
    )
}

/// The filter's socket and the record removed, under the lock, while the record is `pid`'s.
fn end(dir: &Path, pid: u32) {
    if let Ok(lock) = open_lock(dir)
        && try_lock(&lock, false, LOCK_PATIENCE)
        && read(dir).is_some_and(|b| b.pid == pid)
    {
        let _ = unlink(&filter_socket(dir));
        let _ = unlink(&record(dir));
    }
}

/// SIGTERM to the broker, files removed. `true` when the broker was signalled: only a process
/// that is still that broker (`comm` and command line checked) ever is.
pub fn stop(dir: &Path) -> bool {
    let Ok(lock) = open_lock(dir) else {
        return false;
    };
    if !try_lock(&lock, false, LOCK_PATIENCE) {
        return false;
    }
    let stopped = read(dir).is_some_and(|b| signal(&b, dir));
    let _ = unlink(&filter_socket(dir));
    let _ = unlink(&record(dir));
    stopped
}

#[cfg(target_os = "linux")]
fn signal(b: &Broker, dir: &Path) -> bool {
    use rustix::process::{PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    if b.pid <= 1 || b.pid == std::process::id() {
        return false;
    }
    let Some(pid) = i32::try_from(b.pid).ok().and_then(Pid::from_raw) else {
        return false;
    };
    // The process is held first: the one checked is the one signalled, even if the pid is
    // reused in between.
    let Ok(fd) = pidfd_open(pid, PidfdFlags::empty()) else {
        return false;
    };
    is_broker(b.pid, dir) && holds(&fd, b.pid) && pidfd_send_signal(&fd, Signal::TERM).is_ok()
}

/// The pidfd `fd` holds a live process that `/proc` numbers `pid` (its `fdinfo` says so): the
/// `/proc` read above was of the process held.
#[cfg(target_os = "linux")]
fn holds(fd: &std::os::fd::OwnedFd, pid: u32) -> bool {
    use std::os::fd::AsRawFd;
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()));
    info.is_ok_and(|t| {
        t.lines()
            .any(|l| l.strip_prefix("Pid:").map(str::trim) == Some(&pid.to_string()))
    })
}

/// shortcut: no `/proc` to check the pid against, so nothing is signalled; the broker sees its
/// record gone within 30 s and ends. Upgrade if Clio's ssh agent runs on macOS.
#[cfg(not(target_os = "linux"))]
fn signal(_: &Broker, _: &Path) -> bool {
    false
}

/// Process `pid` is the broker of `dir`: a `clio…` program run as `… ssh serve <dir>`.
#[cfg(target_os = "linux")]
fn is_broker(pid: u32, dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    let line = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let args: Vec<&[u8]> = line.split(|c| *c == 0).collect();
    comm.starts_with("clio") && args.ends_with(&[b"ssh", b"serve", dir.as_os_str().as_bytes(), b""])
}

/// `ssh-add -H <known_hosts> -h <host>… <key>` on the raw agent; `pass`: through the askpass
/// relay (`program` run as `SSH_ASKPASS`, `SSH_ASKPASS_REQUIRE=force`, `ASKPASS_ENV` = a socket
/// in a private temp folder that answers once). Non-zero exit: `Err`. ssh-add reads askpass's
/// answer up to its first newline: a passphrase holding one cannot unlock its key.
pub fn add(
    b: &Broker,
    key: &Path,
    hosts: &[String],
    known_hosts: &Path,
    pass: Option<(&Path, &SecretValue)>,
) -> Result<(), String> {
    // Without a `-h` ssh-add would load the key for every host, and for signing.
    if hosts.is_empty() {
        return Err(format!("{}: no host to limit it to", key.display()));
    }
    // `-h` reads `user@host` as a limit on the user and `a>b` as a hop: only plain hosts.
    if let Some(h) = hosts.iter().find(|h| !super::hosts::valid_candidate(h)) {
        return Err(format!("{}: {h:?} is not a plain host", key.display()));
    }
    let mut c = ssh_add(b)?;
    c.arg("-H").arg(known_hosts);
    for h in hosts {
        c.arg("-h").arg(h);
    }
    c.arg("--").arg(key);
    match pass {
        None => run(c.env("SSH_ASKPASS_REQUIRE", "never")),
        Some((program, secret)) => relayed(&mut c, b, program, secret),
    }
}

/// Runs `c` with `ASKPASS_ENV` naming a relay that answers `secret` to its first caller only.
fn relayed(
    c: &mut clio_core::child::Command,
    b: &Broker,
    program: &Path,
    secret: &SecretValue,
) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    // Beside the agent's socket: Clio's own 0700 folder, and a short path. A folder left by a
    // crashed run with this pid is passed over, not reused.
    let folder = loop {
        let folder = b.agent.with_file_name(format!(
            "ask-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        match fs::DirBuilder::new().mode(0o700).create(&folder) {
            Ok(()) => break folder,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", folder.display())),
        }
    };
    let sock = folder.join("s");
    let r = UnixListener::bind(&sock)
        .map_err(|e| format!("{}: {e}", sock.display()))
        .and_then(|listener| {
            let done = AtomicBool::new(false);
            std::thread::scope(|s| {
                s.spawn(|| answer_once(listener, secret, &done));
                c.env("SSH_ASKPASS", program)
                    .env("SSH_ASKPASS_REQUIRE", "force")
                    .env(ASKPASS_ENV, &sock);
                let r = run(c);
                // Ends the relay's wait when nobody called it (a key with no passphrase).
                done.store(true, Ordering::SeqCst);
                r
            })
        });
    let _ = fs::remove_dir_all(&folder);
    r
}

/// How often the relay looks for its caller, or for the end of `ssh-add`.
const RELAY_TICK: Duration = Duration::from_millis(10);

fn answer_once(listener: UnixListener, secret: &SecretValue, done: &AtomicBool) {
    // Not blocking: the end of ssh-add (`done`) ends the wait with no wake-up that could fail.
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    let mut conn = loop {
        match listener.accept() {
            Ok((conn, _)) => break conn,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && !done.load(Ordering::SeqCst) => {
                std::thread::sleep(RELAY_TICK);
            }
            Err(_) => return,
        }
    };
    // Closed before the answer ends: ssh-add's next ask (after a wrong passphrase) finds
    // nobody, its askpass exits 1, and ssh-add ends.
    drop(listener);
    if !done.load(Ordering::SeqCst) && conn.set_nonblocking(false).is_ok() {
        let _ = conn.write_all(secret.expose().as_bytes());
    }
}

/// `ssh-add -d <public>` on the raw agent.
pub fn remove(b: &Broker, public: &Path) -> Result<(), String> {
    run(ssh_add(b)?.arg("-d").arg("--").arg(public))
}

/// `ssh-add -D` on the raw agent.
pub fn remove_all(b: &Broker) -> Result<(), String> {
    run(ssh_add(b)?.arg("-D"))
}

fn ssh_add(b: &Broker) -> Result<clio_core::child::Command, String> {
    let p = find_in_trusted("ssh-add").ok_or("ssh-add is not in the system folders")?;
    let mut c = clio_core::child::command(p);
    c.env_clear()
        .env("SSH_AUTH_SOCK", &b.agent)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    Ok(c)
}

/// How long one `ssh-add` or `ssh-keygen -y` may take: a key file swapped for a FIFO would hold
/// it for ever. Past it its process group is killed (`child::command` made it the leader).
pub(super) const KEY_DEADLINE: Duration = Duration::from_secs(10);

/// `c` run to its end within `KEY_DEADLINE`: its exit status and what it said on stderr.
fn finish(c: &mut clio_core::child::Command) -> Result<(std::process::ExitStatus, String), String> {
    let mut child = c
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let err = child.stderr.take();
    let (tx, rx) = mpsc::channel();
    // The end of its error output (it and what it started closed it) is the event waited for.
    std::thread::spawn(move || {
        let mut said = Vec::new();
        if let Some(mut e) = err {
            let _ = e.read_to_end(&mut said);
        }
        let _ = tx.send(said);
    });
    match rx.recv_timeout(KEY_DEADLINE) {
        Ok(said) => {
            let status = child.wait().map_err(|e| e.to_string())?;
            Ok((status, String::from_utf8_lossy(&said).trim().to_owned()))
        }
        Err(_) => {
            let _ = rustix::process::kill_process_group(
                Pid::from_child(&child),
                rustix::process::Signal::KILL,
            );
            let _ = child.wait();
            Err(format!("did not end within {} s", KEY_DEADLINE.as_secs()))
        }
    }
}

fn run(c: &mut clio_core::child::Command) -> Result<(), String> {
    match finish(c).map_err(|e| format!("ssh-add: {e}"))? {
        (status, _) if status.success() => Ok(()),
        (status, said) => Err(format!("ssh-add: {said} ({status})")),
    }
}

/// `ssh-keygen -y -P '' -f key` fails: also when `ssh-keygen` is missing, the key cannot be read
/// or it does not end within `KEY_DEADLINE`, which errs toward asking.
pub fn has_passphrase(key: &Path) -> bool {
    let Some(keygen) = find_in_trusted("ssh-keygen") else {
        return true;
    };
    !finish(
        clio_core::child::command(keygen)
            .args(["-y", "-P", "", "-f"])
            .arg(key)
            .env_clear()
            .stdout(Stdio::null()),
    )
    .is_ok_and(|(s, _)| s.success())
}

/// From `ssh -V`.
pub fn openssh_version() -> Option<(u32, u32)> {
    let out = clio_core::child::command(find_in_trusted("ssh")?)
        .arg("-V")
        .env_clear()
        .output()
        .ok()?;
    version(&String::from_utf8_lossy(&out.stderr))
}

fn version(text: &str) -> Option<(u32, u32)> {
    let v = text.split("OpenSSH_").nth(1)?;
    let mut n = v.split(|c: char| !c.is_ascii_digit());
    Some((n.next()?.parse().ok()?, n.next()?.parse().ok()?))
}

/// The askpass side: `Some(exit code)` when `ASKPASS_ENV` is set (prints what the relay gives,
/// 0; nothing given or no relay: 1). Both `clio` and `clio-toolhost` call it first in `main`.
pub fn askpass_main() -> Option<i32> {
    let sock = std::env::var_os(ASKPASS_ENV)?;
    let Ok(conn) = UnixStream::connect(sock) else {
        return Some(1);
    };
    let mut answer = String::new();
    let got = conn.take(MAX_ANSWER).read_to_string(&mut answer).is_ok() && !answer.is_empty();
    let mut out = io::stdout().lock();
    let code = if got && writeln!(out, "{answer}").and_then(|()| out.flush()).is_ok() {
        0
    } else {
        1
    };
    clio_vault::wipe(&mut answer);
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_is_read_from_ssh_v() {
        assert_eq!(
            version("OpenSSH_10.6p1, OpenSSL 3.6.5 29 Sep 2026\n"),
            Some((10, 6))
        );
        assert_eq!(
            version("OpenSSH_8.9p1 Ubuntu-3ubuntu0.10, OpenSSL 3.0.2"),
            Some((8, 9))
        );
        assert_eq!(version("ssh: unknown option"), None);
    }
}
