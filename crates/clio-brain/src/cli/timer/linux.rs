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

/// The page's service: `~/.config/systemd/user/clio-web.service`.
pub(crate) const WEB_UNIT: &str = "clio-web.service";

/// `clio web --serve`, started with the person's user manager (at boot with lingering) and again
/// when it fails; its own stop (the page's button, the code's alarm) ends well and stays.
fn web_unit(exe: &Path, path: Option<&str>) -> Res<String> {
    let e = super::plain_exe(exe)?;
    let env = super::plain_path(path)
        .map(|p| format!("Environment=PATH={p}\n"))
        .unwrap_or_default();
    Ok(format!(
        "# Written by `clio web` (or /web in the chat); `clio uninstall` removes it.\n[Unit]\nDescription=Clio's page\n\n[Service]\nExecStart={e} web --serve\n{env}Restart=on-failure\nRestartSec=5\nNoNewPrivileges=yes\nUMask=0077\n\n[Install]\nWantedBy=default.target\n"
    ))
}

/// Writes the page's unit (0600) and enables it, so it starts at boot; does not start it.
pub(crate) fn web_install(
    home: &Path,
    exe: &Path,
    path: Option<&str>,
    systemctl: Option<&Path>,
) -> Res<()> {
    let dir = unit_dir(home);
    fs::create_dir_all(&dir).map_err(|e| io_err(&dir, &e))?;
    super::write_unit(&dir.join(WEB_UNIT), &web_unit(exe, path)?)?;
    call(systemctl, &["daemon-reload"])?;
    call(systemctl, &["enable", WEB_UNIT])
}

/// With lingering off the person's user manager, and the page with it, stops at their logout:
/// what they run to keep it (Clio does not).
pub(crate) fn web_after_logout() -> Option<String> {
    let sys = crate::cli::setup::Sys::from_env();
    let u = sys.user.clone().filter(|_| sys.linger_off())?;
    Some(crate::tr!(
        "lingering está apagado para {u}: la página se detiene cuando cierras la sesión. Para que siga, corre esto tú (Clio no lo hace): loginctl enable-linger {u}",
        "lingering is off for {u}: the page stops when you log out. To keep it running, run this yourself (Clio does not): loginctl enable-linger {u}"
    ))
}

/// Starts the page's service, or starts it again with its file as it is now.
pub(crate) fn web_restart(_home: &Path, systemctl: Option<&Path>) -> Res<()> {
    call(systemctl, &["restart", WEB_UNIT])
}

/// The page's unit is there and its service runs.
pub(crate) fn web_on(home: &Path, systemctl: Option<&Path>) -> bool {
    fs::symlink_metadata(unit_dir(home).join(WEB_UNIT)).is_ok_and(|m| m.file_type().is_file())
        && systemctl.is_some_and(|s| {
            clio_core::child::command(s)
                .args(["--user", "is-active", "--quiet", WEB_UNIT])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|st| st.success())
        })
}

/// Stops the page's service and removes exactly its unit file (`clio uninstall`).
pub(crate) fn web_remove(home: &Path, systemctl: Option<&Path>) -> Res<()> {
    // Stopping fails when it was never there: the file goes anyway.
    let _ = call(systemctl, &["disable", "--now", WEB_UNIT]);
    let p = unit_dir(home).join(WEB_UNIT);
    match fs::remove_file(&p) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_err(&p, &e)),
    }
    // No user manager to tell (no session): the file is gone all the same.
    let _ = call(systemctl, &["daemon-reload"]);
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    // The page's unit runs `clio web --serve` with the person's plain PATH, at boot and again
    // when it fails (never when it ends well: the page's button, the code's alarm), 0600; a path
    // that is not plain writes nothing, and a PATH that is not plain is left out. The person's
    // own systemctl --user enables it (no start, no root), and removing takes exactly its file.
    #[test]
    fn the_page_unit_serves_at_boot_and_after_a_failure_only() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let log = t.path().join("log");
        let fake = t.path().join("systemctl");
        fs::write(
            &fake,
            format!("#!/bin/sh\necho \"$@\" >> {}\n", log.display()),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        let exe = Path::new("/usr/local/bin/clio");
        web_install(&home, exe, Some("/usr/local/bin:/usr/bin"), Some(&fake)).unwrap();
        let p = unit_dir(&home).join(WEB_UNIT);
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let text = fs::read_to_string(&p).unwrap();
        for want in [
            "ExecStart=/usr/local/bin/clio web --serve\n",
            "Environment=PATH=/usr/local/bin:/usr/bin\n",
            "Restart=on-failure\n",
            "UMask=0077\n",
            "WantedBy=default.target\n",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            "--user daemon-reload\n--user enable clio-web.service\n"
        );
        let unit = |path| web_unit(exe, path).unwrap();
        assert!(!unit(Some("/a b:/usr/bin")).contains("PATH"));
        assert!(!unit(Some("/x\n[Service]")).contains("PATH"));
        assert!(!unit(None).contains("PATH"));
        let other = t.path().join("other");
        assert!(web_install(&other, Path::new("/opt/my clio/clio"), None, None).is_err());
        assert!(!unit_dir(&other).join(WEB_UNIT).exists());

        web_restart(&home, Some(&fake)).unwrap();
        web_remove(&home, Some(&fake)).unwrap();
        assert!(!p.exists());
        let asked = fs::read_to_string(&log).unwrap();
        assert!(
            asked.ends_with(
                "--user restart clio-web.service\n--user disable --now clio-web.service\n--user daemon-reload\n"
            ),
            "{asked}"
        );
        assert!(web_remove(&home, Some(&fake)).is_ok(), "nothing to remove");
    }
}
