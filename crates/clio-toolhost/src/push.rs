//! Where a `git push` that names no branch goes (S-81): the branch it is on and the remote's main
//! one, asked to git when the tool host decides, never read from the words. The repository may be
//! someone else's content, so git is only asked for what runs nothing of its configuration (no
//! hook, fsmonitor, alias, pager, transport or object fetched), and any doubt is a no: a git that
//! fails or takes longer than `WITHIN`, a detached `HEAD`, a remote whose main branch this clone
//! does not know, a setting that makes a plain push send anything but this branch to its own name.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

const WITHIN: Duration = Duration::from_secs(2);
/// The most of an answer of git's that is read: a longer one is no answer.
const MAX_ANSWER: u64 = 1 << 20;

/// A push run in `dir` with no branch on its line, to `remote` when the line names one, goes to a
/// work branch: neither `main`, `master` nor the remote's main one.
pub(crate) fn to_work_branch(home: &Path, dir: &Path, remote: Option<&str>) -> bool {
    home.is_absolute()
        && dir.is_absolute()
        && branches(home, dir, remote)
            .is_some_and(|(to, main)| to != main && !matches!(to.as_str(), "main" | "master"))
}

/// The branch such a push goes to, and the remote's main one.
fn branches(home: &Path, dir: &Path, remote: Option<&str>) -> Option<(String, String)> {
    let until = Instant::now() + WITHIN;
    let git = |args: &[&str]| ask(home, dir, args, until);
    let head = git(&["symbolic-ref", "-q", "HEAD"])?;
    let branch = head.trim_end().strip_prefix("refs/heads/")?;
    let listed = git(&["config", "--list", "-z"])?;
    // A key alone (no `=`) is a true one.
    let set: Vec<(&str, &str)> = listed
        .split('\0')
        .map(|e| e.split_once('\n').unwrap_or((e, "true")))
        .collect();
    let last = |k: &str| set.iter().rev().find(|(n, _)| *n == k).map(|(_, v)| *v);
    let remote = remote
        .or_else(|| last(&format!("branch.{branch}.pushremote")))
        .or_else(|| last("remote.pushdefault"))
        .or_else(|| last(&format!("branch.{branch}.remote")))
        .unwrap_or("origin");
    // A remote's name, never an address: only a name has a main branch this clone knows.
    last(&format!("remote.{remote}.url"))?;
    // `simple` and `current` send the branch to its own name (or git refuses); `matching` and
    // `upstream` may send another, or to another.
    if !matches!(
        last("push.default").unwrap_or("simple"),
        "simple" | "current"
    ) {
        return None;
    }
    // Other branches, tags or submodules sent along, or words to the server.
    let (refs, mirror) = (
        format!("remote.{remote}.push"),
        format!("remote.{remote}.mirror"),
    );
    let more = [
        "push.followtags",
        "push.recursesubmodules",
        "submodule.recurse",
        "push.pushoption",
        refs.as_str(),
        mirror.as_str(),
    ];
    let off = |v: &str| matches!(v.to_lowercase().as_str(), "false" | "no" | "off" | "0");
    if set.iter().any(|(k, v)| more.contains(k) && !off(v)) {
        return None;
    }
    let main = git(&["symbolic-ref", "-q", &format!("refs/remotes/{remote}/HEAD")])?;
    let main = main
        .trim_end()
        .strip_prefix(&format!("refs/remotes/{remote}/"))?;
    Some((branch.to_owned(), main.to_owned()))
}

/// What the system's git answers to `args` in `dir` before `until`, with nothing of Clio's
/// environment; `None` if it fails, is late or says too much.
fn ask(home: &Path, dir: &Path, args: &[&str], until: Instant) -> Option<String> {
    let git = crate::walls::SYSTEM_PATH
        .iter()
        .map(|d| PathBuf::from(d).join("git"))
        .find(|g| g.is_file())?;
    let mut child = clio_core::child::command(git)
        .env_clear()
        .env("HOME", home)
        .env("PATH", crate::walls::SYSTEM_PATH.join(":"))
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["--no-pager", "-c", "core.fsmonitor=false"])
        .args(["-c", "core.hooksPath=/dev/null"])
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut said = String::new();
        let read = out.take(MAX_ANSWER).read_to_string(&mut said);
        let _ = tx.send(read.is_ok().then_some(said));
    });
    let said = rx
        .recv_timeout(until.saturating_duration_since(Instant::now()))
        .ok()
        .flatten()
        .filter(|s| (s.len() as u64) < MAX_ANSWER);
    if said.is_none() {
        let _ = child.kill();
    }
    let ended = child.wait().ok()?;
    said.filter(|_| ended.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clone of a remote whose main branch is `main`, in a home of its own, on `feat/x`.
    fn clone(main: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().canonicalize().unwrap();
        let repo = home.join("repo");
        run(&home, &["init", "-q", "--bare", "-b", main, "origin.git"]);
        run(&home, &["init", "-q", "-b", main, "seed"]);
        let seed = home.join("seed");
        run(&seed, &["commit", "-q", "--allow-empty", "-m", "one"]);
        run(&seed, &["push", "-q", "../origin.git", main]);
        run(&home, &["clone", "-q", "origin.git", "repo"]);
        run(&repo, &["checkout", "-q", "-b", "feat/x"]);
        (t, home, repo)
    }

    fn run(dir: &Path, args: &[&str]) {
        let o = clio_core::child::command("git")
            .args(["-c", "user.name=u", "-c", "user.email=u@example.com"])
            .args(args)
            .current_dir(dir)
            .env("HOME", dir)
            .output()
            .unwrap();
        assert!(o.status.success(), "git {args:?}: {o:?}");
    }

    // S-81: on a work branch of a clone it goes there; on `main`, `master` or the remote's main
    // branch, whatever its name, it does not; nor where git cannot tell.
    #[test]
    fn a_work_branch_is_told_from_the_main_one() {
        let (_t, home, repo) = clone("trunk");
        assert!(to_work_branch(&home, &repo, None));
        assert!(to_work_branch(&home, &repo, Some("origin")));
        for b in ["main", "master"] {
            run(&repo, &["checkout", "-q", "-b", b]);
            assert!(!to_work_branch(&home, &repo, None), "{b}");
        }
        run(&repo, &["checkout", "-q", "trunk"]);
        assert!(!to_work_branch(&home, &repo, None));
        run(&repo, &["checkout", "-q", "--detach"]);
        assert!(!to_work_branch(&home, &repo, None), "detached");
        run(&repo, &["checkout", "-q", "feat/x"]);
        for r in ["nowhere", "../origin.git", ""] {
            assert!(!to_work_branch(&home, &repo, Some(r)), "{r}");
        }
        assert!(!to_work_branch(&home, &home, None), "no repository");
        assert!(!to_work_branch(&home, &home.join("gone"), None));
        assert!(!to_work_branch(Path::new(""), Path::new(""), None));
        run(&repo, &["remote", "set-head", "origin", "--delete"]);
        assert!(!to_work_branch(&home, &repo, None), "its main is not known");
    }

    // S-81: a setting that makes the same words send something else is a no, the person's own
    // configuration among them.
    #[test]
    fn a_setting_that_sends_something_else_is_no_work_branch() {
        let (_t, home, repo) = clone("main");
        for (k, v) in [
            ("push.default", "matching"),
            ("push.default", "upstream"),
            ("push.followTags", "true"),
            ("push.recurseSubmodules", "on-demand"),
            ("submodule.recurse", "true"),
            ("push.pushOption", "x"),
            ("remote.origin.push", "HEAD:refs/heads/main"),
            ("remote.origin.mirror", "true"),
            ("remote.pushDefault", "other"),
            ("branch.feat/x.pushRemote", "../elsewhere.git"),
        ] {
            for at in [&["config"][..], &["config", "--global"]] {
                let set = |rest: &[&str]| {
                    let o = clio_core::child::command("git")
                        .args([at, rest].concat())
                        .current_dir(&repo)
                        .env("HOME", &home)
                        .status()
                        .unwrap();
                    assert!(o.success(), "{rest:?}");
                };
                set(&[k, v]);
                assert!(!to_work_branch(&home, &repo, None), "{k}={v} {at:?}");
                set(&["--unset", k]);
                assert!(to_work_branch(&home, &repo, None), "{k} {at:?}");
            }
        }
        run(&repo, &["config", "push.default", "current"]);
        assert!(to_work_branch(&home, &repo, None));
    }

    // S-81: nothing the repository's configuration names is run, and a git that hangs is a no
    // within the time it has.
    #[test]
    fn asking_runs_nothing_of_the_repository_and_never_hangs() {
        use std::os::unix::fs::PermissionsExt;
        let (_t, home, repo) = clone("main");
        let ran = home.join("ran");
        let trap = home.join("trap.sh");
        std::fs::write(&trap, format!("#!/bin/sh\ntouch {}\n", ran.display())).unwrap();
        std::fs::set_permissions(&trap, std::fs::Permissions::from_mode(0o755)).unwrap();
        let sh = trap.to_str().unwrap();
        for k in [
            "core.fsmonitor",
            "core.pager",
            "core.sshCommand",
            "core.editor",
            "alias.config",
            "alias.symbolic-ref",
            "pager.config",
            "credential.helper",
        ] {
            let v = if k.starts_with("alias.") {
                format!("!{sh}")
            } else {
                sh.to_owned()
            };
            run(&repo, &["config", k, &v]);
        }
        for h in ["post-index-change", "reference-transaction", "pre-push"] {
            let hook = repo.join(".git/hooks").join(h);
            std::fs::copy(&trap, &hook).unwrap();
        }
        assert!(to_work_branch(&home, &repo, None));
        assert!(!ran.exists(), "something of the repository ran");
        // A configuration that never ends being read.
        let config = repo.join(".git/config");
        std::fs::remove_file(&config).unwrap();
        let made = clio_core::child::command("mkfifo").arg(&config).status();
        assert!(made.unwrap().success());
        let at = Instant::now();
        assert!(!to_work_branch(&home, &repo, None));
        assert!(at.elapsed() < WITHIN * 3, "{:?}", at.elapsed());
    }
}
