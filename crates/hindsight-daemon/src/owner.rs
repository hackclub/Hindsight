//! Whose history this computer holds.
//!
//! A sign in gives the computer a new key, and the server knows nothing under it yet, so the
//! whole chain goes up again. That's right when the same person signs in again, and must never
//! happen when it's someone else: they'd get the last person's history. So the daemon remembers
//! whose history this is (the user id the server gives with its chain head) and, before
//! anything is uploaded for someone else, moves what's here to
//! `<data dir>/previous/<user id>-<time>/`: the database as it was, and the snapshot pictures.
//! It stays there; nothing reads it again.

use std::cell::Cell;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::Utc;
use hindsight_core::api::ServerHead;
use uuid::Uuid;

use crate::config::{create_private_dir, write_private, Config};
use crate::db::{Db, OWNER_KEY};
use crate::pictures;

/// Whose history this is. `None` before the first sync with a server that says.
pub fn stored(db: &Db) -> Result<Option<Uuid>> {
    db.kv_get(OWNER_KEY)?
        .map(|id| Uuid::parse_str(&id).context("reading whose history this is"))
        .transpose()
}

/// Make this the history of whoever is signed in: `head` is the server's answer to their key,
/// already found to match the chain here. After an error nothing may be uploaded.
///
/// Doesn't wait on anything in between, so a sync that's given up on can't stop it halfway.
pub fn settle(db: &Db, cfg: &Config, head: &ServerHead) -> Result<()> {
    let Some(user) = head.user_id else {
        return Ok(()); // an older server
    };
    let old = stored(db)?;
    if old == Some(user) {
        return Ok(());
    }
    match old {
        Some(old) if head.seq == 0 => set_aside(db, cfg, old, user),
        // Nobody's yet, or the server already holds this very chain under this key: then it's
        // theirs, and only the id is new.
        _ => {
            let old = old.map(|id| id.to_string());
            if !db.kv_swap(OWNER_KEY, old.as_deref(), &user.to_string())? {
                anyhow::bail!("another process changed whose history this is");
            }
            Ok(())
        }
    }
}

fn set_aside(db: &Db, cfg: &Config, old: Uuid, new: Uuid) -> Result<()> {
    // Agents' hooks may record more while this runs. That's in the copy or stays here, or both.
    let up_to = db.last_event_row()?;
    let previous = cfg.previous_dir();
    match create_private_dir(&previous) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(e).context("creating the folder for the last person's history");
        }
        _ => {}
    }
    let to = previous.join(format!("{old}-{}", Utc::now().format("%Y%m%d-%H%M%S%3f")));
    create_private_dir(&to).context("creating the folder for the last person's history")?;
    if let Err(e) = move_to(&to, db, cfg, old, new, up_to) {
        discard(&to);
        return Err(e.context("setting the last person's history aside"));
    }
    tracing::info!(folder = %to.display(), "someone else signed in; the last person's history is set aside");
    Ok(())
}

fn move_to(to: &Path, db: &Db, cfg: &Config, old: Uuid, new: Uuid, up_to: i64) -> Result<()> {
    let copy = to.join("hindsight.db");
    write_private(&copy, "")?;
    db.copy_to(&copy)?;
    // On disk before the original goes.
    std::fs::File::options()
        .write(true)
        .open(&copy)?
        .sync_all()?;

    let (from, pictures) = (pictures::dir(cfg), to.join("snapshots"));
    let moved = Cell::new(false);
    let emptied = db.start_over(&old.to_string(), &new.to_string(), up_to, || {
        match std::fs::rename(&from, &pictures) {
            Ok(()) => moved.set(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {} // never took a snapshot
            Err(e) => return Err(e).context("moving the snapshot pictures"),
        }
        Ok(())
    });
    if emptied.is_err() && moved.get() {
        // Still the last person's history here, so its pictures belong here too.
        if let Err(e) = std::fs::rename(&pictures, &from) {
            tracing::warn!("moving the snapshot pictures back failed: {e}");
        }
    }
    emptied
}

/// Remove a copy that wasn't needed after all: the history is still where it was. One that
/// has the pictures stays.
fn discard(to: &Path) {
    if !to.join("snapshots").exists() {
        let _ = std::fs::remove_file(to.join("hindsight.db"));
        let _ = std::fs::remove_dir(to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::{BTreeSet, HashMap};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, SystemTime};

    use axum::extract::{Path as UrlPath, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{delete, get, post, put};
    use axum::{Json, Router};
    use hindsight_core::api::{CreditRules, ExtrasRequest, UploadRequest, UploadResponse};
    use hindsight_core::chain::{self, Batch, GENESIS};
    use hindsight_core::{Event, EventKind, Source};

    use crate::config::Device;
    use crate::history::{History, Settings};
    use crate::recap::Today;
    use crate::sync::sync_once;

    /// What the server holds for one key.
    #[derive(Default)]
    struct Held {
        user: Option<Uuid>,
        chain: Vec<Batch>,
        extras: Vec<ExtrasRequest>,
    }

    /// A server that keeps chains by key and pictures by person, as the real one does.
    #[derive(Default)]
    struct Server {
        keys: HashMap<String, Held>,
        pictures: HashMap<Uuid, BTreeSet<i64>>,
    }

    type Shared = Arc<Mutex<Server>>;

    fn key(headers: &HeaderMap) -> String {
        let auth = headers["authorization"].to_str().unwrap();
        auth.strip_prefix("Bearer ").unwrap().to_string()
    }

    fn head_of(held: &Held) -> ServerHead {
        ServerHead {
            seq: held.chain.len() as u64,
            hash: held.chain.last().map(|b| chain::to_hex(&b.hash)),
            rules: CreditRules::default(),
            user_id: held.user,
        }
    }

    async fn head(State(s): State<Shared>, h: HeaderMap) -> Json<ServerHead> {
        Json(head_of(&s.lock().unwrap().keys[&key(&h)]))
    }

    async fn upload(
        State(s): State<Shared>,
        h: HeaderMap,
        Json(req): Json<UploadRequest>,
    ) -> Json<UploadResponse> {
        let mut s = s.lock().unwrap();
        let held = s.keys.get_mut(&key(&h)).unwrap();
        let (mut batches, mut events) = (0, 0);
        for b in req.batches {
            let b = b.decode().unwrap();
            let prev = held.chain.last().map_or(GENESIS, |b| b.hash);
            chain::verify_link(held.chain.len() as u64, &prev, &b).unwrap();
            batches += 1;
            events += b.events.len() as u32;
            held.chain.push(b);
        }
        Json(UploadResponse {
            received_at: Utc::now(),
            head: head_of(held),
            accepted_batches: batches,
            accepted_events: events,
            receipt: None,
        })
    }

    async fn extras(State(s): State<Shared>, h: HeaderMap, Json(req): Json<ExtrasRequest>) {
        let mut s = s.lock().unwrap();
        s.keys.get_mut(&key(&h)).unwrap().extras.push(req);
    }

    async fn picture(
        State(s): State<Shared>,
        h: HeaderMap,
        UrlPath((ts, _file)): UrlPath<(i64, String)>,
    ) {
        let mut s = s.lock().unwrap();
        let user = s.keys[&key(&h)].user.unwrap_or_default();
        s.pictures.entry(user).or_default().insert(ts);
    }

    async fn remove_picture(
        State(s): State<Shared>,
        h: HeaderMap,
        UrlPath(ts): UrlPath<i64>,
    ) -> StatusCode {
        let mut s = s.lock().unwrap();
        let user = s.keys[&key(&h)].user.unwrap_or_default();
        s.pictures.entry(user).or_default().remove(&ts);
        StatusCode::NO_CONTENT
    }

    /// A computer with a server to sync with.
    struct Computer {
        cfg: Config,
        db: Db,
        server: Shared,
        client: reqwest::Client,
    }

    impl Computer {
        async fn new() -> Self {
            let server = Shared::default();
            let app = Router::new()
                .route("/api/v1/batches/head", get(head))
                .route("/api/v1/batches", post(upload))
                .route("/api/v1/extras", put(extras))
                .route("/api/v1/snapshots/{ts}/{file}", put(picture))
                .route("/api/v1/snapshots/{ts}", delete(remove_picture))
                .with_state(server.clone());
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            let server_url = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await });
            let data_dir = std::env::temp_dir().join(format!("hindsight-owner-{}", Uuid::now_v7()));
            std::fs::create_dir_all(&data_dir).unwrap();
            let cfg = Config {
                data_dir,
                port: 0,
                server_url,
            };
            Computer {
                db: Db::open(&cfg.db_path()).unwrap(),
                client: reqwest::Client::builder().no_proxy().build().unwrap(),
                cfg,
                server,
            }
        }

        /// Sign in with a new key. `None`: a server that doesn't say who that is.
        fn sign_in(&self, api_key: &str, user: Option<Uuid>) {
            let held = Held {
                user,
                ..Held::default()
            };
            let mut server = self.server.lock().unwrap();
            assert!(server.keys.insert(api_key.into(), held).is_none());
            Device {
                server_url: self.cfg.server_url.clone(),
                api_key: api_key.into(),
                device_id: Uuid::now_v7(),
                username: api_key.into(),
                slack_id: None,
            }
            .save(&self.cfg)
            .unwrap();
        }

        async fn sync(&self) -> Result<()> {
            sync_once(&self.db, &self.cfg, &self.client)
                .await
                .map(|_| ())
        }

        fn record(&self, project: &str) -> Uuid {
            let e = Event::new(Utc::now(), Source::ClaudeCode, EventKind::PromptSubmitted)
                .with_project(Some(project.into()));
            self.db.insert_event(&e).unwrap();
            e.id
        }

        fn take_picture(&self, ts: i64) {
            let dir = pictures::dir(&self.cfg);
            std::fs::create_dir_all(&dir).unwrap();
            for name in [format!("{ts}.jpg"), format!("{ts}.thumb.jpg")] {
                let path = dir.join(name);
                std::fs::write(&path, b"\xFF\xD8\xFF").unwrap();
                let f = std::fs::File::options().write(true).open(&path).unwrap();
                f.set_modified(SystemTime::now() - Duration::from_secs(60))
                    .unwrap();
            }
        }

        /// The ids of the events uploaded with `api_key`, in order.
        fn uploaded(&self, api_key: &str) -> Vec<Uuid> {
            let server = self.server.lock().unwrap();
            let chain = &server.keys[api_key].chain;
            chain.iter().flat_map(|b| &b.events).map(|e| e.id).collect()
        }

        fn pictures_of(&self, user: Uuid) -> BTreeSet<i64> {
            let server = self.server.lock().unwrap();
            server.pictures.get(&user).cloned().unwrap_or_default()
        }

        fn set_aside(&self) -> Vec<PathBuf> {
            let Ok(entries) = std::fs::read_dir(self.cfg.previous_dir()) else {
                return Vec::new();
            };
            let mut dirs: Vec<PathBuf> = entries.map(|e| e.unwrap().path()).collect();
            dirs.sort();
            dirs
        }

        /// The ids of every event here, oldest first.
        fn here(&self) -> Vec<Uuid> {
            ids(&self.db)
        }
    }

    impl Drop for Computer {
        fn drop(&mut self) {
            // Windows won't remove a database that's open.
            self.db = Db::open_in_memory().unwrap();
            let _ = std::fs::remove_dir_all(&self.cfg.data_dir);
        }
    }

    fn ids(db: &Db) -> Vec<Uuid> {
        let all = db.events_since(chrono::DateTime::UNIX_EPOCH).unwrap();
        all.iter().map(|e| e.id).collect()
    }

    #[tokio::test]
    async fn someone_else_signing_in_gets_none_of_the_last_persons_history() {
        let c = Computer::new().await;
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        c.sign_in("ada-1", Some(ada));
        let mut adas = vec![c.record("adas-project")];
        c.db.set_summary("2026-11-10", "Ada wrote things.").unwrap();
        c.db.insert_ai_lines("adas-project", &["h".into()], Utc::now())
            .unwrap();
        c.db.set_kept("adas-project", &[("h".into(), true)])
            .unwrap();
        c.take_picture(1_000);
        c.sync().await.unwrap();
        assert_eq!(c.uploaded("ada-1"), adas);
        assert_eq!(c.pictures_of(ada), [1_000].into());
        let key = c.db.kv_get("hash_key").unwrap();
        // Recorded after her last sync, so it never went up.
        adas.push(c.record("adas-project"));
        c.take_picture(2_000);

        c.sign_in("bob-1", Some(bob));
        c.sync().await.unwrap();
        assert!(c.uploaded("bob-1").is_empty());
        assert!(c.pictures_of(bob).is_empty());
        assert_eq!(c.pictures_of(ada), [1_000].into(), "hers stay up");
        {
            let server = c.server.lock().unwrap();
            let sent = &server.keys["bob-1"].extras;
            assert_eq!(sent.len(), 1);
            assert!(sent[0].summaries.is_empty() && sent[0].kept.is_empty());
        }
        assert!(c.here().is_empty());
        assert_eq!(stored(&c.db).unwrap(), Some(bob));
        assert_eq!(c.db.pending_count().unwrap(), 0);

        // Everything of hers, whole, in a folder of its own.
        let [aside] = &c.set_aside()[..] else {
            panic!("one folder: {:?}", c.set_aside())
        };
        let name = aside.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(&ada.to_string()), "{name}");
        {
            let old = Db::open(&aside.join("hindsight.db")).unwrap();
            assert_eq!(ids(&old), adas);
            assert!(old.verify_chain().unwrap().is_ok());
            assert_eq!(old.summaries().unwrap().len(), 1);
            assert_eq!(old.kv_get("hash_key").unwrap(), key);
            assert_eq!(stored(&old).unwrap(), Some(ada));
        }
        for picture in ["1000.jpg", "1000.thumb.jpg", "2000.jpg"] {
            assert!(aside.join("snapshots").join(picture).is_file());
        }
        assert!(!pictures::dir(&c.cfg).exists());

        // Bob's own history starts from nothing.
        let bobs = c.record("bobs-project");
        c.take_picture(3_000);
        c.sync().await.unwrap();
        assert_eq!(c.uploaded("bob-1"), [bobs]);
        assert_eq!(c.pictures_of(bob), [3_000].into());

        // And Ada, back again, gets none of his.
        c.sign_in("ada-2", Some(ada));
        c.sync().await.unwrap();
        assert!(c.uploaded("ada-2").is_empty());
        assert_eq!(c.pictures_of(ada), [1_000].into());
        assert_eq!(c.set_aside().len(), 2);
    }

    #[tokio::test]
    async fn the_same_person_signing_in_again_uploads_everything_again() {
        let c = Computer::new().await;
        let ada = Uuid::now_v7();
        c.sign_in("ada-1", Some(ada));
        let mut all = vec![c.record("p")];
        c.take_picture(1_000);
        c.take_picture(2_000);
        c.sync().await.unwrap();
        all.push(c.record("p"));

        // Pictures off, and one deleted while signed out: that still reaches the server.
        Settings {
            plan_monthly_usd: None,
            summaries: true,
            upload_pictures: false,
            summary_agent: None,
        }
        .save(&c.db)
        .unwrap();
        for name in ["1000.jpg", "1000.thumb.jpg"] {
            std::fs::remove_file(pictures::dir(&c.cfg).join(name)).unwrap();
        }
        c.sign_in("ada-2", Some(ada));
        c.sync().await.unwrap();
        assert_eq!(c.uploaded("ada-2"), all);
        assert_eq!(c.here(), all);
        assert_eq!(c.pictures_of(ada), [2_000].into());
        assert!(c.set_aside().is_empty());
    }

    #[tokio::test]
    async fn a_server_that_doesnt_say_who_you_are_changes_nothing() {
        let c = Computer::new().await;
        c.sign_in("k1", None);
        let all = [c.record("p")];
        c.sync().await.unwrap();
        c.sign_in("k2", None);
        c.sync().await.unwrap();
        assert_eq!(c.uploaded("k2"), all);
        assert_eq!(stored(&c.db).unwrap(), None);
        assert!(c.set_aside().is_empty());

        // Updated, it says: what's here is theirs.
        let ada = Uuid::now_v7();
        c.server.lock().unwrap().keys.get_mut("k2").unwrap().user = Some(ada);
        c.sync().await.unwrap();
        assert_eq!(stored(&c.db).unwrap(), Some(ada));
        assert_eq!(c.here(), all);
        assert!(c.set_aside().is_empty());
    }

    #[tokio::test]
    async fn a_chain_the_server_already_holds_isnt_set_aside() {
        let c = Computer::new().await;
        c.sign_in("k", Some(Uuid::now_v7()));
        let all = [c.record("p")];
        c.sync().await.unwrap();
        let renumbered = Uuid::now_v7();
        c.server.lock().unwrap().keys.get_mut("k").unwrap().user = Some(renumbered);
        c.sync().await.unwrap();
        assert_eq!(stored(&c.db).unwrap(), Some(renumbered));
        assert_eq!(c.here(), all);
        assert!(c.set_aside().is_empty());
    }

    #[tokio::test]
    async fn nothing_goes_up_or_is_lost_until_the_history_is_set_aside() {
        let c = Computer::new().await;
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        c.sign_in("ada", Some(ada));
        let adas = [c.record("p")];
        c.take_picture(1_000);
        c.sync().await.unwrap();
        c.sign_in("bob", Some(bob));

        let untouched = |c: &Computer| {
            assert!(c.uploaded("bob").is_empty());
            assert!(c.server.lock().unwrap().keys["bob"].extras.is_empty());
            assert!(c.pictures_of(bob).is_empty());
            assert_eq!(c.here(), adas);
            assert_eq!(c.db.verify_chain().unwrap(), Ok(1));
            assert_eq!(stored(&c.db).unwrap(), Some(ada));
            assert!(pictures::dir(&c.cfg).join("1000.jpg").is_file());
        };

        // Nowhere to put it.
        std::fs::write(c.cfg.previous_dir(), "in the way").unwrap();
        assert!(c.sync().await.is_err());
        untouched(&c);
        std::fs::remove_file(c.cfg.previous_dir()).unwrap();

        // The very last step fails, with the pictures already moved.
        let other = rusqlite::Connection::open(c.cfg.db_path()).unwrap();
        other
            .execute_batch(
                "CREATE TABLE parent(id INTEGER PRIMARY KEY);
                 CREATE TABLE child(id REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED);
                 CREATE TRIGGER fail AFTER INSERT ON kv WHEN NEW.key = 'owner_user_id'
                 BEGIN INSERT INTO child VALUES(1); END;",
            )
            .unwrap();
        assert!(c.sync().await.is_err());
        untouched(&c);
        assert!(c.set_aside().is_empty(), "no half copy left");
        other.execute_batch("DROP TRIGGER fail").unwrap();

        // A half copy from a daemon that was stopped in the middle doesn't matter.
        let half = c
            .cfg
            .previous_dir()
            .join(format!("{ada}-20261110-120000000"));
        std::fs::create_dir_all(&half).unwrap();
        std::fs::write(half.join("hindsight.db"), "half").unwrap();
        c.sync().await.unwrap();
        assert!(c.uploaded("bob").is_empty());
        assert!(c.here().is_empty());
        assert_eq!(stored(&c.db).unwrap(), Some(bob));
        let aside = c.set_aside();
        assert_eq!(aside.len(), 2);
        let whole = aside.iter().find(|d| **d != half).unwrap();
        let old = Db::open(&whole.join("hindsight.db")).unwrap();
        assert_eq!(ids(&old), adas);
        assert!(whole.join("snapshots").join("1000.jpg").is_file());
    }

    #[tokio::test]
    async fn a_kept_dashboard_answer_ends_with_the_history_it_was_made_from() {
        let (db, cfg) = (
            Db::open_in_memory().unwrap(),
            Config {
                data_dir: std::env::temp_dir().join(format!("hindsight-{}", Uuid::now_v7())),
                port: 0,
                server_url: "http://localhost".into(),
            },
        );
        db.kv_set(OWNER_KEY, "00000000-0000-0000-0000-00000000000a")
            .unwrap();
        let mut note = Event::new(Utc::now(), Source::Desktop, EventKind::CheckinAnswered);
        note.meta.checkin_kind = Some(hindsight_core::event::CheckinKind::Note);
        db.insert_event(&note).unwrap();
        let (history, today) = (History::new().unwrap(), Today::new().unwrap());
        assert_eq!(history.get(&db, &cfg).await.unwrap().days.len(), 1);
        assert_eq!(today.get(&db, &cfg).await.unwrap().checkins, 1);

        db.start_over(
            "00000000-0000-0000-0000-00000000000a",
            "00000000-0000-0000-0000-00000000000b",
            db.last_event_row().unwrap(),
            || Ok(()),
        )
        .unwrap();
        assert!(history.get(&db, &cfg).await.unwrap().days.is_empty());
        assert_eq!(today.get(&db, &cfg).await.unwrap().checkins, 0);
    }
}
