//! The OAuth client a family's server signs in with (Google's), from the JSON the person's console
//! downloaded (`client_secret_<id>.json`, `mcp_propose`'s `client_file`): read here when the server
//! is installed, never by the model; its id and secret go to the vault once for the whole family
//! (`mcp-family-<family>-client`, bound to the token endpoint's host) and the file is removed, so
//! the secret does not stay in the downloads folder. The person can also hand its content over on
//! the page (`parse_text`), under the same rules.

use std::fs;
use std::io::Read;
use std::path::Path;

use clio_toolhost::mcp::remote::Shared;
use clio_toolhost::mcp::{Manifest, remote};
use clio_vault::SecretValue;
use serde_json::{Value, json};

use super::Res;
use super::home::Dirs;

/// Google's token endpoint: the only one a client file may name.
const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const TOKEN_HOST: &str = "oauth2.googleapis.com";
/// A client file is a few hundred bytes.
const MAX_FILE: u64 = 16 * 1024;
const NOT_ONE: &str = "client_file: not a client file Google's console downloads";

/// Clio's own client of `family`, if she has one (`remote::shared`; a test's own, where it gives one).
pub fn shared(family: &str) -> Option<Shared> {
    #[cfg(test)]
    if let Some(s) = tests::SHARED.get() {
        return (family == "fam").then_some(s);
    }
    remote::shared(family).filter(|_| !cfg!(test))
}

/// A client read from its file: its id (not secret) and the vault's value (`{"id", "secret"}`,
/// as a sign-in keeps a client).
pub struct Client {
    pub id: String,
    pub value: SecretValue,
}

/// The client in the file at `path`: a desktop (`installed`) client, or a web one that lists Clio's
/// redirect address; Google's token endpoint only.
pub fn read(path: &Path) -> Result<Client, String> {
    let meta = fs::symlink_metadata(path).map_err(|_| {
        "client_file: there is no file there (it may have been used already)".to_owned()
    })?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(NOT_ONE.into());
    }
    let mut text = String::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_FILE).read_to_string(&mut text))
        .map_err(|e| format!("client_file: it could not be read ({e})"))?;
    parse(&text)
}

fn parse(text: &str) -> Result<Client, String> {
    let bad = |why: &str| format!("client_file: {why}");
    let v: Value = serde_json::from_str(text).map_err(|_| bad("it is not JSON"))?;
    let (kind, c) = ["installed", "web"]
        .into_iter()
        .find_map(|k| v.get(k).map(|c| (k, c)))
        .ok_or_else(|| bad("it is not an OAuth client of Google's (installed or web)"))?;
    let id = c["client_id"].as_str().unwrap_or("");
    let secret = c["client_secret"].as_str().unwrap_or("");
    if !id.ends_with(".apps.googleusercontent.com") || id.len() > 256 || secret.is_empty() {
        return Err(bad("it has no Google client id and secret"));
    }
    if c["token_uri"].as_str() != Some(TOKEN_URI) {
        return Err(bad("its token endpoint is not Google's"));
    }
    let redirect = super::mcp_login::redirect_url(remote::REDIRECT_PORT);
    if kind == "web"
        && !c["redirect_uris"]
            .as_array()
            .is_some_and(|u| u.iter().any(|x| x.as_str() == Some(redirect.as_str())))
    {
        return Err(bad(&format!(
            "a web client must list Clio's redirect address {redirect} (or make it a desktop client)"
        )));
    }
    Ok(Client {
        id: id.to_owned(),
        value: SecretValue::new(json!({"id": id, "secret": secret}).to_string()),
    })
}

/// Keeps the client at `path` for `family` (replacing one kept before) and removes the file: its id.
pub fn keep(d: &Dirs, path: &Path, family: &str) -> Res<String> {
    let c = read(path)?;
    store(d, &c, family)?;
    fs::remove_file(path).map_err(|e| {
        format!("the client was kept, but its file could not be removed ({e}): remove it by hand")
    })?;
    Ok(c.id)
}

/// `read`, of the file's content as the person gave it on the page.
pub fn parse_text(text: &SecretValue) -> Result<Client, String> {
    if text.expose().len() as u64 > MAX_FILE {
        return Err(NOT_ONE.into());
    }
    parse(text.expose())
}

/// Keeps client `c` for `family`, replacing one kept before.
pub fn store(d: &Dirs, c: &Client, family: &str) -> Res<()> {
    super::vault::replace(
        d,
        &remote::family_client_name(family),
        &format!("mcp:{TOKEN_HOST}"),
        &c.value,
    )
}

/// Whether the client of `family` is kept; a vault that does not answer does not say so.
pub fn kept(d: &Dirs, family: &str) -> bool {
    let name = remote::family_client_name(family);
    super::vault::names(d).is_ok_and(|l| l.iter().any(|(s, _, active)| *active && *s == name))
}

/// Whether installed or proposed server `mf` of `family` has no client to sign in with: none in
/// its manifest, nor its own or the family's in the vault, nor one of Clio's (`shared`); a vault
/// that is not running does not say it lacks it. By the vault's list, not `vault::lets`: the page
/// asks every 5 s, and each no would be audited.
pub fn lacks_of(d: &Dirs, mf: &Manifest, family: &str) -> bool {
    let kept = [
        remote::vault_name(&mf.name, "client"),
        remote::family_client_name(family),
    ];
    shared(family).is_none()
        && mf.remote.as_ref().is_some_and(|r| r.client_id.is_none())
        && super::vault::names(d)
            .is_ok_and(|l| !l.iter().any(|(s, _, active)| *active && kept.contains(s)))
}

/// `lacks_of`, of the family `mf` names; a server of none never lacks one.
pub fn lacks(d: &Dirs, mf: &Manifest) -> bool {
    let family = mf.remote.as_ref().and_then(|r| r.family.as_ref());
    family.is_some_and(|f| lacks_of(d, mf, &f.name))
}

/// `lacks`, of the server installed as `name`.
pub fn installed_lacks(d: &Dirs, name: &str) -> bool {
    clio_toolhost::mcp::current_manifest(&super::mcp_servers::root(d), name)
        .is_some_and(|mf| lacks(d, &mf))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const ID: &str = "1-x.apps.googleusercontent.com";

    thread_local! {
        /// Clio's own client of the tests' family «fam», where a test gives it one.
        pub static SHARED: std::cell::Cell<Option<Shared>> = const { std::cell::Cell::new(None) };
    }

    fn installed(token_uri: &str) -> String {
        json!({"installed": {"client_id": ID, "client_secret": "GOCSPX-s3cr3t",
            "token_uri": token_uri, "redirect_uris": ["http://localhost"]}})
        .to_string()
    }

    #[test]
    fn reads_an_installed_client() {
        let c = parse(&installed(TOKEN_URI)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(c.id, ID);
        let v: Value = serde_json::from_str(c.value.expose()).unwrap();
        assert_eq!(v, json!({"id": ID, "secret": "GOCSPX-s3cr3t"}));
    }

    #[test]
    fn refuses_a_web_client_without_clios_redirect() {
        let web = |uris: Value| {
            json!({"web": {"client_id": ID, "client_secret": "s", "token_uri": TOKEN_URI,
                "redirect_uris": uris}})
            .to_string()
        };
        assert!(parse(&web(json!(["https://example.com/cb"]))).is_err());
        assert!(parse(&web(json!(["http://127.0.0.1:47823/callback"]))).is_ok());
    }

    #[test]
    fn refuses_a_foreign_token_uri_and_what_is_not_a_client() {
        assert!(parse(&installed("https://evil.example.com/token")).is_err());
        for bad in ["", "not json", "{}", r#"{"installed": {"client_id": "x"}}"#] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn no_error_repeats_the_secret() {
        let text = installed("https://evil.example.com/token");
        let why = parse(&text).err().unwrap();
        assert!(!why.contains("GOCSPX"), "{why}");
    }

    // The client goes to the vault for the family, bound to Google's token host, and the file
    // with its secret is gone; a second keep finds nothing to read.
    #[test]
    fn keep_stores_the_family_client_and_removes_the_file() {
        let Some(e) = super::super::mcp_servers::tests::env() else {
            return;
        };
        super::super::mcp_servers::tests::vault_up(&e);
        let dir = e.d().home.join("Downloads");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("client_secret_1.json");
        fs::write(&file, installed(TOKEN_URI)).unwrap();
        assert_eq!(keep(e.d(), &file, "google").unwrap(), ID);
        assert!(!file.exists());
        let kept = super::super::vault::value(
            e.d(),
            &remote::family_client_name("google"),
            "mcp",
            TOKEN_HOST,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(kept.expose()).unwrap(),
            json!({"id": ID, "secret": "GOCSPX-s3cr3t"})
        );
        assert!(keep(e.d(), &file, "google").is_err());
    }

    #[test]
    fn a_missing_file_says_it_may_have_been_used() {
        let why = read(Path::new("/nonexistent/client_secret_1.json"))
            .err()
            .unwrap();
        assert!(why.contains("used already"), "{why}");
    }
}
