//! `McpPort::look` (spec `2026-11-28-remote-mcp-design.md`, section 4; Ruling F): Clio's bridge
//! started as `look`, with no credential, in a service's jail whose only hosts are the address's,
//! then, when the server signs in at another host, once more with that host too, for its metadata
//! only. A start's hosts are fixed before it starts, so the first start names that host and does
//! not reach it. What the bridge prints is the server's (outside text): read up to a bound, never
//! an instruction; its failures reach the model in Clio's fixed words, the bridge's own in the
//! server's log.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use clio_toolhost::mcp::{self as m, remote};
use clio_toolhost::services::host_of;
use serde_json::{Value, json};

use super::mcp_servers::{Port, root};
use super::mkdir_private;
use super::services::{Prepared, Spec, quote};
use super::tui::sanitize;

/// One start's time.
const LOOK_SECS: u64 = 60;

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
    let ran = run(port, name, &format!("{request}\n"), network)?;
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

/// One start of the bridge as `look` in a service's jail (`Port::spawn`'s Node flags and proxy
/// variable), reaching `network` only, `request` on its input; its output read up to the pool's
/// line limit.
fn run(port: &Port, name: &str, request: &str, network: &[String]) -> Result<Ran, String> {
    #[cfg(test)]
    if let Some(r) = SEAM.with_borrow_mut(|s| s.as_mut().map(|f| f(network, request))) {
        return Ok(r);
    }
    let root = root(&port.dirs);
    let bridge = port.bridge().map_err(|e| {
        m::log_event(&root, name, "bridge", "failed", &sanitize::line(&e));
        format!("Clio's bridge to remote servers could not be put in place; see /mcp logs {name}")
    })?;
    let dir = bridge.parent().unwrap_or(Path::new("/")).to_path_buf();
    let home = root.join("look").join(format!(
        "{name}-{}-{}",
        std::process::id(),
        LOOKS.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&home);
    mkdir_private(&home)?;
    let out = (|| {
        let command = format!(
            "exec {} --disable-wasm-trap-handler {} look",
            quote(&port.node.display().to_string()),
            quote(&bridge.display().to_string())
        );
        let mut shows = vec![dir.clone()];
        shows.extend(port.windows()?);
        let spec = Spec {
            tool: "mcp",
            name,
            command: &command,
            stdin: true,
            cwd: dir.clone(),
            home: home.clone(),
            network,
            secrets: &[],
            reads: &[],
            writes: &[],
            own: vec![home.clone()],
            shows,
            env: vec![("NODE_USE_ENV_PROXY".into(), "1".into())],
            cpu_percent: 100,
            memory_mb: m::DEFAULT_LIMITS.memory_mb,
            seconds: LOOK_SECS,
        };
        let Prepared::Ready {
            mut job,
            mut input,
            proxy,
            ..
        } = port.runner()?.prepare(&spec)?
        else {
            return Err("the bridge's jail could not be prepared".to_owned());
        };
        job.job.max_output = m::MAX_LINE;
        input.extend_from_slice(request.as_bytes());
        let out = port.jail.run_service(&job, input, &|| false);
        drop(proxy);
        out.map(|(o, _)| o)
    })();
    let _ = fs::remove_dir_all(&home);
    let o = out?;
    Ok(Ran {
        stdout: o.stdout,
        stderr: o.stderr,
        code: o.exit_code,
        timed_out: o.timed_out,
    })
}
