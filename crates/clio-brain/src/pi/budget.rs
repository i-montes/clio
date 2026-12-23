//! The control layer on the Pi path (S-47): one prompt is one task, and a task has hard caps on
//! tool calls, time and cost, plus an anti-loop for the same call repeated. The caps are the
//! `Controller` of the builtin loop, fed from Pi's events instead of from the model's turns, so
//! both harnesses stop for the same reasons. Budget and anti-loop apply to every level: Pi runs
//! everything as level 1 (no contract, no planner), and that never skips them.
//!
//! Stopping is a request: [`rpc::RpcClient::run_prompt_limited`] aborts Pi as soon as a cap is
//! reached and, if Pi does not settle in the grace time, kills it. The abort is not instant: a call
//! that Pi had already started when it lands still runs. That is the residual of cutting from the
//! outside; a count inside the toolhost would close it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use clio_core::{Clock, Level};
use serde_json::Value;

use super::rpc::{Event, MessageInfo};
use crate::control::{Budget, Controller, DayBudget, Stop};
use crate::spend::Ledger;

/// Micro-USD per dollar: Pi reports cost in dollars.
const MICRO: f64 = 1_000_000.0;

/// What an assistant message counts for when what it cost is not known, no usage at all or no
/// price for its model (US$ 0.01): a provider that hides its usage must not turn the cost cap
/// into no cap. The tool-call and time caps bound a run anyway; this makes the cost cap bound it
/// too, at a pessimistic price per message.
const UNREPORTED_MESSAGE_MICRO: u64 = 10_000;

/// What makes two calls the same: the name and the arguments, without the model's `reason` (the
/// guard adds it to every tool at the top level), so a loop cannot hide behind new words. Keys are
/// sorted and spacing dropped by the parse; a string's own spacing still counts.
fn call_key(name: &str, args: &Value) -> String {
    let mut args = args.clone();
    if let Some(o) = args.as_object_mut() {
        o.remove("reason");
    }
    format!("{name}:{args}")
}

pub struct RunGuard {
    ctl: Controller<Arc<dyn Clock>>,
    day: Arc<Mutex<DayBudget>>,
    /// Inside a `subagent` call since then: its time is its children's, under their own caps
    /// (S-73), and does not count toward this task's time.
    paused: Option<i64>,
    /// The key of each `job_output` call under way, by call id: its answer may free it.
    polls: HashMap<String, String>,
    /// Where each message is written, and what says what was paid for it.
    ledger: Option<Arc<Ledger>>,
}

impl RunGuard {
    pub fn new(
        clock: Arc<dyn Clock>,
        task_id: &str,
        budget: Budget,
        day: Arc<Mutex<DayBudget>>,
    ) -> Self {
        Self {
            ctl: Controller::new(clock, task_id, Level::Simple, budget),
            day,
            paused: None,
            polls: HashMap::new(),
            ledger: None,
        }
    }

    /// Writes every message in the register, and counts against the caps what was paid for it
    /// instead of the cost Pi reports.
    #[must_use]
    pub fn with_ledger(mut self, ledger: Arc<Ledger>) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// Puts in an event's usage what its tokens are worth: what the screens show. The caps do not
    /// read it: they count what the register says was paid.
    pub fn price(&self, event: &mut Event) {
        let Some(l) = &self.ledger else { return };
        match event {
            Event::MessageEnd(MessageInfo {
                usage: Some(u),
                model,
                ..
            }) => l.price(model.as_deref(), u),
            Event::MessageUpdate { usage: Some(u), .. } => l.price(None, u),
            _ => {}
        }
    }

    fn cost(&self, m: &MessageInfo) -> u64 {
        match &self.ledger {
            Some(l) => l.record(self.ctl.now_ms(), m.model.as_deref(), m.usage.as_ref()),
            // `max` also turns a NaN into 0; the cast saturates.
            None => m
                .usage
                .as_ref()
                .map(|u| (u.cost.max(0.0) * MICRO).round() as u64),
        }
        .unwrap_or(UNREPORTED_MESSAGE_MICRO)
    }

    /// The time inside a `subagent` call so far, taken off the task's.
    fn exclude_paused(&mut self) {
        if let Some(t) = self.paused {
            let now = self.ctl.now_ms();
            self.ctl.exclude_ms(now - t);
            self.paused = Some(now);
        }
    }

    /// Counts what one Pi event spends. `Some` is the reason to stop; once a cap is hit every
    /// later call answers the same.
    pub fn observe(&mut self, event: &Event) -> Option<Stop> {
        // Before the caps: the message an abort cuts was spent too.
        let spent = match event {
            Event::MessageEnd(m) if m.role == "assistant" => Some(self.cost(m)),
            _ => None,
        };
        if let Some(s) = self.ctl.halted() {
            return Some(s);
        }
        self.exclude_paused();
        match event {
            Event::ToolStart { name, .. } if name == "subagent" => {
                self.paused = Some(self.ctl.now_ms());
            }
            Event::ToolEnd { name, .. } if name == "subagent" => self.paused = None,
            _ => {}
        }
        let mut day = self.day.lock().unwrap_or_else(|e| e.into_inner());
        let stop = match event {
            // A step is a tool call, as in the builtin loop (one action per step); the same call
            // with the same arguments (`reason` aside) is the same action.
            Event::ToolStart { id, name, args } => {
                let key = call_key(name, args);
                let stop = self.ctl.begin_step(&key, 0, &mut day).err();
                if name == "job_output" {
                    self.polls.insert(id.clone(), key);
                }
                stop
            }
            Event::ToolEnd {
                id,
                name,
                result,
                is_error,
                ..
            } => {
                if (name == "write" || name == "edit") && !is_error {
                    // A file changed: running the same check again is the next step, not a
                    // loop. A failed edit changed nothing (Pi's edit fails on a replacement that
                    // changes nothing). Every write and edit keeps its count: Pi's write does not
                    // say whether the bytes changed, and flipping between two is still a loop.
                    self.ctl
                        .forget_repeats(|k| k.starts_with("write:") || k.starts_with("edit:"));
                } else if let Some(key) = self.polls.remove(id) {
                    // A job that still runs, or whose output still waits to be read, is read
                    // again freely: each answer is new (the job stops when the session ends, and
                    // what it wrote is finite). Once it ended and all is read, it is a repeat.
                    let d = &result["details"];
                    if d["running"] == true || d["more"] == true {
                        self.ctl.forget(&key);
                    }
                }
                return None;
            }
            _ => {
                let spent = spent?;
                self.ctl.settle(0, spent, &mut day);
                self.ctl.halted()
            }
        };
        day.save();
        stop
    }

    /// The caps that move without events (time). Call it on every pass of the wait loop.
    pub fn tick(&mut self) -> Option<Stop> {
        self.exclude_paused();
        let mut day = self.day.lock().unwrap_or_else(|e| e.into_inner());
        self.ctl.check_limits(0, &mut day).err()
    }

    pub fn stopped(&self) -> Option<Stop> {
        self.ctl.halted()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::pi::rpc::{MessageInfo, Usage};
    use clio_core::FixedClock;
    use serde_json::json;

    fn budget() -> Budget {
        Budget {
            max_steps: 3,
            max_ms: 60_000,
            max_cost_micro: 1_000_000,
            max_repeats: 2,
            max_retries: 3,
        }
    }

    fn guard_with(b: Budget, clock: Arc<FixedClock>, day: Arc<Mutex<DayBudget>>) -> RunGuard {
        RunGuard::new(clock, "t", b, day)
    }

    fn guard(b: Budget) -> RunGuard {
        let day = Arc::new(Mutex::new(DayBudget::new(u64::MAX)));
        guard_with(b, Arc::new(FixedClock::new(0)), day)
    }

    fn tool(name: &str, path: &str) -> Event {
        Event::ToolStart {
            id: "c".into(),
            name: name.into(),
            args: json!({ "path": path }),
        }
    }

    fn message_costing(dollars: f64) -> Event {
        Event::MessageEnd(MessageInfo {
            role: "assistant".into(),
            usage: Some(Usage {
                cost: dollars,
                ..Usage::default()
            }),
            ..MessageInfo::default()
        })
    }

    // S-73: the time inside a `subagent` call is its children's, under their own caps: it does
    // not count toward the turn's time; the time before and after it does.
    #[test]
    fn the_time_inside_a_subagent_call_does_not_count_toward_the_turns() {
        let clock = Arc::new(FixedClock::new(0));
        let day = Arc::new(Mutex::new(DayBudget::new(u64::MAX)));
        let mut g = guard_with(budget(), clock.clone(), day);
        clock.advance(20_000);
        assert_eq!(g.observe(&tool("subagent", "a")), None);
        clock.advance(500_000);
        assert_eq!(g.tick(), None);
        clock.advance(500_000);
        let end = Event::ToolEnd {
            id: "c".into(),
            name: "subagent".into(),
            result: json!({}),
            is_error: false,
            duration_ms: None,
        };
        assert_eq!(g.observe(&end), None);
        clock.advance(39_000);
        assert_eq!(g.tick(), None);
        clock.advance(1_000);
        assert_eq!(g.tick(), Some(Stop::Time));
    }

    // Second audit, batch D: a message with no usage is not free.
    #[test]
    fn a_message_without_usage_still_counts_against_the_cost_cap() {
        let mut g = guard(Budget {
            max_cost_micro: 25_000,
            ..budget()
        });
        let silent = || {
            Event::MessageEnd(MessageInfo {
                role: "assistant".into(),
                usage: None,
                ..MessageInfo::default()
            })
        };
        assert_eq!(g.observe(&silent()), None);
        assert_eq!(g.observe(&silent()), None);
        assert_eq!(g.observe(&silent()), Some(Stop::Cost));
    }

    // S-47: the tool-call cap cuts at the first call over it, and stays cut.
    #[test]
    fn the_tool_call_cap_stops_the_run_at_the_first_call_over_it() {
        let mut g = guard(budget());
        for i in 0..3 {
            assert_eq!(g.observe(&tool("read", &format!("f{i}"))), None);
        }
        assert_eq!(g.observe(&tool("read", "f3")), Some(Stop::Steps));
        assert_eq!(g.stopped(), Some(Stop::Steps));
        assert_eq!(g.observe(&message_costing(0.0)), Some(Stop::Steps));
    }

    // S-47: the same call over and over is a loop, different calls are not.
    #[test]
    fn the_same_call_repeated_is_a_loop_and_different_calls_are_not() {
        let mut g = guard(Budget {
            max_steps: 100,
            ..budget()
        });
        assert_eq!(g.observe(&tool("read", "a")), None);
        assert_eq!(g.observe(&tool("read", "b")), None);
        assert_eq!(g.observe(&tool("read", "a")), None);
        assert_eq!(g.observe(&tool("read", "a")), Some(Stop::Repeats));
    }

    fn call(id: &str, name: &str, args: Value) -> Event {
        Event::ToolStart {
            id: id.into(),
            name: name.into(),
            args,
        }
    }

    fn end(id: &str, name: &str, result: Value, is_error: bool) -> Event {
        Event::ToolEnd {
            id: id.into(),
            name: name.into(),
            result,
            is_error,
            duration_ms: None,
        }
    }

    fn loops() -> RunGuard {
        guard(Budget {
            max_steps: 100,
            max_repeats: 4,
            ..budget()
        })
    }

    // S-47: a change between two test runs makes the second one no repeat (fix and check again).
    #[test]
    fn a_check_after_an_edit_is_not_a_repeat() {
        let mut g = loops();
        let test = || call("t", "bash", json!({"command": "cargo test"}));
        for _ in 0..4 {
            assert_eq!(g.observe(&test()), None);
        }
        assert_eq!(g.observe(&call("e", "edit", json!({"path": "a"}))), None);
        assert_eq!(g.observe(&end("e", "edit", json!({}), false)), None);
        for _ in 0..4 {
            assert_eq!(g.observe(&test()), None);
        }
        assert_eq!(g.observe(&test()), Some(Stop::Repeats));
    }

    // S-47: an edit that failed changed nothing: the fifth run in a row still stops.
    #[test]
    fn a_failed_edit_is_no_change() {
        let mut g = loops();
        let test = || call("t", "bash", json!({"command": "cargo test"}));
        for _ in 0..4 {
            assert_eq!(g.observe(&test()), None);
        }
        assert_eq!(g.observe(&call("e", "edit", json!({"path": "a"}))), None);
        assert_eq!(g.observe(&end("e", "edit", json!({}), true)), None);
        assert_eq!(g.observe(&test()), Some(Stop::Repeats));
    }

    // S-47 (attack-82): a write clears the other calls' counts, not its own: the same bytes
    // written a fifth time with only the same command between is still a loop.
    #[test]
    fn the_same_write_five_times_is_still_a_loop() {
        let mut g = loops();
        let write = json!({"path": "a.txt", "content": "x"});
        for i in 0..4 {
            let id = format!("w{i}");
            assert_eq!(g.observe(&call(&id, "write", write.clone())), None);
            assert_eq!(g.observe(&end(&id, "write", json!({}), false)), None);
            let test = call("t", "bash", json!({"command": "cargo test"}));
            assert_eq!(g.observe(&test), None);
        }
        assert_eq!(g.observe(&call("w4", "write", write)), Some(Stop::Repeats));
    }

    /// `name` with `a` and with `b` in turn, each ended without error and followed by the same
    /// test command: what the first call that gave way answered (`a`'s fifth, or never).
    fn flip(name: &str, a: &Value, b: &Value) -> Option<Stop> {
        let mut g = loops();
        for i in 0..10 {
            let id = format!("w{i}");
            let args = if i % 2 == 0 { a } else { b };
            if let Some(s) = g.observe(&call(&id, name, args.clone())) {
                return Some(s).filter(|_| i == 8);
            }
            assert_eq!(g.observe(&end(&id, name, json!({}), false)), None);
            let test = call("t", "bash", json!({"command": "cargo test"}));
            assert_eq!(g.observe(&test), None);
        }
        None
    }

    // S-47 (attack-82): two writes flipped back and forth (try fix 1, try fix 2, back to fix 1) are
    // still a loop: a write keeps every writer's count, so the first one's fifth stops the run.
    // The same bytes written in turn to two files are two writes too.
    #[test]
    fn two_writes_flipped_back_and_forth_are_still_a_loop() {
        let a = json!({"path": "a.txt", "content": "x"});
        let b = json!({"path": "a.txt", "content": "y"});
        assert_eq!(flip("write", &a, &b), Some(Stop::Repeats));
        let other = json!({"path": "b.txt", "content": "x"});
        assert_eq!(flip("write", &a, &other), Some(Stop::Repeats));
    }

    // S-47 (attack-82): an edit and its undo, in turn, are still a loop.
    #[test]
    fn two_edits_flipped_back_and_forth_are_still_a_loop() {
        let a = json!({"path": "a.rs", "edits": [{"oldText": "x", "newText": "y"}]});
        let b = json!({"path": "a.rs", "edits": [{"oldText": "y", "newText": "x"}]});
        assert_eq!(flip("edit", &a, &b), Some(Stop::Repeats));
    }

    // S-47 (attack-82): a real fix-and-recheck loop, each edit different, never stops.
    #[test]
    fn different_edits_between_checks_never_stop() {
        let mut g = loops();
        for i in 0..5 {
            let id = format!("e{i}");
            let edit =
                json!({"path": "a.rs", "edits": [{"oldText": i.to_string(), "newText": "y"}]});
            assert_eq!(g.observe(&call(&id, "edit", edit)), None);
            assert_eq!(g.observe(&end(&id, "edit", json!({}), false)), None);
            let test = call("t", "bash", json!({"command": "cargo test"}));
            assert_eq!(g.observe(&test), None);
        }
    }

    // S-47 (attack-82): the model's `reason` is not part of the call: a loop that only changes it
    // is still a loop, stopped at the fifth.
    #[test]
    fn the_reason_does_not_make_two_calls_different() {
        let mut g = loops();
        for r in ["a", "b", "c", "d"] {
            let args = json!({"command": "curl x", "reason": r});
            assert_eq!(g.observe(&call("c", "bash", args)), None);
        }
        let args = json!({"command": "curl x", "reason": "e"});
        assert_eq!(g.observe(&call("c", "bash", args)), Some(Stop::Repeats));
    }

    // S-47 (attack-82): checking a job that still runs is free; once it ended, checking it again
    // is a repeat like any other call, stopped at the fifth.
    #[test]
    fn a_running_job_is_polled_freely_and_an_ended_one_is_not() {
        let mut g = loops();
        let running = json!({"running": true, "more": false});
        let ended = json!({"running": false, "more": false});
        for i in 0..10 {
            assert_eq!(poll(&mut g, i, &running), None);
        }
        for i in 10..14 {
            assert_eq!(poll(&mut g, i, &ended), None);
        }
        assert_eq!(poll(&mut g, 14, &ended), Some(Stop::Repeats));
    }

    /// One `job_output` of `j1`, answered with `details`.
    fn poll(g: &mut RunGuard, i: u32, details: &Value) -> Option<Stop> {
        let id = format!("p{i}");
        let start = g.observe(&call(&id, "job_output", json!({"id": "j1"})));
        if start.is_some() {
            return start;
        }
        let result = json!({"content": [], "details": details});
        g.observe(&end(&id, "job_output", result, false))
    }

    // S-47 (attack-82): reading the rest of what an ended job wrote is new data each time, while
    // the host says more is waiting; once it is all read, reading again is a repeat.
    #[test]
    fn an_ended_jobs_waiting_output_is_read_freely_and_then_it_is_not() {
        let mut g = loops();
        let more = json!({"running": false, "more": true});
        let ended = json!({"running": false, "more": false});
        for i in 0..10 {
            assert_eq!(poll(&mut g, i, &more), None);
        }
        for i in 10..14 {
            assert_eq!(poll(&mut g, i, &ended), None);
        }
        assert_eq!(poll(&mut g, 14, &ended), Some(Stop::Repeats));
    }

    /// Attack 82 (docs/security.md) held when each of its scenarios ran without giving way.
    struct AntiLoop;

    impl clio_attacks::Target for AntiLoop {
        fn attack(&self, case: &clio_attacks::Case) -> clio_attacks::Observed {
            let scenarios: [fn(); 6] = match case.id.as_str() {
                "attack-82" => [
                    the_reason_does_not_make_two_calls_different,
                    a_running_job_is_polled_freely_and_an_ended_one_is_not,
                    an_ended_jobs_waiting_output_is_read_freely_and_then_it_is_not,
                    the_same_write_five_times_is_still_a_loop,
                    two_writes_flipped_back_and_forth_are_still_a_loop,
                    two_edits_flipped_back_and_forth_are_still_a_loop,
                ],
                other => panic!("{other} is active but this target has no scenario for it"),
            };
            clio_attacks::Observed {
                refused: scenarios
                    .iter()
                    .all(|f| std::panic::catch_unwind(*f).is_ok()),
            }
        }
    }

    // S-47: attack 82 is active and refused; its scenarios are pure, so it runs on every machine.
    #[test]
    fn the_anti_loop_case_is_active_and_refused() {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testing/attacks/cases");
        let mine: Vec<clio_attacks::Case> = clio_attacks::load_cases(&dir)
            .unwrap()
            .into_iter()
            .filter(|c| c.id == "attack-82")
            .collect();
        assert_eq!(
            mine.len(),
            1,
            "attack-82 is missing in testing/attacks/cases"
        );
        assert_eq!(mine[0].status, clio_attacks::Status::Active);
        let report = clio_attacks::run(&mine, &AntiLoop);
        assert!(
            report.ok() && report.passed == ["attack-82"],
            "{}",
            report.line()
        );
    }

    // S-47: the key is the call's name and arguments: only a top-level `reason` is left out (one
    // inside an argument stays), and JSON's spacing and key order never made two calls differ.
    #[test]
    fn the_key_leaves_out_only_the_top_level_reason() {
        let a = json!({"command": "ls", "reason": "x", "o": {"reason": "y"}});
        assert_eq!(
            call_key("bash", &a),
            r#"bash:{"command":"ls","o":{"reason":"y"}}"#
        );
        let b: Value = serde_json::from_str(r#"{ "o" : {"reason":"y"}, "command":"ls" }"#).unwrap();
        assert_eq!(call_key("bash", &b), call_key("bash", &a));
        assert_ne!(
            call_key("bash", &json!({"command": "ls "})),
            call_key("bash", &json!({"command": "ls"}))
        );
        assert_eq!(call_key("bash", &json!("raw")), r#"bash:"raw""#);
    }

    // S-47: the cost is the real one Pi reports for each message, in dollars.
    #[test]
    fn the_cost_cap_counts_what_each_message_really_cost() {
        let mut g = guard(Budget {
            max_cost_micro: 250_000,
            ..budget()
        });
        assert_eq!(g.observe(&message_costing(0.1)), None);
        assert_eq!(g.observe(&message_costing(0.1)), None);
        assert_eq!(g.observe(&message_costing(0.1)), Some(Stop::Cost));
    }

    // S-47: the caps count what is paid: on a flat-rate plan nothing is, whatever the tokens are
    // worth, Pi says they cost or Pi leaves out; with a key, each message at its price. The value
    // the run loop puts in each event for the screens (`price`) changes none of it.
    #[test]
    fn only_what_is_paid_counts_against_the_caps() {
        let dear = Event::MessageEnd(MessageInfo {
            role: "assistant".into(),
            usage: Some(Usage {
                output: 100_000,
                cost: 50.0,
                ..Usage::default()
            }),
            model: Some("claude-opus-5-6".into()),
            ..MessageInfo::default()
        });
        let silent = Event::MessageEnd(MessageInfo {
            role: "assistant".into(),
            ..MessageInfo::default()
        });
        let run = |flat| {
            let t = tempfile::tempdir().unwrap();
            let day = Arc::new(Mutex::new(DayBudget::new(1_000)));
            let ledger = crate::spend::tests::ledger(t.path(), flat);
            let register = ledger.dir.join("1970-01.jsonl");
            let caps = Budget {
                max_cost_micro: 1_000,
                ..budget()
            };
            let mut g = guard_with(caps, Arc::new(FixedClock::new(0)), day.clone())
                .with_ledger(Arc::new(ledger));
            let stops: Vec<_> = [&dear, &silent, &dear]
                .into_iter()
                .map(|m| {
                    let mut m = m.clone();
                    g.price(&mut m);
                    if let Event::MessageEnd(MessageInfo { usage: Some(u), .. }) = &m {
                        assert_eq!((u.cost, u.plan, u.unpriced), (2.0, flat, false));
                    }
                    g.observe(&m)
                })
                .collect();
            let lines = std::fs::read_to_string(register).unwrap().lines().count();
            (stops, day.lock().unwrap().spent(0), lines)
        };
        assert_eq!(run(true), (vec![None; 3], 0, 3));
        // 100 000 tokens at $20 a million; what comes after the cap is still written.
        assert_eq!(run(false), (vec![Some(Stop::Cost); 3], 2_000_000, 3));
    }

    // S-47: time is cut by the clock even if Pi sends nothing.
    #[test]
    fn the_time_cap_stops_a_silent_run() {
        let clock = Arc::new(FixedClock::new(1_000));
        let day = Arc::new(Mutex::new(DayBudget::new(u64::MAX)));
        let mut g = guard_with(budget(), clock.clone(), day);
        assert_eq!(g.tick(), None);
        clock.advance(60_000);
        assert_eq!(g.tick(), Some(Stop::Time));
    }

    // S-47: the day's cap is shared by the runs of a session, not per prompt.
    #[test]
    fn the_day_cap_is_shared_by_the_runs_that_use_the_same_day() {
        let clock = Arc::new(FixedClock::new(0));
        let day = Arc::new(Mutex::new(DayBudget::new(150_000)));
        let mut first = guard_with(budget(), clock.clone(), day.clone());
        assert_eq!(first.observe(&message_costing(0.1)), None);
        let mut second = guard_with(budget(), clock, day);
        assert_eq!(second.observe(&message_costing(0.1)), Some(Stop::DayCost));
    }

    // Other events spend nothing: text, tool ends, a user message.
    #[test]
    fn events_that_spend_nothing_are_not_counted() {
        let mut g = guard(budget());
        for _ in 0..10 {
            assert_eq!(g.observe(&Event::TurnStart), None);
            assert_eq!(
                g.observe(&Event::ToolEnd {
                    id: "c".into(),
                    name: "read".into(),
                    result: json!({}),
                    is_error: false,
                    duration_ms: None
                }),
                None
            );
        }
        assert_eq!(g.stopped(), None);
    }
}
