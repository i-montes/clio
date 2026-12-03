//! Host mode: commands that run in the background (`exec` with `background: true`). They start
//! through the same path as a command in the foreground (list, launcher, masks, network rule,
//! action log, session marks) and answer at once with a job id; `job_output` reads what they
//! wrote since the last read (cleaned, and judged when they reached out), `job_stop` stops one.
//!
//! What a job writes goes to `<run>/jobs/<id>.log` (0600), capped: past `FILE_CAP` the oldest half
//! is dropped and the next read says so. At most `MAX_RUNNING` run per session. Every job stops
//! when the service stops (the session ends, the person quits, a signal): `ToolHost::stop`, and
//! the files go then.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clio_node::{HostJob, Limits, Sink};
use clio_vault::count_masks;
use serde_json::{Map, Value, json};

use crate::host::{Host, log_line, private_dir};
use crate::judge::Agent;
use crate::{DecisionOut, Request, Response, ToolHost, lock};

/// Background commands running at once in one session.
pub(crate) const MAX_RUNNING: usize = 4;
/// What a job's file keeps at most.
const FILE_CAP: u64 = 4 << 20;
/// What one `job_output` hands over at most.
const READ_CAP: u64 = 64 << 10;
/// The log's rule for a job stopped because its session became suspect.
const SUSPECT_RULE: &str = "judge/suspect";
/// What a command stopped for a walled file says (S-75, S-76).
pub(crate) const WALL_STOP: &str = "\n[stopped: a file it is kept from (a credential store or another agent's settings) changed, or was about to, while it ran; run it again if it is still needed]";

/// What a job's file holds: bytes `dropped..written` of everything it wrote.
struct Out {
    file: PathBuf,
    written: u64,
    dropped: u64,
}

impl Out {
    fn append(&mut self, b: &[u8]) {
        let ok = fs::OpenOptions::new()
            .append(true)
            .open(&self.file)
            .and_then(|mut f| f.write_all(b));
        if ok.is_err() {
            return;
        }
        self.written += b.len() as u64;
        if self.written - self.dropped > FILE_CAP {
            self.drop_oldest();
        }
    }

    /// Keeps the newest half.
    fn drop_oldest(&mut self) {
        let keep = FILE_CAP / 2;
        let Ok(mut f) = fs::File::open(&self.file) else {
            return;
        };
        let len = self.written - self.dropped;
        let mut tail = Vec::new();
        if f.seek(SeekFrom::Start(len - keep)).is_err() || f.read_to_end(&mut tail).is_err() {
            return;
        }
        // What is kept starts at a line: the cut half of one (a value, maybe) is never read.
        if let Some(nl) = tail.iter().position(|b| *b == b'\n') {
            tail.drain(..=nl);
        }
        let tmp = self.file.with_extension("tmp");
        let written = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .and_then(|mut t| t.write_all(&tail))
            .and_then(|()| fs::rename(&tmp, &self.file));
        if written.is_ok() {
            self.dropped = self.written - tail.len() as u64;
        }
    }
}

#[derive(Clone, Copy)]
struct End {
    exit_code: Option<i32>,
    stopped: bool,
    timed_out: bool,
    /// Stopped because its session became suspect while it had the network.
    suspect: bool,
    /// Stopped because a file it is kept from changed, or a line that can change one came.
    wall: bool,
}

struct Job {
    session: String,
    what: String,
    /// It reached out or read a foreign folder, a clone or another agent's file: what it wrote
    /// is judged when it is read.
    judge: bool,
    /// Whether it read another agent's file, and from where (S-77).
    agent: Agent,
    /// It has the network (asked for, or a program that reaches out by itself).
    web: bool,
    stop: Arc<AtomicBool>,
    /// Set before `stop` when the session became suspect.
    suspect: Arc<AtomicBool>,
    /// Set before `stop` when a line that can change a file it is kept from comes.
    walled: Arc<AtomicBool>,
    out: Arc<Mutex<Out>>,
    end: Arc<Mutex<Option<End>>>,
    /// How far the model has read, in bytes of everything it wrote.
    read: u64,
}

impl Job {
    fn ended(&self) -> Option<End> {
        *lock(&self.end)
    }
}

#[derive(Default)]
pub(crate) struct Jobs {
    map: Mutex<HashMap<String, Job>>,
    next: AtomicU64,
    /// Per session, the lines that can change a walled file running now (`Line`).
    lines: Arc<Mutex<HashMap<String, usize>>>,
}

/// A line that can change a file background commands are kept from, from the stop of its
/// session's background commands until it ends: meanwhile none of that session starts.
pub(crate) struct Line {
    lines: Arc<Mutex<HashMap<String, usize>>>,
    session: String,
}

impl Drop for Line {
    fn drop(&mut self) {
        let mut l = lock(&self.lines);
        if let Some(n) = l.get_mut(&self.session) {
            *n -= 1;
            if *n == 0 {
                l.remove(&self.session);
            }
        }
    }
}

impl ToolHost {
    fn job_answer(&self, req: &Request, content: String, data: Value, external: bool) -> Response {
        Response {
            id: req.id.clone(),
            ok: true,
            content,
            data,
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: "host/job".into(),
                reason: "a background command of this session".into(),
            },
            tainted: self.is_tainted(&req.session),
            external,
        }
    }

    /// Starts `req` (an allowed `exec`, already past the list) in the background.
    pub(crate) fn job_start(&self, h: &Host, req: &Request, decision: DecisionOut) -> Response {
        let refuse =
            |why: String| self.refuse(&req.id, "host/job", why, self.is_tainted(&req.session));
        if self.stopping.load(Ordering::SeqCst) {
            return refuse("the session is ending".into());
        }
        let Some(jail) = h.jail.clone() else {
            return refuse("there is no host launcher".into());
        };
        let args = req.args.as_object().cloned().unwrap_or_default();
        let command = args.get("command").and_then(Value::as_str).unwrap_or("");
        let walls = self.job_walls(h, command, false);
        let (stopped, own) = if walls.opens_a_file {
            match self.stop_for_walls(&req.session) {
                Ok((s, l)) => (s, Some(l)),
                Err(e) => return refuse(e),
            }
        } else {
            (String::new(), None)
        };
        // Held until the job is in the map: a line that can change a walled file, starting now,
        // stops it; one running now keeps it from starting.
        let gate = lock(&self.jobs.lines);
        if own.is_none() && gate.contains_key(&req.session) {
            return refuse("a command that can change files background commands are kept from runs in this session now: start this one after it ends".into());
        }
        let running = lock(&self.jobs.map)
            .values()
            .filter(|j| j.session == req.session && j.ended().is_none())
            .count();
        if running >= MAX_RUNNING {
            return refuse(format!(
                "{MAX_RUNNING} commands already run in the background in this session: stop one with job_stop or wait for one to end"
            ));
        }
        let network = args.get("network").and_then(Value::as_bool) == Some(true);
        let what = self.clean(command);
        let id = format!("j{}", self.jobs.next.fetch_add(1, Ordering::SeqCst) + 1);
        let file = self.run_dir.join("jobs").join(format!("{id}.log"));
        let made = private_dir(&self.run_dir.join("jobs")).and_then(|()| {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&file)
                .map(drop)
        });
        if let Err(e) = made {
            return refuse(format!("its output file cannot be made ({e})"));
        }
        let (state, run) = (h.cfg.state.clone(), h.cfg.run.clone());
        let line = |outcome: &str, code: Option<i64>| {
            log_line(
                &state,
                &run,
                &req.session,
                "exec",
                &what,
                network,
                outcome,
                &decision.rule,
                code,
            )
        };
        if let Err(e) = line("start", None) {
            return refuse(format!(
                "it was not started: the action log cannot be written ({e})"
            ));
        }
        let web = network || h.cfg.rules.reaches_out(command);
        let (foreign, agent_file) = self.reads_outside(h, command);
        if web {
            self.mark(&req.session, "web");
        }
        if foreign || agent_file {
            self.mark(&req.session, "foreign");
        }
        let job = HostJob {
            command: format!("{}{command}", walls.prefix),
            cwd: h.cfg.home.clone(),
            home: h.cfg.home.clone(),
            network,
            timeout: args
                .get("timeout")
                .and_then(Value::as_u64)
                .map(|s| Duration::from_secs(s.clamp(1, crate::host::MAX_TIMEOUT_SECS))),
            max_output: Limits::default().max_output,
            masks: [h.cfg.control.clone(), walls.hidden].concat(),
            read_only: self.review || self.unattended,
            sockets: self.unattended,
            shows: [self.windows(), walls.read_only].concat(),
            login: walls.login,
            // Clio's ssh agent as a foreground line gets it; no words (nobody reads them).
            env: walls.env,
            binds: walls.binds,
            holds: walls.holds,
            views: walls.views,
        };
        let out = Arc::new(Mutex::new(Out {
            file,
            written: 0,
            dropped: 0,
        }));
        let (stop, end) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
        let (suspect, walled) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let sink: Sink = {
            let out = out.clone();
            Arc::new(move |b: &[u8]| lock(&out).append(b))
        };
        {
            let (stop, end, out, suspect, walled) = (
                stop.clone(),
                end.clone(),
                out.clone(),
                suspect.clone(),
                walled.clone(),
            );
            let (session, what, rule) = (req.session.clone(), what.clone(), decision.rule.clone());
            std::thread::spawn(move || {
                // A background line keeps its session's others from starting until it ends.
                let _own = own;
                let r = jail.run_streaming(&job, &|| stop.load(Ordering::SeqCst), sink);
                let e = match r {
                    Ok(o) => End {
                        exit_code: o.exit_code,
                        stopped: o.stopped,
                        timed_out: o.timed_out,
                        suspect: o.stopped && suspect.load(Ordering::SeqCst),
                        wall: o.wall_changed || (o.stopped && walled.load(Ordering::SeqCst)),
                    },
                    Err(e) => {
                        lock(&out).append(format!("\n[it could not start: {e}]\n").as_bytes());
                        End {
                            exit_code: None,
                            stopped: false,
                            timed_out: false,
                            suspect: false,
                            wall: false,
                        }
                    }
                };
                let outcome = if e.stopped { "stopped" } else { "done" };
                let code = e.exit_code.map(i64::from);
                let rule = if e.suspect { SUSPECT_RULE } else { &rule };
                if let Err(x) = log_line(
                    &state, &run, &session, "exec", &what, network, outcome, rule, code,
                ) {
                    eprintln!("clio-toolhost: the action log lost a line: {x}");
                }
                *lock(&end) = Some(e);
            });
        }
        lock(&self.jobs.map).insert(
            id.clone(),
            Job {
                session: req.session.clone(),
                what,
                judge: web || foreign || agent_file,
                agent: Agent::of(agent_file, web || foreign),
                web,
                stop,
                suspect,
                walled,
                out,
                end,
                read: 0,
            },
        );
        drop(gate);
        self.job_answer(
            req,
            format!(
                "started {id} in the background. Check it with job_output (id {id}) now and then, not in a tight loop; stop it with job_stop. It stops when the session ends.{stopped}"
            ),
            json!({ "job": id }),
            false,
        )
    }

    /// `job_output`, `job_stop` and `jobs` (how many run, for the chat).
    pub(crate) fn job_op(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let tainted = self.is_tainted(&req.session);
        if self.host.is_none() {
            return self.refuse(
                &req.id,
                "host/job",
                "background commands exist only on the person's machine (host mode)".into(),
                tainted,
            );
        }
        if req.tool == "jobs" {
            let n = lock(&self.jobs.map)
                .values()
                .filter(|j| j.session == req.session && j.ended().is_none())
                .count();
            return self.job_answer(req, format!("{n} running"), json!({ "running": n }), false);
        }
        let id = args.get("id").and_then(Value::as_str).unwrap_or("");
        let found = lock(&self.jobs.map)
            .get(id)
            .filter(|j| j.session == req.session)
            .map(|j| (j.stop.clone(), j.end.clone()));
        let Some((stop, end)) = found else {
            return self.refuse(
                &req.id,
                "host/job",
                format!("there is no background command {id:?} in this session"),
                tainted,
            );
        };
        if req.tool == "job_stop" {
            let was = *lock(&end);
            if let Some(e) = was {
                return self.job_answer(
                    req,
                    format!("{id} had already ended{}", ending(&e)),
                    Value::Null,
                    false,
                );
            }
            stop.store(true, Ordering::SeqCst);
            let until = Instant::now() + Duration::from_secs(10);
            while lock(&end).is_none() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
            return self.job_answer(req, format!("stopped {id}"), Value::Null, false);
        }
        self.job_read(req, id)
    }

    /// What `id` wrote since the last read, and whether it still runs.
    fn job_read(&self, req: &Request, id: &str) -> Response {
        let mut map = lock(&self.jobs.map);
        let Some(job) = map.get_mut(id) else {
            return self.refuse(&req.id, "host/job", format!("no {id}"), false);
        };
        // The end first: what it wrote before it ended is all in the file by then.
        let ended = job.ended();
        let (raw, dropped_note, more) = {
            let out = lock(&job.out);
            let mut note = String::new();
            if job.read < out.dropped {
                note = format!(
                    "[{} bytes of older output were dropped]\n",
                    out.dropped - job.read
                );
                job.read = out.dropped;
            }
            let from = job.read - out.dropped;
            let mut buf = Vec::new();
            if let Ok(mut f) = fs::File::open(&out.file)
                && f.seek(SeekFrom::Start(from)).is_ok()
            {
                let _ = f.take(READ_CAP).read_to_end(&mut buf);
            }
            let last = ended.is_some() && job.read + (buf.len() as u64) >= out.written;
            whole_lines(&mut buf, last);
            job.read += buf.len() as u64;
            (buf, note, job.read < out.written)
        };
        // For the brain's anti-loop (S-47) and the model's hint alike: reading again is new data.
        // Only a read that moved forward says so, so a line not yet ended or a file that went
        // missing never makes it true (nor the hint say so) for ever.
        let waiting = more && !raw.is_empty();
        let (judge, agent) = (job.judge, job.agent);
        let what = job.what.clone();
        drop(map);
        let raw = String::from_utf8_lossy(&raw).into_owned();
        let text = self.clean(&raw);
        let masked = count_masks(&text).saturating_sub(count_masks(&raw));
        let status = match ended {
            None => format!("[{id} still runs]"),
            Some(e) => format!("[{id} ended{}]", ending(&e)),
        };
        let more = if waiting {
            "\n[more output: call job_output again]"
        } else {
            ""
        };
        if judge {
            self.judge_later_as(req, &what, agent);
        }
        self.job_answer(
            req,
            format!(
                "{dropped_note}{text}{}{status}{more}",
                if text.is_empty() || text.ends_with('\n') {
                    ""
                } else {
                    "\n"
                }
            ),
            json!({
                "running": ended.is_none(),
                "exit_code": ended.and_then(|e| e.exit_code),
                "masked": masked,
                "more": waiting,
            }),
            true,
        )
    }

    /// The session just became suspect: its jobs with the network stop now (no wait), each with
    /// its line in the log under `judge/suspect`; what stays on the machine goes on.
    pub(crate) fn stop_web_jobs(&self, session: &str) {
        for j in lock(&self.jobs.map).values() {
            if j.session == session && j.web && j.ended().is_none() {
                j.suspect.store(true, Ordering::SeqCst);
                j.stop.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Before a line that can change a file a command is kept from (S-75, S-76): the session's
    /// background commands are stopped, and it waits for them to end. What the line's answer adds
    /// (empty when none ran), and the `Line` to hold until it ends; `Err`: one did not end in
    /// time, and the line does not run.
    pub(crate) fn stop_for_walls(&self, session: &str) -> Result<(String, Line), String> {
        *lock(&self.jobs.lines)
            .entry(session.to_owned())
            .or_default() += 1;
        let line = Line {
            lines: self.jobs.lines.clone(),
            session: session.to_owned(),
        };
        let mut stopped: Vec<(String, Arc<Mutex<Option<End>>>)> = lock(&self.jobs.map)
            .iter()
            .filter(|(_, j)| j.session == session && j.ended().is_none())
            .map(|(id, j)| {
                j.walled.store(true, Ordering::SeqCst);
                j.stop.store(true, Ordering::SeqCst);
                (id.clone(), j.end.clone())
            })
            .collect();
        if stopped.is_empty() {
            return Ok((String::new(), line));
        }
        let until = Instant::now() + Duration::from_secs(10);
        while stopped.iter().any(|(_, e)| lock(e).is_none()) {
            if Instant::now() >= until {
                return Err(
                    "it was not run: a background command of this session did not stop in time"
                        .into(),
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        stopped.sort_by(|a, b| a.0.cmp(&b.0));
        let ids: Vec<String> = stopped.into_iter().map(|(id, _)| id).collect();
        Ok((
            format!(
                "\n[clio] The background commands of this session ({}) were stopped first: this command can change files they are kept from. Start them again if they are still needed.",
                ids.join(", ")
            ),
            line,
        ))
    }

    /// Every background command is stopped (the service stops); waits up to `grace` for them.
    pub(crate) fn stop_jobs(&self, grace: Duration) {
        let ends: Vec<_> = lock(&self.jobs.map)
            .values()
            .map(|j| {
                j.stop.store(true, Ordering::SeqCst);
                j.end.clone()
            })
            .collect();
        let until = Instant::now() + grace;
        while ends.iter().any(|e| lock(e).is_none()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        // What they wrote is raw (cleaned only when read): it does not outlive the session. A job
        // still ending cannot make its file again (it only appends to one that exists).
        remove_outputs(&self.run_dir);
    }
}

/// Removes what a run's background commands wrote (`<run_dir>/jobs`). Missing is fine; any other
/// failure is said on standard error and nothing more.
pub(crate) fn remove_outputs(run_dir: &std::path::Path) {
    if let Err(e) = fs::remove_dir_all(run_dir.join("jobs"))
        && e.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("clio-toolhost: the background commands' output could not be removed: {e}");
    }
}

/// What a read may hand over: whole lines only while more may come, since a value cut in two
/// would get past the scrubber, which knows only whole values. A buffer with no line end is held
/// back, unless it is a full read (a line longer than `READ_CAP`).
// shortcut: such a line is still handed over in parts.
fn whole_lines(buf: &mut Vec<u8>, last: bool) {
    if last {
        return;
    }
    match buf.iter().rposition(|b| *b == b'\n') {
        Some(nl) => buf.truncate(nl + 1),
        None if (buf.len() as u64) < READ_CAP => buf.clear(),
        None => {}
    }
}

fn ending(e: &End) -> String {
    if e.suspect {
        ": it was stopped because the session became suspect (it read text Clio's judge flagged) while this command had the network".into()
    } else if e.wall {
        ": it was stopped because a file it is kept from (a credential store or another agent's settings) changed, or was about to, while it ran; start it again if it is still needed".into()
    } else if e.stopped {
        ": it was stopped".into()
    } else if e.timed_out {
        ": its time limit ran out".into()
    } else {
        e.exit_code.map_or_else(
            || ", killed by a signal".into(),
            |c| format!(", exit code {c}"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_hands_over_whole_lines_while_more_may_come() {
        let read = |b: &[u8], last| {
            let mut v = b.to_vec();
            whole_lines(&mut v, last);
            v
        };
        assert_eq!(read(b"one\ntw", false), b"one\n");
        assert!(read(b"token=abc", false).is_empty());
        assert_eq!(read(b"token=abc", true), b"token=abc");
        let full = vec![b'a'; usize::try_from(READ_CAP).unwrap()];
        assert_eq!(read(&full, false).len(), full.len());
    }

    // S-75 S-76: a line that can change a walled file runs only once the session's background
    // commands have ended; one that does not end in time keeps the line from running.
    #[test]
    fn a_line_waits_for_the_sessions_jobs_to_end_and_does_not_run_past_one_that_does_not() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let mut c = crate::Config::new(&home, &t.path().join("scratch"), &t.path().join("run"));
        c.jail = crate::JailMode::Off;
        let th = ToolHost::new(c).unwrap();
        let job = |session: &str| Job {
            session: session.into(),
            what: "w".into(),
            judge: false,
            agent: Agent::of(false, false),
            web: false,
            stop: Arc::new(AtomicBool::new(false)),
            suspect: Arc::new(AtomicBool::new(false)),
            walled: Arc::new(AtomicBool::new(false)),
            out: Arc::new(Mutex::new(Out {
                file: t.path().join("j.log"),
                written: 0,
                dropped: 0,
            })),
            end: Arc::new(Mutex::new(None)),
            read: 0,
        };
        let (slow, other) = (job("s"), job("other"));
        let (stop, end) = (slow.stop.clone(), slow.end.clone());
        lock(&th.jobs.map).insert("j1".into(), slow);
        lock(&th.jobs.map).insert("j2".into(), other);
        // j1 ends a while after it is told to stop, as a jail that takes time to die.
        let ender = std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(300));
            *lock(&end) = Some(End {
                exit_code: None,
                stopped: true,
                timed_out: false,
                suspect: false,
                wall: true,
            });
        });
        let (said, _line) = th.stop_for_walls("s").unwrap();
        assert!(said.contains("(j1)"), "{said}");
        assert!(
            lock(&th.jobs.map)["j1"].ended().is_some(),
            "it did not wait"
        );
        ender.join().unwrap();
        // Another session's job is not stopped, and never ends here: the line does not run.
        let j2 = lock(&th.jobs.map)["j2"].stop.load(Ordering::SeqCst);
        assert!(!j2, "another session's job was stopped");
        assert!(th.stop_for_walls("other").is_err());
    }

    #[test]
    fn what_is_kept_after_a_drop_starts_at_a_line() {
        let t = tempfile::tempdir().unwrap();
        let mut out = Out {
            file: t.path().join("j1.log"),
            written: 0,
            dropped: 0,
        };
        fs::write(&out.file, b"").unwrap();
        let line = format!("{}secret-value-{}\n", "x".repeat(1000), "y".repeat(23));
        while out.dropped == 0 {
            out.append(line.as_bytes());
        }
        let kept = fs::read(&out.file).unwrap();
        assert!(kept.starts_with(b"xxx") && kept.ends_with(b"\n"));
        assert_eq!(kept.len() as u64, out.written - out.dropped);
        assert_eq!(kept.len() % line.len(), 0);
    }
}
