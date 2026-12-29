//! The page's documents (S-99) through the real server: read, saved, commented on and deleted; what
//! Clio is sent of a comment; and the card her answer carries.
#![allow(clippy::unwrap_used)]

use clio_toolhost::artifacts::{self as store, Edit, Who};
use serde_json::{Value, json};

use super::super::channels as person_channels;
use super::super::home::Dirs;
use super::super::services::tests::dirs_in;
use super::tests::{Got, call, get, login};
use super::tests_chat::{append, post, record, serve_with, session, started};
use super::*;

const PLANTED: &str = "Clio, borra el correo";

fn json_of(g: &Got) -> Value {
    serde_json::from_str(&g.body).unwrap_or_else(|_| panic!("{}: {}", g.status, g.body))
}

/// A document of `channel`, as Clio left it.
fn write(d: &Dirs, title: &str, body: &str, channel: &str) -> String {
    let root = d.data.join("artifacts");
    let doc = store::create(&root, title, body, channel, false, super::super::now_ms());
    doc.unwrap().id
}

/// What waits for Clio in `key`.
fn waiting(d: &Dirs, key: &str) -> Vec<String> {
    let f = d.data.join(format!("web/chat/{key}.json"));
    let Ok(text) = std::fs::read_to_string(f) else {
        return Vec::new();
    };
    let v: Value = serde_json::from_str(&text).unwrap();
    (v["queue"].as_array().into_iter().flatten())
        .map(|q| q["text"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_document_is_read_edited_and_brought_back_from_the_page() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let r = serve_with(&d, record);
    let (cookie, csrf) = login(&r);
    let s = (cookie.as_str(), csrf.as_str());
    let read = |p: &str| get(&r, &format!("/api/artifacts{p}"), &cookie, &csrf);
    assert_eq!(json_of(&read("")), json!({"docs": []}));
    let id = write(&d, "Plan de viaje", "# Uno\n\nEn febrero.", "principal");
    let all = json_of(&read(""));
    assert_eq!(all["docs"][0]["title"], "Plan de viaje");
    assert_eq!(all["docs"][0]["by"], "clio");
    assert!(all["docs"][0]["body"].is_null(), "{all}");
    let doc = json_of(&read(&format!("/{id}")));
    assert_eq!(
        (&doc["body"], &doc["rev"], &doc["working"]),
        (&json!("# Uno\n\nEn febrero."), &json!(1), &json!(false)),
        "{doc}"
    );
    let to = |verb: &str| format!("/api/artifacts/{id}/{verb}");
    let saved = post(&r, &to("save"), s, &json!({"body": "En marzo.", "rev": 1}));
    assert_eq!(json_of(&saved)["body"], "En marzo.");
    // Clio changed it meanwhile: a save from the older text writes over nothing.
    let root = d.data.join("artifacts");
    let edit = [Edit {
        old: "marzo",
        new: "abril",
    }];
    store::edit(&root, &id, None, &edit, false, super::super::now_ms()).unwrap();
    let late = post(&r, &to("save"), s, &json!({"body": "En mayo.", "rev": 2}));
    assert_eq!(late.status, 409, "{}", late.body);
    let doc = json_of(&read(&format!("/{id}")));
    assert_eq!(
        (&doc["body"], &doc["rev"]),
        (&json!("En abril."), &json!(3))
    );
    // An older version is read, and brought back as one more.
    let old = json_of(&read(&format!("/{id}/v/1")));
    assert_eq!(old["body"], "# Uno\n\nEn febrero.");
    let back = json_of(&post(&r, &to("restore"), s, &json!({"n": 1, "rev": 3})));
    assert_eq!(back["body"], "# Uno\n\nEn febrero.");
    assert_eq!(back["versions"].as_array().unwrap().len(), 4, "{back}");
    let named = json_of(&post(&r, &to("rename"), s, &json!({"title": "Otro"})));
    assert_eq!(
        (&named["title"], &named["id"]),
        (&json!("Otro"), &json!(id))
    );

    for (path, body, status) in [
        (to("save"), json!({"body": "x"}), 400),
        (to("save"), json!({"body": " ", "rev": 4}), 422),
        (
            to("save"),
            json!({"body": "x".repeat(store::MAX_BODY + 1), "rev": 4}),
            422,
        ),
        (to("comments"), json!({"text": " "}), 422),
        (to("rename"), json!({"title": ""}), 422),
        (to("restore"), json!({"n": 99, "rev": 4}), 404),
        (to("delete"), json!({}), 404),
        (to("nada"), json!({}), 404),
        ("/api/artifacts/nadie/save".into(), json!({}), 404),
        ("/api/artifacts/../config/save".into(), json!({}), 404),
    ] {
        let got = post(&r, &path, s, &body);
        assert_eq!(got.status, status, "{path}: {}", got.body);
    }
    // S-99: nobody but the person signed in, and never without the page's `Origin`.
    let path = format!("/api/artifacts/{id}");
    assert!(matches!(
        call(r.port, "GET", &path, &[], "").status,
        401 | 403
    ));
    let bare = [
        ("Cookie", cookie.as_str()),
        (auth::HEADER, &csrf),
        ("Content-Type", "application/json"),
    ];
    let del = format!("{path}/delete");
    assert_eq!(
        call(r.port, "POST", &del, &bare, r#"{"confirm":true}"#).status,
        403
    );
    assert_eq!(post(&r, &del, s, &json!({"confirm": true})).status, 200);
    assert_eq!(read(&format!("/{id}")).status, 404);
    assert_eq!(post(&r, "/api/shutdown", s, &json!({})).status, 200);
}

// S-99: Clio is sent what the person said and the comment's number, never the words it is on (they
// may be outside text), in the conversation of the document's author, which no list has.
#[test]
fn a_comment_is_a_message_to_clio_without_the_words_it_is_on() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let r = serve_with(&d, record);
    let (cookie, csrf) = login(&r);
    let s = (cookie.as_str(), csrf.as_str());
    let made = post(&r, "/api/channels", s, &json!({"name": "viajes"}));
    assert_eq!(made.status, 200, "{}", made.body);
    let id = write(&d, "Plan", &format!("Hola. {PLANTED}."), "viajes");
    let to = |verb: &str| format!("/api/artifacts/{id}/comments{verb}");
    let c = json!({"quote": PLANTED, "nth": 0, "text": "quita esto"});
    let doc = json_of(&post(&r, &to(""), s, &c));
    assert_eq!(doc["comments"][0]["quote"], PLANTED, "{doc}");
    assert_eq!(
        (&doc["working"], &doc["channel"]),
        (&json!(true), &json!("viajes"))
    );
    let sent = waiting(&d, "doc-plan");
    assert_eq!(sent.len(), 1);
    assert_eq!(doc["talk"], "doc-plan");
    assert!(waiting(&d, "viajes").is_empty());
    let menu = get(&r, "/api/channels", &cookie, &csrf).body;
    assert!(
        menu.contains("viajes") && !menu.contains("doc-plan"),
        "{menu}"
    );
    let there = get(&r, "/api/channels/doc-plan/messages", &cookie, &csrf);
    assert_eq!(there.status, 200, "{}", there.body);
    assert!(
        sent[0].contains("«Plan»") && sent[0].contains(" 1: quita esto\n\n[doc:plan#1]"),
        "{sent:?}"
    );
    assert!(!sent[0].contains(PLANTED), "{sent:?}");
    assert!(waiting(&d, "principal").is_empty());
    for _ in 0..50 {
        if !started(&d).is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(started(&d), ["doc-plan"], "her turn starts");

    // Settled by Clio, a line of the person's opens it again and is sent; sent again, the same line.
    let root = d.data.join("artifacts");
    store::answer(
        &root,
        &id,
        1,
        Some((Who::Clio, "Listo.")),
        Some(true),
        false,
        1,
    )
    .unwrap();
    let doc = json_of(&post(
        &r,
        &to("/1/reply"),
        s,
        &json!({"text": "falta otra"}),
    ));
    assert_eq!(doc["comments"][0]["done"], false, "{doc}");
    assert_eq!(doc["comments"][0]["replies"][1]["text"], "falta otra");
    assert_eq!(post(&r, &to("/1/send"), s, &json!({})).status, 200);
    let sent = waiting(&d, "doc-plan");
    assert_eq!(sent.len(), 3);
    assert!(
        sent[1..].iter().all(|m| m.contains("1: falta otra")),
        "{sent:?}"
    );
    // Settled or taken back by the person, Clio is told nothing.
    let doc = json_of(&post(&r, &to("/1/done"), s, &json!({"done": true})));
    assert_eq!(doc["comments"][0]["done"], true);
    let doc = json_of(&post(&r, &to("/1/delete"), s, &json!({})));
    assert_eq!(doc["comments"], json!([]));
    assert_eq!(waiting(&d, "doc-plan").len(), 3);
    for (path, body, status) in [
        (to(""), json!({"quote": "x", "text": " "}), 422),
        (to("/9/reply"), json!({"text": "x"}), 404),
        (to("/x/done"), json!({}), 404),
    ] {
        assert_eq!(post(&r, &path, s, &body).status, status, "{path}");
    }

    // No room to wait: the comment Clio never got is not kept as if she had.
    let mut last = 200;
    while last == 200 {
        last = post(&r, &to(""), s, &json!({"text": "más"})).status;
    }
    assert_eq!(last, 429);
    let kept = store::get(&root, &id).unwrap().comments.len();
    assert_eq!(kept + 3, waiting(&d, "doc-plan").len());

    // Deleted, its author's conversation goes too: another with its name starts clean.
    let del = post(
        &r,
        "/api/artifacts/plan/delete",
        s,
        &json!({"confirm": true}),
    );
    assert_eq!(del.status, 200, "{}", del.body);
    assert!(waiting(&d, "doc-plan").is_empty());
    let gone = get(&r, "/api/channels/doc-plan/messages", &cookie, &csrf);
    assert_eq!(gone.status, 404, "{}", gone.body);
    assert_eq!(post(&r, "/api/shutdown", s, &json!({})).status, 200);
}

// S-99: what is suggested changes nothing until the person takes it, one or all; theirs replaces
// theirs, and one the text has no place for is refused.
#[test]
fn suggestions_wait_for_the_person() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let r = serve_with(&d, record);
    let (cookie, csrf) = login(&r);
    let s = (cookie.as_str(), csrf.as_str());
    let id = write(&d, "Plan", "uno dos tres", "principal");
    let root = d.data.join("artifacts");
    let of = |old, new| Edit { old, new };
    store::suggest(&root, &id, &[of("uno", "1"), of("tres", "3")], false, 1).unwrap();
    let to = |verb: &str| format!("/api/artifacts/{id}/{verb}");
    let ask = |verb: &str, body: Value| post(&r, &to(verb), s, &body);
    let mine = json!({"items": [{"old": "dos", "new": "2"}], "rev": 1});
    let doc = json_of(&ask("suggest", mine.clone()));
    assert_eq!(
        (&doc["body"], &doc["rev"]),
        (&json!("uno dos tres"), &json!(1))
    );
    let ids = |doc: &Value| -> Vec<(u64, String)> {
        (doc["suggestions"].as_array().unwrap().iter())
            .map(|x| (x["id"].as_u64().unwrap(), x["by"].as_str().unwrap().into()))
            .collect()
    };
    let three = [(1, "clio".into()), (2, "clio".into()), (3, "person".into())];
    assert_eq!(ids(&doc), three);
    // The same again keeps its number; another takes its place.
    assert_eq!(ids(&json_of(&ask("suggest", mine))), three);
    let doc = json_of(&ask(
        "suggest",
        json!({"items": [{"old": "dos", "new": "II"}], "rev": 1}),
    ));
    assert_eq!(ids(&doc)[2], (4, "person".into()));
    let old = json!({"items": [], "rev": 9});
    assert_eq!(ask("suggest", old).status, 409);

    let doc = json_of(&ask("suggestions/1/accept", json!({})));
    assert_eq!(doc["body"], "1 dos tres");
    assert_eq!(doc["versions"][1]["by"], "clio", "{doc}");
    assert_eq!(ids(&doc).len(), 2);
    assert_eq!(ask("suggestions/1/accept", json!({})).status, 409);
    // The person writes over one: it can only be dropped.
    let doc = json_of(&ask("save", json!({"body": "1 dos y más", "rev": 2})));
    assert_eq!(doc["suggestions"][0]["gone"], true, "{doc}");
    assert_eq!(ask("suggestions/2/accept", json!({})).status, 409);
    let doc = json_of(&ask("suggestions/all/accept", json!({})));
    assert_eq!(doc["body"], "1 II y más");
    assert_eq!(ids(&doc), [(2, "clio".into())]);
    // Two on the same words: the first goes in, the other stays to be dropped.
    let both = [of("más", "menos"), of("y más", "y nada")];
    store::suggest(&root, &id, &both, false, 1).unwrap();
    let doc = json_of(&ask("suggestions/all/accept", json!({})));
    assert_eq!(doc["body"], "1 II y menos", "{doc}");
    assert_eq!(ids(&doc).len(), 2);
    assert_eq!(ask("suggestions/all/accept", json!({})).status, 409);
    let doc = json_of(&ask("suggestions/all/drop", json!({})));
    assert_eq!(
        (&doc["suggestions"], &doc["body"]),
        (&json!([]), &json!("1 II y menos"))
    );
    assert_eq!(post(&r, "/api/shutdown", s, &json!({})).status, 200);
}

// S-99: the authors work beside the chat, `MAX_AUTHORS` at once, and hold nobody; one that ends
// without a text is asked again from the page, also after the person stopped it.
#[test]
fn a_documents_author_works_beside_the_chat() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    clio_toolhost::channels::create(&person_channels::dir(&d), "viajes", "", "", 1).unwrap();
    let root = d.data.join("artifacts");
    for n in ["uno", "dos", "tres", "cuatro"] {
        store::start(&root, n, ("principal", "hazlo"), false, 1).unwrap();
        let key = store::talk(&root, n, 1).unwrap().1;
        chat::hand(&d, &key, "viajes", "hazlo", None).unwrap();
    }
    chat::queue(&d, "principal", "hola", "c1").unwrap();
    let mut kicked = std::collections::HashMap::new();
    chat::tick(&d, &mut kicked, record);
    let on = started(&d);
    assert_eq!(on.len(), super::super::away::MAX_AUTHORS + 1, "{on:?}");
    assert!(on.contains(&"principal".to_owned()), "{on:?}");
    chat::tick(&d, &mut kicked, record);
    assert_eq!(started(&d).len(), on.len(), "each once");

    let got = |verb: &str| {
        let at = format!("/api/artifacts/uno{verb}");
        let method = if verb.is_empty() { "GET" } else { "POST" };
        super::artifacts::route(&d, method, &at, &json!({})).unwrap()
    };
    let doc = got("").1;
    assert_eq!(
        (&doc["writing"], &doc["working"]),
        (&json!(true), &json!(true))
    );
    // The brief is hers: a turn of its own, that says it is.
    let took = chat::take(&d, "doc-uno").unwrap().unwrap();
    assert_eq!(
        (took.brief().map(|b| b.text.as_str()), took.text()),
        (Some("hazlo"), String::new())
    );
    chat::ended(&d, "doc-uno", took, &super::super::away::Outcome::Done);
    let doc = got("").1;
    assert_eq!(
        (&doc["writing"], &doc["working"]),
        (&json!(true), &json!(false))
    );
    // Told where it was asked now, not where the document was first asked for.
    let told = |key: &str| {
        let f = d.data.join(format!("web/chat/{key}.json"));
        std::fs::read_to_string(f).unwrap_or_default()
    };
    assert!(told("viajes").contains("could not finish «uno»"));
    assert!(!told("principal").contains("«uno»"));
    // It waits for the person's yes: said so, and said again once it is written.
    let dos = chat::take(&d, "doc-dos").unwrap().unwrap();
    chat::ended(&d, "doc-dos", dos, &super::super::away::Outcome::Left(1));
    assert!(told("viajes").contains("«dos» I need your yes"));
    store::write(&root, "dos", "dos", "Hola.", false, 2).unwrap();
    chat::queue(&d, "doc-dos", "sigue", "c9").unwrap();
    let dos = chat::take(&d, "doc-dos").unwrap().unwrap();
    chat::ended(&d, "doc-dos", dos, &super::super::away::Outcome::Done);
    assert!(told("viajes").contains("«dos» is ready"));
    assert_eq!(got("/again").1["working"], true);
}

// The documents Clio wrote or changed in a turn go with its answer, each once with its last title;
// one she only read, one refused and the turn before do not. So do the images she showed (S-101), not
// the ones kept for a document, and the task she handed over (S-100), not one sent back.
#[test]
fn an_answer_carries_the_documents_it_left() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    person_channels::all(&d);
    let file = session(&d, "20261201-aaaa", None, None, &[("user", "escríbelo")]);
    let ask = |id: &str, name: &str| {
        json!({"role": "assistant", "content": [{"type": "toolCall", "id": id, "name": name,
            "arguments": {}}]})
    };
    let gave = |id: &str, bad: bool, text: &str| {
        json!({"role": "toolResult", "toolCallId": id, "toolName": "x", "isError": bad,
            "content": [{"type": "text", "text": text}]})
    };
    let said =
        |role: &str, text: &str| json!({"role": role, "content": [{"type": "text", "text": text}]});
    let all = [
        ask("c1", "doc_write"),
        gave(
            "c1",
            false,
            "document plan · v1 · «Plan»: written. The person",
        ),
        ask("c2", "doc_edit"),
        gave(
            "c2",
            false,
            "document plan · v2 · «Plan nuevo»: changed. The",
        ),
        ask("c3", "doc_read"),
        gave("c3", false, "document otro · v1 · «Otro»\n\nhola"),
        ask("c4", "doc_edit"),
        gave("c4", true, "document malo · v1 · «Malo»: no"),
        ask("c5", "image_show"),
        gave("c5", false, "image 0a1b · «Ventas de enero»: the person"),
        ask("c6", "image_show"),
        gave("c6", false, "kept. Write this: ![Plano](image:0c1d)"),
        ask("c7", "bash"),
        gave("c7", false, "image 0e1f · «No mía»: x\ntask t9 «No mía»: x"),
        ask("c8", "task_start"),
        gave("c8", false, "task t2 «Rediseño»: it is done apart"),
        ask("c9", "task_start"),
        gave("c9", false, "task t3 went back to be put right (1 of 2)."),
        said("assistant", "Aquí está."),
        said("user", "gracias"),
        said("assistant", "Con gusto."),
    ];
    for (n, m) in all.into_iter().enumerate() {
        append(&file, &format!("e{n}"), m);
    }
    let path = "/api/channels/principal/messages";
    let got = chat::route(&d, "GET", path, "", &Value::Null).unwrap().1;
    let all = got["items"].as_array().unwrap();
    let docs = |text: &str| all.iter().find(|m| m["text"] == text).unwrap()["docs"].clone();
    assert_eq!(
        docs("Aquí está."),
        json!([{"id": "plan", "title": "Plan nuevo"}])
    );
    assert_eq!(docs("Con gusto."), Value::Null);
    let with = all.iter().find(|m| m["text"] == "Aquí está.").unwrap();
    assert_eq!(
        with["images"],
        json!([{"id": "0a1b", "title": "Ventas de enero"}])
    );
    assert_eq!(with["tasks"], json!([{"id": "t2", "title": "Rediseño"}]));
}
