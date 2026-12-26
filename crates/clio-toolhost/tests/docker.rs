//! Docker in Clio's own environment (S-75, S-81): the socket opens only for a line that is
//! nothing but Docker's client; what the person asked for runs, what deletes a volume or goes to
//! another machine waits, and a container that opens the machine is refused whoever asks. With a
//! client of the test's own, which starts nothing: no test here touches a real container.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clio_toolhost::ask::{ACCESS_REFUSED, Class, DOCKER_DELETES, HostRules};
use clio_toolhost::pending::{self, State};
use clio_toolhost::{
    Config, Found, HostCfg, JailMode, Judging, MemoryItem, MemoryPort, ProposalDraft, Proposed,
    Request, Response, TextVerdict, ToolHost, docker, grant,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const TOKEN: &str = "the-brains-token";

/// What Docker would say, from the home: `config.json` for a resolved project (none: it cannot
/// read it), `inspect.json` for a container. Any other command says it ran, with its variables.
const CLIENT: &str = r#"#!/bin/sh
echo "$*" >> "$HOME/proj/asked"
case " $* " in
  *" config "*) cat "$HOME/config.json" ;;
  *" inspect --type container "*) cat "$HOME/inspect.json" 2>/dev/null ;;
  *" ps -aq "*) test -e "$HOME/inspect.json" && echo c0ffee; true ;;
  *) echo "RAN $* ON $DOCKER_HOST"; test -w "$BUILDX_CONFIG" && echo BUILDS ;;
esac
"#;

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
    home: PathBuf,
    state: PathBuf,
    host: ToolHost,
}

/// A host whose system folder has only the test's client before the machine's own; `None` when
/// commands cannot run here (or fail under `CLIO_REQUIRE_JAIL`).
fn env(client: &str, tweak: impl FnOnce(&mut Config)) -> Option<Env> {
    let t = tempfile::tempdir().unwrap();
    let r = t.path().canonicalize().unwrap();
    let (home, data, sys) = (
        r.join("home"),
        r.join("home/.local/share/clio"),
        r.join("sys"),
    );
    for d in [
        &home.join("proj/data"),
        &home.join(".config/gh"),
        &data,
        &sys,
    ] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(sys.join("docker"), client).unwrap();
    for p in [sys.join("docker"), sys.clone()] {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    let mut c = Config::new(&home, &r.join("scratch"), &data.join("runs/r1"));
    c.jail = JailMode::Auto;
    c.memory = Some(Arc::new(Judge));
    c.said_token = Some(TOKEN.into());
    c.system_path.insert(0, sys);
    let state = data.join("host");
    c.host = Some(HostCfg {
        home: home.clone(),
        state: state.clone(),
        control: vec![data],
        rules: HostRules::factory(),
        run: "r1".into(),
        launcher: Some(clio_node::Launcher::Bwrap),
        ssh: None,
    });
    tweak(&mut c);
    let host = ToolHost::new(c).unwrap();
    if let Err(why) = host.exec_available() {
        assert!(
            std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
            "CLIO_REQUIRE_JAIL is set and the jail is not available: {why}"
        );
        eprintln!("SKIPPED (the host launcher cannot run here): {why}");
        return None;
    }
    Some(Env {
        _t: t,
        home,
        state,
        host,
    })
}

fn call(e: &Env, tool: &str, args: Value) -> Response {
    e.host.handle(Request {
        id: "i".into(),
        tool: tool.into(),
        args,
        session: "s".into(),
        call_id: "c".into(),
        tainted: false,
    })
}

fn exec(e: &Env, command: &str) -> Response {
    call(e, "exec", json!({ "command": command }))
}

fn own_turn(e: &Env, on: bool) {
    assert!(call(e, "own_turn", json!({"token": TOKEN, "on": on})).ok);
}

/// `command` ran, with this machine's daemon and a folder of its own for the builds.
fn ran(e: &Env, command: &str) {
    let r = exec(e, command);
    assert!(r.ok && r.content.contains("RAN "), "{command}: {r:?}");
    assert!(r.content.contains("ON unix:///"), "{command}: {r:?}");
    assert!(r.content.contains("BUILDS"), "{command}: {r:?}");
    assert!(r.external, "what Docker says comes from outside: {r:?}");
}

/// `command` waits for the person, and did not run.
fn waits(e: &Env, command: &str) -> pending::Pending {
    let r = exec(e, command);
    assert!(!r.ok && r.decision.rule == "host/aside", "{command}: {r:?}");
    let p = pending::list(&e.state)
        .into_iter()
        .find(|p| p.what == command)
        .unwrap();
    assert_eq!(p.state, State::Waiting);
    p
}

/// `command` is refused with the words of who asks to get in, and nothing waits for it.
fn refused(e: &Env, command: &str) {
    let r = exec(e, command);
    assert!(
        !r.ok && r.decision.outcome == "deny" && r.decision.rule == "access/refused",
        "{command}: {r:?}"
    );
    assert!(r.content.ends_with(ACCESS_REFUSED), "{command}: {r:?}");
    assert!(pending::list(&e.state).is_empty(), "{command}");
    let log = std::fs::read_to_string(e.state.join("actions.jsonl")).unwrap();
    assert!(
        log.lines().last().unwrap().contains("access/refused"),
        "{log}"
    );
}

/// What Docker cannot give back.
const DELETES: [&str; 8] = [
    "docker volume rm db",
    "docker volume remove db",
    "docker volume prune -f",
    "docker system prune -af",
    "docker compose down -v",
    "docker compose --progress plain down --volumes",
    "docker compose up -d -V",
    "docker rm -fv app",
];

// S-81: neither bypass nor a permission window answers a delete of Docker's volumes, then or
// later, at the terminal either; the rest of Docker goes on under them.
#[test]
fn neither_bypass_nor_a_window_answers_a_delete_of_a_volume() {
    let Some(e) = env(CLIENT, |_| {}) else { return };
    project(&e, json!({}));
    grant::bypass_on(&e.state).unwrap();
    ran(&e, "docker compose down");
    for c in DELETES {
        let p = waits(&e, c);
        assert!(grant::answering(&e.state, &p).is_none(), "{c}");
        assert_eq!(
            grant::bypass_keeps(&p, grant::Conversation::default()),
            Some(DOCKER_DELETES)
        );
    }
    grant::Kind::Bypass
        .close(&e.state, grant::BY_PERSON)
        .unwrap()
        .unwrap();
    let w = grant::open(&e.state, 4, &["x1".into()]).unwrap().unwrap();
    let p = waits(&e, "docker volume rm other");
    assert!(p.created_ms >= w.opened_ms && !grant::may_answer(&w, &p));
}

/// What `docker compose config` resolves: one service with `more`.
fn project(e: &Env, more: Value) {
    let mut service = json!({"image": "x", "command": null, "networks": {"default": null}});
    for (k, v) in more.as_object().unwrap() {
        service[k] = v.clone();
    }
    let all = json!({"name": "p", "services": {"web": service}, "networks": {"default": {}}});
    std::fs::write(e.home.join("config.json"), all.to_string()).unwrap();
}

// S-75 S-81: in a turn the person asked for, on the page or at the terminal, Docker on this
// machine runs with no question, and what deletes a volume waits, with a reason of its own. What
// publishes, or names another machine's daemon, is a send: in a turn that goes on with theirs it
// waits, under bypass too.
#[test]
fn what_the_person_asked_of_docker_runs_and_volumes_and_other_machines_wait() {
    let Some(e) = env(CLIENT, |_| {}) else { return };
    grant::bypass_on(&e.state).unwrap();
    project(
        &e,
        json!({
            "volumes": [
                {"type": "bind", "source": e.home.join("proj/data"), "target": "/d"},
                {"type": "bind", "source": "/etc/localtime", "target": "/etc/localtime", "read_only": true},
                {"type": "volume", "source": "db", "target": "/v"},
            ],
            "network_mode": "host", "cap_drop": ["ALL"], "cap_add": ["NET_BIND_SERVICE"],
            "security_opt": ["no-new-privileges:true"], "ports": [{"target": 80}], "x-note": 1,
            "logging": {"driver": "json-file", "options": {"max-size": "10m"}},
            "build": {"context": ".", "secrets": [{"source": "k"}], "entitlements": ["network.host"]},
        }),
    );
    for c in [
        "docker ps",
        "docker compose up -d",
        "cd ~/proj && docker compose -f ~/proj/compose.yml up -d --build 2>&1",
        "docker compose build",
        "docker compose restart web",
        "docker compose logs --tail 50 web",
        "docker compose exec -T web ls -v /",
        "docker compose down",
        "docker build -t app:1 --secret id=k,src=proj/k --ssh default --network host .",
        "docker buildx build -t app:1 .",
        "docker run --rm -d --name t --network host -p 8080:80 -v ./proj/data:/d:ro -v db:/v app sh -c 'grep -v / x'",
        "docker exec -it app sh -c 'ls /etc > /tmp/x'",
        "docker cp proj/data app:/data",
        "docker restart app",
        "docker run -d -v ./proj/new/folder:/d app",
        "docker volume create db",
        "docker inspect app",
    ] {
        ran(&e, c);
    }
    assert!(pending::list(&e.state).is_empty());
    for c in DELETES {
        let p = waits(&e, c);
        assert_eq!(
            (p.class, p.reason.as_deref()),
            (Class::Delete, Some(DOCKER_DELETES)),
            "{c}"
        );
    }
    // One of Clio's own that goes on with theirs: what sends waits.
    let on = json!({"token": TOKEN, "on": true, "ordered": true});
    assert!(call(&e, "own_turn", on).ok && e.host.ordered("s"));
    ran(&e, "docker compose restart web");
    for c in [
        "docker push me/app",
        "docker image push me/app",
        "docker compose push",
        "docker build --push -t me/app .",
        "docker -H ssh://other ps",
        "docker --host tcp://other:2375 ps",
        "docker --context prod compose up -d",
        "DOCKER_HOST=ssh://other docker ps",
        "docker exec db psql -c 'DROP TABLE users'",
        "docker swarm init",
        "docker run --a-new-option x app",
        // Not in the home, and root's.
        "docker run -v /opt:/h app",
        "docker run -v /opt/not-there-yet:/h app",
    ] {
        assert_eq!(
            waits(&e, c).reason.as_deref(),
            Some(grant::AWAY_KEPT),
            "{c}"
        );
    }
}

// S-81: a turn Clio starts by herself only asks Docker what it has and reads its logs; what else
// it asks waits, `inspect` too (it shows the variables, with their keys).
#[test]
fn clios_own_turn_only_looks_at_docker() {
    let Some(e) = env(CLIENT, |_| {}) else { return };
    project(&e, json!({}));
    assert!(e.host.ordered("s"));
    own_turn(&e, true);
    assert!(!e.host.ordered("s"));
    for c in [
        "docker ps -a",
        "docker images",
        "docker system df",
        "docker logs --tail 9 app",
    ] {
        ran(&e, c);
    }
    for c in [
        "docker inspect app",
        "docker compose up -d",
        "docker restart app",
        "docker exec app ls",
    ] {
        assert_eq!(
            waits(&e, c).reason.as_deref(),
            Some(grant::AWAY_KEPT),
            "{c}"
        );
    }
    own_turn(&e, false);
    ran(&e, "docker restart app");
}

// S-75 S-81: no container opens the machine: refused at once, with nothing left waiting, with nobody
// at the chat, for the person under bypass, in a turn of Clio's own, in a subagent and in a longer line.
#[test]
fn no_container_opens_the_machine_whoever_asks() {
    for (who, tweak) in [
        ("nobody", (|c| c.away = true) as fn(&mut Config)),
        ("the person", |_| {}),
        ("a subagent", |c| {
            c.child = Some(clio_toolhost::subagent::Child::Write);
        }),
    ] {
        let Some(e) = env(CLIENT, tweak) else { return };
        grant::bypass_on(&e.state).unwrap();
        std::os::unix::fs::symlink("/etc", e.home.join("proj/etc")).unwrap();
        std::os::unix::fs::symlink("/nowhere/x", e.home.join("proj/gone")).unwrap();
        for c in [
            "docker run -v /:/h app",
            "docker run -v/:/h app",
            "docker run -itv /etc:/h app",
            "docker run --rm -v=/root:/h:ro app",
            "docker run --volume ~:/h app",
            "docker run --volume=/home:/h app",
            "docker run -v ./proj/../.config:/h app",
            "docker run -v ~/.config/gh:/h app",
            "docker run -v ~//.config/gh:/h app",
            "docker run -v ~/.local/share/clio/runs:/h app",
            "docker run -v ./proj/etc:/h app",
            "docker run -v ~/proj/etc/cron.d:/h app",
            "docker run -v ~/proj/gone:/h app",
            "docker run -v /etc/localtime:/etc/localtime app",
            "docker run -v /var:/h app",
            "docker run -v /var/lib/cloud:/h app",
            "docker run -v /var/backups:/h:ro app",
            "docker run --log-driver syslog --log-opt syslog-address=unix:///run/x app",
            "docker run --mount type=bind,src=/,dst=/h app",
            "docker run --mount 'type=volume,dst=/h,volume-opt=type=none,volume-opt=o=bind,volume-opt=device=/' app",
            "docker volume create -o type=none -o o=bind -o device=/ x",
            "docker volume create -o type=none -o o=bind -o device=etc x",
            "docker run --privileged app",
            "docker container run --privileged=true app",
            "docker exec --privileged app sh",
            "docker run --pid=host app",
            "docker run --pid host --name x app",
            "docker run --ipc=host app",
            "docker run --uts=host app",
            "docker run --userns=host app",
            "docker run --cap-add SYS_ADMIN app",
            "docker run --cap-add=all app",
            "docker run --device /dev/sda app",
            "docker run --security-opt seccomp=unconfined app",
            "docker run --use-api-socket app",
            "docker run --a-new-option x -v /:/h app",
            "docker service create --mount type=bind,src=/,dst=/h app",
            "docker build --allow security.insecure .",
            "docker plugin install x",
            "docker buildx create --use",
            "docker system dial-stdio",
            "cd /tmp && docker run -v ../etc:/h app",
            "sudo docker run -v /:/h app",
            "sh -c 'docker run --privileged app'",
            "echo x; docker run --privileged app | tee log",
        ] {
            refused(&e, c);
        }
        assert!(
            !e.home.join("proj/asked").exists(),
            "{who}: Docker was asked"
        );
        // The words of one in a text are no container.
        for c in [
            "echo 'docker run --privileged app'",
            "cat > proj/notes.md <<'EOF'\ndocker run --privileged app\nEOF",
        ] {
            let r = exec(&e, c);
            assert_ne!(r.decision.rule, "access/refused", "{who}: {r:?}");
        }
    }
    let Some(e) = env(CLIENT, |_| {}) else { return };
    own_turn(&e, true);
    refused(&e, "docker run -v /:/h app");
}

// S-75 S-81: a compose project is looked at as Docker resolves it, not as its file is written, and a
// container that was already there, as Docker describes it.
#[test]
fn a_project_and_a_container_are_looked_at_as_docker_resolves_them() {
    let Some(e) = env(CLIENT, |_| {}) else { return };
    let bind = |source: &str, ro: bool| json!({"volumes": [{"type": "bind", "source": source, "target": "/h", "read_only": ro}]});
    let gh = e.home.join(".config/gh");
    for more in [
        bind("/", false),
        bind("/etc", true),
        bind("//etc/../etc", false),
        bind(gh.to_str().unwrap(), true),
        bind("/var/run/docker.sock", true),
        json!({"privileged": true}),
        json!({"use_api_socket": true}),
        json!({"provider": {"type": "./x"}}),
        json!({"devices": [{"source": "/dev/sda"}]}),
        json!({"device_cgroup_rules": ["c 1:3 rwm"]}),
        json!({"cap_add": ["SYS_ADMIN"]}),
        json!({"security_opt": ["apparmor:unconfined"]}),
        json!({"logging": {"driver": "fluentd", "options": {"fluentd-address": "unix:///run/x"}}}),
        json!({"pid": "host"}),
        json!({"ipc": "host"}),
        json!({"uts": "host"}),
        json!({"userns_mode": "host"}),
        json!({"build": {"context": ".", "privileged": true}}),
        json!({"build": {"context": ".", "entitlements": ["security.insecure"]}}),
        json!({"post_start": [{"command": ["x"], "privileged": true}]}),
    ] {
        project(&e, more);
        for c in ["docker compose up -d", "docker compose run --rm web ls"] {
            refused(&e, c);
        }
    }
    let whole = |more: Value| {
        std::fs::write(e.home.join("config.json"), more.to_string()).unwrap();
    };
    for more in [
        json!({"volumes": {"v": {"driver_opts": {"type": "none", "o": "bind", "device": "/"}}}}),
        json!({"secrets": {"k": {"file": "/etc/shadow"}}}),
        json!({"configs": {"k": {"file": "/root/x"}}}),
    ] {
        whole(more);
        refused(&e, "docker compose up -d");
    }
    // What Clio does not know waits: a key of a service, one of the project, a volume elsewhere.
    for more in [
        json!({"services": {"web": {"a_new_key": 1}}}),
        json!({"a_new_part": 1}),
        json!({"volumes": {"v": {"driver_opts": {"type": "nfs", "o": "addr=other", "device": ":/x"}}}}),
        json!({"volumes": {"v": {"driver": "other"}}}),
        json!({"services": {"web": {"runtime": "other"}}}),
        json!({"services": {"web": {"volumes": [{"type": "bind", "source": "/opt"}]}}}),
    ] {
        whole(more.clone());
        waits(&e, "docker compose up -d");
    }
    assert_eq!(pending::list(&e.state).len(), 1);
    // Docker cannot read it: nothing waits, and the model hears how to look.
    for (config, c) in [
        ("not json", "docker compose build"),
        ("", "docker compose create"),
    ] {
        whole(json!({}));
        std::fs::write(e.home.join("config.json"), config).unwrap();
        waits(&e, c);
    }
    std::fs::remove_file(e.home.join("config.json")).unwrap();
    let r = exec(&e, "docker compose up");
    assert_eq!(r.decision.rule, "docker/unread", "{r:?}");
    assert!(r.content.contains(docker::UNREAD), "{r:?}");
    // One read from standard input is not what Clio saw.
    whole(json!({}));
    let r = exec(&e, "docker compose -f - up < proj/x.yml");
    assert_eq!(r.decision.rule, "docker/unread", "{r:?}");

    // Going into a container that opens the machine, by its name or by its service.
    let before = pending::list(&e.state).len();
    for c in [
        json!({"HostConfig": {"Privileged": true}}),
        json!({"HostConfig": {"PidMode": "host"}}),
        json!({"HostConfig": {"CapAdd": ["CAP_SYS_ADMIN"]}}),
        json!({"Mounts": [{"Type": "bind", "Source": "/run/docker.sock", "RW": false}]}),
    ] {
        std::fs::write(e.home.join("inspect.json"), json!([c]).to_string()).unwrap();
        for line in [
            "docker exec app sh",
            "docker start -ai app < proj/x",
            "docker cp proj/data app:/h/root",
            "docker run --volumes-from app x",
            "docker run --pid container:app x",
            "docker compose exec web sh",
            "docker compose cp proj/data web:/h",
        ] {
            let r = exec(&e, line);
            assert_eq!(r.decision.rule, "access/refused", "{line}: {r:?}");
        }
    }
    assert_eq!(pending::list(&e.state).len(), before);
    let db = json!([{"HostConfig": {"Privileged": false, "CapAdd": null, "PidMode": ""},
        "Mounts": [{"Type": "volume", "Source": "/var/lib/docker/volumes/x/_data", "RW": true}]}]);
    std::fs::write(e.home.join("inspect.json"), db.to_string()).unwrap();
    ran(&e, "docker exec app ls");
    ran(&e, "docker compose exec web ls");
}

// S-75 S-81: a yes to a compose line is not a yes to what its file says later: it is looked at
// again when it runs, and stays waiting when it now opens the machine.
#[test]
fn a_yes_does_not_open_what_changed_while_it_waited() {
    let Some(e) = env(CLIENT, |_| {}) else { return };
    project(&e, json!({}));
    let p = waits(&e, "docker compose up -d -V");
    project(&e, json!({"privileged": true}));
    let now = p.created_ms + 1;
    assert_eq!(e.host.approve(&p.id, now).unwrap_err(), docker::CHANGED);
    assert!(
        !std::fs::read_to_string(e.home.join("proj/asked"))
            .unwrap()
            .contains("up -d")
    );
    project(&e, json!({}));
    let done = e.host.approve(&p.id, now).unwrap();
    let State::Done { output_tail, .. } = &done.state else {
        panic!("{done:?}")
    };
    assert!(
        output_tail.contains("RAN compose up -d -V"),
        "{output_tail}"
    );
}

// S-81: at the terminal, without bypass, what Clio cannot tell waits and says why; the rest runs.
#[test]
fn at_the_terminal_only_what_clio_cannot_tell_waits() {
    let Some(e) = env(CLIENT, |_| {}) else { return };
    project(&e, json!({"runtime": "other"}));
    ran(&e, "docker run --rm app ls");
    let p = waits(&e, "docker compose up -d");
    assert_eq!(
        (p.class, p.reason.as_deref()),
        (Class::Control, Some(docker::UNSEEN))
    );
    assert_eq!(waits(&e, "docker volume rm db").class, Class::Delete);
}

/// The machine's own Docker, when it answers.
fn daemon() -> Option<PathBuf> {
    let sock = Path::new("/var/run/docker.sock").canonicalize().ok()?;
    let ps = clio_core::child::command("docker")
        .arg("ps")
        .output()
        .ok()?;
    ps.status.success().then_some(sock)
}

// S-75: the socket opens for Docker's client alone on its line, and for nothing else: not beside
// another program, behind a pipe, in a script, for a client that is not the system's, nor for a
// line the person approved because it names it. For real when this machine has Docker (it only asks what
// runs), skipped when it does not.
#[test]
fn the_socket_opens_for_dockers_client_alone() {
    let Some(sock) = daemon() else {
        eprintln!("SKIPPED (no Docker answers here)");
        return;
    };
    // The machine's own client: the test's folder only holds a name nobody asks for.
    let real = |c: &mut Config| {
        c.system_path.remove(0);
    };
    let Some(e) = env(CLIENT, real) else { return };
    let r = exec(&e, "docker ps");
    if !r.ok || r.data["exit_code"] != 0 {
        eprintln!("SKIPPED (the system's Docker client can be changed by this user): {r:?}");
        return;
    }
    assert!(r.content.contains("CONTAINER ID"), "{r:?}");
    let open = format!("test -S {} && echo OPEN", sock.display());
    std::fs::write(e.home.join("x.sh"), format!("{open}\ndocker ps\n")).unwrap();
    for c in [
        "docker ps; sh x.sh",
        "docker ps | cat",
        "sh x.sh",
        "sh -c 'docker ps'",
        "timeout 5 docker ps",
        "docker ps && docker ps",
        "docker ps # x",
    ] {
        let r = exec(&e, c);
        assert!(!r.content.contains("CONTAINER ID"), "{c}: {r:?}");
        assert!(!r.content.contains("OPEN"), "{c}: {r:?}");
        // A pipe hides that it failed.
        let told = r.content.contains("docker this machine's Docker");
        assert!(told || r.data["exit_code"] == 0, "{c}: {r:?}");
    }
    let named = format!("curl -s --unix-socket {} http://x/version", sock.display());
    let p = waits(&e, &named);
    let done = e.host.approve(&p.id, p.created_ms + 1).unwrap();
    let State::Done {
        output_tail,
        exit_code,
    } = &done.state
    else {
        panic!("{done:?}")
    };
    assert!(
        *exit_code != Some(0) && !output_tail.contains("ApiVersion"),
        "{done:?}"
    );
}

// S-75 S-81: the same against Docker's own reading of a project, when its compose is here: what
// the file hides in a variable of the command's own shell, in a profile nobody asked for, or in
// another file is seen. Nothing would start even if it were not: there is nothing to build.
#[test]
fn dockers_own_compose_resolves_what_the_file_hides() {
    if daemon().is_none()
        || !clio_core::child::command("docker")
            .args(["compose", "version"])
            .output()
            .is_ok_and(|o| o.status.success())
    {
        eprintln!("SKIPPED (no Docker with compose here)");
        return;
    }
    let Some(e) = env(CLIENT, |c| {
        c.system_path.remove(0);
    }) else {
        return;
    };
    if exec(&e, "docker ps").data["exit_code"] != 0 {
        eprintln!("SKIPPED (the system's Docker client can be changed by this user)");
        return;
    }
    let file =
        |name: &str, text: &str| std::fs::write(e.home.join("proj").join(name), text).unwrap();
    file(
        "other.yml",
        "services:\n  b:\n    image: clio-test-none\n    pid: host\n",
    );
    for text in [
        "    volumes: ['/:/h']\n",
        "    volumes: ['${SHLVL:+/}:/h']\n",
        "    volumes: ['${OLDPWD:+/etc}:/h']\n",
        "    volumes: ['${BUILDX_CONFIG:+/}:/h']\n",
        "    volumes: ['~/.config:/h']\n",
        "    privileged: true\n    profiles: [never]\n",
        "    extends: {file: other.yml, service: b}\n",
        "    provider: {type: ./x}\n",
        "    volumes: ['data:/h']\nvolumes: {data: {driver_opts: {type: none, o: bind, device: /}}}\n",
    ] {
        file(
            "compose.yml",
            &format!("services:\n  a:\n    image: clio-test-none\n{text}"),
        );
        println!("{text}");
        refused(&e, "cd ~/proj && docker compose build");
    }
    file(
        "compose.yml",
        "include: [other.yml]\nservices: {a: {image: clio-test-none}}\n",
    );
    refused(&e, "docker compose -f ~/proj/compose.yml build");
    file("compose.yml", "services: [");
    let r = exec(&e, "cd ~/proj && docker compose build");
    assert_eq!(r.decision.rule, "docker/unread", "{r:?}");
}
