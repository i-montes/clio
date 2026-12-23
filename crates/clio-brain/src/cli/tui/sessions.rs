//! The drawer (the Pi harness). In host mode it is the channels (S-90): `principal`, the other
//! channels, "new channel", the archived ones and the loose sessions (those no channel goes on
//! in) folded behind a row each. In copy mode it is "new session" and the sessions. Hidden while
//! the chat has the keys (`Screen::Chat`); Ctrl-S opens it on the left, with the keys
//! (`Screen::Sessions`), and the chat stays in sight beside it.

use std::cell::Cell;

use crossterm::event::{KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use super::app::{App, Cmd, OpenTarget, Screen, clean};
use super::chat::{Chat, Item};
use super::keys::{Act, Ctx, lookup};
use super::text;
use crate::cli::chat::{Row, RowKind};

#[derive(Default)]
pub struct Sessions {
    pub rows: Vec<Row>,
    /// The entry chosen (`entries`).
    pub sel: usize,
    pub loading: bool,
    /// The archived channels and the loose sessions are shown (each folds behind its row).
    pub archived: bool,
    pub loose: bool,
    /// Where the last draw put the drawer (empty when hidden) and the chat beside it, and the
    /// drawer's rows: (y of the first, the first entry shown, entries shown, rows per entry).
    pub area: Cell<Rect>,
    pub chat_area: Cell<Rect>,
    pub list_at: Cell<(u16, usize, usize, u16)>,
}

/// One entry of the drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// "+ new session" (copy mode).
    NewSession,
    /// `rows[i]`.
    Row(usize),
    /// "+ new channel".
    NewChannel,
    /// "archived (n)", which shows or hides them.
    Archived(usize),
    /// "loose sessions (n)", which shows or hides them.
    Loose(usize),
}

/// Terminals narrower than this give the open drawer their whole width.
pub const WIDE: u16 = 80;
/// The drawer's width.
pub const DRAWER_W: u16 = 38;

impl Sessions {
    /// What the drawer shows, in order: in host mode the channels, "new channel", then the
    /// archived channels and the loose sessions, each behind its row; in copy mode "new session"
    /// and every session.
    pub fn entries(&self, host: bool) -> Vec<Entry> {
        let of = |pick: &dyn Fn(RowKind) -> bool| {
            (0..self.rows.len())
                .filter(|i| pick(self.rows[*i].kind))
                .map(Entry::Row)
                .collect::<Vec<_>>()
        };
        if !host {
            // A channel not opened yet would open in host mode: not from here.
            let mut v = vec![Entry::NewSession];
            v.extend(of(&|k| k != RowKind::Archived).into_iter().filter(
                |e| !matches!(e, Entry::Row(i) if self.rows[*i].reference.starts_with(crate::cli::chat::local::CHANNEL_REF)),
            ));
            return v;
        }
        let mut v = of(&|k| k == RowKind::Channel);
        v.push(Entry::NewChannel);
        for (rows, open, fold) in [
            (
                of(&|k| k == RowKind::Archived),
                self.archived,
                Entry::Archived as fn(usize) -> Entry,
            ),
            (
                of(&|k| matches!(k, RowKind::Session | RowKind::Remote)),
                self.loose,
                Entry::Loose,
            ),
        ] {
            if !rows.is_empty() {
                v.push(fold(rows.len()));
                if open {
                    v.extend(rows);
                }
            }
        }
        v
    }

    pub fn set(&mut self, rows: Vec<Row>) {
        self.rows = rows;
        self.loading = false;
        // Clamped where it is used too: how many entries there are depends on the mode.
        self.sel = self.sel.min(self.rows.len() + 3);
    }

    /// The entry chosen, within what is shown.
    pub fn entry(&self, host: bool) -> Entry {
        let e = self.entries(host);
        e[self.sel.min(e.len() - 1)]
    }

    pub fn selected(&self, host: bool) -> Option<&Row> {
        match self.entry(host) {
            Entry::Row(i) => self.rows.get(i),
            _ => None,
        }
    }
}

/// A new session in the chat. Nothing is created yet: the run and Pi start with its first
/// message (`chat::send`), so opening Clio leaves nothing on disk. In host mode it is a new
/// session of the open channel (S-90): what is on screen stays, under a thin line.
pub(super) fn open_new(app: &mut App) -> Vec<Cmd> {
    if app.chat.is_draft() {
        app.screen = Screen::Chat;
        return vec![];
    }
    if app.busy() {
        return vec![];
    }
    let old = std::mem::replace(&mut app.chat, Chat::draft(app.now_ms));
    if app.host {
        let c = &mut app.chat;
        c.channel = old.channel;
        // Its earlier pages stay in the old session's file, reached by opening the channel again.
        c.items = old.items;
        if c.items.first() == Some(&Item::Note(super::chat::earlier_note().into())) {
            c.items.remove(0);
        }
        c.items
            .push(Item::Note(super::chat::new_session_note().into()));
    }
    app.screen = Screen::Chat;
    vec![Cmd::ChatClose]
}

/// The person began a new conversation of this channel on the page, leaving `run`: `/new` here too.
/// Its session opens at once, so this chat still runs the channel and shows what the page sends
/// next. The screen and what is typed stay as they are.
pub(super) fn new_from_page(app: &mut App, run: &str) -> Vec<Cmd> {
    // Something began since the look: the next one finds it again.
    if app.chat.session_id != run || super::app::chat_waits(app) {
        return vec![];
    }
    let (screen, c) = (app.screen, &mut app.chat);
    let typed = std::mem::take(&mut c.input);
    let (cursor, images) = (c.cursor, std::mem::take(&mut c.images));
    let suggestion = c.suggestion.take();
    let mut cmds = open_new(app);
    app.screen = screen;
    let c = &mut app.chat;
    (c.input, c.cursor, c.images, c.suggestion) = (typed, cursor, images, suggestion);
    cmds.push(super::chat::open_draft(app));
    cmds
}

/// The person names a new channel herself: `/canal nuevo ` in the message line.
fn ask_new_channel(app: &mut App) -> Vec<Cmd> {
    // As any change of conversation, it waits (`busy` says why).
    if app.busy() {
        return vec![];
    }
    in_composer(app, "/canal nuevo ".into())
}

/// `text` in the message line, to finish and send; a message already typed there is kept.
fn in_composer(app: &mut App, text: String) -> Vec<Cmd> {
    if !app.chat.input.trim().is_empty() {
        app.flash = Some(
            crate::cli::words::pick(
                "hay un mensaje escrito: envíalo o bórralo primero",
                "a message is typed: send or clear it first",
            )
            .into(),
        );
        return vec![];
    }
    app.chat.set_input(text);
    app.flash = Some(
        crate::cli::words::pick(
            "un nombre con espacios va entre comillas; el propósito, una línea",
            "a name with spaces goes in quotes; the purpose, one line",
        )
        .into(),
    );
    app.screen = Screen::Chat;
    vec![]
}

/// The key of the channel row `row` (`principal` is never changed: none).
fn changeable(row: &Row) -> Option<String> {
    (matches!(row.kind, RowKind::Channel | RowKind::Archived)
        && clio_toolhost::channels::valid_name(&row.detail)
        && row.detail != clio_toolhost::channels::MAIN)
        .then(|| row.detail.clone())
}

/// `clio` with no arguments: the last conversation of this mode and place, opened the way the
/// drawer opens one (its history from its file, then Pi); with none, or if it fails, a draft.
pub fn resume(app: &mut App) -> Vec<Cmd> {
    app.chat_seq += 1;
    app.chat = Chat::opening(app.chat_seq, app.now_ms);
    app.chat.resume = true;
    vec![Cmd::ChatOpen {
        seq: app.chat_seq,
        target: OpenTarget::Last {
            project: app.cwd.clone(),
        },
    }]
}

/// Channel `key` in the chat (`/canal`, `clio --canal`, the drawer; S-90): its current session,
/// or its first.
pub fn open_channel(app: &mut App, key: &str) -> Vec<Cmd> {
    if app.busy() {
        return vec![];
    }
    app.chat_seq += 1;
    app.chat = Chat::opening(app.chat_seq, app.now_ms);
    app.chat.title = format!("#{key}");
    // Until it is open (then its run says which channel it is, by key and name).
    app.chat.channel = Some((key.into(), key.into()));
    app.screen = Screen::Chat;
    vec![Cmd::ChatOpen {
        seq: app.chat_seq,
        target: OpenTarget::Channel { key: key.into() },
    }]
}

/// The entry of the session open in the chat: found by its id in Pi's file name
/// (`<time>_<id>.jsonl`); while it is a draft or not listed yet, its channel's (host mode) or
/// "new session"; none while one is still opening, or while its row is folded away.
pub fn open_pos(app: &App) -> Option<usize> {
    let c = &app.chat;
    let s = &app.sessions;
    let entries = s.entries(app.host);
    let at = |e: Entry| entries.iter().position(|x| *x == e);
    let unlisted = || match &c.channel {
        Some((key, _)) if app.host => s
            .rows
            .iter()
            .position(|r| {
                matches!(r.kind, RowKind::Channel | RowKind::Archived) && r.detail == *key
            })
            .and_then(|i| at(Entry::Row(i))),
        _ => at(Entry::NewSession),
    };
    if c.session_id.is_empty() {
        return if c.is_draft() { unlisted() } else { None };
    }
    let tail = format!("_{}.jsonl", c.session_id);
    match s.rows.iter().position(|r| r.reference.ends_with(&tail)) {
        Some(i) => at(Entry::Row(i)),
        None => unlisted(),
    }
}

fn open_selected(app: &mut App) -> Vec<Cmd> {
    let host = app.host;
    app.sessions.sel = app.sessions.sel.min(app.sessions.entries(host).len() - 1);
    match app.sessions.entry(host) {
        Entry::NewSession => return open_new(app),
        Entry::NewChannel => return ask_new_channel(app),
        Entry::Archived(_) => {
            app.sessions.archived = !app.sessions.archived;
            return vec![];
        }
        Entry::Loose(_) => {
            app.sessions.loose = !app.sessions.loose;
            return vec![];
        }
        Entry::Row(_) => {}
    }
    let Some((reference, title, unavailable)) = app
        .sessions
        .selected(host)
        .map(|r| (r.reference.clone(), r.title.clone(), r.unavailable.clone()))
    else {
        return vec![];
    };
    if let Some(why) = unavailable {
        app.notice = Some(why);
        return vec![];
    }
    // A chat whose Pi is gone (`Chat::failed`) opens again from its own row.
    let dead = app.chat.failed.is_some();
    if open_pos(app) == Some(app.sessions.sel) && !dead {
        app.screen = Screen::Chat;
        return vec![];
    }
    if app.busy() {
        return vec![];
    }
    // A channel not opened yet: its first session (S-90).
    if let Some(key) = reference.strip_prefix(crate::cli::chat::local::CHANNEL_REF) {
        return open_channel(app, key);
    }
    // What its composer holds (a message given back) comes with it.
    let typed = if dead && open_pos(app) == Some(app.sessions.sel) {
        std::mem::take(&mut app.chat.input)
    } else {
        String::new()
    };
    app.chat_seq += 1;
    app.chat = Chat::opening(app.chat_seq, app.now_ms);
    app.chat.set_input(typed);
    app.chat.title = title;
    app.chat.file = Some(reference.clone());
    app.screen = Screen::Chat;
    vec![Cmd::ChatOpen {
        seq: app.chat_seq,
        target: OpenTarget::Existing { reference },
    }]
}

pub fn key(app: &mut App, k: &KeyEvent) -> Vec<Cmd> {
    let host = app.host;
    let last = app.sessions.entries(host).len() - 1;
    app.sessions.sel = app.sessions.sel.min(last);
    let Some(act) = lookup(Ctx::Sessions, k) else {
        return vec![];
    };
    match act {
        Act::Quit if !app.busy_to_quit() => app.quit = true,
        Act::Back | Act::Sessions => app.screen = Screen::Chat,
        Act::Down => app.sessions.sel = (app.sessions.sel + 1).min(last),
        Act::Up => app.sessions.sel = app.sessions.sel.saturating_sub(1),
        Act::Top => app.sessions.sel = 0,
        Act::Bottom => app.sessions.sel = last,
        Act::New if host => return ask_new_channel(app),
        Act::New => return open_new(app),
        Act::Open => return open_selected(app),
        // A channel's name, and whether it is archived, are the person's to change (S-90);
        // principal's never.
        Act::Rename | Act::Archive => {
            let row = app.sessions.selected(host);
            match row.and_then(changeable) {
                Some(key) if act == Act::Rename => {
                    return in_composer(app, format!("/canal renombrar {key} "));
                }
                Some(key) => {
                    let op = if row.is_some_and(|r| r.kind == RowKind::Archived) {
                        "desarchivar"
                    } else {
                        "archivar"
                    };
                    return vec![Cmd::ChannelAct(format!("{op} {key}"))];
                }
                None => {
                    app.flash = Some(
                        crate::cli::words::pick(
                            "elige un canal (principal no cambia)",
                            "pick a channel (principal does not change)",
                        )
                        .into(),
                    );
                }
            }
        }
        Act::Refresh => {
            app.sessions.loading = true;
            return vec![Cmd::LoadSessions];
        }
        Act::Doctor => {
            app.screen = Screen::Doctor;
            app.doctor.loading = true;
            return vec![Cmd::RunDoctor];
        }
        Act::Memory => return super::memory::opened(app),
        // Its question would come over the chat's own (a set-aside action) while it works.
        Act::Delete if app.busy() => {}
        Act::Delete => match app.sessions.selected(host) {
            // Deleting a channel takes all its sessions: only the person, by name (S-90).
            Some(row) if matches!(row.kind, RowKind::Channel | RowKind::Archived) => {
                app.flash = Some(match changeable(row) {
                    Some(key) => crate::tr!(
                        "un canal se borra entero, en una terminal: `clio channels delete {key} --yes`",
                        "a channel is deleted whole, in a terminal: `clio channels delete {key} --yes`"
                    ),
                    None => crate::cli::words::pick(
                        "principal es tu conversación principal: no se borra",
                        "principal is your main conversation: it is not deleted",
                    )
                    .into(),
                });
            }
            Some(_) if open_pos(app) == Some(app.sessions.sel) => {
                app.flash = Some(
                    crate::cli::words::pick(
                        "esa sesión está abierta: abre otra antes de borrarla",
                        "that session is open: open another before deleting it",
                    )
                    .into(),
                );
            }
            Some(row) => {
                return vec![Cmd::PlanSessionDelete {
                    reference: row.reference.clone(),
                }];
            }
            None => {
                app.flash = Some(
                    crate::cli::words::pick(
                        "elige una sesión para borrarla",
                        "pick a session to delete it",
                    )
                    .into(),
                );
            }
        },
        Act::Help => app.open_help(),
        _ => {}
    }
    vec![]
}

/// `5 min ago`, `2 h ago`, `3 d ago`.
pub fn ago(now_ms: i64, then_ms: i64) -> String {
    let s = (now_ms - then_ms).max(0) / 1000;
    match s {
        0..=59 => crate::cli::words::pick("ahora", "now").into(),
        60..=3599 => crate::tr!("hace {} min", "{} min ago", s / 60),
        3600..=86_399 => crate::tr!("hace {} h", "{} h ago", s / 3600),
        _ => crate::tr!("hace {} d", "{} d ago", s / 86_400),
    }
}

/// The second line of a row: how long ago and how many messages (the delete dialog shows it too).
pub fn age_and_count(r: &Row, now_ms: i64, dot: &str) -> String {
    let mut when = r.last_ms.map_or_else(String::new, |ms| ago(now_ms, ms));
    if r.messages > 0 {
        if !when.is_empty() {
            when.push_str(&format!(" {dot} "));
        }
        when.push_str(&format!("{} msgs", r.messages));
    }
    when
}

/// A click on a row opens it (as Enter), a click outside the open drawer closes it, and the wheel
/// scrolls the pane under the pointer. `step` never lets a click reach a question or a message.
pub fn mouse(app: &mut App, m: &MouseEvent) -> Vec<Cmd> {
    let at = Position::new(m.column, m.row);
    let side = app.screen == Screen::Sessions && app.sessions.area.get().contains(at);
    let last = app.sessions.entries(app.host).len() - 1;
    // A click on a row of the slash menu runs it; elsewhere it closes the menu.
    if app.screen == Screen::Chat
        && app.chat.menu.is_some()
        && m.kind == MouseEventKind::Down(MouseButton::Left)
    {
        return super::commands::click(app, m.column, m.row).unwrap_or_else(|| {
            app.chat.menu = None;
            vec![]
        });
    }
    match m.kind {
        MouseEventKind::Down(MouseButton::Left) if side => {
            let (y, first, shown, per) = app.sessions.list_at.get();
            if let Some(i) = m.row.checked_sub(y)
                && i % per < 2
                && usize::from(i / per) < shown
            {
                app.sessions.sel = (first + usize::from(i / per)).min(last);
                return open_selected(app);
            }
        }
        MouseEventKind::Down(MouseButton::Left) if app.screen == Screen::Sessions => {
            app.screen = Screen::Chat;
        }
        MouseEventKind::ScrollUp if side => app.sessions.sel = app.sessions.sel.saturating_sub(1),
        MouseEventKind::ScrollDown if side => app.sessions.sel = (app.sessions.sel + 1).min(last),
        MouseEventKind::ScrollUp if app.sessions.chat_area.get().contains(at) => {
            app.chat.scroll_by(3);
            return super::chat::earlier(app);
        }
        MouseEventKind::ScrollDown if app.sessions.chat_area.get().contains(at) => {
            app.chat.scroll_by(-3);
        }
        _ => {}
    }
    vec![]
}

/// The drawer: a box with its entries (`Sessions::entries`), two rows each (the title, and when
/// and how long), the selection across the width, the open one marked; at its foot the keys of
/// the entry chosen, or the last flash.
pub fn draw_drawer(f: &mut Frame, area: Rect, app: &App) {
    let t = app.theme;
    let s = &app.sessions;
    let pick = crate::cli::words::pick;
    let name = if app.host {
        pick(" canales ", " channels ")
    } else {
        pick(" sesiones ", " sessions ")
    };
    let block = Block::new()
        .borders(Borders::ALL)
        .border_set(t.border())
        .border_style(t.accent_line())
        .title(Span::styled(name, t.bold()));
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height < 3 || inner.width < 8 {
        return;
    }
    let w = usize::from(inner.width);
    let list_h = inner.height - 2;
    let entries = s.entries(app.host);
    let sel = s.sel.min(entries.len() - 1);
    // Two rows an entry, and a blank one between entries when they all fit with it.
    let all = u16::try_from(entries.len()).unwrap_or(u16::MAX);
    let per: u16 = if all.saturating_mul(3).saturating_sub(1) <= list_h {
        3
    } else {
        2
    };
    let fits = usize::from(list_h.saturating_add(per - 2) / per).max(1);
    let skip = (sel + 1).saturating_sub(fits);
    let shown = fits.min(entries.len() - skip);
    s.list_at.set((inner.y, skip, shown, per));
    let now = crate::cli::now_ms();
    let open = open_pos(app);
    let mut lines: Vec<Line> = Vec::new();
    for (pos, entry) in entries.iter().enumerate().skip(skip).take(shown) {
        if pos > skip && per == 3 {
            lines.push(Line::from(""));
        }
        let fold = |n: usize, what: (&'static str, &'static str), open: bool| {
            (
                crate::tr!("{} ({n})", "{} ({n})", pick(what.0, what.1)),
                t.dim(),
                if open {
                    pick("Enter: ocultar", "Enter: hide")
                } else {
                    pick("Enter: mostrar", "Enter: show")
                }
                .to_owned(),
                t.dim(),
            )
        };
        let (title, title_style, under, under_style) = match *entry {
            Entry::NewSession => (
                crate::tr!("+ sesión nueva", "+ new session"),
                t.bold(),
                crate::tr!(
                    "en una copia de {}",
                    "in a copy of {}",
                    clean(&folder_of_cwd(&app.cwd))
                ),
                t.dim(),
            ),
            Entry::NewChannel => (
                crate::tr!("+ canal nuevo", "+ new channel"),
                t.bold(),
                pick("un nombre y su propósito", "a name and its purpose").to_owned(),
                t.dim(),
            ),
            Entry::Archived(n) => fold(n, ("archivados", "archived"), s.archived),
            Entry::Loose(n) => fold(n, ("sesiones sueltas", "loose sessions"), s.loose),
            Entry::Row(i) => {
                let r = &s.rows[i];
                match (&r.kind, &r.unavailable) {
                    (RowKind::Remote, why) => (
                        clean(&r.title),
                        t.warn(),
                        why.as_deref().map_or_else(String::new, clean),
                        t.warn(),
                    ),
                    (_, Some(why)) => (clean(&r.title), t.plain(), clean(why), t.warn()),
                    // A channel with no session yet.
                    (_, None) if r.last_ms.is_none() && r.kind != RowKind::Session => (
                        clean(&r.title),
                        t.plain(),
                        pick("sin abrir", "not opened yet").to_owned(),
                        t.dim(),
                    ),
                    (RowKind::Archived, None) => (
                        clean(&r.title),
                        t.dim(),
                        age_and_count(r, now, t.dot()),
                        t.dim(),
                    ),
                    _ => (
                        clean(&r.title),
                        t.plain(),
                        age_and_count(r, now, t.dot()),
                        t.dim(),
                    ),
                }
            }
        };
        let mark = if open == Some(pos) {
            Span::styled(format!("{} ", t.open_mark()), t.accent_line())
        } else {
            Span::raw("  ")
        };
        let room = w.saturating_sub(4);
        let row1 = text::fit(&title, room, t.ellipsis());
        let row2 = text::fit(&under, room, t.ellipsis());
        let selected = pos == sel;
        let pad = |r: &str| " ".repeat(room.saturating_sub(text::width(r)) + 1);
        if selected {
            let sel = t.selection();
            let mark = Span::styled(mark.content.clone(), sel);
            lines.push(Line::from(vec![
                Span::styled(" ", sel),
                mark,
                Span::styled(format!("{row1}{}", pad(&row1)), sel),
            ]));
            lines.push(Line::from(Span::styled(
                format!("   {row2}{}", pad(&row2)),
                sel,
            )));
        } else {
            // A channel's `#` in its colour, when it has one.
            let color = match entry {
                Entry::Row(i) => s.rows[*i].color.as_deref(),
                _ => None,
            };
            let mut spans = vec![Span::raw(" "), mark];
            match (color, row1.strip_prefix('#')) {
                (Some(c), Some(rest)) => {
                    spans.push(Span::styled("#", title_style.patch(t.channel(c))));
                    spans.push(Span::styled(rest.to_owned(), title_style));
                }
                _ => spans.push(Span::styled(row1, title_style)),
            }
            lines.push(Line::from(spans));
            lines.push(Line::from(vec![
                Span::raw("   "),
                Span::styled(row2, under_style),
            ]));
        }
    }
    if s.loading && s.rows.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled("   loading…", t.dim())));
    }
    f.render_widget(
        Paragraph::new(lines),
        Rect {
            height: list_h,
            ..inner
        },
    );
    // The foot: a flash (why something cannot be done now) or the keys.
    let foot = match &app.flash {
        Some(m) => Line::from(Span::styled(
            text::fit(&format!(" {}", clean(m)), w, t.ellipsis()),
            t.accent_line(),
        )),
        None => {
            let d = format!(" {} ", t.dot());
            let chosen = match entries[sel] {
                Entry::Row(i) => Some(&s.rows[i]),
                _ => None,
            };
            let keys: &[(&str, &str, &str)] = match chosen {
                // A channel's own keys (S-90): its name, the archive, how it is deleted.
                Some(r) if changeable(r).is_some() && r.kind == RowKind::Archived => &[
                    ("e", "renombrar", "rename"),
                    ("a", "desarchivar", "unarchive"),
                    ("x", "borrar", "delete"),
                ],
                Some(r) if changeable(r).is_some() => &[
                    ("e", "renombrar", "rename"),
                    ("a", "archivar", "archive"),
                    ("x", "borrar", "delete"),
                ],
                _ if app.host => &[
                    ("Enter", "abrir", "open"),
                    ("n", "canal nuevo", "new channel"),
                ],
                _ => &[
                    ("Enter", "abrir", "open"),
                    ("n", "nueva", "new"),
                    ("x", "borrar", "delete"),
                ],
            };
            let mut spans = vec![Span::raw(" ")];
            for (i, (k, es, en)) in keys.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::styled(d.clone(), t.dim()));
                }
                spans.push(Span::styled(*k, t.key()));
                spans.push(Span::styled(format!(" {}", pick(es, en)), t.dim()));
            }
            Line::from(spans)
        }
    };
    f.render_widget(
        Paragraph::new(foot),
        Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
    );
}

fn folder_of_cwd(cwd: &str) -> String {
    std::path::Path::new(cwd)
        .file_name()
        .map_or_else(|| cwd.to_owned(), |n| n.to_string_lossy().into_owned())
}
