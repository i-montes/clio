//! What Clio spends: one line per model message in `<data>/host/spend/YYYY-MM.jsonl` (the UTC
//! month), and its sum by day, by who spent it and by model. Two figures, never mixed: the
//! `value` of the tokens at the provider's API price, and what was `paid` (nothing on a flat-rate
//! plan). The caps count only what was paid. The prices are the ones Pi ships for each provider.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::pi::rpc::Usage;
use crate::pi::{private_dir, text};

/// Where Pi's install keeps the price list of each provider.
const LISTS: &str = "node_modules/@earendil-works/pi-ai/dist/providers/data";
/// The most of a model's name a line keeps: it comes from Pi.
const MAX_MODEL: usize = 80;
const DAY_SECS: i64 = 86_400;

/// Micro-USD per million tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Rates {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

impl Rates {
    /// From Pi's dollars per million; `None` when one is missing.
    fn from_value(v: &Value) -> Option<Self> {
        let n = |k: &str| Some((v[k].as_f64()?.max(0.0) * 1e6).round() as u64);
        Some(Self {
            input: n("input")?,
            output: n("output")?,
            cache_read: n("cacheRead")?,
            cache_write: n("cacheWrite")?,
        })
    }
}

/// The prices of one provider's models.
#[derive(Debug, Clone, Default)]
pub struct Prices {
    /// The base rates, and the ones over so many tokens in.
    models: HashMap<String, (Rates, Vec<(u64, Rates)>)>,
    /// The person's own price, in and out (`model.price_*_micro_per_mtok`); (0, 0): none.
    own: (u64, u64),
    /// Every cache write lasts an hour, which costs twice the input.
    long_writes: bool,
}

impl Prices {
    /// The list of `pi_provider` in Pi's install; no prices when it cannot be read.
    pub fn load(pi_dir: &Path, pi_provider: &str, own: (u64, u64)) -> Self {
        // The bridge says every price is 0 (a subscription) and Claude Code writes 1 h caches.
        let long_writes = pi_provider == "claude-bridge";
        let list = if long_writes {
            "anthropic"
        } else {
            pi_provider
        };
        let v: Value = std::fs::read(pi_dir.join(LISTS).join(format!("{list}.json")))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut models = HashMap::new();
        for (key, m) in v
            .as_object()
            .into_iter()
            .flat_map(|apis| apis.values())
            .filter_map(Value::as_object)
            .flatten()
        {
            let (Some(id), Some(base)) = (key.strip_prefix("chat:"), Rates::from_value(&m["cost"]))
            else {
                continue;
            };
            let tiers = m["cost"]["tiers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| Some((t["inputTokensAbove"].as_u64()?, Rates::from_value(t)?)))
                .collect();
            models.insert(id.to_owned(), (base, tiers));
        }
        Self {
            models,
            own,
            long_writes,
        }
    }

    /// What the tokens of `u` are worth, in micro-USD rounded up, as Pi's `calculateCost` counts
    /// them. `None`: no price is known for `model` (one listed at 0 is worth 0). The person's own
    /// price wins; the cache, which it says nothing of, keeps the list's.
    pub fn value_micro(&self, model: &str, u: &Usage) -> Option<u64> {
        if unused(u) {
            return Some(0);
        }
        let seen = u
            .input
            .saturating_add(u.cache_read)
            .saturating_add(u.cache_write);
        let listed = self.models.get(model).map(|(base, tiers)| {
            tiers
                .iter()
                .filter(|(above, _)| seen > *above)
                .max_by_key(|(above, _)| *above)
                .map_or(*base, |(_, r)| *r)
        });
        let mut r = if self.own == (0, 0) {
            listed?
        } else {
            Rates {
                input: self.own.0,
                output: self.own.1,
                ..listed.unwrap_or_default()
            }
        };
        if self.long_writes {
            r.cache_write = r.input.saturating_mul(2);
        }
        let micro = [
            (u.input, r.input),
            (u.output, r.output),
            (u.cache_read, r.cache_read),
            (u.cache_write, r.cache_write),
        ]
        .into_iter()
        .fold(0u128, |sum, (tokens, rate)| {
            sum.saturating_add(u128::from(tokens) * u128::from(rate))
        });
        Some(u64::try_from(micro.div_ceil(1_000_000)).unwrap_or(u64::MAX))
    }
}

/// No tokens at all: a call that failed before using anything, or a message that just began.
fn unused(u: &Usage) -> bool {
    [u.input, u.output, u.cache_read, u.cache_write] == [0; 4]
}

/// One line of the register. `value` and `paid` are `null` when the price is not known.
#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    at: i64,
    src: String,
    run: String,
    provider: String,
    model: String,
    #[serde(rename = "in")]
    input: u64,
    out: u64,
    cr: u64,
    cw: u64,
    value: Option<u64>,
    paid: Option<u64>,
}

/// The register's folder in Clio's data folder.
pub fn dir(data: &Path) -> PathBuf {
    data.join("host/spend")
}

/// Who writes in the register: a session, a review, a subagent or a single call.
#[derive(Debug, Clone)]
pub struct Ledger {
    /// The register's folder ([`dir`]).
    pub dir: PathBuf,
    pub src: &'static str,
    pub run: String,
    /// The connector's provider id.
    pub provider: String,
    /// The model of a message that does not name its own.
    pub model: String,
    pub prices: Prices,
    /// A flat-rate plan (`Connector::flat_rate`): nothing more is paid.
    pub flat: bool,
}

impl Ledger {
    /// The model a message names, or the session's.
    fn named<'a>(&'a self, model: Option<&'a str>) -> &'a str {
        model.filter(|m| !m.is_empty()).unwrap_or(&self.model)
    }

    /// Puts in `u` what its tokens are worth here, in place of the cost Pi says.
    pub fn price(&self, model: Option<&str>, u: &mut Usage) {
        let value = self.prices.value_micro(self.named(model), u);
        u.cost = value.unwrap_or(0) as f64 / 1e6;
        (u.plan, u.unpriced) = (self.flat, value.is_none());
    }

    /// What a whole session used and is worth, from its entries, as Pi's `getSessionStats` adds
    /// them up: the messages, the compactions, the branch summaries and Pi's own calls.
    /// shortcut: at the prices of the connector in use now; the messages of a session that came
    /// from another one count as having no price when this one's list lacks their model.
    pub fn session(&self, entries: &[Value]) -> Usage {
        let mut all = Usage::default();
        for e in entries {
            let m = if e["type"] == "message" {
                &e["message"]
            } else {
                e
            };
            if let Some(mut u) = Usage::from_value(&m["usage"]) {
                self.price(m["model"].as_str(), &mut u);
                all.add(&u);
            }
        }
        all
    }

    /// Writes one model message and says what was paid for it; `None`: not known. Best effort, as
    /// `DayBudget::save`: a line that cannot be written stops nothing.
    pub fn record(&self, at_ms: i64, model: Option<&str>, usage: Option<&Usage>) -> Option<u64> {
        if usage.is_some_and(unused) {
            return Some(0);
        }
        let u = usage.copied().unwrap_or_default();
        let model = self.named(model);
        let value = usage.and_then(|u| self.prices.value_micro(model, u));
        let paid = if self.flat { Some(0) } else { value };
        let _ = self.write(&Entry {
            at: at_ms,
            src: self.src.into(),
            run: self.run.clone(),
            provider: self.provider.clone(),
            model: text::line(model, MAX_MODEL),
            input: u.input,
            out: u.output,
            cr: u.cache_read,
            cw: u.cache_write,
            value,
            paid,
        });
        paid
    }

    /// One `write` on a file opened to append: other processes write here at the same time, with
    /// no lock.
    fn write(&self, e: &Entry) -> std::io::Result<()> {
        let mut line = serde_json::to_vec(e)?;
        line.push(b'\n');
        private_dir(&self.dir).map_err(|e| std::io::Error::other(e.to_string()))?;
        let month = &clio_core::utc_stamp(e.at.div_euclid(1000))[..7];
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(self.dir.join(format!("{month}.jsonl")))?
            .write_all(&line)
    }
}

/// The register's lines from the file of month `first` on.
fn entries(dir: &Path, first: &str) -> impl Iterator<Item = Entry> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(move |f| {
            f.file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".jsonl"))
                .is_some_and(|m| m >= first)
        })
        .flat_map(|f| {
            // By bytes: a broken line, even one that is not text, is only that line.
            std::fs::read(f.path())
                .unwrap_or_default()
                .split(|b| *b == b'\n')
                .filter_map(|l| serde_json::from_slice(l).ok())
                .collect::<Vec<Entry>>()
        })
}

/// What the runs `ids` spent, over the whole register.
pub fn of_runs(dir: &Path, ids: &[String]) -> Total {
    let mut all = Total::default();
    for e in entries(dir, "").filter(|e| ids.contains(&e.run)) {
        all.add(&e);
    }
    all
}

/// The sum of some lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Total {
    pub messages: u64,
    /// How many of them have no known price: their tokens count, `value_micro_usd` lacks them.
    pub unpriced_messages: u64,
    pub value_micro_usd: u64,
    pub paid_micro_usd: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl Total {
    /// The same as a session's, for the screens that show both.
    pub fn usage(&self) -> Usage {
        Usage {
            input: self.input_tokens,
            output: self.output_tokens,
            cache_read: self.cache_read_tokens,
            cache_write: self.cache_write_tokens,
            cost: self.value_micro_usd as f64 / 1e6,
            plan: self.value_micro_usd > self.paid_micro_usd,
            unpriced: self.unpriced_messages > 0,
            ..Usage::default()
        }
    }

    fn add(&mut self, e: &Entry) {
        for (sum, n) in [
            (&mut self.messages, 1),
            (&mut self.unpriced_messages, u64::from(e.value.is_none())),
            (&mut self.value_micro_usd, e.value.unwrap_or(0)),
            (&mut self.paid_micro_usd, e.paid.unwrap_or(0)),
            (&mut self.input_tokens, e.input),
            (&mut self.output_tokens, e.out),
            (&mut self.cache_read_tokens, e.cr),
            (&mut self.cache_write_tokens, e.cw),
        ] {
            *sum = sum.saturating_add(n);
        }
    }
}

/// What was spent, in local days.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub today: Total,
    /// Today and the six days before.
    pub last_7_days: Total,
    /// This calendar month.
    pub month: Total,
    /// The first day `by_source` and `by_model` count.
    pub since: String,
    pub by_source: BTreeMap<String, Total>,
    pub by_model: BTreeMap<String, Total>,
    /// The last days, oldest first; a day with nothing is not here.
    pub days: BTreeMap<String, Total>,
}

impl Summary {
    /// The register in `dir` at `now_ms`, on a clock `offset` seconds from UTC. `last`: how many
    /// days the splits and `days` count; without it, this month and the last 30.
    /// shortcut: one offset for every line, so the hour next to midnight of the days before a
    /// clock change may count a day off; read each day's offset if that ever matters.
    pub fn read(dir: &Path, now_ms: i64, offset: i64, last: Option<u32>) -> Self {
        let day = |ms: i64| (ms.div_euclid(1000) + offset).div_euclid(DAY_SECS);
        let date = |day: i64| clio_core::utc_stamp(day * DAY_SECS)[..10].to_owned();
        let today = day(now_ms);
        let back = |days: u32| today + 1 - i64::from(days.max(1));
        let month = today + 1 - date(today)[8..].parse::<i64>().unwrap_or(1);
        let since = last.map_or(month, back);
        let listed = back(last.unwrap_or(30));
        let first = since.min(listed).min(month).min(back(7));
        let first_file = clio_core::utc_stamp(first * DAY_SECS - offset)[..7].to_owned();
        let mut s = Self {
            since: date(since),
            ..Self::default()
        };
        for e in entries(dir, &first_file) {
            let d = day(e.at);
            if d > today {
                continue;
            }
            for (from, total) in [
                (today, &mut s.today),
                (back(7), &mut s.last_7_days),
                (month, &mut s.month),
            ] {
                if d >= from {
                    total.add(&e);
                }
            }
            if d >= since {
                s.by_source.entry(e.src.clone()).or_default().add(&e);
                s.by_model.entry(e.model.clone()).or_default().add(&e);
            }
            if d >= listed {
                s.days.entry(date(d)).or_default().add(&e);
            }
        }
        s
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use super::*;

    /// A Pi install in `t` with the price list of two providers.
    pub(crate) fn pi_in(t: &Path) -> PathBuf {
        let lists = t.join("pi").join(LISTS);
        std::fs::create_dir_all(&lists).unwrap();
        std::fs::write(
            lists.join("anthropic.json"),
            r#"{"anthropic-messages": {
              "chat:claude-opus-5-6": {"cost": {"input": 4, "output": 20, "cacheRead": 0.2, "cacheWrite": 5}},
              "chat:claude-haiku-5-5": {"cost": {"input": 0.1, "output": 0.5, "cacheRead": 0.01, "cacheWrite": 0.125,
                "tiers": [{"inputTokensAbove": 100000, "input": 0.5, "output": 2.5, "cacheRead": 0.05, "cacheWrite": 0.625}]}},
              "chat:gratis": {"cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}},
              "chat:roto": {"cost": {"input": "x"}},
              "image:dibujo": {"cost": {"input": 1, "output": 1, "cacheRead": 1, "cacheWrite": 1}}}}"#,
        )
        .unwrap();
        t.join("pi")
    }

    pub(crate) fn ledger(t: &Path, flat: bool) -> Ledger {
        Ledger {
            dir: dir(t),
            src: "chat",
            run: "r1".into(),
            provider: "anthropic".into(),
            model: "claude-opus-5-6".into(),
            prices: Prices::load(&pi_in(t), "anthropic", (0, 0)),
            flat,
        }
    }

    fn used(input: u64, output: u64, cache_read: u64, cache_write: u64) -> Usage {
        Usage {
            input,
            output,
            cache_read,
            cache_write,
            ..Usage::default()
        }
    }

    #[test]
    fn a_message_is_worth_its_tokens_at_the_lists_price() {
        let t = tempfile::tempdir().unwrap();
        let pi = pi_in(t.path());
        let opus = used(2, 565, 1_000, 63_095);
        // The bridge writes caches of an hour: twice the input ($8), not the list's $5.
        let bridge = Prices::load(&pi, "claude-bridge", (0, 0));
        assert_eq!(
            bridge.value_micro("claude-opus-5-6", &opus),
            Some(2 * 4 + 565 * 20 + 200 + 63_095 * 8)
        );
        let api = Prices::load(&pi, "anthropic", (0, 0));
        assert_eq!(
            api.value_micro("claude-opus-5-6", &opus),
            Some(2 * 4 + 565 * 20 + 200 + 63_095 * 5)
        );
        // A real one: Claude Code says list price $0.1466308 for these.
        assert_eq!(
            bridge.value_micro("claude-opus-5-6", &used(6, 2_588, 53_034, 10_530)),
            Some(146_631)
        );
        // The tier is chosen by all the tokens in, and only over its threshold.
        let haiku = |u| api.value_micro("claude-haiku-5-5", &u);
        assert_eq!(haiku(used(100_000, 1_000, 0, 0)), Some(10_000 + 500));
        assert_eq!(haiku(used(1, 1_000, 100_000, 0)), Some(1 + 2_500 + 5_000));
        // Rounded up; free is 0 and unknown is not.
        assert_eq!(haiku(used(1, 0, 0, 0)), Some(1));
        assert_eq!(api.value_micro("gratis", &opus), Some(0));
        for unknown in ["claude-otro", "roto", "dibujo", ""] {
            assert_eq!(api.value_micro(unknown, &opus), None, "{unknown}");
        }
        assert_eq!(
            Prices::load(&pi, "no-hay", (0, 0)).value_micro("claude-opus-5-6", &opus),
            None
        );
        // The person's own price wins, for a model in the list or not; the cache keeps the list's.
        let own = Prices::load(&pi, "anthropic", (1_000_000, 2_000_000));
        let u = used(10, 10, 1_000, 0);
        assert_eq!(own.value_micro("claude-opus-5-6", &u), Some(10 + 20 + 200));
        assert_eq!(own.value_micro("claude-otro", &u), Some(30));
        // Pi's counters are not trusted.
        let huge = used(u64::MAX, u64::MAX, u64::MAX, u64::MAX);
        assert_eq!(api.value_micro("claude-opus-5-6", &huge), Some(u64::MAX));
    }

    // A reopened session says what it is worth, not the $0 Pi adds up: every entry Pi counts, once.
    #[test]
    fn a_session_is_worth_what_its_entries_are() {
        use serde_json::json;
        let t = tempfile::tempdir().unwrap();
        let l = ledger(t.path(), true);
        let usage = |output: u64| json!({"input": 1, "output": output, "cost": {"total": 0}});
        let mut entries = vec![
            json!({"type": "message", "message": {"role": "user", "content": "hola"}}),
            json!({"type": "message", "message": {"role": "assistant", "model": "claude-opus-5-6", "usage": usage(100)}}),
            // It names no model: the session's.
            json!({"type": "compaction", "summary": "s", "usage": usage(10)}),
            // A call that failed, whatever its model.
            json!({"type": "message", "message": {"role": "assistant", "model": "otro", "usage": {}}}),
        ];
        let u = l.session(&entries);
        assert_eq!((u.input, u.output), (2, 110));
        // In micro-USD, as every screen rounds it.
        let micro = |u: &Usage| (u.cost * 1e6).round();
        assert_eq!((micro(&u), u.plan, u.unpriced), (2_208.0, true, false));
        entries.push(json!({"type": "message", "message": {"role": "assistant", "model": "otro", "usage": usage(5)}}));
        let more = l.session(&entries);
        assert!(more.unpriced && micro(&more) == micro(&u) && more.output == 115);
        assert!(!l.dir.exists(), "reading a session writes nothing");
    }

    // The lists Clio reads are Pi's: a Pi that moves them must fail here, not show no prices.
    #[test]
    fn the_pinned_pi_has_the_lists_clio_reads() {
        let pi = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../adapters/pi");
        if crate::pi::install::installed_version(&pi).is_none() {
            assert!(
                std::env::var("CLIO_REQUIRE_PI").as_deref() != Ok("1"),
                "CLIO_REQUIRE_PI=1 and Pi is not installed"
            );
            return;
        }
        for c in &crate::connector::CONNECTORS {
            let p = Prices::load(&pi, c.pi_provider, (0, 0));
            assert!(
                p.value_micro(c.default_model, &used(1_000, 1_000, 0, 0))
                    .is_some_and(|v| v > 0),
                "{}: no price for {}",
                c.name,
                c.default_model
            );
        }
    }

    #[test]
    fn a_line_says_what_was_used_and_only_a_key_pays_for_it() {
        let t = tempfile::tempdir().unwrap();
        let u = used(2, 565, 0, 63_095);
        let value = 2 * 4 + 565 * 20 + 63_095 * 5;
        let at = 1_797_000_000_000;
        let (flat, key) = (ledger(t.path(), true), ledger(t.path(), false));
        assert_eq!(flat.record(at, None, Some(&u)), Some(0));
        assert_eq!(
            key.record(at, Some("claude-opus-5-6"), Some(&u)),
            Some(value)
        );
        // Not known is not 0, but on a plan nothing more is paid whatever it is.
        let odd = format!("\u{1b}[31m{}", "x".repeat(10_000));
        assert_eq!(key.record(at, Some(&odd), Some(&u)), None);
        assert_eq!(key.record(at, None, None), None);
        assert_eq!(flat.record(at, Some("otro"), None), Some(0));
        // A failed call used nothing: no line.
        assert_eq!(key.record(at, None, Some(&Usage::default())), Some(0));

        let file = dir(t.path()).join("2026-12.jsonl");
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5);
        assert_eq!(
            lines[0],
            format!(
                r#"{{"at":{at},"src":"chat","run":"r1","provider":"anthropic","model":"claude-opus-5-6","in":2,"out":565,"cr":0,"cw":63095,"value":{value},"paid":0}}"#
            )
        );
        assert!(
            lines[2].len() < 400 && !lines[2].contains("u001b"),
            "{}",
            lines[2]
        );
        assert!(
            lines[2].ends_with(r#""value":null,"paid":null}"#),
            "{}",
            lines[2]
        );
        let mode = |p: &Path| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777
        };
        assert_eq!((mode(&file), mode(&dir(t.path()))), (0o600, 0o700));
        let s = Summary::read(&dir(t.path()), at, 0, None);
        assert_eq!((s.month.messages, s.month.unpriced_messages), (5, 3));
        assert_eq!(
            (s.month.value_micro_usd, s.month.paid_micro_usd),
            (2 * value, value)
        );
    }

    #[test]
    fn two_writers_at_once_leave_every_line_whole() {
        let t = tempfile::tempdir().unwrap();
        let l = ledger(t.path(), false);
        std::thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| {
                    for _ in 0..500 {
                        l.record(0, Some(&"m".repeat(200)), Some(&used(1, 1, 1, 1)));
                    }
                });
            }
        });
        let text = std::fs::read_to_string(l.dir.join("1970-01.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 1_000);
        assert!(
            text.lines()
                .all(|l| serde_json::from_str::<Entry>(l).is_ok())
        );
    }

    // The days are the person's: midnight and the month turn on their clock, though the files
    // turn on UTC's.
    #[test]
    fn the_summary_counts_local_days_and_skips_a_broken_line() {
        let t = tempfile::tempdir().unwrap();
        let l = ledger(t.path(), true);
        const H: i64 = 3_600_000;
        // 2027-01-01 00:00 in Bogotá (UTC-5) is 05:00 UTC.
        let new_year = 1_798_761_600_000 + 5 * H;
        let one = used(1, 0, 0, 0);
        for at in [
            new_year,
            new_year - 1,
            new_year - 6 * 24 * H,
            new_year - 6 * 24 * H - 1,
            new_year - 40 * 24 * H,
            // A clock that was ahead: not today yet.
            new_year + 24 * H,
        ] {
            l.record(at, None, Some(&one));
        }
        let dec = l.dir.join("2026-12.jsonl");
        let mut bytes = std::fs::read(&dec).unwrap();
        bytes.extend_from_slice(b"{\"at\":17\xff\n[]\n\n");
        std::fs::write(&dec, bytes).unwrap();

        let read = |last| Summary::read(&l.dir, new_year + H, -5 * 3600, last);
        let s = read(None);
        assert_eq!(
            (s.today.messages, s.last_7_days.messages, s.month.messages),
            (1, 3, 1)
        );
        assert_eq!(s.since, "2027-01-01");
        assert_eq!(s.by_source["chat"], s.month);
        assert_eq!(s.by_model["claude-opus-5-6"], s.month);
        assert_eq!(
            s.days.keys().collect::<Vec<_>>(),
            ["2026-12-25", "2026-12-26", "2026-12-31", "2027-01-01"]
        );
        let s = read(Some(2));
        assert_eq!((s.since.as_str(), s.days.len()), ("2026-12-31", 2));
        assert_eq!(s.by_source["chat"].messages, 2);
        assert_eq!(read(Some(u32::MAX)).by_source["chat"].messages, 5);
        assert_eq!(
            Summary::read(&t.path().join("no"), 0, 0, None).month,
            Total::default()
        );
    }
}
