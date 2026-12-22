//! The page on the machine's tailnet: `tailscale serve` (never Funnel) proxies
//! `https://<machine>.<tailnet>.ts.net:8443` to the page's own Unix socket
//! (`<data>/web/tailnet.sock`, 0600) while `clio web` runs. Tailscale says who sends each request
//! (`Tailscale-User-Login`, after deleting any the browser sent), and only what comes through that
//! socket trusts it: on 127.0.0.1 any local program could write it. Without Tailscale, without a
//! person who owns the machine on the tailnet, or when any of its commands fails, the page stays
//! on 127.0.0.1 alone.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

/// The tailnet port of the page.
pub(crate) const PORT: u16 = 8443;
/// Who sent a request through `tailscale serve`, as Tailscale says it.
pub(crate) const LOGIN: &str = "Tailscale-User-Login";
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

/// The login of the person who owns this machine on the tailnet (`User[Self.UserID].LoginName`
/// of `tailscale status --json`): none for a tagged machine, which no person owns.
pub(crate) fn owner(status: &str) -> Option<String> {
    let v: Value = serde_json::from_str(status).ok()?;
    let me = &v["Self"];
    if me["Tags"].as_array().is_some_and(|t| !t.is_empty()) {
        return None;
    }
    let Value::Number(id) = &me["UserID"] else {
        return None;
    };
    let login = v["User"][id.to_string()]["LoginName"].as_str()?;
    (!login.is_empty() && login != "tagged-devices").then(|| login.to_owned())
}

/// `login` (a request's `Tailscale-User-Login`) is the machine's owner: never just anyone on the
/// tailnet, which may be shared.
// shortcut: Tailscale Q-encodes a login that is not ASCII, which then never matches (fails
// closed); decode RFC 2047 here if a person with such a login needs the tailnet.
pub(crate) fn is_owner(login: Option<&str>, owner: Option<&str>) -> bool {
    matches!((login, owner), (Some(l), Some(o)) if !o.is_empty() && l == o)
}

/// What the tailnet's port 8443 serves now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Serve {
    Free,
    /// This page's socket, exactly as `up` sets it.
    Ours,
    /// This page's 127.0.0.1 port, as a `clio` before the socket set it: `up` replaces it.
    Before,
    /// Anything else: left as it is.
    Theirs,
}

/// From `tailscale serve status --json`: only the entries of port 8443 count.
pub(crate) fn serve_state(status: &str, dns: &str, port: u16, sock: &Path) -> Option<Serve> {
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
    let ours = |to: String| {
        json!([
            {PORT.to_string(): {"HTTPS": true}},
            {format!("{dns}:{PORT}"): {"Handlers": {"/": {"Proxy": to}}}},
            {},
        ])
    };
    Some(if now == json!([{}, {}, {}]) {
        Serve::Free
    } else if now == ours(target(sock)) {
        Serve::Ours
    } else if now == ours(format!("http://127.0.0.1:{port}")) {
        Serve::Before
    } else {
        Serve::Theirs
    })
}

pub(crate) fn target(sock: &Path) -> String {
    format!("unix:{}", sock.display())
}

/// The page's address on the tailnet.
pub(crate) fn origin(dns: &str) -> String {
    format!("https://{dns}:{PORT}")
}

/// Tailscale's own status, when it answers.
pub(crate) fn status(run: Run) -> Option<String> {
    run(&["status", "--json", "--peers=false"])
}

/// The tailnet name, the machine's owner and what its port 8443 serves, when Tailscale answers.
fn state(run: Run, port: u16, sock: &Path) -> Option<(String, Option<String>, Serve)> {
    let st = status(run)?;
    let dns = dns(&st)?;
    let serve = serve_state(&run(&["serve", "status", "--json"])?, &dns, port, sock)?;
    Some((dns, owner(&st), serve))
}

/// The tailnet name, when its port 8443 serves this page's socket already.
pub(crate) fn served_to(run: Run, port: u16, sock: &Path) -> Option<String> {
    state(run, port, sock).and_then(|(dns, _, s)| (s == Serve::Ours).then_some(dns))
}

/// Puts the page on the tailnet, through its socket `sock`: `Ok(Some((name, owner)))` when served
/// (take it down with [`down`]), `Ok(None)` without Tailscale or when a command failed, `Err` with
/// what to say when port 8443 serves something else (left as it is) or no person owns the
/// machine. An 8443 that a `clio` before this one pointed at the page's port is taken off first.
pub(crate) fn up(run: Run, port: u16, sock: &Path) -> Result<Option<(String, String)>, String> {
    let Some((dns, owner, serve)) = state(run, port, sock) else {
        return Ok(None);
    };
    match serve {
        Serve::Theirs => {
            return Err(crate::tr!(
                "El puerto {PORT} de Tailscale ya sirve otra cosa: la página queda solo en esta máquina.",
                "Tailscale's port {PORT} already serves something else: the page stays on this machine only."
            ));
        }
        Serve::Before => down(run),
        Serve::Free | Serve::Ours => {}
    }
    let Some(owner) = owner else {
        return Err(crate::tr!(
            "Esta máquina no es de una persona en la tailnet (tiene etiquetas): la página queda solo en esta máquina.",
            "No person owns this machine on the tailnet (it is tagged): the page stays on this machine only."
        ));
    };
    let https = format!("--https={PORT}");
    Ok(run(&["serve", "--bg", &https, &target(sock)]).map(|_| (dns, owner)))
}

/// Takes the page off the tailnet (port 8443 alone).
pub(crate) fn down(run: Run) {
    let _ = run(&["serve", &format!("--https={PORT}"), "off"]);
}
