//! The words after `mcp add`, `mcp add-json` and `mcp login`, at the terminal (`clio mcp …`) and in
//! the chat (`/mcp …`) alike: Claude Code's and Codex's (spec `2026-11-28-remote-mcp-design.md`,
//! section 6), adapted where they would break Clio's rules. Pure: words in, what they ask for (or
//! fixed words) out. A credential is never an argument for Clio: a header's value, a client's
//! secret or a token typed here is dropped where it is read, never kept, shown or returned (not
//! even in an error); a fixed line says it was not used and that the box asks for it.

use super::mcp_login::Way;

/// How a remote server's key was declared at `add`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Declared {
    /// Nothing: Clio's bridge looks at the server (no sign-in, or OAuth).
    Nothing,
    /// A fixed key, sent in this header.
    Header(String),
    /// A fixed key, sent as `Authorization: Bearer <key>`.
    Bearer,
    /// A fixed key, part of the address (`{key}`).
    KeyInUrl,
}

/// What `add` (or `add-json`) asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Add {
    /// `add`: the catalog; `add <name>`: that catalog server.
    Catalog { name: Option<String> },
    Remote {
        name: String,
        url: String,
        auth: Declared,
        /// A client the person registered by hand, and the port of its redirect: `login`'s
        /// defaults, kept in the manifest (not secrets).
        client_id: Option<String>,
        callback_port: Option<u16>,
        /// Fixed lines for the person (a value that was not used, an option that is not).
        notes: Vec<String>,
    },
    Package {
        name: String,
        package: String,
        version: String,
        args: Vec<String>,
        notes: Vec<String>,
    },
}

/// What `login` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Login {
    pub name: String,
    pub client_id: Option<String>,
    pub callback_port: Option<u16>,
    pub way: Way,
    pub notes: Vec<String>,
}

/// The fixed lines.
pub const VALUE_NOT_USED: &str = "The header's value was not used: a key is never an argument for Clio, and nothing of it was kept. The box asks for the key after you approve.";
pub const BEARER_VAR: &str = "The variable named by --bearer-token-env-var was not read: the box asks for the token after you approve.";
pub const CLIENT_SECRET: &str = "A client's secret is never an argument for Clio: anything typed for it was not used or kept. The box asks for it when you sign in (mcp login <name>).";
pub const SCOPE: &str =
    "--scope was not used: Clio keeps one list of MCP servers, yours, for every folder.";
pub const PACKAGE_ONLY: &str = "Clio takes a local server here only as `add <name> -- npx -y <package>@<exact version> [args…]`: an npm package pinned to an exact version, with no network and no secrets. For another command (node, uvx, docker…), a version that is not exact, or settings and secrets (-e, env), ask Clio in the chat: she proposes a package with its hosts and its secrets bound.";

pub const USAGE_ADD: &str = "add <name> <https://address> [-t http|sse] [-H \"<header>: <value>\" | --bearer] [--client-id <id> [--callback-port <port>]]; add <name> -- npx -y <package>@<version> [args…]; add-json <name> <json|->; add <name>: Clio's catalog";
pub const ONE_URL: &str = "one address: the argument that starts with https://, or --url <address>";
pub const STDIO_URL: &str = "--transport stdio is a command's, not an address's: an address is http or sse, and Clio's bridge finds which by itself";
pub const TRANSPORT: &str = "--transport: http or sse (Clio's bridge finds which by itself)";
pub const ONE_HEADER: &str = "one header: Clio sends a remote server's key in one header (its name with -H; the key is typed in the box)";
pub const ONE_WAY: &str = "one way for the key: a header (-H), --bearer, or --key-in-url";
pub const CLIENT_FOR_OAUTH: &str =
    "--client-id is for a server you sign in to, not one that takes a fixed key";
pub const CALLBACK_NEEDS_CLIENT: &str = "--callback-port only with --client-id: a client you registered by hand, with that port in its redirect address (otherwise Clio's port is 47823)";
pub const CALLBACK_PORT: &str = "--callback-port: a port number, 1 to 65535";
pub const CLIENT_ID: &str =
    "--client-id: the client's id as the service gave it (no spaces, at most 256 characters)";
pub const NOT_PACKAGE: &str = "the options of an address (--url, -H, --bearer, --key-in-url, --client-id, --callback-port, -t http|sse) are not a package's";
pub const JSON_BAD: &str = "add-json <name> <json|->: one JSON object, like {\"type\":\"http\",\"url\":\"https://…\"} or {\"command\":\"npx\",\"args\":[\"-y\",\"<package>@<version>\"]}";
pub const LOGIN_USAGE: &str = "login <name> [--client-id <id> [--callback-port <port>]] [--no-browser]: sign in to a remote server (--client-id: a client you registered there yourself, its secret asked in the box; --no-browser: paste the address the browser stops at)";
const QUOTE: &str = "a quote is not closed";

/// The options both `add` and `login` read, and the words that are not options.
#[derive(Default)]
struct Read {
    positional: Vec<String>,
    transport: Option<String>,
    urls: Vec<String>,
    /// Each `-H` as (its name, whether a value came with it, whether it is `Authorization:
    /// Bearer …`): the value itself is dropped where it is read.
    headers: Vec<(String, bool, bool)>,
    bearer: bool,
    key_in_url: bool,
    client_id: Option<String>,
    callback_port: Option<u16>,
    no_browser: bool,
    env: bool,
    notes: Vec<String>,
}

impl Read {
    fn note(&mut self, n: &str) {
        if !self.notes.iter().any(|x| x == n) {
            self.notes.push(n.to_owned());
        }
    }
}

/// An option's name as it may be said back: Clio's own spelling only (a typed value never).
fn said(opt: &str) -> String {
    if opt.len() <= 40
        && opt.starts_with('-')
        && opt.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
    {
        format!("unknown option {opt}")
    } else {
        "an unknown option".into()
    }
}

/// Whose options `read` takes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum For {
    Add,
    Login,
    AddJson,
}

/// An authentication scheme written before a token in a header's value.
fn scheme(word: &str) -> bool {
    ["bearer", "basic", "token"]
        .iter()
        .any(|s| word.eq_ignore_ascii_case(s))
}

/// `words` read as the options of `of`, up to their end.
fn read(words: &[&str], of: For) -> Result<Read, String> {
    let refuse = |opt: &str| match of {
        For::Login => LOGIN_USAGE.to_owned(),
        _ => said(opt),
    };
    let mut r = Read::default();
    let mut it = words.iter().copied().peekable();
    while let Some(word) = it.next() {
        if !word.starts_with('-') || word == "-" {
            r.positional.push(word.to_owned());
            continue;
        }
        // `--opt=value` is `--opt value`.
        let (opt, inline) = match word.split_once('=') {
            Some((o, v)) if o.starts_with("--") => (o, Some(v.to_owned())),
            _ => (word, None),
        };
        let long = match opt {
            "-t" => "--transport",
            "-H" => "--header",
            "-s" => "--scope",
            "-e" => "--env",
            "--oauth-client-id" => "--client-id",
            o => o,
        };
        let takes = matches!(
            long,
            "--transport"
                | "--header"
                | "--url"
                | "--bearer-token-env-var"
                | "--client-id"
                | "--oauth-client-secret"
                | "--callback-port"
                | "--scope"
                | "--env"
        );
        let mine = match (of, long) {
            (For::AddJson, l) => matches!(l, "--scope" | "--client-secret"),
            (
                _,
                "--client-id" | "--callback-port" | "--client-secret" | "--oauth-client-secret",
            ) => true,
            (For::Login, l) => l == "--no-browser",
            (For::Add, l) => l != "--no-browser",
        };
        if !mine {
            return Err(refuse(opt));
        }
        let value = match (takes, inline) {
            (true, Some(v)) => v,
            (true, None) => it
                .next()
                .map(str::to_owned)
                .ok_or_else(|| format!("{long} needs a value"))?,
            (false, Some(_)) => return Err(said(opt)),
            (false, None) => String::new(),
        };
        match long {
            "--transport" => r.transport = Some(value),
            "--header" => {
                let (name, v) = value.split_once(':').unwrap_or((&value, ""));
                let mut v = v.trim().to_owned();
                // Unquoted at a shell, `-H Name: value` is several words: a bare `Name:` takes
                // the next word as its value, and when that word is only a scheme (`Bearer`) the
                // word after it too. What is taken is dropped here, never a name. A header given
                // as one word (`"Authorization: Bearer"`) takes nothing more.
                let free = |n: &&str| !n.starts_with('-') && !n.contains("://");
                let mut given = !v.is_empty() && !scheme(&v);
                if v.is_empty() && value.ends_with(':') {
                    v = it.next_if(free).unwrap_or_default().to_owned();
                    given = !v.is_empty();
                    if scheme(&v) {
                        given = it.next_if(free).is_some();
                    }
                }
                let bearer = name.trim().eq_ignore_ascii_case("authorization")
                    && v.split_whitespace()
                        .next()
                        .is_some_and(|w| w.eq_ignore_ascii_case("bearer"));
                r.headers.push((name.trim().to_owned(), given, bearer));
            }
            "--url" => r.urls.push(value),
            "--bearer" => r.bearer = true,
            "--bearer-token-env-var" => {
                r.bearer = true;
                r.note(BEARER_VAR);
            }
            "--key-in-url" => r.key_in_url = true,
            "--client-id" => {
                if !(1..=256).contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_graphic())
                {
                    return Err(CLIENT_ID.into());
                }
                r.client_id = Some(value);
            }
            "--client-secret" | "--oauth-client-secret" => r.note(CLIENT_SECRET),
            "--callback-port" => {
                r.callback_port = Some(
                    value
                        .parse::<u16>()
                        .ok()
                        .filter(|p| *p != 0)
                        .ok_or(CALLBACK_PORT)?,
                );
            }
            "--scope" => r.note(SCOPE),
            "--env" => r.env = true,
            "--no-browser" => r.no_browser = true,
            _ => return Err(refuse(opt)),
        }
    }
    Ok(r)
}

/// `add`'s words (after `add`): a remote server, a package, or the catalog. Fixed words when
/// they ask for something Clio does not take.
pub fn parse_add<S: AsRef<str>>(words: &[S]) -> Result<Add, String> {
    let words: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
    let (before, command) = match words.iter().position(|w| *w == "--") {
        Some(i) => (&words[..i], Some(&words[i + 1..])),
        None => (&words[..], None),
    };
    let mut r = read(before, For::Add)?;
    if let Some(command) = command {
        return package(r, command);
    }
    if r.env {
        return Err(PACKAGE_ONLY.into());
    }
    if before.is_empty() {
        return Ok(Add::Catalog { name: None });
    }
    // One word, and not an option: a catalog server's name.
    if let ([_], [name]) = (before, &r.positional[..])
        && !name.contains("://")
    {
        return Ok(Add::Catalog {
            name: Some(name.clone()),
        });
    }
    let (mut urls, names): (Vec<String>, Vec<String>) =
        r.positional.drain(..).partition(|w| w.contains("://"));
    urls.append(&mut r.urls);
    let [name] = &names[..] else {
        return Err(USAGE_ADD.into());
    };
    let url = match &urls[..] {
        [u] => u.clone(),
        [] => return Err(USAGE_ADD.into()),
        _ => return Err(ONE_URL.into()),
    };
    match r.transport.as_deref() {
        None | Some("http" | "sse") => {}
        Some("stdio") => return Err(STDIO_URL.into()),
        Some(_) => return Err(TRANSPORT.into()),
    }
    if r.headers.len() > 1 {
        return Err(ONE_HEADER.into());
    }
    let mut ways = vec![];
    if let Some((h, given, bearer)) = r.headers.first().cloned() {
        if given {
            r.note(VALUE_NOT_USED);
        }
        ways.push(if bearer {
            Declared::Bearer
        } else {
            Declared::Header(h)
        });
    }
    if r.bearer {
        ways.push(Declared::Bearer);
    }
    if r.key_in_url {
        ways.push(Declared::KeyInUrl);
    }
    ways.dedup();
    let auth = match ways.len() {
        0 => Declared::Nothing,
        1 => ways.remove(0),
        _ => return Err(ONE_WAY.into()),
    };
    if r.client_id.is_some() && auth != Declared::Nothing {
        return Err(CLIENT_FOR_OAUTH.into());
    }
    if r.callback_port.is_some() && r.client_id.is_none() {
        return Err(CALLBACK_NEEDS_CLIENT.into());
    }
    Ok(Add::Remote {
        name: name.clone(),
        url,
        auth,
        client_id: r.client_id,
        callback_port: r.callback_port,
        notes: r.notes,
    })
}

/// `add <name> -- <command>`: `npx [-y] <package>@<exact version> [args…]` only.
fn package(r: Read, command: &[&str]) -> Result<Add, String> {
    if r.env {
        return Err(PACKAGE_ONLY.into());
    }
    if !r.urls.is_empty()
        || !r.headers.is_empty()
        || r.bearer
        || r.key_in_url
        || r.client_id.is_some()
        || r.callback_port.is_some()
        || r.transport.as_deref().is_some_and(|t| t != "stdio")
    {
        return Err(NOT_PACKAGE.into());
    }
    let [name] = &r.positional[..] else {
        return Err(USAGE_ADD.into());
    };
    let rest = match command {
        ["npx", "-y" | "--yes", rest @ ..] | ["npx", rest @ ..] => rest,
        _ => return Err(PACKAGE_ONLY.into()),
    };
    let Some((spec, args)) = rest.split_first() else {
        return Err(PACKAGE_ONLY.into());
    };
    let (package, version) = match spec.rsplit_once('@') {
        Some((p, v)) if !p.is_empty() && !spec.starts_with('-') => (p, v),
        _ => return Err(PACKAGE_ONLY.into()),
    };
    if !clio_toolhost::mcp::exact_version(version) {
        return Err(PACKAGE_ONLY.into());
    }
    Ok(Add::Package {
        name: name.clone(),
        package: package.to_owned(),
        version: version.to_owned(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        notes: r.notes,
    })
}

/// `add-json <name> <json>`: an `mcpServers` entry (`type`, `url`, `headers`, `oauth.clientId`,
/// `oauth.callbackPort`; or `command` and `args`), read as the flags `add` takes.
pub fn parse_add_json(name: &str, text: &str) -> Result<Add, String> {
    use serde_json::Value;
    let v: Value = serde_json::from_str(text).map_err(|_| JSON_BAD.to_owned())?;
    let o = v.as_object().ok_or(JSON_BAD)?;
    let field = |k: &str, of: &str| {
        let k: String = k.chars().take(40).collect();
        format!(
            "add-json: {:?} is not a field Clio takes ({of})",
            super::tui::sanitize::line(&k)
        )
    };
    let text = |v: &Value| v.as_str().map(str::to_owned).ok_or(JSON_BAD);
    let mut w = vec![name.to_owned()];
    let mut command = None;
    for (k, v) in o {
        match k.as_str() {
            "type" => w.extend(["--transport".into(), text(v)?]),
            "url" => w.extend(["--url".into(), text(v)?]),
            "headers" => {
                for (h, v) in v.as_object().ok_or(JSON_BAD)? {
                    w.extend(["--header".into(), format!("{h}: {}", text(v)?)]);
                }
            }
            "oauth" => {
                for (k, v) in v.as_object().ok_or(JSON_BAD)? {
                    match k.as_str() {
                        "clientId" => w.extend(["--client-id".into(), text(v)?]),
                        "callbackPort" => w.extend([
                            "--callback-port".into(),
                            v.as_u64().ok_or(CALLBACK_PORT)?.to_string(),
                        ]),
                        _ => return Err(field(k, "oauth: clientId, callbackPort")),
                    }
                }
            }
            "env" => {
                if !v.as_object().ok_or(JSON_BAD)?.is_empty() {
                    return Err(PACKAGE_ONLY.into());
                }
            }
            "command" => command = Some(text(v)?),
            "args" => {}
            _ => {
                return Err(field(
                    k,
                    "type, url, headers, oauth; or command, args and an empty env",
                ));
            }
        }
    }
    match (command, o.get("args")) {
        (Some(c), args) => {
            w.extend(["--".into(), c]);
            for a in args
                .map_or(Some(&vec![]), Value::as_array)
                .ok_or(JSON_BAD)?
            {
                w.push(text(a)?);
            }
        }
        (None, Some(_)) => return Err(JSON_BAD.into()),
        (None, None) => {}
    }
    match parse_add(&w)? {
        Add::Catalog { .. } => Err(JSON_BAD.into()),
        a => Ok(a),
    }
}

/// `login`'s words (after `login`): the server, the client's id the person registered (its
/// secret is asked in the box, never an argument), its redirect's port, the way back.
pub fn parse_login<S: AsRef<str>>(words: &[S]) -> Result<Login, String> {
    let words: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
    let r = read(&words, For::Login)?;
    let [name] = &r.positional[..] else {
        return Err(LOGIN_USAGE.into());
    };
    Ok(Login {
        name: name.clone(),
        client_id: r.client_id,
        callback_port: r.callback_port,
        way: if r.no_browser {
            Way::Pasted
        } else {
            Way::Listen
        },
        notes: r.notes,
    })
}

/// `add-json`'s words (after `add-json`): `<name> <json|->`, and around them the options Claude
/// Code's `add-json` takes (`-s, --scope`, `--client-secret`), whose lines are returned. The name
/// is a word of its own: an option's spelling there is refused, never read with the next word.
pub fn add_json_words<S: AsRef<str>>(words: &[S]) -> Result<(String, String, Vec<String>), String> {
    let words: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
    let r = read(&words, For::AddJson)?;
    match &r.positional[..] {
        [name, json] => Ok((name.clone(), json.clone(), r.notes)),
        _ => Err(JSON_BAD.into()),
    }
}

impl Add {
    /// With `notes` (fixed lines) after its own, each once.
    pub fn noted(mut self, notes: Vec<String>) -> Self {
        if let Add::Remote { notes: own, .. } | Add::Package { notes: own, .. } = &mut self {
            for n in notes {
                if !own.contains(&n) {
                    own.push(n);
                }
            }
        }
        self
    }
}

/// A chat's `/mcp …` line as the words a shell would give (quotes group a word); `add-json`'s
/// entry typed bare is one word, as typed.
pub fn words(line: &str) -> Result<Vec<String>, String> {
    let t = line.trim();
    // `add-json`'s entry typed bare (`{…}`, not in quotes): one word, from its `{` to its end.
    if t.starts_with("add-json") {
        let mut quote = None;
        let mut prev = ' ';
        for (i, c) in t.char_indices() {
            match (quote, c) {
                (None, '\'' | '"') => quote = Some(c),
                (Some(q), c) if c == q => quote = None,
                (None, '{') if prev.is_whitespace() => {
                    let rest = &t[i..];
                    let mut it =
                        serde_json::Deserializer::from_str(rest).into_iter::<serde_json::Value>();
                    let end = match it.next() {
                        Some(Ok(_)) => it.byte_offset(),
                        _ => rest.len(),
                    };
                    let mut out = split(&t[..i])?;
                    out.push(rest[..end].to_owned());
                    out.extend(split(&rest[end..])?);
                    return Ok(out);
                }
                _ => {}
            }
            prev = c;
        }
    }
    split(t)
}

/// `t` split as a shell would: whitespace between words, quotes group a word.
fn split(t: &str) -> Result<Vec<String>, String> {
    let (mut out, mut cur, mut quote, mut any) = (vec![], String::new(), None, false);
    for c in t.chars() {
        match (quote, c) {
            (None, '\'' | '"') => {
                quote = Some(c);
                any = true;
            }
            (Some(q), c) if c == q => quote = None,
            (None, c) if c.is_whitespace() => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            (_, c) => {
                cur.push(c);
                any = true;
            }
        }
    }
    if quote.is_some() {
        return Err(QUOTE.into());
    }
    if any {
        out.push(cur);
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn w(line: &str) -> Vec<String> {
        words(line).unwrap()
    }

    fn add(line: &str) -> Result<Add, String> {
        parse_add(&w(line))
    }

    fn remote(name: &str, url: &str, auth: Declared, notes: &[&str]) -> Add {
        Add::Remote {
            name: name.into(),
            url: url.into(),
            auth,
            client_id: None,
            callback_port: None,
            notes: notes.iter().map(|n| (*n).to_owned()).collect(),
        }
    }

    const SENTRY: &str = "https://mcp.sentry.dev/mcp";

    // S-70, spec 6, row 1: Claude Code's `add <name> <url>`, Codex's `add <name> --url <url>`,
    // and Clio's old `add <url> <name>`: the address is the argument that starts https://.
    #[test]
    fn an_address_and_a_name_in_either_order_or_with_url() {
        let want = remote("sentry", SENTRY, Declared::Nothing, &[]);
        for line in [
            "sentry https://mcp.sentry.dev/mcp",
            "https://mcp.sentry.dev/mcp sentry",
            "sentry --url https://mcp.sentry.dev/mcp",
            "--url https://mcp.sentry.dev/mcp sentry",
            "sentry --url=https://mcp.sentry.dev/mcp",
        ] {
            assert_eq!(add(line), Ok(want.clone()), "{line}");
        }
        // An http:// address is still the address (the proposal says https only).
        assert!(
            matches!(add("x http://a.example.com/mcp"), Ok(Add::Remote { url, .. }) if url == "http://a.example.com/mcp")
        );
        for (line, why) in [
            (
                "sentry https://a.example.com https://b.example.com",
                ONE_URL,
            ),
            (
                "sentry https://a.example.com --url https://b.example.com",
                ONE_URL,
            ),
            ("https://mcp.sentry.dev/mcp", USAGE_ADD),
            ("a b https://mcp.sentry.dev/mcp", USAGE_ADD),
            ("sentry --scope user", USAGE_ADD),
        ] {
            assert_eq!(add(line), Err(why.to_owned()), "{line}");
        }
    }

    // S-70, spec 6: `add` alone and `add <name>` stay the catalog's.
    #[test]
    fn add_alone_or_with_one_name_is_the_catalog() {
        assert_eq!(add(""), Ok(Add::Catalog { name: None }));
        assert_eq!(
            add("time"),
            Ok(Add::Catalog {
                name: Some("time".into())
            })
        );
    }

    // S-70, spec 6, row 2: `-t, --transport http|sse` accepted and not used; `stdio` with an
    // address refused.
    #[test]
    fn a_transport_is_accepted_and_stdio_with_an_address_refused() {
        let want = remote("sentry", SENTRY, Declared::Nothing, &[]);
        for line in [
            "--transport http sentry https://mcp.sentry.dev/mcp",
            "-t sse sentry https://mcp.sentry.dev/mcp",
            "sentry https://mcp.sentry.dev/mcp --transport=http",
        ] {
            assert_eq!(add(line), Ok(want.clone()), "{line}");
        }
        assert_eq!(
            add("-t stdio sentry https://mcp.sentry.dev/mcp"),
            Err(STDIO_URL.into())
        );
        assert_eq!(
            add("-t ws sentry https://mcp.sentry.dev/mcp"),
            Err(TRANSPORT.into())
        );
        assert_eq!(
            add("sentry https://mcp.sentry.dev/mcp -t"),
            Err("--transport needs a value".into())
        );
    }

    // S-70, spec 6, row 3: `-H "Name: value"`: the name is kept, the value is not (nowhere in
    // what is returned, nor in an error), a line says so; one header.
    #[test]
    fn a_headers_value_is_never_kept_and_one_header_only() {
        for line in [
            "srv https://key.example.com/mcp --header \"X-Api-Key: abc123\"",
            "-H 'X-Api-Key: abc123' srv https://key.example.com/mcp",
            "srv https://key.example.com/mcp --header=\"X-Api-Key: abc123\"",
            // Unquoted at a shell: the value is the next word.
            "srv https://key.example.com/mcp -H X-Api-Key: abc123",
        ] {
            let a = add(line).unwrap();
            assert_eq!(
                a,
                remote(
                    "srv",
                    "https://key.example.com/mcp",
                    Declared::Header("X-Api-Key".into()),
                    &[VALUE_NOT_USED]
                ),
                "{line}"
            );
            assert!(!format!("{a:?}").contains("abc123"), "{line}");
        }
        // Clio's own form, a name alone: no line.
        assert_eq!(
            add("https://key.example.com/mcp srv --header X-Api-Key"),
            Ok(remote(
                "srv",
                "https://key.example.com/mcp",
                Declared::Header("X-Api-Key".into()),
                &[]
            ))
        );
        let err = add("srv https://key.example.com/mcp -H 'A: abc123' -H 'B: def456'").unwrap_err();
        assert_eq!(err, ONE_HEADER);
        // Whatever is refused, the value is in no error.
        for line in [
            "srv https://key.example.com/mcp -H 'X-Api-Key: abc123' --bogus",
            "srv https://key.example.com/mcp -H 'X-Api-Key: abc123' --key-in-url",
            "srv https://key.example.com/mcp -H 'X-Api-Key: abc123' --client-id c1",
            "srv extra https://key.example.com/mcp -H 'X-Api-Key: abc123'",
            "srv -H 'X-Api-Key: abc123'",
        ] {
            let err = add(line).unwrap_err();
            assert!(!err.contains("abc123"), "{line}: {err}");
        }
    }

    // S-70, spec 6, row 4: Codex's `--bearer-token-env-var <VAR>` and Clio's `--bearer`, and an
    // `Authorization: Bearer …` header: a bearer server, the token typed in the box.
    #[test]
    fn bearer_by_flag_by_variable_or_by_header() {
        let url = "https://key.example.com/mcp";
        assert_eq!(
            add("srv https://key.example.com/mcp --bearer"),
            Ok(remote("srv", url, Declared::Bearer, &[]))
        );
        assert_eq!(
            add("srv --url https://key.example.com/mcp --bearer-token-env-var TOKEN"),
            Ok(remote("srv", url, Declared::Bearer, &[BEARER_VAR]))
        );
        let a =
            add("srv https://key.example.com/mcp -H 'Authorization: Bearer sk-abc123'").unwrap();
        assert_eq!(a, remote("srv", url, Declared::Bearer, &[VALUE_NOT_USED]));
        assert!(!format!("{a:?}").contains("abc123"));
        // Another scheme in Authorization is a header's key.
        assert_eq!(
            add("srv https://key.example.com/mcp -H 'Authorization: Token abc123'"),
            Ok(remote(
                "srv",
                url,
                Declared::Header("Authorization".into()),
                &[VALUE_NOT_USED]
            ))
        );
        assert_eq!(
            add("srv https://key.example.com/mcp --bearer -H 'X-Api-Key: v'"),
            Err(ONE_WAY.into())
        );
    }

    // S-70, spec 6, row 5: the client's id is an argument, its secret never: Claude Code's
    // `--client-secret` (a flag) and Codex's `--oauth-client-secret <SECRET>` give a line, and
    // the value is gone.
    #[test]
    fn a_client_id_is_kept_and_a_client_secret_never() {
        let a = add("srv https://auth.example.com/mcp --client-id abc --client-secret").unwrap();
        assert_eq!(
            a,
            Add::Remote {
                name: "srv".into(),
                url: "https://auth.example.com/mcp".into(),
                auth: Declared::Nothing,
                client_id: Some("abc".into()),
                callback_port: None,
                notes: vec![CLIENT_SECRET.into()],
            }
        );
        let a = add(
            "srv --url https://auth.example.com/mcp --oauth-client-id abc --oauth-client-secret hunter2",
        )
        .unwrap();
        assert!(
            matches!(&a, Add::Remote { client_id: Some(c), notes, .. } if c == "abc" && notes == &[CLIENT_SECRET])
        );
        assert!(!format!("{a:?}").contains("hunter2"));
        let a = add("srv https://auth.example.com/mcp --oauth-client-secret=hunter2").unwrap();
        assert!(!format!("{a:?}").contains("hunter2"));
        assert_eq!(
            add("srv https://auth.example.com/mcp --client-id 'a b'"),
            Err(CLIENT_ID.into())
        );
    }

    // S-70, spec 6, row 6 (Ruling K): `--callback-port` only with a client registered by hand.
    #[test]
    fn a_callback_port_only_with_a_client_id() {
        assert_eq!(
            add("srv https://auth.example.com/mcp --callback-port 8080"),
            Err(CALLBACK_NEEDS_CLIENT.into())
        );
        assert!(matches!(
            add("srv https://auth.example.com/mcp --client-id abc --callback-port 8080"),
            Ok(Add::Remote {
                client_id: Some(_),
                callback_port: Some(8080),
                ..
            })
        ));
        for p in ["0", "65536", "http"] {
            assert_eq!(
                add(&format!(
                    "srv https://auth.example.com/mcp --client-id abc --callback-port {p}"
                )),
                Err(CALLBACK_PORT.into())
            );
        }
    }

    // S-70, spec 6, row 7: `login <name>`, Codex's `--no-browser` is the pasted way; the
    // client's id and port.
    #[test]
    fn login_takes_the_client_the_port_and_no_browser() {
        let l = parse_login(&w("notes --client-id abc --callback-port 8080")).unwrap();
        assert_eq!(
            l,
            Login {
                name: "notes".into(),
                client_id: Some("abc".into()),
                callback_port: Some(8080),
                way: Way::Listen,
                notes: vec![],
            }
        );
        assert_eq!(
            super::super::mcp_login::redirect_url(l.callback_port.unwrap()),
            "http://127.0.0.1:8080/callback"
        );
        assert_eq!(
            parse_login(&w("notes --no-browser")).unwrap().way,
            Way::Pasted
        );
        let l = parse_login(&w(
            "notes --oauth-client-id abc --oauth-client-secret hunter2",
        ))
        .unwrap();
        assert_eq!(l.notes, [CLIENT_SECRET]);
        assert!(!format!("{l:?}").contains("hunter2"));
        for line in [
            "",
            "a b",
            "notes --paste",
            "notes --client abc",
            "notes --client-id",
        ] {
            assert!(parse_login(&w(line)).is_err(), "{line}");
        }
        assert_eq!(
            parse_login(&w("notes --callback-port 0")),
            Err(CALLBACK_PORT.into())
        );
    }

    // S-70, spec 6, row 9: `add <name> -- npx -y <package>@<version> [args]`; anything else,
    // fixed words.
    #[test]
    fn a_package_with_npx_at_an_exact_version_only() {
        assert_eq!(
            add("fs -- npx -y @scope/pkg@1.2.3 /tmp"),
            Ok(Add::Package {
                name: "fs".into(),
                package: "@scope/pkg".into(),
                version: "1.2.3".into(),
                args: vec!["/tmp".into()],
                notes: vec![],
            })
        );
        assert!(
            matches!(add("t -- npx mcp-server-time@2.0.0-rc.1"), Ok(Add::Package { package, version, .. }) if package == "mcp-server-time" && version == "2.0.0-rc.1")
        );
        assert!(
            matches!(add("-s project t -- npx -y a@1.0.0"), Ok(Add::Package { notes, .. }) if notes == [SCOPE])
        );
        for line in [
            "fs -- npx -y pkg",
            "fs -- npx -y pkg@latest",
            "fs -- npx -y pkg@^1.2.3",
            "fs -- npx -y @scope/pkg",
            "fs -- node x.js",
            "fs -- uvx mcp-server-fetch",
            "fs -- docker run -i image",
            "fs -e KEY=v -- npx -y pkg@1.2.3",
            "fs --env KEY=v -- npx -y pkg@1.2.3",
            "fs -- npx -p pkg@1.2.3 x",
            "fs --",
        ] {
            assert_eq!(add(line), Err(PACKAGE_ONLY.into()), "{line}");
        }
        for line in [
            "fs -H 'X-Api-Key: abc123' -- npx -y pkg@1.2.3",
            "fs -t http -- npx -y pkg@1.2.3",
            "fs --url https://a.example.com -- npx -y pkg@1.2.3",
        ] {
            let err = add(line).unwrap_err();
            assert_eq!(err, NOT_PACKAGE, "{line}");
        }
        assert_eq!(add("-- npx -y pkg@1.2.3"), Err(USAGE_ADD.into()));
    }

    // S-70, spec 6, row 10: `add-json <name> <json>`, read as the flags above.
    #[test]
    fn add_json_is_read_as_the_flags() {
        let a = parse_add_json(
            "n",
            r#"{"type":"http","url":"https://key.example.com/mcp","headers":{"Authorization":"Bearer ${TOKEN}"}}"#,
        )
        .unwrap();
        assert_eq!(
            a,
            remote(
                "n",
                "https://key.example.com/mcp",
                Declared::Bearer,
                &[VALUE_NOT_USED]
            )
        );
        assert!(!format!("{a:?}").contains("TOKEN"));
        assert_eq!(
            parse_add_json("n", r#"{"type":"sse","url":"https://a.example.com/sse"}"#),
            Ok(remote(
                "n",
                "https://a.example.com/sse",
                Declared::Nothing,
                &[]
            ))
        );
        assert!(matches!(
            parse_add_json("n", r#"{"url":"https://a.example.com/mcp","oauth":{"clientId":"abc","callbackPort":8080}}"#),
            Ok(Add::Remote { client_id: Some(c), callback_port: Some(8080), .. }) if c == "abc"
        ));
        assert!(matches!(
            parse_add_json("fs", r#"{"type":"stdio","command":"npx","args":["-y","@scope/pkg@1.2.3","/tmp"],"env":{}}"#),
            Ok(Add::Package { package, args, .. }) if package == "@scope/pkg" && args == ["/tmp"]
        ));
        assert_eq!(
            parse_add_json(
                "fs",
                r#"{"command":"npx","args":["-y","pkg@1.2.3"],"env":{"API_KEY":"sk-abc123"}}"#
            ),
            Err(PACKAGE_ONLY.into())
        );
        let err =
            parse_add_json("n", r#"{"url":"https://a.example.com","timeout":5}"#).unwrap_err();
        assert!(err.contains("\"timeout\" is not a field"), "{err}");
        let err = parse_add_json(
            "n",
            r#"{"url":"https://a.example.com","oauth":{"clientSecret":"hunter2"}}"#,
        )
        .unwrap_err();
        assert!(
            err.contains("\"clientSecret\"") && !err.contains("hunter2"),
            "{err}"
        );
        for bad in [
            "",
            "[]",
            "{",
            "\"x\"",
            r#"{"url":5}"#,
            r#"{"headers":{"A":1},"url":"https://a.example.com"}"#,
        ] {
            let err = parse_add_json("n", bad).unwrap_err();
            assert!(!err.contains("hunter2"), "{bad}: {err}");
        }
        assert_eq!(
            parse_add_json("n", r#"{"type":"stdio","url":"https://a.example.com"}"#),
            Err(STDIO_URL.into())
        );
    }

    // S-70, spec 6, row 11: `-s, --scope` accepted, with its line.
    #[test]
    fn a_scope_is_accepted_with_its_line() {
        assert_eq!(
            add("--scope project sentry https://mcp.sentry.dev/mcp"),
            Ok(remote("sentry", SENTRY, Declared::Nothing, &[SCOPE]))
        );
        assert_eq!(
            add("-s user sentry https://mcp.sentry.dev/mcp"),
            Ok(remote("sentry", SENTRY, Declared::Nothing, &[SCOPE]))
        );
    }

    // S-70, fix round 1: one word that is an option is never a catalog name (the catalog's
    // refusal would say it back, value and all).
    #[test]
    fn one_option_alone_is_not_a_catalog_name() {
        for line in [
            "--oauth-client-secret=hunter2",
            "'--header=X-Api-Key: abc123'",
            "--bearer",
            "-s",
        ] {
            let r = add(line);
            assert!(!matches!(r, Ok(Add::Catalog { .. })), "{line}: {r:?}");
            let shown = format!("{r:?}");
            assert!(
                !shown.contains("hunter2") && !shown.contains("abc123"),
                "{line}: {shown}"
            );
        }
    }

    // S-70, fix round 1: an unquoted header value of several words (`-H Authorization: Bearer
    // tok` at a shell) is read as the quoted one: the scheme and the token are dropped, never a
    // name; with no other word left, a server needs a name, said in fixed words.
    #[test]
    fn an_unquoted_header_value_of_several_words_is_dropped_whole() {
        let quoted = add("srv https://key.example.com/mcp -H 'Authorization: Bearer tok'").unwrap();
        for line in [
            "srv https://key.example.com/mcp -H Authorization: Bearer tok",
            "srv https://key.example.com/mcp -H Authorization: bearer tok",
            "-H Authorization: Bearer tok srv https://key.example.com/mcp",
        ] {
            let a = add(line).unwrap();
            assert_eq!(a, quoted, "{line}");
            assert!(!format!("{a:?}").contains("tok"), "{line}");
        }
        // Round 2: a header given as one word keeps the words after it: a scheme alone there is
        // the value, and the next word is the server's name, as before.
        let bearer = remote("sentry", SENTRY, Declared::Bearer, &[]);
        for line in [
            "-H 'Authorization: Bearer' sentry https://mcp.sentry.dev/mcp",
            "-H Authorization:Bearer sentry https://mcp.sentry.dev/mcp",
            "--header='Authorization: Bearer' sentry https://mcp.sentry.dev/mcp",
        ] {
            assert_eq!(add(line), Ok(bearer.clone()), "{line}");
        }
        let a = add("srv https://key.example.com/mcp -H X-Auth: Token tok").unwrap();
        assert_eq!(
            a,
            remote(
                "srv",
                "https://key.example.com/mcp",
                Declared::Header("X-Auth".into()),
                &[VALUE_NOT_USED]
            )
        );
        assert!(!format!("{a:?}").contains("tok"));
        for line in [
            "https://key.example.com/mcp -H Authorization: Bearer tok",
            "https://key.example.com/mcp -H Authorization: Basic tok",
            "https://key.example.com/mcp -H X-Api-Key: tok",
        ] {
            let err = add(line).unwrap_err();
            assert_eq!(err, USAGE_ADD, "{line}");
            assert!(!err.contains("tok"));
        }
    }

    // S-70, fix round 1: `add-json` takes Claude Code's own options around `<name> <json>`
    // (`-s`, `--client-secret`), each with its line; the name is never read as an option's value.
    #[test]
    fn add_json_takes_its_own_options() {
        let json = r#"{"url":"https://a.example.com/mcp"}"#;
        for (words, notes) in [
            (vec!["n", json], vec![]),
            (vec!["n", json, "-s", "user"], vec![SCOPE]),
            (vec!["--scope", "project", "n", json], vec![SCOPE]),
            (vec!["n", json, "--client-secret"], vec![CLIENT_SECRET]),
            (vec!["n", "-", "--scope=user"], vec![SCOPE]),
        ] {
            let (name, text, got) = add_json_words(&words).unwrap();
            assert_eq!(name, "n", "{words:?}");
            assert_eq!(
                text,
                words[words.iter().position(|w| *w == json || *w == "-").unwrap()]
            );
            assert_eq!(got, notes, "{words:?}");
        }
        for words in [
            vec!["--client-id", "n", json],
            vec!["n"],
            vec!["n", json, "extra"],
            vec!["n", json, "--bearer"],
            vec!["n", json, "--oauth-client-secret", "hunter2"],
        ] {
            let err = add_json_words(&words).unwrap_err();
            assert!(!err.contains("hunter2"), "{words:?}: {err}");
        }
        let a = parse_add_json("n", json).unwrap().noted(vec![SCOPE.into()]);
        assert_eq!(
            a,
            remote(
                "n",
                "https://a.example.com/mcp",
                Declared::Nothing,
                &[SCOPE]
            )
        );
        // In the chat: the entry bare or quoted, the options before or after it.
        assert_eq!(
            w(r#"add-json n {"url": "https://a.example.com/mcp"} -s user"#),
            [
                "add-json",
                "n",
                r#"{"url": "https://a.example.com/mcp"}"#,
                "-s",
                "user"
            ]
        );
        assert_eq!(
            w(r#"add-json -s user n '{"url":"https://a.example.com/mcp"}' --client-secret"#),
            [
                "add-json",
                "-s",
                "user",
                "n",
                r#"{"url":"https://a.example.com/mcp"}"#,
                "--client-secret"
            ]
        );
    }

    // S-70, spec 6: `/mcp …` in the chat: the line split as a shell would (quotes group a
    // word), and `add-json`'s entry taken whole, as typed.
    #[test]
    fn a_chat_line_splits_as_a_shell_would() {
        assert_eq!(
            w(r#"add sentry https://x.example.com -H "X-Api-Key: abc 123" -s 'a b'"#),
            [
                "add",
                "sentry",
                "https://x.example.com",
                "-H",
                "X-Api-Key: abc 123",
                "-s",
                "a b"
            ]
        );
        assert_eq!(w("  show   x  "), ["show", "x"]);
        assert_eq!(
            w(r#"add-json n {"url": "https://a.example.com", "type":"http"}"#),
            [
                "add-json",
                "n",
                r#"{"url": "https://a.example.com", "type":"http"}"#
            ]
        );
        assert_eq!(
            w(r#"add-json n '{"url":"https://a.example.com"}'"#),
            ["add-json", "n", r#"{"url":"https://a.example.com"}"#]
        );
        assert_eq!(words("add x -H 'open"), Err(QUOTE.into()));
    }
}
