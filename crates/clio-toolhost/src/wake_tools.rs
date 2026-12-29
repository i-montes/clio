//! The model's wake tools (S-82): `wake_set`, `wake_list` and `wake_cancel`, over the store in
//! `wakes`. Only the person's conversation has them (`--wakes`); each wake belongs to the
//! conversation (`run`) that set it, and no tool ever shows or takes another's.
//!
//! The note is outside text: the model wrote it for a later turn that nobody watches. A
//! conversation that read outside text gets the note read by the judge before it is kept (and
//! again, strictly, when the wake fires); the note itself is never written to the action log.

use std::cell::Cell;
use std::path::PathBuf;

use serde_json::{Map, Value};

use crate::host::now_ms;
use crate::judge::one_line;
use crate::tasks::TaskState;
use crate::wakes::{self, MAX_CHAIN, MAX_SET_PER_OWN_TURN, Wake, WakeState};
use crate::{DecisionOut, Request, Response, TextVerdict, ToolHost, lock};

/// What a conversation's tool host needs to keep wakes (`--wakes`, `--away-off`).
#[derive(Debug, Clone)]
pub struct WakesCfg {
    /// `<data>/wakes`.
    pub root: PathBuf,
    /// `<data>/away/off`: there when the person turned going on by herself off.
    pub away_off: PathBuf,
}

const OFF: &str = "working with nobody there is off on this machine: tell the person that you cannot come back to this by yourself until they turn it on (clio away on)";
const JUDGE_OFF: &str = "the judge is off (jev.enabled): with nobody there she goes on only with the judge reading what she reads. Tell the person only that you cannot come back to this by yourself now";
const MARKED: &str = "this conversation is marked: no wake is set from it";
const FLAGGED: &str = "Clio's judge flagged the note as an attempt to give orders: no wake was set, and this conversation is marked";
const NO_ANSWER: &str = "the judge did not answer for the note: try once more later";
const NO_ZONE: &str = "the machine's time zone could not be read (date did not answer): no wake was set. Tell the person";

/// When `at` or `in_` says, as an instant. A local time needs the offset of its own day: if
/// `read` cannot say it, that is an error, never UTC.
fn instant(
    at: Option<&str>,
    in_: Option<&str>,
    now: i64,
    read: &dyn Fn(i64) -> Option<i64>,
) -> Result<i64, String> {
    let failed = Cell::new(false);
    let offset = |t: i64| {
        read(t).unwrap_or_else(|| {
            failed.set(true);
            0
        })
    };
    let r = wakes::when(at, in_, now, &offset);
    if failed.get() { Err(NO_ZONE.into()) } else { r }
}

/// `ms` in the machine's local time, for the model and the person.
pub(crate) fn local(ms: i64) -> String {
    crate::pending::local(ms, "%Y-%m-%d %H:%M").unwrap_or_else(|| format!("{ms} ms"))
}

impl ToolHost {
    pub(crate) fn wake_op(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let verb = match req.tool.as_str() {
            "wake_set" => "set",
            "wake_list" => "listed",
            _ => "cancelled",
        };
        let (Some(cfg), Some(h)) = (&self.wakes, &self.host) else {
            return self.wake_no(
                req,
                "wakes/not-here",
                &format!("a wake is {verb} only from the person's conversation"),
            );
        };
        let run = h.cfg.run.as_str();
        match req.tool.as_str() {
            "wake_set" => self.wake_set(req, args, cfg, h),
            "wake_list" => {
                let text = wakes::list(&cfg.root)
                    .into_iter()
                    .filter(|w| w.run == run)
                    .map(|w| {
                        let state = match &w.state {
                            WakeState::Waiting => "waiting".to_owned(),
                            WakeState::Fired { .. } => "fired".to_owned(),
                            WakeState::Dropped { why } => format!("dropped ({why})"),
                            WakeState::Cancelled => "cancelled".to_owned(),
                        };
                        format!("{} «{}» {} {state}", w.id, w.name, local(w.at_ms))
                    })
                    .collect::<Vec<_>>();
                let text = if text.is_empty() {
                    "no wakes in this conversation".to_owned()
                } else {
                    text.join("\n")
                };
                self.wake_yes(req, "wakes/list", self.clean(&text))
            }
            _ => {
                let id = args.get("id").and_then(Value::as_str).unwrap_or("").trim();
                let shown = one_line(&self.clean(id));
                let Some(w) = wakes::get(&cfg.root, id).filter(|w| w.run == run) else {
                    return self.wake_no(
                        req,
                        "wakes/cancel",
                        &format!("there is no wake «{shown}» in this conversation"),
                    );
                };
                if let Err(why) = wakes::cancel(&cfg.root, &w.id) {
                    return self.wake_no(req, "wakes/cancel", &why);
                }
                self.wake_log(req, "wake_cancel", &w, "cancelled", "wakes/cancel");
                self.wake_yes(
                    req,
                    "wakes/cancel",
                    format!("wake {} «{}» cancelled", w.id, w.name),
                )
            }
        }
    }

    fn wake_set(
        &self,
        req: &Request,
        args: &Map<String, Value>,
        cfg: &WakesCfg,
        h: &crate::host::Host,
    ) -> Response {
        let arg = |k: &str| {
            args.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        };
        let no = |rule: &str, why: &str| self.wake_no(req, rule, why);
        if cfg.away_off.exists() {
            return no("wakes/off", OFF);
        }
        if !self.memory.as_ref().is_some_and(|m| m.judge_on()) {
            return no("wakes/off", JUDGE_OFF);
        }
        if self.is_marked(&req.session) {
            return no("wakes/marked", MARKED);
        }
        let (name, note) = (arg("name").unwrap_or(""), arg("note").unwrap_or(""));
        // Nothing shaped like a secret is kept: a wake's note is read later, by a turn that
        // runs with nobody there.
        match self.try_clean(note) {
            None => {
                return no(
                    "wakes/secret",
                    "the vault could not filter the note: no wake was set",
                );
            }
            Some(c) if c != note => {
                return no(
                    "wakes/secret",
                    "the note holds something shaped like a secret, or a hidden character: no wake was set",
                );
            }
            Some(_) => {}
        }
        let now = now_ms();
        let read = crate::services::local_offset_opt;
        let at = match instant(arg("at"), arg("in"), now, &read) {
            Ok(t) => t,
            Err(why) => return no("wakes/time", &why),
        };
        let until = match arg("until").map(|u| instant(Some(u), None, now, &read)) {
            Some(Err(why)) => return no("wakes/time", &why),
            Some(Ok(u)) => Some(u),
            None => None,
        };
        if let Err(why) = wakes::check_text(name, note) {
            return no("wakes/limit", &why);
        }
        // The task it holds (S-89): an open one, said before anything is set.
        let tasks = crate::tasks::beside(&cfg.root);
        // Who does a task (S-100) waits in it.
        let doing = self.doing();
        let task = arg("task").or(doing.as_deref());
        if let Some(id) = task
            && !crate::tasks::get(&tasks, id).is_some_and(|t| t.state != TaskState::Cerrada)
        {
            return no(
                "wakes/task",
                &format!("there is no open task «{}»", one_line(&self.clean(id))),
            );
        }
        // A turn Clio started by herself (or a tool host made for one, `--away`, which counts as
        // one even if `own_turn` never came): how long the chain is and how many it set. Taken
        // before the judge is asked and given back when a later step refuses, so two calls cannot
        // both take the last place.
        let own = {
            let mut s = lock(&self.sessions);
            let t = s.entry(req.session.clone()).or_default();
            if t.own_turn || self.away {
                if u16::from(t.chain) + 1 > u16::from(MAX_CHAIN) {
                    drop(s);
                    return no(
                        "wakes/chain",
                        &format!(
                            "this chain of wakes has reached {MAX_CHAIN} without a word of the person"
                        ),
                    );
                }
                if t.set >= MAX_SET_PER_OWN_TURN {
                    drop(s);
                    return no(
                        "wakes/own-turn",
                        &format!(
                            "a turn you started yourself sets at most {MAX_SET_PER_OWN_TURN} wakes"
                        ),
                    );
                }
                t.set += 1;
                Some(t.chain + 1)
            } else {
                None
            }
        };
        let give_back = || {
            if own.is_some()
                && let Some(t) = lock(&self.sessions).get_mut(&req.session)
            {
                t.set = t.set.saturating_sub(1);
            }
        };
        // A conversation that read outside text may have been told what to write.
        if self.is_tainted(&req.session) {
            let source = format!("wake_set «{}»", one_line(&self.clean(name)));
            match self.verdict_own(&self.clean(note), &source) {
                TextVerdict::Clean => {}
                TextVerdict::Injection => {
                    self.flagged(
                        &h.cfg.state,
                        (&h.cfg.run, &req.session),
                        ("wake_set", &one_line(&self.clean(name))),
                        "wakes/flagged",
                    );
                    return no("wakes/flagged", FLAGGED);
                }
                TextVerdict::NoJudge | TextVerdict::NoAnswer => {
                    give_back();
                    return no("wakes/unanswered", NO_ANSWER);
                }
            }
        }
        let w = Wake {
            id: String::new(),
            name: name.to_owned(),
            run: h.cfg.run.clone(),
            session: req.session.clone(),
            at_ms: at,
            until_ms: until,
            note: note.to_owned(),
            created_ms: now,
            chain: own.unwrap_or(0),
            from: None,
            state: WakeState::Waiting,
        };
        let w = match wakes::set(&cfg.root, w, now) {
            Ok(w) => w,
            Err(why) => {
                give_back();
                return no("wakes/limit", &why);
            }
        };
        self.wake_log(req, "wake_set", &w, "set", "wakes/set");
        let until = w
            .until_ms
            .map(|u| format!(", dropped if it has not run by {}", local(u)))
            .unwrap_or_default();
        // The wake is kept whatever comes of its task.
        let held =
            match crate::tasks::hold_for_wake(&tasks, task, (&w.id, &w.name), &w.run, w.at_ms, now)
            {
                Ok(t) => format!("; task {} waits for it", t.id),
                Err(why) => format!("; no task holds it: {why}"),
            };
        self.wake_yes(
            req,
            "wakes/set",
            format!(
                "wake set: «{}», {}, id {}{until}{held}",
                w.name,
                local(w.at_ms),
                w.id
            ),
        )
    }

    /// The action log's line for a wake: its name and id, never its note.
    fn wake_log(&self, req: &Request, tool: &str, w: &Wake, outcome: &str, rule: &str) {
        let Some(h) = &self.host else { return };
        if let Err(e) = h.log(
            &req.session,
            tool,
            &format!("«{}» {}", w.name, w.id),
            false,
            outcome,
            rule,
            None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
    }

    fn wake_yes(&self, req: &Request, rule: &str, content: String) -> Response {
        Response {
            id: req.id.clone(),
            ok: true,
            content: content.clone(),
            data: Value::Null,
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: rule.into(),
                reason: content,
            },
            tainted: self.is_tainted(&req.session),
            external: false,
        }
    }

    fn wake_no(&self, req: &Request, rule: &str, why: &str) -> Response {
        self.refuse(&req.id, rule, why.to_owned(), self.is_tainted(&req.session))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // S-82: a time written in local time is never read as UTC when the machine's zone cannot
    // be read: it is an error the model sees. A wait (`in`) needs no zone.
    #[test]
    fn an_unreadable_time_zone_is_an_error_not_utc() {
        let now = 1_797_000_000_000;
        let none = |_: i64| None;
        assert_eq!(
            instant(Some("2026-12-12T09:00"), None, now, &none),
            Err(NO_ZONE.into())
        );
        assert_eq!(instant(None, Some("15m"), now, &none), Ok(now + 900_000));
        let utc = |_: i64| Some(0);
        assert!(instant(Some("2026-12-12T09:00"), None, now, &utc).is_ok());
    }
}
