//! Linux: a systemd user timer, `~/.config/systemd/user/clio-services.{service,timer}`, started
//! with the person's own `systemctl --user` (no root).

use std::fs;
use std::path::{Path, PathBuf};

use crate::cli::words::pick;
use crate::cli::{Res, io_err};

/// The program that sets the timer up, as the installer looks for it.
pub(crate) const TOOL: &str = "systemctl";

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

/// The two units: a oneshot that runs `clio services run-due`, every minute, catching up once
/// after the machine was off (`Persistent`).
fn units(exe: &Path) -> Res<[(&'static str, String); 2]> {
    let e = super::plain_exe(exe)?;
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
    let mut out = vec![
        pick(
            "clio services enable escribe estos archivos, y nada más:",
            "clio services enable writes these files, and nothing else:",
        )
        .to_owned(),
    ];
    for (name, text) in units(exe)? {
        let p = dir.join(name);
        super::write_unit(&p, &text)?;
        out.push(format!("  {}", p.display()));
    }
    call(systemctl, &["daemon-reload"])?;
    call(systemctl, &["enable", "--now", UNITS[1]])?;
    out.push(crate::tr!(
        "el temporizador corre `{} services run-due` cada minuto",
        "the timer runs `{} services run-due` every minute",
        exe.display()
    ));
    if let Some(u) = clio_core::sys::user_name()
        && !Path::new("/var/lib/systemd/linger").join(&u).exists()
    {
        out.push(crate::tr!(
            "lingering está apagado para {u}: el temporizador se detiene cuando cierras la sesión. Para que siga, corre esto tú (Clio no lo hace): loginctl enable-linger {u}",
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
            Ok(()) => out.push(crate::tr!("quitado {}", "removed {}", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(&p, &e)),
        }
    }
    call(systemctl, &["daemon-reload"])?;
    if let Err(e) = stopped {
        out.push(format!("({e})"));
    }
    out.push(
        pick(
            "el temporizador está apagado: los servicios solo corren con clio services run <nombre>",
            "the timer is off: services run only with clio services run <name>",
        )
        .into(),
    );
    Ok(out)
}

/// Whether the timer runs: its two files are there and the person's systemd says it is active
/// (not asked when the files are missing). With the `systemctl` given (`None`: it is not active).
/// Linux runs at boot with linger: `sudo loginctl enable-linger` (`clio doctor` says so).
pub(crate) fn daemon(_exe: &Path, _file: bool) -> Res<Vec<String>> {
    Err("clio services daemon is for macOS: on Linux the timer runs at boot with sudo loginctl enable-linger $USER".into())
}

pub(crate) fn daemon_installed() -> bool {
    false
}

pub(crate) fn session_after_restart() -> bool {
    true
}

/// There is no LaunchDaemon to look for on Linux.
#[cfg(test)]
pub(crate) fn daemon_at(_: &Path) {}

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
