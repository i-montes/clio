//! Pi as the agent harness (ADR 0007): the Rust side that installs Pi, launches it hardened,
//! talks to it over RPC and lists its sessions. Pi runs the loop, the providers, the sessions and
//! the compaction; Clio never rebuilds those.
//!
//! - [`install`]: the pinned version (from the embedded `adapters/pi/package.json`), Node check,
//!   `npm ci --ignore-scripts` from the embedded lockfile into `~/.local/share/clio/pi/<version>/`.
//! - [`launch`]: ONE function that starts `pi --mode rpc` with the flags and the clean
//!   environment of S-16/S-42, writes `models.json` (no key inside), and fails closed.
//! - [`rpc`]: JSONL framing (LF only), commands, the tolerant [`rpc::Event`] type, timeouts,
//!   cancellation, `Drop` that kills the process group, sanitized stderr, a usage meter.
//! - [`session`]: the guard extension, the prompt file and `clio toolhost` around one session,
//!   shared by the chat and the bench.
//! - [`sessions`]: fast listing of Pi's `.jsonl` session files.
//! - [`text`]: sanitizing of everything that comes from outside.
//!
//! The TUI (selector and chat) and `clio run` use it through `cli/chat/`: Pi is the default when
//! it is installed, and the `builtin` harness is the fallback (`--harness builtin` forces it).

pub mod budget;
pub mod envelope;
pub mod install;
pub mod jail;
pub mod launch;
pub mod level;
pub mod net;
pub mod preprompt;
pub mod review;
pub mod round;
pub mod rpc;
pub mod session;
pub mod sessions;
pub mod text;

use std::fmt;
use std::fs::{DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Everything that can go wrong around Pi. `Display` is in Spanish (it reaches the person).
#[derive(Debug)]
pub enum PiError {
    /// Node is missing or too old.
    Node(String),
    /// Pi is not installed (or is not the pinned version).
    NotInstalled(String),
    /// A file or folder problem.
    Io(String),
    /// The process could not be started.
    Spawn(String),
    /// A wait ran out: `what` says which one.
    Timeout { what: String, secs: u64 },
    /// The process ended (or closed its output); `stderr` is the sanitized tail.
    Exited { stderr: String },
    /// Pi answered a command with `success: false`.
    Command { command: String, message: String },
    /// Pi sent something that breaks the protocol.
    Protocol(String),
    /// What the process reported is not what Clio asked for: it was killed.
    Verification(String),
    /// The caller cancelled.
    Cancelled,
    /// A budget cap cut the run (S-47) and Pi did not stop when asked: it was killed. Its words
    /// are the chat's; a review, a subagent or a round words the cap with its own keys.
    Budget(crate::control::Stop),
    /// Loading the skills again before a turn failed: Pi was killed and the turn never began.
    Reload(Box<PiError>),
}

/// How `PiError::Reload` begins: the turn never reached the model.
pub const RELOAD_FAILED: &str = "Pi could not load the skills again and was stopped";

impl fmt::Display for PiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Node(m) | Self::NotInstalled(m) | Self::Io(m) | Self::Spawn(m) => f.write_str(m),
            Self::Timeout { what, secs } => {
                write!(f, "Pi did not answer in time ({what}, {secs} s)")
            }
            Self::Exited { stderr } if stderr.is_empty() => f.write_str("Pi ended unexpectedly"),
            Self::Exited { stderr } => write!(f, "Pi ended unexpectedly: {stderr}"),
            Self::Command { command, message } => write!(f, "Pi rejected `{command}`: {message}"),
            Self::Protocol(m) => write!(f, "broken Pi protocol: {m}"),
            Self::Verification(m) => write!(f, "Pi did not meet the request, stopped: {m}"),
            Self::Cancelled => f.write_str("cancelado"),
            Self::Budget(s) => write!(
                f,
                "the task was stopped: {} (Pi did not stop when asked and was ended: open this conversation again first)",
                s.reason()
            ),
            Self::Reload(e) => write!(
                f,
                "{RELOAD_FAILED} ({e}): open this conversation again to go on"
            ),
        }
    }
}

impl std::error::Error for PiError {}

pub(crate) fn io_err(path: &Path, e: &std::io::Error) -> PiError {
    PiError::Io(format!("{}: {e}", path.display()))
}

/// Where Pi lives for Clio: `<root>/<version>/` (the install), `agent/` (`PI_CODING_AGENT_DIR`),
/// `sessions/` (`PI_CODING_AGENT_SESSION_DIR`) and `home/` (the `HOME` Pi sees). All 0700.
#[derive(Debug, Clone)]
pub struct PiPaths {
    pub root: PathBuf,
}

impl PiPaths {
    /// `data` is `~/.local/share/clio`.
    pub fn under_data(data: &Path) -> Self {
        Self {
            root: data.join("pi"),
        }
    }
    pub fn install_dir(&self, version: &str) -> PathBuf {
        self.root.join(version)
    }
    pub fn agent_dir(&self) -> PathBuf {
        self.root.join("agent")
    }
    pub fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }
    pub fn home_dir(&self) -> PathBuf {
        self.root.join("home")
    }
    /// Claude Code's managed settings for the bridge, written by Clio. Outside every folder the
    /// jail mounts writable; inside the jail it is `/etc/claude-code/managed-settings.json`.
    pub fn claude_policy(&self) -> PathBuf {
        self.root.join("claude-managed-settings.json")
    }
    /// What the bridge starts as Claude Code: a launcher that gives it Clio's managed settings on
    /// its command line (no root, every system). Written by Clio, read-only inside the jail.
    pub fn claude_launcher(&self) -> PathBuf {
        self.root.join("claude-launcher")
    }
    /// Creates the folders (0700). Safe to repeat.
    pub fn ensure(&self) -> Result<(), PiError> {
        for d in [
            self.root.clone(),
            self.agent_dir(),
            self.sessions_dir(),
            self.home_dir(),
        ] {
            private_dir(&d)?;
        }
        Ok(())
    }
}

/// A folder (and its missing parents) for the owner only.
pub(crate) fn private_dir(path: &Path) -> Result<(), PiError> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| io_err(path, &e))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| io_err(path, &e))
}

/// A file born 0600 (replaced if it exists).
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), PiError> {
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| io_err(path, &e))?;
    f.write_all(bytes).map_err(|e| io_err(path, &e))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| io_err(path, &e))
}
