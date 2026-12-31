use std::sync::Arc;

use axum::extract::FromRef;
use axum_extra::extract::cookie::Key;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::config::Config;

/// Broadcast to WebSocket subscribers whenever a device uploads new events.
#[derive(Debug, Clone, Serialize)]
pub struct SyncNotice {
    #[serde(skip)]
    pub user_id: Uuid,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub username: String,
    /// Events newly stored by the upload.
    pub events: u32,
    pub received_at: DateTime<Utc>,
}

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub cfg: Arc<Config>,
    pub key: Key,
    /// Signs upload receipts (see [`crate::receipts`]).
    pub receipt_key: [u8; 32],
    pub events: broadcast::Sender<SyncNotice>,
    pub http: reqwest::Client,
    /// Slack names and pictures by Slack ID, with when each was looked up, so drawing a
    /// dashboard page doesn't wait on Slack every time.
    pub slack: Arc<crate::auth::SlackCache>,
    /// Requests per key or token, for [`crate::auth::ApiAuth`].
    pub api_rate: Arc<crate::ratelimit::RateLimiter>,
    /// Signs claims (see [`crate::claims`]).
    pub claim_key: Arc<ed25519_dalek::SigningKey>,
    /// Wakes the Slack channel bot ([`crate::slack_channels`]) when someone signs in.
    pub slack_invites: Arc<tokio::sync::Notify>,
    /// Everyone's totals for the leaderboard, kept a few minutes.
    pub leaderboard: Arc<crate::leaderboard::Cache>,
    /// The day's total for TrackerTracker.
    pub trackertracker: Arc<crate::trackertracker::Cache>,
}

impl FromRef<AppState> for Key {
    fn from_ref(state: &AppState) -> Self {
        state.key.clone()
    }
}

/// Derive a 64-byte cookie key from the configured secret.
pub fn derive_cookie_key(secret: &str) -> Key {
    let mut out = [0u8; 64];
    let mut hasher = blake3::Hasher::new_derive_key("hindsight-server session cookie key v1");
    hasher.update(secret.as_bytes());
    hasher.finalize_xof().fill(&mut out);
    Key::from(&out)
}

impl AppState {
    pub fn new(pool: PgPool, cfg: Config) -> anyhow::Result<Self> {
        let key = derive_cookie_key(&cfg.session_secret);
        let receipt_key = hindsight_core::receipt::key(&cfg.session_secret);
        let claim_key = Arc::new(crate::claims::signing_key(&cfg.claim_signing_key)?);
        let (events, _) = broadcast::channel(256);
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .user_agent(concat!("hindsight-server/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(AppState {
            pool,
            cfg: Arc::new(cfg),
            key,
            receipt_key,
            events,
            http,
            slack: Arc::default(),
            api_rate: Arc::default(),
            claim_key,
            slack_invites: Arc::default(),
            leaderboard: Arc::default(),
            trackertracker: Arc::default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_key_is_deterministic_per_secret() {
        let a = derive_cookie_key("secret-one-secret-one-secret-one-1");
        let b = derive_cookie_key("secret-one-secret-one-secret-one-1");
        let c = derive_cookie_key("secret-two-secret-two-secret-two-2");
        assert_eq!(a.master(), b.master());
        assert_ne!(a.master(), c.master());
    }
}
