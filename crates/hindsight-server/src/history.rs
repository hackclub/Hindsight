//! `GET /api/v1/history`: the official credited time per local day and project, across all
//! of a user's devices. Read straight from `credited_minutes`, grouped by calendar day in
//! the time zone the caller names, so a day means the user's own midnight to midnight.
//! Read by the daemon with its API key and by the website's dashboard with its session.
//! Kept agent code and day summaries uploaded with `PUT /api/v1/extras` come along.

use std::collections::{BTreeMap, HashMap};

use axum::extract::{Query, State};
use axum::Json;
use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};
use hindsight_core::api::{
    DaySummary, HistoryDay, HistoryProject, HistoryResponse, KeptDay, MAX_HISTORY_DAYS,
};
use serde::Deserialize;

use crate::auth::UserAuth;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct HistoryQuery {
    /// Unix milliseconds, inclusive.
    pub start: i64,
    /// Unix milliseconds, exclusive.
    pub end: i64,
    /// IANA time zone name, e.g. `Europe/Warsaw`.
    pub tz: String,
}

fn ms(v: i64) -> Result<DateTime<Utc>, &'static str> {
    Utc.timestamp_millis_opt(v)
        .single()
        .ok_or("start and end must be unix milliseconds")
        // Days are added to it later on, which the farthest dates don't allow.
        .and_then(|t| {
            (1970..=2100)
                .contains(&t.year())
                .then_some(t)
                .ok_or("start and end must be between 1970 and 2100")
        })
}

/// Check the span and the shape of the zone name. Whether Postgres knows the zone is
/// checked against [`crate::zones`].
pub fn resolve(q: &HistoryQuery) -> Result<(DateTime<Utc>, DateTime<Utc>), &'static str> {
    let (start, end) = (ms(q.start)?, ms(q.end)?);
    if end <= start {
        return Err("end must be after start");
    }
    // A day of slack for zones far from UTC.
    if end - start > Duration::days(MAX_HISTORY_DAYS + 1) {
        return Err("range is too long");
    }
    let tz_ok = !q.tz.is_empty()
        && q.tz.len() <= 64
        && q.tz
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'));
    if !tz_ok {
        return Err("tz must be an IANA time zone name");
    }
    Ok((start, end))
}

/// `credit::project_name` stores a missing project as `unknown`; turn it back into `None`.
fn project(name: String) -> Option<String> {
    (name != "unknown").then_some(name)
}

type Row = (String, String, i64, i64, i64, i64, i64);

fn group(rows: Vec<Row>, away: &HashMap<String, i64>) -> Vec<HistoryDay> {
    let mut days: BTreeMap<String, Vec<HistoryProject>> = BTreeMap::new();
    for (day, name, h, a, t, u, c) in rows {
        days.entry(day).or_default().push(HistoryProject {
            project: project(name),
            human_seconds: h.max(0) as u64,
            ai_assisted_seconds: a.max(0) as u64,
            testing_seconds: t.max(0) as u64,
            unattended_seconds: u.max(0) as u64,
            checkins: c.max(0) as u64,
        });
    }
    days.into_iter()
        .map(|(date, mut projects)| {
            projects.sort_by_key(|p| std::cmp::Reverse(p.effort_seconds()));
            HistoryDay {
                unattended_seconds: Some(away.get(&date).map_or(0, |s| (*s).max(0) as u64)),
                date,
                projects,
            }
        })
        .collect()
}

/// [`resolve`], plus checking Postgres knows the time zone.
pub async fn check(
    pool: &sqlx::PgPool,
    q: &HistoryQuery,
) -> AppResult<(DateTime<Utc>, DateTime<Utc>)> {
    let range = resolve(q).map_err(AppError::bad_request)?;
    if !crate::zones::known(pool, &q.tz).await? {
        return Err(AppError::bad_request("unknown time zone"));
    }
    Ok(range)
}

pub async fn get_history(
    State(s): State<AppState>,
    auth: UserAuth,
    Query(q): Query<HistoryQuery>,
) -> AppResult<Json<HistoryResponse>> {
    let (start, end) = check(&s.pool, &q).await?;
    Ok(Json(load(&s.pool, auth.user_id, &q.tz, start, end).await?))
}

/// The history of `user_id` from `start` to `end`, in days of the (already checked) zone `tz`.
pub async fn load(
    pool: &sqlx::PgPool,
    user_id: uuid::Uuid,
    tz: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<HistoryResponse> {
    let rows: Vec<Row> = sqlx::query_as(
        // Added up by day and project first: a year has far more minutes than days, and naming
        // the day and the project of each is most of the work.
        "SELECT to_char(m.day, 'YYYY-MM-DD'), p.name, m.h, m.w, m.t, m.u, m.c
         FROM (
             SELECT (minute AT TIME ZONE $2)::date AS day, project_id,
                    SUM(hands_on_s)::bigint AS h, SUM(watching_s)::bigint AS w,
                    SUM(testing_s)::bigint AS t, SUM(unattended_s)::bigint AS u,
                    SUM(checkins)::bigint AS c
             FROM credited_minutes
             WHERE user_id = $1 AND minute >= $3 AND minute < $4
             GROUP BY 1, 2
         ) m
         JOIN projects p ON p.id = m.project_id
         ORDER BY m.day, p.name",
    )
    .bind(user_id)
    .bind(tz)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;

    // Agents running in two projects at once are away for one stretch of time, not two, so a
    // minute counts for its longest one.
    let away: Vec<(String, i64)> = sqlx::query_as(
        "SELECT to_char(d.day, 'YYYY-MM-DD'), d.away
         FROM (
             SELECT (m.minute AT TIME ZONE $2)::date AS day, SUM(m.away)::bigint AS away
             FROM (SELECT minute, max(unattended_s) AS away FROM credited_minutes
                   WHERE user_id = $1 AND minute >= $3 AND minute < $4 AND unattended_s > 0
                   GROUP BY minute) m
             GROUP BY 1
         ) d",
    )
    .bind(user_id)
    .bind(tz)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;

    let kept: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT to_char(k.hour AT TIME ZONE $2, 'YYYY-MM-DD') AS day,
                p.name,
                SUM(k.lines)::bigint,
                SUM(k.kept)::bigint
         FROM kept_lines k
         JOIN projects p ON p.id = k.project_id
         WHERE k.user_id = $1 AND k.hour >= $3 AND k.hour < $4
         GROUP BY 1, 2
         ORDER BY 1, 2",
    )
    .bind(user_id)
    .bind(tz)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;

    // Local days that start inside the range; `end` is the midnight after the last one.
    let summaries: Vec<(String, String)> = sqlx::query_as(
        "SELECT to_char(day, 'YYYY-MM-DD'), text
         FROM day_summaries
         WHERE user_id = $1
           AND day >= ($3 AT TIME ZONE $2)::date AND day < ($4 AT TIME ZONE $2)::date
         ORDER BY day",
    )
    .bind(user_id)
    .bind(tz)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;

    Ok(HistoryResponse {
        days: group(rows, &away.into_iter().collect()),
        kept: Some(
            kept.into_iter()
                .map(|(date, name, lines, kept)| KeptDay {
                    date,
                    project: project(name),
                    lines: lines.max(0) as u64,
                    kept: kept.max(0) as u64,
                })
                .collect(),
        ),
        summaries: summaries
            .into_iter()
            .map(|(date, text)| DaySummary { date, text })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(start: i64, end: i64, tz: &str) -> HistoryQuery {
        HistoryQuery {
            start,
            end,
            tz: tz.into(),
        }
    }

    #[test]
    fn checks_the_span_and_zone_name() {
        let day = 86_400_000;
        assert!(resolve(&q(0, day * 30, "Europe/Warsaw")).is_ok());
        assert!(resolve(&q(day, day, "UTC")).is_err());
        assert!(resolve(&q(0, day * 500, "UTC")).is_err());
        assert!(resolve(&q(0, day, "UTC'; DROP TABLE users; --")).is_err());
        assert!(resolve(&q(0, day, "")).is_err());
        let last = DateTime::<Utc>::MAX_UTC.timestamp_millis();
        assert!(resolve(&q(last - day, last, "UTC")).is_err());
    }

    #[test]
    fn groups_rows_into_days_and_restores_missing_projects() {
        let rows = vec![
            ("2026-11-20".into(), "unknown".into(), 60, 0, 0, 0, 0),
            (
                "2026-11-20".into(),
                "hindsight".into(),
                600,
                1200,
                90,
                300,
                2,
            ),
            ("2026-11-21".into(), "hindsight".into(), 30, 0, 0, 0, 0),
        ];
        let away = HashMap::from([("2026-11-20".to_string(), 240)]);
        let days = group(rows, &away);
        assert_eq!(days[0].unattended_seconds, Some(240));
        assert_eq!(days.len(), 2);
        assert_eq!(days[0].projects[0].project.as_deref(), Some("hindsight"));
        assert_eq!(days[0].projects[1].project, None);
        assert_eq!(days[0].projects[0].checkins, 2);
        assert_eq!(days[0].projects[0].testing_seconds, 90);
        assert_eq!(days[0].projects[0].unattended_seconds, 300);
    }
}
