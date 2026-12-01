//! Clio's own ssh-agent with the broker in front (S-75), against the lab: two throwaway `sshd` on
//! loopback and a temp home with throwaway keys. Where the lab cannot run the tests say `SKIPPED`
//! (`CLIO_REQUIRE_JAIL=1` makes that a failure).
#![allow(clippy::unwrap_used)]
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

#[path = "support/sshd.rs"]
mod sshd;

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use clio_node::find_in_trusted;
use clio_toolhost::ssh::agent::{self, Broker};
use clio_toolhost::ssh::filter;
use clio_vault::SecretValue;
use sshd::{Lab, keygen, lab, public};

const TOOLHOST: &str = env!("CARGO_BIN_EXE_clio-toolhost");
/// How long a stopped broker may take to end: a signal ends it at once, and this is under its own
/// 30 s check (which ends a broker whose record is gone even unsignalled) and the filter's idle
/// limit, so an end within it is the signal's doing. Nothing waits for it to pass.
const GUARD: Duration = Duration::from_secs(20);

fn serve(dir: &Path) -> Vec<OsString> {
    vec![TOOLHOST.into(), "ssh".into(), "serve".into(), dir.into()]
}

fn start(lab: &Lab) -> Broker {
    agent::start(&lab.dir, &serve(&lab.dir)).unwrap()
}

/// `agent::add` through the askpass relay (`TOOLHOST` answering `pass`), failing instead of hanging
/// when it does not return: a broken relay makes ssh-add ask forever.
fn add_relayed(b: &Broker, key: &Path, known_hosts: &Path, pass: &str) -> Result<(), String> {
    /// Only a guard; the add takes well under a second.
    const ADD_GUARD: Duration = Duration::from_secs(60);
    let (b, key, known_hosts) = (b.clone(), key.to_owned(), known_hosts.to_owned());
    let pass = SecretValue::new(pass.to_owned());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let r = agent::add(
            &b,
            &key,
            &permitted(),
            &known_hosts,
            Some((Path::new(TOOLHOST), &pass)),
        );
        let _ = tx.send(r);
    });
    rx.recv_timeout(ADD_GUARD)
        .unwrap_or_else(|_| panic!("agent::add did not return in {ADD_GUARD:?}"))
}

fn key(lab: &Lab, name: &str) -> PathBuf {
    lab.home.join(".ssh").join(name)
}

fn known_hosts(lab: &Lab) -> PathBuf {
    lab.home.join(".ssh/known_hosts")
}

fn permitted() -> Vec<String> {
    vec!["permitted.example".to_owned()]
}

/// `program args` with only `SSH_AUTH_SOCK=sock` (and `more`) in its environment.
fn on(sock: &Path, program: &str, args: &[&str], more: &[(&str, &Path)]) -> Output {
    let mut c = Command::new(find_in_trusted(program).unwrap());
    c.args(args)
        .env_clear()
        .env("SSH_AUTH_SOCK", sock)
        .stdin(Stdio::null());
    for (k, v) in more {
        c.env(k, v);
    }
    c.output().unwrap()
}

/// The keys the raw agent holds, one line each (none: no line).
fn held(b: &Broker) -> Vec<String> {
    let out = on(&b.agent, "ssh-add", &["-l"], &[]);
    // 1: no keys; 2: no agent.
    match out.status.code() {
        Some(0) => {}
        Some(1) => return Vec::new(),
        _ => panic!("{}", text(&out)),
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

// S-75
#[test]
fn the_lab_logs_in_with_a_throwaway_key() {
    let Some(lab) = lab() else { return };
    let key = key(&lab, "id_ed25519");
    lab.authorize('a', &[&public(&key)]);
    let out = lab
        .ssh()
        .arg("-i")
        .arg(&key)
        .args([
            "permitted",
            &format!(
                "echo LAB-OK; if test -f ~/.ssh/{}; then echo HOME-REPLACED; fi",
                sshd::MARKER
            ),
        ])
        .output()
        .unwrap();
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("LAB-OK"), "{said}");
    // sshd's `~` is the lab's: the real `~/.ssh` is not where it looks.
    assert!(said.contains("HOME-REPLACED"), "{said}");
    // An OpenSSH with destination limits, or nothing else here means anything.
    assert!(agent::openssh_version() >= Some(agent::MIN_OPENSSH));
}

// S-75
#[test]
fn a_key_added_for_one_host_logs_in_there_and_nowhere_else() {
    let Some(lab) = lab() else { return };
    let key = key(&lab, "id_ed25519");
    lab.authorize('a', &[&public(&key)]);
    lab.authorize('b', &[&public(&key)]);
    let b = start(&lab);
    agent::add(&b, &key, &permitted(), &known_hosts(&lab), None).unwrap();
    let filter_sock = agent::filter_socket(&lab.dir);

    let t = Instant::now();
    let out = lab
        .ssh()
        .env("SSH_AUTH_SOCK", &filter_sock)
        .args(["permitted", "echo AUTH-OK"])
        .output()
        .unwrap();
    // ssh holds its agent connection during authentication only: at most this long.
    eprintln!(
        "a login through the filter took {:?}; the filter closes a client silent for {:?}",
        t.elapsed(),
        filter::CLIENT_IDLE
    );
    assert!(text(&out).contains("AUTH-OK"), "{}", text(&out));

    let checks_off = [
        "-oStrictHostKeyChecking=no",
        "-oUserKnownHostsFile=/dev/null",
        "-oHostKeyAlias=permitted.example",
    ];
    for first in [&[][..], &checks_off[..]] {
        let out = lab
            .ssh_with(first)
            .env("SSH_AUTH_SOCK", &filter_sock)
            .args(["other", "echo AUTH-OK"])
            .output()
            .unwrap();
        let said = text(&out);
        assert!(!out.status.success(), "{first:?}: {said}");
        assert!(!said.contains("AUTH-OK"), "{first:?}: {said}");
        assert!(
            said.contains("Permission denied (publickey)"),
            "{first:?}: {said}"
        );
    }
}

// S-75
#[test]
fn delete_lock_and_add_through_the_filter_fail() {
    let Some(lab) = lab() else { return };
    let key = key(&lab, "id_ed25519");
    let b = start(&lab);
    agent::add(&b, &key, &permitted(), &known_hosts(&lab), None).unwrap();
    let filter_sock = agent::filter_socket(&lab.dir);
    let attacker = lab.root.join("attacker");
    keygen(&attacker, "");
    let askpass = lab.root.join("askpass.sh");
    std::fs::write(&askpass, "#!/bin/sh\necho lab-lock\n").unwrap();
    std::fs::set_permissions(&askpass, std::fs::Permissions::from_mode(0o755)).unwrap();
    let force = Path::new("force");

    let pub_key = public(&key);
    let attacker = attacker.to_str().unwrap();
    for (args, more) in [
        (vec!["-D"], vec![]),
        (vec!["-d", pub_key.to_str().unwrap()], vec![]),
        (
            vec!["-x"],
            vec![
                ("SSH_ASKPASS", askpass.as_path()),
                ("SSH_ASKPASS_REQUIRE", force),
            ],
        ),
        (vec![attacker], vec![]),
    ] {
        let out = on(&filter_sock, "ssh-add", &args, &more);
        assert!(!out.status.success(), "{args:?}: {}", text(&out));
    }
    assert_eq!(held(&b).len(), 1, "{:?}", held(&b));

    // What the filter refuses, Clio itself does on the agent's own socket.
    agent::remove(&b, &pub_key).unwrap();
    assert!(held(&b).is_empty(), "{:?}", held(&b));
    agent::add(&b, &key, &permitted(), &known_hosts(&lab), None).unwrap();
    agent::remove_all(&b).unwrap();
    assert!(held(&b).is_empty(), "{:?}", held(&b));
}

// S-75
#[test]
fn a_constrained_key_refuses_to_sign_anything_else() {
    let Some(lab) = lab() else { return };
    let key = key(&lab, "id_ed25519");
    let b = start(&lab);
    agent::add(&b, &key, &permitted(), &known_hosts(&lab), None).unwrap();
    let msg = lab.root.join("msg");
    std::fs::write(&msg, "a commit").unwrap();
    let pub_key = public(&key);
    let out = on(
        &agent::filter_socket(&lab.dir),
        "ssh-keygen",
        &[
            "-Y",
            "sign",
            "-n",
            "git",
            "-f",
            pub_key.to_str().unwrap(),
            msg.to_str().unwrap(),
        ],
        &[],
    );
    assert!(!out.status.success(), "{}", text(&out));
    assert!(
        text(&out).contains("agent refused operation"),
        "{}",
        text(&out)
    );
}

// S-75
#[test]
fn a_passphrase_key_is_added_once_through_askpass() {
    let Some(lab) = lab() else { return };
    let key = key(&lab, "userpp");
    assert!(agent::has_passphrase(&key));
    assert!(!agent::has_passphrase(&self::key(&lab, "id_ed25519")));
    lab.authorize('a', &[&public(&key)]);
    let b = start(&lab);
    // Relay folders a crashed run with this pid left behind are passed over.
    for n in 0..32 {
        std::fs::create_dir(lab.dir.join(format!("ask-{}-{n}", std::process::id()))).unwrap();
    }
    add_relayed(&b, &key, &known_hosts(&lab), lab.pass.expose()).unwrap();
    let out = lab
        .ssh()
        .env("SSH_AUTH_SOCK", agent::filter_socket(&lab.dir))
        .args(["permitted", "echo AUTH-OK"])
        .output()
        .unwrap();
    assert!(text(&out).contains("AUTH-OK"), "{}", text(&out));

    // A relay for a key that asks nothing is let go of: the add returns.
    add_relayed(
        &b,
        &self::key(&lab, "work"),
        &known_hosts(&lab),
        lab.pass.expose(),
    )
    .unwrap();
    assert_eq!(held(&b).len(), 2, "{:?}", held(&b));
}

// S-75
#[test]
fn a_wrong_passphrase_is_one_try_and_ssh_add_ends() {
    let Some(lab) = lab() else { return };
    let b = start(&lab);
    // ssh-add asks again after a wrong one for as long as askpass answers: returning at all is
    // the relay answering once.
    let r = add_relayed(
        &b,
        &key(&lab, "userpp"),
        &known_hosts(&lab),
        "not the passphrase",
    );
    assert!(r.is_err());
    assert!(held(&b).is_empty(), "{:?}", held(&b));
}

// S-75
#[test]
fn ssh_add_failing_is_an_error() {
    let Some(lab) = lab() else { return };
    let b = start(&lab);
    let key = key(&lab, "id_ed25519");
    let r = agent::add(
        &b,
        &key,
        &["nothere.example".to_owned()],
        &known_hosts(&lab),
        None,
    );
    assert!(r.is_err());
    // With no host at all, ssh-add would add the key with no limit: refused before it runs.
    assert!(agent::add(&b, &key, &[], &known_hosts(&lab), None).is_err());
    assert!(held(&b).is_empty(), "{:?}", held(&b));
}

// S-75
#[test]
fn two_starts_at_once_leave_one_broker() {
    let Some(lab) = lab() else { return };
    let (one, two) = std::thread::scope(|s| {
        let one = s.spawn(|| agent::start(&lab.dir, &serve(&lab.dir)));
        let two = s.spawn(|| agent::start(&lab.dir, &serve(&lab.dir)));
        (one.join().unwrap().unwrap(), two.join().unwrap().unwrap())
    });
    assert_eq!(one.pid, two.pid);
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&lab.dir), 0o700);
    assert_eq!(mode(&agent::filter_socket(&lab.dir)), 0o600);
}

// S-75
#[test]
fn a_stale_filter_socket_is_replaced() {
    let Some(lab) = lab() else { return };
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&lab.dir)
        .unwrap();
    drop(UnixListener::bind(agent::filter_socket(&lab.dir)).unwrap());
    let mut gone = Command::new("true").spawn().unwrap();
    let dead = gone.id();
    gone.wait().unwrap();
    let stale = Broker {
        pid: dead,
        start_ms: 0,
        agent: lab.dir.join("agent-0.sock"),
    };
    std::fs::write(
        lab.dir.join("broker.json"),
        serde_json::to_vec(&stale).unwrap(),
    )
    .unwrap();

    let b = start(&lab);
    assert_ne!(b.pid, dead);
    assert_eq!(agent::running(&lab.dir), Some(b));
}

// S-75
#[test]
fn stop_ends_the_broker_and_the_filter() {
    let Some(lab) = lab() else { return };
    start(&lab);
    let filter_sock = agent::filter_socket(&lab.dir);
    // A client the broker serves: it sees its end when the broker's process ends.
    let mut client = UnixStream::connect(&filter_sock).unwrap();
    client.set_read_timeout(Some(GUARD)).unwrap();
    client.write_all(&[0, 0, 0, 1, 11]).unwrap();
    let mut len = [0; 4];
    client.read_exact(&mut len).unwrap();
    let mut answer = vec![0; u32::from_be_bytes(len) as usize];
    client.read_exact(&mut answer).unwrap();

    // Right after the start: the broker's own check comes 30 s after its start, so GUARD (20 s)
    // catches a stop that sent nothing only while stop runs here, within about 10 s of it.
    assert!(agent::stop(&lab.dir));
    assert_eq!(agent::running(&lab.dir), None);
    assert!(UnixStream::connect(&filter_sock).is_err());
    // End of stream, not the guard running out (the filter's own idle limit is longer).
    assert!(GUARD < filter::CLIENT_IDLE);
    assert_eq!(client.read(&mut [0; 1]).unwrap(), 0);
}

// S-75
#[test]
fn stop_never_signals_the_broker_of_another_folder() {
    let Some(lab) = lab() else { return };
    // A `clio…` process that is a broker, but not this folder's (as a reused pid could be one of
    // the person's own Clio processes): only the command line tells them apart.
    let other = lab.root.join("ssh2");
    let theirs = agent::start(&other, &serve(&other)).unwrap();
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&lab.dir)
        .unwrap();
    std::fs::write(
        lab.dir.join("broker.json"),
        serde_json::to_vec(&theirs).unwrap(),
    )
    .unwrap();
    assert!(!agent::stop(&lab.dir));
    assert_eq!(agent::running(&other), Some(theirs));
    assert!(agent::stop(&other));
}

// S-75
#[test]
fn stop_never_signals_a_process_that_is_not_the_broker() {
    let dir = tempfile::Builder::new()
        .prefix("s")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    // A live process of ours that is not a broker, named by the record.
    let mut other = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let named = Broker {
        pid: other.id(),
        start_ms: 0,
        agent: dir.path().join("agent-0.sock"),
    };
    std::fs::write(
        dir.path().join("broker.json"),
        serde_json::to_vec(&named).unwrap(),
    )
    .unwrap();
    assert!(!agent::stop(dir.path()));
    assert!(!dir.path().join("broker.json").exists());
    // Its input closed, it ends on its own: a signal sent before would have ended it first.
    drop(other.stdin.take());
    let status = other.wait().unwrap();
    assert_eq!(status.signal(), None, "{status:?}");
    assert!(status.success(), "{status:?}");
}

// S-75
#[test]
fn a_socket_path_too_long_is_refused() {
    let dir = PathBuf::from(format!("/{}", "x".repeat(90)));
    let filter_sock = agent::filter_socket(&dir);
    assert!(filter_sock.as_os_str().len() >= 100);
    let e = agent::start(&dir, &serve(&dir)).unwrap_err();
    assert!(e.contains(&filter_sock.display().to_string()), "{e}");
}
