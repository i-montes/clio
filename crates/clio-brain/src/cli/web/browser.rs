//! The person's browsers (S-102). Clio's extension (`apps/extension`, downloaded from the page) asks
//! here for something to do (`next`, a request that waits) and brings what came of it (`done`): the
//! browser comes to the page, as the person's does, and nothing listens on their machine. The tool
//! host hands its orders over `<data>/web/browser.sock` (0600 in Clio's private folder, out of the
//! model's reach), one line of JSON a connection; what it may ask, and what waits for the person's
//! yes, is its own to decide (`clio_toolhost::browser`).
//!
//! A browser is connected by the person's own session of the page and gets a key that opens these
//! requests and no other, from the extension's own origin. Only the key's hash is kept.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::home::Dirs;
use super::super::{Res, now_ms, sha_hex, words};
use super::{Reply, auth};
use crate::tr;

/// The extension's own origin: its id comes from the `key` of its manifest.
pub(super) const ORIGIN: &str = "chrome-extension://jcdcbcoblcnodogonfbamkimgfljehop";
/// The header that carries a browser's key.
pub(super) const HEADER: &str = "X-Clio-Browser";
/// How long `next` waits for something to do.
const HOLD: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 25 });
/// A browser that has not asked for this long is closed, asleep or gone.
const GONE: Duration = Duration::from_secs(40);
/// How long an order waits for its answer: the longest one is `wait` (30 s) and the page after it.
const ANSWER: Duration = Duration::from_secs(90);
/// … and to be taken by a browser that does nothing else meanwhile.
const TAKEN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });
const MAX_KEPT: usize = 20;
/// An order of the tool host's, at most.
const MAX_ORDER: u64 = 1 << 20;

/// A connected browser, as kept in `<data>/web/browsers.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Kept {
    id: String,
    name: String,
    /// The hash of its key.
    key: String,
    made_ms: i64,
    /// Connected from the page on the tailnet, not from 127.0.0.1: its key counts only there.
    tailnet: bool,
}

fn file(d: &Dirs) -> PathBuf {
    d.data.join("web/browsers.json")
}

/// A file that cannot be read is no browser (fails closed).
fn read(d: &Dirs) -> Vec<Kept> {
    std::fs::read(file(d))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Every browser disconnected, or only those connected from a session of the code's (its alarm).
pub(crate) fn forget(d: &Dirs, code_only: bool) -> Res<()> {
    let mut all = read(d);
    if all.is_empty() {
        return Ok(());
    }
    all.retain(|b| code_only && b.tailnet);
    auth::write_json(&file(d), &all)
}

/// The browser `key` is of, when it came the way it was connected.
pub(super) fn known(d: &Dirs, key: &str, tailnet: bool) -> Option<String> {
    let key = sha_hex(key.as_bytes());
    read(d)
        .into_iter()
        .find(|b| b.key == key && b.tailnet == tailnet)
        .map(|b| b.id)
}

/// What a browser said of itself the last time it asked.
struct Live {
    at: Instant,
    /// The `next` that waits now: a later one of the same browser takes its place.
    turn: u64,
    paused: bool,
    version: String,
    /// When the person last had it in front.
    focused: Instant,
}

struct Order {
    n: u64,
    op: String,
    args: Value,
}

#[derive(Default)]
struct State {
    live: HashMap<String, Live>,
    queue: HashMap<String, VecDeque<Order>>,
    /// The orders handed over, with the browser each is for.
    out: HashMap<u64, String>,
    done: HashMap<u64, Value>,
    last: u64,
    closed: bool,
}

#[derive(Default)]
pub(super) struct Hub {
    state: Mutex<State>,
    news: Condvar,
}

impl Hub {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Browser `id` asks for something to do: an order, or nothing after a while. `hers`: the
    /// page's own addresses, where the extension does nothing.
    pub(super) fn next(&self, id: &str, said: &Value, hers: &[String]) -> Value {
        let until = Instant::now() + HOLD;
        let mut s = self.lock();
        s.last += 1;
        let turn = s.last;
        let ago = Duration::from_millis(said["focused_ms"].as_u64().unwrap_or(u64::MAX >> 12));
        let live = Live {
            at: Instant::now(),
            turn,
            paused: said["paused"] == true,
            version: said["version"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(20)
                .collect(),
            focused: Instant::now().checked_sub(ago).unwrap_or_else(Instant::now),
        };
        s.live.insert(id.to_owned(), live);
        self.news.notify_all();
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if s.closed || left.is_zero() || s.live.get(id).is_none_or(|l| l.turn != turn) {
                return json!({ "hers": hers });
            }
            if let Some(o) = s.queue.get_mut(id).and_then(VecDeque::pop_front) {
                s.out.insert(o.n, id.to_owned());
                return json!({ "n": o.n, "op": o.op, "args": o.args, "hers": hers });
            }
            s = self
                .news
                .wait_timeout(s, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// What came of an order, from the browser it was handed to.
    pub(super) fn done(&self, id: &str, mut said: Value) {
        let mut s = self.lock();
        let Some(n) = said["n"].as_u64() else { return };
        // What it says is a page's, never Clio's own words (`failed`).
        said["own"] = false.into();
        if let Some(l) = s.live.get_mut(id) {
            l.at = Instant::now();
        }
        if s.out.get(&n).is_some_and(|b| b == id) {
            s.out.remove(&n);
            s.done.insert(n, said);
            self.news.notify_all();
        }
    }

    pub(super) fn close(&self) {
        self.lock().closed = true;
        self.news.notify_all();
    }

    /// Browser `id` is no longer one of the person's.
    fn drop_one(&self, id: &str) {
        let mut s = self.lock();
        s.live.remove(id);
        s.queue.remove(id);
        self.news.notify_all();
    }

    /// The browsers that would answer now, the one the person last had in front first.
    fn here(&self) -> Vec<String> {
        let s = self.lock();
        let mut ids: Vec<_> = s
            .live
            .iter()
            .filter(|(id, l)| l.at.elapsed() < GONE || s.out.values().any(|b| b == *id))
            .map(|(id, l)| (l.paused, std::cmp::Reverse(l.focused), id.clone()))
            .collect();
        ids.sort();
        ids.into_iter().map(|(_, _, id)| id).collect()
    }

    fn order(&self, id: &str, op: &str, args: Value) -> Value {
        let mut s = self.lock();
        s.last += 1;
        let n = s.last;
        s.queue.entry(id.to_owned()).or_default().push_back(Order {
            n,
            op: op.to_owned(),
            args,
        });
        self.news.notify_all();
        let asked = Instant::now();
        loop {
            if let Some(v) = s.done.remove(&n) {
                return v;
            }
            let busy = s.out.values().any(|b| b == id);
            // Not asking since then: what kept it busy may have ended only now.
            let last = s.live.get(id).map_or(asked, |l| l.at.max(asked));
            let late = if busy {
                asked.elapsed() > ANSWER
            } else {
                last.elapsed() > TAKEN
            };
            // Gone while this waited: disconnected by the person, or it stopped asking.
            if late || s.closed || !s.live.contains_key(id) {
                let taken = s.out.remove(&n).is_some();
                if let Some(q) = s.queue.get_mut(id) {
                    q.retain(|o| o.n != n);
                }
                // The next order does not wait for it again.
                s.live.remove(id);
                return failed(if taken {
                    "the browser did not answer: it may have been done. Look at the page before you do it again"
                } else {
                    "the browser does not answer: nothing was done. It may be closed, or its computer asleep"
                });
            }
            s = self
                .news
                .wait_timeout(s, Duration::from_millis(500))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// An order of the tool host's: `{op, args, browser?}`; with no browser, the one the person
    /// last used, or every one for the list of tabs.
    fn ask(&self, d: &Dirs, v: &Value) -> Value {
        let op = v["op"].as_str().unwrap_or("");
        let kept = read(d);
        let name = |id: &str| {
            kept.iter()
                .find(|b| b.id == id)
                .map_or("", |b| b.name.as_str())
        };
        // One the person took off, or the code's alarm did, may still be asking.
        let mut here = self.here();
        here.retain(|id| kept.iter().any(|b| b.id == *id));
        if kept.is_empty() {
            return failed(
                "no browser of the person's is connected. They connect one from Clio's page, in Connections, «Tu navegador» («Your browser»): it is downloaded there",
            );
        }
        let id = match v["browser"].as_str() {
            Some(id) if here.iter().any(|h| h == id) => id,
            Some(_) => {
                return failed(
                    "that browser is not reachable now: it is closed, or its computer is asleep or off the network. `tabs` says which ones are",
                );
            }
            None if here.is_empty() => {
                return failed(
                    "none of the person's browsers is reachable now: they are closed, or their computers are asleep or off the network",
                );
            }
            None if op == "tabs" => {
                let lists: Vec<_> = here
                    .iter()
                    .map(|id| {
                        let r = self.order(id, op, json!({}));
                        format!("{}\n{}", name(id), r["text"].as_str().unwrap_or(""))
                    })
                    .collect();
                return json!({ "ok": true, "text": lists.join("\n\n") });
            }
            None => &here[0],
        };
        self.order(id, op, v["args"].clone())
    }

    /// `GET /api/browsers`, `POST /api/browsers/forget {id}` and, from the page the extension's
    /// button was pressed on, `POST /api/browser/connect {name}`: all of them the person's session's.
    pub(super) fn route(
        &self,
        d: &Dirs,
        at: (&str, &str),
        body: &Value,
        tailnet: bool,
    ) -> Option<(u16, Value)> {
        let said = |r: Res<Value>| match r {
            Ok(v) => (200, v),
            Err(e) => (500, json!({ "error": e })),
        };
        Some(match at {
            ("GET", "/api/browsers") => (200, self.list(d)),
            ("POST", "/api/browsers/forget") => {
                let id = body["id"].as_str().unwrap_or("");
                said(self.take_off(d, id).map(|()| {
                    json!({ "said": words::pick("Navegador desconectado", "Browser disconnected") })
                }))
            }
            ("POST", "/api/browser/connect") => said(connect(d, body, tailnet)),
            _ => return None,
        })
    }

    pub(super) fn take_off(&self, d: &Dirs, id: &str) -> Res<()> {
        let mut all = read(d);
        all.retain(|b| b.id != id);
        auth::write_json(&file(d), &all)?;
        self.drop_one(id);
        Ok(())
    }

    fn list(&self, d: &Dirs) -> Value {
        let here = self.here();
        let s = self.lock();
        let all: Vec<_> = read(d)
            .iter()
            .map(|b| {
                let live = s.live.get(&b.id).filter(|_| here.contains(&b.id));
                json!({
                    "id": b.id,
                    "name": b.name,
                    "made_ms": b.made_ms,
                    "on": live.is_some(),
                    "paused": live.is_some_and(|l| l.paused),
                    "old": live.is_some_and(|l| l.version != version()),
                })
            })
            .collect();
        json!({ "browsers": all })
    }
}

/// Why nothing came of an order, in Clio's own words.
fn failed(why: &str) -> Value {
    json!({ "ok": false, "own": true, "text": why })
}

/// A new browser of the person's: its key, handed out once.
fn connect(d: &Dirs, body: &Value, tailnet: bool) -> Res<Value> {
    let name: String = super::sanitize::line(body["name"].as_str().unwrap_or(""))
        .trim()
        .chars()
        .take(60)
        .collect();
    let mut all = read(d);
    if all.len() >= MAX_KEPT {
        return Err(tr!(
            "ya hay {MAX_KEPT} navegadores conectados: desconecta uno",
            "{MAX_KEPT} browsers are connected already: disconnect one"
        ));
    }
    let (key, id) = (auth::random_hex()?, auth::random_hex()?[..6].to_owned());
    all.push(Kept {
        id: id.clone(),
        name: if name.is_empty() {
            words::pick("Navegador", "Browser").into()
        } else {
            name
        },
        key: sha_hex(key.as_bytes()),
        made_ms: now_ms(),
        tailnet,
    });
    auth::write_json(&file(d), &all)?;
    Ok(json!({ "token": key, "id": id }))
}

/// Answers the tool host on `l` until the hub closes.
pub(super) fn listen(l: UnixListener, hub: &Arc<Hub>, d: &Dirs) {
    let (hub, d) = (Arc::clone(hub), d.clone());
    std::thread::spawn(move || {
        for s in l.incoming() {
            if hub.lock().closed {
                return;
            }
            let Ok(s) = s else { continue };
            let (hub, d) = (Arc::clone(&hub), d.clone());
            std::thread::spawn(move || answer(&hub, &d, s));
        }
    });
}

fn answer(hub: &Hub, d: &Dirs, mut s: UnixStream) {
    let mut line = String::new();
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let read = BufReader::new((&s).take(MAX_ORDER)).read_line(&mut line);
    let r = match read.ok().and_then(|_| serde_json::from_str(&line).ok()) {
        Some(v) => hub.ask(d, &v),
        None => failed("the order does not read"),
    };
    let _ = s.write_all(format!("{r}\n").as_bytes());
}

/// Ends `listen` on `sock`, and the requests that wait.
pub(super) fn stop(hub: &Hub, sock: &Path) {
    hub.close();
    let _ = UnixStream::connect(sock);
    let _ = std::fs::remove_file(sock);
}

include!(concat!(env!("OUT_DIR"), "/extension.rs"));

/// The version of the extension this `clio` carries.
pub(super) fn version() -> String {
    EXTENSION
        .iter()
        .find(|(p, _)| *p == "manifest.json")
        .and_then(|(_, b)| serde_json::from_slice::<Value>(b).ok())
        .and_then(|m| m["version"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// `GET /api/browser/extension`: the extension as a zip, in a folder of its own.
pub(super) fn download() -> Reply {
    Reply {
        ctype: "application/zip",
        body: zip(EXTENSION),
        ..Reply::json(200, &Value::Null)
    }
}

/// The zip of `files`, stored as they are.
fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let (mut out, mut index) = (Vec::new(), Vec::new());
    let u32_of = |n: usize| u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes();
    for (path, body) in files {
        let name = format!("clio-navegador/{path}");
        // Version 1.0, no flags, stored, 1980-01-01, the CRC, both sizes and the name's length.
        let mut head = vec![10, 0, 0, 0, 0, 0, 0, 0, 0x21, 0];
        head.extend(crc32(body).to_le_bytes());
        head.extend(u32_of(body.len()));
        head.extend(u32_of(body.len()));
        head.extend([name.len().to_le_bytes()[0], 0, 0, 0]);
        let at = u32_of(out.len());
        out.extend(b"PK\x03\x04");
        out.extend(&head);
        out.extend(name.as_bytes());
        out.extend(*body);
        index.extend(b"PK\x01\x02\x0a\x00");
        index.extend(&head);
        index.extend([0; 10]);
        index.extend(at);
        index.extend(name.as_bytes());
    }
    let (n, at, size) = (files.len().to_le_bytes(), out.len(), index.len());
    out.extend(index);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend([n[0], n[1], n[0], n[1]]);
    out.extend(u32_of(size));
    out.extend(u32_of(at));
    out.extend([0, 0]);
    out
}

pub(super) fn crc32(b: &[u8]) -> u32 {
    !b.iter().fold(!0u32, |c, x| {
        (0..8).fold(c ^ u32::from(*x), |c, _| {
            (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())
        })
    })
}
