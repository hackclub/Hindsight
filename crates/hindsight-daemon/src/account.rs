//! Signing this computer in and out from the app's Settings, and "Sync now".
//!
//! Sign in runs the same device-code flow as `hindsight-daemon login`: the daemon asks the
//! server for a code, opens the approval page, and polls in the background while the app
//! shows the code. Sign out uploads what's waiting, ends the device's key on the server and
//! forgets it here. History stays on this computer either way; when someone else signs in
//! next, it's set aside before anything of theirs goes up ([`crate::owner`]).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::{Config, Device};
use crate::db::Db;
use crate::{history, login, recap, sync};

/// How long sign out waits for the last upload, and for the server to end the key.
const SIGN_OUT_SYNC: Duration = Duration::from_secs(15);
const SIGN_OUT_REVOKE: Duration = Duration::from_secs(10);

/// Where a sign in from the app stands. A finished one shows as `logged_in` in the status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LoginState {
    Idle,
    Waiting {
        user_code: String,
        verification_uri: String,
        expires_at: DateTime<Utc>,
    },
    Failed {
        error: String,
    },
}

struct Flow {
    /// Bumped by every start and cancel, so a stale poll never saves a login.
    generation: u64,
    state: LoginState,
    /// The page that approves the code, already filled in.
    approve_url: Option<String>,
    task: Option<tokio::task::AbortHandle>,
}

pub struct Account {
    client: reqwest::Client,
    flow: Mutex<Flow>,
}

/// What sign out managed before it forgot the device.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct SignedOut {
    /// The last upload went through.
    pub synced: bool,
    /// The server ended the key (or it had already).
    pub revoked: bool,
    /// Events still only on this computer; they upload when you sign in again.
    pub pending_events: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Synced {
    pub uploaded_events: u32,
    pub uploaded_batches: u32,
}

impl Account {
    pub fn new() -> Result<Self> {
        Ok(Account {
            client: sync::client()?,
            flow: Mutex::new(Flow {
                generation: 0,
                state: LoginState::Idle,
                approve_url: None,
                task: None,
            }),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Flow> {
        self.flow.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn state(&self) -> LoginState {
        self.lock().state.clone()
    }

    /// Ask for a code, open its page, and wait for approval in the background.
    pub async fn start_login(
        self: &Arc<Self>,
        db: Db,
        cfg: Arc<Config>,
        history: Arc<history::History>,
        today: Arc<recap::Today>,
        open_browser: bool,
    ) -> Result<LoginState> {
        let code = login::request_code(&self.client, &cfg.server_url).await?;
        let expires_at =
            Utc::now() + chrono::Duration::seconds(i64::try_from(code.expires_in).unwrap_or(900));
        let state = LoginState::Waiting {
            user_code: code.user_code.clone(),
            verification_uri: code.verification_uri.clone(),
            expires_at,
        };

        let generation = {
            let mut flow = self.lock();
            if let Some(t) = flow.task.take() {
                t.abort();
            }
            flow.generation += 1;
            flow.state = state.clone();
            flow.approve_url = Some(code.verification_uri_complete.clone());
            flow.generation
        };

        let me = self.clone();
        let task = tokio::spawn(async move {
            let result = login::wait_for_approval(&me.client, &cfg.server_url, &code).await;
            {
                let mut flow = me.lock();
                if flow.generation != generation {
                    return; // cancelled, or a newer sign in took over
                }
                flow.task = None;
                flow.approve_url = None;
                match result.and_then(|device| device.save(&cfg).map(|()| device)) {
                    Ok(device) => {
                        tracing::info!(user = %device.username, "signed in from the app");
                        flow.state = LoginState::Idle;
                    }
                    Err(e) => {
                        flow.state = LoginState::Failed {
                            error: format!("{e:#}"),
                        };
                        return;
                    }
                }
            }
            history.invalidate();
            today.invalidate();
            // Upload right away rather than at the next minute's sync.
            if let Err(e) = sync::sync_once(&db, &cfg, &me.client).await {
                tracing::warn!("first sync after sign in failed (will retry): {e:#}");
            }
            history.invalidate();
            today.invalidate();
        });
        self.lock().task = Some(task.abort_handle());

        if open_browser {
            self.open_page();
        }
        Ok(state)
    }

    /// Open the approval page of the sign in under way. Only ever a page the server gave.
    pub fn open_page(&self) -> bool {
        let Some(url) = self.lock().approve_url.clone() else {
            return false;
        };
        open::that(&url).is_ok()
    }

    pub fn cancel_login(&self) {
        let mut flow = self.lock();
        if let Some(t) = flow.task.take() {
            t.abort();
        }
        flow.generation += 1;
        flow.state = LoginState::Idle;
        flow.approve_url = None;
    }

    pub async fn sign_out(
        &self,
        db: &Db,
        cfg: &Config,
        history: &history::History,
        today: &recap::Today,
    ) -> Result<SignedOut> {
        self.cancel_login();
        let Some(device) = Device::load(cfg) else {
            return Ok(SignedOut {
                synced: false,
                revoked: false,
                pending_events: db.pending_count()?,
            });
        };

        let synced = matches!(
            tokio::time::timeout(SIGN_OUT_SYNC, sync::sync_once(db, cfg, &self.client)).await,
            Ok(Ok(Some(_)))
        );
        let revoked = match tokio::time::timeout(SIGN_OUT_REVOKE, self.revoke(&device)).await {
            Ok(Ok(())) => true,
            Ok(Err(e)) => {
                tracing::warn!("could not end this device's key on the server: {e:#}");
                false
            }
            Err(_) => false,
        };

        match std::fs::remove_file(cfg.device_path()) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(anyhow!(e).context("forgetting this device's sign in")),
        }
        history.invalidate();
        today.invalidate();
        tracing::info!(user = %device.username, synced, revoked, "signed out");
        Ok(SignedOut {
            synced,
            revoked,
            pending_events: db.pending_count()?,
        })
    }

    async fn revoke(&self, device: &Device) -> Result<()> {
        let resp = self
            .client
            .post(format!("{}/api/v1/device/revoke", device.server_url))
            .bearer_auth(&device.api_key)
            .send()
            .await
            .context("contacting server")?;
        // A key the server no longer knows is as good as ended.
        if resp.status().is_success() || resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            Ok(())
        } else {
            Err(anyhow!("server answered HTTP {}", resp.status()))
        }
    }

    /// Upload now. `None` when this computer isn't signed in.
    pub async fn sync_now(
        &self,
        db: &Db,
        cfg: &Config,
        history: &history::History,
        today: &recap::Today,
    ) -> Result<Option<Synced>> {
        let outcome = sync::sync_once(db, cfg, &self.client).await?;
        if outcome.is_some() {
            history.invalidate();
            today.invalidate();
        }
        Ok(outcome.map(|o| Synced {
            uploaded_events: o.uploaded_events,
            uploaded_batches: o.uploaded_batches,
        }))
    }
}
