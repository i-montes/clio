//! The vault's passphrase, sealed to this machine with `systemd-creds --user` (S-80): only this
//! user on this machine can decrypt `<data>/vault.sealed`, so the vault can open itself after a
//! restart. The passphrase travels only through the child's standard input (sealing) and
//! standard output (unsealing): never an argument, a variable, a log or a message.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use clio_vault::SecretValue;

use super::home::Dirs;
use super::{Res, io_err, mkdir_private, set_mode};

pub const UNSEAL_FAILED: &str = "the sealed passphrase does not open on this machine";

/// Never searched in the `PATH`: whatever came first there would get the passphrase.
#[cfg(not(test))]
const SYSTEMD_CREDS: &str = "/usr/bin/systemd-creds";
const CREDENTIAL: &str = "clio-vault";
/// `--user` credentials arrived in systemd 256.
const MIN_SYSTEMD: u32 = 256;

/// The tool: `/usr/bin/systemd-creds`, or the absolute path in `CLIO_SYSTEMD_CREDS` (tests).
#[cfg(not(test))]
fn tool() -> PathBuf {
    std::env::var_os("CLIO_SYSTEMD_CREDS").map_or_else(|| SYSTEMD_CREDS.into(), PathBuf::from)
}

#[cfg(test)]
thread_local! {
    static DOUBLE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// In this crate's unit tests the machine's own tool is never used (a test must not depend on
/// it, nor touch it): there is none, unless the test names a double for its thread.
#[cfg(test)]
fn tool() -> PathBuf {
    DOUBLE
        .with(|d| d.borrow().clone())
        .unwrap_or_else(|| "/nonexistent/systemd-creds".into())
}

/// This thread's tests use the double at `bin` as `systemd-creds`.
#[cfg(test)]
pub fn use_double(bin: &Path) {
    DOUBLE.with(|d| *d.borrow_mut() = Some(bin.into()));
}

/// Whether the tool is there and is systemd 256 or newer.
pub fn available() -> bool {
    available_at(&tool())
}

fn available_at(bin: &Path) -> bool {
    if !bin.is_absolute() {
        return false;
    }
    let Ok(o) = clio_core::child::command(bin).arg("--version").output() else {
        return false;
    };
    // "systemd 257 (257.9-1)"
    let said = String::from_utf8_lossy(&o.stdout);
    o.status.success()
        && said
            .split_whitespace()
            .nth(1)
            .and_then(|v| v.parse::<u32>().ok())
            .is_some_and(|v| v >= MIN_SYSTEMD)
}

pub fn sealed(dirs: &Dirs) -> bool {
    dirs.vault_sealed().is_file()
}

/// Seals `pass` into `<data>/vault.sealed` (0600), through a temporary file and a `rename`: a
/// failed seal never leaves half a file where a good one was.
pub fn seal(dirs: &Dirs, pass: &SecretValue) -> Res<()> {
    seal_with(&tool(), dirs, pass)
}

fn seal_with(bin: &Path, dirs: &Dirs, pass: &SecretValue) -> Res<()> {
    mkdir_private(&dirs.data)?;
    let dest = dirs.vault_sealed();
    let tmp = dest.with_extension("sealed.tmp");
    let _ = std::fs::remove_file(&tmp);
    let done = run(
        bin,
        &["encrypt", "-", &tmp.to_string_lossy()],
        Some(pass.expose()),
    )
    // The tool writes the file with the umask's mode (0644): the folder is 0700, and the mode is
    // fixed before the file gets its real name.
    .and_then(|_| set_mode(&tmp, 0o600))
    .and_then(|()| std::fs::rename(&tmp, &dest).map_err(|e| io_err(&dest, &e)));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// The passphrase sealed on this machine: `None` when nothing was sealed.
pub fn unseal(dirs: &Dirs) -> Res<Option<SecretValue>> {
    unseal_with(&tool(), dirs)
}

fn unseal_with(bin: &Path, dirs: &Dirs) -> Res<Option<SecretValue>> {
    let file = dirs.vault_sealed();
    if !file.is_file() {
        return Ok(None);
    }
    let said = run(bin, &["decrypt", &file.to_string_lossy(), "-"], None).map_err(|e| {
        format!(
            "{UNSEAL_FAILED} ({})",
            e.replace(&*file.to_string_lossy(), "vault.sealed")
        )
    })?;
    match String::from_utf8(said) {
        Ok(s) if !s.is_empty() => Ok(Some(SecretValue::new(s))),
        Ok(_) => Err(format!("{UNSEAL_FAILED} (it opened to nothing)")),
        Err(e) => {
            clio_vault::wipe(&mut String::from_utf8_lossy(e.as_bytes()).into_owned());
            Err(format!(
                "{UNSEAL_FAILED} (it opened to something that is not text)"
            ))
        }
    }
}

/// Deletes the sealed passphrase; `false` when there was none.
pub fn forget(dirs: &Dirs) -> Res<bool> {
    let file = dirs.vault_sealed();
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_err(&file, &e)),
    }
}

/// 32 bytes from the system, in base64 URL-safe without padding (43 characters).
#[allow(dead_code)] // its caller is the new-install path (spec part 7, a later plan)
pub fn generated() -> Res<SecretValue> {
    use std::io::Read;
    let mut raw = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut raw))
        .map_err(|e| format!("cannot read random bytes: {e}"))?;
    let s = base64url(&raw);
    raw.fill(0);
    Ok(SecretValue::new(s))
}

#[allow(dead_code)] // its caller is the new-install path (spec part 7, a later plan)
fn base64url(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = c
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        // 1 byte gives 2 characters, 2 give 3, 3 give 4.
        for i in 0..=c.len() {
            out.push(char::from(A[(n >> (18 - 6 * i) & 63) as usize]));
        }
    }
    out
}

/// Runs the tool for the current user and gives what it wrote to its standard output. `stdin` is
/// what it reads (the passphrase). A failure says in one line what the tool said, never raw: it
/// can name paths.
fn run(bin: &Path, args: &[&str], stdin: Option<&str>) -> Res<Vec<u8>> {
    if !bin.is_absolute() {
        return Err("CLIO_SYSTEMD_CREDS must be an absolute path".into());
    }
    let mut c = clio_core::child::command(bin);
    c.args(["--user", "--with-key=auto", &format!("--name={CREDENTIAL}")])
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin.is_some() {
        c.stdin(Stdio::piped());
    }
    let mut child = c.spawn().map_err(|e| format!("systemd-creds: {e}"))?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // A tool that stopped early says why in its status.
        let _ = pipe.write_all(text.as_bytes());
    }
    let o = child
        .wait_with_output()
        .map_err(|e| format!("systemd-creds: {e}"))?;
    if o.status.success() {
        return Ok(o.stdout);
    }
    let mut wiped = o.stdout;
    wiped.fill(0);
    let line = String::from_utf8_lossy(&o.stderr);
    let line = line.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    Err(format!(
        "systemd-creds {}: {}",
        o.status,
        line.chars().take(200).collect::<String>()
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const PASS: &str = "correct horse battery staple 9";

    /// A `systemd-creds` that seals as `SEALED:` + base64 of its input, opens what it sealed,
    /// refuses any credential name but `clio-vault`, writes with mode 0644 as the real one does,
    /// and logs its arguments.
    fn double(dir: &Path) -> (PathBuf, PathBuf) {
        let (bin, log) = (dir.join("systemd-creds"), dir.join("args.log"));
        let body = format!(
            r#"#!/bin/sh
echo "$@" >> '{log}'
name=
while [ $# -gt 0 ]; do
  case "$1" in
    --version) echo "systemd 257 (257.1)"; exit 0;;
    --name=*) name="${{1#--name=}}"; shift;;
    --*) shift;;
    *) break;;
  esac
done
[ "$name" = clio-vault ] || {{ echo "bad name" >&2; exit 2; }}
case "$1" in
  encrypt)
    [ "$2" = - ] || {{ echo "input must be stdin" >&2; exit 3; }}
    {{ printf SEALED:; base64 -w0; }} > "$3"; chmod 644 "$3";;
  decrypt)
    [ "$3" = - ] || {{ echo "output must be stdout" >&2; exit 3; }}
    [ "$(head -c7 "$2")" = SEALED: ] || {{ echo "Failed to decrypt $2" >&2; exit 1; }}
    tail -c +8 "$2" | base64 -d;;
  *) exit 4;;
esac
"#,
            log = log.display()
        );
        std::fs::write(&bin, body).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        (bin, log)
    }

    fn dirs_in(root: &Path) -> Dirs {
        let data = root.join("data");
        Dirs {
            config: root.join("config"),
            runs: data.join("runs"),
            data,
            runtime: Some(root.join("run/clio")),
            home: root.to_path_buf(),
        }
    }

    #[test] // S-80
    fn a_sealed_passphrase_comes_back_and_never_rides_an_argument() {
        let t = tempfile::tempdir().unwrap();
        let (bin, log) = double(t.path());
        let dirs = dirs_in(t.path());
        seal_with(&bin, &dirs, &SecretValue::new(PASS.into())).unwrap();
        assert!(sealed(&dirs));
        assert_eq!(super::super::mode(&dirs.vault_sealed()), Some(0o600));
        assert!(!dirs.vault_sealed().with_extension("sealed.tmp").exists());
        let back = unseal_with(&bin, &dirs).unwrap().unwrap();
        assert_eq!(back.expose(), PASS);
        let args = std::fs::read_to_string(log).unwrap();
        assert!(
            args.contains("--user") && args.contains("--with-key=auto"),
            "{args}"
        );
        assert!(
            args.contains("encrypt") && args.contains("decrypt"),
            "{args}"
        );
        assert!(
            !args.contains("horse") && !args.contains("Y29ycmVjdC"),
            "{args}"
        );
    }

    #[test] // S-80
    fn a_seal_that_does_not_open_says_so() {
        let t = tempfile::tempdir().unwrap();
        let (bin, _) = double(t.path());
        let dirs = dirs_in(t.path());
        std::fs::create_dir_all(&dirs.data).unwrap();
        std::fs::write(dirs.vault_sealed(), b"garbage").unwrap();
        let err = unseal_with(&bin, &dirs).err().unwrap();
        assert!(err.starts_with(UNSEAL_FAILED), "{err}");
        // What the tool said is one line, and it names no path.
        assert!(
            !err.contains('\n') && !err.contains(&*t.path().to_string_lossy()),
            "{err}"
        );
        // Cut short: SEALED: and then no base64.
        std::fs::write(dirs.vault_sealed(), b"SEALED:!!").unwrap();
        assert!(
            unseal_with(&bin, &dirs)
                .err()
                .unwrap()
                .starts_with(UNSEAL_FAILED)
        );
        // A tool that succeeds and says nothing is no passphrase.
        let empty = t.path().join("empty");
        std::fs::write(&empty, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&empty, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            unseal_with(&empty, &dirs)
                .err()
                .unwrap()
                .starts_with(UNSEAL_FAILED)
        );
    }

    #[test]
    fn a_failed_seal_leaves_the_old_one_and_no_temporary() {
        let t = tempfile::tempdir().unwrap();
        let (bin, _) = double(t.path());
        let dirs = dirs_in(t.path());
        seal_with(&bin, &dirs, &SecretValue::new(PASS.into())).unwrap();
        let broken = t.path().join("broken");
        std::fs::write(&broken, "#!/bin/sh\necho partial > \"$6\"\nexit 1\n").unwrap();
        std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(seal_with(&broken, &dirs, &SecretValue::new("other".into())).is_err());
        assert_eq!(unseal_with(&bin, &dirs).unwrap().unwrap().expose(), PASS);
        assert!(!dirs.vault_sealed().with_extension("sealed.tmp").exists());
    }

    #[test]
    fn no_seal_is_none_and_forget_says_whether_there_was_one() {
        let t = tempfile::tempdir().unwrap();
        let (bin, _) = double(t.path());
        let dirs = dirs_in(t.path());
        assert!(unseal_with(&bin, &dirs).unwrap().is_none());
        assert!(!forget(&dirs).unwrap());
        seal_with(&bin, &dirs, &SecretValue::new(PASS.into())).unwrap();
        assert!(forget(&dirs).unwrap());
        assert!(!sealed(&dirs) && !forget(&dirs).unwrap());
    }

    #[test]
    fn generated_is_43_url_safe_characters_and_differs_each_time() {
        let (a, b) = (generated().unwrap(), generated().unwrap());
        let ok = |s: &str| {
            s.len() == 43
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        };
        assert!(ok(a.expose()) && ok(b.expose()), "{}", a.expose());
        assert_ne!(a.expose(), b.expose());
    }

    #[test]
    fn base64url_matches_rfc_4648_without_padding() {
        for (raw, want) in [
            (&b""[..], ""),
            (b"f", "Zg"),
            (b"fo", "Zm8"),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg"),
            (&[0xfb, 0xff], "-_8"),
            (&[0xff; 3], "____"),
        ] {
            assert_eq!(base64url(raw), want, "{raw:?}");
        }
    }

    #[test]
    fn available_is_false_without_the_tool() {
        let t = tempfile::tempdir().unwrap();
        assert!(!available_at(&t.path().join("nowhere")));
        assert!(!available_at(Path::new("systemd-creds")));
        let (bin, _) = double(t.path());
        assert!(available_at(&bin));
        // A systemd older than 256 has no `--user` credentials.
        let old = t.path().join("old");
        std::fs::write(&old, "#!/bin/sh\necho 'systemd 255 (255.4)'\n").unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!available_at(&old));
    }
}
