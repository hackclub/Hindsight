//! End-to-end test against a real Postgres. Runs only when `DATABASE_URL` is set (CI and
//! `docker compose up -d` provide one); otherwise it prints a notice and passes.
//!
//! Each run creates a throwaway database, so it never touches your dev data.

use std::str::FromStr;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use hindsight_core::api::WireBatch;
use hindsight_core::chain::{Batch, GENESIS};
use hindsight_core::event::CheckinKind;
use hindsight_core::{Event, EventKind, Source};
use hindsight_server::config::Config;
use hindsight_server::state::AppState;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, PgPool};
use tower::ServiceExt;
use uuid::Uuid;

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(b) = bearer {
        req = req.header(header::AUTHORIZATION, format!("Bearer {b}"));
    }
    let req = match body {
        Some(v) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

struct TestDb {
    admin: PgConnectOptions,
    name: String,
    pool: PgPool,
    url: String,
}

impl TestDb {
    async fn create(base_url: &str) -> TestDb {
        let base = PgConnectOptions::from_str(base_url).expect("valid DATABASE_URL");
        let admin = base.clone().database("postgres");
        let name = format!("hindsight_test_{}", Uuid::new_v4().simple());
        let mut conn = admin.connect().await.expect("connect to postgres");
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&mut conn)
            .await
            .expect("create test database");
        let opts = base.database(&name);
        let pool = PgPoolOptions::new()
            .max_connections(5)
            .connect_with(opts.clone())
            .await
            .expect("connect to test database");
        let url = base_url
            .rsplit_once('/')
            .map(|(head, _)| format!("{head}/{name}"))
            .unwrap_or_else(|| base_url.to_string());
        TestDb {
            admin,
            name,
            pool,
            url,
        }
    }

    async fn drop(self) {
        self.pool.close().await;
        if let Ok(mut conn) = self.admin.connect().await {
            let _ = sqlx::query(&format!(
                "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                self.name
            ))
            .execute(&mut conn)
            .await;
        }
    }
}

fn minute_ago(mins: i64) -> i64 {
    let t = (Utc::now() - Duration::minutes(mins)).timestamp();
    t - t % 60
}

#[tokio::test]
async fn opencode_events_upload_and_keep_their_source() {
    let Ok(base_url) = std::env::var("DATABASE_URL") else {
        eprintln!("DATABASE_URL not set; skipping Postgres integration test");
        return;
    };
    let db = TestDb::create(&base_url).await;
    hindsight_server::prepare_database(&db.pool)
        .await
        .expect("migrations");
    let state = AppState::new(db.pool.clone(), Config::for_tests(db.url.clone())).unwrap();
    let app = hindsight_server::router(state);

    let (user_id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO users (hca_id, username, slack_id, verification_status)
         VALUES ('ident!oc', 'opencoder', 'U456', 'verified') RETURNING id",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let key = "hsd_opencode_device_key";
    sqlx::query("INSERT INTO devices (user_id, name, api_key_hash) VALUES ($1, 'mac', $2)")
        .bind(user_id)
        .bind(blake3::hash(key.as_bytes()).as_bytes().to_vec())
        .execute(&db.pool)
        .await
        .unwrap();

    let t0 = chrono::DateTime::from_timestamp(minute_ago(30), 0).unwrap();
    let at = |secs: i64, kind: EventKind| {
        Event::new(t0 + Duration::seconds(secs), Source::opencode(), kind)
            .with_project(Some("hindsight".into()))
    };
    let mut finished = at(45, EventKind::AgentRunFinished);
    finished.meta.model = Some("claude-sonnet-5-5".into());
    finished.meta.input_tokens = Some(10);
    finished.meta.output_tokens = Some(20);
    // A shell command that ran tests: checks upload and are stored like the rest.
    let mut tested = at(20, EventKind::ToolUsed);
    let check = json!({"tool": "cargo_test", "target": "ab".repeat(32), "result": "passed"});
    tested.meta.checks = vec![serde_json::from_value(check.clone()).unwrap()];
    let batch = Batch::seal(
        1,
        GENESIS,
        vec![
            at(0, EventKind::PromptSubmitted),
            at(0, EventKind::AgentRunStarted),
            tested,
            at(30, EventKind::Commit),
            finished,
        ],
    );
    let body = json!({"schema_version": 1, "batches": [WireBatch::from(&batch)]});
    let (st, resp) = call(&app, "POST", "/api/v1/batches", Some(key), Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["accepted_events"], 5);
    assert_eq!(resp["head"]["seq"], 1);

    let (sources,): (Vec<String>,) = sqlx::query_as(
        "SELECT array_agg(DISTINCT (body->'source')::text) FROM events WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(sources, vec![r#"{"other": "opencode"}"#.to_string()]);
    let (stored,): (Value,) = sqlx::query_as(
        "SELECT body->'meta'->'checks' FROM events
         WHERE user_id = $1 AND body->'meta' ? 'checks'",
    )
    .bind(user_id)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(stored, json!([check]));
    db.drop().await;
}

#[tokio::test]
async fn migrations_device_flow_uploads_and_stats() {
    let Ok(base_url) = std::env::var("DATABASE_URL") else {
        eprintln!("DATABASE_URL not set; skipping Postgres integration test");
        return;
    };
    let db = TestDb::create(&base_url).await;

    // --- migrations (and idempotence of the startup partition step) -------------------
    hindsight_server::prepare_database(&db.pool)
        .await
        .expect("migrations");
    hindsight_server::prepare_database(&db.pool)
        .await
        .expect("migrations are re-runnable");
    let (tables,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM information_schema.tables
         WHERE table_schema = 'public' AND table_name IN
         ('users','devices','projects','minute_buckets','chain_heads','submissions','evidence',
          'chain_batches','events','credited_minutes')",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(tables, 10);
    let (parts,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM pg_inherits WHERE inhparent = 'minute_buckets'::regclass",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(
        parts >= 2,
        "current and next month partitions exist, got {parts}"
    );

    let state = AppState::new(db.pool.clone(), Config::for_tests(db.url.clone())).unwrap();
    let app = hindsight_server::router(state);

    // --- health -----------------------------------------------------------------------
    let (st, body) = call(&app, "GET", "/health", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["status"], "ok");

    // --- a user (normally created by the Hack Club Auth callback) ------------------------
    let (user_id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO users (hca_id, username, slack_id, verification_status)
         VALUES ('ident!test', 'orpheus', 'U123', 'verified') RETURNING id",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();

    // --- device-code flow ------------------------------------------------------------------
    let (st, code) = call(
        &app,
        "POST",
        "/device/code",
        None,
        Some(json!({"device_name": "test laptop", "platform": "linux"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let device_code = code["device_code"].as_str().unwrap().to_string();
    let user_code = code["user_code"].as_str().unwrap().to_string();
    assert_eq!(code["interval"], 5);

    let (st, body) = call(
        &app,
        "POST",
        "/device/token",
        None,
        Some(json!({"device_code": device_code})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "authorization_pending");

    // Polling again immediately is rate limited.
    let (_, body) = call(
        &app,
        "POST",
        "/device/token",
        None,
        Some(json!({"device_code": device_code})),
    )
    .await;
    assert_eq!(body["error"], "slow_down");

    // The human approves in the browser (simulated).
    sqlx::query("UPDATE device_codes SET status = 'approved', user_id = $1, last_polled_at = NULL WHERE user_code = $2")
        .bind(user_id)
        .bind(&user_code)
        .execute(&db.pool)
        .await
        .unwrap();

    let (st, tok) = call(
        &app,
        "POST",
        "/device/token",
        None,
        Some(json!({"device_code": device_code})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tok}");
    let api_key = tok["api_key"].as_str().unwrap().to_string();
    assert!(api_key.starts_with("hsd_"));
    assert_eq!(tok["username"], "orpheus");

    // The key is shown once and stored hashed.
    let (stored,): (i64,) = sqlx::query_as("SELECT count(*) FROM devices WHERE api_key_hash = $1")
        .bind(blake3::hash(api_key.as_bytes()).as_bytes().to_vec())
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(stored, 1);
    sqlx::query("UPDATE device_codes SET last_polled_at = NULL")
        .execute(&db.pool)
        .await
        .unwrap();
    let (st, body) = call(
        &app,
        "POST",
        "/device/token",
        None,
        Some(json!({"device_code": device_code})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"], "expired_token",
        "a code can only be redeemed once"
    );

    // --- uploads ---------------------------------------------------------------------------
    // One session, 30 minutes ago, on a whole minute so the seconds add up exactly:
    //   0    prompt, the agent starts
    //   35   the window closes
    //   45   the agent finishes
    //   50   you scroll (15s after the window closed: confirms 0..35 as Watching)
    //   75   you type your answer to Byte (presence sees it)
    //   80   you answer Byte
    // => Hands-on 50..80 = 30, Watching 0..35 = 35, Unattended 35..45 = 10, 1 check-in.
    let t0 = chrono::DateTime::from_timestamp(minute_ago(30), 0).unwrap();
    // Input and focus come from presence, the daemon's; the rest from Claude Code.
    let at = |secs: i64, kind: EventKind| {
        let source = match kind {
            EventKind::UserActive | EventKind::FocusLost => Source::Daemon,
            _ => Source::ClaudeCode,
        };
        Event::new(t0 + Duration::seconds(secs), source, kind)
            .with_project(Some("hindsight".into()))
    };
    let batch1 = Batch::seal(
        1,
        GENESIS,
        vec![
            // The key that sent the prompt: without input near it, a prompt doesn't count.
            at(0, EventKind::UserActive),
            at(0, EventKind::PromptSubmitted),
            at(0, EventKind::AgentRunStarted),
            at(45, EventKind::AgentRunFinished),
        ],
    );
    // The answer to Byte carries its text: it's uploaded, readable only by you.
    let mut answer = at(80, EventKind::CheckinAnswered);
    answer.meta.checkin_kind = Some(CheckinKind::Question);
    answer.meta.checkin_text = Some("fixing the sync loop".into());
    let batch2 = Batch::seal(
        2,
        batch1.hash,
        vec![
            at(50, EventKind::UserActive),
            at(75, EventKind::UserActive),
            answer,
        ],
    );
    let upload = |batches: &[&Batch]| {
        json!({
            "schema_version": 1,
            "batches": batches.iter().map(|b| WireBatch::from(*b)).collect::<Vec<_>>(),
        })
    };

    let (st, _) = call(&app, "GET", "/api/v1/batches/head", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some("hsd_wrong"),
        Some(upload(&[&batch1])),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, head) = call(&app, "GET", "/api/v1/batches/head", Some(&api_key), None).await;
    assert_eq!(st, StatusCode::OK, "{head}");
    assert_eq!(head["seq"], 0);
    assert!(head["hash"].is_null());
    assert_eq!(
        head["rules"],
        json!({"window_s": 35, "confirm_s": 20, "contribution_s": 300, "testing": true, "previews": true, "typing": true, "checks": true})
    );

    let (st, resp) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some(&api_key),
        Some(upload(&[&batch1])),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["accepted_batches"], 1);
    assert_eq!(resp["accepted_events"], 4);
    assert_eq!(resp["head"]["seq"], 1);
    assert!(resp["received_at"].is_string());
    // New events earn a receipt for the daemon to seal into its chain.
    assert!(resp["receipt"].is_string(), "{resp}");

    // Retrying the same batch is harmless.
    let (st, resp) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some(&api_key),
        Some(upload(&[&batch1])),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["accepted_batches"], 0);
    assert!(resp.get("receipt").is_none(), "nothing new, no receipt");

    // Until you react, the agent's run counts as Unattended.
    let totals = |db: PgPool| async move {
        let row: (i64, i64, i64) = sqlx::query_as(
            "SELECT COALESCE(SUM(hands_on_s), 0)::bigint, COALESCE(SUM(watching_s), 0)::bigint,
                    COALESCE(SUM(unattended_s), 0)::bigint FROM credited_minutes",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        row
    };
    assert_eq!(totals(db.pool.clone()).await, (0, 0, 45));

    // A batch that skips one is refused, so the chain has no gaps.
    let batch3 = Batch::seal(3, batch2.hash, vec![at(120, EventKind::UserActive)]);
    let (st, resp) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some(&api_key),
        Some(upload(&[&batch3])),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{resp}");

    // A batch whose hash doesn't match its events is refused.
    let mut tampered = batch2.clone();
    tampered.events[0] = at(71, EventKind::UserActive);
    let (st, _) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some(&api_key),
        Some(upload(&[&tampered])),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Content can't be smuggled in: unknown event fields are rejected while parsing.
    let mut smuggled = upload(&[&batch2]);
    smuggled["batches"][0]["events"][0]["meta"]["prompt"] = json!("my secret prompt");
    let (st, _) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some(&api_key),
        Some(smuggled),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Text is only allowed on Byte answers and notes, never on other events.
    let mut texty = at(50, EventKind::UserActive);
    texty.meta.checkin_text = Some("my secret prompt".into());
    let wrong_place = Batch::seal(2, batch1.hash, vec![texty]);
    let (st, _) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some(&api_key),
        Some(upload(&[&wrong_place])),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, resp) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some(&api_key),
        Some(upload(&[&batch2])),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["head"]["seq"], 2);
    assert_eq!(totals(db.pool.clone()).await, (30, 35, 10));

    // History can't be rewritten: a different batch 2 is refused once one is stored.
    let fork = Batch::seal(2, batch1.hash, vec![at(120, EventKind::Commit)]);
    let (st, resp) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some(&api_key),
        Some(upload(&[&fork])),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{resp}");

    let (events, batches): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM events), (SELECT count(*) FROM chain_batches)",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!((events, batches), (7, 2));

    // A second computer of the same user, active during the same stretch: counted once.
    let second_key = "hsd_second_device_key";
    sqlx::query("INSERT INTO devices (user_id, name, api_key_hash) VALUES ($1, 'desktop', $2)")
        .bind(user_id)
        .bind(blake3::hash(second_key.as_bytes()).as_bytes().to_vec())
        .execute(&db.pool)
        .await
        .unwrap();
    // It even switches apps halfway, which must not cut off the first computer's stretch.
    let other = Batch::seal(
        1,
        GENESIS,
        vec![
            at(55, EventKind::UserActive),
            at(65, EventKind::FocusLost),
            at(75, EventKind::UserActive),
        ],
    );
    let (st, resp) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some(second_key),
        Some(upload(&[&other])),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["head"]["seq"], 1, "each device has its own chain");
    assert_eq!(totals(db.pool.clone()).await, (30, 35, 10));

    // --- stored time follows rule changes ---------------------------------------------------
    // Minutes credited under rules that no longer apply (here: a stale row) are redone when
    // the server starts with rules it hasn't recomputed under yet, and only then.
    let rules = Config::for_tests(db.url.clone()).attention();
    sqlx::query("UPDATE credited_minutes SET hands_on_s = 0, watching_s = 0")
        .execute(&db.pool)
        .await
        .unwrap();
    let n = hindsight_server::credit::recompute_if_rules_changed(&db.pool, &rules)
        .await
        .unwrap();
    assert_eq!(n, 1, "no rules recorded yet: everyone is recomputed");
    assert_eq!(totals(db.pool.clone()).await, (30, 35, 10));
    let n = hindsight_server::credit::recompute_if_rules_changed(&db.pool, &rules)
        .await
        .unwrap();
    assert_eq!(n, 0, "same rules: nothing to redo");
    sqlx::query("UPDATE server_state SET value = 'v1 window=45 confirm=30 contribution=0'")
        .execute(&db.pool)
        .await
        .unwrap();
    let n = hindsight_server::credit::recompute_if_rules_changed(&db.pool, &rules)
        .await
        .unwrap();
    assert_eq!(n, 1, "older rules recorded: recomputed again");
    assert_eq!(totals(db.pool.clone()).await, (30, 35, 10));

    // --- recap ------------------------------------------------------------------------------
    let start = (t0 - Duration::minutes(1)).timestamp_millis();
    let (st, recap) = call(
        &app,
        "GET",
        &format!("/api/v1/recap?start={start}&date=today"),
        Some(&api_key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{recap}");
    assert_eq!(recap["date"], "today");
    assert_eq!(recap["human_seconds"], 30);
    assert_eq!(recap["ai_assisted_seconds"], 35);
    assert_eq!(recap["unattended_seconds"], 10);
    assert_eq!(recap["checkins"], 1);
    assert_eq!(recap["estimated"], false);
    let (st, _) = call(
        &app,
        "GET",
        &format!("/api/v1/recap?start={start}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // --- your own check-ins -------------------------------------------------------------------
    let (st, list) = call(
        &app,
        "GET",
        &format!("/api/v1/checkins?start={start}"),
        Some(&api_key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{list}");
    let checkins = list["checkins"].as_array().unwrap();
    assert_eq!(checkins.len(), 1);
    assert_eq!(checkins[0]["text"], "fixing the sync loop");
    assert_eq!(checkins[0]["kind"], "question");
    assert_eq!(checkins[0]["project"], "hindsight");
    // Your other computer can read them too; nobody without a key can.
    let (st, _) = call(
        &app,
        "GET",
        &format!("/api/v1/checkins?start={start}"),
        Some(second_key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(
        &app,
        "GET",
        &format!("/api/v1/checkins?start={start}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // --- dashboard extras: kept code, summaries, settings ----------------------------------------
    let hour_ms = (Utc::now() - Duration::days(8)).timestamp_millis() / 3_600_000 * 3_600_000;
    let day = chrono::DateTime::from_timestamp_millis(hour_ms)
        .unwrap()
        .format("%Y-%m-%d")
        .to_string();
    let extras = |kept: Value, summary: &str, plan: f64, changed_at: i64| {
        json!({
            "kept": kept,
            "summaries": [{ "date": day, "text": summary }],
            "settings": { "plan_monthly_usd": plan, "summaries": true, "changed_at": changed_at },
        })
    };
    let put = |key: String, body: Value| {
        let app = app.clone();
        async move { call(&app, "PUT", "/api/v1/extras", Some(&key), Some(body)).await }
    };
    let changed = Utc::now().timestamp_millis();
    let (st, body) = put(
        api_key.clone(),
        extras(
            json!([{ "project": "hindsight", "hour": hour_ms, "lines": 10, "kept": 8 }]),
            "You fixed the sync loop.",
            20.0,
            changed,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    // The other computer: its kept code adds up, but the first summary and the newer
    // settings stay.
    let (st, body) = put(
        second_key.to_string(),
        extras(
            json!([{ "project": " hindsight ", "hour": hour_ms, "lines": 5, "kept": 1 }]),
            "Another take on the day.",
            200.0,
            changed - 60_000,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");

    let history = |key: String| {
        let app = app.clone();
        let (start, end) = (hour_ms - 86_400_000, hour_ms + 86_400_000);
        async move {
            call(
                &app,
                "GET",
                &format!("/api/v1/history?start={start}&end={end}&tz=UTC"),
                Some(&key),
                None,
            )
            .await
        }
    };
    let (st, h) = history(second_key.to_string()).await;
    assert_eq!(st, StatusCode::OK, "{h}");
    assert_eq!(
        h["kept"],
        json!([{ "date": day, "project": "hindsight", "lines": 15, "kept": 9 }])
    );
    assert_eq!(
        h["summaries"],
        json!([{ "date": day, "text": "You fixed the sync loop." }])
    );
    let (plan,): (Option<f64>,) =
        sqlx::query_as("SELECT plan_monthly_usd FROM user_settings WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        plan,
        Some(20.0),
        "older settings don't overwrite newer ones"
    );

    // A device's upload replaces its own kept rows, not the other device's.
    let (st, _) = put(api_key.clone(), extras(json!([]), "x", 20.0, changed)).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, h) = history(api_key.clone()).await;
    assert_eq!(h["kept"][0]["lines"], 5);

    let (st, _) = put(
        api_key.clone(),
        extras(
            json!([{ "project": "p", "hour": hour_ms, "lines": 1, "kept": 2 }]),
            "x",
            20.0,
            changed,
        ),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(
        &app,
        "PUT",
        "/api/v1/extras",
        None,
        Some(extras(json!([]), "x", 20.0, changed)),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // --- other devices' days for the dashboard -----------------------------------------------
    // The first computer also committed ten days ago: a finished day, so it gets cached.
    let old = Utc::now() - Duration::days(10);
    let old_commit =
        Event::new(old, Source::Git, EventKind::Commit).with_project(Some("hindsight".into()));
    let batch3 = Batch::seal(3, batch2.hash, vec![old_commit]);
    let (st, resp) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some(&api_key),
        Some(upload(&[&batch3])),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");

    let rollups = |key: String| {
        let app = app.clone();
        let end = (Utc::now() + Duration::days(1)).timestamp_millis();
        let start = end - 30 * 86_400_000;
        async move {
            call(
                &app,
                "GET",
                &format!("/api/v1/rollups?start={start}&end={end}&tz=UTC"),
                Some(&key),
                None,
            )
            .await
        }
    };
    let date = |t: chrono::DateTime<Utc>| t.format("%Y-%m-%d").to_string();
    let (st, r) = rollups(second_key.to_string()).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let days = r["days"].as_array().unwrap();
    let find = |d: &str| days.iter().find(|x| x["date"] == d).cloned();
    let recent = find(&date(t0)).expect("the first computer's session");
    assert_eq!(recent["prompts"], 1);
    assert!(recent["markers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["text"] == "fixing the sync loop"));
    assert_eq!(recent["projects"][0]["project"], "hindsight");
    assert_eq!(find(&date(old)).expect("the old commit")["commits"], 1);
    // A computer never gets its own days back: it rolls those up itself.
    let (_, mine) = rollups(api_key.clone()).await;
    assert!(mine["days"]
        .as_array()
        .unwrap()
        .iter()
        .all(|d| d["prompts"] == 0 && d["commits"] == 0));
    // The finished day is cached and served from the cache from then on.
    sqlx::query(
        "UPDATE device_day_rollups SET body = jsonb_set(body, '{commits}', '7')
         WHERE day = $1::date",
    )
    .bind(date(old))
    .execute(&db.pool)
    .await
    .unwrap();
    let (_, again) = rollups(second_key.to_string()).await;
    let cached = again["days"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["date"] == date(old).as_str())
        .cloned()
        .unwrap();
    assert_eq!(cached["commits"], 7);
    let (st, _) = call(
        &app,
        "GET",
        "/api/v1/rollups?start=0&end=1&tz=UTC",
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Logging in again on the first computer registers a new device, which uploads the same
    // history again. Every event still counts once.
    let relogin_key = "hsd_relogin_device_key";
    sqlx::query("INSERT INTO devices (user_id, name, api_key_hash) VALUES ($1, 'laptop', $2)")
        .bind(user_id)
        .bind(blake3::hash(relogin_key.as_bytes()).as_bytes().to_vec())
        .execute(&db.pool)
        .await
        .unwrap();
    let (st, resp) = call(
        &app,
        "POST",
        "/api/v1/batches",
        Some(relogin_key),
        Some(upload(&[&batch1, &batch2, &batch3])),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    let (_, r) = rollups(second_key.to_string()).await;
    let days = r["days"].as_array().unwrap();
    let find = |d: &str| days.iter().find(|x| x["date"] == d).cloned().unwrap();
    assert_eq!(
        find(&date(t0))["prompts"],
        1,
        "the copy isn't counted again"
    );
    assert_eq!(
        find(&date(old))["commits"],
        1,
        "old uploads drop the cached days (the 7 above)"
    );
    for key in [api_key.as_str(), relogin_key] {
        let (_, r) = rollups(key.to_string()).await;
        assert!(
            r["days"]
                .as_array()
                .unwrap()
                .iter()
                .all(|d| d["prompts"] == 0 && d["commits"] == 0),
            "a device never gets back copies of what it has itself: {r}"
        );
    }
    let (_, list) = call(
        &app,
        "GET",
        &format!("/api/v1/checkins?start={start}"),
        Some(&api_key),
        None,
    )
    .await;
    assert_eq!(list["checkins"].as_array().unwrap().len(), 1);
    let (_, recap) = call(
        &app,
        "GET",
        &format!("/api/v1/recap?start={start}&date=today"),
        Some(&api_key),
        None,
    )
    .await;
    assert_eq!(recap["checkins"], 1, "{recap}");
    assert_eq!(recap["human_seconds"], 30);

    // --- stats --------------------------------------------------------------------------------
    // Private profile: indistinguishable from a missing user.
    let (st, _) = call(&app, "GET", "/api/v1/users/orpheus/stats", None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(&app, "GET", "/api/v1/users/nobody/stats", None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    sqlx::query("UPDATE users SET public_profile = true WHERE id = $1")
        .bind(user_id)
        .execute(&db.pool)
        .await
        .unwrap();
    let (st, stats) = call(&app, "GET", "/api/v1/users/Orpheus/stats", None, None).await;
    assert_eq!(st, StatusCode::OK, "{stats}");
    assert!(
        !stats.to_string().contains("fixing the sync loop"),
        "Byte answers never appear in public stats"
    );
    let d = &stats["data"];
    assert_eq!(d["username"], "orpheus");
    assert_eq!(d["human_seconds"], 30.0);
    assert_eq!(d["ai_assisted_seconds"], 35.0);
    assert_eq!(d["unattended_seconds"], 10.0);
    assert_eq!(d["total_seconds"], 65.0, "Effort: Hands-on + Watching");
    assert_eq!(d["checkin_count"], 1);
    assert_eq!(d["status"], "ok");
    let names: Vec<&str> = d["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["hindsight"]);

    // Held by the review panel: gone for everyone else, public or not; back once let go.
    sqlx::query("UPDATE users SET held_at = now() WHERE id = $1")
        .bind(user_id)
        .execute(&db.pool)
        .await
        .unwrap();
    let (st, _) = call(&app, "GET", "/api/v1/users/orpheus/stats", None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "a held account looks missing");
    sqlx::query("UPDATE users SET held_at = NULL WHERE id = $1")
        .bind(user_id)
        .execute(&db.pool)
        .await
        .unwrap();
    let (st, _) = call(&app, "GET", "/api/v1/users/orpheus/stats", None, None).await;
    assert_eq!(st, StatusCode::OK);

    // The legacy client-reported table is no longer written.
    let (legacy,): (i64,) = sqlx::query_as("SELECT count(*) FROM minute_buckets")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(legacy, 0);

    // --- sign out: the device ends its own key -----------------------------------------
    let (st, _) = call(&app, "POST", "/api/v1/device/revoke", Some(&api_key), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = call(&app, "GET", "/api/v1/batches/head", Some(&api_key), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "a signed-out key is refused");
    let (st, _) = call(&app, "POST", "/api/v1/device/revoke", Some(&api_key), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // Its history stays: the public stats still count it.
    let (st, stats) = call(&app, "GET", "/api/v1/users/orpheus/stats", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stats["data"]["human_seconds"], 30.0);

    db.drop().await;
}

/// A prompt typed on a laptop for an agent on a desktop: the desktop saw no typing, and the
/// laptop says how long there was.
#[tokio::test]
async fn a_prompt_from_another_computer_is_worth_the_typing_there() {
    let Some((db, app, _)) = fresh().await else {
        return;
    };
    let user_id = user(&db.pool, "ident!remote", "remote").await;
    let (desktop, laptop) = ("hsd_remote_desktop_key", "hsd_remote_laptop_key");
    device_key(&db.pool, user_id, desktop).await;
    device_key(&db.pool, user_id, laptop).await;

    let t0 = chrono::DateTime::from_timestamp(minute_ago(40), 0).unwrap();
    let at = |secs: i64, source: Source, kind: EventKind| {
        Event::new(t0 + Duration::seconds(secs), source, kind).with_project(Some("game".into()))
    };
    // The agent works for 15 minutes. You prompt it at 0 and 600, with 3,000 characters each.
    let prompt = |secs: i64| {
        let mut e = at(secs, Source::ClaudeCode, EventKind::PromptSubmitted);
        e.meta.text_len = Some(3_000);
        e.meta.input_secs = Some(0);
        e
    };
    let mut there = vec![
        prompt(0),
        at(0, Source::ClaudeCode, EventKind::AgentRunStarted),
    ];
    there.extend(
        (60..900)
            .step_by(60)
            .map(|s| at(s, Source::ClaudeCode, EventKind::ToolUsed)),
    );
    there.push(prompt(600));
    there.push(at(900, Source::ClaudeCode, EventKind::AgentRunFinished));
    there.sort_by_key(|e| e.ts);
    // At the laptop you scroll along, and type for the last 45 seconds before the second one.
    let here: Vec<Event> = (0..60)
        .map(|i| {
            let secs = i * 15 - 2;
            let mut e = at(secs, Source::Daemon, EventKind::UserActive);
            e.meta.input_secs = Some(if (555..600).contains(&secs) { 15 } else { 0 });
            // Some of it dictated.
            e.meta.dictated_secs = (secs == 583).then_some(9);
            e
        })
        .collect();
    for (key, events) in [(desktop, there), (laptop, here)] {
        let batch = Batch::seal(1, GENESIS, events);
        let body = json!({"schema_version": 1, "batches": [WireBatch::from(&batch)]});
        let (st, resp) = call(&app, "POST", "/api/v1/batches", Some(key), Some(body)).await;
        assert_eq!(st, StatusCode::OK, "{resp}");
    }
    let hands_on: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(hands_on_s), 0)::bigint FROM credited_minutes
         WHERE minute >= $1 AND minute < $2",
    )
    .bind(t0 + Duration::seconds(240))
    .bind(t0 + Duration::seconds(600))
    .fetch_one(&db.pool)
    .await
    .unwrap();
    // By its length it would have been 300.
    assert_eq!(hands_on, 45);
    let aside: i64 = sqlx::query_scalar("SELECT count(*) FROM set_aside_events")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(aside, 0);

    db.drop().await;
}

/// A test of your own app is credited as Testing, counts as effort everywhere, and only when
/// the daemon saw it.
#[tokio::test]
async fn testing_time_is_credited_next_to_the_rest() {
    let Some((db, app, _)) = fresh().await else {
        return;
    };
    let user_id = user(&db.pool, "ident!tester", "tester").await;
    sqlx::query("UPDATE users SET public_profile = true WHERE id = $1")
        .bind(user_id)
        .execute(&db.pool)
        .await
        .unwrap();
    let key = "hsd_tester_device_key";
    device_key(&db.pool, user_id, key).await;

    let t0 = chrono::DateTime::from_timestamp(minute_ago(30), 0).unwrap();
    let at = |secs: i64, source: Source, kind: EventKind| {
        Event::new(t0 + Duration::seconds(secs), source, kind).with_project(Some("game".into()))
    };
    let test = |secs: i64, source: Source, input: Option<u32>| {
        let kind = match input {
            None => EventKind::TestStarted,
            Some(_) => EventKind::TestInput,
        };
        let mut e = at(secs, source, kind);
        e.meta.test_kind = Some(hindsight_core::TestKind::App);
        e.meta.input_secs = input;
        e
    };
    let mut edit = at(0, Source::ClaudeCode, EventKind::ToolUsed);
    edit.meta.tool_name = Some("Edit".into());
    edit.meta.lines_added = Some(40);
    let mut prompt = at(200, Source::ClaudeCode, EventKind::PromptSubmitted);
    prompt.meta.text_len = Some(200);
    let first = vec![
        edit,
        test(100, Source::Daemon, None),
        test(115, Source::Daemon, Some(12)),
        // A made-up one, from something other than presence.
        test(130, Source::Editor, Some(15)),
        test(145, Source::Daemon, Some(20)),
    ];
    let batch1 = Batch::seal(1, GENESIS, first);
    let batch2 = Batch::seal(
        2,
        batch1.hash,
        vec![at(200, Source::Daemon, EventKind::UserActive), prompt],
    );
    let testing = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT COALESCE(SUM(testing_s), 0)::bigint FROM credited_minutes",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap()
    };
    for (batch, expected) in [(&batch1, 0), (&batch2, 45)] {
        let body = json!({"schema_version": 1, "batches": [WireBatch::from(batch)]});
        let (st, resp) = call(&app, "POST", "/api/v1/batches", Some(key), Some(body)).await;
        assert_eq!(st, StatusCode::OK, "{resp}");
        // Not until you're back at the work.
        assert_eq!(testing().await, expected);
    }
    let reasons: Vec<String> = sqlx::query_scalar("SELECT reason FROM set_aside_events")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(reasons, ["test_source"]);

    let start = (t0 - Duration::hours(1)).timestamp_millis();
    let (_, recap) = call(
        &app,
        "GET",
        &format!("/api/v1/recap?start={start}"),
        Some(key),
        None,
    )
    .await;
    assert_eq!(recap["testing_seconds"], 45);
    assert_eq!(recap["projects"][0]["testing_seconds"], 45);
    let end = Utc::now().timestamp_millis();
    let (_, history) = call(
        &app,
        "GET",
        &format!("/api/v1/history?start={start}&end={end}&tz=UTC"),
        Some(key),
        None,
    )
    .await;
    assert_eq!(history["days"][0]["projects"][0]["testing_seconds"], 45);
    let (_, stats) = call(&app, "GET", "/api/v1/users/tester/stats", None, None).await;
    let d = &stats["data"];
    assert_eq!(d["testing_seconds"], 45.0);
    let sum = ["human_seconds", "ai_assisted_seconds", "testing_seconds"]
        .iter()
        .map(|k| d[k].as_f64().unwrap())
        .sum::<f64>();
    assert_eq!(d["total_seconds"].as_f64().unwrap(), sum);
    db.drop().await;
}

#[tokio::test]
async fn forged_events_are_accepted_but_never_credited() {
    let Ok(base_url) = std::env::var("DATABASE_URL") else {
        eprintln!("DATABASE_URL not set; skipping Postgres integration test");
        return;
    };
    let db = TestDb::create(&base_url).await;
    hindsight_server::prepare_database(&db.pool)
        .await
        .expect("migrations");
    let cfg = Config::for_tests(db.url.clone());
    let attention = cfg.attention();
    let state = AppState::new(db.pool.clone(), cfg).unwrap();
    let app = hindsight_server::router(state);

    let (user_id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO users (hca_id, username) VALUES ('ident!forger', 'forger') RETURNING id",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let key = "hsd_forger_device_key";
    sqlx::query("INSERT INTO devices (user_id, name, api_key_hash) VALUES ($1, 'pc', $2)")
        .bind(user_id)
        .bind(blake3::hash(key.as_bytes()).as_bytes().to_vec())
        .execute(&db.pool)
        .await
        .unwrap();
    let upload = |seq: u64, prev, events: Vec<Event>| {
        let batch = Batch::seal(seq, prev, events);
        let body = json!({"schema_version": 1, "batches": [WireBatch::from(&batch)]});
        (batch.hash, body)
    };
    // Five minutes of editing starting at `from`, an event every 20 seconds: an edit, then
    // presence seeing the typing, and so on. Without input near them edits don't count.
    let editing = |from: chrono::DateTime<Utc>| -> Vec<Event> {
        (0..16)
            .map(|i| {
                let (source, kind) = if i % 2 == 0 {
                    (Source::Editor, EventKind::EditorActivity)
                } else {
                    (Source::Daemon, EventKind::UserActive)
                };
                Event::new(from + Duration::seconds(20 * i), source, kind)
                    .with_project(Some("farm".into()))
            })
            .collect()
    };
    let credited = |from: chrono::DateTime<Utc>, to: chrono::DateTime<Utc>| {
        let pool = db.pool.clone();
        async move {
            let (s,): (i64,) = sqlx::query_as(
                "SELECT COALESCE(SUM(hands_on_s + watching_s + testing_s), 0)::bigint FROM credited_minutes
                 WHERE minute >= $1 AND minute < $2",
            )
            .bind(from)
            .bind(to)
            .fetch_one(&pool)
            .await
            .unwrap();
            s
        }
    };

    let count = |table: &'static str| {
        let pool = db.pool.clone();
        async move {
            let (n,): (i64,) = sqlx::query_as(&format!("SELECT count(*) FROM {table}"))
                .fetch_one(&pool)
                .await
                .unwrap();
            n
        }
    };

    // --- events no client sends: accepted like any other, set aside, never counted -------
    let mut forged = Event::new(Utc::now(), Source::ClaudeCode, EventKind::ToolUsed);
    forged.meta.output_tokens = Some(u64::MAX);
    let ancient = Event::new(
        chrono::DateTime::from_timestamp(0, 0).unwrap(),
        Source::Editor,
        EventKind::EditorActivity,
    );
    let (h0, body) = upload(1, GENESIS, vec![forged, ancient]);
    let (st, resp) = call(&app, "POST", "/api/v1/batches", Some(key), Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["accepted_events"], 2);
    // Nothing that counts, so no receipt.
    assert!(resp.get("receipt").is_none(), "{resp}");
    assert_eq!(resp["head"]["seq"], 1);
    assert_eq!(
        (count("events").await, count("set_aside_events").await),
        (0, 2)
    );
    let reasons: Vec<(String,)> =
        sqlx::query_as("SELECT reason FROM set_aside_events ORDER BY idx")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        reasons,
        [("numbers".to_string(),), ("before_hindsight".to_string(),)]
    );

    // --- real editing an hour ago is credited --------------------------------------------
    let hour_ago = chrono::DateTime::from_timestamp(minute_ago(60), 0).unwrap();
    let honest = editing(hour_ago);
    let (h1, body) = upload(2, h0, honest.clone());
    let (st, resp) = call(&app, "POST", "/api/v1/batches", Some(key), Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    let receipt = resp["receipt"].as_str().expect("a receipt").to_string();
    assert_eq!(
        credited(hour_ago, hour_ago + Duration::minutes(10)).await,
        300
    );

    // --- the same events sent again: accepted, set aside, the first copy stands ----------
    let (h2, body) = upload(3, h1, honest[..4].to_vec());
    let (st, resp) = call(&app, "POST", "/api/v1/batches", Some(key), Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["accepted_events"], 4);
    assert_eq!(
        (count("events").await, count("set_aside_events").await),
        (16, 6)
    );
    assert_eq!(
        credited(hour_ago, hour_ago + Duration::minutes(10)).await,
        300
    );

    // --- the same editing dated three hours ahead: stored, never credited ----------------
    let ahead = hour_ago + Duration::hours(4);
    let (h3, body) = upload(4, h2, editing(ahead));
    let (st, resp) = call(&app, "POST", "/api/v1/batches", Some(key), Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["accepted_events"], 16);
    assert_eq!(credited(ahead, ahead + Duration::minutes(10)).await, 0);
    // Even once that time has come (recomputed as if it were then), it earns nothing.
    let later = ahead + Duration::minutes(30);
    hindsight_server::credit::recompute(
        &db.pool,
        user_id,
        &[(ahead - Duration::minutes(1), later)],
        &attention,
        later,
    )
    .await
    .unwrap();
    assert_eq!(credited(ahead, ahead + Duration::minutes(10)).await, 0);
    // The honest hour is untouched.
    assert_eq!(
        credited(hour_ago, hour_ago + Duration::minutes(10)).await,
        300
    );

    // --- receipts ------------------------------------------------------------------------
    let missed = || {
        let pool = db.pool.clone();
        async move {
            let (n,): (i32,) = sqlx::query_as("SELECT receipts_missed FROM devices")
                .fetch_one(&pool)
                .await
                .unwrap();
            n
        }
    };
    // Upload 4 carried events made after upload 2's receipt, but not the receipt.
    assert_eq!(missed().await, 1);

    // The receipt comes back sealed into the chain, then last week's work, made up now.
    let mut sealed = Event::new(Utc::now(), Source::Daemon, EventKind::Receipt);
    sealed.meta.receipt = Some(receipt);
    let week_ago = chrono::DateTime::from_timestamp(minute_ago(7 * 24 * 60), 0).unwrap();
    let mut events = vec![sealed];
    events.extend(editing(week_ago));
    let (_, body) = upload(5, h3, events);
    let (st, resp) = call(&app, "POST", "/api/v1/batches", Some(key), Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["accepted_events"], 17);
    assert_eq!(missed().await, 0);
    let (backdated,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM set_aside_events WHERE reason = 'before_receipt'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(backdated, 16);
    assert_eq!(
        credited(week_ago, week_ago + Duration::minutes(10)).await,
        0
    );

    db.drop().await;
}

/// Send raw bytes; returns the status and the body.
async fn raw(
    app: &Router,
    method: &str,
    uri: &str,
    bearer: &str,
    body: Vec<u8>,
) -> (StatusCode, Vec<u8>) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header(header::CONTENT_TYPE, "image/jpeg")
        .body(Body::from(body))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    (
        status,
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
}

#[tokio::test]
async fn snapshot_pictures_go_up_come_back_and_leave() {
    let Ok(base_url) = std::env::var("DATABASE_URL") else {
        eprintln!("DATABASE_URL not set; skipping Postgres integration test");
        return;
    };
    let db = TestDb::create(&base_url).await;
    hindsight_server::prepare_database(&db.pool)
        .await
        .expect("migrations");
    let state = AppState::new(db.pool.clone(), Config::for_tests(db.url.clone())).unwrap();
    let app = hindsight_server::router(state);

    let (user_id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO users (hca_id, username, slack_id, verification_status)
         VALUES ('ident!pic', 'picturer', 'U789', 'verified') RETURNING id",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let (mac, laptop) = ("hsd_picture_mac", "hsd_picture_laptop");
    for (name, key) in [("mac", mac), ("laptop", laptop)] {
        sqlx::query("INSERT INTO devices (user_id, name, api_key_hash) VALUES ($1, $2, $3)")
            .bind(user_id)
            .bind(name)
            .bind(blake3::hash(key.as_bytes()).as_bytes().to_vec())
            .execute(&db.pool)
            .await
            .unwrap();
    }

    let ts = Utc::now().timestamp_millis() - 60_000;
    let thumb = vec![0xFF, 0xD8, 0xFF, 0xE0, 1];
    let full = vec![0xFF, 0xD8, 0xFF, 0xE0, 2, 2, 2];
    let base = format!("/api/v1/snapshots/{ts}");

    // Nothing but a JPEG under one of the two names.
    let (st, _) = raw(
        &app,
        "PUT",
        &format!("{base}/thumb.jpg"),
        mac,
        b"\x89PNG".to_vec(),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = raw(
        &app,
        "PUT",
        &format!("{base}/other.jpg"),
        mac,
        thumb.clone(),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // The thumbnail first: the full picture falls back to it until it arrives.
    let (st, _) = raw(
        &app,
        "PUT",
        &format!("{base}/thumb.jpg"),
        mac,
        thumb.clone(),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, got) = raw(&app, "GET", &format!("{base}/full.jpg"), mac, vec![]).await;
    assert_eq!((st, got), (StatusCode::OK, thumb.clone()));
    let (st, _) = raw(&app, "PUT", &format!("{base}/full.jpg"), mac, full.clone()).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, got) = raw(&app, "GET", &format!("{base}/full.jpg"), laptop, vec![]).await;
    assert_eq!((st, got), (StatusCode::OK, full));
    let (st, got) = raw(&app, "GET", &format!("{base}/thumb.jpg"), mac, vec![]).await;
    assert_eq!((st, got), (StatusCode::OK, thumb));

    let (st, list) = call(&app, "GET", "/api/v1/snapshots", Some(mac), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["pictures"], json!([ts]));
    let (st, _) = call(&app, "GET", "/api/v1/snapshots", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Any of your computers removes it: the one that uploaded it may since have signed in again,
    // which makes it another device.
    let (st, _) = call(&app, "DELETE", &base, Some(laptop), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, list) = call(&app, "GET", "/api/v1/snapshots", Some(mac), None).await;
    assert_eq!(list["pictures"], json!([]));
    let (st, _) = raw(&app, "GET", &format!("{base}/thumb.jpg"), mac, vec![]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    db.drop().await;
}

#[tokio::test]
async fn a_revealed_picture_verifies_and_a_changed_one_or_a_strangers_is_refused() {
    use base64::Engine;
    use hindsight_core::evidence;

    let Ok(base_url) = std::env::var("DATABASE_URL") else {
        eprintln!("DATABASE_URL not set; skipping Postgres integration test");
        return;
    };
    let db = TestDb::create(&base_url).await;
    hindsight_server::prepare_database(&db.pool)
        .await
        .expect("migrations");
    let state = AppState::new(db.pool.clone(), Config::for_tests(db.url.clone())).unwrap();
    let app = hindsight_server::router(state);

    let mut users = Vec::new();
    for (hca, name) in [("ident!ev", "prover"), ("ident!other", "stranger")] {
        let (id,): (Uuid,) = sqlx::query_as(
            "INSERT INTO users (hca_id, username, verification_status)
             VALUES ($1, $2, 'verified') RETURNING id",
        )
        .bind(hca)
        .bind(name)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        users.push(id);
    }
    let (mac, laptop, stranger) = ("hsd_evidence_mac", "hsd_evidence_laptop", "hsd_stranger");
    for (user, name, key) in [
        (users[0], "mac", mac),
        (users[0], "laptop", laptop),
        (users[1], "pc", stranger),
    ] {
        sqlx::query("INSERT INTO devices (user_id, name, api_key_hash) VALUES ($1, $2, $3)")
            .bind(user)
            .bind(name)
            .bind(blake3::hash(key.as_bytes()).as_bytes().to_vec())
            .execute(&db.pool)
            .await
            .unwrap();
    }

    // The mac takes a snapshot: its event carries the commitment, the picture stays home.
    let salt = [42u8; evidence::SALT_BYTES];
    let picture = vec![0xFF, 0xD8, 0xFF, 0xE0, 7, 7, 7, 7];
    let t = chrono::DateTime::from_timestamp(minute_ago(5), 0).unwrap();
    let mut snap = Event::new(t, Source::Desktop, EventKind::CheckinAnswered);
    snap.meta.checkin_kind = Some(CheckinKind::Snapshot);
    snap.meta.evidence_hash = Some(evidence::commit(&salt, &picture));
    let ts = snap.ts.timestamp_millis();
    let batch = Batch::seal(1, GENESIS, vec![snap.clone()]);
    let body = json!({"schema_version": 1, "batches": [WireBatch::from(&batch)]});
    let (st, resp) = call(&app, "POST", "/api/v1/batches", Some(mac), Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(
        resp["accepted_events"], 1,
        "the server takes the commitment"
    );

    let reveal = |key: &'static str, event_id: Uuid, salt: &[u8], image: &[u8]| {
        let app = app.clone();
        let body = json!({
            "event_id": event_id,
            "salt": hex::encode(salt),
            "image": base64::engine::general_purpose::STANDARD.encode(image),
        });
        async move {
            call(
                &app,
                "POST",
                "/api/v1/evidence/reveal",
                Some(key),
                Some(body),
            )
            .await
        }
    };
    let listed = |key: &'static str| {
        let app = app.clone();
        async move {
            call(&app, "GET", "/api/v1/snapshots", Some(key), None)
                .await
                .1
        }
    };

    // Someone else's device, even with the right picture and salt, finds nothing.
    let (st, _) = reveal(stranger, snap.id, &salt, &picture).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = reveal(mac, Uuid::now_v7(), &salt, &picture).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // A changed picture, or the right one under another salt, is refused and keeps nothing.
    let mut edited = picture.clone();
    edited[5] = 8;
    let (st, body) = reveal(mac, snap.id, &salt, &edited).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (st, _) = reveal(mac, snap.id, &[1; evidence::SALT_BYTES], &picture).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM snapshot_pictures")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(n, 0);

    // The real one verifies, from any of the owner's devices.
    let thumb = vec![0xFF, 0xD8, 0xFF, 0xE0, 1];
    let base = format!("/api/v1/snapshots/{ts}");
    let (st, _) = raw(&app, "PUT", &format!("{base}/thumb.jpg"), mac, thumb).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, body) = reveal(laptop, snap.id, &salt, &picture).await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    let list = listed(mac).await;
    assert_eq!(list["pictures"], json!([ts]));
    assert_eq!(list["verified"], json!([ts]));
    let (st, got) = raw(&app, "GET", &format!("{base}/full.jpg"), mac, vec![]).await;
    assert_eq!((st, got), (StatusCode::OK, picture.clone()));
    assert_eq!(listed(stranger).await["pictures"], json!([]));

    // A full picture put any other way is no longer the verified one.
    let other = vec![0xFF, 0xD8, 0xFF, 0xE0, 9];
    let (st, _) = raw(&app, "PUT", &format!("{base}/full.jpg"), mac, other).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(listed(mac).await["verified"], json!([]));
    let (st, _) = reveal(mac, snap.id, &salt, &picture).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(listed(mac).await["verified"], json!([ts]));

    // The upload setting is kept per user, like the dashboard's other settings.
    let settings = |upload: bool| {
        json!({
            "kept": [],
            "summaries": [],
            "settings": {
                "plan_monthly_usd": null,
                "summaries": true,
                "upload_pictures": upload,
                "changed_at": Utc::now().timestamp_millis(),
            },
        })
    };
    let (st, body) = call(
        &app,
        "PUT",
        "/api/v1/extras",
        Some(mac),
        Some(settings(false)),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    let (uploads,): (bool,) =
        sqlx::query_as("SELECT upload_pictures FROM user_settings WHERE user_id = $1")
            .bind(users[0])
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(!uploads);
    db.drop().await;
}

#[tokio::test]
async fn profile_and_devices_change_from_settings() {
    let Ok(base_url) = std::env::var("DATABASE_URL") else {
        eprintln!("DATABASE_URL not set; skipping Postgres integration test");
        return;
    };
    let db = TestDb::create(&base_url).await;
    hindsight_server::prepare_database(&db.pool)
        .await
        .expect("migrations");
    let state = AppState::new(db.pool.clone(), Config::for_tests(db.url.clone())).unwrap();
    let app = hindsight_server::router(state);

    // No Slack ID, so reading the profile never asks Slack.
    let (user_id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO users (hca_id, username, display_name) VALUES ('ident!me', 'orpheus', 'Orpheus')
         RETURNING id",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO users (hca_id, username) VALUES ('ident!other', 'taken_name')")
        .execute(&db.pool)
        .await
        .unwrap();
    let device = |name: &'static str, key: &'static str| {
        let pool = db.pool.clone();
        async move {
            let (id,): (Uuid,) = sqlx::query_as(
                "INSERT INTO devices (user_id, name, platform, api_key_hash)
                 VALUES ($1, $2, 'windows', $3) RETURNING id",
            )
            .bind(user_id)
            .bind(name)
            .bind(blake3::hash(key.as_bytes()).as_bytes().to_vec())
            .fetch_one(&pool)
            .await
            .unwrap();
            id
        }
    };
    let (desk_key, laptop_key) = ("hsd_desk_key", "hsd_laptop_key");
    let desk = device("desk", desk_key).await;
    let laptop = device("laptop", laptop_key).await;

    let (st, me) = call(&app, "GET", "/api/v1/me", Some(desk_key), None).await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert_eq!(me["username"], "orpheus");
    assert_eq!(me["display_name"], "Orpheus");
    assert_eq!(me["public_profile"], false);
    assert_eq!(me["on_leaderboard"], true);
    assert!(me["username_locked_until"].is_null());

    // Name, country and zone.
    let change = json!({"display_name": "  Orpheus the Dino ", "country": "pl", "timezone": "Europe/Warsaw"});
    let (st, me) = call(&app, "PATCH", "/api/v1/me", Some(desk_key), Some(change)).await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert_eq!(me["display_name"], "Orpheus the Dino");
    assert_eq!(me["country"], "PL");
    assert_eq!(me["timezone"], "Europe/Warsaw");

    for (bad, status) in [
        (json!({"timezone": "Mars/Base"}), StatusCode::BAD_REQUEST),
        (json!({"country": "POL"}), StatusCode::BAD_REQUEST),
        (json!({"username": "Bad Name!"}), StatusCode::BAD_REQUEST),
        (json!({"username": "settings"}), StatusCode::BAD_REQUEST),
        (json!({"username": "taken_name"}), StatusCode::CONFLICT),
    ] {
        let (st, body) = call(
            &app,
            "PATCH",
            "/api/v1/me",
            Some(desk_key),
            Some(bad.clone()),
        )
        .await;
        assert_eq!(st, status, "{bad} -> {body}");
        assert!(body["error"].is_string());
    }
    // A refused change leaves the rest as it was.
    let (_, me) = call(&app, "GET", "/api/v1/me", Some(desk_key), None).await;
    assert_eq!(me["timezone"], "Europe/Warsaw");
    assert_eq!(me["username"], "orpheus");

    // A new username, then none for 30 days.
    let (st, me) = call(
        &app,
        "PATCH",
        "/api/v1/me",
        Some(desk_key),
        Some(json!({"username": "Orpheus_2"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert_eq!(me["username"], "orpheus_2");
    assert!(me["username_locked_until"].is_string());
    let (st, body) = call(
        &app,
        "PATCH",
        "/api/v1/me",
        Some(desk_key),
        Some(json!({"username": "orpheus_3"})),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{body}");
    // Sending the same name again is no change, so it isn't refused.
    let (st, _) = call(
        &app,
        "PATCH",
        "/api/v1/me",
        Some(desk_key),
        Some(json!({"username": "orpheus_2"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Empty clears; public stats turn on.
    let change = json!({"display_name": "", "timezone": "", "public_profile": true});
    let (st, me) = call(&app, "PATCH", "/api/v1/me", Some(desk_key), Some(change)).await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert!(me["display_name"].is_null());
    assert!(me["timezone"].is_null());
    assert_eq!(me["public_profile"], true);

    // Computers: the one asking is marked; another is renamed, then signed out.
    let (st, list) = call(&app, "GET", "/api/v1/devices", Some(desk_key), None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    let list = list.as_array().unwrap().clone();
    assert_eq!(list.len(), 2);
    let this: Vec<_> = list.iter().filter(|d| d["this_device"] == true).collect();
    assert_eq!(this.len(), 1);
    assert_eq!(this[0]["id"], desk.to_string());

    let path = format!("/api/v1/devices/{laptop}");
    let (st, _) = call(
        &app,
        "PATCH",
        &path,
        Some(desk_key),
        Some(json!({"name": " MacBook "})),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = call(
        &app,
        "PATCH",
        &path,
        Some(desk_key),
        Some(json!({"name": "  "})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (name,): (String,) = sqlx::query_as("SELECT name FROM devices WHERE id = $1")
        .bind(laptop)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(name, "MacBook");

    let (st, _) = call(
        &app,
        "DELETE",
        &format!("/api/v1/devices/{desk}"),
        Some(desk_key),
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "the computer asking signs itself out with Sign out"
    );
    let (st, _) = call(&app, "DELETE", &path, Some(desk_key), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = call(&app, "GET", "/api/v1/me", Some(laptop_key), None).await;
    assert_eq!(
        st,
        StatusCode::UNAUTHORIZED,
        "a signed-out computer's key stops working"
    );
    let (_, list) = call(&app, "GET", "/api/v1/devices", Some(desk_key), None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    // Someone else's computer can't be touched.
    let (other_id,): (Uuid,) = sqlx::query_as("SELECT id FROM users WHERE username = 'taken_name'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let (theirs,): (Uuid,) = sqlx::query_as(
        "INSERT INTO devices (user_id, name, api_key_hash) VALUES ($1, 'theirs', $2) RETURNING id",
    )
    .bind(other_id)
    .bind(blake3::hash(b"hsd_theirs").as_bytes().to_vec())
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let (st, _) = call(
        &app,
        "DELETE",
        &format!("/api/v1/devices/{theirs}"),
        Some(desk_key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    db.drop().await;
}

/// A fresh database and app for one test, or `None` (with a notice) without `DATABASE_URL`.
async fn fresh() -> Option<(TestDb, Router, AppState)> {
    let Ok(base_url) = std::env::var("DATABASE_URL") else {
        eprintln!("DATABASE_URL not set; skipping Postgres integration test");
        return None;
    };
    let db = TestDb::create(&base_url).await;
    hindsight_server::prepare_database(&db.pool)
        .await
        .expect("migrations");
    let state = AppState::new(db.pool.clone(), Config::for_tests(db.url.clone())).unwrap();
    let app = hindsight_server::router(state.clone());
    Some((db, app, state))
}

#[tokio::test]
async fn sign_in_keeps_the_email_and_public_pages_never_show_it() {
    use hindsight_server::auth::{upsert_user, SlackProfile, UserInfo};
    let Some((db, app, _)) = fresh().await else {
        return;
    };
    let info = |sub: &str, nick: &str, email: Option<&str>| UserInfo {
        sub: sub.into(),
        nickname: Some(nick.into()),
        email: email.map(Into::into),
        ..UserInfo::default()
    };
    let email_of = |id: Uuid| {
        let pool = db.pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>("SELECT email FROM users WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    let none = SlackProfile::default();

    // A new account keeps it; the next sign-in updates it; one without an email leaves it.
    let (a, name) = upsert_user(
        &db.pool,
        &info("ident!a", "orpheus", Some("Orpheus@HackClub.com")),
        &none,
    )
    .await
    .unwrap();
    assert_eq!(name, "orpheus");
    assert_eq!(email_of(a).await.as_deref(), Some("Orpheus@HackClub.com"));
    upsert_user(
        &db.pool,
        &info("ident!a", "orpheus", Some("dino@hackclub.com")),
        &none,
    )
    .await
    .unwrap();
    assert_eq!(email_of(a).await.as_deref(), Some("dino@hackclub.com"));
    upsert_user(&db.pool, &info("ident!a", "orpheus", None), &none)
        .await
        .unwrap();
    assert_eq!(email_of(a).await.as_deref(), Some("dino@hackclub.com"));

    // Another account signing in with the same address (any case) takes it.
    let (b, _) = upsert_user(
        &db.pool,
        &info("ident!b", "heidi", Some("DINO@hackclub.com")),
        &none,
    )
    .await
    .unwrap();
    assert_eq!(email_of(b).await.as_deref(), Some("DINO@hackclub.com"));
    assert_eq!(email_of(a).await, None, "the older account lets it go");

    // Public stats never carry it, even for a public profile.
    sqlx::query("UPDATE users SET public_profile = true")
        .execute(&db.pool)
        .await
        .unwrap();
    let (st, stats) = call(&app, "GET", "/api/v1/users/heidi/stats", None, None).await;
    assert_eq!(st, StatusCode::OK, "{stats}");
    assert!(
        !stats.to_string().to_lowercase().contains("dino@"),
        "{stats}"
    );

    // Its owner sees it in their profile.
    let key = "hsd_heidi_key";
    sqlx::query("INSERT INTO devices (user_id, name, api_key_hash) VALUES ($1, 'pc', $2)")
        .bind(b)
        .bind(blake3::hash(key.as_bytes()).as_bytes().to_vec())
        .execute(&db.pool)
        .await
        .unwrap();
    let (st, me) = call(&app, "GET", "/api/v1/me", Some(key), None).await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert_eq!(me["email"], "DINO@hackclub.com");
    db.drop().await;
}

/// A `Cookie` header that signs the website in as `user_id`, as `/auth/callback` would.
fn session(state: &AppState, user_id: Uuid) -> String {
    use axum::response::IntoResponse;
    use axum_extra::extract::cookie::{Cookie, PrivateCookieJar};
    let jar = PrivateCookieJar::new(state.key.clone())
        .add(Cookie::build(("hs_session", user_id.to_string())).path("/"));
    let res = jar.into_response();
    let set = res
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap();
    set.split(';').next().unwrap().to_string()
}

/// [`call`] signed in on the website by `cookie`.
async fn call_web(
    app: &Router,
    method: &str,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie);
    let req = match body {
        Some(v) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn user(pool: &PgPool, hca: &str, name: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO users (hca_id, username) VALUES ($1, $2) RETURNING id")
        .bind(hca)
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn device_key(pool: &PgPool, user_id: Uuid, key: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO devices (user_id, name, api_key_hash) VALUES ($1, 'pc', $2) RETURNING id",
    )
    .bind(user_id)
    .bind(blake3::hash(key.as_bytes()).as_bytes().to_vec())
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn api_keys_are_made_listed_and_revoked_on_the_website_only() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let me = user(&db.pool, "ident!keys", "orpheus").await;
    let web = session(&state, me);
    device_key(&db.pool, me, "hsd_keys_pc").await;

    let (st, made) = call_web(
        &app,
        "POST",
        "/api/v1/api-keys",
        &web,
        Some(json!({"name": "stats script", "expires_in_days": 30})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{made}");
    let token = made["token"].as_str().unwrap().to_string();
    assert!(token.starts_with("hsk_") && token.len() == 68, "{token}");
    assert_eq!(made["key"]["scopes"], json!(["self:read"]));
    assert!(!made["key"]["expires_at"].is_null());
    let id = made["key"]["id"].as_str().unwrap().to_string();

    // Only a blake3 hash is kept.
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM api_keys")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(stored, blake3::hash(token.as_bytes()).as_bytes().to_vec());

    for (body, status) in [
        (json!({"name": "stats script"}), StatusCode::CONFLICT),
        (json!({"name": "  "}), StatusCode::BAD_REQUEST),
        (
            json!({"name": "x", "scopes": ["review:time"]}),
            StatusCode::FORBIDDEN,
        ),
        (
            json!({"name": "y", "expires_in_days": 0}),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, said) = call_web(&app, "POST", "/api/v1/api-keys", &web, Some(body.clone())).await;
        assert_eq!(st, status, "{body} -> {said}");
    }
    // The app's device key can't manage keys, and neither can a key.
    let (st, _) = call(&app, "GET", "/api/v1/api-keys", Some("hsd_keys_pc"), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&app, "GET", "/api/v1/api-keys", Some(&token), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, list) = call_web(&app, "GET", "/api/v1/api-keys", &web, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert!(
        list.to_string().find(&token[8..60]).is_none(),
        "never the key again"
    );

    // Someone else can't revoke it; its owner can, once.
    let other = user(&db.pool, "ident!other", "heidi").await;
    let (st, _) = call_web(
        &app,
        "DELETE",
        &format!("/api/v1/api-keys/{id}"),
        &session(&state, other),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_web(
        &app,
        "DELETE",
        &format!("/api/v1/api-keys/{id}"),
        &web,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = call_web(
        &app,
        "DELETE",
        &format!("/api/v1/api-keys/{id}"),
        &web,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let audit: Vec<(String, String)> =
        sqlx::query_as("SELECT action, actor FROM api_key_audit ORDER BY id")
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        audit,
        [
            ("created".into(), "owner".into()),
            ("revoked".into(), "owner".into())
        ]
    );
    // The name is free again.
    let (st, _) = call_web(
        &app,
        "POST",
        "/api/v1/api-keys",
        &web,
        Some(json!({"name": "stats script"})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    db.drop().await;
}

/// Stores `events` for `device` as one batch, straight into the tables (no chain checks).
async fn store_events(pool: &PgPool, user_id: Uuid, device: Uuid, seq: i64, events: &[Event]) {
    sqlx::query(
        "INSERT INTO chain_batches (device_id, seq, prev_hash, hash, event_count)
         VALUES ($1, $2, $3, $3, $4)",
    )
    .bind(device)
    .bind(seq)
    .bind(vec![seq as u8; 32])
    .bind(events.len() as i32)
    .execute(pool)
    .await
    .unwrap();
    for (i, e) in events.iter().enumerate() {
        sqlx::query(
            "INSERT INTO events (device_id, id, user_id, batch_seq, idx, ts, body)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(device)
        .bind(e.id)
        .bind(user_id)
        .bind(seq)
        .bind(i as i32)
        .bind(e.ts)
        .bind(serde_json::to_value(e).unwrap())
        .execute(pool)
        .await
        .unwrap();
    }
}

/// Credits `user_id` with `(hands_on, watching)` seconds at each of `minutes` in `project`.
async fn credit(
    pool: &PgPool,
    user_id: Uuid,
    project: &str,
    minutes: &[chrono::DateTime<Utc>],
    hands_on: i16,
    watching: i16,
) {
    let pid: Uuid = sqlx::query_scalar(
        "INSERT INTO projects (user_id, name) VALUES ($1, $2)
         ON CONFLICT (user_id, name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
    )
    .bind(user_id)
    .bind(project)
    .fetch_one(pool)
    .await
    .unwrap();
    for m in minutes {
        sqlx::query(
            "INSERT INTO credited_minutes (user_id, project_id, minute, hands_on_s, watching_s)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(user_id)
        .bind(pid)
        .bind(m)
        .bind(hands_on)
        .bind(watching)
        .execute(pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn the_review_api_follows_scopes_and_holds() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let reviewer = user(pool, "ident!rev", "sidekick_bot").await;
    let alice = user(pool, "ident!alice", "alice").await;
    let bob = user(pool, "ident!bob", "bob").await;
    sqlx::query(
        "UPDATE users SET email = 'Alice@Example.com', slack_id = 'U0ALICE0001' WHERE id = $1",
    )
    .bind(alice)
    .execute(pool)
    .await
    .unwrap();

    // Alice worked on "Hindsight" on the 10th: 10:00, 10:01 and 10:03.
    let t = |h: u32, m: u32| {
        chrono::DateTime::parse_from_rfc3339(&format!("2026-11-10T{h:02}:{m:02}:00Z"))
            .unwrap()
            .with_timezone(&Utc)
    };
    credit(
        pool,
        alice,
        "Hindsight",
        &[t(10, 0), t(10, 1), t(10, 3)],
        40,
        20,
    )
    .await;
    credit(pool, alice, "other", &[t(11, 0)], 60, 0).await;
    let pc = device_key(pool, alice, "hsd_alice_pc").await;
    let mut commit =
        Event::new(t(10, 2), Source::Git, EventKind::Commit).with_project(Some("Hindsight".into()));
    commit.meta.commit_hash = Some("abc1234".into());
    commit.meta.git_branch = Some("main".into());
    commit.meta.lines_added = Some(12);
    commit.meta.typed_lines = Some(5);
    let mut note = Event::new(t(10, 4), Source::Desktop, EventKind::CheckinAnswered)
        .with_project(Some("Hindsight".into()));
    note.meta.checkin_kind = Some(CheckinKind::Note);
    note.meta.checkin_text = Some("my private note".into());
    let prompt = |m, len| {
        let mut e = Event::new(t(10, m), Source::ClaudeCode, EventKind::PromptSubmitted)
            .with_project(Some("Hindsight".into()));
        e.meta.text_len = Some(len);
        e
    };
    store_events(
        pool,
        alice,
        pc,
        1,
        &[commit, note, prompt(5, 8), prompt(6, 60), prompt(7, 450)],
    )
    .await;

    // The reviewer's own key starts with self:read and can't reach the Review API.
    let web = session(&state, reviewer);
    let (_, made) = call_web(
        &app,
        "POST",
        "/api/v1/api-keys",
        &web,
        Some(json!({"name": "sidekick"})),
    )
    .await;
    let key = made["token"].as_str().unwrap().to_string();
    let (st, me) = call(&app, "GET", "/api/review/v1/check", Some(&key), None).await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert_eq!(me["scopes"], json!(["self:read"]));
    let (st, err) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/time",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(
        err["error"].as_str().unwrap().contains("review:time"),
        "{err}"
    );

    // The panel promotes it.
    let all = [
        "self:read",
        "users:lookup",
        "review:time",
        "review:timeline",
        "review:flags",
        "review:events",
    ];
    sqlx::query(
        "UPDATE api_keys SET scopes = $1, promoted_at = now(), promoted_by = 'ident!admin',
                promote_reason = 'Sidekick'",
    )
    .bind(&all[..])
    .execute(pool)
    .await
    .unwrap();

    // Lookup by each id, never by URL for an email.
    for body in [
        json!({"email": " alice@EXAMPLE.com "}),
        json!({"hca_id": "ident!alice"}),
        json!({"slack_id": "U0ALICE0001"}),
        json!({"username": "Alice"}),
    ] {
        let (st, found) = call(
            &app,
            "POST",
            "/api/review/v1/users/lookup",
            Some(&key),
            Some(body.clone()),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body} -> {found}");
        assert_eq!(found["id"], json!(alice), "{body}");
        assert_eq!(found["devices"], 1);
        assert!(found.get("email").is_none(), "{found}");
    }
    for (body, status) in [
        (
            json!({"email": "a@b.co", "username": "alice"}),
            StatusCode::BAD_REQUEST,
        ),
        (json!({}), StatusCode::BAD_REQUEST),
        (
            json!({"email": "nobody@example.com"}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (st, _) = call(
            &app,
            "POST",
            "/api/review/v1/users/lookup",
            Some(&key),
            Some(body),
        )
        .await;
        assert_eq!(st, status);
    }
    let (st, _) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice@example.com/time",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Time, by Slack id, with the caller's spelling of each project.
    let (st, time) = call(
        &app,
        "GET",
        "/api/review/v1/users/U0ALICE0001/time?projects=HINDSIGHT,nope&start=2026-11-10&end=2026-11-10",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{time}");
    assert_eq!(time["held"], false);
    let p = &time["projects"];
    assert_eq!(p[0]["name"], "HINDSIGHT");
    assert_eq!(p[0]["found"], true);
    assert_eq!(
        (p[0]["hands_on_s"].as_u64(), p[0]["effort_s"].as_u64()),
        (Some(120), Some(180))
    );
    assert_eq!(p[1]["name"], "nope");
    assert_eq!(p[1]["found"], false);
    assert_eq!(
        time["total"]["effort_s"], 180,
        "only the projects asked for"
    );
    assert_eq!(time["total"]["commits"], 1, "{time}");
    assert!(time["rules_version"].as_str().unwrap().starts_with('v'));
    // The device never sealed a receipt, so the window isn't final.
    assert_eq!(time["final"], false);

    // Cached by ETag.
    let get = |uri: &str, etag: Option<&str>| {
        let mut req = Request::builder()
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {key}"));
        if let Some(e) = etag {
            req = req.header(header::IF_NONE_MATCH, e);
        }
        app.clone().oneshot(req.body(Body::empty()).unwrap())
    };
    let uri = "/api/review/v1/users/alice/time?start=2026-11-10&end=2026-11-10";
    let first = get(uri, None).await.unwrap();
    let etag = first.headers()[header::ETAG].to_str().unwrap().to_string();
    assert_eq!(first.headers()[header::CACHE_CONTROL], "private, no-cache");
    let again = get(uri, Some(&etag)).await.unwrap();
    assert_eq!(again.status(), StatusCode::NOT_MODIFIED);

    // Once the device's receipts are late enough, the window is final.
    sqlx::query("UPDATE devices SET receipt_chained_at = now() WHERE id = $1")
        .bind(pc)
        .execute(pool)
        .await
        .unwrap();
    let (_, time) = call(&app, "GET", uri, Some(&key), None).await;
    assert_eq!(time["final"], true);

    // Spans, days, commits, projects.
    let (st, spans) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/spans?project=hindsight&start=2026-11-10&end=2026-11-10",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{spans}");
    let spans = spans["spans"].as_array().unwrap();
    assert_eq!(spans.len(), 2);
    assert_eq!(spans[0]["duration"], 120);
    assert_eq!(spans[0]["end_time"], "2026-11-10T10:02:00Z");
    let (st, days) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/days?granularity=hour&start=2026-11-10&end=2026-11-10&tz=Europe/Warsaw",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{days}");
    let b = days["buckets"].as_array().unwrap();
    assert_eq!(b.len(), 2);
    assert_eq!(b[0]["date"], "2026-11-10T11:00", "Warsaw is an hour ahead");
    assert_eq!(b[0]["total"]["effort_s"], 180);
    assert!(b[0]["projects"][0].get("prompts").is_none(), "{days}");
    let (st, days) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/days?start=2026-11-10&end=2026-11-10",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{days}");
    let p = &days["buckets"][0]["projects"];
    assert_eq!(
        (&p[0]["name"], &p[0]["prompts"]),
        (
            &json!("Hindsight"),
            &json!({"total": 3, "quick": 1, "normal": 1, "long": 1})
        )
    );
    assert_eq!(
        (&p[1]["name"], &p[1]["prompts"]),
        (
            &json!("other"),
            &json!({"total": 0, "quick": 0, "normal": 0, "long": 0})
        )
    );
    let (_, commits) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/commits?start=2026-11-10&end=2026-11-10",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(commits["commits"][0]["hash"], "abc1234");
    assert_eq!(commits["commits"][0]["lines_typed"], 5);
    let (_, projects) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/projects",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(projects["projects"].as_array().unwrap().len(), 2);
    for bad in [
        "/api/review/v1/users/alice/days?granularity=week",
        "/api/review/v1/users/alice/spans?start=2020-01-01&end=2026-01-01",
        "/api/review/v1/users/alice/spans?start=soon",
        "/api/review/v1/users/alice/timeline",
    ] {
        let (st, _) = call(&app, "GET", bad, Some(&key), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }

    // Flags (no review panel here) and the event timeline, without text.
    let (st, flags) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/flags",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{flags}");
    assert_eq!(flags["open"], json!({}));
    let (st, tl) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/timeline?date=2026-11-10&limit=1",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tl}");
    assert_eq!(tl["events"].as_array().unwrap().len(), 1);
    assert_eq!(tl["has_more"], true);
    let (_, tl) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/timeline?date=2026-11-10",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(tl["events"][1]["checkin_kind"], "note");
    assert!(!tl.to_string().contains("private note"), "{tl}");
    assert!(
        !tl.to_string().contains("\"main\""),
        "no branch names: {tl}"
    );

    // Anyone can be read, and every read is logged.
    let (st, bobs) = call(
        &app,
        "GET",
        "/api/review/v1/users/bob/time",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bobs["user_id"], json!(bob));
    assert_eq!(bobs["total"]["effort_s"], 0);
    let (_, found) = call(
        &app,
        "POST",
        "/api/review/v1/users/lookup",
        Some(&key),
        Some(json!({"username": "bob"})),
    )
    .await;
    assert_eq!(found["id"], json!(bob));
    let logged: i64 =
        sqlx::query_scalar("SELECT count(*) FROM review_access_log WHERE user_id = $1")
            .bind(bob)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(logged, 2);
    let params: Vec<Value> = sqlx::query_scalar("SELECT params FROM review_access_log")
        .fetch_all(pool)
        .await
        .unwrap();
    assert!(params
        .iter()
        .all(|p| !p.to_string().to_lowercase().contains("example.com")));
    assert!(params.iter().any(|p| p["by"] == "email"));

    // A held owner's elevated scopes pause; self:read keeps working.
    sqlx::query("UPDATE users SET held_at = now() WHERE id = $1")
        .bind(reviewer)
        .execute(pool)
        .await
        .unwrap();
    let (st, err) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/projects",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(err["error"].as_str().unwrap().contains("on hold"), "{err}");
    let (_, me) = call(&app, "GET", "/api/review/v1/check", Some(&key), None).await;
    assert_eq!(me["owner_held"], true);
    sqlx::query("UPDATE users SET held_at = NULL WHERE id = $1")
        .bind(reviewer)
        .execute(pool)
        .await
        .unwrap();

    // Held accounts are read like others, marked held.
    sqlx::query("UPDATE users SET held_at = now() WHERE id = $1")
        .bind(alice)
        .execute(pool)
        .await
        .unwrap();
    let (_, held) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/projects",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(held["held"], true);

    // Demoted, then revoked.
    sqlx::query("UPDATE api_keys SET scopes = '{self:read}', promoted_at = NULL")
        .execute(pool)
        .await
        .unwrap();
    let (st, _) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/projects",
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    sqlx::query("UPDATE api_keys SET revoked_at = now()")
        .execute(pool)
        .await
        .unwrap();
    let (st, _) = call(&app, "GET", "/api/review/v1/check", Some(&key), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    db.drop().await;
}

#[tokio::test]
async fn a_busy_key_is_told_when_to_come_back() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let me = user(&db.pool, "ident!busy", "busy").await;
    let (_, made) = call_web(
        &app,
        "POST",
        "/api/v1/api-keys",
        &session(&state, me),
        Some(json!({"name": "busy"})),
    )
    .await;
    let key = made["token"].as_str().unwrap().to_string();
    for _ in 0..hindsight_server::ratelimit::PER_MINUTE {
        let (st, _) = call(&app, "GET", "/api/review/v1/check", Some(&key), None).await;
        assert_eq!(st, StatusCode::OK);
    }
    let req = Request::builder()
        .uri("/api/review/v1/check")
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = res.headers()[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=61).contains(&wait));
    db.drop().await;
}

/// A request as a browser or an app server would send it, returning the status, the
/// `Location` header and the body.
async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    form: Option<&str>,
) -> (StatusCode, Option<String>, String) {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let req = match form {
        Some(f) => req
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(f.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let location = res
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        location,
        String::from_utf8_lossy(&body).into_owned(),
    )
}

/// Borrowed headers from owned ones.
fn hdrs<'a>(b: &'a [(&'a str, String); 3]) -> Vec<(&'a str, &'a str)> {
    b.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

/// Approves an authorization with `form` and returns the code it redirects with.
async fn approved_code(app: &Router, headers: &[(&str, &str)], form: &str) -> String {
    let (_, loc, _) = send(app, "POST", "/oauth/authorize", headers, Some(form)).await;
    query_param(&loc.unwrap(), "code").unwrap()
}

/// The value of `name` in the query of `url`.
fn query_param(url: &str, name: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()?
        .query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}

fn form(pairs: &[(&str, &str)]) -> String {
    let mut s = reqwest::Url::parse("http://x/").unwrap();
    s.query_pairs_mut().extend_pairs(pairs);
    s.query().unwrap_or_default().to_string()
}

#[tokio::test]
async fn oauth_code_flow_with_pkce_refresh_and_revocation() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let dev = user(pool, "ident!dev", "dev").await;
    let me = user(pool, "ident!me", "orpheus").await;
    credit(
        pool,
        me,
        "hindsight",
        &[Utc::now() - Duration::hours(2)],
        60,
        0,
    )
    .await;
    let dev_web = session(&state, dev);
    let my_web = session(&state, me);
    let cb = "https://program.example/cb";

    // The developer registers a confidential app and a public one.
    let (st, made) = call_web(
        &app,
        "POST",
        "/api/v1/oauth/apps",
        &dev_web,
        Some(json!({"name": "Program <site>", "redirect_uris": [cb], "confidential": true})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{made}");
    let client_id = made["app"]["client_id"].as_str().unwrap().to_string();
    let secret = made["client_secret"].as_str().unwrap().to_string();
    assert!(client_id.starts_with("hsc_") && client_id.len() == 36);
    assert!(secret.starts_with("hss_") && secret.len() == 68);
    let (_, public) = call_web(
        &app,
        "POST",
        "/api/v1/oauth/apps",
        &dev_web,
        Some(json!({"name": "Phone", "redirect_uris": ["http://localhost:3000/cb"], "confidential": false})),
    )
    .await;
    let public_id = public["app"]["client_id"].as_str().unwrap().to_string();
    assert!(public["client_secret"].is_null());
    let (st, _) = call_web(
        &app,
        "POST",
        "/api/v1/oauth/apps",
        &dev_web,
        Some(json!({"name": "Bad", "redirect_uris": ["http://evil.example/cb"], "confidential": true})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let authorize = |client: &str, scope: &str, extra: &[(&str, &str)]| {
        let mut pairs = vec![
            ("client_id", client),
            ("redirect_uri", cb),
            ("response_type", "code"),
            ("scope", scope),
            ("state", "xyz"),
        ];
        pairs.extend_from_slice(extra);
        format!("/oauth/authorize?{}", form(&pairs))
    };
    let browser = |cookie: &str| {
        [
            ("cookie", cookie.to_string()),
            ("host", "localhost:8080".to_string()),
            ("origin", "http://localhost:8080".to_string()),
        ]
    };
    let mine = browser(&my_web);

    // Signed out: sign in first, then back here.
    let url = authorize(&client_id, "profile projects:read", &[]);
    let (st, loc, _) = send(&app, "GET", &url, &[], None).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let back = query_param(&format!("http://x{}", loc.unwrap()), "return_to").unwrap();
    assert_eq!(back, url);

    // Signed in: the consent page, escaped, saying the app is unverified.
    let (st, _, html) = send(&app, "GET", &url, &hdrs(&mine), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Program &lt;site&gt;") && !html.contains("Program <site>"));
    assert!(html.contains("Unverified app"));
    assert!(
        html.contains("Your projects") && html.contains("Their names and the total time on each")
    );

    // A redirect it didn't register is refused here, never followed.
    let bad = url.replace("program.example", "evil.example");
    let (st, loc, _) = send(&app, "GET", &bad, &hdrs(&mine), None).await;
    assert_eq!((st, loc), (StatusCode::BAD_REQUEST, None));
    // A scope a user-made app can't have goes back to the app as invalid_scope.
    let (_, loc, _) = send(
        &app,
        "GET",
        &authorize(&client_id, "admin", &[]),
        &hdrs(&mine),
        None,
    )
    .await;
    assert_eq!(
        query_param(&loc.unwrap(), "error").as_deref(),
        Some("invalid_scope")
    );

    // The answer: only from this site's own page.
    let answer = |decision: &str| {
        form(&[
            ("client_id", client_id.as_str()),
            ("redirect_uri", cb),
            ("response_type", "code"),
            ("scope", "profile projects:read"),
            ("state", "xyz"),
            ("decision", decision),
        ])
    };
    let (st, _, _) = send(
        &app,
        "POST",
        "/oauth/authorize",
        &[
            ("cookie", my_web.as_str()),
            ("host", "localhost:8080"),
            ("origin", "https://evil.example"),
        ],
        Some(&answer("approve")),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (_, loc, _) = send(
        &app,
        "POST",
        "/oauth/authorize",
        &hdrs(&mine),
        Some(&answer("deny")),
    )
    .await;
    let loc = loc.unwrap();
    assert_eq!(query_param(&loc, "error").as_deref(), Some("access_denied"));
    assert_eq!(query_param(&loc, "state").as_deref(), Some("xyz"));
    let (st, loc, _) = send(
        &app,
        "POST",
        "/oauth/authorize",
        &hdrs(&mine),
        Some(&answer("approve")),
    )
    .await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let loc = loc.unwrap();
    assert!(loc.starts_with(cb));
    let code = query_param(&loc, "code").unwrap();

    // The app trades it, authenticating with client_secret_basic.
    let basic = format!(
        "Basic {}",
        base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            format!("{client_id}:{secret}")
        )
    );
    let exchange = form(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", cb),
    ]);
    let (st, _, bad) = send(
        &app,
        "POST",
        "/oauth/token",
        &[("authorization", "Basic eDp5")],
        Some(&exchange),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{bad}");
    let (st, _, body) = send(
        &app,
        "POST",
        "/oauth/token",
        &[("authorization", &basic)],
        Some(&exchange),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let tokens: Value = serde_json::from_str(&body).unwrap();
    let access = tokens["access_token"].as_str().unwrap().to_string();
    let refresh = tokens["refresh_token"].as_str().unwrap().to_string();
    assert!(access.starts_with("hso_") && refresh.starts_with("hsr_"));
    assert_eq!(tokens["expires_in"], 3600);
    assert_eq!(tokens["scope"], "profile projects:read");

    let (st, info) = call(&app, "GET", "/oauth/userinfo", Some(&access), None).await;
    assert_eq!(st, StatusCode::OK, "{info}");
    assert_eq!(info["username"], "orpheus");
    assert!(info.get("email").is_none(), "no email scope");
    let (st, projects) = call(&app, "GET", "/api/v1/my/projects", Some(&access), None).await;
    assert_eq!(st, StatusCode::OK, "{projects}");
    assert_eq!(projects["projects"][0]["name"], "hindsight");
    let (st, err) = call(&app, "GET", "/api/v1/my/time", Some(&access), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(err["error"].as_str().unwrap().contains("time:read"));
    let (st, _) = call(
        &app,
        "GET",
        "/api/review/v1/users/orpheus/time",
        Some(&access),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // The code works once; trading it again also revokes what it was traded for.
    let (st, _, body) = send(
        &app,
        "POST",
        "/oauth/token",
        &[("authorization", &basic)],
        Some(&exchange),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(body.contains("invalid_grant"));
    let (st, _) = call(&app, "GET", "/api/v1/my/projects", Some(&access), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Asking again for the same scopes skips the page.
    let (st, loc, _) = send(&app, "GET", &url, &hdrs(&mine), None).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let code = query_param(&loc.unwrap(), "code").unwrap();
    let post = form(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", cb),
        ("client_id", &client_id),
        ("client_secret", &secret),
    ]);
    let (st, _, body) = send(&app, "POST", "/oauth/token", &[], Some(&post)).await;
    assert_eq!(st, StatusCode::OK, "client_secret_post: {body}");
    let tokens: Value = serde_json::from_str(&body).unwrap();
    let (access, refresh) = (
        tokens["access_token"].as_str().unwrap().to_string(),
        tokens["refresh_token"].as_str().unwrap().to_string(),
    );

    // Refreshing rotates both; the old refresh token used again revokes the whole family.
    let renew = |token: &str| form(&[("grant_type", "refresh_token"), ("refresh_token", token)]);
    let (st, _, body) = send(
        &app,
        "POST",
        "/oauth/token",
        &[("authorization", &basic)],
        Some(&renew(&refresh)),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let rotated: Value = serde_json::from_str(&body).unwrap();
    let new_access = rotated["access_token"].as_str().unwrap().to_string();
    assert_ne!(new_access, access);
    let (st, _) = call(&app, "GET", "/api/v1/my/projects", Some(&access), None).await;
    assert_eq!(
        st,
        StatusCode::UNAUTHORIZED,
        "the old access token is retired"
    );
    let (st, _) = call(&app, "GET", "/api/v1/my/projects", Some(&new_access), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, body) = send(
        &app,
        "POST",
        "/oauth/token",
        &[("authorization", &basic)],
        Some(&renew(&refresh)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(body.contains("already used"));
    let (st, _) = call(&app, "GET", "/api/v1/my/projects", Some(&new_access), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "the whole family is revoked");

    // A public app must use PKCE, and the verifier must match.
    let public_url = |extra: &[(&str, &str)]| {
        let mut pairs = vec![
            ("client_id", public_id.as_str()),
            ("redirect_uri", "http://localhost:3000/cb"),
            ("response_type", "code"),
            ("scope", "time:read"),
        ];
        pairs.extend_from_slice(extra);
        format!("/oauth/authorize?{}", form(&pairs))
    };
    let (_, loc, _) = send(&app, "GET", &public_url(&[]), &hdrs(&mine), None).await;
    assert_eq!(
        query_param(&loc.unwrap(), "error").as_deref(),
        Some("invalid_request")
    );
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let challenge = hindsight_server::oauth::s256(verifier);
    let pkce = [
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
    ];
    let (st, _, html) = send(&app, "GET", &public_url(&pkce), &hdrs(&mine), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains(&challenge), "the form carries the challenge");
    let approve = form(&[
        ("client_id", public_id.as_str()),
        ("redirect_uri", "http://localhost:3000/cb"),
        ("response_type", "code"),
        ("scope", "time:read"),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("decision", "approve"),
    ]);
    let trade = |code: &str, v: &str| {
        form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", "http://localhost:3000/cb"),
            ("client_id", public_id.as_str()),
            ("code_verifier", v),
        ])
    };
    let code = approved_code(&app, &hdrs(&mine), &approve).await;
    let wrong = "x".repeat(43);
    let (st, _, _) = send(
        &app,
        "POST",
        "/oauth/token",
        &[],
        Some(&trade(&code, &wrong)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let code = approved_code(&app, &hdrs(&mine), &approve).await;
    let (st, _, body) = send(
        &app,
        "POST",
        "/oauth/token",
        &[],
        Some(&trade(&code, verifier)),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let phone: Value = serde_json::from_str(&body).unwrap();
    let phone_access = phone["access_token"].as_str().unwrap().to_string();
    let (st, time) = call(&app, "GET", "/api/v1/my/time", Some(&phone_access), None).await;
    assert_eq!(st, StatusCode::OK, "{time}");
    assert_eq!(time["total"]["hands_on_s"], 60);

    // RFC 7009 revocation, then Settings lists and disconnects apps.
    let (st, _, _) = send(
        &app,
        "POST",
        "/oauth/revoke",
        &[],
        Some(&form(&[
            ("token", &phone_access),
            ("client_id", &public_id),
        ])),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&app, "GET", "/api/v1/my/time", Some(&phone_access), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (_, grants) = call_web(&app, "GET", "/api/v1/oauth/grants", &my_web, None).await;
    assert_eq!(grants.as_array().unwrap().len(), 2, "{grants}");
    // A code handed out before you disconnected the app is worth nothing after.
    let held = approved_code(&app, &hdrs(&mine), &approve).await;
    for grant in grants.as_array().unwrap() {
        let app_id = grant["app_id"].as_str().unwrap();
        let (st, _) = call_web(
            &app,
            "DELETE",
            &format!("/api/v1/oauth/grants/{app_id}"),
            &my_web,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);
    }
    let (st, _, body) = send(
        &app,
        "POST",
        "/oauth/token",
        &[],
        Some(&trade(&held, verifier)),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("invalid_grant"), "{body}");

    // An API key with self:read reads /my too.
    let (_, made) = call_web(
        &app,
        "POST",
        "/api/v1/api-keys",
        &my_web,
        Some(json!({"name": "script"})),
    )
    .await;
    let (st, _) = call(&app, "GET", "/api/v1/my/days", made["token"].as_str(), None).await;
    assert_eq!(st, StatusCode::OK);

    let (st, meta) = call(
        &app,
        "GET",
        "/.well-known/oauth-authorization-server",
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(meta["code_challenge_methods_supported"], json!(["S256"]));
    db.drop().await;
}

#[tokio::test]
async fn admin_scope_is_only_for_confidential_verified_apps() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let reviewer = user(pool, "ident!rev", "reviewer").await;
    let web = session(&state, reviewer);
    let cb = "https://review.example/cb";
    let mut ids = Vec::new();
    for confidential in [true, false] {
        let (_, made) = call_web(
            &app,
            "POST",
            "/api/v1/oauth/apps",
            &web,
            Some(
                json!({"name": "Review tool", "redirect_uris": [cb], "confidential": confidential}),
            ),
        )
        .await;
        ids.push((
            made["app"]["client_id"].as_str().unwrap().to_string(),
            made["client_secret"].as_str().map(String::from),
        ));
    }
    // The panel allows `admin` on both, with review:time, but verifies only... neither yet.
    sqlx::query(
        "UPDATE oauth_apps SET allowed_scopes = allowed_scopes || '{admin}',
                admin_scopes = '{review:time,users:lookup}'",
    )
    .execute(pool)
    .await
    .unwrap();
    let ask = |client: &str| {
        format!(
            "/oauth/authorize?{}",
            form(&[
                ("client_id", client),
                ("redirect_uri", cb),
                ("response_type", "code"),
                ("scope", "admin"),
                (
                    "code_challenge",
                    &hindsight_server::oauth::s256(&"v".repeat(43))
                ),
                ("code_challenge_method", "S256"),
            ])
        )
    };
    let hdrs = [("cookie", web.as_str()), ("host", "localhost:8080")];
    let (_, loc, _) = send(&app, "GET", &ask(&ids[0].0), &hdrs, None).await;
    assert_eq!(
        query_param(&loc.unwrap(), "error").as_deref(),
        Some("invalid_scope"),
        "unverified"
    );
    sqlx::query("UPDATE oauth_apps SET verified = true")
        .execute(pool)
        .await
        .unwrap();
    let (_, loc, _) = send(&app, "GET", &ask(&ids[1].0), &hdrs, None).await;
    assert_eq!(
        query_param(&loc.unwrap(), "error").as_deref(),
        Some("invalid_scope"),
        "public"
    );
    let (st, _, html) = send(&app, "GET", &ask(&ids[0].0), &hdrs, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Verified") && !html.contains("Unverified app"));

    // Approved, its token carries the review scopes the panel set.
    let approve = form(&[
        ("client_id", ids[0].0.as_str()),
        ("redirect_uri", cb),
        ("response_type", "code"),
        ("scope", "admin"),
        (
            "code_challenge",
            &hindsight_server::oauth::s256(&"v".repeat(43)),
        ),
        ("code_challenge_method", "S256"),
        ("decision", "approve"),
    ]);
    let (_, loc, _) = send(
        &app,
        "POST",
        "/oauth/authorize",
        &[
            ("cookie", web.as_str()),
            ("host", "localhost:8080"),
            ("origin", "http://localhost:8080"),
        ],
        Some(&approve),
    )
    .await;
    let code = query_param(&loc.unwrap(), "code").unwrap();
    let (st, _, body) = send(
        &app,
        "POST",
        "/oauth/token",
        &[],
        Some(&form(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", cb),
            ("client_id", &ids[0].0),
            ("client_secret", ids[0].1.as_deref().unwrap()),
            ("code_verifier", &"v".repeat(43)),
        ])),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let token: Value = serde_json::from_str(&body).unwrap();
    let access = token["access_token"].as_str().unwrap().to_string();
    let (_, check) = call(&app, "GET", "/api/review/v1/check", Some(&access), None).await;
    assert_eq!(check["kind"], "oauth_token");
    assert_eq!(check["scopes"], json!(["review:time", "users:lookup"]));
    let (st, _) = call(
        &app,
        "GET",
        "/api/review/v1/users/reviewer/projects",
        Some(&access),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let logged: Option<Uuid> = sqlx::query_scalar("SELECT oauth_token_id FROM review_access_log")
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(logged.is_some(), "the read is logged against the token");

    // Unverified again: the review scopes go with it.
    sqlx::query("UPDATE oauth_apps SET verified = false")
        .execute(pool)
        .await
        .unwrap();
    let (st, _) = call(
        &app,
        "GET",
        "/api/review/v1/users/reviewer/projects",
        Some(&access),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    db.drop().await;
}

#[tokio::test]
async fn a_claim_is_signed_frozen_and_checked_again() {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let reviewer = user(pool, "ident!rev", "reviewer").await;
    let alice = user(pool, "ident!alice", "alice").await;
    let t = |h: u32, m: u32| {
        chrono::DateTime::parse_from_rfc3339(&format!("2026-11-10T{h:02}:{m:02}:00Z"))
            .unwrap()
            .with_timezone(&Utc)
    };
    credit(
        pool,
        alice,
        "Hindsight",
        &[t(10, 0), t(10, 1), t(10, 2)],
        60,
        0,
    )
    .await;
    let pc = device_key(pool, alice, "hsd_alice").await;
    store_events(pool, alice, pc, 1, &[]).await;

    let (_, made) = call_web(
        &app,
        "POST",
        "/api/v1/api-keys",
        &session(&state, reviewer),
        Some(json!({"name": "Summer of Making"})),
    )
    .await;
    let key = made["token"].as_str().unwrap().to_string();
    let body = json!({
        "user": "alice", "external_ref": "ship-42", "projects": ["hindsight"],
        "start": "2026-11-10", "end": "2026-11-10", "hours_claimed": 0.05
    });
    let (st, _) = call(
        &app,
        "POST",
        "/api/review/v1/claims",
        Some(&key),
        Some(body.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "needs review:claims");
    sqlx::query("UPDATE api_keys SET scopes = '{review:claims}', promoted_at = now()")
        .execute(pool)
        .await
        .unwrap();

    let (st, claim) = call(
        &app,
        "POST",
        "/api/review/v1/claims",
        Some(&key),
        Some(body.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{claim}");
    let payload = claim["payload"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(payload).unwrap(),
        claim["claim"]
    );
    assert_eq!(claim["claim"]["totals"]["total"]["effort_s"], 180);
    assert_eq!(claim["claim"]["projects"], json!(["hindsight"]));
    assert_eq!(claim["claim"]["chain_heads"][pc.to_string()]["seq"], 1);
    assert_eq!(claim["claim"]["created_by"]["name"], "Summer of Making");

    // It verifies with the published key, and a changed payload doesn't.
    let req = Request::builder()
        .uri("/.well-known/hindsight-claims.pub")
        .body(Body::empty())
        .unwrap();
    let pem = app
        .clone()
        .oneshot(req)
        .await
        .unwrap()
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    let pem = String::from_utf8(pem.to_vec()).unwrap();
    let b64: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64).unwrap();
    let public = VerifyingKey::from_bytes(&der[der.len() - 32..].try_into().unwrap()).unwrap();
    let sig = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        claim["signature"].as_str().unwrap(),
    )
    .unwrap();
    let sig = Signature::from_bytes(&sig.try_into().unwrap());
    assert!(public.verify(payload.as_bytes(), &sig).is_ok());
    assert!(public
        .verify(payload.replace("180", "999").as_bytes(), &sig)
        .is_err());

    // One claim per ship.
    let (st, _) = call(
        &app,
        "POST",
        "/api/review/v1/claims",
        Some(&key),
        Some(body),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Read back, it still matches; once more time lands in the window, it doesn't, and the
    // frozen totals stay as they were.
    let id = claim["id"].as_str().unwrap();
    let (st, read) = call(
        &app,
        "GET",
        &format!("/api/review/v1/claims/{id}"),
        Some(&key),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{read}");
    assert_eq!(read["still_matches"], true);
    assert_eq!(read["payload"], claim["payload"]);
    credit(pool, alice, "Hindsight", &[t(12, 0)], 60, 0).await;
    let (_, read) = call(
        &app,
        "GET",
        &format!("/api/review/v1/claims/{id}"),
        Some(&key),
        None,
    )
    .await;
    assert_eq!(read["still_matches"], false);
    assert_eq!(read["claim"]["totals"]["total"]["effort_s"], 180);

    // Alice sees it on the project's page.
    let req = Request::builder()
        .uri("/projects/Hindsight")
        .header(header::COOKIE, session(&state, alice))
        .body(Body::empty())
        .unwrap();
    let html = app
        .clone()
        .oneshot(req)
        .await
        .unwrap()
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    let html = String::from_utf8_lossy(&html);
    assert!(html.contains("Shipped to Summer of Making with"), "{html}");
    db.drop().await;
}

/// A request with raw bytes for a body, and what came back with its content type.
async fn bytes_call(
    app: &Router,
    method: &str,
    uri: &str,
    cookie: &str,
    body: Option<(&str, Vec<u8>)>,
) -> (StatusCode, Option<String>, Vec<u8>) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie);
    let req = match body {
        Some((kind, bytes)) => req
            .header(header::CONTENT_TYPE, kind)
            .body(Body::from(bytes)),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let kind = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, kind, bytes)
}

#[tokio::test]
async fn an_apps_picture_goes_up_shows_on_the_consent_page_and_comes_down() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let dev = user(pool, "ident!dev", "dev").await;
    let other = user(pool, "ident!other", "other").await;
    let web = session(&state, dev);
    let (st, made) = call_web(
        &app,
        "POST",
        "/api/v1/oauth/apps",
        &web,
        Some(json!({"name": "Pics", "redirect_uris": ["https://pics.example/cb"]})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{made}");
    // Settings no longer asks: an app is confidential unless it says otherwise.
    assert_eq!(made["app"]["confidential"], true);
    assert!(made["client_secret"].is_string());
    let id = made["app"]["id"].as_str().unwrap().to_string();
    let client_id = made["app"]["client_id"].as_str().unwrap().to_string();
    let put = format!("/api/v1/oauth/apps/{id}/logo");
    let png = [
        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..],
        &[7u8; 64][..],
    ]
    .concat();

    // Not a picture, too big, or not your app: refused.
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>".to_vec();
    let (st, _, _) = bytes_call(&app, "PUT", &put, &web, Some(("image/svg+xml", svg))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let mut big = png.clone();
    big.resize(300 * 1024, 0);
    let (st, _, _) = bytes_call(&app, "PUT", &put, &web, Some(("image/png", big))).await;
    assert!(st.is_client_error(), "{st}");
    let (st, _, _) = bytes_call(
        &app,
        "PUT",
        &put,
        &session(&state, other),
        Some(("image/png", png.clone())),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Up: a versioned public address, served with its type, and on the consent page.
    let (st, _, body) = bytes_call(&app, "PUT", &put, &web, Some(("image/png", png.clone()))).await;
    assert_eq!(st, StatusCode::OK);
    let said: Value = serde_json::from_slice(&body).unwrap();
    let url = said["logo_url"].as_str().unwrap().to_string();
    assert!(
        url.starts_with(&format!("/oauth/apps/{client_id}/logo?v=")),
        "{url}"
    );
    let (st, kind, bytes) = bytes_call(&app, "GET", &url, "", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(kind.as_deref(), Some("image/png"));
    assert_eq!(bytes, png);
    let (_, apps) = call_web(&app, "GET", "/api/v1/oauth/apps", &web, None).await;
    assert_eq!(apps[0]["logo_url"], json!(url));
    let authorize = format!(
        "/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri=https%3A%2F%2Fpics.example%2Fcb&scope=profile&state=s"
    );
    let me = session(&state, other);
    let (st, _, html) = send(&app, "GET", &authorize, &[("cookie", me.as_str())], None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains(&format!(r#"src="{}""#, url.replace('&', "&amp;"))));

    // Down: the initial again, and the address is gone.
    let (st, _, _) = bytes_call(&app, "DELETE", &put, &web, None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _, _) = bytes_call(&app, "GET", &url, "", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    db.drop().await;
}

#[tokio::test]
async fn an_apps_maker_tests_sign_in_without_it_reaching_the_app_and_edits_it() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let dev = user(pool, "ident!dev", "dev").await;
    let other = user(pool, "ident!other", "other").await;
    let web = session(&state, dev);
    let cb = "http://localhost:3000/cb";
    let (_, made) = call_web(
        &app,
        "POST",
        "/api/v1/oauth/apps",
        &web,
        Some(json!({"name": "Tryout", "redirect_uris": [cb], "confidential": false})),
    )
    .await;
    let id = made["app"]["id"].as_str().unwrap().to_string();
    let client_id = made["app"]["client_id"].as_str().unwrap().to_string();
    let browser = |cookie: String| {
        [
            ("cookie", cookie),
            ("host", "localhost:8080".to_string()),
            ("origin", "http://localhost:8080".to_string()),
        ]
    };
    let mine = browser(web.clone());
    let theirs = browser(session(&state, other));
    let pairs = |decision: Option<&str>| {
        let mut p = vec![
            ("client_id", client_id.as_str()),
            ("redirect_uri", cb),
            ("response_type", "code"),
            ("scope", "profile email time:read"),
            ("test", "1"),
        ];
        if let Some(d) = decision {
            p.push(("decision", d));
        }
        form(&p)
    };

    // The maker sees the consent page exactly as anyone would, even for a public app sending
    // no PKCE; nobody else may test it.
    let url = format!("/oauth/authorize?{}", pairs(None));
    let (st, _, html) = send(&app, "GET", &url, &hdrs(&mine), None).await;
    assert_eq!(st, StatusCode::OK, "{html}");
    assert!(html.contains("Tryout wants to see your Hindsight"));
    assert!(html.contains(r#"name="test" value="1""#) && !html.contains("Test sign-in"));
    let (st, _, html) = send(&app, "GET", &url, &hdrs(&theirs), None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(html.contains("Only the person who made this app"));
    let (st, loc, _) = send(&app, "GET", &url.replace("&test=1", ""), &hdrs(&mine), None).await;
    assert_eq!(
        st,
        StatusCode::SEE_OTHER,
        "without test=1 a public app needs PKCE"
    );
    assert_eq!(
        query_param(&loc.unwrap(), "error").as_deref(),
        Some("invalid_request")
    );

    // Allow: a page saying what the app would get, and no grant or code anywhere.
    let (st, loc, html) = send(
        &app,
        "POST",
        "/oauth/authorize",
        &hdrs(&mine),
        Some(&pairs(Some("approve"))),
    )
    .await;
    assert_eq!((st, loc), (StatusCode::OK, None), "{html}");
    assert!(
        html.contains("Sign-in works") && html.contains("&quot;username&quot;: &quot;dev&quot;")
    );
    assert!(html.contains("/api/v1/my/time"));
    let made_anything: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM oauth_grants) + (SELECT count(*) FROM oauth_codes)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(made_anything, 0);
    let (st, _, html) = send(
        &app,
        "POST",
        "/oauth/authorize",
        &hdrs(&mine),
        Some(&pairs(Some("deny"))),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("access_denied"));
    let (st, _, _) = send(
        &app,
        "POST",
        "/oauth/authorize",
        &hdrs(&theirs),
        Some(&pairs(Some("approve"))),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Editing: the maker's own app only, with the same checks as making one.
    let edit = format!("/api/v1/oauth/apps/{id}");
    let body = json!({"name": "Tryout 2", "homepage_url": "https://try.example", "redirect_uris": [cb, "https://try.example/cb"]});
    let (st, _) = call_web(
        &app,
        "PATCH",
        &edit,
        &session(&state, other),
        Some(body.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, bad) = call_web(
        &app,
        "PATCH",
        &edit,
        &web,
        Some(json!({"name": "x", "redirect_uris": ["http://evil.example/cb"]})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    let (st, changed) = call_web(&app, "PATCH", &edit, &web, Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{changed}");
    assert_eq!(changed["name"], "Tryout 2");
    assert_eq!(changed["redirect_uris"].as_array().unwrap().len(), 2);

    // Once an admin verified it, the name stays; the redirects can still change.
    sqlx::query("UPDATE oauth_apps SET verified = true WHERE id = $1::uuid")
        .bind(&id)
        .execute(pool)
        .await
        .unwrap();
    let (st, _) = call_web(
        &app,
        "PATCH",
        &edit,
        &web,
        Some(json!({"name": "Renamed", "homepage_url": "https://try.example", "redirect_uris": [cb]})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_web(
        &app,
        "PATCH",
        &edit,
        &web,
        Some(json!({"name": "Tryout 2", "homepage_url": "https://try.example", "redirect_uris": [cb]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Settings draws the app's own page with its Test sign-in link.
    let (st, _, html) = send(
        &app,
        "GET",
        &format!("/settings?tab=apps&app={id}"),
        &hdrs(&mine),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(html.contains("Tryout 2") && html.contains("test=1"));
    db.drop().await;
}

/// A stand-in for Slack's Web API: `C1` needs the bot to join it first, `C2` is archived,
/// and `U0000000002` is already in every channel. Remembers every call, in order.
async fn fake_slack() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use axum::extract::{Path, State};
    use axum::Form;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    type Calls = Arc<Mutex<Vec<String>>>;
    async fn api(
        State(calls): State<Calls>,
        Path(method): Path<String>,
        Form(form): Form<HashMap<String, String>>,
    ) -> axum::Json<Value> {
        let channel = form.get("channel").cloned().unwrap_or_default();
        let user = form.get("users").cloned().unwrap_or_default();
        let mut calls = calls.lock().unwrap();
        let joined = calls.iter().any(|c| c == "conversations.join C1");
        calls.push(format!("{method} {channel} {user}").trim().to_string());
        let error = match (method.as_str(), channel.as_str()) {
            ("conversations.join", _) => None,
            (_, "C2") => Some("is_archived"),
            (_, "C1") if !joined => Some("not_in_channel"),
            _ if user == "U0000000002" => Some("already_in_channel"),
            _ => None,
        };
        axum::Json(match error {
            None => json!({ "ok": true }),
            Some(e) => json!({ "ok": false, "error": e }),
        })
    }

    let calls: Calls = Arc::default();
    let app = Router::new()
        .route("/api/{method}", axum::routing::post(api))
        .with_state(calls.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/api"), calls)
}

#[tokio::test]
async fn everyone_with_slack_is_added_to_the_channels_once() {
    use hindsight_server::slack_channels::{round, SlackBot};

    let Ok(base_url) = std::env::var("DATABASE_URL") else {
        eprintln!("DATABASE_URL not set; skipping Postgres integration test");
        return;
    };
    let db = TestDb::create(&base_url).await;
    hindsight_server::prepare_database(&db.pool)
        .await
        .expect("migrations");
    let (api, calls) = fake_slack().await;
    let bot = SlackBot {
        token: "xoxb-test".into(),
        channels: vec!["C1".into(), "C2".into()],
        api,
        pace: std::time::Duration::ZERO,
    };
    let http = reqwest::Client::new();

    for (hca, name, slack) in [
        ("ident!a", "ada", Some("U0000000001")),
        ("ident!b", "bo", Some("U0000000002")),
        ("ident!c", "cy", None),
        ("ident!d", "di", Some("U456")),
    ] {
        sqlx::query("INSERT INTO users (hca_id, username, slack_id) VALUES ($1, $2, $3)")
            .bind(hca)
            .bind(name)
            .bind(slack)
            .execute(&db.pool)
            .await
            .unwrap();
    }
    let invites = || async {
        sqlx::query_as::<_, (String, String, String)>(
            "SELECT i.channel_id, u.username, i.outcome FROM slack_channel_invites i
             JOIN users u ON u.id = i.user_id ORDER BY 1, 2",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap()
    };
    let row = |c: &str, u: &str, o: &str| (c.to_string(), u.to_string(), o.to_string());

    // Everyone already signed up: the bot joins C1 and adds them; C2 is left for later.
    assert_eq!(round(&db.pool, &http, &bot).await.unwrap(), 1);
    assert_eq!(
        invites().await,
        vec![
            row("C1", "ada", "invited"),
            row("C1", "bo", "already_in_channel"),
        ],
        "no Slack id, or a malformed one: never sent; an archived channel: nobody marked done"
    );
    assert_eq!(
        calls.lock().unwrap().clone(),
        vec![
            "conversations.invite C1 U0000000001",
            "conversations.join C1",
            "conversations.invite C1 U0000000001",
            "conversations.invite C1 U0000000002",
            "conversations.invite C2 U0000000001",
        ]
    );

    let since = |n: usize| calls.lock().unwrap()[n..].to_vec();

    // Nobody is asked about twice, even after leaving the channel.
    let seen = calls.lock().unwrap().len();
    assert_eq!(round(&db.pool, &http, &bot).await.unwrap(), 0);
    assert_eq!(since(seen), vec!["conversations.invite C2 U0000000001"]);

    // Someone new signs up, and an account's Slack id changes: both are added.
    sqlx::query(
        "INSERT INTO users (hca_id, username, slack_id) VALUES ('ident!e', 'ed', 'U0000000005')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE users SET slack_id = 'U0000000009' WHERE username = 'ada'")
        .execute(&db.pool)
        .await
        .unwrap();
    let seen = calls.lock().unwrap().len();
    assert_eq!(round(&db.pool, &http, &bot).await.unwrap(), 2);
    assert_eq!(
        since(seen)[..2].to_vec(),
        vec![
            "conversations.invite C1 U0000000009",
            "conversations.invite C1 U0000000005",
        ]
    );

    db.drop().await;
}

#[tokio::test]
async fn a_device_reports_its_app_version() {
    let Ok(base_url) = std::env::var("DATABASE_URL") else {
        eprintln!("DATABASE_URL not set; skipping Postgres integration test");
        return;
    };
    let db = TestDb::create(&base_url).await;
    hindsight_server::prepare_database(&db.pool)
        .await
        .expect("migrations");
    let state = AppState::new(db.pool.clone(), Config::for_tests(db.url.clone())).unwrap();
    let app = hindsight_server::router(state);

    let (user_id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO users (hca_id, username) VALUES ('ident!ver', 'versioner') RETURNING id",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let key = "hsd_version_device_key";
    let (device_id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO devices (user_id, name, api_key_hash) VALUES ($1, 'pc', $2) RETURNING id",
    )
    .bind(user_id)
    .bind(blake3::hash(key.as_bytes()).as_bytes().to_vec())
    .fetch_one(&db.pool)
    .await
    .unwrap();

    let ask = |headers: &[(&'static str, &'static str)]| {
        let mut req = Request::builder()
            .uri("/api/v1/batches/head")
            .header(header::AUTHORIZATION, format!("Bearer {key}"));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let req = req.body(Body::empty()).unwrap();
        let app = app.clone();
        async move { app.oneshot(req).await.unwrap().status() }
    };
    let version = || async {
        sqlx::query_scalar::<_, Option<String>>("SELECT app_version FROM devices WHERE id = $1")
            .bind(device_id)
            .fetch_one(&db.pool)
            .await
            .unwrap()
    };

    assert_eq!(version().await, None);
    // A daemon from before the header: its User-Agent says the version.
    assert_eq!(
        ask(&[("user-agent", "hindsight-daemon/0.1.3")]).await,
        StatusCode::OK
    );
    assert_eq!(version().await.as_deref(), Some("0.1.3"));
    // The header wins over the User-Agent.
    assert_eq!(
        ask(&[
            ("user-agent", "hindsight-daemon/0.1.3"),
            ("hindsight-version", "0.1.5")
        ])
        .await,
        StatusCode::OK
    );
    assert_eq!(version().await.as_deref(), Some("0.1.5"));
    // Nothing, or nothing that looks like a version, keeps the last one known.
    assert_eq!(ask(&[]).await, StatusCode::OK);
    assert_eq!(
        ask(&[("hindsight-version", "lol' or 1=1")]).await,
        StatusCode::OK
    );
    assert_eq!(version().await.as_deref(), Some("0.1.5"));

    db.drop().await;
}

#[tokio::test]
async fn the_leaderboard_ranks_who_is_on_it_and_shows_you_your_place() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let now = Utc::now();
    let minutes = |from_h: i64, n: i64| -> Vec<chrono::DateTime<Utc>> {
        let start = chrono::DateTime::from_timestamp(minute_ago(from_h * 60), 0).unwrap();
        (0..n).map(|m| start + Duration::minutes(m)).collect()
    };
    let run = |hours_ago: i64, input: u64, cache_read: u64| {
        let mut e = Event::new(
            now - Duration::hours(hours_ago),
            Source::ClaudeCode,
            EventKind::AgentRunFinished,
        );
        e.meta.input_tokens = Some(input);
        e.meta.cache_read_tokens = Some(cache_read);
        e
    };

    // Ada: an hour today. Kim: two hours, three days ago, and most tokens. Me: half an hour,
    // switched off, though my stats are public. Held: the most time of all, but held. A new
    // account starts on the board.
    let ada = user(pool, "ident!ada", "ada").await;
    let kim = user(pool, "ident!kim", "kim").await;
    let me = user(pool, "ident!me", "me-too").await;
    let held = user(pool, "ident!held", "held").await;
    credit(pool, ada, "app", &minutes(5, 60), 40, 20).await;
    // Half of what Ada didn't type was testing.
    sqlx::query("UPDATE credited_minutes SET watching_s = 10, testing_s = 10 WHERE user_id = $1")
        .bind(ada)
        .execute(pool)
        .await
        .unwrap();
    credit(pool, kim, "secret-project", &minutes(72, 120), 60, 0).await;
    credit(pool, me, "app", &minutes(3, 30), 60, 0).await;
    credit(pool, held, "app", &minutes(10, 300), 60, 0).await;
    let laptop = device_key(pool, kim, "hsd_kim_laptop").await;
    let desktop = device_key(pool, kim, "hsd_kim_desktop").await;
    let ada_pc = device_key(pool, ada, "hsd_ada").await;
    device_key(pool, me, "hsd_me").await;
    device_key(pool, held, "hsd_held").await;
    // Kim's run reached the server from both computers: it counts once.
    let shared = run(48, 1_000, 9_000);
    store_events(pool, kim, laptop, 1, std::slice::from_ref(&shared)).await;
    store_events(pool, kim, desktop, 1, &[shared, run(47, 500, 0)]).await;
    // One of Ada's is dated after the server got it: it doesn't count.
    let mut early = run(0, 1_000_000, 0);
    early.ts = now - Duration::minutes(1);
    store_events(pool, ada, ada_pc, 1, &[early, run(2, 200, 0)]).await;
    sqlx::query("UPDATE chain_batches SET received_at = $2 WHERE device_id = $1")
        .bind(ada_pc)
        .bind(now - Duration::hours(1))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET public_profile = true, on_leaderboard = false WHERE id = $1")
        .bind(me)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE users SET held_at = now() WHERE id = $1")
        .bind(held)
        .execute(pool)
        .await
        .unwrap();

    let board = async |query: &str| {
        let uri = format!("/api/v1/leaderboard{query}");
        call(&app, "GET", &uri, Some("hsd_me"), None).await
    };
    let names = |b: &Value| -> Vec<(u64, String)> {
        b["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["rank"].as_u64().unwrap(),
                    r["username"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };

    let (st, _) = call(&app, "GET", "/api/v1/leaderboard", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    for bad in ["?range=30d", "?range=all", "?by=cost"] {
        assert_eq!(board(bad).await.0, StatusCode::BAD_REQUEST);
    }

    // A week by time: Kim, then Ada; my own place would be third.
    let (st, b) = board("").await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!((&b["range"], &b["by"]), (&json!("7d"), &json!("time")));
    assert_eq!(names(&b), [(1, "kim".into()), (2, "ada".into())]);
    assert_eq!(b["rows"][1]["hands_on_s"], 2400);
    assert_eq!(b["rows"][1]["watching_s"], 600);
    assert_eq!(b["rows"][1]["testing_s"], 600);
    assert_eq!((&b["people"], &b["me"]["rank"]), (&json!(2), &json!(3)));
    assert_eq!(b["me"]["listed"], false);
    assert_eq!(b["me"]["on_leaderboard"], false);
    assert_eq!(b["me"]["ahead"]["name"], "ada");
    assert_eq!(b["me"]["ahead"]["gap"], 1800);
    let text = b.to_string();
    assert!(
        !text.contains("held") && !text.contains("secret-project"),
        "{text}"
    );

    // The last day: Kim's hours are older than that.
    let (_, b) = board("?range=24h").await;
    assert_eq!(names(&b), [(1, "ada".into())]);

    // A page past the end is the last one.
    let (_, p) = board("?page=9").await;
    assert_eq!((&p["page"], &p["pages"]), (&json!(1), &json!(1)));
    assert_eq!(names(&p).len(), 2);

    // By tokens: a run two computers sent once, one from the future not at all.
    let (_, b) = board("?by=tokens").await;
    assert_eq!(names(&b), [(1, "kim".into()), (2, "ada".into())]);
    assert_eq!(b["rows"][0]["tokens"]["cache_read"], 9_000);
    assert_eq!(b["rows"][0]["tokens"]["input"], 1_500);
    assert_eq!(b["rows"][1]["tokens"]["input"], 200);
    assert_eq!(b["me"]["rank"], Value::Null);

    // The switch counts at once, though the totals are kept. It leaves Public stats
    // alone.
    let switch = |key: &'static str, on: bool| {
        let body = json!({ "on_leaderboard": on });
        call(&app, "PATCH", "/api/v1/me", Some(key), Some(body))
    };
    let (st, p) = switch("hsd_me", true).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(
        (&p["on_leaderboard"], &p["public_profile"]),
        (&json!(true), &json!(true))
    );
    let (_, p) = switch("hsd_kim_laptop", false).await;
    assert_eq!(
        (&p["on_leaderboard"], &p["public_profile"]),
        (&json!(false), &json!(false))
    );
    let (_, b) = board("").await;
    assert_eq!(names(&b), [(1, "ada".into()), (2, "me-too".into())]);
    assert_eq!(b["rows"][1]["you"], true);

    // The website's tab, signed in and out.
    let web = async |uri: &str, cookie: Option<String>| {
        let mut req = Request::builder().uri(uri);
        if let Some(c) = cookie {
            req = req.header(header::COOKIE, c);
        }
        let resp = app
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    };
    let (st, _) = web("/leaderboard", None).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let (st, page) = web(
        "/leaderboard?by=tokens&range=24h",
        Some(session(&state, me)),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(page.contains(r#"<a href="/leaderboard" aria-current="page">"#));
    assert!(
        page.contains("Your place by tokens, last 24 hours"),
        "{page}"
    );
    assert!(page.contains("ds-lb__row") && !page.contains("@kim"));

    // `/` is the landing page for everyone, and knows whether you're signed in. Home is at
    // `/dashboard`, and its old addresses still find it.
    let (st, page) = web("/", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(page.contains(r#"<html lang="en">"#));
    let (st, page) = web("/", Some(session(&state, me))).await;
    assert_eq!(st, StatusCode::OK);
    assert!(page.contains(r#"<html lang="en" data-in>"#));
    assert!(page.contains(r#"href="/dashboard">Open dashboard</a>"#));
    let (st, page) = web("/", Some(session(&state, Uuid::now_v7()))).await;
    assert_eq!(st, StatusCode::OK);
    assert!(page.contains(r#"<html lang="en">"#));
    let (st, page) = web("/dashboard", Some(session(&state, me))).await;
    assert_eq!(st, StatusCode::OK);
    assert!(page.contains(r#"<a href="/dashboard" aria-current="page">"#));
    let (st, _) = web("/dashboard", None).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let (st, _) = web("/?range=all", Some(session(&state, me))).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let (st, _) = web("/?range=all", None).await;
    assert_eq!(st, StatusCode::OK);

    // A suspended account is told so on the website, on every page, and nobody else is. The
    // app isn't told.
    let suspended = "Your account has been suspended for fraud.";
    assert!(!page.contains(suspended));
    for uri in ["/dashboard", "/leaderboard", "/settings"] {
        let (st, page) = web(uri, Some(session(&state, held))).await;
        assert_eq!(st, StatusCode::OK);
        assert!(page.contains(suspended), "{uri}: {page}");
    }
    let (_, p) = call(&app, "GET", "/api/v1/me", Some("hsd_held"), None).await;
    assert!(p["username"].is_string(), "{p}");
    assert!(p.get("held").is_none() && p.get("held_at").is_none(), "{p}");
    db.drop().await;
}

#[tokio::test]
async fn trackertracker_gets_the_hours_up_to_midnight() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let uri = "/.well-known/trackertracker.json";
    let midnight = Utc::now()
        .date_naive()
        .and_time(chrono::NaiveTime::MIN)
        .and_utc();
    let before: Vec<_> = (1..=60).map(|m| midnight - Duration::minutes(m)).collect();

    let me = user(&db.pool, "ident!me", "orpheus").await;
    credit(&db.pool, me, "hindsight", &before, 30, 20).await;
    // Testing counts, Unattended doesn't.
    sqlx::query("UPDATE credited_minutes SET testing_s = 10, unattended_s = 60")
        .execute(&db.pool)
        .await
        .unwrap();
    // Today waits for tomorrow's number.
    credit(&db.pool, me, "hindsight", &[midnight], 60, 0).await;
    let held = user(&db.pool, "ident!held", "heidi").await;
    credit(&db.pool, held, "faked", &before, 60, 0).await;
    sqlx::query("UPDATE users SET held_at = now() WHERE id = $1")
        .bind(held)
        .execute(&db.pool)
        .await
        .unwrap();

    let report = json!({ "trackertracker": 1, "hours_total": 1.0 });
    let (st, body) = call(&app, "GET", uri, None, None).await;
    assert_eq!((st, &body), (StatusCode::OK, &report));

    // It stays the day's number, whatever is counted meanwhile.
    credit(&db.pool, me, "older", &before, 0, 60).await;
    assert_eq!(call(&app, "GET", uri, None, None).await.1, report);
    // A server that hasn't worked it out yet has the new hour.
    let other = AppState::new(db.pool.clone(), (*state.cfg).clone()).unwrap();
    let (_, body) = call(&hindsight_server::router(other), "GET", uri, None, None).await;
    assert_eq!(body["hours_total"], 2.0);
    db.drop().await;
}

#[tokio::test]
async fn only_our_own_page_links_a_device() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let me = user(&db.pool, "ident!me", "orpheus").await;
    let web = session(&state, me);
    let (st, start) = call(
        &app,
        "POST",
        "/device/code",
        None,
        Some(json!({"device_name": "theirs", "platform": "linux"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{start}");
    let body = form(&[
        ("user_code", start["user_code"].as_str().unwrap()),
        ("action", "approve"),
    ]);
    let from = |origin: &'static str| {
        let (app, web, body) = (app.clone(), web.clone(), body.clone());
        async move {
            let headers = [
                ("cookie", web.as_str()),
                ("host", "localhost:8080"),
                ("origin", origin),
            ];
            send(&app, "POST", "/device/approve", &headers, Some(&body))
                .await
                .0
        }
    };
    assert_eq!(
        from("https://other.hackclub.com").await,
        StatusCode::FORBIDDEN
    );
    assert_ne!(from("http://localhost:8080").await, StatusCode::FORBIDDEN);
    db.drop().await;
}

#[tokio::test]
async fn signing_in_again_doesnt_count_kept_code_twice() {
    let Some((db, app, _)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let me = user(pool, "ident!me", "orpheus").await;
    let hour = (Utc::now() - Duration::days(8)).timestamp_millis() / 3_600_000 * 3_600_000;
    let extras = |lines: u32| {
        json!({
            "kept": [{ "project": "hindsight", "hour": hour, "lines": lines, "kept": 1 }],
            "summaries": [],
            "settings": { "plan_monthly_usd": null, "summaries": false, "changed_at": null },
        })
    };
    // The same computer twice: its chain starts the same way. And another one.
    for (key, chain) in [("hsd_before", 1), ("hsd_now", 1), ("hsd_other", 2)] {
        let device = device_key(pool, me, key).await;
        store_events(pool, me, device, 1, &[]).await;
        sqlx::query("UPDATE chain_batches SET hash = $2 WHERE device_id = $1")
            .bind(device)
            .bind(vec![chain as u8; 32])
            .execute(pool)
            .await
            .unwrap();
        let lines = if chain == 1 { 10 } else { 5 };
        let (st, body) = call(
            &app,
            "PUT",
            "/api/v1/extras",
            Some(key),
            Some(extras(lines)),
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT, "{body}");
    }
    let lines: i64 = sqlx::query_scalar("SELECT sum(lines) FROM kept_lines")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(lines, 15);
    db.drop().await;
}

#[tokio::test]
async fn an_upload_left_uncredited_is_credited_at_the_next_start() {
    let Some((db, _, state)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let me = user(pool, "ident!me", "orpheus").await;
    let device = device_key(pool, me, "hsd_me").await;
    let at = |secs: i64, source: Source, kind: EventKind| {
        Event::new(
            Utc::now() - Duration::hours(1) + Duration::seconds(secs),
            source,
            kind,
        )
        .with_project(Some("hindsight".into()))
    };
    let mut prompt = at(20, Source::ClaudeCode, EventKind::PromptSubmitted);
    prompt.meta.text_len = Some(80);
    let events = [
        at(0, Source::Daemon, EventKind::UserActive),
        at(15, Source::Daemon, EventKind::UserActive),
        prompt,
    ];
    store_events(pool, me, device, 1, &events).await;
    let mut conn = pool.acquire().await.unwrap();
    hindsight_server::credit::note_pending(&mut conn, me, &events)
        .await
        .unwrap();
    drop(conn);
    let rules = state.cfg.attention();
    let settled = hindsight_server::credit::settle_all(pool, &rules)
        .await
        .unwrap();
    assert_eq!(settled, 1);
    let (left, hands_on): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM credit_pending),
                (SELECT coalesce(sum(hands_on_s), 0) FROM credited_minutes)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((left, hands_on), (0, 20));
    db.drop().await;
}

#[tokio::test]
async fn unattended_time_in_two_projects_at_once_is_one_stretch() {
    let Some((db, app, _)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let me = user(pool, "ident!me", "orpheus").await;
    device_key(pool, me, "hsd_me").await;
    let minute = chrono::DateTime::from_timestamp(
        (Utc::now() - Duration::hours(3)).timestamp() / 3600 * 3600,
        0,
    )
    .unwrap();
    for project in ["a", "b"] {
        credit(pool, me, project, &[minute], 0, 0).await;
    }
    sqlx::query("UPDATE credited_minutes SET unattended_s = 60")
        .execute(pool)
        .await
        .unwrap();
    let (start, end) = (
        minute.timestamp_millis() - 3_600_000,
        minute.timestamp_millis() + 3_600_000,
    );
    let (st, h) = call(
        &app,
        "GET",
        &format!("/api/v1/history?start={start}&end={end}&tz=UTC"),
        Some("hsd_me"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{h}");
    let away: i64 = h["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["unattended_seconds"].as_i64().unwrap())
        .sum();
    assert_eq!(away, 60, "{h}");
    // A date that can't be counted from is refused.
    sqlx::query("UPDATE users SET public_profile = true")
        .execute(pool)
        .await
        .unwrap();
    let (st, _) = call(
        &app,
        "GET",
        "/api/v1/users/orpheus/stats?end_date=%2B262142-12-31",
        Some("hsd_me"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    db.drop().await;
}

#[tokio::test]
async fn an_expired_keys_name_is_free_again() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let me = user(&db.pool, "ident!me", "orpheus").await;
    let web = session(&state, me);
    let make = || {
        call_web(
            &app,
            "POST",
            "/api/v1/api-keys",
            &web,
            Some(json!({"name": "script", "expires_in_days": 1})),
        )
    };
    assert_eq!(make().await.0, StatusCode::CREATED);
    assert_eq!(make().await.0, StatusCode::CONFLICT);
    sqlx::query("UPDATE api_keys SET expires_at = now() - interval '1 minute'")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(make().await.0, StatusCode::CREATED);
    db.drop().await;
}

#[tokio::test]
async fn two_programs_may_use_the_same_ship_id_and_flags_are_read_from_the_panel() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let alice = user(pool, "ident!alice", "alice").await;
    let pc = device_key(pool, alice, "hsd_alice").await;
    store_events(pool, alice, pc, 1, &[]).await;
    let when = chrono::DateTime::parse_from_rfc3339("2026-11-10T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    // A folder can have a comma in its name.
    credit(pool, alice, "Foo, Bar", &[when], 60, 0).await;
    let mut keys = Vec::new();
    for (hca, name) in [("ident!r1", "one"), ("ident!r2", "two")] {
        let web = session(&state, user(pool, hca, name).await);
        let (_, made) = call_web(
            &app,
            "POST",
            "/api/v1/api-keys",
            &web,
            Some(json!({"name": name})),
        )
        .await;
        keys.push(made["token"].as_str().unwrap().to_string());
    }
    sqlx::query("UPDATE api_keys SET scopes = '{review:claims,review:flags}', promoted_at = now()")
        .execute(pool)
        .await
        .unwrap();
    let claim = |key: String| {
        let app = app.clone();
        async move {
            let body = json!({
                "user": "alice", "external_ref": "ship-1", "projects": ["Foo, Bar"],
                "start": "2026-11-10", "end": "2026-11-10", "hours_claimed": 0.1
            });
            call(
                &app,
                "POST",
                "/api/review/v1/claims",
                Some(&key),
                Some(body),
            )
            .await
        }
    };
    for key in &keys {
        let (st, made) = claim(key.clone()).await;
        assert_eq!(st, StatusCode::CREATED, "{made}");
        assert_eq!(made["claim"]["totals"]["total"]["effort_s"], 60, "{made}");
    }
    assert_eq!(claim(keys[0].clone()).await.0, StatusCode::CONFLICT);

    // The review panel's tables are in a schema of their own.
    for sql in [
        "CREATE SCHEMA secrets",
        "CREATE TABLE secrets.fraud_flags (user_id uuid, kind text, status text)",
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
    }
    sqlx::query("INSERT INTO secrets.fraud_flags VALUES ($1, 'some_kind', 'open')")
        .bind(alice)
        .execute(pool)
        .await
        .unwrap();
    let (st, flags) = call(
        &app,
        "GET",
        "/api/review/v1/users/alice/flags",
        Some(&keys[0]),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{flags}");
    assert_eq!(flags["open"], json!({"some_kind": 1}), "{flags}");
    db.drop().await;
}

/// Stores `events` as an upload would, and credits them.
async fn upload_and_credit(
    pool: &PgPool,
    state: &AppState,
    (user_id, device, seq): (Uuid, Uuid, i64),
    events: &[Event],
) {
    store_events(pool, user_id, device, seq, events).await;
    let mut conn = pool.acquire().await.unwrap();
    hindsight_server::credit::note_pending(&mut conn, user_id, events)
        .await
        .unwrap();
    drop(conn);
    hindsight_server::credit::settle_all(pool, &state.cfg.attention())
        .await
        .unwrap();
}

#[tokio::test]
async fn crediting_writes_only_the_minutes_that_changed() {
    let Some((db, _, state)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let me = user(pool, "ident!me", "orpheus").await;
    let device = device_key(pool, me, "hsd_me").await;
    let t0 = chrono::DateTime::from_timestamp(minute_ago(180), 0).unwrap();
    let at = |secs: i64, project: &str, kind: EventKind| {
        let source = match kind {
            EventKind::UserActive => Source::Daemon,
            _ => Source::ClaudeCode,
        };
        let mut e = Event::new(t0 + Duration::seconds(secs), source, kind)
            .with_project(Some(project.into()));
        e.meta.session_hash = Some(project.into());
        e
    };
    // Hands-on up to the prompt, then an agent nobody watches until it goes quiet.
    let session = |from: i64, project: &str| {
        let mut prompt = at(from + 20, project, EventKind::PromptSubmitted);
        prompt.meta.text_len = Some(80);
        [
            at(from, project, EventKind::UserActive),
            at(from + 15, project, EventKind::UserActive),
            prompt,
            at(from + 21, project, EventKind::AgentRunStarted),
            at(from + 100, project, EventKind::ToolUsed),
        ]
    };
    type Minute = (String, chrono::DateTime<Utc>, i16, i16, i16, i16);
    // With the transaction that wrote each row, or without.
    let minutes = |written: bool| async move {
        let rows: Vec<(String, Minute)> = sqlx::query_as::<
            _,
            (String, String, chrono::DateTime<Utc>, i16, i16, i16, i16),
        >(
            "SELECT c.xmin::text, p.name, c.minute, c.hands_on_s, c.watching_s, c.unattended_s,
                    c.checkins
             FROM credited_minutes c JOIN projects p ON p.id = c.project_id
             ORDER BY c.minute, p.name",
        )
        .fetch_all(pool)
        .await
        .unwrap()
        .into_iter()
        .map(|(x, p, m, h, w, u, c)| (if written { x } else { String::new() }, (p, m, h, w, u, c)))
        .collect();
        rows
    };

    upload_and_credit(pool, &state, (me, device, 1), &session(0, "a")).await;
    let first = minutes(true).await;
    assert!(first.len() > 5, "{first:?}");
    // An hour later, in another project: all of it is worked out again, none of it changes.
    upload_and_credit(pool, &state, (me, device, 2), &session(3600, "b")).await;
    let second = minutes(true).await;
    assert_eq!(second[..first.len()], first[..]);
    assert!(second.len() > first.len());
    // The first run ended sooner than its silence made it look: its last minutes go.
    let done = at(130, "a", EventKind::AgentRunFinished);
    upload_and_credit(pool, &state, (me, device, 3), &[done]).await;
    let third = minutes(true).await;
    assert!(third.len() < second.len(), "{third:?}");
    assert_eq!(third[0], first[0]);

    let kept = minutes(false).await;
    sqlx::query("DELETE FROM credited_minutes")
        .execute(pool)
        .await
        .unwrap();
    hindsight_server::credit::recompute_if_rules_changed(pool, &state.cfg.attention())
        .await
        .unwrap();
    assert_eq!(minutes(false).await, kept, "as if worked out from nothing");
    db.drop().await;
}

#[tokio::test]
async fn a_cached_day_is_rolled_up_again_only_when_its_events_change() {
    let Some((db, app, state)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let me = user(pool, "ident!me", "orpheus").await;
    device_key(pool, me, "hsd_me").await;
    let other = device_key(pool, me, "hsd_other").await;
    let noon = |days: i64| {
        let day = (Utc::now() - Duration::days(days)).date_naive();
        day.and_hms_opt(12, 0, 0).unwrap().and_utc()
    };
    let commit = |days: i64| {
        Event::new(noon(days), Source::Git, EventKind::Commit)
            .with_project(Some("hindsight".into()))
    };
    upload_and_credit(pool, &state, (me, other, 1), &[commit(3), commit(2)]).await;
    let commits = || async {
        let (start, end) = (
            noon(10).timestamp_millis(),
            (Utc::now() + Duration::days(1)).timestamp_millis(),
        );
        let uri = format!("/api/v1/rollups?start={start}&end={end}&tz=Europe/Warsaw");
        let (st, r) = call(&app, "GET", &uri, Some("hsd_me"), None).await;
        assert_eq!(st, StatusCode::OK, "{r}");
        let of = |days: i64| {
            let date = noon(days).format("%Y-%m-%d").to_string();
            let days = r["days"].as_array().unwrap();
            let day = days.iter().find(|d| d["date"] == date.as_str());
            day.map_or(0, |d| d["commits"].as_i64().unwrap())
        };
        (of(3), of(2))
    };
    assert_eq!(commits().await, (1, 1));
    // Days this recent are cached too.
    sqlx::query("UPDATE device_day_rollups SET body = jsonb_set(body, '{commits}', '7')")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(commits().await, (7, 7));
    // A late upload drops the day it falls on, and leaves the other.
    upload_and_credit(pool, &state, (me, other, 2), &[commit(3)]).await;
    assert_eq!(commits().await, (2, 7));
    // So does everything being dropped, which an event taken away needs.
    hindsight_server::rollups::forget_user(pool, me)
        .await
        .unwrap();
    assert_eq!(commits().await, (2, 1));

    // Rolled up from events read before the last change, a day isn't kept.
    hindsight_server::rollups::forget_user(pool, me)
        .await
        .unwrap();
    let mut held = pool.begin().await.unwrap();
    sqlx::query("UPDATE users SET rollups_epoch = rollups_epoch + 1")
        .execute(&mut *held)
        .await
        .unwrap();
    let (got, ()) = tokio::join!(commits(), async {
        // Long enough for the request to get to keeping its days, which waits for this.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        held.commit().await.unwrap();
    });
    assert_eq!(got, (2, 1));
    let cached: i64 = sqlx::query_scalar("SELECT count(*) FROM device_day_rollups")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(cached, 0);
    db.drop().await;
}

#[tokio::test]
async fn copies_of_an_event_count_once_whatever_time_they_say() {
    let Some((db, _, _)) = fresh().await else {
        return;
    };
    let pool = &db.pool;
    let me = user(pool, "ident!me", "orpheus").await;
    // The one whose id comes first keeps the event.
    let mut devices = [
        device_key(pool, me, "hsd_a").await,
        device_key(pool, me, "hsd_b").await,
    ];
    devices.sort();
    let t0 = chrono::DateTime::from_timestamp(minute_ago(60), 0).unwrap();
    let at = |secs: i64| {
        Event::new(
            t0 + Duration::seconds(secs),
            Source::Daemon,
            EventKind::UserActive,
        )
    };
    let (first, second, third) = (at(0), at(10), at(20));
    // A copy that says another time, and an event only the second device has.
    let mut moved = second.clone();
    moved.ts = t0 + Duration::seconds(300);
    store_events(pool, me, devices[1], 1, &[first.clone(), moved, at(15)]).await;
    store_events(pool, me, devices[0], 1, &[third, second, first]).await;
    let events = hindsight_server::credit::credited_events(
        pool,
        me,
        t0 - Duration::hours(1),
        t0 + Duration::hours(1),
    )
    .await
    .unwrap();
    let times: Vec<i64> = events.iter().map(|e| (e.ts - t0).num_seconds()).collect();
    assert_eq!(times, [0, 10, 15, 20]);
    db.drop().await;
}
