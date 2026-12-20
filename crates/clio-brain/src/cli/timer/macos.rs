//! macOS: a LaunchAgent, `~/Library/LaunchAgents/com.clio.services.plist`, loaded into the
//! person's own GUI domain with their `launchctl` (no root). launchd runs it every 60 s and once
//! when it loads; a Mac asleep skips the runs it missed and runs at the next interval, at most a
//! minute after it wakes (what `Persistent=true` is on Linux).
//!
//! A Mac with neither FileVault nor automatic login waits at the login window after a restart,
//! and a LaunchAgent with it: there the person installs, once and with `sudo`, a LaunchDaemon
//! that runs the same command as them at boot (`clio services daemon` says how; what
//! `loginctl enable-linger` is on Linux). Clio never writes it nor runs `sudo`; while it is there
//! it is the timer, and no LaunchAgent is kept beside it.

use std::fs;
use std::path::{Path, PathBuf};

use crate::cli::words::pick;
use crate::cli::{Res, io_err};

/// The program that sets the timer up, as the installer looks for it.
pub(crate) const TOOL: &str = "launchctl";

const LABEL: &str = "com.clio.services";

/// Where the LaunchDaemon goes: root's folder, written only by the person with `sudo`. (Tests look
/// elsewhere: `daemon_at`.)
#[cfg_attr(test, allow(dead_code))]
const DAEMON: &str = "/Library/LaunchDaemons/com.clio.services.plist";

#[cfg(not(test))]
fn daemon_path() -> PathBuf {
    PathBuf::from(DAEMON)
}

#[cfg(test)]
thread_local! {
    static DAEMON_AT: std::cell::RefCell<PathBuf> =
        std::cell::RefCell::new(PathBuf::from("/nonexistent/daemon.plist"));
}

/// In this crate's tests the machine's own LaunchDaemon is never looked at.
#[cfg(test)]
fn daemon_path() -> PathBuf {
    DAEMON_AT.with(|d| d.borrow().clone())
}

/// This thread's tests look for the LaunchDaemon at `p`.
#[cfg(test)]
pub(crate) fn daemon_at(p: &Path) {
    DAEMON_AT.with(|d| *d.borrow_mut() = p.into());
}

/// The person installed the LaunchDaemon (a file at its path, not a link).
pub(crate) fn daemon_installed() -> bool {
    fs::symlink_metadata(daemon_path()).is_ok_and(|m| m.file_type().is_file())
}

fn plist_path(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist"))
}

/// The person's GUI domain: where a LaunchAgent of theirs runs (`user/<uid>` needs root).
fn domain() -> String {
    format!("gui/{}", clio_core::sys::uid())
}

fn target() -> String {
    format!("{}/{LABEL}", domain())
}

/// The LaunchAgent: `clio services run-due` every 60 s and once at load, in the background, with
/// the umask of the systemd unit (0077 is 63). With `user`, the LaunchDaemon: the same, run by
/// root's launchd as that user (never as root).
fn plist(exe: &Path, user: Option<&str>) -> Res<String> {
    let e = super::plain_exe(exe)?;
    let user = match user {
        Some(u)
            if !u.is_empty()
                && u.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) =>
        {
            format!("\n  <key>UserName</key>\n  <string>{u}</string>")
        }
        Some(u) => return Err(format!("{u}: not a plain user name")),
        None => String::new(),
    };
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by clio (`clio services enable`, or `clio services daemon` for the LaunchDaemon). -->
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>{user}
  <key>ProgramArguments</key>
  <array>
    <string>{e}</string>
    <string>services</string>
    <string>run-due</string>
  </array>
  <key>StartInterval</key>
  <integer>60</integer>
  <key>RunAtLoad</key>
  <true/>
  <key>ProcessType</key>
  <string>Background</string>
  <key>Umask</key>
  <integer>63</integer>
</dict>
</plist>
"#
    ))
}

pub(crate) fn tool() -> Option<PathBuf> {
    if let Some(d) = crate::cli::setup::test_system() {
        return Some(d.join(TOOL)).filter(|p| p.is_file());
    }
    Some(PathBuf::from("/bin/launchctl")).filter(|p| p.is_file())
}

fn quiet(launchctl: &Path, args: &[&str]) -> bool {
    clio_core::child::command(launchctl)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn call(launchctl: Option<&Path>, args: &[&str]) -> Res<()> {
    let Some(l) = launchctl else { return Ok(()) };
    // Captured, never on the terminal (the installer's screen may be up): what it said goes in
    // the error, its last line.
    let out = clio_core::child::command(l)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("launchctl: {e}"))?;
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
        "launchctl {} failed ({}){}",
        args.join(" "),
        out.status,
        if why.is_empty() {
            String::new()
        } else {
            format!(": {}", why.trim())
        }
    ))
}

/// Whether the person's GUI domain answers (none over ssh without a login at the Mac).
pub(crate) fn ready(launchctl: &Path) -> bool {
    quiet(launchctl, &["print", &domain()])
}

/// After `clio update` replaced the binary: launchd starts it anew at every run, so there is
/// nothing to restart; whether the timer is still loaded.
pub(crate) fn restart(launchctl: &Path) -> bool {
    quiet(launchctl, &["print", &target()])
}

/// The LaunchAgent's file is there, as a file (a link at its path is not it).
pub(crate) fn files_exist(home: &Path) -> bool {
    fs::symlink_metadata(plist_path(home)).is_ok_and(|m| m.file_type().is_file())
}

/// `clio services enable`: writes the LaunchAgent (0600) and loads it with the person's own
/// `launchctl` (`None` writes the file only). No root.
pub(crate) fn enable_in(home: &Path, exe: &Path, launchctl: Option<&Path>) -> Res<Vec<String>> {
    if daemon_installed() {
        // The LaunchDaemon is the timer: a LaunchAgent beside it would run everything twice.
        let _ = call(launchctl, &["bootout", &target()]);
        let p = plist_path(home);
        match fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err(&p, &e)),
        }
        return Ok(vec![crate::tr!(
            "el LaunchDaemon que instalaste ({}) es el temporizador: corre `{} services run-due` cada minuto, también antes de que alguien inicie sesión",
            "the LaunchDaemon you installed ({}) is the timer: it runs `{} services run-due` every minute, also before anyone logs in",
            daemon_path().display(),
            exe.display()
        )]);
    }
    let text = plist(exe, None)?;
    let p = plist_path(home);
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| io_err(dir, &e))?;
    }
    super::write_unit(&p, &text)?;
    // Loaded already (an older file): loading again fails, so it goes out first.
    let _ = call(launchctl, &["bootout", &target()]);
    call(
        launchctl,
        &["bootstrap", &domain(), &p.display().to_string()],
    )?;
    Ok(vec![
        pick(
            "clio services enable escribe este archivo, y nada más:",
            "clio services enable writes this file, and nothing else:",
        )
        .to_owned(),
        format!("  {}", p.display()),
        crate::tr!(
            "el temporizador corre `{} services run-due` cada minuto",
            "the timer runs `{} services run-due` every minute",
            exe.display()
        ),
    ])
}

/// `clio services disable`: unloads the LaunchAgent and removes exactly its file.
pub(crate) fn disable_in(home: &Path, launchctl: Option<&Path>) -> Res<Vec<String>> {
    // Unloading fails when it was never loaded: the file goes anyway.
    let stopped = call(launchctl, &["bootout", &target()]);
    let mut out = vec![];
    let p = plist_path(home);
    match fs::remove_file(&p) {
        Ok(()) => out.push(crate::tr!("quitado {}", "removed {}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err(&p, &e)),
    }
    if let Err(e) = stopped {
        out.push(format!("({e})"));
    }
    if daemon_installed() {
        // Root's file, which Clio never touches: it stays, and runs nothing while the person
        // keeps the timer off (`run-due` asks first).
        out.push(crate::tr!(
            "el LaunchDaemon se queda y no hace nada mientras el temporizador esté apagado; para quitarlo: sudo launchctl bootout system/{LABEL} && sudo rm {}",
            "the LaunchDaemon stays and does nothing while the timer is off; to remove it: sudo launchctl bootout system/{LABEL} && sudo rm {}",
            daemon_path().display()
        ));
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

/// Whether the timer runs: its file is there and launchd has it loaded (not asked when the file
/// is missing). With the `launchctl` given (`None`: it is not loaded).
pub(crate) fn on(home: &Path, launchctl: Option<&Path>) -> bool {
    if daemon_installed() {
        // A LaunchAgent left beside it is not on: setting up again takes it away.
        return !files_exist(home)
            && launchctl.is_some_and(|l| quiet(l, &["print", &format!("system/{LABEL}")]));
    }
    files_exist(home) && launchctl.is_some_and(|l| quiet(l, &["print", &target()]))
}

/// FileVault is on, or the Mac logs someone in by itself: after a restart the person's session
/// opens before anything of Clio's is due, and the LaunchAgent and the Keychain with it.
pub(crate) fn session_after_restart() -> bool {
    let said = |p: &str, args: &[&str]| {
        clio_core::child::command(p)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
    };
    said("/usr/bin/fdesetup", &["status"])
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).contains("FileVault is On"))
        || said(
            "/usr/bin/defaults",
            &[
                "read",
                "/Library/Preferences/com.apple.loginwindow",
                "autoLoginUser",
            ],
        )
        .is_some_and(|o| o.status.success())
}

/// `clio services daemon`: how the person installs the LaunchDaemon, once, with `sudo` (Clio
/// never runs it). `--plist`: the file itself, for `sudo tee`.
pub(crate) fn daemon(exe: &Path, file: bool) -> Res<Vec<String>> {
    let user = clio_core::sys::user_name().ok_or("this user has no name in the system")?;
    let text = plist(exe, Some(&user))?;
    if file {
        return Ok(vec![text.trim_end().to_owned()]);
    }
    let at = daemon_path();
    let e = super::plain_exe(exe)?;
    Ok(vec![
        pick(
            "Para que Clio vuelva tras un reinicio en un Mac que espera en la pantalla de inicio de sesión (sin FileVault ni inicio automático). Mejor, si puedes: activa FileVault y no hace falta nada más.",
            "For Clio to come back after a restart on a Mac that waits at the login window (no FileVault, no automatic login). Better, if you can: turn FileVault on, and nothing else is needed.",
        )
        .into(),
        crate::tr!(
            "Instala este LaunchDaemon una vez, como administrador. Corre `{e} services run-due` cada minuto como {user}, nunca como root, también antes de que alguien inicie sesión:",
            "Install this LaunchDaemon once, as an administrator. It runs `{e} services run-due` every minute as {user}, never as root, also before anyone logs in:"
        ),
        String::new(),
        format!("  {e} services daemon --plist | sudo tee {} >/dev/null", at.display()),
        format!("  sudo launchctl bootstrap system {}", at.display()),
        String::new(),
        pick(
            "Luego sella el baúl otra vez (clio vault seal): antes de que alguien inicie sesión el Llavero está cerrado, así que el sello pasa a un archivo en la carpeta de datos de Clio, solo tuyo (0600), tan seguro como el disco de este Mac.",
            "Then seal the vault again (clio vault seal): before anyone logs in the Keychain is locked, so the seal moves to a file in Clio's data folder, only yours (0600), as safe as this Mac's disk.",
        )
        .into(),
        crate::tr!(
            "Para quitarlo: sudo launchctl bootout system/{LABEL} && sudo rm {}",
            "To remove it: sudo launchctl bootout system/{LABEL} && sudo rm {}",
            at.display()
        ),
    ])
}

/// The page's service: a LaunchAgent of its own, `~/Library/LaunchAgents/com.clio.web.plist`.
const WEB_LABEL: &str = "com.clio.web";

fn web_plist_path(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
        .join(format!("{WEB_LABEL}.plist"))
}

fn web_target() -> String {
    format!("{}/{WEB_LABEL}", domain())
}

/// `clio web --serve`, loaded with the person's session (at every login) and started again when
/// it fails; its own stop (the page's button, the code's alarm) ends well and stays.
fn web_plist(exe: &Path, path: Option<&str>) -> Res<String> {
    let e = super::plain_exe(exe)?;
    let env = super::plain_path(path)
        .map(|p| {
            format!(
                "\n  <key>EnvironmentVariables</key>\n  <dict>\n    <key>PATH</key>\n    <string>{p}</string>\n  </dict>"
            )
        })
        .unwrap_or_default();
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by `clio web` (or /web in the chat); `clio uninstall` removes it. -->
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{WEB_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{e}</string>
    <string>web</string>
    <string>--serve</string>
  </array>{env}
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <dict>
    <key>SuccessfulExit</key>
    <false/>
  </dict>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>Umask</key>
  <integer>63</integer>
</dict>
</plist>
"#
    ))
}

/// Writes the page's LaunchAgent (0600): launchd loads it at every login. Loading it now is
/// `web_restart`'s.
pub(crate) fn web_install(
    home: &Path,
    exe: &Path,
    path: Option<&str>,
    _launchctl: Option<&Path>,
) -> Res<()> {
    let text = web_plist(exe, path)?;
    let p = web_plist_path(home);
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| io_err(dir, &e))?;
    }
    super::write_unit(&p, &text)
}

/// A LaunchAgent stops at logout and comes back at the next login: nothing to tell.
pub(crate) fn web_after_logout() -> Option<String> {
    None
}

/// Loads the page's LaunchAgent anew (out first: loading twice fails), which starts it.
pub(crate) fn web_restart(home: &Path, launchctl: Option<&Path>) -> Res<()> {
    let _ = call(launchctl, &["bootout", &web_target()]);
    let p = web_plist_path(home).display().to_string();
    call(launchctl, &["bootstrap", &domain(), &p])
}

/// The page's LaunchAgent is there and launchd says it runs (loaded is not enough: after the
/// page's button it stays loaded, stopped).
pub(crate) fn web_on(home: &Path, launchctl: Option<&Path>) -> bool {
    fs::symlink_metadata(web_plist_path(home)).is_ok_and(|m| m.file_type().is_file())
        && launchctl.is_some_and(|l| {
            clio_core::child::command(l)
                .args(["print", &web_target()])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
                .is_ok_and(|o| {
                    o.status.success()
                        && String::from_utf8_lossy(&o.stdout).contains("state = running")
                })
        })
}

/// Unloads the page's LaunchAgent and removes exactly its file (`clio uninstall`).
pub(crate) fn web_remove(home: &Path, launchctl: Option<&Path>) -> Res<()> {
    let _ = call(launchctl, &["bootout", &web_target()]);
    let p = web_plist_path(home);
    match fs::remove_file(&p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_err(&p, &e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    // The page's LaunchAgent runs `clio web --serve` with the person's plain PATH, at load and
    // again when it fails (never when it ends well: the page's button, the code's alarm), 0600; a
    // path that is not plain writes nothing. Restarting loads it anew in the person's GUI domain
    // (no sudo), `web_on` asks whether it runs, and removing takes exactly its file.
    #[test]
    fn the_page_agent_serves_at_load_and_after_a_failure_only() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let (fake, log) = launchd_like(t.path());
        let exe = Path::new("/usr/local/bin/clio");
        web_install(&home, exe, Some("/opt/homebrew/bin:/usr/bin"), Some(&fake)).unwrap();
        let p = web_plist_path(&home);
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let text = fs::read_to_string(&p).unwrap();
        for want in [
            "<string>com.clio.web</string>",
            "<string>/usr/local/bin/clio</string>\n    <string>web</string>\n    <string>--serve</string>",
            "<key>PATH</key>\n    <string>/opt/homebrew/bin:/usr/bin</string>",
            "<key>RunAtLoad</key>\n  <true/>",
            "<key>KeepAlive</key>\n  <dict>\n    <key>SuccessfulExit</key>\n    <false/>",
            "<key>Umask</key>\n  <integer>63</integer>",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
        if Path::new("/usr/bin/plutil").is_file() {
            let st = std::process::Command::new("/usr/bin/plutil")
                .arg("-lint")
                .arg(&p)
                .status()
                .unwrap();
            assert!(st.success());
        }
        assert!(!web_plist(exe, Some("/a<b")).unwrap().contains("PATH"));
        assert!(!web_plist(exe, None).unwrap().contains("PATH"));
        assert!(web_plist(Path::new("/opt/x</string>/clio"), None).is_err());
        assert!(!log.exists(), "writing it loads nothing");
        web_restart(&home, Some(&fake)).unwrap();
        let uid = clio_core::sys::uid();
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            format!(
                "bootout gui/{uid}/com.clio.web\nbootstrap gui/{uid} {}\n",
                p.display()
            )
        );
        web_remove(&home, Some(&fake)).unwrap();
        assert!(!p.exists() && !web_on(&home, Some(&fake)));
        assert!(!fs::read_to_string(&log).unwrap().contains("sudo"));
    }

    /// A fake launchctl that logs its arguments and answers like launchd: `print` of the agent
    /// once bootstrapped, not after `bootout`; `print` of the domain always.
    fn launchd_like(dir: &Path) -> (PathBuf, PathBuf) {
        let (log, on, fake) = (dir.join("log"), dir.join("on"), dir.join("launchctl"));
        fs::write(
            &fake,
            format!(
                "#!/bin/sh\necho \"$@\" >> {l}\ncase \"$1\" in print) case \"$2\" in */*/*) [ -f {o} ];; esac;; bootstrap) touch {o};; bootout) [ -f {o} ] && rm {o};; esac\n",
                l = log.display(),
                o = on.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        (fake, log)
    }

    // `enable` writes only the LaunchAgent, 0600, running `clio services run-due` every 60 s and
    // at load; loads it (out first, since loading twice fails); `disable` unloads it and removes
    // exactly that file. A path that is not plain writes nothing. No sudo, ever.
    #[test]
    fn enable_writes_only_the_launch_agent_and_disable_removes_exactly_it() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let agents = home.join("Library/LaunchAgents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(agents.join("mine.plist"), "the person's own").unwrap();
        let (fake, log) = launchd_like(t.path());
        let exe = Path::new("/usr/local/bin/clio");

        assert!(!on(&home, Some(&fake)));
        let said = enable_in(&home, exe, Some(&fake)).unwrap().join("\n");
        let p = plist_path(&home);
        assert!(said.contains(&p.display().to_string()), "{said}");
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let text = fs::read_to_string(&p).unwrap();
        for want in [
            "<string>com.clio.services</string>",
            "<string>/usr/local/bin/clio</string>\n    <string>services</string>\n    <string>run-due</string>",
            "<key>StartInterval</key>\n  <integer>60</integer>",
            "<key>RunAtLoad</key>\n  <true/>",
            "<key>Umask</key>\n  <integer>63</integer>",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
        // The real parser, where there is one: the file is a plist launchd reads.
        if Path::new("/usr/bin/plutil").is_file() {
            let st = std::process::Command::new("/usr/bin/plutil")
                .arg("-lint")
                .arg(&p)
                .status()
                .unwrap();
            assert!(st.success());
        }
        let uid = clio_core::sys::uid();
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            format!(
                "bootout gui/{uid}/com.clio.services\nbootstrap gui/{uid} {}\n",
                p.display()
            )
        );
        assert!(on(&home, Some(&fake)) && restart(&fake) && ready(&fake));

        for bad in [
            "/opt/my clio/clio",
            "clio",
            "/opt/a&b/clio",
            "/opt/x</string>/clio",
        ] {
            let h = t.path().join("other");
            assert!(enable_in(&h, Path::new(bad), Some(&fake)).is_err(), "{bad}");
            assert!(!files_exist(&h), "{bad}");
        }

        disable_in(&home, Some(&fake)).unwrap();
        assert!(!on(&home, Some(&fake)) && !files_exist(&home));
        let left: Vec<_> = fs::read_dir(&agents).unwrap().collect();
        assert_eq!(left.len(), 1, "only the person's own file is left");
        let asked = fs::read_to_string(&log).unwrap();
        assert!(
            asked.ends_with(&format!("bootout gui/{uid}/com.clio.services\n")),
            "{asked}"
        );
        assert!(!asked.contains("sudo"));
    }

    // The LaunchDaemon (a Mac that waits at the login window): `clio services daemon` shows the
    // person how to install it with sudo, and runs nothing; its file runs `clio services run-due`
    // as them (`UserName`), never as root, and a name that is not plain writes nothing. Once it is
    // there it is the timer: the LaunchAgent goes, and `on` asks root's launchd.
    #[test]
    fn the_launch_daemon_runs_as_the_person_and_takes_the_agents_place() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let (fake, log) = launchd_like(t.path());
        let exe = Path::new("/usr/local/bin/clio");
        let at = t.path().join("com.clio.services.plist");
        daemon_at(&at);
        let user = clio_core::sys::user_name().unwrap();
        let text = daemon(exe, true).unwrap().join("\n");
        for want in [
            format!("<key>UserName</key>\n  <string>{user}</string>"),
            "<string>/usr/local/bin/clio</string>\n    <string>services</string>\n    <string>run-due</string>".into(),
        ] {
            assert!(text.contains(&want), "{want}: {text}");
        }
        assert!(plist(exe, Some("a b")).is_err() && plist(exe, Some("")).is_err());
        let told = daemon(exe, false).unwrap().join("\n");
        assert!(
            told.contains(&format!(
                "/usr/local/bin/clio services daemon --plist | sudo tee {} >/dev/null",
                at.display()
            )) && told.contains(&format!("sudo launchctl bootstrap system {}", at.display()))
                && told.contains("FileVault")
                && told.contains("clio vault seal"),
            "{told}"
        );
        // The real parser, where there is one: the daemon's file is a plist launchd reads.
        if Path::new("/usr/bin/plutil").is_file() {
            fs::write(&at, format!("{text}\n")).unwrap();
            let st = std::process::Command::new("/usr/bin/plutil")
                .arg("-lint")
                .arg(&at)
                .status()
                .unwrap();
            assert!(st.success());
            fs::remove_file(&at).unwrap();
        }
        enable_in(&home, exe, Some(&fake)).unwrap();
        assert!(files_exist(&home) && on(&home, Some(&fake)));
        fs::write(&at, text).unwrap();
        assert!(
            !on(&home, Some(&fake)),
            "an agent beside the daemon is not on"
        );
        let said = enable_in(&home, exe, Some(&fake)).unwrap().join("\n");
        assert!(said.contains("LaunchDaemon"), "{said}");
        assert!(!files_exist(&home) && on(&home, Some(&fake)));
        let asked = fs::read_to_string(&log).unwrap();
        assert!(asked.contains("print system/com.clio.services"), "{asked}");
        assert!(!asked.contains("sudo"), "{asked}");
        assert!(
            disable_in(&home, Some(&fake))
                .unwrap()
                .join("\n")
                .contains("sudo rm")
        );
        assert!(at.exists(), "root's file is never Clio's to remove");
    }

    // A link at the LaunchAgent's path, symbolic or hard, is replaced, never written through.
    #[test]
    fn a_link_at_the_agent_path_is_never_written_through() {
        use std::os::unix::fs::MetadataExt;
        for hard in [false, true] {
            let t = tempfile::tempdir().unwrap();
            let home = t.path().join("home");
            let p = plist_path(&home);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            let mine = home.join("mine.txt");
            fs::write(&mine, "the person's own").unwrap();
            if hard {
                fs::hard_link(&mine, &p).unwrap();
            } else {
                std::os::unix::fs::symlink(&mine, &p).unwrap();
            }
            enable_in(&home, Path::new("/usr/local/bin/clio"), None).unwrap();
            assert_eq!(fs::read_to_string(&mine).unwrap(), "the person's own");
            let m = fs::symlink_metadata(&p).unwrap();
            assert!(m.file_type().is_file() && m.nlink() == 1, "hard: {hard}");
        }
    }

    // The real launchd (CI's macOS runner, `CLIO_REQUIRE_LAUNCHD=1`): the agent loads, runs the
    // program it names at load, shows as loaded, and is gone after `disable`. It loads Clio's own
    // label, so on a Mac with Clio's timer it replaces it until the next chat sets it up again.
    #[test]
    fn the_real_launchd_runs_the_agent_and_lets_it_go() {
        if std::env::var_os("CLIO_REQUIRE_LAUNCHD").is_none() {
            return;
        }
        let lc = Path::new("/bin/launchctl");
        assert!(ready(lc), "no GUI domain for this user");
        let t = tempfile::tempdir().unwrap();
        // launchd refuses a file in a folder others can write; the temp folder is the person's.
        let home = t.path().join("home");
        let ran = t.path().join("ran");
        let exe = t.path().join("clio");
        fs::write(
            &exe,
            format!("#!/bin/sh\necho \"$@\" >> {}\n", ran.display()),
        )
        .unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        enable_in(&home, &exe, Some(lc)).unwrap();
        let start = std::time::Instant::now();
        while !ran.exists() && start.elapsed() < std::time::Duration::from_secs(30) {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        let loaded = on(&home, Some(lc));
        disable_in(&home, Some(lc)).unwrap();
        assert!(loaded);
        assert_eq!(
            fs::read_to_string(&ran).unwrap_or_default(),
            "services run-due\n"
        );
        assert!(!on(&home, Some(lc)) && !quiet(lc, &["print", &target()]));
    }
}
