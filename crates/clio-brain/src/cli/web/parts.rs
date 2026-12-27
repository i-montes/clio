//! The page's Piezas: the MCP servers, the skills, the services, the wakes, the round and away,
//! each with what the person may do with it. Every action calls the function the command line
//! calls once the person said yes there; the page asks its own yes first (a removal, the tools
//! to confirm, a skill to add), never a terminal.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use clio_toolhost::catalog::Entry;
use clio_toolhost::mcp::{self as m, Manifest, Mode, remote};
use clio_toolhost::pending::{Pending, request_server_secret, request_token};
use clio_vault::SecretValue;
use serde_json::{Value, json};

use super::super::home::Dirs;
use super::super::skills::{self, Kind};
use super::super::tui::ask::Part;
use super::super::tui::sanitize;
use super::super::{
    Res, away, connect, mcp_client_file, mcp_login, mcp_servers, now_ms, pending, round, services,
    suggestions, tasks, vault, wakes, watch::notion,
};
use super::chat;

/// What runs on a worker while the page asks how it goes: a sign-in, a round, a service's run.
#[derive(Default)]
pub(crate) struct Live {
    login: Arc<Mutex<Option<Login>>>,
    /// By `round` or `service:<name>`: `None` while it runs, then what it said or why it failed.
    jobs: Arc<Mutex<HashMap<String, Job>>>,
}

/// A job: `None` while it runs.
type Job = Option<Result<String, String>>;

impl Live {
    /// `work` on a worker under `key`, unless one runs there already.
    fn start(&self, key: &str, work: impl FnOnce() -> Res<String> + Send + 'static) -> bool {
        {
            let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
            if jobs.get(key).is_some_and(Option::is_none) {
                return false;
            }
            jobs.insert(key.to_owned(), None);
        }
        let (jobs, key) = (Arc::clone(&self.jobs), key.to_owned());
        std::thread::spawn(move || {
            let done = work()
                .map(|s| sanitize::multiline(&s))
                .map_err(|e| sanitize::multiline(&e));
            jobs.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key, Some(done));
        });
        true
    }

    /// `{running, said, error}` of the job under `key`.
    fn job(&self, key: &str) -> Value {
        let jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        let j = jobs.get(key);
        json!({
            "running": j.is_some_and(Option::is_none),
            "said": j.and_then(|j| j.as_ref()?.as_ref().ok()),
            "error": j.and_then(|j| j.as_ref()?.as_ref().err()),
        })
    }
}

/// A sign-in the page started: its server, the address to open, and how it ended.
#[derive(Default)]
struct Login {
    /// Which one it is: its worker writes in no other.
    id: Arc<()>,
    name: String,
    note: Option<String>,
    url: Option<String>,
    /// Where the address the person pastes goes, once (`None`: Clio listens, or it went already).
    address: Option<Sender<Option<SecretValue>>>,
    /// Gives it up; none where Clio listens for the browser, which ends by itself.
    leave: Option<Sender<Option<SecretValue>>>,
    /// Closed when its worker ends.
    over: Option<Receiver<()>>,
    /// What it said, or its failure's kind and words (`mcp_login::from_page`).
    done: Option<Result<String, (String, String)>>,
}

/// An answer: its status and JSON.
pub(crate) type Out = (u16, Value);

fn said(r: Res<String>) -> Out {
    match r {
        Ok(s) => (200, json!({ "said": sanitize::multiline(&s) })),
        Err(e) => (422, json!({ "error": sanitize::multiline(&e) })),
    }
}

fn bad(why: &str) -> Out {
    (400, json!({ "error": why }))
}

fn not_found() -> Out {
    (
        404,
        json!({ "error": crate::cli::words::pick("no existe", "not found") }),
    )
}

fn rows(r: Vec<(Part, String)>) -> Vec<Value> {
    r.into_iter()
        .map(|(p, text)| {
            let kind = match p {
                Part::Head => "head",
                Part::Label => "label",
                Part::Text => "text",
                Part::Warn => "warn",
            };
            json!({ "kind": kind, "text": sanitize::multiline(&text) })
        })
        .collect()
}

fn lines(r: Res<Vec<String>>) -> Value {
    match r {
        Ok(l) => json!(l.iter().map(|l| sanitize::line(l)).collect::<Vec<_>>()),
        Err(e) => json!([sanitize::line(&e)]),
    }
}

/// A part's name as Clio's stores take it (Pi's rules): nothing else reaches a function.
fn name_ok(n: &str) -> bool {
    clio_toolhost::skills::valid_name(n)
}

/// `/api/parts/...`: `None` when nothing here answers it.
pub(crate) fn route(live: &Live, d: &Dirs, method: &str, path: &str, body: &Value) -> Option<Out> {
    let rest = path.strip_prefix("/api/parts/")?;
    let w: Vec<&str> = rest.split('/').collect();
    let get = method == "GET";
    let post = method == "POST";
    Some(match (w.as_slice(), get, post) {
        (["mcp"], true, _) => (200, mcp_list(d)),
        (["mcp", "add"], _, true) => mcp_add(d, body),
        (["mcp", n], true, _) if name_ok(n) => mcp_show(d, n),
        (["mcp", n, "login"], true, _) if name_ok(n) => (200, login_state(live, n)),
        (["mcp", n, "watch"], true, _) if name_ok(n) => (200, live.job(&format!("watch:{n}"))),
        (["mcp", n, verb], _, true) if name_ok(n) => mcp_act(live, d, n, verb, body),
        (["skills"], true, _) => (200, skills_list(d)),
        (["skills", "show"], _, true) => skills_show(d, body),
        (["skills", "add"], _, true) => skills_add(d, body),
        (["skills", n, verb], _, true) if name_ok(n) => {
            kind_act(&skills::root(d), Kind::Skill, n, verb)
        }
        (["services"], true, _) => (200, services_list(live, d)),
        (["services", "timer"], _, true) => match body["on"].as_bool() {
            Some(on) => match services::timer_set(d, on) {
                Ok(l) => (200, json!({ "said": l.join("\n") })),
                Err(e) => said(Err(e)),
            },
            None => bad(crate::cli::words::pick(
                "on: true o false",
                "on: true or false",
            )),
        },
        (["services", n], true, _) if name_ok(n) => (
            200,
            json!({
                "lines": lines(services::show_lines(d, n)),
                "logs": lines(services::logs_lines(d, n)),
            }),
        ),
        (["services", n, "run"], _, true) if name_ok(n) => service_run(live, d, n),
        (["services", n, verb], _, true) if name_ok(n) => {
            kind_act(&services::root(d), Kind::Service, n, verb)
        }
        (["wakes"], true, _) => (200, wakes_list(d)),
        (["wakes", id, "cancel"], _, true) => said(wakes::cancel(d, id)),
        (["round", "now"], _, true) => round_now(live, d),
        (["round"], true, _) => (200, live.job("round")),
        (["away"], true, _) => (
            200,
            json!({ "off": away::is_off(d), "lines": lines(Ok(away::lines(d))) }),
        ),
        (["away", "stop"], _, true) => said(away::stop(d)),
        (["away", "off"], _, true) => said(away::set_off(d, true)),
        (["away", "on"], _, true) => said(away::set_off(d, false)),
        _ => not_found(),
    })
}

// ---- MCP ---------------------------------------------------------------------------------------

/// The catalog entry installed server `mf` is, as `catalog_line` tells it: under the entry's name
/// or one it had (or a second account's, `gmail-trabajo`), from the same package or address, in
/// whatever version.
fn entry_of<'a>(all: &'a [Entry], mf: &Manifest) -> Option<&'a Entry> {
    let base = clio_toolhost::catalog::base_name(mf);
    all.iter().find(|e| {
        (e.name == base || e.was.iter().any(|w| w == base))
            && e.remote.as_ref().map_or(&e.package, |r| &r.url) == mf.identity()
    })
}

/// The first token of entry `e` the vault lacks; one that cannot answer does not say it lacks it.
fn missing<'a>(d: &Dirs, e: &'a Entry) -> Option<&'a clio_toolhost::catalog::Secret> {
    e.secrets
        .iter()
        .find(|s| matches!(vault::lets(d, &s.name, "mcp", &s.host), Ok(false)))
}

/// Whether `e` is one of Google's, which registers no client for Clio: she makes the person's own
/// with them in the chat (S-79).
fn google(e: &Entry) -> bool {
    e.remote
        .as_ref()
        .and_then(|r| r.family.as_ref())
        .is_some_and(|f| f.name == "google")
}

/// What installed server `n` (of entry `e`) waits for from the person: `sign_in`, `key`, or `chat`
/// (no sign-in can start until Clio makes their client there).
fn needs(d: &Dirs, n: &str, e: Option<&Entry>) -> Option<&'static str> {
    let off = skills::record(&mcp_servers::root(d), n).and_then(|r| r.off);
    match off.as_deref().and_then(remote::waits) {
        Some(remote::NEEDS_SIGN_IN)
            if e.is_some_and(google)
                && m::current_manifest(&mcp_servers::root(d), n)
                    .is_some_and(|mf| mcp_client_file::lacks_of(d, &mf, "google")) =>
        {
            Some("chat")
        }
        Some(remote::NEEDS_SIGN_IN) => Some("sign_in"),
        Some(_) => Some("key"),
        None => e.and_then(|e| missing(d, e)).map(|_| "key"),
    }
}

/// The proposals waiting for the person that are exactly a catalog entry (`catalog::proposed`),
/// whoever asked for them, each with the entry's name: never a look-alike, nor a second account's.
fn proposed(d: &Dirs) -> Vec<(String, Pending)> {
    let root = mcp_servers::root(d);
    pending::waiting(d)
        .into_iter()
        .filter_map(|p| {
            let e = clio_toolhost::catalog::proposed(&p, &root)?;
            (p.args["name"] == e.name.as_str()).then_some((e.name, p))
        })
        .collect()
}

fn mcp_list(d: &Dirs) -> Value {
    let root = mcp_servers::root(d);
    let entries = clio_toolhost::catalog::catalog().servers;
    // The entries installed, by their name and by the one they were installed under.
    let mut have: Vec<String> = Vec::new();
    let servers: Vec<Value> = mcp_servers::servers(d)
        .into_iter()
        .map(|l| {
            let tools: Vec<Value> = l
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": sanitize::line(&t.name),
                        "free": t.mode == Mode::Free,
                        "flagged": t.flagged,
                        "read_only": t.read_only,
                        "means": mcp_servers::mode_text(t),
                        "description": sanitize::multiline(&t.description),
                    })
                })
                .collect();
            let mf = m::current_manifest(&root, &l.name);
            let entry = mf.as_ref().and_then(|mf| entry_of(&entries, mf));
            let family = mf
                .as_ref()
                .and_then(|mf| mf.remote.as_ref()?.family.as_ref());
            let account = family.and_then(|f| f.profile.as_deref());
            if let (Some(e), None) = (entry, account) {
                have.extend([e.name.clone(), l.name.clone()]);
            }
            let title = match (entry.map(|e| mcp_servers::said(&e.title)), account) {
                (Some(t), Some(a)) => format!("{t} ({a})"),
                (Some(t), None) => t.to_owned(),
                (None, _) => l.name.clone(),
            };
            json!({
                "name": l.name,
                "title": sanitize::line(&title),
                "catalog": entry.map(|e| &e.name),
                "needs": needs(d, &l.name, entry),
                // The catalog has it in another version or words: adding it again updates it.
                "update": entry.is_some() && account.is_none()
                    && !mcp_servers::installed_package(d, &l.name)
                        .is_some_and(|e| mcp_servers::installed_as_catalog(d, &e)),
                "state": sanitize::line(&l.state),
                "on": l.on,
                "confirmed": l.confirmed,
                "remote": l.remote,
                "signs_in": l.signs_in,
                // One sign-in turns on every server with the same.
                "account": family.map(|f| [&f.name, account.unwrap_or_default()].join("/")),
                "source": sanitize::line(&l.source),
                "hosts": sanitize::line(&l.hosts),
                "description": sanitize::line(
                    entry.map_or(l.description.as_str(), |e| mcp_servers::said(&e.description)),
                ),
                "tools": tools,
                "last_error": l.last_error.as_deref().map(sanitize::line),
                "watch": notion::view(d, &l.name),
            })
        })
        .collect();
    let waiting = proposed(d);
    // Their client is there, or Clio's own: a Google server connects as any that signs in.
    let client = mcp_client_file::shared("google").is_some() || mcp_client_file::kept(d, "google");
    let catalog: Vec<Value> = entries
        .iter()
        .map(|e| {
            // Where its key or token comes from; `None`: it needs none, or signs in in the browser.
            let key = e
                .remote
                .as_ref()
                .and_then(|r| r.where_.as_ref())
                .or(e.secrets.first().map(|s| &s.where_));
            json!({
                "name": e.name,
                "title": sanitize::line(mcp_servers::said(&e.title)),
                "description": sanitize::line(mcp_servers::said(&e.description)),
                "needs": match key {
                    Some(_) => Some("key"),
                    None if google(e) && !client => Some("chat"),
                    None => e.remote.as_ref().map(|_| "sign_in"),
                },
                "where": key.map(|w| sanitize::line(mcp_servers::said(w))),
                "waiting": waiting.iter().find(|(n, _)| *n == e.name).map(|(_, p)| &p.id),
                "lines": mcp_servers::catalog_line(e, &root)
                    .iter()
                    .map(|l| sanitize::line(l.trim()))
                    .collect::<Vec<_>>(),
                "installed": have.contains(&e.name),
            })
        })
        .collect();
    json!({ "servers": servers, "catalog": catalog })
}

/// One server: `clio mcp show` and `logs`, and the tools to confirm with the digest of exactly
/// that list (the page sends it back with the person's yes).
fn mcp_show(d: &Dirs, n: &str) -> Out {
    if skills::record(&mcp_servers::root(d), n).is_none() {
        return not_found();
    }
    let confirm = mcp_servers::confirm_rows(d, n)
        .ok()
        .map(|(r, digest)| json!({ "rows": rows(r), "digest": digest }));
    (
        200,
        json!({
            "lines": lines(mcp_servers::show_lines(d, n, false)),
            "logs": lines(mcp_servers::logs_lines(d, n)),
            "confirm": confirm,
        }),
    )
}

fn mcp_act(live: &Live, d: &Dirs, n: &str, verb: &str, body: &Value) -> Out {
    match verb {
        "on" => said(mcp_servers::set_on(d, n, true)),
        "off" => said(mcp_servers::set_on(d, n, false)),
        "mode" => {
            let mode = match body["mode"].as_str() {
                Some("allow") => Mode::Free,
                Some("ask") => Mode::Ask,
                _ => {
                    return bad(crate::cli::words::pick(
                        "mode: allow o ask",
                        "mode: allow or ask",
                    ));
                }
            };
            match body["tool"].as_str() {
                Some(t) => said(mcp_servers::set_mode(d, n, t, mode)),
                None => bad(crate::cli::words::pick("tool: su nombre", "tool: its name")),
            }
        }
        "confirm" => match body["digest"].as_str() {
            Some(shown) => match mcp_servers::confirm(d, n, shown) {
                Ok(s) => said(Ok(s)),
                // The list changed since the page showed it: shown again, never confirmed.
                Err(e) => (409, json!({ "error": sanitize::multiline(&e) })),
            },
            None => bad(crate::cli::words::pick(
                "digest: la lista que se mostró",
                "digest: the list shown",
            )),
        },
        "remove" => {
            if skills::record(&mcp_servers::root(d), n).is_none() {
                return not_found();
            }
            said(mcp_servers::remove(d, n))
        }
        "logout" => said(mcp_login::logout(d, n)),
        "watch" => watch_act(live, d, n, body),
        "login" => ask_key(d, n).unwrap_or_else(|| login_start(live, d, n, body)),
        _ => not_found(),
    }
}

/// The switch of what connection `n` tells the person of (S-93). `on: false` turns it off; `on:
/// true` turns it on, with who they are and where to look when they chose it (else Clio finds it, or
/// says what there is to choose); with no `on`, what there is to choose is looked up. The last two
/// ask the connection on a worker: `GET` here says how that went.
fn watch_act(live: &Live, d: &Dirs, n: &str, body: &Value) -> Out {
    if notion::view(d, n).is_null() {
        return not_found();
    }
    if body["on"] == false {
        return said(notion::turn_off(d));
    }
    let (d, n, body, key) = (d.clone(), n.to_owned(), body.clone(), format!("watch:{n}"));
    let started = live.start(&key, move || {
        if body["on"] != true {
            return notion::options(&d, &n);
        }
        let places = body["places"].as_array().map_or(&[][..], Vec::as_slice);
        notion::turn_on(&d, &n, body["person"].as_str().map(|p| (p, places)))
    });
    if !started {
        return said(Err(crate::tr!(
            "todavía estoy en eso: espera un momento",
            "I am still at it: wait a moment"
        )));
    }
    (200, json!({ "said": crate::tr!("arrancó", "started") }))
}

/// Leaves the request for the key or token installed server `n` waits for, as its install in a
/// chat does: the page shows that item and its box. `None`: it waits for no key.
fn ask_key(d: &Dirs, n: &str) -> Option<Out> {
    let mf = m::current_manifest(&mcp_servers::root(d), n)?;
    let entry = mcp_servers::installed_package(d, n);
    if needs(d, n, entry.as_ref()) != Some("key") {
        return None;
    }
    let (state, by) = (
        pending::state(d),
        (mcp_servers::PERSON, mcp_servers::PERSON),
    );
    let asked = match (remote::credential(&mf), &entry) {
        (Some(c), _) => {
            let at = entry
                .as_ref()
                .and_then(|e| e.remote.as_ref()?.where_.as_ref());
            let why = clio_toolhost::catalog::key_why(n, &c.host, at);
            // Its answer turns on only a server off for exactly this (`mcp_look::key_waiting`).
            mcp_servers::set_on_by(d, n, false, remote::NEEDS_KEY)
                .and_then(|_| request_server_secret(&state, by, n, (&c.name, &c.host), &why))
        }
        (None, Some(e)) => request_token(&state, by, e, missing(d, e)?),
        (None, None) => return None,
    };
    Some(match asked {
        Ok(p) => (200, json!({ "said": sanitize::line(&p.what), "id": p.id })),
        Err(e) => said(Err(e)),
    })
}

/// `clio mcp add <name>` of Clio's catalog: set aside as the person's ask, for their yes on the
/// page (or `clio approve`); one that waits already is that same item, and one installed as the
/// catalog has it is said so.
fn mcp_add(d: &Dirs, body: &Value) -> Out {
    let Some(name) = body["name"].as_str() else {
        return bad(crate::cli::words::pick(
            "name: un servidor del catálogo",
            "name: a catalog server",
        ));
    };
    let e = match mcp_servers::installed_package(d, name) {
        Some(e) => e,
        None => match mcp_servers::catalog_entry(name) {
            Ok(e) => e,
            Err(e) => return said(Err(e)),
        },
    };
    if mcp_servers::installed_as_catalog(d, &e) {
        return said(Err(crate::tr!(
            "«{}» ya está instalado como lo trae el catálogo de Clio",
            "«{}» is installed as Clio's catalog has it",
            e.name
        )));
    }
    let waiting = proposed(d).into_iter().find(|(n, _)| *n == e.name);
    match waiting.map_or_else(|| mcp_servers::propose_catalog(d, &e), |(_, p)| Ok(p)) {
        Ok(p) => (
            200,
            json!({
                "said": crate::tr!(
                    "apartado {}: espera tu visto bueno en Tareas (o clio approve {})",
                    "set aside {}: it waits for your yes in Tasks (or clio approve {})",
                    p.id,
                    p.id
                ),
                "id": p.id,
                "rows": mcp_servers::proposal_rows(&p)
                    .unwrap_or_default()
                    .iter()
                    .map(|l| sanitize::line(l))
                    .collect::<Vec<_>>(),
            }),
        ),
        Err(e) => said(Err(e)),
    }
}

/// The file of the person's own Google client, as they gave it on the page: kept in the vault for
/// every Google server, as `mcp_propose`'s `client_file` is. A refusal has a `kind` when the file
/// is why; nothing of what it holds is ever said.
pub(crate) fn keep_client(d: &Dirs, file: &SecretValue) -> Out {
    match mcp_client_file::parse_text(file) {
        Err(e) => (422, json!({ "error": e, "kind": "client-file" })),
        Ok(c) => said(mcp_client_file::store(d, &c, "google").map(|()| {
            crate::tr!(
                "guardado: ya puedes iniciar sesión en Google",
                "kept: you can sign in to Google now"
            )
        })),
    }
}

/// A sign-in starts on a worker; the page asks `GET .../login` for the address to open and how
/// it ended. `pasted`: the person's browser is on another device, so it cannot come back to Clio;
/// the address it stopped at comes through `login_address`, from the person or from the page's own
/// `back`, where Clio's redirect page sends the browser on.
fn login_start(live: &Live, d: &Dirs, n: &str, body: &Value) -> Out {
    let back = body["back"].as_str().filter(|b| b.len() <= 512);
    let pasted = body["pasted"] == true || (back.is_some() && mcp_login::returns(d, n));
    let back = back.map(str::to_owned);
    let (d, name) = (d.clone(), n.to_owned());
    sign_in(live, n, pasted, move |show, answer| {
        let waited = chat::waiting_on(&d, &name);
        let done = mcp_login::from_page(&d, &name, show, pasted.then_some(answer), back);
        // One not finished starts no turn of Clio's: its button is still in the chat, and says so.
        if done.is_ok() {
            chat::signed(&d, &name, waited);
        }
        done
    })
}

/// The sign-in with the person's Claude account, among the servers' (no server has this name).
pub(crate) const CLAUDE: &str = "model:claude";

/// The sign-in with the person's Claude account (`connect::claude_from_page`), told as a server's
/// is (`login_state`); its token goes to `keep`, which stores it and says whether the model answers
/// (else the kind and the words, as the sign-in's own).
pub(crate) fn claude_start(
    live: &Live,
    d: &Dirs,
    keep: impl FnOnce(&Dirs, SecretValue) -> Result<String, (String, String)> + Send + 'static,
) -> Out {
    let d = d.clone();
    sign_in(live, CLAUDE, true, move |show, answer| {
        let token = connect::claude_from_page(&d, &mut |url| show("", url), answer)?;
        keep(&d, token)
    })
}

/// Where a sign-in's address goes (a note, the address).
type Show<'a> = &'a mut dyn FnMut(&str, &str);

/// `work` on a worker as the sign-in of `n`, one at a time; `pasted`: the person brings something
/// back (`login_address`). A pasted one that is still open is given up for this one, which begins
/// once it ended: the person closed its page, or loaded it again.
fn sign_in(
    live: &Live,
    n: &str,
    pasted: bool,
    work: impl FnOnce(Show, &Receiver<Option<SecretValue>>) -> Result<String, (String, String)>
    + Send
    + 'static,
) -> Out {
    let (tx, answer) = channel();
    let (working, over) = channel::<()>();
    let id = Arc::new(());
    let mut before = None;
    {
        let mut l = live.login.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(open) = l.as_mut().filter(|l| l.done.is_none()) {
            let Some(leave) = open.leave.take() else {
                return (
                    422,
                    json!({ "error": mcp_login::one_at_a_time(), "kind": "busy" }),
                );
            };
            let _ = leave.send(None);
            before = open.over.take();
        }
        *l = Some(Login {
            id: Arc::clone(&id),
            name: n.to_owned(),
            address: pasted.then(|| tx.clone()),
            leave: pasted.then_some(tx),
            over: Some(over),
            ..Login::default()
        });
    }
    let slot = Arc::clone(&live.login);
    std::thread::spawn(move || {
        let _working = working;
        if let Some(before) = before {
            let _ = before.recv();
        }
        let set = |f: &dyn Fn(&mut Login)| {
            let mut l = slot.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(l) = l.as_mut().filter(|l| Arc::ptr_eq(&l.id, &id)) {
                f(l);
            }
        };
        let mut show = |note: &str, url: &str| {
            set(&|l| {
                l.note = Some(sanitize::multiline(note));
                l.url = Some(url.to_owned());
            });
        };
        let done = work(&mut show, &answer);
        set(&|l| l.done = Some(done.clone()));
    });
    (200, json!({ "said": crate::tr!("arrancó", "started") }))
}

/// The address the person's browser stopped at (`None`: they give the sign-in up), to the sign-in
/// of `n` that waits for it. It is checked there (`mcp_login::pasted`): what came of it is
/// `login_state`'s, and nothing of it is said here.
pub(crate) fn login_address(live: &Live, n: &str, address: Option<SecretValue>) -> Out {
    let to = live
        .login
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
        .filter(|l| l.name == n && l.done.is_none())
        .and_then(|l| l.address.take());
    said(match to.map(|to| to.send(address)) {
        Some(Ok(())) => Ok(crate::tr!(
            "recibida: Clio la comprueba ahora",
            "received: Clio checks it now"
        )),
        _ => Err(crate::tr!(
            "ese inicio de sesión ya no espera una dirección: empieza otra vez",
            "that sign-in waits for no address any more: start it again"
        )),
    })
}

/// `error`: Clio's words, for the terminal; the page says its own by `kind` (empty: none known).
pub(crate) fn login_state(live: &Live, n: &str) -> Value {
    let l = live.login.lock().unwrap_or_else(PoisonError::into_inner);
    match l.as_ref().filter(|l| l.name == n) {
        None => json!({ "running": false, "waits": false, "note": null, "url": null, "said": null,
            "error": null, "kind": null }),
        Some(l) => {
            let failed = l.done.as_ref().and_then(|d| d.as_ref().err());
            json!({
                "running": l.done.is_none(),
                // For what the person brings back.
                "waits": l.done.is_none() && l.address.is_some(),
                "note": l.note,
                // Only a web address: the page opens it in a tab of its own.
                "url": l.url.as_deref().filter(|u| u.starts_with("https://") || u.starts_with("http://")),
                "said": l.done.as_ref().and_then(|d| d.as_ref().ok()).map(|s| sanitize::multiline(s)),
                "error": failed.map(|(_, words)| sanitize::multiline(words)),
                "kind": failed.map(|(kind, _)| kind),
            })
        }
    }
}

// ---- skills and services -----------------------------------------------------------------------

/// On, off, back a version or removed, as `clio skills` and `clio services` do.
fn kind_act(root: &std::path::Path, kind: Kind, n: &str, verb: &str) -> Out {
    if skills::record(root, n).is_none() {
        return not_found();
    }
    said(match verb {
        "on" => skills::set_enabled_in(root, kind, n, true, ""),
        "off" => skills::set_enabled_in(root, kind, n, false, skills::OFF_BY_PERSON),
        "undo" => skills::undo_in(root, kind, n),
        "remove" => skills::remove_in(root, kind, n),
        _ => return not_found(),
    })
}

fn records(root: &std::path::Path) -> Vec<Value> {
    skills::records(root)
        .iter()
        .map(|r| {
            json!({
                "name": r.name,
                "description": sanitize::line(&r.description),
                "enabled": r.enabled,
                "off": r.off.as_deref().map(sanitize::line),
                "version": r.current,
                "versions": r.versions.len(),
                "failures": r.failures,
            })
        })
        .collect()
}

fn skills_list(d: &Dirs) -> Value {
    json!({ "skills": records(&skills::root(d)) })
}

/// What `source` (and `names`) say in the body.
fn source_of(body: &Value) -> Result<(String, Vec<String>), Out> {
    let source = body["source"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            bad(crate::cli::words::pick(
                "source: una carpeta, dueño/repo o una dirección de GitHub",
                "source: a folder, owner/repo or a GitHub address",
            ))
        })?;
    let names = body["names"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok((source.trim().to_owned(), names))
}

/// `clio skills add --show`: every skill found, its rows and every file whole, cleaned; and the
/// SHA-256 of each, which the person's yes sends back.
fn skills_show(d: &Dirs, body: &Value) -> Out {
    let (source, names) = match source_of(body) {
        Ok(s) => s,
        Err(o) => return o,
    };
    let items = match skills::found(d, &source, &names) {
        Ok(i) => i,
        Err(e) => return said(Err(e)),
    };
    let shown: Vec<Value> = items
        .iter()
        .map(|a| {
            let s = |k: &str| a[k].as_str().unwrap_or("");
            let mut files =
                vec![json!({ "path": "SKILL.md", "text": sanitize::multiline(s("skill_md")) })];
            files.extend(a["files"].as_array().into_iter().flatten().map(|f| {
                json!({
                    "path": sanitize::line(f["path"].as_str().unwrap_or("")),
                    "text": sanitize::multiline(f["content"].as_str().unwrap_or("")),
                })
            }));
            let resources: Vec<Value> = a["resources"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| {
                    json!({
                        "path": sanitize::line(r["path"].as_str().unwrap_or("")),
                        "size": r["size"].as_u64().unwrap_or(0),
                    })
                })
                .collect();
            json!({
                "name": sanitize::line(s("name")),
                "sha256": s("sha256"),
                "rows": rows(super::super::tui::ask::added_rows(a)),
                "files": files,
                "resources": resources,
            })
        })
        .collect();
    (200, json!({ "items": shown }))
}

/// The person's yes to what `skills_show` showed (`shown`: each skill's SHA-256): the source is
/// read again and added only if it is exactly that; a skill that changed since adds nothing.
fn skills_add(d: &Dirs, body: &Value) -> Out {
    let (source, names) = match source_of(body) {
        Ok(s) => s,
        Err(o) => return o,
    };
    let Some(shown) = body["shown"].as_array() else {
        return bad(crate::cli::words::pick(
            "shown: el SHA-256 de cada skill mostrada",
            "shown: the SHA-256 of each skill shown",
        ));
    };
    let shown: Vec<&str> = shown.iter().filter_map(Value::as_str).collect();
    let items = match skills::found(d, &source, &names) {
        Ok(i) => i,
        Err(e) => return said(Err(e)),
    };
    let now: Vec<&str> = items
        .iter()
        .map(|a| a["sha256"].as_str().unwrap_or(""))
        .collect();
    if now.is_empty() || now != shown {
        return (
            409,
            json!({ "error": crate::tr!(
                "lo que hay en el origen no es lo que se mostró (cambió desde entonces): no se añadió nada; míralo otra vez",
                "what is at the source is not what was shown (it changed since): nothing was added; show it again"
            ) }),
        );
    }
    let root = skills::root(d);
    let mut out = Vec::new();
    for a in &items {
        match skills::register_found(&root, a) {
            Ok(s) => out.push(s),
            Err(e) => out.push(e),
        }
    }
    said(Ok(out.join("\n")))
}

fn services_list(live: &Live, d: &Dirs) -> Value {
    let root = services::root(d);
    let mut list = records(&root);
    for r in &mut list {
        let key = format!("service:{}", r["name"].as_str().unwrap_or(""));
        r["run"] = live.job(&key);
    }
    json!({
        "services": list,
        "lines": lines(Ok(services::list_lines(d))),
        "timer": super::super::timer::files_exist(&d.home),
    })
}

/// `clio services run <name>`, on a worker: a service may run for minutes. The list says when it
/// ended and what it said; its log says the rest.
fn service_run(live: &Live, d: &Dirs, n: &str) -> Out {
    if skills::record(&services::root(d), n).is_none() {
        return not_found();
    }
    let (d2, n2) = (d.clone(), n.to_owned());
    if !live.start(&format!("service:{n}"), move || services::run_now(&d2, &n2)) {
        return said(Err(crate::tr!(
            "«{n}» ya está corriendo desde la página",
            "«{n}» is running from the page already"
        )));
    }
    (200, json!({ "said": crate::tr!("arrancó", "started") }))
}

// ---- the board (S-89) --------------------------------------------------------------------------

/// `GET /api/tasks` (the open ones; `?all=1` is not offered: the page shows the board) and
/// `POST /api/tasks/:id/{done,cancel}`, which close a task as `clio tasks` does; and Clio's ideas
/// (S-85), `POST /api/tasks/ideas/:id/{start,hide}`: `start` leaves it for a turn of Clio's own in
/// its channel (`chat::begin_idea`), `hide` is the chat's. `None`: not one of them.
pub(crate) fn tasks_route(d: &Dirs, method: &str, path: &str, query: &str) -> Option<Out> {
    let rest = path
        .strip_prefix("/api/tasks")
        .filter(|r| r.is_empty() || r.starts_with('/'))?;
    let w: Vec<&str> = rest.split('/').skip(1).collect();
    // `?channel=<key>`: that channel's only; `?all=1`: the closed ones too (the page's Resolved).
    let param = |name: &str| {
        query
            .split('&')
            .find_map(|kv| kv.strip_prefix(name)?.strip_prefix('='))
    };
    let channel = param("channel");
    let shown = if param("all") == Some("1") {
        clio_toolhost::tasks::list(&tasks::dir(d))
    } else {
        tasks::open(d)
    };
    // Clio's ideas (S-85): the open ones and those the person started that are not done.
    let ideas = || {
        let on = chat::ideas(d);
        let mut all = suggestions::open(d);
        all.extend(
            (on.keys())
                .filter_map(|n| suggestions::get(d, *n))
                .filter(|s| s.started_ms.is_some()),
        );
        (all.iter())
            .map(|s| {
                json!({
                    "id": s.id,
                    "title": sanitize::line(&s.title),
                    "why": sanitize::line(&s.why),
                    // What she would do, whole: the person reads it before they start it.
                    "prompt": sanitize::multiline(s.prompt.trim()),
                    "on": on.get(&s.id).map(|now| if *now { "working" } else { "next" }),
                })
            })
            .collect::<Vec<_>>()
    };
    Some(match (w.as_slice(), method) {
        ([], "GET") => (
            200,
            json!({
                "tasks": shown
                    .iter()
                    .filter(|t| channel.is_none_or(|c| t.channel == c))
                    .map(tasks::json_of)
                    .collect::<Vec<_>>(),
                "suggestions": ideas(),
            }),
        ),
        ([id, "done"], "POST") => said(tasks::close(d, id, true)),
        ([id, "cancel"], "POST") => said(tasks::close(d, id, false)),
        (["ideas", id, "start"], "POST") => match chat::begin_idea(d, id) {
            Ok(channel) => (200, json!({ "channel": channel })),
            Err(e) => said(Err(e)),
        },
        (["ideas", id, "hide"], "POST") => said(suggestions::hide(d, id)),
        _ => not_found(),
    })
}

// ---- wakes and the round -----------------------------------------------------------------------

fn wakes_list(d: &Dirs) -> Value {
    let all: Vec<Value> = clio_toolhost::wakes::list(&away::wakes_dir(d))
        .iter()
        .map(|w| {
            json!({
                "id": w.id,
                "line": wakes::line(d, w),
                "waiting": w.state == clio_toolhost::wakes::WakeState::Waiting,
                "at_ms": w.at_ms,
                "note": sanitize::multiline(&w.note),
            })
        })
        .collect();
    json!({ "wakes": all })
}

/// `clio round now`, on a worker: the page asks `GET /api/parts/round` until it ends, with what
/// the command line prints; the round is then in `/api/rounds`.
fn round_now(live: &Live, d: &Dirs) -> Out {
    let d = d.clone();
    let started = live.start("round", move || {
        Ok(match round::run(&d, "person", now_ms())? {
            Some(x) => std::iter::once(crate::tr!("ronda: {}", "round: {}", x.outcome))
                .chain(x.notices)
                .collect::<Vec<_>>()
                .join("\n"),
            None => String::new(),
        })
    });
    if !started {
        return said(Err(crate::tr!(
            "ya corre una ronda que pediste desde la página",
            "a round from the page is running already"
        )));
    }
    (200, json!({ "said": crate::tr!("arrancó", "started") }))
}
