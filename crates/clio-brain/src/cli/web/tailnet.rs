//! The page on the machine's tailnet: `tailscale serve` (never Funnel) proxies
//! `https://<machine>.<tailnet>.ts.net:8443` to the page's 127.0.0.1 port while `clio web` runs.
//! Without Tailscale, or when any of its commands fails, the page stays on 127.0.0.1 alone.

use std::io::Read;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

/// The tailnet port of the page.
pub(crate) const PORT: u16 = 8443;
/// A `tailscaled` that hangs does not hang `clio web`.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Runs `tailscale` with these arguments: its output when it ended well in time (a test's own,
/// so none runs the real one).
pub(crate) type Run = fn(&[&str]) -> Option<String>;

/// The real `tailscale`, from `PATH`, killed after [`TIMEOUT`].
pub(crate) fn tailscale(args: &[&str]) -> Option<String> {
    use std::process::Stdio;
    let mut child = clio_core::child::command("tailscale")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        out.read_to_string(&mut s).map(|_| s)
    });
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return reader.join().ok()?.ok().filter(|_| st.success()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// The machine's tailnet name, from `tailscale status --json`, when Tailscale is running.
pub(crate) fn dns(status: &str) -> Option<String> {
    let v: Value = serde_json::from_str(status).ok()?;
    if v["BackendState"] != "Running" {
        return None;
    }
    let name = v["Self"]["DNSName"].as_str()?.trim_end_matches('.');
    let ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    ok.then(|| name.to_ascii_lowercase())
}

/// What the tailnet's port 8443 serves now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Serve {
    Free,
    /// This page's port on 127.0.0.1, exactly as `up` sets it.
    Ours,
    /// Anything else: left as it is.
    Theirs,
}

/// From `tailscale serve status --json`: only the entries of port 8443 count.
pub(crate) fn serve_state(status: &str, dns: &str, port: u16) -> Option<Serve> {
    let v: Value = if status.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(status).ok()?
    };
    let of_8443 = |m: &Value| -> Value {
        let keep = |k: &str| k == PORT.to_string() || k.ends_with(&format!(":{PORT}"));
        let m = m.as_object().map(|o| {
            o.iter()
                .filter(|(k, _)| keep(k))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect::<Map<_, _>>()
        });
        Value::Object(m.unwrap_or_default())
    };
    let now = json!([
        of_8443(&v["TCP"]),
        of_8443(&v["Web"]),
        of_8443(&v["AllowFunnel"])
    ]);
    let ours = json!([
        {PORT.to_string(): {"HTTPS": true}},
        {format!("{dns}:{PORT}"): {"Handlers": {"/": {"Proxy": target(port)}}}},
        {},
    ]);
    Some(if now == json!([{}, {}, {}]) {
        Serve::Free
    } else if now == ours {
        Serve::Ours
    } else {
        Serve::Theirs
    })
}

fn target(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// The page's address on the tailnet.
pub(crate) fn origin(dns: &str) -> String {
    format!("https://{dns}:{PORT}")
}

/// The tailnet name and what its port 8443 serves, when Tailscale answers.
fn state(run: Run, port: u16) -> Option<(String, Serve)> {
    let dns = dns(&run(&["status", "--json", "--peers=false"])?)?;
    let serve = serve_state(&run(&["serve", "status", "--json"])?, &dns, port)?;
    Some((dns, serve))
}

/// The tailnet name, when its port 8443 serves this page's `port` already.
pub(crate) fn served_to(run: Run, port: u16) -> Option<String> {
    state(run, port).and_then(|(dns, s)| (s == Serve::Ours).then_some(dns))
}

/// Puts the page on the tailnet: `Ok(Some(name))` when served (take it down with [`down`]),
/// `Ok(None)` without Tailscale or when a command failed, `Err` with what to say when port 8443
/// serves something else (left as it is).
pub(crate) fn up(run: Run, port: u16) -> Result<Option<String>, String> {
    let Some((dns, serve)) = state(run, port) else {
        return Ok(None);
    };
    if serve == Serve::Theirs {
        return Err(crate::tr!(
            "El puerto {PORT} de Tailscale ya sirve otra cosa: la página queda solo en esta máquina.",
            "Tailscale's port {PORT} already serves something else: the page stays on this machine only."
        ));
    }
    let https = format!("--https={PORT}");
    Ok(run(&["serve", "--bg", &https, &target(port)]).map(|_| dns))
}

/// Takes the page off the tailnet (port 8443 alone).
pub(crate) fn down(run: Run) {
    let _ = run(&["serve", &format!("--https={PORT}"), "off"]);
}
