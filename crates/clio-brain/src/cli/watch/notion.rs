//! The person's new tasks in Notion: the pages of the bases they chose whose property of people
//! names them. Read through the server they installed from Clio's catalog, in a copy of its own.

use std::time::Duration;

use clio_toolhost::mcp::{self as m, McpPort};
use serde_json::{Value, json};

use super::super::home::Dirs;
use super::super::mcp_servers::{self, Port};
use super::super::tui::sanitize;
use super::super::{Res, now_ms, services, vault};
use super::{Fail, Item, MIN_MS, Place, State, change, state};
use crate::tr;

pub(super) const SOURCE: &str = "notion";
const PACKAGE: &str = "@notionhq/notion-mcp-server";
/// How long one question may take, the start of the server too.
const LIMIT: Duration = Duration::from_secs(30);
/// Between two questions: Notion takes about three a second from one connection.
const PAUSE: Duration = Duration::from_millis(350);
/// shortcut: 40 pages of 50 (2,000 tasks of theirs in one look); read by windows of
/// `last_edited_time` when a base has more.
const PAGES: usize = 40;
/// How far before the last look the next one reads: Notion rounds its times to the minute.
const OVERLAP_MS: i64 = 5 * MIN_MS;
/// The longest name kept of a base, a property or a person.
const NAME: usize = 80;

/// Asks a tool of the server and gives its answer, already told from an error of Notion's.
type Ask<'a> = dyn FnMut(&str, &Value) -> Result<Value, Fail> + 'a;

/// Whether connection `n` is the one this reads through: Notion's package of Clio's catalog, under
/// whatever name it was installed.
pub(super) fn reads(d: &Dirs, n: &str) -> bool {
    mcp_servers::installed_package(d, n).is_some_and(|e| e.package == PACKAGE)
}

/// A copy of connection `name` for code alone: no conversation asks it anything, and it is asked
/// only what is in this file.
pub(super) fn open(
    d: &Dirs,
    name: &str,
) -> Result<impl FnMut(&str, &Value) -> Result<Value, Fail> + use<>, Fail> {
    open_in(&Port::new(d.clone(), None)?, name)
}

fn open_in(
    port: &Port,
    name: &str,
) -> Result<impl FnMut(&str, &Value) -> Result<Value, Fail> + use<>, Fail> {
    let mut server = m::Server::start(port.start(name)?, LIMIT)?;
    Ok(move |tool: &str, args: &Value| {
        std::thread::sleep(PAUSE);
        match server.call(tool, args, LIMIT) {
            Ok((text, _)) => answer(&text),
            Err(e) => Err(e.to_string().into()),
        }
    })
}

/// Notion's errors come as any other answer, not marked as one: only what says it is a list or a
/// user counts.
fn answer(text: &str) -> Result<Value, Fail> {
    let v: Value = serde_json::from_str(text).unwrap_or_default();
    if matches!(v["object"].as_str(), Some("list" | "user")) {
        return Ok(v);
    }
    let after = &v["additional_data"]["retry_after"];
    let seconds = after
        .as_i64()
        .or_else(|| after.as_str()?.trim().parse().ok())
        .unwrap_or(0);
    Err(Fail {
        why: format!(
            "Notion answered {} {}: {}",
            v["status"], v["code"], v["message"]
        ),
        status: v["status"].as_u64().unwrap_or(0),
        wait_ms: seconds.clamp(0, 24 * 3600) * 1000,
    })
}

/// What `each` makes of every result of `tool`, page by page.
fn all<T>(
    ask: &mut Ask<'_>,
    tool: &str,
    mut args: Value,
    each: &dyn Fn(&Value) -> Option<T>,
) -> Result<Vec<T>, Fail> {
    let mut out = vec![];
    for _ in 0..PAGES {
        let v = ask(tool, &args)?;
        out.extend(
            v["results"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(each),
        );
        match v["next_cursor"].as_str() {
            Some(next) => args["start_cursor"] = next.into(),
            None => break,
        }
    }
    Ok(out)
}

/// A rich text's words.
fn plain(rich: &Value) -> String {
    rich.as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["plain_text"].as_str())
        .collect()
}

/// `person`'s tasks in `p` changed since its last look; all of them when none read it yet.
pub(super) fn found(ask: &mut Ask<'_>, person: &str, p: &Place) -> Result<Vec<Item>, Fail> {
    let mut filter = vec![json!({"property": p.prop, "people": {"contains": person}})];
    if p.since_ms > 0 {
        // Assumed: to assign a task moves its `last_edited_time` (Notion does not say so).
        let from = super::super::stamp(p.since_ms - OVERLAP_MS);
        let (day, time) = (&from[..8], &from[9..]);
        filter.push(json!({
            "timestamp": "last_edited_time",
            "last_edited_time": {"on_or_after": format!(
                "{}-{}-{}T{}:{}:{}Z",
                &day[..4], &day[4..6], &day[6..], &time[..2], &time[2..4], &time[4..]
            )},
        }));
    }
    let args = json!({"data_source_id": p.id, "filter": {"and": filter}, "page_size": 50});
    all(ask, "API-query-data-source", args, &|t| {
        let title = (t["properties"].as_object()?.values()).find(|p| p["type"] == "title");
        Some(Item {
            id: t["id"].as_str()?.to_owned(),
            title: title.map(|p| plain(&p["title"])).unwrap_or_default(),
            by: t["last_edited_by"]["id"].as_str().unwrap_or("").to_owned(),
        })
    })
}

// ---- what the person is told -------------------------------------------------------------------

/// `t`, one line of at most `max` characters, with no quotes that could close the notice's own.
fn cut(t: &str, max: usize) -> String {
    let t: String = t.chars().filter(|c| !"«»“”".contains(*c)).collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max {
        return t;
    }
    let kept: String = t.chars().take(max - 1).collect();
    format!("{}…", kept.trim_end())
}

/// The notice of new tasks, from their titles as `Clean` left them.
pub(super) fn news(titles: &[String]) -> String {
    let n = titles.len();
    let named: Vec<String> = (titles.iter())
        .map(|t| cut(t, if n == 1 { 80 } else { 28 }))
        .filter(|t| !t.is_empty())
        .take(2)
        .collect();
    let rest = n - named.len();
    match named.as_slice() {
        [a] if n == 1 => tr!(
            "Tienes una tarea nueva en Notion: «{a}»",
            "You have a new task in Notion: “{a}”"
        ),
        [] if n == 1 => tr!(
            "Tienes una tarea nueva en Notion, sin título",
            "You have a new task in Notion, untitled"
        ),
        [a, b] if rest == 0 => tr!(
            "Tienes 2 tareas nuevas en Notion: «{a}» y «{b}»",
            "You have 2 new tasks in Notion: “{a}” and “{b}”"
        ),
        [a, b] => tr!(
            "Tienes {n} tareas nuevas en Notion: «{a}», «{b}» y {rest} más",
            "You have {n} new tasks in Notion: “{a}”, “{b}” and {rest} more"
        ),
        [a] => tr!(
            "Tienes {n} tareas nuevas en Notion: «{a}» y {rest} más",
            "You have {n} new tasks in Notion: “{a}” and {rest} more"
        ),
        _ => tr!(
            "Tienes {n} tareas nuevas en Notion",
            "You have {n} new tasks in Notion"
        ),
    }
}

/// The one notice of a day with no way to read them.
pub(super) fn unread() -> String {
    tr!(
        "Hace más de un día que no puedo ver tus tareas de Notion. Míralo en Herramientas, Conexiones.",
        "For over a day I have not been able to see your Notion tasks. Look in Tools, Connections."
    )
}

// ---- the page's switch -------------------------------------------------------------------------

/// What the page shows of connection `n`'s watch; null for one that has none.
pub(crate) fn view(d: &Dirs, n: &str) -> Value {
    if !reads(d, n) {
        return Value::Null;
    }
    let s = state(d, SOURCE).unwrap_or_default();
    let places: Vec<Value> = (s.places.iter())
        .map(|p| json!({"id": p.id, "prop": p.prop, "name": p.name, "yours": p.seen.len()}))
        .collect();
    json!({
        "on": s.on && s.server == n,
        "person": s.person,
        "places": places,
        "failing_ms": s.failing_ms,
    })
}

/// Opens connection `n` for the page: what is missing for it is said in the person's words, and
/// anything else goes to its log.
fn for_page<T>(
    d: &Dirs,
    n: &str,
    work: impl FnOnce(&mut Ask<'_>) -> Result<Res<T>, Fail>,
) -> Res<T> {
    if vault::open_now(d).is_err() {
        return Err(tr!(
            "El baúl está cerrado. Ábrelo en Ajustes, Llaves, e inténtalo de nuevo.",
            "The vault is locked. Open it in Settings, Keys, and try again."
        ));
    }
    match open(d, n).and_then(|mut ask| work(&mut ask)) {
        Ok(done) => {
            // An older failure is no longer what its card shows.
            m::log_event(&mcp_servers::root(d), n, "watch", "ok", "");
            done
        }
        Err(e) => {
            m::log_event(&mcp_servers::root(d), n, "watch", "failed", &e.why);
            Err(tr!(
                "No pude leer Notion. Espera unos minutos e inténtalo de nuevo.",
                "I could not read Notion. Wait a few minutes and try again."
            ))
        }
    }
}

/// What the page's dialog offers, as JSON: everyone in their Notion, and every property of people
/// of every base that Clio can see there.
pub(crate) fn options(d: &Dirs, n: &str) -> Res<String> {
    for_page(d, n, choices).map(|v| v.to_string())
}

fn choices(ask: &mut Ask<'_>) -> Result<Res<Value>, Fail> {
    let name = |s: &str| cut(&sanitize::line(&clio_toolhost::sanitize(s)), NAME);
    let people = all(ask, "API-get-users", json!({"page_size": 100}), &|u| {
        (u["type"] == "person").then(|| {
            Some(json!({"id": u["id"].as_str()?, "name": name(u["name"].as_str().unwrap_or("?"))}))
        })?
    });
    let mut people = match people {
        // The connection was made without leave to read who is in it.
        Err(e) if e.status == 403 => {
            return Ok(Err(tr!(
                "Notion no le deja ver a Clio quiénes están en tu espacio. En Notion, abre la conexión que hiciste para Clio (notion.so/profile/integrations), busca sus capacidades («Capabilities») y, en la de usuarios, elige «User information without email addresses». Guarda y vuelve aquí.",
                "Notion does not let Clio see who is in your workspace. In Notion, open the connection you made for Clio (notion.so/profile/integrations), find its “Capabilities” and, for users, choose “User information without email addresses”. Save, and come back here."
            )));
        }
        p => p?,
    };
    let bases = all(
        ask,
        "API-post-search",
        json!({"filter": {"property": "object", "value": "data_source"}, "page_size": 25}),
        &|b| {
            Some((
                b["id"].as_str()?.to_owned(),
                name(&plain(&b["title"])),
                b["properties"].clone(),
            ))
        },
    )?;
    let mut places = vec![];
    for (id, base, props) in &bases {
        for (key, p) in props.as_object().into_iter().flatten() {
            if p["type"] == "people" {
                let base = if base.is_empty() { "?" } else { base };
                places.push(
                    json!({"id": id, "prop": p["id"], "name": format!("{base} · {}", name(key))}),
                );
            }
        }
    }
    if places.is_empty() {
        return Ok(Err(if bases.is_empty() {
            tr!(
                "Clio no ve todavía ninguna base en tu Notion. Abre allí la base donde te asignan tareas y, en su menú «···», entra a las conexiones y añade la de Clio. Luego vuelve aquí.",
                "Clio cannot see any database in your Notion yet. Open there the one where you are assigned tasks and, in its “···” menu, go to its connections and add Clio's. Then come back here."
            )
        } else {
            tr!(
                "Ninguna de las bases que Clio ve en tu Notion tiene una propiedad de tipo «Persona», y sin ella no sabe qué tareas son tuyas. Añádela a tu base, o conecta con Clio la base donde te asignan tareas.",
                "None of the databases Clio sees in your Notion has a property of type “Person”, and without one she cannot know which tasks are yours. Add it to your database, or connect to Clio the one where you are assigned tasks."
            )
        }));
    }
    let by_name = |v: &Value| v["name"].as_str().unwrap_or("").to_lowercase();
    people.sort_by_key(by_name);
    places.sort_by_key(by_name);
    Ok(Ok(json!({"people": people, "places": places})))
}

/// The person chose who they are (`person`) and where they are assigned tasks (`places`): what is
/// theirs now is taken as seen, and from then on what is new is told.
pub(crate) fn turn_on(d: &Dirs, n: &str, person: &str, places: &[Value]) -> Res<String> {
    let id_ok = |s: &str| {
        (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
    };
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_owned();
    let mut places: Vec<Place> = (places.iter())
        .map(|p| Place {
            id: s(p, "id"),
            prop: s(p, "prop"),
            name: sanitize::line(&s(p, "name")),
            ..Place::default()
        })
        .collect();
    let read = |p: &Place| {
        id_ok(&p.id) && (1..=200).contains(&p.prop.len()) && p.name.chars().count() <= 2 * NAME + 3
    };
    if !id_ok(person) || places.is_empty() || places.len() > 100 || !places.iter().all(read) {
        return Err(tr!(
            "Elige quién eres y al menos un lugar.",
            "Choose who you are and at least one place."
        ));
    }
    if services::timer_kept_off(d) {
        return Err(tr!(
            "El temporizador está apagado, y sin él no puedo mirar. Enciéndelo en Herramientas, Por su cuenta.",
            "The timer is off, and I cannot look without it. Turn it on in Tools, On her own."
        ));
    }
    let now = now_ms();
    let me = for_page(d, n, |ask| Ok(Ok(begin(ask, person, &mut places, now)?)))?;
    change(d, SOURCE, |k| {
        *k = State {
            on: true,
            server: n.to_owned(),
            person: person.to_owned(),
            own: vec![person.to_owned(), me],
            places,
            next_ms: now + 5 * MIN_MS,
            ..State::default()
        }
    })?;
    Ok(tr!("encendido", "on"))
}

/// Takes as seen all of `person`'s tasks in `places` as they are at `now`; who Clio is there.
fn begin(ask: &mut Ask<'_>, person: &str, places: &mut [Place], now: i64) -> Result<String, Fail> {
    let me = ask("API-get-self", &json!({}))?;
    for p in places {
        p.seen = (found(ask, person, p)?.into_iter()).map(|i| i.id).collect();
        p.since_ms = now;
    }
    Ok(me["id"].as_str().unwrap_or("").to_owned())
}

pub(crate) fn turn_off(d: &Dirs) -> Res<String> {
    change(d, SOURCE, |k| k.on = false)?;
    Ok(tr!("apagado", "off"))
}

#[cfg(test)]
mod tests;
