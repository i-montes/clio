//! `sudo` in host mode (S-81): in a turn the person asked for it runs without asking, but a delete
//! with it, which always waits; in a turn Clio starts by herself it only looks. The commands run
//! with the `Bwrap` launcher, where `sudo` can do nothing: what is tested is the decision.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::Arc;

use clio_toolhost::ask::{Class, HostRules, SUDO_DELETES};
use clio_toolhost::pending::{self, State};
use clio_toolhost::{
    Config, Found, HostCfg, JailMode, Judging, MemoryItem, MemoryPort, ProposalDraft, Proposed,
    Request, Response, SUSPECT_REASON, TextVerdict, ToolHost, grant,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const TOKEN: &str = "the-brains-token";

/// A judge that is on and reads everything clean.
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
    fn judge_text(&self, _: &str, _: &str) -> TextVerdict {
        TextVerdict::Clean
    }
}

struct Env {
    _t: TempDir,
    state: PathBuf,
    h: ToolHost,
}

/// A chat's tool host in host mode, as `tweak` leaves its config; `None` where no command can run.
fn env(tweak: impl FnOnce(&mut Config)) -> Option<Env> {
    let t = tempfile::tempdir().unwrap();
    let r = t.path().canonicalize().unwrap();
    let (home, data) = (r.join("home"), r.join("clio/data"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(data.join("runs/r1")).unwrap();
    let state = data.join("host");
    let mut c = Config::new(&home, &r.join("scratch"), &data.join("runs/r1"));
    c.jail = JailMode::Auto;
    c.memory = Some(Arc::new(Judge));
    c.said_token = Some(TOKEN.into());
    c.host = Some(HostCfg {
        home,
        state: state.clone(),
        control: vec![data],
        rules: HostRules::factory(),
        run: "r1".into(),
        launcher: Some(clio_node::Launcher::Bwrap),
        ssh: None,
    });
    tweak(&mut c);
    let h = ToolHost::new(c).unwrap();
    if let Err(why) = h.exec_available() {
        assert!(
            std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
            "CLIO_REQUIRE_JAIL is set and the jail is not available: {why}"
        );
        eprintln!("SKIPPED (the host launcher cannot run here): {why}");
        return None;
    }
    Some(Env { _t: t, state, h })
}

fn call(e: &Env, tool: &str, args: Value) -> Response {
    e.h.handle(Request {
        id: "i".into(),
        tool: tool.into(),
        args,
        session: "s".into(),
        call_id: "c".into(),
        tainted: false,
    })
}

fn exec(e: &Env, command: &str) -> Response {
    call(e, "exec", json!({ "command": command, "timeout": 20 }))
}

/// The brain's word on the turns from now on (`own_turn`, with `more` beside `on`).
fn own_turn(e: &Env, on: bool, more: Value) {
    let mut args = json!({"token": TOKEN, "on": on});
    args.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    assert!(call(e, "own_turn", args).ok);
}

/// `command` ran (and failed there: no privileges), with nobody asked.
fn ran(e: &Env, command: &str) {
    let r = exec(e, command);
    assert_eq!(r.decision.outcome, "allow", "{command}: {r:?}");
    assert!(
        !pending::list(&e.state).iter().any(|p| p.what == command),
        "{command}"
    );
}

/// `command` waits for the person, as `class` and for `reason`, and nothing ran. Under `Bwrap` a line
/// that surely runs `sudo` is refused at once, since no yes would make it work (`tests/away.rs`): in
/// a shell's text it is not sure, and it waits as it does where `sudo` works.
fn waits(e: &Env, command: &str, class: Class, reason: &str) -> pending::Pending {
    let command = &match command.strip_prefix("sudo") {
        Some(_) => format!("bash -c '{command}'"),
        None => command.to_owned(),
    };
    let r = exec(e, command);
    assert!(!r.ok && r.decision.rule == "host/aside", "{command}: {r:?}");
    let p = pending::list(&e.state)
        .into_iter()
        .find(|p| p.what == *command)
        .unwrap();
    assert_eq!(p.state, State::Waiting, "{command}");
    assert_eq!((p.class, p.reason.as_deref()), (class, Some(reason)));
    p
}

const DOES: [&str; 3] = [
    "sudo -n systemctl restart x",
    "sudo -n du -xsh /var",
    "sudo -n true",
];
const DELETES: [&str; 3] = [
    "sudo -n rm -r /x",
    "sudo -n apt purge x",
    "sudo -n rm /etc/x",
];

fn as_ordered(e: &Env) {
    assert!(e.h.ordered("s"));
    for c in DOES {
        ran(e, c);
    }
    for c in DELETES {
        waits(e, c, Class::Delete, SUDO_DELETES);
    }
}

/// As a turn nobody asked for: only what looks runs.
fn as_her_own(e: &Env) {
    assert!(!e.h.ordered("s"));
    ran(e, "sudo -n du -xsh /var");
    ran(e, "sudo -n journalctl -n 5 --no-pager 2>&1 | tail -2");
    for c in [
        "sudo -n true",
        "sudo -n systemctl restart x",
        "sudo -n du /var | sudo -n tee /etc/x",
        "sudo -n du /var > out",
        "sudo -n journalctl --vacuum-size=1M",
        "sudo -n rm -r /x",
    ] {
        waits(e, c, Class::Send, grant::AWAY_KEPT);
    }
}

// S-81: in a turn the person asked for, `sudo` runs without asking; a delete with it waits.
#[test]
fn sudo_runs_in_a_turn_the_person_asked_for_and_a_delete_with_it_waits() {
    let Some(e) = env(|_| {}) else { return };
    as_ordered(&e);
}

// S-81: a delete with `sudo` waits for the person's own yes: neither bypass nor a permission
// window answers it, then or later.
#[test]
fn neither_bypass_nor_a_window_answers_a_delete_with_sudo() {
    let Some(e) = env(|_| {}) else { return };
    grant::bypass_on(&e.state).unwrap();
    for c in DOES {
        ran(&e, c);
    }
    for c in DELETES {
        let p = waits(&e, c, Class::Delete, SUDO_DELETES);
        assert!(grant::answering(&e.state, &p).is_none(), "{c}");
        assert_eq!(
            grant::bypass_keeps(&p, grant::Conversation::default()),
            Some(SUDO_DELETES)
        );
    }
    grant::Kind::Bypass
        .close(&e.state, grant::BY_PERSON)
        .unwrap()
        .unwrap();
    let w = grant::open(&e.state, 4, &["x1".into()]).unwrap().unwrap();
    let p = waits(&e, "sudo -n rm /etc/y", Class::Delete, SUDO_DELETES);
    assert!(p.created_ms >= w.opened_ms && !grant::may_answer(&w, &p));
}

// S-81: a turn Clio starts by herself (a wake, news, the brief) runs `sudo` only to look, in an
// open chat and with nobody at it, bypass or not.
#[test]
fn a_turn_nobody_asked_for_only_looks_with_sudo() {
    let Some(e) = env(|_| {}) else { return };
    own_turn(&e, true, json!({}));
    as_her_own(&e);
    let Some(e) = env(|_| {}) else { return };
    own_turn(&e, true, json!({"chain": 0}));
    as_her_own(&e);
    let Some(e) = env(|c| c.away = true) else {
        return;
    };
    as_her_own(&e);
    let Some(e) = env(|c| c.away = true) else {
        return;
    };
    own_turn(&e, true, json!({"chain": 2}));
    grant::bypass_on(&e.state).unwrap();
    as_her_own(&e);
}

// S-81: a turn that goes on with the person's (`ordered`: theirs a restart cut, the one after their
// yes) counts as one they asked for, for `sudo` alone: what sends still waits, and the next turn of
// Clio's own says it again or is not.
#[test]
fn a_turn_that_goes_on_with_theirs_counts_as_asked_for() {
    for away in [false, true] {
        let Some(e) = env(|c| c.away = away) else {
            return;
        };
        own_turn(&e, true, json!({"ordered": true}));
        as_ordered(&e);
        for c in ["git push origin main", "ssh host 'sudo id'"] {
            waits(&e, c, Class::Send, grant::AWAY_KEPT);
        }
        own_turn(&e, true, json!({"chain": 1}));
        assert!(!e.h.ordered("s"));
        waits(&e, "sudo -n id", Class::Send, grant::AWAY_KEPT);
        own_turn(&e, false, json!({}));
        assert_eq!(e.h.ordered("s"), !away);
    }
}

// S-81: only the brain says a turn is the person's: without its token `ordered` changes nothing, and
// neither does any value but `true`.
#[test]
fn only_the_brain_says_a_turn_was_asked_for() {
    let Some(e) = env(|c| c.away = true) else {
        return;
    };
    for token in [json!(null), json!("guess")] {
        let r = call(
            &e,
            "own_turn",
            json!({"token": token, "on": true, "ordered": true}),
        );
        assert!(!r.ok && !e.h.ordered("s"));
    }
    for ordered in [json!("true"), json!(1), json!(null), json!(false)] {
        own_turn(&e, true, json!({ "ordered": ordered }));
        assert!(!e.h.ordered("s"));
    }
}

// S-81 S-71 S-67: a round gains nothing (any `sudo` is refused), nor does a review, and a
// conversation the judge flagged asks before any.
#[test]
fn a_round_a_review_and_a_flagged_conversation_gain_nothing() {
    let Some(e) = env(|c| c.unattended = true) else {
        return;
    };
    assert!(!e.h.ordered("s"));
    for c in ["sudo -n du /var", "sudo -n true"] {
        assert_eq!(exec(&e, c).decision.rule, "round/read-only", "{c}");
    }
    assert!(pending::list(&e.state).is_empty());
    let Some(e) = env(|c| c.review = true) else {
        return;
    };
    assert!(!e.h.ordered("s"));
    assert!(!exec(&e, "sudo -n du /var").ok);
    assert!(pending::list(&e.state).is_empty());
    for (own, reason) in [(false, SUSPECT_REASON), (true, grant::AWAY_KEPT)] {
        let Some(e) = env(|_| {}) else { return };
        own_turn(&e, own, json!({}));
        assert!(call(&e, "taint", json!({"suspect": true})).ok);
        waits(&e, "sudo -n du /var", Class::Send, reason);
    }
}
