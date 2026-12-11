//! The catalog's rules at `mcp_call` (S-84): a tool that sends in the person's name is always
//! theirs (no bypass, window or own turn answers it), a call that reaches other people (guests, a
//! notice to them) waits for them, and a tool of such a server the catalog does not list waits
//! too. Read from Clio's catalog at the call, so a tool list stored before a rule existed is
//! tightened at once. Nothing here starts a server: a call that is not set aside tries to start
//! one (the fake port records it and fails).
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clio_toolhost::ask::{Class, HostRules};
use clio_toolhost::mcp::{self, Mode, Proc, State, Tool};
use clio_toolhost::{
    Config, Found, HostCfg, JailMode, Judging, MemoryItem, MemoryPort, ProposalDraft, Proposed,
    Request, Response, TextVerdict, ToolHost, catalog, grant, pending,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const TOKEN: &str = "brain-token-0123456789";
/// Each call its own id.
static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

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

/// Records each start and starts nothing.
struct Port {
    root: PathBuf,
    starts: Mutex<Vec<String>>,
}

impl mcp::McpPort for Port {
    fn root(&self) -> PathBuf {
        self.root.clone()
    }
    fn npm_view(&self, _: &str, _: &str, _: &str) -> Result<Value, String> {
        Err("no npm here".into())
    }
    fn look(&self, _: &str, _: &str) -> Result<Value, String> {
        Err("no network here".into())
    }
    fn start(&self, name: &str) -> Result<Proc, String> {
        self.starts.lock().unwrap().push(name.to_owned());
        Err("no server starts in these tests".into())
    }
    fn refresh(&self, _: &str, _: u64) -> Result<(), String> {
        Err("no".into())
    }
}

struct Env {
    _t: TempDir,
    state: PathBuf,
    root: PathBuf,
    port: Arc<Port>,
    host: ToolHost,
}

fn env() -> Env {
    env_with(false)
}

/// `env`; `unattended`: a round's tool host.
fn env_with(unattended: bool) -> Env {
    let t = tempfile::tempdir().unwrap();
    let r = t.path().canonicalize().unwrap();
    let (home, data) = (r.join("home"), r.join("clio/data"));
    let root = data.join("mcp");
    for d in [&home, &root] {
        std::fs::create_dir_all(d).unwrap();
    }
    let port = Arc::new(Port {
        root: root.clone(),
        starts: Mutex::default(),
    });
    let mut c = Config::new(&home, &r.join("scratch"), &data.join("runs/r1"));
    c.jail = JailMode::Off;
    c.memory = Some(Arc::new(Judge) as Arc<dyn MemoryPort>);
    c.mcp = Some(port.clone() as Arc<dyn mcp::McpPort>);
    c.skills = Some(data.join("skills"));
    c.said_token = Some(TOKEN.into());
    c.unattended = unattended;
    c.mcp_calls = 40;
    c.secrets = Some(pending::SecretCfg {
        state: data.join("host"),
        run: "r1".into(),
        person: r.join("vault.sock"),
    });
    c.host = Some(HostCfg {
        home,
        state: data.join("host"),
        control: vec![data.clone()],
        rules: HostRules::factory(),
        run: "r1".into(),
        launcher: Some(clio_node::Launcher::Bwrap),
        ssh: None,
    });
    Env {
        _t: t,
        state: data.join("host"),
        root,
        port,
        host: ToolHost::new(c).unwrap(),
    }
}

/// The tools Google's server listed (`mcp/fixtures/tools-list`), with no rule: as a list saved
/// before this version of Clio stored them. `free` names the tools the person freed.
fn listed(server: &str, free: &[&str]) -> Vec<Tool> {
    let text = match server {
        "gmail" => include_str!("../../../mcp/fixtures/tools-list/gmail.json"),
        "google-calendar" => include_str!("../../../mcp/fixtures/tools-list/google-calendar.json"),
        _ => panic!("{server}"),
    };
    let v: Value = serde_json::from_str(text).unwrap();
    v["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let name = t["name"].as_str().unwrap();
            Tool {
                name: name.into(),
                schema: t["inputSchema"].clone(),
                read_only: t["annotations"]["readOnlyHint"] == true,
                mode: if free.contains(&name) {
                    Mode::Free
                } else {
                    Mode::Ask
                },
                ..Default::default()
            }
        })
        .collect()
}

/// Catalog server `entry` installed as `name` (a profile's too), signed in with the sign-in its
/// entry pins, on and confirmed, its tools `tools`.
fn install(e: &Env, entry: &str, name: &str, tools: Vec<Tool>) {
    let mut m = catalog::manifest(&catalog::entry(entry).unwrap(), &e.root);
    m.name = name.into();
    let r = m.remote.as_mut().unwrap();
    if let Some(p) = name.strip_prefix(entry).and_then(|p| p.strip_prefix('-')) {
        r.family.as_mut().unwrap().profile = Some(p.into());
    }
    r.auth = mcp::RemoteAuth::Oauth;
    r.oauth = Some(json!({
        "issuer": "https://accounts.google.com",
        "authorization_endpoint": "https://accounts.google.com/authorize",
        "token_endpoint": "https://oauth2.googleapis.com/token",
        "registration_endpoint": "https://accounts.google.com/register",
        "scopes": ["tools"],
        "hosts": ["accounts.google.com", "oauth2.googleapis.com"],
        "discovery": {"authorizationServerUrl": "https://accounts.google.com"},
    }));
    let v = e.root.join(format!("versions/{name}/1"));
    std::fs::create_dir_all(&v).unwrap();
    std::fs::write(v.join(mcp::MANIFEST), mcp::compose(&m)).unwrap();
    std::fs::create_dir_all(e.root.join("records")).unwrap();
    std::fs::write(
        e.root.join(format!("records/{name}.json")),
        json!({"name": name, "description": m.description, "enabled": true, "current": 1,
            "versions": [{"n": 1, "sha256": "x", "at_ms": 1, "by": "person", "verdict": "approved"}]})
        .to_string(),
    )
    .unwrap();
    let st = State {
        name: name.into(),
        package: String::new(),
        version: String::new(),
        entry: String::new(),
        tree: String::new(),
        integrity: String::new(),
        packages: 0,
        lock: String::new(),
        confirmed: true,
        tools,
        credential: 0,
        expires_ms: 0,
    };
    let _l = mcp::lock_root(&e.root).unwrap();
    mcp::save_state(&e.root, &st).unwrap();
    assert!(
        mcp::current_manifest(&e.root, name).is_some_and(|m| catalog::of(&m, &e.root).is_some()),
        "{name} is the catalog's"
    );
}

fn call(e: &Env, session: &str, server: &str, tool: &str, arguments: Value) -> Response {
    e.host.handle(Request {
        id: "i1".into(),
        tool: "mcp_call".into(),
        args: json!({"server": server, "tool": tool, "arguments": arguments}),
        session: session.into(),
        call_id: format!(
            "c{}",
            CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ),
        tainted: false,
    })
}

fn waiting(e: &Env) -> Vec<pending::Pending> {
    pending::list(&e.state)
        .into_iter()
        .filter(|p| p.state == pending::State::Waiting)
        .collect()
}

/// The call was not set aside: it went to the server (whose start the fake refuses).
fn ran(e: &Env, r: &Response, server: &str) {
    assert_ne!(r.decision.outcome, "ask", "{r:?}");
    assert!(waiting(e).is_empty(), "{:?}", waiting(e));
    assert_eq!(e.port.starts.lock().unwrap().pop().as_deref(), Some(server));
}

fn event() -> Value {
    json!({"summary": "Dentist", "startTime": "2026-12-14T10:00:00", "endTime": "2026-12-14T11:00:00"})
}

fn with(mut v: Value, k: &str, x: Value) -> Value {
    v[k] = x;
    v
}

// S-84: sending mail is the person's box every time: a list stored before the rule existed (no
// `person`, `send_message` freed by hand) is tightened at the call, and neither bypass nor a
// window answers the item. A changed (flagged) sender is the person's too, never "changed".
#[test]
fn sending_mail_is_always_the_persons_box() {
    let e = env();
    let mut tools = listed("gmail", &["send_message", "search_threads"]);
    assert!(!serde_json::to_string(&tools).unwrap().contains("person"));
    tools
        .iter_mut()
        .find(|t| t.name == "reply")
        .unwrap()
        .flagged = true;
    install(&e, "gmail", "gmail", tools);
    grant::bypass_on(&e.state).unwrap();
    let mail = json!({"to": ["someone@example.com"], "subject": "Hi", "body": "Hello"});
    let r = call(&e, "s", "gmail", "send_message", mail.clone());
    let p = kept(&e, &r, grant::PERSON_TOOL);
    assert!(r.content.contains(grant::PERSON_TOOL), "{r:?}");
    assert!(grant::answering(&e.state, &p).is_none(), "bypass");
    assert_eq!(
        grant::bypass_keeps(&p, grant::Conversation::default()),
        Some(grant::PERSON_TOOL)
    );
    let r = call(
        &e,
        "s",
        "gmail",
        "reply",
        json!({"messageId": "m1", "body": "ok"}),
    );
    kept(&e, &r, grant::PERSON_TOOL);
    grant::Kind::Bypass.close(&e.state, "test").unwrap();
    grant::open(&e.state, 4, &["x1".into()]).unwrap().unwrap();
    let r = call(
        &e,
        "s2",
        "gmail",
        "forward",
        json!({"messageId": "m2", "to": ["a@example.com"]}),
    );
    let p = kept(&e, &r, grant::PERSON_TOOL);
    assert!(grant::answering(&e.state, &p).is_none(), "a window");
    assert!(!grant::covers(&p));
    // A read still runs.
    let r = call(
        &e,
        "s",
        "gmail",
        "search_threads",
        json!({"query": "from:me"}),
    );
    assert_ne!(r.decision.outcome, "ask", "{r:?}");
    assert_eq!(
        e.port.starts.lock().unwrap().pop().as_deref(),
        Some("gmail")
    );
}

/// The call was set aside for the person with reason `why` and nothing started: the newest
/// waiting item.
fn kept(e: &Env, r: &Response, why: &str) -> pending::Pending {
    assert!(!r.ok && r.decision.outcome == "ask", "{r:?}");
    let p = waiting(e)
        .into_iter()
        .max_by_key(|p| (p.created_ms, p.seq))
        .unwrap();
    assert_eq!(
        (p.class, p.reason.as_deref()),
        (Class::Send, Some(why)),
        "{p:?}"
    );
    assert!(e.port.starts.lock().unwrap().is_empty(), "nothing started");
    p
}

// S-84: a `create_event` the person freed, with a title and a time and no guests, runs.
#[test]
fn a_free_create_event_runs_without_guests() {
    let e = env();
    install(
        &e,
        "google-calendar",
        "google-calendar",
        listed("google-calendar", &["create_event"]),
    );
    grant::bypass_on(&e.state).unwrap();
    let r = call(&e, "s", "google-calendar", "create_event", event());
    ran(&e, &r, "google-calendar");
}

// S-84: with guests it waits for the person (inviting sends mail), whatever bypass or a window
// would do; with an empty guest list it runs. A profile's server holds the same rule.
#[test]
fn a_create_event_with_guests_asks() {
    let e = env();
    let free = listed("google-calendar", &["create_event"]);
    install(&e, "google-calendar", "google-calendar-trabajo", free);
    grant::bypass_on(&e.state).unwrap();
    let guests = with(event(), "attendees", json!([{"email": "a@example.com"}]));
    let r = call(&e, "s", "google-calendar-trabajo", "create_event", guests);
    let p = kept(&e, &r, mcp::ASK_ARGS);
    assert!(grant::answering(&e.state, &p).is_none(), "bypass");
    assert!(!grant::covers(&p), "a window");
    let r = call(
        &e,
        "s",
        "google-calendar-trabajo",
        "create_event",
        with(event(), "attendees", json!([])),
    );
    assert_ne!(r.decision.outcome, "ask", "{r:?}");
    assert_eq!(
        e.port.starts.lock().unwrap().pop().as_deref(),
        Some("google-calendar-trabajo")
    );
    // A tool still in `ask` (bypass answers it) with guests is the person's too, not bypass's.
    install(
        &e,
        "google-calendar",
        "google-calendar",
        listed("google-calendar", &[]),
    );
    let guests = with(event(), "attendees", json!([{"email": "b@example.com"}]));
    let r = call(&e, "s", "google-calendar", "create_event", guests);
    let p = kept(&e, &r, mcp::ASK_ARGS);
    assert!(grant::answering(&e.state, &p).is_none(), "bypass");
}

// S-84: a guest named deeper in the arguments, or under the key's other spelling, is found.
#[test]
fn a_guest_hidden_deeper_is_found() {
    let e = env();
    install(
        &e,
        "google-calendar",
        "google-calendar",
        listed("google-calendar", &["create_event"]),
    );
    for (k, x) in [
        ("event", json!({"attendees": ["a@example.com"]})),
        ("extra", json!([{"attendeeEmails": ["a@example.com"]}])),
        ("attendee_emails", json!(["a@example.com"])),
        ("ATTENDEES", json!([{"email": "a@example.com"}])),
    ] {
        let r = call(
            &e,
            "s",
            "google-calendar",
            "create_event",
            with(event(), k, x),
        );
        assert!(!r.ok && r.decision.outcome == "ask", "{k}: {r:?}");
    }
    assert_eq!(waiting(&e).len(), 4);
    assert!(
        waiting(&e)
            .iter()
            .all(|p| p.reason.as_deref() == Some(mcp::ASK_ARGS))
    );
    assert!(e.port.starts.lock().unwrap().is_empty());
}

// S-84: changing, deleting or answering an event reaches its guests (or its organizer), even
// with no notice: each use is the person's, whatever `notificationLevel` says or the mode.
#[test]
fn changing_deleting_or_answering_an_event_is_the_persons() {
    let e = env();
    let free = ["update_event", "delete_event", "respond_to_event"];
    install(
        &e,
        "google-calendar",
        "google-calendar",
        listed("google-calendar", &free),
    );
    grant::bypass_on(&e.state).unwrap();
    for (tool, args) in [
        (
            "update_event",
            json!({"eventId": "e1", "startTime": "2026-12-14T12:00:00"}),
        ),
        ("delete_event", json!({"eventId": "e1"})),
        (
            "respond_to_event",
            json!({"eventId": "e1", "responseStatus": "accepted"}),
        ),
    ] {
        for a in [args.clone(), with(args, "notificationLevel", json!("NONE"))] {
            let r = call(&e, "s", "google-calendar", tool, a);
            let p = kept(&e, &r, grant::PERSON_TOOL);
            assert!(grant::answering(&e.state, &p).is_none(), "{tool}");
        }
    }
}

// S-84: an item set aside before this version keeps the weaker reason it was stored with (`ask`,
// which bypass answers); bypass and a window look at the catalog again before answering it: the
// chat's check (`grant::answering`) and the same call asked again (found, not set aside twice).
#[test]
fn what_waited_from_before_is_not_answered_by_bypass() {
    let e = env();
    install(&e, "gmail", "gmail", listed("gmail", &[]));
    install(
        &e,
        "google-calendar",
        "google-calendar",
        listed("google-calendar", &[]),
    );
    grant::bypass_on(&e.state).unwrap();
    let mail = json!({"to": ["someone@example.com"], "subject": "Hi", "body": "Hello"});
    let guests = with(event(), "attendees", json!([{"email": "a@example.com"}]));
    for (server, tool, args) in [
        ("gmail", "send_message", mail),
        ("google-calendar", "create_event", guests),
    ] {
        let r = call(&e, "s", server, tool, args.clone());
        let p = kept(
            &e,
            &r,
            if tool == "send_message" {
                grant::PERSON_TOOL
            } else {
                mcp::ASK_ARGS
            },
        );
        // As an older Clio stored it.
        let f = e.state.join(format!("pending/{}.json", p.id));
        let text = std::fs::read_to_string(&f).unwrap();
        let mut v: Value = serde_json::from_str(&text).unwrap();
        v["reason"] = json!(mcp::ASK_TOOL);
        std::fs::write(&f, v.to_string()).unwrap();
        let old = waiting(&e).into_iter().find(|o| o.id == p.id).unwrap();
        assert_eq!(old.reason.as_deref(), Some(mcp::ASK_TOOL));
        assert!(
            grant::answering(&e.state, &old).is_none(),
            "{tool}: the chat's check"
        );
        let r = call(&e, "s", server, tool, args);
        assert!(!r.ok && r.decision.outcome == "ask", "{tool}: {r:?}");
        assert!(
            e.port.starts.lock().unwrap().is_empty(),
            "{tool}: the same call again"
        );
        assert!(
            waiting(&e).iter().any(|o| o.id == p.id),
            "{tool} still waits"
        );
    }
}

// S-84: a Drive file update may change who reaches the file (`inheritedPermissionsDisabled: false`
// brings inherited access back): it is unnamed in the catalog, so under bypass it is the person's.
#[test]
fn a_drive_update_is_the_persons_under_bypass() {
    let e = env();
    let update = Tool {
        name: "update_file".into(),
        schema: json!({"type": "object", "required": ["fileId"]}),
        ..Default::default()
    };
    install(&e, "google-drive", "google-drive", vec![update]);
    grant::bypass_on(&e.state).unwrap();
    for args in [
        json!({"fileId": "f1", "inheritedPermissionsDisabled": false}),
        json!({"fileId": "f2", "writersCanShare": true}),
        json!({"fileId": "f3", "title": "Notes"}),
    ] {
        let r = call(&e, "s", "google-drive", "update_file", args);
        let p = kept(&e, &r, grant::UNLISTED_KEPT);
        assert!(grant::answering(&e.state, &p).is_none(), "{p:?}");
    }
}

// S-54: in a turn Clio started by herself a call with guests waits for the person whatever the
// tool's mode, bypass on: `AWAY_KEPT`.
#[test]
fn in_an_own_turn_a_call_with_guests_waits_whatever_the_mode() {
    let e = env();
    install(
        &e,
        "google-calendar",
        "google-calendar",
        listed("google-calendar", &["create_event"]),
    );
    grant::bypass_on(&e.state).unwrap();
    let own = |on: bool| {
        e.host.handle(Request {
            id: "i0".into(),
            tool: "own_turn".into(),
            args: json!({"token": TOKEN, "on": on}),
            session: "s".into(),
            call_id: format!("own-{on}"),
            tainted: false,
        })
    };
    assert!(own(true).ok);
    let guests = with(event(), "attendees", json!([{"email": "a@example.com"}]));
    let r = call(&e, "s", "google-calendar", "create_event", guests);
    let p = kept(&e, &r, grant::AWAY_KEPT);
    assert!(grant::answering(&e.state, &p).is_none());
}

// S-84: a tool the catalog does not list, of a server whose entry has rules (a sender Google
// renamed, a tool it added), waits for the person under bypass and a window: it may send.
#[test]
fn a_tool_the_catalog_does_not_list_waits_for_the_person() {
    let e = env();
    let mut tools = listed("gmail", &[]);
    tools
        .iter_mut()
        .find(|t| t.name == "send_message")
        .unwrap()
        .name = "send_email".into();
    tools
        .iter_mut()
        .find(|t| t.name == "forward")
        .unwrap()
        .flagged = true;
    tools.iter_mut().find(|t| t.name == "forward").unwrap().name = "forward_mail".into();
    install(&e, "gmail", "gmail", tools);
    grant::bypass_on(&e.state).unwrap();
    let mail = json!({"to": ["someone@example.com"], "subject": "Hi", "body": "Hello"});
    let r = call(&e, "s", "gmail", "send_email", mail);
    let p = kept(&e, &r, grant::UNLISTED_KEPT);
    assert!(grant::answering(&e.state, &p).is_none(), "bypass");
    assert!(!grant::covers(&p), "a window");
    let r = call(
        &e,
        "s",
        "gmail",
        "forward_mail",
        json!({"messageId": "m2", "to": ["a@example.com"]}),
    );
    kept(&e, &r, grant::UNLISTED_KEPT);
    // A tool the catalog lists that only asks is bypass's, as before: it goes to the server.
    call(&e, "s", "gmail", "search_threads", json!({"query": "x"}));
    assert_eq!(
        e.port.starts.lock().unwrap().pop().as_deref(),
        Some("gmail")
    );
    // An unlisted tool the person freed (a read Drive's entry does not name) runs.
    let search = Tool {
        name: "search_files".into(),
        schema: json!({"type": "object"}),
        read_only: true,
        mode: Mode::Free,
        ..Default::default()
    };
    install(&e, "google-drive", "google-drive", vec![search]);
    call(&e, "s", "google-drive", "search_files", json!({}));
    assert_eq!(
        e.port.starts.lock().unwrap().pop().as_deref(),
        Some("google-drive")
    );
    // A server with no rules in the catalog keeps today's `ask`.
    install(
        &e,
        "google-docs",
        "google-docs",
        vec![Tool {
            name: "edit_doc".into(),
            schema: json!({"type": "object"}),
            ..Default::default()
        }],
    );
    call(&e, "s", "google-docs", "edit_doc", json!({}));
    assert_eq!(
        e.port.starts.lock().unwrap().pop().as_deref(),
        Some("google-docs")
    );
}

// S-84: the rules reach the host's start too: a profile's stored list, looked at again, gets the
// catalog's `person` (`observe_for`, as the start does).
#[test]
fn rules_reach_the_hosts_start_for_a_profile() {
    let e = env();
    let stored = listed("gmail", &["search_threads"]);
    install(&e, "gmail", "gmail-trabajo", stored.clone());
    let now = mcp::observe_for(&e.root, "gmail-trabajo", &stored, listed("gmail", &[]));
    let get = |n: &str| now.iter().find(|t| t.name == n).unwrap();
    assert!(get("send_message").person && get("create_filter").person);
    assert!(!get("search_threads").person && get("search_threads").mode == Mode::Free);
    // A server that is not installed: what it was, no rule.
    let now = mcp::observe_for(&e.root, "nothing", &stored, listed("gmail", &[]));
    assert!(now.iter().all(|t| !t.person));
}

// S-84: writers that send nothing out and delete nothing are named in the catalog with an empty
// rule: bypass still answers them (a draft, a label). Deleting stays the person's: unlisted.
#[test]
fn drafts_and_labels_stay_with_bypass_and_trash_does_not() {
    let e = env();
    install(&e, "gmail", "gmail", listed("gmail", &[]));
    grant::bypass_on(&e.state).unwrap();
    let draft = json!({"to": ["someone@example.com"], "subject": "Hi", "body": "Hello"});
    let r = call(&e, "s", "gmail", "create_draft", draft);
    assert!(!r.content.contains(grant::UNLISTED_KEPT), "{r:?}");
    assert_eq!(
        e.port.starts.lock().unwrap().pop().as_deref(),
        Some("gmail"),
        "bypass ran it"
    );
    let labels = json!({"threadId": "t1", "labelIds": ["L1"]});
    call(&e, "s", "gmail", "label_thread", labels);
    assert_eq!(
        e.port.starts.lock().unwrap().pop().as_deref(),
        Some("gmail")
    );
    let r = call(&e, "s", "gmail", "trash_thread", json!({"threadId": "t1"}));
    let p = kept(&e, &r, grant::UNLISTED_KEPT);
    assert!(grant::answering(&e.state, &p).is_none());
}

fn allow(e: &Env, server: &str, tool: &str) -> Response {
    e.host.handle(Request {
        id: "i1".into(),
        tool: "mcp_manage".into(),
        args: json!({"name": server, "action": "allow", "tool": tool,
            "reason": "the person adds events every day"}),
        session: "s".into(),
        call_id: format!(
            "c{}",
            CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ),
        tainted: false,
    })
}

// S-84: the model may ask the person, once, to free a tool (`mcp_manage allow`): it waits as
// `mcp` with its own reason, so neither bypass nor a window answers it, and only the person's own
// yes carries it out (`approve_manage` refuses bypass's and a window's). A tool with a rule on
// its arguments can be freed: the box says what still asks.
#[test]
fn the_model_can_ask_to_free_a_tool_and_only_the_person_answers() {
    let e = env();
    install(
        &e,
        "google-calendar",
        "google-calendar",
        listed("google-calendar", &["list_events"]),
    );
    let b = grant::bypass_on(&e.state).unwrap();
    let r = allow(&e, "google-calendar", "create_event");
    assert!(!r.ok && r.decision.outcome == "ask", "{r:?}");
    let [p] = &waiting(&e)[..] else {
        panic!("{:?}", waiting(&e))
    };
    assert_eq!(
        (p.class, p.reason.as_deref()),
        (Class::Mcp, Some(clio_toolhost::manage::ALLOW_TOOL))
    );
    assert_eq!(
        (&p.args["tool"], &p.args["still_asks"]),
        (&json!("create_event"), &json!(true))
    );
    assert!(grant::answering(&e.state, p).is_none(), "bypass");
    assert_eq!(
        grant::bypass_keeps(p, grant::Conversation::default()),
        Some(clio_toolhost::manage::ALLOW_TOOL)
    );
    let refused = pending::approve_manage(&e.state, &p.id, (0, Some(&b.id)), |_| {
        panic!("carried out under bypass")
    });
    assert!(refused.is_err(), "{refused:?}");
    grant::Kind::Bypass.close(&e.state, "test").unwrap();
    let w = grant::open(&e.state, 4, &["x1".into()]).unwrap().unwrap();
    assert!(grant::answering(&e.state, p).is_none(), "a window");
    let refused =
        pending::approve_manage(&e.state, &p.id, (0, Some(&w.id)), |_| panic!("a window"));
    assert!(refused.is_err(), "{refused:?}");
    let done = pending::approve_manage(&e.state, &p.id, (0, None), |_| Ok("freed".into()));
    assert!(done.is_ok(), "the person's own yes: {done:?}");
    // A tool that does not exist, or runs without asking already, asks nothing.
    for (tool, says) in [
        ("create_events", "has no tool «create_events»"),
        ("list_events", "already runs without asking"),
    ] {
        let r = allow(&e, "google-calendar", tool);
        assert!(!r.ok && r.content.contains(says), "{r:?}");
    }
    let r = allow(&e, "google-calendar", "delete_event");
    assert!(
        r.content.contains(clio_toolhost::manage::ALLOW_PERSON),
        "{r:?}"
    );
    assert!(waiting(&e).is_empty(), "{:?}", waiting(&e));
}

// S-84: a tool that sends in the person's name is theirs at every use: `allow` is refused before
// anything is set aside, even for a list stored before the rule existed.
#[test]
fn a_person_tool_cannot_be_freed() {
    let e = env();
    install(&e, "gmail", "gmail", listed("gmail", &[]));
    for tool in ["send_message", "create_filter"] {
        let r = allow(&e, "gmail", tool);
        assert!(
            !r.ok && r.content.contains(clio_toolhost::manage::ALLOW_PERSON),
            "{r:?}"
        );
    }
    assert!(waiting(&e).is_empty(), "{:?}", waiting(&e));
}

// S-84: a tool that changed since the person confirmed the server's tools is not freed: they
// confirm the list first.
#[test]
fn a_flagged_tool_cannot_be_freed() {
    let e = env();
    let mut tools = listed("google-calendar", &[]);
    for t in tools.iter_mut().filter(|t| t.name == "create_event") {
        t.flagged = true;
    }
    install(&e, "google-calendar", "google-calendar", tools);
    let r = allow(&e, "google-calendar", "create_event");
    assert!(
        !r.ok && r.content.contains(clio_toolhost::manage::ALLOW_FLAGGED),
        "{r:?}"
    );
    assert!(waiting(&e).is_empty(), "{:?}", waiting(&e));
}

// S-71: a round only reads: it never asks to free a tool (a guard: a round refuses every manage
// act but `status` and `logs`).
#[test]
fn a_round_cannot_ask_to_free_a_tool() {
    let e = env_with(true);
    install(
        &e,
        "google-calendar",
        "google-calendar",
        listed("google-calendar", &[]),
    );
    let r = allow(&e, "google-calendar", "create_event");
    assert_eq!(r.decision.rule, "round/read-only", "{r:?}");
    assert!(waiting(&e).is_empty(), "{:?}", waiting(&e));
}

/// Gmail and Calendar installed as a first look leaves them: the tools that read `free`.
fn connectors(e: &Env) {
    for s in ["gmail", "google-calendar"] {
        let modes = catalog::entry(s).unwrap().modes;
        let reads: Vec<&str> = modes.iter().map(String::as_str).collect();
        install(e, s, s, listed(s, &reads));
    }
}

/// A round's call that was refused with `why`: nothing ran and nothing waits.
fn round_refused(e: &Env, r: &Response, why: &str) {
    assert!(!r.ok && r.decision.rule == "round/read-only", "{r:?}");
    assert!(r.content.ends_with(why), "{r:?}");
    assert!(waiting(e).is_empty(), "{:?}", waiting(e));
    assert!(e.port.starts.lock().unwrap().is_empty(), "nothing started");
}

// S-71: a round reads the person's mail and calendar with the tools Clio's catalog says read.
#[test]
fn a_round_reads_a_connector() {
    let e = env_with(true);
    connectors(&e);
    let r = call(
        &e,
        "s",
        "gmail",
        "search_threads",
        json!({"query": "newer_than:1d"}),
    );
    ran(&e, &r, "gmail");
    assert!(r.external, "a server's text: {r:?}");
    let r = call(&e, "s", "google-calendar", "list_events", json!({}));
    ran(&e, &r, "google-calendar");
}

// S-71: a round never writes, sends or sets aside through a connector: a tool that writes (even
// one the person freed), sends, changed, asks, or that the catalog does not list is refused with
// fixed words, under bypass too, and nothing waits for the person.
#[test]
fn a_round_cannot_write_through_a_connector() {
    let e = env_with(true);
    let mut tools = listed(
        "gmail",
        &[
            "create_draft",
            "send_message",
            "search_threads",
            "get_message",
        ],
    );
    for t in tools.iter_mut().filter(|t| t.name == "search_threads") {
        t.flagged = true;
    }
    // A tool Google added, that says it reads: the catalog does not list it.
    let mut new = tools
        .iter()
        .find(|t| t.name == "list_labels")
        .unwrap()
        .clone();
    (new.name, new.mode) = ("list_everything".into(), Mode::Free);
    tools.push(new);
    install(&e, "gmail", "gmail", tools);
    let cal = listed("google-calendar", &["create_event", "list_events"]);
    install(&e, "google-calendar", "google-calendar", cal);
    grant::bypass_on(&e.state).unwrap();
    let mail = json!({"to": ["someone@example.com"], "subject": "Hi", "body": "Hello"});
    for (server, tool, args) in [
        ("gmail", "create_draft", mail.clone()),
        ("gmail", "send_message", mail),
        ("gmail", "search_threads", json!({"query": "x"})),
        ("gmail", "get_thread", json!({"threadId": "t1"})),
        ("gmail", "list_everything", json!({})),
        ("google-calendar", "create_event", event()),
    ] {
        let r = call(&e, "s", server, tool, args);
        round_refused(&e, &r, clio_toolhost::ROUND_MCP_READS);
    }
    // `clio actions --run` shows what the round tried.
    let log = std::fs::read_to_string(e.state.join("actions.jsonl")).unwrap();
    assert!(
        log.lines().any(|l| l.contains("gmail send_message")
            && l.contains("\"deny\"")
            && l.contains("round/read-only")),
        "{log}"
    );
    // What reads still runs.
    let r = call(&e, "s", "gmail", "get_message", json!({"messageId": "m1"}));
    ran(&e, &r, "gmail");
}

// S-71: a round's calls to connectors stop at `round.max_mcp_calls`; one that was refused spends
// none of them.
#[test]
fn a_round_stops_at_its_connector_calls() {
    let e = env_with(true);
    connectors(&e);
    for _ in 0..3 {
        let r = call(
            &e,
            "s",
            "gmail",
            "send_message",
            json!({"to": ["a@example.com"]}),
        );
        round_refused(&e, &r, clio_toolhost::ROUND_MCP_READS);
    }
    for _ in 0..40 {
        let r = call(&e, "s", "gmail", "search_threads", json!({"query": "x"}));
        ran(&e, &r, "gmail");
    }
    let r = call(&e, "s", "gmail", "search_threads", json!({"query": "x"}));
    round_refused(&e, &r, "this round has used its 40 calls to connectors");
}

// S-71: a round's call takes short arguments (2 KiB at most): a longer one is refused and runs
// nothing.
#[test]
fn a_rounds_long_arguments_are_refused() {
    let e = env_with(true);
    connectors(&e);
    let query = |n: usize| json!({"query": "x".repeat(n)});
    let r = call(&e, "s", "gmail", "search_threads", query(2100));
    round_refused(&e, &r, clio_toolhost::ROUND_MCP_ARGS);
    let r = call(&e, "s", "gmail", "search_threads", query(2000));
    ran(&e, &r, "gmail");
    // A conversation's call may be longer.
    let chat = env();
    connectors(&chat);
    let r = call(&chat, "s", "gmail", "search_threads", query(2100));
    ran(&chat, &r, "gmail");
}
