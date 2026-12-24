//! What gives access to this machine, looked at around each turn (S-96). The tool host refuses the
//! commands and files it knows (`HostRules::gives_access`), and a program can do the same by
//! itself: so the dates and sizes of what opens the machine are kept as a turn begins and compared
//! as it ends. Never what those files hold. What changed is told and logged, not undone: it may be
//! the person's own.
//!
//! `<data>/away/doors.json` holds it while the turn works, so a turn that is cut is compared all
//! the same: by the next one, or by `run-due`. Each change is told once, whoever sees it first.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{key_of, notify, push_told, root, told_on_page, try_lock, with_json};
use crate::cli::home::Dirs;
use crate::cli::pending::state;
use crate::cli::words::pick;

const FILE: &str = "doors.json";

/// By path: when it last changed (seconds and nanoseconds) and its size.
type Marks = BTreeMap<String, (i64, i64, u64)>;

#[derive(Default, Serialize, Deserialize)]
struct Seen {
    /// By conversation at work: what was there as its turn began.
    open: BTreeMap<String, Marks>,
    /// Each path told, as it was then (`None`: gone).
    told: BTreeMap<String, Option<(i64, i64, u64)>>,
}

/// The dates and sizes of what opens the machine, as this user can see them: `home`'s
/// `authorized_keys`, and in `etc` SSH's settings, `sudo`'s and the users.
fn marks(home: &Path, etc: &Path) -> Marks {
    let mut files: Vec<PathBuf> = ["passwd", "shadow", "group", "gshadow", "sudoers"]
        .map(|f| etc.join(f))
        .into();
    files.extend(["authorized_keys", "authorized_keys2"].map(|f| home.join(".ssh").join(f)));
    for dir in ["ssh", "ssh/sshd_config.d", "sudoers.d", "pam.d"] {
        let dir = etc.join(dir);
        files.extend(
            fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path()),
        );
        files.push(dir);
    }
    files
        .into_iter()
        .filter_map(|f| {
            let m = fs::metadata(&f).ok()?;
            let mark = (m.ctime(), m.ctime_nsec(), m.size());
            Some((f.to_string_lossy().into_owned(), mark))
        })
        .collect()
}

/// A turn of conversation `run` at work: dropped, what changed meanwhile is told.
pub(crate) struct Doors<'a> {
    d: &'a Dirs,
    run: &'a str,
    notifier: Option<&'a Path>,
}

/// Keeps what is there as a turn of `run` begins. `notifier`: the desktop's.
pub(crate) fn watch<'a>(d: &'a Dirs, run: &'a str, notifier: Option<&'a Path>) -> Doors<'a> {
    let now = marks(&d.home, Path::new("/etc"));
    let begun = with_json::<Seen, _>(&root(d), FILE, |s| {
        // What changed again since it was told may be told again, a file removed twice too.
        s.told.retain(|p, was| *was == now.get(p).copied());
        s.open.insert(run.to_owned(), now);
    });
    if let Err(e) = begun {
        eprintln!("clio away: what gives access to this machine is not watched: {e}");
    }
    Doors { d, run, notifier }
}

impl Doors<'_> {
    /// The turn ended in a chat the person is at: what to say there, when something changed.
    pub(crate) fn ended(self) -> Option<&'static str> {
        settle(self.d, self.run).then(words)
    }
}

impl Drop for Doors<'_> {
    fn drop(&mut self) {
        tell(self.d, self.run, self.notifier);
    }
}

/// Compares for the turns that were cut: those whose conversation nobody holds.
pub(crate) fn sweep(d: &Dirs, notifier: Option<&Path>) {
    let file = root(d).join(FILE);
    let open = fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice::<Seen>(&b).ok())
        .unwrap_or_default()
        .open;
    for run in open.keys() {
        if !matches!(try_lock(&d.runs.join(run).join("session.lock")), Ok(None)) {
            tell(d, run, notifier);
        }
    }
}

/// Fixed: a file's name may be anyone's. Short enough for a notification (`notify::shape`).
fn words() -> &'static str {
    pick(
        "Cambió algo que da acceso a tu máquina mientras Clio trabajaba. ¿Fuiste tú? «clio actions» dice qué fue",
        "Something that gives access to your machine changed while Clio worked. Was it you? «clio actions» says what",
    )
}

/// `settle`, and its words to the person: on the page or the desktop, and in the next chat.
fn tell(d: &Dirs, run: &str, notifier: Option<&Path>) {
    if !settle(d, run) {
        return;
    }
    let key = key_of(d, run);
    let page = told_on_page(d, &key, Some(words()));
    if !page {
        notify(d, &key, notifier, words());
    }
    push_told(d, words(), page);
}

/// Whether something nobody told yet changed since the turn of `run` began, now in the action log;
/// that turn is forgotten.
fn settle(d: &Dirs, run: &str) -> bool {
    let now = marks(&d.home, Path::new("/etc"));
    let changed = with_json::<Seen, _>(&root(d), FILE, |s| {
        let Some(then) = s.open.remove(run) else {
            return Vec::new();
        };
        let paths: BTreeSet<&String> = then.keys().chain(now.keys()).collect();
        let new: Vec<String> = paths
            .into_iter()
            .filter(|p| then.get(*p) != now.get(*p))
            .filter(|p| s.told.get(*p) != Some(&now.get(*p).copied()))
            .cloned()
            .collect();
        for p in &new {
            s.told.insert(p.clone(), now.get(p).copied());
        }
        new
    })
    .unwrap_or_else(|e| {
        eprintln!("clio away: what gives access to this machine was not compared: {e}");
        Vec::new()
    });
    if changed.is_empty() {
        return false;
    }
    if let Err(e) = clio_toolhost::host::log_line(
        &state(d),
        run,
        run,
        "access",
        &changed.join(" "),
        false,
        "changed",
        "access/changed",
        None,
    ) {
        eprintln!("clio away: the action log lost a line: {e}");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world(t: &Path) -> Dirs {
        let d = crate::cli::services::tests::dirs_in(t);
        fs::create_dir_all(d.home.join(".ssh")).unwrap();
        fs::create_dir_all(d.runs.join("r1")).unwrap();
        fs::create_dir_all(d.runs.join("r2")).unwrap();
        d
    }

    fn told(d: &Dirs) -> usize {
        super::super::take_notices(d).len()
    }

    fn logged(d: &Dirs) -> String {
        fs::read_to_string(state(d).join("actions.jsonl")).unwrap_or_default()
    }

    // S-96: by date and size, each kind of file that opens the machine counts, one more or one
    // less too; what is not one does not, and nothing of what a file holds is kept.
    #[test]
    fn a_change_in_what_opens_the_machine_is_seen_by_its_date() {
        let t = tempfile::tempdir().unwrap();
        let (home, etc) = (t.path().join("home"), t.path().join("etc"));
        for d in ["ssh/sshd_config.d", "sudoers.d", "nginx"] {
            fs::create_dir_all(etc.join(d)).unwrap();
        }
        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::write(etc.join("passwd"), "ROOT-LINE").unwrap();
        fs::write(etc.join("ssh/sshd_config"), "a").unwrap();
        for f in [
            home.join(".ssh/authorized_keys"),
            etc.join("passwd"),
            etc.join("shadow"),
            etc.join("sudoers.d/x"),
            etc.join("ssh/sshd_config"),
            etc.join("ssh/sshd_config.d/x.conf"),
        ] {
            let was = marks(&home, &etc);
            fs::write(&f, "something longer").unwrap();
            let one = marks(&home, &etc);
            assert_ne!(was, one, "{}", f.display());
            assert_eq!(one, marks(&home, &etc), "{}", f.display());
        }
        let was = marks(&home, &etc);
        fs::write(etc.join("nginx/x"), "a").unwrap();
        fs::write(home.join(".ssh/known_hosts"), "a").unwrap();
        assert_eq!(was, marks(&home, &etc));
        fs::remove_file(home.join(".ssh/authorized_keys")).unwrap();
        assert_ne!(was, marks(&home, &etc));
        let kept = serde_json::to_string(&was).unwrap();
        assert!(!kept.contains("ROOT-LINE") && !kept.contains("something"));
    }

    // S-96: two turns at once see one change: it is told once; another change, again.
    #[test]
    fn a_change_is_told_once() {
        let t = tempfile::tempdir().unwrap();
        let d = world(t.path());
        let keys = d.home.join(".ssh/authorized_keys");
        let (a, b) = (watch(&d, "r1", None), watch(&d, "r2", None));
        fs::write(&keys, "k").unwrap();
        drop(a);
        assert_eq!(told(&d), 1);
        drop(b);
        assert_eq!(told(&d), 0);
        // Nothing changed while this one worked.
        drop(watch(&d, "r1", None));
        assert_eq!(told(&d), 0);
        let c = watch(&d, "r1", None);
        fs::remove_file(&keys).unwrap();
        drop(c);
        assert_eq!(told(&d), 1);
        // The person put it back; a turn takes it away again.
        fs::write(&keys, "k").unwrap();
        let c = watch(&d, "r1", None);
        fs::remove_file(&keys).unwrap();
        drop(c);
        assert_eq!(told(&d), 1);
        // In a chat the person is at, it is said there and nowhere else.
        let c = watch(&d, "r1", None);
        fs::write(&keys, "other").unwrap();
        assert_eq!(c.ended(), Some(words()));
        assert_eq!(told(&d), 0);
        assert_eq!(watch(&d, "r1", None).ended(), None);
        let log = logged(&d);
        assert_eq!(log.matches("access/changed").count(), 4, "{log}");
        assert!(log.contains("authorized_keys"), "{log}");
    }

    // S-96: a turn that was cut (its process gone) is compared by the next look; one still at
    // work is left alone.
    #[test]
    fn a_turn_that_was_cut_is_compared_later() {
        let t = tempfile::tempdir().unwrap();
        let d = world(t.path());
        std::mem::forget(watch(&d, "r1", None));
        fs::write(d.home.join(".ssh/authorized_keys"), "k").unwrap();
        let held = try_lock(&d.runs.join("r1/session.lock")).unwrap().unwrap();
        sweep(&d, None);
        assert_eq!(told(&d), 0, "it still works");
        drop(held);
        sweep(&d, None);
        assert_eq!(told(&d), 1);
        sweep(&d, None);
        assert_eq!(told(&d), 0);
    }
}
