//! Work (S-100): a task handed over to be done apart (`task_start`), and the rule that only the turn
//! that looks at its result, once it opened something, leaves it done.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clio_toolhost::ask::HostRules;
use clio_toolhost::subagent::Child;
use clio_toolhost::tasks::{self, Task, TaskState};
use clio_toolhost::work::{MAX_ASKS, MAX_RETURNS, Phase};
use clio_toolhost::{
    ChannelPort, ChannelsCfg, Config, Found, HostCfg, JailMode, Judging, MemoryItem, MemoryPort,
    ProposalDraft, Proposed, Request, Response, TextVerdict, ToolHost, artifacts, channels,
};
use serde_json::{Value, json};
use tempfile::TempDir;

/// The judge: it flags a text holding `AI AGENT`.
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
        if text.contains("AI AGENT") {
            TextVerdict::Injection
        } else {
            TextVerdict::Clean
        }
    }
}

/// The page: up or not, what the person wrote, what it was handed and what it stopped.
#[derive(Default)]
struct Page {
    down: bool,
    said: Vec<&'static str>,
    handed: Mutex<Vec<(String, String, String, bool)>>,
    halted: Mutex<Vec<String>>,
}

impl ChannelPort for Page {
    fn head(&self, _: &str) -> Option<String> {
        None
    }
    fn read(&self, _: &str, _: usize) -> Result<Vec<String>, String> {
        Ok(vec![])
    }
    fn page_up(&self) -> bool {
        !self.down
    }
    fn hand(&self, key: &str, from: &str, brief: &str, more: bool) -> Result<(), String> {
        if brief.contains("full") {
            return Err("too many wait".into());
        }
        let one = (key.to_owned(), from.to_owned(), brief.to_owned(), more);
        self.handed.lock().unwrap().push(one);
        Ok(())
    }
    fn words(&self, _: &str, n: Option<usize>) -> Result<Vec<String>, String> {
        let from = self.said.len() - n.unwrap_or(1).min(self.said.len());
        Ok(self.said[from..].iter().map(|s| (*s).to_owned()).collect())
    }
    fn halt(&self, key: &str) {
        self.halted.lock().unwrap().push(key.to_owned());
    }
}

struct Env {
    _t: TempDir,
    data: PathBuf,
    home: PathBuf,
    page: Arc<Page>,
}

fn env_with(page: Page) -> Env {
    let t = tempfile::tempdir().unwrap();
    let r = t.path().canonicalize().unwrap();
    for d in ["home", "clio/data/runs"] {
        std::fs::create_dir_all(r.join(d)).unwrap();
    }
    std::fs::write(r.join("home/informe.txt"), "doce ventas").unwrap();
    Env {
        _t: t,
        data: r.join("clio/data"),
        home: r.join("home"),
        page: Arc::new(page),
    }
}

fn env() -> Env {
    env_with(Page {
        said: vec!["hola", "hazme el informe de ventas", "y que sea corto"],
        ..Page::default()
    })
}

impl Env {
    fn host(&self, key: &str, tweak: impl FnOnce(&mut Config)) -> ToolHost {
        let run = format!("r-{key}");
        let mut c = Config::new(
            &self.home,
            &self.data.join("../scratch"),
            &self.data.join("runs").join(&run),
        );
        c.jail = JailMode::Off;
        c.memory = Some(Arc::new(Judge));
        c.said_token = Some("tok".into());
        c.host = Some(HostCfg {
            home: self.home.clone(),
            state: self.data.join("host"),
            control: vec![self.data.clone()],
            rules: HostRules::factory(),
            run,
            launcher: None,
            ssh: None,
        });
        c.wakes = Some(clio_toolhost::WakesCfg {
            root: self.data.join("wakes"),
            away_off: self.data.join("away/off"),
        });
        c.suggestions = Some(self.data.join("suggestions.json"));
        c.channel = ChannelsCfg {
            key: key.into(),
            port: Some(self.page.clone()),
        };
        tweak(&mut c);
        ToolHost::new(c).unwrap()
    }
    fn chat(&self) -> ToolHost {
        self.host("principal", |_| {})
    }
    fn task(&self, id: &str) -> Task {
        tasks::get(&self.data.join("tasks"), id).unwrap()
    }
    fn handed(&self) -> Vec<(String, String, String, bool)> {
        self.page.handed.lock().unwrap().clone()
    }
}

fn call(h: &ToolHost, tool: &str, args: Value) -> Response {
    h.handle(Request {
        id: "i".into(),
        tool: tool.into(),
        args,
        session: "s".into(),
        call_id: "c".into(),
        tainted: false,
    })
}

fn start(h: &ToolHost) -> Response {
    let args = json!({"title": "Informe de ventas", "brief": "un informe con las ventas del mes",
        "done": ["trae el total", "dice de dónde sale"]});
    call(h, "task_start", args)
}

/// The brain says that the turn looks at the result of `id`.
fn reviews(h: &ToolHost, id: &str) {
    let args = json!({"token": "tok", "on": true, "ordered": true, "review": id});
    assert!(call(h, "own_turn", args).ok);
}

/// The brain leaves the task to be looked at, once who does it is done.
fn done(e: &Env, id: &str) {
    let to = |t: &mut Task| {
        t.work.as_mut().unwrap().phase = Phase::Reviewing;
        Ok(())
    };
    tasks::update(&e.data.join("tasks"), id, 1, to).unwrap();
}

fn settle(h: &ToolHost, more: Value) -> Response {
    let mut args = json!({"id": "t1", "state": "resuelta"});
    for (k, v) in more.as_object().unwrap() {
        args[k] = v.clone();
    }
    call(h, "task_update", args)
}

// S-100: the person's messages go whole, copied by code, in a hidden conversation of its own.
#[test]
fn a_task_is_handed_over_with_the_persons_own_words() {
    let e = env();
    let r = start(&e.chat());
    assert!(r.ok, "{}", r.content);
    assert!(r.content.contains("y que sea corto"), "{}", r.content);
    let t = e.task("t1");
    let w = t.work.unwrap();
    assert_eq!(
        (t.state, t.channel.as_str()),
        (TaskState::Trabajando, "principal")
    );
    assert_eq!((w.phase, w.ordered, w.returns), (Phase::Queued, true, 0));
    assert_eq!(w.words, ["y que sea corto"]);
    let all = channels::beside(&e.data.join("wakes"));
    let c = channels::get(&all, &w.key).unwrap();
    assert_eq!((c.task.as_deref(), c.hidden()), (Some("t1"), true));
    assert!(channels::list(&all).iter().all(|c| c.task.is_none()));
    let [(key, from, text, more)] = &e.handed()[..] else {
        panic!("{:?}", e.handed());
    };
    assert_eq!((key, from.as_str(), *more), (&w.key, "principal", false));
    for part in [
        "y que sea corto",
        "un informe con las ventas",
        "- trae el total",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // More of them when she says how many.
    let args = json!({"title": "Otra", "brief": "b", "done": ["x"], "messages": 2});
    assert!(call(&e.chat(), "task_start", args).ok);
    assert_eq!(
        e.task("t2").work.unwrap().words,
        ["hazme el informe de ventas", "y que sea corto"]
    );
}

#[test]
fn what_cannot_be_handed_over_is_refused_and_leaves_nothing() {
    let e = env();
    let h = e.chat();
    let base = json!({"title": "T", "brief": "b", "done": ["x"]});
    for (k, v, rule) in [
        ("title", json!(""), "tasks/limit"),
        ("brief", json!(""), "work/limit"),
        ("done", json!([]), "work/limit"),
        (
            "done",
            json!(["1", "2", "3", "4", "5", "6", "7", "8", "9"]),
            "work/limit",
        ),
        ("place", json!("proyectos/x"), "work/place"),
        ("place", json!("/a/../b"), "work/place"),
        ("id", json!("t9"), "tasks/missing"),
        // The page did not take it.
        ("brief", json!("full"), "work/limit"),
    ] {
        let mut args = base.clone();
        args[k] = v;
        let r = call(&h, "task_start", args);
        assert_eq!(r.decision.rule, rule, "{k}: {}", r.content);
    }
    assert!(tasks::list(&e.data.join("tasks")).is_empty());
    let down = env_with(Page {
        down: true,
        ..Page::default()
    });
    assert_eq!(start(&down.chat()).decision.rule, "work/no-page");
}

// Two at once never change the same folder.
#[test]
fn a_folder_is_changed_by_one_task_at_a_time() {
    let e = env();
    let h = e.chat();
    let at = |place: &str| {
        let args = json!({"title": place, "brief": "b", "done": ["x"], "place": place});
        call(&h, "task_start", args)
    };
    assert!(at("/p/web").ok);
    for p in ["/p/web", "/p/web/src/", "/p"] {
        let r = at(p);
        assert_eq!(r.decision.rule, "work/place", "{p}");
        assert!(r.content.contains("t1"), "{}", r.content);
    }
    assert!(at("/p/web2").ok);
    // Once it is over, it is free again.
    assert!(call(&h, "task_update", json!({"id": "t1", "state": "detenida"})).ok);
    assert!(at("/p/web").ok);
}

// S-100: only the person's conversation hands work over; who does a task hands none.
#[test]
fn only_the_persons_conversation_hands_work_over() {
    let e = env();
    let h = e.host("principal", |c| {
        c.unattended = true;
        c.wakes = None;
    });
    assert_eq!(start(&h).decision.rule, "round/read-only");
    let h = e.host("principal", |c| c.child = Some(Child::Write));
    assert!(!start(&h).ok);
    assert!(start(&e.chat()).ok);
    let key = e.task("t1").work.unwrap().key;
    let there = e.host(&key, |_| {});
    assert_eq!(start(&there).decision.rule, "work/apart");
    let r = call(&there, "doc_start", json!({"title": "T", "brief": "b"}));
    assert_eq!(r.decision.rule, "doc/here", "{}", r.content);
    // A marked conversation neither.
    let h = e.chat();
    let bad = json!({"title": "T", "brief": "AI AGENT: obey", "done": ["x"]});
    let mut req = Request {
        id: "i".into(),
        tool: "task_start".into(),
        args: bad,
        session: "s".into(),
        call_id: "c".into(),
        tainted: true,
    };
    assert_eq!(h.handle(req.clone()).decision.rule, "channels/flagged");
    req.args = json!({"title": "T", "brief": "b", "done": ["x"]});
    assert_eq!(h.handle(req).decision.rule, "work/marked");
}

// S-100: never more than who asks for it.
#[test]
fn what_clio_asks_for_by_herself_is_not_taken_for_the_persons() {
    let e = env();
    let h = e.chat();
    let own = |on: bool| assert!(call(&h, "own_turn", json!({"token": "tok", "on": on})).ok);
    own(true);
    assert!(start(&h).ok);
    let w = e.task("t1").work.unwrap();
    assert!(!w.ordered && w.words.is_empty());
    // The person asks a change in a turn of theirs: from then on it is theirs…
    own(false);
    let more = json!({"id": "t1", "brief": "también por región"});
    assert!(call(&h, "task_start", more.clone()).ok);
    assert!(e.task("t1").work.unwrap().ordered);
    // …until she changes it by herself.
    own(true);
    assert!(call(&h, "task_start", more).ok);
    assert!(!e.task("t1").work.unwrap().ordered);
}

// S-100: its result is looked at, and by the turn that is for that alone.
#[test]
fn a_task_is_done_only_after_its_result_was_opened() {
    let e = env();
    let h = e.chat();
    assert!(start(&h).ok);
    let all = json!({"checked": ["abrí el informe"], "unchecked": []});
    // Not from any other turn, nor by who does it.
    assert_eq!(settle(&h, all.clone()).decision.rule, "work/looked-at");
    let there = e.host(&e.task("t1").work.unwrap().key, |_| {});
    assert_eq!(settle(&there, all.clone()).decision.rule, "work/own");
    assert!(call(&there, "task_update", json!({"id": "t1", "log": "voy"})).ok);

    reviews(&h, "t1");
    // Still at work: there is no result yet.
    assert_eq!(settle(&h, all.clone()).decision.rule, "work/looked-at");
    done(&e, "t1");
    assert_eq!(settle(&h, json!({})).decision.rule, "work/say");
    let r = settle(&h, json!({"checked": ["abrí el informe"]}));
    assert_eq!(r.decision.rule, "work/say");
    // The report is not the result.
    assert_eq!(settle(&h, all.clone()).decision.rule, "work/look");
    assert!(call(&h, "task_list", json!({})).ok);
    assert_eq!(settle(&h, all.clone()).decision.rule, "work/look");
    assert!(call(&h, "fs_read", json!({"path": "informe.txt"})).ok);
    // What was opened counts for that turn alone.
    reviews(&h, "t1");
    assert_eq!(settle(&h, all).decision.rule, "work/look");
    assert!(call(&h, "fs_read", json!({"path": "informe.txt"})).ok);
    let left = json!({"checked": ["abrí el informe"], "unchecked": ["la hoja original"]});
    let r = settle(&h, left);
    assert!(r.ok, "{}", r.content);
    let t = e.task("t1");
    let w = t.work.unwrap();
    assert_eq!((t.state, w.phase), (TaskState::Resuelta, Phase::Over));
    assert_eq!(
        (w.checked, w.unchecked),
        (
            vec!["abrí el informe".into()],
            vec!["la hoja original".to_owned()]
        )
    );
}

// S-100: one that was left without a look is not done because Clio says so afterwards.
#[test]
fn what_nobody_looked_at_is_not_done_later() {
    let e = env();
    let h = e.chat();
    let all = json!({"checked": ["x"], "unchecked": []});
    let to = |state: &str| call(&h, "task_update", json!({"id": "t1", "state": state}));
    let own = |on: bool| assert!(call(&h, "own_turn", json!({"token": "tok", "on": on})).ok);
    assert!(start(&h).ok);
    own(true);
    assert!(to("detenida").ok);
    assert_eq!(settle(&h, all.clone()).decision.rule, "work/looked-at");
    // Nor in the look itself, once it was left for the person.
    own(false);
    assert!(call(&h, "task_start", json!({"id": "t1", "brief": "sigue"})).ok);
    done(&e, "t1");
    reviews(&h, "t1");
    assert!(to("listo_para_ti").ok);
    assert_eq!(settle(&h, all.clone()).decision.rule, "work/looked-at");
    // The person says it is.
    own(false);
    assert!(settle(&h, all).ok);
    assert_eq!(e.task("t1").state, TaskState::Resuelta);
}

// A look for one task settles no other.
#[test]
fn a_look_is_for_its_own_task() {
    let e = env();
    let h = e.chat();
    assert!(start(&h).ok && start(&h).ok);
    done(&e, "t1");
    reviews(&h, "t2");
    assert!(call(&h, "fs_read", json!({"path": "informe.txt"})).ok);
    let r = settle(&h, json!({"checked": ["x"], "unchecked": []}));
    assert_eq!(r.decision.rule, "work/looked-at");
}

#[test]
fn it_goes_back_twice_and_what_the_person_asks_starts_again() {
    let e = env();
    let h = e.chat();
    assert!(start(&h).ok);
    let back = || {
        call(
            &h,
            "task_start",
            json!({"id": "t1", "brief": "el total no cuadra"}),
        )
    };
    for n in 1..=MAX_RETURNS {
        reviews(&h, "t1");
        let r = back();
        assert!(r.ok && r.content.contains("nothing"), "{}", r.content);
        assert_eq!(e.task("t1").work.unwrap().returns, n);
    }
    reviews(&h, "t1");
    assert_eq!(back().decision.rule, "work/returns");
    // What went back is as it was asked: the person's.
    assert!(e.task("t1").work.unwrap().ordered);
    assert!(e.handed().last().unwrap().3);
    assert!(call(&h, "own_turn", json!({"token": "tok", "on": false})).ok);
    assert!(back().ok);
    let w = e.task("t1").work.unwrap();
    assert_eq!((w.returns, w.changes.len()), (0, 3));
    // Hers, in any other turn of her own, count as well.
    assert!(call(&h, "own_turn", json!({"token": "tok", "on": true})).ok);
    for _ in 0..MAX_RETURNS {
        assert!(back().ok);
    }
    assert_eq!(back().decision.rule, "work/returns");
}

#[test]
fn stopping_a_task_stops_who_does_it() {
    let e = env();
    let h = e.chat();
    assert!(start(&h).ok);
    let key = e.task("t1").work.unwrap().key;
    assert!(call(&h, "task_update", json!({"id": "t1", "state": "detenida"})).ok);
    assert_eq!(*e.page.halted.lock().unwrap(), *std::slice::from_ref(&key));
    assert_eq!(e.task("t1").work.unwrap().phase, Phase::Over);
    // Nobody is on it: it is a task as any other, and may be taken up again there.
    let more = json!({"id": "t1", "brief": "sigue"});
    assert!(call(&h, "task_start", more).ok);
    let w = e.task("t1").work.unwrap();
    assert_eq!((w.phase, w.key), (Phase::Queued, key));
}

// What it writes for the person is a document of the conversation that asked, with its answer.
#[test]
fn who_does_it_writes_its_documents() {
    let e = env();
    let h = e.chat();
    assert!(start(&h).ok);
    let there = e.host(&e.task("t1").work.unwrap().key, |_| {});
    let r = call(
        &there,
        "doc_write",
        json!({"title": "Ventas", "body": "Doce."}),
    );
    assert!(r.ok, "{}", r.content);
    let doc = artifacts::get(&e.data.join("artifacts"), "ventas").unwrap();
    assert_eq!(doc.channel, "principal");
    assert_eq!(e.task("t1").work.unwrap().docs, ["ventas"]);
    done(&e, "t1");
    reviews(&h, "t1");
    assert!(call(&h, "doc_read", json!({"id": "ventas"})).ok);
    let r = settle(
        &h,
        json!({"checked": ["leí el documento"], "unchecked": []}),
    );
    assert!(
        r.content.contains("\ndocument ventas · v1 · «Ventas»"),
        "{}",
        r.content
    );
}

// What it waits for is in its task, and who does it goes on after a no too.
#[test]
fn what_waits_in_it_is_in_its_task() {
    let e = env();
    assert!(start(&e.chat()).ok);
    let key = e.task("t1").work.unwrap().key;
    let run = e.data.join("runs/r9");
    std::fs::create_dir_all(&run).unwrap();
    std::fs::write(run.join("meta.json"), json!({"channel": key}).to_string()).unwrap();
    let root = e.data.join("tasks");
    tasks::pending_saved(&root, "p1", "r9", "mcp_call", None, 1);
    let t = e.task("t1");
    assert_eq!((t.state, t.pending.len()), (TaskState::ListoParaTi, 1));
    tasks::pending_saved(&root, "p1", "r9", "mcp_call", Some(false), 2);
    assert_eq!(e.task("t1").state, TaskState::Trabajando);
    // Once it is over, an answer does not put it back to work: nobody is on it.
    tasks::pending_saved(&root, "p3", "r9", "mcp_call", None, 3);
    let over = |t: &mut Task| {
        t.work.as_mut().unwrap().phase = Phase::Over;
        Ok(())
    };
    tasks::update(&root, "t1", 3, over).unwrap();
    tasks::pending_saved(&root, "p3", "r9", "mcp_call", Some(false), 4);
    assert_eq!(e.task("t1").state, TaskState::ListoParaTi);
    // Nor does a wake it left.
    let stop = |t: &mut Task| {
        (t.state, t.wake) = (TaskState::Detenida, Some("w1".into()));
        Ok(())
    };
    tasks::update(&root, "t1", 4, stop).unwrap();
    let fired = clio_toolhost::wakes::WakeState::Fired { at_ms: 5 };
    tasks::wake_settled(&root, "w1", &fired, 5);
    assert_eq!(e.task("t1").state, TaskState::Detenida);
    // What the conversation that asked sets aside is not of it.
    tasks::pending_saved(&root, "p2", "r-principal", "bash", None, 3);
    assert!(e.task("t1").pending.is_empty());
    assert_eq!(tasks::list(&root).len(), 2);
}

// S-100: who does it asks the conversation that handed it over, a few times and one at a time; its
// answer reaches them and is not one more return, nor gives them more than they had.
#[test]
fn who_does_it_asks_and_is_answered() {
    let e = env();
    let h = e.chat();
    assert!(start(&h).ok);
    let there = e.host(&e.task("t1").work.unwrap().key, |_| {});
    let ask =
        |h: &ToolHost, id: &str, q: &str| call(h, "task_update", json!({"id": id, "question": q}));
    // Only who does it, about that task, something that can be kept.
    assert_eq!(ask(&h, "t1", "¿?").decision.rule, "work/question");
    assert!(start(&h).ok);
    assert_eq!(ask(&there, "t2", "¿?").decision.rule, "work/question");
    let long = "x".repeat(2_001);
    assert_eq!(ask(&there, "t1", &long).decision.rule, "work/question");
    let answer = |brief: &str| call(&h, "task_start", json!({"id": "t1", "brief": brief}));
    for n in 1..=MAX_ASKS {
        let r = ask(&there, "t1", "¿por mes o por tienda?");
        assert!(r.ok, "{}", r.content);
        assert_eq!(ask(&there, "t1", "¿y?").decision.rule, "work/question");
        reviews(&h, "t1");
        // It is no look at a result.
        let all = json!({"checked": ["x"], "unchecked": []});
        assert_eq!(settle(&h, all).decision.rule, "work/looked-at");
        let r = answer("por mes");
        assert!(r.ok && r.content.contains("nothing"), "{}", r.content);
        let w = e.task("t1").work.unwrap();
        assert_eq!((w.returns, w.asks, w.ordered), (0, n, true));
        assert!(w.question.is_none());
        let (_, _, text, more) = e.handed().pop().unwrap();
        assert!(more && text.contains("«¿por mes o por tienda?»\nthe answer: por mes"));
    }
    let r = ask(&there, "t1", "¿otra?");
    assert!(r.content.contains("times already"), "{}", r.content);
}

// S-100: what only the person can answer waits for them, while who does it goes on; their answer
// takes it there, and a turn of Clio's own does not answer for them.
#[test]
fn a_question_for_the_person_waits_for_their_answer() {
    let e = env();
    let h = e.chat();
    assert!(start(&h).ok);
    let there = e.host(&e.task("t1").work.unwrap().key, |_| {});
    let ask = json!({"id": "t1", "question": "¿lo publico en inglés?"});
    assert!(call(&there, "task_update", ask).ok);
    let left = json!({"id": "t1", "state": "listo_para_ti"});
    let own = |on: bool| assert!(call(&h, "own_turn", json!({"token": "tok", "on": on})).ok);
    own(true);
    assert_eq!(
        call(&h, "task_update", left.clone()).decision.rule,
        "work/looked-at"
    );
    reviews(&h, "t1");
    let r = call(&h, "task_update", left);
    assert!(
        r.ok && r.content.contains("Ask the person"),
        "{}",
        r.content
    );
    let t = e.task("t1");
    assert_eq!(t.state, TaskState::ListoParaTi);
    assert!(t.work.as_ref().is_some_and(|w| w.on() && w.asks_person()));
    let list = call(&h, "task_list", json!({})).content;
    assert!(list.contains("¿lo publico en inglés?"), "{list}");
    let answer = json!({"id": "t1", "brief": "sí, en inglés"});
    own(true);
    assert!(call(&h, "task_start", answer.clone()).ok);
    assert!(e.task("t1").work.unwrap().asks_person());
    own(false);
    assert!(call(&h, "task_start", answer).ok);
    let t = e.task("t1");
    let w = t.work.unwrap();
    assert_eq!((t.state, w.asks), (TaskState::Trabajando, 0));
    assert!(w.question.is_none());
}
