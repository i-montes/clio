//! `<run>/turn.json`: the mark a chat leaves while a turn runs, so a turn that a reboot cut can be
//! resumed. Gone when the turn ends in any normal way (end, Esc, error); left when the process
//! leaves by a signal or dies. The caller holds the session lock while it changes the mark.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, LazyLock};

use serde::{Deserialize, Serialize};

use super::{Res, io_err, now_ms, write_private};

const FILE: &str = "turn.json";

/// What a chat says of a turn that was cut and is not resumed by itself (a closed window, or one
/// something stops Clio from going on with): fixed words, nothing of the conversation.
pub const CUT_NOTE: &str = "this conversation was cut while Clio was working: say \"go on\"";

/// Set when this process leaves by a signal (or a dead terminal): the turn's mark must stay. The
/// SIGTERM/SIGHUP handlers set it themselves (`tui::run`): a shutdown that signals the whole
/// group kills Pi at the same moment, and the turn's thread must already see the flag when it
/// returns.
pub static LEAVING_BY_SIGNAL: LazyLock<Arc<AtomicBool>> = LazyLock::new(Arc::default);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnMark {
    pub started_ms: i64,
    pub boot: Option<String>,
    pub pid: u32,
    /// Field 22 of `/proc/<pid>/stat`: tells a reused pid from the process that wrote the mark.
    pub pid_start: u64,
    /// Who started the turn: `"person"` or `"clio"`.
    pub by: String,
    pub resumes: u8,
    /// Cut without a reboot: not resumed by itself.
    #[serde(default)]
    pub left: bool,
    /// A wake's turn (S-82): the wakes in a row that led to it, so a restart resumes it at that
    /// place in the chain, not at 0.
    #[serde(default)]
    pub chain: Option<u8>,
}

/// How a mark found on disk stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    Running,
    /// This boot, and the process is gone: the window closed or Clio fell.
    Orphan,
    /// Another boot: the machine restarted. The only one resumed by itself.
    Restart,
    Left,
}

/// The start time of `pid` (field 22 of its stat), read after the last `)`: the name before it
/// may hold spaces and parentheses.
pub fn pid_start(pid: u32) -> Option<u64> {
    start_of(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

fn start_of(stat: &str) -> Option<u64> {
    stat.rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

/// Writes the mark of a turn that begins now. A turn of the person's is a new start; Clio's own
/// turns keep counting: the count of the cut turn they go on from (its mark), or of her turn
/// before them in this session (`carried`, the session's own: that turn's mark went as it ended).
/// A wake's turn (`chain`: the wakes in a row that led to it, S-82) says so in the same write, so a
/// restart resumes it at its place in the chain; the person's own never has one.
pub fn write(run_dir: &Path, by: &str, carried: &AtomicU8, chain: Option<u8>) -> Res<()> {
    let resumes = if by == "person" {
        0
    } else {
        read(run_dir)
            .map_or(0, |m| m.resumes)
            .max(carried.load(Ordering::SeqCst))
    };
    carried.store(resumes, Ordering::SeqCst);
    let pid = std::process::id();
    save(
        run_dir,
        &TurnMark {
            started_ms: now_ms(),
            boot: clio_toolhost::grant::boot_id(),
            pid,
            pid_start: pid_start(pid).unwrap_or(0),
            by: by.to_owned(),
            resumes,
            left: false,
            chain: chain.filter(|_| by != "person"),
        },
    )
}

fn save(run_dir: &Path, m: &TurnMark) -> Res<()> {
    let tmp = run_dir.join(format!("{FILE}.tmp"));
    let json = serde_json::to_vec(m).map_err(|e| e.to_string())?;
    write_private(&tmp, &json)?;
    let to = run_dir.join(FILE);
    std::fs::rename(&tmp, &to).map_err(|e| io_err(&to, &e))
}

/// The mark, or `None` when there is none or it cannot be read (an unreadable mark is no mark).
pub fn read(run_dir: &Path) -> Option<TurnMark> {
    serde_json::from_slice(&std::fs::read(run_dir.join(FILE)).ok()?).ok()
}

pub fn clear(run_dir: &Path) {
    let _ = std::fs::remove_file(run_dir.join(FILE));
}

/// Counts one more resume and returns the count.
pub fn bump(run_dir: &Path) -> Res<u8> {
    let mut m = read(run_dir).ok_or("no turn mark")?;
    m.resumes = m.resumes.saturating_add(1);
    save(run_dir, &m)?;
    Ok(m.resumes)
}

/// Marks the turn as cut without a reboot.
pub fn set_left(run_dir: &Path) -> Res<()> {
    let mut m = read(run_dir).ok_or("no turn mark")?;
    m.left = true;
    save(run_dir, &m)
}

pub fn cut(m: &TurnMark) -> Cut {
    if m.left {
        return Cut::Left;
    }
    // Without a boot id on either side the boots cannot be told apart: only the process counts.
    if let (Some(a), Some(b)) = (&m.boot, clio_toolhost::grant::boot_id())
        && *a != b
    {
        return Cut::Restart;
    }
    match pid_start(m.pid) {
        Some(s) if s == m.pid_start => Cut::Running,
        _ => Cut::Orphan,
    }
}

/// Clears the mark when dropped, unless this process is leaving by a signal or panicking.
pub struct Marked<'a>(pub &'a Path);

impl Drop for Marked<'_> {
    fn drop(&mut self) {
        if !LEAVING_BY_SIGNAL.load(Ordering::SeqCst) && !std::thread::panicking() {
            clear(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    // The test names the brief asks for; the S-81 one that the rule coverage counts is in
    // `tests/pi_chat.rs`.
    #[test]
    fn a_turn_leaves_its_mark_only_while_it_runs() {
        let d = dir();
        assert!(read(d.path()).is_none());
        write(d.path(), "person", &Default::default(), None).unwrap();
        let m = read(d.path()).unwrap();
        assert_eq!(
            (m.by.as_str(), m.pid, m.resumes, m.left),
            ("person", std::process::id(), 0, false)
        );
        assert_eq!(crate::cli::mode(&d.path().join(FILE)), Some(0o600));
        clear(d.path());
        assert!(read(d.path()).is_none());
    }

    #[test]
    fn cut_tells_a_restart_from_a_closed_window() {
        let d = dir();
        write(d.path(), "clio", &Default::default(), None).unwrap();
        let mine = read(d.path()).unwrap();
        assert_eq!(cut(&mine), Cut::Running);
        let other_boot = TurnMark {
            boot: Some("not-this-boot".into()),
            ..mine.clone()
        };
        assert_eq!(cut(&other_boot), Cut::Restart);
        // Same boot, a pid nobody has.
        let gone = TurnMark {
            pid: u32::MAX - 1,
            ..mine.clone()
        };
        assert_eq!(cut(&gone), Cut::Orphan);
        // A live pid that is another process than the one that wrote the mark.
        let reused = TurnMark {
            pid_start: mine.pid_start + 1,
            ..mine.clone()
        };
        assert_eq!(cut(&reused), Cut::Orphan);
        let left = TurnMark {
            left: true,
            ..other_boot
        };
        assert_eq!(cut(&left), Cut::Left);
    }

    #[test]
    fn pid_start_survives_a_name_with_spaces_and_parens() {
        // The shape of /proc/<pid>/stat: field 22 is the 20th after the name's last ')'.
        let rest = "S 1 1 1 0 -1 4194560 100 0 0 0 0 0 0 0 20 0 1 0 777 1 2";
        assert_eq!(start_of(&format!("42 (a b) c) {rest}")), Some(777));
        assert_eq!(start_of("garbage"), None);
    }

    #[test]
    fn bump_counts_and_write_keeps_the_count() {
        let d = dir();
        assert!(bump(d.path()).is_err());
        write(d.path(), "clio", &Default::default(), None).unwrap();
        assert_eq!(bump(d.path()).unwrap(), 1);
        assert_eq!(bump(d.path()).unwrap(), 2);
        set_left(d.path()).unwrap();
        assert!(read(d.path()).unwrap().left);
        write(d.path(), "clio", &Default::default(), None).unwrap();
        let m = read(d.path()).unwrap();
        assert_eq!((m.resumes, m.left), (2, false));
        // The person's own message starts over.
        write(d.path(), "person", &Default::default(), None).unwrap();
        assert_eq!(read(d.path()).unwrap().resumes, 0);
    }

    // Clio's own turns carry the count of the cut turn they went on from, though each turn's mark
    // goes when it ends: a restart that cuts a later turn of hers finds it counted. The person's
    // words start over.
    #[test]
    fn her_own_turns_carry_the_count_after_the_mark_goes() {
        let d = dir();
        let carried = AtomicU8::new(0);
        write(d.path(), "clio", &Default::default(), None).unwrap();
        bump(d.path()).unwrap();
        write(d.path(), "clio", &carried, None).unwrap();
        clear(d.path());
        write(d.path(), "clio", &carried, None).unwrap();
        assert_eq!(read(d.path()).unwrap().resumes, 1);
        clear(d.path());
        write(d.path(), "person", &carried, None).unwrap();
        clear(d.path());
        write(d.path(), "clio", &carried, None).unwrap();
        assert_eq!(read(d.path()).unwrap().resumes, 0);
    }

    // S-82: a wake's turn carries its place in the chain of wakes in its mark, through the counts
    // that change it; any turn that begins anew starts without one, and an old mark has none.
    #[test]
    fn a_wake_turns_mark_keeps_its_chain() {
        let d = dir();
        write(d.path(), "clio", &Default::default(), Some(3)).unwrap();
        bump(d.path()).unwrap();
        set_left(d.path()).unwrap();
        assert_eq!(read(d.path()).unwrap().chain, Some(3));
        write(d.path(), "clio", &Default::default(), None).unwrap();
        assert_eq!(read(d.path()).unwrap().chain, None);
        clear(d.path());
        let old = r#"{"started_ms":1,"boot":null,"pid":1,"pid_start":0,"by":"clio","resumes":0}"#;
        std::fs::write(d.path().join(FILE), old).unwrap();
        assert_eq!(read(d.path()).unwrap().chain, None);
    }

    // S-82: the chain is written with the mark itself (one write: no crash can leave a wake's turn
    // with a mark that lacks it), and the person's own turn never has one.
    #[test]
    fn the_chain_goes_into_the_mark_with_its_first_write() {
        let d = dir();
        write(d.path(), "clio", &Default::default(), Some(3)).unwrap();
        assert_eq!(read(d.path()).unwrap().chain, Some(3));
        write(d.path(), "person", &Default::default(), Some(3)).unwrap();
        assert_eq!(read(d.path()).unwrap().chain, None);
    }

    #[test]
    fn an_unreadable_mark_is_no_mark() {
        let d = dir();
        std::fs::write(d.path().join(FILE), "{not json").unwrap();
        assert!(read(d.path()).is_none());
        std::fs::write(d.path().join(FILE), "").unwrap();
        assert!(read(d.path()).is_none());
        // A fresh write replaces it.
        write(d.path(), "clio", &Default::default(), None).unwrap();
        assert!(read(d.path()).is_some());
    }

    #[test]
    fn a_turn_that_ends_clears_its_mark_unless_the_process_leaves_by_a_signal() {
        let d = dir();
        write(d.path(), "clio", &Default::default(), None).unwrap();
        drop(Marked(d.path()));
        assert!(read(d.path()).is_none());
        write(d.path(), "clio", &Default::default(), None).unwrap();
        LEAVING_BY_SIGNAL.store(true, Ordering::SeqCst);
        drop(Marked(d.path()));
        LEAVING_BY_SIGNAL.store(false, Ordering::SeqCst);
        assert!(read(d.path()).is_some());
    }

    #[test]
    fn a_panicking_turn_keeps_its_mark() {
        let d = dir();
        write(d.path(), "clio", &Default::default(), None).unwrap();
        let p = d.path().to_owned();
        let r = std::thread::spawn(move || {
            let _m = Marked(&p);
            panic!("a turn that panics");
        })
        .join();
        assert!(r.is_err());
        assert!(read(d.path()).is_some());
    }
}
