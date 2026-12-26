//! Clio's catalog of MCP servers (`mcp/catalog.json`, shipped in the binary as the skills are):
//! servers that were installed and called for real in Clio's jail at the exact version listed.
//! An entry holds the manifest's own fields with the values that were verified, the tools that
//! only read (`modes`: they start `free`), the day it was verified, whether it needs Clio's own
//! Chromium (pinned here by revision and SHA-256), and its whole npm tree (`mcp/locks/<name>.json`,
//! installed with `npm ci`). `clio mcp add <name>`, the installer and `mcp_propose {catalog}`
//! compose the same manifest from it, checked as any other. A remote entry is a vendor's own
//! server instead: its address and the hosts of its sign-in, pinned, checked by a person against
//! the vendor's page (`source`); nothing of it is installed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::mcp::{Manifest, RemoteAuth, remote};
use crate::services::{Limits, SecretUse};

pub const CATALOG: &str = include_str!("../../../mcp/catalog.json");
/// Each entry's lockfile, by its package (an entry found under a name it had keeps its tree).
const LOCKS: &[(&str, &str)] = &[
    (
        "@playwright/mcp",
        include_str!("../../../mcp/locks/playwright.json"),
    ),
    (
        "@notionhq/notion-mcp-server",
        include_str!("../../../mcp/locks/notion-local.json"),
    ),
    ("tavily-mcp", include_str!("../../../mcp/locks/tavily.json")),
];
/// A browser older than this is said to be old when its server starts.
pub const BROWSER_FRESH_DAYS: i64 = 12 * 7;
/// Where an entry's `args` and `reads` name Clio's Chromium folder.
const BROWSER: &str = "{browser}";

/// One text in both of the installer's languages.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Text {
    pub en: String,
    pub es: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secret {
    pub name: String,
    pub env: String,
    pub host: String,
    /// Where the person gets it.
    #[serde(rename = "where")]
    pub where_: Text,
}

/// A vendor's own remote server.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteEntry {
    /// The vendor's own address.
    pub url: String,
    /// `Oauth`, `Bearer` or `Header` only.
    pub auth: RemoteAuth,
    /// `Oauth`: every host its sign-in may use (issuer and endpoints).
    #[serde(default)]
    pub sign_in_hosts: Vec<String>,
    /// A key's entry: where the person gets it.
    #[serde(default, rename = "where")]
    pub where_: Option<Text>,
    /// `Oauth`: the family it signs in with (Google's), its scopes pinned.
    #[serde(default)]
    pub family: Option<remote::Family>,
}

fn default_limits() -> Limits {
    crate::mcp::DEFAULT_LIMITS
}

/// What the catalog says of one tool beyond whether it reads: it only ever tightens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRule {
    /// A call that names one of these argument keys, at any depth, waits for the person.
    #[serde(default)]
    pub forbid_args: Vec<String>,
    /// A call must name each of these keys with this value (compared without case), else it
    /// waits for the person.
    #[serde(default)]
    pub require_args: BTreeMap<String, String>,
    /// It reaches other people (sends, forwards): never free, never run without the person.
    #[serde(default)]
    pub person: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub name: String,
    /// Other words people name it by, lowercase.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Names it had: a server installed under one of them is still this entry.
    #[serde(default)]
    pub was: Vec<String>,
    pub title: Text,
    pub description: Text,
    /// The day it was installed and called in Clio's jail, or (remote) checked against
    /// `source` (`YYYY-MM-DD`).
    pub verified: String,
    /// The vendor's page a remote entry was checked against.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub remote: Option<RemoteEntry>,
    #[serde(default)]
    pub package: String,
    #[serde(default)]
    pub version: String,
    /// The tarball's integrity: the registry must give exactly this.
    #[serde(default)]
    pub integrity: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub network: Vec<String>,
    #[serde(default)]
    pub reads: Vec<String>,
    #[serde(default)]
    pub writes: Vec<String>,
    #[serde(default)]
    pub secrets: Vec<Secret>,
    #[serde(default = "default_limits")]
    pub limits: Limits,
    /// The tools that only read: they start `free`.
    #[serde(default)]
    pub modes: Vec<String>,
    /// Tools that are the person's alone or call for care, by tool name.
    #[serde(default)]
    pub rules: BTreeMap<String, ToolRule>,
    /// It drives Clio's own Chromium.
    #[serde(default)]
    pub browser: bool,
    /// A round may call the tools `modes` names though it has no rules (S-71): the person chose
    /// to have rounds read it.
    #[serde(default)]
    pub round: bool,
}

impl Entry {
    /// The lockfile shipped for it.
    pub fn lock(&self) -> Option<&'static str> {
        LOCKS
            .iter()
            .find(|(p, _)| *p == self.package)
            .map(|(_, l)| *l)
    }

    /// S-84: whether a tool it names neither in `modes` nor in `rules` waits for the person under
    /// bypass (`UNLISTED_KEPT`): an entry with rules, or a vendor's server whose reads the catalog
    /// names (Docs, Sheets, Slides): what changes under it unseen may write into others' files.
    pub fn ruled(&self) -> bool {
        !self.rules.is_empty() || (self.remote.is_some() && !self.modes.is_empty())
    }

    /// Days since it was verified, on `today_days` (days since 1970-01-01).
    pub fn age_days(&self, today_days: i64) -> Option<i64> {
        let mut p = self.verified.splitn(3, '-').map(str::parse::<i64>);
        let (y, m, d) = (p.next()?.ok()?, p.next()?.ok()?, p.next()?.ok()?);
        Some(today_days - days_from_civil(y, m, d))
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// One platform's Chromium archive.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub url: String,
    pub sha256: String,
    /// The program inside the archive's one folder when it is not `chrome` there (macOS's is
    /// inside the app): the installer puts a `chrome` beside it that starts it.
    #[serde(default)]
    pub program: Option<String>,
}

/// The Chromium revision the catalog's `@playwright/mcp` asks for, per platform
/// (`linux-x64`, `linux-arm64`, `darwin-arm64`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Browser {
    pub revision: String,
    pub files: BTreeMap<String, File>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub browser: Browser,
    pub servers: Vec<Entry>,
}

/// The shipped catalog (its test holds that it reads).
pub fn catalog() -> Catalog {
    serde_json::from_str(CATALOG).unwrap_or(Catalog {
        browser: Browser {
            revision: String::new(),
            files: BTreeMap::new(),
        },
        servers: Vec::new(),
    })
}

pub fn entry(name: &str) -> Option<Entry> {
    catalog().servers.into_iter().find(|e| e.name == name)
}

/// The entry of `c` that `mcp_propose {catalog}` takes for `name`, in any case: the one named so,
/// else the one that lists it as an alias (`Jira` is `atlassian`). Never by a title, nor by a name
/// it had (`was`): `Notion` is the vendor's server, not `notion-local`.
pub fn asked_in(c: &Catalog, name: &str) -> Option<Entry> {
    let low = name.to_lowercase();
    let s = &c.servers;
    s.iter()
        .find(|e| e.name == low)
        .or_else(|| s.iter().find(|e| e.aliases.contains(&low)))
        .cloned()
}

/// The shipped catalog's entry asked for as `name` (`asked_in`).
pub fn asked(name: &str) -> Option<Entry> {
    asked_in(&catalog(), name)
}

/// The entries whose name, or a name they had (`was`), is `name`.
pub fn under(name: &str) -> Vec<Entry> {
    catalog()
        .servers
        .into_iter()
        .filter(|e| e.name == name || e.was.iter().any(|w| w == name))
        .collect()
}

/// The entries of family `name` (Google's servers), in the catalog's order.
pub fn family(name: &str) -> Vec<Entry> {
    catalog()
        .servers
        .into_iter()
        .filter(|e| {
            e.remote
                .as_ref()
                .and_then(|r| r.family.as_ref())
                .is_some_and(|f| f.name == name)
        })
        .collect()
}

/// An entry's own shape: a package pinned by hash, or a vendor's address with its sign-in (or
/// where its key is) pinned; never both.
pub fn check_entry(e: &Entry) -> Result<(), String> {
    if e.aliases
        .iter()
        .any(|a| a.is_empty() || *a != a.to_lowercase())
    {
        return Err("aliases: lowercase and not empty".into());
    }
    if e.modes.iter().any(String::is_empty)
        || e.rules.iter().any(|(tool, r)| {
            tool.is_empty()
                || r.forbid_args.iter().any(String::is_empty)
                || r.require_args
                    .iter()
                    .any(|(k, v)| k.is_empty() || v.is_empty())
        })
    {
        return Err("modes and rules: names and values, never empty".into());
    }
    // A tool for the person is never one that starts free.
    if e.rules
        .iter()
        .any(|(tool, r)| r.person && e.modes.contains(tool))
    {
        return Err("a tool for the person is not one that starts free".into());
    }
    let Some(r) = &e.remote else {
        if e.package.is_empty() || e.version.is_empty() || e.integrity.is_empty() {
            return Err("a package entry has its package, version and integrity".into());
        }
        return Ok(());
    };
    // Its tools are the vendor's: `modes` and `rules` name them, a package is not one.
    if !e.package.is_empty()
        || !e.version.is_empty()
        || !e.integrity.is_empty()
        || !e.args.is_empty()
        || !e.env.is_empty()
        || !e.network.is_empty()
        || !e.reads.is_empty()
        || !e.writes.is_empty()
        || !e.secrets.is_empty()
        || e.browser
    {
        return Err("a remote entry has its address and nothing of a package".into());
    }
    if !e.source.starts_with("https://") {
        return Err("source: the vendor's https page it was checked against".into());
    }
    let net = remote::check_url(&r.url, false)?;
    if let Some(f) = &r.family
        && (r.auth != RemoteAuth::Oauth
            || f.name.is_empty()
            || f.scopes.is_empty()
            || f.scopes
                .iter()
                .any(|s| s.is_empty() || s.contains(char::is_whitespace))
            || f.profile.is_some()
            || f.account.is_some())
    {
        return Err("family: an oauth entry's, with its scopes, and no profile or account".into());
    }
    match &r.auth {
        RemoteAuth::Oauth
            if !r.sign_in_hosts.is_empty()
                && r.sign_in_hosts
                    .iter()
                    .all(|h| !h.contains(':') && remote::public(h)) =>
        {
            Ok(())
        }
        RemoteAuth::Bearer | RemoteAuth::Header { .. } if r.sign_in_hosts.is_empty() => {
            match &r.where_ {
                Some(w) if !w.en.is_empty() && !w.es.is_empty() => {
                    // The chat's box shows a request's why whole up to 200 characters, under
                    // the longest name the server may be installed as.
                    let name = std::iter::once(&e.name)
                        .chain(&e.was)
                        .max_by_key(|n| n.chars().count())
                        .unwrap_or(&e.name);
                    if key_why(name, crate::services::host_of(&net), Some(w))
                        .chars()
                        .count()
                        > 200
                    {
                        return Err("where: too long for the key's box".into());
                    }
                    Ok(())
                }
                _ => Err(
                    "where: a key's entry says where the person gets it, in both languages".into(),
                ),
            }
        }
        _ => Err("remote: oauth with its sign-in hosts, or bearer or header with where".into()),
    }
}

/// The catalog's names, each with its aliases (`atlassian (jira, confluence)`), for a message.
pub fn names() -> String {
    catalog()
        .servers
        .iter()
        .map(|e| match e.aliases.as_slice() {
            [] => e.name.clone(),
            a => format!("{} ({})", e.name, a.join(", ")),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Clio's Chromium of the catalog's revision: `<data>/browsers/chromium-<revision>`, beside
/// `<data>/mcp` (`root`). Only Clio's `clio` writes it.
pub fn browser_dir(root: &Path) -> PathBuf {
    root.parent()
        .unwrap_or(root)
        .join("browsers")
        .join(format!("chromium-{}", catalog().browser.revision))
}

/// The manifest `e` stands for, with Clio's browser folder (beside `root`, `<data>/mcp`) in place.
/// A remote entry's is the one a proposal of its address makes before its first look: an OAuth
/// server's way in is `None` until the look says there is a sign-in.
pub fn manifest(e: &Entry, root: &Path) -> Manifest {
    let b = browser_dir(root).display().to_string();
    let fill = |v: &[String]| -> Vec<String> { v.iter().map(|s| s.replace(BROWSER, &b)).collect() };
    let mut m = Manifest {
        name: e.name.clone(),
        description: e.description.en.clone(),
        package: e.package.clone(),
        version: e.version.clone(),
        args: fill(&e.args),
        env: e.env.clone(),
        network: e.network.clone(),
        secrets: e
            .secrets
            .iter()
            .map(|s| SecretUse {
                name: s.name.clone(),
                env: s.env.clone(),
                host: s.host.clone(),
            })
            .collect(),
        reads: fill(&e.reads),
        writes: fill(&e.writes),
        limits: e.limits,
        remote: None,
    };
    if let Some(r) = &e.remote {
        m.network = remote::network_of(&r.url).into_iter().collect();
        m.remote = Some(crate::mcp::Remote {
            url: r.url.clone(),
            auth: match r.auth {
                RemoteAuth::Oauth => RemoteAuth::None,
                _ => r.auth.clone(),
            },
            oauth: None,
            client_id: None,
            callback_port: None,
            family: r.family.clone(),
        });
    }
    m
}

/// Whether what a first look found of `e`'s sign-in (`oauth`) is what `e` pins: an OAuth entry's
/// every sign-in host is one of its own; any other entry has no sign-in.
pub fn signs_in_as_pinned(e: &Entry, oauth: Option<&serde_json::Value>) -> bool {
    match e.remote.as_ref() {
        Some(r) if r.auth == RemoteAuth::Oauth => {
            oauth.and_then(|o| o["hosts"].as_array()).is_some_and(|h| {
                !h.is_empty()
                    && h.iter().all(|x| {
                        x.as_str()
                            .is_some_and(|x| r.sign_in_hosts.iter().any(|p| p == x))
                    })
            })
        }
        _ => oauth.is_none(),
    }
}

/// The entry of `c` that `m` is installed as, named as installed (its name or a name it had):
/// only then do its integrity and modes apply. A remote OAuth server is it only after its first
/// look, with the sign-in the entry pins; what that look adds is not compared.
pub fn of_in(c: &Catalog, m: &Manifest, root: &Path) -> Option<Entry> {
    let aside = |m: &Manifest| {
        let mut m = m.clone();
        if let Some(r) = &mut m.remote {
            r.auth = RemoteAuth::None;
            r.oauth = None;
            if let Some(f) = &mut r.family {
                (f.profile, f.account) = (None, None);
            }
        }
        m
    };
    let base = base_name(m).to_owned();
    c.servers
        .iter()
        .filter(|e| e.name == base || e.was.contains(&base))
        .map(|e| Entry {
            name: m.name.clone(),
            ..e.clone()
        })
        .find(|e| match (&e.remote, &m.remote) {
            (Some(r), Some(mr)) if r.auth == RemoteAuth::Oauth => {
                mr.auth == RemoteAuth::Oauth
                    && signs_in_as_pinned(e, mr.oauth.as_ref())
                    && aside(&manifest(e, root)) == aside(m)
            }
            _ => manifest(e, root) == *m,
        })
}

/// The shipped catalog's entry `m` is installed as (`of_in`).
pub fn of(m: &Manifest, root: &Path) -> Option<Entry> {
    of_in(&catalog(), m, root)
}

/// The entry whose `modes` say what reads in server `m`, whose tarball is `integrity`: the one it
/// is (`of`), else the package entry it equals but for its name, description and limits (installed
/// by hand, before the catalog had it): the same code, with the same hosts, secrets, files and
/// settings. Only what reads is taken from it. A remote server has no integrity to compare: only
/// `of` finds it.
pub fn reads_for(m: &Manifest, integrity: &str, root: &Path) -> Option<Entry> {
    of(m, root).or_else(|| {
        catalog().servers.into_iter().find(|e| {
            let as_named = Manifest {
                name: m.name.clone(),
                description: m.description.clone(),
                limits: m.limits,
                ..manifest(e, root)
            };
            e.remote.is_none() && e.integrity == integrity && as_named == *m
        })
    })
}

/// `reads_for` of installed server `m`: its state holds the integrity it was installed with.
pub fn installed_reads(m: &Manifest, root: &Path) -> Option<Entry> {
    let st = crate::mcp::load_state(root, &m.name);
    reads_for(m, st.as_ref().map_or("", |s| &s.integrity), root)
}

/// The entry whose rules apply to `m`: the one it is (`of`), else the entry of its package, or the
/// one at the host of its address (a server added by hand at Gmail's address, or installed before
/// the catalog reworded its entry). Rules only tighten, so they need no exact match, and reach
/// every server something is freed in; what frees (`modes`, the round, the migrations) needs
/// `reads_for`.
pub fn rules_for(m: &Manifest, root: &Path) -> Option<Entry> {
    of(m, root).or_else(|| {
        let Some(r) = &m.remote else {
            let mut all = catalog().servers.into_iter();
            return all.find(|e| e.remote.is_none() && e.package == m.package);
        };
        let host = remote::network_of(&r.url)?;
        catalog().servers.into_iter().find(|e| {
            e.remote
                .as_ref()
                .and_then(|r| remote::network_of(&r.url))
                .is_some_and(|h| h.eq_ignore_ascii_case(&host))
        })
    })
}

/// The entry pending proposal `p` is exactly, under the name it is marked with (`catalog`), its
/// whole manifest compared: never a look-alike, nor one found under a name it had. What the
/// person's word may add, and what `mcp_propose` tells the model so.
pub fn proposed(p: &crate::pending::Pending, root: &Path) -> Option<Entry> {
    let e = entry(p.args["catalog"].as_str()?)?;
    let (_, _, m, _) = crate::pending::mcp_of(p)?;
    let m: Manifest = serde_json::from_str(m).ok()?;
    let of = of(&m, root)?;
    let mut listed = manifest(&of, root);
    listed.name.clone_from(&e.name);
    (base_name(&m) == e.name && listed == manifest(&e, root)).then_some(e)
}

/// The catalog entry's own name of server `m`: without its profile (`gmail-trabajo` is `gmail`).
pub fn base_name(m: &Manifest) -> &str {
    m.remote
        .as_ref()
        .and_then(|r| r.family.as_ref())
        .and_then(|f| f.profile.as_deref())
        .and_then(|p| m.name.strip_suffix(p)?.strip_suffix('-'))
        .unwrap_or(&m.name)
}

/// The entry of `c` that installed server `m` belongs to, named as installed: the one it is
/// (`of_in`), else the package entry under its name or a name it had with its package (an
/// install behind the catalog's version). What `clio mcp add <its name>` updates.
pub fn for_installed_in(c: &Catalog, m: &Manifest, root: &Path) -> Option<Entry> {
    of_in(c, m, root).or_else(|| {
        c.servers
            .iter()
            .find(|e| {
                e.remote.is_none()
                    && e.package == m.package
                    && (e.name == m.name || e.was.contains(&m.name))
            })
            .map(|e| Entry {
                name: m.name.clone(),
                ..e.clone()
            })
    })
}

/// The shipped catalog's entry installed server `m` belongs to (`for_installed_in`).
pub fn for_installed(m: &Manifest, root: &Path) -> Option<Entry> {
    for_installed_in(&catalog(), m, root)
}

/// `text`'s words, lowercase and without accents: runs of letters and digits.
pub fn words(text: &str) -> Vec<String> {
    let folded: String = text
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'ē' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'ū' => 'u',
            'ý' | 'ÿ' => 'y',
            c => c,
        })
        .collect();
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Where in words `t` `e` is named (start, length): its name, `title.en`, `title.es` or an alias.
fn spans(e: &Entry, t: &[String]) -> Vec<(usize, usize)> {
    [&e.name, &e.title.en, &e.title.es]
        .into_iter()
        .chain(&e.aliases)
        .map(|p| words(p))
        .filter(|p| !p.is_empty())
        .flat_map(|p| {
            t.windows(p.len())
                .enumerate()
                .filter(|(_, w)| *w == p.as_slice())
                .map(|(i, _)| (i, p.len()))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Whether `text` names `e` (`named_in`), among the entries `all`.
fn named_among(all: &[Entry], e: &Entry, text: &str) -> bool {
    let t = words(text);
    // A longer name of another entry that holds it is that entry's ("notion-local", "Notion
    // (paquete local)" never name `notion`).
    let longer: Vec<(usize, usize)> = all
        .iter()
        .filter(|o| o.name != e.name)
        .flat_map(|o| spans(o, &t))
        .collect();
    spans(e, &t).into_iter().any(|(s, n)| {
        !longer
            .iter()
            .any(|&(ls, ln)| ln > n && ls <= s && s + n <= ls + ln)
    })
}

/// Whether `text` names `e`: its name, `title.en`, `title.es` or an alias appears in it as whole
/// words in a row, ignoring case and accents, and not as a part of a longer name of another
/// entry. Never a name it had (`was`): an old name is not a way to ask for it.
pub fn named_in(e: &Entry, text: &str) -> bool {
    named_among(&catalog().servers, e, text)
}

/// What the person's box says a remote server's key is for (`where`: its entry's, when the
/// catalog has it): Clio's words and the catalog's only.
pub fn key_why(server: &str, host: &str, where_: Option<&Text>) -> String {
    let why = format!(
        "The remote MCP server «{server}» needs its key to turn on: it is sent only to {host}, never shown to Clio's model."
    );
    match where_ {
        Some(w) => format!("{why} {}", w.en),
        None => why,
    }
}

/// How the record of a catalog server off for a token not in the vault starts: a call of it, or
/// the person's yes to it in the chat, asks the person for the token (one request a secret).
pub const OFF_TOKEN: &str = "off: waiting for its token";
/// How it starts once the person declined that token: nothing asks for it again.
pub const OFF_DECLINED: &str = "off: you declined its token";

/// Why `e` is off while `missing` (its secrets' names) are not in the vault.
pub fn off_waiting(e: &Entry, missing: &[&str]) -> String {
    format!(
        "{OFF_TOKEN} {} (the chat asks for it; clio mcp add {} too)",
        missing.join(", "),
        e.name
    )
}

/// Why `e` is off once the person declined `names`.
pub fn off_declined(e: &Entry, names: &[&str]) -> String {
    format!(
        "{OFF_DECLINED} {} (clio mcp add {} or clio setup asks for it again)",
        names.join(", "),
        e.name
    )
}

/// What the person's box says the token of `e` is for: the catalog's words only.
pub fn token_why(e: &Entry, s: &Secret) -> String {
    format!("{} needs it to turn on. {}", e.title.en, s.where_.en)
}

/// The model's one line when a call reached `server`, off for its token, and the person is asked.
pub fn token_asked(server: &str) -> String {
    format!(
        "«{server}» is off until the person gives its token: Clio asks them for it in the chat when this turn ends. Do not ask them yourself; go on with the rest without it. Once they type it the server turns on, and calling it again works."
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A catalog of one remote server that signs in, one with a key, and one package that was
    /// named `old` before.
    const TEST: &str = r#"{
      "browser": {"revision": "1", "files": {}},
      "servers": [
        {"name": "notes", "aliases": ["notas"],
         "title": {"en": "Notes", "es": "Notas"},
         "description": {"en": "The notes vendor's own server: reads and edits notes.", "es": "El servidor del proveedor de notas: lee y edita notas."},
         "verified": "2026-11-30", "source": "https://example.com/docs/mcp",
         "remote": {"url": "https://mcp.example.com/mcp", "auth": {"kind": "oauth"},
                    "sign_in_hosts": ["auth.example.com"]}},
        {"name": "keys",
         "title": {"en": "Keys", "es": "Llaves"},
         "description": {"en": "The keys vendor's own server: reads your key ring.", "es": "El servidor del proveedor de llaves: lee tu llavero."},
         "verified": "2026-11-30", "source": "https://keys.example.com/docs",
         "remote": {"url": "https://keys.example.com/mcp", "auth": {"kind": "bearer"},
                    "where": {"en": "keys.example.com/settings: copy your API key.", "es": "keys.example.com/settings: copia tu API key."}}},
        {"name": "pkg", "was": ["old"],
         "title": {"en": "A package", "es": "Un paquete"},
         "description": {"en": "A package server that reaches one host.", "es": "Un servidor de paquete que llega a un host."},
         "verified": "2026-11-30", "package": "pkg-mcp", "version": "1.0.0",
         "integrity": "sha512-QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo=",
         "network": ["api.example.com"], "secrets": [],
         "limits": {"cpu_percent": 50, "memory_mb": 1536, "seconds": 120}}
      ]
    }"#;

    fn test_catalog() -> Catalog {
        serde_json::from_str(TEST).unwrap()
    }

    fn named(c: &Catalog, name: &str) -> Entry {
        c.servers.iter().find(|e| e.name == name).unwrap().clone()
    }

    /// What a first look of an OAuth entry keeps, in the shape `remote::check_oauth` accepts.
    fn looked(mut m: Manifest, hosts: &[&str]) -> Manifest {
        let r = m.remote.as_mut().unwrap();
        r.auth = crate::mcp::RemoteAuth::Oauth;
        let (first, last) = (hosts[0], hosts[hosts.len() - 1]);
        r.oauth = Some(serde_json::json!({
            "issuer": format!("https://{first}"),
            "authorization_endpoint": format!("https://{first}/authorize"),
            "token_endpoint": format!("https://{last}/token"),
            "registration_endpoint": format!("https://{first}/register"),
            "scopes": ["tools"],
            "hosts": hosts,
            "discovery": {"authorizationServerUrl": format!("https://{first}")},
        }));
        m
    }

    const ROOT: &str = "/home/someone/.local/share/clio/mcp";

    // S-70: a remote entry stands for the manifest a person's own proposal of that address
    // makes before its first look: its address, its host alone, nothing of a package.
    #[test]
    fn a_remote_entry_reads_and_stands_for_a_remote_manifest() {
        let c = test_catalog();
        let root = Path::new(ROOT);
        for e in &c.servers {
            check_entry(e).unwrap_or_else(|why| panic!("{}: {why}", e.name));
            crate::mcp::check(&manifest(e, root)).unwrap_or_else(|why| panic!("{}: {why}", e.name));
        }
        let m = manifest(&named(&c, "notes"), root);
        let r = m.remote.as_ref().unwrap();
        assert_eq!(r.url, "https://mcp.example.com/mcp");
        // Before the look says there is a sign-in, the way in is none.
        assert_eq!(r.auth, crate::mcp::RemoteAuth::None);
        assert!(r.oauth.is_none() && r.client_id.is_none() && r.callback_port.is_none());
        assert_eq!(m.network, ["mcp.example.com"]);
        assert!(m.package.is_empty() && m.version.is_empty());
        assert_eq!(m.limits, crate::mcp::DEFAULT_LIMITS);
        // A key entry declares its way in, as a person's proposal with bearer does.
        let k = manifest(&named(&c, "keys"), root);
        assert_eq!(k.remote.unwrap().auth, crate::mcp::RemoteAuth::Bearer);
        assert_eq!(k.network, ["keys.example.com"]);
    }

    // S-70: an installed remote server is the catalog's only when its address is the entry's and
    // every host its first look found to sign in is one the entry pins.
    #[test]
    fn a_remote_entry_is_the_catalogs_after_its_first_look_only_with_its_pinned_sign_in() {
        let c = test_catalog();
        let root = Path::new(ROOT);
        let of = |m: &Manifest| of_in(&c, m, root).map(|e| e.name);
        let before = manifest(&named(&c, "notes"), root);
        let pinned = looked(before.clone(), &["auth.example.com"]);
        crate::mcp::check(&pinned).unwrap();
        assert_eq!(of(&pinned).as_deref(), Some("notes"));
        // Not installed as the catalog has it before its look.
        assert_eq!(of(&before), None);
        assert_eq!(
            of(&looked(
                before.clone(),
                &["auth.example.com", "evil.example.org"]
            )),
            None
        );
        let mut none = pinned.clone();
        none.remote.as_mut().unwrap().oauth = None;
        assert_eq!(of(&none), None);
        let mut no_way = pinned.clone();
        no_way.remote.as_mut().unwrap().auth = crate::mcp::RemoteAuth::None;
        assert_eq!(of(&no_way), None);
        let mut moved = pinned.clone();
        moved.remote.as_mut().unwrap().url = "https://mcp.example.com/other".into();
        assert_eq!(of(&moved), None);
        let mut client = pinned.clone();
        client.remote.as_mut().unwrap().client_id = Some("mine".into());
        assert_eq!(of(&client), None);
        // A key entry is the catalog's as it is, and never with a sign-in.
        let k = manifest(&named(&c, "keys"), root);
        assert_eq!(of(&k).as_deref(), Some("keys"));
        let mut signed = k.clone();
        signed.remote.as_mut().unwrap().oauth = Some(serde_json::json!({"hosts": []}));
        assert_eq!(of(&signed), None);
        let keys = named(&c, "keys");
        assert!(signs_in_as_pinned(&keys, None));
        let o = pinned.remote.as_ref().unwrap().oauth.as_ref();
        assert!(!signs_in_as_pinned(&keys, o));
    }

    // S-70: the person names an entry by its name, its title or an alias, as whole words, in any
    // case and with or without accents; a negation or an address that holds the name still names
    // it (what code cannot tell). A name an entry had (`was`) is not a way to ask for it, and a
    // name inside a longer name of another entry is that entry's.
    #[test]
    fn the_word_match_folds_case_and_accents_and_keeps_word_edges() {
        let entries: Vec<Entry> = serde_json::from_str(
            r#"[
              {"name": "notion", "title": {"en": "Notion", "es": "Notion"},
               "description": {"en": "x", "es": "x"}, "verified": "2026-11-30"},
              {"name": "atlassian", "aliases": ["jira", "confluence"],
               "title": {"en": "Atlassian (Jira and Confluence)", "es": "Atlassian (Jira y Confluence)"},
               "description": {"en": "x", "es": "x"}, "verified": "2026-11-30"},
              {"name": "notion-local", "was": ["notion"],
               "title": {"en": "Notion (local package)", "es": "Notion (paquete local)"},
               "description": {"en": "x", "es": "x"}, "verified": "2026-11-30"}
            ]"#,
        )
        .unwrap();
        let (notion, atlassian, local) = (&entries[0], &entries[1], &entries[2]);
        let named_in = |e: &Entry, t: &str| named_among(&entries, e, t);
        for t in [
            "Instala el MCP de Notion",
            "NOTION",
            "Notión",
            "noti\u{301}on",
            "Notion's",
            "conecta-notion",
            "https://www.notion.so/x",
            "no instales Notion",
        ] {
            assert!(named_in(notion, t), "{t}");
        }
        for t in ["notional", "notionapp", "", "jir a"] {
            assert!(!named_in(notion, t), "{t}");
            assert!(!named_in(atlassian, t), "{t}");
        }
        for t in ["quiero usar jira", "Confluence, porfa", "conecta Atlassian"] {
            assert!(named_in(atlassian, t), "{t}");
        }
        for t in [
            "notion local",
            "instala notion-local",
            "Notion (paquete local)",
        ] {
            assert!(named_in(local, t), "{t}");
        }
        for t in ["notion", "Instala el MCP de Notion", "local"] {
            assert!(!named_in(local, t), "{t}");
        }
        // A hyphenated name is one: the local package's name or title never names the vendor's
        // server, and "notion, local" reads as the local one's name (punctuation is no word).
        for t in [
            "instala notion-local",
            "Notion (paquete local)",
            "Notion (local package)",
            "notion, local",
        ] {
            assert!(named_in(local, t), "{t}");
            assert!(!named_in(notion, t), "{t}");
        }
        assert!(named_in(notion, "notion y notion-local"), "both are named");
        assert!(named_in(local, "notion y notion-local"), "both are named");
        // The shipped list holds the same pair.
        let (n, l) = (entry("notion").unwrap(), entry("notion-local").unwrap());
        assert!(super::named_in(&l, "instala notion-local"));
        assert!(!super::named_in(&n, "instala notion-local"));
        assert!(super::named_in(&n, "instala el MCP de Notion"));
    }

    // An installed server keeps its name when its entry is renamed: the entry it had is found
    // under that name, and named as installed.
    #[test]
    fn an_entry_is_recognised_under_a_name_it_had_and_named_as_installed() {
        let c = test_catalog();
        let root = Path::new(ROOT);
        let mut m = manifest(&named(&c, "pkg"), root);
        assert_eq!(of_in(&c, &m, root).map(|e| e.name).as_deref(), Some("pkg"));
        m.name = "old".into();
        let e = of_in(&c, &m, root).unwrap();
        assert_eq!((e.name.as_str(), e.package.as_str()), ("old", "pkg-mcp"));
        m.name = "other".into();
        assert!(of_in(&c, &m, root).is_none());
    }

    // A machine that installed Notion's package as `notion` keeps it as the catalog's entry
    // `notion-local`, under its old name: its token, its free tools and its verified tree. The
    // manifest is the one v0.10.0 installed (its entry, taken from that tag): what identifies an
    // install (its description too) never changes for an entry machines already have.
    #[test]
    fn an_old_notion_install_is_still_the_local_package() {
        let root = Path::new(ROOT);
        let local = entry("notion-local").unwrap();
        assert_eq!(
            local.lock(),
            Some(include_str!("../../../mcp/locks/notion-local.json"))
        );
        let shipped: Entry =
            serde_json::from_str(include_str!("../tests/fixtures/notion-0.10.0.json")).unwrap();
        let m = manifest(&shipped, root);
        assert_eq!(m.name, "notion");
        let e = of(&m, root).unwrap();
        assert_eq!(e.name, "notion");
        assert_eq!(e.secrets[0].name, "notion-token");
        assert!(e.lock().is_some());
        assert!(!e.modes.is_empty());
    }

    // A package installed under a name its entry had, behind the catalog's version, is still that
    // entry under that name (so `clio mcp add old` updates it), even when a remote entry now has
    // the name; another package, or a remote server at another address, is not.
    #[test]
    fn an_old_install_behind_the_catalog_is_its_package_entry_under_its_name() {
        let mut c = test_catalog();
        let root = Path::new(ROOT);
        let pkg = named(&c, "pkg");
        let mut m = manifest(&pkg, root);
        m.name = "old".into();
        m.version = "0.9.0".into();
        let e = for_installed_in(&c, &m, root).unwrap();
        assert_eq!(
            (e.name.as_str(), e.package.as_str(), e.version.as_str()),
            ("old", "pkg-mcp", "1.0.0")
        );
        let mut other = m.clone();
        other.package = "other-mcp".into();
        assert!(for_installed_in(&c, &other, root).is_none());
        // A remote entry named `old` now, first in the list: the package install stays the
        // package's.
        let mut remote = named(&c, "notes");
        remote.name = "old".into();
        c.servers.insert(0, remote.clone());
        assert_eq!(
            for_installed_in(&c, &m, root).map(|e| e.package),
            Some("pkg-mcp".into())
        );
        // A remote server of the person's own under that name is not the catalog's remote entry.
        let mut own = manifest(&remote, root);
        own.remote.as_mut().unwrap().url = "https://mine.example.org/mcp".into();
        assert!(for_installed_in(&c, &own, root).is_none());
    }

    // S-70: an entry is a package pinned by hash or a vendor's address with its sign-in pinned,
    // never both, never neither.
    #[test]
    fn an_entry_is_a_package_or_an_address_never_both() {
        let c = test_catalog();
        let (notes, keys, pkg) = (named(&c, "notes"), named(&c, "keys"), named(&c, "pkg"));
        let refused = |e: &Entry| check_entry(e).is_err();
        let mut both = pkg.clone();
        both.remote = notes.remote.clone();
        assert!(refused(&both));
        let mut neither = pkg.clone();
        neither.package.clear();
        assert!(refused(&neither));
        let mut no_hosts = notes.clone();
        no_hosts.remote.as_mut().unwrap().sign_in_hosts.clear();
        assert!(refused(&no_hosts));
        let mut no_where = keys.clone();
        no_where.remote.as_mut().unwrap().where_ = None;
        assert!(refused(&no_where));
        // A remote entry may name the tools that read (S-84): its tools are the vendor's.
        let mut modes = notes.clone();
        modes.modes = vec!["read".into()];
        assert!(!refused(&modes));
        let mut http = notes.clone();
        http.remote.as_mut().unwrap().url = "http://mcp.example.com/mcp".into();
        assert!(refused(&http));
    }

    // S-70: each shape an entry cannot hold is refused on its own.
    #[test]
    fn an_entry_holds_only_what_its_kind_holds() {
        let c = test_catalog();
        let (notes, keys) = (named(&c, "notes"), named(&c, "keys"));
        let refused = |e: &Entry| check_entry(e).is_err();
        let edit = |e: &Entry, f: &dyn Fn(&mut Entry)| {
            let mut e = e.clone();
            f(&mut e);
            e
        };
        assert!(!refused(&notes) && !refused(&keys));
        assert!(refused(&edit(&notes, &|e| e.aliases = vec!["Notas".into()])));
        assert!(refused(&edit(&notes, &|e| e.aliases = vec![String::new()])));
        assert!(refused(&edit(&notes, &|e| e.package = "pkg-mcp".into())));
        assert!(refused(&edit(&notes, &|e| e.browser = true)));
        let secret = Secret {
            name: "k".into(),
            env: "K".into(),
            host: "keys.example.com".into(),
            where_: keys.remote.as_ref().unwrap().where_.clone().unwrap(),
        };
        assert!(refused(&edit(&keys, &|e| e.secrets = vec![secret.clone()])));
        assert!(refused(
            &edit(&notes, &|e| e.network = vec!["mcp.example.com".into()])
        ));
        assert!(refused(&edit(&notes, &|e| e.args = vec!["--x".into()])));
        assert!(refused(
            &edit(&notes, &|e| e.source = "http://example.com/docs/mcp".into())
        ));
        let auth = |a: RemoteAuth| {
            move |e: &mut Entry| {
                let r = e.remote.as_mut().unwrap();
                r.auth = a.clone();
                r.sign_in_hosts.clear();
            }
        };
        assert!(refused(&edit(&keys, &auth(RemoteAuth::None))));
        assert!(refused(&edit(&keys, &auth(RemoteAuth::Url))));
        // A sign-in host with a port never equals a host a look reports.
        let port = |e: &mut Entry| {
            e.remote.as_mut().unwrap().sign_in_hosts = vec!["auth.example.com:8443".into()]
        };
        assert!(refused(&edit(&notes, &port)));
        // The key's box holds 200 characters, with the longest name the server may be installed
        // under.
        let fits = "x".repeat(200 - key_why("keys", "keys.example.com", None).chars().count() - 1);
        let long =
            |e: &mut Entry| e.remote.as_mut().unwrap().where_.as_mut().unwrap().en = fits.clone();
        assert!(!refused(&edit(&keys, &long)));
        assert!(refused(&edit(&keys, &|e| {
            long(e);
            e.remote
                .as_mut()
                .unwrap()
                .where_
                .as_mut()
                .unwrap()
                .en
                .push('x');
        })));
        assert!(refused(&edit(&keys, &|e| {
            long(e);
            e.was = vec!["keys2".into()];
        })));
    }

    // S-70: `mcp_propose {catalog}` takes an entry's name or an alias, in any case; never a title
    // nor a name the entry had (`was`).
    #[test]
    fn a_proposal_asks_for_an_entry_by_its_name_or_an_alias_only() {
        let c = test_catalog();
        let name = |n: &str| asked_in(&c, n).map(|e| e.name);
        for (asked, is) in [
            ("notes", "notes"),
            ("Notes", "notes"),
            ("notas", "notes"),
            ("NoTaS", "notes"),
            ("pkg", "pkg"),
            ("PKG", "pkg"),
        ] {
            assert_eq!(name(asked).as_deref(), Some(is), "{asked}");
        }
        for not in [
            "old",
            "OLD",
            "Llaves",
            "A package",
            "Un paquete",
            "Notes (x)",
            "",
        ] {
            assert_eq!(name(not), None, "{not}");
        }
    }

    // S-70: the shipped list's remote entries are the vendors' own servers that Clio signs in to
    // by herself (or with a key the person pastes): Notion's among them, one word names one entry,
    // and each sign-in is on the vendor's own domain.
    #[test]
    fn the_verified_list_follows_its_rule() {
        let c = catalog();
        let remote: Vec<&Entry> = c.servers.iter().filter(|e| e.remote.is_some()).collect();
        assert!(!remote.is_empty());
        let notion = remote.iter().find(|e| e.name == "notion").unwrap();
        assert_eq!(notion.remote.as_ref().unwrap().auth, RemoteAuth::Oauth);
        // Names and aliases are the words that name an entry: each names one. A name an entry had
        // (`was`) is another entry's only as its name (`notion-local` was `notion`).
        let mut words = std::collections::HashSet::new();
        for e in &c.servers {
            for w in std::iter::once(&e.name).chain(&e.aliases) {
                assert!(words.insert(w.clone()), "{w} names two entries");
            }
        }
        let mut was = std::collections::HashSet::new();
        for e in &c.servers {
            for w in &e.was {
                assert!(was.insert(w.clone()) && *w != e.name, "{w}");
                assert!(!c.servers.iter().any(|o| o.aliases.contains(w)), "{w}");
            }
        }
        // The last two labels of a host: its domain, for the vendors listed.
        let domain = |h: &str| {
            let l: Vec<&str> = h.rsplitn(3, '.').take(2).collect();
            format!("{}.{}", l[1], l[0])
        };
        let host = |u: &str| remote::network_of(u).unwrap();
        for e in remote {
            let r = e.remote.as_ref().unwrap();
            let own = [domain(&host(&r.url)), domain(&host(&e.source))];
            for h in &r.sign_in_hosts {
                assert!(
                    own.iter().any(|d| h == d || h.ends_with(&format!(".{d}"))),
                    "{}: {h}",
                    e.name
                );
            }
            // A key's box ends with where the person gets it.
            if let Some(w) = &r.where_ {
                let net = remote::network_of(&r.url).unwrap();
                assert!(
                    key_why(&e.name, &net, Some(w)).ends_with(&w.en),
                    "{}",
                    e.name
                );
            }
        }
    }

    // S-70: every entry of the shipped catalog is a manifest the tool host accepts (names, exact
    // versions, hosts, secrets, limits, the any-host rule), with a sha512 integrity, modes that
    // name tools, and a Chromium pinned by SHA-256 for each Linux processor. The network is not
    // reached: what an entry says was verified by installing and calling it in the jail.
    #[test]
    fn the_shipped_catalog_holds_only_manifests_clio_accepts() {
        let c: Catalog = serde_json::from_str(CATALOG).unwrap();
        assert!(!c.servers.is_empty());
        let root = Path::new("/home/someone/.local/share/clio/mcp");
        let mut seen = std::collections::HashSet::new();
        for e in &c.servers {
            assert!(seen.insert(e.name.clone()), "{} twice", e.name);
            let m = manifest(e, root);
            crate::mcp::check(&m).unwrap_or_else(|why| panic!("{}: {why}", e.name));
            let home = Path::new("/home/someone");
            crate::mcp::check_paths(&m, home, &[home.join(".local/share/clio")], root)
                .unwrap_or_else(|why| panic!("{}: {why}", e.name));
            check_entry(e).unwrap_or_else(|why| panic!("{}: {why}", e.name));
            assert!(e.age_days(0).is_some_and(|d| d < 0), "{}", e.name);
            if e.remote.is_none() {
                // Its lockfile is the tree of exactly this package and version.
                let lock: serde_json::Value = serde_json::from_str(e.lock().unwrap()).unwrap();
                let top = &lock["packages"][format!("node_modules/{}", e.package)];
                assert_eq!(top["version"], e.version.as_str(), "{}", e.name);
                assert_eq!(top["integrity"], e.integrity.as_str(), "{}", e.name);
                assert_eq!(
                    lock["packages"][""]["dependencies"][&e.package],
                    e.version.as_str()
                );
                assert!(crate::mcp::exact_version(&e.version), "{}", e.name);
                assert!(e.integrity.starts_with("sha512-") && e.integrity.len() > 80);
            }
            assert!(e.modes.iter().all(|t| !t.is_empty()), "{}", e.name);
            for t in [&e.title, &e.description] {
                assert!(!t.en.is_empty() && !t.es.is_empty(), "{}", e.name);
            }
            for s in &e.secrets {
                assert!(!s.where_.en.is_empty() && !s.where_.es.is_empty());
                // The chat's box shows a request's why whole up to 200 characters.
                assert!(token_why(e, s).chars().count() <= 200, "{}", e.name);
            }
            // A placeholder left over would reach the server as text.
            assert!(!crate::mcp::compose(&m).contains(BROWSER), "{}", e.name);
            let name = |m: &Manifest| of(m, root).map(|x| x.name);
            match e.remote.as_ref().map(|r| (&r.auth, &r.sign_in_hosts)) {
                Some((crate::mcp::RemoteAuth::Oauth, hosts)) => {
                    // The catalog's once its first look found the sign-in it pins, and only then.
                    let hosts: Vec<&str> = hosts.iter().map(String::as_str).collect();
                    assert_eq!(name(&m), None, "{}", e.name);
                    let pinned = looked(m.clone(), &hosts);
                    assert_eq!(name(&pinned), Some(e.name.clone()));
                    let outside = looked(m.clone(), &[&hosts[..], &["evil.example.org"]].concat());
                    assert_eq!(name(&outside), None, "{}", e.name);
                }
                _ => assert_eq!(name(&m), Some(e.name.clone())),
            }
            if e.browser {
                assert!(m.reads.contains(&browser_dir(root).display().to_string()));
            }
        }
        assert!(c.browser.revision.bytes().all(|b| b.is_ascii_digit()));
        for p in ["linux-x64", "linux-arm64", "darwin-arm64"] {
            let f = &c.browser.files[p];
            assert!(
                f.url.starts_with("https://cdn.playwright.dev/"),
                "{}",
                f.url
            );
            assert!(f.sha256.len() == 64 && f.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        // A catalog's modes free the tools it names; every other tool asks unless the server
        // itself says it only reads.
        let tool = |name: &str, read_only: bool| crate::mcp::Tool {
            name: name.into(),
            description: String::new(),
            schema: serde_json::json!({"type": "object"}),
            read_only,
            mode: crate::mcp::Mode::Ask,
            flagged: true,
            ..Default::default()
        };
        let modes: Vec<_> = crate::mcp::first_modes(
            vec![
                tool("snap", false),
                tool("click", false),
                tool("list", true),
            ],
            &["snap".to_owned()],
            &Default::default(),
        )
        .into_iter()
        .map(|t| (t.mode, t.flagged))
        .collect();
        use crate::mcp::Mode::{Ask, Free};
        assert_eq!(modes, [(Free, false), (Ask, false), (Ask, false)]);
        // 2026-11-19 is day 20776; 12 weeks later is old.
        let mut e = c.servers[0].clone();
        e.verified = "2026-11-19".into();
        assert_eq!(e.age_days(20_776 + 84), Some(84));
        e.verified = "19-11-2026x".into();
        assert_eq!(e.age_days(0), None);
        assert_eq!(
            browser_dir(root),
            Path::new("/home/someone/.local/share/clio/browsers")
                .join(format!("chromium-{}", c.browser.revision))
        );
    }

    // Google's servers sign in together (one client, one sign-in per profile), with the scopes
    // their tools need pinned here, never full mail access.
    #[test]
    fn google_family_has_seven_members_with_pinned_scopes() {
        let g = family("google");
        let mut names: Vec<_> = g.iter().map(|e| e.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "gmail",
                "google-calendar",
                "google-chat",
                "google-docs",
                "google-drive",
                "google-sheets",
                "google-slides"
            ]
        );
        for e in &g {
            let r = e.remote.as_ref().unwrap();
            let f = r.family.as_ref().unwrap();
            assert_eq!(
                r.url,
                format!(
                    "https://{}mcp.googleapis.com/mcp/v1",
                    e.name.trim_start_matches("google-")
                )
            );
            assert_eq!(
                r.sign_in_hosts,
                ["accounts.google.com", "oauth2.googleapis.com"]
            );
            assert!(!f.scopes.is_empty(), "{}", e.name);
            assert!(
                !f.scopes.iter().any(|s| s == "https://mail.google.com/"),
                "{}",
                e.name
            );
            assert_eq!(f.authorize_params["access_type"], "offline", "{}", e.name);
            assert_eq!(f.authorize_params["prompt"], "consent", "{}", e.name);
            assert!(f.profile.is_none() && f.account.is_none(), "{}", e.name);
        }
    }

    #[test]
    fn a_family_entry_manifest_carries_its_family() {
        let e = family("google")
            .into_iter()
            .find(|e| e.name == "gmail")
            .unwrap();
        let m = manifest(&e, Path::new("/home/someone/.local/share/clio/mcp"));
        let f = m.remote.unwrap().family.unwrap();
        assert_eq!(f.name, "google");
        assert!(
            f.scopes
                .contains(&"https://www.googleapis.com/auth/gmail.modify".to_owned())
        );
    }

    #[test]
    fn check_entry_refuses_a_family_without_oauth_or_scopes() {
        let mut e = family("google").into_iter().next().unwrap();
        e.remote
            .as_mut()
            .unwrap()
            .family
            .as_mut()
            .unwrap()
            .scopes
            .clear();
        assert!(check_entry(&e).is_err());
        let mut e = family("google").into_iter().next().unwrap();
        e.remote.as_mut().unwrap().family.as_mut().unwrap().profile = Some("trabajo".into());
        assert!(check_entry(&e).is_err());
        let c: Catalog = serde_json::from_str(TEST).unwrap();
        let mut keyed = c
            .servers
            .into_iter()
            .find(|e| {
                e.remote
                    .as_ref()
                    .is_some_and(|r| r.auth != RemoteAuth::Oauth)
            })
            .unwrap();
        keyed.remote.as_mut().unwrap().family = Some(remote::Family {
            name: "x".into(),
            scopes: vec!["s".into()],
            ..Default::default()
        });
        assert!(check_entry(&keyed).is_err());
    }

    #[test]
    fn a_remote_without_family_reads_and_writes_unchanged() {
        let old = r#"{"url":"https://mcp.example.com/mcp","auth":{"kind":"oauth"}}"#;
        let r: remote::Remote = serde_json::from_str(old).unwrap();
        assert!(r.family.is_none());
        assert_eq!(serde_json::to_string(&r).unwrap(), old);
    }

    /// A server's `tools/list` as the person's install gave it on 2026-12-11 (`mcp/fixtures`:
    /// names, `readOnlyHint`, input schemas, no descriptions), as `Tool`s that start asking.
    fn recorded(server: &str) -> Vec<crate::mcp::Tool> {
        let text = match server {
            "gmail" => include_str!("../../../mcp/fixtures/tools-list/gmail.json"),
            "google-calendar" => {
                include_str!("../../../mcp/fixtures/tools-list/google-calendar.json")
            }
            "google-chat" => include_str!("../../../mcp/fixtures/tools-list/google-chat.json"),
            "google-drive" => include_str!("../../../mcp/fixtures/tools-list/google-drive.json"),
            "google-docs" => include_str!("../../../mcp/fixtures/tools-list/google-docs.json"),
            "google-sheets" => include_str!("../../../mcp/fixtures/tools-list/google-sheets.json"),
            "google-slides" => include_str!("../../../mcp/fixtures/tools-list/google-slides.json"),
            _ => panic!("no recording of {server}"),
        };
        let v: serde_json::Value = serde_json::from_str(text).unwrap();
        v["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| crate::mcp::Tool {
                name: t["name"].as_str().unwrap().into(),
                schema: t["inputSchema"].clone(),
                read_only: t["annotations"]["readOnlyHint"] == true,
                ..Default::default()
            })
            .collect()
    }

    /// Does `key` name a property anywhere in `v`?
    fn names_key(v: &serde_json::Value, key: &str) -> bool {
        match v {
            serde_json::Value::Object(o) => {
                o.contains_key(key) || o.values().any(|x| names_key(x, key))
            }
            serde_json::Value::Array(a) => a.iter().any(|x| names_key(x, key)),
            _ => false,
        }
    }

    fn rule(person: bool, forbid: &[&str]) -> ToolRule {
        ToolRule {
            person,
            forbid_args: forbid.iter().map(|k| (*k).to_owned()).collect(),
            ..Default::default()
        }
    }

    // S-84: the catalog says which of Gmail's and Calendar's tools read: those start free; the
    // ones that send or write start asking.
    #[test]
    fn the_catalog_names_what_reads_in_gmail_and_calendar() {
        use crate::mcp::Mode::{Ask, Free};
        for (server, reads, asks) in [
            ("gmail", "search_threads", "send_message"),
            ("google-calendar", "list_events", "create_event"),
        ] {
            let e = entry(server).unwrap();
            let tools = crate::mcp::first_modes(recorded(server), &e.modes, &e.rules);
            let mode = |n: &str| tools.iter().find(|t| t.name == n).unwrap().mode;
            assert_eq!((mode(reads), mode(asks)), (Free, Ask), "{server}");
            for t in &tools {
                let free = e.modes.contains(&t.name);
                assert_eq!(t.mode == Free, free, "{server} {}", t.name);
            }
            assert_eq!(
                tools.iter().filter(|t| t.mode == Free).count(),
                e.modes.len()
            );
        }
    }

    // S-84: a tool the catalog marks for the person is never free, whatever the server says of it
    // or the mode a list stored for it.
    #[test]
    fn a_person_tool_is_never_free() {
        use crate::mcp::Mode::{Ask, Free};
        let send = |mode| crate::mcp::Tool {
            name: "send_message".into(),
            read_only: true,
            mode,
            ..Default::default()
        };
        let rules = BTreeMap::from([("send_message".to_owned(), rule(true, &[]))]);
        for also in [vec![], vec!["send_message".to_owned()]] {
            let t = &crate::mcp::first_modes(vec![send(Free)], &also, &rules)[0];
            assert_eq!((t.mode, t.person), (Ask, true), "{also:?}");
        }
        let t = &crate::mcp::with_rules(vec![send(Free)], &rules)[0];
        assert_eq!((t.mode, t.person), (Ask, true));
    }

    // S-84: a catalog entry that frees a tool it also keeps for the person, or names an empty
    // tool or argument key, does not load.
    #[test]
    fn a_catalog_entry_with_a_person_tool_in_modes_does_not_load() {
        let c = test_catalog();
        let notes = named(&c, "notes");
        let mut ok = notes.clone();
        ok.modes = vec!["read".into()];
        ok.rules = BTreeMap::from([("send".to_owned(), rule(true, &[]))]);
        assert!(check_entry(&ok).is_ok());
        let bad = |f: &dyn Fn(&mut Entry)| {
            let mut e = ok.clone();
            f(&mut e);
            check_entry(&e).is_err()
        };
        assert!(bad(&|e| e.modes.push("send".into())));
        assert!(bad(&|e| e.modes.push(String::new())));
        assert!(bad(&|e| {
            e.rules.insert("make".into(), rule(false, &[""]));
        }));
        assert!(bad(&|e| {
            e.rules.insert(String::new(), rule(true, &[]));
        }));
        assert!(bad(&|e| {
            e.rules.insert(
                "make".into(),
                ToolRule {
                    require_args: BTreeMap::from([(String::new(), "NONE".into())]),
                    ..Default::default()
                },
            );
        }));
        assert!(bad(&|e| {
            e.rules.insert(
                "make".into(),
                ToolRule {
                    require_args: BTreeMap::from([("level".into(), String::new())]),
                    ..Default::default()
                },
            );
        }));
    }

    // S-84: what a new version of Clio's catalog says of a tool reaches a server already
    // installed, a profile's too, at its next start and with no question; the modes the person
    // confirmed stay as they are.
    #[test]
    fn rules_reach_an_installed_server_at_its_next_start() {
        use crate::mcp::Mode::{Ask, Free};
        let root = Path::new(ROOT);
        let gmail = entry("gmail").unwrap();
        let seen = recorded("gmail");
        // Saved before rules existed: the person's modes, no rule.
        let mut stored = crate::mcp::first_modes(seen.clone(), &gmail.modes, &BTreeMap::new());
        stored
            .iter_mut()
            .find(|t| t.name == "list_labels")
            .unwrap()
            .mode = Ask;
        assert!(!serde_json::to_string(&stored).unwrap().contains("person"));
        let hosts = ["accounts.google.com", "oauth2.googleapis.com"];
        let plain = stored.clone();
        // A rule the catalog no longer has is gone at the next start too.
        let stale = |t: &mut crate::mcp::Tool| t.person |= t.name == "get_thread";
        stored.iter_mut().for_each(stale);
        let base = looked(manifest(&gmail, root), &hosts);
        let mut work = base.clone();
        work.name = "gmail-trabajo".into();
        work.remote
            .as_mut()
            .unwrap()
            .family
            .as_mut()
            .unwrap()
            .profile = Some("trabajo".into());
        for m in [&base, &work] {
            let now = crate::mcp::next_look(root, m, &stored, seen.clone());
            let get = |n: &str| now.iter().find(|t| t.name == n).unwrap();
            for n in ["send_message", "reply", "forward", "create_filter"] {
                assert!(
                    get(n).person && get(n).mode == Ask && !get(n).flagged,
                    "{} {n}",
                    m.name
                );
            }
            assert!(!get("search_threads").person && !get("get_thread").person);
            assert_eq!(get("search_threads").mode, Free);
            assert_eq!(get("list_labels").mode, Ask, "the person's own mode stays");
            let modes: Vec<_> = now.iter().map(|t| t.mode).collect();
            assert_eq!(modes, stored.iter().map(|t| t.mode).collect::<Vec<_>>());
            assert!(now.iter().all(|t| !t.flagged));
        }
        // Set on a stored list directly, a rule the catalog dropped goes and a new one stays.
        let set = crate::mcp::with_rules(stored.clone(), &gmail.rules);
        let get = |n: &str| set.iter().find(|t| t.name == n).unwrap();
        assert!(!get("get_thread").person && get("forward").person);
        // Not the catalog's: nothing is added.
        let mut other = base.clone();
        other.remote.as_mut().unwrap().url = "https://gmailmcp.example.org/mcp/v1".into();
        let now = crate::mcp::next_look(root, &other, &stored, seen.clone());
        assert!(now.iter().all(|t| !t.person));
        assert_eq!(
            crate::mcp::tools_digest(&now),
            crate::mcp::tools_digest(&plain)
        );
    }

    // S-84: a tool Google renames is no tool of the catalog: it asks, and a later look flags it;
    // what the server says of it does not free it.
    #[test]
    fn a_tool_google_renames_starts_asking() {
        use crate::mcp::Mode::{Ask, Free};
        let root = Path::new(ROOT);
        let gmail = entry("gmail").unwrap();
        let mut seen = recorded("gmail");
        for t in &mut seen {
            match t.name.as_str() {
                "search_threads" => t.name = "search_mail".into(),
                "send_message" => t.name = "send_email".into(),
                _ => {}
            }
        }
        let first = crate::mcp::first_modes(seen.clone(), &gmail.modes, &gmail.rules);
        let get = |l: &[crate::mcp::Tool], n: &str| l.iter().find(|t| t.name == n).unwrap().clone();
        let renamed = get(&first, "search_mail");
        assert!(renamed.read_only && renamed.mode == Ask && !renamed.flagged);
        assert_eq!(get(&first, "send_email").mode, Ask);
        assert_eq!(get(&first, "get_thread").mode, Free);
        // A server that is not a catalog entry keeps trusting what it says.
        let own = crate::mcp::first_modes(seen.clone(), &[], &BTreeMap::new());
        assert_eq!(get(&own, "search_mail").mode, Free);
        // A later look: the old name is dropped, the new one asks and is flagged.
        let stored = crate::mcp::first_modes(recorded("gmail"), &gmail.modes, &gmail.rules);
        let m = looked(
            manifest(&gmail, root),
            &["accounts.google.com", "oauth2.googleapis.com"],
        );
        let now = crate::mcp::next_look(root, &m, &stored, seen);
        assert!(now.iter().all(|t| t.name != "search_threads"));
        let (a, b) = (get(&now, "search_mail"), get(&now, "send_email"));
        assert!(a.mode == Ask && a.flagged && b.mode == Ask && b.flagged);
        assert!(
            !b.person,
            "a name the catalog does not list inherits no rule"
        );
    }

    // S-84 (and S-70): the catalog names only tools the vendor's server listed (the recordings in
    // mcp/fixtures/tools-list), frees only tools the server says only read, and keys each argument
    // rule to a key its schema has. Docs, Sheets and Slides mark no tool read-only: their reads
    // are the ones whose listed description is a REST `get` (`documents.get`,
    // `spreadsheets.values.get`, `spreadsheets.get`, `presentations.get`, `presentations.pages.get`,
    // `presentations.pages.getThumbnail`), pinned here.
    #[test]
    fn the_catalog_names_only_tools_google_listed() {
        let gets = [
            "read_doc",
            "get_values",
            "get_spreadsheet",
            "read_presentation",
            "read_slide_page",
            "read_slide_page_thumbnail",
        ];
        let mut ruled = 0;
        for e in family("google") {
            let tools = recorded(&e.name);
            assert!(e.ruled(), "{}", e.name);
            let has = |n: &str| tools.iter().find(|t| t.name == n);
            let hints = tools.iter().any(|t| t.read_only);
            for n in &e.modes {
                assert!(
                    has(n).is_some_and(|t| t.read_only || (!hints && gets.contains(&n.as_str()))),
                    "{} modes: {n}",
                    e.name
                );
            }
            for (n, r) in &e.rules {
                let t = has(n).unwrap_or_else(|| panic!("{} rules: {n}", e.name));
                assert!(!t.read_only, "{} {n} reads", e.name);
                for k in r.forbid_args.iter().chain(r.require_args.keys()) {
                    // Kept on purpose, though `update_event` has no `attendees` of its own: a
                    // forbidden key only tightens, and Google may add it.
                    let kept = (n.as_str(), k.as_str()) == ("update_event", "attendees");
                    assert!(
                        names_key(&t.schema, k) || kept,
                        "{} {n}: no argument {k}",
                        e.name
                    );
                }
                ruled += 1;
            }
            assert_eq!(e.verified, "2026-12-11", "{}", e.name);
        }
        assert_eq!(ruled, 13 + 4 + 3 + 3, "gmail, calendar, chat, drive");
        let modes: Vec<String> = ["google-docs", "google-sheets", "google-slides"]
            .iter()
            .flat_map(|s| entry(s).unwrap().modes)
            .collect();
        assert_eq!(modes, gets);
        // Named with an empty rule: writers that send nothing out and delete nothing, so bypass
        // still answers them; what deletes or tells others stays unnamed (`UNLISTED_KEPT`).
        let plain = |server: &str, tools: &[&str], kept: &[&str]| {
            let e = entry(server).unwrap();
            for t in tools {
                assert_eq!(e.rules.get(*t), Some(&ToolRule::default()), "{server} {t}");
            }
            for t in kept {
                assert!(
                    !e.rules.contains_key(*t) && !e.modes.contains(&(*t).to_owned()),
                    "{t}"
                );
            }
        };
        plain(
            "gmail",
            &[
                "create_draft",
                "update_draft",
                "label_message",
                "label_thread",
                "unlabel_message",
                "unlabel_thread",
                "update_message_labels",
                "create_label",
                "update_label",
            ],
            &[
                "trash_thread",
                "trash_message",
                "mark_thread_spam",
                "apply_sensitive_thread_label",
            ],
        );
        plain(
            "google-chat",
            &["mark_as_read", "mark_as_unread"],
            &["update_notification_settings"],
        );
        plain(
            "google-drive",
            &[],
            &[
                "upload_file_revision",
                "trash_file",
                "update_file",
                "request_access",
                "add_comment_reply",
                "resolve_comment_thread",
            ],
        );
        // Docs, Sheets and Slides name only what reads: every writer waits under bypass.
        for s in ["google-docs", "google-sheets", "google-slides"] {
            let e = entry(s).unwrap();
            assert!(e.rules.is_empty(), "{s}");
            assert!(
                recorded(s).iter().any(|t| !e.modes.contains(&t.name)),
                "{s}"
            );
        }
        // A package's modes only free: its other tools ask as any other (bypass answers them).
        for p in ["playwright", "notion-local", "tavily"] {
            let e = entry(p).unwrap();
            assert!(!e.modes.is_empty() && !e.ruled(), "{p}");
        }
        // A file put in a folder (maybe someone else's, shared with the person) asks.
        let drive = entry("google-drive").unwrap();
        for tool in ["create_file", "copy_file"] {
            assert_eq!(drive.rules[tool], rule(false, &["parentId"]), "{tool}");
        }
        let e = entry("google-calendar").unwrap();
        for tool in ["create_event", "update_event"] {
            let r = &e.rules[tool];
            assert!(r.forbid_args.contains(&"attendees".to_owned()), "{tool}");
        }
        // Changing, deleting or answering an event reaches its guests or organizer, even with no
        // notice: the person's; a new event without guests reaches nobody.
        for tool in ["update_event", "delete_event", "respond_to_event"] {
            assert!(e.rules[tool].person, "{tool}");
        }
        assert!(!e.rules["create_event"].person);
        assert!(e.rules.values().all(|r| r.require_args.is_empty()));
        assert!(entry("gmail").unwrap().rules["create_filter"].person);
        assert!(entry("google-chat").unwrap().rules["send_message"].person);
        assert!(entry("google-drive").unwrap().rules["share_file"].person);
    }

    // S-84: a catalog server installed remotely gets the entry's modes and rules in its first
    // tools, as the install saves them (`first_look`, its two routes: the install itself and the
    // sign-in's first listing), under any profile; any other server keeps what it says of itself.
    #[test]
    fn a_remote_catalog_install_gets_its_modes_and_rules() {
        use crate::mcp::Mode::{Ask, Free};
        let root = Path::new(ROOT);
        let e = entry("google-calendar").unwrap();
        let hosts = ["accounts.google.com", "oauth2.googleapis.com"];
        let mut work = looked(manifest(&e, root), &hosts);
        work.name = "google-calendar-trabajo".into();
        work.remote
            .as_mut()
            .unwrap()
            .family
            .as_mut()
            .unwrap()
            .profile = Some("trabajo".into());
        let mut elsewhere = work.clone();
        elsewhere.remote.as_mut().unwrap().url = "https://calendarmcp.example.org/mcp/v1".into();
        let seen = recorded("google-calendar");
        let get = |l: &[crate::mcp::Tool], n: &str| l.iter().find(|t| t.name == n).unwrap().clone();
        let mut renamed = seen.clone();
        renamed[0].name = "list_all_events".into();
        let first = crate::mcp::first_look(root, &work, "", renamed);
        assert_eq!(get(&first, "list_all_events").mode, Ask, "{first:?}");
        let first = crate::mcp::first_look(root, &work, "", seen.clone());
        assert_eq!(get(&first, "list_events").mode, Free);
        assert_eq!(get(&first, "create_event").mode, Ask);
        assert_eq!(
            get(&first, "update_event").forbid_args,
            ["addedAttendees", "addedAttendeeEmails", "attendees"]
        );
        assert_eq!(
            get(&first, "create_event").forbid_args,
            ["attendees", "attendeeEmails"]
        );
        // Not the entry's server: what it says of itself, and no rule.
        let own = crate::mcp::first_look(root, &elsewhere, "", seen);
        assert_eq!(get(&own, "list_events").mode, Free);
        assert!(get(&own, "create_event").forbid_args.is_empty());
    }

    // S-84: the catalog's list of what reads reaches its package installed by hand, whatever its
    // name, description and limits, only when package, version, integrity, hosts and secrets are
    // the entry's (its settings and folders too): one of them apart and nothing is found.
    #[test]
    fn what_reads_reaches_the_same_package_installed_by_hand_and_no_other() {
        let root = Path::new(ROOT);
        let e = entry("notion-local").unwrap();
        let mut by_hand = manifest(&e, root);
        by_hand.name = "notas".into();
        by_hand.description = "My notes and tasks in Notion.".into();
        by_hand.limits.memory_mb = 1024;
        assert!(of(&by_hand, root).is_none());
        let found = |m: &Manifest, i: &str| reads_for(m, i, root).map(|e| e.modes);
        assert_eq!(found(&by_hand, &e.integrity), Some(e.modes.clone()));
        for other in ["", "sha512-other"] {
            assert_eq!(found(&by_hand, other), None, "integrity «{other}»");
        }
        type Edit = fn(&mut Manifest);
        let apart: [(&str, Edit); 11] = [
            ("package", |m| m.package = "notion-mcp-server".into()),
            ("version", |m| m.version = "2.6.0".into()),
            ("another host", |m| m.network = vec!["example.com".into()]),
            ("one more host", |m| m.network.push("example.com".into())),
            ("secret's name", |m| m.secrets[0].name = "other".into()),
            ("secret's variable", |m| m.secrets[0].env = "OTHER".into()),
            ("secret's host", |m| {
                m.secrets[0].host = "example.com".into()
            }),
            ("no secret", |m| m.secrets.clear()),
            ("args", |m| m.args.push("--x".into())),
            ("env", |m| {
                m.env.insert("BASE_URL".into(), "x".into());
            }),
            ("reads", |m| m.reads.push("/home/someone/notes".into())),
        ];
        for (what, edit) in apart {
            let mut m = by_hand.clone();
            edit(&mut m);
            assert_eq!(found(&m, &e.integrity), None, "{what}");
        }
        // A vendor's own server has no integrity to compare: only the exact entry is found.
        let mut gmail = manifest(&entry("gmail").unwrap(), root);
        gmail.name = "correo".into();
        assert_eq!(found(&gmail, ""), None);
    }

    // S-84: what frees never comes without what binds: a package's rules reach it installed by
    // hand, at any version.
    #[test]
    fn a_packages_rules_reach_it_installed_by_hand() {
        let root = Path::new(ROOT);
        for e in catalog().servers.iter().filter(|e| e.remote.is_none()) {
            let mut m = manifest(e, root);
            m.name = "by-hand".into();
            m.version = "0.0.1".into();
            let rules = rules_for(&m, root).map(|r| (r.package, r.rules));
            assert_eq!(rules, Some((e.package.clone(), e.rules.clone())));
            m.package = "another-package".into();
            assert!(rules_for(&m, root).is_none(), "{}", e.name);
        }
    }
}
