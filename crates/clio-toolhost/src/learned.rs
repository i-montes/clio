//! What the person's own yes teaches (S-95): a yes counts for the *kind* of what was asked (the
//! act and where it goes), not for its text, and at the third one the kind asks no more. The kind
//! is read here, by code, from a closed table; what this file does not recognise exactly, word by
//! word, has no kind: it asks each time and its yes counts for nothing. Nothing here loosens what
//! an act may touch: it only answers, for a kind the person said yes to, what would wait.

use std::fs;
use std::net::Ipv4Addr;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::ask::{Class, HostRules};
use crate::pending::{Pending, State};

/// How many of the person's own yeses to a kind teach it.
pub const YESES: u32 = 3;
/// Who approved an act of a learned kind (`Pending::granted`).
pub const LEARNED_ID: &str = "learned";
/// How long `git` may take to say where a remote goes.
const GIT_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    Push,
    ForcePush,
    DeleteBranch,
    PrMerge,
    PrMergeAdmin,
    PrDeleteBranch,
    PrComment,
    PrReview,
    PrApprove,
    IssueCreate,
    IssueComment,
    Release,
    /// Reads on a server over ssh.
    Look,
    /// Brings code to a server and restarts its containers over ssh.
    Work,
    CopyTo,
    /// Copies to a server and deletes there what is not here.
    MirrorTo,
    CopyFrom,
    Post,
    PostDelete,
    ImagePush,
    VolumeDelete,
    /// A tool of an MCP server.
    Tool,
}

/// An act and where it goes. Two commands of the same kind are the same yes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kind {
    pub act: Act,
    /// The repository, server, host, image, volume or MCP server.
    pub to: String,
    /// The branch, or the server's tool.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub what: String,
    /// The package behind an MCP server's name: another one under the same name is another kind.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
}

impl Kind {
    fn new(act: Act, to: impl Into<String>, what: impl Into<String>) -> Self {
        Self {
            act,
            to: to.into(),
            what: what.into(),
            from: String::new(),
        }
    }

    /// Names it on the page's list.
    pub fn id(&self) -> String {
        crate::skills::sha256_hex(serde_json::to_string(self).unwrap_or_default().as_bytes())
    }
}

// ---- What the person taught: `<state>/learned.json`, beside `grant.json`.

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    kind: Kind,
    yes: u32,
    /// The item whose yes taught it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
}

fn file(state: &Path) -> PathBuf {
    state.join("learned.json")
}

/// Damaged or absent: nothing is learned.
fn load(state: &Path) -> Vec<Entry> {
    fs::read_to_string(file(state))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Changed under a lock: the chat, the page and a terminal may answer at once.
fn change(state: &Path, f: impl FnOnce(&mut Vec<Entry>)) -> Result<(), String> {
    let e = |x: std::io::Error| format!("learned.json: {x}");
    crate::host::private_dir(state).map_err(e)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(state.join("learned.lock"))
        .map_err(e)?;
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|x| format!("learned.json: {x}"))?;
    let mut all = load(state);
    f(&mut all);
    let text = serde_json::to_string_pretty(&all).map_err(|x| x.to_string())?;
    crate::pending::write_private(&file(state), &text)
}

/// The kinds that ask no more.
pub fn list(state: &Path) -> Vec<Kind> {
    load(state)
        .into_iter()
        .filter(|e| e.yes >= YESES)
        .map(|e| e.kind)
        .collect()
}

/// Every one of `kinds` is learned (and there is one).
pub fn covers(state: &Path, kinds: &[Kind]) -> bool {
    let known = list(state);
    !kinds.is_empty() && kinds.iter().all(|k| known.contains(k))
}

/// The person said yes to `p`, and it ran: one more for each of its kinds; `always`: that yes
/// was «and ask no more».
fn count(state: &Path, p: &Pending, always: bool) -> Result<(), String> {
    change(state, |all| {
        for k in &p.kinds {
            let i = all.iter().position(|e| e.kind == *k).unwrap_or_else(|| {
                all.push(Entry {
                    kind: k.clone(),
                    yes: 0,
                    by: None,
                });
                all.len() - 1
            });
            let e = &mut all[i];
            let before = e.yes;
            e.yes = if always {
                YESES.max(before)
            } else {
                before.saturating_add(1)
            };
            if before < YESES && e.yes >= YESES {
                e.by = Some(p.id.clone());
            }
        }
    })
}

pub(crate) fn yes(state: &Path, p: &Pending) -> Result<(), String> {
    count(state, p, false)
}

/// The person's «yes, and ask no more for this» to `p`, which `approve` just ran for them.
pub fn always(state: &Path, p: &Pending) -> Result<(), String> {
    if p.granted.is_some() || !matches!(p.state, State::Done { .. }) {
        return Err(format!("{} was not run by the person's own yes", p.id));
    }
    if p.kinds.is_empty() || crate::pending::not_run(p) {
        return Err(format!("{} teaches nothing: it is asked each time", p.id));
    }
    count(state, p, true)
}

/// The kinds that item `id`'s yes taught.
pub fn taught(state: &Path, id: &str) -> Vec<Kind> {
    load(state)
        .into_iter()
        .filter(|e| e.yes >= YESES && e.by.as_deref() == Some(id))
        .map(|e| e.kind)
        .collect()
}

/// The person said no, or took it off the list: back to zero. A list that cannot be written is
/// removed whole: it never keeps what the person took back.
pub fn forget(state: &Path, kinds: &[Kind]) -> Result<(), String> {
    if kinds.is_empty() {
        return Ok(());
    }
    change(state, |all| all.retain(|e| !kinds.contains(&e.kind)))
        .or_else(|e| fs::remove_file(file(state)).map_err(|x| format!("{e}; {x}")))
}

// ---- The kind of a command.

/// Only read their input and print it: they may follow a `|`.
const FILTERS: [&str; 6] = ["cat", "head", "tail", "wc", "grep", "jq"];

/// The kinds of `command` run from `home`: `None` unless every part of it is one this table
/// knows, wholly.
pub fn kinds(command: &str, home: &Path, rules: &HostRules) -> Option<Vec<Kind>> {
    // What spends, touches the system or uses `sudo` is never learned, whatever set it aside.
    if !matches!(
        rules.classify_command(command),
        None | Some(Class::Send | Class::Delete)
    ) || rules.uses_sudo(command)
    {
        return None;
    }
    let mut dir = home.canonicalize().ok()?;
    let all = parts(command, home.to_str()?)?;
    let mut out: Vec<Kind> = Vec::new();
    let mut moved = false;
    for (i, (join, w)) in all.iter().enumerate() {
        let w: Vec<&str> = w.iter().map(String::as_str).collect();
        if *join == Join::Pipe {
            // A `cd` before a `|` moves nothing: what follows would run in the home.
            if !FILTERS.contains(&w[0]) || all[i - 1].1[0] == "cd" {
                return None;
            }
            continue;
        }
        // After a `cd` only `&&`: what follows `;` or `||` runs in the home when it fails.
        if moved && *join != Join::And {
            return None;
        }
        let found = match w[..] {
            ["cd", to] if moved || i == 0 => {
                dir = folder(&dir, to)?;
                moved = true;
                continue;
            }
            ["echo", ..] | ["true"] => continue,
            ["git", ref rest @ ..] => push(rest, &dir, home)?,
            ["gh", a, b, ref rest @ ..] => gh((a, b), rest, &dir, home)?,
            ["ssh", ref rest @ ..] => ssh(rest, rules)?,
            ["scp", ref rest @ ..] => scp(rest)?,
            ["rsync", ref rest @ ..] => rsync(rest, home)?,
            ["curl", ref rest @ ..] => curl(rest, home)?,
            ["docker", "push", ref rest @ ..] => image(rest)?,
            ["docker", "volume", "rm", ref rest @ ..] => volumes(rest)?,
            _ => return None,
        };
        for k in found {
            if !out.contains(&k) {
                out.push(k);
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Join {
    First,
    And,
    Or,
    Then,
    Pipe,
}

/// `line` as simple commands of literal words, each with what joins it to the one before. `None`
/// at anything the shell would expand, read from elsewhere or write to a file: what is given back
/// is exactly what runs.
fn parts(line: &str, home: &str) -> Option<Vec<(Join, Vec<String>)>> {
    let c: Vec<char> = line.trim_matches([' ', '\t', '\n']).chars().collect();
    let ends = |i: usize| {
        c.get(i)
            .is_none_or(|x| matches!(x, ' ' | '\t' | ';' | '&' | '|'))
    };
    let mut all = Vec::new();
    let mut words: Vec<String> = Vec::new();
    // The word being read, and whether part of it was quoted.
    let mut word: Option<(String, bool)> = None;
    let mut join = Join::First;
    let mut i = 0;
    while let Some(&x) = c.get(i) {
        i += 1;
        match x {
            ' ' | '\t' => words.extend(word.take().map(|w| w.0)),
            '\'' | '"' => {
                let len = c[i..].iter().position(|&y| y == x)?;
                let text = &c[i..i + len];
                if text.iter().any(|&y| {
                    (y.is_control() && !matches!(y, '\n' | '\t'))
                        || (x == '"' && matches!(y, '$' | '`' | '\\'))
                }) {
                    return None;
                }
                let w = word.get_or_insert_default();
                w.0.extend(text);
                w.1 = true;
                i += len + 1;
            }
            // A redirection: only to nowhere, or one output into the other.
            '>' | '&' if x == '>' || c.get(i) == Some(&'>') => {
                let both = x == '&';
                match word.take() {
                    None => {}
                    Some((w, false)) if !both && matches!(w.as_str(), "1" | "2") => {}
                    _ => return None,
                }
                i += usize::from(both);
                if !both && c.get(i) == Some(&'&') {
                    if !matches!(c.get(i + 1), Some('1' | '2')) || !ends(i + 2) {
                        return None;
                    }
                    i += 2;
                    continue;
                }
                while c.get(i) == Some(&' ') {
                    i += 1;
                }
                let null: Vec<char> = "/dev/null".chars().collect();
                if !c[i..].starts_with(&null) || !ends(i + null.len()) {
                    return None;
                }
                i += null.len();
            }
            ';' | '&' | '|' => {
                let twice = c.get(i) == Some(&x);
                let next = match (x, twice) {
                    ('&', true) => Join::And,
                    ('|', true) => Join::Or,
                    (';', false) => Join::Then,
                    ('|', false) => Join::Pipe,
                    _ => return None,
                };
                i += usize::from(twice);
                words.extend(word.take().map(|w| w.0));
                if words.is_empty() {
                    return None;
                }
                all.push((join, std::mem::take(&mut words)));
                join = next;
            }
            '~' => {
                if word.is_some() || !(ends(i) || c.get(i) == Some(&'/')) {
                    return None;
                }
                word = Some((home.to_owned(), false));
            }
            '$' | '`' | '\\' | '*' | '?' | '[' | ']' | '{' | '}' | '(' | ')' | '#' | '!' | '<' => {
                return None;
            }
            x if x.is_control() => return None,
            x => word.get_or_insert_default().0.push(x),
        }
    }
    words.extend(word.take().map(|w| w.0));
    if words.is_empty() {
        return None;
    }
    all.push((join, words));
    Some(all)
}

/// The options of `w`, each with its value, and its other words. `flags` take no value; `values`
/// take the next word, or what follows them in their own. `None` at any option on neither list.
/// `stop`: the first other word ends the options.
type Opts<'a> = (Vec<(String, &'a str)>, Vec<&'a str>);
fn opts<'a>(w: &[&'a str], flags: &[&str], values: &[&str], stop: bool) -> Option<Opts<'a>> {
    let (mut found, mut rest) = (Vec::new(), Vec::new());
    let mut it = w.iter().copied();
    while let Some(a) = it.next() {
        if !a.starts_with('-') || a == "-" {
            rest.push(a);
            if stop {
                rest.extend(it);
                break;
            }
        } else if flags.contains(&a) {
            found.push((a.to_owned(), ""));
        } else if values.contains(&a) {
            found.push((a.to_owned(), it.next()?));
        } else if a.starts_with("--") {
            let (name, value) = a.split_once('=')?;
            values.contains(&name).then_some(())?;
            found.push((name.to_owned(), value));
        } else {
            // Short ones together (`-sSX POST`): the last may take a value.
            let mut left = &a[1..];
            while let Some(c) = left.chars().next() {
                let o = format!("-{c}");
                left = &left[c.len_utf8()..];
                if flags.contains(&o.as_str()) {
                    found.push((o, ""));
                } else if values.contains(&o.as_str()) {
                    let v = if left.is_empty() { it.next()? } else { left };
                    found.push((o, v));
                    break;
                } else {
                    return None;
                }
            }
        }
    }
    Some((found, rest))
}

fn has(found: &[(String, &str)], any: &[&str]) -> bool {
    found.iter().any(|(o, _)| any.contains(&o.as_str()))
}

/// Letters, digits and `more`, not empty, and never read as an option.
fn plain(s: &str, more: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || more.contains(c))
}

/// `to` from `dir`, as `cd` goes there, when it is a folder.
fn folder(dir: &Path, to: &str) -> Option<PathBuf> {
    if to.is_empty() || to.starts_with('-') || to.split('/').any(|c| c == "..") {
        return None;
    }
    dir.join(to).canonicalize().ok().filter(|d| d.is_dir())
}

// ---- git push

/// What `git` answers to `args` in `dir`, as a client's own line runs it: the system's git, the
/// person's home, nothing else of the environment. It only reads.
fn git(dir: &Path, home: &Path, args: &[&str]) -> Option<String> {
    let mut child = clio_core::child::command(clio_node::find_in_trusted("git")?)
        .arg("-C")
        .arg(dir)
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("PATH", crate::walls::SYSTEM_PATH.join(":"))
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        // A trace file named in a config is not written from here.
        .envs(["GIT_TRACE2", "GIT_TRACE2_EVENT", "GIT_TRACE2_PERF"].map(|k| (k, "0")))
        .current_dir("/")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let until = Instant::now() + GIT_WAIT;
    // shortcut: an answer over the pipe's size (64 KiB) never ends, so it has no kind; read it
    // on a thread if a configuration that long turns up.
    let ok = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.success(),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(3)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    if !ok {
        return None;
    }
    let mut text = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut text).ok()?;
    Some(text)
}

/// Where a push from `dir` to remote `name` really goes (`insteadOf` and `pushurl` applied),
/// when it is one address and nothing in the configuration sends it, or more with it, elsewhere.
fn remote(dir: &Path, home: &Path, name: &str) -> Option<String> {
    if !plain(name, "._-") {
        return None;
    }
    let own = format!("remote.{name}.").to_lowercase();
    for line in git(dir, home, &["config", "--list", "--show-scope"])?.lines() {
        let (scope, set) = line.split_once('\t').unwrap_or(("", line));
        let set = set.to_lowercase();
        let any = [
            "core.sshcommand",
            "core.gitproxy",
            "push.followtags",
            "push.pushoption",
            "push.recursesubmodules",
            "submodule.recurse",
        ];
        // The person's own configuration is read-only to commands (S-76); a repository's is not
        // (`local`, `worktree`, and what it includes). `unknown`: what Apple's git brings with it
        // (its `credential.helper`), a file of the system's.
        let theirs = ["http.", "credential.", "core.askpass", "protocol."];
        let of_remote = ["proxy", "vcs", "receivepack", "mirror"];
        if any.iter().any(|k| set.starts_with(k))
            || (!matches!(scope, "system" | "global" | "unknown")
                && theirs.iter().any(|k| set.starts_with(k)))
            || set
                .strip_prefix(&own)
                .is_some_and(|k| of_remote.iter().any(|o| k.starts_with(o)))
        {
            return None;
        }
    }
    one_address(&git(
        dir,
        home,
        &["remote", "get-url", "--push", "--all", name],
    )?)
}

fn one_address(answer: &str) -> Option<String> {
    let mut lines = answer.lines();
    let one = lines.next()?;
    lines.next().is_none().then(|| address(one)).flatten()
}

/// Repository address `url`, one spelling for each repository of a known site. `None`: one with
/// a password, a program (`ext::`), no encryption, or not whole.
fn address(url: &str) -> Option<String> {
    const SITES: [&str; 4] = ["github.com", "gitlab.com", "bitbucket.org", "codeberg.org"];
    if url.contains("::") || url.split('/').any(|c| c == "..") {
        return None;
    }
    if url.starts_with('/') {
        let real = Path::new(url).canonicalize().ok()?;
        return real.to_str().filter(|r| plain(r, "/._-+ ")).map(Into::into);
    }
    let (front, at, path) = if let Some(rest) = url.strip_prefix("https://") {
        let (at, path) = rest.split_once('/')?;
        // A user here may be a token.
        if at.contains('@') {
            return None;
        }
        ("https://", at, path)
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        let (at, path) = rest.split_once('/')?;
        ("ssh://", at, path)
    } else {
        let (at, path) = url.split_once(':')?;
        // Not `http://…`, `git://…`, `file://…`.
        if at.contains('/') || path.starts_with("//") {
            return None;
        }
        ("", at, path)
    };
    let host = login(at.split_once(':').map_or(at, |(h, _)| h))?;
    if at
        .split_once(':')
        .is_some_and(|(_, port)| port.parse::<u16>().is_err())
        || !plain(path, "/._~-+")
    {
        return None;
    }
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let bare = host.rsplit('@').next().unwrap_or(&host);
    if SITES.contains(&bare) && !at.contains(':') {
        let path = path.trim_start_matches('/').to_lowercase();
        return path.contains('/').then(|| format!("{bare}/{path}"));
    }
    let at = at.to_lowercase();
    let sep = if front.is_empty() { ':' } else { '/' };
    Some(format!("{front}{at}{sep}{path}"))
}

fn push(w: &[&str], dir: &Path, home: &Path) -> Option<Vec<Kind>> {
    let (w, dir) = match w {
        ["-C", to, rest @ ..] => (rest, folder(dir, to)?),
        _ => (w, dir.to_path_buf()),
    };
    let ["push", rest @ ..] = w else {
        return None;
    };
    const FORCE: [&str; 3] = ["-f", "--force", "--force-with-lease"];
    let flags = [
        &[
            "-q",
            "--quiet",
            "-v",
            "--verbose",
            "-u",
            "--set-upstream",
            "--progress",
            "--no-progress",
            "--porcelain",
            "-d",
            "--delete",
        ][..],
        &FORCE,
    ]
    .concat();
    // `--force-with-lease=main:…` only as `=`: with a space it is the next word.
    let leased = |a: &str| a.starts_with("--force-with-lease=");
    let (lease, rest): (Vec<&str>, Vec<&str>) = rest.iter().partition(|a| leased(a));
    let (found, names) = opts(&rest, &flags, &[], false)?;
    let forced = !lease.is_empty() || has(&found, &FORCE);
    let deleted = has(&found, &["-d", "--delete"]);
    let [name, refs @ ..] = &names[..] else {
        return None;
    };
    if refs.is_empty() {
        return None;
    }
    let to = remote(&dir, home, name)?;
    let mut out = Vec::new();
    for r in refs {
        let (plus, r) = r.strip_prefix('+').map_or((false, *r), |r| (true, r));
        let (src, dst) = r.split_once(':').unwrap_or((r, r));
        // `tag v1` is two words of one thing.
        if r == "tag" || (deleted && (plus || r.contains(':'))) {
            return None;
        }
        let gone = deleted || src.is_empty();
        let dst = if r == "HEAD" {
            git(&dir, home, &["symbolic-ref", "--short", "HEAD"])?
                .trim_end()
                .to_owned()
        } else {
            dst.strip_prefix("refs/heads/").unwrap_or(dst).to_owned()
        };
        let named = |b: &str| plain(b, "._/-") && !b.starts_with("refs/") && b != "HEAD";
        if !named(&dst) {
            return None;
        }
        // A branch of this repository: a tag of that name would go to the remote as a tag.
        let src = src.strip_prefix("refs/heads/").unwrap_or(src);
        if !gone && src != "HEAD" {
            if !named(src) {
                return None;
            }
            let full = format!("refs/heads/{src}");
            git(&dir, home, &["show-ref", "--verify", &full])?;
        }
        let act = match (gone, forced || plus) {
            (true, false) => Act::DeleteBranch,
            (false, true) => Act::ForcePush,
            (false, false) => Act::Push,
            (true, true) => return None,
        };
        out.push(Kind::new(act, to.clone(), dst));
    }
    Some(out)
}

// ---- gh

fn gh((a, b): (&str, &str), w: &[&str], dir: &Path, home: &Path) -> Option<Vec<Kind>> {
    const BODY: [&str; 4] = ["-b", "--body", "-F", "--body-file"];
    let (flags, values): (&[&str], &[&str]) = match (a, b) {
        ("pr", "merge") => (
            &[
                "-s",
                "--squash",
                "-m",
                "--merge",
                "-r",
                "--rebase",
                "--auto",
                "--admin",
                "-d",
                "--delete-branch",
            ],
            &["-t", "--subject", "--match-head-commit"],
        ),
        ("pr", "review") => (
            &[
                "-a",
                "--approve",
                "-c",
                "--comment",
                "-r",
                "--request-changes",
            ],
            &[],
        ),
        ("pr" | "issue", "comment") => (&[], &[]),
        ("issue", "create") => (&[], &["-t", "--title", "-l", "--label", "-a", "--assignee"]),
        ("release", "create") => (
            // Not `--draft`: a yes to one nobody sees is not one to publishing it.
            &[
                "-p",
                "--prerelease",
                "--generate-notes",
                "--latest",
                "--verify-tag",
            ],
            &["-t", "--title", "-n", "--notes", "--notes-file", "--target"],
        ),
        _ => return None,
    };
    // `release create` has its own words for the body, and its `-F` is `--notes-file`.
    let body: &[&str] = if a == "release" { &["-F"] } else { &BODY };
    let values = [values, body, &["-R", "--repo"]].concat();
    let (found, rest) = opts(w, flags, &values, false)?;
    let mut repos: Vec<String> = Vec::new();
    for (o, v) in &found {
        if matches!(o.as_str(), "-R" | "--repo") {
            repos.push(github(v)?);
        }
    }
    match (a, b, &rest[..]) {
        ("issue", "create", []) | ("release", "create", [_, ..]) => {}
        ("pr" | "issue", _, [n]) if b != "create" => {
            if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
                // Its whole address: the repository is the address's.
                let page = if a == "pr" { "/pull/" } else { "/issues/" };
                let (repo, n) = n.strip_prefix("https://github.com/")?.split_once(page)?;
                n.parse::<u32>().ok()?;
                repos.push(github(repo)?);
            }
        }
        _ => return None,
    }
    if repos.is_empty() {
        repos = remotes(dir, home)?;
    }
    repos.dedup();
    let [repo] = &repos[..] else {
        return None;
    };
    let act = match (a, b) {
        ("pr", "merge") if has(&found, &["--admin"]) => Act::PrMergeAdmin,
        ("pr", "merge") => Act::PrMerge,
        ("pr", "review") if has(&found, &["-a", "--approve"]) => Act::PrApprove,
        ("pr", "review") => Act::PrReview,
        ("pr", _) => Act::PrComment,
        ("issue", "create") => Act::IssueCreate,
        ("issue", _) => Act::IssueComment,
        _ => Act::Release,
    };
    let mut out = vec![Kind::new(act, repo.clone(), "")];
    if has(&found, &["-d", "--delete-branch"]) {
        out.push(Kind::new(Act::PrDeleteBranch, repo.clone(), ""));
    }
    Some(out)
}

/// `OWNER/REPO`, as `address` names it.
fn github(repo: &str) -> Option<String> {
    let (owner, name) = repo.split_once('/')?;
    (plain(owner, "-") && plain(name, "._-"))
        .then(|| format!("github.com/{}/{}", owner, name).to_lowercase())
}

/// The repository `gh` works on in `dir`: every remote's, which must be one same GitHub one, so
/// whichever it picks is that.
fn remotes(dir: &Path, home: &Path) -> Option<Vec<String>> {
    let set = git(dir, home, &["config", "--list"])?.to_lowercase();
    if set
        .lines()
        .any(|l| l.starts_with("remote.") && l.contains(".gh-resolved=") && !l.ends_with("=base"))
    {
        return None;
    }
    let mut out = Vec::new();
    for name in git(dir, home, &["remote"])?.lines() {
        if !plain(name, "._-") {
            return None;
        }
        for side in [&["--all"][..], &["--push", "--all"]] {
            let args = [&["remote", "get-url"], side, &[name]].concat();
            let to = one_address(&git(dir, home, &args)?)?;
            out.push(to.starts_with("github.com/").then_some(to)?);
        }
    }
    out.dedup();
    Some(out)
}

// ---- Servers

/// `[user@]host`, when the host is a plain name and not this machine.
fn login(at: &str) -> Option<String> {
    let (user, host) = at.rsplit_once('@').unwrap_or(("", at));
    if !user.is_empty() && !plain(user, "._-") {
        return None;
    }
    let host = host.to_lowercase();
    if !plain(&host, ".-") || crate::walls::is_self(&host) {
        return None;
    }
    // A last part with a digit first is a number for an address: only as four plain ones.
    if host
        .trim_end_matches('.')
        .rsplit('.')
        .next()?
        .starts_with(|c: char| c.is_ascii_digit())
    {
        let ip: Ipv4Addr = host.parse().ok()?;
        if ip.is_loopback() || ip.is_unspecified() {
            return None;
        }
    }
    Some(if user.is_empty() {
        host
    } else {
        format!("{user}@{host}")
    })
}

/// Only options that change neither where it goes nor what runs.
fn ssh_options(found: &[(String, &str)]) -> bool {
    found.iter().filter(|(o, _)| o == "-o").all(|(_, v)| {
        let Some((k, v)) = v.split_once('=') else {
            return false;
        };
        match k.to_lowercase().as_str() {
            "batchmode" | "connecttimeout" | "serveraliveinterval" | "serveralivecountmax" => {
                plain(v, "")
            }
            "stricthostkeychecking" => matches!(v, "yes" | "accept-new"),
            _ => false,
        }
    })
}

fn port(found: &[(String, &str)], option: &str) -> Option<String> {
    let mut all = found.iter().filter(|(o, _)| o == option);
    let Some((_, p)) = all.next() else {
        return Some(String::new());
    };
    let p: u16 = p.parse().ok()?;
    all.next().is_none().then(|| {
        if p == 22 {
            String::new()
        } else {
            format!(":{p}")
        }
    })
}

fn ssh(w: &[&str], rules: &HostRules) -> Option<Vec<Kind>> {
    let flags = ["-q", "-T", "-n", "-4", "-6", "-x", "-C"];
    let (found, rest) = opts(w, &flags, &["-p", "-o"], true)?;
    // ssh reads options after the host too.
    let [at, run @ ..] = &rest[..] else {
        return None;
    };
    if run.first()?.starts_with('-') || !ssh_options(&found) {
        return None;
    }
    let to = format!("{}{}", login(at)?, port(&found, "-p")?);
    let line = run.join(" ");
    // What it runs there, by itself, is nothing the list asks for.
    if rules.classify_command(&line).is_some() || rules.uses_sudo(&line) {
        return None;
    }
    let mut works = false;
    for (join, w) in parts(&line, "~")? {
        let w: Vec<&str> = w.iter().map(String::as_str).collect();
        if join == Join::Pipe && !FILTERS.contains(&w[0]) {
            return None;
        }
        works |= there(&w)? == Act::Work;
    }
    let act = if works { Act::Work } else { Act::Look };
    Some(vec![Kind::new(act, to, "")])
}

/// What one command does on a server: `Look`, `Work`, or `None`, not one of these.
fn there(w: &[&str]) -> Option<Act> {
    // `tail -50` is `tail -n 50`.
    let lines = |a: &str| {
        a.strip_prefix('-')
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    };
    let cut = matches!(w[0], "head" | "tail");
    let w: Vec<&str> = w.iter().copied().filter(|a| !(cut && lines(a))).collect();
    // A folder or file whose name says it is hidden, or holds a secret.
    let open = |f: &&str| {
        let low = f.to_lowercase();
        !f.split('/').any(|c| c.starts_with('.'))
            && ![
                "secret",
                "passw",
                "shadow",
                "token",
                "credential",
                "id_rsa",
                "id_ed25519",
                ".pem",
                ".key",
                "/proc",
                "environ",
            ]
            .iter()
            .any(|s| low.contains(s))
    };
    let looks = |flags: &[&str], values: &[&str]| {
        opts(&w[1..], flags, values, false)
            .is_some_and(|(_, rest)| rest.iter().all(open))
            .then_some(Act::Look)
    };
    match w[..] {
        ["uptime" | "free" | "whoami" | "id" | "pwd" | "nproc" | "lsblk" | "hostname" | "date"]
        | ["true"]
        | ["echo", ..]
        | ["free", "-h" | "-m"]
        | ["uname", "-a" | "-r"]
        | ["ps"]
        | ["ps", "aux" | "-ef"] => Some(Act::Look),
        ["cd", to] => open(&to).then_some(Act::Look),
        ["df", ..] => looks(&["-h", "-T", "-i"], &[]),
        ["du", ..] => looks(&["-s", "-h", "-c"], &["-d", "--max-depth"]),
        ["ls", ..] => looks(&["-l", "-a", "-h", "-t", "-r", "-1", "-A", "-d", "-S"], &[]),
        ["cat" | "wc" | "stat", ..] => looks(&["-n", "-l", "-c", "-w"], &[]),
        ["head" | "tail", ..] => looks(&["-f", "-F", "-q", "-v"], &["-n", "-c", "--lines"]),
        ["grep", ..] => looks(
            &[
                "-i", "-v", "-n", "-c", "-E", "-F", "-w", "-o", "-h", "-H", "-l",
            ],
            &["-m", "-A", "-B", "-C", "-e"],
        ),
        ["systemctl", ref rest @ ..] => {
            let (_, rest) = opts(rest, &["--no-pager", "--user", "-l"], &["-n"], false)?;
            matches!(
                rest[..],
                ["status" | "is-active" | "is-enabled" | "is-failed", ..]
                    | ["list-units" | "list-timers"]
            )
            .then_some(Act::Look)
        }
        ["journalctl", ..] => looks(
            &["--no-pager", "--user", "-r", "-e", "-f"],
            &["-u", "--unit", "-n", "--lines", "--since", "--until", "-p"],
        ),
        ["docker", "compose", ref rest @ ..] => {
            let flags = ["-d", "--build", "--no-deps", "-a", "-q", "-t"];
            let (_, rest) = opts(rest, &flags, &["--tail", "--since", "-n"], false)?;
            let [verb, services @ ..] = &rest[..] else {
                return None;
            };
            if !services.iter().all(|s| plain(s, "._-")) {
                return None;
            }
            match *verb {
                "ps" | "logs" => Some(Act::Look),
                "up" | "restart" | "pull" | "build" | "start" => Some(Act::Work),
                _ => None,
            }
        }
        ["docker", "ps" | "images" | "logs", ref rest @ ..] => opts(
            rest,
            &["-a", "-q", "-t"],
            &["--tail", "--since", "-n"],
            false,
        )
        .map(|_| Act::Look),
        ["docker", "restart" | "start", ref names @ ..] => {
            (!names.is_empty() && names.iter().all(|n| plain(n, "._-"))).then_some(Act::Work)
        }
        ["git", "status"] => Some(Act::Look),
        ["git", "pull" | "fetch"] | ["git", "pull", "--ff-only" | "--rebase"] => Some(Act::Work),
        _ => None,
    }
}

/// `[user@]host:path` with `port`, the path plain, inside something and with no hidden part in
/// it: a whole home, or a hidden folder, is where its keys and start-up files are, and the
/// system's folders are the system.
fn place(spec: &str, port: &str) -> Option<String> {
    const SYSTEM: [&str; 10] = [
        "etc", "usr", "bin", "sbin", "lib", "lib64", "boot", "dev", "proc", "sys",
    ];
    let (at, path) = spec.split_once(':')?;
    let parts: Vec<&str> = path.split('/').filter(|c| !c.is_empty()).collect();
    if !plain(path, "/._~-")
        || path.starts_with("//")
        || path.trim_start_matches("~/").contains('~')
        || parts.iter().any(|c| c.starts_with('.'))
        || matches!(parts[..], [] | ["~"] | ["root"] | ["home"] | ["home", _])
        || SYSTEM.contains(&parts[0])
    {
        return None;
    }
    let path = path.trim_end_matches('/');
    Some(format!("{}{port}:{path}", login(at)?))
}

/// The copies `names` ask for: from here to one place, or one place's to here.
fn copies(names: &[&str], port: &str, mirror: bool) -> Option<Vec<Kind>> {
    let [from @ .., to] = names else {
        return None;
    };
    if from.is_empty() {
        return None;
    }
    // A word with `:` is another machine's, for scp and rsync.
    if to.contains(':') {
        let act = if mirror { Act::MirrorTo } else { Act::CopyTo };
        return from
            .iter()
            .all(|f| !f.contains(':'))
            .then(|| place(to, port))
            .flatten()
            .map(|p| vec![Kind::new(act, p, "")]);
    }
    let [one] = from else {
        return None;
    };
    (!mirror)
        .then(|| place(one, port))
        .flatten()
        .map(|p| vec![Kind::new(Act::CopyFrom, p, "")])
}

fn scp(w: &[&str]) -> Option<Vec<Kind>> {
    let flags = ["-q", "-C", "-p", "-r", "-4", "-6", "-B"];
    let (found, names) = opts(w, &flags, &["-P", "-o"], false)?;
    if !ssh_options(&found) {
        return None;
    }
    copies(&names, &port(&found, "-P")?, false)
}

fn rsync(w: &[&str], home: &Path) -> Option<Vec<Kind>> {
    // Its options may be given another meaning there.
    if home.join(".popt").symlink_metadata().is_ok() {
        return None;
    }
    const DELETE: [&str; 4] = [
        "--delete",
        "--delete-after",
        "--delete-before",
        "--delete-during",
    ];
    // Not `--dry-run`: a yes to a rehearsal is not one to the copy.
    let flags = [
        &[
            "-a",
            "--archive",
            "-v",
            "--verbose",
            "-z",
            "--compress",
            "-r",
            "-h",
            "-P",
            "-u",
            "-c",
            "-t",
            "-q",
            "-l",
            "-p",
            "--progress",
            "--stats",
            "--partial",
        ][..],
        &DELETE,
    ]
    .concat();
    let (found, names) = opts(w, &flags, &["--exclude", "--include", "-e"], false)?;
    // Another program to reach the server with is another program that runs.
    if found.iter().any(|(o, v)| o == "-e" && *v != "ssh") {
        return None;
    }
    copies(&names, "", has(&found, &DELETE))
}

// ---- curl

/// Hosts where anyone has an account (the host does not say who receives it), that write to
/// people, or that charge. Each with its subdomains.
// shortcut: a list, so a site like these that is not on it can be learned; add it when one turns up.
const SHARED: [&str; 25] = [
    "github.com",
    "gitlab.com",
    "githubusercontent.com",
    "googleapis.com",
    "google.com",
    "amazonaws.com",
    "windows.net",
    "microsoft.com",
    "slack.com",
    "discord.com",
    "discordapp.com",
    "telegram.org",
    "facebook.com",
    "twilio.com",
    "sendgrid.com",
    "mailgun.net",
    "mailchimp.com",
    "resend.com",
    "ntfy.sh",
    "webhook.site",
    "pastebin.com",
    "transfer.sh",
    "stripe.com",
    "paypal.com",
    "mercadopago.com",
];

fn curl(w: &[&str], home: &Path) -> Option<Vec<Kind>> {
    // Its own file of options could send it anywhere.
    if [".curlrc", ".config/curlrc"]
        .iter()
        .any(|f| home.join(f).symlink_metadata().is_ok())
    {
        return None;
    }
    const DATA: [&str; 10] = [
        "-d",
        "--data",
        "--data-raw",
        "--data-binary",
        "--data-urlencode",
        "--data-ascii",
        "--json",
        "-F",
        "--form",
        "--form-string",
    ];
    let flags = [
        "-s",
        "--silent",
        "-S",
        "--show-error",
        "-f",
        "--fail",
        "--fail-with-body",
        "-i",
        "--include",
        "-v",
        "--verbose",
        "--compressed",
        "-4",
        "-6",
        "--http1.1",
        "--http2",
    ];
    let values = [
        &DATA[..],
        &[
            "-X",
            "--request",
            "-H",
            "--header",
            "-m",
            "--max-time",
            "--connect-timeout",
            "--retry",
            "-A",
            "--user-agent",
            "-o",
            "--output",
        ],
    ]
    .concat();
    let (found, urls) = opts(w, &flags, &values, false)?;
    let mut method = None;
    for (o, v) in &found {
        match o.as_str() {
            // Only data has lines: anywhere else a new line is another header.
            o if v.contains('\n') && !DATA.contains(&o) => return None,
            "-X" | "--request" if method.replace(*v).is_some() => return None,
            "-o" | "--output" if *v != "/dev/null" => return None,
            "-H" | "--header" => {
                let h = v.trim_start().to_lowercase();
                // Another host, another method, or lines read from a file.
                if h.starts_with(['@', ':']) || h.starts_with("host") || h.contains("override") {
                    return None;
                }
            }
            _ => {}
        }
    }
    let [url] = &urls[..] else {
        return None;
    };
    let act = match method {
        Some("POST" | "PUT" | "PATCH") => Act::Post,
        Some("DELETE") => Act::PostDelete,
        None if has(&found, &DATA) => Act::Post,
        _ => return None,
    };
    Some(vec![Kind::new(act, web_host(url)?, "")])
}

/// The host of `url` (with its scheme or port when they are not the usual), when it is one plain
/// address that says who receives.
fn web_host(url: &str) -> Option<String> {
    if !url
        .chars()
        .all(|c| c.is_ascii_graphic() && !"@{}[]\\".contains(c))
    {
        return None;
    }
    let (front, rest) = if let Some(rest) = url.strip_prefix("https://") {
        ("", rest)
    } else {
        ("http://", url.strip_prefix("http://")?)
    };
    let at = rest.split(['/', '?', '#']).next()?;
    let (host, port) = at.split_once(':').map_or((at, None), |(h, p)| (h, Some(p)));
    let host = login(host.strip_suffix('.').unwrap_or(host))?;
    if SHARED
        .iter()
        .any(|s| host == *s || host.ends_with(&format!(".{s}")))
    {
        return None;
    }
    Some(match port {
        Some(p) => format!("{front}{host}:{}", p.parse::<u16>().ok()?),
        None => format!("{front}{host}"),
    })
}

// ---- Docker

fn image(w: &[&str]) -> Option<Vec<Kind>> {
    let (_, names) = opts(w, &["-q", "--quiet"], &[], false)?;
    let [name] = &names[..] else {
        return None;
    };
    if !plain(name, "._/:-") {
        return None;
    }
    let (dir, last) = name.rsplit_once('/').unwrap_or(("", name));
    let last = last.split(':').next().filter(|l| !l.is_empty())?;
    let site = dir.split('/').next().unwrap_or("");
    let to = match dir {
        "" => format!("docker.io/library/{last}"),
        _ if site.contains(['.', ':']) || site == "localhost" => format!("{dir}/{last}"),
        _ => format!("docker.io/{dir}/{last}"),
    };
    Some(vec![Kind::new(Act::ImagePush, to, "")])
}

fn volumes(w: &[&str]) -> Option<Vec<Kind>> {
    let (_, names) = opts(w, &["-f", "--force"], &[], false)?;
    names
        .iter()
        .map(|n| plain(n, "._-").then(|| Kind::new(Act::VolumeDelete, *n, "")))
        .collect()
}

// ---- A connector's tool

/// The kind of `mcp_call` item `p`: its server's tool, when `/mcp allow` could free it (S-84),
/// with the MCP folder at `root`.
pub(crate) fn tool(root: &Path, p: &Pending) -> Option<Kind> {
    use crate::mcp;
    let s = |k: &str| p.args[k].as_str();
    let (server, name) = (s("server")?, s("tool")?);
    let (t, unlisted) = mcp::tool_now(root, server, name)?;
    if mcp::kept_now(root, p).is_some() || crate::manage::allow_refused(&t, unlisted).is_some() {
        return None;
    }
    let mut k = Kind::new(Act::Tool, server, name);
    k.from = mcp::load_state(root, server)?.package;
    Some(k)
}
