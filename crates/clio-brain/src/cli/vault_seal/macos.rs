//! macOS: the passphrase is sealed into the person's login Keychain, as a generic password that
//! `/usr/bin/security` wrote and so reads back without a window. The command goes on the
//! standard input of `security -i`, never in an argument (a process list would show it), and the
//! passphrase in it is hex, so nothing in it needs quoting. `<data>/vault.sealed` is an empty
//! marker, so whoever asks whether the vault is sealed does not talk to the Keychain.
//!
//! On a Mac that waits at the login window after a restart, the person installs the timer's
//! LaunchDaemon (`clio services daemon`), which runs before anyone logs in, with the Keychain
//! locked: while it is there the passphrase is sealed into `<data>/vault.sealed` itself (0600, in
//! Clio's data folder, which the jails never see), and is worth what this Mac's unencrypted disk
//! is, as `systemd-creds` without a TPM on Linux (S-80).
//!
//! A locked Keychain makes `security` wait for a password window that may never come: every call
//! has 5 seconds, and one that runs out is taken as locked.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use clio_vault::SecretValue;

use super::UNSEAL_FAILED;
use crate::cli::home::Dirs;
use crate::cli::timer::daemon_installed;
use crate::cli::{Res, mkdir_private, write_private};

/// Why this machine cannot seal.
pub fn unavailable() -> &'static str {
    crate::cli::words::pick(
        "sellar necesita /usr/bin/security y un llavero de inicio de sesión, y este Mac no tiene ninguno",
        "sealing needs /usr/bin/security and a login Keychain, and this Mac has neither",
    )
}

/// The Keychain item: its service and account. Tests use their own, so a real Keychain test
/// never touches the person's seal.
#[cfg(not(test))]
const SERVICE: &str = "clio-vault";
#[cfg(test)]
const SERVICE: &str = "clio-vault-test";
const ACCOUNT: &str = "clio";

const WAIT: Duration = Duration::from_secs(5);

/// The tool: `/usr/bin/security`, never found in the `PATH`. A debug build (the tests' binary)
/// never reaches the Keychain unless `CLIO_SECURITY` names a double.
#[cfg(not(test))]
fn tool() -> PathBuf {
    if cfg!(debug_assertions) {
        return std::env::var_os("CLIO_SECURITY")
            .map_or_else(|| "/nonexistent/security".into(), PathBuf::from);
    }
    "/usr/bin/security".into()
}

#[cfg(test)]
thread_local! {
    static DOUBLE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// In this crate's unit tests the machine's own tool is never used unless a test names it.
#[cfg(test)]
fn tool() -> PathBuf {
    DOUBLE
        .with(|d| d.borrow().clone())
        .unwrap_or_else(|| "/nonexistent/security".into())
}

/// This thread's tests use `bin` as `security`.
#[cfg(test)]
pub fn use_double(bin: &Path) {
    DOUBLE.with(|d| *d.borrow_mut() = Some(bin.into()));
}

/// Whether the tool is there and the person has a login Keychain, or the LaunchDaemon is (the
/// seal then goes in a file).
pub fn available() -> bool {
    if daemon_installed() {
        return true;
    }
    let login = std::env::var_os("HOME")
        .map(|h| Path::new(&h).join("Library/Keychains/login.keychain-db"))
        .is_some_and(|k| k.is_file());
    tool().is_absolute() && tool().is_file() && login
}

pub fn seal(dirs: &Dirs, pass: &SecretValue) -> Res<()> {
    seal_with(&tool(), dirs, pass)
}

fn seal_with(bin: &Path, dirs: &Dirs, pass: &SecretValue) -> Res<()> {
    mkdir_private(&dirs.data)?;
    if daemon_installed() {
        crate::cli::timer::write_unit(&dirs.vault_sealed(), pass.expose())?;
        // One seal: a Keychain item left from before goes (a machine without the tool has none).
        if bin.is_file() {
            let _ = run(
                bin,
                &format!("delete-generic-password -a {ACCOUNT} -s {SERVICE}\n"),
            );
        }
        return Ok(());
    }
    let mut line = format!(
        "add-generic-password -U -a {ACCOUNT} -s {SERVICE} -w {}\n",
        hex(pass.expose().as_bytes())
    );
    let done = run(bin, &line);
    clio_vault::wipe(&mut line);
    let (ok, mut out) = done?;
    out.fill(0);
    if !ok {
        return Err("security could not write the Keychain item".into());
    }
    write_private(&dirs.vault_sealed(), b"")
}

pub fn unseal(dirs: &Dirs) -> Res<Option<SecretValue>> {
    unseal_with(&tool(), dirs)
}

fn unseal_with(bin: &Path, dirs: &Dirs) -> Res<Option<SecretValue>> {
    if !dirs.vault_sealed().is_file() {
        return Ok(None);
    }
    // Sealed in the file (the LaunchDaemon's Mac); empty, it only marks the Keychain's item.
    let mut raw =
        std::fs::read(dirs.vault_sealed()).map_err(|e| format!("{UNSEAL_FAILED} ({e})"))?;
    if !raw.is_empty() {
        let pass = String::from_utf8(std::mem::take(&mut raw));
        return match pass {
            Ok(s) => Ok(Some(SecretValue::new(s))),
            Err(e) => {
                e.into_bytes().fill(0);
                Err(format!("{UNSEAL_FAILED} (the sealed file is not text)"))
            }
        };
    }
    let (ok, mut out) = run(
        bin,
        &format!("find-generic-password -a {ACCOUNT} -s {SERVICE} -w\n"),
    )
    .map_err(|e| format!("{UNSEAL_FAILED} ({e})"))?;
    let text = String::from_utf8_lossy(&out).trim().to_owned();
    out.fill(0);
    let pass = ok.then(|| unhex(&text)).flatten();
    let mut text = text;
    clio_vault::wipe(&mut text);
    match pass.map(String::from_utf8) {
        Some(Ok(s)) if !s.is_empty() => Ok(Some(SecretValue::new(s))),
        Some(Ok(_)) => Err(format!("{UNSEAL_FAILED} (it opened to nothing)")),
        _ => Err(format!(
            "{UNSEAL_FAILED} (the Keychain has no item of Clio's that opens)"
        )),
    }
}

pub const CLAUDE_CODE_ELSEWHERE: bool = true;
pub fn claude_code() -> Option<String> {
    let line = "find-generic-password -s \"Claude Code-credentials\" -w\n";
    let (ok, out) = run(&tool(), line).ok()?;
    ok.then(|| String::from_utf8(out).ok()).flatten()
}

/// Removes the Keychain item. Not there is no error, nor is a machine without the tool (nothing
/// could have sealed there).
pub(super) fn forget_item() -> Res<()> {
    let bin = tool();
    if !bin.is_file() {
        return Ok(());
    }
    run(
        &bin,
        &format!("delete-generic-password -a {ACCOUNT} -s {SERVICE}\n"),
    )
    .map(drop)
}

/// `security -i` with `line` on its standard input: whether it ran its command (no `security:`
/// error line), and what it printed. `Err` when it could not start or ran out of time (a locked
/// Keychain waiting for a window), then killed.
fn run(bin: &Path, line: &str) -> Res<(bool, Vec<u8>)> {
    if !bin.is_absolute() {
        return Err("CLIO_SECURITY must be an absolute path".into());
    }
    let mut child = clio_core::child::command(bin)
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("security: {e}"))?;
    if let Some(mut pipe) = child.stdin.take() {
        let _ = pipe.write_all(line.as_bytes());
    }
    let until = Instant::now() + WAIT;
    let status = loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            break st;
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the Keychain did not answer in 5 s: it is locked".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut out = Vec::new();
    let mut err = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_end(&mut out);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    // In `-i` a failed command says so (`security: …`) and may still exit 0.
    let failed = !status.success() || err.contains("security:") || {
        let o = String::from_utf8_lossy(&out);
        o.contains("security:") || o.contains("could not be found")
    };
    Ok((!failed, out))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (s.len().is_multiple_of(2) && s.bytes().all(|c| c.is_ascii_hexdigit())).then(|| {
        (0..s.len())
            .step_by(2)
            .filter_map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
            .collect()
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::cli::vault_seal::{forget, sealed};
    use std::os::unix::fs::PermissionsExt;

    const PASS: &str = "correct horse «ñandú» 'quoted' \"too\" $HOME 9";

    /// A `security` that keeps one item in a file, takes its commands only on standard input in
    /// `-i`, logs its arguments and what it read, and fails a lookup as the real one does.
    fn double(dir: &Path) -> (PathBuf, PathBuf) {
        let (bin, log) = (dir.join("security"), dir.join("log"));
        let item = dir.join("item");
        let body = format!(
            r#"#!/bin/sh
echo "ARGS $*" >> '{log}'
[ "$*" = -i ] || exit 9
while read -r line; do
  echo "LINE $line" >> '{log}'
  case "$line" in
    add-generic-password*) echo "$line" | sed -n 's/.* -w \([0-9a-f]*\)$/\1/p' > '{item}';;
    find-generic-password*)
      if [ -f '{item}' ]; then cat '{item}'; else echo "security: SecKeychainSearchCopyNext: The specified item could not be found in the keychain." >&2; fi;;
    delete-generic-password*) rm -f '{item}';;
  esac
done
"#,
            log = log.display(),
            item = item.display()
        );
        std::fs::write(&bin, body).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        (bin, log)
    }

    fn dirs(t: &Path) -> Dirs {
        Dirs {
            config: t.join("config"),
            data: t.join("data"),
            runs: t.join("data/runs"),
            runtime: Some(t.join("run")),
            home: t.join("home"),
        }
    }

    // S-80 on macOS: the passphrase goes to the Keychain only through `security -i`'s input, as
    // hex (whatever it holds), never an argument; it comes back whole; `vault.sealed` is an
    // empty 0600 marker; `forget` takes both.
    #[test]
    fn a_sealed_passphrase_comes_back_and_never_rides_an_argument() {
        let t = tempfile::tempdir().unwrap();
        let (bin, log) = double(t.path());
        use_double(&bin);
        let d = dirs(t.path());
        assert!(unseal(&d).unwrap().is_none(), "nothing sealed yet");
        seal(&d, &SecretValue::new(PASS.into())).unwrap();
        assert!(sealed(&d));
        let marker = d.vault_sealed();
        assert_eq!(std::fs::read(&marker).unwrap(), b"");
        assert_eq!(
            std::fs::metadata(&marker).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(unseal(&d).unwrap().unwrap().expose(), PASS);
        let said = std::fs::read_to_string(&log).unwrap();
        assert!(
            said.lines()
                .filter(|l| l.starts_with("ARGS"))
                .all(|l| l == "ARGS -i"),
            "{said}"
        );
        assert!(
            said.contains(&format!("-w {}", hex(PASS.as_bytes()))) && !said.contains("ñandú"),
            "{said}"
        );
        forget(&d).unwrap();
        assert!(!sealed(&d));
        assert!(
            !t.path().join("item").exists(),
            "the Keychain item went too"
        );
    }

    // S-80 on a Mac that waits at the login window: with the LaunchDaemon there, the seal is the
    // file itself (0600, written new, a link at its path replaced, never followed), the Keychain
    // item from before goes, and it opens with no `security` at all (the Keychain is locked at
    // boot); it still opens once the LaunchDaemon is gone, until sealed again.
    #[test]
    fn with_the_launch_daemon_the_seal_is_a_file_the_keychain_never_holds() {
        let t = tempfile::tempdir().unwrap();
        let (bin, _) = double(t.path());
        use_double(&bin);
        let d = dirs(t.path());
        seal(&d, &SecretValue::new(PASS.into())).unwrap();
        assert!(t.path().join("item").exists());
        let daemon = t.path().join("com.clio.services.plist");
        std::fs::write(&daemon, "root's").unwrap();
        crate::cli::timer::daemon_at(&daemon);
        assert!(available());
        let elsewhere = t.path().join("elsewhere");
        std::fs::write(&elsewhere, "mine").unwrap();
        std::fs::remove_file(d.vault_sealed()).unwrap();
        std::os::unix::fs::symlink(&elsewhere, d.vault_sealed()).unwrap();
        seal(&d, &SecretValue::new(PASS.into())).unwrap();
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "mine");
        let m = std::fs::symlink_metadata(d.vault_sealed()).unwrap();
        assert!(m.file_type().is_file() && m.permissions().mode() & 0o777 == 0o600);
        assert_eq!(std::fs::read_to_string(d.vault_sealed()).unwrap(), PASS);
        assert!(!t.path().join("item").exists(), "one seal: the item went");
        std::fs::remove_file(&bin).unwrap();
        assert_eq!(unseal(&d).unwrap().unwrap().expose(), PASS);
        std::fs::remove_file(&daemon).unwrap();
        assert_eq!(unseal(&d).unwrap().unwrap().expose(), PASS);
        forget(&d).unwrap();
        assert!(!sealed(&d));
    }

    // A marker with no item behind it, or an item that is not Clio's hex, fails with the words of
    // a seal that does not open; a Keychain that never answers fails within its time.
    #[test]
    fn a_seal_that_does_not_open_says_so() {
        let t = tempfile::tempdir().unwrap();
        let (bin, _) = double(t.path());
        use_double(&bin);
        let d = dirs(t.path());
        mkdir_private(&d.data).unwrap();
        write_private(&d.vault_sealed(), b"").unwrap();
        let e = unseal(&d).unwrap_err();
        assert!(e.starts_with(UNSEAL_FAILED), "{e}");
        std::fs::write(t.path().join("item"), "not hex\n").unwrap();
        assert!(unseal(&d).unwrap_err().starts_with(UNSEAL_FAILED));

        let hung = t.path().join("hung");
        std::fs::write(&hung, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&hung, std::fs::Permissions::from_mode(0o755)).unwrap();
        use_double(&hung);
        let start = Instant::now();
        let e = unseal(&d).unwrap_err();
        assert!(
            e.contains("locked") && start.elapsed() < Duration::from_secs(15),
            "{e}"
        );
        assert!(seal(&d, &SecretValue::new(PASS.into())).is_err());
    }

    #[test]
    fn hex_goes_both_ways() {
        for s in ["", "a", "ñandú «x»", "\u{0}\u{7f}"] {
            assert_eq!(unhex(&hex(s.as_bytes())).unwrap(), s.as_bytes());
        }
        assert!(unhex("abc").is_none() && unhex("zz").is_none());
    }

    // The real login Keychain (CI's macOS runner, `CLIO_REQUIRE_KEYCHAIN=1`), with the tests'
    // own item: seal, open, forget.
    #[test]
    fn the_real_keychain_seals_opens_and_forgets() {
        if std::env::var_os("CLIO_REQUIRE_KEYCHAIN").is_none() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        use_double(Path::new("/usr/bin/security"));
        let d = dirs(t.path());
        seal(&d, &SecretValue::new(PASS.into())).unwrap();
        assert_eq!(unseal(&d).unwrap().unwrap().expose(), PASS);
        forget(&d).unwrap();
        write_private(&d.vault_sealed(), b"").unwrap();
        assert!(
            unseal(&d).unwrap_err().starts_with(UNSEAL_FAILED),
            "the item is gone"
        );
    }
}
