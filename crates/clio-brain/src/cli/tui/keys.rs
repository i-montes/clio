//! The key map: ONE table per screen, used for dispatch, for the hint line and for the help
//! screen, so what is shown is what works. A test walks every table and fails on a key that is
//! bound twice in the same screen, and on a key that means different things in different screens.
//!
//! Plain letters are text only in the text fields (new job, the filter); there the table only has
//! the non-text keys.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Alt(KeyCode),
    /// Shift and a key that is not text (Shift-Enter), where the terminal tells them apart.
    Shift(KeyCode),
    /// Ctrl and a key that is not a letter (Ctrl-←, Ctrl-Home).
    CtrlCode(KeyCode),
    Code(KeyCode),
}

impl Key {
    pub fn matches(self, k: &KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        match self {
            Self::Char(c) => k.code == KeyCode::Char(c) && !ctrl && !alt,
            Self::Ctrl(c) => {
                ctrl && matches!(k.code, KeyCode::Char(x) if x.eq_ignore_ascii_case(&c))
            }
            Self::Alt(code) => alt && !ctrl && k.code == code,
            Self::Shift(code) => shift && !ctrl && !alt && k.code == code,
            Self::CtrlCode(code) => ctrl && !alt && k.code == code,
            // Shift+Enter is a key of its own (a new line), never Enter; elsewhere Shift is
            // not looked at (most terminals do not report it).
            Self::Code(code) => {
                let shift_enter = shift && code == KeyCode::Enter;
                k.code == code && !ctrl && !alt && !shift_enter
            }
        }
    }
}

/// The key the person pressed, or `None` for what is not one: a release, or a modifier or lock
/// key alone. A terminal left in the kitty protocol's "report all keys" mode (by another program;
/// the TUI asks only to tell keys apart, but not every terminal listens) sends those, and sends
/// Shift+a as `a` with SHIFT: a shifted ASCII lowercase letter is its capital here. Shifted
/// symbols are not guessed: they depend on the layout.
pub fn person_key(mut k: KeyEvent) -> Option<KeyEvent> {
    if k.kind == KeyEventKind::Release
        || matches!(
            k.code,
            KeyCode::Modifier(_) | KeyCode::CapsLock | KeyCode::NumLock | KeyCode::ScrollLock
        )
    {
        return None;
    }
    if let KeyCode::Char(c) = k.code
        && c.is_ascii_lowercase()
        && k.modifiers.contains(KeyModifiers::SHIFT)
        && !k
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        k.code = KeyCode::Char(c.to_ascii_uppercase());
    }
    Some(k)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Up,
    Down,
    Top,
    Bottom,
    PageUp,
    PageDown,
    Open,
    Back,
    Quit,
    Help,
    Filter,
    Refresh,
    Tab,
    New,
    Diff,
    Apply,
    Undo,
    Context,
    Usage,
    Doctor,
    Cancel,
    Redraw,
    Debug,
    NextFile,
    PrevFile,
    Newline,
    Clear,
    Memory,
    Promote,
    Archive,
    /// Renames the channel chosen in the drawer.
    Rename,
    Copy,
    Delete,
    Useful,
    Wrong,
    /// Opens or closes the drawer of sessions.
    Sessions,
    /// Opens or closes the panel.
    Panel,
    // Editing the chat's message.
    Left,
    Right,
    LineStart,
    LineEnd,
    WordLeft,
    WordRight,
    DelBack,
    DelNext,
    DelWord,
    /// Ctrl-V: the image on the clipboard goes in the message.
    PasteImage,
}

pub struct Bind {
    pub keys: &'static [Key],
    pub act: Act,
    /// How the key is written in the hints and the help.
    pub shown: &'static str,
    pub what: &'static str,
    /// Also in the one-line hints at the bottom.
    pub hint: bool,
}

impl Bind {
    /// What the key does, in the screen's language.
    pub fn said(&self) -> &'static str {
        crate::cli::words::pick(spanish(self.what).unwrap_or(self.what), self.what)
    }
}

/// The Spanish of a key's `what`; every one in the tables has one (a test checks it).
fn spanish(what: &str) -> Option<&'static str> {
    Some(match what {
        "apply" => "aplicar",
        "approve" => "aprobar",
        "archive" => "archivar",
        "back" => "atrás",
        "cancel" => "cancelar",
        "clear the field" => "vaciar el campo",
        "clear the filter" => "quitar el filtro",
        "clear the search" => "quitar la búsqueda",
        "close" => "cerrar",
        "close the help" => "cerrar la ayuda",
        "context" => "contexto",
        "copy" => "copiar",
        "debug mode" => "modo depuración",
        "delete" => "borrar",
        "delete backwards" => "borrar hacia atrás",
        "delete forwards" => "borrar hacia delante",
        "delete the word" => "borrar la palabra",
        "delete to the start of the line" => "borrar hasta el inicio de la línea",
        "diff" => "diff",
        "doctor" => "doctor",
        "down" => "abajo",
        "end of the line" => "fin de la línea",
        "filter" => "filtrar",
        "first" => "primero",
        "help" => "ayuda",
        "home" => "inicio",
        "keep the filter" => "dejar el filtro",
        "keep the search" => "dejar la búsqueda",
        "last" => "último",
        "launch" => "lanzar",
        "line above, or scroll the conversation up" => {
            "línea de arriba, o subir en la conversación"
        }
        "line below, or scroll the conversation down" => {
            "línea de abajo, o bajar en la conversación"
        }
        "memory" => "memoria",
        "new" => "nuevo",
        "new line" => "nueva línea",
        "newer" => "más reciente",
        "next character" => "carácter siguiente",
        "next field" => "campo siguiente",
        "next file" => "archivo siguiente",
        "next word" => "palabra siguiente",
        "older" => "más antiguo",
        "open" => "abrir",
        "page down" => "página abajo",
        "page up" => "página arriba",
        "panel" => "panel",
        "paste an image" => "pegar una imagen",
        "pick the memory used" => "elegir la memoria usada",
        "previous character" => "carácter anterior",
        "previous file" => "archivo anterior",
        "previous word" => "palabra anterior",
        "quit" => "salir",
        "redraw" => "redibujar",
        "rename" => "renombrar",
        "refresh" => "actualizar",
        "repeat" => "repetir",
        "search" => "buscar",
        "see it all" => "verlo todo",
        "see the context" => "ver el contexto",
        "see the diff" => "ver el diff",
        "see the run" => "ver la corrida",
        "see the usage" => "ver el uso",
        "send" => "enviar",
        "sessions" => "sesiones",
        "start of the line" => "inicio de la línea",
        "steers the agent" => "guía al agente",
        "stops" => "detiene",
        "the end" => "el final",
        "the latest" => "lo último",
        "the picked memory was useful" => "la memoria elegida sirvió",
        "the picked memory was wrong" => "la memoria elegida estaba mal",
        "the start" => "el principio",
        "the start of the conversation" => "el principio de la conversación",
        "timeline / debug" => "línea de tiempo / depuración",
        "to the list" => "a la lista",
        "undo" => "deshacer",
        "up" => "arriba",
        "usage" => "uso",
        _ => return None,
    })
}

const fn b(
    keys: &'static [Key],
    act: Act,
    shown: &'static str,
    what: &'static str,
    hint: bool,
) -> Bind {
    Bind {
        keys,
        act,
        shown,
        what,
        hint,
    }
}

use Key::{Alt, Char, Code, Ctrl, CtrlCode, Shift};

const CTRL_F: Key = Ctrl('f');
const CTRL_B: Key = Ctrl('b');
const ESC: Key = Code(KeyCode::Esc);
const ENTER: Key = Code(KeyCode::Enter);

/// Screens as the key map sees them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ctx {
    Home,
    Filter,
    NewRun,
    LiveRun,
    LiveDone,
    DetailList,
    DetailDiff,
    Doctor,
    Context,
    Usage,
    Help,
    Memory,
    MemoryFilter,
    Sessions,
    Chat,
    ChatRun,
}

#[cfg(test)]
pub const ALL: [Ctx; 16] = [
    Ctx::Home,
    Ctx::Filter,
    Ctx::NewRun,
    Ctx::LiveRun,
    Ctx::LiveDone,
    Ctx::DetailList,
    Ctx::DetailDiff,
    Ctx::Doctor,
    Ctx::Context,
    Ctx::Usage,
    Ctx::Help,
    Ctx::Memory,
    Ctx::MemoryFilter,
    Ctx::Sessions,
    Ctx::Chat,
    Ctx::ChatRun,
];

/// On every screen.
pub const GLOBAL: &[Bind] = &[
    b(&[Ctrl('d')], Act::Debug, "Ctrl-D", "debug mode", false),
    b(&[Ctrl('l')], Act::Redraw, "Ctrl-L", "redraw", false),
];

const HOME: &[Bind] = &[
    b(
        &[Char('j'), Code(KeyCode::Down)],
        Act::Down,
        "j",
        "down",
        false,
    ),
    b(&[Char('k'), Code(KeyCode::Up)], Act::Up, "k", "up", false),
    b(
        &[Char('g'), Code(KeyCode::Home)],
        Act::Top,
        "g",
        "first",
        false,
    ),
    b(
        &[Char('G'), Code(KeyCode::End)],
        Act::Bottom,
        "G",
        "last",
        false,
    ),
    b(&[ENTER], Act::Open, "Enter", "open", true),
    b(&[Char('n')], Act::New, "n", "new", true),
    b(&[Char('d')], Act::Diff, "d", "diff", false),
    b(&[Char('a')], Act::Apply, "a", "apply", false),
    b(&[Char('u')], Act::Undo, "u", "undo", false),
    b(&[Char('/')], Act::Filter, "/", "filter", true),
    b(&[Char('q'), Ctrl('c')], Act::Quit, "q", "quit", true),
    b(&[Char('c')], Act::Context, "c", "context", true),
    b(&[Char('U')], Act::Usage, "U", "usage", true),
    b(&[Char('m')], Act::Memory, "m", "memory", true),
    b(&[Char('r')], Act::Refresh, "r", "refresh", false),
    b(&[Char('D')], Act::Doctor, "D", "doctor", false),
    b(&[ESC], Act::Back, "Esc", "clear the filter", false),
    b(&[Char('?')], Act::Help, "?", "help", true),
];

const FILTER: &[Bind] = &[
    b(&[ENTER], Act::Open, "Enter", "keep the filter", true),
    b(&[ESC], Act::Back, "Esc", "clear the filter", true),
    b(&[Code(KeyCode::Down)], Act::Down, "↓", "down", false),
    b(&[Code(KeyCode::Up)], Act::Up, "↑", "up", false),
    b(&[Ctrl('c')], Act::Back, "Ctrl-C", "clear the filter", false),
];

const NEW_RUN: &[Bind] = &[
    b(
        &[Code(KeyCode::Tab), Code(KeyCode::BackTab)],
        Act::Tab,
        "Tab",
        "next field",
        true,
    ),
    b(&[ENTER], Act::Open, "Enter", "launch", true),
    b(
        &[Shift(KeyCode::Enter), Alt(KeyCode::Enter), Ctrl('j')],
        Act::Newline,
        "Alt-Enter",
        "new line",
        true,
    ),
    b(&[Ctrl('u')], Act::Clear, "Ctrl-U", "clear the field", true),
    b(&[Code(KeyCode::F(1))], Act::Help, "F1", "help", false),
    b(&[ESC, Ctrl('c')], Act::Back, "Esc", "back", true),
];

const LIVE_RUN: &[Bind] = &[
    b(&[ESC, Ctrl('c')], Act::Cancel, "Ctrl-C", "cancel", true),
    b(
        &[Code(KeyCode::Tab)],
        Act::Tab,
        "Tab",
        "timeline / debug",
        true,
    ),
    b(&[Char('c')], Act::Context, "c", "context", true),
    b(&[Char('U')], Act::Usage, "U", "usage", true),
    b(
        &[Char('j'), Code(KeyCode::Down)],
        Act::Down,
        "j",
        "newer",
        false,
    ),
    b(
        &[Char('k'), Code(KeyCode::Up)],
        Act::Up,
        "k",
        "older",
        false,
    ),
    b(
        &[Char('g'), Code(KeyCode::Home)],
        Act::Top,
        "g",
        "the start",
        false,
    ),
    b(
        &[Char('G'), Code(KeyCode::End)],
        Act::Bottom,
        "G",
        "the end",
        false,
    ),
    b(
        &[CTRL_F, Code(KeyCode::PageDown)],
        Act::PageDown,
        "Ctrl-F",
        "page down",
        false,
    ),
    b(
        &[CTRL_B, Code(KeyCode::PageUp)],
        Act::PageUp,
        "Ctrl-B",
        "page up",
        false,
    ),
    b(&[Char('?')], Act::Help, "?", "help", true),
];

const LIVE_DONE: &[Bind] = &[
    b(&[ENTER], Act::Open, "Enter", "see the run", true),
    b(&[ESC, Char('q'), Ctrl('c')], Act::Back, "Esc", "home", true),
    b(
        &[Code(KeyCode::Tab)],
        Act::Tab,
        "Tab",
        "timeline / debug",
        true,
    ),
    b(&[Char('c')], Act::Context, "c", "context", true),
    b(&[Char('U')], Act::Usage, "U", "usage", true),
    b(
        &[Char('j'), Code(KeyCode::Down)],
        Act::Down,
        "j",
        "newer",
        false,
    ),
    b(
        &[Char('k'), Code(KeyCode::Up)],
        Act::Up,
        "k",
        "older",
        false,
    ),
    b(
        &[Char('g'), Code(KeyCode::Home)],
        Act::Top,
        "g",
        "the start",
        false,
    ),
    b(
        &[Char('G'), Code(KeyCode::End)],
        Act::Bottom,
        "G",
        "the end",
        false,
    ),
    b(
        &[CTRL_F, Code(KeyCode::PageDown)],
        Act::PageDown,
        "Ctrl-F",
        "page down",
        false,
    ),
    b(
        &[CTRL_B, Code(KeyCode::PageUp)],
        Act::PageUp,
        "Ctrl-B",
        "page up",
        false,
    ),
    b(&[Char('?')], Act::Help, "?", "help", true),
];

const DETAIL_LIST: &[Bind] = &[
    b(
        &[Char('j'), Code(KeyCode::Down)],
        Act::Down,
        "j",
        "down",
        false,
    ),
    b(&[Char('k'), Code(KeyCode::Up)], Act::Up, "k", "up", false),
    b(
        &[Char('g'), Code(KeyCode::Home)],
        Act::Top,
        "g",
        "first",
        false,
    ),
    b(
        &[Char('G'), Code(KeyCode::End)],
        Act::Bottom,
        "G",
        "last",
        false,
    ),
    b(
        &[ENTER, Char('l'), Code(KeyCode::Right), Char('d')],
        Act::Diff,
        "Enter d",
        "see the diff",
        true,
    ),
    b(&[Char('a')], Act::Apply, "a", "apply", true),
    b(&[Char('u')], Act::Undo, "u", "undo", true),
    b(&[Char('c')], Act::Context, "c", "context", true),
    b(&[Char('U')], Act::Usage, "U", "usage", true),
    b(
        &[Code(KeyCode::Tab)],
        Act::Tab,
        "Tab",
        "pick the memory used",
        false,
    ),
    b(
        &[Char('+')],
        Act::Useful,
        "+",
        "the picked memory was useful",
        false,
    ),
    b(
        &[Char('-')],
        Act::Wrong,
        "-",
        "the picked memory was wrong",
        false,
    ),
    b(&[Char('?')], Act::Help, "?", "help", true),
    b(&[ESC, Char('q'), Ctrl('c')], Act::Back, "Esc", "back", true),
];

const DETAIL_DIFF: &[Bind] = &[
    b(
        &[Char('j'), Code(KeyCode::Down)],
        Act::Down,
        "j",
        "down",
        false,
    ),
    b(&[Char('k'), Code(KeyCode::Up)], Act::Up, "k", "up", false),
    b(
        &[Char('g'), Code(KeyCode::Home)],
        Act::Top,
        "g",
        "the start",
        false,
    ),
    b(
        &[Char('G'), Code(KeyCode::End)],
        Act::Bottom,
        "G",
        "the end",
        false,
    ),
    b(
        &[CTRL_F, Code(KeyCode::PageDown)],
        Act::PageDown,
        "Ctrl-F",
        "page down",
        false,
    ),
    b(
        &[CTRL_B, Code(KeyCode::PageUp)],
        Act::PageUp,
        "Ctrl-B",
        "page up",
        false,
    ),
    b(&[Char(']')], Act::NextFile, "]", "next file", true),
    b(&[Char('[')], Act::PrevFile, "[", "previous file", false),
    b(&[Char('a')], Act::Apply, "a", "apply", true),
    b(&[Char('u')], Act::Undo, "u", "undo", true),
    b(&[Char('c')], Act::Context, "c", "context", false),
    b(&[Char('U')], Act::Usage, "U", "usage", false),
    b(&[Char('?')], Act::Help, "?", "help", true),
    b(
        &[ESC, Char('q'), Char('h'), Code(KeyCode::Left), Ctrl('c')],
        Act::Back,
        "Esc",
        "to the list",
        true,
    ),
];

const DOCTOR: &[Bind] = &[
    b(
        &[Char('j'), Code(KeyCode::Down)],
        Act::Down,
        "j",
        "down",
        false,
    ),
    b(&[Char('k'), Code(KeyCode::Up)], Act::Up, "k", "up", false),
    b(
        &[Char('g'), Code(KeyCode::Home)],
        Act::Top,
        "g",
        "the start",
        false,
    ),
    b(
        &[Char('G'), Code(KeyCode::End)],
        Act::Bottom,
        "G",
        "the end",
        false,
    ),
    b(
        &[CTRL_F, Code(KeyCode::PageDown)],
        Act::PageDown,
        "Ctrl-F",
        "page down",
        false,
    ),
    b(
        &[CTRL_B, Code(KeyCode::PageUp)],
        Act::PageUp,
        "Ctrl-B",
        "page up",
        false,
    ),
    b(&[Char('r')], Act::Refresh, "r", "repeat", true),
    b(&[Char('?')], Act::Help, "?", "help", true),
    b(&[ESC, Char('q'), Ctrl('c')], Act::Back, "Esc", "back", true),
];

const CONTEXT: &[Bind] = &[
    b(
        &[Char('j'), Code(KeyCode::Down)],
        Act::Down,
        "j",
        "down",
        false,
    ),
    b(&[Char('k'), Code(KeyCode::Up)], Act::Up, "k", "up", false),
    b(
        &[Char('g'), Code(KeyCode::Home)],
        Act::Top,
        "g",
        "the start",
        false,
    ),
    b(
        &[Char('G'), Code(KeyCode::End)],
        Act::Bottom,
        "G",
        "the end",
        false,
    ),
    b(
        &[CTRL_F, Code(KeyCode::PageDown)],
        Act::PageDown,
        "Ctrl-F",
        "page down",
        false,
    ),
    b(
        &[CTRL_B, Code(KeyCode::PageUp)],
        Act::PageUp,
        "Ctrl-B",
        "page up",
        false,
    ),
    b(&[Char('U')], Act::Usage, "U", "see the usage", true),
    b(&[Char('?')], Act::Help, "?", "help", true),
    b(
        &[ESC, Char('q'), Ctrl('c'), Char('c')],
        Act::Back,
        "Esc",
        "back",
        true,
    ),
];

const USAGE: &[Bind] = &[
    b(
        &[Char('j'), Code(KeyCode::Down)],
        Act::Down,
        "j",
        "down",
        false,
    ),
    b(&[Char('k'), Code(KeyCode::Up)], Act::Up, "k", "up", false),
    b(
        &[Char('g'), Code(KeyCode::Home)],
        Act::Top,
        "g",
        "the start",
        false,
    ),
    b(
        &[Char('G'), Code(KeyCode::End)],
        Act::Bottom,
        "G",
        "the end",
        false,
    ),
    b(
        &[CTRL_F, Code(KeyCode::PageDown)],
        Act::PageDown,
        "Ctrl-F",
        "page down",
        false,
    ),
    b(
        &[CTRL_B, Code(KeyCode::PageUp)],
        Act::PageUp,
        "Ctrl-B",
        "page up",
        false,
    ),
    b(&[Char('c')], Act::Context, "c", "see the context", true),
    b(&[Char('?')], Act::Help, "?", "help", true),
    b(
        &[ESC, Char('q'), Ctrl('c'), Char('U')],
        Act::Back,
        "Esc",
        "back",
        true,
    ),
];

const MEMORY: &[Bind] = &[
    b(
        &[Char('j'), Code(KeyCode::Down)],
        Act::Down,
        "j",
        "down",
        false,
    ),
    b(&[Char('k'), Code(KeyCode::Up)], Act::Up, "k", "up", false),
    b(
        &[Char('g'), Code(KeyCode::Home)],
        Act::Top,
        "g",
        "first",
        false,
    ),
    b(
        &[Char('G'), Code(KeyCode::End)],
        Act::Bottom,
        "G",
        "last",
        false,
    ),
    b(&[ENTER], Act::Open, "Enter", "see it all", true),
    b(&[Char('p')], Act::Promote, "p", "approve", true),
    b(&[Char('a')], Act::Archive, "a", "archive", true),
    b(&[Char('y')], Act::Copy, "y", "copy", true),
    b(&[Char('/')], Act::Filter, "/", "search", true),
    b(&[Char('r')], Act::Refresh, "r", "refresh", false),
    b(&[Char('?')], Act::Help, "?", "help", true),
    b(&[ESC, Char('q'), Ctrl('c')], Act::Back, "Esc", "back", true),
];

const MEMORY_FILTER: &[Bind] = &[
    b(&[ENTER], Act::Open, "Enter", "keep the search", true),
    b(&[ESC], Act::Back, "Esc", "clear the search", true),
    b(&[Code(KeyCode::Down)], Act::Down, "↓", "down", false),
    b(&[Code(KeyCode::Up)], Act::Up, "↑", "up", false),
    b(&[Ctrl('c')], Act::Back, "Ctrl-C", "clear the search", false),
];

const HELP: &[Bind] = &[
    b(
        &[Char('j'), Code(KeyCode::Down)],
        Act::Down,
        "j",
        "down",
        false,
    ),
    b(&[Char('k'), Code(KeyCode::Up)], Act::Up, "k", "up", false),
    b(
        &[Char('g'), Code(KeyCode::Home)],
        Act::Top,
        "g",
        "the start",
        false,
    ),
    b(
        &[Char('G'), Code(KeyCode::End)],
        Act::Bottom,
        "G",
        "the end",
        false,
    ),
    b(
        &[CTRL_F, Code(KeyCode::PageDown)],
        Act::PageDown,
        "Ctrl-F",
        "page down",
        false,
    ),
    b(
        &[CTRL_B, Code(KeyCode::PageUp)],
        Act::PageUp,
        "Ctrl-B",
        "page up",
        false,
    ),
    b(
        &[ESC, Char('q'), Char('?'), ENTER, Ctrl('c')],
        Act::Back,
        "Esc ?",
        "close the help",
        true,
    ),
];

const SESSIONS: &[Bind] = &[
    b(
        &[Char('j'), Code(KeyCode::Down)],
        Act::Down,
        "j ↓",
        "down",
        false,
    ),
    b(&[Char('k'), Code(KeyCode::Up)], Act::Up, "k ↑", "up", false),
    b(
        &[Char('g'), Code(KeyCode::Home)],
        Act::Top,
        "g",
        "first",
        false,
    ),
    b(
        &[Char('G'), Code(KeyCode::End)],
        Act::Bottom,
        "G",
        "last",
        false,
    ),
    // The drawer's foot shows these, for the entry chosen.
    b(&[ENTER], Act::Open, "Enter", "open", false),
    b(&[Char('n')], Act::New, "n", "new", false),
    b(&[Char('e')], Act::Rename, "e", "rename", false),
    b(&[Char('a')], Act::Archive, "a", "archive", false),
    b(&[Char('x')], Act::Delete, "x", "delete", false),
    b(&[ESC, CTRL_S, F2], Act::Back, "Esc Ctrl-S", "close", true),
    b(&[Char('r')], Act::Refresh, "r", "refresh", false),
    b(&[Char('D')], Act::Doctor, "D", "doctor", false),
    b(&[Char('m')], Act::Memory, "m", "memory", false),
    b(&[Char('q'), Ctrl('c')], Act::Quit, "q", "quit", false),
    b(&[Char('?')], Act::Help, "?", "help", true),
];

const CTRL_S: Key = Ctrl('s');
const F2: Key = Code(KeyCode::F(2));

/// The keys of the chat's composer and its scroll; letters are text there.
macro_rules! chat_keys {
    () => {
        [
            b(
                &[Shift(KeyCode::Enter), Alt(KeyCode::Enter), Ctrl('j')],
                Act::Newline,
                "Alt-Enter",
                "new line",
                false,
            ),
            b(
                &[Code(KeyCode::Left)],
                Act::Left,
                "←",
                "previous character",
                false,
            ),
            b(
                &[Code(KeyCode::Right)],
                Act::Right,
                "→",
                "next character",
                false,
            ),
            b(
                &[Code(KeyCode::Home), Ctrl('a')],
                Act::LineStart,
                "Home Ctrl-A",
                "start of the line",
                false,
            ),
            b(
                &[Code(KeyCode::End), Ctrl('e')],
                Act::LineEnd,
                "End Ctrl-E",
                "end of the line",
                false,
            ),
            b(
                &[CtrlCode(KeyCode::Left), Alt(KeyCode::Left)],
                Act::WordLeft,
                "Ctrl-←",
                "previous word",
                false,
            ),
            b(
                &[CtrlCode(KeyCode::Right), Alt(KeyCode::Right)],
                Act::WordRight,
                "Ctrl-→",
                "next word",
                false,
            ),
            b(
                &[Code(KeyCode::Backspace)],
                Act::DelBack,
                "Backspace",
                "delete backwards",
                false,
            ),
            b(
                &[Code(KeyCode::Delete)],
                Act::DelNext,
                "Del",
                "delete forwards",
                false,
            ),
            b(
                &[Ctrl('w'), Alt(KeyCode::Backspace)],
                Act::DelWord,
                "Ctrl-W",
                "delete the word",
                false,
            ),
            b(
                &[Ctrl('u')],
                Act::Clear,
                "Ctrl-U",
                "delete to the start of the line",
                false,
            ),
            b(
                &[Code(KeyCode::Up)],
                Act::Up,
                "↑",
                "line above, or scroll the conversation up",
                false,
            ),
            b(
                &[Code(KeyCode::Down)],
                Act::Down,
                "↓",
                "line below, or scroll the conversation down",
                false,
            ),
            b(
                &[CTRL_B, Code(KeyCode::PageUp)],
                Act::PageUp,
                "PgUp",
                "page up",
                false,
            ),
            b(
                &[CTRL_F, Code(KeyCode::PageDown)],
                Act::PageDown,
                "PgDn",
                "page down",
                false,
            ),
            b(
                &[CtrlCode(KeyCode::Home)],
                Act::Top,
                "Ctrl-Home",
                "the start of the conversation",
                false,
            ),
            b(
                &[CtrlCode(KeyCode::End)],
                Act::Bottom,
                "Ctrl-End",
                "the latest",
                false,
            ),
        ]
    };
}

const CHAT: &[Bind] = &{
    let [
        nl,
        l,
        r,
        ls,
        le,
        wl,
        wr,
        db,
        dn,
        dw,
        cl,
        up,
        down,
        pu,
        pd,
        top,
        bottom,
    ] = chat_keys!();
    [
        b(&[ENTER], Act::Open, "Enter", "send", true),
        b(&[CTRL_S, F2], Act::Sessions, "Ctrl-S", "sessions", true),
        b(&[Ctrl('t')], Act::Panel, "Ctrl-T", "panel", false),
        nl,
        l,
        r,
        ls,
        le,
        wl,
        wr,
        db,
        dn,
        dw,
        cl,
        up,
        down,
        pu,
        pd,
        top,
        bottom,
        b(
            &[Ctrl('v')],
            Act::PasteImage,
            "Ctrl-V",
            "paste an image",
            false,
        ),
        b(&[Ctrl('c')], Act::Quit, "Ctrl-C", "quit", false),
        b(&[Code(KeyCode::F(1))], Act::Help, "F1", "help", true),
    ]
};

const CHAT_RUN: &[Bind] = &{
    let [
        nl,
        l,
        r,
        ls,
        le,
        wl,
        wr,
        db,
        dn,
        dw,
        cl,
        up,
        down,
        pu,
        pd,
        top,
        bottom,
    ] = chat_keys!();
    [
        b(&[ESC, Ctrl('c')], Act::Cancel, "Esc", "stops", true),
        b(&[ENTER], Act::Open, "Enter", "steers the agent", true),
        b(&[CTRL_S, F2], Act::Sessions, "Ctrl-S", "sessions", true),
        b(&[Ctrl('t')], Act::Panel, "Ctrl-T", "panel", false),
        nl,
        l,
        r,
        ls,
        le,
        wl,
        wr,
        db,
        dn,
        dw,
        cl,
        up,
        down,
        pu,
        pd,
        top,
        bottom,
        b(
            &[Ctrl('v')],
            Act::PasteImage,
            "Ctrl-V",
            "paste an image",
            false,
        ),
        b(&[Code(KeyCode::F(1))], Act::Help, "F1", "help", true),
    ]
};

pub fn table(ctx: Ctx) -> &'static [Bind] {
    match ctx {
        Ctx::Home => HOME,
        Ctx::Filter => FILTER,
        Ctx::NewRun => NEW_RUN,
        Ctx::LiveRun => LIVE_RUN,
        Ctx::LiveDone => LIVE_DONE,
        Ctx::DetailList => DETAIL_LIST,
        Ctx::DetailDiff => DETAIL_DIFF,
        Ctx::Doctor => DOCTOR,
        Ctx::Context => CONTEXT,
        Ctx::Usage => USAGE,
        Ctx::Help => HELP,
        Ctx::Memory => MEMORY,
        Ctx::MemoryFilter => MEMORY_FILTER,
        Ctx::Sessions => SESSIONS,
        Ctx::Chat => CHAT,
        Ctx::ChatRun => CHAT_RUN,
    }
}

/// What the key does on this screen. The global keys come first.
pub fn lookup(ctx: Ctx, k: &KeyEvent) -> Option<Act> {
    GLOBAL
        .iter()
        .chain(table(ctx))
        .find(|bind| bind.keys.iter().any(|key| key.matches(k)))
        .map(|bind| bind.act)
}

/// The entries of the one-line hints, in table order, ending with the help key when it is there.
pub fn hints(ctx: Ctx) -> Vec<&'static Bind> {
    let t = table(ctx);
    let mut v: Vec<&Bind> = t.iter().filter(|x| x.hint && x.act != Act::Help).collect();
    v.extend(t.iter().filter(|x| x.hint && x.act == Act::Help));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn name(k: Key) -> String {
        format!("{k:?}")
    }

    #[test]
    fn every_key_says_what_it_does_in_spanish_too() {
        for bind in GLOBAL
            .iter()
            .chain(ALL.iter().flat_map(|c| table(*c).iter()))
        {
            assert!(spanish(bind.what).is_some(), "{}", bind.what);
        }
    }

    #[test]
    fn shift_enter_is_a_new_line_where_text_takes_one_and_enter_stays_enter() {
        let shifted = KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT);
        let plain = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        for ctx in [Ctx::Chat, Ctx::ChatRun, Ctx::NewRun] {
            assert_eq!(lookup(ctx, &shifted), Some(Act::Newline), "{ctx:?}");
            assert_eq!(lookup(ctx, &plain), Some(Act::Open), "{ctx:?}");
        }
        // Elsewhere Shift+Enter is not Enter either: it does nothing rather than open or launch.
        assert!(!ENTER.matches(&shifted) && ENTER.matches(&plain));
    }

    #[test]
    fn no_key_is_bound_twice_on_the_same_screen() {
        for ctx in ALL {
            let mut seen: BTreeMap<String, (&str, Act)> = BTreeMap::new();
            for bind in GLOBAL.iter().chain(table(ctx)) {
                for key in bind.keys {
                    // Ctrl-D and Ctrl-d are the same key.
                    let n = match key {
                        Ctrl(c) => format!("Ctrl({})", c.to_ascii_lowercase()),
                        other => name(*other),
                    };
                    if let Some((prev, act)) = seen.insert(n.clone(), (bind.shown, bind.act)) {
                        panic!(
                            "{ctx:?}: {n} is bound twice ({prev} {act:?} and {} {:?})",
                            bind.shown, bind.act
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_key_means_the_same_thing_everywhere_it_exists() {
        // Esc, q, Enter and Ctrl-C depend on where you are; these must not.
        let fixed = [
            ('c', Act::Context),
            ('U', Act::Usage),
            ('?', Act::Help),
            ('r', Act::Refresh),
            ('/', Act::Filter),
            ('n', Act::New),
            ('d', Act::Diff),
            ('a', Act::Apply),
            ('u', Act::Undo),
            ('D', Act::Doctor),
            ('g', Act::Top),
            ('G', Act::Bottom),
            ('j', Act::Down),
            ('k', Act::Up),
            (']', Act::NextFile),
            ('[', Act::PrevFile),
            ('m', Act::Memory),
            ('p', Act::Promote),
            ('+', Act::Useful),
            ('-', Act::Wrong),
        ];
        for ctx in ALL {
            for bind in table(ctx) {
                for key in bind.keys {
                    if let Char(c) = key
                        && let Some((_, act)) = fixed.iter().find(|(f, _)| f == c)
                    {
                        // Back on 'c' and 'U' is "toggle back" in the two views that are the pair.
                        let toggle = matches!(ctx, Ctx::Context | Ctx::Usage | Ctx::Help)
                            && bind.act == Act::Back;
                        // `a` is "apply" on a run and "archive" on a memory: the same verb of
                        // accepting a decision, on the one screen that has no runs to apply.
                        // So is a channel in the drawer.
                        let archive = *c == 'a'
                            && matches!(ctx, Ctx::Memory | Ctx::Sessions)
                            && bind.act == Act::Archive;
                        assert!(
                            bind.act == *act || toggle || archive,
                            "{ctx:?}: {c:?} is {:?}, elsewhere {act:?}",
                            bind.act
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_screen_has_a_way_out_and_help_and_global_keys_work_everywhere() {
        for ctx in ALL {
            let acts: BTreeSet<String> =
                table(ctx).iter().map(|x| format!("{:?}", x.act)).collect();
            assert!(
                acts.contains("Back") || acts.contains("Quit") || acts.contains("Cancel"),
                "{ctx:?} has no way out"
            );
            let ev = |c, m| KeyEvent::new(KeyCode::Char(c), m);
            assert_eq!(
                lookup(ctx, &ev('d', KeyModifiers::CONTROL)),
                Some(Act::Debug)
            );
            assert_eq!(
                lookup(ctx, &ev('l', KeyModifiers::CONTROL)),
                Some(Act::Redraw)
            );
            // Ctrl-D with caps lock or shift is the same key.
            assert_eq!(
                lookup(ctx, &ev('D', KeyModifiers::CONTROL)),
                Some(Act::Debug)
            );
        }
        // Ctrl-D never reaches the screens' own `d` (diff).
        let plain_d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
        assert_eq!(lookup(Ctx::Home, &plain_d), Some(Act::Diff));
    }

    fn key_name(k: &Key) -> String {
        let code = |c: &KeyCode| match c {
            KeyCode::Esc => "Esc".to_owned(),
            KeyCode::Enter => "Enter".to_owned(),
            KeyCode::Tab => "Tab".to_owned(),
            KeyCode::BackTab => "Shift-Tab".to_owned(),
            KeyCode::Up => "↑".to_owned(),
            KeyCode::Down => "↓".to_owned(),
            KeyCode::Left => "←".to_owned(),
            KeyCode::Right => "→".to_owned(),
            KeyCode::Home => "Home".to_owned(),
            KeyCode::End => "End".to_owned(),
            KeyCode::PageUp => "PgUp".to_owned(),
            KeyCode::PageDown => "PgDn".to_owned(),
            KeyCode::F(n) => format!("F{n}"),
            KeyCode::Backspace => "Backspace".to_owned(),
            KeyCode::Delete => "Del".to_owned(),
            other => format!("{other:?}"),
        };
        match k {
            Key::Char(c) => c.to_string(),
            Key::Ctrl(c) => format!("Ctrl-{}", c.to_ascii_uppercase()),
            Key::Alt(c) => format!("Alt-{}", code(c)),
            Key::Shift(c) => format!("Shift-{}", code(c)),
            Key::CtrlCode(c) => format!("Ctrl-{}", code(c)),
            Key::Code(c) => code(c),
        }
    }

    /// The table for `docs/usage.md`: `cargo test -p clio-brain --bin clio print_keymap -- --ignored --nocapture`.
    #[test]
    #[ignore = "prints the key map; not a check"]
    fn print_keymap() {
        let names = [
            (Ctx::Home, "Home"),
            (Ctx::Filter, "Home, typing the filter"),
            (Ctx::NewRun, "New run"),
            (Ctx::LiveRun, "Live, running"),
            (Ctx::LiveDone, "Live, finished"),
            (Ctx::DetailList, "Detail, list of files"),
            (Ctx::DetailDiff, "Detail, diff"),
            (Ctx::Doctor, "Doctor"),
            (Ctx::Context, "Context"),
            (Ctx::Usage, "Usage"),
            (Ctx::Help, "Help"),
            (Ctx::Memory, "Memory"),
            (Ctx::MemoryFilter, "Memory, typing the search"),
            (Ctx::Sessions, "Chat, with the drawer open (Ctrl-S)"),
            (Ctx::Chat, "Chat, idle"),
            (Ctx::ChatRun, "Chat, the agent works"),
        ];
        for (ctx, name) in names {
            let entries: Vec<String> = table(ctx)
                .iter()
                .map(|b| {
                    let keys: Vec<String> = b
                        .keys
                        .iter()
                        .map(|k| format!("`{}`", key_name(k)))
                        .collect();
                    format!("{} {}", keys.join(" "), b.what)
                })
                .collect();
            println!("- **{name}**: {}.", entries.join(" · "));
        }
        println!("- **On every screen**: `Ctrl-D` debug mode · `Ctrl-L` redraw.");
    }

    #[test]
    fn every_bind_is_documented_and_ends_up_in_the_hints_or_the_help() {
        for ctx in ALL {
            for bind in table(ctx) {
                assert!(!bind.shown.is_empty() && !bind.what.is_empty() && !bind.keys.is_empty());
            }
        }
        assert!(
            hints(Ctx::Home)
                .last()
                .is_some_and(|h| h.act == Act::Quit || h.act == Act::Help)
        );
    }

    // The panel (Ctrl-T): in the chat, idle or mid-turn; opening reads its data at once.
    #[test]
    fn ctrl_t_opens_and_closes_the_panel_idle_and_mid_turn() {
        use super::super::app::Cmd;
        use super::super::tests::{ctrl, feed};
        use super::super::tests_gallery::conversation;
        for (running, ctx) in [(false, Ctx::Chat), (true, Ctx::ChatRun)] {
            let mut a = conversation(true);
            a.chat.running = running;
            assert_eq!(a.ctx(), ctx);
            let (a, cmds) = feed(a, vec![ctrl('t')]);
            assert!(a.panel, "{ctx:?}");
            assert_eq!(cmds, vec![Cmd::LoadPanel(Default::default())], "{ctx:?}");
            let (a, cmds) = feed(a, vec![ctrl('t')]);
            assert!(!a.panel && cmds.is_empty(), "{ctx:?}: {cmds:?}");
        }
    }

    #[test]
    fn ctrl_t_is_free_everywhere_else() {
        let ev = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        for ctx in ALL {
            let want = matches!(ctx, Ctx::Chat | Ctx::ChatRun).then_some(Act::Panel);
            assert_eq!(lookup(ctx, &ev), want, "{ctx:?}");
        }
        // Not in a hint line (the footer is full): the help lists it from the table.
        for ctx in [Ctx::Chat, Ctx::ChatRun] {
            let bind = table(ctx).iter().find(|b| b.act == Act::Panel).unwrap();
            assert_eq!((bind.shown, bind.hint), ("Ctrl-T", false), "{ctx:?}");
        }
        let mut a = super::super::tests_gallery::conversation(true);
        a.open_help();
        let help = super::super::tests_gallery::screen_text(&a, 100, 60);
        assert!(help.contains("Ctrl-T"), "{help}");
    }

    // A question on screen is the person's to answer: Ctrl-T neither answers it nor opens the panel.
    #[test]
    fn ctrl_t_does_not_touch_an_open_box() {
        use super::super::app::{Action, Confirm};
        use super::super::tests::{ctrl, feed};
        let mut a = super::super::tests_gallery::conversation(true);
        let mut c = Confirm::new(Action::Approve, "a1b2".into(), 0, "x".into());
        c.session = "sid".into();
        a.confirm = Some(c);
        let (a, cmds) = feed(a, vec![ctrl('t')]);
        let c = a.confirm.as_ref().expect("the box stays");
        assert_eq!((c.id.as_str(), c.ready), ("a1b2", false));
        assert!(!a.panel && a.answering == 0 && cmds.is_empty(), "{cmds:?}");
    }

    // A box that any other key cancels (a lone `y`) and a question of Clio's: Ctrl-T leaves
    // both as they are, and does not open the panel either.
    #[test]
    fn ctrl_t_neither_cancels_an_untimed_box_nor_touches_a_question() {
        use super::super::app::Input;
        use super::super::app::{Action, Confirm};
        use super::super::ask::Prompt;
        use super::super::tests::{ctrl, feed};
        use super::super::tests_ask::{OPTIONS, chat, select};
        for action in [Action::Promote, Action::Archive, Action::DeleteSession] {
            assert!(!action.timed());
            let mut a = super::super::tests_gallery::conversation(true);
            a.confirm = Some(Confirm::new(action, "12".into(), 0, "x".into()));
            let (a, cmds) = feed(a, vec![ctrl('t')]);
            assert_eq!(a.confirm.as_ref().map(|c| c.action), Some(action));
            assert!(!a.panel && cmds.is_empty() && a.flash.is_none(), "{cmds:?}");
        }
        let (a, _) = feed(
            chat(),
            vec![
                Input::Tick(100),
                select("q1", "Which database?", &OPTIONS),
                Input::Tick(2_000),
            ],
        );
        let (a, cmds) = feed(a, vec![ctrl('t')]);
        // Not even the first key that counts: the question is not made ready by it.
        let Some(Prompt::Question(q)) = &a.prompt else {
            panic!("the question went")
        };
        assert!(!q.ready);
        assert!(!a.panel && cmds.is_empty(), "{cmds:?}");
        // Gone the question, Ctrl-T opens the panel again.
        let mut a = a;
        a.prompt = None;
        let (a, _) = feed(a, vec![ctrl('t')]);
        assert!(a.panel);
    }

    #[test]
    fn the_composer_keeps_the_keyboard_with_the_panel_open() {
        use super::super::tests::{ch, ctrl, feed};
        let (a, _) = feed(
            super::super::tests_gallery::conversation(true),
            vec![ctrl('t'), ch('h'), ch('i')],
        );
        assert!(a.panel);
        assert_eq!(a.chat.input, "hi");
    }
}
