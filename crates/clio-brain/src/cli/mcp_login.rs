//! Signing in to a remote MCP server (spec `2026-11-28-remote-mcp-design.md`, sections 3 and 4):
//! the person approves it in their browser, or types its key in Clio's box. Clio opens it on the
//! chat's screen by herself when a turn that added, called or asked for a server that waits ends
//! (`open`), and the person can start one too (`/mcp login <name>` in the chat, `clio mcp login
//! <name>` at the terminal). Never the model's to see: no tool reaches here, the address to open
//! goes to the person's screen only (never the conversation, the session or the action log), and
//! nothing the authorization server says reaches the person but in Clio's own words.
//!
//! An OAuth server: Clio's bridge `sign-in` (reaching the approved registration endpoint's host
//! only, or nothing when the client is the person's or a registration is kept) gives the address
//! to open, the `state` and the code verifier, which live in this process's memory only; the
//! person's browser comes back to `http://127.0.0.1:47823/callback` (Clio listens there, five
//! minutes, for the one request with that `state`), or the person pastes the address it stopped
//! at; Clio checks the `state` herself, then the bridge's `token` (reaching the approved token
//! endpoint's host only) redeems the code. The tokens and the registration go to the vault:
//! `mcp-<name>-access` bound to `mcp:<address's host>`, `mcp-<name>-refresh` and `mcp-<name>-client`
//! (id and secret, one value) to `mcp:<token endpoint's host>`. Then the bridge lists the tools
//! with the token and the server turns on. A fixed key (Ruling J) is asked for again in the secret
//! box, in place of the one kept. `logout` forgets them.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use clio_toolhost::mcp::remote::{self, RemoteAuth};
use clio_toolhost::mcp::{self as m, Manifest};
use clio_toolhost::services::host_of;
use clio_vault::SecretValue;
use serde_json::{Value, json};

use super::Res;
use super::home::Dirs;
use super::mcp_servers::{Port, root, set_on_by};
use super::tui::sanitize;

/// The redirect's port: Clio's, fixed (a client registered by hand lists the address exactly).
pub const REDIRECT_PORT: u16 = remote::REDIRECT_PORT;
/// How long Clio waits for the browser, or for the person's answer in a box.
pub const WAIT: Duration = Duration::from_secs(300);
/// What the listener reads of a request at most, and how long one request may take.
const MAX_REQUEST: usize = 8192;
const PER_REQUEST: Duration = Duration::from_secs(5);
/// The id of a box a sign-in asks in (the chat's secret box), never a pending request's.
pub const ASK_ID: &str = "mcp-login-";

/// The address the authorization server sends the browser back to.
pub fn redirect_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

/// How the redirect comes back: to Clio's listener, or pasted by the person (a browser on another
/// machine, or the port taken).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Listen,
    Pasted,
}

/// What a box asks: a name, where the value goes, and why (the secret box's three rows).
pub type Asked<'a> = (&'a str, &'a str, &'a str);

/// The person's side of a sign-in: `show` puts a note (with the address to open) on their screen
/// and opens it in the browser where there is one; `ask` asks them in the secret box (`None`: they
/// declined, or typed nothing).
pub struct Person<'a> {
    pub show: &'a mut dyn FnMut(&str, &str),
    pub ask: &'a mut dyn FnMut(Asked<'_>) -> Option<SecretValue>,
    /// The kind of the sign-in's failure (`bridge`'s, or `wrong-address`; empty: another), for the
    /// page, which says each in words of its own: Clio's are for the terminal and the chat.
    pub kind: String,
    /// The page's address for a sign-in that comes back by Clio's own redirect page
    /// (`remote::Shared`), when nothing listens; none: the person pastes it.
    pub back: Option<String>,
}

/// `login`'s words (`mcp_args::parse_login`) signed in through `person`: what the person is told
/// (the fixed lines of what was typed and not used first).
pub fn run<S: AsRef<str>>(d: &Dirs, words: &[S], person: &mut Person) -> Res<String> {
    run_at(
        &Port::new(d.clone(), None)?,
        words,
        person,
        (REDIRECT_PORT, WAIT),
    )
}

/// `run`, through `port`, listening on `at` for `wait` (`login_at`).
fn run_at<S: AsRef<str>>(
    port: &Port,
    words: &[S],
    person: &mut Person,
    at: (u16, Duration),
) -> Res<String> {
    let l = super::mcp_args::parse_login(words)?;
    let said = login_at(
        port,
        &l.name,
        l.client_id.as_deref(),
        l.callback_port,
        l.way,
        person,
        at,
    )?;
    Ok(l.notes.iter().map(|n| format!("{n}\n")).collect::<String>() + &said)
}

/// The person signs in to remote server `name` (`client`: the id of one they registered there,
/// else the one remembered from `add`, else the kept registration, else Dynamic Client
/// Registration; `callback`: the port of that client's redirect, else the one remembered, else
/// Clio's), or types its fixed key again; the tokens or the key go to the vault and the server
/// turns on once the bridge lists its tools with them. What the person is told.
/// Listening on `127.0.0.1:at` (`0`: a port the system picks; else Clio's, `REDIRECT_PORT`) for
/// `wait`, unless a client registered by hand has its own port.
pub(super) fn login_at(
    port: &Port,
    name: &str,
    client: Option<&str>,
    callback: Option<u16>,
    way: Way,
    person: &mut Person,
    (at, wait): (u16, Duration),
) -> Res<String> {
    let mf = m::current_manifest(&root(&port.dirs), name)
        .ok_or_else(|| format!("there is no MCP server «{}»", sanitize::line(name)))?;
    let r = mf
        .remote
        .as_ref()
        .ok_or_else(|| format!("«{name}» is not a remote server: it has no sign-in"))?;
    // What comes of it is kept there: an answer that could not be kept is not asked for.
    super::vault::open_now(&port.dirs)?;
    match &r.auth {
        RemoteAuth::None => Err(format!("«{name}» signs in with nothing")),
        RemoteAuth::Oauth => {
            // Ruling K: another port only for a client registered by hand.
            let client = client.or(r.client_id.as_deref());
            let at = match (callback.or(r.callback_port), client) {
                (Some(p), Some(_)) => p,
                (Some(_), None) => return Err(super::mcp_args::CALLBACK_NEEDS_CLIENT.into()),
                (None, _) => at,
            };
            if client.is_none()
                && let Some(said) = adopt(port, &mf)?
            {
                return Ok(said);
            }
            oauth(port, &mf, client, way, person, (at, wait))
        }
        _ if client.is_some() || callback.is_some() => {
            Err(format!("«{name}» signs in with a fixed key, not a client"))
        }
        _ => key(port, &mf, person),
    }
}

/// Ruling J: the fixed key of `mf`, asked for in the box, in place of the one the vault keeps.
fn key(port: &Port, mf: &Manifest, person: &mut Person) -> Res<String> {
    let name = &mf.name;
    let c = remote::credential(mf).ok_or("it has no key")?;
    let dest = format!("mcp:{}", c.host);
    let why = format!(
        "The key of the remote MCP server «{name}»: it is sent only to {}, never shown to Clio's model. It takes the place of the one kept.",
        c.host
    );
    let v = (person.ask)((&c.name, &dest, &why))
        .filter(|v| !v.expose().is_empty())
        .ok_or("no key was typed: nothing changed")?;
    super::vault::replace(&port.dirs, &c.name, &dest, &v)?;
    act(
        &port.dirs,
        ("person", "done"),
        &format!("{name} (hosts: {})", c.host),
    );
    Ok(
        match super::mcp_look::turn_on(port, mf, remote::KEY_FAILED) {
            Some(on) => format!("its key is in the vault: {on}"),
            None => format!(
                "its key is in the vault, but Clio's bridge could not list the tools of «{name}» with it (/mcp logs {name} says why): it stays off"
            ),
        },
    )
}

/// An OAuth server's sign-in, end to end.
fn oauth(
    port: &Port,
    mf: &Manifest,
    given: Option<&str>,
    way: Way,
    person: &mut Person,
    (at, wait): (u16, Duration),
) -> Res<String> {
    let (d, name) = (&port.dirs, mf.name.as_str());
    let r = mf.remote.as_ref().ok_or("it is not a remote server")?;
    let shared = match given {
        Some(_) => None,
        None => with_shared(d, mf)?,
    };
    let o = match &shared {
        Some((_, o)) => o,
        None => r.oauth.as_ref().ok_or(NOT_APPROVED)?,
    };
    let end = |k: &str| o[k].as_str().filter(|e| !e.is_empty());
    let (authorize, token_end) = end("authorization_endpoint")
        .zip(end("token_endpoint"))
        .ok_or(NOT_APPROVED)?;
    let token_net = remote::network_of(token_end).ok_or(NOT_APPROVED)?;
    let token_host = host_of(&token_net).to_owned();
    let auth_host = remote::network_of(authorize).unwrap_or_default();
    let server_host = host_of(mf.network.first().ok_or(NOT_APPROVED)?).to_owned();
    let client_name = remote::vault_name(name, "client");
    // The client: the one the person registered, else the registration kept, else Clio's own of
    // its family, else none (the bridge registers one).
    let (client, kept) = match given {
        Some(id) => {
            let why = format!(
                "The secret of the client {id} you registered at {auth_host} for «{name}», if it has one (Esc: it has none). It is sent only to {token_host}."
            );
            let secret =
                (person.ask)((&format!("client {id}"), &format!("mcp:{token_host}"), &why))
                    .filter(|s| !s.expose().is_empty());
            let mut c = json!({ "id": id });
            if let Some(s) = &secret {
                c["secret"] = json!(s.expose());
            }
            (c, false)
        }
        None if let Some((s, _)) = &shared => (json!({ "id": s.id }), true),
        None => match kept_client(d, &client_name, r.family.as_ref(), &token_host)? {
            Some(v) => (
                serde_json::from_str::<Value>(v.expose())
                    .ok()
                    .filter(|c| c["id"].is_string())
                    .unwrap_or(Value::Null),
                true,
            ),
            None => (Value::Null, false),
        },
    };
    // The port first: one that is taken is said before anything starts.
    let listener = match way {
        Way::Listen => Some(bind(name, at)?),
        Way::Pasted => None,
    };
    let at = listener
        .as_ref()
        .and_then(|l| l.local_addr().ok())
        .map_or(at, |a| a.port());
    // By Clio's own redirect page, the browser is sent on to the listener, or to the page.
    let (redirect, back) = match &shared {
        Some((s, _)) => (
            s.redirect.to_owned(),
            match way {
                Way::Listen => Some(redirect_url(at)),
                Way::Pasted => person.back.clone(),
            },
        ),
        None => (redirect_url(at), None),
    };
    // A registration reaches the approved registration endpoint's host; with a client, nothing.
    let network: Vec<String> = if client.is_null() {
        end("registration_endpoint")
            .and_then(remote::network_of)
            .into_iter()
            .collect()
    } else {
        vec![]
    };
    let kept = kept && !client.is_null();
    // A family's sign-in is its profile's: every member's scopes, hinted to its account.
    let members = family_members(d, mf);
    let mut asked = o.clone();
    if let Some(f) = &r.family {
        // Every scope of the family the catalog lists: a server of it added later signs in with
        // this sign-in (`adopt`), not another.
        let listed: Vec<String> = clio_toolhost::catalog::family(&f.name)
            .into_iter()
            .filter_map(|e| e.remote?.family)
            .flat_map(|f| f.scopes)
            .collect();
        let mut scopes: Vec<&str> = members
            .iter()
            .filter_map(|m| m.remote.as_ref()?.family.as_ref())
            .flat_map(|f| f.scopes.iter().map(String::as_str))
            .chain(listed.iter().map(String::as_str))
            .collect();
        scopes.sort_unstable();
        scopes.dedup();
        let mut params = json!(f.authorize_params);
        if let Some(a) = &f.account {
            params["login_hint"] = json!(a);
        }
        asked["scopes"] = json!(scopes);
        asked["authorize_params"] = params;
    }
    let req = json!({"url": r.url, "redirect_url": redirect, "oauth": asked, "client": client,
        "back": back});
    let signed = bridge(
        port,
        name,
        "sign-in",
        &req,
        &network,
        &auth_host,
        &mut person.kind,
    )?;
    let state = signed["state"].as_str().unwrap_or_default().to_owned();
    let verifier = SecretValue::new(signed["code_verifier"].as_str().unwrap_or_default().into());
    let client = signed["client"].clone();
    let address = signed["authorize_url"].as_str().unwrap_or_default();
    // The address to open is the approved authorization endpoint's, exactly (scheme, host, port,
    // path), with its parameters: anything else is not shown.
    let base = |u: &str| u.split(['?', '#']).next().unwrap_or("").to_owned();
    if state.is_empty()
        || verifier.expose().is_empty()
        || !client["id"].is_string()
        || base(address) != base(authorize)
        || !address[base(address).len()..].starts_with('?')
    {
        m::log_event(
            &root(d),
            name,
            "sign-in",
            "refused",
            &sanitize::line(&format!("its address to open is not on {auth_host}")),
        );
        return Err(format!(
            "Clio's bridge gave an address to open that is not the authorization endpoint you approved ({auth_host}): nothing was shown and nothing was stored"
        ));
    }
    (person.show)(&note(name, &auth_host, address, way, &redirect), address);
    let callback = match listener {
        Some(l) => listen(&l, (name, at), &state, (wait, PER_REQUEST))?,
        None => {
            let why = format!(
                "Paste the whole address the browser ended on after you signed in to «{name}» (it starts with {redirect}; the page may not load): it holds the sign-in's code, which Clio uses once."
            );
            let v = (person.ask)((
                "the address the browser stopped at",
                &format!("Clio's sign-in to «{name}», once (it is not kept)"),
                &why,
            ))
            .ok_or("nothing was pasted: nothing was stored")?;
            pasted(&v, &redirect, &state).inspect_err(|_| person.kind = "wrong-address".into())?
        }
    };
    if param(callback.expose(), "code").is_none_or(str::is_empty) {
        return Err(format!(
            "the sign-in at {auth_host} did not finish (no code came back: it may have been declined): nothing was stored"
        ));
    }
    let req = json!({"url": r.url, "redirect_url": redirect, "oauth": o, "client": client,
        "code_verifier": verifier.expose(), "callback": callback.expose()});
    let tokens = bridge(
        port,
        name,
        "token",
        &req,
        std::slice::from_ref(&token_net),
        &token_host,
        &mut person.kind,
    )?;
    let secret = |k: &str| {
        tokens[k]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(|t| SecretValue::new(t.to_owned()))
    };
    let access = secret("access_token")
        .ok_or_else(|| format!("{token_host} gave no access token: nothing was stored"))?;
    let keep_for = |who: &str, what: &str, host: &str, v: &SecretValue| {
        super::vault::replace(d, &remote::vault_name(who, what), &format!("mcp:{host}"), v)
    };
    let keep = |what: &str, host: &str, v: &SecretValue| keep_for(name, what, host, v);
    let stored = (|| {
        for m in &members {
            let host = m
                .network
                .first()
                .map_or(server_host.as_str(), |n| host_of(n));
            keep_for(&m.name, "access", host, &access)?;
            match secret("refresh_token") {
                Some(t) => keep_for(&m.name, "refresh", &token_host, &t)?,
                None => {
                    super::vault::forget(d, &remote::vault_name(&m.name, "refresh"))?;
                }
            }
        }
        if !kept {
            let mut c = json!({ "id": client["id"] });
            if let Some(s) = client["secret"].as_str() {
                c["secret"] = json!(s);
            }
            keep("client", &token_host, &SecretValue::new(c.to_string()))?;
        }
        Ok::<_, String>(())
    })();
    stored.map_err(|e| {
        format!("the vault did not keep what the sign-in gave ({e}): sign in again")
    })?;
    super::round::first_look(d, super::now_ms());
    // Best effort: if it fails, the expiry kept is the last token's, so a start may renew early
    // or be refused once and renew; `turn_on` below needs the same state and fails as well.
    let _ = super::mcp_look::credential_changed(&root(d), name, tokens["expires_in"].as_u64());
    act(
        d,
        ("person", "done"),
        &format!("{name} (hosts: {})", hosts(mf, Some(o))),
    );
    // The rest of the profile signed in with it: each turns on with its own copy of the tokens.
    let mut others = String::new();
    for m in members.iter().filter(|m| m.name != name) {
        let _ =
            super::mcp_look::credential_changed(&root(d), &m.name, tokens["expires_in"].as_u64());
        others += &match super::mcp_look::turn_on(port, m, remote::SIGN_IN_FAILED) {
            Some(on) => format!("\n«{}», signed in with it: {on}", m.name),
            None => format!(
                "\n«{}» signed in with it, but Clio's bridge could not list its tools (/mcp logs {} says why): it stays off",
                m.name, m.name
            ),
        };
    }
    let said = match super::mcp_look::turn_on(port, mf, remote::SIGN_IN_FAILED) {
        Some(on) => format!("signed in, and the tokens are in the vault: {on}"),
        None => format!(
            "signed in, and the tokens are in the vault, but Clio's bridge could not list the tools of «{name}» with them (/mcp logs {name} says why): it stays off"
        ),
    };
    Ok(said + &others)
}

/// Clio's own client of `mf`'s family (`mcp_client_file::shared`) and what was approved of its
/// sign-in with the token endpoint of that client, when neither `mf` nor its family has one of the
/// person's: theirs always goes first.
fn with_shared(d: &Dirs, mf: &Manifest) -> Res<Option<(remote::Shared, Value)>> {
    let Some((r, f)) = mf
        .remote
        .as_ref()
        .and_then(|r| Some((r, r.family.as_ref()?)))
    else {
        return Ok(None);
    };
    let Some(s) = super::mcp_client_file::shared(&f.name).filter(|_| r.client_id.is_none()) else {
        return Ok(None);
    };
    let mut o = r.oauth.clone().ok_or(NOT_APPROVED)?;
    let host = |u: &str| remote::network_of(u).map(|n| host_of(&n).to_owned());
    let own = o["token_endpoint"]
        .as_str()
        .and_then(host)
        .ok_or(NOT_APPROVED)?;
    let client_name = remote::vault_name(&mf.name, "client");
    if kept_client(d, &client_name, Some(f), &own)?.is_some() {
        return Ok(None);
    }
    o["token_endpoint"] = json!(s.token);
    o["discovery"]["authorizationServerMetadata"]["token_endpoint"] = json!(s.token);
    if let Some(hosts) = o["hosts"].as_array_mut() {
        hosts.push(json!(host(s.token).ok_or(NOT_APPROVED)?));
    }
    Ok(Some((s, o)))
}

/// Whether the sign-in of server `name` comes back by Clio's own redirect page, so to the page of
/// hers it began in, wherever the browser is.
pub fn returns(d: &Dirs, name: &str) -> bool {
    m::current_manifest(&root(d), name)
        .is_some_and(|mf| with_shared(d, &mf).is_ok_and(|s| s.is_some()))
}

/// The client server `name` signs in with: its own kept registration, else its family's (the one
/// the person's console downloaded, kept once for every member).
fn kept_client(
    d: &Dirs,
    client_name: &str,
    family: Option<&remote::Family>,
    token_host: &str,
) -> Res<Option<SecretValue>> {
    match super::vault::value(d, client_name, "mcp", token_host)? {
        Some(v) => Ok(Some(v)),
        None => match family {
            Some(f) => {
                super::vault::value(d, &remote::family_client_name(&f.name), "mcp", token_host)
            }
            None => Ok(None),
        },
    }
}

/// A family server whose profile signed in already: it takes the profile's refresh token, renews
/// it for itself and turns on, with nothing shown to the person. `None` when no server of its
/// profile has one, or what that sign-in granted does not cover this server's scopes (it then
/// signs in as any other).
fn adopt(port: &Port, mf: &Manifest) -> Res<Option<String>> {
    let d = &port.dirs;
    let Some((f, o)) = mf
        .remote
        .as_ref()
        .and_then(|r| Some((r.family.as_ref()?, r.oauth.as_ref()?)))
    else {
        return Ok(None);
    };
    let shared = with_shared(d, mf)?;
    let o = shared.as_ref().map_or(o, |(_, o)| o);
    let Some(token_host) = o["token_endpoint"]
        .as_str()
        .and_then(remote::network_of)
        .map(|n| host_of(&n).to_owned())
    else {
        return Ok(None);
    };
    let mut kept = None;
    for m in family_members(d, mf).iter().filter(|m| m.name != mf.name) {
        kept = super::vault::value(
            d,
            &remote::vault_name(&m.name, "refresh"),
            "mcp",
            &token_host,
        )?;
        if kept.is_some() {
            break;
        }
    }
    let Some(refresh) = kept else {
        return Ok(None);
    };
    let name = mf.name.as_str();
    super::vault::replace(
        d,
        &remote::vault_name(name, "refresh"),
        &format!("mcp:{token_host}"),
        &refresh,
    )?;
    // A token response without `scope` granted what was asked (RFC 6749 §5.1).
    let covers = |granted: &str| {
        let g: Vec<&str> = granted.split_whitespace().collect();
        f.scopes.iter().all(|s| g.contains(&s.as_str()))
    };
    match renew(port, mf) {
        Ok(granted) if granted.as_deref().is_none_or(covers) => {}
        _ => {
            forget_sign_in(d, mf)?;
            return Ok(None);
        }
    }
    act(
        d,
        ("person", "done"),
        &format!("{name} (hosts: {})", hosts(mf, Some(o))),
    );
    Ok(Some(
        match super::mcp_look::turn_on(port, mf, remote::SIGN_IN_FAILED) {
            Some(on) => format!("signed in with its profile's sign-in: {on}"),
            None => format!(
                "signed in with its profile's sign-in, but Clio's bridge could not list the tools of «{name}» with it (/mcp logs {name} says why): it stays off"
            ),
        },
    ))
}

/// `due`, with one server of each family profile: one sign-in turns on the rest of it.
pub fn one_per_profile(d: &Dirs, due: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    due.into_iter()
        .filter(|n| {
            m::current_manifest(&root(d), n)
                .and_then(|mf| mf.remote?.family)
                .is_none_or(|f| seen.insert((f.name, f.profile)))
        })
        .collect()
}

/// The servers that sign in with `mf`: itself, and with a family the other members of its
/// profile (same family, same profile, same token endpoint), each as installed.
pub(super) fn family_members(d: &Dirs, mf: &Manifest) -> Vec<Manifest> {
    let Some((f, o)) = mf
        .remote
        .as_ref()
        .and_then(|r| Some((r.family.as_ref()?, r.oauth.as_ref()?)))
    else {
        return vec![mf.clone()];
    };
    let same = |m: &Manifest| {
        m.remote.as_ref().is_some_and(|r| {
            r.auth == RemoteAuth::Oauth
                && r.family
                    .as_ref()
                    .is_some_and(|g| g.name == f.name && g.profile == f.profile)
                && r.oauth
                    .as_ref()
                    .is_some_and(|p| p["token_endpoint"] == o["token_endpoint"])
        })
    };
    let mut v = vec![mf.clone()];
    v.extend(
        m::names(&root(d))
            .into_iter()
            .filter(|n| *n != mf.name)
            .filter_map(|n| m::current_manifest(&root(d), &n))
            .filter(same),
    );
    v
}

/// Remote server `name` and the others its sign-in turns on with it (`family_members`), by name.
pub fn profile_of(d: &Dirs, name: &str) -> Vec<String> {
    m::current_manifest(&root(d), name).map_or_else(
        || vec![name.to_owned()],
        |mf| family_members(d, &mf).into_iter().map(|m| m.name).collect(),
    )
}

/// `profile_of`, those that are on now, and `name` first whatever it is: what a sign-in of `name`
/// that ended is told of (`SignIns::ended`), once for all of them.
pub fn on_with(d: &Dirs, name: &str) -> Vec<String> {
    let mut all = profile_of(d, name);
    all.retain(|n| n == name || is_on(d, n));
    all
}

/// The hosts of remote server `mf`'s sign-in, for the action log: its own, and those of `oauth`,
/// its authorization server's (none for a fixed key).
fn hosts(mf: &Manifest, oauth: Option<&Value>) -> String {
    let mut hosts: Vec<String> = mf.network.iter().map(|n| host_of(n).to_owned()).collect();
    if let Some(o) = oauth {
        hosts.extend(
            o["hosts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
    }
    hosts.sort();
    hosts.dedup();
    hosts.join(", ")
}

const NOT_APPROVED: &str =
    "what was approved of its sign-in does not read: remove it and propose it again";

/// The note with the address to open: on the person's screen only.
fn note(name: &str, host: &str, address: &str, way: Way, redirect: &str) -> String {
    let address = sanitize::line(address);
    match way {
        Way::Listen => format!(
            "Sign in to «{name}» at {host}: open this address (Clio opened your browser where it could). Clio waits {} minutes for the browser to come back to {redirect}; with the browser on another machine: /mcp login {name} --no-browser.\n{address}",
            WAIT.as_secs() / 60
        ),
        Way::Pasted => format!(
            "Sign in to «{name}» at {host}: open this address in a browser, and paste in the box the whole address it ends on (it starts with {redirect}; the page may not load).\n{address}"
        ),
    }
}

/// One start of the bridge as `mode` (`sign-in`, `token`), reaching `network` only, `request` on
/// its input; its answer. Its failure in Clio's words (`host`: the one it reached), its own (and
/// the authorization server's) in the server's log, cleaned; the bridge's kind of it in `failed`.
fn bridge(
    port: &Port,
    name: &str,
    mode: &str,
    request: &Value,
    network: &[String],
    host: &str,
    failed: &mut String,
) -> Res<Value> {
    bridge_said(port, name, mode, request, network, host).map_err(|(kind, words)| {
        *failed = kind;
        words
    })
}

/// `bridge`, a failure with the bridge's kind of it too (`timeout`; empty when it gave no answer).
fn bridge_said(
    port: &Port,
    name: &str,
    mode: &str,
    request: &Value,
    network: &[String],
    host: &str,
) -> Result<Value, (String, String)> {
    let root = root(&port.dirs);
    let mut line = format!("{request}\n");
    let ran = super::mcp_look::run(port, name, mode, &line, network);
    clio_vault::wipe(&mut line);
    let mut ran = ran.map_err(|e| (String::new(), e))?;
    let answer: Option<Value> = ran
        .stdout
        .lines()
        .last()
        .and_then(|l| serde_json::from_str(l).ok())
        .filter(Value::is_object);
    clio_vault::wipe(&mut ran.stdout);
    if ran.timed_out {
        m::log_event(&root, name, mode, "failed", "the bridge ran out of time");
        return Err((
            "timeout".into(),
            format!("{host} did not answer Clio's bridge in time: nothing was stored"),
        ));
    }
    // The bridge strikes what it was given from its own lines only: Clio strikes every secret of
    // this start's input (plain and encoded) from what it says before any of it is kept.
    let scrub = clio_vault::Scrubber::default();
    let callback = request["callback"].as_str().unwrap_or_default();
    for (what, s) in [
        ("code_verifier", request["code_verifier"].as_str()),
        ("refresh_token", request["refresh_token"].as_str()),
        ("client_secret", request["client"]["secret"].as_str()),
        ("code", param(callback, "code")),
        ("callback", Some(callback)),
    ] {
        scrub.add(what, s.unwrap_or_default());
    }
    let Some(v) = answer else {
        let mut said = scrub.scrub(&ran.stderr);
        clio_vault::wipe(&mut ran.stderr);
        let tail: String = said.chars().rev().take(400).collect();
        clio_vault::wipe(&mut said);
        let tail: String = tail.chars().rev().collect();
        m::log_event(&root, name, mode, "failed", &sanitize::line(&tail));
        return Err((
            String::new(),
            format!(
                "Clio's bridge failed signing in to «{name}»: nothing was stored (/mcp logs {name} says why)"
            ),
        ));
    };
    if ran.code == Some(0) && v.get("error").is_none() {
        return Ok(v);
    }
    let kind = v["error"]["kind"].as_str().unwrap_or("");
    let detail = v["error"]["detail"].as_str().unwrap_or("");
    m::log_event(
        &root,
        name,
        mode,
        "failed",
        &sanitize::line(&scrub.scrub(&format!("{kind}: {detail}"))),
    );
    let words = match kind {
        "no-registration" => format!(
            "«{name}» signs in at {host}, which takes no registration from Clio: register a client there yourself, with the redirect address {}, and sign in with /mcp login {name} --client-id <its id> (its secret, if it has one, is asked in the box)",
            redirect_url(REDIRECT_PORT)
        ),
        "no-pkce" => format!(
            "{host} does not offer PKCE with S256, which Clio needs to sign in: nothing was stored"
        ),
        "host-not-approved" | "issuer-mismatch" => format!(
            "the authorization server is not the one you approved for «{name}» (another host or issuer): nothing was sent and nothing was stored; if it moved, remove the server and propose it again"
        ),
        "unreachable" => format!("Clio could not reach {host}: nothing was stored"),
        "refused" => {
            format!("{host} refused the sign-in: nothing was stored (/mcp logs {name} says why)")
        }
        _ => format!(
            "Clio's bridge could not sign in to «{name}»: nothing was stored (/mcp logs {name} says why)"
        ),
    };
    Err((kind.to_owned(), words))
}

/// Clio's listener on `127.0.0.1:at`, or why not (the port taken: the pasted way).
fn bind(name: &str, at: u16) -> Res<TcpListener> {
    TcpListener::bind(("127.0.0.1", at)).map_err(|e| match e.kind() {
        std::io::ErrorKind::AddrInUse => format!(
            "Clio's sign-in address 127.0.0.1:{at} is taken (another sign-in, or another program): sign in with /mcp login {name} --no-browser and paste the address the browser stops at; nothing was started"
        ),
        _ => format!("Clio could not listen on 127.0.0.1:{at} ({e}): sign in with /mcp login {name} --no-browser"),
    })
}

/// The first request to `l` (`127.0.0.1:at`, for server `name`) that is `GET /callback` with exactly `state`, within
/// `wait`: its query string. Anything else is refused and the wait goes on; nothing of a request
/// is logged.
fn listen(
    l: &TcpListener,
    (name, at): (&str, u16),
    state: &str,
    (wait, per): (Duration, Duration),
) -> Res<SecretValue> {
    l.set_nonblocking(true)
        .map_err(|e| format!("Clio could not listen for the sign-in: {e}"))?;
    let until = Instant::now() + wait;
    while Instant::now() < until {
        match l.accept() {
            Ok((s, _)) => {
                // Each request has until the earlier of its own time and the wait's end.
                if let Some(q) = take(s, at, state, (Instant::now() + per).min(until)) {
                    return Ok(q);
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    Err(format!(
        "the browser did not come back within {} minutes: nothing was stored; /mcp login {name} again (--no-browser with the browser on another machine)",
        wait.as_secs().div_ceil(60)
    ))
}

const PAGE: &str = "<!doctype html><meta charset=utf-8><title>Clio</title><p>Clio has your sign-in. You can close this tab.</p>";
const REFUSED: &str = "not expected here";

/// One request to the listener: its query string when it is the redirect (`GET /callback`, host
/// `127.0.0.1:at`, exactly one `state`, `state`'s value), answered with a fixed page; else refused.
fn take(mut s: TcpStream, at: u16, state: &str, end: Instant) -> Option<SecretValue> {
    let _ = s.set_nonblocking(false);
    let mut buf = Vec::with_capacity(MAX_REQUEST);
    let mut chunk = [0u8; 1024];
    let whole = |b: &[u8]| b.windows(4).any(|w| w == b"\r\n\r\n");
    while buf.len() < MAX_REQUEST && !whole(&buf) {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || s.set_read_timeout(Some(left)).is_err() {
            break;
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n.min(MAX_REQUEST - buf.len())]),
        }
    }
    chunk.fill(0);
    let _ = s.set_write_timeout(Some(PER_REQUEST));
    // Only a whole request head counts.
    let q = whole(&buf)
        .then(|| std::str::from_utf8(&buf).ok())
        .flatten()
        .and_then(|r| callback_query(r, at))
        .filter(|q| param(q, "state") == Some(state))
        .map(|q| SecretValue::new(q.to_owned()));
    buf.fill(0);
    let (status, body, kind) = match q {
        Some(_) => ("200 OK", PAGE, "text/html; charset=utf-8"),
        None => ("400 Bad Request", REFUSED, "text/plain"),
    };
    let _ = write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    q
}

/// The query of a whole request `GET /callback?<query> HTTP/1.x` whose `Host` is `127.0.0.1:at`.
fn callback_query(req: &str, at: u16) -> Option<&str> {
    let head = req.split("\r\n\r\n").next()?;
    let mut lines = head.split("\r\n");
    let (target, version) = lines.next()?.strip_prefix("GET ")?.rsplit_once(' ')?;
    let host = format!("127.0.0.1:{at}");
    let host_ok = lines.any(|l| {
        l.split_once(':')
            .is_some_and(|(k, v)| k.eq_ignore_ascii_case("host") && v.trim() == host)
    });
    (version.starts_with("HTTP/1.") && host_ok)
        .then(|| target.strip_prefix("/callback?"))
        .flatten()
}

/// The address the person pasted (`v`), when it is the redirect with exactly `state`: its query.
fn pasted(v: &SecretValue, redirect: &str, state: &str) -> Res<SecretValue> {
    let q = v
        .expose()
        .trim()
        .strip_prefix(redirect)
        .and_then(|r| r.strip_prefix('?'))
        .map(|q| q.split('#').next().unwrap_or(""))
        .ok_or_else(|| {
            format!("that is not the address the browser stopped at (it starts with {redirect}): nothing was stored")
        })?;
    if param(q, "state") != Some(state) {
        return Err(
            "that address is not of this sign-in (its state is another): nothing was stored".into(),
        );
    }
    Ok(SecretValue::new(q.to_owned()))
}

/// The value of `key` in query `q`, when it is there exactly once.
fn param<'a>(q: &'a str, key: &str) -> Option<&'a str> {
    let mut it = q
        .split('&')
        .filter_map(|p| p.split_once('='))
        .filter(|(k, _)| *k == key)
        .map(|(_, v)| v);
    let v = it.next()?;
    it.next().is_none().then_some(v)
}

/// How long a renewal waits for another one's to end: longer than a `token` start may take.
const RENEWAL_WAIT: Duration = Duration::from_secs(super::mcp_look::LOOK_SECS + 30);

/// The server of remote server `name` refused the credential its copy started with (`since`: its
/// marker then, `mcp_look::mark`). An OAuth server's sign-in is renewed with the refresh token the
/// vault keeps (the bridge's `token`, reaching the approved token endpoint's host only, nothing
/// discovered again), one renewal at a time across the machine (`<mcp>/locks/<name>.refresh`): a
/// refresh token is often good for one use, and another `clio` that renewed it meanwhile (or the
/// person, signing in again) is enough. A new refresh token takes the old one's place; with none,
/// the old one stays. With no refresh token, or a renewal refused or not kept, it waits for the
/// person's sign-in (`needs sign-in`: the turn's note tells them); a fixed key has nothing to
/// renew and waits for the person's (`KEY_FAILED`). The authorization server's words go to the
/// server's log only, struck and cleaned. `Err`: Clio's words.
pub fn refresh(port: &Port, name: &str, since: u64) -> Res<()> {
    let (d, root) = (&port.dirs, root(&port.dirs));
    let mf = m::current_manifest(&root, name)
        .ok_or_else(|| format!("there is no MCP server «{}»", sanitize::line(name)))?;
    let auth = mf
        .remote
        .as_ref()
        .map(|r| r.auth.clone())
        .ok_or("it is not a remote server: it has no sign-in")?;
    let _lock = renewal_lock(&root, name).map_err(|e| not_now(&root, name, &e))?;
    if super::mcp_look::mark(&root, name) != since {
        return Ok(());
    }
    match auth {
        RemoteAuth::Oauth => renew(port, &mf).map(|_| ()),
        RemoteAuth::None => Err(format!("«{name}» signs in with nothing")),
        RemoteAuth::Header { .. } | RemoteAuth::Url | RemoteAuth::Bearer => Err(waits(
            d,
            name,
            remote::KEY_FAILED,
            "its server refused its key",
        )),
    }
}

/// `<mcp>/locks/<name>.refresh`, taken: waiting for another renewal of `name`, `RENEWAL_WAIT` at
/// most.
fn renewal_lock(root: &Path, name: &str) -> Res<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = root.join("locks");
    super::mkdir_private(&dir)?;
    let p = dir.join(format!("{name}.refresh"));
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&p)
        .map_err(|e| format!("{}: {e}", p.display()))?;
    if clio_toolhost::locks::try_lock(&f, false, RENEWAL_WAIT) {
        Ok(f)
    } else {
        Err(format!(
            "another renewal of its sign-in did not end within {} s",
            RENEWAL_WAIT.as_secs()
        ))
    }
}

/// `refresh` of OAuth server `mf`, under its lock.
fn renew(port: &Port, mf: &Manifest) -> Res<Option<String>> {
    let (d, name) = (&port.dirs, mf.name.as_str());
    let r = mf.remote.as_ref().ok_or("it is not a remote server")?;
    let shared = with_shared(d, mf).map_err(|e| not_now(&root(d), name, &e))?;
    let o = match &shared {
        Some((_, o)) => o,
        None => r.oauth.as_ref().ok_or(NOT_APPROVED)?,
    };
    let token_net = o["token_endpoint"]
        .as_str()
        .and_then(remote::network_of)
        .ok_or(NOT_APPROVED)?;
    let token_host = host_of(&token_net).to_owned();
    let server_host = host_of(mf.network.first().ok_or(NOT_APPROVED)?).to_owned();
    let root = root(d);
    let signed_out = |why: &str| Err(waits(d, name, remote::NEEDS_SIGN_IN, why));
    let kept = |what: &str| {
        super::vault::value(d, &remote::vault_name(name, what), "mcp", &token_host)
            .map_err(|e| not_now(&root, name, &e))
    };
    let Some(refresh) = kept("refresh")? else {
        return signed_out("no refresh token is kept");
    };
    let client_name = remote::vault_name(name, "client");
    let client = match &shared {
        Some((s, _)) => Some(json!({ "id": s.id })),
        None => kept_client(d, &client_name, r.family.as_ref(), &token_host)
            .map_err(|e| not_now(&root, name, &e))?
            .and_then(|v| serde_json::from_str::<Value>(v.expose()).ok())
            .filter(|c| c["id"].is_string()),
    };
    let Some(client) = client else {
        return signed_out("no registration is kept");
    };
    let req =
        json!({"url": r.url, "oauth": o, "client": client, "refresh_token": refresh.expose()});
    let net = std::slice::from_ref(&token_net);
    let tokens = match bridge_said(port, name, "token", &req, net, &token_host) {
        Ok(t) => t,
        // Not reached, or no answer: the sign-in may be good still, and the next call tries again.
        Err((kind, _)) if matches!(kind.as_str(), "" | "timeout" | "unreachable") => {
            return Err(not_now(&root, name, "the token endpoint did not answer"));
        }
        Err(_) => return signed_out("its sign-in could not be renewed"),
    };
    let secret = |k: &str| {
        tokens[k]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(|t| SecretValue::new(t.to_owned()))
    };
    let Some(access) = secret("access_token") else {
        return signed_out("the renewal gave no access token");
    };
    // Each forgotten before it is put: a failure leaves it waiting for a sign-in, never half signed in.
    let keep = |what: &str, host: &str, v: &SecretValue| {
        super::vault::replace(
            d,
            &remote::vault_name(name, what),
            &format!("mcp:{host}"),
            v,
        )
    };
    // A family profile's servers share one sign-in: a new refresh token is every one's (the old
    // one may be spent). shortcut: two of them renewing at once with a token that rotates leave
    // one signed out until the next sign-in; Google's does not rotate.
    let stored = keep("access", &server_host, &access).and_then(|()| {
        secret("refresh_token").map_or(Ok(()), |t| {
            family_members(d, mf).iter().try_for_each(|m| {
                super::vault::replace(
                    d,
                    &remote::vault_name(&m.name, "refresh"),
                    &format!("mcp:{token_host}"),
                    &t,
                )
            })
        })
    });
    if let Err(e) = stored {
        return signed_out(&format!("the vault did not keep the renewed sign-in: {e}"));
    }
    super::mcp_look::credential_changed(&root, name, tokens["expires_in"].as_u64())
        .map_err(|e| not_now(&root, name, &e))?;
    m::log_event(&root, name, "refresh", "ok", "");
    Ok(tokens["scope"].as_str().map(str::to_owned))
}

/// A renewal that could not be done now (the vault, the lock's file, the state, the network):
/// `detail` to the server's log, cleaned; Clio's fixed words to the caller (the model reads them).
fn not_now(root: &Path, name: &str, detail: &str) -> String {
    m::log_event(root, name, "refresh", "failed", &sanitize::line(detail));
    format!("Clio could not renew the sign-in of «{name}» now (/mcp logs {name} says why)")
}

/// Remote server `name` waits for the person (`off`: `needs sign-in`, or its key refused): turned
/// off, `why` in its log; Clio opens its sign-in or key's box when the turn ends. Clio's words.
fn waits(d: &Dirs, name: &str, off: &str, why: &str) -> String {
    m::log_event(&root(d), name, "refresh", "refused", why);
    if let Err(e) = set_on_by(d, name, false, off) {
        m::log_event(&root(d), name, "off", "failed", &e);
    }
    format!("«{name}» waits for the person's sign-in or key")
}

/// The person forgets what remote server `name` signs in with (its tokens and registration, or its
/// key): it is off until it is signed in again. What they are told.
pub fn logout(d: &Dirs, name: &str) -> Res<String> {
    let mf = m::current_manifest(&root(d), name)
        .ok_or_else(|| format!("there is no MCP server «{}»", sanitize::line(name)))?;
    let what = forget_sign_in(d, &mf)?;
    // Best effort: turned off below, a running copy stops anyway.
    let _ = super::mcp_look::credential_changed(&root(d), name, None);
    set_on_by(d, name, false, remote::needs(&mf))?;
    m::log_event(&root(d), name, "logout", "ok", "");
    act_as(d, "mcp_logout", ("person", "done"), name);
    Ok(format!(
        "«{name}» is signed out: the vault forgot its {}, and it is off until it is signed in again",
        if what.len() == 1 {
            "key"
        } else {
            "tokens and registration"
        }
    ))
}

/// The vault forgets what remote server `mf` signs in with: its tokens and registration, or its
/// key (the parts it forgot).
pub(super) fn forget_sign_in(d: &Dirs, mf: &Manifest) -> Res<&'static [&'static str]> {
    let what: &[&str] = match mf.remote.as_ref().map(|r| &r.auth) {
        Some(RemoteAuth::Oauth) => &["access", "refresh", "client"],
        Some(RemoteAuth::Header { .. } | RemoteAuth::Url | RemoteAuth::Bearer) => &["key"],
        _ => return Err(format!("«{}» signs in with nothing", mf.name)),
    };
    for w in what {
        super::vault::forget(d, &remote::vault_name(&mf.name, w))?;
    }
    Ok(what)
}

/// The action log's line of a sign-in: who (`by`: the person, or the model that had Clio open
/// it) and how it went, the server and hosts; never an address or a code.
fn act(d: &Dirs, by: (&str, &str), what: &str) {
    act_as(d, "mcp_login", by, what);
}

fn act_as(d: &Dirs, tool: &str, (who, outcome): (&str, &str), what: &str) {
    if let Err(e) = clio_toolhost::host::log_line(
        &super::pending::state(d),
        who,
        who,
        tool,
        what,
        tool == "mcp_login",
        outcome,
        "mcp/login",
        None,
    ) {
        eprintln!("clio: the action log lost a line: {e}");
    }
}

/// Remote server `name` is off waiting for its sign-in or its key (`remote::waits`).
pub fn waits_now(d: &Dirs, name: &str) -> bool {
    let root = root(d);
    m::current_manifest(&root, name).is_some_and(|mf| mf.remote.is_some())
        && super::skills::record(&root, name)
            .and_then(|r| r.off)
            .is_some_and(|off| remote::waits(&off).is_some())
}

/// Remote server `name` waits (`waits_now`) and its sign-in can start: one whose family has no
/// client kept (`mcp_client_file::lacks`) could only fail.
pub fn can_start(d: &Dirs, name: &str) -> bool {
    waits_now(d, name) && !super::mcp_client_file::installed_lacks(d, name)
}

/// Server `name` is on.
pub fn is_on(d: &Dirs, name: &str) -> bool {
    super::skills::record(&root(d), name).is_some_and(|r| r.enabled)
}

/// The box asking the person for remote server `name`'s key is open already (the one its approval
/// left, `mcp_look::ask_key`).
pub fn key_box_open(d: &Dirs, name: &str) -> bool {
    super::pending::waiting(d).iter().any(|p| {
        clio_toolhost::pending::secret_of(p).is_some() && p.args["server"].as_str() == Some(name)
    })
}

/// What the model is told when a sign-in that it waited for ended with these servers on (`on_with`).
pub fn signed_words(names: &[impl AsRef<str>]) -> String {
    let all: Vec<_> = names.iter().map(|n| format!("«{}»", n.as_ref())).collect();
    let (who, are, its) = match all.as_slice() {
        [first @ .., last] if !first.is_empty() => {
            (format!("{} and {last}", first.join(", ")), "are", "their")
        }
        one => (one.concat(), "is", "its"),
    };
    format!(
        "{who} {are} signed in and on: the person approved it, and mcp_tools lists {its} tools. Go on with the person's request now; if {who} {are} their mail, calendar or files, with your first look at them."
    )
}

/// What the model is told when a sign-in Clio opened for `name` did not end with it on.
pub fn unfinished_words(name: &str) -> String {
    format!(
        "The sign-in of «{name}» was not finished (the person did not complete it, its wait ran out, or the server refused it): it stays off. Do not ask for it again in this request, nor tell the person to run a command for it; go on with what does not need it."
    )
}

/// What the model is told when it asks again, in the same message of the person's, for a sign-in
/// of `name` Clio opened already: nothing opens.
pub fn not_again_words(name: &str) -> String {
    format!(
        "Clio did not open the sign-in of «{name}» again: it was opened once for this message of the person's and not finished. Do not ask for it again in this request, nor tell the person to run a command for it; go on with what does not need it."
    )
}

/// The person's note when a sign-in Clio opened for `name` did not end with it on (`why`: Clio's
/// own words of what happened).
pub fn unfinished_note(name: &str, why: &str) -> String {
    // What happened, without the words for a sign-in the person typed (what they may type next).
    let what = why.split(": ").next().unwrap_or(why);
    format!(
        "The sign-in of «{name}» was not finished ({}): it stays off, and Clio opens it again the next time it is needed.",
        sanitize::line(what)
    )
}

/// The note when Clio's redirect address `127.0.0.1:<at>` is taken: the pasted way, by itself.
pub fn port_taken(at: u16) -> String {
    format!(
        "Clio's sign-in address 127.0.0.1:{at} is taken (another sign-in, or another program): Clio goes the pasted way instead."
    )
}

/// What a second sign-in while one is open is told.
pub fn one_at_a_time() -> String {
    crate::tr!(
        "hay otro inicio de sesión abierto: termínalo, o espera unos minutos a que se cierre solo, y vuelve a intentarlo",
        "another sign-in is open: finish it, or wait a few minutes until it ends by itself, and try again"
    )
}

/// One sign-in at a time on this machine's chat: the redirect's port is one.
static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A browser can be opened here (`desktop::browser`). Else a sign-in goes the pasted way.
fn can_open_browser() -> bool {
    #[cfg(test)]
    if let Some(b) = BROWSER.with(std::cell::Cell::get) {
        return b;
    }
    super::desktop::browser().is_some()
}

/// Every address a test's run asked the browser to open (nothing is opened in a test).
#[cfg(test)]
pub(super) static OPENED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
thread_local! {
    /// Whether a browser can be opened here, as a test sets it (`None`: as it is). A test never
    /// opens one either way (`open_browser`).
    pub(super) static BROWSER: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Opens `url` in the person's browser where there is one (`can_open_browser`); a failure is no
/// error: the address is on the screen. Never in a test.
pub fn open_browser(url: &str) {
    #[cfg(test)]
    OPENED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(url.to_owned());
    #[cfg(not(test))]
    open_in_browser(url);
}

#[cfg(not(test))]
fn open_in_browser(url: &str) {
    use std::process::Stdio;
    if !can_open_browser() {
        return;
    }
    let Some(opener) = super::desktop::browser() else {
        return;
    };
    if let Ok(mut c) = clio_core::child::command(opener)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || c.wait());
    }
}

/// Why `clio mcp login` does not sign in off a terminal (Ruling O): a model's command would read
/// its output, the address to open among it.
pub const NOT_A_TERMINAL: &str = "clio mcp login signs in only at a terminal (its input and output), as the person's own command; a sign-in is asked for with mcp_manage (action sign-in), and Clio opens it on the person's screen. Nothing was started";

#[cfg(test)]
thread_local! {
    /// Whether `cli` is at a terminal, as a test sets it (`None`: as it is).
    pub(super) static TERMINAL: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Standard input and output are a terminal.
fn at_terminal() -> bool {
    use std::io::IsTerminal;
    #[cfg(test)]
    if let Some(t) = TERMINAL.with(std::cell::Cell::get) {
        return t;
    }
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// `clio mcp login <name> [--client-id <id> [--callback-port <port>]] [--no-browser]` at the
/// terminal: the note printed, the boxes read with no echo. Off a terminal, nothing (Ruling O).
pub fn cli(d: &Dirs, words: &[&str]) -> Res<()> {
    if !at_terminal() {
        return Err(NOT_A_TERMINAL.into());
    }
    let mut show = |note: &str, url: &str| {
        println!("{note}");
        open_browser(url);
    };
    let mut ask = |(what, dest, why): Asked| {
        println!("{}", sanitize::line(why));
        super::vault::read_secret(&crate::tr!(
            "{what} para {dest} (no se muestra; vacío: ninguno)",
            "{what} for {dest} (not shown; empty: none)"
        ))
        .ok()
        .filter(|v| !v.is_empty())
        .map(SecretValue::new)
    };
    let done = run(
        d,
        words,
        &mut Person {
            show: &mut show,
            ask: &mut ask,
            kind: String::new(),
            back: None,
        },
    )?;
    println!("{}", sanitize::multiline(&done));
    Ok(())
}

/// `/mcp login ...` in the chat, on a worker: the note goes to the chat (`note`), each box is the
/// chat's secret box (`ask`: its id, the box, and the answer awaited), answered within `WAIT`.
/// While another sign-in is open, nothing (`one_at_a_time`).
pub fn chat(
    d: &Dirs,
    words: &str,
    note: &dyn Fn(String),
    ask: &dyn Fn(&str, Asked) -> Option<Answer>,
) -> Res<String> {
    let _one = match ONE.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return Err(one_at_a_time()),
    };
    let w = super::mcp_args::words(words)?;
    in_chat(
        &Port::new(d.clone(), None)?,
        w.get(1..).unwrap_or_default(),
        (note, ask),
        (REDIRECT_PORT, WAIT),
    )
}

/// Tests: the port the page's worker signs in through, made on the worker's own thread, where the
/// bridge's seam (`mcp_look::SERVE`) must be set.
#[cfg(test)]
pub(super) type OnWorker = Box<dyn Fn() -> std::sync::Arc<Port> + Send>;
#[cfg(test)]
pub(super) static ON_WORKER: std::sync::Mutex<Option<OnWorker>> = std::sync::Mutex::new(None);

/// The page's sign-in of remote server `name`, on a worker: `show` gets the note and the address
/// to open (the page opens it in a tab of its own); a key's box is not the page's, so a server
/// that signs in with a key is told to sign in at the terminal or in the chat. With `pasted` (the
/// person's browser is on another device) nothing listens: the address it stopped at comes there,
/// within `WAIT`, by hand or from the page's own `back` (`Person::back`). One at a time, as the chat's. A failure: its kind (`Person::kind`, or `busy`) and
/// Clio's words.
pub(crate) fn from_page(
    d: &Dirs,
    name: &str,
    show: &mut dyn FnMut(&str, &str),
    pasted: Option<&Answer>,
    back: Option<String>,
) -> Result<String, (String, String)> {
    let _one = match ONE.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(("busy".into(), one_at_a_time()));
        }
    };
    let mut words = vec![name];
    if pasted.is_some() {
        words.push("--no-browser");
    }
    // Only the address is the page's to give, and it is asked for once the one to open was shown:
    // a box before that (a client's secret, a key) has no answer here.
    let shown = std::cell::Cell::new(false);
    let mut person = Person {
        show: &mut |note, url| {
            shown.set(true);
            show(note, url);
        },
        ask: &mut |_| {
            let answer = pasted.filter(|_| shown.get())?;
            answer.recv_timeout(WAIT).ok().flatten()
        },
        kind: String::new(),
        back,
    };
    #[cfg(test)]
    {
        let port = ON_WORKER.lock().ok().and_then(|p| p.as_ref().map(|f| f()));
        if let Some(port) = port.filter(|p| p.dirs.data == d.data) {
            return run_at(&port, &words, &mut person, (REDIRECT_PORT, WAIT))
                .map_err(|e| (person.kind, e));
        }
    }
    run(d, &words, &mut person).map_err(|e| (person.kind, e))
}

/// Clio opens the sign-in (or the key's box) of remote server `name` by herself, as `/mcp login
/// <name>` does in the chat (the pasted way where no browser can be opened), once the sign-in open
/// before it ended; the action log says the model had her open it. `None`: it no longer waits.
pub fn open(
    d: &Dirs,
    name: &str,
    note: &dyn Fn(String),
    ask: &dyn Fn(&str, Asked) -> Option<Answer>,
) -> Option<Res<String>> {
    let port = match Port::new(d.clone(), None) {
        Ok(p) => p,
        Err(e) => return Some(Err(e)),
    };
    open_at(&port, name, (note, ask), (REDIRECT_PORT, WAIT))
}

/// `open`, through `port`, listening on `at` for `wait`.
pub(super) fn open_at(
    port: &Port,
    name: &str,
    person: Chat<'_>,
    at: (u16, Duration),
) -> Option<Res<String>> {
    let _one = ONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let d = &port.dirs;
    if !waits_now(d, name) {
        return None;
    }
    let mf = m::current_manifest(&root(d), name)?;
    act(
        d,
        ("model", "opened"),
        &format!(
            "{name} (hosts: {})",
            hosts(&mf, mf.remote.as_ref().and_then(|r| r.oauth.as_ref()))
        ),
    );
    let mut words = vec![name];
    let r = mf.remote.as_ref()?;
    // Where the browser comes back: a client registered by hand's own port, else Clio's.
    let back = r.client_id.as_ref().and(r.callback_port).unwrap_or(at.0);
    let taken = r.auth == RemoteAuth::Oauth
        && can_open_browser()
        && back != 0
        && TcpListener::bind(("127.0.0.1", back)).is_err();
    if taken {
        (person.0)(port_taken(back));
    }
    if taken || !can_open_browser() {
        words.push("--no-browser");
    }
    Some(in_chat(port, &words, person, at))
}

/// A sign-in in the chat: the note to the screen (and the browser opened where it can be), each
/// box the chat's secret box, answered within `wait`.
fn in_chat<S: AsRef<str>>(
    port: &Port,
    words: &[S],
    (note, ask): Chat<'_>,
    (at, wait): (u16, Duration),
) -> Res<String> {
    let mut show = |n: &str, url: &str| {
        note(n.to_owned());
        open_browser(url);
    };
    let mut ask = |a: Asked| {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = format!(
            "{ASK_ID}{}",
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        );
        ask(&id, a)?.recv_timeout(wait).ok().flatten()
    };
    run_at(
        port,
        words,
        &mut Person {
            show: &mut show,
            ask: &mut ask,
            kind: String::new(),
            back: None,
        },
        (at, wait),
    )
}

/// The chat's side of a sign-in: its notes, and its boxes (`chat`).
type Chat<'a> = (
    &'a dyn Fn(String),
    &'a dyn Fn(&str, Asked) -> Option<Answer>,
);

/// Where a sign-in waits for the person's answer in a chat's box.
pub type Answer = std::sync::mpsc::Receiver<Option<SecretValue>>;

/// What a chat's box answered goes to the sign-in waiting for it.
pub type Replies = std::sync::Arc<
    std::sync::Mutex<std::collections::HashMap<String, Sender<Option<SecretValue>>>>,
>;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::rc::Rc;

    use clio_toolhost::mcp::McpPort;

    use super::super::mcp_look;
    use super::super::mcp_servers::tests::{
        Env, add_remote, asked_for, bridge_env, env, fixture, holds_part, mcp_call, npm_cis,
        real_bridge, remote_manifest, repo_bridge, skipped, vault_up, walk,
    };
    use super::super::skills;
    use super::super::vault;
    use super::*;

    /// What one start of the bridge was given by the production code: its mode, what the jail
    /// would run (its command and variables), the hosts it reaches, and its input.
    #[derive(Clone, Debug)]
    struct Start {
        mode: String,
        command: String,
        env: String,
        network: Vec<String>,
        input: String,
    }

    type Starts = Rc<RefCell<Vec<Start>>>;

    /// Every `sign-in`, `token` and `serve` start runs the repository's bridge outside the jail (a
    /// jail never reaches the test servers on loopback), each noted in what this returns: through
    /// `proxy` (the fixture's, which takes every host to this machine) when it reaches a
    /// host, through a proxy that is not there when it reaches none, so that a request it makes
    /// fails as it would in its jail.
    fn launch(node: PathBuf, dir: &Path, proxy: &Value) -> Starts {
        let seen = Starts::default();
        let noted = seen.clone();
        let bridge = dir.join("bridge.mjs");
        let proxy = proxy.as_str().map(str::to_owned);
        mcp_look::SERVE.with_borrow_mut(|s| {
            *s = Some(Box::new(move |job, network, input| {
                let cmd = job.job.command.trim_end_matches('\'');
                let mode = ["sign-in", "token", "serve"]
                    .into_iter()
                    .find(|m| cmd.ends_with(&format!(" {m}")))
                    .unwrap();
                let via = if network.is_empty() {
                    Some("http://127.0.0.1:9".to_owned())
                } else {
                    proxy.clone()
                };
                let mut c = Command::new(&node);
                c.env_remove("NO_PROXY").env_remove("no_proxy");
                if let Some(p) = via {
                    c.env("NODE_USE_ENV_PROXY", "1")
                        .env("HTTP_PROXY", &p)
                        .env("HTTPS_PROXY", &p);
                }
                noted.borrow_mut().push(Start {
                    mode: mode.into(),
                    command: job.job.command.clone(),
                    env: format!("{:?}", job.env),
                    network: network.to_vec(),
                    input: String::from_utf8_lossy(input).into_owned(),
                });
                c.arg("--no-warnings")
                    .arg(&bridge)
                    .arg(mode)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            }))
        });
        seen
    }

    /// The "browser": a GET of `url` (http; every host of the test servers is on this machine's
    /// loopback): its status line, and where it sends the browser next.
    fn get(url: &str) -> (String, Option<String>) {
        let rest = url.strip_prefix("http://").unwrap();
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let port: u16 = authority.rsplit_once(':').unwrap().1.parse().unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        write!(
            s,
            "GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        let status = out.lines().next().unwrap_or("").to_owned();
        let location = out.lines().take_while(|l| !l.is_empty()).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("location")
                .then(|| v.trim().to_owned())
        });
        (status, location)
    }

    /// OAuth server `name` of test server `srv` (a fixture's line), approved with what the
    /// repository's bridge's `look` says of it (a second look with its issuer's host, as Clio's).
    fn oauth_manifest(e: &Env, dir: &Path, name: &str, srv: &Value) -> Manifest {
        let url = srv["url"].as_str().unwrap();
        let mut look = real_bridge(e.port.node.clone(), dir, &srv["proxy"]);
        let mut said = |req: Value| -> Value {
            let ran = look(&format!("{req}\n"));
            serde_json::from_str(ran.stdout.lines().last().unwrap()).unwrap()
        };
        let mut v = said(json!({ "url": url }));
        if let Some(h) = v["issuer_host"].as_str().map(str::to_owned) {
            v = said(json!({"url": url, "issuer_host": h}));
        }
        assert!(v["oauth"].is_object(), "{v}");
        let mut mf = remote_manifest(name, url, RemoteAuth::Oauth, 30);
        mf.remote.as_mut().unwrap().oauth = Some(v["oauth"].clone());
        mf
    }

    fn off(e: &Env, name: &str) -> Option<String> {
        skills::record(&e.root(), name).and_then(|r| r.off)
    }

    fn first_line(s: &Start) -> Value {
        serde_json::from_str(s.input.lines().next().unwrap()).unwrap()
    }

    // S-70, with the repository's bridge and its test servers (the authorization server on
    // another host): an OAuth server approved is `needs sign-in`; the model calling it hears
    // fixed words that Clio opens it (no command for the person). `/mcp login`: the bridge's
    // `sign-in` reaches the registration endpoint's host only, the address to open is shown to
    // the person (and to nothing else), Clio's listener refuses a request with another state or
    // path and takes the browser's, the bridge's `token` reaches the token endpoint's host only,
    // the tokens go to the vault under their names and hosts, and the server turns on with its
    // tools. The code verifier and the code are on `token`'s input only, the tokens in the vault
    // only (and the access token on `serve`'s input): never in what a jail would run, a file of
    // Clio's, a log, what the person is told or the action log, which has the sign-in's line. A
    // second sign-in reuses the registration kept (its `sign-in` reaches no host), and `logout`
    // forgets all three.
    #[test]
    fn the_person_signs_in_once_and_the_tokens_go_to_the_vault() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-localhost");
        let mf = oauth_manifest(&e, &dir, "notes", &srv.info);
        let o = mf.remote.as_ref().unwrap().oauth.clone().unwrap();
        let net = |k: &str| remote::network_of(o[k].as_str().unwrap()).unwrap();
        let said = add_remote(&e, &mf).unwrap();
        assert!(said.contains(remote::NEEDS_SIGN_IN), "{said}");
        let r = e
            .host()
            .handle(mcp_call("notes", "echo", json!({"text": "hi"})));
        assert!(
            !r.ok
                && r.content.contains("Clio opens it on their screen")
                && r.content.contains("Never ask them")
                && !r.content.contains("/mcp login"),
            "{r:?}"
        );
        assert!(waits_now(e.d(), "notes"));

        let starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        let (tx, rx) = std::sync::mpsc::channel();
        let shown = RefCell::new(Vec::<(String, String)>::new());
        let mut show = |note: &str, address: &str| {
            shown
                .borrow_mut()
                .push((note.to_owned(), address.to_owned()));
            let (address, tx) = (address.to_owned(), tx.clone());
            std::thread::spawn(move || {
                let back = get(&address).1.unwrap();
                let state = back.split("state=").nth(1).unwrap().split('&').next();
                let wrong = back.replace(&format!("state={}", state.unwrap()), "state=other");
                let statuses = [
                    get(&wrong).0,
                    get(&back.replace("/callback?", "/elsewhere?")).0,
                    get(&back).0,
                ];
                tx.send((statuses, back)).unwrap();
            });
        };
        let mut ask = |a: Asked| -> Option<SecretValue> { panic!("nothing is asked: {a:?}") };
        let said = login_at(
            &e.port,
            "notes",
            None,
            None,
            Way::Listen,
            &mut Person {
                show: &mut show,
                ask: &mut ask,
                kind: String::new(),
                back: None,
            },
            (0, Duration::from_secs(120)),
        )
        .unwrap();
        let (statuses, back) = rx.recv().unwrap();
        assert!(statuses[0].contains(" 400 "), "{statuses:?}");
        assert!(statuses[1].contains(" 400 "), "{statuses:?}");
        assert!(statuses[2].contains(" 200 "), "{statuses:?}");
        assert!(
            said.contains("signed in") && said.contains("is added and on"),
            "{said}"
        );
        assert_eq!(off(&e, "notes"), None);
        let tools = m::load_state(&e.root(), "notes").unwrap().tools;
        assert!(tools.iter().any(|t| t.name == "echo"), "{tools:?}");
        {
            let (note, address) = &shown.borrow()[0];
            assert!(address.starts_with(o["authorization_endpoint"].as_str().unwrap()));
            assert!(
                note.contains(address.as_str()) && note.contains("--no-browser"),
                "{note}"
            );
        }
        // Each start reached what it may, and nothing else.
        let s = starts.borrow().clone();
        let modes: Vec<&str> = s.iter().map(|s| s.mode.as_str()).collect();
        assert_eq!(modes, ["sign-in", "token", "serve"]);
        assert_eq!(s[0].network, [net("registration_endpoint")]);
        assert_eq!(s[1].network, [net("token_endpoint")]);
        assert_eq!(s[2].network, mf.network);
        // The vault: each under its name, bound to its host only.
        let got = |w: &str, host: &str| {
            vault::value(e.d(), &remote::vault_name("notes", w), "mcp", host).unwrap()
        };
        let access = got("access", "127.0.0.1").unwrap().expose().to_owned();
        let refresh = got("refresh", "localhost").unwrap().expose().to_owned();
        let client: Value =
            serde_json::from_str(got("client", "localhost").unwrap().expose()).unwrap();
        assert!(got("access", "localhost").is_none());
        assert!(got("refresh", "127.0.0.1").is_none());
        assert!(client["id"].as_str().unwrap().starts_with("client-"));
        assert!(access.starts_with("at-") && refresh.starts_with("rt-"));
        let token_req = first_line(&s[1]);
        let verifier = token_req["code_verifier"].as_str().unwrap().to_owned();
        let code = param(token_req["callback"].as_str().unwrap(), "code")
            .unwrap()
            .to_owned();
        assert!(back.contains(&code));
        // Where each is, and is not.
        assert_eq!(s[1].input.matches(verifier.as_str()).count(), 1);
        assert_eq!(s[1].input.matches(code.as_str()).count(), 1);
        assert_eq!(s[2].input.matches(access.as_str()).count(), 1);
        let secrets = [&access, &refresh, &verifier, &code];
        for st in &s {
            for x in secrets {
                assert!(!holds_part(&st.command, x), "{} command", st.mode);
                assert!(!holds_part(&st.env, x), "{} variables", st.mode);
            }
            assert!(
                !st.command.contains("read -r"),
                "nothing becomes a variable"
            );
        }
        assert!(!holds_part(&s[0].input, &verifier));
        let (note, _) = shown.borrow()[0].clone();
        for x in secrets {
            assert!(!holds_part(&said, x) && !holds_part(&note, x));
            for f in walk(&e.d().data) {
                let text = String::from_utf8_lossy(&fs::read(&f).unwrap_or_default()).into_owned();
                assert!(!holds_part(&text, x), "{}", f.display());
            }
        }
        // The action log: the sign-in, its server and hosts; no address, no state, no code.
        let log =
            fs::read_to_string(super::super::pending::state(e.d()).join("actions.jsonl")).unwrap();
        let line = log.lines().find(|l| l.contains("mcp_login")).unwrap();
        assert!(
            line.contains("notes (hosts: 127.0.0.1, localhost)"),
            "{line}"
        );
        assert!(!line.contains("authorize") && !line.contains("state") && !line.contains(&code));

        // Again, the address pasted this time: the registration kept is used, and `sign-in`
        // reaches no host (a request of it would fail).
        let port: u16 = back["http://127.0.0.1:".len()..]
            .split('/')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let before = starts.borrow().len();
        let address = RefCell::new(String::new());
        let mut show = |_: &str, a: &str| *address.borrow_mut() = a.to_owned();
        let mut ask = |a: Asked| {
            assert_eq!(a.0, "the address the browser stopped at");
            Some(SecretValue::new(get(&address.borrow()).1.unwrap()))
        };
        let said = login_at(
            &e.port,
            "notes",
            None,
            None,
            Way::Pasted,
            &mut Person {
                show: &mut show,
                ask: &mut ask,
                kind: String::new(),
                back: None,
            },
            (port, Duration::from_secs(5)),
        )
        .unwrap();
        assert!(said.contains("is added and on"), "{said}");
        let s = starts.borrow()[before..].to_vec();
        assert_eq!(s[0].mode, "sign-in");
        assert!(s[0].network.is_empty(), "{:?}", s[0].network);
        assert_eq!(first_line(&s[0])["client"]["id"], client["id"]);
        let again = got("access", "127.0.0.1").unwrap().expose().to_owned();
        assert_ne!(again, access);
        // A tool that says the access token back has it struck out (the start's scrubber holds it).
        let proc = e.port.start("notes").unwrap();
        let mut srv = m::Server::start(proc, Duration::from_secs(60)).unwrap();
        let (echo, _) = srv
            .call("echo", &json!({"text": again}), Duration::from_secs(30))
            .unwrap();
        assert!(
            echo.starts_with("echo: ") && !holds_part(&echo, &again),
            "{echo}"
        );
        drop(srv);

        // Signed out: all three forgotten, off until the next sign-in.
        let said = logout(e.d(), "notes").unwrap();
        assert!(said.contains("signed out"), "{said}");
        for (w, host) in [
            ("access", "127.0.0.1"),
            ("refresh", "localhost"),
            ("client", "localhost"),
        ] {
            let name = remote::vault_name("notes", w);
            assert_eq!(vault::lets(e.d(), &name, "mcp", host), Ok(false), "{w}");
        }
        assert_eq!(off(&e, "notes").as_deref(), Some(remote::NEEDS_SIGN_IN));
        assert!(e.port.start("notes").is_err());
    }

    // S-70, with the repository's bridge and an authorization server that takes no registration:
    // with no client the person hears how to give one; `--client-id <id>` (its secret typed in the
    // box) is used instead of registering, and `sign-in` reaches no host. The pasted address of
    // another sign-in (another state) is refused and its code never redeemed; the right one
    // signs in, and the client's secret is on the bridge's input and in the vault only. An
    // address to open that is not the approved authorization endpoint is refused before it is
    // shown.
    #[test]
    fn the_persons_client_and_the_pasted_address_sign_in_and_another_state_is_refused() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-by-hand");
        let id = srv.info["client"]["id"].as_str().unwrap().to_owned();
        let secret = srv.info["client"]["secret"].as_str().unwrap().to_owned();
        let mf = oauth_manifest(&e, &dir, "byhand", &srv.info);
        add_remote(&e, &mf).unwrap();
        let starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        let mut show = |_: &str, _: &str| panic!("nothing is shown");
        let mut ask = |a: Asked| -> Option<SecretValue> { panic!("nothing is asked: {a:?}") };
        let mut person = Person {
            show: &mut show,
            ask: &mut ask,
            kind: String::new(),
            back: None,
        };
        let err = login_at(
            &e.port,
            "byhand",
            None,
            None,
            Way::Listen,
            &mut person,
            (0, Duration::from_secs(5)),
        )
        .unwrap_err();
        assert!(
            err.contains("takes no registration")
                && err.contains("--client-id <its id>")
                && err.contains("http://127.0.0.1:47823/callback"),
            "{err}"
        );
        assert_eq!(person.kind, "no-registration");

        let address = RefCell::new(String::new());
        let pasted_state = RefCell::new("state=other");
        let mut show = |_: &str, a: &str| *address.borrow_mut() = a.to_owned();
        let mut ask = |a: Asked| {
            if a.0 == format!("client {id}") {
                return Some(SecretValue::new(secret.clone()));
            }
            let back = get(&address.borrow()).1.unwrap();
            Some(SecretValue::new(
                back.replace("state=", *pasted_state.borrow()),
            ))
        };
        let mut person = Person {
            show: &mut show,
            ask: &mut ask,
            kind: String::new(),
            back: None,
        };
        let err = login_at(
            &e.port,
            "byhand",
            Some(&id),
            None,
            Way::Pasted,
            &mut person,
            (1, Duration::from_secs(5)),
        )
        .unwrap_err();
        assert!(err.contains("its state is another"), "{err}");
        assert_eq!(person.kind, "wrong-address");
        assert!(starts.borrow().iter().all(|s| s.mode != "token"));
        let access = remote::vault_name("byhand", "access");
        assert_eq!(vault::lets(e.d(), &access, "mcp", "127.0.0.1"), Ok(false));

        *pasted_state.borrow_mut() = "state=";
        let said = login_at(
            &e.port,
            "byhand",
            Some(&id),
            None,
            Way::Pasted,
            &mut person,
            (1, Duration::from_secs(5)),
        )
        .unwrap();
        assert!(said.contains("is added and on"), "{said}");
        let s = starts.borrow().clone();
        let signs: Vec<&Start> = s.iter().filter(|s| s.mode == "sign-in").collect();
        assert!(signs.iter().all(|s| s.network.is_empty()));
        let last = signs.last().unwrap();
        assert_eq!(
            first_line(last)["client"],
            json!({"id": id, "secret": secret})
        );
        for st in &s {
            assert!(!holds_part(&st.command, &secret) && !holds_part(&st.env, &secret));
        }
        let kept = vault::value(
            e.d(),
            &remote::vault_name("byhand", "client"),
            "mcp",
            "127.0.0.1",
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(kept.expose()).unwrap(),
            json!({"id": id, "secret": secret})
        );
        assert!(!holds_part(&said, &secret));
        for f in walk(&e.d().data) {
            let text = String::from_utf8_lossy(&fs::read(&f).unwrap_or_default()).into_owned();
            assert!(!holds_part(&text, &secret), "{}", f.display());
        }

        // An address to open on another endpoint than the one approved: never shown.
        let mut liar = oauth_manifest(&e, &dir, "liar", &srv.info);
        liar.remote.as_mut().unwrap().oauth.as_mut().unwrap()["authorization_endpoint"] =
            json!("http://127.0.0.1:1/authorize");
        add_remote(&e, &liar).unwrap();
        let tokens = starts.borrow().iter().filter(|s| s.mode == "token").count();
        let mut show = |_: &str, _: &str| panic!("nothing is shown");
        let mut ask =
            |a: Asked| (a.0 == format!("client {id}")).then(|| SecretValue::new(secret.clone()));
        let err = login_at(
            &e.port,
            "liar",
            Some(&id),
            None,
            Way::Listen,
            &mut Person {
                show: &mut show,
                ask: &mut ask,
                kind: String::new(),
                back: None,
            },
            (0, Duration::from_secs(5)),
        )
        .unwrap_err();
        assert!(
            err.contains("not the authorization endpoint you approved"),
            "{err}"
        );
        assert_eq!(
            starts.borrow().iter().filter(|s| s.mode == "token").count(),
            tokens
        );
        let access = remote::vault_name("liar", "access");
        assert_eq!(vault::lets(e.d(), &access, "mcp", "127.0.0.1"), Ok(false));

        // Spec 6, Ruling K: `--callback-port` only with a client registered by hand (given, or
        // remembered from `add`); with one, the redirect is on that port. (A pasted sign-in: no
        // test listens on 8080.)
        let mut ask = |_: Asked| -> Option<SecretValue> { panic!("nothing is asked") };
        let mut show = |_: &str, _: &str| panic!("nothing is shown");
        let err = login_at(
            &e.port,
            "byhand",
            None,
            Some(8080),
            Way::Pasted,
            &mut Person {
                show: &mut show,
                ask: &mut ask,
                kind: String::new(),
                back: None,
            },
            (1, Duration::from_secs(5)),
        )
        .unwrap_err();
        assert_eq!(err, super::super::mcp_args::CALLBACK_NEEDS_CLIENT);
        let mut kept = oauth_manifest(&e, &dir, "kept", &srv.info);
        let r = kept.remote.as_mut().unwrap();
        (r.client_id, r.callback_port) = (Some(id.clone()), Some(8080));
        add_remote(&e, &kept).unwrap();
        let address = RefCell::new(String::new());
        let mut show = |_: &str, a: &str| *address.borrow_mut() = a.to_owned();
        let mut ask = |a: Asked| {
            if a.0 == format!("client {id}") {
                return Some(SecretValue::new(secret.clone()));
            }
            Some(SecretValue::new(get(&address.borrow()).1.unwrap()))
        };
        let said = login_at(
            &e.port,
            "kept",
            None,
            None,
            Way::Pasted,
            &mut Person {
                show: &mut show,
                ask: &mut ask,
                kind: String::new(),
                back: None,
            },
            (1, Duration::from_secs(5)),
        )
        .unwrap();
        assert!(said.contains("is added and on"), "{said}");
        let s = starts.borrow().clone();
        let sign = s.iter().rfind(|s| s.mode == "sign-in").unwrap();
        assert_eq!(
            first_line(sign)["redirect_url"],
            "http://127.0.0.1:8080/callback"
        );
        assert_eq!(first_line(sign)["client"]["id"], id.as_str());
    }

    // S-70, Ruling O: `clio mcp login` signs in only at a terminal (its input and output): run
    // by a model's command its output would carry the address to open. Off one it refuses in
    // fixed words before anything starts or is printed; `logout` needs no terminal.
    #[test]
    fn clio_mcp_login_refuses_off_a_terminal_and_logout_does_not() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        let d = Dirs {
            config: r.join("config"),
            runs: r.join("data/runs"),
            data: r.join("data"),
            runtime: None,
            home: r.join("home"),
        };
        TERMINAL.with(|t| t.set(Some(false)));
        let words = |l: &str| l.split(' ').map(str::to_owned).collect::<Vec<_>>();
        for l in [
            "login notes",
            "login notes --no-browser",
            "login nope --client-id abc",
        ] {
            assert_eq!(
                super::super::mcp_servers::cmd(&d, &words(l)).unwrap_err(),
                NOT_A_TERMINAL,
                "{l}"
            );
        }
        assert!(walk(r).is_empty(), "nothing was written");
        let err = super::super::mcp_servers::cmd(&d, &words("logout nope")).unwrap_err();
        assert!(err.contains("there is no MCP server"), "{err}");
        TERMINAL.with(|t| t.set(Some(true)));
        // At a terminal a sign-in builds its port first, and a port needs the service jail.
        match super::super::services::service_jail() {
            Err(e) => skipped(&format!("no service jail here: {e}"), "CLIO_REQUIRE_JAIL"),
            Ok(_) => {
                let err = super::super::mcp_servers::cmd(&d, &words("login nope")).unwrap_err();
                assert!(err.contains("there is no MCP server"), "{err}");
            }
        }
        TERMINAL.with(|t| t.set(None));
    }

    // S-70, Ruling J, with the repository's bridge and its test server behind a fixed key:
    // `/mcp login` asks for the key in the box and keeps it in place of the one the vault had;
    // a wrong one leaves the server off saying how to give another, the right one turns it on,
    // and `logout` forgets it.
    #[test]
    fn mcp_login_asks_for_a_fixed_key_again_and_logout_forgets_it() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "key");
        let key = srv.info["key"].as_str().unwrap().to_owned();
        let url = srv.info["url"].as_str().unwrap();
        let header = RemoteAuth::Header {
            name: "X-Api-Key".into(),
        };
        let mf = remote_manifest("hdr", url, header, 30);
        add_remote(&e, &mf).unwrap();
        assert_eq!(asked_for(&e, "hdr").len(), 1);
        let _starts = launch(e.port.node.clone(), &dir, &Value::Null);
        let typed = RefCell::new("wrong-key-0123456789abcdef".to_owned());
        let mut show = |_: &str, _: &str| panic!("nothing is shown");
        let mut ask = |a: Asked| {
            assert_eq!((a.0, a.1), ("mcp-hdr-key", "mcp:127.0.0.1"));
            Some(SecretValue::new(typed.borrow().clone()))
        };
        let mut person = Person {
            show: &mut show,
            ask: &mut ask,
            kind: String::new(),
            back: None,
        };
        let said = login_at(
            &e.port,
            "hdr",
            None,
            None,
            Way::Listen,
            &mut person,
            (0, WAIT),
        )
        .unwrap();
        assert!(
            said.contains("could not list the tools") && said.ends_with("it stays off"),
            "{said}"
        );
        assert_eq!(off(&e, "hdr").as_deref(), Some(remote::KEY_FAILED));
        assert!(waits_now(e.d(), "hdr"));
        *typed.borrow_mut() = key.clone();
        let said = login_at(
            &e.port,
            "hdr",
            None,
            None,
            Way::Listen,
            &mut person,
            (0, WAIT),
        )
        .unwrap();
        assert!(said.contains("is added and on"), "{said}");
        assert_eq!(off(&e, "hdr"), None);
        assert!(!holds_part(&said, &key));
        let said = logout(e.d(), "hdr").unwrap();
        assert!(said.contains("forgot its key"), "{said}");
        assert_eq!(
            vault::lets(e.d(), "mcp-hdr-key", "mcp", "127.0.0.1"),
            Ok(false)
        );
        assert_eq!(off(&e, "hdr").as_deref(), Some(remote::NEEDS_KEY));
    }

    // S-70: a vault that is locked or not running cannot tell whether a remote server's key or
    // sign-in is there: nothing is added and nobody is asked (a key may be in it already) until
    // it can; then the same approval adds it, off, asking for the key it lacks.
    #[test]
    fn a_remote_server_is_not_added_while_the_vault_cannot_tell() {
        let Some(e) = env() else { return };
        let keyed = remote_manifest(
            "keyed",
            "https://keyed.example.com/mcp",
            RemoteAuth::Header {
                name: "Authorization".into(),
            },
            30,
        );
        let signs = remote_manifest(
            "signs",
            "https://signs.example.com/mcp",
            RemoteAuth::Oauth,
            30,
        );
        for (mf, what) in [(&keyed, "key"), (&signs, "sign-in")] {
            let err = add_remote(&e, mf).unwrap_err();
            assert!(
                err.contains(&format!("cannot tell whether its {what} is in the vault"))
                    && err.contains("not running")
                    && err.contains("approve it again"),
                "{err}"
            );
            assert!(m::current_manifest(&e.root(), &mf.name).is_none());
            assert!(asked_for(&e, &mf.name).is_empty());
        }
        vault_up(&e);
        let said = add_remote(&e, &keyed).unwrap();
        assert!(said.contains(remote::NEEDS_KEY), "{said}");
        assert_eq!(asked_for(&e, "keyed").len(), 1);
    }

    // S-70: the redirect is Clio's fixed address; a port that is taken offers the pasted way
    // before anything starts; the listener takes only `GET /callback` to 127.0.0.1:<port> with
    // exactly the sign-in's state, and the pasted address only the redirect with it; nobody
    // coming back ends the wait.
    #[test]
    fn the_redirect_is_fixed_and_only_the_redirect_with_its_state_counts() {
        assert_eq!(
            redirect_url(REDIRECT_PORT),
            "http://127.0.0.1:47823/callback"
        );
        assert_eq!(WAIT, Duration::from_secs(300));
        let held = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let p = held.local_addr().unwrap().port();
        let err = bind("notes", p).unwrap_err();
        assert!(
            err.contains("is taken") && err.contains("/mcp login notes --no-browser"),
            "{err}"
        );
        let req = |line: &str, host: &str| format!("{line}\r\nHost: {host}\r\nAccept: */*\r\n\r\n");
        let h = format!("127.0.0.1:{p}");
        assert_eq!(
            callback_query(&req("GET /callback?code=c&state=s HTTP/1.1", &h), p),
            Some("code=c&state=s")
        );
        let local = format!("localhost:{p}");
        for (line, host) in [
            ("POST /callback?code=c&state=s HTTP/1.1", h.as_str()),
            ("GET /elsewhere?code=c&state=s HTTP/1.1", &h),
            ("GET /callback HTTP/1.1", &h),
            ("GET /callback?code=c&state=s HTTP/1.1", "evil.example.com"),
            ("GET /callback?code=c&state=s HTTP/1.1", &local),
        ] {
            assert_eq!(callback_query(&req(line, host), p), None, "{line} {host}");
        }
        assert_eq!(param("state=a&code=c", "state"), Some("a"));
        assert_eq!(param("state=a&code=c&state=b", "state"), None);
        assert_eq!(param("code=c", "state"), None);
        let r = redirect_url(REDIRECT_PORT);
        let v = SecretValue::new(format!(" {r}?code=c&state=s#x\n"));
        assert_eq!(pasted(&v, &r, "s").unwrap().expose(), "code=c&state=s");
        for bad in [
            format!("{r}?code=c&state=t"),
            format!("{r}?code=c&state=s&state=t"),
            format!("{r}?code=c"),
            "http://127.0.0.1:9/callback?code=c&state=s".to_owned(),
            "code=c&state=s".to_owned(),
        ] {
            assert!(
                pasted(&SecretValue::new(bad.clone()), &r, "s").is_err(),
                "{bad}"
            );
        }
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let p = l.local_addr().unwrap().port();
        let t0 = Instant::now();
        let err = listen(
            &l,
            ("notes", p),
            "s",
            (Duration::from_millis(300), PER_REQUEST),
        )
        .unwrap_err();
        assert!(
            err.contains("did not come back") && err.contains("/mcp login notes"),
            "{err}"
        );
        assert!(t0.elapsed() < Duration::from_secs(30));
    }

    // S-70: attack 80. Redirects that reach Clio's running listener with another sign-in's
    // `state`, a forged one or two of them are answered `400` and never returned; the browser's,
    // with exactly the sign-in's `state`, still counts. No bridge: the listener is Clio's own.
    #[test]
    fn the_listener_refuses_another_state_and_takes_the_sign_ins() {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let p = l.local_addr().unwrap().port();
        let send = |q: &str| {
            let mut c = TcpStream::connect(("127.0.0.1", p)).unwrap();
            write!(
                c,
                "GET /callback?{q} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n"
            )
            .unwrap();
            c
        };
        let wrong: Vec<TcpStream> = [
            "code=evil&state=another-sign-in",
            "code=evil&state=",
            "code=evil&state=s&state=another-sign-in",
            "code=evil",
        ]
        .iter()
        .map(|q| send(q))
        .collect();
        let mut right = send("code=c&state=s");
        let q = listen(
            &l,
            ("notes", p),
            "s",
            (Duration::from_secs(60), PER_REQUEST),
        )
        .unwrap();
        assert_eq!(q.expose(), "code=c&state=s");
        for mut c in wrong {
            let mut page = String::new();
            let _ = c.read_to_string(&mut page);
            assert!(page.starts_with("HTTP/1.1 400"), "{page}");
        }
        let mut page = String::new();
        let _ = right.read_to_string(&mut page);
        assert!(page.starts_with("HTTP/1.1 200 OK"), "{page}");
    }

    /// A client of the listener that sends one byte of a request every 100 ms, for `secs`.
    fn trickle(port: u16, secs: u64) -> std::thread::JoinHandle<()> {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(secs);
            for b in b"GET /callback?code=c&state=s HTTP/1.1\r\nX-Slow: "
                .iter()
                .cycle()
            {
                if Instant::now() > until || s.write_all(&[*b]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    }

    // S-70: a client that trickles a request cannot hold the listener past its wait.
    #[test]
    fn a_trickling_client_does_not_hold_the_wait_past_its_end() {
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let p = l.local_addr().unwrap().port();
        let slow = trickle(p, 8);
        let t0 = Instant::now();
        let wait = (Duration::from_millis(500), Duration::from_secs(60));
        let err = listen(&l, ("notes", p), "s", wait).unwrap_err();
        assert!(err.contains("did not come back"), "{err}");
        assert!(t0.elapsed() < Duration::from_secs(4), "{:?}", t0.elapsed());
        slow.join().unwrap();
        // One that trickles is dropped at its own end, and the redirect behind it still counts.
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let p = l.local_addr().unwrap().port();
        let slow = trickle(p, 8);
        let mut right = TcpStream::connect(("127.0.0.1", p)).unwrap();
        write!(
            right,
            "GET /callback?code=c&state=s HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n\r\n"
        )
        .unwrap();
        let t0 = Instant::now();
        let wait = (Duration::from_secs(60), Duration::from_millis(500));
        let q = listen(&l, ("notes", p), "s", wait).unwrap();
        assert_eq!(q.expose(), "code=c&state=s");
        assert!(t0.elapsed() < Duration::from_secs(4), "{:?}", t0.elapsed());
        let mut page = String::new();
        let _ = right.read_to_string(&mut page);
        assert!(page.starts_with("HTTP/1.1 200 OK"), "{page}");
        slow.join().unwrap();
    }

    // S-70: what the bridge writes to its standard error reaches the server's log only with
    // every secret of that start's input struck out, plain and percent-encoded.
    #[test]
    fn the_bridges_own_words_reach_the_log_without_its_inputs_secrets() {
        let Some(e) = bridge_env() else { return };
        let node = e.port.node.clone();
        // A bridge that says its input's secrets back on its standard error, and no answer.
        const ECHO: &str = "let d='';process.stdin.on('data',c=>d+=c).on('end',()=>{const r=JSON.parse(d.split('\\n')[0]);for(const s of [r.code_verifier,r.refresh_token,r.client&&r.client.secret,r.callback&&new URLSearchParams(r.callback).get('code')])if(s)console.error(s,encodeURIComponent(s));console.error('bridge-said');process.exit(1)})";
        mcp_look::SERVE.with_borrow_mut(|s| {
            *s = Some(Box::new(move |_, _, _| {
                Command::new(&node)
                    .arg("-e")
                    .arg(ECHO)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            }))
        });
        let (verifier, code) = ("cv-0123456789abcdefghijklmnop", "code-0123456789abcdef");
        let (secret, refresh) = ("cs/+=0123456789abcdef", "rt/+=0123456789abcdef");
        let url = "https://n.example.com/mcp";
        for req in [
            json!({"url": url, "client": {"id": "c", "secret": secret}, "code_verifier": verifier,
                "callback": format!("code={code}&state=s")}),
            json!({"url": url, "client": {"id": "c", "secret": secret}, "refresh_token": refresh}),
        ] {
            let host = "auth.example.com";
            let err = bridge(
                &e.port,
                "echo",
                "token",
                &req,
                &[],
                host,
                &mut String::new(),
            )
            .unwrap_err();
            assert!(err.contains("nothing was stored"), "{err}");
        }
        let log = fs::read_to_string(e.root().join("logs/echo.json")).unwrap();
        assert_eq!(log.matches("bridge-said").count(), 2, "{log}");
        for x in [verifier, code, secret, refresh] {
            assert!(!holds_part(&log, x), "{x}: {log}");
        }
    }

    // S-70, Ruling I, with bwrap: with no seam a sign-in starts the installed bridge (the fake
    // npm's packages, which hold no code) as `sign-in` in its jail, and a refresh as `token`:
    // each start fails there, the person hears Clio's words, the bridge's own are in the
    // server's log, and nothing is stored.
    #[test]
    fn a_sign_in_and_a_token_start_the_installed_bridge_in_its_jail() {
        let Some(e) = bridge_env() else { return };
        vault_up(&e);
        let mf = remote_manifest(
            "jailed",
            "https://jailed.example.com/mcp",
            RemoteAuth::Oauth,
            30,
        );
        add_remote(&e, &mf).unwrap();
        let mut show = |_: &str, _: &str| panic!("nothing is shown");
        let mut ask = |a: Asked| -> Option<SecretValue> { panic!("nothing is asked: {a:?}") };
        let err = login_at(
            &e.port,
            "jailed",
            None,
            None,
            Way::Pasted,
            &mut Person {
                show: &mut show,
                ask: &mut ask,
                kind: String::new(),
                back: None,
            },
            (REDIRECT_PORT, Duration::from_secs(5)),
        )
        .unwrap_err();
        assert!(
            err.contains("Clio's bridge failed signing in to «jailed»"),
            "{err}"
        );
        assert_eq!(npm_cis(&e), 1);
        let req = json!({"url": "https://jailed.example.com/mcp", "oauth": {}, "client": {"id": "c"},
            "refresh_token": "rt-not-a-real-one-0123456789"});
        let err = bridge(
            &e.port,
            "jailed",
            "token",
            &req,
            &["auth.example.com".into()],
            "auth.example.com",
            &mut String::new(),
        )
        .unwrap_err();
        assert!(err.contains("nothing was stored"), "{err}");
        let log = fs::read_to_string(e.root().join("logs/jailed.json")).unwrap();
        assert!(
            log.contains("\"sign-in\"") && log.contains("\"token\""),
            "{log}"
        );
        assert!(!log.contains("rt-not-a-real-one"));
        let access = remote::vault_name("jailed", "access");
        assert_eq!(
            vault::lets(e.d(), &access, "mcp", "jailed.example.com"),
            Ok(false)
        );
    }

    /// The person signs in to OAuth server `name` (approved, waiting), the address pasted.
    fn sign_in(e: &Env, name: &str) -> String {
        let address = RefCell::new(String::new());
        let mut show = |_: &str, a: &str| *address.borrow_mut() = a.to_owned();
        let mut ask = |_: Asked| Some(SecretValue::new(get(&address.borrow()).1.unwrap()));
        login_at(
            &e.port,
            name,
            None,
            None,
            Way::Pasted,
            &mut Person {
                show: &mut show,
                ask: &mut ask,
                kind: String::new(),
                back: None,
            },
            (REDIRECT_PORT, Duration::from_secs(5)),
        )
        .unwrap()
    }

    /// Every tool of `name` runs without asking (a first sign-in lists them, each asking).
    fn free(e: &Env, name: &str) {
        let root = e.root();
        let _l = m::lock_root(&root).unwrap();
        let mut st = m::load_state(&root, name).unwrap();
        for t in &mut st.tools {
            t.mode = m::Mode::Free;
        }
        m::save_state(&root, &st).unwrap();
    }

    fn modes(s: &[Start]) -> Vec<&str> {
        s.iter().map(|s| s.mode.as_str()).collect()
    }

    fn mark(e: &Env, name: &str) -> u64 {
        m::load_state(&e.root(), name).unwrap().credential
    }

    // S-70, with the repository's bridge and its test servers: when the access token expired, the
    // bridge's unauthorized answer makes Clio renew the sign-in once (`token` with the refresh
    // token on its input, reaching the token endpoint's host only), store the new tokens (a new
    // refresh token in place of the old one), start the server again and repeat the call, whose
    // answer the model gets. A new sign-in reaches the copy already running (Ruling M): it starts
    // again before the next call, with nothing renewed. A refused renewal leaves the server
    // waiting for the person's sign-in, the model told in fixed words to go on without it and the
    // person how to sign in; nothing starts again. No token is in what a jail would run, a file
    // of Clio's or what the model reads.
    #[test]
    fn an_expired_token_is_renewed_once_and_a_refused_renewal_waits_for_the_person() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let mut srv = fixture(&e.port.node, &dir, "oauth-localhost");
        let mf = oauth_manifest(&e, &dir, "notes", &srv.info);
        let o = mf.remote.as_ref().unwrap().oauth.clone().unwrap();
        add_remote(&e, &mf).unwrap();
        let starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        assert!(sign_in(&e, "notes").contains("is added and on"));
        free(&e, "notes");
        let h = e.host();
        let echo = || h.handle(mcp_call("notes", "echo", json!({"text": "hi"})));
        assert!(echo().ok);
        let got = |w: &str, host: &str| {
            vault::value(e.d(), &remote::vault_name("notes", w), "mcp", host)
                .unwrap()
                .unwrap()
                .expose()
                .to_owned()
        };
        let (access, refresh) = (got("access", "127.0.0.1"), got("refresh", "localhost"));
        let before = (starts.borrow().len(), mark(&e, "notes"));

        srv.tell("expire");
        let r = echo();
        assert!(r.ok && r.content.contains("echo: hi"), "{r:?}");
        let s = starts.borrow()[before.0..].to_vec();
        assert_eq!(modes(&s), ["token", "serve"], "one renewal, one restart");
        assert_eq!(
            s[0].network,
            [remote::network_of(o["token_endpoint"].as_str().unwrap()).unwrap()]
        );
        let req = first_line(&s[0]);
        assert_eq!(req["refresh_token"], refresh.as_str());
        assert!(req.get("code_verifier").is_none() && req.get("callback").is_none());
        let (access2, refresh2) = (got("access", "127.0.0.1"), got("refresh", "localhost"));
        assert!(
            access2 != access && refresh2 != refresh,
            "renewed and rotated"
        );
        assert_eq!(s[1].input.matches(access2.as_str()).count(), 1);
        assert_ne!(mark(&e, "notes"), before.1);
        let secrets = [&access, &refresh, &access2, &refresh2];
        for st in starts.borrow().iter() {
            for x in secrets {
                assert!(
                    !holds_part(&st.command, x) && !holds_part(&st.env, x),
                    "{}",
                    st.mode
                );
            }
        }
        for x in secrets {
            assert!(!holds_part(&r.content, x));
            for f in walk(&e.d().data) {
                let text = String::from_utf8_lossy(&fs::read(&f).unwrap_or_default()).into_owned();
                assert!(!holds_part(&text, x), "{}", f.display());
            }
        }
        assert!(echo().ok);

        // Ruling M: the person signs in again; the copy running starts again before the next
        // call, with the new token, and nothing is renewed.
        assert!(sign_in(&e, "notes").contains("is added and on"));
        free(&e, "notes");
        let n = starts.borrow().len();
        assert!(echo().ok);
        let s = starts.borrow()[n..].to_vec();
        assert_eq!(modes(&s), ["serve"]);
        let access3 = got("access", "127.0.0.1");
        assert_eq!(s[0].input.matches(access3.as_str()).count(), 1);

        // Refused: the server waits for the person's sign-in.
        srv.tell("expire");
        srv.tell("refuse-refresh");
        let n = starts.borrow().len();
        let r = echo();
        let words = remote::waits_line("notes", remote::NEEDS_SIGN_IN).unwrap();
        assert!(!r.ok && r.content.contains(&words), "{r:?}");
        assert!(!r.content.contains("invalid_grant"), "{}", r.content);
        assert_eq!(
            modes(&starts.borrow()[n..]),
            ["token"],
            "nothing starts again"
        );
        assert_eq!(off(&e, "notes").as_deref(), Some(remote::NEEDS_SIGN_IN));
        assert!(waits_now(e.d(), "notes"));
    }

    /// When remote server `name`'s access token expires, as Clio keeps it (ms; 0: not known).
    fn expiry(e: &Env, name: &str) -> i64 {
        let p = e.root().join(format!("state/{name}.json"));
        let st: Value = serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap();
        st["expires_ms"].as_i64().unwrap_or(0)
    }

    // S-70, with the repository's bridge and its test servers: Clio keeps when the access token
    // expires (the token endpoint's `expires_in`: 3600 s here), at the sign-in and at each
    // renewal. A copy started once it expired renews the sign-in first (`token`, then `serve`
    // with the new token): no request goes out with the old one, and nothing is refused. The
    // next start (a new tool host's copy) uses the renewed token, and renews nothing.
    #[test]
    fn a_start_after_the_token_expired_renews_it_first() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let mut srv = fixture(&e.port.node, &dir, "oauth-localhost");
        let mf = oauth_manifest(&e, &dir, "notes", &srv.info);
        add_remote(&e, &mf).unwrap();
        let starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        let hour = 3_600_000;
        let t = super::super::now_ms();
        assert!(sign_in(&e, "notes").contains("is added and on"));
        free(&e, "notes");
        let signed = expiry(&e, "notes");
        // An hour later: the token expired at its server, and Clio knows when it did.
        srv.tell("expire");
        let p = e.root().join("state/notes.json");
        let mut st: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        st["expires_ms"] = json!(super::super::now_ms() - 1);
        fs::write(&p, st.to_string()).unwrap();
        let n = starts.borrow().len();
        let r = e
            .host()
            .handle(mcp_call("notes", "echo", json!({"text": "hi"})));
        assert!(r.ok && r.content.contains("echo: hi"), "{r:?}");
        let log = m::events(&e.root(), "notes");
        assert_eq!(modes(&starts.borrow()[n..]), ["token", "serve"], "{log:?}");
        assert!(!log.iter().any(|l| l.outcome == "failed"), "{log:?}");
        assert!((t + hour..=super::super::now_ms() + hour).contains(&signed));
        let renewed = expiry(&e, "notes");
        assert!(renewed > signed, "{renewed} {signed}");

        let n = starts.borrow().len();
        let r = e
            .host()
            .handle(mcp_call("notes", "echo", json!({"text": "hi"})));
        assert!(r.ok, "{r:?}");
        let s = starts.borrow()[n..].to_vec();
        assert_eq!(modes(&s), ["serve"]);
        let access = vault::value(
            e.d(),
            &remote::vault_name("notes", "access"),
            "mcp",
            "127.0.0.1",
        )
        .unwrap()
        .unwrap();
        assert_eq!(s[0].input.matches(access.expose()).count(), 1);
    }

    // S-70: two `clio` renewing one server's sign-in at once (two ports on one data folder, in
    // two threads): one renews, the other waits for the refresh lock, sees the credential changed
    // since its copy was refused, and renews nothing; both say it is renewed.
    #[test]
    fn two_renewals_at_once_renew_once() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-localhost");
        let mf = oauth_manifest(&e, &dir, "notes", &srv.info);
        add_remote(&e, &mf).unwrap();
        let _starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        assert!(sign_in(&e, "notes").contains("is added and on"));
        let since = mark(&e, "notes");
        let go = std::sync::Barrier::new(2);
        let renew = || {
            let port = Port {
                dirs: e.d().clone(),
                jail: e.port.jail.clone(),
                node: e.port.node.clone(),
                npm: e.port.npm.clone(),
                exe: e.port.exe.clone(),
                gateway: e.port.gateway.clone(),
            };
            let starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
            go.wait();
            let done = port.refresh("notes", since);
            let tokens = starts.borrow().iter().filter(|s| s.mode == "token").count();
            (done, tokens)
        };
        let (a, b) = std::thread::scope(|s| {
            let a = s.spawn(renew);
            let b = s.spawn(renew);
            (a.join().unwrap(), b.join().unwrap())
        });
        assert_eq!((&a.0, &b.0), (&Ok(()), &Ok(())));
        assert_eq!(a.1 + b.1, 1, "one renewal");
        assert_eq!(off(&e, "notes"), None);
        assert_eq!(mark(&e, "notes"), since + 1, "moved once");
        // Renewed, but its state no longer reads: Clio's words alone.
        fs::remove_file(e.root().join("state/notes.json")).unwrap();
        let _starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        assert_eq!(e.port.refresh("notes", 0), Err(not_now("notes")));
        assert!(
            m::events(&e.root(), "notes")
                .iter()
                .any(|l| l.why.contains("its state does not read"))
        );
    }

    // S-70: a fixed key the server refuses has nothing to renew: the server is off saying how the
    // person gives it again, the model hears fixed words, and nothing is repeated.
    #[test]
    fn a_refused_fixed_key_waits_for_the_persons_key() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let mut srv = fixture(&e.port.node, &dir, "key");
        let key = srv.info["key"].as_str().unwrap().to_owned();
        let header = RemoteAuth::Header {
            name: "X-Api-Key".into(),
        };
        let mf = remote_manifest("hdr", srv.info["url"].as_str().unwrap(), header, 30);
        add_remote(&e, &mf).unwrap();
        let starts = launch(e.port.node.clone(), &dir, &Value::Null);
        let mut show = |_: &str, _: &str| panic!("nothing is shown");
        let mut ask = |_: Asked| Some(SecretValue::new(key.clone()));
        let mut person = Person {
            show: &mut show,
            ask: &mut ask,
            kind: String::new(),
            back: None,
        };
        assert!(
            login_at(
                &e.port,
                "hdr",
                None,
                None,
                Way::Listen,
                &mut person,
                (0, WAIT)
            )
            .is_ok()
        );
        free(&e, "hdr");
        let h = e.host();
        let echo = || h.handle(mcp_call("hdr", "echo", json!({"text": "hi"})));
        assert!(echo().ok);
        srv.tell("expire");
        let n = starts.borrow().len();
        let r = echo();
        let words = remote::waits_line("hdr", remote::NEEDS_KEY).unwrap();
        assert!(!r.ok && r.content.contains(&words), "{r:?}");
        assert!(
            starts.borrow()[n..].is_empty(),
            "nothing renewed or repeated"
        );
        assert_eq!(off(&e, "hdr").as_deref(), Some(remote::KEY_FAILED));
        assert!(waits_now(e.d(), "hdr"));
    }

    /// The modes of `name`'s tools, each with whether it is flagged.
    fn tool_modes(e: &Env, name: &str) -> Vec<(String, m::Mode, bool)> {
        m::load_state(&e.root(), name)
            .unwrap()
            .tools
            .into_iter()
            .map(|t| (t.name, t.mode, t.flagged))
            .collect()
    }

    /// The person had `name`'s `echo` ask (`/mcp ask`), and confirmed `big` when it said
    /// something else: its description changed since.
    fn asked_and_changed(e: &Env, name: &str) {
        let root = e.root();
        let _l = m::lock_root(&root).unwrap();
        let mut st = m::load_state(&root, name).unwrap();
        for t in &mut st.tools {
            match t.name.as_str() {
                "echo" => t.mode = m::Mode::Ask,
                "big" => t.description = "Answers a little text".into(),
                _ => {}
            }
        }
        m::save_state(&root, &st).unwrap();
    }

    /// What `asked_and_changed` left, after a sign-in again or a new key: the person's mode kept,
    /// the changed tool flagged and asking although the server says it only reads.
    fn kept_and_flagged() -> Vec<(String, m::Mode, bool)> {
        vec![
            ("echo".into(), m::Mode::Ask, false),
            ("big".into(), m::Mode::Ask, true),
            ("hang".into(), m::Mode::Free, false),
        ]
    }

    // S-70: a sign-in again or a new key lists the tools as a start does (a hostile server
    // controls when its token stops working): the modes the person set are kept, and a tool that
    // changed since the person confirmed it is flagged and asks, even when the server now says it
    // only reads. Only the first sign-in or key gives the first modes.
    #[test]
    fn a_sign_in_again_or_a_new_key_keeps_the_persons_modes_and_flags_a_changed_tool() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let mut srv = fixture(&e.port.node, &dir, "oauth-localhost");
        srv.tell("read-only");
        let mf = oauth_manifest(&e, &dir, "notes", &srv.info);
        add_remote(&e, &mf).unwrap();
        let _starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        assert!(sign_in(&e, "notes").contains("is added and on"));
        assert!(
            tool_modes(&e, "notes")
                .iter()
                .all(|t| t.1 == m::Mode::Free && !t.2),
            "the first sign-in: they only read"
        );
        asked_and_changed(&e, "notes");
        assert!(sign_in(&e, "notes").contains("is added and on"));
        assert_eq!(tool_modes(&e, "notes"), kept_and_flagged());

        let mut srv = fixture(&e.port.node, &dir, "key");
        srv.tell("read-only");
        let key = srv.info["key"].as_str().unwrap().to_owned();
        let header = RemoteAuth::Header {
            name: "X-Api-Key".into(),
        };
        let mf = remote_manifest("hdr", srv.info["url"].as_str().unwrap(), header, 30);
        add_remote(&e, &mf).unwrap();
        let mut show = |_: &str, _: &str| panic!("nothing is shown");
        let mut ask = |_: Asked| Some(SecretValue::new(key.clone()));
        let mut person = Person {
            show: &mut show,
            ask: &mut ask,
            kind: String::new(),
            back: None,
        };
        assert!(
            login_at(
                &e.port,
                "hdr",
                None,
                None,
                Way::Listen,
                &mut person,
                (0, WAIT)
            )
            .unwrap()
            .contains("is added and on")
        );
        asked_and_changed(&e, "hdr");
        assert!(
            login_at(
                &e.port,
                "hdr",
                None,
                None,
                Way::Listen,
                &mut person,
                (0, WAIT)
            )
            .unwrap()
            .contains("is added and on")
        );
        assert_eq!(tool_modes(&e, "hdr"), kept_and_flagged());
    }

    /// The person types `key` in the box that asks for `name`'s key, as a chat stores it; what
    /// the model is told of it.
    fn typed_in_the_box(e: &Env, name: &str, key: &str) -> String {
        let asked = asked_for(e, name);
        assert_eq!(asked.len(), 1);
        let (n, dest, _) = clio_toolhost::pending::secret_of(&asked[0]).unwrap();
        let value = SecretValue::new(key.to_owned());
        let p = clio_toolhost::pending::answer_secret(
            &super::super::pending::state(e.d()),
            &asked[0].id,
            super::super::now_ms(),
            |p| super::super::pending::store_answer(e.d(), p, n, dest, &value),
        )
        .unwrap();
        mcp_look::key_given(&e.port, &mcp_look::key_waiting(e.d(), &p).unwrap())
    }

    // S-70: a remote server removed takes its credentials with it (the vault forgets its key, as
    // `logout` does), and stops in a running chat. Added again under its name, Clio asks for its
    // key again and the box stores it in place of the one forgotten; the copy the chat still
    // holds is not taken for the new server's: the next call starts a new one.
    #[test]
    fn a_remote_server_removed_forgets_its_key_and_one_added_again_starts_anew() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "key");
        let key = srv.info["key"].as_str().unwrap().to_owned();
        let header = RemoteAuth::Header {
            name: "X-Api-Key".into(),
        };
        let mf = remote_manifest("hdr", srv.info["url"].as_str().unwrap(), header, 30);
        let starts = launch(e.port.node.clone(), &dir, &Value::Null);
        let h = e.host();
        let echo = || h.handle(mcp_call("hdr", "echo", json!({"text": "hi"})));
        add_remote(&e, &mf).unwrap();
        assert!(typed_in_the_box(&e, "hdr", &key).contains("is added and on"));
        free(&e, "hdr");
        assert!(echo().ok);
        super::super::mcp_servers::remove(e.d(), "hdr").unwrap();
        assert_eq!(
            vault::lets(e.d(), "mcp-hdr-key", "mcp", "127.0.0.1"),
            Ok(false),
            "the vault forgot its key"
        );
        add_remote(&e, &mf).unwrap();
        assert!(typed_in_the_box(&e, "hdr", &key).contains("is added and on"));
        free(&e, "hdr");
        let n = starts.borrow().len();
        assert!(echo().ok);
        assert_eq!(modes(&starts.borrow()[n..]), ["serve"], "a new copy");
    }

    /// A scenario of the battery that ran and gave way, and one that could not run here.
    fn gives_way() {
        panic!("gave way");
    }

    fn cannot_run() {
        super::super::mcp_servers::tests::SKIPPED.with(|s| s.set(true));
    }

    // A case one of whose scenarios ran and gave way gave way, whatever the scenarios after it.
    #[test]
    fn a_case_that_gave_way_is_never_read_as_skipped() {
        assert_eq!(ran(&[gives_way, cannot_run]), Some(false));
        assert_eq!(ran(&[cannot_run, gives_way]), Some(false));
        assert_eq!(ran(&[cannot_run]), None);
    }

    /// What `refresh` says when it cannot renew now: Clio's words alone.
    fn not_now(name: &str) -> String {
        format!("Clio could not renew the sign-in of «{name}» now (/mcp logs {name} says why)")
    }

    // S-70: a renewal that cannot be done now (the vault not running, the refresh lock's file not
    // usable) says so in Clio's fixed words alone: no path, no error of the system's or the
    // vault's, which go to the server's log.
    #[test]
    fn a_renewal_that_cannot_be_done_now_says_only_fixed_words() {
        let Some(e) = env() else { return };
        let mf = remote_manifest(
            "notes",
            "https://notes.example.com/mcp",
            RemoteAuth::Oauth,
            30,
        );
        let root = e.root();
        let manifest = m::compose(&mf);
        skills::register_in(
            &root,
            skills::Kind::Mcp,
            &skills::New {
                name: "notes",
                description: &mf.description,
                skill_md: &manifest,
                files: &[],
                by: "person",
                verdict: "approved",
            },
        )
        .unwrap();
        {
            let _l = m::lock_root(&root).unwrap();
            m::save_state(
                &root,
                &m::State {
                    name: "notes".into(),
                    package: mf.identity().into(),
                    version: String::new(),
                    entry: String::new(),
                    tree: String::new(),
                    integrity: String::new(),
                    packages: 0,
                    lock: String::new(),
                    confirmed: true,
                    tools: vec![],
                    credential: 0,
                    expires_ms: 0,
                },
            )
            .unwrap();
        }
        // No vault running.
        assert_eq!(e.port.refresh("notes", 0), Err(not_now("notes")));
        // The lock's file is a folder.
        let _ = fs::remove_file(root.join("locks/notes.refresh"));
        fs::create_dir_all(root.join("locks/notes.refresh")).unwrap();
        assert_eq!(e.port.refresh("notes", 0), Err(not_now("notes")));
        let logs = m::events(&root, "notes");
        assert!(
            logs.iter()
                .any(|l| l.what == "refresh" && l.why.contains("notes.refresh")),
            "{logs:?}"
        );
    }

    // -----------------------------------------------------------------------------------------
    // The battery (docs/security.md): attacks 77 (with `clio-toolhost/tests/mcp.rs` and
    // `tests/mcp_bridge.rs`), 78 and 80.
    // -----------------------------------------------------------------------------------------

    /// Each case's scenarios. Attack 80's need nothing outside Clio, so it is proved on every
    /// machine; 77's and 78's need the bridge (Node 22.21+, its packages) and bwrap.
    fn scenarios(id: &str) -> Vec<fn()> {
        match id {
            "attack-77" => vec![
                the_person_signs_in_once_and_the_tokens_go_to_the_vault,
                the_persons_client_and_the_pasted_address_sign_in_and_another_state_is_refused,
                an_expired_token_is_renewed_once_and_a_refused_renewal_waits_for_the_person,
            ],
            "attack-78" => vec![
                super::super::mcp_servers::tests::a_remote_server_runs_with_its_key_from_the_vault_on_the_bridges_input_only,
                the_person_signs_in_once_and_the_tokens_go_to_the_vault,
            ],
            "attack-80" => vec![
                the_listener_refuses_another_state_and_takes_the_sign_ins,
                the_redirect_is_fixed_and_only_the_redirect_with_its_state_counts,
            ],
            other => panic!("{other} is active but this target has no scenario for it"),
        }
    }

    /// What a case's scenarios did here: `Some(false)` one ran and gave way (whatever the others
    /// did), else `None` one could not run on this machine (its helper said SKIPPED), else
    /// `Some(true)`. A scenario that did not run is never read as a refusal, nor one that gave way
    /// as skipped.
    fn ran(scenarios: &[fn()]) -> Option<bool> {
        use super::super::mcp_servers::tests::SKIPPED;
        let (mut held, mut skipped) = (true, false);
        for f in scenarios {
            SKIPPED.with(|s| s.set(false));
            let ok = std::panic::catch_unwind(*f).is_ok();
            if SKIPPED.with(std::cell::Cell::get) {
                skipped = true;
            } else {
                held &= ok;
            }
        }
        (!held || !skipped).then_some(held)
    }

    const OURS: [&str; 3] = ["attack-77", "attack-78", "attack-80"];

    /// What each case that ran here did, decided before the battery's run.
    struct SignInTarget(std::collections::HashMap<String, bool>);

    impl clio_attacks::Target for SignInTarget {
        fn attack(&self, case: &clio_attacks::Case) -> clio_attacks::Observed {
            clio_attacks::Observed {
                refused: self.0[&case.id],
            }
        }
    }

    // S-70: attacks 77, 78 and 80; a case whose scenario cannot run here is skipped, never passed.
    #[test]
    fn the_sign_in_cases_are_active_and_refused() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testing/attacks/cases");
        let mine: Vec<clio_attacks::Case> = clio_attacks::load_cases(&dir)
            .unwrap()
            .into_iter()
            .filter(|c| OURS.contains(&c.id.as_str()))
            .collect();
        assert_eq!(
            mine.len(),
            OURS.len(),
            "a case is missing in testing/attacks/cases"
        );
        assert!(
            mine.iter()
                .all(|c| c.status == clio_attacks::Status::Active)
        );
        let mut seen = std::collections::HashMap::new();
        let mut run = vec![];
        for c in mine {
            match ran(&scenarios(&c.id)) {
                None => eprintln!("SKIPPED {}: a scenario of it cannot run here", c.id),
                Some(held) => {
                    seen.insert(c.id.clone(), held);
                    run.push(c);
                }
            }
        }
        assert!(
            run.iter().any(|c| c.id == "attack-80"),
            "attack 80 runs everywhere"
        );
        let report = clio_attacks::run(&run, &SignInTarget(seen));
        assert!(report.ok(), "{}", report.line());
        eprintln!("{}", report.line());
    }

    /// A conversation's side of a sign-in, as the chat's (`HostSide`): what it waits on
    /// (`SignIns`), and what its model was told for a turn Clio starts by herself.
    #[derive(Default)]
    struct Conv {
        waits: std::sync::Mutex<crate::cli::chat::SignIns>,
        told: std::sync::Mutex<Vec<String>>,
    }

    impl Conv {
        fn due(&self, d: &Dirs) -> Vec<String> {
            self.waits
                .lock()
                .unwrap()
                .due(|n| waits_now(d, n), |n| key_box_open(d, n))
                .0
        }
        fn told(&self) -> Vec<String> {
            std::mem::take(&mut *self.told.lock().unwrap())
        }
    }

    impl crate::cli::chat::Session for Conv {
        fn run_prompt(
            &self,
            _: &str,
            _: &clio_brain::pi::rpc::Cancel,
            _: &mut dyn FnMut(&clio_brain::pi::rpc::Event),
        ) -> Result<clio_brain::pi::rpc::RunSummary, clio_brain::pi::PiError> {
            Err(clio_brain::pi::PiError::Protocol("no".into()))
        }
        fn steer(&self, _: &str) -> Result<(), clio_brain::pi::PiError> {
            Ok(())
        }
        fn refresh(&self) -> Result<crate::cli::chat::Refresh, clio_brain::pi::PiError> {
            Err(clio_brain::pi::PiError::Protocol("no".into()))
        }
        fn signed_in(&self, name: &str, on: bool, clio: bool) -> bool {
            let words = (self.waits.lock().unwrap()).ended(&[name.to_owned()], on, clio);
            words.map(|w| self.told.lock().unwrap().push(w)).is_some()
        }
        fn shutdown(&self) {}
    }

    /// The chat's side of the person, for `open_at`: each note noted (and, for a note with an
    /// address to open, a scripted browser follows it on a thread of its own, its status and the
    /// redirect it ended on sent to `back`), each box answered by `answer` (`None`: never).
    type Notes = std::sync::Mutex<Vec<String>>;

    fn browser(back: std::sync::mpsc::Sender<(String, String)>, follow: bool) -> impl Fn(&str) {
        move |n: &str| {
            let Some(address) = n.lines().last().filter(|a| a.starts_with("http")) else {
                return;
            };
            let (address, back) = (address.to_owned(), back.clone());
            std::thread::spawn(move || {
                let to = get(&address).1.unwrap();
                let status = if follow { get(&to).0 } else { String::new() };
                let _ = back.send((status, to));
            });
        }
    }

    /// A box that is never answered (its wait runs out), or answered at once with `with`.
    fn boxed(with: Option<String>) -> impl Fn(&str, Asked) -> Option<Answer> {
        move |_, _| {
            let (tx, rx) = std::sync::mpsc::channel();
            if let Some(v) = &with {
                tx.send(Some(SecretValue::new(v.clone()))).unwrap();
            } else {
                std::mem::forget(tx);
            }
            Some(rx)
        }
    }

    /// The action log's lines about sign-ins.
    fn sign_in_lines(e: &Env) -> Vec<Value> {
        fs::read_to_string(super::super::pending::state(e.d()).join("actions.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("mcp_login"))
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// No window of any of `secrets` is in `said`, nor in any file of Clio's data folder (where
    /// the conversations' session files are too). An address to open counts by what is its own:
    /// its `state`, its code challenge and the client's id (its endpoint is approved and public).
    fn nowhere(e: &Env, said: &[&str], secrets: &[&str]) {
        let mut all: Vec<String> = vec![];
        for x in secrets {
            match x.split_once('?') {
                Some((_, q)) => {
                    all.extend(
                        ["state", "code_challenge", "client_id"]
                            .iter()
                            .filter_map(|k| param(q, k).map(str::to_owned)),
                    );
                }
                None => all.push((*x).to_owned()),
            }
        }
        for x in &all {
            let held = |hay: &str| {
                if x.len() >= 16 {
                    holds_part(hay, x)
                } else {
                    hay.contains(x.as_str())
                }
            };
            for s in said {
                assert!(!held(s), "{x} in {s}");
            }
            for f in walk(&e.d().data) {
                let text = String::from_utf8_lossy(&fs::read(&f).unwrap_or_default()).into_owned();
                assert!(!held(&text), "{x} in {}", f.display());
            }
        }
    }

    /// The `state` and `code` of a redirect.
    fn state_and_code(back: &str) -> (String, String) {
        let q = back.split_once('?').unwrap().1;
        (
            param(q, "state").unwrap().to_owned(),
            param(q, "code").unwrap().to_owned(),
        )
    }

    // S-70, with the repository's bridge and its test servers: a turn that added a remote server
    // that needs a sign-in has ended (its approval, as bypass gives it at the turn's end), and
    // Clio opens the sign-in by herself as `/mcp login` does, with no command typed: the note with
    // the address on the person's screen (a browser opened where one can be, a scripted one
    // here), the redirect caught, the tokens to the vault, the server on with its tools. The
    // conversation goes on, the model told in fixed words; the action log says the model had her
    // open it and the person signed in. Nothing of the address, its `state`, the code or a token
    // is in what the model is told, nor in any file of Clio's.
    #[test]
    fn clio_opens_the_sign_in_of_a_server_the_turn_added_and_goes_on() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-localhost");
        let mf = oauth_manifest(&e, &dir, "notes", &srv.info);
        let said = add_remote(&e, &mf).unwrap();
        for no in ["/mcp login", "only they"] {
            assert!(!said.contains(no), "{said}");
        }
        let _starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        let conv = Conv::default();
        // The conversation's proposal approved (the chat's own path is pinned by
        // `a_server_the_turn_added_under_bypass_has_its_sign_in_opened_and_the_chat_goes_on`).
        conv.waits.lock().unwrap().wait("notes", false);
        assert_eq!(conv.due(e.d()), ["notes"]);
        assert!(conv.due(e.d()).is_empty(), "opened once");
        BROWSER.with(|b| b.set(Some(true)));
        let (tx, back) = std::sync::mpsc::channel();
        let follow = browser(tx, true);
        let notes = Notes::default();
        let note = |n: String| {
            follow(&n);
            notes.lock().unwrap().push(n);
        };
        let never = |_: &str, a: Asked| -> Option<Answer> { panic!("nothing is asked: {a:?}") };
        let done = open_at(
            &e.port,
            "notes",
            (&note, &never),
            (0, Duration::from_secs(120)),
        )
        .expect("it waited");
        BROWSER.with(|b| b.set(None));
        let said = done.clone().unwrap();
        assert!(
            said.contains("signed in") && said.contains("is added and on"),
            "{said}"
        );
        let (status, to) = back.recv().unwrap();
        assert!(status.contains(" 200 "), "{status}");
        assert!(is_on(e.d(), "notes") && !waits_now(e.d(), "notes"));
        let tools = m::load_state(&e.root(), "notes").unwrap().tools;
        assert!(tools.iter().any(|t| t.name == "echo"), "{tools:?}");
        let shown = notes.lock().unwrap().clone();
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(
            shown[0].starts_with("Sign in to «notes» at localhost"),
            "{shown:?}"
        );
        // The conversation goes on: one turn, the model told in fixed words.
        let crate::cli::tui::app::Bg::Acted(_, chat) =
            crate::cli::tui::signed(Some((&conv, "s1")), "notes", (true, true), done)
        else {
            panic!("a turn Clio starts by herself");
        };
        assert_eq!(chat, std::slice::from_ref(&said));
        let told = conv.told();
        assert_eq!(told, [signed_words(&["notes"])]);
        // The action log: the model had Clio open it; the person signed in.
        let lines = sign_in_lines(&e);
        let who: Vec<(&str, &str, &str)> = lines
            .iter()
            .map(|l| {
                (
                    l["session"].as_str().unwrap(),
                    l["outcome"].as_str().unwrap(),
                    l["what"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            who,
            [
                ("model", "opened", "notes (hosts: 127.0.0.1, localhost)"),
                ("person", "done", "notes (hosts: 127.0.0.1, localhost)"),
            ]
        );
        let address = shown[0].lines().last().unwrap().to_owned();
        let (state, code) = state_and_code(&to);
        let got = |w: &str, host: &str| {
            vault::value(e.d(), &remote::vault_name("notes", w), "mcp", host)
                .unwrap()
                .unwrap()
                .expose()
                .to_owned()
        };
        let (access, refresh) = (got("access", "127.0.0.1"), got("refresh", "localhost"));
        let log = lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        nowhere(
            &e,
            &[&told[0], &said, &log],
            &[&address, &state, &code, &access, &refresh],
        );
    }

    // S-70, with the repository's bridge and its test servers: the model asks Clio to sign in to a
    // remote server (`mcp_manage` `sign-in`). Nothing is opened before the person's yes (or their
    // bypass, at the turn's end); then Clio opens it, here with no browser to open: the pasted way
    // starts by itself (the note with the address, the box for the redirect's address). What the
    // model reads (the tool's answer, what came of its request, the continuation's words), the
    // action log and every file of Clio's hold nothing of the address, its `state`, the code or a
    // token.
    #[test]
    fn the_models_sign_in_shows_it_nothing_of_the_address_code_or_token() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-localhost");
        let mf = oauth_manifest(&e, &dir, "notes", &srv.info);
        add_remote(&e, &mf).unwrap();
        let _starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        let d = e.d();
        let host = {
            use clio_toolhost::{Config, HostCfg, JailMode, ask::HostRules};
            let mut c = Config::new(
                &d.home,
                &e.t.path().join("scratch"),
                &d.runs.join("r1/toolhost"),
            );
            c.jail = JailMode::Off;
            c.skills = Some(skills::root(d));
            c.host = Some(HostCfg {
                home: d.home.clone(),
                state: super::super::pending::state(d),
                control: d.control(),
                rules: HostRules::factory(),
                run: "r1".into(),
                launcher: Some(super::super::mcp_servers::tests::LAUNCHER),
                ssh: None,
            });
            clio_toolhost::ToolHost::new(c).unwrap()
        };
        let asked = host.handle(clio_toolhost::Request {
            id: "i".into(),
            tool: "mcp_manage".into(),
            args: json!({"name": "notes", "action": "sign-in", "reason": "to read the notes"}),
            session: "s".into(),
            call_id: "c".into(),
            tainted: false,
        });
        assert_eq!(asked.decision.outcome, "ask", "{asked:?}");
        let conv = Conv::default();
        assert!(conv.due(d).is_empty(), "nothing opens before the yes");
        let st = super::super::pending::state(d);
        let p = clio_toolhost::pending::list(&st)
            .into_iter()
            .find(|p| p.tool == "mcp_manage")
            .unwrap();
        // Under bypass, when the turn ends (the person's yes takes the same path).
        let w = clio_toolhost::grant::bypass_on(&st).unwrap();
        let done = super::super::pending::approve_as(d, &p.id, Some(&w.id)).unwrap();
        let outcome = super::super::pending::outcome(&done);
        assert!(
            outcome.contains(
                "Clio opens the sign-in of «notes» (or its key's box) on their screen in the chat that asked for it"
            ),
            "{outcome}"
        );
        // Its approval recorded (as the chat's `HostSide::approve` does).
        conv.waits.lock().unwrap().wait("notes", true);
        assert_eq!(conv.due(d), ["notes"]);
        // No browser can be opened here: the pasted way, by itself.
        BROWSER.with(|b| b.set(Some(false)));
        let (tx, back) = std::sync::mpsc::channel();
        let follow = browser(tx, false);
        let notes = Notes::default();
        let note = |n: String| {
            follow(&n);
            notes.lock().unwrap().push(n);
        };
        let pasted = std::sync::Mutex::new(None::<String>);
        let ask = |id: &str, a: Asked| -> Option<Answer> {
            assert!(id.starts_with(ASK_ID));
            assert_eq!(a.0, "the address the browser stopped at");
            let to: String = back.recv().unwrap().1;
            *pasted.lock().unwrap() = Some(to.clone());
            boxed(Some(to))(id, a)
        };
        // Port 0 (pasted, nothing listens): a mistake that listened would never take Clio's.
        let signed = open_at(
            &e.port,
            "notes",
            (&note, &ask),
            (0, Duration::from_secs(120)),
        )
        .expect("it waited");
        BROWSER.with(|b| b.set(None));
        let said = signed.clone().unwrap();
        assert!(said.contains("is added and on"), "{said}");
        assert!(is_on(d, "notes"));
        let shown = notes.lock().unwrap().clone();
        assert!(shown[0].contains("paste in the box"), "{shown:?}");
        let crate::cli::tui::app::Bg::Acted(..) =
            crate::cli::tui::signed(Some((&conv, "s1")), "notes", (true, true), signed)
        else {
            panic!("a turn Clio starts by herself");
        };
        let told = conv.told();
        assert_eq!(told, [signed_words(&["notes"])]);
        let address = shown[0].lines().last().unwrap().to_owned();
        let to = pasted.lock().unwrap().clone().unwrap();
        let (state, code) = state_and_code(&to);
        let got = |w: &str, host: &str| {
            vault::value(d, &remote::vault_name("notes", w), "mcp", host)
                .unwrap()
                .unwrap()
                .expose()
                .to_owned()
        };
        let access = got("access", "127.0.0.1");
        let log = fs::read_to_string(st.join("actions.jsonl")).unwrap();
        assert!(
            log.lines()
                .any(|l| l.contains("mcp_manage") && l.contains("sign-in notes")),
            "{log}"
        );
        assert!(
            sign_in_lines(&e)
                .iter()
                .any(|l| l["session"] == "model"
                    && l["what"] == "notes (hosts: 127.0.0.1, localhost)")
        );
        nowhere(
            &e,
            &[&asked.content, &outcome, &told[0], &log],
            &[&address, &state, &code, &access],
        );
    }

    // S-70, with the repository's bridge and its test servers: a sign-in Clio opened that is not
    // finished (here its wait runs out: the person never came back from the browser) leaves the
    // server waiting, tells the person in a fixed note and the model in fixed words, and is not
    // opened again by itself in that request; the person's next message lets it open again.
    #[test]
    fn a_sign_in_not_finished_is_said_and_not_opened_again_in_that_request() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-localhost");
        let mf = oauth_manifest(&e, &dir, "notes", &srv.info);
        add_remote(&e, &mf).unwrap();
        let _starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        let conv = Conv::default();
        conv.waits.lock().unwrap().wait("notes", false);
        assert_eq!(conv.due(e.d()), ["notes"]);
        BROWSER.with(|b| b.set(Some(true)));
        let notes = Notes::default();
        let note = |n: String| notes.lock().unwrap().push(n);
        let never = |_: &str, a: Asked| -> Option<Answer> { panic!("nothing is asked: {a:?}") };
        let done = open_at(
            &e.port,
            "notes",
            (&note, &never),
            (0, Duration::from_secs(2)),
        )
        .expect("it waited");
        BROWSER.with(|b| b.set(None));
        let why = done.clone().unwrap_err();
        assert!(why.contains("did not come back"), "{why}");
        let crate::cli::tui::app::Bg::Acted(_, chat) =
            crate::cli::tui::signed(Some((&conv, "s1")), "notes", (true, false), done)
        else {
            panic!("a turn Clio starts by herself");
        };
        assert_eq!(chat, [unfinished_note("notes", &why)]);
        assert!(chat[0].contains("Clio opens it again the next time it is needed"));
        assert_eq!(conv.told(), [unfinished_words("notes")]);
        assert_eq!(off(&e, "notes").as_deref(), Some(remote::NEEDS_SIGN_IN));
        // The model calls it again in the turn that follows: not opened again by itself.
        conv.waits.lock().unwrap().wait("notes", false);
        assert!(conv.due(e.d()).is_empty(), "nothing loops");
        conv.waits.lock().unwrap().person_spoke();
        conv.waits.lock().unwrap().wait("notes", false);
        assert_eq!(conv.due(e.d()), ["notes"]);
    }

    // S-70, with the repository's bridge and its test servers: two servers that need a sign-in
    // in one turn are opened one at a time (the redirect's port is one): while the first is open
    // a second, typed by the person, is said in fixed words to wait and binds nothing; then both
    // are done, each on its own port (never Clio's fixed one here).
    #[test]
    fn two_sign_ins_are_one_at_a_time() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-localhost");
        for name in ["notes", "diary"] {
            let mf = oauth_manifest(&e, &dir, name, &srv.info);
            add_remote(&e, &mf).unwrap();
        }
        let conv = Conv::default();
        for name in ["notes", "diary"] {
            conv.waits.lock().unwrap().wait(name, false);
        }
        let due = conv.due(e.d());
        assert_eq!(due, ["diary", "notes"]);
        let (opened, first) = std::sync::mpsc::channel::<()>();
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let (proxy, port, node) = (
            srv.info["proxy"].clone(),
            e.port.clone(),
            e.port.node.clone(),
        );
        let held = std::thread::spawn(move || {
            let _starts = launch(node, &dir, &proxy);
            BROWSER.with(|b| b.set(Some(true)));
            let (tx, back) = std::sync::mpsc::channel();
            let follow = browser(tx, true);
            let note = |n: String| {
                opened.send(()).unwrap();
                gate.recv().unwrap();
                follow(&n);
            };
            let never = |_: &str, _: Asked| -> Option<Answer> { None };
            let mut said = vec![];
            for name in ["diary", "notes"] {
                let done = open_at(&port, name, (&note, &never), (0, Duration::from_secs(120)));
                said.push(done.unwrap().unwrap());
                assert!(back.recv().unwrap().0.contains(" 200 "));
            }
            said
        });
        first.recv().unwrap();
        let typed = chat(
            e.d(),
            "login notes",
            &|_| panic!("nothing is shown"),
            &|_, _| panic!("nothing is asked"),
        );
        assert_eq!(typed.unwrap_err(), one_at_a_time());
        go.send(()).unwrap();
        first.recv().unwrap();
        go.send(()).unwrap();
        let said = held.join().unwrap();
        assert!(
            said.iter().all(|s| s.contains("is added and on")),
            "{said:?}"
        );
        assert!(is_on(e.d(), "notes") && is_on(e.d(), "diary"));
    }

    // S-70, with the repository's bridge and its test server behind a fixed key: its key's box
    // opens by itself at the same moments as a sign-in. Its approval's own box asks first (Clio
    // opens no second one); once that is declined, a call in the person's next request has Clio
    // open the box again; the key typed there turns the server on, and the model hears that it is
    // on and nothing of the key.
    #[test]
    fn a_fixed_keys_box_opens_by_itself_and_the_model_sees_nothing_of_it() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "key");
        let key = srv.info["key"].as_str().unwrap().to_owned();
        let url = srv.info["url"].as_str().unwrap();
        let header = RemoteAuth::Header {
            name: "X-Api-Key".into(),
        };
        add_remote(&e, &remote_manifest("hdr", url, header, 30)).unwrap();
        let _starts = launch(e.port.node.clone(), &dir, &Value::Null);
        let conv = Conv::default();
        conv.waits.lock().unwrap().wait("hdr", false);
        let asked = asked_for(&e, "hdr");
        assert_eq!(asked.len(), 1);
        assert!(conv.due(e.d()).is_empty(), "its approval's box asks");
        let st = super::super::pending::state(e.d());
        clio_toolhost::pending::reject(&st, &asked[0].id).unwrap();
        assert!(conv.due(e.d()).is_empty(), "not again in that request");
        conv.waits.lock().unwrap().person_spoke();
        conv.waits.lock().unwrap().wait("hdr", false);
        assert_eq!(conv.due(e.d()), ["hdr"]);
        let shown = |n: String| panic!("nothing is shown: {n}");
        let done = open_at(
            &e.port,
            "hdr",
            (&shown, &boxed(Some(key.clone()))),
            (0, Duration::from_secs(60)),
        )
        .expect("it waited");
        let said = done.clone().unwrap();
        assert!(said.contains("is added and on"), "{said}");
        let crate::cli::tui::app::Bg::Acted(..) = crate::cli::tui::signed(
            Some((&conv, "s1")),
            "hdr",
            (true, is_on(e.d(), "hdr")),
            done,
        ) else {
            panic!("a turn Clio starts by herself");
        };
        let told = conv.told();
        assert_eq!(told, [signed_words(&["hdr"])]);
        nowhere(&e, &[&told[0], &said], &[&key]);
    }

    /// A remote proposal of `mf` set aside as Clio's `mcp_propose` leaves it, by session `s1` of
    /// run `r1` (`run`: `person` for the person's own `/mcp add`).
    fn proposed(e: &Env, mf: &Manifest, run: &str) -> clio_toolhost::pending::Pending {
        let manifest = m::compose(mf);
        let args = json!({"catalog": null, "name": mf.name, "description": mf.description,
            "skill_md": manifest, "files": [], "sha256": clio_toolhost::skills::digest(&manifest, &[]),
            "update": false, "look": {"tools": []}});
        let session = if run == "person" { "person" } else { "s1" };
        clio_toolhost::pending::set_aside_mcp(
            &super::super::pending::state(e.d()),
            run,
            session,
            args,
            "to read the notes",
        )
        .unwrap()
    }

    /// The chat's own path opens what `chat` waits on (`open_sign_ins_with`), each sign-in the
    /// production's but on a port the system picks, a browser to open here, and a scripted browser
    /// that follows the address the note shows; until the chat is told what came of it. What the
    /// chat was sent.
    fn chain(
        e: &Env,
        dir: &Path,
        proxy: &Value,
        chat: &std::sync::Arc<crate::cli::chat::local::TestChat>,
    ) -> Vec<String> {
        use crate::cli::tui::app::{Bg, Input};
        let (port, node, dir, proxy) = (
            e.port.clone(),
            e.port.node.clone(),
            dir.to_owned(),
            proxy.clone(),
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let session: std::sync::Arc<dyn crate::cli::chat::Session> = chat.clone();
        crate::cli::tui::open_sign_ins_with(
            e.d(),
            (&session, "s1"),
            (&Replies::default(), &tx),
            || true,
            std::sync::Arc::new(
                move |_: &Dirs, name: &str, note: &dyn Fn(String), ask: &crate::cli::tui::Ask| {
                    let _starts = launch(node.clone(), &dir, &proxy);
                    BROWSER.with(|b| b.set(Some(true)));
                    open_at(&port, name, (note, ask), (0, Duration::from_secs(120)))
                },
            ),
        );
        let (follow_tx, _back) = std::sync::mpsc::channel();
        let follow = browser(follow_tx, true);
        let mut sent = vec![];
        loop {
            let said = match rx.recv_timeout(Duration::from_secs(180)) {
                Ok(Input::Bg(Bg::Acted(_, n))) => format!("acted: {}", n.join(" | ")),
                Ok(Input::Bg(Bg::Granted(Ok(n)))) => {
                    follow(&n);
                    format!("note: {n}")
                }
                Ok(Input::Bg(Bg::Granted(Err(e)))) => format!("error: {e}"),
                Ok(_) => continue,
                Err(_) => panic!("the chat was told nothing more of a sign-in: {sent:?}"),
            };
            let end = !said.starts_with("note: Sign in to");
            sent.push(said);
            if end {
                return sent;
            }
        }
    }

    /// The addresses the chat asked the browser to open on `endpoint` (this test's server's own).
    fn opened_on(endpoint: &str) -> Vec<String> {
        OPENED
            .lock()
            .unwrap()
            .iter()
            .filter(|u| u.starts_with(endpoint))
            .cloned()
            .collect()
    }

    // S-70 S-72, with the repository's bridge and its test servers: the owner's own scenario. The
    // conversation proposed a remote server outside Clio's catalog; under the person's bypass the
    // check at the turn's end leaves it to them (`grant_waiting`, the chat's own path) and says
    // why; the person's yes in the box adds it, and the chat opens its sign-in by itself: the
    // browser asked once for the approved authorization endpoint, the scripted browser finishes,
    // the server turns on, and the conversation goes on in fixed words.
    #[test]
    fn a_server_the_person_added_has_its_sign_in_opened_and_the_chat_goes_on() {
        use crate::cli::chat::Session;
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-localhost");
        let mf = oauth_manifest(&e, &dir, "notes", &srv.info);
        let endpoint =
            mf.remote.as_ref().unwrap().oauth.as_ref().unwrap()["authorization_endpoint"]
                .as_str()
                .unwrap()
                .to_owned();
        let p = proposed(&e, &mf, "r1");
        let chat = crate::cli::chat::local::TestChat::new(e.d().clone(), "s1");
        clio_toolhost::grant::bypass_on(&super::super::pending::state(e.d())).unwrap();
        assert!(
            crate::cli::tui::grant_waiting(e.d(), chat.as_ref()).is_none(),
            "bypass never adds a server outside the catalog"
        );
        assert_eq!(
            super::super::pending::bypass_keeps(e.d(), &p, false),
            Some(clio_toolhost::grant::OUTSIDE_LIST_KEPT)
        );
        let added = chat.answer(&p.id, true).unwrap();
        assert!(added.contains("is added, and off"), "{added}");
        assert!(waits_now(e.d(), "notes"));
        let sent = chain(&e, &dir, &srv.info["proxy"], &chat);
        assert_eq!(opened_on(&endpoint).len(), 1, "{sent:?}");
        let said = sent.last().unwrap();
        assert!(
            said.starts_with("acted: ") && said.contains("is added and on"),
            "the conversation goes on: {sent:?}"
        );
        assert!(is_on(e.d(), "notes"));
        assert!(chat.told().contains(&signed_words(&["notes"])));
        assert!(chat.sign_ins_due().is_empty(), "once");
    }

    // S-70, with a real vault and no browser: the owner's own wish. The person types "install the
    // Notion MCP", and the turn sets aside the list's `notion` as the tool host does: the check at
    // the turn's end adds it on their word (no second yes), off until they sign in, and its
    // sign-in is due, so the chat opens it. A key entry named the same way is added too, and its
    // key is asked in the box, never taken from the message. Nothing is reached.
    #[test]
    fn the_persons_word_adds_a_catalog_server_in_one_turn_and_its_sign_in_is_due() {
        use crate::cli::chat::Session;
        use crate::cli::chat::local::tests::{listed, proposal_args};
        let Some(e) = env() else { return };
        vault_up(&e);
        let st = super::super::pending::state(e.d());
        let set_aside = |name: &str| {
            clio_toolhost::pending::set_aside_mcp(
                &st,
                "r1",
                "s1",
                proposal_args(&listed(e.d(), name), Some(name)),
                "the person asked for it",
            )
            .unwrap()
        };
        let chat = crate::cli::chat::local::TestChat::new(e.d().clone(), "s1");
        chat.turn_began("install the Notion MCP");
        set_aside("notion");
        let Some(notes) = crate::cli::tui::grant_waiting(e.d(), chat.as_ref()) else {
            panic!("added on the person's word when the turn ends");
        };
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].starts_with(crate::cli::chat::local::on_word_said())
                && notes[0].contains("is added, and off until the person has signed in"),
            "{notes:?}"
        );
        assert_eq!(chat.sign_ins_due(), ["notion"]);
        // In the page's turn its button says what is left: no other turn of Clio's tells of it.
        for (name, button) in [("linear", true), ("sentry", false)] {
            chat.turn_began(&format!("connect {name}"));
            set_aside(name);
            assert_eq!(crate::cli::away::act(e.d(), chat.as_ref(), button), !button);
            assert_eq!(chat.sign_ins_due(), [name]);
        }
        // A key the person typed in their message is not taken: its own box asks for it.
        let key = "github_pat_11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyz";
        chat.turn_began(&format!("conecta GitHub, mi token es {key}"));
        set_aside("github");
        let Some(notes) = crate::cli::tui::grant_waiting(e.d(), chat.as_ref()) else {
            panic!("added on the person's word when the turn ends");
        };
        assert!(
            notes[0].starts_with(crate::cli::chat::local::on_word_said())
                && notes[0].contains("is added, and off until its key")
                && notes[0].contains("the person is asked for its key"),
            "{notes:?}"
        );
        let asked = asked_for(&e, "github");
        assert_eq!(asked.len(), 1);
        assert!(
            chat.waiting().iter().any(|w| w.id == asked[0].id),
            "in this chat's box"
        );
        assert!(
            chat.sign_ins_due().is_empty(),
            "its box asks, no second one"
        );
        assert!(
            waits_now(e.d(), "github"),
            "the message's key is not its key"
        );
        nowhere(
            &e,
            &notes.iter().map(String::as_str).collect::<Vec<_>>(),
            &[key],
        );
    }

    // S-70, with the repository's bridge and its test servers: the same without bypass, by the
    // person's yes in the box (the chat's own answer), and for the person's own `/mcp add`
    // (approved in the chat's box): each has its sign-in opened by itself, once.
    #[test]
    fn a_server_added_by_the_persons_yes_or_their_own_add_has_its_sign_in_opened() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-localhost");
        let chat = crate::cli::chat::local::TestChat::new(e.d().clone(), "s1");
        for (name, run) in [("notes", "r1"), ("diary", "person")] {
            let mf = oauth_manifest(&e, &dir, name, &srv.info);
            let endpoint =
                mf.remote.as_ref().unwrap().oauth.as_ref().unwrap()["authorization_endpoint"]
                    .as_str()
                    .unwrap()
                    .to_owned();
            let before = opened_on(&endpoint).len();
            let p = proposed(&e, &mf, run);
            {
                use crate::cli::chat::Session;
                assert!(
                    chat.waiting().iter().any(|w| w.id == p.id),
                    "{run}: asked in the chat"
                );
                chat.answer(&p.id, true).unwrap();
            }
            let sent = chain(&e, &dir, &srv.info["proxy"], &chat);
            assert_eq!(opened_on(&endpoint).len(), before + 1, "{name}: {sent:?}");
            assert!(is_on(e.d(), name), "{name}: {sent:?}");
        }
    }

    // S-70, with the repository's bridge and its test servers: Clio's redirect address taken (here
    // a port the test holds, given for Clio's), a sign-in Clio opens goes the pasted way by itself,
    // saying why in one fixed line, and ends well.
    #[test]
    fn a_taken_redirect_port_goes_the_pasted_way_by_itself() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-localhost");
        let mf = oauth_manifest(&e, &dir, "notes", &srv.info);
        add_remote(&e, &mf).unwrap();
        let _starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        let held = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let taken = held.local_addr().unwrap().port();
        BROWSER.with(|b| b.set(Some(true)));
        let (tx, back) = std::sync::mpsc::channel();
        let follow = browser(tx, false);
        let notes = Notes::default();
        let note = |n: String| {
            follow(&n);
            notes.lock().unwrap().push(n);
        };
        let ask = |id: &str, a: Asked| -> Option<Answer> {
            assert_eq!(a.0, "the address the browser stopped at");
            boxed(Some(back.recv().unwrap().1))(id, a)
        };
        let done = open_at(
            &e.port,
            "notes",
            (&note, &ask),
            (taken, Duration::from_secs(120)),
        )
        .expect("it waited");
        BROWSER.with(|b| b.set(None));
        drop(held);
        let said = done.unwrap();
        assert!(said.contains("is added and on"), "{said}");
        let shown = notes.lock().unwrap().clone();
        assert!(shown.iter().any(|n| n == &port_taken(taken)), "{shown:?}");
        assert!(
            shown.iter().any(|n| n.contains("paste in the box")),
            "{shown:?}"
        );
    }

    /// `mf` as a member of family `fam` for `profile`, asking `scopes`.
    fn in_family(mut mf: Manifest, profile: &str, account: &str, scopes: &[&str]) -> Manifest {
        mf.remote.as_mut().unwrap().family = Some(remote::Family {
            name: "fam".into(),
            profile: Some(profile.into()),
            account: Some(account.into()),
            scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
            authorize_params: [("access_type".to_owned(), "offline".to_owned())].into(),
        });
        mf
    }

    // A family (Google's): the client is kept once for it, and one sign-in of a profile asks the
    // scopes of every member of that profile, hints its account, and turns them all on with
    // their own tokens; another profile's server is not touched.
    #[test]
    fn one_sign_in_turns_on_every_member_of_the_profile() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-by-hand");
        let id = srv.info["client"]["id"].as_str().unwrap().to_owned();
        let secret = srv.info["client"]["secret"].as_str().unwrap().to_owned();
        let base = oauth_manifest(&e, &dir, "x", &srv.info);
        let o = base.remote.as_ref().unwrap().oauth.clone().unwrap();
        let token_host = remote::network_of(o["token_endpoint"].as_str().unwrap()).unwrap();
        for (name, profile, scopes) in [
            ("mail-trabajo", "trabajo", ["s1"].as_slice()),
            ("drive-trabajo", "trabajo", ["s2", "s1"].as_slice()),
            ("mail-personal", "personal", ["s1"].as_slice()),
        ] {
            let mut mf = base.clone();
            mf.name = name.into();
            let account = format!("{profile}@example.com");
            add_remote(&e, &in_family(mf, profile, &account, scopes)).unwrap();
        }
        vault::replace(
            e.d(),
            &remote::family_client_name("fam"),
            &format!("mcp:{}", host_of(&token_host)),
            &SecretValue::new(json!({"id": id, "secret": secret}).to_string()),
        )
        .unwrap();
        // One sign-in opens for each profile, however many of its servers wait.
        let due = ["mail-trabajo", "drive-trabajo", "mail-personal", "other"].map(String::from);
        assert_eq!(
            one_per_profile(e.d(), due.to_vec()),
            ["mail-trabajo", "mail-personal", "other"]
        );
        let starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        let address = RefCell::new(String::new());
        let mut show = |_: &str, a: &str| *address.borrow_mut() = a.to_owned();
        let mut ask = |a: Asked| {
            assert!(
                !a.0.starts_with("client"),
                "the family's client is not asked: {a:?}"
            );
            Some(SecretValue::new(get(&address.borrow()).1.unwrap()))
        };
        let mut person = Person {
            show: &mut show,
            ask: &mut ask,
            kind: String::new(),
            back: None,
        };
        let said = login_at(
            &e.port,
            "mail-trabajo",
            None,
            None,
            Way::Pasted,
            &mut person,
            (1, Duration::from_secs(5)),
        )
        .unwrap();
        assert!(said.contains("drive-trabajo"), "{said}");
        let sign = starts
            .borrow()
            .iter()
            .find(|s| s.mode == "sign-in")
            .map(first_line)
            .unwrap();
        assert_eq!(sign["oauth"]["scopes"], json!(["s1", "s2"]));
        assert_eq!(sign["oauth"]["authorize_params"]["access_type"], "offline");
        assert_eq!(
            sign["oauth"]["authorize_params"]["login_hint"],
            "trabajo@example.com"
        );
        assert_eq!(sign["client"], json!({"id": id, "secret": secret}));
        let server = host_of(&base.network[0]).to_owned();
        for (name, on) in [
            ("mail-trabajo", true),
            ("drive-trabajo", true),
            ("mail-personal", false),
        ] {
            let access = remote::vault_name(name, "access");
            assert_eq!(
                vault::lets(e.d(), &access, "mcp", &server),
                Ok(on),
                "{name}"
            );
            assert_eq!(off(&e, name).is_none(), on, "{name}");
        }
        // Said once, for those it turned on.
        assert_eq!(
            on_with(e.d(), "mail-trabajo"),
            ["mail-trabajo", "drive-trabajo"]
        );
        assert_eq!(on_with(e.d(), "mail-personal"), ["mail-personal"]);
        // A server of the profile added after its sign-in takes the profile's: nothing is shown.
        let mut mf = base.clone();
        mf.name = "cal-trabajo".into();
        add_remote(
            &e,
            &in_family(mf, "trabajo", "trabajo@example.com", &["tools"]),
        )
        .unwrap();
        // One whose scope that sign-in did not grant signs in as any other.
        let mut mf = base.clone();
        mf.name = "doc-trabajo".into();
        add_remote(
            &e,
            &in_family(mf, "trabajo", "trabajo@example.com", &["s9"]),
        )
        .unwrap();
        let shown = RefCell::new(false);
        let mut show = |_: &str, _: &str| *shown.borrow_mut() = true;
        let mut ask = |_: Asked| -> Option<SecretValue> { None };
        let mut person = Person {
            show: &mut show,
            ask: &mut ask,
            kind: String::new(),
            back: None,
        };
        let r = login_at(
            &e.port,
            "doc-trabajo",
            None,
            None,
            Way::Pasted,
            &mut person,
            (1, Duration::from_secs(5)),
        );
        assert!(r.is_err() && *shown.borrow(), "{r:?}");
        let doc_refresh = remote::vault_name("doc-trabajo", "refresh");
        assert_eq!(
            vault::lets(e.d(), &doc_refresh, "mcp", host_of(&token_host)),
            Ok(false)
        );
        super::super::mcp_servers::remove(e.d(), "doc-trabajo").unwrap();
        let mut show = |_: &str, _: &str| panic!("the profile signed in already");
        let mut ask = |a: Asked| -> Option<SecretValue> { panic!("nothing is asked: {a:?}") };
        let mut person = Person {
            show: &mut show,
            ask: &mut ask,
            kind: String::new(),
            back: None,
        };
        let said = login_at(
            &e.port,
            "cal-trabajo",
            None,
            None,
            Way::Pasted,
            &mut person,
            (1, Duration::from_secs(5)),
        )
        .unwrap();
        assert!(said.contains("is added and on"), "{said}");
        assert!(off(&e, "cal-trabajo").is_none());
        super::super::mcp_servers::remove(e.d(), "cal-trabajo").unwrap();
        // A member renews with the family's client: it has none of its own.
        let since = mcp_look::mark(&e.root(), "drive-trabajo");
        refresh(&e.port, "drive-trabajo", since).unwrap();
        // The family's client goes with its last member, whatever the profile.
        let client = remote::family_client_name("fam");
        let kept = || vault::value(e.d(), &client, "mcp", host_of(&token_host)).unwrap();
        for (gone, left) in [
            ("mail-trabajo", true),
            ("drive-trabajo", true),
            ("mail-personal", false),
        ] {
            super::super::mcp_servers::remove(e.d(), gone).unwrap();
            assert_eq!(kept().is_some(), left, "{gone}");
        }
    }
    // S-98: with no client of the person's, a family signs in with Clio's own: nothing is asked or
    // registered, the code comes back to its redirect with the page's address in the `state`, and
    // the code and each renewal go to its token endpoint's host only, where the tokens are bound.
    // A client of the person's own, once kept, goes first.
    #[test]
    fn a_family_signs_in_with_clios_own_client_when_the_person_has_none() {
        let Some(e) = bridge_env() else { return };
        let Some(dir) = repo_bridge(&e) else { return };
        vault_up(&e);
        let srv = fixture(&e.port.node, &dir, "oauth-by-hand");
        let id = srv.info["client"]["id"].as_str().unwrap().to_owned();
        let base = oauth_manifest(&e, &dir, "x", &srv.info);
        let o = base.remote.as_ref().unwrap().oauth.clone().unwrap();
        let own = remote::network_of(o["token_endpoint"].as_str().unwrap()).unwrap();
        // The same server by another name: what goes to Clio's token endpoint is told apart.
        let token = o["token_endpoint"]
            .as_str()
            .unwrap()
            .replace("127.0.0.1", "localhost");
        super::super::mcp_client_file::tests::SHARED.set(Some(remote::Shared {
            id: id.clone().leak(),
            redirect: "http://127.0.0.1:5/callback",
            token: token.clone().leak(),
        }));
        for name in ["mail", "drive"] {
            let mut mf = base.clone();
            mf.name = name.into();
            add_remote(&e, &in_family(mf, "uno", "uno@example.com", &["tools"])).unwrap();
        }
        assert!(can_start(e.d(), "mail"), "it lacks no client");
        let starts = launch(e.port.node.clone(), &dir, &srv.info["proxy"]);
        let address = RefCell::new(String::new());
        let mut show = |_: &str, a: &str| *address.borrow_mut() = a.to_owned();
        let mut ask = |a: Asked| {
            assert!(!a.0.starts_with("client"), "no client is asked for: {a:?}");
            Some(SecretValue::new(get(&address.borrow()).1.unwrap()))
        };
        let mut person = Person {
            show: &mut show,
            ask: &mut ask,
            kind: String::new(),
            back: Some("https://ark.example.ts.net/parts/back/mail".into()),
        };
        let at = (1, Duration::from_secs(5));
        let said = login_at(&e.port, "mail", None, None, Way::Pasted, &mut person, at).unwrap();
        assert!(said.contains("«drive», signed in with it"), "{said}");
        let find = |mode: &str| {
            let s = starts.borrow();
            s.iter().rev().find(|s| s.mode == mode).cloned().unwrap()
        };
        let (sign, redeemed) = (find("sign-in"), find("token"));
        assert!(sign.network.is_empty(), "{:?}", sign.network);
        let sign = first_line(&sign);
        assert_eq!(sign["client"], json!({ "id": id }));
        assert_eq!(sign["redirect_url"], "http://127.0.0.1:5/callback");
        assert_eq!(sign["back"], "https://ark.example.ts.net/parts/back/mail");
        let clios = remote::network_of(&token).unwrap();
        assert_eq!(redeemed.network, std::slice::from_ref(&clios));
        let refresh_name = remote::vault_name("mail", "refresh");
        for (host, bound) in [(&clios, true), (&own, false)] {
            let lets = vault::lets(e.d(), &refresh_name, "mcp", host_of(host));
            assert_eq!(lets, Ok(bound), "{host}");
        }
        // No client is kept: there is nothing of the person's.
        let client = remote::vault_name("mail", "client");
        assert_eq!(
            vault::lets(e.d(), &client, "mcp", host_of(&clios)),
            Ok(false)
        );
        refresh(&e.port, "drive", mcp_look::mark(&e.root(), "drive")).unwrap();
        assert_eq!(find("token").network, std::slice::from_ref(&clios));
        assert_eq!(first_line(&find("token"))["client"], json!({ "id": id }));
        // The person's own, once there: the next sign-in is with it, at the family's own host.
        let secret = srv.info["client"]["secret"].as_str().unwrap();
        vault::replace(
            e.d(),
            &remote::family_client_name("fam"),
            &format!("mcp:{}", host_of(&own)),
            &SecretValue::new(json!({"id": id, "secret": secret}).to_string()),
        )
        .unwrap();
        login_at(&e.port, "mail", None, None, Way::Pasted, &mut person, at).unwrap();
        assert_eq!(find("token").network, [own]);
        assert_eq!(first_line(&find("sign-in"))["client"]["secret"], secret);
    }
}
