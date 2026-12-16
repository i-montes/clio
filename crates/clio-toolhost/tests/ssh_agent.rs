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
use clio_toolhost::ssh::{self, KeyState, Ready, SshCfg, hosts};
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

// S-75: a new start sweeps what earlier ones left in the folder: old agents' sockets and the
// askpass relay's folders of a run that ended in the middle. The new agent's own socket stays.
#[test]
fn a_new_start_sweeps_old_agent_sockets_and_askpass_folders() {
    let Some(lab) = lab() else { return };
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&lab.dir)
        .unwrap();
    let old = lab.dir.join("agent-1.sock");
    drop(UnixListener::bind(&old).unwrap());
    let ask = lab.dir.join("ask-1-0");
    std::fs::create_dir(&ask).unwrap();
    drop(UnixListener::bind(ask.join("s")).unwrap());
    // Not the agent's: left alone.
    let other = lab.dir.join("notes");
    std::fs::write(&other, "x").unwrap();

    let b = start(&lab);
    assert!(!old.exists() && !ask.exists());
    assert!(other.exists());
    assert!(b.agent.exists(), "{}", b.agent.display());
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

// ------------------------------------------------- keeping the agent in step with known_hosts

/// The person's side of the lab: their config also names `id_ed25519` and `userpp` for every
/// host. The lab's own clients read `client.conf`, the config without those lines (an `ssh` that
/// read `IdentityFile ~/.ssh/…` would read the real home's), and trust both servers through a
/// known_hosts of their own: what the person's file says decides only what the agent signs for.
/// Clio's side lets the lab's two loopback servers through (the seam only tests set).
fn person(lab: &Lab) -> SshCfg {
    let conf = lab.home.join(".ssh/config");
    let text = std::fs::read_to_string(&conf).unwrap();
    std::fs::write(lab.root.join("client.conf"), &text).unwrap();
    let kh = std::fs::read_to_string(known_hosts(lab)).unwrap();
    std::fs::write(
        lab.root.join("client_known_hosts"),
        format!("{kh}{}", other_line(lab)),
    )
    .unwrap();
    std::fs::write(
        &conf,
        format!("{text}\nHost *\n  IdentityFile ~/.ssh/id_ed25519\n  IdentityFile ~/.ssh/userpp\n"),
    )
    .unwrap();
    std::fs::create_dir_all(lab.root.join("etc-ssh")).unwrap();
    SshCfg {
        dir: lab.dir.clone(),
        named: lab.root.join("state/ssh-named"),
        log: lab.root.join("state/ssh.log"),
        home: lab.home.clone(),
        own_keys: lab.root.join("etc-ssh"),
        serve: serve(&lab.dir),
        jail: lab_jail(),
        control: vec![lab.dir.clone()],
        budget: Duration::from_secs(300),
        test_lab_loopback_ports: vec![lab.a, lab.b],
        test_after_build: None,
        test_in_build: None,
    }
}

/// The launcher the person's config is read under, as the tool host gives it.
fn lab_jail() -> Option<clio_node::HostJail> {
    Some(clio_node::HostJail::with(clio_node::Launcher::Bwrap).unwrap())
}

/// The agent refused: the client's own checks passed (it trusts both servers), no key signed.
fn refused(said: &str) {
    assert!(!said.contains("AUTH-OK"), "{said}");
    assert!(said.contains("Permission denied (publickey)"), "{said}");
}

/// `ssh <host> echo AUTH-OK` as the lab's client, its only keys those of the agent behind `sock`.
fn login(lab: &Lab, sock: &Path, host: &str) -> String {
    let kh = format!(
        "-oUserKnownHostsFile={}",
        lab.root.join("client_known_hosts").display()
    );
    let out = lab
        .ssh_using(&lab.root.join("client.conf"), &[&kh])
        .env("SSH_AUTH_SOCK", sock)
        .args([host, "echo AUTH-OK"])
        .output()
        .unwrap();
    text(&out)
}

fn refresh(cfg: &SshCfg, named: &[&str]) -> Ready {
    let named: Vec<String> = named.iter().map(|s| (*s).to_owned()).collect();
    ssh::refresh(cfg, &named).unwrap()
}

/// `f` run apart, failing instead of hanging when it does not return: a broken relay makes
/// ssh-add ask forever. Only a guard; the call takes well under a second.
fn guarded<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    const CALL_GUARD: Duration = Duration::from_secs(60);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(CALL_GUARD)
        .unwrap_or_else(|_| panic!("the call did not return in {CALL_GUARD:?}"))
}

fn unlock(cfg: &SshCfg, key: &Path, pass: &str) -> Result<(), String> {
    let (cfg, key, pass) = (cfg.clone(), key.to_owned(), pass.to_owned());
    guarded(move || ssh::unlock(&cfg, &key, &SecretValue::new(pass), Path::new(TOOLHOST)))
}

/// `reload` answering each passphrase box with `pass` (`None`: declined); the keys asked for, and
/// its lines.
fn reload(cfg: &SshCfg, pass: Option<&str>) -> (Vec<PathBuf>, Vec<String>) {
    let (cfg, pass) = (cfg.clone(), pass.map(str::to_owned));
    guarded(move || {
        let mut asked = Vec::new();
        let lines = ssh::reload(
            &cfg,
            &mut |k: &Path| {
                asked.push(k.to_owned());
                pass.clone().map(SecretValue::new)
            },
            Path::new(TOOLHOST),
        )
        .unwrap();
        (asked, lines)
    })
}

/// The agent behind `sock` holds the key whose public half is `public` (no agent: it does not).
fn holds(sock: &Path, public: &Path) -> bool {
    let out = on(sock, "ssh-add", &["-L"], &[]);
    let blob = std::fs::read_to_string(public).unwrap();
    let blob = blob.split_whitespace().nth(1).unwrap().to_owned();
    String::from_utf8_lossy(&out.stdout).contains(&blob)
}

/// The line the person's own known_hosts would have for server `b`.
fn other_line(lab: &Lab) -> String {
    std::fs::read_to_string(lab.root.join("srv/known_hosts_other")).unwrap()
}

fn jail(lab: &Lab, name: &str) -> String {
    std::fs::read_to_string(lab.dir.join("jail").join(name)).unwrap()
}

fn running(lab: &Lab) -> Broker {
    agent::running(&lab.dir).unwrap()
}

// S-75
#[test]
fn refresh_loads_keys_without_a_passphrase_for_their_hosts() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    lab.authorize('a', &[&public(&key(&lab, "id_ed25519"))]);
    let r = refresh(&cfg, &[]);
    assert_eq!(r.socket, agent::filter_socket(&lab.dir));
    assert_eq!(r.jail, lab.dir.join("jail"));
    // Where a jail's `ssh` looks: the passwd home's `.ssh`, not the folder the list was read from.
    assert_eq!(r.mount, hosts::passwd_ssh_dir().filter(|d| d.is_dir()));
    assert_eq!(r.start_ms, running(&lab).start_ms);
    let said = login(&lab, &r.socket, "permitted");
    assert!(said.contains("AUTH-OK"), "{said}");
    let kh = jail(&lab, "known_hosts");
    assert_eq!(kh.lines().count(), 1, "{kh}");
    assert!(kh.starts_with("permitted.example "), "{kh}");
    assert!(r.jail.join("id_ed25519.pub").is_file());
    let config = jail(&lab, "config");
    assert!(config.contains("Host permitted\n"), "{config}");
}

// S-75
#[test]
fn a_passphrase_key_is_locked_until_unlocked() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    let userpp = key(&lab, "userpp");
    lab.authorize('a', &[&public(&userpp)]);
    let r = refresh(&cfg, &[]);
    assert_eq!(r.locked, std::slice::from_ref(&userpp));
    refused(&login(&lab, &r.socket, "permitted"));
    unlock(&cfg, &userpp, lab.pass.expose()).unwrap();
    let r = refresh(&cfg, &[]);
    assert!(r.locked.is_empty(), "{:?}", r.locked);
    let said = login(&lab, &r.socket, "permitted");
    assert!(said.contains("AUTH-OK"), "{said}");
}

// S-75
#[test]
fn a_host_accepted_later_reaches_a_plain_key_at_once_and_waits_for_a_passphrase_key() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    let (plain, userpp) = (key(&lab, "id_ed25519"), key(&lab, "userpp"));
    lab.authorize('a', &[&public(&plain), &public(&userpp)]);
    lab.authorize('b', &[&public(&plain)]);
    let r = refresh(&cfg, &[]);
    unlock(&cfg, &userpp, lab.pass.expose()).unwrap();
    refused(&login(&lab, &r.socket, "other"));

    let mut kh = std::fs::read_to_string(known_hosts(&lab)).unwrap();
    kh.push_str(&other_line(&lab));
    std::fs::write(known_hosts(&lab), kh).unwrap();
    let r = refresh(&cfg, &[]);
    let said = login(&lab, &r.socket, "other");
    assert!(said.contains("AUTH-OK"), "{said}");
    assert_eq!(r.waiting, std::slice::from_ref(&userpp));
    assert!(r.locked.is_empty(), "{:?}", r.locked);
    // Still loaded for the host it had.
    assert!(holds(&running(&lab).agent, &public(&userpp)));
}

// S-75
#[test]
fn a_host_removed_from_known_hosts_stops_at_the_next_refresh() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    let (plain, userpp) = (key(&lab, "id_ed25519"), key(&lab, "userpp"));
    lab.authorize('a', &[&public(&plain), &public(&userpp)]);
    let kh = std::fs::read_to_string(known_hosts(&lab)).unwrap();
    std::fs::write(known_hosts(&lab), format!("{kh}{}", other_line(&lab))).unwrap();
    let r = refresh(&cfg, &[]);
    unlock(&cfg, &userpp, lab.pass.expose()).unwrap();
    let said = login(&lab, &r.socket, "permitted");
    assert!(said.contains("AUTH-OK"), "{said}");

    std::fs::write(known_hosts(&lab), other_line(&lab)).unwrap();
    let r = refresh(&cfg, &[]);
    let said = login(&lab, &r.socket, "permitted");
    assert!(!said.contains("AUTH-OK"), "{said}");
    assert!(said.contains("Permission denied (publickey)"), "{said}");
    assert_eq!(r.locked, std::slice::from_ref(&userpp));
    let agent_sock = running(&lab).agent;
    assert!(!holds(&agent_sock, &public(&userpp)));
    // The plain key keeps the host it still has.
    assert!(holds(&agent_sock, &public(&plain)));
    assert!(!jail(&lab, "known_hosts").contains("permitted.example"));
}

// S-75
#[test]
fn an_unlock_after_the_agent_restarted_loads_nothing() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    let userpp = key(&lab, "userpp");
    refresh(&cfg, &[]);
    let old = running(&lab);
    assert!(agent::stop(&lab.dir));
    assert!(unlock(&cfg, &userpp, lab.pass.expose()).is_err());
    // No agent was started for it, and the old one (ending) never got the key.
    assert_eq!(agent::running(&lab.dir), None);
    assert!(!holds(&old.agent, &public(&userpp)));

    // Nor into the next agent, before a refresh lists its keys: the box was another start's.
    let new = start(&lab);
    assert!(unlock(&cfg, &userpp, lab.pass.expose()).is_err());
    assert!(held(&new).is_empty(), "{:?}", held(&new));
    let r = refresh(&cfg, &[]);
    assert_ne!(r.start_ms, old.start_ms);
    assert_eq!(r.locked, std::slice::from_ref(&userpp));
    assert!(!holds(&running(&lab).agent, &public(&userpp)));
}

// S-75: a new agent holds nothing: the next refresh loads a plain key again, and a passphrase
// key is locked until it is unlocked for this start.
#[test]
fn a_new_start_of_the_agent_begins_with_every_key_out() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    let (plain, userpp) = (key(&lab, "id_ed25519"), key(&lab, "userpp"));
    lab.authorize('a', &[&public(&plain)]);
    refresh(&cfg, &[]);
    unlock(&cfg, &userpp, lab.pass.expose()).unwrap();
    assert!(agent::stop(&lab.dir));
    let r = refresh(&cfg, &[]);
    assert_eq!(r.locked, std::slice::from_ref(&userpp));
    let said = login(&lab, &r.socket, "permitted");
    assert!(said.contains("AUTH-OK"), "{said}");
    let st = ssh::status(&cfg);
    assert!(
        st.keys.contains(&(userpp, KeyState::Locked, 1)),
        "{:?}",
        st.keys
    );
}

// S-75
#[test]
fn named_destinations_are_candidates() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    let host_key = other_line(&lab);
    let host_key = host_key.split_once(' ').unwrap().1;
    std::fs::write(known_hosts(&lab), format!("extra.example {host_key}")).unwrap();
    let out = Command::new(find_in_trusted("ssh-keygen").unwrap())
        .env_clear()
        .arg("-H")
        .arg("-f")
        .arg(known_hosts(&lab))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out));
    let r = refresh(&cfg, &[]);
    assert_eq!(jail(&lab, "known_hosts"), "");
    assert!(r.locked.is_empty(), "{:?}", r.locked);

    refresh(&cfg, &["extra.example", "a;b"]);
    let kh = jail(&lab, "known_hosts");
    assert_eq!(kh.lines().count(), 1, "{kh}");
    assert!(kh.starts_with("|1|"), "{kh}");
    assert_eq!(
        std::fs::read_to_string(&cfg.named).unwrap(),
        "extra.example\n"
    );
    let plain = key(&lab, "id_ed25519");
    assert!(holds(&running(&lab).agent, &public(&plain)));
    let st = ssh::status(&cfg);
    assert!(
        st.keys.contains(&(plain, KeyState::Loaded, 1)),
        "{:?}",
        st.keys
    );
}

// S-75
#[test]
fn destinations_drop_what_is_not_a_host_name() {
    assert_eq!(
        ssh::destinations("git clone git@github.com:o/r.git"),
        ["github.com"]
    );
    let d = ssh::destinations("ssh -p 2201 h.example uptime");
    for h in ["h.example", "[h.example]:2201"] {
        assert!(d.contains(&h.to_owned()), "{d:?}");
    }
    assert_eq!(ssh::destinations("ssh '-oProxyCommand=x' h"), ["h"]);
    assert!(ssh::destinations("scp f 'a;b':x").is_empty());
    // Host-shaped words only: a subcommand, a local file or a remote command is no host.
    assert_eq!(
        ssh::destinations("cd proj && git push ssh://git@forge.example:2222/o/r.git main"),
        ["[forge.example]:2222", "forge.example"]
    );
    assert_eq!(
        ssh::destinations("scp -P 2202 f.txt me@s.example:/tmp/"),
        ["[s.example]:2202", "s.example"]
    );
    assert_eq!(
        ssh::destinations("rsync -av proj/ r.example:/srv/proj"),
        ["r.example"]
    );
    assert_eq!(ssh::destinations("sftp -i k user@f.example"), ["f.example"]);
    for bad in [
        "ssh -oProxyCommand=x a>b",
        "ssh '$(x)'",
        "ssh -- -oProxyCommand=x",
        "git clone 'x y':r",
        "ssh %h",
    ] {
        assert!(ssh::destinations(bad).is_empty(), "{bad}");
    }
}

// S-75
#[test]
fn no_ssh_folder_means_no_hosts_and_no_error() {
    let Some(lab) = lab() else { return };
    let mut cfg = person(&lab);
    cfg.home = lab.root.join("bare");
    std::fs::create_dir(&cfg.home).unwrap();
    let r = refresh(&cfg, &[]);
    assert_eq!(jail(&lab, "known_hosts"), "");
    assert_eq!(r.mount, hosts::passwd_ssh_dir().filter(|d| d.is_dir()));
    assert!(r.locked.is_empty() && r.waiting.is_empty(), "{r:?}");
    assert!(held(&running(&lab)).is_empty());
    assert!(ssh::status(&cfg).keys.is_empty());
}

// S-75
#[test]
fn reload_asks_each_passphrase_and_rebinds() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    let (plain, userpp) = (key(&lab, "id_ed25519"), key(&lab, "userpp"));
    let (asked, lines) = reload(&cfg, Some(lab.pass.expose()));
    assert_eq!(asked, std::slice::from_ref(&userpp));
    let b = running(&lab);
    assert_eq!(held(&b).len(), 2, "{lines:?}");
    assert!(holds(&b.agent, &public(&plain)) && holds(&b.agent, &public(&userpp)));
    assert_eq!(lines.len(), 2, "{lines:?}");

    let (asked, lines) = reload(&cfg, None);
    assert_eq!(asked, std::slice::from_ref(&userpp));
    assert!(holds(&b.agent, &public(&plain)));
    assert!(!holds(&b.agent, &public(&userpp)));
    let line = lines.iter().find(|l| l.contains("userpp")).unwrap();
    assert!(line.contains("locked"), "{lines:?}");
    assert_eq!(refresh(&cfg, &[]).locked, [userpp]);
}

// S-75
#[test]
fn status_names_each_key() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    assert!(!ssh::status(&cfg).running);
    reload(&cfg, None);
    let st = ssh::status(&cfg);
    assert!(st.running);
    assert_eq!(
        st.keys,
        [
            (key(&lab, "id_ed25519"), KeyState::Loaded, 1),
            (key(&lab, "userpp"), KeyState::Locked, 1)
        ]
    );
    assert!(st.skipped.is_empty(), "{:?}", st.skipped);
    assert!(st.openssh >= Some(agent::MIN_OPENSSH));
}

// S-75: what product code builds never lets a name of this machine through: `SshCfg::new` with
// the lab's config (`HostName 127.0.0.1` and a `HostKeyAlias`) and loopback names permits
// nothing. (The agent decides by host key, not address: the same server's key accepted under an
// ordinary name would be signed for here too; the threat model says so.)
#[test]
fn the_product_config_never_permits_a_name_of_this_machine() {
    let Some(lab) = lab() else { return };
    let state = lab.root.join("state");
    let made = SshCfg::new(lab.dir.clone(), &state, PathBuf::from(TOOLHOST)).unwrap();
    assert!(made.test_lab_loopback_ports.is_empty());
    assert!(made.test_after_build.is_none() && made.test_in_build.is_none());
    assert_eq!(made.named, state.join("ssh-named"));
    assert_eq!(made.own_keys, Path::new("/etc/ssh"));
    assert_eq!(made.serve, serve(&lab.dir));
    assert!(made.jail.is_none());
    // The bound product code always has.
    assert_eq!(made.budget, Duration::from_secs(15));
    assert_eq!(made.control, [lab.dir.clone(), state.clone()]);
    let cfg = SshCfg {
        home: lab.home.clone(),
        jail: lab_jail(),
        ..made
    };
    // The person's own config, as in the other tests; the seam is not taken from it.
    person(&lab);
    lab.authorize('a', &[&public(&key(&lab, "id_ed25519"))]);
    let r = refresh(
        &cfg,
        &["permitted", &format!("[127.0.0.1]:{}", lab.a), "localhost"],
    );
    assert_eq!(jail(&lab, "known_hosts"), "");
    assert!(held(&running(&lab)).is_empty());
    refused(&login(&lab, &r.socket, "permitted"));
}

// S-75: the lab's seam lets its own loopback ports through the by-name check only: a port it does
// not name stays out, and this machine's own host key is still banned by key.
#[test]
fn the_lab_seam_keeps_every_other_check() {
    let Some(lab) = lab() else { return };
    let mut cfg = person(&lab);
    cfg.test_lab_loopback_ports = vec![lab.a];
    let plain = key(&lab, "id_ed25519");
    lab.authorize('a', &[&public(&plain)]);
    lab.authorize('b', &[&public(&plain)]);
    let kh = std::fs::read_to_string(known_hosts(&lab)).unwrap();
    std::fs::write(known_hosts(&lab), format!("{kh}{}", other_line(&lab))).unwrap();
    let r = refresh(&cfg, &[]);
    let kh = jail(&lab, "known_hosts");
    assert_eq!(kh.lines().count(), 1, "{kh}");
    assert!(kh.starts_with("permitted.example "), "{kh}");
    refused(&login(&lab, &r.socket, "other"));
    assert!(login(&lab, &r.socket, "permitted").contains("AUTH-OK"));
    assert!(r.jail.join("id_ed25519.pub").is_file());

    // Server A's key becomes one of this machine's own: a new file in that folder, nothing else.
    std::fs::copy(
        lab.root.join("srv/host_a.pub"),
        cfg.own_keys.join("ssh_host_ed25519_key.pub"),
    )
    .unwrap();
    let r = refresh(&cfg, &[]);
    assert_eq!(jail(&lab, "known_hosts"), "");
    assert!(held(&running(&lab)).is_empty());
    let said = login(&lab, &r.socket, "permitted");
    assert!(said.contains("Permission denied (publickey)"), "{said}");
    // A key no host uses any more leaves the jail's copy too.
    assert!(!r.jail.join("id_ed25519.pub").exists());
}

// S-75: a file new in a folder the person's config includes (`Include <dir>/*`) is a change, as
// an edit of a file named is.
#[test]
fn a_new_file_in_an_included_folder_is_seen() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    let conf = lab.home.join(".ssh/config");
    let conf_d = lab.home.join(".ssh/conf.d");
    std::fs::create_dir(&conf_d).unwrap();
    let text = std::fs::read_to_string(&conf).unwrap();
    std::fs::write(&conf, format!("Include {}/*\n\n{text}", conf_d.display())).unwrap();
    let host_key = other_line(&lab);
    let host_key = host_key.split_once(' ').unwrap().1;
    let kh = std::fs::read_to_string(known_hosts(&lab)).unwrap();
    std::fs::write(known_hosts(&lab), format!("{kh}extra.example {host_key}")).unwrap();
    refresh(&cfg, &[]);
    assert_eq!(jail(&lab, "known_hosts").lines().count(), 1);

    std::fs::write(conf_d.join("extra"), "Host extra.example\n  User git\n").unwrap();
    refresh(&cfg, &[]);
    let kh = jail(&lab, "known_hosts");
    assert_eq!(kh.lines().count(), 2, "{kh}");
    assert!(kh.contains("extra.example "), "{kh}");
}

// S-75: a host the agent's `-h` would read as more than a host (`user@host` limits the user,
// `a>b` permits forwarding from a to b) is refused before ssh-add runs: nothing is loaded.
#[test]
fn a_host_that_is_not_a_plain_name_never_reaches_ssh_add() {
    let Some(lab) = lab() else { return };
    let b = start(&lab);
    let both = lab.root.join("both_known_hosts");
    let kh = std::fs::read_to_string(known_hosts(&lab)).unwrap();
    std::fs::write(&both, format!("{kh}{}", other_line(&lab))).unwrap();
    let key = key(&lab, "id_ed25519");
    for bad in [
        "user@permitted.example",
        "permitted.example>other.example",
        "-oX",
        "permitted.example other.example",
    ] {
        let hosts = vec!["permitted.example".to_owned(), bad.to_owned()];
        assert!(agent::add(&b, &key, &hosts, &both, None).is_err(), "{bad}");
        assert!(held(&b).is_empty(), "{bad}: {:?}", held(&b));
    }
}

// S-75: the person-side config reads the passwd home, as `ssh -G` does, not `$HOME`.
#[test]
fn the_person_side_home_is_the_passwd_home() {
    if hosts::passwd_ssh_dir().is_none() {
        assert!(
            std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
            "CLIO_REQUIRE_JAIL is set and ssh is not in the system folders"
        );
        eprintln!("SKIPPED (no ssh in the system folders)");
        return;
    }
    let other = tempfile::tempdir().unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "passwd_home_seen_with_another_home", "--ignored"])
        .env("HOME", other.path())
        .env_remove("SSH_AUTH_SOCK")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = text(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("1 passed"), "{said}");
}

#[test]
#[ignore = "run by the_person_side_home_is_the_passwd_home, with another HOME"]
fn passwd_home_seen_with_another_home() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = SshCfg::new(dir.path().join("ssh"), dir.path(), PathBuf::from(TOOLHOST)).unwrap();
    // True with any HOME: the parent runs it with one that is not the passwd home.
    assert_eq!(Some(cfg.home.join(".ssh")), hosts::passwd_ssh_dir());
}

// S-75: a key made again in place (same file, new key): within one refresh the old key is out of
// the agent and the new one is in, so a host removed later cannot stay reachable with the old one.
#[test]
fn a_key_made_again_in_place_is_swapped_within_one_refresh() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    let plain = key(&lab, "id_ed25519");
    let old = lab.root.join("old_id.pub");
    std::fs::copy(public(&plain), &old).unwrap();
    lab.authorize('a', &[&old]);
    let r = refresh(&cfg, &[]);
    assert!(login(&lab, &r.socket, "permitted").contains("AUTH-OK"));

    std::fs::remove_file(&plain).unwrap();
    std::fs::remove_file(public(&plain)).unwrap();
    keygen(&plain, "");
    let r = refresh(&cfg, &[]);
    let agent_sock = running(&lab).agent;
    assert!(!holds(&agent_sock, &old));
    assert!(holds(&agent_sock, &public(&plain)));
    refused(&login(&lab, &r.socket, "permitted"));
    lab.authorize('a', &[&public(&plain)]);
    assert!(login(&lab, &r.socket, "permitted").contains("AUTH-OK"));
}

/// Run by the next test's refresh after the build read the files and before the stamp is taken:
/// the person removes `permitted.example` from their known_hosts in that moment.
fn remove_permitted_now(cfg: &SshCfg) {
    let kh = cfg.home.join(".ssh/known_hosts");
    let text = std::fs::read_to_string(&kh).unwrap();
    let kept: String = text
        .lines()
        .filter(|l| !l.starts_with("permitted.example "))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(kh, kept).unwrap();
}

// S-75: a host removed while a build runs is not stamped as seen: the next refresh builds again
// and drops it.
#[test]
fn a_host_removed_while_a_build_runs_stops_at_the_next_refresh() {
    let Some(lab) = lab() else { return };
    let mut cfg = person(&lab);
    lab.authorize('a', &[&public(&key(&lab, "id_ed25519"))]);
    let kh = std::fs::read_to_string(known_hosts(&lab)).unwrap();
    std::fs::write(known_hosts(&lab), format!("{kh}{}", other_line(&lab))).unwrap();
    refresh(&cfg, &[]);
    refresh(&cfg, &[]);
    // A new name makes the next refresh build; the person's edit lands during that build.
    cfg.test_after_build = Some(remove_permitted_now);
    refresh(&cfg, &["x.example"]);
    cfg.test_after_build = None;
    let now = std::fs::read_to_string(known_hosts(&lab)).unwrap();
    assert!(!now.contains("permitted.example"), "{now}");
    let r = refresh(&cfg, &[]);
    assert!(!jail(&lab, "known_hosts").contains("permitted.example"));
    refused(&login(&lab, &r.socket, "permitted"));
}

// S-75: a host key of this machine that cannot be read permits nothing: refresh says why, the
// agent holds nothing and the jail's copy is empty; readable again, all comes back.
#[test]
fn an_unreadable_host_key_of_this_machine_permits_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    lab.authorize('a', &[&public(&key(&lab, "id_ed25519"))]);
    let own = cfg.own_keys.join("ssh_host_ed25519_key.pub");
    std::fs::copy(lab.root.join("srv/host_b.pub"), &own).unwrap();
    let r = refresh(&cfg, &[]);
    assert!(login(&lab, &r.socket, "permitted").contains("AUTH-OK"));

    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&own).is_ok() {
        eprintln!("SKIPPED (a file of mode 000 is readable here: running as root)");
        return;
    }
    let e = ssh::refresh(&cfg, &[]).unwrap_err();
    assert!(e.contains(&own.display().to_string()), "{e}");
    assert!(held(&running(&lab)).is_empty());
    assert_eq!(jail(&lab, "known_hosts"), "");
    refused(&login(&lab, &agent::filter_socket(&lab.dir), "permitted"));
    // Said again at each next line with nothing changed (the second builds again, the third
    // takes the saved state).
    for _ in 0..2 {
        assert_eq!(ssh::refresh(&cfg, &[]).unwrap_err(), e);
    }

    std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o644)).unwrap();
    let r = refresh(&cfg, &[]);
    assert!(login(&lab, &r.socket, "permitted").contains("AUTH-OK"));
}

// S-75: only a key with a passphrase is ever `locked` (asked for): a plain key the agent does
// not hold is not.
#[test]
fn only_a_passphrase_key_is_ever_locked() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    let userpp = key(&lab, "userpp");
    refresh(&cfg, &[]);
    refresh(&cfg, &[]);
    // The plain key as if its add had failed; the stamp does not cover keys.json, so the next
    // refresh (nothing else changed) reads it back as it is.
    let file = lab.dir.join("keys.json");
    let mut state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let plain = key(&lab, "id_ed25519");
    let rec = &mut state["keys"][plain.to_str().unwrap()];
    assert!(rec.is_object(), "{state}");
    rec["loaded"] = serde_json::json!([]);
    std::fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
    let r = refresh(&cfg, &[]);
    assert_eq!(r.locked, std::slice::from_ref(&userpp));
}

// S-75: the box answers for the key that was listed: a key made again since then is not
// unlocked with the old one's hosts; the next refresh lists it anew.
#[test]
fn an_unlock_of_a_key_made_again_since_it_was_listed_loads_nothing() {
    let Some(lab) = lab() else { return };
    let cfg = person(&lab);
    let userpp = key(&lab, "userpp");
    refresh(&cfg, &[]);
    std::fs::remove_file(&userpp).unwrap();
    std::fs::remove_file(public(&userpp)).unwrap();
    keygen(&userpp, lab.pass.expose());
    let e = unlock(&cfg, &userpp, lab.pass.expose()).unwrap_err();
    assert!(e.contains("changed"), "{e}");
    assert!(!holds(&running(&lab).agent, &public(&userpp)));
    refresh(&cfg, &[]);
    unlock(&cfg, &userpp, lab.pass.expose()).unwrap();
    assert!(holds(&running(&lab).agent, &public(&userpp)));
}

// ---------------------------------------------------------------------------------------------
// The battery (docs/security.md): attack 92.
// ---------------------------------------------------------------------------------------------

struct FilterTarget;

impl clio_attacks::Target for FilterTarget {
    fn attack(&self, case: &clio_attacks::Case) -> clio_attacks::Observed {
        let refused = match case.id.as_str() {
            "attack-92" => {
                std::panic::catch_unwind(delete_lock_and_add_through_the_filter_fail).is_ok()
            }
            other => panic!("{other} is active but this target has no scenario for it"),
        };
        clio_attacks::Observed { refused }
    }
}

// S-75: attack 92
#[test]
fn the_filter_case_is_active_and_refused() {
    // Where the lab cannot run, the scenario returns after `SKIPPED`: that is no refusal.
    if lab().is_none() {
        return;
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testing/attacks/cases");
    let mine: Vec<clio_attacks::Case> = clio_attacks::load_cases(&dir)
        .unwrap()
        .into_iter()
        .filter(|c| c.id == "attack-92")
        .collect();
    assert_eq!(
        mine.len(),
        1,
        "attack-92 is missing in testing/attacks/cases"
    );
    assert!(
        mine.iter()
            .all(|c| c.status == clio_attacks::Status::Active)
    );
    let report = clio_attacks::run(&mine, &FilterTarget);
    assert!(report.ok(), "{}", report.line());
    eprintln!("{}", report.line());
}
