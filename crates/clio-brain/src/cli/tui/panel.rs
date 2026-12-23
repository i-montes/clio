//! What the panel shows, read from disk off the drawing: today's spend, the services, the next
//! round, the wakes, the away run, the tasks, the suggestions. Each source is read on its own: one that
//! cannot be read leaves its own field empty and the others stay.
//!
//! Text that did not come from Clio (wake names, conversation titles, service names, task and
//! suggestion titles) is kept raw here: the drawing cleans it (`sanitize::line`) and cuts it to the width.

use std::collections::BTreeMap;
use std::path::Path;

use clio_brain::pi::rpc::Usage;
use clio_toolhost::services::local_offset;
use clio_toolhost::suggest;
use clio_toolhost::wakes::{self, WakeState};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use super::super::home::Dirs;
use super::super::{away, pi, round, services, suggestions, tasks, usage};
use super::app::{App, section};
use super::theme::Theme;
use super::todo::Status;
use super::{sanitize, text};

/// The panel's data at `at_ms`. Times are local `HH:MM`, with the day when it is not today.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PanelData {
    /// What today's messages are worth, from the register, and the day's steps; `None` when the
    /// day's file is there and does not read, or nothing was read: not the zero of a day with
    /// nothing spent.
    pub today: Option<(Usage, u64)>,
    /// (name, next run).
    pub services: Vec<(String, String)>,
    pub round_next: Option<String>,
    /// Waiting ones, soonest first: (name, when, title of its conversation).
    pub wakes: Vec<(String, String, String)>,
    /// The away run working now: (why, since).
    pub away: Option<(String, String)>,
    /// Open ones, those waiting for the person first: (id, state as said, title).
    pub tasks: Vec<(String, String, String)>,
    /// Open ones: (number, title).
    pub suggestions: Vec<(u32, String)>,
    pub at_ms: i64,
    /// The titles of the waiting wakes' conversations, by run: the next read lists the sessions
    /// only for a run that is not here.
    pub titles: BTreeMap<String, String>,
}

/// The panel's data. `known`: the titles of the last read (empty on the read `Ctrl-T` asks for);
/// the sessions are listed only when a waiting wake's run is not in it.
pub fn load(d: &Dirs, now_ms: i64, known: &BTreeMap<String, String>) -> PanelData {
    let mut waiting: Vec<_> = wakes::list(&away::wakes_dir(d))
        .into_iter()
        .filter(|w| w.state == WakeState::Waiting)
        .collect();
    waiting.sort_by_key(|w| w.at_ms);
    // Listing reads every conversation's file: once, and only when a wake's title is not known.
    let listed = if waiting.iter().all(|w| known.contains_key(&w.run)) {
        vec![]
    } else {
        clio_brain::pi::sessions::list_sessions(&pi::paths(d).sessions_dir()).sessions
    };
    let titles: BTreeMap<String, String> = waiting
        .iter()
        .map(|w| {
            let title = listed
                .iter()
                .find(|s| s.id == w.run)
                .map(|s| s.title.clone())
                .or_else(|| known.get(&w.run).cloned())
                .unwrap_or_else(|| w.run.clone());
            (w.run.clone(), title)
        })
        .collect();
    let wakes = waiting
        .into_iter()
        .map(|w| {
            let title = titles[&w.run].clone();
            (w.name, when(w.at_ms, now_ms, local_offset), title)
        })
        .collect();
    PanelData {
        today: today(&d.day_file(), now_ms)
            .map(|(_, steps)| (usage::spent(d, now_ms, None).today.usage(), steps)),
        services: services::next_runs(d, now_ms)
            .into_iter()
            .map(|(n, at)| (n, when(at, now_ms, local_offset)))
            .collect(),
        round_next: round::next_ms(d, now_ms).map(|at| when(at, now_ms, local_offset)),
        wakes,
        away: away::working_now(d).map(|(why, since)| (why, when(since, now_ms, local_offset))),
        tasks: tasks::open(d)
            .into_iter()
            .map(|t| (t.id, tasks::state_word(t.state).to_owned(), t.title))
            .collect(),
        suggestions: suggest::open(&suggestions::file(d), now_ms)
            .into_iter()
            .map(|s| (s.id, s.title))
            .collect(),
        at_ms: now_ms,
        titles,
    }
}

/// Today's spend and steps: zero with no file (nothing spent yet); `None` for a file that is
/// there and does not read.
pub(crate) fn today(file: &Path, now_ms: i64) -> Option<(u64, u64)> {
    use clio_brain::control::DayBudget;
    match std::fs::read(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Ok(b) if serde_json::from_slice::<DayBudget>(&b).is_ok() => {}
        _ => return None,
    }
    Some(clio_brain::control::today(file, now_ms))
}

/// The panel's columns on a wide terminal.
pub const PANEL_W: u16 = 42;
/// From this width the panel goes beside the conversation; below it, in its place.
pub const PANEL_WIDE: u16 = 110;
/// Lines a section shows at most; then one more says how many are left.
const ROWS: usize = 8;

/// `rest` as (the chat, the panel). Only a wide terminal is cut: the panel takes `PANEL_W` columns
/// on the right. Closed or narrow, the chat keeps it all (`draw_screen` draws a narrow panel in
/// the conversation's place, so the composer stays).
pub fn split(rest: Rect, open: bool) -> (Rect, Rect) {
    if !open || rest.width < PANEL_WIDE {
        return (rest, Rect::default());
    }
    let chat = Rect {
        width: rest.width - PANEL_W,
        ..rest
    };
    let panel = Rect {
        x: rest.x + chat.width,
        width: PANEL_W,
        ..rest
    };
    (chat, panel)
}

/// The panel: a border on its left, then its sections in order, each under its title. It only
/// shows: it takes no key and no wheel. What does not fit is cut from the bottom, so the context
/// always shows.
pub fn draw(f: &mut Frame, area: Rect, app: &App) {
    let t = app.theme;
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_set(t.border())
        .border_style(t.faint());
    let inner = block.inner(area);
    f.render_widget(block, area);
    let inner = Rect {
        x: inner.x.saturating_add(1).min(inner.right()),
        width: inner.width.saturating_sub(1),
        ..inner
    };
    let w = usize::from(inner.width);
    let none = PanelData::default();
    let p = app.panel_data.as_ref().unwrap_or(&none);
    let c = &app.chat;
    let dot = t.dot();
    let plain = |s: String| (s, t.plain());

    let snap = c.snapshot(app.now_ms, app.fallback());
    let cap = app.context_cap();
    let used = snap.ctx.map_or_else(
        || format!("{} / {} tokens", t.rule(), usage::tokens(cap)),
        |u| {
            crate::tr!(
                "{} / {} tokens ({}% del tope)",
                "{} / {} tokens ({}% of cap)",
                usage::tokens(u),
                usage::tokens(cap),
                usage::percent(u, cap)
            )
        },
    );
    let context = vec![
        plain(used),
        plain(p.today.map_or_else(
            || crate::tr!("hoy {}", "today {}", dash(t)),
            |(spent, steps)| {
                crate::tr!(
                    "hoy {} {dot} {steps} pasos",
                    "today {} {dot} {steps} steps",
                    t.worth(&spent)
                )
            },
        )),
        plain(crate::tr!("sesión {}", "session {}", t.worth(&snap.spent))),
    ];

    let checklist = c
        .todo
        .iter()
        .map(|(s, txt)| {
            let (mark, style) = match s {
                Status::Done => (t.check(), t.dim()),
                Status::InProgress => (t.arrow(), t.accent()),
                Status::Pending => (t.bullet(), t.plain()),
            };
            (format!("{mark} {txt}"), style)
        })
        .collect();

    let mut background: Vec<(String, Style)> = vec![];
    if let Some((_, rows)) = &c.subagents.live {
        background.extend(rows.iter().map(|r| {
            plain(format!(
                "sub {dot} {} {dot} {}",
                r["name"].as_str().unwrap_or("?"),
                r["state"].as_str().unwrap_or("?")
            ))
        }));
    }
    if c.jobs > 0 {
        background.push(plain(crate::tr!(
            "tarea {dot} {} en curso",
            "job {dot} {} running",
            c.jobs
        )));
    }
    if let Some((why, since)) = &p.away {
        background.push(plain(crate::tr!(
            "sola {dot} {why} {dot} desde {since}",
            "away {dot} {why} {dot} since {since}"
        )));
    }
    background.extend(p.wakes.iter().map(|(name, at, title)| {
        plain(crate::tr!(
            "aviso {dot} {at} {dot} {name} {dot} {title}",
            "wake {dot} {at} {dot} {name} {dot} {title}"
        ))
    }));
    background.extend(p.services.iter().map(|(name, at)| {
        plain(crate::tr!(
            "svc {dot} {name} {dot} próximo {at}",
            "svc {dot} {name} {dot} next {at}"
        ))
    }));
    if let Some(at) = &p.round_next {
        background.push(plain(crate::tr!(
            "ronda {dot} próxima {at}",
            "round {dot} next {at}"
        )));
    }

    let a = &c.approvals;
    let mut decisions = vec![];
    if a.waiting > 0 {
        decisions.push((
            crate::tr!("{} esperando", "{} waiting", a.waiting),
            t.accent(),
        ));
    }
    decisions.extend(a.kept.iter().map(|(id, why)| {
        let why = crate::cli::pending::reason_shown(why);
        plain(format!("{id} {dot} {why}"))
    }));

    let board = p
        .tasks
        .iter()
        .map(|(id, state, title)| plain(format!("{id} {dot} {state} {dot} {title}")))
        .collect();

    let suggestions = p
        .suggestions
        .iter()
        .map(|(n, title)| plain(format!("{n} {dot} {title}")))
        .collect();

    let mut lines = vec![];
    let pick = crate::cli::words::pick;
    let last = 5;
    for (i, (title, rows)) in [
        (pick("Contexto", "Context"), context),
        (pick("Lista", "Checklist"), checklist),
        (pick("Tareas", "Tasks"), board),
        (pick("En segundo plano", "Background"), background),
        (
            pick("Decisiones que te quedan", "Decisions left to you"),
            decisions,
        ),
        (pick("Sugerencias", "Suggestions"), suggestions),
    ]
    .into_iter()
    .enumerate()
    {
        if !lines.is_empty() {
            lines.push(Line::from(""));
        }
        lines.push(section(t, title, inner.width));
        let hint = i == last && !rows.is_empty();
        lines.extend(section_rows(t, w, rows));
        if hint {
            lines.push(Line::from(Span::styled("/start N", t.dim())));
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
}

/// A section's rows, cleaned and cut to `w`: `ROWS` at most, then `+N more`; a dash for none.
fn section_rows(t: Theme, w: usize, rows: Vec<(String, Style)>) -> Vec<Line<'static>> {
    if rows.is_empty() {
        return vec![Line::from(Span::styled(dash(t), t.dim()))];
    }
    let more = rows.len().saturating_sub(ROWS);
    let mut out: Vec<Line> = rows
        .into_iter()
        .take(ROWS)
        .map(|(s, style)| {
            Line::from(Span::styled(
                text::fit(&sanitize::line(&s), w, t.ellipsis()),
                style,
            ))
        })
        .collect();
    if more > 0 {
        out.push(Line::from(Span::styled(
            crate::tr!("+{more} más", "+{more} more"),
            t.dim(),
        )));
    }
    out
}

/// What the panel says for nothing, or for what could not be read.
fn dash(t: Theme) -> &'static str {
    if t.unicode { "—" } else { "-" }
}

/// Local `HH:MM` of `ms`; another day's with its day: `tomorrow 09:00`, `Fri 09:00` within the
/// week, `12-24 09:00` further. `offset` is the local time's seconds from UTC at an instant.
fn when(ms: i64, now: i64, offset: impl Fn(i64) -> i64) -> String {
    let day = |t: i64| (t.div_euclid(1000) + offset(t)).div_euclid(86_400);
    let stamp = away::stamp(ms, i32::try_from(offset(ms)).unwrap_or(0));
    let (_, md_hm) = stamp.split_once('-').unwrap_or(("", &stamp));
    let (_, hm) = md_hm.split_once(' ').unwrap_or(("", md_hm));
    let d = day(ms);
    match d - day(now) {
        0 => hm.to_owned(),
        1 => crate::tr!("mañana {hm}", "tomorrow {hm}"),
        -1 => crate::tr!("ayer {hm}", "yesterday {hm}"),
        -6..=6 => {
            // Day 0 (1970-01-01) was a Thursday.
            let names = if crate::cli::words::lang() == crate::cli::setup::text::Lang::Es {
                ["jue", "vie", "sáb", "dom", "lun", "mar", "mié"]
            } else {
                ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"]
            };
            let i = usize::try_from(d.rem_euclid(7)).unwrap_or(0);
            format!("{} {hm}", names[i])
        }
        _ => md_hm.to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod draw_tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;

    use super::super::app::{Bg, Input, Screen};
    use super::super::tests::{assert_clean, feed, screen_text};
    use super::super::tests_gallery::{conversation, with_panel};
    use super::*;

    /// The panel alone, drawn over the whole of a `w`×`h` screen.
    fn panel_text(a: &App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, f.area(), a)).unwrap();
        let buf = t.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
            .collect()
    }

    /// The whole screen of `a`, cell by cell (a wide character takes two cells).
    fn cells(a: &App, w: u16, h: u16) -> Vec<Vec<String>> {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| super::super::app::draw(f, a)).unwrap();
        let buf = t.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_owned()).collect())
            .collect()
    }

    /// The lines under the section `title` until the next blank line.
    fn under(s: &str, title: &str) -> Vec<String> {
        s.lines()
            .skip_while(|l| !l.contains(title))
            .skip(1)
            .map(|l| l.trim_start_matches(['│', '|']).trim().to_owned())
            .take_while(|l| !l.is_empty())
            .collect()
    }

    #[test]
    fn the_panel_takes_42_columns_on_a_wide_terminal() {
        let (chat, panel) = split(Rect::new(0, 2, 140, 38), true);
        assert_eq!(chat, Rect::new(0, 2, 98, 38));
        assert_eq!(panel, Rect::new(98, 2, 42, 38));
        // Closed, or below 110 columns, nothing is cut here.
        let r = Rect::new(0, 2, 140, 38);
        assert_eq!(split(r, false), (r, Rect::default()));
        let r = Rect::new(0, 2, 109, 38);
        assert_eq!(split(r, true), (r, Rect::default()));
        let r = Rect::new(0, 2, 110, 38);
        assert_eq!(split(r, true).1.width, 42);
        // Drawn: the panel's border on column 98, below the top bar, the chat's composer left of it.
        let s = screen_text(&with_panel(), 140, 40);
        let g = cells(&with_panel(), 140, 40);
        assert!(g[2..].iter().all(|r| r[98] == "│"), "{s}");
        assert_eq!(g[38][96], "╯", "{s}");
        assert!(
            g.iter().any(|r| r[99..].concat().contains("Context")),
            "{s}"
        );
        assert!(
            g.iter().all(|r| !r[..98].concat().contains("Context")),
            "{s}"
        );
        assert!(s.contains("What weighs most"), "{s}");
        // The checklist is in the panel, not pinned over the composer too.
        assert_eq!(s.matches("move the pool size").count(), 1, "{s}");
    }

    #[test]
    fn on_a_narrow_terminal_the_panel_takes_the_conversations_place_and_the_composer_stays() {
        let s = screen_text(&with_panel(), 90, 30);
        assert!(s.contains("Context") && s.contains("Tasks"), "{s}");
        assert!(!s.contains("What weighs most"), "{s}");
        let rows: Vec<&str> = s.lines().collect();
        // The composer (its last row) and the footer stay under it.
        assert!(rows[28].trim_start().starts_with('╰'), "{s}");
        assert!(rows[27].contains("Type a message"), "{s}");
        assert!(!rows[29].trim().is_empty(), "{s}");
        // Closed, the conversation is back.
        let mut a = with_panel();
        a.panel = false;
        assert!(screen_text(&a, 90, 30).contains("What weighs most"));
    }

    // Review Focus 1: nothing panics or spills, however small.
    #[test]
    fn twenty_columns_do_not_panic() {
        for (w, h) in [(20, 10), (1, 1), (0, 0), (2, 40), (60, 1)] {
            for screen in [Screen::Chat, Screen::Sessions] {
                let mut a = with_panel();
                a.screen = screen;
                let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
                t.draw(|f| super::super::chat::draw_screen(f, f.area(), &a))
                    .unwrap();
            }
            if w > 0 && h > 0 {
                let s = panel_text(&with_panel(), w, h);
                assert!(
                    s.lines().all(|l| l.chars().count() == usize::from(w)),
                    "{s}"
                );
            }
        }
        // Too short for all: cut from the bottom, the context stays.
        let s = panel_text(&with_panel(), 42, 3);
        assert!(s.lines().next().unwrap().contains("Context"), "{s}");
        for w in [0, 1, 20, 109, 110, u16::MAX] {
            let r = Rect::new(3, 1, w, 5);
            let (c, p) = split(r, true);
            assert_eq!(c.width + p.width, r.width);
            assert!(p.width == 0 || p.right() == r.right());
        }
    }

    #[test]
    fn each_section_shows_its_lines() {
        let a = with_panel();
        let s = panel_text(&a, 42, 50);
        for want in [
            "Context",
            // The day's value, which a plan covers: not money paid.
            "today ≈$1.25 · 37 steps",
            "Checklist",
            "✓ read the config",
            "→ move the pool size",
            "• run the tests",
            "Tasks",
            "t2 · ready for you · Send the invoice",
            "Background",
            "sub · scout · running",
            "job · 2 running",
            "away · wake w3 · since 13:30",
            "wake · 13:45 · reunion · the build",
            "svc · backup · next 14:00",
            "round · next 15:00",
            "Decisions left to you",
            "a1b2 · it touches Clio's own setup",
            "1 waiting",
            "Suggestions",
            "1 · Tidy the notes",
            "/start N",
        ] {
            assert!(s.contains(want), "{want}\n{s}");
        }
        // The order of the sections.
        let at = |t: &str| s.find(t).unwrap();
        assert!(at("Context") < at("Checklist"));
        assert!(at("Checklist") < at("Tasks"));
        assert!(at("Tasks") < at("Background"));
        assert!(at("Background") < at("Decisions left to you"));
        assert!(at("Decisions left to you") < at("Suggestions"));
        // The item in progress, in the accent color.
        let mut t = Terminal::new(TestBackend::new(42, 50)).unwrap();
        t.draw(|f| draw(f, f.area(), &a)).unwrap();
        let (y, line) = s
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains("→ move"))
            .unwrap();
        let x = line.chars().position(|c| c == '→').unwrap();
        let cell = &t.backend().buffer()[(u16::try_from(x).unwrap(), u16::try_from(y).unwrap())];
        assert_eq!(cell.fg, a.theme.accent().fg.unwrap());
        // The context: used of the cap (the footer says of the window), the session's cost.
        let ctx = under(&s, "Context");
        assert!(ctx[0].ends_with("/ 200k tokens (20% of cap)"), "{ctx:?}");
        assert!(ctx.iter().any(|l| l.starts_with("session $")), "{ctx:?}");
    }

    // Review Focus 3: a section with nothing (a file that could not be read gives nothing) says
    // so with a dash, and the others are drawn.
    #[test]
    fn an_empty_section_shows_a_dash() {
        let mut a = conversation(true);
        a.panel = true;
        let s = panel_text(&a, 42, 40);
        for title in [
            "Checklist",
            "Tasks",
            "Background",
            "Decisions left to you",
            "Suggestions",
        ] {
            assert_eq!(under(&s, title), ["—"], "{title}\n{s}");
        }
        assert!(under(&s, "Context").len() >= 2, "{s}");
        // Only the suggestions could not be read: the rest is there.
        let mut a = with_panel();
        a.panel_data.as_mut().unwrap().suggestions.clear();
        let s = panel_text(&a, 42, 40);
        assert_eq!(under(&s, "Suggestions"), ["—"], "{s}");
        assert!(s.contains("wake · 13:45 · reunion"), "{s}");
        // ASCII: a hyphen.
        a.theme.unicode = false;
        let s = panel_text(&a, 42, 40);
        assert_eq!(under(&s, "Suggestions"), ["-"], "{s}");
    }

    // Nothing read yet, a worker that panicked, or a day file that does not read: a dash, not
    // the zero of a day with nothing spent.
    #[test]
    fn a_day_not_read_shows_a_dash_not_zero() {
        let mut a = with_panel();
        for data in [None, Some(PanelData::default())] {
            a.panel_data = data;
            let s = panel_text(&a, 42, 40);
            assert_eq!(under(&s, "Context")[1], "today —", "{s}");
            assert!(!s.contains("$0 · 0 steps"), "{s}");
        }
        a.panel_data = Some(PanelData {
            today: Some((Usage::default(), 0)),
            ..PanelData::default()
        });
        let s = panel_text(&a, 42, 40);
        assert_eq!(under(&s, "Context")[1], "today $0 · 0 steps", "{s}");
    }

    // Review Focus 4: a long list is cut at eight lines, the last one says how many more.
    #[test]
    fn a_long_list_ends_in_more() {
        let mut a = conversation(true);
        a.panel = true;
        a.panel_data = Some(PanelData {
            wakes: (0..12)
                .map(|i| (format!("w{i}"), "13:45".into(), "t".into()))
                .collect(),
            ..PanelData::default()
        });
        a.chat.todo = super::super::todo::from_lines(
            &(0..40).map(|i| format!("[ ] task {i}")).collect::<Vec<_>>(),
        );
        let s = panel_text(&a, 42, 60);
        let bg = under(&s, "Background");
        assert_eq!(bg.len(), 9, "{bg:?}");
        assert!(bg[..8].iter().all(|l| l.starts_with("wake · ")), "{bg:?}");
        assert_eq!(bg[8], "+4 more");
        let todo = under(&s, "Checklist");
        assert_eq!(todo.len(), 9, "{todo:?}");
        assert_eq!(todo[8], "+32 more");
    }

    #[test]
    fn outside_text_is_cleaned_and_cut() {
        let long = format!("\u{1b}[31m{}", "x".repeat(200));
        let mut a = with_panel();
        let p = a.panel_data.as_mut().unwrap();
        p.suggestions = vec![(1, long.clone())];
        p.wakes = vec![(long.clone(), "13:45".into(), long.clone())];
        p.services = vec![(long.clone(), "14:00".into())];
        p.away = Some((long.clone(), "13:30".into()));
        a.chat.approvals.kept = vec![(long.clone(), long.clone())];
        a.chat.subagents.live = Some((
            "c1".into(),
            vec![serde_json::json!({"name": long, "state": "running"})],
        ));
        let s = panel_text(&a, 42, 50);
        assert_clean(&s);
        assert!(!s.contains("[31m"), "{s}");
        let sug = under(&s, "Suggestions");
        assert_eq!(sug.len(), 2, "one line, then the hint: {sug:?}");
        assert!(
            sug[0].starts_with("1 · xxx") && sug[0].ends_with('…'),
            "{sug:?}"
        );
        for title in ["Background", "Decisions left to you"] {
            let rows = under(&s, title);
            assert!(
                rows.iter()
                    .filter(|l| l.contains("xxx"))
                    .all(|l| l.ends_with('…')),
                "{rows:?}"
            );
        }
    }

    // Review Focus 2: with the drawer open the panel waits (the drawer wins), however wide.
    #[test]
    fn the_drawer_and_the_panel_leave_the_conversation_sixteen_columns_or_the_panel_waits() {
        for w in [120, 200] {
            let mut a = with_panel();
            a.screen = Screen::Sessions;
            let s = screen_text(&a, w, 30);
            assert!(!s.contains("Decisions left to you"), "{s}");
            assert!(s.contains("What weighs most"), "{s}");
        }
    }

    // Review Focus 4: the wheel over the panel still scrolls the conversation.
    #[test]
    fn the_wheel_over_the_panel_scrolls_the_conversation() {
        let mut a = with_panel();
        for i in 0..60 {
            a.chat
                .items
                .push(super::super::chat::Item::Note(format!("nota {i}")));
        }
        let _ = screen_text(&a, 140, 30);
        let (a, _) = feed(
            a,
            vec![Input::Mouse(crossterm::event::MouseEvent {
                kind: crossterm::event::MouseEventKind::ScrollUp,
                column: 120,
                row: 10,
                modifiers: crossterm::event::KeyModifiers::NONE,
            })],
        );
        assert_eq!(a.chat.scroll.get(), 3);
    }

    // Narrow, the panel is where the conversation was: the wheel neither scrolls nor loads the
    // conversation no one sees.
    #[test]
    fn on_a_narrow_terminal_the_wheel_leaves_the_hidden_conversation_alone() {
        use crossterm::event::MouseEventKind::{ScrollDown, ScrollUp};
        let mut a = with_panel();
        for i in 0..60 {
            a.chat
                .items
                .push(super::super::chat::Item::Note(format!("nota {i}")));
        }
        let wheel = |kind| {
            Input::Mouse(crossterm::event::MouseEvent {
                kind,
                column: 40,
                row: 10,
                modifiers: crossterm::event::KeyModifiers::NONE,
            })
        };
        let _ = screen_text(&a, 90, 30);
        let (a, cmds) = feed(a, vec![wheel(ScrollUp)]);
        assert_eq!(a.chat.scroll.get(), 0);
        assert!(cmds.is_empty(), "{cmds:?}");
        a.chat.scroll.set(6);
        let (mut a, _) = feed(a, vec![wheel(ScrollDown)]);
        assert_eq!(a.chat.scroll.get(), 6);
        // Closed, the wheel is the conversation's again.
        a.panel = false;
        let _ = screen_text(&a, 90, 30);
        let (a, _) = feed(a, vec![wheel(ScrollUp)]);
        assert_eq!(a.chat.scroll.get(), 9);
    }

    // Review Focus 5: an approval's question with the panel open is drawn whole.
    #[test]
    fn a_box_over_the_open_panel_is_drawn_whole() {
        for (w, h) in [(140, 40), (90, 30), (60, 16)] {
            let mut closed = conversation(true);
            let c = super::super::approvals::one_box(
                &closed,
                vec![(
                    "a1b2".into(),
                    "«delete» rm -r /var/lib/docker/volumes/old (deletes 3 folders)".into(),
                    None,
                )],
            );
            let mut open = with_panel();
            super::super::tests_gallery::show(&mut closed, c.clone());
            super::super::tests_gallery::show(&mut open, c);
            let (c, o) = (screen_text(&closed, w, h), screen_text(&open, w, h));
            // The box, corner to corner, is the same cells with the panel open.
            let boxed = |a: &App| -> Vec<String> {
                let g = cells(a, w, h);
                let y0 = g
                    .iter()
                    .position(|r| r.concat().contains("╭ Approval"))
                    .unwrap();
                let x0 = g[y0].iter().position(|c| c == "╭").unwrap();
                let x1 = x0 + g[y0][x0..].iter().position(|c| c == "╮").unwrap();
                let y1 = y0 + g[y0..].iter().position(|r| r[x0] == "╰").unwrap();
                g[y0..=y1].iter().map(|r| r[x0..=x1].concat()).collect()
            };
            // The question under the chat is whole with the panel open or closed.
            for (a, t) in [(&closed, &c), (&open, &o)] {
                let all = boxed(a).concat();
                for want in ["a1b2", "1  Yes, run it", "No, reject it", "Esc"] {
                    assert!(all.contains(want), "{want} {w}x{h}\n{t}");
                }
            }
        }
    }

    // F6: what bypass left to the person shows until its note is written; then only the count.
    #[test]
    fn decisions_show_what_bypass_kept_until_its_note_then_only_the_count() {
        let mut a = super::super::tests_review::idle();
        a.panel = true;
        a.chat.approvals.bypass = true;
        let (mut a, _) = feed(
            a,
            vec![Input::Bg(Bg::BypassKeeps(
                "sid".into(),
                vec![("a1".into(), "it touches Clio's own setup".into())],
            ))],
        );
        a.chat.approvals.waiting = 1;
        let s = panel_text(&a, 42, 40);
        assert_eq!(
            under(&s, "Decisions left to you"),
            ["1 waiting", "a1 · it touches Clio's own setup"],
            "{s}"
        );
        let (a, _) = feed(
            a,
            vec![Input::Bg(Bg::ChatAsks(
                "sid".into(),
                vec![("a1".into(), "«control» clio grant off".into(), None)],
            ))],
        );
        assert!(a.chat.approvals.kept.is_empty());
        let s = panel_text(&a, 42, 40);
        assert_eq!(under(&s, "Decisions left to you"), ["1 waiting"], "{s}");
    }

    // With Spanish as Clio's language, why bypass left it to the person is Spanish in the panel.
    #[test]
    fn decisions_say_why_in_spanish() {
        let mut a = super::super::tests_review::idle();
        a.panel = true;
        a.chat.approvals.kept = vec![("a1".into(), clio_toolhost::grant::SUSPECT_KEPT.into())];
        crate::cli::words::here(Some(crate::cli::setup::text::Lang::Es));
        let s = panel_text(&a, 42, 40);
        crate::cli::words::here(None);
        assert!(s.contains("a1 · el juez marcó esta"), "{s}");
        assert!(!s.contains("flagged"), "{s}");
    }

    #[test]
    fn times_of_another_day_say_which_day() {
        const H: i64 = 3_600_000;
        const DAY: i64 = 24 * H;
        // 1970-01-01, a Thursday, at noon UTC.
        let now = 12 * H;
        let utc = |_| 0;
        assert_eq!(when(now + H / 2, now, utc), "12:30");
        assert_eq!(when(now + DAY, now, utc), "tomorrow 12:00");
        assert_eq!(when(now - DAY, now, utc), "yesterday 12:00");
        assert_eq!(when(now + 3 * DAY, now, utc), "Sun 12:00");
        assert_eq!(when(now - 2 * DAY, now, utc), "Tue 12:00");
        assert_eq!(when(now + 10 * DAY, now, utc), "01-11 12:00");
        // In local time: 23:30 UTC is already tomorrow one hour east.
        assert_eq!(when(23 * H + H / 2, now, |_| 3600), "tomorrow 00:30");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use clio_toolhost::suggest::{self, Suggestion};
    use clio_toolhost::wakes::{self, Wake, WakeState};
    use serde_json::json;

    use super::*;
    use crate::cli::services::tests::{approve, dirs_in, manifest};
    use crate::cli::{away, suggestions, turn_mark};

    const NOW: i64 = 1_800_000_000_000;
    const MIN: i64 = 60_000;

    fn hhmm(ms: i64) -> String {
        when(ms, NOW, clio_toolhost::services::local_offset)
    }

    fn wake(d: &Dirs, name: &str, run: &str, at_ms: i64) -> Wake {
        let w = Wake {
            id: String::new(),
            name: name.into(),
            run: run.into(),
            session: run.into(),
            at_ms,
            until_ms: None,
            note: "n".into(),
            created_ms: 0,
            chain: 0,
            from: None,
            state: WakeState::Waiting,
        };
        wakes::set(&away::wakes_dir(d), w, NOW).unwrap()
    }

    /// A conversation of Pi with this name.
    fn session(d: &Dirs, id: &str, name: &str) {
        let dir = crate::cli::pi::paths(d).sessions_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{id}.jsonl")),
            format!(
                "{}\n{}\n",
                json!({"type": "session", "id": id, "cwd": "/"}),
                json!({"type": "session_info", "name": name})
            ),
        )
        .unwrap();
    }

    fn suggest_one(d: &Dirs, title: &str) {
        let s = Suggestion {
            id: 0,
            title: title.into(),
            why: "w".into(),
            prompt: "p".into(),
            at_ms: NOW,
            run: "r1".into(),
            hidden_ms: None,
            started_ms: None,
        };
        suggest::add(&suggestions::file(d), s, NOW).unwrap();
    }

    fn running(d: &Dirs, pid: u32, start: u64) {
        let dir = d.data.join("away");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("running.json"),
            json!({"run": "r1", "why": "wake w3", "pid": pid, "pid_start": start,
                "started_ms": NOW - 5 * MIN})
            .to_string(),
        )
        .unwrap();
    }

    fn me_running(d: &Dirs) {
        let pid = std::process::id();
        running(d, pid, turn_mark::pid_start(pid).unwrap());
    }

    fn spent_today(d: &Dirs) {
        std::fs::create_dir_all(d.day_file().parent().unwrap()).unwrap();
        let day = NOW.div_euclid(86_400_000);
        std::fs::write(
            d.day_file(),
            format!(r#"{{"max_cost_micro":0,"day":{day},"spent_micro":1250000,"steps":37}}"#),
        )
        .unwrap();
    }

    #[test]
    fn nothing_on_disk_is_an_empty_panel() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        assert_eq!(
            load(&d, NOW, &BTreeMap::new()),
            PanelData {
                today: Some((Usage::default(), 0)),
                at_ms: NOW,
                ..PanelData::default()
            }
        );
    }

    // A day file that does not read is not a day with nothing spent: no number at all.
    #[test]
    fn an_unreadable_day_file_is_no_spend_not_zero() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        std::fs::create_dir_all(d.day_file().parent().unwrap()).unwrap();
        for text in ["", "}{ not json", r#"{"day":"#] {
            std::fs::write(d.day_file(), text).unwrap();
            assert_eq!(load(&d, NOW, &BTreeMap::new()).today, None, "{text:?}");
        }
        // The money is what the register says today's messages are worth, not the `$1.25` paid that
        // the day's file counts against the cap.
        spent_today(&d);
        let register = clio_brain::spend::dir(&d.data);
        std::fs::create_dir_all(&register).unwrap();
        let line = serde_json::json!({"at": NOW, "src": "chat", "run": "r", "provider": "claude",
            "model": "m", "in": 1, "out": 1, "cr": 0, "cw": 0, "value": 2_000_000, "paid": 0});
        let month = &clio_core::utc_stamp(NOW / 1000)[..7];
        std::fs::write(register.join(format!("{month}.jsonl")), line.to_string()).unwrap();
        let (spent, steps) = load(&d, NOW, &BTreeMap::new()).today.unwrap();
        assert_eq!((usage::worth(&spent).as_str(), steps), ("≈$2.00", 37));
    }

    // Listing reads every conversation's file: a refresh that knows its wakes' titles does not.
    #[test]
    fn a_refresh_with_known_titles_does_not_list_the_sessions() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        session(&d, "r1", "on disk");
        session(&d, "r2", "second");
        wake(&d, "a", "r1", NOW + 10 * MIN);
        let known = BTreeMap::from([("r1".to_owned(), "known".to_owned())]);
        let p = load(&d, NOW, &known);
        assert_eq!(p.wakes[0].2, "known");
        assert_eq!(p.titles, known);
        // Ctrl-T's read knows nothing: it lists.
        let p = load(&d, NOW, &BTreeMap::new());
        assert_eq!(p.wakes[0].2, "on disk");
        // A wake whose run is not known: listed, and what the list says wins.
        wake(&d, "b", "r2", NOW + 20 * MIN);
        let p = load(&d, NOW, &known);
        let titles: Vec<_> = p.wakes.iter().map(|w| w.2.as_str()).collect();
        assert_eq!(titles, ["on disk", "second"]);
        // A run Pi does not list is kept by its id, so the next refresh does not list for it.
        wake(&d, "c", "r9", NOW + 30 * MIN);
        let p = load(&d, NOW, &BTreeMap::new());
        assert_eq!(p.titles.get("r9").map(String::as_str), Some("r9"));
        assert_eq!(p.titles.len(), 3);
    }

    #[test]
    fn load_reads_each_source() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        spent_today(&d);
        session(&d, "r1", "the build");
        wake(&d, "check-build", "r1", NOW + 90 * MIN);
        suggest_one(&d, "Tidy the notes");
        me_running(&d);
        approve(&d, &manifest("hourly", "true"), &[]);
        // S-89: the open tasks, what waits for the person first; a closed one is not shown.
        {
            use clio_toolhost::tasks::{self as board, By, Task, TaskState};
            let root = crate::cli::tasks::dir(&d);
            for (title, state) in [
                ("Pay the rent", TaskState::Trabajando),
                ("Send the invoice", TaskState::ListoParaTi),
                ("Old", TaskState::Trabajando),
            ] {
                board::add(&root, Task::new(title, "r1", state, By::Person), NOW).unwrap();
            }
            board::close(&root, "t4", "done", NOW).unwrap();
        }
        let p = load(&d, NOW, &BTreeMap::new());
        // (The service approved above made a task of its own, resolved.)
        assert_eq!(
            p.tasks[0],
            (
                "t3".into(),
                "ready for you".into(),
                "Send the invoice".into()
            )
        );
        let titles: Vec<_> = p.tasks.iter().map(|t| t.2.as_str()).collect();
        assert!(
            titles.contains(&"Pay the rent") && !titles.contains(&"Old"),
            "{titles:?}"
        );
        assert_eq!(p.today, Some((Usage::default(), 37)));
        assert_eq!(
            p.wakes,
            [(
                "check-build".into(),
                hhmm(NOW + 90 * MIN),
                "the build".into()
            )]
        );
        assert_eq!(p.suggestions, [(1, "Tidy the notes".to_owned())]);
        assert_eq!(p.away, Some(("wake w3".into(), hhmm(NOW - 5 * MIN))));
        assert_eq!(p.services, [("hourly".into(), hhmm(NOW))]);
        assert_eq!(p.at_ms, NOW);
    }

    #[test]
    fn a_time_of_another_day_says_the_day() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        wake(&d, "standup", "r1", NOW + 24 * 60 * MIN);
        let p = load(&d, NOW, &BTreeMap::new());
        assert!(p.wakes[0].1.starts_with("tomorrow "), "{:?}", p.wakes);
    }

    #[test]
    fn the_round_is_there_when_rounds_are_on() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        // No config: nothing is read from one, no round is told.
        assert_eq!(load(&d, NOW, &BTreeMap::new()).round_next, None);
        let mut cfg = crate::cli::home::Config::default_with(vec!["pi".into()]);
        cfg.round.every_hours = 8;
        cfg.round.quiet = String::new();
        std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(load(&d, NOW, &BTreeMap::new()).round_next, Some(hhmm(NOW)));
    }

    #[test]
    fn a_broken_file_empties_only_its_own_section() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        wake(&d, "check-build", "r1", NOW + 90 * MIN);
        suggest_one(&d, "Tidy the notes");
        spent_today(&d);
        std::fs::write(suggestions::file(&d), "}{ not json").unwrap();
        let p = load(&d, NOW, &BTreeMap::new());
        assert!(p.suggestions.is_empty());
        assert_eq!(p.wakes.len(), 1);
        assert_eq!(p.today, Some((Usage::default(), 37)));
    }

    #[test]
    fn a_half_written_or_empty_running_file_shows_no_away_run_and_nothing_else_goes() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        wake(&d, "check-build", "r1", NOW + 90 * MIN);
        suggest_one(&d, "Tidy the notes");
        let file = d.data.join("away").join("running.json");
        for text in ["", r#"{"run":"r1","why":"wa"#, "[]"] {
            std::fs::create_dir_all(d.data.join("away")).unwrap();
            std::fs::write(&file, text).unwrap();
            let p = load(&d, NOW, &BTreeMap::new());
            assert_eq!(p.away, None, "{text:?}");
            assert_eq!((p.wakes.len(), p.suggestions.len()), (1, 1), "{text:?}");
        }
        // A run whose process is gone (a crash left the file): not shown as working.
        running(&d, std::process::id(), 1);
        assert_eq!(load(&d, NOW, &BTreeMap::new()).away, None);
    }

    #[test]
    fn a_broken_wake_file_leaves_out_that_wake_only() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        wake(&d, "first", "r1", NOW + 10 * MIN);
        wake(&d, "second", "r1", NOW + 20 * MIN);
        std::fs::write(away::wakes_dir(&d).join("w1.json"), "{\"id\":\"w1\",").unwrap();
        suggest_one(&d, "Tidy the notes");
        let p = load(&d, NOW, &BTreeMap::new());
        let names: Vec<_> = p.wakes.iter().map(|w| w.0.as_str()).collect();
        assert_eq!(names, ["second"]);
        assert_eq!(p.suggestions.len(), 1);
    }

    #[test]
    fn wakes_come_soonest_first_and_only_those_waiting() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        session(&d, "r1", "the build");
        wake(&d, "late", "r1", NOW + 300 * MIN);
        wake(&d, "soon", "r2", NOW + 5 * MIN);
        wake(&d, "mid", "r1", NOW + 60 * MIN);
        let gone = wake(&d, "cancelled", "r1", NOW + 2 * MIN);
        let fired = wake(&d, "fired", "r1", NOW + 3 * MIN);
        wakes::cancel(&away::wakes_dir(&d), &gone.id).unwrap();
        wakes::settle(
            &away::wakes_dir(&d),
            &fired.id,
            WakeState::Fired { at_ms: NOW },
        )
        .unwrap();
        let p = load(&d, NOW, &BTreeMap::new());
        let rows: Vec<_> = p
            .wakes
            .iter()
            .map(|w| (w.0.as_str(), w.2.as_str()))
            .collect();
        // A conversation Pi does not list shows by its id.
        assert_eq!(
            rows,
            [("soon", "r2"), ("mid", "the build"), ("late", "the build")]
        );
    }

    #[test]
    fn outside_text_is_kept_raw_for_the_drawing_to_clean() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        session(&d, "r1", "a title");
        suggest_one(&d, "Tidy \u{1b}[31mthe\u{1b}[0m notes");
        // `wakes::set` refuses such a name: one written by hand is still read as it is.
        let mut w = wake(&d, "check-build", "r1", NOW + 10 * MIN);
        w.name = "check\u{1b}[31m-build".into();
        std::fs::write(
            away::wakes_dir(&d).join(format!("{}.json", w.id)),
            serde_json::to_string(&w).unwrap(),
        )
        .unwrap();
        approve(&d, &manifest("hourly", "true"), &[]);
        let p = load(&d, NOW, &BTreeMap::new());
        assert!(p.suggestions[0].1.contains('\u{1b}'));
        assert!(p.wakes[0].0.contains('\u{1b}'), "{:?}", p.wakes);
        // A service's name is read only when it is a valid name, and then as it is.
        assert_eq!(p.services[0].0, "hourly");
    }
}
