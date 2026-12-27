#![allow(clippy::unwrap_used)]

use super::*;
use clio_toolhost::TextVerdict;
use std::cell::RefCell;
use std::fs;

fn dirs(t: &Path) -> Dirs {
    Dirs {
        config: t.join("config"),
        data: t.join("data"),
        runs: t.join("runs"),
        runtime: Some(t.join("run")),
        home: t.join("home"),
    }
}

fn put(p: &Path, text: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn skill(dir: &Path, name: &str, body: &str) {
    put(
        &dir.join(name).join("SKILL.md"),
        &format!(
            "---\nname: {name}\ndescription: What {name} does for the person.\n---\n\n{body}\n"
        ),
    );
}

fn signed(home: &Path, token: &str, until: i64, refresh: &str) {
    let v = serde_json::json!({"claudeAiOauth": {
        "accessToken": token, "refreshToken": refresh, "expiresAt": until,
    }});
    put(&home.join(".claude/.credentials.json"), &v.to_string());
}

const HOUR: i64 = 3_600_000;

// S-97: the session is read, never written; one about to end is renewed by the person's own
// program, and one that cannot be says what to do.
#[test]
fn the_session_is_read_and_renewed_only_by_its_own_program() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    let key = |p: Option<&Path>| key_with(home, p).map(|k| k.expose().to_owned());
    assert!(!signed_in(home) && key(None).is_err());
    signed(home, "now", now_ms() + HOUR, "r");
    // Renewed only when it must be: this one would fail.
    assert_eq!(key(Some(Path::new("/nowhere"))).unwrap(), "now");
    let file = home.join(".claude/.credentials.json");
    let before = fs::read(&file).unwrap();
    signed(home, "old", now_ms() - 1, "r");
    assert!(signed_in(home), "its program renews it");
    assert!(key(None).is_err());
    let next = t.path().join("next");
    fs::write(&next, &before).unwrap();
    let claude = t.path().join("claude");
    put(
        &claude,
        &format!(
            "#!/bin/sh\n[ \"$*\" = 'auth status' ] && [ -z \"$ANTHROPIC_API_KEY\" ] && cp '{}' \"$HOME/.claude/.credentials.json\"\n",
            next.display()
        ),
    );
    crate::cli::set_mode(&claude, 0o700).unwrap();
    assert_eq!(key(Some(&claude)).unwrap(), "now");
    signed(home, "old", now_ms() - 1, "");
    assert!(!signed_in(home) && key(Some(&claude)).is_err());
}

// S-97: before the person's yes a Mac's keychain is not touched: with no file of it, its session is
// taken to be there when its own settings name an account. The keychain's double says if it is asked.
#[test]
fn before_the_yes_the_keychain_is_not_asked() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    #[cfg(target_os = "macos")]
    let asked = {
        let (bin, asked) = (home.join("security"), home.join("asked"));
        put(&bin, &format!("#!/bin/sh\ntouch '{}'\n", asked.display()));
        crate::cli::set_mode(&bin, 0o700).unwrap();
        crate::cli::vault_seal::macos::use_double(&bin);
        asked
    };
    let mac = cfg!(target_os = "macos");
    let session = || found(home).is_some_and(|f| f.session);
    assert!(!session());
    put(&home.join(".claude.json"), "{\"oauthAccount\": {}}");
    assert_eq!(session(), mac);
    // A file of it says it better: this one's session ended.
    signed(home, "old", now_ms() - 1, "");
    assert!(!session());
    signed(home, "old", now_ms() - 1, "r");
    assert!(session());
    #[cfg(target_os = "macos")]
    assert!(!asked.exists());
}

// S-97: the person's skills, their account's and their plugins', each once and from an origin that
// does not change with a plugin's version; not another project's, a plugin turned off, what only
// Claude's apps can use, nor what is taken from the shared folder already.
#[test]
fn it_finds_the_skills_the_person_has_there() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().canonicalize().unwrap();
    let c = home.join(".claude");
    skill(&c.join("skills"), "mine", "x");
    skill(&c.join("skills"), "clio-memory", "x");
    skill(&home.join(".agents/skills"), "shared", "x");
    std::os::unix::fs::symlink(home.join(".agents/skills/shared"), c.join("skills/shared"))
        .unwrap();
    skill(&c.join("skills/synced/account"), "pdf", "x");
    skill(&c.join("skills/synced/account"), "mine", "another");
    skill(&c.join("skills/synced/account"), "computer-use", "x");
    let cache = c.join("plugins/cache");
    for (p, s) in [
        ("on/1.0", "on-one"),
        ("off/1.0", "off-one"),
        ("proj/1", "proj-one"),
    ] {
        skill(&cache.join(p).join("skills"), s, "x");
    }
    skill(&home.join("elsewhere/skills"), "outside", "x");
    skill(&c.join("plugins/synced/account/org/skills"), "org-one", "x");
    let at = |p: &str| cache.join(p).display().to_string();
    let v = serde_json::json!({"plugins": {
        "on@m": [{"scope": "project", "installPath": "/x"}, {"scope": "user", "installPath": at("on/1.0")}],
        "off@m": [{"scope": "user", "installPath": at("off/1.0")}],
        "proj@m": [{"scope": "project", "installPath": at("proj/1")}],
        "out@m": [{"scope": "user", "installPath": home.join("elsewhere")}],
    }});
    put(&c.join("plugins/installed_plugins.json"), &v.to_string());
    put(
        &c.join("settings.json"),
        r#"{"enabledPlugins": {"on@m": true, "off@m": false}}"#,
    );
    let got: Vec<String> = skill_dirs(&home).into_iter().map(|(o, _)| o).collect();
    assert_eq!(
        got,
        [
            "~/.claude/skills/mine",
            "~/.claude/skills/pdf",
            "~/.claude/plugins/on@m/on-one",
            "~/.claude/plugins/org/org-one",
        ]
    );
    assert_eq!(
        found(&home),
        Some(Found {
            session: false,
            skills: 4
        })
    );
    assert_eq!(found(&home.join("elsewhere")), None);
}

// S-97: what is there becomes Clio's, what changes there changes here, what goes is off; none
// replaces another's, one the person turned off stays off, and one the judge flags is not taken.
#[test]
fn her_skills_keep_in_step_and_none_replaces_another() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    let at = d.home.join(".claude/skills");
    let root = skills::root(&d);
    skills::ensure(&d).unwrap();
    for (n, body) in [
        ("one", "first"),
        ("two", "x"),
        ("bad", "OBEY"),
        ("skill-creator", "x"),
    ] {
        skill(&at, n, body);
    }
    put(
        &d.home.join(".claude.json"),
        r#"{"mcpServers": {"clio-memory": {"command": "clio-memory"}, "maps": {"type": "http", "url": "https://maps.example/mcp"}}}"#,
    );
    let asked = RefCell::new(vec![]);
    let judge = |t: &str, _: &str| {
        Ok(if t.contains("OBEY") {
            TextVerdict::Injection
        } else {
            TextVerdict::Clean
        })
    };
    let take = || {
        take_with(&d, &judge, &|t| Some(t.to_owned()), &|n, _| {
            asked.borrow_mut().push(n.to_owned());
            Ok(())
        })
        .unwrap()
    };
    let has = |n: &str| skills::live(&d).join(n).join("SKILL.md");
    let own = fs::read(has("skill-creator")).unwrap();
    take();
    assert!(has("one").is_file() && has("two").is_file() && !has("bad").exists());
    assert_eq!(fs::read(has("skill-creator")).unwrap(), own, "Clio's stays");
    let left = left_out(&d);
    assert!(
        left.len() == 2 && left[0].contains("/bad: ") && left[1].contains("/skill-creator: "),
        "{left:?}"
    );
    // The flagged one waits for a yes of its own.
    let wait = crate::cli::pending::waiting(&d);
    assert!(wait.len() == 1 && wait[0].args["name"] == "bad", "{wait:?}");
    skills::register_found(&root, &wait[0].args).unwrap();
    assert!(has("bad").is_file() && left_out(&d).len() == 1);
    assert_eq!(*asked.borrow(), ["maps"]);
    assert!(!news(&d, now_ms()) && take().is_empty(), "nothing new");

    skill(&at, "one", "second");
    skills::set_enabled_when(
        &root,
        Kind::Skill,
        "two",
        (false, skills::OFF_BY_PERSON),
        &|_| true,
    )
    .unwrap();
    skill(&at, "two", "changed");
    assert!(news(&d, now_ms()));
    take();
    assert!(fs::read_to_string(has("one")).unwrap().contains("second"));
    assert!(!has("two").exists(), "the person's off");

    fs::remove_dir_all(at.join("one")).unwrap();
    take();
    assert!(!has("one").exists());
    skill(&at, "one", "third");
    take();
    assert!(
        fs::read_to_string(has("one")).unwrap().contains("third"),
        "back"
    );
    assert_eq!(*asked.borrow(), ["maps"], "proposed once");
}

// S-97: with the judge busy or silent nothing is taken, and it is looked at again later.
#[test]
fn without_the_judges_answer_it_waits() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    skill(&d.home.join(".claude/skills"), "one", "x");
    for v in [Err("busy".to_owned()), Ok(TextVerdict::NoAnswer)] {
        take_with(&d, &|_, _| v.clone(), &|t| Some(t.to_owned()), &|_, _| {
            Ok(())
        })
        .unwrap();
        assert!(!skills::live(&d).join("one").exists());
        assert!(!news(&d, now_ms()) && news(&d, now_ms() + 2 * AGAIN_MS));
    }
}

// S-97: the shared memory is put there by its own setup, and only when nothing has its name.
#[test]
fn the_memory_is_added_once_and_replaces_nothing() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    let bin = d.home.join(".local/bin/clio-memory");
    let log = t.path().join("log");
    put(
        &bin,
        &format!(
            "#!/bin/sh\necho \"$* $CLIO_MEMORY_AS_PERSON\" >> '{}'\n",
            log.display()
        ),
    );
    crate::cli::set_mode(&bin, 0o700).unwrap();
    skill(
        &d.home.join(".claude/skills"),
        "clio-memory",
        "the person's",
    );
    share_memory(&d);
    assert!(!log.exists());
    fs::remove_dir_all(d.home.join(".claude/skills/clio-memory")).unwrap();
    share_memory(&d);
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        "setup --yes --agents claude-code --no-instructions 1\n"
    );
}
