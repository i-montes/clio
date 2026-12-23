//! The chat's slash commands: ONE table (name, aliases, what it does, whether it waits for
//! the chat to be idle, what runs it), used by the menu, the help screen and the docs, as
//! `keys.rs` is for keys. The person's own commands are the `*.md` files of `<config>/commands/`.
//!
//! Only the person's typing reaches a command: `parse` reads the composer and nothing else, and
//! nothing the model or a tool writes is ever put through it. A command never replaces or answers
//! an open dialog: the dialog has the keys.

use std::cell::Cell;
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use super::app::{Action, App, Cmd, Confirm, Screen, clean};
use super::text;
use crate::cli::words::pick;

/// What a command does; `run` dispatches on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Run {
    Model,
    Connector,
    Effort,
    Rewind,
    New,
    Sessions,
    Name,
    Compact,
    Context,
    Usage,
    Pending,
    Grant,
    Bypass,
    Actions,
    Undo,
    Review,
    Subagents,
    Skills,
    Services,
    Round,
    Wakes,
    Tasks,
    Channel,
    Suggestions,
    Start,
    Hide,
    Mcp,
    Copy,
    Memory,
    Web,
    Doctor,
    Help,
    Mouse,
    Quit,
}

pub struct Command {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    /// What it takes, as the menu shows it (`[name]`, `<title>`).
    pub args: &'static str,
    pub what: &'static str,
    /// It changes the session: refused while a turn, an open or an approval runs.
    pub idle: bool,
    pub run: Run,
}

impl Command {
    /// What it does, in the screen's language.
    pub fn said(&self) -> &'static str {
        crate::cli::words::pick(spanish(self.what).unwrap_or(self.what), self.what)
    }
}

/// The Spanish of a command's `what`; every one in the table has one (a test checks it).
fn spanish(what: &str) -> Option<&'static str> {
    Some(match what {
        "switch the connector's model" => "cambiar el modelo del conector",
        "switch the connector (from the next session)" => {
            "cambiar el conector (desde la próxima sesión)"
        }
        "how hard the model thinks" => "cuánto piensa el modelo",
        "go back to before one of your messages, and restore the files changed since (Esc Esc)" => {
            "volver a antes de uno de tus mensajes y restaurar los archivos cambiados desde entonces (Esc Esc)"
        }
        "start a new session in this channel" => "empezar una sesión nueva en este canal",
        "open the drawer: your channels" => "abrir el panel: tus canales",
        "title the session" => "ponerle título a la sesión",
        "summarise the conversation now; N: compact past N % of the window" => {
            "resumir la conversación ahora; N: compactar pasado el N % de la ventana"
        }
        "how much context the session holds" => "cuánto contexto tiene la sesión",
        "tokens, cost, steps and time of the session" => {
            "tokens, costo, pasos y tiempo de la sesión"
        }
        "what waits for your approval" => "lo que espera tu aprobación",
        "the permission window: how long is left; off closes it now" => {
            "la ventana de permiso: cuánto le queda; off la cierra ya"
        }
        "bypass: Clio approves by herself, with no end; on asks you, off turns it off" => {
            "bypass: Clio aprueba sola, sin fin; on te lo pregunta, off lo apaga"
        }
        "what this session did, action by action" => "lo que hizo esta sesión, acción por acción",
        "undo this session's file changes" => "deshacer los cambios de archivos de esta sesión",
        "have a second agent check the last change (or what you say)" => {
            "que un segundo agente revise el último cambio (o lo que digas)"
        }
        "the tasks Clio handed to subagents, newest first, and where their reports are" => {
            "las tareas que Clio pasó a subagentes, las más nuevas primero, y dónde están sus informes"
        }
        "Clio's skills: list them, turn one off or on, go back a version" => {
            "las skills de Clio: listarlas, apagar o encender una, volver a una versión anterior"
        }
        "Clio's services, run on a schedule: list them, look at one, turn one off, run one now" => {
            "los servicios de Clio, que corren según un horario: listarlos, ver uno, apagar uno, correr uno ya"
        }
        "Clio's rounds: when she last looked by herself, and what she told you" => {
            "las rondas de Clio: cuándo miró sola por última vez y qué te dijo"
        }
        "the wakes Clio set herself, in every conversation: list them, cancel one" => {
            "los despertares que Clio se puso, en todas las conversaciones: listarlos, cancelar uno"
        }
        "the person's board: what Clio works on and what waits for you; close one as done or cancelled" => {
            "tu tablero: en qué trabaja Clio y qué te espera; cerrar una tarea como hecha o cancelada"
        }
        "go to one of your channels (principal: your main conversation); with no name, list them; nuevo makes one" => {
            "ir a uno de tus canales (principal: tu conversación principal); sin nombre, listarlos; nuevo crea uno"
        }
        "the ideas Clio left you: /start N puts one in your message line, /hide N hides it" => {
            "las ideas que Clio te dejó: /start N pone una en tu línea de mensaje, /hide N la oculta"
        }
        "put suggestion N in your message line, to read, change and send" => {
            "poner la sugerencia N en tu línea de mensaje, para leerla, cambiarla y enviarla"
        }
        "hide suggestion N: Clio does not suggest it again for 30 days" => {
            "ocultar la sugerencia N: Clio no la vuelve a sugerir en 30 días"
        }
        "MCP servers: list them, add one (the words of Claude Code and Codex), confirm their tools, turn one on or off, sign in" => {
            "servidores MCP: listarlos, agregar uno (con las palabras de Claude Code y Codex), confirmar sus herramientas, encender o apagar uno, iniciar sesión"
        }
        "copy the last answer (OSC 52)" => "copiar la última respuesta (OSC 52)",
        "open the memory" => "abrir la memoria",
        "open Clio's page in your browser (clio web)" => {
            "abrir la página de Clio en tu navegador (clio web)"
        }
        "check the installation" => "revisar la instalación",
        "keys and commands" => "teclas y comandos",
        "the chat takes the mouse (on, by default), or the terminal does (off)" => {
            "el chat usa el ratón (on, de fábrica), o la terminal (off)"
        }
        "close Clio" => "cerrar Clio",
        _ => return None,
    })
}

const fn c(
    name: &'static str,
    aliases: &'static [&'static str],
    args: &'static str,
    what: &'static str,
    idle: bool,
    run: Run,
) -> Command {
    Command {
        name,
        aliases,
        args,
        what,
        idle,
        run,
    }
}

pub const COMMANDS: &[Command] = &[
    c(
        "model",
        &[],
        "[name]",
        "switch the connector's model",
        true,
        Run::Model,
    ),
    c(
        "connector",
        &[],
        "[name]",
        "switch the connector (from the next session)",
        true,
        Run::Connector,
    ),
    c(
        "effort",
        &[],
        "[level]",
        "how hard the model thinks",
        true,
        Run::Effort,
    ),
    c(
        "rewind",
        &[],
        "",
        "go back to before one of your messages, and restore the files changed since (Esc Esc)",
        true,
        Run::Rewind,
    ),
    c(
        "new",
        &["clear"],
        "",
        "start a new session in this channel",
        true,
        Run::New,
    ),
    c(
        "sessions",
        &["resume"],
        "",
        "open the drawer: your channels",
        false,
        Run::Sessions,
    ),
    c("name", &[], "<title>", "title the session", true, Run::Name),
    c(
        "compact",
        &["compress"],
        "[instructions | N]",
        "summarise the conversation now; N: compact past N % of the window",
        true,
        Run::Compact,
    ),
    c(
        "context",
        &[],
        "",
        "how much context the session holds",
        false,
        Run::Context,
    ),
    c(
        "usage",
        &["cost"],
        "",
        "tokens, cost, steps and time of the session",
        false,
        Run::Usage,
    ),
    c(
        "pending",
        &[],
        "",
        "what waits for your approval",
        false,
        Run::Pending,
    ),
    c(
        "grant",
        &[],
        "[off]",
        "the permission window: how long is left; off closes it now",
        false,
        Run::Grant,
    ),
    c(
        "bypass",
        &[],
        "[on | off]",
        "bypass: Clio approves by herself, with no end; on asks you, off turns it off",
        false,
        Run::Bypass,
    ),
    c(
        "actions",
        &[],
        "",
        "what this session did, action by action",
        false,
        Run::Actions,
    ),
    c(
        "undo",
        &[],
        "",
        "undo this session's file changes",
        true,
        Run::Undo,
    ),
    c(
        "review",
        &[],
        "[what | stop]",
        "have a second agent check the last change (or what you say)",
        false,
        Run::Review,
    ),
    c(
        "subagents",
        &[],
        "",
        "the tasks Clio handed to subagents, newest first, and where their reports are",
        false,
        Run::Subagents,
    ),
    c(
        "skills",
        &[],
        "[off | on | undo | remove <name>]",
        "Clio's skills: list them, turn one off or on, go back a version",
        false,
        Run::Skills,
    ),
    c(
        "services",
        &[],
        "[show | on | off | undo | remove | run | logs <name> | enable | disable]",
        "Clio's services, run on a schedule: list them, look at one, turn one off, run one now",
        false,
        Run::Services,
    ),
    c(
        "round",
        &[],
        "",
        "Clio's rounds: when she last looked by herself, and what she told you",
        false,
        Run::Round,
    ),
    c(
        "wakes",
        &[],
        "[cancel <id>]",
        "the wakes Clio set herself, in every conversation: list them, cancel one",
        false,
        Run::Wakes,
    ),
    c(
        "tasks",
        &["tareas"],
        "[done | cancel | show <id>]",
        "the person's board: what Clio works on and what waits for you; close one as done or cancelled",
        false,
        Run::Tasks,
    ),
    c(
        "channel",
        &["canal"],
        "[name | nuevo <name> [purpose]]",
        "go to one of your channels (principal: your main conversation); with no name, list them; nuevo makes one",
        true,
        Run::Channel,
    ),
    c(
        "suggestions",
        &[],
        "",
        "the ideas Clio left you: /start N puts one in your message line, /hide N hides it",
        false,
        Run::Suggestions,
    ),
    c(
        "start",
        &[],
        "<N>",
        "put suggestion N in your message line, to read, change and send",
        false,
        Run::Start,
    ),
    c(
        "hide",
        &[],
        "<N>",
        "hide suggestion N: Clio does not suggest it again for 30 days",
        false,
        Run::Hide,
    ),
    c(
        "mcp",
        &[],
        "[get | on | off | confirm | remove | logs | login | logout <name> | allow | ask <name> <tool> | add <name> <url>]",
        "MCP servers: list them, add one (the words of Claude Code and Codex), confirm their tools, turn one on or off, sign in",
        false,
        Run::Mcp,
    ),
    c(
        "copy",
        &[],
        "",
        "copy the last answer (OSC 52)",
        false,
        Run::Copy,
    ),
    c("memory", &[], "", "open the memory", false, Run::Memory),
    c(
        "web",
        &[],
        "",
        "open Clio's page in your browser (clio web)",
        false,
        Run::Web,
    ),
    c(
        "doctor",
        &[],
        "",
        "check the installation",
        false,
        Run::Doctor,
    ),
    c("help", &[], "", "keys and commands", false, Run::Help),
    c(
        "mouse",
        &[],
        "[on | off]",
        "the chat takes the mouse (on, by default), or the terminal does (off)",
        false,
        Run::Mouse,
    ),
    // Like Ctrl-C twice: always, stopping what runs as closing does.
    c("quit", &["exit"], "", "close Clio", false, Run::Quit),
];

/// Pi's level for what the person typed (`off` … `max`, as Pi calls them).
pub fn level_of(typed: &str) -> Option<&'static str> {
    let t = typed.trim().to_lowercase();
    clio_brain::pi::launch::THINKING
        .iter()
        .find(|l| **l == t)
        .copied()
}

/// One of the person's own commands: `<config>/commands/<name>.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Custom {
    pub name: String,
    /// The file's first line when it starts with `# `.
    pub what: String,
    /// The rest of the file: what is sent.
    pub body: String,
}

/// A command file is at most this big.
pub const CUSTOM_MAX: u64 = 32 * 1024;

/// The person's commands in `dir`, by name, and the files left out (a name that is not
/// `[a-z0-9-]+`, a built-in name, too big, not text). A missing folder is no commands.
pub fn load_custom(dir: &Path) -> (Vec<Custom>, Vec<String>) {
    let (mut out, mut left) = (Vec::new(), Vec::new());
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = e.path();
        let file = e.file_name().to_string_lossy().into_owned();
        let Some(name) = file.strip_suffix(".md") else {
            continue;
        };
        let ok_name = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !ok_name || builtin(name).is_some() {
            left.push(file);
            continue;
        }
        // Only a regular file, never through a link: a FIFO or a device named `*.md` would
        // block the open or the read (the open itself never waits, see `read_regular_capped`).
        let regular = e.file_type().is_ok_and(|t| t.is_file());
        let read = regular
            .then(|| crate::cli::work::read_regular_capped(&path, CUSTOM_MAX).ok())
            .flatten();
        let Some(Ok(text)) = read.map(String::from_utf8) else {
            left.push(file);
            continue;
        };
        let (what, body) = match text.split_once('\n') {
            Some((first, rest)) if first.starts_with("# ") => (first[2..].trim(), rest),
            None if text.starts_with("# ") => (text[2..].trim(), ""),
            _ => ("", text.as_str()),
        };
        out.push(Custom {
            name: name.to_owned(),
            what: if what.is_empty() {
                pick("tu comando", "your command").to_owned()
            } else {
                what.to_owned()
            },
            body: body.trim().to_owned(),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    left.sort();
    (out, left)
}

/// What a person's command sends: its text with `$ARGUMENTS` replaced, or the arguments on a
/// line of their own after it when it has no `$ARGUMENTS`.
pub fn expand(body: &str, args: &str) -> String {
    if body.contains("$ARGUMENTS") {
        body.replace("$ARGUMENTS", args)
    } else if args.is_empty() {
        body.to_owned()
    } else {
        format!("{body}\n{args}")
    }
}

/// `/word args` as the person typed it: the word (without the slash) and the rest.
pub fn parse(input: &str) -> Option<(&str, &str)> {
    let rest = input.strip_prefix('/')?;
    let (word, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    Some((word, args.trim()))
}

pub fn builtin(word: &str) -> Option<&'static Command> {
    let w = word.to_lowercase();
    COMMANDS
        .iter()
        .find(|c| c.name == w || c.aliases.contains(&w.as_str()))
}

/// A row of the menu: a built-in or one of the person's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Builtin(usize),
    Custom(usize),
}

/// The commands whose name, alias or description has `filter`: the ones whose name or alias
/// starts with it first, built-ins before the person's.
pub fn matches(app: &App, filter: &str) -> Vec<Entry> {
    let f = filter.to_lowercase();
    let mut first = Vec::new();
    let mut then = Vec::new();
    for (i, c) in COMMANDS.iter().enumerate() {
        if c.name.starts_with(&f) || c.aliases.iter().any(|a| a.starts_with(&f)) {
            first.push(Entry::Builtin(i));
        } else if c.said().to_lowercase().contains(&f) || c.aliases.iter().any(|a| a.contains(&f)) {
            then.push(Entry::Builtin(i));
        }
    }
    for (i, c) in app.chat.customs.iter().enumerate() {
        if c.name.starts_with(&f) {
            first.push(Entry::Custom(i));
        } else if c.what.to_lowercase().contains(&f) {
            then.push(Entry::Custom(i));
        }
    }
    first.extend(then);
    first
}

fn entry_name(app: &App, e: Entry) -> String {
    match e {
        Entry::Builtin(i) => COMMANDS[i].name.to_owned(),
        Entry::Custom(i) => app.chat.customs[i].name.clone(),
    }
}

/// What a command picks from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// What is applied (`claude-sonnet-5-5`, `low`, `opencode`).
    pub value: String,
    /// How it is shown.
    pub label: String,
    /// Why it cannot be chosen, if it cannot.
    pub blocked: Option<String>,
    pub current: bool,
}

/// The menu over the composer: the commands that match what is typed, or the choices of one.
#[derive(Debug, Default)]
pub struct Menu {
    pub sel: usize,
    /// A command's choices; `None` while they load.
    pub pick: Option<(Run, Option<Vec<Choice>>)>,
    /// What the picker says under its choices (where they came from).
    pub note: Option<String>,
    /// Where the last draw put the rows: the area, the first row shown, and what the rows said.
    pub rows_at: Cell<(Rect, usize, u64)>,
}

/// The most rows the menu shows; past them it scrolls.
pub const MENU_ROWS: usize = 8;

/// The menu opens when `/` is the first thing typed in an empty composer; the person's commands
/// are read again each time.
pub fn open(app: &mut App) -> Vec<Cmd> {
    app.chat.menu = Some(Menu::default());
    vec![Cmd::LoadCommands]
}

/// After the composer changed: the menu closes when the text no longer starts with `/`, and a
/// command's choices give way to the list again when the text changes.
pub fn sync(app: &mut App, before: &str) {
    let c = &mut app.chat;
    if !c.input.starts_with('/') {
        c.menu = None;
    } else if let Some(m) = &mut c.menu
        && c.input != before
    {
        m.pick = None;
        m.note = None;
        m.sel = 0;
    }
}

/// How many rows the menu has now.
fn len(app: &App) -> usize {
    match app.chat.menu.as_ref().map(|m| &m.pick) {
        Some(Some((_, Some(items)))) => items.len(),
        Some(Some((_, None))) => 0,
        Some(None) => matches(app, filter(app)).len(),
        None => 0,
    }
}

fn filter(app: &App) -> &str {
    parse(&app.chat.input).map_or("", |(w, _)| w)
}

/// The keys the open menu takes: ↑ ↓ move, Tab completes, Enter runs, Esc closes it (the text
/// stays). `None`: not a menu key, it goes on to the composer.
pub fn key(app: &mut App, k: &KeyEvent) -> Option<Vec<Cmd>> {
    app.chat.menu.as_ref()?;
    if k.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return None;
    }
    let n = len(app);
    let m = app.chat.menu.as_mut()?;
    match k.code {
        KeyCode::Esc => {
            // Esc Esc wrote `/rewind` itself: closing its list leaves nothing behind.
            if matches!(m.pick, Some((Run::Rewind, _))) && app.chat.input == "/rewind" {
                app.chat.set_input(String::new());
            }
            app.chat.menu = None;
        }
        KeyCode::Up => m.sel = m.sel.checked_sub(1).unwrap_or(n.saturating_sub(1)),
        KeyCode::Down => m.sel = if m.sel + 1 >= n { 0 } else { m.sel + 1 },
        KeyCode::Tab if m.pick.is_none() => {
            let sel = m.sel;
            if let Some(e) = matches(app, filter(app)).get(sel).copied() {
                let name = entry_name(app, e);
                app.chat.set_input(format!("/{name} "));
                let m = app.chat.menu.get_or_insert_with(Menu::default);
                m.sel = 0;
            }
        }
        KeyCode::Enter => return Some(enter(app)),
        _ => return None,
    }
    Some(vec![])
}

/// Enter: the choice under the cursor, or the command typed whole, or the one selected.
pub fn enter(app: &mut App) -> Vec<Cmd> {
    if let Some(Menu {
        pick: Some((run, Some(items))),
        sel,
        ..
    }) = &app.chat.menu
    {
        let Some(choice) = items.get(*sel) else {
            return vec![];
        };
        if let Some(why) = &choice.blocked {
            app.flash = Some(clean(why));
            return vec![];
        }
        let (run, value) = (*run, choice.value.clone());
        return start(app, Target::Builtin(run), &value);
    }
    if matches!(&app.chat.menu, Some(Menu { pick: Some(_), .. })) {
        return vec![];
    }
    let Some((word, args)) = parse(&app.chat.input) else {
        return vec![];
    };
    let (word, args) = (word.to_owned(), args.to_owned());
    if let Some(t) = find(app, &word) {
        return start(app, t, &args);
    }
    // With arguments only a whole name runs: `/m sonnet` must not become `/model sonnet`.
    let sel = app.chat.menu.as_ref().map_or(0, |m| m.sel);
    match app
        .chat
        .menu
        .as_ref()
        .filter(|_| args.is_empty())
        .and_then(|_| matches(app, &word).get(sel).copied())
    {
        Some(Entry::Builtin(i)) => start(app, Target::Builtin(COMMANDS[i].run), &args),
        Some(Entry::Custom(i)) => start(app, Target::Custom(i), &args),
        None => {
            app.flash = Some(crate::tr!(
                "no existe el comando /{}",
                "no such command: /{}",
                clean(&word)
            ));
            vec![]
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Builtin(Run),
    Custom(usize),
}

/// The command called exactly `word` (name or alias); a built-in wins over a file of that name.
pub fn find(app: &App, word: &str) -> Option<Target> {
    builtin(word).map(|c| Target::Builtin(c.run)).or_else(|| {
        app.chat
            .customs
            .iter()
            .position(|c| c.name == word)
            .map(Target::Custom)
    })
}

fn command(run: Run) -> &'static Command {
    COMMANDS
        .iter()
        .find(|c| c.run == run)
        .unwrap_or(&COMMANDS[0])
}

/// `/rewind` after its list: `<entry> <n>` is the message chosen and how many files changed after
/// it. With none the conversation goes back at once; with some, what to restore is asked
/// (`both`, `chat`, `files` and the entry), as Claude Code does.
fn rewind_step(app: &mut App, args: &str) -> Vec<Cmd> {
    let words: Vec<&str> = args.split_whitespace().collect();
    let (entry, chat, files) = match words.as_slice() {
        ["both", e] => (*e, true, true),
        ["chat", e] => (*e, true, false),
        ["files", e] => (*e, false, true),
        [e, n, ..] if n.parse::<usize>().is_ok_and(|n| n > 0) => {
            let n: usize = n.parse().unwrap_or(0);
            let files = match n {
                1 => pick("1 archivo", "1 file"),
                _ => pick("los archivos", "the files"),
            };
            let ask = |what: &str, label: String| Choice {
                value: format!("{what} {e}"),
                label,
                blocked: None,
                current: false,
            };
            let m = app.chat.menu.get_or_insert_with(Menu::default);
            m.pick = Some((
                Run::Rewind,
                Some(vec![
                    ask(
                        "both",
                        crate::tr!("volver y restaurar {files}", "go back and restore {files}"),
                    ),
                    ask(
                        "chat",
                        pick(
                            "volver, dejar los archivos como están",
                            "go back, keep the files as they are",
                        )
                        .into(),
                    ),
                    ask(
                        "files",
                        crate::tr!(
                            "restaurar solo {files}, dejar la conversación",
                            "restore {files} only, keep the conversation"
                        ),
                    ),
                ]),
            ));
            m.sel = 0;
            m.note = Some(if n == 1 {
                pick(
                    "1 archivo cambió después de ese mensaje",
                    "1 file changed after that message",
                )
                .to_owned()
            } else {
                crate::tr!(
                    "{n} archivos cambiaron después de ese mensaje",
                    "{n} files changed after that message"
                )
            });
            return vec![];
        }
        [e, ..] => (*e, true, false),
        [] => return vec![],
    };
    app.chat.menu = None;
    app.chat.set_input(String::new());
    vec![Cmd::Rewind {
        session: app.chat.session_id.clone(),
        entry: entry.to_owned(),
        chat,
        files,
    }]
}

/// Runs a command with what was typed after it. One that changes the session waits for the
/// chat to be idle (`App::busy` says why); the text then stays where it was.
pub fn start(app: &mut App, target: Target, args: &str) -> Vec<Cmd> {
    // `/compact N` only saves the cap: it waits for nothing.
    if target == Target::Builtin(Run::Compact)
        && !args.is_empty()
        && args.bytes().all(|b| b.is_ascii_digit())
    {
        return set_cap(app, args);
    }
    let custom = match target {
        Target::Custom(i) => Some(app.chat.customs[i].clone()),
        Target::Builtin(run) => {
            if command(run).idle && app.busy() {
                return vec![];
            }
            None
        }
    };
    let done = |app: &mut App| {
        app.chat.menu = None;
        app.chat.set_input(String::new());
    };
    if let Some(cmd) = custom {
        done(app);
        return super::chat::send_text(app, expand(&cmd.body, args));
    }
    let Target::Builtin(run) = target else {
        return vec![];
    };
    let draft = app.chat.session_id.is_empty();
    let choices = |app: &mut App, run| {
        let m = app.chat.menu.get_or_insert_with(Menu::default);
        m.pick = Some((run, None));
        m.sel = 0;
        vec![Cmd::Choices(run)]
    };
    match run {
        Run::Rewind if draft => {
            app.flash = Some(pick("aún no hay a dónde volver", "nothing to go back to yet").into());
            return vec![];
        }
        Run::Model | Run::Connector | Run::Effort | Run::Rewind if args.is_empty() => {
            return choices(app, run);
        }
        Run::Rewind => return rewind_step(app, args),
        Run::Model => {
            done(app);
            return vec![Cmd::SetModel(args.to_owned())];
        }
        Run::Connector => {
            done(app);
            return vec![Cmd::SetConnector(args.to_owned())];
        }
        Run::Effort => {
            let Some(level) = level_of(args) else {
                app.flash = Some(crate::tr!(
                    "esfuerzo desconocido «{}»: {}",
                    "unknown effort \"{}\": {}",
                    clean(args),
                    clio_brain::pi::launch::THINKING.join(", ")
                ));
                return vec![];
            };
            done(app);
            return vec![Cmd::SetEffort(level.to_owned())];
        }
        Run::Name if args.is_empty() => {
            app.flash = Some(
                pick(
                    "escribe el título: /name <título>",
                    "type the title: /name <title>",
                )
                .into(),
            );
            return vec![];
        }
        Run::Start | Run::Hide if args.is_empty() => {
            app.flash = Some(crate::tr!(
                "escribe el número: /{} N",
                "type the number: /{} N",
                command(run).name
            ));
            return vec![];
        }
        Run::Name | Run::Compact | Run::Actions | Run::Undo if draft => {
            app.flash = Some(
                pick(
                    "la sesión empieza con tu primer mensaje: aún no hay nada",
                    "the session starts with your first message: there is nothing yet",
                )
                .into(),
            );
            return vec![];
        }
        _ => {}
    }
    done(app);
    let id = app.chat.session_id.clone();
    match run {
        Run::New => super::sessions::open_new(app),
        Run::Sessions => {
            app.screen = Screen::Sessions;
            vec![]
        }
        Run::Name => vec![Cmd::SessionName(args.to_owned())],
        // Taken by `rewind_step` before.
        Run::Rewind => vec![],
        Run::Compact => {
            app.chat.compacting = true;
            app.chat.items.push(super::chat::Item::Note(
                pick("compactando el contexto…", "compacting the context…").into(),
            ));
            vec![Cmd::Compact(args.to_owned())]
        }
        Run::Context | Run::Usage => {
            app.modal = Some(numbers(app, run == Run::Context));
            if run == Run::Usage {
                vec![Cmd::AgentUsage, Cmd::DayUsage]
            } else {
                vec![]
            }
        }
        Run::Pending => vec![Cmd::LoadPending { session: id }],
        Run::Grant => match args {
            "" | "off" => vec![Cmd::Grant {
                arg: args.to_owned(),
                session: id,
            }],
            _ => {
                app.flash = Some(
                    pick(
                        "/grant muestra la ventana de permiso; /grant off la cierra",
                        "/grant shows the permission window; /grant off closes it",
                    )
                    .into(),
                );
                vec![]
            }
        },
        Run::Bypass => match args {
            "" | "on" | "off" => vec![Cmd::Bypass {
                arg: args.to_owned(),
                session: id,
            }],
            _ => {
                app.flash = Some(
                    pick(
                        "/bypass lo muestra con lo que aprobó; /bypass on te lo pregunta; /bypass off lo apaga",
                        "/bypass shows it and what it approved; /bypass on asks you; /bypass off turns it off",
                    )
                    .into(),
                );
                vec![]
            }
        },
        Run::Review => super::review::command(app, args),
        Run::Subagents => {
            app.modal = Some(super::subagents::modal(app));
            vec![]
        }
        Run::Skills => match args.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["remove", name] => {
                app.confirm = Some(Confirm::new(
                    Action::RemoveSkill,
                    (*name).to_owned(),
                    0,
                    String::new(),
                ));
                vec![]
            }
            _ => vec![Cmd::Skills(args.to_owned())],
        },
        Run::Services => match args.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["remove", name] => {
                app.confirm = Some(Confirm::new(
                    Action::RemoveService,
                    (*name).to_owned(),
                    0,
                    String::new(),
                ));
                vec![]
            }
            _ => vec![Cmd::Services(args.to_owned())],
        },
        Run::Round => vec![Cmd::Round],
        Run::Wakes => vec![Cmd::Wakes(args.trim().to_owned())],
        Run::Tasks => vec![Cmd::Tasks(args.trim().to_owned())],
        Run::Channel => match args.split_whitespace().next().unwrap_or("") {
            "" => vec![Cmd::Channels],
            // The person's own act on a channel (S-90): `channels::act` checks the rest.
            "nuevo" | "new" | "renombrar" | "rename" | "archivar" | "archive" | "desarchivar"
            | "unarchive" => vec![Cmd::ChannelAct(args.trim().to_owned())],
            // Its key or its name (`channels::key_of` finds it, the exact key first; never a path).
            _ => match args.trim().trim_matches(['"', '«', '»']).trim() {
                name if clio_toolhost::channels::valid_display(name) => {
                    super::sessions::open_channel(app, name)
                }
                _ => {
                    app.flash = Some(
                        pick(
                            "un canal se nombra por su clave o su nombre, en una línea",
                            "a channel is named by its key or its name, in one line",
                        )
                        .into(),
                    );
                    vec![]
                }
            },
        },
        Run::Suggestions => vec![Cmd::Suggestions(String::new())],
        Run::Hide => vec![Cmd::Suggestions(format!("hide {args}"))],
        Run::Start => vec![Cmd::SuggestionStart(args.to_owned())],
        Run::Mcp => match args.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["remove", name] => {
                app.confirm = Some(Confirm::new(
                    Action::RemoveMcp,
                    (*name).to_owned(),
                    0,
                    String::new(),
                ));
                vec![]
            }
            // The tools as the server described them are read from disk first, then asked about.
            ["confirm", name] => vec![Cmd::McpConfirm((*name).to_owned())],
            ["login", ..] => vec![Cmd::McpLogin(args.to_owned())],
            _ => vec![Cmd::Mcp(args.to_owned())],
        },
        Run::Actions => vec![Cmd::LoadActions { run: id }],
        Run::Undo => {
            let mut c = Confirm::new(Action::UndoSession, id, 0, app.chat.workspace.clone());
            c.note = Some(
                pick(
                    "Lo que cambió la sesión vuelve a como estaba.",
                    "What the session changed goes back as it was.",
                )
                .into(),
            );
            app.confirm = Some(c);
            vec![]
        }
        Run::Copy => match last_answer(app) {
            Some(text) => {
                app.flash = Some(pick("copiado", "copied").into());
                vec![Cmd::Clipboard(text)]
            }
            None => {
                app.flash = Some(
                    pick(
                        "aún no hay ninguna respuesta que copiar",
                        "there is no answer to copy yet",
                    )
                    .into(),
                );
                vec![]
            }
        },
        Run::Memory => super::memory::opened(app),
        Run::Web => vec![Cmd::Web],
        Run::Doctor => {
            app.screen = Screen::Doctor;
            app.doctor.loading = true;
            vec![Cmd::RunDoctor]
        }
        Run::Help => {
            app.open_help();
            vec![]
        }
        Run::Mouse => match args {
            "on" | "off" => {
                app.mouse = args == "on";
                vec![Cmd::SetMouse(app.mouse)]
            }
            _ => {
                let said = if app.mouse {
                    pick(
                        "el ratón está encendido: el trackpad desplaza el chat y arrastrar selecciona y copia texto; /mouse off se lo deja a la terminal",
                        "the mouse is on: the trackpad scrolls the chat and dragging selects and copies text; /mouse off leaves it to the terminal",
                    )
                } else {
                    pick(
                        "el ratón está apagado: la terminal selecciona texto; /mouse on deja que el chat lo use",
                        "the mouse is off: the terminal selects text; /mouse on lets the chat take it",
                    )
                };
                app.flash = Some(said.into());
                vec![]
            }
        },
        Run::Quit => {
            app.quit = true;
            vec![]
        }
        Run::Model | Run::Connector | Run::Effort => vec![],
    }
}

/// The agent's last answer, as the screen shows it: what the model wrote can carry escapes,
/// control and invisible or bidi characters, and a clipboard is pasted into other terminals.
fn last_answer(app: &App) -> Option<String> {
    app.chat.items.iter().rev().find_map(|i| match i {
        super::chat::Item::Assistant { text, .. } if !text.trim().is_empty() => {
            Some(super::sanitize::multiline(text))
        }
        _ => None,
    })
}

/// `/compact N`: past N % of the model's window Clio compacts between turns, from now on.
fn set_cap(app: &mut App, args: &str) -> Vec<Cmd> {
    app.chat.menu = None;
    app.chat.set_input(String::new());
    match args.parse::<u64>() {
        Ok(n) if (30..=80).contains(&n) => vec![Cmd::SetCap(n)],
        _ => {
            app.chat.items.push(super::chat::Item::Note(crate::tr!(
                "el tope va de 30 a 80 % de la ventana (/compact 50 es la mitad): se queda en {} %",
                "the cap goes from 30 to 80 % of the window (/compact 50 is half): it stays at {} %",
                (app.context_cap_ratio() * 100.0).round()
            )));
            vec![]
        }
    }
}

/// The session's numbers, from Pi's own totals: what `/context` and `/usage` show (the context
/// and usage screens belong to the builtin loop's runs).
fn numbers(app: &App, context: bool) -> Modal {
    use crate::cli::usage::{self, tokens};
    let c = &app.chat;
    let s = c.snapshot(app.now_ms, app.fallback());
    let t = c.meter.total();
    let pct = s.ctx_percent().map_or_else(
        || pick("aún sin datos", "no data yet").to_owned(),
        |p| format!("{p} %"),
    );
    let lines = if context {
        vec![
            crate::tr!(
                "contexto      {} de {} tokens ({pct})",
                "context       {} of {} tokens ({pct})",
                s.ctx.map_or_else(|| "?".to_owned(), tokens),
                tokens(s.window)
            ),
            crate::tr!(
                "compactado    {} vez/veces",
                "compacted     {} time(s)",
                c.meter.compactions
            ),
            crate::tr!(
                "tope          {} tokens ({} % de la ventana): pasado él, Clio compacta entre turnos",
                "cap           {} tokens ({} % of the window): past it Clio compacts between turns",
                tokens(app.context_cap()),
                (app.context_cap_ratio() * 100.0).round()
            ),
            String::new(),
            pick(
                "/compact resume la conversación y libera contexto; /compact N pone el tope en N % de la ventana (30 a 80).",
                "/compact summarises the conversation and frees context; /compact N sets the cap to N % of the window (30 to 80).",
            )
            .to_owned(),
        ]
    } else {
        vec![
            crate::tr!(
                "entrada       {} tokens",
                "input         {} tokens",
                tokens(t.input)
            ),
            crate::tr!(
                "en caché      {} tokens",
                "cached        {} tokens",
                tokens(t.cache_read)
            ),
            cache_line(&t),
            crate::tr!(
                "salida        {} tokens",
                "output        {} tokens",
                tokens(t.output)
            ),
            crate::tr!(
                "costo         {}{}",
                "cost          {}{}",
                app.theme.worth(&s.spent),
                usage::covered(&s.spent)
            ),
            crate::tr!("pasos         {}", "steps         {}", s.steps),
            crate::tr!(
                "tiempo        {}",
                "time          {}",
                usage::duration(s.secs)
            ),
            crate::tr!("contexto      {pct}", "context       {pct}"),
        ]
        .into_iter()
        .chain(super::review::usage_line(app))
        .chain(super::subagents::usage_line(app))
        .collect()
    };
    let title = if context {
        pick("Contexto", "Context")
    } else {
        pick("Uso", "Usage")
    };
    Modal::text(title, lines)
}

/// The cache hit rate: cache-read tokens over every prompt token (input, cache read and cache
/// write), or that the provider reported no cache use (not 0 %).
fn cache_line(t: &clio_brain::pi::rpc::Usage) -> String {
    use crate::cli::usage::tokens;
    let prompt = t.input + t.cache_read + t.cache_write;
    if t.cache_read + t.cache_write == 0 {
        return pick(
            "caché         el proveedor no reportó ninguno",
            "cache hit     none reported by the provider",
        )
        .to_owned();
    }
    let pct = (u128::from(t.cache_read) * 100 + u128::from(prompt) / 2) / u128::from(prompt);
    crate::tr!(
        "caché         {pct} % del prompt ({} tokens leídos de la caché)",
        "cache hit     {pct} % of the prompt ({} tokens read from cache)",
        tokens(t.cache_read)
    )
}

/// A row of the menu: its head, what it does, whether it is the current one, whether it is blocked.
type Row = (String, String, bool, bool);

/// The menu's rows, and what it says when it has none.
fn rows(app: &App, m: &Menu) -> (Vec<Row>, Option<String>) {
    let mut rows: Vec<Row> = Vec::new();
    let mut empty = None;
    match &m.pick {
        Some((_, None)) => empty = Some(pick("cargando…", "loading…").to_owned()),
        Some((run, Some(items))) => {
            for ch in items {
                let note = ch.blocked.clone().unwrap_or_default();
                rows.push((ch.label.clone(), note, ch.current, ch.blocked.is_some()));
            }
            if items.is_empty() {
                empty = Some(crate::tr!(
                    "/{} no tiene opciones aquí",
                    "/{} has no choices here",
                    command(*run).name
                ));
            }
        }
        None => {
            let f = filter(app);
            for e in matches(app, f) {
                let (name, args, what) = match e {
                    Entry::Builtin(i) => {
                        let c = &COMMANDS[i];
                        (c.name.to_owned(), c.args, c.said().to_owned())
                    }
                    Entry::Custom(i) => {
                        let c = &app.chat.customs[i];
                        (c.name.clone(), "", c.what.clone())
                    }
                };
                let head = if args.is_empty() {
                    format!("/{name}")
                } else {
                    format!("/{name} {args}")
                };
                rows.push((head, what, false, false));
            }
            if rows.is_empty() {
                empty = Some(crate::tr!(
                    "ningún comando coincide con «{}»",
                    "no commands match \"{}\"",
                    clean(f)
                ));
            }
        }
    }
    (rows, empty)
}

/// What the rows say, so a click is matched against the rows that were drawn.
fn rows_id(rows: &[Row]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    rows.hash(&mut h);
    h.finish()
}

/// The menu, drawn over the conversation (from `top` down) just above the status line and the
/// composer (`input`), as wide as it.
pub fn draw(f: &mut Frame, input: Rect, top: u16, app: &App) {
    let Some(m) = &app.chat.menu else {
        return;
    };
    let t = app.theme;
    let (rows, empty) = rows(app, m);
    // Over the conversation, leaving the status line under it (it says why a command did not run).
    let bottom = input.y.saturating_sub(1);
    let room = usize::from(bottom.saturating_sub(top).saturating_sub(2));
    let shown = rows.len().clamp(1, MENU_ROWS).min(room);
    if shown == 0 {
        return;
    }
    let h = u16::try_from(shown).unwrap_or(1) + 2;
    let area = Rect::new(input.x, bottom.saturating_sub(h), input.width, h);
    let first = (m.sel + 1).saturating_sub(shown);
    m.rows_at.set((
        Rect::new(
            area.x + 1,
            area.y + 1,
            area.width.saturating_sub(2),
            u16::try_from(shown).unwrap_or(1),
        ),
        first,
        rows_id(&rows),
    ));
    let w = usize::from(area.width.saturating_sub(2));
    let head_w = rows
        .iter()
        .map(|(h, ..)| text::width(&clean(h)))
        .max()
        .unwrap_or(0)
        .min(w / 2)
        + 2;
    let mut lines = Vec::new();
    if let Some(e) = empty {
        lines.push(Line::from(Span::styled(format!(" {e}"), t.dim())));
    }
    // `/rewind`'s list has columns of its own.
    let rewind = match &m.pick {
        Some((Run::Rewind, Some(items))) if items.iter().all(|c| rewind_row(c).is_some()) => {
            Some(items)
        }
        _ => None,
    };
    if let Some(items) = rewind {
        lines.extend(rewind_lines(app, items, m.sel, first, shown, w));
    }
    let generic = if rewind.is_some() { 0 } else { shown };
    for (i, (head, what, current, blocked)) in rows.iter().enumerate().skip(first).take(generic) {
        let mark = if *current { t.open_mark() } else { " " };
        let head = text::fit(&clean(head), head_w - 2, t.ellipsis());
        let pad = " ".repeat(head_w - text::width(&head));
        let what = text::fit(&clean(what), w.saturating_sub(head_w + 4), t.ellipsis());
        let used = 3 + text::width(&head) + pad.len() + text::width(&what);
        let fill = " ".repeat(w.saturating_sub(used));
        let line = if i == m.sel {
            let s = t.selection();
            Line::from(vec![Span::styled(
                format!(" {mark} {head}{pad}{what}{fill}"),
                s,
            )])
        } else {
            let head_style = if *blocked { t.dim() } else { t.bold() };
            Line::from(vec![
                Span::styled(format!(" {mark} "), t.accent_line()),
                Span::styled(head, head_style),
                Span::raw(pad),
                Span::styled(what, if *blocked { t.warn() } else { t.dim() }),
            ])
        };
        lines.push(line);
    }
    f.render_widget(Clear, area);
    let (title, keys) = match &m.pick {
        Some((run, _)) => (
            format!(" /{} ", command(*run).name),
            pick(" Enter elige · Esc cierra ", " Enter picks · Esc closes "),
        ),
        None => (
            String::new(),
            pick(
                " Tab completa · Enter corre · Esc cierra ",
                " Tab completes · Enter runs · Esc closes ",
            ),
        ),
    };
    let mut block = Block::new()
        .borders(Borders::ALL)
        .border_set(t.border())
        .border_style(t.accent_line())
        .title_bottom(Line::from(Span::styled(keys, t.dim())).right_aligned());
    if let (Some(n), Some(_)) = (&m.note, &m.pick) {
        let room = w.saturating_sub(text::width(keys) + 2);
        let n = text::fit(&format!(" {} ", clean(n)), room, t.ellipsis());
        block = block.title_bottom(Line::from(Span::styled(n, t.dim())).left_aligned());
    }
    if !title.is_empty() {
        block = block.title(Span::styled(title, t.bold()));
    }
    f.render_widget(Paragraph::new(lines).block(block), area);
}

/// A row of `/rewind`'s list: how many files changed after the message and when it was sent
/// (its value is `<entry> <files> <sent ms>`); `None` for the question that follows it.
fn rewind_row(c: &Choice) -> Option<(usize, i64)> {
    let mut words = c.value.split(' ').skip(1);
    Some((words.next()?.parse().ok()?, words.next()?.parse().ok()?))
}

/// `/rewind`'s list in three columns: how long ago each message was sent (quiet), the message
/// with all the width left, and the files changed since, on the right in the accent color.
fn rewind_lines(
    app: &App,
    items: &[Choice],
    sel: usize,
    first: usize,
    shown: usize,
    w: usize,
) -> Vec<Line<'static>> {
    let t = app.theme;
    let now = crate::cli::now_ms();
    let cols: Vec<(String, String)> = items
        .iter()
        .map(|c| {
            let (n, at) = rewind_row(c).unwrap_or((0, i64::MAX));
            let age = if at == i64::MAX {
                String::new()
            } else {
                super::sessions::ago(now, at)
            };
            let files = match n {
                0 => String::new(),
                1 => pick("1 archivo", "1 file").to_owned(),
                n => crate::tr!("{n} archivos", "{n} files"),
            };
            (age, files)
        })
        .collect();
    let age_w = cols.iter().map(|(a, _)| text::width(a)).max().unwrap_or(0);
    let files_w = cols.iter().map(|(_, f)| text::width(f)).max().unwrap_or(0);
    // The mark, the age, two spaces, the message, two spaces, the files and one space.
    let msg_w = w.saturating_sub(3 + age_w + 2 + 2 + files_w + 1);
    items
        .iter()
        .zip(cols)
        .enumerate()
        .skip(first)
        .take(shown)
        .map(|(i, (c, (age, files)))| {
            let age = format!("{age:<age_w$}");
            let msg = text::fit(&clean(&c.label), msg_w, t.ellipsis());
            let files = format!("{files:>files_w$}");
            let fill = " ".repeat(msg_w.saturating_sub(text::width(&msg)) + 2);
            if i == sel {
                Line::from(Span::styled(
                    format!(" {} {age}  {msg}{fill}{files} ", t.open_mark()),
                    t.selection(),
                ))
            } else {
                Line::from(vec![
                    Span::raw("   "),
                    Span::styled(age, t.dim()),
                    Span::raw("  "),
                    Span::raw(msg),
                    Span::raw(fill),
                    Span::styled(files, t.accent()),
                    Span::raw(" "),
                ])
            }
        })
        .collect()
}

/// A click on a row of the menu runs it, as Enter would; only when the rows are still the ones
/// that were drawn (a click on "loading…" never picks a choice that came after it).
pub fn click(app: &mut App, x: u16, y: u16) -> Option<Vec<Cmd>> {
    let m = app.chat.menu.as_ref()?;
    let (area, first, drawn) = m.rows_at.get();
    if !area.contains(ratatui::layout::Position::new(x, y)) {
        return None;
    }
    let i = first + usize::from(y - area.y);
    if i >= len(app) || rows_id(&rows(app, m).0) != drawn {
        return Some(vec![]);
    }
    if let Some(m) = &mut app.chat.menu {
        m.sel = i;
    }
    Some(enter(app))
}

/// A box of lines over the chat (`/context`, `/usage`, `/pending`, `/actions`): ↑ ↓ and the
/// page keys move in it, Esc or q closes it. In `/pending` each line is an item set aside, and
/// Enter opens the box of the one selected, the same box (and rules) Clio opens by herself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Modal {
    pub title: String,
    pub lines: Vec<String>,
    /// `/pending`: the box of each line.
    pub picks: Vec<Pick>,
    /// A last line, under the list.
    pub foot: Option<String>,
    pub sel: usize,
    pub scroll: usize,
    /// How far the last draw let it scroll.
    pub max: Cell<usize>,
    /// The first columns of each line are a lead (`/actions`: time, tool, outcome); the rest is
    /// a command, in the code color, and its wrapped rows start under it. 0: plain lines.
    pub hang: usize,
}

impl Modal {
    pub fn text(title: &str, lines: Vec<String>) -> Self {
        Self {
            title: title.to_owned(),
            lines,
            picks: vec![],
            foot: None,
            sel: 0,
            scroll: 0,
            max: Cell::new(0),
            hang: 0,
        }
    }
}

/// A line of `/pending`: what its box needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub id: String,
    /// Its «class» and what it does.
    pub what: String,
    /// A change to a block, a skill or a service: shown whole.
    pub block: Option<super::ask::BlockAsk>,
    /// A secret request: (name, destination, why), typed into its own box.
    pub secret: Option<(String, String, String)>,
    /// The judge flagged the session: the secret box says so.
    pub suspect: bool,
}

impl Pick {
    pub fn new(id: &str, what: &str) -> Self {
        Self {
            id: id.to_owned(),
            what: what.to_owned(),
            block: None,
            secret: None,
            suspect: false,
        }
    }
}

pub fn modal_key(app: &mut App, k: &KeyEvent) -> Vec<Cmd> {
    let Some(m) = app.modal.as_mut() else {
        return vec![];
    };
    let picks = m.picks.len();
    match k.code {
        KeyCode::Esc | KeyCode::Char('q') => app.modal = None,
        KeyCode::Enter if picks > 0 => {
            let p = m.picks[m.sel.min(picks - 1)].clone();
            app.modal = None;
            // Already in a box: that box comes to the front, it is not asked twice.
            let mine = |c: &super::app::Confirm| c.id == p.id || c.more.contains(&p.id);
            if app.confirm.as_ref().is_some_and(mine)
                || app.chat.approvals.card.as_ref().is_some_and(mine)
            {
                return vec![];
            }
            if let Some(c) = app
                .asks
                .iter()
                .position(mine)
                .and_then(|i| app.asks.remove(i))
            {
                app.asks.push_front(c);
                super::app::next_ask(app);
                return vec![];
            }
            app.prompts
                .retain(|q| !matches!(q, super::ask::Prompt::Secret(s) if s.id == p.id));
            let session = app.chat.session_id.clone();
            // A secret is typed into its own box, never approved like an action.
            if let Some((name, dest, why)) = &p.secret {
                let s = super::ask::SecretAsk::new(&p.id, &session, (name, dest, why), p.suspect);
                app.offer(super::ask::Prompt::Secret(s));
                return vec![];
            }
            // Its card as when Clio asks by herself, with what a yes does: it opens a window too.
            app.chat.approvals.suspect |= p.suspect;
            if let Some(c) = super::approvals::one_box(app, vec![(p.id, p.what, p.block)]) {
                super::approvals::show_card(app, c);
            }
        }
        KeyCode::Enter => app.modal = None,
        KeyCode::Up if picks > 0 => m.sel = m.sel.saturating_sub(1),
        KeyCode::Down if picks > 0 => m.sel = (m.sel + 1).min(picks - 1),
        KeyCode::Up => m.scroll = m.scroll.saturating_sub(1),
        KeyCode::Down => m.scroll = (m.scroll + 1).min(m.max.get()),
        KeyCode::PageUp => m.scroll = m.scroll.saturating_sub(10),
        KeyCode::PageDown => m.scroll = (m.scroll + 10).min(m.max.get()),
        _ => {}
    }
    vec![]
}

/// The box, centered: a line too long for it wraps (one that fits keeps its spaces, so columns
/// stay lined up), a list keeps one row per line; it scrolls past the screen.
pub fn draw_modal(f: &mut Frame, area: Rect, app: &App, m: &Modal) {
    let t = app.theme;
    let w = area.width.saturating_sub(6).min(76);
    let inner = usize::from(w.saturating_sub(6)).max(1);
    let mut rows: Vec<Line<'static>> = Vec::new();
    for (i, l) in m.lines.iter().enumerate() {
        let l = clean(l);
        if !m.picks.is_empty() {
            let mark = if i == m.sel { t.sel() } else { " " };
            let row = text::fit(&format!("{mark} {l}"), inner, t.ellipsis());
            let pad = " ".repeat(inner.saturating_sub(text::width(&row)));
            let style = if i == m.sel { t.selection() } else { t.plain() };
            rows.push(Line::from(Span::styled(format!("{row}{pad}"), style)));
        } else if m.hang > 0 && inner > m.hang + 8 {
            let cut = l.char_indices().nth(m.hang).map_or(l.len(), |(b, _)| b);
            let (lead, cmd) = l.split_at(cut);
            for (j, row) in text::wrap(cmd, inner - m.hang).into_iter().enumerate() {
                let lead = if j == 0 {
                    Span::styled(lead.to_owned(), t.dim())
                } else {
                    Span::raw(" ".repeat(m.hang))
                };
                rows.push(Line::from(vec![lead, Span::styled(row, t.code())]));
            }
        } else if text::width(&l) <= inner {
            rows.push(Line::from(l));
        } else {
            rows.extend(text::wrap(&l, inner).into_iter().map(Line::from));
        }
    }
    // Room for the border, the foot and the keys.
    let fixed = if m.foot.is_some() { 6 } else { 4 };
    let room = usize::from(area.height.saturating_sub(4 + fixed)).max(1);
    let max = rows.len().saturating_sub(room);
    m.max.set(max);
    let first = if m.picks.is_empty() {
        m.scroll.min(max)
    } else {
        (m.sel + 1).saturating_sub(room)
    };
    let mut lines: Vec<Line<'static>> = rows.into_iter().skip(first).take(room).collect();
    if let Some(foot) = &m.foot {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            text::fit(&clean(foot), inner, t.ellipsis()),
            t.dim(),
        )));
    }
    let d = format!("   {}   ", t.dot());
    let mut hint = vec![];
    if !m.picks.is_empty() {
        hint.push(Span::styled("Enter", t.key()));
        hint.push(Span::styled(
            pick(" preguntar por este", " ask about this one"),
            t.dim(),
        ));
        hint.push(Span::styled(d.clone(), t.dim()));
    } else if max > 0 {
        hint.push(Span::styled(format!("{}{}", t.up(), t.down()), t.key()));
        hint.push(Span::styled(pick(" mover", " move"), t.dim()));
        hint.push(Span::styled(d.clone(), t.dim()));
    }
    hint.push(Span::styled("Esc", t.key()));
    hint.push(Span::styled(pick(" cerrar", " close"), t.dim()));
    lines.push(Line::from(""));
    lines.push(Line::from(hint));
    let h = u16::try_from(lines.len() + 4).unwrap_or(u16::MAX);
    let r = super::app::centered(area, w, h);
    f.render_widget(Clear, r);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_set(t.border())
        .border_style(t.accent_line())
        .padding(ratatui::widgets::Padding::new(2, 2, 1, 1))
        .title(Span::styled(format!(" {} ", m.title), t.bold()));
    f.render_widget(Paragraph::new(lines).block(block), r);
}

#[cfg(test)]
mod tests {
    // The menu and the help (F1) show `said()`: no command may fall back to English in Spanish.
    #[test]
    fn every_command_says_what_it_does_in_spanish_too() {
        for c in super::COMMANDS {
            assert!(super::spanish(c.what).is_some(), "/{}: {}", c.name, c.what);
        }
    }
}
