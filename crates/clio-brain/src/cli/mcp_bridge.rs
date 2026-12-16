//! Clio's bridge to remote MCP servers: `mcp/bridge/` in the repository (`bridge.mjs`, the
//! `package.json` that pins the SDK, its lockfile), carried in the binary as `pi::install` carries
//! Pi's, and installed once into `<data>/mcp/bridge/<digest>/` with the jailed `npm ci
//! --ignore-scripts` a catalog server gets (`Port::npm`: only the registry reachable). The folder
//! is named by the files' digest, so a Clio that carries other files installs another folder; the
//! older one goes in the maintenance step (`prune`), once the new one is whole.
//!
//! Whole: the three files byte for byte the ones carried, and `node_modules` exactly the tree npm
//! installed and Clio checked (its digest, written last, in `TREE`). Anything else is installed
//! again, never run. The install is made in a staging folder and renamed into place: a crash
//! leaves no folder that looks whole. One install at a time on the machine (`<root>/bridge.lock`):
//! one that waited for another finds the folder whole and installs nothing, and a whole folder,
//! which another `clio` may be running from, is never removed.

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::home::Dirs;
use super::mcp_servers::{INSTALL_SECS, Port, registry_lock, root, tree_digest};
use super::{Res, io_err, mkdir_private, write_private};

pub const BRIDGE_MJS: &str = include_str!("../../../../mcp/bridge/bridge.mjs");
pub const PACKAGE_JSON: &str = include_str!("../../../../mcp/bridge/package.json");
pub const PACKAGE_LOCK: &str = include_str!("../../../../mcp/bridge/package-lock.json");
/// The bridge needs Node 22.21 or newer: Node honours the proxy variables from there.
pub const MIN_NODE: (u32, u32, u32) = (22, 21, 0);
/// The digest of the installed `node_modules`, in the bridge's folder.
pub const TREE: &str = "node_modules.sha256";
const FILES: [(&str, &str); 3] = [
    ("bridge.mjs", BRIDGE_MJS),
    ("package.json", PACKAGE_JSON),
    ("package-lock.json", PACKAGE_LOCK),
];

/// `<root>/bridge/<16 hex>`: the first 16 hex characters of the SHA-256 over the three files in
/// `FILES`' order, each as its name, a NUL, its length in bytes in decimal, a NUL and its bytes.
pub fn dir(root: &Path) -> PathBuf {
    let mut h = Sha256::new();
    for (name, body) in FILES {
        h.update(format!("{name}\0{}\0", body.len()));
        h.update(body);
    }
    let hex: String = h.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    root.join("bridge").join(hex)
}

/// The three files are the ones Clio carries and `node_modules` the tree that was installed.
pub fn whole(dir: &Path) -> bool {
    FILES
        .iter()
        .all(|(name, body)| fs::read(dir.join(name)).is_ok_and(|b| b == body.as_bytes()))
        && fs::read_to_string(dir.join(TREE))
            .is_ok_and(|t| tree_digest(&dir.join("node_modules")).is_ok_and(|d| d == t))
}

/// The doctor's line: installed and whole, or not installed yet.
pub fn status(d: &Dirs) -> String {
    let dir = dir(&root(d));
    if whole(&dir) {
        crate::tr!(
            "el puente a servidores MCP remotos está instalado y completo en {}",
            "the bridge to remote MCP servers is installed and whole in {}",
            dir.display()
        )
    } else {
        super::words::pick(
            "el puente a servidores MCP remotos todavía no está instalado: `clio update`, `clio setup` o el primer servidor remoto lo instala",
            "the bridge to remote MCP servers is not installed yet: `clio update`, `clio setup` or the first remote server installs it",
        )
        .into()
    }
}

/// The installed `bridge.mjs`, installed first when its folder is missing or not whole; Node at
/// `port.node` must be one it runs on.
pub fn ensure(port: &Port, root: &Path) -> Res<PathBuf> {
    let v = clio_brain::pi::install::node_version(&port.node).map_err(|e| e.to_string())?;
    if v < MIN_NODE {
        return Err(format!(
            "the bridge to remote MCP servers needs Node 22.21 or newer, and the Node at {} is {}.{}.{}: `clio update` brings Clio's own",
            port.node.display(),
            v.0,
            v.1,
            v.2
        ));
    }
    let dir = dir(root);
    if !whole(&dir) {
        install(port, &dir)?;
    }
    Ok(dir.join("bridge.mjs"))
}

/// Under the install lock, unless another install made `dir` whole meanwhile: the three files
/// written into a staging folder, `npm ci` there, the tree checked and its digest written, then
/// renamed to `dir`. npm's words are in the error.
fn install(port: &Port, dir: &Path) -> Res<()> {
    let failed = |step: &str, detail: &str| {
        format!("the bridge to remote MCP servers was not installed: {step} failed ({detail})")
    };
    let parent = dir.parent().ok_or("the bridge's folder has no parent")?;
    mkdir_private(parent)?;
    let lock = parent.with_file_name("bridge.lock");
    let held = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&lock)
        .map_err(|e| io_err(&lock, &e))?;
    // Bounded: whoever holds it runs npm within `INSTALL_SECS`.
    rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|e| format!("{}: {e}", lock.display()))?;
    if whole(dir) {
        return Ok(());
    }
    let stage = parent.join(format!(".stage-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    mkdir_private(&stage)?;
    let done = (|| {
        for (name, body) in FILES {
            write_private(&stage.join(name), body.as_bytes())?;
        }
        let args = [
            "ci",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--loglevel=error",
        ];
        port.npm(
            &args,
            Some(&stage),
            std::slice::from_ref(&stage),
            INSTALL_SECS,
            true,
        )
        .map_err(|e| failed("npm ci", &e))?;
        check(&stage).map_err(|e| failed("the lockfile check", &e))?;
        let tree =
            tree_digest(&stage.join("node_modules")).map_err(|e| failed("reading the tree", &e))?;
        write_private(&stage.join(TREE), tree.as_bytes())?;
        // Not whole (checked under the lock): a folder left half made or changed on disk.
        let _ = fs::remove_dir_all(dir);
        fs::rename(&stage, dir).map_err(|e| io_err(dir, &e))
    })();
    let _ = fs::remove_dir_all(&stage);
    done
}

/// The lockfile check a catalog server gets (exactly the lockfile Clio carries, every package a
/// tarball from the registry with an integrity), and npm's record of what it installed
/// (`node_modules/.package-lock.json`) exactly the lockfile's packages.
fn check(stage: &Path) -> Res<()> {
    let (lock, _) = registry_lock(stage, Some(PACKAGE_LOCK))?;
    let mut want = lock["packages"].clone();
    if let Some(o) = want.as_object_mut() {
        o.remove("");
    }
    let p = stage.join("node_modules/.package-lock.json");
    let got: Value = serde_json::from_str(&fs::read_to_string(&p).map_err(|e| io_err(&p, &e))?)
        .map_err(|e| format!("{}: {e}", p.display()))?;
    if got["packages"] != want {
        return Err("npm did not install exactly the lockfile's packages".into());
    }
    Ok(())
}

/// The maintenance step's (`clio setup`, `clio update`), never `ensure`'s: an older `clio` may
/// still run its bridge from its own folder. Once this Clio's folder is whole, the bridge's other
/// folders (16 hex characters, another digest) go, and the staging folders last changed more than
/// a day ago: an install's npm ends within `INSTALL_SECS`, so none of those is a live one.
pub fn prune(root: &Path) {
    let dir = dir(root);
    if !whole(&dir) {
        return;
    }
    let day = std::time::Duration::from_secs(86_400);
    for e in fs::read_dir(root.join("bridge"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = e.file_name();
        let name = name.to_string_lossy();
        let other =
            e.path() != dir && name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit());
        let stale = name.starts_with(".stage-")
            && e.metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|a| a > day));
        if other || stale {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}
