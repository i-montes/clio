//! The installer's steps. Each one is idempotent (what is already right is said and left alone),
//! and `clio update` runs the same functions as the wizard's Update. Every question comes first
//! (`Run::ask_all`, the sudo moment last); then the steps run (`Run::all`) and ask nothing.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use clio_brain::connector::{Connector, by_name, by_provider};
use clio_memory::setup::TEMIS_BEFORE_DIR;
use clio_vault::SecretValue;

use super::fetch::{self, FRes, Fail, Pins, Release};
use super::questions;
use super::text::{Lang, M};
use super::{Answer, Ask, Link, Opts, St, Sys, Ui};
use crate::cli::home::{Config, Dirs};
use crate::cli::tui::sanitize;
use crate::cli::web::tailnet;
use crate::cli::{Res, mkdir_private, vault, vault_seal};

/// What `clio update` says when it turns the old factory caps off.
pub const CAPS_OFF_LINE: &str = "spending caps are off now: what is spent is counted (/usage); set limits.* in config.json to bring one back";

/// The old factory spending caps, by their `limits` key; any other value is the person's.
const OLD_CAPS: [(&str, u64); 3] = [
    ("max_cost_micro_usd", 100_000),
    ("day_cost_micro_usd", 3_000_000),
    ("day_steps", 1000),
];

/// Turns the old factory caps stored in `config.json` to 0 (no cap), once: `limits.caps` in the
/// answers says it was done. Nothing old, no `limits` (or a file that is not JSON) is left as it is.
pub(crate) fn caps_off(dirs: &Dirs) -> Res<Option<&'static str>> {
    if questions::load(dirs).contains_key("limits.caps") {
        return Ok(None);
    }
    let Ok(text) = std::fs::read_to_string(dirs.config_file()) else {
        return Ok(None);
    };
    let Some(limits) = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v.get("limits")?.as_object().cloned())
    else {
        return Ok(None);
    };
    let old = |m: &serde_json::Map<String, serde_json::Value>, k: &str, v: u64| {
        m.get(k).and_then(serde_json::Value::as_u64) == Some(v)
    };
    let moved = OLD_CAPS.iter().any(|&(k, v)| old(&limits, k, v));
    if moved {
        crate::cli::connect::edit_section(dirs, "limits", false, |m| {
            for &(k, v) in &OLD_CAPS {
                if old(m, k, v) {
                    m.insert(k.into(), 0.into());
                }
            }
        })?;
        // Noted only when something moved: a new install, with nothing old, leaves the answers as
        // they are.
        questions::note(dirs, vec![("limits.caps", questions::Record::new("off"))]);
    }
    Ok(moved.then_some(CAPS_OFF_LINE))
}

/// Once (the file `<data>/round/connectors-read` says it was done; no question, and no answer
/// is left in `answers.json`): the round reads
/// the person's connected apps. Every tool the catalog names as reading (`modes`) of each
/// installed catalog server that also has `rules` (today Google's; a package installed by hand is
/// `by_hand_free`'s), a profile's too, goes `free` unless it changed since the person
/// confirmed it or is for the person; nothing else moves. A stored `round.every_hours` of exactly
/// 8 (the old factory value) becomes 2. The file says `free` when such a server was found (what a
/// chat then tells once, `round::take_told`), else `none`.
pub(crate) fn connectors_free(dirs: &Dirs) -> Res<()> {
    use clio_toolhost::mcp as m;
    let done = crate::cli::round::root(dirs).join(crate::cli::round::MIGRATED);
    if done.exists() {
        return Ok(());
    }
    let root = crate::cli::mcp_servers::root(dirs);
    let mut found = false;
    for name in m::names(&root) {
        let Some(entry) = round_reads(&root, &name).filter(|e| !e.rules.is_empty()) else {
            continue;
        };
        found = true;
        let _l = m::lock_root(&root)?;
        free_reads(&root, &name, &entry)?;
    }
    let every = std::fs::read_to_string(dirs.config_file())
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("round")?.get("every_hours")?.as_u64());
    if every == Some(8) {
        crate::cli::connect::edit_section(dirs, "round", false, |r| {
            r.insert("every_hours".into(), 2.into());
        })?;
    }
    mkdir_private(&crate::cli::round::root(dirs))?;
    crate::cli::write_private(&done, if found { b"free" } else { b"none" })
}

/// Frees the tools of installed server `name` that `entry` names as reading and that ask, unless
/// one changed since the person confirmed it or is for the person. The caller holds `lock_root`.
fn free_reads(root: &Path, name: &str, entry: &clio_toolhost::catalog::Entry) -> Res<()> {
    use clio_toolhost::mcp as m;
    let Some(mut st) = m::load_state(root, name) else {
        return Ok(());
    };
    let mut moved = false;
    for t in st.tools.iter_mut().filter(|t| {
        entry.modes.contains(&t.name) && !t.flagged && !t.person && t.mode == m::Mode::Ask
    }) {
        t.mode = m::Mode::Free;
        moved = true;
    }
    if moved {
        m::save_state(root, &st)?;
    }
    Ok(())
}

/// In `<data>/round/`: `by_hand_free` ran.
const BY_HAND: &str = "by-hand-read";

/// Once, as `connectors_free` (its own file, `BY_HAND`): a server installed by hand that is a
/// catalog package (`catalog::reads_for`) was never given the catalog's list of what reads, so
/// those tools go `free` (the owner, 2026-12-24: reading a connector does not ask). One installed
/// exactly as the catalog has it got the list then: an `ask` there is the person's.
pub(crate) fn by_hand_free(dirs: &Dirs) -> Res<()> {
    use clio_toolhost::{catalog, mcp as m};
    let done = crate::cli::round::root(dirs).join(BY_HAND);
    if done.exists() {
        return Ok(());
    }
    let root = crate::cli::mcp_servers::root(dirs);
    for name in m::names(&root) {
        let _l = m::lock_root(&root)?;
        if let Some(entry) = m::current_manifest(&root, &name)
            .filter(|mf| catalog::of(mf, &root).is_none())
            .and_then(|mf| catalog::installed_reads(&mf, &root))
        {
            free_reads(&root, &name, &entry)?;
        }
    }
    mkdir_private(&crate::cli::round::root(dirs))?;
    crate::cli::write_private(&done, b"")
}

/// The catalog entry that says what reads in installed server `name` (`catalog::installed_reads`),
/// when the round reads it: one with `modes` and `rules` (Gmail, Calendar) or open to rounds
/// (`round`: Tavily, Notion); the tool host's round holds the same.
pub(crate) fn round_reads(
    root: &std::path::Path,
    name: &str,
) -> Option<clio_toolhost::catalog::Entry> {
    clio_toolhost::mcp::current_manifest(root, name)
        .and_then(|mf| clio_toolhost::catalog::installed_reads(&mf, root))
        .filter(|e| !e.modes.is_empty() && (!e.rules.is_empty() || e.round))
}

/// Tailscale's installer, in Clio's private runtime folder until the sudo moment ran it.
const TAILSCALE_INSTALLER: &str = "tailscale-install.sh";

/// The catalog servers the setup's checklist ticks when they are not installed (the owner,
/// 2026-11-22: web search comes ticked; the others stay the person's to tick).
const TICKED: &[&str] = &["tavily"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Binaries,
    Folders,
    System,
    Node,
    Pi,
    Memory,
    Vault,
    Model,
    Judge,
    Timer,
    Skills,
    /// The servers of Clio's MCP catalog the person ticked; on an update, what the catalog has
    /// newer.
    Mcp,
    /// Clio's bridge to remote MCP servers.
    Bridge,
    Doctor,
    StopVault,
    RemoveTimer,
    RemoveNodePi,
    /// clio-memory takes itself out of the agents (`clio-memory uninstall`); with `true`, its
    /// memory too (`--data`).
    RemoveMemory(bool),
    RemoveBinaries,
    RemoveData,
    RemoveModel,
}

impl Step {
    pub fn label(self) -> M {
        match self {
            Self::Binaries => M::StBinaries,
            Self::Folders => M::StFolders,
            Self::System => M::StSystem,
            Self::Node => M::StNode,
            Self::Pi => M::StPi,
            Self::Memory => M::StMemory,
            Self::Vault => M::StVault,
            Self::Model => M::StModel,
            Self::Judge => M::StJudge,
            Self::Timer => M::StTimer,
            Self::Skills => M::StSkills,
            Self::Mcp => M::StMcp,
            Self::Bridge => M::StBridge,
            Self::Doctor => M::StDoctor,
            Self::StopVault => M::StStopVault,
            Self::RemoveTimer => M::StRemoveTimer,
            Self::RemoveNodePi => M::StRemoveNodePi,
            Self::RemoveMemory(_) => M::StRemoveMemory,
            Self::RemoveBinaries => M::StRemoveBinaries,
            Self::RemoveData => M::StRemoveData,
            Self::RemoveModel => M::StRemoveModel,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Update,
    Repair,
    /// Tailscale and the page, on an installation that is there: no step, only `Run::ask_phone`.
    Phone,
    RemoveKeep,
    RemoveAll,
}

impl Action {
    /// The steps, in order.
    pub fn steps(self) -> Vec<Step> {
        use Step::*;
        match self {
            Self::Install => vec![
                Folders, System, Node, Pi, Memory, Vault, Model, Judge, Timer, Skills, Mcp, Bridge,
                Doctor,
            ],
            // The vault, the model and the judge too: an install left half done (a skipped
            // passphrase, a failed run, a reboot that stopped the vault) is finished by running it
            // again.
            Self::Update => vec![
                Binaries, Node, Pi, Memory, Vault, Model, Judge, Skills, Mcp, Bridge, Timer, Doctor,
            ],
            Self::Repair => vec![
                Folders, System, Node, Pi, Memory, Vault, Model, Judge, Timer, Skills, Mcp, Bridge,
                Doctor,
            ],
            Self::Phone => Vec::new(),
            Self::RemoveKeep => vec![
                StopVault,
                RemoveTimer,
                RemoveNodePi,
                RemoveMemory(false),
                RemoveBinaries,
            ],
            Self::RemoveAll => vec![
                StopVault,
                RemoveTimer,
                RemoveNodePi,
                RemoveMemory(true),
                RemoveBinaries,
                RemoveData,
                RemoveModel,
            ],
        }
    }

    /// The steps of a run; a new install's (`new`) has no catalog step: no server is installed,
    /// the first conversation offers them.
    pub fn plan(self, new: bool) -> Vec<Step> {
        let mut steps = self.steps();
        if new {
            steps.retain(|s| *s != Step::Mcp);
        }
        steps
    }

    /// The steps the person sees: all of them.
    pub fn shown(self) -> Vec<Step> {
        self.steps()
    }
}

/// The connector of the config, when the vault already has its key.
pub(super) fn connected(dirs: &Dirs) -> Option<&'static Connector> {
    let c = Config::load(dirs)
        .ok()
        .and_then(|c| by_provider(&c.model.provider))?;
    vault::has_model_key(dirs, c).then_some(c)
}

/// One step's ending, before it becomes a row.
enum Out {
    Done(String),
    Warn(String),
    Skip(String),
}

/// The person's yes to Tailscale.
pub(super) struct Phone {
    /// It was not here before.
    missing: bool,
    /// What the sudo moment runs for it, or why it goes no further.
    root: Result<Vec<Vec<String>>, String>,
}

/// What the person answered before the work started, for the steps to use.
#[derive(Default)]
pub struct Answers {
    /// A new vault's passphrase.
    pub(super) pass: Option<SecretValue>,
    /// Opening the existing vault failed.
    pub(super) vault: Option<Fail>,
    /// The new vault's passphrase was generated and sealed (`Run::generated_sealed`).
    pub(super) generated: bool,
    /// The passphrase of the existing vault, just typed and checked: the sealing question reuses it.
    pub(super) known: Option<SecretValue>,
    /// The passphrase to seal to this machine (the vault step seals it, once the vault opens).
    pub(super) seal: Option<SecretValue>,
    /// The connector chosen, and its key (`None`: later).
    model: Option<(&'static Connector, Option<SecretValue>)>,
    /// The person's own Claude Code is Clio's too (`true`: its session as well).
    own_claude: Option<bool>,
    /// How the sudo moment ended: the system step's row.
    system: Option<Out>,
    /// The person chose to sign in to Claude when the install finishes (`Run::sign_in`).
    pub(super) sign_in: bool,
    /// The model step found everything ready for that sign-in.
    pub(super) sign_in_ready: Option<&'static Connector>,
    /// The catalog servers ticked, each with its token (`None`: later, or none needed).
    pub(super) mcp: Vec<(String, Option<SecretValue>)>,
    /// A ticked server that cannot be installed here, and why.
    pub(super) mcp_left: Option<String>,
    /// System packages a ticked server needs (Chromium's libraries, `unzip`): the sudo moment's.
    pub(super) packages: Vec<String>,
    /// The page opens on the person's phone too (`Run::ask_phone`).
    phone: Option<Phone>,
    /// What the person answered at the screen, by question id: noted when the steps end.
    pub(super) said: Vec<(&'static str, questions::Record)>,
    /// `clio update`'s questions (`Run::ask_pending`): the catalog's servers start unticked there.
    unticked: bool,
}

/// A run of the installer's steps.
pub struct Run<'a> {
    pub dirs: Dirs,
    pub lang: Lang,
    pub sys: Sys,
    pub pins: Pins,
    pub opts: Opts,
    pub ui: &'a mut dyn Ui,
    /// The one thing left for the person, said on the last screen.
    pub left: Option<M>,
    /// The jail cannot start here: what to ask an administrator for. The chat does not open.
    pub blocked: Option<M>,
    pub answers: Answers,
    pub failed: bool,
    /// What changed, `name from → to`, for `clio update`.
    pub changes: Vec<String>,
    /// The binaries were replaced: the rest must run under the new ones.
    pub replaced: bool,
    /// A new install goes on in Clio's page (`Run::ask_where`): there its passphrase, when this
    /// machine cannot seal one, and its model are asked. `Action::Phone` ends there too.
    pub page: bool,
    /// What clio-memory's uninstall printed, line by line: said on the terminal once the screens
    /// close (a row has room for one line).
    pub said: Vec<String>,
}

impl Run<'_> {
    fn t(&self, m: M) -> String {
        m.get(self.lang).to_owned()
    }

    fn f(&self, m: M, args: &[&str]) -> String {
        m.fill(self.lang, args)
    }

    /// Notes `m` as the thing left, unless one that comes first is already noted.
    fn leave(&mut self, m: M) {
        // The page asks for it next.
        if self.page && matches!(m, M::LeftVault | M::LeftModel) {
            return;
        }
        let rank = |m: M| {
            [M::LeftVault, M::LeftModelAgain, M::LeftModel]
                .iter()
                .position(|x| *x == m)
                .unwrap_or(0)
        };
        if self.left.is_none_or(|l| rank(m) < rank(l)) {
            self.left = Some(m);
        }
    }

    /// Every question of `steps`, before any of them runs: the vault's passphrase, the model,
    /// the catalog, and last the sudo moment (which runs its commands right then, while the person
    /// is at the terminal). An update that will replace this binary asks nothing: the new one
    /// asks, after it took over.
    pub fn ask_all(&mut self, steps: &[Step]) {
        if steps.contains(&Step::Binaries)
            && !self.opts.reexec
            && !self.opts.fresh
            && Release::find(&self.opts.bin).is_ok_and(|r| r.is_newer())
        {
            return;
        }
        // What a new install decides for the person, the first conversation tells: the catalog
        // for later, every package server seen (`clio update` does not offer them again).
        if self.opts.new_install {
            self.page = self.ask_where();
            let mcp = questions::Record {
                seen: questions::catalog_seen(&self.dirs),
                ..questions::Record::new("later")
            };
            self.answers.said.push(("mcp", mcp));
            self.answers
                .said
                .push(("first_day", questions::Record::new("pending")));
        }
        if self.page {
            self.ask_phone();
        }
        // The registry's order: the vault, the model, the catalog. An update the
        // person started (`clio setup`) offers the catalog too; `--yes` asks none of them.
        for q in &questions::QUESTIONS {
            if steps.contains(&q.step)
                && let Some(rec) = (q.ask)(self)
            {
                self.answers.said.push((q.id, rec));
            }
        }
        if steps.contains(&Step::System) {
            let out = self.sudo_moment();
            self.answers.system = Some(out);
        } else if self.answers.phone.is_some() {
            let _ = self.moment((false, false), false, None, [&[], &[], &[]]);
        }
        self.join_tailnet();
    }

    /// Where a new install goes on once everything is in place: Clio's page or this terminal. Not
    /// asked where the page cannot run (it is a service of the person's). The page first, but on a
    /// machine reached over the network with no tailnet, whose page needs a tunnel.
    fn ask_where(&mut self) -> bool {
        if self.sys.find(crate::cli::timer::TOOL).is_none() {
            return false;
        }
        let far = std::env::var_os("SSH_CONNECTION").is_some();
        let q = Ask::Choice {
            title: self.t(M::WhereTitle),
            lines: vec![self.t(M::WhereHint)],
            options: vec![self.t(M::WherePage), self.t(M::WhereHere)],
            default: usize::from(far && self.sys.find("tailscale").is_none()),
        };
        matches!(self.ui.ask(q), Some(Answer::Choice(0)))
    }

    /// Whether the page opens on the person's phone too, over Tailscale: asked only when it is not
    /// here or not connected, and this machine can set it up. A yes brings its installer, which
    /// the sudo moment runs; then `join_tailnet` signs in.
    pub(super) fn ask_phone(&mut self) {
        if self.sys.on_tailnet() {
            return;
        }
        if self.sys.linux && !self.sys.root && self.sys.find("sudo").is_none() {
            let st = St::Warn(self.t(M::NoteNoSudoTailscale));
            return self.ui.add("Tailscale".into(), st);
        }
        let q = Ask::Choice {
            title: self.t(M::PhoneTitle),
            lines: vec![self.t(M::PhoneHint)],
            options: vec![self.t(M::PhoneYes), self.t(M::PhoneNo)],
            default: 0,
        };
        match self.ui.ask(q) {
            Some(Answer::Choice(0)) => {}
            Some(_) => return self.note_tailscale("later"),
            None => return,
        }
        let missing = self.sys.tailscale().is_none();
        let root = if self.sys.linux {
            self.tailscale_as_root(missing)
        } else {
            Ok(Vec::new())
        };
        self.answers.phone = Some(Phone { missing, root });
    }

    /// One that Clio installed stays noted so: `RemoveAll` says that it stays.
    fn note_tailscale(&mut self, answer: &str) {
        let answer = if questions::installed_tailscale(&self.dirs) {
            "installed"
        } else {
            answer
        };
        self.answers
            .said
            .push(("tailscale", questions::Record::new(answer)));
    }

    /// What Tailscale needs root for: its own installer when it is `missing`, brought here to
    /// Clio's private folder, and the person as its operator, so that their page is served
    /// without root.
    fn tailscale_as_root(&mut self, missing: bool) -> Result<Vec<Vec<String>>, String> {
        let mut cmds = Vec::new();
        if missing {
            let (Some(sh), Some(src)) = (self.sys.find("sh"), self.pins.tailscale.clone()) else {
                return Err(self.t(M::NoteNoTarget));
            };
            let to = self.dirs.need_runtime()?.join(TAILSCALE_INSTALLER);
            let mut got = Ok(());
            self.ui.busy(&mut || {
                got = mkdir_private(to.parent().unwrap_or(&to))
                    .map_err(Fail::Other)
                    .and_then(|()| fetch::get(&src, &to, &mut |_| {}));
            });
            got.map_err(|e| self.said(&e).0)?;
            cmds.push(vec![sh.display().to_string(), to.display().to_string()]);
        }
        if let Some(u) = self.sys.user.as_ref().filter(|_| !self.sys.root) {
            // Not here yet: where every distribution's package puts it.
            let ts = self.sys.tailscale().or_else(|| {
                let usr = self.sys.dirs.iter().find(|d| d.ends_with("usr/bin"));
                Some(usr.or(self.sys.dirs.first())?.join("tailscale"))
            });
            cmds.extend(ts.map(|t| {
                vec![
                    t.display().to_string(),
                    "set".into(),
                    format!("--operator={u}"),
                ]
            }));
        }
        Ok(cmds)
    }

    /// After the sudo moment, while the person is still here: signs in to Tailscale. Its row says
    /// how it went; the install goes on.
    fn join_tailnet(&mut self) {
        let Some(p) = self.answers.phone.take() else {
            return;
        };
        if let Some(r) = &self.dirs.runtime {
            let _ = std::fs::remove_file(r.join(TAILSCALE_INSTALLER));
        }
        let ours = p.missing && self.sys.linux && self.sys.tailscale().is_some();
        self.note_tailscale(if ours { "installed" } else { "yes" });
        let st = match p.root.and_then(|_| self.sign_in_to_tailscale()) {
            Ok(()) => St::Done(self.t(M::NoteConnected)),
            Err(why) => St::Warn(why),
        };
        self.ui.add("Tailscale".into(), st);
    }

    /// The address where the person signs in or makes their account, and its QR code, until this
    /// machine is connected or they leave it for later. On a Mac Tailscale's app does it: the
    /// address is where to get it.
    fn sign_in_to_tailscale(&mut self) -> Result<(), String> {
        let sys = self.sys.clone();
        let link = |title: M, url: String, hint: M| Link {
            title: title.get(self.lang).into(),
            url,
            hint: hint.get(self.lang).into(),
        };
        let later = self.t(M::NoteLater);
        if !sys.linux {
            let url = "https://tailscale.com/download".into();
            let app = link(M::TailscaleMacTitle, url, M::TailscaleMacHint);
            let on = self.ui.link(app, &mut || sys.on_tailnet());
            return on.then_some(()).ok_or(later);
        }
        let failed = |why: &str| M::NoteSysFailed.fill(self.lang, &[why]);
        let ts = sys.tailscale().ok_or_else(|| failed("tailscale"))?;
        // With no flags it changes nothing the person set before; it waits until they are in.
        let mut up = clio_core::child::command(&ts)
            .arg("up")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map(fetch::Reap)
            .map_err(|e| failed(&e.to_string()))?;
        let mut url = None;
        self.ui.busy(&mut || {
            let end = Instant::now() + Duration::from_secs(60);
            while Instant::now() < end {
                let st = tailnet::status_at(&ts);
                if tailnet::dns(&st).is_some() {
                    break;
                }
                url = tailnet::sign_in_at(&st);
                let gave_up = matches!(up.0.try_wait(), Ok(Some(s)) if !s.success());
                if url.is_some() || gave_up {
                    break;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        if let Some(url) = url {
            let sign_in = link(M::TailscaleTitle, url, M::TailscaleHint);
            let on = self.ui.link(sign_in, &mut || sys.on_tailnet());
            return on.then_some(()).ok_or(later);
        }
        if sys.on_tailnet() {
            return Ok(());
        }
        let _ = up.0.kill();
        let mut said = String::new();
        if let Some(mut e) = up.0.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut e, &mut said);
        }
        let why = said.lines().find(|l| !l.trim().is_empty());
        Err(failed(&sanitize::line(why.unwrap_or("tailscale up"))))
    }

    /// `clio update`'s questions: only the pending ones, each judged just before it is asked.
    /// Gives the steps that apply what was answered, the sudo moment's first when a ticked server
    /// needs system packages (its commands run right then, while the person is at the terminal).
    pub fn ask_pending(&mut self) -> Vec<Step> {
        self.answers.unticked = true;
        let mut steps = Vec::new();
        for q in &questions::QUESTIONS {
            if (q.pending)(&self.dirs)
                && let Some(rec) = (q.ask)(self)
            {
                self.answers.said.push((q.id, rec));
                steps.push(q.step);
            }
        }
        if !self.answers.packages.is_empty() {
            let out = self.sudo_moment();
            self.answers.system = Some(out);
            steps.insert(0, Step::System);
        }
        steps
    }

    /// Runs `steps`, each row updated as it goes; a failed one does not stop the others.
    pub fn all(&mut self, steps: &[Step]) {
        let (mut failed, mut skipped) = (Vec::new(), Vec::new());
        for (i, step) in steps.iter().enumerate() {
            self.ui.set(i, St::Working(None));
            let st = match self.one(*step, i) {
                Ok(Out::Done(n)) => St::Done(n),
                Ok(Out::Warn(n)) => St::Warn(n),
                Ok(Out::Skip(n)) => {
                    skipped.push(*step);
                    St::Skip(n)
                }
                Err(e) => {
                    self.failed = true;
                    failed.push(*step);
                    let (why, fix) = self.said(&e);
                    St::Failed(why, fix)
                }
            };
            self.ui.set(i, st);
            if self.replaced {
                break;
            }
        }
        // An answer whose step failed, or skipped what it asked for, is not noted: it is asked
        // again next time. `later` and `no` ask for nothing, so a skip keeps them.
        let mut said = std::mem::take(&mut self.answers.said);
        said.retain(|(id, rec)| {
            let nothing = matches!(rec.answer.as_str(), "later" | "no");
            !questions::QUESTIONS.iter().any(|q| {
                q.id == *id && (failed.contains(&q.step) || (!nothing && skipped.contains(&q.step)))
            })
        });
        questions::note(&self.dirs, said);
    }

    fn said(&self, e: &Fail) -> (String, String) {
        said(self.lang, e)
    }

    fn one(&mut self, step: Step, i: usize) -> FRes<Out> {
        match step {
            Step::Binaries => self.binaries(i),
            Step::Folders => self.folders(),
            Step::System => Ok(self
                .answers
                .system
                .take()
                .unwrap_or_else(|| Out::Skip(self.t(M::NoteSkipped)))),
            Step::Node => self.node(i),
            Step::Pi => self.pi(),
            Step::Memory => self.memory(i),
            Step::Vault => self.vault(),
            Step::Model => self.model(),
            Step::Judge => self.judge(),
            Step::Timer => self.timer(),
            Step::Skills => crate::cli::skills::ensure(&self.dirs)
                .map(|()| Out::Done(self.t(M::NoteDone)))
                .map_err(Fail::Other),
            Step::Mcp => Ok(self.mcp(i)),
            Step::Bridge => Ok(self.bridge()),
            Step::Doctor => {
                if let Some(line) = caps_off(&self.dirs).map_err(Fail::Other)? {
                    self.changes.push(line.into());
                }
                connectors_free(&self.dirs).map_err(Fail::Other)?;
                by_hand_free(&self.dirs).map_err(Fail::Other)?;
                let out = self.doctor();
                // Nothing is noted while it cannot be read (a generated phrase not yet seen
                // would be lost): the person is told once, here.
                if questions::answers_unreadable(&self.dirs) {
                    let line = self.t(M::NoteAnswersUnreadable);
                    return Ok(match out {
                        Out::Warn(n) => Out::Warn(format!("{line}; {n}")),
                        _ => Out::Warn(line),
                    });
                }
                Ok(out)
            }
            Step::StopVault => {
                // Without a runtime folder no vault of this home can be running.
                if self.dirs.runtime.is_some() {
                    vault::stop_server(&self.dirs).map_err(Fail::Other)?;
                }
                Ok(Out::Done(self.t(M::NoteDone)))
            }
            Step::RemoveTimer => self.remove_timer(),
            Step::RemoveNodePi => self.remove_node_pi(),
            Step::RemoveMemory(data) => Ok(self.remove_memory(data)),
            Step::RemoveBinaries => self.remove_binaries(),
            Step::RemoveData => self.remove_data(),
            Step::RemoveModel => {
                rm(&self.dirs.home.join(".cache/clio-models"))?;
                Ok(Out::Done(self.t(M::NoteRemoved)))
            }
        }
    }

    /// The Claude sign-in the person chose for the end: after the last step, the screen is
    /// handed to Claude Code's own `setup-token`, and the token it shows goes to the vault
    /// (`connect::claude_sign_in`). Whatever goes wrong leaves one thing: choosing the model again.
    pub fn sign_in(&mut self, steps: &[Step]) {
        let Some(c) = self.answers.sign_in_ready.take() else {
            return;
        };
        let row = steps.iter().position(|s| *s == Step::Model);
        let mut token = None;
        if !self.failed && self.blocked.is_none() && !self.replaced {
            let dirs = self.dirs.clone();
            let before = format!("{}\n{}", self.t(M::ClaudeBefore), self.t(M::ClaudeLeave));
            let ask = self.t(M::ClaudeCopy);
            self.ui.outside(&mut || {
                token = crate::cli::connect::claude_sign_in(&dirs, &before, &ask);
            });
        }
        let stored = token.is_some_and(|k| {
            crate::cli::connect::store_key(&self.dirs, c, &k)
                .and_then(|()| crate::cli::connect::switch_config(&self.dirs, c, c.default_model))
                .is_ok()
        });
        let st = if stored {
            St::Done(c.name.into())
        } else {
            self.leave(M::LeftModelAgain);
            St::Warn(self.t(M::NoteLater))
        };
        if let Some(i) = row {
            self.ui.set(i, st);
        }
    }

    fn progress(ui: &mut dyn Ui, i: usize, got: u64, total: u64) {
        ui.set(i, St::Working(Some((got, total))));
    }

    // ---- Clio's MCP catalog -------------------------------------------------------------------

    /// The catalog as a checklist (what is installed as the catalog has it is not offered again):
    /// web search ticked when it is not installed at all (not in `clio update`), the others not;
    /// then each ticked server's token the vault lacks, masked, or Esc for later. Playwright adds
    /// what Chromium needs to the sudo moment, or is left out where that cannot be done. Says the
    /// names ticked (`no`: none).
    pub(super) fn ask_mcp(&mut self) -> Option<String> {
        use crate::cli::mcp_servers;
        if self.opts.yes {
            return None;
        }
        let offer = mcp_servers::offered(&self.dirs);
        if offer.is_empty() {
            return None;
        }
        let es = self.lang == Lang::Es;
        let say = |t: &clio_toolhost::catalog::Text| if es { t.es.clone() } else { t.en.clone() };
        let mut lines = vec![self.t(M::McpHint), String::new()];
        lines.extend(
            offer
                .iter()
                .map(|e| format!("{}: {}", say(&e.title), say(&e.description))),
        );
        let root = mcp_servers::root(&self.dirs);
        let q = Ask::Checks {
            title: self.t(M::McpTitle),
            lines,
            options: offer.iter().map(|e| say(&e.title)).collect(),
            checked: offer
                .iter()
                .map(|e| {
                    !self.answers.unticked
                        && TICKED.contains(&e.name.as_str())
                        && clio_toolhost::mcp::load_state(&root, &e.name).is_none()
                })
                .collect(),
        };
        let Some(Answer::Checks(ticked)) = self.ui.ask(q) else {
            return None;
        };
        let names: Vec<&str> = offer
            .iter()
            .zip(&ticked)
            .filter(|(_, t)| **t)
            .map(|(e, _)| e.name.as_str())
            .collect();
        let said = if names.is_empty() {
            "no".to_owned()
        } else {
            names.join(",")
        };
        for (e, _) in offer.iter().zip(ticked).filter(|(_, t)| *t) {
            if e.browser {
                match self.browser_packages() {
                    Some(p) => self.answers.packages.extend(p),
                    None => {
                        self.answers.mcp_left = Some(self.t(M::NoteMcpNoLibs));
                        continue;
                    }
                }
            }
            let token = match e.secrets.first() {
                // Already in the vault for it: nothing to ask.
                Some(sec) if vault::allows(&self.dirs, &sec.name, "mcp", &sec.host) => None,
                Some(sec) if self.vault_coming() => {
                    let q = Ask::Secret {
                        title: self.f(M::McpTokenTitle, &[&say(&e.title)]),
                        lines: vec![say(&sec.where_), self.t(M::McpTokenHint)],
                        labels: vec![self.t(M::FieldToken)],
                        error: None,
                    };
                    self.secret(None, q)
                }
                _ => None,
            };
            self.answers.mcp.push((e.name.clone(), token));
        }
        Some(said)
    }

    /// What this system must install for Chromium to start: the packages of its missing libraries
    /// and `unzip`; `None` when libraries are missing and their packages are not known here.
    fn browser_packages(&self) -> Option<Vec<String>> {
        // macOS: Chromium brings its own frameworks, and `unzip` comes with the system.
        if !self.sys.linux {
            return Some(Vec::new());
        }
        let known = self
            .sys
            .find("ldconfig")
            .and_then(|l| {
                clio_core::child::command(l)
                    .arg("-p")
                    .stdin(Stdio::null())
                    .output()
                    .ok()
            })
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let os = std::fs::read_to_string(&self.sys.os_release).unwrap_or_default();
        let mut pkgs = fetch::chrome_packages(&known, &os)?;
        if self.sys.find("unzip").is_none() {
            pkgs.push("unzip".into());
        }
        Some(pkgs)
    }

    /// The servers ticked, installed as the person's yes (the tick) with the same checks, install
    /// and probe as `clio mcp add`; on an update, what the catalog has newer, and Chromium kept.
    /// A server that fails is a warning, never a failed install.
    fn mcp(&mut self, i: usize) -> Out {
        use crate::cli::mcp_servers;
        let update = self.opts.update.then(|| self.mcp_update(i));
        let chosen = std::mem::take(&mut self.answers.mcp);
        let mut warn: Vec<String> = self.answers.mcp_left.take().into_iter().collect();
        if chosen.is_empty() && warn.is_empty() {
            return update.unwrap_or_else(|| Out::Skip(self.t(M::NoteNone)));
        }
        if let Some(Out::Warn(n)) = update {
            warn.push(n);
        }
        let mut done = Vec::new();
        for (name, token) in chosen {
            let later = self.f(M::NoteMcpLater, &[&name, &name]);
            let Ok(e) = mcp_servers::catalog_entry(&name) else {
                warn.push(later);
                continue;
            };
            if self.blocked.is_some() {
                warn.push(later);
                continue;
            }
            if e.browser {
                let ui = &mut *self.ui;
                let got = mcp_servers::ensure_browser(&self.dirs, &mut |n| {
                    Self::progress(ui, i, n, 210_000_000_u64.max(n));
                });
                self.ui.set(i, St::Working(None));
                if got.is_err() {
                    warn.push(later);
                    continue;
                }
            }
            let dirs = self.dirs.clone();
            let mut r: Res<()> = Err(String::new());
            self.ui.busy(&mut || {
                r = (|| {
                    let id = if mcp_servers::installed_as_catalog(&dirs, &e) {
                        None
                    } else {
                        Some(mcp_servers::propose_catalog(&dirs, &e)?.id)
                    };
                    // A token the vault does not take leaves the server off, said below.
                    if let (Some(v), Some(sec)) = (&token, e.secrets.first()) {
                        let _ = mcp_servers::store_secret(&dirs, sec, v);
                    }
                    mcp_servers::finish_catalog(&dirs, &e, id.as_deref()).map(|_| ())
                })();
            });
            match r {
                Ok(()) if clio_toolhost::mcp::is_on(&mcp_servers::root(&self.dirs), &name) => {
                    done.push(name);
                }
                Ok(()) => warn.push(self.f(M::NoteMcpToken, &[&name, &name])),
                Err(_) => warn.push(later),
            }
        }
        let all = done
            .into_iter()
            .chain(warn.iter().cloned())
            .collect::<Vec<_>>();
        if warn.is_empty() {
            Out::Done(all.join(", "))
        } else {
            Out::Warn(all.join("; "))
        }
    }

    /// Clio's bridge to remote MCP servers, installed once (`Port::bridge`), and the bridge's older
    /// folders removed (`mcp_bridge::prune`). Without a Node it runs on it is skipped; any other
    /// failure is a warning: the first remote server installs it.
    fn bridge(&mut self) -> Out {
        use clio_brain::pi::install;
        // As Pi's: the tests (and a machine that installs Pi on its own) leave npm out.
        if std::env::var_os("CLIO_SKIP_PI_INSTALL").is_some() {
            return Out::Skip("CLIO_SKIP_PI_INSTALL".into());
        }
        let node = install::find_node(&crate::cli::pi::node_path(&self.dirs))
            .ok()
            .filter(|n| n.version >= crate::cli::mcp_bridge::MIN_NODE);
        let Some(node) = node else {
            return Out::Skip(self.t(M::NoteBridgeNoNode));
        };
        let dirs = self.dirs.clone();
        let mut r: Res<PathBuf> = Err(String::new());
        self.ui.busy(&mut || {
            r = crate::cli::mcp_servers::Port::new(dirs.clone(), Some(node.path.clone()))
                .and_then(|p| p.bridge());
            // Only here, once this Clio's bridge is whole: an older one's folder and old stages.
            crate::cli::mcp_bridge::prune(&crate::cli::mcp_servers::root(&dirs));
        });
        match r {
            Ok(_) => Out::Done(self.t(M::NoteDone)),
            Err(_) => Out::Warn(self.t(M::NoteBridgeLater)),
        }
    }

    /// On an update: each installed catalog server whose catalog version is newer is said (a new
    /// version is a new yes: nothing is installed), and Chromium is kept for the servers that
    /// read it.
    fn mcp_update(&mut self, i: usize) -> Out {
        use crate::cli::mcp_servers;
        let root = mcp_servers::root(&self.dirs);
        let names = clio_toolhost::mcp::names(&root);
        if names.is_empty() {
            return Out::Skip(self.t(M::NoteNone));
        }
        let browser = clio_toolhost::catalog::browser_dir(&root);
        let mut notes = Vec::new();
        for n in &names {
            let Some(m) = clio_toolhost::mcp::current_manifest(&root, n) else {
                continue;
            };
            let entry = clio_toolhost::catalog::for_installed(&m, &root);
            if let Some(e) = &entry
                && fetch::version(&e.version) > fetch::version(&m.version)
            {
                let note = self.f(M::NoteMcpNewer, &[n, &e.version, n]);
                self.changes.push(note.clone());
                notes.push(note);
            }
            // Its Chromium is not the catalog's any more: it starts again with a new yes.
            if let Some(old) = mcp_servers::browser_read(&self.dirs, &m)
                && old != browser
            {
                let rev = |p: &std::path::Path| {
                    p.file_name()
                        .map(|f| f.to_string_lossy().replace("chromium-", ""))
                        .unwrap_or_default()
                };
                let note = self.f(M::NoteMcpBrowser, &[n, &rev(&old), &rev(&browser), n]);
                self.changes.push(note.clone());
                notes.push(note);
            }
            if mcp_servers::reads_browser(&m, &root) {
                let ui = &mut *self.ui;
                if mcp_servers::ensure_browser(&self.dirs, &mut |b| {
                    Self::progress(ui, i, b, 210_000_000_u64.max(b));
                })
                .is_err()
                {
                    notes.push(self.f(M::NoteMcpLater, &[n, n]));
                }
            }
        }
        mcp_servers::prune_browsers(&self.dirs);
        if notes.is_empty() {
            Out::Done(self.t(M::NoteUpToDate))
        } else {
            Out::Warn(notes.join("; "))
        }
    }

    // ---- Clio's own binaries -----------------------------------------------------------------

    fn binaries(&mut self, i: usize) -> FRes<Out> {
        // install.sh just put them in place: nothing to look for.
        if self.opts.fresh {
            return Ok(Out::Done(self.t(M::NoteThere)));
        }
        let rel = match Release::find(&self.opts.bin) {
            Ok(r) => r,
            // Looking for a new version is `clio update`'s whole job; for the setup it is one
            // step of many.
            Err(e) if self.opts.release_required => return Err(e),
            Err(_) => return Ok(Out::Warn(self.t(M::NoteNoRelease))),
        };
        if !rel.is_newer() || self.opts.reexec {
            return Ok(Out::Done(self.t(M::NoteUpToDate)));
        }
        let ui = &mut *self.ui;
        let changed = fetch::install_binaries(&rel, &self.opts.bin, &mut |_, n| {
            Self::progress(ui, i, n, 0);
        })?;
        let from = env!("CARGO_PKG_VERSION");
        if changed {
            self.changes.push(format!("clio {from} → {}", rel.version));
            self.replaced = true;
        }
        Ok(Out::Done(self.f(M::NoteFromTo, &[from, &rel.version])))
    }

    // ---- the home ----------------------------------------------------------------------------

    fn folders(&mut self) -> FRes<Out> {
        let runtime = self
            .dirs
            .need_runtime()
            .map_err(|_| Fail::Said(M::FailRuntime, M::FixRuntime))?
            .to_path_buf();
        let mut created = false;
        for d in crate::cli::home::home_folders(&self.dirs)
            .into_iter()
            .chain([runtime])
        {
            created |= !d.is_dir();
            mkdir_private(&d)?;
        }
        if !clio_brain::memory_link::MemoryLink::db_path(&self.dirs.data).exists() {
            let model = clio_brain::memory_link::EmbedModel::none();
            clio_brain::memory_link::MemoryLink::open_write(&self.dirs.data, &model)?;
            created = true;
        }
        created |= crate::cli::home::write_default_config(&self.dirs)?;
        if self.opts.new_install {
            // The first conversation says what Clio does alone and reads: the chat's one-time
            // lines about it (away's, and the round's after its migration) are not said above it.
            let _ = crate::cli::away::take_told(&self.dirs);
            connectors_free(&self.dirs).map_err(Fail::Other)?;
            by_hand_free(&self.dirs).map_err(Fail::Other)?;
        }
        // The language the person chose, for Clio's first conversation; one chosen before stays.
        if Config::load(&self.dirs).is_ok_and(|c| c.ui.language.is_none()) {
            let code = self.lang.code();
            crate::cli::connect::edit_section(&self.dirs, "ui", true, |m| {
                m.insert("language".into(), code.into());
            })?;
            created = true;
        }
        Ok(Out::Done(self.t(if created {
            M::NoteCreated
        } else {
            M::NoteThere
        })))
    }

    // ---- the system: bubblewrap and lingering, with one sudo moment --------------------------

    /// Bubblewrap, lingering and, where the kernel needs it, bubblewrap's AppArmor profile: one
    /// moment with the exact commands shown, then the jail is tried. When it still cannot start,
    /// `blocked` says what to ask an administrator for.
    fn sudo_moment(&mut self) -> Out {
        if !self.sys.linux {
            return self.mac_system();
        }
        let bwrap = self.sys.find("bwrap").is_none();
        let linger = self.sys.linger_off();
        let extra = std::mem::take(&mut self.answers.packages);
        // Only where the kernel restricts user namespaces, no profile names bwrap yet, and the jail
        // does not start already: a second profile for the same path breaks bwrap.
        let profile = self.sys.userns_restricted()
            && !self.sys.bwrap_profiled()
            && (bwrap || !self.sys.jail_ready());
        let pkgs: Vec<String> = bwrap.then(|| "bubblewrap".to_owned()).into_iter().collect();
        let pm = self.sys.package_manager(&pkgs);
        let mut cmds: Vec<Vec<String>> = Vec::new();
        if !pkgs.is_empty()
            && let Some((_, install)) = &pm
        {
            cmds.extend(install.iter().cloned());
        }
        // The browser's own install, last: an optional server never stops the jail's commands.
        // Its package list is fresh when bubblewrap's install refreshed it.
        let browser_cmds: Vec<Vec<String>> = match self.sys.package_manager(&extra) {
            Some((_, c)) if !extra.is_empty() => c
                .into_iter()
                .filter(|c| cmds.is_empty() || !c.iter().any(|a| a == "update"))
                .collect(),
            _ => Vec::new(),
        };
        if linger && let (Some(lc), Some(u)) = (self.sys.find("loginctl"), self.sys.user.clone()) {
            cmds.push(vec![lc.display().to_string(), "enable-linger".into(), u]);
        }
        let file = self.sys.apparmor.join("clio-bwrap").display().to_string();
        let profile_cmds = match (
            profile,
            self.sys.find("tee"),
            self.sys.find("apparmor_parser"),
        ) {
            (true, Some(tee), Some(parser)) => vec![
                vec![tee.display().to_string(), file.clone()],
                vec![parser.display().to_string(), "-r".into(), file],
            ],
            _ => Vec::new(),
        };
        let out = self.moment(
            (bwrap, !extra.is_empty()),
            linger,
            pm.as_ref(),
            [&cmds, &profile_cmds, &browser_cmds],
        );
        if self.sys.jail_ready() {
            return out;
        }
        self.blocked = Some(if self.sys.find("bwrap").is_none() {
            M::LeftJailBwrap
        } else if self.sys.userns_restricted() {
            M::LeftJailUserns
        } else {
            M::LeftJailOther
        });
        match out {
            Out::Done(_) => Out::Warn(self.t(M::NoteNoJail)),
            o => o,
        }
    }

    /// macOS: nothing to install and no `sudo` (the jail and launchd come with the system). The jail
    /// needs Apple's command line tools: without them, or without a jail that starts, Clio does not
    /// start, and the end says what to do.
    fn mac_system(&mut self) -> Out {
        if !self.sys.apple_tools() {
            self.blocked = Some(M::LeftAppleTools);
            return Out::Warn(self.t(M::NoteAppleTools));
        }
        if !self.sys.jail_ready() {
            self.blocked = Some(M::LeftJailMac);
            return Out::Warn(self.t(M::NoteNoJail));
        }
        Out::Done(self.t(M::NoteMac))
    }

    /// `(bwrap, browser)`: bubblewrap, and what Chromium needs, are to be installed. What
    /// Tailscale needs (`Run::ask_phone`) goes in the same moment.
    fn moment(
        &mut self,
        (bwrap, browser): (bool, bool),
        linger: bool,
        pm: Option<&(String, Vec<Vec<String>>)>,
        [cmds, profile_cmds, browser_cmds]: [&[Vec<String>]; 3],
    ) -> Out {
        let (phone_cmds, missing) = match &self.answers.phone {
            Some(Phone {
                root: Ok(c),
                missing,
            }) => (c.clone(), *missing),
            _ => (Vec::new(), false),
        };
        let system = bwrap || browser || linger || !profile_cmds.is_empty();
        if !system && phone_cmds.is_empty() {
            return Out::Done(self.t(M::NoteThere));
        }
        if [cmds, profile_cmds, browser_cmds, &phone_cmds]
            .iter()
            .all(|c| c.is_empty())
        {
            return Out::Warn(self.t(M::NoteNoPkg));
        }
        let sudo = if self.sys.root {
            None
        } else {
            match self.sys.find("sudo") {
                Some(s) => Some(s),
                None if bwrap => return Out::Warn(self.t(M::NoteNoSudo)),
                None if linger => return Out::Warn(self.t(M::NoteNoSudoLinger)),
                None if browser => return Out::Warn(self.t(M::NoteNoSudoLibs)),
                None => return Out::Warn(self.t(M::NoteNoJail)),
            }
        };
        let shown = |c: &[String]| {
            format!(
                "{}{}",
                if sudo.is_some() { "sudo " } else { "" },
                c.join(" ")
            )
        };
        if !self.opts.yes {
            let mut lines = Vec::new();
            if bwrap {
                lines.push(self.f(M::SudoBwrap, &[pm.map_or("", |(n, _)| n.as_str())]));
            }
            if browser {
                lines.push(self.t(M::SudoBrowser));
            }
            if linger {
                lines.push(self.t(M::SudoLinger));
            }
            if missing {
                lines.push(self.t(M::SudoTailscale));
            }
            if !phone_cmds.is_empty() {
                lines.push(self.t(M::SudoOperator));
            }
            lines.push(self.t(M::SudoRuns));
            lines.extend(cmds.iter().map(|c| format!("  {}", shown(c))));
            if !profile_cmds.is_empty() {
                lines.push(self.t(M::SudoProfile));
                lines.extend(profile_cmds.iter().map(|c| format!("  {}", shown(c))));
            }
            lines.extend(phone_cmds.iter().map(|c| format!("  {}", shown(c))));
            lines.extend(browser_cmds.iter().map(|c| format!("  {}", shown(c))));
            lines.push(self.t(M::SudoHow));
            let q = Ask::Choice {
                title: self.t(M::SudoTitle),
                lines,
                options: vec![self.t(M::SudoGo), self.t(M::SudoSkip)],
                default: 0,
            };
            if !matches!(self.ui.ask(q), Some(Answer::Choice(0))) {
                let skipped = self.t(M::NoteSkipped);
                if let Some(p) = &mut self.answers.phone {
                    p.root = Err(skipped);
                }
                return if system {
                    Out::Warn(self.t(M::NoteSysSkipped))
                } else {
                    Out::Done(self.t(M::NoteThere))
                };
            }
        }
        // The terminal is the person's while these run: `sudo` asks there, once (its own
        // timestamp covers the next command), and Clio never reads the password. Each command is
        // printed before it runs.
        let mut failed = None;
        let mut browser_failed = false;
        let mut phone_failed = None;
        let sys = &self.sys;
        self.ui.outside(&mut || {
            for c in cmds {
                println!("$ {}", shown(c));
                // One broken repository fails `apt-get update`; the install may still work.
                if !as_root(sudo.as_deref(), c, None) && !c.iter().any(|a| a == "update") {
                    failed = Some(fetch::name_of(&c[0]));
                    break;
                }
            }
            if failed.is_none() && !profile_cmds.is_empty() && !sys.jail_ready() {
                for (i, c) in profile_cmds.iter().enumerate() {
                    println!("$ {}", shown(c));
                    let text = (i == 0).then_some(super::BWRAP_PROFILE);
                    if !as_root(sudo.as_deref(), c, text) {
                        failed = Some(fetch::name_of(&c[0]));
                        break;
                    }
                }
            }
            for c in &phone_cmds {
                println!("$ {}", shown(c));
                if !as_root(sudo.as_deref(), c, None) {
                    let names: Vec<String> = c.iter().map(|a| fetch::name_of(a)).collect();
                    phone_failed = Some(names.join(" "));
                    break;
                }
            }
            for c in browser_cmds {
                println!("$ {}", shown(c));
                if !as_root(sudo.as_deref(), c, None) && !c.iter().any(|a| a == "update") {
                    browser_failed = true;
                    break;
                }
            }
        });
        if let (Some(what), Some(p)) = (phone_failed, &mut self.answers.phone) {
            p.root = Err(M::NoteSysFailed.fill(self.lang, &[&what]));
        }
        // Playwright's row says it; the rest of the install goes on.
        if browser_failed {
            self.answers.mcp.retain(|(n, _)| {
                crate::cli::mcp_servers::catalog_entry(n).is_ok_and(|e| !e.browser)
            });
            self.answers.mcp_left = Some(self.t(M::NoteMcpLibsFailed));
        }
        match failed {
            Some(what) => Out::Warn(self.f(M::NoteSysFailed, &[&what])),
            None => Out::Done(self.t(M::NoteDone)),
        }
    }

    // ---- Node, Pi, clio-memory ---------------------------------------------------------------

    fn node(&mut self, i: usize) -> FRes<Out> {
        let Some(a) = self.pins.node.clone() else {
            return Ok(Out::Warn(self.t(M::NoteNoTarget)));
        };
        let ui = &mut *self.ui;
        let size = 30_000_000;
        match fetch::install_node(&self.dirs.data, &a, &mut |n| {
            Self::progress(ui, i, n, size.max(n));
        })? {
            None => Ok(Out::Done(a.version.clone())),
            Some(old) => Ok(Out::Done(self.changed("Node", &old, &a.version))),
        }
    }

    /// `name from → to` recorded, and the row's note.
    fn changed(&mut self, name: &str, from: &str, to: &str) -> String {
        if from.is_empty() {
            self.changes.push(format!("{name} {to}"));
            self.f(M::NoteInstalled, &[to])
        } else {
            self.changes.push(format!("{name} {from} → {to}"));
            self.f(M::NoteFromTo, &[from, to])
        }
    }

    fn pi(&mut self) -> FRes<Out> {
        use clio_brain::pi::install;
        // As `clio init`: the tests (and a machine that installs Pi on its own) leave it out.
        if std::env::var_os("CLIO_SKIP_PI_INSTALL").is_some() {
            return Ok(Out::Skip("CLIO_SKIP_PI_INSTALL".into()));
        }
        let paths = crate::cli::pi::paths(&self.dirs);
        if let Ok(i) = install::locate(&paths)
            && install::is_current(&i)
        {
            return Ok(Out::Done(i.version));
        }
        let before = std::fs::read_dir(&paths.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| install::installed_version(&e.path()))
            .max();
        let node = crate::cli::pi::node_path(&self.dirs);
        let mut r = None;
        self.ui.busy(&mut || {
            r = Some(
                paths
                    .ensure()
                    .and_then(|()| install::install(&paths, &node))
                    .map_err(|e| e.to_string()),
            );
        });
        let i = r.unwrap_or_else(|| Err("Pi was not installed".into()))?;
        // An earlier version's folder goes once the pinned one is in place.
        for e in std::fs::read_dir(&paths.root)
            .into_iter()
            .flatten()
            .flatten()
        {
            let p = e.path();
            if p != i.dir && install::installed_version(&p).is_some() {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
        Ok(Out::Done(self.changed(
            "Pi",
            before.as_deref().unwrap_or(""),
            &i.version,
        )))
    }

    fn memory(&mut self, i: usize) -> FRes<Out> {
        let Some(m) = self.pins.memory.clone() else {
            return Ok(Out::Warn(self.t(M::NoteNoTarget)));
        };
        let bin = self.dirs.home.join(".local/bin");
        let ui = &mut *self.ui;
        let replaced = fetch::install_memory(&bin, &m, &mut |n| Self::progress(ui, i, n, 0))?;
        // Without its model the memory searches by text: a failure here is said and left for the
        // next update, which tries again (what was verified stays).
        let mut later = Vec::new();
        // The judge after the model: it runs on the runtime the model brought.
        for (pin, note) in [
            (self.pins.model.clone(), M::NoteModelLater),
            (self.pins.judge.clone(), M::NoteJudgeLater),
        ] {
            let Some(model) = pin else { continue };
            let total = fetch::model_size(&model);
            let ui = &mut *self.ui;
            let res = fetch::install_model(&self.dirs.home, &model, &mut |n| {
                Self::progress(ui, i, n, total.max(n));
            });
            if res.is_err() {
                later.push(self.t(note));
            } else if note == M::NoteJudgeLater && model.dir != TEMIS_BEFORE_DIR {
                // The judge before this one goes only once this one is verified in place.
                let _ = std::fs::remove_dir_all(self.dirs.home.join(TEMIS_BEFORE_DIR));
            }
        }
        let have = fetch::memory_installed(&bin).unwrap_or_else(|| m.version.clone());
        let note = match replaced {
            Some(old) => self.changed("clio-memory", &old, &m.version),
            None if fetch::version(&have) > fetch::version(&m.version) => {
                self.f(M::NoteNewer, &[&have])
            }
            None => have,
        };
        Ok(if later.is_empty() {
            Out::Done(note)
        } else {
            Out::Warn(later.join("; "))
        })
    }

    // ---- the vault, the model and the judge --------------------------------------------------

    /// A secret from the file the flags named, else from the person (`None`: later).
    fn secret(&mut self, file: Option<&PathBuf>, q: Ask) -> Option<SecretValue> {
        if let Some(f) = file {
            return secret_file(f);
        }
        match self.ui.ask(q) {
            Some(Answer::Secret(v)) if !v.is_empty() => Some(v),
            _ => None,
        }
    }

    /// Whether there will be an open vault to keep a key in.
    fn vault_coming(&self) -> bool {
        self.answers.pass.is_some() || vault::unlocked(&self.dirs).is_ok()
    }

    /// A new vault's passphrase (kept for the vault step), or the existing one's, opened right
    /// away: a mistyped one is asked again. Says `yes` or `later` for a new vault the person
    /// answered at the screen; an existing vault is already set up, so nothing.
    pub(super) fn ask_vault(&mut self) -> Option<String> {
        if self.opts.no_vault || self.dirs.runtime.is_none() {
            return None;
        }
        let new = match vault::state(&self.dirs) {
            vault::State::Open => return None,
            vault::State::Missing => true,
            _ => false,
        };
        // A vault whose passphrase is sealed here opens with it: nothing to ask (a new install's
        // passphrase was never shown). A seal that does not open it asks as always.
        if vault_seal::sealed(&self.dirs) && vault::start_sealed(&self.dirs) == Ok(true) {
            return None;
        }
        let file = self.opts.passphrase_file.clone();
        if new
            && self.opts.new_install
            && file.is_none()
            && let Some(pass) = self.generated_sealed()
        {
            self.answers.pass = Some(pass);
            self.answers.generated = true;
            self.answers
                .said
                .push(("vault.phrase", questions::Record::new("generated")));
            return Some("yes".into());
        }
        if self.page {
            return None;
        }
        let mut error = None;
        for _ in 0..3 {
            let (title, hint) = if new {
                (M::VaultNewTitle, M::VaultNewHint)
            } else {
                (M::VaultOpenTitle, M::VaultOpenHint)
            };
            let q = Ask::Secret {
                title: self.t(title),
                lines: vec![self.t(hint)],
                labels: if new {
                    vec![self.t(M::FieldPass), self.t(M::FieldAgain)]
                } else {
                    vec![self.t(M::FieldPass)]
                },
                error: error.take(),
            };
            if new && file.is_none() {
                // Esc says nothing; an empty passphrase is "later".
                let pass = match self.ui.ask(q)? {
                    Answer::Secret(v) if !v.is_empty() => Some(v),
                    _ => None,
                };
                let said = if pass.is_some() { "yes" } else { "later" };
                self.answers.pass = pass;
                return (!self.opts.yes).then(|| said.into());
            }
            let pass = self.secret(file.as_ref(), q)?;
            if new {
                self.answers.pass = Some(pass);
                return None;
            }
            match vault::start_with(&self.dirs, &pass) {
                Ok(_) => {
                    self.answers.known = Some(pass);
                    return None;
                }
                Err(e) if e.contains("wrong passphrase") && file.is_none() => {
                    error = Some(self.t(M::ErrWrongPass));
                }
                Err(e) if e.contains("wrong passphrase") => break,
                Err(e) => {
                    self.answers.vault = Some(Fail::Other(e));
                    return None;
                }
            }
        }
        self.answers.vault = Some(Fail::Said(M::FailPass, M::FixPass));
        None
    }

    /// A new install's passphrase: generated, sealed to this machine and read back before any vault
    /// is made with it, so the vault never has a passphrase nobody can get. It goes nowhere else
    /// (no question, row or note). `None`, and nothing left sealed: this machine cannot seal it,
    /// or the seal did not give it back; the person is asked as always.
    fn generated_sealed(&self) -> Option<SecretValue> {
        if !vault_seal::available() {
            return None;
        }
        let pass = vault_seal::generated().ok()?;
        let back =
            vault_seal::seal(&self.dirs, &pass).and_then(|()| vault_seal::unseal(&self.dirs));
        if matches!(&back, Ok(Some(b)) if b.expose() == pass.expose()) {
            return Some(pass);
        }
        // No vault exists (a new install): what was sealed opens nothing.
        let _ = vault_seal::forget(&self.dirs);
        None
    }

    /// Whether the vault should open by itself (`vault.unattended`): `yes` keeps the passphrase for
    /// the vault step to seal. It is the one just given for a new vault or typed for the existing
    /// one; only an update of a vault whose passphrase was not asked this run asks it, once.
    pub(super) fn ask_sealed(&mut self) -> Option<String> {
        // Only this question uses it: what it does not seal is dropped (zeroed) here.
        let known = self.answers.known.take();
        // Sealed already, before the vault is made: it opens by itself.
        if self.answers.generated {
            return Some("yes".into());
        }
        let (new, exists) = (
            self.answers.pass.is_some(),
            vault::state(&self.dirs) != vault::State::Missing,
        );
        if self.opts.yes
            || self.opts.no_vault
            || self.answers.vault.is_some()
            || self.dirs.runtime.is_none()
            || !(new || exists)
            || !vault_seal::available()
            || vault_seal::sealed(&self.dirs)
        {
            return None;
        }
        let q = Ask::Choice {
            title: self.t(M::UnattendedTitle),
            lines: vec![self.t(M::UnattendedHint)],
            options: vec![self.t(M::UnattendedYes), self.t(M::UnattendedNo)],
            default: 0,
        };
        match self.ui.ask(q)? {
            Answer::Choice(0) => {}
            Answer::Choice(1) => return Some("no".into()),
            _ => return None,
        }
        let again = |p: &SecretValue| SecretValue::new(p.expose().to_owned());
        let pass = match self.answers.pass.as_ref().or(known.as_ref()) {
            Some(p) => again(p),
            None => self.ask_open_pass()?,
        };
        self.answers.seal = Some(pass);
        Some("yes".into())
    }

    /// The existing vault's passphrase, checked by opening the vault: a mistyped one is asked
    /// again.
    fn ask_open_pass(&mut self) -> Option<SecretValue> {
        let file = self.opts.passphrase_file.clone();
        let mut error = None;
        for _ in 0..3 {
            let q = Ask::Secret {
                title: self.t(M::VaultOpenTitle),
                lines: vec![self.t(M::VaultOpenHint)],
                labels: vec![self.t(M::FieldPass)],
                error: error.take(),
            };
            let pass = self.secret(file.as_ref(), q)?;
            match vault::start_with(&self.dirs, &pass) {
                Ok(_) => return Some(pass),
                Err(e) if e.contains("wrong passphrase") && file.is_none() => {
                    error = Some(self.t(M::ErrWrongPass));
                }
                Err(_) => return None,
            }
        }
        None
    }

    fn vault(&mut self) -> FRes<Out> {
        let out = self.open_vault();
        if out.is_err()
            && self.answers.generated
            && vault::state(&self.dirs) == vault::State::Missing
        {
            // No vault was made with the generated passphrase: its seal opens nothing, and the
            // next run asks for one as always. Once a vault file has it, the seal is its only copy.
            let _ = vault_seal::forget(&self.dirs);
            self.answers.said.retain(|(id, _)| *id != "vault.phrase");
        }
        let out = out?;
        // The vault now has the generated passphrase: noted at once, not after the last step, so a
        // run that stops here still warns (doctor) and shows it (the first day).
        if self.answers.generated {
            let now = self
                .answers
                .said
                .iter()
                .filter(|(id, _)| matches!(*id, "vault.phrase" | "first_day"))
                .cloned()
                .collect();
            questions::try_note(&self.dirs, now).map_err(Fail::Other)?;
        }
        // The vault is open: seal the passphrase only if it opens it (`seal_checked`). A seal that
        // fails is a warning, not a failed install: the vault works, and the question is asked
        // again next time (not noted as answered).
        let Some(pass) = self.answers.seal.take() else {
            return Ok(out);
        };
        let Err(e) = vault::seal_checked(&self.dirs, &pass, vault_seal::seal) else {
            return Ok(out);
        };
        self.answers
            .said
            .retain(|(id, _)| *id != "vault.unattended");
        let (Out::Done(n) | Out::Warn(n) | Out::Skip(n)) = out;
        let why = self.f(M::NoteSealFailed, &[e.lines().next().unwrap_or("")]);
        Ok(Out::Warn(format!("{n}; {why}")))
    }

    fn open_vault(&mut self) -> FRes<Out> {
        if self.opts.no_vault {
            self.leave(M::LeftVault);
            return Ok(Out::Skip(self.t(M::NoteSkipped)));
        }
        self.dirs
            .need_runtime()
            .map_err(|_| Fail::Said(M::FailRuntime, M::FixRuntime))?;
        if let Some(e) = self.answers.vault.take() {
            self.leave(M::LeftVault);
            return Err(e);
        }
        if vault::state(&self.dirs) == vault::State::Open {
            return Ok(Out::Done(self.t(M::NoteOpened)));
        }
        let Some(pass) = self.answers.pass.take() else {
            if self.page {
                return Ok(Out::Skip(self.t(M::NoteOnPage)));
            }
            self.leave(M::LeftVault);
            return Ok(Out::Warn(self.t(M::NoteLater)));
        };
        vault::start_with(&self.dirs, &pass).map_err(Fail::Other)?;
        Ok(Out::Done(self.t(M::NoteNewVault)))
    }

    fn connected(&self) -> Option<&'static Connector> {
        connected(&self.dirs)
    }

    /// Says the connector chosen at the screen (also with its key or sign-in left), or `later`.
    /// The one question about the person's own Claude Code (S-97): with a yes there is no key to ask.
    pub(super) fn ask_own_claude(&mut self) -> Option<String> {
        use crate::cli::own_claude;
        if self.opts.no_model || self.opts.yes || self.page || own_claude::on(&self.dirs) {
            return None;
        }
        let found = own_claude::found(&self.dirs.home)?;
        // A person who chose another model keeps it: only the skills are offered.
        let session = found.session && self.connected().is_none_or(|c| c.name == "claude");
        let q = Ask::Choice {
            title: match found.skills {
                0 => self.t(M::OwnClaudeTitleNone),
                1 => self.t(M::OwnClaudeTitleOne),
                n => self.f(M::OwnClaudeTitle, &[&n.to_string()]),
            },
            lines: vec![self.t(if session {
                M::OwnClaudeHint
            } else {
                M::OwnClaudeSkillsHint
            })],
            options: vec![self.t(M::OwnClaudeYes), self.t(M::OwnClaudeNo)],
            default: 0,
        };
        if !matches!(self.ui.ask(q)?, Answer::Choice(0)) {
            return Some("no".into());
        }
        self.answers.own_claude = Some(session);
        Some("yes".into())
    }

    pub(super) fn ask_model(&mut self) -> Option<String> {
        if self.answers.own_claude == Some(true) {
            return None;
        }
        if self.opts.no_model || self.page || !self.vault_coming() || self.connected().is_some() {
            return None;
        }
        let c = if self.opts.yes {
            self.opts.connector.as_deref().and_then(by_name)
        } else {
            let q = Ask::Choice {
                title: self.t(M::ModelTitle),
                lines: vec![self.t(M::ModelHint)],
                options: vec![
                    self.t(M::ModelClaude),
                    self.t(M::ModelApi),
                    self.t(M::ModelOpencode),
                    self.t(M::ModelLater),
                ],
                default: 0,
            };
            match self.ui.ask(q)? {
                Answer::Choice(0) => by_name("claude"),
                Answer::Choice(1) => by_name("anthropic-api"),
                Answer::Choice(2) => by_name("opencode"),
                _ => return Some("later".into()),
            }
        };
        let c = c?;
        let said = (!self.opts.yes).then(|| c.name.to_owned());
        // A Claude subscription: a sign-in when the install finishes (`Run::sign_in`); pasting a
        // token is `clio connect claude` or `--key-file`.
        if c.name == "claude" && !self.opts.yes {
            self.answers.sign_in = true;
            self.answers.model = Some((c, None));
            return said;
        }
        let hint = match c.name {
            "claude" => M::KeyClaudeHint,
            "anthropic-api" => M::KeyApiHint,
            _ => M::KeyOpencodeHint,
        };
        let file = self.opts.key_file.clone();
        let mut error = None;
        let key = loop {
            let q = Ask::Secret {
                title: self.f(M::KeyTitle, &[c.name]),
                lines: vec![self.t(hint)],
                labels: vec![self.t(M::FieldKey)],
                error: error.take(),
            };
            let Some(k) = self.secret(file.as_ref(), q) else {
                break None;
            };
            // A file's value is checked when it is stored: the step says what is wrong.
            if file.is_some() || k.expose().trim().starts_with(c.key_prefix) {
                break Some(k);
            }
            error = Some(self.f(M::ErrPrefix, &[c.key_prefix]));
        };
        self.answers.model = Some((c, key));
        said
    }

    fn model(&mut self) -> FRes<Out> {
        if self.opts.no_model {
            self.leave(M::LeftModel);
            return Ok(Out::Skip(self.t(M::NoteSkipped)));
        }
        if let Some(session) = self.answers.own_claude.take() {
            let tried = crate::cli::connect::use_own(&self.dirs, session)?;
            if session {
                return Ok(match tried {
                    None => Out::Done(self.t(M::NoteOwnClaude)),
                    Some(e) => Out::Warn(sanitize::line(&e)),
                });
            }
        }
        if vault::unlocked(&self.dirs).is_err() {
            self.leave(M::LeftVault);
            return Ok(Out::Skip(self.t(if self.page {
                M::NoteOnPage
            } else {
                M::NoteNoVault
            })));
        }
        if let Some(c) = self.connected() {
            return Ok(Out::Done(c.name.into()));
        }
        let Some((c, key)) = self.answers.model.take() else {
            if self.page {
                return Ok(Out::Skip(self.t(M::NoteOnPage)));
            }
            self.leave(M::LeftModel);
            return Ok(Out::Warn(self.t(M::NoteLater)));
        };
        if crate::cli::home::lacks_bridge(&self.dirs, c) {
            return Err(Fail::Other(
                "the Claude bridge (pi-claude-agent-sdk) is missing: clio pi install".into(),
            ));
        }
        if std::mem::take(&mut self.answers.sign_in) {
            self.answers.sign_in_ready = Some(c);
            return Ok(Out::Skip(self.t(M::NoteAtEnd)));
        }
        let Some(key) = key else {
            self.leave(if c.name == "claude" {
                M::LeftModelAgain
            } else {
                M::LeftModel
            });
            return Ok(Out::Warn(self.t(M::NoteLater)));
        };
        if !key.expose().trim().starts_with(c.key_prefix) {
            return Err(Fail::Other(self.f(M::ErrPrefix, &[c.key_prefix])));
        }
        let key = SecretValue::new(key.expose().trim().to_owned());
        crate::cli::connect::store_key(&self.dirs, c, &key)?;
        crate::cli::connect::switch_config(&self.dirs, c, c.default_model)?;
        Ok(Out::Done(c.name.into()))
    }

    /// The judge, with no question: it goes local once its model is here, after the memory step
    /// brought it. A judge already local (on or off), or one the person pointed elsewhere, is left
    /// as it is; one at the retired Temis server, whatever was noted, goes local too.
    fn judge(&mut self) -> FRes<Out> {
        let jev = match Config::load(&self.dirs) {
            Ok(c) => c.jev,
            Err(e) => return Ok(Out::Skip(sanitize::line(&e))),
        };
        let label = clio_memory::setup::TEMIS_LABEL;
        if jev.local {
            return Ok(if jev.enabled {
                Out::Done(self.f(M::NoteJudgeLocal, &[label]))
            } else {
                Out::Skip(self.t(M::NoteJudgeOff))
            });
        }
        // Off with an address: turned off on purpose (never set up has none).
        if !jev.enabled && jev.base_url.is_some() {
            return Ok(Out::Skip(self.t(M::NoteJudgeOff)));
        }
        // The retired Temis server is no choice any more: the adapter refuses it.
        let retired = crate::cli::jev::is_retired_temis(jev.base_url.as_deref());
        if jev.enabled && !retired {
            return Ok(Out::Done(self.t(M::NoteThere)));
        }
        // Its files and the runtime's library, as the judge and the doctor ask.
        let here = self.pins.judge.as_ref().map(|pin| {
            fetch::model_present(&self.dirs.home, pin)
                && clio_memory::setup::runtime_library(&self.dirs.home).is_file()
        });
        match here {
            Some(true) => {}
            _ if retired => return Ok(Out::Warn(self.t(M::NoteJudgeRetired))),
            None => return Ok(Out::Skip(self.t(M::NoteJudgeNoRuntime))),
            Some(false) => return Ok(Out::Warn(self.t(M::NoteJudgeLater))),
        }
        // `base_url` stays: a Clio 0.12 still running ignores `local` and would read `enabled`
        // with no address as TypeSafe; this version ignores it under `local`.
        crate::cli::connect::edit_section(&self.dirs, "jev", true, |m| {
            m.insert("enabled".into(), true.into());
            m.insert("local".into(), true.into());
        })?;
        self.changes.push(self.f(M::JudgeNowLocal, &[label]));
        Ok(Out::Done(self.f(M::NoteJudgeLocal, &[label])))
    }

    // ---- the timer, the doctor ---------------------------------------------------------------

    fn timer(&mut self) -> FRes<Out> {
        let Some(sc) = self.sys.find(crate::cli::timer::TOOL) else {
            return Ok(Out::Skip(self.t(M::NoteSkipped)));
        };
        let home = &self.dirs.home;
        // A page that runs serves the replaced binary's: it starts again with the new one.
        if self.opts.update && crate::cli::timer::web_on(home, Some(&sc)) {
            let _ = crate::cli::timer::web_restart(home, Some(&sc));
        }
        let on = crate::cli::timer::on(home, Some(&sc));
        if !on && crate::cli::services::timer_kept_off(&self.dirs) {
            return Ok(Out::Skip(self.t(M::NoteKeptOff)));
        }
        if self.opts.update && on {
            let ok = crate::cli::timer::restart(&sc);
            return Ok(if ok {
                Out::Done(self.t(M::NoteRestarted))
            } else {
                Out::Warn(self.t(M::NoteOff))
            });
        }
        if on {
            return Ok(Out::Done(self.t(M::NoteOn)));
        }
        // Its first minute must know that this is the first day; the rest is noted after the last step.
        let first = self.answers.said.iter().filter(|a| a.0 == "first_day");
        questions::note(&self.dirs, first.cloned().collect());
        // No user session for the scheduler (a container, WSL, ssh into a Mac): said, and what was
        // just written goes.
        if crate::cli::services::set_up(&self.dirs, &self.opts.exe, &sc).is_err() {
            return Ok(Out::Warn(self.t(M::NoteTimerLater)));
        }
        Ok(Out::Done(self.t(M::NoteOn)))
    }

    fn doctor(&mut self) -> Out {
        if !self.opts.doctor {
            return Out::Skip(self.t(M::NoteSkipped));
        }
        // One line in the installer's language; `clio doctor` has them all.
        let r = crate::cli::doctor::collect_with(&self.dirs, false);
        let bad = r
            .checks
            .iter()
            .any(|c| c.level == crate::cli::ui::Level::Fail);
        let line = self.t(if bad {
            M::NoteDoctorIssues
        } else {
            M::NoteDoctorOk
        });
        if bad {
            Out::Warn(line)
        } else {
            Out::Done(line)
        }
    }

    // ---- removing ----------------------------------------------------------------------------

    fn remove_timer(&mut self) -> FRes<Out> {
        let sc = self.sys.find(crate::cli::timer::TOOL);
        // The page's service goes with the timer, set up the same way.
        crate::cli::timer::web_remove(&self.dirs.home, sc.as_deref()).map_err(Fail::Other)?;
        let r = crate::cli::timer::disable_in(&self.dirs.home, sc.as_deref());
        // The scheduler not answering (no user session) is said; the files are gone either way.
        Ok(match r {
            Ok(_) => Out::Done(self.t(M::NoteRemoved)),
            Err(e) if crate::cli::timer::files_exist(&self.dirs.home) => {
                return Err(Fail::Other(e));
            }
            Err(_) => Out::Warn(self.t(M::NoteRemovedNoSystemd)),
        })
    }

    /// The private Node and Pi's installed versions; Pi's sessions, agent and home folders are
    /// the person's conversations and stay.
    fn remove_node_pi(&mut self) -> FRes<Out> {
        rm(&fetch::node_dir(&self.dirs.data))?;
        let root = crate::cli::pi::paths(&self.dirs).root;
        for e in std::fs::read_dir(&root).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if fetch::version(&name).is_some() || name.starts_with(".install-") {
                rm(&e.path())?;
            }
        }
        Ok(Out::Done(self.t(M::NoteRemoved)))
    }

    /// clio-memory's own uninstall (its MCP, skills and line in each agent, its sleep, its daemon;
    /// with `data` its memory, which it takes only from the person), then the memory's sleep timer
    /// if it runs this `clio`, which goes with it. Whatever fails is said in the row; the removal
    /// goes on.
    fn remove_memory(&mut self, data: bool) -> Out {
        let mut said = Vec::new();
        let bin = self.dirs.home.join(".local/bin/clio-memory");
        if bin.is_file() {
            let mut c = clio_core::child::command(&bin);
            c.args(["uninstall", "--yes"])
                .env("CLIO_MEMORY_DATA", &self.dirs.data)
                .stdin(Stdio::null());
            if data {
                c.arg("--data").env("CLIO_MEMORY_AS_PERSON", "1");
            }
            match c.output() {
                Ok(o) => {
                    let text = format!(
                        "{}\n{}",
                        String::from_utf8_lossy(&o.stdout),
                        String::from_utf8_lossy(&o.stderr)
                    );
                    let lines = text.lines().filter(|l| !l.trim().is_empty());
                    self.said.extend(lines.map(sanitize::line));
                    if !o.status.success() {
                        let last = self.said.last().cloned().unwrap_or_default();
                        said.push(self.f(M::NoteMemoryFailed, &[&last]));
                    }
                }
                Err(e) => said.push(self.f(M::NoteMemoryFailed, &[&e.to_string()])),
            }
        } else {
            said.push(self.t(M::NoteMemoryMissing));
        }
        if let Err(e) = self.remove_sleep() {
            said.push(e);
        }
        if said.is_empty() {
            Out::Done(self.t(M::NoteRemoved))
        } else {
            Out::Warn(sanitize::line(&said.join("; ")))
        }
    }

    /// The memory's sleep timer, when it runs this `clio` (`clio memory setup sleep`); one of
    /// clio-memory's own, or of another program, is not Clio's to remove.
    fn remove_sleep(&self) -> Result<(), String> {
        use clio_memory::setup::{SLEEP_LABEL, SLEEP_UNIT, launchd_plist, sleep_units};
        let (exe, args) = (self.opts.bin.join("clio"), ["memory", "sleep"]);
        let (file, ours) = if cfg!(target_os = "macos") {
            let f = format!("Library/LaunchAgents/{SLEEP_LABEL}.plist");
            (self.dirs.home.join(f), launchd_plist(&exe, &args))
        } else {
            let f = format!(".config/systemd/user/{SLEEP_UNIT}.service");
            (self.dirs.home.join(f), sleep_units(&exe, &args).0)
        };
        if std::fs::read_to_string(file).ok() != Some(ours) {
            return Ok(());
        }
        // launchctl and systemctl as the system has them (the tests' fake system has its own).
        let run = |a: &[&str]| -> Result<(), String> {
            let tool = self
                .sys
                .find(a[0])
                .ok_or_else(|| format!("{}: not found", a[0]))?;
            let ok = clio_core::child::command(&tool)
                .args(&a[1..])
                .stdin(Stdio::null())
                .output()
                .is_ok_and(|o| o.status.success());
            ok.then_some(())
                .ok_or_else(|| format!("{} failed", a.join(" ")))
        };
        clio_memory::setup::remove_sleep(&self.dirs.home, &run)
    }

    /// The programs: clio, clio-vault, clio-memory, and the PATH line install.sh added.
    fn remove_binaries(&mut self) -> FRes<Out> {
        for name in fetch::BINARIES {
            rm(&self.opts.bin.join(name))?;
        }
        rm(&self.dirs.home.join(".local/bin/clio-memory"))?;
        // What the installer noted about the binaries goes with them.
        rm(&super::version_file(&self.dirs))?;
        rm(&crate::cli::update::cache(&self.dirs))?;
        for rc in [".bash_profile", ".profile", ".zshrc"] {
            unpath(&self.dirs.home.join(rc))?;
        }
        Ok(Out::Done(self.t(M::NoteRemoved)))
    }

    /// Clio's configuration and data, the enabled skills beside them, and the passphrase sealed to
    /// this machine (the Keychain's item, on a Mac): its file is in the data.
    fn remove_data(&mut self) -> FRes<Out> {
        let forgot = vault_seal::forget(&self.dirs);
        rm(&self.dirs.config)?;
        rm(&crate::cli::skills::live(&self.dirs))?;
        rm(&self.dirs.data)?;
        if let Some(r) = &self.dirs.runtime {
            rm(r)?;
        }
        Ok(match forgot {
            Ok(_) => Out::Done(self.t(M::NoteRemoved)),
            Err(e) => Out::Warn(sanitize::line(&e)),
        })
    }
}

/// A failure as one plain sentence and what to do, in the person's language.
pub(crate) fn said(lang: Lang, e: &Fail) -> (String, String) {
    match e {
        Fail::Net(what) => (M::FailNet.fill(lang, &[what]), M::FixNet.get(lang).into()),
        Fail::Sum(what) => (M::FailSum.fill(lang, &[what]), M::FixSum.get(lang).into()),
        Fail::Said(why, fix) => (why.get(lang).into(), fix.get(lang).into()),
        Fail::Other(s) => (sanitize::line(s), M::FixOther.get(lang).into()),
    }
}

/// Runs `c` as root (through `sudo` unless this is root), with `input` on its standard input.
/// On the terminal on purpose: `clio setup` (never the chat) and `sudo` asks the person there.
#[allow(clippy::disallowed_methods)]
fn as_root(sudo: Option<&Path>, c: &[String], input: Option<&str>) -> bool {
    let mut cmd = match sudo {
        Some(s) => {
            let mut x = Command::new(s);
            x.args(c);
            x
        }
        None => {
            let mut x = Command::new(&c[0]);
            x.args(&c[1..]);
            x
        }
    };
    let Some(text) = input else {
        return cmd.status().is_ok_and(|s| s.success());
    };
    let Ok(mut child) = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).spawn() else {
        return false;
    };
    if let Some(mut i) = child.stdin.take() {
        let _ = std::io::Write::write_all(&mut i, text.as_bytes());
    }
    child.wait().is_ok_and(|s| s.success())
}

/// The line install.sh adds to a profile, after its mark.
const PATH_MARK: &str = "# Clio: ~/.local/bin on the PATH";
const PATH_LINE: &str = "export PATH=\"$HOME/.local/bin:$PATH\"";

/// Takes install.sh's PATH line (its mark, the line, and the blank line it put before them) out
/// of `rc`; the rest of the file stays as it was.
fn unpath(rc: &Path) -> FRes<()> {
    let Ok(text) = std::fs::read_to_string(rc) else {
        return Ok(());
    };
    let added = format!("\n{PATH_MARK}\n{PATH_LINE}\n");
    let mut out = text.replace(&added, "");
    if out == text {
        out = text.replace(&format!("{PATH_MARK}\n{PATH_LINE}\n"), "");
    }
    if out == text {
        return Ok(());
    }
    // Only the PATH line was there: install.sh made the file, so it goes.
    if out.trim().is_empty() {
        return rm(rc);
    }
    std::fs::write(rc, out).map_err(|e| Fail::Other(crate::cli::io_err(rc, &e)))
}

/// Removes a file or a folder; one that is not there is fine.
fn rm(p: &Path) -> FRes<()> {
    let r = match std::fs::symlink_metadata(p) {
        Err(_) => return Ok(()),
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
    };
    r.map_err(|e| Fail::Other(crate::cli::io_err(p, &e)))
}

/// A secret from a file the flags named, without its line end (`None`: unreadable or empty).
fn secret_file(f: &Path) -> Option<SecretValue> {
    let mut text = std::fs::read_to_string(f).ok()?;
    let v = SecretValue::new(text.trim_end_matches(['\n', '\r']).to_owned());
    clio_vault::wipe(&mut text);
    (!v.is_empty()).then_some(v)
}
