//! A Seatbelt profile (what macOS's `sandbox-exec -f` reads), built from what a jail lets its
//! process see. It is only text, so it is built and tested on every system; macOS runs it.
//!
//! Seatbelt's rules: `(deny default)`, and the last rule that matches wins. A rule only matches the
//! canonical path (one written with `/tmp/x` does not cover `/private/tmp/x`), so every path goes
//! through `canonicalize` first. The text is laid out so a call order cannot weaken it: what is
//! allowed comes first, then the walls, then the read-only windows inside them, then the walls'
//! ancestors, which stay where they are.
// shortcut: walls, sockets and the network have no caller until the macOS host console, services
// and Pi use them (fase 1, tareas 6-9).
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

/// What every jailed process needs to start (fase 1's test on the runner, A1). The developer dir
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
  (literal "/dev/tty") (literal "/dev/dtracehelper"))
(allow file-write-data (literal "/dev/null") (literal "/dev/tty") (literal "/dev/dtracehelper"))
(allow file-ioctl (literal "/dev/null") (literal "/dev/tty") (literal "/dev/dtracehelper"))
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(deny network*)
"#;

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
    Text(String),
}

struct Wall {
    /// Canonical.
    at: PathBuf,
    /// Each entry the path as given walks through (a link too), named without following it.
    entries: Vec<PathBuf>,
    /// Hidden (no reading either), or only kept from being written.
    hides: bool,
}

#[derive(Default)]
pub(crate) struct Profile {
    rules: Vec<Rule>,
    walls: Vec<Wall>,
}

/// A window (a read inside a wall) is allowed after every wall, so it would reopen a wall that is
/// it or lies inside it.
fn reopens(walls: &[Wall], read: &Path) -> Option<PathBuf> {
    let hiding = || walls.iter().filter(|w| w.hides);
    if !hiding().any(|w| read.starts_with(&w.at)) {
        return None;
    }
    hiding()
        .find(|w| w.at.starts_with(read))
        .map(|w| w.at.clone())
}

impl Profile {
    /// `(version 1)(deny default)` and what every jailed process needs to start.
    pub fn base() -> Self {
        Self::default()
    }

    /// Read-only. Inside a wall it is a window: it is allowed after the wall's `deny`.
    pub fn read(&mut self, path: &Path) -> Result<&mut Self, String> {
        let p = canonical(path)?;
        if let Some(w) = reopens(&self.walls, &p) {
            return Err(format!(
                "reading {} would reopen the wall {}",
                p.display(),
                w.display()
            ));
        }
        self.rules.push(Rule::Read(p));
        Ok(self)
    }

    pub fn read_write(&mut self, path: &Path) -> Result<&mut Self, String> {
        let p = canonical(path)?;
        if let Some(w) = self.walls.iter().find(|w| p.starts_with(&w.at)) {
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
        self.add_wall(path, true)
    }

    /// Readable but never written, removed or renamed (inside something writable), with the
    /// folders above it kept in place as a wall's.
    pub fn read_only(&mut self, path: &Path) -> Result<&mut Self, String> {
        self.add_wall(path, false)
    }

    fn add_wall(&mut self, path: &Path, hides: bool) -> Result<&mut Self, String> {
        let at = canonical(path)?;
        let mut entries = Vec::new();
        let mut given = PathBuf::new();
        for c in path.components() {
            given.push(c);
            if let (Component::Normal(name), Some(parent)) = (c, given.parent()) {
                entries.push(canonical(parent)?.join(name));
            }
        }
        let wall = Wall { at, entries, hides };
        for r in &self.rules {
            if let Rule::ReadWrite(p) = r
                && p.starts_with(&wall.at)
            {
                return Err(format!("{} is writable inside the wall", p.display()));
            }
        }
        let mut walls = std::mem::take(&mut self.walls);
        walls.push(wall);
        let bad = self.rules.iter().find_map(|r| match r {
            Rule::Read(p) => reopens(&walls, p).map(|w| (p.clone(), w)),
            _ => None,
        });
        if let Some((p, w)) = bad {
            walls.pop();
            self.walls = walls;
            return Err(format!(
                "reading {} would reopen the wall {}",
                p.display(),
                w.display()
            ));
        }
        self.walls = walls;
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
        let inside_wall = |p: &Path| self.walls.iter().any(|w| w.hides && p.starts_with(&w.at));
        let mut out = String::from(BASE);
        let mut windows = Vec::new();
        for r in &self.rules {
            match r {
                Rule::Read(p) if inside_wall(p) => windows.push(p),
                Rule::Read(p) => out += &format!("(allow file-read* (subpath {}))\n", lit(p)),
                Rule::ReadWrite(p) => {
                    out += &format!("(allow file-read* file-write* (subpath {}))\n", lit(p));
                }
                Rule::Text(t) => out += &format!("{t}\n"),
            }
        }
        for w in &self.walls {
            let what = if w.hides {
                "file-read* file-write*"
            } else {
                "file-write*"
            };
            out += &format!("(deny {what} (subpath {}))\n", lit(&w.at));
        }
        for p in windows {
            out += &format!("(allow file-read* (subpath {}))\n", lit(p));
        }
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
                at.ancestors()
                    .skip(1)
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
        out
    }
}

/// The path as the kernel names it. One that does not exist yet keeps its missing tail after its
/// deepest existing folder, canonical: a rule on it still holds once it is made.
fn canonical(path: &Path) -> Result<PathBuf, String> {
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
        let mut p = Profile::base();
        p.wall(&clio).unwrap();
        assert!(p.read(&clio).is_err(), "the wall itself");
        p.read(&skills).unwrap();
        assert!(p.wall(&private).is_err(), "a wall inside a window");
        let mut p = Profile::base();
        p.wall(&clio).unwrap().wall(&private).unwrap();
        assert!(p.read(&skills).is_err(), "a window over a wall");
        // Outside every wall a read is not a window: it comes before the walls.
        p.read(&root).unwrap();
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
            assert!(!t.to_lowercase().contains(&never.to_lowercase()), "{never}");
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
