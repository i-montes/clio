//! The turns Clio begins herself (S-92), each one an away run (S-81): what sends or spends waits
//! for the person, bypass or not, and none of them is a word of theirs.
//!
//! - **Start**: a channel with a purpose that nobody has opened gets its first turn, from the page
//!   at once (`web::chat::tick`) or from `clio services run-due`. Once per channel; one cut before
//!   she said a word goes on in the same conversation, up to `MAX_TRIES` tries.
//! - **Further**: a channel the person does not write in gets one turn a day, on the days they work
//!   (`hours.days`) and before the summary's time; after `MAX_SILENT` of hers in a row with no word of the person it is paused
//!   until they write, and it waits while something of it needs their yes.
//! - **Brief**: the good-morning summary in `principal`, once a day, at `brief.at` on `brief.days`
//!   or as soon as she can in the hours after. What Clio already knows (`facts`) goes counted, as
//!   data; the person is told on the page or the phone with fixed words.
//!
//! What was done is kept in `<data>/away/initiative.json`, by channel. The run holds
//! `initiative.lock` from its look to what it writes, so of two processes that find the same turn
//! due only one runs it; a try is counted before it runs, so one that dies counts too.

use std::collections::{BTreeMap, HashMap};

use clio_brain::control;
use clio_brain::pi::preprompt::{AGAIN_ASK, BRIEF_AGAIN_ASK, BRIEF_ASK, FURTHER_ASK, START_ASK};
use clio_toolhost::channels::{self, Channel, MAIN};
use clio_toolhost::services::{at_minutes, local_offset_opt};
use clio_toolhost::tasks::TaskState;

use super::super::channels as person_channels;
use super::super::chat::local::{channel_head, starting};
use super::super::web::chat;
use super::super::{pending, suggestions, tasks};
use super::*;

/// In `<data>/away/`: what was done in each channel, and who is doing it now.
const STATE: &str = "initiative.json";
const LOCK: &str = "initiative.lock";
/// Channels that get a turn in a day, at most: the ones left begin another day.
const MAX_A_DAY: usize = 6;
/// Of them, those that go on, at most: a channel begun that day counts.
const MAX_FURTHER: usize = 3;
/// Turns of one run, at most: the first, and those her open checklist or what bypass ran ask for.
const TURNS: u8 = 3;
/// Turns of hers in a row in a channel with no word of the person, at most.
const MAX_SILENT: u8 = 3;
/// How long before the summary the channels go on, in minutes.
const BEFORE: i64 = 60;
/// How long past its time the summary may still come, in minutes.
const LATE: i64 = 4 * 60;
/// Lines of one kind in what the summary is given, at most, and the characters of each.
const FACTS: usize = 10;
const FACT_MAX: usize = 200;
/// Why a run does nothing: it is not due (it ran already, the person wrote, they turned it off).
const NOT_DUE: &str = "nothing of hers is due there now";

/// What Clio did by herself in a channel.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Own {
    /// When the channel was made: one made later with the same key starts over.
    of: i64,
    /// Nobody begins it any more: it has a conversation, or its tries are over.
    begun: bool,
    /// `begun` for good: somebody said a word in it, or its tries are over. One an earlier Clio left
    /// `begun` with not a word said begins again (`begins`).
    settled: bool,
    /// The local day of her last turn there, or of the tries at it, and whether that day's is over.
    day: i64,
    done: bool,
    /// The tries that did not run, when the last one was, and whether it is known that it did
    /// nothing: one that died half way may have.
    tries: u8,
    tried_ms: i64,
    clean: bool,
    /// One of those tries was cut from outside with nothing said, or died half way: the next ones
    /// read nothing more from outside (`AGAIN_ASK`).
    cut: bool,
    /// When her last turn there began, and how many in a row had no word of the person before them.
    last_ms: i64,
    silent: u8,
    /// A summary said the channel is paused.
    told: bool,
    /// The local day the person was last told why the summary could not come.
    warned: i64,
}

impl Own {
    /// The day's turn ran, or its tries are over; or the next try is not due yet (as a wake's, each
    /// one waits longer).
    fn waits(&self, now: Now) -> bool {
        let tried = usize::from(self.tries).checked_sub(1);
        (self.done && self.day == now.day())
            || tried
                .and_then(|n| WAITS_MS.get(n))
                .is_some_and(|w| (0..*w).contains(&(now.ms - self.tried_ms)))
    }
}

/// Her turns in a row in channel `key` since the person's last word there.
fn silent(d: &Dirs, key: &str, o: &Own) -> u8 {
    if chat::said_in(d, key).1 > o.last_ms {
        0
    } else {
        o.silent
    }
}

type Kept = BTreeMap<String, Own>;

fn kept(d: &Dirs) -> Kept {
    fs::read_to_string(root(d).join(STATE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn own(all: &Kept, c: &Channel) -> Own {
    let new = Own {
        of: c.created_ms,
        ..Own::default()
    };
    all.get(&c.key)
        .filter(|o| o.of == c.created_ms)
        .cloned()
        .unwrap_or(new)
}

fn change(d: &Dirs, c: &Channel, f: impl FnOnce(&mut Own)) -> Res<()> {
    with_json::<Kept, _>(&root(d), STATE, |all| {
        let mut o = own(all, c);
        f(&mut o);
        all.insert(c.key.clone(), o);
    })
}

/// An instant and the machine's local time then.
#[derive(Debug, Clone, Copy)]
struct Now {
    ms: i64,
    /// Seconds from UTC at that instant: a change of hour moves it.
    offset: i64,
}

impl Now {
    /// `None` when the machine does not say its local time.
    fn at(ms: i64) -> Option<Now> {
        local_offset_opt(ms).map(|offset| Now { ms, offset })
    }

    /// The local day (0: 1970-01-01, a Thursday).
    fn day(self) -> i64 {
        (self.ms.div_euclid(1000) + self.offset).div_euclid(86_400)
    }

    /// The local minute of the day.
    fn minute(self) -> i64 {
        (self.ms.div_euclid(1000) + self.offset).rem_euclid(86_400) / 60
    }

    /// 0: Monday.
    fn weekday(self) -> i64 {
        (self.day() + 3).rem_euclid(7)
    }

    fn stamp(self) -> String {
        stamp(self.ms, i32::try_from(self.offset).unwrap_or(0))
    }
}

/// The channels Clio may work in by herself: the open ones with a purpose, never `principal`.
fn with_purpose(d: &Dirs) -> Vec<Channel> {
    channels::list(&person_channels::dir(d))
        .into_iter()
        .filter(|c| c.key != MAIN && !c.archived && !c.purpose.trim().is_empty())
        .collect()
}

/// Whether she may take a turn by herself now, in conversation `run` or (`None`) in a channel's
/// first one: what holds any away run back (`ready`), and a cap of the day already reached.
fn may(d: &Dirs, run: Option<&str>) -> Result<(), String> {
    let cfg = Config::load(d)?;
    let (spent, steps) = control::today(&d.day_file(), now_ms());
    let over = |n: u64, cap: u64| cap > 0 && n >= cap;
    if over(spent, cfg.limits.day_cost_micro_usd) || over(steps, cfg.limits.day_steps) {
        return Err("a cap of the day is reached".into());
    }
    if let Some(run) = run {
        return ready(d, run);
    }
    if is_off(d) {
        return Err("you turned it off (clio away on turns it back on)".into());
    }
    if !cfg.jev.enabled {
        return Err("the judge is off (jev.enabled)".into());
    }
    round::key_ready(d, &cfg)
}

/// `may`, or a test's own.
type May<'a> = &'a dyn Fn(Option<&str>) -> Result<(), String>;

/// Whether she may take a turn in channel `key` now: nobody holds its conversation nor is opening
/// it, no words of the person wait there, and no turn that a restart cut.
fn free(d: &Dirs, key: &str, may: May<'_>) -> bool {
    let head = channel_head(d, key);
    !chat::said_in(d, key).0
        && (head.as_ref()).is_none_or(|(run, _)| !chat::held(d, run))
        && starting(d, key).is_none()
        // One the person left for a new conversation, or whose marks nothing ends, holds nothing
        // back: her turn goes in a clean one (`place`).
        && match head.filter(|(run, _)| {
            !chat::is_left(d, key, run) && !pending::marks_of(d, run).spent()
        }) {
            Some((run, _)) => {
                let cut = turn_mark::read(&d.runs.join(&run)).map(|m| turn_mark::cut(&m));
                cut != Some(turn_mark::Cut::Restart) && may(Some(&run)).is_ok()
            }
            None => may(None).is_ok(),
        }
}

/// The local minute of the summary, when today is one of the days `of` gives.
fn brief_at(d: &Dirs, now: Now, of: fn(&Config) -> &str) -> Option<i64> {
    let c = Config::load(d).ok()?;
    (of(&c) == "mon-sun" || now.weekday() < 5)
        .then(|| at_minutes(&c.brief.at))
        .flatten()
}

/// Whether it is the time of the day's summary: from its hour to `LATE` after, never the next day.
fn brief_time(d: &Dirs, now: Now) -> bool {
    brief_at(d, now, |c| &c.brief.days).is_some_and(|at| (at..at + LATE).contains(&now.minute()))
}

/// Whether the day's summary is due now, in the conversation `principal` has.
fn briefs(d: &Dirs, c: &Channel, now: Now, may: May<'_>) -> bool {
    brief_time(d, now)
        && !own(&kept(d), c).waits(now)
        && channel_head(d, MAIN).is_some()
        && free(d, MAIN, may)
}

/// How many channels but `key` got a turn of hers that day.
fn given(all: &Kept, key: &str, now: Now) -> usize {
    all.iter()
        .filter(|(k, o)| *k != MAIN && *k != key && o.day == now.day())
        .count()
}

/// How many things of channel `key` wait for the person's yes.
fn needs_yes(d: &Dirs, key: &str) -> usize {
    let all = pending::waiting(d);
    if all.is_empty() {
        return 0;
    }
    let runs = person_channels::chain(d, key);
    all.iter()
        .filter(|p| runs.iter().any(|(run, _)| *run == p.run))
        .count()
}

/// Whether she goes on in channel `c` now: before the summary, once that day, where the person has
/// not written today nor left Clio talking alone for long, and nothing of it waits for their yes.
fn goes_on(d: &Dirs, c: &Channel, now: Now, may: May<'_>) -> bool {
    let all = kept(d);
    let o = own(&all, c);
    let word = Now {
        ms: chat::said_in(d, &c.key).1,
        ..now
    };
    brief_at(d, now, |c| &c.hours.days).is_some_and(|at| (at - BEFORE..at).contains(&now.minute()))
        && !o.waits(now)
        && (o.clean || o.tries == 0 || o.day != now.day())
        && given(&all, &c.key, now) < MAX_FURTHER
        && silent(d, &c.key, &o) < MAX_SILENT
        && word.day() != now.day()
        // One Clio could not even begin waits for the person.
        && (channel_head(d, &c.key).is_some() || o.last_ms > 0)
        && needs_yes(d, &c.key) == 0
        // More on top of what they have not read is noise.
        && !chat::left_unread(d, &c.key)
        && free(d, &c.key, may)
}

/// When channel `key` had its last turn, anybody's (0: none): its session's file.
fn last_turn(d: &Dirs, key: &str) -> std::time::SystemTime {
    channel_head(d, key)
        .and_then(|(_, f)| fs::metadata(f).and_then(|m| m.modified()).ok())
        .unwrap_or(std::time::UNIX_EPOCH)
}

/// Whether channel `key` has a conversation where nobody has said a word yet, neither Clio nor the
/// person: a turn of hers was cut there, or failed.
fn mute(d: &Dirs, key: &str) -> bool {
    let all = person_channels::chain(d, key);
    !all.is_empty()
        && all.iter().all(|(_, file)| {
            person_channels::said_in(file, 2 * usize::from(MAX_TRIES)).is_ok_and(|l| l.is_empty())
        })
}

/// Whether channel `c` begins now: nobody has said a word in it nor is opening it, no words of the
/// person wait there, and the day has room.
fn begins(d: &Dirs, c: &Channel, now: Now, may: May<'_>) -> bool {
    let all = kept(d);
    let mut o = own(&all, c);
    if o.settled || (!o.begun && o.waits(now)) {
        return false;
    }
    let head = channel_head(d, &c.key);
    if o.begun || head.is_some() {
        let written = chat::said_in(d, &c.key).1 > o.tried_ms;
        if written || o.tries >= MAX_TRIES || !(o.clean || mute(d, &c.key)) {
            // The person's, or one of before: Clio never begins it, even if its sessions go one day.
            let _ = change(d, c, |o| (o.begun, o.settled) = (true, true));
            return false;
        }
        if o.begun {
            let again = |o: &mut Own| (o.begun, o.done, o.silent) = (false, false, 0);
            again(&mut o);
            let _ = change(d, c, again);
        }
        // Her own turn, cut by a restart: its next try goes on with it, bypass or not.
        if let Some(run) = head.map(|(run, _)| d.runs.join(run))
            && turn_mark::read(&run).is_some_and(|m| turn_mark::cut(&m) == turn_mark::Cut::Restart)
        {
            turn_mark::clear(&run);
        }
    }
    given(&all, &c.key, now) < MAX_A_DAY && !o.waits(now) && free(d, &c.key, may)
}

/// The channel and the turn of hers that is due now, if any: the summary first.
fn next(d: &Dirs, now: Now, may: May<'_>) -> Option<(Channel, AwayWhy)> {
    principal(d)
        .filter(|c| briefs(d, c, now, may))
        .map(|c| (c, AwayWhy::Brief))
        .or_else(|| {
            let mut all = with_purpose(d);
            if let Some(i) = all.iter().position(|c| begins(d, c, now, may)) {
                return Some((all.swap_remove(i), AwayWhy::Start));
            }
            // The one longest without a turn.
            all.retain(|c| goes_on(d, c, now, may));
            let c = all.into_iter().min_by_key(|c| last_turn(d, &c.key))?;
            Some((c, AwayWhy::Further))
        })
}

fn principal(d: &Dirs) -> Option<Channel> {
    person_channels::all(d).into_iter().find(|c| c.key == MAIN)
}

/// The page's look (`web::chat::tick`), when no message waits and nothing works: a new channel
/// begins at once. Each one is looked at again only after a while.
pub(crate) fn tick(d: &Dirs, kicked: &mut HashMap<String, Instant>, start: chat::Start) {
    tick_with(d, kicked, start, &|| Now::at(now_ms()), &|r| may(d, r));
}

fn tick_with(
    d: &Dirs,
    kicked: &mut HashMap<String, Instant>,
    start: chat::Start,
    // Asked only for a channel that may begin: the local time is another program's answer.
    now: &dyn Fn() -> Option<Now>,
    may: May<'_>,
) {
    let all = kept(d);
    for c in with_purpose(d) {
        // Never a channel's key: the person's messages there are not held back by this look.
        let k = format!("{} start", c.key);
        if own(&all, &c).settled
            || kicked
                .get(&k)
                .is_some_and(|t| t.elapsed() < chat::KICK_AGAIN)
        {
            continue;
        }
        kicked.insert(k, Instant::now());
        if now().is_some_and(|now| begins(d, &c, now, may)) {
            if let Err(e) = start(d, &c.key, &AwayWhy::Start) {
                eprintln!("clio away: a new channel did not begin: {e}");
            }
            return;
        }
    }
}

/// The person did something on the page while a turn Clio began works: it ends, as for a chat
/// (`person.wants`). One for an idea they started ends only for their `words`.
pub(crate) fn give_way(d: &Dirs, words: bool) {
    if let Some(r) = working(&root(d))
        && valid_id(&r.run)
        && ([AwayWhy::Start, AwayWhy::Further, AwayWhy::Brief]
            .map(|w| w.label())
            .contains(&r.why)
            || words && r.why == AwayWhy::Web.label() && chat::on_idea(d, &r.run))
    {
        let _ = ask_to_yield(&d.runs.join(&r.run));
    }
}

/// What `run-due` does about the turns Clio begins herself: one run at most, when none works.
pub(super) fn due(d: &Dirs, systemd_run: &Path, exe: &Path, now_ms: i64) -> Vec<String> {
    let Some(now) = Now::at(now_ms) else {
        return vec![];
    };
    due_with(d, systemd_run, exe, now, &|r| may(d, r))
}

fn due_with(d: &Dirs, systemd_run: &Path, exe: &Path, now: Now, may: May<'_>) -> Vec<String> {
    if working(&root(d)).is_some() {
        return vec![];
    }
    warn(d, now, may);
    // The turn that would go but for a text the judge has yet to read there: the judge is asked
    // again (S-72). No turn runs meanwhile.
    let but_read = |r: Option<&str>| may(r).or_else(|e| if e == UNREAD { Ok(()) } else { Err(e) });
    let mut due = next(d, now, &but_read);
    if let Some((run, _)) = due.as_ref().and_then(|(c, _)| channel_head(d, &c.key))
        && may(Some(&run)).is_err()
    {
        let read = read_first(d, systemd_run, exe, now.ms, vec![run], &|r| may(Some(r)));
        if !read.is_empty() {
            return read;
        }
        due = next(d, now, may);
    }
    let Some((c, why)) = due else {
        return vec![];
    };
    let what = match why {
        AwayWhy::Brief => "the summary of the day".to_owned(),
        AwayWhy::Further => format!("her turn in the channel «{}»", sanitize::line(&c.name)),
        _ => format!("the channel «{}»", sanitize::line(&c.name)),
    };
    vec![match start(d, systemd_run, exe, &c.key, &why) {
        Ok(()) => format!("away: started {what}"),
        Err(e) => format!("away: {what} did not start: {e}"),
    }]
}

/// Tells the person, once a day at the summary's time, that it cannot come and what to do, when only
/// they can end what holds it back.
fn warn(d: &Dirs, now: Now, may: May<'_>) {
    if !brief_time(d, now) {
        return;
    }
    let head = channel_head(d, MAIN).filter(|(run, _)| !chat::is_left(d, MAIN, run));
    let (Some(c), Some((run, _))) = (principal(d), head) else {
        return;
    };
    let o = own(&kept(d), &c);
    let last = Now {
        ms: o.last_ms,
        ..now
    };
    if last.day() != now.day()
        && o.warned != now.day()
        && let Some(words) = stuck(d, &run, may)
        && change(d, &c, |o| o.warned = now.day()).is_ok()
    {
        tell(d, words, true);
    }
}

/// What holds back the turns of hers in `run`, `principal`'s conversation, until the person does
/// something there, and what. `None`: nothing does, it passes by itself, or they turned her off.
fn stuck(d: &Dirs, run: &str, may: May<'_>) -> Option<&'static str> {
    let cut = turn_mark::read(&d.runs.join(run)).map(|m| turn_mark::cut(&m));
    let half = match may(Some(run)) {
        Err(e) => e == HALTED,
        // Under bypass Clio goes on with it by herself (`resume_with`).
        Ok(()) => cut == Some(turn_mark::Cut::Restart) && pending::bypass_now(d).is_none(),
    };
    // Whole: an alert is cut at 120 characters.
    half.then(|| {
        pick(
            "Hoy no puede salir tu resumen: la conversación principal quedó a medias. Escríbeme ahí y sigo",
            "Today's summary cannot come: your main conversation was left half done. Write to me there and I go on",
        )
    })
}

/// `clio away run <channel> start | further`, and `clio away run principal brief`.
pub(super) fn run(d: &Dirs, key: &str, why: &AwayWhy) -> Res<Outcome> {
    let now = Now::at(now_ms()).ok_or("the machine does not say its local time")?;
    one(d, key, why, now, &|r| may(d, r), &|data, chain, ask| {
        go(d, key, why, data, chain, ask)
    })
}

/// What a run came to: how it ended, and whether Clio said anything.
struct Ran {
    outcome: Outcome,
    spoke: bool,
}

/// One turn of Clio's own in channel `key`, if it is still due: claimed, its try counted, `go` (the
/// run itself, given what it carries as data, its place in a chain of wakes and its fixed request)
/// and what came of it.
fn one(
    d: &Dirs,
    key: &str,
    why: &AwayWhy,
    now: Now,
    may: May<'_>,
    go: &dyn Fn(&str, u8, &'static str) -> Res<Ran>,
) -> Res<Outcome> {
    mkdir_private(&root(d))?;
    let Some(_claim) = try_lock(&root(d).join(LOCK))? else {
        return Ok(Outcome::Busy);
    };
    // Looked at again under the claim: another process may have just run it.
    let brief = *why == AwayWhy::Brief;
    let c = match why {
        AwayWhy::Brief => principal(d).filter(|c| briefs(d, c, now, may)),
        _ => with_purpose(d)
            .into_iter()
            .find(|c| c.key == key)
            .filter(|c| match why {
                AwayWhy::Further => goes_on(d, c, now, may),
                _ => begins(d, c, now, may),
            }),
    };
    let Some(c) = c.filter(|c| c.key == key) else {
        return Ok(Outcome::NotRun(NOT_DUE.into()));
    };
    let before = own(&kept(d), &c);
    // A channel begins once, whatever the day; what comes every day has its tries each day.
    let failed = if *why != AwayWhy::Start && before.day != now.day() {
        0
    } else {
        before.tries
    };
    let tries = failed + 1;
    let cut = failed > 0 && before.cut;
    let ask = match why {
        AwayWhy::Brief if cut => BRIEF_AGAIN_ASK,
        AwayWhy::Brief => BRIEF_ASK,
        AwayWhy::Further if !cut => FURTHER_ASK,
        // With a session and not a word of hers, that one was cut too.
        AwayWhy::Start if !cut && channel_head(d, key).is_none() => START_ASK,
        _ => AGAIN_ASK,
    };
    change(d, &c, |o| {
        (o.day, o.done, o.tries, o.tried_ms) = (now.day(), false, tries, now.ms);
        (o.clean, o.cut) = (false, true);
    })?;
    // Clio's turns in a row are a chain too: they do not let her set wakes for ever.
    let silent = silent(d, key, &before);
    let (data, paused) = match why {
        AwayWhy::Brief => facts(d, now, before.last_ms),
        AwayWhy::Further => (further_data(d, &c, silent), vec![]),
        _ => (start_data(&c), vec![]),
    };
    let r = go(&data, silent.min(wakes::MAX_CHAIN), ask);
    // It may run another time: it did nothing (it did not start, its judge was silent, its model
    // failed at once). What the judge flagged of what it carried never does.
    let first = brief || *why == AwayWhy::Start;
    let (again, flagged) = match &r {
        Err(_) => (true, false),
        Ok(r) => match &r.outcome {
            Outcome::Busy => {
                // No try was made.
                change(d, &c, |o| *o = before)?;
                return Ok(Outcome::Busy);
            }
            Outcome::NotRun(_) | Outcome::Gone => (true, false),
            Outcome::Withheld(_) => (false, true),
            // With nothing said it is still owed, and goes on where it was. What failed, or gave
            // way to the person, for a summary or a channel that would stay empty; what was cut
            // from outside, for any: the judge did not answer (it reads first, `due_with`) or
            // flagged what she read (a clean session, `place`), her time was up, a restart. Not one
            // the person stopped, nor a limit of theirs: the chat says so and waits for them.
            Outcome::Yielded | Outcome::Failed(_) => (!r.spoke && first, false),
            Outcome::Stopped(why) => {
                let is = |all: &[&str]| all.iter().any(|r| why.starts_with(r));
                let passes = is(&[READ_UNREAD, READ_FLAGGED, TIME_UP, SIGNAL]);
                (!r.spoke && (passes || (first && is(&[BROKE]))), false)
            }
            _ => (false, false),
        },
    };
    change(d, &c, |o| {
        if again && tries < MAX_TRIES {
            let stopped = |r: &Ran| matches!(r.outcome, Outcome::Stopped(_));
            (o.clean, o.cut) = (true, cut || r.as_ref().is_ok_and(stopped));
            if *why == AwayWhy::Start {
                // A look in the meantime may have taken her words on the way for a first turn.
                (o.begun, o.settled) = (false, false);
            }
            return;
        }
        (o.begun, o.settled, o.done, o.tries) = (true, true, true, 0);
        if !again && !flagged {
            (o.last_ms, o.silent, o.told) = (now.ms, silent.saturating_add(1), false);
        }
    })?;
    if r.as_ref().is_ok_and(|r| r.spoke) {
        for c in &paused {
            change(d, c, |o| o.told = true)?;
        }
    }
    // What waited for the channel's first session, when none was left by this run or it did
    // nothing: for the next.
    let dir = person_channels::dir(d);
    if !flagged
        && (again || channel_head(d, key).is_none())
        && channels::get(&dir, key).is_some_and(|c| c.notes.is_empty())
    {
        for n in &c.notes {
            let _ = channels::push_note(&dir, key, n);
        }
    }
    r.map(|r| r.outcome)
}

/// What a channel's first turn carries, all of it data the judge reads first: its purpose, what
/// principal left for it, and the instructions Clio drafted (the person's own go in the request,
/// `channels::intro`).
fn start_data(c: &Channel) -> String {
    let mut out = vec![format!("channel «{}»\npurpose: {}", c.name, c.purpose)];
    out.extend(c.notes.iter().map(|n| format!("left by principal: {n}")));
    if c.drafted {
        out.push(format!("instructions you drafted: {}", c.instructions));
    }
    out.join("\n")
}

/// The open proposals she left in channel `key`, by title.
fn proposals(d: &Dirs, key: &str) -> Vec<String> {
    let runs = person_channels::chain(d, key);
    suggestions::open(d)
        .into_iter()
        .filter(|s| runs.iter().any(|(run, _)| *run == s.run))
        .map(|s| s.title)
        .collect()
}

/// What a channel's daily turn carries, as `start_data`: the channel too, how many of hers go in a
/// row, and the proposals she left that the person has not answered.
fn further_data(d: &Dirs, c: &Channel, silent: u8) -> String {
    let mut out = vec![
        start_data(c),
        format!(
            "your turns in a row here with no word of the person, with this one: {} of {MAX_SILENT}",
            silent + 1
        ),
    ];
    out.extend(
        proposals(d, &c.key)
            .iter()
            .map(|p| format!("a proposal of yours still open: {}", fact(p))),
    );
    out.join("\n")
}

/// A line of what the summary is given: one, clean and short.
fn fact(text: &str) -> String {
    clio_brain::pi::round::cap(&sanitize::line(text), FACT_MAX)
}

/// What Clio knows for the summary without looking anything up, as data the judge reads first: what
/// waits for the person, her tasks, what ran by itself since `since` (the last summary; a day, when
/// there was none), the channels and today's wakes. With it, the channels it says are paused.
fn facts(d: &Dirs, now: Now, since: i64) -> (String, Vec<Channel>) {
    let since = if since == 0 {
        now.ms - 86_400_000
    } else {
        since
    };
    let of = |run: &str| {
        person_channels::of_run(d, run).map_or_else(|| MAIN.to_owned(), |(_, name)| name)
    };
    let at = |ms: i64| {
        let s = Now { ms, ..now }.stamp();
        s.split_once(' ')
            .map_or(String::new(), |(_, t)| t.to_owned())
    };
    let days = [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ];
    let day = days[usize::try_from(now.weekday()).unwrap_or(0) % 7];
    let mut out = vec![format!("now: {day} {}", now.stamp())];
    let wrote = |c: &Channel| {
        let ms = chat::said_in(d, &c.key).1;
        Now { ms, ..now }.day() == now.day()
    };
    if person_channels::all(d).iter().any(wrote) {
        out.push("the person already wrote to you today".into());
    }
    let mut list = |title: &str, all: Vec<String>| {
        if all.is_empty() {
            return out.push(format!("{title}: none"));
        }
        out.push(format!("{title} ({}):", all.len()));
        out.extend(all.iter().take(FACTS).map(|l| format!("- {}", fact(l))));
        if all.len() > FACTS {
            out.push(format!("- and {} more", all.len() - FACTS));
        }
    };
    let waiting = pending::waiting(d);
    let line = |p: &clio_toolhost::pending::Pending| {
        format!(
            "{} {} · channel {}",
            pending::label(p),
            pending::what_shown(p),
            of(&p.run)
        )
    };
    list(
        "waits for the person's yes",
        waiting.iter().map(line).collect(),
    );
    let late = clio_toolhost::pending::list(&pending::state(d))
        .iter()
        .filter(|p| p.state == clio_toolhost::pending::State::Expired && p.expires_ms >= since)
        .map(line)
        .collect();
    list(
        "ran out of time with no answer since the last summary",
        late,
    );
    // What a yes would do is above: its task says nothing more.
    let (ready, open): (Vec<_>, Vec<_>) = tasks::open(d)
        .into_iter()
        .filter(|t| t.pending.is_empty())
        .partition(|t| t.state == TaskState::ListoParaTi);
    let line =
        |t: &clio_toolhost::tasks::Task| format!("{} · channel {}", tasks::line(t), t.channel);
    list(
        "tasks ready for the person",
        ready.iter().map(line).collect(),
    );
    list("other open tasks", open.iter().map(line).collect());
    let alone = read_log(d)
        .into_iter()
        .filter(|r| r.at_ms >= since && r.turns > 0)
        .filter(|r| {
            ![AwayWhy::Web, AwayWhy::Brief]
                .iter()
                .any(|w| w.label() == r.why)
        })
        // A turn that had nothing for them is not told here either.
        .filter(|r| !(is_nothing(&r.first_line) && r.outcome.starts_with("done")))
        .map(|r| {
            format!(
                "{} · channel {} · {} · {}",
                at(r.at_ms),
                of(&r.run),
                shown(&r.outcome),
                r.first_line
            )
        })
        .collect();
    list("what you did by yourself since the last summary", alone);
    let all = kept(d);
    let mut paused = Vec::new();
    let mut channels = Vec::new();
    for c in with_purpose(d) {
        let o = own(&all, &c);
        let quiet = silent(d, &c.key, &o) >= MAX_SILENT;
        // Said once: until the person writes there it is no day's work.
        if quiet && o.told {
            continue;
        }
        let state = today(d, &c, &o, now, quiet);
        channels.push(format!("{} · {state} · purpose: {}", c.name, c.purpose));
        if quiet {
            paused.push(c);
        }
    }
    list("channels", channels);
    let wakes = wakes::list(&wakes_dir(d))
        .into_iter()
        .filter(|w| w.state == WakeState::Waiting && Now { ms: w.at_ms, ..now }.day() == now.day())
        .map(|w| format!("{} · {} · channel {}", at(w.at_ms), w.name, of(&w.run)))
        .collect();
    list("wakes you set for today", wakes);
    (out.join("\n"), paused)
}

/// What channel `c` has from Clio today, for the summary (`quiet`: `MAX_SILENT` is reached).
fn today(d: &Dirs, c: &Channel, o: &Own, now: Now, quiet: bool) -> String {
    let waiting = needs_yes(d, &c.key);
    if waiting > 0 {
        return format!("it waits for the person's yes to {waiting} things before you go on");
    }
    if quiet {
        return match proposals(d, &c.key).len() {
            0 => "paused: it waits for the person's answer".into(),
            n => format!("paused: {n} proposals wait for the person's answer"),
        };
    }
    let open = channel_head(d, &c.key).is_some();
    if !open && !o.begun {
        return "you begin it today".into();
    }
    if !open && o.last_ms == 0 {
        return "you could not begin it: it waits for the person's first message".into();
    }
    if o.done && o.day == now.day() {
        return "you had your turn there today".into();
    }
    if chat::left_unread(d, &c.key) {
        return "it waits for the person to read your last message there".into();
    }
    "you go on there another day".into()
}

/// The run itself, in the channel's conversation or its first session, with its events for the page.
fn go(d: &Dirs, key: &str, why: &AwayWhy, data: &str, chain: u8, ask: &'static str) -> Res<Ran> {
    use std::cell::RefCell;
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
        signal_hook::flag::register(sig, turn_mark::LEAVING_BY_SIGNAL.clone())
            .map_err(|e| format!("signals: {e}"))?;
    }
    let cfg = Config::load(d).map(|c| c.away).unwrap_or_default();
    let head = channel_head(d, key);
    let Place {
        run,
        target,
        carried,
    } = place(d, key, head.as_ref())?;
    let first = matches!(target, Target::First { .. });
    let open = || -> Result<Arc<dyn Session>, String> {
        // The page's turn may have begun the session while this one waited its turn.
        if first && channel_head(d, key) != head {
            return Err(OPEN_ELSEWHERE.into());
        }
        LocalSource::new(Arc::new(d.clone()))
            .initiative()
            .open(&target)
            .map(|o| {
                if let Some(lines) = &carried {
                    o.session.carry(lines.clone(), true);
                }
                o.session
            })
    };
    // The page's turn begins with its first event: a run that never starts shows nothing.
    let taken = RefCell::new(None::<chat::Taken>);
    let show = |v: serde_json::Value| {
        let mut t = taken.borrow_mut();
        if t.is_none() {
            *t = chat::begin(d, key, "").ok();
        }
        chat::push(d, key, v);
    };
    let scrub = super::super::debug::scrubber(d);
    let sink = |e: &Event| {
        if let Some(v) = chat::event_of(e, &scrub) {
            show(v);
        }
    };
    let cards = RefCell::new(std::collections::HashSet::<String>::new());
    let acted = |s: &dyn Session| {
        for p in s.waiting() {
            if cards.borrow_mut().insert(p.id.clone()) {
                show(serde_json::json!({"kind": "card", "pending_id": p.id}));
            }
        }
        chat::sign_ins(d, key, &s.sign_ins_due());
    };
    let r = run_with(
        d,
        &run,
        why,
        Some(data),
        ask,
        &Ctx {
            ready: may(d, Some(&run)),
            open: &open,
            max_turns: cfg.max_turns.min(TURNS),
            max: Duration::from_secs(cfg.max_seconds),
            elapsed: &|b: Instant| b.elapsed(),
            grace: GRACE,
            notify: notifier(),
            leaving: &turn_mark::LEAVING_BY_SIGNAL,
            chain: Some(chain),
            sink: Some(&sink),
            turned: None,
            acted: Some(&acted),
            sending: None,
            ordered: false,
            hers: false,
            review: None,
            more: None,
        },
    );
    if let Some(t) = taken.into_inner() {
        let o = r.clone().unwrap_or_else(Outcome::NotRun);
        if o == Outcome::Yielded {
            let text = pick("Clio paró para atenderte", "Clio stopped for you");
            chat::push(d, key, serde_json::json!({"kind": "note", "text": text}));
            let end = serde_json::json!({"kind": "turn_end", "turn": t.turn, "outcome": "yielded"});
            chat::push(d, key, end);
        } else {
            chat::ended(d, key, t, &o);
        }
    }
    let outcome = r?;
    let spoke = spoke(d, &run, &outcome);
    if carried.is_some()
        && let Some((old, _)) = head.filter(|(old, _)| went_on(d, key, old))
    {
        renewed(d, &old);
    }
    if *why == AwayWhy::Brief && spoke {
        let words = pick(
            "Buenos días: tu resumen está listo",
            "Good morning: your summary is ready",
        );
        tell(d, words, false);
    }
    Ok(Ran { outcome, spoke })
}

/// The person is told `words`, fixed ones: on the page (its devices, when none is looked at)
/// wherever their last ones came from, and on the desktop when they came from the terminal. `alone`:
/// nothing else says it on the page, so it shows it with the channel open too.
fn tell(d: &Dirs, words: &str, alone: bool) {
    use clio_toolhost::notify;
    let web = d.data.join("web");
    // Best effort, as `notify`.
    let _ = if alone {
        notify::alert(&web, MAIN, words)
    } else {
        notify::leave(&web, MAIN, words)
    };
    if !notify::on_page(&web, MAIN)
        && let Some(p) = notifier()
    {
        let _ = notify::show(&p, &notify_env(), words);
    }
}

/// Whether Clio said anything in the run of `run` that just ended so.
fn spoke(d: &Dirs, run: &str, outcome: &Outcome) -> bool {
    matches!(
        outcome,
        Outcome::Done
            | Outcome::Left(_)
            | Outcome::Stopped(_)
            | Outcome::Yielded
            | Outcome::Failed(_)
    ) && read_log(d)
        .last()
        .is_some_and(|x| x.run == run && !x.first_line.is_empty())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
