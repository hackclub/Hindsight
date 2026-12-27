//! `PUT /api/v1/extras`: what the dashboard shows that events don't carry, so the server
//! holds all of it. Kept agent code (counts per project and hour; the line hashes and repo
//! locations stay on the device), the day summaries your own Claude wrote, and the
//! dashboard settings. `GET /api/v1/history` hands the first two back, across devices.

use std::collections::{BTreeMap, BTreeSet};

use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use hindsight_core::api::{ExtrasRequest, MAX_KEPT_ROWS, MAX_SUMMARIES, MAX_SUMMARY_CHARS};
use uuid::Uuid;

use crate::auth::DeviceAuth;
use crate::credit;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

const HOUR_MS: i64 = 3_600_000;
/// No plan costs more than this a month; anything above is a typo.
const MAX_PLAN_USD: f64 = 100_000.0;

/// An upload, checked and combined: kept lines per (project name, hour), summaries per day.
#[derive(Debug, Default, PartialEq)]
pub struct Extras {
    pub kept: BTreeMap<(String, DateTime<Utc>), (i32, i32)>,
    pub summaries: BTreeMap<NaiveDate, String>,
    pub plan_monthly_usd: Option<f64>,
    pub summaries_on: bool,
    pub upload_pictures: bool,
    pub settings_changed_at: Option<DateTime<Utc>>,
}

pub fn validate(req: ExtrasRequest, now: DateTime<Utc>) -> Result<Extras, String> {
    if req.kept.len() > MAX_KEPT_ROWS {
        return Err(format!("too many kept-code rows (max {MAX_KEPT_ROWS})"));
    }
    if req.summaries.len() > MAX_SUMMARIES {
        return Err(format!("too many summaries (max {MAX_SUMMARIES})"));
    }
    let mut out = Extras {
        plan_monthly_usd: req.settings.plan_monthly_usd,
        summaries_on: req.settings.summaries,
        upload_pictures: req.settings.upload_pictures,
        // A clock far ahead mustn't pin its settings over every later change.
        settings_changed_at: req.settings.changed_at.map(|t| t.min(now)),
        ..Extras::default()
    };
    if let Some(p) = out.plan_monthly_usd {
        if !p.is_finite() || !(0.0..=MAX_PLAN_USD).contains(&p) {
            return Err("plan_monthly_usd must be between 0 and 100000".into());
        }
    }
    for k in req.kept {
        if k.hour.timestamp_millis() % HOUR_MS != 0 {
            return Err("kept-code hours must start on the hour".into());
        }
        if k.hour > now + Duration::days(1) {
            return Err("kept-code hour is in the future".into());
        }
        if k.kept > k.lines {
            return Err("more kept lines than lines".into());
        }
        // Projects that normalize to the same name are one row.
        let entry = out
            .kept
            .entry((credit::project_name(k.project.as_deref()), k.hour))
            .or_insert((0, 0));
        let add = |a: i32, b: u64| {
            u32::try_from(b)
                .ok()
                .and_then(|b| i32::try_from(i64::from(a) + i64::from(b)).ok())
        };
        match (add(entry.0, k.lines), add(entry.1, k.kept)) {
            (Some(lines), Some(kept)) => *entry = (lines, kept),
            _ => return Err("kept-code line count is too large".into()),
        }
    }
    for s in req.summaries {
        let date = NaiveDate::parse_from_str(&s.date, "%Y-%m-%d")
            .map_err(|_| "summary dates must be YYYY-MM-DD".to_string())?;
        let text = s.text.trim();
        if text.is_empty() || text.chars().count() > MAX_SUMMARY_CHARS {
            return Err(format!(
                "summaries must be 1 to {MAX_SUMMARY_CHARS} characters"
            ));
        }
        if text.chars().any(|c| c.is_control() && c != '\n') {
            return Err("summaries may not contain control characters".into());
        }
        out.summaries.insert(date, text.to_string());
    }
    Ok(out)
}

pub async fn put(
    State(s): State<AppState>,
    auth: DeviceAuth,
    Json(req): Json<ExtrasRequest>,
) -> AppResult<StatusCode> {
    let extras = validate(req, Utc::now()).map_err(AppError::bad_request)?;
    let mut tx = s.pool.begin().await?;

    // This computer's rows, also from when it was signed in before: signing in again makes it a
    // new device, but its event chain still starts with the same batch.
    sqlx::query(
        "DELETE FROM kept_lines WHERE user_id = $2 AND (device_id = $1 OR device_id IN (
             SELECT before.device_id FROM chain_batches mine
             JOIN chain_batches before ON before.seq = 1 AND before.hash = mine.hash
             WHERE mine.device_id = $1 AND mine.seq = 1))",
    )
    .bind(auth.device_id)
    .bind(auth.user_id)
    .execute(&mut *tx)
    .await?;
    if !extras.kept.is_empty() {
        let names: BTreeSet<String> = extras.kept.keys().map(|(p, _)| p.clone()).collect();
        let ids = credit::project_ids(&mut tx, auth.user_id, names).await?;
        let (mut pids, mut hours, mut lines, mut kept): (Vec<Uuid>, Vec<_>, Vec<_>, Vec<_>) =
            Default::default();
        for ((project, hour), (l, k)) in &extras.kept {
            pids.push(ids[project]);
            hours.push(*hour);
            lines.push(*l);
            kept.push(*k);
        }
        sqlx::query(
            "INSERT INTO kept_lines (device_id, user_id, project_id, hour, lines, kept)
             SELECT $1, $2, t.p, t.h, t.l, t.k
             FROM UNNEST($3::uuid[], $4::timestamptz[], $5::int[], $6::int[]) AS t(p, h, l, k)",
        )
        .bind(auth.device_id)
        .bind(auth.user_id)
        .bind(&pids)
        .bind(&hours)
        .bind(&lines)
        .bind(&kept)
        .execute(&mut *tx)
        .await?;
    }

    if !extras.summaries.is_empty() {
        let (days, texts): (Vec<NaiveDate>, Vec<String>) = extras.summaries.into_iter().unzip();
        sqlx::query(
            "INSERT INTO day_summaries (user_id, day, text, device_id)
             SELECT $1, t.d, t.t, $2 FROM UNNEST($3::date[], $4::text[]) AS t(d, t)
             ON CONFLICT (user_id, day) DO NOTHING",
        )
        .bind(auth.user_id)
        .bind(auth.device_id)
        .bind(&days)
        .bind(&texts)
        .execute(&mut *tx)
        .await?;
    }

    // The most recently changed settings win; a device that never changed them only fills
    // in a missing row.
    sqlx::query(
        "INSERT INTO user_settings
             (user_id, plan_monthly_usd, summaries, upload_pictures, changed_at)
         VALUES ($1, $2, $3, $4, COALESCE($5, '-infinity'::timestamptz))
         ON CONFLICT (user_id) DO UPDATE
         SET plan_monthly_usd = EXCLUDED.plan_monthly_usd, summaries = EXCLUDED.summaries,
             upload_pictures = EXCLUDED.upload_pictures,
             changed_at = EXCLUDED.changed_at, updated_at = now()
         WHERE user_settings.changed_at < EXCLUDED.changed_at",
    )
    .bind(auth.user_id)
    .bind(extras.plan_monthly_usd)
    .bind(extras.summaries_on)
    .bind(extras.upload_pictures)
    .bind(extras.settings_changed_at)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use hindsight_core::api::{DashboardSettings, DaySummary, KeptHour};

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 22, 12, 0, 0).unwrap()
    }

    fn hour(h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 20, h, 0, 0).unwrap()
    }

    fn req(kept: Vec<KeptHour>, summaries: Vec<DaySummary>) -> ExtrasRequest {
        ExtrasRequest {
            kept,
            summaries,
            settings: DashboardSettings {
                plan_monthly_usd: Some(20.0),
                summaries: true,
                upload_pictures: true,
                changed_at: None,
            },
        }
    }

    fn kept(project: Option<&str>, h: DateTime<Utc>, lines: u64, kept: u64) -> KeptHour {
        KeptHour {
            project: project.map(String::from),
            hour: h,
            lines,
            kept,
        }
    }

    fn summary(date: &str, text: &str) -> DaySummary {
        DaySummary {
            date: date.into(),
            text: text.into(),
        }
    }

    #[test]
    fn combines_projects_that_normalize_to_one_name() {
        let r = req(
            vec![
                kept(Some("hindsight"), hour(9), 10, 7),
                kept(Some("  hindsight "), hour(9), 5, 5),
                kept(None, hour(10), 3, 0),
            ],
            vec![summary("2026-11-20", "  Shipped the sync.  ")],
        );
        let e = validate(r, now()).unwrap();
        assert_eq!(e.kept[&("hindsight".into(), hour(9))], (15, 12));
        assert_eq!(e.kept[&("unknown".into(), hour(10))], (3, 0));
        let day = NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
        assert_eq!(e.summaries[&day], "Shipped the sync.");
        assert_eq!(e.plan_monthly_usd, Some(20.0));
    }

    #[test]
    fn rejects_bad_rows() {
        let bad_kept = |k| validate(req(vec![k], vec![]), now()).is_err();
        assert!(bad_kept(kept(None, hour(9) + Duration::minutes(5), 1, 1)));
        assert!(bad_kept(kept(None, hour(9), 1, 2)));
        assert!(bad_kept(kept(None, now() + Duration::days(3), 1, 1)));
        assert!(bad_kept(kept(None, hour(9), u64::MAX, 0)));

        let bad_summary = |s| validate(req(vec![], vec![s]), now()).is_err();
        assert!(bad_summary(summary("20-11-2026", "x")));
        assert!(bad_summary(summary("2026-11-20", "   ")));
        assert!(bad_summary(summary(
            "2026-11-20",
            &"x".repeat(MAX_SUMMARY_CHARS + 1)
        )));
        assert!(bad_summary(summary("2026-11-20", "bell\u{7}")));
        assert!(!bad_summary(summary("2026-11-20", "two\nlines")));

        let mut r = req(vec![], vec![]);
        r.settings.plan_monthly_usd = Some(f64::NAN);
        assert!(validate(r, now()).is_err());
        let mut r = req(vec![], vec![]);
        r.settings.plan_monthly_usd = Some(-1.0);
        assert!(validate(r, now()).is_err());
    }

    #[test]
    fn limits_row_counts() {
        let many = vec![kept(None, hour(9), 1, 1); MAX_KEPT_ROWS + 1];
        assert!(validate(req(many, vec![]), now()).is_err());
    }
}
