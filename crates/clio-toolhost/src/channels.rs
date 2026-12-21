//! Channels (S-90): the person's main conversation (`principal`) and the channels for lasting
//! topics, kept in `<data>/channels/`, beside the wakes and the tasks.
//!
//! A channel is what the person sees: a name, a purpose and a chain of Pi sessions (each run's
//! `meta.channel` says which channel it is; none is `principal`). Each is `<key>.json` (0600,
//! written whole through a temporary file and `rename`); every change runs under `.lock`. The key
//! is the name the channel was born with and never changes: runs, memories and tasks carry it. Its
//! `name` is what the person sees, and a rename changes only that.

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The main conversation: every run without a channel is its.
pub const MAIN: &str = "principal";
/// Open (not archived) channels at most, `principal` included.
pub const MAX_OPEN: usize = 40;
pub const MAX_PURPOSE: usize = 300;
/// A brief, and a note to a channel.
pub const MAX_NOTE: usize = 2048;
/// Notes waiting for a channel's first session.
pub const MAX_WAITING_NOTES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channel {
    /// The name it was born with: its file, and what runs, memories and tasks carry.
    pub key: String,
    /// What the person sees.
    pub name: String,
    #[serde(default)]
    pub purpose: String,
    /// What waits for the channel's first session, as data: its brief and the notes sent before it
    /// had one.
    #[serde(default)]
    pub notes: Vec<String>,
    pub created_ms: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
}

/// `[a-z0-9-]{1,40}`, not starting or ending with `-`: never a path, never free text.
pub fn valid_name(n: &str) -> bool {
    (1..=40).contains(&n.len())
        && n.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !n.starts_with('-')
        && !n.ends_with('-')
}

const BAD_NAME: &str =
    "a channel's name is 1 to 40 of a-z, 0-9 and «-», not starting or ending with «-»";

/// `<data>/channels`, beside another of Clio's folders in `<data>` (the wakes', the host's).
pub fn beside(dir: &Path) -> PathBuf {
    dir.with_file_name("channels")
}

/// The store's lock, held while the guard lives. Made (0700) on first use.
fn lock(root: &Path) -> Result<fs::File, String> {
    let e = |x: std::io::Error| format!("channels: {x}");
    crate::host::private_dir(root).map_err(e)?;
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(root.join(".lock"))
        .map_err(e)?;
    rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|x| format!("channels: {x}"))?;
    Ok(f)
}

fn save(root: &Path, c: &Channel) -> Result<(), String> {
    let text = serde_json::to_string_pretty(c).map_err(|e| format!("channels: {e}"))?;
    crate::pending::write_private(&root.join(format!("{}.json", c.key)), &text)
}

/// The channel whose key is `key`.
pub fn get(root: &Path, key: &str) -> Option<Channel> {
    if !valid_name(key) {
        return None;
    }
    let c: Channel =
        serde_json::from_str(&fs::read_to_string(root.join(format!("{key}.json"))).ok()?).ok()?;
    (c.key == key && valid_name(&c.name)).then_some(c)
}

/// Every channel, `principal` first, then by when they were made.
pub fn list(root: &Path) -> Vec<Channel> {
    let mut all: Vec<Channel> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| get(root, e.file_name().to_str()?.strip_suffix(".json")?))
        .collect();
    all.sort_by_key(|c| (c.key != MAIN, c.created_ms, c.key.clone()));
    all
}

/// The channel the person calls `name` (its name, or the key it was born with).
pub fn by_name(root: &Path, name: &str) -> Option<Channel> {
    let all = list(root);
    all.iter()
        .find(|c| c.name == name)
        .or_else(|| all.iter().find(|c| c.key == name))
        .cloned()
}

/// `principal` is there: made the first time (every run of before is its own, so nothing moves).
pub fn ensure_main(root: &Path, now_ms: i64) -> Result<(), String> {
    if get(root, MAIN).is_some() {
        return Ok(());
    }
    let _guard = lock(root)?;
    if get(root, MAIN).is_some() {
        return Ok(());
    }
    save(
        root,
        &Channel {
            key: MAIN.into(),
            name: MAIN.into(),
            purpose: String::new(),
            notes: vec![],
            created_ms: now_ms,
            archived: false,
        },
    )
}

/// A name taken by another channel (as its name or its key).
fn taken(all: &[Channel], name: &str, but: &str) -> bool {
    all.iter()
        .any(|c| c.key != but && (c.name == name || c.key == name))
}

/// What costs nothing to check: the name, a purpose in one line (it may be empty: the person's
/// own channel; the model's tool asks for one), the lengths.
pub fn check_text(name: &str, purpose: &str, brief: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err(BAD_NAME.into());
    }
    if purpose.contains(['\n', '\r']) {
        return Err("a channel's purpose is one line".into());
    }
    if purpose.chars().count() > MAX_PURPOSE {
        return Err(format!("the purpose is over {MAX_PURPOSE} characters"));
    }
    if brief.chars().count() > MAX_NOTE {
        return Err(format!("the brief is over {MAX_NOTE} characters"));
    }
    Ok(())
}

/// A new channel `name`, its brief the first note that waits for its first session.
pub fn create(
    root: &Path,
    name: &str,
    purpose: &str,
    brief: &str,
    now_ms: i64,
) -> Result<Channel, String> {
    check_text(name, purpose, brief)?;
    ensure_main(root, now_ms)?;
    let _guard = lock(root)?;
    let all = list(root);
    if taken(&all, name, "") {
        return Err(format!("there is already a channel «{name}»"));
    }
    if all.iter().filter(|c| !c.archived).count() >= MAX_OPEN {
        return Err(format!("{MAX_OPEN} channels are open: archive one first"));
    }
    let c = Channel {
        key: name.into(),
        name: name.into(),
        purpose: purpose.trim().into(),
        notes: (!brief.trim().is_empty())
            .then(|| brief.trim().to_owned())
            .into_iter()
            .collect(),
        created_ms: now_ms,
        archived: false,
    };
    save(root, &c)?;
    Ok(c)
}

/// Channel `name` changed by `f`, under the lock. `principal` is never changed.
fn change(
    root: &Path,
    name: &str,
    f: impl FnOnce(&mut Channel, &[Channel]) -> Result<(), String>,
) -> Result<Channel, String> {
    let _guard = lock(root)?;
    let all = list(root);
    let mut c = all
        .iter()
        .find(|c| c.name == name)
        .or_else(|| all.iter().find(|c| c.key == name))
        .cloned()
        .ok_or_else(|| format!("there is no channel «{name}»"))?;
    if c.key == MAIN {
        return Err("principal is the person's main conversation: it does not change".into());
    }
    f(&mut c, &all)?;
    save(root, &c)?;
    Ok(c)
}

/// The channel is called `to` from now on; its key stays.
pub fn rename(root: &Path, name: &str, to: &str) -> Result<Channel, String> {
    if !valid_name(to) {
        return Err(BAD_NAME.into());
    }
    change(root, name, |c, all| {
        if taken(all, to, &c.key) {
            return Err(format!("there is already a channel «{to}»"));
        }
        c.name = to.into();
        Ok(())
    })
}

/// Archived (`on`) or back; everything in it is kept.
pub fn archive(root: &Path, name: &str, on: bool) -> Result<Channel, String> {
    change(root, name, |c, _| {
        c.archived = on;
        Ok(())
    })
}

/// A note waits for channel `name`'s first session.
pub fn push_note(root: &Path, name: &str, note: &str) -> Result<Channel, String> {
    change(root, name, |c, _| {
        if c.notes.len() >= MAX_WAITING_NOTES {
            return Err(format!(
                "{MAX_WAITING_NOTES} notes already wait for «{}»",
                c.name
            ));
        }
        c.notes.push(note.to_owned());
        Ok(())
    })
}

/// What waits for channel `key`'s first session, taken (it goes once).
pub fn take_notes(root: &Path, key: &str) -> Vec<String> {
    if get(root, key).is_none_or(|c| c.notes.is_empty()) {
        return vec![];
    }
    let Ok(_guard) = lock(root) else {
        return vec![];
    };
    let Some(mut c) = get(root, key) else {
        return vec![];
    };
    let notes = std::mem::take(&mut c.notes);
    if save(root, &c).is_err() {
        return vec![];
    }
    notes
}

/// The person deletes channel `name` (never a tool): its file goes. Returns it.
pub fn remove(root: &Path, name: &str) -> Result<Channel, String> {
    let c = change(root, name, |_, _| Ok(()))?;
    let _guard = lock(root)?;
    fs::remove_file(root.join(format!("{}.json", c.key))).map_err(|e| format!("channels: {e}"))?;
    Ok(c)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    // S-90
    #[test]
    fn a_name_is_never_a_path_nor_free_text() {
        for ok in ["contador", "a", "casa-2", &"x".repeat(40)] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in [
            "",
            "-a",
            "a-",
            "Contador",
            "a b",
            "../x",
            "a/b",
            "año",
            &"x".repeat(41),
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
        let t = tempfile::tempdir().unwrap();
        assert!(create(t.path(), "../x", "p", "", 1).is_err());
        assert!(get(t.path(), "../x").is_none());
    }

    #[test]
    fn a_channel_is_kept_private_with_its_brief_waiting() {
        let t = tempfile::tempdir().unwrap();
        let c = create(
            t.path(),
            "contador",
            " facturas y gastos ",
            "le gusta en pesos",
            5,
        )
        .unwrap();
        assert_eq!(
            (c.key.as_str(), c.purpose.as_str()),
            ("contador", "facturas y gastos")
        );
        let mode = fs::metadata(t.path().join("contador.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        // `principal` is made with the first, and goes first.
        let names: Vec<String> = list(t.path()).into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["principal", "contador"]);
        assert_eq!(take_notes(t.path(), "contador"), ["le gusta en pesos"]);
        assert!(take_notes(t.path(), "contador").is_empty(), "it goes once");
    }

    #[test]
    fn a_name_is_never_given_twice_and_a_rename_keeps_the_key() {
        let t = tempfile::tempdir().unwrap();
        create(t.path(), "contador", "p", "", 1).unwrap();
        assert!(create(t.path(), "contador", "p", "", 2).is_err());
        let c = rename(t.path(), "contador", "finanzas").unwrap();
        assert_eq!((c.key.as_str(), c.name.as_str()), ("contador", "finanzas"));
        // The old name is still its key: nobody else takes it.
        assert!(create(t.path(), "contador", "p", "", 3).is_err());
        assert_eq!(by_name(t.path(), "finanzas").unwrap().key, "contador");
        create(t.path(), "casa", "p", "", 4).unwrap();
        assert!(rename(t.path(), "casa", "finanzas").is_err());
        assert!(rename(t.path(), "casa", "Casa").is_err());
    }

    #[test]
    fn principal_never_changes() {
        let t = tempfile::tempdir().unwrap();
        ensure_main(t.path(), 1).unwrap();
        ensure_main(t.path(), 2).unwrap();
        assert_eq!(list(t.path()).len(), 1, "made once");
        assert!(rename(t.path(), MAIN, "otro").is_err());
        assert!(archive(t.path(), MAIN, true).is_err());
        assert!(remove(t.path(), MAIN).is_err());
        assert!(create(t.path(), MAIN, "p", "", 3).is_err());
    }

    #[test]
    fn archived_keeps_everything_and_removed_goes() {
        let t = tempfile::tempdir().unwrap();
        create(t.path(), "contador", "p", "brief", 1).unwrap();
        let c = archive(t.path(), "contador", true).unwrap();
        assert!(c.archived && c.notes == ["brief"]);
        assert!(!archive(t.path(), "contador", false).unwrap().archived);
        remove(t.path(), "contador").unwrap();
        assert!(get(t.path(), "contador").is_none());
        assert!(remove(t.path(), "contador").is_err());
    }

    #[test]
    fn the_limits_hold() {
        let t = tempfile::tempdir().unwrap();
        assert!(create(t.path(), "a", "two\nlines", "", 1).is_err());
        // The person may leave the purpose out (their own channel); never two lines.
        assert_eq!(create(t.path(), "b", " ", "", 1).unwrap().purpose, "");
        assert!(create(t.path(), "c", "\r", "", 1).is_err());
        remove(t.path(), "b").unwrap();
        assert!(create(t.path(), "a", &"p".repeat(MAX_PURPOSE + 1), "", 1).is_err());
        assert!(create(t.path(), "a", "p", &"b".repeat(MAX_NOTE + 1), 1).is_err());
        create(t.path(), "a", "p", "", 1).unwrap();
        for i in 0..MAX_WAITING_NOTES {
            push_note(t.path(), "a", &format!("n{i}")).unwrap();
        }
        assert!(push_note(t.path(), "a", "one more").is_err());
        for i in 2..MAX_OPEN {
            create(t.path(), &format!("c{i}"), "p", "", 1).unwrap();
        }
        assert!(create(t.path(), "full", "p", "", 1).is_err());
        archive(t.path(), "c2", true).unwrap();
        create(t.path(), "full", "p", "", 1).unwrap();
    }
}
