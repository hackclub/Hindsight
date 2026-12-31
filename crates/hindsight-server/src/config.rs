//! Server configuration, read from environment variables (see `.env.example`).

use std::collections::BTreeSet;
use std::net::SocketAddr;

use anyhow::{Context, Result};
use hindsight_core::api::CreditRules;
use hindsight_core::attention::{AttentionConfig, DEFAULT_CONTRIBUTION_SECS, DEFAULT_WINDOW_SECS};

/// Allowed range for `ATTENTION_WINDOW_SECONDS`. The upper bound keeps how far one event can
/// change credit within what [`crate::credit`] recomputes.
pub const WINDOW_RANGE_SECS: std::ops::RangeInclusive<i64> = 30..=900;

/// Allowed range for `CONTRIBUTION_WINDOW_SECONDS`. A new contribution changes credit up to
/// [`MAX_REACH_FACTOR`](hindsight_core::attention::MAX_REACH_FACTOR) times this far forward,
/// which [`crate::credit`] must still recompute (0 turns the rule off).
pub const CONTRIBUTION_RANGE_SECS: std::ops::RangeInclusive<i64> = 0..=1800;

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub bind_addr: SocketAddr,
    /// Public base URL of this server, used to build OAuth redirect and device URLs.
    pub public_url: String,
    pub hca_base_url: String,
    pub hca_client_id: String,
    pub hca_client_secret: String,
    /// Secret used to derive the cookie encryption key.
    pub session_secret: String,
    /// Object storage for evidence (not wired up yet).
    pub object_store_bucket: Option<String>,
    pub object_store_endpoint: Option<String>,
    /// Attention window used to credit everyone's time, in seconds.
    pub attention_window_s: i64,
    /// Credited time must lie within this many seconds of a contribution (0: no limit).
    pub contribution_window_s: i64,
    /// Hack Club Auth ids (`ADMIN_HCA_IDS`) shown a link to the admin panel in the
    /// dashboard's sidebar. The panel (Hindsight-Secrets) checks the same list itself; this
    /// only decides who sees the link.
    pub admin_hca_ids: BTreeSet<String>,
    /// Where the link goes (`ADMIN_URL`): `/admin` on this host unless set.
    pub admin_url: String,
    /// The admin panel this server passes `/admin` on to (`ADMIN_UPSTREAM`, such as
    /// `http://secrets:8090`), so it's served on this address and port; unset, no `/admin`.
    pub admin_upstream: Option<String>,
    /// Signs claims (`CLAIM_SIGNING_KEY`, 64 hex characters: an ed25519 seed). Unset, it is
    /// derived from `SESSION_SECRET`, like the receipt key, so it survives restarts.
    pub claim_signing_key: String,
    /// The bot that adds everyone to the Slack channels in `SLACK_CHANNELS`
    /// (`SLACK_BOT_TOKEN`); unset, nobody is added (see [`crate::slack_channels`]).
    pub slack_bot: Option<crate::slack_channels::SlackBot>,
}

/// `ADMIN_UPSTREAM` checked: plain `http://` to a host on the private network, no path, so
/// a typo stops the server instead of sending admins' cookies somewhere unexpected.
fn admin_upstream(v: Option<String>) -> Result<Option<String>> {
    let Some(v) = v else { return Ok(None) };
    let v = v.trim_end_matches('/');
    let rest = v
        .strip_prefix("http://")
        .context("ADMIN_UPSTREAM must start with http:// (the panel on the private network)")?;
    if rest.is_empty() || rest.contains(['/', '?', '#', '@']) {
        anyhow::bail!("ADMIN_UPSTREAM must be a host and port only, such as http://secrets:8090");
    }
    Ok(Some(v.to_string()))
}

/// A whole number of seconds from `key`, `default` when unset, checked against `range`.
fn seconds(key: &str, default: i64, range: &std::ops::RangeInclusive<i64>) -> Result<i64> {
    let Some(v) = opt(key) else {
        return Ok(default);
    };
    let secs: i64 = v
        .parse()
        .with_context(|| format!("{key} must be a whole number of seconds"))?;
    if !range.contains(&secs) {
        anyhow::bail!(
            "{key} must be between {} and {}",
            range.start(),
            range.end()
        );
    }
    Ok(secs)
}

fn opt(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let database_url = opt("DATABASE_URL").context("DATABASE_URL is required")?;
        let bind_addr = opt("BIND_ADDR")
            .unwrap_or_else(|| "0.0.0.0:8080".into())
            .parse()
            .context("BIND_ADDR must look like 0.0.0.0:8080")?;
        let public_url = opt("PUBLIC_URL")
            .unwrap_or_else(|| "http://localhost:8080".into())
            .trim_end_matches('/')
            .to_string();

        let session_secret = match opt("SESSION_SECRET") {
            Some(s) if s.len() >= 32 => s,
            Some(_) => anyhow::bail!("SESSION_SECRET must be at least 32 characters"),
            None => {
                // Dev convenience only: sessions are invalidated on every restart.
                tracing::warn!("SESSION_SECRET not set; using a random one (dev only)");
                let mut b = [0u8; 32];
                rand::fill(&mut b);
                hex::encode(b)
            }
        };

        let claim_signing_key = match opt("CLAIM_SIGNING_KEY") {
            Some(k) => {
                crate::claims::signing_key(&k).context("CLAIM_SIGNING_KEY")?;
                k
            }
            None => {
                let mut h = blake3::Hasher::new_derive_key("hindsight-server claim signing key v1");
                h.update(session_secret.as_bytes());
                h.finalize().to_hex().to_string()
            }
        };

        let attention_window_s = seconds(
            "ATTENTION_WINDOW_SECONDS",
            DEFAULT_WINDOW_SECS,
            &WINDOW_RANGE_SECS,
        )?;
        let contribution_window_s = seconds(
            "CONTRIBUTION_WINDOW_SECONDS",
            DEFAULT_CONTRIBUTION_SECS,
            &CONTRIBUTION_RANGE_SECS,
        )?;

        Ok(Config {
            database_url,
            bind_addr,
            public_url,
            hca_base_url: opt("HCA_BASE_URL")
                .unwrap_or_else(|| "https://auth.hackclub.com".into())
                .trim_end_matches('/')
                .to_string(),
            hca_client_id: opt("HCA_CLIENT_ID").unwrap_or_default(),
            hca_client_secret: opt("HCA_CLIENT_SECRET").unwrap_or_default(),
            session_secret,
            object_store_bucket: opt("OBJECT_STORE_BUCKET"),
            object_store_endpoint: opt("OBJECT_STORE_ENDPOINT"),
            attention_window_s,
            contribution_window_s,
            admin_hca_ids: opt("ADMIN_HCA_IDS")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(String::from)
                .collect(),
            admin_url: opt("ADMIN_URL").unwrap_or_else(|| "/admin".into()),
            admin_upstream: admin_upstream(opt("ADMIN_UPSTREAM"))?,
            claim_signing_key,
            slack_bot: crate::slack_channels::bot_from(
                opt("SLACK_BOT_TOKEN"),
                opt("SLACK_CHANNELS"),
            )?,
        })
    }

    /// The rules everyone's time is credited with.
    pub fn attention(&self) -> AttentionConfig {
        AttentionConfig::with_seconds(self.attention_window_s)
            .with_contribution_secs(self.contribution_window_s)
    }

    pub fn rules(&self) -> CreditRules {
        self.attention().into()
    }

    pub fn hca_configured(&self) -> bool {
        !self.hca_client_id.is_empty() && !self.hca_client_secret.is_empty()
    }

    pub fn secure_cookies(&self) -> bool {
        self.public_url.starts_with("https://")
    }

    pub fn redirect_uri(&self) -> String {
        format!("{}/auth/callback", self.public_url)
    }

    /// For tests and local tooling.
    pub fn for_tests(database_url: String) -> Self {
        Config {
            database_url,
            bind_addr: "127.0.0.1:0".parse().unwrap_or_else(|_| unreachable!()),
            public_url: "http://localhost:8080".into(),
            hca_base_url: "https://auth.hackclub.com".into(),
            hca_client_id: String::new(),
            hca_client_secret: String::new(),
            session_secret: "test-secret-test-secret-test-secret-123".into(),
            object_store_bucket: None,
            object_store_endpoint: None,
            attention_window_s: DEFAULT_WINDOW_SECS,
            contribution_window_s: DEFAULT_CONTRIBUTION_SECS,
            admin_hca_ids: BTreeSet::new(),
            admin_url: "/admin".into(),
            admin_upstream: None,
            claim_signing_key: "42".repeat(32),
            slack_bot: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_admin_upstream_is_a_plain_host_on_the_private_network() {
        let up = |v: &str| admin_upstream(Some(v.into()));
        assert_eq!(
            up("http://secrets:8090/").unwrap().as_deref(),
            Some("http://secrets:8090")
        );
        assert_eq!(admin_upstream(None).unwrap(), None);
        assert!(
            up("https://secrets:8090").is_err(),
            "the private network is plain http"
        );
        assert!(up("secrets:8090").is_err());
        assert!(
            up("http://secrets:8090/admin").is_err(),
            "no path: /admin is added"
        );
        assert!(up("http://user@evil.example").is_err());
        assert!(up("http://").is_err());
    }
}
