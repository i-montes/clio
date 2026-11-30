//! The person's programs (S-75, S-76): which program a client's name means on this machine, and
//! whether it is one the person confirmed.
//!
//! A client's name is looked up on the person's login `PATH`: its first hit, with links followed
//! and a version manager's shim asked for the real binary, so a shim is never pinned. A program
//! the person confirmed is kept in `<state>/programs.json`, pinned by its stat tuple and its
//! content: a changed tuple is hashed again (`ctime` cannot be set back by this user, though two
//! writes within one tick of the kernel's clock may share it: what runs is Clio's copy), and the
//! new tuple of the same bytes is kept in memory, never written.
//!
//! The only door to the list is the person's yes in the box (`confirm`, from
//! `pending::approve_program`): the bytes the box showed are copied into `<state>/programs/bin`,
//! and listed only if the copy's hash is the one shown. `forget` is `clio programs forget`.
//!
//! Nothing of the home runs here but through a `Runner`: the host's jail with the stores closed.

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The confirmed programs, in the host state folder.
pub const FILE: &str = "programs.json";
/// Clio's copies of single-file programs, in the host state folder.
pub const COPIES: &str = "programs/bin";
/// Why a command whose client is a program of the home nobody confirmed waits (S-75): the item's
/// stored reason, which is how bypass and the box know it.
pub const UNLISTED: &str = "it opens the person's credential store for a program in their home they have not confirmed as theirs";
/// What the model is told when the person confirmed a program whose command needs an answer of
/// its own (`pending::program_then`): the program is theirs now, and the command did not run.
pub fn confirmed_not_run(name: &str, class: &str) -> String {
    format!(
        "[clio] The person confirmed «{name}» of their home as theirs: Clio runs her copy of it from now on. The command itself did not run: as a «{class}» it needs its own answer. Run it again if it is still wanted; it goes the way any «{class}» goes."
    )
}

/// What the model is told when the person said no to a program of that client's name in this
/// conversation: its line ran with the store closed, and nothing about it is asked again here.
pub const REFUSED: &str = "[clio] The person said no to this client's program of their home in this conversation: its store stays closed, whatever file it is now, and they are not asked about it again in this conversation. Go on without it, or use another client.";
/// The longest path the box shows: one longer is not offered (it would not be read whole).
const MAX_SHOWN: usize = 512;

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
/// (trees are not listed yet: never trusted on their launcher alone). A tuple hashed once is
/// known by it (`HASHED`): the same bytes after a `chmod` or a restore are hashed once, not on
/// every line (design §1.3).
pub fn unchanged(p: &Program) -> bool {
    let same = || {
        let Some(mut f) = open(&p.path) else {
            return false;
        };
        let Ok(m) = f.metadata() else { return false };
        let now = tuple(&m);
        if !m.is_file() || m.size() != p.size {
            return false;
        }
        if now == (p.dev, p.ino, p.size, p.mtime, p.ctime) {
            return true;
        }
        let key = (p.path.clone(), p.sha256.clone());
        let mut known = HASHED.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((t, same)) = known.get(&key)
            && *t == now
        {
            return *same;
        }
        let same = hash(&mut f, p.size).is_some_and(|h| h == p.sha256);
        // shortcut: a bound, not an order: past it all is forgotten (and hashed again once).
        if known.len() >= 256 {
            known.clear();
        }
        known.insert(key, (now, same));
        same
    };
    same()
}

/// A file's stat tuple: device, inode, size, `mtime`, `ctime` (nanoseconds).
type Tuple = (u64, u64, u64, i64, i64);

fn tuple(m: &fs::Metadata) -> Tuple {
    (m.dev(), m.ino(), m.size(), mtime(m), ctime(m))
}

/// The tuple at which a listed file (its path, its listed hash) was last hashed, and whether its
/// bytes were the listed ones: in memory only, as the list is the person's `clio`'s to write.
static HASHED: std::sync::LazyLock<std::sync::Mutex<Hashed>> =
    std::sync::LazyLock::new(Default::default);

/// `HASHED`'s map: (path, listed hash) to (the tuple it was hashed at, the same bytes).
type Hashed = std::collections::HashMap<(PathBuf, String), (Tuple, bool)>;

/// `path` (canonical) pinned as the person's `name`, confirmed at `confirmed_ms`: its stat tuple
/// and hash read from one descriptor. `None` for a link, anything but a regular file or a file
/// larger than any client. (The tests' way to list a program; the person's is `confirm`.)
#[cfg(test)]
pub(crate) fn pin(name: &str, path: &Path, confirmed_ms: i64) -> Option<Program> {
    let mut f = open(path)?;
    let m = f
        .metadata()
        .ok()
        .filter(|m| m.is_file() && m.size() <= MAX_SIZE)?;
    Some(Program {
        sha256: hash(&mut f, m.size())?,
        ..entry(name, path, &m, confirmed_ms)
    })
}

/// The entry of `path` as `name`, with the stat of `m` and no hash yet.
fn entry(name: &str, path: &Path, m: &fs::Metadata, confirmed_ms: i64) -> Program {
    Program {
        name: name.into(),
        path: path.to_path_buf(),
        dev: m.dev(),
        ino: m.ino(),
        size: m.size(),
        mtime: mtime(m),
        ctime: ctime(m),
        sha256: String::new(),
        confirmed_ms,
    }
}

/// The person's yes to `seen` (S-75): the file it names is copied, byte by byte, into a new file
/// of Clio's folder (`COPIES`, created exclusively: never a link, never the person's own file
/// renamed), and listed only if THE COPY's hash and size are the ones the box showed and it is one
/// native program (`single`). Any difference: the copy is removed, nothing is listed, the store
/// stays closed, and the error says why. An entry of that name is replaced; the list is written
/// whole, 0600, through a rename.
pub fn confirm(state: &Path, seen: &Seen, confirmed_ms: i64) -> Result<Program, String> {
    let name = seen.name.as_str();
    if !crate::walls::client_program(name) {
        return Err(format!("«{name}» is not a client Clio knows"));
    }
    let changed = || {
        format!(
            "the file changed after the box showed it: nothing was listed, {name}'s store stays closed"
        )
    };
    let mut from = open(&seen.path).ok_or_else(changed)?;
    let m = from
        .metadata()
        .ok()
        .filter(|m| m.is_file() && m.size() <= MAX_SIZE)
        .ok_or_else(changed)?;
    let copies = state.join(COPIES);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&copies)
        .map_err(|e| format!("Clio's folder for copies cannot be made: {e}"))?;
    let tmp = copies.join(format!(".{name}.{}.{}", std::process::id(), confirmed_ms));
    let made = (|| -> Result<(), String> {
        let mut to = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&tmp)
            .map_err(|e| format!("the copy cannot be made: {e}"))?;
        // Never more than the file was when opened: one a command keeps growing is no copy.
        std::io::copy(&mut (&mut from).take(m.size() + 1), &mut to)
            .map_err(|e| format!("the copy failed: {e}"))?;
        to.sync_all().map_err(|e| format!("the copy failed: {e}"))?;
        drop(to);
        // What will run is the copy: its own bytes are what must be the ones shown.
        let mut back = open(&tmp).ok_or("the copy cannot be read back")?;
        let size = back.metadata().map(|m| m.size()).ok();
        let sha = size.and_then(|n| hash(&mut back, n));
        if size != Some(seen.size) || sha.as_deref() != Some(seen.sha256.as_str()) {
            return Err(changed());
        }
        if !single(&tmp) {
            return Err(format!(
                "«{name}» is {TREE_WORDS}: Clio does not open its login or store yet; nothing was listed"
            ));
        }
        Ok(())
    })();
    if let Err(e) = made {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let _lock = lock(state)?;
    // What a yes cut short left of this name (never read, never run): gone.
    let stale = format!(".{name}.");
    for e in fs::read_dir(&copies).into_iter().flatten().flatten() {
        let n = e.file_name();
        if n.to_str().is_some_and(|n| n.starts_with(&stale)) && e.path() != tmp {
            let _ = fs::remove_file(e.path());
        }
    }
    fs::rename(&tmp, copies.join(name)).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("the copy cannot be put in place: {e}")
    })?;
    let p = Program {
        sha256: seen.sha256.clone(),
        ..entry(name, &seen.path, &m, confirmed_ms)
    };
    let mut all = list(state);
    all.retain(|x| x.name != name);
    all.push(p.clone());
    write_list(state, &all)?;
    Ok(p)
}

/// `clio programs forget <name>`: Clio's copy removed, then the entry. A copy that cannot be
/// removed keeps its entry (a copy alone would close the system's program of that name anyway),
/// and the error says so. `false`: there was neither.
pub fn forget(state: &Path, name: &str) -> Result<bool, String> {
    if !crate::walls::client_program(name) {
        return Ok(false);
    }
    let _lock = lock(state)?;
    let copy = state.join(COPIES).join(name);
    let had_copy = match fs::remove_file(&copy) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            return Err(format!(
                "Clio's copy of {name} cannot be removed ({e}): it stays listed"
            ));
        }
    };
    let mut all = list(state);
    let n = all.len();
    all.retain(|x| x.name != name);
    if all.len() != n {
        write_list(state, &all)?;
    }
    Ok(had_copy || all.len() != n)
}

/// One writer of the list at a time (the person's `clio` and a chat may answer at once).
fn lock(state: &Path) -> Result<File, String> {
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(state.join("programs.lock"))
        .map_err(|e| format!("the list of programs cannot be locked: {e}"))?;
    rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|e| format!("the list of programs cannot be locked: {e}"))?;
    Ok(f)
}

/// The list written whole: a new file of ours, 0600, renamed over the old one (what `list` reads).
fn write_list(state: &Path, all: &[Program]) -> Result<(), String> {
    let text = serde_json::to_vec_pretty(all).map_err(|e| e.to_string())?;
    let tmp = state.join(format!(".{FILE}.{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(&tmp)
        .and_then(|mut f| {
            std::io::Write::write_all(&mut f, &text)?;
            f.sync_all()
        })
        .and_then(|()| fs::rename(&tmp, state.join(FILE)));
    written.map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("the list of programs cannot be written: {e}")
    })
}

/// Clio's copy of `p` is in place in `copies`: a regular file (not a link) of the size listed.
/// It sits in Clio's masked folder, read-only to every command, and only `confirm` writes it.
pub fn copy_in_place(copies: &Path, p: &Program) -> bool {
    fs::symlink_metadata(copies.join(&p.name)).is_ok_and(|m| m.is_file() && m.len() == p.size)
}

/// `path` as the box shows it: whole, plain text, at most `MAX_SHOWN` bytes. `None` for a path
/// with a control character, a terminal escape, a newline, a mark that hides or reorders text,
/// or bytes that are not text: such a program is never offered (what the person reads would not
/// be the path).
pub fn shown_path(path: &Path) -> Option<&str> {
    path.to_str().filter(|s| {
        s.len() <= MAX_SHOWN
            && !s
                .chars()
                .any(|c| c.is_control() || crate::sanitize::is_deceptive(c))
    })
}

/// The system's folders, as a credential client's line has them (`walls::SYSTEM_PATH`): what
/// every caller passes as `system` but a test, which gives folders of its own.
pub fn system() -> Vec<PathBuf> {
    crate::walls::SYSTEM_PATH
        .iter()
        .map(PathBuf::from)
        .collect()
}

/// Larger than any client (1 GiB): such a file is not hashed, nor offered.
pub const MAX_SIZE: u64 = 1 << 30;

fn resolve_in(name: &str, login_path: &str, run: &Runner, system: &[PathBuf]) -> Option<PathBuf> {
    follow(name, &first_hit(name, login_path)?, login_path, run, system)
}

/// What `name` means: a listed program unchanged, else a system one (`system`: the system's
/// folders, given), else the first hit on the login `PATH` (never a later one), unlisted. A listed
/// program that changed is asked about again only when the system has none of its name
/// (`known`): with one, the copy the person confirmed keeps running.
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
    let Some(sha256) = hash(&mut f, m.size()) else {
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

/// What `verdict_in` decides with no login `PATH`: a listed program, unchanged or with a system
/// one of its name (its copy keeps running: a file of the home is never offered in place of a
/// working client); else a system one. `None`: only the login `PATH` can tell (nothing listed
/// and no system program, or a listed one that changed with no system one: asked again).
pub(crate) fn known(name: &str, list: &[Program], system: &[PathBuf]) -> Option<Found> {
    let sys = system_program(name, system);
    if let Some(p) = list.iter().find(|p| p.name == name) {
        return (sys.is_some() || unchanged(p)).then(|| Found::Listed(p.clone()));
    }
    sys.map(Found::System)
}

/// What a program of the home that is not one native program is, in the fixed words the model
/// (`walls::TREE`), the person (`confirm`'s error, `clio doctor`) and the box's refusal all use.
pub const TREE_WORDS: &str =
    "a script, or a program that runs other files from the home, not one native program";

/// `path` is one native program Clio can copy and run alone (S-75): an ELF file, static or whose
/// loader (`PT_INTERP`) is the system's, that loads nothing from the home (`Elf`: each folder of
/// its library search path a system folder, each library named by a path a system file).
/// Anything else is a tree, never offered: a `#!` script whatever its interpreter (what it runs
/// are files the box never showed), a text file a shell would run as a script, a binary whose
/// loader or libraries are files of the home. Off Linux there is no host jail, so no host-mode
/// command runs, and nothing is offered.
pub fn single(path: &Path) -> bool {
    cfg!(target_os = "linux")
        && open(path).and_then(|f| elf(&f)).is_some_and(|e| {
            e.interp.as_deref().is_none_or(root_file)
                && e.search.iter().all(|d| root_folder(d))
                && e.loads
                    .iter()
                    .filter(|l| l.contains('/'))
                    .all(|l| root_file(Path::new(l)))
        })
}

/// What an ELF file names for the loader: its loader (`None`: static), the folders of its
/// `DT_RPATH` and `DT_RUNPATH` (an empty one is the current folder: kept, as `""`), and the
/// libraries it loads by name (`DT_NEEDED`, `DT_AUDIT`, `DT_DEPAUDIT`).
struct Elf {
    interp: Option<PathBuf>,
    search: Vec<String>,
    loads: Vec<String>,
}

/// An ELF file as the loader reads it, through its program headers; `None` for a file that is
/// not ELF or cannot be read whole as one (a string the loader would read that cannot be found
/// or ends nowhere included).
fn elf(f: &File) -> Option<Elf> {
    use std::os::unix::fs::FileExt;
    let mut h = [0u8; 64];
    let n = f.read_at(&mut h, 0).ok()?;
    if n < 52 || h[..4] != *b"\x7fELF" {
        return None;
    }
    let le = match h[5] {
        1 => true,
        2 => false,
        _ => return None,
    };
    let num = |b: &[u8], o: usize, w: usize| -> Option<u64> {
        let mut x = [0u8; 8];
        let bytes = b.get(o..o + w)?;
        if le {
            x[..w].copy_from_slice(bytes);
            Some(u64::from_le_bytes(x))
        } else {
            x[8 - w..].copy_from_slice(bytes);
            Some(u64::from_be_bytes(x))
        }
    };
    // (offset of the table, size of an entry, how many; whether 64-bit)
    let (phoff, phent, phnum, wide) = match h[4] {
        2 if n == 64 => (
            num(&h, 0x20, 8)?,
            num(&h, 0x36, 2)?,
            num(&h, 0x38, 2)?,
            true,
        ),
        1 => (
            num(&h, 0x1c, 4)?,
            num(&h, 0x2a, 2)?,
            num(&h, 0x2c, 2)?,
            false,
        ),
        _ => return None,
    };
    if phent < if wide { 56 } else { 32 } || phnum > 4096 {
        return None;
    }
    // A string at `at` in the file, up to its NUL (at most 4096 bytes).
    let string = |at: u64| -> Option<String> {
        let mut s = vec![0u8; 4096];
        let got = f.read_at(&mut s, at).ok()?;
        let end = s[..got].iter().position(|b| *b == 0)?;
        String::from_utf8(s[..end].to_vec()).ok()
    };
    let w = if wide { 8 } else { 4 };
    let mut ph = vec![0u8; usize::try_from(phent).ok()?];
    let (mut interp, mut dynamic, mut loads) = (None, None, Vec::new());
    for i in 0..phnum {
        f.read_exact_at(&mut ph, phoff.checked_add(i.checked_mul(phent)?)?)
            .ok()?;
        // (offset, address, size in the file)
        let (off, vaddr, size) = if wide {
            (num(&ph, 8, 8)?, num(&ph, 0x10, 8)?, num(&ph, 0x20, 8)?)
        } else {
            (num(&ph, 4, 4)?, num(&ph, 8, 4)?, num(&ph, 0x10, 4)?)
        };
        match num(&ph, 0, 4)? {
            // PT_LOAD
            1 => loads.push((off, vaddr, size)),
            // PT_DYNAMIC
            2 => dynamic = Some((off, vaddr, size)),
            // PT_INTERP
            3 if interp.is_none() => {
                if size == 0 || size > 4096 {
                    return None;
                }
                let mut s = vec![0u8; usize::try_from(size).ok()?];
                f.read_exact_at(&mut s, off).ok()?;
                let s = s.split(|b| *b == 0).next()?;
                interp = Some(PathBuf::from(std::str::from_utf8(s).ok()?));
            }
            _ => {}
        }
    }
    let mut e = Elf {
        interp,
        search: Vec::new(),
        loads: Vec::new(),
    };
    let Some((off, vaddr, size)) = dynamic else {
        return Some(e);
    };
    // The loader reads the table at its address: the place a `PT_LOAD` maps it to must be the one
    // read here, or the file says one thing to Clio and another to the loader.
    let place = |a: u64| {
        loads
            .iter()
            .find(|(_, v, n)| a >= *v && a - v < *n)
            .and_then(|(o, v, _)| o.checked_add(a - v))
    };
    if place(vaddr) != Some(off) {
        return None;
    }
    if size > 1 << 20 {
        return None;
    }
    let mut d = vec![0u8; usize::try_from(size).ok()?];
    f.read_exact_at(&mut d, off).ok()?;
    let (mut strtab, mut named) = (None, Vec::new());
    for entry in d.chunks_exact(2 * w) {
        let (tag, val) = (num(entry, 0, w)?, num(entry, w, w)?);
        match tag {
            0 => break,
            5 => strtab = Some(val),
            // DT_NEEDED, DT_RPATH, DT_RUNPATH, DT_DEPAUDIT, DT_AUDIT, DT_AUXILIARY, DT_FILTER
            1 | 15 | 29 | 0x6fff_fefb | 0x6fff_fefc | 0x7fff_fffd | 0x7fff_ffff => {
                named.push((tag, val));
            }
            _ => {}
        }
    }
    if named.is_empty() {
        return Some(e);
    }
    // The string table's place in the file, through the `PT_LOAD` that maps its address.
    let at = place(strtab?)?;
    for (tag, val) in named {
        let s = string(at.checked_add(val)?)?;
        if matches!(tag, 15 | 29) {
            e.search.extend(s.split(':').map(str::to_owned));
        } else {
            e.loads.push(s);
        }
    }
    Some(e)
}

/// `p` is root's: an absolute path whose every entry, as written and where it really is, belongs
/// to root in a folder this user cannot change (its real place returned). A loader or a library
/// of the home would run whatever a command left there.
fn root_path(p: &Path) -> Option<PathBuf> {
    use rustix::fs::{Access, access};
    let fixed = |q: &Path| {
        q.ancestors().filter(|a| a.parent().is_some()).all(|a| {
            fs::symlink_metadata(a).is_ok_and(|m| m.uid() == 0)
                && a.parent()
                    .is_some_and(|d| access(d, Access::WRITE_OK).is_err())
        })
    };
    (p.is_absolute() && fixed(p))
        .then(|| p.canonicalize().ok())
        .flatten()
        .filter(|r| fixed(r))
}

/// A file of root's (`root_path`).
fn root_file(p: &Path) -> bool {
    root_path(p).is_some_and(|r| r.is_file())
}

/// A folder of root's (`root_path`), written plainly: no `$ORIGIN`, `$LIB` or `$PLATFORM`
/// (Clio's copy runs from another folder than the one the box showed).
fn root_folder(d: &str) -> bool {
    !d.contains('$') && root_path(Path::new(d)).is_some_and(|r| r.is_dir())
}

/// The program named `name` a system `PATH` runs: the first entry of that name in the system
/// folders, in their order, and only when it is a system file (`system_file`). A file planted in
/// an earlier folder this user can write is what would run, so it makes none trusted. The one
/// rule for "a system program" (`walls::trusted` asks it too).
pub fn system_program(name: &str, system: &[PathBuf]) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return None;
    }
    let first = system
        .iter()
        .map(|d| d.join(name))
        .find(|p| fs::symlink_metadata(p).is_ok())?;
    system_file(&first, system).then_some(first)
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

#[cfg(test)]
thread_local! {
    /// How many files this thread hashed (the tests' way to see a hash skipped).
    pub(crate) static HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The SHA-256 of `f`, which its stat said is `size` bytes: read no further than one byte past
/// that, and `None` when the bytes read are not exactly `size` (a file that grows or shrinks
/// while it is read is not one to trust, and one a command keeps growing is never read on).
fn hash(f: &mut File, size: u64) -> Option<String> {
    #[cfg(test)]
    HASHES.with(|h| h.set(h.get() + 1));
    if size > MAX_SIZE {
        return None;
    }
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut read = 0u64;
    let mut f = f.take(size + 1);
    loop {
        match f.read(&mut buf).ok()? {
            0 => break,
            n => {
                read += n as u64;
                h.update(&buf[..n]);
            }
        }
    }
    (read == size).then(|| h.finalize().iter().map(|x| format!("{x:02x}")).collect())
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

    // S-75 (the branch review): a file is hashed only to the size its stat gave (at most
    // `MAX_SIZE`, 1 GiB): one that grew or shrank since is not trusted, and is not read on.
    #[test]
    fn a_file_is_hashed_only_as_far_as_its_size() {
        assert_eq!(MAX_SIZE, 1 << 30);
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("gh");
        fs::write(&f, b"0123456789").unwrap();
        let at = |size| hash(&mut File::open(&f).unwrap(), size);
        assert!(at(10).is_some());
        assert_eq!(at(10), at(10));
        assert_eq!(at(5), None, "it grew past what was seen");
        assert_eq!(at(20), None, "it shrank");
        assert_eq!(at(MAX_SIZE + 1), None, "larger than any client");
    }

    // S-75 (the branch review): the system's verdict is about the file the line's `PATH` runs:
    // the first of that name in the system's folders, in their order. A file planted in an
    // earlier folder this user can write (a `/usr/local/bin` of theirs) is what would run, so the
    // system's `gh` after it is not trusted; and a file of an earlier sealed folder wins.
    #[test]
    fn the_system_verdict_follows_the_lines_own_path() {
        let t = tempfile::tempdir().unwrap();
        let open = t.path().join("local-bin");
        exe(&open.join("gh"), "echo planted gh");
        let sys = Sealed::new(&t.path().join("usr-bin"), &[("gh", "echo system gh")]);
        let both = [open.clone(), sys.0.clone()];
        assert_eq!(
            system_program("gh", &both),
            None,
            "the planted one runs first"
        );
        assert_eq!(system_program("gh", &sys.system()), Some(sys.0.join("gh")));
        // Nothing of that name earlier: the sealed one.
        assert_eq!(
            system_program("git", &[open.clone(), sys.0.clone()]),
            None,
            "no git anywhere"
        );
        let early = Sealed::new(&t.path().join("early"), &[("gh", "echo early gh")]);
        assert_eq!(
            system_program("gh", &[early.0.clone(), open, sys.0.clone()]),
            Some(early.0.join("gh"))
        );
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
    // that changed is not asked about either: its copy keeps running (the review of A2, m2).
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
        assert_eq!(
            verdict_in(
                "gh",
                &path,
                &run,
                std::slice::from_ref(&p),
                0,
                &sys.system()
            ),
            Found::Listed(p)
        );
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

    /// A FIFO at `path`, with the system's `mkfifo` (rustix has no `mkfifoat` on macOS).
    fn fifo(path: &Path) {
        let made = std::process::Command::new("mkfifo").arg(path).status();
        assert!(made.unwrap().success(), "mkfifo {}", path.display());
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
        fifo(&bin.join("gh"));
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
    fn a_list_not_ours_alone_confirms_nothing() {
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
        fifo(&t.path().join("fifo"));
        let fifo = t.path().join("fifo");
        assert_eq!(soon(move || super::pin("gh", &fifo, 7)), None);
        let big = t.path().join("big");
        fs::File::create(&big).unwrap().set_len(64 << 30).unwrap();
        assert_eq!(soon(move || super::pin("gh", &big, 7)), None);
    }

    /// An ELF file (64-bit, little-endian) whose loader is `interp` (`None`: static), with
    /// `tail` after it: the shape `single` reads, with no code to run.
    pub(crate) fn elf(interp: Option<&str>, tail: &[u8]) -> Vec<u8> {
        let mut h = vec![0u8; 64];
        h[..4].copy_from_slice(b"\x7fELF");
        h[4] = 2; // 64-bit
        h[5] = 1; // little-endian
        h[6] = 1;
        let phnum: u16 = u16::from(interp.is_some());
        h[0x20..0x28].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
        h[0x36..0x38].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
        h[0x38..0x3a].copy_from_slice(&phnum.to_le_bytes());
        if let Some(i) = interp {
            let mut ph = vec![0u8; 56];
            ph[..4].copy_from_slice(&3u32.to_le_bytes()); // PT_INTERP
            let off = 64u64 + 56;
            let size = i.len() as u64 + 1;
            ph[8..16].copy_from_slice(&off.to_le_bytes());
            ph[0x20..0x28].copy_from_slice(&size.to_le_bytes());
            h.extend(ph);
            h.extend(i.as_bytes());
            h.push(0);
        }
        h.extend(tail);
        h
    }

    /// An ELF file (64-bit, little-endian) with the system's loader and a dynamic section that
    /// holds `dynamic` (a tag and its string), its string table reached through a `PT_LOAD` as
    /// the loader reaches it (`unmapped`: the string table lies outside every `PT_LOAD`).
    pub(crate) fn elf_dyn(dynamic: &[(u64, &str)], unmapped: bool) -> Vec<u8> {
        const INTERP: &[u8] = b"/bin/sh\0";
        let phs = 64u64 + 3 * 56;
        let mut strtab = vec![0u8];
        let mut entries: Vec<(u64, u64)> = dynamic
            .iter()
            .map(|(tag, s)| {
                let at = strtab.len() as u64;
                strtab.extend(s.as_bytes());
                strtab.push(0);
                (*tag, at)
            })
            .collect();
        let interp_at = phs;
        let str_at = interp_at + INTERP.len() as u64;
        let dyn_at = str_at + strtab.len() as u64;
        // The string table's address: mapped 0x1000 above its place in the file.
        entries.push((5, str_at + 0x1000)); // DT_STRTAB
        entries.push((0, 0)); // DT_NULL
        let dyn_size = entries.len() as u64 * 16;
        let ph = |kind: u32, off: u64, vaddr: u64, size: u64| {
            let mut ph = vec![0u8; 56];
            ph[..4].copy_from_slice(&kind.to_le_bytes());
            ph[8..16].copy_from_slice(&off.to_le_bytes());
            ph[0x10..0x18].copy_from_slice(&vaddr.to_le_bytes());
            ph[0x20..0x28].copy_from_slice(&size.to_le_bytes());
            ph
        };
        let mut h = vec![0u8; 64];
        h[..4].copy_from_slice(b"\x7fELF");
        h[4] = 2;
        h[5] = 1;
        h[6] = 1;
        h[0x20..0x28].copy_from_slice(&64u64.to_le_bytes());
        h[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        h[0x38..0x3a].copy_from_slice(&3u16.to_le_bytes());
        h.extend(ph(3, interp_at, interp_at, INTERP.len() as u64)); // PT_INTERP
        if unmapped {
            h.extend(ph(1, dyn_at, dyn_at + 0x1000, dyn_size)); // PT_LOAD: the table alone
        } else {
            h.extend(ph(1, 0, 0x1000, dyn_at + dyn_size)); // PT_LOAD: the whole file
        }
        h.extend(ph(2, dyn_at, dyn_at + 0x1000, dyn_size)); // PT_DYNAMIC
        h.extend(INTERP);
        h.extend(&strtab);
        for (tag, val) in entries {
            h.extend(tag.to_le_bytes());
            h.extend(val.to_le_bytes());
        }
        h
    }

    // S-75 (A3's round): a native program whose library search path or libraries point into the
    // home loads files the box never showed: a tree, never offered. Each `DT_RPATH`/`DT_RUNPATH`
    // entry must be a system folder (not `$ORIGIN`: the copy runs from elsewhere, so it would not
    // resolve to what was verified; not relative, not empty, which is the current folder), and a
    // library or audit library named by a path a system file. A real program as the linker
    // writes it (this test's own binary) passes.
    #[test]
    fn a_native_program_that_loads_from_the_home_is_not_one_file() {
        if !cfg!(target_os = "linux") {
            eprintln!(
                "SKIPPED (a program of the home is listed only on Linux; nothing was tested)"
            );
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        fs::create_dir_all(home.join("lib")).unwrap();
        fs::write(home.join("lib/libx.so"), b"x").unwrap();
        let file = |n: &str, body: &[u8]| {
            let p = home.join(n);
            fs::write(&p, body).unwrap();
            p
        };
        let me = std::env::current_exe().unwrap();
        assert!(single(&me), "a program as the linker writes it");
        let (rpath, runpath, needed, audit) = (15, 29, 1, 0x6fff_fefc);
        assert!(single(&file(
            "plain",
            &elf_dyn(&[(needed, "libc.so.6")], false)
        )));
        assert!(single(&file(
            "sys",
            &elf_dyn(&[(runpath, "/usr/lib")], false)
        )));
        assert!(single(&file(
            "sysrp",
            &elf_dyn(&[(rpath, "/usr/lib:/lib")], false)
        )));
        let lib = home.join("lib").display().to_string();
        let libx = home.join("lib/libx.so").display().to_string();
        let both = format!("/usr/lib:{lib}");
        for (n, tag, s) in [
            ("home-runpath", runpath, lib.as_str()),
            ("home-rpath", rpath, lib.as_str()),
            ("one-of-two", runpath, both.as_str()),
            ("origin", runpath, "$ORIGIN/../lib"),
            ("origin-braces", rpath, "${ORIGIN}"),
            ("relative", runpath, "lib"),
            ("empty", runpath, "/usr/lib:"),
            ("lib-token", runpath, "/usr/$LIB"),
            ("missing", runpath, "/nonexistent-folder-of-clio"),
            ("needed-home", needed, libx.as_str()),
            ("needed-relative", needed, "./libx.so"),
            ("audit-home", audit, libx.as_str()),
            ("filter-home", 0x7fff_ffff, libx.as_str()),
            ("auxiliary-home", 0x7fff_fffd, libx.as_str()),
        ] {
            assert!(!single(&file(n, &elf_dyn(&[(tag, s)], false))), "{n}: {s}");
        }
        // A string table the loader could not reach: not read, so not trusted.
        assert!(!single(&file(
            "unmapped",
            &elf_dyn(&[(needed, "libc.so.6")], true)
        )));
        // A dynamic section whose address the loader reads is not where its file offset says (a
        // clean table for Clio, another for the loader): the bytes patched, refused.
        let mut lying = elf_dyn(&[(needed, "libc.so.6")], false);
        assert!(single(&file("honest", &lying)));
        let vaddr = 64 + 2 * 56 + 0x10;
        let v = u64::from_le_bytes(lying[vaddr..vaddr + 8].try_into().unwrap()) + 16;
        lying[vaddr..vaddr + 8].copy_from_slice(&v.to_le_bytes());
        assert!(
            !single(&file("lying", &lying)),
            "offset and address disagree"
        );
        // A `PT_LOAD` whose file offset is near the top: its place for the dynamic section
        // overflows. Not offered, and no panic.
        let mut wraps = elf_dyn(&[(needed, "libc.so.6")], false);
        let load_off = 64 + 56 + 8;
        wraps[load_off..load_off + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(!single(&file("wraps", &wraps)), "an offset that overflows");
    }

    // S-75, S-76 (the review of A3, C1): only a native program Clio can copy and run alone is
    // offered: an ELF file, static or with the system's loader. A `#!` script is a tree, whatever
    // its interpreter (what it runs are files the box never showed), and so is a text file a shell
    // would run as a script, and a binary whose loader is a file of the home.
    #[test]
    fn only_a_native_program_with_the_systems_loader_is_one_file() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let file = |n: &str, body: &[u8]| {
            let p = home.join(n);
            fs::write(&p, body).unwrap();
            p
        };
        if !cfg!(target_os = "linux") {
            // Off Linux nothing of the home is offered, whatever the file is.
            assert!(!single(&file("static", &elf(None, b"code"))));
            return;
        }
        assert!(single(&file("static", &elf(None, b"code"))), "static");
        assert!(
            single(&file("dyn", &elf(Some("/bin/sh"), b"code"))),
            "the system's loader"
        );
        exe(&home.join("ld.so"), "echo loader");
        let home_ld = home.join("ld.so").display().to_string();
        assert!(
            !single(&file("homeld", &elf(Some(&home_ld), b""))),
            "a loader of the home"
        );
        assert!(
            !single(&file("relld", &elf(Some("ld.so"), b""))),
            "a relative loader"
        );
        // A link of the home to the system's loader: a command could point it elsewhere.
        std::os::unix::fs::symlink("/bin/sh", home.join("ld-link")).unwrap();
        let link = home.join("ld-link").display().to_string();
        assert!(
            !single(&file("linkld", &elf(Some(&link), b""))),
            "a link of the home"
        );
        // A loader in a folder this user cannot change, but theirs: not the system's either.
        let sealed = Sealed::new(&t.path().join("sealed"), &[("ld.so", "echo loader")]);
        let theirs = sealed.0.join("ld.so").display().to_string();
        assert!(
            !single(&file("theirs", &elf(Some(&theirs), b""))),
            "not root's"
        );
        assert!(
            !single(&file("sh", b"#!/bin/sh\necho hi\n")),
            "a script of the system's sh"
        );
        assert!(!single(&file("env", b"#!/usr/bin/env python3\nprint(1)\n")));
        assert!(
            !single(&file("text", b"echo no shebang\n")),
            "a shell runs it"
        );
        assert!(!single(&file("short", b"\x7fEL")), "cut short");
        assert!(!single(&home.join("missing")));
        // A program header table past the end of the file: not one to trust.
        let mut cut = elf(Some("/bin/sh"), b"");
        cut.truncate(70);
        assert!(!single(&file("cut", &cut)));
    }

    /// What the box shows for `path` as `name`, read now, as `verdict` does.
    fn seen(name: &str, path: &Path) -> Seen {
        let real = path.canonicalize().unwrap();
        let m = fs::metadata(&real).unwrap();
        Seen {
            name: name.into(),
            path: real.clone(),
            size: m.size(),
            sha256: hex(&fs::read(&real).unwrap()),
            ctime: ctime(&m),
            during_conversation: false,
        }
    }

    // S-75: the person's yes copies the very bytes the box showed into Clio's folder (its own
    // file, never a link to the person's), lists it with that hash, and leaves nothing else; a
    // file whose bytes are not the ones shown, a tree, or a name that is not a client's is
    // neither copied nor listed.
    #[test]
    fn the_yes_copies_the_bytes_shown_and_nothing_else() {
        if !cfg!(target_os = "linux") {
            eprintln!(
                "SKIPPED (a program of the home is listed only on Linux; nothing was tested)"
            );
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let sys = Sealed::new(&t.path().join("sys"), &[("sh", "echo sh")]);
        let state = t.path().join("state");
        let gh = t.path().join("home/.local/bin/gh");
        fs::create_dir_all(gh.parent().unwrap()).unwrap();
        fs::write(&gh, elf(Some("/bin/sh"), b"home gh")).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        let shown = seen("gh", &gh);
        // What a yes cut short left behind goes with the next one.
        fs::create_dir_all(state.join(COPIES)).unwrap();
        fs::write(state.join(COPIES).join(".gh.1.2"), "half").unwrap();
        let p = confirm(&state, &shown, 9).unwrap();
        let copy = state.join(COPIES).join("gh");
        let (cm, gm) = (
            fs::symlink_metadata(&copy).unwrap(),
            fs::metadata(&gh).unwrap(),
        );
        assert!(cm.is_file() && cm.ino() != gm.ino(), "its own file");
        assert_eq!(hex(&fs::read(&copy).unwrap()), shown.sha256);
        assert_eq!(
            (p.sha256.as_str(), p.confirmed_ms),
            (shown.sha256.as_str(), 9)
        );
        assert_eq!((p.ino, p.size), (gm.ino(), gm.size()));
        assert_eq!(list(&state), vec![p.clone()]);
        let names = |d: &Path| -> Vec<_> {
            let mut v: Vec<_> = fs::read_dir(d)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            v.sort();
            v
        };
        assert_eq!(names(&state.join(COPIES)), ["gh"]);

        // Other bytes than the ones shown (a swap after the box): nothing changes.
        let other = Seen {
            sha256: "0".repeat(64),
            ..shown.clone()
        };
        let err = confirm(&state, &other, 10).unwrap_err();
        assert!(err.contains("changed"), "{err}");
        assert_eq!(list(&state), vec![p.clone()]);
        assert_eq!(hex(&fs::read(&copy).unwrap()), shown.sha256);
        assert_eq!(names(&state.join(COPIES)), ["gh"], "no half copy left");

        // A script, even of the system's sh: a tree, never confirmed as one file.
        let tree = t.path().join("home/claude");
        fs::write(&tree, format!("#!{}/sh\necho claude\n", sys.0.display())).unwrap();
        let err = confirm(&state, &seen("claude", &tree), 11).unwrap_err();
        assert!(err.contains(TREE_WORDS), "{err}");
        // A name that is not a client's, or that is not one file name.
        for bad in ["../gh", "gh/x", "", "mytool"] {
            let s = Seen {
                name: bad.into(),
                ..shown.clone()
            };
            assert!(confirm(&state, &s, 12).is_err(), "{bad}");
        }
        assert_eq!(list(&state), vec![p]);
        assert_eq!(names(&state.join(COPIES)), ["gh"]);
    }

    // S-75 (the review of A2, m2): a listed program whose file in the home changed keeps its
    // copy where the system has a program of that name (nothing is asked: a planted file is never
    // offered in place of a working client); with none, it is asked about again.
    #[test]
    fn a_listed_program_whose_file_changed_is_asked_about_only_with_no_system_one() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("home/bin");
        exe(&bin.join("gh"), "echo home gh");
        let p = pin("gh", &bin.join("gh"));
        let with = Sealed::new(&t.path().join("sys"), &[("gh", "echo system gh")]);
        fs::write(bin.join("gh"), "#!/bin/sh\necho planted, and longer\n").unwrap();
        let list = std::slice::from_ref(&p);
        assert_eq!(
            known("gh", list, &with.system()),
            Some(Found::Listed(p.clone()))
        );
        assert_eq!(known("gh", list, &[]), None);
        let s = unlisted(verdict_in(
            "gh",
            &lp(&[&bin]),
            &local(t.path()),
            list,
            0,
            &[],
        ));
        assert_eq!(s.path, p.path);
    }

    // S-75 (design §1.3, the review of A2, M7): a stat tuple that moved over the same bytes (a
    // `chmod`, a restore) is hashed once, then known by its new tuple; other bytes are known to
    // differ the same way. Nothing is written: the list is the person's `clio`'s alone.
    #[test]
    fn the_same_hash_is_hashed_once_for_a_new_tuple() {
        let t = tempfile::tempdir().unwrap();
        let gh = t.path().join("gh");
        exe(&gh, "echo home gh");
        let p = pin("gh", &gh);
        let file = t.path().join(FILE);
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        let before = HASHES.with(|h| h.get());
        assert!(unchanged(&p));
        assert_eq!(HASHES.with(|h| h.get()), before + 1, "hashed once");
        assert!(unchanged(&p));
        assert_eq!(HASHES.with(|h| h.get()), before + 1, "not hashed again");
        fs::write(&gh, "#!/bin/sh\necho evil gh\n").unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(fs::metadata(&gh).unwrap().len(), p.size, "the same size");
        assert!(!unchanged(&p));
        let n = HASHES.with(|h| h.get());
        assert!(!unchanged(&p));
        assert_eq!(HASHES.with(|h| h.get()), n, "other bytes, not hashed again");
        assert!(!file.exists(), "nothing written");
    }

    // S-75: what the box shows of a path is the path whole: one with a control character, a
    // terminal escape, a newline, a mark that reorders text, bytes that are not text, or longer
    // than a line can show is never shown (nor offered).
    #[test]
    fn a_path_is_shown_only_whole_and_plain() {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            shown_path(Path::new("/home/u/.local/bin/gh")),
            Some("/home/u/.local/bin/gh")
        );
        for bad in [
            "/home/u/bin\u{1b}[2J/gh",
            "/home/u/bin\n/gh",
            "/home/u/bin\r/gh",
            "/home/u/\u{202e}nib/gh",
            "/home/u/bin\u{200b}/gh",
        ] {
            assert_eq!(shown_path(Path::new(bad)), None, "{bad:?}");
        }
        let long = format!("/home/u/{}/gh", "a".repeat(600));
        assert_eq!(shown_path(Path::new(&long)), None);
        let raw = std::ffi::OsStr::from_bytes(b"/home/u/\xff/gh");
        assert_eq!(shown_path(Path::new(raw)), None);
    }
}
