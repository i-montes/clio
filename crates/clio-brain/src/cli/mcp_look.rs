//! Clio's bridge to remote MCP servers, each start of it, and a remote server once approved (spec
//! `2026-11-28-remote-mcp-design.md`, sections 2 and 4). Every start is `jailed`: Clio's installed
//! bridge in a service's jail, reaching the hosts given only, a credential read from the vault as
//! any server's secret (bound to `mcp:<host>`) and left raw on its input, never an argument or a
//! variable.
//!
//! - `look` (`McpPort::look`; Ruling F): with no credential, in a jail whose only hosts are the
//!   address's, then, when the server signs in at another host, once more with that host too, for
//!   its metadata only. A start's hosts are fixed before it starts, so the first start names that
//!   host and does not reach it.
//! - `serve` (`McpPort::start`, and the probe): the server the pool talks to, reaching the
//!   address's host only; the first line of its input is the `serve` request with the credential,
//!   then the pool's messages. The credential is in the process's scrubber: a tool that says it
//!   back has it struck out.
//! - `install`: an approved remote server is registered and on once the bridge listed its tools
//!   with its credential (`probe`); a probe that fails registers nothing. With no credential in
//!   the vault it is registered off (`needs its key`, `needs sign-in`) and nothing starts; a fixed
//!   key is asked for in the secret box (`ask_key`), and once the person typed it `key_given`
//!   probes and turns it on.
//!
//! What the bridge prints is the server's (outside text): read up to a bound, never an
//! instruction; its failures reach the model in Clio's fixed words, the bridge's own in the
//! server's log.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use clio_toolhost::mcp::remote::{self, Remote, RemoteAuth};
use clio_toolhost::mcp::{self as m, Manifest, Mode, Proc, State, Tool};
use clio_toolhost::pending::Pending;
use clio_toolhost::services::{SecretUse, host_of};
use serde_json::{Value, json};

use super::home::Dirs;
use super::mcp_servers::{Port, RUN_BUDGET_SECS, data_dir, probe_limit, root, set_on_by};
use super::mkdir_private;
use super::services::{Prepared, Spec, quote};
use super::skills::{self, Kind};
use super::tui::sanitize;

/// One start's time.
pub(super) const LOOK_SECS: u64 = 60;

static LOOKS: AtomicU32 = AtomicU32::new(0);

/// What one start of the bridge printed: its standard output (bounded), its standard error, its
/// exit code, and whether it ran out of time.
pub struct Ran {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i32>,
    pub timed_out: bool,
}

/// A start of the bridge: the jail's hosts and the request line, to what it printed.
#[cfg(test)]
type Start = Box<dyn FnMut(&[String], &str) -> Ran>;

#[cfg(test)]
thread_local! {
    /// Tests: each start of the bridge goes here instead of the jail (the repository's bridge
    /// against test servers on loopback, which a jail never reaches, or a canned answer).
    pub static SEAM: std::cell::RefCell<Option<Start>> = const { std::cell::RefCell::new(None) };
}

pub fn look(port: &Port, name: &str, url: &str) -> Result<Value, String> {
    let server = remote::network_of(url).ok_or("the address names no host")?;
    let first = once(port, name, url, None, std::slice::from_ref(&server))?;
    let Some(issuer) = first["issuer_host"]
        .as_str()
        .filter(|_| first["oauth"].is_null())
    else {
        return Ok(first);
    };
    // The server picks it: the address's own rule (a public name, no IP address, no name of this
    // machine or its network) before any start may reach it.
    if !remote::public(issuer) {
        m::log_event(
            &root(&port.dirs),
            name,
            "look",
            "refused",
            &sanitize::line(&format!("it signs in at {issuer}")),
        );
        return Err(NOT_PUBLIC.into());
    }
    let second = once(port, name, url, Some(issuer), &[server, issuer.to_owned()])?;
    if second.get("issuer_host").is_some() {
        return Err(MISMATCH.into());
    }
    Ok(second)
}

const NOT_PUBLIC: &str = "the server signs in at a host that is not a public name (an IP address, or a name of this machine or its network): nothing was proposed";
const MISMATCH: &str =
    "the server named another authorization server when it was asked again: nothing was proposed";

fn once(
    port: &Port,
    name: &str,
    url: &str,
    issuer: Option<&str>,
    network: &[String],
) -> Result<Value, String> {
    let root = root(&port.dirs);
    let host = network.first().map_or("", |n| host_of(n));
    let mut request = json!({ "url": url });
    if let Some(h) = issuer {
        request["issuer_host"] = json!(h);
    }
    let ran = run(port, name, "look", &format!("{request}\n"), network)?;
    if ran.timed_out {
        m::log_event(&root, name, "look", "failed", "the bridge ran out of time");
        return Err(format!(
            "the server at {host} did not answer Clio's bridge in {LOOK_SECS} s: nothing was proposed"
        ));
    }
    let answer: Option<Value> = ran
        .stdout
        .lines()
        .last()
        .and_then(|l| serde_json::from_str(l).ok())
        .filter(Value::is_object);
    let Some(v) = answer else {
        let tail: String = ran.stderr.chars().rev().take(400).collect();
        let tail: String = tail.chars().rev().collect();
        m::log_event(&root, name, "look", "failed", &sanitize::line(&tail));
        return Err(format!(
            "Clio's bridge failed looking at {host}; see /mcp logs {name}"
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
        "look",
        "failed",
        &sanitize::line(&format!("{kind}: {detail}")),
    );
    Err(match kind {
        "unreachable" => format!(
            "Clio could not reach {host} (it may not exist, or not be public): nothing was proposed"
        ),
        "not-mcp" => {
            format!("{host} does not answer as an MCP server at that address: nothing was proposed")
        }
        "issuer-mismatch" => MISMATCH.into(),
        "refused" => format!(
            "{host} refused Clio's bridge, or sends it to another host, which it does not follow: nothing was proposed"
        ),
        _ => format!("Clio's bridge could not look at {host}; see /mcp logs {name}"),
    })
}

/// One start of the bridge as `mode` (`look`, `sign-in`, `token`: `jailed`), reaching `network`
/// only, `request` (a credential in it too) on its input; its output read up to the pool's line
/// limit.
pub(super) fn run(
    port: &Port,
    name: &str,
    mode: &str,
    request: &str,
    network: &[String],
) -> Result<Ran, String> {
    #[cfg(test)]
    if mode == "look"
        && let Some(r) = SEAM.with_borrow_mut(|s| s.as_mut().map(|f| f(network, request)))
    {
        return Ok(r);
    }
    let home = root(&port.dirs).join("look").join(format!(
        "{name}-{}-{}",
        std::process::id(),
        LOOKS.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&home);
    let out = (|| {
        let limits = (100, m::DEFAULT_LIMITS.memory_mb, LOOK_SECS);
        let Prepared::Ready {
            mut job,
            mut input,
            proxy,
            ..
        } = jailed(port, name, mode, &home, network, &[], limits)?
        else {
            return Err("the bridge's jail could not be prepared".to_owned());
        };
        job.job.max_output = m::MAX_LINE;
        input.extend_from_slice(request.as_bytes());
        #[cfg(test)]
        if let Some(child) =
            SERVE.with_borrow_mut(|s| s.as_mut().map(|f| f(&job, network, &mut input)))
        {
            drop(proxy);
            return Ok(seamed(child, &input));
        }
        let out = port.jail.run_service(&job, input, &|| false);
        drop(proxy);
        out.map(|(o, _)| Ran {
            stdout: o.stdout,
            stderr: o.stderr,
            code: o.exit_code,
            timed_out: o.timed_out,
        })
    })();
    let _ = fs::remove_dir_all(&home);
    out
}

/// Clio's installed bridge as `mode`, prepared in a service's jail (`Port::spawn`'s Node flags and
/// proxy variable): `home` its own (made here), reaching `network` only, `secrets` from the vault
/// as any server's (each bound to `mcp:<host>`, allowed to every host of the start) on its input,
/// raw, never a variable; `(cpu_percent, memory_mb, seconds)`.
fn jailed(
    port: &Port,
    name: &str,
    mode: &str,
    home: &Path,
    network: &[String],
    secrets: &[SecretUse],
    (cpu_percent, memory_mb, seconds): (u32, u64, u64),
) -> Result<Prepared, String> {
    let root = root(&port.dirs);
    let bridge = port.bridge().map_err(|e| {
        m::log_event(&root, name, "bridge", "failed", &sanitize::line(&e));
        format!("Clio's bridge to remote servers could not be put in place; see /mcp logs {name}")
    })?;
    let dir = bridge.parent().unwrap_or(Path::new("/")).to_path_buf();
    mkdir_private(home)?;
    let command = format!(
        "exec {} --disable-wasm-trap-handler {} {mode}",
        quote(&port.node.display().to_string()),
        quote(&bridge.display().to_string())
    );
    let mut shows = vec![dir.clone()];
    shows.extend(port.windows()?);
    port.runner()?.prepare(&Spec {
        tool: "mcp",
        name,
        command: &command,
        stdin: true,
        cwd: dir,
        home: home.to_path_buf(),
        network,
        secrets,
        export_secrets: false,
        reads: &[],
        writes: &[],
        own: vec![home.to_path_buf()],
        shows,
        env: vec![("NODE_USE_ENV_PROXY".into(), "1".into())],
        cpu_percent,
        memory_mb,
        seconds,
    })
}

/// A start of the bridge as `serve` (or `sign-in`, `token`): what the jail would run, the hosts
/// it reaches, and its input, to the process. A test may change the input (a `serve` request
/// with the bridge's own `timeout_ms`).
#[cfg(test)]
type Serve = Box<dyn FnMut(&clio_node::ServiceRun, &[String], &mut Vec<u8>) -> std::process::Child>;

#[cfg(test)]
thread_local! {
    /// Tests: the process of each `serve`, `sign-in` and `token` start, instead of the jail's
    /// (the repository's bridge against test servers on loopback). What the jail would run, and
    /// what goes on its input, are the production code's: only the launch is replaced.
    pub static SERVE: std::cell::RefCell<Option<Serve>> = const { std::cell::RefCell::new(None) };
}

/// Tests: what a one-shot start launched by `SERVE` printed, `input` given to it.
#[cfg(test)]
fn seamed(mut child: std::process::Child, input: &[u8]) -> Ran {
    use std::io::Write;
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(input);
    }
    let o = child.wait_with_output().unwrap_or_else(|e| panic!("{e}"));
    Ran {
        stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        code: o.status.code(),
        timed_out: false,
    }
}

/// Remote server `mf` started: Clio's bridge as `serve` in its jail (`jailed`), `home` its own,
/// reaching its address's host only, with the limits it was approved with; its first input line
/// the `serve` request, with the credential the vault gave (none with no sign-in), then the
/// pool's messages. The credential is in the process's scrubber. With no credential the vault
/// lets go to that host, it does not start: `needs its key` or `needs sign-in`.
pub fn serve(port: &Port, mf: &Manifest, home: &Path) -> Result<Proc, String> {
    let r = mf.remote.as_ref().ok_or("it is not a remote server")?;
    let secrets: Vec<SecretUse> = remote::credential(mf).into_iter().collect();
    let limits = (mf.limits.cpu_percent, mf.limits.memory_mb, RUN_BUDGET_SECS);
    let (job, mut input, scrub, proxy) =
        match jailed(port, &mf.name, "serve", home, &mf.network, &secrets, limits)? {
            Prepared::Ready {
                job,
                input,
                scrub,
                proxy,
            } => (job, input, scrub, proxy),
            // The vault lacks it, or does not let it go to this host (`Runner::prepare`'s words).
            Prepared::Wait(why) if why.starts_with("waiting for the secret") => {
                return Err(remote::needs(mf).into());
            }
            Prepared::Wait(why) => return Err(why),
        };
    #[cfg_attr(not(test), allow(unused_mut))]
    let mut request = request_line(r, &input);
    input.fill(0);
    let keep = proxy.map(|p| Box::new(p) as Box<dyn Send>);
    #[cfg(test)]
    if let Some(child) =
        SERVE.with_borrow_mut(|s| s.as_mut().map(|f| f(&job, &mf.network, &mut request)))
    {
        return Ok(Proc {
            child,
            keep,
            scrub,
            input: request,
        });
    }
    let (child, _) = port.jail.spawn_service(&job)?;
    Ok(Proc {
        child,
        keep,
        scrub,
        input: request,
    })
}

/// The `serve` request, one line: the address (with `{key}` in it for a key that is part of it)
/// and how it signs in, with `input`'s credential (the vault's value, NUL-terminated; none with no
/// sign-in).
fn request_line(r: &Remote, input: &[u8]) -> Vec<u8> {
    let raw = input.strip_suffix(&[0]).unwrap_or(input);
    let cred = std::str::from_utf8(raw).unwrap_or("");
    let auth = match &r.auth {
        RemoteAuth::None => json!({"kind": "none"}),
        RemoteAuth::Oauth | RemoteAuth::Bearer => json!({"kind": "bearer", "token": cred}),
        RemoteAuth::Header { name } => json!({"kind": "header", "name": name, "value": cred}),
        RemoteAuth::Url => json!({"kind": "url", "key": cred}),
    };
    let mut line = serde_json::to_vec(&json!({"url": r.url, "auth": auth})).unwrap_or_default();
    line.push(b'\n');
    line
}

/// The bridge started as `serve` for remote server `mf` with its credential, and asked for its
/// tools (`initialize` and `tools/list`, as a local server's probe), within the probe's time.
/// Why not: the bridge's own words, its credential struck out, for the server's log only.
fn probe(port: &Port, mf: &Manifest) -> Result<Vec<Tool>, String> {
    let home = data_dir(&root(&port.dirs), &mf.name);
    serve(port, mf, &home)
        .and_then(|p| m::Server::start(p, probe_limit(mf)))
        .map(|s| s.tools.clone())
}

/// Approved remote server `mf` (`manifest`, its text as shown): registered on with the tools the
/// bridge's probe lists with its credential, or, while the vault lacks that credential, off
/// (`needs its key`, `needs sign-in`) with no tools and nothing started. A probe that fails
/// registers nothing: Clio's words here, the bridge's in the server's log. What the person is
/// told.
pub fn install(port: &Port, mf: &Manifest, manifest: &str) -> Result<String, String> {
    let root = root(&port.dirs);
    let url = mf.identity();
    if let Some(other) = m::current_manifest(&root, &mf.name)
        .map(|c| c.identity().to_owned())
        .filter(|o| o != url)
    {
        return Err(format!(
            "that name is the server {other}; choose another name or remove it first: nothing was added"
        ));
    }
    // A vault that cannot answer is not one that lacks it: nothing is added until it can tell.
    let missing = match remote::credential(mf)
        .map(|c| super::vault::lets(&port.dirs, &c.name, "mcp", &c.host))
    {
        Some(Err(why)) => {
            return Err(format!(
                "the remote MCP server «{}» ({url}) was not added: Clio cannot tell whether its {} is in the vault ({why}): start it (clio vault start) and approve it again. Nothing was registered",
                mf.name,
                if remote::needs(mf) == remote::NEEDS_SIGN_IN {
                    "sign-in"
                } else {
                    "key"
                }
            ));
        }
        Some(Ok(false)) => Some(remote::needs(mf)),
        Some(Ok(true)) | None => None,
    };
    let tools = match missing {
        Some(_) => vec![],
        None => probe(port, mf).map_err(|e| {
            m::log_event(&root, &mf.name, "probe", "failed", &e);
            format!(
                "the remote MCP server «{}» ({url}) was not added: Clio's bridge could not list its tools (/mcp logs {} says why). Nothing was registered",
                mf.name, mf.name
            )
        })?,
    };
    let st = State {
        name: mf.name.clone(),
        // What tells it from another server under its name (`Manifest::identity`).
        package: url.to_owned(),
        version: String::new(),
        entry: String::new(),
        tree: String::new(),
        integrity: String::new(),
        packages: 0,
        lock: String::new(),
        confirmed: true,
        tools: m::first_look(&root, mf, "", tools),
        // Never a marker a copy of a server once of this name may still run with (the pool
        // would take it for this one's): the time, which no earlier marker reached.
        credential: u64::try_from(super::now_ms()).unwrap_or(0),
        expires_ms: 0,
    };
    {
        let _l = m::lock_root(&root)?;
        m::save_state(&root, &st)?;
    }
    skills::register_in(
        &root,
        Kind::Mcp,
        &skills::New {
            name: &mf.name,
            description: &mf.description,
            skill_md: manifest,
            files: &[],
            by: "person",
            verdict: "approved",
        },
    )?;
    if let Some(why) = missing {
        set_on_by(&port.dirs, &mf.name, false, why)?;
        m::log_event(&root, &mf.name, "install", "ok", why);
        return Ok(format!(
            "the remote MCP server «{}» ({url}) is added, and off until {}: nothing of it runs until then ({why})",
            mf.name,
            if why == remote::NEEDS_SIGN_IN {
                "the person has signed in, in their browser"
            } else {
                "its key, typed by the person in Clio's box, is in the vault"
            }
        ));
    }
    m::log_event(&root, &mf.name, "install", "ok", "");
    Ok(on_text(mf, &st.tools))
}

fn on_text(mf: &Manifest, tools: &[Tool]) -> String {
    format!(
        "the remote MCP server «{}» ({}) is added and on; it offers {} tool{} ({} run without asking: they only read; {}): /mcp show {} lists them",
        mf.name,
        mf.identity(),
        tools.len(),
        if tools.len() == 1 { "" } else { "s" },
        tools.iter().filter(|t| t.mode == Mode::Free).count(),
        super::mcp_servers::OTHER_CALLS,
        mf.name
    )
}

/// After the person's yes added `p` (`text`: what came of it): a remote server off for its key
/// leaves the request for it, in the secret box of the session that proposed it (the person's
/// own, for `/mcp add`), with Clio's words only. `None`: not such a server.
pub fn ask_key(d: &Dirs, p: &Pending, text: &str) -> Option<String> {
    let mf = clio_toolhost::pending::mcp_of(p)
        .and_then(|(_, _, manifest, _)| serde_json::from_str::<Manifest>(manifest).ok())
        .filter(|mf| mf.remote.is_some())?;
    let c = remote::credential(&mf).filter(|_| off_for(d, &mf.name, remote::NEEDS_KEY))?;
    let entry = clio_toolhost::catalog::of(&mf, &root(d));
    let why = clio_toolhost::catalog::key_why(
        &mf.name,
        &c.host,
        entry
            .as_ref()
            .and_then(|e| e.remote.as_ref())
            .and_then(|r| r.where_.as_ref()),
    );
    let asked = clio_toolhost::pending::request_server_secret(
        &super::pending::state(d),
        (&p.run, &p.session),
        &mf.name,
        (&c.name, &c.host),
        &why,
    );
    Some(match asked {
        Ok(r) => format!(
            "{text}\nthe person is asked for its key {} now ({})",
            c.name, r.id
        ),
        Err(e) => format!(
            "{text}\nbut the person could not be asked for its key {}: {}",
            c.name,
            sanitize::line(&e)
        ),
    })
}

fn off_for(d: &Dirs, name: &str, why: &str) -> bool {
    skills::record(&root(d), name)
        .and_then(|r| r.off)
        .as_deref()
        == Some(why)
}

/// The remote server secret request `p` (answered) is for: one installed, off for exactly that
/// key (`mcp-<name>-key`, bound to `mcp:<its host>`). `None`: another request.
pub fn key_waiting(d: &Dirs, p: &Pending) -> Option<Manifest> {
    let (name, dest, _) = clio_toolhost::pending::secret_of(p)?;
    let server = p.args["server"].as_str()?;
    let mf = m::current_manifest(&root(d), server)?;
    let c = remote::credential(&mf)?;
    (p.tool == clio_toolhost::pending::TOKEN_TOOL
        && c.name == name
        && format!("mcp:{}", c.host) == dest
        && off_for(d, server, remote::NEEDS_KEY))
    .then_some(mf)
}

/// The key of remote server `mf` (`key_waiting`) is in the vault now: the bridge lists its tools
/// with it and it is turned on; else it stays off, the bridge's words in its log. What the model
/// is told besides.
pub fn key_given(port: &Port, mf: &Manifest) -> String {
    let name = &mf.name;
    match turn_on(port, mf, remote::KEY_FAILED) {
        Some(on) => format!("; {on}: call it again"),
        None => format!(
            "; but Clio's bridge could not list the tools of «{name}» with it (/mcp logs {name} says why): it stays off"
        ),
    }
}

/// Remote server `mf`, its credential in the vault now: the bridge lists its tools with it, they
/// are saved (as a start finds them, `observe`: the first time, with their first modes) and it is
/// turned on (`Some`: what is said of it); else it is off for `failed`, the bridge's words in its
/// log only.
pub(super) fn turn_on(port: &Port, mf: &Manifest, failed: &str) -> Option<String> {
    let (d, name) = (&port.dirs, &mf.name);
    let root = root(d);
    let done = probe(port, mf).and_then(|tools| {
        {
            let _l = m::lock_root(&root)?;
            let mut st = m::load_state(&root, name).ok_or("its state does not read")?;
            // A sign-in again or a new key never resets what the person set or unflags a change.
            st.tools = if st.tools.is_empty() {
                m::first_look(&root, mf, "", tools)
            } else {
                m::next_look(&root, mf, &st.tools, tools)
            };
            st.credential += 1;
            m::save_state(&root, &st)?;
        }
        set_on_by(d, name, true, "")
    });
    match done {
        Ok(_) => {
            m::log_event(&root, name, "probe", "ok", "");
            let tools = m::load_state(&root, name)
                .map(|s| s.tools)
                .unwrap_or_default();
            Some(on_text(mf, &tools))
        }
        Err(e) => {
            m::log_event(&root, name, "probe", "failed", &e);
            let _ = set_on_by(d, name, false, failed);
            None
        }
    }
}

/// A remote server's credential marker (Ruling M, `State::credential`), moved at each new
/// credential stored (a sign-in, a key, a renewal, a sign-out): the pool starts a copy again when
/// it moved since the copy started, and a renewal knows by it that another one came first.
pub(super) fn mark(root: &Path, name: &str) -> u64 {
    m::load_state(root, name).map_or(0, |s| s.credential)
}

/// A new credential of remote server `name` is in the vault (or none is): its marker moves, and
/// when it expires is kept: `expires_in` seconds from now, as its authorization server said
/// (none, or 0: not known).
pub(super) fn credential_changed(
    root: &Path,
    name: &str,
    expires_in: Option<u64>,
) -> Result<(), String> {
    let _l = m::lock_root(root)?;
    let mut st = m::load_state(root, name).ok_or("its state does not read")?;
    st.credential += 1;
    let now = u64::try_from(super::now_ms()).unwrap_or(0);
    st.expires_ms = expires_in
        .filter(|s| *s > 0)
        .map_or(0, |s| now.saturating_add(s.saturating_mul(1000)));
    m::save_state(root, &st)
}
