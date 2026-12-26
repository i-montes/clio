//! The page's settings, through the real server: what `GET /api/config` shows and what
//! `PATCH /api/config` writes or refuses, with the file checked byte for byte.
#![allow(clippy::unwrap_used)]

use std::os::unix::fs::PermissionsExt;

use serde_json::{Value, json};

use super::super::home::{Config, Dirs};
use super::super::services::tests::dirs_in;
use super::super::{sha_hex, write_private};
use super::auth;
use super::tests::{Got, Running, call, get, json_post, login, start};

/// A home with the factory config, plus keys of the person's own the page knows nothing of.
fn home() -> (tempfile::TempDir, Dirs) {
    let t = tempfile::tempdir().unwrap();
    let d = dirs_in(t.path());
    let mut v = serde_json::to_value(Config::default_with(Vec::new())).unwrap();
    v["mine"] = json!({"note": "kept"});
    v["model"]["last"] = json!({"claude": "claude-sonnet-5-5"});
    v["web"]["extra"] = json!(7);
    write_private(&d.config_file(), &serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    (t, d)
}

fn sha(d: &Dirs) -> String {
    sha_hex(&std::fs::read(d.config_file()).unwrap())
}

fn raw(d: &Dirs) -> Value {
    serde_json::from_slice(&std::fs::read(d.config_file()).unwrap()).unwrap()
}

struct Page {
    r: Running,
    cookie: String,
    csrf: String,
}

fn open(d: &Dirs) -> Page {
    let r = start(d);
    let (cookie, csrf) = login(&r);
    Page { r, cookie, csrf }
}

impl Page {
    fn patch(&self, body: &Value) -> Got {
        let h = json_post(self.r.port);
        let mut h: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
        h.extend([
            ("Cookie", self.cookie.as_str()),
            (auth::HEADER, self.csrf.as_str()),
        ]);
        call(self.r.port, "PATCH", "/api/config", &h, &body.to_string())
    }

    fn config(&self) -> Value {
        let got = get(&self.r, "/api/config", &self.cookie, &self.csrf);
        assert_eq!(got.status, 200, "{}", got.body);
        serde_json::from_str(&got.body).unwrap()
    }
}

fn json_of(got: &Got) -> Value {
    serde_json::from_str(&got.body).unwrap()
}

/// The field `section.name` of a `GET /api/config`.
fn field<'a>(cfg: &'a Value, section: &str, name: &str) -> &'a Value {
    cfg["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == section)
        .and_then(|s| {
            s["fields"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["name"] == name)
        })
        .unwrap_or_else(|| panic!("no {section}.{name}"))
}

/// Another value the field takes, for a round trip.
fn other(f: &Value) -> Value {
    let v = &f["value"];
    match f["kind"].as_str().unwrap() {
        "bool" => json!(!v.as_bool().unwrap()),
        "int" => {
            let n = v.as_u64().unwrap();
            json!(if n < f["max"].as_u64().unwrap() {
                n + 1
            } else {
                n - 1
            })
        }
        "float" => json!(0.5),
        "choice" => f["choices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| *c != v)
            .unwrap()
            .clone(),
        "multi" => json!(["delete", "control"]),
        "command" => json!(["python3", "/opt/my-adapter.py"]),
        "text" if f["name"] == "quiet" || f["name"] == "work" => json!("22:30-06:15"),
        "text" if f["name"] == "at" => json!("07:30"),
        "text" if f["name"] == "base_url" => json!("http://127.0.0.1:9911"),
        "text" => json!("some-name@2"),
        k => panic!("{k}"),
    }
}

// Every section's fields go out and come back as sent, through the file, and nothing else in it
// moves: not the other fields, not the keys the page does not know, not its 0600.
#[test]
fn every_section_round_trips_and_the_rest_of_the_file_stays() {
    let (_t, d) = home();
    let p = open(&d);
    let cfg = p.config();
    assert!(cfg["error"].is_null(), "{cfg}");
    let sections = cfg["sections"].as_array().unwrap();
    assert_eq!(sections.len(), 17);
    for s in sections {
        let id = s["id"].as_str().unwrap();
        let mut change = serde_json::Map::new();
        for f in s["fields"].as_array().unwrap() {
            if matches!(f["kind"].as_str(), Some("provider" | "model")) {
                continue;
            }
            change.insert(f["name"].as_str().unwrap().into(), other(f));
        }
        let before = raw(&d);
        let got = p.patch(&json!({ id: change, "confirm": true }));
        assert_eq!(got.status, 200, "{id}: {}", got.body);
        let back = json_of(&got);
        let after = raw(&d);
        for (name, sent) in &change {
            let f = field(&back, id, name);
            if f["kind"] == "command" {
                assert_eq!(f["set"], true);
                assert!(f["value"].is_null());
            } else {
                assert_eq!(&f["value"], sent, "{id}.{name}");
            }
            let in_file = if id == "mode" {
                &after["mode"]
            } else {
                &after[id][name]
            };
            assert_eq!(in_file, sent, "{id}.{name} in the file");
        }
        // Every other section exactly as it was.
        for (k, v) in after.as_object().unwrap() {
            if k != id {
                assert_eq!(&before[k], v, "{k} moved while {id} changed");
            }
        }
        assert_eq!(after["mine"], json!({"note": "kept"}));
        assert_eq!(after["web"]["extra"], 7);
        assert_eq!(after["model"]["last"]["claude"], "claude-sonnet-5-5");
        let mode = std::fs::metadata(d.config_file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // An optional field goes back to unset with null.
    let got = p.patch(&json!({"review": {"model": null}}));
    assert_eq!(got.status, 200, "{}", got.body);
    assert!(raw(&d)["review"].get("model").is_none());
    assert!(field(&json_of(&got), "review", "model")["value"].is_null());
}

// What `load` refuses, what it would quietly hold to its range, a value of another type, and a
// section or field it does not know: 422, naming the field, and the file not touched.
#[test]
fn what_load_would_refuse_or_change_is_refused_and_nothing_is_written() {
    let (_t, d) = home();
    let p = open(&d);
    let sha0 = sha(&d);
    let cases = [
        (
            json!({"web": {"port": 80}}),
            Some("web.port"),
            Some((1024, 65535)),
        ),
        (
            json!({"session": {"context_cap_ratio": 0.9}}),
            Some("session.context_cap_ratio"),
            None,
        ),
        (
            json!({"session": {"context_cap_tokens": 300_000}}),
            Some("session.context_cap_tokens"),
            None,
        ),
        (
            json!({"subagent": {"max_per_call": 9}}),
            Some("subagent.max_per_call"),
            Some((1, 8)),
        ),
        (
            json!({"away": {"max_turns": 31}}),
            Some("away.max_turns"),
            Some((1, 30)),
        ),
        (
            json!({"round": {"max_mcp_calls": 201}}),
            Some("round.max_mcp_calls"),
            Some((0, 200)),
        ),
        (
            json!({"review": {"threshold": 1.5}}),
            Some("review.threshold"),
            None,
        ),
        (
            json!({"round": {"quiet": "whenever"}}),
            Some("round.quiet"),
            None,
        ),
        (json!({"brief": {"at": "25:00"}}), Some("brief.at"), None),
        (json!({"brief": {"at": "8am"}}), Some("brief.at"), None),
        (
            json!({"brief": {"days": "lunes"}}),
            Some("brief.days"),
            None,
        ),
        (
            json!({"hours": {"work": "nine to five"}}),
            Some("hours.work"),
            None,
        ),
        (
            json!({"hours": {"work": "08:00"}}),
            Some("hours.work"),
            None,
        ),
        (
            json!({"hours": {"days": "lunes"}}),
            Some("hours.days"),
            None,
        ),
        (
            json!({"away": {"keeps": [], "max_turns": 3}, "confirm": true}),
            Some("away.keeps"),
            None,
        ),
        (
            json!({"away": {"keeps": ["sleep"]}, "confirm": true}),
            Some("away.keeps"),
            None,
        ),
        (
            json!({"model": {"thinking": "huge"}}),
            Some("model.thinking"),
            None,
        ),
        (
            json!({"model": {"base_url": "https://example.com"}, "confirm": true}),
            None,
            None,
        ),
        (json!({"web": {"port": "7318"}}), Some("web.port"), None),
        (json!({"web": {"port": -1}}), Some("web.port"), None),
        (json!({"web": {"port": 70000}}), None, None),
        (json!({"web": {"port": null}}), Some("web.port"), None),
        (json!({"web": {"extra": 8}}), Some("web.extra"), None),
        (json!({"model": {"last": {}}}), Some("model.last"), None),
        (json!({"nothing": {"x": 1}}), Some("nothing"), None),
        (json!({"web": 5}), Some("web"), None),
        (json!({"confirm": true}), None, None),
        (json!([1]), None, None),
    ];
    for (body, at, range) in cases {
        let got = p.patch(&body);
        assert_eq!(got.status, 422, "{body}: {}", got.body);
        let v = json_of(&got);
        assert!(v["error"].as_str().is_some_and(|e| !e.is_empty()), "{v}");
        if let Some(at) = at {
            assert_eq!(v["field"], at, "{body}");
        }
        if let Some((lo, hi)) = range {
            assert_eq!(
                (v["min"].as_u64(), v["max"].as_u64()),
                (Some(lo), Some(hi)),
                "{body}"
            );
            assert!(
                v["error"].as_str().unwrap().contains(&hi.to_string()),
                "{v}"
            );
        }
        assert_eq!(sha(&d), sha0, "{body} wrote the file");
    }
    // The edges themselves are taken.
    let got = p.patch(
        &json!({"web": {"port": 65535}, "subagent": {"max_per_call": 8},
        "brief": {"at": ""}, "hours": {"work": "22:00-06:00"}}),
    );
    assert_eq!(got.status, 200, "{}", got.body);
    let got = p.patch(&json!({"hours": {"work": ""}}));
    assert_eq!(got.status, 200, "{}", got.body);
}

// The ranges the page shows are `load`'s own.
#[test]
fn the_schema_shows_loads_ranges_defaults_and_words() {
    let (_t, d) = home();
    let cfg = open(&d).config();
    let port = field(&cfg, "web", "port");
    assert_eq!(
        (port["min"].as_u64(), port["max"].as_u64()),
        (Some(1024), Some(65535))
    );
    assert_eq!(port["default"], 7317);
    let th = field(&cfg, "review", "threshold");
    assert_eq!(
        (th["min"].as_f64(), th["max"].as_f64()),
        (Some(0.0), Some(1.0))
    );
    let cap = field(&cfg, "session", "context_cap_ratio");
    assert_eq!(
        (
            cap["min"].as_f64(),
            cap["max"].as_f64(),
            cap["default"].as_f64()
        ),
        (Some(0.3), Some(0.8), Some(0.5))
    );
    assert_eq!(cap["unit"], "ratio");
    let grant = field(&cfg, "approvals", "grant_hours");
    assert_eq!(grant["max"], 24);
    assert_eq!(grant["sensitive"], true);
    assert_eq!(grant["unit"], "hours");
    let steps = field(&cfg, "limits", "max_steps");
    assert_eq!(steps["max"], u64::from(u32::MAX));
    assert_eq!(
        field(&cfg, "model", "thinking")["choices"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    for s in cfg["sections"].as_array().unwrap() {
        for f in s["fields"].as_array().unwrap() {
            for k in ["label", "help"] {
                for l in ["es", "en"] {
                    assert!(f[k][l].as_str().is_some_and(|t| !t.is_empty()), "{f}");
                }
            }
        }
    }
    let sensitive: Vec<String> = cfg["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| {
            s["fields"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f["sensitive"] == true)
                .map(move |f| {
                    format!(
                        "{}.{}",
                        s["id"].as_str().unwrap(),
                        f["name"].as_str().unwrap()
                    )
                })
        })
        .collect();
    assert_eq!(
        sensitive,
        [
            "model.command",
            "model.base_url",
            "approvals.grant_hours",
            "jev.enabled",
            "jev.base_url",
            "away.keeps"
        ]
    );
    let names: Vec<&str> = cfg["connectors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["opencode", "claude", "anthropic-api"]);
}

// A sensitive field changes only with `"confirm": true`; the same value it has needs none.
#[test]
fn a_sensitive_field_needs_confirm_and_grant_hours_stops_at_a_day() {
    let (_t, d) = home();
    let p = open(&d);
    let changes = [
        json!({"jev": {"enabled": true}}),
        json!({"approvals": {"grant_hours": 12}}),
        json!({"away": {"keeps": ["send"]}}),
        json!({"model": {"command": ["python3", "x.py"]}}),
        json!({"model": {"base_url": "http://127.0.0.1:8080"}}),
        json!({"jev": {"base_url": "http://127.0.0.1:8081"}}),
    ];
    for c in &changes {
        let sha0 = sha(&d);
        let got = p.patch(c);
        assert_eq!(got.status, 409, "{c}: {}", got.body);
        assert_eq!(json_of(&got)["confirm"].as_array().unwrap().len(), 1);
        assert_eq!(sha(&d), sha0, "{c} wrote without confirm");
        let mut c = c.clone();
        c["confirm"] = json!(false);
        assert_eq!(p.patch(&c).status, 409);
        c["confirm"] = json!(true);
        let got = p.patch(&c);
        assert_eq!(got.status, 200, "{c}: {}", got.body);
        assert_ne!(sha(&d), sha0);
    }
    // Sent again as it is now, nothing changes for safety: no confirm asked.
    assert_eq!(
        p.patch(&json!({"approvals": {"grant_hours": 12}})).status,
        200
    );
    // The page's cap: a day, even confirmed.
    let sha0 = sha(&d);
    let got = p.patch(&json!({"approvals": {"grant_hours": 25}, "confirm": true}));
    assert_eq!(got.status, 422, "{}", got.body);
    assert_eq!(json_of(&got)["max"], 24);
    assert_eq!(
        p.patch(&json!({"approvals": {"grant_hours": 25}})).status,
        422
    );
    assert_eq!(sha(&d), sha0);
    let got = p.patch(&json!({"approvals": {"grant_hours": 24}, "confirm": true}));
    assert_eq!(got.status, 200, "{}", got.body);
    assert_eq!(raw(&d)["approvals"]["grant_hours"], 24);
}

// The model's program may carry a key: the page learns only whether there is one.
#[test]
fn the_config_shows_no_key() {
    let (_t, d) = home();
    // Made here, not written in the source: no scanner should take it for a real one.
    let key = format!("sk-ant-api03-{}", "Z9".repeat(24));
    let mut v = raw(&d);
    v["model"]["command"] = json!(["python3", "adapter.py", "--key", key]);
    write_private(&d.config_file(), &serde_json::to_vec(&v).unwrap()).unwrap();
    let p = open(&d);
    let got = get(&p.r, "/api/config", &p.cookie, &p.csrf);
    assert_eq!(got.status, 200);
    assert!(
        !got.body.contains(&key) && !got.body.contains("Z9Z9"),
        "{}",
        got.body
    );
    let cfg = json_of(&got);
    assert_eq!(field(&cfg, "model", "command")["set"], true);
    // Nor does an answer to a change.
    let got = p.patch(&json!({"subagent": {"max_per_call": 5}}));
    assert_eq!(got.status, 200);
    assert!(!got.body.contains("Z9Z9"));
}

// The settings are the person's like the rest of the API: a session and its key to read, and the
// page's own origin to write.
#[test]
fn the_settings_need_the_session() {
    let (_t, d) = home();
    let p = open(&d);
    let sha0 = sha(&d);
    assert_eq!(get(&p.r, "/api/config", &p.cookie, "").status, 401);
    assert_eq!(get(&p.r, "/api/config", "", &p.csrf).status, 401);
    let body = json!({"subagent": {"max_per_call": 5}}).to_string();
    let (c, k) = (
        ("Cookie", p.cookie.as_str()),
        (auth::HEADER, p.csrf.as_str()),
    );
    let json = ("Content-Type", "application/json");
    let origin = auth::origin(p.r.port);
    let patch = |h: &[(&str, &str)]| call(p.r.port, "PATCH", "/api/config", h, &body).status;
    assert_eq!(patch(&[json, c, k]), 403, "no Origin");
    assert_eq!(patch(&[("Origin", "http://evil.example"), json, c, k]), 403);
    assert_eq!(patch(&[("Origin", &origin), c, k]), 403, "not JSON");
    assert_eq!(patch(&[("Origin", &origin), json, c]), 401, "no key");
    assert_eq!(patch(&[("Origin", &origin), json, k]), 401, "no cookie");
    assert_eq!(sha(&d), sha0);
    assert_eq!(patch(&[("Origin", &origin), json, c, k]), 200);
}

// The connector and its model go through `/connector`'s and `/model`'s checks: a connector, its
// key, a model on its list; and a model chosen is remembered for its connector.
#[test]
fn the_model_is_chosen_as_the_chat_chooses_it() {
    let (_t, d) = home();
    // The models Pi offered last time, as `/model` lists them.
    super::super::usage::save_pi_models(
        &d,
        "opencode-go",
        &["mimo-v2.6-flash".into(), "kimi-k3".into()],
    );
    let p = open(&d);
    let sha0 = sha(&d);
    let got = p.patch(&json!({"model": {"provider": "nobody"}}));
    assert_eq!(got.status, 422);
    assert_eq!(json_of(&got)["field"], "model.provider");
    let got = p.patch(&json!({"model": {"model": "no-such-model"}}));
    assert_eq!(got.status, 422);
    assert!(
        json_of(&got)["error"]
            .as_str()
            .unwrap()
            .contains("no-such-model")
    );
    // No vault here: a connector without its key in the environment is refused, as the chat does.
    let cfg = p.config();
    for c in cfg["connectors"].as_array().unwrap() {
        if let Some(why) = c["blocked"].as_str()
            && c["provider"] != "opencode-go"
        {
            let got = p.patch(&json!({"model": {"provider": c["provider"]}}));
            assert_eq!(got.status, 422, "{c}");
            assert_eq!(json_of(&got)["error"], why);
        }
    }
    assert_eq!(sha(&d), sha0);
    let models = cfg["connectors"][0]["models"].as_array().unwrap();
    assert_eq!(models, &[json!("mimo-v2.6-flash"), json!("kimi-k3")]);
    let m = &models[1];
    let got = p.patch(&json!({"model": {"model": m, "thinking": "high"}}));
    assert_eq!(got.status, 200, "{}", got.body);
    let v = raw(&d);
    assert_eq!(&v["model"]["model"], m);
    assert_eq!(&v["model"]["last"]["opencode-go"], m);
    assert_eq!(v["model"]["last"]["claude"], "claude-sonnet-5-5");
    assert_eq!(v["model"]["thinking"], "high");
}
