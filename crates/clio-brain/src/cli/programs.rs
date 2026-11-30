//! `clio programs`: the programs of the person's home they confirmed as theirs (S-75, S-76). They
//! are added only by the person's yes in the box, the first time a command needs one
//! (`clio_toolhost::pending::approve_program`); here they are listed and forgotten, and
//! `clio doctor` says how each stands.

use std::path::{Path, PathBuf};

use clio_toolhost::programs::{self, Program, Runner};

use super::home::Dirs;
use super::tui::sanitize;
use super::ui::Level;
use super::{Res, stamp};

/// What the box and these lines show for a path that cannot be shown whole (never offered).
const NOT_SHOWN: &str = "(a path that cannot be shown)";

/// `clio programs [forget <name>]`.
pub fn cmd(dirs: &Dirs, args: &[String]) -> Res<()> {
    let state = super::pending::state(dirs);
    match args {
        [] => {
            for l in list_lines(&state) {
                println!("{}", sanitize::line(&l));
            }
            Ok(())
        }
        [f, name] if f == "forget" => {
            println!("{}", sanitize::line(&forget(&state, name)?));
            Ok(())
        }
        _ => Err("usage: clio programs [forget <name>]".into()),
    }
}

fn shown(path: &Path) -> &str {
    programs::shown_path(path).unwrap_or(NOT_SHOWN)
}

/// One line per confirmed program: its name, the file it was, its hash, when it was confirmed,
/// and how it stands.
pub fn list_lines(state: &Path) -> Vec<String> {
    let list = programs::list(state);
    if list.is_empty() {
        return vec![
            "no program of your home is confirmed: Clio asks you in its box the first time a command needs one".into(),
        ];
    }
    let copies = state.join(programs::COPIES);
    list.iter()
        .map(|p| {
            let how = if !programs::copy_in_place(&copies, p) {
                "Clio's copy is missing: its store stays closed"
            } else if !programs::unchanged(p) {
                "its file in your home changed since: Clio runs the copy you confirmed"
            } else {
                "Clio runs its copy"
            };
            format!(
                "«{}»  {}  · sha256 {}… · confirmed {} · {how}",
                p.name,
                shown(&p.path),
                p.sha256.get(..16).unwrap_or(&p.sha256),
                stamp(p.confirmed_ms)
            )
        })
        .collect()
}

/// `clio programs forget <name>`: its copy and its entry go; the next command that needs a
/// program of that name in the home asks again.
pub fn forget(state: &Path, name: &str) -> Res<String> {
    if programs::forget(state, name)? {
        Ok(format!(
            "forgot «{name}»: Clio's copy is removed and its store stays closed; the next command that needs a {name} of your home asks you"
        ))
    } else {
        Err(format!(
            "«{name}» is not a confirmed program (clio programs lists them)"
        ))
    }
}

/// `clio doctor`'s lines: one per confirmed program, a note when the shell finds another file
/// first, and a client of the home that is a tree (its commands run without its login). The
/// login `PATH` (`login_path`) is read in the jail by the caller; without it, only the list is
/// looked at. `run`: the jailed runner (a version manager asked); `system`: `programs::system()`
/// but in tests.
pub fn checks(
    state: &Path,
    login_path: Option<&str>,
    run: &Runner,
    system: &[PathBuf],
) -> Vec<(Level, String, Option<String>)> {
    let list = programs::list(state);
    let copies = state.join(programs::COPIES);
    let mut out = Vec::new();
    for p in &list {
        out.push(listed(p, &copies, system));
        let sys = programs::system_program(&p.name, system);
        if let Some(first) = login_path.and_then(|lp| programs::resolve(&p.name, lp, run))
            && first != p.path
            && sys.as_ref() != Some(&first)
        {
            out.push((
                Level::Warn,
                format!(
                    "program «{}»: your shell finds another file first ({}); Clio runs the copy of the one you confirmed",
                    p.name,
                    shown(&first)
                ),
                Some(format!(
                    "If that one is yours: clio programs forget {}; {}",
                    p.name,
                    after_forget(&p.name, sys.is_some())
                )),
            ));
        }
    }
    let Some(lp) = login_path else { return out };
    for name in clio_toolhost::walls::client_programs() {
        if list.iter().any(|p| p.name == name) || programs::system_program(name, system).is_some() {
            continue;
        }
        if let Some(real) = programs::resolve(name, lp, run)
            && !programs::single(&real)
        {
            out.push((
                Level::Warn,
                format!(
                    "«{name}» in your home ({}) is {}: Clio does not open its login or credential store yet, so its commands run without them",
                    shown(&real),
                    programs::TREE_WORDS
                ),
                None,
            ));
        }
    }
    out
}

/// What comes after `clio programs forget <name>`: the system's program of that name runs, or
/// the next command that needs one of the home asks.
fn after_forget(name: &str, system: bool) -> String {
    if system {
        format!(
            "the system's {name} then runs (Clio asks about a file of your home only when the system has none)."
        )
    } else {
        "the next command that needs it asks you.".to_owned()
    }
}

/// The line of confirmed program `p`.
fn listed(p: &Program, copies: &Path, system: &[PathBuf]) -> (Level, String, Option<String>) {
    let head = format!("program «{}»: {}", p.name, shown(&p.path));
    if !programs::copy_in_place(copies, p) {
        return (
            Level::Warn,
            format!("{head}: Clio's copy is missing or cut short, so its store stays closed"),
            Some(format!(
                "clio programs forget {}; {}",
                p.name,
                after_forget(&p.name, programs::system_program(&p.name, system).is_some())
            )),
        );
    }
    if !programs::unchanged(p) {
        let hint = if programs::system_program(&p.name, system).is_some() {
            format!(
                "To leave it: clio programs forget {}; the system's {} then runs (Clio asks about a file of your home only when the system has none).",
                p.name, p.name
            )
        } else {
            "The next command that needs it asks you about the new file.".to_owned()
        };
        return (
            Level::Warn,
            format!(
                "{head}: its file in your home changed since you confirmed it; Clio runs the copy you confirmed"
            ),
            Some(hint),
        );
    }
    (
        Level::Pass,
        format!(
            "{head}: confirmed {}, Clio runs its copy",
            stamp(p.confirmed_ms)
        ),
        None,
    )
}

/// The person's login `PATH` and a version manager's answers, as a tool host gets them: in the
/// jail every command runs in, the stores closed. Runs `f` with them (`None`: off host mode or
/// without the launcher), then the scratch folder goes.
pub fn jailed<T>(dirs: &Dirs, f: impl FnOnce(Option<&str>, &Runner) -> T) -> T {
    use clio_toolhost::ask::HostRules;
    use clio_toolhost::{Config, HostCfg, ToolHost};
    let scratch = std::env::temp_dir().join(format!("clio-doctor-programs-{}", std::process::id()));
    let mut cfg = Config::new(
        &dirs.home,
        &scratch.join("scratch"),
        &scratch.join("toolhost"),
    );
    cfg.host = Some(HostCfg {
        home: dirs.home.clone(),
        state: super::pending::state(dirs),
        control: dirs.control(),
        rules: HostRules::factory(),
        run: "doctor".into(),
        launcher: None,
    });
    let h = ToolHost::new(cfg).ok();
    let lp = h.as_ref().and_then(ToolHost::login_path);
    let run = |s: &str, l: bool| h.as_ref().and_then(|h| h.run_jailed(s, l));
    let out = f(lp.as_deref(), &run);
    let _ = std::fs::remove_dir_all(&scratch);
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;

    /// A native program as `programs::single` reads one (a static 64-bit ELF header, then
    /// `word`), executable: nothing in it runs.
    fn binary(path: &Path, word: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut h = vec![0u8; 64];
        h[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        h[0x20] = 64;
        h[0x36] = 56;
        h.extend(word.as_bytes());
        std::fs::write(path, h).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The person's yes to `path` as `name`, through its own door. `false` (a SKIPPED line) off
    /// Linux, where nothing is listed.
    fn confirm(state: &Path, name: &str, path: &Path) -> bool {
        if !cfg!(target_os = "linux") {
            eprintln!(
                "SKIPPED (a program of the home is listed only on Linux; nothing was tested)"
            );
            return false;
        }
        use sha2::Digest;
        let real = path.canonicalize().unwrap();
        let m = std::fs::metadata(&real).unwrap();
        let seen = programs::Seen {
            name: name.into(),
            size: m.len(),
            sha256: sha2::Sha256::digest(std::fs::read(&real).unwrap())
                .iter()
                .map(|x| format!("{x:02x}"))
                .collect(),
            ctime: m.ctime(),
            during_conversation: false,
            path: real,
        };
        programs::confirm(state, &seen, 1).unwrap();
        true
    }

    fn nothing(_: &str, _: bool) -> Option<String> {
        None
    }

    // S-75: `clio programs` lists what the person confirmed and how it stands; `forget` drops the
    // entry and its copy, and says so; a name that is not listed is an error.
    #[test]
    fn clio_programs_lists_and_forgets_what_the_person_confirmed() {
        let t = tempfile::tempdir().unwrap();
        let state = t.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        assert!(list_lines(&state)[0].contains("no program of your home is confirmed"));
        let gh = t.path().join("home/.local/bin/gh");
        binary(&gh, "gh");
        if !confirm(&state, "gh", &gh) {
            return;
        }
        let l = list_lines(&state);
        assert_eq!(l.len(), 1);
        assert!(
            l[0].contains("«gh»") && l[0].contains(&gh.display().to_string()),
            "{l:?}"
        );
        assert!(l[0].ends_with("Clio runs its copy"), "{l:?}");
        binary(&gh, "gh updated");
        assert!(list_lines(&state)[0].contains("changed since"));
        let said = forget(&state, "gh").unwrap();
        assert!(said.starts_with("forgot «gh»"), "{said}");
        assert!(programs::list(&state).is_empty());
        assert!(!state.join(programs::COPIES).join("gh").exists());
        assert!(forget(&state, "gh").is_err());
        assert!(forget(&state, "../gh").is_err());
    }

    // S-75: `clio doctor` shows each confirmed program; that its file changed (and what to do,
    // by whether the system has one of its name); that the shell finds another file first; and
    // a client of the home that is a tree, whose commands run without its login.
    #[test]
    fn doctor_says_how_each_program_stands() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let state = root.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let (bin, early) = (root.join("home/bin"), root.join("home/early"));
        binary(&bin.join("gh"), "gh");
        if !confirm(&state, "gh", &bin.join("gh")) {
            return;
        }
        let lp = format!("{}:{}", early.display(), bin.display());
        let c = checks(&state, Some(&lp), &nothing, &[]);
        assert_eq!(c.len(), 1, "{c:?}");
        assert!(
            c[0].0 == Level::Pass && c[0].1.contains("Clio runs its copy"),
            "{c:?}"
        );
        // Another `gh` earlier on the shell's `PATH`.
        binary(&early.join("gh"), "planted");
        let c = checks(&state, Some(&lp), &nothing, &[]);
        assert!(
            c.iter()
                .any(|(l, m, _)| *l == Level::Warn && m.contains("finds another file first")),
            "{c:?}"
        );
        std::fs::remove_file(early.join("gh")).unwrap();
        // The person's file changed: with no system gh the next command asks; with one, forget.
        binary(&bin.join("gh"), "gh updated");
        let c = checks(&state, None, &nothing, &[]);
        assert!(
            c[0].0 == Level::Warn && c[0].1.contains("changed since"),
            "{c:?}"
        );
        assert!(
            c[0].2
                .as_deref()
                .unwrap()
                .contains("asks you about the new file")
        );
        let sys = root.join("sys");
        binary(&sys.join("gh"), "system gh");
        std::fs::set_permissions(sys.join("gh"), std::fs::Permissions::from_mode(0o555)).unwrap();
        std::fs::set_permissions(&sys, std::fs::Permissions::from_mode(0o555)).unwrap();
        let c = checks(&state, None, &nothing, std::slice::from_ref(&sys));
        assert!(
            c[0].2
                .as_deref()
                .unwrap()
                .contains("clio programs forget gh"),
            "{c:?}"
        );
        // The shell's first hit is the system's gh itself: not "another file" of the person's.
        let sys_first = format!("{}:{}", sys.display(), bin.display());
        let c = checks(
            &state,
            Some(&sys_first),
            &nothing,
            std::slice::from_ref(&sys),
        );
        assert!(
            !c.iter()
                .any(|(_, m, _)| m.contains("finds another file first")),
            "{c:?}"
        );
        // Clio's copy gone, with a system gh: after forget the system's runs, nothing asks.
        let copy = state.join(programs::COPIES).join("gh");
        let kept = std::fs::read(&copy).unwrap();
        std::fs::remove_file(&copy).unwrap();
        let c = checks(&state, None, &nothing, std::slice::from_ref(&sys));
        std::fs::write(&copy, kept).unwrap();
        std::fs::set_permissions(&sys, std::fs::Permissions::from_mode(0o755)).unwrap();
        let hint = c[0].2.as_deref().unwrap();
        assert!(hint.contains("the system's gh then runs"), "{c:?}");
        assert!(!hint.contains("asks you"), "{c:?}");
        // A tree agent of the home: a script whose interpreter is in the home.
        let node = root.join("home/node");
        binary(&node, "node");
        std::fs::write(bin.join("pi"), format!("#!{}\n", node.display())).unwrap();
        std::fs::set_permissions(bin.join("pi"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let c = checks(&state, Some(&lp), &nothing, &[]);
        assert!(
            c.iter().any(|(l, m, _)| *l == Level::Warn
                && m.starts_with("«pi» in your home")
                && m.contains(programs::TREE_WORDS)),
            "{c:?}"
        );
        // Clio's copy gone: its store stays closed, and the line says so.
        std::fs::remove_file(state.join(programs::COPIES).join("gh")).unwrap();
        let c = checks(&state, None, &nothing, &[]);
        assert!(c[0].1.contains("copy is missing"), "{c:?}");
        assert!(c[0].2.as_deref().unwrap().contains("asks you"), "{c:?}");
    }
}
