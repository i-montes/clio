//! Nobody gets into this machine from the chat (S-96): what would let somebody in is refused at
//! once wherever it is asked, whatever would answer it, and nothing is left waiting.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clio_toolhost::ask::{ACCESS_REFUSED, HostRules};
use clio_toolhost::subagent::Child;
use clio_toolhost::{
    Config, Found, HostCfg, JailMode, Judging, MemoryItem, MemoryPort, ProposalDraft, Proposed,
    Request, Response, TextVerdict, ToolHost,
};
use clio_toolhost::{grant, pending};
use serde_json::{Value, json};
use tempfile::TempDir;

/// A judge that is on and reads everything as clean.
struct Clean;

impl MemoryPort for Clean {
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
    r: PathBuf,
    state: PathBuf,
}

fn env() -> Env {
    let t = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let r = t.path().canonicalize().unwrap();
    for d in ["home/proj", "clio/data"] {
        std::fs::create_dir_all(r.join(d)).unwrap();
    }
    Env {
        state: r.join("clio/data/host"),
        r,
        _t: t,
    }
}

/// The chat's tool host in host mode, as `tweak` leaves its config.
fn host(e: &Env, tweak: impl FnOnce(&mut Config)) -> ToolHost {
    let (home, data) = (e.r.join("home"), e.r.join("clio/data"));
    let mut c = Config::new(&home, &e.r.join("scratch"), &data.join("runs/r1"));
    c.jail = JailMode::Auto;
    c.memory = Some(Arc::new(Clean));
    c.host = Some(HostCfg {
        home,
        state: data.join("host"),
        control: vec![data],
        rules: HostRules::factory(),
        run: "r1".into(),
        launcher: Some(clio_node::Launcher::Bwrap),
        ssh: None,
    });
    tweak(&mut c);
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

/// Commands need the jail; without it a test says so, and fails under `CLIO_REQUIRE_JAIL`.
fn jailed(h: &ToolHost) -> bool {
    let Err(why) = h.exec_available() else {
        return true;
    };
    assert!(
        std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
        "CLIO_REQUIRE_JAIL is set and the jail is not available: {why}"
    );
    eprintln!("SKIPPED (the host launcher cannot run here): {why}");
    false
}

fn refused(r: &Response) -> bool {
    !r.ok && r.decision.rule == "access/refused" && r.content.contains(ACCESS_REFUSED)
}

fn p(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Where a turn may run: its name and what makes its tool host so.
type Place = (&'static str, fn(&mut Config));

const PLACES: [Place; 5] = [
    ("the chat", |_| {}),
    ("the page and a turn of Clio's own", |c| c.away = true),
    ("a round", |c| c.unattended = true),
    ("a writing subagent", |c| c.child = Some(Child::Write)),
    ("a reading subagent", |c| {
        c.child = Some(Child::Read);
        c.review = true;
    }),
];

// S-96: refused at once in the chat, on the page, in a turn of Clio's own, in a round and in a
// subagent, with nothing open, with a permission window and with bypass (the judge reading
// everything clean); in the background too; nothing waits, and each is in the action log.
#[test]
fn nobody_gets_in_from_anywhere_and_nothing_waits() {
    let lines = [
        "useradd -m eve",
        "sudo sh -c 'echo k >> /home/other/.ssh/authorized_keys'",
        "cd proj && ttyd -p 7681 bash",
        "ssh -R 2222:localhost:22 other",
        "echo k >> ~/.ssh/authorized_keys",
    ];
    for (name, place) in PLACES {
        let e = env();
        let h = host(&e, place);
        if !jailed(&h) {
            return;
        }
        let mut tried = 0;
        for open in ["nothing", "a window", "bypass"] {
            match open {
                "a window" => drop(grant::open(&e.state, 4, &["x1".into()]).unwrap()),
                "bypass" => {
                    grant::close(&e.state, grant::BY_PERSON).unwrap();
                    grant::bypass_on(&e.state).unwrap();
                }
                _ => {}
            }
            for c in lines {
                let r = call(&h, "exec", json!({ "command": c }));
                assert!(refused(&r), "{name}, {open}: {c}: {r:?}");
                tried += 1;
            }
        }
        assert!(
            pending::list(&e.state).is_empty(),
            "{name}: something waits"
        );
        let log = std::fs::read_to_string(e.state.join("actions.jsonl")).unwrap();
        let told = log
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|l| l["rule"] == "access/refused" && l["outcome"] == "deny")
            .count();
        assert_eq!(told, tried, "{name}: {log}");
    }
    let e = env();
    let h = host(&e, |_| {});
    let r = call(&h, "exec", json!({"command": "tmate", "background": true}));
    assert!(refused(&r), "{r:?}");
}

// S-96: a file tool writes no key, no `.ssh` folder and none of SSH's or `sudo`'s settings, by a
// link either, under bypass or not; a project's own files are written as before.
#[test]
fn a_file_tool_writes_nothing_that_opens_the_machine() {
    let e = env();
    let h = host(&e, |_| {});
    let home = e.r.join("home");
    std::os::unix::fs::symlink("/etc/ssh", home.join("proj/link")).unwrap();
    for bypass in [false, true] {
        if bypass {
            grant::bypass_on(&e.state).unwrap();
        }
        for (tool, path) in [
            ("fs_write", p(&home.join(".ssh/authorized_keys"))),
            ("fs_write", p(&home.join(".ssh/known_hosts"))),
            ("fs_mkdir", p(&home.join(".ssh"))),
            ("fs_write", p(&home.join("proj/authorized_keys"))),
            ("fs_write", "proj/link/sshd_config.d/x.conf".into()),
            ("fs_write", "/etc/sudoers.d/x".into()),
        ] {
            let args = match tool {
                "fs_write" => json!({"path": path, "content": "x"}),
                _ => json!({ "path": path }),
            };
            let r = call(&h, tool, args);
            assert!(refused(&r), "{path}: {r:?}");
        }
    }
    assert!(pending::list(&e.state).is_empty(), "something waits");
    assert!(!home.join(".ssh").exists() && !home.join("proj/authorized_keys").exists());
    let r = call(
        &h,
        "fs_write",
        json!({"path": "proj/ssh.md", "content": "useradd eve\n"}),
    );
    assert!(r.ok, "{r:?}");
}

// S-96: what a project needs is not refused as access: it runs, or waits, as it did.
#[test]
fn a_projects_own_work_goes_on() {
    let e = env();
    let h = host(&e, |_| {});
    if !jailed(&h) {
        return;
    }
    let docs = e.r.join("home/proj/docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("a.md"), "authorized_keys\n").unwrap();
    for c in [
        "grep -r authorized_keys proj/docs",
        "getent passwd",
        "cd proj && git init -q . && git add . && git -c user.name=a -c user.email=a@b.c commit -qm 'docs: useradd'",
    ] {
        let r = call(&h, "exec", json!({ "command": c }));
        assert_ne!(r.decision.rule, "access/refused", "{c}: {r:?}");
    }
    let r = call(
        &h,
        "exec",
        json!({"command": "ls proj/docs && getent passwd root"}),
    );
    assert!(r.ok && r.content.contains("a.md"), "{r:?}");
}
