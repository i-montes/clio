//! The vault's passphrase, sealed to this machine (S-80): only this user on this machine can
//! open it, so the vault can open itself after a restart. How is the system's (`linux.rs`:
//! `systemd-creds --user`, into `<data>/vault.sealed`; `macos.rs`: the login Keychain). The passphrase travels only through the child's standard input (sealing) and
//! standard output (unsealing): never an argument, a variable, a log or a message.

use clio_vault::SecretValue;

use super::home::Dirs;
use super::{Res, io_err};

#[cfg(target_os = "linux")]
pub(crate) mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(target_os = "macos")]
use macos as os;

use os::forget_item;
/// `available`: whether this machine can seal. `seal`: seals `pass` (a failed seal never leaves
/// half of one where a good one was). `unseal`: the passphrase sealed here, `None` when nothing
/// was. `claude_code`: what the person's own Claude Code keeps its session in, where that is not a
/// file (S-97); `CLAUDE_CODE_ELSEWHERE`: whether that may be so here, said without looking.
pub use os::{CLAUDE_CODE_ELSEWHERE, available, claude_code, seal, unavailable, unseal};

pub const UNSEAL_FAILED: &str = "the sealed passphrase does not open on this machine";

pub fn sealed(dirs: &Dirs) -> bool {
    dirs.vault_sealed().is_file()
}

/// Deletes the sealed passphrase; `false` when there was none.
pub fn forget(dirs: &Dirs) -> Res<bool> {
    let file = dirs.vault_sealed();
    if file.is_file() {
        forget_item()?;
    }
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_err(&file, &e)),
    }
}

/// 32 bytes from the system, in base64 URL-safe without padding (43 characters).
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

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
}
