//! Dragging over the conversation selects its text as a terminal does (by screen cells, line-wise
//! from where the button went down to where it is), drawn highlighted; letting go copies what was
//! on screen (`Cmd::Clipboard`). A click without a drag copies nothing, and nothing here answers a
//! question. Esc or a new click let go of it.
// shortcut: no scrolling while dragging past the edge (the selection is screen cells, so a scroll
// would move the text under it); anchor it to the conversation's rows if that is missed.

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};

use super::app::{App, Cmd, Screen};
use crate::cli::words::pick;

/// A drag over the conversation: where it started, where the pointer is, and whether it moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sel {
    from: Position,
    to: Position,
    dragged: bool,
}

/// The cells from `a` to `b`, line-wise: the rest of `a`'s row, the rows between whole, `b`'s row
/// up to `b` (both included).
fn cells(area: Rect, a: Position, b: Position) -> impl Iterator<Item = Position> {
    let (a, b) = if (a.y, a.x) <= (b.y, b.x) {
        (a, b)
    } else {
        (b, a)
    };
    (a.y..=b.y).flat_map(move |y| {
        let x0 = if y == a.y { a.x } else { area.x };
        let x1 = if y == b.y {
            b.x
        } else {
            area.right().saturating_sub(1)
        };
        (x0..=x1).map(move |x| Position::new(x, y))
    })
}

/// The text of the cells from `a` to `b` in `buf`: each row's spaces at its end trimmed, the rows
/// joined with `\n`; a wide character counts once.
pub fn text(buf: &Buffer, a: Position, b: Position) -> String {
    let mut rows: Vec<String> = vec![];
    let (mut y, mut skip) = (None, 0);
    for p in cells(buf.area, a, b) {
        if y != Some(p.y) {
            rows.push(String::new());
            (y, skip) = (Some(p.y), 0);
        }
        if skip > 0 {
            skip -= 1;
            continue;
        }
        let (Some(c), Some(row)) = (buf.cell(p), rows.last_mut()) else {
            continue;
        };
        skip = super::text::width(c.symbol()).saturating_sub(1);
        row.push_str(c.symbol());
    }
    rows.iter()
        .map(|r| r.trim_end())
        .collect::<Vec<_>>()
        .join("\n")
}

/// After the conversation is drawn in `area`: keeps its cells for a copy, and highlights the
/// selection.
pub fn draw(buf: &mut Buffer, area: Rect, app: &App) {
    let mut shown = Buffer::empty(area);
    for p in area.positions() {
        if let (Some(to), Some(from)) = (shown.cell_mut(p), buf.cell(p)) {
            *to = from.clone();
        }
    }
    *app.chat.shown.borrow_mut() = shown;
    if let Some(s) = app.chat.sel.filter(|s| s.dragged) {
        let style = app.theme.selection();
        for p in cells(area, s.from, s.to) {
            if let Some(c) = buf.cell_mut(p) {
                c.set_style(style);
            }
        }
    }
}

/// The left button over the conversation: down starts a selection (and the click goes on as
/// before: `None`), a drag moves its end, up copies it if it was dragged. `Some`: the event was
/// the selection's and goes no further.
pub fn mouse(app: &mut App, m: &MouseEvent) -> Option<Vec<Cmd>> {
    let area = app.chat.shown.borrow().area;
    let at = Position::new(m.column, m.row);
    match m.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            let free = app.notice.is_none()
                && app.modal.is_none()
                && app.confirm.as_ref().is_none_or(|c| c.action.timed())
                && matches!(app.screen, Screen::Chat | Screen::Sessions);
            app.chat.sel = (free && area.contains(at)).then_some(Sel {
                from: at,
                to: at,
                dragged: false,
            });
            None
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            let s = app.chat.sel.as_mut()?;
            s.to = Position::new(
                at.x.clamp(area.x, area.right().saturating_sub(1)),
                at.y.clamp(area.y, area.bottom().saturating_sub(1)),
            );
            s.dragged = true;
            Some(vec![])
        }
        MouseEventKind::Up(MouseButton::Left) => {
            let s = app.chat.sel?;
            if !s.dragged {
                app.chat.sel = None;
                return Some(vec![]);
            }
            let copied = text(&app.chat.shown.borrow(), s.from, s.to);
            if copied.trim().is_empty() {
                return Some(vec![]);
            }
            app.flash = Some(pick("copiado", "copied").into());
            Some(vec![Cmd::Clipboard(copied)])
        }
        // The selection is cells on screen: what scrolls under it is no longer what it held.
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            app.chat.sel = None;
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::text::Line;
    use ratatui::widgets::{Paragraph, Widget};

    // The text of a selection: line-wise between its ends (whichever comes first), the first and
    // last rows partial, each row trimmed at its end, a wide character once.
    #[test]
    fn the_text_of_a_selection_is_what_its_cells_show() {
        let area = Rect::new(2, 1, 12, 3);
        let mut buf = Buffer::empty(area);
        Paragraph::new(vec![
            Line::from("uno dos"),
            Line::from("tres cuatro"),
            Line::from("日本 cinco"),
        ])
        .render(area, &mut buf);
        let at = |x, y| Position::new(x, y);
        assert_eq!(text(&buf, at(6, 1), at(4, 3)), "dos\ntres cuatro\n日本");
        assert_eq!(text(&buf, at(4, 3), at(6, 1)), "dos\ntres cuatro\n日本");
        assert_eq!(text(&buf, at(2, 1), at(13, 1)), "uno dos");
        assert_eq!(text(&buf, at(2, 3), at(11, 3)), "日本 cinco");
        assert_eq!(text(&buf, at(10, 1), at(13, 1)), "");
    }

    use super::super::app::{Action, Confirm, Input, update};
    use super::super::chat::{Chat, Item};
    use super::super::theme::Theme;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    const W: u16 = 100;

    /// The chat with 60 notes (the scrollbar shows), drawn once.
    fn chat() -> App {
        let mut app = App::new(
            "/p/proj",
            Theme {
                color: false,
                unicode: true,
                rgb: false,
            },
        );
        app.use_pi();
        app.chat = Chat::opening(1, 0);
        app.chat.opened("sid".into(), String::new(), &[], None, 0);
        for i in 0..60 {
            app.chat.items.push(Item::Note(format!("nota {i}")));
        }
        frame(&app);
        app
    }

    /// One frame of `app`, as the terminal would get it.
    fn frame(app: &App) -> Buffer {
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(W, 24)).unwrap();
        t.draw(|f| super::super::app::draw(f, app)).unwrap();
        t.backend().buffer().clone()
    }

    /// Where `text` starts on screen.
    fn find(app: &App, text: &str) -> Position {
        let buf = frame(app);
        (0..buf.area.height)
            .find_map(|y| {
                let row: String = (0..W).map(|x| buf[(x, y)].symbol()).collect();
                row.find(text)
                    .map(|b| Position::new(row[..b].chars().count() as u16, y))
            })
            .unwrap_or_else(|| {
                panic!(
                    "{text:?} not on screen:\n{}",
                    super::super::tests::screen_text(app, W, 24)
                )
            })
    }

    fn mouse(app: App, kind: MouseEventKind, at: Position) -> (App, Vec<Cmd>) {
        let (app, cmds) = update(
            app,
            Input::Mouse(MouseEvent {
                kind,
                column: at.x,
                row: at.y,
                modifiers: KeyModifiers::NONE,
            }),
        );
        frame(&app);
        (app, cmds)
    }

    /// Down at `a`, a drag through `b`, up there.
    fn drag(app: App, a: Position, b: Position) -> (App, Vec<Cmd>) {
        let (app, _) = mouse(app, MouseEventKind::Down(MouseButton::Left), a);
        let (app, cmds) = mouse(app, MouseEventKind::Drag(MouseButton::Left), b);
        assert!(cmds.is_empty(), "{cmds:?}");
        mouse(app, MouseEventKind::Up(MouseButton::Left), b)
    }

    // A drag over the conversation highlights the cells it went over and, let go, copies their
    // text (with a short note): past the right edge, the scrollbar is not part of it.
    #[test]
    fn a_drag_selects_highlights_and_copies() {
        let app = chat();
        let a = find(&app, "a 50");
        let b = find(&app, "nota 51");
        let (app, _) = mouse(app, MouseEventKind::Down(MouseButton::Left), a);
        let (app, _) = mouse(
            app,
            MouseEventKind::Drag(MouseButton::Left),
            Position::new(W - 1, b.y),
        );
        let buf = frame(&app);
        let selected = |p: Position| buf[p].modifier.contains(ratatui::style::Modifier::REVERSED);
        assert!(selected(a) && selected(b) && selected(Position::new(a.x + 3, a.y)));
        assert!(!selected(Position::new(a.x - 1, a.y)) && !selected(Position::new(W - 1, b.y)));
        let (app, cmds) = mouse(
            app,
            MouseEventKind::Up(MouseButton::Left),
            Position::new(W - 1, b.y),
        );
        assert_eq!(cmds, vec![Cmd::Clipboard("a 50\n  · nota 51".into())]);
        assert_eq!(app.flash.as_deref(), Some("copied"));
    }

    // A click without a drag copies nothing and leaves nothing selected; Esc lets go of a
    // selection and does nothing else.
    #[test]
    fn a_click_copies_nothing_and_esc_lets_go() {
        let app = chat();
        let a = find(&app, "nota 50");
        let (app, cmds) = drag(app, a, a);
        assert_eq!(cmds, vec![Cmd::Clipboard("n".into())]);
        let (app, cmds) = mouse(app, MouseEventKind::Down(MouseButton::Left), a);
        assert!(cmds.is_empty());
        let (app, cmds) = mouse(app, MouseEventKind::Up(MouseButton::Left), a);
        assert!(cmds.is_empty() && app.chat.sel.is_none(), "{cmds:?}");
        let (app, _) = drag(app, a, Position::new(a.x + 3, a.y));
        assert!(app.chat.sel.is_some());
        let (app, cmds) = update(
            app,
            Input::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        );
        assert!(cmds.is_empty() && app.chat.sel.is_none());
    }

    // With an approval's question open, a drag over the chat selects and copies, and neither it
    // nor the Esc that lets go of it answers the question.
    #[test]
    fn a_drag_never_answers_a_question() {
        let mut app = chat();
        let mut c = Confirm::new(Action::Approve, "a1".into(), 0, "«delete» rm -r x".into());
        c.ready = true;
        app.confirm = Some(c);
        app.last_key_ms = None;
        let a = find(&app, "nota 50");
        let (app, cmds) = drag(app, a, Position::new(a.x + 6, a.y));
        assert_eq!(cmds, vec![Cmd::Clipboard("nota 50".into())]);
        assert!(app.confirm.as_ref().is_some_and(|c| c.ready));
        let (app, cmds) = update(
            app,
            Input::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        );
        assert!(cmds.is_empty() && app.confirm.is_some(), "{cmds:?}");
    }
}
