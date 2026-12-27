//! Uploads to the server.
//!
//! Every [`SYNC_INTERVAL`] the daemon seals pending events into its hash chain and uploads
//! the batches the server doesn't have yet. The server checks that they link onto what it
//! already holds and computes all credited time itself: the daemon never reports totals.
//! Events contain no prompt text, code or file paths (see `hindsight_core::event`).
//!
//! After the events, the rest of what the dashboard shows goes up too when it changed
//! ([`sync_extras`]): kept agent code as counts, day summaries and the dashboard settings,
//! then any new snapshot pictures ([`crate::pictures`]).

use std::time::Duration as StdDuration;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use hindsight_core::api::{
    CreditRules, DashboardSettings, DaySummary, ExtrasRequest, KeptHour, ServerHead, UploadRequest,
    UploadResponse, WireBatch, MAX_KEPT_ROWS, MAX_SUMMARIES, MAX_UPLOAD_BATCHES,
    UPLOAD_CHUNK_EVENTS,
};
use hindsight_core::attention::AttentionConfig;
use hindsight_core::{chain, Event, EventKind, Source, SCHEMA_VERSION};
use serde::de::DeserializeOwned;

use crate::config::{Config, Device};
use crate::db::Db;
use crate::history::{Settings, SETTINGS_CHANGED_KEY};

/// Once a minute, so the server (and any page built on it) is never more than a minute behind.
pub const SYNC_INTERVAL: StdDuration = StdDuration::from_secs(60);

pub(crate) static SYNC_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Where the last rules the server sent are kept.
const RULES_KEY: &str = "credit_rules";

/// What one sync did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncOutcome {
    pub uploaded_batches: u32,
    pub uploaded_events: u32,
    /// The newest batch the server now holds.
    pub server_seq: u64,
}

/// The rules the server last said it credits time with (the defaults before the first
/// sync). The local estimate uses them so it matches the server.
pub fn stored_rules(db: &Db) -> CreditRules {
    db.kv_get(RULES_KEY)
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or(CreditRules {
            testing: false,
            previews: false,
            typing: false,
            checks: false,
            ..CreditRules::default()
        })
}

pub fn rules(db: &Db) -> AttentionConfig {
    stored_rules(db).attention()
}

pub(crate) fn save_rules(db: &Db, rules: CreditRules) -> Result<()> {
    db.kv_set(RULES_KEY, &serde_json::to_string(&rules)?)
}

/// Turn a response into `T`, or an error carrying the server's message.
async fn decode<T: DeserializeOwned>(resp: reqwest::Response, what: &str) -> Result<T> {
    let status = resp.status();
    if !status.is_success() {
        let msg = resp
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|v| v["error"].as_str().map(String::from))
            .unwrap_or_default();
        bail!("server rejected {what}: HTTP {status} {msg}");
    }
    resp.json()
        .await
        .with_context(|| format!("decoding {what} response"))
}

/// Ask the server where this computer's chain ends there, and make sure what's here is the
/// rest of it and belongs to whoever is signed in (see [`crate::owner`]). Comes before
/// anything is uploaded, with [`SYNC_LOCK`] held.
pub(crate) async fn check_head(
    db: &Db,
    cfg: &Config,
    device: &Device,
    client: &reqwest::Client,
) -> Result<ServerHead> {
    let head: ServerHead = decode(
        client
            .get(format!("{}/api/v1/batches/head", device.server_url))
            .bearer_auth(&device.api_key)
            .send()
            .await
            .context("contacting server")?,
        "chain head request",
    )
    .await?;
    save_rules(db, head.rules)?;

    let local = db.chain_head()?.map_or(0, |h| h.seq);
    if head.seq > local {
        bail!(
            "the server holds {} batches from this computer but only {local} exist here; \
             was the local database replaced?",
            head.seq
        );
    }
    if head.seq > 0 {
        let ours = db.batch_hash(head.seq)?.map(|h| chain::to_hex(&h));
        if ours != head.hash {
            bail!(
                "batch {} on this computer differs from the one on the server",
                head.seq
            );
        }
    }
    crate::owner::settle(db, cfg, &head)?;
    Ok(head)
}

/// Seal pending events into the hash chain, then (if logged in) upload what the server
/// doesn't have. Always makes at least one upload call, even with nothing new, so the
/// server can settle the last few minutes as time passes.
pub async fn sync_once(
    db: &Db,
    cfg: &Config,
    client: &reqwest::Client,
) -> Result<Option<SyncOutcome>> {
    // The minute loop, the recap and Sync now all sync; one at a time, so two never
    // upload the same batches over each other.
    let _one_at_a_time = SYNC_LOCK.lock().await;
    if let Err(e) = crate::writing::fill(db) {
        tracing::warn!("adding how long you typed failed: {e:#}");
    }
    db.seal_pending().context("sealing batch")?;

    let Some(device) = Device::load(cfg) else {
        tracing::debug!("not logged in; skipping sync (run `hindsight-daemon login`)");
        return Ok(None);
    };
    let head = check_head(db, cfg, &device, client).await?;
    let base = format!("{}/api/v1/batches", device.server_url);

    let mut outcome = SyncOutcome {
        uploaded_batches: 0,
        uploaded_events: 0,
        server_seq: head.seq,
    };
    let mut posted = false;
    loop {
        let batches =
            db.batches_after(outcome.server_seq, UPLOAD_CHUNK_EVENTS, MAX_UPLOAD_BATCHES)?;
        if batches.is_empty() && posted {
            break;
        }
        posted = true;
        let last_seq = batches.last().map(|b| b.seq);
        let req = UploadRequest {
            schema_version: SCHEMA_VERSION,
            batches: batches.iter().map(WireBatch::from).collect(),
        };
        let resp: UploadResponse = decode(
            client
                .post(&base)
                .bearer_auth(&device.api_key)
                .json(&req)
                .send()
                .await
                .context("contacting server")?,
            "upload",
        )
        .await?;
        save_rules(db, resp.head.rules)?;
        outcome.uploaded_batches += resp.accepted_batches;
        outcome.uploaded_events += resp.accepted_events;
        outcome.server_seq = resp.head.seq;
        db.mark_synced(resp.head.seq)?;
        if let Some(receipt) = resp.receipt {
            record_receipt(db, receipt)?;
        }

        match last_seq {
            None => break,
            Some(seq) if resp.head.seq < seq => {
                bail!("server stopped at batch {} of {seq}", resp.head.seq)
            }
            Some(_) => {}
        }
    }
    db.kv_set_ms("last_sync_at", Utc::now())?;
    // The events made it; extras failing (an older server, say) shouldn't fail the sync.
    if let Err(e) = sync_extras(db, &device, client).await {
        tracing::warn!("uploading dashboard extras failed (will retry): {e:#}");
    }
    match crate::pictures::sync(db, cfg, &device, client).await {
        Ok(0) => {}
        Ok(n) => tracing::info!(pictures = n, "uploaded snapshot pictures"),
        Err(e) => tracing::warn!("uploading snapshot pictures failed (will retry): {e:#}"),
    }
    Ok(Some(outcome))
}

/// Record the server's receipt for an upload, now: it is sealed into the chain after
/// everything recorded before it (see `hindsight_core::receipt`). A receipt that isn't
/// shaped like one isn't recorded; the server would refuse the upload carrying it.
fn record_receipt(db: &Db, receipt: String) -> Result<()> {
    let mut e = Event::new(Utc::now(), Source::Daemon, EventKind::Receipt);
    e.meta.receipt = Some(receipt);
    if let Err(why) = e.check_text() {
        tracing::warn!("ignoring the server's receipt: {why}");
        return Ok(());
    }
    db.insert_event(&e)
}

/// Where a fingerprint of the last extras the server accepted is kept.
const EXTRAS_KEY: &str = "extras_synced";

/// Everything the dashboard shows that events don't carry: kept agent code (counts only),
/// day summaries and settings. Newest first when there's more than the server takes.
pub fn extras(db: &Db) -> Result<ExtrasRequest> {
    let mut kept: Vec<KeptHour> = db
        .kept_by_hour()?
        .into_iter()
        .map(|(project, hour, lines, kept)| KeptHour {
            project: Some(project),
            hour,
            lines,
            kept,
        })
        .collect();
    kept.sort_by(|a, b| (b.hour, &b.project).cmp(&(a.hour, &a.project)));
    kept.truncate(MAX_KEPT_ROWS);
    let mut summaries: Vec<DaySummary> = db
        .summaries()?
        .into_iter()
        // One stored with a control character in it would have every upload refused.
        .map(|(date, text)| DaySummary {
            date,
            text: crate::history::readable(&text),
        })
        .filter(|s| !s.text.trim().is_empty())
        .collect();
    summaries.sort_by(|a, b| b.date.cmp(&a.date));
    summaries.truncate(MAX_SUMMARIES);
    let settings = Settings::load(db)?;
    Ok(ExtrasRequest {
        kept,
        summaries,
        settings: DashboardSettings {
            plan_monthly_usd: settings.plan_monthly_usd,
            summaries: settings.summaries,
            upload_pictures: settings.upload_pictures,
            changed_at: db.kv_get_ms(SETTINGS_CHANGED_KEY)?,
        },
    })
}

/// Upload [`extras`] when they changed since the server last took them (or the device
/// logged in again). Returns whether anything was sent.
pub async fn sync_extras(db: &Db, device: &Device, client: &reqwest::Client) -> Result<bool> {
    let body = serde_json::to_vec(&extras(db)?)?;
    let mut h = blake3::Hasher::new();
    h.update(device.server_url.as_bytes());
    h.update(&[0]);
    h.update(device.api_key.as_bytes());
    h.update(&[0]);
    h.update(&body);
    let fingerprint = h.finalize().to_hex().to_string();
    if db.kv_get(EXTRAS_KEY)?.as_deref() == Some(fingerprint.as_str()) {
        return Ok(false);
    }
    let resp = client
        .put(format!("{}/api/v1/extras", device.server_url))
        .bearer_auth(&device.api_key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await
        .context("contacting server")?;
    let status = resp.status();
    if !status.is_success() {
        let msg = resp
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|v| v["error"].as_str().map(String::from))
            .unwrap_or_default();
        bail!("server rejected dashboard extras: HTTP {status} {msg}");
    }
    db.kv_set(EXTRAS_KEY, &fingerprint)?;
    Ok(true)
}

/// Have the daemon running on this computer sync now. `None` if there's none, or one that isn't
/// signed in.
pub async fn through_daemon(cfg: &Config) -> Result<Option<crate::account::Synced>> {
    let token = crate::config::load_or_create_token(cfg)?;
    // Not by way of a proxy you may have set: it's this computer, and the token is only for it.
    let sent = client_builder(StdDuration::from_secs(10 * 60))
        .no_proxy()
        .build()?
        .post(format!("http://127.0.0.1:{}/v1/sync", cfg.port))
        .bearer_auth(token)
        .send()
        .await;
    match sent {
        Err(e) if e.is_connect() => Ok(None),
        Err(e) => Err(e).context("asking the running daemon to sync"),
        Ok(resp) if resp.status() == reqwest::StatusCode::CONFLICT => Ok(None),
        Ok(resp) => decode(resp, "sync").await.map(Some),
    }
}

pub fn client() -> Result<reqwest::Client> {
    client_with_timeout(StdDuration::from_secs(60))
}

pub fn client_with_timeout(timeout: StdDuration) -> Result<reqwest::Client> {
    Ok(client_builder(timeout).build()?)
}

fn client_builder(timeout: StdDuration) -> reqwest::ClientBuilder {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        hindsight_core::api::APP_VERSION_HEADER,
        reqwest::header::HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
    );
    reqwest::Client::builder()
        .timeout(timeout)
        .user_agent(concat!("hindsight-daemon/", env!("CARGO_PKG_VERSION")))
        .default_headers(headers)
}

/// Background loop: sync every [`SYNC_INTERVAL`], logging (not crashing) on failure.
pub async fn run_loop(db: Db, cfg: std::sync::Arc<Config>) {
    let client = match client() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("cannot build HTTP client: {e:#}");
            return;
        }
    };
    let mut ticker = tokio::time::interval(SYNC_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        match sync_once(&db, &cfg, &client).await {
            Ok(Some(r)) => tracing::info!(
                batches = r.uploaded_batches,
                events = r.uploaded_events,
                server_seq = r.server_seq,
                "synced"
            ),
            Ok(None) => {}
            Err(e) => tracing::warn!("sync failed (will retry): {e:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn extras_carry_counts_summaries_and_settings_but_no_hashes() {
        let db = Db::open_in_memory().unwrap();
        let t = Utc.with_ymd_and_hms(2026, 11, 10, 9, 30, 0).unwrap();
        db.insert_ai_lines("hindsight", &["h1".into(), "h2".into()], t)
            .unwrap();
        db.set_kept("hindsight", &[("h1".into(), true), ("h2".into(), false)])
            .unwrap();
        db.set_summary("2026-11-10", "You wired up sync.").unwrap();
        let before = extras(&db).unwrap();
        assert_eq!(before.settings.changed_at, None);
        Settings {
            plan_monthly_usd: Some(20.0),
            summaries: true,
            upload_pictures: false,
            summary_agent: None,
        }
        .save(&db)
        .unwrap();

        let e = extras(&db).unwrap();
        assert_eq!(
            e.kept,
            [KeptHour {
                project: Some("hindsight".into()),
                hour: Utc.with_ymd_and_hms(2026, 11, 10, 9, 0, 0).unwrap(),
                lines: 2,
                kept: 1,
            }]
        );
        assert_eq!(e.summaries[0].text, "You wired up sync.");
        assert_eq!(e.settings.plan_monthly_usd, Some(20.0));
        assert!(
            !e.settings.upload_pictures,
            "the server learns uploads are off"
        );
        assert!(e.settings.changed_at.is_some());
        let json = serde_json::to_string(&e).unwrap();
        assert!(!json.contains("h1") && !json.contains("h2"));
    }

    #[test]
    fn a_stored_control_character_doesnt_hold_the_extras_up() {
        let db = Db::open_in_memory().unwrap();
        db.set_summary("2026-11-10", "You wired\u{7} up\nsync.")
            .unwrap();
        db.set_summary("2026-11-11", "\u{1b}").unwrap();
        let e = extras(&db).unwrap();
        assert_eq!(e.summaries.len(), 1);
        assert_eq!(e.summaries[0].text, "You wired  up\nsync.");
    }

    #[test]
    fn a_receipt_is_recorded_as_an_event_and_sealed_after_what_came_before() {
        let db = Db::open_in_memory().unwrap();
        let earlier = Event::new(
            Utc::now() - chrono::Duration::seconds(5),
            Source::ClaudeCode,
            EventKind::ToolUsed,
        );
        db.insert_event(&earlier).unwrap();
        let receipt = format!("1795000000000.{}", "a".repeat(64));
        record_receipt(&db, receipt.clone()).unwrap();
        // Not shaped like a receipt: left out.
        record_receipt(&db, "not a receipt".into()).unwrap();

        let events = db
            .events_since(Utc::now() - chrono::Duration::hours(1))
            .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].id, earlier.id);
        assert_eq!(events[1].kind, EventKind::Receipt);
        assert_eq!(events[1].meta.receipt.as_deref(), Some(receipt.as_str()));
        assert_eq!(events[1].check_text(), Ok(()));
    }
}
