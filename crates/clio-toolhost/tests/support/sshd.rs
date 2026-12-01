//! The SSH lab: two throwaway `sshd` on 127.0.0.1, each under a bwrap of its own with the passwd
//! home replaced, and a person's temp home with throwaway keys. Nothing here reads or writes the
//! real `~/.ssh` or reaches the person's agent: `ssh` and `sshd` find `~` through the passwd
//! entry, not `$HOME`, so every client names its config, known_hosts and identity, and no
//! `ssh`/`sshd` here reads the system's config (under a user namespace root's files are not
//! root's, and OpenSSH refuses them).
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

use clio_node::find_in_trusted;
use clio_toolhost::ssh::{agent, hosts};
use clio_vault::SecretValue;

/// The file the replaced home holds at `~/.ssh/`, which only the lab's sshd side can see there.
pub const MARKER: &str = "clio-lab-home";
/// How long a server may take to say it listens or to end.
const SSHD_GUARD: std::time::Duration = std::time::Duration::from_secs(60);

pub struct Lab {
    pub root: PathBuf,
    /// The person's temp home (`.ssh` with `id_ed25519`, `work`, `userpp`, `config`,
    /// `known_hosts`).
    pub home: PathBuf,
    pub a: u16,
    pub b: u16,
    /// Clio's agent folder (`root/ssh`), not made yet.
    pub dir: PathBuf,
    /// `userpp`'s passphrase.
    pub pass: SecretValue,
    servers: Vec<Child>,
    _tmp: tempfile::TempDir,
}

/// The lab, or `None` after a `SKIPPED` line where it cannot run (a failure instead under
/// `CLIO_REQUIRE_JAIL`).
pub fn lab() -> Option<Lab> {
    let mut missing: Vec<&str> = ["ssh", "ssh-add", "ssh-agent", "ssh-keygen", "bwrap"]
        .into_iter()
        .filter(|n| find_in_trusted(n).is_none())
        .collect();
    if sshd().is_none() {
        missing.push("sshd");
    }
    let why = if !cfg!(target_os = "linux") {
        Some("not Linux".to_owned())
    } else if !missing.is_empty() {
        Some(format!("missing: {}", missing.join(", ")))
    } else {
        // The servers' own bwrap, run once with nothing in it.
        let probe = command(find_in_trusted("bwrap").unwrap())
            .args([
                "--unshare-pid",
                "--dev-bind",
                "/",
                "/",
                "--proc",
                "/proc",
                "--",
            ])
            .arg("true")
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        (!probe.status.success()).then(|| {
            format!(
                "bwrap does not run: {}",
                String::from_utf8_lossy(&probe.stderr).trim()
            )
        })
    };
    if let Some(why) = why {
        assert!(
            std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
            "CLIO_REQUIRE_JAIL is set and the SSH lab cannot run here: {why}"
        );
        eprintln!("SKIPPED (the SSH lab cannot run here, nothing was tested): {why}");
        return None;
    }

    let tmp = tempfile::Builder::new()
        .prefix("s")
        .rand_bytes(3)
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let root = tmp.path().to_owned();
    // Clio's sockets go under `root/ssh`: they must stay short.
    assert!(
        root.as_os_str().len() < 60,
        "{} is too long for the lab",
        root.display()
    );
    let (home, srv) = (root.join("home"), root.join("srv"));
    let ssh = home.join(".ssh");
    for d in [&ssh, &srv, &root.join("remote/.ssh")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(root.join("remote/.ssh").join(MARKER), "").unwrap();

    let pass = "lab passphrase, throwaway";
    keygen(&ssh.join("id_ed25519"), "");
    keygen(&ssh.join("work"), "");
    keygen(&ssh.join("userpp"), pass);
    for s in ['a', 'b'] {
        keygen(&srv.join(format!("host_{s}")), "");
        std::fs::write(srv.join(format!("authorized_keys_{s}")), "").unwrap();
    }
    let host_key = |s: char| {
        let text = std::fs::read_to_string(srv.join(format!("host_{s}.pub"))).unwrap();
        text.split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ")
    };
    std::fs::write(
        ssh.join("known_hosts"),
        format!("permitted.example {}\n", host_key('a')),
    )
    .unwrap();
    // The client trusts `other` through a file of its own, as a system's known_hosts would:
    // the person's own known_hosts (what Clio's limits come from) does not list it.
    std::fs::write(
        srv.join("known_hosts_other"),
        format!("other.example {}\n", host_key('b')),
    )
    .unwrap();
    let git = command("git")
        .args(["init", "-q", "--bare"])
        .arg(srv.join("repo.git"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap();
    assert!(git.success());

    let mut lab = Lab {
        dir: root.join("ssh"),
        root,
        home,
        a: 0,
        b: 0,
        pass: SecretValue::new(pass.to_owned()),
        servers: Vec::new(),
        _tmp: tmp,
    };
    for s in ['a', 'b'] {
        let (child, port) = lab.server(s);
        lab.servers.push(child);
        match s {
            'a' => lab.a = port,
            _ => lab.b = port,
        }
    }
    std::fs::write(
        ssh.join("config"),
        format!(
            "Host permitted\n  HostName 127.0.0.1\n  Port {}\n  HostKeyAlias permitted.example\n\n\
             Host other\n  HostName 127.0.0.1\n  Port {}\n  HostKeyAlias other.example\n  \
             GlobalKnownHostsFile {}\n",
            lab.a,
            lab.b,
            srv.join("known_hosts_other").display()
        ),
    )
    .unwrap();
    Some(lab)
}

/// A program the lab starts: never with the person's agent in its environment.
fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(program);
    c.env_remove("SSH_AUTH_SOCK").stdin(Stdio::null());
    c
}

fn sshd() -> Option<PathBuf> {
    ["/usr/sbin/sshd", "/usr/bin/sshd"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
}

/// A throwaway ed25519 key at `path` (and `path.pub`).
pub fn keygen(path: &Path, pass: &str) {
    let out = command(find_in_trusted("ssh-keygen").unwrap())
        .args(["-q", "-t", "ed25519", "-C", "lab", "-N", pass, "-f"])
        .arg(path)
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// `path`'s public half.
pub fn public(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".pub");
    PathBuf::from(p)
}

impl Lab {
    /// Lets the public keys `pubs` in at server `a` or `b` (instead of any before).
    pub fn authorize(&self, server: char, pubs: &[&Path]) {
        let keys: String = pubs
            .iter()
            .map(|p| std::fs::read_to_string(p).unwrap())
            .collect();
        std::fs::write(
            self.root.join(format!("srv/authorized_keys_{server}")),
            keys,
        )
        .unwrap();
    }

    /// `ssh -F <home>/.ssh/config -o UserKnownHostsFile=<home>/.ssh/known_hosts -o BatchMode=yes`,
    /// with no agent and no default identity (those would be the real `~/.ssh`'s).
    pub fn ssh(&self) -> Command {
        self.ssh_with(&[])
    }

    /// `ssh()` with `first` before its own options: ssh keeps the first value it is given.
    pub fn ssh_with(&self, first: &[&str]) -> Command {
        self.ssh_using(&self.home.join(".ssh/config"), first)
    }

    /// `ssh_with` reading `config` instead of the person's: one with no `IdentityFile ~/…`, which
    /// this client would read in the real home.
    pub fn ssh_using(&self, config: &Path, first: &[&str]) -> Command {
        let mut c = command(find_in_trusted("ssh").unwrap());
        c.args(first)
            .arg("-F")
            .arg(config)
            .arg(format!(
                "-oUserKnownHostsFile={}",
                self.home.join(".ssh/known_hosts").display()
            ))
            .arg("-oBatchMode=yes")
            .arg(format!(
                "-oIdentityFile={}",
                self.root.join("none").display()
            ))
            .stdin(Stdio::null());
        c
    }

    /// Server `s` listening, on a port nobody held a moment ago: a port taken in between is
    /// sshd saying so, and another one is tried.
    fn server(&self, s: char) -> (Child, u16) {
        let home = hosts::passwd_ssh_dir()
            .and_then(|d| d.parent().map(Path::to_path_buf))
            .unwrap();
        assert!(
            home.is_absolute() && home != Path::new("/"),
            "{}",
            home.display()
        );
        let srv = self.root.join("srv");
        for _ in 0..10 {
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            let conf = srv.join(format!("sshd_{s}.conf"));
            // From OpenSSH 9.8 sshd refuses for a while a source whose logins failed (the tests'
            // refusals all come from 127.0.0.1): the lab's servers count none.
            let penalties = if agent::openssh_version() >= Some((9, 8)) {
                "PerSourcePenalties no\n"
            } else {
                ""
            };
            std::fs::write(
                &conf,
                format!(
                    "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nPidFile none\n\
                     UsePAM no\nStrictModes no\nPermitUserRC no\nAuthorizedKeysFile {}\n\
                     PasswordAuthentication no\nKbdInteractiveAuthentication no\n\
                     PubkeyAuthentication yes\nSubsystem sftp internal-sftp\n{penalties}",
                    srv.join(format!("host_{s}")).display(),
                    srv.join(format!("authorized_keys_{s}")).display(),
                ),
            )
            .unwrap();
            // sshd's `~` (the passwd home) is the lab's `remote`; the lab itself, which may live
            // under the real home, is shown again at its own path.
            let mut child = command(find_in_trusted("bwrap").unwrap())
                .args(["--die-with-parent", "--unshare-pid", "--dev-bind", "/", "/"])
                .args(["--proc", "/proc", "--bind"])
                .arg(self.root.join("remote"))
                .arg(&home)
                .arg("--bind")
                .args([&self.root, &self.root])
                .arg("--")
                .arg(sshd().unwrap())
                .args(["-D", "-e", "-f"])
                .arg(&conf)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let err = child.stderr.take().unwrap();
            let log = srv.join(format!("sshd_{s}.log"));
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut log = std::fs::File::create(log).unwrap();
                let mut said = String::new();
                let mut tx = Some(tx);
                for l in BufReader::new(err).lines().map_while(Result::ok) {
                    let _ = writeln!(log, "{l}");
                    said.push_str(&l);
                    said.push('\n');
                    if l.contains("Server listening on") {
                        tx.take().map(|t| t.send(Ok(())));
                    }
                }
                tx.take().map(|t| t.send(Err(said)));
            });
            // Only a guard against an sshd that neither listens nor ends; nothing waits for it.
            let said = rx.recv_timeout(SSHD_GUARD).unwrap_or_else(|_| {
                panic!("sshd {s} neither said `Server listening` nor ended in {SSHD_GUARD:?}")
            });
            match said {
                Ok(()) => {
                    // What sshd and its sessions inherit holds no way to the person's agent.
                    let env = std::fs::read(format!("/proc/{}/environ", child.id())).unwrap();
                    assert!(
                        !env.split(|c| *c == 0)
                            .any(|v| v.starts_with(b"SSH_AUTH_SOCK=")),
                        "sshd {s} was given SSH_AUTH_SOCK"
                    );
                    return (child, port);
                }
                Err(said) if said.contains("Address already in use") => {
                    let _ = child.wait();
                }
                Err(said) => {
                    let _ = child.wait();
                    panic!("sshd {s} did not start: {said}");
                }
            }
        }
        panic!("sshd {s}: no free port in 10 tries");
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        agent::stop(&self.dir);
        for c in &mut self.servers {
            // Ours, not reaped yet: bwrap, whose sshd dies with it.
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
