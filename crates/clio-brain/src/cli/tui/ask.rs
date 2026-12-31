//! Clio asks the person (`ask_person`, through Pi's own extension dialogs): a box titled
//! `Clio asks` with the question, its answers as a list (↑/↓ and Enter, or the digit), and
//! `Other…`, which opens a one-line field. Esc skips the question; it never aborts the turn.
//!
//! It is not the approval box (`Visto bueno`): another title and border, and nothing here can
//! approve an action set aside or take a secret. The question and the answers are the model's
//! text: cleaned, capped and drawn as plain text. Like an approval, it takes its first key only
//! after the quiet second (`App::quiet`), so what the person was typing never answers it.
//!
//! A secret the model asked for (`request_secret`) has its own box, `Clio asks for a secret`, at
//! the end of the turn: its name, where it may be sent, why, and a masked field. The value lives
//! only here, in a `SecretValue` (zeroed when dropped), and goes from here to the vault.

use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};

use std::sync::Arc;

use clio_vault::SecretValue;

use super::app::{self, App, Cmd};
use super::{sanitize, text};

/// The last row of every question the guard asks: the person types their own answer.
pub const OTHER: &str = "Other…";
/// How the guard joins an answer and its description in one option string.
const SEP: &str = " — ";
pub const MAX_QUESTION: usize = 300;
const MAX_LABEL: usize = 60;
const MAX_DESC: usize = 120;
const MAX_OPTIONS: usize = 4;
const MAX_TYPED: usize = 2000;
/// A dialog with no time of its own closes after this long (the guard always gives one).
const DEFAULT_WAIT_MS: u64 = 10 * 60 * 1000;

/// One question of the guard's, on screen or waiting its turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// The Pi dialog it answers now (the `select`, then the `input` after `Other…`).
    pub id: String,
    /// Only the session that asked can answer.
    pub session: String,
    pub text: String,
    /// Label and description, cleaned and capped.
    pub options: Vec<(String, String)>,
    /// The option strings as Pi sent them: an answer is one of these, exactly.
    raw: Vec<String>,
    /// The guard offered `Other…` (it always does).
    pub other: bool,
    pub sel: usize,
    /// A key was taken: the quiet second is over for this question.
    pub ready: bool,
    /// `Other…`: what the person typed so far.
    pub typing: Option<String>,
    /// `Other…` went to Pi; its `input` dialog has not come yet. An answer decided meanwhile
    /// waits in `decided` (`Some(None)`: skipped).
    pub awaiting: bool,
    decided: Option<Option<String>>,
    pub shown_ms: u64,
    /// Pi gives up on the dialog then (it answers the model by itself): the box goes too.
    pub deadline_ms: u64,
    /// Where the last draw put the option rows, the option each row belongs to (a long one
    /// takes more than one), and what they said: a click picks a row only if the row drawn there
    /// is still that row.
    pub rows_at: RefCell<(Rect, Vec<usize>, u64)>,
}

/// Model text for the box: one line, cleaned, at most `max` characters.
fn clip(s: &str, max: usize) -> String {
    sanitize::line(s).trim().chars().take(max).collect()
}

impl Question {
    /// From the guard's `select`: `label — description` strings, `Other…` last.
    pub fn from_select(
        id: &str,
        session: &str,
        title: &str,
        options: &[String],
        timeout_ms: Option<u64>,
        now_ms: u64,
    ) -> Option<Self> {
        let raw: Vec<String> = options
            .iter()
            .filter(|o| *o != OTHER)
            .take(MAX_OPTIONS)
            .cloned()
            .collect();
        let shown: Vec<(String, String)> = raw
            .iter()
            .map(|o| {
                let (l, d) = o.split_once(SEP).unwrap_or((o, ""));
                (clip(l, MAX_LABEL), clip(d, MAX_DESC))
            })
            .collect();
        if shown.is_empty() || shown.iter().any(|(l, _)| l.is_empty()) {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            session: session.to_owned(),
            text: clip(title, MAX_QUESTION),
            options: shown,
            raw,
            other: options.iter().any(|o| o == OTHER),
            sel: 0,
            ready: false,
            typing: None,
            awaiting: false,
            decided: None,
            shown_ms: now_ms,
            deadline_ms: now_ms.saturating_add(timeout_ms.unwrap_or(DEFAULT_WAIT_MS)),
            rows_at: RefCell::new((Rect::default(), vec![], 0)),
        })
    }

    /// From an `input` that came on its own: the field only.
    pub fn from_input(
        id: &str,
        session: &str,
        title: &str,
        timeout_ms: Option<u64>,
        now_ms: u64,
    ) -> Self {
        Self {
            id: id.to_owned(),
            session: session.to_owned(),
            text: clip(title, MAX_QUESTION),
            options: vec![],
            raw: vec![],
            other: false,
            sel: 0,
            ready: false,
            typing: Some(String::new()),
            awaiting: false,
            decided: None,
            shown_ms: now_ms,
            deadline_ms: now_ms.saturating_add(timeout_ms.unwrap_or(DEFAULT_WAIT_MS)),
            rows_at: RefCell::new((Rect::default(), vec![], 0)),
        }
    }

    /// The rows of the list: the answers, and `Other…`.
    fn rows(&self) -> usize {
        self.options.len() + usize::from(self.other)
    }

    fn rows_id(&self) -> u64 {
        let mut h = DefaultHasher::new();
        (&self.id, &self.options, self.other, self.typing.is_some()).hash(&mut h);
        h.finish()
    }
}

/// Rows an answer takes at most: its label and description wrap onto dim rows under it.
const OPTION_ROWS: usize = 3;
/// Under the `Other…` field, always: a question is the model's, and could be after a secret.
pub fn no_secrets() -> &'static str {
    crate::cli::words::pick(
        "Nunca escribas un secreto aquí; Clio pide los secretos en su propio recuadro.",
        "Never type a secret here; Clio asks for secrets in their own box.",
    )
}

/// The longest value the secret field takes, in bytes: its buffer never grows.
pub const MAX_SECRET: usize = 8192;

/// A secret the model asked for, waiting for the person's value.
pub struct SecretAsk {
    pub id: String,
    pub session: String,
    pub name: String,
    pub destination: String,
    pub why: String,
    /// The judge flagged the session: the box says so.
    pub suspect: bool,
    pub value: SecretValue,
    pub ready: bool,
    pub shown_ms: u64,
}

impl SecretAsk {
    pub fn new(
        id: &str,
        session: &str,
        (name, destination, why): (&str, &str, &str),
        suspect: bool,
    ) -> Self {
        Self {
            id: id.to_owned(),
            session: session.to_owned(),
            name: clip(name, 64),
            destination: clip(destination, 200),
            why: clip(why, 200),
            suspect,
            value: SecretValue::with_capacity(MAX_SECRET),
            ready: false,
            shown_ms: 0,
        }
    }
}

/// `BlockAsk::action` of a request about what Clio created (`*_manage`).
pub const MANAGE: &str = "manage";

/// The warning a box shows when the judge flagged the session (`suspect`).
pub fn suspect_line() -> &'static str {
    crate::cli::words::pick(
        "esta sesión leyó contenido que intentó dar órdenes: asegúrate de que quieres esto",
        "this session read content that tried to give orders: be sure you want this",
    )
}

/// What a row of a block change is, for its style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Head,
    Label,
    Text,
    Warn,
}

/// A change to one of the person's blocks set aside by a marked session, as the chat and
/// `clio approve` show it: everything from the stored item, cleaned, nothing cut (S-36).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockAsk {
    pub name: String,
    pub action: String,
    pub id: Option<i64>,
    pub text: Option<String>,
    pub old: Option<String>,
    /// The judge flagged the session: the box says so.
    pub suspect: bool,
    /// A skill to register (S-68) instead of a block change: drawn whole the same way.
    pub skill: Option<SkillAsk>,
    /// Rows already made, and what `y` does (an MCP call set aside, an MCP server's tools to
    /// confirm): drawn whole the same way.
    pub plain: Option<(Vec<(Part, String)>, String)>,
}

/// A skill set aside for the person: what it is for, why it waits, and every file of it whole
/// (SKILL.md and the rest: scripts too), all from the stored item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillAsk {
    pub description: String,
    pub reason: String,
    pub update: bool,
    pub skill_md: String,
    /// Each other file: its path and its content, whole.
    pub files: Vec<(String, String)>,
    /// A service (S-69): what the manifest grants, one row each (schedule, command, hosts,
    /// secrets and every host each can reach, reads, writes, limits), the review's verdict and
    /// its notes; `None` for a skill.
    pub service: Option<Vec<String>>,
    /// An MCP server (S-70): the package, npm's facts about it, hosts, secrets and every host
    /// each can reach, reads, writes, limits, and that it is someone else's code; `None` else.
    pub mcp: Option<Vec<String>>,
    /// An agent service (S-78): its box's head and what `y` does (try it, or keep it). Never
    /// answered by a window or bypass.
    pub agent: Option<(String, &'static str)>,
}

/// A service's rows for its box, from the stored item: `None` if its manifest does not read.
fn service_rows(p: &clio_toolhost::pending::Pending, manifest: &str) -> Option<Vec<String>> {
    let m: clio_toolhost::services::Manifest = serde_json::from_str(manifest).ok()?;
    if m.agent.is_some() {
        return Some(agent_rows(p, &m));
    }
    let mut rows = grant_rows(manifest)?;
    rows.push(crate::tr!(
        "revisión: {}",
        "review: {}",
        match p.args["verdict"].as_str().unwrap_or("") {
            "could_not_check" => crate::cli::words::pick("no se pudo revisar", "could not check"),
            v => v,
        }
    ));
    let notes = p.args["notes"].as_str().unwrap_or("").trim();
    if !notes.is_empty() {
        rows.push(crate::cli::words::pick("notas de la revisión:", "review notes:").into());
        rows.extend(notes.lines().map(str::to_owned));
    }
    Some(rows)
}

/// An agent service's rows (S-78): the whole instruction; where it writes and reads and that
/// nothing else of the home is its; each web tool with its server's hosts and cost note (from
/// Clio's catalog); schedule, limits and model; that it acts alone; the Obsidian warning. The
/// keep box adds what its trial did.
fn agent_rows(
    p: &clio_toolhost::pending::Pending,
    m: &clio_toolhost::services::Manifest,
) -> Vec<String> {
    let Some(a) = m.agent.as_ref() else {
        return vec![];
    };
    let none = |v: &[String], word: &str| {
        if v.is_empty() {
            word.to_owned()
        } else {
            v.join(", ")
        }
    };
    let mut rows = vec![crate::cli::words::pick("la instrucción:", "the instruction:").to_owned()];
    rows.extend(a.instruction.lines().map(|l| format!("  {l}")));
    rows.push(crate::tr!(
        "escribe en: {}",
        "it writes in: {}",
        none(&m.writes, crate::cli::words::pick("nada", "nothing"))
    ));
    rows.push(crate::tr!(
        "también lee: {}",
        "it also reads: {}",
        none(
            &m.reads,
            crate::cli::words::pick("nada más", "nothing more")
        )
    ));
    rows.push(
        crate::cli::words::pick(
            "nada más de tu carpeta personal",
            "nothing else in your home",
        )
        .into(),
    );
    for w in &a.web {
        let server = w.split_once('.').map_or(w.as_str(), |(s, _)| s);
        rows.push(match clio_toolhost::catalog::entry(server) {
            Some(e) => {
                let hosts = match &e.remote {
                    Some(r) => r.url.clone(),
                    None => none(
                        &e.network,
                        crate::cli::words::pick("ningún host", "no host"),
                    ),
                };
                // shortcut: the catalog has no cost field; its key's note says the cost after
                // its first sentence. A `cost` field once a second entry needs one.
                let cost = e
                    .secrets
                    .iter()
                    .find_map(|s| s.where_.en.split_once(". ").map(|(_, c)| c.to_owned()))
                    .map_or_else(String::new, |c| format!(" · {c}"));
                crate::tr!(
                    "web: {w}, por {hosts}{cost}",
                    "web: {w}, through {hosts}{cost}"
                )
            }
            None => crate::tr!(
                "web: {w} (no está en el catálogo de Clio)",
                "web: {w} (not in Clio's catalog)"
            ),
        });
    }
    rows.push(crate::tr!(
        "horario: cada {}{}",
        "schedule: every {}{}",
        m.schedule.every,
        m.schedule
            .at
            .as_ref()
            .map_or_else(String::new, |at| crate::tr!(
                " a las {at} (hora local)",
                " at {at} (local time)"
            ))
    ));
    rows.push(crate::tr!(
        "topes por corrida: {} pasos, {}, {}, {} llamadas web",
        "limits per run: {} steps, {}, {}, {} web calls",
        a.limits.steps,
        crate::cli::usage::duration(a.limits.seconds),
        crate::cli::usage::usd(a.limits.cost_micro_usd),
        a.limits.web_calls
    ));
    rows.push(crate::tr!(
        "modelo: {}",
        "model: {}",
        a.model
            .as_deref()
            .unwrap_or(crate::cli::words::pick("el de Clio", "Clio's own"))
    ));
    rows.push(
        crate::cli::words::pick("actúa sola dentro de este alcance, sin preguntarte; lo que queda fuera se niega y se informa", "it acts alone within this scope, without asking you; what is outside is refused and reported")
            .into(),
    );
    rows.extend(crate::cli::agent_service::obsidian_warning(&m.writes));
    if let Some(run) = clio_toolhost::pending::trial_of(p).filter(|t| *t != "unchanged") {
        let list = |k: &str| -> Vec<String> {
            p.args[k]
                .as_array()
                .map(|v| {
                    v.iter()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let outcome = p.args["outcome"].as_str().unwrap_or("");
        rows.push(crate::tr!(
            "su prueba ({run}): {outcome}",
            "its trial ({run}): {outcome}"
        ));
        if outcome == "failed" {
            rows.push(crate::tr!(
                "su prueba falló: {}",
                "its trial failed: {}",
                p.args["why"].as_str().unwrap_or("")
            ));
        }
        rows.extend(
            p.args["report"]
                .as_str()
                .unwrap_or("")
                .lines()
                .map(|l| format!("  {l}")),
        );
        rows.push(crate::tr!(
            "escribió: {}",
            "it wrote: {}",
            none(&list("wrote"), crate::cli::words::pick("nada", "nothing"))
        ));
        rows.push(crate::tr!(
            "negado: {}",
            "refused: {}",
            none(&list("refused"), crate::cli::words::pick("nada", "nothing"))
        ));
    }
    rows
}

/// An agent service's head and `y` (S-78): the first box tries it; the keep box (after its trial,
/// or when only its schedule, limits or model changed) keeps it.
fn agent_head(p: &clio_toolhost::pending::Pending, md: &str) -> Option<(String, &'static str)> {
    if !clio_toolhost::pending::is_agent(p) {
        return None;
    }
    let m: clio_toolhost::services::Manifest = serde_json::from_str(md).ok()?;
    let keep = crate::cli::agent_service::keep_question(&m);
    Some(match clio_toolhost::pending::trial_of(p) {
        None => (
            crate::tr!(
                "Clio quiere probar una vez el servicio de agente «{}», ahora, en segundo plano: escribe de verdad; después decides si lo guardas.",
                "Clio wants to try the agent service «{}» once, now, in the background: it writes for real; then you decide whether to keep it.",
                sanitize::line(&m.name)
            ),
            crate::cli::words::pick(" sí, pruébalo", " yes, try it"),
        ),
        Some("unchanged") => (
            crate::tr!(
                "{keep} Solo cambió su horario, sus topes o su modelo: sin prueba.",
                "{keep} Only its schedule, limits or model changed: no trial."
            ),
            crate::cli::words::pick(" sí, guárdalo", " yes, keep it"),
        ),
        Some(_) => (
            crate::tr!(
                "{keep} Su prueba: {}.",
                "{keep} Its trial: {}.",
                p.args["outcome"]
                    .as_str()
                    .unwrap_or(crate::cli::words::pick("no se sabe", "not known"))
            ),
            crate::cli::words::pick(" sí, guárdalo", " yes, keep it"),
        ),
    })
}

/// What a service's manifest grants, one row each (schedule, command, hosts, secrets and every
/// host each can reach, reads, writes, limits): `None` if it does not read.
fn grant_rows(manifest: &str) -> Option<Vec<String>> {
    let m: clio_toolhost::services::Manifest = serde_json::from_str(manifest).ok()?;
    let none = |v: &[String]| {
        if v.is_empty() {
            crate::cli::words::pick("ninguno", "none").to_owned()
        } else {
            v.join(", ")
        }
    };
    Some(vec![
        crate::tr!(
            "horario: cada {}{}",
            "schedule: every {}{}",
            m.schedule.every,
            m.schedule
                .at
                .as_ref()
                .map_or_else(String::new, |a| crate::tr!(
                    " a las {a} (hora local)",
                    " at {a} (local time)"
                ))
        ),
        crate::tr!("comando: {}", "command: {}", m.command),
        crate::tr!(
            "hosts a los que puede llegar: {}",
            "hosts it may reach: {}",
            none(&m.network)
        ),
        // A secret is in the run's variables: it can go to every host above, not only its own.
        crate::tr!(
            "secretos: {}",
            "secrets: {}",
            none(
                &m.secrets
                    .iter()
                    .map(|s| crate::tr!(
                        "{} (como ${}) puede llegar a {}",
                        "{} (as ${}) can reach {}",
                        s.name,
                        s.env,
                        m.network.join(", ")
                    ))
                    .collect::<Vec<_>>()
            )
        ),
        crate::tr!(
            "puede leer: {}",
            "it may read: {}",
            if m.reads.is_empty() {
                crate::cli::words::pick("nada de tu carpeta personal", "nothing in your home")
                    .to_owned()
            } else {
                m.reads.join(", ")
            }
        ),
        crate::tr!(
            "puede escribir: su carpeta de estado{}",
            "it may write: its state folder{}",
            m.writes
                .iter()
                .map(|w| format!(", {w}"))
                .collect::<String>()
        ),
        crate::tr!(
            "topes: {}% de CPU, {} MB de memoria (su /tmp cuenta), {} procesos, {} s; para toda la corrida donde el systemd de tu usuario puede sostenerlos, si no para cada proceso",
            "limits: {}% CPU, {} MB of memory (its /tmp counts), {} processes, {} s; for the whole run where your user's systemd can hold them, else for each process",
            m.limits.cpu_percent,
            m.limits.memory_mb,
            clio_node::host::SERVICE_TASKS,
            m.limits.seconds
        ),
    ])
}

/// A size for a person: bytes, or KiB.
fn size(n: usize) -> String {
    if n < 1024 {
        format!("{n} B")
    } else {
        format!("{:.1} KiB", n as f64 / 1024.0)
    }
}

/// Scripts named, at most, in a skill's box: the rest are counted (`--show` lists every file).
const SCRIPTS_SHOWN: usize = 12;

/// What kind of file a resource is, for its box, by its name.
fn kind_of(r: &clio_toolhost::skills::Resource) -> &'static str {
    let p = r.path.to_ascii_lowercase();
    let ext = p.rsplit_once('.').map_or("", |(_, e)| e);
    match ext {
        _ if r.script => crate::cli::words::pick("scripts", "scripts"),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "bmp" | "ico" | "tif" | "tiff" => {
            crate::cli::words::pick("imágenes", "images")
        }
        "svg" => "svg",
        "html" | "htm" => crate::cli::words::pick("páginas web", "web pages"),
        "css" | "scss" | "less" => crate::cli::words::pick("estilos", "styles"),
        "json" | "yaml" | "yml" | "toml" | "csv" | "xml" | "tsv" => {
            crate::cli::words::pick("datos", "data")
        }
        "md" | "markdown" | "txt" | "pdf" | "rst" => {
            crate::cli::words::pick("documentos", "documents")
        }
        "woff" | "woff2" | "ttf" | "otf" | "eot" => crate::cli::words::pick("fuentes", "fonts"),
        _ => crate::cli::words::pick("otros", "other"),
    }
}

/// The resources of a skill in its box: how many and how large, by folder and by kind, the
/// scripts named (those outside `assets/` first), and plainly what Clio does and does not do with
/// them. Nothing when there are none.
fn resource_rows(res: &[clio_toolhost::skills::Resource]) -> Vec<(Part, String)> {
    use clio_toolhost::skills::size_text;
    if res.is_empty() {
        return vec![];
    }
    let total: u64 = res.iter().map(|r| r.size).sum();
    let mut rows = vec![
        (
            Part::Label,
            crate::tr!(
                "sus otros archivos, guardados tal como llegaron: {}, {}",
                "its other files, stored as they came: {}, {}",
                super::app::plural(
                    res.len(),
                    crate::cli::words::pick("archivo", "file"),
                    crate::cli::words::pick("archivos", "files")
                ),
                size_text(total)
            ),
        ),
        (
            Part::Warn,
            crate::cli::words::pick("el juez no leyó estos archivos, solo sus nombres; Clio lee uno solo como texto de fuera (marca la conversación), y un script entre ellos corre como cualquier comando, en la jaula", "the judge did not read these files, only their names; Clio reads one only as outside text (it marks the conversation), and a script among them runs as any command does, in the jail").into(),
        ),
    ];
    let groups = |key: &dyn Fn(&clio_toolhost::skills::Resource) -> String| {
        let mut by: std::collections::BTreeMap<String, (usize, u64)> = Default::default();
        for r in res {
            let e = by.entry(key(r)).or_default();
            e.0 += 1;
            e.1 += r.size;
        }
        let mut v: Vec<(String, (usize, u64))> = by.into_iter().collect();
        v.sort_by(|a, b| b.1.1.cmp(&a.1.1).then(a.0.cmp(&b.0)));
        v.iter()
            .map(|(k, (n, s))| format!("{k} {n} ({})", size_text(*s)))
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let folder = groups(&|r| match r.path.split_once('/') {
        Some((f, _)) => format!("{}/", sanitize::line(f).trim()),
        None => crate::cli::words::pick("(raíz)", "(top)").into(),
    });
    let kind = groups(&|r| kind_of(r).to_owned());
    rows.push((
        Part::Text,
        crate::tr!("por carpeta: {folder}", "by folder: {folder}"),
    ));
    rows.push((
        Part::Text,
        crate::tr!("por tipo: {kind}", "by kind: {kind}"),
    ));
    let mut scripts: Vec<&clio_toolhost::skills::Resource> =
        res.iter().filter(|r| r.script).collect();
    scripts.sort_by_key(|r| (r.path.starts_with("assets/"), r.path.clone()));
    if !scripts.is_empty() {
        let named: Vec<String> = scripts
            .iter()
            .take(SCRIPTS_SHOWN)
            .map(|r| sanitize::line(&r.path).trim().to_owned())
            .collect();
        let more = scripts.len().saturating_sub(SCRIPTS_SHOWN);
        rows.push((
            Part::Text,
            format!(
                "scripts ({}): {}{}",
                scripts.len(),
                named.join(", "),
                if more > 0 {
                    crate::tr!(
                        ", y {more} más (--show lista todos los archivos)",
                        ", and {more} more (--show lists every file)"
                    )
                } else {
                    String::new()
                }
            ),
        ));
    }
    rows
}

/// A skill the person adds from outside (`skill_add`'s item, `a`), as its box and `clio skills
/// add` show it: what it is, where from (origin, ref, commit, folder) and where to read it at that
/// commit, that the conversation read outside text, what the judge said in plain words, every
/// file with its size and whether it is a script, what was left out, and what of a plugin is not
/// installed. Every list whole.
pub fn added_rows(a: &serde_json::Value) -> Vec<(Part, String)> {
    let s = |k: &str| {
        sanitize::line(a[k].as_str().unwrap_or(""))
            .trim()
            .to_owned()
    };
    let mut rows = vec![(
        Part::Head,
        crate::tr!(
            "¿Añadir {} «{}» desde {}?",
            "Add {} «{}» from {}?",
            if a["update"].as_bool() == Some(true) {
                crate::cli::words::pick(
                    "una versión nueva de la skill",
                    "a new version of the skill",
                )
            } else {
                crate::cli::words::pick("la skill", "the skill")
            },
            s("name"),
            s("origin")
        ),
    )];
    rows.push((
        Part::Label,
        crate::tr!("para qué sirve: {}", "what it is for: {}", s("description")),
    ));
    let mut from = s("origin");
    if !s("ref").is_empty() && s("ref") != "HEAD" {
        from += &format!("@{}", s("ref"));
    }
    if !s("commit").is_empty() {
        from += &crate::tr!(" en el commit {}", " at commit {}", s("commit"));
    }
    if !s("from").is_empty() {
        from += &crate::tr!(", carpeta {}", ", folder {}", s("from"));
    }
    rows.push((Part::Label, crate::tr!("desde: {from}", "from: {from}")));
    // One of the shared folder's (S-74): what changed since the person's last yes to it.
    let change: Vec<String> = a["change"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .map(|v| sanitize::line(v).trim_end().to_owned())
        .collect();
    if !change.is_empty() {
        rows.push((
            Part::Label,
            crate::cli::words::pick("cambió desde tu último sí:", "changed since your last yes:")
                .into(),
        ));
        rows.extend(change.into_iter().map(|c| (Part::Text, c)));
    }
    if !s("written").is_empty() {
        rows.push((
            Part::Label,
            crate::tr!(
                "su archivo más reciente se escribió {}",
                "its newest file was written {}",
                s("written")
            ),
        ));
    }
    // The yes is to that repository at that commit: where to read exactly what it installs.
    if !s("url").is_empty() {
        rows.push((
            Part::Label,
            crate::tr!(
                "lee exactamente lo que se instalaría: {}",
                "read exactly what would be installed: {}",
                s("url")
            ),
        ));
    }
    if !s("why").is_empty() {
        rows.push((
            Part::Label,
            crate::tr!("el motivo de Clio: {}", "Clio's reason: {}", s("why")),
        ));
    }
    if a["marked"].as_bool() == Some(true) {
        rows.push((
            Part::Warn,
            crate::cli::words::pick(
                "esta conversación leyó texto de fuera antes de que Clio propusiera esto",
                "this conversation read text from outside before Clio proposed this",
            )
            .into(),
        ));
    }
    let resources: Vec<clio_toolhost::skills::Resource> =
        serde_json::from_value(a["resources"].clone()).unwrap_or_default();
    rows.push(match a["judge"].as_str().unwrap_or("") {
        "clean" if resources.is_empty() => (
            Part::Label,
            crate::cli::words::pick("el juez leyó todos los archivos: nada en ellos intenta darle órdenes a Clio", "the judge read every file: nothing in it tries to give Clio orders").into(),
        ),
        "clean" => (
            Part::Label,
            crate::cli::words::pick("el juez leyó todos los archivos de instrucciones y los nombres de los demás: nada en ellos intenta darle órdenes a Clio", "the judge read every instruction file and the names of the other files: nothing in them tries to give Clio orders").into(),
        ),
        "flagged" => (
            Part::Warn,
            crate::cli::words::pick("el juez encontró texto que intenta darle órdenes a Clio: Clio lo leería como propio. No es lo predeterminado; añádela solo si sabes por qué está ese texto.", "the judge found text in it that tries to give Clio orders: Clio would read it as her own. No is the default; add it only if you know why that text is there.").into(),
        ),
        word => (
            Part::Warn,
            crate::tr!(
                "sin juzgar ({}): nadie leyó este texto buscando órdenes escondidas. No es lo predeterminado; añádela solo si confías en su origen.",
                "not judged ({}): nobody read this text for hidden orders. No is the default; add it only if you trust where it comes from.",
                if word == "off" {
                    crate::cli::words::pick("el juez está apagado", "the judge is off")
                } else {
                    crate::cli::words::pick("el juez no respondió", "the judge did not answer")
                }
            ),
        ),
    });
    let files: Vec<(String, String)> = std::iter::once((
        "SKILL.md".to_owned(),
        a["skill_md"].as_str().unwrap_or("").to_owned(),
    ))
    .chain(a["files"].as_array().into_iter().flatten().map(|f| {
        (
            f["path"].as_str().unwrap_or("").to_owned(),
            f["content"].as_str().unwrap_or("").to_owned(),
        )
    }))
    .collect();
    let total: usize = files.iter().map(|(_, c)| c.len()).sum();
    rows.push((
        Part::Label,
        if resources.is_empty() {
            crate::tr!(
                "{} archivos, {}:",
                "{} files, {}:",
                files.len(),
                size(total)
            )
        } else {
            crate::tr!(
                "instrucciones, que Clio lee como propias: {}, {}:",
                "instructions, which Clio reads as her own: {}, {}:",
                super::app::plural(
                    files.len(),
                    crate::cli::words::pick("archivo", "file"),
                    crate::cli::words::pick("archivos", "files")
                ),
                size(total)
            )
        },
    ));
    for (path, content) in &files {
        let script = content.starts_with("#!") || clio_toolhost::skills::script_name(path);
        rows.push((
            Part::Text,
            format!(
                "{}  {}{}",
                sanitize::line(path).trim(),
                size(content.len()),
                if script {
                    crate::cli::words::pick(
                        "  script: corre solo si Clio lo corre",
                        "  script: runs only if Clio runs it",
                    )
                } else {
                    ""
                }
            ),
        ));
    }
    rows.extend(resource_rows(&resources));
    let list = |k: &str| -> Vec<String> {
        a[k].as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .map(|v| sanitize::line(v).trim().to_owned())
            .collect()
    };
    let skipped = list("skipped");
    if !skipped.is_empty() {
        rows.push((
            Part::Label,
            crate::cli::words::pick("no se tomó:", "not taken:").into(),
        ));
        rows.extend(skipped.into_iter().map(|f| (Part::Text, f)));
    }
    let left = list("left");
    if !left.is_empty() {
        rows.push((
            Part::Label,
            crate::tr!(
                "no se instala: {} del plugin (Clio toma solo sus skills)",
                "not installed: the plugin's {} (Clio takes only its skills)",
                left.join(", ")
            ),
        ));
    }
    rows
}

impl BlockAsk {
    pub fn new(p: &clio_toolhost::pending::Pending, suspect: bool) -> Option<Self> {
        let clean = |s: &str| sanitize::line(s).trim().to_owned();
        if p.tool == "mcp_call" {
            return Some(Self::mcp_call(p, suspect));
        }
        if p.tool == clio_toolhost::browser::TOOL {
            return Some(Self::browser(p, suspect));
        }
        // A skill from outside: what it is, where from and what the judge said, every list whole.
        if p.tool == clio_toolhost::skill_add::TOOL {
            let mut b = Self::rows(
                p.args["name"].as_str().unwrap_or(""),
                added_rows(&p.args),
                crate::cli::words::pick(" sí, añádela", " yes, add it"),
            );
            b.suspect = suspect;
            return Some(b);
        }
        // What the model asked of what it created: the act in plain words and Clio's reason.
        if let Some((does, why)) = crate::cli::pending::manage_what(p, crate::cli::words::lang()) {
            let mut head = clean(&does);
            if let Some(c) = head.chars().next() {
                let rest = &head[c.len_utf8()..];
                head = format!(
                    "{}{}{rest}?",
                    crate::cli::words::pick("¿", ""),
                    c.to_uppercase()
                );
            }
            // The box's label line already says why it always asks, when it does.
            let mut rows = vec![
                (Part::Head, head),
                (
                    Part::Label,
                    crate::tr!("el motivo de Clio: {}", "Clio's reason: {}", clean(&why)),
                ),
            ];
            // A service's `undo`: what the version it goes back to was granted.
            if let Some(older) = p.args["older"].as_str() {
                rows.push((
                    Part::Label,
                    crate::tr!(
                        "la versión {} puede:",
                        "version {} may:",
                        p.args["to"].as_u64().unwrap_or(0)
                    ),
                ));
                match grant_rows(older) {
                    Some(g) => rows.extend(g.into_iter().map(|r| (Part::Text, clean(&r)))),
                    None => rows.push((
                        Part::Warn,
                        crate::cli::words::pick(
                            "su manifiesto no se puede leer",
                            "its manifest does not read",
                        )
                        .into(),
                    )),
                }
            }
            // S-84: a tool freed with a rule on its arguments still asks for those calls.
            if p.args["still_asks"] == true {
                rows.push((
                    Part::Text,
                    crate::cli::words::pick(
                        "Con invitados, un aviso a ellos o una carpeta, sigue preguntando.",
                        "With guests, a notice to them or a folder it still asks.",
                    )
                    .into(),
                ));
            }
            let yes = match p.args["action"].as_str().unwrap_or("") {
                "allow" => crate::cli::words::pick(" sí, sin preguntar", " yes, without asking"),
                "remove" => crate::cli::words::pick(" sí, quítalo", " yes, remove it"),
                "undo" => crate::cli::words::pick(" sí, vuelve atrás", " yes, go back"),
                "on" => crate::cli::words::pick(" sí, enciéndelo", " yes, turn it on"),
                "off" => crate::cli::words::pick(" sí, apágalo", " yes, turn it off"),
                "run" => crate::cli::words::pick(" sí, córrelo", " yes, run it"),
                "sign-in" => crate::cli::words::pick(
                    " sí, abre el inicio de sesión",
                    " yes, open the sign-in",
                ),
                _ => crate::cli::words::pick(" sí, muéstralo", " yes, show it"),
            };
            let mut b = Self::rows(p.args["name"].as_str().unwrap_or(""), rows, yes);
            b.action = MANAGE.into();
            b.suspect = suspect;
            return Some(b);
        }
        let service = clio_toolhost::pending::service_of(p);
        let mcp = clio_toolhost::pending::mcp_of(p);
        if let Some((name, description, md, files)) = clio_toolhost::pending::skill_of(p)
            .or(service.clone())
            .or(mcp.clone())
        {
            return Some(Self {
                name: clean(name),
                action: "register".into(),
                id: None,
                text: None,
                old: None,
                suspect,
                plain: None,
                skill: Some(SkillAsk {
                    description: clean(description),
                    reason: clean(&crate::cli::pending::reason_shown(
                        p.reason.as_deref().unwrap_or(""),
                    )),
                    update: p.args["update"].as_bool() == Some(true),
                    skill_md: sanitize::multiline(md),
                    files: files
                        .iter()
                        .map(|(path, content)| (clean(path), sanitize::multiline(content)))
                        .collect(),
                    service: match service {
                        Some(_) => Some(
                            service_rows(p, md)?
                                .iter()
                                .map(|r| sanitize::line(r).trim_end().to_owned())
                                .collect(),
                        ),
                        None => None,
                    },
                    mcp: match mcp {
                        // The first row repeats the name and the description.
                        Some(_) => Some(
                            crate::cli::mcp_servers::proposal_rows(p)?
                                .into_iter()
                                .skip(1)
                                .collect(),
                        ),
                        None => None,
                    },
                    agent: agent_head(p, md),
                }),
            });
        }
        let b = clio_toolhost::pending::block_of(p)?;
        Some(Self {
            name: clean(b.name),
            action: clean(b.action),
            id: b.id,
            text: b.text.map(clean),
            old: b.old.map(clean),
            suspect,
            skill: None,
            plain: None,
        })
    }

    /// A box of `rows` made elsewhere, `yes` under it.
    pub fn rows(name: &str, rows: Vec<(Part, String)>, yes: &str) -> Self {
        Self {
            name: sanitize::line(name),
            action: String::new(),
            id: None,
            text: None,
            old: None,
            suspect: false,
            skill: None,
            plain: Some((rows, yes.to_owned())),
        }
    }

    /// An act in the person's browser set aside (S-102): the button, the site, why it waits, and
    /// all that is written there, from what the extension saw, never from the model's words.
    fn browser(p: &clio_toolhost::pending::Pending, suspect: bool) -> Self {
        let (a, look) = (&p.args["args"], &p.args["args"]["same"]);
        let line = |v: &serde_json::Value| {
            let s = match v {
                serde_json::Value::Null => String::new(),
                serde_json::Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            sanitize::line(&s).trim().to_owned()
        };
        let (name, site) = (line(&look["name"]), line(&look["site"]));
        // A button with no name for a screen reader says what it shows.
        let said = line(&look["text"]);
        let button = if name.is_empty() {
            said.clone()
        } else {
            name.clone()
        };
        let action = p.args["action"].as_str().unwrap_or("");
        let head = match action {
            "click" => crate::tr!(
                "Clio quiere pulsar «{button}» en {site}.",
                "Clio wants to press «{button}» on {site}."
            ),
            "press" if look.is_object() => crate::tr!(
                "Clio quiere pulsar la tecla {} en «{button}», en {site}.",
                "Clio wants to press the {} key in «{button}», on {site}.",
                line(&a["key"])
            ),
            "dialog" => crate::tr!(
                "Clio quiere responder que sí a «{}», en {}.",
                "Clio wants to answer yes to «{}», on {}.",
                line(look),
                line(&a["site"])
            ),
            "fill" => crate::tr!(
                "Clio quiere llenar esto en {site}.",
                "Clio wants to fill this in on {site}."
            ),
            "open" => crate::tr!(
                "Clio quiere abrir {} en tu navegador.",
                "Clio wants to open {} in your browser.",
                line(&a["url"])
            ),
            _ => crate::tr!(
                "Clio quiere usar tu navegador: {}.",
                "Clio wants to use your browser: {}.",
                line(&p.args["call"])
            ),
        };
        let mut rows = vec![(Part::Head, head)];
        if !said.is_empty() && said != button {
            rows.push((
                Part::Warn,
                crate::tr!(
                    "en la pantalla dice «{said}»",
                    "on the screen it says «{said}»"
                ),
            ));
        }
        if look["host"].is_string() && line(&look["host"]) != site {
            rows.push((
                Part::Warn,
                crate::tr!(
                    "está en un recuadro de {}",
                    "it is in a frame of {}",
                    line(&look["host"])
                ),
            ));
        }
        rows.push((
            Part::Label,
            crate::tr!(
                "por qué te espera: {}",
                "why it waits for you: {}",
                sanitize::line(&crate::cli::pending::reason_shown(
                    p.reason.as_deref().unwrap_or("")
                ))
                .trim()
            ),
        ));
        let path = line(&look["path"]);
        if !path.is_empty() && path != "/" {
            rows.push((
                Part::Label,
                crate::tr!("en la página {path}", "on the page {path}"),
            ));
        }
        // Which one of many it is, and who it goes to.
        let (near, around) = (line(&look["near"]), line(&look["around"]));
        if !near.is_empty() {
            rows.push((
                Part::Label,
                crate::tr!("a su lado dice: {near}", "beside it, it says: {near}"),
            ));
        }
        if !around.is_empty() && !near.contains(&around) {
            rows.push((
                Part::Label,
                crate::tr!(
                    "en su recuadro dice: {around}",
                    "in its box, it says: {around}"
                ),
            ));
        }
        if look["blind"] == true {
            rows.push((
                Part::Warn,
                crate::cli::words::pick(
                    "tiene al lado una parte de otro sitio, que Clio no puede leer",
                    "part of it is another site's, which Clio cannot read",
                )
                .into(),
            ));
        }
        // For a yes to what the page asks, what is answered; to fill, what is written in each.
        let mut fields: Vec<serde_json::Value> = match action {
            "fill" => (look["fields"].as_array().into_iter().flatten())
                .zip(a["fields"].as_array().into_iter().flatten())
                .map(|(seen, f)| {
                    let mut name = line(&seen["name"]);
                    // A box to tick, or a list, is one of many as a button is.
                    let near = line(&seen["near"]);
                    let picks = f["value"].is_boolean() || seen["to"].is_string();
                    if picks && !near.is_empty() {
                        name = format!("{name} ({near})");
                    }
                    if line(&seen["host"]) != site && seen["host"].is_string() {
                        name = format!("{name} [{}]", line(&seen["host"]));
                    }
                    serde_json::json!([name, clio_toolhost::browser::filled(f, seen)])
                })
                .collect(),
            _ => look["fields"].as_array().cloned().unwrap_or_default(),
        };
        if let ("dialog", Some(t)) = (action, a["text"].as_str().filter(|t| !t.is_empty())) {
            let answer = crate::cli::words::pick("respuesta", "answer");
            fields.push(serde_json::json!([answer, t]));
        }
        if !fields.is_empty() {
            rows.push((
                Part::Label,
                crate::cli::words::pick("lo que está escrito:", "what is written:").into(),
            ));
        }
        for f in &fields {
            let text = format!("{}: {}", line(&f[0]), f[1].as_str().unwrap_or(""));
            rows.extend(
                sanitize::multiline(&text)
                    .lines()
                    .map(|l| (Part::Text, if l.is_empty() { " ".into() } else { l.into() })),
            );
        }
        let mut b = Self::rows(
            &site,
            rows,
            crate::cli::words::pick(" sí, hazlo", " yes, do it"),
        );
        b.suspect = suspect;
        b
    }

    /// An MCP tool's call set aside (S-70): the server, the tool, why it waits, and the whole
    /// arguments, pretty-printed and cleaned (up to 32 KiB, keys sorted: nothing may fall off).
    fn mcp_call(p: &clio_toolhost::pending::Pending, suspect: bool) -> Self {
        let a = &p.args;
        let s = |k: &str| {
            sanitize::line(a[k].as_str().unwrap_or(""))
                .trim()
                .to_owned()
        };
        let mut rows = vec![
            (
                Part::Head,
                crate::tr!(
                    "Clio quiere llamar a una herramienta del servidor MCP «{}».",
                    "Clio wants to call a tool of the MCP server «{}».",
                    s("server")
                ),
            ),
            (
                Part::Label,
                crate::tr!(
                    "servidor: {} (versión {})",
                    "server: {} (version {})",
                    s("server"),
                    s("version")
                ),
            ),
            (
                Part::Label,
                crate::tr!("herramienta: {}", "tool: {}", s("tool")),
            ),
            (
                Part::Warn,
                crate::tr!(
                    "por qué te espera: {}",
                    "why it waits for you: {}",
                    sanitize::line(&crate::cli::pending::reason_shown(
                        p.reason.as_deref().unwrap_or("")
                    ))
                    .trim()
                ),
            ),
            (
                Part::Label,
                crate::cli::words::pick("argumentos:", "arguments:").into(),
            ),
        ];
        let pretty = serde_json::to_string_pretty(&a["arguments"]).unwrap_or_default();
        rows.extend(sanitize::multiline(&pretty).lines().map(|l| {
            (
                Part::Text,
                if l.is_empty() {
                    " ".into()
                } else {
                    l.to_owned()
                },
            )
        }));
        let mut b = Self::rows(
            &s("server"),
            rows,
            crate::cli::words::pick(" sí, córrelo", " yes, run it"),
        );
        b.suspect = suspect;
        b
    }

    /// What `y` does, for the keys under the box.
    pub fn yes(&self) -> &str {
        if let Some((_, yes)) = &self.plain {
            yes
        } else if let Some((_, yes)) = self.skill.as_ref().and_then(|s| s.agent.as_ref()) {
            yes
        } else if self.skill.as_ref().is_some_and(|s| s.mcp.is_some()) {
            crate::cli::words::pick(
                " sí, instálalo y enciéndelo",
                " yes, install it and turn it on",
            )
        } else if self.skill.is_some() {
            crate::cli::words::pick(" sí, regístralo", " yes, register it")
        } else {
            crate::cli::words::pick(" sí, escríbelo", " yes, write it")
        }
    }

    /// A skill's rows: what it is, why it waits, every file line by line under `--- <path> ---`,
    /// the warning.
    fn skill_parts(&self, s: &SkillAsk) -> Vec<(Part, String)> {
        // (the thing, a new version of it) in Spanish, whose articles depend on the word.
        let (kind, the_es, new_es) = if s.service.is_some() {
            ("service", "el servicio", "una versión nueva del servicio")
        } else if s.mcp.is_some() {
            (
                "MCP server",
                "el servidor MCP",
                "una versión nueva del servidor MCP",
            )
        } else {
            ("skill", "la skill", "una versión nueva de la skill")
        };
        let head = |default: String| {
            s.agent
                .as_ref()
                .map_or(default, |(head, _)| sanitize::line(head))
        };
        let mut out = vec![
            (
                Part::Head,
                head(crate::tr!(
                    "Clio quiere {} {} «{}».",
                    "Clio wants to {} {} «{}».",
                    if s.mcp.is_some() {
                        crate::cli::words::pick("instalar", "install")
                    } else {
                        crate::cli::words::pick("registrar", "register")
                    },
                    match (s.update, crate::cli::words::lang()) {
                        (true, crate::cli::setup::text::Lang::Es) => new_es.to_owned(),
                        (false, crate::cli::setup::text::Lang::Es) => the_es.to_owned(),
                        (true, _) => format!("a new version of the {kind}"),
                        (false, _) => format!("the {kind}"),
                    },
                    self.name
                )),
            ),
            (
                Part::Label,
                crate::tr!("para qué sirve: {}", "what it is for: {}", s.description),
            ),
            (
                Part::Warn,
                crate::tr!(
                    "por qué te espera: {}",
                    "why it waits for you: {}",
                    s.reason
                ),
            ),
        ];
        // A service: what it is granted, then the review, before its files.
        for row in s.service.iter().flatten() {
            out.push((Part::Label, row.clone()));
        }
        // An MCP server: the package and npm's facts, what it is granted, and whose code it is.
        if let Some(rows) = &s.mcp {
            let n = rows.len();
            for (i, row) in rows.iter().enumerate() {
                // The last two say whose code it is and what approving does, and a deprecation is
                // the registry's warning: in the warning color.
                let part = if i + 2 >= n || row.starts_with("deprecated") {
                    Part::Warn
                } else {
                    Part::Label
                };
                out.push((part, row.clone()));
            }
        }
        let main = if s.service.is_some() {
            clio_toolhost::services::MANIFEST
        } else if s.mcp.is_some() {
            clio_toolhost::mcp::MANIFEST
        } else {
            "SKILL.md"
        };
        // Every file whole, scripts too; an empty line still takes a row: shown as it is.
        for (path, text) in std::iter::once((main, s.skill_md.as_str()))
            .chain(s.files.iter().map(|(p, t)| (p.as_str(), t.as_str())))
        {
            out.push((Part::Label, format!("--- {path} ---")));
            out.extend(text.lines().map(|l| {
                (
                    Part::Text,
                    if l.is_empty() {
                        " ".into()
                    } else {
                        l.to_owned()
                    },
                )
            }));
        }
        if self.suspect {
            out.push((Part::Warn, suspect_line().into()));
        }
        out
    }

    /// Its rows, in order: that it is written as said by the person, the block, the action, the
    /// text whole, the entry it replaces or removes, and the warning of a suspect session.
    pub fn parts(&self) -> Vec<(Part, String)> {
        if let Some(s) = &self.skill {
            return self.skill_parts(s);
        }
        if let Some((rows, _)) = &self.plain {
            let mut out = rows.clone();
            if self.suspect {
                out.push((Part::Warn, suspect_line().into()));
            }
            return out;
        }
        let id = self.id.map_or_else(String::new, |n| format!(" m{n}"));
        let mut out = vec![
            (
                Part::Head,
                crate::cli::words::pick(
                    "Esto se escribe en tu propio bloque, como dicho por ti.",
                    "This is written to your own block, as said by you.",
                )
                .to_owned(),
            ),
            (
                Part::Label,
                crate::tr!("bloque: {}", "block: {}", self.name),
            ),
            (
                Part::Label,
                match self.action.as_str() {
                    "add" => crate::cli::words::pick(
                        "acción: añadir una entrada",
                        "action: add an entry",
                    )
                    .to_owned(),
                    a => crate::tr!("acción: {a} entrada{id}", "action: {a} entry{id}"),
                },
            ),
        ];
        if let Some(t) = &self.text {
            out.push((
                Part::Label,
                crate::cli::words::pick("texto:", "text:").into(),
            ));
            out.push((Part::Text, t.clone()));
        }
        if let Some(o) = &self.old {
            out.push((
                Part::Label,
                if self.action == "remove" {
                    crate::cli::words::pick(
                        "la entrada que quita, como se lee ahora:",
                        "the entry it removes, as it reads now:",
                    )
                } else {
                    crate::cli::words::pick(
                        "la entrada que reemplaza, como se lee ahora:",
                        "the entry it replaces, as it reads now:",
                    )
                }
                .to_owned(),
            ));
            out.push((Part::Text, o.clone()));
        }
        if self.suspect {
            out.push((Part::Warn, suspect_line().into()));
        }
        out
    }
}

/// The value on its way from the box to the vault: shared, never copied, printed as `[redacted]`.
#[derive(Clone)]
pub struct SecretBox(pub Arc<SecretValue>);

impl std::fmt::Debug for SecretBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretBox([redacted])")
    }
}

impl PartialEq for SecretBox {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for SecretBox {}

/// What waits for the person besides an approval: a question of the guard's, or a secret.
pub enum Prompt {
    Question(Question),
    Secret(SecretAsk),
}

impl Prompt {
    pub fn session(&self) -> &str {
        match self {
            Self::Question(q) => &q.session,
            Self::Secret(s) => &s.session,
        }
    }

    pub fn shown_ms(&self) -> u64 {
        match self {
            Self::Question(q) => q.shown_ms,
            Self::Secret(s) => s.shown_ms,
        }
    }

    /// The quiet second is over for it.
    pub fn ready(&self) -> bool {
        match self {
            Self::Question(q) => q.ready,
            Self::Secret(s) => s.ready,
        }
    }

    pub fn show(&mut self, now_ms: u64) {
        match self {
            Self::Question(q) => q.shown_ms = now_ms,
            Self::Secret(s) => s.shown_ms = now_ms,
        }
    }

    /// Pi has already given up on it (a secret request does not end with the turn).
    pub fn expired(&self, now_ms: u64) -> bool {
        match self {
            Self::Question(q) => now_ms >= q.deadline_ms,
            // It waits a day, in `clio pending` too: the toolhost says when it is gone.
            Self::Secret(_) => false,
        }
    }
}

/// An extension dialog came from Pi: a question for the person, or the field that follows
/// `Other…`. Anything else is not drawn here.
pub fn on_request(
    app: &mut App,
    id: &str,
    method: &str,
    title: &str,
    options: &[String],
    timeout_ms: Option<u64>,
) -> Vec<Cmd> {
    let (now, session) = (app.now_ms, app.chat.session_id.clone());
    match method {
        "select" => {
            if let Some(q) = Question::from_select(id, &session, title, options, timeout_ms, now) {
                app.offer(Prompt::Question(q));
            }
            vec![]
        }
        "input" => {
            if let Some(Prompt::Question(q)) = &mut app.prompt
                && q.awaiting
            {
                q.id = id.to_owned();
                q.awaiting = false;
                q.deadline_ms = now.saturating_add(timeout_ms.unwrap_or(DEFAULT_WAIT_MS));
                if let Some(answer) = q.decided.take() {
                    return close(app, answer);
                }
                return vec![];
            }
            app.offer(Prompt::Question(Question::from_input(
                id, &session, title, timeout_ms, now,
            )));
            vec![]
        }
        _ => vec![],
    }
}

/// The box goes; Pi gets the answer (`None`: skipped).
fn close(app: &mut App, value: Option<String>) -> Vec<Cmd> {
    match app.prompt.take() {
        Some(Prompt::Question(q)) => vec![Cmd::ChatUi { id: q.id, value }],
        other => {
            app.prompt = other;
            vec![]
        }
    }
}

/// A terminal that sends Shift apart sends Shift+1 as `1` with SHIFT: what was meant depends on
/// the layout, so a non-letter key with SHIFT is not taken (Shift+Space is a space anywhere).
fn shift_apart(k: &KeyEvent) -> bool {
    matches!(k.code, KeyCode::Char(c) if !c.is_alphabetic() && c != ' ')
        && k.modifiers.contains(KeyModifiers::SHIFT)
}

/// What the flash says when `shift_apart` refused a key.
fn shift_apart_said() -> &'static str {
    crate::cli::words::pick(
        "esta terminal manda Shift por separado",
        "this terminal sends Shift apart",
    )
}

/// The person picked row `i`: an answer goes to Pi; `Other…` opens the field.
fn choose(app: &mut App, i: usize) -> Vec<Cmd> {
    let Some(Prompt::Question(q)) = &mut app.prompt else {
        return vec![];
    };
    if i < q.raw.len() {
        let value = q.raw[i].clone();
        return close(app, Some(value));
    }
    if q.other && i == q.raw.len() {
        q.typing = Some(String::new());
        q.awaiting = true;
        return vec![Cmd::ChatUi {
            id: q.id.clone(),
            value: Some(OTHER.into()),
        }];
    }
    vec![]
}

/// A key while the question is on screen.
pub fn key(app: &mut App, k: &KeyEvent, quiet: bool) -> Vec<Cmd> {
    if matches!(app.prompt, Some(Prompt::Secret(_))) {
        return secret_key(app, k, quiet);
    }
    let Some(Prompt::Question(q)) = &mut app.prompt else {
        return vec![];
    };
    // Before the quiet second nothing counts: what the person was typing never answers it.
    if !q.ready && !quiet {
        return vec![];
    }
    q.ready = true;
    let plain = (k.modifiers - KeyModifiers::SHIFT).is_empty();
    if shift_apart(k) {
        app.flash = Some(if q.typing.is_some() {
            crate::tr!(
                "{}: escríbelo sin ese carácter",
                "{}: type it without that character",
                shift_apart_said()
            )
        } else {
            crate::tr!(
                "{}: usa las flechas y Enter",
                "{}: use the arrows and Enter",
                shift_apart_said()
            )
        });
        return vec![];
    }
    if let Some(typed) = &mut q.typing {
        let answer = match k.code {
            KeyCode::Esc => Some(None),
            KeyCode::Enter if plain && !typed.trim().is_empty() => {
                Some(Some(typed.trim().to_owned()))
            }
            KeyCode::Backspace => {
                typed.pop();
                None
            }
            KeyCode::Char(c)
                if !k
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !c.is_control()
                    && !clio_brain::pi::text::is_deceptive(c)
                    && typed.chars().count() < MAX_TYPED =>
            {
                typed.push(c);
                None
            }
            _ => None,
        };
        return match answer {
            Some(a) if q.awaiting => {
                q.decided = Some(a);
                vec![]
            }
            Some(a) => close(app, a),
            None => vec![],
        };
    }
    let n = q.rows();
    match k.code {
        KeyCode::Esc => close(app, None),
        KeyCode::Up => {
            q.sel = q.sel.saturating_sub(1);
            vec![]
        }
        KeyCode::Down => {
            q.sel = (q.sel + 1).min(n.saturating_sub(1));
            vec![]
        }
        KeyCode::Enter if plain => {
            let i = q.sel;
            choose(app, i)
        }
        KeyCode::Char(d @ '1'..='9') if plain => {
            let i = usize::from(d as u8 - b'1');
            if i < n { choose(app, i) } else { vec![] }
        }
        _ => vec![],
    }
}

/// A click on an answer selects it (it never answers): only if the row drawn there is still
/// that row.
pub fn click(app: &mut App, m: &MouseEvent) {
    let Some(Prompt::Question(q)) = &mut app.prompt else {
        return;
    };
    if m.kind != MouseEventKind::Down(MouseButton::Left) || q.typing.is_some() {
        return;
    }
    let picked = {
        let (area, owner, drawn) = &*q.rows_at.borrow();
        if !area.contains(Position::new(m.column, m.row)) || *drawn != q.rows_id() {
            return;
        }
        owner.get(usize::from(m.row - area.y)).copied()
    };
    if let Some(i) = picked {
        q.sel = i;
    }
}

/// The box: the question, the answers (the first is the recommended one), `Other…`, the field
/// when it is open, and the keys.
pub fn draw(f: &mut Frame, area: Rect, app: &App, q: &Question) {
    let t = app.theme;
    let w = app::dialog_inner(area);
    let mut rows: Vec<Line<'static>> = Vec::new();
    rows.extend(app::wrap_line(
        Line::from(Span::styled(q.text.clone(), t.bold())),
        w,
    ));
    rows.push(Line::from(""));
    let first = rows.len();
    // The option of each row, for a click.
    let mut owner = Vec::new();
    for (i, (label, desc)) in q.options.iter().enumerate() {
        let mut head = format!("{}  {label}", i + 1);
        if i == 0 {
            head.push_str(" (recommended)");
        }
        let line = if desc.is_empty() {
            head
        } else {
            format!("{head}  {} {desc}", t.dot())
        };
        let selected = i == q.sel && q.typing.is_none();
        let option = option_rows(t, &line, selected, w);
        owner.extend(std::iter::repeat_n(i, option.len()));
        rows.extend(option);
    }
    if q.other {
        let i = q.options.len();
        rows.push(row(
            t,
            &format!("{}  {OTHER}", i + 1),
            i == q.sel && q.typing.is_none(),
            w,
        ));
        owner.push(i);
    }
    if let Some(typed) = &q.typing {
        if !q.options.is_empty() {
            rows.push(Line::from(""));
        }
        let shown = text::fit(
            &format!("{typed}{}", t.cursor()),
            w.saturating_sub(4),
            t.ellipsis(),
        );
        rows.push(Line::from(vec![
            Span::styled(format!("  {} ", t.prompt()), t.accent_line()),
            Span::raw(shown),
        ]));
        rows.extend(app::wrap_line(
            Line::from(Span::styled(no_secrets(), t.dim())),
            w,
        ));
    }
    let waiting = !q.ready && !app.quiet();
    if waiting {
        rows.push(Line::from(""));
        rows.push(Line::from(Span::styled(
            crate::cli::words::pick(
                "espera un segundo sin escribir para responder…",
                "wait a second without typing to answer…",
            ),
            t.dim(),
        )));
    }
    rows.push(Line::from(""));
    let d = format!("   {}   ", t.dot());
    let hint = if q.typing.is_some() {
        Line::from(vec![
            Span::styled("Enter", t.key()),
            Span::styled(crate::cli::words::pick(" enviar", " send"), t.dim()),
            Span::styled(d, t.dim()),
            Span::styled("Esc", t.key()),
            Span::styled(
                crate::cli::words::pick(" saltar la pregunta", " skip the question"),
                t.dim(),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(format!("{}{} Enter", t.up(), t.down()), t.key()),
            Span::styled(crate::tr!(" o 1-{}", " or 1-{}", q.rows()), t.key()),
            Span::styled(crate::cli::words::pick(" elegir", " choose"), t.dim()),
            Span::styled(d, t.dim()),
            Span::styled("Esc", t.key()),
            Span::styled(
                crate::cli::words::pick(" saltar la pregunta", " skip the question"),
                t.dim(),
            ),
        ])
    };
    rows.extend(app::wrap_line(hint, w));
    let at = app::dialog_box(
        f,
        area,
        t,
        crate::cli::words::pick(" Clio pregunta ", " Clio asks "),
        rows,
        t.accent_line(),
    );
    if !owner.is_empty() {
        let y =
            at.y.saturating_add(u16::try_from(first).unwrap_or(u16::MAX));
        let h = u16::try_from(owner.len()).unwrap_or(0);
        // Only what the box really shows can be clicked.
        let area = Rect::new(at.x, y, at.width, h).intersection(at);
        owner.truncate(usize::from(area.height));
        q.rows_at.replace((area, owner, q.rows_id()));
    }
}

/// One answer: on one row when it fits; else wrapped, the rest on dim rows under its label, at
/// most `OPTION_ROWS` (the last cut with an ellipsis).
fn option_rows(t: super::theme::Theme, s: &str, selected: bool, w: usize) -> Vec<Line<'static>> {
    // The mark and its space, and the digit and its two spaces: where the label starts.
    let indent = 5;
    if text::width(s) + 2 <= w {
        return vec![row(t, s, selected, w)];
    }
    let room = w.saturating_sub(indent).max(1);
    let parts = text::wrap_ranges(s, room);
    let mut out = vec![row(t, &s[parts[0].0..parts[0].1], selected, w)];
    for (k, &(a, b)) in parts.iter().enumerate().skip(1).take(OPTION_ROWS - 1) {
        let last = k == OPTION_ROWS - 1 && parts.len() > OPTION_ROWS;
        // The last row takes the rest, cut: it ends in the ellipsis.
        let part = text::fit(if last { &s[a..] } else { &s[a..b] }, room, t.ellipsis());
        out.push(Line::from(Span::styled(
            format!("{}{part}", " ".repeat(indent)),
            t.dim(),
        )));
    }
    out
}

/// One answer, on one row: the selected one across the width.
pub(super) fn row(t: super::theme::Theme, s: &str, selected: bool, w: usize) -> Line<'static> {
    let mark = if selected { t.sel() } else { " " };
    let s = text::fit(&format!("{mark} {s}"), w, t.ellipsis());
    if selected {
        let fill = " ".repeat(w.saturating_sub(text::width(&s)));
        Line::from(Span::styled(format!("{s}{fill}"), t.selection()))
    } else {
        Line::from(Span::raw(s))
    }
}

/// A key in the secret box: typed into the masked field; Enter sends it to the vault, Esc declines.
fn secret_key(app: &mut App, k: &KeyEvent, quiet: bool) -> Vec<Cmd> {
    let Some(Prompt::Secret(s)) = &mut app.prompt else {
        return vec![];
    };
    if !s.ready && !quiet {
        return vec![];
    }
    s.ready = true;
    let plain = (k.modifiers - KeyModifiers::SHIFT).is_empty();
    if shift_apart(k) {
        app.flash = Some(crate::tr!(
            "{}: pega el valor",
            "{}: paste the value",
            shift_apart_said()
        ));
        return vec![];
    }
    let value = match k.code {
        KeyCode::Esc => None,
        KeyCode::Enter if plain && !s.value.is_empty() => Some(std::mem::replace(
            &mut s.value,
            SecretValue::with_capacity(0),
        )),
        KeyCode::Backspace => {
            s.value.pop();
            return vec![];
        }
        KeyCode::Char(c)
            if !k
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && !c.is_control() =>
        {
            s.value.push(c);
            return vec![];
        }
        _ => return vec![],
    };
    let Some(Prompt::Secret(s)) = app.prompt.take() else {
        return vec![];
    };
    // A sign-in's box answers the sign-in waiting for it, not a request of the session.
    if !s.id.starts_with(super::super::mcp_login::ASK_ID) {
        app.answering += 1;
    }
    vec![Cmd::ChatSecret {
        id: s.id,
        name: s.name,
        value: value.map(|v| SecretBox(Arc::new(v))),
    }]
}

/// A paste into the secret field, the only field of these boxes that takes one (a token is
/// pasted more often than typed). The line ends are not part of it.
pub fn paste(app: &mut App, text: &str, quiet: bool) {
    let Some(Prompt::Secret(s)) = &mut app.prompt else {
        return;
    };
    if !s.ready && !quiet {
        return;
    }
    s.ready = true;
    for c in text.chars().filter(|c| !c.is_control()) {
        if !s.value.push(c) {
            break;
        }
    }
}

/// The secret box: whose secret, where it may go (in the warning colour), why, and the field,
/// one dot per character.
pub fn draw_secret(f: &mut Frame, area: Rect, app: &App, s: &SecretAsk) {
    let t = app.theme;
    let w = app::dialog_inner(area);
    // A sign-in's box (`/mcp login`): what is typed goes to the sign-in waiting for it.
    let login = s.id.starts_with(super::super::mcp_login::ASK_ID);
    // An ssh key's passphrase (S-75): it unlocks the key in Clio's agent, it is not stored.
    let unlock = s.destination == clio_toolhost::ssh::UNLOCK_DESTINATION;
    let mut rows: Vec<Line<'static>> = Vec::new();
    rows.extend(app::wrap_line(
        Line::from(vec![
            Span::styled(
                if login {
                    crate::cli::words::pick(
                        "Para iniciar sesión, Clio te pide ",
                        "To sign in, Clio asks you for ",
                    )
                } else if unlock {
                    crate::cli::words::pick(
                        "Clio te pide la frase de acceso de la llave ssh ",
                        "Clio asks you for the passphrase of ssh key ",
                    )
                } else {
                    crate::cli::words::pick(
                        "Clio te pide guardar el secreto ",
                        "Clio asks you to store the secret ",
                    )
                },
                t.plain(),
            ),
            Span::styled(s.name.clone(), t.bold()),
        ]),
        w,
    ));
    rows.push(Line::from(""));
    rows.extend(app::wrap_line(
        Line::from(Span::styled(
            crate::tr!(
                "solo se puede mandar a {}",
                "it can only be sent to {}",
                s.destination
            ),
            t.warn(),
        )),
        w,
    ));
    rows.extend(app::wrap_line(
        Line::from(vec![
            Span::styled(crate::cli::words::pick("por qué: ", "why: "), t.dim()),
            Span::raw(s.why.clone()),
        ]),
        w,
    ));
    if s.suspect {
        rows.extend(app::wrap_line(
            Line::from(Span::styled(suspect_line(), t.warn())),
            w,
        ));
    }
    rows.push(Line::from(""));
    let dots = if t.unicode { "•" } else { "*" };
    let shown = text::fit(
        &format!("{}{}", dots.repeat(s.value.chars()), t.cursor()),
        w.saturating_sub(4),
        t.ellipsis(),
    );
    rows.push(Line::from(vec![
        Span::styled(format!("  {} ", t.prompt()), t.accent_line()),
        Span::raw(shown),
    ]));
    if !s.ready && !app.quiet() {
        rows.push(Line::from(""));
        rows.push(Line::from(Span::styled(
            crate::cli::words::pick(
                "espera un segundo sin escribir para responder…",
                "wait a second without typing to answer…",
            ),
            t.dim(),
        )));
    }
    rows.push(Line::from(""));
    let d = format!("   {}   ", t.dot());
    rows.extend(app::wrap_line(
        Line::from(vec![
            Span::styled("Enter", t.key()),
            Span::styled(
                if login {
                    crate::cli::words::pick(
                        " dárselo al inicio de sesión",
                        " give it to the sign-in",
                    )
                } else if unlock {
                    crate::cli::words::pick(" abrir la llave", " unlock the key")
                } else {
                    crate::cli::words::pick(" guardarlo en el baúl", " store it in the vault")
                },
                t.dim(),
            ),
            Span::styled(d, t.dim()),
            Span::styled("Esc", t.key()),
            Span::styled(crate::cli::words::pick(" rechazar", " decline"), t.dim()),
        ]),
        w,
    ));
    app::dialog_box(
        f,
        area,
        t,
        if unlock {
            crate::cli::words::pick(
                " Clio pide una frase de acceso ",
                " Clio asks for a passphrase ",
            )
        } else {
            crate::cli::words::pick(" Clio pide un secreto ", " Clio asks for a secret ")
        },
        rows,
        t.accent_line(),
    );
}
