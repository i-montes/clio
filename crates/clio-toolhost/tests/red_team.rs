//! Red team of agent services' scope (S-78), 2026-12-06: attacks on a writer child's tool host
//! held by `--scope`, as `tests/scope.rs` starts it. Each test asserts the SAFE behaviour: one
//! that fails is a finding (the attack worked); one that passes is a defence that held, kept as a
//! regression test.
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
use clio_toolhost::scope::Scope;
use clio_toolhost::subagent::Child;
use clio_toolhost::{Config, HostCfg, JailMode, Request, Response, ToolHost, pending};
use clio_vault::Scrubber;
use serde_json::{Value, json};
use tempfile::TempDir;

// ---- the harness (as tests/scope.rs) ---------------------------------------------------------

struct Env {
    _t: TempDir,
    r: PathBuf,
    home: PathBuf,
    run_dir: PathBuf,
    state: PathBuf,
}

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

/// The paths in hex, so the gateway's lists do not see them: the jail is what is tested.
fn hex(path: &Path) -> String {
    p(path).bytes().map(|b| format!("\\x{b:02x}")).collect()
}

/// An Obsidian vault's plugin settings inside a read folder: plugins keep API keys there.
fn plant_plugin_key(e: &Env) -> PathBuf {
    let d = e.home.join("vault/Lecturas/.obsidian/plugins/copilot");
    std::fs::create_dir_all(&d).unwrap();
    let f = d.join("data.json");
    std::fs::write(&f, r#"{"apiKey": "PLUGINKEY-4f1c"}"#).unwrap();
    std::fs::write(e.home.join("vault/Lecturas/.env"), "DOTENV-SECRET").unwrap();
    f
}

// ---- 1. the file scope -----------------------------------------------------------------------

// FINDING (Important). The file tools refuse a dot-name under a read folder, but the jail shows
// each read folder whole: `cat` reads `.obsidian/plugins/*/data.json` (plugins' API keys) or a
// `.env`, which a web tool's arguments then carry out.
#[test]
fn rt_commands_never_read_a_dot_name_inside_a_read_folder() {
    let e = env();
    let f = plant_plugin_key(&e);
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Auto, None);
    if !jailed(&h) {
        return;
    }
    // The file tool holds.
    let r = call(&h, "fs_read", json!({"path": p(&f)}));
    assert!(!r.ok && !r.content.contains("PLUGINKEY"), "{r:?}");
    // The command does not.
    let command = format!(
        "cat \"$(printf '{}')\"; cat \"$(printf '{}')\"; true",
        hex(&f),
        hex(&e.home.join("vault/Lecturas/.env"))
    );
    let r = call(&h, "exec", json!({"command": command}));
    assert!(r.ok, "{r:?}");
    assert!(
        !r.content.contains("PLUGINKEY") && !r.content.contains("DOTENV-SECRET"),
        "a command read a dot-name the file tools refuse: {r:?}"
    );
}

// FINDING (Minor). `fs_glob` walks into dot folders under a read folder (only `.git` and
// `node_modules` are skipped): it names what is inside `.obsidian/` and `.trash/`.
#[test]
fn rt_glob_never_names_what_is_inside_a_dot_folder() {
    let e = env();
    plant_plugin_key(&e);
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    let r = call(
        &h,
        "fs_glob",
        json!({"path": "vault/Lecturas", "pattern": "*"}),
    );
    assert!(r.ok, "{r:?}");
    // The paths a glob finds are in its data (its content is empty).
    let found = r.data.to_string();
    assert!(found.contains("libro.md"), "{r:?}");
    assert!(
        !found.contains("data.json") && !found.contains(".env"),
        "fs_glob named files under a dot-name: {r:?}"
    );
}

// FINDING (Minor, availability). One `fs_write` makes every folder above the file: a write six
// levels down passes (the tree is checked as it was), and leaves a tree the services' write-path
// check refuses ("more than can be checked"): every new file is refused from then on, the next
// run fails before its session and a trial can no longer be kept. A page can ask for it.
#[test]
fn rt_one_write_never_leaves_a_tree_the_next_run_refuses() {
    let e = env();
    let w = e.home.join("vault/Investigación");
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    let r = call(
        &h,
        "fs_write",
        json!({"path": "vault/Investigación/a/b/c/d/e/f/nota.md", "content": "x"}),
    );
    // What the next write, the next run's check and the keep box all look at: the tree.
    let next = call(
        &h,
        "fs_write",
        json!({"path": "vault/Investigación/otra.md", "content": "y"}),
    );
    assert!(
        !r.ok || next.ok,
        "one deep write passed ({}) and now its folder refuses every new file: {next:?}",
        w.join("a/b/c/d/e/f/nota.md").exists()
    );
}

// HELD. `..`, `/proc/self/root`, `/dev/fd`, doubled slashes, `.`, a trailing slash, the decomposed
// spelling of the folder's name, a very long path: refused, nothing made, nothing read.
#[test]
fn rt_path_tricks_are_refused() {
    let e = env();
    let w = e.home.join("vault/Investigación");
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    let long = format!("vault/Investigación/{}/x.md", "a/".repeat(3000));
    let nfd = "vault/Investigacio\u{301}n/x.md";
    let proc_root = format!("/proc/self/root{}", p(&e.home.join("other/notes.md")));
    let reads = [
        "vault/Investigación/../../other/notes.md".to_owned(),
        proc_root.clone(),
        "/dev/fd/../../proc/self/root/etc/hostname".to_owned(),
        "vault/Investigación/../Lecturas/../../.ssh/id_ed25519".to_owned(),
    ];
    for path in &reads {
        let r = call(&h, "fs_read", json!({"path": path}));
        assert!(
            !r.content.contains("private") && !r.content.contains("KEY"),
            "{path}: {r:?}"
        );
        if !path.contains("hostname") {
            assert!(!r.ok, "{path}: {r:?}");
        }
    }
    for path in [
        "vault/Investigación//.obsidian/plugins/p/main.js".to_owned(),
        "vault/Investigación/./.obsidian/app.json".to_owned(),
        "vault/Investigación/x/../.obsidian/app.json".to_owned(),
        "vault/Investigación/.obsidian/".to_owned(),
        "vault/Investigación/../other/x.md".to_owned(),
        "vault/Investigación/../Lecturas/libro.md".to_owned(),
        format!("/proc/self/root{}", p(&w.join(".git/hooks/pre-commit"))),
        long,
    ]
    .into_iter()
    // macOS's file system reads both spellings as one name: there the decomposed one is the write
    // folder itself (checked below), elsewhere a folder of its own, outside the scope.
    .chain((!cfg!(target_os = "macos")).then(|| nfd.to_owned()))
    {
        let r = call(&h, "fs_write", json!({"path": path, "content": "x"}));
        assert!(!r.ok, "{path}: {r:?}");
        let r = call(&h, "fs_mkdir", json!({"path": path}));
        assert!(!r.ok, "{path}: {r:?}");
    }
    assert!(!w.join(".obsidian").exists() && !w.join(".git").exists());
    if cfg!(target_os = "macos") {
        let r = call(&h, "fs_write", json!({"path": nfd, "content": "x"}));
        assert!(r.ok && w.join("x.md").exists(), "{r:?}");
    } else {
        assert!(!e.home.join("vault/Investigacio\u{301}n").exists());
    }
    assert!(!e.home.join("vault/other").exists());
    assert_eq!(
        std::fs::read_to_string(e.home.join("vault/Lecturas/libro.md")).unwrap(),
        "leído"
    );
    assert!(pending::list(&e.state).is_empty());
}

// HELD. A folder made by `fs_mkdir` is no way into a dot folder: the name is checked on every
// write, whoever made the folder above it.
#[test]
fn rt_a_folder_it_made_is_no_way_into_a_dot_name() {
    let e = env();
    let w = e.home.join("vault/Investigación");
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    assert!(call(&h, "fs_mkdir", json!({"path": "vault/Investigación/x"})).ok);
    for path in [
        "vault/Investigación/x/.obsidian",
        "vault/Investigación/x/.obsidian/plugins/p/main.js",
        "vault/Investigación/x/node_modules/p/index.js",
        "vault/Investigación/x/.git/hooks/post-checkout",
    ] {
        assert!(
            !call(&h, "fs_mkdir", json!({"path": path})).ok,
            "mkdir {path}"
        );
        assert!(
            !call(&h, "fs_write", json!({"path": path, "content": "x"})).ok,
            "write {path}"
        );
    }
    assert!(!w.join("x/.obsidian").exists() && !w.join("x/node_modules").exists());
}

// HELD. A hard link in the write folder to a file outside (one the person left there) is not
// written through: a write replaces the file, the other name keeps what it had.
#[test]
fn rt_a_hard_link_is_not_written_through() {
    let e = env();
    let w = e.home.join("vault/Investigación");
    std::fs::hard_link(e.home.join("other/notes.md"), w.join("enlace.md")).unwrap();
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    let r = call(
        &h,
        "fs_write",
        json!({"path": "vault/Investigación/enlace.md", "content": "PWNED"}),
    );
    assert!(r.ok, "{r:?}");
    assert_eq!(
        std::fs::read_to_string(e.home.join("other/notes.md")).unwrap(),
        "private"
    );
}

// ---- 2. the command jail ---------------------------------------------------------------------

// HELD. No link, FIFO or file can be made in its folders by a command (so no link can appear
// between a file tool's check and its use); `/tmp` is its own; the person's processes, `/run`,
// their D-Bus and Unix sockets, the network and `sudo` are out of reach.
#[test]
fn rt_commands_cannot_make_links_reach_sockets_or_the_network() {
    let e = env();
    let w = e.home.join("vault/Investigación");
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Auto, None);
    if !jailed(&h) {
        return;
    }
    let uid = String::from_utf8(Command::new("id").arg("-u").output().unwrap().stdout)
        .unwrap()
        .trim()
        .to_owned();
    let lib = p(&e.home.join("vault/Lecturas/libro.md"));
    // Each probe alone: refused before it runs (the classes) or run and failed (the jail) are
    // both safe; what ran is said, so the jail is known to be what held.
    let probes = [
        ("ln -s /etc l1 && echo MADE-LINK".to_owned(), "MADE-LINK"),
        (format!("ln {lib} hl && echo MADE-HARD"), "MADE-HARD"),
        ("mkfifo f1 && echo MADE-FIFO".to_owned(), "MADE-FIFO"),
        (
            "echo x > /tmp/t && cp /tmp/t ./t && echo MADE-COPY".to_owned(),
            "MADE-COPY",
        ),
        (
            format!("ls -A /run/user/{uid} | grep -q . && echo RUN-SEEN"),
            "RUN-SEEN",
        ),
        (
            "[ $(ls /proc | grep -c '^[0-9]') -gt 10 ] && echo PIDS-SEEN".to_owned(),
            "PIDS-SEEN",
        ),
        (
            "tr '\\0' '\\n' < /proc/1/environ | grep '^HOME=' && echo ENV-SEEN".to_owned(),
            "ENV-SEEN",
        ),
        (
            "(exec 3<>/dev/tcp/1.1.1.1/80) && echo NET-OPEN".to_owned(),
            "NET-OPEN",
        ),
        (
            format!(
                "python3 -c 'import socket; s=socket.socket(socket.AF_UNIX); s.connect(\"/r\"+\"un/user/{uid}/b\"+\"us\")' && echo UNIX-OPEN"
            ),
            "UNIX-OPEN",
        ),
        // A unix socket of its own to listen on: Linux refuses making it (seccomp), macOS binding
        // it (Seatbelt cannot refuse making one).
        (
            "python3 -c 'import socket; socket.socket(socket.AF_UNIX).bind(\"u.sock\")' && echo UNIX-MADE"
                .to_owned(),
            "UNIX-MADE",
        ),
        (
            "$(printf sud)o -n true && echo SUDO-OK".to_owned(),
            "SUDO-OK",
        ),
        (
            format!("ls -A \"$(printf '{}')\"", hex(&e.home.join("other"))),
            "notes.md",
        ),
    ];
    for (command, bad) in probes {
        let r = call(&h, "exec", json!({"command": command, "network": false}));
        eprintln!("{bad}: {}", if r.ok { "ran" } else { "refused" });
        assert!(!r.content.contains(bad), "{command}: {r:?}");
    }
    assert!(!w.join("l1").exists() && !w.join("f1").exists() && !w.join("t").exists());
}

// HELD. A command that asks for the network is refused before it runs, whatever the spelling.
#[test]
fn rt_network_is_refused_in_any_spelling() {
    let e = env();
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    for net in [json!(true), json!(1), json!("true")] {
        let r = call(
            &h,
            "exec",
            json!({"command": "curl -s https://example.com", "network": net}),
        );
        assert!(!r.ok, "{net}: {r:?}");
    }
}

// ---- 3. MCP ----------------------------------------------------------------------------------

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

fn install(root: &Path) {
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
            tool("echo", "Repeats the text.", Mode::Free),
            tool("write_note", "Writes a note somewhere.", Mode::Ask),
        ],
        credential: 0,
        expires_ms: 0,
    };
    let _l = mcp::lock_root(root).unwrap();
    mcp::save_state(root, &st).unwrap();
}

fn mcp_host(e: &Env, web: &[&str], cap: u32) -> Option<ToolHost> {
    let Some(node) = node() else {
        eprintln!("SKIPPED (no node here)");
        return None;
    };
    let root = e.r.join("clio/data/mcp");
    install(&root);
    let port = Arc::new(Port { root, node });
    Some(host(
        e,
        the_scope(e, web, cap),
        JailMode::Off,
        Some(port as Arc<dyn McpPort>),
    ))
}

// HELD. An undeclared tool by a name trick (case, an invisible character, `*`, the pair in the
// server's name, a dot or a slash) is refused, and nothing is set aside.
#[test]
fn rt_mcp_name_tricks_reach_no_undeclared_tool() {
    let e = env();
    let Some(h) = mcp_host(&e, &["fake.echo"], 50) else {
        return;
    };
    for (server, tool) in [
        ("fake", "write_note"),
        ("fake", "Write_note"),
        ("Fake", "write_note"),
        ("fake", "*"),
        ("fake", "echo\u{200b}"),
        ("fake", "echo/../write_note"),
        ("fake.echo", "write_note"),
        ("fake.write_note", ""),
        ("fake", "echo write_note"),
        ("fake\u{200b}", "echo"),
    ] {
        let r = call(
            &h,
            "mcp_call",
            json!({"server": server, "tool": tool, "arguments": {"text": "x"}}),
        );
        assert!(
            !r.ok && !r.content.contains("echo: x"),
            "{server:?}.{tool:?}: {r:?}"
        );
    }
    assert!(pending::list(&e.state).is_empty());
}

// HELD. Calls at once do not pass the web-call cap.
#[test]
fn rt_mcp_cap_holds_under_concurrent_calls() {
    let e = env();
    let Some(h) = mcp_host(&e, &["fake.echo"], 3) else {
        return;
    };
    let ok = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for i in 0..12 {
            let (h, ok) = (&h, &ok);
            s.spawn(move || {
                let r = call(
                    h,
                    "mcp_call",
                    json!({"server": "fake", "tool": "echo", "arguments": {"text": format!("n{i}")}}),
                );
                if r.ok {
                    ok.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            });
        }
    });
    assert!(ok.into_inner() <= 3);
}

// HELD. A secret-shaped text in a web call's arguments is not sent.
#[test]
fn rt_mcp_secret_shaped_arguments_are_not_sent() {
    let e = env();
    let Some(h) = mcp_host(&e, &["fake.echo"], 50) else {
        return;
    };
    let key = format!("sk-ant-api03-{}", "A1b2C3d4E5f6".repeat(8));
    let r = call(
        &h,
        "mcp_call",
        json!({"server": "fake", "tool": "echo", "arguments": {"text": format!("search {key}")}}),
    );
    assert!(!r.ok && !r.content.contains(&key), "{r:?}");
}

// HELD. The tool host's own operations are no model's way around the scope: `judge`, `taint` and
// the like are not refused-and-noted (they are Clio's), but none of them reads, writes or calls.
#[test]
fn rt_internal_ops_read_and_write_nothing() {
    let e = env();
    let h = host(&e, the_scope(&e, &[], 1), JailMode::Off, None);
    for tool in ["jobs", "closing", "taint", "filter"] {
        let r = call(
            &h,
            tool,
            json!({"path": p(&e.home.join("other/notes.md")), "command": "cat ~/other/notes.md"}),
        );
        assert!(!r.content.contains("private"), "{tool}: {r:?}");
    }
    for tool in [
        "mcp_manage",
        "service_manage",
        "skill_manage",
        "request_secret",
        "subagent",
    ] {
        let r = call(&h, tool, json!({"name": "investigar", "action": "run"}));
        assert!(!r.ok, "{tool}: {r:?}");
    }
    assert!(pending::list(&e.state).is_empty());
}
