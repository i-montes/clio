//! The installer's screens (each fits 80x24, in both languages; secrets masked), its downloads (a
//! checksum mismatch or a cut download installs nothing) and its removals (Remove-keeping-data
//! leaves exactly the data). The whole command, with fakes, is in `tests/setup.rs`.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use clio_toolhost::mcp::Mode;
use clio_vault::SecretValue;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::fetch::{self, Archive, Fail, MemoryPin, Release};
use super::screen::{self, Page, Pages, View};
use super::steps::{Action, Step};
use super::text::{Lang, M};
use super::{Answer, Ask, Link, Opts, St, Sys, Ui};
use crate::cli::home::Dirs;
use crate::cli::tui::theme::Theme;

// ---- fixtures ----------------------------------------------------------------------------------

fn dirs(home: &Path) -> Dirs {
    let data = home.join(".local/share/clio");
    Dirs {
        config: home.join(".config/clio"),
        runs: data.join("runs"),
        data,
        runtime: Some(home.join("run/clio")),
        home: home.into(),
    }
}

fn write(p: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

fn script(p: &Path, body: &str) {
    write(p, format!("#!/bin/sh\n{body}\n").as_bytes());
    crate::cli::set_mode(p, 0o755).unwrap();
}

fn sha(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Every file under `root`, by path, with its bytes.
fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() && !p.is_symlink() {
                todo.push(p);
            } else {
                out.insert(
                    p.strip_prefix(root).unwrap().into(),
                    std::fs::read(&p).unwrap_or_default(),
                );
            }
        }
    }
    out
}

/// Answers questions from a list and keeps what was shown.
#[derive(Default)]
struct FakeUi {
    rows: BTreeMap<usize, St>,
    answers: VecDeque<Answer>,
    asked: Vec<String>,
    /// What each checklist came with ticked.
    checks: Vec<Vec<bool>>,
    /// Every question, as it came.
    qs: Vec<Ask>,
    /// The rows added at the end.
    added: Vec<(String, St)>,
    /// The wizard's pages that waited for a key, by title, and what each answered.
    shown: Vec<String>,
    pages: VecDeque<Page>,
    /// The wizard's pages that waited for something else, by title.
    waited: Vec<String>,
    /// The addresses shown to open; `leaves`: each is left for later.
    links: Vec<Link>,
    leaves: bool,
}

fn page_title(p: &Page) -> String {
    match p {
        Page::Choice { title, .. } | Page::Info { title, .. } => title.clone(),
        Page::Language { .. } => "language".into(),
        _ => "another page".into(),
    }
}

impl screen::Pages for FakeUi {
    fn show(&mut self, page: Page) -> Option<Page> {
        self.shown.push(page_title(&page));
        self.pages.pop_front()
    }
    fn wait(&mut self, page: Page, done: &mut dyn FnMut() -> bool) -> bool {
        self.waited.push(page_title(&page));
        let t0 = std::time::Instant::now();
        while !done() {
            assert!(t0.elapsed().as_secs() < 10, "it never went on");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        true
    }
}

impl Ui for FakeUi {
    fn set(&mut self, i: usize, st: St) {
        self.rows.insert(i, st);
    }
    fn ask(&mut self, q: Ask) -> Option<Answer> {
        if let Ask::Checks { checked, .. } = &q {
            self.checks.push(checked.clone());
        }
        self.qs.push(q.clone());
        let (Ask::Choice { title, .. } | Ask::Secret { title, .. } | Ask::Checks { title, .. }) = q;
        self.asked.push(title);
        self.answers.pop_front()
    }
    fn add(&mut self, label: String, st: St) {
        self.added.push((label, st));
    }
    fn outside(&mut self, f: &mut dyn FnMut()) {
        f();
    }
    fn busy(&mut self, f: &mut (dyn FnMut() + Send)) {
        f();
    }
    fn link(&mut self, link: Link, done: &mut dyn FnMut() -> bool) -> bool {
        self.links.push(link);
        !self.leaves && Pages::wait(self, Page::Doing, done)
    }
}

fn fake_sys(dir: &Path) -> Sys {
    Sys {
        dirs: vec![dir.into()],
        linger: dir.join("linger"),
        userns: dir.join("userns_restrict"),
        apparmor: dir.join("apparmor.d"),
        root: false,
        user: Some("someone".into()),
        linux: true,
        fake: true,
        os_release: dir.join("os-release"),
    }
}

// ---- the screens -------------------------------------------------------------------------------

const PASS: &str = "correct-horse-battery";
/// As long as Tailscale's own.
const ALLOW: &str = "https://login.tailscale.com/f/serve?node=n1234567890CNTRL";

/// Every state of the gallery, in `lang`: (name, view).
fn states(lang: Lang, home: &Path) -> Vec<(&'static str, View)> {
    let t = |m: M| m.get(lang).to_owned();
    let installed = home.join("installed");
    write(&dirs(&installed).config_file(), b"{}");
    write(&dirs(&installed).data.join("version"), b"0.5.0");
    let view = |page: Page| {
        let mut v = View::new(Some(lang));
        v.page = page;
        v
    };
    let link = |title: M, url: &str, hint: M| {
        view(Page::Link(Link {
            title: t(title),
            url: url.into(),
            hint: t(hint),
        }))
    };
    let doing = |rows: Vec<(Step, St)>| {
        let mut v = view(Page::Doing);
        v.title = t(M::DoingTitle);
        v.rows = Action::Install
            .shown()
            .into_iter()
            .map(|s| {
                let st = rows
                    .iter()
                    .find(|(r, _)| *r == s)
                    .map_or(St::Waiting, |(_, st)| st.clone());
                (t(s.label()), st)
            })
            .collect();
        v
    };
    let end = |blocked, left| screen::End {
        failed: false,
        blocked,
        left,
        new_path: true,
    };
    let mut done = view(screen::done_page(
        &dirs(&installed),
        lang,
        Action::Install,
        &end(None, Some(M::LeftModel)),
    ));
    // A warning is not repeated on the last screen: only the one thing left.
    done.rows = vec![(t(M::StSystem), St::Warn(t(M::NoteNoSudoLinger)))];
    let blocked = view(screen::done_page(
        &dirs(&installed),
        lang,
        Action::Install,
        &end(Some(M::LeftJailUserns), None),
    ));
    let mut language = View::new(None);
    language.page = Page::Language { sel: 0 };
    vec![
        ("language", language),
        (
            "found-existing",
            view(screen::found_page(&dirs(&installed), lang)),
        ),
        (
            "progress",
            doing(vec![
                (Step::Folders, St::Done(t(M::NoteCreated))),
                (Step::System, St::Warn(t(M::NoteNoSudo))),
                (Step::Node, St::Working(Some((12_400_000, 30_000_000)))),
            ]),
        ),
        (
            "passphrase",
            view(Page::Secret {
                title: t(M::VaultNewTitle),
                lines: vec![t(M::VaultNewHint)],
                labels: vec![t(M::FieldPass), t(M::FieldAgain)],
                values: vec![
                    SecretValue::new(PASS.into()),
                    SecretValue::new("corr".into()),
                ],
                focus: 1,
                error: Some(t(M::ErrMismatch)),
            }),
        ),
        (
            "model",
            view(Page::Choice {
                title: t(M::ModelTitle),
                lines: vec![t(M::ModelHint)],
                options: vec![
                    t(M::ModelClaude),
                    t(M::ModelApi),
                    t(M::ModelOpencode),
                    t(M::ModelLater),
                ],
                sel: 0,
            }),
        ),
        (
            "sudo",
            view(Page::Choice {
                title: t(M::SudoTitle),
                lines: vec![
                    M::SudoBwrap.fill(lang, &["apt"]),
                    t(M::SudoLinger),
                    t(M::SudoRuns),
                    "  sudo /usr/bin/apt-get -o DPkg::Lock::Timeout=300 update -qq".into(),
                    "  sudo /usr/bin/apt-get -o DPkg::Lock::Timeout=300 install -y -qq bubblewrap"
                        .into(),
                    "  sudo /usr/bin/loginctl enable-linger someone".into(),
                    t(M::SudoProfile),
                    "  sudo /usr/bin/tee /etc/apparmor.d/clio-bwrap".into(),
                    "  sudo /usr/sbin/apparmor_parser -r /etc/apparmor.d/clio-bwrap".into(),
                    t(M::SudoHow),
                ],
                options: vec![t(M::SudoGo), t(M::SudoSkip)],
                sel: 0,
            }),
        ),
        (
            "mcp",
            view(Page::Checks {
                title: t(M::McpTitle),
                lines: vec![
                    t(M::McpHint),
                    String::new(),
                    "Playwright: Un Chromium sin ventana que abre páginas web públicas, las lee y actúa en ellas.".into(),
                    "Notion: El servidor de Notion: busca, lee y edita las páginas y bases de datos compartidas con su integración.".into(),
                ],
                options: vec!["Playwright (un navegador web)".into(), "Notion".into()],
                checked: vec![false, true],
                sel: 1,
            }),
        ),
        (
            "phone",
            view(Page::Choice {
                title: t(M::PhoneTitle),
                lines: vec![t(M::PhoneHint)],
                options: vec![t(M::PhoneYes), t(M::PhoneNo)],
                sel: 0,
            }),
        ),
        (
            "tailscale-sudo",
            view(Page::Choice {
                title: t(M::SudoTitle),
                lines: vec![
                    M::SudoBwrap.fill(lang, &["apt"]),
                    t(M::SudoTailscale),
                    t(M::SudoOperator),
                    t(M::SudoRuns),
                    "  sudo /usr/bin/apt-get -o DPkg::Lock::Timeout=300 update -qq".into(),
                    "  sudo /usr/bin/apt-get -o DPkg::Lock::Timeout=300 install -y -qq bubblewrap"
                        .into(),
                    "  sudo /usr/bin/sh /run/user/1000/clio/tailscale-install.sh".into(),
                    "  sudo /usr/bin/tailscale set --operator=someone".into(),
                    t(M::SudoHow),
                ],
                options: vec![t(M::SudoGo), t(M::SudoSkip)],
                sel: 0,
            }),
        ),
        (
            "tailscale-sign-in",
            link(
                M::TailscaleTitle,
                "https://login.tailscale.com/a/1a2b3c4d5e6f7a",
                M::TailscaleHint,
            ),
        ),
        (
            "tailscale-mac",
            link(
                M::TailscaleMacTitle,
                "https://tailscale.com/download",
                M::TailscaleMacHint,
            ),
        ),
        ("tailscale-allow", link(M::AllowTitle, ALLOW, M::AllowHint)),
        (
            "failed-step",
            doing(vec![
                (Step::Folders, St::Done(t(M::NoteCreated))),
                (Step::System, St::Done(t(M::NoteDone))),
                (
                    Step::Node,
                    St::Failed(
                        M::FailSum.fill(lang, &["node-v22.23.5-linux-arm64.tar.gz"]),
                        t(M::FixSum),
                    ),
                ),
                (Step::Pi, St::Working(None)),
            ]),
        ),
        ("done", done),
        ("blocked", blocked),
    ]
}

fn render(v: &View, t: Theme) -> String {
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| screen::draw(f, v, t)).unwrap();
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..24 {
        let mut skip = 0;
        for x in 0..80 {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let s = buf[(x, y)].symbol();
            skip = crate::cli::tui::text::width(s).saturating_sub(1);
            out.push_str(s);
        }
        out.push('\n');
    }
    out
}

#[test]
fn every_screen_fits_80x24_in_both_languages_and_secrets_are_masked() {
    let home = tempfile::tempdir().unwrap();
    for lang in [Lang::Es, Lang::En] {
        for unicode in [true, false] {
            let t = Theme::decide(true, unicode, "truecolor");
            for (name, v) in states(lang, home.path()) {
                let body = screen::lines(&v, t, 80);
                assert!(body.len() <= 23, "{name} {lang:?}: {} lines", body.len());
                for l in &body {
                    assert!(
                        l.width() <= 80,
                        "{name} {lang:?}: a line is {} wide",
                        l.width()
                    );
                }
                let s = render(&v, t);
                assert!(
                    !s.contains(PASS) && !s.contains("corr "),
                    "{name}: a secret shows\n{s}"
                );
                // The keys are the last line, always in view; the last screen is printed and
                // waits for none.
                let keys = s.lines().nth(23).is_some_and(|k| !k.trim().is_empty());
                assert_eq!(keys, !matches!(name, "done" | "blocked"), "{name}\n{s}");
                if name == "passphrase" {
                    let dots = if unicode { "•" } else { "*" };
                    assert!(s.contains(&dots.repeat(PASS.chars().count())), "{s}");
                }
                if name == "progress" {
                    assert!(s.contains("12/30 MB"), "the download bar: {s}");
                }
            }
        }
    }
}

// The address to open comes with its own code, whole. Without half blocks, in a narrow terminal,
// or for an address whose code is taller than 24 rows leave, the address and the words alone.
#[test]
fn an_address_to_open_comes_with_its_code_only_where_it_fits() {
    let page = |url: &str| {
        let mut v = View::new(Some(Lang::Es));
        v.page = Page::Link(Link {
            title: "Entra".into(),
            url: url.into(),
            hint: "Sigo sola.".into(),
        });
        v
    };
    let shown = |url: &str, unicode: bool, w: usize| {
        let body = screen::lines(&page(url), Theme::decide(true, unicode, "truecolor"), w);
        let said: Vec<String> = body.iter().map(ToString::to_string).collect();
        assert!(said.iter().any(|l| l.contains("Sigo sola.")), "{said:#?}");
        // The code is every span on its own white.
        let white = Some(ratatui::style::Color::Indexed(crate::cli::qr::WHITE));
        let spans = body.iter().flat_map(|l| &l.spans);
        spans
            .filter(|s| s.style.bg == white)
            .map(|s| s.content.to_string())
            .collect::<Vec<_>>()
    };
    let code = shown(ALLOW, true, 80);
    assert!(crate::cli::qr::tests::is_code_of(&code, ALLOW), "{code:#?}");
    assert!(shown(ALLOW, false, 80).is_empty());
    assert!(shown(ALLOW, true, 60).is_empty());
    let long = format!("https://headscale.example.com/register/{}", "a".repeat(64));
    assert!(shown(&long, true, 200).is_empty());
}

#[test]
fn the_screens_speak_the_chosen_language() {
    let home = tempfile::tempdir().unwrap();
    let t = Theme::decide(false, true, "");
    let es: Vec<String> = states(Lang::Es, home.path())
        .iter()
        .map(|(_, v)| render(v, t))
        .collect();
    let en: Vec<String> = states(Lang::En, home.path())
        .iter()
        .map(|(_, v)| render(v, t))
        .collect();
    // The language screen is the same in both: it asks in both.
    assert!(
        es[0].contains("Idioma · Language")
            && es[0].contains("Español")
            && es[0].contains("English")
    );
    for (e, n) in es.iter().zip(&en).skip(1) {
        assert_ne!(e, n);
    }
}

/// `cargo test -p clio-brain --bin clio setup_gallery -- --ignored --nocapture`: every state of the
/// wizard, in both languages, as an 80x24 terminal shows it.
#[test]
#[ignore = "prints the gallery"]
fn setup_gallery() {
    let home = tempfile::tempdir().unwrap();
    let t = Theme::decide(false, true, "");
    for lang in [Lang::Es, Lang::En] {
        for (name, v) in states(lang, home.path()) {
            println!("── {name} · {} {}", lang.code(), "─".repeat(60));
            print!("{}", render(&v, t));
        }
    }
}

// ---- the downloads -----------------------------------------------------------------------------

/// Serves one request over HTTP: the headers say `full` bytes, only `sent` of them come, and the
/// connection closes (a cut download).
fn cut_server(full: usize, sent: usize) -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = l.accept() {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Length: {full}\r\nConnection: close\r\n\r\n"
            );
            let _ = s.write_all(&vec![b'x'; sent]);
        }
    });
    format!("http://127.0.0.1:{port}/file.bin")
}

#[test]
fn a_cut_download_or_a_wrong_checksum_keeps_nothing() {
    let t = tempfile::tempdir().unwrap();
    let to = t.path().join("got");
    let whole = sha(&vec![b'x'; 1000]);
    let e = fetch::get_verified(&cut_server(1000, 300), &to, &whole, &mut |_| {}).unwrap_err();
    // Without curl or wget the download cannot start: nothing either.
    assert!(matches!(e, Fail::Net(_) | Fail::Other(_)), "{e:?}");
    assert!(!to.exists());
    let src = t.path().join("src");
    write(&src, b"what was published");
    let e = fetch::get_verified(
        &src.display().to_string(),
        &to,
        &sha(b"something else"),
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(e, Fail::Sum("src".into()));
    assert!(!to.exists());
    fetch::get_verified(
        &src.display().to_string(),
        &to,
        &sha(b"what was published"),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), b"what was published");
}

#[test]
fn sums_are_read_strictly() {
    let a = "a".repeat(64);
    let sums = format!("{a}  clio-x\n{a} *clio-y\nnot-a-sum  clio-z\n");
    assert_eq!(fetch::sum_in(&sums, "clio-x"), Some(a.clone()));
    assert_eq!(fetch::sum_in(&sums, "clio-y"), Some(a));
    assert_eq!(fetch::sum_in(&sums, "clio-z"), None);
    assert_eq!(fetch::sum_in(&sums, "clio"), None);
}

/// A release folder with `clio-vault` and `clio` for this system; `wrong`: the file whose bytes do
/// not match `SHA256SUMS`.
fn release(dir: &Path, version: &str, wrong: Option<&str>) -> Release {
    let target = fetch::target().unwrap();
    let mut sums = String::new();
    for name in fetch::BINARIES {
        let body = format!("#!/bin/sh\necho {name} {version}\n");
        write(&dir.join(format!("{name}-{target}")), body.as_bytes());
        let listed = if wrong == Some(name) {
            sha(b"other")
        } else {
            sha(body.as_bytes())
        };
        sums.push_str(&format!("{listed}  {name}-{target}\n"));
    }
    write(&dir.join("SHA256SUMS"), sums.as_bytes());
    write(&dir.join("VERSION"), format!("{version}\n").as_bytes());
    Release {
        base: dir.display().to_string(),
        version: version.into(),
    }
}

#[test]
fn both_binaries_are_verified_before_either_is_replaced() {
    if fetch::target().is_none() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let bin = t.path().join("bin");
    write(&bin.join("clio"), b"old clio");
    write(&bin.join("clio-vault"), b"old vault");
    let before = tree(&bin);
    // `clio-vault` is right, `clio` is not: neither is replaced, and nothing is left beside them.
    let rel = release(&t.path().join("r1"), "9.0.0", Some("clio"));
    let e = fetch::install_binaries(&rel, &bin, &mut |_, _| {}).unwrap_err();
    assert!(
        matches!(e, Fail::Sum(ref s) if s.starts_with("clio-")),
        "{e:?}"
    );
    assert_eq!(tree(&bin), before);
    // A release with a file missing: the same.
    let rel = release(&t.path().join("r2"), "9.0.0", None);
    std::fs::remove_file(
        t.path()
            .join("r2")
            .join(format!("clio-{}", fetch::target().unwrap())),
    )
    .unwrap();
    assert!(fetch::install_binaries(&rel, &bin, &mut |_, _| {}).is_err());
    assert_eq!(tree(&bin), before);
    // Both right: both replaced, executable; again, nothing changes.
    let rel = release(&t.path().join("r3"), "9.0.0", None);
    assert!(fetch::install_binaries(&rel, &bin, &mut |_, _| {}).unwrap());
    let after = tree(&bin);
    assert_eq!(after.len(), 2, "{:?}", after.keys());
    assert!(String::from_utf8_lossy(&after[Path::new("clio")]).contains("echo clio 9.0.0"));
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(bin.join("clio"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
    assert!(!fetch::install_binaries(&rel, &bin, &mut |_, _| {}).unwrap());
}

/// A Node archive as nodejs.org publishes it: one top folder with `bin/node`.
fn node_tarball(dir: &Path, version: &str) -> Archive {
    let top = dir.join(format!("node-v{version}"));
    script(&top.join("bin/node"), &format!("echo v{version}"));
    let file = dir.join(format!("node-v{version}.tar.gz"));
    let ok = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&file)
        .arg("-C")
        .arg(dir)
        .arg(format!("node-v{version}"))
        .status()
        .unwrap()
        .success();
    assert!(ok);
    Archive {
        url: file.display().to_string(),
        sha256: sha(&std::fs::read(&file).unwrap()),
        version: version.into(),
        program: None,
    }
}

#[test]
fn the_private_node_is_verified_unpacked_and_swapped_in_once() {
    let t = tempfile::tempdir().unwrap();
    let data = t.path().join("data");
    let mut a = node_tarball(t.path(), "22.23.5");
    let good = a.sha256.clone();
    a.sha256 = sha(b"not it");
    assert!(matches!(
        fetch::install_node(&data, &a, &mut |_| {}),
        Err(Fail::Sum(_))
    ));
    assert!(!fetch::node_dir(&data).exists());
    assert_eq!(
        tree(&data).len(),
        0,
        "nothing left: {:?}",
        tree(&data).keys()
    );
    a.sha256 = good;
    assert_eq!(
        fetch::install_node(&data, &a, &mut |_| {}).unwrap(),
        Some(String::new())
    );
    assert!(fetch::node_dir(&data).join("bin/node").is_file());
    assert_eq!(fetch::node_installed(&data).as_deref(), Some("22.23.5"));
    assert_eq!(fetch::install_node(&data, &a, &mut |_| {}).unwrap(), None);
    // A newer pin replaces it; a broken one leaves the working one.
    let b = node_tarball(t.path(), "22.30.0");
    assert_eq!(
        fetch::install_node(&data, &b, &mut |_| {})
            .unwrap()
            .as_deref(),
        Some("22.23.5")
    );
    let mut c = node_tarball(t.path(), "22.31.0");
    c.url = cut_server(10_000, 10);
    assert!(fetch::install_node(&data, &c, &mut |_| {}).is_err());
    assert_eq!(fetch::node_installed(&data).as_deref(), Some("22.30.0"));
    assert!(!data.join(".node.new").exists() && !data.join(".node.download").exists());
}

/// A clio-memory release folder; returns its pin.
fn memory_release(dir: &Path, version: &str) -> MemoryPin {
    let asset = "clio-memory-test".to_owned();
    let body = format!("#!/bin/sh\necho clio-memory {version}\n");
    write(&dir.join(&asset), body.as_bytes());
    let sums = format!("{}  {asset}\n", sha(body.as_bytes()));
    write(&dir.join("SHA256SUMS"), sums.as_bytes());
    MemoryPin {
        version: version.into(),
        base: dir.display().to_string(),
        sums_sha256: sha(sums.as_bytes()),
        asset,
    }
}

#[test]
fn clio_memory_is_checked_against_its_pinned_sums() {
    let t = tempfile::tempdir().unwrap();
    let bin = t.path().join("bin");
    let mut m = memory_release(&t.path().join("rel"), "0.14.0");
    let good = m.sums_sha256.clone();
    // SHA256SUMS is not the one pinned: nothing.
    m.sums_sha256 = sha(b"other");
    assert!(matches!(
        fetch::install_memory(&bin, &m, &mut |_| {}),
        Err(Fail::Sum(_))
    ));
    assert_eq!(tree(&bin).len(), 0);
    // The binary is not what SHA256SUMS lists: nothing.
    m.sums_sha256 = good;
    let real = std::fs::read(t.path().join("rel/clio-memory-test")).unwrap();
    write(
        &t.path().join("rel/clio-memory-test"),
        b"#!/bin/sh\necho evil\n",
    );
    assert!(matches!(
        fetch::install_memory(&bin, &m, &mut |_| {}),
        Err(Fail::Sum(_))
    ));
    assert_eq!(tree(&bin).len(), 0);
    write(&t.path().join("rel/clio-memory-test"), &real);
    assert_eq!(
        fetch::install_memory(&bin, &m, &mut |_| {}).unwrap(),
        Some(String::new())
    );
    assert_eq!(fetch::memory_installed(&bin).as_deref(), Some("0.14.0"));
    assert_eq!(fetch::install_memory(&bin, &m, &mut |_| {}).unwrap(), None);
    // One the person updated on their own is newer: it stays.
    script(&bin.join("clio-memory"), "echo clio-memory 0.14.0");
    assert_eq!(fetch::install_memory(&bin, &m, &mut |_| {}).unwrap(), None);
    assert_eq!(fetch::memory_installed(&bin).as_deref(), Some("0.14.0"));
}

#[test]
fn the_model_files_are_kept_when_right_and_replaced_only_when_verified() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src/model.onnx");
    write(&src, b"weights");
    let m = fetch::ModelPin {
        dir: ".cache/clio-models/fake".into(),
        files: vec![fetch::ModelFile {
            url: src.display().to_string(),
            name: "model.onnx".into(),
            sha256: sha(b"weights"),
            size: 7,
        }],
        runtime_dir: ".cache/clio-models/onnxruntime".into(),
        runtime: vec![],
    };
    let home = t.path().join("home");
    assert!(fetch::install_model(&home, &m, &mut |_| {}).unwrap());
    assert!(!fetch::install_model(&home, &m, &mut |_| {}).unwrap());
    // A file changed on disk is fetched again; a source that changed does not replace it.
    let file = home.join(".cache/clio-models/fake/model.onnx");
    write(&file, b"tampered");
    write(&src, b"tampered upstream");
    assert!(matches!(
        fetch::install_model(&home, &m, &mut |_| {}),
        Err(Fail::Sum(_))
    ));
    assert_eq!(std::fs::read(&file).unwrap(), b"tampered");
    write(&src, b"weights");
    assert!(fetch::install_model(&home, &m, &mut |_| {}).unwrap());
    assert_eq!(std::fs::read(&file).unwrap(), b"weights");
}

// The runtime comes first: when it cannot be downloaded, no model folder is left (a folder without
// its runtime would fail every time the memory opens it), and the model step ends as a warning.
#[test]
fn a_missing_runtime_leaves_no_model_folder_and_only_warns() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src/model.onnx");
    write(&src, b"weights");
    let m = fetch::ModelPin {
        dir: ".cache/clio-models/granite".into(),
        files: vec![fetch::ModelFile {
            url: src.display().to_string(),
            name: "model.onnx".into(),
            sha256: sha(b"weights"),
            size: 7,
        }],
        runtime_dir: ".cache/clio-models/onnxruntime".into(),
        runtime: vec![fetch::Runtime {
            url: t.path().join("src/gone.tgz").display().to_string(),
            sha256: sha(b"x"),
            into: "cpu".into(),
        }],
    };
    let home = t.path().join("home");
    assert!(fetch::install_model(&home, &m, &mut |_| {}).is_err());
    assert!(!home.join(".cache/clio-models/granite").exists());

    // The memory step: the binary installs, the model is left for later, nothing failed.
    let mem = t.path().join("mem");
    let pin = memory_release(&mem, "0.14.0");
    let mut ui = FakeUi::default();
    let mut r = run_on(&home, fake_sys(&t.path().join("sys")), &mut ui);
    r.pins.memory = Some(pin);
    r.pins.model = Some(m);
    r.all(&[Step::Memory]);
    assert!(!r.failed);
    drop(r);
    assert_eq!(
        ui.rows.get(&0),
        Some(&St::Warn(M::NoteModelLater.get(Lang::En).into()))
    );
    assert!(!home.join(".cache/clio-models/granite").exists());
}

/// A model pin with one local file (`None`: its source is missing) and no runtime.
fn local_model(t: &Path, dir: &str, body: Option<&[u8]>) -> fetch::ModelPin {
    let src = t.join("src").join(dir).join("model.onnx");
    if let Some(b) = body {
        write(&src, b);
    }
    fetch::ModelPin {
        dir: format!(".cache/clio-models/{dir}"),
        files: vec![fetch::ModelFile {
            url: src.display().to_string(),
            name: "model.onnx".into(),
            sha256: sha(body.unwrap_or(b"gone")),
            size: 7,
        }],
        runtime_dir: ".cache/clio-models/onnxruntime".into(),
        runtime: Vec::new(),
    }
}

/// The memory step with these model and judge pins: the row it leaves, and the home.
fn memory_row(t: &Path, model: fetch::ModelPin, judge: fetch::ModelPin) -> Option<St> {
    let home = t.join("home");
    let pin = memory_release(&t.join("mem"), "0.17.0");
    let mut ui = FakeUi::default();
    let mut r = run_on(&home, fake_sys(&t.join("sys")), &mut ui);
    r.pins.memory = Some(pin);
    r.pins.model = Some(model);
    r.pins.judge = Some(judge);
    r.all(&[Step::Memory]);
    assert!(!r.failed);
    drop(r);
    ui.rows.get(&0).cloned()
}

// The judge comes with the memory's model, in the same step; the one before it goes once it is
// in place.
#[test]
fn the_memory_step_brings_the_judge() {
    let t = tempfile::tempdir().unwrap();
    let before = t
        .path()
        .join("home")
        .join(clio_memory::setup::TEMIS_BEFORE_DIR);
    write(&before.join("decisor.int8.onnx"), b"old");
    let model = local_model(t.path(), "granite", Some(b"weights"));
    let judge = local_model(t.path(), "temis", Some(b"verdict"));
    assert!(matches!(
        memory_row(t.path(), model, judge),
        Some(St::Done(_))
    ));
    let home = t.path().join("home");
    assert!(home.join(".cache/clio-models/granite/model.onnx").exists());
    assert!(home.join(".cache/clio-models/temis/model.onnx").exists());
    assert!(!before.exists());
}

// A judge that cannot be downloaded is said and left for the next update; nothing failed.
#[test]
fn a_judge_that_cannot_download_only_warns() {
    let t = tempfile::tempdir().unwrap();
    let model = local_model(t.path(), "granite", Some(b"weights"));
    let judge = local_model(t.path(), "temis", None);
    // The judge before it stays: a failed download never leaves the person with none.
    let before = t
        .path()
        .join("home")
        .join(clio_memory::setup::TEMIS_BEFORE_DIR);
    write(&before.join("decisor.int8.onnx"), b"old");
    assert_eq!(
        memory_row(t.path(), model, judge),
        Some(St::Warn(M::NoteJudgeLater.get(Lang::En).into()))
    );
    assert!(!t.path().join("home/.cache/clio-models/temis").exists());
    assert!(before.join("decisor.int8.onnx").exists());
}

// When neither comes, both are said.
#[test]
fn both_later_are_said() {
    let t = tempfile::tempdir().unwrap();
    let model = local_model(t.path(), "granite", None);
    let judge = local_model(t.path(), "temis", None);
    let want = format!(
        "{}; {}",
        M::NoteModelLater.get(Lang::En),
        M::NoteJudgeLater.get(Lang::En)
    );
    assert_eq!(memory_row(t.path(), model, judge), Some(St::Warn(want)));
}

/// The judge step, run twice, on a home whose config has `jev` (`None`: no such section), with
/// the judge's files all there (`Some(true)`), one missing (`Some(false)`) or no pin at all, the
/// runtime's library there when `library`; and `judge: remote` noted when `remote`. Gives the row
/// (the same both times), the config before and after, and what changed.
fn judge_step(
    jev: Option<serde_json::Value>,
    files: Option<bool>,
    library: bool,
    remote: bool,
) -> (St, serde_json::Value, serde_json::Value, Vec<String>) {
    use super::questions::{self, Record};
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    std::fs::create_dir_all(&d.config).unwrap();
    crate::cli::home::write_default_config(&d).unwrap();
    if let Some(j) = jev {
        crate::cli::connect::edit_section(&d, "jev", true, |m| {
            *m = j.as_object().unwrap().clone();
        })
        .unwrap();
    }
    if remote {
        questions::note(&d, vec![("judge", Record::new("remote"))]);
    }
    let pin = fetch::ModelPin {
        dir: clio_memory::setup::TEMIS.dir.into(),
        files: ["decisor.int8.onnx", "tokenizer.json"]
            .iter()
            .map(|n| fetch::ModelFile {
                url: String::new(),
                name: (*n).into(),
                sha256: String::new(),
                size: 1,
            })
            .collect(),
        runtime_dir: ".cache/clio-models/onnxruntime".into(),
        runtime: Vec::new(),
    };
    let dir = t.path().join(&pin.dir);
    write(&dir.join("decisor.int8.onnx"), b"x");
    if files == Some(true) {
        write(&dir.join("tokenizer.json"), b"x");
    }
    if library {
        write(&clio_memory::setup::runtime_library(t.path()), b"x");
    }
    let cfg = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(d.config_file()).unwrap()).unwrap()
    };
    let before = cfg();
    let mut rows = Vec::new();
    let mut changes = Vec::new();
    for _ in 0..2 {
        let mut ui = FakeUi::default();
        {
            let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
            r.pins.judge = files.map(|_| pin.clone());
            r.all(&[Step::Judge]);
            assert!(!r.failed);
            changes.append(&mut r.changes);
        }
        rows.push(ui.rows[&0].clone());
    }
    assert_eq!(rows[0], rows[1], "a second run said something else");
    (rows.remove(0), before, cfg(), changes)
}

// The judge is local after setup and every update, with no question: where its model is here
// and the person chose nothing else (the retired Temis server is no choice, even where an older
// Clio's flags noted it); a judge turned off, or TypeSafe, stays as it is.
#[test]
fn the_judge_step_turns_local_on_only_where_it_should() {
    use serde_json::json;
    const TEMIS_URL: &str = "https://api.imontes.dev/temis";
    let label = clio_memory::setup::TEMIS_LABEL;
    let en = |m: M| m.get(Lang::En).to_owned();
    let local = M::NoteJudgeLocal.fill(Lang::En, &[label]);
    let now = vec![format!("The judge is now local: {label}")];
    let retired =
        json!({"enabled": true, "base_url": TEMIS_URL, "memory": false, "tool_hints": false});

    // Fresh: turned on, local.
    let (row, _, after, changes) = judge_step(None, Some(true), true, false);
    assert_eq!(row, St::Done(local.clone()));
    assert_eq!(after["jev"]["enabled"], true, "{after}");
    assert_eq!(after["jev"]["local"], true, "{after}");
    assert_eq!(changes, now);
    // The retired Temis server, noted `remote` by an older Clio's flags or not: local, the rest
    // kept, its address too (a Clio 0.12 still running reads `enabled` with no address as
    // TypeSafe; 0.13 ignores it under `local`); said once over two runs.
    for remote in [false, true] {
        let (row, _, after, changes) = judge_step(Some(retired.clone()), Some(true), true, remote);
        assert_eq!(row, St::Done(local.clone()), "remote {remote}");
        assert_eq!(
            after["jev"],
            json!({"enabled": true, "local": true, "base_url": TEMIS_URL, "memory": false, "tool_hints": false}),
            "remote {remote}"
        );
        assert_eq!(changes, now, "remote {remote}");
    }
    // Temis' files without the runtime's library: not a judge yet, nothing switched; one left at
    // the retired server says it needs the local model, also where the platform has none.
    for (jev, files, want) in [
        (None, Some(true), St::Warn(en(M::NoteJudgeLater))),
        (
            Some(retired.clone()),
            Some(true),
            St::Warn(en(M::NoteJudgeRetired)),
        ),
        (
            Some(retired.clone()),
            Some(false),
            St::Warn(en(M::NoteJudgeRetired)),
        ),
        (
            Some(retired.clone()),
            None,
            St::Warn(en(M::NoteJudgeRetired)),
        ),
    ] {
        let (row, before, after, changes) = judge_step(jev.clone(), files, false, true);
        assert_eq!(row, want, "{jev:?} {files:?}");
        assert_eq!(before, after, "{jev:?}");
        assert!(changes.is_empty(), "{jev:?}: {changes:?}");
    }
    // Each of these is left exactly as it was, and nothing is said.
    let same = |jev: Option<serde_json::Value>, files: Option<bool>, remote: bool, want: St| {
        let (row, before, after, changes) = judge_step(jev.clone(), files, true, remote);
        assert_eq!(row, want, "{jev:?}");
        assert_eq!(before, after, "{jev:?}");
        assert!(changes.is_empty(), "{jev:?}: {changes:?}");
    };
    same(
        Some(json!({"enabled": true, "local": true})),
        Some(true),
        false,
        St::Done(local),
    );
    same(
        Some(json!({"enabled": false, "local": true})),
        Some(true),
        false,
        St::Skip(en(M::NoteJudgeOff)),
    );
    same(
        Some(json!({"enabled": true})),
        Some(true),
        false,
        St::Done(en(M::NoteThere)),
    );
    // Turned off on purpose, whatever the address: it stays off.
    for url in [TEMIS_URL, "https://api.typesafe.ai"] {
        same(
            Some(json!({"enabled": false, "base_url": url})),
            Some(true),
            false,
            St::Skip(en(M::NoteJudgeOff)),
        );
    }
    same(None, None, false, St::Skip(en(M::NoteJudgeNoRuntime)));
    same(None, Some(false), false, St::Warn(en(M::NoteJudgeLater)));
}

// A config that does not load is left alone, and the row says why.
#[test]
fn a_config_that_does_not_load_leaves_the_judge_and_says_why() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    write(&d.config_file(), b"{not json");
    let mut ui = FakeUi::default();
    {
        let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        r.all(&[Step::Judge]);
        assert!(!r.failed && r.changes.is_empty());
    }
    assert!(
        matches!(&ui.rows[&0], St::Skip(n) if n.contains("config.json")),
        "{:?}",
        ui.rows
    );
    assert_eq!(std::fs::read(d.config_file()).unwrap(), b"{not json");
}

// The judge has no question: nothing to answer, nothing pending.
#[test]
fn the_judge_is_no_longer_a_question() {
    let ids: Vec<&str> = super::questions::QUESTIONS.iter().map(|q| q.id).collect();
    assert_eq!(
        ids,
        ["vault", "vault.unattended", "claude.own", "model", "mcp"]
    );
}

// Away is always on: neither a fresh install nor an update asks about it, and none waits for it.
#[test]
fn setup_asks_nothing_about_away() {
    use super::questions::{self, Record};
    assert!(questions::QUESTIONS.iter().all(|q| q.id != "away"));
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    assert!(!questions::pending(&d).contains(&"away"));
    // Everything answered: nothing is left to ask, away included.
    let answers: Vec<_> = questions::QUESTIONS
        .iter()
        .map(|q| (q.id, Record::new("later")))
        .collect();
    questions::note(&d, answers);
    assert!(
        questions::pending(&d).iter().all(|id| *id != "away"),
        "{:?}",
        questions::pending(&d)
    );
}

// No systemd user session: the timer is a warning, and its unit files do not stay behind.
// A systemd user timer: Linux only.
#[cfg(target_os = "linux")]
#[test]
fn a_timer_that_cannot_start_only_warns_and_leaves_no_units() {
    let t = tempfile::tempdir().unwrap();
    let sys_dir = t.path().join("sys");
    script(&sys_dir.join("systemctl"), "exit 1");
    let mut ui = FakeUi::default();
    let mut r = run_on(t.path(), fake_sys(&sys_dir), &mut ui);
    r.opts.exe = t.path().join(".local/bin/clio");
    r.all(&[Step::Timer]);
    assert!(!r.failed);
    drop(r);
    assert_eq!(
        ui.rows.get(&0),
        Some(&St::Warn(M::NoteTimerLater.get(Lang::En).into()))
    );
    assert!(
        !t.path()
            .join(".config/systemd/user/clio-services.timer")
            .exists()
    );
}

// The timer the person turned off stays off through an install or an update; one that is simply
// not set up is set up by an update too.
// A systemd user timer: Linux only.
#[cfg(target_os = "linux")]
#[test]
fn the_timer_step_keeps_the_persons_off_and_an_update_sets_up_a_missing_one() {
    for (kept_off, update) in [(true, false), (true, true), (false, true)] {
        let t = tempfile::tempdir().unwrap();
        let sys_dir = t.path().join("sys");
        let log = sys_dir.join("calls.log");
        script(
            &sys_dir.join("systemctl"),
            &format!("echo \"$*\" >> {}\n[ \"$2\" != is-active ]", log.display()),
        );
        if kept_off {
            let d = dirs(t.path());
            std::fs::create_dir_all(d.data.join("services")).unwrap();
            write(&d.data.join("services/timer-off"), b"off");
        }
        let mut ui = FakeUi::default();
        let mut r = run_on(t.path(), fake_sys(&sys_dir), &mut ui);
        r.opts.exe = t.path().join(".local/bin/clio");
        r.opts.update = update;
        r.all(&[Step::Timer]);
        assert!(!r.failed);
        drop(r);
        let units = t.path().join(".config/systemd/user/clio-services.timer");
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        if kept_off {
            assert_eq!(
                ui.rows.get(&0),
                Some(&St::Skip(M::NoteKeptOff.get(Lang::En).into()))
            );
            assert!(!units.exists() && !calls.contains("enable"), "{calls}");
        } else {
            assert_eq!(
                ui.rows.get(&0),
                Some(&St::Done(M::NoteOn.get(Lang::En).into()))
            );
            assert!(
                units.exists() && calls.contains("--user enable --now"),
                "{calls}"
            );
        }
    }
}

// ---- removing ----------------------------------------------------------------------------------

/// An installed home: the person's data (kept by Remove-keeping-data, returned) and Clio's own
/// files.
fn installed(home: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    for (rel, bytes) in [
        // The person's: config, vault, memory, conversations, skills, services, servers.
        (
            ".config/clio/config.json",
            &b"{\"ui\":{\"language\":\"es\"}}"[..],
        ),
        (".config/clio/commands/hola.md", b"hola"),
        (".local/share/clio/vault.bin", b"sealed"),
        (".local/share/clio/memory/clio.db", b"memories"),
        (".local/share/clio/runs/r1/session.jsonl", b"a conversation"),
        (".local/share/clio/pi/sessions/s.jsonl", b"pi conversation"),
        (".local/share/clio/pi/agent/settings.json", b"{}"),
        (".local/share/clio/pi/home/.claude/x", b"login"),
        (".local/share/clio/skills/mine/SKILL.md", b"a skill"),
        (".local/share/clio-skills/mine/SKILL.md", b"a skill"),
        (".local/share/clio/vault.sealed", b"sealed here"),
        (".local/share/clio/services/watch/service.json", b"{}"),
        (".config/clio/mcp.json", b"{}"),
        // The model is kept with the data; the profile is the person's own file.
        (".cache/clio-models/fake/model.onnx", b"weights"),
        (".profile", b"export EDITOR=vi\n"),
    ] {
        write(&home.join(rel), bytes);
    }
    let kept = tree(home);
    // What install.sh added to the profile, as it adds it.
    let mut profile = std::fs::read(home.join(".profile")).unwrap();
    profile.extend_from_slice(
        b"\n# Clio: ~/.local/bin on the PATH\nexport PATH=\"$HOME/.local/bin:$PATH\"\n",
    );
    write(&home.join(".profile"), &profile);
    write(
        &home.join(".zshrc"),
        b"\n# Clio: ~/.local/bin on the PATH\nexport PATH=\"$HOME/.local/bin:$PATH\"\n",
    );
    for (rel, bytes) in [
        (".local/bin/clio", &b"clio"[..]),
        (".local/bin/clio-memory", b"memory binary"),
        (".local/bin/clio-vault", b"vault"),
        (".local/share/clio/node/bin/node", b"node"),
        (".local/share/clio/pi/0.70.0/package.json", b"{}"),
        (".local/share/clio/pi/.install-42/x", b"half"),
        (".local/share/clio/version", b"0.5.0"),
        (".local/share/clio/update.json", b"{}"),
    ] {
        write(&home.join(rel), bytes);
    }
    // The timer's files are a systemd user timer: Linux only.
    for u in ["clio-services.service", "clio-services.timer"]
        .iter()
        .filter(|_| cfg!(target_os = "linux"))
    {
        write(&home.join(".config/systemd/user").join(u), b"[Unit]");
    }
    // The memory's sleep timer `clio memory setup sleep` installed: it runs this `clio`.
    let (at, text) = sleep_timer(home, &home.join(".local/bin/clio"));
    write(&at, text.as_bytes());
    kept
}

/// The memory's sleep timer running `exe`, as clio-memory's library writes it: its file and text.
fn sleep_timer(home: &Path, exe: &Path) -> (PathBuf, String) {
    use clio_memory::setup::{SLEEP_LABEL, SLEEP_UNIT, launchd_plist, sleep_units};
    let args = ["memory", "sleep"];
    if cfg!(target_os = "macos") {
        (
            home.join(format!("Library/LaunchAgents/{SLEEP_LABEL}.plist")),
            launchd_plist(exe, &args),
        )
    } else {
        (
            home.join(format!(".config/systemd/user/{SLEEP_UNIT}.service")),
            sleep_units(exe, &args).0,
        )
    }
}

/// A `clio-memory` that notes each call (its arguments, `CLIO_MEMORY_AS_PERSON` and
/// `CLIO_MEMORY_DATA`) in `log`, then runs `then`.
fn uninstall_double(home: &Path, log: &Path, then: &str) {
    script(
        &home.join(".local/bin/clio-memory"),
        &format!(
            "echo \"$* | ${{CLIO_MEMORY_AS_PERSON:-}} | $CLIO_MEMORY_DATA\" >> '{}'\n{then}",
            log.display()
        ),
    );
}

/// Runs `action`'s steps on an installed home, changed by `prep`, with `systemctl` (a script's
/// body); returns what Remove-keeping-data must keep, the rows, and what clio-memory said.
#[allow(clippy::type_complexity)]
fn remove(
    home: &Path,
    action: Action,
    systemctl: &str,
    prep: &dyn Fn(&Path),
) -> (BTreeMap<PathBuf, Vec<u8>>, BTreeMap<usize, St>, Vec<String>) {
    let kept = installed(home);
    prep(home);
    let d = dirs(home);
    let bin = home.join(".local/bin");
    let sys_dir = home.join("sys");
    script(&sys_dir.join("systemctl"), systemctl);
    let mut ui = FakeUi::default();
    let opts = Opts {
        yes: true,
        bin,
        ..Opts::default()
    };
    let mut r = super::run_with(
        &d,
        Lang::En,
        fake_sys(&sys_dir),
        super::fetch::Pins {
            node: None,
            memory: None,
            model: None,
            judge: None,
            voice: None,
            voice_here: None,
            browser: None,
            tailscale: None,
        },
        opts,
        &mut ui,
    );
    r.all(&action.steps());
    assert!(!r.failed, "{:?}", ui.rows);
    let said = std::mem::take(&mut r.said);
    drop(r);
    std::fs::remove_dir_all(&sys_dir).unwrap();
    (kept, ui.rows, said)
}

// clio-memory takes itself out of the agents and its sleep, as the person: without `--data` here.
#[test]
fn remove_keeping_data_leaves_exactly_the_data() {
    let (t, logs) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let log = logs.path().join("memory.log");
    let (kept, ..) = remove(t.path(), Action::RemoveKeep, "exit 0", &|h| {
        uninstall_double(h, &log, "exit 0");
    });
    assert_eq!(tree(t.path()), kept);
    let data = dirs(t.path()).data.display().to_string();
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        format!("uninstall --yes |  | {data}\n")
    );
}

// Everything of Clio's goes: clio-memory's wiring and memory (`--data`, which only the person may
// ask for), the enabled skills, Clio's sleep timer and the sealed passphrase.
#[test]
fn remove_everything_leaves_only_the_persons_own_files() {
    let (t, logs) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let log = logs.path().join("memory.log");
    let (.., said) = remove(t.path(), Action::RemoveAll, "exit 0", &|h| {
        uninstall_double(
            h,
            &log,
            "echo '3 writes were never uploaded'; echo 'memory deleted' >&2",
        );
    });
    // What clio-memory said is kept for the person, every line.
    assert_eq!(said, ["3 writes were never uploaded", "memory deleted"]);
    let after: Vec<(PathBuf, Vec<u8>)> = tree(t.path()).into_iter().collect();
    assert_eq!(
        after,
        [(PathBuf::from(".profile"), b"export EDITOR=vi\n".to_vec())]
    );
    let data = dirs(t.path()).data.display().to_string();
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        format!("uninstall --yes --data | 1 | {data}\n")
    );
}

// A clio-memory that fails, or is not there, is said in its row; the removal goes on. A sleep
// timer that runs another program is not Clio's to remove.
#[test]
fn a_failing_or_missing_clio_memory_does_not_stop_the_removal() {
    let row = |rows: &BTreeMap<usize, St>| {
        let i = Action::RemoveAll
            .shown()
            .iter()
            .position(|s| matches!(s, Step::RemoveMemory(_)))
            .unwrap();
        rows[&i].clone()
    };
    let (t, logs) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let log = logs.path().join("memory.log");
    let (_, rows, _) = remove(t.path(), Action::RemoveAll, "exit 0", &|h| {
        uninstall_double(h, &log, "echo 'Claude Code: could not write' >&2; exit 1");
    });
    assert!(
        matches!(row(&rows), St::Warn(ref s) if s.contains("could not write")),
        "{rows:?}"
    );
    assert!(!dirs(t.path()).data.exists());

    let t = tempfile::tempdir().unwrap();
    let other = sleep_timer(t.path(), Path::new("/opt/other/clio-memory"));
    let (_, rows, _) = remove(t.path(), Action::RemoveAll, "exit 0", &|h| {
        std::fs::remove_file(h.join(".local/bin/clio-memory")).unwrap();
        let (at, _) = sleep_timer(h, &h.join(".local/bin/clio"));
        std::fs::remove_file(at).unwrap();
        write(&other.0, other.1.as_bytes());
    });
    assert!(
        matches!(row(&rows), St::Warn(ref s) if s.contains("not there")),
        "{rows:?}"
    );
    assert!(!dirs(t.path()).data.exists());
    assert_eq!(std::fs::read_to_string(&other.0).unwrap(), other.1);
}

// The memory's cloud (a Worker and a D1 base on the person's Cloudflare) is never touched: the
// last screen of Remove-everything says how to delete it.
#[test]
fn remove_everything_says_how_to_delete_the_cloud() {
    let t = tempfile::tempdir().unwrap();
    let end = screen::End {
        failed: false,
        blocked: None,
        left: None,
        new_path: false,
    };
    for lang in [Lang::Es, Lang::En] {
        let lines = |a| match screen::done_page(&dirs(t.path()), lang, a, &end) {
            Page::Done { lines, .. } => lines.join("\n"),
            _ => unreachable!(),
        };
        let all = lines(Action::RemoveAll);
        assert!(
            all.contains("wrangler delete clio-memory")
                && all.contains("wrangler d1 delete clio-memory"),
            "{all}"
        );
        assert!(!lines(Action::RemoveKeep).contains("wrangler"));
    }
}

// The passphrase sealed in the Keychain goes with everything else; the Keychain here is a double.
#[cfg(target_os = "macos")]
#[test]
fn remove_everything_forgets_the_keychain_item() {
    let (t, logs) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (bin, log) = (logs.path().join("security"), logs.path().join("log"));
    script(&bin, &format!("cat >> '{}'", log.display()));
    crate::cli::vault_seal::macos::use_double(&bin);
    remove(t.path(), Action::RemoveAll, "exit 0", &|_| {});
    let said = std::fs::read_to_string(&log).unwrap();
    assert!(
        said.contains("delete-generic-password -a clio -s"),
        "{said}"
    );
}

// No user bus: systemd is said in the row, not a failure, and the unit files go anyway.
// A systemd user timer: Linux only.
#[cfg(target_os = "linux")]
#[test]
fn a_timer_systemd_cannot_reach_is_removed_with_a_warning() {
    let t = tempfile::tempdir().unwrap();
    let (_, rows, _) = remove(
        t.path(),
        Action::RemoveAll,
        "echo 'Failed to connect to bus: No such file or directory' >&2; exit 1",
        &|_| {},
    );
    let i = Action::RemoveAll
        .shown()
        .iter()
        .position(|s| *s == Step::RemoveTimer)
        .unwrap();
    assert_eq!(
        rows[&i],
        St::Warn("removed (the system did not answer)".into())
    );
    assert!(
        !t.path()
            .join(".config/systemd/user")
            .join("clio-services.service")
            .exists()
    );
}

#[test]
fn the_steps_of_each_choice() {
    assert_eq!(Action::Install.steps().first(), Some(&Step::Folders));
    // The MCP servers are a row of the install and of an update (which says what is newer).
    for a in [Action::Install, Action::Repair, Action::Update] {
        assert!(a.shown().contains(&Step::Mcp), "{a:?}");
    }
    for a in [Action::Update, Action::RemoveKeep] {
        assert!(!a.steps().contains(&Step::RemoveData), "{a:?}");
    }
    // An update replaces Clio first; it finishes a half-done install (the vault, the model, the
    // judge) but never asks for the system.
    let u = Action::Update.steps();
    assert_eq!(u[0], Step::Binaries);
    for s in [Step::Vault, Step::Model, Step::Judge] {
        assert!(
            u.contains(&s) && Action::Repair.steps().contains(&s),
            "{s:?}"
        );
    }
    for s in [Step::Folders, Step::System] {
        assert!(!u.contains(&s), "{s:?}");
    }
    // The judge right after the model, whose runtime it uses.
    for a in [Action::Install, Action::Update, Action::Repair] {
        let s = a.steps();
        let at = |x: Step| s.iter().position(|y| *y == x).unwrap();
        assert_eq!(at(Step::Judge), at(Step::Model) + 1, "{a:?}");
    }
    assert_eq!(Action::RemoveAll.steps().last(), Some(&Step::RemoveModel));
    assert!(!Action::RemoveKeep.steps().contains(&Step::RemoveModel));
}

// No version noted (a run that did not finish): Repair is the choice offered first.
#[test]
fn an_install_without_its_version_offers_repair_first() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    write(&d.config_file(), b"{}");
    let sel = |d: &Dirs| match screen::found_page(d, Lang::En) {
        Page::Choice { sel, .. } => sel,
        _ => panic!("not the existing-install page"),
    };
    assert_eq!(sel(&d), 1);
    write(&d.data.join("version"), b"0.5.0");
    assert_eq!(sel(&d), 0);
}

// ---- asking first, and the sudo moment ---------------------------------------------------------

fn run_on<'a>(home: &Path, sys: Sys, ui: &'a mut FakeUi) -> super::steps::Run<'a> {
    let opts = Opts {
        bin: home.join(".local/bin"),
        ..Opts::default()
    };
    let pins = super::fetch::Pins {
        node: None,
        memory: None,
        model: None,
        judge: None,
        voice: None,
        voice_here: None,
        browser: None,
        tailscale: None,
    };
    super::run_with(&dirs(home), Lang::En, sys, pins, opts, ui)
}

/// A fake system whose `bwrap` starts only once `ok` (a path) exists, and whose apt-get puts it in
/// place; `tee` and `apparmor_parser` log, `tee` writes what it reads.
fn jail_sys(dir: &Path, ok: &Path, restricted: bool) -> Sys {
    let log = "D=$(dirname \"$0\"); echo \"$(basename \"$0\") $*\" >> \"$D/calls.log\"";
    script(&dir.join("sudo"), &format!("{log}\nexec \"$@\""));
    script(
        &dir.join("apt-get"),
        &format!(
            "{log}\ncase \"$*\" in *install*) printf '#!/bin/sh\\n[ -e {} ]\\n' > \"$D/bwrap\"; chmod +x \"$D/bwrap\";; esac",
            ok.display()
        ),
    );
    script(&dir.join("tee"), &format!("{log}\ncat > \"$1\""));
    script(
        &dir.join("apparmor_parser"),
        &format!("{log}\ntouch {}", ok.display()),
    );
    std::fs::create_dir_all(dir.join("apparmor.d")).unwrap();
    if restricted {
        write(&dir.join("userns_restrict"), b"1\n");
    }
    fake_sys(dir)
}

// Every question is asked before any step runs, the sudo moment last; then the steps ask nothing.
#[test]
fn every_question_comes_before_the_work() {
    let t = tempfile::tempdir().unwrap();
    let sys_dir = t.path().join("sys");
    let ok = t.path().join("ok");
    std::fs::write(&ok, "").unwrap();
    script(&sys_dir.join("systemctl"), "exit 0");
    script(
        &sys_dir.join("loginctl"),
        "D=$(dirname \"$0\"); echo \"loginctl $*\" >> \"$D/calls.log\"",
    );
    let sys = jail_sys(&sys_dir, &ok, false);
    let mut ui = FakeUi {
        answers: [
            Answer::Secret(SecretValue::new(PASS.into())),
            Answer::Choice(3),
            // Nothing ticked: Enter installs no server.
            Answer::Checks(vec![false, false]),
            Answer::Choice(0),
        ]
        .into(),
        ..FakeUi::default()
    };
    {
        let mut r = run_on(t.path(), sys, &mut ui);
        r.ask_all(&Action::Install.steps());
        assert!(r.blocked.is_none());
        assert!(r.answers.mcp.is_empty() && r.answers.packages.is_empty());
    }
    assert!(ui.rows.is_empty(), "a step ran while asking: {:?}", ui.rows);
    let en = |m: M| m.get(Lang::En).to_owned();
    assert_eq!(
        ui.asked,
        [
            en(M::VaultNewTitle),
            en(M::ModelTitle),
            en(M::McpTitle),
            en(M::SudoTitle)
        ]
    );
    // The moment ran right then: bubblewrap installed, lingering on, no profile (not restricted).
    let calls = std::fs::read_to_string(sys_dir.join("calls.log")).unwrap();
    assert!(calls.contains("install -y -qq bubblewrap"), "{calls}");
    assert!(calls.contains("enable-linger someone"), "{calls}");
    assert!(!calls.contains("tee"), "{calls}");
}

// A Claude subscription is a sign-in when the install finishes: no other question, no key; when the
// sign-in cannot happen, the one thing left is choosing the model again, not a command to type.
#[test]
fn claude_sign_in_comes_at_the_end_and_its_failure_points_back_to_the_installer() {
    let t = tempfile::tempdir().unwrap();
    let mut ui = FakeUi {
        answers: [
            Answer::Secret(SecretValue::new(PASS.into())),
            Answer::Choice(0),
        ]
        .into(),
        ..FakeUi::default()
    };
    {
        let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        r.ask_all(&[Step::Vault, Step::Model]);
        assert!(r.answers.sign_in);
        // No Claude Code in this home: the sign-in does not run, the row says later.
        r.answers.sign_in_ready = clio_brain::connector::by_name("claude");
        r.sign_in(&[Step::Model]);
        assert_eq!(r.left, Some(M::LeftModelAgain));
    }
    let en = |m: M| m.get(Lang::En).to_owned();
    assert_eq!(ui.asked, [en(M::VaultNewTitle), en(M::ModelTitle)]);
    assert_eq!(ui.rows[&0], St::Warn(en(M::NoteLater)));
}

// S-97: the person's own Claude Code is one question, before the model's: with a yes the model is not
// asked and Clio thinks with its session; with a no, or none there, it is as before.
#[test]
fn the_persons_own_claude_code_is_one_question() {
    let en = |m: M| m.get(Lang::En).to_owned();
    let asked = |session: bool, answers: &[usize]| {
        let t = tempfile::tempdir().unwrap();
        let c = t.path().join(".claude");
        write(
            &c.join("skills/notes/SKILL.md"),
            b"---\nname: notes\ndescription: Takes notes.\n---\n\nx\n",
        );
        if session {
            let until = crate::cli::now_ms() + 3_600_000;
            let v = serde_json::json!({"claudeAiOauth": {"accessToken": "a", "refreshToken": "r", "expiresAt": until}});
            write(&c.join(".credentials.json"), v.to_string().as_bytes());
        }
        let mut ui = FakeUi {
            answers: std::iter::once(Answer::Secret(SecretValue::new(PASS.into())))
                .chain(answers.iter().map(|n| Answer::Choice(*n)))
                .collect(),
            ..FakeUi::default()
        };
        let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        r.ask_all(&[Step::Vault, Step::Model]);
        let said: Vec<_> = r
            .answers
            .said
            .iter()
            .map(|(id, a)| (*id, a.answer.clone()))
            .collect();
        drop(r);
        (ui.asked[1..].to_vec(), said)
    };
    let own = en(M::OwnClaudeTitleOne);
    let (titles, said) = asked(true, &[0]);
    assert_eq!(titles, std::slice::from_ref(&own));
    assert!(said.contains(&("claude.own", "yes".into())), "{said:?}");
    let (titles, said) = asked(true, &[1, 3]);
    assert_eq!(titles, [own.clone(), en(M::ModelTitle)]);
    assert!(said.contains(&("claude.own", "no".into())), "{said:?}");
    // Skills and no session: they are Clio's, and the model is asked.
    assert_eq!(asked(false, &[0, 3]).0, [own, en(M::ModelTitle)]);
}

// The language screen starts on the saved language, else the locale's.
#[test]
fn the_language_preselected_is_the_saved_one_else_the_locales() {
    let var = |pairs: &'static [(&str, &str)]| {
        move |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    };
    assert_eq!(Lang::from_locale(var(&[("LANG", "es_CO.UTF-8")])), Lang::Es);
    assert_eq!(
        Lang::from_locale(var(&[("LC_MESSAGES", "es_ES")])),
        Lang::Es
    );
    assert_eq!(
        Lang::from_locale(var(&[("LC_ALL", "en_US.UTF-8"), ("LANG", "es_CO.UTF-8")])),
        Lang::En
    );
    assert_eq!(Lang::from_locale(var(&[])), Lang::En);
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    assert_eq!(Lang::saved(&d), None);
    std::fs::create_dir_all(&d.config).unwrap();
    crate::cli::home::write_default_config(&d).unwrap();
    let mut cfg: serde_json::Value =
        serde_json::from_slice(&std::fs::read(d.config_file()).unwrap()).unwrap();
    cfg["ui"]["language"] = "es".into();
    write(&d.config_file(), cfg.to_string().as_bytes());
    assert_eq!(Lang::saved(&d), Some(Lang::Es));
    assert_eq!(Lang::saved_or_env(&d), Lang::Es);
}

// Where the kernel restricts user namespaces and the jail does not start, the AppArmor profile is
// part of the same moment, as fixed text; where the jail already starts, it is never written.
#[test]
fn the_apparmor_profile_is_written_only_when_the_jail_needs_it() {
    let t = tempfile::tempdir().unwrap();
    // Restricted, bwrap missing: installed, still not starting, so the profile goes in.
    let sys_dir = t.path().join("sys");
    let ok = t.path().join("ok");
    let mut ui = FakeUi::default();
    let mut r = run_on(t.path(), jail_sys(&sys_dir, &ok, true), &mut ui);
    r.opts.yes = true;
    r.ask_all(&[Step::System]);
    assert!(r.blocked.is_none());
    let profile = sys_dir.join("apparmor.d/clio-bwrap");
    assert_eq!(
        std::fs::read_to_string(&profile).unwrap(),
        super::BWRAP_PROFILE
    );
    let calls = std::fs::read_to_string(sys_dir.join("calls.log")).unwrap();
    assert!(
        calls.contains("sudo ") && calls.contains("apparmor_parser -r "),
        "{calls}"
    );
    drop(r);

    // Again: the jail starts, so nothing is written or run.
    std::fs::remove_file(sys_dir.join("calls.log")).unwrap();
    let mut r = run_on(t.path(), jail_sys(&sys_dir, &ok, true), &mut ui);
    r.opts.yes = true;
    r.ask_all(&[Step::System]);
    assert!(r.blocked.is_none());
    assert!(!sys_dir.join("calls.log").exists());
    drop(r);

    // The jail still does not start and a profile already names bwrap: none is added, and the
    // last screen says what to ask an administrator for.
    std::fs::remove_file(&ok).unwrap();
    let mut r = run_on(t.path(), jail_sys(&sys_dir, &ok, true), &mut ui);
    r.opts.yes = true;
    r.ask_all(&[Step::System]);
    assert_eq!(r.blocked, Some(M::LeftJailUserns));
    assert!(!sys_dir.join("calls.log").exists());
}

/// A fake Mac: `sandbox-exec` starts when `jail` exists, `xcode-select -p` answers when `tools`
/// does; `sudo`, `apt-get` and `loginctl` only log (none may run).
fn mac_sys(dir: &Path) -> Sys {
    let log = "D=$(dirname \"$0\"); echo \"$(basename \"$0\") $*\" >> \"$D/calls.log\"";
    for p in ["sudo", "apt-get", "loginctl"] {
        script(&dir.join(p), log);
    }
    script(
        &dir.join("sandbox-exec"),
        "[ -e \"$(dirname \"$0\")/jail\" ]",
    );
    script(
        &dir.join("xcode-select"),
        "[ -e \"$(dirname \"$0\")/tools\" ]",
    );
    Sys {
        linux: false,
        ..fake_sys(dir)
    }
}

// A Mac installs nothing and runs no `sudo`: the jail comes with the system. Apple's command line
// tools are what it needs (`xcode-select -p`): without them, or with a jail that does not start,
// the row says what to do and the chat does not open.
#[test]
fn a_mac_runs_no_sudo_and_needs_apples_command_line_tools() {
    let t = tempfile::tempdir().unwrap();
    let sys_dir = t.path().join("sys");
    let system = |r: &mut super::steps::Run<'_>| {
        r.opts.yes = true;
        r.ask_all(&[Step::System]);
        r.all(&[Step::System]);
        r.blocked
    };
    let mut ui = FakeUi::default();
    let blocked = system(&mut run_on(t.path(), mac_sys(&sys_dir), &mut ui));
    assert_eq!(blocked, Some(M::LeftAppleTools));
    assert_eq!(
        ui.rows[&0],
        St::Warn(M::NoteAppleTools.get(Lang::En).into())
    );
    std::fs::write(sys_dir.join("tools"), "").unwrap();
    let blocked = system(&mut run_on(t.path(), mac_sys(&sys_dir), &mut ui));
    assert_eq!(blocked, Some(M::LeftJailMac));
    std::fs::write(sys_dir.join("jail"), "").unwrap();
    let blocked = system(&mut run_on(t.path(), mac_sys(&sys_dir), &mut ui));
    assert_eq!(blocked, None);
    assert_eq!(ui.rows[&0], St::Done(M::NoteMac.get(Lang::En).into()));
    assert!(
        !sys_dir.join("calls.log").exists(),
        "sudo, apt or loginctl ran"
    );
}

// On a Mac the system's programs come from its own folders, never Homebrew's or /usr/local.
#[test]
fn the_system_programs_come_from_the_systems_folders() {
    if super::test_system().is_some() {
        return;
    }
    let sys = Sys::from_env();
    let local = |d: &PathBuf| d.starts_with("/usr/local") || d.starts_with("/opt");
    assert_eq!(sys.dirs.iter().any(local), sys.linux, "{:?}", sys.dirs);
    if !sys.linux {
        assert_eq!(
            sys.dirs,
            ["/usr/sbin", "/usr/bin", "/sbin", "/bin"].map(PathBuf::from)
        );
    }
}

// ---- the MCP catalog ---------------------------------------------------------------------------

// A Mac is offered the catalog too: Playwright needs no system package there.
#[test]
fn a_mac_is_offered_the_catalog_and_playwright_needs_no_package() {
    let t = tempfile::tempdir().unwrap();
    let mut ui = FakeUi {
        answers: [Answer::Checks(vec![true])].into(),
        ..FakeUi::default()
    };
    let mut r = run_on(t.path(), mac_sys(&t.path().join("sys")), &mut ui);
    assert_eq!(r.ask_mcp().as_deref(), Some("playwright"));
    assert_eq!(r.answers.mcp.len(), 1);
    assert!(r.answers.packages.is_empty() && r.answers.mcp_left.is_none());
}

/// A Chromium archive as Playwright publishes it (`chrome-linux/chrome` inside a zip, or with
/// `program` the macOS app's), made with Python's `zipfile`; `None` (the test says it was
/// skipped) without `python3` or `unzip`.
fn chromium_zip(dir: &Path, revision: &str, program: Option<&str>) -> Option<Archive> {
    let path = std::env::var("PATH").unwrap_or_default();
    let have = |p: &str| clio_brain::pi::install::find_in_path(p, &path).is_some();
    if !have("python3") || !have("unzip") {
        eprintln!("SKIPPED (no python3 or unzip here)");
        return None;
    }
    let src = dir.join("src");
    script(
        &src.join("chrome-linux64")
            .join(program.unwrap_or(fetch::CHROME)),
        "echo chromium \"$@\"",
    );
    let file = dir.join("chromium-linux.zip");
    let ok = std::process::Command::new("python3")
        .args(["-I", "-m", "zipfile", "-c"])
        .arg(&file)
        .arg(src.join("chrome-linux64"))
        .status()
        .unwrap()
        .success();
    assert!(ok);
    Some(Archive {
        url: file.display().to_string(),
        sha256: sha(&std::fs::read(&file).unwrap()),
        version: revision.into(),
        program: program.map(str::to_owned),
    })
}

// Clio's Chromium: its archive is verified before anything is unpacked, unpacked beside its place
// with `unzip`, made private and moved in once; a wrong one leaves nothing.
#[test]
fn chromium_is_verified_unpacked_and_moved_in_once() {
    let t = tempfile::tempdir().unwrap();
    let Some(mut a) = chromium_zip(t.path(), "1255", None) else {
        return;
    };
    let data = t.path().join("data");
    let good = a.sha256.clone();
    a.sha256 = sha(b"not it");
    assert!(matches!(
        fetch::install_browser(&data, &a, &mut |_| {}),
        Err(Fail::Sum(_))
    ));
    assert_eq!(tree(&data).len(), 0, "{:?}", tree(&data).keys());
    a.sha256 = good;
    assert!(fetch::install_browser(&data, &a, &mut |_| {}).unwrap());
    let chrome = data.join("browsers/chromium-1255").join(fetch::CHROME);
    let out = std::process::Command::new(&chrome).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "chromium");
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(data.join("browsers/chromium-1255"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0, "private");
    assert!(!fetch::install_browser(&data, &a, &mut |_| {}).unwrap());
    assert!(fetch::missing_libs(&chrome).is_empty());
}

// macOS's Chromium is inside its app (the catalog names the program): `chrome` beside it starts it
// by its real path, with the arguments Playwright gives; a program outside the archive is refused.
#[test]
fn a_chromium_whose_program_is_inside_an_app_gets_a_chrome_that_starts_it() {
    let t = tempfile::tempdir().unwrap();
    let app = "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing";
    let Some(a) = chromium_zip(t.path(), "1255", Some(app)) else {
        return;
    };
    let data = t.path().join("data");
    assert!(fetch::install_browser(&data, &a, &mut |_| {}).unwrap());
    let chrome = data.join("browsers/chromium-1255").join(fetch::CHROME);
    let out = std::process::Command::new(&chrome)
        .args(["--headless", "a b"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "chromium --headless a b",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!fetch::install_browser(&data, &a, &mut |_| {}).unwrap());
    // Outside the archive's folder (`/bin/sh` is there, on any system), and a quote that would
    // end the launcher's.
    let quoted = tempfile::tempdir().unwrap();
    let Some(q) = chromium_zip(quoted.path(), "1255", Some("it's")) else {
        return;
    };
    for (i, bad) in ["/bin/sh", "../outside", "it's"].into_iter().enumerate() {
        let mut b = if bad == "it's" { q.clone() } else { a.clone() };
        b.program = Some(bad.into());
        let data = t.path().join(format!("bad-{i}"));
        assert!(
            fetch::install_browser(&data, &b, &mut |_| {}).is_err(),
            "{bad}"
        );
        assert!(!data.join("browsers/chromium-1255").exists(), "{bad}");
    }
}

// What Chromium lacks becomes the packages of this system's names (Ubuntu 24.04 and Debian 13 took
// the `t64` names); where they are not known, nothing can be installed (`None`), unless nothing
// is missing.
#[test]
fn chromiums_missing_libraries_become_this_systems_packages() {
    // `readelf -d chrome` of the pinned build (the same on both processors), but the C library's
    // own and `libgcc_s`: every one must be in the table, or a missing one is never installed.
    const NEEDED: [&str; 26] = [
        "libX11.so.6",
        "libXcomposite.so.1",
        "libXdamage.so.1",
        "libXext.so.6",
        "libXfixes.so.3",
        "libXrandr.so.2",
        "libasound.so.2",
        "libatk-1.0.so.0",
        "libatk-bridge-2.0.so.0",
        "libatspi.so.0",
        "libcairo.so.2",
        "libcups.so.2",
        "libdbus-1.so.3",
        "libexpat.so.1",
        "libgbm.so.1",
        "libgio-2.0.so.0",
        "libglib-2.0.so.0",
        "libgobject-2.0.so.0",
        "libnspr4.so",
        "libnss3.so",
        "libnssutil3.so",
        "libpango-1.0.so.0",
        "libsmime3.so",
        "libudev.so.1",
        "libxcb.so.1",
        "libxkbcommon.so.0",
    ];
    let mut table: Vec<&str> = fetch::CHROME_LIBS.iter().map(|(so, ..)| *so).collect();
    table.sort_unstable();
    assert_eq!(table, NEEDED);
    let all: String = fetch::CHROME_LIBS
        .iter()
        .map(|(so, ..)| format!("\t{so} (libc6,AArch64) => /lib/{so}\n"))
        .collect();
    let some: String = all
        .lines()
        .filter(|l| !l.contains("libnss3.so ") && !l.contains("libasound.so.2 "))
        .map(|l| format!("{l}\n"))
        .collect();
    let os = |id: &str, v: &str| format!("NAME=x\nID={id}\nVERSION_ID=\"{v}\"\n");
    assert_eq!(fetch::chrome_packages(&all, ""), Some(vec![]));
    for (id, v, sound) in [
        ("ubuntu", "24.04", "libasound2t64"),
        ("ubuntu", "22.04", "libasound2"),
        ("debian", "12", "libasound2"),
        ("debian", "13", "libasound2t64"),
    ] {
        assert_eq!(
            fetch::chrome_packages(&some, &os(id, v)),
            Some(vec!["libnss3".to_owned(), sound.to_owned()]),
            "{id} {v}"
        );
    }
    assert_eq!(fetch::chrome_packages(&some, &os("fedora", "41")), None);
    // Nothing known: every package, once each.
    let every = fetch::chrome_packages("", &os("ubuntu", "24.04")).unwrap();
    assert!(every.contains(&"libglib2.0-0t64".to_owned()));
    assert_eq!(every.iter().filter(|p| *p == "libnss3").count(), 1);
}

// The MCP checklist comes with the other questions, before the sudo moment, nothing ticked; a
// ticked Playwright puts what Chromium lacks (and `unzip`) into that one sudo moment; where those
// packages are not known it is left out, and its row says why, without failing the install.
#[test]
fn the_mcp_checklist_comes_first_and_chromiums_needs_go_into_the_sudo_moment() {
    let t = tempfile::tempdir().unwrap();
    let sys_dir = t.path().join("sys");
    let ok = t.path().join("ok");
    std::fs::write(&ok, "").unwrap();
    let sys = jail_sys(&sys_dir, &ok, false);
    let known: String = fetch::CHROME_LIBS
        .iter()
        .filter(|(so, ..)| *so != "libnss3.so")
        .map(|(so, ..)| format!("\t{so} (libc6) => /lib/{so}\n"))
        .collect();
    write(&sys_dir.join("ldconfig.out"), known.as_bytes());
    script(
        &sys_dir.join("ldconfig"),
        "cat \"$(dirname \"$0\")/ldconfig.out\"",
    );
    write(
        &sys_dir.join("os-release"),
        b"ID=ubuntu\nVERSION_ID=\"24.04\"\n",
    );
    let mut ui = FakeUi {
        answers: [Answer::Checks(vec![true, false]), Answer::Choice(0)].into(),
        ..FakeUi::default()
    };
    {
        let mut r = run_on(t.path(), sys.clone(), &mut ui);
        r.ask_all(&[Step::Mcp, Step::System]);
        assert_eq!(r.answers.mcp.len(), 1);
        assert_eq!(r.answers.mcp[0].0, "playwright");
    }
    let en = |m: M| m.get(Lang::En).to_owned();
    assert_eq!(ui.asked, [en(M::McpTitle), en(M::SudoTitle)]);
    let calls = std::fs::read_to_string(sys_dir.join("calls.log")).unwrap();
    // The browser's packages are their own install, after the jail's.
    let jail = calls.find("install -y -qq bubblewrap\n");
    let browser = calls.find("install -y -qq libnss3 unzip\n");
    assert!(jail.is_some() && browser > jail, "{calls}");
    // Their install fails: Playwright is left out, said on its row, and nothing else stops.
    let apt = std::fs::read_to_string(sys_dir.join("apt-get")).unwrap();
    script(
        &sys_dir.join("apt-get"),
        &apt.replacen('\n', "\ncase \"$*\" in *libnss3*) exit 1;; esac\n", 1)
            .replacen("#!/bin/sh\n", "", 1),
    );
    let mut ui = FakeUi {
        answers: [Answer::Checks(vec![true, false]), Answer::Choice(0)].into(),
        ..FakeUi::default()
    };
    {
        let mut r = run_on(t.path(), sys.clone(), &mut ui);
        r.ask_all(&[Step::Mcp, Step::System]);
        assert!(r.answers.mcp.is_empty(), "{:?}", r.answers.mcp);
        assert!(r.blocked.is_none());
        r.all(&[Step::Mcp]);
        assert!(!r.failed);
    }
    assert_eq!(ui.rows[&0], St::Warn(en(M::NoteMcpLibsFailed)));
    // A system whose package names are not known: Playwright is left out, said on its row.
    write(&sys_dir.join("os-release"), b"ID=fedora\nVERSION_ID=41\n");
    let mut ui = FakeUi {
        answers: [Answer::Checks(vec![true, false])].into(),
        ..FakeUi::default()
    };
    {
        let mut r = run_on(t.path(), sys, &mut ui);
        r.ask_all(&[Step::Mcp]);
        assert!(r.answers.mcp.is_empty() && r.answers.packages.is_empty());
        r.all(&[Step::Mcp]);
        assert!(!r.failed);
    }
    assert_eq!(ui.rows[&0], St::Warn(en(M::NoteMcpNoLibs)));
}

// S-70: the catalog's checklist comes with web search ticked (only it, and only when it is not
// installed at all); a ticked server's token is asked, masked, when the vault lacks it and not at
// all when the vault has it for that server's host; an update the person started offers the
// catalog too (`clio update` never asks: it does not come here).
#[test]
fn web_search_comes_ticked_and_its_token_is_asked_only_when_the_vault_lacks_it() {
    let t = tempfile::tempdir().unwrap();
    let sys = fake_sys(t.path());
    let en = |m: M| m.get(Lang::En).to_owned();
    let token_title = M::McpTokenTitle.fill(Lang::En, &["Web search (Tavily)"]);
    // The setup offers the package entries only (a remote one signs in in the chat).
    let names: Vec<String> = clio_toolhost::catalog::catalog()
        .servers
        .into_iter()
        .filter(|e| e.remote.is_none())
        .map(|e| e.name)
        .collect();
    let ticked: Vec<bool> = names.iter().map(|n| n == "tavily").collect();
    assert_eq!(ticked.iter().filter(|t| **t).count(), 1);
    // No token yet: the tick is web search's, and its token is asked.
    let mut ui = FakeUi {
        answers: [
            Answer::Secret(SecretValue::new(PASS.into())),
            Answer::Checks(ticked.clone()),
            Answer::Secret(SecretValue::new("tvly-made-up-0123456789".into())),
        ]
        .into(),
        ..FakeUi::default()
    };
    {
        let mut r = run_on(t.path(), sys.clone(), &mut ui);
        r.ask_all(&[Step::Vault, Step::Mcp]);
        let got: Vec<_> = r
            .answers
            .mcp
            .iter()
            .map(|(n, v)| (n.as_str(), v.is_some()))
            .collect();
        assert_eq!(got, [("tavily", true)]);
    }
    assert_eq!(ui.checks, std::slice::from_ref(&ticked));
    assert_eq!(
        ui.asked,
        [en(M::VaultNewTitle), en(M::McpTitle), token_title.clone()]
    );
    // The vault has its token, bound to its host: ticked, nothing asked.
    let rt = dirs(t.path()).runtime.unwrap();
    std::fs::create_dir_all(&rt).unwrap();
    let (v, cap) = clio_vault::Vault::init(
        None,
        "correct horse battery staple",
        std::sync::Arc::new(clio_core::SystemClock),
    )
    .unwrap();
    v.put(
        &cap,
        clio_vault::SecretSpec {
            name: "tavily-api-key".into(),
            value: "tvly-made-up-0123456789".into(),
            kind: clio_vault::Kind::ApiKey,
            destinations: vec![clio_vault::Dest::new("mcp", "api.tavily.com")],
            scope: clio_vault::Scope::Personal,
            rotate_every_ms: None,
            expires_at_ms: None,
        },
    )
    .unwrap();
    let (g, p) = (rt.join("vault-gateway.sock"), rt.join("vault-person.sock"));
    clio_vault::server::start(std::sync::Arc::new(v), &g, &p).unwrap();
    let mut ui = FakeUi {
        answers: [
            Answer::Secret(SecretValue::new(PASS.into())),
            Answer::Checks(ticked.clone()),
        ]
        .into(),
        ..FakeUi::default()
    };
    {
        let mut r = run_on(t.path(), sys.clone(), &mut ui);
        r.ask_all(&[Step::Vault, Step::Mcp]);
        let got: Vec<_> = r
            .answers
            .mcp
            .iter()
            .map(|(n, v)| (n.as_str(), v.is_some()))
            .collect();
        assert_eq!(got, [("tavily", false)]);
    }
    assert!(!ui.asked.contains(&token_title), "{:?}", ui.asked);
    // An update the person started offers it as well; once something of that name is
    // installed it is offered unticked.
    let root = crate::cli::mcp_servers::root(&dirs(t.path()));
    std::fs::create_dir_all(root.join("state")).unwrap();
    let st = clio_toolhost::mcp::State {
        name: "tavily".into(),
        package: "tavily-mcp".into(),
        version: "0.0.1".into(),
        entry: "x".into(),
        tree: "t".into(),
        integrity: "sha512-x".into(),
        packages: 1,
        lock: String::new(),
        confirmed: true,
        tools: vec![],
        credential: 0,
        expires_ms: 0,
    };
    clio_toolhost::mcp::save_state(&root, &st).unwrap();
    let mut ui = FakeUi::default();
    {
        let opts = Opts {
            bin: t.path().join(".local/bin"),
            update: true,
            ..Opts::default()
        };
        let pins = super::fetch::Pins {
            node: None,
            memory: None,
            model: None,
            judge: None,
            voice: None,
            voice_here: None,
            browser: None,
            tailscale: None,
        };
        let mut r = super::run_with(&dirs(t.path()), Lang::En, sys, pins, opts, &mut ui);
        r.ask_all(&[Step::Mcp]);
        // What the person ticked there is installed on that update too (one not in the catalog
        // here, so it is only said).
        r.answers.mcp = vec![("not-in-catalog".into(), None)];
        r.all(&[Step::Mcp]);
    }
    assert_eq!(ui.asked, [en(M::McpTitle)]);
    assert_eq!(ui.checks, [vec![false; names.len()]]);
    assert!(
        matches!(&ui.rows[&0], St::Warn(n) if n.contains("not-in-catalog")),
        "{:?}",
        ui.rows
    );
}

// ---- the questions' registry and answers.json ------------------------------------------------

fn offered_names(d: &Dirs) -> Vec<String> {
    crate::cli::mcp_servers::offered(d)
        .into_iter()
        .map(|e| e.name)
        .collect()
}

// What the person answers is noted once, with the version that asked, in a 0600 file; a question
// the person left (Esc, or never asked) is not noted at all.
#[test]
fn what_the_person_answers_is_noted_once_and_a_left_question_is_not() {
    use super::questions;
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    let names = offered_names(&d);
    let mut ui = FakeUi {
        answers: [
            Answer::Secret(SecretValue::new(PASS.into())),
            Answer::Choice(3),
            Answer::Checks(vec![false; names.len()]),
        ]
        .into(),
        ..FakeUi::default()
    };
    {
        let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        r.ask_all(&[Step::Vault, Step::Model, Step::Mcp]);
        r.all(&[]);
    }
    let a = questions::load(&d);
    assert_eq!(a["vault"].answer, "yes");
    assert_eq!(a["model"].answer, "later");
    assert_eq!(a["mcp"].answer, "no");
    assert_eq!(a["mcp"].seen, names);
    assert_eq!(a["vault"].version, env!("CARGO_PKG_VERSION"));
    assert_eq!(crate::cli::mode(&d.data.join("answers.json")), Some(0o600));
    // The vault is still missing (no step ran), but it was answered: nothing is pending.
    assert!(questions::pending(&d).is_empty());
    // Every question left: nothing is noted, not even an empty file.
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    let mut ui = FakeUi::default();
    {
        let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        r.ask_all(&[Step::Vault, Step::Model, Step::Mcp]);
        r.all(&[]);
    }
    assert!(!d.data.join("answers.json").exists());
}

// A question is pending while it was never answered and what it sets up is not done already.
#[test]
fn a_question_is_pending_only_while_it_could_be_asked() {
    use super::questions::{self, Record};
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    let fresh = vec!["vault", "model", "mcp"];
    assert_eq!(questions::pending(&d), fresh);
    // The vault left for later: the model has no vault to keep a key in.
    questions::note(&d, vec![("vault", Record::new("later"))]);
    assert_eq!(questions::pending(&d), &fresh[2..]);
    // A vault already made (not running): nothing to ask for it, nor for what needs it open.
    let t2 = tempfile::tempdir().unwrap();
    let d2 = dirs(t2.path());
    write(&d2.data.join("vault.bin"), b"x");
    assert_eq!(questions::pending(&d2), &fresh[2..]);
    // The catalog: pending while it offers a server the person never saw.
    let names = offered_names(&d);
    assert!(names.len() > 1);
    let seen = |n: usize| Record {
        seen: names[..n].to_vec(),
        ..Record::new("no")
    };
    questions::note(&d, vec![("mcp", seen(names.len() - 1))]);
    assert!(questions::pending(&d).contains(&"mcp"));
    questions::note(&d, vec![("mcp", seen(names.len()))]);
    assert!(questions::pending(&d).is_empty());
    // An answers.json it cannot read counts as none.
    write(&d.data.join("answers.json"), b"{not json");
    assert!(questions::load(&d).is_empty());
    assert_eq!(questions::pending(&d), fresh);
}

// `answers.json` keeps what the guards read (a generated passphrase not yet seen): a file that
// exists and cannot be read is never replaced by a write, whatever notes it.
#[test]
fn an_answers_file_it_cannot_read_is_not_replaced() {
    use super::questions::{self, Record};
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    let file = d.data.join("answers.json");
    write(&file, b"{\"vault.phrase\": {not json");
    questions::note(&d, vec![("first_day", Record::new("done"))]);
    assert_eq!(
        std::fs::read(&file).unwrap(),
        b"{\"vault.phrase\": {not json"
    );
    assert!(!d.data.join("answers.json.tmp").exists());
    let e = questions::try_note(&d, vec![("first_day", Record::new("done"))]).unwrap_err();
    assert!(e.contains("answers.json"), "{e}");
    // A missing file is the normal start, and a readable one is still written.
    std::fs::remove_file(&file).unwrap();
    questions::try_note(&d, vec![("first_day", Record::new("done"))]).unwrap();
    assert_eq!(questions::load(&d)["first_day"].answer, "done");
}

#[test]
fn setup_says_so_when_its_answers_cannot_be_read() {
    let (t, d) = caps_setup("{}");
    let file = d.data.join("answers.json");
    let row = |t: &tempfile::TempDir| {
        let mut ui = FakeUi::default();
        run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui).all(&[Step::Doctor]);
        ui.rows[&0].clone()
    };
    write(&file, b"{not json");
    match row(&t) {
        St::Warn(n) => assert!(n.contains("answers.json cannot be read"), "{n}"),
        other => panic!("{other:?}"),
    }
    std::fs::remove_file(&file).unwrap();
    assert!(
        !matches!(row(&t), St::Warn(_)),
        "a missing file is no warning"
    );
}

// ---- the vault that opens by itself ------------------------------------------------------------

/// A `systemd-creds` that "seals" by keeping its input as it is, for this thread's tests; its
/// arguments go to `creds.log` beside it.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
fn creds_double(dir: &Path) {
    creds_double_with(dir, "cat > \"$3\"", "cat \"$2\"");
}

/// `creds_double` whose `encrypt` and `decrypt` run `enc` and `dec`.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
fn creds_double_with(dir: &Path, enc: &str, dec: &str) {
    let bin = dir.join("systemd-creds");
    script(
        &bin,
        &format!(
            "echo \"$@\" >> \"$(dirname \"$0\")/creds.log\"\nwhile [ $# -gt 0 ]; do case \"$1\" in --version) echo 'systemd 257 (257.1)'; exit 0;; --*) shift;; *) break;; esac; done\ncase \"$1\" in encrypt) {enc};; decrypt) {dec};; *) exit 4;; esac"
        ),
    );
    crate::cli::vault_seal::linux::use_double(&bin);
}

#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
const UNATTENDED: &str = "vault.unattended";

/// An existing vault, and the catalog already seen: the sealing question is the only one pending.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
fn existing_vault(t: &Path) -> Dirs {
    let d = dirs(t);
    write(&d.data.join("vault.bin"), b"not a vault");
    let seen = clio_toolhost::catalog::catalog()
        .servers
        .into_iter()
        .map(|e| e.name)
        .collect();
    super::questions::note(
        &d,
        vec![(
            "mcp",
            super::questions::Record {
                seen,
                ..super::questions::Record::new("no")
            },
        )],
    );
    d
}

// S-80: asked only when it can be answered: a vault, a machine that can seal, nothing sealed yet
// and the question never answered.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn the_unattended_question_is_pending_only_when_it_can_be_answered() {
    use super::questions::{self, Record};
    let pending = |d: &Dirs| questions::pending(d).contains(&UNATTENDED);
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    creds_double(t.path());
    // No vault.
    assert!(!pending(&d));
    write(&d.data.join("vault.bin"), b"x");
    assert!(pending(&d));
    // Already sealed.
    write(&d.vault_sealed(), b"x");
    assert!(!pending(&d));
    std::fs::remove_file(d.vault_sealed()).unwrap();
    assert!(pending(&d));
    // Already answered.
    questions::note(&d, vec![(UNATTENDED, Record::new("no"))]);
    assert!(!pending(&d));
    // A machine that cannot seal (here: no tool at all).
    let t2 = tempfile::tempdir().unwrap();
    let d2 = dirs(t2.path());
    write(&d2.data.join("vault.bin"), b"x");
    crate::cli::vault_seal::linux::use_double(Path::new("/nonexistent/systemd-creds"));
    assert!(!pending(&d2));
}

#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
fn sealing_run<'a>(
    t: &Path,
    ui: &'a mut FakeUi,
    with: impl Fn(&mut Opts),
) -> super::steps::Run<'a> {
    let mut r = run_on(t, fake_sys(&t.join("sys")), ui);
    with(&mut r.opts);
    r
}

// S-80: a new vault's passphrase, just given, is the one sealed: nothing asks for it again.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn yes_seals_with_the_passphrase_just_given() {
    let t = tempfile::tempdir().unwrap();
    creds_double(t.path());
    let mut ui = FakeUi {
        answers: [
            Answer::Secret(SecretValue::new(PASS.into())),
            Answer::Choice(0),
        ]
        .into(),
        ..FakeUi::default()
    };
    let mut r = sealing_run(t.path(), &mut ui, |_| {});
    r.ask_all(&[Step::Vault]);
    let sealed = r.answers.seal.take().map(|p| p.expose().to_owned());
    let said: Vec<_> = r
        .answers
        .said
        .iter()
        .map(|(id, a)| (*id, a.answer.clone()))
        .collect();
    drop(r);
    assert_eq!(sealed.as_deref(), Some(PASS));
    assert_eq!(said, [("vault", "yes".into()), (UNATTENDED, "yes".into())]);
    let en = |m: M| m.get(Lang::En).to_owned();
    assert_eq!(ui.asked, [en(M::VaultNewTitle), en(M::UnattendedTitle)]);
}

// S-80: on `clio update` of an existing vault the passphrase is asked once, with the existing
// vault's words; the vault step then seals only a passphrase that opens the vault.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn an_update_asks_an_existing_vaults_passphrase_once_and_seals_only_what_opens_it() {
    let t = tempfile::tempdir().unwrap();
    creds_double(t.path());
    let d = existing_vault(t.path());
    let mut ui = FakeUi {
        answers: [
            Answer::Choice(0),
            Answer::Secret(SecretValue::new(PASS.into())),
        ]
        .into(),
        ..FakeUi::default()
    };
    let mut r = sealing_run(t.path(), &mut ui, |_| {});
    // Here nothing can start a vault: the passphrase cannot be checked, so nothing is kept to seal.
    assert!(r.ask_pending().iter().all(|s| *s == Step::Vault) && r.answers.seal.is_none());
    drop(r);
    let en = |m: M| m.get(Lang::En).to_owned();
    assert_eq!(ui.asked, [en(M::UnattendedTitle), en(M::VaultOpenTitle)]);
    assert!(!d.vault_sealed().exists());
}

// S-80: the existing vault's passphrase `ask_vault` just checked (`clio setup` again) is the one
// sealed: it is not asked a second time.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn a_passphrase_just_checked_is_not_asked_again() {
    let t = tempfile::tempdir().unwrap();
    creds_double(t.path());
    existing_vault(t.path());
    let mut ui = FakeUi {
        answers: [Answer::Choice(0)].into(),
        ..FakeUi::default()
    };
    let mut r = sealing_run(t.path(), &mut ui, |_| {});
    r.answers.known = Some(SecretValue::new(PASS.into()));
    assert_eq!(r.ask_sealed().as_deref(), Some("yes"));
    assert_eq!(r.answers.seal.take().unwrap().expose(), PASS);
    drop(r);
    assert_eq!(ui.asked, [M::UnattendedTitle.get(Lang::En)]);
}

// S-80: a vault that will fail anyway is not asked to open itself, and a passphrase the question
// does not use (No) is not kept.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn a_failed_vault_is_not_asked_and_an_unused_passphrase_is_dropped() {
    let t = tempfile::tempdir().unwrap();
    creds_double(t.path());
    existing_vault(t.path());
    let mut ui = FakeUi {
        answers: [Answer::Choice(1)].into(),
        ..FakeUi::default()
    };
    let mut r = sealing_run(t.path(), &mut ui, |_| {});
    r.answers.vault = Some(Fail::Other("it failed".into()));
    r.answers.known = Some(SecretValue::new(PASS.into()));
    assert_eq!(r.ask_sealed(), None);
    assert!(r.answers.known.is_none());
    r.answers.vault = None;
    r.answers.known = Some(SecretValue::new(PASS.into()));
    assert_eq!(r.ask_sealed().as_deref(), Some("no"));
    assert!(r.answers.known.is_none() && r.answers.seal.is_none());
    drop(r);
    assert_eq!(ui.asked, [M::UnattendedTitle.get(Lang::En)]);
}

// S-80: No is an answer: noted, nothing sealed, no passphrase asked, never asked again.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn no_is_remembered_and_never_asked_again() {
    use super::questions;
    let t = tempfile::tempdir().unwrap();
    creds_double(t.path());
    let d = existing_vault(t.path());
    let mut ui = FakeUi {
        answers: [Answer::Choice(1)].into(),
        ..FakeUi::default()
    };
    {
        let mut r = sealing_run(t.path(), &mut ui, |_| {});
        assert_eq!(r.ask_pending(), [Step::Vault]);
        r.all(&[Step::Vault]);
    }
    let en = |m: M| m.get(Lang::En).to_owned();
    assert_eq!(ui.asked, [en(M::UnattendedTitle)]);
    assert_eq!(questions::load(&d)[UNATTENDED].answer, "no");
    assert!(!d.vault_sealed().exists());
    assert!(!questions::pending(&d).contains(&UNATTENDED));
}

// S-80: without a terminal nothing is asked and nothing is sealed: the question only counts.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn without_a_terminal_nothing_is_asked_or_sealed() {
    let t = tempfile::tempdir().unwrap();
    creds_double(t.path());
    let d = existing_vault(t.path());
    let mut out = Vec::new();
    super::questions::tell_rest(&d, Lang::En, false, None, &mut out);
    let said = String::from_utf8(out).unwrap();
    assert!(said.contains("There are new questions (1)"), "{said}");
    assert!(!d.vault_sealed().exists());
    assert!(!super::questions::load(&d).contains_key(UNATTENDED));
    // Nor does `--yes` (what the installer is told, not asked): the answer stays pending.
    let mut ui = FakeUi::default();
    let mut r = sealing_run(t.path(), &mut ui, |o| o.yes = true);
    r.ask_all(&[Step::Vault]);
    assert!(r.answers.seal.is_none() && r.answers.said.is_empty());
    drop(r);
    assert!(
        !ui.asked
            .contains(&M::UnattendedTitle.get(Lang::En).to_owned())
    );
}

// S-80: a vault left for later has no passphrase to seal: the question is not asked.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn a_vault_left_for_later_is_not_asked_to_open_itself() {
    let t = tempfile::tempdir().unwrap();
    creds_double(t.path());
    let mut ui = FakeUi {
        answers: [Answer::Secret(SecretValue::new(String::new()))].into(),
        ..FakeUi::default()
    };
    let mut r = sealing_run(t.path(), &mut ui, |_| {});
    r.ask_all(&[Step::Vault]);
    assert!(r.answers.seal.is_none());
    drop(r);
    assert_eq!(ui.asked, [M::VaultNewTitle.get(Lang::En)]);
}

// ---- a new install ---------------------------------------------------------------------------

/// A new install of `home`: install.sh's `--fresh` on a machine with nothing of Clio's.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
fn fresh_run<'a>(home: &Path, sys: Sys, ui: &'a mut FakeUi) -> super::steps::Run<'a> {
    let mut r = run_on(home, sys, ui);
    r.opts.fresh = true;
    r.opts.new_install = true;
    r
}

// A new install asks Clio's one question, the model: the vault's passphrase is generated and
// sealed (nothing asks whether it opens by itself), and there is no catalog checklist. The sudo
// moment stays where it is, asked only when it has commands to run.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn a_fresh_install_asks_only_for_the_model() {
    let en = |m: M| m.get(Lang::En).to_owned();
    // `fake_sys`: no package manager and no sudo, so the moment has nothing to run or ask.
    let t = tempfile::tempdir().unwrap();
    creds_double(t.path());
    let mut ui = FakeUi {
        answers: [Answer::Choice(3)].into(),
        ..FakeUi::default()
    };
    fresh_run(t.path(), fake_sys(&t.path().join("sys")), &mut ui)
        .ask_all(&Action::Install.plan(true));
    assert_eq!(ui.asked, [en(M::ModelTitle)]);
    // `jail_sys` with systemd: bubblewrap to install and lingering to turn on, so the moment asks.
    let t = tempfile::tempdir().unwrap();
    creds_double(t.path());
    let sys_dir = t.path().join("sys");
    let ok = t.path().join("ok");
    std::fs::write(&ok, "").unwrap();
    script(&sys_dir.join("systemctl"), "exit 0");
    script(&sys_dir.join("loginctl"), "exit 0");
    let mut ui = FakeUi {
        // Here, in the terminal (asked where the page can run: there is a service manager).
        answers: [Answer::Choice(1), Answer::Choice(3), Answer::Choice(0)].into(),
        ..FakeUi::default()
    };
    fresh_run(t.path(), jail_sys(&sys_dir, &ok, false), &mut ui)
        .ask_all(&Action::Install.plan(true));
    assert_eq!(
        ui.asked,
        [en(M::WhereTitle), en(M::ModelTitle), en(M::SudoTitle)]
    );
}

// A new install that goes on in the page asks nothing more but the system's: neither the passphrase
// this machine cannot keep by itself nor the model, which the page asks for (`web::api::lacks`).
// Nothing is said to be left, and the first day still waits. A machine that seals makes the vault.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn a_new_install_that_goes_on_in_the_page_leaves_the_rest_to_it() {
    use super::questions;
    let en = |m: M| m.get(Lang::En).to_owned();
    for seals in [false, true] {
        let t = tempfile::tempdir().unwrap();
        if seals {
            creds_double(t.path());
        } else {
            crate::cli::vault_seal::linux::use_double(Path::new("/nonexistent/systemd-creds"));
        }
        let sys_dir = t.path().join("sys");
        std::fs::create_dir_all(&sys_dir).unwrap();
        script(&sys_dir.join("systemctl"), "exit 0");
        let mut ui = FakeUi {
            answers: [Answer::Choice(0)].into(),
            ..FakeUi::default()
        };
        {
            let mut r = fresh_run(t.path(), fake_sys(&sys_dir), &mut ui);
            r.ask_all(&[Step::Vault, Step::Model]);
            assert_eq!(r.answers.pass.is_some(), seals);
            // Nothing can start a vault here: only the one the page asks for is gone through.
            if seals {
                r.answers.pass = None;
            }
            r.all(&[Step::Folders, Step::Vault, Step::Model]);
            assert!(r.page && !r.failed && r.left.is_none());
        }
        assert_eq!(ui.asked, [en(M::WhereTitle)], "seals: {seals}");
        for row in [1, 2] {
            let on_page = matches!(&ui.rows[&row], St::Skip(n) if *n == en(M::NoteOnPage));
            assert!(on_page, "seals: {seals}, {:?}", ui.rows);
        }
        assert_eq!(
            questions::load(&dirs(t.path()))["first_day"].answer,
            "pending"
        );
    }
}

/// The body of a `tailscale` that logs what changes something: nobody is signed in until `up`
/// runs, then it says once where to sign in and, asked again, that the person did.
const TAILSCALE: &str = r#"D=$(dirname "$0")
case "$1" in
status)
  if [ -e "$D/in" ]; then
    echo '{"BackendState":"Running","Self":{"DNSName":"vps.tail1234.ts.net."}}'
  elif [ -e "$D/up.pid" ]; then
    echo '{"BackendState":"NeedsLogin","AuthURL":"https://login.tailscale.com/a/1a2b3c"}'
    touch "$D/in"
  else
    echo '{"BackendState":"NeedsLogin","AuthURL":""}'
  fi ;;
up)
  echo "tailscale $*" >> "$D/calls.log"; echo $$ > "$D/up.pid"
  while :; do sleep 0.05; done ;;
*) echo "tailscale $*" >> "$D/calls.log" ;;
esac"#;

/// A new install of a machine with a service manager and `sudo`, whose person answers `answers`;
/// `installer`: the body of Tailscale's. Gives what ran, the notes, and the screens.
#[cfg(target_os = "linux")]
fn phone_run(
    here: bool,
    installer: &str,
    ui: FakeUi,
) -> (tempfile::TempDir, String, Option<String>, FakeUi) {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("sys");
    let log = "echo \"$(basename \"$0\") $*\" >> \"$(dirname \"$0\")/calls.log\"";
    script(&dir.join("sudo"), &format!("{log}\nexec \"$@\""));
    script(&dir.join("systemctl"), "exit 0");
    std::os::unix::fs::symlink("/bin/sh", dir.join("sh")).unwrap();
    script(&t.path().join("tailscale"), TAILSCALE);
    if here {
        script(&dir.join("tailscale"), TAILSCALE);
    }
    let src = t.path().join("install.sh");
    script(&src, installer);
    let mut ui = ui;
    {
        let mut r = fresh_run(t.path(), fake_sys(&dir), &mut ui);
        r.pins.tailscale = Some(src.display().to_string());
        r.ask_all(&[]);
        r.all(&[Step::Folders]);
        assert!(r.page && !r.failed && r.blocked.is_none());
    }
    // Nothing of Clio's stays running, nor the installer it brought.
    if let Ok(pid) = std::fs::read_to_string(dir.join("up.pid")) {
        assert!(
            !Path::new("/proc").join(pid.trim()).exists(),
            "`up` runs on"
        );
    }
    let d = dirs(t.path());
    assert!(
        !d.runtime
            .as_ref()
            .unwrap()
            .join("tailscale-install.sh")
            .exists()
    );
    let noted = super::questions::load(&d).remove("tailscale");
    let calls = std::fs::read_to_string(dir.join("calls.log")).unwrap_or_default();
    (t, calls, noted.map(|r| r.answer), ui)
}

/// An installer that puts `tailscale` where the setup looks for it (the fake system's folder).
#[cfg(target_os = "linux")]
const INSTALLS: &str =
    r#"H=$(cd "$(dirname "$0")/../.." && pwd); cp "$H/tailscale" "$H/sys/tailscale""#;

// The page on the phone too: a yes installs Tailscale with its own installer and makes the person
// its operator in the one sudo moment, shown before it runs; then the address to sign in at, until
// they are in. One that was there already is only signed in, and is not noted as Clio's.
#[cfg(target_os = "linux")] // no sudo and no installer on a Mac
#[test]
fn a_yes_to_the_phone_installs_tailscale_and_signs_in() {
    let en = |m: M| m.get(Lang::En).to_owned();
    for here in [false, true] {
        let ui = FakeUi {
            // In the page, on the phone too, and the sudo moment.
            answers: [Answer::Choice(0), Answer::Choice(0), Answer::Choice(0)].into(),
            ..FakeUi::default()
        };
        let (t, calls, noted, ui) = phone_run(here, INSTALLS, ui);
        assert_eq!(
            ui.asked,
            [en(M::WhereTitle), en(M::PhoneTitle), en(M::SudoTitle)]
        );
        let sys = t.path().join("sys");
        let installer = t.path().join("run/clio/tailscale-install.sh");
        let (sys, installer) = (sys.display(), installer.display());
        let root = [
            format!("sudo {sys}/sh {installer}"),
            format!("sudo {sys}/tailscale set --operator=someone"),
        ];
        let root = &root[usize::from(here)..];
        let mut want: Vec<String> = root.to_vec();
        want.push("tailscale set --operator=someone".into());
        want.push("tailscale up".into());
        assert_eq!(calls.lines().collect::<Vec<_>>(), want);
        // Every command was on the screen, with what it is for.
        let Some(Ask::Choice { lines, .. }) = ui.qs.last() else {
            panic!("{:?}", ui.qs)
        };
        for c in root {
            assert!(lines.contains(&format!("  {c}")), "{lines:#?}");
        }
        assert_eq!(lines.contains(&en(M::SudoTailscale)), !here);
        assert!(lines.contains(&en(M::SudoOperator)));
        assert_eq!(ui.links.len(), 1);
        assert_eq!(ui.links[0].url, "https://login.tailscale.com/a/1a2b3c");
        assert!(
            matches!(&ui.added[..], [(l, St::Done(n))] if l == "Tailscale" && *n == en(M::NoteConnected)),
            "{:?}",
            ui.added
        );
        let answer = if here { "yes" } else { "installed" };
        assert_eq!(noted.as_deref(), Some(answer));
        assert_eq!(
            super::questions::installed_tailscale(&dirs(t.path())),
            !here
        );
    }
}

// "Not now" runs nothing and is noted; so is a page left at the sign-in, whose row says later; a
// "no" to the sudo moment and an installer that fails are said in the row. The install goes on.
#[cfg(target_os = "linux")] // no sudo and no installer on a Mac
#[test]
fn without_tailscale_the_install_goes_on() {
    let en = |m: M| m.get(Lang::En).to_owned();
    let ui = |answers: &[usize], leaves: bool| FakeUi {
        answers: answers.iter().map(|a| Answer::Choice(*a)).collect(),
        leaves,
        ..FakeUi::default()
    };
    let (_t, calls, noted, not_now) = phone_run(false, INSTALLS, ui(&[0, 1], false));
    assert_eq!((calls.as_str(), noted.as_deref()), ("", Some("later")));
    assert!(not_now.links.is_empty() && not_now.added.is_empty());

    let row = |ui: &FakeUi| match &ui.added[..] {
        [(l, St::Warn(n))] if l == "Tailscale" => n.clone(),
        o => panic!("{o:?}"),
    };
    let (_t, _, noted, left) = phone_run(false, INSTALLS, ui(&[0, 0, 0], true));
    assert_eq!((row(&left), left.links.len()), (en(M::NoteLater), 1));
    assert_eq!(noted.as_deref(), Some("installed"));

    let (_t, calls, _, no_sudo) = phone_run(false, INSTALLS, ui(&[0, 0, 1], false));
    assert_eq!((calls.as_str(), row(&no_sudo)), ("", en(M::NoteSkipped)));

    let (_t, calls, noted, broken) = phone_run(false, "exit 1", ui(&[0, 0, 0], false));
    assert!(row(&broken).contains("tailscale-install.sh"));
    assert!(!calls.contains("operator") && broken.links.is_empty());
    assert_eq!(noted.as_deref(), Some("yes"));
}

// The phone is asked about only where it is a real question: not with Tailscale connected, nor for
// a person with no `sudo`, who is told what to ask for; nor when they go on in the terminal.
#[test]
fn the_phone_is_asked_about_only_when_tailscale_is_missing() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("sys");
    let asks = |page: bool| {
        let mut ui = FakeUi {
            answers: [Answer::Choice(1)].into(),
            ..FakeUi::default()
        };
        let mut r = run_on(t.path(), fake_sys(&dir), &mut ui);
        r.page = page;
        r.ask_all(&[]);
        drop(r);
        (ui.asked.len(), ui.added.len())
    };
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(asks(true), (0, 1), "no sudo");
    script(&dir.join("sudo"), "exit 1");
    assert_eq!(asks(true), (1, 0));
    assert_eq!(asks(false), (0, 0), "in the terminal");
    script(&dir.join("tailscale"), TAILSCALE);
    assert_eq!(asks(true), (1, 0), "not signed in");
    write(&dir.join("in"), b"");
    assert_eq!(asks(true), (0, 0), "connected");
}

// On a Mac nothing is installed for the person and nothing runs as root: where Tailscale's app is,
// and the setup goes on once its command says it is connected.
#[test]
fn on_a_mac_the_person_installs_tailscales_app() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("sys");
    let sys = mac_sys(&dir);
    let there = dir.join("tailscale");
    let app = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let new = there.with_extension("new");
        script(&new, TAILSCALE);
        write(&there.with_file_name("in"), b"");
        std::fs::rename(new, there).unwrap();
    });
    let mut ui = FakeUi {
        answers: [Answer::Choice(0)].into(),
        ..FakeUi::default()
    };
    let mut r = run_on(t.path(), sys, &mut ui);
    r.page = true;
    r.ask_all(&[]);
    drop(r);
    app.join().unwrap();
    assert_eq!(ui.asked, [M::PhoneTitle.get(Lang::En)]);
    assert_eq!(ui.links[0].url, "https://tailscale.com/download");
    assert!(
        matches!(&ui.added[..], [(_, St::Done(_))]),
        "{:?}",
        ui.added
    );
    assert!(!dir.join("calls.log").exists(), "something ran as root");
}

// S-80: a new install's passphrase is generated, sealed to this machine and read back before any
// vault is made with it; the vault step makes the vault with it. It never goes through a question,
// a row, the answers or the tool's arguments.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn a_fresh_install_seals_a_generated_phrase() {
    use super::questions;
    let t = tempfile::tempdir().unwrap();
    creds_double(t.path());
    let d = dirs(t.path());
    let mut ui = FakeUi {
        answers: [Answer::Choice(3)].into(),
        ..FakeUi::default()
    };
    let kept;
    {
        let mut r = fresh_run(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        r.ask_all(&[Step::Vault, Step::Model]);
        // Sealed already: the vault step has nothing to seal.
        assert!(r.answers.seal.is_none());
        kept = r.answers.pass.as_ref().map(|p| p.expose().to_owned());
        r.all(&[]);
    }
    // The double seals by keeping its input: what it holds is the phrase.
    let phrase = std::fs::read_to_string(d.vault_sealed()).unwrap();
    assert_eq!(phrase.len(), 43);
    assert!(kept.as_deref() == Some(phrase.as_str()), "not the vault's");
    assert_eq!(crate::cli::mode(&d.vault_sealed()), Some(0o600));
    let a = questions::load(&d);
    assert_eq!(a["vault"].answer, "yes");
    assert_eq!(a["vault.unattended"].answer, "yes");
    assert_eq!(a["vault.phrase"].answer, "generated");
    assert!(!ui.asked.iter().any(|q| q.contains(&phrase)));
    assert!(!format!("{:?}", ui.rows).contains(&phrase));
    // No other file has it: not the answers, not the tool's arguments (`creds.log`).
    let sealed = d.vault_sealed();
    let sealed = sealed.strip_prefix(t.path()).unwrap();
    let files = tree(t.path());
    assert!(files.contains_key(Path::new("creds.log")));
    for (p, bytes) in files {
        assert!(
            p == sealed || !String::from_utf8_lossy(&bytes).contains(&phrase),
            "{}",
            p.display()
        );
    }
}

// Review focus 1: a machine that cannot seal (no tool), or whose seal does not give the phrase
// back, asks for the passphrase as today, and nothing is left sealed that no vault opens with.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn without_sealing_a_fresh_install_asks_for_the_phrase_as_before() {
    use super::questions;
    let en = |m: M| m.get(Lang::En).to_owned();
    let pass = || Answer::Secret(SecretValue::new(PASS.into()));
    let ask = |home: &Path, answers: Vec<Answer>| {
        let mut ui = FakeUi {
            answers: answers.into(),
            ..FakeUi::default()
        };
        let kept;
        {
            let mut r = fresh_run(home, fake_sys(&home.join("sys")), &mut ui);
            r.ask_all(&[Step::Vault, Step::Model]);
            kept = r.answers.pass.as_ref().map(|p| p.expose().to_owned());
            r.all(&[]);
        }
        let d = dirs(home);
        assert!(!d.vault_sealed().exists());
        assert!(!questions::load(&d).contains_key("vault.phrase"));
        assert_eq!(kept.as_deref(), Some(PASS));
        ui.asked
    };
    let t = tempfile::tempdir().unwrap();
    crate::cli::vault_seal::linux::use_double(Path::new("/nonexistent/systemd-creds"));
    assert_eq!(
        ask(t.path(), vec![pass(), Answer::Choice(3)]),
        [en(M::VaultNewTitle), en(M::ModelTitle)]
    );
    // A tool that is there but does not encrypt, and one that opens to something else: the
    // passphrase is the person's, and whether it opens by itself is asked as for any vault.
    for (enc, dec) in [("exit 1", "cat \"$2\""), ("cat > \"$3\"", "echo other")] {
        let t = tempfile::tempdir().unwrap();
        creds_double_with(t.path(), enc, dec);
        assert_eq!(
            ask(t.path(), vec![pass(), Answer::Choice(1), Answer::Choice(3)]),
            [
                en(M::VaultNewTitle),
                en(M::UnattendedTitle),
                en(M::ModelTitle)
            ],
            "{enc} / {dec}"
        );
    }
}

// B1: the vault could not be made with the generated phrase: the seal opens nothing, so it goes,
// and nothing says the phrase was generated (the next run asks as today). Once a vault file was
// made with it, the seal is its only copy and stays.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn a_generated_phrase_whose_vault_was_not_made_is_not_kept() {
    use super::questions;
    for made in [false, true] {
        let t = tempfile::tempdir().unwrap();
        creds_double(t.path());
        let d = dirs(t.path());
        let mut ui = FakeUi::default();
        {
            let mut r = fresh_run(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
            r.ask_all(&[Step::Vault]);
            assert!(d.vault_sealed().exists());
            if made {
                write(&d.data.join("vault.bin"), b"made with it");
            }
            // Nothing can start a vault here.
            r.all(&[Step::Vault]);
            assert!(r.failed);
        }
        let a = questions::load(&d);
        assert_eq!(d.vault_sealed().exists(), made);
        assert_eq!(a.contains_key("vault.phrase"), made, "{a:?}");
        assert!(!a.contains_key("vault") && !a.contains_key("vault.unattended"));
    }
}

// A new install notes what it decided for the person: the catalog for later (every package server
// seen, so `clio update` does not bring the checklist back), the vault, the first day pending; no
// away or connectors question. The chat's one-time lines about going on alone and reading
// connected apps are not said above the first conversation, which says them itself. An ordinary
// install notes and marks none of it.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn a_fresh_install_notes_only_what_it_decided() {
    use super::questions;
    let run = |new: bool| {
        let t = tempfile::tempdir().unwrap();
        creds_double(t.path());
        let mut ui = FakeUi {
            answers: [Answer::Choice(3)].into(),
            ..FakeUi::default()
        };
        {
            let mut r = fresh_run(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
            r.opts.new_install = new;
            r.ask_all(&[Step::Folders, Step::Vault, Step::Model]);
            r.all(&[Step::Folders]);
            assert!(!r.failed);
        }
        t
    };
    let t = run(true);
    let d = dirs(t.path());
    let a = questions::load(&d);
    assert_eq!(
        a.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "first_day",
            "mcp",
            "model",
            "vault",
            "vault.phrase",
            "vault.unattended"
        ]
    );
    assert_eq!(a["first_day"].answer, "pending");
    assert_eq!(a["mcp"].answer, "later");
    let packages: Vec<String> = clio_toolhost::catalog::catalog()
        .servers
        .into_iter()
        .filter(|e| e.remote.is_none())
        .map(|e| e.name)
        .collect();
    assert_eq!(a["mcp"].seen, packages);
    assert!(
        questions::pending(&d).is_empty(),
        "{:?}",
        questions::pending(&d)
    );
    let told = d.data.join("away/told");
    assert_eq!(crate::cli::mode(&told), Some(0o600));
    assert_eq!(crate::cli::away::take_told(&d), None);
    let migrated = crate::cli::round::root(&d).join(crate::cli::round::MIGRATED);
    assert_eq!(std::fs::read_to_string(migrated).unwrap(), "none");
    // An ordinary install (`--fresh` too: install.sh says it on every run).
    let t = run(false);
    let d = dirs(t.path());
    let a = questions::load(&d);
    assert!(
        !a.contains_key("first_day") && !a.contains_key("vault.phrase") && !a.contains_key("mcp"),
        "{a:?}"
    );
    assert!(!d.data.join("away/told").exists() && !d.vault_sealed().exists());
}

// A new install's plan has no catalog step (no server is installed: the first conversation offers
// them) and keeps the bridge; every other plan is as it was.
#[test]
fn a_fresh_install_installs_no_mcp_server_and_keeps_the_bridge() {
    let new = Action::Install.plan(true);
    assert!(!new.contains(&Step::Mcp) && new.contains(&Step::Bridge));
    let mut all = Action::Install.steps();
    all.retain(|s| *s != Step::Mcp);
    assert_eq!(new, all);
    for a in [Action::Install, Action::Update, Action::Repair] {
        assert_eq!(a.plan(false), a.steps());
    }
}

// Review focus 5: `--fresh` over an existing install (a config, or a data folder) is not a new
// install: nothing is generated or noted for it, and what was answered stays as it was.
#[cfg(target_os = "linux")] // the seal's double is `systemd-creds`
#[test]
fn fresh_over_an_existing_install_overwrites_no_answer() {
    use super::questions::{self, Record};
    let t = tempfile::tempdir().unwrap();
    creds_double(t.path());
    let sys = fake_sys(&t.path().join("sys"));
    let d = dirs(t.path());
    let fresh = Opts {
        fresh: true,
        ..Opts::default()
    };
    assert!(screen::new_install(&d, &fresh));
    assert!(!screen::new_install(&d, &Opts::default()));
    let t2 = tempfile::tempdir().unwrap();
    write(&dirs(t2.path()).config_file(), b"{}");
    assert!(!screen::new_install(&dirs(t2.path()), &fresh));
    std::fs::create_dir_all(&d.data).unwrap();
    questions::note(
        &d,
        vec![(UNATTENDED, Record::new("no")), ("mcp", Record::new("no"))],
    );
    assert!(!screen::new_install(&d, &fresh));
    let before = std::fs::read(d.data.join("answers.json")).unwrap();
    let mut ui = FakeUi::default();
    {
        let mut r = run_on(t.path(), sys.clone(), &mut ui);
        r.opts.fresh = true;
        r.opts.new_install = screen::new_install(&d, &r.opts);
        r.ask_all(&[Step::Folders, Step::Vault, Step::Model]);
        r.all(&[Step::Folders]);
    }
    assert_eq!(std::fs::read(d.data.join("answers.json")).unwrap(), before);
    assert!(!d.vault_sealed().exists() && !d.data.join("away/told").exists());
}

// A new install that ends well opens the chat by itself, even with a line to say (it stays printed
// above); one that failed or cannot start, and any other run, just ends.
#[test]
fn a_new_install_opens_the_chat_and_nothing_waits_for_a_key_at_the_end() {
    let end = |failed, blocked, left, new_path| screen::End {
        failed,
        blocked,
        left,
        new_path,
    };
    for e in [
        end(false, None, None, false),
        end(false, None, Some(M::LeftModel), false),
        end(false, None, None, true),
    ] {
        assert!(screen::opens_chat(true, &e));
        assert!(!screen::opens_chat(false, &e));
    }
    assert!(!screen::opens_chat(true, &end(true, None, None, false)));
    assert!(!screen::opens_chat(
        true,
        &end(false, Some(M::LeftJailBwrap), None, false)
    ));
}

// A new install shows no page before the work: nothing waits for a key but the questions.
#[test]
fn a_new_install_starts_with_no_page_to_pass() {
    let t = tempfile::tempdir().unwrap();
    let mut ui = FakeUi::default();
    let a = screen::choose(&mut ui, &dirs(t.path()), Lang::En, false);
    assert_eq!(a, Some(Action::Install));
    assert!(
        ui.shown.is_empty() && ui.waited.is_empty(),
        "{:?}",
        ui.shown
    );
}

// Tailscale later, on an installation that is there: one more choice, which touches no chat's files
// and so waits for none to close.
#[test]
fn the_phone_is_a_choice_of_an_existing_install() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    write(&d.config_file(), b"{}");
    let lock = d.runs.join("r1/session.lock");
    write(&lock, b"");
    let held = std::fs::File::open(&lock).unwrap();
    assert!(crate::cli::lock_now(&held));
    let Page::Choice {
        title,
        lines,
        options,
        ..
    } = screen::found_page(&d, Lang::En)
    else {
        panic!("not a choice")
    };
    let sel = options
        .iter()
        .position(|o| o == M::Phone.get(Lang::En))
        .unwrap();
    let mut ui = FakeUi {
        pages: [Page::Choice {
            title,
            lines,
            options,
            sel,
        }]
        .into(),
        ..FakeUi::default()
    };
    let a = screen::choose(&mut ui, &d, Lang::En, false);
    assert_eq!(a, Some(Action::Phone));
    assert!(ui.waited.is_empty() && a.unwrap().steps().is_empty());
}

// An existing install asks what to do (a real choice); an open chat is then waited for with no key
// to press, and the run goes on by itself once the chat closes.
#[test]
fn an_open_chat_is_waited_for_by_itself() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    write(&d.config_file(), b"{}");
    write(&d.data.join("version"), b"0.5.0");
    let lock = d.runs.join("r1/session.lock");
    write(&lock, b"");
    let held = std::fs::File::open(&lock).unwrap();
    assert!(crate::cli::lock_now(&held));
    let closes = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(held);
    });
    let mut ui = FakeUi {
        pages: [screen::found_page(&d, Lang::En)].into(),
        ..FakeUi::default()
    };
    let t0 = std::time::Instant::now();
    let a = screen::choose(&mut ui, &d, Lang::En, false);
    // Not before the chat closed.
    assert!(t0.elapsed() >= std::time::Duration::from_millis(300));
    closes.join().unwrap();
    assert_eq!(a, Some(Action::Update));
    let en = |m: M| m.get(Lang::En).to_owned();
    assert_eq!(ui.shown, [M::FoundInstalled.fill(Lang::En, &["0.5.0"])]);
    assert_eq!(ui.waited, [en(M::ChatOpenTitle)]);
}

// A server seen once stays seen: installed (so no longer offered) and answered again, it is still
// in `seen`, and removing it later does not ask about it again.
#[test]
fn a_catalog_server_once_seen_stays_seen_after_it_is_installed() {
    use super::questions;
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    let names = offered_names(&d);
    let ask = |ticks: usize| {
        let mut ui = FakeUi {
            answers: [Answer::Checks(vec![false; ticks])].into(),
            ..FakeUi::default()
        };
        let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        r.ask_all(&[Step::Mcp]);
        r.all(&[]);
    };
    ask(names.len());
    // Web search installed as the catalog has it: no longer offered.
    let root = crate::cli::mcp_servers::root(&d);
    let e = clio_toolhost::catalog::entry("tavily").unwrap();
    let mf = clio_toolhost::catalog::manifest(&e, &root);
    write(
        &root
            .join("versions/tavily/1")
            .join(clio_toolhost::mcp::MANIFEST),
        clio_toolhost::mcp::compose(&mf).as_bytes(),
    );
    write(
        &root.join("records/tavily.json"),
        serde_json::json!({"name": "tavily", "description": mf.description, "enabled": true,
            "current": 1, "versions": [{"n": 1, "sha256": "x", "at_ms": 1, "by": "person",
            "verdict": "approved"}]})
        .to_string()
        .as_bytes(),
    );
    assert!(!offered_names(&d).contains(&"tavily".to_owned()));
    ask(names.len() - 1);
    let seen = &questions::load(&d)["mcp"].seen;
    assert!(seen.contains(&"tavily".to_owned()), "{seen:?}");
    assert!(names.iter().all(|n| seen.contains(n)), "{seen:?}");
}

// An answer whose step then failed is not noted (it is asked again); the others are.
#[test]
fn an_answer_whose_step_failed_is_not_noted() {
    use super::questions;
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    // The runtime folder is a file: the new vault cannot start.
    write(d.runtime.as_ref().unwrap(), b"");
    let mut ui = FakeUi {
        answers: [
            Answer::Secret(SecretValue::new(PASS.into())),
            Answer::Choice(3),
        ]
        .into(),
        ..FakeUi::default()
    };
    {
        let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        r.ask_all(&[Step::Vault, Step::Model]);
        r.all(&[Step::Vault, Step::Model]);
        assert!(r.failed);
    }
    assert!(matches!(ui.rows[&0], St::Failed(..)), "{:?}", ui.rows);
    let a = questions::load(&d);
    assert!(!a.contains_key("vault"), "{a:?}");
    assert_eq!(a["model"].answer, "later");
    assert!(questions::pending(&d).contains(&"vault"));
}

#[test]
fn a_line_answers_a_choice_or_a_checklist() {
    let choice = Ask::Choice {
        title: "t".into(),
        lines: vec![],
        options: vec!["a".into(), "b".into(), "c".into()],
        default: 1,
    };
    assert!(matches!(
        super::line_answer(&choice, ""),
        Some(Answer::Choice(1))
    ));
    assert!(matches!(
        super::line_answer(&choice, " 3 "),
        Some(Answer::Choice(2))
    ));
    assert!(
        super::line_answer(&choice, "4").is_none() && super::line_answer(&choice, "x").is_none()
    );
    let checks = Ask::Checks {
        title: "t".into(),
        lines: vec![],
        options: vec!["a".into(), "b".into(), "c".into()],
        checked: vec![true, false, false],
    };
    assert!(
        matches!(super::line_answer(&checks, ""), Some(Answer::Checks(v)) if v == [true, false, false])
    );
    assert!(
        matches!(super::line_answer(&checks, "0"), Some(Answer::Checks(v)) if v == [false, false, false])
    );
    assert!(
        matches!(super::line_answer(&checks, "2, 3"), Some(Answer::Checks(v)) if v == [false, true, true])
    );
    assert!(super::line_answer(&checks, "9").is_none());
    assert!(
        super::line_answer(&checks, "0 1").is_none() && super::line_answer(&checks, ",").is_none()
    );
    assert!(super::line_answer(&checks, " , ").is_none());
    assert!(super::line_answer(&choice, "0").is_none());
}

#[test]
fn a_piece_is_counted_by_its_ids_and_asked_as_the_person() {
    use super::questions::{ask_pieces, count_pieces};
    let home = tempfile::tempdir().unwrap();
    let d = dirs(home.path());
    // no binary: nothing counted, nothing run
    assert_eq!(count_pieces(&d), 0);
    ask_pieces(&d, Lang::En, &mut FakeUi::default());
    let bin = home.path().join(".local/bin");
    let log = bin.join("calls.log");
    assert!(!log.exists());

    script(
        &bin.join("clio-memory"),
        r#"echo "$* $CLIO_MEMORY_DATA ${CLIO_MEMORY_AS_PERSON:-}" >> "$(dirname "$0")/calls.log"
[ -f "$(dirname "$0")/fail" ] && exit 2
case "$2" in --pending) printf 'memory.cloud\nnot an id!\n\nother.one\n';; esac"#,
    );
    let data = d.data.display().to_string();
    assert_eq!(count_pieces(&d), 2);
    ask_pieces(&d, Lang::En, &mut FakeUi::default());
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(
        calls.contains(&format!("setup --ask --protocol jsonl {data} 1")),
        "{calls}"
    );
    assert!(
        calls
            .lines()
            .filter(|l| l.starts_with("setup --pending"))
            .all(|l| l == format!("setup --pending {data} ")),
        "{calls}"
    );

    // a failing piece counts 0 and is not asked
    write(&bin.join("fail"), b"");
    std::fs::remove_file(&log).unwrap();
    assert_eq!(count_pieces(&d), 0);
    ask_pieces(&d, Lang::En, &mut FakeUi::default());
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(!calls.contains("setup --ask"), "{calls}");
}

// A broken piece never holds `clio update` or `clio doctor`: one that hangs is stopped within
// seconds, and one that never stops printing is read only so far; each counts 0.
#[test]
fn a_piece_that_hangs_or_floods_counts_0_at_once() {
    use super::questions::count_pieces;
    let home = tempfile::tempdir().unwrap();
    let d = dirs(home.path());
    let bin = home.path().join(".local/bin/clio-memory");
    // Its `sleep` holds the output too, after the shell is stopped.
    script(&bin, "echo memory.cloud\nsleep 30\necho other.one");
    let t = std::time::Instant::now();
    assert_eq!(count_pieces(&d), 0);
    assert!(
        t.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        t.elapsed()
    );
    script(&bin, "yes memory.cloud");
    let t = std::time::Instant::now();
    assert_eq!(count_pieces(&d), 0);
    assert!(
        t.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        t.elapsed()
    );
}

// `clio update` asks the catalog with every server unticked (an empty Enter there means "as they
// are", so it installs none); the setup's own checklist keeps web search ticked. The catalog is
// offered only on Linux.
#[cfg(target_os = "linux")]
#[test]
fn the_updates_catalog_question_starts_unticked() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    let names = offered_names(&d);
    assert!(names.contains(&"tavily".to_owned()));
    let mut ui = FakeUi::default();
    {
        let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        assert!(r.ask_pending().is_empty());
    }
    assert_eq!(ui.checks, [vec![false; names.len()]]);
}

// An answer is noted only when its step did not fail or skip: the model chosen while the vault
// could not start is asked again.
#[test]
fn an_answer_whose_step_was_skipped_is_not_noted() {
    use super::questions;
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    std::fs::create_dir_all(&d.data).unwrap();
    // The runtime folder is a file: the new vault cannot start, so the model step skips.
    write(d.runtime.as_ref().unwrap(), b"");
    let mut ui = FakeUi {
        answers: [
            Answer::Secret(SecretValue::new(PASS.into())),
            Answer::Choice(1),
            Answer::Secret(SecretValue::new("sk-ant-api-made-up".into())),
        ]
        .into(),
        ..FakeUi::default()
    };
    {
        let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        r.ask_all(&[Step::Vault, Step::Model]);
        r.all(&[Step::Vault, Step::Model]);
    }
    assert!(matches!(ui.rows[&1], St::Skip(..)), "{:?}", ui.rows);
    let a = questions::load(&d);
    assert!(!a.contains_key("model"), "{a:?}");
}

// After `clio update`'s questions: each piece's first, then the one thing left, then how many are
// left; without a terminal no piece is asked, and both lines are still said.
#[test]
fn the_one_thing_left_comes_after_the_pieces_questions() {
    use super::questions::tell_rest;
    use super::text::say;
    let home = tempfile::tempdir().unwrap();
    let d = dirs(home.path());
    let bin = home.path().join(".local/bin");
    script(
        &bin.join("clio-memory"),
        r#"case "$2" in --pending) echo memory.cloud;; --ask) echo asked >> "$(dirname "$0")/out";; esac"#,
    );
    let out_path = bin.join("out");
    let said = |terminal: bool| {
        let _ = std::fs::remove_file(&out_path);
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&out_path)
            .unwrap();
        tell_rest(&d, Lang::En, terminal, Some(M::LeftVault), &mut out);
        std::fs::read_to_string(&out_path).unwrap()
    };
    let left = say(&M::DoneLeft.fill(Lang::En, &[M::LeftVault.get(Lang::En)]));
    let n = super::questions::pending(&d).len() + 1;
    let questions = say(&M::QuestionsLeft.fill(Lang::En, &[&n.to_string()]));
    assert_eq!(said(true), format!("asked\n{left}\n{questions}\n"));
    assert_eq!(said(false), format!("{left}\n{questions}\n"));
}

// The interactive setup asks each piece's pending questions at its end: only at a terminal, and
// not after a removal.
#[test]
fn the_wizard_asks_the_pieces_questions_at_its_end() {
    let home = tempfile::tempdir().unwrap();
    let d = dirs(home.path());
    let bin = home.path().join(".local/bin");
    script(
        &bin.join("clio-memory"),
        r#"echo "$*" >> "$(dirname "$0")/calls.log"; case "$2" in --pending) echo memory.cloud;; esac"#,
    );
    let log = bin.join("calls.log");
    let asked = |action: Action, terminal: bool| {
        let _ = std::fs::remove_file(&log);
        screen::pieces_at_end(&d, Lang::En, action, terminal, &mut FakeUi::default());
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("setup --ask")
    };
    assert!(asked(Action::Install, true));
    assert!(asked(Action::Update, true));
    assert!(!asked(Action::Install, false));
    assert!(!asked(Action::RemoveKeep, true));
    assert!(!asked(Action::RemoveAll, true));
}

/// A fake clio-memory whose `setup --ask --protocol jsonl` says `lines` (one shell line each; `Q`
/// before one asks it and waits for its answer). Each answer goes to `in.log` (a secret only as
/// `secret-ok`); an input that ends there writes `eof` and stops.
fn fake_memory(home: &Path, lines: &[&str]) -> PathBuf {
    let bin = home.join(".local/bin");
    let mut body = String::from(
        r#"log="$(dirname "$0")/in.log"
case "$2" in --pending) echo memory.cloud; exit 0;; esac
[ "$3 $4" = "--protocol jsonl" ] || exit 3
ask() { echo "$1"; if read -r a; then case "$a" in *made-up-link*) echo secret-ok;; *) echo "$a";; esac >> "$log"; else echo eof >> "$log"; echo '{"kind":"done","ok":false}'; exit 0; fi; }
"#,
    );
    for l in lines {
        match l.strip_prefix('Q') {
            Some(q) => body.push_str(&format!("ask '{q}'\n")),
            None => body.push_str(&format!("{l}\n")),
        }
    }
    script(&bin.join("clio-memory"), &body);
    bin.join("in.log")
}

const HELLO: &str = r#"echo '{"kind":"hello","protocol":1}'"#;

fn answers_in(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

// Each question of clio-memory's setup is asked in Clio's own screen, in Clio's language, and
// its answer goes back by id: a choice by its index, a confirm as true or false, an input as its
// text, a secret as typed. A note is the next question's lines; a step and a link are rows.
#[test]
fn the_memorys_questions_are_asked_in_clios_screen() {
    let home = tempfile::tempdir().unwrap();
    let d = dirs(home.path());
    let log = fake_memory(
        home.path(),
        &[
            HELLO,
            r#"echo '{"kind":"note","text":"Antes de la nube"}'"#,
            r#"Q{"kind":"choose","id":1,"key":"cloud.question","text":"¿Nube?","options":[{"key":"cloud.create","text":"crear"},{"key":"cloud.join","text":"unir"},{"key":null,"text":"Cuenta A"}],"default":2}"#,
            r#"Q{"kind":"confirm","id":2,"key":"cloud.upload_secrets","text":"¿Subir?","default":false}"#,
            r#"Q{"kind":"input","id":3,"key":"cloud.later_input","text":"¿Nombre?","default":"ark"}"#,
            r#"Q{"kind":"secret","id":4,"key":"cloud.link_code","text":"Código de enlace"}"#,
            r#"echo '{"kind":"open_url","url":"https://dash.example/oauth"}'"#,
            r#"echo '{"kind":"step","what":"nube","ok":true,"text":"conectada"}'"#,
            r#"echo '{"kind":"done","ok":true}'"#,
        ],
    );
    let mut ui = FakeUi {
        answers: [
            Answer::Choice(1),
            Answer::Choice(0),
            Answer::Choice(0),
            Answer::Secret(SecretValue::new("https://made-up-link#k".into())),
        ]
        .into(),
        ..FakeUi::default()
    };
    super::questions::ask_pieces(&d, Lang::En, &mut ui);
    let got: Vec<serde_json::Value> = answers_in(&log)
        .iter()
        .take(3)
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        got,
        [
            serde_json::json!({"id": 1, "answer": 1}),
            serde_json::json!({"id": 2, "answer": true}),
            serde_json::json!({"id": 3, "answer": "ark"}),
        ]
    );
    assert_eq!(answers_in(&log)[3], "secret-ok");
    let Ask::Choice {
        title,
        lines,
        options,
        default,
    } = &ui.qs[0]
    else {
        panic!("{:?}", ui.qs)
    };
    assert_eq!(title, M::CloudQuestion.get(Lang::En));
    assert_eq!(lines, &["Antes de la nube"]);
    assert_eq!(
        options,
        &[
            M::CloudCreate.get(Lang::En),
            M::CloudJoin.get(Lang::En),
            "Cuenta A"
        ]
    );
    assert_eq!(*default, 2);
    let Ask::Choice {
        options, default, ..
    } = &ui.qs[1]
    else {
        panic!("{:?}", ui.qs)
    };
    assert_eq!(
        options,
        &[M::PieceYes.get(Lang::En), M::PieceNo.get(Lang::En)]
    );
    assert_eq!(*default, 1, "a confirm's default is kept");
    assert!(matches!(&ui.qs[1], Ask::Choice { lines, .. } if lines.is_empty()));
    assert!(matches!(&ui.qs[2], Ask::Choice { options, .. } if options[0] == "ark"));
    assert!(
        matches!(&ui.qs[3], Ask::Secret { title, .. } if title == M::CloudLinkCode.get(Lang::En))
    );
    let added: Vec<String> = ui.added.iter().map(|(_, st)| format!("{st:?}")).collect();
    assert_eq!(added.len(), 2, "{added:?}");
    assert!(added[0].contains("https://dash.example/oauth"), "{added:?}");
    assert!(
        matches!(&ui.added[1].1, St::Done(t) if t == "conectada"),
        "{added:?}"
    );
    // In Spanish, clio-memory's own words.
    let mut ui = FakeUi::default();
    super::questions::ask_pieces(&d, Lang::Es, &mut ui);
    assert!(matches!(&ui.qs[0], Ask::Choice { title, .. } if title == "¿Nube?"));
}

// A key Clio does not know (a newer clio-memory's) is asked from its own words and answered like
// any other: the keys only change the words, never whether it is asked.
#[test]
fn an_unknown_key_is_asked_from_its_text() {
    let home = tempfile::tempdir().unwrap();
    let d = dirs(home.path());
    let log = fake_memory(
        home.path(),
        &[
            HELLO,
            r#"Q{"kind":"choose","id":1,"key":"cloud.later_one","text":"¿Cuál?","options":[{"key":"cloud.later_option","text":"Usar mi sesión"},{"key":"cloud.none","text":"no"}],"default":0}"#,
            r#"Q{"kind":"confirm","id":2,"key":"cloud.new_confirm","text":"¿Seguro?","default":true}"#,
            r#"echo '{"kind":"done","ok":true}'"#,
        ],
    );
    let mut ui = FakeUi {
        answers: [Answer::Choice(0), Answer::Choice(0)].into(),
        ..FakeUi::default()
    };
    super::questions::ask_pieces(&d, Lang::En, &mut ui);
    assert_eq!(
        answers_in(&log),
        [r#"{"answer":0,"id":1}"#, r#"{"answer":true,"id":2}"#].map(|l| serde_json::from_str::<
            serde_json::Value,
        >(l)
        .unwrap()
        .to_string())
    );
    assert!(matches!(&ui.qs[0], Ask::Choice { title, options, .. }
        if title == "¿Cuál?" && options[0] == "Usar mi sesión" && options[1] == M::CloudNone.get(Lang::En)));
    assert!(ui.added.is_empty(), "{:?}", ui.added);
}

// The keys of clio-memory 0.21: connect with the Cloudflare account, no cloud in it, make it
// there, and `setup cloud`'s menu. Each is drawn with Clio's words in English and clio-memory's
// own in Spanish.
#[test]
fn the_cloud_keys_of_0_21_are_drawn_with_clios_words() {
    for (lang, want) in [(Lang::En, true), (Lang::Es, false)] {
        let home = tempfile::tempdir().unwrap();
        let d = dirs(home.path());
        fake_memory(
            home.path(),
            &[
                HELLO,
                r#"Q{"kind":"choose","id":1,"key":"cloud.question","text":"¿Nube?","options":[{"key":"cloud.connect_account","text":"con mi cuenta"},{"key":"cloud.join","text":"unir"},{"key":"cloud.none","text":"no"}],"default":2}"#,
                r#"Q{"kind":"choose","id":2,"key":"cloud.no_cloud_here","text":"¿Qué hago?","options":[{"key":"cloud.create_here","text":"crearla aquí"},{"key":"cloud.join","text":"unir"}],"default":0}"#,
                r#"Q{"kind":"choose","id":3,"key":"cloud.menu","text":"¿Qué quieres?","options":[{"key":"cloud.connect_account","text":"con mi cuenta"},{"key":"cloud.join","text":"unir"}],"default":0}"#,
                r#"echo '{"kind":"done","ok":true}'"#,
            ],
        );
        let mut ui = FakeUi {
            answers: [Answer::Choice(0), Answer::Choice(0), Answer::Choice(0)].into(),
            ..FakeUi::default()
        };
        super::questions::ask_pieces(&d, lang, &mut ui);
        let drawn: Vec<(&str, Vec<&str>)> = ui
            .qs
            .iter()
            .map(|q| match q {
                Ask::Choice { title, options, .. } => {
                    (title.as_str(), options.iter().map(String::as_str).collect())
                }
                other => panic!("{other:?}"),
            })
            .collect();
        let en = |m: M| m.get(Lang::En);
        let expect: Vec<(&str, Vec<&str>)> = if want {
            vec![
                (
                    en(M::CloudQuestion),
                    vec![
                        en(M::CloudConnectAccount),
                        en(M::CloudJoin),
                        en(M::CloudNone),
                    ],
                ),
                (
                    en(M::CloudNoCloudHere),
                    vec![en(M::CloudCreateHere), en(M::CloudJoin)],
                ),
                (
                    en(M::CloudMenu),
                    vec![en(M::CloudConnectAccount), en(M::CloudJoin)],
                ),
            ]
        } else {
            vec![
                ("¿Nube?", vec!["con mi cuenta", "unir", "no"]),
                ("¿Qué hago?", vec!["crearla aquí", "unir"]),
                ("¿Qué quieres?", vec!["con mi cuenta", "unir"]),
            ]
        };
        assert_eq!(drawn, expect, "{lang:?}");
    }
}

// The two cloud questions that carry data in clio-memory's text (a device's name, a count) say
// it in English too; a text of another shape is shown as clio-memory sent it, never a fixed
// sentence that drops the data. In Spanish, always clio-memory's text.
#[test]
fn the_cloud_questions_with_data_keep_it_in_english() {
    const TAKE: &str = "cloud.take_over";
    const RESTORE: &str = "cloud.restore_without_secrets";
    let cases = [
        (
            TAKE,
            "¿Este equipo pasa a ser el que escribe? «ark» dejará de subir.",
            "Does this device become the one that writes? «ark» stops uploading.",
        ),
        (
            RESTORE,
            "1 memoria parece llevar un secreto: ¿restaurar sin ella?",
            "1 memory seems to carry a secret: restore without it?",
        ),
        (
            RESTORE,
            "3 memorias parecen llevar un secreto: ¿restaurar sin ellas?",
            "3 memories seem to carry a secret: restore without them?",
        ),
        // another shape: clio-memory's words
        (
            TAKE,
            "¿Este equipo escribe desde ahora? «ark» dejará de subir.",
            "",
        ),
        (TAKE, "¿Este equipo pasa a ser el que escribe?", ""),
        (
            RESTORE,
            "Algunas memorias parecen llevar un secreto: ¿restaurar sin ellas?",
            "",
        ),
        (
            RESTORE,
            "1 memorias parecen llevar un secreto: ¿restaurar sin ellas?",
            "",
        ),
    ];
    for lang in [Lang::En, Lang::Es] {
        let home = tempfile::tempdir().unwrap();
        let d = dirs(home.path());
        let mut body = vec![HELLO.to_owned()];
        for (i, (key, text, _)) in cases.iter().enumerate() {
            body.push(format!(
                r#"Q{{"kind":"confirm","id":{i},"key":"{key}","text":"{text}","default":false}}"#
            ));
        }
        body.push(r#"echo '{"kind":"done","ok":true}'"#.to_owned());
        let body: Vec<&str> = body.iter().map(String::as_str).collect();
        fake_memory(home.path(), &body);
        let mut ui = FakeUi {
            answers: cases.iter().map(|_| Answer::Choice(0)).collect(),
            ..FakeUi::default()
        };
        super::questions::ask_pieces(&d, lang, &mut ui);
        let drawn: Vec<&str> = ui
            .qs
            .iter()
            .map(|q| match q {
                Ask::Choice { title, .. } => title.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        let want: Vec<&str> = cases
            .iter()
            .map(|(_, text, en)| {
                if lang == Lang::En && !en.is_empty() {
                    *en
                } else {
                    *text
                }
            })
            .collect();
        assert_eq!(drawn, want, "{lang:?}");
    }
}

// The link code goes only to clio-memory's input: nothing Clio writes keeps it.
#[test]
fn the_link_code_lands_in_no_file() {
    let home = tempfile::tempdir().unwrap();
    let d = dirs(home.path());
    std::fs::create_dir_all(&d.data).unwrap();
    let log = fake_memory(
        home.path(),
        &[
            HELLO,
            r#"Q{"kind":"secret","id":1,"key":"cloud.link_code","text":"Código de enlace"}"#,
            r#"echo '{"kind":"done","ok":true}'"#,
        ],
    );
    let code = "https://made-up-link#a-very-secret-key";
    let mut ui = FakeUi {
        answers: [Answer::Secret(SecretValue::new(code.into()))].into(),
        ..FakeUi::default()
    };
    super::questions::ask_pieces(&d, Lang::En, &mut ui);
    assert_eq!(answers_in(&log), ["secret-ok"]);
    for (p, bytes) in tree(home.path()) {
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("a-very-secret-key"), "{}", p.display());
    }
    assert!(!format!("{:?}", ui.added).contains("a-very-secret-key"));
}

// Leaving a question midway closes clio-memory's input: that question and every later one are
// cancelled, and none is asked; what it still says is shown.
#[test]
fn leaving_a_question_cancels_the_rest() {
    let home = tempfile::tempdir().unwrap();
    let d = dirs(home.path());
    let log = fake_memory(
        home.path(),
        &[
            HELLO,
            r#"Q{"kind":"choose","id":1,"key":"cloud.question","text":"¿Nube?","options":[{"key":"cloud.create","text":"crear"}],"default":0}"#,
            r#"Q{"kind":"confirm","id":2,"key":"cloud.upload_secrets","text":"¿Subir?","default":false}"#,
            r#"Q{"kind":"input","id":3,"key":"cloud.later_input","text":"¿Nombre?","default":"ark"}"#,
            r#"echo '{"kind":"done","ok":true}'"#,
        ],
    );
    let mut ui = FakeUi {
        answers: [Answer::Choice(0)].into(),
        ..FakeUi::default()
    };
    super::questions::ask_pieces(&d, Lang::En, &mut ui);
    let said = answers_in(&log);
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!(said[1], "eof");
    assert_eq!(ui.qs.len(), 2);
}

// Another protocol, or a line Clio does not understand, cancels at once (no hang, nothing more
// asked) and says in one line that the memory is set up later.
#[test]
fn an_unknown_protocol_or_line_cancels_without_hanging() {
    for first in [
        r#"echo '{"kind":"hello","protocol":2}'"#,
        &format!("{HELLO}; echo 'not json'"),
        r#"echo '{"kind":"note","text":"no hello"}'"#,
    ] {
        let home = tempfile::tempdir().unwrap();
        let d = dirs(home.path());
        // It does not stop when its input closes.
        fake_memory(
            home.path(),
            &[
                first,
                "sleep 30",
                r#"Q{"kind":"confirm","id":1,"key":"cloud.upload_secrets","text":"¿Subir?","default":false}"#,
            ],
        );
        let mut ui = FakeUi::default();
        let t = std::time::Instant::now();
        super::questions::ask_pieces(&d, Lang::En, &mut ui);
        assert!(
            t.elapsed() < std::time::Duration::from_secs(10),
            "{first}: {:?}",
            t.elapsed()
        );
        assert!(ui.qs.is_empty(), "{first}");
        assert!(
            matches!(&ui.added[..], [(_, St::Warn(w))] if w == M::PieceLater.get(Lang::En)),
            "{first}: {:?}",
            ui.added
        );
    }
}

// A secret asked line by line shows its title and lines, and how to leave it, in each language.
#[test]
fn a_secret_asked_line_by_line_says_how_to_leave_it() {
    for lang in [Lang::Es, Lang::En] {
        let head = super::secret_head(lang, "Title\x1b[31m", &["A line".to_owned()]);
        assert!(head.contains("Title") && head.contains("A line"), "{head}");
        assert!(!head.contains('\x1b'), "{head:?}");
        assert!(head.contains(M::AskEmptyLater.get(lang)), "{head}");
    }
    assert_eq!(M::AskEmptyLater.get(Lang::Es), "Enter vacío: después");
    assert_eq!(M::AskEmptyLater.get(Lang::En), "Empty Enter: later");
}

// ---- the old factory spending caps, turned off once ---------------------------------------------

fn caps_setup(config: &str) -> (tempfile::TempDir, Dirs) {
    let t = tempfile::tempdir().unwrap();
    let d = dirs(t.path());
    write(&d.config_file(), config.as_bytes());
    std::fs::create_dir_all(&d.data).unwrap();
    (t, d)
}

fn config_of(d: &Dirs) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(d.config_file()).unwrap()).unwrap()
}

#[test]
fn caps_off_moves_only_the_old_factory_values() {
    let (_t, d) =
        caps_setup(r#"{"limits":{"max_steps":40,"max_seconds":600,"max_cost_micro_usd":100000}}"#);
    assert_eq!(
        super::steps::caps_off(&d).unwrap(),
        Some(super::steps::CAPS_OFF_LINE)
    );
    assert_eq!(
        config_of(&d)["limits"],
        serde_json::json!({"max_steps":40,"max_seconds":600,"max_cost_micro_usd":0})
    );
    assert_eq!(super::questions::load(&d)["limits.caps"].answer, "off");
}

#[test]
fn caps_off_leaves_a_value_the_person_chose() {
    let (_t, d) = caps_setup(
        r#"{"limits":{"max_cost_micro_usd":250000,"day_cost_micro_usd":3000000,"day_steps":1000}}"#,
    );
    assert!(super::steps::caps_off(&d).unwrap().is_some());
    let l = &config_of(&d)["limits"];
    assert_eq!(l["max_cost_micro_usd"], 250_000);
    assert_eq!(l["day_cost_micro_usd"], 0);
    assert_eq!(l["day_steps"], 0);
}

#[test]
fn caps_off_runs_once() {
    let (_t, d) = caps_setup(r#"{"limits":{"max_cost_micro_usd":100000}}"#);
    assert!(super::steps::caps_off(&d).unwrap().is_some());
    // The person puts the old value back on purpose: it stays.
    write(
        &d.config_file(),
        br#"{"limits":{"max_cost_micro_usd":100000}}"#,
    );
    assert_eq!(super::steps::caps_off(&d).unwrap(), None);
    assert_eq!(config_of(&d)["limits"]["max_cost_micro_usd"], 100_000);
}

#[test]
fn caps_off_writes_nothing_without_limits() {
    for body in [&br#"{"model":{"model":"m"}}"#[..], b"{not json"] {
        let (_t, d) = caps_setup("");
        write(&d.config_file(), body);
        assert_eq!(super::steps::caps_off(&d).unwrap(), None);
        assert_eq!(std::fs::read(d.config_file()).unwrap(), body);
        assert!(!d.data.join("answers.json").exists());
    }
}

#[test]
fn caps_off_keeps_the_other_keys() {
    let (_t, d) = caps_setup(
        r#"{"jev":{"a":1},"model":{"model":"m"},"workspace":"/w","limits":{"day_steps":1000}}"#,
    );
    let before = config_of(&d);
    assert!(super::steps::caps_off(&d).unwrap().is_some());
    let mut after = config_of(&d);
    assert_eq!(after["limits"]["day_steps"], 0);
    after["limits"] = before["limits"].clone();
    assert_eq!(after, before);
}

#[test]
fn an_update_turns_the_caps_off_before_the_doctor_and_says_so() {
    let (t, d) = caps_setup(r#"{"limits":{"day_cost_micro_usd":3000000}}"#);
    let mut ui = FakeUi::default();
    {
        let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        r.all(&[Step::Doctor]);
        assert!(r.changes.contains(&super::steps::CAPS_OFF_LINE.to_owned()));
    }
    assert_eq!(config_of(&d)["limits"]["day_cost_micro_usd"], 0);
}

#[test]
fn caps_off_says_nothing_when_no_old_value_is_there() {
    let (_t, d) = caps_setup(r#"{"limits":{"max_steps":40,"max_cost_micro_usd":0}}"#);
    assert_eq!(super::steps::caps_off(&d).unwrap(), None);
    assert!(!d.data.join("answers.json").exists());
}

// ---- the round reads connectors (S-84) -----------------------------------------------------

/// Server `name` installed as catalog entry `entry` (a profile's name is `<entry>-<profile>`),
/// with these tools and modes as the person left them (`true`: changed since confirmed).
pub(crate) fn installed_server(d: &Dirs, entry: &str, name: &str, tools: &[(&str, Mode, bool)]) {
    use clio_toolhost::mcp as m;
    let root = crate::cli::mcp_servers::root(d);
    let e = clio_toolhost::catalog::entry(entry).unwrap();
    let mut mf = clio_toolhost::catalog::manifest(&e, &root);
    mf.name = name.into();
    if let Some(r) = mf.remote.as_mut() {
        r.auth = m::RemoteAuth::Oauth;
        r.oauth = Some(serde_json::json!({
            "issuer": "https://accounts.google.com",
            "authorization_endpoint": "https://accounts.google.com/authorize",
            "token_endpoint": "https://oauth2.googleapis.com/token",
            "registration_endpoint": "https://accounts.google.com/register",
            "scopes": ["tools"],
            "hosts": ["accounts.google.com", "oauth2.googleapis.com"],
            "discovery": {"authorizationServerUrl": "https://accounts.google.com"},
        }));
        if let Some(f) = r.family.as_mut() {
            f.profile = name
                .strip_prefix(entry)
                .and_then(|p| p.strip_prefix('-'))
                .map(Into::into);
        }
    }
    let text = m::compose(&mf);
    write(
        &root.join(format!("versions/{name}/1/mcp.json")),
        text.as_bytes(),
    );
    write(
        &root.join(format!("records/{name}.json")),
        serde_json::json!({"name": name, "description": "d", "enabled": true, "current": 1,
            "versions": [{"n": 1, "sha256": "x", "at_ms": 1, "by": "person", "verdict": "approved"}]})
        .to_string()
        .as_bytes(),
    );
    let st = m::State {
        name: name.into(),
        package: String::new(),
        version: String::new(),
        entry: String::new(),
        tree: String::new(),
        integrity: String::new(),
        packages: 0,
        lock: String::new(),
        confirmed: true,
        tools: tools
            .iter()
            .map(|(n, mode, flagged)| m::Tool {
                name: (*n).into(),
                mode: *mode,
                flagged: *flagged,
                ..Default::default()
            })
            .collect(),
        credential: 0,
        expires_ms: 0,
    };
    let _l = m::lock_root(&root).unwrap();
    m::save_state(&root, &st).unwrap();
}

fn migrated(d: &Dirs) -> String {
    std::fs::read_to_string(d.data.join("round/connectors-read")).unwrap()
}

fn modes_of(d: &Dirs, name: &str) -> Vec<(String, Mode)> {
    let root = crate::cli::mcp_servers::root(d);
    let st = clio_toolhost::mcp::load_state(&root, name).unwrap();
    st.tools.into_iter().map(|t| (t.name, t.mode)).collect()
}

fn mode_in(d: &Dirs, name: &str, tool: &str) -> Mode {
    modes_of(d, name)
        .into_iter()
        .find(|(n, _)| n == tool)
        .unwrap()
        .1
}

// S-84: what the catalog says reads goes free for every installed catalog server, a profile's too,
// and nothing else moves: what sends or writes, what changed since the person confirmed, and a
// server the catalog does not know stay as they were.
#[test]
fn the_migration_frees_what_reads_and_nothing_else() {
    let (_t, d) = caps_setup(r#"{"round":{"every_hours":8}}"#);
    installed_server(
        &d,
        "gmail",
        "gmail-trabajo",
        &[
            ("search_threads", Mode::Ask, false),
            ("get_thread", Mode::Ask, true),
            ("create_draft", Mode::Ask, false),
            ("send_message", Mode::Ask, false),
            ("not_in_the_catalog", Mode::Ask, false),
        ],
    );
    installed_server(
        &d,
        "tavily",
        "tavily",
        &[("tavily_search", Mode::Ask, false)],
    );
    super::steps::connectors_free(&d).unwrap();
    let work: Vec<_> = modes_of(&d, "gmail-trabajo");
    let free: Vec<_> = work
        .iter()
        .filter(|(_, m)| *m == Mode::Free)
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(free, ["search_threads"], "{work:?}");
    assert_eq!(
        mode_in(&d, "tavily", "tavily_search"),
        Mode::Ask,
        "an entry with no rules keeps what the person set"
    );
    let st = clio_toolhost::mcp::load_state(&crate::cli::mcp_servers::root(&d), "gmail-trabajo")
        .unwrap();
    assert!(
        st.tools
            .iter()
            .find(|t| t.name == "get_thread")
            .unwrap()
            .flagged,
        "still flagged"
    );
    assert_eq!(migrated(&d), "free");
    assert!(!d.data.join("answers.json").exists(), "no answer is left");
}

// S-84: with no catalog server that has rules and reads (Tavily has modes only; Docs names its
// reads, which the round does not take), the migration says so (the chat tells nothing) and is
// done all the same.
#[test]
fn the_migration_with_no_server_that_reads_says_none() {
    let (_t, d) = caps_setup("{}");
    installed_server(
        &d,
        "google-docs",
        "google-docs",
        &[("read_doc", Mode::Ask, false)],
    );
    installed_server(
        &d,
        "tavily",
        "tavily",
        &[("tavily_search", Mode::Ask, false)],
    );
    super::steps::connectors_free(&d).unwrap();
    assert_eq!(mode_in(&d, "google-docs", "read_doc"), Mode::Ask);
    assert_eq!(
        mode_in(&d, "tavily", "tavily_search"),
        Mode::Ask,
        "modes, no rules"
    );
    assert_eq!(migrated(&d), "none");
}

// S-84: a tool marked for the person is never freed, whatever the catalog's modes say of it.
#[test]
fn the_migration_never_frees_a_person_tool() {
    let (_t, d) = caps_setup("{}");
    installed_server(
        &d,
        "gmail",
        "gmail",
        &[
            ("search_threads", Mode::Ask, false),
            ("get_thread", Mode::Ask, false),
        ],
    );
    let root = crate::cli::mcp_servers::root(&d);
    let mut st = clio_toolhost::mcp::load_state(&root, "gmail").unwrap();
    st.tools[0].person = true;
    clio_toolhost::mcp::save_state(&root, &st).unwrap();
    super::steps::connectors_free(&d).unwrap();
    assert_eq!(mode_in(&d, "gmail", "search_threads"), Mode::Ask);
    assert_eq!(mode_in(&d, "gmail", "get_thread"), Mode::Free);
}

// S-84: it runs once: a tool the person sets back to ask afterwards stays so.
#[test]
fn the_migration_runs_once() {
    let (_t, d) = caps_setup("{}");
    installed_server(
        &d,
        "gmail",
        "gmail",
        &[("search_threads", Mode::Ask, false)],
    );
    super::steps::connectors_free(&d).unwrap();
    assert_eq!(mode_in(&d, "gmail", "search_threads"), Mode::Free);
    crate::cli::mcp_servers::set_mode(&d, "gmail", "search_threads", Mode::Ask).unwrap();
    super::steps::connectors_free(&d).unwrap();
    assert_eq!(mode_in(&d, "gmail", "search_threads"), Mode::Ask);
}

/// Catalog package `entry` installed by hand as `name`, its tarball `integrity`: another
/// description, so not the catalog's own install.
fn by_hand_server(
    d: &Dirs,
    entry: &str,
    name: &str,
    integrity: &str,
    tools: &[(&str, Mode, bool)],
) {
    use clio_toolhost::mcp as m;
    installed_server(d, entry, name, tools);
    let root = crate::cli::mcp_servers::root(d);
    let mut mf = m::current_manifest(&root, name).unwrap();
    mf.description = "Added by hand, for the tests.".into();
    write(
        &root.join(format!("versions/{name}/1/mcp.json")),
        m::compose(&mf).as_bytes(),
    );
    let _l = m::lock_root(&root).unwrap();
    let mut st = m::load_state(&root, name).unwrap();
    st.integrity = integrity.into();
    m::save_state(&root, &st).unwrap();
}

// S-84: a catalog package installed by hand gets, once, the catalog's list of what reads: only
// what asks and the list names goes free, never a tool that writes or one that changed; what the
// person sets back to ask stays so. A server with another tarball, and one the catalog itself
// installed (it had the list then: an ask there is the person's), are left as they are.
#[test]
fn what_reads_in_a_package_installed_by_hand_goes_free_once() {
    let (_t, d) = caps_setup("{}");
    let e = clio_toolhost::catalog::entry("notion-local").unwrap();
    let tools = [
        ("API-post-search", Mode::Ask, false),
        ("API-retrieve-a-page", Mode::Ask, true),
        ("API-patch-page", Mode::Ask, false),
    ];
    by_hand_server(&d, "notion-local", "notas", &e.integrity, &tools);
    by_hand_server(&d, "notion-local", "otras", "sha512-other", &tools);
    let search = [("tavily_search", Mode::Ask, false)];
    installed_server(&d, "tavily", "tavily", &search);
    super::steps::by_hand_free(&d).unwrap();
    let modes = |name: &str| modes_of(&d, name).into_iter().map(|(_, m)| m);
    assert!(modes("notas").eq([Mode::Free, Mode::Ask, Mode::Ask]));
    assert!(modes("otras").all(|m| m == Mode::Ask));
    assert_eq!(mode_in(&d, "tavily", "tavily_search"), Mode::Ask);
    crate::cli::mcp_servers::set_mode(&d, "notas", "API-post-search", Mode::Ask).unwrap();
    super::steps::by_hand_free(&d).unwrap();
    assert_eq!(mode_in(&d, "notas", "API-post-search"), Mode::Ask, "once");
}

// S-84: `clio update` runs it, though the first migration ran long ago.
#[test]
fn an_update_frees_what_reads_in_a_package_installed_by_hand() {
    let (t, d) = caps_setup("{}");
    super::steps::connectors_free(&d).unwrap();
    let e = clio_toolhost::catalog::entry("notion-local").unwrap();
    let tools = [("API-post-search", Mode::Ask, false)];
    by_hand_server(&d, "notion-local", "notas", &e.integrity, &tools);
    let mut ui = FakeUi::default();
    run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui).all(&[Step::Doctor]);
    assert_eq!(mode_in(&d, "notas", "API-post-search"), Mode::Free);
}

// S-84: a stored 8 hours becomes 2, and only an 8: another value is the person's, 0 stays off,
// and a config without the key follows the new default.
#[test]
fn the_round_goes_from_eight_to_two_hours_only_from_eight() {
    for (before, after) in [
        (Some(8), Some(2)),
        (Some(4), Some(4)),
        (Some(0), Some(0)),
        (Some(12), Some(12)),
        (None, None),
    ] {
        let body = match before {
            Some(h) => format!(r#"{{"round":{{"every_hours":{h},"quiet":"01:00-02:00"}}}}"#),
            None => r#"{"round":{"quiet":"01:00-02:00"}}"#.into(),
        };
        let (_t, d) = caps_setup(&body);
        super::steps::connectors_free(&d).unwrap();
        let round = &config_of(&d)["round"];
        assert_eq!(
            round.get("every_hours").and_then(|v| v.as_u64()),
            after,
            "{before:?}"
        );
        assert_eq!(round["quiet"], "01:00-02:00", "the rest stays");
    }
    // Once: an 8 the person puts back stays.
    let (_t, d) = caps_setup(r#"{"round":{"every_hours":8}}"#);
    super::steps::connectors_free(&d).unwrap();
    write(&d.config_file(), br#"{"round":{"every_hours":8}}"#);
    super::steps::connectors_free(&d).unwrap();
    assert_eq!(config_of(&d)["round"]["every_hours"], 8);
}

// A config that is not there, or has no round, is left as it is.
#[test]
fn the_migration_leaves_a_config_without_a_round_as_it_is() {
    for body in [&br#"{"model":{"model":"m"}}"#[..], b"{not json"] {
        let (_t, d) = caps_setup("");
        write(&d.config_file(), body);
        super::steps::connectors_free(&d).unwrap();
        assert_eq!(std::fs::read(d.config_file()).unwrap(), body);
    }
}

// S-84: `clio update` runs it, on its own, with no question.
#[test]
fn an_update_frees_what_reads_with_no_question() {
    let (t, d) = caps_setup(r#"{"round":{"every_hours":8}}"#);
    installed_server(
        &d,
        "gmail",
        "gmail",
        &[("search_threads", Mode::Ask, false)],
    );
    let waiting = super::questions::pending(&d);
    let mut ui = FakeUi::default();
    {
        let mut r = run_on(t.path(), fake_sys(&t.path().join("sys")), &mut ui);
        r.all(&[Step::Doctor]);
    }
    assert_eq!(mode_in(&d, "gmail", "search_threads"), Mode::Free);
    assert_eq!(config_of(&d)["round"]["every_hours"], 2);
    assert_eq!(super::questions::pending(&d), waiting, "it asks nothing");
}

// The clio-memory binary the setup installs is the release the library was built with: a daemon
// older than the library makes Clio load the model itself, one newer is not what was tested.
#[test]
fn the_memory_binary_is_the_release_of_the_library() {
    assert_eq!(fetch::MEMORY_VERSION, clio_brain::memory_daemon::LIBRARY);
}
