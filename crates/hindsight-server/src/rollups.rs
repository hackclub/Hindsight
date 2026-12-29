//! `GET /api/v1/rollups`: your other devices' days for the dashboard, rolled up from their
//! uploaded events with the same code the daemon uses for its own (`hindsight_core::rollup`).
//! The daemon adds them to its own days, so a dashboard shows every computer's prompts,
//! tokens, commits, languages, timeline and notes, not only its own.
//!
//! Each device is rolled up on its own, as its daemon would. An event that reached the
//! server from two devices (logging in again re-uploads everything under a new device; a
//! copied data folder uploads it from another computer) counts once: never when the device
//! asking has it too, since that one rolls it up itself, otherwise on the device that
//! registered first. Days are cached per viewer, device, time zone, rollup version and
//! crediting rules once time passing can't change them ([`settled`]); an upload drops the ones
//! its events fall on ([`forget_days`]).
//!
//! The website's dashboard asks with its session instead of a device: it has no days of its
//! own, so it gets every device's days, each event counted on the device that registered
//! first.

use std::collections::{BTreeMap, HashMap};

use axum::extract::{Query, State};
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use hindsight_core::api::RollupsResponse;
use hindsight_core::attention::AttentionConfig;
use hindsight_core::rollup::{self, DayRollup, LOOKAHEAD, LOOKBEHIND};
use hindsight_core::Event;
use sqlx::types::Json as SqlJson;
use uuid::Uuid;

use crate::auth::UserAuth;
use crate::credit;
use crate::error::AppResult;
use crate::history::{self, HistoryQuery};
use crate::state::AppState;

/// One local day: its `YYYY-MM-DD` and the UTC instants of its two midnights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Day {
    pub date: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// Whether a device whose events span `[first, last]` can have anything on `day`.
pub fn touches(day: &Day, first: DateTime<Utc>, last: DateTime<Utc>) -> bool {
    day.end > first && day.start - LOOKBEHIND <= last
}

/// Drop every cached rollup of `user_id`'s devices. Call it once the change to their events is
/// committed.
pub async fn forget_user(pool: &sqlx::PgPool, user_id: Uuid) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    next_epoch(&mut tx, user_id).await?;
    sqlx::query(
        "DELETE FROM device_day_rollups
         WHERE device_id IN (SELECT id FROM devices WHERE user_id = $1)",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Drop the cached rollups of the days that events between `first` and `last` can change, on all
/// of `user_id`'s devices: if the events are copies, they change what other devices' days hold.
/// Call it once those events are committed.
pub async fn forget_days(
    pool: &sqlx::PgPool,
    user_id: Uuid,
    (first, last): (DateTime<Utc>, DateTime<Utc>),
) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    next_epoch(&mut tx, user_id).await?;
    sqlx::query(
        // The two days either way are room for any zone, before the zone is looked at.
        "DELETE FROM device_day_rollups r
         WHERE r.viewer_id IN (SELECT id FROM devices WHERE user_id = $1)
           AND r.device_id IN (SELECT id FROM devices WHERE user_id = $1)
           AND r.day BETWEEN ($2 AT TIME ZONE 'UTC')::date - 2 AND ($3 AT TIME ZONE 'UTC')::date + 2
           AND r.day::timestamp AT TIME ZONE r.tz <= $3 + make_interval(secs => $4)
           AND (r.day + 1)::timestamp AT TIME ZONE r.tz > $2 - make_interval(secs => $5)",
    )
    .bind(user_id)
    .bind(first)
    .bind(last)
    .bind(LOOKBEHIND.num_seconds() as f64)
    .bind(LOOKAHEAD.num_seconds() as f64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Tells whoever is rolling up `user_id`'s days right now, from events read before the ones that
/// just changed, not to keep the result (see [`device_days`]). Locks the user, so that one either sees
/// this or has written its rows by the time they are dropped.
async fn next_epoch(tx: &mut sqlx::PgConnection, user_id: Uuid) -> sqlx::Result<()> {
    sqlx::query("UPDATE users SET rollups_epoch = rollups_epoch + 1 WHERE id = $1")
        .bind(user_id)
        .execute(tx)
        .await?;
    Ok(())
}

/// Whether time passing won't change the rollup of `day` any more, only new events can.
/// `newest` is the newest event its device has around then, if it has one. An hour after it, or
/// after the day, no agent run is left open.
pub fn settled(day: &Day, newest: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    newest.map_or(day.end, |t| t.min(day.end)) + LOOKAHEAD <= now
}

/// The events of `sorted` (oldest first) that [`rollup::compute`] needs for `day`.
pub fn window<'a>(sorted: &'a [Event], day: &Day, now: DateTime<Utc>) -> &'a [Event] {
    let lo = day.start - LOOKBEHIND;
    let hi = (day.end + LOOKAHEAD).min(now + Duration::seconds(1));
    let a = sorted.partition_point(|e| e.ts < lo);
    let b = sorted.partition_point(|e| e.ts < hi).max(a);
    &sorted[a..b]
}

/// The local days from `start` to `end` in `tz`, with DST-correct midnights.
async fn days(
    pool: &sqlx::PgPool,
    tz: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<Vec<Day>> {
    let rows: Vec<(String, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT to_char(g.d, 'YYYY-MM-DD'), g.d AT TIME ZONE $1,
                (g.d + interval '1 day') AT TIME ZONE $1
         FROM generate_series(
                  (($2 AT TIME ZONE $1)::date)::timestamp,
                  ((($3 - interval '1 millisecond') AT TIME ZONE $1)::date)::timestamp,
                  interval '1 day') AS g(d)",
    )
    .bind(tz)
    .bind(start)
    .bind(end)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(date, start, end)| Day { date, start, end })
        .collect())
}

/// Who is asking, and how days are rolled up for them.
struct Ctx<'a> {
    pool: &'a sqlx::PgPool,
    user_id: Uuid,
    /// `users.rollups_epoch` before anything else was read.
    epoch: i64,
    /// The device asking, or `None` for the website.
    viewer: Option<Uuid>,
    tz: &'a str,
    cfg: AttentionConfig,
    rules: String,
    now: DateTime<Utc>,
}

/// One device's rollup of each of `days` it has anything on, cached where [`settled`].
async fn device_days(
    c: &Ctx<'_>,
    device: Uuid,
    (first, last): (DateTime<Utc>, DateTime<Utc>),
    days: &[Day],
) -> AppResult<Vec<DayRollup>> {
    let (pool, tz, cfg, rules, now) = (c.pool, c.tz, &c.cfg, &c.rules, c.now);
    // The website has no device of its own. A device never asks for its own days, so the
    // (device, device) cache slot is free for it, and "the viewer's copy" of an event is then
    // the device's own, which the query below already leaves aside: each event stays on the
    // device that registered first.
    let viewer = c.viewer.unwrap_or(device);
    let wanted: Vec<&Day> = days.iter().filter(|d| touches(d, first, last)).collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }

    let mut cached: HashMap<String, DayRollup> = sqlx::query_as::<_, (String, SqlJson<DayRollup>)>(
        "SELECT to_char(day, 'YYYY-MM-DD'), body FROM device_day_rollups
         WHERE viewer_id = $5 AND device_id = $1 AND tz = $2 AND version = $3 AND rules = $4
           AND day BETWEEN $6::date AND $7::date",
    )
    .bind(device)
    .bind(tz)
    .bind(rollup::VERSION)
    .bind(rules)
    .bind(viewer)
    .bind(wanted.first().map(|d| &d.date))
    .bind(wanted.last().map(|d| &d.date))
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|(date, SqlJson(day))| (date, day))
    .collect();

    let missing: Vec<&Day> = wanted
        .iter()
        .copied()
        .filter(|d| !cached.contains_key(&d.date))
        .collect();
    if let (Some(lo), Some(hi)) = (missing.first(), missing.last()) {
        let events: Vec<Event> = sqlx::query_as::<_, (SqlJson<Event>,)>(
            // Like crediting, leaves out events that reached the server before they happened.
            "SELECT e.body FROM events e
             JOIN chain_batches b ON b.device_id = e.device_id AND b.seq = e.batch_seq
             WHERE e.user_id = $4 AND e.device_id = $1 AND e.ts >= $2 AND e.ts < $3
               AND e.ts <= b.received_at + make_interval(secs => $6)
               AND NOT EXISTS (
                   SELECT 1 FROM events o
                   WHERE o.user_id = $4 AND o.id = e.id AND o.device_id <> e.device_id
                     AND (o.device_id = $5 OR o.device_id < e.device_id))
             ORDER BY e.ts, e.batch_seq, e.idx",
        )
        .bind(device)
        .bind(lo.start - LOOKBEHIND)
        .bind(hi.end + LOOKAHEAD)
        .bind(c.user_id)
        .bind(viewer)
        .bind(crate::credit::CLOCK_TOLERANCE.num_seconds() as f64)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|(SqlJson(e),)| e)
        .collect();
        let newest = events.last().map(|e| e.ts);
        let (mut dates, mut bodies) = (Vec::new(), Vec::new());
        for d in missing {
            let day = rollup::compute(window(&events, d, now), cfg, d.start, d.end, now, &d.date);
            if settled(d, newest, now) {
                dates.push(d.date.clone());
                bodies.push(serde_json::to_value(&day).map_err(anyhow::Error::from)?);
            }
            cached.insert(d.date.clone(), day);
        }
        if !dates.is_empty() {
            sqlx::query(
                // Only while the events read above are still all there is (see [`next_epoch`]).
                "WITH same AS MATERIALIZED (
                     SELECT 1 FROM users WHERE id = $8 AND rollups_epoch = $9 FOR SHARE
                 )
                 INSERT INTO device_day_rollups
                     (viewer_id, device_id, tz, day, version, rules, body)
                 SELECT $7, $1, $2, t.d::date, $3, $4, t.b
                 FROM same, UNNEST($5::text[], $6::jsonb[]) AS t(d, b)
                 ON CONFLICT (viewer_id, device_id, tz, day) DO UPDATE
                 SET version = EXCLUDED.version, rules = EXCLUDED.rules, body = EXCLUDED.body,
                     computed_at = now()",
            )
            .bind(device)
            .bind(tz)
            .bind(rollup::VERSION)
            .bind(rules)
            .bind(&dates)
            .bind(&bodies)
            .bind(viewer)
            .bind(c.user_id)
            .bind(c.epoch)
            .execute(pool)
            .await?;
        }
    }

    Ok(wanted
        .into_iter()
        .filter_map(|d| cached.remove(&d.date))
        .filter(|day| !day.is_empty())
        .collect())
}

pub async fn get_rollups(
    State(s): State<AppState>,
    auth: UserAuth,
    Query(q): Query<HistoryQuery>,
) -> AppResult<Json<RollupsResponse>> {
    let (start, end) = history::check(&s.pool, &q).await?;
    Ok(Json(
        load(&s, auth.user_id, auth.device_id, &q.tz, start, end).await?,
    ))
}

/// Every device's days of `user_id` from `start` to `end` in the (already checked) zone `tz`,
/// leaving out `viewer`'s own (`None`: the website, which has none).
pub async fn load(
    s: &AppState,
    user_id: Uuid,
    viewer: Option<Uuid>,
    tz: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<RollupsResponse> {
    let now = Utc::now();
    let Some(epoch) = sqlx::query_scalar("SELECT rollups_epoch FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(&s.pool)
        .await?
    else {
        return Ok(RollupsResponse { days: Vec::new() });
    };
    let devices: Vec<(Uuid, DateTime<Utc>, DateTime<Utc>)> = sqlx::query_as(
        // Each end from the index, rather than reading every event in between.
        "SELECT d.id, a.ts, z.ts FROM devices d,
             LATERAL (SELECT ts FROM events WHERE device_id = d.id
                      AND ts < $4 AND ts >= $3 - interval '6 hours' ORDER BY ts LIMIT 1) a,
             LATERAL (SELECT ts FROM events WHERE device_id = d.id
                      AND ts < $4 AND ts >= $3 - interval '6 hours' ORDER BY ts DESC LIMIT 1) z
         WHERE d.user_id = $1 AND d.id IS DISTINCT FROM $2
         ORDER BY d.id",
    )
    .bind(user_id)
    .bind(viewer)
    .bind(start)
    .bind(end)
    .fetch_all(&s.pool)
    .await?;
    if devices.is_empty() {
        return Ok(RollupsResponse { days: Vec::new() });
    }

    let days = days(&s.pool, tz, start, end).await?;
    let cfg = s.cfg.attention();
    let ctx = Ctx {
        pool: &s.pool,
        user_id,
        epoch,
        viewer,
        tz,
        rules: credit::rules_fingerprint(&cfg),
        cfg,
        now,
    };
    let mut merged: BTreeMap<String, DayRollup> = BTreeMap::new();
    for (device, first, last) in devices {
        for day in device_days(&ctx, device, (first, last), &days).await? {
            match merged.get_mut(&day.date) {
                Some(m) => m.merge(&day),
                None => {
                    merged.insert(day.date.clone(), day);
                }
            }
        }
    }
    Ok(RollupsResponse {
        days: merged.into_values().collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use hindsight_core::{EventKind, Source};

    fn t(d: u32, h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, d, h, 0, 0).unwrap()
    }

    fn day(d: u32) -> Day {
        Day {
            date: format!("2026-11-{d:02}"),
            start: t(d, 0),
            end: t(d + 1, 0),
        }
    }

    #[test]
    fn days_outside_a_devices_events_are_skipped() {
        // Events from the 10th, 22:00 to the 12th, 03:00.
        let (first, last) = (t(10, 22), t(12, 3));
        assert!(!touches(&day(9), first, last));
        assert!(touches(&day(10), first, last));
        assert!(touches(&day(12), first, last));
        // A run going on at midnight reaches into the 13th only if it ran within 6 h of it.
        assert!(!touches(&day(13), first, last));
        assert!(touches(&day(13), first, t(12, 19)));
    }

    #[test]
    fn days_settle_an_hour_after_their_end_or_their_last_event() {
        // Still going on, or an agent run may be.
        assert!(!settled(&day(20), Some(t(20, 12)), t(20, 12)));
        assert!(!settled(&day(19), Some(t(20, 0)), t(20, 0)));
        // Over, whatever came after it.
        assert!(settled(&day(19), Some(t(20, 12)), t(20, 12)));
        // Going on, but nothing has happened for an hour, or at all.
        assert!(settled(&day(20), Some(t(20, 11)), t(20, 12)));
        assert!(settled(&day(20), None, t(21, 1)));
    }

    #[test]
    fn the_window_reaches_around_the_day_but_not_past_now() {
        let ev = |ts| Event::new(ts, Source::Editor, EventKind::EditorActivity);
        let events: Vec<Event> = [t(9, 12), t(9, 20), t(10, 9), t(11, 0), t(11, 2)]
            .into_iter()
            .map(ev)
            .collect();
        let w = window(&events, &day(10), t(20, 0));
        assert_eq!(
            w.iter().map(|e| e.ts).collect::<Vec<_>>(),
            [t(9, 20), t(10, 9), t(11, 0)]
        );
        let w = window(&events, &day(10), t(10, 10));
        assert_eq!(
            w.iter().map(|e| e.ts).collect::<Vec<_>>(),
            [t(9, 20), t(10, 9)]
        );
    }
}
