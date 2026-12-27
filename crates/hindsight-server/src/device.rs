//! Device-code login (RFC 8628 style) so the daemon can obtain a per-device API key.
//!
//! 1. daemon `POST /device/code`   -> `device_code` (secret) + `user_code` (typed by the human)
//! 2. human opens `/device`, signs in with Hack Club Auth, approves the code
//! 3. daemon polls `POST /device/token` until approved, then receives its API key **once**
//!
//! Device codes and API keys are stored only as blake3 hashes.

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::{Form, Json};
use hindsight_core::api::{
    DeviceCodeRequest, DeviceCodeResponse, DeviceErrorBody, DeviceTokenError, DeviceTokenRequest,
    DeviceTokenResponse,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::{hash_token, random_hex, DeviceAuth, OptionalSession};
use crate::error::{AppError, AppResult};
use crate::state::AppState;

const CODE_TTL_SECS: u64 = 15 * 60;
const POLL_INTERVAL_SECS: u64 = 5;
/// No vowels or look-alike characters, so codes are easy to read aloud and type.
const USER_CODE_ALPHABET: &[u8] = b"BCDFGHJKLMNPQRSTVWXZ23456789";

pub fn new_user_code() -> String {
    let pick = || USER_CODE_ALPHABET[rand::random_range(0..USER_CODE_ALPHABET.len())] as char;
    let a: String = (0..4).map(|_| pick()).collect();
    let b: String = (0..4).map(|_| pick()).collect();
    format!("{a}-{b}")
}

/// Accepts `abcd efgh`, `ABCDEFGH`, `abcd-efgh`; returns `ABCD-EFGH` or `None`.
pub fn normalize_user_code(input: &str) -> Option<String> {
    let cleaned: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.len() != 8 || !cleaned.bytes().all(|b| USER_CODE_ALPHABET.contains(&b)) {
        return None;
    }
    Some(format!("{}-{}", &cleaned[..4], &cleaned[4..]))
}

fn clamp(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `POST /device/code`
pub async fn code(
    State(s): State<AppState>,
    Json(req): Json<DeviceCodeRequest>,
) -> AppResult<Json<DeviceCodeResponse>> {
    let device_code = random_hex(32);
    let name = clamp(&req.device_name, 100);
    let platform = clamp(&req.platform, 32);
    let name = if name.is_empty() {
        "unnamed device".to_string()
    } else {
        name
    };

    // Opportunistic cleanup of old rows.
    sqlx::query("DELETE FROM device_codes WHERE expires_at < now() - interval '1 day'")
        .execute(&s.pool)
        .await?;

    for _ in 0..5 {
        let user_code = new_user_code();
        let res = sqlx::query(
            "INSERT INTO device_codes (device_code_hash, user_code, device_name, platform, expires_at)
             VALUES ($1, $2, $3, $4, now() + make_interval(secs => $5))
             ON CONFLICT DO NOTHING",
        )
        .bind(hash_token(&device_code))
        .bind(&user_code)
        .bind(&name)
        .bind(&platform)
        .bind(CODE_TTL_SECS as f64)
        .execute(&s.pool)
        .await?;
        if res.rows_affected() == 1 {
            let base = format!("{}/device", s.cfg.public_url);
            return Ok(Json(DeviceCodeResponse {
                device_code,
                verification_uri_complete: format!("{base}?user_code={user_code}"),
                verification_uri: base,
                user_code,
                expires_in: CODE_TTL_SECS,
                interval: POLL_INTERVAL_SECS,
            }));
        }
    }
    Err(AppError::internal("could not allocate a user code"))
}

/// `POST /api/v1/device/revoke`: a device signing out ends its own key. What it uploaded
/// stays and keeps counting; the key just stops working.
pub async fn revoke(State(s): State<AppState>, auth: DeviceAuth) -> AppResult<StatusCode> {
    sqlx::query("UPDATE devices SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL")
        .bind(auth.device_id)
        .execute(&s.pool)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn device_error(error: DeviceTokenError) -> Response {
    (StatusCode::BAD_REQUEST, Json(DeviceErrorBody { error })).into_response()
}

/// `POST /device/token`
pub async fn token(State(s): State<AppState>, Json(req): Json<DeviceTokenRequest>) -> Response {
    match issue_token(&s, &req.device_code).await {
        Ok(resp) => resp.into_response(),
        Err(TokenFailure::Device(d)) => device_error(d),
        Err(TokenFailure::App(a)) => a.into_response(),
    }
}

enum TokenFailure {
    Device(DeviceTokenError),
    App(AppError),
}

impl From<sqlx::Error> for TokenFailure {
    fn from(e: sqlx::Error) -> Self {
        TokenFailure::App(e.into())
    }
}

async fn issue_token(
    s: &AppState,
    device_code: &str,
) -> Result<Json<DeviceTokenResponse>, TokenFailure> {
    use DeviceTokenError::*;
    let fail = |e| TokenFailure::Device(e);
    let hash = hash_token(device_code);
    let mut tx = s.pool.begin().await?;

    type Row = (String, Option<Uuid>, String, String, bool, bool);
    let row: Option<Row> = sqlx::query_as(
        "SELECT status, user_id, device_name, platform,
                expires_at <= now(),
                (last_polled_at IS NOT NULL AND last_polled_at > now() - interval '4 seconds')
         FROM device_codes WHERE device_code_hash = $1 FOR UPDATE",
    )
    .bind(&hash)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((status, user_id, name, platform, expired, too_fast)) = row else {
        return Err(fail(ExpiredToken));
    };
    if expired || status == "consumed" {
        return Err(fail(ExpiredToken));
    }

    sqlx::query("UPDATE device_codes SET last_polled_at = now() WHERE device_code_hash = $1")
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if too_fast {
        return Err(fail(SlowDown));
    }

    match status.as_str() {
        "pending" => Err(fail(AuthorizationPending)),
        "denied" => Err(fail(AccessDenied)),
        "approved" => {
            let Some(user_id) = user_id else {
                return Err(fail(AuthorizationPending));
            };
            let mut tx = s.pool.begin().await?;
            // Claim the code exactly once so a retry cannot mint a second key.
            let claimed = sqlx::query(
                "UPDATE device_codes SET status = 'consumed'
                 WHERE device_code_hash = $1 AND status = 'approved'",
            )
            .bind(&hash)
            .execute(&mut *tx)
            .await?;
            if claimed.rows_affected() != 1 {
                return Err(fail(ExpiredToken));
            }
            let api_key = format!("hsd_{}", random_hex(32));
            let (device_id,): (Uuid,) = sqlx::query_as(
                "INSERT INTO devices (user_id, name, platform, api_key_hash)
                 VALUES ($1, $2, $3, $4) RETURNING id",
            )
            .bind(user_id)
            .bind(&name)
            .bind(&platform)
            .bind(hash_token(&api_key))
            .fetch_one(&mut *tx)
            .await?;
            let (username, slack_id): (String, Option<String>) =
                sqlx::query_as("SELECT username, slack_id FROM users WHERE id = $1")
                    .bind(user_id)
                    .fetch_one(&mut *tx)
                    .await?;
            tx.commit().await?;
            Ok(Json(DeviceTokenResponse {
                api_key,
                device_id,
                username,
                slack_id,
            }))
        }
        _ => Err(fail(ExpiredToken)),
    }
}

// ---- browser approval page --------------------------------------------------------------

#[derive(Deserialize)]
pub struct PageQuery {
    user_code: Option<String>,
}

fn page_shell(body: &str) -> Html<String> {
    Html(format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>Hindsight - link a device</title>\
         <style>body{{font:16px/1.5 system-ui,sans-serif;max-width:28rem;margin:4rem auto;padding:0 1rem}}\
         input{{font:inherit;padding:.5rem;width:100%;box-sizing:border-box;margin:.5rem 0}}\
         button{{font:inherit;padding:.5rem 1rem;margin-right:.5rem}}code{{font-size:1.4em}}</style>\
         </head><body><h1>Hindsight</h1>{body}</body></html>"
    ))
}

/// `GET /device`: show the approve/deny form (after signing in with Hack Club Auth).
pub async fn page(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    Query(q): Query<PageQuery>,
) -> AppResult<Response> {
    let code = q.user_code.as_deref().and_then(normalize_user_code);

    if session.is_none() {
        let return_to = match &code {
            Some(c) => format!("/device?user_code={c}"),
            None => "/device".to_string(),
        };
        let url = reqwest::Url::parse_with_params(
            "http://localhost/auth/login",
            &[("return_to", return_to.as_str())],
        )
        .map_err(AppError::internal)?;
        let target = format!("{}?{}", url.path(), url.query().unwrap_or_default());
        return Ok(Redirect::to(&target).into_response());
    }

    let body = match code {
        Some(code) => {
            let device: Option<(String,)> = sqlx::query_as(
                "SELECT device_name FROM device_codes
                 WHERE user_code = $1 AND status = 'pending' AND expires_at > now()",
            )
            .bind(&code)
            .fetch_optional(&s.pool)
            .await?;
            match device {
                Some((name,)) => format!(
                    "<p>Link <strong>{}</strong> to your Hindsight account?</p>\
                     <p>Code: <code>{code}</code></p>\
                     <form method=\"post\" action=\"/device/approve\">\
                     <input type=\"hidden\" name=\"user_code\" value=\"{code}\">\
                     <button name=\"action\" value=\"approve\">Approve</button>\
                     <button name=\"action\" value=\"deny\">Deny</button></form>",
                    escape_html(&name)
                ),
                None => "<p>That code is invalid or has expired. Run <code>hindsight-daemon login</code> again.</p>".to_string(),
            }
        }
        None => "<p>Enter the code shown by <code>hindsight-daemon login</code>:</p>\
                 <form method=\"get\" action=\"/device\">\
                 <input name=\"user_code\" placeholder=\"ABCD-EFGH\" autofocus>\
                 <button>Continue</button></form>"
            .to_string(),
    };
    Ok(page_shell(&body).into_response())
}

#[derive(Deserialize)]
pub struct ApproveForm {
    user_code: String,
    action: String,
}

/// `POST /device/approve`. Requires a session cookie, and that the form came from this
/// site's own page: SameSite=Lax alone still sends the cookie from every other
/// `*.hackclub.com` page, which could link its own device to whoever visits it.
pub async fn approve(
    State(s): State<AppState>,
    OptionalSession(session): OptionalSession,
    headers: HeaderMap,
    Form(form): Form<ApproveForm>,
) -> AppResult<Html<String>> {
    if !crate::oauth::same_origin(&headers) {
        return Err(AppError::forbidden(
            "This form must be sent from Hindsight’s own page.",
        ));
    }
    let Some(user_id) = session else {
        return Err(AppError::unauthorized("sign in first"));
    };
    let code = normalize_user_code(&form.user_code)
        .ok_or_else(|| AppError::bad_request("malformed code"))?;
    let status = match form.action.as_str() {
        "approve" => "approved",
        "deny" => "denied",
        _ => return Err(AppError::bad_request("unknown action")),
    };

    let updated = sqlx::query(
        "UPDATE device_codes SET status = $3, user_id = $2
         WHERE user_code = $1 AND status = 'pending' AND expires_at > now()",
    )
    .bind(&code)
    .bind(user_id)
    .bind(status)
    .execute(&s.pool)
    .await?;

    let msg = if updated.rows_affected() == 0 {
        "That code is invalid or has expired."
    } else if status == "approved" {
        "Device linked. You can close this tab and return to your terminal."
    } else {
        "Request denied. Nothing was linked."
    };
    Ok(page_shell(&format!("<p>{msg}</p>")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_codes_roundtrip_through_normalize() {
        for _ in 0..50 {
            let c = new_user_code();
            assert_eq!(c.len(), 9);
            assert_eq!(normalize_user_code(&c).as_deref(), Some(c.as_str()));
        }
    }

    #[test]
    fn normalize_is_forgiving_but_strict_on_alphabet() {
        assert_eq!(
            normalize_user_code("bcdf ghjk").as_deref(),
            Some("BCDF-GHJK")
        );
        assert_eq!(
            normalize_user_code("bcdfghjk").as_deref(),
            Some("BCDF-GHJK")
        );
        assert_eq!(normalize_user_code("bcdf-ghjA"), None); // vowels are not in the alphabet
        assert_eq!(normalize_user_code("BCDF"), None);
        assert_eq!(normalize_user_code("<script>"), None);
    }

    #[test]
    fn html_is_escaped() {
        assert_eq!(escape_html("<b>\"x\"&"), "&lt;b&gt;&quot;x&quot;&amp;");
    }
}
