//! Manual check, with the person present: the real Claude bridge through the whole stack (Pi in
//! its jail, the guard, the tool host, Clio's skills), a conversation of several turns with a
//! tool call, then the same session resumed by a new Pi. It calls Anthropic with the person's
//! subscription: `cargo test -p clio-brain --test pi_stack claude -- --ignored --nocapture`.
//! `CLIO_TEST_RESUME=<file>[:<file>…]` also resumes a copy of each session file and asks one turn.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use crate::common::*;
use clio_brain::pi::launch::Secret;
use serde_json::{Value, json};

/// The `claude` connector's key as `clio` resolves it: `CLAUDE_CODE_OAUTH_TOKEN`, else the vault.
fn claude_key() -> Secret {
    use clio_vault::VaultClient;
    let c = clio_brain::connector::by_name("claude").unwrap();
    if let Some(v) = std::env::var(c.key_env)
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        return Secret::new(v.trim().to_owned());
    }
    let sock = std::env::var_os("XDG_RUNTIME_DIR")
        .map(|d| Path::new(&d).join("clio/vault-gateway.sock"))
        .filter(|s| s.exists())
        .expect("the vault is not running: clio vault start");
    VaultClient::new(&sock)
        .with_timeout(std::time::Duration::from_secs(2))
        .resolve(c.secret, "model", c.domain, "")
        .map(|v| Secret::new(v.expose()))
        .unwrap_or_else(|_| panic!("the claude key is not in the open vault: clio connect claude"))
}

/// The answer's text and every error the turn reported (a refused turn ends with no text).
fn answer(events: &[Value]) -> (String, Vec<String>) {
    let mut text = String::new();
    let mut errors = Vec::new();
    for e in events {
        let m = &e["message"];
        if e["type"] == "message_end" && m["role"] == "assistant" {
            for b in m["content"].as_array().into_iter().flatten() {
                if b["type"] == "text" {
                    text.push_str(b["text"].as_str().unwrap_or_default());
                }
            }
            if let Some(err) = m["errorMessage"].as_str() {
                errors.push(err.chars().take(300).collect());
            }
        }
        if e["type"] == "extension_error" {
            errors.push(e.to_string().chars().take(300).collect());
        }
    }
    (text, errors)
}

/// One turn: prints what came back and returns it.
fn turn(pi: &mut Pi, label: &str, message: &str) -> (String, Vec<String>, Vec<String>) {
    let events = pi.prompt(message);
    let (text, errors) = answer(&events);
    let tools: Vec<String> = tool_ends(&events).into_iter().map(|t| t.0).collect();
    println!("{label}: {text:?} tools={tools:?} errors={errors:?}");
    (text, errors, tools)
}

fn skills_of(w: &World) -> PathBuf {
    let root = w.tmp.path().canonicalize().unwrap().join("data/skills");
    let live = clio_toolhost::skills::live(&root).join("demo");
    std::fs::create_dir_all(&live).unwrap();
    std::fs::create_dir_all(root.join("records")).unwrap();
    std::fs::write(
        root.join("records/demo.json"),
        json!({"name": "demo", "enabled": true}).to_string(),
    )
    .unwrap();
    std::fs::write(
        live.join("SKILL.md"),
        "---\nname: demo\ndescription: \"Says hello. Use when the person wants a greeting.\"\n---\n\nSay hello.\n",
    )
    .unwrap();
    root
}

fn opts(w: &World, model: &str, session: Option<PathBuf>) -> Opts {
    let c = clio_brain::connector::by_name("claude").unwrap();
    Opts {
        skills: Some(skills_of(w)),
        provider: Some((c.pi_launch_provider(model), claude_key())),
        session,
        person: true,
        ..Opts::default()
    }
}

#[test]
#[ignore = "calls Anthropic with your subscription; needs the vault open and clio connect claude"]
fn claude_bridge_holds_a_conversation_with_a_tool_and_resumes_it() {
    let Some(node) = pi_available() else {
        return;
    };
    let model = std::env::var("CLIO_TEST_CLAUDE_MODEL").unwrap_or("claude-opus-5-6".into());
    let fake = fake_model::FakeModel::scripted(vec![]); // unused: the provider is Claude
    let w = world();
    w.put("notes.txt", "The word is TANGERINE.\n");
    let host = Toolhost::start_full(&w, true, None, None, None);

    let mut pi = Pi::start(
        &node,
        &w,
        &fake,
        Some(&host.socket),
        &opts(&w, &model, None),
    );
    let one = turn(&mut pi, "1", "Responde solo: uno");
    // The file is outside data: the session is marked and its notice section appears mid-session.
    let two = turn(
        &mut pi,
        "2",
        "Lee notes.txt con la herramienta read y responde solo con la palabra en mayúsculas que contiene.",
    );
    let three = turn(&mut pi, "3", "Responde solo: tres");
    let file = pi.state()["sessionFile"].as_str().unwrap().to_owned();
    pi.close();

    let mut pi = Pi::start(
        &node,
        &w,
        &fake,
        Some(&host.socket),
        &opts(&w, &model, Some(PathBuf::from(&file))),
    );
    let four = turn(
        &mut pi,
        "4 (resumed)",
        "¿Qué palabra había en notes.txt? Responde solo esa palabra, sin volver a leerlo.",
    );
    pi.close();

    assert!(one.0.to_lowercase().contains("uno"), "{one:?}");
    assert!(two.2.contains(&"read".to_owned()), "{two:?}");
    assert!(two.0.contains("TANGERINE"), "{two:?}");
    assert!(three.0.to_lowercase().contains("tres"), "{three:?}");
    assert!(four.0.contains("TANGERINE"), "{four:?}");
    assert!(four.2.is_empty(), "{four:?}");
    // Which sections each system message of the transcript brought (names sorted): a section that
    // first came mid-session is what the bridge has to put back in Pi's order.
    let sections: Vec<Vec<String>> = std::fs::read_to_string(&file)
        .unwrap()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|e| e["message"]["role"] == "system")
        .filter_map(|e| {
            e["message"]["sections"]
                .as_object()
                .map(|s| s.keys().cloned().collect())
        })
        .collect();
    println!("system sections: {sections:?}");

    // Sessions another Pi saved (copies: the originals are never opened).
    let resume = std::env::var("CLIO_TEST_RESUME").unwrap_or_default();
    for (i, src) in resume.split(':').filter(|s| !s.is_empty()).enumerate() {
        let name = Path::new(src).file_name().unwrap();
        let copy = w.sessions.join(name);
        std::fs::copy(src, &copy).unwrap();
        let mut pi = Pi::start(
            &node,
            &w,
            &fake,
            Some(&host.socket),
            &opts(&w, &model, Some(copy)),
        );
        turn(
            &mut pi,
            &format!("resume {i} {}", name.to_string_lossy()),
            "Responde solo: ok",
        );
        pi.close();
    }
}
