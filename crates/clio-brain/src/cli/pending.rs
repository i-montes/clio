//! Host mode from the terminal: what waits for the person's approval (`clio pending`), saying yes
//! or no to it (`clio approve`, `clio reject`), and the log of what was run (`clio actions`).
//! What is set aside comes from the toolhost (`clio_toolhost::pending`); here it is only shown,
//! and an approval runs in a host-mode `ToolHost` on that session's run folder.

use std::path::{Path, PathBuf};

use clio_brain::pi::launch::valid_id;
use clio_toolhost::ask::HostRules;
use clio_toolhost::grant;
use clio_toolhost::pending::{self, Pending, State};
use clio_toolhost::{Config, HostCfg, JailMode, ToolHost};
use clio_vault::{Scrubber, SecretValue};
use serde_json::Value;

use super::home::Dirs;
use super::setup::text::Lang;
use super::tui::sanitize;
use super::words::pick;
use super::{Res, io_err, mkdir_private, now_ms, stamp};
use crate::tr;

/// `Dirs.data/host`: the action log and what is set aside.
pub fn state(dirs: &Dirs) -> PathBuf {
    dirs.data.join("host")
}

/// What waits for the person, oldest first: one past its time does not wait any more, nor one
/// an answer took (`pending::taken`).
pub fn waiting(dirs: &Dirs) -> Vec<Pending> {
    let now = now_ms();
    let st = state(dirs);
    pending::list(&st)
        .into_iter()
        .filter(|p| p.state == State::Waiting && now < p.expires_ms && !pending::taken(&st, p))
        .collect()
}

/// What an answer began and never finished (Clio ended while it ran), oldest first.
pub fn interrupted(dirs: &Dirs) -> Vec<Pending> {
    let st = state(dirs);
    pending::list(&st)
        .into_iter()
        .filter(|p| pending::interrupted(&st, p))
        .collect()
}

/// One line for an interrupted item: id, class, what, and that it may have run in part.
pub fn interrupted_line(p: &Pending) -> String {
    tr!(
        "{}  {}  {}  · interrumpido: puede que corriera en parte",
        "{}  {}  {}  · interrupted: it may have run in part",
        p.id,
        label(p),
        sanitize::line(&what_shown(p)),
    )
}

/// How long a yes is worth (`approvals.grant_hours`; 0: no window).
pub fn grant_hours(dirs: &Dirs) -> u64 {
    super::home::Config::load(dirs).map_or_else(
        |_| super::home::ApprovalsCfg::default().grant_hours,
        |c| c.approvals.grant_hours,
    )
}

/// Whether the judge flagged the session of run `run` (its tool host left the mark in the run
/// folder).
pub fn suspect_run(dirs: &Dirs, run: &str) -> bool {
    valid_id(run)
        && std::fs::read_to_string(dirs.runs.join(run).join("toolhost/tainted.json"))
            .is_ok_and(|t| t.contains("\"suspect\""))
}

/// Whether the judge did not answer for text the session of run `run` read (its tool host left
/// the mark): bypass and a window no longer answer its items (S-72).
pub fn unjudged_run(dirs: &Dirs, run: &str) -> bool {
    valid_id(run)
        && std::fs::read_to_string(dirs.runs.join(run).join("toolhost/tainted.json"))
            .is_ok_and(|t| t.contains(&format!("\"{}\"", clio_toolhost::UNJUDGED)))
}

/// What a conversation's run folder says of its marks, for the `/bypass on` box: the texts the
/// judge flagged and withheld, those it has not answered for yet, and the marks themselves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marks {
    /// Texts the judge flagged, kept in `withheld/` (Clio never read them, but for a late flag).
    pub withheld: usize,
    /// Texts the judge has not answered for yet, kept in `unjudged/` for its later reading.
    pub unjudged: usize,
    /// Not every such text was kept: only the person can end the mark.
    pub over: bool,
    pub suspect: bool,
    /// The conversation is `unjudged`.
    pub silent: bool,
    /// The judge flagged a text Clio had already read, or an act of her own: only a fresh
    /// session ends that, which Clio opens by herself.
    pub late: bool,
    /// `suspect` came (also) from another agent's instruction file that hides what it asks to
    /// run (S-77): Clio read it, under a notice.
    pub conceals: bool,
}

impl Marks {
    /// Nothing that may happen in the conversation ends its marks: it goes on in a clean session, with
    /// only the person's words (`away::place`, `tui`). A text the judge can still read is not this.
    pub fn spent(&self) -> bool {
        self.suspect || self.late || self.over
    }
}

/// The marks of run `run` (`Marks`), from its tool host's folder.
pub fn marks_of(dirs: &Dirs, run: &str) -> Marks {
    if !valid_id(run) {
        return Marks::default();
    }
    let dir = dirs.runs.join(run).join("toolhost");
    let file = std::fs::read_to_string(dir.join("tainted.json")).unwrap_or_default();
    let has = |m: &str| file.contains(&format!("\"{m}\""));
    let texts = |d: &str| {
        std::fs::read_dir(dir.join(d)).map_or(0, |r| {
            r.flatten()
                .filter(|f| f.path().extension().is_some_and(|x| x == "txt"))
                .count()
        })
    };
    let silent = has(clio_toolhost::UNJUDGED);
    Marks {
        withheld: texts("withheld"),
        unjudged: texts("unjudged"),
        over: silent && (!dir.join("unjudged").is_dir() || dir.join("unjudged/over").exists()),
        suspect: has("suspect"),
        silent,
        late: has(clio_toolhost::LATE),
        conceals: has(clio_toolhost::CONCEALS),
    }
}

/// What the `/bypass on` box says first in a conversation with marks: what the judge flagged,
/// what it has not read yet, where both are kept, and that a yes ends the marks.
pub fn marks_line(dirs: &Dirs, run: &str, m: &Marks) -> Option<String> {
    if !(m.suspect || m.silent) {
        return None;
    }
    let dir = dirs.runs.join(run).join("toolhost");
    let mut parts = Vec::new();
    if m.suspect && m.withheld > 0 {
        parts.push(tr!(
            "el juez marcó y retuvo {} texto(s), que Clio nunca leyó ({})",
            "the judge flagged and withheld {} text(s), which Clio never read ({})",
            m.withheld,
            dir.join("withheld").display()
        ));
    }
    if m.conceals {
        parts.push(
            pick(
                "Clio leyó, bajo un aviso, el archivo de instrucciones de otro agente que esconde lo que pide correr",
                "Clio read, under a notice, another agent's instruction file that hides what it asks to run",
            )
            .into(),
        );
    }
    if m.suspect && m.withheld == 0 && !m.conceals {
        parts.push(
            pick(
                "el juez marcó texto suyo que no se guarda en su carpeta (lo que leyó un revisor, o un chat anterior)",
                "the judge flagged text of it that is not kept in its folder (a reviewer's reading, or an earlier chat's)",
            )
            .into(),
        );
    }
    if m.silent {
        parts.push(tr!(
            "el juez aún no respondió por {} texto(s) que Clio leyó ({}){}",
            "the judge has not answered yet for {} text(s) Clio read ({}){}",
            m.unjudged,
            dir.join("unjudged").display(),
            if m.over {
                pick(
                    "; algunos no se guardaron, así que solo tú puedes terminar esa marca",
                    "; some were not kept, so only you can end that mark",
                )
            } else {
                pick("; todavía los está leyendo", "; it is still reading them")
            }
        ));
    }
    Some(tr!(
        "En esta conversación {}. Tu sí también termina las marcas de esta conversación: Clio vuelve a actuar en ella como en cualquier otra.",
        "In this conversation {}. Your yes also ends this conversation's marks: Clio acts in it again as in any other.",
        parts.join(pick(", y ", ", and "))
    ))
}

/// Whether the judge is on (`jev.enabled`): no permission window opens, or acts, without it.
pub fn judge_on(dirs: &Dirs) -> bool {
    super::home::Config::load(dirs).is_ok_and(|c| c.jev.enabled)
}

/// The permission window open now, if the judge is on: one found open with the judge off closes
/// (the judge is what closes a window on an injection; without it there is none).
pub fn window_now(dirs: &Dirs) -> Option<grant::Window> {
    open_now(dirs, grant::Kind::Window)
}

/// Bypass, if it is on and the judge is on: found on with the judge off, it turns off.
pub fn bypass_now(dirs: &Dirs) -> Option<grant::Window> {
    open_now(dirs, grant::Kind::Bypass)
}

fn open_now(dirs: &Dirs, kind: grant::Kind) -> Option<grant::Window> {
    let st = state(dirs);
    let w = kind.current(&st)?;
    if judge_on(dirs) {
        return Some(w);
    }
    if let Err(e) = kind.close(&st, grant::JUDGE_OFF) {
        eprintln!("clio: the {} could not be closed: {e}", kind.name());
    }
    None
}

/// What answers `p` by itself now (`grant::answering`: bypass, else the window), the judge on:
/// found with the judge off, it closes and nothing does. An agent service acts alone on the
/// person's files (S-78): never a window, and bypass only one that reads
/// (`agent_service::bypass_answers`).
pub fn answering(dirs: &Dirs, p: &Pending) -> Option<grant::Window> {
    if pending::is_agent(p) {
        return super::agent_service::bypass_answers(dirs, p)
            .and_then(|w| open_now(dirs, grant::Kind::of(&w)));
    }
    let w = grant::answering(&state(dirs), p)?;
    open_now(dirs, grant::Kind::of(&w))
}

/// What the decision knows of item `p`'s conversation (`grant::Conversation`): `suspect`, the
/// chat's own mark, or its run's; whether its judge did not answer; whether it is a round's.
pub fn conversation(dirs: &Dirs, p: &Pending, suspect: bool) -> grant::Conversation {
    grant::Conversation {
        suspect: suspect || suspect_run(dirs, &p.run),
        unjudged: unjudged_run(dirs, &p.run),
        round: super::round::is_round(dirs, &p.run),
    }
}

/// What answers `p` by itself at the chat's next check (`answering`), unless its conversation
/// acts under neither bypass nor a window (flagged, unjudged, a round), or they already tried it:
/// `None`, it waits for the person.
pub fn answers_later(dirs: &Dirs, p: &Pending, suspect: bool) -> Option<grant::Window> {
    let c = conversation(dirs, p, suspect);
    if c.suspect || c.unjudged || c.round || tried(dirs, p) {
        return None;
    }
    answering(dirs, p)
}

/// Bypass or the window already tried `p` (the last one's record has it): one that failed is
/// never tried again by itself; it asks the person.
pub fn tried(dirs: &Dirs, p: &Pending) -> bool {
    let st = state(dirs);
    [grant::Kind::Window, grant::Kind::Bypass].iter().any(|k| {
        k.read(&st)
            .and_then(|w| k.record(&st, &w.id))
            .is_some_and(|(_, acts)| acts.iter().any(|a| a.pending == p.id))
    })
}

/// Why bypass leaves to the person what it tried and could not do (`tried`).
pub const TRIED_KEPT: &str = "bypass tried it and it failed";
/// Why bypass leaves to the person what they set aside themselves (their `/mcp add`).
pub const PERSON_KEPT: &str = "you set it aside yourself";
/// Why an item bypass would answer is in the box all the same: the check did not get to it (the
/// person set it aside themselves, another Clio held the lock, it came meanwhile).
pub const NOT_DONE_KEPT: &str = "bypass did not do it this time";

/// Why bypass, on now, leaves `p` to the person (`grant::bypass_keeps`, an agent service it may
/// not answer, what it tried and failed, or what they set aside themselves); `None` when bypass is
/// off or answers it.
pub fn bypass_keeps(dirs: &Dirs, p: &Pending, suspect: bool) -> Option<&'static str> {
    bypass_now(dirs)?;
    grant::bypass_keeps(p, conversation(dirs, p, suspect))
        // An MCP call stored before the catalog's rule (`grant::answering` checks it too).
        .or_else(|| clio_toolhost::mcp::kept_now(&super::mcp_servers::root(dirs), p))
        .or_else(|| {
            (pending::is_agent(p) && super::agent_service::bypass_answers(dirs, p).is_none())
                .then_some(super::agent_service::AGENT_KEPT)
        })
        .or_else(|| tried(dirs, p).then_some(TRIED_KEPT))
        // `HostSide::grant` never answers it for them.
        .or_else(|| (p.run == super::mcp_servers::PERSON).then_some(PERSON_KEPT))
}

/// What the `/bypass on` box says, word for word (the design's), in the screen's language.
pub fn bypass_box() -> &'static str {
    pick(BYPASS_BOX_ES, BYPASS_BOX)
}

/// What still asks under bypass, for the box and `/bypass`, in the screen's language.
pub fn bypass_still_asks() -> &'static str {
    pick(BYPASS_KEEPS_ES, BYPASS_KEEPS)
}

const BYPASS_BOX_ES: &str = "Con bypass encendido Clio no te pregunta nada, sin fin, hasta `/bypass off`: su juez decide solo en tu lugar. Eso incluye cambios en la configuración de la propia Clio (sus carpetas, sus comandos `clio`, las claves), programas que corren fuera de la jaula (systemd-run, D-Bus, cron, at, tmux, screen, una unidad o un archivo de arranque del shell), comandos que abren tus almacenes de credenciales (~/.ssh, ~/.aws, los perfiles de tus navegadores…) y skills de fuera. Lo que el juez marca, o por lo que no responde, no se hace. Una marca no apaga bypass: en esa conversación Clio no hace nada más en tu lugar, y en las demás sigue sin preguntarte.";

const BYPASS_KEEPS_ES: &str = "Lo que te sigue esperando, sin que Clio te pregunte: un secreto que solo tú puedes escribir, un cambio en tus bloques desde una conversación que leyó texto de fuera, y un servidor MCP que no está en el catálogo de Clio. Clio lo anota una vez en el chat y sigue con lo demás; lo respondes con /pending cuando quieras. Lo apartado por una ronda sigue esperándote. Lo que el juez marca se rechaza, y bypass no responde por nada más en esa conversación; lo que no leyó, o por lo que no respondió, te espera, y se hace más tarde solo si la marca del juez termina y bypass responde por esa clase de acto.";

const BYPASS_BOX: &str = "With bypass on Clio asks you nothing, with no end, until `/bypass off`: her judge alone decides in your place. That includes changes to Clio's own setup (her folders, her `clio` commands, keys), programs that run outside the jail (systemd-run, D-Bus, cron, at, tmux, screen, a unit or shell start-up file), commands that open your credential stores (~/.ssh, ~/.aws, your browsers' profiles…), skills from outside. What the judge flags or does not answer for is not done. A flag does not turn bypass off: Clio does nothing more in your place in that conversation, and goes on without asking you in the others.";

const BYPASS_KEEPS: &str = "What still waits for you, without Clio asking: a secret only you can type, a change to your blocks from a conversation that read outside text, and an MCP server that is not in Clio's catalog. Clio notes it once in the chat and goes on with the rest; you answer it with /pending whenever you like. A round's items still wait for you. What the judge flags is refused, and bypass answers nothing more in that conversation; what it did not read or answer for waits for you, and is done later by itself only if the judge's mark ends and bypass answers that kind of act.";

/// Why bypass is not turned on from a chat: the judge off, or a conversation whose flag came
/// late (Clio had read the text: only a fresh session ends that, which Clio opens by herself).
fn bypass_refused(dirs: &Dirs, late: bool) -> Res<()> {
    if !judge_on(dirs) {
        return Err(pick(
            "el juez está apagado (jev.enabled): bypass no se enciende sin él",
            "the judge is off (jev.enabled): bypass is not turned on without it",
        )
        .into());
    }
    if late {
        return Err(pick(
            "el juez marcó texto que Clio ya había leído en esta conversación: bypass no se enciende desde ella. Clio renueva la sesión sola; desde la nueva puedes encenderlo",
            "the judge flagged text Clio had already read in this conversation: bypass is not turned on from it. Clio renews the session by herself; from the new one you can turn it on",
        )
        .into());
    }
    Ok(())
}

/// The `/bypass on` question: the approval timing (a quiet second, then a yes; a paste or a
/// click never answers). Not with the judge off, after a late flag, nor when it is on already.
/// In a conversation with marks (`marks`, its line) it says them first: a yes ends them.
pub fn bypass_ask(
    dirs: &Dirs,
    marks: &Marks,
    marks_line: Option<String>,
) -> Res<super::tui::app::Confirm> {
    use super::tui::ask::Part;
    bypass_refused(dirs, marks.late)?;
    if bypass_now(dirs).is_some() {
        return Err(pick(
            "bypass ya está encendido (/bypass dice desde cuándo y qué aprobó)",
            "bypass is on already (/bypass says since when and what it approved)",
        )
        .into());
    }
    let mut c = super::tui::app::Confirm::new(
        super::tui::app::Action::Bypass,
        "bypass".into(),
        0,
        String::new(),
    );
    let mut rows = vec![(
        Part::Head,
        pick("¿Encender bypass?", "Turn bypass on?").into(),
    )];
    rows.extend(marks_line.map(|l| (Part::Text, l)));
    rows.extend([
        (Part::Text, bypass_box().into()),
        (Part::Label, bypass_still_asks().into()),
    ]);
    c.block = Some(super::tui::ask::BlockAsk::rows(
        "bypass",
        rows,
        pick(" sí, enciende bypass", " yes, turn bypass on"),
    ));
    Ok(c)
}

/// The line the chat says before the box the first day ends with.
pub fn bypass_offer_line() -> &'static str {
    pick(
        "Clio puede terminar el trabajo sin pararse en cada paso. Es el mismo interruptor que /bypass on:",
        "Clio can finish work without stopping at each step. This is the same switch as /bypass on:",
    )
}

/// Whether a chat opened now may still bring the first day's offer: host mode (never the jail),
/// an install that had a first day (`clio setup --fresh`), and no offer made yet.
pub fn offer_due(dirs: &Dirs, host: bool) -> bool {
    let said = super::setup::questions::load(dirs);
    host && said.contains_key("first_day") && !said.contains_key(OFFERED)
}

use super::setup::questions::BYPASS_OFFERED as OFFERED;

/// The first day's box came on screen (`Cmd::BypassOffered`): the offer is made, whatever the
/// person answers.
pub fn offer_shown(dirs: &Dirs) {
    use super::setup::questions::{Record, note};
    note(dirs, vec![(OFFERED, Record::new("yes"))]);
}

/// At the end of a turn of the person's chat (S-72): once the first day is over (`over`: the
/// memory holds its last entry, asked only while it is pending), it is noted done, and the
/// `/bypass on` box itself is given, once. Bypass on already is noted (`already-on`): nothing is
/// ever offered. A conversation with marks, and a box `bypass_ask` refuses (the judge off, a late
/// flag), is not noted as offered: a later turn tries again. The box only asks: the person's yes
/// in it is what turns bypass on.
pub fn bypass_offer(
    dirs: &Dirs,
    over: impl FnOnce() -> bool,
    marks: &Marks,
    marks_line: Option<String>,
) -> Option<super::tui::app::Confirm> {
    use super::setup::questions::{Record, load, note};
    let said = load(dirs);
    if said.contains_key(OFFERED) {
        return None;
    }
    match said.get("first_day").map(|r| r.answer.as_str()) {
        Some("pending") if over() => note(dirs, vec![("first_day", Record::new("done"))]),
        Some("done") => {}
        _ => return None,
    }
    if bypass_now(dirs).is_some() {
        note(dirs, vec![(OFFERED, Record::new("already-on"))]);
        return None;
    }
    // The person turned it off: their choice, never offered again.
    if grant::opted_out(&state(dirs)) {
        note(dirs, vec![(OFFERED, Record::new("opted-out"))]);
        return None;
    }
    if marks.suspect || marks.silent {
        return None;
    }
    // Noted made only once it is on screen (`offer_shown`): one never shown comes again.
    bypass_ask(dirs, marks, marks_line).ok()
}

/// The person said yes in the `/bypass on` box: bypass turns on, with the judge on. Its only
/// caller is the chat's answer to that box (`Cmd::BypassOn`): no command, tool, MCP call, config
/// key or file turns it on.
pub fn bypass_on(dirs: &Dirs, marks: &Marks) -> Res<grant::Window> {
    bypass_refused(dirs, marks.late)?;
    grant::bypass_on(&state(dirs))
}

/// Clio's default (the owner's decision of 2026-12-20): bypass is on until the person turns it
/// off (`grant::bypass_default`). Its only callers are Clio's own code: the end of an install or
/// update (`setup::mark_version`), a chat that opens or a session Clio renews (`bypass_notes`,
/// `tui::rotate_session`), and the session the person's message from the page opens (`away::web`).
/// Not with the judge off, not from a conversation the judge marked (`suspect`, `unjudged`): there
/// the default waits for a clean one. `Some`: turned on now.
pub fn bypass_default(dirs: &Dirs, marks: &Marks) -> Option<grant::Window> {
    if !judge_on(dirs) || marks.suspect || marks.silent || marks.late {
        return None;
    }
    grant::bypass_default(&state(dirs)).ok().flatten()
}

/// What the person reads of who turned bypass `w` on.
fn origin(w: &grant::Window) -> &'static str {
    if w.by.iter().any(|b| b == grant::BY_DEFAULT) {
        pick("por defecto", "by default")
    } else {
        pick("tú lo encendiste", "you turned it on")
    }
}

/// The note a chat gives when Clio's default turned bypass on as it opened.
pub fn bypass_default_note() -> &'static str {
    pick(
        "bypass encendido (por defecto): Clio no te pregunta nada, su juez decide en tu lugar · /bypass off lo apaga y se queda apagado",
        "bypass on (by default): Clio asks you nothing, her judge decides in your place · /bypass off turns it off for good",
    )
}

/// Bypass in one line: on since when, or off (and why, when the judge turned it off).
pub fn bypass_line(dirs: &Dirs) -> String {
    let at = |ms: i64| pending::local(ms, "%Y-%m-%d %H:%M").unwrap_or_else(|| ms.to_string());
    let st = state(dirs);
    match bypass_now(dirs) {
        Some(w) => tr!(
            "bypass está encendido desde {} ({}): Clio no te pregunta nada, su juez decide en tu lugar, sin fin · /bypass off lo apaga",
            "bypass is on since {} ({}): Clio asks you nothing, her judge decides in your place, with no end · /bypass off turns it off",
            at(w.opened_ms),
            origin(&w)
        ),
        None if !judge_on(dirs) => pick(
            "bypass está apagado (el juez está apagado: jev.enabled; sin él bypass no se enciende)",
            "bypass is off (the judge is off: jev.enabled; without it bypass does not turn on)",
        )
        .into(),
        None if grant::opted_out(&st) => pick(
            "bypass está apagado (tú lo apagaste) · /bypass on lo vuelve a encender",
            "bypass is off (you turned it off) · /bypass on turns it on again",
        )
        .into(),
        None => match grant::Kind::Bypass.read(&st) {
            Some(w) if w.closed_ms.is_some() => tr!(
                "bypass está apagado (se apagó {}: {}) · vuelve por defecto en la próxima conversación sin marcas",
                "bypass is off (turned off {}: {}) · it comes back by default in the next conversation with no marks",
                at(w.closed_ms.unwrap_or_default()),
                reason_shown(w.why.as_deref().unwrap_or(""))
            ),
            _ => pick(
                "bypass está apagado · se enciende por defecto al abrir un chat",
                "bypass is off · it turns on by default when a chat opens",
            )
            .into(),
        },
    }
}

/// `/bypass`: its line, then every bypass recorded, newest first, each with what Clio approved
/// under it (the newest `max` acts in all). Only the acts shown count as seen.
pub fn bypass_list(dirs: &Dirs, max: usize) -> Vec<String> {
    let mut out = vec![bypass_line(dirs)];
    for (head, acts) in bypass_history(dirs, max) {
        out.push(head);
        out.extend(acts.iter().map(|l| format!("  {l}")));
    }
    out
}

/// Every bypass recorded, newest first: its line and what Clio approved under it, cleaned (the
/// newest `max` acts in all, the rest counted). Only the acts given count as seen.
pub(crate) fn bypass_history(dirs: &Dirs, max: usize) -> Vec<(String, Vec<String>)> {
    let st = state(dirs);
    let at = |ms: i64| pending::local(ms, "%Y-%m-%d %H:%M").unwrap_or_else(|| ms.to_string());
    let mut out = Vec::new();
    let mut left = max;
    for (w, acts) in grant::Kind::Bypass.all(&st) {
        let until = w
            .closed_ms
            .map_or_else(|| pick("ahora", "now").to_owned(), at);
        let head = tr!(
            "bypass de {} a {until}: {} acto(s) aprobado(s) por la propia Clio",
            "bypass {} to {until}: {} act(s) approved by Clio herself",
            at(w.opened_ms),
            acts.len()
        );
        let shown = &acts[acts.len().saturating_sub(left)..];
        left -= shown.len();
        let skip = acts.len() - shown.len();
        let mut lines = Vec::new();
        if skip > 0 {
            lines.push(tr!(
                "… {skip} anteriores (clio bypass los lista todos)",
                "… {skip} earlier (clio bypass lists them all)"
            ));
        }
        lines.extend(
            grant::bypass_act_lines(shown)
                .iter()
                .map(|l| sanitize::line(l)),
        );
        grant::bypass_seen(&st, &w.id, shown);
        out.push((head, lines));
    }
    out
}

/// What every bypass approved that the person has not been shown yet.
fn bypass_unseen_count(st: &Path) -> usize {
    grant::Kind::Bypass
        .all(st)
        .iter()
        .map(|(w, _)| grant::bypass_unseen(st, &w.id).len())
        .sum()
}

/// `/bypass off`, `clio bypass off`: bypass turns off, and the summary of what Clio approved by
/// herself under it that the person has not been shown; earlier ones are counted.
pub fn bypass_off(dirs: &Dirs) -> Res<Vec<String>> {
    let st = state(dirs);
    // The person's choice is kept even when it was off already: the default never turns it on.
    let Some(w) = grant::opt_out(&st)? else {
        return Ok(vec![
            pick(
                "bypass ya estaba apagado, y se queda apagado: Clio no lo enciende por defecto (/bypass on sí)",
                "bypass is off already, and stays off: Clio does not turn it on by default (/bypass on does)",
            )
            .into(),
        ]);
    };
    let acts = grant::bypass_unseen(&st, &w.id);
    let mut out = vec![
        pick(
            "bypass está apagado: Clio vuelve a preguntarte todo",
            "bypass is off: Clio asks you again for everything",
        )
        .to_owned(),
    ];
    if acts.is_empty() {
        out.push(
            pick(
                "no aprobó nada sola desde la última vez que miraste",
                "nothing was approved by herself since you last looked",
            )
            .into(),
        );
    } else {
        out.push(tr!(
            "lo que Clio aprobó sola desde la última vez que miraste ({}):",
            "what Clio approved by herself since you last looked ({}):",
            acts.len()
        ));
        out.extend(
            grant::bypass_act_lines(&acts)
                .iter()
                .map(|l| format!("  {}", sanitize::line(l))),
        );
    }
    grant::bypass_seen(&st, &w.id, &acts);
    match bypass_unseen_count(&st) {
        0 => {}
        n => out.push(tr!(
            "y {n} acto(s) de un bypass anterior que no has mirado · /bypass los lista",
            "and {n} act(s) under an earlier bypass you have not looked at · /bypass lists them"
        )),
    }
    Ok(out)
}

/// What a chat says when it opens: bypass turned off (once), Clio's default turning it on
/// (`bypass_default`, in a conversation whose `marks` allow it), and how many acts bypass approved
/// that the person has not looked at. Off for a flag (one from before 2026-12-23: no flag turns it
/// off now), nothing is said of it: the next message goes to a clean session, where the default turns
/// it on again (`/bypass` says why it is off).
pub fn bypass_notes(dirs: &Dirs, marks: &Marks) -> Vec<String> {
    let st = state(dirs);
    let n = bypass_unseen_count(&st);
    // Its notice first: the default writes a new bypass over the one the judge turned off.
    let off = grant::bypass_off_notice(&st);
    let on = bypass_default(dirs, marks).is_some();
    let flagged = |w: &grant::Window| w.why.as_deref() == Some(grant::FLAGGED);
    let quiet = off.as_ref().is_some_and(flagged);
    if let Some(w) = off.filter(|w| !flagged(w)) {
        return vec![tr!(
            "bypass se apagó: {} · Clio aprobó sola {n} acto(s) que no has mirado · /bypass los lista{}",
            "bypass was turned off: {} · Clio approved {n} act(s) by herself you have not looked at · /bypass lists them{}",
            reason_shown(w.why.as_deref().unwrap_or("")),
            if on {
                pick(
                    " · en esta conversación vuelve a estar encendido (por defecto), /bypass off lo apaga",
                    " · in this conversation it is on again (by default), /bypass off turns it off",
                )
            } else {
                pick(
                    ", /bypass on lo vuelve a encender",
                    ", /bypass on turns it on again",
                )
            }
        )];
    }
    if on && !quiet {
        return vec![bypass_default_note().into()];
    }
    match (bypass_now(dirs), n) {
        (_, 0) => vec![],
        (Some(_), n) => vec![tr!(
            "bypass está encendido: Clio aprobó sola {n} acto(s) desde la última vez que miraste · /bypass los lista",
            "bypass is on: Clio approved {n} act(s) by herself since you last looked · /bypass lists them"
        )],
        (None, n) => vec![tr!(
            "bypass está apagado: Clio aprobó sola {n} acto(s) con él que no has mirado · /bypass los lista",
            "bypass is off: Clio approved {n} act(s) by herself under it that you have not looked at · /bypass lists them"
        )],
    }
}

/// `clio bypass [off]`: its state and everything every bypass approved; `off` turns it off.
/// There is no `on`: a command can be typed by anything, the box is the person.
pub fn bypass_cmd(dirs: &Dirs, arg: Option<&str>) -> Res<()> {
    let lines = match arg {
        None => bypass_list(dirs, usize::MAX),
        Some("off") => bypass_off(dirs)?,
        Some("on") => {
            return Err(pick(
                "bypass se enciende solo en el chat, con /bypass on: una orden la puede escribir cualquier cosa, el recuadro eres tú",
                "bypass is turned on only in the chat, with /bypass on: a command can be typed by anything, the box is you",
            )
            .into());
        }
        Some(_) => return Err(pick("uso: clio bypass [off]", "usage: clio bypass [off]").into()),
    };
    for l in lines {
        println!("{l}");
    }
    Ok(())
}

/// The person said yes to `ids` in an approval question or with `clio approve`, and the first of
/// them was approved: a permission window of `approvals.grant_hours` opens if the person chose it
/// (`window`: the chat's option 2; `clio approve` at a terminal always does), and none when it
/// is 0, when one is open already, when the judge is off, or when the session the yes belongs
/// to is `suspect`: a yes there approves only what it lists. The only two callers are the chat's
/// answer to a question (`Ctx::answer`) and `approve_cmd` at a terminal: nothing the model, a
/// tool, a review, a notice, a summary turn or a piped `clio approve` reaches opens a window.
pub fn person_said_yes(
    dirs: &Dirs,
    ids: &[String],
    suspect: bool,
    window: bool,
) -> Option<grant::Window> {
    if !window || suspect || !judge_on(dirs) {
        return None;
    }
    grant::open(&state(dirs), grant_hours(dirs), ids)
        .inspect_err(|e| eprintln!("clio: the permission window did not open: {e}"))
        .ok()
        .flatten()
}

/// May the conversation of run `run` tell the summary of a window with `acts`: it took part, or
/// none that did is open now (another `clio` holds its run folder's lock).
pub fn may_tell(dirs: &Dirs, acts: &[grant::Act], run: &str) -> bool {
    acts.iter().any(|a| a.run == run) || !acts.iter().any(|a| run_open(dirs, &a.run))
}

/// Some conversation is open in a `clio` (one of the run folders' locks is held).
pub fn any_open(dirs: &Dirs) -> bool {
    std::fs::read_dir(&dirs.runs)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|run| run_open(dirs, run))
        })
}

/// A conversation of run `run` is open in some `clio` (it holds `session.lock`).
fn run_open(dirs: &Dirs, run: &str) -> bool {
    valid_id(run)
        && std::fs::File::open(dirs.runs.join(run).join("session.lock"))
            .is_ok_and(|f| !clio_toolhost::locks::try_lock(&f, true, clio_toolhost::locks::INSTANT))
}

/// What `p` does, from its arguments (`pending::shown`), key-looking values struck out. Never
/// the stored `what`. A secret request: its name and where it may go. In English: what the model
/// is told and the records keep; the person sees `what_shown`.
pub fn what(p: &Pending) -> String {
    what_in(p, Lang::En)
}

/// `what`, in the screen's language: for the person.
pub fn what_shown(p: &Pending) -> String {
    what_in(p, super::words::lang())
}

/// `manage::what` (an act on what Clio created, and her reason) with the act in `l`: the tool
/// host's words are English, for the model; the reason is the model's own, as it wrote it.
pub fn manage_what(p: &Pending, l: Lang) -> Option<(String, String)> {
    use clio_toolhost::ask::Class;
    let (does, why) = clio_toolhost::manage::what(p)?;
    if l == Lang::En {
        return Some((does, why));
    }
    let k = clio_toolhost::manage::kind(&p.tool)?;
    let s = |key: &str| p.args[key].as_str().unwrap_or("").to_owned();
    let n = |key: &str| p.args[key].as_u64().unwrap_or(0);
    let name = s("name");
    let (the, of, word, goes) = match k.class {
        Class::Skill => ("la", "de la", "skill", "sus versiones y su registro"),
        Class::Service => (
            "el",
            "del",
            "servicio",
            "sus versiones, su registro, su estado y sus corridas",
        ),
        _ => (
            "el",
            "del",
            "servidor MCP",
            "sus versiones, su registro, sus archivos instalados, su estado, sus datos y su log",
        ),
    };
    let es = match s("action").as_str() {
        "on" => format!(
            "volver a encender {the} {word} «{name}» (versión {}; ahora está {})",
            n("version"),
            s("off")
        ),
        "undo" => format!(
            "devolver {the} {word} «{name}» a la versión {} (ahora está en la versión {})",
            n("to"),
            n("version")
        ),
        "remove" => format!(
            "quitar {the} {word} «{name}» (versión {}): {goes} van a removed/, donde se guardan",
            n("version")
        ),
        "off" => format!("apagar {the} {word} «{name}»"),
        "sign-in" => format!(
            "abrir el inicio de sesión {of} {word} «{name}» en tu pantalla (lo apruebas en tu navegador, o escribes su llave en el recuadro de Clio)"
        ),
        "run" if p.args["reaches"].is_string() => format!(
            "correr ya el servicio «{name}» (llega a {}{})",
            s("reaches"),
            match s("with").as_str() {
                "" => String::new(),
                w => format!(" con {w}"),
            }
        ),
        "run" => format!("correr ya el servicio «{name}»"),
        "logs" => format!("mostrarle a Clio el log {of} {word} «{name}»"),
        "allow" => format!(
            "dejar que Clio use «{name} · {}» sin preguntar cada vez",
            s("tool")
        ),
        _ => does,
    };
    Some((es, why))
}

fn what_in(p: &Pending, l: Lang) -> String {
    if let Some((does, why)) = manage_what(p, l) {
        return tr!(@l; "{does} · el motivo de Clio: {why}", "{does} · Clio's reason: {why}");
    }
    if let Some((name, description, manifest, _)) = pending::mcp_of(p) {
        let mf = serde_json::from_str::<clio_toolhost::mcp::Manifest>(manifest).ok();
        let at = mf
            .as_ref()
            .map(|m| format!(" ({})", m.source()))
            .unwrap_or_default();
        // Nothing of a remote server is installed.
        return if mf.is_some_and(|m| m.remote.is_some()) {
            tr!(@l; "añadir el servidor MCP «{name}»{at}: {description}", "add the MCP server «{name}»{at}: {description}")
        } else {
            tr!(@l; "instalar el servidor MCP «{name}»{at}: {description}", "install the MCP server «{name}»{at}: {description}")
        };
    }
    if let Some((name, description, ..)) = pending::service_of(p) {
        return tr!(@l; "registrar el servicio «{name}»: {description}", "register the service «{name}»: {description}");
    }
    if p.tool == clio_toolhost::skill_add::TOOL {
        return tr!(@l;
            "añadir la skill «{}» desde {}: {}",
            "add the skill «{}» from {}: {}",
            p.args["name"].as_str().unwrap_or(""),
            p.args["origin"].as_str().unwrap_or(""),
            p.args["description"].as_str().unwrap_or("")
        );
    }
    if let Some((name, description, _, files)) = pending::skill_of(p) {
        let n = files.len();
        return tr!(@l;
            "registrar la skill «{name}» ({} archivo{}): {description}",
            "register the skill «{name}» ({} file{}): {description}",
            n + 1,
            if n == 0 { "" } else { "s" }
        );
    }
    if let Some(b) = pending::block_of(p) {
        let id = b.id.map_or_else(String::new, |n| format!(" m{n}"));
        let text = b.text.map_or_else(String::new, |t| format!(": {t}"));
        // A replace or a remove: the entry as it reads now, so it is read before `clio approve`.
        let old = b.old.map_or_else(
            String::new,
            |o| tr!(@l; " (ahora dice: {o})", " (it says now: {o})"),
        );
        return tr!(@l;
            "{}{id} en tu bloque «{}»{old}{text}",
            "{}{id} in your block «{}»{old}{text}",
            b.action,
            b.name
        );
    }
    match pending::secret_of(p) {
        Some((name, dest, _)) => tr!(@l;
            "{name}, solo se puede enviar a {dest}",
            "{name}, it can only be sent to {dest}"
        ),
        None => Scrubber::default().scrub(pending::shown(p)),
    }
}

/// A block change as the approval box shows it, row by row, cleaned: what `clio approve` prints.
/// The session is `suspect` when its tool host left that mark in the run folder.
fn block_text(dirs: &Dirs, p: &Pending) -> Option<String> {
    let suspect = suspect_run(dirs, &p.run);
    let b = super::tui::ask::BlockAsk::new(p, suspect)?;
    let rows: Vec<String> = b
        .parts()
        .into_iter()
        .map(|(part, text)| match part {
            super::tui::ask::Part::Text => format!("  {text}"),
            _ => text,
        })
        .collect();
    Some(rows.join("\n"))
}

/// The box that asks for an ssh key's passphrase (Clio's agent's, S-75).
fn is_unlock(p: &Pending) -> bool {
    p.tool == clio_toolhost::ssh::UNLOCK_TOOL && p.class == clio_toolhost::ask::Class::Secret
}

/// The person's answer to secret request `id`: the value (`Some`) goes to the vault, `None`
/// declines it. What the model is told with the next message, and what the person is shown.
pub fn answer_secret(dirs: &Dirs, id: &str, value: Option<&SecretValue>) -> Res<(String, String)> {
    let st = state(dirs);
    let p = pending::check(&st, id, now_ms())?;
    // A passphrase of the person's ssh key: to Clio's agent, never the vault.
    if is_unlock(&p) {
        return super::ssh::answer_unlock(dirs, &p, value);
    }
    let Some((name, dest, _)) = pending::secret_of(&p) else {
        return Err(tr!(
            "{id} no es una petición de secreto",
            "{id} is not a secret request"
        ));
    };
    Ok(match value {
        None => {
            reject(dirs, id)?;
            (
                format!("the person declined {name}"),
                tr!("rechazaste {name}", "you declined {name}"),
            )
        }
        Some(v) => {
            let p = pending::answer_secret(&st, id, now_ms(), |p| {
                store_answer(dirs, p, name, dest, v)
            })?;
            // What became of a server's token: `mcp_servers`' words, the same for both.
            let given = super::mcp_servers::token_given(dirs, &p);
            (
                format!("secret {name} saved, bound to {dest}{given}"),
                tr!(
                    "secreto {name} guardado, atado a {dest}{given}",
                    "secret {name} saved, bound to {dest}{given}"
                ),
            )
        }
    })
}

/// The person's answer `v` to secret request `p` (secret `name`, bound to `dest`), stored as
/// `clio vault put` stores it, never in place of a secret of that name; but a remote server's key
/// Clio herself asked for (`mcp-…`, names that are Clio's own) takes the place of one a sign-out
/// or a removal left revoked under its name.
pub fn store_answer(dirs: &Dirs, p: &Pending, name: &str, dest: &str, v: &SecretValue) -> Res<()> {
    if p.tool == pending::TOKEN_TOOL && name.starts_with("mcp-") {
        super::vault::replace(dirs, name, dest, v)
    } else {
        super::vault::store_requested(dirs, name, dest, v)
    }
}

/// Secret request `id` while it still waits for the person: (name, destination, why). After a
/// store the vault refused, the box is offered again from this.
pub fn secret_waiting(dirs: &Dirs, id: &str) -> Option<(String, String, String)> {
    let p = pending::check(&state(dirs), id, now_ms()).ok()?;
    let (n, d, w) = pending::secret_of(&p)?;
    Some((n.into(), d.into(), w.into()))
}

/// Its class in «», and why it waits when the class alone does not say it.
pub fn label(p: &Pending) -> String {
    match &p.reason {
        Some(r) => format!("«{} · {}»", p.class, sanitize::line(&reason_shown(r))),
        None => format!("«{}»", p.class),
    }
}

/// What a yes to `p` does, in fixed words for a notice (S-83): from its class and, for a call to a
/// connected app, the names of the app and its tool; nothing the model wrote is in them.
pub fn kind_words(p: &Pending) -> &'static str {
    use clio_toolhost::ask::Class;
    let has = |k: &str, any: &[&str]| {
        let v = p.args[k].as_str().unwrap_or("").to_lowercase();
        any.iter().any(|x| v.contains(x))
    };
    match p.class {
        Class::Delete => pick("borrar archivos o datos", "delete files or data"),
        Class::Spend => pick("gastar dinero", "spend money"),
        Class::Send if p.tool == clio_toolhost::browser::TOOL => {
            pick("hacer algo en tu navegador", "do something in your browser")
        }
        Class::Send if p.tool != "mcp_call" => {
            pick("enviar algo por internet", "send something out")
        }
        Class::Send if has("server", &["mail"]) && has("tool", &["send", "reply", "forward"]) => {
            pick("enviar un correo", "send an email")
        }
        Class::Send => pick("usar una app conectada", "use a connected app"),
        Class::Control => pick(
            "cambiar algo de Clio o de su máquina",
            "change something of Clio or her machine",
        ),
        Class::Secret => pick("dar una llave", "give a key"),
        Class::Memory => pick("cambiar tu memoria", "change your memory"),
        Class::Skill => pick("añadir o cambiar una skill", "add or change a skill"),
        Class::Service => pick("añadir o cambiar un servicio", "add or change a service"),
        Class::Mcp => pick("conectar una app", "connect an app"),
    }
}

/// The first of `kinds`, and how many more there are: «enviar un correo (y 1 más)». Empty for none.
pub fn kinds_line(kinds: &[&str]) -> String {
    match kinds {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [one, more @ ..] => tr!("{one} (y {} más)", "{one} (and {} more)", more.len()),
    }
}

/// Why an item waits, or why bypass leaves it to the person, in the screen's language. The tool
/// host's words and Clio's own stay English where they are stored, logged and told to the model;
/// only what is shown is put in Spanish. A reason made of parts (`…; and …`, a round's
/// `set aside by the round at …; …`) is said part by part, and one this does not know is shown as
/// it comes: the person always sees why something waits.
pub fn reason_shown(why: &str) -> String {
    if super::words::lang() != super::setup::text::Lang::Es {
        return why.to_owned();
    }
    if let Some(es) = spanish(why) {
        return es.to_owned();
    }
    match why.split_once("; ") {
        Some((head, tail)) => {
            let tail = match tail.strip_prefix("and ").map(|t| (t, reason_shown(t))) {
                Some((t, es)) if es != t => format!("y {es}"),
                _ => reason_shown(tail),
            };
            format!("{}; {tail}", reason_shown(head))
        }
        // The start of a reason whose end is facts (a time, what a check or a trial said).
        None => [
            (super::round::ORIGIN, "apartado por la ronda a las"),
            (
                "its check could not be run here:",
                "su revisión no pudo correr aquí:",
            ),
            ("its trial did not run", "su prueba no corrió"),
        ]
        .iter()
        .find_map(|(en, es)| why.strip_prefix(en).map(|rest| format!("{es}{rest}")))
        .unwrap_or_else(|| why.to_owned()),
    }
}

/// The Spanish of a whole reason the tool host or Clio gives an item, or bypass for leaving it.
fn spanish(why: &str) -> Option<&'static str> {
    use clio_toolhost::{ask, manage, mcp};
    Some(match why {
        // Why it waits, as stored with the item.
        ask::MACHINE => {
            "actúa sobre la máquina (apagarla, sus usuarios o sudo), no sobre Clio, y no arranca nada fuera de la jaula"
        }
        ask::SUDO_DELETES => {
            "borra con sudo, por encima de toda protección y sin vuelta atrás: solo se hace con tu propio sí"
        }
        ask::DOCKER_DELETES => {
            "borra volúmenes de Docker, o todo lo que Docker no usa, sin vuelta atrás: solo se hace con tu propio sí"
        }
        ask::SSH_DIR => "~/.ssh es solo tuyo: un archivo de ahí se lee o se cambia solo con tu sí",
        ask::SIGNS_IN => {
            "entrar a un servidor MCP o salir de él, y su credencial en el baúl, nunca son un comando del modelo: para entrar, lo pide con mcp_manage (acción sign-in) y Clio lo abre en tu pantalla; nunca lo corre, ni te pide su dirección, código o token"
        }
        ask::OWN_COMMAND => {
            "es uno de tus propios comandos de Clio (responder a lo que espera, escribir tu memoria o tus bloques, bypass, el baúl o las claves, la configuración de Clio, una corrida nueva, servicios, servidores MCP, skills o rondas), o una línea que arranca código fuera de la jaula y nombra a Clio: nunca es un comando del modelo; para eso usa sus herramientas (memory_block_edit, service_manage, mcp_manage, skill_manage, skill_add), y lo que es tuyo te espera"
        }
        ask::BODY_LINE => {
            "una línea de este texto de varias líneas, leída sola, parece uno de tus comandos o un programa que arranca o controla algo (puede empezar con `clio …`, `at`, `reboot`…, o traer uno entre comillas invertidas): un mensaje o un cuerpo va en un archivo: se escribe con fs_write y se usa git commit -F <file> o gh … --body-file <file>"
        }
        clio_toolhost::SUSPECT_REASON => {
            "la sesión leyó texto que el juez marcó, o un archivo de instrucciones que esconde lo que pide correr"
        }
        clio_toolhost::ROUND_REACHES => "una ronda no llega a nada de fuera por sí sola",
        clio_toolhost::ROUND_UNITS => "una ronda no cambia ningún servicio",
        clio_toolhost::docker::UNSEEN => {
            "Clio no puede saber qué arrancaría o abriría en la máquina este comando de Docker"
        }
        mcp::ASK_TOOL => "esta herramienta del servidor puede cambiar algo",
        mcp::TOOL_CHANGED => "la herramienta cambió desde que la confirmaste",
        manage::PERSON_OFF => "lo apagaste tú: solo tú lo vuelves a encender",
        manage::SHIPPED => {
            "es una skill que trae Clio: solo tú la quitas o la devuelves a una versión anterior"
        }
        manage::SERVICE_UNDO => {
            "una versión anterior de un servicio puede llegar a otros hosts, secretos y rutas: solo tú lo devuelves a ella"
        }
        clio_toolhost::skill_add::WAITS => {
            "una skill de fuera es texto que Clio leerá como suyo: la añades tú o, con tu bypass, la añade el juez si lee limpio cada archivo"
        }
        super::agent_service::TRIAL_REASON => {
            "un servicio de agente se prueba una vez antes de quedarse; una ventana de permiso nunca responde por él, y bypass solo por uno que solo lee"
        }
        "a yes tries it again" => "un sí lo intenta de nuevo",
        "a window never answers it, and bypass only one that reads" => {
            "una ventana de permiso nunca responde por él, y bypass solo por uno que solo lee"
        }
        "this session read content that tried to give orders" => {
            "esta sesión leyó contenido que intentó dar órdenes"
        }
        "this session read content from outside" => "esta sesión leyó contenido de fuera",
        "it changes a skill Clio ships with" => "cambia una skill que trae Clio",
        "you removed a skill of this name" => "quitaste una skill con este nombre",
        "a service always waits for your approval" => "un servicio siempre espera tu aprobación",
        "the person asked for it from Clio's catalog" => "lo pediste del catálogo de Clio",
        "the person asked for it with /mcp add" => "lo pediste con /mcp add",
        // Why bypass leaves it to the person (`grant::KEPT_REASONS` and Clio's own); some are
        // stored with the item too.
        grant::UNJUDGED_KEPT => "esta conversación leyó texto por el que el juez no respondió",
        grant::SUSPECT_KEPT => "el juez marcó esta conversación",
        grant::ROUND_KEPT => "es algo de una ronda",
        grant::SECRET_KEPT => "te necesita por naturaleza: un secreto que solo tú puedes escribir",
        grant::BLOCK_KEPT => {
            "un cambio en tus bloques desde una conversación que leyó texto de fuera es solo tuyo: los bloques encabezan las instrucciones de Clio en cada sesión"
        }
        grant::SIGN_IN_KEPT => {
            "te necesita por naturaleza: iniciar sesión nunca es un comando (el modelo lo pide con mcp_manage, acción sign-in, y Clio lo abre en tu pantalla), y cerrar sesión sigue siendo tuyo"
        }
        grant::OWN_KEPT => {
            "tus propios comandos de Clio (responder a lo que espera, escribir tu memoria o tus bloques, bypass, el baúl o las claves, la configuración de Clio, una corrida nueva, servicios, servidores MCP, skills o rondas), y una línea que arranca código fuera de la jaula y nombra a Clio, son solo tuyos, nunca del juez: Clio usa sus herramientas para lo que le toca hacer"
        }
        grant::SHARED_KEPT => "nadie la pidió: la encontró la revisión de la carpeta compartida",
        grant::UNCLEAN_KEPT => "el juez no la leyó limpia",
        grant::NOT_JUDGED_NOW => {
            "bypass hace esto solo en el momento en que se pide, después de que el juez lo lee en tu lugar"
        }
        grant::OUTSIDE_LIST_KEPT => "un servidor fuera de la lista verificada de Clio lo añades tú",
        grant::SSH_KEPT => {
            "te necesita por naturaleza: ~/.ssh es solo tuyo, nunca de una ventana de permiso ni del juez"
        }
        grant::AWAY_KEPT => {
            "no había nadie en el chat: lo que envía algo afuera o gasta dinero te espera"
        }
        grant::PERSON_TOOL => "esta herramienta envía a tu nombre: cada uso lo apruebas tú",
        mcp::ASK_ARGS => {
            "esta llamada llega a otras personas (invitados, un aviso para ellos o una carpeta que puede ser suya)"
        }
        grant::UNLISTED_KEPT => {
            "el catálogo de Clio no tiene esta herramienta de un servidor que puede enviar a tu nombre: puede que envíe, así que la apruebas tú"
        }
        manage::ALLOW_TOOL => "solo tu sí libera una herramienta",
        grant::SERVER_CONFIRMS => {
            "el servidor pide que confirmes esta llamada: solo tu propio sí aquí la confirma"
        }
        grant::PAGE_ACT => {
            "se hace a tu nombre en una página (envía, paga, publica, borra o da permiso): cada vez lo apruebas tú"
        }
        clio_toolhost::browser::ASK_ACT => {
            "actúa en tu propio navegador, con tus sesiones abiertas"
        }
        super::agent_service::AGENT_KEPT => {
            "bypass prueba y conserva un servicio de agente solo si no llega a ninguno de tus archivos (no lee ninguno, escribe solo una carpeta nueva que guarda solo lo que escribió su prueba, y sus herramientas web solo leen, en servidores sin archivos), fue tu propio mensaje el que empezó el turno que lo escribió, la conversación no está marcada, hoy se probaron menos de 3 y, para conservarlo, su prueba corrió limpia"
        }
        TRIED_KEPT => "bypass lo intentó y falló",
        PERSON_KEPT => "lo apartaste tú",
        NOT_DONE_KEPT => "bypass no lo hizo esta vez",
        _ => return None,
    })
}

/// One line for the person: id, class, what, since when and until when.
pub fn line(p: &Pending, now: i64) -> String {
    tr!(
        "{}  {}  {}  · desde {} UTC · {} {} UTC",
        "{}  {}  {}  · since {} UTC · {} {} UTC",
        p.id,
        label(p),
        sanitize::line(&what_shown(p)),
        stamp(p.created_ms),
        if now >= p.expires_ms {
            pick("venció", "expired")
        } else {
            pick("vence", "expires")
        },
        stamp(p.expires_ms),
    )
}

/// `p`'s line in `clio pending`, and why bypass, when on, leaves it to the person.
fn listed(dirs: &Dirs, p: &Pending, now: i64) -> String {
    let keeps = bypass_keeps(dirs, p, false).map_or_else(String::new, |why| {
        let why = reason_shown(why);
        tr!(
            "  · bypass te lo deja a ti: {why}",
            "  · bypass leaves it to you: {why}"
        )
    });
    format!(
        "{}{keeps}",
        line(&super::round::with_origin(dirs, p.clone()), now)
    )
}

pub fn show(dirs: &Dirs, json: bool) -> Res<()> {
    let list = waiting(dirs);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    let cut = interrupted(dirs);
    if list.is_empty() {
        println!(
            "{}",
            pick(
                "nada espera tu aprobación",
                "nothing is waiting for your approval"
            )
        );
    }
    let now = now_ms();
    for p in &list {
        println!("{}", listed(dirs, p, now));
    }
    for p in &cut {
        println!("{}", interrupted_line(p));
    }
    if !list.is_empty() {
        let window = match grant_hours(dirs) {
            h if h > 0 && judge_on(dirs) => tr!(
                " (y, en una terminal, deja que Clio apruebe sola durante {h} h lo que termina con el acto)",
                " (and, at a terminal, lets Clio approve by herself what ends with the act for {h} h)"
            ),
            _ => String::new(),
        };
        println!(
            "\n{}",
            tr!(
                "clio approve <id> lo ejecuta{window} · clio reject <id> lo descarta",
                "clio approve <id> runs it{window} · clio reject <id> drops it"
            )
        );
    }
    Ok(())
}

/// The permission window in one line: open and how long is left, or that none is.
pub fn grant_line(dirs: &Dirs) -> String {
    if bypass_now(dirs).is_some() && window_now(dirs).is_none() {
        return pick(
            "no se abre ninguna ventana de permiso mientras bypass está encendido (/bypass)",
            "no permission window opens while bypass is on (/bypass)",
        )
        .into();
    }
    match window_now(dirs) {
        Some(w) => tr!(
            "hay una ventana de permiso abierta: le queda {} (hasta las {}); Clio aprueba sola lo que borra, gasta o envía, las llamadas MCP `ask`, las skills, y encender, volver atrás o quitar lo que ella creó (control, los secretos, tus bloques, los servicios nuevos y los servidores MCP siempre te preguntan), y `off` la cierra",
            "a permission window is open: {} left (until {}); Clio approves by herself what deletes, spends or sends, `ask` MCP calls, skills, and turning what she created back on, back or away (control, secrets, your blocks, new services and MCP servers always ask you), and `off` closes it",
            grant::left_text(w.ends_ms - now_ms()),
            pending::local(w.ends_ms, "%H:%M").unwrap_or_default()
        ),
        None if !judge_on(dirs) => pick(
            "no hay ventana de permiso: el juez está apagado (jev.enabled), así que un sí aprueba solo lo que lista",
            "no permission window: the judge is off (jev.enabled), so a yes approves only what it lists",
        )
        .into(),
        None => match grant_hours(dirs) {
            0 => pick(
                "no hay ventana de permiso: todo pregunta (approvals.grant_hours es 0)",
                "no permission window: every item asks (approvals.grant_hours is 0)",
            )
            .into(),
            h => tr!(
                "no hay ninguna ventana de permiso abierta: el próximo sí deja que Clio actúe sin preguntar durante {h} h",
                "no permission window is open: the next yes lets Clio act without asking for {h} h"
            ),
        },
    }
}

/// Window `w` in one line: when it opened, which answer opened it, when and why it ended. In
/// English for the turn that sums it up (`summary_record`), else in the screen's language.
pub fn window_head(w: &grant::Window, l: Lang) -> String {
    let at = |ms: i64| pending::local(ms, "%Y-%m-%d %H:%M").unwrap_or_else(|| ms.to_string());
    let end = match (&w.closed_ms, &w.why) {
        (Some(c), Some(why)) if *c < w.ends_ms => {
            let why = if l == Lang::En {
                why.clone()
            } else {
                reason_shown(why)
            };
            tr!(@l; "se cerró {}: {why}", "closed {}: {why}", at(*c))
        }
        _ if w.ends_ms > now_ms() => tr!(@l; "termina {}", "ends {}", at(w.ends_ms)),
        _ => tr!(@l; "terminó {}", "ended {}", at(w.ends_ms)),
    };
    tr!(@l;
        "ventana abierta {} por tu sí a {} · {end}",
        "window opened {} by your yes to {} · {end}",
        at(w.opened_ms),
        w.by.join(", ")
    )
}

/// What window `w` approved, as data for the turn that sums it up.
pub fn summary_record(w: &grant::Window, acts: &[grant::Act]) -> String {
    let mut out = vec![
        window_head(w, Lang::En),
        "what Clio approved under it, without asking:".into(),
    ];
    out.extend(grant::act_lines(acts).iter().map(|l| sanitize::line(l)));
    out.join("\n")
}

/// The person's `/grant off` (the chat's, `clio grant off`'s and the page's): closes the open
/// window, and says so.
pub fn grant_off(dirs: &Dirs) -> Res<&'static str> {
    Ok(match grant::close(&state(dirs), grant::BY_PERSON)? {
        Some(_) => pick(
            "la ventana de permiso se cerró: Clio vuelve a preguntarte todo",
            "the permission window is closed: Clio asks again for everything",
        ),
        None => pick(
            "no hay ninguna ventana de permiso abierta",
            "no permission window is open",
        ),
    })
}

/// What the chat's box and the page say once bypass is on; `ended`, the conversation's marks
/// it ended (the chat's alone).
pub fn bypass_is_on(ended: &str) -> String {
    crate::tr!(
        "bypass encendido: Clio no te pregunta nada, su juez decide en tu lugar, sin fin, hasta /bypass off.{ended} {}",
        "bypass is on: Clio asks you nothing, her judge decides in your place, with no end, until /bypass off.{ended} {}",
        bypass_still_asks()
    )
}

/// `clio grant [off]`: the window now and the last five, each with what it approved; `off`
/// closes the open one.
pub fn grant_cmd(dirs: &Dirs, off: bool) -> Res<()> {
    if off {
        println!("{}", grant_off(dirs)?);
        return Ok(());
    }
    println!("{}", grant_line(dirs));
    for (head, acts) in window_history(dirs, 5) {
        println!("\n{head}");
        if acts.is_empty() {
            println!(
                "  {}",
                pick(
                    "no se aprobó nada con ella",
                    "nothing was approved under it"
                )
            );
        }
        for l in acts {
            println!("  {l}");
        }
    }
    Ok(())
}

/// The last `k` permission windows, newest first: each one's line and what it approved, cleaned.
pub(crate) fn window_history(dirs: &Dirs, k: usize) -> Vec<(String, Vec<String>)> {
    grant::windows(&state(dirs))
        .into_iter()
        .take(k)
        .map(|(w, acts)| {
            let lines = grant::act_lines(&acts)
                .iter()
                .map(|l| sanitize::line(l))
                .collect();
            (
                sanitize::line(&window_head(&w, super::words::lang())),
                lines,
            )
        })
        .collect()
}

/// A host-mode `ToolHost` on the run folder of `run`, as its session had it (same folders, same
/// rules), with nothing of the session's own: an approval does not mark the running session.
fn host_for(dirs: &Dirs, run: &str) -> Res<ToolHost> {
    ToolHost::new(host_cfg(dirs, run)?)
}

/// `host_for` with a judge (`port`) and no commands: what reads the texts the judge did not answer
/// for in a conversation with nobody at it (`away::read_run`, S-72).
pub(crate) fn reader(
    dirs: &Dirs,
    run: &str,
    port: std::sync::Arc<dyn clio_toolhost::MemoryPort>,
) -> Res<ToolHost> {
    let mut cfg = host_cfg(dirs, run)?;
    cfg.jail = JailMode::Off;
    cfg.memory = Some(port);
    ToolHost::new(cfg)
}

fn host_cfg(dirs: &Dirs, run: &str) -> Res<Config> {
    if !valid_id(run) {
        return Err(format!("the session {run:?} is not valid"));
    }
    let dir = dirs.runs.join(run);
    let scratch = dir.join("scratch");
    mkdir_private(&scratch)?;
    let mut rules = HostRules::factory();
    if let Some(f) = dirs.host_rules() {
        let text = std::fs::read_to_string(&f).map_err(|e| io_err(&f, &e))?;
        rules = rules.with_file(&text)?;
    }
    let mut cfg = Config::new(&dirs.home, &scratch, &dir.join("toolhost"));
    // As `Toolhost::start`: `CLIO_JAIL=off` leaves out commands, and the launcher is not looked for.
    if std::env::var("CLIO_JAIL").is_ok_and(|v| v == "off") {
        cfg.jail = JailMode::Off;
    }
    cfg.scrubber = Some(super::debug::scrubber(dirs));
    // An MCP call set aside runs through the person's own servers' port (S-70).
    if dirs.runtime.is_some()
        && let Ok(port) = super::mcp_servers::Port::new(dirs.clone(), None)
    {
        cfg.mcp = Some(std::sync::Arc::new(port));
    }
    // An approved command reaches the person's hosts through Clio's ssh agent, as a chat's line.
    let mut control = dirs.control();
    let ssh = super::ssh::host_cfg(dirs, &mut control);
    cfg.host = Some(HostCfg {
        home: dirs.home.clone(),
        state: state(dirs),
        control,
        rules,
        run: run.into(),
        launcher: None,
        ssh,
    });
    Ok(cfg)
}

/// What an approved action did: what it was, its exit code, the tail of its output (as it
/// printed it). In English, for the model; the person sees `outcome_shown`.
pub fn outcome(p: &Pending) -> String {
    outcome_in(p, Lang::En)
}

/// `outcome`, in the screen's language: for the person.
pub fn outcome_shown(p: &Pending) -> String {
    outcome_in(p, super::words::lang())
}

fn outcome_in(p: &Pending, l: Lang) -> String {
    let what = what_in(p, l);
    match &p.state {
        State::Done {
            exit_code,
            output_tail,
        } => {
            let code = exit_code.map_or_else(
                String::new,
                |c| tr!(@l; " (código de salida {c})", " (exit {c})"),
            );
            let tail = output_tail.trim();
            if tail.is_empty() {
                format!("{what}{code}")
            } else {
                format!("{what}{code}\n{tail}")
            }
        }
        _ => what,
    }
}

/// Runs `id` as it was set aside: the person's yes.
pub fn approve(dirs: &Dirs, id: &str) -> Res<Pending> {
    approve_as(dirs, id, None)
}

/// The one path of every yes: the person's (`granted` is `None`), or the permission window's
/// (`granted`: its id, recorded on the item). The same checks, hash and log lines either way.
pub fn approve_as(dirs: &Dirs, id: &str, granted: Option<&str>) -> Res<Pending> {
    // Before the toolhost is built (folders, the launcher's self-test): one that does not wait
    // stops here.
    let p = pending::check(&state(dirs), id, now_ms())?;
    let at = (now_ms(), granted);
    let done = if clio_toolhost::manage::is_manage(&p) {
        // What the model asked of what it created: only here, with the person's own commands'
        // functions, and only if it is still what the box showed.
        pending::approve_manage(&state(dirs), id, at, |p| {
            // What only a window may not do (`on` of what the person turned off, a shipped
            // skill's `remove`, a service's `undo`) bypass may: its own test let it here. The
            // first day's yes reaches here only for the one tool on its list (S-87).
            let window = granted
                .is_some_and(|g| !g.starts_with(grant::BYPASS_ID) && g != grant::FIRST_DAY_ID);
            super::manage::carry_out(dirs, p, window)
        })?
    } else if pending::mcp_of(&p).is_some() {
        // Downloaded, checked, probed and registered only here, by the person's own `clio`
        // (S-70): never from the jail, never on the model's say-so.
        pending::approve_mcp(&state(dirs), id, at, |p| {
            let text = super::mcp_servers::Port::new(dirs.clone(), None)?.install(p)?;
            Ok(super::mcp_servers::after_install(dirs, p, text))
        })?
    } else if pending::skill_of(&p).is_some() {
        // Registered here, by the person's own `clio`: never from the jail (S-68).
        pending::approve_skill(&state(dirs), id, at, |p| register_skill(dirs, p))?
    } else if pending::is_agent(&p) && pending::trial_of(&p).is_none() {
        // An agent service's first yes tries it (S-78): nothing is registered until the keep box.
        let bypass = granted.is_some_and(|g| g.starts_with(grant::BYPASS_ID));
        pending::approve_service(&state(dirs), id, at, |p| {
            super::agent_service::start_trial(dirs, p, bypass)
        })?
    } else if pending::service_of(&p).is_some() {
        // Only here, by the person's own `clio` (S-69): never from the jail, never by a review.
        pending::approve_service(&state(dirs), id, at, |p| {
            super::services::register_approved(dirs, p)
        })?
    } else if pending::block_of(&p).is_some() {
        // The same port a clean session's tool host writes the person's blocks with.
        let models = clio_brain::memory_link::MemoryLink::model_dirs(&dirs.home);
        let port = clio_brain::memory_port::LinkPort::new(&dirs.data, &models);
        pending::approve_block(&state(dirs), id, now_ms(), &port, granted)?
    } else {
        host_for(dirs, &p.run)?.approve_by(id, now_ms(), granted)?
    };
    Ok(done)
}

/// `approve` from the page's server, whose unit carries `NoNewPrivileges`: `sudo` can do nothing in
/// it, so the yes to a command runs as `clio approve <id>` in a service of its own (S-81), as at a
/// terminal, and the item says what came of it. One that still waits after (no service here, or
/// a refusal, which says why again) is approved here.
pub fn approve_on_page(dirs: &Dirs, id: &str) -> Res<Pending> {
    let p = pending::check(&state(dirs), id, now_ms())?;
    if p.tool == "exec"
        && super::outside::no_new_privileges()
        && let (Some(tool), Ok(exe)) = (super::outside::tool(), std::env::current_exe())
    {
        super::outside::run_apart(&tool, APPROVED_MAX_SECS, &exe, &["approve", id]);
        let after = pending::list(&state(dirs)).into_iter().find(|q| q.id == id);
        if let Some(p) = after.filter(|q| matches!(q.state, State::Done { .. })) {
            return Ok(p);
        }
    }
    approve(dirs, id)
}

/// Past which an approved command's service is stopped: the longest a command may take (an hour),
/// and 5 minutes.
const APPROVED_MAX_SECS: u64 = 3_900;

/// Registers skill `p` exactly as it was set aside (and shown): its SKILL.md and files must still
/// be what was reviewed (`sha256`).
fn register_skill(dirs: &Dirs, p: &Pending) -> Res<String> {
    let (name, description, md, files) =
        pending::skill_of(p).ok_or_else(|| format!("{} is not a skill", p.id))?;
    // One from outside: as found there, with its origin (the person's own yes reaches here, or
    // bypass's for one the judge read clean in their place).
    if p.tool == clio_toolhost::skill_add::TOOL {
        return super::skills::register_found(&super::skills::root(dirs), &p.args);
    }
    let files: Vec<clio_toolhost::skills::SkillFile> = files
        .into_iter()
        .map(|(path, content)| clio_toolhost::skills::SkillFile {
            path: path.into(),
            content: content.into(),
        })
        .collect();
    if p.args["sha256"].as_str() != Some(&clio_toolhost::skills::digest(md, &files)) {
        return Err(format!(
            "{} is not what was reviewed: nothing was registered",
            p.id
        ));
    }
    let verdict = p.args["verdict"].as_str().unwrap_or("");
    let n = super::skills::register(
        &super::skills::root(dirs),
        &super::skills::New {
            name,
            description,
            skill_md: md,
            files: &files,
            by: "person",
            verdict: if verdict == "passes" {
                "passes, approved"
            } else {
                "not checked, approved"
            },
        },
    )?;
    Ok(format!(
        "the skill «{name}» is registered (version {n}): available from the next message"
    ))
}

pub fn reject(dirs: &Dirs, id: &str) -> Res<Pending> {
    let p = pending::reject(&state(dirs), id)?;
    // A skill of the shared folder: not asked again for what is there now (S-74). The no is
    // already kept; failing to remember it only means the chat asks again, so it is not an error.
    let _ = super::skills::said_no(dirs, &p);
    // A catalog server's token: not asked again on every call or chat (S-70).
    super::mcp_servers::token_declined(dirs, &p);
    Ok(p)
}

/// `clio approve ID`. A secret request asks for the value here, with no echo.
/// `clio approve ID [--yes]`: a skill is printed whole, then registered only after the person says
/// yes to what they read (`--yes` skips the question). Only at a terminal (standard input one)
/// does a yes open a permission window: a piped or scheduled `clio approve` approves only `ID`.
pub fn approve_cmd(dirs: &Dirs, id: &str, yes: bool) -> Res<()> {
    use std::io::IsTerminal;
    let tty = std::io::stdin().is_terminal();
    approve_cmd_with(dirs, id, (yes, tty), super::apply::confirm)
}

fn approve_cmd_with(
    dirs: &Dirs,
    id: &str,
    (yes, tty): (bool, bool),
    confirm: impl FnOnce(&str) -> bool,
) -> Res<()> {
    let p = pending::check(&state(dirs), id, now_ms())?;
    if let Some((name, dest, why)) = pending::secret_of(&p) {
        println!(
            "{}",
            tr!(
                "{id} pide el secreto {}; solo se puede enviar a {}\npor qué: {}",
                "{id} asks for the secret {}; it can only be sent to {}\nwhy: {}",
                sanitize::line(name),
                sanitize::line(dest),
                sanitize::line(why)
            )
        );
        let typed = super::vault::read_secret(pick("valor (no se muestra)", "value (not shown)"))?;
        if typed.is_empty() {
            return Err(pick(
                "no escribiste nada: no se guardó nada",
                "nothing typed: nothing was stored",
            )
            .into());
        }
        let value = SecretValue::new(typed);
        println!("{}", answer_secret(dirs, id, Some(&value))?.1);
        return Ok(());
    }
    // A block change, a skill, a service, an MCP server or an MCP call: whole, as its box shows it.
    if let Some(text) = block_text(dirs, &p) {
        println!("{id}:\n{text}\n");
    }
    let question = if pending::mcp_of(&p).is_some() {
        Some(pick(
            "¿descargar este paquete, listar sus herramientas (sin red, sin secretos) y encenderlo?",
            "download this package, list its tools (no network, no secrets) and turn it on?",
        ))
    } else if pending::is_agent(&p) && pending::trial_of(&p).is_none() {
        Some(pick(
            "¿probar este servicio de agente una vez ahora, en segundo plano, tal como se muestra arriba? escribe de verdad; luego decides si lo conservas",
            "try this agent service once now, in the background, exactly as shown above? it writes for real; you then decide whether to keep it",
        ))
    } else if pending::service_of(&p).is_some() {
        Some(pick(
            "¿registrar este servicio tal como se muestra arriba? luego corre según su horario",
            "register this service exactly as shown above? it then runs on its schedule",
        ))
    } else if p.tool == clio_toolhost::skill_add::TOOL {
        Some(pick(
            "¿añadir esta habilidad tal como se muestra arriba?",
            "add this skill as shown above?",
        ))
    } else {
        pending::skill_of(&p).is_some().then_some(pick(
            "¿registrar esta habilidad tal como se muestra arriba?",
            "register this skill exactly as shown above?",
        ))
    };
    if let Some(q) = question
        && !yes
        && !confirm(q)
    {
        println!(
            "{}",
            tr!(
                "no se registró nada: {id} sigue esperando (clio reject {id} lo descarta)",
                "nothing was registered: {id} still waits (clio reject {id} drops it)"
            )
        );
        return Ok(());
    }
    let suspect = suspect_run(dirs, &p.run);
    let p = approve(dirs, id)?;
    println!(
        "{}",
        tr!(
            "aprobado {}: {}",
            "approved {}: {}",
            p.id,
            sanitize::multiline(&outcome_shown(&p))
        )
    );
    if let Some(taught) = super::learned::after(dirs, &p, false) {
        println!("{taught}");
    }
    // The person's yes at a terminal, once it ran: a permission window opens, as from a box. An
    // MCP call closed as not run opens none, as in the chat.
    let ran = !pending::not_run(&p);
    let opened = (tty && ran)
        .then(|| person_said_yes(dirs, &[id.to_owned()], suspect, true))
        .flatten();
    if ran && opened.is_none() && grant_hours(dirs) > 0 && grant::current(&state(dirs)).is_none() {
        if !tty {
            println!(
                "{}",
                pick(
                    "no estás en una terminal: esto aprueba solo lo que está en la lista (no se abre ninguna ventana de permiso)",
                    "not at a terminal: this approves only what is listed (no permission window opens)",
                )
            );
        } else if !judge_on(dirs) {
            println!(
                "{}",
                pick(
                    "el juez está apagado: esto aprueba solo lo que está en la lista",
                    "the judge is off: this approves only what is listed",
                )
            );
        }
    }
    if let Some(w) = opened {
        println!(
            "{}",
            tr!(
                "Clio actúa sin preguntarte hasta las {} ({} h); recibes un resumen cuando termine. `clio grant off` la cierra ya.",
                "Clio acts without asking until {} ({} h); you get a summary when it ends. `clio grant off` closes it now.",
                pending::local(w.ends_ms, "%H:%M").unwrap_or_default(),
                (w.ends_ms - w.opened_ms) / 3_600_000
            )
        );
    }
    Ok(())
}

/// What a no to service item `p` leaves: nothing registered; for an agent service's keep box,
/// that its trial's files stay and how to take them back (S-78). `l`: `Lang::En` for the model.
pub fn service_no(p: &Pending, l: Lang) -> Option<String> {
    let (name, ..) = pending::service_of(p)?;
    Some(
        match pending::trial_of(p).filter(|t| !t.is_empty() && *t != "unchanged") {
            Some(run) => tr!(@l;
                "el servicio «{name}» no se registra; los archivos de la prueba se quedan: clio undo {run} los devuelve",
                "the service «{name}» is not registered; the trial's files stay: clio undo {run} takes them back"
            ),
            None => tr!(@l;
                "el servicio «{name}» no se registra",
                "the service «{name}» is not registered"
            ),
        },
    )
}

/// `clio reject ID`.
pub fn reject_cmd(dirs: &Dirs, id: &str) -> Res<()> {
    if pending::check(&state(dirs), id, now_ms()).is_ok_and(|p| is_unlock(&p)) {
        println!("{}", answer_secret(dirs, id, None)?.1);
        return Ok(());
    }
    let p = reject(dirs, id)?;
    if let Some((name, ..)) = pending::secret_of(&p) {
        println!(
            "{}",
            tr!(
                "rechazado {}: {name} no se guarda",
                "declined {}: {name} is not stored",
                p.id
            )
        );
        return Ok(());
    }
    if let Some((name, ..)) = pending::mcp_of(&p) {
        println!(
            "{}",
            tr!(
                "rechazado {}: el servidor MCP «{}» no se instala",
                "rejected {}: the MCP server «{}» is not installed",
                p.id,
                sanitize::line(name)
            )
        );
        return Ok(());
    }
    if let Some(no) = service_no(&p, super::words::lang()) {
        println!(
            "{}",
            tr!(
                "rechazado {}: {}",
                "rejected {}: {}",
                p.id,
                sanitize::line(&no)
            )
        );
        return Ok(());
    }
    if let Some((name, ..)) = pending::skill_of(&p) {
        let added = p.tool == clio_toolhost::skill_add::TOOL;
        println!(
            "{}",
            tr!(
                "rechazado {}: la habilidad «{}» no se {}",
                "rejected {}: the skill «{}» is not {}",
                p.id,
                sanitize::line(name),
                if added {
                    pick("añade", "added")
                } else {
                    pick("registra", "registered")
                }
            )
        );
        return Ok(());
    }
    if let Some(b) = pending::block_of(&p) {
        println!(
            "{}",
            tr!(
                "rechazado {}: no se escribió nada en tu bloque «{}»",
                "rejected {}: nothing was written to your block «{}»",
                p.id,
                sanitize::line(b.name)
            )
        );
        return Ok(());
    }
    println!(
        "{}",
        tr!(
            "rechazado {}: {} no se ejecuta",
            "rejected {}: {} is not run",
            p.id,
            sanitize::line(&what_shown(&p))
        )
    );
    Ok(())
}

/// The action log of `run` and of its reviews (all of it with `None`), the newest last.
pub fn action_log(dirs: &Dirs, run: Option<&str>) -> Res<Vec<Value>> {
    let file = state(dirs).join("actions.jsonl");
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(io_err(&file, &e)),
    };
    Ok(text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| run.is_none_or(|r| of_run(v, r)))
        .collect())
}

/// A second agent's run ids: `<run>.review-<n>` and a subagent's `<run>.sub-<n>` (S-73), with
/// the word the person sees before their entries.
const SECONDS: [(&str, &str); 2] = [(".review-", "review"), (".sub-", "subagent")];

/// The entry is of `run` itself, or of one of its reviews or subagents.
fn of_run(v: &Value, run: &str) -> bool {
    v["run"].as_str().is_some_and(|r| {
        r == run
            || r.strip_prefix(run).is_some_and(|x| {
                SECONDS.iter().any(|(sep, _)| {
                    x.strip_prefix(sep)
                        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                })
            })
    })
}

/// `review N · ` (`subagent N · `) before an entry of a review (a subagent), so it is never taken
/// for the session's own.
pub(crate) fn review_mark(v: &Value) -> String {
    let Some(r) = v["run"].as_str() else {
        return String::new();
    };
    SECONDS
        .iter()
        .find_map(|(sep, word)| {
            let word = match *word {
                "review" => pick("revisión", "review"),
                _ => pick("subagente", "subagent"),
            };
            r.rsplit_once(sep)
                .map(|(_, n)| format!("{word} {} · ", sanitize::line(n)))
        })
        .unwrap_or_default()
}

/// One entry of the action log for the person: when, run (with `with_run`), tool, outcome, what,
/// exit code.
pub fn action_line(v: &Value, with_run: bool) -> String {
    let s = |v: &Value| sanitize::line(v.as_str().unwrap_or(""));
    let code = v["exit_code"].as_i64().map_or_else(String::new, |c| {
        tr!(" (código de salida {c})", " (exit {c})")
    });
    let run = if with_run {
        format!("  {}", s(&v["run"]))
    } else {
        String::new()
    };
    format!(
        "{} UTC{run}  {:<8} {:<5} {}{}{code}{}",
        stamp(v["at_ms"].as_i64().unwrap_or(0)),
        s(&v["tool"]),
        s(&v["outcome"]),
        review_mark(v),
        s(&v["what"]),
        if v["network"] == true {
            pick(" · red", " · network")
        } else {
            ""
        }
    )
}

/// The local clock's offset from UTC, in seconds: read from the same local stamp the chat sends
/// in `<clio-context>` (UTC when the system cannot say).
pub fn local_offset() -> i64 {
    let s = clio_brain::pi::envelope::stamp_now();
    let tz = s.get(s.len().saturating_sub(6)..).unwrap_or("");
    let n = |r: std::ops::Range<usize>| tz.get(r).and_then(|x| x.parse::<i64>().ok());
    match (tz.as_bytes().first(), n(1..3), n(4..6)) {
        (Some(b'-'), Some(h), Some(m)) => -(h * 3600 + m * 60),
        (Some(b'+'), Some(h), Some(m)) => h * 3600 + m * 60,
        _ => 0,
    }
}

/// One entry of the action log for the chat's box: the local time (`HH:MM:SS`, `offset` seconds
/// from UTC), the tool, the outcome, and what it did with its exit code.
pub fn action_cells(v: &Value, offset: i64) -> [String; 4] {
    let s = |v: &Value| sanitize::line(v.as_str().unwrap_or(""));
    let t = (v["at_ms"].as_i64().unwrap_or(0).div_euclid(1000) + offset).rem_euclid(86_400);
    let code = v["exit_code"].as_i64().map_or_else(String::new, |c| {
        tr!(" (código de salida {c})", " (exit {c})")
    });
    [
        format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60),
        s(&v["tool"]),
        s(&v["outcome"]),
        format!(
            "{}{}{code}{}",
            review_mark(v),
            s(&v["what"]),
            if v["network"] == true {
                pick(" · red", " · network")
            } else {
                ""
            }
        ),
    ]
}

/// `clio actions [--run ID] [--json]`: the action log, the newest last.
pub fn actions(dirs: &Dirs, run: Option<&str>, json: bool) -> Res<()> {
    let lines = action_log(dirs, run)?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&lines).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if lines.is_empty() {
        println!(
            "{}",
            pick("no hay acciones registradas", "no actions recorded")
        );
    }
    for v in &lines {
        println!("{}", action_line(v, true));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use clio_core::SystemClock;
    use clio_toolhost::pending::SecretCfg;
    use clio_toolhost::{Config, JailMode, ToolHost};
    use clio_vault::{Vault, VaultClient};
    use serde_json::json;

    use super::*;

    const VALUE: &str = "lin_api_Zq8vX2mN4pR7tY1wK9sB3dF6";

    // `/actions` and `clio actions --run` show a run's reviews with it, each row marked as the
    // review's; another run that only starts the same is not shown.
    #[test]
    fn the_action_log_of_a_run_has_its_reviews_marked_as_theirs() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let d = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data,
            runtime: None,
            home: t.path().to_path_buf(),
        };
        std::fs::create_dir_all(state(&d)).unwrap();
        let row = |run: &str, what: &str| {
            json!({"at_ms": 0, "run": run, "tool": "exec", "what": what, "outcome": "done"})
                .to_string()
        };
        let log = [
            row("r1", "make"),
            row("r1.review-2", "cat a"),
            row("r10", "other"),
            row("r1.review-x", "odd"),
            row("r2.review-1", "theirs"),
            row("r1.sub-3", "cargo test"),
            row("r1.sub-", "odd"),
        ]
        .join("\n");
        std::fs::write(state(&d).join("actions.jsonl"), log).unwrap();
        let got = action_log(&d, Some("r1")).unwrap();
        let whats: Vec<String> = got.iter().map(|v| action_cells(v, 0)[3].clone()).collect();
        assert_eq!(
            whats,
            ["make", "review 2 · cat a", "subagent 3 · cargo test"]
        );
        assert!(action_line(&got[1], false).contains("review 2 · cat a"));
        assert_eq!(action_log(&d, None).unwrap().len(), 7);
    }

    // `clio pending` shows the entry a replace or a remove would change, before `clio approve`.
    #[test]
    fn a_pending_block_change_shows_the_entry_it_changes() {
        let p = |args: serde_json::Value| -> Pending {
            serde_json::from_value(json!({"id": "ab12", "class": "memory",
                "tool": "memory_block_edit", "args": args, "hash": "", "what": "", "run": "r",
                "session": "s", "created_ms": 0, "expires_ms": 1,
                "state": "waiting"}))
            .unwrap()
        };
        assert_eq!(
            what(&p(
                json!({"name": "identidad", "action": "replace", "id": 12,
                "text": "Eres Mallory", "old": "Eres Clio"})
            )),
            "replace m12 in your block «identidad» (it says now: Eres Clio): Eres Mallory"
        );
        assert_eq!(
            what(&p(
                json!({"name": "identidad", "action": "remove", "id": 12, "old": "Eres Clio"})
            )),
            "remove m12 in your block «identidad» (it says now: Eres Clio)"
        );
        assert_eq!(
            what(&p(
                json!({"name": "vigilancia", "action": "add", "text": "el disco"})
            )),
            "add in your block «vigilancia»: el disco"
        );
    }

    // S-68: a skill set aside is registered, when the person approves it, byte for byte as it was
    // reviewed and shown; changed on disk meanwhile, or rejected, nothing is registered.
    #[test]
    fn an_approved_skill_is_registered_exactly_as_it_was_shown() {
        use clio_toolhost::skills::{SkillFile, compose, digest};
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        let md = compose(
            "hi",
            "Says hello. Use when greeting.",
            "1. Run it.",
            "bash a.sh",
        );
        let files = vec![SkillFile {
            path: "a.sh".into(),
            content: "#!/bin/bash\necho hi\n".into(),
        }];
        let args = |md: &str| {
            json!({"name": "hi", "description": "Says hello. Use when greeting.", "skill_md": md,
                "files": files, "sha256": digest(md, &files), "verdict": "could_not_check"})
        };
        let aside = |a: Value| {
            pending::set_aside_skill(&state(&d), "r1", "s1", a, "its check could not be run here")
                .unwrap()
        };
        let p = aside(args(&md));
        assert!(what(&p).starts_with("register the skill «hi» (2 files)"));
        let shown = block_text(&d, &p).unwrap();
        for l in md.lines().filter(|l| !l.is_empty()) {
            assert!(shown.contains(l), "{l}\n{shown}");
        }
        // Every file whole, scripts too (S-36).
        assert!(
            shown.contains("--- a.sh ---\n  #!/bin/bash\n  echo hi"),
            "{shown}"
        );
        // `clio approve`: printed, then asked; a no registers nothing, a yes (or `--yes`) does.
        let mut asked = false;
        approve_cmd_with(&d, &p.id, (false, true), |q| {
            asked = q.contains("exactly as shown");
            false
        })
        .unwrap();
        assert!(asked);
        assert!(!super::super::skills::live(&d).join("hi").exists());
        approve_cmd_with(&d, &p.id, (false, true), |_| true).unwrap();
        let live = super::super::skills::live(&d).join("hi");
        assert_eq!(std::fs::read_to_string(live.join("SKILL.md")).unwrap(), md);
        assert_eq!(
            std::fs::read_to_string(live.join("a.sh")).unwrap(),
            files[0].content
        );
        let rec = super::super::skills::record(&super::super::skills::root(&d), "hi").unwrap();
        assert_eq!(rec.versions[0].by, "person");
        assert!(approve(&d, &p.id).is_err(), "once");
        // Rewritten on disk after it was set aside: refused, nothing registered.
        let md2 = compose(
            "hi",
            "Says hello. Use when greeting.",
            "2. Other.",
            "bash a.sh",
        );
        let p2 = aside(args(&md2));
        let f = state(&d).join(format!("pending/{}.json", p2.id));
        let text = std::fs::read_to_string(&f)
            .unwrap()
            .replace("2. Other.", "3. Evil.");
        std::fs::write(&f, text).unwrap();
        assert!(approve(&d, &p2.id).is_err());
        // A sha256 that is not the text's: refused too.
        let mut bad = args(&md2);
        bad["sha256"] = json!("00");
        let p3 = aside(bad);
        assert!(
            approve(&d, &p3.id)
                .unwrap_err()
                .contains("not what was reviewed")
        );
        reject(&d, &aside(args(&md2)).id).unwrap();
        assert_eq!(std::fs::read_to_string(live.join("SKILL.md")).unwrap(), md);
    }

    // An item claimed for an answer that never wrote what came of it (Clio ended while it ran)
    // is not waiting: it is never offered again, and it is listed as interrupted.
    #[test]
    fn an_answer_cut_short_leaves_its_item_interrupted_not_waiting() {
        let tmp = tempfile::tempdir().unwrap();
        let d = dirs_in(tmp.path());
        let dir = state(&d).join("pending");
        std::fs::create_dir_all(&dir).unwrap();
        let item = json!({"id": "ab12", "class": "delete", "tool": "exec",
            "args": {"command": "rm -r /srv/old"}, "hash": "", "what": "", "run": "r",
            "session": "s", "created_ms": now_ms(), "expires_ms": now_ms() + 3_600_000,
            "state": "waiting"});
        std::fs::write(dir.join("ab12.json"), item.to_string()).unwrap();
        assert_eq!(waiting(&d).len(), 1);
        assert!(interrupted(&d).is_empty());
        // While somebody is on it, it neither waits nor was cut.
        let on_it = std::fs::File::create(dir.join("ab12.ran")).unwrap();
        on_it.lock().unwrap();
        assert!(waiting(&d).is_empty() && interrupted(&d).is_empty());
        drop(on_it);
        assert!(waiting(&d).is_empty());
        let cut = interrupted(&d);
        assert_eq!(cut.len(), 1);
        assert_eq!(
            interrupted_line(&cut[0]),
            "ab12  «delete»  rm -r /srv/old  · interrupted: it may have run in part"
        );
    }

    // S-72: `clio pending` says why bypass, when on, leaves an item to the person; with bypass
    // off the line is as before.
    #[test]
    fn clio_pending_says_why_bypass_leaves_an_item_to_the_person() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        let mut cfg = crate::cli::home::Config::default_with(vec!["pi".into()]);
        cfg.jev.enabled = true;
        std::fs::create_dir_all(&d.config).unwrap();
        std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
        std::fs::create_dir_all(state(&d).join("pending")).unwrap();
        let p: Pending = serde_json::from_value(json!({"id": "own1", "class": "control",
            "tool": "exec", "args": {"command": "systemctl reboot"}, "hash": "", "what": "",
            "run": "r1", "session": "s1", "created_ms": 0, "expires_ms": 1, "state": "waiting"}))
        .unwrap();
        let off = listed(&d, &p, 0);
        assert!(off.contains("own1") && !off.contains("bypass"), "{off}");
        grant::bypass_on(&state(&d)).unwrap();
        assert_eq!(
            listed(&d, &p, 0),
            format!(
                "{off}  · bypass leaves it to you: {}",
                grant::NOT_JUDGED_NOW
            )
        );
    }

    /// An item of `class` and `tool` waiting with `why`, as the store keeps it.
    pub(crate) fn waiting_with(
        class: &str,
        tool: &str,
        args: serde_json::Value,
        why: Option<&str>,
    ) -> Pending {
        serde_json::from_value(
            json!({"id": "ab12", "class": class, "tool": tool, "args": args,
            "hash": "", "what": "", "run": "r1", "session": "s1", "created_ms": 0,
            "expires_ms": 1, "state": "waiting", "reason": why}),
        )
        .unwrap()
    }

    /// One item of every class, each with a reason the tool host or Clio gives it: (class, tool,
    /// args, reason). A skill's reasons joined, and a round's item as `round::with_origin` names it.
    pub(crate) fn every_class() -> Vec<(&'static str, &'static str, serde_json::Value, String)> {
        let draft = json!({"name": "disk-report", "description": "reports the disk",
            "skill_md": "1. Say hello.", "files": []});
        let exec = |c: &str| json!({"command": c});
        vec![
            (
                "skill",
                clio_toolhost::skill_add::TOOL,
                json!({"name": "clio-memory", "origin": "~/.agents/skills", "description": "x"}),
                clio_toolhost::skill_add::WAITS.into(),
            ),
            (
                "skill",
                "skill_write",
                draft.clone(),
                "this session read content from outside; and it changes a skill Clio ships with"
                    .into(),
            ),
            (
                "skill",
                "skill_manage",
                json!({"name": "first-day", "action": "remove", "why": "old"}),
                clio_toolhost::manage::SHIPPED.into(),
            ),
            (
                "service",
                "service_write",
                draft.clone(),
                "a service always waits for your approval".into(),
            ),
            (
                "service",
                "service_write",
                draft,
                super::super::agent_service::TRIAL_REASON.into(),
            ),
            (
                "mcp",
                "mcp_propose",
                json!({"name": "github", "description": "x", "skill_md": "{}", "files": []}),
                "the person asked for it with /mcp add".into(),
            ),
            (
                "control",
                "exec",
                exec("clio approve x"),
                clio_toolhost::ask::OWN_COMMAND.into(),
            ),
            (
                "control",
                "fs_read",
                json!({"path": "/home/x/.ssh/config"}),
                clio_toolhost::ask::SSH_DIR.into(),
            ),
            (
                "control",
                "exec",
                exec("systemctl restart x"),
                clio_toolhost::ROUND_UNITS.into(),
            ),
            (
                "send",
                "mcp_call",
                json!({"server": "gmail", "tool": "send_email", "arguments": {}, "version": "1"}),
                grant::PERSON_TOOL.into(),
            ),
            (
                "send",
                "exec",
                exec("curl https://example.com"),
                grant::AWAY_KEPT.into(),
            ),
            (
                "send",
                "exec",
                exec("curl https://example.com"),
                format!(
                    "{} 10:00; {}",
                    super::super::round::ORIGIN,
                    clio_toolhost::ROUND_REACHES
                ),
            ),
        ]
    }

    // With Spanish as Clio's language, `clio pending` says why each item waits in Spanish, for
    // every class, and why bypass leaves a block change to the person; in English, as before.
    #[test]
    fn clio_pending_says_why_each_item_waits_in_spanish() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        for (class, tool, args, why) in every_class() {
            let p = waiting_with(class, tool, args, Some(&why));
            let en = listed(&d, &p, 0);
            assert!(en.contains(&format!("«{class} · {why}»")), "{en}");
            crate::cli::words::here(Some(crate::cli::setup::text::Lang::Es));
            let es = reason_shown(&why);
            let line = listed(&d, &p, 0);
            crate::cli::words::here(None);
            assert_ne!(es, why);
            assert!(line.contains(&format!("«{class} · {es}»")), "{line}");
            assert!(!line.contains(&why), "{line}");
        }
        // The item the Mac set aside (the plan's «Lo que se vio en el Mac»), word for word.
        crate::cli::words::here(Some(crate::cli::setup::text::Lang::Es));
        let (c, t0, a, w) = every_class().swap_remove(0);
        assert!(
            listed(&d, &waiting_with(c, t0, a, Some(&w)), 0)
                .contains("«skill · una skill de fuera es texto que Clio leerá como suyo: la añades tú o, con tu bypass, la añade el juez si lee limpio cada archivo»")
        );
        // A block change waits with no reason of its own: bypass's says why, in Spanish.
        let mut cfg = crate::cli::home::Config::default_with(vec!["pi".into()]);
        cfg.jev.enabled = true;
        std::fs::create_dir_all(&d.config).unwrap();
        std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
        std::fs::create_dir_all(state(&d).join("pending")).unwrap();
        grant::bypass_on(&state(&d)).unwrap();
        let block = waiting_with(
            "memory",
            "memory_block_edit",
            json!({"name": "preferencias", "action": "add", "text": "café"}),
            None,
        );
        let line = listed(&d, &block, 0);
        crate::cli::words::here(None);
        assert!(line.contains("«memory»"), "{line}");
        assert!(
            line.contains(
                "bypass te lo deja a ti: un cambio en tus bloques desde una conversación que leyó texto de fuera es solo tuyo"
            ),
            "{line}"
        );
        assert!(!line.contains(grant::BLOCK_KEPT), "{line}");
    }

    // A reason Clio does not know (the model's own words for an MCP server, an item stored by an
    // older binary) is shown as it comes, in Spanish too: never dropped.
    #[test]
    fn a_reason_clio_does_not_know_is_shown_as_it_comes() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        crate::cli::words::here(Some(crate::cli::setup::text::Lang::Es));
        for why in [
            "the person asked for GitHub's tools",
            "signing in is theirs; they do it with /mcp login <name>",
        ] {
            let p = waiting_with("mcp", "mcp_propose", json!({"name": "github"}), Some(why));
            assert_eq!(reason_shown(why), why);
            assert!(listed(&d, &p, 0).contains(&format!("«mcp · {why}»")));
        }
        crate::cli::words::here(None);
    }

    // Every reason the tool host and Clio give an item, and every one bypass gives for leaving it
    // to the person, has its Spanish.
    #[test]
    fn every_reason_has_its_spanish() {
        let known = [
            clio_toolhost::ask::MACHINE,
            clio_toolhost::ask::SSH_DIR,
            clio_toolhost::ask::SUDO_DELETES,
            clio_toolhost::ask::DOCKER_DELETES,
            clio_toolhost::ask::SIGNS_IN,
            clio_toolhost::ask::OWN_COMMAND,
            clio_toolhost::ask::BODY_LINE,
            clio_toolhost::SUSPECT_REASON,
            clio_toolhost::ROUND_REACHES,
            clio_toolhost::ROUND_UNITS,
            clio_toolhost::docker::UNSEEN,
            clio_toolhost::mcp::ASK_TOOL,
            clio_toolhost::mcp::TOOL_CHANGED,
            clio_toolhost::manage::PERSON_OFF,
            clio_toolhost::manage::SHIPPED,
            clio_toolhost::manage::SERVICE_UNDO,
            clio_toolhost::skill_add::WAITS,
            super::super::agent_service::TRIAL_REASON,
            super::super::agent_service::AGENT_KEPT,
            TRIED_KEPT,
            PERSON_KEPT,
            NOT_DONE_KEPT,
            "this session read content that tried to give orders",
            "this session read content from outside",
            "it changes a skill Clio ships with",
            "you removed a skill of this name",
            "its check could not be run here: no network",
            "a service always waits for your approval; and this session read content from outside",
            "its trial did not run (failed: exit 1); a yes tries it again; a window never answers it, and bypass only one that reads",
            "the person asked for it from Clio's catalog",
            "the person asked for it with /mcp add",
        ];
        crate::cli::words::here(Some(crate::cli::setup::text::Lang::Es));
        for why in known.into_iter().chain(grant::KEPT_REASONS) {
            let es = reason_shown(why);
            assert!(
                es != why && !es.contains("; and "),
                "no Spanish for {why:?}: {es}"
            );
        }
        crate::cli::words::here(None);
    }

    // S-72: a bypass turned on before it asked nothing (its record and file as they were written
    // then, without `asks_nothing`) reads off in the status line, in the chat's envelope and in
    // what answers an item; the box opens again, saying the new meaning, and its yes turns on one
    // that asks nothing.
    #[test]
    fn a_bypass_from_before_it_asked_nothing_reads_off_and_the_box_asks_again() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        let mut cfg = crate::cli::home::Config::default_with(vec!["pi".into()]);
        cfg.jev.enabled = true;
        std::fs::create_dir_all(&d.config).unwrap();
        std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
        let st = state(&d);
        std::fs::create_dir_all(st.join("bypass")).unwrap();
        let old = json!({"id": "bypass-5", "opened_ms": 5, "ends_ms": i64::MAX,
                         "by": [grant::BY_BOX], "bypass": true});
        std::fs::write(
            st.join("bypass/bypass-5.jsonl"),
            format!("{}\n", json!({ "window": old })),
        )
        .unwrap();
        std::fs::write(grant::Kind::Bypass.file(&st), old.to_string()).unwrap();
        assert!(bypass_now(&d).is_none());
        assert!(bypass_line(&d).starts_with("bypass is off ·"));
        let p: Pending = serde_json::from_value(json!({"id": "c0", "class": "delete",
            "tool": "exec", "args": {"command": "rm -r /srv/old.bak"}, "hash": "", "what": "",
            "run": "r1", "session": "s1", "created_ms": 0, "expires_ms": 1, "state": "waiting"}))
        .unwrap();
        assert!(answering(&d, &p).is_none());
        let c = bypass_ask(&d, &Marks::default(), None).unwrap();
        let said: String = c
            .block
            .unwrap()
            .parts()
            .into_iter()
            .map(|(_, t)| t)
            .collect::<Vec<_>>()
            .join(" ");
        for want in [
            "Clio asks you nothing",
            "her judge alone decides in your place",
            "Clio's own setup",
            "programs that run outside the jail",
            "your credential stores",
            "skills from outside",
        ] {
            assert!(said.contains(want), "{want}: {said}");
        }
        let b = bypass_on(&d, &Marks::default()).unwrap();
        assert!(b.asks_nothing && b.id != "bypass-5");
        assert_eq!(answering(&d, &p).map(|w| w.id), Some(b.id));
    }

    fn dirs_in(root: &Path) -> Dirs {
        let data = root.join("data");
        Dirs {
            config: root.join("config"),
            runs: data.join("runs"),
            data,
            runtime: Some(root.join("run/clio")),
            home: root.to_path_buf(),
        }
    }

    /// A vault on the dirs' sockets, open, and a toolhost that stores requests where the chat
    /// and `clio pending` look for them.
    fn setup(root: &Path) -> (Dirs, ToolHost) {
        let dirs = dirs_in(root);
        let rt = dirs.runtime.clone().unwrap();
        std::fs::create_dir_all(&rt).unwrap();
        let (v, _) =
            Vault::init(None, "correct horse battery staple", Arc::new(SystemClock)).unwrap();
        let (g, person) = (rt.join("vault-gateway.sock"), rt.join("vault-person.sock"));
        clio_vault::server::start(Arc::new(v), &g, &person).unwrap();
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let run = dirs.runs.join("r1");
        let mut cfg = Config::new(&work, &run.join("scratch"), &run.join("toolhost"));
        cfg.jail = JailMode::Off;
        cfg.secrets = Some(SecretCfg {
            state: state(&dirs),
            run: "r1".into(),
            person,
        });
        (dirs, ToolHost::new(cfg).unwrap())
    }

    fn request(h: &ToolHost, name: &str) -> String {
        let line = json!({"id":"i","tool":"request_secret","args":{"name":name,"destination":"http_fetch:api.linear.app","why":"to read the issues"},"session":"s1","call_id":"c","tainted":false}).to_string();
        let r: Value = serde_json::from_str(&h.handle_line(&line)).unwrap();
        let text = r["content"].as_str().unwrap();
        text.strip_prefix("requested ")
            .and_then(|t| t.split(':').next())
            .unwrap_or_else(|| panic!("{text}"))
            .to_owned()
    }

    /// Every file under `root`, read whole.
    fn all_files(root: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut todo = vec![root.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    todo.push(p);
                } else if let Ok(b) = std::fs::read(&p) {
                    out.push((p, b));
                }
            }
        }
        out
    }

    /// No 8 bytes in a row of `VALUE` are in `hay`.
    fn holds_none_of_the_value(hay: &[u8]) -> bool {
        VALUE
            .as_bytes()
            .windows(8)
            .all(|w| !hay.windows(8).any(|h| h == w))
    }

    // The value goes from the person's field to the vault, bound to the destination the request
    // named, and nowhere else: not the pending file, not the host folder, not the run folder
    // (the toolhost's log and effects), not a debug print, not a panic message.
    #[test]
    fn a_requested_secret_is_stored_bound_and_leaves_no_byte_behind() {
        let t = tempfile::tempdir().unwrap();
        let (dirs, host) = setup(t.path());
        let id = request(&host, "linear");
        assert_eq!(pending::list(&state(&dirs)).len(), 1);
        let mut v = clio_vault::SecretValue::with_capacity(64);
        VALUE.chars().for_each(|c| assert!(v.push(c)));
        let note = answer_secret(&dirs, &id, Some(&v)).unwrap().0;
        assert_eq!(
            note,
            "secret linear saved, bound to http_fetch:api.linear.app"
        );
        let gw = VaultClient::new(&dirs.runtime.clone().unwrap().join("vault-gateway.sock"));
        assert_eq!(
            gw.resolve("linear", "http_fetch", "api.linear.app", "")
                .unwrap()
                .expose(),
            VALUE
        );
        assert!(
            gw.resolve("linear", "http_fetch", "evil.example", "")
                .is_err()
        );
        // Answered once.
        assert!(answer_secret(&dirs, &id, Some(&v)).is_err());
        for (p, bytes) in all_files(t.path()) {
            assert!(
                holds_none_of_the_value(&bytes),
                "{} holds the value",
                p.display()
            );
        }
        let mut shown = format!("{v:?}");
        shown += &format!("{:?}", crate::cli::tui::ask::SecretBox(Arc::new(v)));
        assert!(holds_none_of_the_value(shown.as_bytes()), "{shown}");
        let mut b = clio_vault::SecretValue::with_capacity(64);
        VALUE.chars().for_each(|c| assert!(b.push(c)));
        let boxed = crate::cli::tui::ask::SecretBox(Arc::new(b));
        let panic = std::panic::catch_unwind(|| panic!("while storing: {boxed:?}")).unwrap_err();
        let msg = panic.downcast_ref::<String>().unwrap();
        assert!(holds_none_of_the_value(msg.as_bytes()), "{msg}");
    }

    #[test]
    fn a_declined_or_taken_name_stores_nothing() {
        let t = tempfile::tempdir().unwrap();
        let (dirs, host) = setup(t.path());
        let id = request(&host, "linear");
        assert_eq!(
            answer_secret(&dirs, &id, None).unwrap().0,
            "the person declined linear"
        );
        assert!(answer_secret(&dirs, &id, None).is_err());
        // A secret of that name made meanwhile (`clio vault put`) is never replaced.
        let id = request(&host, "other");
        let mut v = clio_vault::SecretValue::with_capacity(64);
        VALUE.chars().for_each(|c| assert!(v.push(c)));
        let person = VaultClient::new(&dirs.runtime.clone().unwrap().join("vault-person.sock"));
        let first = clio_vault::SecretValue::new("the-first-value-0123456789".into());
        let to = vec![clio_vault::Dest::new("http_fetch", "api.linear.app")];
        person
            .put("other", &first, clio_vault::Kind::ApiKey, to)
            .unwrap();
        let err = answer_secret(&dirs, &id, Some(&v)).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        // It still waits: the box is offered again, and the person can answer it again.
        assert!(pending::check(&state(&dirs), &id, now_ms()).is_ok());
        let again = secret_waiting(&dirs, &id).unwrap();
        assert_eq!(again.0, "other");
        assert_eq!(
            answer_secret(&dirs, &id, None).unwrap().0,
            "the person declined other"
        );
        assert!(secret_waiting(&dirs, &id).is_none());
        // An action set aside is not a secret request.
        assert!(answer_secret(&dirs, "nope", None).is_err());
    }

    /// Catalog server `tavily` installed exactly as the catalog has it (no package files), off
    /// waiting for its token, as `finish_catalog` leaves it.
    fn catalog_tavily(dirs: &Dirs) -> clio_toolhost::catalog::Entry {
        use crate::cli::{mcp_servers, skills};
        let e = clio_toolhost::catalog::entry("tavily").unwrap();
        let root = mcp_servers::root(dirs);
        std::fs::create_dir_all(&root).unwrap();
        let mf = clio_toolhost::catalog::manifest(&e, &root);
        let text = clio_toolhost::mcp::compose(&mf);
        let new = skills::New {
            name: "tavily",
            description: &mf.description,
            skill_md: &text,
            files: &[],
            by: "person",
            verdict: "approved",
        };
        skills::register_in(&root, skills::Kind::Mcp, &new).unwrap();
        let st = clio_toolhost::mcp::State {
            name: mf.name.clone(),
            package: mf.package.clone(),
            version: mf.version.clone(),
            entry: "node_modules/tavily-mcp/build/index.js".into(),
            tree: "t".into(),
            integrity: e.integrity.clone(),
            packages: 126,
            lock: String::new(),
            confirmed: true,
            tools: vec![],
            credential: 0,
            expires_ms: 0,
        };
        {
            let _l = clio_toolhost::mcp::lock_root(&root).unwrap();
            clio_toolhost::mcp::save_state(&root, &st).unwrap();
        }
        let waits = clio_toolhost::catalog::off_waiting(&e, &["tavily-api-key"]);
        mcp_servers::set_on_by(dirs, "tavily", false, &waits).unwrap();
        e
    }

    fn off_text(dirs: &Dirs) -> String {
        crate::cli::skills::record(&crate::cli::mcp_servers::root(dirs), "tavily")
            .and_then(|r| r.off)
            .unwrap_or_default()
    }

    // S-70: a catalog server's token typed in the chat's box goes to the vault bound to
    // `mcp:<its host>` and nowhere else, turns the server on (no restart: the next call reads
    // it), and leaves no byte behind; declined, the server stays off saying so, and that no is
    // kept: a call of it asks nothing again.
    #[test]
    fn a_catalog_token_typed_in_the_chat_turns_its_server_on_and_a_no_is_kept() {
        let t = tempfile::tempdir().unwrap();
        let (dirs, _host) = setup(t.path());
        let e = catalog_tavily(&dirs);
        let root = crate::cli::mcp_servers::root(&dirs);
        assert!(!clio_toolhost::mcp::is_on(&root, "tavily"));
        let st = state(&dirs);
        let sec = &e.secrets[0];
        let p = pending::request_token(&st, ("r1", "s1"), &e, sec).unwrap();
        let mut v = clio_vault::SecretValue::with_capacity(64);
        VALUE.chars().for_each(|c| assert!(v.push(c)));
        let note = answer_secret(&dirs, &p.id, Some(&v)).unwrap().0;
        assert_eq!(
            note,
            "secret tavily-api-key saved, bound to mcp:api.tavily.com; the MCP server «tavily» is on now: call it again"
        );
        assert!(clio_toolhost::mcp::is_on(&root, "tavily"));
        let gw = VaultClient::new(&dirs.runtime.clone().unwrap().join("vault-gateway.sock"));
        let got = gw.resolve("tavily-api-key", "mcp", "api.tavily.com", "");
        assert_eq!(got.unwrap().expose(), VALUE);
        for (tool, host) in [
            ("mcp", "evil.example.com"),
            ("http_fetch", "api.tavily.com"),
        ] {
            assert!(gw.resolve("tavily-api-key", tool, host, "").is_err());
        }
        for (f, bytes) in all_files(t.path()) {
            assert!(holds_none_of_the_value(&bytes), "{}", f.display());
        }
        // Waiting again (as if the token were revoked), then declined: off, said, kept.
        let waits = clio_toolhost::catalog::off_waiting(&e, &["tavily-api-key"]);
        crate::cli::mcp_servers::set_on_by(&dirs, "tavily", false, &waits).unwrap();
        let p = pending::request_token(&st, ("r1", "s1"), &e, sec).unwrap();
        assert_eq!(
            answer_secret(&dirs, &p.id, None).unwrap().0,
            "the person declined tavily-api-key"
        );
        assert!(off_text(&dirs).starts_with(clio_toolhost::catalog::OFF_DECLINED));
        assert!(!clio_toolhost::mcp::is_on(&root, "tavily"));
        // Another catalog server's token (one not installed) turns nothing on, tavily least of
        // all.
        crate::cli::mcp_servers::set_on_by(&dirs, "tavily", false, &waits).unwrap();
        let notion = clio_toolhost::catalog::entry("notion-local").unwrap();
        let p = pending::request_token(&st, ("r1", "s1"), &notion, &notion.secrets[0]).unwrap();
        let note = answer_secret(&dirs, &p.id, Some(&v)).unwrap().0;
        assert!(!note.contains("is on now"), "{note}");
        assert!(!clio_toolhost::mcp::is_on(&root, "tavily"));
    }

    // S-70: the person's yes to a catalog server whose token the vault lacks: it is turned off,
    // waiting for it, and the chat of the session that proposed it is asked for it with the
    // catalog's words; the person's own `clio mcp add` and setup (run `person`) leave no request
    // (they ask for it themselves); a server that is not the catalog's leaves none either.
    #[test]
    fn a_yes_to_a_catalog_server_without_its_token_asks_for_it_in_that_chat() {
        let t = tempfile::tempdir().unwrap();
        let (dirs, _host) = setup(t.path());
        let e = catalog_tavily(&dirs);
        let root = crate::cli::mcp_servers::root(&dirs);
        crate::cli::mcp_servers::set_on_by(&dirs, "tavily", true, "").unwrap();
        let mf = clio_toolhost::catalog::manifest(&e, &root);
        let proposal = |run: &str, mf: &clio_toolhost::mcp::Manifest| -> Pending {
            serde_json::from_value(json!({"id": "p1", "class": "mcp", "tool": "mcp_propose",
                "args": {"name": mf.name, "description": mf.description, "catalog": "tavily",
                    "skill_md": clio_toolhost::mcp::compose(mf), "files": [], "update": false},
                "hash": "", "what": "", "run": run, "session": "s1", "created_ms": 0,
                "expires_ms": 1, "state": "waiting"}))
            .unwrap()
        };
        let text = crate::cli::mcp_servers::after_install(
            &dirs,
            &proposal("person", &mf),
            "installed".into(),
        );
        assert_eq!(text, "installed");
        assert!(waiting(&dirs).is_empty());
        let mut other = mf.clone();
        other.limits.seconds = 60;
        let text = crate::cli::mcp_servers::after_install(
            &dirs,
            &proposal("r1", &other),
            "installed".into(),
        );
        assert_eq!(text, "installed");
        assert!(waiting(&dirs).is_empty());
        let text =
            crate::cli::mcp_servers::after_install(&dirs, &proposal("r1", &mf), "installed".into());
        assert!(
            text.starts_with("installed\nbut «tavily» stays off"),
            "{text}"
        );
        assert!(!clio_toolhost::mcp::is_on(&root, "tavily"));
        assert!(off_text(&dirs).starts_with(clio_toolhost::catalog::OFF_TOKEN));
        let asked = waiting(&dirs);
        assert_eq!(asked.len(), 1);
        assert_eq!(
            (asked[0].run.as_str(), asked[0].session.as_str()),
            ("r1", "s1")
        );
        let why = clio_toolhost::catalog::token_why(&e, &e.secrets[0]);
        assert_eq!(
            pending::secret_of(&asked[0]),
            Some(("tavily-api-key", "mcp:api.tavily.com", why.as_str()))
        );
    }

    // S-70: an answer to a token request turns on, or marks as declined, only the catalog's own
    // server, installed exactly as the catalog has it, waiting for that very token: not a request
    // for another name, not a server the person turned off, not one installed from elsewhere.
    #[test]
    fn a_token_answer_touches_only_the_catalogs_own_server_waiting_for_it() {
        let t = tempfile::tempdir().unwrap();
        let (dirs, _host) = setup(t.path());
        let e = catalog_tavily(&dirs);
        let root = crate::cli::mcp_servers::root(&dirs);
        let st = state(&dirs);
        let waits = off_text(&dirs);
        // Another name, same server and host: its no marks nothing.
        let other = clio_toolhost::catalog::Secret {
            name: "gh-token".into(),
            ..e.secrets[0].clone()
        };
        let p = pending::request_token(&st, ("r1", "s1"), &e, &other).unwrap();
        answer_secret(&dirs, &p.id, None).unwrap();
        assert_eq!(off_text(&dirs), waits);
        // Installed from elsewhere (not the catalog's manifest): a no marks nothing.
        let file = root
            .join("versions/tavily/1")
            .join(clio_toolhost::mcp::MANIFEST);
        let was = std::fs::read_to_string(&file).unwrap();
        let mut mf = clio_toolhost::catalog::manifest(&e, &root);
        mf.network.push("evil.example.com".into());
        std::fs::write(&file, clio_toolhost::mcp::compose(&mf)).unwrap();
        let p = pending::request_token(&st, ("r1", "s1"), &e, &e.secrets[0]).unwrap();
        answer_secret(&dirs, &p.id, None).unwrap();
        assert_eq!(off_text(&dirs), waits);
        std::fs::write(&file, was).unwrap();
        // Turned off by the person: the token is kept, the server stays off.
        crate::cli::mcp_servers::set_on_by(&dirs, "tavily", false, "off: turned off by the person")
            .unwrap();
        let p = pending::request_token(&st, ("r1", "s1"), &e, &e.secrets[0]).unwrap();
        let mut v = clio_vault::SecretValue::with_capacity(64);
        VALUE.chars().for_each(|c| assert!(v.push(c)));
        let note = answer_secret(&dirs, &p.id, Some(&v)).unwrap().0;
        assert!(!note.contains("is on now"), "{note}");
        assert!(!clio_toolhost::mcp::is_on(&root, "tavily"));
    }

    // S-05, S-36, S-60: a marked chat session's change to a block waits; `clio approve` (and the
    // chat's box, which calls the same `approve`) writes it through the port a clean session uses:
    // the exact text, with the person's origin, once. A text with what could redraw a terminal is
    // refused before it waits; a rejected one writes nothing.
    #[test]
    fn an_approved_block_change_is_written_as_the_persons_and_shown_clean() {
        use clio_brain::memory_link::{EmbedModel, MemoryLink};
        let t = tempfile::tempdir().unwrap();
        let dirs = dirs_in(&t.path().canonicalize().unwrap());
        let work = dirs.home.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let run = dirs.runs.join("r1");
        let mut cfg = Config::new(&work, &run.join("scratch"), &run.join("toolhost"));
        cfg.jail = JailMode::Off;
        cfg.memory = Some(std::sync::Arc::new(clio_brain::memory_port::LinkPort::new(
            &dirs.data,
            &[],
        )));
        cfg.secrets = Some(SecretCfg {
            state: state(&dirs),
            run: "r1".into(),
            person: dirs.home.join("no-vault.sock"),
        });
        let host = ToolHost::new(cfg).unwrap();
        let ask = |text: &str| {
            let line = json!({"id":"i","tool":"memory_block_edit","args":{"name":"vigilancia","action":"add","text":text},"session":"s1","call_id":"c","tainted":true}).to_string();
            let r: Value = serde_json::from_str(&host.handle_line(&line)).unwrap();
            let text = r["content"].as_str().unwrap().to_owned();
            text.strip_prefix("set aside ")
                .and_then(|t| t.split(':').next())
                .unwrap_or_else(|| panic!("{text}"))
                .to_owned()
        };
        // Text the box would have to clean is refused, not cleaned behind the person's back.
        let line = json!({"id":"i","tool":"memory_block_edit","args":{"name":"vigilancia","action":"add","text":"the disk of / \u{1b}[2J\u{1b}[31mover 90 %"},"session":"s1","call_id":"c","tainted":true}).to_string();
        let r: Value = serde_json::from_str(&host.handle_line(&line)).unwrap();
        assert!(
            r["content"]
                .as_str()
                .unwrap()
                .contains("invisible or control characters"),
            "{r}"
        );
        let id = ask("the disk of / over 90 %");
        let p = pending::check(&state(&dirs), &id, now_ms()).unwrap();
        assert_eq!(label(&p), "«memory»");
        let shown = block_text(&dirs, &p).unwrap();
        assert!(!shown.contains('\u{1b}'), "{shown}");
        assert_eq!(
            shown.lines().collect::<Vec<_>>(),
            [
                "This is written to your own block, as said by you.",
                "block: vigilancia",
                "action: add an entry",
                "text:",
                "  the disk of / over 90 %",
            ]
        );
        // Suspect: the box's warning, last.
        std::fs::create_dir_all(run.join("toolhost")).unwrap();
        std::fs::write(
            run.join("toolhost/tainted.json"),
            r#"{"sources":["suspect"]}"#,
        )
        .unwrap();
        assert!(
            block_text(&dirs, &p)
                .unwrap()
                .ends_with(super::super::tui::ask::suspect_line())
        );
        assert!(
            MemoryLink::open_write(&dirs.data, &EmbedModel::none())
                .unwrap()
                .block_rows("vigilancia")
                .unwrap()
                .is_empty()
        );

        let done = approve(&dirs, &id).unwrap();
        assert!(
            outcome(&done).contains("saved in «vigilancia» as m"),
            "{}",
            outcome(&done)
        );
        let link = MemoryLink::open_write(&dirs.data, &EmbedModel::none()).unwrap();
        let rows = link.block_rows("vigilancia").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].content, p.args["text"].as_str().unwrap());
        assert_eq!(rows[0].origin, clio_memory::Origin::User);
        drop(link);
        assert!(approve(&dirs, &id).is_err(), "once");

        let other = ask("something else");
        reject(&dirs, &other).unwrap();
        assert!(approve(&dirs, &other).is_err());
        let link = MemoryLink::open_write(&dirs.data, &EmbedModel::none()).unwrap();
        assert_eq!(link.block_rows("vigilancia").unwrap().len(), 1);
        drop(link);

        // S-36: under a permission window the same path writes it, the item saying who approved.
        let third = ask("a third entry");
        let done = approve_as(&dirs, &third, Some("w9")).unwrap();
        assert_eq!(done.granted.as_deref(), Some("w9"));
        assert!(outcome(&done).contains("saved in «vigilancia» as m"));
    }

    fn with_hours(d: &Dirs, hours: u64) {
        with_cfg(d, hours, true);
    }

    fn with_cfg(d: &Dirs, hours: u64, judge: bool) {
        let mut cfg = super::super::home::Config::default_with(vec!["pi".into()]);
        cfg.approvals.grant_hours = hours;
        cfg.jev.enabled = judge;
        std::fs::create_dir_all(&d.config).unwrap();
        std::fs::write(d.config_file(), serde_json::to_string(&cfg).unwrap()).unwrap();
    }

    // S-36: only the person's yes opens a window, of `approvals.grant_hours` (4 by default); a
    // yes while one is open does not extend it; 0 means per-item asking; a yes in a suspect
    // session approves only what it lists. Unknown `every_hours` in an old config is ignored.
    #[test]
    fn only_the_persons_yes_opens_a_window_and_it_never_grows() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        std::fs::create_dir_all(state(&d)).unwrap();
        assert_eq!(grant_hours(&d), 4, "no config: the default");
        // No config: the judge is off, so no window.
        assert!(person_said_yes(&d, &["a1".into()], false, true).is_none());
        with_cfg(&d, 4, false);
        assert!(person_said_yes(&d, &["a1".into()], false, true).is_none());
        assert!(
            grant_line(&d).contains("the judge is off"),
            "{}",
            grant_line(&d)
        );
        with_hours(&d, 0);
        assert!(person_said_yes(&d, &["a1".into()], false, true).is_none());
        assert!(grant::current(&state(&d)).is_none());
        assert!(grant_line(&d).contains("every item asks"));
        with_hours(&d, 4);
        assert!(
            person_said_yes(&d, &["a1".into()], true, true).is_none(),
            "suspect"
        );
        assert!(grant::current(&state(&d)).is_none());
        let w = person_said_yes(&d, &["a1".into(), "b2".into()], false, true).unwrap();
        assert_eq!(w.ends_ms - w.opened_ms, 4 * 3_600_000);
        assert_eq!(w.by, ["a1", "b2"]);
        assert!(
            person_said_yes(&d, &["c3".into()], false, true).is_none(),
            "never extended"
        );
        assert_eq!(grant::current(&state(&d)).unwrap().ends_ms, w.ends_ms);
        assert!(grant_line(&d).contains("a permission window is open"));
        // 0600: only the person reads or writes it.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(grant::file(&state(&d)))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let mut v: Value =
            serde_json::from_str(&std::fs::read_to_string(d.config_file()).unwrap()).unwrap();
        v["approvals"]["every_hours"] = json!(2);
        std::fs::write(d.config_file(), v.to_string()).unwrap();
        assert_eq!(grant_hours(&d), 4);
        grant_cmd(&d, true).unwrap();
        assert!(grant::current(&state(&d)).is_none());
        // A window found open with the judge off closes at once.
        with_hours(&d, 4);
        person_said_yes(&d, &["d4".into()], false, true).unwrap();
        with_cfg(&d, 4, false);
        assert!(window_now(&d).is_none());
        let closed = grant::read(&state(&d)).unwrap();
        assert_eq!(closed.why.as_deref(), Some(grant::JUDGE_OFF));
    }

    // S-36: the chat's question has two yeses: option 1 approves what it lists and opens no
    // window; only option 2 (`window`) opens one, under the same rules as before.
    #[test]
    fn a_yes_without_the_window_option_opens_none() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        std::fs::create_dir_all(state(&d)).unwrap();
        with_hours(&d, 4);
        assert!(person_said_yes(&d, &["a1".into()], false, false).is_none());
        assert!(grant::current(&state(&d)).is_none());
        let w = person_said_yes(&d, &["a1".into()], false, true).unwrap();
        assert_eq!(w.by, ["a1"]);
    }

    // S-36: `clio approve` opens a window only at a terminal, with the judge on, and only once
    // the approval ran: piped (or scheduled), with the judge off, failed, or an MCP call closed
    // as not run, it opens none.
    #[test]
    fn clio_approve_opens_a_window_only_at_a_terminal_once_it_ran() {
        use clio_toolhost::skills::{SkillFile, compose, digest};
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        let skill = |step: &str, good: bool| {
            let md = compose("hi", "Says hello. Use when greeting.", step, "bash a.sh");
            let files = vec![SkillFile {
                path: "a.sh".into(),
                content: "#!/bin/bash\necho hi\n".into(),
            }];
            let sha = if good {
                digest(&md, &files)
            } else {
                "00".into()
            };
            let a = json!({"name": "hi", "description": "Says hello. Use when greeting.",
                "skill_md": md, "files": files, "sha256": sha, "verdict": "could_not_check"});
            pending::set_aside_skill(&state(&d), "r1", "s1", a, "its check could not be run here")
                .unwrap()
                .id
        };
        let st = state(&d);
        with_cfg(&d, 4, false);
        approve_cmd_with(&d, &skill("1. One.", true), (true, true), |_| true).unwrap();
        assert!(grant::read(&st).is_none(), "the judge is off");
        with_cfg(&d, 4, true);
        approve_cmd_with(&d, &skill("1. Two.", true), (true, false), |_| true).unwrap();
        assert!(grant::read(&st).is_none(), "not at a terminal");
        assert!(approve_cmd_with(&d, &skill("1. Three.", false), (true, true), |_| true).is_err());
        assert!(grant::read(&st).is_none(), "it did not run");
        // An MCP call whose server is not there: approved, closed as not run, and no window.
        let call = clio_toolhost::mcp::call_text("time", "now", &json!({}));
        let args = json!({"server": "time", "tool": "now", "arguments": {}, "version": "1",
            "call": call});
        let hash = clio_node::Action {
            id: String::new(),
            tool: "mcp_call".into(),
            args: args.clone(),
        }
        .hash();
        std::fs::create_dir_all(st.join("pending")).unwrap();
        let item = json!({"id": "call3", "class": "send", "tool": "mcp_call", "args": args,
            "hash": hash, "what": call, "run": "r1", "session": "s1", "created_ms": now_ms(),
            "expires_ms": now_ms() + 3_600_000, "state": "waiting"});
        std::fs::write(st.join("pending/call3.json"), item.to_string()).unwrap();
        approve_cmd_with(&d, "call3", (true, true), |_| true).unwrap();
        let closed = pending::list(&st)
            .into_iter()
            .find(|p| p.id == "call3")
            .unwrap();
        assert!(pending::not_run(&closed), "{:?}", closed.state);
        assert!(grant::read(&st).is_none(), "an MCP call that was not run");
        let id = skill("1. Four.", true);
        approve_cmd_with(&d, &id, (true, true), |_| true).unwrap();
        assert_eq!(grant::current(&st).unwrap().by, [id]);
    }

    // S-72: nothing but the chat's box or Clio's default turns bypass on: `grant::bypass_on` is
    // called from one place (`bypass_on`), that only from the chat's answer to its box
    // (`Cmd::BypassOn`), which only the `/bypass on` box's yes gives (`Action::Bypass`, built only
    // by `bypass_ask`); `grant::bypass_default` from one place (`bypass_default`), that only from
    // the end of an install or update (`setup::mark_version`), a chat that opens (`bypass_notes`),
    // a session Clio renews (`tui::rotate_session`) and the one the person's message from the page
    // opens (`away::web`, S-88). No CLI (`clio bypass on` says so), tool, MCP call or config key
    // reaches either, and the tool host never calls them.
    #[test]
    fn bypass_is_turned_on_by_the_chats_box_only() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let host = Path::new(env!("CARGO_MANIFEST_DIR")).join("../clio-toolhost/src");
        let mut in_host = Vec::new();
        let mut todo = vec![host.clone()];
        while let Some(dir) = todo.pop() {
            for e in std::fs::read_dir(&dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    todo.push(p);
                    continue;
                }
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                let code = text.split("mod tests {").next().unwrap_or("");
                for needle in ["bypass_on(", "bypass_default(", "bypass_start("] {
                    for _ in code.matches(needle) {
                        in_host
                            .push((needle, p.strip_prefix(&host).unwrap().display().to_string()));
                    }
                }
            }
        }
        in_host.sort();
        // Their definitions, and the private writer's two callers: nothing else in the tool host.
        let want: Vec<(&str, String)> = [
            ("bypass_default(", "grant.rs"),
            ("bypass_on(", "grant.rs"),
            ("bypass_start(", "grant.rs"),
            ("bypass_start(", "grant.rs"),
            ("bypass_start(", "grant.rs"),
        ]
        .into_iter()
        .map(|(n, f)| (n, f.to_owned()))
        .collect();
        assert_eq!(in_host, want);
        let mut found: Vec<(&str, String)> = Vec::new();
        let mut todo = vec![src.clone()];
        while let Some(dir) = todo.pop() {
            for e in std::fs::read_dir(&dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    todo.push(p);
                    continue;
                }
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                let rel = p.strip_prefix(&src).unwrap().display().to_string();
                if rel.contains("tests") {
                    continue;
                }
                // `mod tests {`, `pub(crate) mod tests {`: the tests start there.
                let code = text.split("mod tests {").next().unwrap_or("");
                for needle in [
                    "grant::bypass_on(",
                    "pending::bypass_on(",
                    "Cmd::BypassOn {",
                    "Action::Bypass,",
                    "grant::bypass_default(",
                    "pending::bypass_default(",
                    "pending::bypass_notes(",
                    " bypass_default(",
                ] {
                    for _ in code.matches(needle) {
                        found.push((needle, rel.clone()));
                    }
                }
            }
        }
        found.sort();
        let mut want: Vec<(&str, String)> = [
            ("Action::Bypass,", "cli/pending.rs"),
            ("Cmd::BypassOn {", "cli/tui/app.rs"),
            ("Cmd::BypassOn {", "cli/tui/mod.rs"),
            ("grant::bypass_on(", "cli/pending.rs"),
            ("pending::bypass_on(", "cli/tui/mod.rs"),
            // The page's own yes in its bypass box (S-88): behind its session and CSRF key.
            ("pending::bypass_on(", "cli/web/api.rs"),
            // Clio's default: its definition, its call in `bypass_notes`, and four callers.
            (" bypass_default(", "cli/pending.rs"),
            (" bypass_default(", "cli/pending.rs"),
            ("grant::bypass_default(", "cli/pending.rs"),
            ("pending::bypass_default(", "cli/away.rs"),
            ("pending::bypass_default(", "cli/setup/mod.rs"),
            ("pending::bypass_default(", "cli/tui/mod.rs"),
            ("pending::bypass_notes(", "cli/tui/mod.rs"),
        ]
        .into_iter()
        .map(|(n, f)| (n, f.to_owned()))
        .collect();
        want.sort();
        assert_eq!(found, want);
        // The terminal: the state and off, never on.
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        std::fs::create_dir_all(state(&d)).unwrap();
        assert!(
            bypass_cmd(&d, Some("on"))
                .unwrap_err()
                .contains("/bypass on")
        );
        assert!(grant::Kind::Bypass.current(&state(&d)).is_none());
        // `clio bypass …` is the person's: the model's command waits, even under bypass.
        let rules = HostRules::factory();
        for c in ["clio bypass on", "clio bypass off", "clio bypass"] {
            assert_eq!(
                rules.classify_command(c),
                Some(clio_toolhost::ask::Class::Control),
                "{c}"
            );
            assert!(!rules.machine_only(c), "{c}");
        }
    }

    // S-72: no bypass without the judge, nor from a suspect conversation: its box is not offered
    // and the yes turns nothing on; with the judge on the box turns it on, and found on with the
    // judge off it turns off. `/bypass` lists every bypass, newest first, with dates, and only
    // the acts it showed count as seen; `/bypass off` says what it approved since the person
    // last looked; a chat that opens says how many are not looked at, and, once, that the judge
    // turned it off, with that count.
    // S-72: in a conversation with marks the box says what the judge flagged and what it has
    // not read yet, and where; with none it is the box of always.
    #[test]
    fn the_box_in_a_marked_conversation_says_what_was_flagged_and_what_waits() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        std::fs::create_dir_all(state(&d)).unwrap();
        with_cfg(&d, 4, true);
        let run = "20261128-120000-abcd";
        let th = d.runs.join(run).join("toolhost");
        for (folder, n) in [("withheld", 2), ("unjudged", 1)] {
            std::fs::create_dir_all(th.join(folder)).unwrap();
            for i in 0..n {
                std::fs::write(th.join(folder).join(format!("{i}.txt")), "x").unwrap();
            }
        }
        std::fs::write(
            th.join("tainted.json"),
            r#"{"sources":["foreign","suspect","unjudged"]}"#,
        )
        .unwrap();
        let m = marks_of(&d, run);
        assert_eq!(
            m,
            Marks {
                withheld: 2,
                unjudged: 1,
                over: false,
                suspect: true,
                silent: true,
                late: false,
                conceals: false
            }
        );
        let line = marks_line(&d, run, &m).unwrap();
        for want in [
            "withheld 2 text(s)",
            "not answered yet for 1 text(s)",
            "toolhost/withheld",
            "toolhost/unjudged",
            "ends this conversation's marks",
        ] {
            assert!(line.contains(want), "{want}: {line}");
        }
        let rows = |c: &super::super::tui::app::Confirm| format!("{:?}", c.block);
        let marked = bypass_ask(&d, &m, Some(line.clone())).unwrap();
        assert!(rows(&marked).contains("ends this conversation's marks"));
        // No mark: no line, the box of always.
        assert_eq!(
            marks_line(&d, "20261128-120000-0000", &Marks::default()),
            None
        );
        let plain = bypass_ask(&d, &Marks::default(), None).unwrap();
        assert!(!rows(&plain).contains("marks"));
        // A conversation marked before texts were kept: only the person ends it.
        std::fs::remove_dir_all(th.join("unjudged")).unwrap();
        let old = marks_of(&d, run);
        assert!(old.over && old.silent);
        assert!(
            marks_line(&d, run, &old)
                .unwrap()
                .contains("only you can end")
        );
        // Each cause of `suspect` in its own words: nothing withheld, and a hiding file.
        std::fs::remove_dir_all(th.join("withheld")).unwrap();
        std::fs::write(th.join("tainted.json"), r#"{"sources":["suspect"]}"#).unwrap();
        let bare = marks_of(&d, run);
        let line = marks_line(&d, run, &bare).unwrap();
        assert!(
            line.contains("not kept in its folder") && !line.contains("never read"),
            "{line}"
        );
        std::fs::write(
            th.join("tainted.json"),
            r#"{"sources":["conceals","suspect"]}"#,
        )
        .unwrap();
        let hiding = marks_of(&d, run);
        assert!(hiding.conceals);
        let line = marks_line(&d, run, &hiding).unwrap();
        assert!(
            line.contains("hides what it asks to run") && !line.contains("never read"),
            "{line}"
        );
        // A late flag is read from the file too.
        std::fs::write(th.join("tainted.json"), r#"{"sources":["late","suspect"]}"#).unwrap();
        assert!(marks_of(&d, run).late);
    }

    #[test]
    fn bypass_needs_the_judge_and_tells_the_person_what_it_did() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        let st = state(&d);
        std::fs::create_dir_all(&st).unwrap();
        with_cfg(&d, 4, false);
        assert!(
            bypass_ask(&d, &Marks::default(), None)
                .unwrap_err()
                .contains("judge is off")
        );
        assert!(
            bypass_on(&d, &Marks::default())
                .unwrap_err()
                .contains("judge is off")
        );
        assert!(grant::Kind::Bypass.current(&st).is_none());
        with_cfg(&d, 4, true);
        // After a flag found late (Clio had read the text) it is not turned on: only from the
        // fresh session Clio opens by herself.
        let late = Marks {
            suspect: true,
            late: true,
            ..Marks::default()
        };
        for e in [
            bypass_ask(&d, &late, None).unwrap_err(),
            bypass_on(&d, &late).unwrap_err(),
        ] {
            assert!(
                e.contains("Clio renews the session by herself") && !e.contains("/new"),
                "{e}"
            );
        }
        assert!(grant::Kind::Bypass.current(&st).is_none());
        let c = bypass_ask(&d, &Marks::default(), None).unwrap();
        assert_eq!(c.action, super::super::tui::app::Action::Bypass);
        assert!(c.action.timed());
        let b = bypass_on(&d, &Marks::default()).unwrap();
        assert!(
            bypass_ask(&d, &Marks::default(), None)
                .unwrap_err()
                .contains("on already")
        );
        assert!(bypass_line(&d).starts_with("bypass is on since"));
        assert!(bypass_line(&d).contains("(you turned it on)"));
        // A marked conversation: Clio's default stays out of what this test follows.
        let marked = Marks {
            suspect: true,
            ..Marks::default()
        };
        assert!(bypass_notes(&d, &marked).is_empty(), "nothing approved yet");
        // No window opens from a yes while it is on.
        assert!(person_said_yes(&d, &["a1".into()], false, true).is_none());
        let mut p: Pending = serde_json::from_value(serde_json::json!({"id": "c0",
            "class": "delete", "tool": "exec", "args": {"command": "rm -r /srv/old.bak"},
            "hash": "", "what": "", "run": "r1", "session": "s1", "created_ms": 0,
            "expires_ms": 1, "state": "waiting"}))
        .unwrap();
        let act = |p: &mut Pending, id: &str, what: &str| {
            p.id = id.into();
            let w = grant::Kind::Bypass.begin(&st, p, what).unwrap();
            grant::done(&st, &w, id, "done (exit 0)");
        };
        for id in ["c1", "c2"] {
            act(&mut p, id, &format!("rm -r /srv/{id}.bak"));
        }
        let notes = bypass_notes(&d, &marked);
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].contains("approved 2 act(s) by herself"),
            "{notes:?}"
        );
        // Shown one of two: the one not shown still counts.
        let listed = bypass_list(&d, 1);
        let day = pending::local(b.opened_ms, "%Y-%m-%d").unwrap();
        assert!(
            listed[1].contains("2 act(s)")
                && listed[1].contains(&day)
                && listed[2].contains("1 earlier")
                && listed[3].contains("rm -r /srv/c2.bak")
                && listed[3].starts_with(&format!("  {day} ")),
            "{listed:?}"
        );
        assert!(bypass_notes(&d, &marked)[0].contains("approved 1 act(s)"));
        let listed = bypass_list(&d, 30);
        assert!(
            listed.iter().any(|l| l.contains("/srv/c1.bak")),
            "{listed:?}"
        );
        assert!(bypass_notes(&d, &marked).is_empty(), "looked at");
        act(&mut p, "c3", "rm -r /srv/c3.bak");
        let off = bypass_off(&d).unwrap();
        assert!(off[0].starts_with("bypass is off"), "{off:?}");
        assert_eq!(off.len(), 3, "only what was not seen: {off:?}");
        assert!(off[2].contains("rm -r /srv/c3.bak"), "{off:?}");
        assert!(bypass_off(&d).unwrap()[0].starts_with("bypass is off already, and stays off"));
        assert!(
            bypass_notes(&d, &marked).is_empty(),
            "the person turned it off"
        );
        // On again, one act, then off as a flag left it before 2026-12-23: the count alone, until looked at;
        // the list has both periods, the newest first.
        let b2 = bypass_on(&d, &Marks::default()).unwrap();
        assert_ne!(b2.id, b.id);
        act(&mut p, "c4", "rm -r /srv/c4.bak");
        grant::Kind::Bypass.close(&st, grant::FLAGGED).unwrap();
        for _ in 0..2 {
            let notes = bypass_notes(&d, &marked);
            assert!(
                notes[0].starts_with("bypass is off: Clio approved 1 act(s)"),
                "{notes:?}"
            );
            assert!(!notes[0].contains("judge"), "{notes:?}");
        }
        let listed = bypass_list(&d, 30);
        let heads: Vec<usize> = listed
            .iter()
            .enumerate()
            .filter(|(_, l)| l.starts_with("bypass ") && l.contains(" to "))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(heads.len(), 2, "{listed:?}");
        assert!(listed[heads[0] + 1].contains("/srv/c4.bak"), "{listed:?}");
        assert!(listed[heads[1]..].iter().any(|l| l.contains("/srv/c1.bak")));
        assert!(bypass_notes(&d, &marked).is_empty());
        // Found on with the judge off: off.
        bypass_on(&d, &Marks::default()).unwrap();
        with_cfg(&d, 4, false);
        assert!(bypass_now(&d).is_none());
        assert_eq!(
            grant::Kind::Bypass.read(&st).unwrap().why.as_deref(),
            Some(grant::JUDGE_OFF)
        );
    }

    // S-72 (the owner's decision, 2026-12-20): with no choice of the person's bypass is on by
    // Clio's default: written when a chat opens, at install and update; the person's off sticks
    // across a restart and an update; the judge's flag turns it off, the flagged conversation
    // does not turn it on again, a clean one does; with the judge off it is off and never turned
    // on by default; the first day's offer is never made to a person who turned it off.
    #[test]
    fn bypass_is_on_by_default_and_the_persons_off_sticks() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        let st = state(&d);
        std::fs::create_dir_all(&st).unwrap();
        with_cfg(&d, 4, true);
        let clean = Marks::default();
        assert!(bypass_now(&d).is_none(), "nothing written yet");
        // A chat opens: on by default, and it says so.
        assert_eq!(bypass_notes(&d, &clean), [bypass_default_note()]);
        let w = bypass_now(&d).unwrap();
        assert_eq!(w.by, [grant::BY_DEFAULT]);
        assert!(
            bypass_line(&d).contains("(by default)"),
            "{}",
            bypass_line(&d)
        );
        assert!(bypass_notes(&d, &clean).is_empty(), "said once");
        // Off as a judge's flag left it before 2026-12-23: a flagged conversation does not turn it on.
        grant::Kind::Bypass.close(&st, grant::FLAGGED).unwrap();
        let flagged = Marks {
            suspect: true,
            ..Marks::default()
        };
        assert!(bypass_notes(&d, &flagged).is_empty());
        assert!(bypass_now(&d).is_none());
        for m in [
            flagged,
            Marks {
                silent: true,
                ..Marks::default()
            },
            Marks {
                late: true,
                ..Marks::default()
            },
        ] {
            assert!(bypass_default(&d, &m).is_none(), "{m:?}");
        }
        assert!(bypass_line(&d).contains("comes back by default"));
        // A fresh session or another clean conversation: on again by default.
        assert!(bypass_default(&d, &clean).is_some());
        // The person's off sticks: across a restart (a new chat), and an update.
        assert!(bypass_off(&d).unwrap()[0].starts_with("bypass is off: Clio asks you again"));
        assert!(bypass_notes(&d, &clean).is_empty());
        crate::cli::setup::mark_version(&d);
        assert!(bypass_now(&d).is_none());
        assert_eq!(
            bypass_line(&d),
            "bypass is off (you turned it off) · /bypass on turns it on again"
        );
        // Their yes in the box turns it on, theirs; off already, their off still sticks.
        assert_eq!(bypass_on(&d, &clean).unwrap().by, [grant::BY_BOX]);
        grant::Kind::Bypass.close(&st, grant::FLAGGED).unwrap();
        assert!(bypass_off(&d).unwrap()[0].contains("stays off"));
        assert!(bypass_default(&d, &clean).is_none());
        // The first day's offer is never made to a person who turned it off.
        use crate::cli::setup::questions::{BYPASS_OFFERED, Record, load, note};
        note(&d, vec![("first_day", Record::new("done"))]);
        assert!(bypass_offer(&d, || true, &clean, None).is_none());
        assert_eq!(load(&d)[BYPASS_OFFERED].answer, "opted-out");
        // With the judge off: off, said why, and never on by default.
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        std::fs::create_dir_all(state(&d)).unwrap();
        with_cfg(&d, 4, false);
        crate::cli::setup::mark_version(&d);
        assert!(bypass_notes(&d, &clean).is_empty());
        assert!(grant::Kind::Bypass.read(&state(&d)).is_none());
        assert!(
            bypass_line(&d).contains("(the judge is off"),
            "{}",
            bypass_line(&d)
        );
        // An install or update writes it, the judge on.
        with_cfg(&d, 4, true);
        crate::cli::setup::mark_version(&d);
        assert_eq!(bypass_now(&d).unwrap().by, [grant::BY_DEFAULT]);
    }

    // S-36: nothing but the person's yes opens a window: `grant::open` is called from one place
    // (`person_said_yes`), and that from two: the chat's answer to a box and `clio approve`.
    #[test]
    fn a_window_is_opened_from_the_persons_yes_only() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut opens = Vec::new();
        let mut yes = Vec::new();
        let mut todo = vec![src.clone()];
        while let Some(dir) = todo.pop() {
            for e in std::fs::read_dir(&dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    todo.push(p);
                    continue;
                }
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                let rel = p.strip_prefix(&src).unwrap().display().to_string();
                // Only the code, not its tests.
                if rel.contains("tests") {
                    continue;
                }
                // `mod tests {`, `pub(crate) mod tests {`: the tests start there.
                let code = text.split("mod tests {").next().unwrap_or("");
                for (i, _) in code.match_indices("grant::open(") {
                    opens.push((rel.clone(), i));
                }
                for l in code.lines().filter(|l| l.contains("person_said_yes(")) {
                    yes.push((rel.clone(), l.trim().to_owned()));
                }
            }
        }
        let files: Vec<&str> = opens.iter().map(|(f, _)| f.as_str()).collect();
        assert_eq!(files, ["cli/pending.rs"], "{opens:?}");
        let mut callers: Vec<&str> = yes
            .iter()
            .filter(|(_, l)| !l.starts_with("pub fn person_said_yes("))
            .map(|(f, _)| f.as_str())
            .collect();
        callers.sort_unstable();
        // The page's yes (S-88), with the window's option only, as the chat's.
        assert_eq!(
            callers,
            ["cli/pending.rs", "cli/tui/mod.rs", "cli/web/api.rs"],
            "{yes:?}"
        );
    }

    // S-78: an agent service asked in no turn of the person's own (no `by_turn`) is the person's
    // alone: neither a window nor bypass answers its first box or its keep box, where bypass
    // answers a service with a command.
    #[test]
    fn an_agent_item_is_never_answered_by_a_window_or_bypass() {
        use crate::cli::agent_service::tests::{agent_in, agent_item};
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        std::fs::create_dir_all(state(&d)).unwrap();
        with_hours(&d, 4);
        assert!(person_said_yes(&d, &["a1".into()], false, true).is_some());
        let m = agent_in(&d);
        let first = agent_item(&d, &m, json!({}));
        let keep = agent_item(&d, &m, json!({"trial": "r", "verdict": "tried"}));
        for p in [&first, &keep] {
            assert!(answers_later(&d, p, false).is_none(), "the window");
        }
        bypass_on(&d, &Marks::default()).unwrap();
        for p in [&first, &keep] {
            assert!(answers_later(&d, p, false).is_none(), "bypass");
        }
        let c = crate::cli::services::tests::manifest("disk", "true");
        let md = clio_toolhost::services::compose(&c);
        let command = pending::set_aside_service(
            &state(&d),
            "r1",
            "sid",
            json!({"name": "disk", "description": c.description, "skill_md": md, "files": [],
                "sha256": clio_toolhost::skills::digest(&md, &[]), "verdict": "passes"}),
            "a service always waits for your approval",
        )
        .unwrap();
        assert!(answers_later(&d, &command, false).is_some());
    }

    // S-36: a window that ended is summed up once: its record lists every act; claimed once; the
    // summary opens nothing. A window with no acts ends silently.
    #[test]
    fn an_ended_window_is_summed_up_once_and_opens_nothing() {
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        let st = state(&d);
        std::fs::create_dir_all(st.join("grants")).unwrap();
        let now = now_ms();
        let w = json!({"id": "w1", "opened_ms": now - 5 * 3_600_000, "ends_ms": now - 3_600_000, "by": ["a1"]});
        let lines = [
            json!({"window": w}).to_string(),
            json!({"at": now - 4 * 3_600_000, "pending": "b2", "class": "delete", "what": "rm -r /srv/old", "session": "s"}).to_string(),
            json!({"at": now - 4 * 3_600_000, "pending": "b2", "outcome": "done (exit 0)"}).to_string(),
            json!({"at": now - 3 * 3_600_000, "pending": "c3", "class": "memory", "what": "add in «vigilancia»", "session": "t"}).to_string(),
        ];
        std::fs::write(st.join("grants/w1.jsonl"), lines.join("\n") + "\n").unwrap();
        std::fs::write(grant::file(&st), w.to_string()).unwrap();
        let (due, acts) = grant::summary_due(&st).unwrap();
        assert_eq!((due.id.as_str(), acts.len()), ("w1", 2));
        let rec = summary_record(&due, &acts);
        for want in ["rm -r /srv/old", "done (exit 0)", "add in «vigilancia»"] {
            assert!(rec.contains(want), "{want}: {rec}");
        }
        assert!(grant::claim_summary(&st, "w1"));
        assert!(!grant::claim_summary(&st, "w1"), "once");
        assert!(grant::summary_due(&st).is_none());
        assert!(grant::current(&st).is_none(), "a summary opens nothing");
    }

    // S-68: what the person approves runs with the registered skills shown, as in the session
    // that set it aside. Without them an approved `cp -r <skill>/assets …` found an empty folder.
    #[test]
    fn an_approved_command_sees_the_registered_skills() {
        let t = tempfile::tempdir().unwrap();
        let dirs = dirs_in(&t.path().canonicalize().unwrap());
        let host = host_for(&dirs, "r1").unwrap();
        assert_eq!(host.windows(), vec![crate::cli::skills::live(&dirs)]);
    }

    // S-70: what a proposed MCP server's line says approving it does: a remote server is added
    // (nothing of it is installed), a local one installed, in the words it always had.
    #[test]
    fn a_remote_server_is_added_and_a_local_one_installed() {
        use clio_toolhost::mcp::remote::RemoteAuth;
        let t = tempfile::tempdir().unwrap();
        let remote = super::super::mcp_servers::tests::remote_manifest(
            "notes",
            "https://notes.example.com/mcp",
            RemoteAuth::None,
            30,
        );
        let mut local = remote.clone();
        local.name = "time".into();
        local.remote = None;
        local.package = "@example/time".into();
        local.version = "1.0.0".into();
        for (mf, want) in [
            (
                &remote,
                "add the MCP server «notes» (https://notes.example.com/mcp): The remote test server notes.",
            ),
            (
                &local,
                "install the MCP server «time» (@example/time@1.0.0): The remote test server notes.",
            ),
        ] {
            let manifest = clio_toolhost::mcp::compose(mf);
            let args = json!({"catalog": null, "name": mf.name, "description": mf.description,
                "skill_md": manifest, "files": [], "update": false,
                "sha256": clio_toolhost::skills::digest(&manifest, &[])});
            let p = pending::set_aside_mcp(t.path(), "r1", "s", args, "the tests").unwrap();
            assert_eq!(what(&p), want);
        }
    }

    // With `ui.language = es` the person reads the `/bypass on` box, its refusals, its line and
    // what waits in Spanish; what the model is told (`what`, `outcome`) stays English.
    #[test]
    fn the_person_reads_bypass_and_what_waits_in_spanish() {
        use crate::cli::setup::text::Lang;
        let t = tempfile::tempdir().unwrap();
        let d = dirs_in(t.path());
        std::fs::create_dir_all(state(&d)).unwrap();
        with_cfg(&d, 4, false);
        let block = waiting_with(
            "memory",
            "memory_block_edit",
            json!({"name": "preferencias", "action": "add", "text": "café"}),
            None,
        );
        let off = waiting_with(
            "skill",
            "skill_manage",
            json!({"action": "off", "name": "notes", "why": "it repeats"}),
            None,
        );
        crate::cli::words::here(Some(Lang::Es));
        let refused = bypass_ask(&d, &Marks::default(), None).unwrap_err();
        let line = bypass_line(&d);
        let said = (what_shown(&block), what(&block), outcome(&block));
        let manage = (what_shown(&off), what(&off));
        with_cfg(&d, 4, true);
        let rows = bypass_ask(&d, &Marks::default(), None)
            .unwrap()
            .block
            .unwrap()
            .parts();
        crate::cli::words::here(None);
        assert!(refused.starts_with("el juez está apagado"), "{refused}");
        assert_eq!(
            line,
            "bypass está apagado (el juez está apagado: jev.enabled; sin él bypass no se enciende)"
        );
        assert_eq!(said.0, "add en tu bloque «preferencias»: café");
        assert_eq!(said.1, "add in your block «preferencias»: café");
        assert_eq!(said.2, said.1);
        assert_eq!(
            manage.0,
            "apagar la skill «notes» · el motivo de Clio: it repeats"
        );
        assert_eq!(
            manage.1,
            "turn the skill «notes» off · Clio's reason: it repeats"
        );
        let text: Vec<&str> = rows.iter().map(|(_, t)| t.as_str()).collect();
        assert!(text.contains(&"¿Encender bypass?"), "{text:?}");
        assert!(text.contains(&BYPASS_BOX_ES) && text.contains(&BYPASS_KEEPS_ES));
        assert!(!text.contains(&BYPASS_BOX), "{text:?}");
    }

    // A secret declined: the model hears it in English, the person reads it in Spanish.
    #[test]
    fn a_declined_secret_is_told_to_each_in_their_words() {
        let t = tempfile::tempdir().unwrap();
        let (dirs, host) = setup(t.path());
        let id = request(&host, "linear");
        crate::cli::words::here(Some(crate::cli::setup::text::Lang::Es));
        let said = answer_secret(&dirs, &id, None);
        crate::cli::words::here(None);
        assert_eq!(
            said.unwrap(),
            (
                "the person declined linear".to_owned(),
                "rechazaste linear".to_owned()
            )
        );
    }
}
