//! The page's microphone. The model that writes what the person says runs in their browser, on
//! their own device (`web/src/components/voice`), and no sound of it reaches Clio: what is here
//! for that only hands over the model's files. Clio downloads them once, when the person says yes
//! on the page, checked against the SHA-256 pinned in `setup::fetch`, and the device takes them
//! from Clio, never from anywhere else (the page's CSP lets it reach nothing but Clio).
//!
//! When that device cannot run it, the phrase is written on Clio's own machine: the page sends
//! each one at its pause, and an engine in the jail (no network, nothing of the person's in
//! sight, limits of time and memory) writes it and ends. The sound is a file of a private folder
//! in the runtime directory (memory, on Linux) while it runs, and it goes away with it, however
//! it ends. Neither it nor its text is logged.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use clio_node::jail::{Jail, Job, Limits, ScratchDir};
use serde::Deserialize;
use serde_json::{Value, json};
use tiny_http::{Method, Request};

use crate::tr;

use super::super::Res;
use super::super::home::Dirs;
use super::super::setup::fetch::{self, ModelPin, Pins};
use super::super::setup::steps;
use super::super::words;
use super::{Reply, files};

/// Where the device takes a file from, a piece at a time.
pub(crate) const FILE: &str = "/api/voice/file";
/// The most a piece carries: what is held in memory while it goes out.
const PIECE: u64 = 2 << 20;
/// The pieces on their way at once; a device takes one after another.
const AT_ONCE: usize = 4;
/// A piece not taken whole in this long is a device that is gone: it holds nobody else's place.
/// Its own thread ends when its connection does.
const GONE: Duration = Duration::from_secs(120);
/// Left free on the disk after the model.
const SPARE: u64 = 256 << 20;

/// The model's download, while it runs and how the last one ended.
#[derive(Default)]
struct Get {
    running: bool,
    got: u64,
    error: Option<String>,
}

/// A model Clio keeps on her disk, with its engine when it runs here.
struct Model {
    pin: Option<ModelPin>,
    get: Arc<Mutex<Get>>,
}

/// The phrase being written here, one at a time: `None` while it runs.
#[derive(Default)]
struct Said {
    id: u64,
    done: Option<Res<String>>,
}

pub(crate) struct Voice {
    /// For the device that has the page open.
    device: Model,
    /// For this machine, when that device cannot.
    here: Model,
    said: Arc<Mutex<Option<Said>>>,
    /// The pieces on their way, by when each set out; the thread that sends one holds it.
    out: Mutex<Vec<Weak<Instant>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the disk of `dir` (or of its nearest folder that exists) has free.
fn room(dir: &Path) -> Option<u64> {
    let at = dir.ancestors().find(|p| p.exists())?;
    let s = rustix::fs::statvfs(at).ok()?;
    Some(s.f_bavail.saturating_mul(s.f_frsize))
}

fn not_found() -> Reply {
    Reply::error(404, words::pick("no existe", "not found"))
}

impl Model {
    fn new(pin: Option<ModelPin>) -> Self {
        Self {
            pin,
            get: Arc::default(),
        }
    }

    /// Whether the files and the engine are in their place: they are only put there verified.
    fn present(pin: &ModelPin, home: &Path) -> bool {
        let engine = |r: &fetch::Runtime| home.join(&pin.runtime_dir).join(&r.into).is_dir();
        fetch::model_present(home, pin) && pin.runtime.iter().all(engine)
    }

    /// The files, whether Clio has them, and how their download goes; `null` when there is none
    /// for this system.
    fn state(&self, home: &Path) -> Value {
        let Some(pin) = &self.pin else {
            return Value::Null;
        };
        let g = lock(&self.get);
        let files: Vec<Value> = pin
            .files
            .iter()
            .map(|f| json!({"name": f.name, "size": f.size, "sha256": f.sha256}))
            .collect();
        json!({
            "files": files,
            "size": fetch::model_size(pin),
            "ready": !g.running && Self::present(pin, home),
            "running": g.running,
            "got": g.got,
            "error": g.error,
        })
    }

    /// Downloads it on a worker, unless one does already: closing the page does not stop it.
    /// Files already here are checked again, so one damaged on this disk is replaced.
    fn start(&self, home: &Path) -> Result<(), Reply> {
        let pin = self.pin.as_ref().ok_or_else(not_found)?;
        let size = fetch::model_size(pin);
        if !Self::present(pin, home)
            && room(&home.join(&pin.dir)).is_some_and(|free| free < size.saturating_add(SPARE))
        {
            let mb = size / 1_000_000;
            return Err(Reply::error(
                507,
                &tr!(
                    "no hay espacio en el disco de Clio para el modelo de voz ({mb} MB)",
                    "there is no room on Clio's disk for the voice model ({mb} MB)"
                ),
            ));
        }
        let mut g = lock(&self.get);
        if !g.running {
            *g = Get {
                running: true,
                ..Get::default()
            };
            let (home, pin, get) = (home.to_path_buf(), pin.clone(), Arc::clone(&self.get));
            std::thread::spawn(move || {
                let r = fetch::install_model(&home, &pin, &mut |n| lock(&get).got = n);
                let mut g = lock(&get);
                g.running = false;
                g.error = r.err().map(|e| steps::said(words::lang(), &e).0);
            });
        }
        Ok(())
    }
}

/// A phrase to write here: 16 kHz, 16 bits, one channel, in base64. The page's cap on a body
/// (`MAX_BODY`) holds 24 seconds: past 35 the model would leave words out.
#[derive(Deserialize)]
struct Phrase {
    lang: String,
    sound: String,
}

impl Voice {
    pub(crate) fn new(pins: Pins) -> Self {
        Self {
            device: Model::new(pins.voice),
            // With no jail here there is nobody to write it.
            here: Model::new(pins.voice_here.filter(|_| Jail::detect().is_ok())),
            said: Arc::default(),
            out: Mutex::default(),
        }
    }

    /// Sends a piece from a thread of its own: the page answers one request at a time, and a
    /// phone on a slow network must not hold the rest.
    pub(crate) fn send(&self, rq: Request, piece: Reply) {
        let mut out = lock(&self.out);
        out.retain(|p| p.upgrade().is_some_and(|since| since.elapsed() < GONE));
        if out.len() >= AT_ONCE {
            let busy = words::pick(
                "hay otras descargas en marcha: prueba en un momento",
                "other downloads are going: try again in a moment",
            );
            let _ = rq.respond(Reply::error(503, busy).into_response());
            return;
        }
        let since = Arc::new(Instant::now());
        out.push(Arc::downgrade(&since));
        std::thread::spawn(move || {
            let _ = rq.respond(piece.into_response());
            drop(since);
        });
    }

    /// `path` is `/api/voice` or under it; `query` is what follows `?`.
    pub(crate) fn answer(
        &self,
        d: &Dirs,
        method: &Method,
        path: &str,
        query: &str,
        body: &[u8],
    ) -> Reply {
        let got = |r: Result<(), Reply>| r.map_or_else(|e| e, |()| self.state(d));
        match (method, path) {
            (Method::Get, "/api/voice") => self.state(d),
            (Method::Post, "/api/voice/get") => got(self.device.start(&d.home)),
            (Method::Post, "/api/voice/here") => got(self.here.start(&d.home)),
            (Method::Get, FILE) => self
                .device
                .pin
                .as_ref()
                .and_then(|pin| piece(&d.home.join(&pin.dir), pin, query))
                .map_or_else(not_found, |body| Reply {
                    ctype: "application/octet-stream",
                    body,
                    ..Reply::json(200, &Value::Null)
                }),
            (Method::Post, "/api/voice/write") => self.write(d, body),
            (Method::Get, "/api/voice/write") => self.written(query),
            _ => not_found(),
        }
    }

    fn state(&self, d: &Dirs) -> Reply {
        let mut v = self.device.state(&d.home);
        v["here"] = self.here.state(&d.home);
        Reply::json(200, &v)
    }

    /// Writes a phrase on a worker: the page asks for its text with the `id` this gives.
    fn write(&self, d: &Dirs, body: &[u8]) -> Reply {
        let sound = serde_json::from_slice::<Phrase>(body)
            .ok()
            .filter(|p| p.lang == "es" || p.lang == "en")
            .and_then(|p| Some((p.lang, files::decode(&p.sound)?)))
            .filter(|(_, s)| !s.is_empty() && s.len() % 2 == 0);
        let Some((lang, sound)) = sound else {
            return Reply::error(400, "lang, sound");
        };
        let Some(pin) = self
            .here
            .pin
            .as_ref()
            .filter(|p| Model::present(p, &d.home))
        else {
            return Reply::error(
                409,
                words::pick("falta el modelo de voz", "the voice model is missing"),
            );
        };
        let mut said = lock(&self.said);
        if said.as_ref().is_some_and(|s| s.done.is_none()) {
            return Reply::error(
                429,
                words::pick(
                    "ya se escribe otra frase",
                    "another phrase is being written",
                ),
            );
        }
        let id = said.as_ref().map_or(0, |s| s.id) + 1;
        *said = Some(Said { id, done: None });
        let (d, pin, out) = (d.clone(), pin.clone(), Arc::clone(&self.said));
        std::thread::spawn(move || {
            let r = written(&d, &pin, &lang, &sound, WALL);
            *lock(&out) = Some(Said { id, done: Some(r) });
        });
        Reply::json(200, &json!({ "id": id }))
    }

    /// The text of the phrase `id`; `running` while it is written. It is kept until the next one:
    /// an answer the network lost is asked for again.
    fn written(&self, query: &str) -> Reply {
        let said = lock(&self.said);
        let Some(s) = said
            .as_ref()
            .filter(|s| Some(s.id) == arg(query, "id=").and_then(|v| v.parse().ok()))
        else {
            return not_found();
        };
        let (text, error) = match &s.done {
            Some(Ok(t)) => (Some(t.clone()), None),
            Some(Err(e)) => (None, Some(e.clone())),
            None => (None, None),
        };
        Reply::json(
            200,
            &json!({"running": s.done.is_none(), "text": text, "error": error}),
        )
    }
}

fn arg<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|p| p.strip_prefix(key))
}

/// Up to [`PIECE`] bytes of one of the model's files (`name=…&at=…`), read from disk; empty at its
/// end. The name is only ever one of the pinned ones.
fn piece(dir: &Path, pin: &ModelPin, query: &str) -> Option<Vec<u8>> {
    let name = arg(query, "name=")?;
    let f = pin.files.iter().find(|f| f.name == name)?;
    let mut file = std::fs::File::open(dir.join(&f.name)).ok()?;
    file.seek(SeekFrom::Start(arg(query, "at=")?.parse().ok()?))
        .ok()?;
    let mut out = Vec::new();
    file.take(PIECE).read_to_end(&mut out).ok()?;
    Some(out)
}

/// The folder of a phrase's sound (`ScratchDir`), before its random name.
const SOUND: &str = "clio-jail-voice-";

/// The longest a phrase may take to be written here.
pub(crate) const WALL: Duration = Duration::from_secs(90);

/// `sound` as a WAV file.
fn wav(sound: &[u8]) -> Vec<u8> {
    let n = u32::try_from(sound.len()).unwrap_or(u32::MAX - 36);
    let mut w = b"RIFF".to_vec();
    w.extend((36 + n).to_le_bytes());
    w.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    w.extend(16_000u32.to_le_bytes());
    w.extend(32_000u32.to_le_bytes());
    w.extend(b"\x02\0\x10\0data");
    w.extend(n.to_le_bytes());
    w.extend(sound);
    w
}

/// What is said in `sound`, by the engine in its jail: it sees itself, its model and the sound,
/// read-only, and nothing else.
pub(crate) fn written(
    d: &Dirs,
    pin: &ModelPin,
    lang: &str,
    sound: &[u8],
    wall: Duration,
) -> Res<String> {
    let jail = Jail::detect()?;
    let parent = d.need_runtime()?;
    // One is written at a time: what is there is of a Clio that was killed while she wrote.
    for old in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        if old.file_name().to_string_lossy().starts_with(SOUND) {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    let work = ScratchDir::new_in(parent, "voice")?;
    super::super::write_private(&work.path().join("voice.wav"), &wav(sound))?;
    let engine = pin.runtime.first().ok_or("no engine")?;
    let mounts = [
        (d.home.join(&pin.runtime_dir).join(&engine.into), "/engine"),
        (d.home.join(&pin.dir), "/model"),
    ];
    let seen: Vec<PathBuf> = mounts
        .iter()
        .map(|(host, at)| jail.shown_at(host, at))
        .collect::<Result<_, _>>()?;
    let model = pin.files.first().ok_or("no model")?;
    let path = |p: PathBuf| p.to_string_lossy().into_owned();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(4));
    let argv = vec![
        path(seen[0].join("crispasr")),
        "-m".into(),
        path(seen[1].join(&model.name)),
        "-l".into(),
        lang.into(),
        "-t".into(),
        threads.to_string(),
        // Its text alone, with no times.
        "-np".into(),
        "-nt".into(),
        "-f".into(),
        path(jail.work_inside(work.path()).join("voice.wav")),
    ];
    let out = jail.run(&Job {
        work: work.path().to_path_buf(),
        work_read_only: true,
        argv,
        mounts: mounts.iter().map(|(h, _)| h.clone()).zip(seen).collect(),
        limits: Some(Limits {
            timeout: wall,
            cpu_secs: wall.as_secs() * 4,
            mem_bytes: 4 << 30,
            ..Limits::default()
        }),
        ..Job::default()
    })?;
    if out.success() {
        return Ok(super::sanitize::multiline(&out.stdout).trim().to_owned());
    }
    // Never what it printed: it may hold the text.
    Err(if out.timed_out {
        words::pick("tardó demasiado", "it took too long").into()
    } else {
        tr!(
            "el motor de voz terminó mal ({:?})",
            "the voice engine failed ({:?})",
            out.exit_code.or(out.signal)
        )
    })
}
