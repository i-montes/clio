#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]
use std::path::PathBuf;

use clio_bench::{
    Check, Report, SingleCall, Task, Thresholds, load_tasks, regressions, request_for, run,
};
use clio_fake_llm::{Record, Replay, Response, Scripted, Tape};
use clio_trace::{FixedClock, Trace};

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("clio-bench-{name}-{}", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}

fn task(id: &str, input: &str, expect: &str) -> Task {
    Task {
        id: id.into(),
        input: input.into(),
        check: Check::Contains(expect.into()),
        max_steps: 1,
        max_cost_micro_usd: 1_000,
        max_duration_ms: 1_000,
        workspace: None,
        tags: vec![],
        sessions: vec![],
        dir: PathBuf::new(),
    }
}

fn trace(name: &str) -> (Trace, PathBuf) {
    let path = tmp(name);
    let t = Trace::open(&path, FixedClock::new(0)).expect("trace");
    t.set_price("fake", "replay-1", 0, 3_000_000, 15_000_000)
        .expect("price");
    (t, path)
}

/// A tape holding `answers` (input, answer) for the model `replay-1`.
fn tape(name: &str, answers: &[(&str, &str)]) -> PathBuf {
    let path = tmp(name);
    let record = Record::new(
        Scripted::new(answers.iter().map(|(_, a)| Response {
            content: (*a).into(),
            input_tokens: 10,
            output_tokens: 5,
        })),
        Tape::open(&path).expect("tape"),
    );
    for (input, _) in answers {
        use clio_fake_llm::Llm;
        record
            .complete(&request_for("replay-1", input))
            .expect("record");
    }
    path
}

fn agent(tape: &PathBuf) -> SingleCall {
    SingleCall {
        llm: Box::new(Replay::new(Tape::open(tape).expect("tape"))),
        provider: "fake".into(),
        model: "replay-1".into(),
    }
}

#[test]
fn two_replay_runs_give_exactly_the_same_report() {
    let tasks = [task("a", "¿2+2?", "4"), task("b", "¿capital?", "París")];
    let tape = tape("same-tape", &[("¿2+2?", "4"), ("¿capital?", "París")]);
    let report = |n: &str| {
        let (t, path) = trace(n);
        let r = run(&tasks, &agent(&tape), 3, &t).expect("run");
        let _ = std::fs::remove_file(path);
        r
    };
    assert_eq!(report("same-1"), report("same-2"));
}

#[test]
fn success_cost_and_time_come_back_and_every_run_is_stored_in_the_trace() {
    let tasks = [task("a", "¿2+2?", "4")];
    let tape = tape("stored-tape", &[("¿2+2?", "4")]);
    let (t, path) = trace("stored");
    let r = run(&tasks, &agent(&tape), 2, &t).expect("run");
    // 10 in * 3 + 5 out * 15 = 105 micro-USD per run
    assert_eq!(
        (r.runs, r.successes, r.cost_micro_usd, r.duration_ms),
        (2, 2, 210, 0)
    );
    let conn = rusqlite::Connection::open(&path).expect("open");
    let roots: i64 = conn
        .query_row("SELECT COUNT(*) FROM spans WHERE name = 'bench:a' AND json_extract(attrs, '$.success') = 1", [], |x| x.get(0))
        .expect("roots");
    let calls: i64 = conn
        .query_row("SELECT COUNT(*) FROM spans WHERE name = 'call' AND json_extract(attrs, '$.\"clio.prompt.version\"') = 'single-call@1'", [], |x| x.get(0))
        .expect("calls");
    assert_eq!((roots, calls), (2, 2));
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_task_with_no_recording_fails_instead_of_passing() {
    let tape = tape("missing-tape", &[("¿2+2?", "4")]);
    let (t, path) = trace("missing");
    let r = run(
        &[task("a", "¿2+2?", "4"), task("b", "nunca grabada", "x")],
        &agent(&tape),
        1,
        &t,
    )
    .expect("run");
    assert_eq!((r.runs, r.successes), (2, 1));
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_wrong_answer_or_a_blown_limit_is_a_failure() {
    let tape = tape("limits-tape", &[("q1", "otra cosa"), ("q2", "ok")]);
    let (t, path) = trace("limits");
    let mut dear = task("dear", "q2", "ok");
    dear.max_cost_micro_usd = 50; // the run costs 105
    let r = run(&[task("wrong", "q1", "ok"), dear], &agent(&tape), 1, &t).expect("run");
    assert_eq!(r.successes, 0);
    let _ = std::fs::remove_file(path);
}

fn report(runs: u32, successes: u32, cost: i64) -> Report {
    Report {
        runs,
        successes,
        cost_micro_usd: cost,
        duration_ms: 0,
        tasks: vec![],
    }
}

#[test]
fn the_gate_blocks_a_drop_in_success_or_a_rise_in_cost_and_lets_the_rest_through() {
    let limits = Thresholds {
        max_success_drop_points: 5.0,
        max_cost_rise_pct: 20.0,
    };
    let base = report(100, 90, 10_000);
    assert!(regressions(&base, &report(100, 90, 10_000), &limits).is_empty());
    assert!(regressions(&base, &report(100, 86, 10_000), &limits).is_empty());
    assert_eq!(
        regressions(&base, &report(100, 80, 10_000), &limits).len(),
        1
    );
    assert_eq!(
        regressions(&base, &report(100, 90, 12_500), &limits).len(),
        1
    );
    assert_eq!(
        regressions(&base, &report(100, 70, 15_000), &limits).len(),
        2
    );
}

#[test]
fn the_shipped_tasks_load_and_a_duplicate_id_or_unknown_field_is_refused() {
    let all = load_tasks(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tasks")).expect("tasks");
    let (single, agentic): (Vec<_>, Vec<_>) = all.iter().partition(|t| t.workspace.is_none());
    assert_eq!(single.len(), 20, "the trivial questions");
    assert!(agentic.len() >= 10, "the real tasks");
    for t in agentic {
        assert!(
            matches!(t.check, Check::Command(_)),
            "{} needs a command check",
            t.id
        );
        let workspace = t.dir.join(t.workspace.as_deref().expect("workspace"));
        assert!(workspace.is_dir(), "{}: no workspace folder", t.id);
        assert!(t.dir.join("check.py").is_file(), "{}: no check.py", t.id);
        assert!(!t.tags.is_empty(), "{} has no tags", t.id);
    }

    let dir = tmp("dups");
    std::fs::create_dir_all(&dir).expect("dir");
    let one = r#"{"id":"x","input":"i","check":{"kind":"equals","value":"v"},"max_steps":1,"max_cost_micro_usd":1,"max_duration_ms":1}"#;
    std::fs::write(dir.join("a.json"), one).expect("a");
    std::fs::write(dir.join("b.json"), one).expect("b");
    assert!(
        load_tasks(&dir)
            .expect_err("dup")
            .contains("duplicate task id")
    );
    std::fs::write(dir.join("b.json"), one.replace("\"id\"", "\"idd\"")).expect("b");
    assert!(load_tasks(&dir).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

fn task_file(dir: &std::path::Path, name: &str, id: &str, workspace: Option<&str>) {
    let ws = workspace.map_or(String::new(), |w| format!(",\"workspace\":{w:?}"));
    std::fs::create_dir_all(dir).expect("dir");
    std::fs::write(
        dir.join(name),
        format!(
            "{{\"id\":{id:?},\"input\":\"x\",\"check\":{{\"kind\":\"equals\",\"value\":\"y\"}},\"max_steps\":1,\"max_cost_micro_usd\":1,\"max_duration_ms\":1{ws}}}"
        ),
    )
    .expect("task");
}

// Second audit: a task is a file somebody wrote (a pull request can add one) and the nightly bench
// runs it. Its id becomes a folder name that is later deleted, and its workspace a folder that is
// copied: neither may point out of where it belongs.
#[test]
fn a_task_id_that_is_a_path_is_refused() {
    for bad in [
        "../../evil",
        "/etc",
        "a/b",
        "",
        ".hidden",
        "con espacio",
        &"x".repeat(100),
    ] {
        let dir = tmp("badid");
        task_file(&dir, "t.json", bad, None);
        let e = load_tasks(&dir).expect_err(bad);
        assert!(e.contains("task id"), "{bad:?}: {e}");
        let _ = std::fs::remove_dir_all(dir);
    }
    let dir = tmp("goodid");
    task_file(&dir, "t.json", "real-12-ssrf_webhook.v2", None);
    assert_eq!(load_tasks(&dir).expect("ok").len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_workspace_outside_the_task_folder_is_refused() {
    for bad in ["../outside", "/etc", "a/../../b", "./", ""] {
        let dir = tmp("badws");
        task_file(&dir, "t.json", "ok-1", Some(bad));
        let e = load_tasks(&dir).expect_err(bad);
        assert!(e.contains("workspace"), "{bad:?}: {e}");
        let _ = std::fs::remove_dir_all(dir);
    }
    let dir = tmp("goodws");
    task_file(&dir, "t.json", "ok-1", Some("workspace"));
    assert_eq!(load_tasks(&dir).expect("ok").len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_link_in_the_tasks_folder_is_not_followed() {
    let dir = tmp("links");
    task_file(&dir, "real.json", "real-1", None);
    // A folder that leads back to the top (a loop), and one that leads out to a task elsewhere.
    std::os::unix::fs::symlink(&dir, dir.join("loop")).expect("link");
    let elsewhere = tmp("elsewhere");
    task_file(&elsewhere, "alien.json", "alien-1", None);
    std::os::unix::fs::symlink(&elsewhere, dir.join("out")).expect("link");
    // And a file that is a link to a task file elsewhere.
    std::os::unix::fs::symlink(elsewhere.join("alien.json"), dir.join("alias.json")).expect("link");
    let (tx, rx) = std::sync::mpsc::channel();
    let d = dir.clone();
    std::thread::spawn(move || {
        let _ = tx.send(load_tasks(&d));
    });
    let tasks = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("loading followed a loop")
        .expect("tasks");
    let ids: Vec<_> = tasks.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(
        ids,
        ["real-1"],
        "a task behind a link is not part of the folder"
    );
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(elsewhere);
}

#[test]
fn a_json_file_inside_a_fixture_folder_is_not_taken_for_a_task() {
    let dir = tmp("fixture");
    std::fs::create_dir_all(dir.join("workspace")).expect("dir");
    std::fs::write(dir.join("workspace/config.json"), "{\"not\": \"a task\"}").expect("fixture");
    assert!(load_tasks(&dir).expect("tasks").is_empty());
    let _ = std::fs::remove_dir_all(dir);
}
