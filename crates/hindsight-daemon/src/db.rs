//! Local SQLite storage: events, hash-chained batches and a tiny key/value table, plus
//! local-only tables that never leave this computer: where each project's repo lives,
//! keyed hashes of lines the agent wrote (to measure how much of it you kept) and of lines
//! you typed (to tell which committed lines are yours), cached per-day rollups and the day
//! summaries your own AI wrote.
//!
//! One shared connection behind a mutex. Operations are sub-millisecond, so they are
//! called directly from async code (the daemon runs on a single-threaded runtime).
//! WAL mode + `busy_timeout` let `emit` processes write while the daemon is running.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::{DateTime, TimeZone, Utc};
use hindsight_core::api::{ChainHead, UPLOAD_CHUNK_EVENTS};
use hindsight_core::chain::{self, Batch, Hash, GENESIS};
use hindsight_core::privacy::Hasher;
use hindsight_core::{Event, Source};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS events (
    id        TEXT PRIMARY KEY,
    ts        INTEGER NOT NULL,
    kind      TEXT NOT NULL,
    project   TEXT,
    json      TEXT NOT NULL,
    batch_seq INTEGER
);
CREATE INDEX IF NOT EXISTS events_ts ON events(ts);
CREATE INDEX IF NOT EXISTS events_pending ON events(batch_seq) WHERE batch_seq IS NULL;

CREATE TABLE IF NOT EXISTS batches (
    seq         INTEGER PRIMARY KEY,
    prev_hash   BLOB NOT NULL,
    hash        BLOB NOT NULL,
    event_count INTEGER NOT NULL,
    first_ts    INTEGER NOT NULL,
    last_ts     INTEGER NOT NULL,
    created_at  INTEGER NOT NULL,
    synced_at   INTEGER
);

CREATE TABLE IF NOT EXISTS kv (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- Local only. The repo root of each project, to run git and measure kept AI code.
CREATE TABLE IF NOT EXISTS repos (
    project   TEXT PRIMARY KEY,
    root      TEXT NOT NULL,
    seen_ts   INTEGER NOT NULL
);

-- Local only. Keyed hashes of lines the agent added. `kept` is set once the line is a week
-- old: 1 if it is still somewhere in the repo, 0 if not.
CREATE TABLE IF NOT EXISTS ai_lines (
    project   TEXT NOT NULL,
    line_hash TEXT NOT NULL,
    added_ts  INTEGER NOT NULL,
    kept      INTEGER,
    PRIMARY KEY (project, line_hash)
);
CREATE INDEX IF NOT EXISTS ai_lines_unchecked ON ai_lines(added_ts) WHERE kept IS NULL;

-- Local only. Keyed hashes of lines you typed in an editor with the Hindsight extension.
-- `available` is how many times the line was typed and not yet claimed by a commit, so a
-- line typed once credits one committed copy of it, not every copy the agent makes later.
CREATE TABLE IF NOT EXISTS typed_lines (
    project   TEXT NOT NULL,
    line_hash TEXT NOT NULL,
    available INTEGER NOT NULL,
    typed_ts  INTEGER NOT NULL,
    PRIMARY KEY (project, line_hash)
);
CREATE INDEX IF NOT EXISTS typed_lines_ts ON typed_lines(typed_ts);

-- Local only. Rollups of finished days, so history isn't recomputed on every request.
CREATE TABLE IF NOT EXISTS day_cache (
    date      TEXT PRIMARY KEY,
    version   INTEGER NOT NULL,
    json      TEXT NOT NULL
);

-- Local only. One-paragraph day summaries written by your own Claude.
CREATE TABLE IF NOT EXISTS day_summaries (
    date       TEXT PRIMARY KEY,
    text       TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
";

/// How long a typed line that no commit has claimed is remembered.
pub const TYPED_LINES_KEPT_DAYS: i64 = 60;

/// Whose history this is: their user id on the server.
pub const OWNER_KEY: &str = "owner_user_id";

/// Checked agent-written lines: (project, hour they were written, lines, lines kept).
pub type KeptRow = (String, DateTime<Utc>, u64, u64);

#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
}

fn ms_to_dt(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).single().unwrap_or_default()
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)
            .with_context(|| format!("opening database {}", path.display()))?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // Keep the page cache small: the daemon targets < 20 MB idle RSS.
        conn.pragma_update(None, "cache_size", -1024)?;
        Self::init(conn)
    }

    /// A database that is never saved: for tests, and to show what would be recorded.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(SCHEMA)?;
        Ok(Db {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---- key/value ------------------------------------------------------------

    pub fn kv_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn kv_set(&self, key: &str, value: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO kv(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Set `key` only if it still holds `old` (`None`: only if there is none), so two
    /// processes that both read it can't undo each other's change. Says whether it did.
    pub fn kv_swap(&self, key: &str, old: Option<&str>, new: &str) -> Result<bool> {
        let conn = self.conn();
        let changed = match old {
            Some(old) => conn.execute(
                "UPDATE kv SET value = ?3 WHERE key = ?1 AND value = ?2",
                params![key, old, new],
            )?,
            None => conn.execute(
                "INSERT OR IGNORE INTO kv(key, value) VALUES(?1, ?2)",
                params![key, new],
            )?,
        };
        Ok(changed == 1)
    }

    pub fn kv_delete(&self, key: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM kv WHERE key = ?1", [key])?;
        Ok(())
    }

    /// Removes every key that starts with `prefix` and returns them with their values, in
    /// one statement, so two processes can't both take the same one.
    pub fn kv_take_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("DELETE FROM kv WHERE substr(key, 1, length(?1)) = ?1 RETURNING key, value")?;
        let rows = stmt
            .query_map([prefix], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Removes the keys starting with `prefix` whose value (a time, see [`Db::kv_set_ms`]) is
    /// before `before`.
    pub fn kv_delete_prefix_before(&self, prefix: &str, before: DateTime<Utc>) -> Result<()> {
        self.conn().execute(
            "DELETE FROM kv WHERE substr(key, 1, length(?1)) = ?1 AND CAST(value AS INTEGER) < ?2",
            params![prefix, before.timestamp_millis()],
        )?;
        Ok(())
    }

    pub fn kv_get_ms(&self, key: &str) -> Result<Option<DateTime<Utc>>> {
        Ok(self
            .kv_get(key)?
            .and_then(|v| v.parse::<i64>().ok())
            .map(ms_to_dt))
    }

    pub fn kv_set_ms(&self, key: &str, ts: DateTime<Utc>) -> Result<()> {
        self.kv_set(key, &ts.timestamp_millis().to_string())
    }

    /// Per-device keyed hasher, with its random key created on first use.
    pub fn hasher(&self) -> Result<Hasher> {
        if let Some(h) = self.kv_get("hash_key")? {
            if let Ok(bytes) = hex::decode(h) {
                if let Ok(key) = <[u8; 32]>::try_from(bytes) {
                    return Ok(Hasher::new(key));
                }
            }
        }
        let mut key = [0u8; 32];
        rand::fill(&mut key);
        self.kv_set("hash_key", &hex::encode(key))?;
        Ok(Hasher::new(key))
    }

    // ---- events ---------------------------------------------------------------

    pub fn insert_event(&self, e: &Event) -> Result<()> {
        let checks = e.meta.checks.is_empty() || crate::sync::stored_rules(self).checks;
        insert_event_in(&self.conn(), e, checks)
    }

    /// Store what an editor reported: its events, and the lines typed in each project
    /// (project, when, hashes). All of it or, on an error, nothing, so the editor can send
    /// it again.
    pub fn insert_editor_reports(
        &self,
        events: &[Event],
        typed: &[(String, DateTime<Utc>, Vec<String>)],
    ) -> Result<()> {
        // Read before taking the connection, which reading them takes too.
        let checks = events.iter().all(|e| e.meta.checks.is_empty())
            || crate::sync::stored_rules(self).checks;
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for e in events {
            insert_event_in(&tx, e, checks)?;
        }
        for (project, at, hashes) in typed {
            add_typed_lines_in(&tx, project, hashes, *at)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn events_since(&self, since: DateTime<Utc>) -> Result<Vec<Event>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT json FROM events WHERE ts >= ?1 ORDER BY ts, id")?;
        let rows = stmt.query_map([since.timestamp_millis()], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            // Skip rows written by a future schema we cannot read rather than failing.
            if let Ok(ev) = serde_json::from_str::<Event>(&row?) {
                out.push(ev);
            }
        }
        Ok(out)
    }

    /// Events with `start <= ts < end`, oldest first.
    pub fn events_between(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<Vec<Event>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT json FROM events WHERE ts >= ?1 AND ts < ?2 ORDER BY ts, id")?;
        let rows = stmt.query_map(
            params![start.timestamp_millis(), end.timestamp_millis()],
            |r| r.get::<_, String>(0),
        )?;
        let mut out = Vec::new();
        for row in rows {
            if let Ok(ev) = serde_json::from_str::<Event>(&row?) {
                out.push(ev);
            }
        }
        Ok(out)
    }

    /// Time of the oldest stored event.
    pub fn first_event_ts(&self) -> Result<Option<DateTime<Utc>>> {
        let ms: Option<i64> = self
            .conn()
            .query_row("SELECT MIN(ts) FROM events", [], |r| r.get(0))?;
        Ok(ms.map(ms_to_dt))
    }

    /// Time of the newest event with one of the given kinds and (optionally) source,
    /// e.g. to tell whether the editor plugin is still sending anything.
    pub fn last_event_ts(
        &self,
        kinds: &[&str],
        source: Option<&Source>,
    ) -> Result<Option<DateTime<Utc>>> {
        if kinds.is_empty() {
            return Ok(None);
        }
        let marks = vec!["?"; kinds.len()].join(", ");
        let mut sql = format!("SELECT MAX(ts) FROM events WHERE kind IN ({marks})");
        let mut args: Vec<String> = kinds.iter().map(|k| k.to_string()).collect();
        if let Some(src) = source {
            // The source is matched in the stored JSON, spelled exactly as it is serialized:
            // `"claude_code"`, or `{"other":"opencode"}`.
            sql.push_str(" AND json LIKE ?");
            args.push(format!("%\"source\":{}%", serde_json::to_string(src)?));
        }
        let ms: Option<i64> =
            self.conn()
                .query_row(&sql, rusqlite::params_from_iter(args.iter()), |r| r.get(0))?;
        Ok(ms.map(ms_to_dt))
    }

    // ---- local-only tables --------------------------------------------------------

    pub fn upsert_repo(&self, project: &str, root: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO repos(project, root, seen_ts) VALUES(?1, ?2, ?3)
             ON CONFLICT(project) DO UPDATE SET root = excluded.root, seen_ts = excluded.seen_ts",
            params![project, root, Utc::now().timestamp_millis()],
        )?;
        Ok(())
    }

    pub fn repo_root(&self, project: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT root FROM repos WHERE project = ?1",
                [project],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Every known (project, repo root), most recently seen first.
    pub fn repos(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT project, root FROM repos ORDER BY seen_ts DESC")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    /// Remember lines the agent added. A line it adds again keeps its first date.
    pub fn insert_ai_lines(
        &self,
        project: &str,
        hashes: &[String],
        at: DateTime<Utc>,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO ai_lines(project, line_hash, added_ts) VALUES(?1, ?2, ?3)",
            )?;
            for h in hashes {
                stmt.execute(params![project, h, at.timestamp_millis()])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// When the first event of Claude Code session `session_hash` was recorded, looking back
    /// no further than `after`.
    pub fn first_session_event(
        &self,
        session_hash: &str,
        after: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>> {
        let ms: Option<i64> = self.conn().query_row(
            "SELECT min(ts) FROM events
             WHERE ts >= ?1 AND json_extract(json, '$.meta.session_hash') = ?2",
            params![after.timestamp_millis(), session_hash],
            |r| r.get(0),
        )?;
        Ok(ms.and_then(DateTime::from_timestamp_millis))
    }

    /// Remember lines you typed in `project`, once per time they were reported. Lines typed
    /// longer than [`TYPED_LINES_KEPT_DAYS`] ago and never committed are forgotten.
    /// ([`Db::insert_editor_reports`] does this with the events they came with.)
    #[cfg(test)]
    pub fn add_typed_lines(
        &self,
        project: &str,
        hashes: &[String],
        at: DateTime<Utc>,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        add_typed_lines_in(&tx, project, hashes, at)?;
        tx.commit()?;
        Ok(())
    }

    /// Of the lines a commit adds to `project` (`hashes`, a line added twice listed twice),
    /// how many you typed. Each one claims a typed copy of its line, so the same line in a
    /// later commit counts as yours only if you typed it again.
    pub fn claim_typed_lines(&self, project: &str, hashes: &[String]) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut typed = 0;
        {
            let mut stmt = tx.prepare(
                "UPDATE typed_lines SET available = available - 1
                 WHERE project = ?1 AND line_hash = ?2 AND available > 0",
            )?;
            for h in hashes {
                typed += stmt.execute(params![project, h])?;
            }
            tx.execute("DELETE FROM typed_lines WHERE available <= 0", [])?;
        }
        tx.commit()?;
        Ok(typed)
    }

    /// Projects that have AI lines added before `before` and not yet checked.
    pub fn projects_with_unchecked_lines(&self, before: DateTime<Utc>) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT project FROM ai_lines WHERE kept IS NULL AND added_ts < ?1",
        )?;
        let rows = stmt
            .query_map([before.timestamp_millis()], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    /// Unchecked line hashes of `project` added before `before`.
    pub fn unchecked_lines(&self, project: &str, before: DateTime<Utc>) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT line_hash FROM ai_lines WHERE project = ?1 AND kept IS NULL AND added_ts < ?2",
        )?;
        let rows = stmt
            .query_map(params![project, before.timestamp_millis()], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    pub fn set_kept(&self, project: &str, results: &[(String, bool)]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut stmt =
                tx.prepare("UPDATE ai_lines SET kept = ?3 WHERE project = ?1 AND line_hash = ?2")?;
            for (h, kept) in results {
                stmt.execute(params![project, h, i64::from(*kept)])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Checked AI lines per project and the hour they were written:
    /// (project, hour start, lines, lines kept).
    pub fn kept_by_hour(&self) -> Result<Vec<KeptRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT project, added_ts / 3600000, COUNT(*), SUM(kept)
             FROM ai_lines WHERE kept IS NOT NULL GROUP BY 1, 2",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    ms_to_dt(r.get::<_, i64>(1)? * 3_600_000),
                    r.get::<_, i64>(2)?.max(0) as u64,
                    r.get::<_, i64>(3)?.max(0) as u64,
                ))
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    pub fn day_cache_get(&self, date: &str, version: i64) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT json FROM day_cache WHERE date = ?1 AND version = ?2",
                params![date, version],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn day_cache_set(&self, date: &str, version: i64, json: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO day_cache(date, version, json) VALUES(?1, ?2, ?3)
             ON CONFLICT(date) DO UPDATE SET version = excluded.version, json = excluded.json",
            params![date, version, json],
        )?;
        Ok(())
    }

    /// Every stored day summary as (date, text).
    pub fn summaries(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT date, text FROM day_summaries")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    pub fn set_summary(&self, date: &str, text: &str) -> Result<()> {
        self.conn().execute(
            "INSERT INTO day_summaries(date, text, created_at) VALUES(?1, ?2, ?3)
             ON CONFLICT(date) DO UPDATE SET text = excluded.text, created_at = excluded.created_at",
            params![date, text, Utc::now().timestamp_millis()],
        )?;
        Ok(())
    }

    /// Project of the most recent event that has one, if it happened at or after `since`.
    /// Used to attribute check-ins, notes and presence to what the user was just working on.
    /// Presence events and tests are skipped, otherwise they would keep an old project alive
    /// forever.
    pub fn recent_project(&self, since: DateTime<Utc>) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT project FROM events
                 WHERE project IS NOT NULL AND ts >= ?1 AND kind NOT IN
                     ('user_active', 'focus_lost', 'test_started', 'test_input')
                 ORDER BY ts DESC LIMIT 1",
                [since.timestamp_millis()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn event_count(&self) -> Result<u64> {
        Ok(self
            .conn()
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get::<_, i64>(0))?
            as u64)
    }

    /// Events the server doesn't have: not sealed yet, or in a batch that hasn't gone up.
    pub fn pending_count(&self) -> Result<u64> {
        Ok(self.conn().query_row(
            "SELECT (SELECT COUNT(*) FROM events WHERE batch_seq IS NULL)
                  + (SELECT COALESCE(SUM(event_count), 0) FROM batches WHERE synced_at IS NULL)",
            [],
            |r| r.get::<_, i64>(0),
        )? as u64)
    }

    /// Add how long you typed to the prompts that don't say and aren't sealed yet.
    /// `typed` is asked for each; `None` leaves it as it is. A prompt found late (it waited in
    /// a queue) takes its typing back from the next one, unless that one is sealed already:
    /// then it only gets what's left ([`Prompt::taken_from`](crate::writing::Prompt)).
    pub fn measure_prompts(
        &self,
        typed: impl Fn(&crate::writing::Prompt) -> Option<crate::writing::Written>,
    ) -> Result<()> {
        use hindsight_core::attention::{EDIT_BATCH_SECS, WRITING_LOOKBACK_SECS};
        let conn = self.conn();
        let pending: Vec<(String, i64, String)> = conn
            .prepare_cached(
                "SELECT id, ts, json FROM events
                 WHERE batch_seq IS NULL AND kind = 'prompt_submitted' ORDER BY ts",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        // The last prompt measured just now: the one after it was measured without it.
        let mut found: Option<i64> = None;
        for (id, ts, json) in pending {
            let mut e: Event = serde_json::from_str(&json)?;
            if e.meta.input_secs.is_some() && found.is_none() {
                continue;
            }
            let previous: Option<i64> = conn
                .query_row(
                    "SELECT ts FROM events WHERE kind = 'prompt_submitted' AND ts < ?1
                 ORDER BY ts DESC LIMIT 1",
                    [ts],
                    |r| r.get(0),
                )
                .optional()?;
            if e.meta.input_secs.is_some() && previous != found {
                continue;
            }
            let next: Option<(i64, bool)> = conn
                .query_row(
                    "SELECT ts, batch_seq IS NOT NULL
                         AND json_extract(json, '$.meta.input_secs') IS NOT NULL
                     FROM events WHERE kind = 'prompt_submitted' AND ts > ?1
                     ORDER BY ts LIMIT 1",
                    [ts],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let lookback = WRITING_LOOKBACK_SECS * 1000;
            let edits = conn
                .prepare_cached(
                    "SELECT ts FROM events
                     WHERE kind = 'editor_activity' AND ts > ?1 AND ts < ?2
                       AND json_extract(json, '$.meta.typed_permille') > 0",
                )?
                .query_map(params![ts - lookback, ts + EDIT_BATCH_SECS * 1000], |r| {
                    r.get(0)
                })?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            let Some(written) = typed(&crate::writing::Prompt {
                at: ts,
                previous,
                taken_from: next.and_then(|(at, taken)| taken.then_some(at - lookback)),
                edits,
            }) else {
                continue;
            };
            if e.meta.input_secs.is_none() {
                found = Some(ts);
            }
            written.note(&mut e.meta);
            conn.execute(
                "UPDATE events SET json = ?2 WHERE id = ?1 AND batch_seq IS NULL",
                params![id, serde_json::to_string(&e)?],
            )?;
        }
        Ok(())
    }

    // ---- hash chain -------------------------------------------------------------

    /// Seal all pending events into new batches linked to the previous one, oldest first.
    /// Returns the last new batch's sequence number, or `None` if nothing was pending.
    pub fn seal_pending(&self) -> Result<Option<u64>> {
        let mut conn = self.conn();
        // On disk for good before anything is uploaded: a batch the server has and a power cut
        // took from here would leave the two chains apart forever. macOS only promises that
        // with `fullfsync`.
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "fullfsync", true)?;
        let sealed = seal_all(&mut conn);
        // Left on, they'd only make later writes slower.
        let _ = conn.pragma_update(None, "fullfsync", false);
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        sealed
    }

    pub fn chain_head(&self) -> Result<Option<ChainHead>> {
        let conn = self.conn();
        let head: Option<(i64, Vec<u8>, i64)> = conn
            .query_row(
                "SELECT seq, hash, last_ts FROM batches ORDER BY seq DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((seq, hash, last_ts)) = head else {
            return Ok(None);
        };
        let event_count: i64 = conn.query_row(
            "SELECT COALESCE(SUM(event_count), 0) FROM batches",
            [],
            |r| r.get(0),
        )?;
        let hash: Hash = hash
            .try_into()
            .map_err(|_| anyhow::anyhow!("corrupt batch hash"))?;
        Ok(Some(ChainHead {
            seq: seq as u64,
            hash: chain::to_hex(&hash),
            event_count: event_count as u64,
            last_event_ts: Some(ms_to_dt(last_ts)),
        }))
    }

    /// Hash of batch `seq`, if it exists.
    pub fn batch_hash(&self, seq: u64) -> Result<Option<Hash>> {
        let hash: Option<Vec<u8>> = self
            .conn()
            .query_row(
                "SELECT hash FROM batches WHERE seq = ?1",
                [seq as i64],
                |r| r.get(0),
            )
            .optional()?;
        hash.map(|h| Hash::try_from(h).map_err(|_| anyhow::anyhow!("corrupt batch hash")))
            .transpose()
    }

    /// The batches after `seq`, oldest first, with their events: as many as fit in
    /// `max_events` (always at least one, however large) and at most `max_batches`.
    pub fn batches_after(
        &self,
        seq: u64,
        max_events: usize,
        max_batches: usize,
    ) -> Result<Vec<Batch>> {
        let conn = self.conn();
        let heads: Vec<(i64, Vec<u8>, Vec<u8>, i64)> = conn
            .prepare(
                "SELECT seq, prev_hash, hash, event_count FROM batches
                 WHERE seq > ?1 ORDER BY seq LIMIT ?2",
            )?
            .query_map(params![seq as i64, max_batches as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<std::result::Result<_, _>>()?;

        let mut out = Vec::new();
        let mut events_so_far = 0usize;
        for (seq, prev, hash, count) in heads {
            let count = count.max(0) as usize;
            if !out.is_empty() && events_so_far + count > max_events {
                break;
            }
            events_so_far += count;
            out.push(Batch {
                seq: seq as u64,
                prev_hash: prev
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("corrupt hash"))?,
                hash: hash
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("corrupt hash"))?,
                events: batch_events(&conn, seq)?,
            });
        }
        Ok(out)
    }

    /// Whether the event is in a batch the server has taken. The server looks a snapshot's
    /// event up to check its picture, so a picture waits for its event.
    pub fn event_uploaded(&self, id: Uuid) -> Result<bool> {
        let uploaded: Option<bool> = self
            .conn()
            .query_row(
                "SELECT b.synced_at IS NOT NULL FROM events e JOIN batches b ON b.seq = e.batch_seq
                 WHERE e.id = ?1",
                params![id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(uploaded.unwrap_or(false))
    }

    pub fn mark_synced(&self, up_to_seq: u64) -> Result<()> {
        self.conn().execute(
            "UPDATE batches SET synced_at = ?1 WHERE seq <= ?2 AND synced_at IS NULL",
            params![Utc::now().timestamp_millis(), up_to_seq as i64],
        )?;
        Ok(())
    }

    /// Re-read every batch from disk and verify the whole chain.
    pub fn verify_chain(&self) -> Result<std::result::Result<u64, chain::ChainError>> {
        let conn = self.conn();
        let mut batches_stmt =
            conn.prepare("SELECT seq, prev_hash, hash FROM batches ORDER BY seq")?;
        let heads: Vec<(i64, Vec<u8>, Vec<u8>)> = batches_stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<_, _>>()?;

        let mut batches = Vec::with_capacity(heads.len());
        for (seq, prev, hash) in heads {
            let events = batch_events(&conn, seq)?;
            batches.push(Batch {
                seq: seq as u64,
                prev_hash: prev
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("corrupt hash"))?,
                hash: hash
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("corrupt hash"))?,
                events,
            });
        }
        Ok(chain::verify_chain(&batches).map(|()| batches.len() as u64))
    }

    pub fn last_sync_at(&self) -> Result<Option<DateTime<Utc>>> {
        self.kv_get_ms("last_sync_at")
    }

    // ---- someone else's turn (see `crate::owner`) ---------------------------------

    /// The newest event's row. Later ones get higher rows, whatever their time.
    pub fn last_event_row(&self) -> Result<i64> {
        Ok(self
            .conn()
            .query_row("SELECT COALESCE(MAX(rowid), 0) FROM events", [], |r| {
                r.get(0)
            })?)
    }

    /// Write a whole copy of this database to `path`: a file that isn't there, or is empty.
    pub fn copy_to(&self, path: &Path) -> Result<()> {
        let path = path.to_str().context("the data folder's name isn't text")?;
        self.conn().execute("VACUUM INTO ?1", [path])?;
        Ok(())
    }

    /// Empty this database of `old`'s history for `new`, in one transaction: the events up to
    /// row `up_to`, and everything made from them. What was recorded since stays, unsealed.
    /// The key hashes are made with goes too, so nobody can tell from them that two accounts
    /// share a computer. `last` runs once all of it worked and before it's final, and undoes
    /// it by failing; it can't use the database.
    pub fn start_over(
        &self,
        old: &str,
        new: &str,
        up_to: i64,
        last: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let owner: Option<String> = tx
            .query_row("SELECT value FROM kv WHERE key = ?1", [OWNER_KEY], |r| {
                r.get(0)
            })
            .optional()?;
        if owner.as_deref() != Some(old) {
            anyhow::bail!("another process changed whose history this is");
        }
        tx.execute("DELETE FROM events WHERE rowid <= ?1", [up_to])?;
        tx.execute("UPDATE events SET batch_seq = NULL", [])?;
        for table in [
            "batches",
            "ai_lines",
            "typed_lines",
            "repos",
            "day_cache",
            "day_summaries",
        ] {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        // What's left is about the computer, not about who uses it.
        tx.execute(
            "DELETE FROM kv
             WHERE key NOT IN ('credit_rules', 'browser_extension_seen', 'snoozed_until')
               AND substr(key, 1, length('git_hook_checked:')) <> 'git_hook_checked:'",
            [],
        )?;
        tx.execute(
            "INSERT INTO kv(key, value) VALUES(?1, ?2)",
            params![OWNER_KEY, new],
        )?;
        last()?;
        tx.commit()?;
        Ok(())
    }
}

/// Store `e`. A server that doesn't know checks refuses the whole upload over one, and a
/// sealed event can't be changed, so they're left out until it says it takes them (`checks`,
/// see [`CreditRules`](hindsight_core::api::CreditRules)).
fn insert_event_in(conn: &Connection, e: &Event, checks: bool) -> Result<()> {
    let bare;
    let e = if checks || e.meta.checks.is_empty() {
        e
    } else {
        let mut without = e.clone();
        without.meta.checks.clear();
        bare = without;
        &bare
    };
    let json = serde_json::to_string(e)?;
    let kind = serde_json::to_value(e.kind)?;
    conn.execute(
        "INSERT OR IGNORE INTO events(id, ts, kind, project, json) VALUES(?1, ?2, ?3, ?4, ?5)",
        params![
            e.id.to_string(),
            e.ts.timestamp_millis(),
            kind.as_str().unwrap_or_default(),
            e.project,
            json
        ],
    )?;
    Ok(())
}

/// Remember typed lines, inside the caller's transaction. See [`Db::add_typed_lines`].
fn add_typed_lines_in(
    conn: &Connection,
    project: &str,
    hashes: &[String],
    at: DateTime<Utc>,
) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO typed_lines(project, line_hash, available, typed_ts)
         VALUES(?1, ?2, 1, ?3)
         ON CONFLICT(project, line_hash) DO UPDATE
         SET available = min(available + 1, 1000), typed_ts = max(typed_ts, excluded.typed_ts)",
    )?;
    for h in hashes {
        stmt.execute(params![project, h, at.timestamp_millis()])?;
    }
    let cutoff = at - chrono::Duration::days(TYPED_LINES_KEPT_DAYS);
    conn.execute(
        "DELETE FROM typed_lines WHERE typed_ts < ?1",
        [cutoff.timestamp_millis()],
    )?;
    Ok(())
}

/// Seal everything pending, a batch of at most [`UPLOAD_CHUNK_EVENTS`] at a time: a long
/// stretch offline in one batch could be more than the server takes in one upload.
fn seal_all(conn: &mut Connection) -> Result<Option<u64>> {
    let mut last = None;
    while let Some(seq) = seal_batch(conn)? {
        last = Some(seq);
    }
    Ok(last)
}

fn seal_batch(conn: &mut Connection) -> Result<Option<u64>> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

    // The order `batch_events` reads them back in.
    let pending: Vec<(String, String)> = tx
        .prepare("SELECT id, json FROM events WHERE batch_seq IS NULL ORDER BY ts, id LIMIT ?1")?
        .query_map([UPLOAD_CHUNK_EVENTS as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let events = pending
        .iter()
        .map(|(_, json)| Ok(serde_json::from_str::<Event>(json)?))
        .collect::<Result<Vec<_>>>()?;
    let (Some(first), Some(last)) = (events.first(), events.last()) else {
        return Ok(None);
    };

    let head: Option<(i64, Vec<u8>)> = tx
        .query_row(
            "SELECT seq, hash FROM batches ORDER BY seq DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (seq, prev): (u64, Hash) = match head {
        Some((seq, hash)) => (
            seq as u64 + 1,
            Hash::try_from(hash).map_err(|_| anyhow::anyhow!("corrupt batch hash"))?,
        ),
        None => (1, GENESIS),
    };

    let hash = chain::batch_hash(&prev, &events);
    tx.execute(
        "INSERT INTO batches(seq, prev_hash, hash, event_count, first_ts, last_ts, created_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            seq as i64,
            prev.to_vec(),
            hash.to_vec(),
            events.len() as i64,
            first.ts.timestamp_millis(),
            last.ts.timestamp_millis(),
            Utc::now().timestamp_millis()
        ],
    )?;
    {
        let mut stmt = tx.prepare("UPDATE events SET batch_seq = ?1 WHERE id = ?2")?;
        for (id, _) in &pending {
            stmt.execute(params![seq as i64, id])?;
        }
    }
    tx.commit()?;
    Ok(Some(seq))
}

/// The events of batch `seq`, in the order they were hashed.
fn batch_events(conn: &Connection, seq: i64) -> Result<Vec<Event>> {
    let mut stmt = conn.prepare("SELECT json FROM events WHERE batch_seq = ?1 ORDER BY ts, id")?;
    let events = stmt
        .query_map([seq], |r| r.get::<_, String>(0))?
        .map(|row| Ok(serde_json::from_str::<Event>(&row?)?))
        .collect::<Result<Vec<_>>>()?;
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hindsight_core::{EventKind, Source};

    #[test]
    fn a_swap_only_replaces_what_was_read() {
        let db = Db::open_in_memory().unwrap();
        assert!(db.kv_swap("k", None, "a").unwrap());
        assert!(!db.kv_swap("k", None, "b").unwrap());
        assert!(!db.kv_swap("k", Some("x"), "b").unwrap());
        assert!(db.kv_swap("k", Some("a"), "b").unwrap());
        assert_eq!(db.kv_get("k").unwrap().as_deref(), Some("b"));
    }

    fn ev(secs: i64, kind: EventKind) -> Event {
        Event::new(
            Utc.timestamp_opt(secs, 0).unwrap(),
            Source::ClaudeCode,
            kind,
        )
    }

    #[test]
    fn kv_roundtrip() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.kv_get("a").unwrap(), None);
        db.kv_set("a", "1").unwrap();
        db.kv_set("a", "2").unwrap();
        assert_eq!(db.kv_get("a").unwrap().as_deref(), Some("2"));
    }

    #[test]
    fn hasher_key_is_stable() {
        let db = Db::open_in_memory().unwrap();
        let a = db.hasher().unwrap().hash("x");
        let b = db.hasher().unwrap().hash("x");
        assert_eq!(a, b);
    }

    #[test]
    fn checks_wait_for_a_server_that_takes_them() {
        use hindsight_core::{Check, CheckResult, CheckTool};
        let db = Db::open_in_memory().unwrap();
        let mut e = ev(100, EventKind::ToolUsed);
        e.meta.tool_name = Some("Bash".into());
        e.meta.checks = vec![Check {
            tool: CheckTool::CargoTest,
            target: None,
            apart: false,
            result: CheckResult::Passed,
        }];
        let stored = |db: &Db, e: &Event| {
            db.insert_event(e).unwrap();
            let all = db.events_since(Utc.timestamp_opt(50, 0).unwrap()).unwrap();
            all.into_iter().find(|s| s.id == e.id).unwrap()
        };
        let mut without = e.clone();
        without.meta.checks.clear();
        // Before the first sync, and with a server from before checks.
        assert_eq!(stored(&db, &e), without);
        let older = r#"{"window_s":35,"confirm_s":20,"testing":true,"previews":true}"#;
        crate::sync::save_rules(&db, serde_json::from_str(older).unwrap()).unwrap();
        e.id = uuid::Uuid::now_v7();
        without.id = e.id;
        assert_eq!(stored(&db, &e), without);
        assert!(!serde_json::to_string(&without).unwrap().contains("checks"));
        // Once it says it takes them.
        crate::sync::save_rules(&db, hindsight_core::api::CreditRules::default()).unwrap();
        e.id = uuid::Uuid::now_v7();
        assert_eq!(stored(&db, &e), e);
    }

    #[test]
    fn insert_is_idempotent_and_queryable() {
        let db = Db::open_in_memory().unwrap();
        let e = ev(100, EventKind::PromptSubmitted);
        db.insert_event(&e).unwrap();
        db.insert_event(&e).unwrap();
        assert_eq!(db.event_count().unwrap(), 1);
        assert_eq!(
            db.events_since(Utc.timestamp_opt(50, 0).unwrap())
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            db.events_since(Utc.timestamp_opt(150, 0).unwrap())
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn sealing_builds_a_verifiable_chain() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.seal_pending().unwrap(), None);
        assert!(db.chain_head().unwrap().is_none());

        db.insert_event(&ev(1, EventKind::PromptSubmitted)).unwrap();
        db.insert_event(&ev(2, EventKind::ToolUsed)).unwrap();
        assert_eq!(db.pending_count().unwrap(), 2);
        assert_eq!(db.seal_pending().unwrap(), Some(1));
        // Sealed, but still only here.
        assert_eq!(db.pending_count().unwrap(), 2);
        db.mark_synced(1).unwrap();
        assert_eq!(db.pending_count().unwrap(), 0);

        db.insert_event(&ev(3, EventKind::AgentRunFinished))
            .unwrap();
        assert_eq!(db.pending_count().unwrap(), 1);
        assert_eq!(db.seal_pending().unwrap(), Some(2));
        assert_eq!(db.pending_count().unwrap(), 1);

        let head = db.chain_head().unwrap().unwrap();
        assert_eq!(head.seq, 2);
        assert_eq!(head.event_count, 3);
        assert_eq!(head.hash.len(), 64);
        assert_eq!(db.verify_chain().unwrap(), Ok(2));
    }

    #[test]
    fn a_long_stretch_is_sealed_in_batches_the_server_takes() {
        let db = Db::open_in_memory().unwrap();
        let total = UPLOAD_CHUNK_EVENTS * 2 + 10;
        // Newest first, and several in the same millisecond, so only the ids order those.
        let events: Vec<Event> = (0..total)
            .rev()
            .map(|i| ev((i / 7) as i64, EventKind::UserActive))
            .collect();
        db.insert_editor_reports(&events, &[]).unwrap();
        assert_eq!(db.seal_pending().unwrap(), Some(3));
        let all = db.batches_after(0, usize::MAX, 100).unwrap();
        assert_eq!(
            all.iter().map(|b| b.events.len()).collect::<Vec<_>>(),
            [UPLOAD_CHUNK_EVENTS, UPLOAD_CHUNK_EVENTS, 10]
        );
        assert_eq!(chain::verify_chain(&all), Ok(()));
        assert_eq!(db.verify_chain().unwrap(), Ok(3));
        let times: Vec<_> = all.iter().flat_map(|b| &b.events).map(|e| e.ts).collect();
        assert!(times.is_sorted(), "oldest first");
        // One upload each.
        let chunk = db.batches_after(0, UPLOAD_CHUNK_EVENTS, 100).unwrap();
        assert_eq!(chunk.len(), 1);
        assert_eq!(db.seal_pending().unwrap(), None);
    }

    #[test]
    fn sealing_waits_for_the_disk_and_nothing_else_does() {
        let dir = std::env::temp_dir().join(format!("hindsight-db-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("t.db")).unwrap();
        let synchronous = |db: &Db| -> i64 {
            db.conn()
                .query_row("PRAGMA synchronous", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(synchronous(&db), 1, "NORMAL");
        db.insert_event(&ev(1, EventKind::Commit)).unwrap();
        assert_eq!(db.seal_pending().unwrap(), Some(1));
        assert_eq!(synchronous(&db), 1);
        // Also after an error: an event nothing can read.
        db.insert_event(&ev(2, EventKind::Commit)).unwrap();
        db.conn()
            .execute("UPDATE events SET json = '{' WHERE batch_seq IS NULL", [])
            .unwrap();
        assert!(db.seal_pending().is_err());
        assert_eq!(synchronous(&db), 1);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_editor_report_is_stored_whole_or_not_at_all() {
        let db = Db::open_in_memory().unwrap();
        let at = Utc.timestamp_opt(1_800_000_000, 0).unwrap();
        let typed = [("p".to_string(), at, vec!["a".to_string(), "b".to_string()])];
        let events = [
            ev(1, EventKind::EditorActivity),
            ev(2, EventKind::EditorActivity),
        ];
        db.conn()
            .execute_batch(
                "CREATE TRIGGER full BEFORE INSERT ON typed_lines WHEN NEW.line_hash = 'b'
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END",
            )
            .unwrap();
        assert!(db.insert_editor_reports(&events, &typed).is_err());
        assert_eq!(db.event_count().unwrap(), 0);
        assert_eq!(db.claim_typed_lines("p", &["a".into()]).unwrap(), 0);

        db.conn().execute_batch("DROP TRIGGER full").unwrap();
        db.insert_editor_reports(&events, &typed).unwrap();
        assert_eq!(db.event_count().unwrap(), 2);
        let both = ["a".to_string(), "b".to_string()];
        assert_eq!(db.claim_typed_lines("p", &both).unwrap(), 2);
    }

    #[test]
    fn starting_over_keeps_only_what_came_later_and_what_the_computer_knows() {
        let db = Db::open_in_memory().unwrap();
        let at = Utc.timestamp_opt(1_800_000_000, 0).unwrap();
        let hash = |db: &Db| db.hasher().unwrap().hash("x");
        db.kv_set(OWNER_KEY, "ada").unwrap();
        for e in [ev(100, EventKind::Commit), ev(200, EventKind::Commit)] {
            db.insert_event(&e).unwrap();
        }
        db.seal_pending().unwrap();
        db.insert_ai_lines("p", &["a".into()], at).unwrap();
        db.add_typed_lines("p", &["t".into()], at).unwrap();
        db.upsert_repo("p", "/repo").unwrap();
        db.day_cache_set("2026-11-10", 1, "{}").unwrap();
        db.set_summary("2026-11-10", "You wrote things.").unwrap();
        let theirs = [
            "summaries",
            "settings_changed_at",
            "pictures_synced",
            "last_sync_at",
        ];
        let the_computers = [
            "credit_rules",
            "browser_extension_seen",
            "snoozed_until",
            "git_hook_checked:/repo",
        ];
        for key in theirs.iter().chain(&the_computers) {
            db.kv_set(key, "1").unwrap();
        }
        let before = hash(&db);

        let up_to = db.last_event_row().unwrap();
        // Recorded meanwhile, about an earlier time, and sealed by another process.
        let later = ev(50, EventKind::ToolUsed);
        db.insert_event(&later).unwrap();
        db.seal_pending().unwrap();

        // Someone else's to begin with, or the last step failing: nothing changes.
        assert!(db.start_over("eve", "bob", up_to, || Ok(())).is_err());
        assert!(db
            .start_over("ada", "bob", up_to, || anyhow::bail!("no"))
            .is_err());
        assert_eq!(db.event_count().unwrap(), 3);
        assert_eq!(db.verify_chain().unwrap(), Ok(2));
        assert_eq!(hash(&db), before);
        assert_eq!(db.kv_get(OWNER_KEY).unwrap().as_deref(), Some("ada"));

        db.start_over("ada", "bob", up_to, || Ok(())).unwrap();
        assert_eq!(db.kv_get(OWNER_KEY).unwrap().as_deref(), Some("bob"));
        assert_eq!(
            db.events_since(DateTime::UNIX_EPOCH).unwrap(),
            std::slice::from_ref(&later)
        );
        assert_eq!(db.pending_count().unwrap(), 1);
        assert!(db.chain_head().unwrap().is_none());
        assert!(db.kept_by_hour().unwrap().is_empty());
        assert!(db
            .projects_with_unchecked_lines(Utc::now())
            .unwrap()
            .is_empty());
        assert_eq!(db.claim_typed_lines("p", &["t".into()]).unwrap(), 0);
        assert!(db.repos().unwrap().is_empty());
        assert_eq!(db.day_cache_get("2026-11-10", 1).unwrap(), None);
        assert!(db.summaries().unwrap().is_empty());
        for key in theirs {
            assert_eq!(db.kv_get(key).unwrap(), None, "{key}");
        }
        for key in the_computers {
            assert_eq!(db.kv_get(key).unwrap().as_deref(), Some("1"), "{key}");
        }
        assert_ne!(hash(&db), before);
        // The chain starts again from nothing.
        assert_eq!(db.seal_pending().unwrap(), Some(1));
        assert_eq!(db.verify_chain().unwrap(), Ok(1));
        assert_eq!(db.batches_after(0, 10, 10).unwrap()[0].events, [later]);
    }

    #[test]
    fn tampering_with_a_stored_event_breaks_verification() {
        let db = Db::open_in_memory().unwrap();
        db.insert_event(&ev(1, EventKind::PromptSubmitted)).unwrap();
        db.seal_pending().unwrap();
        db.conn()
            .execute(
                "UPDATE events SET json = replace(json, 'prompt_submitted', 'commit')",
                [],
            )
            .unwrap();
        assert!(db.verify_chain().unwrap().is_err());
    }

    #[test]
    fn batches_after_returns_verifiable_chunks() {
        let db = Db::open_in_memory().unwrap();
        for (i, n) in [2, 3, 1].into_iter().enumerate() {
            for k in 0..n {
                db.insert_event(&ev((i * 10 + k) as i64, EventKind::UserActive))
                    .unwrap();
            }
            db.seal_pending().unwrap();
        }
        // All three batches (6 events) fit.
        let all = db.batches_after(0, 100, 100).unwrap();
        assert_eq!(all.iter().map(|b| b.seq).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(chain::verify_chain(&all), Ok(()));
        assert_eq!(db.batch_hash(2).unwrap(), Some(all[1].hash));
        assert_eq!(db.batch_hash(9).unwrap(), None);

        // An event budget of 4 fits batch 1 (2) but not batch 2 (3 more).
        let chunk = db.batches_after(0, 4, 100).unwrap();
        assert_eq!(chunk.iter().map(|b| b.seq).collect::<Vec<_>>(), [1]);
        // A batch larger than the budget still goes out on its own.
        let big = db.batches_after(1, 1, 100).unwrap();
        assert_eq!(
            big.iter()
                .map(|b| (b.seq, b.events.len()))
                .collect::<Vec<_>>(),
            [(2, 3)]
        );
        // The batch limit applies too, and nothing comes after the head.
        assert_eq!(db.batches_after(0, 100, 2).unwrap().len(), 2);
        assert!(db.batches_after(3, 100, 100).unwrap().is_empty());
    }

    #[test]
    fn ai_lines_are_checked_once() {
        let db = Db::open_in_memory().unwrap();
        let t = |s| Utc.timestamp_opt(s, 0).unwrap();
        db.insert_ai_lines("p", &["a".into(), "b".into()], t(100))
            .unwrap();
        db.insert_ai_lines("p", &["a".into()], t(5000)).unwrap(); // keeps its first date
        assert_eq!(db.projects_with_unchecked_lines(t(200)).unwrap(), ["p"]);
        let mut lines = db.unchecked_lines("p", t(200)).unwrap();
        lines.sort();
        assert_eq!(lines, ["a", "b"]);
        db.set_kept("p", &[("a".into(), true), ("b".into(), false)])
            .unwrap();
        assert!(db.unchecked_lines("p", t(200)).unwrap().is_empty());
        let by_hour = db.kept_by_hour().unwrap();
        assert_eq!(by_hour.len(), 1);
        assert_eq!((by_hour[0].2, by_hour[0].3), (2, 1));
    }

    #[test]
    fn a_typed_line_credits_one_committed_copy() {
        let db = Db::open_in_memory().unwrap();
        let t = |s| Utc.timestamp_opt(s, 0).unwrap();
        db.add_typed_lines("p", &["a".into(), "b".into()], t(1_000_000))
            .unwrap();
        db.add_typed_lines("p", &["a".into()], t(1_000_100))
            .unwrap(); // typed twice
        let h = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Another project's commit doesn't see them.
        assert_eq!(db.claim_typed_lines("q", &h(&["a", "b"])).unwrap(), 0);
        // Three copies of `a`, typed twice: two are yours. `c` was never typed.
        assert_eq!(
            db.claim_typed_lines("p", &h(&["a", "a", "a", "b", "c"]))
                .unwrap(),
            3
        );
        // All claimed: the same lines again are not yours.
        assert_eq!(db.claim_typed_lines("p", &h(&["a", "b"])).unwrap(), 0);
    }

    #[test]
    fn typed_lines_never_committed_are_forgotten() {
        let db = Db::open_in_memory().unwrap();
        let day = |d: i64| Utc.timestamp_opt(1_800_000_000 + d * 86_400, 0).unwrap();
        db.add_typed_lines("p", &["old".into()], day(0)).unwrap();
        db.add_typed_lines("p", &["new".into()], day(TYPED_LINES_KEPT_DAYS + 1))
            .unwrap();
        let h = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(db.claim_typed_lines("p", &h(&["old", "new"])).unwrap(), 1);
    }

    #[test]
    fn last_event_ts_filters_by_kind_and_source() {
        let db = Db::open_in_memory().unwrap();
        db.insert_event(&ev(10, EventKind::PromptSubmitted))
            .unwrap();
        let mut e = ev(20, EventKind::EditorActivity);
        e.source = Source::Editor;
        db.insert_event(&e).unwrap();
        let ts = |s| Some(Utc.timestamp_opt(s, 0).unwrap());
        assert_eq!(
            db.last_event_ts(&["editor_activity"], Some(&Source::Editor))
                .unwrap(),
            ts(20)
        );
        assert_eq!(
            db.last_event_ts(&["editor_activity"], Some(&Source::Browser))
                .unwrap(),
            None
        );
        let mut oc = ev(30, EventKind::ToolUsed);
        oc.source = Source::opencode();
        db.insert_event(&oc).unwrap();
        assert_eq!(
            db.last_event_ts(&["tool_used"], Some(&Source::opencode()))
                .unwrap(),
            ts(30)
        );
        assert_eq!(
            db.last_event_ts(&["tool_used"], Some(&Source::ClaudeCode))
                .unwrap(),
            None
        );
        assert_eq!(
            db.last_event_ts(&["prompt_submitted", "editor_activity"], None)
                .unwrap(),
            ts(20)
        );
    }

    #[test]
    fn mark_synced_sets_timestamp() {
        let db = Db::open_in_memory().unwrap();
        db.insert_event(&ev(1, EventKind::Commit)).unwrap();
        let seq = db.seal_pending().unwrap().unwrap();
        db.mark_synced(seq).unwrap();
        let n: i64 = db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM batches WHERE synced_at IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }
}
