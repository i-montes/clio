//! A Seatbelt profile (what macOS's `sandbox-exec -f` reads), built from what a jail lets its
//! process see. It is only text, so it is built and tested on every system; macOS runs it.
//!
//! Seatbelt's rules: `(deny default)`, and the last rule that matches wins. A rule only matches the
//! canonical path (one written with `/tmp/x` does not cover `/private/tmp/x`), so every path goes
//! through `canonicalize` first. The text is laid out so a call order cannot weaken it: what is
//! allowed comes first, then the walls, then the read-only windows inside them, then the walls
//! inside a window again, then the walls' ancestors, which stay where they are.
// shortcut: sockets and the loopback have no caller until services and Pi use them (fase 1).
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// What every jailed process needs to start (fase 1's test on the runner, A1). Not `/dev/tty`:
/// the jail shares Clio's terminal (no session of its own), and could type into it. The developer dir
/// and the jail's `TMPDIR` are the caller's (`read`, `read_write`): they are computed outside.
const BASE: &str = r#"(version 1)
(deny default)
(allow process-fork)
(allow process-exec)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow sysctl-read)
(allow file-read-metadata)
(allow file-read* (literal "/") (subpath "/usr") (subpath "/bin") (subpath "/sbin")
  (subpath "/System") (subpath "/private/etc") (subpath "/private/var/select")
  (literal "/private/var/db/xcode_select_link") (subpath "/private/var/db/dyld")
  (subpath "/private/var/db/timezone") (subpath "/Library/Preferences/Logging")
  (literal "/dev/null") (literal "/dev/zero") (literal "/dev/random") (literal "/dev/urandom")
  (literal "/dev/dtracehelper"))
(allow file-write-data (literal "/dev/null") (literal "/dev/dtracehelper"))
(allow file-ioctl (literal "/dev/null") (literal "/dev/dtracehelper"))
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(deny network*)
"#;

/// A strict profile's metadata besides what it opens: the links at the root and the folders of
/// the base's own paths.
const STRICT_METADATA: &str = r#"(allow file-read-metadata (literal "/private") (literal "/private/var")
  (literal "/private/var/db") (literal "/var") (literal "/tmp") (literal "/etc") (literal "/dev")
  (literal "/Library") (literal "/Library/Preferences"))
"#;

/// What every process needs to start from under `/private/var` (`/bin/sh` finds its shell in
/// `select`), opened again last: a mask of `/var` (a service's, a scoped job's) hides the rest of
/// it, never these system files (k11, on the runner).
const SYSTEM_VAR: &str = r#"(allow file-read* file-read-metadata (subpath "/private/var/select")
  (literal "/private/var/db/xcode_select_link") (subpath "/private/var/db/dyld")
  (subpath "/private/var/db/timezone"))
(allow file-read-metadata (literal "/private") (literal "/private/var") (literal "/private/var/db"))
"#;

/// The Keychain's service (`security find-generic-password` asks it, J): never reachable.
const KEYCHAIN: &str = "(deny mach-lookup (global-name \"com.apple.SecurityServer\"))\n";

/// The mach services the network needs (name resolution, certificates, the system's proxy
/// settings). Never the Keychain, LaunchServices, Apple Events or `launchd`.
const NETWORK_SERVICES: [&str; 5] = [
    "com.apple.dnssd.service",
    "com.apple.trustd",
    "com.apple.trustd.agent",
    "com.apple.TrustEvaluationAgent",
    "com.apple.SystemConfiguration.configd",
];

enum Rule {
    Read(PathBuf),
    ReadWrite(PathBuf),
    /// Denied to read and write where it stands among the rules: what comes later may reopen
    /// part of it.
    Deny(PathBuf),
    /// Its unix sockets reachable, whatever the network.
    Sockets(PathBuf),
    /// The run's own folder: read-write, inside a wall too.
    Own(PathBuf),
    /// Only there: the folder and the way to it exist, nothing in it can be seen.
    There(PathBuf),
    Text(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Not read, not written, not even seen.
    Hide,
    /// Read, never written.
    ReadOnly,
    /// Only kept where it is: it and the folders above it are not renamed or removed.
    Hold,
}

struct Wall {
    /// Canonical.
    at: PathBuf,
    /// Each entry the path as given walks through (a link too), named without following it.
    entries: Vec<PathBuf>,
    kind: Kind,
}

#[derive(Default)]
pub struct Profile {
    rules: Vec<Rule>,
    walls: Vec<Wall>,
    /// No file's metadata but what is opened and the folders on the way to it.
    strict: bool,
}

impl Profile {
    /// `(version 1)(deny default)` and what every jailed process needs to start.
    pub fn base() -> Self {
        Self::default()
    }

    /// As `base`, but a file's metadata only where something is opened and on the way to it: a
    /// file nothing opens does not even exist from inside (`test -e` is false), as under bwrap.
    /// Node, `cd` and `getcwd` still work (k10, on the runner).
    pub fn strict() -> Self {
        Self {
            strict: true,
            ..Self::default()
        }
    }

    /// Read-only. Inside a wall it is a window: it is allowed after the wall's `deny`, and a wall
    /// inside the window is denied again after it.
    pub fn read(&mut self, path: &Path) -> Result<&mut Self, String> {
        self.rules.push(Rule::Read(canonical(path)?));
        Ok(self)
    }

    /// The folder exists, and so does the way to it, and a process may stand there (its working
    /// folder): it can open it and list its names, as `getcwd` and Claude Code need, but nothing
    /// in it is seen or read (not even a name's metadata).
    pub fn there(&mut self, path: &Path) -> Result<&mut Self, String> {
        self.rules.push(Rule::There(canonical(path)?));
        Ok(self)
    }

    /// Denied to read and write here, among the rules in their order: a later `read` or
    /// `read_write` inside it reopens that part (unlike a wall, which comes after them all).
    pub fn deny(&mut self, path: &Path) -> Result<&mut Self, String> {
        self.rules.push(Rule::Deny(canonical(path)?));
        Ok(self)
    }

    pub fn read_write(&mut self, path: &Path) -> Result<&mut Self, String> {
        let p = canonical(path)?;
        if let Some(w) = self
            .walls
            .iter()
            .find(|w| w.kind != Kind::Hold && p.starts_with(&w.at))
        {
            return Err(format!(
                "{} is inside the wall {}",
                p.display(),
                w.at.display()
            ));
        }
        self.rules.push(Rule::ReadWrite(p));
        Ok(self)
    }

    /// Denied to read and write (its metadata too: from inside it does not exist), and every
    /// folder above it that sits inside something writable stays where it is: those of its
    /// canonical path and those of the path as given, a link on the way included.
    pub fn wall(&mut self, path: &Path) -> Result<&mut Self, String> {
        self.add_wall(path, Kind::Hide)
    }

    /// Readable but never written, removed or renamed (inside something writable), with the
    /// folders above it kept in place as a wall's.
    pub fn read_only(&mut self, path: &Path) -> Result<&mut Self, String> {
        self.add_wall(path, Kind::ReadOnly)
    }

    /// Kept where it is, as are the folders above it inside something writable: none can be
    /// renamed or removed. What is in it stays as writable as it was.
    pub fn hold(&mut self, path: &Path) -> Result<&mut Self, String> {
        self.add_wall(path, Kind::Hold)
    }

    fn add_wall(&mut self, path: &Path, kind: Kind) -> Result<&mut Self, String> {
        let at = canonical(path)?;
        let mut entries = Vec::new();
        let mut given = PathBuf::new();
        for c in path.components() {
            given.push(c);
            if let (Component::Normal(name), Some(parent)) = (c, given.parent()) {
                entries.push(canonical(parent)?.join(name));
            }
        }
        let wall = Wall { at, entries, kind };
        for r in &self.rules {
            if let Rule::ReadWrite(p) = r
                && p.starts_with(&wall.at)
                && kind != Kind::Hold
            {
                return Err(format!("{} is writable inside the wall", p.display()));
            }
        }
        self.walls.push(wall);
        Ok(self)
    }

    /// The run's own folder (made new for it, named at random, known to it alone): read and
    /// written even inside a wall, which a `read_write` never is.
    pub fn own(&mut self, path: &Path) -> Result<&mut Self, String> {
        self.rules.push(Rule::Own(canonical(path)?));
        Ok(self)
    }

    /// Connecting to the unix sockets under `path`, with or without the network; a wall or a
    /// `deny` after it closes them again.
    pub fn sockets_in(&mut self, path: &Path) -> Result<&mut Self, String> {
        self.rules.push(Rule::Sockets(canonical(path)?));
        Ok(self)
    }

    /// Connecting to the unix socket at `path` (it may not exist yet).
    pub fn unix_socket(&mut self, path: &Path) -> Result<&mut Self, String> {
        let s = literal(&canonical(path)?)?;
        self.rules.push(Rule::Text(format!(
            "(allow network-outbound (remote unix-socket (path-literal {s})))"
        )));
        Ok(self)
    }

    /// Listening on, and connecting to, one port of the loopback.
    pub fn loopback_port(&mut self, port: u16) -> &mut Self {
        self.rules.push(Rule::Text(format!(
            "(allow network-bind network-inbound (local ip \"localhost:{port}\"))\n\
             (allow network-outbound (remote ip \"localhost:{port}\"))"
        )));
        self
    }

    /// A rule written in the code, never one built from a path: those go through the methods
    /// that make them canonical and escape them.
    pub fn fixed(&mut self, rule: &'static str) -> &mut Self {
        self.rules.push(Rule::Text(rule.into()));
        self
    }

    /// Connecting to any unix socket it can reach by name (a round's commands read through them).
    pub fn unix_sockets(&mut self) -> &mut Self {
        self.rules.push(Rule::Text(
            "(allow network-outbound (remote unix-socket))".into(),
        ));
        self
    }

    /// No new session and no new group (`setsid`, `setpgid`): a daemon cannot leave the jail's
    /// group that way. `posix_spawn` with its flags still can (`sealed_group` denies it too).
    pub fn no_new_session(&mut self) -> &mut Self {
        self.rules.push(Rule::Text(
            "(deny syscall-unix (syscall-number SYS_setsid SYS_setpgid))".into(),
        ));
        self
    }

    /// Nothing of the jail leaves its process group: `setsid` and `setpgid` are denied, and so is
    /// `posix_spawn` (its flags start a session or a group without either). One group kill then
    /// ends the whole jail at once, even a chain that keeps forking. What `posix_spawn` runs
    /// (`os.system`, programs in Rust or Node) fails inside; `fork` and `exec` do not.
    pub fn sealed_group(&mut self) -> &mut Self {
        self.rules.push(Rule::Text(
            "(deny syscall-unix (syscall-number SYS_setsid SYS_setpgid SYS_posix_spawn))".into(),
        ));
        self
    }

    /// The whole network, with the mach services it needs and no others.
    pub fn network(&mut self) -> &mut Self {
        let services: String = NETWORK_SERVICES
            .iter()
            .map(|s| format!(" (global-name \"{s}\")"))
            .collect();
        self.rules.push(Rule::Text(format!(
            "(allow network*)\n(allow system-socket)\n(allow mach-lookup{services})"
        )));
        self
    }

    pub fn text(&self) -> String {
        let hiding = || self.walls.iter().filter(|w| w.kind == Kind::Hide);
        let inside_wall = |p: &Path| hiding().any(|w| p.starts_with(&w.at));
        let mut out = if self.strict {
            BASE.replace("(allow file-read-metadata)\n", STRICT_METADATA)
        } else {
            String::from(BASE)
        };
        // What opens inside a wall (`true`: written too), after the walls.
        let mut windows: Vec<(&PathBuf, bool)> = Vec::new();
        // The sockets that open inside a wall, last.
        let mut after = String::new();
        for r in &self.rules {
            match r {
                Rule::Read(p) if inside_wall(p) => windows.push((p, false)),
                Rule::Read(p) => out += &readable(p),
                Rule::ReadWrite(p) => out += &writable(p),
                Rule::Own(p) if inside_wall(p) => windows.push((p, true)),
                Rule::Own(p) => out += &writable(p),
                Rule::Deny(p) => out += &hidden(p),
                Rule::There(p) => {
                    out += &format!(
                        "(allow file-read-metadata file-read-data (literal {}))\n",
                        lit(p)
                    );
                    out += &on_the_way(p);
                }
                Rule::Sockets(p) => {
                    let rule = format!(
                        "(allow network-outbound (remote unix-socket (subpath {})))\n",
                        lit(p)
                    );
                    if inside_wall(p) {
                        after += &rule;
                    } else {
                        out += &rule;
                    }
                }
                Rule::Text(t) => out += &format!("{t}\n"),
            }
        }
        let deny = |w: &Wall| match w.kind {
            Kind::Hide => hidden(&w.at),
            Kind::ReadOnly => format!("(deny file-write* (subpath {}))\n", lit(&w.at)),
            Kind::Hold => String::new(),
        };
        for w in &self.walls {
            out += &deny(w);
        }
        // Outermost first. A window reopens what is under it: a wall there (or the wall it is) is
        // denied again right after it, and a window deeper inside that wall opens after that.
        windows.sort_by_key(|(p, _)| p.components().count());
        for (p, own) in &windows {
            out += &if *own { writable(p) } else { readable(p) };
            for w in hiding().filter(|w| w.at.starts_with(p)) {
                out += &deny(w);
            }
        }
        out += &after;
        out += SYSTEM_VAR;
        // Renaming a folder above a wall would move the wall out from under its rule.
        let writable: Vec<&PathBuf> = self
            .rules
            .iter()
            .filter_map(|r| match r {
                Rule::ReadWrite(p) => Some(p),
                _ => None,
            })
            .collect();
        let ancestors: BTreeSet<&Path> = self
            .walls
            .iter()
            .flat_map(|w| {
                let at = w.at.as_path();
                let given = w.entries.iter().map(PathBuf::as_path);
                // A hold keeps itself too; a wall is denied whole already.
                at.ancestors()
                    .skip(usize::from(w.kind != Kind::Hold))
                    .chain(given.filter(move |e| *e != at))
            })
            .filter(|a| writable.iter().any(|p| a.starts_with(p)))
            .collect();
        for a in ancestors {
            out += &format!(
                "(deny file-write-unlink file-write-create file-write-flags file-write-mode \
                 file-write-owner (literal {}))\n",
                lit(a)
            );
        }
        // The Keychain answers through this service, not its files (J, on the runner): denied last,
        // so no rule before it opens it, whatever a caller adds.
        out += KEYCHAIN;
        out
    }
}

/// Read. `file-read-metadata` by name too, as a wall denies it: whatever Seatbelt makes of a rule
/// that names an operation against one that names it by `*`, the later rule wins.
fn readable(p: &Path) -> String {
    let l = lit(p);
    format!(
        "(allow file-read* (subpath {l}))\n(allow file-read-metadata (subpath {l}))\n{}",
        on_the_way(p)
    )
}

/// Read and written, as `readable`.
fn writable(p: &Path) -> String {
    let l = lit(p);
    format!(
        "(allow file-read* file-write* (subpath {l}))\n(allow file-read-metadata (subpath {l}))\n{}",
        on_the_way(p)
    )
}

/// The folders above `p`, their own metadata only (not what is in them): without it no path
/// through them resolves, once a `deny` above took it (k10, on the runner).
fn on_the_way(p: &Path) -> String {
    let up: String = p
        .ancestors()
        .skip(1)
        .map(|a| format!(" (literal {})", lit(a)))
        .collect();
    format!("(allow file-read-metadata{up})\n")
}

/// Not read, not written, not even seen, and no socket under it reached (a connection is not a
/// file access: `network*` would allow it). `file-read-metadata` is denied by name: the base's
/// `(allow file-read-metadata)` beats a later `file-read*` (k9, on the runner).
fn hidden(p: &Path) -> String {
    let p = lit(p);
    format!(
        "(deny file-read* file-write* (subpath {p}))\n\
         (deny file-read-metadata (subpath {p}))\n\
         (deny network-outbound (remote unix-socket (subpath {p})))\n"
    )
}

/// The path as the kernel names it. One that does not exist yet keeps its missing tail after its
/// deepest existing folder, canonical: a rule on it still holds once it is made.
pub(crate) fn canonical(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(format!("not an absolute path: {}", path.display()));
    }
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(format!("a path with ..: {}", path.display()));
    }
    let mut missing = Vec::new();
    let mut at = path;
    loop {
        match std::fs::canonicalize(at) {
            Ok(mut p) => {
                p.extend(missing.iter().rev());
                literal(&p)?;
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let (Some(name), Some(parent)) = (at.file_name(), at.parent()) else {
                    return Err(format!("{}: {e}", path.display()));
                };
                missing.push(name);
                at = parent;
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
}

/// A path as an SBPL string: `\` and `"` escaped; a line break, a NUL or text that is not UTF-8
/// has no place in a rule.
fn literal(path: &Path) -> Result<String, String> {
    let s = path
        .to_str()
        .ok_or_else(|| format!("not UTF-8: {}", path.display()))?;
    if s.contains(['\n', '\r', '\0']) {
        return Err(format!("a line break or NUL in {s:?}"));
    }
    Ok(format!(
        "\"{}\"",
        s.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// For paths already checked by `canonical`.
fn lit(p: &Path) -> String {
    literal(p).unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn dir() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(t.path()).unwrap();
        (t, root)
    }

    fn line_of(text: &str, needle: &str) -> usize {
        text.lines()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("{needle} not in:\n{text}"))
    }

    #[test]
    fn a_path_with_quotes_and_backslashes_is_a_valid_literal_and_a_bad_one_is_refused() {
        let (_t, root) = dir();
        let odd = root.join("a \"q\" \\b ~ (c)");
        std::fs::create_dir(&odd).unwrap();
        let mut p = Profile::base();
        p.read(&odd).unwrap();
        let want = format!("(subpath \"{}/a \\\"q\\\" \\\\b ~ (c)\")", root.display());
        assert!(p.text().contains(&want), "{}", p.text());
        for bad in ["/x\ny", "/x\0y", "relative/x", "/x/../y"] {
            assert!(Profile::base().read(Path::new(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_link_is_written_as_where_it_leads_and_a_missing_tail_is_kept() {
        let (_t, root) = dir();
        std::fs::create_dir(root.join("real")).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        let mut p = Profile::base();
        p.wall(&root.join("link/not-yet/f")).unwrap();
        let t = p.text();
        let real = format!("(subpath \"{}/real/not-yet/f\")", root.display());
        assert!(t.contains(&real), "{t}");
        assert!(!t.contains(&format!("{}/link", root.display())), "{t}");
    }

    #[test]
    fn a_window_comes_after_its_wall_whatever_the_order_of_the_calls() {
        let (_t, root) = dir();
        let (wall, window) = (root.join("clio"), root.join("clio/skills"));
        for wall_first in [true, false] {
            let mut p = Profile::base();
            p.read_write(&root).unwrap();
            if wall_first {
                p.wall(&wall).unwrap().read(&window).unwrap();
            } else {
                p.read(&window).unwrap().wall(&wall).unwrap();
            }
            let t = p.text();
            let deny = line_of(
                &t,
                &format!(
                    "(deny file-read* file-write* (subpath \"{}\"))",
                    wall.display()
                ),
            );
            let allow = line_of(
                &t,
                &format!("(allow file-read* (subpath \"{}\"))", window.display()),
            );
            let rw = line_of(
                &t,
                &format!("file-write* (subpath \"{}\"))", root.display()),
            );
            assert!(rw < deny && deny < allow, "{t}");
        }
    }

    #[test]
    fn the_ancestors_of_a_wall_inside_something_writable_stay_where_they_are() {
        let (_t, root) = dir();
        let home = root.join("home");
        let mut p = Profile::base();
        p.read_write(&home)
            .unwrap()
            .wall(&home.join(".local/share/clio"))
            .unwrap();
        let t = p.text();
        let fixed =
            |a: &Path| t.contains(&format!("file-write-owner (literal \"{}\"))", a.display()));
        for a in [home.join(".local/share"), home.join(".local"), home.clone()] {
            assert!(fixed(&a), "{} in:\n{t}", a.display());
        }
        // Above what is writable nothing can be renamed anyway; the wall itself is denied whole.
        assert!(
            !fixed(&root) && !fixed(&home.join(".local/share/clio")),
            "{t}"
        );
        let last_allow = t
            .lines()
            .collect::<Vec<_>>()
            .iter()
            .rposition(|l| l.starts_with("(allow"))
            .unwrap();
        assert!(line_of(&t, "file-write-unlink") > last_allow, "{t}");
    }

    #[test]
    fn a_window_never_reopens_a_wall_whatever_the_order_of_the_calls() {
        let (_t, root) = dir();
        let (clio, skills) = (root.join("clio"), root.join("clio/skills"));
        let private = skills.join("private");
        let wall = |p: &Path| {
            format!(
                "(deny file-read* file-write* (subpath \"{}\"))",
                p.display()
            )
        };
        let window = format!("(allow file-read* (subpath \"{}\"))", skills.display());
        for wall_first in [true, false] {
            let mut p = Profile::base();
            if wall_first {
                p.wall(&clio)
                    .unwrap()
                    .wall(&private)
                    .unwrap()
                    .read(&skills)
                    .unwrap();
            } else {
                p.read(&skills)
                    .unwrap()
                    .wall(&private)
                    .unwrap()
                    .wall(&clio)
                    .unwrap();
            }
            let t = p.text();
            // The wall inside the window is denied again after it; the outer one is not.
            let last = |n: &str| {
                t.lines()
                    .collect::<Vec<_>>()
                    .iter()
                    .rposition(|l| l.contains(n))
                    .unwrap()
            };
            assert!(last(&wall(&private)) > last(&window), "{t}");
            assert!(last(&wall(&clio)) < last(&window), "{t}");
        }
        // A window that is the wall itself reopens nothing.
        let mut p = Profile::base();
        p.wall(&clio).unwrap().read(&clio).unwrap();
        let t = p.text();
        let last = |n: &str| {
            t.lines()
                .collect::<Vec<_>>()
                .iter()
                .rposition(|l| l.contains(n))
                .unwrap()
        };
        let open = format!("(allow file-read* (subpath \"{}\"))", clio.display());
        assert!(last(&wall(&clio)) > last(&open), "{t}");
    }

    #[test]
    fn a_held_path_and_its_folders_stay_and_what_is_in_it_stays_writable() {
        let (_t, root) = dir();
        let home = root.join("home");
        let mut p = Profile::base();
        p.read_write(&home)
            .unwrap()
            .hold(&home.join(".config/gh"))
            .unwrap();
        // Writable inside a hold is no conflict.
        p.read_write(&home.join(".config/gh/sub")).unwrap();
        let t = p.text();
        let fixed =
            |a: &Path| t.contains(&format!("file-write-owner (literal \"{}\"))", a.display()));
        for a in [home.join(".config/gh"), home.join(".config"), home.clone()] {
            assert!(fixed(&a), "{} in:\n{t}", a.display());
        }
        assert!(
            !t.contains(&format!("(deny file-write* (subpath \"{}", home.display())),
            "{t}"
        );
        assert!(
            !t.contains(&format!(
                "(deny file-read* file-write* (subpath \"{}",
                home.display()
            )),
            "{t}"
        );
    }

    // A wall and a deny close the unix sockets under them, even with the whole network allowed
    // before them; the jail's own folder reopens its own. The terminal is never there.
    #[test]
    fn walls_close_the_sockets_under_them_whatever_the_network() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let (mask, shared, own) = (
            root.join("clio"),
            root.join("shared"),
            root.join("shared/own"),
        );
        let mut p = Profile::base();
        p.network()
            .deny(&shared)
            .unwrap()
            .read_write(&own)
            .unwrap()
            .sockets_in(&own)
            .unwrap()
            .wall(&mask)
            .unwrap();
        let text = p.text();
        let lines: Vec<&str> = text.lines().collect();
        let at = |l: String| lines.iter().rposition(|x| *x == l).unwrap();
        let net = at("(allow network*)".into());
        let closed = |p: &Path| {
            at(format!(
                "(deny network-outbound (remote unix-socket (subpath \"{}\")))",
                p.display()
            ))
        };
        assert!(closed(&mask) > net && closed(&shared) > net, "{text}");
        let opened = at(format!(
            "(allow network-outbound (remote unix-socket (subpath \"{}\")))",
            own.display()
        ));
        assert!(opened > closed(&shared), "{text}");
        assert!(!text.contains("/dev/tty"), "{text}");
        // Not even seen: the base allows every file's metadata, and only a rule that names it
        // after that beats it.
        let meta = at(format!(
            "(deny file-read-metadata (subpath \"{}\"))",
            mask.display()
        ));
        assert!(meta > at("(allow file-read-metadata)".into()), "{text}");
    }

    // The run's own folder inside a wall is read and written after the wall, its sockets too;
    // a plain `read_write` there is refused. Every opened path gets its folders' metadata, so a
    // `deny` above it does not cut the way to it.
    #[test]
    fn the_runs_own_folder_opens_inside_a_wall_and_every_path_keeps_its_way() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let (mask, own) = (root.join("clio"), root.join("clio/run/tmp"));
        let mut p = Profile::base();
        p.wall(&mask).unwrap();
        assert!(p.read_write(&own).is_err());
        p.deny(&root)
            .unwrap()
            .own(&own)
            .unwrap()
            .sockets_in(&own)
            .unwrap();
        let text = p.text();
        let lines: Vec<&str> = text.lines().collect();
        let at = |l: String| lines.iter().rposition(|x| *x == l).unwrap();
        let wall = at(format!(
            "(deny file-read* file-write* (subpath \"{}\"))",
            mask.display()
        ));
        let opened = at(format!(
            "(allow file-read* file-write* (subpath \"{}\"))",
            own.display()
        ));
        let sockets = at(format!(
            "(allow network-outbound (remote unix-socket (subpath \"{}\")))",
            own.display()
        ));
        assert!(opened > wall && sockets > wall, "{text}");
        let way = lines[opened + 2];
        for a in own.ancestors().skip(1) {
            assert!(
                way.contains(&format!("(literal \"{}\")", a.display())),
                "{way}"
            );
        }
        assert!(
            way.starts_with("(allow file-read-metadata") && !way.contains("subpath"),
            "{way}"
        );
    }

    // S-75: the Keychain's service is the profile's last word, whatever was opened before it,
    // and nothing in the builder ever allows it.
    #[test]
    fn the_keychains_service_is_denied_last_in_every_profile() {
        let (_t, root) = dir();
        for mut p in [Profile::base(), Profile::strict()] {
            p.network()
                .read_write(&root)
                .unwrap()
                .wall(&root.join("x"))
                .unwrap();
            let text = p.text();
            assert!(text.ends_with(KEYCHAIN), "{text}");
            assert!(
                !text
                    .lines()
                    .any(|l| l.starts_with("(allow") && l.contains("SecurityServer")),
                "{text}"
            );
        }
        assert!(!NETWORK_SERVICES.iter().any(|s| s.contains("Security")));
    }

    // A strict profile shows no file's metadata but what it opens and the way there; a folder
    // that is only `there` exists and lists its names, and nothing in it is opened.
    #[test]
    fn a_strict_profile_shows_only_what_it_opens_and_a_folder_that_is_only_there() {
        let (_t, root) = dir();
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let mut p = Profile::strict();
        p.there(&home).unwrap();
        let text = p.text();
        assert!(
            !text.lines().any(|l| l == "(allow file-read-metadata)"),
            "{text}"
        );
        let lines: Vec<&str> = text.lines().collect();
        let i = lines
            .iter()
            .position(|l| {
                *l == format!(
                    "(allow file-read-metadata file-read-data (literal \"{}\"))",
                    home.display()
                )
            })
            .unwrap();
        assert!(
            lines[i + 1].contains(&format!("(literal \"{}\")", root.display())),
            "{text}"
        );
        assert!(
            !text.contains(&format!("(subpath \"{}\")", home.display())),
            "{text}"
        );
        assert!(
            Profile::base()
                .text()
                .lines()
                .any(|l| l == "(allow file-read-metadata)")
        );
    }

    // A read of the wall itself reopens nothing, and a window inside that wall still opens: the
    // wall is denied again right after the outer read, before the deeper window.
    #[test]
    fn a_window_inside_a_wall_that_is_read_whole_still_opens() {
        let (_t, root) = dir();
        let (home, notes) = (root.join("home"), root.join("home/vault/notes"));
        for read_first in [true, false] {
            let mut p = Profile::base();
            if read_first {
                p.read(&home)
                    .unwrap()
                    .read(&notes)
                    .unwrap()
                    .wall(&home)
                    .unwrap();
            } else {
                p.wall(&home)
                    .unwrap()
                    .read(&notes)
                    .unwrap()
                    .read(&home)
                    .unwrap();
            }
            let t = p.text();
            let last = |n: String| {
                t.lines()
                    .collect::<Vec<_>>()
                    .iter()
                    .rposition(|l| *l == n)
                    .unwrap()
            };
            let wall = last(format!(
                "(deny file-read* file-write* (subpath \"{}\"))",
                home.display()
            ));
            let open = last(format!(
                "(allow file-read* (subpath \"{}\"))",
                notes.display()
            ));
            let whole = last(format!(
                "(allow file-read* (subpath \"{}\"))",
                home.display()
            ));
            assert!(whole < wall && wall < open, "{t}");
        }
    }

    // A mask of `/var` hides it, but what every process needs to start from it opens again
    // after every wall (else `/bin/sh` cannot find its shell).
    #[test]
    fn the_systems_own_files_under_var_survive_a_mask_of_it() {
        let mut p = Profile::base();
        p.wall(Path::new("/private/var/folders")).unwrap();
        p.rules.push(Rule::Deny(PathBuf::from("/private/var")));
        let t = p.text();
        let at = |n: &str| {
            t.lines()
                .collect::<Vec<_>>()
                .iter()
                .rposition(|l| l.contains(n))
                .unwrap()
        };
        let wall = at("(deny file-read* file-write* (subpath \"/private/var");
        assert!(at("(subpath \"/private/var/select\")") > wall, "{t}");
    }

    #[test]
    fn a_deny_stays_in_its_place_so_what_comes_later_reopens_part_of_it() {
        let (_t, root) = dir();
        let tmp = root.join("tmp");
        let mut p = Profile::base();
        p.deny(&tmp).unwrap().read_write(&tmp.join("mine")).unwrap();
        let t = p.text();
        let deny = line_of(
            &t,
            &format!(
                "(deny file-read* file-write* (subpath \"{}\"))",
                tmp.display()
            ),
        );
        let mine = line_of(
            &t,
            &format!("file-write* (subpath \"{}/mine\"))", tmp.display()),
        );
        assert!(deny < mine, "{t}");
        // A deny is no wall: nothing above it is held.
        assert!(!t.contains("file-write-unlink"), "{t}");
    }

    #[test]
    fn a_wall_reached_through_a_link_keeps_the_link_and_its_folders_in_place() {
        let (_t, root) = dir();
        let home = root.join("home");
        std::fs::create_dir_all(home.join("dotfiles/clio")).unwrap();
        std::fs::create_dir_all(home.join(".config")).unwrap();
        std::os::unix::fs::symlink(home.join("dotfiles/clio"), home.join(".config/clio")).unwrap();
        let mut p = Profile::base();
        p.read_write(&home)
            .unwrap()
            .wall(&home.join(".config/clio"))
            .unwrap();
        let t = p.text();
        let fixed =
            |a: &Path| t.contains(&format!("file-write-owner (literal \"{}\"))", a.display()));
        for a in [
            home.join(".config/clio"),
            home.join(".config"),
            home.join("dotfiles"),
            home.clone(),
        ] {
            assert!(fixed(&a), "{} in:\n{t}", a.display());
        }
        let wall = format!(
            "(deny file-read* file-write* (subpath \"{}/dotfiles/clio\"))",
            home.display()
        );
        assert!(t.contains(&wall), "{t}");
    }

    #[test]
    fn a_read_only_path_is_denied_writes_only_and_its_folders_stay() {
        let (_t, root) = dir();
        let work = root.join("work");
        let mut p = Profile::base();
        p.read_write(&work)
            .unwrap()
            .read_only(&work.join("tests/conftest.py"))
            .unwrap();
        let t = p.text();
        let ro = format!(
            "(deny file-write* (subpath \"{}/tests/conftest.py\"))",
            work.display()
        );
        assert!(t.contains(&ro), "{t}");
        assert!(!t.contains("(deny file-read* file-write* (subpath"), "{t}");
        let tests = format!("file-write-owner (literal \"{}/tests\"))", work.display());
        assert!(t.contains(&tests), "{t}");
        // Reading inside it is no window, and nothing writable goes in it.
        p.read(&work.join("tests/conftest.py")).unwrap();
        assert!(p.read_write(&work.join("tests/conftest.py")).is_err());
    }

    #[test]
    fn nothing_writable_goes_inside_a_wall() {
        let (_t, root) = dir();
        let mut p = Profile::base();
        p.wall(&root.join("w")).unwrap();
        assert!(p.read_write(&root.join("w/x")).is_err());
        let mut p = Profile::base();
        p.read_write(&root.join("w/x")).unwrap();
        assert!(p.wall(&root.join("w")).is_err());
    }

    #[test]
    fn the_network_brings_its_services_and_never_the_keychain_or_the_launchers() {
        let mut p = Profile::base();
        p.network().loopback_port(8080);
        let t = p.text();
        for s in NETWORK_SERVICES {
            assert!(t.contains(s), "{s}");
        }
        assert!(t.contains("\"localhost:8080\""));
        for never in [
            "SecurityServer",
            "launchservices",
            "lsd",
            "appleevents",
            "com.apple.xpc.launchd",
        ] {
            // Named only where it is denied (the Keychain, last).
            let opens = t
                .lines()
                .filter(|l| !l.starts_with("(deny"))
                .any(|l| l.to_lowercase().contains(&never.to_lowercase()));
            assert!(!opens, "{never}");
        }
    }

    // Only macOS runs the profile: a wall holds, a window in it shows, and an odd name works.
    #[cfg(target_os = "macos")]
    #[test]
    fn on_macos_sandbox_exec_runs_the_profile_and_the_wall_holds() {
        let (_t, root) = dir();
        let wall = root.join("a \"wall\" (x)");
        std::fs::create_dir_all(wall.join("window")).unwrap();
        std::fs::write(wall.join("secret"), "s3cret").unwrap();
        std::fs::write(wall.join("window/open"), "open").unwrap();
        let deep = root.join("a/w");
        std::fs::create_dir_all(&deep).unwrap();
        let mut p = Profile::base();
        p.read_write(&root)
            .unwrap()
            .wall(&wall)
            .unwrap()
            .read(&wall.join("window"))
            .unwrap()
            .wall(&deep)
            .unwrap();
        let file = root.join("p.sb");
        std::fs::write(&file, p.text()).unwrap();
        let cat = |f: &Path| {
            std::process::Command::new("/usr/bin/sandbox-exec")
                .arg("-f")
                .arg(&file)
                .arg("/bin/cat")
                .arg(f)
                .output()
                .unwrap()
        };
        let open = cat(&wall.join("window/open"));
        assert_eq!(String::from_utf8_lossy(&open.stdout), "open", "{open:?}");
        let secret = cat(&wall.join("secret"));
        assert!(
            !secret.status.success() && secret.stdout.is_empty(),
            "{secret:?}"
        );
        // Neither a wall nor a folder above one inside the writable root can be renamed.
        let mv = |from: &Path, to: &Path| {
            std::process::Command::new("/usr/bin/sandbox-exec")
                .arg("-f")
                .arg(&file)
                .arg("/bin/mv")
                .arg(from)
                .arg(to)
                .output()
                .unwrap()
        };
        let m = mv(&wall, &root.join("moved"));
        assert!(!m.status.success() && wall.exists(), "{m:?}");
        let m = mv(&root.join("a"), &root.join("b"));
        assert!(!m.status.success() && deep.exists(), "{m:?}");
    }
}
