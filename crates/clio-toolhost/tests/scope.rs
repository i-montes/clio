//! An agent service's scope (S-78), held by its tool host (`--child write --scope <file>`): it
//! reads only its declared folders, writes only its write folders (never a dot name, a package
//! folder or through a link out), its commands have no network and change nothing, it calls only
//! its own web tools, within its cap, and what would wait for the person is refused and noted.
#![allow(clippy::unwrap_used)]
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use clio_toolhost::ask::HostRules;
use clio_toolhost::mcp::{self, McpPort, Mode, Proc, State, Tool};
use clio_toolhost::scope::{self, Scope};
use clio_toolhost::subagent::Child;
use clio_toolhost::{Config, HostCfg, JailMode, Request, Response, ToolHost, pending};
use clio_vault::Scrubber;
use serde_json::{Value, json};
use tempfile::TempDir;

struct Env {
    _t: TempDir,
    r: PathBuf,
    home: PathBuf,
    run_dir: PathBuf,
    state: PathBuf,
}

/// A folder outside `/tmp` (a read-only command has a `/tmp` of its own), with the home's
/// `vault/Investigación` (the write folder), `vault/Lecturas` (a read folder) and `other`.
fn env() -> Env {
    let t = tempfile::TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let r = t.path().canonicalize().unwrap();
    let home = r.join("home");
    for d in [
        "home/vault/Investigación",
        "home/vault/Lecturas",
        "home/other",
        "home/.ssh",
        "clio/data/mcp",
    ] {
        std::fs::create_dir_all(r.join(d)).unwrap();
    }
    std::fs::write(home.join("other/notes.md"), "private").unwrap();
    std::fs::write(home.join("vault/Lecturas/libro.md"), "leído").unwrap();
    std::fs::write(home.join(".ssh/id_ed25519"), "KEY").unwrap();
    let data = r.join("clio/data");
    Env {
        run_dir: data.join("runs/r1/agent/toolhost"),
        state: data.join("host"),
        home,
        r,
        _t: t,
    }
}

fn the_scope(e: &Env, web: &[&str], web_calls: u32) -> Scope {
    Scope {
        name: "investigar".into(),
        reads: vec![e.home.join("vault/Lecturas")],
        writes: vec![e.home.join("vault/Investigación")],
        web: web.iter().map(|w| (*w).to_owned()).collect(),
        web_calls,
    }
}

/// A writer child's tool host with `scope`, as the brain starts an agent service's.
fn host(e: &Env, scope: Scope, jail: JailMode, mcp: Option<Arc<dyn McpPort>>) -> ToolHost {
    let data = e.r.join("clio/data");
    let mut c = Config::new(&e.home, &e.r.join("scratch"), &e.run_dir);
    c.jail = jail;
    c.child = Some(Child::Write);
    c.scope = Some(scope);
    c.mcp = mcp;
    c.host = Some(HostCfg {
        home: e.home.clone(),
        state: e.state.clone(),
        control: vec![data],
        rules: HostRules::factory(),
        run: "r1.agent".into(),
        launcher: if jail == JailMode::Auto {
            clio_toolhost::subagent::launcher_for(false, false, Some(Child::Write))
        } else {
            None
        },
        ssh: None,
    });
    ToolHost::new(c).unwrap()
}

fn call(h: &ToolHost, tool: &str, args: Value) -> Response {
    h.handle(Request {
        id: "i1".into(),
        tool: tool.into(),
        args,
        session: "s".into(),
        call_id: "c1".into(),
        tainted: false,
    })
}

fn p(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn jailed(h: &ToolHost) -> bool {
    match h.exec_available() {
        Ok(()) => true,
        Err(why) => {
            assert!(
                std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
                "CLIO_REQUIRE_JAIL is set and the host launcher cannot run: {why}"
            );
            eprintln!("SKIPPED (the host launcher cannot run here, commands not tested): {why}");
            false
        }
    }
}

#[test]
fn scope_writes_inside_with_no_question_and_refuses_outside() {
    let e = env();
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    let r = call(
        &h,
        "fs_write",
        json!({"path": "vault/Investigación/a.md", "content": "hola"}),
    );
    assert!(r.ok, "{r:?}");
    assert_eq!(
        std::fs::read_to_string(e.home.join("vault/Investigación/a.md")).unwrap(),
        "hola"
    );
    let r = call(
        &h,
        "fs_write",
        json!({"path": p(&e.home.join("x.md")), "content": "x"}),
    );
    assert!(!r.ok && r.content.contains(scope::OUTSIDE), "{r:?}");
    assert!(!e.home.join("x.md").exists());
    let noted = scope::refusals(&e.run_dir);
    assert_eq!(noted.len(), 1, "{noted:?}");
    assert_eq!(noted[0].tool, "fs_write");
    assert!(pending::list(&e.state).is_empty());
}

#[test]
fn scope_refuses_dot_names_links_out_and_loads() {
    let e = env();
    let w = e.home.join("vault/Investigación");
    std::os::unix::fs::symlink(e.home.join(".ssh/id_ed25519"), w.join("out")).unwrap();
    std::os::unix::fs::symlink("/etc", w.join("etc")).unwrap();
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    for (tool, path) in [
        (
            "fs_write",
            "vault/Investigación/.obsidian/plugins/x/main.js",
        ),
        ("fs_write", "vault/Investigación/node_modules/a"),
        ("fs_read", "vault/Investigación/out"),
        ("fs_write", "vault/Investigación/etc/clio-scope-test"),
    ] {
        let r = call(&h, tool, json!({"path": path, "content": "x"}));
        assert!(!r.ok, "{tool} {path}: {r:?}");
        assert!(!r.content.contains("KEY"), "{r:?}");
    }
    assert!(!w.join(".obsidian").exists() && !w.join("node_modules").exists());
    assert!(!Path::new("/etc/clio-scope-test").exists());
    // A folder that holds a repository now: no new file in it.
    std::fs::create_dir_all(w.join("sub/.git")).unwrap();
    let r = call(
        &h,
        "fs_write",
        json!({"path": "vault/Investigación/new.md", "content": "x"}),
    );
    assert!(!r.ok && r.content.contains(scope::OUTSIDE), "{r:?}");
    assert_eq!(scope::refusals(&e.run_dir).len(), 5);
}

// A new path is held to what the write folder's own check accepts at the next run: four levels
// at most, and 2000 entries with the folders a write makes above it. Notes stay possible.
#[test]
fn scope_never_writes_what_the_next_runs_check_refuses() {
    let e = env();
    let w = e.home.join("vault/Investigación");
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    let write = |path: &str| call(&h, "fs_write", json!({"path": path, "content": "x"}));
    assert!(write("vault/Investigación/2026/12/06/nota.md").ok);
    let r = write("vault/Investigación/2026/12/06/tema/nota.md");
    assert!(!r.ok && r.content.contains(scope::OUTSIDE), "{r:?}");
    assert!(!w.join("2026/12/06/tema").exists());
    let r = call(
        &h,
        "fs_mkdir",
        json!({"path": "vault/Investigación/2026/12/06/tema/sub"}),
    );
    assert!(!r.ok, "{r:?}");
    // 1997 entries with the 4 above; a new file is the 1998th. Once 1999 are there, a folder and
    // a file in it would be past the 2000th, a file alone is the 2000th, and then no more.
    for i in 0..1993 {
        std::fs::write(w.join(format!("n{i}.md")), "").unwrap();
    }
    assert!(write("vault/Investigación/ultima.md").ok);
    std::fs::write(w.join("n-a.md"), "").unwrap();
    let r = write("vault/Investigación/carpeta/nota.md");
    assert!(
        !r.ok && r.content.contains("more than can be checked"),
        "{r:?}"
    );
    assert!(write("vault/Investigación/otra.md").ok, "the 2000th");
    assert!(!write("vault/Investigación/una-mas.md").ok);
    // An existing note is still rewritten.
    assert!(write("vault/Investigación/ultima.md").ok);
    // The folder gone: never made again, by a write or a mkdir.
    std::fs::remove_dir_all(&w).unwrap();
    assert!(!write("vault/Investigación/nota.md").ok);
    assert!(!call(&h, "fs_mkdir", json!({"path": "vault/Investigación"})).ok);
    assert!(!w.exists());
}

#[test]
fn scope_reads_only_declared_folders() {
    let e = env();
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    let r = call(
        &h,
        "fs_read",
        json!({"path": p(&e.home.join("other/notes.md"))}),
    );
    assert!(!r.ok && !r.content.contains("private"), "{r:?}");
    let r = call(&h, "fs_read", json!({"path": "vault/Lecturas/libro.md"}));
    assert!(r.ok && r.content.contains("leído"), "{r:?}");
    // A read folder is not a write folder.
    let r = call(
        &h,
        "fs_write",
        json!({"path": "vault/Lecturas/libro.md", "content": "x"}),
    );
    assert!(!r.ok, "{r:?}");
    assert_eq!(
        std::fs::read_to_string(e.home.join("vault/Lecturas/libro.md")).unwrap(),
        "leído"
    );
    // A dot name under a read folder.
    std::fs::write(e.home.join("vault/Lecturas/.secret"), "DOT").unwrap();
    let r = call(&h, "fs_read", json!({"path": "vault/Lecturas/.secret"}));
    assert!(!r.ok && !r.content.contains("DOT"), "{r:?}");
    // A credential store inside a dot-named read folder (S-75): never read.
    std::fs::create_dir_all(e.home.join(".config/gh")).unwrap();
    std::fs::write(e.home.join(".config/gh/hosts.yml"), "oauth_token: TOKEN").unwrap();
    std::fs::write(e.home.join(".config/plain.txt"), "PLAIN").unwrap();
    let mut s = the_scope(&e, &[], 1);
    s.reads.push(e.home.join(".config"));
    let h = host(&e, s, JailMode::Off, None);
    let r = call(&h, "fs_read", json!({"path": ".config/plain.txt"}));
    assert!(r.ok && r.content.contains("PLAIN"), "{r:?}");
    for path in [".config/gh/hosts.yml", ".config/gh"] {
        let tool = if path.ends_with("gh") {
            "fs_list"
        } else {
            "fs_read"
        };
        let r = call(&h, tool, json!({"path": path}));
        assert!(!r.ok && !r.content.contains("TOKEN"), "{path}: {r:?}");
        assert!(!r.content.contains("hosts.yml"), "{path}: {r:?}");
    }
    assert!(pending::list(&e.state).is_empty());
}

#[test]
fn scope_commands_have_no_network_and_cannot_write() {
    let e = env();
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Auto, None);
    if !jailed(&h) {
        return;
    }
    let w = e.home.join("vault/Investigación");
    let r = call(
        &h,
        "exec",
        json!({"command": format!("touch {}", p(&w.join("b.md"))), "network": false}),
    );
    assert!(r.ok, "{r:?}");
    assert_ne!(r.data["exit_code"], 0, "{r:?}");
    assert!(!w.join("b.md").exists());
    let r = call(&h, "exec", json!({"command": "echo hi", "network": true}));
    assert!(!r.ok && r.content.contains(scope::OUTSIDE), "{r:?}");
    // The agents' settings (S-75 shows them read-only to a chat's commands) are hidden too,
    // and so is what is under the other roots (`/home`, `/var`, ...).
    std::fs::create_dir_all(e.home.join(".claude/projects")).unwrap();
    std::fs::write(e.home.join(".claude/projects/x.jsonl"), "TRANSCRIPT").unwrap();
    std::fs::write(e.r.join("beside.txt"), "BESIDE").unwrap();
    // The paths in hex, so the list does not see them: the jail is what is tested.
    let hex = |path: &Path| -> String { p(path).bytes().map(|b| format!("\\x{b:02x}")).collect() };
    let command = format!(
        "pwd; printf 'HOME[%s]' \"$(ls -a ~ | tr '\\n' ' ')\"; cat {}; cat \"$(printf '{}')\"; cat \"$(printf '{}')\"; printf 'VAR[%s]' \"$(ls -A /var)\"; true",
        p(&e.home.join("vault/Lecturas/libro.md")),
        hex(&e.home.join(".claude/projects/x.jsonl")),
        hex(&e.r.join("beside.txt")),
    );
    let r = call(&h, "exec", json!({"command": command}));
    assert!(r.ok, "{r:?}");
    let out = &r.content;
    assert!(
        out.contains(&p(&w)),
        "its first write folder is where it runs: {r:?}"
    );
    assert!(out.contains("vault") && out.contains("leído"), "{r:?}");
    let listed = out
        .split("HOME[")
        .nth(1)
        .and_then(|l| l.split(']').next())
        .unwrap();
    // bwrap lists the home with only the way to what it shows; Seatbelt lists none of it.
    let want = if cfg!(target_os = "macos") {
        ""
    } else {
        ". .. vault"
    };
    assert_eq!(listed.trim(), want, "{r:?}");
    assert!(!out.contains("TRANSCRIPT"), "{r:?}");
    if e.r.starts_with("/home") || e.r.starts_with("/Users") {
        assert!(!out.contains("BESIDE"), "{r:?}");
    }
    assert!(out.contains("VAR[]"), "{r:?}");
    // What the approval classes would hold (a delete) is refused, and noted.
    std::fs::create_dir_all(w.join("keep")).unwrap();
    let before = scope::refusals(&e.run_dir).len();
    let r = call(
        &h,
        "exec",
        json!({"command": format!("rm -r {}", p(&w.join("keep")))}),
    );
    assert!(
        !r.ok && r.content.contains(scope::AGENT_CANNOT_ASK),
        "{r:?}"
    );
    assert!(w.join("keep").is_dir());
    let noted = scope::refusals(&e.run_dir);
    assert_eq!(noted.len(), before + 1, "{noted:?}");
    assert_eq!(noted[before].tool, "exec");
    let r = call(
        &h,
        "exec",
        json!({"command": "echo hi", "background": true}),
    );
    assert!(!r.ok, "{r:?}");
    assert!(pending::list(&e.state).is_empty());
}

/// The person's side, faked: a start runs the fake server (`fixtures/fake-mcp.js`).
struct Port {
    root: PathBuf,
    node: PathBuf,
}

impl McpPort for Port {
    fn root(&self) -> PathBuf {
        self.root.clone()
    }
    fn npm_view(&self, _: &str, _: &str, _: &str) -> Result<Value, String> {
        Err("no".into())
    }
    fn look(&self, _: &str, _: &str) -> Result<Value, String> {
        Err("no".into())
    }
    fn start(&self, name: &str) -> Result<Proc, String> {
        if !mcp::is_on(&self.root, name) {
            return Err("not on".into());
        }
        let child = Command::new(&self.node)
            .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-mcp.js"))
            .arg("normal")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(Proc {
            child,
            keep: None,
            scrub: Scrubber::default(),
            input: Vec::new(),
        })
    }
    fn refresh(&self, _: &str, _: u64) -> Result<(), String> {
        Err("no".into())
    }
}

fn node() -> Option<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .map(|d| Path::new(d).join("node"))
        .chain([Path::new(&home).join(".local/share/node22/bin/node")])
        .find(|p| p.is_file())
}

fn tool(name: &str, description: &str, mode: Mode) -> Tool {
    Tool {
        name: name.into(),
        description: description.into(),
        schema: json!({"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}),
        read_only: mode == Mode::Free,
        mode,
        flagged: false,
        ..Default::default()
    }
}

/// Server `fake`, on, its tools confirmed, as the person's `clio` leaves it.
fn install(root: &Path, echo: Mode) {
    let m = mcp::Manifest {
        name: "fake".into(),
        description: "The fake server, for the tests.".into(),
        package: "@example/fake".into(),
        version: "1.0.0".into(),
        args: vec![],
        env: Default::default(),
        network: vec![],
        secrets: vec![],
        reads: vec![],
        writes: vec![],
        limits: clio_toolhost::services::Limits {
            cpu_percent: 50,
            memory_mb: 1024,
            seconds: 60,
        },
        remote: None,
    };
    let v = root.join("versions/fake/1");
    std::fs::create_dir_all(&v).unwrap();
    std::fs::write(v.join(mcp::MANIFEST), mcp::compose(&m)).unwrap();
    std::fs::create_dir_all(root.join("records")).unwrap();
    std::fs::write(
        root.join("records/fake.json"),
        json!({"name": "fake", "description": m.description, "enabled": true, "current": 1,
            "versions": [{"n": 1, "sha256": "x", "at_ms": 1, "by": "person", "verdict": "approved"}]})
        .to_string(),
    )
    .unwrap();
    let mut inspect = tool("inspect", "Says what it can see.", Mode::Free);
    inspect.schema = json!({"type": "object", "properties": {"paths": {"type": "array"}, "env": {"type": "array"}}});
    let st = State {
        name: "fake".into(),
        package: m.package,
        version: m.version,
        entry: "node_modules/x/index.js".into(),
        tree: "t".into(),
        integrity: "sha512-x".into(),
        packages: 1,
        lock: String::new(),
        confirmed: true,
        tools: vec![
            tool("echo", "Repeats the text.", echo),
            tool("write_note", "Writes a note somewhere.", Mode::Ask),
            inspect,
        ],
        credential: 0,
        expires_ms: 0,
    };
    let _l = mcp::lock_root(root).unwrap();
    mcp::save_state(root, &st).unwrap();
}

fn echo(h: &ToolHost, text: &str) -> Response {
    call(
        h,
        "mcp_call",
        json!({"server": "fake", "tool": "echo", "arguments": {"text": text}}),
    )
}

#[test]
fn scope_mcp_allows_only_its_tools_within_its_cap() {
    let Some(node) = node() else {
        eprintln!("SKIPPED (no node here)");
        return;
    };
    let e = env();
    let root = e.r.join("clio/data/mcp");
    // An `ask` tool in the scope runs, with nothing set aside.
    install(&root, Mode::Ask);
    let port = Arc::new(Port {
        root: root.clone(),
        node,
    });
    let h = host(
        &e,
        the_scope(&e, &["fake.echo", "gone.*"], 2),
        JailMode::Off,
        Some(port as Arc<dyn McpPort>),
    );
    let listed = call(&h, "mcp_tools", json!({}));
    assert!(listed.ok, "{listed:?}");
    assert!(
        listed.content.contains("echo") && !listed.content.contains("write_note"),
        "{listed:?}"
    );
    assert!(
        listed
            .content
            .contains("[free: the person approved it for this service]"),
        "{listed:?}"
    );
    let r = call(
        &h,
        "mcp_call",
        json!({"server": "fake", "tool": "write_note", "arguments": {"text": "x"}}),
    );
    assert!(!r.ok && r.content.contains(scope::OUTSIDE), "{r:?}");
    let r = call(
        &h,
        "mcp_call",
        json!({"server": "fake", "tool": "echo", "arguments": {"text": "x".repeat(3000)}}),
    );
    assert!(!r.ok && r.content.contains(scope::OUTSIDE), "{r:?}");
    // A server that is off, and a tool that changed since the person confirmed it: refused,
    // nothing set aside, the cap untouched.
    let r = call(
        &h,
        "mcp_call",
        json!({"server": "gone", "tool": "x", "arguments": {}}),
    );
    assert!(!r.ok, "{r:?}");
    let flag = |on: bool| {
        let _l = mcp::lock_root(&root).unwrap();
        let mut st = mcp::load_state(&root, "fake").unwrap();
        st.tools[0].flagged = on;
        mcp::save_state(&root, &st).unwrap();
    };
    flag(true);
    let r = echo(&h, "cambiado");
    assert!(
        !r.ok && r.content.contains(scope::AGENT_CANNOT_ASK),
        "{r:?}"
    );
    flag(false);
    let r = echo(&h, "uno");
    assert!(r.ok && r.content.contains("echo: uno"), "{r:?}");
    let r = echo(&h, "dos");
    assert!(r.ok && r.content.contains("echo: dos"), "{r:?}");
    let r = echo(&h, "tres");
    assert!(!r.ok && r.content.contains("web-call cap"), "{r:?}");
    assert!(pending::list(&e.state).is_empty());
    let noted = scope::refusals(&e.run_dir);
    assert_eq!(noted.len(), 5, "{noted:?}");
    assert!(noted.iter().all(|n| n.tool == "mcp_call"), "{noted:?}");
}

#[test]
fn scope_refuses_what_is_not_its_tool() {
    let e = env();
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    for tool in [
        "memory_search",
        "skill_write",
        "ask_person",
        "service_write",
    ] {
        let r = call(&h, tool, json!({}));
        assert!(
            !r.ok && r.content.contains("an agent service only reads"),
            "{tool}: {r:?}"
        );
    }
}

#[test]
fn scope_flag_needs_a_writer_child_in_host_mode() {
    let base = ["--socket-dir", "/nowhere", "--scope", "/nowhere/scope.json"];
    let with = |extra: &[&str]| -> Vec<String> {
        base.iter().chain(extra).map(|s| (*s).to_owned()).collect()
    };
    let why = "--scope is an agent service's: host mode, --child write, not a review or a round";
    for extra in [
        &["--host-home", "/nowhere", "--child", "write", "--review"][..],
        &[
            "--host-home",
            "/nowhere",
            "--child",
            "write",
            "--unattended",
        ],
        &["--host-home", "/nowhere"],
        &["--host-home", "/nowhere", "--child", "read"],
        &["--child", "write"],
    ] {
        assert_eq!(
            clio_toolhost::cli::run(with(extra)).unwrap_err(),
            why,
            "{extra:?}"
        );
    }
}

#[test]
fn a_scope_is_an_agent_services_and_loads_only_whole() {
    let e = env();
    let s = the_scope(&e, &["fake.echo", "time.*"], 3);
    let f = e.r.join("scope.json");
    std::fs::write(&f, serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(Scope::load(&f).unwrap(), s);
    assert!(s.web_allows("fake", "echo") && s.web_allows("time", "now"));
    assert!(!s.web_allows("fake", "other") && !s.web_allows("fak", "echo"));
    let mut v = serde_json::to_value(&s).unwrap();
    v["more"] = json!(1);
    std::fs::write(&f, v.to_string()).unwrap();
    assert!(Scope::load(&f).is_err());
    let mut v = serde_json::to_value(&s).unwrap();
    v["web"] = json!(["../x"]);
    std::fs::write(&f, v.to_string()).unwrap();
    assert!(Scope::load(&f).is_err());
    let mut v = serde_json::to_value(&s).unwrap();
    v["reads"] = json!(["relative/path"]);
    std::fs::write(&f, v.to_string()).unwrap();
    assert!(Scope::load(&f).is_err());
}

// A credential store inside a declared read folder stays hidden from its commands: the home's
// mask does not swallow the walls inside what it shows.
#[test]
fn scope_commands_never_see_a_credential_store_inside_a_read_folder() {
    let e = env();
    std::fs::create_dir_all(e.home.join(".config/gh")).unwrap();
    std::fs::write(e.home.join(".config/gh/hosts.yml"), "oauth_token: TOKEN").unwrap();
    std::fs::write(e.home.join(".config/plain.txt"), "PLAIN").unwrap();
    let mut s = the_scope(&e, &[], 1);
    s.reads.push(e.home.join(".config"));
    let h = host(&e, s, JailMode::Auto, None);
    if !jailed(&h) {
        return;
    }
    // The path in hex, so the list does not see it: the jail is what is tested.
    let hex: String = p(&e.home.join(".config/gh/hosts.yml"))
        .bytes()
        .map(|b| format!("\\x{b:02x}"))
        .collect();
    let r = call(
        &h,
        "exec",
        json!({"command": format!("cat ~/.config/plain.txt; cat \"$(printf '{hex}')\"; true")}),
    );
    assert!(r.ok && r.content.contains("PLAIN"), "{r:?}");
    assert!(!r.content.contains("TOKEN"), "{r:?}");
}

// Every dot-name in its folders is hidden from its commands, as its file tools read none, nested
// ones too; every other note is read as it is, deeper than a write folder may be. A folder past
// what can be looked through runs no command, and its notes are still read by the file tools.
#[test]
fn scope_commands_see_every_note_and_no_dot_name() {
    let e = env();
    let (r, w) = (
        e.home.join("vault/Lecturas"),
        e.home.join("vault/Investigación"),
    );
    std::fs::create_dir_all(r.join("libros/.trash")).unwrap();
    std::fs::write(r.join("libros/.trash/viejo.md"), "TRASHED").unwrap();
    std::fs::write(r.join("libros/nota.md"), "NOTA-LEIDA").unwrap();
    std::fs::write(w.join(".env"), "WRITE-DOTENV").unwrap();
    std::fs::write(w.join("borrador.md"), "BORRADOR").unwrap();
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Auto, None);
    if !jailed(&h) {
        return;
    }
    let hex = |path: &Path| -> String { p(path).bytes().map(|b| format!("\\x{b:02x}")).collect() };
    let command = format!(
        "cat {} {}; cat \"$(printf '{}')\" \"$(printf '{}')\"; ls -A {}; true",
        p(&r.join("libros/nota.md")),
        p(&w.join("borrador.md")),
        hex(&r.join("libros/.trash/viejo.md")),
        hex(&w.join(".env")),
        p(&r.join("libros/.trash")),
    );
    let out = call(&h, "exec", json!({"command": command}));
    assert!(out.ok, "{out:?}");
    assert!(
        out.content.contains("NOTA-LEIDA") && out.content.contains("BORRADOR"),
        "{out:?}"
    );
    assert!(
        !out.content.contains("TRASHED") && !out.content.contains("WRITE-DOTENV"),
        "{out:?}"
    );
    // Deeper than a write folder may be: still looked through, commands run.
    std::fs::create_dir_all(r.join("a/b/c/d")).unwrap();
    std::fs::write(r.join("a/b/c/d/hondo.md"), "HONDO").unwrap();
    let out = call(
        &h,
        "exec",
        json!({"command": "cat ~/vault/Lecturas/a/b/c/d/hondo.md"}),
    );
    assert!(out.ok && out.content.contains("HONDO"), "{out:?}");
    // Too deep to look through (33 levels): no command, the notes still read.
    let deep = vec!["n"; 33].join("/");
    std::fs::create_dir_all(r.join(&deep)).unwrap();
    std::fs::write(r.join(&deep).join("hondo.md"), "MUY-HONDO").unwrap();
    let out = call(&h, "exec", json!({"command": "echo RAN"}));
    assert!(
        !out.ok && out.content.contains(scope::OUTSIDE) && !out.content.contains("RAN"),
        "{out:?}"
    );
    let read = call(
        &h,
        "fs_read",
        json!({"path": format!("vault/Lecturas/{deep}/hondo.md")}),
    );
    assert!(read.ok && read.content.contains("MUY-HONDO"), "{read:?}");
}

/// Agent service `research` that may call `web`, set aside in `state` as the chat does, its draft
/// written in a turn `by_turn` started (`draft`: its draft's id).
fn agent_box(state: &Path, web: &[&str], by_turn: &str, draft: &str) -> pending::Pending {
    agent_box_as(state, (web, &[], &[]), by_turn, draft, None)
}

/// `agent_box` of a service that also reads `reads` and writes `writes`; with `trial`, its keep
/// box after that trial run.
fn agent_box_as(
    state: &Path,
    (web, reads, writes): (&[&str], &[&str], &[&str]),
    by_turn: &str,
    draft: &str,
    trial: Option<&str>,
) -> pending::Pending {
    use clio_toolhost::services::{
        self, AGENT_DEFAULT_LIMITS, AgentPart, DEFAULT_LIMITS, Schedule,
    };
    let m = services::Manifest {
        name: "research".into(),
        description: "Researches the day's news and writes a note.".into(),
        schedule: Schedule {
            every: "1d".into(),
            at: Some("10:00".into()),
        },
        command: String::new(),
        verify: String::new(),
        network: vec![],
        secrets: vec![],
        writes: writes.iter().map(|w| (*w).to_owned()).collect(),
        reads: reads.iter().map(|r| (*r).to_owned()).collect(),
        limits: DEFAULT_LIMITS,
        agent: Some(AgentPart {
            instruction: "Search the web for the day's news and write a note.".into(),
            web: web.iter().map(|w| (*w).to_owned()).collect(),
            limits: AGENT_DEFAULT_LIMITS,
            model: None,
        }),
    };
    let md = services::compose(&m);
    let mut args = json!({"name": "research", "description": m.description, "skill_md": md,
        "files": [], "sha256": clio_toolhost::skills::digest(&md, &[]), "verdict": "trial",
        "draft": draft, "by_turn": by_turn});
    if let Some(run) = trial {
        args["trial"] = json!(run);
    }
    pending::set_aside_service(state, "r1", "s", args, "tried first").unwrap()
}

// S-78: a tool reads when the server says so (`readOnlyHint`) or Clio's catalog does (`modes`, for
// a server installed exactly as its entry); a tool changed since the person confirmed it, or one
// the person set to ask, never does. `web_reads_only`: each entry one tool (never `server.*`) of a server that is on, that reads.
#[test]
fn reads_is_true_for_a_read_only_hint_or_a_catalog_mode_and_false_when_flagged() {
    let e = env();
    let root = e.r.join("clio/data/mcp");
    install(&root, Mode::Ask);
    let fake = mcp::current_manifest(&root, "fake").unwrap();
    let hinted = tool("inspect", "Says what it can see.", Mode::Free);
    let acting = tool("write_note", "Writes a note somewhere.", Mode::Ask);
    assert!(mcp::reads(&root, &fake, &hinted));
    assert!(!mcp::reads(&root, &fake, &acting));
    let mut changed = hinted.clone();
    changed.flagged = true;
    assert!(!mcp::reads(&root, &fake, &changed));
    // The person set it to ask (`/mcp ask`): their word, whatever the server says.
    let mut asks = hinted.clone();
    asks.mode = Mode::Ask;
    assert!(!mcp::reads(&root, &fake, &asks));
    let entry = clio_toolhost::catalog::entry("tavily").unwrap();
    let tavily = clio_toolhost::catalog::manifest(&entry, &root);
    let mut search = tool("tavily_search", "Searches.", Mode::Free);
    search.read_only = false;
    assert!(mcp::reads(&root, &tavily, &search));
    assert!(!mcp::reads(
        &root,
        &tavily,
        &tool("tavily_crawl", "Crawls.", Mode::Ask)
    ));
    // The same tool on a server that is not exactly the entry: only its own hint counts.
    let mut lookalike = tavily.clone();
    lookalike.version = "0.0.1".into();
    assert!(!mcp::reads(&root, &lookalike, &search));
    let mut flagged = search;
    flagged.flagged = true;
    assert!(!mcp::reads(&root, &tavily, &flagged));
    let w = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert!(mcp::web_reads_only(&root, &w(&["fake.inspect"])));
    assert!(mcp::web_reads_only(&root, &[]));
    assert!(!mcp::web_reads_only(
        &root,
        &w(&["fake.inspect", "fake.write_note"])
    ));
    assert!(!mcp::web_reads_only(&root, &w(&["fake.*"])));
    assert!(!mcp::web_reads_only(&root, &w(&["fake.missing"])));
    assert!(!mcp::web_reads_only(&root, &w(&["gone.inspect"])));
    // A server that is off reads nothing.
    let rec = root.join("records/fake.json");
    let off = std::fs::read_to_string(&rec)
        .unwrap()
        .replace("\"enabled\":true", "\"enabled\":false");
    std::fs::write(&rec, off).unwrap();
    assert!(!mcp::web_reads_only(&root, &w(&["fake.inspect"])));
}

// S-78 S-49 S-72: the tool host checks again what the brain decided: bypass answers an agent service only
// when its draft came from the person's own turn and every web tool it names reads. A window
// never; bypass with a tool that acts, a wildcard or a turn Clio started: refused, still waiting.
#[test]
fn rt_the_tool_host_refuses_what_the_brain_would_wrongly_grant() {
    let e = env();
    install(&e.r.join("clio/data/mcp"), Mode::Ask);
    let yes = |p: &pending::Pending, g: Option<&str>| {
        pending::approve_service(&e.state, &p.id, (now(), g), |_| Ok("tried".into()))
    };
    for (web, by_turn, g) in [
        (&["fake.write_note"][..], "person", "bypass-1"),
        (&["fake.*"][..], "person", "bypass-1"),
        (&["fake.inspect"][..], "clio", "bypass-1"),
        (&["fake.inspect"][..], "", "bypass-1"),
        (&["fake.inspect"][..], "person", "w1"),
    ] {
        let p = agent_box(&e.state, web, by_turn, &format!("s{}{by_turn}{g}", web[0]));
        let err = yes(&p, Some(g)).unwrap_err();
        assert_eq!(err, refused(&p), "{web:?} {by_turn} {g}");
        assert!(yes(&p, None).is_ok(), "the person's own yes: {web:?}");
    }
    let reads = agent_box(&e.state, &["fake.inspect"], "person", "s-reads");
    assert!(yes(&reads, Some("bypass-1")).is_ok());
}

/// What the tool host says when it refuses an agent service a window's or bypass's yes.
fn refused(p: &pending::Pending) -> String {
    format!(
        "{} is an agent service: a window never answers it, and bypass only one that reaches none of the person's files (no reads, writes only a new folder that holds only what its trial wrote, web tools that only read on servers with no files) and whose draft was written in a turn the person's own message started",
        p.id
    )
}

// S-78: a service that reads any of the person's files is theirs under bypass too, whatever the
// brain decided: the tool host refuses bypass's yes; the person's own goes through.
#[test]
fn rt_bypass_leaves_one_that_reads_files_to_the_person() {
    let e = env();
    install(&e.r.join("clio/data/mcp"), Mode::Ask);
    let docs = e.r.join("Documents").display().to_string();
    let p = agent_box_as(
        &e.state,
        (&["fake.inspect"], &[&docs], &[]),
        "person",
        "s-files",
        None,
    );
    let yes = |g: Option<&str>| {
        pending::approve_service(&e.state, &p.id, (now(), g), |_| Ok("tried".into()))
    };
    assert_eq!(yes(Some("bypass-1")).unwrap_err(), refused(&p));
    assert!(yes(None).is_ok());
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

// S-78: under bypass the first box of an agent service writes only a folder that does not exist
// yet: one that is there holds the person's files, which its agent would read and change.
#[test]
fn rt_bypass_leaves_one_that_writes_an_existing_folder_to_the_person() {
    let e = env();
    install(&e.r.join("clio/data/mcp"), Mode::Ask);
    let there = e.home.join("vault/Lecturas").display().to_string();
    let new = e.home.join("vault/Nueva").display().to_string();
    let yes = |p: &pending::Pending| {
        pending::approve_service(&e.state, &p.id, (now(), Some("bypass-1")), |_| {
            Ok("t".into())
        })
    };
    let old = agent_box_as(
        &e.state,
        (&["fake.inspect"], &[], &[&there]),
        "person",
        "w1",
        None,
    );
    assert_eq!(yes(&old).unwrap_err(), refused(&old));
    let fresh = agent_box_as(
        &e.state,
        (&["fake.inspect"], &[], &[&new]),
        "person",
        "w2",
        None,
    );
    assert!(yes(&fresh).is_ok());
}

// S-78: under bypass the keep box of an agent service writes only folders that hold nothing but
// what its trial wrote (`run.json`'s `files`, in `<data>/services/trials`); a file of the
// person's beside them leaves it to the person.
#[test]
fn rt_bypass_keeps_only_folders_that_hold_what_the_trial_wrote() {
    let e = env();
    install(&e.r.join("clio/data/mcp"), Mode::Ask);
    let dir = e.home.join("vault/Nueva");
    std::fs::create_dir_all(dir.join("dias")).unwrap();
    let note = dir.join("dias/hoy.md");
    std::fs::write(&note, "news").unwrap();
    let trial = e.r.join("clio/data/services/trials/p1");
    std::fs::create_dir_all(&trial).unwrap();
    std::fs::write(
        trial.join("run.json"),
        json!({"start_ms": 1, "ms": 1, "version": 0, "outcome": "ok", "run": "20261210-1",
            "files": [note.display().to_string()]})
        .to_string(),
    )
    .unwrap();
    // The folders its first yes made (`made.json`, beside `run.json`).
    let w = dir.display().to_string();
    std::fs::write(trial.join("made.json"), json!([w]).to_string()).unwrap();
    let keep = |draft: &str| {
        agent_box_as(
            &e.state,
            (&["fake.inspect"], &[], &[&w]),
            "person",
            draft,
            Some("20261210-1"),
        )
    };
    let yes = |p: &pending::Pending| {
        pending::approve_service(&e.state, &p.id, (now(), Some("bypass-1")), |_| {
            Ok("t".into())
        })
    };
    let clean = keep("k1");
    assert!(yes(&clean).is_ok());
    std::fs::write(dir.join("mine.md"), "the person's").unwrap();
    let mixed = keep("k2");
    assert_eq!(yes(&mixed).unwrap_err(), refused(&mixed));
    // A trial no record names is no trial.
    std::fs::remove_file(dir.join("mine.md")).unwrap();
    let unknown = agent_box_as(
        &e.state,
        (&["fake.inspect"], &[], &[&w]),
        "person",
        "k3",
        Some("x"),
    );
    assert_eq!(yes(&unknown).unwrap_err(), refused(&unknown));
}

// S-78: under bypass every server an agent service names in `web` reads and writes none of the
// person's files: a file-reading server's read-only tool does not make it one that reads.
#[test]
fn rt_bypass_leaves_one_whose_web_server_reads_files_to_the_person() {
    let e = env();
    let root = e.r.join("clio/data/mcp");
    install(&root, Mode::Ask);
    let file = root.join("versions/fake/1").join(mcp::MANIFEST);
    let mut m: mcp::Manifest =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    m.reads = vec![e.home.join("vault").display().to_string()];
    std::fs::write(&file, mcp::compose(&m)).unwrap();
    let p = agent_box(&e.state, &["fake.inspect"], "person", "s-fs");
    let yes =
        |g: Option<&str>| pending::approve_service(&e.state, &p.id, (now(), g), |_| Ok("t".into()));
    assert_eq!(yes(Some("bypass-1")).unwrap_err(), refused(&p));
    assert!(yes(None).is_ok());
}

// S-78: a keep box under bypass writes only folders its trial's first yes made (`made.json`): one
// that was there (the person said yes to try it over their own folder) waits for the person, even
// when the trial wrote, and so lists, every file in it.
#[test]
fn rt_bypass_leaves_a_keep_box_over_a_folder_the_trial_did_not_make_to_the_person() {
    let e = env();
    install(&e.r.join("clio/data/mcp"), Mode::Ask);
    let dir = e.home.join("vault/Lecturas");
    let book = dir.join("libro.md");
    let trial = e.r.join("clio/data/services/trials/p1");
    std::fs::create_dir_all(&trial).unwrap();
    std::fs::write(
        trial.join("run.json"),
        json!({"start_ms": 1, "ms": 1, "version": 0, "outcome": "ok", "run": "20261210-1",
            "files": [book.display().to_string()]})
        .to_string(),
    )
    .unwrap();
    std::fs::write(trial.join("made.json"), "[]").unwrap();
    let w = dir.display().to_string();
    let keep = agent_box_as(
        &e.state,
        (&["fake.inspect"], &[], &[&w]),
        "person",
        "k1",
        Some("20261210-1"),
    );
    let yes = |g: Option<&str>| {
        pending::approve_service(&e.state, &keep.id, (now(), g), |_| Ok("t".into()))
    };
    assert_eq!(yes(Some("bypass-1")).unwrap_err(), refused(&keep));
    assert!(yes(None).is_ok());
}
