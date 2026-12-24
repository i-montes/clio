//! `clio` with no arguments in a terminal: the TUI.
//!
//! `app` holds the state and the pure `update`; the screens (`home`, `new_run`, `live`, `detail`,
//! `doctor`, and the views of `meter`) hold their state, keys and drawing; `keys` is the one key
//! map; `status` is the status bar; `sanitize` cleans every outside text before it is drawn;
//! `theme` has the colors and symbols. This file is the only one that touches the terminal and starts
//! threads: it turns `Cmd`s into work on worker threads and their answers into `Input::Bg`.

pub mod app;
pub mod approvals;
pub mod ask;
pub mod chat;
pub mod commands;
pub mod composer;
pub mod debug_view;
pub mod detail;
pub mod doctor;
pub mod home;
pub mod keys;
pub mod live;
pub mod markdown;
pub mod memory;
pub mod meter;
pub mod new_run;
pub mod onward;
pub mod panel;
pub mod review;
pub mod sanitize;
pub mod select;
pub mod sessions;
pub mod status;
pub mod subagents;
pub mod text;
pub mod theme;
pub mod todo;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_ask;
#[cfg(test)]
mod tests_commands;
#[cfg(test)]
mod tests_continuous;
#[cfg(test)]
mod tests_gallery;
#[cfg(test)]
mod tests_memory;
#[cfg(test)]
mod tests_review;
#[cfg(test)]
mod tests_views;

use std::io::{IsTerminal, Stdout};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clio_brain::agent::{Event, Observer};
use clio_brain::memory_link::{EmbedModel, MemoryLink};
use clio_brain::pi::rpc::Cancel;
use clio_brain::pi::sessions::{HISTORY_TURNS, read_history};
use clio_memory::Signal;
use crossterm::event::{
    self, Event as Term, KeyEventKind, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{cursor, execute, queue};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use self::app::{
    App, Bg, ChatInfo, Cmd, Input, NOTHING_TO_REOPEN, OpenTarget, Planned, draw, update,
};
use self::detail::Detail;
use self::home::{Header, KeyState};
use self::memory::MemoryData;
use self::new_run::Preview;
use super::apply;
use super::chat::{Harness, Session, SessionSource, Target};
use super::debug::DebugCtl;
use super::home::{Config, Dirs, Mode};
use super::runs::{self, RunOpts};
use super::usage::{self, RunLimits, RunUsage};
use super::{Res, words, work};

fn memory_id(s: &str) -> Result<clio_memory::MemoryId, String> {
    s.parse::<i64>().map(clio_memory::MemoryId).map_err(|_| {
        crate::tr!(
            "no es un id de memoria válido: {s}",
            "not a valid memory id: {s}"
        )
    })
}

static IN_TUI: AtomicBool = AtomicBool::new(false);

/// Gives the terminal back: normal screen, cooked mode, visible cursor. Safe to call twice.
pub fn restore_terminal() {
    clio_core::child::terminal_held(false);
    let mut out = std::io::stdout();
    // Once is enough: leaving the alternate screen again would jump the cursor back to where it
    // was saved and could overwrite the panic message that was just printed.
    if !out.is_terminal() || !IN_TUI.swap(false, Ordering::SeqCst) {
        return;
    }
    let _ = give_back(&mut out);
    let _ = disable_raw_mode();
}

/// Whether the chat takes the mouse: yes unless the person said `/mouse off` (`ui.chat_mouse`).
/// Then the trackpad scrolls the chat; Option (Mac) or Shift and drag selects text.
fn chat_mouse(dirs: &Dirs) -> bool {
    Config::load(dirs).is_ok_and(|c| c.ui.chat_mouse)
}

/// `/mouse on|off` saved in `config.json`, the old `ui.mouse` taken out (it is not read).
fn save_mouse(dirs: &Dirs, on: bool) -> Res<String> {
    super::connect::edit_section(dirs, "ui", true, |m| {
        m.remove("mouse");
        m.insert("chat_mouse".into(), on.into());
    })?;
    Ok(if on {
        words::pick(
            "ratón encendido: se guardó en config.json",
            "mouse on: saved in config.json",
        )
    } else {
        words::pick(
            "ratón apagado: se guardó en config.json",
            "mouse off: saved in config.json",
        )
    }
    .to_owned())
}

/// What the TUI writes when it takes the terminal: the alternate screen, bracketed paste, the
/// mouse if asked, and the kitty keyboard protocol's first flag alone ("disambiguate"), pushed on
/// the screen it was on and on the alternate one (kitty keeps a stack for each): with it
/// Shift+Enter is not Enter, and text still arrives as text. Pushing it also replaces a "report
/// all keys" mode another program left on, which would turn Shift+a into `a`. Terminals that do
/// not know the protocol ignore it (there Shift+Enter stays Enter). And xterm's
/// "modifyOtherKeys" off (`CSI > 4 ; 0 m`, its default, so nothing is restored at exit): left on
/// by another program, it sends Ctrl-C, Shift+a and `_` in a form crossterm drops.
fn take(out: &mut impl std::io::Write, mouse: bool) -> std::io::Result<()> {
    let apart =
        || PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES);
    queue!(
        out,
        crossterm::style::Print("\x1b[>4;0m"),
        apart(),
        EnterAlternateScreen,
        apart(),
        crossterm::event::EnableBracketedPaste
    )?;
    if mouse {
        queue!(out, crossterm::event::EnableMouseCapture)?;
    }
    out.flush()
}

/// Undoes `take`, each stack popped on its own screen.
fn give_back(out: &mut impl std::io::Write) -> std::io::Result<()> {
    queue!(
        out,
        crossterm::event::DisableBracketedPaste,
        crossterm::event::DisableMouseCapture,
        PopKeyboardEnhancementFlags,
        LeaveAlternateScreen,
        PopKeyboardEnhancementFlags,
        cursor::Show
    )?;
    out.flush()
}

/// A panic on the main thread must not leave the terminal in the alternate screen in raw mode:
/// restore it first, then let the usual message print on the normal screen. A panic in a worker
/// thread is caught where it happens and reported on screen, so it prints nothing here.
pub(crate) fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some("main") {
            restore_terminal();
            previous(info);
        }
    }));
}

/// The terminal's "set clipboard" sequence (OSC 52) for `text`, at most 64 KiB of it: base64, so
/// nothing in the text can end the sequence or reach the terminal as a command.
// shortcut: cut at 64 KiB (many terminals drop a longer one); the system's clipboard gets it whole.
pub fn osc52(text: &str) -> String {
    let mut end = text.len().min(64 * 1024);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("\x1b]52;c;{}\x07", base64(&text.as_bytes()[..end]))
}

/// `text` to the system's clipboard too, by the first of its programs that takes it
/// (`desktop::COPY`), in the background; what it says is ignored, and the text is never logged.
fn system_copy(text: String) {
    let _ = std::thread::Builder::new()
        .name("clio-worker".into())
        .spawn(move || {
            for (prog, args) in super::desktop::COPY {
                let Ok(mut child) = clio_core::child::command(prog)
                    .args(*args)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                else {
                    continue;
                };
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = std::io::Write::write_all(&mut stdin, text.as_bytes());
                }
                if child.wait().is_ok_and(|s| s.success()) {
                    return;
                }
            }
        });
}

/// Standard base64, padded.
pub(crate) fn base64(bytes: &[u8]) -> String {
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The model takes an image of up to 5 MB in base64.
pub(crate) const IMAGE_MAX: usize = 5 * 1024 * 1024 / 4 * 3;

/// The PNG on the system clipboard (`desktop::clipboard_png`), checked by its bytes.
/// shortcut: PNG only and no resizing (what screenshots and browsers copy); add JPEG or scaling
/// if a clipboard offers only those or a screenshot passes 3.75 MB.
fn clipboard_image() -> Result<clio_brain::pi::rpc::Image, String> {
    let (prog, args) = super::desktop::clipboard_png()?;
    let out = clio_core::child::command(prog)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| {
            crate::tr!(
                "no se puede leer el portapapeles: {prog}: {e}",
                "cannot read the clipboard: {prog}: {e}"
            )
        })?;
    let png = super::desktop::clipboard_bytes(out.stdout);
    if !out.status.success() || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(words::pick(
            "no hay ninguna imagen en el portapapeles",
            "no image on the clipboard",
        )
        .into());
    }
    if png.len() > IMAGE_MAX {
        return Err(crate::tr!(
            "la imagen es demasiado grande ({:.1} MB; hasta {:.2} MB)",
            "the image is too large ({:.1} MB; up to {:.2} MB)",
            png.len() as f64 / 1048576.0,
            IMAGE_MAX as f64 / 1048576.0
        ));
    }
    Ok(clio_brain::pi::rpc::Image {
        mime: "image/png",
        data: base64(&png),
    })
}

/// Restores the terminal when dropped, on every way out of `run` (and of `clio setup`'s screens).
pub(crate) struct Guard;

impl Guard {
    /// `mouse`: the chat takes clicks and the wheel (selecting text then needs Shift).
    pub(crate) fn enter(mouse: bool) -> Res<(Self, Terminal<CrosstermBackend<Stdout>>)> {
        let e = |x: std::io::Error| format!("terminal: {x}");
        enable_raw_mode().map_err(e)?;
        // From now on every child Clio starts is in a session of its own, its outputs not the
        // terminal (`child`); set only once the terminal is held, so a failure leaves it unset.
        clio_core::child::terminal_held(true);
        IN_TUI.store(true, Ordering::SeqCst);
        let guard = Self;
        let mut out = std::io::stdout();
        take(&mut out, mouse).map_err(e)?;
        let term = Terminal::new(CrosstermBackend::new(out)).map_err(e)?;
        Ok((guard, term))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

/// Opens the TUI and returns the exit code. `new`: a new session, not the last conversation.
/// `(new, channel)`: `clio --new` (a draft), `clio --canal <name>` (that channel, S-90).
pub fn run(
    dirs: Dirs,
    debug: bool,
    harness: Harness,
    mode: Option<Mode>,
    (new, canal): (bool, Option<String>),
) -> Res<i32> {
    install_panic_hook();
    // SIGTERM and SIGHUP (the window closes, `kill`) leave through the normal way out, so the
    // guard gives the terminal back; a handler cannot do that itself, it only sets this.
    let ended = Arc::new(AtomicUsize::new(0));
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
        signal_hook::flag::register_usize(sig, ended.clone(), sig as usize)
            .map_err(|e| format!("signals: {e}"))?;
        // The turn's mark must survive: set here, not when the loop notices `ended`.
        signal_hook::flag::register(sig, crate::cli::turn_mark::LEAVING_BY_SIGNAL.clone())
            .map_err(|e| format!("signals: {e}"))?;
    }
    let mouse = harness == Harness::Pi && chat_mouse(&dirs);
    let (_guard, mut term) = Guard::enter(mouse)?;
    let (tx, rx) = channel::<Input>();
    let dirs = Arc::new(dirs);
    let ctx = Ctx {
        sources: Arc::new(super::chat::sources(dirs.clone(), mode)),
        chat: Arc::default(),
        chat_cancel: Mutex::new(Cancel::new()),
        review_cancel: Mutex::new(Cancel::new()),
        refused: Arc::default(),
        dirs,
        tx,
        cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
        debug: DebugCtl::new(debug, false),
        closing: Arc::default(),
        answered: AtomicBool::new(false),
        quick: Arc::default(),
        logins: Arc::default(),
    };
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let mut app = App::new(&cwd, theme::Theme::from_env());
    app.debug = debug;
    app.mouse = mouse;
    let mut resume = vec![];
    if harness == Harness::Pi {
        app.use_pi();
        let cfg = Config::load(&ctx.dirs).ok();
        // As `LocalSource::open` decides it for a new session.
        app.host = mode
            .or_else(|| cfg.as_ref().map(|c| c.mode))
            .unwrap_or_default()
            == Mode::Host;
        if let Some(c) = &canal {
            resume = sessions::open_channel(&mut app, c);
        } else if !new && cfg.is_some_and(|c| c.session.continuous) {
            resume = sessions::resume(&mut app);
        }
    }
    // Old deleted conversations leave the trash; in the background, errors ignored.
    let trash = crate::cli::sessions::trash_dir(&ctx.dirs);
    let _ = std::thread::Builder::new()
        .name("clio-worker".into())
        .spawn(move || crate::cli::sessions::purge_trash(&trash, &clio_core::SystemClock));
    for c in app.start_cmds().into_iter().chain(resume) {
        exec_traced(&ctx, c);
    }
    let t0 = Instant::now();
    // Only for the terminal-restoration test: a deliberate panic inside the alternate screen.
    // Test hook for the terminal-restore test; compiled out of release builds (what `just install` ships).
    if cfg!(debug_assertions) && std::env::var_os("CLIO_TUI_PANIC_TEST").is_some() {
        panic!("deliberate panic to test that the terminal is restored");
    }
    let to_ms = |t: Instant| u64::try_from(t.duration_since(t0).as_millis()).unwrap_or(u64::MAX);
    // Only for the pseudo-terminal tests (debug builds): the text of every frame, to a file.
    let dump = std::env::var_os("CLIO_TUI_SCREEN_DUMP").filter(|_| cfg!(debug_assertions));
    // The terminal is read on its own thread: crossterm's reader loops forever, at full speed and
    // without returning, once the terminal is gone (a read that gives 0 bytes or EIO is retried),
    // so this loop never waits inside it and can always see a signal or a dead terminal.
    let (gone, reading) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(true)),
    );
    read_terminal(ctx.tx.clone(), gone.clone(), reading.clone());
    // Drawn when something came in (a key, a click, a resize, a background event), and every
    // 100 ms only while something on screen moves or counts (`App::animating`).
    let (mut dirty, mut drawn) = (true, Instant::now());
    while !app.quit && ended.load(Ordering::SeqCst) == 0 && !gone.load(Ordering::SeqCst) {
        if dirty
            || (app.animating() && drawn.elapsed() >= Duration::from_millis(100))
            || app.stale_after().is_some_and(|t| drawn.elapsed() >= t)
        {
            match term.draw(|f| draw(f, &app)) {
                Ok(frame) => {
                    if let Some(path) = &dump {
                        dump_screen(frame.buffer, std::path::Path::new(path));
                        trace(format_args!("drawn"));
                    }
                }
                // Nothing can be shown any more: leave as if the window closed.
                Err(_) => break,
            }
            (dirty, drawn) = (false, Instant::now());
        }
        // A terminal that hung up says so here even when no signal came.
        if !std::io::stdout().is_terminal() {
            break;
        }
        // Waits for an input or the next frame; never spins.
        let first = rx.recv_timeout(Duration::from_millis(100)).ok();
        // The clock first: a key is timed when it comes (the quiet rule of a question).
        let mut inputs: Vec<Input> = vec![Input::Tick(to_ms(Instant::now()))];
        inputs.extend(first);
        while let Ok(i) = rx.try_recv() {
            inputs.push(i);
        }
        dirty |= inputs.len() > 1;
        for i in inputs {
            match &i {
                Input::Key(k) => trace(format_args!("update {:?}", k.code)),
                Input::Tick(_) => {}
                _ => trace(format_args!("update (not a key)")),
            }
            let (next, cmds) = update(app, i);
            app = next;
            for c in cmds {
                if c == Cmd::Redraw {
                    // Not `Terminal::clear`: it asks the terminal where the cursor is and waits
                    // for an answer that some terminals never give. A new `Terminal` has empty
                    // buffers, so the next draw repaints every cell.
                    let cleared = execute!(
                        std::io::stdout(),
                        crossterm::terminal::Clear(crossterm::terminal::ClearType::All)
                    );
                    match Terminal::new(CrosstermBackend::new(std::io::stdout())) {
                        Ok(t) if cleared.is_ok() => term = t,
                        _ => gone.store(true, Ordering::SeqCst),
                    }
                } else {
                    exec_traced(&ctx, c);
                }
            }
        }
    }
    reading.store(false, Ordering::SeqCst);
    // A dead terminal leaves like a signal: no summary (nobody is there to wait for it).
    let cut = ended.load(Ordering::SeqCst) != 0 || !app.quit;
    // Leaving on purpose (not by a signal, nor a terminal that went away): the session's summary
    // is saved by a `clio close-session` of its own once this one is gone, so nobody waits for
    // it; a signal or a panic skips it. Sessions closed earlier only finish stopping.
    let hand = if cut {
        None
    } else {
        for h in ctx
            .closing
            .lock()
            .map(|mut v| v.drain(..).collect::<Vec<_>>())
            .unwrap_or_default()
        {
            let _ = h.join();
        }
        ctx.current_chat()
            .filter(|s| s.wants_summary())
            .and_then(|s| s.reference())
    };
    // A quick answer still at work finishes first (they take moments; 10 s at most), while its
    // session is still there; only a running command is stopped, below.
    let t = Instant::now();
    while ctx.quick.load(Ordering::SeqCst) > 0 && t.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    // A turn this ends is cut, not finished: its mark stays for the next start.
    if cut {
        crate::cli::turn_mark::LEAVING_BY_SIGNAL.store(true, Ordering::SeqCst);
    }
    // Pi and its toolhost die here, before the terminal is given back (and in `Drop` on a panic).
    ctx.stop_chat_now();
    if let Some(r) = hand {
        hand_summary(&r);
    }
    // An approval runs in this process, with its own host launcher: its units carry this pid and
    // outlive it (a signal can come while one runs).
    if ctx.answered.load(Ordering::SeqCst) {
        clio_node::host::stop_started_by(std::process::id());
    }
    // The shell convention for a process ended by a signal; a terminal that hung up is SIGHUP.
    Ok(match ended.load(Ordering::SeqCst) {
        0 if cut => 128 + signal_hook::consts::SIGHUP,
        0 => 0,
        sig => 128 + sig as i32,
    })
}

/// The terminal's events, to `tx`, until `reading` goes off. An error (the terminal is gone) sets
/// `gone` and ends the thread; the run loop notices on its next pass.
fn read_terminal(tx: Sender<Input>, gone: Arc<AtomicBool>, reading: Arc<AtomicBool>) {
    let flag = SetOnDrop(gone);
    // A thread that cannot start drops `flag` with its closure, so that sets `gone` too.
    let _ = std::thread::Builder::new()
        .name("clio-terminal".into())
        .spawn(move || {
            // Set however the thread ends, a panic too: the run loop then leaves the normal way
            // and gives the terminal back, instead of waiting for keys that never come.
            let _flag = flag;
            while reading.load(Ordering::SeqCst) {
                let ev = match event::poll(Duration::from_millis(100)) {
                    Ok(false) => continue,
                    Ok(true) => event::read(),
                    Err(e) => Err(e),
                };
                trace(format_args!("read {ev:?}"));
                match ev {
                    Ok(ev) => {
                        if let Some(i) = input_of(ev) {
                            let _ = tx.send(i);
                        }
                    }
                    Err(_) => break,
                }
            }
        });
}

/// `ctx.exec(c)`, its kind in the trace (only the kind: what it carries can be what was typed).
fn exec_traced(ctx: &Ctx, c: Cmd) {
    if cfg!(debug_assertions) {
        let kind = format!("{c:?}");
        trace(format_args!(
            "exec {}",
            kind.split(['(', ' ', '{']).next().unwrap_or("")
        ));
    }
    ctx.exec(c);
}

/// Only for the pseudo-terminal tests (debug builds): one line per terminal event read, input
/// handled, work started and frame drawn, to the file `CLIO_TUI_TRACE` names, so that a key the
/// screen never showed says where it stopped.
fn trace(what: std::fmt::Arguments) {
    use std::io::Write;
    static FILE: std::sync::OnceLock<Option<Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let file = FILE.get_or_init(|| {
        let path = std::env::var_os("CLIO_TUI_TRACE").filter(|_| cfg!(debug_assertions))?;
        let f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path);
        f.ok().map(Mutex::new)
    });
    if let Some(Ok(mut f)) = file.as_ref().map(Mutex::lock) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let thread = std::thread::current().name().unwrap_or("?").to_owned();
        let _ = writeln!(f, "{:.3} {thread} {what}", t.as_secs_f64());
    }
}

/// Sets its flag when dropped, also while a panic unwinds.
struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// What a terminal event is to `update`, if anything. The terminal reports every move of the
/// pointer (crossterm turns on any-motion tracking): a move, or another button's drag or release,
/// changes nothing, so it is dropped here and costs no frame. The left button's select text.
fn input_of(ev: Term) -> Option<Input> {
    use crossterm::event::{MouseButton, MouseEventKind as M};
    match ev {
        Term::Resize(..) => Some(Input::Resize),
        Term::Key(k) if k.kind != KeyEventKind::Release => Some(Input::Key(k)),
        Term::Paste(s) => Some(Input::Paste(s)),
        Term::Mouse(m)
            if !matches!(m.kind, M::Moved | M::Drag(_) | M::Up(_))
                || matches!(
                    m.kind,
                    M::Drag(MouseButton::Left) | M::Up(MouseButton::Left)
                ) =>
        {
            Some(Input::Mouse(m))
        }
        _ => None,
    }
}

/// The screen as plain text, replaced atomically.
fn dump_screen(buf: &ratatui::buffer::Buffer, path: &std::path::Path) {
    let a = buf.area;
    let mut text = String::new();
    for y in a.y..a.y + a.height {
        for x in a.x..a.x + a.width {
            text.push_str(buf[(x, y)].symbol());
        }
        text.push('\n');
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// Free acts on what Clio created (S-69): the notes of what was done now, for the caller; each
/// run runs on a thread of its own, so nothing waits for it, and what came of it goes to the chat
/// it was asked in (`Bg::Acted`, for conversation `id`), if that is still the open one.
// shortcut: a run that ends before its chat's `ChatOpened` is handled is a note there that starts
// no turn (`App::elsewhere`; the model still hears it); fine while runs take seconds, upgrade if a
// run can end at once.
fn manage_news(
    (session, id): (&Arc<dyn Session>, &str),
    slot: &Arc<Mutex<Slot>>,
    tx: &Sender<Input>,
) -> Vec<String> {
    let (notes, runs) = session.manage_news();
    for r in runs {
        let (s, slot, out, id) = (session.clone(), slot.clone(), tx.clone(), id.to_owned());
        let spawned = std::thread::Builder::new()
            .name("clio-manage-run".into())
            .spawn(move || {
                let note = s.manage_run(&r);
                let open = slot
                    .lock()
                    .ok()
                    .and_then(|g| g.session.clone())
                    .is_some_and(|c| Arc::ptr_eq(&c, &s));
                if open {
                    let _ = out.send(Input::Bg(Bg::Acted(id, vec![note])));
                }
            });
        if let Err(e) = spawned {
            let _ = tx.send(Input::Bg(Bg::Done(Err(format!(
                "could not start a thread: {e}"
            )))));
        }
    }
    notes
}

/// The chat's secret box a sign-in asks in (`mcp_login::ASK_ID`), shown only in conversation
/// `session` (the one it was started from): its answer goes back to the sign-in's worker through
/// `logins`, and nowhere else.
fn login_box(
    session: &str,
    logins: &super::mcp_login::Replies,
    tx: &Sender<Input>,
) -> impl Fn(&str, super::mcp_login::Asked) -> Option<super::mcp_login::Answer> + Send + use<> {
    let (session, logins, tx) = (session.to_owned(), logins.clone(), tx.clone());
    move |id, (what, dest, why)| {
        let (r, waits) = std::sync::mpsc::channel();
        logins.lock().ok()?.insert(id.to_owned(), r);
        let ask = (what.to_owned(), dest.to_owned(), why.to_owned());
        let _ = tx.send(Input::Bg(Bg::ChatSecrets(
            session.clone(),
            vec![(id.to_owned(), ask)],
            false,
        )));
        Some(waits)
    }
}

/// Clio opens by herself the sign-ins `session` waits on now (`Session::sign_ins_due`), one after
/// another on a thread of their own (each waits minutes for the browser), as `/mcp login <name>`
/// does; what came of each goes to the chat (`signed`), a turn only while `session` is the one
/// open.
fn open_sign_ins(
    d: &Dirs,
    (session, id): (&Arc<dyn Session>, &str),
    slot: &Arc<Mutex<Slot>>,
    logins: &super::mcp_login::Replies,
    tx: &Sender<Input>,
) {
    let (s, slot) = (session.clone(), slot.clone());
    open_sign_ins_with(
        d,
        (session, id),
        (logins, tx),
        move || is_open(&slot, &s),
        Arc::new(|d: &Dirs, name: &str, note: &dyn Fn(String), ask: &Ask| {
            super::mcp_login::open(d, name, note, ask)
        }),
    );
}

/// A chat's sign-in box (`login_box`).
pub(crate) type Ask = dyn Fn(&str, super::mcp_login::Asked) -> Option<super::mcp_login::Answer>;

/// What opens one sign-in (`mcp_login::open`; a test's own).
pub(crate) type Opener =
    Arc<dyn Fn(&Dirs, &str, &dyn Fn(String), &Ask) -> Option<Result<String, String>> + Send + Sync>;

/// `open_sign_ins`, each sign-in opened by `open`; `open_now`: the session is still the chat's.
pub(crate) fn open_sign_ins_with(
    d: &Dirs,
    (session, id): (&Arc<dyn Session>, &str),
    (logins, tx): (&super::mcp_login::Replies, &Sender<Input>),
    open_now: impl Fn() -> bool + Send + 'static,
    open: Opener,
) {
    let due = session.sign_ins_due();
    // A conversation marked suspect starts nothing (S-70).
    if due.is_empty() || session.suspect() {
        return;
    }
    let (d, s, out, id) = (d.clone(), session.clone(), tx.clone(), id.to_owned());
    let ask = login_box(&id, logins, tx);
    let spawned = std::thread::Builder::new()
        .name("clio-sign-in".into())
        .spawn(move || {
            let note = |n: String| {
                let _ = out.send(Input::Bg(Bg::Granted(Ok(n))));
            };
            for name in due {
                let Some(done) = open(&d, &name, &note, &ask) else {
                    continue;
                };
                let open = open_now();
                let on = super::mcp_login::is_on(&d, &name);
                let _ = out.send(Input::Bg(signed(
                    open.then_some((s.as_ref(), id.as_str())),
                    &name,
                    (true, on),
                    done,
                )));
            }
        });
    if let Err(e) = spawned {
        let _ = tx.send(Input::Bg(Bg::Done(Err(format!(
            "could not start a thread: {e}"
        )))));
    }
}

/// `s` is the session open in the chat.
fn is_open(slot: &Arc<Mutex<Slot>>, s: &Arc<dyn Session>) -> bool {
    slot.lock()
        .ok()
        .and_then(|g| g.session.clone())
        .is_some_and(|c| Arc::ptr_eq(&c, s))
}

/// What came of a sign-in of remote server `name` (`clio`: Clio opened it; `on`: it is on now)
/// for the chat: the person's note, at once, and when the conversation `s` (with its id) waited
/// on it (or Clio opened it) a turn Clio starts by herself, the model told in fixed words
/// (`Session::signed_in`).
pub(crate) fn signed(
    s: Option<(&dyn Session, &str)>,
    name: &str,
    (clio, on): (bool, bool),
    done: Result<String, String>,
) -> Bg {
    let note = match done {
        Ok(t) => t,
        Err(e) if clio => super::mcp_login::unfinished_note(name, &e),
        Err(e) => return Bg::Granted(Err(e)),
    };
    match s {
        Some((s, id)) if s.signed_in(name, on, clio) => Bg::Acted(id.to_owned(), vec![note]),
        _ => Bg::Granted(Ok(note)),
    }
}

/// What the person did on the page for conversation `run`, which `s` holds here: a sign-in that
/// ended is told as one Clio opened in this chat (`signed`), an answer to an item as one given in
/// its box (S-94). None for a conversation a mark holds.
pub(crate) fn signed_on_page(d: &Dirs, s: &dyn Session, run: &str, tx: &Sender<Input>) {
    use super::web::chat;
    let done = chat::signed_here(d, run);
    let answers = chat::answers_of(d, &done, run).into_iter();
    for (note, yes) in answers
        .filter(|_| !chat::marked(d, run))
        .filter_map(|id| s.answered(id))
    {
        let _ = tx.send(Input::Bg(Bg::ChatAnswered(Ok(note), yes)));
    }
    for name in done.iter().filter_map(|q| q.sign_in.clone()) {
        let on = super::mcp_login::is_on(d, &name);
        let done = if on {
            Ok(crate::tr!(
                "iniciaste sesión en «{}» desde la página: ya está activo",
                "you signed in to «{}» on the page: it is on",
                name
            ))
        } else {
            Err("on the page".to_owned())
        };
        if !chat::marked(d, run) {
            let _ = tx.send(Input::Bg(signed(Some((s, run)), &name, (true, on), done)));
        }
    }
}

/// The open Pi session, if any, and which `ChatOpen` is the current one: an open that finishes
/// after the person left (or after a newer one started) shuts its own session down.
#[derive(Default)]
struct Slot {
    latest: u64,
    session: Option<Arc<dyn Session>>,
    /// `session`'s id (`Opened::id`): what the chat's results for it carry.
    id: String,
}

struct Ctx {
    sources: Arc<Vec<Box<dyn SessionSource>>>,
    chat: Arc<Mutex<Slot>>,
    chat_cancel: Mutex<Cancel>,
    /// The review running (`/review stop`, or the session it reviews goes away).
    review_cancel: Mutex<Cancel>,
    dirs: Arc<Dirs>,
    tx: Sender<Input>,
    cancel: Mutex<Arc<AtomicBool>>,
    /// The debug switch the agent reads at every call; `Ctrl-D` flips it.
    debug: DebugCtl,
    /// Sessions being closed on their own thread (each may first save its summary): waited for
    /// when the person leaves, so leaving right after closing a chat does not cut it short.
    closing: Closing,
    /// An answer to a set-aside action ran here (see the end of `run`).
    answered: AtomicBool,
    /// Answers that only write (a block, a skill, a service, a secret) still at work: quitting
    /// waits for them, so none is left claimed and half done.
    quick: Arc<AtomicUsize>,
    /// The sign-ins (`/mcp login`) waiting for the person's answer in a secret box, by its id.
    logins: super::mcp_login::Replies,
    /// A turn the page sees that the model refused (`local::stuck`): its channel, the turn, the
    /// words and why. The message sent again in the renewed session goes on in it, so the page
    /// shows it once and no error; `Cmd::PageTurnEnd` ends it when it is not sent again.
    refused: Arc<Mutex<Option<Refused>>>,
}

type Refused = (String, super::web::chat::Taken, String, String);

/// One quick answer at work, counted in `Ctx::quick` until dropped (a panic too).
struct Quick(Arc<AtomicUsize>);

impl Quick {
    fn start(n: &Arc<AtomicUsize>) -> Self {
        n.fetch_add(1, Ordering::SeqCst);
        Self(n.clone())
    }
}

impl Drop for Quick {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The threads closing a session (its summary is handed to `hand_summary`).
type Closing = Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>;

/// The summary of a conversation just closed, saved by a `clio close-session` with no terminal
/// (`child::command`: a session of its own): the person never waits for it.
pub(crate) fn hand_summary(reference: &str) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    // The page's server, or a turn's own service, may stop before it is saved.
    let scoped = super::outside::out_of_service(&exe);
    let apart = scoped.is_some();
    let child = scoped
        .unwrap_or_else(|| clio_core::child::command(exe))
        .args(["close-session", reference])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    // Reaped while this `clio` goes on (after `/new`); once it is gone, by init.
    if let Ok(mut c) = child {
        clio_core::child::wait_apart(&mut c);
        // A turn's service ends with it, and takes what is still in it.
        if apart {
            let _ = super::outside::out_of_ours(&mut c);
        }
        std::thread::spawn(move || {
            let _ = c.wait();
        });
    }
}

/// The box of a waiting item, for `/pending`.
fn pick(p: &clio_toolhost::pending::Pending, suspect: bool) -> commands::Pick {
    let what = format!(
        "{} {}",
        super::pending::label(p),
        super::pending::what_shown(p)
    );
    let mut k = commands::Pick::new(&p.id, &what);
    k.block = ask::BlockAsk::new(p, suspect);
    k.secret = clio_toolhost::pending::secret_of(p)
        .map(|(n, d, w)| (n.to_owned(), d.to_owned(), w.to_owned()));
    k.suspect = suspect;
    k
}

/// The permission window as it is now, for the status line and what the box says a yes does.
fn send_grant(d: &Dirs, session: &str, s: &dyn Session, tx: &Sender<Input>) {
    let bypass = super::pending::bypass_now(d);
    let _ = tx.send(Input::Bg(Bg::Grant {
        session: session.to_owned(),
        ends: super::pending::window_now(d).map(|w| w.ends_ms),
        hours: super::pending::grant_hours(d),
        suspect: s.suspect(),
        spent: s.marks().0.spent(),
        judge: super::pending::judge_on(d),
        bypass: bypass.is_some(),
        bypass_default: bypass.is_some_and(|w| w.by == [clio_toolhost::grant::BY_DEFAULT]),
    }));
}

/// The check's part for the first day and the install (`Session::first_day`, first), the
/// person's word (`Session::on_word`), bypass and the window:
/// each item of `s` they may answer and never tried (`pending::answers_later`) is approved by
/// them through the person's path, once. What came of them is Clio's to tell: the notes of ONE
/// `Bg::Acted` (one turn she starts by herself once the chat is idle) for all of this check's
/// outcomes, a failure too; `None` when nothing was tried.
pub(crate) fn grant_waiting(d: &Dirs, s: &dyn Session) -> Option<Vec<String>> {
    let suspect = s.suspect();
    let mut acted: Option<Vec<String>> = None;
    for p in s.waiting() {
        // On the first day's or the install's closed list, every condition met (S-87).
        if let Some(r) = s.first_day(&p.id) {
            acted.get_or_insert_with(Vec::new).push(match r {
                Ok(n) => n,
                Err(e) => asks_now(&e),
            });
            continue;
        }
        // A server of the verified list the person named in this turn: their yes (S-70).
        if let Some(r) = s.on_word(&p.id) {
            acted.get_or_insert_with(Vec::new).push(match r {
                Ok(n) => n,
                Err(e) => asks_now(&e),
            });
            continue;
        }
        if super::pending::answers_later(d, &p, suspect).is_none() {
            continue;
        }
        let note = match s.grant(&p.id) {
            Ok(n) => n,
            // An MCP call approved that could not run is closed: no box comes for it.
            Err(e) if closed_not_run(d, &p.id) => crate::tr!(
                "no se pudo hacer sola: {e}; {}",
                "could not be done by itself: {e}; {}",
                words::pick(
                    "está cerrado, y la misma llamada pedida otra vez es un ítem nuevo",
                    clio_toolhost::pending::NOT_RUN_CLOSED
                )
            ),
            // Tried and failed: it asks the person from now on (`pending::tried`).
            Err(e) if super::pending::tried(d, &p) => asks_now(&e),
            // Never tried (turned off meanwhile): no outcome to tell.
            Err(_) => continue,
        };
        acted.get_or_insert_with(Vec::new).push(note);
    }
    acted
}

/// What the chat says of an act Clio tried by herself and could not do: it asks the person now.
fn asks_now(e: &str) -> String {
    crate::tr!(
        "no se pudo hacer sola: {e}; ahora te lo pregunta",
        "could not be done by itself: {e}; it asks you now"
    )
}

/// Held while the chat checks what waits (`Cmd::CheckApprovals`) or answers the person's own
/// `/mcp add` of a catalog entry.
static ONE_CHECK: Mutex<()> = Mutex::new(());

/// Item `id` is an MCP call closed as not run (`pending::not_run`), as the store has it now.
fn closed_not_run(d: &Dirs, id: &str) -> bool {
    clio_toolhost::pending::list(&super::pending::state(d))
        .iter()
        .any(|q| q.id == id && clio_toolhost::pending::not_run(q))
}

/// Under bypass Clio asks nothing at the end of a turn (plan 2026-12-20, fases 2 y 3b): a secret
/// opens no box; one note lists the secrets that wait in `session` and why bypass leaves them to
/// the person (`Bg::BypassNote`). The rest goes in the chat's card, which asks nothing either.
/// The check tried what bypass answers (`grant_waiting`), so every item here is the person's.
/// `false`: bypass is off.
pub(crate) fn note_under_bypass(
    d: &Dirs,
    session: &str,
    waiting: &[clio_toolhost::pending::Pending],
    suspect: bool,
    tx: &Sender<Input>,
) -> bool {
    if super::pending::bypass_now(d).is_none() {
        return false;
    }
    let rows: Vec<_> = waiting
        .iter()
        .filter(|p| clio_toolhost::pending::secret_of(p).is_some())
        .map(|p| {
            let why = super::pending::bypass_keeps(d, p, suspect)
                .unwrap_or(super::pending::NOT_DONE_KEPT);
            let what = pick(&super::round::with_origin(d, p.clone()), suspect).what;
            (p.id.clone(), what, why.to_owned())
        })
        .collect();
    if !rows.is_empty() {
        let _ = tx.send(Input::Bg(Bg::BypassNote(session.into(), rows)));
    }
    true
}

/// Clio asks about everything that waits in conversation `session`: the secrets each in their
/// own box, the rest in ONE card in the chat (a block change, a skill, a service, an MCP server
/// or a call shown whole). `suspect`: the chat's mark; an item a flagged round set aside is asked as
/// `suspect` too.
pub(crate) fn offer(
    d: &Dirs,
    session: &str,
    waiting: &[clio_toolhost::pending::Pending],
    suspect: bool,
    tx: &Sender<Input>,
) {
    let (secrets, aside): (Vec<_>, Vec<_>) = waiting
        .iter()
        .partition(|p| clio_toolhost::pending::secret_of(p).is_some());
    let secrets: Vec<_> = secrets
        .into_iter()
        .filter_map(|p| {
            let (n, d, w) = clio_toolhost::pending::secret_of(p)?;
            Some((p.id.clone(), (n.into(), d.into(), w.into())))
        })
        .collect();
    if !secrets.is_empty() {
        let _ = tx.send(Input::Bg(Bg::ChatSecrets(session.into(), secrets, suspect)));
    }
    // Why bypass would leave each to the person, from the facts it decides on: the box says it.
    let keeps: Vec<_> = aside
        .iter()
        .filter_map(|p| {
            let why = super::pending::bypass_keeps(d, p, suspect)?;
            Some((p.id.clone(), why.to_owned()))
        })
        .collect();
    if !keeps.is_empty() {
        let _ = tx.send(Input::Bg(Bg::BypassKeeps(session.into(), keeps)));
    }
    let asks: Vec<_> = aside
        .into_iter()
        .map(|p| {
            let shown = super::round::with_origin(d, p.clone());
            let k = pick(&shown, suspect || super::pending::suspect_run(d, &p.run));
            (k.id, k.what, k.block)
        })
        .collect();
    if !asks.is_empty() {
        let _ = tx.send(Input::Bg(Bg::ChatAsks(session.into(), asks)));
    }
}

/// The session listed under `file` in Pi's sessions folder (and that folder).
fn session_by_file(
    d: &Dirs,
    file: &str,
) -> Result<(PathBuf, clio_brain::pi::sessions::SessionInfo), String> {
    let dir = crate::cli::pi::paths(d).sessions_dir();
    let s = clio_brain::pi::sessions::list_sessions(&dir)
        .sessions
        .into_iter()
        .find(|s| s.path.display().to_string() == file)
        .ok_or(words::pick(
            "esa sesión ya no existe",
            "that session is gone",
        ))?;
    Ok((dir, s))
}

/// Waits for every session being closed: a session is never opened again (two Pi on one file and
/// one working copy) while its last turn still runs.
fn wait_closing(closing: &Closing) {
    let pending: Vec<_> = closing
        .lock()
        .map(|mut v| v.drain(..).collect())
        .unwrap_or_default();
    for h in pending {
        let _ = h.join();
    }
}

/// Sends what the agent does to the screen.
struct Forward(Sender<Input>);

impl Observer for Forward {
    fn event(&mut self, e: &Event) {
        let _ = self.0.send(Input::Bg(Bg::Agent(e.clone())));
    }
}

fn expand(dir: &str, home: &std::path::Path) -> PathBuf {
    let d = dir.trim();
    match d.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if d == "~" => home.to_path_buf(),
        None => PathBuf::from(d),
    }
}

/// Whether a connector's key is there, without pulling its value.
fn has_key(dirs: &Dirs, c: &clio_brain::connector::Connector) -> bool {
    std::env::var_os(c.key_env).is_some_and(|v| !v.is_empty())
        || super::vault::has_model_key(dirs, c)
}

fn header(dirs: &Dirs) -> Header {
    let mut context_cap_ratio = crate::cli::home::CONTEXT_CAP_RATIO;
    let mut review = crate::cli::home::ReviewCfg::default();
    let mut day_caps = (0, 0);
    let (provider, model, thinking, config_error, limits) = match Config::load(dirs) {
        Ok(c) => {
            let l = RunLimits::of(&c);
            context_cap_ratio = c.session.context_cap_ratio;
            review = c.review.clone();
            day_caps = (c.limits.day_cost_micro_usd, c.limits.day_steps);
            (c.model.provider, c.model.model, c.model.thinking, None, l)
        }
        Err(e) => (
            String::new(),
            String::new(),
            String::new(),
            Some(e),
            RunLimits::default(),
        ),
    };
    let (window, window_known) = usage::window_for(dirs, &provider, &model);
    let active = clio_brain::connector::by_provider(&provider);
    let key = if active.is_some_and(|c| has_key(dirs, c)) {
        KeyState::Present
    } else {
        KeyState::Missing
    };
    let vault = if dirs
        .runtime
        .as_ref()
        .is_some_and(|r| r.join("vault-person.sock").exists())
    {
        words::pick("activo", "active")
    } else if dirs.data.join("vault.bin").exists() {
        words::pick(
            "creado, detenido (clio vault start)",
            "created, stopped (clio vault start)",
        )
    } else {
        words::pick("no creado (opcional)", "not created (optional)")
    };
    Header {
        model,
        thinking,
        key,
        connector: active.map_or(String::new(), |c| c.name.to_owned()),
        vault: vault.into(),
        config_error,
        limits,
        window,
        window_known,
        context_cap_ratio,
        review,
        day: clio_brain::control::today(&dirs.day_file(), crate::cli::now_ms()),
        day_caps,
    }
}

/// `/usage`: the day's count against its caps, and what the register holds, read now.
fn day_usage(dirs: &Dirs) -> String {
    let caps = Config::load(dirs).map_or((0, 0), |c| {
        (c.limits.day_cost_micro_usd, c.limits.day_steps)
    });
    let day = meter::day_line(
        clio_brain::control::today(&dirs.day_file(), crate::cli::now_ms()),
        caps,
    );
    let spent = usage::spend_lines(&usage::spent(dirs, crate::cli::now_ms(), None), None);
    if spent.is_empty() {
        return day;
    }
    format!("{day}\n\n{}", spent.join("\n"))
}

/// The picker's footer when a list is the catalog's: Pi was never asked for it.
fn no_pi_list() -> &'static str {
    words::pick(
        "abre una sesión una vez para ver todos los modelos",
        "open a session once to see every model",
    )
}

/// What `/model`, `/connector` and `/effort` pick from, and a footer for the picker. With a
/// session open, Pi says which models and levels it has; before the first message, the models
/// Pi offered last time (the catalog's before any) and every level.
fn choices(
    d: &Dirs,
    session: Option<&dyn Session>,
    run: commands::Run,
) -> Result<(Vec<commands::Choice>, Option<String>), String> {
    use clio_brain::connector::{self, CONNECTORS};
    use commands::{Choice, Run};
    let cfg = Config::load(d)?;
    let active = connector::by_provider(&cfg.model.provider).ok_or("no connector")?;
    let choice = |value: &str, label: String, current: bool| Choice {
        value: value.to_owned(),
        label,
        blocked: None,
        current,
    };
    let mut note = None;
    let items = match run {
        Run::Model => {
            let usable = |c: &clio_brain::connector::Connector| {
                has_key(d, c) && !super::home::lacks_bridge(d, c)
            };
            let (v, n) = model_choices(d, session, active, &cfg.model.model, &usable)?;
            note = n;
            v
        }
        Run::Effort => levels(session)?
            .iter()
            .map(|l| choice(l, l.clone(), *l == cfg.model.thinking))
            .collect(),
        Run::Connector => CONNECTORS
            .iter()
            .map(|c| {
                let model = cfg
                    .model
                    .last
                    .get(c.provider)
                    .map_or(c.default_model, String::as_str);
                let mut ch = choice(
                    c.name,
                    format!("{} · {model}", c.name),
                    c.provider == active.provider,
                );
                ch.blocked = if !has_key(d, c) {
                    Some(crate::tr!(
                        "sin llave: clio connect {}",
                        "no key: clio connect {}",
                        c.name
                    ))
                } else if super::home::lacks_bridge(d, c) {
                    Some(
                        words::pick(
                            "falta el puente de Claude: clio pi install",
                            "the Claude bridge is missing: clio pi install",
                        )
                        .into(),
                    )
                } else {
                    None
                };
                ch
            })
            .collect(),
        Run::Rewind => {
            let s = session.ok_or(words::pick(
                "no hay ninguna sesión abierta",
                "no session is open",
            ))?;
            let entries = s.command("get_entries", serde_json::json!({}))?;
            let mut msgs = chat::branch_messages(&entries);
            if msgs.is_empty() {
                return Err(words::pick(
                    "aún no has enviado nada a lo que volver",
                    "you have sent nothing to go back to",
                )
                .into());
            }
            msgs.reverse();
            msgs.truncate(REWIND_CHOICES);
            // Pi's session id is the run's: its journal says what changed in files after each.
            let state = s.command("get_state", serde_json::json!({}))?;
            let times: Vec<i64> = msgs.iter().map(|(_, _, at)| *at).collect();
            let files = apply::files_since(d, state["sessionId"].as_str().unwrap_or(""), &times);
            note = Some(
                words::pick(
                    "Enter: volver a antes de él, con su texto en el compositor",
                    "Enter: back to before it, its text in the composer",
                )
                .into(),
            );
            // The value: the entry, the files changed since and when it was sent (`commands::
            // rewind_row` draws the last two; `rewind_step` reads the first two).
            msgs.into_iter()
                .zip(files)
                .map(|((id, typed, at), n)| {
                    choice(
                        &format!("{id} {n} {at}"),
                        typed.lines().next().unwrap_or("").to_owned(),
                        false,
                    )
                })
                .collect()
        }
        _ => Vec::new(),
    };
    Ok((items, note))
}

/// The most of the person's messages `/rewind` lists, newest first.
const REWIND_CHOICES: usize = 50;

/// `/rewind`: Pi goes back to before the person's message `entry`, in the same session (the
/// guard's `clio-rewind`), checked in its entries afterwards.
fn go_back(s: &dyn Session, entry: &str) -> Result<(), String> {
    s.command(
        "prompt",
        serde_json::json!({ "message": format!("/clio-rewind {entry}") }),
    )?;
    let after = s.command("get_entries", serde_json::json!({}))?;
    let leaf = after["leafId"].as_str();
    let moved = after["entries"]
        .as_array()
        .and_then(|a| a.iter().rev().find(|e| e["id"].as_str() == leaf))
        .is_some_and(|e| e["customType"] == "clio-guard.rewind" && e["data"]["to"] == entry);
    if !moved {
        return Err(words::pick("Pi no volvió atrás", "Pi did not go back").into());
    }
    Ok(())
}

/// `/model`'s choices: this session's connector first (the configured one before the first
/// message), then every other connector that is `usable` (its key in the vault), under its name:
/// choosing one of those is `/connector` and that model, for the next session. The footer says
/// when a list is the catalog's.
fn model_choices(
    d: &Dirs,
    session: Option<&dyn Session>,
    active: &'static clio_brain::connector::Connector,
    configured: &str,
    usable: &dyn Fn(&clio_brain::connector::Connector) -> bool,
) -> Result<(Vec<commands::Choice>, Option<String>), String> {
    let choice = |value: String, label: String, current: bool| commands::Choice {
        value,
        label,
        blocked: None,
        current,
    };
    let (here, current) = match session {
        Some(s) => session_model(s)?,
        None => (active, configured.to_owned()),
    };
    let (list, mut catalog) = models(d, session, here)?;
    let mut v: Vec<commands::Choice> = list
        .iter()
        .map(|m| choice(m.clone(), m.clone(), *m == current))
        .collect();
    for c in clio_brain::connector::CONNECTORS
        .iter()
        .filter(|c| c.provider != here.provider && usable(c))
    {
        let (list, from_catalog) = models(d, None, c)?;
        catalog |= from_catalog;
        v.extend(list.iter().map(|m| {
            choice(
                format!("{} {m}", c.name),
                format!("{} · {m}", c.name),
                false,
            )
        }));
    }
    Ok((v, catalog.then(|| no_pi_list().to_owned())))
}

/// The connector and the model of the session open now, as Pi says them.
fn session_model(
    s: &dyn Session,
) -> Result<(&'static clio_brain::connector::Connector, String), String> {
    let st = s.command("get_state", serde_json::json!({}))?;
    let provider = st["model"]["provider"].as_str().unwrap_or_default();
    let c = clio_brain::connector::CONNECTORS
        .iter()
        .find(|c| c.pi_provider == provider)
        .ok_or(words::pick(
            "la sesión no tiene un conector de Clio",
            "the session has no Clio connector",
        ))?;
    Ok((c, st["model"]["id"].as_str().unwrap_or_default().to_owned()))
}

/// The models of connector `c`, and whether the list is the catalog's: Pi's own list when a
/// session of it is open (kept for later), else the one Pi gave the last time a session of it
/// started, else the catalog's. The configured model is on it even when the list lacks it.
pub(crate) fn models(
    d: &Dirs,
    session: Option<&dyn Session>,
    c: &clio_brain::connector::Connector,
) -> Result<(Vec<String>, bool), String> {
    let (mut v, catalog) = match session {
        Some(s) => {
            let v = usage::pi_models_of(
                &s.command("get_available_models", serde_json::json!({}))?,
                c.pi_provider,
            );
            usage::save_pi_models(d, c.provider, &v);
            (v, false)
        }
        None => usage::pi_models(d, c.provider).map_or_else(
            || (usage::catalog_models(d, c.provider), true),
            |v| (v, false),
        ),
    };
    if session.is_none()
        && let Ok(cfg) = Config::load(d)
        && cfg.model.provider == c.provider
        && !v.contains(&cfg.model.model)
    {
        v.insert(0, cfg.model.model);
    }
    Ok((v, catalog))
}

/// The thinking levels: those the session's model has, or all of Pi's before it starts.
fn levels(session: Option<&dyn Session>) -> Result<Vec<String>, String> {
    let all = || {
        clio_brain::pi::launch::THINKING
            .iter()
            .map(|l| (*l).to_owned())
            .collect()
    };
    let Some(s) = session else {
        return Ok(all());
    };
    let v = s.command("get_available_thinking_levels", serde_json::json!({}))?;
    Ok(v["levels"].as_array().map_or_else(all, |a| {
        a.iter()
            .filter_map(|l| l.as_str())
            .filter(|l| clio_brain::pi::launch::THINKING.contains(l))
            .map(str::to_owned)
            .collect()
    }))
}

/// `/model <name>`: one of the connector's models, for the session open now (Pi switches it)
/// and as the default from now on.
fn set_model(d: &Dirs, session: Option<&dyn Session>, name: &str) -> Result<String, String> {
    // `<connector> <model>`: another connector's model is `/connector` and that model.
    if let Some((c, model)) = other_connector(name) {
        let (known, _) = models(d, None, c)?;
        let model = model.trim();
        if !known.iter().any(|m| m == model) {
            return Err(crate::tr!(
                "{} no tiene el modelo «{}»; tiene: {}",
                "{} has no model \"{}\"; it has: {}",
                c.name,
                sanitize::line(model),
                known.join(", ")
            ));
        }
        return switch_connector(d, c.name, Some(model));
    }
    let c = match session {
        Some(s) => session_model(s)?.0,
        None => {
            let cfg = Config::load(d)?;
            clio_brain::connector::by_provider(&cfg.model.provider).ok_or("no connector")?
        }
    };
    let (known, _) = models(d, session, c)?;
    // Only a name on the list: before the first message the catalog's (and the one configured),
    // with a session open Pi's. Anything else would be saved and break the next session.
    if !known.iter().any(|m| m == name) {
        return Err(crate::tr!(
            "{} no tiene el modelo «{}»; tiene: {}",
            "{} has no model \"{}\"; it has: {}",
            c.name,
            sanitize::line(name),
            known.join(", ")
        ));
    }
    if let Some(s) = session {
        s.command(
            "set_model",
            serde_json::json!({ "provider": c.pi_provider, "modelId": name }),
        )?;
    }
    super::connect::edit_model(d, |m| super::connect::set_model(m, c.provider, name))?;
    Ok(crate::tr!("modelo: {name}", "model: {name}"))
}

/// `/connector <name>`: saved for the next session (the one open keeps its connector: its
/// pending questions and its copy belong to it). Back to the model last chosen for it.
fn set_connector(d: &Dirs, name: &str) -> Result<String, String> {
    switch_connector(d, name, None)
}

/// `/model <connector> <model>`: that connector and its model (`set_model` switches to it).
fn other_connector(name: &str) -> Option<(&'static clio_brain::connector::Connector, &str)> {
    let (cn, model) = name.trim().split_once(' ')?;
    Some((clio_brain::connector::by_name(cn)?, model))
}

/// `set_connector`, with `model` instead of the one last chosen for it.
fn switch_connector(d: &Dirs, name: &str, model: Option<&str>) -> Result<String, String> {
    let c = clio_brain::connector::by_name(name.trim()).ok_or_else(|| {
        crate::tr!(
            "no existe el conector «{}»: opencode, claude o anthropic-api",
            "no such connector \"{}\": opencode, claude or anthropic-api",
            sanitize::line(name)
        )
    })?;
    connector_ready(d, c)?;
    let cfg = Config::load_with_provider(d, c.provider)?;
    let model = model.map(str::to_owned).unwrap_or_else(|| {
        cfg.model
            .last
            .get(c.provider)
            .cloned()
            .unwrap_or_else(|| c.default_model.to_owned())
    });
    super::connect::edit_model(d, |m| super::connect::set_model(m, c.provider, &model))?;
    Ok(crate::tr!(
        "conector: {} · {model}.",
        "connector: {} · {model}.",
        c.name
    ))
}

/// Whether connector `c` can be switched to: its key is there and, for Claude, its bridge. What
/// `/connector` and the page's settings check before saving it.
pub(crate) fn connector_ready(
    d: &Dirs,
    c: &clio_brain::connector::Connector,
) -> Result<(), String> {
    if !has_key(d, c) {
        return Err(crate::tr!(
            "{} no tiene llave: corre clio connect {} en una terminal",
            "{} has no key: run clio connect {} in a terminal",
            c.name,
            c.name
        ));
    }
    if super::home::lacks_bridge(d, c) {
        return Err(words::pick(
            "falta el puente de Claude (pi-claude-agent-sdk): clio pi install",
            "the Claude bridge (pi-claude-agent-sdk) is missing: clio pi install",
        )
        .into());
    }
    Ok(())
}

/// `/effort <level>`: for the session open now (if its model has that level) and as the
/// default from now on.
fn set_effort(d: &Dirs, session: Option<&dyn Session>, level: &str) -> Result<String, String> {
    if !clio_brain::pi::launch::THINKING.contains(&level) {
        return Err(crate::tr!(
            "«{}» no es un nivel de Pi",
            "\"{}\" is not a Pi level",
            sanitize::line(level)
        ));
    }
    if let Some(s) = session {
        let have = levels(Some(s))?;
        if !have.iter().any(|l| l == level) {
            return Err(crate::tr!(
                "este modelo no tiene el esfuerzo {level}; tiene: {}",
                "this model has no effort {level}; it has: {}",
                have.join(", ")
            ));
        }
        s.command("set_thinking_level", serde_json::json!({ "level": level }))?;
    }
    super::connect::edit_model(d, |m| {
        m.insert("thinking".into(), level.into());
    })?;
    Ok(crate::tr!("esfuerzo: {level}", "effort: {level}"))
}

/// `/compact N` (N in percent): `session.context_cap_ratio` in `config.json`, every other field
/// kept but the old cap in tokens.
fn set_cap(d: &Dirs, percent: u64) -> Result<u64, String> {
    super::connect::edit_section(d, "session", true, |m| {
        m.remove("context_cap_tokens");
        m.insert("context_cap_ratio".into(), (percent as f64 / 100.0).into());
    })?;
    Ok(percent)
}

/// `/actions`: one row per action, the local time, the tool and the outcome in columns, and
/// what it did under the code color (see `Modal::hang`).
fn actions_box(log: &[serde_json::Value], offset: i64) -> commands::Modal {
    let rows: Vec<[String; 4]> = log
        .iter()
        .map(|v| super::pending::action_cells(v, offset))
        .collect();
    if rows.is_empty() {
        return commands::Modal::text(
            words::pick("Acciones", "Actions"),
            vec![
                words::pick(
                    "esta sesión no corrió ninguna acción en la máquina",
                    "this session ran no action on the machine",
                )
                .into(),
            ],
        );
    }
    let w = |i: usize| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0);
    let (tool_w, out_w) = (w(1), w(2));
    let lines = rows
        .iter()
        .map(|[at, tool, out, what]| format!("{at}  {tool:<tool_w$}  {out:<out_w$}  {what}"))
        .collect();
    let mut m = commands::Modal::text(words::pick("Acciones", "Actions"), lines);
    m.hang = 8 + 2 + tool_w + 2 + out_w + 2;
    m
}

fn check(dirs: &Dirs, dir: &str) -> Result<Preview, String> {
    if dir.trim().is_empty() {
        return Err(
            words::pick("escribe la carpeta del proyecto", "type the project folder").into(),
        );
    }
    let cfg = Config::load(dirs)?;
    let ws = work::validate(&expand(dir, &dirs.home), dirs)?;
    let scan = work::scan(&ws, cfg.workspace.max_files, cfg.workspace.max_bytes)?;
    Ok(Preview::new(ws.display().to_string(), scan))
}

impl Drop for Ctx {
    fn drop(&mut self) {
        self.stop_chat_now();
    }
}

/// Closes session `s` on a thread of its own, counted in `closing`: its summary, when due, goes
/// to a `clio close-session` once it is down.
fn close_later(closing: &Closing, s: Arc<dyn Session>) {
    let h = std::thread::spawn(move || {
        let hand = s.wants_summary().then(|| s.reference()).flatten();
        s.shutdown();
        if let Some(r) = hand {
            hand_summary(&r);
        }
    });
    if let Ok(mut v) = closing.lock() {
        v.retain(|h| !h.is_finished());
        v.push(h);
    }
}

/// The page of session `file` before line `before` (`None`: its last), and, when it is the
/// file's first, the session a renewed conversation went on from.
fn history_page(d: &Dirs, file: String, before: Option<usize>) -> app::Page {
    let mut page = read_history(Path::new(&file), before, HISTORY_TURNS);
    if let Ok(h) = &mut page {
        super::chat::local::drop_given_back(&mut h.entries);
    }
    // The file's last page (`usize::MAX`: a renewed conversation's earlier session, whole).
    if let Ok(h) = &mut page
        && before.is_none_or(|b| b == usize::MAX)
    {
        super::chat::local::drop_resent(d, &file, &mut h.entries);
    }
    let previous = page
        .as_ref()
        .is_ok_and(|h| !h.more)
        .then(|| super::chat::local::previous_of(d, &file))
        .flatten();
    (file, page, previous)
}

/// Renews the open session of chat `seq` (`Cmd::Rotate`): the same conversation goes on in a new
/// session (`Target::Next`) that carries what `carry::carry` gives; the old one closes as when
/// the person leaves it (its summary is handed to `clio close-session`) and keeps its marks, its
/// run and what waits in it. Its waiting wakes go along (`LocalSource::open`). Nothing changes while
/// something of the old one waits for the person (`NOT_NOW`), nor if the chat moved on meanwhile.
/// One whose marks nothing ends (`Why::Late`) is left with its wakes and what waits in it (`clio
/// pending`), and only Clio's record says so (`away::renewed`).
fn rotate_session(
    d: &Dirs,
    sources: &[Box<dyn SessionSource>],
    slot: &Mutex<Slot>,
    closing: &Closing,
    (seq, why, todo): (u64, super::chat::carry::Why, &[String]),
) -> Result<Box<ChatInfo>, String> {
    let (old, old_id) = {
        let g = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (g.session.clone().ok_or("no session is open")?, g.id.clone())
    };
    let late = why == super::chat::carry::Why::Late;
    let reference = old.reference().ok_or("the session has no file")?;
    if (!late && !old.waiting().is_empty()) || super::away::working_on_file(d, &reference) {
        return Err(app::NOT_NOW.into());
    }
    let lines = super::chat::carry::from_file(&reference, why, todo)?;
    let opened = sources
        .first()
        .ok_or("no session source")?
        .open(&Target::Next {
            previous: reference,
            clean: late,
        })?;
    opened.session.carry(lines, late);
    let mut g = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if g.latest != seq {
        drop(g);
        opened.session.shutdown();
        super::away::give_back(d, &opened.news);
        return Err("cancelled".into());
    }
    g.session = Some(opened.session.clone());
    g.id.clone_from(&opened.id);
    drop(g);
    // Clio's default turns bypass on in the new session unless it is marked: a renewal carries
    // the old one's marks, a late one starts clean (only the person's words).
    let (mut marks, _) = opened.session.marks();
    if !late {
        let (m, _) = old.marks();
        (marks.suspect, marks.silent) = (marks.suspect || m.suspect, marks.silent || m.silent);
    }
    let bypass_on = super::pending::bypass_default(d, &marks).is_some();
    close_later(closing, old);
    let mut info = ChatInfo::from(&opened);
    if late {
        super::away::renewed(d, &old_id);
        return Ok(Box::new(info));
    }
    if bypass_on {
        info.notes
            .push(super::pending::bypass_default_note().to_owned());
    }
    let (connector, model) = Config::load(d).map_or(("?", String::new()), |c| {
        let name = clio_brain::connector::by_provider(&c.model.provider).map_or("?", |x| x.name);
        (name, c.model.model)
    });
    info.notes
        .insert(0, app::rotated_note(why, connector, &model));
    Ok(Box::new(info))
}

impl Ctx {
    /// Makes `latest` the current open and takes the open session out, if any.
    fn take_chat(&self, latest: u64) -> Option<Arc<dyn Session>> {
        let mut g = self
            .chat
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.latest = latest;
        // A review runs for the session that goes: it stops with it.
        if let Ok(c) = self.review_cancel.lock() {
            c.cancel();
        }
        g.session.take()
    }

    /// Stops the session, here and now (the interface is leaving).
    fn stop_chat_now(&self) {
        if let Some(s) = self.take_chat(0) {
            s.shutdown();
        }
    }

    /// Stops the session on its own thread (shutting down can take a moment).
    fn stop_chat_later(&self, latest: u64) {
        if let Some(s) = self.take_chat(latest) {
            close_later(&self.closing, s);
        }
    }

    fn current_chat(&self) -> Option<Arc<dyn Session>> {
        self.chat.lock().ok().and_then(|g| g.session.clone())
    }

    /// `current_chat` and its id.
    fn current_chat_id(&self) -> Option<(Arc<dyn Session>, String)> {
        let g = self.chat.lock().ok()?;
        Some((g.session.clone()?, g.id.clone()))
    }

    fn send(&self, b: Bg) {
        let _ = self.tx.send(Input::Bg(b));
    }

    /// A turn of the open chat with `text` (empty: one Clio starts); `wake`: the wake or the round's
    /// news it is the turn of, settled when it ends; `web`: what it took from the page for its channel. A turn in
    /// a channel's conversation writes its events for the page, as the page's own turn does.
    fn chat_send(
        &self,
        text: String,
        wake: Option<super::away::WakeTurn>,
        web: Option<(String, super::web::chat::Taken)>,
    ) {
        let Some((session, id)) = self.current_chat_id() else {
            if let Some((key, t)) = web {
                super::web::chat::put_back(&self.dirs, &key, t);
            }
            self.send(Bg::Done(Err(words::pick(
                "no hay ninguna sesión abierta",
                "no session is open",
            )
            .into())));
            return;
        };
        let cancel = Cancel::new();
        if let Ok(mut c) = self.chat_cancel.lock() {
            *c = cancel.clone();
        }
        let (slot, logins, refused) =
            (self.chat.clone(), self.logins.clone(), self.refused.clone());
        self.spawn(
            move |d, tx| {
                use super::web::chat as page;
                let before = refused.lock().ok().and_then(|mut r| r.take());
                let web = match before {
                    // The refused message, sent again: its turn goes on.
                    Some((key, t, words, _)) if web.is_none() && words == text => Some((key, t)),
                    before => {
                        if let Some((key, t, _, why)) = before {
                            page::ended(d, &key, t, &super::away::Outcome::Failed(why));
                        }
                        web.or_else(|| {
                            let key = page::channel_of(d, &id)?;
                            page::begin(d, &key, &text).ok().map(|t| (key, t))
                        })
                    }
                };
                let scrub = super::debug::scrubber(d);
                let mut began = false;
                let mut forward = |e: &clio_brain::pi::rpc::Event| {
                    began = true;
                    let _ = tx.send(Input::Bg(Bg::ChatEvent(e.clone())));
                    if let Some((key, _)) = &web
                        && let Some(v) = page::event_of(e, &scrub)
                    {
                        page::push(d, key, v);
                    }
                    // What a permission window approved in that call: a quiet note.
                    if matches!(e, clio_brain::pi::rpc::Event::ToolEnd { .. }) {
                        for n in session.granted_news() {
                            let _ = tx.send(Input::Bg(Bg::Granted(Ok(n))));
                        }
                    }
                };
                let mut wake = wake;
                // A turn of hers with nothing for the person leaves the channel as read as it was.
                let read = wake.is_some()
                    && web.as_ref().is_some_and(|(key, _)| page::is_read(d, key));
                if let Some(w) = &mut wake {
                    w.start();
                }
                let doors = super::away::doors::watch(d, &id, None);
                let mut run = || session.run_prompt(&text, &cancel, &mut forward);
                // The page's message is kept as sent before it goes: it never goes twice.
                let kept = web.as_ref().map_or(Ok(()), |(k, t)| page::sent(d, k, t));
                let unsent = kept.is_err();
                let kept = kept.map_err(clio_brain::pi::PiError::Io);
                let result = kept.and_then(|()| match &web {
                    // Cut here, by this turn's own `cancel`: never the next one's.
                    Some((key, t)) => {
                        let cut = || {
                            let _ = tx.send(Input::Bg(Bg::WebStop));
                            cancel.cancel();
                        };
                        page::stoppable(d, (key, t.turn), cut, run)
                    }
                    None => run(),
                });
                // What gives access to this machine changed meanwhile: said here (S-96).
                if let Some(w) = doors.ended() {
                    let _ = tx.send(Input::Bg(Bg::Granted(Ok(w.into()))));
                }
                let stopped = match &result {
                    Ok(s) => s.aborted && cancel.is_cancelled(),
                    Err(e) => matches!(e, clio_brain::pi::PiError::Cancelled),
                };
                if let Err(e @ clio_brain::pi::PiError::Reload(_)) = &result {
                    let _ = tx.send(Input::Bg(Bg::Unsent(text.clone(), e.to_string())));
                }
                let result = result.map_err(|e| e.to_string());
                if let Some((key, t)) = web {
                    // As the page's own turn ends (`away::go`): a model that failed and said nothing
                    // is an error to read; a `prompt-capture:` one renews the session here and the
                    // words go again in the new one, as a turn of their own.
                    let o = match &result {
                        // Stopped before anything came of the page's words: not sent.
                        Err(_) if stopped && !began && !t.queued.is_empty() => super::away::unsent(),
                        _ if stopped => {
                            super::away::Outcome::Stopped(super::away::you_stopped().into())
                        }
                        Ok(s) if s.text.trim().is_empty() && !s.errors.is_empty() => {
                            let why = s.errors.join("; ");
                            super::away::Outcome::Failed(clio_brain::pi::round::cap(&why, 300))
                        }
                        Ok(_) => super::away::Outcome::Done,
                        Err(_) if unsent => super::away::Outcome::Busy,
                        // It had begun: not a message to send again.
                        Err(e) if began => super::away::Outcome::Failed(e.clone()),
                        Err(e) => super::away::Outcome::NotRun(e.clone()),
                    };
                    let stuck = matches!(&result, Ok(s) if s.errors.iter().any(|e| super::chat::local::stuck(e)));
                    match (o, refused.lock()) {
                        // Held until the chat sends it again or says it will not (`PageTurnEnd`).
                        (super::away::Outcome::Failed(why), Ok(mut r)) if stuck => {
                            *r = Some((key, t, text.clone(), why));
                        }
                        (o, _) => {
                            page::ended(d, &key, t, &o);
                            if read
                                && o == super::away::Outcome::Done
                                && matches!(&result, Ok(s) if clio_brain::pi::preprompt::is_nothing(&s.text))
                            {
                                page::mark_read(d, &key);
                            }
                        }
                    }
                }
                // A wake's turn ended: fired, given back to wait, or dropped (said here).
                if let Some(w) = wake {
                    let ran = match &result {
                        Ok(s) if super::away::unanswered(s) => Err(super::away::MODEL_FAILED),
                        r => r.as_ref().map(|_| ()).map_err(String::as_str),
                    };
                    if let Some(n) = w.end(ran, crate::cli::now_ms()) {
                        let _ = tx.send(Input::Bg(Bg::WakeFired {
                            notes: vec![n],
                            started: true,
                        }));
                    }
                }
                // A remote server the turn called waits for the person's sign-in or key:
                // Clio opens it on their screen.
                open_sign_ins(d, (&session, &id), &slot, &logins, tx);
                // What the turn changed, before it settles: the judge's review asks.
                if let Some(w) = session.last_work() {
                    let _ = tx.send(Input::Bg(Bg::TurnWork(Box::new(w))));
                }
                // What the turn set aside waits: Clio asks about it once the chat is
                // idle, if it is time (`Cmd::CheckApprovals`).
                // Skills: the drafts the turn wrote are reviewed; the reports counted.
                let (drafts, notes) = session.skill_news();
                if !drafts.is_empty() || !notes.is_empty() {
                    let _ = tx.send(Input::Bg(Bg::SkillNews(drafts, notes)));
                }
                let acted = manage_news((&session, &id), &slot, tx);
                if !acted.is_empty() {
                    let _ = tx.send(Input::Bg(Bg::Acted(id.clone(), acted)));
                }
                (result, session.refresh().ok())
            },
            |r| match r {
                Ok((result, refresh)) => Bg::ChatSettled { result, refresh },
                Err(e) => Bg::ChatSettled {
                    result: Err(e),
                    refresh: None,
                },
            },
        );
    }

    /// Runs `f` on its own thread; a panic inside it becomes an error message instead of
    /// a frozen screen.
    fn spawn<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Dirs, &Sender<Input>) -> T + Send + 'static,
        done: impl FnOnce(Result<T, String>) -> Bg + Send + 'static,
    ) {
        let (dirs, tx) = (self.dirs.clone(), self.tx.clone());
        let spawned = std::thread::Builder::new()
            .name("clio-worker".into())
            .spawn(move || {
                let r = catch_unwind(AssertUnwindSafe(|| f(&dirs, &tx)))
                    .map_err(|_| "internal error in a worker thread (a Clio bug)".to_owned());
                let _ = tx.send(Input::Bg(done(r)));
            });
        if let Err(e) = spawned {
            self.send(Bg::Done(Err(format!("could not start a thread: {e}"))));
        }
    }

    /// The person's answer to one question (`ids`, in the order shown), one after another in one
    /// worker. A yes with the window's option (`window`) opens the permission window once the
    /// first of them was approved (`pending::person_said_yes`: the only place in the chat that
    /// opens one), unless the session is `suspect` or the judge is off; none approved, none opens.
    fn answer(&self, ids: Vec<String>, yes: bool, window: bool) {
        let Some((session, sid)) = self.current_chat_id() else {
            for _ in &ids {
                self.send(Bg::ChatAnswered(
                    Err(words::pick("no hay ninguna sesión abierta", "no session is open").into()),
                    yes,
                ));
            }
            return;
        };
        self.answered.store(true, Ordering::SeqCst);
        let quick = Quick::start(&self.quick);
        let (slot, logins) = (self.chat.clone(), self.logins.clone());
        self.spawn(
            move |d, tx| {
                // A command may run for an hour: quitting stops it instead of waiting.
                let mut quick = Some(quick);
                if super::pending::waiting(d)
                    .iter()
                    .any(|p| ids.contains(&p.id) && p.tool == "exec")
                {
                    quick = None;
                }
                let mut opened = !yes;
                let mut last = None;
                for (i, id) in ids.iter().enumerate() {
                    // An agent service's first box (S-78): a yes starts its trial, watched here.
                    let trial = super::pending::waiting(d)
                        .into_iter()
                        .find(|p| {
                            p.id == *id
                                && clio_toolhost::pending::is_agent(p)
                                && clio_toolhost::pending::trial_of(p).is_none()
                        })
                        .map(|p| p.session);
                    let r = session.answer(id, yes);
                    if let Some(sid) = trial.filter(|_| yes && r.is_ok()) {
                        let (tx, s, slot, dirs) =
                            (tx.clone(), session.clone(), slot.clone(), d.clone());
                        super::agent_service::watch_trial(d.clone(), id.clone(), move |name, notes| {
                            // Still the open chat: it shows the result, and its model gets the
                            // trial's notice with the next message, judged; no other chat
                            // shows it again. Else the next chat to open does.
                            // Held while the notices are taken: the chat cannot close between
                            // the check and the take, which would mark them seen and lose them.
                            let Ok(g) = slot.lock() else {
                                return;
                            };
                            if !g.session.as_ref().is_some_and(|c| Arc::ptr_eq(c, &s)) {
                                return;
                            }
                            let news = super::agent_service::take_trial_notices(&dirs, name);
                            if !news.is_empty() {
                                s.add_news(super::round::for_model(&news, "agent service"));
                            }
                            drop(g);
                            let _ = tx.send(Input::Bg(Bg::Trial {
                                session: sid,
                                notes,
                            }));
                        });
                    }
                    if !opened && r.is_ok() {
                        opened = true;
                        if let Some(w) =
                            super::pending::person_said_yes(d, &ids, session.suspect(), window)
                        {
                            let _ = tx.send(Input::Bg(Bg::GrantSaid(Ok(crate::tr!(
                                "ventana de permiso abierta: hasta las {} ({}) Clio aprueba sola lo que borra, gasta o envía, las llamadas MCP `ask`, las skills, y encender, volver atrás o quitar lo que ella creó; control, los secretos, tus bloques, los servicios nuevos y los servidores MCP siguen preguntándote. Al terminar recibes un resumen · /grant off la cierra",
                                "permission window open: until {} ({}) Clio approves by herself what deletes, spends or sends, `ask` MCP calls, skills, and turning what she created back on, back or away; control, secrets, your blocks, new services and MCP servers still ask you. You get a summary when it ends · /grant off closes it",
                                clio_toolhost::pending::local(w.ends_ms, "%H:%M")
                                    .unwrap_or_default(),
                                clio_toolhost::grant::left_text(w.ends_ms - w.opened_ms)
                            )))));
                        }
                    }
                    if i + 1 < ids.len() {
                        let _ = tx.send(Input::Bg(Bg::ChatAnswered(r, yes)));
                    } else {
                        last = Some(r);
                    }
                }
                drop(quick);
                // What a yes left to ask (a catalog server's token): its box comes now.
                if yes {
                    let secrets: Vec<_> = session
                        .waiting()
                        .into_iter()
                        .filter(|p| clio_toolhost::pending::secret_of(p).is_some())
                        .collect();
                    offer(d, &sid, &secrets, session.suspect(), tx);
                }
                // A remote server the yes added, or asked Clio to sign in to: she opens it now.
                open_sign_ins(d, (&session, &sid), &slot, &logins, tx);
                last.unwrap_or_else(|| Err(words::pick("nada que responder", "nothing to answer").into()))
            },
            move |r| Bg::ChatAnswered(r.and_then(|x| x), yes),
        );
    }

    fn exec(&self, cmd: Cmd) {
        match cmd {
            Cmd::LoadHome => self.spawn(
                |d, _| {
                    let list = runs::list_info(d, Some(100)).unwrap_or_default();
                    let last = list
                        .first()
                        .map_or_else(RunUsage::default, |r| RunUsage::load(&d.runs.join(&r.id)));
                    (header(d), list, last)
                },
                |r| match r {
                    Ok(v) => Bg::Home(Box::new(v)),
                    Err(e) => Bg::Done(Err(e)),
                },
            ),
            Cmd::PasteImage => {
                self.spawn(
                    |_, _| clipboard_image(),
                    |r| Bg::ClipImage(r.and_then(|x| x)),
                );
            }
            Cmd::ChatAttach { images } => {
                if let Some(session) = self.current_chat() {
                    session.attach(images);
                }
            }
            Cmd::Clipboard(text) => {
                use std::io::Write;
                let mut out = std::io::stdout();
                let _ = write!(out, "{}", osc52(&text));
                let _ = out.flush();
                system_copy(text);
            }
            Cmd::RunDoctor => self.spawn(
                |d, _| super::doctor::collect(d),
                |r| match r {
                    Ok(v) => Bg::Doctor(v),
                    Err(e) => Bg::Done(Err(e)),
                },
            ),
            Cmd::Check { dir, seq } => self.spawn(
                move |d, _| check(d, &dir),
                move |r| Bg::Checked {
                    seq,
                    result: r.and_then(|x| x),
                },
            ),
            Cmd::LoadMemory => self.spawn(
                |d, _| MemoryData::load(d),
                |r| Bg::Memory(r.and_then(|x| x).map(Box::new)),
            ),
            Cmd::MemoryPromote { id } => self.spawn(
                move |d, _| {
                    let link = MemoryLink::open_write(&d.data, &EmbedModel::none())?.for_person();
                    link.promote(memory_id(&id)?)?;
                    Ok::<_, String>(crate::tr!(
                        "aprobada: m{id}; se recuerda desde ahora",
                        "approved: m{id}; it is remembered from now on"
                    ))
                },
                |r| Bg::Done(r.and_then(|x| x)),
            ),
            Cmd::MemoryArchive { id } => self.spawn(
                move |d, _| {
                    let link = MemoryLink::open_write(&d.data, &EmbedModel::none())?.for_person();
                    link.archive(memory_id(&id)?)?;
                    Ok::<_, String>(crate::tr!(
                        "archivada: m{id}; ya no se recuerda",
                        "archived: m{id}; it is no longer remembered"
                    ))
                },
                |r| Bg::Done(r.and_then(|x| x)),
            ),
            Cmd::MemoryFeedback { id, useful } => self.spawn(
                move |d, _| {
                    let link = MemoryLink::open_write(&d.data, &EmbedModel::none())?.for_person();
                    let signal = if useful {
                        Signal::Useful
                    } else {
                        Signal::Wrong
                    };
                    link.feedback(clio_memory::MemoryId(id), signal)?;
                    Ok::<_, String>(crate::tr!(
                        "anotado para m{id}: {} (nunca borra la memoria)",
                        "noted for m{id}: {} (it never deletes the memory)",
                        if useful {
                            words::pick("sirvió", "useful")
                        } else {
                            words::pick("estaba mal", "wrong")
                        }
                    ))
                },
                |r| Bg::Done(r.and_then(|x| x)),
            ),
            Cmd::PlanSessionDelete { reference } => self.spawn(
                move |d, _| {
                    let (dir, s) = session_by_file(d, &reference)?;
                    let p = crate::cli::sessions::plan(d, &dir, &s)?;
                    Ok::<_, String>((reference, s.title, crate::cli::sessions::describe(&p)))
                },
                |r| Bg::SessionPlan(r.and_then(|x| x)),
            ),
            Cmd::DeleteSession { reference } => {
                let (sources, closing) = (self.sources.clone(), self.closing.clone());
                self.spawn(
                    move |d, _| {
                        // A session still closing (its summary) is never deleted under it.
                        wait_closing(&closing);
                        let done = session_by_file(d, &reference).and_then(|(dir, s)| {
                            let p = crate::cli::sessions::plan(d, &dir, &s)?;
                            crate::cli::sessions::delete(&p)?;
                            Ok(crate::tr!(
                                "borrada «{}»: está en la papelera 30 días, `clio sessions restore {}` la devuelve",
                                "deleted \"{}\": it is in the trash for 30 days, `clio sessions restore {}` brings it back",
                                sanitize::line(&s.title),
                                p.id
                            ))
                        });
                        (
                            done,
                            sources.iter().flat_map(|s| s.list()).collect::<Vec<_>>(),
                        )
                    },
                    |r| match r {
                        Ok((done, rows)) => Bg::SessionDeleted(done, rows),
                        Err(e) => Bg::Done(Err(e)),
                    },
                );
            }
            Cmd::Redraw => {}
            Cmd::LoadSessions => {
                let sources = self.sources.clone();
                self.spawn(
                    move |_, _| sources.iter().flat_map(|s| s.list()).collect::<Vec<_>>(),
                    |r| match r {
                        Ok(rows) => Bg::Sessions(rows),
                        Err(e) => Bg::Done(Err(e)),
                    },
                );
            }
            Cmd::LoadPanel(known) => {
                // A worker that panicked leaves an empty panel, not a stuck one.
                self.spawn(
                    move |d, _| panel::load(d, super::now_ms(), &known),
                    |r| Bg::Panel(r.unwrap_or_default()),
                );
            }
            Cmd::ChatOpen { seq, target } => {
                self.stop_chat_later(seq);
                let (sources, slot) = (self.sources.clone(), self.chat.clone());
                let closing = self.closing.clone();
                self.spawn(
                    move |d, tx| -> Result<Box<ChatInfo>, String> {
                        use crate::cli::chat::local::{channel_head, starting, wait_starting};
                        // The page's turn may be starting the channel's session, listed only with
                        // her first reply: waited for, so this chat goes on in it instead of
                        // starting a second one beside it (2026-12-22).
                        let key = match &target {
                            OpenTarget::Last { .. } => Some(clio_toolhost::channels::MAIN.into()),
                            OpenTarget::Channel { key } | OpenTarget::Fresh { key } => {
                                super::channels::key_of(d, key).ok()
                            }
                            _ => None,
                        };
                        // The page's turn runs in the channel: shown here as it goes, with the
                        // history above it, and the chat takes the conversation once it ends (never
                        // asked to stop: one runner at a time, the page's until then).
                        let followed = key.as_deref().is_some_and(|k| {
                            if super::web::chat::page_turn(d, k).is_none() {
                                return false;
                            }
                            if let Some((_, reference)) = channel_head(d, k) {
                                let (file, page, previous) = history_page(d, reference, None);
                                let _ = tx.send(Input::Bg(Bg::History {
                                    seq,
                                    file,
                                    page,
                                    previous,
                                }));
                            }
                            let gone = || slot.lock().map_or(true, |g| g.latest != seq);
                            let mut each = |ev| {
                                let _ = tx.send(Input::Bg(Bg::WebEvent { seq, ev }));
                            };
                            super::web::chat::follow(d, k, &gone, &mut each);
                            // What was shown goes, ended or not: the history below has it.
                            each(serde_json::json!({"kind": "turn_end"}));
                            true
                        });
                        // The person went elsewhere meanwhile: the page's turn is not asked to stop.
                        if followed && slot.lock().map_or(true, |g| g.latest != seq) {
                            return Err("cancelled".into());
                        }
                        let waited = followed
                            || key.as_deref().is_some_and(|k| {
                                if starting(d, k)
                                    .is_some_and(|r| super::away::working_in(d, &r).is_some())
                                {
                                    let note = super::away::FINISHING.to_owned();
                                    let _ = tx.send(Input::Bg(Bg::OpenNote { seq, note }));
                                }
                                // Her first reply comes well within it; past it, as before.
                                wait_starting(d, k, std::time::Duration::from_secs(120))
                            });
                        // `clio` alone: the conversation the drawer would list first, opened as
                        // the drawer opens it.
                        let target = match target {
                            // The session the page just started is new: it is gone on in.
                            OpenTarget::Fresh { key: k } if waited => {
                                match key.as_deref().and_then(|k| channel_head(d, k)) {
                                    Some((_, reference)) => OpenTarget::Existing { reference },
                                    None => OpenTarget::Fresh { key: k },
                                }
                            }
                            OpenTarget::Last { project } => OpenTarget::Existing {
                                reference: sources
                                    .first()
                                    .and_then(|s| s.last(&expand(&project, &d.home)))
                                    .ok_or(NOTHING_TO_REOPEN)?,
                            },
                            // A channel's current session, as the drawer opens it; none yet: its
                            // first (S-90).
                            OpenTarget::Channel { key } => {
                                let key = super::channels::key_of(d, &key)?;
                                match channel_head(d, &key) {
                                    Some((_, reference)) => OpenTarget::Existing { reference },
                                    None => OpenTarget::Channel { key },
                                }
                            }
                            t => t,
                        };
                        // The history first, from the session's file: on screen before Pi is up.
                        if let OpenTarget::Existing { reference } = &target {
                            let (file, page, previous) = history_page(d, reference.clone(), None);
                            let _ = tx.send(Input::Bg(Bg::History {
                                seq,
                                file,
                                page,
                                previous,
                            }));
                        }
                        // Away works in it and will give it up: said while the chat waits (S-81).
                        if !waited
                            && let OpenTarget::Existing { reference } = &target
                            && super::away::working_on_file(d, reference)
                        {
                            let note = super::away::FINISHING.to_owned();
                            let _ = tx.send(Input::Bg(Bg::OpenNote { seq, note }));
                        }
                        wait_closing(&closing);
                        let target = match target {
                            OpenTarget::New { project } => Target::New {
                                project: expand(&project, &d.home),
                            },
                            OpenTarget::Existing { reference } => Target::Existing { reference },
                            OpenTarget::Channel { key } => Target::Channel { key },
                            // The person asked for a clean start: the channel's history goes on,
                            // nothing is carried, so its marks and its wakes stay behind (S-90).
                            OpenTarget::Fresh { key } => crate::cli::chat::local::fresh(
                                d,
                                &super::channels::key_of(d, &key)?,
                            ),
                            // Turned into the session it names above.
                            OpenTarget::Last { .. } => return Err(NOTHING_TO_REOPEN.into()),
                        };
                        // The local source is the first; the remote rows are never openable.
                        let opened = sources.first().ok_or("no session source")?.open(&target)?;
                        let mut g = slot
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if g.latest != seq {
                            drop(g);
                            opened.session.shutdown();
                            // What the open took was never shown: it stays for the next chat.
                            super::away::give_back(d, &opened.news);
                            return Err("cancelled".into());
                        }
                        g.session = Some(opened.session.clone());
                        g.id.clone_from(&opened.id);
                        drop(g);
                        // A person's chat: the shared skills folder is judged beside it, the chat
                        // does not wait (S-74); its box comes once that ends and the chat is idle.
                        if opened.session.looks_at_shared() {
                            let (d, tx) = (d.clone(), tx.clone());
                            let _ = std::thread::Builder::new()
                                .name("clio-shared-skills".into())
                                .spawn(move || {
                                    let notes = super::skills::shared_open(&d);
                                    let _ = tx.send(Input::Bg(Bg::SharedLooked(notes)));
                                });
                        }
                        // Skill drafts of this session whose review never ended (a quit, `/new`,
                        // a crash) are reviewed again, once the chat is open.
                        let (drafts, notes) = opened.session.skill_news();
                        let mut info = ChatInfo::from(&opened);
                        info.notes.extend(notes);
                        if opened.host {
                            info.channel = super::channels::of_run(d, &opened.id);
                        }
                        info.subagents = opened.session.subagents();
                        info.first_day = super::pending::offer_due(d, opened.host);
                        // Done as the chat opens: its notes; the model hears them with the next
                        // message.
                        info.notes
                            .extend(manage_news((&opened.session, &opened.id), &slot, tx));
                        // Clio's default turns bypass on here unless the conversation is marked.
                        let (marks, _) = opened.session.marks();
                        info.spent = marks.spent();
                        info.notes.extend(super::pending::bypass_notes(d, &marks));
                        if !drafts.is_empty() {
                            let _ = tx.send(Input::Bg(Bg::SkillNews(drafts, vec![])));
                        }
                        Ok(Box::new(info))
                    },
                    move |r| Bg::ChatOpened {
                        seq,
                        result: r.and_then(|x| x),
                    },
                );
            }
            Cmd::Rotate { seq, why, todo } => {
                let (sources, slot, closing) = (
                    self.sources.clone(),
                    self.chat.clone(),
                    self.closing.clone(),
                );
                self.spawn(
                    move |d, _| rotate_session(d, &sources, &slot, &closing, (seq, why, &todo)),
                    move |r| Bg::Rotated {
                        seq,
                        result: r.and_then(|x| x),
                    },
                );
            }
            Cmd::ChatSend { text } => self.chat_send(text, None, None),
            Cmd::ChatSendWeb { key, taken } => {
                self.chat_send(taken.text(), None, Some((key, taken)))
            }
            Cmd::WebTake { run } => {
                let session = self.current_chat_id().filter(|(_, id)| *id == run);
                self.spawn(
                    move |d, tx| {
                        use super::web::chat;
                        // First: what the page left after it goes in the new conversation.
                        if chat::left_here(d, &run) {
                            return Bg::WebNew { run };
                        }
                        if let Some((s, _)) = session {
                            signed_on_page(d, &*s, &run, tx);
                        }
                        // A file that cannot be read now is looked at again in a second.
                        Bg::WebTaken(chat::taken_by(d, &run).ok().flatten())
                    },
                    |r| r.unwrap_or(Bg::WebTaken(None)),
                )
            }
            Cmd::WebPutBack { key, taken } => super::web::chat::put_back(&self.dirs, &key, taken),
            Cmd::PageTurnEnd => {
                if let Some((key, t, _, why)) = self.refused.lock().ok().and_then(|mut r| r.take())
                {
                    super::web::chat::ended(
                        &self.dirs,
                        &key,
                        t,
                        &super::away::Outcome::Failed(why),
                    );
                }
            }
            // The runtime looks again (a few files): a turn with no words of the person, or none.
            Cmd::ChatOnward { why } => {
                let started = self.current_chat().is_some_and(|s| s.go_on(why));
                self.send(Bg::Onward { why, started });
                if started {
                    self.exec(Cmd::ChatSend {
                        text: String::new(),
                    });
                }
            }
            // Away's notices an abandoned open took: kept for the next chat.
            Cmd::GiveBack { news } => super::away::give_back(&self.dirs, &news),
            // The person's words end the turns that were Clio's own, before theirs is sent (S-54).
            Cmd::OwnTurn { on } => {
                if let Some(s) = self.current_chat() {
                    s.own_turn(on);
                }
            }
            // The tool host first, then the runtime looks again; a no is the person's turn again.
            Cmd::ChatResume { run } => {
                let started = clio_brain::pi::launch::valid_id(&run)
                    && self
                        .current_chat()
                        .is_some_and(|s| onward::start_resume(&*s, &self.dirs.runs.join(&run)));
                self.send(Bg::Onward {
                    why: crate::cli::chat::Why::Resume,
                    started,
                });
                if started {
                    self.exec(Cmd::ChatSend {
                        text: String::new(),
                    });
                }
            }
            // This conversation's due wakes; those the gate drops are dropped there (S-82).
            // With them, the rounds' findings a news turn would act on (S-84): none counted when
            // the conversation may not go on by itself.
            Cmd::CheckWakes { run } => {
                let (of, count_of) = (run.clone(), run.clone());
                self.spawn(
                    move |d, _| {
                        let now = crate::cli::now_ms();
                        super::away::chat_due(d, &run, now, &|r| super::away::ready(d, r))
                    },
                    |r| Bg::WakesDue(r.unwrap_or_default()),
                );
                self.spawn(
                    move |d, _| match super::away::ready(d, &of) {
                        Ok(()) => super::away::news_now(d, crate::cli::now_ms()),
                        Err(_) => 0,
                    },
                    move |r| Bg::NewsDue {
                        run: count_of,
                        n: r.unwrap_or(0),
                    },
                );
            }
            // Claimed, and the tool host told the turn is Clio's own, before the turn goes.
            Cmd::ChatWake { run, id } => {
                let (turn, notes) = self.current_chat().map_or((None, vec![]), |s| {
                    let d = &self.dirs;
                    let now = crate::cli::now_ms();
                    super::away::chat_wake(d, &run, &id, now, &|r| super::away::ready(d, r), &*s)
                });
                let started = turn.is_some();
                self.send(Bg::WakeFired { notes, started });
                if turn.is_some() {
                    self.chat_send(String::new(), turn, None);
                }
            }
            // The tool host told the turn is Clio's own before the findings go, then the turn; the
            // chat says what she acts on, or is idle again (`Bg::WakeFired` carries both).
            Cmd::ChatNews { run } => {
                let (turn, notes) = self.current_chat().map_or((None, vec![]), |s| {
                    let d = &self.dirs;
                    super::away::chat_news(d, &run, &|r| super::away::ready(d, r), &*s)
                });
                let started = turn.is_some();
                self.send(Bg::WakeFired { notes, started });
                if started {
                    self.chat_send(String::new(), turn, None);
                }
            }
            Cmd::Wakes(args) => self.spawn(
                move |d, _| super::wakes::chat_command(d, &args),
                |r| Bg::Modal(r.and_then(|x| x)),
            ),
            Cmd::Channels => self.spawn(
                move |d, _| super::channels::modal(d),
                |r| Bg::Modal(r.and_then(|x| x)),
            ),
            Cmd::ChannelAct(args) => self.spawn(
                move |d, _| {
                    let w = super::channels::words(&args);
                    super::channels::act(d, &w.iter().map(String::as_str).collect::<Vec<_>>())
                },
                |r| Bg::ChannelActed(r.and_then(|x| x)),
            ),
            Cmd::Tasks(args) => self.spawn(
                move |d, _| super::tasks::chat_command(d, &args),
                |r| Bg::Modal(r.and_then(|x| x)),
            ),
            Cmd::Suggestions(args) => self.spawn(
                move |d, _| super::suggestions::chat_command(d, &args),
                |r| Bg::Modal(r.and_then(|x| x)),
            ),
            Cmd::SuggestionStart(args) => self.spawn(
                move |d, _| super::suggestions::start(d, &args),
                |r| Bg::SuggestionStart(r.and_then(|x| x)),
            ),
            // A short write under the suggestions' lock, which no writer holds while it waits.
            Cmd::SuggestionStarted(n) => super::suggestions::started(&self.dirs, n),
            Cmd::ChatSteer { text } => {
                if let Some(session) = self.current_chat() {
                    let back = text.clone();
                    self.spawn(
                        move |_, _| session.steer(&text).map_err(|e| e.to_string()),
                        |r| match r.and_then(|x| x) {
                            Ok(()) => Bg::Done(Ok(words::pick(
                                "mensaje enviado al agente",
                                "message sent to the agent",
                            )
                            .into())),
                            // Pi never took it: it is the person's again.
                            Err(e) => Bg::SteerBack(back, e),
                        },
                    );
                }
            }
            Cmd::ChatAnswer { id, yes, window } => self.answer(vec![id], yes, window),
            Cmd::ChatAnswers { ids, yes, window } => self.answer(ids, yes, window),
            Cmd::Grant { arg, session: id } => {
                let session = self.current_chat();
                self.spawn(
                    move |d, tx| {
                        let text = if arg == "off" {
                            super::pending::grant_off(d)?.to_owned()
                        } else {
                            super::pending::grant_line(d)
                        };
                        if let Some(s) = &session {
                            send_grant(d, &id, s.as_ref(), tx);
                        }
                        Ok::<_, String>(text)
                    },
                    |r| Bg::GrantSaid(r.and_then(|x| x)),
                );
            }
            Cmd::Bypass { arg, session: id } => {
                let session = self.current_chat();
                if arg == "on" {
                    self.spawn(
                        move |d, _| {
                            let (marks, line) =
                                session.as_ref().map(|s| s.marks()).unwrap_or_default();
                            super::pending::bypass_ask(d, &marks, line)
                        },
                        |r| Bg::Confirm(r.and_then(|x| x).map(Box::new)),
                    );
                    return;
                }
                self.spawn(
                    move |d, tx| {
                        let lines = if arg == "off" {
                            super::pending::bypass_off(d)?
                        } else {
                            super::pending::bypass_list(d, 30)
                        };
                        if let Some(s) = &session {
                            send_grant(d, &id, s.as_ref(), tx);
                        }
                        Ok::<_, String>(lines.join("\n"))
                    },
                    |r| Bg::GrantSaid(r.and_then(|x| x)),
                );
            }
            Cmd::BypassOffered => super::pending::offer_shown(&self.dirs),
            Cmd::BypassOffer => {
                let Some(session) = self.current_chat() else {
                    return;
                };
                self.spawn(
                    move |d, _| {
                        let (marks, line) = session.marks();
                        super::pending::bypass_offer(d, || session.first_day_over(), &marks, line)
                    },
                    |r| Bg::BypassOffer(r.ok().flatten().map(Box::new)),
                );
            }
            // The person's yes in the `/bypass on` box: the only way bypass turns on.
            Cmd::BypassOn { session: id } => {
                let session = self.current_chat();
                self.spawn(
                    move |d, tx| {
                        // The person's yes also ends this conversation's marks (S-72), but
                        // for a flag found late, which refuses the whole thing. Bypass first:
                        // if the marks then cannot be ended, it is on and still acts on nothing
                        // here, which is the safe side.
                        let (marks, _) = session.as_ref().map(|s| s.marks()).unwrap_or_default();
                        super::pending::bypass_on(d, &marks)?;
                        let ended = match &session {
                            Some(s) if marks.suspect || marks.silent => match s.clear_marks() {
                                Ok(e) if e.is_empty() => String::new(),
                                Ok(e) => crate::tr!(
                                    " Las marcas de esta conversación terminaron ({}).",
                                    " This conversation's marks ended ({}).",
                                    e.join(", ")
                                ),
                                Err(e) => crate::tr!(
                                    " Las marcas de esta conversación no se pudieron terminar ({e}): Clio sigue sin hacer aquí nada que te preguntaría. Prueba /bypass off y /bypass on de nuevo.",
                                    " This conversation's marks could not be ended ({e}): Clio still does nothing here that would ask you. Try /bypass off and /bypass on again."
                                ),
                            },
                            _ => String::new(),
                        };
                        if let Some(s) = &session {
                            send_grant(d, &id, s.as_ref(), tx);
                        }
                        Ok::<_, String>(super::pending::bypass_is_on(&ended))
                    },
                    |r| Bg::GrantSaid(r.and_then(|x| x)),
                );
            }
            // A sign-in's box: its answer goes to the sign-in, on its worker, and nowhere else.
            Cmd::ChatSecret { id, value, .. } if id.starts_with(super::mcp_login::ASK_ID) => {
                let reply = self.logins.lock().ok().and_then(|mut l| l.remove(&id));
                if let Some(r) = reply {
                    let v = value.map(|b| {
                        Arc::try_unwrap(b.0)
                            .unwrap_or_else(|a| clio_vault::SecretValue::new(a.expose().to_owned()))
                    });
                    let _ = r.send(v);
                }
            }
            Cmd::ChatSecret { id, name, value } => {
                let yes = value.is_some();
                let Some((session, sid)) = self.current_chat_id() else {
                    self.send(Bg::ChatAnswered(
                        Err(
                            words::pick("no hay ninguna sesión abierta", "no session is open")
                                .into(),
                        ),
                        yes,
                    ));
                    return;
                };
                let quick = Quick::start(&self.quick);
                // The value is dropped (and zeroed) when the worker is done with it.
                self.spawn(
                    move |d, tx| {
                        let r = session.answer_secret(&id, value.as_ref().map(|b| &*b.0));
                        drop(quick);
                        // The vault refused it (locked, the name taken meanwhile): the request
                        // still waits, so its box comes back, empty, with the error under it.
                        if r.is_err()
                            && let Some(again) = super::pending::secret_waiting(d, &id)
                        {
                            let _ = tx.send(Input::Bg(Bg::ChatSecrets(
                                sid,
                                vec![(id.clone(), again)],
                                session.suspect(),
                            )));
                        }
                        r.map_err(|e| format!("{name}: {e}"))
                    },
                    move |r| Bg::ChatAnswered(r.and_then(|x| x), yes),
                );
            }
            // One line to Pi's stdin: no worker needed.
            Cmd::ChatUi { id, value } => {
                if let Some(session) = self.current_chat() {
                    session.ui_respond(&id, value.as_deref());
                }
            }
            Cmd::Review {
                session: id,
                what,
                work,
                auto,
            } => {
                let Some(s) = self.current_chat() else {
                    self.send(Bg::Reviewed {
                        session: id,
                        result: Err(words::pick(
                            "no hay ninguna sesión abierta",
                            "no session is open",
                        )
                        .into()),
                    });
                    return;
                };
                let cancel = Cancel::new();
                if let Ok(mut c) = self.review_cancel.lock() {
                    *c = cancel.clone();
                }
                let sid = id.clone();
                self.spawn(
                    move |_, tx| {
                        review::job(
                            &*s,
                            what.as_deref(),
                            work.as_ref(),
                            auto,
                            &cancel,
                            &mut |why| {
                                let _ = tx.send(Input::Bg(Bg::ReviewStarted {
                                    session: sid.clone(),
                                    auto,
                                    why,
                                }));
                            },
                        )
                    },
                    move |r| match r {
                        Ok(Err(why)) => Bg::ReviewSkipped { session: id, why },
                        Ok(Ok(r)) => Bg::Reviewed {
                            session: id,
                            result: r.map(Box::new),
                        },
                        Err(e) => Bg::Reviewed {
                            session: id,
                            result: Err(e),
                        },
                    },
                );
            }
            Cmd::SkillReview {
                session: sid,
                id,
                name,
            } => {
                let Some(s) = self.current_chat() else {
                    self.send(Bg::Reviewed {
                        session: sid,
                        result: Err(words::pick(
                            "no hay ninguna sesión abierta",
                            "no session is open",
                        )
                        .into()),
                    });
                    return;
                };
                let cancel = Cancel::new();
                if let Ok(mut c) = self.review_cancel.lock() {
                    *c = cancel.clone();
                }
                self.spawn(
                    move |_, _| {
                        s.review_skill(&id, &cancel).map(Box::new).map_err(|e| {
                            crate::tr!("la skill «{name}»: {e}", "the skill «{name}»: {e}")
                        })
                    },
                    move |r| Bg::Reviewed {
                        session: sid,
                        result: r.and_then(|x| x),
                    },
                );
            }
            Cmd::Skills(args) => self.spawn(
                move |d, _| super::skills::chat_command(d, &args),
                |r| Bg::Modal(r.and_then(|x| x)),
            ),
            Cmd::Services(args) => self.spawn(
                move |d, _| super::services::chat_command(d, &args),
                |r| Bg::Modal(r.and_then(|x| x)),
            ),
            Cmd::AgentUsage => self.spawn(
                |d, _| super::agent_service::usage_line(d),
                |r| Bg::AgentUsage(r.ok().flatten()),
            ),
            Cmd::DayUsage => self.spawn(|d, _| day_usage(d), |r| Bg::DayUsage(r.ok())),
            Cmd::Round => self.spawn(move |d, _| super::round::chat_command(d), Bg::Modal),
            // The person's own `/mcp add <catalog name>` in an open chat is their yes (S-70): a
            // remote server's sign-in opens at once, as after the approvals' check (a key's box
            // comes with the next check). Answered under `ONE_CHECK`: a check beside it would
            // put the item it answers in a box.
            Cmd::Mcp(args) => {
                let chat = self
                    .current_chat_id()
                    .and_then(|s| Some((s, super::mcp_servers::chat_catalog(&args)?)));
                let (slot, logins) = (self.chat.clone(), self.logins.clone());
                self.spawn(
                    move |d, tx| match chat {
                        Some(((s, sid), e)) => {
                            let one = ONE_CHECK
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let added = super::mcp_servers::chat_add_catalog(
                                d,
                                &e,
                                s.as_ref(),
                                &super::mcp_servers::propose_catalog,
                            );
                            drop(one);
                            open_sign_ins(d, (&s, &sid), &slot, &logins, tx);
                            added
                        }
                        None => super::mcp_servers::chat_command(d, &args),
                    },
                    |r| Bg::Modal(r.and_then(|x| x)),
                );
            }
            Cmd::McpConfirm(name) => self.spawn(
                move |d, _| super::mcp_servers::confirm_ask(d, &name),
                |r| Bg::Confirm(r.and_then(|x| x).map(Box::new)),
            ),
            Cmd::Web => self.spawn(
                |d, _| super::web::from_chat(d),
                |r| Bg::Granted(r.and_then(|x| x)),
            ),
            // The address to open goes to the chat's notes (the person's screen), never to Pi. A
            // conversation that waited on the server goes on by itself once it is on.
            Cmd::McpLogin(args) => {
                let (logins, slot) = (self.logins.clone(), self.chat.clone());
                // A draft has no session yet: its id is the chat's, empty.
                let (session, sid) = self.current_chat_id().unzip();
                let sid = sid.unwrap_or_default();
                self.spawn(
                    move |d, tx| {
                        let note = |n: String| {
                            let _ = tx.send(Input::Bg(Bg::Granted(Ok(n))));
                        };
                        let ask = login_box(&sid, &logins, tx);
                        let done = super::mcp_login::chat(d, &args, &note, &ask);
                        let name = super::mcp_args::words(&args)
                            .ok()
                            .and_then(|w| super::mcp_args::parse_login(w.get(1..)?).ok())
                            .map(|l| l.name)
                            .unwrap_or_default();
                        let s = session.filter(|s| is_open(&slot, s));
                        let on = super::mcp_login::is_on(d, &name);
                        signed(
                            s.as_deref().map(|s| (s, sid.as_str())),
                            &name,
                            (false, on),
                            done,
                        )
                    },
                    |r| r.unwrap_or_else(|e| Bg::Granted(Err(e))),
                );
            }
            Cmd::ReviewStop => {
                if let Ok(c) = self.review_cancel.lock() {
                    c.cancel();
                }
            }
            Cmd::ReviewTurn {
                findings,
                marked,
                ask,
            } => {
                if let Some(s) = self.current_chat() {
                    s.queue_findings(&findings, marked, ask);
                }
                self.exec(Cmd::ChatSend {
                    text: String::new(),
                });
            }
            Cmd::HoldFindings {
                findings,
                marked,
                ask,
            } => {
                if let Some(s) = self.current_chat() {
                    s.queue_findings(&findings, marked, ask);
                }
            }
            Cmd::ChatAbort => {
                if let Ok(c) = self.chat_cancel.lock() {
                    c.cancel();
                }
            }
            Cmd::CompactAbort => {
                if let Some(s) = self.current_chat() {
                    std::thread::spawn(move || s.abort_compaction());
                }
            }
            Cmd::ChatClose => self.stop_chat_later(0),
            Cmd::LoadCommands => self.spawn(
                |d, _| commands::load_custom(&d.config.join("commands")),
                |r| match r {
                    Ok((customs, left)) => Bg::Commands(customs, left),
                    Err(e) => Bg::Done(Err(e)),
                },
            ),
            Cmd::Choices(run) => {
                let session = self.current_chat();
                self.spawn(
                    move |d, _| choices(d, session.as_deref(), run),
                    move |r| Bg::Choices(run, r.and_then(|x| x)),
                );
            }
            Cmd::SetModel(name) => {
                let session = self.current_chat();
                let switched = other_connector(&name).is_some();
                self.spawn(
                    move |d, _| set_model(d, session.as_deref(), &name),
                    move |r| match r.and_then(|x| x) {
                        Ok(m) if switched => Bg::Switched(Ok(m)),
                        r => Bg::Done(r),
                    },
                );
            }
            Cmd::SetConnector(name) => self.spawn(
                move |d, _| set_connector(d, &name),
                |r| Bg::Switched(r.and_then(|x| x)),
            ),
            Cmd::SetMouse(on) => {
                let mut out = std::io::stdout();
                let _ = if on {
                    execute!(out, crossterm::event::EnableMouseCapture)
                } else {
                    execute!(out, crossterm::event::DisableMouseCapture)
                };
                self.spawn(
                    move |d, _| save_mouse(d, on),
                    |r| Bg::Done(r.and_then(|x| x)),
                );
            }
            Cmd::SetEffort(level) => {
                let session = self.current_chat();
                self.spawn(
                    move |d, _| set_effort(d, session.as_deref(), &level),
                    |r| Bg::Done(r.and_then(|x| x)),
                );
            }
            Cmd::SessionName(name) => {
                let session = self.current_chat();
                self.spawn(
                    move |_, _| {
                        let s = session.ok_or(words::pick(
                            "no hay ninguna sesión abierta",
                            "no session is open",
                        ))?;
                        s.command("set_session_name", serde_json::json!({ "name": name }))?;
                        Ok::<_, String>(name)
                    },
                    |r| Bg::Named(r.and_then(|x| x)),
                );
            }
            Cmd::Rewind {
                session: id,
                entry,
                chat,
                files,
            } => {
                let session = self.current_chat();
                self.spawn(
                    move |d, _| {
                        let s = session.ok_or(words::pick(
                            "no hay ninguna sesión abierta",
                            "no session is open",
                        ))?;
                        let entries = s.command("get_entries", serde_json::json!({}))?;
                        let (_, typed, since) = chat::branch_messages(&entries)
                            .into_iter()
                            .find(|(e, _, _)| *e == entry)
                            .ok_or(words::pick(
                                "ese mensaje ya no está en la conversación",
                                "that message is no longer in the conversation",
                            ))?;
                        // The files first: if they cannot come back, the conversation stays.
                        let said = if files {
                            apply::undo_since_lines(d, &id, since)?
                        } else {
                            vec![]
                        };
                        let back = if chat {
                            go_back(s.as_ref(), &entry)?;
                            let file = s.reference().ok_or(words::pick(
                                "la sesión no tiene archivo",
                                "the session has no file",
                            ))?;
                            Some((typed, history_page(d, file, None)))
                        } else {
                            None
                        };
                        Ok::<_, String>((back, said, s.refresh().ok()))
                    },
                    |r| Bg::Rewound(r.and_then(|x| x)),
                );
            }
            Cmd::Compact(instructions) => {
                let session = self.current_chat();
                self.spawn(
                    move |_, _| {
                        let Some(s) = session else {
                            return (
                                Err(words::pick(
                                    "no hay ninguna sesión abierta",
                                    "no session is open",
                                )
                                .to_owned()),
                                None,
                            );
                        };
                        let fields = if instructions.trim().is_empty() {
                            serde_json::json!({})
                        } else {
                            serde_json::json!({ "customInstructions": instructions })
                        };
                        let done = s.command("compact", fields).map(|v| {
                            let n = |k: &str| v[k].as_u64().map(usage::tokens);
                            match (n("tokensBefore"), n("estimatedTokensAfter")) {
                                (Some(a), Some(b)) => {
                                    crate::tr!(
                                        "contexto compactado: de {a} a unos {b} tokens",
                                        "context compacted: from {a} to about {b} tokens"
                                    )
                                }
                                _ => words::pick("contexto compactado", "context compacted")
                                    .to_owned(),
                            }
                        });
                        (done, s.refresh().ok())
                    },
                    |r| match r {
                        Ok((done, refresh)) => Bg::Compacted(done, refresh),
                        Err(e) => Bg::Compacted(Err(e), None),
                    },
                );
            }
            Cmd::SetCap(cap) => self.spawn(
                move |d, _| set_cap(d, cap),
                |r| Bg::CapSet(r.and_then(|x| x)),
            ),
            Cmd::LoadPending { session } => {
                let open = self.current_chat();
                self.spawn(
                    move |d, tx| {
                        if let Some(s) = &open {
                            send_grant(d, &session, s.as_ref(), tx);
                        }
                        let now = crate::cli::now_ms();
                        let others = super::pending::waiting(d)
                            .iter()
                            .filter(|p| {
                                p.session != session
                                    && !super::round::is_round(d, &p.run)
                                    && !super::agent_service::is_keep(p)
                                    && p.run != super::skills::SHARED_RUN
                            })
                            .count();
                        let Some(s) = open.filter(|_| !session.is_empty()) else {
                            return (vec![], vec![], others);
                        };
                        let suspect = s.suspect();
                        let mine = s
                            .waiting()
                            .iter()
                            .map(|p| {
                                let marked = suspect || super::pending::suspect_run(d, &p.run);
                                let shown = super::round::with_origin(d, p.clone());
                                (super::pending::line(&shown, now), pick(&shown, marked))
                            })
                            .collect();
                        let cut = super::pending::interrupted(d)
                            .iter()
                            .filter(|p| p.session == session)
                            .map(super::pending::interrupted_line)
                            .collect();
                        (mine, cut, others)
                    },
                    Bg::Pending,
                );
            }
            Cmd::CheckApprovals { session, n } => {
                let Some(s) = self.current_chat() else {
                    return;
                };
                let (slot, logins) = (self.chat.clone(), self.logins.clone());
                self.spawn(
                    move |d, tx| {
                        // One check at a time, and none beside the chat's `/mcp add`: else one
                        // would put in a box an item the other is answering (by the person's
                        // word, bypass, the window or their own `/mcp add`).
                        let _one = ONE_CHECK
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let st = super::pending::state(d);
                        // An ended window's summary, queued for the next turn Clio starts by
                        // herself, by a conversation that may tell it (it is claimed when sent).
                        if let Some((w, acts)) = clio_toolhost::grant::summary_due(&st)
                            && s.queue_summary(&w, &acts)
                        {
                            let _ = tx.send(Input::Bg(Bg::GrantSummary {
                                session: session.clone(),
                            }));
                        }
                        // Under bypass or an open window (the judge on, the session not suspect,
                        // its judge not silent) what it may answer is approved by it, through the
                        // same path as the person's yes; the rest keeps its box.
                        if let Some(acted) = grant_waiting(d, s.as_ref()) {
                            let _ = tx.send(Input::Bg(Bg::Acted(session.clone(), acted)));
                        }
                        send_grant(d, &session, s.as_ref(), tx);
                        let waiting = s.waiting();
                        let bypass = note_under_bypass(d, &session, &waiting, s.suspect(), tx);
                        let asked: Vec<_> = waiting
                            .iter()
                            .filter(|p| !bypass || clio_toolhost::pending::secret_of(p).is_none())
                            .cloned()
                            .collect();
                        offer(d, &session, &asked, s.suspect(), tx);
                        // A remote server bypass added (or was asked to sign in to) waits for
                        // its sign-in or key: Clio opens it on the person's screen.
                        open_sign_ins(d, (&s, &session), &slot, &logins, tx);
                        Bg::Approvals {
                            session,
                            waiting: waiting.len(),
                            n,
                        }
                    },
                    |r| r.unwrap_or_else(|e| Bg::Done(Err(e))),
                );
            }
            Cmd::LoadActions { run } => self.spawn(
                move |d, _| {
                    let log = super::pending::action_log(d, Some(&run))?;
                    Ok::<_, String>(actions_box(&log, super::pending::local_offset()))
                },
                |r| Bg::Modal(r.and_then(|x| x)),
            ),
            Cmd::UndoSession { id } => self.spawn(
                move |d, _| apply::undo_lines(d, &id, false).map(|(_, lines)| lines),
                |r| Bg::SessionUndone(r.and_then(|x| x)),
            ),
            Cmd::LoadHistory { seq, file, before } => {
                let asked = file.clone();
                self.spawn(
                    move |d, _| history_page(d, file, Some(before)),
                    move |r| match r {
                        Ok((file, page, previous)) => Bg::History {
                            seq,
                            file,
                            page,
                            previous,
                        },
                        Err(e) => Bg::History {
                            seq,
                            file: asked,
                            page: Err(e),
                            previous: None,
                        },
                    },
                );
            }
            Cmd::Debug(on) => self.debug.set(on),
            Cmd::Cancel => {
                if let Ok(flag) = self.cancel.lock() {
                    flag.store(true, Ordering::Relaxed);
                }
            }
            Cmd::Start { dir, instruction } => {
                let flag = Arc::new(AtomicBool::new(false));
                if let Ok(mut slot) = self.cancel.lock() {
                    *slot = flag.clone();
                }
                let dbg = self.debug.clone();
                self.spawn(
                    move |d, tx| {
                        let opts = RunOpts {
                            workspace: expand(&dir, &d.home),
                            max_steps: None,
                            allow_broad: false,
                            instruction: instruction.clone(),
                            adapter_key: true,
                        };
                        let p = runs::prepare(d, &opts)?;
                        let _ = tx.send(Input::Bg(Bg::Started {
                            id: p.id.clone(),
                            files: p.scan.files.len(),
                            workspace: p.ws.display().to_string(),
                            usage: RunUsage::new(
                                p.window,
                                p.window_known,
                                RunLimits {
                                    max_steps: p.max_steps,
                                    max_seconds: p.max_seconds,
                                    max_cost_micro: p.max_cost_micro,
                                },
                            ),
                        }));
                        runs::execute(
                            &p,
                            &instruction,
                            Box::new(Forward(tx.clone())),
                            Some(flag),
                            &dbg,
                        )
                    },
                    |r| Bg::Finished(r.and_then(|x| x).map(Box::new)),
                );
            }
            Cmd::LoadDetail { id, diff } => self.spawn(
                move |d, _| Detail::load(d, &id),
                move |r| Bg::Detail {
                    detail: r.and_then(|x| x).map(Box::new),
                    diff,
                },
            ),
            Cmd::PlanApply { id } => self.spawn(
                move |d, _| {
                    // The same checks as `clio apply`; nothing is written here.
                    apply::plan(d, &id, false).map(|p| Planned {
                        id: p.run.id.clone(),
                        files: p.changes.len(),
                        workspace: p.ws.display().to_string(),
                        names: p
                            .changes
                            .iter()
                            .map(|c| {
                                let mark = match c.kind {
                                    work::Kind::Modified => 'M',
                                    work::Kind::Created => '+',
                                    work::Kind::Deleted => '-',
                                };
                                format!("{mark} {}", c.rel)
                            })
                            .collect(),
                        tainted: runs::run_taint(&p.run.path),
                    })
                },
                |r| Bg::Planned(r.and_then(|x| x)),
            ),
            Cmd::Apply { id } => self.spawn(
                move |d, _| {
                    // Checked again right before writing: the original may have changed meanwhile.
                    let p = apply::plan(d, &id, false)?;
                    let n = apply::commit(&p)?;
                    Ok::<_, String>(crate::tr!(
                        "{n} archivo(s) aplicado(s). Para deshacer: u",
                        "{n} file(s) applied. To undo: u"
                    ))
                },
                |r| Bg::Done(r.and_then(|x| x)),
            ),
            Cmd::Undo { id } => self.spawn(
                move |d, _| {
                    let n = apply::undo_run(d, &id, false)?;
                    Ok::<_, String>(crate::tr!(
                        "deshecho: {} archivo(s) vuelven a como estaban",
                        "undone: {} file(s) go back as they were",
                        n.values().sum::<usize>()
                    ))
                },
                |r| Bg::Done(r.and_then(|x| x)),
            ),
        }
    }
}
