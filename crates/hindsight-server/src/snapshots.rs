//! Snapshot pictures, so the website can show what your screen looked like.
//!
//! The app saves each picture on the computer that took it; the daemon uploads it here on its
//! next sync, a thumbnail and the full capture in one request each, and removes it when it is
//! deleted there. Only the user who took a picture can read it, never a public page.
//!
//! - `PUT /api/v1/snapshots/{ts}/thumb.jpg` and `.../full.jpg` (device): store a picture.
//! - `DELETE /api/v1/snapshots/{ts}` (device): remove the device's own picture.
//! - `GET /api/v1/snapshots` (device or website): the times of the pictures held.
//! - `GET /api/v1/snapshots/{ts}/thumb.jpg` and `.../full.jpg` (device or website): one picture.
//!
//! A full picture can also arrive through `POST /api/v1/evidence/reveal` ([`crate::evidence`]),
//! checked against the commitment on its snapshot's event; it is then marked verified. One
//! uploaded here never is, and replacing a verified one clears the mark.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use serde::Serialize;

use crate::auth::{DeviceAuth, UserAuth};
use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// The app writes thumbnails 720 px wide, about 100 KB.
pub const MAX_THUMB_BYTES: usize = 2 * 1024 * 1024;
/// A full capture of a large screen at the app's quality is a few MB.
pub const MAX_FULL_BYTES: usize = 16 * 1024 * 1024;
/// Only the newest pictures are kept per user; an upload past this drops the oldest.
pub const MAX_PICTURES_PER_USER: i64 = 500;
/// A snapshot can't be from much after now (clock skew aside).
const MAX_FUTURE_MS: i64 = 24 * 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Thumb,
    Full,
}

impl Size {
    pub fn parse(file: &str) -> Option<Self> {
        match file {
            "thumb.jpg" => Some(Size::Thumb),
            "full.jpg" => Some(Size::Full),
            _ => None,
        }
    }

    fn max_bytes(self) -> usize {
        match self {
            Size::Thumb => MAX_THUMB_BYTES,
            Size::Full => MAX_FULL_BYTES,
        }
    }
}

/// Check an upload: a JPEG (by its first bytes) within the size's limit, at a sane time.
pub fn check(ts: i64, size: Size, body: &[u8], now_ms: i64) -> Result<(), String> {
    if ts <= 0 || ts > now_ms + MAX_FUTURE_MS {
        return Err("the snapshot's time is out of range".into());
    }
    if body.len() > size.max_bytes() {
        return Err(format!(
            "picture too large (max {} MB)",
            size.max_bytes() / (1024 * 1024)
        ));
    }
    if !body.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Err("not a JPEG".into());
    }
    Ok(())
}

fn path(ts: i64, file: &str) -> AppResult<Size> {
    if ts <= 0 {
        return Err(AppError::not_found("no such picture"));
    }
    Size::parse(file).ok_or_else(|| AppError::not_found("no such picture"))
}

pub async fn put(
    State(s): State<AppState>,
    auth: DeviceAuth,
    Path((ts, file)): Path<(i64, String)>,
    body: Bytes,
) -> AppResult<StatusCode> {
    let size = path(ts, &file)?;
    check(ts, size, &body, Utc::now().timestamp_millis()).map_err(AppError::bad_request)?;
    store(&s.pool, &auth, ts, size, &body, false).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Keep one picture of `auth`'s user, then drop the oldest past [`MAX_PICTURES_PER_USER`].
/// A full picture is `verified` only when it came through a reveal that matched; any other
/// full picture clears the mark, since it may not be the one that was committed to.
pub async fn store(
    pool: &sqlx::PgPool,
    auth: &DeviceAuth,
    ts: i64,
    size: Size,
    body: &[u8],
    verified: bool,
) -> AppResult<()> {
    let sql = match size {
        Size::Thumb => {
            "INSERT INTO snapshot_pictures (user_id, ts, device_id, thumb_jpeg)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (user_id, ts) DO UPDATE
             SET thumb_jpeg = EXCLUDED.thumb_jpeg, device_id = EXCLUDED.device_id,
                 uploaded_at = now()"
        }
        Size::Full => {
            "INSERT INTO snapshot_pictures (user_id, ts, device_id, full_jpeg, verified_at)
             VALUES ($1, $2, $3, $4, CASE WHEN $5 THEN now() END)
             ON CONFLICT (user_id, ts) DO UPDATE
             SET full_jpeg = EXCLUDED.full_jpeg, device_id = EXCLUDED.device_id,
                 verified_at = EXCLUDED.verified_at, uploaded_at = now()"
        }
    };
    let mut query = sqlx::query(sql)
        .bind(auth.user_id)
        .bind(ts)
        .bind(auth.device_id)
        .bind(body);
    if size == Size::Full {
        query = query.bind(verified);
    }
    let mut tx = pool.begin().await?;
    query.execute(&mut *tx).await?;
    sqlx::query(
        "DELETE FROM snapshot_pictures WHERE user_id = $1 AND ts < (
             SELECT ts FROM snapshot_pictures WHERE user_id = $1
             ORDER BY ts DESC OFFSET $2 LIMIT 1
         )",
    )
    .bind(auth.user_id)
    .bind(MAX_PICTURES_PER_USER - 1)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn delete(
    State(s): State<AppState>,
    auth: DeviceAuth,
    Path(ts): Path<i64>,
) -> AppResult<StatusCode> {
    // Any of the person's computers can: one that signed out and in again is another device
    // than the one that uploaded the picture. A client only asks for pictures it uploaded.
    // One already gone is fine.
    sqlx::query("DELETE FROM snapshot_pictures WHERE user_id = $1 AND ts = $2")
        .bind(auth.user_id)
        .bind(ts)
        .execute(&s.pool)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize)]
pub struct PicturesResponse {
    /// Times (unix ms) of the snapshots with a picture, oldest first.
    pub pictures: Vec<i64>,
    /// Those whose full picture was verified against its snapshot's commitment.
    pub verified: Vec<i64>,
}

pub async fn list(State(s): State<AppState>, auth: UserAuth) -> AppResult<Json<PicturesResponse>> {
    let all = pictures(&s.pool, auth.user_id).await?;
    Ok(Json(PicturesResponse {
        verified: all.iter().filter(|p| p.verified).map(|p| p.ts).collect(),
        pictures: all.into_iter().map(|p| p.ts).collect(),
    }))
}

/// A snapshot's picture the server holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picture {
    /// The snapshot's time, unix ms.
    pub ts: i64,
    /// The full picture is the one committed to when the snapshot was taken.
    pub verified: bool,
}

/// `user_id`'s snapshots with a picture, oldest first.
pub async fn pictures(pool: &sqlx::PgPool, user_id: uuid::Uuid) -> AppResult<Vec<Picture>> {
    let rows: Vec<(i64, bool)> = sqlx::query_as(
        "SELECT ts, verified_at IS NOT NULL FROM snapshot_pictures
         WHERE user_id = $1 AND thumb_jpeg IS NOT NULL ORDER BY ts",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(ts, verified)| Picture { ts, verified })
        .collect())
}

pub async fn get(
    State(s): State<AppState>,
    auth: UserAuth,
    Path((ts, file)): Path<(i64, String)>,
) -> AppResult<Response> {
    let size = path(ts, &file)?;
    // The full picture falls back to the thumbnail while it is still on its way up.
    let sql = match size {
        Size::Thumb => "SELECT thumb_jpeg FROM snapshot_pictures WHERE user_id = $1 AND ts = $2",
        Size::Full => {
            "SELECT COALESCE(full_jpeg, thumb_jpeg) FROM snapshot_pictures
             WHERE user_id = $1 AND ts = $2"
        }
    };
    let bytes: Option<Option<Vec<u8>>> = sqlx::query_scalar(sql)
        .bind(auth.user_id)
        .bind(ts)
        .fetch_optional(&s.pool)
        .await?;
    let bytes = bytes
        .flatten()
        .ok_or_else(|| AppError::not_found("no such picture"))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            // Your own screen: never kept by a shared cache.
            (header::CACHE_CONTROL, "private, max-age=86400"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_764_000_000_000;
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10];

    #[test]
    fn only_the_two_names_are_pictures() {
        assert_eq!(Size::parse("thumb.jpg"), Some(Size::Thumb));
        assert_eq!(Size::parse("full.jpg"), Some(Size::Full));
        for bad in ["", "thumb", "x.jpg", "../full.jpg", "full.png"] {
            assert_eq!(Size::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn uploads_are_checked() {
        assert!(check(NOW, Size::Thumb, JPEG, NOW).is_ok());
        assert!(check(0, Size::Thumb, JPEG, NOW).is_err());
        assert!(check(NOW + 2 * MAX_FUTURE_MS, Size::Full, JPEG, NOW).is_err());
        assert!(check(NOW, Size::Full, b"\x89PNG\r\n", NOW).is_err());
        assert!(check(NOW, Size::Full, &[], NOW).is_err());
        let mut big = JPEG.to_vec();
        big.resize(MAX_THUMB_BYTES + 1, 0);
        assert!(check(NOW, Size::Thumb, &big, NOW).is_err());
        assert!(check(NOW, Size::Full, &big, NOW).is_ok());
    }
}
