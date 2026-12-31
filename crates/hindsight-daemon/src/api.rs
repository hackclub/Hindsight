//! Local HTTP API. Bound to 127.0.0.1 only and protected by the token file.
//!
//! Routes live under `/v1`. Clients send the contents of `local-token` as
//! `Authorization: Bearer <token>`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use hindsight_core::api::{
    ByteNextResponse, ByteQuestion, ByteWaitingResponse, CheckinRequest, DaemonStatus, NoteRequest,
    Recap, SnoozeRequest,
};
use hindsight_core::event::CheckinKind;
use hindsight_core::{Event, EventKind, EventMeta, Source};
use uuid::Uuid;

use crate::config::{Config, Device};
use crate::db::Db;
use crate::history::{self, HistoryPayload, Settings};
use crate::{account, byte, editor, git, pictures, recap, sync};

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub token: Arc<str>,
    pub cfg: Arc<Config>,
    pub started: Instant,
    pub today: Arc<recap::Today>,
    pub history: Arc<history::History>,
    pub account: Arc<account::Account>,
    /// Told by `POST /v1/shutdown`; `run` then stops the daemon as Ctrl+C would.
    pub shutdown: Arc<tokio::sync::Notify>,
    /// The page of this computer's own that's open in the browser, for presence.
    pub site: crate::site::Open,
    /// The preview tab you're in in your editor, for presence.
    pub preview: crate::preview::Open,
}

/// Errors surfaced to API clients. Internal details are logged, not returned.
pub struct ApiError(pub StatusCode, pub String);

impl ApiError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        ApiError(StatusCode::BAD_REQUEST, msg.into())
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!("internal error: {e:#}");
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

type ApiResult<T> = Result<Json<T>, ApiError>;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/v1/status", get(status))
        .route("/v1/events", post(post_events))
        .route("/v1/editor", post(editor::post))
        .route("/v1/preview", post(crate::preview::post))
        .route("/v1/checkins", post(post_checkin))
        .route("/v1/notes", post(post_note))
        .route(
            "/v1/snapshot",
            // Larger than any picture that gets a commitment, so a huge capture still
            // records its snapshot (without proof) instead of being turned away.
            post(post_snapshot).layer(DefaultBodyLimit::max(4 * pictures::MAX_PICTURE_BYTES)),
        )
        .route("/v1/snapshots/{ts}/reveal", post(post_reveal))
        .route("/v1/snooze", post(post_snooze))
        .route("/v1/recap/today", get(get_recap))
        .route("/v1/history", get(get_history))
        .route("/v1/connections", get(get_connections))
        .route("/v1/settings", get(get_settings).post(post_settings))
        .route("/v1/summary-agents", get(get_summary_agents))
        .route("/v1/byte/next", get(byte_next))
        .route("/v1/byte/waiting", get(byte_waiting))
        .route("/v1/login", get(get_login).post(post_login))
        .route("/v1/login/open", post(post_login_open))
        .route("/v1/login/cancel", post(post_login_cancel))
        .route("/v1/logout", post(post_logout))
        .route("/v1/sync", post(post_sync))
        .route("/v1/shutdown", post(post_shutdown))
        .merge(crate::profile::routes())
        .layer(middleware::from_fn_with_state(state.clone(), auth))
        // After the token check, which it goes without: see `site`.
        .merge(crate::site::routes())
        .with_state(state)
}

// ---- auth -----------------------------------------------------------------------

fn ct_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

/// Accepts `Authorization: Bearer <token>`, nothing else. (Basic auth was only ever for
/// WakaTime plugins, which the daemon no longer takes heartbeats from.)
pub fn check_auth(header_value: &str, token: &str) -> bool {
    header_value
        .strip_prefix("Bearer ")
        .is_some_and(|t| ct_eq(t.trim(), token))
}

async fn auth(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| check_auth(v, &state.token));
    if ok {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "unauthorized" })),
        )
            .into_response()
    }
}

// ---- handlers ---------------------------------------------------------------------

async fn status(State(s): State<AppState>) -> ApiResult<DaemonStatus> {
    Ok(Json(build_status(
        &s.db,
        &s.cfg,
        s.started.elapsed().as_secs(),
    )?))
}

pub fn build_status(db: &Db, cfg: &Config, uptime_s: u64) -> anyhow::Result<DaemonStatus> {
    let device = Device::load(cfg);
    let rules = sync::stored_rules(db);
    Ok(DaemonStatus {
        version: env!("CARGO_PKG_VERSION").to_string(),
        uptime_s,
        event_count: db.event_count()?,
        pending_events: db.pending_count()?,
        chain_head: db.chain_head()?,
        last_sync_at: db.last_sync_at()?,
        logged_in: device.is_some(),
        slack_id: device.as_ref().and_then(|d| d.slack_id.clone()),
        username: device.map(|d| d.username),
        snoozed_until: db.kv_get_ms("snoozed_until")?.filter(|s| *s > Utc::now()),
        attention_window_s: rules.window_s,
        confirm_window_s: rules.confirm_s,
    })
}

/// Accept externally produced events (other adapters). Validated against the schema:
/// the privacy-safe `EventMeta` rejects unknown fields.
async fn post_events(
    State(s): State<AppState>,
    Json(events): Json<Vec<Event>>,
) -> ApiResult<serde_json::Value> {
    if events.len() > 1000 {
        return Err(ApiError::bad_request(
            "too many events in one request (max 1000)",
        ));
    }
    // Check everything first so a bad event doesn't leave half the request stored. An
    // event the server would refuse must never enter the chain.
    for e in &events {
        e.check_text().map_err(ApiError::bad_request)?;
        if e.schema_version != hindsight_core::SCHEMA_VERSION {
            return Err(ApiError::bad_request("unsupported schema_version"));
        }
        // What only the daemon sees for itself. Anyone else saying it is making it up, and the
        // rest of what counts leans on it.
        if e.source == Source::Daemon
            || matches!(
                e.kind,
                EventKind::UserActive | EventKind::FocusLost | EventKind::Receipt
            )
        {
            return Err(ApiError::bad_request(
                "only Hindsight itself records presence and receipts",
            ));
        }
        if matches!(e.kind, EventKind::TestStarted | EventKind::TestInput) {
            return Err(ApiError::bad_request("only Hindsight itself records tests"));
        }
        if e.meta.input_secs.is_some() {
            return Err(ApiError::bad_request(
                "only Hindsight itself counts seconds of input",
            ));
        }
    }
    for e in &events {
        s.db.insert_event(e)?;
    }
    Ok(Json(serde_json::json!({ "accepted": events.len() })))
}

/// How far back a check-in looks for the project you were last working in.
pub const PROJECT_LOOKBACK_MIN: i64 = 30;

/// A check-in event. Answers and notes carry their text (uploaded, readable only by you);
/// a snapshot carries none.
fn checkin_event(db: &Db, kind: CheckinKind, text: &str) -> Result<Event, ApiError> {
    let hasher = db.hasher()?;
    let mut meta: EventMeta = hasher.prompt_meta(text, None);
    meta.checkin_kind = Some(kind);
    if matches!(kind, CheckinKind::Question | CheckinKind::Note) && !text.trim().is_empty() {
        meta.checkin_text = Some(text.to_string());
    }
    let now = Utc::now();
    // The desktop app has no notion of a project, so attribute the check-in to the most
    // recent one. Otherwise time earned by answering Byte would show as "Unknown project".
    let project = db.recent_project(now - Duration::minutes(PROJECT_LOOKBACK_MIN))?;
    let event = Event::new(now, Source::Desktop, EventKind::CheckinAnswered)
        .with_project(project)
        .with_meta(meta);
    event.check_text().map_err(ApiError::bad_request)?;
    Ok(event)
}

/// Answer (or skip) one of Byte's questions. A skip earns no time: it is recorded only
/// so Byte does not ask again within the same window.
async fn post_checkin(
    State(s): State<AppState>,
    Json(req): Json<CheckinRequest>,
) -> ApiResult<serde_json::Value> {
    s.db.kv_set_ms("last_asked_at", Utc::now())?;
    if req.skipped || req.answer.trim().is_empty() {
        return Ok(Json(serde_json::json!({ "recorded": false })));
    }
    let event = checkin_event(&s.db, CheckinKind::Question, &req.answer)?;
    s.db.insert_event(&event)?;
    Ok(Json(serde_json::json!({ "recorded": true })))
}

async fn post_note(
    State(s): State<AppState>,
    Json(req): Json<NoteRequest>,
) -> ApiResult<serde_json::Value> {
    if req.text.trim().is_empty() {
        return Err(ApiError::bad_request("note is empty"));
    }
    s.db.insert_event(&checkin_event(&s.db, CheckinKind::Note, &req.text)?)?;
    Ok(Json(serde_json::json!({ "recorded": true })))
}

/// How long a snapshot waits for git to describe the repo.
const SNAPSHOT_GIT_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// A manual marker that says "I am here and working". When the project's repo is known it
/// also notes the branch, commit and how many files are changed. The desktop app keeps a
/// picture of the screen next to it, which `pictures` uploads on its own: the event never
/// carries one. The app sends the full picture as the body (empty when the capture
/// failed, or from an app that predates commitments), and the event carries the
/// picture's commitment ([`pictures::commit`]).
/// Answers with the event's time (`ts`, ms), which names that picture.
async fn post_snapshot(State(s): State<AppState>, picture: Bytes) -> ApiResult<serde_json::Value> {
    let mut event = checkin_event(&s.db, CheckinKind::Snapshot, "")?;
    // Committed before the event is stored, so the commitment is in the chain from the
    // start. A salt that can't be saved costs the proof, never the snapshot.
    if pictures::committable(&picture) {
        let dir = pictures::dir(&s.cfg);
        match pictures::commit(&dir, event.ts.timestamp_millis(), event.id, &picture) {
            Ok(hash) => event.meta.evidence_hash = Some(hash),
            Err(e) => tracing::warn!("snapshot recorded without proof of its picture: {e:#}"),
        }
    }
    let root = match &event.project {
        Some(p) => s.db.repo_root(p)?,
        None => None,
    };
    if let Some(root) = root.map(std::path::PathBuf::from).filter(|r| r.is_dir()) {
        let look = tokio::task::spawn_blocking(move || {
            let (b, c) = git::head(&root);
            (b, c, git::dirty_files(&root))
        });
        // The app is waiting for the time that names the picture, so a slow repository (a huge
        // one, or on a drive that went away) costs the details, not the snapshot.
        let (branch, commit, dirty) = match tokio::time::timeout(SNAPSHOT_GIT_WAIT, look).await {
            Ok(found) => found.map_err(|e| anyhow::anyhow!(e))?,
            Err(_) => (None, None, None),
        };
        event.meta.git_branch = branch.map(|b| {
            b.chars()
                .take(hindsight_core::event::MAX_BRANCH_CHARS)
                .collect()
        });
        event.meta.commit_hash = commit;
        event.meta.files_changed = dirty;
    }
    event.check_text().map_err(ApiError::bad_request)?;
    s.db.insert_event(&event)?;
    s.history.invalidate();
    Ok(Json(serde_json::json!({
        "recorded": true,
        "ts": event.ts.timestamp_millis(),
        "committed": event.meta.evidence_hash.is_some(),
    })))
}

/// Upload one snapshot's picture and have the server verify it against its commitment,
/// whatever the upload setting. How you show a picture you kept to yourself.
async fn post_reveal(
    State(s): State<AppState>,
    Path(ts): Path<i64>,
) -> ApiResult<serde_json::Value> {
    let Some(device) = Device::load(&s.cfg) else {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "this computer isn't signed in".into(),
        ));
    };
    let client = sync::client()?;
    match pictures::reveal_now(&s.db, &s.cfg, &device, &client, ts).await {
        Ok(Ok(())) => Ok(Json(serde_json::json!({ "verified": true }))),
        Ok(Err(why)) => Err(ApiError(StatusCode::CONFLICT, why.message().into())),
        Err(e) => {
            tracing::warn!(ts, "verifying a snapshot picture failed: {e:#}");
            Err(ApiError(
                StatusCode::BAD_GATEWAY,
                "couldn't reach the Hindsight server to verify the picture".into(),
            ))
        }
    }
}

/// Stop the daemon cleanly, as Ctrl+C does. The app asks after it updated itself, when the
/// daemon still running is an older version, then starts its own.
async fn post_shutdown(State(s): State<AppState>) -> StatusCode {
    tracing::info!("asked to shut down");
    s.shutdown.notify_one();
    StatusCode::NO_CONTENT
}

async fn post_snooze(
    State(s): State<AppState>,
    Json(req): Json<SnoozeRequest>,
) -> ApiResult<serde_json::Value> {
    let minutes = i64::from(req.minutes.min(24 * 60));
    let until = Utc::now() + Duration::minutes(minutes);
    s.db.kv_set_ms("snoozed_until", until)?;
    Ok(Json(serde_json::json!({ "snoozed_until": until })))
}

async fn get_recap(State(s): State<AppState>) -> ApiResult<Recap> {
    Ok(Json(s.today.get(&s.db, &s.cfg).await?))
}

async fn get_history(State(s): State<AppState>) -> Result<Json<Arc<HistoryPayload>>, ApiError> {
    Ok(Json(s.history.get(&s.db, &s.cfg).await?))
}

async fn get_settings(State(s): State<AppState>) -> ApiResult<Settings> {
    Ok(Json(Settings::load(&s.db)?))
}

/// The agents that can write day summaries here, for the settings' list.
async fn get_summary_agents(State(s): State<AppState>) -> ApiResult<history::SummaryAgents> {
    let payload = s.history.get(&s.db, &s.cfg).await?;
    Ok(Json(history::summary_agents(&payload.days).await))
}

/// New settings: the ones that changed. Whatever isn't sent stays as it is, so saving one
/// setting never undoes another that was changed elsewhere.
#[derive(Debug, serde::Deserialize)]
struct SettingsRequest {
    /// Missing: keep it. `null`: no plan.
    #[serde(default, deserialize_with = "present")]
    plan_monthly_usd: Option<Option<f64>>,
    #[serde(default)]
    summaries: Option<bool>,
    #[serde(default)]
    upload_pictures: Option<bool>,
    /// Missing: keep it. `null`: automatic. An id: that agent.
    #[serde(default, deserialize_with = "present")]
    summary_agent: Option<Option<String>>,
}

/// A field that's there, even as `null`, so `null` and missing differ.
fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

async fn post_settings(
    State(s): State<AppState>,
    Json(req): Json<SettingsRequest>,
) -> ApiResult<Settings> {
    if req
        .plan_monthly_usd
        .flatten()
        .is_some_and(|v| !v.is_finite() || !(0.0..=10_000.0).contains(&v))
    {
        return Err(ApiError::bad_request(
            "plan price must be between 0 and 10000",
        ));
    }
    if let Some(Some(id)) = &req.summary_agent {
        if !history::SUMMARY_AGENTS.iter().any(|a| a.id == id) {
            return Err(ApiError::bad_request("unknown summary agent"));
        }
    }
    let saved = Settings::load(&s.db)?;
    Settings {
        plan_monthly_usd: req.plan_monthly_usd.unwrap_or(saved.plan_monthly_usd),
        summaries: req.summaries.unwrap_or(saved.summaries),
        upload_pictures: req.upload_pictures.unwrap_or(saved.upload_pictures),
        summary_agent: req.summary_agent.unwrap_or(saved.summary_agent),
    }
    .save(&s.db)?;
    s.history.invalidate();
    Ok(Json(Settings::load(&s.db)?))
}

// ---- account: sign in, sign out, sync now (`account`) ------------------------------------

async fn get_login(State(s): State<AppState>) -> ApiResult<account::LoginState> {
    Ok(Json(s.account.state()))
}

#[derive(Debug, Default, serde::Deserialize)]
struct LoginRequest {
    /// Open the approval page in the default browser.
    #[serde(default)]
    open_browser: bool,
}

async fn post_login(
    State(s): State<AppState>,
    body: Option<Json<LoginRequest>>,
) -> ApiResult<account::LoginState> {
    if Device::load(&s.cfg).is_some() {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "this computer is already signed in".into(),
        ));
    }
    let open_browser = body.is_some_and(|Json(b)| b.open_browser);
    match s
        .account
        .start_login(
            s.db.clone(),
            s.cfg.clone(),
            s.history.clone(),
            s.today.clone(),
            open_browser,
        )
        .await
    {
        Ok(state) => Ok(Json(state)),
        Err(e) => {
            tracing::warn!("could not start sign in: {e:#}");
            Err(ApiError(
                StatusCode::BAD_GATEWAY,
                "couldn't reach the Hindsight server to sign in".into(),
            ))
        }
    }
}

async fn post_login_open(State(s): State<AppState>) -> ApiResult<serde_json::Value> {
    Ok(Json(serde_json::json!({ "opened": s.account.open_page() })))
}

async fn post_login_cancel(State(s): State<AppState>) -> ApiResult<account::LoginState> {
    s.account.cancel_login();
    Ok(Json(s.account.state()))
}

async fn post_logout(State(s): State<AppState>) -> ApiResult<account::SignedOut> {
    Ok(Json(
        s.account
            .sign_out(&s.db, &s.cfg, &s.history, &s.today)
            .await?,
    ))
}

async fn post_sync(State(s): State<AppState>) -> ApiResult<account::Synced> {
    match s
        .account
        .sync_now(&s.db, &s.cfg, &s.history, &s.today)
        .await
    {
        Ok(Some(r)) => Ok(Json(r)),
        Ok(None) => Err(ApiError(
            StatusCode::CONFLICT,
            "this computer isn't signed in".into(),
        )),
        Err(e) => {
            tracing::warn!("sync now failed: {e:#}");
            Err(ApiError(StatusCode::BAD_GATEWAY, sync_error(&e)))
        }
    }
}

/// A sync failure in words for Settings; the details stay in the log.
fn sync_error(e: &anyhow::Error) -> String {
    let text = format!("{e:#}");
    if text.contains("contacting server") {
        "couldn't reach the Hindsight server".into()
    } else if text.contains("HTTP 401") {
        "the server no longer accepts this computer's sign in; sign out and in again".into()
    } else if text.contains("differs from the one on the server")
        || text.contains("was the local database replaced")
    {
        "this computer's history doesn't match what the server holds".into()
    } else {
        "the server didn't accept the upload; it retries every minute".into()
    }
}

/// One thing that feeds Hindsight, and whether it is working.
#[derive(Debug, serde::Serialize)]
pub struct Connection {
    pub id: &'static str,
    pub name: &'static str,
    pub detail: String,
    pub connected: bool,
    pub last_seen: Option<chrono::DateTime<Utc>>,
}

/// A tool's hook files, for one that T3 Code may also run from folders of its own.
#[derive(Debug, Default, PartialEq, Eq)]
struct HookFiles {
    /// At least one runs our hooks.
    found: bool,
    /// The ones in use that don't.
    missing: Vec<PathBuf>,
}

impl HookFiles {
    /// Looks for the hooks of `source` in each folder, in any of `files`.
    fn look(folders: impl IntoIterator<Item = PathBuf>, files: &[&str], source: &str) -> Self {
        let emit = format!("emit --source {source}");
        let mut all = Self::default();
        for dir in folders {
            let ours = files.iter().any(|f| {
                std::fs::read_to_string(dir.join(f))
                    .is_ok_and(|s| s.contains("hindsight-daemon") && s.contains(&emit))
            });
            if ours {
                all.found = true;
            } else {
                all.missing.push(dir.join(files[0]));
            }
        }
        all
    }

    fn connected(&self) -> bool {
        self.found && self.missing.is_empty()
    }

    /// `arriving` and `quiet` are for a tool that's connected, `usual` is the file in your home.
    fn detail(&self, recent: bool, arriving: &str, quiet: &str, usual: &str) -> String {
        if self.found && !self.missing.is_empty() {
            let missing: Vec<_> = self
                .missing
                .iter()
                .map(|p| p.display().to_string())
                .collect();
            return format!("Hooks not found in {}", missing.join(", "));
        }
        match (self.found, recent) {
            (_, true) => arriving.into(),
            (true, false) => quiet.into(),
            (false, false) => format!("Hooks not found in {usual}"),
        }
    }
}

/// Claude Code's settings (`$CLAUDE_CONFIG_DIR` or `~/.claude`, and T3 Code's folders).
fn claude_hooks() -> HookFiles {
    let Some(home) = crate::config::home_dir() else {
        return HookFiles::default();
    };
    let own = crate::config::env_dir("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude"));
    let own = Some(own).filter(|dir| dir.is_dir());
    HookFiles::look(
        own.into_iter()
            .chain(crate::connect::t3code::homes(&home).claude),
        &["settings.json", "settings.local.json"],
        "claude-code",
    )
}

/// Codex's `hooks.json` (`$CODEX_HOME` or `~/.codex`, and T3 Code's folders). Codex still runs
/// them only once you've trusted them (`connect` asks for that).
fn codex_hooks() -> HookFiles {
    let Some(home) = crate::config::home_dir() else {
        return HookFiles::default();
    };
    let own = crate::config::env_dir("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
    let t3 = crate::connect::t3code::homes(&home);
    // T3 Code links a shadow's when it next starts, so one without the file isn't missing it.
    let shadows = t3.codex_shadows.into_iter();
    let shadows = shadows.filter(|dir| dir.join("hooks.json").exists());
    let own = Some(own).filter(|dir| dir.is_dir());
    HookFiles::look(
        own.into_iter().chain(t3.codex).chain(shadows),
        &["hooks.json"],
        "codex",
    )
}

/// Whether Cursor's user `hooks.json` (`~/.cursor`) has our hooks.
fn cursor_hooks_installed() -> bool {
    crate::config::home_dir()
        .and_then(|h| std::fs::read_to_string(h.join(".cursor").join("hooks.json")).ok())
        .is_some_and(|s| s.contains("hindsight-daemon") && s.contains("emit --source cursor-agent"))
}

/// Whether Copilot's user hooks folder (`$COPILOT_HOME/hooks` or `~/.copilot/hooks`) has our file.
fn copilot_hooks_installed() -> bool {
    crate::config::home_dir()
        .map(|h| crate::copilot::copilot_home(&h))
        .and_then(|dir| std::fs::read_to_string(dir.join("hooks").join("hindsight.json")).ok())
        .is_some_and(|s| s.contains("hindsight-daemon") && s.contains("emit --source copilot"))
}

/// Antigravity's global `hooks.json` (`~/.gemini/config`, and T3 Code's folders). `~/.gemini`
/// alone may be Gemini CLI's.
fn antigravity_hooks() -> HookFiles {
    let Some(home) = crate::config::home_dir() else {
        return HookFiles::default();
    };
    let own = Some(home.join(".gemini"));
    let own = own.filter(|dir| crate::connect::antigravity_installed(dir, false));
    let t3 = crate::connect::t3code::homes(&home).antigravity;
    HookFiles::look(
        own.into_iter().chain(t3).map(|dir| dir.join("config")),
        &["hooks.json"],
        "antigravity-agent",
    )
}

/// Whether Gemini CLI's user `settings.json` (`$GEMINI_CLI_HOME/.gemini` or `~/.gemini`) has
/// our hooks.
fn gemini_cli_hooks_installed() -> bool {
    crate::config::env_dir("GEMINI_CLI_HOME")
        .or_else(crate::config::home_dir)
        .and_then(|home| std::fs::read_to_string(home.join(".gemini").join("settings.json")).ok())
        .is_some_and(|s| s.contains("hindsight-daemon") && s.contains("emit --source gemini-cli"))
}

/// The plugin's package name (`adapters/opencode/package.json`).
const OPENCODE_PLUGIN: &str = "opencode-hindsight";

/// OpenCode's global config directories: `$XDG_CONFIG_HOME/opencode` and `~/.config/opencode`.
fn opencode_config_dirs() -> Vec<std::path::PathBuf> {
    crate::config::env_dir("XDG_CONFIG_HOME")
        .map(|d| d.join("opencode"))
        .into_iter()
        .chain(crate::config::home_dir().map(|h| h.join(".config").join("opencode")))
        .collect()
}

/// Whether OpenCode loads our plugin: the plugin linked or copied into a global plugins
/// directory, or its package listed in a global config's `plugins`. A plugin added to a
/// single project isn't seen. Reads files: call it off the async runtime.
fn opencode_plugin_installed(dirs: &[std::path::PathBuf]) -> bool {
    dirs.iter().any(|dir| {
        let linked = std::fs::read_dir(dir.join("plugins"))
            .is_ok_and(|entries| entries.flatten().any(|e| is_our_plugin(&e.path())));
        linked
            || ["opencode.jsonc", "opencode.json"].iter().any(|f| {
                std::fs::read_to_string(dir.join(f)).is_ok_and(|s| config_lists_plugin(&s))
            })
    })
}

/// A plugins-directory entry that is this plugin: its directory (followed through a link),
/// with our `package.json`. A broken link or an unrelated file with a similar name isn't.
fn is_our_plugin(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path.join("package.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .is_some_and(|v| v.get("name").and_then(|n| n.as_str()) == Some(OPENCODE_PLUGIN))
}

/// Whether an OpenCode config (JSON with comments) lists our package under `plugins`, as a
/// name or as `{"package": ...}`. Comments and other keys that mention it don't count.
fn config_lists_plugin(text: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(text)) else {
        return false;
    };
    let Some(plugins) = v.get("plugins").and_then(|p| p.as_array()) else {
        return false;
    };
    plugins.iter().any(|p| {
        let name = p
            .as_str()
            .or_else(|| p.get("package").and_then(|n| n.as_str()))
            .unwrap_or("");
        // `opencode-hindsight`, `opencode-hindsight@0.1.0` or a path ending in it.
        let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
        base == OPENCODE_PLUGIN || base.starts_with(&format!("{OPENCODE_PLUGIN}@"))
    })
}

/// JSON with comments to JSON: drops `//` and `/* */` comments outside strings and commas
/// before a closing bracket.
pub(crate) fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let (mut in_string, mut escaped) = (false, false);
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => while chars.next_if(|&n| n != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                let mut prev = ' ';
                for n in chars.by_ref() {
                    if prev == '*' && n == '/' {
                        break;
                    }
                    prev = n;
                }
            }
            (']' | '}', _) => {
                let trimmed = out.trim_end().len();
                if out[..trimmed].ends_with(',') {
                    out.truncate(trimmed - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

async fn get_connections(State(s): State<AppState>) -> ApiResult<Vec<Connection>> {
    let recent =
        |t: Option<chrono::DateTime<Utc>>| t.is_some_and(|t| Utc::now() - t < Duration::days(7));
    let cc_seen = s.db.last_event_ts(
        &["prompt_submitted", "tool_used"],
        Some(&Source::ClaudeCode),
    )?;
    let claude_hooks = claude_hooks();
    let oc_seen = s.db.last_event_ts(
        &["prompt_submitted", "tool_used"],
        Some(&Source::opencode()),
    )?;
    let zed_seen = s.db.last_event_ts(
        &["prompt_submitted", "tool_used"],
        Some(&Source::zed_agent()),
    )?;
    let codex_seen =
        s.db.last_event_ts(&["prompt_submitted", "tool_used"], Some(&Source::codex()))?;
    let codex_hooks = codex_hooks();
    let cursor_seen = s.db.last_event_ts(
        &["prompt_submitted", "tool_used"],
        Some(&Source::cursor_agent()),
    )?;
    let cursor_hooks = cursor_hooks_installed();
    let copilot_seen =
        s.db.last_event_ts(&["prompt_submitted", "tool_used"], Some(&Source::copilot()))?;
    let copilot_hooks = copilot_hooks_installed();
    let antigravity_seen = s.db.last_event_ts(
        &["prompt_submitted", "tool_used"],
        Some(&Source::antigravity_agent()),
    )?;
    let antigravity_hooks = antigravity_hooks();
    let gemini_cli_seen = s.db.last_event_ts(
        &["prompt_submitted", "tool_used"],
        Some(&Source::gemini_cli()),
    )?;
    let gemini_cli_hooks = gemini_cli_hooks_installed();
    // From the Hindsight extension.
    let editor_seen =
        s.db.last_event_ts(&["editor_activity", "diff_reviewed"], Some(&Source::Editor))?;
    let commit_seen = s.db.last_event_ts(&["commit"], None)?;
    let browser_seen = s.db.kv_get_ms(crate::site::SEEN_KEY)?;

    let repos = s.db.repos()?;
    let (states, oc_plugin, zed_threads, editors, tools) = tokio::task::spawn_blocking(move || {
        let states = repos
            .iter()
            .map(|(_, root)| git::hook_state(std::path::Path::new(root)))
            .collect::<Vec<_>>();
        let zed_threads = crate::zed_agent::threads_dbs().iter().any(|p| p.exists());
        let home = crate::config::home_dir();
        let editors = home
            .as_deref()
            .map(crate::connect::editor_extensions)
            .unwrap_or_default();
        let tools = home
            .as_deref()
            .map(crate::connect::tool_states)
            .unwrap_or_default();
        (
            states,
            opencode_plugin_installed(&opencode_config_dirs()),
            zed_threads,
            editors,
            tools,
        )
    })
    .await
    .map_err(|e| anyhow::anyhow!(e))?;
    let installed = states
        .iter()
        .filter(|st| **st == git::HookState::Installed)
        .count();
    let foreign = states
        .iter()
        .filter(|st| **st == git::HookState::Foreign)
        .count();
    let settings = Settings::load(&s.db)?;
    let writer = if settings.summaries {
        let payload = s.history.get(&s.db, &s.cfg).await.ok();
        let days = payload.as_ref().map_or(&[][..], |p| p.days.as_slice());
        Some(history::summary_writer(&settings, days).await)
    } else {
        None
    };

    let mut list = vec![
        Connection {
            id: "claude_code",
            name: "Claude Code",
            detail: claude_hooks.detail(
                recent(cc_seen),
                "Hooks installed, prompts arriving",
                "Hooks installed, nothing this week",
                "~/.claude/settings.json",
            ),
            connected: claude_hooks.connected() || recent(cc_seen),
            last_seen: cc_seen,
        },
        Connection {
            id: "opencode",
            name: "OpenCode",
            detail: match (oc_plugin, recent(oc_seen)) {
                (_, true) => "Prompts and tool use arriving".into(),
                (true, false) => "Plugin installed, nothing this week".into(),
                (false, _) => "Plugin not found in ~/.config/opencode".into(),
            },
            connected: oc_plugin || recent(oc_seen),
            last_seen: oc_seen,
        },
        Connection {
            id: "codex",
            name: "Codex",
            detail: codex_hooks.detail(
                recent(codex_seen),
                "Prompts and tool use arriving",
                "Hooks installed, nothing this week. Trust them in Codex: Settings > Hooks, or /hooks",
                "~/.codex/hooks.json",
            ),
            connected: codex_hooks.connected() || recent(codex_seen),
            last_seen: codex_seen,
        },
        Connection {
            id: "cursor_agent",
            name: "Cursor agent",
            detail: match (cursor_hooks, recent(cursor_seen)) {
                (_, true) => "Prompts and tool use arriving".into(),
                (true, false) => "Hooks installed, nothing this week".into(),
                (false, _) => "Hooks not found in ~/.cursor/hooks.json".into(),
            },
            connected: cursor_hooks || recent(cursor_seen),
            last_seen: cursor_seen,
        },
        Connection {
            id: "copilot",
            name: "Copilot",
            detail: match (copilot_hooks, recent(copilot_seen)) {
                (_, true) => "Prompts and tool use arriving".into(),
                (true, false) => "Hooks installed, nothing this week".into(),
                (false, _) => "Hooks not found in ~/.copilot/hooks".into(),
            },
            connected: copilot_hooks || recent(copilot_seen),
            last_seen: copilot_seen,
        },
        Connection {
            id: "antigravity_agent",
            name: "Antigravity agent",
            detail: antigravity_hooks.detail(
                recent(antigravity_seen),
                "Prompts and tool use arriving",
                "Hooks installed, nothing this week",
                "~/.gemini/config/hooks.json",
            ),
            connected: antigravity_hooks.connected() || recent(antigravity_seen),
            last_seen: antigravity_seen,
        },
        Connection {
            id: "gemini_cli",
            name: "Gemini CLI",
            detail: match (gemini_cli_hooks, recent(gemini_cli_seen)) {
                (_, true) => "Prompts and tool use arriving".into(),
                (true, false) => "Hooks installed, nothing this week".into(),
                (false, _) => "Hooks not found in ~/.gemini/settings.json".into(),
            },
            connected: gemini_cli_hooks || recent(gemini_cli_seen),
            last_seen: gemini_cli_seen,
        },
        Connection {
            id: "zed_agent",
            name: "Zed agent",
            detail: match (zed_threads, recent(zed_seen)) {
                (_, true) => "Prompts and tool use arriving".into(),
                (true, false) => "Reading Zed's agent threads, nothing this week".into(),
                (false, _) => "No agent threads from Zed yet".into(),
            },
            connected: zed_threads || recent(zed_seen),
            last_seen: zed_seen,
        },
        Connection {
            id: "editor",
            name: "Editor plugin",
            detail: if recent(editor_seen) {
                "Editor activity arriving".into()
            } else {
                "Install the Hindsight extension for VS Code".into()
            },
            connected: recent(editor_seen),
            last_seen: editor_seen,
        },
        Connection {
            id: "browser",
            name: "Browser extension",
            detail: if recent(browser_seen) {
                "Sees when you test a site on this computer".into()
            } else {
                "Add it to your browser to count testing sites on localhost".into()
            },
            connected: recent(browser_seen),
            last_seen: browser_seen,
        },
        Connection {
            id: "git",
            name: "Git commits",
            detail: if states.is_empty() {
                "Installed in each repo the agent works in".into()
            } else if foreign > 0 {
                format!(
                    "Hook in {installed} of {} repos ({foreign} have their own hook)",
                    states.len()
                )
            } else {
                format!("Hook in {installed} of {} repos", states.len())
            },
            connected: installed > 0,
            last_seen: commit_seen,
        },
        Connection {
            id: "summaries",
            name: "Day summaries",
            detail: match writer {
                None => "Turned off".into(),
                Some(Ok(agent)) => format!("Written by your {} each morning", agent.name),
                Some(Err(Some(name))) => format!("{name} isn't installed on this computer"),
                Some(Err(None)) => "Needs an agent's CLI, like Claude Code or Codex".into(),
            },
            connected: matches!(writer, Some(Ok(_))),
            last_seen: None,
        },
    ];
    // The editors that run the extension, each on its own: an editor that isn't on this
    // computer is left out.
    for (id, name, state) in editors {
        let connected = match state {
            crate::connect::EditorExtension::NoEditor => continue,
            crate::connect::EditorExtension::Missing => false,
            crate::connect::EditorExtension::Installed => true,
        };
        list.push(Connection {
            id,
            name,
            detail: if connected {
                "Hindsight's extension is installed".into()
            } else {
                "Hindsight's extension isn't installed yet".into()
            },
            connected,
            last_seen: editor_seen,
        });
    }
    // The other agents and editors, also only when they're on this computer.
    for tool in tools {
        let last_seen = if tool.editor {
            editor_seen
        } else {
            let source = Source::Other(tool.id.replace('_', "-"));
            s.db.last_event_ts(&["prompt_submitted", "tool_used"], Some(&source))?
        };
        let arriving = !tool.editor && recent(last_seen);
        list.push(Connection {
            id: tool.id,
            name: tool.name,
            detail: match (tool.connected, arriving) {
                (_, true) => "Prompts and tool use arriving".into(),
                (true, false) if tool.editor => "Hindsight's plugin is installed".into(),
                (true, false) => "Connected, nothing this week".into(),
                (false, _) => "Hindsight isn't connected yet".into(),
            },
            connected: tool.connected || arriving,
            last_seen,
        });
    }
    Ok(Json(list))
}

/// What Byte's decisions depend on, from the last hour's events (`recent`).
fn byte_context(db: &Db, now: DateTime<Utc>, recent: &[Event]) -> anyhow::Result<byte::Context> {
    // Ask before time stops counting for lack of a contribution.
    let window = crate::sync::rules(db)
        .contribution_within
        .unwrap_or_else(byte::ask_window);
    Ok(byte::Context {
        now,
        credit: byte::credit(recent, window),
        run_active: byte::run_active(recent, now, byte::ask_window()),
        snoozed_until: db.kv_get_ms("snoozed_until")?,
        last_asked: db.kv_get_ms("last_asked_at")?,
    })
}

/// Whether the question the app got from [`byte_next`] is still worth showing.
async fn byte_waiting(State(s): State<AppState>) -> ApiResult<ByteWaitingResponse> {
    let now = Utc::now();
    let recent = s.db.events_since(now - Duration::hours(1))?;
    let waiting = byte::still_waiting(&byte_context(&s.db, now, &recent)?);
    Ok(Json(ByteWaitingResponse { waiting }))
}

async fn byte_next(State(s): State<AppState>) -> ApiResult<ByteNextResponse> {
    let now = Utc::now();
    let recent = s.db.events_since(now - Duration::hours(1))?;
    let ctx = byte_context(&s.db, now, &recent)?;
    if !byte::should_ask(&ctx) {
        return Ok(Json(ByteNextResponse { question: None }));
    }

    let counter: u64 =
        s.db.kv_get("question_counter")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
    s.db.kv_set("question_counter", &(counter + 1).to_string())?;
    s.db.kv_set_ms("last_asked_at", now)?;
    let doing = byte::activity(&recent, ctx.credit.map(|c| c.last));
    let (text, mood) = byte::pick_question(counter, doing);
    let project = recent.iter().rev().find_map(|e| e.project.clone());
    Ok(Json(ByteNextResponse {
        question: Some(ByteQuestion {
            id: Uuid::now_v7(),
            text: text.to_string(),
            mood: mood.to_string(),
            project,
        }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn app() -> Router {
        app_with_db().0
    }

    fn app_with_db() -> (Router, Db) {
        let cfg = Config {
            data_dir: std::env::temp_dir(),
            port: 0,
            server_url: "http://localhost".into(),
        };
        let db = Db::open_in_memory().unwrap();
        let router = router(AppState {
            db: db.clone(),
            token: Arc::from(TOKEN),
            cfg: Arc::new(cfg),
            started: Instant::now(),
            today: Arc::new(recap::Today::new().unwrap()),
            history: Arc::new(history::History::new().unwrap()),
            account: Arc::new(account::Account::new().unwrap()),
            shutdown: Default::default(),
            site: Default::default(),
            preview: Default::default(),
        });
        (router, db)
    }

    #[test]
    fn an_answer_to_byte_is_hashed_the_way_a_prompt_is() {
        // The server tells a repeated answer by its hash, as it does a repeated prompt: the
        // same keyed hash a prompt of the same text gets, never the text itself in its place.
        let db = Db::open_in_memory().unwrap();
        let checkin = |kind, text| {
            checkin_event(&db, kind, text).unwrap_or_else(|_| panic!("{text:?} was refused"))
        };
        let answer = checkin(CheckinKind::Question, "fixing the login test");
        let again = checkin(CheckinKind::Question, "fixing the login test");
        let note = checkin(CheckinKind::Note, "something else entirely");
        let prompt = db
            .hasher()
            .unwrap()
            .prompt_meta("fixing the login test", None);
        let hash = answer
            .meta
            .content_hash
            .clone()
            .expect("answers carry a hash");
        assert_eq!(Some(&hash), prompt.content_hash.as_ref());
        assert_eq!(again.meta.content_hash, Some(hash.clone()));
        assert_ne!(note.meta.content_hash, Some(hash.clone()));
        assert!(!hash.contains("login"), "{hash}");
    }

    fn req(method: &str, uri: &str, auth: Option<&str>, body: &str) -> Request<Body> {
        let mut b = Request::builder().method(method).uri(uri);
        if let Some(a) = auth {
            b = b.header(header::AUTHORIZATION, a);
        }
        b.header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    #[test]
    fn auth_accepts_only_the_bearer_token() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine;
        assert!(check_auth(&format!("Bearer {TOKEN}"), TOKEN));
        assert!(!check_auth("Bearer nope", TOKEN));
        // The right token the way WakaTime plugins sent it is refused: they're not
        // supported any more.
        assert!(!check_auth(
            &format!("Basic {}", STANDARD.encode(TOKEN)),
            TOKEN
        ));
        assert!(!check_auth("", TOKEN));
    }

    /// Settings' account routes, against a server nobody answers on.
    #[tokio::test]
    async fn sign_out_forgets_the_device_even_offline() {
        let dir = std::env::temp_dir().join(format!("hindsight-test-signout-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = Config {
            data_dir: dir.clone(),
            port: 0,
            server_url: "http://127.0.0.1:9".into(),
        };
        Device {
            server_url: cfg.server_url.clone(),
            api_key: "hsd_test".into(),
            device_id: Uuid::now_v7(),
            username: "orpheus".into(),
            slack_id: None,
        }
        .save(&cfg)
        .unwrap();
        let app = router(AppState {
            db: Db::open_in_memory().unwrap(),
            token: Arc::from(TOKEN),
            cfg: Arc::new(cfg.clone()),
            started: Instant::now(),
            today: Arc::new(recap::Today::new().unwrap()),
            history: Arc::new(history::History::new().unwrap()),
            account: Arc::new(account::Account::new().unwrap()),
            shutdown: Default::default(),
            site: Default::default(),
            preview: Default::default(),
        });
        let bearer = format!("Bearer {TOKEN}");
        let call =
            |method: &str, uri: &str| app.clone().oneshot(req(method, uri, Some(&bearer), "{}"));
        let json = |r: Response| async move {
            let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
                .await
                .unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        };

        let r = call("GET", "/v1/login").await.unwrap();
        assert_eq!(json(r).await["state"], "idle");
        let r = call("POST", "/v1/login").await.unwrap();
        assert_eq!(r.status(), StatusCode::CONFLICT, "already signed in");

        let r = call("POST", "/v1/sync").await.unwrap();
        assert_eq!(r.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(
            json(r).await["error"],
            "couldn't reach the Hindsight server"
        );

        let r = call("POST", "/v1/logout").await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let out = json(r).await;
        assert_eq!(out["synced"], false);
        assert_eq!(out["revoked"], false);
        assert!(Device::load(&cfg).is_none(), "the device file is gone");

        let r = call("POST", "/v1/sync").await.unwrap();
        assert_eq!(r.status(), StatusCode::CONFLICT, "nothing to sync as");
        let r = call("POST", "/v1/logout").await.unwrap();
        assert_eq!(r.status(), StatusCode::OK, "signing out twice is fine");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn rejects_missing_or_wrong_token() {
        let r = app()
            .oneshot(req("GET", "/v1/status", None, ""))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        let r = app()
            .oneshot(req("GET", "/v1/status", Some("Bearer wrong"), ""))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn status_works_with_token() {
        let r = app()
            .oneshot(req(
                "GET",
                "/v1/status",
                Some(&format!("Bearer {TOKEN}")),
                "",
            ))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn wakatime_heartbeats_are_not_taken() {
        // Even with the right token, the old heartbeat routes are gone.
        let auth = format!("Bearer {TOKEN}");
        for path in [
            "/api/v1/users/current/heartbeats",
            "/api/v1/users/current/heartbeats.bulk",
        ] {
            let r = app()
                .oneshot(req("POST", path, Some(&auth), "{}"))
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[tokio::test]
    async fn checkin_creates_event_but_skip_does_not() {
        let app = app();
        let auth = format!("Bearer {TOKEN}");
        let r = app
            .clone()
            .oneshot(req(
                "POST",
                "/v1/checkins",
                Some(&auth),
                r#"{"skipped":true,"question_id":null}"#,
            ))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let r = app
            .clone()
            .oneshot(req(
                "POST",
                "/v1/checkins",
                Some(&auth),
                r#"{"skipped":false,"question_id":null,"answer":"shipping the parser"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let r = app
            .oneshot(req("GET", "/v1/recap/today", Some(&auth), ""))
            .await
            .unwrap();
        let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        let recap: Recap = serde_json::from_slice(&body).unwrap();
        assert_eq!(recap.checkins, 1);
    }

    #[tokio::test]
    async fn events_endpoint_rejects_content_fields() {
        let app = app();
        let auth = format!("Bearer {TOKEN}");
        let bad = r#"[{"schema_version":1,"id":"0191a2b3-0000-7000-8000-000000000000","ts":1,
            "source":"claude_code","kind":"tool_used","meta":{"prompt":"leak"}}]"#;
        let r = app
            .oneshot(req("POST", "/v1/events", Some(&auth), bad))
            .await
            .unwrap();
        assert!(r.status().is_client_error());
    }

    #[tokio::test]
    async fn note_and_snooze() {
        let app = app();
        let auth = format!("Bearer {TOKEN}");
        let r = app
            .clone()
            .oneshot(req("POST", "/v1/notes", Some(&auth), r#"{"text":"  "}"#))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        let r = app
            .oneshot(req("POST", "/v1/snooze", Some(&auth), r#"{"minutes":30}"#))
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }
}

#[cfg(test)]
pub(crate) mod project_attribution_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    pub(crate) fn state() -> AppState {
        AppState {
            db: Db::open_in_memory().unwrap(),
            token: Arc::from(TOKEN),
            cfg: Arc::new(Config {
                data_dir: std::env::temp_dir(),
                port: 0,
                server_url: "http://localhost".into(),
            }),
            started: Instant::now(),
            today: Arc::new(recap::Today::new().unwrap()),
            history: Arc::new(history::History::new().unwrap()),
            account: Arc::new(account::Account::new().unwrap()),
            shutdown: Default::default(),
            site: Default::default(),
            preview: Default::default(),
        }
    }

    async fn post(state: &AppState, uri: &str, body: &str) -> StatusCode {
        let req = Request::builder()
            .method("POST")
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        router(state.clone()).oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn shutdown_tells_run_to_stop() {
        let s = state();
        assert_eq!(post(&s, "/v1/shutdown", "{}").await, StatusCode::NO_CONTENT);
        // The request is kept for `run` even though nothing was waiting for it yet.
        tokio::time::timeout(std::time::Duration::from_secs(1), s.shutdown.notified())
            .await
            .expect("run is told to stop");
    }

    fn checkin_projects(db: &Db) -> Vec<Option<String>> {
        db.events_since(Utc::now() - Duration::hours(1))
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == EventKind::CheckinAnswered)
            .map(|e| e.project)
            .collect()
    }

    #[tokio::test]
    async fn byte_stops_waiting_once_you_prompt_or_the_agent_finishes() {
        async fn waiting(s: &AppState) -> bool {
            let req = Request::builder()
                .uri("/v1/byte/waiting")
                .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
                .body(Body::empty())
                .unwrap();
            let r = router(s.clone()).oneshot(req).await.unwrap();
            assert_eq!(r.status(), StatusCode::OK);
            let body = axum::body::to_bytes(r.into_body(), usize::MAX).await;
            let answer: ByteWaitingResponse = serde_json::from_slice(&body.unwrap()).unwrap();
            answer.waiting
        }
        let ago = |secs: i64, kind: EventKind| {
            Event::new(
                Utc::now() - Duration::seconds(secs),
                Source::ClaudeCode,
                kind,
            )
        };
        // Prompted 4 minutes ago, asked 1 minute ago, and the agent is still at it.
        let asked = || {
            let s = state();
            for kind in [EventKind::PromptSubmitted, EventKind::AgentRunStarted] {
                s.db.insert_event(&ago(240, kind)).unwrap();
            }
            let at = Utc::now() - Duration::seconds(60);
            s.db.kv_set_ms("last_asked_at", at).unwrap();
            s
        };

        let s = asked();
        assert!(waiting(&s).await);
        s.db.insert_event(&ago(5, EventKind::PromptSubmitted))
            .unwrap();
        assert!(!waiting(&s).await);

        let s = asked();
        s.db.insert_event(&ago(5, EventKind::AgentRunFinished))
            .unwrap();
        assert!(!waiting(&s).await);
    }

    #[tokio::test]
    async fn byte_answers_and_notes_keep_their_text_and_snapshots_have_none() {
        let s = state();
        let answer = r#"{"question_id":null,"skipped":false,"answer":"fixing sync"}"#;
        assert_eq!(post(&s, "/v1/checkins", answer).await, StatusCode::OK);
        assert_eq!(
            post(&s, "/v1/notes", r#"{"text":"tired"}"#).await,
            StatusCode::OK
        );
        assert_eq!(post(&s, "/v1/snapshot", "{}").await, StatusCode::OK);

        let texts: Vec<Option<String>> =
            s.db.events_since(Utc::now() - Duration::hours(1))
                .unwrap()
                .into_iter()
                .map(|e| e.meta.checkin_text)
                .collect();
        assert_eq!(
            texts,
            vec![Some("fixing sync".into()), Some("tired".into()), None]
        );
    }

    #[tokio::test]
    async fn a_snapshot_commits_to_the_picture_the_app_sends_and_keeps_its_salt() {
        let dir = std::env::temp_dir().join(format!("hindsight-test-evidence-{}", Uuid::now_v7()));
        let mut s = state();
        s.cfg = Arc::new(Config {
            data_dir: dir.clone(),
            port: 0,
            server_url: "http://localhost".into(),
        });
        let picture = b"\xFF\xD8\xFF\xE0 the screen".to_vec();
        let req = Request::builder()
            .method("POST")
            .uri("/v1/snapshot")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(header::CONTENT_TYPE, "image/jpeg")
            .body(Body::from(picture.clone()))
            .unwrap();
        let r = router(s.clone()).oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(r.into_body(), usize::MAX)
            .await
            .unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(answer["committed"], true);

        let events = s.db.events_since(Utc::now() - Duration::hours(1)).unwrap();
        let [e] = events.as_slice() else {
            panic!("one snapshot, got {events:?}")
        };
        assert_eq!(answer["ts"], e.ts.timestamp_millis());
        let kept = pictures::evidence(&pictures::dir(&s.cfg), e.ts.timestamp_millis())
            .expect("the salt is kept beside where the picture goes");
        assert_eq!(kept.event_id, e.id);
        let salt = hindsight_core::evidence::parse_salt(&kept.salt).unwrap();
        let hash = e.meta.evidence_hash.as_deref().unwrap();
        assert!(hindsight_core::evidence::verify(hash, &salt, &picture));
        // The event carries the hash, never the salt.
        assert!(!serde_json::to_string(e).unwrap().contains(&kept.salt));

        // A failed capture, or an app that predates commitments, sends no picture.
        assert_eq!(post(&s, "/v1/snapshot", "{}").await, StatusCode::OK);
        let events = s.db.events_since(Utc::now() - Duration::hours(1)).unwrap();
        assert_eq!(events.len(), 2);
        assert!(events.iter().any(|e| e.meta.evidence_hash.is_none()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn saving_settings_from_an_older_app_leaves_picture_uploads_off() {
        let s = state();
        let off = r#"{"plan_monthly_usd":null,"summaries":true,"upload_pictures":false}"#;
        assert_eq!(post(&s, "/v1/settings", off).await, StatusCode::OK);
        // An app without the setting saves its own two and nothing else.
        let old_app = r#"{"plan_monthly_usd":20,"summaries":false}"#;
        assert_eq!(post(&s, "/v1/settings", old_app).await, StatusCode::OK);
        let saved = Settings::load(&s.db).unwrap();
        assert_eq!(saved.plan_monthly_usd, Some(20.0));
        assert!(!saved.upload_pictures);
    }

    #[tokio::test]
    async fn the_summary_agent_is_kept_until_the_app_says_otherwise() {
        let s = state();
        let codex = r#"{"plan_monthly_usd":null,"summaries":true,"summary_agent":"codex"}"#;
        assert_eq!(post(&s, "/v1/settings", codex).await, StatusCode::OK);
        let old_app = r#"{"plan_monthly_usd":null,"summaries":true}"#;
        assert_eq!(post(&s, "/v1/settings", old_app).await, StatusCode::OK);
        assert_eq!(
            Settings::load(&s.db).unwrap().summary_agent.as_deref(),
            Some("codex")
        );
        let automatic = r#"{"plan_monthly_usd":null,"summaries":true,"summary_agent":null}"#;
        assert_eq!(post(&s, "/v1/settings", automatic).await, StatusCode::OK);
        assert_eq!(Settings::load(&s.db).unwrap().summary_agent, None);
        let unknown = r#"{"plan_monthly_usd":null,"summaries":true,"summary_agent":"copilot"}"#;
        assert_eq!(
            post(&s, "/v1/settings", unknown).await,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn saving_one_setting_keeps_the_others() {
        let s = state();
        let all = r#"{"plan_monthly_usd":20,"summaries":false,"upload_pictures":false}"#;
        assert_eq!(post(&s, "/v1/settings", all).await, StatusCode::OK);
        let one = r#"{"upload_pictures":true}"#;
        assert_eq!(post(&s, "/v1/settings", one).await, StatusCode::OK);
        let saved = Settings::load(&s.db).unwrap();
        assert_eq!(saved.plan_monthly_usd, Some(20.0));
        assert!(!saved.summaries && saved.upload_pictures);
        let none = r#"{"plan_monthly_usd":null}"#;
        assert_eq!(post(&s, "/v1/settings", none).await, StatusCode::OK);
        assert_eq!(Settings::load(&s.db).unwrap().plan_monthly_usd, None);
    }

    #[tokio::test]
    async fn only_hindsight_says_you_were_there() {
        let s = state();
        let mut receipt = Event::new(Utc::now(), Source::Git, EventKind::Receipt);
        receipt.meta.receipt = Some(format!("1795000000000.{}", "a".repeat(64)));
        let mut newer = Event::new(Utc::now(), Source::Editor, EventKind::EditorActivity);
        newer.schema_version += 1;
        for e in [
            Event::new(Utc::now(), Source::Daemon, EventKind::UserActive),
            Event::new(Utc::now(), Source::ClaudeCode, EventKind::UserActive),
            Event::new(Utc::now(), Source::Editor, EventKind::FocusLost),
            Event::new(Utc::now(), Source::Daemon, EventKind::ToolUsed),
            receipt,
            newer,
        ] {
            let body = serde_json::to_string(&vec![&e]).unwrap();
            let st = post(&s, "/v1/events", &body).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{e:?}");
        }
        assert_eq!(s.db.event_count().unwrap(), 0);
        let edit = Event::new(Utc::now(), Source::Editor, EventKind::EditorActivity);
        let body = serde_json::to_string(&vec![edit]).unwrap();
        assert_eq!(post(&s, "/v1/events", &body).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn showing_a_picture_needs_a_signed_in_computer() {
        let s = state();
        assert_eq!(
            post(&s, "/v1/snapshots/1764000000000/reveal", "{}").await,
            StatusCode::CONFLICT
        );
    }

    #[tokio::test]
    async fn overlong_notes_are_refused() {
        let s = state();
        let body = serde_json::json!({ "text": "x".repeat(4_001) }).to_string();
        assert_eq!(post(&s, "/v1/notes", &body).await, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn external_events_cannot_carry_text() {
        let s = state();
        let mut e = Event::new(Utc::now(), Source::ClaudeCode, EventKind::PromptSubmitted);
        e.meta.checkin_text = Some("my secret prompt".into());
        let body = serde_json::to_string(&vec![e]).unwrap();
        assert_eq!(post(&s, "/v1/events", &body).await, StatusCode::BAD_REQUEST);
        assert_eq!(s.db.event_count().unwrap(), 0);
    }

    #[tokio::test]
    async fn external_events_cannot_say_how_long_you_typed() {
        let s = state();
        for (source, kind) in [
            (Source::ClaudeCode, EventKind::PromptSubmitted),
            (Source::Daemon, EventKind::UserActive),
        ] {
            let mut e = Event::new(Utc::now(), source, kind);
            e.meta.input_secs = Some(15);
            let body = serde_json::to_string(&vec![e]).unwrap();
            assert_eq!(post(&s, "/v1/events", &body).await, StatusCode::BAD_REQUEST);
        }
        assert_eq!(s.db.event_count().unwrap(), 0);
    }

    #[tokio::test]
    async fn checkins_inherit_the_most_recent_project() {
        let s = state();
        // Earlier activity in some project...
        let tool = Event::new(
            Utc::now() - Duration::minutes(3),
            Source::ClaudeCode,
            EventKind::ToolUsed,
        )
        .with_project(Some("my-project".into()));
        s.db.insert_event(&tool).unwrap();

        // ...a note and a snapshot taken from the tray afterwards.
        assert_eq!(
            post(&s, "/v1/notes", r#"{"text":"thinking"}"#).await,
            StatusCode::OK
        );
        assert_eq!(post(&s, "/v1/snapshot", "{}").await, StatusCode::OK);

        assert_eq!(
            checkin_projects(&s.db),
            vec![
                Some("my-project".to_string()),
                Some("my-project".to_string())
            ]
        );
    }

    #[tokio::test]
    async fn checkins_stay_unattributed_without_recent_activity() {
        let s = state();
        // Activity from long ago must not be picked up.
        let old = Event::new(
            Utc::now() - Duration::hours(3),
            Source::ClaudeCode,
            EventKind::ToolUsed,
        )
        .with_project(Some("stale".into()));
        s.db.insert_event(&old).unwrap();
        assert_eq!(post(&s, "/v1/snapshot", "{}").await, StatusCode::OK);
        assert_eq!(checkin_projects(&s.db), vec![None]);
    }

    #[test]
    fn an_opencode_config_lists_the_plugin_only_under_plugins() {
        let listed = r#"{
            // our plugin
            "plugins": ["other", "opencode-hindsight",],
        }"#;
        assert!(config_lists_plugin(listed));
        assert!(config_lists_plugin(
            r#"{"plugins": [{"package": "opencode-hindsight@0.1.0", "options": {}}]}"#
        ));
        assert!(config_lists_plugin(
            r#"{"plugins": ["/home/me/Hindsight/adapters/opencode-hindsight"]}"#
        ));
        // Mentions that don't load it.
        for text in [
            r#"{ /* opencode-hindsight */ "plugins": [] }"#,
            r#"{"mcp": {"hindsight": {"url": "http://x"}}, "plugins": ["opencode-hindsightish"]}"#,
            r#"{"plugins": ["-opencode-hindsight-off"], "x": "// opencode-hindsight"}"#,
            "not json",
        ] {
            assert!(!config_lists_plugin(text), "{text}");
        }
        // A `//` inside a string isn't a comment.
        assert_eq!(
            strip_jsonc(r#"{"u": "http://a/*b*/", "v": "\"//\""} // c"#).trim(),
            r#"{"u": "http://a/*b*/", "v": "\"//\""}"#
        );
    }

    #[test]
    fn the_opencode_plugin_is_found_by_its_package_not_its_name() {
        let dir = std::env::temp_dir().join(format!("hindsight-oc-{}", Uuid::now_v7()));
        let plugins = dir.join("plugins");
        std::fs::create_dir_all(plugins.join("hindsight")).unwrap();
        // A folder named like it, without our package, isn't the plugin.
        assert!(!opencode_plugin_installed(std::slice::from_ref(&dir)));
        std::fs::write(
            plugins.join("hindsight").join("package.json"),
            r#"{"name": "opencode-hindsight"}"#,
        )
        .unwrap();
        assert!(opencode_plugin_installed(std::slice::from_ref(&dir)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_without_hooks_is_named_even_when_another_has_them() {
        let dir = std::env::temp_dir().join(format!("hindsight-hooks-{}", uuid::Uuid::now_v7()));
        let (own, t3) = (dir.join("own"), dir.join("t3"));
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&t3).unwrap();
        let look = || HookFiles::look([own.clone(), t3.clone()], &["hooks.json"], "codex");
        let detail = |recent| look().detail(recent, "arriving", "quiet", "~/usual");

        assert!(!look().connected());
        assert_eq!(detail(false), "Hooks not found in ~/usual");
        // A plugin or a project's hooks may bring them in.
        assert_eq!(detail(true), "arriving");

        let ours = r#"{"command": "hindsight-daemon emit --source codex"}"#;
        std::fs::write(t3.join("hooks.json"), ours).unwrap();
        let missing = format!("Hooks not found in {}", own.join("hooks.json").display());
        assert!(!look().connected());
        assert_eq!(detail(false), missing);
        assert_eq!(detail(true), missing);

        std::fs::write(own.join("hooks.json"), ours).unwrap();
        assert!(look().connected());
        assert_eq!(detail(false), "quiet");
        assert_eq!(detail(true), "arriving");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
