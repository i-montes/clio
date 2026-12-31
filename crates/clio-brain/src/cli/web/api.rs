//! The page's API: what each address answers, as JSON. Every answer comes from the same functions
//! the command line and the chat call; nothing here decides anything of its own.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use clio_brain::connector::{self, CONNECTORS, Connector};
use clio_toolhost::tasks::TaskState;
use clio_vault::{Scrubber, SecretValue};
use serde_json::{Value, json};

use super::super::doctor::{self, Report};
use super::super::home::{Config, Dirs};
use super::super::setup::questions;
use super::super::setup::text::Lang;
use super::super::tui::{self, sanitize};
use super::super::ui::Level;
use super::super::{
    Res, channels, connect, mcp_login, now_ms, pending, tasks, vault, vault_seal, words,
};
use super::{chat, parts, status};

/// How long the doctor's summary is shown before it is made again: it reads Clio's files and
/// starts the jail's self-test, far too much for every refresh of the page.
const DOCTOR_FRESH: Duration = Duration::from_secs(300);

/// The doctor's report, made in the background: the page never waits for it.
#[derive(Default)]
pub(crate) struct Doctor {
    made: Option<Instant>,
    /// When it was made, for the page.
    made_ms: i64,
    running: bool,
    report: Option<Report>,
}

/// The last report (`None` while the first is made) and when it was made; a new one is started
/// when it is old.
fn last(
    cache: &Arc<Mutex<Doctor>>,
    dirs: &Dirs,
    collect: fn(&Dirs) -> Report,
) -> (Option<Report>, i64) {
    let mut c = cache.lock().unwrap_or_else(PoisonError::into_inner);
    if !c.running && c.made.is_none_or(|m| m.elapsed() > DOCTOR_FRESH) {
        c.running = true;
        let (cache, dirs) = (Arc::clone(cache), dirs.clone());
        std::thread::spawn(move || {
            let report = collect(&dirs);
            let mut c = cache.lock().unwrap_or_else(PoisonError::into_inner);
            *c = Doctor {
                made: Some(Instant::now()),
                made_ms: now_ms(),
                running: false,
                report: Some(report),
            };
        });
    }
    (c.report.clone(), c.made_ms)
}

/// The doctor's summary for `/api/state` (`None` while the first report is made).
pub(crate) fn doctor(
    cache: &Arc<Mutex<Doctor>>,
    dirs: &Dirs,
    collect: fn(&Dirs) -> Report,
) -> Option<Value> {
    last(cache, dirs, collect).0.as_ref().map(summary)
}

/// `GET /api/doctor`: the whole report, as `clio doctor --json` gives it, and when it was made.
pub(crate) fn doctor_report(
    cache: &Arc<Mutex<Doctor>>,
    dirs: &Dirs,
    collect: fn(&Dirs) -> Report,
) -> Value {
    match last(cache, dirs, collect) {
        (Some(r), at) => json!({ "made_ms": at, "report": doctor::report_json(&r) }),
        (None, _) => json!({ "made_ms": null, "report": null }),
    }
}

/// How many checks passed, warned and failed, and what the ones that did not pass say.
fn summary(r: &Report) -> Value {
    let issues: Vec<Value> = r
        .checks
        .iter()
        .filter(|c| c.level != Level::Pass)
        .map(|c| {
            json!({
                "level": if c.level == Level::Fail { "fail" } else { "warn" },
                "msg": c.msg,
                "hint": c.hint,
            })
        })
        .collect();
    json!({
        "ok": r.count(Level::Pass),
        "warn": r.count(Level::Warn),
        "fail": r.count(Level::Fail),
        "issues": issues,
    })
}

/// What a new Clio still lacks before she can answer anyone, for the page's own setup: her vault,
/// then a model with its key. `None`: nothing, or a vault that is there and closed, which only its
/// passphrase opens (Settings → Keys).
fn lacks(dirs: &Dirs, cfg: &Config) -> Option<&'static str> {
    let c = connector::by_provider(&cfg.model.provider)?;
    if std::env::var_os(c.key_env).is_some_and(|v| !v.is_empty()) {
        return None;
    }
    match vault::state(dirs) {
        vault::State::Missing => Some("vault"),
        vault::State::Open if !vault::has_model_key(dirs, c) => Some("model"),
        _ => None,
    }
}

/// `GET /api/state`: what Clio is and how she stands. The model by name only: never a key.
pub(crate) fn state(dirs: &Dirs, doctor: Option<Value>) -> Value {
    let cfg = Config::load(dirs);
    let language = cfg
        .as_ref()
        .ok()
        .and_then(|c| c.ui.language.as_deref())
        .and_then(Lang::from_code)
        .unwrap_or_else(words::lang);
    let vault = match vault::state(dirs) {
        vault::State::Missing => "missing",
        vault::State::Stopped => "stopped",
        vault::State::Locked => "locked",
        vault::State::Open => "open",
    };
    // What waits for the person: the items set aside, and the tasks Clio left ready. The task an
    // item made or joined is that item, not one more, also while what they approved runs.
    let items = pending::waiting(dirs);
    let ready = tasks::open(dirs)
        .iter()
        .filter(|t| t.state == TaskState::ListoParaTi && !t.aside() && t.pending.is_empty())
        .count();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "language": language.code(),
        "config_error": cfg.as_ref().err(),
        "setup": cfg.as_ref().ok().and_then(|c| lacks(dirs, c)),
        "first_day": questions::first_day_pending(dirs),
        "mode": cfg.as_ref().ok().map(|c| c.mode),
        "provider": cfg.as_ref().ok().map(|c| &c.model.provider),
        "model": cfg.as_ref().ok().map(|c| &c.model.model),
        "vault": vault,
        "vault_outdated": vault::outdated(dirs),
        "bypass": pending::bypass_now(dirs).map(|w| json!({"since_ms": w.opened_ms})),
        "window": pending::window_now(dirs).map(|w| json!({"ends_ms": w.ends_ms})),
        "waiting": items.len() + ready,
        "doctor": doctor,
    })
}

// ---- What only the person does: approve, bypass, the model's key, the vault ----

/// An answer: its status and JSON.
type Out = (u16, Value);

fn err(status: u16, why: &str) -> Out {
    (status, json!({ "error": sanitize::multiline(why) }))
}

/// What Clio said, cleaned as the chat cleans it: no escape, no key.
fn said(s: &Scrubber, r: Result<String, String>) -> Out {
    match r {
        Ok(t) => (200, json!({ "said": s.scrub(&sanitize::multiline(&t)) })),
        Err(e) => (422, json!({ "error": s.scrub(&sanitize::multiline(&e)) })),
    }
}

/// Takes the string under `k` out of `v` as a secret: it is never copied, and zeroed when dropped.
fn take_secret(v: &mut Value, k: &str) -> Option<SecretValue> {
    match v.get_mut(k).map(Value::take) {
        Some(Value::String(s)) => Some(SecretValue::new(s)),
        _ => None,
    }
}

/// `POST /api/pending/approve` or `/api/pending/<id>/approve`.
pub(crate) fn approves(path: &str) -> bool {
    path.strip_prefix("/api/pending/")
        .is_some_and(|p| p == "approve" || p.ends_with("/approve"))
}

/// The person's yes to what waits (`approves`), run apart from the page's loop (`Server::apart`):
/// what was approved takes as long as it takes, and an act in their browser (S-102) is answered
/// through this same page.
pub(crate) fn approval(d: &Dirs, path: &str, v: &Value) -> Out {
    let rest = path.strip_prefix("/api/pending/").unwrap_or("");
    let s = Scrubber::default();
    if rest == "approve" {
        let items: Option<Vec<(String, String)>> = v["items"].as_array().map(|a| {
            a.iter()
                .map(|i| (str_of(&i["id"]), str_of(&i["digest"])))
                .collect()
        });
        return match (items, v["window"].as_bool()) {
            (Some(i), Some(window)) if !i.is_empty() => {
                approve(d, &s, &i, (window, v["always"] == true))
            }
            _ => err(
                400,
                &crate::tr!(
                    "items: [{{id, digest}}] y window: true o false",
                    "items: [{{id, digest}}] and window: true or false"
                ),
            ),
        };
    }
    let id = rest.strip_suffix("/approve").unwrap_or("");
    match v["window"].as_bool() {
        Some(window) => {
            let item = (id.to_owned(), str_of(&v["digest"]));
            approve(d, &s, &[item], (window, v["always"] == true))
        }
        None => err(
            400,
            &crate::tr!("window: true o false", "window: true or false"),
        ),
    }
}

/// The page's own POSTs that carry what only the person may do (`None`: none of them). The body
/// may hold a key, a passphrase, a secret's value, the file of the person's Google client or the
/// address a sign-in stopped at (its code):
/// each is taken out of it as a `SecretValue`, the body is zeroed, and no answer, log line or
/// error ever holds it.
pub(crate) fn delicate(
    d: &Dirs,
    live: &parts::Live,
    method: &str,
    path: &str,
    body: &mut Vec<u8>,
) -> Option<Out> {
    let rest = path.strip_prefix("/api/")?;
    let w: Vec<&str> = rest.split('/').collect();
    let routed = matches!(
        (method, w.as_slice()),
        ("GET", ["keys" | "vault"] | ["keys", "claude", "login"])
            | (
                "POST",
                ["keys", "claude", "own"]
                    | ["pending", ..]
                    | ["bypass"]
                    | ["grant", "off"]
                    | ["learned", "forget"]
                    | ["keys"]
                    | ["keys", "claude", "login"]
                    | ["keys", "claude", "login", "address"]
                    | ["vault", _]
                    | ["parts", "mcp", "client"]
                    | ["parts", "mcp", _, "login", "address"]
            )
    );
    if !routed {
        return None;
    }
    let mut v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    body.fill(0);
    std::hint::black_box(&body);
    let s = Scrubber::default();
    Some(match (method, w.as_slice()) {
        ("POST", ["pending", id, "reject"]) => reject(d, &s, id),
        ("POST", ["pending", id, "secret"]) => match take_secret(&mut v, "value") {
            Some(value) => answer_secret(d, &s, id, &str_of(&v["digest"]), &value),
            None => err(400, &crate::tr!("value: el secreto", "value: the secret")),
        },
        ("POST", ["bypass"]) => match v["on"].as_bool() {
            // The judge off, a late flag: refused, as the chat's box refuses it. The page is no
            // conversation, so it has no marks of its own to end.
            Some(true) => said(
                &s,
                pending::bypass_on(d, &pending::Marks::default())
                    .map(|_| pending::bypass_is_on("")),
            ),
            Some(false) => said(&s, pending::bypass_off(d).map(|l| l.join("\n"))),
            None => err(400, &crate::tr!("on: true o false", "on: true or false")),
        },
        ("POST", ["grant", "off"]) => said(&s, pending::grant_off(d).map(str::to_owned)),
        ("POST", ["learned", "forget"]) => {
            said(&s, super::super::learned::forget(d, &str_of(&v["id"])))
        }
        ("GET", ["keys"]) => (200, keys(d)),
        ("POST", ["keys"]) => {
            let key = take_secret(&mut v, "key");
            set_model(d, &s, &str_of(&v["connector"]), &str_of(&v["model"]), key)
        }
        ("POST", ["keys", "claude", "own"]) => own_claude(d, &s),
        ("GET", ["keys", "claude", "login"]) => (200, parts::login_state(live, parts::CLAUDE)),
        ("POST", ["keys", "claude", "login"]) => claude_login(d, live, &str_of(&v["model"])),
        ("POST", ["keys", "claude", "login", "address"]) => {
            parts::login_address(live, parts::CLAUDE, take_secret(&mut v, "address"))
        }
        ("GET", ["vault"]) => (200, vault_state(d, &s)),
        ("POST", ["vault", verb]) => vault_act(d, &s, verb, &mut v),
        ("POST", ["parts", "mcp", "client"]) => match take_secret(&mut v, "file") {
            Some(file) => parts::keep_client(d, &file),
            None => err(400, &crate::tr!("file: el archivo", "file: the file")),
        },
        ("POST", ["parts", "mcp", n, "login", "address"]) => {
            parts::login_address(live, n, take_secret(&mut v, "address"))
        }
        _ => err(404, &crate::tr!("no existe", "not found")),
    })
}

fn str_of(v: &Value) -> String {
    v.as_str().unwrap_or("").to_owned()
}

/// The yes to `items` (id and the digest of what the page showed of it), in order, through
/// `approve_on_page`: what the chat's yes and `clio approve` run. Nothing runs when one of them no
/// longer waits or is not what was shown. With `window`, the first that ran opens the permission
/// window, under the chat's rules (the judge on, no suspect session, bypass off, hours over 0).
/// With `always`, each yes also teaches its kinds at once (S-95): only for items that showed them.
fn approve(
    d: &Dirs,
    s: &Scrubber,
    items: &[(String, String)],
    (window, always): (bool, bool),
) -> Out {
    let shown = status::pending_list(d);
    let list = shown["items"].as_array().cloned().unwrap_or_default();
    let mut suspect = false;
    for (id, digest) in items {
        let Some(item) = list.iter().find(|i| i["id"] == id.as_str()) else {
            return err(
                404,
                &crate::tr!(
                    "{id} ya no espera: no se aprobó nada",
                    "{id} does not wait any more: nothing was approved"
                ),
            );
        };
        if item["digest"] != digest.as_str() {
            return err(
                409,
                &crate::tr!(
                    "{id} no es lo que mostró la página (cambió desde entonces): no se aprobó nada; míralo otra vez",
                    "{id} is not what the page showed (it changed since): nothing was approved; look at it again"
                ),
            );
        }
        if !item["secret"].is_null() {
            return err(
                400,
                &crate::tr!(
                    "{id} pide un secreto: se responde con su campo",
                    "{id} asks for a secret: it is answered with its field"
                ),
            );
        }
        if always && item["always"].is_null() {
            return err(
                400,
                &crate::tr!(
                    "por {id} Clio pregunta cada vez: no se aprobó nada",
                    "Clio asks for {id} each time: nothing was approved"
                ),
            );
        }
        suspect |= item["suspect"] == true;
    }
    let ids: Vec<String> = items.iter().map(|(id, _)| id.clone()).collect();
    let mut opened = None;
    let mut ran = false;
    let mut done = Vec::new();
    for id in &ids {
        let r = pending::approve_on_page(d, id).inspect(|p| {
            chat::approved(d, p);
            chat::taught(d, p, always);
        });
        // The person's yes, once one ran: the window opens only with its option.
        if !ran
            && r.as_ref()
                .is_ok_and(|p| !clio_toolhost::pending::not_run(p))
        {
            ran = true;
            opened = pending::person_said_yes(d, &ids, suspect, window);
        }
        let clean = |t: &str| s.scrub(&sanitize::multiline(t));
        done.push(match r {
            Ok(p) => json!({ "id": id, "said": clean(&pending::outcome_shown(&p)) }),
            Err(e) => json!({ "id": id, "error": clean(&e) }),
        });
    }
    (
        200,
        json!({ "done": done, "window": opened.map(|w| json!({ "ends_ms": w.ends_ms })) }),
    )
}

/// The no to `id`; a secret request declined as the chat declines it.
fn reject(d: &Dirs, s: &Scrubber, id: &str) -> Out {
    let secret = pending::waiting(d)
        .iter()
        .any(|p| p.id == id && clio_toolhost::pending::secret_of(p).is_some());
    if secret {
        return said(s, give_secret(d, id, None));
    }
    said(
        s,
        pending::reject(d, id)
            .inspect(|p| chat::answered(d, p, false))
            .map(|p| crate::tr!("rechazado {}", "rejected {}", p.id)),
    )
}

/// The person's value for secret request `id` (only that one, and only as shown: `digest`), to
/// where it may go, by `answer_secret`, as the chat's field and `clio approve` give it.
fn answer_secret(d: &Dirs, s: &Scrubber, id: &str, digest: &str, value: &SecretValue) -> Out {
    let shown = status::pending_list(d);
    let item = shown["items"]
        .as_array()
        .and_then(|a| a.iter().find(|i| i["id"] == id).cloned());
    match item {
        None => err(
            404,
            &crate::tr!(
                "{id} ya no espera: no se guardó nada",
                "{id} does not wait any more: nothing was stored"
            ),
        ),
        Some(i) if i["secret"].is_null() => err(
            400,
            &crate::tr!("{id} no pide un secreto", "{id} is not a secret request"),
        ),
        Some(i) if i["digest"] != digest => err(
            409,
            &crate::tr!(
                "{id} no es lo que mostró la página (cambió desde entonces): no se guardó nada",
                "{id} is not what the page showed (it changed since): nothing was stored"
            ),
        ),
        Some(_) if value.expose().trim().is_empty() => err(
            400,
            &crate::tr!(
                "no escribiste nada: no se guardó nada",
                "nothing typed: nothing was stored"
            ),
        ),
        Some(_) => said(s, give_secret(d, id, Some(value))),
    }
}

/// `pending::answer_secret`: a remote server's key is its sign-in, so a conversation that waited on
/// it, the one that asked for this key too, hears how it went (`chat::signed`); of any other, the one
/// that asked for it (`chat::answered`).
fn give_secret(d: &Dirs, id: &str, value: Option<&SecretValue>) -> Res<String> {
    let asked = pending::waiting(d).into_iter().find(|p| p.id == id);
    let waited = asked.as_ref().and_then(|p| {
        let name = p.args["server"].as_str()?.to_owned();
        let mut waited = mcp_login::waits_now(d, &name).then(|| chat::waiting_on(d, &name))?;
        waited.extend(channels::of_run(d, &p.run).map(|(key, _)| (key, p.run.clone())));
        Some((waited, name))
    });
    let shown = pending::answer_secret(d, id, value)?.1;
    if let Some((waited, name)) = waited {
        chat::signed(d, &name, waited);
    } else if let Some(p) = asked {
        chat::answered(d, &p, value.is_some());
    }
    Ok(shown)
}

/// `GET /api/keys`: each connector, whether it has its key (never the key), what a key must start
/// with, its models and the one chosen; and the model now.
fn keys(d: &Dirs) -> Value {
    let cfg = Config::load(d).ok();
    let list: Vec<Value> = CONNECTORS
        .iter()
        .map(|c| {
            let (models, _) = tui::models(d, None, c).unwrap_or_default();
            json!({
                "name": c.name,
                "provider": c.provider,
                "prefix": c.key_prefix,
                "key": vault::has_model_key(d, c),
                // Its key is a subscription's sign-in: `clio connect claude` at a terminal, or the
                // page's own (`claude_login`); it is never typed.
                "terminal": c.name == "claude",
                "models": models,
                "chosen": cfg.as_ref().and_then(|x| x.model.last.get(c.provider).cloned())
                    .unwrap_or_else(|| c.default_model.to_owned()),
            })
        })
        .collect();
    json!({
        "provider": cfg.as_ref().map(|c| &c.model.provider),
        "model": cfg.as_ref().map(|c| &c.model.model),
        "vault": vault::unlocked(d).is_ok(),
        "connectors": list,
        // The person's own Claude Code (S-97): what it has, and whether Clio uses it.
        "own": super::super::own_claude::found(&d.home),
        "own_on": cfg.as_ref().is_some_and(|c| c.claude.own && c.claude.session),
    })
}

/// `POST /api/keys`: `clio connect` with no terminal. The key, when one is written, must start
/// as the connector's do; it goes to the vault (`store_key`), the model is switched to, and one
/// short call says whether it answers. The answer says only that: never the key.
fn set_model(d: &Dirs, s: &Scrubber, name: &str, model: &str, key: Option<SecretValue>) -> Out {
    let Some(c) = connector::by_name(name) else {
        return err(
            400,
            &crate::tr!(
                "connector: opencode, claude o anthropic-api",
                "connector: opencode, claude or anthropic-api"
            ),
        );
    };
    if c.name == "claude" && key.is_some() {
        return err(
            400,
            &crate::tr!(
                "el conector claude no lleva llave: entra con tu cuenta de Claude",
                "the claude connector takes no key: sign in with your Claude account"
            ),
        );
    }
    store_model(d, s, c, model, key)
}

/// `POST /api/keys/claude/own`: the person's yes to their own Claude Code (S-97).
fn own_claude(d: &Dirs, s: &Scrubber) -> Out {
    let tried = match vault::unlocked(d).and_then(|()| connect::use_own(d, true)) {
        Ok(t) => t,
        Err(e) => return said(s, Err(e)),
    };
    let answered = tried.is_none();
    let line = tried
        .unwrap_or_else(|| crate::tr!("Clio usa tu Claude Code", "Clio uses your Claude Code"));
    let mut out = said(s, Ok(line));
    out.1["answered"] = json!(answered);
    out
}

/// `POST /api/keys/claude/login`: the sign-in with the person's Claude account starts, for `model`
/// (empty: the last one chosen); the page asks how it goes, and brings the code back. Its token
/// goes where a typed key goes.
fn claude_login(d: &Dirs, live: &parts::Live, model: &str) -> Out {
    let Some(c) = connector::by_name("claude") else {
        return err(404, &crate::tr!("no existe", "not found"));
    };
    // Before the person goes to their browser: a token with nowhere to go is a sign-in lost.
    if let Err(e) = vault::unlocked(d) {
        return err(422, &e);
    }
    let last = Config::load(d)
        .ok()
        .and_then(|x| x.model.last.get(c.provider).cloned());
    let model = Some(model.to_owned())
        .filter(|m| !m.is_empty())
        .or(last)
        .unwrap_or_else(|| c.default_model.to_owned());
    parts::claude_start(live, d, move |d, token| {
        let (_, v) = store_model(d, &Scrubber::default(), c, &model, Some(token));
        match (
            v["answered"].as_bool(),
            v["said"].as_str(),
            v["error"].as_str(),
        ) {
            (Some(true), Some(said), _) => Ok(said.to_owned()),
            (_, Some(said), None) => Err(("not-answered".into(), said.to_owned())),
            (.., error) => Err(("not-kept".into(), error.unwrap_or_default().to_owned())),
        }
    })
}

/// Stores `key` (when there is one) as connector `c`'s, switches to its `model` and tries it.
fn store_model(
    d: &Dirs,
    s: &Scrubber,
    c: &Connector,
    model: &str,
    key: Option<SecretValue>,
) -> Out {
    let (known, _) = tui::models(d, None, c).unwrap_or_default();
    if !known.iter().any(|k| k == model) {
        return err(
            400,
            &crate::tr!(
                "{} no tiene el modelo «{model}»",
                "{} has no model \"{model}\"",
                c.name
            ),
        );
    }
    let key = key.map(|k| SecretValue::new(k.expose().trim().to_owned()));
    if let Some(k) = &key
        && (k.expose().is_empty() || !k.expose().starts_with(c.key_prefix))
    {
        return err(
            422,
            &crate::tr!(
                "esa no es una llave de {} (debe empezar por {}): no se guardó nada",
                "that is not a {} key (it must start with {}): nothing was stored",
                c.name,
                if c.key_prefix.is_empty() {
                    crate::cli::words::pick("algo", "something")
                } else {
                    c.key_prefix
                }
            ),
        );
    }
    let tried = (|| {
        vault::unlocked(d)?;
        let cfg = Config::load_with_provider(d, c.provider)?;
        if let Some(k) = &key {
            return connect::keep(d, cfg, c, model, k);
        }
        if !vault::has_model_key(d, c) {
            return Err(crate::tr!(
                "{} aún no tiene llave: escríbela",
                "{} has no key yet: write it",
                c.name
            ));
        }
        connect::switch_config(d, c, model)?;
        let k = vault::model_key(d, c);
        Ok(k.and_then(|k| connect::probe(d, cfg, c, model, &k)).err())
    })();
    let tried = match tried {
        Ok(t) => t,
        Err(e) => return said(s, Err(e)),
    };
    let answered = tried.is_none();
    let line = match tried {
        None => crate::tr!(
            "conectado: {} / {model} respondió",
            "connected: {} / {model} answered",
            c.name
        ),
        Some(e) => crate::tr!(
            "guardada, pero {} / {model} no respondió: {e}",
            "saved, but {} / {model} did not answer: {e}",
            c.name
        ),
    };
    let mut out = said(s, Ok(line));
    out.1["answered"] = json!(answered);
    out
}

/// `GET /api/vault`: whether it is there, open, sealed to this machine, run by an earlier program
/// than the installed one, and its secrets by name and where each may go: never a value.
fn vault_state(d: &Dirs, s: &Scrubber) -> Value {
    let state = match vault::state(d) {
        vault::State::Missing => "missing",
        vault::State::Stopped => "stopped",
        vault::State::Locked => "locked",
        vault::State::Open => "open",
    };
    let secrets = vault::names(d).ok().map(|l| {
        l.into_iter()
            .map(|(name, dest, active)| {
                let dest: Vec<String> = dest.iter().map(|x| s.scrub(&sanitize::line(x))).collect();
                json!({ "name": sanitize::line(&name), "dest": dest, "active": active })
            })
            .collect::<Vec<_>>()
    });
    json!({
        "state": state,
        "sealed": vault_seal::sealed(d),
        "can_seal": vault_seal::available(),
        "outdated": vault::outdated(d),
        "secrets": secrets,
    })
}

/// `POST /api/vault/<verb>`: open (made first when missing), restart or seal with the passphrase,
/// put a secret for one destination, forget one. Each through `clio vault`'s own functions.
fn vault_act(d: &Dirs, s: &Scrubber, verb: &str, v: &mut Value) -> Out {
    match verb {
        "open" | "restart" | "seal" => {
            let Some(pass) = take_secret(v, "passphrase").filter(|p| !p.expose().is_empty()) else {
                return err(
                    400,
                    &crate::tr!("passphrase: la del baúl", "passphrase: the vault's"),
                );
            };
            if verb == "open" {
                return said(
                    s,
                    vault::start_with(d, &pass)
                        .map_err(vault::start_said)
                        .map(|_| crate::tr!("el baúl está abierto", "the vault is open")),
                );
            }
            if verb == "restart" {
                return said(
                    s,
                    vault::restart_with(d, &pass)
                        .map_err(vault::start_said)
                        .map(|_| {
                            crate::tr!(
                                "el baúl se reinició y está abierto",
                                "the vault restarted and is open"
                            )
                        }),
                );
            }
            if !vault_seal::available() {
                return err(422, vault_seal::unavailable());
            }
            said(
                s,
                vault::seal_checked(d, &pass, vault_seal::seal).map(|()| {
                    crate::tr!(
                        "sellado a esta máquina y este usuario: el baúl se abre solo",
                        "sealed to this machine and this user: the vault opens by itself"
                    )
                }),
            )
        }
        "put" => {
            let (name, dest) = (str_of(&v["name"]), str_of(&v["dest"]));
            let Some(value) = take_secret(v, "value").filter(|x| !x.expose().is_empty()) else {
                return err(400, &crate::tr!("value: el secreto", "value: the secret"));
            };
            if !clio_vault::valid_name(&name) {
                return err(
                    400,
                    &crate::tr!(
                        "name: hasta 64 minúsculas, cifras, -, _ o .",
                        "name: up to 64 lowercase letters, digits, -, _ or ."
                    ),
                );
            }
            said(
                s,
                vault::put(d, &name, &dest, &value).map(|()| {
                    crate::tr!(
                        "{name} quedó guardado; solo puede ir a {dest}",
                        "{name} is stored; it may go only to {dest}"
                    )
                }),
            )
        }
        "forget" => {
            let name = str_of(&v["name"]);
            said(
                s,
                vault::forget(d, &name).map(|was| {
                    if was {
                        crate::tr!(
                            "{name} quedó olvidado: no se vuelve a dar nunca",
                            "{name} is forgotten: it is never given again"
                        )
                    } else {
                        crate::tr!(
                            "no hay ningún secreto llamado {name}",
                            "there is no secret named {name}"
                        )
                    }
                }),
            )
        }
        _ => err(404, &crate::tr!("no existe", "not found")),
    }
}
