//! The memory explorer's API against a real memory file: what the map shows, and that every edit
//! is the person's, with the engine's own refusals.

use clio_brain::memory_link::{EmbedModel, MemoryLink};
use clio_memory::{
    Category, Embedder, MemoryId, MemoryType, Origin, Proposal, Quota, Relation, ScopeId, State,
};

use super::*;

/// A write of the page: its `Origin`, JSON, the cookie and the key.
fn send(r: &Running, method: &str, path: &str, s: &(String, String), body: &Value) -> Got {
    let origin = auth::origin(r.port);
    call(
        r.port,
        method,
        path,
        &[
            ("Origin", origin.as_str()),
            ("Content-Type", "application/json"),
            ("Cookie", s.0.as_str()),
            (auth::HEADER, s.1.as_str()),
        ],
        &body.to_string(),
    )
}

fn read_json(r: &Running, path: &str, s: &(String, String)) -> Value {
    let got = get(r, path, &s.0, &s.1);
    assert_eq!(got.status, 200, "{path}: {}", got.body);
    serde_json::from_str(&got.body).unwrap()
}

fn link(d: &Dirs) -> MemoryLink {
    MemoryLink::open_write(&d.data, &EmbedModel::none())
        .unwrap()
        .for_person()
}

/// The ids of a graph's nodes, and its edges as `(source, target, type)`.
fn shape(g: &Value) -> (Vec<i64>, Vec<(i64, i64, String)>) {
    let mut nodes: Vec<i64> = g["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_i64().unwrap())
        .collect();
    nodes.sort_unstable();
    let mut edges: Vec<(i64, i64, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["source"].as_i64().unwrap(),
                e["target"].as_i64().unwrap(),
                e["type"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    edges.sort();
    (nodes, edges)
}

const TOPICS: [(&str, [&str; 4]); 12] = [
    ("despliegue", ["systemd", "timer", "binario", "release"]),
    ("memoria", ["sueño", "cuarentena", "vectores", "bloques"]),
    ("seguridad", ["jaula", "baúl", "llaves", "bypass"]),
    ("modelo", ["proveedor", "esfuerzo", "tokens", "caché"]),
    ("página", ["sesión", "cookie", "mapa", "tema"]),
    ("chat", ["caja", "aprobación", "ventana", "teclas"]),
    ("servicios", ["ronda", "despertar", "ausencia", "registro"]),
    ("perfil", ["Iván", "Medellín", "español", "commits"]),
    ("pruebas", ["mutación", "CI", "clippy", "flake"]),
    ("skills", ["instalar", "sha256", "frontmatter", "catálogo"]),
    ("mcp", ["servidor", "OAuth", "herramienta", "puente"]),
    ("datos", ["SQLite", "export", "colmena", "nube"]),
];

const PROJECTS: [&str; 4] = ["clio", "clio-memory", "web", "notas"];

/// A memory of `n` memories and about `edges` relations, grouped by topic as a real one is (most
/// relations inside a topic), across the personal place, the lessons and four projects, said
/// by the person, the agent and outside content. Its ids, in order.
pub(crate) fn synthetic(d: &Dirs, n: usize, edges: usize) -> Vec<MemoryId> {
    let link = link(d);
    let e = link.engine();
    let a = link.actors();
    let big = Quota {
        max: u32::MAX / 2,
        window_secs: 3600,
    };
    for actor in [a.persona, a.agente, a.sesion] {
        e.set_quota(actor, big).unwrap();
    }
    let scopes = e.scopes().unwrap();
    let scope = |name: &str| -> ScopeId {
        scopes
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.id)
            .unwrap_or_else(|| e.create_scope(name, "es").unwrap())
    };
    let mut places = vec![link.scope(), scope("lecciones")];
    places.extend(PROJECTS.iter().map(|p| scope(&format!("proyecto:{p}"))));
    // A tiny fixed generator: the same memory every time.
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = move |m: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % m as u64).unwrap()
    };
    let mut ids = Vec::with_capacity(n);
    let mut topic_of = Vec::with_capacity(n);
    for i in 0..n {
        let t = next(TOPICS.len());
        let (topic, words) = TOPICS[t];
        let (w1, w2) = (words[next(4)], words[next(4)]);
        let category = Category::ALL[(t + next(3)) % Category::ALL.len()];
        let (actor, origin, kind) = match next(10) {
            0..=1 => (a.persona, Origin::User, MemoryType::Semantic),
            2..=7 => (a.agente, Origin::Agent, MemoryType::Semantic),
            8 => (a.agente, Origin::External, MemoryType::Procedural),
            _ => (a.sesion, Origin::Agent, MemoryType::Episodic),
        };
        let place = places[(t + next(2)) % places.len()];
        let o = e
            .propose(Proposal {
                scope: place,
                actor,
                kind,
                content: format!(
                    "Qué: {topic} con {w1} y {w2}, caso {i} · Por qué: lo que se vio en la sesión {} · Dónde: {topic}/{w1}",
                    i / 7
                ),
                topic_key: None,
                origin,
                session: Some(format!("s{}", i / 7)),
                episode: Some(format!("s{}", i / 7)),
                source: Some("sintética".into()),
                valid_from: None,
                valid_to: None,
                title: Some(format!("{topic}: {w1} y {w2} ({i})")),
                category: Some(category),
                channel: None,
            })
            .unwrap();
        assert_eq!(o.state, State::Active);
        ids.push(o.memory);
        topic_of.push(t);
    }
    let mut by_topic: Vec<Vec<usize>> = vec![Vec::new(); TOPICS.len()];
    for (i, t) in topic_of.iter().enumerate() {
        by_topic[*t].push(i);
    }
    let kinds = [
        Relation::Related,
        Relation::Related,
        Relation::Compatible,
        Relation::Scoped,
        Relation::ConflictsWith,
    ];
    for _ in 0..edges {
        let s = next(n);
        let near = &by_topic[topic_of[s]];
        let t = if next(10) < 8 {
            near[next(near.len())]
        } else {
            next(n)
        };
        if s != t {
            let r = kinds[next(kinds.len())];
            e.relate(ids[s], ids[t], r, "jev", 0.5 + next(50) as f32 / 100.0)
                .unwrap();
        }
    }
    let _ = e.pin(ids[0], a.persona);
    ids
}

// The map has every active memory the person can see, from every place, and every relation
// between them; a forgotten one and a «no relation» are not on it.
#[test]
fn the_graph_has_every_memory_and_relation() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let ids = synthetic(&d, 40, 60);
    let l = link(&d);
    l.forget_as_person(ids[5]).unwrap();
    l.unrelate_as_person(ids[1], ids[2]).unwrap();
    l.block_add("reglas", "Responde en español").unwrap();
    // What the engine says the memory holds, read on its own.
    let mut want_nodes: Vec<i64> = l
        .reading_scopes()
        .into_iter()
        .flat_map(|s| l.engine().list(s, Some(State::Active), None).unwrap())
        .map(|r| r.id.0)
        .collect();
    want_nodes.sort_unstable();
    let mut want_edges: Vec<(i64, i64, String)> = Vec::new();
    for id in &want_nodes {
        for r in l.engine().relations(MemoryId(*id)).unwrap() {
            let e = (r.source.0, r.target.0, r.relation.label().to_owned());
            let live = want_nodes.contains(&e.0) && want_nodes.contains(&e.1);
            if live && r.relation != Relation::NotConflict && !want_edges.contains(&e) {
                want_edges.push(e);
            }
        }
    }
    want_edges.sort();
    drop(l);
    let r = start(&d);
    let s = login(&r);
    let g = read_json(&r, "/api/memory/graph", &s);
    let (nodes, edges) = shape(&g);
    assert_eq!(nodes.len(), 40, "39 of the synthetic ones and the rule");
    assert_eq!(nodes, want_nodes);
    assert!(!nodes.contains(&ids[5].0));
    assert!(!edges.is_empty());
    assert_eq!(edges, want_edges);
    assert!(edges.iter().all(|e| e.2 != "not_conflict"));
    assert_eq!(g["capabilities"]["sectors"], true);
    assert_eq!(g["capabilities"]["near"], false);
    let find = |id: i64| {
        g["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["id"] == id)
            .unwrap()
            .clone()
    };
    let first = find(ids[0].0);
    assert_eq!(first["pinned"], true);
    assert!(first["title"].as_str().unwrap().contains("(0)"));
    for n in g["nodes"].as_array().unwrap() {
        assert!(["persona", "agente", "externo"].contains(&n["actor"].as_str().unwrap()));
        assert!(["personal", "lessons", "project"].contains(&n["place"].as_str().unwrap()));
        assert_eq!(n["place"] == "project", n["project"].is_string(), "{n}");
    }
    let rule = g["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["block"] == "reglas")
        .unwrap();
    assert_eq!(rule["actor"], "persona");
    // No memory yet: an empty map, and no file made by looking.
    let t2 = tempfile::tempdir().unwrap();
    let d2 = dirs_in(t2.path());
    let r2 = start(&d2);
    let s2 = login(&r2);
    let g = read_json(&r2, "/api/memory/graph", &s2);
    assert_eq!(shape(&g), (vec![], vec![]));
    let b = read_json(&r2, "/api/memory/blocks", &s2);
    assert_eq!(b["blocks"].as_array().unwrap().len(), 4);
    assert!(!MemoryLink::db_path(&d2.data).exists());
}

// One memory whole: its text cleaned, its relations both ways, its history.
#[test]
fn a_memory_comes_whole_and_clean() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let ids = synthetic(&d, 12, 0);
    let l = link(&d);
    // Straight to the engine, as another tool could write it: the page cleans what it shows.
    let id = l
        .engine()
        .propose(Proposal {
            scope: l.scope(),
            actor: l.actors().persona,
            kind: MemoryType::Semantic,
            content: "Mi \u{202e}nombre\u{200b} es\x1b[31m Iván".into(),
            topic_key: None,
            origin: Origin::User,
            session: None,
            episode: None,
            source: None,
            valid_from: None,
            valid_to: None,
            title: None,
            category: None,
            channel: None,
        })
        .unwrap()
        .memory;
    l.relate_as_person(id, ids[1], Relation::Related).unwrap();
    l.relate_as_person(ids[2], id, Relation::Scoped).unwrap();
    drop(l);
    let r = start(&d);
    let s = login(&r);
    let m = read_json(&r, &format!("/api/memory/{}", id.0), &s);
    let text = m["memory"]["text"].as_str().unwrap();
    assert_eq!(text, "Mi nombre es [31m Iván");
    assert!(!text.chars().any(|c| c.is_control() || c == '\u{202e}'));
    assert_eq!(m["memory"]["actor"], "persona");
    let rels = m["relations"].as_array().unwrap();
    assert_eq!(rels.len(), 2, "{rels:?}");
    assert!(
        rels.iter()
            .any(|x| x["id"] == ids[2].0 && x["type"] == "scoped")
    );
    assert!(rels.iter().all(|x| x["by"] == "persona"));
    assert_eq!(m["history"][0]["actor"], "persona");
    assert_eq!(
        get(&r, "/api/memory/999999", &s.0, &s.1).status,
        404,
        "a memory that is not there"
    );
    assert_eq!(get(&r, "/api/memory/nada", &s.0, &s.1).status, 404);
}

// An edit from the page is the person's: signed `persona`, origin user, the old one replaced and
// in the log; title and category go with it.
#[test]
fn an_edit_is_recorded_as_the_person() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let ids = synthetic(&d, 6, 4);
    let old = ids[3];
    let r = start(&d);
    let s = login(&r);
    let got = send(
        &r,
        "PATCH",
        &format!("/api/memory/{}", old.0),
        &s,
        &json!({"text": "Qué: el mapa se colorea por categoría", "title": "Mapa por categoría", "category": "decision"}),
    );
    assert_eq!(got.status, 200, "{}", got.body);
    let v: Value = serde_json::from_str(&got.body).unwrap();
    let new = MemoryId(v["id"].as_i64().unwrap());
    assert_ne!(new, old);
    let l = link(&d);
    let row = l.get(new).unwrap();
    assert_eq!(l.actor_name(row.actor), "persona");
    assert_eq!(row.origin, Origin::User);
    assert_eq!(row.title.as_deref(), Some("Mapa por categoría"));
    assert_eq!(row.category, Some(Category::Decision));
    assert_eq!(l.get(old).unwrap().state, State::Replaced);
    let op = l
        .engine()
        .operation(clio_memory::OpId(v["op"].as_i64().unwrap()));
    assert_eq!(l.actor_name(op.unwrap().actor), "persona");
    drop(l);
    // The same text again changes nothing, and says so.
    let got = send(
        &r,
        "PATCH",
        &format!("/api/memory/{}", new.0),
        &s,
        &json!({"text": "Qué: el mapa se colorea por categoría", "title": "Otro"}),
    );
    assert_eq!(got.status, 422, "{}", got.body);
    // Pin and unpin, as the person.
    let pin = |on: bool| {
        send(
            &r,
            "POST",
            &format!("/api/memory/{}/pin", new.0),
            &s,
            &json!({ "pinned": on }),
        )
        .status
    };
    let pinned = || {
        let l = link(&d);
        l.is_pinned(&l.get(new).unwrap())
    };
    assert_eq!(pin(true), 200);
    assert!(pinned());
    assert_eq!(pin(false), 200);
    assert!(!pinned());
    for bad in [
        json!({"text": "x", "category": "nada"}),
        json!({"txt": "x"}),
    ] {
        let got = send(&r, "PATCH", &format!("/api/memory/{}", new.0), &s, &bad);
        assert_eq!(got.status, 400, "{bad}");
    }
}

// A text that looks like a key is refused with the engine's words, and nothing changes.
#[test]
fn a_secret_looking_text_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let ids = synthetic(&d, 4, 0);
    let r = start(&d);
    let s = login(&r);
    // Made here, not written in the source: no scanner should take it for a real one.
    let key = format!("sk-ant-api03-{}", "Q7".repeat(24));
    let edit =
        |id: MemoryId, body: Value| send(&r, "PATCH", &format!("/api/memory/{}", id.0), &s, &body);
    let got = edit(ids[1], json!({ "text": format!("la llave es {key}") }));
    assert_eq!(got.status, 422, "{}", got.body);
    assert!(got.body.contains("secret"), "{}", got.body);
    assert!(!got.body.contains(&key));
    let got = edit(ids[1], json!({ "text": "otra cosa", "title": key }));
    assert_eq!(got.status, 422, "{}", got.body);
    assert_eq!(link(&d).get(ids[1]).unwrap().state, State::Active);
    let got = send(
        &r,
        "PATCH",
        "/api/memory/blocks",
        &s,
        &json!({"op": "add", "block": "reglas", "text": format!("usa {key}")}),
    );
    assert_eq!(got.status, 422, "{}", got.body);
    assert!(link(&d).block_rows("reglas").unwrap().is_empty());
}

// Forget sends to quarantine as the person; its change, reverted, brings it back.
#[test]
fn forget_then_revert_restores() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let ids = synthetic(&d, 5, 0);
    let r = start(&d);
    let s = login(&r);
    let got = send(
        &r,
        "POST",
        &format!("/api/memory/{}/forget", ids[2].0),
        &s,
        &json!({}),
    );
    assert_eq!(got.status, 200, "{}", got.body);
    let op = serde_json::from_str::<Value>(&got.body).unwrap()["op"].clone();
    let l = link(&d);
    assert_eq!(l.get(ids[2]).unwrap().state, State::Quarantine);
    let done = l
        .engine()
        .operation(clio_memory::OpId(op.as_i64().unwrap()));
    assert_eq!(l.actor_name(done.unwrap().actor), "persona");
    drop(l);
    let (nodes, _) = shape(&read_json(&r, "/api/memory/graph", &s));
    assert!(!nodes.contains(&ids[2].0));
    let got = send(&r, "POST", "/api/memory/revert", &s, &json!({ "op": op }));
    assert_eq!(got.status, 200, "{}", got.body);
    assert_eq!(link(&d).get(ids[2]).unwrap().state, State::Active);
    let (nodes, _) = shape(&read_json(&r, "/api/memory/graph", &s));
    assert!(nodes.contains(&ids[2].0));
    // A memory of the person's block is forgotten in the block, not from the map.
    let rule = link(&d).block_add("reglas", "Sin emojis").unwrap().id;
    let got = send(
        &r,
        "POST",
        &format!("/api/memory/{}/forget", rule.0),
        &s,
        &json!({}),
    );
    assert_eq!(got.status, 422, "{}", got.body);
    assert_eq!(link(&d).get(rule).unwrap().state, State::Active);
}

// The person relates two memories and takes the relation away again.
#[test]
fn relations_are_added_and_removed() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let ids = synthetic(&d, 5, 0);
    let r = start(&d);
    let s = login(&r);
    let pair = json!({"source": ids[0].0, "target": ids[3].0, "type": "compatible"});
    let got = send(&r, "POST", "/api/memory/relations", &s, &pair);
    assert_eq!(got.status, 200, "{}", got.body);
    let (_, edges) = shape(&read_json(&r, "/api/memory/graph", &s));
    assert_eq!(edges, vec![(ids[0].0, ids[3].0, "compatible".into())]);
    let rel = link(&d).engine().relations(ids[0]).unwrap();
    assert_eq!(rel[0].by, "persona");
    let got = send(&r, "DELETE", "/api/memory/relations", &s, &pair);
    assert_eq!(got.status, 200, "{}", got.body);
    assert!(shape(&read_json(&r, "/api/memory/graph", &s)).1.is_empty());
    for bad in [
        json!({"source": ids[0].0, "target": ids[0].0}),
        json!({"source": ids[0].0, "target": 99_999}),
    ] {
        let got = send(&r, "POST", "/api/memory/relations", &s, &bad);
        assert!([404, 422].contains(&got.status), "{bad}: {}", got.body);
    }
    let bad = json!({"source": ids[0].0, "target": ids[1].0, "type": "not_conflict"});
    assert_eq!(
        send(&r, "POST", "/api/memory/relations", &s, &bad).status,
        400
    );
}

// The person's blocks are read and written from the page, as the person.
#[test]
fn blocks_are_read_and_written() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    synthetic(&d, 2, 0);
    let r = start(&d);
    let s = login(&r);
    let edit = |body: Value| {
        let got = send(&r, "PATCH", "/api/memory/blocks", &s, &body);
        assert_eq!(got.status, 200, "{body}: {}", got.body);
        serde_json::from_str::<Value>(&got.body).unwrap()
    };
    let entries = |v: &Value, name: &str| -> Vec<(i64, String)> {
        v["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["name"] == name)
            .unwrap()["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["id"].as_i64().unwrap(),
                    e["text"].as_str().unwrap().into(),
                )
            })
            .collect()
    };
    edit(json!({"op": "add", "block": "identidad", "text": "Soy Clio"}));
    let v = edit(json!({"op": "add", "block": "identidad", "text": "Hablo claro"}));
    let ids = entries(&v, "identidad");
    assert_eq!(
        ids.iter().map(|e| e.1.as_str()).collect::<Vec<_>>(),
        ["Soy Clio", "Hablo claro"]
    );
    let v = edit(
        json!({"op": "replace", "block": "identidad", "id": ids[0].0, "text": "Soy Clio, tu agente"}),
    );
    let now = entries(&v, "identidad");
    assert_eq!(now[0].1, "Soy Clio, tu agente");
    let l = link(&d);
    assert_eq!(
        l.actor_name(l.get(MemoryId(now[0].0)).unwrap().actor),
        "persona"
    );
    drop(l);
    let v = edit(json!({"op": "remove", "block": "identidad", "id": now[1].0}));
    assert_eq!(entries(&v, "identidad").len(), 1);
    assert_eq!(
        entries(&read_json(&r, "/api/memory/blocks", &s), "identidad").len(),
        1
    );
    let got = send(
        &r,
        "PATCH",
        "/api/memory/blocks",
        &s,
        &json!({"op": "add", "block": "otro", "text": "x"}),
    );
    assert_eq!(got.status, 422, "{}", got.body);
}

// Every address of the explorer needs the session (cookie and key), and a write its `Origin`.
#[test]
fn every_memory_address_needs_the_session() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let ids = synthetic(&d, 3, 0);
    let r = start(&d);
    let s = login(&r);
    let one = format!("/api/memory/{}", ids[0].0);
    let reads = [
        "/api/memory/graph",
        "/api/memory/graph?near=1",
        "/api/memory/blocks",
        "/api/memory/sectors",
        &one,
    ];
    for p in reads {
        assert_eq!(get(&r, p, &s.0, "").status, 401, "{p}");
        assert_eq!(get(&r, p, "", &s.1).status, 401, "{p}");
        assert_eq!(get(&r, p, &s.0, &s.1).status, 200, "{p}");
    }
    let pin = format!("{one}/pin");
    let forget = format!("{one}/forget");
    let writes = [
        ("PATCH", one.as_str()),
        ("POST", pin.as_str()),
        ("POST", forget.as_str()),
        ("POST", "/api/memory/revert"),
        ("POST", "/api/memory/relations"),
        ("DELETE", "/api/memory/relations"),
        ("PATCH", "/api/memory/blocks"),
        ("POST", "/api/memory/sectors"),
        ("PATCH", "/api/memory/sectors/1"),
        ("DELETE", "/api/memory/sectors/1"),
        ("POST", "/api/memory/sectors/1/memories"),
    ];
    let origin = auth::origin(r.port);
    let json_h = ("Content-Type", "application/json");
    for (m, p) in writes {
        let no_key = [
            ("Origin", origin.as_str()),
            json_h,
            ("Cookie", s.0.as_str()),
        ];
        assert_eq!(call(r.port, m, p, &no_key, "{}").status, 401, "{m} {p}");
        let no_origin = [
            json_h,
            ("Cookie", s.0.as_str()),
            (auth::HEADER, s.1.as_str()),
        ];
        assert_eq!(call(r.port, m, p, &no_origin, "{}").status, 403, "{m} {p}");
    }
    // A whole sector, without the key or without its `Origin`, is not made.
    let sector = json!({"name": "Fuera", "color": "#000000", "memories": [ids[0].0]}).to_string();
    let no_key = [
        ("Origin", origin.as_str()),
        json_h,
        ("Cookie", s.0.as_str()),
    ];
    let no_origin = [
        json_h,
        ("Cookie", s.0.as_str()),
        (auth::HEADER, s.1.as_str()),
    ];
    assert_eq!(
        call(r.port, "POST", "/api/memory/sectors", &no_key, &sector).status,
        401
    );
    assert_eq!(
        call(r.port, "POST", "/api/memory/sectors", &no_origin, &sector).status,
        403
    );
    // Nothing changed.
    assert_eq!(link(&d).get(ids[0]).unwrap().state, State::Active);
    assert!(link(&d).sectors().unwrap().is_empty());
}

/// Vectors from words: memories that share words are near.
struct Words;

impl Embedder for Words {
    fn model_id(&self) -> &str {
        "words-test"
    }
    fn dim(&self) -> usize {
        16
    }
    fn embed(&self, texts: &[&str]) -> clio_memory::Result<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|t| {
                let mut v = vec![0.01f32; 16];
                for w in t.split_whitespace() {
                    let h = w
                        .bytes()
                        .fold(7usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
                    v[h % 16] += 1.0;
                }
                v
            })
            .collect())
    }
}

// With a model, `near=1` adds each memory's nearest by meaning, each pair once, at most a few
// each; without `near`, none.
#[test]
fn near_edges_come_with_a_model() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    synthetic(&d, 30, 10);
    let model = || EmbedModel::from_embedder(std::sync::Arc::new(Words));
    let l = MemoryLink::open_write(&d.data, &model()).unwrap();
    assert!(l.embed_queue().unwrap() >= 30);
    drop(l);
    let lis = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = lis.local_addr().unwrap().port();
    let secret = auth::mint(&d, CODE_TTL).unwrap();
    let opts = Opts {
        port,
        doctor: doctor_says,
        log: |_| {},
        model: |_| EmbedModel::from_embedder(std::sync::Arc::new(Words)),
        tailnet: None,
        proc: super::super::tailnet::PROC,
        stop: Arc::default(),
        turn: |_, _, _| Ok(()),
        push: |_, _| Err("no push in tests".into()),
    };
    let dd = d.clone();
    let done = std::thread::spawn(move || serve(lis, dd, &opts));
    let r = Running {
        port,
        code: secret,
        done,
    };
    let s = login(&r);
    let g = read_json(&r, "/api/memory/graph?near=1", &s);
    assert_eq!(g["capabilities"]["near"], true);
    let near = g["near"].as_array().unwrap();
    assert!(near.len() >= 30, "{}", near.len());
    assert!(near.len() <= 30 * 5);
    let mut pairs: Vec<(i64, i64)> = near
        .iter()
        .map(|e| (e["source"].as_i64().unwrap(), e["target"].as_i64().unwrap()))
        .collect();
    assert!(pairs.iter().all(|(a, b)| a < b));
    pairs.dedup();
    assert_eq!(pairs.len(), near.len());
    assert!(
        near.iter()
            .all(|e| e["type"] == "near" && e["weight"].is_number())
    );
    let g = read_json(&r, "/api/memory/graph", &s);
    assert!(g["near"].as_array().unwrap().is_empty());
}

// The map of a memory of 5 000 memories and 20 000 relations comes fast (under 1 s in a release
// build; a debug build has more room). Writing those memories takes minutes in a debug build (one
// commit each), so it runs when asked: `cargo test --release -p clio-brain --bin clio
// a_big_memory_graph -- --ignored`.
#[test]
#[ignore = "writes 5 000 memories: run it with --ignored, best in a release build"]
fn a_big_memory_graph_comes_fast() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let at = std::time::Instant::now();
    synthetic(&d, 5_000, 20_000);
    eprintln!("synthetic memory of 5000/20000 made in {:?}", at.elapsed());
    let r = start(&d);
    let s = login(&r);
    let at = std::time::Instant::now();
    let got = get(&r, "/api/memory/graph", &s.0, &s.1);
    let took = at.elapsed();
    assert_eq!(got.status, 200);
    let g: Value = serde_json::from_str(&got.body).unwrap();
    assert_eq!(g["nodes"].as_array().unwrap().len(), 5_000);
    assert!(g["edges"].as_array().unwrap().len() > 15_000);
    let limit = if cfg!(debug_assertions) { 8.0 } else { 1.0 };
    eprintln!(
        "graph of 5000/{}: {took:?}, {} bytes",
        g["edges"].as_array().unwrap().len(),
        got.body.len()
    );
    assert!(took.as_secs_f64() < limit, "{took:?}");
}

/// Writes a synthetic memory where `CLIO_WEB_FIXTURE` says (a folder that will be Clio's data),
/// to look at the map with a big memory: `CLIO_WEB_FIXTURE=/tmp/x cargo test --release -p
/// clio-brain --bin clio synthetic_fixture -- --ignored`.
#[test]
#[ignore = "writes a fixture where CLIO_WEB_FIXTURE says"]
fn synthetic_fixture() {
    let root = std::path::PathBuf::from(std::env::var("CLIO_WEB_FIXTURE").unwrap());
    let d = dirs_in(&root);
    let n = std::env::var("CLIO_WEB_FIXTURE_N").map_or(5_000, |n| n.parse().unwrap());
    synthetic(&d, n, n * 4);
    let l = link(&d);
    for (b, text) in [
        (
            "identidad",
            "Soy Clio, el agente de Iván; trabajo en su máquina.",
        ),
        (
            "reglas",
            "Los commits van en español, con prefijo feat: o fix:.",
        ),
        ("reglas", "Nada de emojis en las respuestas."),
        (
            "preferencias",
            "Iván prefiere respuestas cortas y directas.",
        ),
        ("vigilancia", "Avisar si el CI de clio falla en main."),
    ] {
        l.block_add(b, text).unwrap();
    }
}

/// The page's sectors as `(name, color, members)`, from `/api/memory/sectors`.
fn sectors_of(r: &Running, s: &(String, String)) -> Vec<(String, String, Vec<i64>)> {
    read_json(r, "/api/memory/sectors", s)["sectors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            let members = x["members"].as_array().unwrap();
            (
                x["name"].as_str().unwrap().to_owned(),
                x["color"].as_str().unwrap().to_owned(),
                members.iter().map(|m| m.as_i64().unwrap()).collect(),
            )
        })
        .collect()
}

/// The sectors each node of the map says it is in.
fn node_sectors(g: &Value) -> std::collections::BTreeMap<i64, Vec<i64>> {
    g["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| {
            let s = n["sectors"].as_array().unwrap();
            (
                n["id"].as_i64().unwrap(),
                s.iter().map(|x| x.as_i64().unwrap()).collect(),
            )
        })
        .collect()
}

// A sector made from a selection is read back on the map: each of its memories says so, the map
// lists it with its name, color and size, and it is renamed, recolored, changed and deleted from
// the page. A memory can be in two.
#[test]
fn a_sector_is_made_read_back_changed_and_deleted() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let ids = synthetic(&d, 6, 0);
    let r = start(&d);
    let s = login(&r);
    let made = |body: Value| {
        let got = send(&r, "POST", "/api/memory/sectors", &s, &body);
        assert_eq!(got.status, 200, "{body}: {}", got.body);
        serde_json::from_str::<Value>(&got.body).unwrap()["id"]
            .as_i64()
            .unwrap()
    };
    let work =
        made(json!({"name": " Trabajo ", "color": "#3366FF", "memories": [ids[0].0, ids[1].0]}));
    let home = made(json!({"name": "Casa", "color": "#00aa00", "memories": [ids[1].0]}));
    let g = read_json(&r, "/api/memory/graph", &s);
    assert_eq!(g["capabilities"]["sectors"], true);
    let listed: Vec<(i64, &str, &str, u64)> = g["sectors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["id"].as_i64().unwrap(),
                x["name"].as_str().unwrap(),
                x["color"].as_str().unwrap(),
                x["size"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (work, "Trabajo", "#3366ff", 2),
            (home, "Casa", "#00aa00", 1)
        ]
    );
    let of = node_sectors(&g);
    assert_eq!(of[&ids[0].0], [work]);
    assert_eq!(of[&ids[1].0], [work, home]);
    assert!(of[&ids[2].0].is_empty());

    let at = |id: i64| format!("/api/memory/sectors/{id}");
    let got = send(
        &r,
        "PATCH",
        &at(work),
        &s,
        &json!({"name": "Oficina", "color": "#112233"}),
    );
    assert_eq!(got.status, 200, "{}", got.body);
    let got = send(
        &r,
        "POST",
        &format!("{}/memories", at(work)),
        &s,
        &json!({"add": [ids[2].0], "remove": [ids[0].0]}),
    );
    assert_eq!(got.status, 200, "{}", got.body);
    assert_eq!(
        sectors_of(&r, &s),
        [
            ("Oficina".into(), "#112233".into(), vec![ids[1].0, ids[2].0]),
            ("Casa".into(), "#00aa00".into(), vec![ids[1].0]),
        ]
    );
    let got = send(&r, "DELETE", &at(home), &s, &json!({}));
    assert_eq!(got.status, 200, "{}", got.body);
    let of = node_sectors(&read_json(&r, "/api/memory/graph", &s));
    assert_eq!(of[&ids[1].0], [work]);
    assert_eq!(send(&r, "DELETE", &at(home), &s, &json!({})).status, 404);
    // The memories stay where they were.
    assert_eq!(link(&d).get(ids[1]).unwrap().state, State::Active);
}

// The engine's refusals come back as 422 with its reason, and nothing is left half made: a name
// that looks like a key, a taken one, a bad color, a memory that is not active.
#[test]
fn a_bad_sector_is_refused_and_nothing_is_left() {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let ids = synthetic(&d, 4, 0);
    link(&d).forget_as_person(ids[3]).unwrap();
    let r = start(&d);
    let s = login(&r);
    let create = |body: Value| send(&r, "POST", "/api/memory/sectors", &s, &body);
    // Made here, not written in the source: no scanner should take it for a real one.
    // Short enough for a name (60 characters).
    let key = format!("ghp_{}", "Q7".repeat(18));
    let got = create(json!({"name": key, "color": "#000000"}));
    assert_eq!(got.status, 422, "{}", got.body);
    assert!(got.body.contains("key"), "{}", got.body);
    assert!(!got.body.contains(&key));
    let got = create(json!({"name": "Rojo", "color": "red"}));
    assert_eq!(got.status, 422, "{}", got.body);
    assert!(got.body.contains("#rrggbb"), "{}", got.body);
    // A memory not active: the sector it was to go in is not left behind.
    let got =
        create(json!({"name": "Viejo", "color": "#000000", "memories": [ids[0].0, ids[3].0]}));
    assert_eq!(got.status, 422, "{}", got.body);
    assert!(sectors_of(&r, &s).is_empty());
    assert_eq!(
        create(json!({"name": "Uno", "color": "#000000"})).status,
        200
    );
    let got = create(json!({"name": "UNO", "color": "#ffffff"}));
    assert_eq!(got.status, 422, "{}", got.body);
    assert_eq!(sectors_of(&r, &s).len(), 1);
    let got = send(
        &r,
        "PATCH",
        "/api/memory/sectors/999",
        &s,
        &json!({"name": "x", "color": "#000000"}),
    );
    assert_eq!(got.status, 404, "{}", got.body);
    let got = send(&r, "POST", "/api/memory/sectors", &s, &json!({"name": "x"}));
    assert_eq!(got.status, 400, "{}", got.body);
}

// The engine's sector refusals, in the person's Spanish.
#[test]
fn a_sector_refusal_comes_in_the_persons_language() {
    use super::super::super::setup::text::Lang;
    use clio_brain::memory_link::explain;
    let cases = [
        (
            explain(&clio_memory::Error::Sector(
                "the sector name looks like a key or token",
            )),
            "el nombre del sector parece una llave o un token",
        ),
        (
            explain(&clio_memory::Error::Sector("another sector has that name")),
            "ya hay un sector con ese nombre",
        ),
        (
            explain(&clio_memory::Error::InvalidState),
            "esa memoria no está activa: no entra en un sector",
        ),
        (
            explain(&clio_memory::Error::NotAllowed),
            "solo tú cambias los sectores",
        ),
    ];
    super::super::super::words::here(Some(Lang::Es));
    let es: Vec<String> = cases
        .iter()
        .map(|(en, _)| super::super::memory::said(en.clone()))
        .collect();
    super::super::super::words::here(Some(Lang::En));
    let en: Vec<String> = cases
        .iter()
        .map(|(en, _)| super::super::memory::said(en.clone()))
        .collect();
    super::super::super::words::here(None);
    assert_eq!(es, cases.iter().map(|c| c.1).collect::<Vec<_>>());
    assert_eq!(en, cases.iter().map(|c| c.0.clone()).collect::<Vec<_>>());
}

// The person's writes (`*_as_person`, the sectors among them) are the page's alone: no tool of
// the model, no chat command and no service calls one.
#[test]
fn only_the_page_calls_the_persons_writes() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = std::collections::BTreeSet::new();
    let mut todo = vec![src.clone()];
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
                continue;
            }
            let rel = p.strip_prefix(&src).unwrap().display().to_string();
            // Where they are made, and the tests.
            if rel == "memory_link.rs" || rel.contains("tests") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            let code = text.split("mod tests {").next().unwrap_or("");
            for (at, _) in code.match_indices("_as_person(") {
                let start = code[..at]
                    .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .map_or(0, |i| i + 1);
                found.insert((code[start..at].to_owned(), rel.clone()));
            }
        }
    }
    let files: std::collections::BTreeSet<&str> = found.iter().map(|(_, f)| f.as_str()).collect();
    assert_eq!(files, ["cli/web/memory.rs"].into(), "{found:?}");
    for f in [
        "create_sector",
        "update_sector",
        "delete_sector",
        "change_sector",
    ] {
        assert!(found.iter().any(|(n, _)| n == f), "{f}: {found:?}");
    }
}
