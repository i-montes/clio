//! The person's browser (S-102): `browser` reads and uses the tabs of the browser where they put
//! Clio's extension, signed in as they are. The page hands its orders over (`<data>/web/browser.sock`,
//! `clio_brain::cli::web::browser`), and the extension does them.
//!
//! What it reads is outside text: judged, marking. Reading waits for nobody. An ordinary act (a page
//! opened, a field filled, a click) runs under bypass, and waits for a window's or the person's yes
//! without it. An act done in the person's name (`yours`: what sends, pays, publishes, deletes or
//! gives permission) always waits for their own yes, whatever is on: it is looked at first, they are
//! shown the button, the site and what is written there, and it is done only if all of it is still so.
//!
//! shortcut: `yours` goes by the words on the button, in Spanish and English. A page can give a button
//! another name, and other languages are not read: a list, not a guarantee.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::ask::Class;
use crate::judge::one_line;
use crate::{Request, Response, SUSPECT_REASON, ToolHost, grant};

pub const TOOL: &str = "browser";
/// Why an ordinary act waits when bypass is off: a permission window may answer it.
pub const ASK_ACT: &str = "it acts in your own browser, signed in as you";

const NOT_HERE: &str = "the person's browser is used from their own conversation";
/// Longer than the page waits for the browser.
const ANSWER: Duration = Duration::from_secs(130);
const MAX_ANSWER: u64 = 4 << 20;
const MAX_FIELDS: usize = 30;
const MAX_TEXT: usize = 20_000;

/// An order, checked: which browser, what to do and with what.
struct Order {
    op: &'static str,
    browser: Option<String>,
    args: Value,
}

/// What each action takes; the extension takes a `tab` that is a number.
fn order(a: &Map<String, Value>) -> Result<Order, String> {
    const ACTIONS: [&str; 13] = [
        "tabs",
        "open",
        "see",
        "text",
        "screenshot",
        "click",
        "fill",
        "press",
        "scroll",
        "back",
        "wait",
        "dialog",
        "close",
    ];
    let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").trim();
    let op = ACTIONS
        .into_iter()
        .find(|x| *x == s("action"))
        .ok_or_else(|| format!("action is one of {}", ACTIONS.join(", ")))?;
    let (browser, tab) = match s("tab") {
        "" if matches!(op, "tabs" | "open") => (None, None),
        "" => return Err(format!("{op} needs the tab: `tabs` gives them")),
        t => t
            .split_once('.')
            .filter(|(b, _)| b.len() == 6 && b.bytes().all(|c| c.is_ascii_hexdigit()))
            .and_then(|(b, n)| Some((Some(b.to_owned()), Some(n.parse::<u32>().ok()?))))
            .ok_or("a tab is written as `tabs` gives it, like a1b2c3.12")?,
    };
    let mut args = Map::new();
    if let Some(t) = tab {
        args.insert("tab".into(), t.into());
    }
    let mut take = |k: &str, needed: bool| match a.get(k) {
        Some(v) if !v.is_null() => {
            args.insert(k.into(), v.clone());
            Ok(())
        }
        _ if needed => Err(format!("{op} needs {k}")),
        _ => Ok(()),
    };
    match op {
        "open" => take("url", true)?,
        "see" => {
            take("query", false)?;
            take("full", false)?;
        }
        "click" => take("ref", true)?,
        "fill" => {
            take("fields", true)?;
            let ok = a["fields"].as_array().is_some_and(|f| {
                (1..=MAX_FIELDS).contains(&f.len())
                    && f.iter()
                        .all(|x| x["ref"].is_string() && !x["value"].is_null())
            });
            if !ok {
                return Err(format!(
                    "fields is 1 to {MAX_FIELDS} of {{ref, value}}: the text, the option, or true or false for a box"
                ));
            }
        }
        "press" => {
            take("key", true)?;
            // What the key would do depends on where it lands, so that is named and looked at.
            take("ref", matches!(s("key"), "Enter" | "Space"))?;
        }
        "scroll" => take("to", false)?,
        "wait" => {
            take("text", false)?;
            take("seconds", false)?;
        }
        "dialog" => {
            take("accept", true)?;
            take("text", false)?;
        }
        _ => {}
    }
    if Value::Object(args.clone()).to_string().len() > MAX_TEXT * 2 {
        return Err(format!(
            "that is over {MAX_TEXT} characters: do it in parts"
        ));
    }
    Ok(Order {
        op,
        browser,
        args: Value::Object(args),
    })
}

/// Said to the person's name or to the world when something is written beside the button; with
/// nothing written it only opens the box to write in.
const SAID: [&str; 12] = [
    "responder",
    "responde",
    "comentar",
    "comenta",
    "reply",
    "comment",
    "compartir",
    "comparte",
    "share",
    "invitar",
    "invite",
    "post",
];
/// A verb of the first group is taken with its pronoun too («enviarlo», «suscribirme»).
const DONE: [&str; 107] = [
    "enviar",
    "envia",
    "mandar",
    "manda",
    "publicar",
    "publica",
    "postear",
    "tuitear",
    "tuitea",
    "twittear",
    "repostear",
    "retuitear",
    "pagar",
    "paga",
    "comprar",
    "compra",
    "contratar",
    "contrata",
    "suscribir",
    "suscribete",
    "donar",
    "dona",
    "transferir",
    "transfiere",
    "consignar",
    "retirar",
    "reservar",
    "reserva",
    "eliminar",
    "elimina",
    "borrar",
    "borra",
    "vaciar",
    "descartar",
    "autorizar",
    "autoriza",
    "permitir",
    "conceder",
    "otorgar",
    "aprobar",
    "aprueba",
    "aceptar",
    "acepto",
    "confirmar",
    "confirma",
    "confirmo",
    "firmar",
    "firma",
    "registrar",
    "registrate",
    "desactivar",
    "revocar",
    "restablecer",
    "bloquear",
    "denunciar",
    "fusionar",
    "desplegar",
    "votar",
    "vota",
    "inscribir",
    "inscribete",
    "postular",
    "send",
    "submit",
    "publish",
    "tweet",
    "repost",
    "retweet",
    "pay",
    "buy",
    "purchase",
    "subscribe",
    "unsubscribe",
    "donate",
    "transfer",
    "withdraw",
    "delete",
    "remove",
    "erase",
    "discard",
    "trash",
    "authorize",
    "authorise",
    "allow",
    "grant",
    "approve",
    "accept",
    "agree",
    "confirm",
    "register",
    "deactivate",
    "revoke",
    "reset",
    "block",
    "report",
    "merge",
    "deploy",
    "vote",
    "enroll",
    "enrol",
    "follow",
    "unfollow",
    "upvote",
    "downvote",
    "rsvp",
    "checkout",
    "unirme",
];
const PHRASES: [&str; 30] = [
    "place order",
    "place your order",
    "order now",
    "sign up",
    "create account",
    "create my account",
    "book now",
    "reserve now",
    "apply now",
    "send now",
    "join now",
    "check out",
    "empty trash",
    "sign and",
    "realizar pedido",
    "hacer pedido",
    "hacer el pedido",
    "realizar el pedido",
    "realizar pago",
    "realizar compra",
    "finalizar compra",
    "finalizar pedido",
    "crear cuenta",
    "crear mi cuenta",
    "crear una cuenta",
    "dar de baja",
    "darse de baja",
    "darme de baja",
    "me gusta",
    "compartir ahora",
];
/// A name that says nothing by itself: what it is said to is read.
const BARE: [&str; 20] = [
    "ok",
    "okay",
    "si",
    "yes",
    "aceptar",
    "continuar",
    "continue",
    "siguiente",
    "next",
    "listo",
    "done",
    "hecho",
    "guardar",
    "save",
    "finalizar",
    "finish",
    "adelante",
    "proceed",
    "entendido",
    "seguir",
];
const PRONOUNS: [&str; 10] = [
    "me", "te", "se", "nos", "lo", "la", "los", "las", "le", "les",
];

/// `s` in lower case, with no accents: its words.
fn words(s: &str) -> Vec<String> {
    s.chars()
        .filter_map(crate::channels::plain)
        .collect::<String>()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

fn one_of(list: &[&str], w: &str) -> bool {
    list.contains(&w)
        || PRONOUNS.iter().any(|p| {
            w.strip_suffix(p)
                .is_some_and(|v| v.ends_with('r') && list.contains(&v))
        })
}

/// Of `DONE`, the ones that are a thing too («Función Pública», «Tipo de reserva», «Annual Report»):
/// an act only where a verb goes.
const THINGS: [&str; 5] = ["publica", "reserva", "firma", "report", "block"];

/// Whether the word at `i` is where a verb goes: first, after a yes or an «and», or what another verb
/// is done to («Completa tu reserva»).
fn leads(w: &[String], i: usize) -> bool {
    const BEFORE: [&str; 9] = ["si", "yes", "ok", "y", "and", "o", "or", "ahora", "now"];
    const LOOKS: [&str; 4] = ["ver", "por", "buscar", "consultar"];
    const OF: [&str; 19] = [
        "la", "el", "las", "los", "una", "un", "tu", "tus", "mi", "mis", "su", "sus", "a", "an",
        "the", "your", "my", "this", "esta",
    ];
    const DO: [&str; 12] = [
        "completa", "finaliza", "termina", "haz", "realiza", "file", "make", "complete", "finish",
        "submit", "place", "do",
    ];
    if i == 0 {
        return true;
    }
    let before = w[..i].iter().rev().find(|p| !OF.contains(&p.as_str()));
    before.is_some_and(|p| {
        let p = p.as_str();
        BEFORE.contains(&p) || DO.contains(&p) || p.ends_with('r') && !LOOKS.contains(&p)
    })
}

/// Whether a text names an act done in the person's name.
fn names_one(text: &str, written: bool) -> bool {
    let w = words(text);
    let whole = format!(" {} ", w.join(" "));
    let done = |(i, v): (usize, &String)| {
        one_of(&DONE, v) && (!THINGS.contains(&v.as_str()) || leads(&w, i))
    };
    w.iter().enumerate().any(done)
        || written && w.iter().any(|w| one_of(&SAID, w))
        || PHRASES.iter().any(|p| whole.contains(&format!(" {p} ")))
        // «Cancelar» alone leaves things as they are; «Cancelar suscripción» does not.
        || w.len() > 1 && matches!(w[0].as_str(), "cancelar" | "cancel" | "anular")
}

/// Who sees it: an option of a list or a box that opens something to others does it at once on many pages.
const OPENS: [&str; 5] = ["publico", "public", "cualquiera", "everyone", "anyone"];
const OPENS_ALL: [&str; 3] = ["todo el mundo", "cualquier persona", "cualquier usuario"];
/// A box or a list: it is what it says, also when it is not a verb.
const CHOICES: [&str; 9] = [
    "checkbox",
    "radio",
    "switch",
    "option",
    "combobox",
    "listbox",
    "menuitemcheckbox",
    "menuitemradio",
    "label",
];

fn opens(text: &str) -> bool {
    let w = words(text);
    let whole = w.join(" ");
    w.iter().any(|w| OPENS.contains(&w.as_str())) || OPENS_ALL.iter().any(|p| whole.contains(p))
}

/// Yes to a page's cookies, and to nothing else: no word in it says anything more.
fn only_cookies(name: &str) -> bool {
    const WITH: [&str; 34] = [
        "aceptar",
        "acepto",
        "permitir",
        "confirmar",
        "accept",
        "allow",
        "agree",
        "confirm",
        "todas",
        "todos",
        "las",
        "los",
        "all",
        "the",
        "to",
        "y",
        "and",
        "solo",
        "only",
        "necesarias",
        "necessary",
        "esenciales",
        "essential",
        "opcionales",
        "optional",
        "continuar",
        "continue",
        "cerrar",
        "close",
        "ok",
        "si",
        "yes",
        "cookies",
        "cookie",
    ];
    let w = words(name);
    w.iter().any(|w| w.starts_with("cookie")) && w.iter().all(|w| WITH.contains(&w.as_str()))
}

/// A name that says nothing by itself.
fn is_bare(name: &str) -> bool {
    let w = words(name);
    !w.is_empty() && w.iter().all(|w| BARE.contains(&w.as_str()))
}

/// Whether what the extension looked at (`look`) is done in the person's name: a click on it, or with
/// `enter` the key pressed in it.
fn yours(look: &Value, enter: bool) -> bool {
    let s = |k: &str| look[k].as_str().unwrap_or("");
    let is = |k: &str| look[k] == true;
    // What another site's frame holds is not seen: as if something were written there.
    let written = is("blind") || look["fields"].as_array().is_some_and(|f| !f.is_empty());
    // A key in a field sends its form, by its own button's name. A box of a chat sends with none.
    let key = enter && is("field");
    if key && is("search") {
        return false;
    }
    if key && is("editable") {
        return true;
    }
    // In a box to tick it sends the form too.
    let named = if key || enter && is("tick") {
        match look["enter"].as_str() {
            Some(n) if key => vec![n],
            Some(n) => vec![s("name"), s("text"), n],
            None => return true,
        }
    } else {
        vec![s("name"), s("text")]
    };
    // A card is written there: whatever its button says.
    if is("card") && (key || s("role") == "button") {
        return true;
    }
    if named.iter().any(|n| only_cookies(n))
        && !named
            .iter()
            .any(|n| names_one(n, written) && !only_cookies(n))
    {
        return false;
    }
    // A link of many words is something to read, unless it speaks of what is the person's («eliminar
    // mi cuenta») or goes nowhere: a button by another name.
    if !key && s("role") == "link" && words(s("name")).len() > 4 {
        let mine = words(s("name"))
            .iter()
            .any(|w| matches!(w.as_str(), "mi" | "mis" | "my" | "me"));
        return (mine || !is("goes")) && named.iter().any(|n| names_one(n, written));
    }
    if named.iter().any(|n| names_one(n, written)) {
        return true;
    }
    if CHOICES.contains(&s("role")) && named.iter().any(|n| opens(n)) {
        return true;
    }
    // A button with no words (an arrow, a paper plane) beside something written.
    if named.iter().all(|n| words(n).is_empty()) {
        return written && s("role") != "link";
    }
    // What it answers is in its box or beside it, or is the option chosen there.
    let asked = match s("around") {
        "" => s("near"),
        a => a,
    };
    named.iter().any(|n| is_bare(n)) && [asked, s("chosen")].iter().any(|t| names_one(t, written))
}

/// Whether writing `value` where `field` was looked at changes something by itself: a box ticked or
/// another option of a list, which many pages keep at once. A text does nothing until it is sent.
fn chooses(field: &Value, value: &Value) -> bool {
    let s = |k: &str| field[k].as_str().unwrap_or("");
    let said = match s("role") {
        // The option acts, by what it says; the name of its list is a thing («Tipo de reserva»).
        "combobox" | "listbox" => vec![s("to"), value.as_str().unwrap_or("")],
        r if CHOICES.contains(&r) => vec![s("name"), s("text")],
        _ => return false,
    };
    said.iter()
        .any(|t| !only_cookies(t) && (names_one(t, true) || opens(t)))
}

/// What `fill` writes in a field it looked at, as the page says it: of a list, the option chosen.
pub fn filled(field: &Value, seen: &Value) -> String {
    match (seen["to"].as_str(), &field["value"]) {
        (Some(to), _) if !to.is_empty() => to.to_owned(),
        (_, Value::String(s)) => s.clone(),
        (_, v) => v.to_string(),
    }
}

/// The order in one line, as it is shown, logged and checked again when it is approved: built from
/// what will run, never from the model's words.
fn call_text(op: &str, args: &Value) -> String {
    let (s, look) = (|k: &str| args[k].as_str().unwrap_or(""), &args["same"]);
    let l = |k: &str| look[k].as_str().unwrap_or("");
    let on = format!("{} «{}» on {}", l("role"), l("name"), l("site"));
    let written = match look["fields"].as_array() {
        Some(f) if !f.is_empty() => format!(" with {}", look["fields"]),
        _ => String::new(),
    };
    match op {
        "click" => {
            let said = match l("text") {
                t if t.is_empty() || t == l("name") => String::new(),
                t => format!(" (it says «{t}»)"),
            };
            format!("click {on}{said}{written}")
        }
        "press" if look.is_object() => format!("press {} in {on}{written}", s("key")),
        "press" => format!("press {} in tab {}", s("key"), args["tab"]),
        "dialog" if args["accept"] == true => {
            let said = match s("text") {
                "" => String::new(),
                t => format!(" writing «{t}»"),
            };
            format!(
                "accept «{}»{said} on {}",
                args["same"].as_str().unwrap_or(""),
                s("site")
            )
        }
        "open" => format!("open {}", s("url")),
        "fill" => {
            let on = args["same"]["site"].as_str().unwrap_or("");
            let all: Vec<_> = (args["fields"].as_array().into_iter().flatten())
                .zip(args["same"]["fields"].as_array().into_iter().flatten())
                .map(|(f, seen)| json!([seen["name"], filled(f, seen)]))
                .collect();
            format!("fill on {on}: {}", Value::Array(all))
        }
        _ => format!("{op} tab {}", args["tab"]),
    }
}

impl ToolHost {
    /// Hands an order to the page and waits for its answer.
    fn browser_order(
        &self,
        browser: Option<&str>,
        op: &str,
        args: &Value,
    ) -> Result<Value, String> {
        const OFF: &str = "Clio's page is not running, and the browsers come to it: /web (or `clio web`) starts it";
        let h = self.host.as_ref().ok_or(NOT_HERE)?;
        let sock: PathBuf = h.cfg.state.with_file_name("web").join("browser.sock");
        let mut s = UnixStream::connect(sock).map_err(|_| OFF)?;
        let _ = s.set_read_timeout(Some(ANSWER));
        let line = json!({ "browser": browser, "op": op, "args": args });
        s.write_all(format!("{line}\n").as_bytes())
            .map_err(|e| e.to_string())?;
        let mut back = String::new();
        BufReader::new(s.take(MAX_ANSWER))
            .read_line(&mut back)
            .map_err(|e| format!("Clio's page did not answer ({e}): it may have been done"))?;
        let v: Value = serde_json::from_str(&back).map_err(|_| OFF)?;
        // Clio's own words, not a page's: no browser took it, or it did not answer.
        if v["own"] == true {
            return Err(v["text"].as_str().unwrap_or("").to_owned());
        }
        Ok(v)
    }

    /// What an act is on, for the rule and for the person: into the order, to be the same when done.
    fn browser_look(&self, o: &mut Order) -> Result<Result<bool, String>, String> {
        let key = o.args["key"].as_str().unwrap_or("").to_owned();
        let enter = matches!(key.as_str(), "Enter" | "Space");
        let asked = match o.op {
            "click" => json!({ "tab": o.args["tab"], "ref": o.args["ref"], "click": true }),
            "press" if enter => json!({ "tab": o.args["tab"], "ref": o.args["ref"] }),
            "fill" => json!({ "tab": o.args["tab"], "fields": o.args["fields"] }),
            "dialog" if o.args["accept"] == true => json!({ "tab": o.args["tab"] }),
            _ => return Ok(Ok(false)),
        };
        let look = if o.op == "dialog" { "asked" } else { "look" };
        let v = self.browser_order(o.browser.as_deref(), look, &asked)?;
        if v["ok"] != true {
            return Ok(Err(v["text"].as_str().unwrap_or("").to_owned()));
        }
        if o.op == "dialog" {
            o.args["same"] = v["data"]["name"].clone();
            o.args["site"] = v["data"]["site"].clone();
            // That question and no other: the same words may be asked by another page.
            o.args["n"] = v["data"]["n"].clone();
            return Ok(Ok(true));
        }
        o.args["same"] = v["data"].clone();
        if o.op == "fill" {
            let (fields, seen) = (o.args["fields"].as_array(), v["data"]["fields"].as_array());
            let (Some(fields), Some(seen)) = (
                fields,
                seen.filter(|s| fields.is_some_and(|f| f.len() == s.len())),
            ) else {
                return Ok(Err("the page did not say what those fields are".into()));
            };
            let mut all = fields.iter().zip(seen);
            return Ok(Ok(all.any(|(f, s)| chooses(s, &f["value"]))));
        }
        // A space in a field is a space; on a button it is a click.
        let types = key == "Space" && v["data"]["field"] == true;
        Ok(Ok(!types && yours(&v["data"], enter)))
    }

    pub(crate) fn browser(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let no = |rule: &str, why: &str| {
            self.refuse(&req.id, rule, why.to_owned(), self.is_tainted(&req.session))
        };
        // As an image (S-101): only the person's conversation has a list of suggestions.
        let (Some(_), Some(h)) = (&self.suggestions, &self.host) else {
            return no("browser/not-here", NOT_HERE);
        };
        let mut o = match order(args) {
            Ok(o) => o,
            Err(why) => return no("browser/order", &why),
        };
        // Nothing shaped like a secret goes to a page.
        let text = o.args.to_string();
        if self.try_clean(&text).is_none_or(|c| c != text) {
            return no(
                "browser/secret",
                "it holds something shaped like a secret, or a hidden character: the person writes it themselves",
            );
        }
        let state = &h.cfg.state;
        self.bypass_waits(state, &req.session);
        let theirs = match self.browser_look(&mut o) {
            Ok(Ok(y)) => y,
            Ok(Err(why)) => return self.mcp_outside(req, false, "browser/look", &why, o.op),
            Err(why) => return no("browser/reach", &why),
        };
        let reads = matches!(
            o.op,
            "tabs" | "see" | "text" | "screenshot" | "scroll" | "wait" | "back" | "close"
        ) || o.op == "dialog" && !theirs;
        let why = if self.is_suspect(&req.session) {
            Some(SUSPECT_REASON)
        } else if theirs {
            Some(grant::PAGE_ACT)
        } else if reads || self.bypass_here(state) && self.acts_unasked(&req.session) {
            None
        } else {
            Some(ASK_ACT)
        };
        let call = call_text(o.op, &o.args);
        if let Some(why) = why {
            // What the person sees is what is written there: it is done only while it still is.
            if o.args["same"].is_object() {
                o.args["whole"] = true.into();
            }
            let mut r = req.clone();
            r.args = json!({ "action": o.op, "browser": o.browser, "args": o.args, "call": call });
            return self.aside(h, &r, Class::Send, Some(why), &|| false);
        }
        let ran = self.browser_order(o.browser.as_deref(), o.op, &o.args);
        let ok = ran.as_ref().is_ok_and(|v| v["ok"] == true);
        let what = one_line(&self.clean(&call));
        let outcome = if ok { "run" } else { "failed" };
        if let Err(e) = h.log(
            &req.session,
            TOOL,
            &what,
            true,
            outcome,
            "browser/act",
            None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
        match ran {
            Ok(v) => {
                let text = v["text"].as_str().unwrap_or("");
                let mut r = self.mcp_outside(req, ok, "browser/act", text, &what);
                if v["image"].is_string() {
                    r.data["image"] = v["image"].clone();
                }
                r
            }
            Err(why) => no("browser/reach", &why),
        }
    }

    /// An order set aside was approved: done if what was shown is what would run, and the page is
    /// still as it was shown (the extension looks again).
    pub(crate) fn browser_approved(&self, a: &Value) -> Result<(bool, String), String> {
        let op = a["action"].as_str().unwrap_or("");
        if call_text(op, &a["args"]) != a["call"] {
            return Err("what was shown is not what would run: it does not run".into());
        }
        let v = self.browser_order(a["browser"].as_str(), op, &a["args"])?;
        Ok((v["ok"] == true, v["text"].as_str().unwrap_or("").to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(role: &str, name: &str, fields: &[&str], around: &str) -> bool {
        let fields: Vec<_> = fields.iter().map(|v| json!(["campo", v])).collect();
        yours(
            &json!({ "role": role, "name": name, "text": name, "fields": fields, "around": around }),
            false,
        )
    }

    // S-102: what is done in the person's name is told from what only moves around, by the words of
    // its button in both languages, by what is written beside it and by what a bare «Sí» answers.
    #[test]
    fn a_button_that_acts_in_the_persons_name_is_told_from_one_that_does_not() {
        for name in [
            "Enviar",
            "ENVIAR",
            "Envíalo ya: enviar",
            "Enviarlo",
            "Send",
            "Publicar",
            "Pagar $20.000",
            "Comprar ahora",
            "Suscribirme",
            "Realizar pedido",
            "Place your order",
            "Eliminar",
            "Delete repository",
            "Cancelar suscripción",
            "Autorizar",
            "Allow",
            "Confirmar",
            "Sign up",
            "Darse de baja",
            "Merge pull request",
            "Accept invitation",
            "Me gusta",
        ] {
            assert!(click("button", name, &[], ""), "{name}");
        }
        for name in [
            "Redactar",
            "Siguiente",
            "Buscar",
            "Cancelar",
            "Cancel",
            "Ver más",
            "Iniciar sesión",
            "Sign in",
            "Envíos",
            "Publicaciones",
            "Comentarios",
            "Aplicar filtros",
            "Ordenar por precio",
            "Aceptar todas las cookies",
            "Accept cookies",
            "Responder",
            "Reply",
            "Compartir",
            "Guardar",
            "Order by date",
            "Mi cuenta",
            "",
        ] {
            assert!(!click("button", name, &[], ""), "{name}");
        }
        // With something written, the same words say it.
        for name in ["Responder", "Reply", "Post", "Compartir", "", "➤"] {
            assert!(click("button", name, &["Hola"], ""), "{name}");
        }
        // A bare word answers what the box asks.
        assert!(click("button", "Sí", &[], "¿Eliminar 3 archivos? Sí No"));
        assert!(click("button", "Continue", &[], "You are about to pay $30"));
        assert!(!click("button", "Continuar", &[], "Elige tu idioma"));
        // A headline is read, a short link may act.
        assert!(click("link", "Eliminar", &[], ""));
        let link = |name: &str, goes: bool| {
            yours(
                &json!({ "role": "link", "name": name, "text": name, "goes": goes }),
                false,
            )
        };
        assert!(!link("Cómo eliminar manchas de vino de la ropa", true));
        assert!(!link("Gobierno aprueba reforma y firma el decreto", true));
        assert!(link("Sí, eliminar mi cuenta definitivamente", true));
        assert!(link("Yes, permanently delete this whole repository", false));
        // Cookies are only that when nothing else is said.
        for name in ["Delete Cookies.pdf", "Enviar receta de cookies"] {
            assert!(click("button", name, &[], ""), "{name}");
        }
        assert!(yours(
            &json!({ "role": "button", "name": "Aceptar cookies", "text": "Enviar" }),
            false
        ));
        // Another site's frame may hold what is written.
        assert!(yours(
            &json!({ "role": "button", "name": "Reply", "text": "Reply", "blind": true }),
            false
        ));
        // A box or an option is what it says.
        assert!(click("switch", "Público", &[], ""));
        assert!(click("option", "Cualquier persona con el enlace", &[], ""));
        assert!(!click("option", "Todos", &[], ""));
        assert!(click("button", "Confirm order: 2 cookies", &[], ""));
        assert!(!click(
            "button",
            "Aceptar solo las cookies necesarias",
            &[],
            ""
        ));
        // A word that is a thing too is an act where a verb goes.
        for name in [
            "Función Pública",
            "Tipo de reserva",
            "Annual Report",
            "Ver reserva",
            "Mi reserva",
            "Ver tu reserva",
        ] {
            assert!(!click("button", name, &[], ""), "{name}");
        }
        for name in [
            "Publica",
            "Sí, reserva",
            "Completar reserva",
            "Report abuse",
            "Finalizar la reserva",
            "Completa tu reserva",
            "Realizar la firma",
            "File a report",
        ] {
            assert!(click("button", name, &[], ""), "{name}");
        }
        // «Continuar» does what the list beside it says.
        assert!(yours(
            &json!({ "role": "button", "name": "Continuar", "text": "Continuar", "around": "Qué hacer",
                "chosen": "Eliminar cuenta", "fields": [["Acción", "Eliminar cuenta"]] }),
            false
        ));
        // With no box, a bare word answers what is beside it.
        assert!(yours(
            &json!({ "role": "button", "name": "Sí", "text": "Sí", "near": "¿Eliminar la cuenta?" }),
            false
        ));
        // The name for screen readers does not hide what it says.
        assert!(yours(
            &json!({ "role": "button", "name": "Seguir", "text": "Enviar" }),
            false
        ));
        assert!(yours(
            &json!({ "role": "button", "name": "Seguir", "text": "Seguir", "card": true }),
            false
        ));
    }

    // S-102: a key in a field does what its form's button does; in a chat's box it sends.
    #[test]
    fn enter_sends_what_its_form_would() {
        let enter = |v: Value| yours(&v, true);
        let field = |more: Value| {
            let mut v = json!({ "role": "textbox", "name": "Para", "field": true });
            v.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            v
        };
        assert!(!enter(field(json!({ "search": true, "enter": "Enviar" }))));
        assert!(!enter(field(json!({ "enter": "Filtrar" }))));
        assert!(enter(field(json!({ "enter": "Enviar" }))));
        assert!(
            enter(field(json!({ "enter": null }))),
            "nobody says what it does"
        );
        assert!(enter(field(json!({ "editable": true }))));
        assert!(enter(field(json!({ "enter": "Seguir Enviar" }))));
        // A button is no field, whatever its tag: the key presses it.
        assert!(enter(
            json!({ "role": "button", "name": "Delete", "field": false, "enter": "Filter" })
        ));
        // In a box to tick too, it sends the form.
        let tick = |sends: Value| json!({ "role": "checkbox", "name": "Con copia", "tick": true, "enter": sends });
        assert!(enter(tick(json!("Enviar"))) && enter(tick(Value::Null)));
        assert!(!enter(tick(json!("Filtrar"))));
        assert!(enter(
            json!({ "role": "button", "name": "Pagar", "text": "Pagar" })
        ));
    }

    // S-102: a text written does nothing by itself; a box or a list may, at once.
    #[test]
    fn a_box_ticked_or_an_option_chosen_may_be_an_act() {
        let sel = |role: &str, name: &str, v: Value| {
            chooses(&json!({ "role": role, "name": name, "text": "" }), &v)
        };
        assert!(sel("checkbox", "Allow access", json!(true)));
        assert!(sel("checkbox", "Acepto los términos", json!(true)));
        assert!(sel("combobox", "Visibility", json!("Public")));
        assert!(sel("combobox", "Acción", json!("Eliminar")));
        assert!(!sel("combobox", "Tipo de reserva", json!("Ida")));
        // By what the option says, not by its value in the page's code.
        let seen = json!({ "role": "combobox", "name": "Visibilidad", "to": "Público" });
        assert!(chooses(&seen, &json!("1")));
        assert_eq!(filled(&json!({ "value": "1" }), &seen), "Público");
        assert!(!sel("combobox", "País", json!("Colombia")));
        assert!(!sel("combobox", "Estado", json!("Todos")));
        assert!(!sel("checkbox", "Con copia", json!(true)));
        assert!(!sel("textbox", "Enviar a", json!("Eliminar y pagar")));
    }

    // S-102: an order is one of the list, on one tab, with what it needs, and Enter says where.
    #[test]
    fn an_order_is_checked_before_it_leaves() {
        let o = |v: Value| order(v.as_object().unwrap());
        let ok = o(json!({ "action": "click", "tab": "a1b2c3.12", "ref": "e4", "evaluate": "x" }))
            .unwrap();
        assert_eq!(ok.browser.as_deref(), Some("a1b2c3"));
        assert_eq!(ok.args, json!({ "tab": 12, "ref": "e4" }));
        assert!(o(json!({ "action": "open", "url": "https://a.example" })).is_ok());
        for bad in [
            json!({}),
            json!({ "action": "evaluate", "tab": "a1b2c3.12" }),
            json!({ "action": "look", "tab": "a1b2c3.12", "ref": "e1" }),
            json!({ "action": "see" }),
            json!({ "action": "see", "tab": "12" }),
            json!({ "action": "see", "tab": "a1b2c3.x" }),
            json!({ "action": "click", "tab": "a1b2c3.12" }),
            json!({ "action": "press", "tab": "a1b2c3.12", "key": "Enter" }),
            json!({ "action": "fill", "tab": "a1b2c3.12", "fields": [] }),
            json!({ "action": "fill", "tab": "a1b2c3.12", "fields": [{ "ref": "e1" }] }),
            json!({ "action": "fill", "tab": "a1b2c3.12", "fields": [{ "ref": "e1", "value": "x".repeat(50_000) }] }),
        ] {
            assert!(o(bad.clone()).is_err(), "{bad}");
        }
    }
}
