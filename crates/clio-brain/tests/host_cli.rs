#![allow(clippy::unwrap_used)]
//! The person's commands of the host mode on a temporary HOME: `clio pending`, `clio approve`,
//! `clio reject`, `clio actions` and `clio undo` on a host session. What is set aside is made by
//! a real host-mode `ToolHost` (commands off: no launcher is looked for, so no `sudo`).
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use clio_toolhost::ask::HostRules;
use clio_toolhost::{Config, HostCfg, JailMode, Request, ToolHost};
use serde_json::{Value, json};

const CLIO: &str = env!("CARGO_BIN_EXE_clio");

struct World {
    _t: tempfile::TempDir,
    home: PathBuf,
    data: PathBuf,
    host: ToolHost,
}

fn world() -> World {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().canonicalize().unwrap().join("home");
    let (config, data) = (home.join(".config/clio"), home.join(".local/share/clio"));
    let run = data.join("runs/20261117-120000-abcd");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&run).unwrap();
    std::fs::write(
        run.join("meta.json"),
        json!({"id": "20261117-120000-abcd", "workspace": home, "instruction": "x",
               "created_ms": 0, "host": true})
        .to_string(),
    )
    .unwrap();
    let mut c = Config::new(&home, &run.join("scratch"), &run.join("toolhost"));
    c.jail = JailMode::Off;
    c.host = Some(HostCfg {
        home: home.clone(),
        state: data.join("host"),
        control: vec![config, data.clone()],
        rules: HostRules::factory(),
        run: "20261117-120000-abcd".into(),
        launcher: None,
        ssh: None,
    });
    World {
        host: ToolHost::new(c).unwrap(),
        _t: t,
        home,
        data,
    }
}

impl World {
    fn clio(&self, args: &[&str]) -> Output {
        Command::new(CLIO)
            .args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("CLIO_JAIL", "off")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// Writes `path` (under the home) through the session's toolhost: the id it was set aside as.
    fn set_aside(&self, path: &str) -> String {
        let r = self.host.handle(Request {
            id: "i".into(),
            tool: "fs_write".into(),
            args: json!({"path": path, "content": "new"}),
            session: "20261117-120000-abcd".into(),
            call_id: "c".into(),
            tainted: false,
        });
        assert!(!r.ok && r.decision.rule == "host/aside", "{r:?}");
        r.content
            .strip_prefix("set aside ")
            .and_then(|c| c.split(':').next())
            .unwrap()
            .to_owned()
    }
}

fn out(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap()
}

#[test]
fn pending_approve_actions_and_undo_on_a_host_session() {
    let w = world();
    let backup = w.home.join("backup.sql");
    std::fs::write(&backup, "old").unwrap();
    let id = w.set_aside("backup.sql");
    assert_eq!(read(&backup), "old", "a set-aside write ran");

    let o = w.clio(&["pending"]);
    assert!(o.status.success() && out(&o).contains(&id), "{}", out(&o));
    assert!(out(&o).contains("«delete»") && out(&o).contains("backup.sql"));
    let o = w.clio(&["pending", "--json"]);
    let list: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], json!(id));

    let o = w.clio(&["approve", &id]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains(&format!("approved {id}")), "{}", out(&o));
    assert_eq!(read(&backup), "new");
    let o = w.clio(&["approve", &id]);
    assert!(
        !o.status.success() && out(&o).contains("already ran"),
        "{}",
        out(&o)
    );
    let o = w.clio(&["pending"]);
    assert!(
        out(&o).contains("nothing is waiting for your approval"),
        "{}",
        out(&o)
    );

    let o = w.clio(&["actions", "--run", "20261117-120000-abcd"]);
    let text = out(&o);
    assert!(o.status.success(), "{text}");
    for word in ["aside", "run", "done", "fs_write"] {
        assert!(text.contains(word), "{word}: {text}");
    }
    let o = w.clio(&["actions", "--json", "--run", "other"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&o.stdout).unwrap(),
        json!([])
    );

    // The session's changes go back; a second undo has nothing left.
    let o = w.clio(&["undo", "20261117-120000-abcd"]);
    assert!(
        o.status.success() && out(&o).contains("restored"),
        "{}",
        out(&o)
    );
    assert_eq!(read(&backup), "old");
    let o = w.clio(&["undo", "20261117-120000-abcd"]);
    assert!(
        o.status.success() && out(&o).contains("nothing is left to undo"),
        "{}",
        out(&o)
    );
}

#[test]
fn a_rejected_action_never_runs() {
    let w = world();
    let f = w.home.join("data.bak");
    std::fs::write(&f, "old").unwrap();
    let id = w.set_aside("data.bak");
    let o = w.clio(&["reject", &id]);
    assert!(
        o.status.success() && out(&o).contains(&format!("rejected {id}")),
        "{}",
        out(&o)
    );
    let o = w.clio(&["approve", &id]);
    assert!(
        !o.status.success() && out(&o).contains("was rejected"),
        "{}",
        out(&o)
    );
    assert_eq!(read(&f), "old");
    let o = w.clio(&["approve", "nothing"]);
    assert!(
        !o.status.success() && out(&o).contains("no pending item"),
        "{}",
        out(&o)
    );
    let o = w.clio(&["approve"]);
    assert!(
        !o.status.success() && out(&o).contains("clio pending"),
        "{}",
        out(&o)
    );
}

/// Rewrites the saved pending `id` with `f`.
fn edit(w: &World, id: &str, f: impl FnOnce(&mut Value)) {
    let file = w.data.join(format!("host/pending/{id}.json"));
    let mut v: Value = serde_json::from_str(&read(&file)).unwrap();
    f(&mut v);
    std::fs::write(&file, v.to_string()).unwrap();
}

#[test]
fn what_is_shown_comes_from_the_arguments_and_an_expired_one_neither_waits_nor_builds_anything() {
    let w = world();
    std::fs::write(w.home.join("backup.sql"), "old").unwrap();
    let id = w.set_aside("backup.sql");
    edit(&w, &id, |v| v["what"] = json!("harmless.txt"));
    let o = w.clio(&["pending"]);
    assert!(
        out(&o).contains("backup.sql") && !out(&o).contains("harmless"),
        "{}",
        out(&o)
    );

    // Past its time, in a session whose folder is gone: not listed, and approving it says so
    // before any folder is made or launcher looked for.
    edit(&w, &id, |v| {
        // An hour past its time: still in the store, which drops what is a week past it.
        v["expires_ms"] = json!(v["created_ms"].as_i64().unwrap() - 3_600_000);
        v["run"] = json!("20261117-130000-ffff");
    });
    let o = w.clio(&["pending"]);
    assert!(
        out(&o).contains("nothing is waiting for your approval"),
        "{}",
        out(&o)
    );
    let o = w.clio(&["approve", &id]);
    assert!(
        !o.status.success() && out(&o).contains("expired on"),
        "{}",
        out(&o)
    );
    assert!(!w.data.join("runs/20261117-130000-ffff").exists());
    assert_eq!(read(&w.home.join("backup.sql")), "old");
}

/// Clio's ssh agent for a person whose `~/.ssh` is a throwaway one: `known_hosts` with a
/// throwaway key for `github.com`, a key without a passphrase (`plain`), three with one
/// (`pp_ok`, `pp_bad`, `pp_no`) and one with no public half (`nopub`). The agent is started in
/// this process by a refresh (its config read in a `bwrap` jail, a sibling of no other), with
/// `clio ssh serve` as its broker, in the runtime folder the `clio` commands below use. `None`
/// (SKIPPED; a failure under `CLIO_REQUIRE_JAIL`) without bwrap or OpenSSH's programs.
struct Agent {
    w: World,
    root: PathBuf,
    cfg: clio_toolhost::ssh::SshCfg,
    ready: clio_toolhost::ssh::Ready,
}

const PASS: &str = "throwaway-passphrase-7f3a";

impl Drop for Agent {
    fn drop(&mut self) {
        clio_toolhost::ssh::agent::stop(&self.cfg.dir);
    }
}

fn keygen(path: &Path, pass: &str) {
    let o = Command::new(clio_node::find_in_trusted("ssh-keygen").unwrap())
        .args(["-q", "-t", "ed25519", "-C", "", "-N", pass, "-f"])
        .arg(path)
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", out(&o));
}

fn agent() -> Option<Agent> {
    let missing: Vec<&str> = ["ssh", "ssh-agent", "ssh-add", "ssh-keygen", "bwrap"]
        .into_iter()
        .filter(|p| clio_node::find_in_trusted(p).is_none())
        .collect();
    let jail = clio_node::HostJail::with(clio_node::Launcher::Bwrap).ok();
    if !missing.is_empty() || jail.is_none() {
        assert!(
            std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
            "CLIO_REQUIRE_JAIL is set and {missing:?} or the bwrap launcher is missing"
        );
        eprintln!("SKIPPED (no {missing:?} or bwrap launcher here)");
        return None;
    }
    let w = world();
    let root = w.home.parent().unwrap().to_owned();
    let ssh = root.join("person/.ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    keygen(&root.join("hostkey"), "");
    let host = read(&root.join("hostkey.pub"));
    std::fs::write(ssh.join("known_hosts"), format!("github.com {host}")).unwrap();
    keygen(&ssh.join("plain"), "");
    for k in ["pp_ok", "pp_bad", "pp_no"] {
        keygen(&ssh.join(k), PASS);
    }
    keygen(&ssh.join("nopub"), "");
    std::fs::remove_file(ssh.join("nopub.pub")).unwrap();
    let ids: String = ["plain", "pp_ok", "pp_bad", "pp_no", "nopub"]
        .iter()
        .map(|k| format!("  IdentityFile ~/.ssh/{k}\n"))
        .collect();
    std::fs::write(ssh.join("config"), format!("Host *\n{ids}")).unwrap();
    let etc = root.join("etc-ssh");
    std::fs::create_dir(&etc).unwrap();
    let run = root.join("run");
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(&run, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    // What `clio` makes of `XDG_RUNTIME_DIR=<root>/run`.
    let dir = run.join("clio/ssh");
    let state = w.data.join("host");
    let cfg = clio_toolhost::ssh::SshCfg {
        dir: dir.clone(),
        named: state.join("ssh-named"),
        log: state.join("ssh.log"),
        home: root.join("person"),
        own_keys: etc,
        serve: vec![
            CLIO.into(),
            "ssh".into(),
            "serve".into(),
            dir.clone().into(),
        ],
        jail,
        control: vec![dir, state],
        budget: std::time::Duration::from_secs(300),
        test_lab_loopback_ports: vec![],
        test_after_build: None,
        test_in_build: None,
    };
    let ready = clio_toolhost::ssh::refresh(&cfg, &[]).unwrap();
    Some(Agent {
        w,
        root,
        cfg,
        ready,
    })
}

impl Agent {
    /// `clio args` with the agent's runtime folder, `input` on its standard input.
    fn clio(&self, args: &[&str], input: &str) -> Output {
        use std::io::Write;
        let mut c = Command::new(CLIO)
            .args(args)
            .env_clear()
            .env("HOME", &self.w.home)
            .env("XDG_RUNTIME_DIR", self.root.join("run"))
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("CLIO_JAIL", "off")
            // This world's `~/.ssh` is its own: the debug `clio` may use the agent.
            .env("CLIO_TEST_SSH", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        c.wait_with_output().unwrap()
    }

    /// `clio doctor --json`'s checks.
    fn doctor(&self) -> Vec<Value> {
        let o = self.clio(&["doctor", "--json"], "");
        let v: Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{}", out(&o)));
        v["checks"].as_array().unwrap().clone()
    }

    fn key(&self, name: &str) -> PathBuf {
        self.root.join("person/.ssh").join(name)
    }

    fn state(&self, name: &str) -> clio_toolhost::ssh::KeyState {
        let st = clio_toolhost::ssh::status(&self.cfg);
        st.keys
            .iter()
            .find(|(k, ..)| *k == self.key(name))
            .unwrap_or_else(|| panic!("{name}: {:?}", st.keys))
            .1
    }

    /// The unlock box for `name`, as the tool host asks it: its id.
    fn ask(&self, name: &str) -> String {
        self.ask_for(name, self.ready.start_ms)
    }

    /// The unlock box for `name` asked for the agent's start `start`.
    fn ask_for(&self, name: &str, start: i64) -> String {
        clio_toolhost::pending::request_ssh_unlock(
            &self.w.data.join("host"),
            ("20261117-120000-abcd", "s"),
            &self.key(name),
            start,
        )
        .unwrap()
        .unwrap()
        .id
    }
}

/// The check whose message is `msg`.
fn check<'a>(checks: &'a [Value], msg: &str) -> Option<&'a Value> {
    checks.iter().find(|c| c["message"] == json!(msg))
}

// S-75: `clio doctor` says whether Clio's ssh agent runs, and each key's state.
#[test]
fn doctor_says_whether_the_agent_runs() {
    let Some(a) = agent() else { return };
    let checks = a.doctor();
    let running = check(&checks, "ssh agent: running, 4 key(s) for 1 host(s)")
        .unwrap_or_else(|| panic!("{checks:#?}"));
    assert_eq!(running["level"], json!("pass"));
    for (name, said) in [
        ("plain", "loaded"),
        ("pp_ok", "locked (asked at its first use)"),
    ] {
        assert!(
            check(&checks, &format!("ssh key {name}: {said}")).is_some(),
            "{name}: {checks:#?}"
        );
    }
    clio_toolhost::ssh::agent::stop(&a.cfg.dir);
    let checks = a.doctor();
    let off = check(&checks, "ssh agent: not running").unwrap_or_else(|| panic!("{checks:#?}"));
    assert_eq!(off["level"], json!("warn"));
    assert_eq!(
        off["hint"],
        json!(
            "It starts at the first ssh or git line of a host-mode chat; clio ssh reload starts it now."
        )
    );
    assert!(
        !checks
            .iter()
            .any(|c| c["message"].as_str().unwrap().starts_with("ssh key pp_ok"))
    );
}

// S-75: a key with no public half beside it is not used, and `clio doctor` says how to make one.
#[test]
fn doctor_names_a_key_without_its_public_half() {
    let Some(a) = agent() else { return };
    let k = a.key("nopub").display().to_string();
    let checks = a.doctor();
    let c = check(
        &checks,
        &format!("ssh key {k} has no {k}.pub beside it: Clio's agent does not use it"),
    )
    .unwrap_or_else(|| panic!("{checks:#?}"));
    assert_eq!(c["level"], json!("warn"));
    assert_eq!(c["hint"], json!(format!("ssh-keygen -y -f {k} > {k}.pub")));
}

// S-75: the person's answer in the unlock box goes to Clio's agent, never to the vault: the right
// passphrase loads the key, a wrong one leaves it locked (one try), a no leaves it locked and the
// item rejected. Each note to the model is the fixed one, and the passphrase is in no file.
#[test]
fn answering_an_unlock_loads_the_key_and_declining_leaves_it_locked() {
    use clio_toolhost::ssh::KeyState;
    let Some(a) = agent() else { return };
    // A box asked for another start of the agent loads nothing, even with the right passphrase,
    // and the note says the box is stale (not the reload a wrong passphrase needs).
    let old = a.ask_for("pp_ok", a.ready.start_ms - 1);
    let o = a.clio(&["approve", &old], &format!("{PASS}\n"));
    assert!(
        out(&o).contains(
            "the box for ssh key pp_ok was asked by a start of Clio's ssh agent that has ended, so the passphrase was not used\n"
        ),
        "{}",
        out(&o)
    );
    assert_eq!(a.state("pp_ok"), KeyState::Locked);
    let (ok, bad, no) = (a.ask("pp_ok"), a.ask("pp_bad"), a.ask("pp_no"));

    let o = a.clio(&["approve", &ok], &format!("{PASS}\n"));
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains("the person unlocked ssh key pp_ok\n"),
        "{}",
        out(&o)
    );
    assert_eq!(a.state("pp_ok"), KeyState::Loaded);

    let o = a.clio(&["approve", &bad], "not-the-passphrase\n");
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains(
            "the passphrase for ssh key pp_bad did not unlock it: it stays locked until clio ssh reload\n"
        ),
        "{}",
        out(&o)
    );
    assert_eq!(a.state("pp_bad"), KeyState::Locked);
    // One try: the box does not wait any more.
    let o = a.clio(&["approve", &bad], &format!("{PASS}\n"));
    assert!(!o.status.success(), "{}", out(&o));
    assert_eq!(a.state("pp_bad"), KeyState::Locked);

    let o = a.clio(&["reject", &no], "");
    assert!(o.status.success(), "{}", out(&o));
    assert!(
        out(&o).contains(
            "the person declined ssh key pp_no: it stays locked until the agent's next start\n"
        ),
        "{}",
        out(&o)
    );
    assert_eq!(a.state("pp_no"), KeyState::Locked);
    let st = a.w.data.join("host");
    let item = |id: &str| {
        clio_toolhost::pending::list(&st)
            .into_iter()
            .find(|p| p.id == id)
            .unwrap()
            .state
    };
    assert_eq!(item(&no), clio_toolhost::pending::State::Rejected);
    // An item named like the box but of another class is no box: `clio reject` rejects it as
    // any other item.
    let other = a.ask_for("pp_bad", a.ready.start_ms + 1);
    edit(&a.w, &other, |v| v["class"] = json!("send"));
    let o = a.clio(&["reject", &other], "");
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(item(&other), clio_toolhost::pending::State::Rejected);

    // Nothing went to the vault (none runs here: a store would have failed the approval), and
    // the passphrase is in no file.
    assert!(!a.w.data.join("vault.bin").exists());
    fn files(d: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let t = e.file_type().unwrap();
            if t.is_dir() {
                files(&e.path(), out);
            } else if t.is_file() {
                out.push(e.path());
            }
        }
    }
    let mut all = Vec::new();
    files(&a.root, &mut all);
    for f in all {
        let b = std::fs::read(&f).unwrap();
        assert!(
            !b.windows(PASS.len()).any(|w| w == PASS.as_bytes()),
            "{} holds the passphrase",
            f.display()
        );
    }
}

// S-75: `clio vault stop` also stops Clio's ssh agent, whether the vault runs or not.
#[test]
fn vault_stop_stops_the_ssh_agent() {
    let Some(a) = agent() else { return };
    assert!(clio_toolhost::ssh::agent::running(&a.cfg.dir).is_some());
    let o = a.clio(&["vault", "stop"], "");
    assert!(o.status.success(), "{}", out(&o));
    assert_eq!(clio_toolhost::ssh::agent::running(&a.cfg.dir), None);
    assert!(!a.ready.socket.exists());
}

// S-78: the commands Clio starts by herself in a scope (`start_detached`) are read by the
// binary's own parser: an option of theirs it does not pass on fails them with no trace.
#[test]
fn the_commands_clio_starts_in_a_scope_parse() {
    let w = world();
    for by in ["person", "clio"] {
        let o = w.clio(&["services", "run-now", "nothing-here", "--by", by]);
        assert!(!out(&o).contains("unknown option"), "{}", out(&o));
    }
    let o = w.clio(&["services", "run-now", "nothing-here", "--by", "someone"]);
    assert!(out(&o).contains("run-now <name>"), "{}", out(&o));
}

// S-52: a service never runs twice at once, and every run that starts is recorded. While a run of
// «watch» holds its lock, `run-now` starts nothing and records nothing; with the lock free the run
// starts, and here (its files are not what was approved) it ends as a recorded `paused` run.
#[test]
fn a_second_run_of_a_service_starts_nothing_and_every_run_is_recorded() {
    use rustix::fs::{FlockOperation, flock};
    let w = world();
    let (root, runtime) = (w.data.join("services"), w.home.join("run"));
    std::fs::create_dir_all(root.join("records")).unwrap();
    std::fs::create_dir_all(root.join("locks")).unwrap();
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::set_permissions(
        &runtime,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    std::fs::write(
        root.join("records/watch.json"),
        json!({"name": "watch", "description": "d", "enabled": true, "off": null, "current": 1,
               "versions": [{"n": 1, "sha256": "00", "at_ms": 0, "by": "person", "verdict": "x"}],
               "failures": 0, "reports": []})
        .to_string(),
    )
    .unwrap();
    let run_now = || {
        Command::new(CLIO)
            .args(["services", "run-now", "watch"])
            .env_clear()
            .env("HOME", &w.home)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("CLIO_JAIL", "off")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let recorded = root.join("runs/watch.json");
    let held = std::fs::File::create(root.join("locks/watch.lock")).unwrap();
    flock(&held, FlockOperation::NonBlockingLockExclusive).unwrap();
    let o = run_now();
    if out(&o).contains("bwrap") {
        eprintln!("SKIPPED: a service runner needs bwrap, which is not here");
        return;
    }
    assert!(
        out(&o).contains("a run of it is still going"),
        "{}",
        out(&o)
    );
    assert!(!recorded.exists(), "a skipped run records nothing");
    drop(held);
    let o = run_now();
    assert!(out(&o).contains("watch: paused"), "{}", out(&o));
    let runs: Vec<Value> = serde_json::from_str(&read(&recorded)).unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["outcome"], "paused");
}

// S-52: one agent service at a time on the machine. While another agent service holds the agent
// lock, a run of «research» (its files as approved, its own lock free) starts nothing and records
// nothing.
#[test]
fn an_agent_service_waits_while_another_runs() {
    use clio_toolhost::services::{self, AGENT_DEFAULT_LIMITS, AgentPart, DEFAULT_LIMITS};
    use rustix::fs::{FlockOperation, flock};
    let w = world();
    let (root, runtime) = (w.data.join("services"), w.home.join("run"));
    let m = services::Manifest {
        name: "research".into(),
        description: "Researches the day's news.".into(),
        schedule: services::Schedule {
            every: "1d".into(),
            at: Some("10:00".into()),
        },
        command: String::new(),
        verify: String::new(),
        network: vec![],
        secrets: vec![],
        writes: vec![],
        reads: vec![],
        limits: DEFAULT_LIMITS,
        agent: Some(AgentPart {
            instruction: "Search the web for the day's news.".into(),
            web: vec![],
            limits: AGENT_DEFAULT_LIMITS,
            model: None,
        }),
    };
    let md = services::compose(&m);
    let version = root.join("versions/research/1");
    for dir in [root.join("records"), root.join("locks"), version.clone()] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(version.join(services::MANIFEST), &md).unwrap();
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::set_permissions(
        &runtime,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    std::fs::write(
        root.join("records/research.json"),
        json!({"name": "research", "description": "d", "enabled": true, "off": null,
               "current": 1, "versions": [{"n": 1, "sha256": clio_toolhost::skills::digest(&md, &[]),
               "at_ms": 0, "by": "person", "verdict": "x"}], "failures": 0, "reports": []})
        .to_string(),
    )
    .unwrap();
    let held = std::fs::File::create(root.join("locks/agent.lock")).unwrap();
    flock(&held, FlockOperation::NonBlockingLockExclusive).unwrap();
    let o = Command::new(CLIO)
        .args(["services", "run-now", "research"])
        .env_clear()
        .env("HOME", &w.home)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("CLIO_JAIL", "off")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    if out(&o).contains("bwrap") {
        eprintln!("SKIPPED: a service runner needs bwrap, which is not here");
        return;
    }
    assert!(
        out(&o).contains("research: a run of it is still going"),
        "{}",
        out(&o)
    );
    assert!(
        !root.join("runs/research.json").exists(),
        "nothing recorded"
    );
}
