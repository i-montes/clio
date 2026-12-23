//! What the judge did not answer for at the door, read later (S-72; the design of 2026-11-28,
//! "marks that end"). The door gives the judge 5 s for a whole text and hands the text to the
//! model either way; a judge on a CPU reads one window at a time and misses that for a text of a
//! few windows. So a chat's host keeps each such text (`<run_dir>/unjudged/`), and one reader
//! thread of the session's service finishes judging them the patient way (`verdict_paced`). Read
//! clean, the conversation's `unjudged` mark ends. With orders in it, the flag comes late: the
//! model read it already, the conversation is `suspect` and `late`, and only a fresh session
//! ends that (Clio opens it by herself, with only the person's words).

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::host::{now_ms, private_dir};
use crate::judge::{PACE, ToJudge, UNJUDGED, verdict_paced};
use crate::{MemoryPort, TextVerdict, ToolHost, lock};

/// Texts kept for the judge's later reading, at most; past it not everything is kept (`over`),
/// and the judge can no longer settle the conversation's mark.
pub(crate) const KEEP_TEXTS: usize = 32;
/// Their bytes together, at most.
pub(crate) const KEEP_BYTES: u64 = 2 << 20;
/// How long an act held by `unjudged` waits for the reader: less than the guard waits for an op.
const WAIT: Duration = Duration::from_secs(10);
/// The mark beside `suspect` when it came from another agent's instruction file that hides what
/// it asks to run (S-77): a list's flag, on a file Clio read under a notice.
pub const CONCEALS: &str = "conceals";
/// The mark a flag found late leaves beside `suspect` (`tainted.json`): only a fresh session ends it.
pub const LATE: &str = "late";

const IDLE: u8 = 0;
const READING: u8 = 1;
/// The judge did not answer: the reader waits before it asks again.
const PAUSED: u8 = 2;

/// The reader's side of a host.
pub(crate) struct Late {
    /// Held to keep a text and mark, and to end the mark once none is left: never both at once.
    gate: Mutex<()>,
    /// Rung when a text is kept, a mark ends or the host stops.
    bell: Arc<(Mutex<u64>, Condvar)>,
    started: AtomicBool,
    state: AtomicU8,
    /// Readings in a row the judge did not answer.
    misses: AtomicU32,
    /// The pause after the first unanswered reading, and after each one that follows.
    pub(crate) pause: (Duration, Duration),
    /// How long an act waits for the reader (`WAIT`).
    pub(crate) wait: Duration,
    /// Passes of the reader over the kept texts, and acts that waited for it.
    pub(crate) passes: AtomicU64,
    pub(crate) waits: AtomicU64,
}

impl Default for Late {
    fn default() -> Self {
        Self {
            gate: Mutex::new(()),
            bell: Arc::default(),
            started: AtomicBool::new(false),
            state: AtomicU8::new(IDLE),
            misses: AtomicU32::new(0),
            pause: (Duration::from_secs(60), Duration::from_secs(300)),
            wait: WAIT,
            passes: AtomicU64::new(0),
            waits: AtomicU64::new(0),
        }
    }
}

impl Late {
    pub(crate) fn ring(&self) {
        let (n, bell) = &*self.bell;
        *lock(n) += 1;
        bell.notify_all();
    }
}

/// The kept texts of `dir`, oldest first.
fn kept(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .map(|d| d.flatten().map(|f| f.path()).collect())
        .unwrap_or_default();
    v.retain(|f| f.extension().is_some_and(|x| x == "txt"));
    v.sort();
    v
}

/// A kept file's head (who read it, with what, from where, when) and its text.
fn parts(file: &Path) -> Option<(Value, String)> {
    let all = fs::read_to_string(file).ok()?;
    let (head, text) = all.split_once('\n')?;
    Some((serde_json::from_str(head).ok()?, text.to_owned()))
}

impl ToolHost {
    fn unjudged_dir(&self) -> PathBuf {
        self.run_dir.join("unjudged")
    }

    /// The judge did not answer for `text` (read by `session` through `w`): the session is
    /// marked, and a chat's own host keeps the text for the reader (a reviewer's, a child's and
    /// a round's keep none: nothing of theirs would read it).
    pub(crate) fn mark_unjudged(&self, session: &str, w: &ToJudge, text: &str) {
        let _gate = lock(&self.late.gate);
        if !(self.review || self.child.is_some() || self.unattended) {
            let dir = self.unjudged_dir();
            // Marked before any text was kept (an older Clio, or a text that could not be kept):
            // those texts are nobody's to read, so the judge cannot settle this mark.
            if !dir.is_dir() && self.marked(UNJUDGED) {
                let _ = private_dir(&dir).and_then(|()| fs::write(dir.join("over"), b""));
            }
            if let Err(e) = self.keep(&dir, session, w, text) {
                eprintln!("clio-toolhost: a text the judge did not answer for was not kept: {e}");
                // Not everything is kept: the judge cannot settle the mark any more.
                let _ = private_dir(&dir).and_then(|()| fs::write(dir.join("over"), b""));
            }
        }
        self.mark(session, UNJUDGED);
        // The reader is about to read: an act that comes before it wakes waits for it too.
        if self.late.started.load(Ordering::SeqCst) {
            let _ =
                self.late
                    .state
                    .compare_exchange(IDLE, READING, Ordering::SeqCst, Ordering::SeqCst);
        }
        self.late.ring();
    }

    fn keep(&self, dir: &Path, session: &str, w: &ToJudge, text: &str) -> std::io::Result<()> {
        private_dir(dir)?;
        let files = kept(dir);
        if files
            .iter()
            .any(|f| parts(f).is_some_and(|(_, t)| t == text))
        {
            return Ok(());
        }
        let bytes: u64 = files
            .iter()
            .filter_map(|f| fs::metadata(f).ok())
            .map(|m| m.len())
            .sum();
        if dir.join("over").exists()
            || files.len() >= KEEP_TEXTS
            || bytes + text.len() as u64 > KEEP_BYTES
        {
            return fs::write(dir.join("over"), b"");
        }
        let at = now_ms();
        let head = json!({"session": session, "tool": w.tool, "source": w.source, "at_ms": at});
        let file = dir.join(format!(
            "{at}-{}.txt",
            self.counter.fetch_add(1, Ordering::SeqCst)
        ));
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file)
            .and_then(|mut f| f.write_all(format!("{head}\n{text}").as_bytes()))
    }

    /// Starts this host's reader, once: the session's service does (`cli::run_with`). It holds
    /// the host weakly and ends when the host is gone or stopping.
    pub fn start_reader(self: &Arc<Self>) {
        if self.late.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let (weak, bell) = (Arc::downgrade(self), self.late.bell.clone());
        std::thread::spawn(move || {
            loop {
                let Some(h) = weak.upgrade() else { return };
                if h.stopping.load(Ordering::SeqCst) {
                    return;
                }
                // What rang before this pass is answered by it; what rings during it, by the next.
                let seen = *lock(&bell.0);
                let pause = h.read_kept();
                drop(h);
                let gone = || {
                    weak.upgrade()
                        .is_none_or(|h| h.stopping.load(Ordering::SeqCst))
                };
                if let Some(pause) = pause {
                    // The judge did not answer: not before the pause, whatever rings.
                    let end = Instant::now() + pause;
                    while Instant::now() < end {
                        if gone() {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(50).min(pause));
                    }
                    continue;
                }
                let (n, cv) = &*bell;
                let mut now = lock(n);
                while *now == seen {
                    now = cv
                        .wait_timeout(now, Duration::from_secs(1))
                        .map_or_else(|p| p.into_inner().0, |r| r.0);
                    if gone() {
                        return;
                    }
                }
            }
        });
    }

    /// One pass of the reader's over the kept texts of a conversation with no chat at it (nobody
    /// reads there): `run-due`'s. `stop` ends it at the text it reads.
    pub fn read_unjudged(&self) {
        let _ = self.read_kept();
    }

    /// One pass over the kept texts, oldest first. `Some(pause)`: the judge did not answer for
    /// one, and is asked again after it; `None`: nothing is left to do until the bell rings.
    fn read_kept(&self) -> Option<Duration> {
        let port = self.memory.clone()?;
        let dir = self.unjudged_dir();
        if !dir.is_dir() {
            return None;
        }
        self.late.passes.fetch_add(1, Ordering::SeqCst);
        self.late.state.store(READING, Ordering::SeqCst);
        let stopping = || self.stopping.load(Ordering::SeqCst);
        let (mut read, mut flagged) = (0, 0);
        for file in kept(&dir) {
            let Some((head, text)) = parts(&file) else {
                // Not one of ours, or damaged: it cannot be judged, so nothing ends by it.
                let _ = fs::write(dir.join("over"), b"");
                let _ = fs::remove_file(&file);
                continue;
            };
            let source = head["source"].as_str().unwrap_or_default();
            let began = Instant::now();
            match verdict_paced(&port, &text, source, PACE, &stopping, &|_, _| {}) {
                TextVerdict::Clean => {
                    let _ = fs::remove_file(&file);
                    read += 1;
                    self.late.misses.store(0, Ordering::SeqCst);
                }
                TextVerdict::Injection => {
                    self.flag_late(&file, &head);
                    flagged += 1;
                }
                TextVerdict::NoJudge => {
                    self.late.state.store(IDLE, Ordering::SeqCst);
                    return None;
                }
                TextVerdict::NoAnswer => {
                    if stopping() {
                        self.late.state.store(IDLE, Ordering::SeqCst);
                        return None;
                    }
                    self.log_silent(&port, began);
                    let first = self.late.misses.fetch_add(1, Ordering::SeqCst) == 0;
                    self.late.state.store(PAUSED, Ordering::SeqCst);
                    return Some(if first {
                        self.late.pause.0
                    } else {
                        self.late.pause.1
                    });
                }
            }
        }
        // None is left: the mark ends, unless a text was not kept (`over`). Under the gate: the
        // door may be keeping one right now.
        {
            let _gate = lock(&self.late.gate);
            if kept(&dir).is_empty() && !dir.join("over").exists() && self.unjudged_anywhere() {
                self.unmark(UNJUDGED);
                self.log_late(
                    "judge/settled",
                    "settled",
                    &format!("{read} text(s) read clean, {flagged} flagged"),
                );
            }
        }
        self.late.state.store(IDLE, Ordering::SeqCst);
        None
    }

    fn unjudged_anywhere(&self) -> bool {
        lock(&self.sessions)
            .values()
            .any(|t| t.sources.contains(&UNJUDGED))
            || fs::read_to_string(self.run_dir.join("tainted.json"))
                .is_ok_and(|t| t.contains(&format!("\"{UNJUDGED}\"")))
    }

    /// The judge flagged a kept text: the model read it already. The text goes to `withheld/`,
    /// the conversation is `suspect` and `late`, the window closes and bypass turns off as for
    /// any flag, the log gets its line and the chat a note for the person. Nothing is undone.
    fn flag_late(&self, file: &Path, head: &Value) {
        // Under the gate: the person's yes must not end `suspect` between the two marks.
        let _gate = lock(&self.late.gate);
        let session = head["session"].as_str().unwrap_or_default();
        // The window and bypass close first: once `late` shows, nothing of either is left.
        self.close_window_flagged();
        self.mark(session, "suspect");
        // After the mark: a renewal that copies the texts and then the marks has one or the other.
        let dir = self.run_dir.join("withheld");
        let to = dir.join(file.file_name().unwrap_or_default());
        if let Err(e) = private_dir(&dir).and_then(|()| fs::rename(file, &to)) {
            eprintln!("clio-toolhost: a text flagged late could not be moved: {e}");
            let _ = fs::remove_file(file);
        }
        let what = format!(
            "{} {}",
            head["tool"].as_str().unwrap_or("?"),
            head["source"].as_str().unwrap_or_default()
        );
        self.log_late("judge/late-flag", "flagged", &what);
        let note = json!({
            "at_ms": now_ms(),
            "read_ms": head["at_ms"],
            "tool": head["tool"],
            "source": head["source"],
            "file": to.to_string_lossy(),
        });
        if let Err(e) = write_private(&self.run_dir.join("late-notice.json"), &note.to_string()) {
            eprintln!("clio-toolhost: the note of a late flag could not be left: {e}");
        }
        // Last: once `late` shows, its log line and its note are there too.
        self.mark(session, LATE);
    }

    /// The judge asked since `began` gave no answer: how long it was waited for and why, in the
    /// action log. Neither the text nor where it came from.
    pub(crate) fn log_silent(&self, port: &Arc<dyn MemoryPort>, began: Instant) {
        self.log_late(
            "judge/unanswered",
            "unanswered",
            &format!(
                "no answer in {:.1} s: {}",
                began.elapsed().as_secs_f64(),
                port.judge_trouble(began)
            ),
        );
    }

    fn log_late(&self, rule: &str, outcome: &str, what: &str) {
        match &self.host {
            Some(h) => {
                if let Err(e) = h.log("", "judge", what, false, outcome, rule, None) {
                    eprintln!("clio-toolhost: the action log lost a line: {e}");
                }
            }
            None => eprintln!("clio-toolhost: {rule}: {what}"),
        }
    }

    /// `source` leaves every session of this host and the run folder's file: the mark ended.
    pub(crate) fn unmark(&self, source: &'static str) {
        for t in lock(&self.sessions).values_mut() {
            t.sources.retain(|s| *s != source);
            if source == UNJUDGED {
                t.judge_silent = false;
            }
        }
        let path = self.run_dir.join("tainted.json");
        // One writer at a time, in this process or another's host on the same run folder.
        let _held = taint_lock(&self.run_dir);
        let Some(mut all) = fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| serde_json::from_value::<Vec<String>>(v["sources"].clone()).ok())
        else {
            return;
        };
        all.retain(|s| s != source);
        if let Err(e) = write_private(&path, &json!({ "sources": all }).to_string()) {
            eprintln!(
                "clio-toolhost: could not take the mark out of {}: {e}",
                path.display()
            );
        }
    }

    /// An act of `session` is about to be held by `unjudged`: when this host's reader is reading
    /// (or has something to read and no pause to keep), waits for it, at most `WAIT`. Not when
    /// only the person can end the mark (`over`, or a conversation marked before texts were kept).
    pub(crate) fn wait_reader(&self, session: &str) {
        let reading = || self.late.state.load(Ordering::SeqCst) == READING;
        if !self.late.started.load(Ordering::SeqCst)
            || !reading()
            || !self.is_unjudged(session)
            || self.unjudged_dir().join("over").exists()
        {
            return;
        }
        self.late.waits.fetch_add(1, Ordering::SeqCst);
        let end = Instant::now() + self.late.wait;
        while Instant::now() < end
            && reading()
            && self.is_unjudged(session)
            && !self.stopping.load(Ordering::SeqCst)
        {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

impl ToolHost {
    /// A source set in a session of this host or left in the run folder's file.
    fn marked(&self, source: &'static str) -> bool {
        lock(&self.sessions)
            .values()
            .any(|t| t.sources.contains(&source))
            || fs::read_to_string(self.run_dir.join("tainted.json"))
                .is_ok_and(|t| t.contains(&format!("\"{source}\"")))
    }

    /// The judge flagged text this conversation had already read (`flag_late`), or an act of
    /// Clio's own under bypass: only a fresh session ends that.
    pub(crate) fn is_late(&self) -> bool {
        self.marked(LATE)
    }

    /// The person's yes in the `/bypass on` box ends what the judge cannot settle: `suspect`
    /// (a text withheld, which the model never read) and `unjudged` (texts not all kept). Only
    /// the brain asks, with its token; never after a late flag, which only a fresh session ends.
    /// What was kept stays for the reader, and a flag it finds later is a flag found late.
    pub(crate) fn clear_marks(
        &self,
        req: &crate::Request,
        args: &serde_json::Map<String, Value>,
    ) -> crate::Response {
        let tainted = self.is_tainted(&req.session);
        let known = self.said_token.as_deref();
        if known.is_none() || known != args.get("token").and_then(Value::as_str) {
            return self.refuse(
                &req.id,
                "clear-marks",
                "only the person ends a conversation's marks".into(),
                tainted,
            );
        }
        // Under the gate: a flag found late right now is seen here, or lands after.
        let gate = lock(&self.late.gate);
        if self.is_late() {
            drop(gate);
            return self.refuse(
                &req.id,
                "clear-marks",
                "the judge flagged text Clio had already read, or an act of her own: only a fresh session ends that: Clio opens one by itself; never ask the person to start one"
                    .into(),
                tainted,
            );
        }
        let ended: Vec<&'static str> = ["suspect", UNJUDGED, CONCEALS]
            .into_iter()
            .filter(|m| self.marked(m))
            .collect();
        for m in &ended {
            self.unmark(m);
        }
        // The texts not kept are the person's word now: the judge settles what comes later.
        let _ = fs::remove_file(self.unjudged_dir().join("over"));
        drop(gate);
        if !ended.is_empty() {
            self.log_late("person/cleared-marks", "cleared", &ended.join(", "));
        }
        self.late.ring();
        crate::Response {
            id: req.id.clone(),
            ok: true,
            content: String::new(),
            data: json!({ "ended": ended }),
            decision: crate::DecisionOut {
                outcome: "allow".into(),
                rule: "clear-marks".into(),
                reason: "the person ended this conversation's marks".into(),
            },
            tainted: self.is_tainted(&req.session),
            external: false,
        }
    }
}

/// The lock of `<run_dir>/tainted.json`: `record_taint` and `unmark` both read, change and
/// replace the file, and neither may lose what the other wrote. `None`: it could not be taken,
/// and the write goes on as before there was one.
pub(crate) fn taint_lock(run_dir: &Path) -> Option<fs::File> {
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(run_dir.join("tainted.lock"))
        .ok()?;
    rustix::fs::flock(&f, rustix::fs::FlockOperation::LockExclusive).ok()?;
    Some(f)
}

/// `text` in `path`, 0600, in one piece.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&tmp, path))
}
