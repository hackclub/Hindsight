//! Device uploads: `GET /api/v1/batches/head` and `POST /api/v1/batches`.
//!
//! Each device keeps a hash chain of event batches (`hindsight_core::chain`). The server
//! stores a batch only if it links onto the newest batch it already holds and its hash
//! matches its events, so history can't be rewritten once uploaded. Every batch is stamped
//! with the server clock on receipt. After storing, the affected time is recomputed from
//! the events (see [`crate::credit`]); clients never report totals.
//!
//! An event no genuine client produces (see [`set_aside_reason`]) is part of the chain all
//! the same, so the upload is accepted as usual, but the event is kept in
//! `set_aside_events` instead of `events` and nothing counts it. So is one dated long
//! before an upload receipt sealed ahead of it in the chain (see [`crate::receipts`]).

use std::collections::HashSet;

use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use hindsight_core::api::{
    ServerHead, UploadRequest, UploadResponse, MAX_UPLOAD_BATCHES, MAX_UPLOAD_EVENTS,
};
use hindsight_core::chain::{self, Batch, ChainError, Hash, GENESIS};
use hindsight_core::event::{Event, EventKind, Source};
use hindsight_core::SCHEMA_VERSION;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::auth::DeviceAuth;
use crate::credit;
use crate::error::{AppError, AppResult};
use crate::receipts::{self, Check};
use crate::state::{AppState, SyncNotice};

/// Events stamped further in the future than this are set aside (a clock that far off, or a
/// forged timestamp). Closer ones are stored but never credited (see
/// [`credit::CLOCK_TOLERANCE`]).
const MAX_CLOCK_AHEAD: Duration = Duration::days(1);

/// Upper bounds for the free-form strings an event may carry. Real events are far below.
const MAX_PROJECT_LEN: usize = 512;
const MAX_SHORT_LEN: usize = 128;

/// No Hindsight client existed before 2026-01-01 UTC, so an older event is forged (or its
/// computer's clock is broken). Without this floor, one event dated 1970 would make the
/// server recompute 56 years of days.
pub const EARLIEST_EVENT_MS: i64 = 1_767_225_600_000;

/// Ceilings for the numbers an event carries. Real values are orders of magnitude below:
/// they are here so forged counts can't overflow the sums behind stats and costs.
const MAX_RUN_TOKENS: u64 = 10_000_000_000;
const MAX_LINES: u32 = 100_000_000;
const MAX_TEXT_LEN: u32 = 10_000_000;
const MAX_DURATION_MS: u64 = 7 * 24 * 3_600_000;
/// Input, in a test or in an agent app, is recorded every 15 seconds, give or take a sample.
const MAX_INPUT_SECS: u32 = 60;
/// Typing before a prompt is looked for at most this far back.
const MAX_PROMPT_INPUT_SECS: u32 = hindsight_core::attention::WRITING_LOOKBACK_SECS as u32;
/// A hundred years: a program's file can carry any date, but not one that old.
const MAX_BUILD_AGE_S: u64 = 100 * 366 * 86_400;
/// Interrupts on one finished run. Stopping the agent ends its run, so a run is stopped at
/// most once: the daemon records each stopped run as its own finish.
const MAX_RUN_INTERRUPTS: u32 = 1;

/// Numbers no real client sends: out-of-range counts, or token counts on anything but the
/// finished run they describe.
fn check_numbers(e: &Event) -> Result<(), &'static str> {
    let m = &e.meta;
    if m.typed_permille.is_some_and(|p| p > 1000) {
        return Err("typed_permille is over 1000");
    }
    if m.text_len.is_some_and(|n| n > MAX_TEXT_LEN) {
        return Err("text_len is out of range");
    }
    if let Some(deleted) = m.deleted_keys {
        // Deletions are some of an edit's keystrokes, so never more than its characters.
        if e.kind != EventKind::EditorActivity || m.text_len.is_none_or(|n| deleted > n) {
            return Err("deleted_keys is only on an edit, and within its length");
        }
    }
    if m.duration_ms.is_some_and(|n| n > MAX_DURATION_MS) {
        return Err("duration_ms is out of range");
    }
    if m.interrupts.is_some_and(|n| n > MAX_RUN_INTERRUPTS) {
        return Err("a run can only be stopped once");
    }
    let lines = [
        m.lines_added,
        m.lines_removed,
        m.files_changed,
        m.agent_lines,
        m.own_lines,
        m.typed_lines,
    ];
    if lines.into_iter().flatten().any(|n| n > MAX_LINES) {
        return Err("a line or file count is out of range");
    }
    let most = match e.kind {
        EventKind::PromptSubmitted => MAX_PROMPT_INPUT_SECS,
        _ => MAX_INPUT_SECS,
    };
    if m.input_secs.is_some_and(|n| n > most) {
        return Err("there can't have been input in that many seconds");
    }
    if m.build_age_s.is_some_and(|n| n > MAX_BUILD_AGE_S) {
        return Err("build_age_s is out of range");
    }
    let tokens = [
        m.input_tokens,
        m.output_tokens,
        m.cache_read_tokens,
        m.cache_write_tokens,
    ];
    if tokens.iter().any(Option::is_some) && e.kind != EventKind::AgentRunFinished {
        return Err("token counts may only be on a finished agent run");
    }
    if tokens.into_iter().flatten().any(|n| n > MAX_RUN_TOKENS) {
        return Err("a token count is out of range");
    }
    Ok(())
}

/// Check what an event may carry. Unknown fields were already rejected while parsing.
///
/// A failure refuses the whole upload: these rules keep text out of places it mustn't be,
/// and every genuine client checks them itself before storing an event.
pub fn validate_event(e: &Event) -> Result<(), String> {
    if e.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "event {} has schema_version {} (server speaks {SCHEMA_VERSION})",
            e.id, e.schema_version
        ));
    }
    e.check_text()
        .map_err(|why| format!("event {}: {why}", e.id))
}

/// Why `e` is set aside rather than counted, if it is: something no genuine client
/// produces. A device's chain can't skip an event, so refusing it would stop the device's
/// uploads for good; instead the upload is accepted and the event earns nothing.
pub fn set_aside_reason(e: &Event, now: DateTime<Utc>) -> Option<&'static str> {
    if e.ts > now + MAX_CLOCK_AHEAD {
        return Some("future");
    }
    if e.ts.timestamp_millis() < EARLIEST_EVENT_MS {
        return Some("before_hindsight");
    }
    if check_numbers(e).is_err() {
        return Some("numbers");
    }
    // Only presence sees a test, and the daemon takes one from nobody else.
    let is_test = matches!(e.kind, EventKind::TestStarted | EventKind::TestInput);
    if is_test && e.source != Source::Daemon {
        return Some("test_source");
    }
    let too_long = |v: &Option<String>, max: usize| v.as_ref().is_some_and(|s| s.len() > max);
    let m = &e.meta;
    if too_long(&e.project, MAX_PROJECT_LEN)
        || too_long(&m.tool_name, MAX_SHORT_LEN)
        || too_long(&m.language, MAX_SHORT_LEN)
        || too_long(&m.content_hash, MAX_SHORT_LEN)
        || too_long(&m.session_hash, MAX_SHORT_LEN)
        || too_long(&m.entity_hash, MAX_SHORT_LEN)
        || too_long(&m.code_hash, MAX_SHORT_LEN)
        || matches!(&e.source, Source::Other(s) if s.len() > MAX_SHORT_LEN)
    {
        return Some("oversized");
    }
    None
}

/// Check the request as a whole and decode the batches. No database access.
pub fn validate(req: UploadRequest) -> Result<Vec<Batch>, String> {
    if req.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "unsupported schema_version {} (server speaks {SCHEMA_VERSION})",
            req.schema_version
        ));
    }
    if req.batches.len() > MAX_UPLOAD_BATCHES {
        return Err(format!("too many batches (max {MAX_UPLOAD_BATCHES})"));
    }
    let total: usize = req.batches.iter().map(|b| b.events.len()).sum();
    if total > MAX_UPLOAD_EVENTS {
        return Err(format!("too many events (max {MAX_UPLOAD_EVENTS})"));
    }
    if req.batches.windows(2).any(|w| w[1].seq != w[0].seq + 1) {
        return Err("batches must be consecutive and in order".into());
    }
    let mut out = Vec::with_capacity(req.batches.len());
    for wire in req.batches {
        if wire.seq == 0 || i64::try_from(wire.seq).is_err() {
            return Err("batch seq out of range".into());
        }
        for e in &wire.events {
            validate_event(e)?;
        }
        out.push(
            wire.decode()
                .map_err(|_| "batch hashes must be 64 hex characters".to_string())?,
        );
    }
    Ok(out)
}

/// The newest stored batch of a device, or `(0, GENESIS)`.
async fn current_head(conn: &mut sqlx::PgConnection, device_id: Uuid) -> AppResult<(u64, Hash)> {
    let row: Option<(i64, Vec<u8>)> = sqlx::query_as(
        "SELECT seq, hash FROM chain_batches WHERE device_id = $1 ORDER BY seq DESC LIMIT 1",
    )
    .bind(device_id)
    .fetch_optional(conn)
    .await?;
    match row {
        None => Ok((0, GENESIS)),
        Some((seq, hash)) => Ok((
            seq as u64,
            Hash::try_from(hash).map_err(|_| AppError::internal("corrupt stored hash"))?,
        )),
    }
}

fn server_head(s: &AppState, user_id: Uuid, (seq, hash): (u64, Hash)) -> ServerHead {
    ServerHead {
        seq,
        hash: (seq > 0).then(|| chain::to_hex(&hash)),
        rules: s.cfg.rules(),
        user_id: Some(user_id),
    }
}

pub async fn head(State(s): State<AppState>, auth: DeviceAuth) -> AppResult<Json<ServerHead>> {
    let mut conn = s.pool.acquire().await?;
    let head = current_head(&mut conn, auth.device_id).await?;
    Ok(Json(server_head(&s, auth.user_id, head)))
}

fn chain_error(e: ChainError, expected: u64) -> AppError {
    match e {
        ChainError::BadSeq { seq } => AppError::conflict(format!(
            "batch {seq} does not follow the server's head; expected batch {expected}"
        )),
        ChainError::BrokenLink { seq } => AppError::conflict(format!(
            "batch {seq} does not link onto the batch the server already has"
        )),
        ChainError::BadHash { seq } => {
            AppError::bad_request(format!("batch {seq}: hash does not match its events"))
        }
        ChainError::BadHex => AppError::bad_request("invalid hash"),
    }
}

/// What an upload stored.
struct Appended {
    /// The batches that were new.
    fresh: Vec<Batch>,
    /// Their events that count: everything not set aside.
    counted: Vec<Event>,
    head: (u64, Hash),
    /// A receipt for the device, if it gets one (see [`crate::receipts`]).
    receipt: Option<String>,
}

/// Store the batches that extend the chain.
async fn append(
    tx: &mut Transaction<'_, Postgres>,
    auth: &DeviceAuth,
    receipt_key: &[u8; 32],
    batches: Vec<Batch>,
    now: DateTime<Utc>,
) -> AppResult<Appended> {
    // One upload per device at a time, so two retries can't both append batch N.
    let before = receipts::lock(tx, auth.device_id).await?;
    let others = receipts::other_devices(tx, auth).await?;
    let mut check = Check::new(receipt_key, auth.device_id, before, others);
    let (mut seq, mut hash) = current_head(tx, auth.device_id).await?;

    let mut fresh = Vec::new();
    for b in batches {
        if b.seq <= seq {
            // A retry of something we already have: fine if it is the same batch.
            let (stored,): (Vec<u8>,) =
                sqlx::query_as("SELECT hash FROM chain_batches WHERE device_id = $1 AND seq = $2")
                    .bind(auth.device_id)
                    .bind(b.seq as i64)
                    .fetch_one(&mut **tx)
                    .await?;
            if stored != b.hash {
                return Err(AppError::conflict(format!(
                    "batch {} differs from the one already uploaded",
                    b.seq
                )));
            }
            continue;
        }
        chain::verify_link(seq, &hash, &b).map_err(|e| chain_error(e, seq + 1))?;
        (seq, hash) = (b.seq, b.hash);
        fresh.push(b);
    }

    for b in &fresh {
        sqlx::query(
            "INSERT INTO chain_batches (device_id, seq, prev_hash, hash, event_count)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(auth.device_id)
        .bind(b.seq as i64)
        .bind(b.prev_hash.to_vec())
        .bind(b.hash.to_vec())
        .bind(b.events.len() as i32)
        .execute(&mut **tx)
        .await?;
    }

    // An id this device already sent can't count again: the earlier copy stands.
    let sent: Vec<Uuid> = fresh.iter().flat_map(|b| &b.events).map(|e| e.id).collect();
    let mut seen: HashSet<Uuid> = if sent.is_empty() {
        HashSet::new()
    } else {
        sqlx::query_as::<_, (Uuid,)>(
            "SELECT id FROM events WHERE device_id = $1 AND id = ANY($2)
             UNION SELECT id FROM set_aside_events WHERE device_id = $1 AND id = ANY($2)",
        )
        .bind(auth.device_id)
        .bind(&sent)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(|(id,)| id)
        .collect()
    };

    let mut kept = Rows::default();
    let mut aside = Rows::default();
    let mut counted = Vec::new();
    for b in &fresh {
        for (i, e) in b.events.iter().enumerate() {
            let reason = if seen.insert(e.id) {
                set_aside_reason(e, now).or_else(|| check.event(e))
            } else {
                Some("repeated_id")
            };
            let rows = if reason.is_some() {
                &mut aside
            } else {
                counted.push(e.clone());
                &mut kept
            };
            rows.push(b.seq, i, e, reason.unwrap_or_default())?;
        }
    }
    if !kept.ids.is_empty() {
        sqlx::query(
            "INSERT INTO events (device_id, id, user_id, batch_seq, idx, ts, body)
             SELECT $1, t.id, $2, t.seq, t.idx, t.ts, t.body::jsonb
             FROM UNNEST($3::uuid[], $4::bigint[], $5::int[], $6::timestamptz[], $7::text[])
                  AS t(id, seq, idx, ts, body)",
        )
        .bind(auth.device_id)
        .bind(auth.user_id)
        .bind(&kept.ids)
        .bind(&kept.seqs)
        .bind(&kept.idxs)
        .bind(&kept.tss)
        .bind(&kept.bodies)
        .execute(&mut **tx)
        .await?;
    }
    if !aside.ids.is_empty() {
        sqlx::query(
            "INSERT INTO set_aside_events (device_id, id, user_id, batch_seq, idx, reason, body)
             SELECT $1, t.id, $2, t.seq, t.idx, t.reason, t.body::jsonb
             FROM UNNEST($3::uuid[], $4::bigint[], $5::int[], $6::text[], $7::text[])
                  AS t(id, seq, idx, reason, body)",
        )
        .bind(auth.device_id)
        .bind(auth.user_id)
        .bind(&aside.ids)
        .bind(&aside.seqs)
        .bind(&aside.idxs)
        .bind(&aside.reasons)
        .bind(&aside.bodies)
        .execute(&mut **tx)
        .await?;
    }
    let (after, receipt) = check.finish(now);
    if after != before {
        receipts::save(tx, auth.device_id, &after).await?;
    }
    Ok(Appended {
        fresh,
        counted,
        head: (seq, hash),
        receipt,
    })
}

/// Columns of events to insert, one vector each.
#[derive(Default)]
struct Rows {
    ids: Vec<Uuid>,
    seqs: Vec<i64>,
    idxs: Vec<i32>,
    tss: Vec<DateTime<Utc>>,
    reasons: Vec<&'static str>,
    bodies: Vec<String>,
}

impl Rows {
    fn push(&mut self, seq: u64, idx: usize, e: &Event, reason: &'static str) -> AppResult<()> {
        self.ids.push(e.id);
        self.seqs.push(seq as i64);
        self.idxs.push(idx as i32);
        self.tss.push(e.ts);
        self.reasons.push(reason);
        self.bodies
            .push(serde_json::to_string(e).map_err(AppError::internal)?);
        Ok(())
    }
}

pub async fn upload(
    State(s): State<AppState>,
    auth: DeviceAuth,
    Json(req): Json<UploadRequest>,
) -> AppResult<Json<UploadResponse>> {
    let batches = validate(req).map_err(AppError::bad_request)?;

    let mut tx = s.pool.begin().await?;
    let up = append(&mut tx, &auth, &s.receipt_key, batches, Utc::now()).await?;
    credit::note_pending(&mut tx, auth.user_id, &up.counted).await?;
    let (received_at,): (DateTime<Utc>,) =
        sqlx::query_as("SELECT now()").fetch_one(&mut *tx).await?;
    tx.commit().await?;

    // Set-aside events are acknowledged like the rest.
    let accepted_events: usize = up.fresh.iter().map(|b| b.events.len()).sum();
    // Recompute around the new events, and the last few minutes even when nothing is new:
    // runs that went quiet close and pending Watching settles as time passes. In a task of
    // its own, so it finishes when the client stops waiting. The events are stored either
    // way, so a failure doesn't fail the upload: what is left to credit is written down
    // with them, and done by the next upload or when the server starts.
    let (pool, rules) = (s.pool.clone(), s.cfg.attention());
    let settled =
        tokio::spawn(async move { credit::settle(&pool, auth.user_id, &rules, received_at).await })
            .await;
    match settled {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::error!(error = ?e, "crediting an upload failed; trying again later"),
        Err(e) => tracing::error!(error = %e, "crediting an upload stopped; trying again later"),
    }

    let accepted_events = u32::try_from(accepted_events).unwrap_or(u32::MAX);
    if accepted_events > 0 {
        // Nobody listening is fine.
        let _ = s.events.send(SyncNotice {
            user_id: auth.user_id,
            kind: "sync",
            username: auth.username,
            events: accepted_events,
            received_at,
        });
    }

    Ok(Json(UploadResponse {
        received_at,
        head: server_head(&s, auth.user_id, up.head),
        accepted_batches: u32::try_from(up.fresh.len()).unwrap_or(u32::MAX),
        accepted_events,
        receipt: up.receipt,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hindsight_core::api::WireBatch;
    use hindsight_core::event::EventKind;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap()
    }
    fn ev(secs: i64) -> Event {
        Event::new(
            DateTime::from_timestamp(secs, 0).unwrap(),
            Source::ClaudeCode,
            EventKind::UserActive,
        )
    }
    fn chain_of(n: u64) -> Vec<WireBatch> {
        let mut prev = GENESIS;
        (1..=n)
            .map(|seq| {
                let b = Batch::seal(seq, prev, vec![ev(1_799_999_000 + seq as i64)]);
                prev = b.hash;
                WireBatch::from(&b)
            })
            .collect()
    }
    fn req(batches: Vec<WireBatch>) -> UploadRequest {
        UploadRequest {
            schema_version: SCHEMA_VERSION,
            batches,
        }
    }

    #[test]
    fn accepts_a_normal_upload() {
        let out = validate(req(chain_of(3))).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(chain::verify_chain(&out), Ok(()));
    }

    #[test]
    fn an_empty_upload_is_fine() {
        assert!(validate(req(vec![])).unwrap().is_empty());
    }

    #[test]
    fn rejects_wrong_schema() {
        let mut r = req(chain_of(1));
        r.schema_version = 99;
        assert!(validate(r).is_err());

        let mut b = chain_of(1);
        b[0].events[0].schema_version = 99;
        assert!(validate(req(b)).is_err());
    }

    #[test]
    fn rejects_out_of_order_batches() {
        let mut b = chain_of(3);
        b.swap(1, 2);
        assert!(validate(req(b)).is_err());
    }

    #[test]
    fn rejects_bad_hex() {
        let mut b = chain_of(1);
        b[0].hash = "nope".into();
        assert!(validate(req(b)).is_err());
    }

    #[test]
    fn text_where_it_doesnt_belong_refuses_the_upload() {
        let mut e = ev(1_799_999_000);
        e.meta.checkin_text = Some("my prompt".into());
        assert!(validate_event(&e).is_err());
        let b = Batch::seal(1, GENESIS, vec![e]);
        assert!(validate(req(vec![WireBatch::from(&b)])).is_err());
    }

    #[test]
    fn failed_tool_calls_and_stopped_runs_are_accepted_where_they_belong() {
        let json = |kind: &str, meta: &str| {
            format!(
                r#"{{"schema_version":1,"id":"01a21da4-6081-738d-b767-4e9a55c30b82","ts":1799999000000,"source":"claude_code","kind":"{kind}","meta":{meta}}}"#
            )
        };
        let parse = |kind, meta| serde_json::from_str::<Event>(&json(kind, meta)).unwrap();
        let failed = parse(
            "tool_used",
            r#"{"tool_name":"Bash","tool_failed":true,"interrupted":true}"#,
        );
        assert_eq!(validate_event(&failed), Ok(()));
        let stopped = parse("agent_run_finished", r#"{"interrupts":1}"#);
        assert_eq!(validate_event(&stopped), Ok(()));
        // Anywhere else they refuse the upload, like text where it doesn't belong.
        assert!(validate_event(&parse("prompt_submitted", r#"{"tool_failed":true}"#)).is_err());
        assert!(validate_event(&parse("tool_used", r#"{"interrupts":1}"#)).is_err());
    }

    #[test]
    fn checks_are_accepted_as_a_tool_a_hash_and_a_result() {
        let parse = |kind: &str, check: &str| {
            serde_json::from_str::<Event>(&format!(
                r#"{{"schema_version":1,"id":"01a21da4-6081-738d-b767-4e9a55c30b82","ts":1799999000000,"source":"claude_code","kind":"{kind}","meta":{{"checks":[{check}]}}}}"#
            ))
        };
        let hash = "ab".repeat(32);
        let check = format!(r#"{{"tool":"cargo_test","target":"{hash}","result":"failed"}}"#);
        let e = parse("tool_used", &check).unwrap();
        assert_eq!(validate_event(&e), Ok(()));
        assert_eq!(set_aside_reason(&e, now()), None);
        assert!(validate_event(&parse("prompt_submitted", &check).unwrap()).is_err());
        let text = r#"{"tool":"cargo_test","target":"my command","result":"failed"}"#;
        assert!(validate_event(&parse("tool_used", text).unwrap()).is_err());
        assert!(parse("tool_used", r#"{"tool":"my command","result":"failed"}"#).is_err());
    }

    #[test]
    fn events_no_client_sends_are_accepted_but_set_aside() {
        let base = ev(1_799_999_000);
        let reason = |f: &dyn Fn(&mut Event)| {
            let mut e = base.clone();
            f(&mut e);
            // Never a reason to refuse the upload.
            assert_eq!(validate_event(&e), Ok(()));
            set_aside_reason(&e, now())
        };
        assert_eq!(reason(&|_| {}), None);

        // Dates.
        let at = |ms: i64| DateTime::from_timestamp_millis(ms).unwrap();
        assert_eq!(reason(&|e| e.ts = at(0)), Some("before_hindsight"));
        assert_eq!(reason(&|e| e.ts = at(EARLIEST_EVENT_MS)), None);
        assert_eq!(
            reason(&|e| e.ts = now() + Duration::days(2)),
            Some("future")
        );
        // A few hours ahead is stored, and left uncredited by crediting.
        assert_eq!(reason(&|e| e.ts = now() + Duration::hours(3)), None);

        // Oversized fields.
        assert_eq!(
            reason(&|e| e.project = Some("x".repeat(MAX_PROJECT_LEN + 1))),
            Some("oversized")
        );
        assert_eq!(
            reason(&|e| e.meta.tool_name = Some("x".repeat(MAX_SHORT_LEN + 1))),
            Some("oversized")
        );

        // Numbers.
        let numbers = Some("numbers");
        assert_eq!(reason(&|e| e.meta.typed_permille = Some(1001)), numbers);
        assert_eq!(
            reason(&|e| e.meta.text_len = Some(MAX_TEXT_LEN + 1)),
            numbers
        );
        assert_eq!(reason(&|e| e.meta.duration_ms = Some(u64::MAX)), numbers);
        assert_eq!(reason(&|e| e.meta.lines_added = Some(u32::MAX)), numbers);
        // A stopped run is stopped once.
        let stopped = |n: u32| {
            move |e: &mut Event| {
                e.kind = EventKind::AgentRunFinished;
                e.meta.interrupts = Some(n);
            }
        };
        assert_eq!(reason(&stopped(1)), None);
        assert_eq!(reason(&stopped(2)), numbers);
        // A test comes from the daemon, with no more input than its time holds.
        let test = |e: &mut Event| {
            e.kind = EventKind::TestInput;
            e.source = Source::Daemon;
            e.project = Some("game".into());
            e.meta.test_kind = Some(hindsight_core::TestKind::App);
            e.meta.input_secs = Some(15);
        };
        assert_eq!(reason(&test), None);
        assert_eq!(
            reason(&|e| {
                test(e);
                e.source = Source::ClaudeCode;
            }),
            Some("test_source")
        );
        assert_eq!(
            reason(&|e| {
                test(e);
                e.meta.input_secs = Some(900);
            }),
            numbers
        );
        // No more typing than there was time for.
        let measured = |kind, secs| {
            move |e: &mut Event| {
                e.kind = kind;
                e.source = Source::Daemon;
                e.meta.input_secs = Some(secs);
            }
        };
        assert_eq!(reason(&measured(EventKind::PromptSubmitted, 600)), None);
        assert_eq!(reason(&measured(EventKind::PromptSubmitted, 601)), numbers);
        assert_eq!(reason(&measured(EventKind::UserActive, 15)), None);
        assert_eq!(reason(&measured(EventKind::UserActive, 61)), numbers);
        // Deletions belong on an edit, and are some of its keystrokes.
        let edit = |e: &mut Event| {
            e.kind = EventKind::EditorActivity;
            e.meta.text_len = Some(80);
            e.meta.typed_permille = Some(1000);
            e.meta.deleted_keys = Some(6);
        };
        assert_eq!(reason(&edit), None);
        assert_eq!(
            reason(&|e| {
                edit(e);
                e.meta.deleted_keys = Some(81);
            }),
            numbers
        );
        assert_eq!(
            reason(&|e| {
                edit(e);
                e.kind = EventKind::PromptSubmitted;
            }),
            numbers
        );
        // Tokens belong on a finished run, and only in sane amounts.
        assert_eq!(reason(&|e| e.meta.output_tokens = Some(100)), numbers);
        let finished = |e: &mut Event| {
            e.kind = EventKind::AgentRunFinished;
            e.meta.output_tokens = Some(2_000);
            e.meta.cache_read_tokens = Some(40_000_000);
        };
        assert_eq!(reason(&finished), None);
        assert_eq!(
            reason(&|e| {
                finished(e);
                e.meta.input_tokens = Some(u64::MAX);
            }),
            numbers
        );
        // Real values pass.
        assert_eq!(
            reason(&|e| {
                e.meta.typed_permille = Some(1000);
                e.meta.text_len = Some(5_000);
                e.meta.duration_ms = Some(90_000);
            }),
            None
        );
    }

    #[test]
    fn an_id_sent_twice_is_not_refused() {
        let e = ev(1_799_999_000);
        let twice = Batch::seal(1, GENESIS, vec![e.clone(), e]);
        assert!(validate(req(vec![WireBatch::from(&twice)])).is_ok());
    }

    #[test]
    fn rejects_oversized_uploads() {
        let many = chain_of(MAX_UPLOAD_BATCHES as u64 + 1);
        assert!(validate(req(many)).is_err());
    }
}
