//! Followed channels and playlists, and the videos already seen in each of them.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::db::{Database, now_utc_iso};
use crate::error::AppResult;

pub(super) const WATCH_TABLES_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS watches (
    id TEXT PRIMARY KEY,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    config_json TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    last_checked_at INTEGER,
    last_error TEXT,
    needs_baseline INTEGER NOT NULL DEFAULT 0
);

-- A video is listed as new while the user still has something to do with it.
CREATE TABLE IF NOT EXISTS watch_videos (
    watch_id TEXT NOT NULL REFERENCES watches(id) ON DELETE CASCADE,
    video_id TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    url TEXT NOT NULL DEFAULT '',
    duration REAL,
    first_seen_at INTEGER NOT NULL,
    wants_video INTEGER NOT NULL DEFAULT 0,
    wants_transcript INTEGER NOT NULL DEFAULT 0,
    transcript_item_id TEXT,
    transcript_retry INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (watch_id, video_id)
);
CREATE INDEX IF NOT EXISTS idx_watch_videos_new
    ON watch_videos(first_seen_at DESC) WHERE wants_video = 1 OR wants_transcript = 1;
CREATE INDEX IF NOT EXISTS idx_watch_videos_transcript
    ON watch_videos(transcript_item_id) WHERE transcript_item_id IS NOT NULL;
"#;

#[derive(Debug, Clone, PartialEq)]
pub struct WatchRecord {
    pub id: String,
    pub url: String,
    pub title: String,
    pub config_json: String,
    pub enabled: bool,
    pub created_at: String,
    /// Unix milliseconds.
    pub last_checked_at: Option<i64>,
    pub last_error: Option<String>,
    pub needs_baseline: bool,
}

pub(crate) struct ImportedWatch {
    pub url: String,
    pub title: String,
    pub enabled: bool,
    pub config_json: String,
}

/// A video as it appears in a channel or playlist.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedVideo {
    pub video_id: String,
    pub title: String,
    pub url: String,
    pub duration: Option<f64>,
    /// The list does not say whether this is a stream that is still running. Not stored.
    pub may_be_live: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WatchVideo {
    pub watch_id: String,
    pub video_id: String,
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    /// Unix milliseconds.
    pub first_seen_at: i64,
    pub wants_video: bool,
    pub wants_transcript: bool,
}

/// A transcript that could not be saved when it was last tried.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptRetry {
    pub video: WatchVideo,
    pub item_id: Option<String>,
}

pub enum WatchRetry {
    Missing,
    Pending,
    Requeued(String),
}

const VIDEO_COLUMNS: &str =
    "watch_id, video_id, title, url, duration, first_seen_at, wants_video, wants_transcript";

fn map_watch(row: &Row<'_>) -> rusqlite::Result<WatchRecord> {
    Ok(WatchRecord {
        id: row.get(0)?,
        url: row.get(1)?,
        title: row.get(2)?,
        config_json: row.get(3)?,
        enabled: row.get(4)?,
        created_at: row.get(5)?,
        last_checked_at: row.get(6)?,
        last_error: row.get(7)?,
        needs_baseline: row.get(8)?,
    })
}

fn map_video(row: &Row<'_>) -> rusqlite::Result<WatchVideo> {
    Ok(WatchVideo {
        watch_id: row.get(0)?,
        video_id: row.get(1)?,
        title: row.get(2)?,
        url: row.get(3)?,
        duration: row.get(4)?,
        first_seen_at: row.get(5)?,
        wants_video: row.get(6)?,
        wants_transcript: row.get(7)?,
    })
}

// SQLite NOCASE matches eq_ignore_ascii_case for channel handles. Playlist IDs are case-sensitive.
fn watch_exists(conn: &rusqlite::Connection, url: &str) -> AppResult<bool> {
    let sql = if url.contains("/@") {
        "SELECT EXISTS(SELECT 1 FROM watches WHERE url = ?1 COLLATE NOCASE)"
    } else {
        "SELECT EXISTS(SELECT 1 FROM watches WHERE url = ?1)"
    };
    Ok(conn
        .prepare_cached(sql)?
        .query_row([url], |row| row.get(0))?)
}

fn insert_baseline(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    now: i64,
    videos: &[ListedVideo],
) -> AppResult<()> {
    let mut stmt = tx.prepare(
        "INSERT OR IGNORE INTO watch_videos (watch_id, video_id, first_seen_at)
         VALUES (?1, ?2, ?3)",
    )?;
    for video in videos {
        stmt.execute(params![id, video.video_id, now])?;
    }
    Ok(())
}

impl Database {
    pub(crate) fn follows_url(&self, url: &str) -> AppResult<bool> {
        let conn = self.lock_conn()?;
        watch_exists(&conn, url)
    }

    pub(crate) fn import_watches(&self, watches: &[ImportedWatch]) -> AppResult<usize> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut added = 0;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO watches (id, url, title, config_json, enabled, created_at, needs_baseline)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
            )?;
            for watch in watches {
                if !watch_exists(&tx, &watch.url)? {
                    added += stmt.execute(params![
                        Uuid::new_v4().to_string(),
                        watch.url,
                        watch.title,
                        watch.config_json,
                        watch.enabled,
                        now_utc_iso()
                    ])?;
                }
            }
        }
        tx.commit()?;
        Ok(added)
    }

    pub(crate) fn finish_watch_baseline(
        &self,
        id: &str,
        now: i64,
        videos: &[ListedVideo],
    ) -> AppResult<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute(
            "UPDATE watches SET last_checked_at = ?2, last_error = NULL, needs_baseline = 0
             WHERE id = ?1 AND needs_baseline = 1",
            params![id, now],
        )? > 0
        {
            insert_baseline(&tx, id, now, videos)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Stores a new watch. Everything already in the list counts as seen.
    pub fn insert_watch(
        &self,
        url: &str,
        title: &str,
        config_json: &str,
        now: i64,
        baseline: &[ListedVideo],
    ) -> AppResult<Option<WatchRecord>> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Another add or an import may have finished while the listing was loading.
        if watch_exists(&tx, url)? {
            return Ok(None);
        }
        let record = WatchRecord {
            id: Uuid::new_v4().to_string(),
            url: url.to_string(),
            title: title.to_string(),
            config_json: config_json.to_string(),
            enabled: true,
            created_at: now_utc_iso(),
            last_checked_at: Some(now),
            last_error: None,
            needs_baseline: false,
        };
        tx.execute(
            "INSERT INTO watches (id, url, title, config_json, enabled, created_at, last_checked_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6)",
            params![record.id, url, title, config_json, record.created_at, now],
        )?;
        insert_baseline(&tx, &record.id, now, baseline)?;
        tx.commit()?;
        Ok(Some(record))
    }

    pub fn list_watches(&self) -> AppResult<Vec<WatchRecord>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, url, title, config_json, enabled, created_at, last_checked_at, last_error, needs_baseline
             FROM watches ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt
            .query_map([], map_watch)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_watch(&self, id: &str) -> AppResult<Option<WatchRecord>> {
        Ok(self.lock_conn()?.query_row(
            "SELECT id, url, title, config_json, enabled, created_at, last_checked_at, last_error, needs_baseline
             FROM watches WHERE id = ?1",
            [id],
            map_watch,
        ).optional()?)
    }

    pub fn update_watch(&self, id: &str, config_json: &str, enabled: bool) -> AppResult<bool> {
        let changed = self.lock_conn()?.execute(
            "UPDATE watches SET config_json = ?2, enabled = ?3 WHERE id = ?1",
            params![id, config_json, enabled],
        )?;
        Ok(changed > 0)
    }

    pub fn delete_watch(&self, id: &str) -> AppResult<bool> {
        // `ON DELETE CASCADE` removes its videos.
        let changed = self
            .lock_conn()?
            .execute("DELETE FROM watches WHERE id = ?1", [id])?;
        Ok(changed > 0)
    }

    pub fn known_watch_video_ids(&self, watch_id: &str) -> AppResult<HashSet<String>> {
        let conn = self.lock_conn()?;
        let mut stmt =
            conn.prepare_cached("SELECT video_id FROM watch_videos WHERE watch_id = ?1")?;
        let ids = stmt
            .query_map([watch_id], |row| row.get(0))?
            .collect::<Result<HashSet<_>, _>>()?;
        Ok(ids)
    }

    /// Records a successful check and returns the videos that were not in the list before.
    pub fn record_watch_check(
        &self,
        watch_id: &str,
        now: i64,
        listed: &[ListedVideo],
        wants_video: bool,
        wants_transcript: bool,
    ) -> AppResult<Vec<WatchVideo>> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists = tx.execute(
            "UPDATE watches SET last_checked_at = ?2, last_error = NULL WHERE id = ?1",
            params![watch_id, now],
        )?;
        let mut found = Vec::new();
        // The user may have stopped following it during the check.
        if exists > 0 {
            let mut stmt = tx.prepare(
                "INSERT OR IGNORE INTO watch_videos
                    (watch_id, video_id, title, url, duration, first_seen_at, wants_video, wants_transcript)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for video in listed {
                let inserted = stmt.execute(params![
                    watch_id,
                    video.video_id,
                    video.title,
                    video.url,
                    video.duration,
                    now,
                    wants_video,
                    wants_transcript
                ])?;
                if inserted > 0 {
                    found.push(WatchVideo {
                        watch_id: watch_id.to_string(),
                        video_id: video.video_id.clone(),
                        title: video.title.clone(),
                        url: video.url.clone(),
                        duration: video.duration,
                        first_seen_at: now,
                        wants_video,
                        wants_transcript,
                    });
                }
            }
        }
        tx.commit()?;
        Ok(found)
    }

    pub fn record_watch_error(&self, watch_id: &str, now: i64, error: &str) -> AppResult<()> {
        self.lock_conn()?.execute(
            "UPDATE watches SET last_checked_at = ?2, last_error = ?3 WHERE id = ?1",
            params![watch_id, now, error],
        )?;
        Ok(())
    }

    pub fn list_new_watch_videos(&self, limit: u32) -> AppResult<Vec<WatchVideo>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {VIDEO_COLUMNS} FROM watch_videos
             WHERE wants_video = 1 OR wants_transcript = 1
             ORDER BY first_seen_at DESC, rowid ASC LIMIT ?1"
        ))?;
        let rows = stmt
            .query_map([limit], map_video)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn count_new_watch_videos(&self) -> AppResult<Vec<(String, usize)>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare_cached(
            "SELECT watch_id, COUNT(*) FROM watch_videos
             WHERE wants_video = 1 OR wants_transcript = 1 GROUP BY watch_id",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get(0)?, row.get::<_, i64>(1)?.max(0) as usize))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_watch_video(&self, watch_id: &str, video_id: &str) -> AppResult<Option<WatchVideo>> {
        let conn = self.lock_conn()?;
        let video = conn
            .prepare_cached(&format!(
                "SELECT {VIDEO_COLUMNS} FROM watch_videos WHERE watch_id = ?1 AND video_id = ?2"
            ))?
            .query_row([watch_id, video_id], map_video)
            .optional()?;
        Ok(video)
    }

    /// Marks the video part, the transcript part or both as dealt with.
    pub fn settle_watch_video(
        &self,
        watch_id: &str,
        video_id: &str,
        video: bool,
        transcript: bool,
    ) -> AppResult<()> {
        self.lock_conn()?.execute(
            "UPDATE watch_videos
             SET wants_video = wants_video AND NOT ?3, wants_transcript = wants_transcript AND NOT ?4
             WHERE watch_id = ?1 AND video_id = ?2",
            params![watch_id, video_id, video, transcript],
        )?;
        Ok(())
    }

    /// Remembers which transcript queue item will report on this video.
    pub fn set_watch_transcript_item(
        &self,
        watch_id: &str,
        video_id: &str,
        item_id: &str,
    ) -> AppResult<()> {
        let conn = self.lock_conn()?;
        Self::link_transcript(&conn, watch_id, video_id, item_id)
    }

    pub(super) fn link_transcript(
        conn: &rusqlite::Connection,
        watch_id: &str,
        video_id: &str,
        item_id: &str,
    ) -> AppResult<()> {
        conn.execute(
            "UPDATE watch_videos SET transcript_item_id = ?3, transcript_retry = 0
             WHERE watch_id = ?1 AND video_id = ?2",
            [watch_id, video_id, item_id],
        )?;
        Ok(())
    }

    /// Link and reset together so the worker cannot report a new failure before we clear the old one.
    pub fn retry_watch_transcript(
        &self,
        retry: &TranscriptRetry,
        speech_fallback: bool,
    ) -> AppResult<WatchRetry> {
        let Some(id) = &retry.item_id else {
            return Ok(WatchRetry::Missing);
        };
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let status: Option<String> = tx
            .query_row(
                "SELECT status FROM transcript_queue WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(status) = status else {
            return Ok(WatchRetry::Missing);
        };
        Self::link_transcript(&tx, &retry.video.watch_id, &retry.video.video_id, id)?;
        let result = if matches!(status.as_str(), "queued" | "running") {
            WatchRetry::Pending
        } else {
            // Only the watch-linked row is eligible. Preserve the rest of its original request.
            tx.execute(
                "UPDATE transcript_queue SET request_json = json_set(request_json, '$.speech_fallback', json(?2)) WHERE id = ?1",
                params![id, speech_fallback.to_string()],
            )?;
            Self::requeue_transcript(&tx, id, &now_utc_iso())?;
            WatchRetry::Requeued(id.clone())
        };
        tx.commit()?;
        Ok(result)
    }

    /// Forgets the queue item, or keeps it for another attempt.
    pub fn finish_watch_transcript(&self, item_id: &str, try_again: bool) -> AppResult<()> {
        self.lock_conn()?.execute(
            "UPDATE watch_videos
             SET transcript_retry = ?2, transcript_item_id = CASE WHEN ?2 THEN ?1 END
             WHERE transcript_item_id = ?1",
            params![item_id, try_again],
        )?;
        Ok(())
    }

    /// Transcripts to try again. Gives up on videos first seen before `since`.
    pub fn list_watch_transcript_retries(
        &self,
        watch_id: &str,
        since: i64,
    ) -> AppResult<Vec<TranscriptRetry>> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE watch_videos SET transcript_retry = 0, transcript_item_id = NULL
             WHERE watch_id = ?1 AND transcript_retry = 1 AND first_seen_at < ?2",
            params![watch_id, since],
        )?;
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {VIDEO_COLUMNS}, transcript_item_id FROM watch_videos
             WHERE watch_id = ?1 AND transcript_retry = 1 ORDER BY rowid ASC"
        ))?;
        let rows = stmt
            .query_map([watch_id], |row| {
                Ok(TranscriptRetry {
                    video: map_video(row)?,
                    item_id: row.get(8)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}
