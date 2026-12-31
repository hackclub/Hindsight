//! `GET /.well-known/trackertracker.json`: how many hours Hindsight has counted for everyone
//! together, for <https://trackertracker.getclack.club>, which reads it every 10 minutes (the
//! format is in its `/llms.txt`).
//!
//! The number is the total up to the last midnight (UTC), so it changes once a day. It is only
//! the time that counted (Hands-on, Watching and Testing), without held accounts, and nothing
//! about anyone in particular.

use axum::extract::State;
use axum::Json;
use chrono::{NaiveDate, NaiveTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use tokio::sync::Mutex;

use crate::error::AppResult;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Report {
    /// The version of the format.
    trackertracker: u8,
    hours_total: f64,
}

/// The day's report. Whoever asks first adds it up while the rest wait for them.
#[derive(Default)]
pub struct Cache(Mutex<Option<(NaiveDate, Report)>>);

/// `GET /.well-known/trackertracker.json`
pub async fn get(State(s): State<AppState>) -> AppResult<Json<Report>> {
    let today = Utc::now().date_naive();
    let mut slot = s.trackertracker.0.lock().await;
    if let Some((day, report)) = *slot {
        if day == today {
            return Ok(Json(report));
        }
    }
    let report = Report {
        trackertracker: 1,
        hours_total: hours(seconds_before(&s.pool, today).await?),
    };
    *slot = Some((today, report));
    Ok(Json(report))
}

/// Everyone's counted seconds before `day` started.
async fn seconds_before(pool: &PgPool, day: NaiveDate) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT COALESCE(SUM(c.hands_on_s + c.watching_s + c.testing_s), 0)::bigint
         FROM credited_minutes c JOIN users u ON u.id = c.user_id
         WHERE c.minute < $1 AND u.held_at IS NULL",
    )
    .bind(day.and_time(NaiveTime::MIN).and_utc())
    .fetch_one(pool)
    .await
}

/// In hours, to a tenth.
fn hours(seconds: i64) -> f64 {
    (seconds as f64 / 360.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hours_are_rounded_to_a_tenth() {
        assert_eq!(hours(0), 0.0);
        assert_eq!(hours(3_600), 1.0);
        assert_eq!(hours(5_000), 1.4);
    }
}
