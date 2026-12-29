//! Clio's notifications on the page (S-83): what she notifies in a channel whose person last wrote
//! from the page goes there, not to the desktop. The tool host leaves each one in
//! `<data>/web/push/new` (`clio_toolhost::notify::leave`), and Clio her own alerts, a wake dropped
//! or a service's (`away::told_on_page`). A page that is looked at asks for them
//! every few seconds (`POST /api/notices`) and shows them itself; with none looked at they go, by
//! Web Push, to the devices the person turned them on in (`devices.json`), page closed or not.
//! With no device either, they wait a day for the page to be opened.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use clio_toolhost::channels::{self, MAIN};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::home::Dirs;
use super::super::tui::sanitize;
use super::super::{Res, away, channels as person_channels, now_ms, words};

const SCRIPT: &str = include_str!("../../../../../adapters/push/push.mjs");
const FILE: &str = "devices.json";
/// Devices at most: the oldest goes.
const MAX_DEVICES: usize = 10;
/// How long a notification waits to be seen; an alert, which no terminal says again, a week.
const KEEP_MS: i64 = 24 * 3_600_000;
const KEEP_ALERT_MS: i64 = 7 * KEEP_MS;
/// A page asked this lately: somebody looks at it (it asks every 5 s while it is visible).
const LOOKED: Duration = Duration::from_secs(7);
/// A visible page not touched for this long is looked at by nobody.
const IDLE_MS: i64 = 60_000;
/// How long before a notification no push service took is sent again.
const AGAIN: Duration = Duration::from_secs(60);
/// The push services of the browsers (Chrome and its kin, Firefox, Safari, Edge): the page sends
/// nowhere else, whatever address it is given.
const SERVICES: [&str; 4] = [
    "fcm.googleapis.com",
    ".push.services.mozilla.com",
    ".push.apple.com",
    ".notify.windows.com",
];

/// Runs `push.mjs` with an order (a test's own).
pub(crate) type Run = fn(&Dirs, &Value) -> Res<Value>;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Device {
    endpoint: String,
    p256dh: String,
    auth: String,
    /// Turned on through the tailnet, not with the code.
    tailnet: bool,
}

/// `devices.json`: the page's signing keys and the devices.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    public: String,
    #[serde(default)]
    private: String,
    #[serde(default)]
    devices: Vec<Device>,
}

fn dir(d: &Dirs) -> PathBuf {
    d.data.join("web/push")
}

fn with<R>(d: &Dirs, f: impl FnOnce(&mut Kept) -> R) -> Res<R> {
    away::with_json(&dir(d), FILE, f)
}

/// `push.mjs` on the Node Pi runs on, with nothing of this process's environment.
pub(crate) fn node(d: &Dirs, order: &Value) -> Res<Value> {
    use clio_brain::pi::install;
    let path = std::env::var("PATH").unwrap_or_default();
    let node = install::find_node(&install::with_private_node(&d.data, &path))
        .map_err(|e| e.to_string())?;
    let mut child = clio_core::child::command(&node.path)
        .args(["--input-type=module", "-e", SCRIPT])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(order.to_string().as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    serde_json::from_slice(&out.stdout).map_err(|_| "the push sender did not answer".into())
}

/// What a page or a device shows of a notification.
fn shown(d: &Dirs, n: &Value) -> Value {
    let key = n["channel"].as_str().unwrap_or(MAIN);
    let text = sanitize::line(n["text"].as_str().unwrap_or(""));
    // A document's author: it opens the document (S-99).
    if let Some(doc) = person_channels::doc_of(d, key) {
        return json!({ "channel": key, "name": sanitize::line(&doc.title), "text": text, "alert": n["alert"] == true, "doc": doc.id });
    }
    // Who does a task: it opens the task (S-100).
    if let Some(t) = super::super::task_work::task_of(d, key) {
        return json!({ "channel": key, "name": sanitize::line(&t.title), "text": text, "alert": n["alert"] == true, "task": t.id });
    }
    let name = channels::get(&person_channels::dir(d), key)
        .filter(|c| c.key != MAIN)
        .map_or_else(|| "Clio".into(), |c| sanitize::line(&c.name));
    json!({ "channel": key, "name": name, "text": text, "alert": n["alert"] == true })
}

/// What waits to be seen, oldest first; what waited too long, or does not read, goes.
fn waiting(d: &Dirs) -> Vec<(PathBuf, Value)> {
    let Ok(all) = std::fs::read_dir(dir(d).join("new")) else {
        return vec![];
    };
    let mut files: Vec<PathBuf> = all
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|p| {
            let n = std::fs::read(&p)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .filter(|n| {
                    let keep = if n["alert"] == true {
                        KEEP_ALERT_MS
                    } else {
                        KEEP_MS
                    };
                    n["at_ms"].as_i64().is_some_and(|t| now_ms() - t < keep)
                });
            if n.is_none() {
                let _ = std::fs::remove_file(&p);
            }
            Some((p, n?))
        })
        .collect()
}

/// Sends `payload` to every device and forgets those whose browser dropped it (404, 410); whether
/// a push service took it for any.
fn send(d: &Dirs, run: Run, payload: &Value) -> Res<bool> {
    let order = with(
        d,
        |k| json!({"op": "send", "public": k.public, "private": k.private, "devices": k.devices, "payload": payload}),
    )?;
    let out = run(d, &order)?;
    let said = |ok: fn(u64) -> bool| -> Vec<&str> {
        let all = out["results"].as_array().map_or(&[][..], Vec::as_slice);
        all.iter()
            .filter(|r| r["status"].as_u64().is_some_and(ok))
            .filter_map(|r| r["endpoint"].as_str())
            .collect()
    };
    let gone = said(|s| s == 404 || s == 410);
    if !gone.is_empty() {
        with(d, |k| {
            k.devices.retain(|x| !gone.contains(&x.endpoint.as_str()))
        })?;
    }
    Ok(!said(|s| (200..300).contains(&s)).is_empty())
}

/// The server's side: when a page was last looked at, and when each notification was last sent.
#[derive(Default)]
pub(crate) struct Push {
    looked: Option<Instant>,
    tried: HashMap<PathBuf, Instant>,
}

impl Push {
    /// What waits goes to the devices, when no page is looked at. Each is sent apart: the page
    /// does not wait for the push services.
    pub(crate) fn tick(&mut self, d: &Dirs, run: Run) {
        if self.looked.is_some_and(|t| t.elapsed() < LOOKED) {
            return;
        }
        let all = waiting(d);
        self.tried.retain(|p, _| all.iter().any(|(x, _)| x == p));
        if all.is_empty() || !with(d, |k| !k.devices.is_empty()).unwrap_or(false) {
            return;
        }
        for (p, n) in all {
            if self.tried.get(&p).is_some_and(|t| t.elapsed() < AGAIN) {
                continue;
            }
            self.tried.insert(p.clone(), Instant::now());
            let (d, payload) = (d.clone(), shown(d, &n));
            std::thread::spawn(move || match send(&d, run, &payload) {
                Ok(true) => drop(std::fs::remove_file(&p)),
                Ok(false) => eprintln!("clio web: no push service took the notification"),
                Err(e) => eprintln!("clio web: the notification was not sent: {e}"),
            });
        }
    }

    /// `POST /api/notices {open?, idle_ms?}`: a page somebody looks at takes what waits. One of the
    /// channel it has `open` waits until the page is touched again: left alone (`IDLE_MS`), the
    /// page takes nothing and it goes to the devices. `GET /api/push`: the key a
    /// browser subscribes with. `POST /api/push/on {endpoint, p256dh, auth, quiet?}` and `off
    /// {endpoint}`: this device; `on` sends it a first notification, but `quiet`.
    pub(crate) fn route(
        &mut self,
        d: &Dirs,
        run: Run,
        at: (&str, &str),
        body: &Value,
        tailnet: bool,
    ) -> Option<(u16, Value)> {
        let text = |k: &str| body[k].as_str().unwrap_or("").to_owned();
        let r = match at {
            ("POST", "/api/notices") => {
                let idle = body["idle_ms"].as_i64().unwrap_or(0);
                let here = idle < IDLE_MS;
                if here {
                    self.looked = Some(Instant::now());
                }
                let touched = now_ms().saturating_sub(idle);
                let all: Vec<Value> = waiting(d)
                    .into_iter()
                    .filter(|(_, n)| {
                        let seen = body["open"].is_null()
                            || n["channel"] != body["open"]
                            || n["at_ms"].as_i64().is_some_and(|t| t <= touched);
                        here && seen
                    })
                    .map(|(p, n)| {
                        let _ = std::fs::remove_file(p);
                        shown(d, &n)
                    })
                    .collect();
                Ok(json!({ "notices": all }))
            }
            ("GET", "/api/push") => key(d, run).map(|k| json!({ "key": k })),
            ("POST", "/api/push/on") => {
                let x = Device {
                    endpoint: text("endpoint"),
                    p256dh: text("p256dh"),
                    auth: text("auth"),
                    tailnet,
                };
                if !fits(&x) {
                    let why = words::pick(
                        "ese navegador usa un servicio de avisos que Clio no conoce",
                        "that browser uses a push service Clio does not know",
                    );
                    return Some((422, json!({ "error": why })));
                }
                let kept = with(d, |k| {
                    k.devices.retain(|o| o.endpoint != x.endpoint);
                    k.devices.push(x);
                    let over = k.devices.len().saturating_sub(MAX_DEVICES);
                    k.devices.drain(..over);
                });
                if kept.is_ok() && body["quiet"] != true {
                    let hello = words::pick("Así te aviso.", "This is how I tell you.");
                    let (d, n) = (d.clone(), json!({ "text": hello }));
                    std::thread::spawn(move || send(&d, run, &shown(&d, &n)));
                }
                kept.map(|()| json!({ "ok": true }))
            }
            ("POST", "/api/push/off") => {
                let e = text("endpoint");
                with(d, |k| k.devices.retain(|o| o.endpoint != e)).map(|()| json!({ "ok": true }))
            }
            _ => return None,
        };
        Some(match r {
            Ok(v) => (200, v),
            Err(e) => (500, json!({ "error": sanitize::line(&e) })),
        })
    }
}

/// The page's public key, made with its private one the first time.
fn key(d: &Dirs, run: Run) -> Res<String> {
    let have = with(d, |k| k.public.clone())?;
    if !have.is_empty() {
        return Ok(have);
    }
    let made = run(d, &json!({"op": "keys"}))?;
    let get = |k: &str| made[k].as_str().map(str::to_owned).ok_or("no keys came");
    let (public, private) = (get("public")?, get("private")?);
    with(d, |k| {
        (k.public, k.private) = (public.clone(), private);
        // Subscribed with other keys: they would be refused.
        k.devices.clear();
        public
    })
}

/// A subscription as a browser gives it: https at one of `SERVICES`, and its two keys.
fn fits(x: &Device) -> bool {
    let b64 = |s: &str, n: usize| {
        s.len() == n
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let host = x
        .endpoint
        .strip_prefix("https://")
        .and_then(|r| r.split_once('/'))
        .map_or("", |(h, _)| h);
    // A host alone: no port, no user in front of it.
    let plain = host
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'));
    let known = SERVICES
        .iter()
        .any(|s| host == *s || (s.starts_with('.') && host.ends_with(s)));
    plain && known && x.endpoint.len() <= 2048 && b64(&x.p256dh, 87) && b64(&x.auth, 22)
}

/// Every device forgotten, or only those turned on with a code (the code's alarm).
pub(crate) fn forget(d: &Dirs, code_only: bool) -> Res<()> {
    if !Path::new(&dir(d).join(FILE)).exists() {
        return Ok(());
    }
    with(d, |k| k.devices.retain(|x| code_only && x.tailnet))
}
