//! `GET /api/v1/users/{username}/stats`: Hackatime / WakaTime-compatible stats plus
//! `human_seconds` (Hands-on), `ai_assisted_seconds` (Watching), `testing_seconds`,
//! `unattended_seconds` and `checkin_count`. `total_seconds` is Effort. Everything comes from the minutes the server
//! computed itself (see [`crate::credit`]).

use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use hindsight_core::api::{human_readable, StatsData, StatsProject, StatsResponse};
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::OptionalSession;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct StatsQuery {
    /// Inclusive, `YYYY-MM-DD`.
    pub start_date: Option<NaiveDate>,
    /// Inclusive, `YYYY-MM-DD`.
    pub end_date: Option<NaiveDate>,
}

const MAX_RANGE_DAYS: i64 = 366;

/// Resolve the `[start, end)` window and a label for it.
pub fn resolve_range(
    q: &StatsQuery,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>, &'static str), &'static str> {
    // Far outside these years a date can't be added to, let alone stored.
    if [q.start_date, q.end_date]
        .into_iter()
        .flatten()
        .any(|d| !crate::timedata::sane_date(d))
    {
        return Err("dates must be between 2000 and 2100");
    }
    let day_start = |d: NaiveDate| d.and_hms_opt(0, 0, 0).unwrap_or_default().and_utc();
    let end = match q.end_date {
        Some(d) => day_start(d) + Duration::days(1),
        None => now,
    };
    let (start, label) = match q.start_date {
        Some(d) => (day_start(d), "custom"),
        None if q.end_date.is_some() => (end - Duration::days(7), "custom"),
        None => (now - Duration::days(7), "last_7_days"),
    };
    if end <= start {
        return Err("end_date must be after start_date");
    }
    if end - start > Duration::days(MAX_RANGE_DAYS) {
        return Err("range too large (max 366 days)");
    }
    Ok((start, end, label))
}

fn project_entry(name: String, seconds: i64, total: i64) -> StatsProject {
    StatsProject {
        name,
        total_seconds: seconds as f64,
        percent: if total > 0 {
            ((seconds as f64 / total as f64) * 10_000.0).round() / 100.0
        } else {
            0.0
        },
        text: human_readable(seconds as f64),
    }
}

pub async fn stats(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    Path(username): Path<String>,
    Query(q): Query<StatsQuery>,
) -> AppResult<Json<StatsResponse>> {
    let user: Option<(Uuid, String, bool)> = sqlx::query_as(
        "SELECT id, username, public_profile AND held_at IS NULL
         FROM users WHERE lower(username) = lower($1)",
    )
    .bind(&username)
    .fetch_optional(&s.pool)
    .await?;
    // Private profiles, and held accounts, look exactly like missing ones to everyone but
    // their owner.
    let (user_id, username) = match user {
        Some((id, name, public)) if public || session == Some(id) => (id, name),
        _ => return Err(AppError::not_found("user not found")),
    };

    let now = Utc::now();
    let (start, end, label) = resolve_range(&q, now).map_err(AppError::bad_request)?;

    let rows: Vec<(String, i64, i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT p.name,
                COALESCE(SUM(c.hands_on_s), 0)::bigint,
                COALESCE(SUM(c.watching_s), 0)::bigint,
                COALESCE(SUM(c.testing_s), 0)::bigint,
                COALESCE(SUM(c.unattended_s), 0)::bigint,
                COALESCE(SUM(c.checkins), 0)::bigint
         FROM credited_minutes c JOIN projects p ON p.id = c.project_id
         WHERE c.user_id = $1 AND c.minute >= $2 AND c.minute < $3
         GROUP BY p.name",
    )
    .bind(user_id)
    .bind(start)
    .bind(end)
    .fetch_all(&s.pool)
    .await?;

    let human: i64 = rows.iter().map(|r| r.1).sum();
    let ai: i64 = rows.iter().map(|r| r.2).sum();
    let testing: i64 = rows.iter().map(|r| r.3).sum();
    let unattended: i64 = rows.iter().map(|r| r.4).sum();
    let checkins: i64 = rows.iter().map(|r| r.5).sum();
    let total = human + ai + testing;

    let mut projects: Vec<StatsProject> = rows
        .into_iter()
        .map(|(name, h, a, t, _, _)| (name, h + a + t))
        .filter(|(_, effort)| *effort > 0)
        .map(|(name, effort)| project_entry(name, effort, total))
        .collect();
    projects.sort_by(|a, b| b.total_seconds.total_cmp(&a.total_seconds));

    let days = ((end - start).num_seconds() as f64 / 86_400.0)
        .ceil()
        .max(1.0);
    let daily_average = total as f64 / days;

    Ok(Json(StatsResponse {
        data: StatsData {
            username,
            range: label.to_string(),
            start,
            end: end.min(now),
            total_seconds: total as f64,
            human_readable_total: human_readable(total as f64),
            daily_average,
            human_readable_daily_average: human_readable(daily_average),
            projects,
            languages: Vec::new(), // not tracked server-side yet
            editors: Vec::new(),
            status: "ok".into(),
            is_up_to_date: true,
            human_seconds: human as f64,
            ai_assisted_seconds: ai as f64,
            testing_seconds: testing as f64,
            unattended_seconds: unattended as f64,
            checkin_count: checkins.max(0) as u64,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 21, 12, 0, 0).unwrap()
    }
    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn default_range_is_last_seven_days() {
        let (s, e, label) = resolve_range(
            &StatsQuery {
                start_date: None,
                end_date: None,
            },
            now(),
        )
        .unwrap();
        assert_eq!(label, "last_7_days");
        assert_eq!(e, now());
        assert_eq!(e - s, Duration::days(7));
    }

    #[test]
    fn custom_range_is_inclusive_of_end_date() {
        let q = StatsQuery {
            start_date: Some(d(2026, 11, 1)),
            end_date: Some(d(2026, 11, 3)),
        };
        let (s, e, label) = resolve_range(&q, now()).unwrap();
        assert_eq!(label, "custom");
        assert_eq!(e - s, Duration::days(3));
    }

    #[test]
    fn invalid_ranges_are_rejected() {
        let q = StatsQuery {
            start_date: Some(d(2026, 11, 5)),
            end_date: Some(d(2026, 11, 1)),
        };
        assert!(resolve_range(&q, now()).is_err());
        let q = StatsQuery {
            start_date: Some(d(2020, 1, 1)),
            end_date: Some(d(2026, 1, 1)),
        };
        assert!(resolve_range(&q, now()).is_err());
        // The first and last dates chrono holds: a day more or less doesn't exist.
        for far in [NaiveDate::MAX, NaiveDate::MIN] {
            for (start_date, end_date) in [(None, Some(far)), (Some(far), None)] {
                let q = StatsQuery {
                    start_date,
                    end_date,
                };
                assert!(resolve_range(&q, now()).is_err(), "{q:?}");
            }
        }
    }

    #[test]
    fn project_percentages() {
        let p = project_entry("x".into(), 1, 3);
        assert!((p.percent - 33.33).abs() < 1e-9);
        assert_eq!(project_entry("x".into(), 0, 0).percent, 0.0);
    }
}
