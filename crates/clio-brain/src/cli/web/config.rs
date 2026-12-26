//! The page's settings: `config.json` with a schema for each field (`GET /api/config`), and a
//! change (`PATCH /api/config`) checked exactly as `Config::load` checks the file before anything
//! is written. A value `load` would hold to its range in silence is refused with that range: the
//! page never saves one thing while showing another.

use std::path::Path;

use clio_brain::connector::{CONNECTORS, by_provider};
use clio_brain::pi::launch::THINKING;
use serde_json::{Map, Value, json};

use super::super::home::{BRIEF_DAYS, Config, Dirs};
use super::super::{connect, tui};
use crate::tr;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bool,
    Int,
    Float,
    Text,
    /// One of these.
    Choice(&'static [&'static str]),
    /// Some of these.
    Multi(&'static [&'static str]),
    /// A program and its arguments, one per line. Never shown: it may hold a key.
    Command,
    /// `model.provider`: a connector's provider id.
    Provider,
    /// `model.model`: one of the connector's models, as `/model` lists them.
    Model,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float => "float",
            Self::Text => "text",
            Self::Choice(_) => "choice",
            Self::Multi(_) => "multi",
            Self::Command => "command",
            Self::Provider => "provider",
            Self::Model => "model",
        }
    }
}

struct Field {
    section: &'static str,
    name: &'static str,
    kind: Kind,
    /// `null` is a value: unset, the fallback the help names.
    optional: bool,
    /// Changing it changes what Clio may do without asking: the page confirms it, and the API
    /// wants `"confirm": true`.
    sensitive: bool,
    /// The most the page may set, below what `load` takes.
    cap: Option<u64>,
    unit: Option<&'static str>,
    label: [&'static str; 2],
    help: [&'static str; 2],
}

const fn f(
    section: &'static str,
    name: &'static str,
    kind: Kind,
    label: [&'static str; 2],
    help: [&'static str; 2],
) -> Field {
    Field {
        section,
        name,
        kind,
        optional: false,
        sensitive: false,
        cap: None,
        unit: None,
        label,
        help,
    }
}

impl Field {
    const fn opt(mut self) -> Self {
        self.optional = true;
        self
    }
    const fn sensitive(mut self) -> Self {
        self.sensitive = true;
        self
    }
    const fn unit(mut self, u: &'static str) -> Self {
        self.unit = Some(u);
        self
    }
    const fn cap(mut self, c: u64) -> Self {
        self.cap = Some(c);
        self
    }
    fn id(&self) -> String {
        format!("{}.{}", self.section, self.name)
    }
}

/// The most hours a yes of the person opens without asking, from the page (the file takes more).
const GRANT_CAP: u64 = 24;

const KEEPS: &[&str] = &["delete", "spend", "send", "control"];
const MODES: &[&str] = &["host", "copy"];
const LANGS: &[&str] = &["es", "en"];

const SECTIONS: &[&str] = &[
    "model",
    "mode",
    "limits",
    "approvals",
    "jev",
    "away",
    "brief",
    "hours",
    "round",
    "review",
    "subagent",
    "session",
    "memory",
    "skills",
    "ui",
    "web",
    "workspace",
];

/// Every field the page may change. `model.last` is the chat's own memory of choices and stays
/// out; `mode` is the file's top-level `mode`.
#[rustfmt::skip]
const FIELDS: &[Field] = &[
    f("model", "provider", Kind::Provider,
        ["Conector", "Connector"],
        ["Quién da el modelo. Cambiarlo pide su llave, como /connector, y vale desde la próxima sesión.",
         "Who serves the model. Switching needs its key, as /connector does, and applies from the next session."]),
    f("model", "model", Kind::Model,
        ["Modelo", "Model"],
        ["El modelo del conector, de la misma lista que /model.",
         "The connector's model, from the same list as /model."]),
    f("model", "thinking", Kind::Choice(&THINKING),
        ["Esfuerzo", "Effort"],
        ["Cuánto piensa el modelo antes de responder, como /effort.",
         "How hard the model thinks before it answers, as /effort."]),
    f("model", "prompt", Kind::Text,
        ["Prompt", "Prompt"],
        ["nombre@versión: el de fábrica, o uno tuyo en <config>/prompts/<nombre>@<versión>.md.",
         "name@version: the factory one, or yours in <config>/prompts/<name>@<version>.md."]),
    f("model", "price_in_micro_per_mtok", Kind::Int,
        ["Precio de entrada", "Input price"],
        ["Por millón de tokens que el modelo lee, para contar el gasto.",
         "Per million tokens the model reads, to count what it spends."]).unit("micro_usd"),
    f("model", "price_out_micro_per_mtok", Kind::Int,
        ["Precio de salida", "Output price"],
        ["Por millón de tokens que el modelo escribe.",
         "Per million tokens the model writes."]).unit("micro_usd"),
    f("model", "command", Kind::Command,
        ["Programa del modelo", "Model program"],
        ["Un adaptador propio, un argumento por línea; vacío, el de Clio. Nunca se muestra: puede llevar una llave.",
         "Your own adapter, one argument per line; empty, Clio's. Never shown: it may hold a key."]).sensitive(),
    f("model", "base_url", Kind::Text,
        ["Dirección del modelo", "Model address"],
        ["Solo una de esta máquina (127.0.0.1, localhost, [::1]), para un modelo local. Vacío: la del conector.",
         "Only one on this machine (127.0.0.1, localhost, [::1]), for a local model. Empty: the connector's."]).opt().sensitive(),
    f("mode", "mode", Kind::Choice(MODES),
        ["Modo", "Mode"],
        ["Anfitrión: las herramientas actúan sobre la máquina real. Copia: sobre una copia del proyecto.",
         "Host: the tools act on the real machine. Copy: on a copy of the project."]),
    f("limits", "max_steps", Kind::Int,
        ["Pasos por corrida", "Steps per run"],
        ["Lo más que hace el modelo en una corrida antes de parar.",
         "The most the model does in one run before it stops."]),
    f("limits", "max_seconds", Kind::Int,
        ["Tiempo por corrida", "Time per run"],
        ["Lo más que dura una corrida.", "The longest a run lasts."]).unit("seconds"),
    f("limits", "max_cost_micro_usd", Kind::Int,
        ["Gasto por corrida", "Spend per run"],
        ["Lo más que gasta una corrida. 0: sin tope.", "The most one run spends. 0: no cap."]).unit("micro_usd"),
    f("limits", "day_cost_micro_usd", Kind::Int,
        ["Gasto del día", "Spend per day"],
        ["Lo que todas las sesiones de un día (UTC) gastan juntas. 0: sin tope.",
         "What every session of a day (UTC) spends together. 0: no cap."]).unit("micro_usd"),
    f("limits", "day_steps", Kind::Int,
        ["Pasos del día", "Steps per day"],
        ["Los pasos de todas las sesiones de un día (UTC). 0: sin tope.",
         "The steps of every session of a day (UTC). 0: no cap."]),
    f("approvals", "grant_hours", Kind::Int,
        ["Ventana tras un sí", "Window after a yes"],
        ["Tras tu sí en una caja de aprobación, Clio actúa sin preguntar durante estas horas (salvo secretos y lo que el juez marcó). 0: todo pregunta.",
         "After your yes in an approval box, Clio acts without asking for these hours (secrets and what the judge flagged excepted). 0: everything asks."]).sensitive().cap(GRANT_CAP).unit("hours"),
    f("jev", "enabled", Kind::Bool,
        ["Juez", "Judge"],
        ["Jev mira cada acción y frena lo peligroso. Apagado, nadie la revisa y bypass no se puede encender.",
         "Jev looks at every action and stops what is dangerous. Off, nobody checks it and bypass cannot be turned on."]).sensitive(),
    f("jev", "local", Kind::Bool,
        ["Juez local (Temis)", "Local judge (Temis)"],
        ["Juzga en esta máquina con el modelo que instaló el setup: sin llave ni gasto, nada sale.",
         "It judges on this machine with the model the setup installed: no key, no spend, nothing leaves."]),
    f("jev", "memory", Kind::Bool,
        ["Memorias en cada mensaje", "Memories with each message"],
        ["Pone delante de cada mensaje las memorias que importan.",
         "Puts the memories that matter in front of each message."]),
    f("jev", "tool_hints", Kind::Bool,
        ["Sugerir herramientas", "Suggest tools"],
        ["El juez sugiere herramientas al modelo.", "The judge suggests tools to the model."]),
    f("jev", "base_url", Kind::Text,
        ["Dirección del juez remoto", "Remote judge address"],
        ["Otro juez que https://api.typesafe.ai. Se ignora con el juez local.",
         "A judge other than https://api.typesafe.ai. Ignored with the local judge."]).opt().sensitive(),
    f("away", "keeps", Kind::Multi(KEEPS),
        ["Lo que te espera", "What waits for you"],
        ["Sin nadie en el chat, estas acciones quedan apartadas para ti, haya bypass o no. Quitar una deja que Clio la haga sola.",
         "With nobody at the chat, these actions are set aside for you, bypass or not. Removing one lets Clio do it alone."]).sensitive(),
    f("away", "max_turns", Kind::Int,
        ["Turnos seguidos", "Turns in a row"],
        ["Los turnos que Clio empieza sola en una ausencia.", "The turns Clio starts by herself while you are away."]),
    f("away", "max_seconds", Kind::Int,
        ["Duración", "Length"],
        ["Lo más que dura una ausencia desde que empieza.", "The longest one away run lasts, from its start."]).unit("seconds"),
    f("brief", "at", Kind::Text,
        ["Hora", "Time"],
        ["A qué hora te da los buenos días, como 08:00, en la hora de esta máquina; si entonces no puede, en cuanto pueda en las cuatro horas siguientes. Vacío: apagado, y Clio tampoco sigue sola en los canales donde no escribes.",
         "When she says good morning, as 08:00, in this machine's time; when she cannot then, as soon as she can in the four hours after. Empty: off, and Clio does not go on by herself either in the channels you do not write in."]),
    f("brief", "days", Kind::Choice(BRIEF_DAYS),
        ["Días", "Days"],
        ["mon-fri: de lunes a viernes. mon-sun: todos los días.", "mon-fri: Monday to Friday. mon-sun: every day."]),
    f("hours", "work", Kind::Text,
        ["Tu horario", "Your hours"],
        ["De qué hora a qué hora trabajas, HH:MM-HH:MM en la hora de esta máquina (puede cruzar la medianoche), los días de abajo. Entonces Clio te avisa de lo nuevo al momento; fuera de ahí espera, salvo que estés escribiendo con ella. Vacío: a cualquier hora de esos días.",
         "From when to when you work, HH:MM-HH:MM in this machine's time (may cross midnight), on the days below. Then Clio tells you what is new at once; outside it she waits, unless you are writing with her. Empty: at any hour of those days."]),
    f("hours", "days", Kind::Choice(BRIEF_DAYS),
        ["Días", "Days"],
        ["Los días que trabajas: entonces Clio te avisa de lo nuevo y sigue sola en los canales donde no escribes. mon-fri: de lunes a viernes. mon-sun: todos los días.",
         "The days you work: then Clio tells you what is new and goes on by herself in the channels you do not write in. mon-fri: Monday to Friday. mon-sun: every day."]),
    f("round", "every_hours", Kind::Int,
        ["Cada", "Every"],
        ["Una ronda cada tantas horas, con el temporizador de servicios. 0: nunca.",
         "A round every so many hours, from the services timer. 0: never."]).unit("hours"),
    f("round", "quiet", Kind::Text,
        ["Horas de silencio", "Quiet hours"],
        ["Sin ronda entre estas horas locales, HH:MM-HH:MM (puede cruzar la medianoche). Vacío: ninguna.",
         "No round between these local times, HH:MM-HH:MM (may cross midnight). Empty: none."]),
    f("round", "connectors", Kind::Bool,
        ["Leer tus apps conectadas", "Read your connected apps"],
        ["En la ronda, Clio mira tus apps conectadas.", "On her round, Clio looks at your connected apps."]),
    f("round", "max_mcp_calls", Kind::Int,
        ["Llamadas a apps", "App calls"],
        ["Llamadas a tus apps conectadas en una ronda.", "Calls to your connected apps in one round."]),
    f("round", "model", Kind::Text,
        ["Modelo", "Model"],
        ["Vacío: el de la sesión.", "Empty: the session's."]).opt(),
    f("round", "max_steps", Kind::Int,
        ["Pasos", "Steps"], ["Pasos de una ronda.", "Steps of one round."]),
    f("round", "max_seconds", Kind::Int,
        ["Tiempo", "Time"], ["Lo más que dura una ronda.", "The longest a round lasts."]).unit("seconds"),
    f("round", "max_cost_micro_usd", Kind::Int,
        ["Gasto", "Spend"], ["Lo más que gasta una ronda.", "The most one round spends."]).unit("micro_usd"),
    f("review", "auto", Kind::Bool,
        ["Revisión automática", "Automatic review"],
        ["Tras un turno que cambió algo, el juez decide si se revisa.",
         "After a turn that changed something, the judge decides whether it is reviewed."]),
    f("review", "model", Kind::Text,
        ["Modelo del revisor", "Reviewer model"],
        ["Vacío: claude-opus-5-5 con el conector claude, el de la sesión con los demás.",
         "Empty: claude-opus-5-5 with the claude connector, the session's with the others."]).opt(),
    f("review", "thinking", Kind::Choice(&THINKING),
        ["Esfuerzo del revisor", "Reviewer effort"], ["Cuánto piensa el revisor.", "How hard the reviewer thinks."]),
    f("review", "threshold", Kind::Float,
        ["Umbral", "Threshold"],
        ["Desde qué puntuación del juez se revisa, de 0 a 1.", "The judge's score from which a review runs, 0 to 1."]),
    f("review", "max_per_hour", Kind::Int,
        ["Revisiones por hora", "Reviews per hour"], ["Lo más que se revisa en una hora.", "The most reviews in an hour."]),
    f("review", "max_steps", Kind::Int,
        ["Pasos", "Steps"], ["Pasos de una revisión.", "Steps of one review."]),
    f("review", "max_seconds", Kind::Int,
        ["Tiempo", "Time"], ["Lo más que dura una revisión.", "The longest a review lasts."]).unit("seconds"),
    f("review", "max_cost_micro_usd", Kind::Int,
        ["Gasto", "Spend"], ["Lo más que gasta una revisión.", "The most one review spends."]).unit("micro_usd"),
    f("subagent", "model", Kind::Text,
        ["Modelo", "Model"], ["Cuando la llamada no nombra uno. Vacío: el de la sesión.", "When the call names none. Empty: the session's."]).opt(),
    f("subagent", "max_parallel", Kind::Int,
        ["A la vez", "At once"], ["Subagentes trabajando a la vez.", "Subagents working at once."]),
    f("subagent", "max_per_call", Kind::Int,
        ["Tareas por llamada", "Tasks per call"], ["Tareas en una sola llamada.", "Tasks in one call."]),
    f("subagent", "max_per_hour", Kind::Int,
        ["Por hora", "Per hour"], ["Subagentes que una conversación lanza en una hora.", "Subagents one conversation launches in an hour."]),
    f("subagent", "max_steps", Kind::Int,
        ["Pasos", "Steps"], ["Pasos de cada subagente.", "Steps of each subagent."]),
    f("subagent", "max_seconds", Kind::Int,
        ["Tiempo", "Time"], ["Lo más que dura cada subagente.", "The longest each subagent lasts."]).unit("seconds"),
    f("subagent", "max_cost_micro_usd", Kind::Int,
        ["Gasto", "Spend"], ["Lo más que gasta cada subagente.", "The most each subagent spends."]).unit("micro_usd"),
    f("session", "continuous", Kind::Bool,
        ["Conversación continua", "Continuous conversation"],
        ["clio reabre la última conversación en vez de empezar una nueva.",
         "clio reopens the last conversation instead of starting a new one."]),
    f("session", "context_cap_ratio", Kind::Float,
        ["Tope de contexto", "Context cap"],
        ["Fracción de la ventana del modelo (0,5 es la mitad). Por encima, la conversación se compacta entre turnos, como /compact N.",
         "Fraction of the model's window (0.5 is half). Over it, the conversation is compacted between turns, as /compact N."]).unit("ratio"),
    f("memory", "session_summary", Kind::Bool,
        ["Resumen de la sesión", "Session summary"],
        ["Al compactar y al cerrar una sesión de al menos cuatro mensajes, el modelo escribe su resumen en la memoria.",
         "On compacting and on closing a session of at least four messages, the model writes its summary to the memory."]),
    f("skills", "shared", Kind::Bool,
        ["Skills compartidas", "Shared skills"],
        ["El chat mira ~/.agents/skills al abrirse.", "The chat looks at ~/.agents/skills when it opens."]),
    f("ui", "language", Kind::Choice(LANGS),
        ["Idioma", "Language"],
        ["El de la página y el de la primera conversación. Vacío: el del sistema.",
         "The page's, and the first conversation's. Empty: the system's."]).opt(),
    f("ui", "chat_mouse", Kind::Bool,
        ["Ratón en el chat", "Mouse in the chat"],
        ["El chat toma los clics, la rueda y el trackpad (Option en Mac, o Shift, y arrastrar selecciona texto); apagado, la terminal selecciona y copia texto.",
         "The chat takes clicks, the wheel and the trackpad (Option on a Mac, or Shift, and drag selects text); off, the terminal selects and copies text."]),
    f("web", "port", Kind::Int,
        ["Puerto", "Port"],
        ["El de esta página en 127.0.0.1. Vale desde el próximo clio web; una página instalada recuerda el viejo.",
         "This page's on 127.0.0.1. It applies from the next clio web; an installed page remembers the old one."]),
    f("web", "tailnet", Kind::Bool,
        ["En tu tailnet", "On your tailnet"],
        ["Con Tailscale en esta máquina, la página también se sirve en tu tailnet (https://<máquina>.<tailnet>.ts.net:8443, nunca Funnel). Apágalo en una tailnet compartida. Vale desde el próximo clio web.",
         "With Tailscale on this machine, the page is also served on your tailnet (https://<machine>.<tailnet>.ts.net:8443, never Funnel). Turn it off on a shared tailnet. It applies from the next clio web."]),
    f("workspace", "max_files", Kind::Int,
        ["Archivos", "Files"], ["En modo copia, los archivos que puede tener la copia.", "In copy mode, the files the copy may hold."]),
    f("workspace", "max_bytes", Kind::Int,
        ["Tamaño", "Size"], ["En modo copia, lo que puede pesar la copia.", "In copy mode, how big the copy may be."]).unit("bytes"),
];

/// The largest whole number a page's script holds exactly.
const JS_SAFE: u64 = (1 << 53) - 1;

/// The field's value in a config as JSON (`mode` is top-level). Missing is `null`.
fn get(v: &Value, f: &Field) -> Value {
    let v = if f.section == "mode" {
        v.get("mode")
    } else {
        v.get(f.section).and_then(|s| s.get(f.name))
    };
    v.cloned().unwrap_or(Value::Null)
}

/// The same value, numbers compared as numbers (an `1` sent for a `1.0`).
fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// `v` with the field set to `x`, through `Config::checked`: what `load` would make of it.
fn through_load(mut v: Value, f: &Field, x: Value) -> Option<Value> {
    if f.section == "mode" {
        v["mode"] = x;
    } else {
        v[f.section][f.name] = x;
    }
    let cfg: Config = serde_json::from_value(v).ok()?;
    let cfg = cfg.checked(Path::new("config.json"), None).ok()?;
    Some(get(&serde_json::to_value(cfg).ok()?, f))
}

/// A number field's range as `load` holds it, found by asking `load` (so it is never written
/// twice): what it makes of the smallest and of the largest number the field's type takes.
fn range(f: &Field) -> Option<(Value, Value)> {
    let base = serde_json::to_value(Config::default_with(Vec::new())).ok()?;
    let (lo, hi) = match f.kind {
        Kind::Int => {
            let lo = through_load(base.clone(), f, json!(0))?;
            let hi = [u64::MAX, u32::MAX.into(), u16::MAX.into(), u8::MAX.into()]
                .into_iter()
                .find_map(|n| through_load(base.clone(), f, json!(n)))?;
            let hi = hi.as_u64()?.min(f.cap.unwrap_or(u64::MAX)).min(JS_SAFE);
            (lo, json!(hi))
        }
        Kind::Float => (
            through_load(base.clone(), f, json!(-1e300))?,
            through_load(base, f, json!(1e300))?,
        ),
        _ => return None,
    };
    Some((lo, hi))
}

/// The page's view of a connector: whether it can be switched to, and its models.
fn connectors(dirs: &Dirs, now: &Config) -> Value {
    CONNECTORS
        .iter()
        .map(|c| {
            let (models, catalog) = tui::models(dirs, None, c).unwrap_or_default();
            json!({
                "provider": c.provider,
                "name": c.name,
                "blocked": tui::connector_ready(dirs, c).err(),
                "models": models,
                // The model switching to it picks, as `/connector` does.
                "chosen": now.model.last.get(c.provider).map_or(c.default_model, String::as_str),
                "catalog": catalog,
            })
        })
        .collect()
}

/// `GET /api/config`: every field with its value, factory value, range and words, and the
/// connectors. `model.command` says only whether it is set: it may hold a key.
pub(crate) fn get_config(dirs: &Dirs) -> Value {
    let cfg = Config::load(dirs);
    let now = cfg.as_ref().ok().and_then(|c| serde_json::to_value(c).ok());
    let factory = serde_json::to_value(Config::default_with(Vec::new())).unwrap_or(Value::Null);
    let sections: Vec<Value> = SECTIONS
        .iter()
        .map(|s| {
            let fields: Vec<Value> = FIELDS
                .iter()
                .filter(|f| f.section == *s)
                .map(|f| {
                    let value = now.as_ref().map(|v| get(v, f));
                    let mut o = json!({
                        "name": f.name,
                        "kind": f.kind.name(),
                        "optional": f.optional,
                        "sensitive": f.sensitive,
                        "unit": f.unit,
                        "default": get(&factory, f),
                        "value": value,
                        "label": {"es": f.label[0], "en": f.label[1]},
                        "help": {"es": f.help[0], "en": f.help[1]},
                    });
                    if let Kind::Choice(c) | Kind::Multi(c) = f.kind {
                        o["choices"] = json!(c);
                    }
                    if let Some((lo, hi)) = range(f) {
                        o["min"] = lo;
                        o["max"] = hi;
                    }
                    if f.kind == Kind::Command {
                        o["value"] = Value::Null;
                        o["set"] = json!(
                            value.is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty()))
                        );
                    }
                    o
                })
                .collect();
            json!({ "id": s, "fields": fields })
        })
        .collect();
    json!({
        "error": cfg.as_ref().err(),
        "sections": sections,
        "connectors": cfg.as_ref().map_or(json!([]), |c| connectors(dirs, c)),
    })
}

/// Why a change was not written: 422 (it is not a value Clio takes; `field` names it) or 409
/// (a sensitive field without `"confirm": true`; `confirm` lists them).
#[derive(Debug)]
pub(crate) struct Refused {
    pub status: u16,
    pub body: Value,
}

fn bad(field: Option<String>, why: String) -> Refused {
    Refused {
        status: 422,
        body: json!({ "error": why, "field": field }),
    }
}

/// Whether `x` is a value of the field's kind (its range is `load`'s to say).
fn fits(f: &Field, x: &Value) -> bool {
    if x.is_null() {
        return f.optional;
    }
    match f.kind {
        Kind::Bool => x.is_boolean(),
        Kind::Int => x.is_u64(),
        Kind::Float => x.is_number(),
        Kind::Text | Kind::Provider | Kind::Model => x.is_string(),
        Kind::Choice(c) => x.as_str().is_some_and(|s| c.contains(&s)),
        Kind::Multi(c) => x
            .as_array()
            .is_some_and(|a| a.iter().all(|i| i.as_str().is_some_and(|s| c.contains(&s)))),
        Kind::Command => x.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
    }
}

/// Each field asked for, with its new value.
type Changes = Vec<(&'static Field, Value)>;

/// The changes asked, each field once, as the page's schema knows them.
fn read_changes(body: &Value) -> Result<(Changes, bool), Refused> {
    let o = body.as_object().ok_or_else(|| {
        bad(
            None,
            tr!(
                "el cuerpo no es un objeto JSON",
                "the body is not a JSON object"
            ),
        )
    })?;
    let mut confirm = false;
    let mut out = Vec::new();
    for (s, fields) in o {
        if s == "confirm" {
            confirm = fields.as_bool().ok_or_else(|| {
                bad(
                    Some("confirm".into()),
                    tr!("confirm es true o false", "confirm is true or false"),
                )
            })?;
            continue;
        }
        if !SECTIONS.contains(&s.as_str()) {
            return Err(bad(
                Some(s.clone()),
                tr!("no hay una sección «{s}»", "there is no section \"{s}\""),
            ));
        }
        let fields = fields.as_object().ok_or_else(|| {
            bad(
                Some(s.clone()),
                tr!(
                    "{s}: se esperaba {{campo: valor}}",
                    "{s}: {{field: value}} expected"
                ),
            )
        })?;
        for (name, x) in fields {
            let f = FIELDS
                .iter()
                .find(|f| f.section == s && f.name == name)
                .ok_or_else(|| {
                    bad(
                        Some(format!("{s}.{name}")),
                        tr!(
                            "{s} no tiene un ajuste «{name}»",
                            "{s} has no setting \"{name}\""
                        ),
                    )
                })?;
            if !fits(f, x) {
                return Err(bad(
                    Some(f.id()),
                    tr!(
                        "{}: {} no es un valor de este ajuste",
                        "{}: {} is not a value of this setting",
                        f.id(),
                        x
                    ),
                ));
            }
            out.push((f, x.clone()));
        }
    }
    if out.is_empty() {
        return Err(bad(None, tr!("nada que cambiar", "nothing to change")));
    }
    Ok((out, confirm))
}

/// The connector and model to save, when the change touches them: the same checks as
/// `/connector` (its key, its bridge) and `/model` (a model on the connector's list).
fn pick_model(
    dirs: &Dirs,
    now: &Config,
    changes: &[(&Field, Value)],
) -> Result<Option<(&'static str, String)>, Refused> {
    let asked = |name: &str| {
        changes
            .iter()
            .find(|(f, _)| f.section == "model" && f.name == name)
            .and_then(|(_, x)| x.as_str())
    };
    let (provider, model) = (asked("provider"), asked("model"));
    if provider.is_none() && model.is_none() {
        return Ok(None);
    }
    let p = provider.unwrap_or(&now.model.provider);
    let c = by_provider(p).ok_or_else(|| {
        bad(
            Some("model.provider".into()),
            tr!("«{p}» no es un conector", "\"{p}\" is not a connector"),
        )
    })?;
    let switched = c.provider != now.model.provider;
    if switched {
        tui::connector_ready(dirs, c).map_err(|e| bad(Some("model.provider".into()), e))?;
    }
    let model = match model {
        Some(m) => {
            let (known, _) =
                tui::models(dirs, None, c).map_err(|e| bad(Some("model.model".into()), e))?;
            if !known.iter().any(|k| k == m) {
                return Err(bad(
                    Some("model.model".into()),
                    tr!(
                        "{} no tiene el modelo «{}»; tiene: {}",
                        "{} has no model \"{}\"; it has: {}",
                        c.name,
                        m,
                        known.join(", ")
                    ),
                ));
            }
            m.to_owned()
        }
        None if switched => now
            .model
            .last
            .get(c.provider)
            .cloned()
            .unwrap_or_else(|| c.default_model.to_owned()),
        None => now.model.model.clone(),
    };
    Ok(Some((c.provider, model)))
}

/// The changes put into the file's JSON: `null` takes an optional field out, and the model goes
/// in as `/connector` and `/model` put it (remembered for its connector).
fn apply(
    root: &mut Map<String, Value>,
    changes: &[(&Field, Value)],
    model: Option<&(&str, String)>,
) {
    for (f, x) in changes {
        if f.section == "mode" {
            root.insert("mode".into(), x.clone());
            continue;
        }
        if f.section == "model" && matches!(f.name, "provider" | "model") {
            continue;
        }
        let s = root
            .entry(f.section)
            .or_insert_with(|| Value::Object(Map::new()));
        if !s.is_object() {
            *s = Value::Object(Map::new());
        }
        if let Some(s) = s.as_object_mut() {
            if x.is_null() {
                s.remove(f.name);
            } else {
                s.insert(f.name.into(), x.clone());
            }
        }
    }
    if let Some((provider, model)) = model
        && let Some(m) = root.get_mut("model").and_then(Value::as_object_mut)
    {
        connect::set_model(m, provider, model);
    }
}

/// `PATCH /api/config {section: {field: value}, "confirm": bool}`: written only when `load` takes
/// every value as sent. Nothing is written on a refusal.
pub(crate) fn patch_config(dirs: &Dirs, body: &Value) -> Result<Value, Refused> {
    let (changes, confirm) = read_changes(body)?;
    for (f, x) in &changes {
        if let (Some(cap), Some(n)) = (f.cap, x.as_u64())
            && n > cap
        {
            return Err(Refused {
                status: 422,
                body: json!({
                    "error": tr!("{}: como mucho {cap} desde la página", "{}: at most {cap} from the page", f.id()),
                    "field": f.id(),
                    "min": 0,
                    "max": cap,
                }),
            });
        }
    }
    let now = Config::load(dirs).map_err(|e| bad(None, e))?;
    let model = pick_model(dirs, &now, &changes)?;
    // The change on a copy of the file, through `load`'s own checks.
    let path = dirs.config_file();
    let mut copy: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| {
            bad(
                None,
                tr!("{}: no se puede leer", "{}: cannot be read", path.display()),
            )
        })?;
    let root = copy.as_object_mut().ok_or_else(|| {
        bad(
            None,
            tr!(
                "{}: no es un objeto JSON",
                "{}: not a JSON object",
                path.display()
            ),
        )
    })?;
    apply(root, &changes, model.as_ref());
    let sent = copy.clone();
    let cfg: Config =
        serde_json::from_value(copy).map_err(|e| bad(None, format!("{}: {e}", path.display())))?;
    let after = cfg
        .checked(&path, None)
        .and_then(|c| serde_json::to_value(c).map_err(|e| e.to_string()))
        .map_err(|e| bad(None, e))?;
    for (f, _) in &changes {
        let (want, got) = (get(&sent, f), get(&after, f));
        if !same(&want, &got) {
            let mut body = json!({
                "error": tr!(
                    "{}: {} no se acepta: Clio lo dejaría en {}",
                    "{}: {} is not taken: Clio would make it {}",
                    f.id(), want, got
                ),
                "field": f.id(),
            });
            if let Some((lo, hi)) = range(f) {
                body["error"] = json!(tr!(
                    "{}: va de {} a {}",
                    "{}: it goes from {} to {}",
                    f.id(),
                    lo,
                    hi
                ));
                body["min"] = lo;
                body["max"] = hi;
            }
            return Err(Refused { status: 422, body });
        }
    }
    // What changes what Clio may do without asking needs the person's word for it.
    let before = serde_json::to_value(&now).unwrap_or(Value::Null);
    let unconfirmed: Vec<String> = changes
        .iter()
        .filter(|(f, _)| f.sensitive && !same(&get(&before, f), &get(&after, f)))
        .map(|(f, _)| f.id())
        .collect();
    if !unconfirmed.is_empty() && !confirm {
        return Err(Refused {
            status: 409,
            body: json!({
                "error": tr!(
                    "esto cambia lo que Clio puede hacer sin preguntar: confírmalo ({})",
                    "this changes what Clio may do without asking: confirm it ({})",
                    unconfirmed.join(", ")
                ),
                "confirm": unconfirmed,
            }),
        });
    }
    connect::edit_config(dirs, |root| {
        apply(root, &changes, model.as_ref());
        Ok(())
    })
    .map_err(|e| Refused {
        status: 500,
        body: json!({ "error": e }),
    })?;
    Ok(get_config(dirs))
}
