//! Linux: Pi's jail is `bwrap`, with a network namespace of its own.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::{Launch, PiJail, host_mode};

fn strings(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| (*s).to_owned()).collect()
}

/// What starts the jail: `bwrap`.
pub(super) fn program(j: &clio_node::jail::Jail) -> PathBuf {
    j.program().to_path_buf()
}

/// `clio pi-net` forwards inside: the jail's loopback is its own.
pub const FORWARDER_INSIDE: bool = true;

/// The forwarder's address: the jail's own loopback, where nobody else listens.
pub fn forward_addr(_: &mut crate::pi::net::EgressProxy) -> Result<String, String> {
    Ok(crate::pi::net::FORWARD_ADDR.into())
}

/// Nothing to add: the jail has a `/tmp` of its own.
pub(super) fn env(_j: &PiJail) -> Vec<(String, String)> {
    Vec::new()
}

/// What the person installs or turns on when the jail cannot start.
pub(super) const NEEDS: &str =
    "install bubblewrap (bwrap) and prlimit (util-linux), and enable unprivileged user namespaces";

/// The arguments of `bwrap` for Pi's launch `l`.
pub(super) fn args(j: &PiJail, l: &Launch) -> Vec<String> {
    let mut a = strings(&[
        // `--unshare-all` includes the network: a namespace of its own, with a loopback
        // that nobody listens on. The way out is the forwarder and the proxy (see `net`).
        "--unshare-all",
        // No `--die-with-parent`: it is tied to the THREAD that started `bwrap`, and a
        // session is opened from a worker thread that ends right after. Pi (and so the jail)
        // ends by itself when its input closes, also if `clio` is killed.
        "--new-session",
        "--cap-drop",
        "ALL",
        "--ro-bind",
        "/usr",
        "/usr",
    ]);
    for top in ["/bin", "/sbin", "/lib", "/lib32", "/lib64"] {
        match std::fs::symlink_metadata(top) {
            Ok(m) if m.is_symlink() => {
                if let Ok(t) = std::fs::read_link(top) {
                    a.extend(["--symlink".into(), t.display().to_string(), top.into()]);
                }
            }
            Ok(m) if m.is_dir() => a.extend(["--ro-bind".into(), top.into(), top.into()]),
            _ => {}
        }
    }
    // The loader's cache and the certificates TLS needs, and nothing else of /etc: no DNS
    // files, the proxy resolves the provider's name on the host.
    for f in ["/etc/ld.so.cache", "/etc/ssl", "/etc/ca-certificates"] {
        if Path::new(f).exists() {
            a.extend(["--ro-bind".into(), f.into(), f.into()]);
        }
    }
    a.extend(strings(&[
        "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp",
    ]));
    let host = host_mode(l);
    let cwd = l.cwd.display().to_string();
    if host {
        // Before anything that may sit under the home (Node, Pi, Clio's data): those are
        // mounted on top; the empty folder is made read-only at the end.
        a.extend(["--tmpfs".into(), cwd.clone()]);
    }
    // From here on, mounts that may sit under /tmp (the tmpfs above comes first).
    let mut seen = BTreeSet::new();
    let mut bind = |a: &mut Vec<String>, flag: &str, p: &Path| {
        let s = p.display().to_string();
        if seen.insert((flag.to_owned(), s.clone())) {
            a.extend([flag.to_owned(), s.clone(), s]);
        }
    };
    let node_root = l.node.path.parent().and_then(Path::parent);
    if let Some(root) = node_root.filter(|r| r.parent().is_some() && !r.starts_with("/usr")) {
        bind(&mut a, "--ro-bind", root);
    }
    bind(&mut a, "--ro-bind", &l.install.dir);
    // The guard lives inside the install folder, already mounted. One that does not (a
    // symlinked checkout) is mounted too: an extension is a folder with an `index.ts` and
    // its siblings, and that folder is its own; a loose file is mounted alone, because the
    // folder around it holds other things.
    if let Some(g) = l
        .guard
        .as_deref()
        .filter(|g| !g.starts_with(&l.install.dir))
    {
        let own = g.file_name().is_some_and(|n| n == "index.ts");
        bind(&mut a, "--ro-bind", g.parent().filter(|_| own).unwrap_or(g));
    }
    for (k, v) in &l.extra_env {
        let p = Path::new(v);
        match k.as_str() {
            // The prompt: that one file. The socket: its own folder (made for it alone).
            "CLIO_GUARD_PROMPT_FILE" => bind(&mut a, "--ro-bind", p),
            "CLIO_TOOLHOST_SOCKET" => {
                if let Some(d) = p.parent() {
                    bind(&mut a, "--bind", d);
                }
            }
            _ => {}
        }
    }
    bind(&mut a, "--ro-bind", &l.helper);
    bind(&mut a, "--bind", j.proxy.dir());
    for rw in [
        l.paths.agent_dir(),
        l.paths.sessions_dir(),
        l.paths.home_dir(),
    ] {
        bind(&mut a, "--bind", &rw);
    }
    // Clio's enabled skills, read-only: Pi lists them, and nothing in here writes them (S-68).
    if let Some(s) = &l.skills {
        bind(&mut a, "--ro-bind", s);
    }
    if !host {
        bind(&mut a, "--ro-bind", &l.cwd);
    }
    if l.provider.extension.is_some() {
        claude_masks(&mut a, l, host);
    }
    // Last: the launcher may sit under the empty home, and bwrap cannot create its mount point
    // once that is read-only.
    if host {
        a.extend(["--remount-ro".into(), cwd.clone()]);
    }
    a.extend(["--chdir".into(), cwd]);
    a
}

/// The bridge runs Claude Code in the working copy, and Claude Code (and the bridge) load code
/// and settings from there: `.claude/` (hooks, `env`, `apiKeyHelper`), `.pi/claude-bridge.json`
/// (another Claude Code binary, MCP turned back on) and `.mcp.json`. The copy is hostile content
/// (ADR 0009): they are covered with an empty, read-only folder or `/dev/null`. A link is never
/// followed (`prepare` refuses a copy that has one, and a `.mcp.json` that is not a plain file). One that does not exist cannot be covered
/// (`bwrap` would have to create it in the read-only copy); the copy is read-only in here and
/// the toolhost does not write `.claude` or `.pi` (S-16). Claude Code also gets Clio's managed
/// settings, read-only: on its command line from the launcher (read-only too), and again as the
/// machine's policy (a second layer): no hook runs, whatever any other source says.
fn claude_masks(a: &mut Vec<String>, l: &Launch, host: bool) {
    // Host mode: the folder is empty in here, there is nothing of it to cover.
    let kind = |name: &str| {
        std::fs::symlink_metadata(l.cwd.join(name))
            .ok()
            .filter(|_| !host)
            .map(|m| m.file_type())
    };
    for d in [".claude", ".pi"] {
        if kind(d).is_some_and(|t| t.is_dir()) {
            let p = l.cwd.join(d).display().to_string();
            a.extend(["--tmpfs".into(), p.clone(), "--remount-ro".into(), p]);
        }
    }
    if kind(".mcp.json").is_some_and(|t| t.is_file()) {
        a.extend([
            "--ro-bind".into(),
            "/dev/null".into(),
            l.cwd.join(".mcp.json").display().to_string(),
        ]);
    }
    let launcher = l.paths.claude_launcher().display().to_string();
    a.extend([
        "--ro-bind".into(),
        launcher.clone(),
        launcher,
        "--ro-bind".into(),
        l.paths.claude_policy().display().to_string(),
        CLAUDE_POLICY_IN_JAIL.into(),
    ]);
}

/// Where Claude Code 2.1 reads managed settings on Linux.
pub(super) const CLAUDE_POLICY_IN_JAIL: &str = "/etc/claude-code/managed-settings.json";

/// An abstract unix socket on the host (Linux only): the jail must not be able to connect to it.
pub(super) fn abstract_listener() -> Option<(String, std::os::unix::net::UnixListener)> {
    use std::os::linux::net::SocketAddrExt;
    let name = format!(
        "clio-jail-probe-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos())
    );
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(&name).ok()?;
    let l = std::os::unix::net::UnixListener::bind_addr(&addr).ok()?;
    Some((name, l))
}

/// Whether an abstract unix socket of the host can be connected to (Linux only).
pub(crate) fn abstract_reachable(name: &str) -> bool {
    use std::os::linux::net::SocketAddrExt;
    std::os::unix::net::SocketAddr::from_abstract_name(name)
        .ok()
        .is_some_and(|a| std::os::unix::net::UnixStream::connect_addr(&a).is_ok())
}
