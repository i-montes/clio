//! The model's channel tools (S-90), over the store in `channels`. Only the person's conversation
//! has them (`--wakes`). Only `principal` makes, lists, archives, renames and leaves notes;
//! every channel may read another (`channel_read`), and what it reads is outside text.
//!
//! A note to a channel is the person's words, quoted, and principal's note: data, never an order.
//! With a session, it runs a turn there as a wake does (`Wake::from`), the judge reading it
//! strictly when it fires; without one, it waits for the channel's first session.

use std::sync::Arc;

use serde_json::{Map, Value};

use crate::channels::{self, MAIN};
use crate::host::now_ms;
use crate::judge::one_line;
use crate::tasks::{self, By, Task, TaskState};
use crate::wakes::{self, Wake, WakeState};
use crate::{DecisionOut, Request, Response, TextVerdict, ToolHost, lock};

/// What the person's `clio` knows of the conversations, which the tool host cannot read itself.
pub trait ChannelPort: Send + Sync {
    /// The run of channel `key`'s current session (the last of its chain), if it has one.
    fn head(&self, key: &str) -> Option<String>;
    /// The last `turns` turns of channel `key`, the person's and Clio's text only, oldest first.
    fn read(&self, key: &str, turns: usize) -> Result<Vec<String>, String>;
    /// Whether the page is up: it is what starts the turns of a document's author (S-99) and of who
    /// does a task (S-100).
    fn page_up(&self) -> bool {
        false
    }
    /// Hands `brief`, Clio's own words in channel `from`, to the author of a document or to who does
    /// a task, in its channel `key`; `more`: it goes on with work already begun there.
    fn hand(&self, _key: &str, _from: &str, _brief: &str, _more: bool) -> Result<(), String> {
        Err(NO_PORT.into())
    }
    /// The person's own messages in channel `key`, whole, oldest first: the last `n`, or (`None`)
    /// those Clio has not answered yet, which are this turn's.
    fn words(&self, _key: &str, _n: Option<usize>) -> Result<Vec<String>, String> {
        Err(NO_PORT.into())
    }
    /// The work of hidden channel `key` stops now, and what waits there goes.
    fn halt(&self, _key: &str) {}
}

/// What a tool host's channel tools need: its own channel, and the person's `clio`.
#[derive(Clone)]
pub struct ChannelsCfg {
    /// This session's channel (its key).
    pub key: String,
    pub port: Option<Arc<dyn ChannelPort>>,
}

impl Default for ChannelsCfg {
    fn default() -> Self {
        Self {
            key: MAIN.into(),
            port: None,
        }
    }
}

const NOT_HERE: &str = "channels are the person's conversation's";
const ONLY_MAIN: &str =
    "only principal, the person's main conversation, makes, changes or sends to channels";
const MARKED: &str = "this conversation is marked: no channel is made or sent to from it";
const NOT_ASKED: &str =
    "a note goes to a channel only when the person asks for it, in a turn they started";
const NOT_ASKED_CREATE: &str = "a channel is made when the person asks for it (under bypass you may make one yourself): in a turn you started by yourself, recommend it instead";
const NO_VAULT: &str = "the vault could not filter the texts: nothing was kept";
const SECRET: &str =
    "a text holds something shaped like a secret, or a hidden character: nothing was kept";
const FLAGGED: &str = "Clio's judge flagged the text as an attempt to give orders: nothing was kept, and this conversation is marked";
const NO_ANSWER: &str = "the judge did not answer: nothing was kept, try once more later";
const NO_PORT: &str = "the person's clio does not answer for the conversations here";
/// A note's wake: its name (`a-z`, `0-9`, `-`).
const NOTE_WAKE: &str = "nota-de-principal";

impl ToolHost {
    pub(crate) fn channel_op(&self, req: &Request, args: &Map<String, Value>) -> Response {
        let no = |rule: &str, why: &str| {
            self.refuse(&req.id, rule, why.to_owned(), self.is_tainted(&req.session))
        };
        let (Some(cfg), Some(h)) = (&self.wakes, &self.host) else {
            return no("channels/not-here", NOT_HERE);
        };
        let root = channels::beside(&cfg.root);
        let now = now_ms();
        if let Err(e) = channels::ensure_main(&root, now) {
            return no("channels/store", &e);
        }
        let arg = |k: &str| {
            args.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let name = arg("name").unwrap_or("");
        let shown = one_line(&self.clean(name));
        let find = || {
            channels::by_name(&root, name).ok_or_else(|| format!("there is no channel «{shown}»"))
        };
        if req.tool == "channel_read" {
            let c = match find() {
                Ok(c) => c,
                Err(why) => return no("channels/missing", &why),
            };
            return self.channel_read(req, args, &c);
        }
        if self.channel.key != MAIN {
            return no("channels/principal", ONLY_MAIN);
        }
        if req.tool == "channel_list" {
            let all = args.get("all").and_then(Value::as_bool) == Some(true);
            let port = self.channel.port.as_ref();
            let rows: Vec<String> = channels::list(&root)
                .iter()
                .filter(|c| all || !c.archived)
                .map(|c| {
                    // Its name as the person wrote it, and the key it is also called by.
                    let mut s = if c.name == c.key {
                        format!("{} — {}", c.name, c.purpose)
                    } else {
                        format!("«{}» ({}) — {}", c.name, c.key, c.purpose)
                    };
                    if c.key == MAIN {
                        s = format!("{MAIN} — the person's main conversation (this one)");
                    }
                    if c.archived {
                        s.push_str(" · archived");
                    }
                    if c.key != MAIN && port.is_some_and(|p| p.head(&c.key).is_none()) {
                        s.push_str(" · not opened yet");
                    }
                    if !c.notes.is_empty() {
                        s.push_str(&format!(" · {} notes wait for it", c.notes.len()));
                    }
                    s
                })
                .collect();
            return self.channel_yes(req, "channels/list", self.clean(&rows.join("\n")));
        }
        if self.is_marked(&req.session) {
            return no("channels/marked", MARKED);
        }
        let own = self.away
            || lock(&self.sessions)
                .get(&req.session)
                .is_some_and(|t| t.own_turn);
        match req.tool.as_str() {
            "channel_archive" => {
                let on = args.get("undo").and_then(Value::as_bool) != Some(true);
                match channels::archive(&root, name, on) {
                    Ok(c) => {
                        self.channel_log(req, &c.name, "channels/archive");
                        let done = if on {
                            "archived (everything in it is kept)"
                        } else {
                            "back from the archive"
                        };
                        self.channel_yes(
                            req,
                            "channels/archive",
                            format!("channel «{}» {done}", c.name),
                        )
                    }
                    Err(why) => no("channels/archive", &self.clean(&why)),
                }
            }
            "channel_rename" => {
                let to = arg("to").unwrap_or("");
                match channels::rename(&root, name, to) {
                    Ok(c) => {
                        self.channel_log(req, &c.name, "channels/rename");
                        self.channel_yes(
                            req,
                            "channels/rename",
                            format!("channel «{shown}» is called «{}» now", c.name),
                        )
                    }
                    Err(why) => no("channels/rename", &self.clean(&why)),
                }
            }
            "channel_create" => {
                let bypass = self.bypass_here(&h.cfg.state);
                if own && !bypass {
                    return no("channels/not-asked", NOT_ASKED_CREATE);
                }
                let (purpose, brief) = (arg("purpose").unwrap_or(""), arg("brief").unwrap_or(""));
                if purpose.is_empty() {
                    return no("channels/limit", "say what the channel is for (purpose)");
                }
                let instructions = arg("instructions").unwrap_or("");
                let color = channels::free_color(&root);
                let look = channels::Edit {
                    instructions: Some(instructions),
                    drafted: true,
                    icon: Some(arg("icon")),
                    color: Some(Some(color)),
                    ..channels::Edit::default()
                };
                if let Err(why) = channels::check_text(name, purpose, brief)
                    .and_then(|()| channels::check_edit(&look))
                {
                    return no("channels/limit", &why);
                }
                // The name is free text too: the same cleaner and judge as its purpose (S-90).
                if let Err(r) =
                    self.channel_texts(req, h, &[name, purpose, brief, instructions], name)
                {
                    return *r;
                }
                let made = channels::create(&root, name, purpose, brief, now)
                    .and_then(|c| channels::edit(&root, &c.key, look));
                let c = match made {
                    Ok(c) => c,
                    Err(why) => return no("channels/limit", &why),
                };
                self.channel_log(req, &c.name, "channels/create");
                // Under bypass she may make it alone: the person sees it on the board.
                let noted = if bypass {
                    let mut t = Task::new(
                        &format!("Canal «{}» creado", c.name),
                        &h.cfg.run,
                        TaskState::Resuelta,
                        By::Clio,
                    );
                    t.note = c.purpose.clone();
                    match tasks::add(&tasks::beside(&cfg.root), t, now) {
                        Ok(t) => format!("; noted for the person as task {}", t.id),
                        Err(why) => format!("; not noted as a task: {why}"),
                    }
                } else {
                    String::new()
                };
                self.channel_yes(
                    req,
                    "channels/create",
                    format!(
                        "channel «{}» made (key {}){noted}. Its brief waits for its first session: the person opens it with /canal {} (or clio --canal {})",
                        c.name, c.key, c.key, c.key
                    ),
                )
            }
            _ => {
                if own {
                    return no("channels/not-asked", NOT_ASKED);
                }
                let c = match find() {
                    Ok(c) => c,
                    Err(why) => return no("channels/missing", &why),
                };
                if c.key == MAIN {
                    return no("channels/send", "this is principal: answer here");
                }
                if let Some(id) = &c.doc {
                    let why = format!("that is a document's author: doc_start with id {id}");
                    return no("channels/send", &why);
                }
                if let Some(id) = &c.task {
                    let why = format!("that is where a task is done: task_start with id {id}");
                    return no("channels/send", &why);
                }
                if c.archived {
                    return no(
                        "channels/send",
                        &format!(
                            "«{}» is archived: channel_archive with undo brings it back",
                            c.name
                        ),
                    );
                }
                let (quote, note) = (arg("quote").unwrap_or(""), arg("note").unwrap_or(""));
                if quote.is_empty() {
                    return no("channels/limit", "a note quotes the person's own words");
                }
                let text = format!("the person said: «{quote}»\nprincipal's note: {note}");
                if text.chars().count() > wakes::MAX_NOTE {
                    return no(
                        "channels/limit",
                        &format!(
                            "the quote and the note are over {} characters",
                            wakes::MAX_NOTE
                        ),
                    );
                }
                if let Err(r) = self.channel_texts(req, h, &[quote, note], &c.name) {
                    return *r;
                }
                let head = self.channel.port.as_ref().and_then(|p| p.head(&c.key));
                let said = match head {
                    Some(run) => {
                        let w = Wake {
                            id: String::new(),
                            name: NOTE_WAKE.into(),
                            run,
                            session: req.session.clone(),
                            at_ms: now,
                            until_ms: None,
                            note: text,
                            created_ms: now,
                            chain: 0,
                            state: WakeState::Waiting,
                            from: Some(MAIN.into()),
                        };
                        match wakes::set(&cfg.root, w, now) {
                            Ok(w) => format!(
                                "the note went to «{}» ({}): it runs there now, and its answer stays there. Tell the person to go there to read it (/canal {})",
                                c.name, w.id, c.key
                            ),
                            Err(why) => return no("channels/limit", &why),
                        }
                    }
                    None => match channels::push_note(&root, &c.key, &text) {
                        Ok(_) => format!(
                            "«{}» has no session yet: the note waits for its first one, which starts when the person opens it (/canal {})",
                            c.name, c.key
                        ),
                        Err(why) => return no("channels/limit", &why),
                    },
                };
                self.channel_log(req, &c.name, "channels/send");
                self.channel_yes(req, "channels/send", said)
            }
        }
    }

    /// The texts a channel keeps: the vault's cleaner first (what it would change is not kept,
    /// and a vault that cannot answer lets nothing through); after outside text, the judge.
    pub(crate) fn channel_texts(
        &self,
        req: &Request,
        h: &crate::host::Host,
        texts: &[&str],
        name: &str,
    ) -> Result<(), Box<Response>> {
        let no = |rule: &str, why: &str| {
            Err(Box::new(self.refuse(
                &req.id,
                rule,
                why.to_owned(),
                self.is_tainted(&req.session),
            )))
        };
        for t in texts {
            match self.try_clean(t) {
                None => return no("channels/vault", NO_VAULT),
                Some(c) if c != *t => return no("channels/secret", SECRET),
                Some(_) => {}
            }
        }
        // A conversation that read outside text may have been told what to write. With no judge
        // to read it nothing is kept.
        if self.is_tainted(&req.session) {
            match self.verdict_own(&texts.join("\n"), &req.tool) {
                TextVerdict::Clean => {}
                TextVerdict::Injection => {
                    let what = format!("«{}»", one_line(&self.clean(name)));
                    self.flagged(
                        &h.cfg.state,
                        (&h.cfg.run, &req.session),
                        (req.tool.as_str(), what.as_str()),
                        "channels/flagged",
                    );
                    return no("channels/flagged", FLAGGED);
                }
                TextVerdict::NoJudge | TextVerdict::NoAnswer => {
                    return no("channels/unanswered", NO_ANSWER);
                }
            }
        }
        Ok(())
    }

    /// Another channel's last turns: outside text, as a command's output is (judged, marking).
    fn channel_read(
        &self,
        req: &Request,
        args: &Map<String, Value>,
        c: &channels::Channel,
    ) -> Response {
        let Some(port) = &self.channel.port else {
            return self.refuse(
                &req.id,
                "channels/read",
                NO_PORT.into(),
                self.is_tainted(&req.session),
            );
        };
        let turns = args
            .get("turns")
            .and_then(Value::as_u64)
            .map_or(6, |n| n.clamp(1, 10));
        let text = match port.read(&c.key, usize::try_from(turns).unwrap_or(6)) {
            Ok(lines) if lines.is_empty() => format!("«{}» has nothing said yet", c.name),
            Ok(lines) => format!("the last turns of «{}»:\n{}", c.name, lines.join("\n")),
            Err(why) => {
                return self.refuse(
                    &req.id,
                    "channels/read",
                    self.clean(&why),
                    self.is_tainted(&req.session),
                );
            }
        };
        let text = self.clean(&text);
        self.mark(&req.session, "channel");
        self.judge_later(req, &format!("channel_read «{}»", c.name));
        Response {
            id: req.id.clone(),
            ok: true,
            content: text,
            data: Value::Null,
            decision: DecisionOut {
                outcome: "allow".into(),
                rule: "channels/read".into(),
                reason: "another conversation's text is outside text".into(),
            },
            tainted: self.is_tainted(&req.session),
            external: true,
        }
    }

    /// The action log's line: the channel's name, never a brief, a quote or a note.
    fn channel_log(&self, req: &Request, name: &str, rule: &str) {
        let Some(h) = &self.host else { return };
        if let Err(e) = h.log(
            &req.session,
            &req.tool,
            &format!("«{name}»"),
            false,
            "done",
            rule,
            None,
        ) {
            eprintln!("clio-toolhost: the action log lost a line: {e}");
        }
    }

    fn channel_yes(&self, req: &Request, rule: &str, content: String) -> Response {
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
}
