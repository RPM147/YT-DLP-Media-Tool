use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Local, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

const META_LEGACY_HISTORY_IMPORTED: &str = "legacy_history_imported";

const MIGRATION_V1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS app_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS queue_items (
    id TEXT PRIMARY KEY,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    options_json TEXT NOT NULL,
    status TEXT NOT NULL,
    progress_pct REAL NOT NULL DEFAULT 0.0,
    error_msg TEXT,
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_queue_items_sort
    ON queue_items(sort_order ASC, created_at ASC);

CREATE TABLE IF NOT EXISTS download_history (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    ext TEXT NOT NULL DEFAULT '',
    size_mb REAL NOT NULL DEFAULT 0.0,
    output_dir TEXT NOT NULL DEFAULT '',
    file_path TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_download_history_created
    ON download_history(created_at DESC);

CREATE TABLE IF NOT EXISTS transcript_queue (
    id TEXT PRIMARY KEY,
    url TEXT NOT NULL,
    request_json TEXT NOT NULL,
    status TEXT NOT NULL,
    error_msg TEXT,
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_transcript_queue_sort
    ON transcript_queue(sort_order ASC, created_at ASC);

CREATE TABLE IF NOT EXISTS transcript_jobs (
    id TEXT PRIMARY KEY,
    channel_name TEXT NOT NULL,
    url TEXT NOT NULL,
    output_dir TEXT NOT NULL,
    output_format TEXT NOT NULL,
    processed_count INTEGER NOT NULL DEFAULT 0,
    skipped_count INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    report_path TEXT,
    index_path TEXT,
    videos_json_path TEXT,
    videos_csv_path TEXT,
    created_at TEXT NOT NULL,
    finished_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_transcript_jobs_created
    ON transcript_jobs(created_at DESC);
"#;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryEntry {
    pub id: String,
    pub title: String,
    pub url: String,
    pub ext: String,
    pub size_mb: f64,
    pub output_dir: String,
    pub file_path: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewHistoryEntry {
    pub title: String,
    pub url: String,
    pub ext: String,
    pub size_mb: f64,
    pub output_dir: String,
    pub file_path: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueueItemRecord {
    pub id: String,
    pub url: String,
    pub title: String,
    pub options_json: String,
    pub status: String,
    pub progress_pct: f64,
    #[serde(default)]
    pub failed_count: usize,
    #[serde(default)]
    pub existing_file_count: usize,
    /// Automatic retries used so far.
    #[serde(default)]
    pub retry_count: u32,
    /// Unix milliseconds before which a queued item must not start.
    #[serde(default)]
    pub retry_at: Option<i64>,
    pub error_msg: Option<String>,
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptQueueRecord {
    pub id: String,
    pub url: String,
    pub request_json: String,
    pub status: String,
    pub error_msg: Option<String>,
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptJobRecord {
    pub id: String,
    pub channel_name: String,
    pub url: String,
    pub output_dir: String,
    pub output_format: String,
    pub processed_count: i64,
    pub skipped_count: i64,
    pub status: String,
    pub report_path: Option<String>,
    pub index_path: Option<String>,
    pub videos_json_path: Option<String>,
    pub videos_csv_path: Option<String>,
    pub created_at: String,
    pub finished_at: Option<String>,
}

/// Thread-safe SQLite repository backed by bundled `rusqlite` in WAL mode.
#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

impl Database {
    /// Opens or creates a file-backed SQLite database in WAL mode, applies pending
    /// schema migrations, and recovers interrupted in-progress queue items.
    pub fn open(path: &Path) -> AppResult<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::initialize(conn, true)
    }

    /// Opens an in-memory SQLite database with the full schema applied (for tests).
    pub fn open_in_memory() -> AppResult<Self> {
        let conn = Connection::open_in_memory()?;
        Self::initialize(conn, false)
    }

    fn initialize(mut conn: Connection, enable_wal: bool) -> AppResult<Self> {
        if enable_wal {
            conn.pragma_update(None, "journal_mode", "WAL")?;
            conn.pragma_update(None, "synchronous", "NORMAL")?;
        }
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5_000i64)?;

        conn.create_scalar_function(
            "unicode_contains",
            2,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| {
                let haystack: String = ctx.get(0)?;
                let needle_folded: String = ctx.get(1)?;
                Ok(unicode_fold(&haystack).contains(&needle_folded))
            },
        )?;

        apply_migrations(&mut conn)?;

        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        let _ = db.recover_interrupted_queue_items()?;
        let _ = db.recover_interrupted_transcript_queue()?;
        Ok(db)
    }

    pub(super) fn lock_conn(&self) -> AppResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| AppError::Internal("SQLite connection mutex poisoned".to_string()))
    }

    pub fn journal_mode(&self) -> AppResult<String> {
        let conn = self.lock_conn()?;
        let mode: String = conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        Ok(mode)
    }

    pub fn applied_migrations(&self) -> AppResult<Vec<i64>> {
        let conn = self.lock_conn()?;
        let mut stmt =
            conn.prepare("SELECT version FROM schema_migrations ORDER BY version ASC")?;
        let versions = stmt
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<i64>, _>>()?;
        Ok(versions)
    }

    /// Imports `~/.mediafetch_history.json` once on first launch. Subsequent launches
    /// (even after `clear_history`) will not re-import legacy entries.
    pub fn import_legacy_history_once(
        &self,
        legacy_history_path: &Path,
        max_history: Option<u32>,
    ) -> AppResult<usize> {
        let mut conn = self.lock_conn()?;

        let already_imported: Option<String> = conn
            .query_row(
                "SELECT value FROM app_meta WHERE key = ?1",
                params![META_LEGACY_HISTORY_IMPORTED],
                |row| row.get(0),
            )
            .optional()?;

        if already_imported.is_some() {
            return Ok(0);
        }

        let mut parsed_entries = if legacy_history_path.is_file() {
            fs::read_to_string(legacy_history_path)
                .ok()
                .map(|raw| parse_legacy_history_entries(&raw))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        // Respect max_history upfront (legacy array is newest-first) so `inserted`
        // matches the exact number of persisted rows.
        if let Some(limit) = max_history {
            parsed_entries.truncate(limit.max(1) as usize);
        }

        let tx = conn.transaction()?;
        let mut inserted = 0usize;

        // Legacy history is stored newest-first; insert in reverse order so both
        // `created_at DESC` and `rowid DESC` preserve the original ordering.
        for entry in parsed_entries.into_iter().rev() {
            let id = Uuid::new_v4().to_string();
            let created_at = entry
                .created_at
                .as_deref()
                .map(normalize_timestamp)
                .unwrap_or_else(now_utc_iso);
            let size_mb = sanitize_non_negative_f64(entry.size_mb);
            tx.execute(
                "INSERT INTO download_history
                    (id, title, url, ext, size_mb, output_dir, file_path, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id,
                    entry.title,
                    entry.url,
                    entry.ext,
                    size_mb,
                    entry.output_dir,
                    entry.file_path,
                    created_at,
                ],
            )?;
            inserted += 1;
        }

        if let Some(limit) = max_history {
            trim_history_tx(&tx, limit)?;
        }

        tx.execute(
            "INSERT OR REPLACE INTO app_meta (key, value) VALUES (?1, '1')",
            params![META_LEGACY_HISTORY_IMPORTED],
        )?;
        tx.commit()?;

        Ok(inserted)
    }

    pub fn add_history_entry(
        &self,
        entry: &NewHistoryEntry,
        max_history: Option<u32>,
    ) -> AppResult<HistoryEntry> {
        self.record_download(entry, max_history, false)?
            .ok_or_else(|| AppError::Validation("Missing history entry".into()))
    }

    pub fn record_download(
        &self,
        entry: &NewHistoryEntry,
        max_history: Option<u32>,
        existing_file: bool,
    ) -> AppResult<Option<HistoryEntry>> {
        let mut conn = self.lock_conn()?;
        let id = Uuid::new_v4().to_string();
        let created_at = entry
            .created_at
            .as_deref()
            .map(normalize_timestamp)
            .unwrap_or_else(now_utc_iso);
        let size_mb = sanitize_non_negative_f64(entry.size_mb);

        let tx = conn.transaction()?;
        if existing_file
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM download_history WHERE file_path = ?1)",
                params![entry.file_path],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(None);
        }
        tx.execute(
            "INSERT INTO download_history
                (id, title, url, ext, size_mb, output_dir, file_path, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                entry.title,
                entry.url,
                entry.ext,
                size_mb,
                entry.output_dir,
                entry.file_path,
                created_at,
            ],
        )?;
        if let Some(limit) = max_history {
            trim_history_tx(&tx, limit)?;
        }
        tx.commit()?;

        Ok(Some(HistoryEntry {
            id,
            title: entry.title.clone(),
            url: entry.url.clone(),
            ext: entry.ext.clone(),
            size_mb,
            output_dir: entry.output_dir.clone(),
            file_path: entry.file_path.clone(),
            created_at,
        }))
    }

    pub fn list_history(
        &self,
        query: Option<&str>,
        limit: Option<u32>,
    ) -> AppResult<Vec<HistoryEntry>> {
        let conn = self.lock_conn()?;
        let effective_limit = i64::from(limit.unwrap_or(500).clamp(1, 10_000));
        let trimmed_query = query.map(str::trim).filter(|q| !q.is_empty());

        let rows = if let Some(q) = trimmed_query {
            let folded = unicode_fold(q);
            let mut stmt = conn.prepare_cached(
                "SELECT id, title, url, ext, size_mb, output_dir, file_path, created_at
                 FROM download_history
                 WHERE unicode_contains(title, ?1)
                    OR unicode_contains(url, ?1)
                    OR unicode_contains(ext, ?1)
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT ?2",
            )?;
            let mapped = stmt.query_map(params![folded, effective_limit], map_history_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        } else {
            let mut stmt = conn.prepare_cached(
                "SELECT id, title, url, ext, size_mb, output_dir, file_path, created_at
                 FROM download_history
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT ?1",
            )?;
            let mapped = stmt.query_map(params![effective_limit], map_history_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        Ok(rows)
    }

    pub fn get_history_entry(&self, id: &str) -> AppResult<Option<HistoryEntry>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, title, url, ext, size_mb, output_dir, file_path, created_at
             FROM download_history WHERE id = ?1",
        )?;
        Ok(stmt.query_row([id], map_history_row).optional()?)
    }

    pub fn delete_history_entry(&self, id: &str) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let changed = conn.execute("DELETE FROM download_history WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    pub fn clear_history(&self) -> AppResult<usize> {
        let conn = self.lock_conn()?;
        let removed = conn.execute("DELETE FROM download_history", [])?;
        Ok(removed)
    }

    pub fn insert_queue_item(
        &self,
        url: &str,
        title: &str,
        options_json: &str,
        status: &str,
        sort_order: i64,
    ) -> AppResult<QueueItemRecord> {
        let conn = self.lock_conn()?;
        let id = Uuid::new_v4().to_string();
        let now = now_utc_iso();
        conn.execute(
            "INSERT INTO queue_items
                (id, url, title, options_json, status, progress_pct, error_msg, sort_order, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0.0, NULL, ?6, ?7, ?8)",
            params![id, url, title, options_json, status, sort_order, now, now],
        )?;
        Ok(QueueItemRecord {
            id,
            url: url.to_string(),
            title: title.to_string(),
            options_json: options_json.to_string(),
            status: status.to_string(),
            progress_pct: 0.0,
            failed_count: 0,
            existing_file_count: 0,
            retry_count: 0,
            retry_at: None,
            error_msg: None,
            sort_order,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn append_queue_item(
        &self,
        url: &str,
        title: &str,
        options_json: &str,
        status: &str,
    ) -> AppResult<QueueItemRecord> {
        self.append_queue_item_with_origin(url, title, options_json, status, false)
    }

    /// An automatic item belongs to unattended work even while waiting for space.
    /// An explicit stop resets started, but leaves the origin intact.
    pub fn append_queue_item_with_origin(
        &self,
        url: &str,
        title: &str,
        options_json: &str,
        status: &str,
        automatic: bool,
    ) -> AppResult<QueueItemRecord> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sort_order: i64 = tx.query_row(
            "SELECT COALESCE(MAX(sort_order) + 1, 0) FROM queue_items",
            [],
            |row| row.get(0),
        )?;
        let id = Uuid::new_v4().to_string();
        let now = now_utc_iso();
        tx.execute(
            "INSERT INTO queue_items
                (id, url, title, options_json, status, progress_pct, error_msg, sort_order, created_at, updated_at, automatic, started)
             VALUES (?1, ?2, ?3, ?4, ?5, 0.0, NULL, ?6, ?7, ?8, ?9, ?9)",
            params![id, url, title, options_json, status, sort_order, now, now, automatic],
        )?;
        tx.commit()?;
        Ok(QueueItemRecord {
            id,
            url: url.to_string(),
            title: title.to_string(),
            options_json: options_json.to_string(),
            status: status.to_string(),
            progress_pct: 0.0,
            failed_count: 0,
            existing_file_count: 0,
            retry_count: 0,
            retry_at: None,
            error_msg: None,
            sort_order,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn get_queue_item(&self, id: &str) -> AppResult<Option<QueueItemRecord>> {
        let conn = self.lock_conn()?;
        let item = conn
            .query_row(
                "SELECT id, url, title, options_json, status, progress_pct, error_msg, sort_order, created_at, updated_at, failed_count, existing_file_count, retry_count, retry_at
                 FROM queue_items
                 WHERE id = ?1",
                params![id],
                map_queue_row,
            )
            .optional()?;
        Ok(item)
    }

    pub fn list_queue_items(&self) -> AppResult<Vec<QueueItemRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, url, title, options_json, status, progress_pct, error_msg, sort_order, created_at, updated_at, failed_count, existing_file_count, retry_count, retry_at
             FROM queue_items
             ORDER BY sort_order ASC, created_at ASC, rowid ASC",
        )?;
        let items = stmt
            .query_map([], map_queue_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(items)
    }

    pub fn automatic_queue_folders(&self) -> AppResult<Vec<(String, String)>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, CASE WHEN json_valid(options_json) THEN json_extract(options_json, '$.output_dir') END
             FROM queue_items
             WHERE status = 'queued' AND automatic = 1 ORDER BY id",
        )?;
        Ok(stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn release_automatic(&self, id: Option<&str>) -> AppResult<usize> {
        Ok(self.lock_conn()?.execute(
            "UPDATE queue_items SET automatic = 0
             WHERE status = 'queued' AND automatic = 1 AND (?1 IS NULL OR id = ?1)",
            [id],
        )?)
    }

    pub fn has_queued_items(&self, held: &[String]) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let exists: i64 = conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM queue_items WHERE status = 'queued'
                AND id NOT IN (SELECT value FROM json_each(?1)))",
            )?
            .query_row([serde_json::to_string(held)?], |row| row.get(0))?;
        Ok(exists != 0)
    }

    /// Whether an item waits that was not part of a running queue. The queue that closing the app
    /// interrupted is not left waiting by the user.
    pub fn has_parked_queue_items(&self, added: &[String], scheduled: bool) -> AppResult<bool> {
        let parked = self
            .lock_conn()?
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM queue_items
                 WHERE status = 'queued' AND (started = 0 OR ?2)
                 AND ((?2 AND automatic = 1) OR id NOT IN (SELECT value FROM json_each(?1))))",
            )?
            .query_row(params![serde_json::to_string(added)?, scheduled], |row| {
                row.get(0)
            })?;
        Ok(parked)
    }

    /// Remembers across restarts whether the waiting items belong to a running queue.
    pub fn mark_queue_started(&self, started: bool) -> AppResult<()> {
        self.lock_conn()?.execute(
            "UPDATE queue_items SET started = ?1 WHERE status = 'queued' AND started <> ?1",
            [started],
        )?;
        Ok(())
    }

    /// Earliest Unix millisecond at which a queued item may start, or `None` without queued items.
    pub fn next_queued_ready_at(&self, held: &[String]) -> AppResult<Option<i64>> {
        let conn = self.lock_conn()?;
        let ready_at = conn
            .prepare_cached(
                "SELECT MIN(COALESCE(retry_at, 0)) FROM queue_items WHERE status = 'queued'
                 AND id NOT IN (SELECT value FROM json_each(?1))",
            )?
            .query_row([serde_json::to_string(held)?], |row| row.get(0))?;
        Ok(ready_at)
    }

    /// Returns a failed download to the queue without letting it start before `retry_at`.
    /// `false` means that the item was removed in the meantime.
    pub fn schedule_queue_item_retry(
        &self,
        id: &str,
        retry_count: u32,
        retry_at: i64,
        error_msg: &str,
    ) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let changed = conn.execute(
            "UPDATE queue_items
             SET status = 'queued', progress_pct = 0.0, retry_count = ?2, retry_at = ?3, error_msg = ?4, updated_at = ?5
             WHERE id = ?1 AND status = 'downloading'",
            params![id, retry_count, retry_at, error_msg, now_utc_iso()],
        )?;
        Ok(changed > 0)
    }

    /// A run that the user starts gives every waiting item a fresh set of retries.
    pub fn clear_queue_retry_waits(&self) -> AppResult<()> {
        self.lock_conn()?.execute(
            "UPDATE queue_items SET retry_count = 0, retry_at = NULL, error_msg = NULL
             WHERE status = 'queued' AND (retry_count > 0 OR retry_at IS NOT NULL)",
            [],
        )?;
        Ok(())
    }

    pub fn claim_next_queued_item(&self, held: &[String]) -> AppResult<Option<QueueItemRecord>> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let next = tx
            .query_row(
                "SELECT id, url, title, options_json, status, progress_pct, error_msg, sort_order, created_at, updated_at, failed_count, existing_file_count, retry_count, retry_at
                 FROM queue_items
                 WHERE status = 'queued' AND (retry_at IS NULL OR retry_at <= ?1)
                 AND id NOT IN (SELECT value FROM json_each(?2))
                 ORDER BY sort_order ASC, created_at ASC, rowid ASC
                 LIMIT 1",
                params![Utc::now().timestamp_millis(),serde_json::to_string(held)?],
                map_queue_row,
            )
            .optional()?;

        let Some(mut item) = next else {
            tx.commit()?;
            return Ok(None);
        };

        let now = now_utc_iso();
        tx.execute(
            "UPDATE queue_items
             SET status = 'downloading', started = 1, progress_pct = 0.0, failed_count = 0, existing_file_count = 0, retry_at = NULL, error_msg = NULL, updated_at = ?2
             WHERE id = ?1",
            params![item.id, now],
        )?;
        tx.commit()?;

        item.status = "downloading".to_string();
        item.progress_pct = 0.0;
        item.failed_count = 0;
        item.existing_file_count = 0;
        item.retry_at = None;
        item.error_msg = None;
        item.updated_at = now;
        Ok(Some(item))
    }

    pub fn update_queue_item_status(
        &self,
        id: &str,
        status: &str,
        progress_pct: f64,
        error_msg: Option<&str>,
    ) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let now = now_utc_iso();
        let progress_pct = sanitize_progress_pct(progress_pct);
        let changed = conn.execute(
            "UPDATE queue_items
             SET status = ?2, progress_pct = ?3, error_msg = ?4, updated_at = ?5, failed_count = 0, existing_file_count = 0, retry_count = 0, retry_at = NULL
             WHERE id = ?1",
            params![id, status, progress_pct, error_msg, now],
        )?;
        Ok(changed > 0)
    }

    pub fn complete_queue_item(
        &self,
        id: &str,
        failed_count: usize,
        existing_file_count: usize,
    ) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let changed = conn.execute(
            "UPDATE queue_items SET status = 'done', progress_pct = 100.0, error_msg = NULL,
             failed_count = ?2, existing_file_count = ?3, retry_count = 0, retry_at = NULL, updated_at = ?4 WHERE id = ?1",
            params![
                id,
                failed_count as i64,
                existing_file_count as i64,
                now_utc_iso()
            ],
        )?;
        Ok(changed > 0)
    }

    pub fn update_queue_item_progress(&self, id: &str, progress_pct: f64) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let now = now_utc_iso();
        let progress_pct = sanitize_progress_pct(progress_pct);
        let changed = conn
            .prepare_cached(
                "UPDATE queue_items
             SET progress_pct = ?2, updated_at = ?3
             WHERE id = ?1 AND status = 'downloading'",
            )?
            .execute(params![id, progress_pct, now])?;
        Ok(changed > 0)
    }

    /// Atomically transitions a `queued` item to `cancelled`. Returns `false` if the item
    /// does not exist or has already moved to another status (e.g. claimed as `downloading`).
    pub fn cancel_queued_item_if_queued(&self, id: &str) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let now = now_utc_iso();
        let changed = conn.execute(
            "UPDATE queue_items
             SET status = 'cancelled', progress_pct = 0.0, failed_count = 0, existing_file_count = 0, retry_count = 0, retry_at = NULL, error_msg = NULL, updated_at = ?2
             WHERE id = ?1 AND status = 'queued'",
            params![id, now],
        )?;
        Ok(changed > 0)
    }

    /// Atomically resets a non-downloading queue item back to `queued` inside an `IMMEDIATE`
    /// transaction so it cannot race with `claim_next_queued_item`.
    pub fn retry_queue_item_atomic(&self, id: &str) -> AppResult<QueueItemRecord> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = tx
            .query_row(
                "SELECT id, url, title, options_json, status, progress_pct, error_msg, sort_order, created_at, updated_at, failed_count, existing_file_count, retry_count, retry_at
                 FROM queue_items
                 WHERE id = ?1",
                params![id],
                map_queue_row,
            )
            .optional()?
            .ok_or_else(|| AppError::Validation(format!("Queue item not found: '{id}'")))?;

        let status_lower = existing.status.trim().to_ascii_lowercase();
        if matches!(status_lower.as_str(), "downloading" | "running") {
            return Err(AppError::Validation(
                "Cannot retry a queue item that is currently downloading".to_string(),
            ));
        }

        let now = now_utc_iso();
        tx.execute(
            "UPDATE queue_items
             SET status = 'queued', automatic = 0, started = 0, progress_pct = 0.0, failed_count = 0, existing_file_count = 0, retry_count = 0, retry_at = NULL, error_msg = NULL, updated_at = ?2
             WHERE id = ?1",
            params![id, now],
        )?;
        tx.commit()?;

        Ok(QueueItemRecord {
            status: "queued".to_string(),
            progress_pct: 0.0,
            failed_count: 0,
            existing_file_count: 0,
            retry_count: 0,
            retry_at: None,
            error_msg: None,
            updated_at: now,
            ..existing
        })
    }

    pub fn update_queue_item_title(&self, id: &str, title: &str) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let now = now_utc_iso();
        let changed = conn.execute(
            "UPDATE queue_items
             SET title = ?2, updated_at = ?3
             WHERE id = ?1",
            params![id, title, now],
        )?;
        Ok(changed > 0)
    }

    pub fn delete_queue_item(&self, id: &str) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let changed = conn.execute("DELETE FROM queue_items WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    pub fn clear_queue_items_returning_ids(&self, only_finished: bool) -> AppResult<Vec<String>> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed_ids: Vec<String> = if only_finished {
            let mut stmt = tx.prepare(
                "SELECT id FROM queue_items WHERE status IN ('done', 'error', 'cancelled')",
            )?;
            let mapped = stmt.query_map([], |row| row.get(0))?;
            mapped.collect::<Result<Vec<String>, _>>()?
        } else {
            let mut stmt = tx.prepare("SELECT id FROM queue_items")?;
            let mapped = stmt.query_map([], |row| row.get(0))?;
            mapped.collect::<Result<Vec<String>, _>>()?
        };

        if !removed_ids.is_empty() {
            if only_finished {
                tx.execute(
                    "DELETE FROM queue_items WHERE status IN ('done', 'error', 'cancelled')",
                    [],
                )?;
            } else {
                tx.execute("DELETE FROM queue_items", [])?;
            }
        }
        tx.commit()?;
        Ok(removed_ids)
    }

    pub fn clear_queue_items(&self, only_finished: bool) -> AppResult<usize> {
        Ok(self.clear_queue_items_returning_ids(only_finished)?.len())
    }

    pub fn reorder_queue_items(&self, ordered_ids: &[String]) -> AppResult<Vec<QueueItemRecord>> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let existing: Vec<QueueItemRecord> = {
            let mut stmt = tx.prepare(
                "SELECT id, url, title, options_json, status, progress_pct, error_msg, sort_order, created_at, updated_at, failed_count, existing_file_count, retry_count, retry_at
                 FROM queue_items
                 ORDER BY sort_order ASC, created_at ASC, rowid ASC",
            )?;
            let mapped = stmt.query_map([], map_queue_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        let existing_set: std::collections::HashSet<&str> =
            existing.iter().map(|item| item.id.as_str()).collect();
        let mut final_order: Vec<String> = Vec::with_capacity(existing.len());
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();

        for id in ordered_ids {
            if existing_set.contains(id.as_str()) && seen.insert(id.as_str()) {
                final_order.push(id.clone());
            }
        }
        for item in &existing {
            if seen.insert(item.id.as_str()) {
                final_order.push(item.id.clone());
            }
        }

        let now = now_utc_iso();
        for (idx, id) in final_order.iter().enumerate() {
            tx.execute(
                "UPDATE queue_items SET sort_order = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, idx as i64, now],
            )?;
        }

        let reordered: Vec<QueueItemRecord> = {
            let mut stmt = tx.prepare(
                "SELECT id, url, title, options_json, status, progress_pct, error_msg, sort_order, created_at, updated_at, failed_count, existing_file_count, retry_count, retry_at
                 FROM queue_items
                 ORDER BY sort_order ASC, created_at ASC, rowid ASC",
            )?;
            let mapped = stmt.query_map([], map_queue_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        tx.commit()?;
        Ok(reordered)
    }

    pub fn reset_failed_queue_items(&self) -> AppResult<Vec<QueueItemRecord>> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let targets: Vec<QueueItemRecord> = {
            let mut stmt = tx.prepare(
                "SELECT id, url, title, options_json, status, progress_pct, error_msg, sort_order, created_at, updated_at, failed_count, existing_file_count, retry_count, retry_at
                 FROM queue_items
                 WHERE status IN ('error', 'cancelled')
                 ORDER BY sort_order ASC, created_at ASC, rowid ASC",
            )?;
            let mapped = stmt.query_map([], map_queue_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        let now = now_utc_iso();
        if !targets.is_empty() {
            tx.execute(
                "UPDATE queue_items
                 SET status = 'queued', automatic = 0, started = 0, progress_pct = 0.0, failed_count = 0, existing_file_count = 0, retry_count = 0, retry_at = NULL, error_msg = NULL, updated_at = ?1
                 WHERE status IN ('error', 'cancelled')",
                params![now],
            )?;
        }
        tx.commit()?;

        let updated = targets
            .into_iter()
            .map(|mut rec| {
                rec.status = "queued".to_string();
                rec.progress_pct = 0.0;
                rec.failed_count = 0;
                rec.existing_file_count = 0;
                rec.retry_count = 0;
                rec.retry_at = None;
                rec.error_msg = None;
                rec.updated_at = now.clone();
                rec
            })
            .collect();
        Ok(updated)
    }

    pub fn recover_interrupted_queue_items(&self) -> AppResult<usize> {
        let conn = self.lock_conn()?;
        let now = now_utc_iso();
        let recovered = conn.execute(
            "UPDATE queue_items
             SET status = 'queued', started = 1, progress_pct = 0.0, failed_count = 0, existing_file_count = 0, retry_count = 0, retry_at = NULL, error_msg = NULL, updated_at = ?1
             WHERE status IN ('downloading', 'running')",
            params![now],
        )?;
        Ok(recovered)
    }

    pub fn insert_transcript_queue_item(
        &self,
        url: &str,
        request_json: &str,
        status: &str,
        sort_order: i64,
    ) -> AppResult<TranscriptQueueRecord> {
        let conn = self.lock_conn()?;
        let id = Uuid::new_v4().to_string();
        let now = now_utc_iso();
        conn.execute(
            "INSERT INTO transcript_queue
                (id, url, request_json, status, error_msg, sort_order, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7)",
            params![id, url, request_json, status, sort_order, now, now],
        )?;
        Ok(TranscriptQueueRecord {
            id,
            url: url.to_string(),
            request_json: request_json.to_string(),
            status: status.to_string(),
            error_msg: None,
            sort_order,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn append_transcript_queue_item(
        &self,
        url: &str,
        request_json: &str,
        status: &str,
        watch: Option<&super::watches::WatchVideo>,
    ) -> AppResult<TranscriptQueueRecord> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sort_order: i64 = tx.query_row(
            "SELECT COALESCE(MAX(sort_order) + 1, 0) FROM transcript_queue",
            [],
            |row| row.get(0),
        )?;
        let id = Uuid::new_v4().to_string();
        let now = now_utc_iso();
        tx.execute(
            "INSERT INTO transcript_queue
                (id, url, request_json, status, error_msg, sort_order, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7)",
            params![id, url, request_json, status, sort_order, now, now],
        )?;
        if let Some(video) = watch {
            Self::link_transcript(&tx, &video.watch_id, &video.video_id, &id)?;
        }
        tx.commit()?;
        Ok(TranscriptQueueRecord {
            id,
            url: url.to_string(),
            request_json: request_json.to_string(),
            status: status.to_string(),
            error_msg: None,
            sort_order,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn get_transcript_queue_item(&self, id: &str) -> AppResult<Option<TranscriptQueueRecord>> {
        let conn = self.lock_conn()?;
        let item = conn
            .query_row(
                "SELECT id, url, request_json, status, error_msg, sort_order, created_at, updated_at
                 FROM transcript_queue
                 WHERE id = ?1",
                params![id],
                map_transcript_queue_row,
            )
            .optional()?;
        Ok(item)
    }

    pub fn list_transcript_queue_items(&self) -> AppResult<Vec<TranscriptQueueRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, url, request_json, status, error_msg, sort_order, created_at, updated_at
             FROM transcript_queue
             ORDER BY sort_order ASC, created_at ASC, rowid ASC",
        )?;
        let items = stmt
            .query_map([], map_transcript_queue_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(items)
    }

    /// Same as `has_parked_queue_items`, for transcripts.
    pub fn has_parked_transcript_items(&self, added: &[String]) -> AppResult<bool> {
        let parked = self
            .lock_conn()?
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM transcript_queue
                 WHERE status = 'queued' AND started = 0
                 AND id NOT IN (SELECT value FROM json_each(?1)))",
            )?
            .query_row(params![serde_json::to_string(added)?], |row| row.get(0))?;
        Ok(parked)
    }

    /// Same as `mark_queue_started`, for transcripts.
    pub fn mark_transcript_queue_started(&self, started: bool) -> AppResult<()> {
        self.lock_conn()?.execute(
            "UPDATE transcript_queue SET started = ?1 WHERE status = 'queued' AND started <> ?1",
            [started],
        )?;
        Ok(())
    }

    pub fn claim_next_queued_transcript_item(&self) -> AppResult<Option<TranscriptQueueRecord>> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let next = tx
            .query_row(
                "SELECT id, url, request_json, status, error_msg, sort_order, created_at, updated_at
                 FROM transcript_queue
                 WHERE status = 'queued'
                 ORDER BY sort_order ASC, created_at ASC, rowid ASC
                 LIMIT 1",
                [],
                map_transcript_queue_row,
            )
            .optional()?;

        let Some(mut item) = next else {
            tx.commit()?;
            return Ok(None);
        };

        let now = now_utc_iso();
        tx.execute(
            "UPDATE transcript_queue
             SET status = 'running', started = 1, error_msg = NULL, updated_at = ?2
             WHERE id = ?1",
            params![item.id, now],
        )?;
        tx.commit()?;

        item.status = "running".to_string();
        item.error_msg = None;
        item.updated_at = now;
        Ok(Some(item))
    }

    pub fn update_transcript_queue_item_status(
        &self,
        id: &str,
        status: &str,
        error_msg: Option<&str>,
    ) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let now = now_utc_iso();
        let changed = conn.execute(
            "UPDATE transcript_queue
             SET status = ?2, error_msg = ?3, updated_at = ?4
             WHERE id = ?1",
            params![id, status, error_msg, now],
        )?;
        Ok(changed > 0)
    }

    pub fn cancel_queued_transcript_item_if_queued(&self, id: &str) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let now = now_utc_iso();
        let changed = conn.execute(
            "UPDATE transcript_queue
             SET status = 'cancelled', error_msg = NULL, updated_at = ?2
             WHERE id = ?1 AND status = 'queued'",
            params![id, now],
        )?;
        Ok(changed > 0)
    }

    pub fn retry_transcript_queue_item_atomic(&self, id: &str) -> AppResult<TranscriptQueueRecord> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = tx
            .query_row(
                "SELECT id, url, request_json, status, error_msg, sort_order, created_at, updated_at
                 FROM transcript_queue
                 WHERE id = ?1",
                params![id],
                map_transcript_queue_row,
            )
            .optional()?
            .ok_or_else(|| {
                AppError::Validation(format!("Transcript queue item not found: '{id}'"))
            })?;

        let status_lower = existing.status.trim().to_ascii_lowercase();
        if status_lower == "running" {
            return Err(AppError::Validation(
                "Cannot retry a transcript queue item that is currently running".to_string(),
            ));
        }

        let now = now_utc_iso();
        Self::requeue_transcript(&tx, id, &now)?;
        tx.commit()?;

        Ok(TranscriptQueueRecord {
            status: "queued".to_string(),
            error_msg: None,
            updated_at: now,
            ..existing
        })
    }

    pub(super) fn requeue_transcript(
        tx: &rusqlite::Transaction<'_>,
        id: &str,
        now: &str,
    ) -> AppResult<()> {
        tx.execute(
            "UPDATE transcript_queue
             SET status = 'queued', started = 0, error_msg = NULL, updated_at = ?2
             WHERE id = ?1",
            params![id, now],
        )?;
        Ok(())
    }

    pub fn reset_failed_transcript_queue_items(&self) -> AppResult<Vec<TranscriptQueueRecord>> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let targets: Vec<TranscriptQueueRecord> = {
            let mut stmt = tx.prepare(
                "SELECT id, url, request_json, status, error_msg, sort_order, created_at, updated_at
                 FROM transcript_queue
                 WHERE status IN ('error', 'cancelled')
                 ORDER BY sort_order ASC, created_at ASC, rowid ASC",
            )?;
            let mapped = stmt.query_map([], map_transcript_queue_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        let now = now_utc_iso();
        if !targets.is_empty() {
            tx.execute(
                "UPDATE transcript_queue
                 SET status = 'queued', started = 0, error_msg = NULL, updated_at = ?1
                 WHERE status IN ('error', 'cancelled')",
                params![now],
            )?;
        }
        tx.commit()?;

        let updated = targets
            .into_iter()
            .map(|mut rec| {
                rec.status = "queued".to_string();
                rec.error_msg = None;
                rec.updated_at = now.clone();
                rec
            })
            .collect();
        Ok(updated)
    }

    pub fn delete_transcript_queue_item(&self, id: &str) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let changed = conn.execute("DELETE FROM transcript_queue WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    pub fn clear_transcript_queue_items_returning_ids(
        &self,
        only_finished: bool,
    ) -> AppResult<Vec<String>> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed_ids: Vec<String> = if only_finished {
            let mut stmt = tx.prepare(
                "SELECT id FROM transcript_queue WHERE status IN ('done', 'error', 'cancelled')",
            )?;
            let mapped = stmt.query_map([], |row| row.get(0))?;
            mapped.collect::<Result<Vec<String>, _>>()?
        } else {
            let mut stmt = tx.prepare("SELECT id FROM transcript_queue")?;
            let mapped = stmt.query_map([], |row| row.get(0))?;
            mapped.collect::<Result<Vec<String>, _>>()?
        };

        if !removed_ids.is_empty() {
            if only_finished {
                tx.execute(
                    "DELETE FROM transcript_queue WHERE status IN ('done', 'error', 'cancelled')",
                    [],
                )?;
            } else {
                tx.execute("DELETE FROM transcript_queue", [])?;
            }
        }
        tx.commit()?;
        Ok(removed_ids)
    }

    pub fn reorder_transcript_queue_items(
        &self,
        ordered_ids: &[String],
    ) -> AppResult<Vec<TranscriptQueueRecord>> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let existing: Vec<TranscriptQueueRecord> = {
            let mut stmt = tx.prepare(
                "SELECT id, url, request_json, status, error_msg, sort_order, created_at, updated_at
                 FROM transcript_queue
                 ORDER BY sort_order ASC, created_at ASC, rowid ASC",
            )?;
            let mapped = stmt.query_map([], map_transcript_queue_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        let existing_set: std::collections::HashSet<&str> =
            existing.iter().map(|item| item.id.as_str()).collect();
        let mut final_order: Vec<String> = Vec::with_capacity(existing.len());
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();

        for id in ordered_ids {
            if existing_set.contains(id.as_str()) && seen.insert(id.as_str()) {
                final_order.push(id.clone());
            }
        }
        for item in &existing {
            if seen.insert(item.id.as_str()) {
                final_order.push(item.id.clone());
            }
        }

        let now = now_utc_iso();
        for (idx, id) in final_order.iter().enumerate() {
            tx.execute(
                "UPDATE transcript_queue SET sort_order = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, idx as i64, now],
            )?;
        }

        let reordered: Vec<TranscriptQueueRecord> = {
            let mut stmt = tx.prepare(
                "SELECT id, url, request_json, status, error_msg, sort_order, created_at, updated_at
                 FROM transcript_queue
                 ORDER BY sort_order ASC, created_at ASC, rowid ASC",
            )?;
            let mapped = stmt.query_map([], map_transcript_queue_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };

        tx.commit()?;
        Ok(reordered)
    }

    pub fn recover_interrupted_transcript_queue(&self) -> AppResult<usize> {
        let conn = self.lock_conn()?;
        let now = now_utc_iso();
        let recovered = conn.execute(
            "UPDATE transcript_queue
             SET status = 'queued', started = 1, error_msg = NULL, updated_at = ?1
             WHERE status = 'running'",
            params![now],
        )?;
        Ok(recovered)
    }

    pub fn insert_transcript_job(&self, job: &TranscriptJobRecord) -> AppResult<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO transcript_jobs
                (id, channel_name, url, output_dir, output_format, processed_count, skipped_count,
                 status, report_path, index_path, videos_json_path, videos_csv_path, created_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                job.id,
                job.channel_name,
                job.url,
                job.output_dir,
                job.output_format,
                job.processed_count,
                job.skipped_count,
                job.status,
                job.report_path,
                job.index_path,
                job.videos_json_path,
                job.videos_csv_path,
                job.created_at,
                job.finished_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_transcript_jobs(&self, limit: Option<u32>) -> AppResult<Vec<TranscriptJobRecord>> {
        self.list_transcript_jobs_filtered(None, limit)
    }

    pub fn list_transcript_jobs_filtered(
        &self,
        query: Option<&str>,
        limit: Option<u32>,
    ) -> AppResult<Vec<TranscriptJobRecord>> {
        let conn = self.lock_conn()?;
        let effective_limit = i64::from(limit.unwrap_or(100).clamp(1, 5_000));
        let trimmed_query = query.map(str::trim).filter(|q| !q.is_empty());

        let jobs = if let Some(q) = trimmed_query {
            let folded = unicode_fold(q);
            let mut stmt = conn.prepare_cached(
                "SELECT id, channel_name, url, output_dir, output_format, processed_count, skipped_count,
                        status, report_path, index_path, videos_json_path, videos_csv_path, created_at, finished_at
                 FROM transcript_jobs
                 WHERE unicode_contains(channel_name, ?1)
                    OR unicode_contains(url, ?1)
                    OR unicode_contains(output_dir, ?1)
                    OR unicode_contains(status, ?1)
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT ?2",
            )?;
            let mapped =
                stmt.query_map(params![folded, effective_limit], map_transcript_job_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        } else {
            let mut stmt = conn.prepare_cached(
                "SELECT id, channel_name, url, output_dir, output_format, processed_count, skipped_count,
                        status, report_path, index_path, videos_json_path, videos_csv_path, created_at, finished_at
                 FROM transcript_jobs
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT ?1",
            )?;
            let mapped = stmt.query_map(params![effective_limit], map_transcript_job_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        };
        Ok(jobs)
    }

    pub fn delete_transcript_job(&self, id: &str) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let changed = conn.execute("DELETE FROM transcript_jobs WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    pub fn clear_transcript_jobs(&self) -> AppResult<usize> {
        let conn = self.lock_conn()?;
        let removed = conn.execute("DELETE FROM transcript_jobs", [])?;
        Ok(removed)
    }
}

pub(super) fn now_utc_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Normalizes legacy local timestamps (`"YYYY-MM-DD HH:MM"` / `"YYYY-MM-DD HH:MM:SS"`)
/// and RFC3339 strings into fixed-width UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SS.mmmZ`)
/// so SQLite `ORDER BY created_at DESC` is strictly chronological across legacy and v3 rows.
pub fn normalize_timestamp(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return dt
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Millis, true);
    }

    for fmt in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            let utc_dt = Local
                .from_local_datetime(&naive)
                .earliest()
                .map(|local_dt| local_dt.with_timezone(&Utc))
                .unwrap_or_else(|| Utc.from_utc_datetime(&naive));
            return utc_dt.to_rfc3339_opts(SecondsFormat::Millis, true);
        }
    }

    trimmed.to_string()
}

fn sanitize_non_negative_f64(value: f64) -> f64 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        0.0
    }
}

fn sanitize_progress_pct(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

fn unicode_fold(input: &str) -> String {
    if input.is_ascii() {
        return input.to_ascii_lowercase();
    }
    input
        .to_lowercase()
        .chars()
        .filter(|&ch| ch != '\u{0307}')
        .map(|ch| if ch == 'ı' { 'i' } else { ch })
        .collect()
}

fn apply_migrations(conn: &mut Connection) -> AppResult<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        );",
    )?;

    let v1_applied: Option<i64> = tx
        .query_row(
            "SELECT version FROM schema_migrations WHERE version = 1",
            [],
            |row| row.get(0),
        )
        .optional()?;

    if v1_applied.is_none() {
        tx.execute_batch(MIGRATION_V1_SQL)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (1, ?1)",
            params![now_utc_iso()],
        )?;
    }

    tx.execute_batch(super::watches::WATCH_TABLES_SQL)?;

    // Additive upgrades also apply to installations that already have the v1 schema.
    for (table, column, definition) in [
        ("queue_items", "failed_count", "INTEGER NOT NULL DEFAULT 0"),
        (
            "queue_items",
            "existing_file_count",
            "INTEGER NOT NULL DEFAULT 0",
        ),
        ("queue_items", "retry_count", "INTEGER NOT NULL DEFAULT 0"),
        ("queue_items", "retry_at", "INTEGER"),
        ("queue_items", "automatic", "INTEGER NOT NULL DEFAULT 0"),
        ("queue_items", "started", "INTEGER NOT NULL DEFAULT 0"),
        ("transcript_queue", "started", "INTEGER NOT NULL DEFAULT 0"),
        ("watches", "needs_baseline", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        let present: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            [table, column],
            |row| row.get(0),
        )?;
        if !present {
            tx.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} {definition}"
            ))?;
        }
    }

    // Keep the pending subset ordered for both EXISTS and FIFO claims,
    // including databases that have already applied v1.
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_queue_pending
             ON queue_items(sort_order, created_at) WHERE status = 'queued';
         CREATE INDEX IF NOT EXISTS idx_transcript_pending
             ON transcript_queue(sort_order, created_at) WHERE status = 'queued';",
    )?;
    tx.commit()?;
    Ok(())
}

fn trim_history_tx(tx: &rusqlite::Transaction<'_>, max_history: u32) -> AppResult<()> {
    let keep = i64::from(max_history.max(1));
    tx.execute(
        "DELETE FROM download_history
         WHERE id NOT IN (
             SELECT id FROM download_history
             ORDER BY created_at DESC, rowid DESC
             LIMIT ?1
         )",
        params![keep],
    )?;
    Ok(())
}

fn map_history_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
    Ok(HistoryEntry {
        id: row.get(0)?,
        title: row.get(1)?,
        url: row.get(2)?,
        ext: row.get(3)?,
        size_mb: row.get(4)?,
        output_dir: row.get(5)?,
        file_path: row.get(6)?,
        created_at: row.get(7)?,
    })
}

fn map_queue_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<QueueItemRecord> {
    Ok(QueueItemRecord {
        id: row.get(0)?,
        url: row.get(1)?,
        title: row.get(2)?,
        options_json: row.get(3)?,
        status: row.get(4)?,
        progress_pct: row.get(5)?,
        error_msg: row.get(6)?,
        sort_order: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
        failed_count: row.get::<_, i64>(10)?.max(0) as usize,
        existing_file_count: row.get::<_, i64>(11)?.max(0) as usize,
        retry_count: row.get(12)?,
        retry_at: row.get(13)?,
    })
}

fn map_transcript_queue_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptQueueRecord> {
    Ok(TranscriptQueueRecord {
        id: row.get(0)?,
        url: row.get(1)?,
        request_json: row.get(2)?,
        status: row.get(3)?,
        error_msg: row.get(4)?,
        sort_order: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn map_transcript_job_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptJobRecord> {
    Ok(TranscriptJobRecord {
        id: row.get(0)?,
        channel_name: row.get(1)?,
        url: row.get(2)?,
        output_dir: row.get(3)?,
        output_format: row.get(4)?,
        processed_count: row.get(5)?,
        skipped_count: row.get(6)?,
        status: row.get(7)?,
        report_path: row.get(8)?,
        index_path: row.get(9)?,
        videos_json_path: row.get(10)?,
        videos_csv_path: row.get(11)?,
        created_at: row.get(12)?,
        finished_at: row.get(13)?,
    })
}

/// Safely parses legacy `~/.mediafetch_history.json` arrays, skipping malformed
/// elements while retaining all valid entries.
pub fn parse_legacy_history_entries(raw: &str) -> Vec<NewHistoryEntry> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
    else {
        return Vec::new();
    };

    let mut entries = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };

        let url = obj
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                if url.is_empty() {
                    "Bilinmiyor".to_string()
                } else {
                    url.clone()
                }
            });

        let ext = obj
            .get("ext")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();

        let size_mb = obj
            .get("size_mb")
            .and_then(|v| if v.is_boolean() { None } else { v.as_f64() })
            .filter(|n| n.is_finite() && *n >= 0.0)
            .unwrap_or(0.0);

        let output_dir = obj
            .get("output_dir")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();

        let file_path = obj
            .get("file_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let created_at = obj
            .get("timestamp")
            .or_else(|| obj.get("created_at"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        entries.push(NewHistoryEntry {
            title,
            url,
            ext,
            size_mb,
            output_dir,
            file_path,
            created_at,
        });
    }

    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn folding_matches_original_for_ascii_and_mixed_unicode() {
        let ascii: String = (0..=127).map(char::from).collect();
        for input in [
            "",
            &ascii,
            "İIıi I\u{0307} ÇĞÖŞÜ café e\u{301} ΣΟΣ",
            &format!("{ascii}İ"),
        ] {
            let original: String = input
                .to_lowercase()
                .chars()
                .filter(|&ch| ch != '\u{0307}')
                .map(|ch| if ch == 'ı' { 'i' } else { ch })
                .collect();
            assert_eq!(unicode_fold(input), original);
        }
    }

    #[test]
    fn queue_warning_counts_upgrade_existing_rows_persist_and_reset() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("v350.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(MIGRATION_V1_SQL).unwrap();
        old.execute_batch(
            "INSERT INTO schema_migrations VALUES(1, '');
             INSERT INTO queue_items VALUES('a','url','original','{}','done',100,NULL,0,'','');",
        )
        .unwrap();
        drop(old);
        let db = Database::open(&path).unwrap();
        let row = db.get_queue_item("a").unwrap().unwrap();
        assert_eq!(row.title, "original");
        assert_eq!((row.failed_count, row.existing_file_count), (0, 0));
        assert_eq!((row.retry_count, row.retry_at), (0, None));
        assert!(db.complete_queue_item("a", 3, 2).unwrap());
        drop(db);
        let db = Database::open(&path).unwrap();
        let row = &db.list_queue_items().unwrap()[0];
        assert_eq!((row.failed_count, row.existing_file_count), (3, 2));
        let queued = db.retry_queue_item_atomic("a").unwrap();
        assert_eq!((queued.failed_count, queued.existing_file_count), (0, 0));
        assert_eq!(db.get_queue_item("a").unwrap().unwrap(), queued);
    }

    #[test]
    fn claiming_marks_items_started_even_before_they_join_the_run() {
        let db = Database::open_in_memory().unwrap();
        let download = db
            .insert_queue_item("url", "title", "{}", "queued", 0)
            .unwrap();
        let transcript = db
            .insert_transcript_queue_item("url", "{}", "queued", 0)
            .unwrap();
        db.claim_next_queued_item(&[]).unwrap().unwrap();
        db.claim_next_queued_transcript_item().unwrap().unwrap();
        assert!(
            db.schedule_queue_item_retry(&download.id, 1, 123, "error")
                .unwrap()
        );
        assert!(
            db.update_transcript_queue_item_status(&transcript.id, "queued", None)
                .unwrap()
        );
        assert!(!db.has_parked_queue_items(&[], false).unwrap());
        assert!(!db.has_parked_transcript_items(&[]).unwrap());
        assert!(db.has_parked_queue_items(&[], true).unwrap());
    }

    #[test]
    fn existing_watches_keep_their_seen_videos_after_migration() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("old.db");
        {
            let db = Database::open(&path).unwrap();
            db.lock_conn()
                .unwrap()
                .execute_batch(
                    "ALTER TABLE watches DROP COLUMN needs_baseline;
                     INSERT INTO watches (id, url, title, config_json, enabled, created_at)
                     VALUES ('old', 'https://example.org/list', 'Old', '{}', 0, 'today');
                     INSERT INTO watch_videos (watch_id, video_id, first_seen_at)
                     VALUES ('old', 'seen', 1);",
                )
                .unwrap();
        }
        let db = Database::open(&path).unwrap();
        let watch = db.get_watch("old").unwrap().unwrap();
        assert!(!watch.needs_baseline);
        assert!(!watch.enabled);
        assert!(db.known_watch_video_ids("old").unwrap().contains("seen"));
    }

    #[test]
    fn pending_indexes_are_installed_on_existing_v1_databases() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("existing.db");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(MIGRATION_V1_SQL).unwrap();
        old.execute_batch(
            "INSERT INTO schema_migrations VALUES(1, '');
            INSERT INTO queue_items VALUES('a','','','','queued',0,NULL,0,'','');
            INSERT INTO transcript_queue VALUES('b','','','queued',NULL,0,'','');",
        )
        .unwrap();
        drop(old);
        let db = Database::open(&path).unwrap();
        assert_eq!(db.applied_migrations().unwrap(), [1]);
        assert!(db.automatic_queue_folders().unwrap().is_empty());
        assert!(db.has_queued_items(&[]).unwrap());
        // Nothing tells whether an older version was running these, so they wait for the user.
        assert!(
            db.has_parked_queue_items(&[], false).unwrap()
                && db.has_parked_transcript_items(&[]).unwrap()
        );
        assert_eq!(db.claim_next_queued_item(&[]).unwrap().unwrap().id, "a");
        assert_eq!(
            db.claim_next_queued_transcript_item().unwrap().unwrap().id,
            "b"
        );
        assert!(
            !db.has_queued_items(&[]).unwrap() && !db.has_parked_transcript_items(&[]).unwrap()
        );
        // Closing the app in the middle does not turn them into items that the user left waiting.
        drop(db);
        let db = Database::open(&path).unwrap();
        assert!(
            db.has_queued_items(&[]).unwrap() && !db.has_parked_queue_items(&[], false).unwrap()
        );
        assert!(!db.has_parked_transcript_items(&[]).unwrap());
        assert!(db.claim_next_queued_transcript_item().unwrap().is_some());
    }

    #[test]
    fn file_database_enables_wal_and_creates_all_phase1_tables() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("app.db");
        let db = Database::open(&db_path).expect("open db");

        assert_eq!(
            db.journal_mode()
                .expect("journal mode")
                .to_ascii_lowercase(),
            "wal"
        );
        assert_eq!(db.applied_migrations().expect("migrations"), vec![1]);

        // Re-opening is idempotent and keeps migration v1 intact.
        drop(db);
        let reopened = Database::open(&db_path).expect("reopen db");
        assert_eq!(reopened.applied_migrations().expect("migrations"), vec![1]);
    }

    #[test]
    fn imports_legacy_history_once_and_does_not_reimport_after_clear() {
        let dir = tempdir().expect("tempdir");
        let legacy_path = dir.path().join(".mediafetch_history.json");
        let legacy_json = r#"[
            {
                "title": "Newest Video",
                "ext": "mp4",
                "size_mb": 262.7,
                "url": "https://www.youtube.com/watch?v=newest",
                "timestamp": "2026-07-06 12:04",
                "output_dir": "C:/Downloads"
            },
            "malformed-entry-skipped",
            {
                "title": "Older Video",
                "ext": "mp3",
                "size_mb": 12.5,
                "url": "https://www.youtube.com/watch?v=older",
                "timestamp": "2026-06-30 20:49",
                "output_dir": "C:/Music"
            }
        ]"#;
        fs::write(&legacy_path, legacy_json).expect("write legacy history");

        let db = Database::open_in_memory().expect("open in-memory db");
        let imported = db
            .import_legacy_history_once(&legacy_path, Some(50))
            .expect("import legacy history");
        assert_eq!(imported, 2);

        let items = db.list_history(None, None).expect("list history");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Newest Video");
        assert!(
            DateTime::parse_from_rfc3339(&items[0].created_at).is_ok(),
            "legacy timestamp should normalize to RFC3339 UTC, got {}",
            items[0].created_at
        );
        assert_eq!(items[1].title, "Older Video");
        assert_eq!(items[1].ext, "mp3");

        // Clear history, then call import again -> must NOT re-import legacy rows.
        let cleared = db.clear_history().expect("clear history");
        assert_eq!(cleared, 2);
        assert!(db.list_history(None, None).expect("list empty").is_empty());

        let second_import = db
            .import_legacy_history_once(&legacy_path, Some(50))
            .expect("second import");
        assert_eq!(second_import, 0);
        assert!(db.list_history(None, None).expect("still empty").is_empty());
    }

    #[test]
    fn history_search_escapes_like_wildcards_and_respects_max_history_trim() {
        let db = Database::open_in_memory().expect("open db");

        db.add_history_entry(
            &NewHistoryEntry {
                title: "100% Real Rust_Tutorial".into(),
                url: "https://example.com/1".into(),
                ext: "mp4".into(),
                size_mb: 10.0,
                output_dir: "C:/DL".into(),
                file_path: Some("C:/DL/1.mp4".into()),
                created_at: Some("2026-01-01T10:00:00Z".into()),
            },
            Some(2),
        )
        .expect("insert 1");
        db.add_history_entry(
            &NewHistoryEntry {
                title: "1000 Other Video".into(),
                url: "https://example.com/2".into(),
                ext: "mkv".into(),
                size_mb: 20.0,
                output_dir: "C:/DL".into(),
                file_path: None,
                created_at: Some("2026-01-02T10:00:00Z".into()),
            },
            Some(2),
        )
        .expect("insert 2");

        // Literal "%" search must match only "100% Real Rust_Tutorial", not "1000 Other Video".
        let filtered = db.list_history(Some("100%"), None).expect("filter %");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].title, "100% Real Rust_Tutorial");

        // Adding a 3rd entry with max_history=2 trims the oldest one.
        db.add_history_entry(
            &NewHistoryEntry {
                title: "Third Video".into(),
                url: "https://example.com/3".into(),
                ext: "mp4".into(),
                size_mb: 30.0,
                output_dir: "C:/DL".into(),
                file_path: None,
                created_at: Some("2026-01-03T10:00:00Z".into()),
            },
            Some(2),
        )
        .expect("insert 3");

        let all = db.list_history(None, None).expect("list all");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].title, "Third Video");
        assert_eq!(all[1].title, "1000 Other Video");
    }

    #[test]
    fn startup_reopen_recovers_interrupted_downloading_and_running_queue_items() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("recovery.db");

        {
            let db = Database::open(&db_path).expect("open db");
            db.insert_queue_item("https://example.com/a", "Video A", "{}", "downloading", 0)
                .expect("insert downloading");
            db.insert_queue_item("https://example.com/b", "Video B", "{}", "done", 1)
                .expect("insert done");
            db.insert_transcript_queue_item("https://example.com/ch", "{}", "running", 0)
                .expect("insert running transcript");
            db.insert_transcript_job(&TranscriptJobRecord {
                id: Uuid::new_v4().to_string(),
                channel_name: "ChannelX".into(),
                url: "https://youtube.com/@ChannelX".into(),
                output_dir: "C:/Transcripts".into(),
                output_format: "both".into(),
                processed_count: 10,
                skipped_count: 1,
                status: "completed".into(),
                report_path: Some("C:/Transcripts/report.json".into()),
                index_path: None,
                videos_json_path: None,
                videos_csv_path: None,
                created_at: "2026-01-01T00:00:00Z".into(),
                finished_at: Some("2026-01-01T00:05:00Z".into()),
            })
            .expect("insert transcript job");
        }

        // Reopen simulates restart after unexpected crash.
        let reopened = Database::open(&db_path).expect("reopen db");
        let queue = reopened.list_queue_items().expect("list queue");
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[0].status, "queued");
        assert_eq!(queue[1].status, "done");

        let tqueue = reopened
            .list_transcript_queue_items()
            .expect("list transcript queue");
        assert_eq!(tqueue.len(), 1);
        assert_eq!(tqueue[0].status, "queued");

        let jobs = reopened.list_transcript_jobs(None).expect("list jobs");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].channel_name, "ChannelX");
    }

    #[test]
    fn corrupt_legacy_history_does_not_fail_import_and_preserves_equal_timestamp_order() {
        let dir = tempdir().expect("tempdir");

        // 1. Corrupt JSON file
        let bad_path = dir.path().join("bad_history.json");
        fs::write(&bad_path, "{broken json").expect("write bad json");
        let db1 = Database::open_in_memory().expect("open db1");
        assert_eq!(
            db1.import_legacy_history_once(&bad_path, Some(50))
                .expect("import bad"),
            0
        );
        assert_eq!(db1.clear_history().expect("clear empty"), 0);

        // 2. Identical timestamps keep original newest-first array order
        let tied_path = dir.path().join("tied_history.json");
        fs::write(
            &tied_path,
            r#"[
                {"title":"First In Legacy","url":"https://e/1","timestamp":"2026-07-06 12:04"},
                {"title":"Second In Legacy","url":"https://e/2","timestamp":"2026-07-06 12:04"}
            ]"#,
        )
        .expect("write tied");

        let db2 = Database::open_in_memory().expect("open db2");
        assert_eq!(
            db2.import_legacy_history_once(&tied_path, Some(50))
                .expect("import tied"),
            2
        );
        let listed = db2.list_history(None, None).expect("list tied");
        assert_eq!(listed[0].title, "First In Legacy");
        assert_eq!(listed[1].title, "Second In Legacy");

        // Delete single item by ID
        assert!(db2.delete_history_entry(&listed[0].id).expect("delete"));
        assert!(
            !db2.delete_history_entry("nonexistent-id")
                .expect("delete missing")
        );
        let remaining = db2.list_history(None, None).expect("list remaining");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].title, "Second In Legacy");
    }

    #[test]
    fn history_search_supports_turkish_unicode_case_folding_and_bom_import_count() {
        let dir = tempdir().expect("tempdir");
        let legacy_path = dir.path().join("bom_history.json");
        let bom_json = "\u{feff}[
            {\"title\":\"BU SEFER DAĞA BEN ÇIKTIM! [PUBG]\",\"ext\":\"mp4\",\"size_mb\":918.02,\"url\":\"https://example.com/1\",\"timestamp\":\"2026-07-06 12:04\",\"output_dir\":\"C:/DL\"},
            {\"title\":\"İstanbul Şehir Turu\",\"ext\":\"mp4\",\"size_mb\":100.0,\"url\":\"https://example.com/2\",\"timestamp\":\"2026-07-05 10:00\",\"output_dir\":\"C:/DL\"},
            {\"title\":\"Third Excess Entry\",\"ext\":\"mp4\",\"size_mb\":50.0,\"url\":\"https://example.com/3\",\"timestamp\":\"2026-07-04 08:00\",\"output_dir\":\"C:/DL\"}
        ]";
        fs::write(&legacy_path, bom_json).expect("write bom history");

        let db = Database::open_in_memory().expect("open db");
        // Only 2 should be inserted and reported when max_history = 2.
        let imported = db
            .import_legacy_history_once(&legacy_path, Some(2))
            .expect("import capped");
        assert_eq!(imported, 2);

        let daga = db.list_history(Some("dağa"), None).expect("search dağa");
        assert_eq!(daga.len(), 1);
        assert_eq!(daga[0].title, "BU SEFER DAĞA BEN ÇIKTIM! [PUBG]");

        let ciktim = db
            .list_history(Some("çıktım"), None)
            .expect("search çıktım");
        assert_eq!(ciktim.len(), 1);

        let istanbul = db
            .list_history(Some("istanbul"), None)
            .expect("search istanbul");
        assert_eq!(istanbul.len(), 1);
        assert_eq!(istanbul[0].title, "İstanbul Şehir Turu");
    }

    #[test]
    fn mixed_legacy_and_rfc3339_timestamps_sort_chronologically_and_sanitize_non_finite_floats() {
        let db = Database::open_in_memory().expect("open db");

        // Legacy local timestamp at 12:00 and a UTC RFC3339 timestamp 10 minutes earlier on the same day.
        let legacy_noon = normalize_timestamp("2026-07-06 12:00");
        let legacy_dt = DateTime::parse_from_rfc3339(&legacy_noon)
            .expect("valid rfc3339")
            .with_timezone(&Utc);
        let earlier_utc = (legacy_dt - chrono::Duration::minutes(10)).to_rfc3339();
        let later_utc = (legacy_dt + chrono::Duration::minutes(10)).to_rfc3339();

        db.add_history_entry(
            &NewHistoryEntry {
                title: "Earlier RFC3339".into(),
                url: "https://e/earlier".into(),
                ext: "mp4".into(),
                size_mb: f64::NAN,
                output_dir: "C:/DL".into(),
                file_path: None,
                created_at: Some(earlier_utc),
            },
            None,
        )
        .expect("insert earlier");

        db.add_history_entry(
            &NewHistoryEntry {
                title: "Middle Legacy".into(),
                url: "https://e/middle".into(),
                ext: "mp4".into(),
                size_mb: f64::INFINITY,
                output_dir: "C:/DL".into(),
                file_path: None,
                created_at: Some("2026-07-06 12:00".into()),
            },
            None,
        )
        .expect("insert middle");

        db.add_history_entry(
            &NewHistoryEntry {
                title: "Later RFC3339".into(),
                url: "https://e/later".into(),
                ext: "mp4".into(),
                size_mb: -5.0,
                output_dir: "C:/DL".into(),
                file_path: None,
                created_at: Some(later_utc),
            },
            None,
        )
        .expect("insert later");

        let rows = db.list_history(None, None).expect("list sorted");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].title, "Later RFC3339");
        assert_eq!(rows[1].title, "Middle Legacy");
        assert_eq!(rows[2].title, "Earlier RFC3339");
        assert!(rows.iter().all(|r| r.size_mb == 0.0));

        // Verify queue progress sanitization for NaN / Infinity / out-of-range.
        let q = db
            .insert_queue_item("https://e/q", "Q", "{}", "downloading", 0)
            .expect("insert queue");
        assert!(
            db.update_queue_item_status(&q.id, "downloading", f64::NAN, None)
                .expect("update nan")
        );
        assert_eq!(db.list_queue_items().expect("list q")[0].progress_pct, 0.0);
        assert!(
            db.update_queue_item_status(&q.id, "downloading", 150.0, None)
                .expect("update >100")
        );
        assert_eq!(
            db.list_queue_items().expect("list q")[0].progress_pct,
            100.0
        );
    }

    #[test]
    fn queue_crud_claim_reorder_retry_and_clear_operations_work_atomically() {
        let db = Database::open_in_memory().expect("open db");

        let a = db
            .append_queue_item("https://e/a", "A", "{}", "queued")
            .expect("append A");
        let b = db
            .append_queue_item("https://e/b", "B", "{}", "queued")
            .expect("append B");
        let c = db
            .append_queue_item("https://e/c", "C", "{}", "queued")
            .expect("append C");

        assert_eq!(a.sort_order, 0);
        assert_eq!(b.sort_order, 1);
        assert_eq!(c.sort_order, 2);
        assert!(db.has_queued_items(&[]).expect("has queued"));

        // Reorder: put C first, ignore unknown & duplicate IDs, keep A then B after C.
        let reordered = db
            .reorder_queue_items(&[c.id.clone(), "missing".into(), c.id.clone(), b.id.clone()])
            .expect("reorder");
        assert_eq!(
            reordered
                .iter()
                .map(|r| r.title.as_str())
                .collect::<Vec<_>>(),
            vec!["C", "B", "A"]
        );

        // Claim respects new sort_order -> C claimed first.
        let claimed = db
            .claim_next_queued_item(&[])
            .expect("claim")
            .expect("some item");
        assert_eq!(claimed.id, c.id);
        assert_eq!(claimed.status, "downloading");

        // Atomic cancel/retry guards must refuse to overwrite an actively downloading item.
        assert!(
            !db.cancel_queued_item_if_queued(&c.id)
                .expect("cancel downloading must return false")
        );
        assert_eq!(
            db.retry_queue_item_atomic(&c.id)
                .expect_err("retry downloading must fail")
                .code(),
            "VALIDATION_ERROR"
        );
        assert!(
            db.cancel_queued_item_if_queued(&b.id)
                .expect("cancel queued B succeeds")
        );
        assert_eq!(
            db.retry_queue_item_atomic(&b.id)
                .expect("retry cancelled B succeeds")
                .status,
            "queued"
        );

        // Progress updates only while downloading.
        assert!(
            db.update_queue_item_progress(&c.id, 42.5)
                .expect("update progress")
        );
        assert!(
            !db.update_queue_item_progress(&b.id, 50.0)
                .expect("queued progress ignored")
        );
        assert_eq!(
            db.get_queue_item(&c.id)
                .expect("get c")
                .expect("exists")
                .progress_pct,
            42.5
        );

        // Mark C error, B cancelled, A done.
        db.update_queue_item_status(&c.id, "error", 42.5, Some("boom"))
            .expect("err c");
        db.update_queue_item_status(&b.id, "cancelled", 0.0, None)
            .expect("cancel b");
        db.update_queue_item_status(&a.id, "done", 100.0, None)
            .expect("done a");
        assert!(!db.has_queued_items(&[]).expect("none queued"));

        // Reset failed & cancelled back to queued.
        let reset = db.reset_failed_queue_items().expect("reset failed");
        assert_eq!(reset.len(), 2);
        assert!(
            reset
                .iter()
                .all(|r| r.status == "queued" && r.progress_pct == 0.0 && r.error_msg.is_none())
        );

        // Clear only finished deletes A (done) while preserving B and C (queued).
        let cleared_ids = db
            .clear_queue_items_returning_ids(true)
            .expect("clear finished");
        assert_eq!(cleared_ids, vec![a.id.clone()]);
        assert_eq!(db.list_queue_items().expect("remaining").len(), 2);

        // Delete single item & clear all.
        assert!(db.delete_queue_item(&b.id).expect("delete b"));
        assert!(!db.delete_queue_item(&b.id).expect("delete b again"));
        assert_eq!(db.clear_queue_items(false).expect("clear all"), 1);
        assert!(db.list_queue_items().expect("empty").is_empty());
    }
}
