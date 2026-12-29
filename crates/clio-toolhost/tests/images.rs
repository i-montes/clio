//! The images Clio shows the person (S-101): what `image_show` takes, what it keeps and who has it.
#![allow(clippy::unwrap_used)]

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

use clio_toolhost::ask::HostRules;
use clio_toolhost::{Config, HostCfg, JailMode, Request, Response, ToolHost, images};
use serde_json::{Value, json};
use tempfile::TempDir;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nuna imagen";

struct Env {
    _t: TempDir,
    r: PathBuf,
}

impl Env {
    fn home(&self) -> PathBuf {
        self.r.join("home")
    }
    fn data(&self) -> PathBuf {
        self.r.join("clio/data")
    }
    fn kept(&self) -> Vec<PathBuf> {
        let all = std::fs::read_dir(self.data().join("images"));
        all.into_iter()
            .flatten()
            .map(|f| f.unwrap().path())
            .collect()
    }
}

fn env() -> Env {
    let t = tempfile::tempdir().unwrap();
    let r = t.path().canonicalize().unwrap();
    for d in ["home/.ssh", "clio/data/runs"] {
        std::fs::create_dir_all(r.join(d)).unwrap();
    }
    std::fs::write(r.join("home/ventas.png"), PNG).unwrap();
    Env { _t: t, r }
}

fn host_of(e: &Env, tweak: impl FnOnce(&mut Config)) -> ToolHost {
    let data = e.data();
    let mut c = Config::new(&e.home(), &e.r.join("scratch"), &data.join("runs/r1"));
    c.jail = JailMode::Off;
    c.host = Some(HostCfg {
        home: e.home(),
        state: data.join("host"),
        control: vec![data.clone()],
        rules: HostRules::factory(),
        run: "r1".into(),
        launcher: None,
        ssh: None,
    });
    c.suggestions = Some(data.join("suggestions.json"));
    tweak(&mut c);
    ToolHost::new(c).unwrap()
}

fn show(h: &ToolHost, args: Value) -> Response {
    h.handle(Request {
        id: "1".into(),
        tool: "image_show".into(),
        args,
        session: "s1".into(),
        call_id: "c1".into(),
        tainted: false,
    })
}

#[test]
fn an_image_is_kept_and_named_for_the_chat_or_for_a_document() {
    let e = env();
    let h = host_of(&e, |_| {});
    let r = show(
        &h,
        json!({"path": "ventas.png", "caption": "Ventas de [enero] «ya»\n`x\\"}),
    );
    assert!(r.ok, "{}", r.content);
    let [file] = &e.kept()[..] else {
        panic!("{:?}", e.kept())
    };
    let id = file.file_name().unwrap().to_str().unwrap();
    let begins = format!("image {id} · «Ventas de enero ya x»: ");
    assert!(r.content.starts_with(&begins), "{}", r.content);
    let mode = |p: &std::path::Path| p.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(file), mode(file.parent().unwrap())), (0o600, 0o700));
    let root = images::beside(&e.data().join("suggestions.json"));
    assert_eq!(images::get(&root, id), Some(("image/png", PNG.to_vec())));

    // The original may go: hers is a copy. And the same image is one file.
    let args = json!({"path": "ventas.png", "caption": "Ventas", "document": true});
    let r = show(&h, args);
    assert!(
        r.content.ends_with(&format!("![Ventas](image:{id})")),
        "{}",
        r.content
    );
    assert!(!r.content.starts_with("image "));
    std::fs::remove_file(e.home().join("ventas.png")).unwrap();
    assert_eq!(e.kept().len(), 1);
    assert!(images::get(&root, id).is_some());

    for bad in [
        "",
        "..",
        "../suggestions.json",
        &id[1..],
        &id.to_uppercase(),
    ] {
        assert_eq!(images::get(&root, bad), None, "{bad}");
    }
}

#[test]
fn what_she_may_not_read_or_is_no_image_is_not_shown() {
    let e = env();
    let h = host_of(&e, |_| {});
    std::fs::write(e.home().join("nota.png"), "texto").unwrap();
    std::fs::write(e.home().join(".ssh/foto.png"), PNG).unwrap();
    std::fs::write(e.data().join("dentro.png"), PNG).unwrap();
    symlink(e.data().join("dentro.png"), e.home().join("enlace.png")).unwrap();
    let mut big = PNG.to_vec();
    big.resize((8 << 20) + 1, 0);
    std::fs::write(e.home().join("grande.png"), big).unwrap();
    let inside = e.data().join("dentro.png");
    for path in [
        "nota.png",
        ".ssh/foto.png",
        inside.to_str().unwrap(),
        "enlace.png",
        "grande.png",
        "no-existe.png",
        "",
    ] {
        let r = show(&h, json!({"path": path, "caption": "x"}));
        assert!(!r.ok, "{path}: {}", r.content);
    }
    for caption in ["", " [] ", &"x".repeat(201)] {
        let r = show(&h, json!({"path": "ventas.png", "caption": caption}));
        assert_eq!((r.ok, r.decision.rule.as_str()), (false, "image/limit"));
    }
    assert!(e.kept().is_empty(), "{:?}", e.kept());
}

// S-101: nobody but the person's own conversation puts something in front of them.
#[test]
fn only_the_persons_conversation_shows_images() {
    let e = env();
    let args = json!({"path": "ventas.png", "caption": "x"});
    for h in [
        host_of(&e, |c| c.suggestions = None),
        host_of(&e, |c| c.unattended = true),
        host_of(&e, |c| c.review = true),
    ] {
        let r = show(&h, args.clone());
        assert!(!r.ok, "{}", r.content);
    }
    assert!(e.kept().is_empty());
}
