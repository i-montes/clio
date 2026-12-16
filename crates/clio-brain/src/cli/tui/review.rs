//! The reviewer in the chat: `/review`, the automatic review the judge decides after a turn that
//! changed something, what the person sees when one ends, and the turn that gives its findings to
//! the model. The review itself runs in the background (`Session::review`).

use clio_brain::pi::preprompt::{REVIEW_ASK, SKILL_NOTES_ASK};
use clio_brain::pi::review::Verdict;
use clio_brain::pi::rpc::{Cancel, Usage};

use super::app::{App, Cmd};
use super::chat::Item;
use crate::cli::chat::{ReviewRequest, Reviewed, Session, SkillOutcome, TurnWork};
use crate::cli::usage;
use crate::cli::words::pick;

/// Findings shown in the chat (the rest are in the full text); what each shows at most.
const SHOWN: usize = 8;
const SHOWN_WHAT: usize = 300;
const SHOWN_EVIDENCE: usize = 600;
const SHOWN_RAW: usize = 1200;
const HOUR_MS: u64 = 3_600_000;
/// The chat's line for a turn the review started (it has no words of the person).
pub fn review_turn() -> &'static str {
    crate::cli::words::pick(
        "turno que empezó la revisión: Clio responde a lo que encontró",
        "turn started by the review: Clio answers its findings",
    )
}
/// The note after a cap or the person's stop (`Onward::holds`): the findings start no turn
/// (S-47, S-55).
pub fn review_held() -> &'static str {
    crate::cli::words::pick(
        "Clio no empieza ningún turno sola hasta que escribas: lo que encontró la revisión le llega con tu próximo mensaje",
        "Clio starts no turn by herself until you write: the review's findings go to her with your next message",
    )
}
/// How such a turn's message starts in the session file, after Clio's envelope.
pub const FINDINGS_MARK: &str = "<<<UNTRUSTED-DATA subagent-summary";

/// The chat's reviews (one session's).
#[derive(Debug, Default)]
pub struct Review {
    /// A review runs since then (ms): `reviewing…` in the status line.
    pub running: Option<u64>,
    /// The judge is being asked whether the last turn needs one.
    pub judging: bool,
    /// The last turn that changed something: what `/review` with no argument reviews.
    pub work: Option<TurnWork>,
    /// A turn that ended changed something (its work came before it settled), and the judge
    /// has not been asked about it yet: it is, once the chat is idle.
    pub changed: bool,
    /// The turn running answers a review's findings: it is never reviewed itself.
    pub answering: bool,
    /// Findings waiting for the chat to be idle, the reviewer's mark and Clio's request.
    pub findings: Option<(String, Option<bool>, &'static str)>,
    /// What the reviews of this session spent.
    pub usage: Usage,
    pub count: u32,
    /// Skill drafts waiting for their review (id, name), oldest first: one at a time.
    pub skills: std::collections::VecDeque<(String, String, bool)>,
}

/// The review settings, from the header (the defaults before it loaded).
fn cfg(app: &App) -> crate::cli::home::ReviewCfg {
    app.home
        .header
        .as_ref()
        .map(|h| h.review.clone())
        .unwrap_or_default()
}

/// `/review [what]` and `/review stop`.
pub fn command(app: &mut App, args: &str) -> Vec<Cmd> {
    let note = |app: &mut App, s: &str| {
        app.chat.items.push(Item::Note(s.to_owned()));
        vec![]
    };
    let r = &app.chat.review;
    if args.trim() == "stop" {
        if r.running.is_none() && !r.judging {
            return note(
                app,
                pick("no hay ninguna revisión en curso", "no review is running"),
            );
        }
        return [
            note(app, pick("deteniendo la revisión…", "stopping the review…")),
            vec![Cmd::ReviewStop],
        ]
        .concat();
    }
    if r.running.is_some() || r.judging {
        return note(
            app,
            pick(
                "ya hay una revisión en curso: /review stop la termina",
                "a review is already running: /review stop ends it",
            ),
        );
    }
    if app.chat.session_id.is_empty() {
        return note(
            app,
            pick(
                "la sesión empieza con tu primer mensaje: aún no hay nada que revisar",
                "the session starts with your first message: nothing to review yet",
            ),
        );
    }
    if app.chat.running || app.chat.opening || app.chat.compacting {
        return note(
            app,
            pick(
                "hay un turno en curso: /review cuando termine",
                "a turn is running: /review once it ends",
            ),
        );
    }
    let what = Some(args.trim()).filter(|a| !a.is_empty());
    if what.is_none() && r.work.is_none() {
        return note(
            app,
            pick(
                "nada que revisar: ningún turno de esta sesión ha cambiado nada aún (/review <qué> dice qué revisar)",
                "nothing to review: no turn of this session changed anything yet (/review <what> says what to review)",
            ),
        );
    }
    app.chat.review.running = Some(app.now_ms);
    vec![Cmd::Review {
        session: app.chat.session_id.clone(),
        what: what.map(str::to_owned),
        work: app.chat.review.work.clone(),
        auto: false,
    }]
}

/// A turn ended: the turn that answered a review's findings is never reviewed itself.
pub fn turn_ended(app: &mut App) -> Vec<Cmd> {
    if std::mem::take(&mut app.chat.review.answering) {
        app.chat.review.changed = false;
    }
    after_turn(app)
}

/// A turn that changed something is waiting and the chat is idle (its questions answered, no
/// message queued): if the judge's review is on and under its caps, the judge is asked whether
/// it needs a review (`Cmd::Review` with `auto`). Called whenever something happens, so a turn
/// that ended with a question is asked about once it is answered; at most once per turn.
pub fn after_turn(app: &mut App) -> Vec<Cmd> {
    let r = &app.chat.review;
    if !r.changed || r.answering || super::app::chat_waits(app) {
        return vec![];
    }
    app.chat.review.changed = false;
    let cfg = cfg(app);
    let hour_ago = app.now_ms.saturating_sub(HOUR_MS);
    app.reviews_at.retain(|t| *t > hour_ago);
    let r = &app.chat.review;
    if !cfg.auto
        || r.running.is_some()
        || r.judging
        || app.reviews_at.len() >= cfg.max_per_hour as usize
    {
        return vec![];
    }
    app.chat.review.judging = true;
    vec![Cmd::Review {
        session: app.chat.session_id.clone(),
        what: None,
        work: app.chat.review.work.clone(),
        auto: true,
    }]
}

/// What `Cmd::Review` does on its worker. With `auto` the judge is asked first; nothing starts
/// (`Err(why)`) when it says no, or when the review was stopped meanwhile, so a stopped request
/// is never shown as started nor counted. Then `started` (with the judge's reason), and the
/// review.
pub fn job(
    s: &dyn Session,
    what: Option<&str>,
    work: Option<&TurnWork>,
    auto: bool,
    cancel: &Cancel,
    started: &mut dyn FnMut(String),
) -> Result<Result<Reviewed, String>, String> {
    let mut why = String::new();
    if auto {
        let j = work.ok_or(pick("el turno no cambió nada", "the turn changed nothing"))?;
        let j = s.needs_review(j);
        if !j.yes() {
            return Err(j.reason());
        }
        why = j.reason();
    }
    if cancel.is_cancelled() {
        return Err(pick(
            "la revisión se detuvo antes de empezar",
            "the review was stopped before it started",
        )
        .into());
    }
    started(why);
    Ok(s.review(&ReviewRequest::of_work(what, work), cancel))
}

/// A skill draft waits and no review runs: its review starts (S-68). It runs beside the chat, as
/// any review; the draft's own registration rules decide what comes of it.
pub fn next_skill(app: &mut App) -> Vec<Cmd> {
    let r = &app.chat.review;
    if r.running.is_some() || r.judging || app.chat.session_id.is_empty() {
        return vec![];
    }
    let Some((id, name, agent)) = app.chat.review.skills.pop_front() else {
        return vec![];
    };
    app.chat.review.running = Some(app.now_ms);
    app.chat.items.push(Item::Note(if agent {
        // No review (S-78): its trial is the check, and only the person's yes starts it.
        crate::tr!(
            "el servicio de agente «{}» espera tu sí para probarlo una vez…",
            "the agent service «{}» waits for your yes to try it once…",
            super::app::clean(&name)
        )
    } else if clio_toolhost::services::is_service_draft(&id) {
        // Bypass registers it by itself if it passes, unless this conversation is marked.
        let a = &app.chat.approvals;
        if a.bypass && !a.suspect && !app.chat.judge_said {
            crate::tr!(
                "revisando el servicio «{}»: si pasa, tu bypass lo registra…",
                "reviewing the service «{}»: if it passes, your bypass registers it…",
                super::app::clean(&name)
            )
        } else {
            crate::tr!(
                "revisando el servicio «{}» antes de pedirte que lo apruebes…",
                "reviewing the service «{}» before you are asked to approve it…",
                super::app::clean(&name)
            )
        }
    } else {
        crate::tr!(
            "revisando la skill «{}» antes de registrarla…",
            "reviewing the skill «{}» before it is registered…",
            super::app::clean(&name)
        )
    }));
    vec![Cmd::SkillReview {
        session: app.chat.session_id.clone(),
        id,
        name,
    }]
}

/// What came of a skill draft's review, for the person (one line, the Approval box) and the
/// model (the findings, as a review's).
fn skill_ended(app: &mut App, rv: &Reviewed, outcome: &SkillOutcome) {
    let verdict = match rv.answer.verdict {
        Verdict::CouldNotCheck => pick("no pudo comprobar", "could not check"),
        v => v.word(),
    };
    let clean = super::app::clean;
    match outcome {
        SkillOutcome::Registered {
            name,
            description,
            n,
            notes,
        } => {
            // Notes of a review that passed: never a blocker, given to the model once.
            let left = match notes {
                Some(text) => {
                    app.chat.review.findings = Some((text.clone(), rv.marked, SKILL_NOTES_ASK));
                    let k = rv.answer.findings.len() + rv.answer.dropped;
                    let full = rv.full.as_ref().map_or_else(String::new, |f| {
                        crate::tr!(" (texto completo: {})", " (full text: {})", cap(f, 300))
                    });
                    if k == 1 {
                        crate::tr!(
                            " con 1 nota{full}; le llega a Clio cuando el chat esté libre",
                            " with 1 note{full}; they go to Clio when the chat is idle"
                        )
                    } else {
                        crate::tr!(
                            " con {k} notas{full}; le llegan a Clio cuando el chat esté libre",
                            " with {k} notes{full}; they go to Clio when the chat is idle"
                        )
                    }
                }
                // Notes on a version written in answer to notes: the person's only (no loop).
                None if rv.answer.goes_to_model() => {
                    let k = rv.answer.findings.len() + rv.answer.dropped;
                    if k == 1 {
                        pick(
                            " con 1 nota, que solo se muestra aquí (sus notas ya le llegaron a Clio en esta hora)",
                            " with 1 note, shown here only (its notes already went to Clio this hour)",
                        )
                        .to_owned()
                    } else {
                        crate::tr!(
                            " con {k} notas, que solo se muestran aquí (sus notas ya le llegaron a Clio en esta hora)",
                            " with {k} notes, shown here only (its notes already went to Clio this hour)"
                        )
                    }
                }
                None => String::new(),
            };
            app.chat.items.push(Item::Note(crate::tr!(
                "skill registrada: «{}»{}: {} · revisión: {verdict}{left} · disponible desde la próxima sesión (o cuando se reabra esta)",
                "skill registered: «{}»{}: {} · review: {verdict}{left} · available from the next session (or when this one is reopened)",
                clean(name),
                if *n > 1 {
                    crate::tr!(" (versión {n})", " (version {n})")
                } else {
                    String::new()
                },
                cap(description, 200)
            )));
        }
        SkillOutcome::Waits { id, ask, by } => {
            let skill = (**ask).as_ref().and_then(|b| b.skill.as_ref());
            let service = skill.is_some_and(|s| s.service.is_some());
            let kind = if service {
                pick("un servicio", "a service")
            } else {
                pick("una skill", "a skill")
            };
            app.chat.items.push(Item::Note(match by {
                _ if skill.is_some_and(|s| s.agent.is_some()) => crate::tr!(
                    "un servicio de agente espera tu sí ({id}): se prueba una vez antes de guardarlo",
                    "an agent service waits for your yes ({id}): it is tried once before it is kept"
                ),
                Some(by) => crate::tr!(
                    "tu {} aprueba {kind} ({id}) · revisión: {verdict}",
                    "{kind} is approved by your {} ({id}) · review: {verdict}",
                    if *by == "bypass" {
                        by
                    } else {
                        pick("ventana de permiso", by)
                    }
                ),
                None => crate::tr!(
                    "{kind} espera tu aprobación ({id}) · revisión: {verdict}",
                    "{kind} waits for your approval ({id}) · review: {verdict}"
                ),
            }));
            // Its box opens at once, with the rest, or an open permission window approves it.
            app.chat.approvals.check = true;
        }
        SkillOutcome::Rejected {
            name,
            attempt,
            dropped,
            to_model,
        }
        | SkillOutcome::ServiceRejected {
            name,
            attempt,
            dropped,
            to_model,
        } => {
            let kind = if matches!(outcome, SkillOutcome::ServiceRejected { .. }) {
                pick("servicio", "service")
            } else {
                pick("skill", "skill")
            };
            app.chat.review.findings = Some((to_model.clone(), rv.marked, REVIEW_ASK));
            app.chat.items.push(Item::Note(if *dropped {
                crate::tr!(
                    "{kind} «{}» sin registrar: la revisión falló tres veces seguidas; se descartó el borrador",
                    "{kind} «{}» not registered: review failed three times in a row; the draft was dropped",
                    clean(name)
                )
            } else {
                crate::tr!(
                    "{kind} «{}» sin registrar: la revisión falló (intento {attempt} de 3); lo encontrado le llega a Clio cuando el chat esté libre",
                    "{kind} «{}» not registered: review failed (attempt {attempt} of 3); the findings go to Clio when the chat is idle",
                    clean(name)
                )
            }));
        }
    }
}

/// Findings waiting go to the model once the chat is idle and the person is not typing: an
/// automatic turn, shown as the review's. A message of the person's waiting goes first. After a
/// cap or the person's stop (`Onward::holds`) they start no turn: the runtime keeps them for the person's next
/// message, and that turn is not reviewed itself.
pub fn deliver(app: &mut App) -> Vec<Cmd> {
    if app.chat.review.findings.is_none()
        || super::app::chat_waits(app)
        || app.chat.failed.is_some()
        || !app.chat.input.is_empty()
        || app.chat.menu.is_some()
        || app.modal.is_some()
        || app.notice.is_some()
    {
        return vec![];
    }
    let Some((findings, marked, ask)) = app.chat.review.findings.take() else {
        return vec![];
    };
    if app.chat.onward.holds() {
        app.chat.items.push(Item::Note(review_held().into()));
        app.chat.review.answering = true;
        return vec![Cmd::HoldFindings {
            findings,
            marked,
            ask,
        }];
    }
    app.chat.items.push(Item::Note(review_turn().into()));
    app.chat.review.answering = true;
    app.chat.scroll.set(0);
    app.chat.start_turn(app.now_ms);
    vec![Cmd::ReviewTurn {
        findings,
        marked,
        ask,
    }]
}

/// `claude-opus-5-5` → `opus`; any other id as it is.
fn short(model: &str) -> String {
    let m = super::app::clean(model);
    match m.strip_prefix("claude-") {
        Some(rest) => rest.split('-').next().unwrap_or(rest).to_owned(),
        None => m,
    }
}

fn cap(s: &str, max: usize) -> String {
    clio_brain::pi::text::line(s, max)
}

/// A review ended (or could not start).
pub fn ended(app: &mut App, session: &str, result: Result<Box<Reviewed>, String>) {
    if session != app.chat.session_id {
        return;
    }
    let r = &mut app.chat.review;
    r.running = None;
    r.judging = false;
    let rv = match result {
        Ok(rv) => rv,
        Err(e) => {
            app.chat.items.push(Item::Error(crate::tr!(
                "revisión: {}",
                "review: {}",
                cap(&e, 300)
            )));
            return;
        }
    };
    // A reviewer that ended suspect flagged the conversation (the runtime did): nothing goes on
    // by itself in it, before the next check says so too.
    if rv.marked == Some(true) {
        app.chat.approvals.suspect = true;
    }
    // An agent service's draft has no reviewer (S-78): only what came of it.
    if rv.unreviewed
        && let Some(o) = &rv.skill
    {
        skill_ended(app, &rv, o);
        return;
    }
    let r = &mut app.chat.review;
    let u = &mut r.usage;
    u.input += rv.usage.input;
    u.output += rv.usage.output;
    u.cache_read += rv.usage.cache_read;
    u.cache_write += rv.usage.cache_write;
    u.total_tokens += rv.usage.total_tokens;
    u.cost += rv.usage.cost;
    r.count += 1;
    if rv.answer.goes_to_model() && rv.skill.is_none() {
        r.findings = Some((rv.answer.for_model(), rv.marked, REVIEW_ASK));
    }
    let a = &rv.answer;
    let verdict = match a.verdict {
        Verdict::CouldNotCheck => pick("no pudo comprobar", "could not check"),
        v => v.word(),
    };
    let items = &mut app.chat.items;
    let ran = if rv.commands == 1 {
        pick("corrió 1 comando", "ran 1 command").to_owned()
    } else {
        crate::tr!("corrió {} comandos", "ran {} commands", rv.commands)
    };
    items.push(Item::Note(crate::tr!(
        "revisión: {verdict} · {} · {} · {ran}",
        "review: {verdict} · {} · {} · {ran}",
        short(&rv.model),
        usage::duration(rv.secs)
    )));
    if let Some(f) = &rv.fallback {
        items.push(Item::Note(crate::tr!(
            "revisión: {}",
            "review: {}",
            cap(f, 200)
        )));
    }
    let mut block = Vec::new();
    // What was run, when there is nothing else to go on (a `fails` with no findings too).
    if a.verdict == Verdict::CouldNotCheck || a.verdict == Verdict::Fails && a.findings.is_empty() {
        block.push(cap(&a.ran, 300));
    }
    for (i, f) in a.findings.iter().take(SHOWN).enumerate() {
        block.push(format!("{}. {}", i + 1, cap(&f.what, SHOWN_WHAT)));
        block.push(crate::tr!(
            "   evidencia: {}",
            "   evidence: {}",
            cap(&f.evidence, SHOWN_EVIDENCE)
        ));
    }
    let more = a.findings.len().saturating_sub(SHOWN) + a.dropped;
    if more > 0 {
        block.push(crate::tr!(
            "y {more} más en el texto completo",
            "and {more} more in the full text"
        ));
    }
    if let Some(raw) = &a.raw {
        block.push(crate::tr!(
            "lo que dijo el revisor en su lugar (datos, no se siguen): {}",
            "what the reviewer said instead (data, not followed): {}",
            cap(raw, SHOWN_RAW)
        ));
    }
    if !block.is_empty() {
        if let Some(full) = &rv.full {
            block.push(crate::tr!(
                "texto completo: {}",
                "full text: {}",
                cap(full, 300)
            ));
        }
        items.push(Item::Note(block.join("\n")));
    }
    if rv.answer.goes_to_model() && rv.skill.is_none() {
        items.push(Item::Note(
            pick(
                "lo encontrado le llega a Clio cuando el chat esté libre",
                "the findings go to Clio when the chat is idle",
            )
            .into(),
        ));
    }
    if let Some(o) = &rv.skill {
        skill_ended(app, &rv, o);
    }
}

/// The automatic review started (the judge said yes: `why`), or `/review` did.
pub fn started(app: &mut App, session: &str, auto: bool, why: &str) {
    if session != app.chat.session_id {
        return;
    }
    app.chat.review.judging = false;
    app.chat.review.running.get_or_insert(app.now_ms);
    if auto {
        app.reviews_at.push(app.now_ms);
        app.chat.items.push(Item::Note(
            pick(
                "el juez pidió una revisión de este turno",
                "the judge asked for a review of this turn",
            )
            .into(),
        ));
        debug_note(app, why);
    }
}

/// No review: the judge said no or could not be asked, or it was stopped first (`why`). Only
/// the debug mode shows it.
pub fn skipped(app: &mut App, session: &str, why: &str) {
    if session == app.chat.session_id {
        app.chat.review.judging = false;
        app.chat.review.running = None;
        debug_note(app, why);
    }
}

fn debug_note(app: &mut App, why: &str) {
    if app.debug && !why.is_empty() {
        app.chat.items.push(Item::Note(crate::tr!(
            "revisión: {}",
            "review: {}",
            cap(why, 300)
        )));
    }
}

/// The `/usage` line of the reviews.
pub fn usage_line(app: &App) -> Option<String> {
    let r = &app.chat.review;
    (r.count > 0).then(|| {
        crate::tr!(
            "revisiones    {} · {} tokens de entrada, {} de salida · {}",
            "reviews       {} · {} tokens in, {} out · {}",
            r.count,
            usage::tokens(r.usage.input + r.usage.cache_read + r.usage.cache_write),
            usage::tokens(r.usage.output),
            usage::usd((r.usage.cost * 1e6) as u64)
        )
    })
}

/// `reviewing… 48 s` for the status line.
pub fn status(app: &App) -> Option<String> {
    let since = app.chat.review.running?;
    Some(crate::tr!(
        "revisando… {}",
        "reviewing… {}",
        usage::duration(app.now_ms.saturating_sub(since) / 1000)
    ))
}
