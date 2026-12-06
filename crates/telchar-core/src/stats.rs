//! `telchar stats`: usage across sessions — activity, prompts, steps,
//! tokens, cost, models and tool reliability — in OpenCode's layout.
//! Computed from the session store; nothing leaves the machine.

use crate::config::Cost;
use crate::store::{Info, Store};
use anyhow::Context;
use anyhow::Result;
use chrono::{Datelike, Duration, Local, NaiveDate, TimeZone};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use telchar_ai::{Role, Usage};

#[derive(Debug, Clone, Default)]
pub struct Query {
    /// Milliseconds since the epoch; `None` for all time.
    pub from: Option<i64>,
    pub to: i64,
    /// Only sessions in this directory or below it.
    pub directory: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ModelStat {
    pub model: String,
    pub steps: u64,
    pub tokens: Usage,
    pub cost: f64,
    /// What the steps the provider billed cost, and the tokens of the
    /// others, which are priced from the model's configured cost.
    #[serde(skip)]
    spend: Spend,
}

impl ModelStat {
    /// A model's row as it is shown, with its cost already priced.
    pub fn new(model: &str, steps: u64, tokens: Usage, cost: f64) -> ModelStat {
        ModelStat {
            model: model.into(),
            steps,
            tokens,
            cost,
            ..Default::default()
        }
    }
}

/// Spending over steps: the cost providers reported billing, and the tokens
/// of the steps without one (OpenCode uses a step's billed cost when the
/// endpoint reports it, and prices its tokens otherwise).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Spend {
    pub billed: Option<f64>,
    pub unbilled: Usage,
}

impl Spend {
    /// Spending from a stored total, whose steps are no longer known
    /// apart: billed when it carries a billed cost (a provider bills every
    /// step or none), else its tokens.
    pub fn of_total(u: &Usage) -> Self {
        match u.cost {
            Some(c) => Spend {
                billed: Some(c),
                unbilled: Usage::default(),
            },
            None => Spend {
                billed: None,
                unbilled: *u,
            },
        }
    }

    pub fn add(&mut self, u: &Usage) {
        match u.cost {
            Some(c) => self.billed = Some(self.billed.unwrap_or(0.0) + c),
            None => add(&mut self.unbilled, u),
        }
    }

    /// The cost in dollars: billed plus the unbilled tokens at `price`.
    /// `None` when nothing was billed and there is no price.
    pub fn cost(&self, price: Option<&Cost>) -> Option<f64> {
        let priced = price.map(|c| self::price(&self.unbilled, c));
        match (self.billed, priced) {
            (None, None) => None,
            (b, p) => Some(b.unwrap_or(0.0) + p.unwrap_or(0.0)),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ToolStat {
    pub name: String,
    pub calls: u64,
    pub succeeded: u64,
    pub failed: u64,
    /// Median duration in ms (only for calls recorded with timings).
    pub p50_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Stats {
    pub from: i64,
    pub to: i64,
    pub sessions: u64,
    pub subagents: u64,
    pub prompts: u64,
    pub steps: u64,
    pub tokens: Usage,
    pub cost: f64,
    pub models: Vec<ModelStat>,
    pub tools: Vec<ToolStat>,
    /// Prompts plus steps per local date (YYYY-MM-DD).
    pub activity: BTreeMap<String, u64>,
    pub active_days: u64,
    pub streak: u64,
}

fn total(u: &Usage) -> u64 {
    u.input + u.output + u.cache_read + u.cache_write
}

/// Add `b` to the total `a`, billed costs included.
pub fn add(a: &mut Usage, b: &Usage) {
    a.add(b);
}

/// The tokens of `u` at the configured price (any billed cost aside).
pub fn price(u: &Usage, c: &Cost) -> f64 {
    (u.input as f64 * c.input
        + u.output as f64 * c.output
        + u.cache_read as f64 * c.cache_read
        + u.cache_write as f64 * c.cache_write)
        / 1_000_000.0
}

/// The context tier of catalog prices `costs` a step with usage `u` pays:
/// the largest whose size its prompt (input and cache, read and written)
/// exceeds, as OpenCode picks it.
pub fn context_tier<'a>(
    costs: &'a [crate::catalog::Cost],
    u: &Usage,
) -> Option<&'a crate::catalog::Cost> {
    let context = (u.input + u.cache_read + u.cache_write) as f64;
    costs
        .iter()
        .filter(|c| {
            c.tier
                .is_some_and(|t| t.kind == "context" && context > t.size)
        })
        .max_by(|a, b| {
            let size = |c: &crate::catalog::Cost| c.tier.map_or(0.0, |t| t.size);
            size(a).total_cmp(&size(b))
        })
}

/// A step's cost from catalog prices `costs` (OpenCode's `calculateCost`):
/// at its context tier, else the default price; `None` without either.
pub fn step_cost(costs: &[crate::catalog::Cost], u: &Usage) -> Option<f64> {
    let cost = context_tier(costs, u).or_else(|| costs.iter().find(|c| c.tier.is_none()))?;
    Some(catalog_price(u, cost))
}

/// The tokens of `u` at catalog price `c` (output includes reasoning).
pub fn catalog_price(u: &Usage, c: &crate::catalog::Cost) -> f64 {
    price(
        u,
        &Cost {
            input: c.input,
            output: c.output,
            cache_read: c.cache.read,
            cache_write: c.cache.write,
        },
    )
}

/// Messages the user typed (not tool results or Telchar's own notes).
fn is_prompt(text: &str) -> bool {
    let t = text.trim_start();
    ![
        "<shell ",
        "<system-reminder>",
        "<conversation-checkpoint>",
        "<subagent",
    ]
    .iter()
    .any(|p| t.starts_with(p))
        && !crate::runner::is_engine_message(text)
}

fn date(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// Longest run of consecutive dates.
fn streak(days: &BTreeSet<NaiveDate>) -> u64 {
    let (mut best, mut run, mut prev): (u64, u64, Option<NaiveDate>) = (0, 0, None);
    for d in days {
        run = if prev.is_some_and(|p| p + Duration::days(1) == *d) {
            run + 1
        } else {
            1
        };
        best = best.max(run);
        prev = Some(*d);
    }
    best
}

/// What `compute` needs of a log record. Messages are read only for their
/// role, typed text and tool results, so stored tool output, file contents
/// and media are skipped rather than copied.
enum Lite {
    Message { role: Role, parts: Vec<LitePart> },
    Step { model: String, usage: Usage },
    Tool { name: String, ms: u64, error: bool },
    Other,
}

enum LitePart {
    Text(String),
    ToolResult { name: String, is_error: bool },
    Other,
}

/// A record body, as `store::Record` writes it, with only the fields used here.
#[derive(serde::Deserialize)]
struct Body<'a> {
    #[serde(borrow)]
    kind: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    message: Option<LiteMessage<'a>>,
    model: Option<String>,
    usage: Option<Usage>,
    name: Option<String>,
    ms: Option<u64>,
    error: Option<bool>,
}

#[derive(serde::Deserialize)]
struct LiteMessage<'a> {
    role: Role,
    #[serde(borrow)]
    parts: Vec<RawPart<'a>>,
}

#[derive(serde::Deserialize)]
struct RawPart<'a> {
    #[serde(rename = "type", borrow)]
    kind: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    data: Option<&'a serde_json::value::RawValue>,
}

#[derive(serde::Deserialize)]
struct ToolResultData {
    name: String,
    is_error: bool,
}

fn lite(body: &str) -> Result<Lite> {
    let b: Body = serde_json::from_str(body)?;
    let missing = |f: &str| anyhow::anyhow!("missing field `{f}`");
    Ok(match b.kind.as_ref() {
        "message" => {
            let m = b.message.ok_or_else(|| missing("message"))?;
            let mut parts = Vec::with_capacity(m.parts.len());
            for p in m.parts {
                let data = p.data.map(|d| d.get()).unwrap_or("null");
                parts.push(match p.kind.as_ref() {
                    // Plain, or `{text, meta}` with provider state.
                    "text" => {
                        let t = serde_json::from_str::<telchar_ai::Text>(data)?;
                        // A background task's report Telchar recorded is
                        // never a prompt (D109).
                        if t.report.is_some() {
                            LitePart::Other
                        } else {
                            LitePart::Text(t.text)
                        }
                    }
                    "tool_result" => {
                        let r: ToolResultData = serde_json::from_str(data)?;
                        LitePart::ToolResult {
                            name: r.name,
                            is_error: r.is_error,
                        }
                    }
                    _ => LitePart::Other,
                });
            }
            Lite::Message {
                role: m.role,
                parts,
            }
        }
        "step" => Lite::Step {
            model: b.model.ok_or_else(|| missing("model"))?,
            usage: b.usage.ok_or_else(|| missing("usage"))?,
        },
        "tool" => Lite::Tool {
            name: b.name.ok_or_else(|| missing("name"))?,
            ms: b.ms.ok_or_else(|| missing("ms"))?,
            error: b.error.ok_or_else(|| missing("error"))?,
        },
        _ => Lite::Other,
    })
}

/// A session's records as (created, record), in order.
fn lite_entries(db: &Store, id: &str) -> Result<Vec<(i64, Lite)>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare_cached(
            "SELECT seq, created, body FROM record WHERE session_id = ?1 ORDER BY seq",
        )?;
        let mut rows = stmt.query([id])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let seq: i64 = r.get(0)?;
            let created: i64 = r.get(1)?;
            let body = r.get_ref(2)?.as_str()?;
            out.push((
                created,
                lite(body).with_context(|| format!("record {seq} of {id}"))?,
            ));
        }
        Ok(out)
    })
}

pub fn compute(db: &Store, q: &Query, cost: &dyn Fn(&str) -> Option<Cost>) -> Result<Stats> {
    let mut s = Stats {
        to: q.to,
        ..Default::default()
    };
    let mut earliest = i64::MAX;
    let mut models: HashMap<String, ModelStat> = HashMap::new();
    let mut tools: HashMap<String, (ToolStat, Vec<u64>)> = HashMap::new();
    let in_range = |t: i64| q.from.is_none_or(|f| t >= f) && t < q.to;
    let sessions: Vec<Info> = db.list(None, true)?;
    for info in sessions.iter().filter(|i| {
        q.directory.as_deref().is_none_or(|d| {
            i.directory == d
                || i.directory
                    .starts_with(&format!("{}/", d.trim_end_matches('/')))
        })
    }) {
        let entries = lite_entries(db, &info.id)?;
        let has_steps = entries.iter().any(|e| matches!(e.1, Lite::Step { .. }));
        let has_tools = entries.iter().any(|e| matches!(e.1, Lite::Tool { .. }));
        let mut active = false;
        for (created, record) in entries.iter().filter(|e| in_range(e.0)) {
            let mut tick = 0;
            match record {
                Lite::Message { role, parts } => {
                    for p in parts {
                        match (role, p) {
                            (Role::User, LitePart::Text(t))
                                if is_prompt(t) && info.parent_id.is_none() =>
                            {
                                s.prompts += 1;
                                tick += 1;
                            }
                            (Role::User, LitePart::ToolResult { name, is_error }) if !has_tools => {
                                let t = &mut tools
                                    .entry(name.clone())
                                    .or_insert_with(|| {
                                        (
                                            ToolStat {
                                                name: name.clone(),
                                                ..Default::default()
                                            },
                                            vec![],
                                        )
                                    })
                                    .0;
                                t.calls += 1;
                                if *is_error {
                                    t.failed += 1
                                } else {
                                    t.succeeded += 1
                                }
                            }
                            _ => {}
                        }
                    }
                    if *role == Role::Assistant && !has_steps {
                        s.steps += 1;
                        tick += 1;
                        models
                            .entry(info.model.clone())
                            .or_insert_with(|| ModelStat {
                                model: info.model.clone(),
                                ..Default::default()
                            })
                            .steps += 1;
                    }
                }
                Lite::Step { model, usage } => {
                    s.steps += 1;
                    tick += 1;
                    add(&mut s.tokens, usage);
                    let m = models.entry(model.clone()).or_insert_with(|| ModelStat {
                        model: model.clone(),
                        ..Default::default()
                    });
                    m.steps += 1;
                    add(&mut m.tokens, usage);
                    m.spend.add(usage);
                }
                Lite::Tool { name, ms, error } => {
                    let (t, d) = tools.entry(name.clone()).or_insert_with(|| {
                        (
                            ToolStat {
                                name: name.clone(),
                                ..Default::default()
                            },
                            vec![],
                        )
                    });
                    t.calls += 1;
                    if *error {
                        t.failed += 1
                    } else {
                        t.succeeded += 1
                    }
                    d.push(*ms);
                }
                Lite::Other => {}
            }
            active = true;
            earliest = earliest.min(*created);
            if tick > 0 {
                *s.activity.entry(date(*created)).or_default() += tick;
            }
        }
        // Sessions from before per-step records: use the session's totals.
        if !has_steps && in_range(info.created) {
            add(&mut s.tokens, &info.usage);
            let m = models
                .entry(info.model.clone())
                .or_insert_with(|| ModelStat {
                    model: info.model.clone(),
                    ..Default::default()
                });
            add(&mut m.tokens, &info.usage);
            m.spend.add(&info.usage);
        }
        if active {
            if info.parent_id.is_some() {
                s.subagents += 1
            } else {
                s.sessions += 1
            }
        }
    }
    s.from = q
        .from
        .unwrap_or(if earliest == i64::MAX { q.to } else { earliest });
    let mut models: Vec<ModelStat> = models
        .into_values()
        .filter(|m| m.steps > 0 || total(&m.tokens) > 0)
        .collect();
    for m in &mut models {
        m.cost = m.spend.cost(cost(&m.model).as_ref()).unwrap_or(0.0);
        s.cost += m.cost;
    }
    models.sort_by(|a, b| {
        total(&b.tokens)
            .cmp(&total(&a.tokens))
            .then(b.steps.cmp(&a.steps))
            .then(a.model.cmp(&b.model))
    });
    s.models = models;
    let mut tools: Vec<ToolStat> = tools
        .into_values()
        .map(|(mut t, mut d)| {
            d.sort_unstable();
            t.p50_ms = (!d.is_empty()).then(|| d[d.len() / 2]);
            t
        })
        .collect();
    tools.sort_by(|a, b| b.calls.cmp(&a.calls).then(a.name.cmp(&b.name)));
    s.tools = tools;
    let days: BTreeSet<NaiveDate> = s
        .activity
        .keys()
        .filter_map(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
        .collect();
    s.active_days = days.len() as u64;
    s.streak = streak(&days);
    Ok(s)
}

// ----- rendering -------------------------------------------------------------

pub struct Render {
    pub label: String,
    pub scope: String,
    pub models: bool,
    pub tools: bool,
    pub cost: bool,
    pub limit: usize,
    pub color: bool,
    pub width: usize,
}

fn style(s: &str, code: &str, on: bool) -> String {
    if on {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

pub fn number(v: u64) -> String {
    let trim = |x: f64| format!("{x:.1}").trim_end_matches(".0").to_string();
    match v {
        v if v >= 1_000_000_000 => format!("{}b", trim(v as f64 / 1e9)),
        v if v >= 1_000_000 => format!("{}m", trim(v as f64 / 1e6)),
        v if v >= 1_000 => format!("{}k", trim(v as f64 / 1e3)),
        v => v.to_string(),
    }
}

fn percent(v: f64) -> String {
    if v >= 10.0 {
        format!("{v:.1}%")
    } else {
        format!("{v:.2}%")
    }
}

fn duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!(
            "{}s",
            format!("{:.1}", ms as f64 / 1000.0).trim_end_matches(".0")
        )
    }
}

fn count(v: u64, noun: &str, color: bool) -> String {
    format!(
        "{} {noun}{}",
        style(&number(v), "1", color),
        if v == 1 { "" } else { "s" }
    )
}

fn paint(level: i32, color: bool) -> String {
    if color {
        let c = ["238", "22", "28", "34", "40"][level as usize];
        format!("\x1b[38;5;{c}m■\x1b[0m")
    } else {
        ["·", "░", "▒", "▓", "█"][level as usize].to_string()
    }
}

/// One cell of the activity calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarDay {
    /// The local date, `YYYY-MM-DD`.
    pub date: String,
    pub steps: u64,
    /// -1 outside the range, 0 for no activity, 1 to 4 for its intensity.
    pub level: i32,
}

/// A month label over the calendar's weeks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarMonth {
    pub week: usize,
    pub label: String,
    pub span: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Calendar {
    /// Monday-first weeks, oldest first.
    pub weeks: Vec<[CalendarDay; 7]>,
    pub months: Vec<CalendarMonth>,
    /// Older weeks were left out to fit `max_weeks` (or the 53-week cap).
    pub clipped: bool,
}

/// OpenCode's `activityCalendar` (`util/src/activity-calendar`): the
/// Monday-first weeks from `from` to `to` (milliseconds, `to` exclusive, in
/// local time), at most `max_weeks` and 53 of them, keeping the latest. A
/// day's level ranks its count among the distinct positive counts of
/// `activity` in four levels; a week belongs to the month of its Thursday,
/// kept inside the range.
pub fn activity_calendar(
    activity: &BTreeMap<String, u64>,
    from: i64,
    to: i64,
    max_weeks: usize,
) -> Calendar {
    let local = |ms: i64| {
        Local
            .timestamp_millis_opt(ms)
            .earliest()
            .map(|t| t.date_naive())
    };
    let (Some(first), Some(last)) = (local(from), local(to.saturating_sub(1))) else {
        return Calendar::default();
    };
    if to <= from {
        return Calendar::default();
    }
    let monday = first - Duration::days(first.weekday().num_days_from_monday() as i64);
    let total = ((last - monday).num_days() / 7 + 1) as usize;
    let count = total.min(53).min(max_weeks.max(1));
    let start = monday + Duration::weeks((total - count) as i64);
    let levels: Vec<u64> = activity
        .values()
        .copied()
        .filter(|&v| v > 0)
        .collect::<BTreeSet<u64>>()
        .into_iter()
        .collect();
    let weeks: Vec<[CalendarDay; 7]> = (0..count)
        .map(|w| {
            std::array::from_fn(|d| {
                let day = start + Duration::days((w * 7 + d) as i64);
                let date = day.format("%Y-%m-%d").to_string();
                let steps = activity.get(&date).copied().unwrap_or(0);
                let level = if day < first || day > last {
                    -1
                } else if steps == 0 {
                    0
                } else {
                    let rank = levels.binary_search(&steps).unwrap_or(0) + 1;
                    ((rank * 4).div_ceil(levels.len())).max(1) as i32
                };
                CalendarDay { date, steps, level }
            })
        })
        .collect();
    let mut months: Vec<CalendarMonth> = Vec::new();
    for w in 0..count {
        let thursday = (start + Duration::days(w as i64 * 7 + 3)).clamp(first, last);
        let label = thursday.format("%b").to_string();
        if months.last().is_none_or(|m| m.label != label) {
            months.push(CalendarMonth {
                week: w,
                label,
                span: 0,
            });
        }
    }
    for i in 0..months.len() {
        let next = months.get(i + 1).map_or(count, |m| m.week);
        months[i].span = next - months[i].week;
    }
    Calendar {
        weeks,
        months,
        clipped: count < total,
    }
}

/// A GitHub-style calendar: one column per week (Monday first), clipped to the latest weeks that fit.
fn calendar(s: &Stats, color: bool, width: usize) -> Vec<String> {
    let cal = activity_calendar(&s.activity, s.from, s.to, width.saturating_sub(4).max(4));
    if cal.weeks.is_empty() {
        return vec![];
    }
    let weeks = cal.weeks.len();
    // A label is drawn where it fits in its month's weeks, or for the last
    // month.
    let n = cal.months.len();
    let months: String = cal
        .months
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let span = m.span;
            let shown = if i + 1 == n || m.label.len() <= span {
                m.label.as_str()
            } else {
                ""
            };
            format!("{shown:<span$}")
        })
        .collect();
    let mut out = vec![
        style(
            &if cal.clipped {
                format!("activity · last {weeks} weeks")
            } else {
                "activity".into()
            },
            "1;36",
            color,
        ),
        format!("   {}", style(months.trim_end(), "2", color)),
    ];
    for (i, name) in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]
        .iter()
        .enumerate()
    {
        let mut row = format!("{} ", style(name, "2", color));
        for week in &cal.weeks {
            match week[i].level {
                -1 => row.push(' '),
                l => row.push_str(&paint(l, color)),
            }
        }
        out.push(row.trim_end().to_string());
    }
    out.push(String::new());
    out.push(format!(
        "   {} {} {}",
        style("less", "2", color),
        (0..5).map(|l| paint(l, color)).collect::<String>(),
        style("more", "2", color)
    ));
    out
}

/// Below this width the model and tool tables take two lines per row.
const NARROW: usize = 68;

/// `value` cut to `width` characters, with an ellipsis when cut.
fn truncate(value: &str, width: usize) -> String {
    if value.chars().count() <= width {
        value.to_string()
    } else {
        value
            .chars()
            .take(width.saturating_sub(1))
            .chain(['…'])
            .collect()
    }
}

fn row4(a: &str, b: &str, c: &str, d: &str) -> String {
    let a: String = if a.chars().count() > 34 {
        a.chars().take(33).chain(['…']).collect()
    } else {
        a.to_string()
    };
    format!("{a:<34}{b:>10}{c:>12}{d:>12}")
}

pub fn render(s: &Stats, o: &Render) -> String {
    let c = o.color;
    let details = o.models || o.tools || o.cost;
    let mut lines: Vec<String> = Vec::new();
    let heading = format!(
        "{} {}",
        style("telchar stats", "1;36", c),
        style(&format!("· {} · {}", o.label, o.scope), "2", c)
    );
    let empty = s.sessions == 0 && s.prompts == 0 && s.steps == 0;
    if details {
        lines.push(style(&format!("{} · {}", o.label, o.scope), "2", c));
    } else if empty {
        lines.extend([
            heading,
            String::new(),
            style("no activity in this range", "2", c),
        ]);
    } else {
        let (ok, bad): (u64, u64) = s
            .tools
            .iter()
            .fold((0, 0), |(a, b), t| (a + t.succeeded, b + t.failed));
        let tool_line = if ok + bad == 0 {
            "no tool calls".to_string()
        } else {
            format!(
                "{} tool success",
                style(&percent(ok as f64 * 100.0 / (ok + bad) as f64), "1;36", c)
            )
        };
        lines.push(heading);
        lines.push(String::new());
        lines.extend(calendar(s, c, o.width));
        lines.push(String::new());
        let mut sl = count(s.sessions, "session", c);
        if s.subagents > 0 {
            sl.push_str(&format!(" · {}", count(s.subagents, "subagent", c)));
        }
        lines.push(sl);
        lines.push(format!(
            "{} · {} · {}",
            count(s.prompts, "prompt", c),
            count(s.steps, "step", c),
            count(total(&s.tokens), "token", c)
        ));
        lines.push(format!(
            "{tool_line} · {} · best streak {} day{}",
            count(s.active_days, "active day", c),
            style(&s.streak.to_string(), "1;36", c),
            if s.streak == 1 { "" } else { "s" }
        ));
    }
    let gap = |lines: &mut Vec<String>| {
        if !lines.is_empty() {
            lines.push(String::new());
        }
    };
    if o.cost {
        gap(&mut lines);
        let input = s.tokens.input + s.tokens.cache_read + s.tokens.cache_write;
        let cached = if input == 0 {
            0.0
        } else {
            s.tokens.cache_read as f64 * 100.0 / input as f64
        };
        let r = |l: &str, v: String| format!("  {l:<20}{v}");
        lines.extend([
            "COST & TOKENS".to_string(),
            r("cost", format!("${:.2}", s.cost)),
            r("input", number(s.tokens.input)),
            r("output", number(s.tokens.output)),
            r("cache read", number(s.tokens.cache_read)),
            r("cache write", number(s.tokens.cache_write)),
            r("cached input", percent(cached)),
        ]);
        if s.cost == 0.0 && total(&s.tokens) > 0 {
            lines.push(style(
                "  (set \"cost\" on a model in telchar.json to price its tokens)",
                "2",
                c,
            ));
        }
    }
    if o.models {
        gap(&mut lines);
        lines.push("MODELS".into());
        if s.models.is_empty() {
            lines.push("  no model usage".into());
        } else {
            if o.width < NARROW {
                // One model per two lines in a narrow terminal.
                for m in s.models.iter().take(o.limit) {
                    lines.push(truncate(&m.model, o.width));
                    lines.push(format!(
                        "  {} tokens · {} steps · ${:.2}",
                        number(total(&m.tokens)),
                        number(m.steps),
                        m.cost
                    ));
                }
            } else {
                lines.push(row4("model", "tokens", "steps", "cost"));
            }
            for m in s.models.iter().take(o.limit).filter(|_| o.width >= NARROW) {
                lines.push(row4(
                    &m.model,
                    &number(total(&m.tokens)),
                    &number(m.steps),
                    &format!("${:.2}", m.cost),
                ));
            }
            let more = s.models.len().saturating_sub(o.limit);
            if more > 0 {
                lines.extend([
                    String::new(),
                    format!("+{more} more model{}", if more == 1 { "" } else { "s" }),
                ]);
            }
        }
    }
    if o.tools {
        gap(&mut lines);
        lines.push("TOOL RELIABILITY".into());
        if s.tools.is_empty() {
            lines.push("  no tool calls".into());
        } else {
            if o.width < NARROW {
                for t in s.tools.iter().take(o.limit) {
                    let fin = t.succeeded + t.failed;
                    lines.push(truncate(&t.name, o.width));
                    lines.push(format!(
                        "  {} calls · {} error · {} p50",
                        number(t.calls),
                        if fin == 0 {
                            "-".into()
                        } else {
                            percent(t.failed as f64 * 100.0 / fin as f64)
                        },
                        t.p50_ms.map(duration).unwrap_or_else(|| "-".into())
                    ));
                }
            } else {
                lines.push(row4("tool", "calls", "error", "p50"));
            }
            for t in s.tools.iter().take(o.limit).filter(|_| o.width >= NARROW) {
                let fin = t.succeeded + t.failed;
                lines.push(row4(
                    &t.name,
                    &number(t.calls),
                    &if fin == 0 {
                        "-".into()
                    } else {
                        percent(t.failed as f64 * 100.0 / fin as f64)
                    },
                    &t.p50_ms.map(duration).unwrap_or_else(|| "-".into()),
                ));
            }
            let fin: u64 = s.tools.iter().map(|t| t.succeeded + t.failed).sum();
            lines.push(String::new());
            lines.push(format!("{} finished calls", number(fin)));
            let more = s.tools.len().saturating_sub(o.limit);
            if more > 0 {
                lines.push(format!(
                    "+{more} more tool{}",
                    if more == 1 { "" } else { "s" }
                ));
            }
        }
    }
    lines.join("\n")
}

/// `--days`, `--year` or `--all` as (from, to, label), in local time.
pub fn range(days: Option<u32>, year: Option<i32>, all: bool) -> (Option<i64>, i64, String) {
    let now = Local::now();
    let to = now.timestamp_millis() + 1;
    let midnight = |d: NaiveDate| {
        Local
            .from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
            .earliest()
            .map(|t| t.timestamp_millis())
            .unwrap_or(0)
    };
    if all {
        return (None, to, "all time".into());
    }
    if let Some(n) = days {
        let from = now.date_naive() - Duration::days(n.saturating_sub(1) as i64);
        let label = if n <= 1 {
            "today".to_string()
        } else {
            format!("last {n} days")
        };
        return (Some(midnight(from)), to, label);
    }
    let y = year.unwrap_or(now.year());
    let start = midnight(NaiveDate::from_ymd_opt(y, 1, 1).unwrap_or(now.date_naive()));
    if y == now.year() {
        (Some(start), to, format!("{y} so far"))
    } else {
        (
            Some(start),
            midnight(NaiveDate::from_ymd_opt(y + 1, 1, 1).unwrap_or(now.date_naive())),
            y.to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Record;
    use serde_json::json;
    use telchar_ai::{Message, Part};

    fn info(id: &str, dir: &str, parent: Option<&str>, created: i64) -> Info {
        Info {
            id: id.into(),
            directory: dir.into(),
            title: None,
            agent: "build".into(),
            model: "p/m".into(),
            parent_id: parent.map(str::to_string),
            created,
            updated: created,
            usage: Usage::default(),
        }
    }

    fn day(d: u32, h: u32) -> i64 {
        Local
            .with_ymd_and_hms(2026, 11, d, h, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis()
    }

    fn store() -> Store {
        let db = Store::memory().unwrap();
        // A session with per-step records over two days.
        db.create(&info("a", "/p", None, day(10, 9))).unwrap();
        db.append_at(
            "a",
            &Record::Message {
                message: Message::user("fix it"),
            },
            day(10, 9),
        )
        .unwrap();
        db.append_at(
            "a",
            &Record::Step {
                model: "p/m".into(),
                usage: Usage {
                    input: 1000,
                    output: 200,
                    cache_read: 800,
                    cache_write: 0,
                    ..Default::default()
                },
            },
            day(10, 9),
        )
        .unwrap();
        db.append_at(
            "a",
            &Record::Tool {
                name: "read".into(),
                ms: 40,
                error: false,
            },
            day(10, 9),
        )
        .unwrap();
        db.append_at(
            "a",
            &Record::Tool {
                name: "shell".into(),
                ms: 1500,
                error: true,
            },
            day(10, 9),
        )
        .unwrap();
        db.append_at(
            "a",
            &Record::Message {
                message: Message::user("<shell id=\"1\">done</shell>"),
            },
            day(11, 9),
        )
        .unwrap();
        // A system update (the compaction continue note) is not a prompt.
        db.append_at(
            "a",
            &Record::Message {
                message: Message::system("Continue the task."),
            },
            day(11, 9),
        )
        .unwrap();
        db.append_at(
            "a",
            &Record::Message {
                message: Message::user("and the docs"),
            },
            day(11, 9),
        )
        .unwrap();
        db.append_at(
            "a",
            &Record::Step {
                model: "q/big".into(),
                usage: Usage {
                    input: 10,
                    output: 5,
                    cache_read: 0,
                    cache_write: 0,
                    ..Default::default()
                },
            },
            day(11, 9),
        )
        .unwrap();
        // A subagent of it.
        db.create(&info("a1", "/p", Some("a"), day(11, 9))).unwrap();
        db.append_at(
            "a1",
            &Record::Message {
                message: Message::user("look around"),
            },
            day(11, 9),
        )
        .unwrap();
        db.append_at(
            "a1",
            &Record::Step {
                model: "p/m".into(),
                usage: Usage {
                    input: 5,
                    output: 5,
                    cache_read: 0,
                    cache_write: 0,
                    ..Default::default()
                },
            },
            day(11, 9),
        )
        .unwrap();
        // An old-style session (no step records) in another project, three days later.
        let mut old = info("b", "/other", None, day(14, 9));
        old.usage = Usage {
            input: 50,
            output: 50,
            cache_read: 0,
            cache_write: 0,
            ..Default::default()
        };
        db.create(&old).unwrap();
        db.append_at(
            "b",
            &Record::Message {
                message: Message::user("hi"),
            },
            day(14, 9),
        )
        .unwrap();
        db.append_at(
            "b",
            &Record::Message {
                message: Message {
                    role: Role::Assistant,
                    parts: vec![Part::ToolCall {
                        id: "c".into(),
                        name: "glob".into(),
                        input: json!({}),
                        meta: None,
                    }],
                },
            },
            day(14, 9),
        )
        .unwrap();
        db.append_at(
            "b",
            &Record::Message {
                message: Message {
                    role: Role::User,
                    parts: vec![Part::ToolResult {
                        id: "c".into(),
                        name: "glob".into(),
                        content: "x".into(),
                        is_error: false,
                        media: vec![],
                    }],
                },
            },
            day(14, 9),
        )
        .unwrap();
        db
    }

    #[test]
    fn billed_steps_use_the_billed_cost() {
        let db = Store::memory().unwrap();
        db.create(&info("b", "/p", None, day(10, 9))).unwrap();
        let step = |input, cost| Record::Step {
            model: "p/m".into(),
            usage: Usage {
                input,
                output: 0,
                cost,
                ..Default::default()
            },
        };
        for r in [
            step(1_000_000, Some(0.5)),
            step(1_000_000, None),
            step(10, Some(0.0)),
        ] {
            db.append_at("b", &r, day(10, 9)).unwrap();
        }
        let q = Query {
            from: None,
            to: day(20, 0),
            directory: None,
        };
        let price = |_: &str| {
            Some(Cost {
                input: 2.0,
                ..Default::default()
            })
        };
        let s = compute(&db, &q, &price).unwrap();
        // $0.50 billed, $0 billed, and one unbilled step priced at $2.
        assert!((s.cost - 2.5).abs() < 1e-12, "{}", s.cost);
        assert_eq!(s.tokens.input, 2_000_010);
        // Without a price, only what was billed counts.
        let s = compute(&db, &q, &|_| None).unwrap();
        assert!((s.cost - 0.5).abs() < 1e-12, "{}", s.cost);
        // A total keeps the sum of what was billed.
        let mut t = Usage::default();
        add(
            &mut t,
            &Usage {
                cost: Some(0.25),
                ..Default::default()
            },
        );
        add(
            &mut t,
            &Usage {
                input: 3,
                ..Default::default()
            },
        );
        add(
            &mut t,
            &Usage {
                cost: Some(0.5),
                ..Default::default()
            },
        );
        assert_eq!((t.input, t.cost), (3, Some(0.75)));
        assert_eq!(Spend::of_total(&t).cost(None), Some(0.75));
        assert_eq!(Spend::of_total(&Usage::default()).cost(None), None);
    }

    #[test]
    fn aggregates() {
        let db = store();
        let price = |m: &str| {
            (m == "p/m").then_some(Cost {
                input: 3.0,
                output: 15.0,
                cache_read: 0.3,
                cache_write: 0.0,
            })
        };
        let s = compute(
            &db,
            &Query {
                from: None,
                to: day(20, 0),
                directory: None,
            },
            &price,
        )
        .unwrap();
        assert_eq!((s.sessions, s.subagents), (2, 1));
        assert_eq!(
            s.prompts, 3,
            "typed prompts only; subagent tasks and shell notes are not prompts"
        );
        assert_eq!(
            s.steps, 4,
            "three step records plus one assistant message from the old session"
        );
        assert_eq!(
            s.tokens,
            Usage {
                input: 1065,
                output: 260,
                cache_read: 800,
                cache_write: 0,
                ..Default::default()
            }
        );
        let pm = s.models.iter().find(|m| m.model == "p/m").unwrap();
        assert_eq!(pm.steps, 3);
        assert!((pm.cost - (1055.0 * 3.0 + 255.0 * 15.0 + 800.0 * 0.3) / 1e6).abs() < 1e-12);
        assert_eq!(s.cost, pm.cost, "unpriced models cost nothing");
        let shell = s.tools.iter().find(|t| t.name == "shell").unwrap();
        assert_eq!(
            (shell.calls, shell.failed, shell.p50_ms),
            (1, 1, Some(1500))
        );
        assert_eq!(
            s.tools.iter().find(|t| t.name == "glob").unwrap().p50_ms,
            None,
            "old sessions have no timings"
        );
        assert_eq!(s.active_days, 3);
        assert_eq!(s.streak, 2, "the 10th and 11th");
        assert_eq!(s.from, day(10, 9));
    }

    #[test]
    fn records_are_read_only_as_far_as_needed() {
        let db = Store::memory().unwrap();
        db.create(&info("x", "/p", None, day(10, 9))).unwrap();
        let big = "x".repeat(100_000);
        for r in [
            Record::Message {
                message: Message {
                    role: Role::User,
                    parts: vec![
                        Part::Text("quoted \"prompt\" \u{1F600}".into()),
                        Part::Media(telchar_ai::Media {
                            mime: "image/png".into(),
                            source: telchar_ai::Source::Base64(big.clone()),
                            filename: None,
                            meta: Default::default(),
                        }),
                    ],
                },
            },
            Record::Message {
                message: Message {
                    role: Role::Assistant,
                    parts: vec![
                        Part::Reasoning(big.clone().into()),
                        Part::ToolCall {
                            id: "1".into(),
                            name: "read".into(),
                            input: json!({"path": big}),
                            meta: None,
                        },
                    ],
                },
            },
            Record::Message {
                message: Message {
                    role: Role::User,
                    parts: vec![Part::ToolResult {
                        id: "1".into(),
                        name: "read".into(),
                        content: big.clone(),
                        is_error: true,
                        media: vec![],
                    }],
                },
            },
            Record::Checkpoint {
                summary: big.clone(),
                keep_from: 1,
            },
            Record::Snapshot { tree: "t".into() },
        ] {
            db.append_at("x", &r, day(10, 10)).unwrap();
        }
        let q = Query {
            from: None,
            to: day(20, 0),
            directory: None,
        };
        let s = compute(&db, &q, &|_| None).unwrap();
        assert_eq!((s.prompts, s.steps), (1, 1));
        assert_eq!(s.tools.len(), 1);
        assert_eq!((s.tools[0].calls, s.tools[0].failed), (1, 1));
        // A damaged record is reported, as loading the session would.
        db.with_conn(|c| {
            c.execute(
                "INSERT INTO record (session_id, seq, created, body) VALUES ('x', 99, 0, '{\"kind\":\"message\",\"message\":{\"role\":\"user\"}}')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        let e = compute(&db, &q, &|_| None).unwrap_err();
        assert!(format!("{e:#}").contains("record 99 of x"), "{e:#}");
    }

    #[test]
    fn ranges_and_projects() {
        let db = store();
        let s = compute(
            &db,
            &Query {
                from: Some(day(11, 0)),
                to: day(12, 0),
                directory: None,
            },
            &|_| None,
        )
        .unwrap();
        assert_eq!((s.sessions, s.subagents, s.prompts, s.steps), (1, 1, 1, 2));
        let p = compute(
            &db,
            &Query {
                from: None,
                to: day(20, 0),
                directory: Some("/other".into()),
            },
            &|_| None,
        )
        .unwrap();
        assert_eq!((p.sessions, p.prompts), (1, 1));
        let none = compute(
            &db,
            &Query {
                from: Some(day(1, 0)),
                to: day(2, 0),
                directory: None,
            },
            &|_| None,
        )
        .unwrap();
        assert_eq!(none.sessions, 0);
    }

    #[test]
    fn rendering() {
        let db = store();
        let s = compute(
            &db,
            &Query {
                from: None,
                to: day(20, 0),
                directory: None,
            },
            &|_| None,
        )
        .unwrap();
        let o = Render {
            label: "all time".into(),
            scope: "all projects".into(),
            models: false,
            tools: false,
            cost: false,
            limit: 10,
            color: false,
            width: 80,
        };
        let out = render(&s, &o);
        assert!(
            out.starts_with("telchar stats · all time · all projects"),
            "{out}"
        );
        assert!(out.contains("2 sessions · 1 subagent"), "{out}");
        assert!(out.contains("3 prompts · 4 steps · 2.1k tokens"), "{out}");
        assert!(
            out.contains("66.7% tool success · 3 active days · best streak 2 days"),
            "{out}"
        );
        assert!(
            out.contains("Mo ") && out.contains("less ·░▒▓█ more"),
            "{out}"
        );
        let full = render(
            &s,
            &Render {
                models: true,
                tools: true,
                cost: true,
                ..o
            },
        );
        assert!(
            full.contains("COST & TOKENS")
                && full.contains("MODELS")
                && full.contains("TOOL RELIABILITY"),
            "{full}"
        );
        assert!(full.contains("shell") && full.contains("1.5s"), "{full}");
        let empty = compute(
            &db,
            &Query {
                from: Some(day(1, 0)),
                to: day(2, 0),
                directory: None,
            },
            &|_| None,
        )
        .unwrap();
        assert!(render(
            &empty,
            &Render {
                label: "x".into(),
                scope: "y".into(),
                models: false,
                tools: false,
                cost: false,
                limit: 10,
                color: false,
                width: 80
            }
        )
        .contains("no activity in this range"));
    }

    #[test]
    fn helpers() {
        assert_eq!(
            (
                number(999),
                number(1500),
                number(2_000_000),
                number(3_400_000_000)
            ),
            ("999".into(), "1.5k".into(), "2m".into(), "3.4b".into())
        );
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        assert_eq!(
            streak(
                &[
                    d("2026-01-01"),
                    d("2026-01-02"),
                    d("2026-01-04"),
                    d("2026-01-05"),
                    d("2026-01-06")
                ]
                .into_iter()
                .collect()
            ),
            3
        );
        let (from, to, label) = range(Some(7), None, false);
        assert!(from.unwrap() < to && label == "last 7 days");
        assert_eq!(range(None, None, true).0, None);
        assert_eq!(range(Some(0), None, false).2, "today");
    }
}
