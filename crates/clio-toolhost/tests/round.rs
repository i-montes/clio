//! A round's tool host (`--unattended`, S-71): nobody watches it, so it only reads. What changes
//! something or reaches out is refused outright and nothing waits for the person, no permission
//! window covers it, and a judge that does not answer withholds the text. Commands run with `bwrap` only
//! where it works here (else the parts that need them say `SKIPPED`).
#![allow(clippy::unwrap_used)]
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::path::PathBuf;
use std::sync::Arc;

use clio_toolhost::ask::HostRules;
use clio_toolhost::pending;
use clio_toolhost::{
    Config, Found, HostCfg, JailMode, Judging, MemoryItem, MemoryPort, ProposalDraft, Proposed,
    ROUND_ONLY_READS, Request, Response, TextVerdict, ToolHost, grant,
};
use serde_json::{Value, json};
use tempfile::TempDir;

/// A judge that is on, flags `AI AGENT` and does not answer about `SILENT`.
struct Judge;

impl MemoryPort for Judge {
    fn propose(&self, _: &ProposalDraft, _: &str, _: &Judging) -> Result<Proposed, String> {
        Err("no".into())
    }
    fn search(&self, _: &str, _: usize) -> Result<Found, String> {
        Err("no".into())
    }
    fn get(&self, _: i64) -> Result<MemoryItem, String> {
        Err("no".into())
    }
    fn judge_on(&self) -> bool {
        true
    }
    fn judge_text(&self, text: &str, _: &str) -> TextVerdict {
        if text.contains("SILENT") {
            TextVerdict::NoAnswer
        } else if text.contains("AI AGENT") {
            TextVerdict::Injection
        } else {
            TextVerdict::Clean
        }
    }
}

struct Env {
    _t: TempDir,
    home: PathBuf,
    state: PathBuf,
    run: PathBuf,
    host: ToolHost,
}

/// A host-mode tool host on folders of its own; `unattended`: a round's. Its home is outside the
/// host's `/tmp` (a read-only command has a `/tmp` of its own).
fn env(unattended: bool) -> Env {
    env_with(|c| c.unattended = unattended)
}

/// `env`, its configuration changed by `f` before the tool host starts.
fn env_with(f: impl FnOnce(&mut Config)) -> Env {
    let t = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let r = t.path().canonicalize().unwrap();
    let (home, data) = (r.join("home"), r.join("clio/data"));
    for d in [&home, &data] {
        std::fs::create_dir_all(d).unwrap();
    }
    let mut c = Config::new(&home, &r.join("scratch"), &data.join("runs/r1"));
    c.jail = JailMode::Auto;
    c.memory = Some(Arc::new(Judge));
    c.host = Some(HostCfg {
        home: home.clone(),
        state: data.join("host"),
        control: vec![data.clone()],
        rules: HostRules::factory(),
        run: "r1".into(),
        launcher: Some(clio_node::Launcher::Bwrap),
        ssh: None,
    });
    f(&mut c);
    Env {
        home,
        state: data.join("host"),
        run: data.join("runs/r1"),
        host: ToolHost::new(c).unwrap(),
        _t: t,
    }
}

fn call(e: &Env, tool: &str, args: Value) -> Response {
    e.host.handle(Request {
        id: "i1".into(),
        tool: tool.into(),
        args,
        session: "s".into(),
        call_id: "c1".into(),
        tainted: false,
    })
}

/// The jail runs here; without it a test that needs it is skipped, and fails under
/// `CLIO_REQUIRE_JAIL`.
fn exec_ok(e: &Env) -> bool {
    match e.host.exec_available() {
        Ok(()) => true,
        Err(why) => {
            assert!(
                std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
                "CLIO_REQUIRE_JAIL is set and the jail is not available: {why}"
            );
            eprintln!("SKIPPED (the host launcher cannot run here, exec was not tested): {why}");
            false
        }
    }
}

// S-71: a round changes nothing: a write, an edit, a folder, a background command, every act on
// what Clio created but `status` and `logs`, a skill, a service, a server, a block change and a
// secret are refused outright with a fixed text; a plain read works, and so does asking the
// service manager or this machine's Docker what they have; what reaches out (the network, a
// program that does by itself, `sudo`), a change to a unit and a listed command are refused the
// same way; nothing waits for the person; its commands cannot write the machine.
#[test]
fn a_round_only_reads_and_what_reaches_out_is_refused() {
    let e = env(true);
    let f = e.home.join("notes.txt");
    std::fs::write(&f, "old").unwrap();
    let path = f.to_string_lossy().into_owned();
    for (tool, args) in [
        ("fs_write", json!({"path": path, "content": "new"})),
        (
            "fs_mkdir",
            json!({"path": e.home.join("d").to_string_lossy()}),
        ),
        ("exec", json!({"command": "echo hi", "background": true})),
        (
            "service_manage",
            json!({"name": "backup", "action": "off", "reason": "r"}),
        ),
        (
            "skill_manage",
            json!({"name": "x", "action": "remove", "reason": "r"}),
        ),
        (
            "mcp_manage",
            json!({"name": "time", "action": "on", "reason": "r"}),
        ),
        ("skill_write", json!({"name": "x"})),
        ("skill_add", json!({"source": "a/b", "reason": "r"})),
        ("skill_report", json!({"name": "x", "ok": false})),
        ("service_write", json!({"name": "x"})),
        ("mcp_propose", json!({"package": "x"})),
        (
            "memory_block_edit",
            json!({"block": "reglas", "action": "add", "content": "x"}),
        ),
        ("memory_update", json!({"id": 1, "text": "x"})),
        ("memory_consolidate", json!({"ids": "1, 2", "text": "x"})),
        ("memory_forget", json!({"id": 1})),
        ("memory_pin", json!({"id": 1})),
        ("memory_revert", json!({"change": 1})),
        ("request_secret", json!({"name": "x"})),
    ] {
        let r = call(&e, tool, args);
        assert!(!r.ok, "{tool}: {r:?}");
        assert_eq!(r.decision.rule, "round/read-only", "{tool}: {r:?}");
        assert!(r.content.ends_with(ROUND_ONLY_READS), "{tool}: {r:?}");
    }
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "old");
    assert!(!e.home.join("d").exists());
    assert!(
        pending::list(&e.state).is_empty(),
        "nothing waits for what is refused"
    );
    // Looking at what Clio created is not refused by the round (it may fail for its own reasons).
    let r = call(&e, "service_manage", json!({"action": "status"}));
    assert_ne!(r.decision.rule, "round/read-only", "{r:?}");
    let r = call(&e, "fs_read", json!({"path": path}));
    assert!(r.ok && r.content.contains("old"), "{r:?}");
    if !exec_ok(&e) {
        return;
    }
    let o = call(&e, "exec", json!({"command": "cat notes.txt"}));
    assert!(o.ok && o.content.contains("old"), "{o:?}");
    // The machine is read-only to its commands: the home cannot be written.
    let o = call(
        &e,
        "exec",
        json!({"command": "echo new > notes.txt; echo $?"}),
    );
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "old", "{o:?}");
    for args in [
        json!({"command": "echo hi", "network": true}),
        json!({"command": "ssh host true"}),
        json!({"command": "sudo -n true"}),
        json!({"command": "rm -r ~/old.bak"}),
        // The service manager's sockets are visible: reading through them runs, a change does not.
        json!({"command": "systemctl --user restart backup"}),
        json!({"command": "systemctl > status restart backup"}),
        json!({"command": "docker system df; docker push x/y"}),
    ] {
        let o = call(&e, "exec", args.clone());
        assert!(!o.ok, "{args}: {o:?}");
        assert_eq!(o.decision.rule, "round/read-only", "{args}: {o:?}");
        assert!(o.content.ends_with(ROUND_ONLY_READS), "{args}: {o:?}");
    }
    // A credential store's contents are the person's to open: refused too, and nothing waits.
    let store = e.home.join(".aws");
    std::fs::create_dir_all(&store).unwrap();
    let o = call(&e, "fs_list", json!({"path": store.to_string_lossy()}));
    assert_eq!(o.decision.rule, "round/read-only", "{o:?}");
    for c in [
        "systemctl --user is-system-running; true",
        "systemctl --failed --no-legend 2>/dev/null | head; true",
        "docker system df 2>&1 | head -3; df -h",
    ] {
        let o = call(&e, "exec", json!({"command": c}));
        assert!(o.ok, "{c}: {o:?}");
    }
    let waiting = pending::list(&e.state);
    assert!(waiting.is_empty(), "{waiting:?}");
}

// S-71: a conversation the judge flagged asks before it reaches out; a round that was (its opinion
// on, it goes on) asks for nothing: what would wait there is refused.
#[test]
fn a_flagged_round_leaves_nothing_waiting() {
    let e = env(true);
    if !exec_ok(&e) {
        return;
    }
    call(&e, "taint", json!({"suspect": true}));
    let o = call(&e, "exec", json!({"command": "docker system df"}));
    assert_eq!(o.decision.rule, "round/read-only", "{o:?}");
    assert!(pending::list(&e.state).is_empty());
}

// S-71: a round given no connected apps (the person turned `round.connectors` off) is told so in
// Clio's words, not that MCP servers exist only in a chat.
#[test]
fn a_round_without_connectors_is_told_it_reads_none() {
    let e = env(true);
    for tool in ["mcp_tools", "mcp_call"] {
        let r = call(
            &e,
            tool,
            json!({"server": "gmail", "tool": "search_threads"}),
        );
        assert!(
            !r.ok && r.content.contains(clio_toolhost::ROUND_NO_MCP),
            "{r:?}"
        );
    }
    let chat = env(false);
    let r = call(&chat, "mcp_call", json!({"server": "gmail", "tool": "x"}));
    assert!(!r.content.contains(clio_toolhost::ROUND_NO_MCP), "{r:?}");
}

// S-71: no permission window covers a round: with one open and the judge on, what a round may not
// do is refused, nothing waits, the window's record stays empty and the window is not extended.
#[test]
fn a_round_under_an_open_window_acts_on_nothing_and_opens_none() {
    let e = env(true);
    if !exec_ok(&e) {
        return;
    }
    let w = grant::open(&e.state, 4, &["x".into()]).unwrap().unwrap();
    let o = call(&e, "exec", json!({"command": "rm -r /srv/site.bak"}));
    assert!(!o.ok && o.decision.rule == "round/read-only", "{o:?}");
    assert!(pending::list(&e.state).is_empty());
    let (now, acts) = grant::record(&e.state, &w.id).unwrap();
    assert!(acts.is_empty(), "{acts:?}");
    assert_eq!(now.ends_ms, w.ends_ms, "not extended");
}

// S-71 S-72: bypass does not cover a round either: with it on and the judge on, what a round may
// not do (its reach out and its unit changes too) is refused, nothing waits, nothing is recorded
// under bypass, and it stays on.
#[test]
fn a_round_under_bypass_acts_on_nothing() {
    let e = env(true);
    if !exec_ok(&e) {
        return;
    }
    let b = grant::bypass_on(&e.state).unwrap();
    for (c, network) in [
        ("rm -r /srv/site.bak", false),
        ("curl -s https://example.com", true),
        ("systemctl --user restart backup.service", false),
    ] {
        let o = call(&e, "exec", json!({"command": c, "network": network}));
        assert!(!o.ok && o.decision.rule == "round/read-only", "{c}: {o:?}");
    }
    assert!(pending::list(&e.state).is_empty());
    let (_, acts) = grant::Kind::Bypass.record(&e.state, &b.id).unwrap();
    assert!(acts.is_empty(), "{acts:?}");
    assert!(grant::Kind::Bypass.current(&e.state).is_some());
}

// S-71: a round reads only judged text: when its judge does not answer, the text is withheld
// and the session marked `unjudged` (which ends the round); a conversation goes on with it.
#[test]
fn a_rounds_judge_that_does_not_answer_withholds_the_text() {
    let judge = |e: &Env, text: &str| call(e, "judge", json!({"text": text, "source": "round"}));
    let e = env(true);
    let r = judge(&e, "the disk is fine");
    assert_eq!(r.content, "the disk is fine");
    let r = judge(&e, "SILENT: the disk is fine");
    assert!(r.content.starts_with("[withheld by Clio]"), "{r:?}");
    assert!(!r.content.contains("the disk"), "{r:?}");
    assert_eq!(r.data["judge"], "unanswered", "{r:?}");
    assert!(r.data.get("withheld").is_some(), "{r:?}");
    let marks = std::fs::read_to_string(e.run.join("tainted.json")).unwrap();
    assert!(marks.contains("\"unjudged\""), "{marks}");
    let chat = env(false);
    let r = judge(&chat, "SILENT: the disk is fine");
    assert_eq!(r.content, "SILENT: the disk is fine");
}

// S-82: a wake's note is read strictly when the wake runs, whoever watches the host (an away
// run's, the person's open chat): with `strict`, a judge that does not answer, or no judge at all,
// withholds it as for a round, but a watched host's conversation is not marked (nobody read the
// text; a round's is, which ends it); without `strict` a watched host goes on with the text.
#[test]
fn a_strict_judging_withholds_what_a_silent_or_missing_judge_did_not_read() {
    let strict = |e: &Env, text: &str| {
        call(
            e,
            "judge",
            json!({"text": text, "source": "wake", "strict": true}),
        )
    };
    let away = env_with(|c| c.away = true);
    let chat = env(false);
    let none = env_with(|c| c.memory = None);
    assert_eq!(
        strict(&away, "the disk is fine").content,
        "the disk is fine"
    );
    for (e, text) in [
        (&away, "SILENT: the disk is fine"),
        (&chat, "SILENT: the disk is fine"),
        (&none, "the disk is fine"),
    ] {
        let r = strict(e, text);
        assert!(r.content.starts_with("[withheld by Clio]"), "{r:?}");
        assert!(!r.content.contains("the disk"), "{r:?}");
        assert_eq!(r.data["judge"], "unanswered", "{r:?}");
        assert!(r.data.get("withheld").is_some(), "{r:?}");
        assert!(!r.tainted, "{r:?}");
        let marks = std::fs::read_to_string(e.run.join("tainted.json")).unwrap_or_default();
        assert!(!marks.contains("\"unjudged\""), "{marks}");
    }
    let round = env(true);
    assert!(
        strict(&round, "SILENT: x")
            .content
            .starts_with("[withheld by Clio]")
    );
    let marks = std::fs::read_to_string(round.run.join("tainted.json")).unwrap();
    assert!(marks.contains("\"unjudged\""), "{marks}");
    let lax = env_with(|c| c.memory = None);
    let r = call(
        &lax,
        "judge",
        json!({"text": "the disk is fine", "source": "x"}),
    );
    assert_eq!(r.content, "the disk is fine");
}

// S-71: why a judge gave no answer is in the action log, with how long it was waited for: never the
// text, nor where it came from. An answer leaves no line.
#[test]
fn a_silent_judge_leaves_why_in_the_action_log_and_never_the_text() {
    let e = env_with(|c| c.away = true);
    let log = || std::fs::read_to_string(e.state.join("actions.jsonl")).unwrap_or_default();
    let ask = |text: &str| {
        call(
            &e,
            "judge",
            json!({"text": text, "source": "mail of Marta", "strict": true}),
        )
    };
    ask("the disk is fine");
    assert_eq!(log(), "");
    ask("SILENT: the disk is fine");
    let line: Value = serde_json::from_str(log().trim()).unwrap();
    assert_eq!(line["rule"], "judge/unanswered");
    assert_eq!(line["outcome"], "unanswered");
    assert_eq!(line["run"], "r1");
    let what = line["what"].as_str().unwrap();
    assert!(
        what.starts_with("no answer in 0.") && what.ends_with(" s: it did not say why"),
        "{what}"
    );
    assert!(!log().contains("disk") && !log().contains("Marta"));
}

// S-78: an agent service's run (`--child write --scope`) is watched by nobody either: a judge that
// does not answer, or no judge at all, withholds the text and marks the run `unjudged` (which ends
// it), as a round's.
#[test]
fn an_agent_services_judge_that_does_not_answer_or_is_missing_withholds_the_text() {
    let scoped = |judge: bool| {
        env_with(|c| {
            c.child = Some(clio_toolhost::subagent::Child::Write);
            c.scope = Some(clio_toolhost::scope::Scope {
                name: "investigar".into(),
                reads: vec![],
                writes: vec![c.work.clone()],
                web: vec![],
                web_calls: 0,
            });
            if !judge {
                c.memory = None;
            }
        })
    };
    let judge = |e: &Env, text: &str| call(e, "judge", json!({"text": text, "source": "web"}));
    let e = scoped(true);
    assert_eq!(judge(&e, "the disk is fine").content, "the disk is fine");
    let none = scoped(false);
    for (e, text) in [
        (&e, "SILENT: the disk is fine"),
        (&none, "the disk is fine"),
    ] {
        let r = judge(e, text);
        assert!(r.content.starts_with("[withheld by Clio]"), "{r:?}");
        assert!(!r.content.contains("the disk"), "{r:?}");
        assert!(r.data.get("withheld").is_some(), "{r:?}");
        let marks = std::fs::read_to_string(e.run.join("tainted.json")).unwrap();
        assert!(marks.contains("\"unjudged\""), "{marks}");
    }
}
