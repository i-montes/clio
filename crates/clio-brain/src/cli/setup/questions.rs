//! Every question of the setup, by a fixed id, and what the person answered, in
//! `<data>/answers.json` (`docs/superpowers/specs/2026-12-09-preguntas-pendientes-design.md`). A
//! question is pending while it was never answered and what it sets up is not done already. Only
//! the decision is noted, never a secret.

use std::collections::BTreeMap;

use super::steps::{Run, Step, connected};
use crate::cli::home::{Config, Dirs};
use crate::cli::{mcp_servers, vault};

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
        id: "model",
        step: Step::Model,
        pending: |d| unanswered(d, "model") && connected(d).is_none() && vault_coming(d),
        ask: |r| r.ask_model().map(Record::new),
    },
    Question {
        id: "judge",
        step: Step::Judge,
        pending: |d| {
            unanswered(d, "judge")
                && !Config::load(d).is_ok_and(|c| c.jev.enabled)
                && vault_coming(d)
        },
        ask: |r| r.ask_judge().map(Record::new),
    },
    Question {
        id: "mcp",
        step: Step::Mcp,
        pending: |d| {
            let seen = load(d).remove("mcp").map(|r| r.seen).unwrap_or_default();
            cfg!(target_os = "linux") && offered(d).iter().any(|n| !seen.contains(n))
        },
        ask: |r| {
            // What was seen before, and every package server of the catalog: the ones offered
            // now and the ones installed (which `offered` leaves out), so a server installed and
            // later removed is not asked about again.
            let mut seen = load(&r.dirs)
                .remove("mcp")
                .map(|r| r.seen)
                .unwrap_or_default();
            for e in clio_toolhost::catalog::catalog().servers {
                if e.remote.is_none() && !seen.contains(&e.name) {
                    seen.push(e.name);
                }
            }
            r.ask_mcp().map(|a| Record {
                seen,
                ..Record::new(a)
            })
        },
    },
];

fn unanswered(d: &Dirs, id: &str) -> bool {
    !load(d).contains_key(id)
}

/// An open vault, or one the vault question would make.
fn vault_coming(d: &Dirs) -> bool {
    vault::unlocked(d).is_ok() || (QUESTIONS[0].pending)(d)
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

/// Notes `said` over what was answered, replacing the file at once (never half written). A write
/// that fails is ignored: that question is asked again.
pub fn note(dirs: &Dirs, said: Vec<(&'static str, Record)>) {
    if said.is_empty() || !dirs.data.is_dir() {
        return;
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
}

/// Clio's own pending ids, in the registry's order.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "`clio update` and `clio doctor` count them (next tasks)"
    )
)]
pub fn pending(dirs: &Dirs) -> Vec<&'static str> {
    QUESTIONS
        .iter()
        .filter(|q| (q.pending)(dirs))
        .map(|q| q.id)
        .collect()
}
