//! The services timer: what runs `clio services run-due` every minute as the person, set up by
//! their own clio, never the model. How is the system's (`linux.rs`: a systemd user timer; `macos.rs`: a launchd LaunchAgent); when,
//! and the person's choice of off, are `services.rs`'s.

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;

#[cfg(test)]
pub(crate) use os::daemon_at;
/// `tool()`: the system's scheduler program, if this machine has one (under `CLIO_TEST_SYSTEM`,
/// the tests' double). `enable_in` / `disable_in`: set the timer up or take it away (`None`:
/// the files only). `files_exist`, `on`: whether it is there, and running. `ready`: whether the
/// scheduler answers. `restart`: after the binary it runs was replaced.
pub(crate) use os::{TOOL, disable_in, enable_in, files_exist, on, ready, restart, tool};
/// `daemon`: `clio services daemon`, how the person installs what runs at boot with nobody
/// logged in (macOS; Linux has `loginctl enable-linger`). `daemon_installed`: it is there.
/// `session_after_restart`: a restart opens the person's session by itself (macOS: FileVault or
/// automatic login; Linux has no login window to wait at, lingering is its question).
pub(crate) use os::{daemon, daemon_installed, session_after_restart};
/// The page's service (`clio web --serve`), beside the timer and set up the same way:
/// `web_install` writes its file and tells the system (`None`: the file only), `web_restart`
/// (re)starts it with that file, `web_on` says whether it runs, `web_remove` takes it away.
/// `web_after_logout`: what to tell the person when it would stop at their logout.
pub(crate) use os::{web_after_logout, web_install, web_on, web_remove, web_restart};

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::cli::{Res, io_err};

/// `exe` as the timer's file names it: absolute, and nothing a unit file or a plist could read as
/// more than a path.
fn plain_exe(exe: &Path) -> Res<String> {
    let e = exe.display().to_string();
    if !exe.is_absolute() || !plain(&e) {
        return Err(format!(
            "{e}: the timer needs a plain absolute path to clio"
        ));
    }
    Ok(e)
}

/// Nothing a unit file or a plist could read as more than text.
fn plain(s: &str) -> bool {
    !s.chars()
        .any(|c| c.is_whitespace() || c.is_control() || "%\\\"'$;<>&".contains(c))
}

/// The `PATH` of the page's service, which starts the person's programs (`tailscale`, an MCP
/// server): theirs when it is plain, else none (the system's).
fn plain_path(path: Option<&str>) -> Option<&str> {
    path.filter(|p| !p.is_empty() && plain(p))
}

/// A unit file (or the vault's file seal on macOS), 0600, written as a new file beside it (`O_EXCL|O_NOFOLLOW`) and renamed over
/// its path: a link there, symbolic or hard, is replaced, never written through, so no file of
/// the person's it points at changes.
pub(crate) fn write_unit(p: &Path, text: &str) -> Res<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    let tmp = p.with_file_name(format!(".{name}.new"));
    // A leftover of a run cut short (or a link put there): the name only, never what it points at.
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(&tmp, &e)),
    }
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
        .open(&tmp)
        .map_err(|e| io_err(&tmp, &e))?;
    let written = f
        .set_permissions(fs::Permissions::from_mode(0o600))
        .and_then(|()| f.write_all(text.as_bytes()))
        .and_then(|()| fs::rename(&tmp, p));
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(p, &e));
    }
    Ok(())
}
