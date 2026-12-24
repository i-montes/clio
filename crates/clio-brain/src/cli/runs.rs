//! A run: `clio run`, `diff`, `runs` and `show`. Everything of a run lives in
//! `~/.local/share/clio/runs/<id>/`:
//! `sandbox/` (the copy the agent worked on), `manifest.json` (hash of each copied file),
//! `meta.json`, `contract.json`, `effects.jsonl`, `transcript.json`, `report.json`,
//! `summary.json`, and later `backup/` and `applied.json`.
//!
//! The work is split so the plain commands and the TUI share it: `prepare` (validate, scan, copy),
//! `execute` (the agent, then the files of the run), and readers (`RunInfo`, `list_info`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use clio_brain::agent::{AgentConfig, AgentLoop, CommandModel, Event, MemoryInput, Observer};
use clio_brain::control::OutputFilter;
use clio_brain::memory_link::{EmbedModel, MemoryLink, RunFacts};
use clio_brain::pi::launch::Secret;
use clio_brain::pi::text;
use clio_core::SystemClock;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::debug::{self, DebugCtl, Tee};
use super::diff::file_diff;
use super::home::{Config, Dirs, cap};
use super::tui::sanitize;
use super::ui::{self, Style, clip, pad};
use super::usage::{self, RunLimits, RunUsage};
use super::words::pick;
use super::work::{self, Change, Kind, Scan};
use super::{Res, io_err, mkdir_private, now_ms, stamp, write_private};
use crate::tr;

pub struct Run {
    pub id: String,
    pub path: PathBuf,
}

#[derive(Serialize, Deserialize)]
pub struct Meta {
    pub id: String,
    pub workspace: String,
    pub instruction: String,
    pub created_ms: i64,
    /// A host-mode session: no copy, the tools acted on the machine (`workspace` is the home).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host: bool,
    /// A renewed conversation (`Target::Next`): the Pi file of the session it goes on from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    /// The channel the session is in (its key, S-90); none: `principal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
}

impl Meta {
    /// The channel's key: `principal` when it names none, or none that could be one.
    pub fn channel(&self) -> &str {
        self.channel
            .as_deref()
            .filter(|c| clio_toolhost::channels::valid_name(c))
            .unwrap_or(clio_toolhost::channels::MAIN)
    }
}

impl Run {
    pub fn sandbox(&self) -> PathBuf {
        self.path.join("sandbox")
    }

    pub fn meta(&self) -> Res<Meta> {
        read_json(&self.path.join("meta.json"))
    }

    pub fn manifest(&self) -> Res<BTreeMap<String, String>> {
        read_json(&self.path.join("manifest.json"))
    }
}

pub fn read_json<T: for<'a> Deserialize<'a>>(p: &Path) -> Res<T> {
    let text = std::fs::read_to_string(p).map_err(|e| io_err(p, &e))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))
}

pub fn write_json<T: Serialize>(p: &Path, v: &T) -> Res<()> {
    let text = serde_json::to_string_pretty(v).map_err(|e| e.to_string())?;
    write_private(p, text.as_bytes())
}

/// A run by exact id or unique prefix. The text never becomes a path: only listed names do.
pub fn resolve(dirs: &Dirs, id: &str) -> Res<Run> {
    let names = run_ids(dirs)?;
    let hits: Vec<&String> = names.iter().filter(|n| n.starts_with(id)).collect();
    let pick = names.iter().find(|n| *n == id).or(match hits.as_slice() {
        [one] => Some(*one),
        _ => None,
    });
    match pick {
        Some(n) if !id.is_empty() => Ok(Run {
            id: n.clone(),
            path: dirs.runs.join(n),
        }),
        _ if hits.len() > 1 => Err(tr!(
            "{id:?} coincide con {} corridas; da más del id",
            "{id:?} matches {} runs; give more of the id",
            hits.len()
        )),
        _ => Err(tr!(
            "no hay ninguna corrida {id:?} (mira `clio runs`)",
            "there is no run {id:?} (see `clio runs`)"
        )),
    }
}

/// Newest first.
pub(crate) fn run_ids(dirs: &Dirs) -> Res<Vec<String>> {
    let mut v: Vec<String> = match std::fs::read_dir(&dirs.runs) {
        Ok(rd) => rd
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(io_err(&dirs.runs, &e)),
    };
    v.sort_by(|a, b| b.cmp(a));
    Ok(v)
}

pub fn letter(k: Kind) -> char {
    match k {
        Kind::Modified => 'M',
        Kind::Created => 'A',
        Kind::Deleted => 'D',
    }
}

/// Everything about a run that ends up in `summary.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RunSummary {
    pub id: String,
    pub workspace: String,
    pub instruction: String,
    /// The `Debug` form of `Ending`: `Final`, `Stopped(Steps)`, `Cancelled`, ...
    pub ending: String,
    pub level: String,
    pub steps: u32,
    pub elapsed_ms: i64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_micro: u64,
    pub denied: u32,
    pub protocol_errors: u32,
    pub tainted: bool,
    pub contract_state: Option<String>,
    pub modified: Vec<String>,
    pub created: Vec<String>,
    pub deleted: Vec<String>,
    pub excluded_secrets: Vec<String>,
    pub final_message: Option<String>,
    pub pending: Vec<String>,
    /// What the memory did in this run; `None` for a run from before the memory existed.
    pub memory: Option<RunMemory>,
}

/// What the memory did in one run: what it recalled (ids, for feedback) and what it saved.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RunMemory {
    pub recalled: Vec<i64>,
    pub abstained: bool,
    pub saved: Vec<i64>,
    pub pending: usize,
    pub rejected: Vec<String>,
    /// The one discreet line for the closing panel.
    pub line: String,
    /// About the embedding model, when it is not in use.
    pub note: Option<String>,
}

impl RunSummary {
    pub fn files(&self) -> usize {
        self.modified.len() + self.created.len() + self.deleted.len()
    }

    /// Changed files as (letter, path), in the order M, A, D.
    pub fn changed(&self) -> Vec<(char, &str)> {
        let mut out = Vec::new();
        out.extend(self.modified.iter().map(|p| ('M', p.as_str())));
        out.extend(self.created.iter().map(|p| ('A', p.as_str())));
        out.extend(self.deleted.iter().map(|p| ('D', p.as_str())));
        out
    }

    pub fn succeeded(&self) -> bool {
        self.ending == "Final"
    }
}

/// Plain words for an `Ending` in its `Debug` form.
pub fn ending_label(ending: &str) -> String {
    match ending {
        "Final" => "finished".into(),
        "Cancelled" => "cancelled".into(),
        "NeedsApproval" => "needs your approval".into(),
        e if e.starts_with("Stopped(") => match e {
            "Stopped(Steps)" => "stopped: step limit".into(),
            "Stopped(Time)" => "stopped: time limit".into(),
            "Stopped(Cost)" | "Stopped(DayCost)" => "stopped: cost limit".into(),
            "Stopped(Repeats)" => "stopped: it repeated the same action".into(),
            "Stopped(Retries)" => "stopped: too many retries".into(),
            other => format!("stopped ({other})"),
        },
        e if e.starts_with("ModelError") => "the model failed".into(),
        other => other.to_lowercase(),
    }
}

/// What a person sees about a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Applied,
    Undone,
    Pending,
    NoChanges,
    Failed,
    Cancelled,
    Incomplete,
}

impl Status {
    /// Stable word for scripts (`--json`).
    pub fn code(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Undone => "undone",
            Self::Pending => "pending_review",
            Self::NoChanges => "no_changes",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Incomplete => "incomplete",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Applied => pick("aplicada", "applied"),
            Self::Undone => pick("deshecha", "undone"),
            Self::Pending => pick("por revisar", "pending review"),
            Self::NoChanges => pick("sin cambios", "no changes"),
            Self::Failed => pick("falló", "failed"),
            Self::Cancelled => pick("cancelada", "cancelled"),
            Self::Incomplete => pick("incompleta", "incomplete"),
        }
    }

    fn paint(self, st: Style, s: &str) -> String {
        match self {
            Self::Applied => st.green(s),
            Self::Pending => st.yellow(s),
            Self::Failed | Self::Incomplete => st.red(s),
            Self::Undone | Self::NoChanges | Self::Cancelled => st.dim(s),
        }
    }
}

/// A run as the list and the screens show it. Tolerant: a half-written run still loads.
#[derive(Debug, Clone)]
pub struct RunInfo {
    pub id: String,
    pub status: Status,
    pub instruction: String,
    pub workspace: String,
    pub created_ms: Option<i64>,
    pub summary: Option<RunSummary>,
}

impl RunInfo {
    pub fn files(&self) -> usize {
        self.summary.as_ref().map_or(0, RunSummary::files)
    }

    pub fn load(run: &Run) -> Self {
        let summary: Option<RunSummary> = read_json(&run.path.join("summary.json")).ok();
        let meta = run.meta().ok();
        let status = if run.path.join("applied.json").exists() {
            Status::Applied
        } else if run.path.join("undone.json").exists() {
            Status::Undone
        } else {
            match &summary {
                None => Status::Incomplete,
                Some(s) if s.ending == "Cancelled" => Status::Cancelled,
                Some(s) if !s.succeeded() => Status::Failed,
                Some(s) if s.files() == 0 => Status::NoChanges,
                Some(_) => Status::Pending,
            }
        };
        Self {
            id: run.id.clone(),
            status,
            instruction: meta
                .as_ref()
                .map(|m| m.instruction.clone())
                .unwrap_or_default(),
            workspace: meta
                .as_ref()
                .map(|m| m.workspace.clone())
                .unwrap_or_default(),
            created_ms: meta.map(|m| m.created_ms),
            summary,
        }
    }

    pub(crate) fn json(&self) -> Value {
        json!({
            "id": self.id,
            "status": self.status.code(),
            "ending": self.summary.as_ref().map(|s| s.ending.clone()),
            "files": self.files(),
            "instruction": self.instruction,
            "workspace": self.workspace,
            "created_ms": self.created_ms,
        })
    }
}

/// The newest `limit` runs (all when `None`).
pub fn list_info(dirs: &Dirs, limit: Option<usize>) -> Res<Vec<RunInfo>> {
    Ok(run_ids(dirs)?
        .into_iter()
        .take(limit.unwrap_or(usize::MAX))
        .map(|id| {
            let path = dirs.runs.join(&id);
            RunInfo::load(&Run { id, path })
        })
        .collect())
}

pub struct RunOpts {
    pub workspace: PathBuf,
    pub max_steps: Option<u32>,
    pub allow_broad: bool,
    pub instruction: String,
    /// Resolve the key of the adapter inside Clio. A Pi chat sends its own key to Pi and runs no
    /// adapter, so it asks for none: one vault round trip and one copy of the key fewer.
    pub adapter_key: bool,
}

/// A run that is validated and copied, ready for the agent.
pub struct Prepared {
    pub id: String,
    pub path: PathBuf,
    pub ws: PathBuf,
    pub scan: Scan,
    pub max_steps: u32,
    pub max_seconds: u64,
    pub max_cost_micro: u64,
    /// The model's context window in tokens, and whether the catalog knew it.
    pub window: u64,
    pub window_known: bool,
    /// Knows the model's API key.
    scrubber: clio_vault::Scrubber,
    manifest: BTreeMap<String, String>,
    cfg: Config,
    prompt: String,
    prompt_name: String,
    /// `~/.local/share/clio` and the embedding model directory (when it is on disk).
    data: PathBuf,
    model: Arc<EmbedModel>,
    /// The jail was proven: `run_tests` is offered.
    pub jail: bool,
    pub jail_note: String,
    program: String,
    /// The model key, for the adapter inside Clio only.
    key: Option<Secret>,
}

/// A run id: the second it started and four random hex digits, asking `taken` until one is free.
/// The suffix used to come from the millisecond and the process id, and two runs in the same
/// second (a script, a test) sometimes got the same one and the second failed.
fn unique_id(started: i64, taken: &dyn Fn(&str) -> bool) -> Res<String> {
    for _ in 0..16 {
        let id = format!("{}-{:04x}", stamp(started), random_u16());
        if !taken(&id) {
            return Ok(id);
        }
    }
    Err("could not find a free id for the run; try again".into())
}

fn random_u16() -> u16 {
    use std::io::Read;
    let mut b = [0u8; 2];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .is_ok()
    {
        return u16::from_le_bytes(b);
    }
    // An id is not a secret, it only has to differ: the clock and the pid will do without urandom.
    let mixed = now_ms().rem_euclid(65_536) ^ i64::from(std::process::id() & 0xffff);
    u16::try_from(mixed).unwrap_or(0)
}

/// A host-mode session's run folder: `meta.json` only, no copy and no manifest. Returns its id.
pub fn prepare_host(dirs: &Dirs, instruction: &str) -> Res<String> {
    let started = now_ms();
    let id = unique_id(started, &|c| dirs.runs.join(c).exists())?;
    let path = dirs.runs.join(&id);
    mkdir_private(&path)?;
    write_json(
        &path.join("meta.json"),
        &Meta {
            id: id.clone(),
            workspace: dirs.home.display().to_string(),
            instruction: instruction.into(),
            created_ms: started,
            host: true,
            previous: None,
            channel: None,
        },
    )?;
    Ok(id)
}

/// How old a run folder may get before a new session clears it away.
const KEEP_MS: i64 = 14 * 24 * 3600 * 1000;

/// Removes the run folders untouched for 14 days that hold nothing pending: a copy that was
/// applied or has no differences, a host session with no action waiting for the person and in
/// no channel's chain (`channels::kept_runs`: a channel is one conversation, and only deleting it
/// clears its sessions). Best effort: what cannot be checked or removed stays, and is said in
/// what this returns.
pub fn clean_old(dirs: &Dirs, now: i64) -> Vec<String> {
    let waiting: Vec<String> = super::pending::waiting(dirs)
        .into_iter()
        .map(|p| p.run)
        .collect();
    let mut failed = Vec::new();
    // Looked up only once an old host run is found: it lists Pi's sessions.
    let mut chains: Option<std::collections::HashSet<String>> = None;
    for id in run_ids(dirs).unwrap_or_default() {
        let run = Run {
            path: dirs.runs.join(&id),
            id,
        };
        // Its newest top-level file (a reopened session writes its log there), or in `toolhost/`
        // (a host session in use appends to `changes.jsonl` and adds `backups/N`).
        let last = [run.path.clone(), run.path.join("toolhost")]
            .iter()
            .flat_map(std::fs::read_dir)
            .flatten()
            .flatten()
            .filter_map(|e| e.metadata().ok()?.modified().ok())
            .max()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(now, |d| i64::try_from(d.as_millis()).unwrap_or(now));
        if now - last < KEEP_MS {
            continue;
        }
        let Ok(meta) = run.meta() else { continue };
        let done = if meta.host {
            !waiting.contains(&run.id)
                && !chains
                    .get_or_insert_with(|| super::channels::kept_runs(dirs))
                    .contains(&run.id)
        } else {
            super::sessions::unapplied_changes(&run) == Some(0)
        };
        if done && let Err(e) = std::fs::remove_dir_all(&run.path) {
            failed.push(format!("could not delete {}: {e}", run.path.display()));
        }
    }
    failed
}

/// Validates the workspace, scans it and makes the copy. Nothing of the original is touched.
pub fn prepare(dirs: &Dirs, o: &RunOpts) -> Res<Prepared> {
    let mut cfg = Config::load(dirs)?;
    // From here on the command is the one that runs (the built-in adapter resolved to its copy).
    cfg.model.command = cfg.model_command(dirs)?;
    let key = if o.adapter_key {
        cfg.model_key(dirs, &cfg.model.command)?
    } else {
        None
    };
    let ws = work::validate(&o.workspace, dirs)?;
    let (mf, mb) = if o.allow_broad {
        (u64::MAX, u64::MAX)
    } else {
        (cfg.workspace.max_files, cfg.workspace.max_bytes)
    };
    let scan = work::scan(&ws, mf, mb)?;
    let jail = super::jail::status();
    let (prompt_name, prompt) = cfg.prompt_text(dirs, jail.ready())?;
    let program = cfg
        .model
        .command
        .first()
        .ok_or("config: model.command is empty (check ~/.config/clio/config.json)")?
        .clone();
    let started = now_ms();
    let id = unique_id(started, &|c| dirs.runs.join(c).exists())?;
    let path = dirs.runs.join(&id);
    mkdir_private(&path)?;
    let manifest = work::copy_tree(&ws, &scan.files, &path.join("sandbox"))?;
    write_json(&path.join("manifest.json"), &manifest)?;
    write_json(
        &path.join("meta.json"),
        &Meta {
            id: id.clone(),
            workspace: ws.display().to_string(),
            instruction: o.instruction.clone(),
            created_ms: started,
            host: false,
            previous: None,
            channel: None,
        },
    )?;
    let (window, window_known) = usage::window_for(dirs, &cfg.model.provider, &cfg.model.model);
    Ok(Prepared {
        max_steps: o.max_steps.unwrap_or(cfg.limits.max_steps),
        max_seconds: cfg.limits.max_seconds,
        max_cost_micro: cfg.limits.max_cost_micro_usd,
        window,
        window_known,
        scrubber: debug::scrubber(dirs),
        id,
        path,
        ws,
        scan,
        manifest,
        cfg,
        prompt,
        prompt_name,
        jail: jail.ready(),
        jail_note: jail.summary(),
        program,
        key,
        data: dirs.data.clone(),
        model: clio_brain::memory_daemon::shared(&dirs.data, EmbedModel::of_home(&dirs.home)),
    })
}

/// Runs the agent in the copy and writes the files of the run. `observer` sees every step (its
/// events are scrubbed first); `cancel` set to true ends the run after the step in progress (the
/// run is kept as cancelled). `dbg` says whether to write `debug.log` (and print on stderr).
pub fn execute(
    p: &Prepared,
    instruction: &str,
    observer: Box<dyn Observer>,
    cancel: Option<Arc<AtomicBool>>,
    dbg: &DebugCtl,
) -> Res<RunSummary> {
    let (cfg, path, id) = (&p.cfg, &p.path, &p.id);
    let mut acfg = AgentConfig::new(id, &p.prompt, path);
    acfg.prompt_version.clone_from(&p.prompt_name);
    acfg.run_tests = p.jail;
    acfg.budget.max_steps = p.max_steps;
    acfg.budget.max_ms =
        i64::try_from(cfg.limits.max_seconds.saturating_mul(1000)).unwrap_or(i64::MAX);
    acfg.budget.max_cost_micro = cap(cfg.limits.max_cost_micro_usd);
    acfg.price_in_micro_per_mtok = cfg.model.price_in_micro_per_mtok;
    acfg.price_out_micro_per_mtok = cfg.model.price_out_micro_per_mtok;
    // The person typed this instruction in this terminal; that is the approval a level-3 contract needs.
    acfg.person_approves_long = true;
    let mut agent = AgentLoop::new(
        Arc::new(SystemClock),
        acfg,
        &path.join("sandbox"),
        &path.join("scratch"),
    )?;
    let scrubber = p.scrubber.clone();
    agent.scrubber = Some(scrubber.clone());
    agent.filter = Some(Box::new(Plain));
    let used = Arc::new(Mutex::new(RunUsage::new(
        p.window,
        p.window_known,
        RunLimits {
            max_steps: p.max_steps,
            max_seconds: p.max_seconds,
            max_cost_micro: p.max_cost_micro,
        },
    )));
    agent.observer = Box::new(Tee::new(
        observer,
        used.clone(),
        scrubber,
        dbg.clone(),
        path.join("debug.log"),
    ));
    agent.debug = Some(dbg.on.clone());
    agent.cancel = cancel;
    // Memory, at the start: the fixed blocks and what is relevant, as data. A memory that cannot
    // be opened never stops a run.
    let mut run_memory = RunMemory::default();
    // Nothing active, nothing to recall: the model is not even loaded then.
    let anything = MemoryLink::open_read(&p.data, &EmbedModel::none())
        .ok()
        .flatten()
        .is_some_and(|l| l.counts().is_ok_and(|c| c.0 > 0));
    let recall_from = if anything {
        MemoryLink::open_read(&p.data, &p.model)
    } else {
        Ok(None)
    };
    match recall_from {
        Ok(Some(link)) => {
            run_memory.note = link.note();
            let r = link.recall_for(instruction, &p.scrubber);
            run_memory.recalled.clone_from(&r.ids);
            run_memory.abstained = r.abstained;
            let mut lines = r.debug.clone();
            lines.extend(link.note());
            agent.observer.event(&Event::Memory {
                title: format!("recalled {} memory(ies)", r.items),
                lines,
            });
            if r.items > 0 {
                agent.memory = Some(MemoryInput {
                    text: r.text,
                    items: r.items,
                });
            }
        }
        Ok(None) => {}
        Err(e) => agent.observer.event(&Event::Memory {
            title: "the memory could not be opened".into(),
            lines: vec![p.scrubber.scrub(&e)],
        }),
    }
    let mut model = CommandModel::new(&p.program, &cfg.model.command[1..], &cfg.model.model);
    model.ledger = Some(usage::ledger(&p.data, &cfg.model, "run", id));
    if let Some(k) = &p.key {
        model = model.with_key(k.clone());
    }
    let mut outcome = agent.run(&mut model, instruction)?;
    // What the model said can carry a secret it was shown or made up: scrub what is saved and shown.
    // ...and what it said is shown on a terminal: no escape sequences or hidden characters either.
    let scrub = |t: &str| text::data(&p.scrubber.scrub(t));
    outcome.final_message = outcome.final_message.as_deref().map(scrub);
    for m in &mut outcome.transcript {
        m.content = scrub(&m.content);
    }
    for l in outcome
        .report
        .pending
        .iter_mut()
        .chain(&mut outcome.report.done)
    {
        *l = scrub(l);
    }

    work::lock_down(path)?;
    let usage = used.lock().map(|u| u.clone()).unwrap_or_default();
    write_json(&path.join("usage.json"), &usage)?;
    write_json(&path.join("transcript.json"), &outcome.transcript)?;
    write_json(
        &path.join("report.json"),
        &json!({
            "done": outcome.report.done,
            "pending": outcome.report.pending,
            "next_step": outcome.report.next_step,
        }),
    )?;
    let ch = work::changes(&path.join("sandbox"), &p.manifest)?;
    let names = |k: Kind| -> Vec<String> {
        ch.iter()
            .filter(|c| c.kind == k)
            .map(|c| c.rel.clone())
            .collect()
    };
    // Memory, at the close: one batch, after the loop. A failure here is a line, never an error.
    let files: Vec<String> = ch.iter().map(|c| c.rel.clone()).collect();
    match MemoryLink::open_write(&p.data, &p.model) {
        Ok(link) => {
            let facts = RunFacts {
                run_id: id.clone(),
                instruction: instruction.to_owned(),
                finished: matches!(outcome.ending, clio_brain::agent::Ending::Final),
                ending: ending_label(&format!("{:?}", outcome.ending)),
                files,
                final_message: outcome.final_message.clone(),
                tainted: outcome.tainted,
            };
            let rep = link.close_run(&facts, &p.scrubber);
            run_memory.saved = rep.saved.iter().map(|s| s.id).collect();
            run_memory.pending = rep.pending();
            run_memory.rejected.clone_from(&rep.rejected);
            run_memory.line = rep.line();
            run_memory.note = run_memory.note.or_else(|| link.note());
            agent.observer.event(&Event::Memory {
                title: "at close it proposed to save".into(),
                lines: rep.debug_lines(),
            });
        }
        Err(e) => {
            run_memory.line = format!("memory: nothing was saved ({})", p.scrubber.scrub(&e));
            run_memory.rejected.push(run_memory.line.clone());
        }
    }
    let summary = RunSummary {
        id: id.clone(),
        workspace: p.ws.display().to_string(),
        instruction: instruction.to_owned(),
        ending: ending_text(&outcome.ending, &p.scrubber),
        level: format!("{:?}", outcome.level),
        steps: outcome.steps,
        elapsed_ms: outcome.elapsed_ms,
        input_tokens: outcome.input_tokens,
        output_tokens: outcome.output_tokens,
        cost_micro: outcome.cost_micro,
        denied: outcome.denied,
        protocol_errors: outcome.protocol_errors,
        tainted: outcome.tainted,
        contract_state: outcome.contract_state.map(|s| format!("{s:?}")),
        modified: names(Kind::Modified),
        created: names(Kind::Created),
        deleted: names(Kind::Deleted),
        excluded_secrets: p.scan.secrets.clone(),
        final_message: outcome.final_message,
        pending: outcome.report.pending,
        memory: Some(run_memory),
    };
    write_json(&path.join("summary.json"), &summary)?;
    Ok(summary)
}

/// How a run ended, as `summary.json` keeps it: the `Debug` form (`Final`, `Stopped(Steps)`...) with
/// the values the vault knows struck out. A model error carries what the adapter printed, and a
/// provider's error can echo the key (S-58).
/// What the model is shown of a tool result, and what is saved of it: plain text, no escape
/// sequences, no control or hidden characters (a file can carry them; the model reads them as
/// text and would repeat them on a terminal).
struct Plain;

impl OutputFilter for Plain {
    fn filter(&self, output: &str) -> Result<String, String> {
        Ok(text::data(output))
    }
}

fn ending_text(e: &clio_brain::agent::Ending, scrubber: &clio_vault::Scrubber) -> String {
    scrubber.scrub(&format!("{e:?}"))
}

/// Whether the agent read outside content in this run, for the apply dialog (S-05, S-36). A run of
/// the built-in loop says it in `summary.json`; a chat session has no summary, but its tool host
/// leaves `toolhost/tainted.json` when it saw outside content (the service saw it: Pi could say it
/// read nothing), so a service that ran and left none means it read nothing. `None`: no record.
pub fn run_taint(run: &Path) -> Option<bool> {
    let summary = read_json::<RunSummary>(&run.join("summary.json"))
        .ok()
        .map(|s| s.tainted);
    let host = if run.join("toolhost/tainted.json").is_file() {
        Some(true)
    } else if run.join("toolhost").is_dir() {
        Some(false)
    } else {
        None
    };
    match (summary, host) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(false) || b.unwrap_or(false)),
    }
}

fn exit_code(s: &RunSummary) -> i32 {
    i32::from(!s.succeeded())
}

/// One line per step for the plain `clio run`.
struct Progress {
    st: Style,
    max_steps: u32,
    step: u32,
    started: std::time::Instant,
}

impl Observer for Progress {
    fn event(&mut self, e: &Event) {
        use clio_gateway::Outcome;
        let secs = self.started.elapsed().as_secs();
        let line = match e {
            Event::Step { n } => {
                self.step = *n;
                return;
            }
            Event::Started { level } => format!("task level: {level:?}"),
            Event::ProtocolError { reason } => format!(
                "the model answered something that is not an action ({})",
                clip(self.st, &sanitize::line(reason), 60)
            ),
            Event::Final => "the model says it is done".to_owned(),
            Event::Context(_)
            | Event::Usage(_)
            | Event::Exchange(_)
            | Event::Decision(_)
            | Event::Memory { .. } => {
                return;
            }
            Event::Tool {
                name,
                target,
                outcome,
                rule,
                ran,
                result_chars,
                ..
            } => {
                let mark = match (outcome, ran) {
                    (Outcome::Deny, _) => self.st.red("denied"),
                    (_, false) => self.st.yellow("asked, not run"),
                    (Outcome::Ask, true) => self.st.yellow("asked and approved"),
                    _ => self.st.green("allowed"),
                };
                let size = if *ran {
                    format!("  {result_chars} chars")
                } else {
                    String::new()
                };
                format!(
                    "{} {}  {mark} ({}){size}",
                    sanitize::line(name),
                    clip(self.st, &sanitize::line(target), 40),
                    sanitize::line(rule),
                )
            }
        };
        let time = self.st.dim(&format!("{secs:>3}s"));
        println!("  {time}  [{}/{}] {line}", self.step, self.max_steps);
    }
}

pub fn run(dirs: &Dirs, o: &RunOpts, debug: bool) -> Res<i32> {
    let st = Style::stdout();
    let p = prepare(dirs, o)?;
    if debug {
        eprintln!(
            "[debug] debug on: the detail goes to stderr and to {}",
            p.path.join("debug.log").display()
        );
    }
    println!(
        "{}",
        tr!(
            "{} {}: {} archivos copiados de {}",
            "{} {}: {} files copied from {}",
            st.bold(pick("corrida", "run")),
            st.cyan(&p.id),
            p.scan.files.len(),
            sanitize::line(&p.ws.display().to_string())
        )
    );
    let list = |v: &[String]| {
        v.iter()
            .map(|s| sanitize::line(s))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if !p.scan.secrets.is_empty() {
        println!(
            "{}",
            tr!(
                "  {} NO se copió, parece un secreto: {}",
                "  {} NOT copied, it looks like a secret: {}",
                st.mark(ui::Level::Warn),
                list(&p.scan.secrets)
            )
        );
    }
    if !p.scan.skipped_dirs.is_empty() {
        println!(
            "{}",
            tr!(
                "  {} no se copió (carpetas pesadas o internas): {}",
                "  {} not copied (heavy or internal folders): {}",
                st.dim(st.bullet()),
                list(&p.scan.skipped_dirs)
            )
        );
    }
    if !p.scan.symlinks.is_empty() {
        println!(
            "{}",
            tr!(
                "  {} no se copió (enlaces simbólicos): {}",
                "  {} not copied (symbolic links): {}",
                st.dim(st.bullet()),
                list(&p.scan.symlinks)
            )
        );
    }
    println!("  {} {}", st.dim(st.bullet()), p.jail_note);
    println!(
        "{}",
        tr!(
            "trabajando en la copia (puede tardar unos minutos; hasta {} pasos o {} s)...",
            "working on the copy (it can take a few minutes; up to {} steps or {} s)...",
            p.max_steps,
            p.max_seconds
        )
    );
    let progress = Progress {
        st,
        max_steps: p.max_steps,
        step: 0,
        started: std::time::Instant::now(),
    };
    let s = execute(
        &p,
        &o.instruction,
        Box::new(progress),
        None,
        &DebugCtl::new(debug, true),
    )?;
    println!();
    print_panel(st, &s);
    Ok(exit_code(&s))
}

/// The closing panel of a run.
fn print_panel(st: Style, s: &RunSummary) {
    let w = ui::width();
    let label = |l: &str| st.bold(&pad(l, 10));
    println!("{}{}", label(pick("corrida:", "run:")), st.cyan(&s.id));
    println!(
        "{}",
        tr!(
            "{}{}   pasos: {}   tiempo: {:.1}s   fin: {}",
            "{}{}   steps: {}   time: {:.1}s   end: {}",
            label(pick("nivel:", "level:")),
            s.level,
            s.steps,
            s.elapsed_ms as f64 / 1000.0,
            {
                let e = ending_label(&s.ending);
                if s.succeeded() {
                    st.green(&e)
                } else {
                    st.red(&e)
                }
            }
        )
    );
    println!(
        "{}",
        tr!(
            "{}{} modificados, {} creados, {} borrados",
            "{}{} modified, {} created, {} deleted",
            label(pick("cambios:", "changes:")),
            s.modified.len(),
            s.created.len(),
            s.deleted.len()
        )
    );
    for (c, p) in s.changed() {
        println!("  {c} {}", sanitize::line(p));
    }
    if s.tainted {
        println!(
            "{}{}",
            label(pick("nota:", "note:")),
            st.yellow(pick(
                "externo: leyó archivos del proyecto; revisa el diff con cuidado",
                "external: it read files from the project; check the diff carefully"
            ))
        );
    }
    let msg = match &s.final_message {
        Some(m) => sanitize::multiline(m),
        None => tr!(
            "(sin mensaje final) {}",
            "(no final message) {}",
            sanitize::line(&s.pending.join("; "))
        ),
    };
    let lines = ui::wrap(&msg, w.saturating_sub(10));
    let shown = lines.len().min(14);
    for (i, l) in lines.iter().take(shown).enumerate() {
        println!(
            "{}{l}",
            if i == 0 {
                label(pick("agente:", "agent:"))
            } else {
                " ".repeat(10)
            }
        );
    }
    if lines.len() > shown {
        println!(
            "{}{}",
            " ".repeat(10),
            st.dim(&tr!(
                "{} (más en `clio show {}`)",
                "{} (more in `clio show {}`)",
                st.ellipsis(),
                s.id
            ))
        );
    }
    if let Some(m) = s.memory.as_ref().filter(|m| !m.line.is_empty()) {
        println!(
            "{}{}",
            label(pick("memoria:", "memory:")),
            st.dim(&format!(
                "{}{}",
                sanitize::line(&m.line),
                m.note
                    .as_ref()
                    .map_or(String::new(), |n| format!(" ({})", sanitize::line(n)))
            ))
        );
    }
    println!();
    if s.files() > 0 {
        println!(
            "{}",
            tr!(
                "El original NO se tocó. Revisa:  {}   y luego  {}",
                "The original was NOT touched. Check:  {}   and then  {}",
                st.bold(&format!("clio diff {}", s.id)),
                st.bold(&format!("clio apply {}", s.id))
            )
        );
    } else {
        println!(
            "{}",
            pick(
                "El original NO se tocó. No hay cambios que aplicar.",
                "The original was NOT touched. There are no changes to apply."
            )
        );
    }
}

/// The diff of one change against what is in the original now, with a note when the original
/// changed after the copy.
pub fn diff_text(ws: &Path, run: &Run, manifest: &BTreeMap<String, String>, c: &Change) -> String {
    let mut out = String::new();
    // Both sides are read like `apply` reads them: no link in the way (the original is the
    // person's folder and a link inside it can lead anywhere), nothing but regular files, and a
    // size cap. A side that exists but cannot be read is said, not shown as "absent".
    let mut side = |path: PathBuf, checked: Option<&str>| {
        if let Some(rel) = checked
            && let Err(why) = super::apply::symlink_check(ws, rel)
        {
            out += &format!("# cannot read {}: {why}\n", c.rel);
            return None;
        }
        match work::read_regular(&path) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                out += &format!("# cannot read {}: {e}\n", c.rel);
                None
            }
        }
    };
    let orig = side(ws.join(&c.rel), Some(&c.rel));
    let new = side(run.sandbox().join(&c.rel), None);
    if let (Some(o), Some(h)) = (&orig, manifest.get(&c.rel))
        && super::sha_hex(o) != *h
    {
        out += &format!("# NOTE: {} changed in the original after the copy\n", c.rel);
    }
    out + &file_diff(&c.rel, orig.as_deref(), new.as_deref())
}

/// Prints the changes of `ch`. On a terminal the text is sanitized and colored.
pub fn print_diff(
    st: Style,
    ws: &Path,
    run: &Run,
    manifest: &BTreeMap<String, String>,
    ch: &[Change],
) {
    for c in ch {
        let text = diff_text(ws, run, manifest, c);
        // Always, not only on a terminal: `clio diff | less -R` would draw the file's escapes.
        let text = sanitize::multiline(&text);
        for l in text.lines() {
            let painted = if l.starts_with("+++") || l.starts_with("---") {
                st.bold(l)
            } else if l.starts_with('+') {
                st.green(l)
            } else if l.starts_with('-') {
                st.red(l)
            } else if l.starts_with("@@") {
                st.cyan(l)
            } else {
                l.to_owned()
            };
            println!("{painted}");
        }
    }
}

pub fn diff(dirs: &Dirs, id: &str) -> Res<()> {
    let st = Style::stdout();
    let run = resolve(dirs, id)?;
    let (meta, manifest) = (run.meta()?, run.manifest()?);
    let ch = work::changes(&run.sandbox(), &manifest)?;
    if ch.is_empty() {
        println!(
            "{}",
            tr!(
                "la corrida {} no tiene cambios",
                "run {} has no changes",
                run.id
            )
        );
        return Ok(());
    }
    print_diff(st, Path::new(&meta.workspace), &run, &manifest, &ch);
    Ok(())
}

pub fn list(dirs: &Dirs, all: bool, json: bool) -> Res<()> {
    let st = Style::stdout();
    let rows = list_info(dirs, (!all).then_some(20))?;
    if json {
        let v: Vec<Value> = rows.iter().map(RunInfo::json).collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if rows.is_empty() {
        println!(
            "{}",
            pick(
                "aún no hay corridas. Empieza con: clio run \"qué hacer\"",
                "no runs yet. Start with: clio run \"what to do\""
            )
        );
        return Ok(());
    }
    let sw = 20;
    let iw = ui::width()
        .saturating_sub(20 + 2 + sw + 2 + 8 + 2)
        .clamp(20, 70);
    println!(
        "{}",
        st.bold(&format!(
            "{}  {}  {}  {}",
            pad(pick("CORRIDA", "RUN"), 20),
            pad(pick("ESTADO", "STATUS"), sw),
            pick("ARCHIVOS", "FILES"),
            pick("INSTRUCCIÓN", "INSTRUCTION")
        ))
    );
    for r in &rows {
        println!(
            "{}  {}  {:>8}  {}",
            pad(&r.id, 20),
            r.status.paint(st, &pad(r.status.label(), sw)),
            r.files(),
            clip(st, &sanitize::line(&r.instruction), iw)
        );
    }
    Ok(())
}

pub fn show(dirs: &Dirs, id: &str, json: bool) -> Res<()> {
    let st = Style::stdout();
    let run = resolve(dirs, id)?;
    let info = RunInfo::load(&run);
    let report: Option<Value> = read_json(&run.path.join("report.json")).ok();
    if json {
        let mut v = info.json();
        v["summary"] = info.summary.as_ref().map_or(Value::Null, |s| {
            serde_json::to_value(s).unwrap_or(Value::Null)
        });
        v["report"] = report.unwrap_or(Value::Null);
        v["folder"] = json!(run.path.display().to_string());
        println!(
            "{}",
            serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    let w = ui::width();
    let label = |l: &str| st.bold(&pad(l, 17));
    println!("{}{}", label(pick("corrida:", "run:")), st.cyan(&run.id));
    println!(
        "{}{}",
        label(pick("estado:", "status:")),
        info.status.paint(st, info.status.label())
    );
    println!(
        "{}{}",
        label(pick("carpeta:", "folder:")),
        sanitize::line(&info.workspace)
    );
    println!(
        "{}{}",
        label(pick("instrucción:", "instruction:")),
        sanitize::line(&info.instruction)
    );
    match &info.summary {
        Some(s) => {
            println!(
                "{}",
                tr!(
                    "{}{}   pasos: {}   tiempo: {:.1}s   fin: {}",
                    "{}{}   steps: {}   time: {:.1}s   end: {}",
                    label(pick("nivel:", "level:")),
                    s.level,
                    s.steps,
                    s.elapsed_ms as f64 / 1000.0,
                    ending_label(&s.ending)
                )
            );
            println!(
                "{}",
                tr!(
                    "{}{} denegadas, {} errores de protocolo, {} tokens de entrada, {} de salida",
                    "{}{} denied, {} protocol errors, {} input tokens, {} output",
                    label(pick("modelo:", "model:")),
                    s.denied,
                    s.protocol_errors,
                    s.input_tokens,
                    s.output_tokens
                )
            );
            println!("{}", label(pick("cambios:", "changes:")));
            for (c, p) in s.changed() {
                println!("  {c} {}", sanitize::line(p));
            }
            if let Some(m) = &s.final_message {
                println!("{}", label(pick("agente:", "agent:")));
                for l in ui::wrap(&sanitize::multiline(m), w.saturating_sub(2)) {
                    println!("  {l}");
                }
            }
            if !s.pending.is_empty() {
                println!(
                    "{}{}",
                    label(pick("pendiente:", "pending:")),
                    sanitize::line(&s.pending.join("; "))
                );
            }
        }
        None => println!(
            "{}",
            pick(
                "(sin resumen: la corrida no terminó)",
                "(no summary: the run did not finish)"
            )
        ),
    }
    if let Some(n) = report.as_ref().and_then(|r| r["next_step"].as_str()) {
        println!(
            "{}{}",
            label(pick("siguiente:", "next:")),
            sanitize::line(n)
        );
    }
    println!(
        "{}{}",
        label(pick("carpeta interna:", "run folder:")),
        run.path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    // A Pi chat prepares a copy but runs no adapter, so it must not ask the vault for a key
    // (here there is no vault at all: asking would fail unless the variable is set).
    #[test]
    fn a_copy_for_pi_resolves_no_adapter_key() {
        let t = tempfile::tempdir().unwrap();
        let (home, ws) = (t.path().join("home"), t.path().join("proj"));
        let data = home.join("data");
        let dirs = Dirs {
            config: home.join("config"),
            runs: data.join("runs"),
            data,
            runtime: None,
            home,
        };
        for d in [&dirs.config, &dirs.runs, &ws] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(ws.join("a.txt"), "x").unwrap();
        let cfg = serde_json::to_string(&Config::default_with(Vec::new())).unwrap();
        std::fs::write(dirs.config_file(), cfg).unwrap();
        let opts = |adapter_key| RunOpts {
            workspace: ws.clone(),
            max_steps: None,
            allow_broad: false,
            instruction: "x".into(),
            adapter_key,
        };
        let p = prepare(&dirs, &opts(false)).unwrap();
        assert!(p.key.is_none());
    }

    // Two runs in one second (a script, a test) must both get an id. The old suffix came from the
    // millisecond and the process id and sometimes matched; a taken id is now replaced, not reported.
    #[test]
    fn a_taken_id_is_replaced_not_reported() {
        let (calls, seen) = (Cell::new(0), RefCell::new(Vec::new()));
        let id = unique_id(1_700_000_000_000, &|c| {
            seen.borrow_mut().push(c.to_owned());
            calls.set(calls.get() + 1);
            calls.get() <= 3
        })
        .unwrap();
        assert_eq!(calls.get(), 4, "it asked until one was free");
        assert_eq!(Some(&id), seen.borrow().last());
        let (day, suffix) = id.rsplit_once('-').unwrap();
        assert_eq!(day, stamp(1_700_000_000_000));
        assert!(
            suffix.len() == 4 && suffix.bytes().all(|b| b.is_ascii_hexdigit()),
            "{id}"
        );
    }

    // S-13 (second audit, finding 6): the original is the person's folder, and a link inside it can
    // lead anywhere. The diff must not read through one.
    // S-05, S-36 (second audit): whether the agent read outside content, for the apply dialog. A run
    // of the built-in loop has it in `summary.json`; a chat session has no summary, but its tool
    // host leaves `toolhost/tainted.json` when it saw outside content. No record at all is unknown.
    #[test]
    fn a_runs_taint_comes_from_the_summary_or_from_what_the_tool_host_saw() {
        let t = tempfile::tempdir().unwrap();
        let run = |name: &str| {
            let d = t.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            d
        };
        assert_eq!(run_taint(&run("none")), None, "no record: unknown");
        // A chat session whose service ran and never saw outside content.
        let clean = run("chat-clean");
        std::fs::create_dir_all(clean.join("toolhost")).unwrap();
        assert_eq!(run_taint(&clean), Some(false));
        // One whose service saw it.
        let tainted = run("chat-tainted");
        std::fs::create_dir_all(tainted.join("toolhost")).unwrap();
        std::fs::write(
            tainted.join("toolhost/tainted.json"),
            "{\"sources\":[\"file\"]}",
        )
        .unwrap();
        assert_eq!(run_taint(&tainted), Some(true));
        // A run of the built-in loop: the summary says.
        let s = RunSummary {
            tainted: true,
            ..RunSummary::default()
        };
        let builtin = run("builtin");
        write_json(&builtin.join("summary.json"), &s).unwrap();
        assert_eq!(run_taint(&builtin), Some(true));
        let s = RunSummary::default();
        let builtin2 = run("builtin-clean");
        write_json(&builtin2.join("summary.json"), &s).unwrap();
        assert_eq!(run_taint(&builtin2), Some(false));
    }

    #[test]
    fn the_diff_does_not_read_the_original_through_a_link() {
        let d = tempfile::tempdir().unwrap();
        let (ws, outside) = (d.path().join("ws"), d.path().join("outside"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("notes.txt"), "LO-DE-FUERA\n").unwrap();
        std::os::unix::fs::symlink(&outside, ws.join("link")).unwrap();
        let run = Run {
            id: "r".into(),
            path: d.path().join("run"),
        };
        std::fs::create_dir_all(run.sandbox().join("link")).unwrap();
        std::fs::write(run.sandbox().join("link/notes.txt"), "nuevo\n").unwrap();
        let c = Change {
            rel: "link/notes.txt".into(),
            kind: Kind::Modified,
        };
        let text = diff_text(&ws, &run, &BTreeMap::new(), &c);
        assert!(!text.contains("LO-DE-FUERA"), "read through a link: {text}");
    }

    // S-58 (second audit): `summary.json` kept the text of a model error as the adapter printed it,
    // and a provider error can echo the key. The summary says how the run ended with the values
    // the vault knows struck out; the words `succeeded` and the screens compare with stay as they were.
    #[test]
    fn the_ending_in_the_summary_never_carries_a_known_value() {
        let value = "violeta-azul-7731-clio";
        let scrubber = clio_vault::Scrubber::new(Arc::new(SystemClock));
        scrubber.add("opencode_api_key", value);
        let err = clio_brain::agent::Ending::ModelError(format!("401: invalid key {value}"));
        let text = ending_text(&err, &scrubber);
        assert!(!text.contains(value), "{text}");
        assert!(text.starts_with("ModelError"), "{text}");
        assert_eq!(
            ending_text(&clio_brain::agent::Ending::Final, &scrubber),
            "Final"
        );
        assert_eq!(
            ending_text(&clio_brain::agent::Ending::Cancelled, &scrubber),
            "Cancelled"
        );
    }

    #[test]
    fn it_gives_up_when_every_id_is_taken() {
        let calls = Cell::new(0);
        let r = unique_id(1_700_000_000_000, &|_| {
            calls.set(calls.get() + 1);
            true
        });
        assert!(r.is_err());
        assert_eq!(calls.get(), 16, "a bounded number of tries");
    }

    /// Every top-level entry of `run` last touched `days` ago.
    #[allow(clippy::unwrap_used)]
    fn age(run: &Path, days: u64) {
        let then = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86_400);
        for e in std::fs::read_dir(run).unwrap().flatten() {
            std::fs::File::open(e.path())
                .unwrap()
                .set_modified(then)
                .unwrap();
        }
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_cleanup_removes_old_runs_with_nothing_pending_and_keeps_the_rest() {
        use clio_toolhost::ask::Class;
        use clio_toolhost::pending::{Pending, State};
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data: data.clone(),
            runtime: None,
            home: t.path().to_path_buf(),
        };
        // A copy run: `changed` leaves a difference in its copy.
        let copy = |id: &str, applied: bool, changed: bool| {
            let run = dirs.runs.join(id);
            std::fs::create_dir_all(run.join("sandbox")).unwrap();
            std::fs::write(run.join("sandbox/a.txt"), "a").unwrap();
            let m: BTreeMap<String, String> =
                [("a.txt".to_owned(), crate::cli::sha_hex(b"a"))].into();
            write_json(&run.join("manifest.json"), &m).unwrap();
            write_json(
                &run.join("meta.json"),
                &Meta {
                    id: id.into(),
                    workspace: "/w".into(),
                    instruction: "x".into(),
                    created_ms: 0,
                    host: false,
                    previous: None,
                    channel: None,
                },
            )
            .unwrap();
            if applied {
                std::fs::write(run.join("applied.json"), "{}").unwrap();
            }
            if changed {
                std::fs::write(run.join("sandbox/a.txt"), "b").unwrap();
            }
            run
        };
        let applied = copy("r-applied", true, true);
        let same = copy("r-same", false, false);
        let unapplied = copy("r-unapplied", false, true);
        let recent = copy("r-recent", false, false);
        let host_free = dirs.runs.join(prepare_host(&dirs, "x").unwrap());
        let host_waiting = dirs.runs.join(prepare_host(&dirs, "y").unwrap());
        let waiting_id = host_waiting.file_name().unwrap().to_string_lossy();
        let p = Pending {
            id: "abcd1234".into(),
            class: Class::Delete,
            tool: "exec".into(),
            args: json!({"command": "rm -r x"}),
            hash: String::new(),
            what: "rm -r x".into(),
            run: waiting_id.into_owned(),
            session: "s".into(),
            created_ms: 0,
            seq: 0,
            expires_ms: i64::MAX,
            state: State::Waiting,
            reason: None,
            kinds: vec![],
            granted: None,
        };
        std::fs::create_dir_all(data.join("host/pending")).unwrap();
        write_json(&data.join("host/pending/abcd1234.json"), &p).unwrap();
        // One whose pending is past its time: nothing waits there any more.
        let host_expired = dirs.runs.join(prepare_host(&dirs, "z").unwrap());
        let expired = Pending {
            id: "dcba4321".into(),
            run: host_expired.file_name().unwrap().to_string_lossy().into(),
            expires_ms: 1,
            ..p
        };
        write_json(&data.join("host/pending/dcba4321.json"), &expired).unwrap();
        // One still in use: only what is inside `toolhost/` is new.
        let host_in_use = dirs.runs.join(prepare_host(&dirs, "w").unwrap());
        std::fs::create_dir_all(host_in_use.join("toolhost/backups")).unwrap();
        std::fs::write(host_in_use.join("toolhost/changes.jsonl"), "{}").unwrap();
        for r in [
            &applied,
            &same,
            &unapplied,
            &host_free,
            &host_waiting,
            &host_expired,
            &host_in_use,
        ] {
            age(r, 15);
        }
        age(&recent, 13);
        assert!(clean_old(&dirs, now_ms()).is_empty());
        for gone in [&applied, &same, &host_free, &host_expired] {
            assert!(!gone.exists(), "{} was kept", gone.display());
        }
        for kept in [&unapplied, &recent, &host_waiting, &host_in_use] {
            assert!(kept.exists(), "{} was removed", kept.display());
        }
    }
}
