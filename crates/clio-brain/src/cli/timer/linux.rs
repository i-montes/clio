//! Linux: a systemd user timer, `~/.config/systemd/user/clio-services.{service,timer}`, started
//! with the person's own `systemctl --user` (no root).

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::cli::{Res, io_err};

/// The timer's two units, in `~/.config/systemd/user`.
pub(crate) const UNITS: [&str; 2] = ["clio-services.service", "clio-services.timer"];

/// Whether the person's user manager answers (none in a container or a session without systemd).
pub(crate) fn ready(systemctl: &Path) -> bool {
    call(Some(systemctl), &["show-environment"]).is_ok()
}

/// Restarts the timer (after `clio update` replaced the binary it runs).
pub(crate) fn restart(systemctl: &Path) -> bool {
    clio_core::child::command(systemctl)
        .args(["--user", "restart", UNITS[1]])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn unit_dir(home: &Path) -> PathBuf {
    home.join(".config/systemd/user")
}

/// Both unit files are there, as files (a link at either path is not one of them).
pub(crate) fn files_exist(home: &Path) -> bool {
    UNITS.iter().all(|u| {
        fs::symlink_metadata(unit_dir(home).join(u)).is_ok_and(|m| m.file_type().is_file())
    })
}

/// A unit file, 0600, written as a new file beside it (`O_EXCL|O_NOFOLLOW`) and renamed over
/// its path: a link there, symbolic or hard, is replaced, never written through, so no file of
/// the person's it points at changes.
fn write_unit(p: &Path, text: &str) -> Res<()> {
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

/// The two units: a oneshot that runs `clio services run-due`, every minute, catching up once
/// after the machine was off (`Persistent`).
fn units(exe: &Path) -> Res<[(&'static str, String); 2]> {
    let e = exe.display().to_string();
    if !exe.is_absolute()
        || e.chars()
            .any(|c| c.is_whitespace() || c.is_control() || "%\\\"'$;".contains(c))
    {
        return Err(format!(
            "{e}: the timer needs a plain absolute path to clio"
        ));
    }
    Ok([
        (
            UNITS[0],
            format!(
                "# Written by `clio services enable`; `clio services disable` removes it.\n[Unit]\nDescription=Clio's services: run what is due\n\n[Service]\nType=oneshot\nExecStart={e} services run-due\nNoNewPrivileges=yes\nUMask=0077\n"
            ),
        ),
        (
            UNITS[1],
            "# Written by `clio services enable`; `clio services disable` removes it.\n[Unit]\nDescription=Clio's services, every minute\n\n[Timer]\nOnCalendar=minutely\nPersistent=true\nAccuracySec=10s\n\n[Install]\nWantedBy=timers.target\n".to_owned(),
        ),
    ])
}

pub(crate) fn tool() -> Option<PathBuf> {
    if let Some(d) = crate::cli::setup::test_system() {
        return Some(d.join("systemctl")).filter(|p| p.is_file());
    }
    ["/usr/bin/systemctl", "/bin/systemctl"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
}

fn call(systemctl: Option<&Path>, args: &[&str]) -> Res<()> {
    let Some(s) = systemctl else { return Ok(()) };
    // Captured, never on the terminal (the installer's screen may be up): what it said goes in
    // the error, its last line.
    let out = clio_core::child::command(s)
        .arg("--user")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("systemctl: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let why = said
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    Err(format!(
        "systemctl --user {} failed ({}){}",
        args.join(" "),
        out.status,
        if why.is_empty() {
            String::new()
        } else {
            format!(": {}", why.trim())
        }
    ))
}

/// `clio services enable`: writes the two unit files (0600) and starts the timer with the
/// person's own `systemctl --user` (`systemctl`: `None` writes the files only). No root.
pub(crate) fn enable_in(home: &Path, exe: &Path, systemctl: Option<&Path>) -> Res<Vec<String>> {
    let dir = unit_dir(home);
    fs::create_dir_all(&dir).map_err(|e| io_err(&dir, &e))?;
    let mut out = vec!["clio services enable writes these files, and nothing else:".to_owned()];
    for (name, text) in units(exe)? {
        let p = dir.join(name);
        write_unit(&p, &text)?;
        out.push(format!("  {}", p.display()));
    }
    call(systemctl, &["daemon-reload"])?;
    call(systemctl, &["enable", "--now", UNITS[1]])?;
    out.push(format!(
        "the timer runs `{} services run-due` every minute",
        exe.display()
    ));
    if let Some(u) = clio_core::sys::user_name()
        && !Path::new("/var/lib/systemd/linger").join(&u).exists()
    {
        out.push(format!(
            "lingering is off for {u}: the timer stops when you log out. To keep it running, run this yourself (Clio does not): loginctl enable-linger {u}"
        ));
    }
    Ok(out)
}

/// `clio services disable`: stops the timer and removes exactly the two unit files.
pub(crate) fn disable_in(home: &Path, systemctl: Option<&Path>) -> Res<Vec<String>> {
    // Stopping may fail when it was never started: the files go anyway.
    let stopped = call(systemctl, &["disable", "--now", UNITS[1]]);
    let mut out = vec![];
    for name in UNITS {
        let p = unit_dir(home).join(name);
        match fs::remove_file(&p) {
            Ok(()) => out.push(format!("removed {}", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(&p, &e)),
        }
    }
    call(systemctl, &["daemon-reload"])?;
    if let Err(e) = stopped {
        out.push(format!("({e})"));
    }
    out.push("the timer is off: services run only with clio services run <name>".into());
    Ok(out)
}

/// Whether the timer runs: its two files are there and the person's systemd says it is active
/// (not asked when the files are missing). With the `systemctl` given (`None`: it is not active).
pub(crate) fn on(home: &Path, systemctl: Option<&Path>) -> bool {
    files_exist(home)
        && systemctl.is_some_and(|s| {
            clio_core::child::command(s)
                .args(["--user", "is-active", "--quiet", UNITS[1]])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|st| st.success())
        })
}
