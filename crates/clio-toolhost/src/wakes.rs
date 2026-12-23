//! Wakes: one-shot reminders Clio sets for herself, kept in `<data>/wakes/`.
//!
//! A wake belongs to the conversation (`run`) that set it, carries a handoff note, and fires
//! once. Each is `<id>.json` (0600, written whole through a temporary file and `rename`);
//! every change runs under `.lock`. Firing is a claim: `<id>.fired`, made with `create_new` while
//! the wake is still `Waiting`, so two processes that see the same due wake cannot both run it.
//! The claim names its process: one that died without settling is found by `reap_stale`, and
//! its wake is dropped, never fired again.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Wakes waiting, in one conversation.
pub const MAX_WAITING_WAKES: usize = 8;
/// Wakes made in the last 24 hours, on the machine (cancelled and fired ones count).
pub const MAX_SET_PER_DAY: usize = 12;
/// Notes sent to channels (`Wake::from`, S-90) in a rolling day, on the machine: their own budget.
pub const MAX_NOTES_PER_DAY: usize = 24;
/// The soonest a wake may be set for.
pub const MIN_LEAD_MS: i64 = 60_000;
/// The farthest: thirty days.
pub const MAX_HORIZON_MS: i64 = 30 * DAY_MS;
/// The note's length, in characters.
pub const MAX_NOTE: usize = 2048;
/// Wakes in a row since the person last wrote: a wake set in a turn a wake of chain 4 started
/// is refused.
pub const MAX_CHAIN: u8 = 4;
/// Wakes one turn Clio started by herself may set.
pub const MAX_SET_PER_OWN_TURN: u8 = 2;
/// A settled wake stays this long before `purge` takes it.
const KEEP_MS: i64 = 7 * DAY_MS;
const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WakeState {
    Waiting,
    Fired { at_ms: i64 },
    Dropped { why: String },
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wake {
    /// `w<n>`, given by `set`.
    pub id: String,
    pub name: String,
    /// The conversation it belongs to: the key every lookup filters on.
    pub run: String,
    /// The session that set it, for display.
    pub session: String,
    pub at_ms: i64,
    pub until_ms: Option<i64>,
    pub note: String,
    pub created_ms: i64,
    pub chain: u8,
    pub state: WakeState,
    /// A note another channel left (`channel_send`, S-90): the channel it came from. It runs at
    /// once and is read as that channel's note, never as Clio's own wake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// Who holds a claim: a process, told from a later one that got its pid, and its boot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claimant {
    pub pid: u32,
    pub pid_start: u64,
    pub boot: Option<String>,
}

/// When a wake is for, as an instant: exactly one of `at` (`YYYY-MM-DDTHH:MM`, local time) and
/// `r#in` (`15m`, `6h`, `1d`: one minute to thirty days from `now_ms`), and not in the past.
/// `offset_at(utc_ms)` is the local time's seconds from UTC at that instant: the written time
/// is read with the offset of its own day, not today's (summer time may sit between).
pub fn when(
    at: Option<&str>,
    r#in: Option<&str>,
    now_ms: i64,
    offset_at: &dyn Fn(i64) -> i64,
) -> Result<i64, String> {
    let t = match (at, r#in) {
        (Some(a), None) => local_time(a, offset_at)?,
        (None, Some(i)) => now_ms + lead_ms(i)?,
        _ => return Err("give exactly one of `at` and `in`".into()),
    };
    if t <= now_ms {
        return Err(format!("{} has already passed", at.unwrap_or("that time")));
    }
    Ok(t)
}

/// `15m`, `6h` or `1d`: a whole number and a unit, from a minute to thirty days. (Not the
/// services' reader, which stops at five minutes.)
fn lead_ms(s: &str) -> Result<i64, String> {
    let bad = || format!("«{s}» is not a wait: write a whole number and m, h or d (1m to 30d)");
    if !s.is_ascii() || s.len() < 2 {
        return Err(bad());
    }
    let (n, unit) = s.split_at(s.len() - 1);
    if n.len() > 6 || n.starts_with('0') || !n.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let unit = match unit {
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => DAY_MS,
        _ => return Err(bad()),
    };
    let ms = n.parse::<i64>().map_err(|_| bad())? * unit;
    if (MIN_LEAD_MS..=MAX_HORIZON_MS).contains(&ms) {
        Ok(ms)
    } else {
        Err(bad())
    }
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn days_in(y: i64, m: i64) -> i64 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `YYYY-MM-DDTHH:MM` in local time, as an instant. A time the clocks repeat (they go back)
/// is the first one; a time they skip (they go forward) is read with the offset from before
/// the change, which lands just after the gap.
fn local_time(at: &str, offset_at: &dyn Fn(i64) -> i64) -> Result<i64, String> {
    let bad = || format!("«{at}» is not a time: write it as YYYY-MM-DDTHH:MM, local time");
    let b = at.as_bytes();
    if !at.is_ascii() || b.len() != 16 || (b[4], b[7], b[10], b[13]) != (b'-', b'-', b'T', b':') {
        return Err(bad());
    }
    let num = |r: std::ops::Range<usize>| -> Result<i64, String> {
        let s = &at[r];
        if s.bytes().all(|c| c.is_ascii_digit()) {
            s.parse().map_err(|_| bad())
        } else {
            Err(bad())
        }
    };
    let (y, mo, d, h, mi) = (
        num(0..4)?,
        num(5..7)?,
        num(8..10)?,
        num(11..13)?,
        num(14..16)?,
    );
    if !(1..=12).contains(&mo) || !(1..=days_in(y, mo)).contains(&d) || h > 23 || mi > 59 {
        return Err(bad());
    }
    let l = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60;
    let (before, after) = (
        offset_at((l - 86_400) * 1000),
        offset_at((l + 86_400) * 1000),
    );
    let first = [before, after]
        .into_iter()
        .filter(|&o| offset_at((l - o) * 1000) == o)
        .map(|o| l - o)
        .min();
    Ok(first.unwrap_or(l - before) * 1000)
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix('w')
        .is_some_and(|n| (1..=9).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
}

fn valid_name(n: &str) -> bool {
    (1..=40).contains(&n.len())
        && n.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The store's lock, held while the guard lives. Made (0700) on first use.
fn lock(root: &Path) -> Result<fs::File, String> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)
        .map_err(|e| format!("wakes: {e}"))?;
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(root.join(".lock"))
        .map_err(|e| format!("wakes: {e}"))?;
    rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|e| format!("wakes: {e}"))?;
    Ok(f)
}

fn json_of(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.json"))
}

fn fired_of(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.fired"))
}

/// `text` in `path`, 0600, in one piece.
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&tmp, path))
        .map_err(|e| format!("wakes: {e}"))
}

fn save(root: &Path, w: &Wake) -> Result<(), String> {
    let text = serde_json::to_string_pretty(w).map_err(|e| format!("wakes: {e}"))?;
    write_private(&json_of(root, &w.id), &text)
}

/// The name's shape and the note's length: what costs nothing to check, so a caller does it
/// before anything dear.
pub fn check_text(name: &str, note: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err("a wake's name is 1 to 40 of a-z, 0-9 and «-»".into());
    }
    if note.trim().is_empty() {
        return Err("a wake needs a note: what to do, and why".into());
    }
    if note.chars().count() > MAX_NOTE {
        return Err(format!("the note is over {MAX_NOTE} characters"));
    }
    Ok(())
}

/// A new wake: the limits applied, an id given (`w<n>`, never one used before), kept.
/// `w.id`, `w.created_ms` and `w.state` are set here.
pub fn set(root: &Path, mut w: Wake, now_ms: i64) -> Result<Wake, String> {
    check_text(&w.name, &w.note)?;
    if w.run.is_empty() {
        return Err("a wake belongs to a conversation".into());
    }
    let lead = w.at_ms - now_ms;
    // A channel's note runs now: it is not a wake for later.
    if w.from.is_some() && lead != 0 {
        return Err("a channel's note runs now".into());
    }
    if lead < MIN_LEAD_MS && w.from.is_none() {
        return Err("a wake is for a minute from now at the soonest".into());
    }
    if lead > MAX_HORIZON_MS {
        return Err("a wake is for thirty days from now at the latest".into());
    }
    if w.until_ms.is_some_and(|u| u <= w.at_ms) {
        return Err("`until` must be later than `at`".into());
    }
    if w.until_ms.is_some_and(|u| u > w.at_ms + MAX_HORIZON_MS) {
        return Err("`until` is at most thirty days after `at`".into());
    }
    let _guard = lock(root)?;
    let all = list(root);
    let waiting = all
        .iter()
        .filter(|o| o.run == w.run && o.state == WakeState::Waiting)
        .count();
    if waiting >= MAX_WAITING_WAKES {
        return Err(format!(
            "this conversation already has {MAX_WAITING_WAKES} wakes waiting"
        ));
    }
    // A rolling day; one made "in the future" (a clock put back) counts too.
    // Notes are the person's asks, not Clio's own wakes: they take none of these places.
    let (cap, what) = if w.from.is_none() {
        (MAX_SET_PER_DAY, "wakes were set")
    } else {
        (MAX_NOTES_PER_DAY, "notes were sent to channels")
    };
    if all
        .iter()
        .filter(|o| o.from.is_none() == w.from.is_none() && o.created_ms > now_ms - DAY_MS)
        .count()
        >= cap
    {
        return Err(format!("{cap} {what} in the last day: no more today"));
    }
    let last = all.iter().filter_map(|o| number(&o.id)).max().unwrap_or(0);
    let counter = fs::read_to_string(root.join("next"))
        .ok()
        .and_then(|t| t.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let n = counter.max(last + 1);
    // The counter first: a crash between the two loses an id, never reuses one.
    write_private(&root.join("next"), &(n + 1).to_string())?;
    w.id = format!("w{n}");
    w.created_ms = now_ms;
    w.state = WakeState::Waiting;
    save(root, &w)?;
    Ok(w)
}

fn number(id: &str) -> Option<u64> {
    id.strip_prefix('w')?.parse().ok()
}

/// Every wake, oldest id first.
pub fn list(root: &Path) -> Vec<Wake> {
    let mut all: Vec<Wake> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let id = name.strip_suffix(".json")?;
            valid_id(id).then(|| get(root, id)).flatten()
        })
        .collect();
    all.sort_by_key(|w| number(&w.id));
    all
}

pub fn get(root: &Path, id: &str) -> Option<Wake> {
    if !valid_id(id) {
        return None;
    }
    let w: Wake = serde_json::from_str(&fs::read_to_string(json_of(root, id)).ok()?).ok()?;
    (w.id == id).then_some(w)
}

/// The wake, still `Waiting` and not claimed: what a change may act on. Held under the lock.
fn open(root: &Path, id: &str) -> Result<Wake, String> {
    let w = get(root, id).ok_or_else(|| format!("there is no wake «{id}»"))?;
    if w.state != WakeState::Waiting {
        return Err(format!("wake «{id}» is not waiting"));
    }
    Ok(w)
}

pub fn cancel(root: &Path, id: &str) -> Result<Wake, String> {
    let _guard = lock(root)?;
    let mut w = open(root, id)?;
    if fired_of(root, id).exists() {
        return Err(format!("wake «{id}» is firing now"));
    }
    w.state = WakeState::Cancelled;
    save(root, &w)?;
    crate::tasks::wake_settled(
        &crate::tasks::beside(root),
        id,
        &w.state,
        crate::host::now_ms(),
    );
    Ok(w)
}

/// A renewed conversation: the wakes still waiting in run `from` (not being fired) go on in run
/// `to`, set by its session `session`. How many moved.
pub fn rebind(root: &Path, from: &str, to: &str, session: &str) -> Result<usize, String> {
    let _guard = lock(root)?;
    let mut moved = 0;
    for mut w in list(root) {
        if w.run == from && w.state == WakeState::Waiting && !fired_of(root, &w.id).exists() {
            w.run = to.to_owned();
            w.session = session.to_owned();
            save(root, &w)?;
            moved += 1;
        }
    }
    // Its tasks too (S-89): a wake keeps its task by the wake's id, which does not change.
    crate::tasks::rebind(&crate::tasks::beside(root), from, to, crate::host::now_ms());
    Ok(moved)
}

/// The wakes whose time has come, not claimed: what a process may try to claim.
pub fn due(root: &Path, now_ms: i64) -> Vec<Wake> {
    list(root)
        .into_iter()
        .filter(|w| {
            w.state == WakeState::Waiting && w.at_ms <= now_ms && !fired_of(root, &w.id).exists()
        })
        .collect()
}

/// `true` only for the process that makes the claim, and only for a wake that still waits.
pub fn claim(root: &Path, id: &str) -> bool {
    claim_as(root, id, &me())
}

pub fn claim_as(root: &Path, id: &str, who: &Claimant) -> bool {
    let Ok(_guard) = lock(root) else {
        return false;
    };
    if open(root, id).is_err() {
        return false;
    }
    let Ok(text) = serde_json::to_string(who) else {
        return false;
    };
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(fired_of(root, id))
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .is_ok()
}

/// Gives the claim back (the wake waits again): only the process that made it can.
pub fn release(root: &Path, id: &str) -> bool {
    release_as(root, id, &me())
}

pub fn release_as(root: &Path, id: &str, who: &Claimant) -> bool {
    let Ok(_guard) = lock(root) else {
        return false;
    };
    let mine = valid_id(id)
        && claimant(root, id).as_ref() == Some(who)
        && get(root, id).is_some_and(|w| w.state == WakeState::Waiting);
    mine && fs::remove_file(fired_of(root, id)).is_ok()
}

fn claimant(root: &Path, id: &str) -> Option<Claimant> {
    serde_json::from_str(&fs::read_to_string(fired_of(root, id)).ok()?).ok()
}

/// A wake's end: from `Waiting` only, so a settled wake is never changed (nor fired again).
pub fn settle(root: &Path, id: &str, s: WakeState) -> Result<(), String> {
    settle_as(root, id, &me(), s)
}

/// `settle` for `who`: a wake somebody else claimed is theirs to settle, not anyone's; one nobody
/// claimed may be settled by any (a wake whose time passed is dropped by the look that finds it).
pub fn settle_as(root: &Path, id: &str, who: &Claimant, s: WakeState) -> Result<(), String> {
    if s == WakeState::Waiting {
        return Err("a wake is settled as fired, dropped or cancelled".into());
    }
    let _guard = lock(root)?;
    let mut w = open(root, id)?;
    if fired_of(root, id).exists() && claimant(root, id).as_ref() != Some(who) {
        return Err(format!("wake «{id}» is firing in another process"));
    }
    w.state = s;
    save(root, &w)?;
    // Its task goes on, or its history says why not (S-89).
    crate::tasks::wake_settled(
        &crate::tasks::beside(root),
        id,
        &w.state,
        crate::host::now_ms(),
    );
    Ok(())
}

pub fn alive(c: &Claimant) -> bool {
    (c.boot.is_none() || c.boot == crate::grant::boot_id()) && pid_start(c.pid) == Some(c.pid_start)
}

/// The start time of `pid` (`clio_core::sys::process_start`). `None`: no such process.
pub fn pid_start(pid: u32) -> Option<u64> {
    clio_core::sys::process_start(pid)
}

/// This process, as a claimant.
pub fn me() -> Claimant {
    let pid = std::process::id();
    Claimant {
        pid,
        pid_start: pid_start(pid).unwrap_or(0),
        boot: crate::grant::boot_id(),
    }
}

/// Why a wake whose claimant is gone is dropped.
pub const CUT: &str = "it was cut";

/// Wakes claimed by a process that is gone and never settled them (a crash, a stop, a closed
/// chat): each is dropped as «it was cut» and returned, for the caller to say so. It is never
/// fired again.
pub fn reap_stale(root: &Path) -> Vec<Wake> {
    reap_stale_with(root, &alive)
}

pub fn reap_stale_with(root: &Path, alive: &dyn Fn(&Claimant) -> bool) -> Vec<Wake> {
    let Ok(_guard) = lock(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for mut w in list(root) {
        let held = fired_of(root, &w.id).exists();
        // Nothing readable in the claim (a crash between making it and writing it): stale.
        if w.state == WakeState::Waiting
            && held
            && !claimant(root, &w.id).is_some_and(|c| alive(&c))
        {
            w.state = WakeState::Dropped { why: CUT.into() };
            if save(root, &w).is_ok() {
                out.push(w);
            }
        }
    }
    out
}

/// Takes the wakes that are not waiting and settled over a week ago, with their claims.
pub fn purge(root: &Path, now_ms: i64) {
    let Ok(_guard) = lock(root) else {
        return;
    };
    for w in list(root) {
        let settled = match w.state {
            WakeState::Waiting => continue,
            WakeState::Fired { at_ms } => at_ms,
            _ => w.at_ms,
        };
        if now_ms - settled > KEEP_MS {
            let _ = fs::remove_file(json_of(root, &w.id));
            let _ = fs::remove_file(fired_of(root, &w.id));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const NOW: i64 = 1_797_000_000_000; // 2026-12-11T14:40Z
    const H: i64 = 3_600_000;

    fn wake(run: &str, at_ms: i64) -> Wake {
        Wake {
            id: String::new(),
            name: "check-build".into(),
            run: run.into(),
            session: "s1".into(),
            at_ms,
            until_ms: None,
            note: "look at the build, then tell the person".into(),
            created_ms: 0,
            chain: 0,
            from: None,
            state: WakeState::Waiting,
        }
    }

    fn store() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("wakes");
        (t, root)
    }

    fn put(root: &Path, run: &str, at: i64, now: i64) -> Wake {
        set(root, wake(run, at), now).unwrap()
    }

    // S-82
    #[test]
    fn a_wake_is_kept_with_its_note_and_found_when_due() {
        let (_t, root) = store();
        // What `set` decides (id, time, state) it decides: the caller's are not kept.
        let mut given = wake("r1", NOW + H);
        given.id = "w77".into();
        given.created_ms = 5;
        given.state = WakeState::Cancelled;
        let w = set(&root, given, NOW).unwrap();
        assert_eq!(w.id, "w1");
        assert_eq!(w.created_ms, NOW);
        assert_eq!(w.state, WakeState::Waiting);
        let got = get(&root, "w1").unwrap();
        assert_eq!(got, w);
        assert_eq!(got.note, "look at the build, then tell the person");
        assert_eq!(list(&root), vec![w.clone()]);
        assert!(due(&root, NOW + H - 1).is_empty(), "not yet");
        assert_eq!(due(&root, NOW + H), vec![w]);
        let mode = fs::metadata(root.join("w1.json")).unwrap();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode.permissions()) & 0o777,
            0o600
        );
        // Ids go on growing, also after a wake is gone.
        cancel(&root, "w1").unwrap();
        assert_eq!(put(&root, "r1", NOW + H, NOW).id, "w2");
    }

    // S-82
    #[test]
    fn the_ninth_waiting_wake_of_a_conversation_is_refused() {
        let (_t, root) = store();
        for i in 0..MAX_WAITING_WAKES {
            put(&root, "r1", NOW + H + i as i64, NOW);
        }
        let e = set(&root, wake("r1", NOW + H), NOW).unwrap_err();
        assert!(e.contains('8'), "{e}");
        // Another conversation has its own eight.
        put(&root, "r2", NOW + H, NOW);
        // A cancelled one no longer waits: its place is free again.
        cancel(&root, "w1").unwrap();
        put(&root, "r1", NOW + H, NOW);
        assert_eq!(list(&root).len(), 10);
    }

    // S-82
    #[test]
    fn the_thirteenth_of_the_day_is_refused() {
        let (_t, root) = store();
        // Twelve in the day, over several conversations; cancelled and fired ones count.
        for i in 0..MAX_SET_PER_DAY {
            let w = put(&root, &format!("r{i}"), NOW + H, NOW + i as i64);
            match i {
                0 => drop(cancel(&root, &w.id).unwrap()),
                1 => settle(&root, &w.id, WakeState::Fired { at_ms: NOW }).unwrap(),
                _ => {}
            }
        }
        let e = set(&root, wake("fresh", NOW + H), NOW + 100).unwrap_err();
        assert!(e.contains("12"), "{e}");
        // A rolling day: 24 hours after the first, there is room for one.
        let later = NOW + DAY_MS;
        assert!(set(&root, wake("fresh", later + H), later).is_ok());
        assert!(
            set(&root, wake("fresh", later + H), later).is_err(),
            "the second is still inside the day"
        );
        // The wake set the day before no longer counts, but a set in the future (a clock put
        // back) does count: the budget never opens by turning the clock back.
        let back = NOW - DAY_MS;
        assert!(set(&root, wake("fresh", back + H), back).is_err());
        // S-90: a channel's note runs now and takes none of the wakes' places: it has its own
        // budget, which the wakes do not use.
        let note = |run: &str, at: i64| Wake {
            from: Some("principal".into()),
            ..wake(run, at)
        };
        assert!(set(&root, note("n", later + H), later).is_err(), "only now");
        for i in 0..MAX_NOTES_PER_DAY {
            set(&root, note(&format!("n{i}"), later), later).unwrap();
        }
        let e = set(&root, note("n", later), later).unwrap_err();
        assert!(e.contains("24 notes"), "{e}");
    }

    // S-82
    #[test]
    fn a_wake_sooner_than_a_minute_or_later_than_thirty_days_is_refused() {
        let (_t, root) = store();
        assert!(set(&root, wake("r", NOW + MIN_LEAD_MS - 1), NOW).is_err());
        assert!(set(&root, wake("r", NOW - H), NOW).is_err());
        assert!(set(&root, wake("r", NOW + MIN_LEAD_MS), NOW).is_ok());
        assert!(set(&root, wake("r", NOW + MAX_HORIZON_MS), NOW).is_ok());
        assert!(set(&root, wake("r", NOW + MAX_HORIZON_MS + 1), NOW).is_err());
        assert_eq!(list(&root).len(), 2, "a refused wake leaves nothing");
    }

    // S-82
    #[test]
    fn a_note_over_2048_characters_or_a_bad_name_is_refused() {
        let (_t, root) = store();
        let mut w = wake("r", NOW + H);
        // Characters, not bytes: 2048 of a two-byte letter pass, one more does not.
        w.note = "é".repeat(MAX_NOTE);
        assert!(set(&root, w.clone(), NOW).is_ok());
        w.note = "é".repeat(MAX_NOTE + 1);
        assert!(set(&root, w.clone(), NOW).is_err());
        w.note = "  ".into();
        assert!(set(&root, w.clone(), NOW).is_err(), "an empty note");
        w.note = "ok".into();
        for bad in [
            "",
            "Upper",
            "has space",
            "under_score",
            "../x",
            &"a".repeat(41),
            "é",
        ] {
            w.name = bad.into();
            assert!(set(&root, w.clone(), NOW).is_err(), "{bad:?}");
        }
        for good in ["a", "9", "check-build-2", &"a".repeat(40)] {
            w.name = good.into();
            assert!(set(&root, w.clone(), NOW).is_ok(), "{good:?}");
        }
        w.name = "x".into();
        w.run = String::new();
        assert!(set(&root, w, NOW).is_err(), "no conversation");
    }

    // S-82
    #[test]
    fn until_must_follow_at() {
        let (_t, root) = store();
        let mut w = wake("r", NOW + H);
        w.until_ms = Some(NOW + H);
        assert!(set(&root, w.clone(), NOW).is_err(), "until == at");
        w.until_ms = Some(NOW + H - 1);
        assert!(set(&root, w.clone(), NOW).is_err());
        w.until_ms = Some(NOW + H + 1);
        assert_eq!(set(&root, w, NOW).unwrap().until_ms, Some(NOW + H + 1));
    }

    // S-82: `until` is no farther than thirty days after `at`.
    #[test]
    fn until_is_at_most_thirty_days_after_at() {
        let (_t, root) = store();
        let mut w = wake("r", NOW + H);
        w.until_ms = Some(NOW + H + MAX_HORIZON_MS + 1);
        assert!(set(&root, w.clone(), NOW).is_err());
        w.until_ms = Some(NOW + H + MAX_HORIZON_MS);
        assert!(set(&root, w, NOW).is_ok());
    }

    fn est(_: i64) -> i64 {
        -5 * 3600
    }

    // S-82
    #[test]
    fn when_reads_local_time_and_durations() {
        let now = 1_797_000_000_000;
        // 13:45 local at -5 h is 18:45 UTC.
        assert_eq!(
            when(Some("2026-12-11T13:45"), None, now, &est),
            Ok(1_797_014_700_000)
        );
        assert_eq!(when(None, Some("45m"), now, &est), Ok(now + 45 * 60_000));
        assert_eq!(when(None, Some("6h"), now, &est), Ok(now + 6 * H));
        assert_eq!(when(None, Some("1d"), now, &est), Ok(now + DAY_MS));
        assert_eq!(when(None, Some("30d"), now, &est), Ok(now + 30 * DAY_MS));
        assert_eq!(when(None, Some("1m"), now, &est), Ok(now + 60_000));
        // Both or neither.
        assert!(when(Some("2026-12-11T13:45"), Some("45m"), now, &est).is_err());
        assert!(when(None, None, now, &est).is_err());
        // In the past (or right now).
        assert!(when(Some("2026-12-11T09:40"), None, now, &est).is_err());
        assert!(when(Some("2026-12-11T09:39"), None, now, &est).is_err());
        assert!(when(Some("2026-12-11T09:41"), None, now, &est).is_ok());
        // Durations: whole numbers of m, h, d, from a minute to thirty days.
        for bad in [
            "0m", "0d", "31d", "721h", "43201m", "45", "m", "", "4.5h", "-5m", "5 m", "5s", "1w",
            "+5m", "1234567m", "05m",
        ] {
            assert!(when(None, Some(bad), now, &est).is_err(), "{bad:?}");
        }
        // The written time must be a real one in the written shape.
        for bad in [
            "2026-12-11 13:45",
            "2026-12-11T13:45:00",
            "2026-12-11T13:45Z",
            "2026-12-11",
            "13:45",
            "2026-13-01T10:00",
            "2026-00-10T10:00",
            "2026-02-30T10:00",
            "2027-02-29T10:00",
            "2026-12-32T10:00",
            "2026-12-00T10:00",
            "2026-12-11T24:00",
            "2026-12-11T10:60",
            "26-12-11T10:00",
            "2026-1-11T10:00",
            "+026-12-11T10:00",
            "2026-12-11T1:45",
        ] {
            assert!(when(Some(bad), None, now, &est).is_err(), "{bad:?}");
        }
        // Leap days: every fourth year, not the centuries, except every fourth century.
        assert!(when(Some("2028-02-29T10:00"), None, now, &est).is_ok());
        assert!(when(Some("2100-02-29T10:00"), None, now, &est).is_err());
        assert!(when(Some("2400-02-29T10:00"), None, now, &est).is_ok());
    }

    // New York, 2026: summer time from 03-08 07:00Z to 11-01 06:00Z.
    fn ny(t_ms: i64) -> i64 {
        if (1_772_953_200_000..1_793_512_800_000).contains(&t_ms) {
            -4 * 3600
        } else {
            -5 * 3600
        }
    }

    // S-82
    #[test]
    fn when_uses_the_offset_of_the_target_day_not_of_today() {
        // Now is in winter (-5 h); 13:45 a day after the change is in summer (-4 h).
        let now = 1_772_900_000_000; // 2026-03-07T16:13Z
        assert_eq!(
            when(Some("2026-03-07T13:45"), None, now - 4 * H, &ny),
            Ok(1_772_909_100_000)
        );
        assert_eq!(
            when(Some("2026-03-08T13:45"), None, now, &ny),
            Ok(1_772_991_900_000)
        );
        // "tomorrow at 13:45" is an hour earlier in UTC than "today at 13:45".
        assert_eq!(1_772_909_100_000 + DAY_MS - 1_772_991_900_000, H);
    }

    // S-82
    #[test]
    fn a_time_the_clocks_skip_runs_just_after_the_gap() {
        // 2026-03-08 02:30 does not exist in New York: the clocks go from 02:00 to 03:00.
        // It runs when the clock reads 03:30 (07:30Z), an hour on from the written time, and
        // a minute before 02:00 and the first minute after 03:00 are plain times.
        let now = 1_772_900_000_000;
        assert_eq!(
            when(Some("2026-03-08T02:30"), None, now, &ny),
            Ok(1_772_955_000_000)
        );
        assert_eq!(
            when(Some("2026-03-08T01:59"), None, now, &ny),
            Ok(1_772_953_140_000)
        );
        assert_eq!(
            when(Some("2026-03-08T03:00"), None, now, &ny),
            Ok(1_772_953_200_000)
        );
    }

    // S-82
    #[test]
    fn a_time_the_clocks_repeat_runs_the_first_time() {
        // 2026-11-01 01:30 happens twice in New York: 05:30Z (summer) and 06:30Z (winter).
        let now = 1_793_000_000_000;
        assert_eq!(
            when(Some("2026-11-01T01:30"), None, now, &ny),
            Ok(1_793_511_000_000)
        );
        // Either side of the repeat is single.
        assert_eq!(
            when(Some("2026-11-01T00:59"), None, now, &ny),
            Ok(1_793_509_140_000)
        );
        assert_eq!(
            when(Some("2026-11-01T02:00"), None, now, &ny),
            Ok(1_793_516_400_000)
        );
    }

    // S-82
    #[test]
    fn only_the_first_claim_wins() {
        let (_t, root) = store();
        put(&root, "r", NOW + H, NOW);
        assert!(claim(&root, "w1"));
        assert!(!claim(&root, "w1"));
        // Not a wake, not waiting, not an id.
        assert!(!claim(&root, "w9"));
        assert!(!claim(&root, ".."));
        put(&root, "r", NOW + H, NOW);
        cancel(&root, "w2").unwrap();
        assert!(!claim(&root, "w2"), "a cancelled wake is not claimed");
        assert!(!root.join("w2.fired").exists());
    }

    // A renewed conversation: its waiting wakes go on in the new run, set by its session; one
    // being fired, one settled and another conversation's stay where they are.
    #[test]
    fn a_renewed_conversation_takes_its_waiting_wakes_along() {
        let (_t, root) = store();
        for run in ["old", "old", "old", "old", "other"] {
            put(&root, run, NOW + H, NOW);
        }
        assert!(claim(&root, "w2"));
        cancel(&root, "w3").unwrap();
        // Its tasks go along, the one a wake holds still held by it; a closed one stays.
        let tasks = crate::tasks::beside(&root);
        crate::tasks::hold_for_wake(&tasks, None, ("w1", "x"), "old", NOW + H, NOW).unwrap();
        crate::tasks::hold_for_wake(&tasks, None, ("w4", "y"), "old", NOW + H, NOW).unwrap();
        crate::tasks::close(&tasks, "t2", "done", NOW).unwrap();
        assert_eq!(rebind(&root, "old", "new", "s2"), Ok(2));
        let task = |id: &str| crate::tasks::get(&tasks, id).unwrap();
        assert_eq!(
            (task("t1").run.as_str(), task("t1").wake.as_deref()),
            ("new", Some("w1"))
        );
        assert_eq!(task("t2").run, "old");
        let at = |id: &str| {
            let w = get(&root, id).unwrap();
            (w.run, w.session)
        };
        assert_eq!(at("w1"), ("new".into(), "s2".into()));
        assert_eq!(at("w4"), ("new".into(), "s2".into()));
        assert_eq!(at("w2").0, "old", "being fired");
        assert_eq!(at("w3").0, "old", "settled");
        assert_eq!(at("w5").0, "other");
        assert_eq!(rebind(&root, "old", "new", "s2"), Ok(0));
    }

    // S-82
    #[test]
    fn a_claimed_wake_is_not_due_and_releasing_gives_it_back() {
        let (_t, root) = store();
        let w = put(&root, "r", NOW + H, NOW);
        let other = Claimant {
            pid: 1,
            pid_start: 1,
            boot: None,
        };
        assert!(claim(&root, "w1"));
        assert!(due(&root, NOW + 2 * H).is_empty());
        assert!(cancel(&root, "w1").is_err(), "it is firing now");
        // Only the claimant lets go.
        assert!(!release_as(&root, "w1", &other));
        assert!(due(&root, NOW + 2 * H).is_empty());
        assert!(!claim_as(&root, "w1", &other));
        assert!(release(&root, "w1"));
        assert!(!release(&root, "w1"), "nothing left to release");
        assert_eq!(due(&root, NOW + 2 * H), vec![w]);
        assert!(claim_as(&root, "w1", &other), "free again");
    }

    // S-82
    #[test]
    fn only_the_claimant_settles_a_claimed_wake() {
        let (_t, root) = store();
        put(&root, "r", NOW + H, NOW);
        let other = Claimant {
            pid: 1,
            pid_start: 1,
            boot: None,
        };
        assert!(claim_as(&root, "w1", &other));
        // A process that does not hold the claim (a look that found the wake due a moment before)
        // cannot drop or fire it under the one that does.
        let drop_it = WakeState::Dropped { why: "x".into() };
        assert!(settle(&root, "w1", drop_it.clone()).is_err());
        assert!(settle(&root, "w1", WakeState::Fired { at_ms: NOW }).is_err());
        assert_eq!(get(&root, "w1").unwrap().state, WakeState::Waiting);
        settle_as(&root, "w1", &other, drop_it.clone()).unwrap();
        assert_eq!(get(&root, "w1").unwrap().state, drop_it);
        // Nobody holding it: anyone may settle it (a wake whose time passed is dropped unclaimed).
        put(&root, "r", NOW + H, NOW);
        settle(&root, "w2", WakeState::Cancelled).unwrap();
    }

    // S-82
    #[test]
    fn a_clock_set_back_never_fires_a_wake_twice() {
        let (_t, root) = store();
        put(&root, "r", NOW + H, NOW);
        // It is claimed but not settled yet, and the clock goes back before it was due: it is
        // not due, and nobody else can claim it.
        assert!(claim(&root, "w1"));
        assert!(due(&root, NOW).is_empty());
        assert!(!claim(&root, "w1"));
        // Settled, it stays settled, whatever `now` says and whoever asks.
        settle(&root, "w1", WakeState::Fired { at_ms: NOW + H }).unwrap();
        for now in [NOW, NOW + H, NOW + 10 * H] {
            assert!(due(&root, now).is_empty());
        }
        assert!(!claim(&root, "w1"));
        assert!(get(&root, "w1").unwrap().state == WakeState::Fired { at_ms: NOW + H });
        // Even a claim that was let go cannot fire it again: it is not waiting.
        release(&root, "w1");
        assert!(!claim(&root, "w1"));
        assert!(due(&root, NOW + 10 * H).is_empty());
    }

    // S-82
    #[test]
    fn a_wake_settles_once_from_waiting() {
        let (_t, root) = store();
        put(&root, "r", NOW + H, NOW);
        assert!(settle(&root, "w1", WakeState::Waiting).is_err());
        settle(
            &root,
            "w1",
            WakeState::Dropped {
                why: "it was cut".into(),
            },
        )
        .unwrap();
        assert!(settle(&root, "w1", WakeState::Fired { at_ms: NOW }).is_err());
        assert!(cancel(&root, "w1").is_err());
        assert_eq!(
            get(&root, "w1").unwrap().state,
            WakeState::Dropped {
                why: "it was cut".into()
            }
        );
        // Settled without a claim, it is not due either.
        assert!(due(&root, NOW + 10 * H).is_empty());
        assert!(settle(&root, "w7", WakeState::Cancelled).is_err());
        assert!(settle(&root, "../w1", WakeState::Cancelled).is_err());
        assert!(get(&root, "..").is_none());
        assert!(get(&root, "w1/../w1").is_none());
        // An id is never a path: a wake file outside the store, reached through a folder.
        let mut out = wake("r", NOW);
        out.id = "w/../out".into();
        fs::write(root.join("out.json"), serde_json::to_string(&out).unwrap()).unwrap();
        fs::create_dir(root.join("w")).unwrap();
        assert!(get(&root, "w/../out").is_none());
        assert!(cancel(&root, "w1x").is_err());
    }

    // S-82
    #[test]
    fn a_claim_whose_process_is_gone_drops_the_wake_and_never_fires_it() {
        let (_t, root) = store();
        for _ in 0..5 {
            put(&root, "r", NOW + H, NOW);
        }
        // w4 is not claimed at all: it is just waiting. w1: the claimant is this very process, alive. w2: a pid that is not the one that
        // claimed (its start time differs). w3: another boot.
        assert!(claim(&root, "w1"));
        let dead = Claimant {
            pid_start: me().pid_start + 1,
            ..me()
        };
        assert!(claim_as(&root, "w2", &dead));
        let other_boot = Claimant {
            boot: Some("not-this-boot".into()),
            ..me()
        };
        assert!(claim_as(&root, "w3", &other_boot));
        let reaped = reap_stale(&root);
        let ids: Vec<_> = reaped.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, ["w2", "w3"]);
        for id in ["w2", "w3"] {
            let w = get(&root, id).unwrap();
            assert_eq!(
                w.state,
                WakeState::Dropped {
                    why: "it was cut".into()
                }
            );
            assert!(!claim(&root, id));
        }
        assert_eq!(get(&root, "w1").unwrap().state, WakeState::Waiting, "alive");
        assert_eq!(get(&root, "w4").unwrap().state, WakeState::Waiting);
        let due_now: Vec<_> = due(&root, NOW + 2 * H).into_iter().map(|w| w.id).collect();
        assert_eq!(due_now, ["w4", "w5"], "w1 is still claimed");
        // The ones that were reaped do not come back.
        assert!(reap_stale(&root).is_empty());
        // A settled wake keeps its claim for good (the proof it fired).
        settle(&root, "w1", WakeState::Fired { at_ms: NOW + H }).unwrap();
        assert!(reap_stale_with(&root, &|_| false).is_empty());
        assert_eq!(
            get(&root, "w1").unwrap().state,
            WakeState::Fired { at_ms: NOW + H }
        );
        // A claim with nothing readable in it is stale too (a crash between create and write).
        fs::write(root.join("w5.fired"), "").unwrap();
        assert_eq!(reap_stale(&root).len(), 1);
        assert_eq!(get(&root, "w4").unwrap().state, WakeState::Waiting);
    }

    // S-82
    #[test]
    fn purge_takes_settled_wakes_after_a_week_with_their_claims_and_keeps_the_rest() {
        let (_t, root) = store();
        for i in 1..=5 {
            put(&root, "r", NOW + H, NOW + i);
        }
        assert!(claim(&root, "w1"));
        // w1 fired two days late: its week counts from when it fired, not from when it was due.
        let fired = NOW + H + 2 * DAY_MS;
        settle(&root, "w1", WakeState::Fired { at_ms: fired }).unwrap();
        cancel(&root, "w2").unwrap();
        settle(&root, "w3", WakeState::Dropped { why: "x".into() }).unwrap();
        // w4 still waits (long overdue), w5 is waiting and claimed.
        assert!(claim(&root, "w5"));
        purge(&root, NOW + H + KEEP_MS - 1);
        assert_eq!(list(&root).len(), 5, "not yet a week");
        purge(&root, NOW + H + KEEP_MS + 1);
        let left: Vec<_> = list(&root).into_iter().map(|w| w.id).collect();
        assert_eq!(
            left,
            ["w1", "w4", "w5"],
            "what waits, and the late one, are kept"
        );
        assert!(root.join("w1.fired").exists());
        purge(&root, fired + KEEP_MS + 1);
        let left: Vec<_> = list(&root).into_iter().map(|w| w.id).collect();
        assert_eq!(left, ["w4", "w5"], "what waits is kept");
        assert!(
            !root.join("w1.fired").exists(),
            "the claim goes with its wake"
        );
        assert!(root.join("w5.fired").exists());
        // No id is used again, even with the wakes gone.
        assert_eq!(put(&root, "r", NOW + 3 * H, NOW + 2 * H).id, "w6");
        // A clock put back purges nothing.
        settle(&root, "w6", WakeState::Cancelled).unwrap();
        purge(&root, 0);
        assert!(get(&root, "w6").is_some());
    }

    // S-82
    #[test]
    fn ids_never_come_back_even_when_the_counter_is_lost() {
        let (_t, root) = store();
        put(&root, "r", NOW + H, NOW);
        put(&root, "r", NOW + H, NOW);
        fs::remove_file(root.join("next")).unwrap();
        assert_eq!(put(&root, "r", NOW + H, NOW).id, "w3");
        // Nor when every wake is purged: the counter remembers.
        for id in ["w1", "w2", "w3"] {
            cancel(&root, id).unwrap();
        }
        purge(&root, NOW + 30 * DAY_MS);
        assert!(list(&root).is_empty());
        assert_eq!(
            put(&root, "r", NOW + 30 * DAY_MS + H, NOW + 30 * DAY_MS).id,
            "w4"
        );
    }

    // S-82
    #[test]
    fn two_threads_setting_at_once_take_different_ids_and_respect_the_cap() {
        let (_t, root) = store();
        let root = std::sync::Arc::new(root);
        // All of them start together, to give a missing lock its chance.
        let go = std::sync::Arc::new(std::sync::Barrier::new(12));
        let hs: Vec<_> = (0..12)
            .map(|_| {
                let (root, go) = (root.clone(), go.clone());
                std::thread::spawn(move || {
                    go.wait();
                    set(&root, wake("r", NOW + H), NOW).is_ok()
                })
            })
            .collect();
        let ok = hs
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|b| *b)
            .count();
        assert_eq!(ok, MAX_WAITING_WAKES);
        let mut ids: Vec<_> = list(&root).into_iter().map(|w| w.id).collect();
        ids.dedup();
        assert_eq!(ids.len(), MAX_WAITING_WAKES);
    }
}
