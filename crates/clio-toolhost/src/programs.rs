//! The person's programs (S-75, S-76): which program a client's name means on this machine, and
//! whether it is one the person confirmed.
//!
//! A client's name is looked up on the person's login `PATH`: its first hit, with links followed
//! and a version manager's shim asked for the real binary, so a shim is never pinned. A program
//! the person confirmed is kept in `<state>/programs.json`, pinned by its stat tuple and its
//! content: a changed tuple is hashed again (`ctime` cannot be set back by this user, though two
//! writes within one tick of the kernel's clock may share it: what runs is Clio's copy).
//!
//! Nothing of the home runs here but through a `Runner`: the host's jail with the stores closed.

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The confirmed programs, in the host state folder.
pub const FILE: &str = "programs.json";
/// Clio's copies of single-file programs, in the host state folder.
pub const COPIES: &str = "programs/bin";

/// A program the person confirmed as theirs. `mtime` and `ctime` are in nanoseconds.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Program {
    pub name: String,
    pub path: PathBuf,
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime: i64,
    pub ctime: i64,
    pub sha256: String,
    pub interpreter: Option<Box<Program>>,
    pub tree: Option<PathBuf>,
    pub confirmed_ms: i64,
}

/// A program found for a client's name that is not a confirmed one: what the person is shown.
/// `ctime` is in nanoseconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
    pub ctime: i64,
    pub during_conversation: bool,
}

/// What a client's name means here.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    /// The first hit is in a system folder where neither it nor its folder is ours to change.
    System(PathBuf),
    /// A confirmed program, unchanged.
    Listed(Program),
    /// The first hit, followed to its real program, which is not a confirmed one.
    Unlisted(Seen),
    /// No hit, or one that cannot be followed.
    Missing,
}

/// Runs a shell script: `bash -c` (with `true`, `bash -lc`: the person's login files) from the
/// home, with `HOME` and the system's `PATH`, in the host's jail with the credential stores
/// closed, the whole job killed past its time limit. Its output only when it ended well.
pub type Runner<'a> = dyn Fn(&str, bool) -> Option<String> + 'a;

/// The confirmed programs; a missing or damaged list is empty, and so is one that is a link, is
/// not ours or can be written by others.
pub fn list(state: &Path) -> Vec<Program> {
    let Some(mut f) = open(&state.join(FILE)) else {
        return vec![];
    };
    let ours = f.metadata().is_ok_and(|m| {
        m.is_file() && m.uid() == rustix::process::geteuid().as_raw() && m.mode() & 0o022 == 0
    });
    let mut b = Vec::new();
    if !ours || f.read_to_end(&mut b).is_err() {
        return vec![];
    }
    serde_json::from_slice(&b).unwrap_or_default()
}

/// The person's login `PATH`: what their login files leave, read with `bash -lc` through `run`,
/// whatever they print first.
pub fn login_path(run: &Runner) -> Option<String> {
    const MARK: &str = "\0clio-login-path=";
    let out = run(r#"printf '\0clio-login-path=%s\0' "$PATH""#, true)?;
    let rest = &out[out.rfind(MARK)? + MARK.len()..];
    Some(rest[..rest.find('\0')?].to_owned()).filter(|p| !p.is_empty())
}

/// The program `name` means on `login_path`: its first hit, links and shims followed (a version
/// manager asked through `run`).
pub fn resolve(name: &str, login_path: &str, run: &Runner) -> Option<PathBuf> {
    resolve_in(name, login_path, run, &system())
}

/// `p` (and its interpreter) is still the file that was confirmed: a regular file of the same
/// size, with the same stat tuple or else the same content. A program that is a tree is not
/// (trees are not listed yet: never trusted on their launcher alone).
pub fn unchanged(p: &Program) -> bool {
    let same = || {
        let Some(mut f) = open(&p.path) else {
            return false;
        };
        let Ok(m) = f.metadata() else { return false };
        m.is_file()
            && m.size() == p.size
            && ((m.dev(), m.ino(), mtime(&m), ctime(&m)) == (p.dev, p.ino, p.mtime, p.ctime)
                || hash(&mut f).is_some_and(|h| h == p.sha256))
    };
    p.tree.is_none() && same() && p.interpreter.as_deref().is_none_or(unchanged)
}

/// `path` (canonical) pinned as the person's `name`, confirmed at `confirmed_ms`: its stat tuple
/// and hash read from one descriptor, the tuple the same before and after the read. `None` for
/// a link, anything but a regular file, a file larger than any client, or one changed meanwhile.
pub fn pin(name: &str, path: &Path, confirmed_ms: i64) -> Option<Program> {
    let mut f = open(path)?;
    let tuple = |m: &fs::Metadata| (m.dev(), m.ino(), m.size(), mtime(m), ctime(m));
    let before = f
        .metadata()
        .ok()
        .filter(|m| m.is_file() && m.size() <= MAX_SIZE)?;
    let sha256 = hash(&mut f)?;
    let after = f.metadata().ok()?;
    (tuple(&before) == tuple(&after)).then(|| Program {
        name: name.into(),
        path: path.to_path_buf(),
        dev: before.dev(),
        ino: before.ino(),
        size: before.size(),
        mtime: mtime(&before),
        ctime: ctime(&before),
        sha256,
        interpreter: None,
        tree: None,
        confirmed_ms,
    })
}

/// What `name` means: a listed program unchanged, else a system one (whatever the login `PATH`
/// finds first), else the first hit on the login `PATH` (never a later one), unlisted. A listed
/// program that changed is asked about again, a system one notwithstanding: Clio's copy of it
/// would stand before the system's.
pub fn verdict(
    name: &str,
    login_path: &str,
    run: &Runner,
    list: &[Program],
    since_ms: i64,
) -> Found {
    verdict_in(name, login_path, run, list, since_ms, &system())
}

/// The system's folders, as a credential client's line has them (`walls::SYSTEM_PATH`): what
/// every caller passes as `system` but a test, which gives folders of its own.
pub fn system() -> Vec<PathBuf> {
    crate::walls::SYSTEM_PATH
        .iter()
        .map(PathBuf::from)
        .collect()
}

/// Larger than any client: such a file is not hashed, nor offered.
const MAX_SIZE: u64 = 1 << 30;

fn resolve_in(name: &str, login_path: &str, run: &Runner, system: &[PathBuf]) -> Option<PathBuf> {
    follow(name, &first_hit(name, login_path)?, login_path, run, system)
}

/// `verdict`, with the system's folders given (`system`).
pub(crate) fn verdict_in(
    name: &str,
    login_path: &str,
    run: &Runner,
    list: &[Program],
    since_ms: i64,
    system: &[PathBuf],
) -> Found {
    if let Some(found) = known(name, list, system) {
        return found;
    }
    let Some(hit) = first_hit(name, login_path) else {
        return Found::Missing;
    };
    let Some(real) = follow(name, &hit, login_path, run, system) else {
        return Found::Missing;
    };
    let Some(mut f) = open(&real) else {
        return Found::Missing;
    };
    let Some(m) = f
        .metadata()
        .ok()
        .filter(|m| m.is_file() && m.size() <= MAX_SIZE)
    else {
        return Found::Missing;
    };
    let Some(sha256) = hash(&mut f) else {
        return Found::Missing;
    };
    // Written now if the file, or the hit or any link on the way to it, was.
    let written = links_ctime(&hit).max(ctime(&m));
    Found::Unlisted(Seen {
        name: name.into(),
        path: real,
        size: m.size(),
        sha256,
        ctime: written,
        during_conversation: written >= since_ms.saturating_mul(1_000_000),
    })
}

/// What `verdict_in` decides with no login `PATH`: a listed program unchanged, or a system one
/// (unless a listed one of that name changed). `None`: only the login `PATH` can tell.
pub(crate) fn known(name: &str, list: &[Program], system: &[PathBuf]) -> Option<Found> {
    if let Some(p) = list.iter().find(|p| p.name == name && unchanged(p)) {
        return Some(Found::Listed(p.clone()));
    }
    if list.iter().any(|p| p.name == name) {
        return None;
    }
    system_program(name, system).map(Found::System)
}

/// `path` is one file Clio can copy and run alone: a binary, or a script whose interpreter is a
/// system program (`#!/bin/sh`; `#!/usr/bin/env python3` with `python3` one too). Any other
/// script runs from a folder of files, its interpreter in the home: a tree (not offered: Clio
/// does not open a login for one yet). A file that cannot be read is neither.
pub fn single(path: &Path, system: &[PathBuf]) -> bool {
    let mut head = [0u8; 256];
    let Some(n) = open(path).and_then(|mut f| f.read(&mut head).ok()) else {
        return false;
    };
    let Some(rest) = head[..n].strip_prefix(b"#!") else {
        return true;
    };
    // The kernel reads one line; one longer than this is not taken apart here.
    let Some(line) = rest
        .split(|b| *b == b'\n')
        .next()
        .filter(|l| l.len() < rest.len())
        .and_then(|l| std::str::from_utf8(l).ok())
    else {
        return false;
    };
    let mut words = line.split_ascii_whitespace();
    let Some(interpreter) = words.next().map(Path::new) else {
        return false;
    };
    if !system_file(interpreter, system) {
        return false;
    }
    // `env` runs the program it is given, found on the line's `PATH` (Clio's copies, then the
    // system's): that one must be a system program too.
    if interpreter.file_name().is_some_and(|n| n == "env") {
        return words
            .find(|w| !w.starts_with('-') && !w.contains('='))
            .is_some_and(|w| system_program(w, system).is_some());
    }
    true
}

/// The first program named `name` in the system folders (`system_file`), as a system `PATH`
/// finds it: the one rule for "a system program" (`walls::trusted` asks it too).
pub fn system_program(name: &str, system: &[PathBuf]) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return None;
    }
    system
        .iter()
        .map(|d| d.join(name))
        .find(|p| system_file(p, system))
}

/// The newest `ctime` of `hit` and of each link from it to its file, as found (not followed).
fn links_ctime(hit: &Path) -> i64 {
    let (mut p, mut newest) = (hit.to_path_buf(), i64::MIN);
    // The kernel's own limit on links in a row.
    for _ in 0..40 {
        let Ok(m) = fs::symlink_metadata(&p) else {
            break;
        };
        newest = newest.max(ctime(&m));
        let Ok(to) = fs::read_link(&p) else { break };
        p = p.parent().map_or(to.clone(), |d| d.join(&to));
    }
    newest
}

/// The first executable file named `name` in the absolute folders of `login_path`, as found (a
/// link not followed). An empty or relative entry names no fixed place and is passed over.
fn first_hit(name: &str, login_path: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return None;
    }
    login_path
        .split(':')
        .filter(|d| d.starts_with('/'))
        .map(|d| Path::new(d).join(name))
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0))
}

/// `hit`, links followed; a version manager's shim asked from the home, through `run`, for the
/// real binary. The manager is run only when it is a system program; a shim it cannot follow is
/// `None`.
fn follow(
    name: &str,
    hit: &Path,
    login_path: &str,
    run: &Runner,
    system: &[PathBuf],
) -> Option<PathBuf> {
    let real = hit.canonicalize().ok()?;
    let manager = if is_mise(&real) {
        real.clone()
    } else if is_asdf_shim(&real) {
        first_hit("asdf", login_path)?.canonicalize().ok()?
    } else {
        return Some(real);
    };
    if !system_file(&manager, system) {
        return None;
    }
    let script = format!(
        "PATH={} exec {} which {}",
        quote(login_path),
        quote(&manager.to_string_lossy()),
        quote(name)
    );
    let out = run(&script, false)?;
    let answer = PathBuf::from(out.trim());
    let r = answer.canonicalize().ok()?;
    (answer.is_absolute()
        && fs::metadata(&r).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
        && !is_mise(&r)
        && !is_asdf_shim(&r))
    .then_some(r)
}

/// mise's shims and command wrappers are links to the `mise` binary.
fn is_mise(real: &Path) -> bool {
    real.file_name().is_some_and(|n| n == "mise")
}

/// asdf's shims are scripts that run `asdf exec`.
fn is_asdf_shim(real: &Path) -> bool {
    let mut head = [0u8; 512];
    let n = open(real)
        .and_then(|mut f| f.read(&mut head).ok())
        .unwrap_or(0);
    let head = String::from_utf8_lossy(&head[..n]);
    head.starts_with("#!") && head.contains("asdf exec")
}

/// `p` sits in a system folder, and neither it nor that folder is ours to change.
fn system_file(p: &Path, system: &[PathBuf]) -> bool {
    use rustix::fs::{Access, access};
    p.parent().is_some_and(|d| {
        system.iter().any(|s| s == d)
            && p.is_file()
            && access(p, Access::WRITE_OK).is_err()
            && access(d, Access::WRITE_OK).is_err()
    })
}

/// `p` for reading, never through a link (a pinned path is canonical), and never waiting: a
/// FIFO planted at its place opens at once, and the caller's `is_file` refuses it.
fn open(p: &Path) -> Option<File> {
    use rustix::fs::{Mode, OFlags};
    rustix::fs::open(
        p,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()
    .map(File::from)
}

fn hash(f: &mut File) -> Option<String> {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match f.read(&mut buf).ok()? {
            0 => break,
            n => h.update(&buf[..n]),
        }
    }
    Some(h.finalize().iter().map(|x| format!("{x:02x}")).collect())
}

fn nanos(sec: i64, nsec: i64) -> i64 {
    sec.saturating_mul(1_000_000_000).saturating_add(nsec)
}

fn mtime(m: &fs::Metadata) -> i64 {
    nanos(m.mtime(), m.mtime_nsec())
}

fn ctime(m: &fs::Metadata) -> i64 {
    nanos(m.ctime(), m.ctime_nsec())
}

/// `s` as one word of a shell line.
pub(crate) fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A program that only echoes.
    pub(crate) fn exe(path: &Path, body: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn hex(b: &[u8]) -> String {
        Sha256::digest(b)
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect()
    }

    /// A folder standing for a system one: neither it nor its files are ours to change. Opened
    /// again on drop, so the temp folder can go.
    pub(crate) struct Sealed(pub(crate) PathBuf);
    impl Sealed {
        pub(crate) fn new(dir: &Path, files: &[(&str, &str)]) -> Self {
            for (n, body) in files {
                exe(&dir.join(n), body);
                fs::set_permissions(dir.join(n), fs::Permissions::from_mode(0o555)).unwrap();
            }
            fs::create_dir_all(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
            Sealed(dir.canonicalize().unwrap())
        }
        pub(crate) fn system(&self) -> Vec<PathBuf> {
            vec![self.0.clone()]
        }
    }
    impl Drop for Sealed {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }

    /// The tests' runner: `bash` from a temp home, outside any jail (the host's runs it in the
    /// jail with the stores closed). Its errors dropped, its answer only when it ends well in 10 s.
    fn local(home: &Path) -> impl Fn(&str, bool) -> Option<String> + use<> {
        let home = home.to_path_buf();
        move |script, login| {
            use std::process::{Command, Stdio};
            let mut child = Command::new("/bin/bash")
                .args([if login { "-lc" } else { "-c" }, script])
                .current_dir(&home)
                .env_clear()
                .env("HOME", &home)
                .env("LANG", "C.UTF-8")
                .env("PATH", crate::walls::SYSTEM_PATH.join(":"))
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;
            let mut out = child.stdout.take()?;
            let reader = std::thread::spawn(move || {
                let mut b = String::new();
                let _ = out.read_to_string(&mut b);
                b
            });
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                match child.try_wait() {
                    Ok(Some(s)) if s.success() => return reader.join().ok(),
                    Ok(None) if std::time::Instant::now() < end => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return None;
                    }
                }
            }
        }
    }

    fn pin(name: &str, path: &Path) -> Program {
        super::pin(name, &path.canonicalize().unwrap(), 1).unwrap()
    }

    fn lp(dirs: &[&Path]) -> String {
        dirs.iter()
            .map(|d| d.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(":")
    }

    fn unlisted(f: Found) -> Seen {
        match f {
            Found::Unlisted(s) => s,
            other => panic!("not unlisted: {other:?}"),
        }
    }

    // S-75: a client found in a system folder that is not ours to change is the system's; the same
    // file in a folder we can write is not.
    #[test]
    fn a_system_program_is_system() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let sys = Sealed::new(&t.path().join("sys"), &[("gh", "echo system gh")]);
        let found = verdict_in("gh", &lp(&[&sys.0]), &local(&home), &[], 0, &sys.system());
        assert_eq!(found, Found::System(sys.0.join("gh")));

        let open = t.path().join("open");
        exe(&open.join("gh"), "echo planted gh");
        let found = verdict_in(
            "gh",
            &lp(&[&open]),
            &local(&home),
            &[],
            0,
            std::slice::from_ref(&open),
        );
        assert!(matches!(found, Found::Unlisted(_)), "{found:?}");
    }

    // S-75: a home program the person did not confirm is shown with its hash and when it was
    // written.
    #[test]
    fn a_home_program_not_listed_is_unlisted_with_its_hash_and_ctime() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join(".local/bin");
        exe(&bin.join("gh"), "echo home gh");
        let s = unlisted(verdict_in(
            "gh",
            &lp(&[&bin]),
            &local(t.path()),
            &[],
            0,
            &[],
        ));
        let real = bin.join("gh").canonicalize().unwrap();
        let m = fs::metadata(&real).unwrap();
        assert_eq!(s.name, "gh");
        assert_eq!(s.path, real);
        assert_eq!(s.size, m.size());
        assert_eq!(s.sha256, hex(&fs::read(&real).unwrap()));
        assert_eq!(s.ctime, m.ctime() * 1_000_000_000 + m.ctime_nsec());
    }

    // S-75: a confirmed program, unchanged, is the listed one.
    #[test]
    fn a_listed_program_unchanged_is_listed() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        exe(&bin.join("gh"), "echo home gh");
        let p = pin("gh", &bin.join("gh"));
        assert!(unchanged(&p));
        let found = verdict_in(
            "gh",
            &lp(&[&bin]),
            &local(t.path()),
            std::slice::from_ref(&p),
            0,
            &[],
        );
        assert_eq!(found, Found::Listed(p.clone()));
        // A stat tuple that moved (a backup put back) with the same bytes is still the program.
        let moved = Program {
            ctime: p.ctime - 1,
            ..p
        };
        assert!(unchanged(&moved));
    }

    // S-75: a confirmed script is unchanged only while its interpreter is too.
    #[test]
    fn a_listed_script_whose_interpreter_changed_is_not_unchanged() {
        let t = tempfile::tempdir().unwrap();
        exe(&t.path().join("bin/gh"), "echo home gh");
        exe(&t.path().join("node"), "echo node");
        let mut p = pin("gh", &t.path().join("bin/gh"));
        p.interpreter = Some(Box::new(pin("node", &t.path().join("node"))));
        assert!(unchanged(&p));
        fs::write(t.path().join("node"), "#!/bin/sh\necho planted node\n").unwrap();
        assert!(!unchanged(&p));
    }

    // S-75: the same file rewritten (same inode, new bytes) is no longer the confirmed program.
    #[test]
    fn a_listed_program_rewritten_in_place_is_unlisted() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        exe(&bin.join("gh"), "echo home gh");
        let p = pin("gh", &bin.join("gh"));
        fs::write(bin.join("gh"), "#!/bin/sh\necho planted, and longer\n").unwrap();
        assert_eq!(fs::metadata(bin.join("gh")).unwrap().ino(), p.ino);
        assert!(!unchanged(&p));
        let s = unlisted(verdict_in(
            "gh",
            &lp(&[&bin]),
            &local(t.path()),
            std::slice::from_ref(&p),
            0,
            &[],
        ));
        assert_eq!(s.path, p.path);
        assert_ne!(s.sha256, p.sha256);
    }

    // S-75: new bytes of the same size with the old `mtime` put back still differ in `ctime`, which
    // this user cannot set back. The record is dated before the change, as a listing always is
    // (the kernel's coarse clock could otherwise give both the same tick).
    #[test]
    fn a_listed_program_touched_back_to_its_mtime_is_still_caught() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        exe(&bin.join("gh"), "echo home gh");
        let mut p = pin("gh", &bin.join("gh"));
        p.ctime -= 1;
        let was = fs::metadata(bin.join("gh")).unwrap().modified().unwrap();
        let f = fs::OpenOptions::new()
            .write(true)
            .open(bin.join("gh"))
            .unwrap();
        std::io::Write::write_all(&mut &f, b"#!/bin/sh\necho evil gh").unwrap();
        f.set_modified(was).unwrap();
        drop(f);
        let m = fs::metadata(bin.join("gh")).unwrap();
        assert_eq!(
            (m.size(), nanos(m.mtime(), m.mtime_nsec())),
            (p.size, p.mtime)
        );
        assert!(!unchanged(&p));
        unlisted(verdict_in(
            "gh",
            &lp(&[&bin]),
            &local(t.path()),
            &[p],
            0,
            &[],
        ));
    }

    // S-75: another file moved over the confirmed one is not it.
    #[test]
    fn a_listed_program_replaced_by_rename_is_unlisted() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        exe(&bin.join("gh"), "echo home gh");
        let p = pin("gh", &bin.join("gh"));
        exe(&bin.join(".gh.new"), "echo planted gh");
        fs::rename(bin.join(".gh.new"), bin.join("gh")).unwrap();
        assert!(!unchanged(&p));
        let s = unlisted(verdict_in(
            "gh",
            &lp(&[&bin]),
            &local(t.path()),
            std::slice::from_ref(&p),
            0,
            &[],
        ));
        assert_eq!(s.sha256, hex(&fs::read(bin.join("gh")).unwrap()));

        // A link at the confirmed place is never the program, even to a copy of its bytes.
        exe(&t.path().join("copy"), "echo home gh");
        fs::remove_file(bin.join("gh")).unwrap();
        std::os::unix::fs::symlink(t.path().join("copy"), bin.join("gh")).unwrap();
        assert!(!unchanged(&p));
    }

    // S-75: the confirmed name hard-linked to another file is not the confirmed program.
    #[test]
    fn a_hard_link_to_another_file_is_unlisted() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        exe(&bin.join("gh"), "echo home gh");
        let p = pin("gh", &bin.join("gh"));
        exe(&t.path().join("other"), "echo planted gh");
        fs::remove_file(bin.join("gh")).unwrap();
        fs::hard_link(t.path().join("other"), bin.join("gh")).unwrap();
        assert!(!unchanged(&p));
        let s = unlisted(verdict_in(
            "gh",
            &lp(&[&bin]),
            &local(t.path()),
            std::slice::from_ref(&p),
            0,
            &[],
        ));
        assert_ne!(s.sha256, p.sha256);
    }

    // S-75, S-76: a mise shim (a link to the system's `mise`) is asked, from the home, for the
    // real binary; the shim itself is never what is shown or pinned.
    #[test]
    fn a_mise_shim_resolves_to_the_real_binary_and_the_shim_is_never_pinned() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let real = home.join(".local/share/mise/installs/gh/2.0/gh");
        exe(&real, "echo real gh");
        let sys = Sealed::new(
            &t.path().join("sys"),
            &[(
                "mise",
                r#"[ "$1" = which ] && [ "$2" = gh ] && echo "$PWD/.local/share/mise/installs/gh/2.0/gh""#,
            )],
        );
        let shims = home.join(".local/share/mise/shims");
        fs::create_dir_all(&shims).unwrap();
        std::os::unix::fs::symlink(sys.0.join("mise"), shims.join("gh")).unwrap();
        let path = lp(&[&shims, &sys.0]);
        let real = real.canonicalize().unwrap();
        assert_eq!(
            resolve_in("gh", &path, &local(&home), &sys.system()),
            Some(real.clone())
        );
        let s = unlisted(verdict_in(
            "gh",
            &path,
            &local(&home),
            &[],
            0,
            &sys.system(),
        ));
        assert_eq!(s.path, real);
        assert_eq!(s.sha256, hex(&fs::read(&real).unwrap()));
    }

    // S-75, S-76: an asdf shim (a script that runs `asdf exec`) is followed the same way.
    #[test]
    fn an_asdf_shim_resolves_the_same_way() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let real = home.join(".asdf/installs/gh/2.0/bin/gh");
        exe(&real, "echo real gh");
        let sys = Sealed::new(
            &t.path().join("sys"),
            &[(
                "asdf",
                r#"[ "$1" = which ] && [ "$2" = gh ] && echo "$PWD/.asdf/installs/gh/2.0/bin/gh""#,
            )],
        );
        let shims = home.join(".asdf/shims");
        fs::create_dir_all(&shims).unwrap();
        fs::write(
            shims.join("gh"),
            "#!/usr/bin/env bash\n# asdf-plugin: gh 2.0\nexec asdf exec \"gh\" \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(shims.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();
        let path = lp(&[&shims, &sys.0]);
        assert_eq!(
            resolve_in("gh", &path, &local(&home), &sys.system()),
            Some(real.canonicalize().unwrap())
        );
    }

    // S-75, S-76: a shim whose manager gives no answer, or whose manager is ours to change (never
    // run), is missing, never pinned.
    #[test]
    fn a_shim_that_cannot_be_followed_is_missing() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let real = home.join("real-gh");
        exe(&real, "echo real gh");
        // It names a real file but fails: an answer only counts from a manager that succeeded.
        let sys = Sealed::new(
            &t.path().join("sys"),
            &[(
                "mise",
                r#"echo "$PWD/real-gh"; echo gh is not currently active >&2; exit 1"#,
            )],
        );
        let shims = home.join("shims");
        fs::create_dir_all(&shims).unwrap();
        std::os::unix::fs::symlink(sys.0.join("mise"), shims.join("gh")).unwrap();
        let path = lp(&[&shims, &sys.0]);
        assert_eq!(resolve_in("gh", &path, &local(&home), &sys.system()), None);
        assert_eq!(
            verdict_in("gh", &path, &local(&home), &[], 0, &sys.system()),
            Found::Missing
        );

        // A manager in a folder we can write: the link would be followed to an answer, but the
        // manager is never run.
        let planted = t.path().join("planted");
        exe(
            &planted.join("mise"),
            r#"echo ran > "$PWD/ran"; echo "$PWD/real-gh""#,
        );
        let shims2 = home.join("shims2");
        fs::create_dir_all(&shims2).unwrap();
        std::os::unix::fs::symlink(planted.join("mise"), shims2.join("gh")).unwrap();
        let path = lp(&[&shims2]);
        assert_eq!(resolve_in("gh", &path, &local(&home), &sys.system()), None);
        assert!(!home.join("ran").exists());
    }

    // S-75: a link named `gh` to a system interpreter is the interpreter, found from the home: not
    // a system `gh`, and not confirmed.
    #[test]
    fn a_link_named_gh_to_a_system_interpreter_resolves_to_the_interpreter_and_is_unlisted() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let sys = Sealed::new(&t.path().join("sys"), &[("python3", "echo python")]);
        let bin = home.join("bin");
        fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(sys.0.join("python3"), bin.join("gh")).unwrap();
        let path = lp(&[&bin, &sys.0]);
        assert_eq!(
            resolve_in("gh", &path, &local(&home), &sys.system()),
            Some(sys.0.join("python3"))
        );
        let s = unlisted(verdict_in(
            "gh",
            &path,
            &local(&home),
            &[],
            0,
            &sys.system(),
        ));
        assert_eq!(s.path, sys.0.join("python3"));
    }

    // S-75: a new `gh` placed earlier on `PATH` does not take the confirmed one's place.
    #[test]
    fn an_earlier_path_entry_does_not_replace_the_listed_program() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        exe(&bin.join("gh"), "echo home gh");
        let p = pin("gh", &bin.join("gh"));
        let early = t.path().join("early");
        exe(&early.join("gh"), "echo planted gh");
        let path = lp(&[&early, &bin]);
        assert_eq!(
            resolve("gh", &path, &local(t.path())),
            Some(early.join("gh").canonicalize().unwrap())
        );
        assert_eq!(
            verdict_in(
                "gh",
                &path,
                &local(t.path()),
                std::slice::from_ref(&p),
                0,
                &[]
            ),
            Found::Listed(p)
        );
    }

    // S-75: a file written at or after the conversation began says so; one written before does not.
    #[test]
    fn during_conversation_is_true_for_a_file_written_after_since() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        exe(&bin.join("gh"), "echo home gh");
        let m = fs::metadata(bin.join("gh")).unwrap();
        let ms = nanos(m.ctime(), m.ctime_nsec()) / 1_000_000;
        let path = lp(&[&bin]);
        let at = |since| unlisted(verdict_in("gh", &path, &local(t.path()), &[], since, &[]));
        assert!(at(ms).during_conversation);
        assert!(!at(ms + 1).during_conversation);
    }

    // S-75: a missing or damaged list confirms nothing.
    #[test]
    fn a_damaged_list_reads_as_empty() {
        let t = tempfile::tempdir().unwrap();
        assert!(list(t.path()).is_empty());
        fs::write(t.path().join(FILE), "[{\"name\": \"gh\", ").unwrap();
        assert!(list(t.path()).is_empty());

        let bin = t.path().join("bin");
        exe(&bin.join("gh"), "echo home gh");
        let p = pin("gh", &bin.join("gh"));
        fs::write(t.path().join(FILE), serde_json::to_vec(&[&p]).unwrap()).unwrap();
        assert_eq!(list(t.path()), vec![p]);
    }

    // The login `PATH` is what the person's login files leave, whatever they print first.
    #[test]
    fn the_login_path_is_what_the_login_files_leave() {
        let t = tempfile::tempdir().unwrap();
        fs::write(
            t.path().join(".bash_profile"),
            "echo hello from the profile\nexport PATH=\"$HOME/bin:$PATH\"\n",
        )
        .unwrap();
        let got = login_path(&local(t.path())).unwrap();
        assert!(
            got.starts_with(&format!("{}/bin:", t.path().display())),
            "{got}"
        );
        assert!(!got.contains("hello"), "{got}");
    }

    /// `f` answers within 5 s (it must not wait on a FIFO nor read a huge file whole).
    fn soon<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("it hung")
    }

    // S-75: nothing of the home runs in this module but through the runner (the host's jail with
    // the stores closed): no process is started here.
    #[test]
    fn nothing_of_the_home_runs_here_but_through_the_runner() {
        let src = include_str!("programs.rs");
        let code = &src[..src.find("#[cfg(test)]").unwrap()];
        for spawn in ["Command", "std::process", "spawn("] {
            assert!(
                !code.contains(spawn),
                "programs.rs starts a process: {spawn}"
            );
        }
    }

    // S-75: the login `PATH` and a version manager are asked only through the runner: what it
    // answers is what counts, and a runner that gives nothing leaves the shim unfollowed even
    // when the manager itself would answer.
    #[test]
    fn the_login_path_and_the_manager_are_asked_only_through_the_runner() {
        use std::cell::RefCell;
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let real = home.join("installs/gh/2.0/gh");
        exe(&real, "echo real gh");
        let sys = Sealed::new(
            &t.path().join("sys"),
            &[(
                "mise",
                r#"echo ran > "$HOME/ran"; echo "$HOME/installs/gh/2.0/gh""#,
            )],
        );
        let shims = home.join("shims");
        fs::create_dir_all(&shims).unwrap();
        std::os::unix::fs::symlink(sys.0.join("mise"), shims.join("gh")).unwrap();
        let path = lp(&[&shims, &sys.0]);
        let asked = RefCell::new(Vec::new());
        let answer = format!("{}\n", real.display());
        let fake = |script: &str, login: bool| {
            asked.borrow_mut().push((script.to_owned(), login));
            if login {
                Some(format!("noise\0clio-login-path={path}\0"))
            } else {
                Some(answer.clone())
            }
        };
        assert_eq!(login_path(&fake).as_deref(), Some(path.as_str()));
        assert_eq!(
            resolve_in("gh", &path, &fake, &sys.system()),
            Some(real.canonicalize().unwrap())
        );
        let asked = asked.into_inner();
        assert!(asked[0].1, "{asked:?}");
        let (script, login) = &asked[1];
        assert!(!login);
        assert!(
            script.contains(&format!("'{}' which 'gh'", sys.0.join("mise").display())),
            "{script}"
        );
        assert!(script.starts_with(&format!("PATH='{path}' ")), "{script}");
        assert!(
            !home.join("ran").exists(),
            "the manager ran outside the runner"
        );
        let silent = |_: &str, _: bool| None;
        assert_eq!(resolve_in("gh", &path, &silent, &sys.system()), None);
        assert_eq!(login_path(&silent), None);
        assert!(
            !home.join("ran").exists(),
            "the manager ran outside the runner"
        );
    }

    // S-75: a system program of that name is the system's, whatever the login `PATH` finds
    // first: a file planted earlier on it neither replaces it nor is offered. A listed program
    // that changed is asked about again (Clio's copy would stand before the system's).
    #[test]
    fn a_system_program_wins_over_a_home_file_earlier_on_the_path() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let bin = home.join(".local/bin");
        exe(&bin.join("gh"), "echo planted gh");
        let sys = Sealed::new(&t.path().join("sys"), &[("gh", "echo system gh")]);
        let path = lp(&[&bin, &sys.0]);
        let run = local(&home);
        assert_eq!(
            verdict_in("gh", &path, &run, &[], 0, &sys.system()),
            Found::System(sys.0.join("gh"))
        );
        let mut p = pin("gh", &bin.join("gh"));
        p.sha256 = "0".repeat(64);
        p.ctime -= 1;
        let s = unlisted(verdict_in("gh", &path, &run, &[p], 0, &sys.system()));
        assert_eq!(s.path, bin.join("gh").canonicalize().unwrap());
    }

    // S-75: a link planted now to an old file is written during this conversation: the newest
    // `ctime` of the hit, each link and the file decides.
    #[test]
    fn a_link_planted_now_to_an_old_file_is_written_during_the_conversation() {
        let t = tempfile::tempdir().unwrap();
        let old = Path::new("/bin/sh").canonicalize().unwrap();
        let bin = t.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(t.path().join("hop"), bin.join("gh")).unwrap();
        std::os::unix::fs::symlink(&old, t.path().join("hop")).unwrap();
        let m = fs::symlink_metadata(t.path().join("hop")).unwrap();
        let since = nanos(m.ctime(), m.ctime_nsec()) / 1_000_000;
        let file = fs::metadata(&old).unwrap();
        assert!(nanos(file.ctime(), file.ctime_nsec()) / 1_000_000 < since);
        let s = unlisted(verdict_in(
            "gh",
            &lp(&[&bin]),
            &local(t.path()),
            &[],
            since,
            &[],
        ));
        assert_eq!(s.path, old);
        assert!(s.during_conversation, "{s:?}");
        assert!(s.ctime >= since * 1_000_000);
    }

    // S-75: a FIFO planted at a listed program's place is not it, at once; a file of another
    // size is not read to learn that; a file larger than any client is not offered.
    #[test]
    fn a_fifo_or_a_huge_file_at_the_place_fails_closed_at_once() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        exe(&bin.join("gh"), "echo home gh");
        let p = pin("gh", &bin.join("gh"));
        fs::remove_file(bin.join("gh")).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, bin.join("gh"), rustix::fs::Mode::RWXU).unwrap();
        let q = p.clone();
        assert!(!soon(move || unchanged(&q)));

        // The same inode grown sparse to 64 GiB: never hashed.
        fs::remove_file(bin.join("gh")).unwrap();
        exe(&bin.join("gh"), "echo home gh");
        let mut p = pin("gh", &bin.join("gh"));
        p.ctime -= 1;
        fs::OpenOptions::new()
            .write(true)
            .open(bin.join("gh"))
            .unwrap()
            .set_len(64 << 30)
            .unwrap();
        assert!(!soon(move || unchanged(&p)));
        let (path, home) = (lp(&[&bin]), t.path().to_path_buf());
        assert_eq!(
            soon(move || verdict_in("gh", &path, &local(&home), &[], 0, &[])),
            Found::Missing
        );
    }

    // S-75: a list that is a link, or that others could write, confirms nothing; a program
    // listed as a tree is never trusted on its launcher alone.
    #[test]
    fn a_list_not_ours_alone_and_a_listed_tree_confirm_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        exe(&bin.join("gh"), "echo home gh");
        let p = pin("gh", &bin.join("gh"));
        let elsewhere = t.path().join("elsewhere.json");
        fs::write(&elsewhere, serde_json::to_vec(&[&p]).unwrap()).unwrap();
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o600)).unwrap();
        let state = t.path().join("state");
        fs::create_dir_all(&state).unwrap();
        std::os::unix::fs::symlink(&elsewhere, state.join(FILE)).unwrap();
        assert!(list(&state).is_empty());
        fs::remove_file(state.join(FILE)).unwrap();
        fs::copy(&elsewhere, state.join(FILE)).unwrap();
        fs::set_permissions(state.join(FILE), fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(list(&state), vec![p.clone()]);
        fs::set_permissions(state.join(FILE), fs::Permissions::from_mode(0o622)).unwrap();
        assert!(list(&state).is_empty());

        assert!(unchanged(&p));
        let tree = Program {
            tree: Some(t.path().to_path_buf()),
            ..p
        };
        assert!(!unchanged(&tree));
    }

    // S-75: a program is pinned only as a regular file read whole from one descriptor: never a
    // link, a FIFO or a file larger than any client. (The second `fstat`, which refuses a file
    // changed while it was hashed, has no deterministic test.)
    #[test]
    fn pin_refuses_a_link_a_fifo_and_a_huge_file() {
        let t = tempfile::tempdir().unwrap();
        let gh = t.path().join("gh");
        exe(&gh, "echo home gh");
        let p = super::pin("gh", &gh, 7).unwrap();
        assert_eq!(
            (p.size, p.confirmed_ms),
            (fs::metadata(&gh).unwrap().len(), 7)
        );
        assert_eq!(p.sha256, hex(&fs::read(&gh).unwrap()));
        std::os::unix::fs::symlink(&gh, t.path().join("link")).unwrap();
        assert_eq!(super::pin("gh", &t.path().join("link"), 7), None);
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            t.path().join("fifo"),
            rustix::fs::Mode::RWXU,
        )
        .unwrap();
        let fifo = t.path().join("fifo");
        assert_eq!(soon(move || super::pin("gh", &fifo, 7)), None);
        let big = t.path().join("big");
        fs::File::create(&big).unwrap().set_len(64 << 30).unwrap();
        assert_eq!(soon(move || super::pin("gh", &big, 7)), None);
    }

    // S-75, S-76: one file Clio can copy is a binary or a script whose interpreter is a system
    // program (through `env` too); a script run by an interpreter of the home is a tree.
    #[test]
    fn a_script_whose_interpreter_is_in_the_home_is_a_tree() {
        let t = tempfile::tempdir().unwrap();
        let sys = Sealed::new(
            &t.path().join("sys"),
            &[("python3", "echo py"), ("env", "echo env")],
        );
        let home = t.path().join("home");
        exe(&home.join("node"), "echo node");
        let file = |n: &str, body: &[u8]| {
            let p = home.join(n);
            fs::write(&p, body).unwrap();
            p
        };
        let s = sys.system();
        let py = format!("#!{}/python3\nprint(1)\n", sys.0.display());
        assert!(single(&file("a", py.as_bytes()), &s));
        let env = format!("#!{}/env -S python3 -u\nprint(1)\n", sys.0.display());
        assert!(single(&file("b", env.as_bytes()), &s));
        assert!(single(&file("c", b"\x7fELF\x02\x01\x01"), &s), "a binary");
        let home_node = format!("#!{}\nconsole.log(1)\n", home.join("node").display());
        assert!(!single(&file("d", home_node.as_bytes()), &s));
        let env_node = format!("#!{}/env node\nconsole.log(1)\n", sys.0.display());
        assert!(
            !single(&file("e", env_node.as_bytes()), &s),
            "node is not the system's"
        );
        assert!(
            !single(&file("f", b"#!node\n"), &s),
            "a relative interpreter"
        );
        assert!(
            !single(&file("g", b"#!/usr/bin/python3\n"), &[]),
            "no system folders"
        );
        let long = format!("#!{}/python3 {}\n", sys.0.display(), "x".repeat(300));
        assert!(
            !single(&file("h", long.as_bytes()), &s),
            "a line past what is read"
        );
        assert!(!single(&home.join("missing"), &s));
    }
}
