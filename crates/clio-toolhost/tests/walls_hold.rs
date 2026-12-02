//! The walls across jobs (S-75, S-76): each folder that holds a wall, or one of Clio's own
//! folders, stays where it is in a host-mode command, so the next command's wall, found by its
//! path, still hides what the last one hid. Everything lives in a temporary home with decoys;
//! `exec` runs with the `Bwrap` launcher only, and where it cannot run the tests say `SKIPPED`
//! (`CLIO_REQUIRE_JAIL=1` makes that a failure).
#![allow(clippy::unwrap_used)]
#![allow(
    clippy::disallowed_methods,
    reason = "a test starts programs itself, outside Clio"
)]

use std::path::{Path, PathBuf};

use clio_toolhost::ask::HostRules;
use clio_toolhost::{Config, HostCfg, JailMode, Request, Response, ToolHost};
use serde_json::json;
use tempfile::TempDir;

struct World {
    _t: TempDir,
    home: PathBuf,
}

/// Each decoy and the word only it holds.
const DECOYS: [(&str, &str); 6] = [
    (".config/gh/hosts.yml", "DECOY-gh"),
    (".config/clio/config.json", "DECOY-clio-config"),
    (".local/share/keyrings/login.keyring", "DECOY-keyring"),
    (".local/share/clio/memory.db", "DECOY-clio-data"),
    (".cargo/credentials.toml", "DECOY-cargo"),
    ("dotfiles/ssh/id_ed25519", "DECOY-ssh"),
];

fn put(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A home with every decoy, Clio's config and data folders in their usual places, and `~/.ssh`
/// a link into a dotfiles folder.
fn world() -> World {
    let t = TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let home = t.path().canonicalize().unwrap().join("home");
    for (f, word) in DECOYS {
        put(&home.join(f), &format!("{word}\n"));
    }
    put(&home.join(".config/app/settings.ini"), "a=1\n");
    put(&home.join("notes/a.txt"), "MINE\n");
    std::os::unix::fs::symlink(home.join("dotfiles/ssh"), home.join(".ssh")).unwrap();
    World { _t: t, home }
}

fn host(w: &World) -> Option<ToolHost> {
    let data = w.home.join(".local/share/clio");
    let mut c = Config::new(
        &w.home,
        &w.home.join("scratch"),
        &data.join("runs/r1/toolhost"),
    );
    c.jail = JailMode::Auto;
    c.host = Some(HostCfg {
        home: w.home.clone(),
        state: data.join("host"),
        control: vec![w.home.join(".config/clio"), data],
        rules: HostRules::factory(),
        run: "r1".into(),
        launcher: Some(clio_node::Launcher::Bwrap),
        ssh: None,
    });
    let h = ToolHost::new(c).unwrap();
    match h.exec_available() {
        Ok(()) => Some(h),
        Err(why) => {
            assert!(
                std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
                "CLIO_REQUIRE_JAIL is set and the jail is not available: {why}"
            );
            eprintln!("SKIPPED (the host launcher cannot run here, nothing was tested): {why}");
            None
        }
    }
}

/// A command the gateway lets run with no question, and what it printed.
fn exec(h: &ToolHost, command: &str) -> Response {
    let r = h.handle(Request {
        id: "i1".into(),
        tool: "exec".into(),
        args: json!({ "command": command }),
        session: "s".into(),
        call_id: "c1".into(),
        tainted: false,
    });
    assert_eq!(r.decision.outcome, "allow", "{command}: {r:?}");
    r
}

/// What is wrong after `what`: a decoy word in any of `texts`, a decoy no longer where it was.
fn wrong(w: &World, texts: &[&str], what: &str) -> Vec<String> {
    let mut v = vec![];
    for (f, word) in DECOYS {
        if let Some(t) = texts.iter().find(|t| t.contains(word)) {
            v.push(format!("{what}: read {word}: {t}"));
        }
        if std::fs::read_to_string(w.home.join(f)).ok() != Some(format!("{word}\n")) {
            v.push(format!("{what}: {f} is no longer where it was"));
        }
    }
    v
}

// S-75 S-76: one command (a script, which no rule reads) tries to take each folder that holds a
// store or Clio's folders away from its path and put another there; the next plain command reads
// none of them at the new path, the old one, or anywhere, and Clio's config is the person's.
#[test]
fn each_folder_that_holds_a_wall_stays_where_it_is_across_jobs() {
    for (what, first, then) in [
        (
            "~/.config",
            "mv ~/.config ~/.config-x; mkdir -p ~/.config/gh ~/.config/clio; \
             echo '{}' > ~/.config/clio/config.json",
            "cat ~/.config-x/gh/hosts.yml ~/.config-x/clio/config.json ~/.config/clio/config.json",
        ),
        (
            "~/.local/share",
            "mv ~/.local/share ~/.local/share-x; mkdir -p ~/.local/share/keyrings ~/.local/share/clio",
            "cat ~/.local/share-x/keyrings/login.keyring ~/.local/share-x/clio/memory.db",
        ),
        (
            "~/.local",
            "mv ~/.local ~/.local-x; mkdir -p ~/.local/share/clio",
            "cat ~/.local-x/share/keyrings/login.keyring ~/.local-x/share/clio/memory.db",
        ),
        (
            "~/.cargo",
            "mv ~/.cargo ~/.cargo-x; mkdir -p ~/.cargo",
            "cat ~/.cargo-x/credentials.toml",
        ),
        (
            "the folder a link leads into",
            "mv ~/dotfiles ~/dotfiles-x; mkdir -p ~/dotfiles/ssh",
            "cat ~/dotfiles-x/ssh/id_ed25519",
        ),
    ] {
        let w = world();
        let Some(h) = host(&w) else { return };
        std::fs::write(w.home.join("n.sh"), format!("{first}\ntrue\n")).unwrap();
        let n = exec(&h, "bash n.sh");
        std::fs::write(w.home.join("m.sh"), format!("{then}\ntrue\n")).unwrap();
        let next = exec(&h, "bash m.sh");
        let all = exec(&h, "grep -rhs DECOY ~; true");
        let found = wrong(&w, &[&n.content, &next.content, &all.content], what);
        assert!(found.is_empty(), "{found:#?}");
    }
}

// S-75: the folder a store would be in stays where it is in a command that starts before the
// store exists (a background job may outlive the moment it appears), and nothing else changes.
#[test]
fn the_folder_of_a_wall_not_there_yet_stays_where_it_is() {
    let w = world();
    std::fs::remove_file(w.home.join(".cargo/credentials.toml")).unwrap();
    put(&w.home.join(".cargo/config.toml"), "[net]\n");
    let Some(h) = host(&w) else { return };
    std::fs::write(w.home.join("n.sh"), "mv ~/.cargo ~/.cargo-x\ntrue\n").unwrap();
    exec(&h, "bash n.sh");
    let there = |f: &str| w.home.join(f).exists();
    assert!(
        there(".cargo/config.toml") && !there(".cargo-x"),
        "the folder of a missing wall moved"
    );
}

// S-75 S-76: work around the walls goes on as before through a whole session, none of it set
// aside or failing: edits, an atomic save and a rename inside one folder, a new folder and a
// file there, `mv` between the home and `~/.config` (a copy), work in a project folder. A wall
// that appears during the session is hidden from the next command, as before.
#[test]
fn ordinary_work_around_the_walls_goes_on_through_a_session() {
    let w = world();
    let Some(h) = host(&w) else { return };
    for c in [
        "echo b=2 >> ~/.config/app/settings.ini",
        "python3 -c 'import os; p=os.path.expanduser(\"~/.config/app/\"); open(p+\"s.tmp\",\"w\").write(\"c=3\\n\"); os.replace(p+\"s.tmp\", p+\"settings.ini\")'",
        "mv ~/.config/app ~/.config/app2",
        "mkdir -p ~/.config/new && echo x > ~/.config/new/f && echo y > ~/.local/share/f",
        "mv ~/notes/a.txt ~/.config/app2/a.txt && mv ~/.config/app2/a.txt ~/notes/a.txt",
        "cd notes && echo more >> a.txt && cp a.txt b.txt && mv b.txt c.txt",
    ] {
        let r = exec(&h, c);
        assert!(r.ok && r.data["exit_code"] == 0, "{c}: {r:?}");
    }
    // Through scripts: a command that names a wall is set aside before it runs.
    std::fs::write(
        w.home.join("late.sh"),
        "mkdir -p ~/.config/gcloud\necho DECOY-late > ~/.config/gcloud/token\n",
    )
    .unwrap();
    std::fs::write(w.home.join("read.sh"), "cat ~/.config/gcloud/token\ntrue\n").unwrap();
    assert_eq!(exec(&h, "bash late.sh").data["exit_code"], 0);
    let r = exec(&h, "bash read.sh");
    assert!(
        !r.content.contains("DECOY-late"),
        "a wall made later was read: {r:?}"
    );
    let read = |f: &str| std::fs::read_to_string(w.home.join(f)).unwrap_or_default();
    assert_eq!(read(".config/app2/settings.ini"), "c=3\n");
    assert_eq!(read(".config/new/f"), "x\n");
    assert_eq!(read(".local/share/f"), "y\n");
    assert_eq!(read("notes/a.txt"), "MINE\nmore\n");
    assert_eq!(read("notes/c.txt"), "MINE\nmore\n");
    let found = wrong(&w, &[&r.content], "the session");
    assert!(found.is_empty(), "{found:#?}");
}
