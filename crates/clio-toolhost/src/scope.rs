//! An agent service's scope (S-78), held by its tool host (`--child write --scope <file>`): on top
//! of a writing child's rules, it reads only its declared folders, writes only its write folders,
//! its commands have no network and change nothing, and it calls only its own web tools, within
//! its cap. Nobody is there to say yes: what would wait for the person is refused. Each refusal
//! is noted in the tool host's run folder (`REFUSED_FILE`), for the run's report.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::services::{Manifest, TREE_DEPTH, tree_refused, web_entry_ok};

pub const OUTSIDE: &str = "outside this service's scope";
pub const AGENT_CANNOT_ASK: &str =
    "nobody is here to say yes: this was not run; say in your report what is left for the person";
/// The longest arguments of one web call, as JSON.
pub const MAX_WEB_ARGS: usize = 2048;
/// In the tool host's run folder: one refusal a line.
pub const REFUSED_FILE: &str = "refused.jsonl";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub name: String,
    pub reads: Vec<PathBuf>,
    pub writes: Vec<PathBuf>,
    /// `server.tool` or `server.*`.
    pub web: Vec<String>,
    pub web_calls: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Refusal {
    pub tool: String,
    pub what: String,
    pub why: String,
}

impl Scope {
    /// The scope file the person's `clio` wrote: whole, its paths absolute, its web entries valid.
    pub fn load(p: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let s: Self = serde_json::from_str(&text).map_err(|e| format!("scope: {e}"))?;
        if let Some(r) = s.reads.iter().chain(&s.writes).find(|r| !r.is_absolute()) {
            return Err(format!("scope: {} is not an absolute path", r.display()));
        }
        if let Some(w) = s.web.iter().find(|w| !web_entry_ok(w)) {
            return Err(format!("scope: «{w}» is not server.tool or server.*"));
        }
        Ok(s)
    }

    /// An agent service's scope; `None` for a command service.
    pub fn of(m: &Manifest) -> Option<Self> {
        let a = m.agent.as_ref()?;
        Some(Self {
            name: m.name.clone(),
            reads: m.reads.iter().map(PathBuf::from).collect(),
            writes: m.writes.iter().map(PathBuf::from).collect(),
            web: a.web.clone(),
            web_calls: a.limits.web_calls,
        })
    }

    /// Why a file tool on `real` (where the path really lands, links resolved) is refused, if it
    /// is: a read under `reads`, `writes` or `skills`, a write only under `writes`; never a name
    /// under the folder that starts with a dot, nor on a write a package folder, nor a new path
    /// the folder's own check would refuse at the next run (what loads code by itself, past its
    /// levels or its entries).
    pub fn file_refused(&self, real: &Path, write: bool, skills: Option<&Path>) -> Option<String> {
        let roots: Vec<&Path> = if write {
            self.writes.iter().map(PathBuf::as_path).collect()
        } else {
            self.reads
                .iter()
                .chain(&self.writes)
                .map(PathBuf::as_path)
                .chain(skills)
                .collect()
        };
        let mut why = None;
        for root in roots {
            let root = crate::host::real(root).unwrap_or_else(|| root.to_path_buf());
            let Ok(under) = real.strip_prefix(&root) else {
                continue;
            };
            let names: Vec<String> = under
                .components()
                .filter_map(|c| match c {
                    Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect();
            let refused = if names.iter().any(|n| n.starts_with('.')) {
                Some(
                    "a name that starts with a dot holds settings or code that load by themselves"
                        .to_owned(),
                )
            } else if write
                && names
                    .iter()
                    .any(|n| matches!(n.as_str(), "node_modules" | "pyvenv.cfg"))
            {
                Some("a package folder loads code by itself".to_owned())
            } else if write && !root.is_dir() {
                // Its folder went since the run began: never made again by a write.
                Some(format!("{} is no longer there", root.display()))
            } else if write && fs::symlink_metadata(real).is_err() {
                // What the folder's check accepts at the next run, the new path included: no
                // deeper than its levels, nor past its entries with the folders made above it.
                let made = real
                    .ancestors()
                    .take_while(|a| *a != root)
                    .filter(|a| fs::symlink_metadata(a).is_err())
                    .count();
                if names.len() > TREE_DEPTH {
                    Some(format!(
                        "deeper than a write folder may hold ({TREE_DEPTH} levels)"
                    ))
                } else {
                    tree_refused(&root, made)
                }
            } else {
                None
            };
            // Allowed under one folder is allowed.
            why = Some(refused?);
        }
        let why = why.unwrap_or_else(|| {
            format!(
                "{} is not under its {} folders",
                real.display(),
                if write { "write" } else { "declared" }
            )
        });
        Some(format!("{OUTSIDE}: {why}"))
    }

    /// Whether `server.tool` is one of its web tools.
    pub fn web_allows(&self, server: &str, tool: &str) -> bool {
        self.web.iter().any(|w| {
            w.split_once('.')
                .is_some_and(|(s, t)| s == server && (t == "*" || t == tool))
        })
    }
}

/// Appends `r` as one JSON line to `<run_dir>/refused.jsonl` (0600). A line that cannot be
/// written is said on standard error: the refusal stands either way.
pub fn note_refusal(run_dir: &Path, r: &Refusal) {
    let line = serde_json::to_string(r).unwrap_or_default();
    let wrote = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(run_dir.join(REFUSED_FILE))
        .and_then(|mut f| f.write_all(format!("{line}\n").as_bytes()));
    if let Err(e) = wrote {
        eprintln!("clio-toolhost: a refusal could not be noted: {e}");
    }
}

/// The refusals noted in `run_dir`, oldest first.
pub fn refusals(run_dir: &Path) -> Vec<Refusal> {
    fs::read_to_string(run_dir.join(REFUSED_FILE))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}
