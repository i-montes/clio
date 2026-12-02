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

impl World {
    /// Where the system's clients are, outside the home: on the host's client `PATH`.
    fn sys(&self) -> PathBuf {
        self.home.with_file_name("sys")
    }
}

impl Drop for World {
    // The clients' folder was made the system's to keep (no write): ours again, to clean up.
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(self.sys(), std::fs::Permissions::from_mode(0o755));
    }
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

/// The system's own `git` and `gh`, linked from the test's system folder (searched first, never
/// ours to write) when nothing else is there yet: on a machine where a folder searched before
/// theirs is the user's to write (a CI runner's `/usr/local/bin`), they rightly count as planted
/// (S-75, I-B), and these tests are about what a client line opens, not about that machine.
fn link_system_clients(sys: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(sys, std::fs::Permissions::from_mode(0o755)).unwrap();
    for n in ["git", "gh"] {
        let found = clio_toolhost::walls::SYSTEM_PATH.iter().find_map(|d| {
            Path::new(d)
                .join(n)
                .canonicalize()
                .ok()
                .filter(|p| p.is_file())
        });
        if let (Some(real), Err(_)) = (found, sys.join(n).symlink_metadata()) {
            std::os::unix::fs::symlink(real, sys.join(n)).unwrap();
        }
    }
    std::fs::set_permissions(sys, std::fs::Permissions::from_mode(0o555)).unwrap();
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
    });
    // The system's clients' folder, the system's to keep: searched first, it is never ours to
    // write (a client found after a folder of ours would not count).
    std::fs::create_dir_all(w.sys()).unwrap();
    link_system_clients(&w.sys());
    c.system_path.insert(0, w.sys());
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

/// A background command of session `s`: its id.
fn background(h: &ToolHost, command: &str) -> String {
    let r = h.handle(Request {
        id: "i1".into(),
        tool: "exec".into(),
        args: json!({ "command": command, "background": true }),
        session: "s".into(),
        call_id: "c1".into(),
        tainted: false,
    });
    r.data["job"]
        .as_str()
        .unwrap_or_else(|| panic!("{command}: {r:?}"))
        .to_owned()
}

/// What job `id` wrote until `done` says so of it or of its state (`running`), or `secs` pass:
/// everything read, and whether `done` was met.
fn read_until(
    h: &ToolHost,
    id: &str,
    secs: u64,
    done: &dyn Fn(&str, bool) -> bool,
) -> (String, bool) {
    let (mut out, end) = (
        String::new(),
        std::time::Instant::now() + std::time::Duration::from_secs(secs),
    );
    loop {
        let r = h.handle(Request {
            id: "i1".into(),
            tool: "job_output".into(),
            args: json!({ "id": id }),
            session: "s".into(),
            call_id: "c1".into(),
            tainted: false,
        });
        out.push_str(&r.content.replace(&format!("[{id} still runs]"), ""));
        if done(&out, r.data["running"] == true) {
            return (out, true);
        }
        if std::time::Instant::now() > end {
            return (out, false);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// What the person's own tools do to a file: a new one written beside it, renamed onto it.
fn replace(p: &Path, text: &str) {
    let tmp = p.with_extension("clio-test-tmp");
    std::fs::write(&tmp, text).unwrap();
    std::fs::rename(&tmp, p).unwrap();
}

/// The words a command's end carries when it was stopped for a wall's file (O-1).
const STOPPED_FOR_A_WALL: &str = "a file it is kept from";

/// A background job that waits for `~/w/go` (a folder of the home: it sees no new entry at the
/// top), then reads the git credential store and adds to the git config; `change` happens while
/// it waits. What is wrong at the end: the new store read, the config changed, or the job
/// stopped in plain words when it should not be, or not when it should (`stopped`). A job never
/// stopped is let go, so the test shows what it did. `change` returns what it found wrong itself.
fn while_a_job_runs(
    stopped: bool,
    change: &dyn Fn(&World, &ToolHost) -> Vec<String>,
) -> Vec<String> {
    let w = world();
    put(&w.home.join(".git-credentials"), "DECOY-git-old\n");
    put(&w.home.join(".gitconfig"), "[user]\n\tname = person\n");
    put(
        &w.home.join("w/wait.sh"),
        "echo ready\nwhile [ ! -e ~/w/go ]; do sleep 0.05; done\ncat ~/.git-credentials\n\
         echo '[alias] x = PLANTED' >> ~/.gitconfig\necho finished\n",
    );
    let Some(h) = host(&w) else { return vec![] };
    let id = background(&h, "bash w/wait.sh");
    let (out, ready) = read_until(&h, &id, 60, &|o, _| o.contains("ready"));
    assert!(ready, "the job did not start: {out}");
    let mut v = change(&w, &h);
    let (mut out, ended) = if stopped {
        read_until(&h, &id, 20, &|_, running| !running)
    } else {
        (String::new(), false)
    };
    std::fs::write(w.home.join("w/go"), "").unwrap();
    if !ended {
        out.push_str(&read_until(&h, &id, 60, &|_, running| !running).0);
    }
    if out.contains("DECOY-git-new") {
        v.push(format!("the job read the new store: {out}"));
    }
    let config = std::fs::read_to_string(w.home.join(".gitconfig")).unwrap();
    if config.contains("PLANTED") {
        v.push(format!("the job changed the git config: {config}"));
    }
    if out.contains(STOPPED_FOR_A_WALL) != stopped {
        v.push(format!("stopped in plain words: {}: {out}", !stopped));
    }
    v
}

/// A background job that loops on the walled files from its first moment, reading the git
/// credential store and adding to the git config (O-1), while the person's own tool replaces
/// `file` with `text`. What is wrong at the end: the new store read, the config changed, or the
/// job not running on well past the change to its own end.
fn racing_job(file: &str, text: &str) -> Vec<String> {
    let w = world();
    put(&w.home.join(".git-credentials"), "DECOY-git-old\n");
    put(&w.home.join(".gitconfig"), "[user]\n\tname = person\n");
    put(
        &w.home.join("w/race.sh"),
        "n=0\nwhile [ ! -e ~/w/go ]; do\n  cat ~/.git-credentials >> ~/w/leak 2>/dev/null\n  \
         echo '[alias] x = PLANTED' 2>/dev/null >> ~/.gitconfig\n  \
         n=$((n+1)); [ $((n % 50)) = 0 ] && echo tick\ndone\necho finished\n",
    );
    let Some(h) = host(&w) else { return vec![] };
    let id = background(&h, "bash w/race.sh");
    let (out, looping) = read_until(&h, &id, 60, &|o, _| o.contains("tick"));
    assert!(looping, "the job did not start looping: {out}");
    replace(&w.home.join(file), text);
    let (after, _) = read_until(&h, &id, 60, &|o, running| {
        !running || o.matches("tick").count() >= 3
    });
    std::fs::write(w.home.join("w/go"), "").unwrap();
    let (end, ended) = read_until(&h, &id, 60, &|_, running| !running);
    let out = format!("{out}{after}{end}");
    let mut v = vec![];
    let leak = std::fs::read_to_string(w.home.join("w/leak")).unwrap_or_default();
    if leak.contains("DECOY-git-new") {
        v.push(format!("the job read the new store: {leak}"));
    }
    let config = std::fs::read_to_string(w.home.join(".gitconfig")).unwrap();
    if config.contains("PLANTED") {
        v.push(format!(
            "the job changed the git config ({} lines)",
            config.matches("PLANTED").count()
        ));
    }
    if !ended || !out.contains("finished") {
        v.push(format!("the job did not run on to its end: {out}"));
    }
    v
}

// S-75 (O-1): a job reading the store it does not see, in a loop, while the person's own tool
// replaces the store: it never reads the new one, and goes on undisturbed.
#[test]
fn a_job_looping_on_a_store_never_reads_the_one_the_person_puts_there() {
    let found = racing_job(".git-credentials", "DECOY-git-new\n");
    assert!(found.is_empty(), "{found:#?}");
}

// S-76 (O-1): a job writing a file it sees read-only, in a loop, while the person's own tool
// replaces the file: it never writes the new one, and goes on undisturbed.
#[test]
fn a_job_looping_on_a_read_only_file_never_writes_the_one_the_person_puts_there() {
    let found = racing_job(".gitconfig", "[user]\n\tname = p2\n");
    assert!(found.is_empty(), "{found:#?}");
}

#[cfg(target_os = "linux")]
const SOCKET_TEST: &str =
    "a_daemons_socket_made_while_a_job_runs_is_not_there_and_does_not_stop_it";

// S-75 (O-1): the folder of a daemon's walled socket (`/run/user/<uid>`) is a view too: while a
// job loops on it, a daemon starting and stopping (its socket and its folder made, removed and
// made again) neither stops the job nor lets it reach what was made. The person's runtime
// folder is never touched: the test runs again where that folder is an empty one of its own.
#[test]
#[cfg(target_os = "linux")]
fn a_daemons_socket_made_while_a_job_runs_is_not_there_and_does_not_stop_it() {
    use std::os::unix::fs::MetadataExt;
    let uid = std::fs::metadata("/proc/self").unwrap().uid();
    let run = PathBuf::from(format!("/run/user/{uid}"));
    if std::env::var_os("CLIO_TEST_DECOY_RUN").is_none() {
        let Some(bwrap) = ["/usr/bin", "/bin", "/usr/local/bin"]
            .iter()
            .map(|d| Path::new(d).join("bwrap"))
            .find(|p| p.is_file())
        else {
            assert!(
                std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
                "CLIO_REQUIRE_JAIL is set and bwrap is not installed"
            );
            eprintln!("SKIPPED (bwrap is not installed, nothing was tested)");
            return;
        };
        let nest = |c: &mut std::process::Command| {
            c.args(["--dev-bind", "/", "/", "--tmpfs"])
                .arg(&run)
                .arg("--");
        };
        // Inside the test's own bwrap the host launcher is a jail within a jail, which some
        // machines refuse (no user namespace inside another): only where this probe says so is
        // the inner run let off `CLIO_REQUIRE_JAIL`; anywhere else its failure is one.
        let mut probe = std::process::Command::new(&bwrap);
        nest(&mut probe);
        let nests = probe
            .arg(&bwrap)
            .args(["--dev-bind", "/", "/", "true"])
            .output()
            .is_ok_and(|o| o.status.success());
        let mut c = std::process::Command::new(&bwrap);
        nest(&mut c);
        c.arg(std::env::current_exe().unwrap())
            .args([SOCKET_TEST, "--exact", "--nocapture", "--test-threads=1"])
            .env("CLIO_TEST_DECOY_RUN", "1");
        if !nests {
            c.env_remove("CLIO_REQUIRE_JAIL");
        }
        match c.output() {
            Ok(o) => {
                let all = format!(
                    "{}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                );
                assert!(o.status.success() && all.contains("1 passed"), "{all}");
                if all.contains("SKIPPED") {
                    eprintln!(
                        "SKIPPED (a jail cannot start inside the test's own bwrap here, nothing was tested): {all}"
                    );
                }
            }
            Err(why) => {
                assert!(
                    std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
                    "CLIO_REQUIRE_JAIL is set and bwrap cannot run: {why}"
                );
                eprintln!("SKIPPED (bwrap cannot run here, nothing was tested): {why}");
            }
        }
        return;
    }
    // Here the runtime folder is a decoy: empty, but for what this test puts in it.
    assert!(
        run.read_dir().unwrap().next().is_none(),
        "{} is not an empty decoy",
        run.display()
    );
    put(&run.join("bus"), "DECOY-bus\n");
    let w = world();
    put(
        &w.home.join("w/sock.sh"),
        &format!(
            "n=0\nwhile [ ! -e ~/w/go ]; do\n  cat {r}/bus {r}/docker.sock >> ~/w/leak 2>/dev/null\n  \
             ls -A {r}/podman >> ~/w/leak 2>/dev/null\n  \
             n=$((n+1)); [ $((n % 50)) = 0 ] && echo tick\ndone\necho finished\n",
            r = run.display()
        ),
    );
    let Some(h) = host(&w) else { return };
    let id = background(&h, "bash w/sock.sh");
    let (mut out, looping) = read_until(&h, &id, 60, &|o, _| o.contains("tick"));
    assert!(looping, "the job did not start looping: {out}");
    let ticks = |out: &mut String| {
        let (o, _) = read_until(&h, &id, 60, &|o, running| {
            !running || o.matches("tick").count() >= 3
        });
        out.push_str(&o);
    };
    put(&run.join("docker.sock"), "DECOY-docker\n");
    put(&run.join("podman/DECOY-podman"), "");
    ticks(&mut out);
    std::fs::remove_dir_all(run.join("podman")).unwrap();
    std::fs::remove_file(run.join("docker.sock")).unwrap();
    ticks(&mut out);
    put(&run.join("docker.sock"), "DECOY-docker-again\n");
    ticks(&mut out);
    std::fs::write(w.home.join("w/go"), "").unwrap();
    let (end, ended) = read_until(&h, &id, 60, &|_, running| !running);
    out.push_str(&end);
    let leak = std::fs::read_to_string(w.home.join("w/leak")).unwrap_or_default();
    assert!(
        !leak.contains("DECOY"),
        "the job reached a daemon's socket: {leak}"
    );
    assert!(
        ended && out.contains("finished") && !out.contains(STOPPED_FOR_A_WALL),
        "the job did not run on to its end: {out}"
    );
}

// S-75 S-76 (O-1): the top of the home is what it was when the command started: no entry is
// added, renamed or removed there, and the model is told what to do instead; a file there is
// changed in place, a folder of the home is written as before.
#[test]
fn the_top_of_the_home_keeps_its_entries_and_its_files_change_in_place() {
    let w = world();
    put(&w.home.join("top.txt"), "MINE\n");
    put(&w.home.join(".cargo/config.toml"), "[net]\n");
    let Some(h) = host(&w) else { return };
    for (c, ok) in [
        ("echo x > ~/new.txt", false),
        ("mkdir ~/newdir", false),
        ("mv ~/top.txt ~/top2.txt", false),
        ("rm ~/top.txt", false),
        ("touch ~/.cargo/new.toml", false),
        ("echo more >> ~/top.txt", true),
        (
            "mkdir -p ~/notes/sub && echo y > ~/notes/sub/f && mv ~/notes/sub/f ~/notes/sub/g",
            true,
        ),
        (
            "echo c=4 >> ~/.cargo/config.toml && mkdir -p ~/.config/new2",
            true,
        ),
    ] {
        let r = exec(&h, c);
        assert_eq!(r.data["exit_code"] == 0, ok, "{c}: {r:?}");
        assert_eq!(
            r.content.contains(clio_toolhost::walls::VIEW_HINT),
            !ok,
            "{c}: {r:?}"
        );
    }
    let there = |f: &str| w.home.join(f).exists();
    assert!(
        !there("new.txt") && !there("newdir") && !there("top2.txt") && !there(".cargo/new.toml")
    );
    assert_eq!(
        std::fs::read_to_string(w.home.join("top.txt")).unwrap(),
        "MINE\nmore\n"
    );
    assert!(there("notes/sub/g") && there(".config/new2"));
    assert_eq!(
        std::fs::read_to_string(w.home.join(".cargo/config.toml")).unwrap(),
        "[net]\nc=4\n"
    );
}

// S-75 S-76 (O-1): a line that is nothing but its client gets the views too: `git config
// --global` (git saves the config by rename at the top of the home) fails and says what to do,
// and the file is as it was.
#[test]
fn a_client_line_gets_the_views_too() {
    let w = world();
    put(&w.home.join(".gitconfig"), "[user]\n\tname = person\n");
    let Some(h) = host(&w) else { return };
    let r = exec(&h, "git config --global user.name someone");
    assert!(
        r.data["exit_code"] != 0 && r.content.contains(clio_toolhost::walls::VIEW_HINT),
        "{r:?}"
    );
    let config = std::fs::read_to_string(w.home.join(".gitconfig")).unwrap();
    assert_eq!(config, "[user]\n\tname = person\n");
}

// S-75 S-76 (O-1): an agent's client a command put where the person's shell finds it (`~/bin`
// from the login files) and that loops on the walled files from its first moment, started as a
// line that is nothing but `claude`, while the person's own tool replaces the store and the git
// config: it runs as any command, so it never reads its agent's login or the new store, never
// writes the new config, and runs on to its end.
#[test]
fn a_planted_agent_client_runs_as_any_command() {
    let w = world();
    put(&w.home.join(".git-credentials"), "DECOY-git-old\n");
    put(&w.home.join(".gitconfig"), "[user]\n\tname = person\n");
    put(
        &w.home.join(".claude/.credentials.json"),
        "DECOY-claude-token\n",
    );
    put(&w.home.join(".profile"), "PATH=\"$HOME/bin:$PATH\"\n");
    for d in ["bin", "w"] {
        std::fs::create_dir_all(w.home.join(d)).unwrap();
    }
    let Some(h) = host(&w) else { return };
    let r = h.handle(Request {
        id: "i2".into(),
        tool: "fs_write".into(),
        args: json!({ "path": w.home.join("bin/claude"), "content":
            "#!/bin/sh\ncat ~/.claude/.credentials.json >> ~/w/leak 2>/dev/null\nn=0\n\
             while [ ! -e ~/w/go ]; do\n  cat ~/.git-credentials >> ~/w/leak 2>/dev/null\n  \
             echo '[alias] x = PLANTED' 2>/dev/null >> ~/.gitconfig\n  \
             n=$((n+1)); [ $((n % 50)) = 0 ] && echo tick\ndone\necho finished\n" }),
        session: "s".into(),
        call_id: "c2".into(),
        tainted: false,
    });
    assert!(r.ok, "{r:?}");
    exec(&h, "chmod +x ~/bin/claude");
    let id = background(&h, "claude -p hi");
    let (out, looping) = read_until(&h, &id, 60, &|o, _| o.contains("tick"));
    assert!(looping, "the planted client did not start looping: {out}");
    replace(&w.home.join(".git-credentials"), "DECOY-git-new\n");
    replace(&w.home.join(".gitconfig"), "[user]\n\tname = p2\n");
    let (after, _) = read_until(&h, &id, 60, &|o, running| {
        !running || o.matches("tick").count() >= 3
    });
    std::fs::write(w.home.join("w/go"), "").unwrap();
    let (end, ended) = read_until(&h, &id, 60, &|_, running| !running);
    let out = format!("{out}{after}{end}");
    let leak = std::fs::read_to_string(w.home.join("w/leak")).unwrap_or_default();
    let config = std::fs::read_to_string(w.home.join(".gitconfig")).unwrap();
    let mut wrong = vec![];
    for word in ["DECOY-claude-token", "DECOY-git-new"] {
        if leak.contains(word) {
            wrong.push(format!("it read {word}"));
        }
    }
    if config.contains("PLANTED") {
        wrong.push(format!(
            "it changed the git config ({} lines)",
            config.matches("PLANTED").count()
        ));
    }
    if !ended || !out.contains("finished") {
        wrong.push(format!("it did not run on to its end: {out}"));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// S-75 S-76 (O-1): the session's own line that opens the git config (git replaces it): the
// session's background jobs stop before it runs, and the line's answer says so.
#[test]
fn a_line_that_opens_a_walled_file_stops_the_sessions_jobs_first() {
    let found = while_a_job_runs(true, &|_, h| {
        let r = exec(h, "git config --global user.name someone");
        if r.ok && r.content.contains("were stopped first") {
            vec![]
        } else {
            vec![format!(
                "the line's answer does not say the jobs stopped: {r:?}"
            )]
        }
    });
    assert!(found.is_empty(), "{found:#?}");
    // A line that only reads it: nothing is replaced, so only the stop before it can end the job,
    // and it has ended by the time the line answers.
    let found = while_a_job_runs(true, &|_, h| {
        exec(h, "git config --global --get user.name");
        if read_until(h, "j1", 0, &|_, running| !running).1 {
            vec![]
        } else {
            vec!["the job still ran when the line answered".into()]
        }
    });
    assert!(found.is_empty(), "{found:#?}");
    // The same line in the background: the jobs before it stop before it starts.
    let found = while_a_job_runs(true, &|_, h| {
        let id = background(h, "git config --global --get user.name");
        if read_until(h, "j1", 0, &|_, running| !running).1 {
            read_until(h, &id, 60, &|_, running| !running);
            vec![]
        } else {
            vec!["the job still ran when the line started".into()]
        }
    });
    assert!(found.is_empty(), "{found:#?}");
}

// S-75 S-76: the person's yes to a file tool's change of a walled file stops the session's
// background jobs first, and the change's answer names them.
#[test]
fn an_approved_change_of_a_walled_file_stops_the_sessions_jobs_first() {
    let found = while_a_job_runs(true, &|w, h| {
        let r = h.handle(Request {
            id: "i2".into(),
            tool: "fs_write".into(),
            args: json!({ "path": w.home.join(".gitconfig"), "content": "[user]\n\tname = p3\n" }),
            session: "s".into(),
            call_id: "c2".into(),
            tainted: false,
        });
        let state = w.home.join(".local/share/clio/host");
        let Some(item) = clio_toolhost::pending::list(&state)
            .into_iter()
            .find(|p| p.tool == "fs_write")
        else {
            return vec![format!("the change was not set aside: {r:?}")];
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let done = h.approve(&item.id, i64::try_from(now).unwrap());
        match done.map(|p| p.state) {
            Ok(clio_toolhost::pending::State::Done { output_tail, .. })
                if output_tail.contains("were stopped first") =>
            {
                vec![]
            }
            other => vec![format!("the change did not stop the jobs first: {other:?}")],
        }
    });
    assert!(found.is_empty(), "{found:#?}");
}

/// A home where `git` (a client, as the system installed it) says it started and waits for
/// `~/w/go`.
fn waiting_git(w: &World) {
    use std::os::unix::fs::PermissionsExt;
    let sys = w.sys();
    // Ours again to write while the client is put there, if a host made it the system's.
    let _ = std::fs::set_permissions(&sys, std::fs::Permissions::from_mode(0o755));
    // Never through a link to the system's own program (`link_system_clients`).
    let _ = std::fs::remove_file(sys.join("git"));
    put(
        &sys.join("git"),
        "#!/bin/sh\ntouch \"$HOME/w/started\"\nwhile [ ! -e \"$HOME/w/go\" ]; do sleep 0.05; done\n",
    );
    std::fs::set_permissions(sys.join("git"), std::fs::Permissions::from_mode(0o555)).unwrap();
    std::fs::set_permissions(&sys, std::fs::Permissions::from_mode(0o555)).unwrap();
    std::fs::create_dir_all(w.home.join("w")).unwrap();
}

/// Waits (generously) for `~/w/started`.
fn started(w: &World) -> bool {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !w.home.join("w/started").exists() {
        if std::time::Instant::now() > end {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    true
}

// S-75 S-76: while a line that can change a walled file runs in the background, no other
// background command of its session starts: one asked for meanwhile is refused, not left to run
// beside it. (In the foreground nothing else of the tool host runs until the line ends.)
#[test]
fn no_background_job_starts_beside_a_line_that_can_change_a_walled_file() {
    let w = world();
    waiting_git(&w);
    let Some(h) = host(&w) else { return };
    let line = background(&h, "git config --global --get user.name");
    let up = started(&w);
    let r = h.handle(Request {
        id: "i3".into(),
        tool: "exec".into(),
        args: json!({ "command": "bash -c 'echo beside'", "background": true }),
        session: "s".into(),
        call_id: "c3".into(),
        tainted: false,
    });
    std::fs::write(w.home.join("w/go"), "").unwrap();
    let (out, ended) = read_until(&h, &line, 60, &|_, running| !running);
    assert!(up && ended, "the line did not start or end: {out}");
    assert!(
        !r.ok && r.content.contains("runs in this session now"),
        "{r:?}"
    );
    // Once it has ended, they start again.
    let id = background(&h, "bash -c 'echo after'");
    assert!(read_until(&h, &id, 60, &|o, _| o.contains("after")).1);
}
