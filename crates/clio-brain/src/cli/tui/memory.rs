//! The Memory screen (`m` from the home): what is waiting for a person (quarantine, procedures
//! to approve) and what was remembered lately. `/` filters, `p` approves, `a` archives, both
//! after a question. Every text here comes from the memory file and is sanitized before it is
//! drawn. No boxes, like the rest.

use clio_brain::memory_link::{EmbedModel, MemoryLink, kind_label, origin_label, state_label};
use clio_memory::State;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::app::{Action, App, Cmd, Confirm, Screen, clean, plural, section};
use super::keys::{Act, Ctx, lookup};
use super::sanitize;
use crate::cli::home::Dirs;
use crate::cli::words::pick;

/// One memory as the screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MRow {
    pub id: i64,
    pub kind: String,
    pub state: State,
    pub origin: String,
    pub actor: String,
    pub content: String,
    pub source: Option<String>,
    /// Where it lives: `personal`, `project X`, `lesson from X` (empty when it does not say).
    pub place: String,
    pub title: Option<String>,
}

/// What the worker found in the memory file.
#[derive(Debug, Clone, Default)]
pub struct MemoryData {
    /// Waiting for a person, newest first.
    pub pending: Vec<MRow>,
    /// Active, newest first.
    pub recent: Vec<MRow>,
    pub archived: u64,
    /// Active, all of them (the list shows the newest only).
    pub active: u64,
    /// Active, but past their review cycle (decisions, configuration…).
    pub due: usize,
    /// About the embedding model, when it is not in use.
    pub note: Option<String>,
    /// The file does not exist yet.
    pub missing: bool,
}

impl MemoryData {
    /// Reads the file read-only. An error comes back as text for the screen.
    pub fn load(dirs: &Dirs) -> Result<Self, String> {
        // Listing needs no embeddings: the model is not loaded here, only looked for.
        let Some(link) =
            MemoryLink::open_read(&dirs.data, &EmbedModel::none())?.map(MemoryLink::for_person)
        else {
            return Ok(Self {
                missing: true,
                ..Self::default()
            });
        };
        let row = |m: &clio_memory::MemoryRow| MRow {
            id: m.id.0,
            kind: kind_label(m.kind).into(),
            state: m.state,
            origin: origin_label(m.origin).into(),
            actor: link.actor_name(m.actor),
            content: m.content.clone(),
            source: m.source.clone(),
            place: link.place_label(m),
            title: m.title.clone(),
        };
        let mut pending: Vec<MRow> = link.pending()?.iter().map(row).collect();
        let mut recent: Vec<MRow> = link.list(State::Active)?.iter().map(row).collect();
        // shortcut: only the newest rows are shown; `clio memory list` and search reach the rest.
        pending.truncate(200);
        recent.truncate(100);
        Ok(Self {
            pending,
            recent,
            archived: link.counts()?.2,
            active: link.counts()?.0,
            due: link.review_due()?.len(),
            note: MemoryLink::model_dirs(&dirs.home).is_empty().then(|| {
                pick(
                    "sin modelo de embeddings: busca solo por texto",
                    "no embeddings model: search by text only",
                )
                .to_owned()
            }),
            missing: false,
        })
    }
}

#[derive(Default)]
pub struct MemoryView {
    pub data: Option<MemoryData>,
    pub sel: usize,
    pub filter: String,
    pub filtering: bool,
    pub loading: bool,
    /// The load failed: the message.
    pub error: Option<String>,
}

impl MemoryView {
    /// The rows that pass the filter: pending first, then recent. `true` marks pending.
    pub fn visible(&self) -> Vec<(&MRow, bool)> {
        let Some(d) = &self.data else {
            return vec![];
        };
        let f = self.filter.trim().to_lowercase();
        let ok = |r: &MRow| {
            f.is_empty()
                || [&r.content, &r.kind, &r.origin, &format!("m{}", r.id)]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&f))
        };
        d.pending
            .iter()
            .filter(|r| ok(r))
            .map(|r| (r, true))
            .chain(d.recent.iter().filter(|r| ok(r)).map(|r| (r, false)))
            .collect()
    }

    pub fn selected(&self) -> Option<(&MRow, bool)> {
        self.visible().get(self.sel).copied()
    }
}

pub fn opened(app: &mut App) -> Vec<Cmd> {
    app.screen = Screen::Memory;
    app.memory.loading = true;
    app.memory.error = None;
    vec![Cmd::LoadMemory]
}

fn filter_key(app: &mut App, k: &KeyEvent) -> Vec<Cmd> {
    let n = app.memory.visible().len();
    let m = &mut app.memory;
    match lookup(Ctx::MemoryFilter, k) {
        Some(Act::Open) => m.filtering = false,
        Some(Act::Back) => {
            m.filtering = false;
            m.filter.clear();
            m.sel = 0;
        }
        Some(Act::Down) => m.sel = (m.sel + 1).min(n.saturating_sub(1)),
        Some(Act::Up) => m.sel = m.sel.saturating_sub(1),
        _ => match k.code {
            KeyCode::Backspace => {
                m.filter.pop();
                m.sel = 0;
            }
            KeyCode::Char(c)
                if !c.is_control()
                    && !k
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                m.filter.push(c);
                m.sel = 0;
            }
            _ => {}
        },
    }
    vec![]
}

pub fn key(app: &mut App, k: &KeyEvent) -> Vec<Cmd> {
    if app.memory.filtering {
        return filter_key(app, k);
    }
    let n = app.memory.visible().len();
    let Some(act) = lookup(Ctx::Memory, k) else {
        return vec![];
    };
    match act {
        Act::Back => {
            if app.memory.filter.is_empty() {
                return app.go_home();
            }
            app.memory.filter.clear();
            app.memory.sel = 0;
        }
        Act::Down => app.memory.sel = (app.memory.sel + 1).min(n.saturating_sub(1)),
        Act::Up => app.memory.sel = app.memory.sel.saturating_sub(1),
        Act::Top => app.memory.sel = 0,
        Act::Bottom => app.memory.sel = n.saturating_sub(1),
        Act::Filter => app.memory.filtering = true,
        Act::Refresh => {
            app.flash = Some(pick("memoria actualizada", "memory refreshed").into());
            return opened(app);
        }
        Act::Help => app.open_help(),
        Act::Open => {
            if let Some((r, pending)) = app.memory.selected() {
                let text = crate::tr!(
                    "m{} · {} · {} · origen {} · escrita por {}\n{}\n\n{}",
                    "m{} · {} · {} · origin {} · written by {}\n{}\n\n{}",
                    r.id,
                    if pending {
                        pick("olvidada (en cuarentena)", "forgotten (in quarantine)")
                    } else {
                        state_label(r.state)
                    },
                    r.kind,
                    r.origin,
                    r.actor,
                    r.source
                        .as_deref()
                        .map_or(String::new(), |s| crate::tr!("fuente {s}", "source {s}")),
                    r.content
                );
                app.notice = Some(text);
            }
        }
        Act::Promote | Act::Archive => return ask(app, act),
        Act::Copy => {
            if let Some((r, _)) = app.memory.selected() {
                let text = sanitize::multiline(&r.content);
                app.flash = Some(crate::tr!(
                    "m{} copiada al portapapeles",
                    "m{} copied to the clipboard",
                    r.id
                ));
                return vec![Cmd::Clipboard(text)];
            }
        }
        _ => {}
    }
    vec![]
}

fn ask(app: &mut App, act: Act) -> Vec<Cmd> {
    let Some((r, pending)) = app.memory.selected() else {
        app.flash = Some(pick("no hay ninguna memoria elegida", "no memory is selected").into());
        return vec![];
    };
    if act == Act::Promote && !pending {
        app.flash = Some(
            pick(
                "solo se trae de vuelta lo olvidado; esta ya está activa",
                "only what was forgotten is brought back; this one is already active",
            )
            .into(),
        );
        return vec![];
    }
    let total = r.content.chars().count();
    let mut confirm = Confirm::new(
        if act == Act::Promote {
            Action::Promote
        } else {
            Action::Archive
        },
        r.id.to_string(),
        0,
        r.content.chars().take(SHOWN_CHARS).collect(),
    );
    // Approving decides what comes back into every future run: never on a text that was cut
    // without saying so (the instruction may be after the harmless part).
    if total > SHOWN_CHARS {
        confirm.note = Some(crate::tr!(
            "El texto sigue: se muestran {SHOWN_CHARS} de {total} caracteres. Léelo entero (clio memory show m{}) antes de aprobar.",
            "The text goes on: {SHOWN_CHARS} of {total} characters are shown. Read it whole (clio memory show m{}) before approving.",
            r.id
        ));
    }
    app.confirm = Some(confirm);
    vec![]
}

/// How much of a memory the confirmation shows.
const SHOWN_CHARS: usize = 300;

/// `m12  quarantine  episodic    externo   text…`
fn row_line(app: &App, r: &MRow, pending: bool, selected: bool, width: usize) -> Line<'static> {
    let t = app.theme;
    let base = if selected { t.selected() } else { t.plain() };
    let dim = if selected { base } else { t.dim() };
    let state_style = if selected {
        base
    } else if pending {
        t.warn()
    } else {
        t.dim()
    };
    let head = format!("{:<6}", format!("m{}", r.id));
    let state = if pending && r.state == State::Quarantine {
        pick("olvidada", "forgotten")
    } else {
        state_label(r.state)
    };
    let fixed = 2 + 6 + 11 + 14 + 9;
    let room = width.saturating_sub(fixed);
    let mut shown = String::new();
    if !r.place.is_empty() {
        shown.push_str(&format!("{} · ", r.place));
    }
    if let Some(title) = &r.title {
        shown.push_str(&format!("{title} — "));
    }
    shown.push_str(&r.content);
    let text: String = clean(&shown).chars().take(room).collect();
    Line::from(vec![
        Span::styled(
            if selected {
                format!("{} ", t.sel())
            } else {
                "  ".into()
            },
            base,
        ),
        Span::styled(head, dim),
        Span::styled(format!("{state:<11}"), state_style),
        Span::styled(format!("{:<14}", clean(&r.kind)), dim),
        Span::styled(format!("{:<9}", clean(&r.origin)), dim),
        Span::styled(text, base),
    ])
}

pub fn draw(f: &mut Frame, area: Rect, app: &App) {
    let t = app.theme;
    let m = &app.memory;
    let mut lines: Vec<Line> = Vec::new();
    let Some(d) = &m.data else {
        let msg = m.error.as_deref().map_or_else(
            || pick("cargando…", "loading…").to_owned(),
            |e| format!("{} {}", t.bang(), clean(e)),
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                msg,
                if m.error.is_some() { t.warn() } else { t.dim() },
            ))),
            area,
        );
        return;
    };
    let mut state = format!(
        "{} {} {} {} {}",
        plural(
            usize::try_from(d.active)
                .unwrap_or(usize::MAX)
                .max(d.recent.len()),
            pick("memoria activa", "active memory"),
            pick("memorias activas", "active memories")
        ),
        t.dot(),
        plural(
            d.pending.len(),
            pick("olvidada", "forgotten"),
            pick("olvidadas", "forgotten")
        ),
        t.dot(),
        plural(
            usize::try_from(d.archived).unwrap_or(0),
            pick("archivada", "archived"),
            pick("archivadas", "archived")
        ),
    );
    if d.due > 0 {
        state = format!(
            "{state} {} {}",
            t.dot(),
            plural(
                d.due,
                pick("por revisar", "to review"),
                pick("por revisar", "to review")
            )
        );
    }
    if let Some(n) = &d.note {
        state = format!("{state} {} {n}", t.dot());
    }
    lines.push(Line::from(Span::styled(
        sanitize::line(&state)
            .chars()
            .take(usize::from(area.width))
            .collect::<String>(),
        t.dim(),
    )));
    if d.missing {
        lines.push(Line::from(""));
        lines.push(Line::from(pick(
            "Aún no hay memoria.",
            "There is no memory yet.",
        )));
        lines.push(Line::from(Span::styled(
            pick(
                "La crea `clio init` o la primera corrida.",
                "It is created by `clio init` or by the first run.",
            ),
            t.dim(),
        )));
        f.render_widget(Paragraph::new(lines), area);
        return;
    }
    if m.filtering || !m.filter.is_empty() {
        let n = m.visible().len();
        lines.push(Line::from(vec![
            Span::styled("/", t.accent()),
            Span::raw(clean(&m.filter)),
            Span::styled(if m.filtering { t.cursor() } else { "" }, t.accent()),
            Span::styled(crate::tr!("   {n} coinciden", "   {n} match"), t.dim()),
        ]));
    }
    let vis = m.visible();
    if vis.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            if m.filter.is_empty() {
                pick("Aún no hay memorias.", "There are no memories yet.")
            } else {
                pick("Ninguna memoria coincide.", "No memory matches.")
            },
            t.dim(),
        )));
        f.render_widget(Paragraph::new(lines), area);
        return;
    }
    // Rows with their section headings; the selected row stays in view.
    let mut rows: Vec<(Option<usize>, Line)> = Vec::new();
    let (mut seen_pending, mut seen_recent) = (false, false);
    let n_pending = vis.iter().filter(|(_, p)| *p).count();
    let n_recent = vis.len() - n_pending;
    for (i, (r, pending)) in vis.iter().enumerate() {
        if *pending && !seen_pending {
            seen_pending = true;
            rows.push((
                None,
                section(
                    t,
                    &crate::tr!(
                        "olvidadas, en cuarentena ({n_pending})",
                        "forgotten, in quarantine ({n_pending})"
                    ),
                    area.width,
                ),
            ));
        }
        if !*pending && !seen_recent {
            seen_recent = true;
            rows.push((
                None,
                section(
                    t,
                    &crate::tr!("recientes ({n_recent})", "recent ({n_recent})"),
                    area.width,
                ),
            ));
        }
        rows.push((
            Some(i),
            row_line(app, r, *pending, i == m.sel, usize::from(area.width)),
        ));
    }
    let used = lines.len();
    let room = usize::from(area.height).saturating_sub(used).max(1);
    let at = rows
        .iter()
        .position(|(i, _)| *i == Some(m.sel))
        .unwrap_or(0);
    let skip = (at + 1).saturating_sub(room);
    lines.extend(rows.into_iter().skip(skip).take(room).map(|(_, l)| l));
    f.render_widget(Paragraph::new(lines), area);
}
