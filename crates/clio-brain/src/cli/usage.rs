//! What a run used (tokens, cost, steps, time) and what was in the model's context. The numbers
//! come from the agent's events; they are kept in `usage.json` inside the run folder so the
//! screens can show them for a run that is already over. Money is integer micro-USD everywhere;
//! the helpers here turn the numbers into short Spanish text.

use std::collections::BTreeMap;
use std::path::Path;

use clio_brain::agent::{CallUsage, ContextReport, Event};
use clio_brain::connector::by_provider;
use clio_brain::models::Catalog;
use clio_brain::pi::PiPaths;
use clio_brain::pi::install::pinned_version;
use clio_brain::pi::rpc::Usage;
use clio_brain::spend::{self, Ledger, Prices, Summary, Total};
use serde::{Deserialize, Serialize};

use super::home::{Config, Dirs, ModelCfg};
use super::runs::{RunSummary, read_json};
use super::setup::text::Lang;
use super::words::{lang, pick};
use super::{Args, Res, now_ms};
use crate::tr;

/// The context window used when the catalog does not know the model.
pub const DEFAULT_WINDOW: u64 = 128_000;

/// The catalog that ships with the repository: it knows the default model.
const BUILTIN_CATALOG: &str = include_str!("../../catalog.example.json");

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunLimits {
    pub max_steps: u32,
    pub max_seconds: u64,
    pub max_cost_micro: u64,
}

impl RunLimits {
    pub fn of(c: &Config) -> Self {
        Self {
            max_steps: c.limits.max_steps,
            max_seconds: c.limits.max_seconds,
            max_cost_micro: c.limits.max_cost_micro_usd,
        }
    }
}

/// Saved as `usage.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunUsage {
    pub window: u64,
    pub window_known: bool,
    pub limits: RunLimits,
    pub calls: Vec<CallUsage>,
    /// The context as it was before the last model call.
    pub context: Option<ContextReport>,
}

impl RunUsage {
    pub fn new(window: u64, window_known: bool, limits: RunLimits) -> Self {
        Self {
            window,
            window_known,
            limits,
            ..Self::default()
        }
    }

    /// Keeps what the numbers need from an agent event.
    pub fn record(&mut self, e: &Event) {
        match e {
            Event::Usage(u) => self.calls.push(*u),
            Event::Context(c) => self.context = Some(c.clone()),
            _ => {}
        }
    }

    /// What its calls used, and what that is worth.
    pub fn totals(&self) -> Usage {
        let mut all = Usage::default();
        for c in &self.calls {
            all.add(&of_call(c));
        }
        all
    }

    /// What its calls count against the caps, in micro-USD.
    pub fn counted(&self) -> u64 {
        self.calls
            .iter()
            .fold(0, |sum, c| sum.saturating_add(c.cost_micro))
    }

    pub fn load(run_dir: &Path) -> Self {
        read_json(&run_dir.join("usage.json")).unwrap_or_default()
    }
}

/// One call's tokens and what they are worth; without the register's price, at the configured one.
pub fn of_call(c: &CallUsage) -> Usage {
    let micro = c.value_micro.unwrap_or(c.cost_micro);
    Usage {
        input: c.input_tokens.into(),
        output: c.output_tokens.into(),
        cost: micro as f64 / 1e6,
        plan: c.plan,
        unpriced: c.value_micro.is_none() && micro == 0,
        ..Usage::default()
    }
}

/// Everything the status bar and the usage screen need, from a live run or a finished one.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Snapshot {
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// What it is worth: only its cost and the marks of that are read ([`worth`]).
    pub spent: Usage,
    /// What counts against `limits.max_cost_micro`.
    pub counted_micro: u64,
    pub steps: u32,
    pub secs: u64,
    pub limits: RunLimits,
    /// Approximate tokens in the context; `None` when it was not recorded (an older run).
    pub ctx: Option<u64>,
    pub window: u64,
    pub window_known: bool,
    /// The session read external content (files, test output).
    pub tainted: bool,
}

impl Snapshot {
    /// A percentage of the window, 0 when there is no window.
    pub fn ctx_percent(&self) -> Option<u64> {
        self.ctx.map(|c| percent(c, self.window))
    }

    /// A finished run: the summary has the totals; `usage` the context and the limits it ran with.
    /// `fallback` is used for what an older run did not record.
    pub fn of_summary(s: &RunSummary, usage: &RunUsage, fallback: (u64, bool, RunLimits)) -> Self {
        let (window, window_known, limits) = if usage.window > 0 {
            (usage.window, usage.window_known, usage.limits)
        } else {
            fallback
        };
        Self {
            tokens_in: s.input_tokens,
            tokens_out: s.output_tokens,
            // Older than `usage.json`: only the summary says what it cost.
            spent: if usage.calls.is_empty() {
                of_call(&CallUsage {
                    cost_micro: s.cost_micro,
                    ..CallUsage::default()
                })
            } else {
                usage.totals()
            },
            counted_micro: s.cost_micro,
            steps: s.steps,
            secs: u64::try_from(s.elapsed_ms).unwrap_or(0) / 1000,
            limits,
            ctx: usage.context.as_ref().map(ContextReport::total),
            window,
            window_known,
            tainted: s.tainted,
        }
    }
}

pub fn percent(part: u64, whole: u64) -> u64 {
    if whole == 0 {
        0
    } else {
        u64::try_from(u128::from(part) * 100 / u128::from(whole)).unwrap_or(u64::MAX)
    }
}

/// The context window of a model: from `CLIO_CATALOG` or `<config>/catalog.json` if the person
/// has one, else from the catalog that ships with the repository; `(DEFAULT_WINDOW, false)` when
/// the model is not in it.
pub fn window_for(dirs: &Dirs, provider: &str, model: &str) -> (u64, bool) {
    window_in(&catalog_text(dirs), provider, model)
}

fn catalog_text(dirs: &Dirs) -> String {
    let path = std::env::var_os("CLIO_CATALOG")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| dirs.config.join("catalog.json"));
    std::fs::read_to_string(path).unwrap_or_else(|_| BUILTIN_CATALOG.to_owned())
}

/// The models the catalog knows for a connector (its provider id), in its order.
pub fn catalog_models(dirs: &Dirs, provider: &str) -> Vec<String> {
    Catalog::from_json(&catalog_text(dirs)).map_or_else(
        |_| Vec::new(),
        |c| {
            let mut v: Vec<String> = Vec::new();
            for m in c.models.iter().filter(|m| m.provider == provider) {
                if !v.contains(&m.id) {
                    v.push(m.id.clone());
                }
            }
            v
        },
    )
}

/// Pi's last list of models per connector (its provider id), kept in Clio's data folder: a
/// chat that has not started has no Pi to ask.
fn pi_models_file(dirs: &Dirs) -> std::path::PathBuf {
    dirs.data.join("pi-models.json")
}

/// The models Pi offered the last time a session of `provider` started; `None` before the first.
pub fn pi_models(dirs: &Dirs, provider: &str) -> Option<Vec<String>> {
    let all: std::collections::BTreeMap<String, Vec<String>> =
        serde_json::from_str(&std::fs::read_to_string(pi_models_file(dirs)).ok()?).ok()?;
    all.get(provider).filter(|v| !v.is_empty()).cloned()
}

/// Keeps what Pi just offered for `provider` (private). Best effort: a list not kept only
/// means the picker shows an older one, or the catalog.
pub fn save_pi_models(dirs: &Dirs, provider: &str, models: &[String]) {
    if models.is_empty() {
        return;
    }
    let file = pi_models_file(dirs);
    let mut all: std::collections::BTreeMap<String, Vec<String>> = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if all.get(provider).is_some_and(|v| v == models) {
        return;
    }
    all.insert(provider.to_owned(), models.to_vec());
    if let Ok(text) = serde_json::to_string_pretty(&all) {
        let _ = super::mkdir_private(&dirs.data)
            .and_then(|()| super::write_private(&file, text.as_bytes()));
    }
}

/// The ids of `get_available_models` that belong to `pi_provider`: the ones this session can
/// run (its key and its network exit are the only ones the jail has), in Pi's order.
pub fn pi_models_of(answer: &serde_json::Value, pi_provider: &str) -> Vec<String> {
    answer["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["provider"] == pi_provider)
        .filter_map(|m| m["id"].as_str().map(str::to_owned))
        .collect()
}

pub fn window_in(catalog: &str, provider: &str, model: &str) -> (u64, bool) {
    Catalog::from_json(catalog)
        .ok()
        .and_then(|c| {
            c.models
                .iter()
                .find(|m| m.provider == provider && m.id == model)
                .map(|m| u64::from(m.context_window))
        })
        .filter(|w| *w > 0)
        .map_or((DEFAULT_WINDOW, false), |w| (w, true))
}

// ---------------------------------------------------------------- the register

/// What `src` (run `run`) writes its messages with: the connector's prices and its kind of plan.
pub fn ledger(data: &Path, m: &ModelCfg, src: &'static str, run: &str) -> Ledger {
    let c = by_provider(&m.provider);
    let pi = PiPaths::under_data(data).install_dir(&pinned_version().unwrap_or_default());
    Ledger {
        dir: spend::dir(data),
        src,
        run: run.into(),
        provider: m.provider.clone(),
        model: m.model.clone(),
        prices: Prices::load(&pi, c.map_or("", |c| c.pi_provider), m.own_price()),
        flat: c.is_some_and(|c| c.flat_rate),
    }
}

/// What was spent up to `now`, in this machine's local days (`Summary::read`).
pub fn spent(dirs: &Dirs, now: i64, last: Option<u32>) -> Summary {
    let offset = clio_toolhost::services::local_offset(now);
    Summary::read(&spend::dir(&dirs.data), now, offset, last)
}

/// `clio usage [--days N] [--json]`.
pub fn cmd(dirs: &Dirs, mut args: Args) -> Res<()> {
    let json = args.flag("--json");
    let last = match args.value("--days")? {
        None => None,
        Some(n) => match n.parse::<u32>() {
            Ok(n) if n > 0 => Some(n),
            _ => return Err("--days: a number of days, 1 or more".into()),
        },
    };
    if !args.rest()?.is_empty() {
        return Err("usage: clio usage [--days N] [--json]".into());
    }
    let s = spent(dirs, now_ms(), last);
    if json {
        println!("{}", serde_json::to_string(&s).map_err(|e| e.to_string())?);
        return Ok(());
    }
    let lines = spend_lines(&s, last);
    if lines.is_empty() {
        println!("{}", pick("todavía no hay gastos", "nothing spent yet"));
    }
    for l in lines {
        println!("{l}");
    }
    Ok(())
}

/// `$1.25 · pagado $0.40 · 2 mensajes sin precio`: never `$0` for a price that is not known.
fn money(t: &Total) -> String {
    let n = t.unpriced_messages;
    let mut out = Vec::new();
    if t.value_micro_usd > 0 || n == 0 {
        out.push(usd(t.value_micro_usd));
    }
    if t.paid_micro_usd > 0 {
        out.push(tr!("pagado {}", "paid {}", usd(t.paid_micro_usd)));
    }
    if n == 1 {
        out.push(pick("1 mensaje sin precio", "1 message with no price").into());
    } else if n > 1 {
        out.push(tr!("{n} mensajes sin precio", "{n} messages with no price"));
    }
    out.join(" · ")
}

/// The register for the person, in `/usage` and `clio usage`: today, 7 days and this month, then
/// who spent it and on which model, this month or the `last` days (each day's too). Nothing
/// while nothing was spent.
pub fn spend_lines(s: &Summary, last: Option<u32>) -> Vec<String> {
    let rows = [
        (pick("hoy", "today"), &s.today),
        (pick("7 días", "7 days"), &s.last_7_days),
        (pick("este mes", "this month"), &s.month),
    ];
    if rows.iter().all(|(_, t)| t.messages == 0) && s.days.is_empty() {
        return Vec::new();
    }
    // At most 70 columns: what the chat's box holds.
    let row = |name: &str, [value, input, output, read, written]: [&str; 5]| {
        format!("{name:<14}{value:>9}{input:>9}{output:>8}{read:>13}{written:>15}")
    };
    let mut out = vec![row(
        "",
        if lang() == Lang::Es {
            ["valor", "entrada", "salida", "caché leída", "caché escrita"]
        } else {
            ["value", "input", "output", "cache read", "cache written"]
        },
    )];
    out.extend(rows.iter().map(|(name, t)| {
        let value = if t.value_micro_usd == 0 && t.unpriced_messages > 0 {
            "?".into()
        } else {
            usd(t.value_micro_usd)
        };
        row(
            name,
            [
                &value,
                &tokens(t.input_tokens),
                &tokens(t.output_tokens),
                &tokens(t.cache_read_tokens),
                &tokens(t.cache_write_tokens),
            ],
        )
    }));
    // One line for the three, of those that have any.
    let mut each = |title: &str, of: &dyn Fn(&Total) -> u64, show: &dyn Fn(u64) -> String| {
        let some: Vec<String> = rows
            .iter()
            .filter(|(_, t)| of(t) > 0)
            .map(|(name, t)| format!("{name} {}", show(of(t))))
            .collect();
        if !some.is_empty() {
            out.push(format!("{title}: {}", some.join(" · ")));
        }
    };
    each(pick("pagado", "paid"), &|t| t.paid_micro_usd, &usd);
    each(
        pick("mensajes sin precio", "messages with no price"),
        &|t| t.unpriced_messages,
        &|n| n.to_string(),
    );
    // What was not paid, said once.
    if rows
        .iter()
        .any(|(_, t)| t.value_micro_usd > t.paid_micro_usd)
    {
        out.push(plan_note().into());
    }
    let when = match last {
        None => pick("este mes", "this month").to_owned(),
        Some(1) => pick("hoy", "today").to_owned(),
        Some(n) => tr!("últimos {n} días", "last {n} days"),
    };
    let mut split = |title: &str, rows: Vec<(&str, &Total)>| {
        let wide = rows.iter().map(|(n, _)| n.chars().count() + 2).max();
        let Some(wide) = wide.map(|w| w.max(14)) else {
            return;
        };
        out.push(String::new());
        out.push(format!("{when}, {title}:"));
        out.extend(
            rows.iter()
                .map(|(name, t)| format!("{name:<wide$}{}", money(t))),
        );
    };
    let dearest = |m| {
        let mut v = named(m);
        v.sort_by_key(|(_, t)| std::cmp::Reverse(t.value_micro_usd));
        v
    };
    let mut sources = dearest(&s.by_source);
    for (name, _) in &mut sources {
        *name = source(name);
    }
    split(pick("por origen", "by source"), sources);
    split(pick("por modelo", "by model"), dearest(&s.by_model));
    if last.is_some() {
        split(pick("por día", "by day"), named(&s.days));
    }
    out
}

fn named(m: &BTreeMap<String, Total>) -> Vec<(&str, &Total)> {
    m.iter().map(|(k, t)| (k.as_str(), t)).collect()
}

/// A register's `src` in words.
fn source(src: &str) -> &str {
    match src {
        "round" => pick("ronda", "round"),
        "service" => pick("servicios", "services"),
        "away" => pick("sola", "away"),
        "initiative" => pick("por iniciativa", "on her own"),
        "task" => pick("tareas", "tasks"),
        "review" => pick("revisor", "reviewer"),
        "subagent" => pick("subagentes", "subagents"),
        "sleep" => pick("sueño", "sleep"),
        "run" => "clio run",
        _ => src,
    }
}

// ---------------------------------------------------------------- text

/// `842`, `12.4k`, `128k`, `1.2M`: short, with a decimal point.
pub fn tokens(n: u64) -> String {
    if n < 1_000 {
        return n.to_string();
    }
    let (tenths, unit) = if n < 999_950 {
        ((n.saturating_mul(10).saturating_add(500)) / 1_000, 'k')
    } else {
        (
            (n.saturating_mul(10).saturating_add(500_000)) / 1_000_000,
            'M',
        )
    };
    let (whole, frac) = (tenths / 10, tenths % 10);
    if frac == 0 || (unit == 'k' && whole >= 100) {
        format!("{whole}{unit}")
    } else {
        format!("{whole}.{frac}{unit}")
    }
}

/// Dollars with the precision the amount needs: `$0` for nothing, `$0.0015` for a fraction of a
/// cent, `$0.12` from one cent up. Input is integer micro-USD.
pub fn usd(micro: u64) -> String {
    if micro == 0 {
        return "$0".into();
    }
    if micro >= 10_000 {
        let cents = micro.saturating_add(5_000) / 10_000;
        return format!("${}.{:02}", cents / 100, cents % 100);
    }
    let digits = format!("{micro:06}");
    format!("$0.{}", digits.trim_end_matches('0'))
}

/// What some tokens are worth, as every screen shows it: `≈` before what a plan covers, `+` after
/// what lacks messages with no known price, and never `$0` for those.
pub fn worth(u: &Usage) -> String {
    let micro = (u.cost.max(0.0) * 1e6).round() as u64;
    if micro == 0 && u.unpriced {
        return pick("sin precio", "no price").into();
    }
    format!(
        "{}{}{}",
        if u.plan && micro > 0 { "≈" } else { "" },
        usd(micro),
        if u.unpriced { "+" } else { "" }
    )
}

/// What a value that a plan covers is.
pub fn plan_note() -> &'static str {
    pick(
        "a precio de API; lo cubre tu suscripción",
        "at API prices; your subscription covers it",
    )
}

/// The note after a worth, where it fits: ` (at API prices; …)`; empty when no plan covers it.
pub fn covered(u: &Usage) -> String {
    if u.plan && u.cost > 0.0 {
        format!(" ({})", plan_note())
    } else {
        String::new()
    }
}

/// `21 s`, `2 min 5 s`, `10 min`.
pub fn duration(secs: u64) -> String {
    match (secs / 60, secs % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

/// The shortest form: `21s`, `10m`, `2m5s`.
pub fn duration_short(secs: u64) -> String {
    match (secs / 60, secs % 60) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m{s}s"),
    }
}

/// Milliseconds as seconds with one decimal: `2.1 s`.
pub fn ms_label(ms: u64) -> String {
    format!("{}.{} s", ms / 1000, (ms % 1000) / 100)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    // Second audit: the numbers come from Pi, which is not trusted: a counter near the top of the
    // range must not panic (debug) or wrap into a small figure (release).
    #[test]
    fn huge_counters_do_not_overflow_the_labels() {
        assert!(!super::tokens(u64::MAX).is_empty());
        assert!(super::tokens(u64::MAX).ends_with('M'));
        assert!(!super::usd(u64::MAX).is_empty());
        assert!(super::usd(u64::MAX).starts_with('$'));
        assert_eq!(super::tokens(999), "999");
        assert_eq!(super::usd(15), "$0.000015");
    }

    use super::*;

    /// A data folder in `t` where the pinned Pi has a price list of each connector.
    fn data_in(t: &Path) -> std::path::PathBuf {
        let lists = PiPaths::under_data(t)
            .install_dir(&pinned_version().unwrap())
            .join("node_modules/@earendil-works/pi-ai/dist/providers/data");
        std::fs::create_dir_all(&lists).unwrap();
        for list in ["anthropic", "opencode-go"] {
            std::fs::write(
                lists.join(format!("{list}.json")),
                r#"{"x": {"chat:claude-opus-5-6": {"cost": {"input": 4, "output": 20, "cacheRead": 0.2, "cacheWrite": 5}}}}"#,
            )
            .unwrap();
        }
        t.to_path_buf()
    }

    // The three connectors as the config names them: the plans pay nothing whatever the tokens
    // are worth, the key pays it all; the bridge's caches are the long ones.
    #[test]
    fn only_the_api_key_connector_pays() {
        let t = tempfile::tempdir().unwrap();
        let data = data_in(t.path());
        let u = clio_brain::pi::rpc::Usage {
            cache_write: 1_000,
            ..Default::default()
        };
        for (provider, value, paid) in [
            ("claude", 8_000, 0),
            ("opencode-go", 5_000, 0),
            ("anthropic", 5_000, 5_000),
        ] {
            // The factory's price is still in the file: it is not this model's.
            let mut m = Config::default_with(vec![]).model;
            (m.provider, m.model) = (provider.into(), "claude-opus-5-6".into());
            assert_eq!(m.own_price(), (0, 0));
            let l = ledger(&data, &m, "chat", "r");
            assert_eq!(
                l.prices.value_micro(&m.model, &u),
                Some(value),
                "{provider}"
            );
            assert_eq!(l.record(0, None, Some(&u)), Some(paid), "{provider}");
        }
        assert_eq!(
            Config::default_with(vec![]).model.own_price(),
            (140_000, 280_000)
        );
    }

    #[test]
    fn the_register_is_shown_with_both_figures_and_never_a_zero_for_no_price() {
        assert!(spend_lines(&Summary::default(), None).is_empty());
        let total = |messages, unpriced, value, paid| Total {
            messages,
            unpriced_messages: unpriced,
            value_micro_usd: value,
            paid_micro_usd: paid,
            cache_write_tokens: 63_095,
            ..Total::default()
        };
        let mut s = Summary {
            today: total(1, 1, 0, 0),
            last_7_days: total(2, 0, 516_068, 0),
            month: total(5, 2, 3_000_000, 1_000_000),
            ..Summary::default()
        };
        s.by_source.insert("chat".into(), total(1, 0, 1_000_000, 0));
        s.by_source
            .insert("round".into(), total(1, 0, 2_000_000, 0));
        s.by_model
            .insert("claude-opus-5-6".into(), total(2, 0, 3_000_000, 0));
        crate::cli::words::here(Some(Lang::Es));
        let es = spend_lines(&s, None).join("\n");
        crate::cli::words::here(None);
        assert_eq!(
            es,
            "                  valor  entrada  salida  caché leída  caché escrita
hoy                   ?        0       0            0          63.1k
7 días            $0.52        0       0            0          63.1k
este mes          $3.00        0       0            0          63.1k
pagado: este mes $1.00
mensajes sin precio: hoy 1 · este mes 2
a precio de API; lo cubre tu suscripción

este mes, por origen:
ronda         $2.00
chat          $1.00

este mes, por modelo:
claude-opus-5-6  $3.00"
        );
        s.days.insert("2026-12-22".into(), total(1, 0, 10_000, 0));
        let en = spend_lines(&s, Some(3)).join("\n");
        assert!(en.contains("last 3 days, by source:\nround "), "{en}");
        assert!(
            en.ends_with("last 3 days, by day:\n2026-12-22    $0.01"),
            "{en}"
        );
        // With a key everything is paid: there is no plan to speak of.
        s.last_7_days = total(2, 0, 7, 7);
        s.month = s.last_7_days.clone();
        assert!(!spend_lines(&s, None).join("\n").contains("subscription"));
    }

    #[test]
    fn tokens_are_short_with_a_decimal_point() {
        for (n, s) in [
            (0, "0"),
            (842, "842"),
            (999, "999"),
            (1_000, "1k"),
            (3_100, "3.1k"),
            (12_400, "12.4k"),
            (99_949, "99.9k"),
            (128_000, "128k"),
            (999_949, "999k"),
            (999_950, "1M"),
            (1_200_000, "1.2M"),
        ] {
            assert_eq!(tokens(n), s, "{n}");
        }
    }

    #[test]
    fn dollars_have_the_precision_the_amount_needs() {
        for (m, s) in [
            (0, "$0"),
            (1, "$0.000001"),
            (1_500, "$0.0015"),
            (9_999, "$0.009999"),
            (10_000, "$0.01"),
            (123_456, "$0.12"),
            (1_000_000, "$1.00"),
            (1_234_567, "$1.23"),
            (100_000, "$0.10"),
        ] {
            assert_eq!(usd(m), s, "{m}");
        }
    }

    #[test]
    fn durations_and_percentages() {
        assert_eq!(duration(21), "21 s");
        assert_eq!(duration(600), "10 min");
        assert_eq!(duration(125), "2 min 5 s");
        assert_eq!(duration_short(125), "2m5s");
        assert_eq!(ms_label(2_150), "2.1 s");
        assert_eq!(percent(31, 100), 31);
        assert_eq!(percent(1, 0), 0);
        assert_eq!(percent(u64::MAX, 1), u64::MAX);
    }

    #[test]
    fn the_window_comes_from_the_catalog_or_the_default() {
        assert_eq!(
            window_in(BUILTIN_CATALOG, "opencode-go", "mimo-v2.6-flash"),
            (1_048_576, true)
        );
        assert_eq!(
            window_in(BUILTIN_CATALOG, "x", "unknown"),
            (DEFAULT_WINDOW, false)
        );
        assert_eq!(window_in("not json", "a", "b"), (DEFAULT_WINDOW, false));
        let one = BUILTIN_CATALOG.replace("1048576", "32000");
        assert_eq!(
            window_in(&one, "opencode-go", "mimo-v2.6-flash"),
            (32_000, true)
        );
    }

    #[test]
    fn a_worth_says_what_a_plan_covers_and_never_a_zero_for_no_price() {
        let of = |cost, plan, unpriced| {
            let u = Usage {
                cost,
                plan,
                unpriced,
                ..Usage::default()
            };
            (worth(&u), !covered(&u).is_empty())
        };
        assert_eq!(of(0.5, false, false), ("$0.50".into(), false));
        assert_eq!(of(0.5, true, false), ("≈$0.50".into(), true));
        assert_eq!(of(0.5, true, true), ("≈$0.50+".into(), true));
        assert_eq!(of(0.0, true, false), ("$0".into(), false));
        assert_eq!(of(0.0, true, true), ("no price".into(), false));
        assert_eq!(of(f64::NAN, false, false).0, "$0");
    }

    #[test]
    fn usage_records_and_adds_up() {
        let mut u = RunUsage::new(1000, true, RunLimits::default());
        for (call, i, o, c) in [(1, 100, 10, 5), (2, 200, 20, 7)] {
            u.record(&Event::Usage(CallUsage {
                call,
                input_tokens: i,
                output_tokens: o,
                cost_micro: c,
                ..CallUsage::default()
            }));
        }
        let t = u.totals();
        assert_eq!((t.input, t.output, u.counted()), (300, 30, 12));
        assert_eq!(worth(&t), "$0.000012");
        // The register's price is what is shown; the cap still counts the configured one.
        u.record(&Event::Usage(CallUsage {
            value_micro: Some(500_000),
            plan: true,
            ..CallUsage::default()
        }));
        assert_eq!((worth(&u.totals()).as_str(), u.counted()), ("≈$0.50", 12));
        u.calls.pop();
        u.record(&Event::Final);
        assert_eq!(u.calls.len(), 2);
        let back: RunUsage = serde_json::from_str(&serde_json::to_string(&u).unwrap()).unwrap();
        assert_eq!(back, u);
    }
}
