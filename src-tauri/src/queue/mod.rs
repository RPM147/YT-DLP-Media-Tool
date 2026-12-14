pub mod batch;
pub mod scheduler;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tokio::sync::{Notify, Semaphore, broadcast, watch};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, AppResult};
use crate::queue::batch::{
    BatchExtractResult, extract_urls_from_drop, extract_urls_from_file, extract_urls_from_text,
};
use crate::queue::scheduler::{QueueScheduler, ScheduleStatus};
use crate::storage::AppSettings;
use crate::storage::db::{Database, QueueItemRecord};
use crate::tools::ToolSearchConfig;
use crate::tray::{
    OsIntegrationSink, TaskbarProgressUpdate, compute_taskbar_progress,
    format_queue_completion_notification,
};
use crate::ytdlp::args::{YtDlpRuntimePaths, build_download_args, validate_media_url};
use crate::ytdlp::models::{DownloadOptions, DownloadProgressEvent, PostProcessStage};
use crate::ytdlp::{ActiveDownloads, ResolvedYtDlpRuntime, run_download_with_token};

const QUEUE_EVENT_CHANNEL_CAPACITY: usize = 512;
const DB_PROGRESS_MIN_DELTA: f64 = 2.0;
const DB_PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(500);

/// Lifecycle state of an item persisted in SQLite `queue_items`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueueItemStatus {
    Queued,
    Downloading,
    Done,
    Error,
    Cancelled,
}

impl QueueItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Downloading => "downloading",
            Self::Done => "done",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_db_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "downloading" | "running" => Self::Downloading,
            "done" | "completed" => Self::Done,
            "error" | "failed" => Self::Error,
            "cancelled" | "canceled" => Self::Cancelled,
            _ => Self::Queued,
        }
    }
}

/// Hydrated queue item exposed over IPC and live events.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueueItem {
    pub id: String,
    pub url: String,
    pub title: String,
    pub options: DownloadOptions,
    pub status: QueueItemStatus,
    pub progress_pct: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_msg: Option<String>,
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
}

/// Request payload for enqueueing a single media item.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueueAddRequest {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<DownloadOptions>,
}

/// Aggregate counters and execution status for the download queue.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueueSummary {
    pub running: bool,
    pub max_concurrent: u32,
    pub total: usize,
    pub queued: usize,
    pub downloading: usize,
    pub done: usize,
    pub error: usize,
    pub cancelled: usize,
    pub overall_progress_pct: f64,
}

/// Full queue state snapshot returned to UI subscribers on initial load or reconnect.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueueSnapshot {
    pub summary: QueueSummary,
    pub items: Vec<QueueItem>,
    pub schedule: ScheduleStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueueExportResult {
    pub path: String,
    pub exported_count: usize,
}

/// Result returned when batch-importing URLs from text, `.txt` files, or drag-and-drop.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BatchImportResponse {
    pub added_items: Vec<QueueItem>,
    pub duplicate_count: usize,
    pub skipped_count: usize,
    #[serde(default)]
    pub source_files: Vec<String>,
}

/// Streaming event emitted to frontend `tauri::ipc::Channel<QueueEvent>` subscribers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum QueueEvent {
    Snapshot {
        summary: QueueSummary,
        items: Vec<QueueItem>,
        schedule: ScheduleStatus,
    },
    QueueStarted {
        max_concurrent: u32,
        queued_count: usize,
    },
    QueueStopped {
        requeued_count: usize,
    },
    QueueCompleted {
        completed_count: usize,
        failed_count: usize,
        cancelled_count: usize,
    },
    ItemAdded {
        item: Box<QueueItem>,
    },
    ItemRemoved {
        item_id: String,
    },
    QueueReordered {
        ordered_ids: Vec<String>,
    },
    QueueCleared {
        removed_count: usize,
    },
    ItemStatusChanged {
        item_id: String,
        status: QueueItemStatus,
        progress_pct: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_msg: Option<String>,
        overall_progress_pct: f64,
    },
    ItemProgress {
        item_id: String,
        percent: f64,
        overall_progress_pct: f64,
        downloaded_bytes: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_bytes: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed_bytes_per_sec: Option<f64>,
        speed_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        eta_seconds: Option<u64>,
        eta_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fragment_index: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fragment_count: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filename: Option<String>,
    },
    ItemPostProcess {
        item_id: String,
        stage: PostProcessStage,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        postprocessor: Option<String>,
        message: String,
    },
    ItemLog {
        item_id: String,
        stream: String,
        line: String,
    },
    ScheduleUpdated {
        schedule: ScheduleStatus,
    },
    ScheduleTriggered {
        schedule_id: String,
    },
}

struct QueuePoolState {
    running: bool,
    accepting_work: bool,
    current_run_id: u64,
    max_concurrent: u32,
    run_cancel: Option<CancellationToken>,
    item_tokens: HashMap<String, CancellationToken>,
    worker_done: HashMap<String, watch::Receiver<bool>>,
    explicitly_cancelled: HashSet<String>,
    pending_cancellations: HashSet<String>,
    removed_ids: HashSet<String>,
    run_progress: HashMap<String, f64>,
    completed_in_run: usize,
    failed_in_run: usize,
    cancelled_in_run: usize,
    requeued_on_stop: usize,
    last_taskbar: Option<TaskbarProgressUpdate>,
}

impl Default for QueuePoolState {
    fn default() -> Self {
        Self {
            running: false,
            accepting_work: false,
            current_run_id: 0,
            max_concurrent: 2,
            run_cancel: None,
            item_tokens: HashMap::new(),
            worker_done: HashMap::new(),
            explicitly_cancelled: HashSet::new(),
            pending_cancellations: HashSet::new(),
            removed_ids: HashSet::new(),
            run_progress: HashMap::new(),
            completed_in_run: 0,
            failed_in_run: 0,
            cancelled_in_run: 0,
            requeued_on_stop: 0,
            last_taskbar: None,
        }
    }
}

impl QueuePoolState {
    fn overall_run_progress(&self) -> f64 {
        if self.run_progress.is_empty() {
            return 0.0;
        }
        let total: f64 = self
            .run_progress
            .values()
            .map(|pct| {
                if pct.is_finite() {
                    pct.clamp(0.0, 100.0)
                } else {
                    0.0
                }
            })
            .sum();
        let avg = total / (self.run_progress.len() as f64);
        (avg * 100.0).round() / 100.0
    }

    fn take_taskbar_update(
        &mut self,
        update: TaskbarProgressUpdate,
    ) -> Option<TaskbarProgressUpdate> {
        if self.last_taskbar != Some(update) {
            self.last_taskbar = Some(update);
            Some(update)
        } else {
            None
        }
    }
}

/// Persistent SQLite-backed parallel download queue manager with per-item cancellation,
/// configurable concurrency (`1..=4`), live `tauri::ipc::Channel` streaming, scheduling,
/// and OS taskbar/notification integration.
pub struct QueueManager {
    db: Database,
    settings: Arc<RwLock<AppSettings>>,
    managed_bin_dir: PathBuf,
    active_downloads: ActiveDownloads,
    os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>>,
    events_tx: broadcast::Sender<QueueEvent>,
    scheduler: QueueScheduler,
    runtime: Arc<Mutex<QueuePoolState>>,
    running_flag: Arc<AtomicBool>,
    work_notify: Arc<Notify>,
    running_watch_tx: watch::Sender<bool>,
    lifecycle_lock: tokio::sync::Mutex<()>,
}

impl QueueManager {
    pub fn new(
        db: Database,
        settings: Arc<RwLock<AppSettings>>,
        managed_bin_dir: PathBuf,
        active_downloads: ActiveDownloads,
        os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>>,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(QUEUE_EVENT_CHANNEL_CAPACITY);
        let (running_watch_tx, _) = watch::channel(false);
        let initial_concurrency = settings
            .read()
            .map(|s| s.max_concurrent_downloads.clamp(1, 4))
            .unwrap_or(2);

        Arc::new(Self {
            db,
            settings,
            managed_bin_dir,
            active_downloads,
            os_sink,
            events_tx,
            scheduler: QueueScheduler::new(),
            runtime: Arc::new(Mutex::new(QueuePoolState {
                max_concurrent: initial_concurrency,
                ..Default::default()
            })),
            running_flag: Arc::new(AtomicBool::new(false)),
            work_notify: Arc::new(Notify::new()),
            running_watch_tx,
            lifecycle_lock: tokio::sync::Mutex::new(()),
        })
    }

    pub fn is_running(&self) -> bool {
        self.running_flag.load(Ordering::Acquire)
    }

    pub fn subscribe_broadcast(&self) -> broadcast::Receiver<QueueEvent> {
        self.events_tx.subscribe()
    }

    /// Attaches a `tauri::ipc::Channel<QueueEvent>`, sends an immediate `Snapshot` event,
    /// and forwards all live queue/item events until the channel closes.
    pub fn attach_channel(
        self: &Arc<Self>,
        channel: Channel<QueueEvent>,
    ) -> AppResult<QueueSnapshot> {
        // Subscribe BEFORE taking snapshot so no intermediate event is missed.
        let mut rx = self.events_tx.subscribe();
        let snapshot = self.snapshot()?;
        if channel
            .send(QueueEvent::Snapshot {
                summary: snapshot.summary.clone(),
                items: snapshot.items.clone(),
                schedule: snapshot.schedule.clone(),
            })
            .is_err()
        {
            return Ok(snapshot);
        }

        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        if channel.send(event).is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let Some(mgr) = weak.upgrade() else {
                            break;
                        };
                        if let Ok(fresh) = mgr.snapshot()
                            && channel
                                .send(QueueEvent::Snapshot {
                                    summary: fresh.summary,
                                    items: fresh.items,
                                    schedule: fresh.schedule,
                                })
                                .is_err()
                        {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        Ok(snapshot)
    }

    pub fn list_items(&self) -> AppResult<Vec<QueueItem>> {
        let records = self.db.list_queue_items()?;
        let live_progress: HashMap<String, f64> = self
            .runtime
            .lock()
            .map(|state| {
                if state.running {
                    state.run_progress.clone()
                } else {
                    HashMap::new()
                }
            })
            .unwrap_or_default();

        Ok(records
            .into_iter()
            .map(|rec| {
                let mut item = hydrate_queue_item(rec);
                if item.status == QueueItemStatus::Downloading
                    && let Some(&pct) = live_progress.get(&item.id)
                {
                    item.progress_pct = pct;
                }
                item
            })
            .collect())
    }

    pub fn summary(&self) -> AppResult<QueueSummary> {
        let items = self.list_items()?;
        Ok(self.compute_summary_from_items(&items))
    }

    pub fn snapshot(&self) -> AppResult<QueueSnapshot> {
        let items = self.list_items()?;
        let summary = self.compute_summary_from_items(&items);
        let schedule = self.scheduler.status();
        Ok(QueueSnapshot {
            summary,
            items,
            schedule,
        })
    }

    pub fn add_item(&self, request: QueueAddRequest) -> AppResult<QueueItem> {
        let settings = self.read_settings()?;
        let (validated_url, title, options) = prepare_queue_item_input(&request, &settings)?;
        let options_json = serde_json::to_string(&options)?;

        let record = self
            .db
            .append_queue_item(&validated_url, &title, &options_json, "queued")?;
        let item = hydrate_queue_item(record);

        let (should_notify_pool, taskbar_update) = if let Ok(mut state) = self.runtime.lock() {
            if state.accepting_work {
                state.run_progress.insert(item.id.clone(), 0.0);
                let update = compute_taskbar_progress(
                    true,
                    state.overall_run_progress(),
                    state.run_progress.len(),
                    false,
                );
                (true, state.take_taskbar_update(update))
            } else {
                (false, None)
            }
        } else {
            (false, None)
        };

        self.apply_taskbar_update(taskbar_update);
        self.emit(QueueEvent::ItemAdded {
            item: Box::new(item.clone()),
        });
        if should_notify_pool {
            self.work_notify.notify_one();
        } else if !self.is_running() {
            self.refresh_idle_taskbar();
        }

        Ok(item)
    }

    pub fn add_items(&self, requests: Vec<QueueAddRequest>) -> AppResult<Vec<QueueItem>> {
        let mut added = Vec::with_capacity(requests.len());
        for request in requests {
            added.push(self.add_item(request)?);
        }
        Ok(added)
    }

    pub fn format_export_text(&self, include_completed: bool) -> AppResult<(String, usize)> {
        let mut seen = HashSet::new();
        let mut content = format!("{}\n", batch::EXPORT_HEADER);
        for item in self.list_items()? {
            if !include_completed && item.status == QueueItemStatus::Done {
                continue;
            }
            let url = validate_media_url(&item.url)?;
            if seen.insert(url.clone()) {
                content.push_str(&url);
                content.push('\n');
            }
        }
        if seen.is_empty() {
            return Err(AppError::Validation(
                "No queue URLs available to export".into(),
            ));
        }
        Ok((content, seen.len()))
    }

    pub fn export_batch_file(
        &self,
        path: &Path,
        include_completed: bool,
    ) -> AppResult<QueueExportResult> {
        let raw = path.to_string_lossy();
        if raw.trim().is_empty()
            || raw.chars().any(char::is_control)
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
            || path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().contains(':'))
        {
            return Err(AppError::Validation(
                "Choose a valid .txt file for queue export".into(),
            ));
        }
        let (content, exported_count) = self.format_export_text(include_completed)?;
        crate::storage::atomic_write_bytes(path, content.as_bytes())?;
        Ok(QueueExportResult {
            path: raw.into_owned(),
            exported_count,
        })
    }

    pub fn import_batch_text(
        &self,
        text: &str,
        options: Option<DownloadOptions>,
    ) -> AppResult<BatchImportResponse> {
        let extracted = extract_urls_from_text(text);
        self.enqueue_extracted_batch(extracted, options)
    }

    pub fn import_batch_file(
        &self,
        path: &Path,
        options: Option<DownloadOptions>,
    ) -> AppResult<BatchImportResponse> {
        let extracted = extract_urls_from_file(path)?;
        self.enqueue_extracted_batch(extracted, options)
    }

    pub fn import_drop(
        &self,
        paths: &[String],
        text: Option<&str>,
        options: Option<DownloadOptions>,
    ) -> AppResult<BatchImportResponse> {
        let extracted = extract_urls_from_drop(paths, text)?;
        self.enqueue_extracted_batch(extracted, options)
    }

    fn enqueue_extracted_batch(
        &self,
        extracted: BatchExtractResult,
        options: Option<DownloadOptions>,
    ) -> AppResult<BatchImportResponse> {
        let mut added_items = Vec::with_capacity(extracted.urls.len());
        for url in extracted.urls {
            let item = self.add_item(QueueAddRequest {
                url,
                title: None,
                options: options.clone(),
            })?;
            added_items.push(item);
        }

        Ok(BatchImportResponse {
            added_items,
            duplicate_count: extracted.duplicate_count,
            skipped_count: extracted.skipped_count,
            source_files: extracted.source_files,
        })
    }

    /// Removes an item from the queue. If the item is actively downloading, cancels its
    /// `CancellationToken` and awaits OS process-tree cleanup before returning so no
    /// lingering subprocess or partial file lock races with subsequent operations.
    pub async fn remove_item(&self, item_id: &str) -> AppResult<bool> {
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }

        let (maybe_token, maybe_done_rx, taskbar_update) =
            if let Ok(mut state) = self.runtime.lock() {
                if state.running {
                    state.removed_ids.insert(trimmed.to_string());
                }
                let token = state.item_tokens.get(trimmed).cloned();
                let done_rx = state.worker_done.get(trimmed).cloned();
                state.run_progress.remove(trimmed);
                let bar = if state.running {
                    let update = compute_taskbar_progress(
                        true,
                        state.overall_run_progress(),
                        state.run_progress.len(),
                        false,
                    );
                    state.take_taskbar_update(update)
                } else {
                    None
                };
                (token, done_rx, bar)
            } else {
                (None, None, None)
            };

        self.apply_taskbar_update(taskbar_update);

        let deleted = self.db.delete_queue_item(trimmed)?;

        if let Some(token) = maybe_token {
            token.cancel();
        }
        if let Some(mut done_rx) = maybe_done_rx {
            let _ = done_rx.wait_for(|&done| done).await;
        }

        if deleted {
            self.emit(QueueEvent::ItemRemoved {
                item_id: trimmed.to_string(),
            });
            if !self.is_running() {
                self.refresh_idle_taskbar();
            }
        }
        Ok(deleted)
    }

    pub async fn clear(&self, only_finished: bool) -> AppResult<usize> {
        if !only_finished {
            let _ = self.stop().await?;
        }

        let removed_ids = self.db.clear_queue_items_returning_ids(only_finished)?;
        let removed = removed_ids.len();

        let taskbar_update = if let Ok(mut state) = self.runtime.lock() {
            if state.running {
                for id in &removed_ids {
                    state.run_progress.remove(id);
                }
                let update = compute_taskbar_progress(
                    true,
                    state.overall_run_progress(),
                    state.run_progress.len(),
                    false,
                );
                state.take_taskbar_update(update)
            } else if !only_finished {
                state.take_taskbar_update(TaskbarProgressUpdate::none())
            } else {
                None
            }
        } else {
            None
        };
        self.apply_taskbar_update(taskbar_update);

        if only_finished && !self.is_running() {
            self.refresh_idle_taskbar();
        }

        self.emit(QueueEvent::QueueCleared {
            removed_count: removed,
        });
        Ok(removed)
    }

    pub fn reorder(&self, ordered_ids: Vec<String>) -> AppResult<Vec<QueueItem>> {
        let records = self.db.reorder_queue_items(&ordered_ids)?;
        let items: Vec<QueueItem> = records.into_iter().map(hydrate_queue_item).collect();
        let actual_order: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        self.emit(QueueEvent::QueueReordered {
            ordered_ids: actual_order,
        });
        Ok(items)
    }

    pub fn retry_item(&self, item_id: &str) -> AppResult<QueueItem> {
        let trimmed = item_id.trim();
        let updated = self.db.retry_queue_item_atomic(trimmed)?;
        let item = hydrate_queue_item(updated);

        let (should_notify, maybe_overall, taskbar_update) =
            if let Ok(mut state) = self.runtime.lock() {
                if state.accepting_work {
                    state.run_progress.insert(item.id.clone(), 0.0);
                    let overall = state.overall_run_progress();
                    let update =
                        compute_taskbar_progress(true, overall, state.run_progress.len(), false);
                    (true, Some(overall), state.take_taskbar_update(update))
                } else {
                    (false, None, None)
                }
            } else {
                (false, Some(0.0), None)
            };
        self.apply_taskbar_update(taskbar_update);
        let overall = maybe_overall.unwrap_or_else(|| self.compute_idle_overall_progress());

        self.emit(QueueEvent::ItemStatusChanged {
            item_id: item.id.clone(),
            status: QueueItemStatus::Queued,
            progress_pct: 0.0,
            title: Some(item.title.clone()),
            error_code: None,
            error_msg: None,
            overall_progress_pct: overall,
        });

        if should_notify {
            self.work_notify.notify_one();
        } else if !self.is_running() {
            self.refresh_idle_taskbar();
        }

        Ok(item)
    }

    pub fn retry_failed(&self) -> AppResult<usize> {
        let reset = self.db.reset_failed_queue_items()?;
        if reset.is_empty() {
            return Ok(0);
        }

        let (should_notify, maybe_overall, taskbar_update) =
            if let Ok(mut state) = self.runtime.lock() {
                if state.accepting_work {
                    for rec in &reset {
                        state.run_progress.insert(rec.id.clone(), 0.0);
                    }
                    let overall = state.overall_run_progress();
                    let update =
                        compute_taskbar_progress(true, overall, state.run_progress.len(), false);
                    (true, Some(overall), state.take_taskbar_update(update))
                } else {
                    (false, None, None)
                }
            } else {
                (false, Some(0.0), None)
            };
        self.apply_taskbar_update(taskbar_update);
        let overall = maybe_overall.unwrap_or_else(|| self.compute_idle_overall_progress());

        for rec in &reset {
            self.emit(QueueEvent::ItemStatusChanged {
                item_id: rec.id.clone(),
                status: QueueItemStatus::Queued,
                progress_pct: 0.0,
                title: Some(rec.title.clone()),
                error_code: None,
                error_msg: None,
                overall_progress_pct: overall,
            });
        }

        if should_notify {
            self.work_notify.notify_one();
        } else if !self.is_running() {
            self.refresh_idle_taskbar();
        }

        Ok(reset.len())
    }

    /// Cancels a single queue item immediately.
    /// - If actively downloading, cancels ONLY that item's `CancellationToken` (killing its
    ///   OS process tree immediately without disrupting parallel sibling downloads).
    /// - If queued, atomically transitions it directly to `cancelled`.
    pub fn cancel_item(&self, item_id: &str) -> AppResult<bool> {
        let trimmed = item_id.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }

        // First check active downloading token under runtime lock.
        {
            let mut state = self
                .runtime
                .lock()
                .map_err(|_| AppError::Internal("Queue runtime lock poisoned".to_string()))?;
            if let Some(token) = state.item_tokens.get(trimmed).cloned() {
                state.explicitly_cancelled.insert(trimmed.to_string());
                token.cancel();
                return Ok(true);
            }
        }

        // Atomically transition from `queued` -> `cancelled` so we never overwrite an item
        // that the dispatcher concurrently claimed as `downloading`.
        if self.db.cancel_queued_item_if_queued(trimmed)? {
            let (maybe_overall, taskbar_update) = if let Ok(mut state) = self.runtime.lock() {
                state.run_progress.remove(trimmed);
                if state.running {
                    let overall = state.overall_run_progress();
                    let update =
                        compute_taskbar_progress(true, overall, state.run_progress.len(), false);
                    (Some(overall), state.take_taskbar_update(update))
                } else {
                    (None, None)
                }
            } else {
                (Some(0.0), None)
            };
            self.apply_taskbar_update(taskbar_update);
            let overall = maybe_overall.unwrap_or_else(|| self.compute_idle_overall_progress());

            self.emit(QueueEvent::ItemStatusChanged {
                item_id: trimmed.to_string(),
                status: QueueItemStatus::Cancelled,
                progress_pct: 0.0,
                title: None,
                error_code: None,
                error_msg: None,
                overall_progress_pct: overall,
            });
            if !self.is_running() {
                self.refresh_idle_taskbar();
            }

            return Ok(true);
        }

        // Handle the narrow claim window where the dispatcher transitioned the SQLite row to
        // `downloading` right between our first lock check and the conditional UPDATE.
        let is_downloading = self.db.get_queue_item(trimmed)?.is_some_and(|rec| {
            QueueItemStatus::from_db_str(&rec.status) == QueueItemStatus::Downloading
        });
        if is_downloading {
            let mut state = self
                .runtime
                .lock()
                .map_err(|_| AppError::Internal("Queue runtime lock poisoned".to_string()))?;
            if let Some(token) = state.item_tokens.get(trimmed).cloned() {
                state.explicitly_cancelled.insert(trimmed.to_string());
                token.cancel();
                return Ok(true);
            }
            if state.running {
                state.pending_cancellations.insert(trimmed.to_string());
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Starts the parallel download pool (`tokio::sync::Semaphore(max_concurrent_downloads)`).
    /// Idempotent when already running or when no `queued` items exist.
    pub async fn start(self: &Arc<Self>) -> AppResult<QueueSummary> {
        let _guard = self.lifecycle_lock.lock().await;

        let (already_accepting, draining) = self
            .runtime
            .lock()
            .map(|s| {
                (
                    s.running && s.accepting_work,
                    s.running && !s.accepting_work,
                )
            })
            .unwrap_or((false, false));

        if already_accepting {
            return self.summary();
        }
        if draining {
            // Previous run has exited its dispatch loop and is finalizing completion events;
            // wait for it to settle cleanly before starting a fresh run for newly queued items.
            self.wait_until_idle().await;
        }

        let all_items = self.db.list_queue_items()?;
        let queued_items: Vec<&QueueItemRecord> = all_items
            .iter()
            .filter(|rec| QueueItemStatus::from_db_str(&rec.status) == QueueItemStatus::Queued)
            .collect();

        if queued_items.is_empty() {
            return self.summary();
        }

        // Validate yt-dlp binary availability upfront so missing tools surface immediately.
        let _runtime_check = self.resolve_ytdlp_runtime()?;

        let settings = self.read_settings()?;
        let max_concurrent = settings.max_concurrent_downloads.clamp(1, 4);
        let run_cancel = CancellationToken::new();

        let (run_id, initial_taskbar) = {
            let mut state = self
                .runtime
                .lock()
                .map_err(|_| AppError::Internal("Queue runtime lock poisoned".to_string()))?;
            state.current_run_id = state.current_run_id.wrapping_add(1).max(1);
            state.running = true;
            state.accepting_work = true;
            state.max_concurrent = max_concurrent;
            state.run_cancel = Some(run_cancel.clone());
            state.item_tokens.clear();
            state.worker_done.clear();
            state.explicitly_cancelled.clear();
            state.pending_cancellations.clear();
            state.removed_ids.clear();
            state.run_progress.clear();
            for item in &queued_items {
                state.run_progress.insert(item.id.clone(), 0.0);
            }
            state.completed_in_run = 0;
            state.failed_in_run = 0;
            state.cancelled_in_run = 0;
            state.requeued_on_stop = 0;
            state.last_taskbar = None;

            let initial_bar = compute_taskbar_progress(true, 0.0, state.run_progress.len(), false);
            let bar_update = state.take_taskbar_update(initial_bar);
            (state.current_run_id, bar_update)
        };

        self.running_flag.store(true, Ordering::Release);
        let _ = self.running_watch_tx.send_replace(true);
        self.apply_taskbar_update(initial_taskbar);
        self.sink().sync_tray_state(true, settings.language);
        self.emit(QueueEvent::QueueStarted {
            max_concurrent,
            queued_count: queued_items.len(),
        });

        let mgr = Arc::clone(self);
        tokio::spawn(async move {
            mgr.run_dispatcher_loop(run_id, max_concurrent, run_cancel)
                .await;
        });

        self.summary()
    }

    /// Stops the active parallel download pool, immediately terminating all running
    /// downloads and returning interrupted active items to `queued` status so a later
    /// `start()` cleanly resumes them. Returns how many active items were requeued.
    pub async fn stop(&self) -> AppResult<usize> {
        let _guard = self.lifecycle_lock.lock().await;

        let was_running = {
            let state = self
                .runtime
                .lock()
                .map_err(|_| AppError::Internal("Queue runtime lock poisoned".to_string()))?;
            if let Some(cancel) = &state.run_cancel {
                cancel.cancel();
            }
            state.running
        };

        if !was_running {
            return Ok(0);
        }

        self.wait_until_idle().await;

        let requeued = self
            .runtime
            .lock()
            .map(|state| state.requeued_on_stop)
            .unwrap_or(0);
        Ok(requeued)
    }

    /// Synchronously signals cancellation to any scheduled trigger and all active downloads
    /// (used during app shutdown / window close).
    pub fn cancel_all_nonblocking(&self) {
        self.scheduler.cancel();
        if let Ok(state) = self.runtime.lock() {
            if let Some(cancel) = &state.run_cancel {
                cancel.cancel();
            }
            for token in state.item_tokens.values() {
                token.cancel();
            }
        }
    }

    /// Awaits until the background dispatcher and all spawned workers have completely exited.
    pub async fn wait_until_idle(&self) {
        let mut rx = self.running_watch_tx.subscribe();
        let _ = rx.wait_for(|&running| !running).await;
    }

    /// Schedules automatic queue start for `HH:mm` (wrapping to tomorrow if past) or
    /// `YYYY-MM-DD HH:mm`. Replaces any existing active schedule.
    pub fn schedule(self: &Arc<Self>, time_input: &str) -> AppResult<ScheduleStatus> {
        let weak = Arc::downgrade(self);
        let status = self
            .scheduler
            .schedule(time_input, move |schedule_id| async move {
                if let Some(mgr) = weak.upgrade() {
                    mgr.on_schedule_triggered(schedule_id).await;
                }
            })?;
        self.emit(QueueEvent::ScheduleUpdated {
            schedule: status.clone(),
        });
        Ok(status)
    }

    /// Schedules automatic queue start at an exact UTC instant (primarily for deterministic tests).
    pub fn schedule_at_utc(
        self: &Arc<Self>,
        target_utc: chrono::DateTime<chrono::Utc>,
        display_local: String,
        raw_input: String,
    ) -> AppResult<ScheduleStatus> {
        let weak = Arc::downgrade(self);
        let status = self.scheduler.schedule_at_utc(
            target_utc,
            display_local,
            raw_input,
            move |schedule_id| async move {
                if let Some(mgr) = weak.upgrade() {
                    mgr.on_schedule_triggered(schedule_id).await;
                }
            },
        )?;
        self.emit(QueueEvent::ScheduleUpdated {
            schedule: status.clone(),
        });
        Ok(status)
    }

    pub fn cancel_schedule(&self) -> bool {
        let cancelled = self.scheduler.cancel();
        if cancelled {
            self.emit(QueueEvent::ScheduleUpdated {
                schedule: ScheduleStatus::default(),
            });
        }
        cancelled
    }

    pub fn schedule_status(&self) -> ScheduleStatus {
        self.scheduler.status()
    }

    async fn on_schedule_triggered(self: &Arc<Self>, schedule_id: String) {
        self.emit(QueueEvent::ScheduleTriggered { schedule_id });
        self.emit(QueueEvent::ScheduleUpdated {
            schedule: ScheduleStatus::default(),
        });
        let _ = self.start().await;
    }

    async fn run_dispatcher_loop(
        self: Arc<Self>,
        run_id: u64,
        max_concurrent: u32,
        run_cancel: CancellationToken,
    ) {
        struct RunExitGuard {
            run_id: u64,
            runtime: Arc<Mutex<QueuePoolState>>,
            running_flag: Arc<AtomicBool>,
            running_watch_tx: watch::Sender<bool>,
        }
        impl Drop for RunExitGuard {
            fn drop(&mut self) {
                let is_current = if let Ok(mut state) = self.runtime.lock() {
                    if state.current_run_id == self.run_id {
                        state.running = false;
                        state.accepting_work = false;
                        state.run_cancel = None;
                        state.item_tokens.clear();
                        state.worker_done.clear();
                        state.explicitly_cancelled.clear();
                        state.pending_cancellations.clear();
                        state.removed_ids.clear();
                        state.run_progress.clear();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if is_current {
                    self.running_flag.store(false, Ordering::Release);
                    let _ = self.running_watch_tx.send_replace(false);
                }
            }
        }

        let _exit_guard = RunExitGuard {
            run_id,
            runtime: Arc::clone(&self.runtime),
            running_flag: Arc::clone(&self.running_flag),
            running_watch_tx: self.running_watch_tx.clone(),
        };

        let semaphore = Arc::new(Semaphore::new(max_concurrent as usize));
        let mut workers = JoinSet::new();

        loop {
            if run_cancel.is_cancelled() {
                break;
            }

            // Reap any workers that already finished without blocking.
            while workers.try_join_next().is_some() {}

            let has_queued = self.db.has_queued_items().unwrap_or(false);
            if !has_queued {
                if workers.is_empty() {
                    // Mark `accepting_work = false` BEFORE the final DB check so any concurrent
                    // `add_item`/`retry_item` either lands before our check (and we keep running)
                    // or observes `accepting_work == false` and will not assume this run handles it.
                    if let Ok(mut state) = self.runtime.lock() {
                        state.accepting_work = false;
                    }
                    if !run_cancel.is_cancelled() && self.db.has_queued_items().unwrap_or(false) {
                        if let Ok(mut state) = self.runtime.lock() {
                            state.accepting_work = true;
                        }
                        continue;
                    }
                    break;
                }
                tokio::select! {
                    biased;
                    _ = run_cancel.cancelled() => break,
                    _ = workers.join_next() => continue,
                    _ = self.work_notify.notified() => continue,
                }
            }

            let permit = tokio::select! {
                biased;
                _ = run_cancel.cancelled() => break,
                acquired = Arc::clone(&semaphore).acquire_owned() => match acquired {
                    Ok(permit) => permit,
                    Err(_) => break,
                }
            };

            if run_cancel.is_cancelled() {
                drop(permit);
                break;
            }

            let claimed = match self.db.claim_next_queued_item() {
                Ok(Some(rec)) => rec,
                Ok(None) => {
                    drop(permit);
                    continue;
                }
                Err(_) => {
                    drop(permit);
                    break;
                }
            };

            let item_cancel = run_cancel.child_token();
            let (done_tx, done_rx) = watch::channel(false);

            enum ClaimDisposition {
                Proceed(f64),
                Removed,
                Cancelled(f64, Option<TaskbarProgressUpdate>),
            }

            let disposition = if let Ok(mut state) = self.runtime.lock() {
                if state.removed_ids.remove(&claimed.id) {
                    ClaimDisposition::Removed
                } else if state.pending_cancellations.remove(&claimed.id) {
                    state.run_progress.remove(&claimed.id);
                    state.cancelled_in_run += 1;
                    let overall = state.overall_run_progress();
                    let bar = compute_taskbar_progress(
                        state.running,
                        overall,
                        state.run_progress.len(),
                        false,
                    );
                    ClaimDisposition::Cancelled(overall, state.take_taskbar_update(bar))
                } else {
                    state
                        .item_tokens
                        .insert(claimed.id.clone(), item_cancel.clone());
                    state.worker_done.insert(claimed.id.clone(), done_rx);
                    state.run_progress.entry(claimed.id.clone()).or_insert(0.0);
                    ClaimDisposition::Proceed(state.overall_run_progress())
                }
            } else {
                ClaimDisposition::Proceed(0.0)
            };

            let overall = match disposition {
                ClaimDisposition::Removed => {
                    let _ = self.db.delete_queue_item(&claimed.id);
                    drop(permit);
                    continue;
                }
                ClaimDisposition::Cancelled(overall, bar_update) => {
                    let _ = self.db.update_queue_item_status(
                        &claimed.id,
                        QueueItemStatus::Cancelled.as_str(),
                        0.0,
                        None,
                    );
                    self.apply_taskbar_update(bar_update);
                    self.emit(QueueEvent::ItemStatusChanged {
                        item_id: claimed.id.clone(),
                        status: QueueItemStatus::Cancelled,
                        progress_pct: 0.0,
                        title: None,
                        error_code: None,
                        error_msg: None,
                        overall_progress_pct: overall,
                    });
                    drop(permit);
                    continue;
                }
                ClaimDisposition::Proceed(overall) => overall,
            };

            self.emit(QueueEvent::ItemStatusChanged {
                item_id: claimed.id.clone(),
                status: QueueItemStatus::Downloading,
                progress_pct: 0.0,
                title: Some(claimed.title.clone()),
                error_code: None,
                error_msg: None,
                overall_progress_pct: overall,
            });

            let mgr = Arc::clone(&self);
            let run_cancel_clone = run_cancel.clone();
            workers.spawn(async move {
                let _permit = permit;
                mgr.execute_worker_item(claimed, item_cancel, run_cancel_clone, done_tx)
                    .await;
            });
        }

        if let Ok(mut state) = self.runtime.lock() {
            state.accepting_work = false;
        }

        // Wait for all active workers to finish killing/reaping their processes and committing SQLite rows.
        while workers.join_next().await.is_some() {}

        let was_stopped = run_cancel.is_cancelled();
        let settings = self.read_settings().unwrap_or_default();
        let remaining_queued = self.db.has_queued_items().unwrap_or(false);

        let (completed, failed, cancelled, requeued, final_taskbar) = {
            let mut state = self.runtime.lock().expect("queue runtime mutex poisoned");
            let completed = state.completed_in_run;
            let failed = state.failed_in_run;
            let cancelled = state.cancelled_in_run;
            let requeued = state.requeued_on_stop;
            let final_overall = state.overall_run_progress();

            let final_bar =
                compute_taskbar_progress(false, final_overall, 0, was_stopped && remaining_queued);
            let bar_update = state.take_taskbar_update(final_bar);

            (completed, failed, cancelled, requeued, bar_update)
        };

        self.apply_taskbar_update(final_taskbar);
        self.sink().sync_tray_state(false, settings.language);

        if was_stopped {
            self.emit(QueueEvent::QueueStopped {
                requeued_count: requeued,
            });
        } else {
            self.emit(QueueEvent::QueueCompleted {
                completed_count: completed,
                failed_count: failed,
                cancelled_count: cancelled,
            });

            if settings.notify_on_complete && (completed > 0 || failed > 0) {
                let (title, body) =
                    format_queue_completion_notification(settings.language, completed, failed);
                self.sink().notify(&title, &body);
            }
        }
        // `_exit_guard` drops right here, clearing `state.running = false` and flipping
        // `running_watch_tx` to `false` AFTER all events, tray sync, and notifications ran.
    }

    async fn execute_worker_item(
        self: Arc<Self>,
        record: QueueItemRecord,
        item_cancel: CancellationToken,
        run_cancel: CancellationToken,
        done_tx: watch::Sender<bool>,
    ) {
        struct WorkerDoneGuard {
            item_id: String,
            runtime: Arc<Mutex<QueuePoolState>>,
            done_tx: watch::Sender<bool>,
        }
        impl Drop for WorkerDoneGuard {
            fn drop(&mut self) {
                let _ = self.done_tx.send_replace(true);
                if let Ok(mut state) = self.runtime.lock() {
                    state.item_tokens.remove(&self.item_id);
                    state.worker_done.remove(&self.item_id);
                }
            }
        }

        let item_id = record.id.clone();
        let _done_guard = WorkerDoneGuard {
            item_id: item_id.clone(),
            runtime: Arc::clone(&self.runtime),
            done_tx,
        };

        let settings = self.read_settings().unwrap_or_default();
        let runtime = match self.resolve_ytdlp_runtime() {
            Ok(rt) => rt,
            Err(err) => {
                let was_removed = self
                    .runtime
                    .lock()
                    .map(|mut state| state.removed_ids.remove(&item_id))
                    .unwrap_or(false);
                if !was_removed {
                    self.finalize_worker_error(&item_id, 0.0, err);
                }
                return;
            }
        };

        let mut options = parse_options_with_fallback(&record, &settings);
        options.url = record.url.clone();
        options.download_id = Some(item_id.clone());

        let last_pct = Arc::new(Mutex::new(0.0_f64));
        let last_db_pct = Arc::new(Mutex::new(0.0_f64));
        let last_db_write = Arc::new(Mutex::new(Instant::now()));

        let mgr_cb = Arc::clone(&self);
        let item_id_cb = item_id.clone();
        let last_pct_cb = Arc::clone(&last_pct);
        let last_db_pct_cb = Arc::clone(&last_db_pct);
        let last_db_write_cb = Arc::clone(&last_db_write);

        let dl_result = run_download_with_token(
            &options,
            &runtime,
            &self.db,
            settings.max_history,
            &self.active_downloads,
            item_cancel,
            move |evt| match evt {
                DownloadProgressEvent::Progress {
                    percent,
                    downloaded_bytes,
                    total_bytes,
                    speed_bytes_per_sec,
                    speed_text,
                    eta_seconds,
                    eta_text,
                    fragment_index,
                    fragment_count,
                    filename,
                    ..
                } => {
                    let clean_pct = if percent.is_finite() {
                        percent.clamp(0.0, 100.0)
                    } else {
                        0.0
                    };
                    if let Ok(mut lp) = last_pct_cb.lock() {
                        *lp = clean_pct;
                    }

                    let (overall, bar_update) = if let Ok(mut state) = mgr_cb.runtime.lock() {
                        if state.removed_ids.contains(&item_id_cb) {
                            return;
                        }
                        state.run_progress.insert(item_id_cb.clone(), clean_pct);
                        let overall = state.overall_run_progress();
                        let bar = compute_taskbar_progress(
                            state.running,
                            overall,
                            state.run_progress.len(),
                            false,
                        );
                        (overall, state.take_taskbar_update(bar))
                    } else {
                        (clean_pct, None)
                    };

                    let should_write_db = {
                        let prev = last_db_pct_cb.lock().map(|g| *g).unwrap_or(0.0);
                        let elapsed = last_db_write_cb
                            .lock()
                            .map(|g| g.elapsed())
                            .unwrap_or(DB_PROGRESS_MIN_INTERVAL);
                        (clean_pct - prev).abs() >= DB_PROGRESS_MIN_DELTA
                            || elapsed >= DB_PROGRESS_MIN_INTERVAL
                    };
                    if should_write_db {
                        let _ = mgr_cb.db.update_queue_item_progress(&item_id_cb, clean_pct);
                        if let Ok(mut g) = last_db_pct_cb.lock() {
                            *g = clean_pct;
                        }
                        if let Ok(mut g) = last_db_write_cb.lock() {
                            *g = Instant::now();
                        }
                    }

                    mgr_cb.apply_taskbar_update(bar_update);
                    mgr_cb.emit(QueueEvent::ItemProgress {
                        item_id: item_id_cb.clone(),
                        percent: clean_pct,
                        overall_progress_pct: overall,
                        downloaded_bytes,
                        total_bytes,
                        speed_bytes_per_sec,
                        speed_text,
                        eta_seconds,
                        eta_text,
                        fragment_index,
                        fragment_count,
                        filename,
                    });
                }
                DownloadProgressEvent::PostProcess {
                    stage,
                    postprocessor,
                    message,
                    ..
                } => {
                    if mgr_cb
                        .runtime
                        .lock()
                        .is_ok_and(|s| s.removed_ids.contains(&item_id_cb))
                    {
                        return;
                    }
                    mgr_cb.emit(QueueEvent::ItemPostProcess {
                        item_id: item_id_cb.clone(),
                        stage,
                        postprocessor,
                        message,
                    });
                }
                DownloadProgressEvent::Log { stream, line, .. } => {
                    if mgr_cb
                        .runtime
                        .lock()
                        .is_ok_and(|s| s.removed_ids.contains(&item_id_cb))
                    {
                        return;
                    }
                    mgr_cb.emit(QueueEvent::ItemLog {
                        item_id: item_id_cb.clone(),
                        stream,
                        line,
                    });
                }
                DownloadProgressEvent::Started { .. }
                | DownloadProgressEvent::Completed { .. }
                | DownloadProgressEvent::Cancelled { .. }
                | DownloadProgressEvent::Error { .. } => {}
            },
        )
        .await;

        let final_pct = last_pct.lock().map(|g| *g).unwrap_or(0.0);

        // Clean up item token and check if item was deleted mid-flight.
        let (was_removed, was_explicitly_cancelled) = {
            let mut state = self.runtime.lock().expect("queue runtime mutex poisoned");
            state.item_tokens.remove(&item_id);
            let removed = state.removed_ids.remove(&item_id);
            let explicit = state.explicitly_cancelled.remove(&item_id);
            (removed, explicit)
        };

        if was_removed {
            let bar_update = if let Ok(mut state) = self.runtime.lock() {
                state.run_progress.remove(&item_id);
                let overall = state.overall_run_progress();
                let bar = compute_taskbar_progress(
                    state.running,
                    overall,
                    state.run_progress.len(),
                    false,
                );
                state.take_taskbar_update(bar)
            } else {
                None
            };
            self.apply_taskbar_update(bar_update);
            return;
        }

        match dl_result {
            Ok(result) => {
                let resolved_title = result
                    .items
                    .first()
                    .map(|f| f.title.trim())
                    .filter(|t| !t.is_empty() && record.title == record.url)
                    .map(ToString::to_string);
                if let Some(new_title) = &resolved_title {
                    let _ = self.db.update_queue_item_title(&item_id, new_title);
                }

                let _ = self.db.update_queue_item_status(
                    &item_id,
                    QueueItemStatus::Done.as_str(),
                    100.0,
                    None,
                );

                let (overall, bar_update) = {
                    let mut state = self.runtime.lock().expect("queue runtime mutex poisoned");
                    state.run_progress.insert(item_id.clone(), 100.0);
                    state.completed_in_run += 1;
                    let overall = state.overall_run_progress();
                    let bar = compute_taskbar_progress(
                        state.running,
                        overall,
                        state.run_progress.len(),
                        false,
                    );
                    (overall, state.take_taskbar_update(bar))
                };

                self.apply_taskbar_update(bar_update);
                self.emit(QueueEvent::ItemStatusChanged {
                    item_id,
                    status: QueueItemStatus::Done,
                    progress_pct: 100.0,
                    title: resolved_title.or(Some(record.title)),
                    error_code: None,
                    error_msg: None,
                    overall_progress_pct: overall,
                });
            }
            Err(AppError::Cancelled) => {
                if was_explicitly_cancelled || !run_cancel.is_cancelled() {
                    let _ = self.db.update_queue_item_status(
                        &item_id,
                        QueueItemStatus::Cancelled.as_str(),
                        final_pct,
                        None,
                    );
                    let (overall, bar_update) = {
                        let mut state = self.runtime.lock().expect("queue runtime mutex poisoned");
                        state.run_progress.remove(&item_id);
                        state.cancelled_in_run += 1;
                        let overall = state.overall_run_progress();
                        let bar = compute_taskbar_progress(
                            state.running,
                            overall,
                            state.run_progress.len(),
                            false,
                        );
                        (overall, state.take_taskbar_update(bar))
                    };

                    self.apply_taskbar_update(bar_update);
                    self.emit(QueueEvent::ItemStatusChanged {
                        item_id,
                        status: QueueItemStatus::Cancelled,
                        progress_pct: final_pct,
                        title: None,
                        error_code: None,
                        error_msg: None,
                        overall_progress_pct: overall,
                    });
                } else {
                    // Pool-wide stop: return active item to `queued` so pressing Start resumes cleanly.
                    let _ = self.db.update_queue_item_status(
                        &item_id,
                        QueueItemStatus::Queued.as_str(),
                        0.0,
                        None,
                    );
                    let overall = {
                        let mut state = self.runtime.lock().expect("queue runtime mutex poisoned");
                        state.requeued_on_stop += 1;
                        state.run_progress.insert(item_id.clone(), 0.0);
                        state.overall_run_progress()
                    };

                    self.emit(QueueEvent::ItemStatusChanged {
                        item_id,
                        status: QueueItemStatus::Queued,
                        progress_pct: 0.0,
                        title: None,
                        error_code: None,
                        error_msg: None,
                        overall_progress_pct: overall,
                    });
                }
            }
            Err(err) => {
                self.finalize_worker_error(&item_id, final_pct, err);
            }
        }
    }

    fn finalize_worker_error(&self, item_id: &str, final_pct: f64, err: AppError) {
        let err_code = err.code().to_string();
        let err_msg = err.to_string();
        let _ = self.db.update_queue_item_status(
            item_id,
            QueueItemStatus::Error.as_str(),
            final_pct,
            Some(&err_msg),
        );

        let (overall, bar_update) = {
            let mut state = self.runtime.lock().expect("queue runtime mutex poisoned");
            state.item_tokens.remove(item_id);
            state.run_progress.insert(item_id.to_string(), 100.0);
            state.failed_in_run += 1;
            let overall = state.overall_run_progress();
            let bar =
                compute_taskbar_progress(state.running, overall, state.run_progress.len(), false);
            (overall, state.take_taskbar_update(bar))
        };

        self.apply_taskbar_update(bar_update);
        self.emit(QueueEvent::ItemStatusChanged {
            item_id: item_id.to_string(),
            status: QueueItemStatus::Error,
            progress_pct: final_pct,
            title: None,
            error_code: Some(err_code),
            error_msg: Some(err_msg),
            overall_progress_pct: overall,
        });
    }

    fn read_settings(&self) -> AppResult<AppSettings> {
        self.settings
            .read()
            .map(|guard| guard.clone())
            .map_err(|_| AppError::Internal("Settings lock poisoned".to_string()))
    }

    fn resolve_ytdlp_runtime(&self) -> AppResult<ResolvedYtDlpRuntime> {
        let custom_paths = self.read_settings()?.custom_tool_path_map();
        let config = ToolSearchConfig::from_runtime(self.managed_bin_dir.clone(), custom_paths);
        ResolvedYtDlpRuntime::discover(&config)
    }

    fn sink(&self) -> Arc<dyn OsIntegrationSink> {
        self.os_sink
            .read()
            .map(|guard| Arc::clone(&guard))
            .unwrap_or_else(|_| Arc::new(crate::tray::NoopOsSink))
    }

    fn apply_taskbar_update(&self, update: Option<TaskbarProgressUpdate>) {
        if let Some(bar) = update {
            self.sink().set_taskbar_progress(bar);
        }
    }

    fn refresh_idle_taskbar(&self) {
        let has_queued = self.db.has_queued_items().unwrap_or(false);
        let idle_overall = self.compute_idle_overall_progress();
        let bar_update = if let Ok(mut state) = self.runtime.lock() {
            if state.running {
                None
            } else {
                let was_paused = state
                    .last_taskbar
                    .is_some_and(|bar| bar.mode == crate::tray::TaskbarProgressMode::Paused);
                let desired =
                    compute_taskbar_progress(false, idle_overall, 0, was_paused && has_queued);
                state.take_taskbar_update(desired)
            }
        } else {
            None
        };
        self.apply_taskbar_update(bar_update);
    }

    fn emit(&self, event: QueueEvent) {
        let _ = self.events_tx.send(event);
    }

    fn compute_idle_overall_progress(&self) -> f64 {
        let Ok(records) = self.db.list_queue_items() else {
            return 0.0;
        };
        let items: Vec<QueueItem> = records.into_iter().map(hydrate_queue_item).collect();
        compute_idle_progress_from_items(&items)
    }

    fn compute_summary_from_items(&self, items: &[QueueItem]) -> QueueSummary {
        let (running, max_concurrent, run_overall) = self
            .runtime
            .lock()
            .map(|s| {
                let conc = if s.running {
                    s.max_concurrent
                } else {
                    self.settings
                        .read()
                        .map(|cfg| cfg.max_concurrent_downloads.clamp(1, 4))
                        .unwrap_or(s.max_concurrent)
                };
                (s.running, conc, s.overall_run_progress())
            })
            .unwrap_or((false, 2, 0.0));

        let mut queued = 0usize;
        let mut downloading = 0usize;
        let mut done = 0usize;
        let mut error = 0usize;
        let mut cancelled = 0usize;

        for item in items {
            match item.status {
                QueueItemStatus::Queued => queued += 1,
                QueueItemStatus::Downloading => downloading += 1,
                QueueItemStatus::Done => done += 1,
                QueueItemStatus::Error => error += 1,
                QueueItemStatus::Cancelled => cancelled += 1,
            }
        }

        let overall_progress_pct = if running {
            run_overall
        } else {
            compute_idle_progress_from_items(items)
        };

        QueueSummary {
            running,
            max_concurrent,
            total: items.len(),
            queued,
            downloading,
            done,
            error,
            cancelled,
            overall_progress_pct,
        }
    }
}

fn compute_idle_progress_from_items(items: &[QueueItem]) -> f64 {
    let active_items: Vec<&QueueItem> = items
        .iter()
        .filter(|i| i.status != QueueItemStatus::Cancelled)
        .collect();
    if active_items.is_empty() {
        return 0.0;
    }
    let sum: f64 = active_items
        .iter()
        .map(|i| match i.status {
            QueueItemStatus::Done => 100.0,
            _ => {
                if i.progress_pct.is_finite() {
                    i.progress_pct.clamp(0.0, 100.0)
                } else {
                    0.0
                }
            }
        })
        .sum();
    ((sum / (active_items.len() as f64)) * 100.0).round() / 100.0
}

fn default_options_from_settings(settings: &AppSettings, url: &str) -> DownloadOptions {
    DownloadOptions {
        url: url.to_string(),
        quality: settings.default_quality.clone(),
        format: settings.default_format.clone(),
        output_dir: settings.download_path.clone(),
        subtitles: settings.embed_subtitles,
        subtitle_langs: vec!["en".to_string(), "tr".to_string()],
        audio_quality: settings.default_audio_quality.clone(),
        playlist_items: None,
        embed_thumbnail: settings.embed_thumbnail,
        write_description: settings.write_description,
        concurrent_fragments: settings.concurrent_fragments,
        start_time: None,
        end_time: None,
        embed_metadata: settings.embed_metadata,
        output_template: settings.output_template.clone(),
        rate_limit: settings.rate_limit.clone(),
        proxy_url: settings.proxy_url.clone(),
        embed_chapters: settings.embed_chapters,
        sponsorblock_mode: settings.sponsorblock_mode,
        sponsorblock_categories: settings.sponsorblock_categories.clone(),
        cookie_source: Default::default(),
        download_id: None,
    }
}

fn prepare_queue_item_input(
    request: &QueueAddRequest,
    settings: &AppSettings,
) -> AppResult<(String, String, DownloadOptions)> {
    let validated_url = validate_media_url(&request.url)?;
    let mut options = match &request.options {
        Some(custom) => custom.clone(),
        None => default_options_from_settings(settings, &validated_url),
    };
    options.url = validated_url.clone();
    options.download_id = None;
    if options.output_dir.trim().is_empty() {
        options.output_dir = settings.download_path.clone();
    }

    // Validate option invariants upfront (quality/format/timestamps/cookies/etc.).
    let _ = build_download_args(&options, &YtDlpRuntimePaths::default())?;

    let title = request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| validated_url.clone());

    Ok((validated_url, title, options))
}

fn parse_options_with_fallback(
    record: &QueueItemRecord,
    settings: &AppSettings,
) -> DownloadOptions {
    let mut options = serde_json::from_str::<DownloadOptions>(&record.options_json)
        .unwrap_or_else(|_| default_options_from_settings(settings, &record.url));
    if options.url.trim().is_empty() {
        options.url = record.url.clone();
    }
    if options.output_dir.trim().is_empty() {
        options.output_dir = settings.download_path.clone();
    }
    options
}

fn hydrate_queue_item(record: QueueItemRecord) -> QueueItem {
    let mut options =
        serde_json::from_str::<DownloadOptions>(&record.options_json).unwrap_or_default();
    if options.url.trim().is_empty() {
        options.url = record.url.clone();
    }
    QueueItem {
        id: record.id,
        url: record.url,
        title: record.title,
        options,
        status: QueueItemStatus::from_db_str(&record.status),
        progress_pct: record.progress_pct,
        error_msg: record.error_msg,
        sort_order: record.sort_order,
        created_at: record.created_at,
        updated_at: record.updated_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::job_object::is_process_alive;
    use crate::storage::AppLanguage;
    use crate::tools::ToolKind;
    use crate::tray::TaskbarProgressMode;
    use std::fs;
    use tauri::ipc::InvokeResponseBody;
    use tempfile::tempdir;

    #[derive(Default)]
    struct RecordingOsSink {
        taskbar_updates: Mutex<Vec<TaskbarProgressUpdate>>,
        notifications: Mutex<Vec<(String, String)>>,
        tray_states: Mutex<Vec<(bool, AppLanguage)>>,
    }

    impl OsIntegrationSink for RecordingOsSink {
        fn set_taskbar_progress(&self, update: TaskbarProgressUpdate) {
            self.taskbar_updates.lock().expect("lock").push(update);
        }
        fn notify(&self, title: &str, body: &str) {
            self.notifications
                .lock()
                .expect("lock")
                .push((title.to_string(), body.to_string()));
        }
        fn sync_tray_state(&self, queue_running: bool, language: AppLanguage) {
            self.tray_states
                .lock()
                .expect("lock")
                .push((queue_running, language));
        }
        fn sync_window_visibility(
            &self,
            _visible: bool,
            _queue_running: bool,
            _language: AppLanguage,
        ) {
        }
    }

    fn create_test_queue(
        db: Database,
        work_dir: &Path,
        stub_ytdlp: &Path,
        max_concurrent: u32,
        notify_on_complete: bool,
        language: AppLanguage,
    ) -> (Arc<QueueManager>, Arc<RecordingOsSink>, PathBuf) {
        let out_dir = work_dir.join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir downloads");

        let mut settings = AppSettings {
            download_path: out_dir.to_string_lossy().into_owned(),
            max_concurrent_downloads: max_concurrent,
            notify_on_complete,
            language,
            ..Default::default()
        };
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, stub_ytdlp.to_string_lossy().into_owned());
        settings.sanitize();

        let sink = Arc::new(RecordingOsSink::default());
        let os_sink_dyn: Arc<dyn OsIntegrationSink> = sink.clone();

        let queue = QueueManager::new(
            db,
            Arc::new(RwLock::new(settings)),
            work_dir.join("bin"),
            ActiveDownloads::default(),
            Arc::new(RwLock::new(os_sink_dyn)),
        );
        (queue, sink, out_dir)
    }

    /// Creates a cross-platform stub `yt-dlp` script that tracks real OS-level concurrent
    /// overlap by writing start/end timestamps and active slot files, emitting progress,
    /// and emitting `RPM_DONE:` with an actual file on disk.
    fn write_concurrency_tracking_stub(
        work_dir: &Path,
        out_dir: &Path,
        stats_dir: &Path,
    ) -> PathBuf {
        fs::create_dir_all(stats_dir).expect("mkdir stats");
        let media = out_dir.join("queued_sample.mp4");
        fs::write(&media, vec![0u8; 512 * 1024]).expect("write media");

        #[cfg(windows)]
        {
            let ps_script = work_dir.join("parallel_stub.ps1");
            let code = format!(
                r#"
$url = $args[-1]
$statsDir = '{stats}'
$mediaPath = '{media}'
$slotId = [Guid]::NewGuid().ToString("N")
$slotFile = Join-Path $statsDir ("active_" + $slotId + ".tmp")
$sampleFile = Join-Path $statsDir ("sample_" + $slotId + ".txt")
Set-Content -Path $slotFile -Value $PID
try {{
    Start-Sleep -Milliseconds 120
    $activeCount = (Get-ChildItem -Path $statsDir -Filter "active_*.tmp" | Measure-Object).Count
    Set-Content -Path $sampleFile -Value $activeCount
    [Console]::Error.WriteLine("RPM_DL|downloading|262144|524288|NA|50.0%|262144.0|256.00KiB/s|1|00:01|1|2|queued_sample.mp4")
    Start-Sleep -Milliseconds 220
    [Console]::Error.WriteLine("RPM_DL|downloading|524288|524288|NA|100.0%|262144.0|256.00KiB/s|0|00:00|2|2|queued_sample.mp4")
    [Console]::Error.WriteLine("RPM_PP|started|Merger|queued_sample.mp4")
    $json = @{{
        title = "Title " + ($url -replace '^.*/', '')
        ext = "mp4"
        webpage_url = $url
        filepath = $mediaPath
    }} | ConvertTo-Json -Compress
    [Console]::Out.WriteLine("RPM_DONE:" + $json)
}} finally {{
    Remove-Item -Path $slotFile -Force -ErrorAction SilentlyContinue
}}
"#,
                stats = stats_dir.display().to_string().replace('\'', "''"),
                media = media.display().to_string().replace('\'', "''"),
            );
            fs::write(&ps_script, code).expect("write ps1");

            let cmd_path = work_dir.join("parallel_stub.cmd");
            fs::write(
                &cmd_path,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_script.display()
                ),
            )
            .expect("write cmd");
            cmd_path
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let sh_path = work_dir.join("parallel_stub.sh");
            let code = format!(
                r#"#!/bin/sh
URL=""
for arg in "$@"; do URL="$arg"; done
STATS="{stats}"
MEDIA="{media}"
SLOT_ID="$$_$(date +%s%N)"
SLOT="$STATS/active_${SLOT_ID}.tmp"
SAMPLE="$STATS/sample_${SLOT_ID}.txt"
touch "$SLOT"
trap 'rm -f "$SLOT"' EXIT
sleep 0.12
COUNT=$(ls "$STATS"/active_*.tmp 2>/dev/null | wc -l | tr -d ' ')
echo "$COUNT" > "$SAMPLE"
echo "RPM_DL|downloading|262144|524288|NA|50.0%|262144.0|256.00KiB/s|1|00:01|1|2|queued_sample.mp4" >&2
sleep 0.22
echo "RPM_DL|downloading|524288|524288|NA|100.0%|262144.0|256.00KiB/s|0|00:00|2|2|queued_sample.mp4" >&2
echo "RPM_PP|started|Merger|queued_sample.mp4" >&2
printf 'RPM_DONE:{{"title":"Title %s","ext":"mp4","webpage_url":"%s","filepath":"%s"}}\n' "$(basename "$URL")" "$URL" "$MEDIA"
"#,
                stats = stats_dir.display(),
                media = media.display(),
            );
            fs::write(&sh_path, code).expect("write sh");
            let mut perms = fs::metadata(&sh_path).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&sh_path, perms).expect("chmod");
            sh_path
        }
    }

    #[test]
    fn default_queue_options_inherit_advanced_settings() {
        let settings = AppSettings {
            output_template: "%(id)s.%(ext)s".into(),
            rate_limit: Some("2M".into()),
            proxy_url: Some("http://localhost:80".into()),
            embed_chapters: true,
            sponsorblock_mode: crate::ytdlp::models::SponsorBlockMode::Mark,
            sponsorblock_categories: vec!["intro".into()],
            ..Default::default()
        };
        let request = QueueAddRequest {
            url: "https://example.org".into(),
            title: None,
            options: None,
        };
        let (_, _, options) = prepare_queue_item_input(&request, &settings).unwrap();
        assert_eq!(options.output_template, settings.output_template);
        assert_eq!(options.rate_limit, settings.rate_limit);
        assert_eq!(options.proxy_url, settings.proxy_url);
        assert!(options.embed_chapters);
        assert_eq!(options.sponsorblock_mode, settings.sponsorblock_mode);
        assert_eq!(
            options.sponsorblock_categories,
            settings.sponsorblock_categories
        );
    }

    #[test]
    fn export_validates_path_and_round_trips_ordered_unique_urls() {
        let work = tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let (queue, _, _) = create_test_queue(
            db.clone(),
            work.path(),
            Path::new("stub"),
            2,
            false,
            AppLanguage::En,
        );
        let path = work.path().join("queue.TXT");
        assert!(matches!(
            queue.export_batch_file(&path, false),
            Err(AppError::Validation(_))
        ));
        assert!(!path.exists());
        for (id, status) in [
            ("a", "done"),
            ("b", "cancelled"),
            ("c", "queued"),
            ("b", "error"),
            ("d", "downloading"),
            ("e?token=end!", "error"),
        ] {
            db.append_queue_item(&format!("https://example.org/{id}"), id, "{}", status)
                .unwrap();
        }
        for bad in ["", "list.exe", "bad\nname.txt", "list.txt.bat"] {
            assert!(matches!(
                queue.export_batch_file(&work.path().join(bad), false),
                Err(AppError::Validation(_))
            ));
        }
        let result = queue.export_batch_file(&path, false).unwrap();
        assert_eq!(result.exported_count, 4);
        assert_eq!(result.path, path.to_string_lossy());
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "# RPM's Media Tool queue export\nhttps://example.org/b\nhttps://example.org/c\nhttps://example.org/d\nhttps://example.org/e?token=end!\n"
        );
        assert_eq!(
            queue.export_batch_file(&path, true).unwrap().exported_count,
            5
        );
        let imported = queue.import_batch_file(&path, None).unwrap();
        assert_eq!(
            imported
                .added_items
                .iter()
                .map(|i| i.url.clone())
                .collect::<Vec<_>>(),
            ["a", "b", "c", "d", "e?token=end!"].map(|id| format!("https://example.org/{id}"))
        );
    }

    #[tokio::test]
    async fn parallel_queue_enforces_semaphore_limit_streams_channel_and_updates_os_hooks() {
        let work = tempdir().expect("work dir");
        let db = Database::open_in_memory().expect("db");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir");
        let stats_dir = work.path().join("stats");
        let stub = write_concurrency_tracking_stub(work.path(), &out_dir, &stats_dir);

        let (queue, sink, _) =
            create_test_queue(db.clone(), work.path(), &stub, 2, true, AppLanguage::En);

        // Attach a real Tauri Channel<QueueEvent> to capture serialized JSON events.
        let channel_events = Arc::new(Mutex::new(Vec::<QueueEvent>::new()));
        let channel_events_cb = Arc::clone(&channel_events);
        let channel: Channel<QueueEvent> = Channel::new(move |body| {
            let InvokeResponseBody::Json(raw) = body else {
                panic!("expected JSON channel payload");
            };
            let evt: QueueEvent = serde_json::from_str(&raw).expect("deserialize QueueEvent");
            channel_events_cb.lock().expect("lock").push(evt);
            Ok(())
        });
        let initial_snap = queue.attach_channel(channel).expect("attach channel");
        assert!(initial_snap.items.is_empty());

        for idx in 1..=4 {
            queue
                .add_item(QueueAddRequest {
                    url: format!("https://example.com/watch?v=v{idx}"),
                    title: None,
                    options: None,
                })
                .expect("enqueue");
        }

        let summary = queue.start().await.expect("start queue");
        assert!(summary.running);
        assert_eq!(summary.max_concurrent, 2);

        tokio::time::timeout(Duration::from_secs(20), queue.wait_until_idle())
            .await
            .expect("queue should finish within 20s");

        // Verify all 4 items finished as Done in SQLite and recorded in download_history.
        let items = queue.list_items().expect("list items");
        assert_eq!(items.len(), 4);
        assert!(items.iter().all(|i| i.status == QueueItemStatus::Done));
        assert!(items.iter().all(|i| (i.progress_pct - 100.0).abs() < 0.01));

        let history = db.list_history(None, None).expect("list history");
        assert_eq!(history.len(), 4);

        // Verify true parallelism occurred (> 1) AND never exceeded semaphore limit (<= 2).
        let mut observed: Vec<usize> = Vec::new();
        for entry in fs::read_dir(&stats_dir).expect("read stats dir") {
            let path = entry.expect("dir entry").path();
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("sample_") && n.ends_with(".txt"))
            {
                let content = fs::read_to_string(&path).expect("read sample");
                if let Ok(val) = content.trim().parse::<usize>() {
                    observed.push(val);
                }
            }
        }
        assert_eq!(observed.len(), 4, "expected 4 concurrency samples");
        let peak = observed.iter().copied().max().unwrap_or(0);
        assert_eq!(
            peak, 2,
            "expected peak concurrency == 2 under Semaphore(2), got {observed:?}"
        );

        // Verify OS integration hooks: taskbar Normal -> None, tray started -> stopped, notification fired.
        {
            let bars = sink.taskbar_updates.lock().expect("bars");
            assert!(
                bars.iter()
                    .any(|u| u.mode == TaskbarProgressMode::Normal && u.progress.is_some()),
                "expected Normal taskbar progress updates, got {bars:?}"
            );
            assert_eq!(
                bars.last().copied(),
                Some(TaskbarProgressUpdate::none()),
                "taskbar must reset to None after queue completion"
            );

            let trays = sink.tray_states.lock().expect("trays");
            assert_eq!(
                trays.as_slice(),
                &[(true, AppLanguage::En), (false, AppLanguage::En)]
            );

            let notifications = sink.notifications.lock().expect("notifications");
            assert_eq!(notifications.len(), 1);
            assert!(notifications[0].1.contains("4 downloads finished"));
        }

        // Allow channel forwarder task a moment to drain the final QueueCompleted event.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let events = channel_events.lock().expect("events");
        assert!(matches!(events.first(), Some(QueueEvent::Snapshot { .. })));
        assert!(events.iter().any(|e| matches!(
            e,
            QueueEvent::QueueStarted {
                max_concurrent: 2,
                queued_count: 4
            }
        )));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, QueueEvent::ItemProgress { .. }))
        );
        assert!(events.iter().any(|e| matches!(
            e,
            QueueEvent::ItemPostProcess {
                stage: PostProcessStage::Merging,
                ..
            }
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            QueueEvent::QueueCompleted {
                completed_count: 4,
                failed_count: 0,
                cancelled_count: 0
            }
        )));
    }

    #[tokio::test]
    async fn cancelling_single_item_kills_only_its_process_tree_while_siblings_complete() {
        let work = tempdir().expect("work dir");
        let db = Database::open_in_memory().expect("db");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir");
        let media = out_dir.join("fast.mp4");
        fs::write(&media, vec![0u8; 64 * 1024]).expect("write media");
        let pid_file = work.path().join("slow_pids.txt");

        // Stub that hangs & spawns a grandchild when URL contains `slow`, and completes fast otherwise.
        #[cfg(windows)]
        let stub = {
            let ps_script = work.path().join("cancel_stub.ps1");
            let code = format!(
                r#"
$url = $args[-1]
$pidFile = '{pid_file}'
$mediaPath = '{media}'
if ($url -like '*slow*') {{
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.Arguments = '-NoProfile -NonInteractive -Command "Start-Sleep -Seconds 60"'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $child = [System.Diagnostics.Process]::Start($psi)
    Set-Content -Path $pidFile -Value "$PID,$($child.Id)"
    [Console]::Error.WriteLine("RPM_DL|downloading|1000|10000|NA|10.0%|1000.0|1KiB/s|9|00:09|NA|NA|slow.mp4")
    Start-Sleep -Seconds 60
}} else {{
    Start-Sleep -Milliseconds 250
    [Console]::Error.WriteLine("RPM_DL|downloading|65536|65536|NA|100.0%|65536.0|64KiB/s|0|00:00|NA|NA|fast.mp4")
    $json = @{{ title = "Fast Video"; ext = "mp4"; webpage_url = $url; filepath = $mediaPath }} | ConvertTo-Json -Compress
    [Console]::Out.WriteLine("RPM_DONE:" + $json)
}}
"#,
                pid_file = pid_file.display().to_string().replace('\'', "''"),
                media = media.display().to_string().replace('\'', "''"),
            );
            fs::write(&ps_script, code).expect("write ps1");
            let cmd = work.path().join("cancel_stub.cmd");
            fs::write(
                &cmd,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_script.display()
                ),
            )
            .expect("write cmd");
            cmd
        };

        #[cfg(unix)]
        let stub = {
            use std::os::unix::fs::PermissionsExt;
            let sh = work.path().join("cancel_stub.sh");
            let code = format!(
                r#"#!/bin/sh
URL=""
for arg in "$@"; do URL="$arg"; done
case "$URL" in
  *slow*)
    sleep 60 &
    GC=$!
    echo "$$,$GC" > "{pid_file}"
    echo "RPM_DL|downloading|1000|10000|NA|10.0%|1000.0|1KiB/s|9|00:09|NA|NA|slow.mp4" >&2
    wait
    ;;
  *)
    sleep 0.25
    echo "RPM_DL|downloading|65536|65536|NA|100.0%|65536.0|64KiB/s|0|00:00|NA|NA|fast.mp4" >&2
    printf 'RPM_DONE:{{"title":"Fast Video","ext":"mp4","webpage_url":"%s","filepath":"%s"}}\n' "$URL" "{media}"
    ;;
esac
"#,
                pid_file = pid_file.display(),
                media = media.display(),
            );
            fs::write(&sh, code).expect("write sh");
            let mut perms = fs::metadata(&sh).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&sh, perms).expect("chmod");
            sh
        };

        let (queue, _sink, _) =
            create_test_queue(db.clone(), work.path(), &stub, 3, false, AppLanguage::En);

        let slow = queue
            .add_item(QueueAddRequest {
                url: "https://example.com/slow-video".into(),
                title: Some("Slow Video".into()),
                options: None,
            })
            .expect("add slow");
        let fast1 = queue
            .add_item(QueueAddRequest {
                url: "https://example.com/fast-1".into(),
                title: Some("Fast 1".into()),
                options: None,
            })
            .expect("add fast1");
        let fast2 = queue
            .add_item(QueueAddRequest {
                url: "https://example.com/fast-2".into(),
                title: Some("Fast 2".into()),
                options: None,
            })
            .expect("add fast2");

        queue.start().await.expect("start");

        // Wait until the slow item has actually spawned its child + grandchild.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut slow_pids: Option<(u32, u32)> = None;
        while tokio::time::Instant::now() < deadline {
            if let Ok(raw) = fs::read_to_string(&pid_file) {
                let parts: Vec<u32> = raw
                    .trim()
                    .split(',')
                    .filter_map(|p| p.trim().parse::<u32>().ok())
                    .collect();
                if parts.len() == 2 {
                    slow_pids = Some((parts[0], parts[1]));
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        let (parent_pid, grandchild_pid) = slow_pids.expect("slow stub must record PIDs");
        assert!(is_process_alive(parent_pid));
        assert!(is_process_alive(grandchild_pid));

        // Cancel ONLY the slow item.
        assert!(queue.cancel_item(&slow.id).expect("cancel slow"));

        tokio::time::timeout(Duration::from_secs(10), queue.wait_until_idle())
            .await
            .expect("queue should finish rapidly after slow item cancelled");

        // Verify both slow parent & grandchild processes were terminated.
        let kill_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < kill_deadline
            && (is_process_alive(parent_pid) || is_process_alive(grandchild_pid))
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            !is_process_alive(parent_pid),
            "cancelled item parent PID {parent_pid} survived"
        );
        assert!(
            !is_process_alive(grandchild_pid),
            "cancelled item grandchild PID {grandchild_pid} survived"
        );

        let final_items = queue.list_items().expect("list items");
        let status_of = |id: &str| {
            final_items
                .iter()
                .find(|i| i.id == id)
                .expect("item exists")
                .status
        };
        assert_eq!(status_of(&slow.id), QueueItemStatus::Cancelled);
        assert_eq!(status_of(&fast1.id), QueueItemStatus::Done);
        assert_eq!(status_of(&fast2.id), QueueItemStatus::Done);
    }

    #[tokio::test]
    async fn sqlite_reopen_recovers_interrupted_downloading_items_and_completes_on_restart() {
        let work = tempdir().expect("work dir");
        let db_path = work.path().join("queue_recovery.db");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir");
        let stats_dir = work.path().join("stats");
        let stub = write_concurrency_tracking_stub(work.path(), &out_dir, &stats_dir);

        // Session 1: simulate an unexpected app termination while item 1 was actively downloading.
        let interrupted_id = {
            let db1 = Database::open(&db_path).expect("open db1");
            let opts = serde_json::to_string(&DownloadOptions {
                url: "https://example.com/recovered-1".into(),
                output_dir: out_dir.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .expect("serialize opts");
            let rec = db1
                .append_queue_item(
                    "https://example.com/recovered-1",
                    "Interrupted Video",
                    &opts,
                    "downloading",
                )
                .expect("insert downloading");
            db1.update_queue_item_progress(&rec.id, 63.0)
                .expect("set partial progress");
            rec.id
        };

        // Session 2: reopen Database + QueueManager -> interrupted row must recover to `queued`.
        let db2 = Database::open(&db_path).expect("reopen db2");
        let (queue, sink, _) =
            create_test_queue(db2, work.path(), &stub, 2, false, AppLanguage::Tr);

        let recovered = queue.list_items().expect("list recovered");
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].id, interrupted_id);
        assert_eq!(recovered[0].status, QueueItemStatus::Queued);
        assert_eq!(recovered[0].progress_pct, 0.0);

        // Starting the queue completes the recovered item, and notify_on_complete=false suppresses notifications.
        queue.start().await.expect("start recovered queue");
        tokio::time::timeout(Duration::from_secs(10), queue.wait_until_idle())
            .await
            .expect("recovered queue finishes");

        let done = queue.list_items().expect("list done");
        assert_eq!(done[0].status, QueueItemStatus::Done);
        assert!(sink.notifications.lock().expect("notifs").is_empty());
    }

    #[tokio::test]
    async fn stop_queue_requeues_active_items_and_scheduler_triggers_start() {
        let work = tempdir().expect("work dir");
        let db = Database::open_in_memory().expect("db");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir");
        let stats_dir = work.path().join("stats");
        let stub = write_concurrency_tracking_stub(work.path(), &out_dir, &stats_dir);

        let (queue, _sink, _) =
            create_test_queue(db.clone(), work.path(), &stub, 2, true, AppLanguage::Tr);

        // Enqueue via batch text and schedule execution 80ms from now.
        let batch = queue
            .import_batch_text(
                "https://example.com/sched1\nhttps://example.com/sched2\nhttps://example.com/sched1",
                None,
            )
            .expect("import batch");
        assert_eq!(batch.added_items.len(), 2);
        assert_eq!(batch.duplicate_count, 1);

        let sched = queue
            .schedule_at_utc(
                chrono::Utc::now() + chrono::Duration::milliseconds(80),
                "soon".into(),
                "soon".into(),
            )
            .expect("schedule");
        assert!(sched.active);

        // Wait until scheduled run starts and completes both items.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let items = queue.list_items().expect("list");
            if items.iter().all(|i| i.status == QueueItemStatus::Done) && !queue.is_running() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "scheduled queue did not complete in time: {items:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn stop_queue_requeues_in_flight_download_and_retry_recovers_error_items() {
        let work = tempdir().expect("work dir");
        let db = Database::open_in_memory().expect("db");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir");
        let media = out_dir.join("ok.mp4");
        fs::write(&media, vec![0u8; 32 * 1024]).expect("write media");
        let started_marker = work.path().join("started.flag");
        let fail_flag = work.path().join("should_fail.flag");
        fs::write(&fail_flag, b"1").expect("write fail flag");

        #[cfg(windows)]
        let stub = {
            let ps_script = work.path().join("stop_retry_stub.ps1");
            let code = format!(
                r#"
$url = $args[-1]
$started = '{started}'
$failFlag = '{fail_flag}'
$mediaPath = '{media}'
if ($url -like '*sleepy*') {{
    Set-Content -Path $started -Value '1'
    Start-Sleep -Seconds 60
}}
if (Test-Path $failFlag) {{
    [Console]::Error.WriteLine("ERROR: simulated transient failure")
    exit 1
}}
$json = @{{ title = "Recovered Video"; ext = "mp4"; webpage_url = $url; filepath = $mediaPath }} | ConvertTo-Json -Compress
[Console]::Out.WriteLine("RPM_DONE:" + $json)
"#,
                started = started_marker.display().to_string().replace('\'', "''"),
                fail_flag = fail_flag.display().to_string().replace('\'', "''"),
                media = media.display().to_string().replace('\'', "''"),
            );
            fs::write(&ps_script, code).expect("write ps1");
            let cmd = work.path().join("stop_retry_stub.cmd");
            fs::write(
                &cmd,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_script.display()
                ),
            )
            .expect("write cmd");
            cmd
        };

        #[cfg(unix)]
        let stub = {
            use std::os::unix::fs::PermissionsExt;
            let sh = work.path().join("stop_retry_stub.sh");
            let code = format!(
                r#"#!/bin/sh
URL=""
for arg in "$@"; do URL="$arg"; done
case "$URL" in
  *sleepy*)
    touch "{started}"
    sleep 60
    ;;
esac
if [ -f "{fail_flag}" ]; then
  echo "ERROR: simulated transient failure" >&2
  exit 1
fi
printf 'RPM_DONE:{{"title":"Recovered Video","ext":"mp4","webpage_url":"%s","filepath":"%s"}}\n' "$URL" "{media}"
"#,
                started = started_marker.display(),
                fail_flag = fail_flag.display(),
                media = media.display(),
            );
            fs::write(&sh, code).expect("write sh");
            let mut perms = fs::metadata(&sh).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&sh, perms).expect("chmod");
            sh
        };

        let (queue, _sink, _) =
            create_test_queue(db.clone(), work.path(), &stub, 1, false, AppLanguage::En);

        // 1. Test stop() requeues active item cleanly
        let sleepy = queue
            .add_item(QueueAddRequest {
                url: "https://example.com/sleepy".into(),
                title: Some("Sleepy".into()),
                options: None,
            })
            .expect("add sleepy");

        queue.start().await.expect("start sleepy");
        let wait_started = tokio::time::Instant::now() + Duration::from_secs(10);
        while !started_marker.is_file() && tokio::time::Instant::now() < wait_started {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(
            started_marker.is_file(),
            "sleepy download must have started"
        );

        let requeued = tokio::time::timeout(Duration::from_secs(10), queue.stop())
            .await
            .expect("stop() timed out")
            .expect("stop queue");
        assert_eq!(requeued, 1);
        assert!(!queue.is_running());
        assert_eq!(
            queue.list_items().expect("list")[0].status,
            QueueItemStatus::Queued
        );

        // Remove sleepy and add a failing item -> fails -> retry_item succeeds after flag removed.
        assert!(queue.remove_item(&sleepy.id).await.expect("remove sleepy"));
        let flaky = queue
            .add_item(QueueAddRequest {
                url: "https://example.com/flaky".into(),
                title: Some("Flaky".into()),
                options: None,
            })
            .expect("add flaky");

        queue.start().await.expect("start flaky");
        tokio::time::timeout(Duration::from_secs(10), queue.wait_until_idle())
            .await
            .expect("flaky run finishes");

        let after_fail = queue.list_items().expect("list after fail");
        assert_eq!(after_fail[0].status, QueueItemStatus::Error);
        assert!(
            after_fail[0]
                .error_msg
                .as_deref()
                .is_some_and(|m| m.contains("simulated transient failure"))
        );

        fs::remove_file(&fail_flag).expect("remove fail flag");
        let retried = queue.retry_item(&flaky.id).expect("retry item");
        assert_eq!(retried.status, QueueItemStatus::Queued);
        assert!(retried.error_msg.is_none());

        queue.start().await.expect("restart after retry");
        tokio::time::timeout(Duration::from_secs(10), queue.wait_until_idle())
            .await
            .expect("retry run finishes");
        assert_eq!(
            queue.list_items().expect("list after retry")[0].status,
            QueueItemStatus::Done
        );
    }

    #[tokio::test]
    async fn adding_item_while_running_wakes_pool_and_removing_active_item_cancels_cleanly() {
        let work = tempdir().expect("work dir");
        let db = Database::open_in_memory().expect("db");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir");
        let media = out_dir.join("dynamic_ok.mp4");
        fs::write(&media, vec![0u8; 64 * 1024]).expect("write media");
        let pid_file = work.path().join("removable_pids.txt");

        #[cfg(windows)]
        let stub = {
            let ps_script = work.path().join("remove_active_stub.ps1");
            let code = format!(
                r#"
$url = $args[-1]
$pidFile = '{pid_file}'
$mediaPath = '{media}'
if ($url -like '*removable*') {{
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = 'powershell.exe'
    $psi.Arguments = '-NoProfile -NonInteractive -Command "Start-Sleep -Seconds 60"'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $child = [System.Diagnostics.Process]::Start($psi)
    Set-Content -Path $pidFile -Value "$PID,$($child.Id)"
    [Console]::Error.WriteLine("RPM_DL|downloading|1000|10000|NA|10.0%|1000.0|1KiB/s|9|00:09|NA|NA|removable.mp4")
    Start-Sleep -Seconds 60
}} else {{
    Start-Sleep -Milliseconds 250
    [Console]::Error.WriteLine("RPM_DL|downloading|65536|65536|NA|100.0%|65536.0|64KiB/s|0|00:00|NA|NA|dynamic_ok.mp4")
    $json = @{{ title = "Dynamic OK"; ext = "mp4"; webpage_url = $url; filepath = $mediaPath }} | ConvertTo-Json -Compress
    [Console]::Out.WriteLine("RPM_DONE:" + $json)
}}
"#,
                pid_file = pid_file.display().to_string().replace('\'', "''"),
                media = media.display().to_string().replace('\'', "''"),
            );
            fs::write(&ps_script, code).expect("write ps1");
            let cmd = work.path().join("remove_active_stub.cmd");
            fs::write(
                &cmd,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_script.display()
                ),
            )
            .expect("write cmd");
            cmd
        };

        #[cfg(unix)]
        let stub = {
            use std::os::unix::fs::PermissionsExt;
            let sh = work.path().join("remove_active_stub.sh");
            let code = format!(
                r#"#!/bin/sh
URL=""
for arg in "$@"; do URL="$arg"; done
case "$URL" in
  *removable*)
    sleep 60 &
    GC=$!
    echo "$$,$GC" > "{pid_file}"
    echo "RPM_DL|downloading|1000|10000|NA|10.0%|1000.0|1KiB/s|9|00:09|NA|NA|removable.mp4" >&2
    wait
    ;;
  *)
    sleep 0.25
    echo "RPM_DL|downloading|65536|65536|NA|100.0%|65536.0|64KiB/s|0|00:00|NA|NA|dynamic_ok.mp4" >&2
    printf 'RPM_DONE:{{"title":"Dynamic OK","ext":"mp4","webpage_url":"%s","filepath":"%s"}}\n' "$URL" "{media}"
    ;;
esac
"#,
                pid_file = pid_file.display(),
                media = media.display(),
            );
            fs::write(&sh, code).expect("write sh");
            let mut perms = fs::metadata(&sh).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&sh, perms).expect("chmod");
            sh
        };

        let (queue, _sink, _) =
            create_test_queue(db.clone(), work.path(), &stub, 2, false, AppLanguage::En);

        let mut rx = queue.subscribe_broadcast();

        let removable = queue
            .add_item(QueueAddRequest {
                url: "https://example.com/removable-video".into(),
                title: Some("Removable".into()),
                options: None,
            })
            .expect("add removable");

        queue.start().await.expect("start with single item");

        // Wait until removable item is actively executing and has spawned its grandchild.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut active_pids: Option<(u32, u32)> = None;
        while tokio::time::Instant::now() < deadline {
            if let Ok(raw) = fs::read_to_string(&pid_file) {
                let parts: Vec<u32> = raw
                    .trim()
                    .split(',')
                    .filter_map(|p| p.trim().parse::<u32>().ok())
                    .collect();
                if parts.len() == 2 {
                    active_pids = Some((parts[0], parts[1]));
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        let (parent_pid, grandchild_pid) = active_pids.expect("removable stub must record PIDs");
        assert!(is_process_alive(parent_pid));
        assert!(is_process_alive(grandchild_pid));

        // Retrying an actively downloading item must be rejected atomically.
        let retry_err = queue
            .retry_item(&removable.id)
            .expect_err("cannot retry active download");
        assert_eq!(retry_err.code(), "VALIDATION_ERROR");

        // Dynamically add a second item while running -> dispatcher must wake and complete it.
        let second = queue
            .add_item(QueueAddRequest {
                url: "https://example.com/second-fast".into(),
                title: Some("Second".into()),
                options: None,
            })
            .expect("add second mid-run");

        // Remove the actively downloading item -> must kill process tree and await cleanup.
        assert!(
            tokio::time::timeout(Duration::from_secs(10), queue.remove_item(&removable.id))
                .await
                .expect("remove_item must not hang")
                .expect("remove_item succeeds")
        );

        // Immediately after `remove_item().await` returns, its process tree must be dead.
        let kill_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < kill_deadline
            && (is_process_alive(parent_pid) || is_process_alive(grandchild_pid))
        {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(
            !is_process_alive(parent_pid),
            "removed active parent PID {parent_pid} survived"
        );
        assert!(
            !is_process_alive(grandchild_pid),
            "removed active grandchild PID {grandchild_pid} survived"
        );

        tokio::time::timeout(Duration::from_secs(15), queue.wait_until_idle())
            .await
            .expect("dynamic run completes");

        let items = queue.list_items().expect("list items");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, second.id);
        assert_eq!(items[0].status, QueueItemStatus::Done);

        let history = db.list_history(None, None).expect("list history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].url, "https://example.com/second-fast");

        // Verify no Done/Error status event was emitted for the removed item.
        while let Ok(evt) = rx.try_recv() {
            if let QueueEvent::ItemStatusChanged {
                item_id, status, ..
            } = evt
                && item_id == removable.id
            {
                assert!(
                    !matches!(status, QueueItemStatus::Done | QueueItemStatus::Error),
                    "removed item must never emit terminal Done/Error event: {status:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn clear_finished_prunes_run_progress_and_resets_paused_idle_taskbar() {
        let work = tempdir().expect("work dir");
        let db = Database::open_in_memory().expect("db");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir");
        let media = out_dir.join("fast_done.mp4");
        fs::write(&media, vec![0u8; 32 * 1024]).expect("write media");
        let hold_started = work.path().join("hold_started.flag");

        #[cfg(windows)]
        let stub = {
            let ps_script = work.path().join("clear_stub.ps1");
            let code = format!(
                r#"
$url = $args[-1]
$hold = '{hold}'
$mediaPath = '{media}'
if ($url -like '*hold*') {{
    Set-Content -Path $hold -Value '1'
    [Console]::Error.WriteLine("RPM_DL|downloading|1000|10000|NA|10.0%|1000.0|1KiB/s|9|00:09|NA|NA|hold.mp4")
    Start-Sleep -Seconds 60
}} else {{
    [Console]::Error.WriteLine("RPM_DL|downloading|32768|32768|NA|100.0%|32768.0|32KiB/s|0|00:00|NA|NA|fast_done.mp4")
    $json = @{{ title = "Fast Done"; ext = "mp4"; webpage_url = $url; filepath = $mediaPath }} | ConvertTo-Json -Compress
    [Console]::Out.WriteLine("RPM_DONE:" + $json)
}}
"#,
                hold = hold_started.display().to_string().replace('\'', "''"),
                media = media.display().to_string().replace('\'', "''"),
            );
            fs::write(&ps_script, code).expect("write ps1");
            let cmd = work.path().join("clear_stub.cmd");
            fs::write(
                &cmd,
                format!(
                    "@echo off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_script.display()
                ),
            )
            .expect("write cmd");
            cmd
        };

        #[cfg(unix)]
        let stub = {
            use std::os::unix::fs::PermissionsExt;
            let sh = work.path().join("clear_stub.sh");
            let code = format!(
                r#"#!/bin/sh
URL=""
for arg in "$@"; do URL="$arg"; done
case "$URL" in
  *hold*)
    touch "{hold}"
    echo "RPM_DL|downloading|1000|10000|NA|10.0%|1000.0|1KiB/s|9|00:09|NA|NA|hold.mp4" >&2
    sleep 60
    ;;
  *)
    echo "RPM_DL|downloading|32768|32768|NA|100.0%|32768.0|32KiB/s|0|00:00|NA|NA|fast_done.mp4" >&2
    printf 'RPM_DONE:{{"title":"Fast Done","ext":"mp4","webpage_url":"%s","filepath":"%s"}}\n' "$URL" "{media}"
    ;;
esac
"#,
                hold = hold_started.display(),
                media = media.display(),
            );
            fs::write(&sh, code).expect("write sh");
            let mut perms = fs::metadata(&sh).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&sh, perms).expect("chmod");
            sh
        };

        let (queue, sink, _) =
            create_test_queue(db.clone(), work.path(), &stub, 1, false, AppLanguage::En);

        // 1. Empty queue start() succeeds as a no-op even before items are added.
        let empty_summary = queue.start().await.expect("empty start succeeds");
        assert!(!empty_summary.running);

        // 2. Item 1 finishes quickly -> Item 2 enters downloading -> stop() leaves taskbar Paused(50%).
        let fast = queue
            .add_item(QueueAddRequest {
                url: "https://example.com/fast-first".into(),
                title: Some("Fast First".into()),
                options: None,
            })
            .expect("add fast");
        let _hold = queue
            .add_item(QueueAddRequest {
                url: "https://example.com/hold-second".into(),
                title: Some("Hold Second".into()),
                options: None,
            })
            .expect("add hold");

        queue.start().await.expect("start");
        let wait_hold = tokio::time::Instant::now() + Duration::from_secs(10);
        while !hold_started.is_file() && tokio::time::Instant::now() < wait_hold {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(hold_started.is_file(), "second item should have started");

        let requeued = queue.stop().await.expect("stop");
        assert_eq!(requeued, 1);

        // Taskbar must now be Paused(50) because 1 of 2 items finished and 1 remains queued.
        assert_eq!(
            sink.taskbar_updates.lock().expect("bars").last().copied(),
            Some(TaskbarProgressUpdate::paused(50))
        );

        // Calling clear(only_finished = true) removes the finished item; remaining item is 0% queued,
        // so the idle paused taskbar must reset to None instead of staying stuck at Paused(50).
        let cleared = queue.clear(true).await.expect("clear finished");
        assert_eq!(cleared, 1);
        assert!(
            queue
                .list_items()
                .expect("list")
                .iter()
                .all(|i| i.id != fast.id)
        );
        assert_eq!(
            sink.taskbar_updates.lock().expect("bars").last().copied(),
            Some(TaskbarProgressUpdate::none())
        );
    }
}
