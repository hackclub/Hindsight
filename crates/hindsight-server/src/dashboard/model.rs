//! What the dashboard shows, worked out from the official history (the server's own credited
//! time) and every computer's rollups (everything else the app shows). Effort always comes
//! from the official numbers, as in the app.

use std::collections::{BTreeMap, HashMap};
use std::ops::{Deref, DerefMut};

use chrono::{Datelike, NaiveDate, Weekday};
use chrono_tz::Tz;
use hindsight_core::api::{HistoryResponse, RollupsResponse};
use hindsight_core::rollup::{Block, DayRollup, Marker, MarkerKind, ProjectDay};

use super::text::{add_days, days_between, iso, midnight_ms, parse_iso, pct, ratio};
use crate::snapshots::Picture;

/// A picture belongs to the snapshot recorded within this long of it (the app's rule).
const MATCH_MS: i64 = 5_000;
const DAY_MS: i64 = 86_400_000;
/// How far back the dashboard looks.
pub const SPAN_DAYS: i64 = 371;

pub fn project_name(p: &Option<String>) -> &str {
    p.as_deref().unwrap_or("No project")
}

/// One day on the dashboard: its rollup, with the official effort in place of the estimate.
#[derive(Debug, Clone)]
pub struct Day {
    pub date: NaiveDate,
    pub r: DayRollup,
}

impl Deref for Day {
    type Target = DayRollup;
    fn deref(&self) -> &DayRollup {
        &self.r
    }
}

impl DerefMut for Day {
    fn deref_mut(&mut self) -> &mut DayRollup {
        &mut self.r
    }
}

impl Day {
    pub fn effort(&self) -> u64 {
        self.hand + self.ai + self.test
    }
}

pub fn tokens_of(t: &hindsight_core::pricing::Tokens) -> u64 {
    t.input + t.output + t.cache_read + t.cache_write
}

pub struct Model {
    pub tz: Tz,
    /// Today.
    pub end: NaiveDate,
    /// The first day with credited time.
    pub since: NaiveDate,
    /// Every day from the later of `since` and a year ago to today.
    pub days: Vec<Day>,
    /// Whether the rollups came (the timeline, prompts, languages…); the official time always does.
    pub detailed: bool,
    pub pictures: Vec<Picture>,
}

impl Model {
    pub fn day(&self, date: NaiveDate) -> Option<&Day> {
        let first = self.days.first()?.date;
        let i = usize::try_from(days_between(first, date)).ok()?;
        self.days.get(i)
    }

    pub fn is_empty(&self) -> bool {
        !self.days.iter().any(|d| d.effort() + d.away > 0)
    }

    /// Unix ms of `d`'s midnight.
    pub fn midnight(&self, d: NaiveDate) -> i64 {
        midnight_ms(self.tz, d)
    }
}

pub fn build(
    tz: Tz,
    end: NaiveDate,
    history: &HistoryResponse,
    rollups: Option<&RollupsResponse>,
    pictures: Vec<Picture>,
) -> Model {
    let official: HashMap<&str, _> = history.days.iter().map(|d| (d.date.as_str(), d)).collect();
    let rolled: HashMap<&str, &DayRollup> = rollups
        .map(|r| r.days.iter().map(|d| (d.date.as_str(), d)).collect())
        .unwrap_or_default();
    let summaries: HashMap<&str, &str> = history
        .summaries
        .iter()
        .map(|s| (s.date.as_str(), s.text.as_str()))
        .collect();

    let worked = history
        .days
        .iter()
        .filter(|d| {
            d.projects
                .iter()
                .any(|p| p.human_seconds + p.ai_assisted_seconds > 0)
        })
        .filter_map(|d| parse_iso(&d.date))
        .min();
    let since = worked
        .or_else(|| rolled.keys().filter_map(|d| parse_iso(d)).min())
        .unwrap_or(end)
        .min(end);
    let first = since.max(add_days(end, -(SPAN_DAYS - 1)));

    let mut days = Vec::new();
    let mut date = first;
    while date <= end {
        let key = iso(date);
        let mut d = Day {
            date,
            r: rolled
                .get(key.as_str())
                .map(|r| (*r).clone())
                .unwrap_or_else(|| DayRollup {
                    date: key.clone(),
                    ..DayRollup::default()
                }),
        };
        // The server's credited time wins over what a rollup estimated.
        d.hand = 0;
        d.ai = 0;
        d.test = 0;
        d.away = 0;
        d.checkins = 0;
        for p in &mut d.projects {
            p.hand = 0;
            p.ai = 0;
            p.test = 0;
            p.away = 0;
        }
        if let Some(o) = official.get(key.as_str()) {
            for op in &o.projects {
                let p = d.r.project_mut(&op.project);
                p.hand = op.human_seconds;
                p.ai = op.ai_assisted_seconds;
                p.test = op.testing_seconds;
                p.away = op.unattended_seconds;
                d.hand += op.human_seconds;
                d.ai += op.ai_assisted_seconds;
                d.test += op.testing_seconds;
                d.away += op.unattended_seconds;
                d.checkins += op.checkins;
            }
            // Agents in several projects at once are away for one stretch of time.
            if let Some(away) = o.unattended_seconds {
                d.away = away;
            }
        }
        if history.kept.is_some() {
            d.ai_lines_checked = 0;
            d.ai_lines_kept = 0;
            for p in &mut d.projects {
                p.ai_lines_checked = 0;
                p.ai_lines_kept = 0;
            }
        }
        d.projects.sort_by_key(|p| std::cmp::Reverse(p.effort()));
        if let Some(s) = summaries.get(key.as_str()) {
            d.summary = Some((*s).to_string());
        }
        days.push(d);
        date = add_days(date, 1);
    }
    let mut m = Model {
        tz,
        end,
        since,
        days,
        detailed: rollups.is_some(),
        pictures,
    };
    for k in history.kept.iter().flatten() {
        let Some(date) = parse_iso(&k.date) else {
            continue;
        };
        let Some(first) = m.days.first().map(|d| d.date) else {
            break;
        };
        let Some(d) = usize::try_from(days_between(first, date))
            .ok()
            .and_then(|i| m.days.get_mut(i))
        else {
            continue;
        };
        d.ai_lines_checked += k.lines;
        d.ai_lines_kept += k.kept;
        let p = d.r.project_mut(&k.project);
        p.ai_lines_checked += k.lines;
        p.ai_lines_kept += k.kept;
    }
    m
}

/// Name and seconds, the rows of a ranking.
#[derive(Debug, Clone, PartialEq)]
pub struct Share {
    pub name: String,
    pub seconds: u64,
    /// The "Other" row: time in none of the named ones.
    pub other: bool,
}

/// Several days' maps added up, largest first (ties keep the order they first showed up in).
pub fn sum_maps<'a>(maps: impl IntoIterator<Item = &'a BTreeMap<String, u64>>) -> Vec<Share> {
    let mut order: Vec<Share> = Vec::new();
    let mut at: HashMap<&'a str, usize> = HashMap::new();
    for m in maps {
        for (k, v) in m {
            match at.get(k.as_str()) {
                Some(&i) => order[i].seconds += v,
                None => {
                    at.insert(k.as_str(), order.len());
                    order.push(Share {
                        name: k.clone(),
                        seconds: *v,
                        other: false,
                    });
                }
            }
        }
    }
    order.sort_by_key(|s| std::cmp::Reverse(s.seconds));
    order
}

/// The top `n` of `shares` of `total` seconds. When some of `total` is in none of them (time with
/// no language: a terminal, an agent chat, a file type nobody named), the last place goes to an
/// "Other" row holding that and whatever ranked below, so the rows add up.
pub fn with_other(shares: Vec<Share>, total: u64, n: usize) -> Vec<Share> {
    let named: u64 = shares.iter().map(|s| s.seconds).sum();
    if (total as i64) - (named as i64) < 60 {
        return shares.into_iter().take(n).collect();
    }
    let mut top: Vec<Share> = shares.into_iter().take(n.saturating_sub(1)).collect();
    let shown: u64 = top.iter().map(|s| s.seconds).sum();
    top.push(Share {
        name: "Other".into(),
        seconds: total.saturating_sub(shown),
        other: true,
    });
    top
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Range {
    Week,
    Month,
    All,
}

impl Range {
    pub const ALL: [Range; 3] = [Range::Week, Range::Month, Range::All];

    pub fn parse(s: Option<&str>) -> Option<Range> {
        match s? {
            "7d" => Some(Range::Week),
            "30d" => Some(Range::Month),
            "all" => Some(Range::All),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Range::Week => "7d",
            Range::Month => "30d",
            Range::All => "all",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Range::Week => "7 days",
            Range::Month => "30 days",
            Range::All => "All time",
        }
    }

    pub fn days(self) -> Option<usize> {
        match self {
            Range::Week => Some(7),
            Range::Month => Some(30),
            Range::All => None,
        }
    }
}

/// The last `span` items of `xs`, or all of them.
pub fn last<T>(xs: &[T], span: Option<usize>) -> &[T] {
    match span {
        Some(n) => &xs[xs.len().saturating_sub(n)..],
        None => xs,
    }
}

/// Time by kind: the three that make effort, and what isn't counted.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Split {
    pub hand: u64,
    pub ai: u64,
    pub test: u64,
    pub away: u64,
}

impl Split {
    pub fn effort(&self) -> u64 {
        self.hand + self.ai + self.test
    }

    pub fn add(&mut self, o: &Split) {
        self.hand += o.hand;
        self.ai += o.ai;
        self.test += o.test;
        self.away += o.away;
    }

    /// Hands-on, Watching and Testing as whole percents of effort, which add up to 100.
    pub fn percents(&self) -> [u64; 3] {
        let effort = self.effort();
        if effort == 0 {
            return [0; 3];
        }
        let hand = super::text::share(self.hand, effort);
        let test = super::text::share(self.test, effort).min(100 - hand);
        [hand, 100 - hand - test, test]
    }
}

impl From<&DayRollup> for Split {
    fn from(d: &DayRollup) -> Split {
        Split {
            hand: d.hand,
            ai: d.ai,
            test: d.test,
            away: d.away,
        }
    }
}

impl From<&ProjectDay> for Split {
    fn from(p: &ProjectDay) -> Split {
        Split {
            hand: p.hand,
            ai: p.ai,
            test: p.test,
            away: p.away,
        }
    }
}

pub struct ProjectEffort {
    pub name: String,
    pub time: Split,
}

pub struct Steering {
    pub reprompts: Option<f64>,
    pub reprompts_before: Option<f64>,
    pub kept_ai: Option<u64>,
    pub checkins: u64,
    pub own_code: Option<u64>,
    pub rework: u64,
    /// Failed tool calls you steered the agent through.
    pub fix_loops: u64,
}

pub struct Overview<'a> {
    pub slice: &'a [Day],
    pub time: Split,
    pub counted: u64,
    pub active_days: usize,
    pub best_day: Option<&'a Day>,
    pub projects: Vec<ProjectEffort>,
    pub languages: Vec<Share>,
    pub tools: Vec<Share>,
    pub steering: Steering,
    pub tokens: u64,
    pub cost: f64,
}

/// The first of `xs` with the most of `f`, if any has more than zero.
pub fn top_by<T>(xs: impl IntoIterator<Item = T>, f: impl Fn(&T) -> u64) -> Option<T> {
    let mut best: Option<(u64, T)> = None;
    for x in xs {
        let v = f(&x);
        if v > best.as_ref().map_or(0, |b| b.0) {
            best = Some((v, x));
        }
    }
    best.map(|b| b.1)
}

/// Days from a week before the range's start to a week before today: AI-written code is judged
/// a week after it was written.
fn kept_window(m: &Model, span: Option<usize>) -> Vec<&Day> {
    match span {
        Some(n) => {
            let n = n as i64;
            let (lo, hi) = (add_days(m.end, -n - 6), add_days(m.end, -7));
            m.days
                .iter()
                .filter(|d| d.date >= lo && d.date <= hi)
                .collect()
        }
        None => m.days.iter().collect(),
    }
}

pub fn overview(m: &Model, range: Range) -> Overview<'_> {
    let span = range.days();
    let slice = last(&m.days, span);
    let sum = |f: &dyn Fn(&Day) -> u64, ds: &[Day]| ds.iter().map(f).sum::<u64>();
    let mut time = Split::default();
    for d in slice {
        time.add(&Split::from(&d.r));
    }
    let counted = time.effort();
    let best_day = top_by(slice.iter(), |d| d.effort());

    let mut projects: Vec<ProjectEffort> = Vec::new();
    for d in slice {
        for p in &d.projects {
            let name = project_name(&p.project);
            match projects.iter_mut().find(|x| x.name == name) {
                Some(row) => row.time.add(&p.into()),
                None => projects.push(ProjectEffort {
                    name: name.to_string(),
                    time: p.into(),
                }),
            }
        }
    }
    projects.retain(|p| p.time.effort() > 0);

    let reprompts = |ds: &[Day]| ratio(sum(&|d| d.reprompts, ds), sum(&|d| d.tasks, ds));
    let before: &[Day] = match span {
        Some(n) => {
            let len = m.days.len();
            &m.days[len.saturating_sub(2 * n)..len.saturating_sub(n)]
        }
        None => &[],
    };
    let kept = kept_window(m, span);
    let own = sum(&|d| d.own_lines, slice);
    let agent = sum(&|d| d.agent_lines, slice);
    Overview {
        slice,
        time,
        counted,
        active_days: slice.iter().filter(|d| d.effort() > 0).count(),
        best_day,
        projects,
        languages: with_other(sum_maps(slice.iter().map(|d| &d.languages)), counted, 6),
        tools: sum_maps(slice.iter().map(|d| &d.tools))
            .into_iter()
            .take(6)
            .collect(),
        steering: Steering {
            reprompts: reprompts(slice),
            reprompts_before: if before.is_empty() {
                None
            } else {
                reprompts(before)
            },
            kept_ai: pct(
                kept.iter().map(|d| d.ai_lines_kept).sum(),
                kept.iter().map(|d| d.ai_lines_checked).sum(),
            ),
            checkins: sum(&|d| d.checkins, slice),
            own_code: pct(own, own + agent),
            rework: sum(&|d| d.rework_rounds, slice),
            fix_loops: sum(&|d| d.fix_loops, slice),
        },
        tokens: sum(&|d| tokens_of(&d.tokens), slice),
        cost: slice.iter().map(|d| d.cost_usd).sum(),
    }
}

pub struct Streaks {
    pub current: u64,
    pub best: u64,
    pub weekday: Weekday,
    pub typical: f64,
}

/// The streak counts back from today, but an empty today doesn't break it: today isn't over,
/// so until something is counted the run that ended yesterday stands.
pub fn streaks(m: &Model) -> Streaks {
    let (mut best, mut run, mut to_yesterday) = (0, 0, 0);
    for d in &m.days {
        to_yesterday = run;
        run = if d.effort() > 0 { run + 1 } else { 0 };
        best = best.max(run);
    }
    // Sunday first, as the app counts them.
    let (mut sums, mut counts) = ([0u64; 7], [0u64; 7]);
    for d in &m.days {
        let w = d.date.weekday().num_days_from_sunday() as usize;
        sums[w] += d.effort();
        counts[w] += 1;
    }
    let avg: Vec<f64> = (0..7)
        .map(|i| sums[i] as f64 / counts[i].max(1) as f64)
        .collect();
    let mut top = 0;
    for i in 1..7 {
        if avg[i] > avg[top] {
            top = i;
        }
    }
    let weekday = [
        Weekday::Sun,
        Weekday::Mon,
        Weekday::Tue,
        Weekday::Wed,
        Weekday::Thu,
        Weekday::Fri,
        Weekday::Sat,
    ][top];
    Streaks {
        current: if run > 0 { run } else { to_yesterday },
        best,
        weekday,
        typical: avg[top],
    }
}

/// What Byte says on Today.
pub fn byte_line(m: &Model) -> String {
    use super::text::dur;
    let t = m.day(m.end);
    let y = m.day(add_days(m.end, -1));
    let effort = t.map_or(0, |d| d.effort());
    let before = y.map_or(0, |d| d.effort());
    let rate = |d: Option<&Day>| d.and_then(|d| ratio(d.reprompts, d.tasks));
    let (now, then) = (rate(t), rate(y));
    let streak = streaks(m).current;
    if effort == 0 {
        return "Nothing counted yet today. Your first prompt or keystroke starts the clock."
            .into();
    }
    if let (Some(now), Some(then)) = (now, then) {
        if then > 0.0 && now <= then * 0.85 {
            return format!(
                "You reprompted {}% less than yesterday. Good steering.",
                ((1.0 - now / then) * 100.0).round()
            );
        }
    }
    if before > 0 && effort > before {
        return format!(
            "{} more effort than yesterday already.",
            dur((effort - before) as f64)
        );
    }
    if streak >= 3 {
        return format!("{streak} days in a row. Keep it going.");
    }
    format!("{} of effort so far today.", dur(effort as f64))
}

pub fn timeline_weeks(m: &Model) -> usize {
    let days = days_between(m.since, m.end) + 1;
    (((days as f64) / 7.0).ceil() as usize).clamp(4, 52)
}

pub struct ProjectRow {
    pub name: String,
    pub stack: Vec<String>,
    pub total_seconds: u64,
    pub week_seconds: u64,
    pub today_seconds: u64,
    /// Minutes of effort per week, oldest first.
    pub weeks: Vec<u64>,
    pub time: Split,
    pub active_days: usize,
    pub last_ts: Option<i64>,
}

pub fn project_list(m: &Model) -> Vec<ProjectRow> {
    let mut per: Vec<(String, Vec<(NaiveDate, &ProjectDay)>)> = Vec::new();
    for d in &m.days {
        for p in &d.projects {
            let name = project_name(&p.project);
            match per.iter_mut().find(|(n, _)| n == name) {
                Some((_, rows)) => rows.push((d.date, p)),
                None => per.push((name.to_string(), vec![(d.date, p)])),
            }
        }
    }
    let weeks = timeline_weeks(m);
    let week_from = add_days(m.end, -6);
    per.into_iter()
        .map(|(name, rows)| {
            let worked: Vec<&(NaiveDate, &ProjectDay)> =
                rows.iter().filter(|(_, p)| p.effort() > 0).collect();
            let mut time = Split::default();
            for (_, p) in &rows {
                time.add(&(*p).into());
            }
            let mut bins = vec![0f64; weeks];
            for (date, p) in &worked {
                let back = (days_between(*date, m.end) / 7) as usize;
                if back < weeks {
                    bins[weeks - 1 - back] += p.effort() as f64 / 60.0;
                }
            }
            let langs = sum_maps(rows.iter().map(|(_, p)| &p.languages));
            let tool = sum_maps(rows.iter().map(|(_, p)| &p.tools))
                .into_iter()
                .next();
            let mut stack: Vec<String> = langs.into_iter().take(2).map(|s| s.name).collect();
            stack.extend(tool.map(|t| t.name));
            let last_day = worked.last().map(|(d, _)| *d);
            let last_ts = rows
                .iter()
                .filter_map(|(_, p)| p.last_ts)
                .max()
                .filter(|&t| t > 0)
                .or_else(|| last_day.map(|d| m.midnight(d) + DAY_MS / 2));
            let mut dates: Vec<NaiveDate> = worked.iter().map(|(d, _)| *d).collect();
            dates.dedup();
            ProjectRow {
                name,
                stack,
                total_seconds: time.effort(),
                week_seconds: worked
                    .iter()
                    .filter(|(d, _)| *d >= week_from)
                    .map(|(_, p)| p.effort())
                    .sum(),
                today_seconds: worked
                    .iter()
                    .filter(|(d, _)| *d == m.end)
                    .map(|(_, p)| p.effort())
                    .sum(),
                weeks: bins.into_iter().map(|b| b.round() as u64).collect(),
                time,
                active_days: dates.len(),
                last_ts,
            }
        })
        .filter(|p| p.total_seconds > 0)
        .collect()
}

/// One day of a project, with its check-ins and the whole day's cost beside it.
pub struct ProjectDayRow {
    pub date: NaiveDate,
    pub p: ProjectDay,
    pub checkins: u64,
}

pub enum LogEntry<'a> {
    Session {
        at: String,
        end: String,
        seconds: u64,
        counted: bool,
        prompts: u64,
    },
    Marker {
        at: String,
        marker: &'a Marker,
    },
}

pub struct LogDay<'a> {
    pub date: NaiveDate,
    pub seconds: u64,
    /// Oldest first.
    pub entries: Vec<LogEntry<'a>>,
}

pub struct ProjectDetail<'a> {
    pub rows: Vec<ProjectDayRow>,
    pub log: Vec<LogDay<'a>>,
    pub last_ts: Option<i64>,
}

/// The most days the project log holds.
pub const LOG_DAYS: usize = 60;

pub fn project_detail<'a>(m: &'a Model, name: &str) -> Option<ProjectDetail<'a>> {
    let mine = |p: &Option<String>| project_name(p) == name;
    let rows: Vec<ProjectDayRow> = m
        .days
        .iter()
        .map(|d| ProjectDayRow {
            date: d.date,
            p: d.projects
                .iter()
                .find(|p| mine(&p.project))
                .cloned()
                .unwrap_or_else(|| ProjectDay {
                    project: Some(name.to_string()),
                    ..ProjectDay::default()
                }),
            checkins: d
                .markers
                .iter()
                .filter(|k| k.kind == MarkerKind::Checkin && mine(&k.project))
                .count() as u64,
        })
        .collect();
    let mut log = Vec::new();
    for (i, d) in m.days.iter().enumerate().rev() {
        if log.len() >= LOG_DAYS {
            break;
        }
        let d_end = m.midnight(add_days(d.date, 1)) - 60_000;
        let mut timed: Vec<(i64, LogEntry<'a>)> = d
            .blocks
            .iter()
            .filter(|b| mine(&b.project))
            .map(|b: &Block| {
                let end = b.end.min(d_end);
                (
                    b.start,
                    LogEntry::Session {
                        at: super::text::hhmm(m.tz, b.start),
                        end: super::text::hhmm(m.tz, end),
                        seconds: if b.counted {
                            b.seconds
                        } else {
                            (((end - b.start) as f64) / 1000.0).round().max(0.0) as u64
                        },
                        counted: b.counted,
                        prompts: b.prompts,
                    },
                )
            })
            .collect();
        timed.extend(d.markers.iter().filter(|k| mine(&k.project)).map(|k| {
            (
                k.ts,
                LogEntry::Marker {
                    at: super::text::hhmm(m.tz, k.ts),
                    marker: k,
                },
            )
        }));
        if timed.is_empty() {
            continue;
        }
        timed.sort_by_key(|t| t.0);
        log.push(LogDay {
            date: d.date,
            seconds: rows[i].p.effort(),
            entries: timed.into_iter().map(|t| t.1).collect(),
        });
    }
    if log.is_empty() && !rows.iter().any(|r| r.p.effort() + r.p.away > 0) {
        return None;
    }
    let last_ts = rows
        .iter()
        .filter_map(|r| r.p.last_ts)
        .max()
        .filter(|&t| t > 0);
    Some(ProjectDetail { rows, log, last_ts })
}

fn facts_line(d: &Day) -> String {
    use super::text::{dur, plural};
    let top: Vec<String> = d
        .projects
        .iter()
        .filter(|p| p.effort() > 0)
        .take(2)
        .map(|p| format!("{} on {}", dur(p.effort() as f64), project_name(&p.project)))
        .collect();
    let parts: Vec<String> = [
        top.join(", "),
        if d.prompts > 0 {
            plural(d.prompts, "prompt")
        } else {
            String::new()
        },
        if d.commits > 0 {
            plural(d.commits, "commit")
        } else {
            String::new()
        },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect();
    if parts.is_empty() {
        "A little time counted.".into()
    } else {
        format!("{}.", parts.join(", "))
    }
}

pub struct Recap {
    pub date: NaiveDate,
    pub time: Split,
    pub checkins: u64,
    /// Name and effort, largest first.
    pub projects: Vec<(String, u64)>,
    pub summary: String,
}

impl Recap {
    pub fn effort(&self) -> u64 {
        self.time.effort()
    }
}

/// Each day from `from` to `to` (no later than today, no earlier than the first), oldest first.
pub fn recaps(m: &Model, from: NaiveDate, to: NaiveDate) -> Vec<Recap> {
    let mut out = Vec::new();
    let mut date = to.min(m.end);
    while date >= from && date >= m.since {
        let d = m.day(date);
        let effort = d.map_or(0, |d| d.effort());
        let mut projects: Vec<(String, u64)> = d
            .map(|d| {
                d.projects
                    .iter()
                    .filter(|p| p.effort() > 0)
                    .map(|p| (project_name(&p.project).to_string(), p.effort()))
                    .collect()
            })
            .unwrap_or_default();
        projects.sort_by_key(|p| std::cmp::Reverse(p.1));
        out.push(Recap {
            date,
            time: d.map_or(Split::default(), |d| Split::from(&d.r)),
            checkins: d.map_or(0, |d| d.checkins),
            projects,
            summary: match d {
                Some(d) if effort > 0 => d.summary.clone().unwrap_or_else(|| facts_line(d)),
                _ => "Nothing tracked.".into(),
            },
        });
        date = add_days(date, -1);
    }
    out.reverse();
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Week,
    Month,
}

/// The week or month `back` periods before the current one.
pub fn period(unit: Unit, back: i64, today: NaiveDate) -> (NaiveDate, NaiveDate) {
    match unit {
        Unit::Week => {
            let from = add_days(super::text::monday(today), -7 * back);
            (from, add_days(from, 6))
        }
        Unit::Month => {
            let months = i64::from(today.year()) * 12 + i64::from(today.month0()) - back;
            let (y, m0) = (months.div_euclid(12) as i32, months.rem_euclid(12) as u32);
            let first = NaiveDate::from_ymd_opt(y, m0 + 1, 1).unwrap_or(today);
            let next = if m0 == 11 {
                NaiveDate::from_ymd_opt(y + 1, 1, 1)
            } else {
                NaiveDate::from_ymd_opt(y, m0 + 2, 1)
            }
            .unwrap_or(today);
            (first, add_days(next, -1))
        }
    }
}

/// What a week or month is compared with: the whole one before it, or, while it is still going,
/// as much of the one before as has passed of this one.
pub fn same_stretch_before(unit: Unit, back: i64, today: NaiveDate) -> (NaiveDate, NaiveDate) {
    let (from, _) = period(unit, back, today);
    let (before, last) = period(unit, back + 1, today);
    if back > 0 {
        return (before, last);
    }
    let passed = (today - from).num_days();
    // The month before can be shorter than what has passed of this one.
    (before, add_days(before, passed).min(last))
}

/// The picture of the snapshot taken at `ts`: the one with its exact time, or else the nearest one
/// within [`MATCH_MS`], for pictures stored under their own clock.
fn picture_at(pictures: &[Picture], ts: i64) -> Option<&Picture> {
    pictures
        .iter()
        .filter(|p| (p.ts - ts).abs() < MATCH_MS)
        .min_by_key(|p| (p.ts - ts).abs())
}

pub struct Snapshot<'a> {
    pub date: NaiveDate,
    pub at: String,
    pub ts: i64,
    pub picture: Option<i64>,
    /// The picture was checked against the commitment the snapshot carried when taken.
    pub verified: bool,
    pub project: String,
    pub branch: &'a str,
    pub commit: &'a str,
    pub files: u32,
    /// The counted session it was taken in, `HH:MM–HH:MM`.
    pub window: String,
}

/// Every snapshot, newest first.
pub fn snapshots(m: &Model) -> Vec<Snapshot<'_>> {
    use super::text::hhmm;
    let mut out: Vec<Snapshot<'_>> =
        m.days
            .iter()
            .flat_map(|d| {
                d.markers
                    .iter()
                    .filter(|k| k.kind == MarkerKind::Snapshot)
                    .map(move |k| {
                        let block = d.blocks.iter().find(|b| {
                            b.counted && b.start <= k.ts + 60_000 && b.end >= k.ts - 60_000
                        });
                        let picture = picture_at(&m.pictures, k.ts);
                        Snapshot {
                            date: d.date,
                            at: hhmm(m.tz, k.ts),
                            ts: k.ts,
                            picture: picture.map(|p| p.ts),
                            verified: picture.is_some_and(|p| p.verified),
                            project: project_name(&k.project).to_string(),
                            branch: k.branch.as_deref().unwrap_or(""),
                            commit: k.commit.as_deref().unwrap_or(""),
                            files: k.files_changed.unwrap_or(0),
                            window: block.map_or_else(
                                || "–".to_string(),
                                |b| format!("{}–{}", hhmm(m.tz, b.start), hhmm(m.tz, b.end)),
                            ),
                        }
                    })
            })
            .collect();
    out.sort_by_key(|s| std::cmp::Reverse(s.ts));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use hindsight_core::api::{HistoryDay, HistoryProject};

    fn date(s: &str) -> NaiveDate {
        parse_iso(s).unwrap()
    }

    fn history(days: &[(&str, Option<&str>, u64, u64)]) -> HistoryResponse {
        let mut out: Vec<HistoryDay> = Vec::new();
        for (d, p, h, a) in days {
            let proj = HistoryProject {
                project: p.map(Into::into),
                human_seconds: *h,
                ai_assisted_seconds: *a,
                testing_seconds: 0,
                unattended_seconds: 0,
                checkins: 0,
            };
            match out.iter_mut().find(|x| x.date == *d) {
                Some(x) => x.projects.push(proj),
                None => out.push(HistoryDay {
                    unattended_seconds: None,
                    date: (*d).into(),
                    projects: vec![proj],
                }),
            }
        }
        HistoryResponse {
            days: out,
            kept: None,
            summaries: Vec::new(),
        }
    }

    #[test]
    fn official_time_wins_and_days_run_to_today() {
        let h = history(&[
            ("2026-11-20", Some("hindsight"), 600, 1200),
            ("2026-11-22", None, 60, 0),
        ]);
        let r = RollupsResponse {
            days: vec![DayRollup {
                date: "2026-11-20".into(),
                hand: 9999,
                prompts: 4,
                ..DayRollup::default()
            }],
        };
        let m = build(chrono_tz::UTC, date("2026-11-24"), &h, Some(&r), Vec::new());
        assert_eq!(m.since, date("2026-11-20"));
        assert_eq!(m.days.len(), 5);
        let d = m.day(date("2026-11-20")).unwrap();
        assert_eq!((d.hand, d.ai, d.prompts), (600, 1200, 4));
        assert_eq!(m.day(date("2026-11-22")).unwrap().projects[0].project, None);
        assert!(m.day(date("2026-11-25")).is_none());
    }

    #[test]
    fn streaks_count_back_from_today() {
        let h = history(&[
            ("2026-11-18", Some("a"), 60, 0),
            ("2026-11-20", Some("a"), 60, 0),
            ("2026-11-21", Some("a"), 60, 0),
            ("2026-11-22", Some("a"), 60, 0),
        ]);
        let m = build(chrono_tz::UTC, date("2026-11-22"), &h, None, Vec::new());
        let s = streaks(&m);
        assert_eq!((s.current, s.best), (3, 3));

        // Nothing counted yet today: yesterday's run still stands.
        let m = build(chrono_tz::UTC, date("2026-11-23"), &h, None, Vec::new());
        assert_eq!(streaks(&m).current, 3);

        // A whole day missed: the run is over.
        let m = build(chrono_tz::UTC, date("2026-11-24"), &h, None, Vec::new());
        assert_eq!(streaks(&m).current, 0);
    }

    #[test]
    fn other_holds_what_no_language_named() {
        let shares = vec![
            Share {
                name: "Rust".into(),
                seconds: 600,
                other: false,
            },
            Share {
                name: "TS".into(),
                seconds: 300,
                other: false,
            },
        ];
        let rows = with_other(shares.clone(), 1000, 6);
        assert_eq!(rows.len(), 3);
        assert!(rows[2].other);
        assert_eq!(rows[2].seconds, 100);
        assert_eq!(with_other(shares, 930, 6).len(), 2);
    }

    #[test]
    fn periods_are_weeks_from_monday_and_whole_months() {
        let today = date("2026-11-26");
        assert_eq!(
            period(Unit::Week, 0, today),
            (date("2026-11-23"), date("2026-11-29"))
        );
        assert_eq!(
            period(Unit::Week, 1, today),
            (date("2026-11-16"), date("2026-11-22"))
        );
        assert_eq!(
            period(Unit::Month, 0, today),
            (date("2026-11-01"), date("2026-11-30"))
        );
        assert_eq!(
            period(Unit::Month, 11, today),
            (date("2025-12-01"), date("2025-12-31"))
        );
    }

    #[test]
    fn a_period_is_compared_with_the_same_stretch_before() {
        // A whole month against a whole month, however many days each has.
        let today = date("2026-12-27");
        assert_eq!(
            same_stretch_before(Unit::Month, 1, today),
            (date("2026-10-01"), date("2026-10-31"))
        );
        assert_eq!(
            same_stretch_before(Unit::Month, 0, today),
            (date("2026-11-01"), date("2026-11-27"))
        );
        // The 31st of March against all of February, not into March.
        assert_eq!(
            same_stretch_before(Unit::Month, 0, date("2027-03-31")),
            (date("2027-02-01"), date("2027-02-28"))
        );
        assert_eq!(
            same_stretch_before(Unit::Week, 0, date("2026-11-26")),
            (date("2026-11-16"), date("2026-11-19"))
        );
    }

    #[test]
    fn two_snapshots_close_together_keep_their_own_pictures() {
        let p = |ts| Picture {
            ts,
            verified: false,
        };
        let all = [p(10_000), p(13_000)];
        assert_eq!(picture_at(&all, 13_000).map(|p| p.ts), Some(13_000));
        assert_eq!(picture_at(&all, 10_000).map(|p| p.ts), Some(10_000));
        assert_eq!(picture_at(&all, 12_000).map(|p| p.ts), Some(13_000));
        assert!(picture_at(&all, 19_000).is_none());
    }

    #[test]
    fn recaps_stop_at_today_and_the_first_day() {
        let h = history(&[("2026-11-24", Some("a"), 120, 0)]);
        let m = build(chrono_tz::UTC, date("2026-11-26"), &h, None, Vec::new());
        let r = recaps(&m, date("2026-11-23"), date("2026-11-29"));
        assert_eq!(
            r.iter().map(|r| r.date).collect::<Vec<_>>(),
            [date("2026-11-24"), date("2026-11-25"), date("2026-11-26")]
        );
        assert_eq!(r[0].summary, "2m on a.");
        assert_eq!(r[1].summary, "Nothing tracked.");
    }
}
