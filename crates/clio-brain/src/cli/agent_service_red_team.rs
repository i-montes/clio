//! Red team of agent services' boxes (S-78), 2026-12-06. Each test asserts the SAFE behaviour: one
//! that fails is a finding; one that passes is a defence that held, kept as a regression test.
#![allow(clippy::unwrap_used)]

use super::tests::{agent_in, agent_item, judge_off};
use super::*;

fn waiting_window(d: &Dirs, p: &Pending, g: &str) -> Result<Pending, String> {
    clio_toolhost::pending::approve_service(
        &crate::cli::pending::state(d),
        &p.id,
        (now_ms(), Some(g)),
        |_| Ok("x".into()),
    )
}

// HELD. Neither a permission window nor bypass answers a keep box or an unchanged-scope box (only
// the first box was tested): each stays waiting, nothing is registered.
#[test]
fn rt_no_window_or_bypass_answers_a_keep_or_unchanged_box() {
    let t = crate::cli::services::tests::tmp();
    let d = judge_off(t.path());
    let root = crate::cli::services::root(&d);
    for (i, trial) in ["20261206-100000-ab12", "unchanged"]
        .into_iter()
        .enumerate()
    {
        let p = agent_item(
            &d,
            &agent_in(&d),
            serde_json::json!({"trial": trial, "verdict": "tried", "draft": format!("s{i}")}),
        );
        for g in ["w1", "bypass-1"] {
            let e = waiting_window(&d, &p, g).unwrap_err();
            assert!(e.contains("only the person's own yes"), "{trial} {g}: {e}");
        }
    }
    assert!(crate::cli::skills::record(&root, "research").is_none());
    assert_eq!(crate::cli::pending::waiting(&d).len(), 2);
}

// HELD. The unchanged-scope shortcut cannot widen the scope: an item marked `unchanged` whose
// write or read folders, instruction or web tools differ from the registered version's is
// refused at the yes.
#[test]
fn rt_the_unchanged_shortcut_never_widens_a_scope() {
    let t = crate::cli::services::tests::tmp();
    let d = judge_off(t.path());
    let m = agent_in(&d);
    let p = agent_item(
        &d,
        &m,
        serde_json::json!({"trial": super::tests::tried_in(&d, &m), "verdict": "tried"}),
    );
    crate::cli::pending::approve(&d, &p.id).unwrap();
    std::fs::create_dir_all(d.home.join("Documents")).unwrap();
    let mut wider = m.clone();
    wider.reads = vec![d.home.join("Documents").display().to_string()];
    let mut more_web = m.clone();
    more_web
        .agent
        .as_mut()
        .unwrap()
        .web
        .push("tavily.crawl".into());
    for (i, w) in [wider, more_web].iter().enumerate() {
        let q = agent_item(
            &d,
            w,
            serde_json::json!({"trial": "unchanged", "draft": format!("u{i}")}),
        );
        let e = crate::cli::pending::approve(&d, &q.id).unwrap_err();
        assert!(e.contains("no longer the registered version"), "{e}");
    }
    let rec = crate::cli::skills::record(&crate::cli::services::root(&d), "research").unwrap();
    assert_eq!(rec.current, 1);
}

// FINDING (Minor, defence in depth). The keep yes trusts the item's `trial` field: any non-empty
// run id registers it, with no check that this trial ran (`trials/<id>/run.json`) nor that it ran
// this very manifest. Only Clio's own code writes items today (its state is masked from every
// tool and command), so this needs a forged item; the check would make the "tried before kept"
// promise hold by itself.
#[test]
fn rt_a_keep_box_needs_a_trial_that_ran_this_manifest() {
    let t = crate::cli::services::tests::tmp();
    let d = judge_off(t.path());
    let p = agent_item(
        &d,
        &agent_in(&d),
        serde_json::json!({"trial": "20991231-000000-ffff", "verdict": "tried"}),
    );
    let r = crate::cli::pending::approve(&d, &p.id);
    let rec = crate::cli::skills::record(&crate::cli::services::root(&d), "research");
    assert!(
        rec.is_none(),
        "kept with no trial on record ({r:?}): {:?}",
        rec.map(|r| r.versions)
    );
}

// HELD. `clio services trial <id>` (what a model would run, were Clio's data not masked) never
// tries an item still waiting, nor a keep box, nor twice.
#[test]
fn rt_a_trial_never_runs_without_the_persons_first_yes() {
    let t = crate::cli::services::tests::tmp();
    let d = judge_off(t.path());
    let waiting = agent_item(&d, &agent_in(&d), serde_json::json!({}));
    let e = trial_main_within(&d, &waiting.id, Duration::from_millis(300)).unwrap_err();
    assert!(
        e.contains("not an agent service the person said yes to"),
        "{e}"
    );
    let keep = agent_item(
        &d,
        &agent_in(&d),
        serde_json::json!({"trial": "r", "verdict": "tried", "draft": "k"}),
    );
    assert!(trial_main_within(&d, &keep.id, Duration::from_millis(300)).is_err());
    assert!(!crate::cli::services::root(&d).join(TRIALS).exists());
}
