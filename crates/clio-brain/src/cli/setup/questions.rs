//! Every question of the setup, by a fixed id, and what the person answered, in
//! `<data>/answers.json` (`docs/superpowers/specs/2026-12-09-preguntas-pendientes-design.md`). A
//! question is pending while it was never answered and what it sets up is not done already. Only
//! the decision is noted, never a secret.

use std::collections::BTreeMap;
use std::process::Stdio;

use super::fetch::Pins;
use super::steps::{Run, Step, connected};
use super::text::{Lang, M, say};
use super::{Opts, Plain, Sys, run_with};
use crate::cli::home::Dirs;
use crate::cli::{mcp_servers, vault, vault_seal};

/// What the person answered, and the version of Clio that asked.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Record {
    pub answer: String,
    pub version: String,
    /// The catalog servers the `mcp` question showed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<String>,
}

impl Record {
    pub fn new(answer: impl Into<String>) -> Self {
        Self {
            answer: answer.into(),
            version: env!("CARGO_PKG_VERSION").into(),
            seen: Vec::new(),
        }
    }
}

/// One question: its step, whether it is pending, and how it is asked (`None`: nothing to note).
pub struct Question {
    pub id: &'static str,
    pub step: Step,
    pub pending: fn(&Dirs) -> bool,
    pub ask: fn(&mut Run<'_>) -> Option<Record>,
}

pub const QUESTIONS: [Question; 4] = [
    Question {
        id: "vault",
        step: Step::Vault,
        pending: |d| {
            unanswered(d, "vault")
                && d.runtime.is_some()
                && vault::state(d) == vault::State::Missing
        },
        ask: |r| r.ask_vault().map(Record::new),
    },
    Question {
        id: "vault.unattended",
        step: Step::Vault,
        pending: |d| {
            unanswered(d, "vault.unattended")
                && vault::state(d) != vault::State::Missing
                && vault_seal::available()
                && !vault_seal::sealed(d)
        },
        ask: |r| r.ask_sealed().map(Record::new),
    },
    Question {
        id: "model",
        step: Step::Model,
        pending: |d| unanswered(d, "model") && connected(d).is_none() && vault_coming(d),
        ask: |r| r.ask_model().map(Record::new),
    },
    Question {
        id: "mcp",
        step: Step::Mcp,
        pending: |d| {
            let seen = load(d).remove("mcp").map(|r| r.seen).unwrap_or_default();
            cfg!(target_os = "linux") && offered(d).iter().any(|n| !seen.contains(n))
        },
        ask: |r| {
            let seen = catalog_seen(&r.dirs);
            r.ask_mcp().map(|a| Record {
                seen,
                ..Record::new(a)
            })
        },
    },
];

/// What the `mcp` question has seen once it is answered: what was seen before, and every package
/// server of the catalog (the ones offered now and the ones installed, which `offered` leaves out),
/// so a server installed and later removed is not asked about again.
pub fn catalog_seen(d: &Dirs) -> Vec<String> {
    let mut seen = load(d).remove("mcp").map(|r| r.seen).unwrap_or_default();
    for e in clio_toolhost::catalog::catalog().servers {
        if e.remote.is_none() && !seen.contains(&e.name) {
            seen.push(e.name);
        }
    }
    seen
}

fn unanswered(d: &Dirs, id: &str) -> bool {
    !load(d).contains_key(id)
}

/// An open vault, or one the vault question would make.
fn vault_coming(d: &Dirs) -> bool {
    vault::unlocked(d).is_ok() || QUESTIONS.iter().any(|q| q.id == "vault" && (q.pending)(d))
}

fn offered(d: &Dirs) -> Vec<String> {
    mcp_servers::offered(d)
        .into_iter()
        .map(|e| e.name)
        .collect()
}

fn path(d: &Dirs) -> std::path::PathBuf {
    d.data.join("answers.json")
}

/// What was answered; a missing file, or one it cannot read, is nothing answered.
pub fn load(dirs: &Dirs) -> BTreeMap<String, Record> {
    std::fs::read_to_string(path(dirs))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// The vault's passphrase was generated for the person (a new install) and they have not seen it
/// (`clio vault recovery`): the sealed copy is the only one.
pub fn phrase_unseen(dirs: &Dirs) -> bool {
    let said = load(dirs);
    let is = |id: &str, v: &str| said.get(id).is_some_and(|r| r.answer == v);
    is("vault.phrase", "generated") && !is("vault.recovery", "seen")
}

/// `answers.json` exists but cannot be read: what it says (a generated passphrase not yet seen)
/// is unknown, so whoever guards the only copy must not take that for "nothing generated".
pub fn answers_unreadable(dirs: &Dirs) -> bool {
    match std::fs::read_to_string(path(dirs)) {
        Ok(t) => serde_json::from_str::<BTreeMap<String, Record>>(&t).is_err(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// A new install's first day is not over (`first_day = "pending"`, set by `clio setup --fresh`).
pub fn first_day_pending(dirs: &Dirs) -> bool {
    load(dirs)
        .get("first_day")
        .is_some_and(|r| r.answer == "pending")
}

/// Most openings a pending first day is presented at (S-72): past them it is over, with no offer.
pub const FIRST_DAY_OPENS: u32 = 5;

/// answers.json's note that the first day's offer was shown (`yes`), or will not come (`skipped`,
/// or `already-on`: bypass was on when the first day ended).
pub const BYPASS_OFFERED: &str = "bypass.offered";

/// An opening about to present the pending first day: counted, and whether it may. Past
/// `FIRST_DAY_OPENS` the first day is over with no offer (the person still has `/bypass on`);
/// a count that cannot be noted does not present.
pub fn first_day_open(dirs: &Dirs) -> bool {
    const OPENS: &str = "first_day.opens";
    let n = load(dirs)
        .get(OPENS)
        .and_then(|r| r.answer.parse::<u32>().ok())
        .unwrap_or(0)
        + 1;
    if n > FIRST_DAY_OPENS {
        note(
            dirs,
            vec![
                ("first_day", Record::new("done")),
                (BYPASS_OFFERED, Record::new("skipped")),
            ],
        );
        return false;
    }
    try_note(dirs, vec![(OPENS, Record::new(n.to_string()))]).is_ok()
}

/// Notes `said` over what was answered, replacing the file at once (never half written). A write
/// that fails is ignored: that question is asked again.
pub fn note(dirs: &Dirs, said: Vec<(&'static str, Record)>) {
    let _ = try_note(dirs, said);
}

/// `note`, saying why nothing was written when the file is there and cannot be read: replacing it
/// would lose what the guards read (a generated passphrase not yet seen).
pub fn try_note(dirs: &Dirs, said: Vec<(&'static str, Record)>) -> Result<(), String> {
    if said.is_empty() || !dirs.data.is_dir() {
        return Ok(());
    }
    if answers_unreadable(dirs) {
        return Err(format!(
            "{} cannot be read, so nothing was noted in it: fix or restore it",
            path(dirs).display()
        ));
    }
    let mut all = load(dirs);
    all.extend(said.into_iter().map(|(id, r)| (id.to_owned(), r)));
    let tmp = dirs.data.join("answers.json.tmp");
    if let Ok(json) = serde_json::to_vec_pretty(&all)
        && crate::cli::write_private(&tmp, &json).is_ok()
        && std::fs::rename(&tmp, path(dirs)).is_err()
    {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(())
}

/// Clio's own pending ids, in the registry's order.
pub fn pending(dirs: &Dirs) -> Vec<&'static str> {
    QUESTIONS
        .iter()
        .filter(|q| (q.pending)(dirs))
        .map(|q| q.id)
        .collect()
}

/// The pieces Clio installs, each at `~/.local/bin/<name>`; each has its own pending questions.
// shortcut: every piece gets clio-memory's variables; a second piece brings its own
const PIECES: [&str; 1] = ["clio-memory"];

fn piece_bin(dirs: &Dirs, name: &str) -> std::path::PathBuf {
    dirs.home.join(".local/bin").join(name)
}

fn is_id(l: &str) -> bool {
    (1..=64).contains(&l.len())
        && l.bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
}

/// How many questions the pieces have pending: the ids `<piece> setup --pending` prints. A piece
/// that does not start, does not exit 0 (clio-memory 0.15 exits 2) or takes over 5 s counts 0.
pub fn count_pieces(dirs: &Dirs) -> usize {
    PIECES
        .iter()
        .map(|name| count_piece(dirs, &piece_bin(dirs, name)))
        .sum()
}

fn count_piece(dirs: &Dirs, bin: &std::path::Path) -> usize {
    use std::io::Read;
    use std::time::{Duration, Instant};
    let Ok(mut child) = clio_core::child::command(bin)
        .args(["setup", "--pending"])
        .env("CLIO_MEMORY_DATA", &dirs.data)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return 0;
    };
    // Read aside, and only so far: what the piece left running may hold its output open.
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = out.take(64 * 1024).read_to_end(&mut b);
            let _ = tx.send(b);
        });
    }
    let end = Instant::now() + Duration::from_secs(5);
    let exited = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st.success()),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                // Not reaped yet, so its pid is still its group's (`child::command`): what it
                // started goes with it.
                if let Some(pid) = i32::try_from(child.id())
                    .ok()
                    .and_then(rustix::process::Pid::from_raw)
                {
                    let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    if exited != Some(true) {
        return 0;
    }
    rx.recv_timeout(end.saturating_duration_since(Instant::now()))
        .map_or(0, |b| {
            String::from_utf8_lossy(&b)
                .lines()
                .filter(|l| is_id(l))
                .count()
        })
}

/// Lets each piece with pending questions ask them (`<piece> setup --ask`) at this terminal, as
/// the person: clio-memory takes `clio` for an agent. The caller checks there is a terminal.
pub fn ask_pieces(dirs: &Dirs) {
    for name in PIECES {
        let bin = piece_bin(dirs, name);
        if count_piece(dirs, &bin) > 0 {
            let _ = clio_core::child::command_foreground(&bin)
                .args(["setup", "--ask"])
                .env("CLIO_MEMORY_DATA", &dirs.data)
                .env("CLIO_MEMORY_AS_PERSON", "1")
                .stdin(Stdio::inherit())
                .status();
        }
    }
}

/// After `clio update`'s steps: at a terminal, Clio's pending questions, applied with the setup's
/// steps (an update's own work, the catalog's newer versions and the timer, is not done again),
/// then the rest (`tell_rest`). Whether a step that applied an answer failed.
pub fn after_update(dirs: &Dirs, lang: Lang, terminal: bool) -> bool {
    let mut failed = false;
    let mut left = None;
    if terminal && let Ok(opts) = Opts::here() {
        let mut ui = Plain::new(lang, vec![]);
        ui.asks = true;
        let (steps, answers) = {
            let mut r = run_with(
                dirs,
                lang,
                Sys::from_env(),
                Pins::from_env(),
                opts.clone(),
                &mut ui,
            );
            let steps = r.ask_pending();
            (steps, std::mem::take(&mut r.answers))
        };
        ui.rows = steps
            .iter()
            .map(|s| s.label().get(lang).to_owned())
            .collect();
        let mut r = run_with(dirs, lang, Sys::from_env(), Pins::from_env(), opts, &mut ui);
        r.answers = answers;
        r.all(&steps);
        r.sign_in(&steps);
        failed = r.failed;
        // What keeps the chat from starting first.
        left = r.blocked.or(r.left);
    }
    tell_rest(dirs, lang, terminal, left, &mut std::io::stdout());
    failed
}

/// At a terminal each piece's questions, then the one thing left, as `clio setup --yes` says it.
/// Always last: how many questions are left, when any are.
pub(super) fn tell_rest(
    dirs: &Dirs,
    lang: Lang,
    terminal: bool,
    left: Option<M>,
    out: &mut dyn std::io::Write,
) {
    if terminal {
        ask_pieces(dirs);
    }
    if let Some(m) = left {
        let _ = writeln!(out, "{}", say(&M::DoneLeft.fill(lang, &[m.get(lang)])));
    }
    let n = pending(dirs).len() + count_pieces(dirs);
    if n > 0 {
        let _ = writeln!(
            out,
            "{}",
            say(&M::QuestionsLeft.fill(lang, &[&n.to_string()]))
        );
    }
}
