//! The model's `notify` tool (S-83): a short, clean desktop notification, for the person's
//! conversation only. The text is the model's, so it is outside text on its way to a place that
//! draws it with no jail around it: the vault's cleaner first (a secret, a hidden character), one
//! line, links replaced, markup escaped, at most `MAX_NOTIFY` characters; after `--` so it can
//! never be an option; six an hour for the machine; and, in a conversation that read outside text,
//! read by the judge, with only `FIXED_NOTIFY` going out when it flags the text or is silent.
//!
//! A person whose last words in the channel came from the page is notified there instead (`leave`).
//!
//! The desktop notifier is the brain's to choose (`--notify`, with the bus variables it needs in
//! `--notify-env`): this host runs with an empty environment, and the model picks neither the
//! program nor what it runs with.

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::host::{now_ms, private_dir};
use crate::{DecisionOut, Request, Response, TextVerdict, ToolHost};

/// The longest notification, in characters.
pub const MAX_NOTIFY: usize = 120;
/// How many notifications an hour the machine shows.
pub const MAX_NOTIFY_PER_HOUR: usize = 6;
/// What goes out instead of a text the judge flagged or did not answer for.
pub const FIXED_NOTIFY: &str = "something waits for you";
/// How long the notifier is waited for.
const WAIT: Duration = Duration::from_secs(3);
const HOUR_MS: i64 = 3_600_000;
/// In the host's state folder: when each of the last notifications went out.
const COUNTS: &str = "notify.json";

const NOT_HERE: &str = "only the person's conversation notifies them";
const MARKED: &str = "this conversation is marked: no notification is sent";
const NO_DESKTOP: &str = "this machine shows no desktop notifications: say it in your message";
const NO_VAULT: &str = "the vault could not filter the text: no notification is sent";
const EMPTY: &str = "there is nothing to say: give the text of the notification";

/// What a conversation's tool host needs to notify (`--notify`, `--notify-env`).
#[derive(Debug, Clone)]
pub struct NotifyCfg {
    /// The notifier (`notify-send`), as the brain found it. It may not be there.
    pub program: PathBuf,
    /// What it runs with, and nothing else: the desktop's bus (`DBUS_SESSION_BUS_ADDRESS`,
    /// `XDG_RUNTIME_DIR`).
    pub env: Vec<(String, String)>,
    /// The page's folder (`<data>/web`): a person who writes from the page is notified there.
    pub web: Option<PathBuf>,
}

/// Whether the person's last words in channel `key` came from the page, whose folder is `web`
/// (the brain writes it in the channel's state there, at each turn of theirs).
pub fn on_page(web: &Path, key: &str) -> bool {
    crate::channels::valid_name(key)
        && fs::read(web.join(format!("chat/{key}.json")))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|v| v["page"] == true)
}

/// Leaves `text` for the page, which shows it or sends it to the person's devices.
pub fn leave(web: &Path, key: &str, text: &str) -> Result<(), String> {
    put(web, key, text, false)
}

/// `leave` of a notice of Clio's own (a wake dropped, a service's alert), shaped as the model's
/// texts are: nothing else says it on the page, so the page shows it in the channel open too.
pub fn alert(web: &Path, key: &str, text: &str) -> Result<(), String> {
    put(web, key, &shape(text), true)
}

fn put(web: &Path, key: &str, text: &str, alert: bool) -> Result<(), String> {
    // Two in one millisecond are two files, in the order they came.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let now = now_ms();
    let file = format!("push/new/{now:013}-{}-{n:06}.json", std::process::id());
    let n = serde_json::json!({"at_ms": now, "channel": key, "text": plain(text), "alert": alert});
    crate::pending::write_private(&web.join(file), &n.to_string())
}

/// `text` as it was before `shape` escaped it (`&amp;` last, so `&amp;lt;` comes back as `&lt;`),
/// for what draws no markup.
pub fn plain(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The variables a notifier may be given (`--notify-env`): where the desktop's bus is.
pub const NOTIFY_ENV: [&str; 2] = ["DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR"];

#[derive(Serialize, Deserialize, Default)]
struct Counts {
    sent_ms: Vec<i64>,
}

/// A place in the hour, taken under the machine's lock: every conversation and every process
/// counts in the same file. A time in the future (the clock was put back) counts too, so the
/// budget opens only with time. A file that cannot be read starts again.
fn reserve(state: &Path, now: i64) -> Result<(), String> {
    private_dir(state).map_err(|e| format!("notifications: {e}"))?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(state.join("notify.lock"))
        .map_err(|e| format!("notifications: {e}"))?;
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)
        .map_err(|e| format!("notifications: {e}"))?;
    let file = state.join(COUNTS);
    let mut c: Counts = fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    c.sent_ms.retain(|&t| t > now - HOUR_MS);
    if c.sent_ms.len() >= MAX_NOTIFY_PER_HOUR {
        return Err(format!(
            "{MAX_NOTIFY_PER_HOUR} notifications an hour at most: say it in your message"
        ));
    }
    c.sent_ms.push(now);
    let text = serde_json::to_string(&c).map_err(|e| format!("notifications: {e}"))?;
    crate::pending::write_private(&file, &text)
}

/// `text` shown by the notifier `program`, run with only `env` and waited for at most `WAIT`: the
/// one sender, for the model's notifications and for Clio's own notices (the brain's). The text
/// is after `--`: whatever it says, it is never an option.
pub fn show(program: &Path, env: &[(String, String)], text: &str) -> Result<(), String> {
    let mut child = clio_core::child::command(program)
        .args(argv(program, text))
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("it did not start: {e}"))?;
    let end = Instant::now() + WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(()),
            Ok(Some(s)) => return Err(format!("it failed: {s}")),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("it did not answer in 3 s".into());
            }
            Err(e) => return Err(format!("it failed: {e}")),
        }
    }
}

/// The notifier's arguments for `text`, always after `--`, so it is never an option. macOS's
/// `osascript` gets it as an argument of a fixed script, never inside the script, and draws no
/// markup, so the escapes of `shape` go back to their characters; any other is `notify-send`.
fn argv(program: &Path, text: &str) -> Vec<String> {
    if program.file_name().is_some_and(|n| n == "osascript") {
        return [
            "-e",
            "on run argv",
            "-e",
            "display notification (item 1 of argv) with title (item 2 of argv)",
            "-e",
            "end run",
            "--",
            &plain(text),
            "Clio",
        ]
        .map(String::from)
        .to_vec();
    }
    ["-a", "Clio", "--", "Clio", text]
        .map(String::from)
        .to_vec()
}

/// What the vault's cleaner left of a text, as a notification: one line, links (a bare domain
/// with a path too) replaced by `[link]`, `&`, `<` and `>` escaped, and no more than `MAX_NOTIFY` characters, never cut inside
/// an escape.
fn shape(clean: &str) -> String {
    static MARK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\[secret(?:o)?:[^\]]*\]").expect("a fixed pattern"));
    static LINK: LazyLock<Regex> = LazyLock::new(|| {
        // A scheme, `www.`, `mailto:`, or a bare domain with a path (`evil.example/login`).
        Regex::new(
            r"(?i)(?:[a-z][a-z0-9+.-]*://|www\.|mailto:)\S+|\b(?:[a-z0-9-]+\.)+[a-z]{2,}/\S*",
        )
        .expect("a fixed pattern")
    });
    let line = MARK
        .replace_all(clean, "[secret]")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let line = LINK.replace_all(&line, "[link]");
    let (mut out, mut n) = (String::new(), 0);
    for c in line.chars() {
        let part = match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            c => c.to_string(),
        };
        let len = part.chars().count();
        if n + len > MAX_NOTIFY {
            break;
        }
        out.push_str(&part);
        n += len;
    }
    out.trim_end().to_owned()
}

impl ToolHost {
    /// What a notification may say of `text`: cleaned by the vault's cleaner first (a secret is
    /// crossed out whole before any cut), one line, links replaced by `[link]`, `&`, `<` and `>`
    /// escaped, and no more than `MAX_NOTIFY` characters, never cut inside an escape.
    pub fn tidy_notice(&self, text: &str) -> String {
        shape(&self.clean(text))
    }

    pub(crate) fn notify_op(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let no = |rule: &str, why: &str| {
            self.refuse(&req.id, rule, why.to_owned(), self.is_tainted(&req.session))
        };
        let (Some(cfg), Some(h)) = (&self.notify, &self.host) else {
            return no("notify/not-here", NOT_HERE);
        };
        if self.is_marked(&req.session) {
            return no("notify/marked", MARKED);
        }
        // A vault that cannot answer lets nothing through, not even the cleaner's stand-in text.
        let Some(clean) = self.try_clean(args.get("text").and_then(Value::as_str).unwrap_or(""))
        else {
            return no("notify/vault", NO_VAULT);
        };
        let text = shape(&clean);
        if text.is_empty() {
            return no("notify/empty", EMPTY);
        }
        let page = cfg.web.as_deref().filter(|w| on_page(w, &self.channel.key));
        if page.is_none() && !cfg.program.is_file() {
            return no("notify/none", NO_DESKTOP);
        }
        // Before the judge: whatever the judge says, something goes out, so this place is used.
        if let Err(why) = reserve(&h.cfg.state, now_ms()) {
            return no("notify/limit", &why);
        }
        // A conversation that read outside text may have been told what to write.
        let mut why_fixed = None;
        if self.is_tainted(&req.session) {
            // With no judge to read it the text cannot be let through: `verdict_of` would say clean.
            let verdict = if self.memory.as_ref().is_some_and(|m| m.judge_on()) {
                self.verdict_of(&text, "notify")
            } else {
                TextVerdict::NoJudge
            };
            match verdict {
                TextVerdict::Clean => {}
                TextVerdict::Injection => {
                    self.flagged(
                        &h.cfg.state,
                        (&h.cfg.run, &req.session),
                        ("notify", "[text withheld: the judge flagged it]"),
                        "notify/flagged",
                    );
                    why_fixed = Some("the judge flagged the text");
                }
                TextVerdict::NoJudge | TextVerdict::NoAnswer => {
                    why_fixed = Some("the judge did not answer for the text");
                }
            }
        }
        let shown = if why_fixed.is_some() {
            FIXED_NOTIFY
        } else {
            &text
        };
        let sent = match page {
            Some(w) => leave(w, &self.channel.key, shown),
            None => show(&cfg.program, &cfg.env, shown),
        };
        let (outcome, said) = match sent {
            Ok(()) => ("notified", None),
            Err(e) => ("failed", Some(e)),
        };
        if let Err(e) = h.log(
            &req.session,
            "notify",
            shown,
            false,
            outcome,
            "notify/sent",
            None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
        if let Some(e) = said {
            return no(
                "notify/failed",
                &format!("the notifier did not show it ({e}): say it in your message"),
            );
        }
        let content = match why_fixed {
            Some(w) => format!("sent with fixed words ({w})"),
            None => "sent".to_owned(),
        };
        // The page or a device shows it later, if at all: nobody has seen it yet.
        let content = match page {
            Some(_) => format!(
                "{content} to the page, not confirmed: it shows it, or their devices with notifications on do, unless this channel is open there"
            ),
            None => content,
        };
        Response {
            id: req.id.clone(),
            ok: true,
            content: content.clone(),
            data: Value::Null,
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: "notify/sent".into(),
                reason: content,
            },
            tainted: self.is_tainted(&req.session),
            external: false,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // S-83: each notification has its own file, also when several are left in one millisecond.
    #[test]
    fn notifications_left_at_once_are_all_kept() {
        let t = tempfile::tempdir().unwrap();
        for n in 0..50 {
            leave(t.path(), "principal", &n.to_string()).unwrap();
        }
        let mut files: Vec<_> = fs::read_dir(t.path().join("push/new"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        let texts: Vec<_> = files
            .iter()
            .map(|f| {
                serde_json::from_slice::<Value>(&fs::read(f).unwrap()).unwrap()["text"].clone()
            })
            .collect();
        let want: Vec<_> = (0..50).map(|n| Value::from(n.to_string())).collect();
        assert_eq!(texts, want, "each one, in order");
    }

    // S-83 on macOS: whatever the text says (quotes, a new line, AppleScript of its own), the
    // script before `--` is always the same and the text is only its argument, with the
    // escapes `shape` made back as characters; `notify-send` gets what it always got.
    #[test]
    fn the_text_is_only_ever_an_argument_of_a_fixed_script() {
        let osa = Path::new("/usr/bin/osascript");
        let fixed = argv(osa, "x");
        let head = &fixed[..fixed.iter().position(|a| a == "--").unwrap()];
        for text in [
            "plain",
            "\"; do shell script \"touch /tmp/pwned\" --",
            "line one\nend run\non run",
            &shape("a <b> & c"),
            "-e",
        ] {
            let a = argv(osa, text);
            let dash = a.iter().position(|x| x == "--").unwrap();
            assert_eq!(&a[..dash], head, "{text}");
            let want = text
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&");
            assert_eq!(a[dash + 1..], [want, "Clio".to_owned()], "{text}");
        }
        assert_eq!(argv(osa, &shape("a <b> & c"))[7], "a <b> & c");
        assert_eq!(
            argv(Path::new("/usr/bin/notify-send"), "a &amp; b"),
            ["-a", "Clio", "--", "Clio", "a &amp; b"]
        );
    }
}
