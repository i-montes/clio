//! The clio-memory daemon: one process per data folder holds the only copy of each model, and
//! Clio asks it instead of loading its own.
//!
//! - Vectors ([`shared`]): without the `clio-memory` binary on the `PATH`, with
//!   `CLIO_MEMORY_NO_DAEMON=1`, or when the daemon does not answer with the model Clio would load
//!   itself, Clio loads it as before.
//! - Decisions ([`local_judge`]): the local Temis. The daemon judges when it can; when there is
//!   none, it is older than this library, it has no judge, or the request is too long for it, this
//!   process loads Temis and judges. Nothing leaves the machine either way.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use clio_memory::Embedder;
use clio_memory::agent::EmbedModel;
use clio_memory::daemon::proto::newer;
use clio_memory::daemon::{Launch, NO_DAEMON, NO_JUDGE, RemoteEmbedder, TOO_LONG, decide, request};
use serde_json::Value;

type Connect = Box<dyn Fn() -> Result<Arc<dyn Embedder>, String> + Send + Sync>;

/// `local` (the model Clio would load), with its vectors taken from the daemon of `data` when
/// the clio-memory binary is installed. The daemon is asked for (and started) only when the first
/// vector is needed. Not for a process whose environment holds a secret (the tool host): the
/// daemon it starts would keep that environment.
pub fn shared(data: &Path, local: Arc<EmbedModel>) -> Arc<EmbedModel> {
    let path = std::env::var("PATH").unwrap_or_default();
    let Some(exe) = daemon_exe(&path, std::env::var_os("CLIO_MEMORY_NO_DAEMON").as_deref()) else {
        return local;
    };
    let data = data.to_path_buf();
    with_daemon(
        local,
        Box::new(move || {
            if !may_connect(&request(&data, None, &serde_json::json!({"op": "status"}))) {
                return Err("the daemon is from an earlier version".into());
            }
            let launch = Launch {
                exe: exe.clone(),
                env: vec![],
            };
            RemoteEmbedder::connect(&data, launch).map(|r| Arc::new(r) as Arc<dyn Embedder>)
        }),
    )
}

/// A judge's question (the remote API's body) and its answer.
pub type Ask = Box<dyn Fn(&Value) -> Result<Value, String> + Send + Sync>;

/// Temis on this machine: the daemon's when it can answer, else this process' own.
pub struct LocalJudge {
    daemon: Option<Ask>,
    own: Ask,
    /// The last question found no daemon to take it.
    alone: AtomicBool,
}

impl LocalJudge {
    pub fn new(daemon: Option<Ask>, own: Ask) -> Self {
        let alone = AtomicBool::new(daemon.is_none());
        Self { daemon, own, alone }
    }

    /// There was no daemon for the last question (it is gone, older, or did not say it is there):
    /// this process loads Temis, which takes longer.
    pub fn alone(&self) -> bool {
        self.alone.load(Ordering::SeqCst)
    }

    /// The daemon's answer; this process' when the daemon is not there, has no judge, or cannot
    /// take a request this long. Any other error of the daemon is the answer (no answer).
    pub fn decide(&self, body: &Value) -> Result<Value, String> {
        if let Some(daemon) = &self.daemon {
            let said = daemon(body);
            let gone = said.as_ref().is_err_and(|e| e.starts_with(NO_DAEMON));
            self.alone.store(gone, Ordering::SeqCst);
            match said {
                Err(e)
                    if [NO_DAEMON, NO_JUDGE, TOO_LONG]
                        .iter()
                        .any(|p| e.starts_with(p)) => {}
                other => return other,
            }
        }
        (self.own)(body)
    }
}

/// How long the daemon's `status` is waited for (clio-memory's own limit is 120 s, and its knob is
/// an environment variable of the whole process): one that does not answer by then is no daemon.
const STATUS_WAIT: Duration = Duration::from_secs(2);

/// `ask`, unless the daemon's `status` (asked once, waited for `wait`) says it is older than this
/// library, or does not come in time: that one is never sent a request (an older one would leave,
/// and the agents would lose it).
fn gated(
    status: impl Fn() -> Result<Value, String> + Send + Sync + 'static,
    ask: Ask,
    wait: Duration,
) -> Ask {
    let status = Arc::new(status);
    let ok = OnceLock::new();
    Box::new(move |body| {
        let ok = *ok.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            let status = status.clone();
            // Past the wait the worker is left to finish and its answer is dropped.
            std::thread::spawn(move || {
                let _ = tx.send(status());
            });
            rx.recv_timeout(wait).is_ok_and(|s| may_connect(&s))
        });
        if !ok {
            return Err(format!(
                "{NO_DAEMON}: the daemon is from an earlier version or did not answer"
            ));
        }
        ask(body)
    })
}

/// The process' one local judge, on Temis in `model_dir`, asking the daemon of `data` first. With
/// `launch` a daemon is started when none runs; never from a process whose environment holds a
/// secret (the tool host), as the daemon would keep it.
pub fn local_judge(data: &Path, model_dir: &Path, launch: bool) -> Arc<LocalJudge> {
    static ONE: OnceLock<Arc<LocalJudge>> = OnceLock::new();
    ONE.get_or_init(|| {
        Arc::new(LocalJudge::new(
            daemon_judge(data, launch),
            own_judge(model_dir),
        ))
    })
    .clone()
}

fn daemon_judge(data: &Path, launch: bool) -> Option<Ask> {
    let no_daemon = std::env::var_os("CLIO_MEMORY_NO_DAEMON");
    if no_daemon.as_deref() == Some(OsStr::new("1")) {
        return None;
    }
    // Launching needs the binary: without it there is no daemon.
    let launch = if launch {
        let path = std::env::var("PATH").unwrap_or_default();
        Some(Launch {
            exe: daemon_exe(&path, no_daemon.as_deref())?,
            env: vec![],
        })
    } else {
        None
    };
    let (asked, data) = (data.to_path_buf(), data.to_path_buf());
    Some(gated(
        move || request(&asked, None, &serde_json::json!({"op": "status"})),
        Box::new(move |body| decide(&data, launch.as_ref(), body)),
        STATUS_WAIT,
    ))
}

#[cfg(feature = "granite")]
fn own_judge(model_dir: &Path) -> Ask {
    let dir = model_dir.to_path_buf();
    Box::new(move |body| {
        clio_memory::temis_local::shared(&dir)?
            .decide(body)
            .map_err(|e| e.to_string())
    })
}

#[cfg(not(feature = "granite"))]
fn own_judge(_: &Path) -> Ask {
    Box::new(|_| Err("clio was built without granite".into()))
}

/// The version of the clio-memory library Clio is built with (the pin in Cargo.toml); the setup
/// installs the binary of the same release.
pub const LIBRARY: &str = "0.24.0";

/// Whether to connect, from the `status` of the daemon of the folder (asked without launching
/// one; `status` never makes it leave). A daemon older than [`LIBRARY`] would leave on the first
/// request ("stale") and the agents would lose it: it is left alone. None running: connect, and
/// the installed binary is the one launched.
fn may_connect(status: &Result<Value, String>) -> bool {
    match status.as_ref().ok().and_then(|s| s["bin"].as_str()) {
        Some(bin) => !newer(LIBRARY, bin),
        None => true,
    }
}

/// The clio-memory binary in `path_var`, absolute; none when `no_daemon` is `1`.
fn daemon_exe(path_var: &str, no_daemon: Option<&OsStr>) -> Option<PathBuf> {
    if no_daemon == Some(OsStr::new("1")) {
        return None;
    }
    crate::pi::install::find_in_path("clio-memory", path_var)
        .and_then(|p| std::path::absolute(p).ok())
}

/// `local` when it has no model; otherwise its model, whose vectors come from `connect` when that
/// gives the same model.
fn with_daemon(local: Arc<EmbedModel>, connect: Connect) -> Arc<EmbedModel> {
    let Ok(Some(own)) = local.get() else {
        return local;
    };
    EmbedModel::from_embedder(Arc::new(FromDaemon {
        own,
        connect,
        daemon: OnceLock::new(),
        broken: AtomicBool::new(false),
    }))
}

/// Clio's own model (its id and size; reading it takes the weights only when it embeds) and the
/// daemon, asked once.
struct FromDaemon {
    own: Arc<dyn Embedder>,
    connect: Connect,
    /// A failed connect is kept for the life of the process on purpose: asking again would cost
    /// seconds each time, and under a version skew it would stop the agents' daemon again.
    daemon: OnceLock<Option<Arc<dyn Embedder>>>,
    /// The daemon failed to embed once: Clio's own model from then on, without trying (and maybe
    /// launching) it again on every call.
    broken: AtomicBool,
}

impl FromDaemon {
    /// The daemon, if it answered with the model Clio has: other vectors would not compare.
    fn daemon(&self) -> Option<&Arc<dyn Embedder>> {
        self.daemon
            .get_or_init(|| {
                let d = (self.connect)().ok()?;
                (d.model_id() == self.own.model_id() && d.dim() == self.own.dim()).then_some(d)
            })
            .as_ref()
    }
}

impl Embedder for FromDaemon {
    fn model_id(&self) -> &str {
        self.own.model_id()
    }
    fn dim(&self) -> usize {
        self.own.dim()
    }
    fn embed(&self, texts: &[&str]) -> clio_memory::Result<Vec<Vec<f32>>> {
        if let Some(d) = self
            .daemon()
            .filter(|_| !self.broken.load(Ordering::SeqCst))
        {
            match d.embed(texts) {
                Ok(v) => return Ok(v),
                Err(_) => self.broken.store(true, Ordering::SeqCst),
            }
        }
        self.own.embed(texts)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A model that answers `value` for each text, or fails; counts the calls.
    struct Fake {
        id: &'static str,
        value: f32,
        fails: bool,
        calls: AtomicUsize,
    }

    impl Embedder for Fake {
        fn model_id(&self) -> &str {
            self.id
        }
        fn dim(&self) -> usize {
            2
        }
        fn embed(&self, texts: &[&str]) -> clio_memory::Result<Vec<Vec<f32>>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fails {
                return Err(clio_memory::Error::Embedding("down".into()));
            }
            Ok(texts.iter().map(|_| vec![self.value; 2]).collect())
        }
    }

    fn fake(id: &'static str, value: f32, fails: bool) -> Arc<dyn Embedder> {
        Arc::new(Fake {
            id,
            value,
            fails,
            calls: AtomicUsize::new(0),
        })
    }

    fn local() -> Arc<EmbedModel> {
        EmbedModel::from_embedder(fake("granite", 1.0, false))
    }

    /// `with_daemon` with a daemon that gives `daemon`, and how many times it was asked for.
    fn model(daemon: Result<Arc<dyn Embedder>, String>) -> (Arc<EmbedModel>, Arc<AtomicUsize>) {
        let asked = Arc::new(AtomicUsize::new(0));
        let n = asked.clone();
        let m = with_daemon(
            local(),
            Box::new(move || {
                n.fetch_add(1, Ordering::SeqCst);
                daemon.clone()
            }),
        );
        (m, asked)
    }

    fn first_value(m: &EmbedModel) -> f32 {
        m.get().unwrap().unwrap().embed(&["hola"]).unwrap()[0][0]
    }

    #[test]
    fn the_daemon_is_asked_for_the_first_vector_and_only_once() {
        let (m, asked) = model(Ok(fake("granite", 2.0, false)));
        let e = m.get().unwrap().unwrap();
        assert_eq!((e.model_id(), e.dim()), ("granite", 2));
        assert_eq!(asked.load(Ordering::SeqCst), 0, "opening asks nothing");
        assert_eq!(first_value(&m), 2.0);
        assert_eq!(first_value(&m), 2.0);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn without_the_daemon_clio_uses_its_own_model() {
        let (m, _) = model(Err("no daemon".into()));
        assert_eq!(first_value(&m), 1.0);
    }

    #[test]
    fn a_daemon_with_another_model_is_not_used() {
        let (m, _) = model(Ok(fake("potion", 2.0, false)));
        assert_eq!(first_value(&m), 1.0);
    }

    #[test]
    fn a_daemon_that_fails_to_embed_leaves_it_to_clio() {
        let (m, _) = model(Ok(fake("granite", 2.0, true)));
        assert_eq!(first_value(&m), 1.0);
    }

    #[test]
    fn after_a_failed_embed_the_daemon_is_not_asked_again() {
        let daemon = Arc::new(Fake {
            id: "granite",
            value: 2.0,
            fails: true,
            calls: AtomicUsize::new(0),
        });
        let (m, asked) = model(Ok(daemon.clone() as Arc<dyn Embedder>));
        assert_eq!(first_value(&m), 1.0);
        assert_eq!(first_value(&m), 1.0);
        assert_eq!(daemon.calls.load(Ordering::SeqCst), 1);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    /// A daemon older than this library would leave on the first request ("stale"), and the agents
    /// that use it would lose it: Clio leaves it alone. None running, or one as new: connect.
    #[test]
    fn an_older_daemon_is_left_alone() {
        let status = |bin: &str| Ok(serde_json::json!({"ok": true, "bin": bin}));
        assert!(!may_connect(&status("0.0.1")));
        assert!(may_connect(&status(LIBRARY)));
        assert!(may_connect(&status("999.0.0")));
        assert!(may_connect(&Err("no daemon at /x/daemon.sock".into())));
    }

    /// The library's version, written here because clio-memory does not export it: moving the pin
    /// without changing it fails here.
    #[test]
    fn library_is_the_pinned_version() {
        let lock =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock"))
                .unwrap();
        let pinned = lock
            .split("[[package]]")
            .find(|p| p.contains("name = \"clio-memory\""))
            .and_then(|p| p.lines().find_map(|l| l.strip_prefix("version = \"")))
            .and_then(|v| v.strip_suffix('"'))
            .unwrap();
        assert_eq!(LIBRARY, pinned);
    }

    #[test]
    fn without_a_model_of_its_own_clio_never_asks_the_daemon() {
        let asked = Arc::new(AtomicUsize::new(0));
        let n = asked.clone();
        let m = with_daemon(
            EmbedModel::none(),
            Box::new(move || {
                n.fetch_add(1, Ordering::SeqCst);
                Ok(fake("granite", 2.0, false))
            }),
        );
        assert!(m.get().unwrap().is_none());
        assert_eq!(asked.load(Ordering::SeqCst), 0);
    }

    /// An `Ask` that answers `r`, and how many times it was called.
    fn counting(r: Result<Value, String>) -> (Ask, Arc<AtomicUsize>) {
        let n = Arc::new(AtomicUsize::new(0));
        let c = n.clone();
        let ask: Ask = Box::new(move |_| {
            c.fetch_add(1, Ordering::SeqCst);
            r.clone()
        });
        (ask, n)
    }

    fn answer(who: &str) -> Result<Value, String> {
        Ok(serde_json::json!({"model": "temis-0.3.0", "by": who}))
    }

    #[test]
    fn the_daemon_answers_when_it_can() {
        let (daemon, _) = counting(answer("daemon"));
        let (own, mine) = counting(answer("own"));
        let j = LocalJudge::new(Some(daemon), own);
        assert_eq!(j.decide(&Value::Null).unwrap()["by"], "daemon");
        assert_eq!(mine.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn no_daemon_or_no_judge_there_means_this_process_judges() {
        for e in [
            format!("{NO_DAEMON} en /x/daemon.sock (No such file)"),
            format!("{NO_JUDGE}: Temis no está instalado"),
            format!("{TOO_LONG} (2000000 bytes; el máximo es 1048576)"),
        ] {
            let (daemon, asked) = counting(Err(e.clone()));
            let (own, mine) = counting(answer("own"));
            let j = LocalJudge::new(Some(daemon), own);
            assert_eq!(j.decide(&Value::Null).unwrap()["by"], "own", "{e}");
            assert_eq!(asked.load(Ordering::SeqCst), 1);
            assert_eq!(mine.load(Ordering::SeqCst), 1, "{e}");
        }
        let (own, _) = counting(answer("own"));
        assert_eq!(
            LocalJudge::new(None, own).decide(&Value::Null).unwrap()["by"],
            "own"
        );
    }

    #[test]
    fn a_daemon_refusal_is_no_answer() {
        let (daemon, _) = counting(Err("judge failed: bad question".into()));
        let (own, mine) = counting(answer("own"));
        let j = LocalJudge::new(Some(daemon), own);
        assert_eq!(
            j.decide(&Value::Null).unwrap_err(),
            "judge failed: bad question"
        );
        assert_eq!(mine.load(Ordering::SeqCst), 0);
    }

    /// Review Focus 2: a daemon older than 0.17.0 still running after `clio update` is never sent
    /// a request (it would leave and the agents would lose it); this process judges instead.
    #[test]
    fn an_older_daemon_is_left_alone_and_this_process_judges() {
        let statuses = Arc::new(AtomicUsize::new(0));
        let n = statuses.clone();
        let (ask, asked) = counting(answer("daemon"));
        let old = gated(
            move || {
                n.fetch_add(1, Ordering::SeqCst);
                Ok(serde_json::json!({"bin": "0.16.0"}))
            },
            ask,
            STATUS_WAIT,
        );
        let e = old(&Value::Null).unwrap_err();
        assert!(e.starts_with(NO_DAEMON), "{e}");
        let _ = old(&Value::Null);
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        assert_eq!(
            statuses.load(Ordering::SeqCst),
            1,
            "the status is asked once"
        );
        let (own, mine) = counting(answer("own"));
        let j = LocalJudge::new(Some(old), own);
        assert_eq!(j.decide(&Value::Null).unwrap()["by"], "own");
        assert_eq!(mine.load(Ordering::SeqCst), 1);
        // As new, or none running (no status): asked.
        for status in [
            Ok(serde_json::json!({"bin": LIBRARY})),
            Err("no daemon".into()),
        ] {
            let (ask, asked) = counting(answer("daemon"));
            let g = gated(move || status.clone(), ask, STATUS_WAIT);
            assert_eq!(g(&Value::Null).unwrap()["by"], "daemon");
            assert_eq!(asked.load(Ordering::SeqCst), 1);
        }
    }

    /// A daemon that does not say its version in time is not waited for: this process judges.
    #[test]
    fn a_daemon_that_does_not_answer_its_status_in_time_is_no_daemon() {
        let (ask, asked) = counting(answer("daemon"));
        let slow = gated(
            || {
                std::thread::sleep(Duration::from_millis(500));
                Ok(serde_json::json!({"bin": LIBRARY}))
            },
            ask,
            Duration::from_millis(20),
        );
        let t = std::time::Instant::now();
        let e = slow(&Value::Null).unwrap_err();
        assert!(e.starts_with(NO_DAEMON), "{e}");
        assert!(t.elapsed() < Duration::from_millis(400));
        assert_eq!(asked.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_binary_is_looked_up_in_the_path_and_can_be_turned_off() {
        let t = tempfile::tempdir().unwrap();
        let empty = t.path().join("empty");
        let bin = t.path().join("bin");
        std::fs::create_dir(&empty).unwrap();
        std::fs::create_dir(&bin).unwrap();
        assert_eq!(daemon_exe(empty.to_str().unwrap(), None), None);
        let exe = bin.join("clio-memory");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", empty.display(), bin.display());
        assert_eq!(daemon_exe(&path, None), Some(exe.clone()));
        assert_eq!(daemon_exe(&path, Some(OsStr::new("0"))), Some(exe));
        assert_eq!(daemon_exe(&path, Some(OsStr::new("1"))), None);
    }
}
