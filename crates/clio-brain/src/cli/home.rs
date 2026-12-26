//! Where Clio lives on this machine (ADR 0006), its configuration, and `clio init`.

use std::path::{Path, PathBuf};

use clio_brain::connector::{CONNECTORS, Connector, by_provider};
use clio_brain::memory_link::{EmbedModel, MemoryLink};
use clio_brain::pi::launch::Secret;
use serde::{Deserialize, Serialize};

use super::ui::{Level, Style};
use super::{Res, io_err, mkdir_private, write_private};

/// The adapter that ships with the repository; `init` installs this copy when it cannot find the
/// repository's own file.
const ADAPTER_SOURCE: &str = include_str!("../../../../adapters/models/openai_compat.py");
const CLAUDE_ADAPTER_SOURCE: &str = include_str!("../../../../adapters/models/claude_code.py");
const API_ADAPTER_SOURCE: &str = include_str!("../../../../adapters/models/anthropic_api.py");
/// The default system prompt, compiled in so the binary works without the repository.
pub const DEFAULT_PROMPT_NAME: &str = "clio-agent@2";
const DEFAULT_PROMPT: &str = include_str!("../../../../prompts/system/clio-agent@2.md");
/// The same prompt plus `run_tests`: used instead of the default when the jail is proven.
pub const JAIL_PROMPT_NAME: &str = "clio-agent@3";
const JAIL_PROMPT: &str = include_str!("../../../../prompts/system/clio-agent@3.md");

#[derive(Clone)]
pub struct Dirs {
    pub config: PathBuf,
    pub data: PathBuf,
    pub runs: PathBuf,
    /// `$XDG_RUNTIME_DIR/clio`; `None` when the variable is not set.
    pub runtime: Option<PathBuf>,
    pub home: PathBuf,
}

impl Dirs {
    pub fn from_env() -> Res<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
        if !home.is_absolute() {
            return Err("HOME must be an absolute path".into());
        }
        let data = home.join(".local/share/clio");
        let xdg = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty());
        // Where the system cleans its temporary folder of what is old (macOS's `/var/folders`),
        // a vault that runs for weeks would lose its socket there: `<data>/run`, made 0700 by
        // whoever puts a socket in it, as `$XDG_RUNTIME_DIR/clio` is.
        let runtime = if xdg.is_none() && clio_core::sys::runtime_in_data() {
            Some(data.join("run"))
        } else {
            runtime_dir(xdg, clio_core::sys::runtime_parent(), &std::env::temp_dir())
        };
        Ok(Self {
            config: home.join(".config/clio"),
            runs: data.join("runs"),
            data,
            runtime,
            home,
        })
    }

    /// Where a self-test makes its fresh folder: Clio's runtime folder, else its data folder; the
    /// system's temporary folder only when neither is there. The data folder is made (private)
    /// only once Clio is set up: setup reads a data folder as Clio being installed.
    pub fn self_test_parent(&self) -> PathBuf {
        if let Some(r) = self.runtime.as_ref().filter(|r| r.is_dir()) {
            return r.clone();
        }
        if self.data.is_dir() || (self.config_file().exists() && mkdir_private(&self.data).is_ok())
        {
            return self.data.clone();
        }
        std::env::temp_dir()
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.json")
    }

    /// The vault's passphrase sealed to this machine (`vault_seal`).
    pub fn vault_sealed(&self) -> PathBuf {
        self.data.join("vault.sealed")
    }

    /// Clio's own folders (canonical when they exist): in host mode the file tools refuse them and
    /// commands see them empty. clio-memory's folder is Clio's too when it lives elsewhere.
    pub fn control(&self) -> Vec<PathBuf> {
        let mut v = vec![self.config.clone(), self.data.clone()];
        v.extend(self.runtime.clone());
        v.extend(clio_memory::agent::default_data().filter(|m| !m.starts_with(&self.data)));
        for p in &mut v {
            if let Ok(c) = p.canonicalize() {
                *p = c;
            }
        }
        v.dedup();
        v
    }

    /// `control` and the enabled skills beside the data (S-68): what no service or MCP server
    /// may be given to read or write.
    pub fn closed(&self) -> Vec<PathBuf> {
        let live = super::skills::live(self);
        let mut v = self.control();
        v.push(live.canonicalize().unwrap_or(live));
        v
    }

    /// The day host mode keeps between sessions (always counted; it stops anything only under a
    /// `limits.day_*` cap the person set), which subagents and agent services spend from too.
    pub fn day_file(&self) -> PathBuf {
        self.data.join("host/day.json")
    }

    /// `host.json`, the person's additions to the host-mode rules, when there is one.
    pub fn host_rules(&self) -> Option<PathBuf> {
        Some(self.config.join("host.json")).filter(|p| p.is_file())
    }

    pub fn need_runtime(&self) -> Res<&Path> {
        self.runtime
            .as_deref()
            .ok_or_else(|| {
                "no private runtime folder: XDG_RUNTIME_DIR is not set and the temporary one is not this user's".into()
            })
    }
}

/// The folder of Clio's sockets, the same for every command: `$XDG_RUNTIME_DIR/clio`; without it
/// (a container, `su`, cron), `<run_user>/<uid>/clio` when that folder is this user's; else a
/// private `clio-<uid>` in `tmp`, made 0700 here. `None` when that one is a symlink, someone
/// else's or open to others: nothing of Clio's goes there.
pub fn runtime_dir(
    xdg: Option<std::ffi::OsString>,
    run_user: Option<&Path>,
    tmp: &Path,
) -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    if let Some(x) = xdg {
        return Some(PathBuf::from(x).join("clio"));
    }
    let uid = rustix::process::getuid().as_raw();
    let ours = |p: &Path, private: bool| {
        std::fs::symlink_metadata(p)
            .is_ok_and(|m| m.is_dir() && m.uid() == uid && (!private || m.mode() & 0o077 == 0))
    };
    if let Some(run) = run_user.map(|r| r.join(uid.to_string()))
        && ours(&run, false)
    {
        return Some(run.join("clio"));
    }
    let p = tmp.join(format!("clio-{uid}"));
    // Born 0700; one already there is checked, never followed.
    let _ = std::fs::DirBuilder::new().mode(0o700).create(&p);
    ours(&p, true).then_some(p)
}

/// What `init` writes: the model and its price, in and out.
const FACTORY_MODEL: &str = "mimo-v2.6-flash";
const FACTORY_PRICE: (u64, u64) = (140_000, 280_000);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCfg {
    /// A connector's provider id (`crate::connector`): `opencode-go` or `claude`.
    pub provider: String,
    pub model: String,
    /// Program and arguments of the model adapter (reads a request on stdin, answers on stdout).
    /// Empty (what `init` writes): the adapter inside this binary (`Config::model_command`).
    #[serde(default)]
    pub command: Vec<String>,
    /// `name@version`: the built-in prompt, or `<config>/prompts/<name>@<version>.md`.
    pub prompt: String,
    pub price_in_micro_per_mtok: u64,
    pub price_out_micro_per_mtok: u64,
    /// Where Pi reaches the model (the `pi` harness; the builtin adapter has its own address).
    /// `None`: the connector's usual address. Meant for a local fake model in tests, so it may
    /// only be a loopback address (checked when the config is loaded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// How hard the model thinks in a Pi session (`/effort` changes it): one of Pi's levels.
    /// `medium` by default with every connector (`pi::launch::FACTORY_THINKING`).
    #[serde(default = "factory_thinking")]
    pub thinking: String,
    /// The model last chosen for each connector (by its provider id), so `/connector` comes back
    /// to it instead of the connector's default.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub last: std::collections::BTreeMap<String, String>,
}

impl ModelCfg {
    /// The price the person set, in and out, for the register; (0, 0): none. The factory's says
    /// nothing of another model, and it stays in the file when the person changes theirs.
    pub fn own_price(&self) -> (u64, u64) {
        let p = (self.price_in_micro_per_mtok, self.price_out_micro_per_mtok);
        if p == FACTORY_PRICE && self.model != FACTORY_MODEL {
            (0, 0)
        } else {
            p
        }
    }
}

fn factory_thinking() -> String {
    clio_brain::pi::launch::FACTORY_THINKING.into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Limits {
    pub max_steps: u32,
    pub max_seconds: u64,
    /// 0 is no cap, the factory value for the money caps and the day's steps.
    pub max_cost_micro_usd: u64,
    /// Host mode: what all sessions of one UTC day may spend and do together.
    #[serde(default = "day_cost")]
    pub day_cost_micro_usd: u64,
    #[serde(default = "day_steps")]
    pub day_steps: u64,
}

fn day_cost() -> u64 {
    0
}

fn day_steps() -> u64 {
    0
}

/// A configured cap as the controller reads it: 0 is no cap.
pub(crate) fn cap(v: u64) -> u64 {
    if v == 0 { u64::MAX } else { v }
}

/// Where the tools act: on the real machine (the factory one since 2026-11-18, ADR 0012), or on
/// a copy of the project.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Copy,
    #[default]
    Host,
}

impl Mode {
    /// What `--host` or `--copy` say, which decides over the configuration; `None`: neither.
    pub fn from_flags(host: bool, copy: bool) -> Res<Option<Mode>> {
        match (host, copy) {
            (true, true) => Err("--host and --copy do not go together".into()),
            (true, false) => Ok(Some(Mode::Host)),
            (false, true) => Ok(Some(Mode::Copy)),
            (false, false) => Ok(None),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceLimits {
    pub max_files: u64,
    pub max_bytes: u64,
}

/// The judge (Jev), optional, and everything works without it (spec
/// `docs/specs/2026-11-03-jev-design.md`). `clio setup` and `clio update` turn on the local Temis
/// (`local`), which needs no key; `enabled: false` keeps it off. A remote one (TypeSafe, or Temis
/// by `base_url`) needs its secret in the vault and stays as the person set it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JevCfg {
    #[serde(default)]
    pub enabled: bool,
    /// Put the memories that matter in front of each message (Jev picks them; without Jev the
    /// memory's own rules do).
    #[serde(default = "yes")]
    pub memory: bool,
    /// Suggest tools (only with Jev).
    #[serde(default = "yes")]
    pub tool_hints: bool,
    /// A remote judge other than `https://api.typesafe.ai`: for tests a loopback URL (the adapter
    /// accepts nothing else). Ignored under `local`; the setup leaves it there when it turns
    /// `local` on (a Clio 0.12 still running reads it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Temis 0.3.0 judges on this machine (clio-memory's daemon, else this process), on the model
    /// the setup installed: no key, no budget, nothing leaves.
    #[serde(default)]
    pub local: bool,
    /// While Temis is in training its flag on a text is an opinion: the model reads the text with
    /// it, nothing is withheld and no conversation is marked, and the local judge's answers are
    /// kept as cases (`opinions`). `false`: a flag withholds the text and marks the conversation.
    #[serde(default = "yes")]
    pub opinion: bool,
}

fn yes() -> bool {
    true
}

impl Default for JevCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            memory: true,
            tool_hints: true,
            base_url: None,
            local: false,
            opinion: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub mode: Mode,
    pub model: ModelCfg,
    pub limits: Limits,
    pub workspace: WorkspaceLimits,
    #[serde(default)]
    pub jev: JevCfg,
    #[serde(default)]
    pub memory: MemoryCfg,
    #[serde(default)]
    pub session: SessionCfg,
    #[serde(default)]
    pub review: ReviewCfg,
    #[serde(default)]
    pub ui: UiCfg,
    #[serde(default)]
    pub approvals: ApprovalsCfg,
    #[serde(default)]
    pub round: RoundCfg,
    #[serde(default)]
    pub away: AwayCfg,
    #[serde(default)]
    pub brief: BriefCfg,
    #[serde(default)]
    pub hours: HoursCfg,
    #[serde(default)]
    pub subagent: SubagentCfg,
    #[serde(default)]
    pub skills: SkillsCfg,
    #[serde(default)]
    pub web: WebCfg,
    #[serde(default)]
    pub claude: ClaudeCfg,
}

/// The person's own Claude Code (S-97), with their yes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClaudeCfg {
    /// Its skills, its `CLAUDE.md` and its MCP servers are Clio's too.
    #[serde(default)]
    pub own: bool,
    /// The claude connector thinks with its session, not with a key in the vault.
    #[serde(default)]
    pub session: bool,
}

/// The page (`clio web`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebCfg {
    /// Its port on 127.0.0.1. Fixed, because an installed page remembers its exact address.
    #[serde(default = "web_port")]
    pub port: u16,
    /// Also on the machine's tailnet, when Tailscale runs (`tailscale serve`, never Funnel). Off
    /// on a tailnet shared with others.
    #[serde(default = "yes")]
    pub tailnet: bool,
}

fn web_port() -> u16 {
    7317
}

impl WebCfg {
    /// As `RoundCfg::clamp`: no port a system keeps for itself.
    fn clamp(&mut self) {
        self.port = self.port.max(1024);
    }
}

impl Default for WebCfg {
    fn default() -> Self {
        Self {
            port: web_port(),
            tailnet: true,
        }
    }
}

/// Skills (S-68, S-74).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillsCfg {
    /// A person's chat looks at `~/.agents/skills` when it opens (S-74).
    #[serde(default = "yes")]
    pub shared: bool,
}

impl Default for SkillsCfg {
    fn default() -> Self {
        Self { shared: true }
    }
}

/// The round: Clio looks by herself at what she was asked to watch (`round.rs`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoundCfg {
    /// A round every this many hours, from the services timer; 0: never.
    #[serde(default = "round_every")]
    pub every_hours: u64,
    /// No round between these local times (`HH:MM-HH:MM`, may cross midnight; empty: none).
    #[serde(default = "round_quiet")]
    pub quiet: String,
    #[serde(default = "review_steps")]
    pub max_steps: u32,
    #[serde(default = "review_seconds")]
    pub max_seconds: u64,
    #[serde(default = "round_cost")]
    pub max_cost_micro_usd: u64,
    /// Its model; unset: the session's default (`model.model`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// She reads the person's connected apps on her round; `false` is the person's off switch (as
    /// `clio away off` is for away).
    #[serde(default = "yes")]
    pub connectors: bool,
    /// Calls to connected apps in one round (0: none); at most 200.
    #[serde(default = "round_mcp_calls")]
    pub max_mcp_calls: u32,
}

fn round_every() -> u64 {
    2
}
fn round_mcp_calls() -> u32 {
    40
}
fn round_quiet() -> String {
    "23:00-07:00".into()
}
fn round_cost() -> u64 {
    500_000
}

impl RoundCfg {
    /// As `ReviewCfg::clamp`: a bad `round.*` key never keeps the config from loading; quiet
    /// hours that do not read are the default ones.
    fn clamp(&mut self) {
        self.every_hours = self.every_hours.min(24 * 7);
        self.max_seconds = self.max_seconds.clamp(30, 3600);
        self.max_steps = self.max_steps.clamp(1, 200);
        self.max_mcp_calls = self.max_mcp_calls.min(200);
        if !self.quiet.trim().is_empty() && super::round::quiet_hours(&self.quiet).is_none() {
            self.quiet = round_quiet();
        }
    }
}

impl Default for RoundCfg {
    fn default() -> Self {
        Self {
            every_hours: round_every(),
            quiet: round_quiet(),
            max_steps: review_steps(),
            max_seconds: review_seconds(),
            max_cost_micro_usd: round_cost(),
            model: None,
            connectors: true,
            max_mcp_calls: round_mcp_calls(),
        }
    }
}

/// Whether the round reads the person's connected apps (`round.connectors`, on unless the person
/// turned it off). No config to read: no.
pub fn connectors_read(d: &Dirs) -> bool {
    Config::load(d).is_ok_and(|c| c.round.connectors)
}

/// The good-morning summary (`away::initiative`, S-92).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BriefCfg {
    /// Its local time (`HH:MM`); empty: no summary.
    #[serde(default = "brief_at")]
    pub at: String,
    /// One of `BRIEF_DAYS`.
    #[serde(default = "brief_days")]
    pub days: String,
}

/// The days of the summary, and those the person works: Monday to Friday, or every day.
pub const BRIEF_DAYS: &[&str] = &["mon-fri", "mon-sun"];

fn brief_at() -> String {
    "08:00".into()
}
fn brief_days() -> String {
    BRIEF_DAYS[1].into()
}

impl BriefCfg {
    /// As `RoundCfg::clamp`: a time or days that do not read are the default ones.
    fn clamp(&mut self) {
        if !self.at.trim().is_empty() && clio_toolhost::services::at_minutes(&self.at).is_none() {
            self.at = brief_at();
        }
        if !BRIEF_DAYS.contains(&self.days.as_str()) {
            self.days = brief_days();
        }
    }
}

impl Default for BriefCfg {
    fn default() -> Self {
        Self {
            at: brief_at(),
            days: brief_days(),
        }
    }
}

/// The person's day (`watch`, S-93).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HoursCfg {
    /// Their working hours, local time (`HH:MM-HH:MM`, may cross midnight), on `days`: when what
    /// is new is told at once. Empty: any hour of those days.
    #[serde(default = "hours_work")]
    pub work: String,
    /// The days they work, one of `BRIEF_DAYS`: Clio also goes on in her channels only on them.
    #[serde(default = "hours_days")]
    pub days: String,
}

fn hours_work() -> String {
    "08:00-18:00".into()
}
fn hours_days() -> String {
    BRIEF_DAYS[0].into()
}

impl HoursCfg {
    /// As `RoundCfg::clamp`: hours or days that do not read are the default ones.
    fn clamp(&mut self) {
        if !self.work.trim().is_empty() && super::round::quiet_hours(&self.work).is_none() {
            self.work = hours_work();
        }
        if !BRIEF_DAYS.contains(&self.days.as_str()) {
            self.days = hours_days();
        }
    }
}

impl Default for HoursCfg {
    fn default() -> Self {
        Self {
            work: hours_work(),
            days: hours_days(),
        }
    }
}

/// A conversation Clio carries on while nobody is at the chat (`away`, S-81).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AwayCfg {
    /// Turns in a row she may start by herself in one run.
    #[serde(default = "away_turns")]
    pub max_turns: u8,
    /// Seconds one run may last, from its start.
    #[serde(default = "away_seconds")]
    pub max_seconds: u64,
    /// What stays for the person, bypass or not: classes of what acts (`delete`, `spend`, `send`,
    /// `control`), set aside for them while nobody is at the chat.
    #[serde(default = "away_keeps")]
    pub keeps: Vec<String>,
}

fn away_turns() -> u8 {
    12
}
fn away_seconds() -> u64 {
    3600
}
fn away_keeps() -> Vec<String> {
    vec!["send".into(), "spend".into()]
}

impl AwayCfg {
    /// As `RoundCfg::clamp`; a class the tool host does not know is dropped, and a list left
    /// empty is the factory one (the tool host cannot be told to keep nothing).
    fn clamp(&mut self) {
        self.max_turns = self.max_turns.clamp(1, 30);
        self.max_seconds = self.max_seconds.clamp(60, 14_400);
        self.keeps
            .retain(|k| ["delete", "spend", "send", "control"].contains(&k.as_str()));
        if self.keeps.is_empty() {
            self.keeps = away_keeps();
        }
    }
}

impl Default for AwayCfg {
    fn default() -> Self {
        Self {
            max_turns: away_turns(),
            max_seconds: away_seconds(),
            keeps: away_keeps(),
        }
    }
}

/// The permission window: how long a yes of the person lets Clio act without asking.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalsCfg {
    /// A yes in an approval box (or `clio approve`) lets Clio act without asking for this many
    /// hours (secrets and a session the judge flagged excepted); 0: no window, every item asks.
    /// An `every_hours` of an earlier version is read and ignored.
    #[serde(default = "grant_hours")]
    pub grant_hours: u64,
}

fn grant_hours() -> u64 {
    4
}

impl Default for ApprovalsCfg {
    fn default() -> Self {
        Self {
            grant_hours: grant_hours(),
        }
    }
}

/// The chat's screen.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiCfg {
    /// The chat takes the mouse (clicks, the wheel, the trackpad); off (`/mouse off`), the
    /// terminal selects and copies text. Not `mouse`: every install wrote that one as `false`
    /// without being asked, so it is not read.
    #[serde(default = "yes")]
    pub chat_mouse: bool,
    /// The language chosen when Clio was installed (`es` or `en`): the first conversation starts
    /// in it while the memory holds nothing of the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

impl Default for UiCfg {
    fn default() -> Self {
        Self {
            chat_mouse: true,
            language: None,
        }
    }
}

/// The reviewer: a second agent that checks a piece of work (`/review`, or when the judge says so).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewCfg {
    /// Its model. Unset: `claude-opus-5-5` with the `claude` connector, the session's otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default = "review_thinking")]
    pub thinking: String,
    #[serde(default = "review_seconds")]
    pub max_seconds: u64,
    #[serde(default = "review_steps")]
    pub max_steps: u32,
    /// After a turn that changed something, the judge decides whether it is reviewed.
    #[serde(default = "yes")]
    pub auto: bool,
    #[serde(default = "review_threshold")]
    pub threshold: f64,
    #[serde(default = "review_per_hour")]
    pub max_per_hour: u32,
    /// What one review may spend (micro-dollars): its own cap, not `limits.max_cost_micro_usd`.
    #[serde(default = "review_cost")]
    pub max_cost_micro_usd: u64,
}

/// The reviewer's model with the `claude` connector when `review.model` is not set.
pub const REVIEW_MODEL_CLAUDE: &str = "claude-opus-5-5";

fn review_thinking() -> String {
    "medium".into()
}
fn review_seconds() -> u64 {
    600
}
fn review_steps() -> u32 {
    40
}
fn review_threshold() -> f64 {
    0.8
}
fn review_per_hour() -> u32 {
    3
}
fn review_cost() -> u64 {
    1_000_000
}

impl ReviewCfg {
    /// Values edited by hand are held to their ranges, and a thinking level Pi does not know is
    /// `medium`: a bad `review.*` key never keeps the config from loading.
    fn clamp(&mut self) {
        if !clio_brain::pi::launch::THINKING.contains(&self.thinking.as_str()) {
            self.thinking = review_thinking();
        }
        self.threshold = self.threshold.clamp(0.0, 1.0);
        self.max_per_hour = self.max_per_hour.min(60);
        self.max_seconds = self.max_seconds.clamp(30, 3600);
        self.max_steps = self.max_steps.clamp(1, 200);
    }
}

impl Default for ReviewCfg {
    fn default() -> Self {
        Self {
            model: None,
            thinking: review_thinking(),
            max_seconds: review_seconds(),
            max_steps: review_steps(),
            auto: true,
            threshold: review_threshold(),
            max_per_hour: review_per_hour(),
            max_cost_micro_usd: review_cost(),
        }
    }
}

/// Subagents (S-73): the chat's model hands tasks to child agents (`subagent`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentCfg {
    /// Their model when the call names none. Unset: the session's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Readers running at once.
    #[serde(default = "subagent_parallel")]
    pub max_parallel: u32,
    /// Tasks in one call.
    #[serde(default = "subagent_per_call")]
    pub max_per_call: u32,
    /// Per child: steps, time and cost (micro-dollars), its own caps.
    #[serde(default = "subagent_steps")]
    pub max_steps: u32,
    #[serde(default = "subagent_seconds")]
    pub max_seconds: u64,
    #[serde(default = "review_cost")]
    pub max_cost_micro_usd: u64,
    /// Children one conversation may launch in an hour.
    #[serde(default = "subagent_per_hour")]
    pub max_per_hour: u32,
}

fn subagent_parallel() -> u32 {
    4
}
fn subagent_per_call() -> u32 {
    8
}
fn subagent_steps() -> u32 {
    100
}
fn subagent_seconds() -> u64 {
    1800
}
fn subagent_per_hour() -> u32 {
    40
}

impl SubagentCfg {
    /// As `ReviewCfg::clamp`; a call never holds more than 8 tasks (the tool's own schema).
    fn clamp(&mut self) {
        self.max_per_call = self.max_per_call.clamp(1, 8);
        self.max_parallel = self.max_parallel.clamp(1, 8);
        self.max_steps = self.max_steps.clamp(1, 500);
        self.max_seconds = self.max_seconds.clamp(30, 7200);
        self.max_per_hour = self.max_per_hour.min(200);
    }
}

impl Default for SubagentCfg {
    fn default() -> Self {
        Self {
            model: None,
            max_parallel: subagent_parallel(),
            max_per_call: subagent_per_call(),
            max_steps: subagent_steps(),
            max_seconds: subagent_seconds(),
            max_cost_micro_usd: review_cost(),
            max_per_hour: subagent_per_hour(),
        }
    }
}

/// One continuous conversation (`docs/specs/2026-11-18-continuous-conversation-design.md`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCfg {
    /// `clio` reopens the last conversation instead of a new session (`clio --new` does not).
    #[serde(default = "yes")]
    pub continuous: bool,
    /// Between turns, a context over this fraction of the model's window is compacted
    /// (`/compact N` sets it in percent). An older `context_cap_tokens` is ignored.
    #[serde(default = "context_cap_ratio", deserialize_with = "cap_in_range")]
    pub context_cap_ratio: f64,
}

/// The cap in tokens while the model's window is not known.
pub const CONTEXT_CAP: u64 = 200_000;
pub const CONTEXT_CAP_RATIO: f64 = 0.5;

/// The tokens a context may hold between turns, in the terminal and on the page alike: `ratio`
/// (`session.context_cap_ratio`) of the model's `window`, or `CONTEXT_CAP` with none known.
pub fn context_cap(window: Option<u64>, ratio: f64) -> u64 {
    window.map_or(CONTEXT_CAP, |w| (w as f64 * ratio).round() as u64)
}

fn context_cap_ratio() -> f64 {
    CONTEXT_CAP_RATIO
}

/// A cap edited by hand in `config.json` is held to what `/compact N` accepts (30 % to 80 %).
fn cap_in_range<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    f64::deserialize(d).map(|n| n.clamp(0.3, 0.8))
}

impl Default for SessionCfg {
    fn default() -> Self {
        Self {
            continuous: true,
            context_cap_ratio: CONTEXT_CAP_RATIO,
        }
    }
}

/// The memory of the Pi sessions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryCfg {
    /// Ask the model for the session's summary when the conversation is compacted and when the
    /// person closes a session of at least four messages.
    #[serde(default = "yes")]
    pub session_summary: bool,
}

impl Default for MemoryCfg {
    fn default() -> Self {
        Self {
            session_summary: true,
        }
    }
}

impl ModelCfg {
    /// The provider must be a connector, and `base_url` may only point at this machine: the key
    /// goes to the connector's own server, never to an address a config file names.
    fn check(&self, file: &Path) -> Res<()> {
        let at = file.display();
        if clio_brain::connector::by_provider(&self.provider).is_none() {
            return Err(format!(
                "{at}: model.provider {:?} is not a connector: use clio connect opencode|claude|anthropic-api",
                self.provider
            ));
        }
        if !clio_brain::pi::launch::THINKING.contains(&self.thinking.as_str()) {
            return Err(format!(
                "{at}: model.thinking {:?} is not a Pi level ({})",
                self.thinking,
                clio_brain::pi::launch::THINKING.join(", ")
            ));
        }
        if let Some(u) = &self.base_url
            && !clio_brain::connector::is_loopback(u)
        {
            return Err(format!(
                "{at}: model.base_url can only point at this machine (127.0.0.1, localhost, [::1])"
            ));
        }
        Ok(())
    }
}

impl Config {
    pub fn default_with(command: Vec<String>) -> Self {
        Self {
            mode: Mode::Host,
            model: ModelCfg {
                provider: "opencode-go".into(),
                model: FACTORY_MODEL.into(),
                command,
                prompt: DEFAULT_PROMPT_NAME.into(),
                price_in_micro_per_mtok: FACTORY_PRICE.0,
                price_out_micro_per_mtok: FACTORY_PRICE.1,
                base_url: None,
                thinking: factory_thinking(),
                last: std::collections::BTreeMap::new(),
            },
            limits: Limits {
                max_steps: 40,
                max_seconds: 600,
                max_cost_micro_usd: 0,
                day_cost_micro_usd: day_cost(),
                day_steps: day_steps(),
            },
            workspace: WorkspaceLimits {
                max_files: 5000,
                max_bytes: 200 * 1024 * 1024,
            },
            jev: JevCfg::default(),
            memory: MemoryCfg::default(),
            session: SessionCfg::default(),
            review: ReviewCfg::default(),
            ui: UiCfg::default(),
            approvals: ApprovalsCfg::default(),
            round: RoundCfg::default(),
            away: AwayCfg::default(),
            brief: BriefCfg::default(),
            hours: HoursCfg::default(),
            subagent: SubagentCfg::default(),
            skills: SkillsCfg::default(),
            web: WebCfg::default(),
            claude: ClaudeCfg::default(),
        }
    }

    pub fn load(dirs: &Dirs) -> Res<Self> {
        Self::load_inner(dirs, None)
    }

    /// The config as `clio connect` will leave it: `provider` in place of the file's, so a
    /// provider that is not a connector (what connect repairs) does not stop it. Every other
    /// check still holds.
    pub fn load_with_provider(dirs: &Dirs, provider: &str) -> Res<Self> {
        Self::load_inner(dirs, Some(provider))
    }

    fn load_inner(dirs: &Dirs, provider: Option<&str>) -> Res<Self> {
        let p = dirs.config_file();
        let text = std::fs::read_to_string(&p)
            .map_err(|e| format!("{}: {e} (run `clio init` first)", p.display()))?;
        let cfg: Self = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
        cfg.checked(&p, provider)
    }

    /// What `load` makes of the config it read from `file`: refused when it cannot be used, and
    /// held to its ranges. The page's settings run a change through it before writing it.
    pub(crate) fn checked(mut self, file: &Path, provider: Option<&str>) -> Res<Self> {
        if let Some(provider) = provider {
            self.model.provider = provider.into();
        }
        self.model.check(file)?;
        self.review.clamp();
        self.round.clamp();
        self.away.clamp();
        self.brief.clamp();
        self.hours.clamp();
        self.subagent.clamp();
        self.web.clamp();
        Ok(self)
    }

    /// The connector of `model.provider` (`load` checks that there is one).
    fn connector(&self) -> Res<&'static Connector> {
        by_provider(&self.model.provider).ok_or_else(|| {
            format!(
                "model.provider {:?} is not a connector",
                self.model.provider
            )
        })
    }

    /// The model adapter's program and arguments as a run starts it: the adapter of the active
    /// connector, inside this binary (`names_builtin_adapter`), as `python3 <its copy>` (the
    /// Claude one followed by `--claude <Claude Code of the installed Pi>`), any other command as
    /// written.
    pub fn model_command(&self, dirs: &Dirs) -> Res<Vec<String>> {
        if !names_builtin_adapter(&self.model.command) {
            return Ok(self.model.command.clone());
        }
        let c = self.connector()?;
        // Found first, so a missing Claude Code writes nothing.
        let claude = if c.adapter == CLAUDE_ADAPTER_FILE {
            Some(claude_code(dirs)?)
        } else {
            None
        };
        let mut cmd = vec![
            "python3".to_owned(),
            builtin_adapter(dirs, c)?.display().to_string(),
        ];
        if let Some(bin) = claude {
            cmd.extend(["--claude".to_owned(), bin.display().to_string()]);
        }
        Ok(cmd)
    }

    /// The model key for `command` (as `model_command` returned it): only the adapter inside this
    /// binary gets it, in its envelope; the person's own command never does.
    pub fn model_key(&self, dirs: &Dirs, command: &[String]) -> Res<Option<Secret>> {
        if !names_builtin_adapter(command) {
            return Ok(None);
        }
        super::vault::model_key(dirs, self.connector()?).map(Some)
    }

    /// The system prompt (name for the trace, text) for `model.prompt`. The default one becomes
    /// `clio-agent@3` when the jail is proven; a prompt the person chose is never swapped.
    pub fn prompt_text(&self, dirs: &Dirs, jail: bool) -> Res<(String, String)> {
        if self.model.prompt == DEFAULT_PROMPT_NAME {
            return Ok(if jail {
                (JAIL_PROMPT_NAME.to_owned(), JAIL_PROMPT.to_owned())
            } else {
                (DEFAULT_PROMPT_NAME.to_owned(), DEFAULT_PROMPT.to_owned())
            });
        }
        let name = &self.model.prompt;
        if name.contains('/') || name.contains("..") {
            return Err(format!("bad prompt name {name:?}"));
        }
        let p = dirs.config.join("prompts").join(format!("{name}.md"));
        let text = std::fs::read_to_string(&p).map_err(|e| io_err(&p, &e))?;
        Ok((name.clone(), text))
    }
}

/// The file name of the OpenCode adapter that travels inside this binary.
const ADAPTER_FILE: &str = "openai_compat.py";
/// The file name of the Claude adapter (it runs Claude Code).
const CLAUDE_ADAPTER_FILE: &str = "claude_code.py";
/// The file name of the Anthropic API adapter.
const API_ADAPTER_FILE: &str = "anthropic_api.py";
/// Built-in adapters older Clios wrote and this one no longer has; the only files cleaned up.
const RETIRED_ADAPTERS: [&str; 1] = ["anthropic_oauth.py"];
/// The file names of the adapters that travel inside this binary, one per connector.
const ADAPTER_FILES: [&str; 3] = [ADAPTER_FILE, CLAUDE_ADAPTER_FILE, API_ADAPTER_FILE];

/// Whether `command` names an adapter inside this binary: empty (what `init` writes), or
/// `python3` and one of their files in an `adapters/` folder, which is what older versions of
/// `init` wrote (a checkout's file, or the copy in the data folder), or the Claude one with its
/// `--claude <path>` (what `model_command` returns). That path is not run: it can be gone (the
/// checkout moved) or changed, and the adapter receives the model key on every call and runs
/// outside the jail.
pub fn names_builtin_adapter(command: &[String]) -> bool {
    let in_adapters = |script: &str, files: &[&str]| {
        let p = Path::new(script);
        p.file_name().is_some_and(|n| files.iter().any(|f| n == *f))
            && p.ancestors()
                .any(|a| a.file_name().is_some_and(|n| n == "adapters"))
    };
    match command {
        [] => true,
        [python, script] if python == "python3" => in_adapters(script, &ADAPTER_FILES),
        [python, script, flag, _] if python == "python3" && flag == "--claude" => {
            in_adapters(script, &[CLAUDE_ADAPTER_FILE])
        }
        _ => false,
    }
}

/// Whether connector `c` runs through the Claude bridge and the installed Pi lacks it (the
/// extension, or the Claude Code its SDK brings).
pub fn lacks_bridge(dirs: &Dirs, c: &Connector) -> bool {
    let Some(x) = c.pi_extension else {
        return false;
    };
    !clio_brain::pi::install::locate(&super::pi::paths(dirs)).is_ok_and(|i| {
        i.dir.join(x).is_file() && clio_brain::pi::install::claude_code_bin(&i.dir).is_some()
    })
}

/// The Claude Code binary inside the installed Pi (the Agent SDK brings it with the bridge).
pub fn claude_code(dirs: &Dirs) -> Res<PathBuf> {
    clio_brain::pi::install::locate(&super::pi::paths(dirs))
        .ok()
        .and_then(|i| clio_brain::pi::install::claude_code_bin(&i.dir))
        .ok_or_else(|| "Claude Code (pi-claude-agent-sdk) is missing: clio pi install".to_owned())
}

/// Where the adapter file `file` inside this binary is written: `<data>/adapters/<file>`.
fn adapter_copy(dirs: &Dirs, file: &str) -> PathBuf {
    dirs.data.join("adapters").join(file)
}

/// Where the adapter of connector `c` is written.
pub fn builtin_adapter_path(dirs: &Dirs, c: &Connector) -> PathBuf {
    adapter_copy(dirs, c.adapter)
}

/// The source of the adapter of connector `c`, which travels inside this binary.
fn adapter_source(c: &Connector) -> Res<&'static str> {
    match c.adapter {
        ADAPTER_FILE => Ok(ADAPTER_SOURCE),
        CLAUDE_ADAPTER_FILE => Ok(CLAUDE_ADAPTER_SOURCE),
        API_ADAPTER_FILE => Ok(API_ADAPTER_SOURCE),
        _ => Err(format!("the adapter of {} is not there yet", c.name)),
    }
}

/// The adapter of connector `c` inside this binary, on disk: written private, and written again
/// when the file differs (a newer Clio brings its adapter along). `CLIO_ADAPTER` puts another
/// script in its place (for working on the adapter).
fn builtin_adapter(dirs: &Dirs, c: &Connector) -> Res<PathBuf> {
    if let Some(p) = std::env::var_os("CLIO_ADAPTER") {
        return Ok(PathBuf::from(p));
    }
    let source = adapter_source(c)?;
    let p = adapter_copy(dirs, c.adapter);
    if std::fs::read_to_string(&p).ok().as_deref() != Some(source) {
        mkdir_private(&dirs.data.join("adapters"))?;
        write_private(&p, source.as_bytes())?;
    }
    // Copies an older Clio wrote of adapters it no longer has (`anthropic_oauth.py`) go away.
    for e in std::fs::read_dir(dirs.data.join("adapters"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let n = e.file_name();
        if RETIRED_ADAPTERS.iter().any(|f| n == *f) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    Ok(p)
}

/// The folders `clio init` makes (0700), in order, before the runtime folder. Where the person's own slash commands go is
/// born private, so `clio doctor` (S-23) has nothing to say about a folder the person would
/// otherwise make with the default permissions.
pub fn home_folders(dirs: &Dirs) -> [PathBuf; 4] {
    [
        dirs.config.clone(),
        dirs.config.join("commands"),
        dirs.data.clone(),
        dirs.runs.clone(),
    ]
}

/// Writes the default `config.json` when there is none (an existing one is left as it is);
/// returns whether it wrote it. No path in the file: an empty command is the adapter inside this
/// binary, so the file keeps working when Clio is updated or moved to another machine. No
/// `model.thinking` either: the key is the person's (`/effort`), so a written factory level never
/// passes for a choice and a later factory level reaches this install; nor `ui.chat_mouse`, the
/// person's (`/mouse`) for the same reason.
pub fn write_default_config(dirs: &Dirs) -> Res<bool> {
    let cfg = dirs.config_file();
    if cfg.exists() {
        return Ok(false);
    }
    let mut c =
        serde_json::to_value(Config::default_with(Vec::new())).map_err(|e| e.to_string())?;
    if let Some(m) = c["model"].as_object_mut() {
        m.remove("thinking");
    }
    if let Some(m) = c["ui"].as_object_mut() {
        m.remove("chat_mouse");
    }
    let text = serde_json::to_string_pretty(&c).map_err(|e| e.to_string())?;
    write_private(&cfg, text.as_bytes())?;
    Ok(true)
}

pub fn init(dirs: &Dirs) -> Res<()> {
    let st = Style::stdout();
    let ok = st.mark(Level::Pass);
    let made = |d: &Path| -> Res<()> {
        let existed = d.is_dir();
        mkdir_private(d)?;
        println!(
            "{ok}  {} {} (0700)",
            if existed {
                "existed     "
            } else {
                "created     "
            },
            d.display()
        );
        Ok(())
    };
    for d in home_folders(dirs) {
        made(&d)?;
    }
    made(dirs.need_runtime()?)?;

    // The memory file lives here and nowhere else; it is created now so the first run finds it.
    match MemoryLink::open_write(&dirs.data, &EmbedModel::none()) {
        Ok(link) => {
            let (a, q, _) = link.counts().unwrap_or((0, 0, 0));
            println!(
                "{ok}  memory       {} (0600; {a} memories, {q} in quarantine)",
                MemoryLink::db_path(&dirs.data).display()
            );
        }
        Err(e) => println!("{}  memory: {e}", st.mark(Level::Warn)),
    }
    let cfg = dirs.config_file();
    if write_default_config(dirs)? {
        println!("{ok}  created      {} (0600)", cfg.display());
    } else {
        println!("{ok}  exists       {} (left as it is)", cfg.display());
    }
    super::pi::init_lines(dirs);
    // The active connector (a new config is OpenCode); the key is never shown.
    let c = Config::load(dirs)
        .ok()
        .and_then(|c| by_provider(&c.model.provider))
        .unwrap_or(&CONNECTORS[0]);
    if std::env::var_os(c.key_env).is_some_and(|v| !v.is_empty()) {
        println!("{ok}  model key: it comes from {} (not shown)", c.key_env);
    } else if super::vault::has_model_key(dirs, c) {
        println!("{ok}  model key: it is in the vault (not shown)");
    } else {
        println!(
            "{}  the model key is missing: start the vault (clio vault start) and run clio connect {}",
            st.mark(Level::Warn),
            c.name
        );
    }
    println!(
        "\nnext: {}, and then {}",
        st.bold("clio doctor"),
        st.bold("clio")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::mode;

    fn cmd(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| (*p).to_owned()).collect()
    }

    // Without XDG_RUNTIME_DIR the sockets still have a home: `/run/user/<uid>` when it is ours,
    // else a private folder made here; a symlink or an open folder there is refused.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_runtime_folder_without_xdg_runtime_dir_is_private_or_none() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let uid = rustix::process::getuid().as_raw();
        let (run, tmp) = (t.path().join("run"), t.path().join("tmp"));
        std::fs::create_dir_all(&tmp).unwrap();
        let xdg = Some(std::ffi::OsString::from("/x"));
        assert_eq!(
            runtime_dir(xdg, Some(&run), &tmp),
            Some(PathBuf::from("/x/clio"))
        );
        // No /run/user/<uid>: a 0700 folder in the temporary one.
        let p = runtime_dir(None, Some(&run), &tmp).unwrap();
        assert_eq!(p, tmp.join(format!("clio-{uid}")));
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        // Open to others: refused.
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(runtime_dir(None, Some(&run), &tmp), None);
        // A symlink in its place (to a folder of ours, even): refused, never followed.
        std::fs::remove_dir(&p).unwrap();
        let elsewhere = t.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &p).unwrap();
        assert_eq!(runtime_dir(None, Some(&run), &tmp), None);
        // `/run/user/<uid>` of ours wins.
        std::fs::create_dir_all(run.join(uid.to_string())).unwrap();
        assert_eq!(
            runtime_dir(None, Some(&run), &tmp),
            Some(run.join(uid.to_string()).join("clio"))
        );
    }

    // A cap edited by hand is held to 0.3–0.8 of the window when read; a missing one is half.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_context_cap_read_from_the_config_is_clamped() {
        let cap = |v: &str| {
            serde_json::from_str::<SessionCfg>(v)
                .unwrap()
                .context_cap_ratio
        };
        assert_eq!(cap(r#"{"context_cap_ratio": 0.1}"#), 0.3);
        assert_eq!(cap(r#"{"context_cap_ratio": 5}"#), 0.8);
        assert_eq!(cap(r#"{"context_cap_ratio": 0.65}"#), 0.65);
        assert_eq!(cap("{}"), 0.5);
    }

    // A config written before the cap was a fraction still loads: its token count is let go.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn an_old_cap_in_tokens_still_loads() {
        let s: SessionCfg =
            serde_json::from_str(r#"{"continuous": false, "context_cap_tokens": 300000}"#).unwrap();
        assert!(!s.continuous);
        assert_eq!(s.context_cap_ratio, CONTEXT_CAP_RATIO);
        let back = serde_json::to_value(&s).unwrap();
        assert_eq!(back.get("context_cap_tokens"), None, "{back}");
    }

    // A self-test's folder goes in Clio's runtime folder, else in its data folder, made private
    // when it is missing once Clio is set up; before setup nothing is made, and setup still sees
    // Clio as not installed.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_self_test_goes_in_a_folder_of_clios_own() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("share/clio");
        let mut dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data: data.clone(),
            runtime: None,
            home: t.path().to_path_buf(),
        };
        assert_eq!(dirs.self_test_parent(), std::env::temp_dir());
        assert!(!data.exists());
        assert!(!super::super::setup::Found::detect(&dirs).installed);
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(dirs.config_file(), "{}").unwrap();
        assert_eq!(dirs.self_test_parent(), data);
        let mode = std::fs::metadata(&data).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let run = t.path().join("run");
        std::fs::create_dir(&run).unwrap();
        dirs.runtime = Some(run.clone());
        assert_eq!(dirs.self_test_parent(), run);
    }

    // The `review.*` keys edited by hand are held to their ranges when read, and a bad thinking
    // level is `medium`: the config still loads.
    // S-81: what an `away` run is held to, and what it keeps for the person.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_away_settings_have_their_factory_values_and_clamp() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data,
            runtime: None,
            home: t.path().to_path_buf(),
        };
        std::fs::create_dir_all(&dirs.config).unwrap();
        let load = |away: Option<serde_json::Value>| {
            let mut v = serde_json::to_value(Config::default_with(vec![])).unwrap();
            v.as_object_mut().unwrap().remove("away");
            if let Some(a) = away {
                v["away"] = a;
            }
            std::fs::write(dirs.config_file(), v.to_string()).unwrap();
            Config::load(&dirs).unwrap().away
        };
        let a = load(None);
        assert_eq!((a.max_turns, a.max_seconds), (12, 3600));
        assert_eq!(a.keeps, ["send", "spend"]);
        let a = load(Some(
            serde_json::json!({"max_turns": 0, "max_seconds": 99_999}),
        ));
        assert_eq!((a.max_turns, a.max_seconds, a.keeps.len()), (1, 14_400, 2));
        let a = load(Some(serde_json::json!({"max_turns": 99, "max_seconds": 1})));
        assert_eq!((a.max_turns, a.max_seconds), (30, 60));
        let a = load(Some(
            serde_json::json!({"keeps": ["delete", "teleport", "control", "send"]}),
        ));
        assert_eq!(a.keeps, ["delete", "control", "send"]);
        // Nothing the tool host knows is left: the factory list, never a run that keeps nothing.
        assert_eq!(
            load(Some(serde_json::json!({"keeps": ["teleport"]}))).keeps,
            ["send", "spend"]
        );
    }

    // The page's port and idle time: the factory ones when missing, held to their ranges.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_web_settings_have_their_factory_values_and_clamp() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data,
            runtime: None,
            home: t.path().to_path_buf(),
        };
        std::fs::create_dir_all(&dirs.config).unwrap();
        let load = |web: Option<serde_json::Value>| {
            let mut v = serde_json::to_value(Config::default_with(vec![])).unwrap();
            v.as_object_mut().unwrap().remove("web");
            if let Some(w) = web {
                v["web"] = w;
            }
            std::fs::write(dirs.config_file(), v.to_string()).unwrap();
            let w = Config::load(&dirs).unwrap().web;
            w.port
        };
        assert_eq!(load(None), 7317);
        // `idle_minutes` of a page that stopped by itself is read as nothing.
        assert_eq!(
            load(Some(serde_json::json!({"port": 80, "idle_minutes": 0}))),
            1024
        );
        assert_eq!(load(Some(serde_json::json!({"port": 8080}))), 8080);
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_review_keys_are_clamped_and_a_bad_thinking_level_is_medium() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data,
            runtime: None,
            home: t.path().to_path_buf(),
        };
        std::fs::create_dir_all(&dirs.config).unwrap();
        let load = |review: serde_json::Value| {
            let mut v = serde_json::to_value(Config::default_with(vec![])).unwrap();
            v["review"] = review;
            std::fs::write(dirs.config_file(), v.to_string()).unwrap();
            Config::load(&dirs).unwrap().review
        };
        let r = load(serde_json::json!({}));
        assert_eq!(
            (r.thinking.as_str(), r.max_cost_micro_usd, r.max_steps),
            ("medium", 1_000_000, 40)
        );
        let r = load(
            serde_json::json!({"thinking": "ultra", "threshold": 7.5, "max_per_hour": 500,
            "max_seconds": 1, "max_steps": 0, "max_cost_micro_usd": 3}),
        );
        assert_eq!(r.thinking, "medium");
        assert!((r.threshold - 1.0).abs() < f64::EPSILON);
        assert_eq!((r.max_per_hour, r.max_seconds, r.max_steps), (60, 30, 1));
        assert_eq!(r.max_cost_micro_usd, 3);
        let r = load(
            serde_json::json!({"threshold": -1, "max_seconds": 99999, "max_steps": 999,
            "thinking": "high", "max_per_hour": 0}),
        );
        assert_eq!(r.thinking, "high");
        assert!(r.threshold.abs() < f64::EPSILON);
        assert_eq!((r.max_per_hour, r.max_seconds, r.max_steps), (0, 3600, 200));
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn writing_an_adapter_removes_copies_of_retired_ones() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data: data.clone(),
            runtime: None,
            home: t.path().into(),
        };
        let a = data.join("adapters");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::write(a.join("anthropic_oauth.py"), "old").unwrap();
        std::fs::write(a.join("notas.txt"), "x").unwrap();
        std::fs::write(a.join("mine.py"), "mine").unwrap();
        let c = clio_brain::connector::by_name("opencode").unwrap();
        let p = builtin_adapter(&dirs, c).unwrap();
        assert!(p.is_file() && !a.join("anthropic_oauth.py").exists());
        assert!(a.join("notas.txt").exists() && a.join("mine.py").exists());
    }

    // S-47: the factory caps of money and of the day's steps stop nothing (0 is no cap).
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_factory_limits_stop_nothing_for_money_or_day_steps() {
        let l = Config::default_with(vec![]).limits;
        assert_eq!(
            (
                l.max_cost_micro_usd,
                l.day_cost_micro_usd,
                l.day_steps,
                l.max_steps,
                l.max_seconds
            ),
            (0, 0, 0, 40, 600)
        );
        let mut v = serde_json::to_value(Config::default_with(vec![])).unwrap();
        v["limits"].as_object_mut().unwrap().remove("day_steps");
        v["limits"]
            .as_object_mut()
            .unwrap()
            .remove("day_cost_micro_usd");
        let old: Config = serde_json::from_value(v).unwrap();
        assert_eq!(
            (old.limits.day_cost_micro_usd, old.limits.day_steps),
            (0, 0)
        );
    }

    #[test]
    fn cap_reads_zero_as_no_cap() {
        assert_eq!(cap(0), u64::MAX);
        assert_eq!(cap(7), 7);
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_mode_is_host_by_default_and_the_flags_decide_over_the_file() {
        assert_eq!(Config::default_with(vec![]).mode, Mode::Host);
        let mut v = serde_json::to_value(Config::default_with(vec![])).unwrap();
        // A file from before the mode and the day's limits existed still loads, as host.
        v.as_object_mut().unwrap().remove("mode");
        v["limits"].as_object_mut().unwrap().remove("day_steps");
        v["limits"]
            .as_object_mut()
            .unwrap()
            .remove("day_cost_micro_usd");
        let old: Config = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(old.mode, Mode::Host);
        assert_eq!(
            (old.limits.day_cost_micro_usd, old.limits.day_steps),
            (0, 0)
        );
        v["mode"] = serde_json::json!("copy");
        let copy: Config = serde_json::from_value(v).unwrap();
        assert_eq!(copy.mode, Mode::Copy);
        assert_eq!(Mode::from_flags(false, false).unwrap(), None);
        assert_eq!(Mode::from_flags(true, false).unwrap(), Some(Mode::Host));
        assert_eq!(Mode::from_flags(false, true).unwrap(), Some(Mode::Copy));
        assert!(Mode::from_flags(true, true).is_err());
    }

    #[test]
    fn what_names_the_builtin_adapter() {
        assert!(names_builtin_adapter(&[]));
        // What older versions of `init` wrote: a checkout's file, or the copy in the data folder.
        assert!(names_builtin_adapter(&cmd(&[
            "python3",
            "/home/ana/clio/adapters/models/openai_compat.py"
        ])));
        assert!(names_builtin_adapter(&cmd(&[
            "python3",
            "/home/ana/.local/share/clio/adapters/openai_compat.py"
        ])));
        assert!(names_builtin_adapter(&cmd(&[
            "python3",
            "/home/ana/.local/share/clio/adapters/anthropic_api.py"
        ])));
        // The Claude one as `model_command` resolves it: with the path of Claude Code.
        assert!(names_builtin_adapter(&cmd(&[
            "python3",
            "/home/ana/.local/share/clio/adapters/claude_code.py",
            "--claude",
            "/home/ana/.local/share/clio/pi/1.4.0/node_modules/x/claude"
        ])));
        // Anything else is the person's own adapter, run as written.
        for other in [
            cmd(&["python3", "/home/ana/mi_adaptador.py"]),
            cmd(&["python3", "/tmp/openai_compat.py"]),
            cmd(&[
                "python3.12",
                "/home/ana/clio/adapters/models/openai_compat.py",
            ]),
            cmd(&["python3", "/x/adapters/models/openai_compat.py", "--debug"]),
            cmd(&[
                "python3",
                "/x/adapters/openai_compat.py",
                "--claude",
                "/x/claude",
            ]),
            cmd(&[
                "python3",
                "/x/adapters/claude_code.py",
                "--other",
                "/x/claude",
            ]),
            cmd(&["python3", "/x/adapters/anthropic_old.py"]),
            cmd(&["./adapter"]),
        ] {
            assert!(!names_builtin_adapter(&other), "{other:?}");
        }
    }

    #[test]
    fn the_builtin_adapter_is_written_and_refreshed_when_it_differs() {
        let t = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: t.path().join("config"),
            data: t.path().join("data"),
            runs: t.path().join("data/runs"),
            runtime: None,
            home: t.path().to_path_buf(),
        };
        let mut c = Config::default_with(Vec::new());
        let got = c.model_command(&dirs).unwrap();
        let copy = builtin_adapter_path(&dirs, &CONNECTORS[0]);
        assert_eq!(got, cmd(&["python3", &copy.display().to_string()]));
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), ADAPTER_SOURCE);
        assert_eq!(mode(&copy), Some(0o600));
        // A copy changed on disk (or left by an older Clio) is not what runs: it is written again.
        std::fs::write(&copy, "print('otro')").unwrap();
        c.model.command = cmd(&["python3", "/movido/adapters/models/openai_compat.py"]);
        assert_eq!(
            c.model_command(&dirs).unwrap()[1],
            copy.display().to_string()
        );
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), ADAPTER_SOURCE);
        // The person's own command is left as it is.
        c.model.command = cmd(&["python3", "/home/ana/mi_adaptador.py"]);
        assert_eq!(c.model_command(&dirs).unwrap(), c.model.command);
        // Only the adapter inside this binary is handed the key.
        assert!(c.model_key(&dirs, &c.model.command).unwrap().is_none());
        // The anthropic-api connector runs its own adapter, written beside the other.
        c.model.command = Vec::new();
        c.model.provider = "anthropic".into();
        let api = dirs.data.join("adapters/anthropic_api.py");
        assert_eq!(
            c.model_command(&dirs).unwrap(),
            cmd(&["python3", &api.display().to_string()])
        );
        assert_eq!(std::fs::read_to_string(&api).unwrap(), API_ADAPTER_SOURCE);
        assert_eq!(mode(&api), Some(0o600));
    }

    #[test]
    fn the_claude_adapter_gets_the_claude_code_of_the_installed_pi() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: t.path().join("config"),
            data: t.path().join("data"),
            runs: t.path().join("data/runs"),
            runtime: None,
            home: t.path().to_path_buf(),
        };
        let mut c = Config::default_with(Vec::new());
        c.model.provider = "claude".into();
        // No Pi: the message says how to get it.
        assert_eq!(
            c.model_command(&dirs).unwrap_err(),
            "Claude Code (pi-claude-agent-sdk) is missing: clio pi install"
        );
        // A Pi of the pinned version, with Claude Code for this machine.
        let v = clio_brain::pi::install::pinned_version().unwrap();
        let nm = super::super::pi::paths(&dirs)
            .install_dir(&v)
            .join("node_modules");
        let put = |rel: &str, body: &str, m: u32| {
            let p = nm.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(m)).unwrap();
            p
        };
        put(".bin/pi", "", 0o700);
        put(
            "@earendil-works/pi-coding-agent/package.json",
            &format!(r#"{{"version":"{v}"}}"#),
            0o600,
        );
        assert!(c.model_command(&dirs).is_err(), "Pi without Claude Code");
        // Not executable is not there; the musl one is taken when it is the one that runs.
        put("@anthropic-ai/claude-agent-sdk-linux-x64/claude", "", 0o600);
        let musl = put(
            "@anthropic-ai/claude-agent-sdk-linux-x64-musl/claude",
            "",
            0o700,
        );
        let copy = dirs.data.join("adapters/claude_code.py");
        let want = |bin: &std::path::Path| {
            cmd(&[
                "python3",
                &copy.display().to_string(),
                "--claude",
                &bin.display().to_string(),
            ])
        };
        let got = c.model_command(&dirs).unwrap();
        assert_eq!(got, want(&musl));
        assert_eq!(
            std::fs::read_to_string(&copy).unwrap(),
            CLAUDE_ADAPTER_SOURCE
        );
        // The resolved command is still the built-in adapter: it gets the key.
        assert!(names_builtin_adapter(&got));
        let x64 = put("@anthropic-ai/claude-agent-sdk-linux-x64/claude", "", 0o700);
        assert_eq!(c.model_command(&dirs).unwrap(), want(&x64));
    }

    /// A config whose `round` is `round`, loaded the way every command loads it.
    fn with_round(round: serde_json::Value) -> (tempfile::TempDir, Dirs, Config) {
        let t = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: t.path().join("data/runs"),
            data: t.path().join("data"),
            runtime: None,
            home: t.path().into(),
        };
        let mut v = serde_json::to_value(Config::default_with(vec!["pi".into()])).unwrap();
        v["round"] = round;
        std::fs::create_dir_all(&dirs.config).unwrap();
        std::fs::write(dirs.config_file(), v.to_string()).unwrap();
        let cfg = Config::load(&dirs).unwrap();
        (t, dirs, cfg)
    }

    // S-84: the round reads connectors unless the person says no (`round.connectors`), the way
    // `clio away off` stops away: a config written before the key has it on.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_round_reads_connectors_until_the_person_turns_it_off() {
        let (_t, d, cfg) = with_round(serde_json::json!({}));
        assert!(cfg.round.connectors && connectors_read(&d));
        let (_t, d, cfg) = with_round(serde_json::json!({"connectors": false}));
        assert!(!cfg.round.connectors && !connectors_read(&d));
        // No config to read: nothing is read.
        let t = tempfile::tempdir().unwrap();
        let none = Dirs {
            config: t.path().join("none"),
            ..d.clone()
        };
        assert!(!connectors_read(&none));
    }

    // The round's factory settings: a round every 2 hours (a config without the key follows), 40
    // connector calls, and a person's value held to 200.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_round_settings_keep_forty_mcp_calls_and_clamp() {
        let (_t, _, cfg) = with_round(serde_json::json!({}));
        assert_eq!((cfg.round.every_hours, cfg.round.max_mcp_calls), (2, 40));
        assert_eq!(RoundCfg::default().max_mcp_calls, 40);
        for (said, kept) in [(0, 0), (7, 7), (200, 200), (201, 200), (9999, 200)] {
            let (_t, _, cfg) = with_round(serde_json::json!({"max_mcp_calls": said}));
            assert_eq!(cfg.round.max_mcp_calls, kept, "{said}");
        }
    }
}
