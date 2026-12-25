//! The RPC client for `pi --mode rpc`: one JSON object per line, records split on LF ONLY (a
//! U+2028 or U+2029 inside a string is not a boundary), an `id` per command, a tolerant
//! [`Event`] type, a deadline on every wait, cancellation, a `Drop` that kills the process
//! group, and stderr captured, capped and sanitized.
//!
//! A reader thread owns stdout. It routes responses to whoever waits for that `id`, answers
//! every extension dialog with "cancelled" (unless the client is interactive: then `select` and
//! `input` wait for [`RpcClient::ui_respond`], the person's answer) and queues everything else as
//! events. [`RpcClient`] is `Sync`: another thread may `steer` or
//! `abort` while one waits in [`RpcClient::run_prompt`].

use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{PiError, text};

/// Longest record accepted from Pi (a `get_messages` of a long session can be big).
const MAX_LINE: usize = 32 * 1024 * 1024;
/// Errors of the model kept in a run's summary.
const MAX_ERRORS: usize = 50;
/// How much of stderr is kept (the tail).
const STDERR_KEEP: usize = 32 * 1024;
/// How much of stderr is shown in an error.
const STDERR_SHOWN: usize = 800;
/// Options of a dialog, lines of a widget: more than this are dropped.
pub const MAX_UI_ITEMS: usize = 32;

/// Token counts and cost, in US dollars: what Pi says, until the register's prices put there what
/// the tokens are worth (`spend::Ledger::price`), which is what the screens show.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub total_tokens: u64,
    pub cost: f64,
    /// A flat-rate plan covers `cost`: it is not money paid.
    pub plan: bool,
    /// Some of the tokens have no known price: `cost` lacks them.
    pub unpriced: bool,
}

impl Usage {
    pub fn from_value(v: &Value) -> Option<Self> {
        let o = v.as_object()?;
        let n = |k: &str| o.get(k).and_then(Value::as_u64).unwrap_or(0);
        Some(Self {
            input: n("input"),
            output: n("output"),
            cache_read: n("cacheRead"),
            cache_write: n("cacheWrite"),
            total_tokens: n("totalTokens"),
            cost: o
                .get("cost")
                .and_then(|c| c.get("total"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            ..Self::default()
        })
    }

    pub fn add(&mut self, o: &Self) {
        // Pi's numbers: a counter near `u64::MAX` must not wrap (release) or panic (debug).
        self.input = self.input.saturating_add(o.input);
        self.output = self.output.saturating_add(o.output);
        self.cache_read = self.cache_read.saturating_add(o.cache_read);
        self.cache_write = self.cache_write.saturating_add(o.cache_write);
        self.total_tokens = self.total_tokens.saturating_add(o.total_tokens);
        self.cost += o.cost;
        self.plan |= o.plan;
        self.unpriced |= o.unpriced;
    }
}

/// A command's answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub id: Option<String>,
    pub command: String,
    pub success: bool,
    pub error: Option<String>,
    pub data: Value,
}

/// What Pi streams. Never fails to parse: an unknown `type` is [`Event::Unknown`], a missing
/// field takes a default. Text fields hold what Pi sent: pass them through [`text`] before
/// drawing them.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    AgentStart,
    AgentEnd {
        will_retry: bool,
    },
    /// Pi will not continue by itself: this ends a run for the client.
    AgentSettled {
        aborted: bool,
    },
    TurnStart,
    TurnEnd,
    MessageStart(MessageInfo),
    /// `kind` is Pi's `assistantMessageEvent.type` (`text_delta`, `thinking_delta`,
    /// `toolcall_start`...); `delta` is its text when it has one. `usage` is cumulative for the
    /// message in flight.
    MessageUpdate {
        usage: Option<Usage>,
        kind: String,
        delta: Option<String>,
    },
    MessageEnd(MessageInfo),
    ToolStart {
        id: String,
        name: String,
        args: Value,
    },
    ToolUpdate {
        id: String,
        name: String,
        partial: Value,
    },
    ToolEnd {
        id: String,
        name: String,
        result: Value,
        is_error: bool,
        duration_ms: Option<u64>,
    },
    CompactionStart {
        reason: String,
    },
    CompactionEnd {
        reason: String,
        aborted: bool,
        will_retry: bool,
        error: Option<String>,
        tokens_before: Option<u64>,
        tokens_after: Option<u64>,
    },
    AutoRetryStart {
        attempt: u64,
        max_attempts: u64,
        delay_ms: u64,
        error: String,
    },
    AutoRetryEnd {
        success: bool,
        attempt: u64,
        final_error: Option<String>,
    },
    SessionInfoChanged {
        name: Option<String>,
    },
    ExtensionError {
        path: String,
        event: String,
        error: String,
    },
    /// A dialog or notification from an extension (already answered "cancelled" if it was a
    /// dialog the client does not take). Text fields are as Pi sent them, capped in number.
    ExtensionUiRequest {
        id: String,
        method: String,
        /// `select`, `input`: the question.
        title: String,
        /// `select`: the choices (at most `MAX_UI_ITEMS`).
        options: Vec<String>,
        /// A dialog Pi resolves by itself after this long.
        timeout_ms: Option<u64>,
        /// `setWidget`: its key, and its lines (`None` clears it; at most `MAX_UI_ITEMS`).
        widget_key: String,
        widget_lines: Option<Vec<String>>,
    },
    /// A response nobody was waiting for (for example the answer to unparsable input).
    Response(Response),
    /// A line that is not JSON.
    Garbage(String),
    /// An event this client does not know (new Pi versions add events).
    Unknown {
        kind: String,
        raw: Value,
    },
}

/// What `message_start`/`message_end` carry that Clio uses.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MessageInfo {
    pub role: String,
    /// The text blocks joined.
    pub text: String,
    pub usage: Option<Usage>,
    /// The model that answered, as Pi names it.
    pub model: Option<String>,
    pub stop_reason: Option<String>,
    pub error_message: Option<String>,
    /// For a `system` message: the tools it declares (`toolsAdded`).
    pub tools_added: Vec<String>,
}

fn message_info(m: &Value) -> MessageInfo {
    let text = match &m["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    };
    MessageInfo {
        role: m["role"].as_str().unwrap_or("").to_owned(),
        text,
        usage: Usage::from_value(&m["usage"]),
        model: m["model"].as_str().map(str::to_owned),
        stop_reason: m["stopReason"].as_str().map(str::to_owned),
        error_message: m["errorMessage"].as_str().map(str::to_owned),
        tools_added: m["toolsAdded"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|t| t["name"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

impl Response {
    pub fn from_value(v: &Value) -> Self {
        Self {
            id: v["id"].as_str().map(str::to_owned),
            command: s(v, "command"),
            success: v["success"].as_bool().unwrap_or(false),
            error: v["error"].as_str().map(str::to_owned),
            data: v["data"].clone(),
        }
    }
}

impl Event {
    pub fn from_value(v: &Value) -> Self {
        let kind = v["type"].as_str().unwrap_or("");
        match kind {
            "agent_start" => Self::AgentStart,
            "agent_end" => Self::AgentEnd {
                will_retry: v["willRetry"].as_bool().unwrap_or(false),
            },
            "agent_settled" => Self::AgentSettled {
                aborted: v["aborted"].as_bool().unwrap_or(false),
            },
            "turn_start" => Self::TurnStart,
            "turn_end" => Self::TurnEnd,
            "message_start" => Self::MessageStart(message_info(&v["message"])),
            "message_end" => Self::MessageEnd(message_info(&v["message"])),
            "message_update" => {
                let u = &v["assistantMessageEvent"];
                Self::MessageUpdate {
                    usage: Usage::from_value(&v["usage"]),
                    kind: s(u, "type"),
                    delta: u["delta"].as_str().map(str::to_owned),
                }
            }
            "tool_execution_start" => Self::ToolStart {
                id: s(v, "toolCallId"),
                name: s(v, "toolName"),
                args: v["args"].clone(),
            },
            "tool_execution_update" => Self::ToolUpdate {
                id: s(v, "toolCallId"),
                name: s(v, "toolName"),
                partial: v["partialResult"].clone(),
            },
            "tool_execution_end" => Self::ToolEnd {
                id: s(v, "toolCallId"),
                name: s(v, "toolName"),
                result: v["result"].clone(),
                is_error: v["isError"].as_bool().unwrap_or(false),
                duration_ms: v["durationMs"].as_u64(),
            },
            "compaction_start" => Self::CompactionStart {
                reason: s(v, "reason"),
            },
            "compaction_end" => Self::CompactionEnd {
                reason: s(v, "reason"),
                aborted: v["aborted"].as_bool().unwrap_or(false),
                will_retry: v["willRetry"].as_bool().unwrap_or(false),
                error: v["errorMessage"].as_str().map(str::to_owned),
                tokens_before: v["result"]["tokensBefore"].as_u64(),
                tokens_after: v["result"]["estimatedTokensAfter"].as_u64(),
            },
            "auto_retry_start" => Self::AutoRetryStart {
                attempt: v["attempt"].as_u64().unwrap_or(0),
                max_attempts: v["maxAttempts"].as_u64().unwrap_or(0),
                delay_ms: v["delayMs"].as_u64().unwrap_or(0),
                error: s(v, "errorMessage"),
            },
            "auto_retry_end" => Self::AutoRetryEnd {
                success: v["success"].as_bool().unwrap_or(false),
                attempt: v["attempt"].as_u64().unwrap_or(0),
                final_error: v["finalError"].as_str().map(str::to_owned),
            },
            "session_info_changed" => Self::SessionInfoChanged {
                name: v["name"].as_str().map(str::to_owned),
            },
            "extension_error" => Self::ExtensionError {
                path: s(v, "extensionPath"),
                event: s(v, "event"),
                error: s(v, "error"),
            },
            "extension_ui_request" => {
                let list = |k: &str| {
                    v[k].as_array().map(|a| {
                        a.iter()
                            .take(MAX_UI_ITEMS)
                            .map(|x| x.as_str().unwrap_or("").to_owned())
                            .collect()
                    })
                };
                Self::ExtensionUiRequest {
                    id: s(v, "id"),
                    method: s(v, "method"),
                    title: s(v, "title"),
                    options: list("options").unwrap_or_default(),
                    timeout_ms: v["timeout"].as_u64(),
                    widget_key: s(v, "widgetKey"),
                    widget_lines: list("widgetLines"),
                }
            }
            "response" => Self::Response(Response::from_value(v)),
            _ => Self::Unknown {
                kind: kind.to_owned(),
                raw: v.clone(),
            },
        }
    }
}

/// `session` state from `get_state`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct State {
    pub session_id: String,
    pub session_file: Option<String>,
    pub session_name: Option<String>,
    pub provider: String,
    pub model: String,
    pub is_streaming: bool,
    pub message_count: u64,
    pub raw: Value,
}

impl State {
    pub fn from_value(v: &Value) -> Self {
        Self {
            session_id: s(v, "sessionId"),
            session_file: v["sessionFile"].as_str().map(str::to_owned),
            session_name: v["sessionName"].as_str().map(str::to_owned),
            provider: s(&v["model"], "provider"),
            model: s(&v["model"], "id"),
            is_streaming: v["isStreaming"].as_bool().unwrap_or(false),
            message_count: v["messageCount"].as_u64().unwrap_or(0),
            raw: v.clone(),
        }
    }
}

/// How full the model's context is. `tokens`/`percent` are `None` right after a compaction.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ContextUsage {
    pub tokens: Option<u64>,
    pub window: u64,
    pub percent: Option<f64>,
}

/// `get_session_stats`: totals for the whole session plus the context.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SessionStats {
    pub usage: Usage,
    pub context: Option<ContextUsage>,
    pub messages: u64,
    pub tool_calls: u64,
}

impl SessionStats {
    pub fn from_value(v: &Value) -> Self {
        let t = &v["tokens"];
        let n = |k: &str| t[k].as_u64().unwrap_or(0);
        let c = &v["contextUsage"];
        Self {
            usage: Usage {
                input: n("input"),
                output: n("output"),
                cache_read: n("cacheRead"),
                cache_write: n("cacheWrite"),
                total_tokens: n("total"),
                cost: v["cost"].as_f64().unwrap_or(0.0),
                ..Usage::default()
            },
            context: c.is_object().then(|| ContextUsage {
                tokens: c["tokens"].as_u64(),
                window: c["contextWindow"].as_u64().unwrap_or(0),
                percent: c["percent"].as_f64(),
            }),
            messages: v["totalMessages"].as_u64().unwrap_or(0),
            tool_calls: v["toolCalls"].as_u64().unwrap_or(0),
        }
    }
}

/// Watches events and keeps the numbers the status bar shows: tokens in and out, cost, and the
/// context. Feed it every event with [`UsageMeter::observe`]; call [`UsageMeter::refresh`] with
/// `get_session_stats` after each settled run (that is the authoritative figure).
#[derive(Debug, Clone, Default)]
pub struct UsageMeter {
    done: Usage,
    live: Option<Usage>,
    pub context: Option<ContextUsage>,
    pub compactions: u32,
    /// `(attempt, max)` while Pi retries a failed turn.
    pub retrying: Option<(u64, u64)>,
}

impl UsageMeter {
    pub fn observe(&mut self, e: &Event) {
        match e {
            Event::MessageUpdate { usage: Some(u), .. } => self.live = Some(*u),
            Event::MessageEnd(m) if m.role == "assistant" => {
                self.live = None;
                if let Some(u) = &m.usage {
                    self.done.add(u);
                }
            }
            Event::CompactionEnd {
                aborted: false,
                error: None,
                ..
            } => {
                self.compactions += 1;
                if let Some(c) = &mut self.context {
                    c.tokens = None;
                    c.percent = None;
                }
            }
            Event::AutoRetryStart {
                attempt,
                max_attempts,
                ..
            } => self.retrying = Some((*attempt, *max_attempts)),
            Event::AutoRetryEnd { .. } => self.retrying = None,
            _ => {}
        }
    }

    pub fn refresh(&mut self, st: &SessionStats) {
        self.done = st.usage;
        self.live = None;
        self.context = st.context;
    }

    /// Everything counted so far, including the message in flight.
    pub fn total(&self) -> Usage {
        let mut t = self.done;
        if let Some(l) = &self.live {
            t.add(l);
        }
        t
    }
}

/// Deadlines on every wait. Nothing in this client waits without one.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// One command and its response.
    pub request: Duration,
    /// Longest silence (no event at all) during a run.
    pub silence: Duration,
    /// Longest whole run.
    pub run: Duration,
    /// After `abort` or when closing: how long to wait before killing.
    pub grace: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            request: Duration::from_secs(30),
            silence: Duration::from_secs(180),
            run: Duration::from_secs(3600),
            grace: Duration::from_secs(5),
        }
    }
}

/// A flag the caller raises to stop a run; cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// What a finished run produced.
#[derive(Debug, Clone, Default)]
pub struct RunSummary {
    /// The last assistant message's text.
    pub text: String,
    /// Summed from every assistant message of the run.
    pub usage: Usage,
    pub aborted: bool,
    /// `handled`: an extension consumed the prompt, no run happened.
    pub handled: bool,
    pub tool_calls: u32,
    /// Why the run was cut by its budget (S-47), if it was.
    pub stopped: Option<crate::control::Stop>,
    /// What triage decided about the prompt, when it went through [`super::level::run_assessed`].
    pub assessment: Option<super::level::Assessment>,
    /// Provider errors reported inside messages (`stopReason: error`), as sent.
    pub errors: Vec<String>,
}

impl RunSummary {
    /// What to tell the person when a budget cap cut the run (S-47).
    pub fn stop_notice(&self) -> Option<String> {
        self.stopped
            .map(|s| format!("the task was stopped: {}", s.reason()))
    }
}

type Pending = Arc<Mutex<HashMap<String, Sender<Response>>>>;

/// Lines on their way to Pi's input. A writer thread owns the pipe: a Pi that stops reading blocks
/// that thread and nobody else (`enqueue` never waits), and dropping the sender closes the pipe
/// once what is queued has been written (Pi's orderly shutdown).
type Outbox = Arc<Mutex<Option<std::sync::mpsc::SyncSender<Vec<u8>>>>>;

/// Lines waiting for the writer: more than this means Pi has stopped reading.
const OUTBOX_LINES: usize = 64;

fn start_writer(mut pipe: ChildStdin) -> Outbox {
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(OUTBOX_LINES);
    std::thread::spawn(move || {
        while let Ok(line) = rx.recv() {
            if pipe.write_all(&line).and_then(|()| pipe.flush()).is_err() {
                break;
            }
        }
    });
    Arc::new(Mutex::new(Some(tx)))
}

/// Queues one line. `Err(true)`: the queue is full (Pi is not reading); `Err(false)`: it is closed.
fn enqueue(out: &Outbox, line: Vec<u8>) -> Result<(), bool> {
    use std::sync::mpsc::TrySendError;
    let g = out.lock().map_err(|_| false)?;
    match g.as_ref().ok_or(false)?.try_send(line) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(_)) => Err(true),
        Err(TrySendError::Disconnected(_)) => Err(false),
    }
}

pub struct RpcClient {
    child: Mutex<Child>,
    pid: u32,
    reaped: AtomicBool,
    stdin: Outbox,
    pending: Pending,
    events: Mutex<Receiver<Event>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    next_id: AtomicU64,
    pub timeouts: Timeouts,
    /// When set: every tool a system message declares or an execution starts must be in this list;
    /// otherwise the process is killed and the call fails.
    allowed_tools: Mutex<Option<(Vec<String>, bool)>>,
    /// A person answers `select` and `input` dialogs (`ui_respond`); otherwise they are cancelled.
    interactive: Arc<AtomicBool>,
    /// Events of Clio's own for the run in progress (`inject`): how a call's subagents stand.
    injected: Mutex<std::collections::VecDeque<Event>>,
    /// Images the person pasted, sent with the next `prompt` or `steer` (`attach`).
    attached: Mutex<Vec<Image>>,
}

/// An image the person pasted: its MIME type and its bytes in base64 (Pi's `ImageContent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub mime: &'static str,
    pub data: String,
}

/// Kills a whole process group (Pi and anything it started). Only called while the leader has
/// not been reaped, so the pid cannot belong to someone else.
fn kill_group(pid: u32) {
    // Not the `kill` found in the PATH: that is a program someone else could have put there.
    if let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
}

impl RpcClient {
    /// Starts `cmd` as the RPC process, pipes on all three streams. `cmd` comes from
    /// `clio_core::child::command`: its own session and process group, which `kill` ends.
    pub fn spawn(cmd: &mut clio_core::child::Command) -> Result<Self, PiError> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = cmd
            .spawn()
            .map_err(|e| PiError::Spawn(format!("could not start Pi: {e}")))?;
        Self::from_child(child)
    }

    fn from_child(mut child: Child) -> Result<Self, PiError> {
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(PiError::Spawn("Pi has no pipes".into()));
        };
        let pid = child.id();
        let stdin = start_writer(stdin);
        let pending: Pending = Arc::default();
        let (tx, rx) = mpsc::channel();
        let interactive = Arc::new(AtomicBool::new(false));
        {
            let (stdin, pending, ui) = (stdin.clone(), pending.clone(), interactive.clone());
            std::thread::spawn(move || reader(stdout, &stdin, &pending, &ui, &tx));
        }
        let errbuf: Arc<Mutex<Vec<u8>>> = Arc::default();
        {
            let errbuf = errbuf.clone();
            std::thread::spawn(move || {
                let mut r = stderr;
                let mut chunk = [0u8; 4096];
                while let Ok(n) = r.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut b) = errbuf.lock() {
                        b.extend_from_slice(&chunk[..n]);
                        if b.len() > STDERR_KEEP {
                            let cut = b.len() - STDERR_KEEP;
                            b.drain(..cut);
                        }
                    }
                }
            });
        }
        Ok(Self {
            child: Mutex::new(child),
            pid,
            reaped: AtomicBool::new(false),
            stdin,
            pending,
            events: Mutex::new(rx),
            stderr: errbuf,
            next_id: AtomicU64::new(1),
            timeouts: Timeouts::default(),
            allowed_tools: Mutex::new(None),
            interactive,
            injected: Mutex::default(),
            attached: Mutex::default(),
        })
    }

    /// A person is there to answer the extension's `select` and `input` dialogs.
    pub fn set_interactive(&self, on: bool) {
        self.interactive.store(on, Ordering::SeqCst);
    }

    /// The person's answer to a dialog: its value, or `None` (dismissed). An id Pi no longer
    /// waits for (it timed out) is ignored by Pi.
    pub fn ui_respond(&self, id: &str, value: Option<&str>) -> Result<(), PiError> {
        self.send(&match value {
            Some(v) => json!({"type": "extension_ui_response", "id": id, "value": v}),
            None => json!({"type": "extension_ui_response", "id": id, "cancelled": true}),
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Restrict tools to these names (see the field's doc). With `exact_first`, the first system
    /// message of a new session (it declares every tool) must declare EXACTLY this set: a guard
    /// that failed to load shows up as a missing tool and the process is killed.
    pub fn set_allowed_tools(&self, tools: Vec<String>, exact_first: bool) {
        if let Ok(mut a) = self.allowed_tools.lock() {
            *a = Some((tools, exact_first));
        }
    }

    /// Pi's stderr so far: sanitized, tail only.
    pub fn stderr_text(&self) -> String {
        let raw = self.stderr.lock().map(|b| b.clone()).unwrap_or_default();
        text::block(&String::from_utf8_lossy(&raw), STDERR_SHOWN)
    }

    fn exited(&self) -> PiError {
        // Give the stderr thread a moment to drain what the dying process wrote.
        std::thread::sleep(Duration::from_millis(50));
        PiError::Exited {
            stderr: self.stderr_text(),
        }
    }

    fn send(&self, v: &Value) -> Result<(), PiError> {
        let mut line = serde_json::to_vec(v).map_err(|e| PiError::Protocol(e.to_string()))?;
        line.push(b'\n');
        enqueue(&self.stdin, line).map_err(|full| {
            if full {
                PiError::Timeout {
                    what: "Pi does not read its input".into(),
                    secs: 0,
                }
            } else {
                self.exited()
            }
        })
    }

    /// Sends one command and waits for its response (at most `timeout`). Returns its `data`.
    pub fn request_with(
        &self,
        kind: &str,
        fields: Value,
        timeout: Duration,
    ) -> Result<Value, PiError> {
        self.request_until(kind, fields, timeout, None)
    }

    /// `request_with` that also stops waiting (`PiError::Cancelled`) once `cancel` is raised.
    pub fn request_until(
        &self,
        kind: &str,
        fields: Value,
        timeout: Duration,
        cancel: Option<&Cancel>,
    ) -> Result<Value, PiError> {
        let id = format!("clio-{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        let (tx, rx) = mpsc::channel();
        self.pending
            .lock()
            .map_err(|_| PiError::Protocol("poisoned".into()))?
            .insert(id.clone(), tx);
        let mut cmd = fields;
        if !cmd.is_object() {
            cmd = json!({});
        }
        cmd["id"] = json!(id);
        cmd["type"] = json!(kind);
        if let Err(e) = self.send(&cmd) {
            self.forget(&id);
            return Err(e);
        }
        let end = Instant::now() + timeout;
        let got = loop {
            let left = end.saturating_duration_since(Instant::now());
            let step = if cancel.is_some() {
                left.min(Duration::from_millis(100))
            } else {
                left
            };
            match rx.recv_timeout(step) {
                Err(RecvTimeoutError::Timeout) if cancel.is_some_and(Cancel::is_cancelled) => {
                    self.forget(&id);
                    return Err(PiError::Cancelled);
                }
                Err(RecvTimeoutError::Timeout) if !left.is_zero() => {}
                r => break r,
            }
        };
        match got {
            Ok(r) if r.success => Ok(r.data),
            Ok(r) => Err(PiError::Command {
                command: kind.to_owned(),
                message: text::line(r.error.as_deref().unwrap_or("no detail"), 300),
            }),
            Err(RecvTimeoutError::Timeout) => {
                self.forget(&id);
                Err(PiError::Timeout {
                    what: format!("comando {kind}"),
                    secs: timeout.as_secs(),
                })
            }
            Err(RecvTimeoutError::Disconnected) => Err(self.exited()),
        }
    }

    pub fn request(&self, kind: &str, fields: Value) -> Result<Value, PiError> {
        self.request_with(kind, fields, self.timeouts.request)
    }

    fn forget(&self, id: &str) {
        if let Ok(mut p) = self.pending.lock() {
            p.remove(id);
        }
    }

    /// An event of Clio's own for the run in progress, handed out by `next_event` before Pi's
    /// (a `ToolUpdate` of a call Clio serves, S-73). It never comes from Pi, and is not checked.
    pub fn inject(&self, e: Event) {
        if let Ok(mut q) = self.injected.lock() {
            q.push_back(e);
        }
    }

    /// What `inject` left that no run handed out (it came after the run ended).
    pub fn take_injected(&self) -> Vec<Event> {
        self.injected
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    /// The next event, or `None` if none came within `timeout`. Err when Pi is gone (after the
    /// queue is drained) or when the allowed-tools rule is broken (Pi is killed first).
    pub fn next_event(&self, timeout: Duration) -> Result<Option<Event>, PiError> {
        if let Some(e) = self.injected.lock().ok().and_then(|mut q| q.pop_front()) {
            return Ok(Some(e));
        }
        let r = self
            .events
            .lock()
            .map_err(|_| PiError::Protocol("poisoned".into()))?
            .recv_timeout(timeout);
        match r {
            Ok(e) => {
                self.check_tools(&e)?;
                Ok(Some(e))
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(self.exited()),
        }
    }

    fn check_tools(&self, e: &Event) -> Result<(), PiError> {
        let mut guard = self
            .allowed_tools
            .lock()
            .map_err(|_| PiError::Protocol("poisoned".into()))?;
        let Some((allowed, exact_first)) = guard.as_mut() else {
            return Ok(());
        };
        if let Event::MessageStart(m) = e
            && m.role == "system"
            && std::mem::take(exact_first)
        {
            let mut want = allowed.clone();
            let mut got = m.tools_added.clone();
            want.sort();
            got.sort();
            if want != got {
                drop(guard);
                self.kill();
                return Err(PiError::Verification(format!(
                    "the active tools ({}) are not exactly the guard's ({})",
                    text::line(&got.join(", "), 120),
                    text::line(&want.join(", "), 120)
                )));
            }
        }
        let bad: Vec<&str> = match e {
            Event::MessageStart(m) | Event::MessageEnd(m) if m.role == "system" => m
                .tools_added
                .iter()
                .map(String::as_str)
                .filter(|t| !allowed.iter().any(|a| a == t))
                .collect(),
            Event::ToolStart { name, .. } if !allowed.iter().any(|a| a == name) => {
                vec![name.as_str()]
            }
            _ => vec![],
        };
        if bad.is_empty() {
            return Ok(());
        }
        let bad: Vec<String> = bad.into_iter().map(str::to_owned).collect();
        drop(guard);
        self.kill();
        Err(PiError::Verification(format!(
            "tools outside the allowed list: {}",
            text::line(&bad.join(", "), 200)
        )))
    }

    /// Kills the process and its group now.
    pub fn kill(&self) {
        if !self.reaped.load(Ordering::SeqCst) {
            kill_group(self.pid);
        }
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
        }
    }

    /// True while the process runs.
    pub fn is_alive(&self) -> bool {
        if self.reaped.load(Ordering::SeqCst) {
            return false;
        }
        let Ok(mut c) = self.child.lock() else {
            return false;
        };
        match c.try_wait() {
            Ok(None) => true,
            _ => {
                self.reaped.store(true, Ordering::SeqCst);
                false
            }
        }
    }

    /// Closes stdin (Pi's orderly shutdown), waits up to the grace period, then kills.
    pub fn shutdown(&self) {
        if let Ok(mut g) = self.stdin.lock() {
            *g = None;
        }
        let deadline = Instant::now() + self.timeouts.grace;
        while self.is_alive() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if self.is_alive() {
            self.kill();
        }
        if let Ok(mut c) = self.child.lock() {
            let _ = c.wait();
            self.reaped.store(true, Ordering::SeqCst);
        }
    }

    // ---- commands -------------------------------------------------------------------------

    pub fn abort(&self) -> Result<(), PiError> {
        self.request_with(
            "abort",
            json!({}),
            self.timeouts.grace.max(self.timeouts.request),
        )
        .map(|_| ())
    }
    pub fn steer(&self, message: &str) -> Result<(), PiError> {
        self.request("steer", self.with_images(message)).map(|_| ())
    }
    /// The next `prompt` or `steer` carries `images` (the person's message that names them).
    pub fn attach(&self, images: Vec<Image>) {
        if let Ok(mut a) = self.attached.lock() {
            *a = images;
        }
    }
    /// `message` with the images attached, taken: they go out once.
    fn with_images(&self, message: &str) -> Value {
        let images = self
            .attached
            .lock()
            .map(|mut a| std::mem::take(&mut *a))
            .unwrap_or_default();
        if images.is_empty() {
            return json!({"message": message});
        }
        let images: Vec<Value> = images
            .iter()
            .map(|i| json!({"type": "image", "data": i.data, "mimeType": i.mime}))
            .collect();
        json!({"message": message, "images": images})
    }
    pub fn follow_up(&self, message: &str) -> Result<(), PiError> {
        self.request("follow_up", json!({"message": message}))
            .map(|_| ())
    }
    pub fn get_state(&self) -> Result<State, PiError> {
        self.request("get_state", json!({}))
            .map(|v| State::from_value(&v))
    }
    /// `get_state` as the first thing asked of a Pi just started: it answers once Node has loaded it
    /// and its extensions, which takes long on a busy machine.
    pub fn first_state(&self) -> Result<State, PiError> {
        self.request_with("get_state", json!({}), self.timeouts.request * 4)
            .map(|v| State::from_value(&v))
    }
    pub fn get_messages(&self) -> Result<Vec<Value>, PiError> {
        let v = self.request_with("get_messages", json!({}), self.timeouts.request * 2)?;
        Ok(v["messages"].as_array().cloned().unwrap_or_default())
    }
    pub fn get_session_stats(&self) -> Result<SessionStats, PiError> {
        self.request("get_session_stats", json!({}))
            .map(|v| SessionStats::from_value(&v))
    }
    pub fn get_commands(&self) -> Result<Vec<Value>, PiError> {
        let v = self.request("get_commands", json!({}))?;
        Ok(v["commands"].as_array().cloned().unwrap_or_default())
    }
    pub fn get_fork_messages(&self) -> Result<Vec<Value>, PiError> {
        let v = self.request("get_fork_messages", json!({}))?;
        Ok(v["messages"].as_array().cloned().unwrap_or_default())
    }
    pub fn set_session_name(&self, name: &str) -> Result<(), PiError> {
        self.request("set_session_name", json!({"name": name}))
            .map(|_| ())
    }
    /// Manual compaction; `Ok` carries Pi's result (`summary`, `tokensBefore`...).
    pub fn compact(&self, instructions: Option<&str>) -> Result<Value, PiError> {
        let f = instructions.map_or_else(|| json!({}), |i| json!({"customInstructions": i}));
        self.request_with(
            "compact",
            f,
            self.timeouts.run.min(Duration::from_secs(600)),
        )
    }
    /// `Ok(false)` when an extension cancelled it.
    pub fn new_session(&self, parent: Option<&str>) -> Result<bool, PiError> {
        let f = parent.map_or_else(|| json!({}), |p| json!({"parentSession": p}));
        self.request("new_session", f)
            .map(|v| !v["cancelled"].as_bool().unwrap_or(false))
    }
    pub fn switch_session(&self, session_path: &str) -> Result<bool, PiError> {
        self.request("switch_session", json!({"sessionPath": session_path}))
            .map(|v| !v["cancelled"].as_bool().unwrap_or(false))
    }
    /// A new session forked from a user message (`entry_id` from [`Self::get_fork_messages`]).
    /// Returns the text of that message, or `None` if an extension cancelled.
    pub fn fork(&self, entry_id: &str) -> Result<Option<String>, PiError> {
        let v = self.request("fork", json!({"entryId": entry_id}))?;
        Ok((!v["cancelled"].as_bool().unwrap_or(false)).then(|| s(&v, "text")))
    }

    /// Sends a prompt and pumps events until Pi settles. `on_event` sees every event (including
    /// the ones that end the run). Ends with `Timeout` on the silence or run limits (after a
    /// best-effort `abort`), and honors `cancel` by sending `abort` and waiting up to the grace
    /// period for the run to settle.
    /// Like [`Self::run_prompt`], but the run is a task with hard caps (see [`super::budget`]).
    /// When a cap is hit Pi is aborted and the summary says which one in `stopped`; a Pi that does
    /// not settle within the grace time is killed and the call fails with [`PiError::Budget`].
    pub fn run_prompt_limited(
        &self,
        message: &str,
        cancel: &Cancel,
        guard: &mut super::budget::RunGuard,
        on_event: &mut dyn FnMut(&Event),
    ) -> Result<RunSummary, PiError> {
        self.run(message, cancel, Some(guard), on_event)
    }

    pub fn run_prompt(
        &self,
        message: &str,
        cancel: &Cancel,
        on_event: &mut dyn FnMut(&Event),
    ) -> Result<RunSummary, PiError> {
        self.run(message, cancel, None, on_event)
    }

    fn run(
        &self,
        message: &str,
        cancel: &Cancel,
        mut guard: Option<&mut super::budget::RunGuard>,
        on_event: &mut dyn FnMut(&Event),
    ) -> Result<RunSummary, PiError> {
        // Anything left over belongs to an earlier run.
        while self.next_event(Duration::ZERO)?.is_some() {}
        let ack = self.request("prompt", self.with_images(message))?;
        let mut sum = RunSummary::default();
        if ack["disposition"] == "handled" {
            sum.handled = true;
            return Ok(sum);
        }
        let start = Instant::now();
        let mut last = start;
        let mut abort_sent: Option<Instant> = None;
        // Tools running now, and since when: a host command may run as long as it needs (the
        // model gave it no limit), silently; the person's abort, not these deadlines, stops it.
        // The run's deadline counts only the time outside tools.
        let (mut running, mut tools_since, mut in_tools) = (0usize, start, Duration::ZERO);
        loop {
            // A cap that moves by itself (time) is checked on every pass, events or not.
            if let Some(s) = guard.as_deref_mut().and_then(|g| g.tick()) {
                sum.stopped.get_or_insert(s);
            }
            if (cancel.is_cancelled() || sum.stopped.is_some()) && abort_sent.is_none() {
                abort_sent = Some(Instant::now());
                let _ = self.abort();
            }
            if let Some(t) = abort_sent
                && t.elapsed() > self.timeouts.grace
            {
                self.kill();
                return Err(match sum.stopped {
                    Some(s) => PiError::Budget(s),
                    None => PiError::Cancelled,
                });
            }
            let outside = start.elapsed().saturating_sub(in_tools);
            if running == 0
                && (outside > self.timeouts.run || last.elapsed() > self.timeouts.silence)
            {
                let (what, secs) = if outside > self.timeouts.run {
                    ("the whole run", self.timeouts.run.as_secs())
                } else {
                    ("silence with no events", self.timeouts.silence.as_secs())
                };
                let _ = self.abort();
                return Err(PiError::Timeout {
                    what: what.into(),
                    secs,
                });
            }
            let Some(mut ev) = self.next_event(Duration::from_millis(50))? else {
                continue;
            };
            last = Instant::now();
            // Before anybody adds it up or shows it.
            if let Some(g) = guard.as_deref() {
                g.price(&mut ev);
            }
            match &ev {
                Event::MessageEnd(m) if m.role == "assistant" => {
                    sum.text.clone_from(&m.text);
                    if let Some(u) = &m.usage {
                        sum.usage.add(u);
                    }
                    if m.stop_reason.as_deref() == Some("error") {
                        // A bounded list: Pi could report an error on every message, forever.
                        if sum.errors.len() < MAX_ERRORS {
                            // As sent, but not longer than a message of an error should be.
                            let e = m.error_message.as_deref().unwrap_or_default();
                            sum.errors.push(e.chars().take(2000).collect());
                        }
                    }
                }
                Event::ToolStart { .. } => {
                    sum.tool_calls += 1;
                    if running == 0 {
                        tools_since = Instant::now();
                    }
                    running += 1;
                }
                Event::ToolEnd { .. } if running > 0 => {
                    running -= 1;
                    if running == 0 {
                        in_tools += tools_since.elapsed();
                    }
                }
                _ => {}
            }
            if let Some(s) = guard.as_deref_mut().and_then(|g| g.observe(&ev)) {
                sum.stopped.get_or_insert(s);
            }
            on_event(&ev);
            if let Event::AgentSettled { aborted } = ev {
                sum.aborted = aborted;
                return Ok(sum);
            }
        }
    }
}

impl Drop for RpcClient {
    fn drop(&mut self) {
        if let Ok(mut g) = self.stdin.lock() {
            *g = None;
        }
        if !self.reaped.load(Ordering::SeqCst) {
            kill_group(self.pid);
        }
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// The stdout thread: LF-split records, routing, extension dialogs answered "cancelled" (but for
/// `select` and `input` when a person answers them).
fn reader(
    stdout: std::process::ChildStdout,
    stdin: &Outbox,
    pending: &Pending,
    interactive: &AtomicBool,
    events: &Sender<Event>,
) {
    let mut r = std::io::BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        // `take` caps one record; read_until splits on b'\n' and nothing else.
        let n = (&mut r)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut buf);
        match n {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if buf.last() != Some(&b'\n') {
            if buf.len() > MAX_LINE {
                let _ = events.send(Event::Garbage(
                    "line too long, the connection was closed".into(),
                ));
            }
            if buf.len() > MAX_LINE {
                break;
            }
            // A last record without LF at EOF: still a record.
        }
        while matches!(buf.last(), Some(b'\n' | b'\r')) {
            buf.pop();
        }
        if buf.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&buf) else {
            let _ = events.send(Event::Garbage(text::line(
                &String::from_utf8_lossy(&buf),
                200,
            )));
            continue;
        };
        if v["type"] == "response"
            && let Some(id) = v["id"].as_str()
            && let Some(tx) = pending.lock().ok().and_then(|mut p| p.remove(id))
        {
            let _ = tx.send(Response::from_value(&v));
            continue;
        }
        if v["type"] == "extension_ui_request" {
            let method = v["method"].as_str();
            let dialog = matches!(method, Some("select" | "confirm" | "input" | "editor"));
            let answered =
                interactive.load(Ordering::SeqCst) && matches!(method, Some("select" | "input"));
            if dialog
                && !answered
                && let Some(id) = v["id"].as_str()
            {
                let reply = json!({"type": "extension_ui_response", "id": id, "cancelled": true});
                // Queued like any other line: the reader must never wait on a Pi that is not reading.
                let mut line = reply.to_string().into_bytes();
                line.push(b'\n');
                let _ = enqueue(stdin, line);
            }
        }
        if events.send(Event::from_value(&v)).is_err() {
            break;
        }
    }
    // Pi is gone: whoever waits for a response sees the channel close.
    if let Ok(mut p) = pending.lock() {
        p.clear();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // Second audit, finding 4: "nothing in this client waits without a deadline". A Pi that stops
    // reading its input (jailed, but not trusted) must not block the writer: a prompt bigger than
    // the pipe would wait for ever, and `abort` after it would wait behind the same lock.
    #[test]
    fn a_pi_that_does_not_read_its_input_never_blocks_the_client() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut cmd = clio_core::child::command("sh");
            cmd.args(["-c", "sleep 1000"]);
            let mut c = RpcClient::spawn(&mut cmd).unwrap();
            c.timeouts.request = Duration::from_millis(40);
            c.timeouts.grace = Duration::from_millis(40);
            let big = "x".repeat(1 << 20);
            let started = Instant::now();
            // Far more than the pipe (64 KiB) and the queue in front of it can hold.
            let answers: Vec<_> = (0..(OUTBOX_LINES + 6))
                .map(|_| c.request("prompt", json!({"message": big})).is_err())
                .collect();
            let abort = c.abort();
            c.kill();
            let _ = tx.send((answers, abort.is_err(), started.elapsed()));
        });
        let (answers, abort_failed, took) = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("the client blocked on a Pi that does not read");
        assert!(answers.iter().all(|e| *e), "none can be answered");
        assert!(abort_failed);
        assert!(took < Duration::from_secs(50), "took {took:?}");
    }

    // Second audit, batch D: killing Pi kills what Pi started too, without asking the PATH for a
    // `kill` program.
    #[test]
    fn killing_the_client_kills_the_whole_group() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("grandchild");
        let mut cmd = clio_core::child::command("sh");
        cmd.args(["-c", "sleep 1000 & echo $! > \"$0\"; wait"])
            .arg(&file);
        let c = RpcClient::spawn(&mut cmd).unwrap();
        let started = Instant::now();
        let pid = loop {
            if let Some(p) = std::fs::read_to_string(&file)
                .ok()
                .and_then(|t| t.trim().parse::<i32>().ok())
            {
                break p;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "no grandchild");
            std::thread::sleep(Duration::from_millis(20));
        };
        let alive = || {
            rustix::process::Pid::from_raw(pid)
                .is_some_and(|p| rustix::process::test_kill_process(p).is_ok())
        };
        assert!(alive());
        c.kill();
        let started = Instant::now();
        while alive() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(), "the grandchild survived the kill of the group");
    }

    #[test]
    fn events_parse_and_unknown_ones_do_not_fail() {
        let e = Event::from_value(
            &json!({"type":"tool_execution_end","toolCallId":"c1","toolName":"read","result":{"x":1},"isError":true,"durationMs":7}),
        );
        assert_eq!(
            e,
            Event::ToolEnd {
                id: "c1".into(),
                name: "read".into(),
                result: json!({"x":1}),
                is_error: true,
                duration_ms: Some(7)
            }
        );
        assert!(matches!(
            Event::from_value(&json!({"type":"brand_new","x":1})),
            Event::Unknown { .. }
        ));
        assert!(matches!(
            Event::from_value(&json!([1, 2])),
            Event::Unknown { .. }
        ));
        assert_eq!(
            Event::from_value(&json!({"type":"agent_settled"})),
            Event::AgentSettled { aborted: false }
        );
    }

    #[test]
    fn message_update_carries_usage_and_delta() {
        let e = Event::from_value(
            &json!({"type":"message_update","usage":{"input":100,"output":5,"totalTokens":105,"cost":{"total":0.5}},"assistantMessageEvent":{"type":"text_delta","delta":"hi"}}),
        );
        let Event::MessageUpdate { usage, kind, delta } = e else {
            panic!()
        };
        assert_eq!(
            (kind.as_str(), delta.as_deref()),
            ("text_delta", Some("hi"))
        );
        assert_eq!(usage.unwrap().input, 100);
    }

    #[test]
    fn the_meter_adds_finished_messages_and_the_live_one() {
        let mut m = UsageMeter::default();
        let upd = |i| Event::MessageUpdate {
            usage: Some(Usage {
                input: i,
                output: 1,
                ..Usage::default()
            }),
            kind: "text_delta".into(),
            delta: None,
        };
        m.observe(&upd(10));
        assert_eq!(m.total().input, 10);
        m.observe(&Event::MessageEnd(MessageInfo {
            role: "assistant".into(),
            usage: Some(Usage {
                input: 10,
                output: 2,
                ..Usage::default()
            }),
            ..MessageInfo::default()
        }));
        m.observe(&upd(5));
        assert_eq!((m.total().input, m.total().output), (15, 3));
        m.refresh(&SessionStats::from_value(&json!({"tokens":{"input":99,"output":9,"total":108},"cost":0.25,"contextUsage":{"tokens":null,"contextWindow":1000,"percent":null}})));
        assert_eq!((m.total().input, m.total().cost), (99, 0.25));
        assert_eq!(m.context.unwrap().window, 1000);
    }
}
