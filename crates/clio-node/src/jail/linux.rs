//! Linux: the jail is `bwrap` (bubblewrap), with `prlimit` (util-linux) inside it for the limits.
//!
//! What the command sees: a new root made of the read-only `/usr` (plus the symlinks or folders
//! `/bin`, `/lib`, `/lib64` and the loader cache), a private `/proc`, `/dev` and `/tmp`, and the
//! working folder at `/work` (read and write). Nothing else of the person's machine is mounted.
//! No network, no other processes, an empty environment with a fixed `PATH`.
//!
//! What it does NOT do (see docs/threat-model.md): no seccomp filter (the kernel's whole syscall
//! surface stays reachable), no CPU-time accounting beyond `prlimit`, no disk quota on `/work`,
//! no protection against a kernel bug or a side channel.

use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use super::{Job, Limits, find_in_trusted};

/// Oldest `bwrap` accepted: 0.8.0 added `--disable-userns`, which we require.
/// Where Clio takes the programs it relies on: root's folders, never the `PATH`.
pub(super) const TRUSTED_DIRS: [&str; 3] = ["/usr/bin", "/bin", "/usr/local/bin"];

const MIN_BWRAP: (u32, u32, u32) = (0, 8, 0);
/// `--size` for `--tmpfs` arrived in 0.9.0; older versions run with an unbounded `/tmp`.
const SIZE_BWRAP: (u32, u32, u32) = (0, 9, 0);
/// The environment of the jailed command. Nothing else exists in it.
const FIXED_PATH: &str = "/usr/bin:/bin";
/// Where the job sees its working folder.
const WORK: &str = "/work";

fn push(a: &mut Vec<String>, xs: &[&str]) {
    a.extend(xs.iter().map(|s| (*s).to_owned()));
}

fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let v = text.split_whitespace().last()?;
    let mut it = v.split('.').map(|n| n.parse::<u32>().ok());
    Some((it.next()??, it.next()??, it.next().flatten().unwrap_or(0)))
}

/// The version of `bwrap`, refused when older than `MIN_BWRAP`.
pub(crate) fn bwrap_version(bwrap: &Path) -> Result<(u32, u32, u32), String> {
    let out = clio_core::child::command(bwrap)
        .arg("--version")
        .env_clear()
        .output()
        .map_err(|e| format!("could not run {}: {e}", bwrap.display()))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let version = parse_version(&text)
        .ok_or_else(|| format!("could not read the bwrap version from {text:?}"))?;
    if version < MIN_BWRAP {
        return Err(format!(
            "bwrap {}.{}.{} is too old, 0.8.0 or newer is needed (--disable-userns)",
            version.0, version.1, version.2
        ));
    }
    Ok(version)
}

/// Nothing of its own per run: `bwrap` makes the run's `/tmp` and home.
pub(super) struct RunDir;

impl RunDir {
    pub(super) fn keep(self) {}
}

#[derive(Debug, Clone)]
pub(super) struct Launcher {
    bwrap: PathBuf,
    prlimit: PathBuf,
    version: (u32, u32, u32),
}

impl Launcher {
    /// Finds `bwrap` and `prlimit` in the system folders and checks the `bwrap` version. This
    /// does NOT prove namespaces work on this kernel: `Jail::probe` does.
    pub(super) fn detect() -> Result<Self, String> {
        let bwrap = find_in_trusted("bwrap")
            .ok_or("bwrap (bubblewrap) is not installed in /usr/bin, /bin or /usr/local/bin")?;
        let prlimit = find_in_trusted("prlimit")
            .ok_or("prlimit (util-linux) is not installed: there would be no resource limits")?;
        let version = bwrap_version(&bwrap)?;
        if !Path::new("/usr").is_dir() {
            return Err("there is no /usr to mount read-only".into());
        }
        Ok(Self {
            bwrap,
            prlimit,
            version,
        })
    }

    pub(super) fn program(&self) -> &Path {
        &self.bwrap
    }

    pub(super) fn describe(&self) -> String {
        let (a, b, c) = self.version;
        format!("bwrap {a}.{b}.{c}")
    }

    pub(super) fn work_inside(&self, _work: &Path) -> PathBuf {
        PathBuf::from(WORK)
    }

    pub(super) fn run_dir(&self) -> Result<RunDir, String> {
        Ok(RunDir)
    }

    /// No guard: the pid namespace, `--die-with-parent` and `prlimit` do its work.
    pub(super) fn guard(
        &self,
        _lim: &Limits,
        _run: &RunDir,
    ) -> Result<Option<super::guard::Guard>, String> {
        Ok(None)
    }

    /// The arguments of `bwrap` for `job`, with the limits `lim`.
    pub(super) fn args(
        &self,
        job: &Job,
        lim: &Limits,
        _run: &RunDir,
    ) -> Result<Vec<String>, String> {
        let work = job
            .work
            .canonicalize()
            .map_err(|e| format!("working folder {}: {e}", job.work.display()))?;
        if !work.is_dir() {
            return Err(format!("{} is not a folder", work.display()));
        }
        let mut a: Vec<String> = Vec::new();
        push(
            &mut a,
            &[
                "--unshare-all",
                "--unshare-user", // `--unshare-all` only tries this one: we require it
                "--unshare-cgroup",
                "--disable-userns",
                "--cap-drop",
                "ALL",
                "--die-with-parent",
                "--new-session",
                "--clearenv",
                "--setenv",
                "PATH",
                FIXED_PATH,
                "--setenv",
                "HOME",
                "/tmp/home",
                "--setenv",
                "LANG",
                "C.UTF-8",
                "--setenv",
                "TMPDIR",
                "/tmp",
            ],
        );
        for (k, v) in &job.env {
            a.extend(["--setenv".into(), k.clone(), v.clone()]);
        }
        push(&mut a, &["--ro-bind", "/usr", "/usr"]);
        for top in ["/bin", "/sbin", "/lib", "/lib32", "/lib64"] {
            match std::fs::symlink_metadata(top) {
                Ok(m) if m.is_symlink() => {
                    let t = std::fs::read_link(top).map_err(|e| format!("{top}: {e}"))?;
                    a.extend([
                        "--symlink".into(),
                        t.to_string_lossy().into_owned(),
                        top.into(),
                    ]);
                }
                Ok(m) if m.is_dir() => {
                    a.extend(["--ro-bind".into(), top.into(), top.into()]);
                }
                _ => {}
            }
        }
        if Path::new("/etc/ld.so.cache").is_file() {
            push(
                &mut a,
                &["--ro-bind", "/etc/ld.so.cache", "/etc/ld.so.cache"],
            );
        }
        push(&mut a, &["--proc", "/proc", "--dev", "/dev"]);
        if self.version >= SIZE_BWRAP {
            a.extend(["--size".into(), lim.tmp_bytes.to_string()]);
        }
        a.extend([
            "--tmpfs".into(),
            "/tmp".into(),
            "--dir".into(),
            "/tmp/home".into(),
        ]);
        for (host, inside) in &job.mounts {
            a.extend([
                "--ro-bind".into(),
                host.to_string_lossy().into_owned(),
                inside.to_string_lossy().into_owned(),
            ]);
        }
        let w = work.to_string_lossy().into_owned();
        let bind = if job.work_read_only {
            "--ro-bind"
        } else {
            "--bind"
        };
        a.extend([bind.into(), w.clone(), WORK.into()]);
        for rel in &job.read_only {
            let host = work.join(rel);
            if host.exists() && !rel.contains("..") {
                a.extend([
                    "--ro-bind".into(),
                    host.to_string_lossy().into_owned(),
                    format!("{WORK}/{rel}"),
                ]);
            }
        }
        // The root is a tmpfs; nothing may be created in it outside the mounts above.
        a.extend([
            "--remount-ro".into(),
            "/".into(),
            "--chdir".into(),
            WORK.into(),
        ]);
        a.push("--".into());
        a.extend([
            self.prlimit.to_string_lossy().into_owned(),
            format!("--cpu={}", lim.cpu_secs),
            format!("--as={}", lim.mem_bytes),
            format!("--nproc={}", lim.procs),
            format!("--fsize={}", lim.file_bytes),
            format!("--nofile={}", lim.open_files),
            "--core=0".into(),
            "--".into(),
        ]);
        a.extend(job.argv.iter().cloned());
        Ok(a)
    }
}

/// Why the probe failed, in words.
pub(super) fn probe_failed(why: &str) -> String {
    format!(
        "bwrap cannot start here ({why}): the kernel or the system policy probably forbids unprivileged user namespaces"
    )
}

/// Only macOS's jail is found by its key (`guard::Key`): here a jail's processes cannot leave
/// its pid namespace.
pub(super) fn in_jail(_pid: u32, _canary: &std::ffi::CStr, _sibling: &std::ffi::CStr) -> bool {
    false
}

/// Only macOS's guard asks: Linux's memory limit is the kernel's.
/// No jail here is found by a key: nothing to list.
pub(super) fn all_pids() -> Option<Vec<u32>> {
    None
}

pub(super) fn footprint(_pid: u32) -> Option<u64> {
    None
}

/// Nothing to set at start: `bwrap --die-with-parent` and the pid namespace do it.
pub fn at_start(_marks: Option<PathBuf>) -> Option<i32> {
    None
}

/// Seen inside at the fixed path `fixed`.
pub(super) fn shown_at(_host: &Path, fixed: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::from(fixed))
}

/// An abstract unix socket: no file, so a jail with its own network namespace cannot reach it.
pub(crate) fn bind_abstract(name: &str) -> Result<UnixListener, String> {
    use std::os::linux::net::SocketAddrExt;
    let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())
        .map_err(|e| e.to_string())?;
    UnixListener::bind_addr(&addr).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse() {
        assert_eq!(parse_version("bubblewrap 0.13.1\n"), Some((0, 13, 1)));
        assert_eq!(parse_version("bubblewrap 0.8"), Some((0, 8, 0)));
        assert_eq!(parse_version("nonsense"), None);
    }
}
