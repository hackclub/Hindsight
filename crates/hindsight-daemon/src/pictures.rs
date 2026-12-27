//! Snapshot pictures: their commitments, and the pictures themselves up to the server, so
//! the website can show them.
//!
//! The app saves each picture as `<data dir>/snapshots/<ts>.jpg` with `<ts>.thumb.jpg` beside
//! it (the thumbnail is written last). Before that, it hands the daemon the full picture with
//! the snapshot ([`commit`]): the daemon keeps a random salt beside it as
//! `<ts>.evidence.json` and puts the picture's commitment on the snapshot's event
//! ([`hindsight_core::evidence`]).
//!
//! With picture uploads on (the default), every sync uploads the pictures the server doesn't
//! have yet, a few at a time: the thumbnail, then the full picture with its salt, which the
//! server checks against the commitment it already holds. It also removes from the server
//! any this computer uploaded that are no longer here, so deleting a picture in the app
//! deletes it on the website too. With uploads off, nothing goes up but the commitment on
//! the event, until you choose to show a picture ([`reveal_now`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use hindsight_core::api::EvidenceReveal;
use hindsight_core::evidence::{self, SALT_BYTES};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{Config, Device};
use crate::db::Db;
use crate::history::Settings;

/// Where the pictures the server holds from this computer are listed.
const SYNCED_KEY: &str = "pictures_synced";
/// Pictures uploaded per sync, newest first; the rest go up on the next ones.
const MAX_PER_SYNC: usize = 10;
/// A thumbnail this fresh may still be being written.
const SETTLE: Duration = Duration::from_secs(3);
/// The largest full picture the server takes (its `snapshots::MAX_FULL_BYTES`). A larger one
/// gets no commitment: it could never be shown.
pub const MAX_PICTURE_BYTES: usize = 16 * 1024 * 1024;

/// What the daemon keeps beside a picture to show it later: `<ts>.evidence.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    /// The snapshot's event, which carries the commitment.
    pub event_id: Uuid,
    /// The salt, hex. Never uploaded except to show this picture.
    pub salt: String,
}

fn evidence_path(dir: &Path, ts: i64) -> PathBuf {
    dir.join(format!("{ts}.evidence.json"))
}

/// Whether the app sent a picture the daemon can commit to: a JPEG the server would take.
pub fn committable(picture: &[u8]) -> bool {
    picture.starts_with(&[0xFF, 0xD8, 0xFF]) && picture.len() <= MAX_PICTURE_BYTES
}

/// Commit to the picture the app is about to save as `<ts>.jpg`: draw a salt, keep it in
/// `dir` beside where the picture will be, and return the hash for the snapshot's event.
pub fn commit(dir: &Path, ts: i64, event_id: Uuid, picture: &[u8]) -> Result<String> {
    // `rand::random` draws from the thread's CSPRNG (ChaCha, seeded by the OS).
    let salt: [u8; SALT_BYTES] = rand::random();
    std::fs::create_dir_all(dir).context("creating the snapshots folder")?;
    let kept = Evidence {
        event_id,
        salt: hex::encode(salt),
    };
    std::fs::write(evidence_path(dir, ts), serde_json::to_vec(&kept)?)
        .context("saving the snapshot's salt")?;
    Ok(evidence::commit(&salt, picture))
}

/// The salt kept beside `<ts>.jpg`, if the picture was committed to.
pub fn evidence(dir: &Path, ts: i64) -> Option<Evidence> {
    let raw = std::fs::read(evidence_path(dir, ts)).ok()?;
    serde_json::from_slice(&raw).ok()
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Synced {
    /// Which server and account the list is for; another one starts over.
    account: String,
    ts: BTreeSet<i64>,
}

fn fingerprint(device: &Device, of: &str) -> String {
    let mut h = blake3::Hasher::new();
    h.update(device.server_url.as_bytes());
    h.update(&[0]);
    h.update(of.as_bytes());
    h.finalize().to_hex().to_string()
}

/// The server keeps pictures by person, so signing in again, with a new key, carries on with
/// the same list. An older server doesn't say who you are: then it's by key.
fn account(db: &Db, device: &Device) -> Result<String> {
    Ok(match crate::owner::stored(db)? {
        Some(user) => fingerprint(device, &format!("user:{user}")),
        None => fingerprint(device, &device.api_key),
    })
}

pub fn dir(cfg: &Config) -> PathBuf {
    cfg.data_dir.join("snapshots")
}

/// The times of the pictures in `dir` that are complete: both files, the thumbnail settled.
pub fn ready(dir: &Path, now: SystemTime) -> BTreeSet<i64> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return BTreeSet::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let stem = name.strip_suffix(".thumb.jpg")?;
            if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let modified = e.metadata().ok()?.modified().ok()?;
            if now.duration_since(modified).unwrap_or_default() < SETTLE {
                return None;
            }
            if !dir.join(format!("{stem}.jpg")).is_file() {
                return None;
            }
            stem.parse().ok()
        })
        .collect()
}

/// What to upload (newest first, at most [`MAX_PER_SYNC`]) and what to remove.
pub fn plan(local: &BTreeSet<i64>, synced: &BTreeSet<i64>) -> (Vec<i64>, Vec<i64>) {
    let upload = local
        .iter()
        .rev()
        .filter(|ts| !synced.contains(ts))
        .take(MAX_PER_SYNC)
        .copied()
        .collect();
    let remove = synced.difference(local).copied().collect();
    (upload, remove)
}

fn load(db: &Db, device: &Device) -> Result<Synced> {
    let account = account(db, device)?;
    let stored: Option<Synced> = db
        .kv_get(SYNCED_KEY)?
        .and_then(|s| serde_json::from_str(&s).ok());
    Ok(match stored {
        Some(s) if s.account == account => s,
        // Listed by key, before the server said who you are. Saved by account now, while
        // this is still the key.
        Some(s) if s.account == fingerprint(device, &device.api_key) => {
            let s = Synced { account, ts: s.ts };
            save(db, &s)?;
            s
        }
        _ => Synced {
            account,
            ts: BTreeSet::new(),
        },
    })
}

fn save(db: &Db, synced: &Synced) -> Result<()> {
    db.kv_set(SYNCED_KEY, &serde_json::to_string(synced)?)
}

async fn put(
    client: &reqwest::Client,
    device: &Device,
    ts: i64,
    file: &str,
    body: Vec<u8>,
) -> Result<reqwest::StatusCode> {
    let resp = client
        .put(format!(
            "{}/api/v1/snapshots/{ts}/{file}",
            device.server_url
        ))
        .bearer_auth(&device.api_key)
        .header(reqwest::header::CONTENT_TYPE, "image/jpeg")
        .body(body)
        .send()
        .await
        .context("contacting server")?;
    Ok(resp.status())
}

/// Upload new pictures and remove deleted ones. Returns how many went up.
pub async fn sync(db: &Db, cfg: &Config, device: &Device, client: &reqwest::Client) -> Result<u32> {
    let dir = dir(cfg);
    let local = ready(&dir, SystemTime::now());
    let mut synced = load(db, device)?;
    let (upload, remove) = plan(&local, &synced.ts);

    for ts in remove {
        let resp = client
            .delete(format!("{}/api/v1/snapshots/{ts}", device.server_url))
            .bearer_auth(&device.api_key)
            .send()
            .await
            .context("contacting server")?;
        if !resp.status().is_success() {
            bail!("server refused to remove a picture: HTTP {}", resp.status());
        }
        synced.ts.remove(&ts);
        save(db, &synced)?;
    }

    // Off, deleting still reaches the website (it keeps what went up before), but nothing
    // new goes up: each picture's commitment already travelled on its event.
    if !Settings::load(db)?.upload_pictures {
        return Ok(0);
    }

    let mut sent = 0;
    for ts in upload {
        match send(db, &dir, device, client, ts).await? {
            Sent::Up { .. } => sent += 1,
            Sent::Refused => tracing::warn!(ts, "server refused a snapshot picture; skipping it"),
            Sent::Waiting | Sent::Gone => continue,
        }
        synced.ts.insert(ts);
        save(db, &synced)?;
    }
    Ok(sent)
}

/// What the server said to one upload: taken, refused for good (a picture it won't take,
/// too large say, would be refused forever), or worth retrying (an error).
fn taken(status: StatusCode) -> Result<bool> {
    if status.is_success() {
        return Ok(true);
    }
    if status.is_client_error()
        && status != StatusCode::NOT_FOUND
        && status != StatusCode::METHOD_NOT_ALLOWED
        && status != StatusCode::UNAUTHORIZED
    {
        return Ok(false);
    }
    bail!("uploading a snapshot picture failed: HTTP {status}")
}

/// Show the server a full picture and its salt. Answers with the server's status: success
/// when the picture matches the commitment on its event.
async fn reveal(
    client: &reqwest::Client,
    device: &Device,
    kept: &Evidence,
    full: &[u8],
) -> Result<StatusCode> {
    let body = EvidenceReveal {
        event_id: kept.event_id,
        salt: kept.salt.clone(),
        image: STANDARD.encode(full),
    };
    let resp = client
        .post(format!("{}/api/v1/evidence/reveal", device.server_url))
        .bearer_auth(&device.api_key)
        .json(&body)
        .send()
        .await
        .context("contacting server")?;
    Ok(resp.status())
}

/// How one picture went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    /// Uploaded; `verified` when the server checked it against its commitment.
    Up { verified: bool },
    /// The server won't take it; don't try again.
    Refused,
    /// Its snapshot's event isn't on the server yet, so the picture can't be checked: it
    /// goes up on a later sync, after its event.
    Waiting,
    /// Deleted since it was listed.
    Gone,
}

/// Upload one picture: the thumbnail, then the full picture. A committed picture goes up
/// with its salt; one the server doesn't verify (changed since it was taken, or its event
/// was set aside) still goes up, unverified, as every picture did before commitments.
async fn send(
    db: &Db,
    dir: &Path,
    device: &Device,
    client: &reqwest::Client,
    ts: i64,
) -> Result<Sent> {
    let (Ok(thumb), Ok(full)) = (
        tokio::fs::read(dir.join(format!("{ts}.thumb.jpg"))).await,
        tokio::fs::read(dir.join(format!("{ts}.jpg"))).await,
    ) else {
        return Ok(Sent::Gone);
    };
    let kept = evidence(dir, ts);
    if let Some(k) = &kept {
        if !db.event_uploaded(k.event_id)? {
            return Ok(Sent::Waiting);
        }
    }
    if !taken(put(client, device, ts, "thumb.jpg", thumb).await?)? {
        return Ok(Sent::Refused);
    }
    if let Some(k) = &kept {
        let status = reveal(client, device, k, &full).await?;
        if status.is_success() {
            return Ok(Sent::Up { verified: true });
        }
        if status == StatusCode::UNAUTHORIZED || !status.is_client_error() {
            bail!("showing a snapshot picture failed: HTTP {status}");
        }
        tracing::warn!(ts, %status, "the server didn't verify a snapshot picture; uploading it unverified");
    }
    Ok(
        if taken(put(client, device, ts, "full.jpg", full).await?)? {
            Sent::Up { verified: false }
        } else {
            Sent::Refused
        },
    )
}

/// Why a picture you asked to show wasn't verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotShown {
    /// No picture under that time on this computer.
    NoPicture,
    /// Taken before Hindsight kept commitments, or its salt is gone.
    NoCommitment,
    /// Its snapshot hasn't reached the server yet.
    NotUploaded,
    /// It went up, but doesn't match its commitment: not the picture taken then.
    Unverified,
    /// The server wouldn't take it.
    Refused,
}

impl NotShown {
    pub fn message(self) -> &'static str {
        match self {
            NotShown::NoPicture => "There's no picture for that snapshot on this computer.",
            NotShown::NoCommitment => {
                "This picture was taken before Hindsight kept proof of pictures, so it can't be verified."
            }
            NotShown::NotUploaded => {
                "Its snapshot hasn't reached the server yet. Try again after the next sync."
            }
            NotShown::Unverified => {
                "The picture went up, but the server couldn't verify it: it isn't the one taken with the snapshot."
            }
            NotShown::Refused => "The server wouldn't take this picture.",
        }
    }
}

/// Upload one committed picture and have the server verify it, whatever the upload setting:
/// how you show a picture you kept to yourself.
pub async fn reveal_now(
    db: &Db,
    cfg: &Config,
    device: &Device,
    client: &reqwest::Client,
    ts: i64,
) -> Result<std::result::Result<(), NotShown>> {
    let dir = dir(cfg);
    if !ready(&dir, SystemTime::now()).contains(&ts) {
        return Ok(Err(NotShown::NoPicture));
    }
    if evidence(&dir, ts).is_none() {
        return Ok(Err(NotShown::NoCommitment));
    }
    // One at a time with the sync, which keeps the same list of uploaded pictures.
    let _one_at_a_time = crate::sync::SYNC_LOCK.lock().await;
    // The picture may be from whoever was signed in before you.
    crate::sync::check_head(db, cfg, device, client).await?;
    let outcome = match send(db, &dir, device, client, ts).await? {
        Sent::Up { verified: true } => Ok(()),
        Sent::Up { verified: false } => Err(NotShown::Unverified),
        Sent::Refused => Err(NotShown::Refused),
        Sent::Waiting => return Ok(Err(NotShown::NotUploaded)),
        Sent::Gone => return Ok(Err(NotShown::NoPicture)),
    };
    // Whatever went up is the server's now, so deleting it here removes it there too.
    let mut synced = load(db, device)?;
    synced.ts.insert(ts);
    save(db, &synced)?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use hindsight_core::event::CheckinKind;
    use hindsight_core::{Event, EventKind, Source};

    fn temp_dir(line: u32) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hs-pictures-{}-{line}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_commitment_verifies_with_the_salt_kept_beside_the_picture() {
        let dir = temp_dir(line!());
        let picture = b"\xFF\xD8\xFF\xE0 the screen";
        let id = Uuid::now_v7();
        let hash = commit(&dir, 100, id, picture).unwrap();
        let kept = evidence(&dir, 100).unwrap();
        assert_eq!(kept.event_id, id);
        let salt = evidence::parse_salt(&kept.salt).unwrap();
        assert!(evidence::verify(&hash, &salt, picture));
        assert!(!evidence::verify(
            &hash,
            &salt,
            b"\xFF\xD8\xFF\xE0 another screen"
        ));
        assert_eq!(evidence(&dir, 200), None, "nothing was committed at 200");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn every_picture_gets_a_fresh_salt() {
        let dir = temp_dir(line!());
        let picture = b"\xFF\xD8\xFF the same screen twice";
        let a = commit(&dir, 1, Uuid::now_v7(), picture).unwrap();
        let b = commit(&dir, 2, Uuid::now_v7(), picture).unwrap();
        assert_ne!(a, b, "the same picture must not give the same commitment");
        assert_ne!(
            evidence(&dir, 1).unwrap().salt,
            evidence(&dir, 2).unwrap().salt
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_a_jpeg_the_server_would_take_is_committed_to() {
        assert!(committable(b"\xFF\xD8\xFF\xE0"));
        assert!(!committable(b""));
        assert!(!committable(b"{}"));
        let mut huge = b"\xFF\xD8\xFF".to_vec();
        huge.resize(MAX_PICTURE_BYTES + 1, 0);
        assert!(!committable(&huge));
    }

    #[test]
    fn a_picture_waits_until_its_event_is_on_the_server() {
        let db = Db::open_in_memory().unwrap();
        let mut e = Event::new(Utc::now(), Source::Desktop, EventKind::CheckinAnswered);
        e.meta.checkin_kind = Some(CheckinKind::Snapshot);
        assert!(!db.event_uploaded(e.id).unwrap(), "not recorded");
        db.insert_event(&e).unwrap();
        assert!(!db.event_uploaded(e.id).unwrap(), "not in a batch");
        let seq = db.seal_pending().unwrap().unwrap();
        assert!(!db.event_uploaded(e.id).unwrap(), "sealed, not uploaded");
        db.mark_synced(seq).unwrap();
        assert!(db.event_uploaded(e.id).unwrap());
    }

    #[test]
    fn the_list_of_uploaded_pictures_outlives_the_key() {
        let device = |key: &str| Device {
            server_url: "http://localhost".into(),
            api_key: key.into(),
            device_id: Uuid::now_v7(),
            username: "ada".into(),
            slack_id: None,
        };
        let db = Db::open_in_memory().unwrap();
        // An older server: by key, as before.
        let mut synced = load(&db, &device("k1")).unwrap();
        synced.ts.insert(7);
        save(&db, &synced).unwrap();
        assert_eq!(load(&db, &device("k1")).unwrap().ts, [7].into());
        assert!(load(&db, &device("k2")).unwrap().ts.is_empty());
        // The server says who you are: the same list, whatever the key from then on.
        db.kv_set(crate::db::OWNER_KEY, &Uuid::now_v7().to_string())
            .unwrap();
        assert!(
            load(&db, &device("k2")).unwrap().ts.is_empty(),
            "not its key"
        );
        assert_eq!(load(&db, &device("k1")).unwrap().ts, [7].into());
        assert_eq!(load(&db, &device("k2")).unwrap().ts, [7].into());
        // Someone else, or another server, starts over.
        let mut elsewhere = device("k2");
        elsewhere.server_url = "http://elsewhere".into();
        assert!(load(&db, &elsewhere).unwrap().ts.is_empty());
        db.kv_set(crate::db::OWNER_KEY, &Uuid::now_v7().to_string())
            .unwrap();
        assert!(load(&db, &device("k2")).unwrap().ts.is_empty());
    }

    #[test]
    fn a_refusal_for_good_is_told_apart_from_one_worth_retrying() {
        assert!(taken(StatusCode::NO_CONTENT).unwrap());
        assert!(!taken(StatusCode::PAYLOAD_TOO_LARGE).unwrap());
        assert!(!taken(StatusCode::BAD_REQUEST).unwrap());
        for retry in [
            StatusCode::UNAUTHORIZED,
            StatusCode::NOT_FOUND,
            StatusCode::INTERNAL_SERVER_ERROR,
        ] {
            assert!(taken(retry).is_err(), "{retry}");
        }
    }

    #[test]
    fn plan_uploads_newest_first_and_removes_what_is_gone() {
        let local: BTreeSet<i64> = (1..=15).collect();
        let synced: BTreeSet<i64> = [2, 3, 40].into();
        let (upload, remove) = plan(&local, &synced);
        assert_eq!(upload, vec![15, 14, 13, 12, 11, 10, 9, 8, 7, 6]);
        assert_eq!(remove, vec![40]);
        assert_eq!(plan(&local, &local), (vec![], vec![]));
    }

    #[test]
    fn only_complete_settled_pictures_are_ready() {
        let dir =
            std::env::temp_dir().join(format!("hs-pictures-{}-{}", std::process::id(), line!()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "100.jpg",
            "100.thumb.jpg",
            "200.thumb.jpg",
            "x.thumb.jpg",
            "300.jpg",
        ] {
            std::fs::write(dir.join(name), b"\xFF\xD8\xFF").unwrap();
        }
        let later = SystemTime::now() + Duration::from_secs(60);
        assert_eq!(ready(&dir, later), [100].into());
        assert!(ready(&dir, SystemTime::now()).is_empty(), "too fresh");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
