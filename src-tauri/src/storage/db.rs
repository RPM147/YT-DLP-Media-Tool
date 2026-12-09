use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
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
        if let Some(parent) = path.parent() {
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

        apply_migrations(&mut conn)?;

        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        let _ = db.recover_interrupted_queue_items()?;
        let _ = db.recover_interrupted_transcript_queue()?;
        Ok(db)
    }

    fn lock_conn(&self) -> AppResult<std::sync::MutexGuard<'_, Connection>> {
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

        let parsed_entries = if legacy_history_path.is_file() {
            fs::read_to_string(legacy_history_path)
                .ok()
                .map(|raw| parse_legacy_history_entries(&raw))
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let tx = conn.transaction()?;
        let mut inserted = 0usize;

        // Legacy history is stored newest-first; insert in reverse order so both
        // `created_at DESC` and `rowid DESC` preserve the original ordering.
        for entry in parsed_entries.into_iter().rev() {
            let id = Uuid::new_v4().to_string();
            let created_at = entry.created_at.unwrap_or_else(|| Utc::now().to_rfc3339());
            tx.execute(
                "INSERT INTO download_history
                    (id, title, url, ext, size_mb, output_dir, file_path, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id,
                    entry.title,
                    entry.url,
                    entry.ext,
                    entry.size_mb,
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
        let mut conn = self.lock_conn()?;
        let id = Uuid::new_v4().to_string();
        let created_at = entry
            .created_at
            .clone()
            .unwrap_or_else(|| Utc::now().to_rfc3339());

        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO download_history
                (id, title, url, ext, size_mb, output_dir, file_path, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                entry.title,
                entry.url,
                entry.ext,
                entry.size_mb,
                entry.output_dir,
                entry.file_path,
                created_at,
            ],
        )?;
        if let Some(limit) = max_history {
            trim_history_tx(&tx, limit)?;
        }
        tx.commit()?;

        Ok(HistoryEntry {
            id,
            title: entry.title.clone(),
            url: entry.url.clone(),
            ext: entry.ext.clone(),
            size_mb: entry.size_mb,
            output_dir: entry.output_dir.clone(),
            file_path: entry.file_path.clone(),
            created_at,
        })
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
            let pattern = format!("%{}%", escape_like(q));
            let mut stmt = conn.prepare(
                "SELECT id, title, url, ext, size_mb, output_dir, file_path, created_at
                 FROM download_history
                 WHERE LOWER(title) LIKE LOWER(?1) ESCAPE '\\'
                    OR LOWER(url) LIKE LOWER(?1) ESCAPE '\\'
                    OR LOWER(ext) LIKE LOWER(?1) ESCAPE '\\'
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT ?2",
            )?;
            let mapped = stmt.query_map(params![pattern, effective_limit], map_history_row)?;
            mapped.collect::<Result<Vec<_>, _>>()?
        } else {
            let mut stmt = conn.prepare(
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
        let now = Utc::now().to_rfc3339();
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
            error_msg: None,
            sort_order,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn list_queue_items(&self) -> AppResult<Vec<QueueItemRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, url, title, options_json, status, progress_pct, error_msg, sort_order, created_at, updated_at
             FROM queue_items
             ORDER BY sort_order ASC, created_at ASC",
        )?;
        let items = stmt
            .query_map([], |row| {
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
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(items)
    }

    pub fn update_queue_item_status(
        &self,
        id: &str,
        status: &str,
        progress_pct: f64,
        error_msg: Option<&str>,
    ) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        let now = Utc::now().to_rfc3339();
        let changed = conn.execute(
            "UPDATE queue_items
             SET status = ?2, progress_pct = ?3, error_msg = ?4, updated_at = ?5
             WHERE id = ?1",
            params![id, status, progress_pct, error_msg, now],
        )?;
        Ok(changed > 0)
    }

    pub fn recover_interrupted_queue_items(&self) -> AppResult<usize> {
        let conn = self.lock_conn()?;
        let now = Utc::now().to_rfc3339();
        let recovered = conn.execute(
            "UPDATE queue_items
             SET status = 'queued', updated_at = ?1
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
        let now = Utc::now().to_rfc3339();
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

    pub fn list_transcript_queue_items(&self) -> AppResult<Vec<TranscriptQueueRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, url, request_json, status, error_msg, sort_order, created_at, updated_at
             FROM transcript_queue
             ORDER BY sort_order ASC, created_at ASC",
        )?;
        let items = stmt
            .query_map([], |row| {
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
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(items)
    }

    pub fn recover_interrupted_transcript_queue(&self) -> AppResult<usize> {
        let conn = self.lock_conn()?;
        let now = Utc::now().to_rfc3339();
        let recovered = conn.execute(
            "UPDATE transcript_queue
             SET status = 'queued', updated_at = ?1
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
        let conn = self.lock_conn()?;
        let effective_limit = i64::from(limit.unwrap_or(100).clamp(1, 5_000));
        let mut stmt = conn.prepare(
            "SELECT id, channel_name, url, output_dir, output_format, processed_count, skipped_count,
                    status, report_path, index_path, videos_json_path, videos_csv_path, created_at, finished_at
             FROM transcript_jobs
             ORDER BY created_at DESC, rowid DESC
             LIMIT ?1",
        )?;
        let jobs = stmt
            .query_map(params![effective_limit], |row| {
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
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(jobs)
    }
}

fn apply_migrations(conn: &mut Connection) -> AppResult<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        );",
    )?;

    let v1_applied: Option<i64> = conn
        .query_row(
            "SELECT version FROM schema_migrations WHERE version = 1",
            [],
            |row| row.get(0),
        )
        .optional()?;

    if v1_applied.is_none() {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_V1_SQL)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (1, ?1)",
            params![Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
    }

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

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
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

/// Safely parses legacy `~/.mediafetch_history.json` arrays, skipping malformed
/// elements while retaining all valid entries.
pub fn parse_legacy_history_entries(raw: &str) -> Vec<NewHistoryEntry> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else {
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
        assert_eq!(items[0].created_at, "2026-07-06 12:04");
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
}
