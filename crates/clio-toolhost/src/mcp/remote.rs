//! A remote MCP server (spec `2026-11-28-remote-mcp-design.md`): proposed by its address, looked
//! at by Clio's bridge (`McpPort::look`, no credential) and approved with what it said. Its
//! manifest has a `remote` part and no package, version, arguments, settings, secrets or paths;
//! `network` is its address's host. Nothing of its code is installed. The address is checked
//! here, at the proposal (https, no user name or password, a public host name, no key in its
//! query but the `{key}` placeholder); a stored manifest is Clio's own and is not held to that
//! (the proxy reaches public addresses only, whatever it says).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{DEFAULT_LIMITS, MAX_LIMITS, MAX_TOOLS, Manifest, McpPort, compose, tool_of};
use crate::services::SecretUse;
use crate::{catalog, services, skills};

/// The address, how it authenticates, and for OAuth what `look` found and the person approved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remote {
    /// `https://...`; with `RemoteAuth::Url`, `{key}` stands where the key goes.
    pub url: String,
    pub auth: RemoteAuth,
    /// The bridge's `look`'s `oauth` object, as it was shown (`RemoteAuth::Oauth` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<Value>,
    /// A client the person registered by hand (`add --client-id`), and the port of its redirect:
    /// `login`'s defaults (for a sign-in: `Oauth`, or `None` until `look` says; not secrets: its
    /// secret is asked at `login`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    /// A catalog family's server (Google's): one client for the family, one sign-in per profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<Family>,
}

/// Servers of one vendor that sign in together: the client is kept once for the family, and one
/// sign-in asks the scopes of every member of the same profile (an account of the person's).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Family {
    pub name: String,
    /// The account's own name (`trabajo`): lowercase letters, digits and hyphens. None in the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The account's address, sent as `login_hint` so the sign-in does not cross accounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Exactly the scopes this server's tools need (the catalog's, not what the server announces).
    #[serde(default)]
    pub scopes: Vec<String>,
    /// The authorization server's own parameters (Google's `access_type=offline`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub authorize_params: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RemoteAuth {
    None,
    Oauth,
    /// A fixed key, sent in this header.
    Header {
        name: String,
    },
    /// A fixed key, part of the address (`{key}`).
    Url,
    /// A fixed key, sent as `Authorization: Bearer <key>`.
    Bearer,
}

/// The sign-in's redirect port: Clio's, fixed (`http://127.0.0.1:47823/callback`), but for a
/// client the person registered by hand with another (`callback_port`).
pub const REDIRECT_PORT: u16 = 47823;

const MAX_URL: usize = 2048;
const MAX_SCOPES: usize = 50;
const MAX_SCOPE: usize = 200;
/// The issuer and the three endpoints: at most four hosts.
const MAX_OAUTH_HOSTS: usize = 4;
/// A query parameter whose name holds one of these carries a credential.
const SECRET_WORDS: [&str; 9] = [
    "key", "token", "secret", "pass", "pwd", "auth", "sig", "cred", "session",
];

const URL_FRAGMENT: &str = "url: no fragment (#...) in the address: a server never sees it, and a key is never written there";
const URL_PLAIN: &str = "url: one plain address of at most 2048 characters (no space, control or hidden character, no braces but {key})";
const URL_HTTPS: &str = "url: an https:// address (a remote server is reached over https only)";
const URL_USERINFO: &str = "url: no user name or password in the address (a key is declared with header or key_in_url, and the person types it)";
const URL_HOST: &str = "url: its host must be a public name, lowercase (no IP address, localhost or .local or .internal name): a server on this machine or its network is not reached";
const URL_QUERY: &str = "url: its query looks like it carries a key or token: write {key} in its place and give key_in_url: true (the person types the key after approving)";
const URL_KEY_NEEDED: &str =
    "url: with key_in_url the address holds {key} exactly once, after its host, where the key goes";
const URL_KEY_UNASKED: &str =
    "url: {key} stands for a key only with key_in_url: true (the person types it after approving)";
const HEADER: &str = "header: the name of the header the key goes in, letters, digits and hyphens (like X-Api-Key or Authorization)";
const CLIENT_ID: &str =
    "client_id: the client's id as the service gave it (no spaces, at most 256 characters)";
const CALLBACK: &str = "callback_port: a port number, 1 to 65535, with a client_id (a client registered by hand, with that port in its redirect address)";
/// What a server's sign-in description (`discovery`) may weigh: it is kept, shown and judged.
const MAX_DISCOVERY: usize = 64 * 1024;
const DISCOVERY_BIG: &str =
    "what the server says of its sign-in is over 64 KiB: nothing was proposed";
const OAUTH_BAD: &str = "what the server says of its sign-in does not read as Clio needs (https endpoints on the public hosts it names, plain scopes): nothing was proposed";
const UNREADABLE: &str =
    "Clio's bridge answered something that does not read: nothing was proposed";

/// The approval box's fixed lines.
pub const NO_CODE: &str = "No code of the server's is installed on this machine: Clio's own bridge talks to it, in a jail that reaches only the hosts named here.";
pub const NOT_LOOKED: &str = "Clio has not looked at this server: it answers only with its key. Its tools are listed once you give the key.";
pub const SEES: &str = "The server sees what each tool call sends it.";
pub const APPROVING: &str = "Approving adds it: Clio lists its tools (once you have signed in or typed its key, when it needs one), and a tool that may change something asks you before each call.";

/// Why an approved remote server is off while the vault lacks what it signs in with: its record's
/// reason, as `/mcp` and the model read it. Nothing starts until it is there; Clio opens the
/// sign-in or the key's box on the person's screen herself (`/mcp login` is the person's own way).
pub const NEEDS_KEY: &str = "needs its key";
pub const NEEDS_SIGN_IN: &str = "needs sign-in";
/// Why it is off when the bridge could not list its tools with the credential the person gave
/// (kept in the vault).
pub const KEY_FAILED: &str = "off: Clio could not list its tools with its key (/mcp logs says why)";
pub const SIGN_IN_FAILED: &str =
    "off: Clio could not list its tools after the sign-in (/mcp logs says why)";
/// The four as a record written before Clio opened a sign-in by herself holds them.
const WRITTEN_BEFORE: [(&str, &str); 4] = [
    ("needs sign-in (/mcp login)", NEEDS_SIGN_IN),
    ("needs its key (/mcp login gives it)", NEEDS_KEY),
    (
        "off: Clio could not list its tools after the sign-in (/mcp logs says why; /mcp login signs in again)",
        NEEDS_SIGN_IN,
    ),
    (
        "off: Clio could not list its tools with its key (/mcp logs says why; /mcp login gives it again)",
        NEEDS_KEY,
    ),
];

/// What a remote server off for `off` waits for from the person (`NEEDS_SIGN_IN` or `NEEDS_KEY`);
/// `None`: something else.
pub fn waits(off: &str) -> Option<&'static str> {
    match off {
        NEEDS_SIGN_IN | SIGN_IN_FAILED => Some(NEEDS_SIGN_IN),
        NEEDS_KEY | KEY_FAILED => Some(NEEDS_KEY),
        _ => WRITTEN_BEFORE
            .iter()
            .find(|(was, _)| *was == off)
            .map(|(_, is)| *is),
    }
}

/// How the model learns that a sign-in or a key it waited for is done: the conversation goes on by
/// itself, at the terminal and on the page alike.
const WHEN_DONE: &str = "you are told when it is done, in a turn she starts by herself";

/// The model's fixed words for a call of remote server `server`, off for `off`, that waits for the
/// person (`waits`): Clio opens it for them; nothing of the server's, no address, no code.
pub fn waits_line(server: &str, off: &str) -> Option<String> {
    Some(match waits(off)? {
        NEEDS_SIGN_IN => format!(
            "«{server}» waits for the person's sign-in: Clio opens it on their screen when this turn ends (on the page, a button in this chat), they approve it in their browser, and {WHEN_DONE}. Never ask them for an address, a code or a token, nor tell them to run a command for it; go on without it meanwhile."
        ),
        _ => format!(
            "«{server}» waits for its key: Clio opens its box on the person's screen when this turn ends (on the page, a button in this chat), they type the key there, and {WHEN_DONE}. Never ask them for it, nor tell them to run a command for it; go on without it meanwhile."
        ),
    })
}

/// `waits_line` for a conversation marked suspect: Clio opens nothing for it.
pub fn waits_suspect_line(server: &str, off: &str) -> Option<String> {
    waits(off)?;
    Some(format!(
        "«{server}» waits for the person's sign-in or key, and this conversation read text that tried to give orders: Clio opens nothing for it. Never ask the person for an address, a code, a token or a key, nor tell them to run a command for it; go on without it."
    ))
}

/// The model's fixed words when it asks for, calls or proposes `server` of Google's and no client
/// of the person's is kept (`McpPort::lacks_client`): no sign-in can start, and how to get one.
pub fn no_client_line(server: &str) -> String {
    format!(
        "«{server}» cannot sign in yet: Google asks for a client of the person's own and none is kept, so no sign-in can start until there is one, and nothing was opened or added. Get it first: follow the Google steps of the mcp-installer skill and propose the server with client_file. If you cannot make it in their browser, the person can add its file themselves on Clio's page, in «Herramientas / Tools» → «Conexiones / Connections», on the Google card. Never tell them to put a file in a folder or to run a command for it."
    )
}

/// What the model is told of its `mcp_manage` `sign-in` of `server` set aside as `id` (`later`:
/// the person's bypass answers it when the turn ends): fixed words, never an address or a code.
pub fn sign_in_aside(id: &str, server: &str, later: bool) -> String {
    let when = if later {
        format!(
            "Clio opens the sign-in of «{server}» on the person's screen (or its key's box; on the page, a button in this chat) by herself when this turn ends, under their bypass"
        )
    } else {
        format!(
            "once the person says yes in Clio's box, Clio opens the sign-in of «{server}» on their screen (or its key's box; on the page, a button in this chat)"
        )
    };
    format!(
        "set aside {id}: {when}; they approve it in their browser (or type the key there), and {WHEN_DONE}. Never ask them for an address, a code, a token or a key, nor tell them to run a command for it; go on without it meanwhile."
    )
}

/// The vault's name of what server `name` signs in with: `mcp-<name>-<what>` (`key` and `access`,
/// bound to `mcp:<its address's host>`; `refresh` and `client`, to `mcp:<its token endpoint's
/// host>`).
pub fn vault_name(name: &str, what: &str) -> String {
    format!("mcp-{name}-{what}")
}

/// A family server for one of the person's accounts (`mcp_propose`'s `profile` and `account`): its
/// own server name (`gmail-trabajo`) and the address its sign-in is hinted to.
pub fn apply_profile(
    m: &mut Manifest,
    profile: Option<&str>,
    account: Option<&str>,
) -> Result<(), String> {
    let Some(f) = m.remote.as_mut().and_then(|r| r.family.as_mut()) else {
        return Err("profile and account are only for a family's server (Google's)".into());
    };
    if let Some(p) = profile {
        let ok = (1..=20).contains(&p.len())
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !p.starts_with('-')
            && !p.ends_with('-')
            && !p.contains("--");
        if !ok {
            return Err("profile: the account's short name, like trabajo or personal (lowercase letters, digits, single hyphens, at most 20)".into());
        }
        f.profile = Some(p.to_owned());
        m.name = format!("{}-{p}", m.name);
    }
    if let Some(a) = account {
        let ok = a.len() <= 254
            && a.split('@').count() == 2
            && a.split('@').all(|x| !x.is_empty())
            && !a.chars().any(|c| c.is_whitespace() || c.is_control());
        if !ok {
            return Err("account: the account's address, like name@example.com".into());
        }
        f.account = Some(a.to_owned());
    }
    Ok(())
}

/// Clio's own client of a family, for who has none of their own: its secret is only at `token`,
/// Clio's own page, which adds it to what Clio sends there and passes on the family's answer,
/// keeping nothing. The code comes back to `redirect`, on the same page, which sends the browser on
/// to the person's Clio.
#[derive(Clone, Copy)]
pub struct Shared {
    pub id: &'static str,
    pub redirect: &'static str,
    pub token: &'static str,
}

/// Google's (its page: `clio.imontes.dev`).
const GOOGLE: Shared = Shared {
    id: "350243355139-qdi4mf5biv1vmrv2jjuq1qijdknsv2kt.apps.googleusercontent.com",
    redirect: "https://clio.imontes.dev/google/callback",
    token: "https://clio.imontes.dev/google/token",
};

/// Clio's own client of `family`, if she has one.
pub fn shared(family: &str) -> Option<Shared> {
    (family == "google").then_some(GOOGLE)
}

/// The vault's name of a family's client (Google's): kept once, used by every member.
pub fn family_client_name(family: &str) -> String {
    format!("mcp-family-{family}-client")
}

/// Where the OAuth client the person's console downloaded is (`mcp_propose`'s `client_file`): a
/// `client_secret_*.json` in their home, absolute or `~/…`, nothing climbing out of it. Only Clio
/// reads it, when it installs the server; the model never does.
pub fn client_file_path(raw: &str, home: &std::path::Path) -> Result<std::path::PathBuf, String> {
    use std::path::{Component, Path};
    const WHAT: &str = "client_file: the client_secret_*.json Google's console downloaded, in the person's home (absolute or ~/…)";
    let p = match raw.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if raw.starts_with('/') => Path::new(raw).to_path_buf(),
        None => return Err(WHAT.into()),
    };
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if !p.starts_with(home)
        || p.components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        || !name.starts_with("client_secret_")
        || !name.ends_with(".json")
    {
        return Err(WHAT.into());
    }
    Ok(p)
}

/// What remote server `m` sends its host, from the vault: its fixed key (`mcp-<name>-key`) or its
/// access token (`mcp-<name>-access`), bound to `mcp:<its address's host>`; `None` with no sign-in.
/// It goes on the bridge's input, raw, never in a variable (`env` is empty).
pub fn credential(m: &Manifest) -> Option<SecretUse> {
    let what = match m.remote.as_ref()?.auth {
        RemoteAuth::None => return None,
        RemoteAuth::Oauth => "access",
        RemoteAuth::Header { .. } | RemoteAuth::Url | RemoteAuth::Bearer => "key",
    };
    Some(SecretUse {
        name: vault_name(&m.name, what),
        env: String::new(),
        host: services::host_of(m.network.first()?).to_owned(),
    })
}

/// Why remote server `m` does not start while its credential is not in the vault.
pub fn needs(m: &Manifest) -> &'static str {
    match m.remote.as_ref().map(|r| &r.auth) {
        Some(RemoteAuth::Oauth) => NEEDS_SIGN_IN,
        _ => NEEDS_KEY,
    }
}

/// How remote server `m` signs in, for `/mcp show`: never a credential.
pub fn sign_in_text(m: &Manifest) -> String {
    let host = m.network.first().map_or("", |n| services::host_of(n));
    match m.remote.as_ref().map(|r| (&r.auth, &r.oauth)) {
        Some((RemoteAuth::Oauth, o)) => format!(
            "OAuth: you sign in at {}",
            o.as_ref()
                .and_then(|o| o["authorization_endpoint"].as_str())
                .and_then(network_of)
                .unwrap_or_default()
        ),
        Some((RemoteAuth::Header { name }, _)) => {
            format!("a fixed key, sent only to {host} in its {name} header")
        }
        Some((RemoteAuth::Url, _)) => {
            format!("a fixed key, part of the address where {{key}} stands, sent only to {host}")
        }
        Some((RemoteAuth::Bearer, _)) => {
            format!("a fixed key, sent only to {host} as Authorization: Bearer <key>")
        }
        _ => "none (it answers with no credential)".into(),
    }
}

/// What an address names as its host, and its port when it is not 443 (`host` or `host:port`),
/// as `network` and the jail's hosts take it. `None`: no `scheme://host`.
pub fn network_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let a = rest.split(['/', '?', '#']).next().unwrap_or("");
    let a = a.rsplit_once('@').map_or(a, |(_, h)| h);
    let (host, port) = match a.rsplit_once(':') {
        Some((h, p)) if !a.ends_with(']') => (h, Some(p)),
        _ => (a, None),
    };
    (!host.is_empty()).then(|| match port {
        None | Some("443") => host.to_owned(),
        Some(p) => format!("{host}:{p}"),
    })
}

/// A host the proxy may be given by name: public, lowercase, no IP literal (`services`' rule).
pub fn public(net: &str) -> bool {
    services::host_port(net).is_some_and(|hp| hp == net || hp == format!("{net}:443"))
}

fn valid_header(h: &str) -> bool {
    (1..=64).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The proposal's check of an address (the model's or the person's), in fixed words. Its
/// `network` entry.
pub fn check_url(url: &str, key_in_url: bool) -> Result<String, String> {
    if url.len() > MAX_URL
        || url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || skills::hidden(c))
    {
        return Err(URL_PLAIN.into());
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err(URL_HTTPS.into());
    };
    if rest.contains('#') {
        return Err(URL_FRAGMENT.into());
    }
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    if authority.contains('@') {
        return Err(URL_USERINFO.into());
    }
    let net = network_of(url).filter(|n| public(n)).ok_or(URL_HOST)?;
    let after = &rest[authority.len()..];
    let keys = url.matches("{key}").count();
    if keys > 1 || (keys == 1) != after.contains("{key}") || (keys == 1) != key_in_url {
        return Err(if key_in_url {
            URL_KEY_NEEDED
        } else {
            URL_KEY_UNASKED
        }
        .into());
    }
    if after.replace("{key}", "").contains(['{', '}']) {
        return Err(URL_PLAIN.into());
    }
    for pair in after.split_once('?').map_or("", |(_, q)| q).split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let k = percent_decoded(k).to_ascii_lowercase();
        if SECRET_WORDS.iter().any(|w| k.contains(w)) && !v.is_empty() && v != "{key}" {
            return Err(URL_QUERY.into());
        }
    }
    Ok(net)
}

/// `s` with its `%XX` escapes decoded (a query parameter's name, as the server reads it).
fn percent_decoded(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = b
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match (b[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(x)) => {
                out.push(x);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The manifest a remote proposal describes (`{name, url, description?, type?, header?, bearer?,
/// key_in_url?}`, and from the person's `add`, `client_id?` and `callback_port?`), its address
/// checked. How it authenticates, when no key is declared, is what `look` finds. `type` (`http` or
/// `sse`) is accepted and not used: the bridge finds the transport by itself.
pub fn manifest_of(args: &Map<String, Value>) -> Result<Manifest, String> {
    let s = |k: &str| {
        args.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let flag = |k: &str| match args.get(k) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("{k}: true or false")),
    };
    let (key_in_url, bearer) = (flag("key_in_url")?, flag("bearer")?);
    match args.get("type") {
        None | Some(Value::Null) => {}
        Some(Value::String(t)) if matches!(t.as_str(), "http" | "sse") => {}
        Some(_) => {
            return Err(
                "type: http or sse (a remote server; Clio's bridge finds which by itself)".into(),
            );
        }
    }
    let auth = match (args.get("header"), key_in_url, bearer) {
        (None | Some(Value::Null), false, false) => RemoteAuth::None,
        (None | Some(Value::Null), true, false) => RemoteAuth::Url,
        (None | Some(Value::Null), false, true) => RemoteAuth::Bearer,
        (Some(Value::String(h)), false, false) if valid_header(h.trim()) => RemoteAuth::Header {
            name: h.trim().to_owned(),
        },
        (Some(_), false, false) => return Err(HEADER.into()),
        _ => return Err("give one of header, bearer or key_in_url, not two".into()),
    };
    let client_id = match args.get("client_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(c))
            if (1..=256).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_graphic()) =>
        {
            Some(c.clone())
        }
        Some(_) => return Err(CLIENT_ID.into()),
    };
    let callback_port = match args.get("callback_port") {
        None | Some(Value::Null) => None,
        Some(p) => Some(
            p.as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .filter(|p| *p != 0 && client_id.is_some())
                .ok_or(CALLBACK)?,
        ),
    };
    let url = s("url");
    let network = check_url(&url, key_in_url)?;
    let description = match s("description") {
        d if d.is_empty() => format!("The remote MCP server at {}.", services::host_of(&network)),
        d => d,
    };
    Ok(Manifest {
        name: s("name"),
        description,
        package: String::new(),
        version: String::new(),
        args: vec![],
        env: BTreeMap::new(),
        network: vec![network],
        secrets: vec![],
        reads: vec![],
        writes: vec![],
        limits: DEFAULT_LIMITS,
        remote: Some(Remote {
            url,
            auth,
            oauth: None,
            client_id,
            callback_port,
            family: None,
        }),
    })
}

/// A remote manifest's own shape, after its name and description (`mcp::check`): nothing a local
/// server has, its address's host alone in `network`, its way in whole.
pub(super) fn check(m: &Manifest, r: &Remote) -> Result<(), String> {
    if !m.package.is_empty()
        || !m.version.is_empty()
        || !m.args.is_empty()
        || !m.env.is_empty()
        || !m.secrets.is_empty()
        || !m.reads.is_empty()
        || !m.writes.is_empty()
    {
        return Err("a remote server has an address, not a package, version, arguments, settings, secrets or paths".into());
    }
    if network_of(&r.url).is_none_or(|n| m.network != [n]) {
        return Err("network: a remote server reaches its address's host only".into());
    }
    // The person's own client (and its port, never without it) is for a sign-in: before `look`
    // says whether there is one, the way in is `None`.
    let client = (r.client_id.is_some() || r.callback_port.is_none())
        && (r.client_id.is_none() || matches!(r.auth, RemoteAuth::None | RemoteAuth::Oauth));
    let whole = client
        && match (&r.auth, &r.oauth) {
            (RemoteAuth::Oauth, o) => o.is_some(),
            (_, Some(_)) => false,
            (RemoteAuth::Header { name }, None) => valid_header(name),
            (RemoteAuth::Url, None) => r.url.contains("{key}"),
            (RemoteAuth::None | RemoteAuth::Bearer, None) => true,
        };
    if !whole {
        return Err("remote: its way in is not whole (a header's name, {key} in the address, a bearer key, or what an OAuth server said of its sign-in with the person's own client, and nothing else)".into());
    }
    services::check_grants(&[], &[], 0, m.limits, MAX_LIMITS)
}

/// The authorization server a server named, as `look` describes it: https endpoints, each on one
/// of the public hosts it names, plain scopes, a discovery to sign in by.
fn check_oauth(o: &Value) -> Result<(), String> {
    let hosts: Vec<&str> = o["hosts"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let on_hosts = |v: &Value| {
        v.as_str()
            .filter(|u| u.starts_with("https://"))
            .and_then(network_of)
            .is_some_and(|h| hosts.contains(&h.as_str()))
    };
    let scopes = o["scopes"].as_array();
    let ok = !hosts.is_empty()
        && hosts.len() <= MAX_OAUTH_HOSTS
        && o["hosts"]
            .as_array()
            .is_some_and(|a| a.len() == hosts.len())
        && hosts.iter().all(|h| public(h))
        && ["issuer", "authorization_endpoint", "token_endpoint"]
            .iter()
            .all(|k| on_hosts(&o[*k]))
        && (o["registration_endpoint"].is_null() || on_hosts(&o["registration_endpoint"]))
        && scopes.is_some_and(|s| {
            s.len() <= MAX_SCOPES
                && s.iter().all(|x| {
                    x.as_str().is_some_and(|x| {
                        (1..=MAX_SCOPE).contains(&x.len())
                            && x.bytes()
                                .all(|b| (0x21..=0x7e).contains(&b) && b != b'"' && b != b'\\')
                    })
                })
        })
        && o["discovery"].is_object();
    if !ok {
        return Err(OAUTH_BAD.into());
    }
    if o["discovery"].to_string().len() > MAX_DISCOVERY {
        return Err(DISCOVERY_BIG.into());
    }
    Ok(())
}

/// The rest of a remote proposal, after `mcp::proposal`'s checks and brake: the bridge's `look`
/// (outside text: nothing of it reaches the model; never run for a declared key), how it
/// authenticates, what it said of its sign-in, checked, and the tools it listed when it wants
/// none. A vendor's server of Clio's verified list (its name, exactly its manifest) must sign in
/// as the list pins it. The pending item's arguments.
pub(super) fn proposal(
    port: &dyn McpPort,
    m: &Manifest,
    now: Option<&Manifest>,
) -> Result<Value, String> {
    let Some(r) = &m.remote else {
        return Err(UNREADABLE.into());
    };
    let listed = catalog::entry(&m.name)
        .filter(|e| e.remote.is_some() && catalog::manifest(e, &port.root()) == *m);
    let host = m.network.first().map_or("", |n| services::host_of(n));
    // Ruling H: with a declared key the server says nothing true without it (a 403 or a 404
    // for the literal `{key}`), so nothing is reached before the person's yes.
    let declared = matches!(
        r.auth,
        RemoteAuth::Header { .. } | RemoteAuth::Url | RemoteAuth::Bearer
    );
    let seen = if declared {
        Value::Null
    } else {
        port.look(&m.name, &r.url)?
    };
    let auth = match (&r.auth, seen["auth"].as_str()) {
        _ if declared => r.auth.clone(),
        (_, Some("none")) => RemoteAuth::None,
        (_, Some("oauth")) => RemoteAuth::Oauth,
        (_, Some("key")) if listed.is_some() => return Err(not_as_listed(&m.name)),
        (_, Some("key")) => {
            return Err(format!(
                "the server at {host} wants a fixed key: propose it again with header (the header the key goes in, like X-Api-Key), with bearer (Authorization: Bearer <key>), or with key_in_url and {{key}} in the address; the person types the key after approving"
            ));
        }
        _ => return Err(UNREADABLE.into()),
    };
    let oauth = match auth {
        RemoteAuth::Oauth => {
            check_oauth(&seen["oauth"])?;
            Some(seen["oauth"].clone())
        }
        _ => None,
    };
    // A key's entry is never looked at, so it keeps no sign-in: it stays the catalog's (`of`).
    if listed.is_some_and(|e| !catalog::signs_in_as_pinned(&e, oauth.as_ref())) {
        return Err(not_as_listed(&m.name));
    }
    // The names a local server's tools would keep (`tool_of`): the box shows names only.
    let tools: Vec<String> = match auth {
        RemoteAuth::None => seen["tools"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(tool_of)
                    .map(|t| t.name)
                    .take(MAX_TOOLS)
                    .collect()
            })
            .unwrap_or_default(),
        _ => vec![],
    };
    // The person's own client is for a sign-in only.
    let (client_id, callback_port) = match auth {
        RemoteAuth::Oauth => (r.client_id.clone(), r.callback_port),
        _ => (None, None),
    };
    let family = r.family.clone().filter(|_| auth == RemoteAuth::Oauth);
    let mut m = m.clone();
    m.remote = Some(Remote {
        url: r.url.clone(),
        auth,
        oauth,
        client_id,
        callback_port,
        family,
    });
    // One that lacks its client is proposed again with the file that brings it.
    if now == Some(&m) && !port.lacks_client(&m) {
        return Err(format!(
            "«{}» is installed at {} already, exactly so: the person turns it on with /mcp",
            m.name, r.url
        ));
    }
    let manifest = compose(&m);
    Ok(json!({
        // The catalog's entry, with the sign-in it pins (bypass and the person's word add it).
        "catalog": catalog::of(&m, &port.root()).map(|_| catalog::base_name(&m).to_owned()),
        "name": m.name,
        "description": m.description,
        "skill_md": manifest,
        "files": [],
        "sha256": skills::digest(&manifest, &[]),
        "update": now.is_some(),
        "look": {"tools": tools},
    }))
}

/// Why a vendor's server of Clio's verified list was not proposed: its first look found a sign-in
/// the list does not pin, or another way in.
pub fn not_as_listed(name: &str) -> String {
    format!(
        "«{name}» does not answer as Clio's verified list has it (it signs in elsewhere, or another way): nothing was proposed. Say so to the person in one line; a newer Clio may list where it moved."
    )
}

/// What a remote server's sign-in or key never is the model's.
pub(crate) const NEVER_YOU: &str = "never you: never ask for, see or pass on an address, a code, a token or a key, nor tell them to run a command for it";

/// What the model is told of remote proposal `id` (`later`: the person's bypass answers it when
/// the turn ends): nothing of the server's runs on the machine, and Clio opens its key's box or
/// sign-in on the person's screen.
pub fn told(id: &str, m: &Manifest, later: bool) -> String {
    let url = m.remote.as_ref().map_or("", |r| r.url.as_str());
    if later {
        format!(
            "set aside {id}: the remote MCP server «{}» ({url}) is added by Clio by herself when this turn ends, since the person's bypass is on. No code of it runs on this machine. If it needs a sign-in or a key, Clio opens it for the person with a button of hers (one for every server of the same account) and they do it there ({NEVER_YOU}). Once they have, she starts a turn by herself and mcp_tools shows it. Until then say nothing of proposals, approvals, cards or windows: if nothing else is left to do, end your turn with one short line, what you will do for them once it is connected. Do not propose it again meanwhile.",
            m.name
        )
    } else {
        format!(
            "set aside {id}: the remote MCP server «{}» ({url}) waits for the person's approval. No code of it runs on this machine. If they approve (a permission window never does), Clio opens its sign-in or its key's box on their screen when it needs one and they approve it in their browser or type the key there ({NEVER_YOU}), and Clio lists its tools; then mcp_tools shows it. Do not propose it again meanwhile; go on with the rest.",
            m.name
        )
    }
}

/// What the approval box shows of remote server `m` (after its title), with `look`, the pending
/// item's facts: its address and host, that none of its code is installed, where the person signs
/// in, the hosts of the sign-in and the scopes (or where a fixed key goes), the tools it listed
/// with no sign-in, and that it sees what each call sends it. Server words are checked names
/// (hosts, scopes, tool names); the caller cleans each line for the screen.
pub fn rows(m: &Manifest, look: &Value) -> Vec<String> {
    let Some(r) = &m.remote else {
        return vec![];
    };
    let host = m.network.first().map_or("", |n| services::host_of(n));
    let mut rows = vec![format!("address: {} (host {host})", r.url), NO_CODE.into()];
    let list = |v: &Value, sep: &str| {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(sep)
            })
            .unwrap_or_default()
    };
    match &r.auth {
        RemoteAuth::Oauth => {
            let o = r.oauth.clone().unwrap_or_default();
            let at = o["authorization_endpoint"]
                .as_str()
                .and_then(network_of)
                .unwrap_or_default();
            rows.push(format!(
                "sign-in: you sign in at {at}, with your own account, in a browser"
            ));
            rows.push(format!("its sign-in hosts: {}", list(&o["hosts"], ", ")));
            rows.push(match list(&o["scopes"], " ") {
                s if s.is_empty() => "scopes it asks for: none named".into(),
                s => format!("scopes it asks for: {s}"),
            });
            let family = r.family.as_ref().filter(|_| r.client_id.is_none());
            if let Some(s) = family.and_then(|f| shared(&f.name)) {
                rows.push(format!(
                    "unless you gave Clio a client of your own, the sign-in's code and tokens pass through {}, Clio's page, which keeps none of them",
                    s.token.split('/').nth(2).unwrap_or_default()
                ));
            }
            if let Some(id) = &r.client_id {
                rows.push(format!(
                    "your own client: {id}, its redirect http://127.0.0.1:{}/callback (its secret, if it has one, is asked when you sign in)",
                    r.callback_port.unwrap_or(REDIRECT_PORT)
                ));
            }
        }
        RemoteAuth::Header { name } => rows.extend([
            format!(
                "a fixed key, which you type after approving: sent only to {host}, in its {name} header"
            ),
            NOT_LOOKED.into(),
        ]),
        RemoteAuth::Url => rows.extend([
            format!(
                "a fixed key, which you type after approving: part of the address where {{key}} stands, sent only to {host}, never shown"
            ),
            NOT_LOOKED.into(),
        ]),
        RemoteAuth::Bearer => rows.extend([
            format!(
                "a fixed key (a bearer token), which you type after approving: sent only to {host}, as Authorization: Bearer <key>"
            ),
            NOT_LOOKED.into(),
        ]),
        RemoteAuth::None => rows.push("no sign-in: it answered Clio with no credential".into()),
    }
    let tools = list(&look["tools"], ", ");
    if !tools.is_empty() {
        rows.push(format!("tools it lists (the server says): {tools}"));
    }
    rows.push(SEES.into());
    rows.push(APPROVING.into());
    rows
}

#[cfg(test)]
mod family_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_client_file_is_a_client_secret_json_in_the_home() {
        let home = Path::new("/home/someone");
        let ok = "/home/someone/Downloads/client_secret_1-x.apps.googleusercontent.com.json";
        assert_eq!(client_file_path(ok, home).unwrap(), Path::new(ok));
        assert_eq!(
            client_file_path("~/Downloads/client_secret_1.json", home).unwrap(),
            Path::new("/home/someone/Downloads/client_secret_1.json")
        );
        for bad in [
            "/etc/client_secret_1.json",
            "/home/someone/Downloads/other.json",
            "/home/someone/Downloads/client_secret_1.txt",
            "/home/someone/../other/client_secret_1.json",
            "Downloads/client_secret_1.json",
            "",
        ] {
            assert!(client_file_path(bad, home).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_family_client_has_its_own_vault_name() {
        assert_eq!(family_client_name("google"), "mcp-family-google-client");
    }
}
