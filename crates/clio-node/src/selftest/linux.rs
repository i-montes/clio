//! Linux's own part of the self-test: an abstract unix socket of the host to reach.

use std::os::unix::net::UnixListener;
use std::path::Path;

use super::{SelfCheck, host};

pub(super) const SCRIPT: &str = include_str!("linux.py");

/// The checks the program must report, in the order they are shown.
pub const CHECKS: [&str; 14] = [
    "sees_only_work",
    "home_decoy_unreadable",
    "home_folder_invisible",
    "runtime_dir_invisible",
    "network_tcp",
    "network_abstract_socket",
    "write_usr",
    "write_etc",
    "write_root",
    "write_real_home",
    "host_processes_hidden",
    "kill_host_parent",
    "environment_clean",
    "no_nested_user_namespace",
];

pub(super) struct Extra(UnixListener);

impl Extra {
    pub(super) fn new(
        _work: &Path,
        nonce: &str,
        params: &mut serde_json::Value,
        _read_only: &mut Vec<String>,
    ) -> Result<Self, String> {
        let name = format!("clio-jail-selftest-{nonce}");
        let l = crate::jail::linux::bind_abstract(&name)?;
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
        params["abstract"] = name.into();
        Ok(Self(l))
    }

    pub(super) fn finish(self, _work: &Path, checks: &mut [SelfCheck]) {
        host(
            checks,
            "network_abstract_socket",
            self.0.accept().is_err(),
            "the host's abstract socket got a connection",
        );
    }
}
