//! macOS: Pi's jail is `sandbox-exec` with a strict Seatbelt profile (`clio_node::seatbelt`): the
//! same paths as under bwrap, and nothing else even exists from inside (a decoy beside them is not
//! seen). The loopback is the machine's: the forwarder listens on a free port, the only one of it
//! the profile opens, and the proxy's socket is the only other way out.

use std::path::{Path, PathBuf};

use clio_node::seatbelt::Profile;

use super::{Launch, PiJail, host_mode};

/// What the person needs when the jail cannot start.
pub(super) const NEEDS: &str =
    "macOS's sandbox-exec must run, and Clio must not run inside another sandbox";

/// What starts the jail: `sandbox-exec` itself. `clio_node`'s jail puts `env -i` in front, to pass
/// an environment in its arguments; Pi's (with the provider's key) is set on the process instead.
pub(super) fn program(_: &clio_node::jail::Jail) -> PathBuf {
    PathBuf::from("/usr/bin/sandbox-exec")
}

/// A free port of the loopback, for this jail's forwarder.
// shortcut: the port is free when chosen and taken by the forwarder a moment later; another
// process that takes it first makes the self-test fail and Pi not start (closed, never open).
// Upgrade: the forwarder picks port 0 and reports it, if that happens in practice.
pub(super) fn forward_addr() -> Result<String, String> {
    let l = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("loopback: {e}"))?;
    let port = l.local_addr().map_err(|e| format!("loopback: {e}"))?.port();
    Ok(format!("127.0.0.1:{port}"))
}

/// The jail's own temporary folder, inside the proxy's (0700, removed with it).
fn tmp(j: &PiJail) -> PathBuf {
    j.proxy.dir().join("tmp")
}

/// Pi's `TMPDIR`: its own folder (bwrap gives it a `/tmp` of its own instead). Claude Code
/// takes its own from `CLAUDE_CODE_TMPDIR` (else it opens `/tmp/claude-<uid>`, out of reach).
pub(super) fn env(j: &PiJail) -> Vec<(String, String)> {
    let t = tmp(j).display().to_string();
    vec![
        ("TMPDIR".into(), t.clone()),
        ("CLAUDE_CODE_TMPDIR".into(), t),
    ]
}

/// The arguments of `sandbox-exec` for Pi's launch `l`: the profile, in a file only this user
/// reads (a process's arguments are readable by every user). A profile that cannot be written
/// names a file that is not there, and the jail does not start.
pub(super) fn args(j: &PiJail, l: &Launch) -> Vec<String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let file = j.proxy.dir().join("pi.sb");
    let _ = std::fs::remove_file(&file);
    let written = profile(j, l).and_then(|text| {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file)
            .and_then(|mut f| f.write_all(text.as_bytes()))
            .map_err(|e| e.to_string())
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&file);
    }
    vec!["-f".into(), file.display().to_string()]
}

fn profile(j: &PiJail, l: &Launch) -> Result<String, String> {
    let port = j
        .forward
        .rsplit(':')
        .next()
        .and_then(|p| p.parse::<u16>().ok())
        .ok_or_else(|| format!("forward address {}", j.forward))?;
    // What Pi needs to be there, as bwrap needs it to mount it: the profile builder takes a path
    // that is not there yet (a wall for one), so a missing install would start a jail with no Pi.
    for (what, path) in [
        ("Node", &l.node.path),
        ("Pi's install", &l.install.dir),
        ("clio", &l.helper),
        ("the working folder", &l.cwd),
    ] {
        if !path.exists() {
            return Err(format!("{what} is not at {}", path.display()));
        }
    }
    let tmp = tmp(j);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let mut p = Profile::strict();
    p.no_new_session();
    // Node and its libraries: the folder above its `bin` (Clio's own Node, or one `setup-node` or
    // `nvm` put there); for a Homebrew Node, the whole prefix, where its libraries live beside it
    // (`libuv` is loaded from `<prefix>/opt`). A prefix holds programs, never the person's data.
    if let Some(root) = l
        .node
        .path
        .canonicalize()
        .ok()
        .as_deref()
        .and_then(node_root)
    {
        p.read(&root)?;
    }
    p.read(&l.node.path)?;
    p.read(&l.install.dir)?;
    if let Some(g) = l
        .guard
        .as_deref()
        .filter(|g| !g.starts_with(&l.install.dir))
    {
        let own = g.file_name().is_some_and(|n| n == "index.ts");
        p.read(g.parent().filter(|_| own).unwrap_or(g))?;
    }
    for (k, v) in &l.extra_env {
        let v = Path::new(v);
        match k.as_str() {
            "CLIO_GUARD_PROMPT_FILE" => {
                p.read(v)?;
            }
            "CLIO_TOOLHOST_SOCKET" => {
                if let Some(d) = v.parent() {
                    p.read_write(d)?.sockets_in(d)?;
                }
            }
            _ => {}
        }
    }
    p.read(&l.helper)?;
    p.read_write(j.proxy.dir())?
        .sockets_in(j.proxy.dir())?
        .own(&tmp)?;
    for rw in [
        l.paths.agent_dir(),
        l.paths.sessions_dir(),
        l.paths.home_dir(),
    ] {
        p.read_write(&rw)?;
    }
    if let Some(s) = &l.skills {
        p.read(s)?;
    }
    // The working copy, read-only. In host mode the working folder is the person's home: Pi
    // stands there and sees only the names in it, which Claude Code needs to start (bwrap puts
    // an empty folder over it; Seatbelt cannot).
    if host_mode(l) {
        p.there(&l.cwd)?;
    } else {
        p.read(&l.cwd)?;
    }
    if l.provider.extension.is_some() {
        claude(&mut p, l)?;
    }
    p.loopback_port(port);
    Ok(p.text())
}

/// The claude connector (ADR 0009, as `claude_masks` under bwrap): the launcher that gives Claude
/// Code Clio's policy, read-only; the copy's `.claude/`, `.pi/` and `.mcp.json` (hooks, `env`, an
/// MCP server, another Claude Code) denied, there or not; and the machine's own policy denied,
/// which would otherwise set the launcher's aside. The strict profile does not open those two
/// folders either: the walls keep them shut whatever is opened later.
fn claude(p: &mut Profile, l: &Launch) -> Result<(), String> {
    p.read(&l.paths.claude_launcher())?;
    if !host_mode(l) {
        for name in super::CLAUDE_PATHS {
            p.wall(&l.cwd.join(name))?;
        }
    }
    for machine in [
        "/Library/Application Support/ClaudeCode",
        "/Library/Managed Preferences",
    ] {
        p.wall(Path::new(machine))?;
    }
    Ok(())
}

/// What Node needs read to start, from its real path.
fn node_root(node: &Path) -> Option<PathBuf> {
    let brew = node
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "Cellar"))
        .and_then(Path::parent);
    brew.or_else(|| node.parent()?.parent())
        .filter(|r| r.parent().is_some())
        .map(Path::to_path_buf)
}

/// A unix socket of the host, outside everything the jail opens: the jail must not reach it.
/// Removed when dropped.
pub(super) struct HostSocket {
    path: PathBuf,
    _listener: std::os::unix::net::UnixListener,
}

impl Drop for HostSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub(super) fn abstract_listener() -> Option<(String, HostSocket)> {
    let path = std::env::temp_dir().join(format!(
        "clio-pi-probe-{}-{}.sock",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos())
    ));
    let l = std::os::unix::net::UnixListener::bind(&path).ok()?;
    Some((
        path.display().to_string(),
        HostSocket { path, _listener: l },
    ))
}

/// Whether a host unix socket can be connected to.
pub(crate) fn abstract_reachable(path: &str) -> bool {
    std::os::unix::net::UnixStream::connect(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::node_root;
    use std::path::Path;

    #[test]
    fn node_is_read_from_its_own_folder_or_its_homebrew_prefix() {
        let r = |p: &str| node_root(Path::new(p)).map(|r| r.display().to_string());
        assert_eq!(
            r("/opt/homebrew/Cellar/node/24.1.0/bin/node").as_deref(),
            Some("/opt/homebrew")
        );
        assert_eq!(
            r("/Users/me/.clio/node/v22.19.0/bin/node").as_deref(),
            Some("/Users/me/.clio/node/v22.19.0")
        );
        // Never the whole disk.
        assert_eq!(r("/bin/node"), None);
    }
}
