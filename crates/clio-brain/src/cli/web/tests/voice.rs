//! The page's voice model: handed over only whole and verified, a piece at a time.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tiny_http::Method;

use super::super::super::home::Dirs;
use super::super::super::services::tests::dirs_in;
use super::super::super::setup::fetch::{ModelFile, ModelPin, Pins};
use super::super::voice::{FILE, Voice};

fn sha(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A pin of one local file, `weights.bin`.
fn pin(src: &Path, body: &[u8]) -> ModelPin {
    ModelPin {
        dir: ".cache/clio-models/voice".into(),
        files: vec![ModelFile {
            url: src.display().to_string(),
            name: "weights.bin".into(),
            sha256: sha(body),
            size: body.len() as u64,
        }],
        runtime_dir: String::new(),
        runtime: Vec::new(),
    }
}

fn voice(device: Option<ModelPin>, here: Option<ModelPin>) -> Voice {
    Voice::new(Pins {
        node: None,
        memory: None,
        model: None,
        judge: None,
        voice: device,
        voice_here: here,
        browser: None,
        tailscale: None,
    })
}

fn state(v: &Voice, d: &Dirs) -> Value {
    serde_json::from_slice(&v.answer(d, &Method::Get, "/api/voice", "", b"").body).unwrap()
}

/// Asks for the model and waits for its download to end.
fn got(v: &Voice, d: &Dirs) -> Value {
    assert_eq!(
        v.answer(d, &Method::Post, "/api/voice/get", "", b"").status,
        200
    );
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let s = state(v, d);
        if s["running"] == false {
            return s;
        }
        assert!(Instant::now() < end, "{s}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// Clio hands the voice model over only with the pinned SHA-256; what differs is not kept, and one
// damaged on her disk is replaced when it is asked for again. (S-91)
#[test]
fn the_voice_model_is_handed_over_only_when_it_is_the_pinned_one() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let src = t.path().join("weights.bin");
    // Longer than a piece, and no two pieces alike.
    let body: Vec<u8> = (0..3_000_000u32).map(|n| (n / 7) as u8).collect();
    let v = voice(Some(pin(&src, &body)), None);
    let file = |q: &str| v.answer(&d, &Method::Get, FILE, q, b"");

    fs::write(&src, b"something else").unwrap();
    let s = got(&v, &d);
    assert!(s["error"].as_str().unwrap().contains("weights.bin"), "{s}");
    assert_eq!(s["ready"], false);
    assert_eq!(file("name=weights.bin&at=0").status, 404);

    fs::write(&src, &body).unwrap();
    let s = got(&v, &d);
    assert_eq!((&s["ready"], &s["error"]), (&true.into(), &Value::Null));
    assert_eq!(s["size"], body.len());
    // A download goes on from where it was cut, to the end.
    let mut have = Vec::new();
    loop {
        let r = file(&format!("name=weights.bin&at={}", have.len()));
        assert_eq!((r.status, r.ctype), (200, "application/octet-stream"));
        assert!(r.body.len() <= 2 << 20);
        if r.body.is_empty() {
            break;
        }
        have.extend(r.body);
    }
    assert!(have == body);

    // Only the pinned names: nothing else of the disk goes out.
    fs::write(d.home.join(".cache/clio-models/voice/other"), "x").unwrap();
    for q in [
        "name=other&at=0",
        "name=../voice/weights.bin&at=0",
        "name=/etc/passwd&at=0",
        "name=weights.bin",
        "name=weights.bin&at=-1",
        "",
    ] {
        assert_eq!(file(q).status, 404, "{q}");
    }

    let on_disk = d.home.join(".cache/clio-models/voice/weights.bin");
    fs::write(&on_disk, b"damaged").unwrap();
    assert_eq!(got(&v, &d)["ready"], true);
    assert!(fs::read(&on_disk).unwrap() == body);
}

// A disk with no room is said before anything is downloaded.
#[test]
fn a_voice_model_that_does_not_fit_is_not_begun() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let src = t.path().join("weights.bin");
    fs::write(&src, b"x").unwrap();
    let mut p = pin(&src, b"x");
    p.files[0].size = u64::MAX / 2;
    let v = voice(Some(p), None);
    assert_eq!(
        v.answer(&d, &Method::Post, "/api/voice/get", "", b"")
            .status,
        507
    );
    assert_eq!(state(&v, &d)["running"], false);
    assert!(!d.home.join(".cache/clio-models").exists());
}

// S-91: every file at one commit of its repository, never `latest`, each with its SHA-256.
#[test]
fn the_voice_model_is_pinned_to_one_commit() {
    let p = Pins::real();
    let device = p.voice.unwrap().files;
    assert_eq!(device.len(), 6);
    for f in device
        .into_iter()
        .chain(p.voice_here.into_iter().flat_map(|p| p.files))
    {
        let rest = f.url.strip_prefix("https://huggingface.co/").unwrap();
        let commit = rest.split('/').nth(3).unwrap();
        assert!(
            commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()),
            "{}",
            f.url
        );
        assert_eq!(f.sha256.len(), 64);
        assert!(f.size > 0);
    }
}

/// The phrase written on Clio's own machine: Linux only, as its engine's pin.
#[cfg(target_os = "linux")]
mod here {
    use super::super::super::super::setup::fetch::Runtime;
    use super::super::super::voice::written;
    use super::*;

    /// Puts in place an engine that is `script` and a model of one byte, as a download leaves them.
    fn engine(d: &Dirs, script: &str) -> ModelPin {
        use std::os::unix::fs::PermissionsExt;
        let p = ModelPin {
            runtime_dir: ".cache/clio-models/engine".into(),
            runtime: vec![Runtime {
                url: String::new(),
                sha256: String::new(),
                into: "1".into(),
            }],
            ..pin(Path::new("/nowhere"), b"x")
        };
        let (dir, at) = (
            d.home.join(&p.dir),
            d.home.join(".cache/clio-models/engine/1"),
        );
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&at).unwrap();
        fs::write(dir.join("weights.bin"), b"x").unwrap();
        fs::write(at.join("crispasr"), format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(at.join("crispasr"), fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// What the runtime folder holds: the sound lives there while it is written.
    fn left(d: &Dirs) -> usize {
        fs::read_dir(d.runtime.as_ref().unwrap()).map_or(0, Iterator::count)
    }

    fn jailed() -> bool {
        clio_node::jail::Jail::detect().is_ok_and(|j| j.probe().is_ok())
    }

    const LONG: Duration = Duration::from_secs(30);

    // A phrase written on Clio's machine: the engine sees the sound and the model, and neither the
    // network, the person's home nor the vault's sockets; the sound is gone after, also when it fails
    // or takes too long, and what it printed is in no error. (S-91)
    #[test]
    fn a_phrase_is_written_in_a_jail_and_its_sound_is_not_kept() {
        if !jailed() {
            eprintln!("no jail here: not checked");
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        let run = d.runtime.clone().unwrap();
        fs::create_dir_all(&run).unwrap();
        fs::write(d.home.join("private"), "x").unwrap();
        // One left by a Clio that was killed goes too.
        fs::create_dir_all(run.join("clio-jail-voice-old")).unwrap();
        let seen = format!(
            "ls {} {} >/dev/null 2>&1 && echo HOME; grep -v lo: /proc/net/dev | grep -q : && echo NET; \
             touch /engine/x /model/x /work/x 2>/dev/null && echo WRITES; \
             [ \"$(head -c 4 \"${{10}}\")\" = RIFF ] && [ -e /model/weights.bin ] && echo \"en $4: $(wc -c < \"${{10}}\")\"",
            d.home.display(),
            run.display()
        );
        let p = engine(&d, &seen);
        let sound = vec![1u8; 32_000];
        let said = written(&d, &p, "es", &sound, LONG);
        assert_eq!(said.as_deref(), Ok("en es: 32044"));
        assert_eq!(left(&d), 0);

        let p = engine(&d, "echo what was said; exit 3");
        let e = written(&d, &p, "es", &sound, LONG).unwrap_err();
        assert!(e.contains('3') && !e.contains("what was said"), "{e}");
        assert_eq!(left(&d), 0);

        let p = engine(&d, "echo what was said; sleep 60");
        let e = written(&d, &p, "es", &sound, Duration::from_secs(1)).unwrap_err();
        assert!(!e.contains("what was said"), "{e}");
        assert_eq!(left(&d), 0);
    }

    // One phrase at a time, asked for by its number; what is not a phrase is refused.
    #[test]
    fn one_phrase_at_a_time_is_written_here() {
        if !jailed() {
            eprintln!("no jail here: not checked");
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        fs::create_dir_all(d.runtime.as_ref().unwrap()).unwrap();
        let v = voice(None, Some(engine(&d, "sleep 1; echo hola")));
        let write =
            |body: &str| v.answer(&d, &Method::Post, "/api/voice/write", "", body.as_bytes());
        let ask = |id: u64| {
            let q = format!("id={id}");
            v.answer(&d, &Method::Get, "/api/voice/write", &q, b"")
        };
        for bad in [
            "",
            "{}",
            r#"{"lang":"--help","sound":"AAAA"}"#,
            r#"{"lang":"es","sound":""}"#,
            r#"{"lang":"es","sound":"no"}"#,
            r#"{"lang":"es","sound":"AAAA"}"#,
        ] {
            assert_eq!(write(bad).status, 400, "{bad}");
        }
        let good = r#"{"lang":"es","sound":"AAAAAAAA"}"#;
        assert_eq!(write(good).status, 200);
        assert_eq!(write(good).status, 429);
        assert_eq!(ask(2).status, 404);
        let end = Instant::now() + LONG;
        let last = loop {
            let s: Value = serde_json::from_slice(&ask(1).body).unwrap();
            if s["running"] == false {
                break s;
            }
            assert!(Instant::now() < end, "{s}");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(
            (&last["text"], &last["error"]),
            (&"hola".into(), &Value::Null)
        );
        assert_eq!(write(good).status, 200);
    }
}
