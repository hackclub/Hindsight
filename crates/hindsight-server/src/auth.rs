//! Hack Club Auth (OAuth 2.0 / OIDC) login, browser sessions and device API-key auth.
//!
//! Endpoints and claims come from `https://auth.hackclub.com/.well-known/openid-configuration`:
//! `/oauth/authorize`, `/oauth/token`, `/oauth/userinfo`. The stable user id is the `sub`
//! claim (e.g. `ident!abc123`); there is no username claim, so we derive one: from the Slack
//! display name people know each other by on Hack Club's Slack, else from `nickname`.

use std::collections::HashMap;
use std::convert::Infallible;

use axum::extract::{FromRef, FromRequestParts, Query, State};
use axum::http::header::{AUTHORIZATION, USER_AGENT};
use axum::http::request::Parts;
use axum::response::Redirect;
use axum_extra::extract::cookie::{Cookie, Key, PrivateCookieJar, SameSite};
use hindsight_core::api::{app_version, app_version_from_user_agent, APP_VERSION_HEADER};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// Scopes requested from Hack Club Auth. `openid` is required to receive `sub`.
/// `email` lets Hack Club reviewers find the account by its address (see `migrations/0013`).
pub const SCOPES: &str = "openid profile email slack_id verification_status";

const SESSION_COOKIE: &str = "hs_session";
const STATE_COOKIE: &str = "hs_oauth_state";
const RETURN_COOKIE: &str = "hs_return_to";

// ---- small helpers -------------------------------------------------------------------

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::fill(&mut buf[..]);
    hex::encode(buf)
}

/// blake3 of a secret token, as stored in the database.
pub fn hash_token(token: &str) -> Vec<u8> {
    blake3::hash(token.as_bytes()).as_bytes().to_vec()
}

fn cookie(
    name: &'static str,
    value: String,
    secure: bool,
    max_age: time::Duration,
) -> Cookie<'static> {
    Cookie::build((name, value))
        .path("/")
        .http_only(true)
        .secure(secure)
        .same_site(SameSite::Lax)
        .max_age(max_age)
        .build()
}

/// Only allow same-site relative redirects. Long enough for an OAuth authorize request.
/// Browsers drop tabs and newlines from an address, so `/<tab>/evil.com` is `//evil.com`.
pub fn safe_return_to(s: &str) -> String {
    if s.starts_with('/')
        && !s.starts_with("//")
        && !s.contains('\\')
        && !s.chars().any(char::is_control)
        && s.len() < 2048
    {
        s.to_string()
    } else {
        "/".to_string()
    }
}

/// Names the site uses for itself or its pages, never given to or picked by anyone.
pub const RESERVED_USERNAMES: &[&str] = &[
    "current",
    "me",
    "admin",
    "api",
    "root",
    "hindsight",
    "byte",
    "settings",
    "dashboard",
    "today",
    "projects",
    "leaderboard",
    "recaps",
    "snapshots",
    "auth",
    "device",
    "login",
    "logout",
    "health",
    "ws",
];

/// Lowercase `[a-z0-9_-]`: an underscore stays one, as Slack names use them (`mixid_mbb`),
/// and other separators become a dash; no repeated or edge separators, max 32 chars.
pub fn slugify(s: &str) -> String {
    let separated = |o: &String| o.ends_with('-') || o.ends_with('_');
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if c == '_' && !separated(&out) {
            out.push('_');
        } else if matches!(c, ' ' | '-' | '.') && !separated(&out) {
            out.push('-');
        }
    }
    let edge = |c: char| c == '-' || c == '_';
    out.trim_matches(edge)
        .chars()
        .take(32)
        .collect::<String>()
        .trim_matches(edge)
        .to_string()
}

/// The username to give someone: their Slack display name when cachet knows it, else their
/// Hack Club nickname or name.
pub fn base_username(slack_name: Option<&str>, info: &UserInfo) -> String {
    let base = [
        slack_name,
        info.nickname.as_deref(),
        info.name.as_deref(),
        info.given_name.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(slugify)
    .find(|s| s.len() >= 2)
    .unwrap_or_else(|| "hacker".to_string());
    if RESERVED_USERNAMES.contains(&base.as_str()) {
        format!("{base}-user")
    } else {
        base
    }
}

// ---- extractors ------------------------------------------------------------------------

/// The logged-in browser user, if any.
///
/// Works with any state that holds the cookie key, not only [`AppState`]: the private admin
/// panel reads the same session (with a key derived from the same `SESSION_SECRET` by
/// [`crate::state::derive_cookie_key`]) rather than parsing the cookie itself.
pub struct OptionalSession(pub Option<Uuid>);

impl<S> FromRequestParts<S> for OptionalSession
where
    S: Send + Sync,
    Key: FromRef<S>,
{
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Infallible> {
        let jar = match PrivateCookieJar::<Key>::from_request_parts(parts, state).await {
            Ok(jar) => jar,
            Err(e) => match e {},
        };
        Ok(OptionalSession(
            jar.get(SESSION_COOKIE)
                .and_then(|c| Uuid::parse_str(c.value()).ok()),
        ))
    }
}

/// A device authenticated by `Authorization: Bearer <api key>`.
pub struct DeviceAuth {
    pub device_id: Uuid,
    pub user_id: Uuid,
    pub username: String,
}

impl FromRequestParts<AppState> for DeviceAuth {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let token = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| AppError::unauthorized("missing API key"))?;

        // The app's version, when it says one; a request without it keeps the last one known.
        let header = |name| parts.headers.get(name).and_then(|v| v.to_str().ok());
        let version = header(APP_VERSION_HEADER)
            .and_then(app_version)
            .or_else(|| header(USER_AGENT.as_str()).and_then(app_version_from_user_agent));

        let row: Option<(Uuid, Uuid, String)> = sqlx::query_as(
            "UPDATE devices d SET last_seen_at = now(),
                                  app_version = coalesce($2, d.app_version)
             FROM users u
             WHERE d.api_key_hash = $1 AND d.revoked_at IS NULL AND u.id = d.user_id
             RETURNING d.id, d.user_id, u.username",
        )
        .bind(hash_token(token))
        .bind(version)
        .fetch_optional(&state.pool)
        .await?;

        let (device_id, user_id, username) =
            row.ok_or_else(|| AppError::unauthorized("invalid or revoked API key"))?;
        Ok(DeviceAuth {
            device_id,
            user_id,
            username,
        })
    }
}

/// A user reading their own data: a device by its API key, or the website's dashboard by its
/// session cookie. A bearer header, when present, wins and must be
/// valid; it never falls back to the cookie.
pub struct UserAuth {
    pub user_id: Uuid,
    /// The device asking; `None` for the website.
    pub device_id: Option<Uuid>,
}

impl FromRequestParts<AppState> for UserAuth {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        if parts.headers.contains_key(AUTHORIZATION) {
            let device = DeviceAuth::from_request_parts(parts, state).await?;
            return Ok(UserAuth {
                user_id: device.user_id,
                device_id: Some(device.device_id),
            });
        }
        let OptionalSession(session) = match OptionalSession::from_request_parts(parts, state).await
        {
            Ok(s) => s,
            Err(e) => match e {},
        };
        let user_id = session.ok_or_else(|| AppError::unauthorized("sign in first"))?;
        // A session for a user who has since been deleted is no session.
        let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM users WHERE id = $1)")
            .bind(user_id)
            .fetch_one(&state.pool)
            .await?;
        if !exists {
            return Err(AppError::unauthorized("sign in first"));
        }
        Ok(UserAuth {
            user_id,
            device_id: None,
        })
    }
}

/// What authenticated an [`ApiAuth`] request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credential {
    /// A row of `api_keys`.
    ApiKey(Uuid),
    /// A row of `oauth_tokens`.
    OAuth(Uuid),
}

impl Credential {
    pub fn id(self) -> Uuid {
        match self {
            Credential::ApiKey(id) | Credential::OAuth(id) => id,
        }
    }
}

/// Another program calling with `Authorization: Bearer <key>`: an API key (`hsk_`) made in
/// Settings, or an OAuth access token (`hso_`) a user granted an app. Revoked and expired
/// ones are refused, and each one gets [`crate::ratelimit::PER_MINUTE`] requests a minute.
///
/// While the owner's account is held, elevated scopes stop working (the key stays as it is).
#[derive(Debug, Clone)]
pub struct ApiAuth {
    pub credential: Credential,
    /// The key's owner, or the user who granted the token.
    pub user_id: Uuid,
    pub username: String,
    /// The key's name, or the app's.
    pub name: String,
    pub scopes: Vec<String>,
    /// The owner's account is held.
    pub held: bool,
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl ApiAuth {
    /// Whether the credential holds `scope`, and can use it now.
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope) && !(self.held && crate::apikeys::is_elevated(scope))
    }

    /// 403 naming `scope` unless [`Self::has_scope`].
    pub fn require(&self, scope: &str) -> AppResult<()> {
        self.require_any(&[scope])
    }

    /// 403 naming the scopes unless the credential has one of them.
    pub fn require_any(&self, scopes: &[&str]) -> AppResult<()> {
        if scopes.iter().any(|s| self.has_scope(s)) {
            return Ok(());
        }
        let named = scopes
            .iter()
            .map(|s| format!("`{s}`"))
            .collect::<Vec<_>>()
            .join(" or ");
        if self.held && scopes.iter().any(|s| self.scopes.iter().any(|h| h == s)) {
            return Err(AppError::forbidden(format!(
                "{named} is paused while this key's owner is on hold"
            )));
        }
        Err(AppError::forbidden(format!(
            "this key needs the {named} scope"
        )))
    }
}

/// How often `last_used_at` is written, at most.
const LAST_USED_EVERY: chrono::Duration = chrono::Duration::minutes(1);

impl FromRequestParts<AppState> for ApiAuth {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let token = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| AppError::unauthorized("missing API key"))?;
        let auth = if token.starts_with(crate::apikeys::KEY_PREFIX) {
            api_key(&state.pool, token).await?
        } else if token.starts_with(crate::oauth::ACCESS_PREFIX) {
            crate::oauth::access_token(&state.pool, token).await?
        } else {
            None
        }
        .ok_or_else(|| AppError::unauthorized("invalid, expired or revoked API key"))?;
        state
            .api_rate
            .check(auth.credential.id(), std::time::Instant::now())
            .map_err(AppError::too_many_requests)?;
        Ok(auth)
    }
}

/// The working API key `token`, marking it used.
async fn api_key(pool: &PgPool, token: &str) -> AppResult<Option<ApiAuth>> {
    type Row = (
        Uuid,
        Uuid,
        String,
        String,
        Vec<String>,
        bool,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<chrono::DateTime<chrono::Utc>>,
    );
    let row: Option<Row> = sqlx::query_as(
        "SELECT k.id, k.user_id, u.username, k.name, k.scopes, u.held_at IS NOT NULL,
                k.expires_at, k.last_used_at
         FROM api_keys k JOIN users u ON u.id = k.user_id
         WHERE k.token_hash = $1 AND k.revoked_at IS NULL
           AND (k.expires_at IS NULL OR k.expires_at > now())",
    )
    .bind(hash_token(token))
    .fetch_optional(pool)
    .await?;
    let Some((id, user_id, username, name, scopes, held, expires_at, last_used)) = row else {
        return Ok(None);
    };
    if last_used.is_none_or(|t| chrono::Utc::now() - t >= LAST_USED_EVERY) {
        sqlx::query("UPDATE api_keys SET last_used_at = now() WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await?;
    }
    Ok(Some(ApiAuth {
        credential: Credential::ApiKey(id),
        user_id,
        username,
        name,
        scopes,
        held,
        expires_at,
    }))
}

/// Hack Club's Slack profile cache, the one the app asks too: picture and name by Slack ID.
const CACHET_URL: &str = "https://cachet.dunkirk.sh";

/// Slack IDs look like `U062UG485EE`; anything else is never sent on.
fn valid_slack_id(id: &str) -> bool {
    (9..=12).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SlackProfile {
    /// The Slack display name (falls back to the Slack real name).
    pub display_name: Option<String>,
    pub image_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachetUser {
    display_name: Option<String>,
    real_name: Option<String>,
    image_url: Option<String>,
}

/// How long a Slack answer is kept, and how long a failed lookup waits before trying again.
const SLACK_KEEP: std::time::Duration = std::time::Duration::from_secs(3600);
const SLACK_RETRY: std::time::Duration = std::time::Duration::from_secs(600);

/// Slack names and pictures by Slack ID, with when each was looked up.
pub type SlackCache = std::sync::Mutex<HashMap<String, (std::time::Instant, SlackProfile)>>;

/// The Slack name and picture for `slack_id`, from the cache when it's fresh enough.
pub async fn slack_lookup(s: &AppState, slack_id: Option<&str>) -> SlackProfile {
    slack_lookup_in(&s.http, &s.slack, slack_id).await
}

/// [`slack_lookup`] with a client and cache of its own, for the admin panel, which shows its
/// admin the way the dashboard shows its user.
pub async fn slack_lookup_in(
    http: &reqwest::Client,
    cache: &SlackCache,
    slack_id: Option<&str>,
) -> SlackProfile {
    let Some(id) = slack_id.filter(|id| valid_slack_id(id)) else {
        return SlackProfile::default();
    };
    let cached = cache.lock().ok().and_then(|c| c.get(id).cloned());
    if let Some((at, profile)) = &cached {
        let found = profile.display_name.is_some() || profile.image_url.is_some();
        if at.elapsed() < if found { SLACK_KEEP } else { SLACK_RETRY } {
            return profile.clone();
        }
    }
    let mut profile = SlackProfile::default();
    let found = http
        .get(format!("{CACHET_URL}/users/{id}"))
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status);
    match found {
        Ok(resp) => match resp.json::<CachetUser>().await {
            Ok(u) => {
                let named = |n: Option<String>| n.filter(|n| !n.trim().is_empty());
                profile.display_name = named(u.display_name).or(named(u.real_name));
                profile.image_url = u.image_url.filter(|u| u.starts_with("https://"));
            }
            Err(e) => tracing::warn!("bad Slack profile response: {e}"),
        },
        Err(e) => {
            tracing::warn!("Slack profile lookup failed: {e}");
            // Slack being down doesn't take away the name we had.
            if let Some((_, old)) = cached {
                profile = old;
            }
        }
    }
    if let Ok(mut c) = cache.lock() {
        if c.len() > 10_000 {
            c.clear();
        }
        c.insert(id.to_string(), (std::time::Instant::now(), profile.clone()));
    }
    profile
}

/// `POST /auth/logout`: end the browser session and go back to the front page (the
/// dashboard's Sign out is a plain form). The cookie is SameSite=Lax, so another site can't
/// sign you out with a cross-site POST.
pub async fn logout(jar: PrivateCookieJar) -> (PrivateCookieJar, Redirect) {
    (
        jar.remove(Cookie::build(SESSION_COOKIE).path("/").build()),
        Redirect::to("/"),
    )
}

// ---- OAuth flow --------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct LoginQuery {
    return_to: Option<String>,
}

/// `GET /auth/login`: redirect to Hack Club Auth.
pub async fn login(
    State(s): State<AppState>,
    Query(q): Query<LoginQuery>,
    jar: PrivateCookieJar,
) -> AppResult<(PrivateCookieJar, Redirect)> {
    if !s.cfg.hca_configured() {
        return Err(AppError::unavailable(
            "Hack Club Auth is not configured (set HCA_CLIENT_ID and HCA_CLIENT_SECRET)",
        ));
    }
    let state = random_hex(16);
    let redirect_uri = s.cfg.redirect_uri();
    let url = reqwest::Url::parse_with_params(
        &format!("{}/oauth/authorize", s.cfg.hca_base_url),
        &[
            ("client_id", s.cfg.hca_client_id.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("response_type", "code"),
            ("scope", SCOPES),
            ("state", state.as_str()),
        ],
    )
    .map_err(AppError::internal)?;

    let secure = s.cfg.secure_cookies();
    let ttl = time::Duration::minutes(10);
    let jar = jar
        .add(cookie(STATE_COOKIE, state, secure, ttl))
        .add(cookie(
            RETURN_COOKIE,
            safe_return_to(q.return_to.as_deref().unwrap_or("/dashboard")),
            secure,
            ttl,
        ));
    Ok((jar, Redirect::to(url.as_str())))
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
}

/// Claims from `/oauth/userinfo` (scopes: openid profile email slack_id verification_status).
#[derive(Debug, Default, Deserialize)]
pub struct UserInfo {
    pub sub: String,
    pub name: Option<String>,
    pub nickname: Option<String>,
    pub given_name: Option<String>,
    pub slack_id: Option<String>,
    pub verification_status: Option<String>,
    /// The `email` claim. Only kept when Hack Club Auth doesn't say it's unverified.
    #[serde(default)]
    pub email: Option<String>,
    /// `email_verified`, which some providers send as a string; anything unreadable is None.
    #[serde(default, deserialize_with = "lenient_bool")]
    pub email_verified: Option<bool>,
}

fn lenient_bool<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Bool(b) => Some(b),
        serde_json::Value::String(s) => s.parse().ok(),
        _ => None,
    })
}

impl UserInfo {
    /// The address to store: trimmed, plausibly an email, and not marked unverified.
    pub fn usable_email(&self) -> Option<String> {
        if self.email_verified == Some(false) {
            return None;
        }
        let e = self.email.as_deref()?.trim();
        let ok = e.len() <= 320
            && e.split_once('@')
                .is_some_and(|(local, host)| !local.is_empty() && host.contains('.'))
            && !e.chars().any(|c| c.is_whitespace() || c.is_control());
        ok.then(|| e.to_string())
    }
}

/// `GET /auth/callback`: exchange the code, upsert the user, start a session.
pub async fn callback(
    State(s): State<AppState>,
    Query(q): Query<CallbackQuery>,
    jar: PrivateCookieJar,
) -> AppResult<(PrivateCookieJar, Redirect)> {
    if let Some(err) = q.error {
        return Err(AppError::bad_request(format!("login failed: {err}")));
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return Err(AppError::bad_request("missing code or state"));
    };
    let expected = jar.get(STATE_COOKIE).map(|c| c.value().to_string());
    if expected.as_deref() != Some(state.as_str()) {
        return Err(AppError::bad_request(
            "invalid state (login expired? try again)",
        ));
    }
    let return_to = jar
        .get(RETURN_COOKIE)
        .map(|c| safe_return_to(c.value()))
        .unwrap_or_else(|| "/dashboard".to_string());

    let token: TokenResponse = s
        .http
        .post(format!("{}/oauth/token", s.cfg.hca_base_url))
        .json(&json!({
            "client_id": s.cfg.hca_client_id,
            "client_secret": s.cfg.hca_client_secret,
            "redirect_uri": s.cfg.redirect_uri(),
            "code": code,
            "grant_type": "authorization_code",
        }))
        .send()
        .await?
        .error_for_status()
        .map_err(|e| {
            tracing::warn!("token exchange rejected: {e}");
            AppError::bad_request("Hack Club Auth rejected the login code")
        })?
        .json()
        .await?;

    let info: UserInfo = s
        .http
        .get(format!("{}/oauth/userinfo", s.cfg.hca_base_url))
        .bearer_auth(&token.access_token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    // Slack is asked only for a new account (its username, name and picture come from
    // there, copied once) or an old one still named from Hack Club Auth, which takes its
    // Slack name once. Everyone else signs in without a lookup.
    let known: Option<(String, bool)> = sqlx::query_as(
        "SELECT username, username_changed_at IS NOT NULL FROM users WHERE hca_id = $1",
    )
    .bind(&info.sub)
    .fetch_optional(&s.pool)
    .await?;
    let slack = match &known {
        Some((username, picked)) if *picked || !named_from_auth(username, &info) => {
            SlackProfile::default()
        }
        _ => slack_lookup(&s, info.slack_id.as_deref()).await,
    };
    let (user_id, username) = upsert_user(&s.pool, &info, &slack).await?;
    tracing::info!(%username, "user logged in");
    // A new account (or one with a new Slack id) is added to the Slack channels.
    s.slack_invites.notify_one();

    let secure = s.cfg.secure_cookies();
    let jar = jar
        .remove(Cookie::build(STATE_COOKIE).path("/").build())
        .remove(Cookie::build(RETURN_COOKIE).path("/").build())
        .add(cookie(
            SESSION_COOKIE,
            user_id.to_string(),
            secure,
            time::Duration::days(30),
        ));
    Ok((jar, Redirect::to(&return_to)))
}

/// Whether `username` is one this server made from the Hack Club Auth claims alone, before
/// usernames came from Slack: the name itself, or with the 4-hex suffix a clash adds.
fn named_from_auth(username: &str, info: &UserInfo) -> bool {
    let base = base_username(None, info);
    let stem = format!("{}-", base.chars().take(27).collect::<String>());
    username == base
        || username.strip_prefix(&stem).is_some_and(|suffix| {
            suffix.len() == 4 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// Create or update the user for a Hack Club Auth identity. A new account is named after its
/// Slack display name when there is one and keeps a copy of the Slack name and picture; an
/// existing one keeps the name and picture it has (Settings changes them). Returns
/// `(id, username)`.
pub async fn upsert_user(
    pool: &PgPool,
    info: &UserInfo,
    slack: &SlackProfile,
) -> Result<(Uuid, String), AppError> {
    let slack_name = slack.display_name.as_deref();
    let display = slack
        .display_name
        .clone()
        .or_else(|| info.name.clone())
        .or_else(|| info.nickname.clone());
    // Copied when Slack answered, or when there is no Slack to ask; otherwise the profile
    // copies it the first time it's read.
    let copied = slack_name.is_some() || slack.image_url.is_some() || info.slack_id.is_none();

    let existing: Option<(Uuid, String)> = sqlx::query_as(
        "UPDATE users SET slack_id = $2, verification_status = $3, updated_at = now()
         WHERE hca_id = $1 RETURNING id, username",
    )
    .bind(&info.sub)
    .bind(&info.slack_id)
    .bind(&info.verification_status)
    .fetch_optional(pool)
    .await?;
    if let Some((id, username)) = existing {
        set_email(pool, id, info.usable_email().as_deref()).await?;
        // An account named before usernames came from Slack takes its Slack name once, if
        // it's free and they never picked one themselves. After that the name stays put when the Slack one changes, so links to
        // the profile keep working.
        let wanted = base_username(slack_name, info);
        if slack_name.is_some() && wanted != username && named_from_auth(&username, info) {
            let renamed: Option<String> = sqlx::query_scalar(
                "UPDATE users SET username = $2, updated_at = now()
                 WHERE id = $1 AND username_changed_at IS NULL
                   AND NOT EXISTS (SELECT 1 FROM users WHERE username = $2)
                 RETURNING username",
            )
            .bind(id)
            .bind(&wanted)
            .fetch_optional(pool)
            .await
            .unwrap_or_else(|e| {
                tracing::warn!("could not rename {username} to {wanted}: {e}");
                None
            });
            if let Some(name) = renamed {
                tracing::info!(from = %username, to = %name, "username now from Slack");
                return Ok((id, name));
            }
        }
        return Ok((id, username));
    }

    let base = base_username(slack_name, info);
    for attempt in 0..10 {
        let candidate = if attempt == 0 {
            base.clone()
        } else {
            let suffix = random_hex(2);
            format!("{}-{suffix}", base.chars().take(27).collect::<String>())
        };
        let inserted: Option<(Uuid,)> = sqlx::query_as(
            "INSERT INTO users (hca_id, slack_id, username, display_name, verification_status,
                                avatar_url, slack_copied_at)
             VALUES ($1, $2, $3, $4, $5, $6, CASE WHEN $7 THEN now() END)
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(&info.sub)
        .bind(&info.slack_id)
        .bind(&candidate)
        .bind(&display)
        .bind(&info.verification_status)
        .bind(&slack.image_url)
        .bind(copied)
        .fetch_optional(pool)
        .await?;
        if let Some((id,)) = inserted {
            set_email(pool, id, info.usable_email().as_deref()).await?;
            return Ok((id, candidate));
        }
        // Either the username is taken or a concurrent login created this user.
        let raced: Option<(Uuid, String)> =
            sqlx::query_as("SELECT id, username FROM users WHERE hca_id = $1")
                .bind(&info.sub)
                .fetch_optional(pool)
                .await?;
        if let Some(row) = raced {
            return Ok(row);
        }
    }
    Err(AppError::internal("could not allocate a unique username"))
}

/// Keep `email` on `user_id`. An address belongs to one account: if another holds it, this
/// newer sign-in takes it and the other's is cleared (and logged). `None` leaves the stored
/// address alone, so a sign-in that didn't share one doesn't wipe it.
pub async fn set_email(pool: &PgPool, user_id: Uuid, email: Option<&str>) -> Result<(), AppError> {
    let Some(email) = email else { return Ok(()) };
    let mut tx = pool.begin().await?;
    let taken: Vec<(Uuid, String)> = sqlx::query_as(
        "UPDATE users SET email = NULL, email_updated_at = now()
         WHERE lower(email) = lower($1) AND id <> $2
         RETURNING id, username",
    )
    .bind(email)
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await?;
    for (id, username) in taken {
        // Never the address itself: logs aren't for that.
        tracing::warn!(%id, %username, now_on = %user_id, "email moved to a newer sign-in");
    }
    sqlx::query(
        "UPDATE users SET email = $2,
                email_updated_at = CASE WHEN email IS DISTINCT FROM $2 THEN now()
                                        ELSE email_updated_at END
         WHERE id = $1",
    )
    .bind(user_id)
    .bind(email)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(nick: Option<&str>, name: Option<&str>) -> UserInfo {
        UserInfo {
            sub: "ident!x".into(),
            name: name.map(Into::into),
            nickname: nick.map(Into::into),
            given_name: None,
            slack_id: None,
            verification_status: None,
            ..UserInfo::default()
        }
    }

    #[test]
    fn only_a_plausible_unrefused_email_is_kept() {
        let with = |e: &str, v: Option<bool>| UserInfo {
            email: Some(e.into()),
            email_verified: v,
            ..UserInfo::default()
        };
        assert_eq!(
            with(" orpheus@hackclub.com ", None)
                .usable_email()
                .as_deref(),
            Some("orpheus@hackclub.com")
        );
        assert!(with("orpheus@hackclub.com", Some(true))
            .usable_email()
            .is_some());
        assert!(with("orpheus@hackclub.com", Some(false))
            .usable_email()
            .is_none());
        assert!(with("not-an-email", None).usable_email().is_none());
        assert!(with("a b@c.d", None).usable_email().is_none());
        assert!(with("@c.d", None).usable_email().is_none());
        let parsed: UserInfo =
            serde_json::from_str(r#"{"sub":"x","email":"a@b.co","email_verified":"true"}"#)
                .unwrap();
        assert_eq!(parsed.email_verified, Some(true));
        let parsed: UserInfo = serde_json::from_str(r#"{"sub":"x","email_verified":7}"#).unwrap();
        assert_eq!(parsed.email_verified, None);
    }

    #[test]
    fn slugify_cases() {
        assert_eq!(slugify("Orpheus the Dino"), "orpheus-the-dino");
        assert_eq!(slugify("  --Hi__There!! "), "hi_there");
        assert_eq!(slugify("mixid_mbb"), "mixid_mbb");
        assert_eq!(slugify("_a. _b_"), "a-b");
        assert_eq!(slugify("ÅÄÖ"), "");
        assert_eq!(slugify(&"a".repeat(100)).len(), 32);
    }

    #[test]
    fn username_prefers_slack_name_then_nickname_then_name() {
        let zed = info(Some("Zed"), Some("Zachary"));
        assert_eq!(base_username(Some("zed_codes"), &zed), "zed_codes");
        assert_eq!(
            base_username(Some("?"), &zed),
            "zed",
            "an unusable Slack name is skipped"
        );
        assert_eq!(base_username(None, &zed), "zed");
        assert_eq!(
            base_username(None, &info(None, Some("Zachary Q"))),
            "zachary-q"
        );
        assert_eq!(base_username(None, &info(Some("x"), None)), "hacker");
        assert_eq!(base_username(None, &info(None, None)), "hacker");
    }

    #[test]
    fn reserved_usernames_are_avoided() {
        assert_eq!(
            base_username(None, &info(Some("current"), None)),
            "current-user"
        );
        assert_eq!(
            base_username(Some("Admin"), &info(None, None)),
            "admin-user"
        );
    }

    #[test]
    fn only_names_made_from_auth_are_moved_to_slack_names() {
        let maks = info(Some("Maksymilian"), Some("Maksymilian Bytom"));
        assert!(named_from_auth("maksymilian", &maks));
        assert!(
            named_from_auth("maksymilian-3fa0", &maks),
            "with a clash's suffix"
        );
        assert!(
            !named_from_auth("mixid_mbb", &maks),
            "already from Slack: stays put"
        );
        assert!(!named_from_auth("maksymilian-bytom", &maks));
        assert!(!named_from_auth("maksymilian-xyz9", &maks));
    }

    #[test]
    fn return_to_is_same_site_only() {
        assert_eq!(
            safe_return_to("/device?user_code=ABCD-EFGH"),
            "/device?user_code=ABCD-EFGH"
        );
        assert_eq!(safe_return_to("//evil.com"), "/");
        // A browser drops tabs and newlines from an address, which would leave `//evil.com`.
        assert_eq!(safe_return_to("/\t/evil.com"), "/");
        assert_eq!(safe_return_to("/\n/evil.com"), "/");
        assert_eq!(safe_return_to("https://evil.com"), "/");
        assert_eq!(safe_return_to("/\\evil"), "/");
    }

    #[test]
    fn tokens_are_random_and_hashed() {
        assert_ne!(random_hex(16), random_hex(16));
        assert_eq!(random_hex(16).len(), 32);
        assert_eq!(hash_token("a"), hash_token("a"));
        assert_ne!(hash_token("a"), hash_token("b"));
        assert_eq!(hash_token("a").len(), 32);
    }
}
