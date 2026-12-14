//! macOS: no sealing yet (fase 2 of the macOS plan seals into the login Keychain): the vault asks
//! for its passphrase as it does wherever sealing is not available.

use clio_vault::SecretValue;

use super::UNSEAL_FAILED;
use crate::cli::Res;
use crate::cli::home::Dirs;

/// Why this machine cannot seal.
pub const UNAVAILABLE: &str = "sealing does not exist on macOS yet";

pub fn available() -> bool {
    false
}

pub fn seal(_dirs: &Dirs, _pass: &SecretValue) -> Res<()> {
    Err(UNAVAILABLE.into())
}

pub fn unseal(dirs: &Dirs) -> Res<Option<SecretValue>> {
    if dirs.vault_sealed().is_file() {
        return Err(format!(
            "{UNSEAL_FAILED} (there is no sealing on macOS yet)"
        ));
    }
    Ok(None)
}
