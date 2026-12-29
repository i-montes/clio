//! Control layer: budgets cut hard in code (S-47), anti-loop, retries, checkpoints, plan check.

use clio_core::{Clock, Level};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const DAY_MS: i64 = 86_400_000;

/// Why a task was stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stop {
    Steps,
    Time,
    Cost,
    DayCost,
    DaySteps,
    Repeats,
    Retries,
}

impl Stop {
    /// Whether it only ends the turn: work that was asked for may go on in another one by itself.
    pub fn of_the_turn(self) -> bool {
        matches!(self, Self::Steps | Self::Time)
    }

    /// Which cap, with the setting that sets it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Steps => "the turn's step limit (limits.max_steps)",
            Self::Time => "the turn's time limit (limits.max_seconds)",
            Self::Cost => "the turn's cost limit (limits.max_cost_micro_usd)",
            Self::DayCost => "the day's spending limit (limits.day_cost_micro_usd)",
            Self::DaySteps => "the day's step limit (limits.day_steps)",
            Self::Repeats => "the anti-loop",
            Self::Retries => "the task's retry limit (3 retries, a fixed limit with no setting)",
        }
    }

    /// Why, in words for the person (it reaches the screen): which cap, and what they can say.
    /// Nothing goes on by itself after a cap, so nothing here says it will; only after the
    /// anti-loop may Clio go on by herself, another way (`tui::onward`).
    pub fn reason(self) -> &'static str {
        match self {
            Self::Steps => {
                "the turn's step limit (limits.max_steps): say \"go on\" and Clio continues from there"
            }
            Self::Time => {
                "the turn's time limit (limits.max_seconds): say \"go on\" and Clio continues from there"
            }
            Self::Cost => {
                "the turn's cost limit (limits.max_cost_micro_usd): say \"go on\" and Clio continues from there"
            }
            Self::DayCost => {
                "the day's spending limit (limits.day_cost_micro_usd): nothing goes on by itself: say \"go on\" after 00:00 UTC, or raise the limit"
            }
            Self::DaySteps => {
                "the day's step limit (limits.day_steps): nothing goes on by itself: say \"go on\" after 00:00 UTC, or raise the limit"
            }
            Self::Repeats => {
                "the same call again and again with nothing changed between (the anti-loop): Clio tells the model to take another way, by herself when she may go on alone, else when you say \"go on\""
            }
            Self::Retries => {
                "the task's retry limit (3 retries, a fixed limit with no setting): say \"go on\" and Clio continues from there"
            }
        }
    }

    /// What the model is told, as Clio's request, with the person's next message. A cap hands
    /// control back to the person: the model resumes only when that message asks it to.
    pub fn to_model(self) -> String {
        match self {
            Self::Repeats => "Clio stopped your last turn: you made the same call again and again with nothing changed between, and that work is not finished. Do not make that call again. If the person's message asks you to go on, go on another way within the task and its rules (if none is left, say in one line what is blocked); otherwise do what it asks, and say in one line that the stopped work is unfinished.".into(),
            s => format!(
                "Your last turn was stopped by Clio at {} before you ended it: that work is not finished. If the person's message asks you to go on, go on from where it stopped without repeating what is done; otherwise do what it asks, and say in one line that the stopped work is unfinished.",
                s.name()
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub max_steps: u32,
    pub max_ms: i64,
    pub max_cost_micro: u64,
    /// Times one action may run in a task (decision: only repetitions count, not "no progress").
    pub max_repeats: u32,
    pub max_retries: u32,
}

/// Spend and steps per UTC day, shared by every task. Resets when the day changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayBudget {
    pub max_cost_micro: u64,
    #[serde(default = "unlimited")]
    pub max_steps: u64,
    day: i64,
    spent_micro: u64,
    #[serde(default)]
    steps: u64,
    /// Where the day is kept between sessions (`kept`); `None`: in this process only.
    #[serde(skip)]
    file: Option<PathBuf>,
}

fn unlimited() -> u64 {
    u64::MAX
}

/// The day of a budget whose file is there but cannot be read: it keeps its spent state through
/// the first day it sees, and starts at zero only the day after.
const UNREADABLE: i64 = i64::MAX;

impl DayBudget {
    pub fn new(max_cost_micro: u64) -> Self {
        Self {
            max_cost_micro,
            max_steps: u64::MAX,
            day: i64::MIN,
            spent_micro: 0,
            steps: 0,
            file: None,
        }
    }

    /// The day as `file` keeps it, with these caps, saved there by `save`. No file starts the day
    /// at zero; a file that is there but cannot be read starts it spent (a broken file must not
    /// hand out a fresh budget), but only for a cap that is set: `u64::MAX` is no cap and a broken
    /// file cannot cut it.
    /// shortcut: two sessions open at once each keep their own count and the last save wins; a
    /// lock around load-add-save if they ever run side by side for long.
    pub fn kept(file: &Path, max_cost_micro: u64, max_steps: u64) -> Self {
        let mut d = match std::fs::read_to_string(file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::new(0),
            read => read
                .ok()
                .and_then(|t| serde_json::from_str::<Self>(&t).ok())
                .unwrap_or(Self {
                    day: UNREADABLE,
                    spent_micro: if max_cost_micro == u64::MAX {
                        0
                    } else {
                        max_cost_micro
                    },
                    steps: if max_steps == u64::MAX { 0 } else { max_steps },
                    ..Self::new(0)
                }),
        };
        d.max_cost_micro = max_cost_micro;
        d.max_steps = max_steps;
        d.file = Some(file.to_path_buf());
        d
    }

    /// Best effort: a day that cannot be saved still counts in this process.
    pub fn save(&self) {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let Some(file) = &self.file else { return };
        let Ok(text) = serde_json::to_string(self) else {
            return;
        };
        let tmp = file.with_extension("tmp");
        let _ = file
            .parent()
            .map_or(Ok(()), |d| {
                crate::pi::private_dir(d).map_err(|e| std::io::Error::other(e.to_string()))
            })
            .and_then(|()| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&tmp)
            })
            .and_then(|mut f| f.write_all(text.as_bytes()))
            .and_then(|()| std::fs::rename(&tmp, file));
    }

    pub fn spent(&mut self, now_ms: i64) -> u64 {
        let d = now_ms.div_euclid(DAY_MS);
        if self.day == UNREADABLE {
            self.day = d;
        } else if d != self.day {
            self.day = d;
            self.spent_micro = 0;
            self.steps = 0;
        }
        self.spent_micro
    }

    /// The steps of the day so far (after `spent` saw the time).
    pub fn steps(&self) -> u64 {
        self.steps
    }
}

/// What the day in `file` has counted at `now_ms`: micro-USD and steps. Nothing for a day with
/// no file, another day's file, or one that cannot be read.
pub fn today(file: &Path, now_ms: i64) -> (u64, u64) {
    // Caps of 0: a file that cannot be read counts as nothing spent, and nothing is saved.
    let mut d = DayBudget::kept(file, 0, 0);
    (d.spent(now_ms), d.steps())
}

/// The state that survives a restart; plain data, so a reload is identical.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub task_id: String,
    pub level: Level,
    pub budget: Budget,
    pub steps: u32,
    pub cost_micro: u64,
    pub elapsed_ms: i64,
    pub retries: u32,
    pub action_counts: BTreeMap<String, u32>,
    /// Position in the plan, when there is one.
    pub plan_pos: usize,
}

impl Checkpoint {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

pub struct Controller<C: Clock> {
    clock: C,
    started_ms: i64,
    state: Checkpoint,
    halted: Option<Stop>,
}

impl<C: Clock> Controller<C> {
    pub fn new(clock: C, task_id: &str, level: Level, budget: Budget) -> Self {
        let started_ms = clock.now_ms();
        let state = Checkpoint {
            task_id: task_id.into(),
            level,
            budget,
            steps: 0,
            cost_micro: 0,
            elapsed_ms: 0,
            retries: 0,
            action_counts: BTreeMap::new(),
            plan_pos: 0,
        };
        Self {
            clock,
            started_ms,
            state,
            halted: None,
        }
    }

    /// Continue a task from a checkpoint; the time already used still counts.
    pub fn resume(clock: C, state: Checkpoint) -> Self {
        let started_ms = clock.now_ms() - state.elapsed_ms;
        Self {
            clock,
            started_ms,
            state,
            halted: None,
        }
    }

    pub fn checkpoint(&self) -> Checkpoint {
        let mut c = self.state.clone();
        c.elapsed_ms = self.clock.now_ms() - self.started_ms;
        c
    }

    pub fn halted(&self) -> Option<Stop> {
        self.halted
    }

    pub fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// `ms` of the time so far do not count toward `max_ms` (time spent where other caps hold).
    pub fn exclude_ms(&mut self, ms: i64) {
        self.started_ms = self.started_ms.saturating_add(ms.max(0));
    }

    /// Levels 0 and 1 skip contract and planner. Nothing else in this type looks at the level:
    /// budget and anti-loop apply to every level.
    pub fn needs_contract_and_planner(&self) -> bool {
        self.state.level >= Level::Full
    }

    fn stop(&mut self, s: Stop) -> Result<(), Stop> {
        self.halted = Some(s);
        Err(s)
    }

    /// The hard limits, checked without counting a step: call it before spending anything (a
    /// model call) when the action is not known yet. Once a limit is hit the controller stays stopped.
    pub fn check_limits(&mut self, est_cost_micro: u64, day: &mut DayBudget) -> Result<(), Stop> {
        if let Some(s) = self.halted {
            return Err(s);
        }
        let now = self.clock.now_ms();
        let b = self.state.budget;
        if self.state.steps >= b.max_steps {
            return self.stop(Stop::Steps);
        }
        if now - self.started_ms >= b.max_ms {
            return self.stop(Stop::Time);
        }
        if self.state.cost_micro.saturating_add(est_cost_micro) > b.max_cost_micro {
            return self.stop(Stop::Cost);
        }
        if day.spent(now).saturating_add(est_cost_micro) > day.max_cost_micro {
            return self.stop(Stop::DayCost);
        }
        if day.steps >= day.max_steps {
            return self.stop(Stop::DaySteps);
        }
        Ok(())
    }

    /// Call before every step. `est_cost_micro` is reserved up front so the cap is never crossed.
    /// Once a limit is hit the controller stays stopped.
    pub fn begin_step(
        &mut self,
        action: &str,
        est_cost_micro: u64,
        day: &mut DayBudget,
    ) -> Result<(), Stop> {
        self.check_limits(est_cost_micro, day)?;
        let b = self.state.budget;
        let n = self.state.action_counts.entry(action.into()).or_insert(0);
        if *n >= b.max_repeats {
            return self.stop(Stop::Repeats);
        }
        *n += 1;
        self.state.steps += 1;
        day.steps += 1;
        // Charge the reservation now; `settle` corrects it when the real cost is known.
        self.state.cost_micro += est_cost_micro;
        day.spent_micro += est_cost_micro;
        Ok(())
    }

    /// Something changed (a file was written): no call before it repeats one after it, but those
    /// that `keep` names still count (the writes, so flipping between two is still a loop).
    pub fn forget_repeats(&mut self, keep: impl Fn(&str) -> bool) {
        self.state.action_counts.retain(|a, _| keep(a));
    }

    /// `action` counts from zero again (its answer showed something still moving).
    pub fn forget(&mut self, action: &str) {
        self.state.action_counts.remove(action);
    }

    /// Replace the reservation with the real cost. A real cost above the cap stops the task.
    pub fn settle(&mut self, est_cost_micro: u64, real_cost_micro: u64, day: &mut DayBudget) {
        // Saturating: the real cost comes from numbers the adapter or Pi report, and a sum that wraps
        // (release) or panics (debug) would let a huge cost slip under the cap.
        // The day first rolls to today, or a cost settled before any step was checked would be
        // added to an old day and wiped by the next check.
        day.spent(self.clock.now_ms());
        self.state.cost_micro = self
            .state
            .cost_micro
            .saturating_sub(est_cost_micro)
            .saturating_add(real_cost_micro);
        day.spent_micro = day
            .spent_micro
            .saturating_sub(est_cost_micro)
            .saturating_add(real_cost_micro);
        if self.state.cost_micro > self.state.budget.max_cost_micro {
            self.halted = Some(Stop::Cost);
        } else if day.spent_micro > day.max_cost_micro {
            self.halted = Some(Stop::DayCost);
        }
    }

    pub fn try_retry(&mut self) -> Result<(), Stop> {
        if self.state.retries >= self.state.budget.max_retries {
            return self.stop(Stop::Retries);
        }
        self.state.retries += 1;
        Ok(())
    }

    /// Check `action` against the plan before it runs; advances the plan on a match.
    pub fn check_plan(&mut self, plan: &Plan, action: &Action) -> Result<(), PlanError> {
        match plan.steps.get(self.state.plan_pos) {
            None => Err(PlanError::PlanFinished),
            Some(want) if want == action => {
                self.state.plan_pos += 1;
                Ok(())
            }
            Some(want) => Err(PlanError::Mismatch {
                expected: want.clone(),
                got: action.clone(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub tool: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub steps: Vec<Action>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    PlanFinished,
    Mismatch { expected: Action, got: Action },
}

/// Can the rules allow this action at all? Runs on every action.
pub trait FeasibilityValidator {
    fn check(&self, action: &Action) -> Result<(), String>;
}

/// Simple validator: a list of denied tools and a list of denied target prefixes.
pub struct DenyRules {
    pub denied_tools: Vec<String>,
    pub denied_target_prefixes: Vec<String>,
}

impl FeasibilityValidator for DenyRules {
    fn check(&self, a: &Action) -> Result<(), String> {
        if self.denied_tools.contains(&a.tool) {
            return Err(format!("tool {} is not allowed", a.tool));
        }
        if let Some(p) = self
            .denied_target_prefixes
            .iter()
            .find(|p| a.target.starts_with(p.as_str()))
        {
            return Err(format!("target under {p} is not allowed"));
        }
        Ok(())
    }
}

/// What a fresh-context retry gets instead of the old transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidencePackage {
    pub goal: String,
    pub attempt: u32,
    pub failures: Vec<Failure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub step: String,
    pub reason: String,
    pub evidence: String,
}

/// Model output is untrusted until a filter lets it through.
pub trait OutputFilter {
    fn filter(&self, output: &str) -> Result<String, String>;
}

/// Example filter: length cap, no control characters, no known injection phrases.
pub struct BasicFilter {
    pub max_len: usize,
    pub banned_phrases: Vec<String>,
}

impl OutputFilter for BasicFilter {
    fn filter(&self, output: &str) -> Result<String, String> {
        if output.len() > self.max_len {
            return Err("output too long".into());
        }
        let low = output.to_lowercase();
        if let Some(p) = self
            .banned_phrases
            .iter()
            .find(|p| low.contains(p.as_str()))
        {
            return Err(format!("output contains {p:?}"));
        }
        Ok(output
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const ALL: [Stop; 7] = [
        Stop::Steps,
        Stop::Time,
        Stop::Cost,
        Stop::DayCost,
        Stop::DaySteps,
        Stop::Repeats,
        Stop::Retries,
    ];

    // S-47: a stop names its cap and what the person can say; it never promises what nothing does
    #[test]
    fn every_stop_says_which_cap_and_what_to_say() {
        let turn = ": say \"go on\" and Clio continues from there";
        let day = ": nothing goes on by itself: say \"go on\" after 00:00 UTC, or raise the limit";
        for (s, name, tail) in [
            (
                Stop::Steps,
                "the turn's step limit (limits.max_steps)",
                turn,
            ),
            (
                Stop::Time,
                "the turn's time limit (limits.max_seconds)",
                turn,
            ),
            (
                Stop::Cost,
                "the turn's cost limit (limits.max_cost_micro_usd)",
                turn,
            ),
            (
                Stop::DayCost,
                "the day's spending limit (limits.day_cost_micro_usd)",
                day,
            ),
            (
                Stop::DaySteps,
                "the day's step limit (limits.day_steps)",
                day,
            ),
        ] {
            assert_eq!(s.name(), name);
            assert_eq!(s.reason(), format!("{name}{tail}"));
        }
        assert_eq!(Stop::Repeats.name(), "the anti-loop");
        assert_eq!(
            Stop::Repeats.reason(),
            "the same call again and again with nothing changed between (the anti-loop): Clio tells the model to take another way, by herself when she may go on alone, else when you say \"go on\""
        );
        // A fixed limit: it names that it has no setting, and what to say, like the others.
        let retries = "the task's retry limit (3 retries, a fixed limit with no setting)";
        assert_eq!(Stop::Retries.name(), retries);
        assert_eq!(Stop::Retries.reason(), format!("{retries}{turn}"));
        for s in ALL {
            for promise in ["tomorrow", "I go on", "will continue"] {
                assert!(!s.reason().contains(promise), "{s:?}: {promise}");
                assert!(!s.to_model().contains(promise), "{s:?}: {promise}");
            }
        }
        // A cap hands control back to the person: the model resumes only when asked to.
        assert_eq!(
            Stop::Repeats.to_model(),
            "Clio stopped your last turn: you made the same call again and again with nothing changed between, and that work is not finished. Do not make that call again. If the person's message asks you to go on, go on another way within the task and its rules (if none is left, say in one line what is blocked); otherwise do what it asks, and say in one line that the stopped work is unfinished."
        );
        assert_eq!(
            Stop::Cost.to_model(),
            "Your last turn was stopped by Clio at the turn's cost limit (limits.max_cost_micro_usd) before you ended it: that work is not finished. If the person's message asks you to go on, go on from where it stopped without repeating what is done; otherwise do what it asks, and say in one line that the stopped work is unfinished."
        );
    }

    #[test]
    fn a_stop_is_kept_by_its_name_and_read_back() {
        for s in ALL {
            let t = serde_json::to_string(&s).unwrap();
            assert_eq!(serde_json::from_str::<Stop>(&t).unwrap(), s);
        }
    }
}
