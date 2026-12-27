//! Your profile and your computers: what Settings shows and changes, in the app (through the
//! daemon, by its API key) and on the website (by its session).
//!
//! The Slack name and picture are copied into `users` once, when the account is made
//! ([`crate::auth::upsert_user`]); an account made before that has them copied the first
//! time its profile is read. After that only "Use my Slack name and picture" reads Slack.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::auth::{slack_lookup, slugify, UserAuth, RESERVED_USERNAMES};
use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// How long a new username has to stand before it can change again.
pub const USERNAME_EVERY: Duration = Duration::days(30);

const DISPLAY_NAME_MAX: usize = 48;
const DEVICE_NAME_MAX: usize = 64;

#[derive(Debug, Clone, Serialize)]
pub struct Profile {
    pub username: String,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
    pub slack_id: Option<String>,
    /// From the Hack Club account, at the last website sign-in. Only ever shown to its owner
    /// (and, through the Review API, to Hack Club reviewers); never on a public page.
    pub email: Option<String>,
    /// ISO 3166-1 alpha-2, like `PL`.
    pub country: Option<String>,
    /// An IANA zone, like `Europe/Warsaw`. None: each computer uses its own clock.
    pub timezone: Option<String>,
    pub public_profile: bool,
    /// Listed on the leaderboard; its own choice, whatever `public_profile` says.
    pub on_leaderboard: bool,
    /// When the username can change next; None when it can now.
    pub username_locked_until: Option<DateTime<Utc>>,
}

#[derive(sqlx::FromRow)]
struct Row {
    username: String,
    display_name: Option<String>,
    avatar_url: Option<String>,
    slack_id: Option<String>,
    email: Option<String>,
    country: Option<String>,
    timezone: Option<String>,
    public_profile: bool,
    on_leaderboard: bool,
    username_changed_at: Option<DateTime<Utc>>,
    slack_copied_at: Option<DateTime<Utc>>,
}

impl Row {
    fn into_profile(self, now: DateTime<Utc>) -> Profile {
        Profile {
            username: self.username,
            display_name: self.display_name,
            avatar_url: self.avatar_url,
            slack_id: self.slack_id,
            email: self.email,
            country: self.country,
            timezone: self.timezone,
            public_profile: self.public_profile,
            on_leaderboard: self.on_leaderboard,
            username_locked_until: self
                .username_changed_at
                .map(|at| at + USERNAME_EVERY)
                .filter(|until| *until > now),
        }
    }
}

async fn row(pool: &PgPool, user_id: Uuid) -> AppResult<Row> {
    Ok(sqlx::query_as(
        "SELECT username, display_name, avatar_url, slack_id, email, country, timezone,
                public_profile, on_leaderboard, username_changed_at, slack_copied_at
         FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await?)
}

/// The profile of `user_id`, copying the Slack name and picture in first if this account
/// never had them copied.
pub async fn load(s: &AppState, user_id: Uuid) -> AppResult<Profile> {
    let mut r = row(&s.pool, user_id).await?;
    if r.slack_copied_at.is_none() {
        copy_slack(s, user_id, r.slack_id.as_deref(), false).await?;
        r = row(&s.pool, user_id).await?;
    }
    Ok(r.into_profile(Utc::now()))
}

/// Copy the Slack name and picture onto the account. `again` is the user asking for it from
/// Settings; otherwise this is the one copy an older account gets. When Slack can't be
/// reached nothing is marked, so the copy is tried again next time.
async fn copy_slack(
    s: &AppState,
    user_id: Uuid,
    slack_id: Option<&str>,
    again: bool,
) -> AppResult<bool> {
    if slack_id.is_none() {
        if !again {
            sqlx::query("UPDATE users SET slack_copied_at = now() WHERE id = $1")
                .bind(user_id)
                .execute(&s.pool)
                .await?;
        }
        return Ok(false);
    }
    let slack = slack_lookup(s, slack_id).await;
    if slack.display_name.is_none() && slack.image_url.is_none() {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE users SET display_name = COALESCE($2, display_name), avatar_url = $3,
                slack_copied_at = now(), updated_at = now()
         WHERE id = $1",
    )
    .bind(user_id)
    .bind(
        slack
            .display_name
            .as_deref()
            .map(|n| clip(n, DISPLAY_NAME_MAX)),
    )
    .bind(&slack.image_url)
    .execute(&s.pool)
    .await?;
    Ok(true)
}

fn clip(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

/// `GET /api/v1/me`
pub async fn get(State(s): State<AppState>, auth: UserAuth) -> AppResult<Json<Profile>> {
    Ok(Json(load(&s, auth.user_id).await?))
}

/// What Settings changes; a field left out stays as it is. An empty country or time zone
/// clears it.
#[derive(Debug, Default, Deserialize)]
pub struct ProfileChange {
    pub display_name: Option<String>,
    pub username: Option<String>,
    pub country: Option<String>,
    pub timezone: Option<String>,
    pub public_profile: Option<bool>,
    pub on_leaderboard: Option<bool>,
}

/// A username someone may pick: what [`slugify`] would make of it, 2 to 32 characters, and
/// not a word the site uses.
pub fn username_problem(name: &str) -> Option<&'static str> {
    if name.len() < 2 {
        return Some("Usernames are at least 2 characters.");
    }
    if name.len() > 32 {
        return Some("Usernames are at most 32 characters.");
    }
    if slugify(name) != name {
        return Some("Use lowercase letters, numbers, - and _, not at the start or end.");
    }
    if RESERVED_USERNAMES.contains(&name) {
        return Some("That username is reserved.");
    }
    None
}

/// A display name: printable, at most 48 characters once trimmed. Empty clears it.
fn display_name(raw: &str) -> AppResult<Option<String>> {
    let name = raw.trim();
    if name.chars().any(char::is_control) {
        return Err(AppError::bad_request(
            "Display names can’t hold control characters.",
        ));
    }
    if name.chars().count() > DISPLAY_NAME_MAX {
        return Err(AppError::bad_request(
            "Display names are at most 48 characters.",
        ));
    }
    Ok((!name.is_empty()).then(|| name.to_string()))
}

fn country(raw: &str) -> AppResult<Option<String>> {
    let code = raw.trim().to_ascii_uppercase();
    if code.is_empty() {
        return Ok(None);
    }
    if code.len() != 2 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(AppError::bad_request("Pick a country from the list."));
    }
    Ok(Some(code))
}

async fn timezone(pool: &PgPool, raw: &str) -> AppResult<Option<String>> {
    let name = raw.trim();
    if name.is_empty() {
        return Ok(None);
    }
    let known = name.parse::<chrono_tz::Tz>().is_ok()
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1)",
        )
        .bind(name)
        .fetch_one(pool)
        .await?;
    if !known {
        return Err(AppError::bad_request("Pick a time zone from the list."));
    }
    Ok(Some(name.to_string()))
}

/// `PATCH /api/v1/me`
pub async fn patch(
    State(s): State<AppState>,
    auth: UserAuth,
    Json(change): Json<ProfileChange>,
) -> AppResult<Json<Profile>> {
    let now = Utc::now();
    let current = row(&s.pool, auth.user_id).await?;
    let mut tx = s.pool.begin().await?;

    if let Some(raw) = &change.display_name {
        // A name they chose: the first copy from Slack, if it hasn't happened yet, must not
        // replace it.
        sqlx::query(
            "UPDATE users SET display_name = $2, updated_at = now(),
                    slack_copied_at = COALESCE(slack_copied_at, now())
             WHERE id = $1",
        )
        .bind(auth.user_id)
        .bind(display_name(raw)?)
        .execute(&mut *tx)
        .await?;
    }
    if let Some(raw) = &change.country {
        sqlx::query("UPDATE users SET country = $2, updated_at = now() WHERE id = $1")
            .bind(auth.user_id)
            .bind(country(raw)?)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(raw) = &change.timezone {
        sqlx::query("UPDATE users SET timezone = $2, updated_at = now() WHERE id = $1")
            .bind(auth.user_id)
            .bind(timezone(&s.pool, raw).await?)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(public) = change.public_profile {
        sqlx::query("UPDATE users SET public_profile = $2, updated_at = now() WHERE id = $1")
            .bind(auth.user_id)
            .bind(public)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(on) = change.on_leaderboard {
        sqlx::query("UPDATE users SET on_leaderboard = $2, updated_at = now() WHERE id = $1")
            .bind(auth.user_id)
            .bind(on)
            .execute(&mut *tx)
            .await?;
    }
    if let Some(raw) = &change.username {
        let wanted = raw.trim().to_lowercase();
        if wanted != current.username {
            if let Some(why) = username_problem(&wanted) {
                return Err(AppError::bad_request(why));
            }
            if let Some(until) = current
                .username_changed_at
                .map(|at| at + USERNAME_EVERY)
                .filter(|until| *until > now)
            {
                return Err(AppError::conflict(format!(
                    "You can change your username again on {}.",
                    until.format("%-d %B")
                )));
            }
            let renamed = sqlx::query(
                "UPDATE users SET username = $2, username_changed_at = now(), updated_at = now()
                 WHERE id = $1",
            )
            .bind(auth.user_id)
            .bind(&wanted)
            .execute(&mut *tx)
            .await;
            match renamed {
                Ok(_) => tracing::info!(from = %current.username, to = %wanted, "username changed"),
                Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
                    return Err(AppError::conflict("That username is taken."));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    tx.commit().await?;
    Ok(Json(row(&s.pool, auth.user_id).await?.into_profile(now)))
}

/// `POST /api/v1/me/slack`: copy the Slack name and picture again, over what is there.
pub async fn refresh_slack(State(s): State<AppState>, auth: UserAuth) -> AppResult<Json<Profile>> {
    let r = row(&s.pool, auth.user_id).await?;
    if r.slack_id.is_none() {
        return Err(AppError::conflict("This account has no Slack linked."));
    }
    if !copy_slack(&s, auth.user_id, r.slack_id.as_deref(), true).await? {
        return Err(AppError::unavailable(
            "Slack didn’t answer. Try again in a minute.",
        ));
    }
    Ok(Json(
        row(&s.pool, auth.user_id).await?.into_profile(Utc::now()),
    ))
}

// ---- devices ------------------------------------------------------------------------------

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct DeviceRow {
    pub id: Uuid,
    pub name: String,
    pub platform: String,
    pub created_at: DateTime<Utc>,
    pub last_seen_at: Option<DateTime<Utc>>,
    /// The computer asking (the app's own); always false on the website.
    #[sqlx(default)]
    pub this_device: bool,
}

/// Every computer signed in to `user_id`, most recently seen first; `asking` is marked
/// `this_device`.
pub async fn device_list(
    pool: &PgPool,
    user_id: Uuid,
    asking: Option<Uuid>,
) -> AppResult<Vec<DeviceRow>> {
    let mut rows: Vec<DeviceRow> = sqlx::query_as(
        "SELECT id, name, platform, created_at, last_seen_at FROM devices
         WHERE user_id = $1 AND revoked_at IS NULL
         ORDER BY last_seen_at DESC NULLS LAST, created_at DESC",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    for d in &mut rows {
        d.this_device = Some(d.id) == asking;
    }
    Ok(rows)
}

/// `GET /api/v1/devices`
pub async fn devices(State(s): State<AppState>, auth: UserAuth) -> AppResult<Json<Vec<DeviceRow>>> {
    Ok(Json(
        device_list(&s.pool, auth.user_id, auth.device_id).await?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct DeviceRename {
    pub name: String,
}

/// `PATCH /api/v1/devices/{id}`: rename one.
pub async fn rename_device(
    State(s): State<AppState>,
    auth: UserAuth,
    Path(id): Path<Uuid>,
    Json(req): Json<DeviceRename>,
) -> AppResult<StatusCode> {
    let name = req.name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err(AppError::bad_request("Give the computer a name."));
    }
    let done = sqlx::query(
        "UPDATE devices SET name = $3 WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL",
    )
    .bind(id)
    .bind(auth.user_id)
    .bind(clip(name, DEVICE_NAME_MAX))
    .execute(&s.pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("That computer isn’t signed in."));
    }
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/v1/devices/{id}`: sign another computer out. Its key stops working; what it
/// uploaded stays. The computer asking signs itself out from its own Settings instead, so the
/// app knows it happened.
pub async fn revoke_device(
    State(s): State<AppState>,
    auth: UserAuth,
    Path(id): Path<Uuid>,
) -> AppResult<StatusCode> {
    if Some(id) == auth.device_id {
        return Err(AppError::conflict(
            "Use Sign out to sign this computer out.",
        ));
    }
    let done = sqlx::query(
        "UPDATE devices SET revoked_at = now() WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL",
    )
    .bind(id)
    .bind(auth.user_id)
    .execute(&s.pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(AppError::not_found("That computer isn’t signed in."));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames() {
        assert_eq!(username_problem("mixid_mbb"), None);
        assert_eq!(username_problem("orpheus-the-dino"), None);
        assert!(username_problem("a").is_some());
        assert!(username_problem("Mixid").is_some());
        assert!(username_problem("_edge").is_some());
        assert!(username_problem("two  spaces").is_some());
        assert!(username_problem("admin").is_some());
        assert!(username_problem("settings").is_some());
        assert!(username_problem(&"x".repeat(33)).is_some());
    }

    #[test]
    fn countries_and_names() {
        assert_eq!(country("pl").unwrap().as_deref(), Some("PL"));
        assert_eq!(country("").unwrap(), None);
        assert!(country("POL").is_err());
        assert!(country("1A").is_err());
        assert_eq!(
            display_name("  Orpheus ").unwrap().as_deref(),
            Some("Orpheus")
        );
        assert_eq!(display_name("   ").unwrap(), None);
        assert!(display_name("a\u{0007}b").is_err());
        assert!(display_name(&"é".repeat(49)).is_err());
    }
}
