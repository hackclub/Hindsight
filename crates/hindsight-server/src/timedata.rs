//! One person's time as other programs read it: the Review API (`crate::review`, someone
//! else's, with a promoted key) and `/api/v1/my/*` (`crate::my`, your own). Everything comes
//! from what the server computed itself: `credited_minutes` for time, the rollups the
//! dashboard draws for how the work went, and commit events for commit markers.
//!
//! Never read here: answers to Byte and notes, snapshot pictures, day summaries, dashboard
//! settings.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use hindsight_core::api::{
    BucketProject, CommitMarker, ProjectSummary, ProjectTime, PromptCounts, Span, TimeBucket,
    TimeFigures, TimeReport, TimeTotals, WorkFigures,
};
use hindsight_core::rollup::DayRollup;
use hindsight_core::Event;
use sqlx::types::Json as SqlJson;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// Longest window any of these answers covers, as in `stats.rs`.
pub const MAX_RANGE_DAYS: i64 = 366;
/// Most projects one request can name.
pub const MAX_PROJECTS: usize = 50;
/// How long after a window's end every device needs a receipt for its time to be final: an
/// event sealed after a receipt can't be dated more than the receipt slack before it, and
/// a new event changes credit at most [`crate::credit::LOOKBEHIND`] back.
pub const FINAL_MARGIN: Duration =
    Duration::seconds(hindsight_core::receipt::RECEIPT_SLACK_SECS + 6 * 3600);

/// A `[start, end)` window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// Whether `d` is a year anyone could mean. Dates far outside can't be added to without
/// overflowing, and Postgres can't hold them.
pub fn sane_date(d: NaiveDate) -> bool {
    (2000..=2100).contains(&d.year())
}

/// An instant: RFC 3339, or a `YYYY-MM-DD` day (its UTC midnight, or the one after for an
/// end, so an end date is inclusive).
fn instant(s: &str, is_end: bool) -> Result<DateTime<Utc>, String> {
    let s = s.trim();
    let far = || "times must be between 2000 and 2100".to_string();
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        let t = t.with_timezone(&Utc);
        return sane_date(t.date_naive()).then_some(t).ok_or_else(far);
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        if !sane_date(d) {
            return Err(far());
        }
        let midnight = d.and_hms_opt(0, 0, 0).unwrap_or_default().and_utc();
        return Ok(if is_end {
            midnight + Duration::days(1)
        } else {
            midnight
        });
    }
    Err(format!(
        "`{}` isn't a time: use RFC 3339 (2026-11-30T14:00:00Z) or a date (2026-11-30)",
        s.chars().take(40).collect::<String>()
    ))
}

/// The window from `start` and `end`: the last `default_days` up to now when they're
/// missing, at most [`MAX_RANGE_DAYS`] long.
pub fn window(
    start: Option<&str>,
    end: Option<&str>,
    default_days: i64,
    now: DateTime<Utc>,
) -> Result<Window, String> {
    let end = match end.filter(|s| !s.trim().is_empty()) {
        Some(s) => instant(s, true)?,
        None => now,
    };
    let start = match start.filter(|s| !s.trim().is_empty()) {
        Some(s) => instant(s, false)?,
        None => end - Duration::days(default_days),
    };
    if end <= start {
        return Err("end must be after start".into());
    }
    if end - start > Duration::days(MAX_RANGE_DAYS) {
        return Err(format!("range too large (max {MAX_RANGE_DAYS} days)"));
    }
    Ok(Window { start, end })
}

/// Project names from `a,b,c`, as given, without blanks or repeats (ignoring case).
pub fn project_list(raw: Option<&str>) -> Result<Vec<String>, String> {
    project_names(raw.unwrap_or_default().split(','))
}

/// `names` as given, checked, without blanks or repeats (ignoring case).
pub fn project_names<'a>(names: impl Iterator<Item = &'a str>) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for name in names.map(str::trim) {
        if name.is_empty() || out.iter().any(|o| o.to_lowercase() == name.to_lowercase()) {
            continue;
        }
        if name.chars().count() > 100 {
            return Err("project names are at most 100 characters".into());
        }
        out.push(name.to_string());
    }
    if out.len() > MAX_PROJECTS {
        return Err(format!("at most {MAX_PROJECTS} projects at a time"));
    }
    Ok(out)
}

/// One project name, if given.
pub fn one_project(raw: Option<&str>) -> Result<Option<String>, String> {
    let mut list = project_list(raw)?;
    if list.len() > 1 {
        return Err("name one project (or none for all)".into());
    }
    Ok(list.pop())
}

/// How names are matched: trimmed and ignoring case.
fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

fn lowered(names: &[String]) -> Vec<String> {
    names.iter().map(|n| key(n)).collect()
}

/// `credit::project_name` stores time with no project as `unknown`.
fn project_or_none(name: String) -> Option<String> {
    (name != "unknown").then_some(name)
}

fn secs(v: i64) -> u64 {
    v.max(0) as u64
}

/// Every project with credited time, all time, most recently worked on first.
pub async fn projects(pool: &PgPool, user_id: Uuid) -> AppResult<Vec<ProjectSummary>> {
    type Row = (
        String,
        Option<String>,
        DateTime<Utc>,
        DateTime<Utc>,
        i64,
        i64,
        i64,
        i64,
        i64,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT p.name, p.repo_url, min(c.minute), max(c.minute),
                SUM(c.hands_on_s)::bigint, SUM(c.watching_s)::bigint,
                SUM(c.testing_s)::bigint, SUM(c.unattended_s)::bigint, SUM(c.checkins)::bigint
         FROM credited_minutes c JOIN projects p ON p.id = c.project_id
         WHERE c.user_id = $1
         GROUP BY p.id
         ORDER BY max(c.minute) DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(name, repo_url, first, last, h, w, t, u, c)| ProjectSummary {
                name: project_or_none(name),
                repo_url,
                first_minute: first,
                last_minute: last,
                time: TimeFigures::new(secs(h), secs(w), secs(t), secs(u), secs(c)),
            },
        )
        .collect())
}

/// Whether no event can change `user_id`'s time before `end` any more: every device signed
/// in has sealed a receipt at least [`FINAL_MARGIN`] after it, and everything stored has
/// been credited.
pub async fn is_final(pool: &PgPool, user_id: Uuid, end: DateTime<Utc>) -> AppResult<bool> {
    let settled = end + FINAL_MARGIN;
    if settled > Utc::now() {
        return Ok(false);
    }
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM devices
         WHERE user_id = $1 AND revoked_at IS NULL
           AND (receipt_chained_at IS NULL OR receipt_chained_at < $2)",
    )
    .bind(user_id)
    .bind(settled)
    .fetch_one(pool)
    .await?;
    Ok(open == 0 && !crate::credit::is_pending(pool, user_id).await?)
}

/// Unattended time in `[start, end)` against the clock, in all projects or the `wanted` ones
/// (as [`lowered`] spells them). Agents running in two projects at once are away for one
/// stretch of time, not two, so a minute counts for its longest one.
pub async fn unattended(
    pool: &PgPool,
    user_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    wanted: &[String],
) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT COALESCE(SUM(m.away), 0)::bigint FROM (
             SELECT max(c.unattended_s) AS away
             FROM credited_minutes c JOIN projects p ON p.id = c.project_id
             WHERE c.user_id = $1 AND c.minute >= $2 AND c.minute < $3
               AND (cardinality($4::text[]) = 0 OR lower(trim(p.name)) = ANY($4))
             GROUP BY c.minute
         ) m",
    )
    .bind(user_id)
    .bind(start)
    .bind(end)
    .bind(wanted)
    .fetch_one(pool)
    .await
}

fn pct(part: u64, whole: u64) -> Option<u64> {
    (whole > 0).then(|| (part * 100 + whole / 2) / whole)
}

/// Adds one rollup project-day into running work figures.
fn add_work(w: &mut WorkFigures, p: &hindsight_core::rollup::ProjectDay) {
    w.lines_typed += p.own_lines;
    w.lines_not_typed += p.agent_lines;
    w.rework_rounds += p.rework_rounds;
    w.failures_steered += p.fix_loops;
    w.commits += p.commits;
    for (lang, s) in &p.languages {
        *w.languages.entry(lang.clone()).or_default() += s;
    }
}

fn finish_work(w: &mut WorkFigures) {
    w.code_by_you_pct = pct(w.lines_typed, w.lines_typed + w.lines_not_typed);
    w.ai_code_kept.pct = pct(w.ai_code_kept.kept, w.ai_code_kept.checked);
}

fn add_figures(into: &mut WorkFigures, o: &WorkFigures) {
    into.lines_typed += o.lines_typed;
    into.lines_not_typed += o.lines_not_typed;
    into.rework_rounds += o.rework_rounds;
    into.failures_steered += o.failures_steered;
    into.commits += o.commits;
    into.ai_code_kept.checked += o.ai_code_kept.checked;
    into.ai_code_kept.kept += o.ai_code_kept.kept;
    for (lang, s) in &o.languages {
        *into.languages.entry(lang.clone()).or_default() += s;
    }
}

/// `user_id`'s time in `w`, per project and in total. With `wanted` empty, every project
/// with time; otherwise those projects (matched ignoring case, spelled as asked), and the
/// total is theirs alone.
pub async fn time_report(
    s: &AppState,
    user_id: Uuid,
    w: &Window,
    wanted: &[String],
) -> AppResult<TimeReport> {
    type Row = (String, i64, i64, i64, i64, i64, Option<DateTime<Utc>>);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT p.name, SUM(c.hands_on_s)::bigint, SUM(c.watching_s)::bigint,
                SUM(c.testing_s)::bigint, SUM(c.unattended_s)::bigint, SUM(c.checkins)::bigint,
                max(c.computed_at)
         FROM credited_minutes c JOIN projects p ON p.id = c.project_id
         WHERE c.user_id = $1 AND c.minute >= $2 AND c.minute < $3
           AND (cardinality($4::text[]) = 0 OR lower(trim(p.name)) = ANY($4))
         GROUP BY p.name",
    )
    .bind(user_id)
    .bind(w.start)
    .bind(w.end)
    .bind(lowered(wanted))
    .fetch_all(&s.pool)
    .await?;

    // By matching key: the time, and a spelling to show when the caller named none.
    let mut time: BTreeMap<String, (String, TimeFigures)> = BTreeMap::new();
    let mut computed_at = None;
    for (name, h, wa, t, u, c, at) in rows {
        let entry = time
            .entry(key(&name))
            .or_insert_with(|| (name.clone(), TimeFigures::default()));
        entry.1.add(&TimeFigures::new(
            secs(h),
            secs(wa),
            secs(t),
            secs(u),
            secs(c),
        ));
        computed_at = computed_at.max(at);
    }

    // How the work went: the rollups of the whole UTC days the window touches.
    let day = |t: DateTime<Utc>| {
        t.date_naive()
            .and_hms_opt(0, 0, 0)
            .unwrap_or_default()
            .and_utc()
    };
    let last_day = day(w.end - Duration::milliseconds(1)) + Duration::days(1);
    let rollups = crate::rollups::load(s, user_id, None, "UTC", day(w.start), last_day).await?;
    let mut work: HashMap<String, WorkFigures> = HashMap::new();
    for d in &rollups.days {
        for p in &d.projects {
            let name = crate::credit::project_name(p.project.as_deref());
            add_work(work.entry(key(&name)).or_default(), p);
        }
    }
    let kept: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT p.name, SUM(k.lines)::bigint, SUM(k.kept)::bigint
         FROM kept_lines k JOIN projects p ON p.id = k.project_id
         WHERE k.user_id = $1 AND k.hour >= $2 AND k.hour < $3
         GROUP BY p.name",
    )
    .bind(user_id)
    .bind(w.start)
    .bind(w.end)
    .fetch_all(&s.pool)
    .await?;
    for (name, lines, k) in kept {
        let f = work.entry(key(&name)).or_default();
        f.ai_code_kept.checked += secs(lines);
        f.ai_code_kept.kept += secs(k);
    }

    let names: Vec<(String, String)> = if wanted.is_empty() {
        time.iter()
            .filter(|(_, (_, t))| t.effort_s + t.unattended_s > 0)
            .map(|(k, (shown, _))| (k.clone(), shown.clone()))
            .collect()
    } else {
        wanted.iter().map(|n| (key(n), n.clone())).collect()
    };
    let known: std::collections::HashSet<String> = if wanted.is_empty() {
        time.keys().cloned().collect()
    } else {
        sqlx::query_scalar::<_, String>(
            "SELECT lower(trim(name)) FROM projects WHERE user_id = $1 AND lower(trim(name)) = ANY($2)",
        )
        .bind(user_id)
        .bind(lowered(wanted))
        .fetch_all(&s.pool)
        .await?
        .into_iter()
        .collect()
    };

    let mut total = TimeTotals::default();
    let mut projects = Vec::with_capacity(names.len());
    for (k, shown) in names {
        let t = time.get(&k).map(|(_, t)| *t).unwrap_or_default();
        let mut wf = work.get(&k).cloned().unwrap_or_default();
        total.time.add(&t);
        add_figures(&mut total.work, &wf);
        finish_work(&mut wf);
        projects.push(ProjectTime {
            name: shown,
            found: known.contains(&k),
            time: t,
            work: wf,
        });
    }
    finish_work(&mut total.work);
    total.time.unattended_s =
        secs(unattended(&s.pool, user_id, w.start, w.end, &lowered(wanted)).await?);
    projects.sort_by_key(|p| std::cmp::Reverse(p.time.effort_s));

    Ok(TimeReport {
        start: w.start,
        end: w.end,
        rules_version: crate::credit::rules_fingerprint(&s.cfg.attention()),
        computed_at,
        is_final: is_final(&s.pool, user_id, w.end).await?,
        total,
        projects,
    })
}

/// Contiguous credited minutes, merged per project, oldest first.
pub async fn spans(
    pool: &PgPool,
    user_id: Uuid,
    w: &Window,
    project: Option<&str>,
) -> AppResult<Vec<Span>> {
    let rows: Vec<SpanRow> = sqlx::query_as(
        "SELECT p.name, c.minute, c.hands_on_s, c.watching_s, c.testing_s
         FROM credited_minutes c JOIN projects p ON p.id = c.project_id
         WHERE c.user_id = $1 AND c.minute >= $2 AND c.minute < $3
           AND c.hands_on_s + c.watching_s + c.testing_s > 0
           AND ($4::text IS NULL OR lower(trim(p.name)) = $4)
         ORDER BY p.name, c.minute",
    )
    .bind(user_id)
    .bind(w.start)
    .bind(w.end)
    .bind(project.map(key))
    .fetch_all(pool)
    .await?;
    Ok(merge_spans(rows))
}

/// A project's minute: its Hands-on, Watching and Testing seconds.
type SpanRow = (String, DateTime<Utc>, i16, i16, i16);

/// Joins minutes that follow one another in the same project.
fn merge_spans(rows: Vec<SpanRow>) -> Vec<Span> {
    let minute = Duration::minutes(1);
    let mut out: Vec<Span> = Vec::new();
    let mut last_project: Option<String> = None;
    for (name, at, h, wa, t) in rows {
        let [h, wa, t] = [h, wa, t].map(|s| s.max(0) as u64);
        let project = project_or_none(name.clone());
        match out.last_mut() {
            Some(s) if last_project.as_deref() == Some(&name) && s.end_time == at => {
                s.end_time = at + minute;
                s.hands_on_s += h;
                s.watching_s += wa;
                s.testing_s += t;
                s.duration += h + wa + t;
            }
            _ => out.push(Span {
                start_time: at,
                end_time: at + minute,
                duration: h + wa + t,
                hands_on_s: h,
                watching_s: wa,
                testing_s: t,
                project,
            }),
        }
        last_project = Some(name);
    }
    out.sort_by_key(|s| s.start_time);
    out
}

/// Time per day or hour in the (already checked) zone `tz`, per project.
pub async fn buckets(
    pool: &PgPool,
    user_id: Uuid,
    w: &Window,
    hourly: bool,
    tz: &str,
    wanted: &[String],
) -> AppResult<Vec<TimeBucket>> {
    let (unit, fmt) = if hourly {
        ("hour", "YYYY-MM-DD\"T\"HH24:00")
    } else {
        ("day", "YYYY-MM-DD")
    };
    type Row = (String, DateTime<Utc>, String, i64, i64, i64, i64, i64);
    let rows: Vec<Row> = sqlx::query_as(
        // Truncated in the zone but kept as an instant, so the hour that comes twice when
        // clocks go back is two buckets.
        "SELECT to_char(date_trunc($5, c.minute, $4) AT TIME ZONE $4, $6),
                date_trunc($5, c.minute, $4),
                p.name, SUM(c.hands_on_s)::bigint, SUM(c.watching_s)::bigint,
                SUM(c.testing_s)::bigint, SUM(c.unattended_s)::bigint, SUM(c.checkins)::bigint
         FROM credited_minutes c JOIN projects p ON p.id = c.project_id
         WHERE c.user_id = $1 AND c.minute >= $2 AND c.minute < $3
           AND (cardinality($7::text[]) = 0 OR lower(trim(p.name)) = ANY($7))
         GROUP BY 1, 2, 3
         ORDER BY 2, 3",
    )
    .bind(user_id)
    .bind(w.start)
    .bind(w.end)
    .bind(tz)
    .bind(unit)
    .bind(fmt)
    .bind(lowered(wanted))
    .fetch_all(pool)
    .await?;
    let mut out: Vec<TimeBucket> = Vec::new();
    for (date, start, name, h, wa, te, u, c) in rows {
        let t = TimeFigures::new(secs(h), secs(wa), secs(te), secs(u), secs(c));
        if out.last().is_none_or(|b| b.start != start) {
            out.push(TimeBucket {
                date,
                start,
                total: TimeFigures::default(),
                projects: Vec::new(),
            });
        }
        if let Some(b) = out.last_mut() {
            b.total.add(&t);
            b.projects.push(BucketProject {
                name: project_or_none(name),
                time: t,
                languages: BTreeMap::new(),
                prompts: None,
            });
        }
    }
    let away: Vec<(DateTime<Utc>, i64)> = sqlx::query_as(
        // As in [`unattended`], per bucket.
        "SELECT date_trunc($5, m.minute, $4), SUM(m.away)::bigint FROM (
             SELECT c.minute, max(c.unattended_s) AS away
             FROM credited_minutes c JOIN projects p ON p.id = c.project_id
             WHERE c.user_id = $1 AND c.minute >= $2 AND c.minute < $3
               AND (cardinality($6::text[]) = 0 OR lower(trim(p.name)) = ANY($6))
             GROUP BY c.minute
         ) m
         GROUP BY 1",
    )
    .bind(user_id)
    .bind(w.start)
    .bind(w.end)
    .bind(tz)
    .bind(unit)
    .bind(lowered(wanted))
    .fetch_all(pool)
    .await?;
    let away: HashMap<DateTime<Utc>, i64> = away.into_iter().collect();
    for b in &mut out {
        b.total.unattended_s = secs(away.get(&b.start).copied().unwrap_or_default());
        b.projects
            .sort_by_key(|p| std::cmp::Reverse(p.time.effort_s));
    }
    Ok(out)
}

/// Fills in each day bucket's projects' seconds of effort per language and prompts sent, from
/// the day rollups in the zone `tz`.
pub async fn add_day_work(
    s: &AppState,
    user_id: Uuid,
    w: &Window,
    tz: &str,
    buckets: &mut [TimeBucket],
) -> AppResult<()> {
    if buckets.is_empty() {
        return Ok(());
    }
    let rollups = crate::rollups::load(s, user_id, None, tz, w.start, w.end).await?;
    let mut work = work_by_day_and_project(rollups.days);
    for b in buckets {
        for p in &mut b.projects {
            let project = key(&crate::credit::project_name(p.name.as_deref()));
            let found = work.remove(&(b.date.clone(), project)).unwrap_or_default();
            p.languages = found.languages;
            p.prompts = Some(found.prompts);
        }
    }
    Ok(())
}

/// What a day bucket takes from a project's rollup.
#[derive(Debug, Default)]
struct DayWork {
    /// Seconds of effort per language.
    languages: BTreeMap<String, u64>,
    prompts: PromptCounts,
}

/// [`DayWork`] by day and by project (matched as [`key`] spells it).
fn work_by_day_and_project(days: Vec<DayRollup>) -> HashMap<(String, String), DayWork> {
    let mut out: HashMap<(String, String), DayWork> = HashMap::new();
    for day in days {
        for p in day.projects {
            let project = key(&crate::credit::project_name(p.project.as_deref()));
            let work = out.entry((day.date.clone(), project)).or_default();
            work.prompts.add_day(&p);
            for (language, seconds) in p.languages {
                *work.languages.entry(language).or_default() += seconds;
            }
        }
    }
    out
}

/// Commit markers, oldest first; an event uploaded by two devices counts once.
pub async fn commits(
    pool: &PgPool,
    user_id: Uuid,
    w: &Window,
    project: Option<&str>,
) -> AppResult<Vec<CommitMarker>> {
    let events: Vec<(SqlJson<Event>,)> = sqlx::query_as(
        "SELECT DISTINCT ON (id) body FROM events
         WHERE user_id = $1 AND ts >= $2 AND ts < $3 AND body->>'kind' = 'commit'
           AND ($4::text IS NULL OR lower(trim(body->>'project')) = $4)
         ORDER BY id, device_id",
    )
    .bind(user_id)
    .bind(w.start)
    .bind(w.end)
    .bind(project.map(key))
    .fetch_all(pool)
    .await?;
    let mut out: Vec<CommitMarker> = events
        .into_iter()
        .map(|(SqlJson(e),)| CommitMarker {
            time: e.ts,
            by_agent: e.source.is_agent(),
            project: e.project,
            branch: e.meta.git_branch,
            hash: e.meta.commit_hash,
            files_changed: e.meta.files_changed,
            lines_added: e.meta.lines_added,
            lines_removed: e.meta.lines_removed,
            lines_typed: e.meta.typed_lines,
        })
        .collect();
    out.sort_by_key(|c| c.time);
    Ok(out)
}

/// A checked IANA zone name (`UTC` when none is given).
pub async fn zone(pool: &PgPool, tz: Option<&str>) -> AppResult<String> {
    let tz = tz.map(str::trim).filter(|t| !t.is_empty()).unwrap_or("UTC");
    let shaped = tz.len() <= 64
        && tz
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'));
    let known = shaped
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1)",
        )
        .bind(tz)
        .fetch_one(pool)
        .await?;
    if !known {
        return Err(AppError::bad_request("tz must be an IANA time zone name"));
    }
    Ok(tz.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use hindsight_core::rollup::ProjectDay;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 30, 12, 0, 0).unwrap()
    }

    #[test]
    fn windows_take_times_or_inclusive_dates_and_stay_under_a_year() {
        let w = window(Some("2026-11-01"), Some("2026-11-03"), 7, now()).unwrap();
        assert_eq!(w.end - w.start, Duration::days(3));
        let w = window(Some("2026-11-01T10:00:00+01:00"), None, 7, now()).unwrap();
        assert_eq!(w.start, Utc.with_ymd_and_hms(2026, 11, 1, 9, 0, 0).unwrap());
        assert_eq!(w.end, now());
        let w = window(None, None, 7, now()).unwrap();
        assert_eq!(w.end - w.start, Duration::days(7));
        assert!(window(Some("2026-11-05"), Some("2026-11-01"), 7, now()).is_err());
        assert!(window(Some("2024-01-01"), Some("2026-01-01"), 7, now()).is_err());
        assert!(window(Some("yesterday"), None, 7, now()).is_err());
        // Dates chrono reads but can't add a day to.
        for far in ["+262142-12-31", "-262143-01-01", "1999-12-31"] {
            assert!(window(None, Some(far), 7, now()).is_err(), "{far}");
            assert!(window(Some(far), None, 7, now()).is_err(), "{far}");
        }
    }

    #[test]
    fn project_lists_keep_the_callers_spelling_once() {
        assert_eq!(
            project_list(Some(" Hindsight, hindsight ,,Byte")).unwrap(),
            ["Hindsight", "Byte"]
        );
        assert!(project_list(None).unwrap().is_empty());
        // A folder can have a comma in its name; a list given as one keeps it.
        assert_eq!(
            project_names(["Foo, Bar", "foo, bar", " "].into_iter()).unwrap(),
            ["Foo, Bar"]
        );
        assert!(one_project(Some("a,b")).is_err());
        assert_eq!(one_project(Some("A")).unwrap().as_deref(), Some("A"));
        let many = (0..51).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        assert!(project_list(Some(&many)).is_err());
    }

    #[test]
    fn spans_join_following_minutes_of_one_project() {
        let m = |min: u32| Utc.with_ymd_and_hms(2026, 11, 30, 10, min, 0).unwrap();
        let rows = vec![
            ("a".to_string(), m(0), 60, 0, 0),
            ("a".to_string(), m(1), 20, 30, 10),
            ("a".to_string(), m(3), 10, 0, 0),
            ("unknown".to_string(), m(1), 0, 20, 0),
        ];
        let spans = merge_spans(rows);
        assert_eq!(spans.len(), 3);
        assert_eq!((spans[0].start_time, spans[0].end_time), (m(0), m(2)));
        assert_eq!(
            (spans[0].duration, spans[0].hands_on_s, spans[0].watching_s),
            (120, 80, 30)
        );
        assert_eq!(spans[0].testing_s, 10);
        assert_eq!(spans[1].project, None, "no project");
        assert_eq!(spans[2].start_time, m(3));
    }

    #[test]
    fn shares_round_and_skip_nothing() {
        assert_eq!(pct(1, 3), Some(33));
        assert_eq!(pct(2, 3), Some(67));
        assert_eq!(pct(0, 0), None);
    }

    #[test]
    fn languages_and_prompts_add_up_per_day_and_project() {
        let project = |name: Option<&str>, prompts: u64, langs: &[(&str, u64)]| ProjectDay {
            project: name.map(str::to_string),
            prompts,
            quick_prompts: prompts.min(1),
            languages: langs.iter().map(|(l, s)| (l.to_string(), *s)).collect(),
            ..Default::default()
        };
        let days = vec![
            DayRollup {
                date: "2026-11-30".into(),
                projects: vec![
                    project(Some("Comet"), 4, &[("Rust", 600), ("TOML", 60)]),
                    project(Some(" comet "), 3, &[("Rust", 300)]),
                    project(Some("Other"), 0, &[("Python", 900)]),
                ],
                ..Default::default()
            },
            DayRollup {
                date: "2026-12-01".into(),
                projects: vec![project(Some("Other"), 2, &[("Python", 60)])],
                ..Default::default()
            },
        ];
        let got = work_by_day_and_project(days);
        let at = |d: &str, p: &str| {
            got.get(&(d.to_string(), p.to_string()))
                .map(|w| w.languages.clone())
                .unwrap_or_default()
                .into_iter()
                .collect::<Vec<_>>()
        };
        let prompts = |d: &str, p: &str| got.get(&(d.into(), p.into())).map(|w| w.prompts);
        let counts = |total, quick, normal| PromptCounts {
            total,
            quick,
            normal,
            long: 0,
        };
        assert_eq!(
            at("2026-11-30", "comet"),
            vec![("Rust".to_string(), 900), ("TOML".to_string(), 60)]
        );
        assert_eq!(at("2026-11-30", "other"), vec![("Python".to_string(), 900)]);
        assert_eq!(at("2026-12-01", "other"), vec![("Python".to_string(), 60)]);
        assert!(at("2026-12-01", "comet").is_empty());
        assert_eq!(prompts("2026-11-30", "comet"), Some(counts(7, 2, 5)));
        assert_eq!(prompts("2026-11-30", "other"), Some(counts(0, 0, 0)));
        assert_eq!(prompts("2026-12-01", "other"), Some(counts(2, 1, 1)));
        assert_eq!(prompts("2026-12-01", "comet"), None);
    }
}
