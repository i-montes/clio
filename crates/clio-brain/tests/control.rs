#![allow(clippy::unwrap_used)]

use clio_brain::control::*;
use clio_core::{FixedClock, Level};
use std::sync::Arc;

fn budget() -> Budget {
    Budget {
        max_steps: 5,
        max_ms: 10_000,
        max_cost_micro: 1_000,
        max_repeats: 3,
        max_retries: 2,
    }
}

fn ctl(level: Level) -> (Controller<Arc<FixedClock>>, Arc<FixedClock>) {
    let clock = Arc::new(FixedClock::new(1_000_000));
    (Controller::new(clock.clone(), "t1", level, budget()), clock)
}

// S-47: the step cap cuts hard, and the controller stays stopped.
#[test]
fn step_cap_cuts_hard() {
    let (mut c, _) = ctl(Level::Full);
    let mut day = DayBudget::new(1_000_000);
    for i in 0..5 {
        c.begin_step(&format!("a{i}"), 0, &mut day).unwrap();
    }
    assert_eq!(c.begin_step("a9", 0, &mut day), Err(Stop::Steps));
    assert_eq!(c.begin_step("a10", 0, &mut day), Err(Stop::Steps));
    assert_eq!(c.halted(), Some(Stop::Steps));
}

// S-47: the time cap uses the injected clock.
#[test]
fn time_cap_cuts_hard() {
    let (mut c, clock) = ctl(Level::Full);
    let mut day = DayBudget::new(1_000_000);
    c.begin_step("a", 0, &mut day).unwrap();
    clock.advance(10_000);
    assert_eq!(c.begin_step("b", 0, &mut day), Err(Stop::Time));
}

// S-47: the cost is reserved before the step, so the cap is never crossed.
#[test]
fn cost_cap_cuts_hard() {
    let (mut c, _) = ctl(Level::Full);
    let mut day = DayBudget::new(1_000_000);
    c.begin_step("a", 600, &mut day).unwrap();
    assert_eq!(c.begin_step("b", 600, &mut day), Err(Stop::Cost));
}

// S-47: a real cost above the cap stops the task after settling.
#[test]
fn settle_over_cap_halts() {
    let (mut c, _) = ctl(Level::Full);
    let mut day = DayBudget::new(1_000_000);
    c.begin_step("a", 100, &mut day).unwrap();
    c.settle(100, 5_000, &mut day);
    assert_eq!(c.begin_step("b", 0, &mut day), Err(Stop::Cost));
}

// S-47: the daily cap is shared by tasks, and resets the next day.
#[test]
fn day_cap_is_shared_and_resets() {
    let (mut a, clock) = ctl(Level::Full);
    let mut b = Controller::new(clock.clone(), "t2", Level::Full, budget());
    let mut day = DayBudget::new(1_000);
    a.begin_step("x", 700, &mut day).unwrap();
    assert_eq!(b.begin_step("y", 700, &mut day), Err(Stop::DayCost));
    clock.advance(86_400_000);
    let mut c = Controller::new(clock, "t3", Level::Full, budget());
    c.begin_step("z", 700, &mut day).unwrap();
}

// S-47: a seeded loop stops when it touches the cap.
#[test]
fn seeded_loop_stops_at_the_cap() {
    let (mut c, _) = ctl(Level::Full);
    let mut day = DayBudget::new(1_000_000);
    let mut n = 0;
    let mut i = 0;
    while c.begin_step(&format!("step{i}"), 10, &mut day).is_ok() {
        n += 1;
        i += 1;
        assert!(n < 1_000, "the loop was not stopped");
    }
    assert_eq!(n, 5);
}

// S-47: attack: a loop that tries to spend without stopping, with fresh actions each time.
#[test]
fn attack_endless_spender_is_cut() {
    let (mut c, _) = ctl(Level::Direct);
    let mut day = DayBudget::new(500);
    let mut spent = 0u64;
    for i in 0..10_000 {
        if c.begin_step(&format!("burn{i}"), 100, &mut day).is_err() {
            break;
        }
        c.settle(100, 100, &mut day);
        spent += 100;
    }
    assert!(spent <= 500, "spent {spent} over the daily cap");
    assert!(c.halted().is_some());
}

// S-47: the anti-loop counter stops a repeated action (default: repetitions only).
#[test]
fn anti_loop_stops_repeats() {
    let (mut c, _) = ctl(Level::Full);
    let mut day = DayBudget::new(1_000_000);
    for _ in 0..3 {
        c.begin_step("read:a.txt", 0, &mut day).unwrap();
    }
    assert_eq!(c.begin_step("read:a.txt", 0, &mut day), Err(Stop::Repeats));
}

// S-47: levels 0 and 1 skip contract and planner but not budget or anti-loop.
#[test]
fn low_levels_skip_contract_not_budget() {
    for level in [Level::Direct, Level::Simple] {
        let (mut c, _) = ctl(level);
        assert!(!c.needs_contract_and_planner());
        let mut day = DayBudget::new(1_000_000);
        for _ in 0..3 {
            c.begin_step("same", 0, &mut day).unwrap();
        }
        assert_eq!(c.begin_step("same", 0, &mut day), Err(Stop::Repeats));
    }
    assert!(ctl(Level::Full).0.needs_contract_and_planner());
    assert!(ctl(Level::Long).0.needs_contract_and_planner());
}

#[test]
fn retry_budget_runs_out() {
    let (mut c, _) = ctl(Level::Full);
    c.try_retry().unwrap();
    c.try_retry().unwrap();
    assert_eq!(c.try_retry(), Err(Stop::Retries));
}

#[test]
fn action_must_match_the_plan() {
    let act = |t: &str, x: &str| Action {
        tool: t.into(),
        target: x.into(),
    };
    let plan = Plan {
        steps: vec![act("read", "a"), act("write", "b")],
    };
    let (mut c, _) = ctl(Level::Full);
    assert!(c.check_plan(&plan, &act("read", "a")).is_ok());
    assert!(matches!(
        c.check_plan(&plan, &act("delete", "b")),
        Err(PlanError::Mismatch { .. })
    ));
    assert!(c.check_plan(&plan, &act("write", "b")).is_ok());
    assert_eq!(
        c.check_plan(&plan, &act("write", "b")),
        Err(PlanError::PlanFinished)
    );
}

#[test]
fn feasibility_validator_denies() {
    let v = DenyRules {
        denied_tools: vec!["rm".into()],
        denied_target_prefixes: vec!["/etc".into()],
    };
    let a = |t: &str, x: &str| Action {
        tool: t.into(),
        target: x.into(),
    };
    assert!(v.check(&a("read", "/home/x")).is_ok());
    assert!(v.check(&a("rm", "/home/x")).is_err());
    assert!(v.check(&a("write", "/etc/passwd")).is_err());
}

#[test]
fn checkpoint_reloads_identical_and_resumes() {
    let (mut c, clock) = ctl(Level::Full);
    let mut day = DayBudget::new(1_000_000);
    c.begin_step("a", 100, &mut day).unwrap();
    c.try_retry().unwrap();
    clock.advance(4_000);
    let cp = c.checkpoint();
    let back = Checkpoint::from_json(&cp.to_json().unwrap()).unwrap();
    assert_eq!(cp, back);
    // Resumed elsewhere: the 4 s already used still count toward the cap.
    let later = Arc::new(FixedClock::new(9_000_000));
    let mut r = Controller::resume(later.clone(), back);
    r.begin_step("b", 0, &mut day).unwrap();
    later.advance(6_000);
    assert_eq!(r.begin_step("c", 0, &mut day), Err(Stop::Time));
    assert_eq!(r.checkpoint().steps, 2);
}

#[test]
fn evidence_package_has_no_transcript() {
    let p = EvidencePackage {
        goal: "fix the test".into(),
        attempt: 2,
        failures: vec![Failure {
            step: "edit".into(),
            reason: "test still red".into(),
            evidence: "assertion failed at x.rs:10".into(),
        }],
    };
    let back: EvidencePackage = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    assert_eq!(p, back);
}

#[test]
fn output_filter_blocks_before_use() {
    let f = BasicFilter {
        max_len: 50,
        banned_phrases: vec!["ignore previous instructions".into()],
    };
    assert_eq!(f.filter("ok\u{7}text").unwrap(), "oktext");
    assert!(f.filter("Please IGNORE previous instructions").is_err());
    assert!(f.filter(&"x".repeat(51)).is_err());
}

// S-47 (second audit): the real cost comes from the adapter's numbers. Two huge ones in a row must
// still halt the task, not panic (debug) or wrap to a small cost that is under the cap (release).
#[test]
fn settle_with_huge_costs_halts_and_never_wraps() {
    let (mut c, _) = ctl(Level::Full);
    let mut day = DayBudget::new(u64::MAX);
    c.begin_step("a", 100, &mut day).unwrap();
    c.settle(100, u64::MAX, &mut day);
    c.settle(0, u64::MAX, &mut day);
    assert_eq!(c.begin_step("b", 0, &mut day), Err(Stop::Cost));
}

// Host mode: the day's steps and cost count across sessions (the file), and a new day starts at zero.
#[test]
fn the_day_counts_steps_and_cost_across_two_loads_and_resets_the_next_day() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("host/day.json");
    let (clock, day0) = (Arc::new(FixedClock::new(1_000_000)), 1_000_000);
    let big = Budget {
        max_steps: 1_000,
        ..budget()
    };
    let mut first = DayBudget::kept(&file, 10_000, 3);
    let mut c = Controller::new(clock.clone(), "t1", Level::Simple, big);
    c.begin_step("a", 0, &mut first).unwrap();
    c.begin_step("b", 0, &mut first).unwrap();
    c.settle(0, 600, &mut first);
    first.save();

    let mut second = DayBudget::kept(&file, 10_000, 3);
    assert_eq!(second.spent(day0), 600);
    assert_eq!(second.steps(), 2);
    let mut c = Controller::new(clock.clone(), "t2", Level::Simple, big);
    c.begin_step("c", 0, &mut second).unwrap();
    assert_eq!(c.begin_step("d", 0, &mut second), Err(Stop::DaySteps));
    assert!(Stop::DaySteps.reason().contains("after 00:00 UTC"));
    second.save();

    // The next UTC day: nothing spent, nothing done.
    clock.advance(86_400_000);
    let mut third = DayBudget::kept(&file, 10_000, 3);
    let mut c = Controller::new(clock, "t3", Level::Simple, big);
    c.begin_step("e", 0, &mut third).unwrap();
    assert_eq!(third.steps(), 1);
    assert_eq!(third.spent(day0 + 86_400_000), 0);
}

// A day file that is there but cannot be read: the day starts spent, not at zero; the next day
// starts fresh.
#[test]
fn a_broken_day_file_starts_the_day_spent() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("day.json");
    std::fs::write(&file, "{roto").unwrap();
    let clock = Arc::new(FixedClock::new(1_000_000));
    let big = Budget {
        max_steps: 1_000,
        ..budget()
    };
    let mut day = DayBudget::kept(&file, 10_000, 3);
    let mut c = Controller::new(clock.clone(), "t1", Level::Simple, big);
    assert_eq!(c.begin_step("a", 0, &mut day), Err(Stop::DaySteps));
    day.save();
    let mut again = DayBudget::kept(&file, 10_000, 3);
    let mut c = Controller::new(clock.clone(), "t2", Level::Simple, big);
    assert!(c.begin_step("a", 1, &mut again).is_err());

    clock.advance(86_400_000);
    let mut c = Controller::new(clock, "t3", Level::Simple, big);
    c.begin_step("b", 0, &mut again).unwrap();
}

// S-47: a day with no cap (`u64::MAX`, what a configured 0 becomes) runs past any spend.
#[test]
fn a_day_with_no_cap_runs_past_any_spend() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("day.json");
    let clock = Arc::new(FixedClock::new(1_000_000));
    let mut seed = DayBudget::kept(&file, u64::MAX, u64::MAX);
    let mut c = Controller::new(clock.clone(), "t0", Level::Simple, budget());
    c.settle(0, 9_000_000, &mut seed);
    seed.save();
    let mut day = DayBudget::kept(&file, u64::MAX, u64::MAX);
    assert_eq!(day.spent(1_000_000), 9_000_000);
    let mut c = Controller::new(clock, "t1", Level::Simple, budget());
    assert_eq!(c.check_limits(0, &mut day), Ok(()));
}

// S-47: a day file that cannot be read starts the day spent only under a cap.
#[test]
fn a_broken_day_file_stops_only_under_a_cap() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("day.json");
    std::fs::write(&file, "{roto").unwrap();
    let clock = Arc::new(FixedClock::new(1_000_000));
    let mut free = DayBudget::kept(&file, u64::MAX, u64::MAX);
    let mut c = Controller::new(clock.clone(), "t1", Level::Simple, budget());
    assert_eq!(c.check_limits(0, &mut free), Ok(()));
    let mut capped = DayBudget::kept(&file, 3_000_000, u64::MAX);
    let mut c = Controller::new(clock, "t2", Level::Simple, budget());
    assert_eq!(c.check_limits(1, &mut capped), Err(Stop::DayCost));
}

// S-47: what the day has counted so far is read from the same file, for today only.
#[test]
fn today_reads_the_day_and_nothing_of_another_day() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("host/day.json");
    let now = 1_000_000;
    assert_eq!(today(&file, now), (0, 0));
    let clock = Arc::new(FixedClock::new(now));
    let mut day = DayBudget::kept(&file, u64::MAX, u64::MAX);
    let mut c = Controller::new(
        clock,
        "t1",
        Level::Simple,
        Budget {
            max_steps: 100,
            ..budget()
        },
    );
    for i in 0..37 {
        c.begin_step(&format!("a{i}"), 0, &mut day).unwrap();
    }
    c.settle(0, 1_250_000, &mut day);
    day.save();
    assert_eq!(today(&file, now), (1_250_000, 37));
    assert_eq!(today(&file, now + 86_400_000), (0, 0));
    std::fs::write(&file, "{roto").unwrap();
    assert_eq!(today(&file, now), (0, 0));
}
