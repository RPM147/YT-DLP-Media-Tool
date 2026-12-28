pub mod batch;
mod retry;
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
use crate::power::SleepInhibitor;
use crate::queue::batch::{
    BatchExtractResult, extract_urls_from_drop, extract_urls_from_file, extract_urls_from_text,
};
use crate::queue::scheduler::{QueueScheduler, ScheduleStatus};
use crate::storage::db::{Database, QueueItemRecord};
use crate::storage::{AppLanguage, AppSettings};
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
    #[serde(default)]
    pub failed_count: usize,
    #[serde(default)]
    pub existing_file_count: usize,
    #[serde(default)]
    pub retry_count: u32,
    /// Unix milliseconds of the next automatic attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<i64>,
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

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PostQueueAction {
    #[default]
    None,
    OpenFolder,
    QuitApp,
    SleepSystem,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PostQueueCountdownStatus {
    #[serde(default)]
    pub waiting: bool,
    pub active: bool,
    pub action: PostQueueAction,
    pub remaining_seconds: u64,
    pub total_seconds: u64,
}

#[derive(Default)]
struct PostQueueState {
    action: PostQueueAction,
    countdown: PostQueueCountdownStatus,
    cancel: Option<CancellationToken>,
}

/// Full queue state snapshot returned to UI subscribers on initial load or reconnect.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueueSnapshot {
    pub waiting_for_space: Vec<String>,
    pub summary: QueueSummary,
    pub items: Vec<QueueItem>,
    pub schedule: ScheduleStatus,
    pub post_queue_action: PostQueueAction,
    pub post_queue_countdown: PostQueueCountdownStatus,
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
    WaitingForSpace {
        item_ids: Vec<String>,
    },
    Snapshot {
        waiting_for_space: Vec<String>,
        summary: QueueSummary,
        items: Vec<QueueItem>,
        schedule: ScheduleStatus,
        post_queue_action: PostQueueAction,
        post_queue_countdown: PostQueueCountdownStatus,
    },
    PostQueueActionUpdated {
        action: PostQueueAction,
    },
    PostQueueCountdown {
        countdown: PostQueueCountdownStatus,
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
        #[serde(default)]
        failed_count: usize,
        #[serde(default)]
        existing_file_count: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_msg: Option<String>,
        overall_progress_pct: f64,
    },
    /// A temporary failure put the item back in the queue until `retry_at`.
    ItemRetryScheduled {
        item_id: String,
        retry_count: u32,
        retry_at: i64,
        error_msg: String,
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
    last_output_dir: Option<PathBuf>,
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
            last_output_dir: None,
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

type SpaceProbe = Box<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

struct SpaceState {
    probe: SpaceProbe,
    // Ordered by id, so reordering the queue does not cause a change event.
    held: Vec<String>,
}

enum Dispatch {
    Claim(Box<QueueItemRecord>),
    RetryAt(i64),
    WaitForWorker,
    Finished,
}

/// Persistent SQLite-backed parallel download queue manager with per-item cancellation,
/// configurable concurrency (`1..=4`), live `tauri::ipc::Channel` streaming, scheduling,
/// and OS taskbar/notification integration.
pub struct QueueManager {
    data_dir: PathBuf,
    sleep_inhibitor: Arc<SleepInhibitor>,
    has_other_active_work: Arc<dyn Fn() -> bool + Send + Sync>,
    post_queue: Mutex<PostQueueState>,
    countdown_seconds: u64,
    countdown_tick: Duration,
    /// Length of one second of retry delay, shortened by tests.
    retry_second: Duration,
    batch_lock: Mutex<()>,
    // Serialize automatic inserts and space checks through claim. Lock before runtime,
    // then DB. Never hold runtime or a DB connection while probing the filesystem.
    space: Mutex<SpaceState>,
    db: Database,
    settings: Arc<RwLock<AppSettings>>,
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
        data_dir: PathBuf,
        sleep_inhibitor: Arc<SleepInhibitor>,
        has_other_active_work: Arc<dyn Fn() -> bool + Send + Sync>,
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
            data_dir,
            scheduler: QueueScheduler::with_inhibitor(sleep_inhibitor.clone()),
            sleep_inhibitor,
            has_other_active_work,
            post_queue: Mutex::default(),
            countdown_seconds: 30,
            countdown_tick: Duration::from_secs(1),
            retry_second: Duration::from_secs(1),
            batch_lock: Mutex::new(()),
            space: Mutex::new(SpaceState {
                probe: Box::new(crate::disk::free_space),
                held: Vec::new(),
            }),
            active_downloads,
            os_sink,
            events_tx,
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

    #[cfg(test)]
    fn configure_countdown(&mut self, seconds: u64, tick: Duration) {
        self.countdown_seconds = seconds;
        self.countdown_tick = tick;
    }

    pub fn set_post_queue_action(&self, action: PostQueueAction) -> AppResult<PostQueueAction> {
        let mut post = self
            .post_queue
            .lock()
            .map_err(|_| AppError::Internal("Post-queue lock poisoned".into()))?;
        if post.countdown.waiting
            && matches!(
                action,
                PostQueueAction::QuitApp | PostQueueAction::SleepSystem
            )
        {
            self.wait_for_other_work(&mut post, action);
        } else {
            self.clear_countdown(&mut post);
            post.action = action;
            self.emit(QueueEvent::PostQueueActionUpdated { action });
        }
        Ok(action)
    }

    pub fn cancel_post_queue_action(&self) -> bool {
        let mut post = self.post_queue.lock().unwrap_or_else(|e| e.into_inner());
        let armed = post.action != PostQueueAction::None;
        if armed {
            post.action = PostQueueAction::None;
            self.emit(QueueEvent::PostQueueActionUpdated {
                action: post.action,
            });
        }
        self.clear_countdown(&mut post) || armed
    }

    pub(crate) fn cancel_countdown(&self) {
        let mut post = self.post_queue.lock().unwrap_or_else(|e| e.into_inner());
        if post.countdown.active {
            let action = post.countdown.action;
            self.wait_for_other_work(&mut post, action);
        }
    }

    fn wait_for_other_work(&self, post: &mut PostQueueState, action: PostQueueAction) {
        post.action = action;
        post.countdown = PostQueueCountdownStatus {
            waiting: true,
            action,
            ..Default::default()
        };
        self.emit(QueueEvent::PostQueueActionUpdated { action });
        self.emit(QueueEvent::PostQueueCountdown {
            countdown: post.countdown,
        });
    }

    fn begin_countdown(&self, post: &mut PostQueueState) {
        let action = std::mem::take(&mut post.action);
        post.countdown = PostQueueCountdownStatus {
            active: true,
            waiting: false,
            action,
            remaining_seconds: self.countdown_seconds,
            total_seconds: self.countdown_seconds,
        };
        self.emit(QueueEvent::PostQueueActionUpdated {
            action: post.action,
        });
        self.emit(QueueEvent::PostQueueCountdown {
            countdown: post.countdown,
        });
    }

    fn notify_countdown(&self, language: AppLanguage, action: PostQueueAction) {
        let (title, body) = crate::tray::format_post_queue_countdown_notification(
            language,
            action,
            self.countdown_seconds,
        );
        self.sink().notify(&title, &body);
    }

    fn clear_countdown(&self, post: &mut PostQueueState) -> bool {
        let Some(cancel) = post.cancel.take() else {
            return false;
        };
        cancel.cancel();
        post.countdown = PostQueueCountdownStatus::default();
        self.emit(QueueEvent::PostQueueCountdown {
            countdown: post.countdown,
        });
        true
    }

    fn has_other_active_work(&self) -> bool {
        self.active_downloads.active_count() != 0 || (self.has_other_active_work)()
    }

    fn on_queue_finished(self: &Arc<Self>, settings: &AppSettings, last_dir: Option<PathBuf>) {
        let mut post = self.post_queue.lock().unwrap_or_else(|e| e.into_inner());
        let action = post.action;
        if action == PostQueueAction::None || post.cancel.is_some() {
            return;
        }
        if action == PostQueueAction::OpenFolder {
            post.action = PostQueueAction::None;
            self.emit(QueueEvent::PostQueueActionUpdated {
                action: post.action,
            });
            drop(post);
            let target = last_dir.unwrap_or_else(|| PathBuf::from(&settings.download_path));
            self.sink().open_output_folder(&target);
            return;
        }
        // One token owns both phases, including any number of interruptions.
        let cancel = CancellationToken::new();
        post.cancel = Some(cancel.clone());
        let language = settings.language;
        if self.has_other_active_work() {
            self.wait_for_other_work(&mut post, action);
            drop(post);
        } else {
            self.begin_countdown(&mut post);
            drop(post);
            self.notify_countdown(language, action);
        }

        let weak = Arc::downgrade(self);
        let tick = self.countdown_tick;
        tokio::spawn(async move {
            // Wait until the finishing dispatcher's `_exit_guard` flips `running = false`
            // so the first tick never mistakes the exiting run for a newly started run.
            if let Some(queue) = weak.upgrade() {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    _ = queue.wait_until_idle() => {}
                }
            } else {
                return;
            }
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    _ = tokio::time::sleep(tick) => {}
                }
                let Some(queue) = weak.upgrade() else { return };
                let mut post = queue.post_queue.lock().unwrap_or_else(|e| e.into_inner());
                // A replacement may have been installed while we waited for the lock.
                if cancel.is_cancelled() {
                    return;
                }
                let action = post.countdown.action;
                if queue.is_running() {
                    post.action = action;
                    queue.emit(QueueEvent::PostQueueActionUpdated { action });
                    queue.clear_countdown(&mut post);
                    return;
                }
                if queue.has_other_active_work() {
                    if post.countdown.active {
                        queue.wait_for_other_work(&mut post, action);
                    }
                    continue;
                }
                if post.countdown.waiting {
                    queue.begin_countdown(&mut post);
                    drop(post);
                    queue.notify_countdown(language, action);
                    continue;
                }
                post.countdown.remaining_seconds =
                    post.countdown.remaining_seconds.saturating_sub(1);
                if post.countdown.remaining_seconds > 0 {
                    queue.emit(QueueEvent::PostQueueCountdown {
                        countdown: post.countdown,
                    });
                    continue;
                }
                // Keep ownership until the final check. start() also takes this lock.
                if queue.has_other_active_work() {
                    queue.wait_for_other_work(&mut post, action);
                    continue;
                }
                queue.clear_countdown(&mut post);
                drop(post);
                // Never invoke the sink under the lock: quit re-enters cancellation.
                match action {
                    PostQueueAction::QuitApp => queue.sink().request_quit(),
                    PostQueueAction::SleepSystem => {
                        if let Err(error) = queue.sink().request_system_sleep() {
                            eprintln!("System sleep failed: {error}");
                        }
                    }
                    _ => {}
                }
                return;
            }
        });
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
                waiting_for_space: snapshot.waiting_for_space.clone(),
                summary: snapshot.summary.clone(),
                items: snapshot.items.clone(),
                post_queue_action: snapshot.post_queue_action,
                post_queue_countdown: snapshot.post_queue_countdown,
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
                                    waiting_for_space: fresh.waiting_for_space,
                                    summary: fresh.summary,
                                    items: fresh.items,
                                    post_queue_action: fresh.post_queue_action,
                                    post_queue_countdown: fresh.post_queue_countdown,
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
        let mut items: Vec<_> = records.into_iter().map(hydrate_queue_item).collect();
        let downloading = items
            .iter_mut()
            .filter(|item| item.status == QueueItemStatus::Downloading);
        // Hydrate options outside the runtime lock and read only active progress.
        let active: Vec<_> = downloading.collect();
        if !active.is_empty()
            && let Ok(state) = self.runtime.lock()
            && state.running
        {
            for item in active {
                if let Some(&pct) = state.run_progress.get(&item.id) {
                    item.progress_pct = pct;
                }
            }
        }
        Ok(items)
    }

    pub fn summary(&self) -> AppResult<QueueSummary> {
        let items = self.list_items()?;
        Ok(self.compute_summary_from_items(&items))
    }

    pub fn snapshot(&self) -> AppResult<QueueSnapshot> {
        // The first subscriber after a restart can arrive before the watch timer.
        let (items, waiting_for_space) = {
            let mut space = self.space();
            self.refresh_space(&mut space)?;
            (self.list_items()?, space.held.clone())
        };
        let summary = self.compute_summary_from_items(&items);
        let schedule = self.scheduler.status();
        let post = self.post_queue.lock().unwrap_or_else(|e| e.into_inner());
        Ok(QueueSnapshot {
            waiting_for_space,
            post_queue_action: post.action,
            post_queue_countdown: post.countdown,
            summary,
            items,
            schedule,
        })
    }

    pub fn add_item(&self, request: QueueAddRequest) -> AppResult<QueueItem> {
        self.add_item_with_origin(request, false)
    }

    pub(crate) fn add_item_with_origin(
        &self,
        request: QueueAddRequest,
        automatic: bool,
    ) -> AppResult<QueueItem> {
        let settings = self.read_settings()?;
        let (validated_url, title, options) = prepare_queue_item_input(&request, &settings)?;
        let options_json = serde_json::to_string(&options)?;

        let _space = automatic.then(|| self.space());
        let record = self.db.append_queue_item_with_origin(
            &validated_url,
            &title,
            &options_json,
            "queued",
            automatic,
        )?;
        let item = hydrate_queue_item(record);

        let (should_notify_pool, taskbar_update) = if let Ok(mut state) = self.runtime.lock() {
            if state.accepting_work {
                // Automatic items join progress after the disk check.
                if !automatic {
                    state.run_progress.insert(item.id.clone(), 0.0);
                }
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
            self.join_running_queue();
        } else if !self.is_running() {
            self.refresh_idle_taskbar();
        }

        Ok(item)
    }

    /// Hands waiting items to the current run, which also goes on with them after a restart.
    fn join_running_queue(&self) {
        let Ok(state) = self.runtime.lock() else {
            return;
        };
        if !state.accepting_work {
            return;
        }
        let _ = self.db.mark_queue_started(true);
        drop(state);
        self.work_notify.notify_one();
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
        let _batch = self
            .batch_lock
            .lock()
            .map_err(|_| AppError::Internal("Batch import lock poisoned".into()))?;
        let mut pending: HashSet<_> = self
            .db
            .list_queue_items()?
            .into_iter()
            .filter(|item| {
                matches!(
                    QueueItemStatus::from_db_str(&item.status),
                    QueueItemStatus::Queued | QueueItemStatus::Downloading
                )
            })
            .map(|item| normalize_queue_url(&item.url))
            .collect();
        let mut duplicate_count = extracted.duplicate_count;
        let mut added_items = Vec::with_capacity(extracted.urls.len());
        for url in extracted.urls {
            if !pending.insert(normalize_queue_url(&url)) {
                duplicate_count += 1;
                continue;
            }
            let item = self.add_item(QueueAddRequest {
                url,
                title: None,
                options: options.clone(),
            })?;
            added_items.push(item);
        }

        Ok(BatchImportResponse {
            added_items,
            duplicate_count,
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
        if deleted {
            self.forget_held(trimmed);
        }

        if let Some(token) = maybe_token {
            token.cancel();
        }
        if let Some(mut done_rx) = maybe_done_rx {
            let _ = done_rx.wait_for(|&done| done).await;
        }

        if deleted {
            // The dispatcher may be sleeping until this item's next attempt.
            self.work_notify.notify_one();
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

        let removed_ids = {
            let mut space = self.space();
            let ids = self.db.clear_queue_items_returning_ids(only_finished)?;
            if !only_finished && !space.held.is_empty() {
                space.held.clear();
                self.emit(QueueEvent::WaitingForSpace {
                    item_ids: Vec::new(),
                });
            }
            ids
        };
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
        self.forget_held(trimmed);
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
            failed_count: 0,
            existing_file_count: 0,
            title: Some(item.title.clone()),
            error_code: None,
            error_msg: None,
            overall_progress_pct: overall,
        });

        if should_notify {
            self.join_running_queue();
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
                failed_count: 0,
                existing_file_count: 0,
                title: Some(rec.title.clone()),
                error_code: None,
                error_msg: None,
                overall_progress_pct: overall,
            });
        }

        if should_notify {
            self.join_running_queue();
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
            self.forget_held(trimmed);
            // The dispatcher may be sleeping until this item's next attempt.
            self.work_notify.notify_one();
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
                failed_count: 0,
                existing_file_count: 0,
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

    fn space(&self) -> std::sync::MutexGuard<'_, SpaceState> {
        self.space.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    pub(crate) fn set_free_space(
        &self,
        probe: impl Fn(&Path) -> Option<u64> + Send + Sync + 'static,
    ) {
        self.space().probe = Box::new(probe);
    }

    fn forget_held(&self, id: &str) {
        let mut space = self.space();
        if let Ok(i) = space.held.binary_search_by(|item| item.as_str().cmp(id)) {
            space.held.remove(i);
            self.emit(QueueEvent::WaitingForSpace {
                item_ids: space.held.clone(),
            });
        }
    }

    /// Returns whether an automatic item can proceed. Probe each distinct folder once.
    fn refresh_space(&self, space: &mut SpaceState) -> AppResult<bool> {
        let folders = self.db.automatic_queue_folders()?;
        if folders.is_empty() && space.held.is_empty() {
            return Ok(false);
        }
        let settings = self.read_settings()?;
        let limit = u64::from(settings.min_free_space_gb) << 30;
        let mut checked = HashMap::new();
        let mut held = Vec::new();
        for (id, folder) in &folders {
            if limit != 0
                && *checked.entry(folder).or_insert_with(|| {
                    (space.probe)(Path::new(folder.trim())).is_some_and(|bytes| bytes < limit)
                })
            {
                held.push(id.clone());
            }
        }

        let ready = held.len() < folders.len();
        if self.is_running() {
            let mut state = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if state.accepting_work {
                for (id, _) in &folders {
                    if held.binary_search(id).is_ok() {
                        state.run_progress.remove(id);
                    } else {
                        state.run_progress.entry(id.clone()).or_insert(0.0);
                    }
                }
            }
        }
        if held != space.held {
            let notify = space.held.is_empty() && !held.is_empty();
            space.held = held;
            self.emit(QueueEvent::WaitingForSpace {
                item_ids: space.held.clone(),
            });
            if notify {
                let (title, body) = crate::tray::format_space_notification(
                    settings.language,
                    settings.min_free_space_gb,
                );
                self.sink().notify(&title, &body);
            }
        }
        Ok(ready)
    }

    /// Called by the watch timer, even if there are no lists due for a check.
    pub async fn check_free_space(self: &Arc<Self>) -> AppResult<()> {
        let _guard = self.lifecycle_lock.lock().await;
        let ready = self.refresh_space(&mut self.space())?;
        if ready {
            self.start_unattended_locked(&[]).await?;
        }
        Ok(())
    }

    /// True means the user still needs to start the queue.
    pub async fn release_item(self: &Arc<Self>, item_id: &str) -> AppResult<bool> {
        let _guard = self.lifecycle_lock.lock().await;
        let id = item_id.trim();
        if self.db.release_automatic(Some(id))? == 0 {
            return Ok(!self.is_running()
                && self
                    .db
                    .has_parked_queue_items(&[], self.schedule_status().active)?);
        }
        self.forget_held(id);
        Ok(!self.start_unattended_locked(&[]).await?)
    }

    /// Starts the parallel download pool (`tokio::sync::Semaphore(max_concurrent_downloads)`).
    /// Idempotent when already running or when no `queued` items exist.
    pub async fn start(self: &Arc<Self>) -> AppResult<QueueSummary> {
        let _guard = self.lifecycle_lock.lock().await;
        self.db.release_automatic(None)?;
        self.refresh_space(&mut self.space())?;
        self.start_locked().await
    }

    /// Add and decide under one lifecycle lock so a stop cannot split the batch and
    /// concurrent deliveries cannot mistake each other's new rows for parked work.
    /// The synchronous callback must not call start or stop.
    pub async fn add_unattended(
        self: &Arc<Self>,
        add: impl FnOnce() -> AppResult<Vec<String>> + Send,
    ) -> AppResult<bool> {
        let _guard = self.lifecycle_lock.lock().await;
        let added = add()?;
        if added.is_empty() {
            return Ok(true);
        }
        self.start_unattended_locked(&added).await
    }

    pub async fn resume_unattended(self: &Arc<Self>) -> AppResult<bool> {
        let _guard = self.lifecycle_lock.lock().await;
        self.start_unattended_locked(&[]).await
    }

    async fn start_unattended_locked(self: &Arc<Self>, added: &[String]) -> AppResult<bool> {
        let accepting = self
            .runtime
            .lock()
            .ok()
            .filter(|rt| rt.running)
            .map(|rt| rt.accepting_work);
        match accepting {
            Some(true) => {
                if !added.is_empty() {
                    self.refresh_space(&mut self.space())?;
                }
                self.work_notify.notify_one();
                return Ok(true);
            }
            Some(false) => self.wait_until_idle().await,
            None => {}
        }
        if self
            .db
            .has_parked_queue_items(added, self.schedule_status().active)?
        {
            self.refresh_space(&mut self.space())?;
            return Ok(false);
        }
        self.start_locked().await?;
        Ok(true)
    }

    async fn start_locked(self: &Arc<Self>) -> AppResult<QueueSummary> {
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
            self.work_notify.notify_one();
            return self.summary();
        }
        if draining {
            // Previous run has exited its dispatch loop and is finalizing completion events;
            // wait for it to settle cleanly before starting a fresh run for newly queued items.
            self.wait_until_idle().await;
        }

        let held = {
            let mut space = self.space();
            self.refresh_space(&mut space)?;
            space.held.clone()
        };
        self.db.clear_queue_retry_waits()?;
        let all_items = self.db.list_queue_items()?;
        let queued_items: Vec<&QueueItemRecord> = all_items
            .iter()
            .filter(|rec| {
                QueueItemStatus::from_db_str(&rec.status) == QueueItemStatus::Queued
                    && held.binary_search(&rec.id).is_err()
            })
            .collect();

        if queued_items.is_empty() {
            if !held.is_empty() {
                self.db.mark_queue_started(true)?;
            }
            return self.summary();
        }

        // Validate yt-dlp binary availability upfront so missing tools surface immediately.
        let _runtime_check = self.resolve_ytdlp_runtime()?;

        let settings = self.read_settings()?;
        let max_concurrent = settings.max_concurrent_downloads.clamp(1, 4);
        let run_cancel = CancellationToken::new();

        let (run_id, initial_taskbar) = {
            let mut post = self.post_queue.lock().unwrap_or_else(|e| e.into_inner());
            let mut state = self
                .runtime
                .lock()
                .map_err(|_| AppError::Internal("Queue runtime lock poisoned".to_string()))?;
            if post.countdown.active {
                post.action = post.countdown.action;
                self.emit(QueueEvent::PostQueueActionUpdated {
                    action: post.action,
                });
            }
            self.clear_countdown(&mut post);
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
            state.last_output_dir = None;
            state.completed_in_run = 0;
            state.failed_in_run = 0;
            state.cancelled_in_run = 0;
            state.requeued_on_stop = 0;
            state.last_taskbar = None;

            let initial_bar = compute_taskbar_progress(true, 0.0, state.run_progress.len(), false);
            let bar_update = state.take_taskbar_update(initial_bar);
            (state.current_run_id, bar_update)
        };

        // From here on, new items mark themselves.
        let _ = self.db.mark_queue_started(true);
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
            self.db.mark_queue_started(false)?;
            return Ok(0);
        }

        self.wait_until_idle().await;
        self.db.mark_queue_started(false)?;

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
        self.cancel_post_queue_action();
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
        let _guard = self.lifecycle_lock.lock().await;
        let _ = self.start_locked().await;
    }

    fn next_dispatch(&self, workers_empty: bool) -> AppResult<Dispatch> {
        let mut space = self.space();
        self.refresh_space(&mut space)?;
        let Some(ready_at) = self.db.next_queued_ready_at(&space.held)? else {
            if !workers_empty {
                return Ok(Dispatch::WaitForWorker);
            }
            // Pair with join_running_queue. Either the new work is visible here or
            // its caller observes a draining run and waits for the next one.
            let mut state = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if self.db.has_queued_items(&space.held)? {
                return Ok(Dispatch::RetryAt(0));
            }
            state.accepting_work = false;
            return Ok(Dispatch::Finished);
        };
        if ready_at > chrono::Utc::now().timestamp_millis() {
            return Ok(Dispatch::RetryAt(ready_at));
        }
        Ok(match self.db.claim_next_queued_item(&space.held)? {
            Some(record) => Dispatch::Claim(Box::new(record)),
            None => Dispatch::RetryAt(0),
        })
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
                if let Ok(mut state) = self.runtime.lock()
                    && state.current_run_id == self.run_id
                {
                    state.running = false;
                    state.accepting_work = false;
                    state.run_cancel = None;
                    state.item_tokens.clear();
                    state.worker_done.clear();
                    state.explicitly_cancelled.clear();
                    state.pending_cancellations.clear();
                    state.removed_ids.clear();
                    state.run_progress.clear();
                    // Publish idle before a new start can observe running=false and
                    // replace the watch value for the next run.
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

        let sleep_guard = self.sleep_inhibitor.acquire();
        let semaphore = Arc::new(Semaphore::new(max_concurrent as usize));
        let mut workers = JoinSet::new();

        loop {
            if run_cancel.is_cancelled() {
                break;
            }

            // Reap any workers that already finished without blocking.
            while workers.try_join_next().is_some() {}

            // Probe only after a slot is available. Space may change while workers run.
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

            let claimed = match self.next_dispatch(workers.is_empty()) {
                Ok(Dispatch::Claim(record)) => *record,
                Ok(Dispatch::Finished) | Err(_) => break,
                Ok(Dispatch::WaitForWorker) => {
                    drop(permit);
                    tokio::select! {
                        biased;
                        _ = run_cancel.cancelled() => break,
                        _ = workers.join_next() => continue,
                        _ = self.work_notify.notified() => continue,
                    }
                }
                Ok(Dispatch::RetryAt(ready_at)) => {
                    drop(permit);
                    let wait_ms = ready_at.saturating_sub(chrono::Utc::now().timestamp_millis());
                    if let Ok(ms) = u64::try_from(wait_ms) {
                        // Recheck at least once a minute after clock changes or sleep.
                        let wait = Duration::from_millis(ms).min(Duration::from_secs(60));
                        tokio::select! {
                            biased;
                            _ = run_cancel.cancelled() => break,
                            Some(_) = workers.join_next() => {}
                            _ = self.work_notify.notified() => {}
                            _ = tokio::time::sleep(wait) => {}
                        }
                    }
                    continue;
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
                        failed_count: 0,
                        existing_file_count: 0,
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
                failed_count: 0,
                existing_file_count: 0,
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
        let remaining_queued = self.db.has_queued_items(&[]).unwrap_or(false);

        let (completed, failed, cancelled, requeued, final_taskbar, last_dir) = {
            let mut state = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            let completed = state.completed_in_run;
            let failed = state.failed_in_run;
            let cancelled = state.cancelled_in_run;
            let requeued = state.requeued_on_stop;
            let final_overall = state.overall_run_progress();

            let final_bar =
                compute_taskbar_progress(false, final_overall, 0, was_stopped && remaining_queued);
            let bar_update = state.take_taskbar_update(final_bar);

            (
                completed,
                failed,
                cancelled,
                requeued,
                bar_update,
                state.last_output_dir.take(),
            )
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
        drop(sleep_guard);
        if !run_cancel.is_cancelled() && completed + failed > 0 {
            self.on_queue_finished(&settings, last_dir);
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

        // The download callback is FnMut and finishes before the await returns.
        let mut final_pct = 0.0;
        let mut last_db_pct = 0.0;
        let mut last_db_write = Instant::now();

        let dl_result = run_download_with_token(
            &options,
            &runtime,
            &self.db,
            settings.max_history,
            &self.active_downloads,
            item_cancel,
            |evt| match evt {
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
                    final_pct = clean_pct;

                    let (overall, bar_update) = if let Ok(mut state) = self.runtime.lock() {
                        if state.removed_ids.contains(&item_id) {
                            return;
                        }
                        if let Some(pct) = state.run_progress.get_mut(&item_id) {
                            *pct = clean_pct;
                        } else {
                            state.run_progress.insert(item_id.clone(), clean_pct);
                        }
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

                    if (clean_pct - last_db_pct).abs() >= DB_PROGRESS_MIN_DELTA
                        || last_db_write.elapsed() >= DB_PROGRESS_MIN_INTERVAL
                    {
                        let _ = self.db.update_queue_item_progress(&item_id, clean_pct);
                        last_db_pct = clean_pct;
                        last_db_write = Instant::now();
                    }

                    self.apply_taskbar_update(bar_update);
                    self.emit(QueueEvent::ItemProgress {
                        item_id: item_id.clone(),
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
                    if self
                        .runtime
                        .lock()
                        .is_ok_and(|s| s.removed_ids.contains(&item_id))
                    {
                        return;
                    }
                    self.emit(QueueEvent::ItemPostProcess {
                        item_id: item_id.clone(),
                        stage,
                        postprocessor,
                        message,
                    });
                }
                DownloadProgressEvent::Log { stream, line, .. } => {
                    if self
                        .runtime
                        .lock()
                        .is_ok_and(|s| s.removed_ids.contains(&item_id))
                    {
                        return;
                    }
                    self.emit(QueueEvent::ItemLog {
                        item_id: item_id.clone(),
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

        // Clean up item token and check if item was deleted mid-flight.
        let (was_removed, was_explicitly_cancelled) = {
            let mut state = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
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

                let _ = self.db.complete_queue_item(
                    &item_id,
                    result.failed_count,
                    result.existing_file_count,
                );

                let (overall, bar_update) = {
                    let mut state = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
                    state.run_progress.insert(item_id.clone(), 100.0);
                    state.last_output_dir = Some(PathBuf::from(options.output_dir.trim()));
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
                    failed_count: result.failed_count,
                    existing_file_count: result.existing_file_count,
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
                        let mut state = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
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
                        failed_count: 0,
                        existing_file_count: 0,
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
                        let mut state = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
                        state.requeued_on_stop += 1;
                        state.run_progress.insert(item_id.clone(), 0.0);
                        state.overall_run_progress()
                    };

                    self.emit(QueueEvent::ItemStatusChanged {
                        item_id,
                        status: QueueItemStatus::Queued,
                        progress_pct: 0.0,
                        failed_count: 0,
                        existing_file_count: 0,
                        title: None,
                        error_code: None,
                        error_msg: None,
                        overall_progress_pct: overall,
                    });
                }
            }
            Err(err) => {
                let may_retry = settings.auto_retry_downloads
                    && !was_explicitly_cancelled
                    && !run_cancel.is_cancelled();
                if !may_retry || !self.schedule_retry(&record, &err) {
                    self.finalize_worker_error(&item_id, final_pct, err);
                }
            }
        }
    }

    /// Puts an item with a temporary failure back in the queue. Returns `false` when the
    /// failure is final.
    fn schedule_retry(&self, record: &QueueItemRecord, err: &AppError) -> bool {
        let Some(seconds) = retry::delay_seconds(err, record.retry_count) else {
            return false;
        };
        let retry_count = record.retry_count + 1;
        let delay = self.retry_second.saturating_mul(seconds);
        let retry_at = chrono::Utc::now()
            .timestamp_millis()
            .saturating_add(i64::try_from(delay.as_millis()).unwrap_or(i64::MAX));
        let error_msg = err.to_string();
        let (bar_update, cancel_requested) = {
            let mut state = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if state.removed_ids.contains(&record.id) {
                return true;
            }
            match self
                .db
                .schedule_queue_item_retry(&record.id, retry_count, retry_at, &error_msg)
            {
                Ok(true) => {}
                Ok(false) => return true, // Removed while the worker was finishing.
                Err(_) => return false,
            }
            state.run_progress.insert(record.id.clone(), 0.0);
            let overall = state.overall_run_progress();
            let bar =
                compute_taskbar_progress(state.running, overall, state.run_progress.len(), false);
            // A cancel that arrived while the row still said `downloading`.
            let cancel_requested = state.pending_cancellations.remove(&record.id);
            self.emit(QueueEvent::ItemRetryScheduled {
                item_id: record.id.clone(),
                retry_count,
                retry_at,
                error_msg,
                overall_progress_pct: overall,
            });
            (state.take_taskbar_update(bar), cancel_requested)
        };
        self.apply_taskbar_update(bar_update);
        if cancel_requested {
            let _ = self.cancel_item(&record.id);
        }
        true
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
            let mut state = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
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
            failed_count: 0,
            existing_file_count: 0,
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
        let settings = self.read_settings()?;
        let custom_paths = settings.custom_tool_path_map();
        let config = ToolSearchConfig::from_runtime(self.data_dir.join("bin"), custom_paths);
        let mut runtime = ResolvedYtDlpRuntime::discover(&config)?;
        runtime.paths.download_archive_path = Some(crate::storage::resolve_download_archive_path(
            &self.data_dir,
            &settings,
        ));
        Ok(runtime)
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
        let has_queued = self.db.has_queued_items(&[]).unwrap_or(false);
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

pub fn normalize_queue_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(mut url) = url::Url::parse(trimmed) else {
        return trimmed.to_owned();
    };
    url.set_fragment(None);
    // URL parsing normalizes HTTP(S) host names, schemes and default ports.
    if matches!(url.scheme(), "http" | "https")
        && url.port().is_none()
        && !url.query_pairs().any(|(key, _)| key == "list")
    {
        let id = match url.host_str() {
            Some("youtu.be") => url
                .path()
                .strip_prefix('/')
                .map(|p| p.trim_end_matches('/').to_owned()),
            Some("www.youtube.com" | "m.youtube.com" | "youtube.com") if url.path() == "/watch" => {
                url.query_pairs()
                    .find(|(key, _)| key == "v")
                    .map(|(_, v)| v.into_owned())
            }
            _ => None,
        };
        if let Some(id) = id.filter(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        }) {
            return format!("https://www.youtube.com/watch?v={id}");
        }
    }
    if url.path() == "/" && url.query().is_none() {
        return url.as_str().trim_end_matches('/').to_owned();
    }
    url.into()
}

fn default_options_from_settings(settings: &AppSettings, url: &str) -> DownloadOptions {
    DownloadOptions {
        url: url.to_string(),
        custom_format: None,
        use_download_archive: settings.use_download_archive,
        quality: settings.default_quality.clone(),
        format: settings.default_format.clone(),
        output_dir: settings.download_path.clone(),
        subtitle_include_auto: settings.subtitle_include_auto,
        subtitle_embed: settings.subtitle_embed,
        subtitle_format: settings.subtitle_format.clone(),
        subtitle_only: false,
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
        failed_count: record.failed_count,
        existing_file_count: record.existing_file_count,
        retry_count: record.retry_count,
        retry_at: record.retry_at,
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
    use crate::tools::ToolKind;
    use crate::tray::TaskbarProgressMode;
    use std::fs;
    use tauri::ipc::InvokeResponseBody;
    use tempfile::tempdir;

    #[derive(Default)]
    struct RecordingOsSink {
        folders: Mutex<Vec<PathBuf>>,
        actions: Mutex<Vec<PostQueueAction>>,
        taskbar_updates: Mutex<Vec<TaskbarProgressUpdate>>,
        notifications: Mutex<Vec<(String, String)>>,
        tray_states: Mutex<Vec<(bool, AppLanguage)>>,
    }

    impl OsIntegrationSink for RecordingOsSink {
        fn request_quit(&self) {
            self.actions.lock().unwrap().push(PostQueueAction::QuitApp);
        }
        fn request_system_sleep(&self) -> AppResult<()> {
            self.actions
                .lock()
                .unwrap()
                .push(PostQueueAction::SleepSystem);
            Ok(())
        }
        fn open_output_folder(&self, path: &Path) {
            self.folders.lock().unwrap().push(path.to_owned());
        }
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
            work_dir.to_owned(),
            Arc::new(SleepInhibitor::new(false).unwrap()),
            Arc::new(|| false),
            ActiveDownloads::default(),
            Arc::new(RwLock::new(os_sink_dyn)),
        );
        (queue, sink, out_dir)
    }

    fn write_concurrency_tracking_stub(
        work_dir: &Path,
        out_dir: &Path,
        stats_dir: &Path,
    ) -> PathBuf {
        fs::create_dir_all(stats_dir).expect("mkdir stats");
        let media = out_dir.join("queued_sample.mp4");
        fs::write(&media, vec![0u8; 512 * 1024]).expect("write media");

        crate::process::fixtures::media_stub(work_dir, "parallel", &[&media, stats_dir])
    }

    #[test]
    fn normalization_preserves_playlists_and_skips_only_pending_items() {
        assert_eq!(
            normalize_queue_url(" HTTP://Example.COM:80/#hash "),
            "http://example.com"
        );
        assert_eq!(normalize_queue_url("not a url "), "not a url");
        let canonical = "https://www.youtube.com/watch?v=A_b-1";
        for url in [
            "https://youtu.be/A_b-1?t=42",
            "https://m.youtube.com/watch?x=1&v=A_b-1#abc",
            "HTTPS://WWW.YOUTUBE.COM:443/watch?v=A_b-1",
        ] {
            assert_eq!(normalize_queue_url(url), canonical);
        }
        let playlist = "https://www.youtube.com/watch?v=A_b-1&list=abc";
        assert_eq!(normalize_queue_url(playlist), playlist);
        let work = tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let (queue, _, _) = create_test_queue(
            db.clone(),
            work.path(),
            Path::new("stub"),
            1,
            false,
            AppLanguage::En,
        );
        db.append_queue_item(canonical, "video", "{}", "queued")
            .unwrap();
        for status in ["downloading", "error", "cancelled", "done"] {
            db.append_queue_item(
                &format!("https://example.org/{status}"),
                status,
                "{}",
                status,
            )
            .unwrap();
        }
        let result = queue.import_batch_text(&format!("https://youtu.be/A_b-1\n{playlist}\nhttps://example.org/downloading#xyz\nhttps://example.org/done\nhttps://example.org/error\nhttps://example.org/cancelled\nhttps://youtu.be/other\nhttps://m.youtube.com/watch?v=other"),None).unwrap();
        assert_eq!(result.duplicate_count, 3);
        assert_eq!(result.added_items.len(), 5);
        assert_eq!(result.added_items[0].url, playlist);
    }

    #[tokio::test]
    async fn schedule_replacement_and_cancel_release_guard_synchronously() {
        let work = tempdir().unwrap();
        let (queue, _, _) = create_test_queue(
            Database::open_in_memory().unwrap(),
            work.path(),
            Path::new("stub"),
            1,
            false,
            AppLanguage::En,
        );
        queue.schedule("23:59").unwrap();
        assert_eq!(queue.sleep_inhibitor.active_count(), 1);
        queue
            .schedule_at_utc(
                chrono::Utc::now() + chrono::Duration::hours(1),
                "later".into(),
                "later".into(),
            )
            .unwrap();
        assert_eq!(queue.sleep_inhibitor.active_count(), 1);
        assert!(queue.schedule("invalid").is_err());
        assert_eq!(queue.sleep_inhibitor.active_count(), 1);
        assert!(queue.cancel_schedule());
        assert_eq!(queue.sleep_inhibitor.active_count(), 0);
    }

    async fn countdown_events(rx: &mut broadcast::Receiver<QueueEvent>) -> Vec<u64> {
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut ticks = Vec::new();
            loop {
                if let QueueEvent::PostQueueCountdown { countdown } = rx.recv().await.unwrap() {
                    ticks.push(countdown.remaining_seconds);
                    if !countdown.active {
                        return ticks;
                    }
                }
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn natural_finish_consumes_action_opens_last_folder_and_counts_down_once() {
        let work = tempdir().unwrap();
        let stub = crate::process::fixtures::media_stub(work.path(), "empty", &[]);
        let (mut queue, sink, _) = create_test_queue(
            Database::open_in_memory().unwrap(),
            work.path(),
            &stub,
            1,
            false,
            AppLanguage::Tr,
        );
        Arc::get_mut(&mut queue)
            .unwrap()
            .configure_countdown(3, Duration::from_millis(2));
        let dir = work.path().join("custom");
        let opts = DownloadOptions {
            output_dir: dir.to_string_lossy().into_owned(),
            ..Default::default()
        };
        for action in [
            PostQueueAction::OpenFolder,
            PostQueueAction::QuitApp,
            PostQueueAction::SleepSystem,
        ] {
            let mut rx = queue.subscribe_broadcast();
            queue
                .import_batch_text("https://example.org/video", Some(opts.clone()))
                .unwrap();
            queue.set_post_queue_action(action).unwrap();
            assert_eq!(queue.snapshot().unwrap().post_queue_action, action);
            queue.start().await.unwrap();
            queue.wait_until_idle().await;
            assert_eq!(queue.sleep_inhibitor.active_count(), 0);
            assert_eq!(
                queue.snapshot().unwrap().post_queue_action,
                PostQueueAction::None
            );
            if action != PostQueueAction::OpenFolder {
                assert_eq!(countdown_events(&mut rx).await, [3, 2, 1, 0]);
                assert!(!queue.snapshot().unwrap().post_queue_countdown.active);
            }
        }
        assert_eq!(*sink.folders.lock().unwrap(), [dir]);
        assert_eq!(
            *sink.actions.lock().unwrap(),
            [PostQueueAction::QuitApp, PostQueueAction::SleepSystem]
        );
        let notifications = sink.notifications.lock().unwrap();
        assert_eq!(notifications.len(), 2);
        assert!(notifications[1].1.contains("3 saniye"));
    }

    #[tokio::test]
    async fn countdown_cancels_on_replacement_restart_shutdown_and_other_work() {
        let work = tempdir().unwrap();
        let (mut queue, sink, _) = create_test_queue(
            Database::open_in_memory().unwrap(),
            work.path(),
            Path::new("stub"),
            1,
            false,
            AppLanguage::En,
        );
        let busy = Arc::new(AtomicBool::new(false));
        let flag = busy.clone();
        let mgr = Arc::get_mut(&mut queue).unwrap();
        mgr.configure_countdown(2, Duration::from_millis(2));
        mgr.has_other_active_work = Arc::new(move || flag.load(Ordering::Acquire));
        let mut rx = queue.subscribe_broadcast();
        for case in 0..7 {
            queue
                .set_post_queue_action(PostQueueAction::SleepSystem)
                .unwrap();
            queue.on_queue_finished(&AppSettings::default(), None);
            assert!(queue.snapshot().unwrap().post_queue_countdown.active);
            let mut download = None;
            match case {
                0 => assert!(queue.cancel_post_queue_action()),
                1 => {
                    queue.set_post_queue_action(PostQueueAction::None).unwrap();
                }
                2 => {
                    queue
                        .set_post_queue_action(PostQueueAction::QuitApp)
                        .unwrap();
                }
                3 => {
                    queue.start().await.unwrap();
                    assert!(queue.snapshot().unwrap().post_queue_countdown.active);
                    queue.cancel_countdown();
                }
                4 => queue.cancel_all_nonblocking(),
                5 => download = Some(queue.active_downloads.register("single".into()).unwrap()),
                _ => busy.store(true, Ordering::Release),
            }
            assert_eq!(countdown_events(&mut rx).await, [2, 0]);
            let snapshot = queue.snapshot().unwrap();
            assert_eq!(
                snapshot.post_queue_countdown.waiting,
                matches!(case, 3 | 5 | 6)
            );
            if snapshot.post_queue_countdown.waiting {
                assert_eq!(snapshot.post_queue_action, PostQueueAction::SleepSystem);
                queue.cancel_post_queue_action();
                rx = queue.subscribe_broadcast();
            }
            drop(download);
            assert!(!snapshot.post_queue_countdown.active);
        }
        assert!(sink.actions.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn waiting_restarts_full_countdown_after_each_interruption() {
        use PostQueueAction::{QuitApp, SleepSystem};
        let work = tempdir().unwrap();
        let (mut queue, sink, _) = create_test_queue(
            Database::open_in_memory().unwrap(),
            work.path(),
            Path::new("stub"),
            1,
            false,
            AppLanguage::En,
        );
        Arc::get_mut(&mut queue)
            .unwrap()
            .configure_countdown(3, Duration::from_millis(3));
        let mut rx = queue.subscribe_broadcast();
        let download = queue.active_downloads.register("single".into()).unwrap();
        queue.set_post_queue_action(SleepSystem).unwrap();
        queue.on_queue_finished(&AppSettings::default(), None);
        queue.start().await.unwrap();
        assert!(queue.snapshot().unwrap().post_queue_countdown.waiting);
        assert!(sink.notifications.lock().unwrap().is_empty());
        queue.set_post_queue_action(QuitApp).unwrap();
        let snap = queue.snapshot().unwrap();
        assert_eq!(snap.post_queue_action, QuitApp);
        assert_eq!(snap.post_queue_countdown.action, QuitApp);
        assert!(snap.post_queue_countdown.waiting && !snap.post_queue_countdown.active);
        assert_eq!(countdown_events(&mut rx).await, [0]);
        assert_eq!(countdown_events(&mut rx).await, [0]);
        drop(download);
        for interrupt_directly in [false, true] {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if let QueueEvent::PostQueueCountdown { countdown } = rx.recv().await.unwrap()
                        && countdown.remaining_seconds == 2
                    {
                        break;
                    }
                }
            })
            .await
            .unwrap();
            let download = queue.active_downloads.register("single".into()).unwrap();
            if interrupt_directly {
                queue.cancel_countdown();
            }
            assert_eq!(countdown_events(&mut rx).await, [0]);
            assert!(queue.snapshot().unwrap().post_queue_countdown.waiting);
            drop(download);
        }
        assert_eq!(countdown_events(&mut rx).await, [3, 2, 1, 0]);
        assert_eq!(*sink.actions.lock().unwrap(), [QuitApp]);
        assert_eq!(sink.notifications.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn work_detected_only_at_final_check_restarts_countdown() {
        let work = tempdir().unwrap();
        let (mut queue, sink, _) = create_test_queue(
            Database::open_in_memory().unwrap(),
            work.path(),
            Path::new("stub"),
            1,
            false,
            AppLanguage::En,
        );
        let mgr = Arc::get_mut(&mut queue).unwrap();
        mgr.configure_countdown(1, Duration::from_millis(2));
        // Initially idle, idle at the tick, then busy at the final check only.
        let checks = std::sync::atomic::AtomicUsize::new(0);
        mgr.has_other_active_work = Arc::new(move || checks.fetch_add(1, Ordering::Relaxed) == 2);
        let mut rx = queue.subscribe_broadcast();
        queue
            .set_post_queue_action(PostQueueAction::QuitApp)
            .unwrap();
        queue.on_queue_finished(&AppSettings::default(), None);
        assert_eq!(countdown_events(&mut rx).await, [1, 0]);
        assert!(queue.snapshot().unwrap().post_queue_countdown.waiting);
        assert!(sink.actions.lock().unwrap().is_empty());
        assert_eq!(countdown_events(&mut rx).await, [1, 0]);
        assert_eq!(*sink.actions.lock().unwrap(), [PostQueueAction::QuitApp]);
    }

    #[tokio::test]
    async fn waiting_cancellation_replacement_and_real_restart() {
        let work = tempdir().unwrap();
        let stub = crate::process::fixtures::media_stub(work.path(), "empty", &[]);
        let (mut queue, sink, _) = create_test_queue(
            Database::open_in_memory().unwrap(),
            work.path(),
            &stub,
            1,
            false,
            AppLanguage::En,
        );
        Arc::get_mut(&mut queue)
            .unwrap()
            .configure_countdown(2, Duration::from_millis(2));
        let download = queue.active_downloads.register("single".into()).unwrap();
        for case in 0..5 {
            queue
                .set_post_queue_action(PostQueueAction::SleepSystem)
                .unwrap();
            queue.on_queue_finished(&AppSettings::default(), None);
            assert!(queue.snapshot().unwrap().post_queue_countdown.waiting);
            match case {
                0 => assert!(queue.cancel_post_queue_action()),
                1 => {
                    queue.set_post_queue_action(PostQueueAction::None).unwrap();
                }
                2 => queue.cancel_all_nonblocking(),
                3 => {
                    queue
                        .set_post_queue_action(PostQueueAction::OpenFolder)
                        .unwrap();
                }
                _ => {
                    queue
                        .import_batch_text("https://example.org/video", None)
                        .unwrap();
                    queue.start().await.unwrap();
                }
            }
            let snap = queue.snapshot().unwrap();
            assert_eq!(
                snap.post_queue_countdown,
                PostQueueCountdownStatus::default()
            );
            assert_eq!(
                snap.post_queue_action,
                match case {
                    3 => PostQueueAction::OpenFolder,
                    4 => PostQueueAction::SleepSystem,
                    _ => PostQueueAction::None,
                }
            );
        }
        assert!(sink.folders.lock().unwrap().is_empty());
        queue.wait_until_idle().await;
        assert!(queue.snapshot().unwrap().post_queue_countdown.waiting);
        let mut rx = queue.subscribe_broadcast();
        drop(download);
        let event = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let QueueEvent::PostQueueCountdown { countdown } = rx.recv().await.unwrap() {
                    break countdown;
                }
            }
        })
        .await
        .unwrap();
        assert!(event.active);
        queue
            .import_batch_text("https://example.org/second", None)
            .unwrap();
        queue.start().await.unwrap();
        assert_eq!(
            queue.snapshot().unwrap().post_queue_action,
            PostQueueAction::SleepSystem
        );
        assert!(!queue.snapshot().unwrap().post_queue_countdown.active);
        let mut rx = queue.subscribe_broadcast();
        queue.wait_until_idle().await;
        assert_eq!(countdown_events(&mut rx).await, [2, 1, 0]);
        assert_eq!(
            *sink.actions.lock().unwrap(),
            [PostQueueAction::SleepSystem]
        );
    }

    #[test]
    fn default_queue_options_inherit_advanced_settings() {
        let settings = AppSettings {
            use_download_archive: true,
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
        assert!(options.use_download_archive && options.custom_format.is_none());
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
        let (fresh, _, _) = create_test_queue(
            Database::open_in_memory().unwrap(),
            work.path(),
            Path::new("stub"),
            2,
            false,
            AppLanguage::En,
        );
        let imported = fresh.import_batch_file(&path, None).unwrap();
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
    async fn partial_success_is_done_with_warning_counts_in_events_and_snapshots() {
        let work = tempdir().unwrap();
        let lines = work.path().join("partial.txt");
        fs::write(
            &lines,
            "[download] old.mp4 has already been downloaded\nRPM_DONE:{\"filepath\":\"old.mp4\"}\n",
        )
        .unwrap();
        let stub = crate::process::fixtures::media_stub(work.path(), "partial", &[&lines]);
        let (queue, _, _) = create_test_queue(
            Database::open_in_memory().unwrap(),
            work.path(),
            &stub,
            1,
            false,
            AppLanguage::En,
        );
        let item = queue
            .add_item(QueueAddRequest {
                url: "https://example.org/list".into(),
                title: None,
                options: None,
            })
            .unwrap();
        let mut events = queue.subscribe_broadcast();
        queue.start().await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), queue.wait_until_idle())
            .await
            .unwrap();
        let done = &queue.snapshot().unwrap().items[0];
        assert_eq!(done.status, QueueItemStatus::Done);
        assert_eq!((done.failed_count, done.existing_file_count), (2, 1));
        let mut saw_done = false;
        while let Ok(event) = events.try_recv() {
            if let QueueEvent::ItemStatusChanged {
                status: QueueItemStatus::Done,
                failed_count,
                existing_file_count,
                ..
            } = event
            {
                assert_eq!((failed_count, existing_file_count), (2, 1));
                saw_done = true;
            }
        }
        assert!(saw_done);
        let reset = queue.retry_item(&item.id).unwrap();
        assert_eq!((reset.failed_count, reset.existing_file_count), (0, 0));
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
        let stub = crate::process::fixtures::media_stub(work.path(), "tree", &[&media, &pid_file]);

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
        assert_eq!(queue.sleep_inhibitor.active_count(), 0);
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

        let stub = crate::process::fixtures::media_stub(
            work.path(),
            "stop",
            &[&media, &started_marker, &fail_flag],
        );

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

        queue
            .set_post_queue_action(PostQueueAction::SleepSystem)
            .unwrap();
        queue.start().await.expect("start sleepy");
        let wait_started = tokio::time::Instant::now() + Duration::from_secs(10);
        while !started_marker.is_file() && tokio::time::Instant::now() < wait_started {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert!(
            started_marker.is_file(),
            "sleepy download must have started"
        );

        assert_eq!(queue.sleep_inhibitor.active_count(), 1);
        let requeued = tokio::time::timeout(Duration::from_secs(10), queue.stop())
            .await
            .expect("stop() timed out")
            .expect("stop queue");
        assert_eq!(requeued, 1);
        assert_eq!(queue.sleep_inhibitor.active_count(), 0);
        assert_eq!(
            queue.snapshot().unwrap().post_queue_action,
            PostQueueAction::SleepSystem
        );
        assert!(queue.cancel_post_queue_action());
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

        let stub = crate::process::fixtures::media_stub(work.path(), "tree", &[&media, &pid_file]);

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

    #[test]
    fn snapshots_overlay_only_running_downloads_and_keep_stored_progress() {
        let work = tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let a = db
            .insert_queue_item("a", "", "{}", "downloading", 0)
            .unwrap();
        let b = db.insert_queue_item("b", "", "{}", "queued", 1).unwrap();
        let (queue, _, _) = create_test_queue(
            db.clone(),
            work.path(),
            &work.path().join("unused"),
            1,
            false,
            AppLanguage::En,
        );
        assert!(db.update_queue_item_progress(&a.id, 12.).unwrap());
        assert!(!db.update_queue_item_progress(&b.id, 15.).unwrap());
        {
            let mut state = queue.runtime.lock().unwrap();
            state.running = true;
            state.run_progress.insert(a.id, 42.);
            state.run_progress.insert(b.id, 88.);
        }
        let items = queue.list_items().unwrap();
        assert_eq!((items[0].progress_pct, items[1].progress_pct), (42., 0.));
        queue.runtime.lock().unwrap().running = false;
        assert_eq!(queue.list_items().unwrap()[0].progress_pct, 12.);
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

        let stub =
            crate::process::fixtures::media_stub(work.path(), "clear", &[&media, &hold_started]);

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

    fn flaky_queue(work: &Path) -> (Arc<QueueManager>, Arc<RecordingOsSink>, PathBuf) {
        let done = work.join("done.txt");
        fs::write(
            &done,
            "RPM_DONE:{\"title\":\"ok\",\"filepath\":\"a.mp4\"}\n",
        )
        .unwrap();
        let calls = work.join("calls.txt");
        let stub = crate::process::fixtures::media_stub(work, "flaky", &[&done, &calls]);
        let (queue, sink, _) = create_test_queue(
            Database::open_in_memory().unwrap(),
            work,
            &stub,
            1,
            true,
            AppLanguage::En,
        );
        (queue, sink, calls)
    }

    fn add_url(queue: &QueueManager, name: &str) -> String {
        queue
            .add_item(QueueAddRequest {
                url: format!("https://example.org/{name}"),
                title: None,
                options: None,
            })
            .unwrap()
            .id
    }

    fn automatic(queue: &QueueManager, folder: &str) -> String {
        let url = format!("https://example.org/{folder}");
        let mut options = default_options_from_settings(&queue.read_settings().unwrap(), &url);
        options.output_dir = queue.data_dir.join(folder).to_string_lossy().into_owned();
        queue
            .add_item_with_origin(
                QueueAddRequest {
                    url,
                    title: None,
                    options: Some(options),
                },
                true,
            )
            .unwrap()
            .id
    }

    async fn deliver_automatic(queue: &Arc<QueueManager>, folder: &str) -> String {
        let mut ids = Vec::new();
        assert!(
            queue
                .add_unattended(|| {
                    ids.push(automatic(queue, folder));
                    Ok(ids.clone())
                })
                .await
                .unwrap()
        );
        ids.pop().unwrap()
    }

    #[tokio::test]
    async fn space_only_holds_automatic_items_and_does_not_block_completion() {
        let work = tempdir().unwrap();
        let (queue, sink, _) = flaky_queue(work.path());
        queue.settings.write().unwrap().notify_on_complete = false;
        queue.set_free_space(|path| {
            Some(if path.ends_with("full") {
                (10 << 30) - 1
            } else {
                10 << 30
            })
        });
        let held = deliver_automatic(&queue, "full").await;
        assert!(!queue.is_running());
        assert!(!queue.db.has_parked_queue_items(&[], false).unwrap());
        let mut events = queue.subscribe_broadcast();
        assert!(queue.resume_unattended().await.unwrap());
        assert!(events.try_recv().is_err());
        queue
            .set_post_queue_action(PostQueueAction::OpenFolder)
            .unwrap();
        queue
            .add_unattended(|| Ok(vec![add_url(&queue, "manual"), automatic(&queue, "room")]))
            .await
            .unwrap();
        finish(&queue).await;
        let snap = queue.snapshot().unwrap();
        assert_eq!(snap.waiting_for_space, [held.as_str()]);
        assert_eq!((snap.summary.queued, snap.summary.done), (1, 2));
        assert_eq!(
            sink.folders.lock().unwrap().as_slice(),
            &[work.path().join("room")]
        );
        assert_eq!(sink.notifications.lock().unwrap().len(), 1);
        let mut progress = Vec::new();
        while let Ok(event) = events.try_recv() {
            match event {
                QueueEvent::QueueStarted { queued_count, .. } => assert_eq!(queued_count, 2),
                QueueEvent::ItemStatusChanged {
                    status: QueueItemStatus::Done,
                    overall_progress_pct,
                    ..
                } => progress.push(overall_progress_pct),
                _ => {}
            }
        }
        assert_eq!(progress, [50., 100.]);
        queue.set_free_space(|_| Some(10 << 30));
        queue.check_free_space().await.unwrap();
        finish(&queue).await;
        assert_eq!(queue.summary().unwrap().done, 3);
        assert!(queue.snapshot().unwrap().waiting_for_space.is_empty());
    }

    #[tokio::test]
    async fn space_events_and_notifications_follow_episodes_without_starting_runs() {
        let work = tempdir().unwrap();
        let (queue, sink, calls) = flaky_queue(work.path());
        queue.settings.write().unwrap().notify_on_complete = false;
        queue.set_free_space(|_| Some(0));
        let mut events = queue.subscribe_broadcast();
        let a = deliver_automatic(&queue, "first").await;
        let b = deliver_automatic(&queue, "second").await;
        queue.check_free_space().await.unwrap();
        assert_eq!(sink.notifications.lock().unwrap().len(), 1);
        queue.cancel_item(&a).unwrap();
        assert_eq!(queue.snapshot().unwrap().waiting_for_space, [b.as_str()]);
        queue.remove_item(&b).await.unwrap();
        assert!(queue.snapshot().unwrap().waiting_for_space.is_empty());
        deliver_automatic(&queue, "third").await;
        queue.clear(false).await.unwrap();
        assert_eq!(sink.notifications.lock().unwrap().len(), 2);
        assert!(!queue.is_running() && !calls.exists());
        let mut sizes = Vec::new();
        while let Ok(event) = events.try_recv() {
            match event {
                QueueEvent::WaitingForSpace { item_ids } => sizes.push(item_ids.len()),
                QueueEvent::QueueStarted { .. } | QueueEvent::QueueCompleted { .. } => {
                    panic!("unexpected run")
                }
                _ => {}
            }
        }
        assert_eq!(sizes, [1, 2, 1, 0, 1, 0]);
    }

    #[tokio::test]
    async fn space_overrides_and_retries_clear_only_the_requested_flags() {
        let work = tempdir().unwrap();
        let (queue, _, _) = flaky_queue(work.path());
        queue.set_free_space(|_| Some(0));
        let a = deliver_automatic(&queue, "a").await;
        let b = deliver_automatic(&queue, "b").await;
        assert!(!queue.release_item(&a).await.unwrap());
        finish(&queue).await;
        assert_eq!(queue.db.get_queue_item(&a).unwrap().unwrap().status, "done");
        assert_eq!(queue.snapshot().unwrap().waiting_for_space, [b.as_str()]);
        let c = deliver_automatic(&queue, "c").await;
        queue.cancel_item(&c).unwrap();
        assert_eq!(queue.retry_failed().unwrap(), 1);
        queue.retry_item(&b).unwrap();
        assert!(queue.db.automatic_queue_folders().unwrap().is_empty());
        assert!(queue.snapshot().unwrap().waiting_for_space.is_empty());
        queue.clear(false).await.unwrap();
        deliver_automatic(&queue, "d").await;
        queue.start().await.unwrap();
        finish(&queue).await;
        assert_eq!(queue.summary().unwrap().done, 1);
    }

    #[tokio::test]
    async fn space_timer_respects_stop_parked_work_and_schedule() {
        for scenario in ["stop", "idle-stop", "parked", "schedule"] {
            let work = tempdir().unwrap();
            let (queue, _, _) = flaky_queue(work.path());
            queue.set_free_space(|_| Some(0));
            let held = deliver_automatic(&queue, "held").await;
            match scenario {
                "idle-stop" => {
                    queue.stop().await.unwrap();
                }
                "stop" => {
                    queue
                        .add_unattended(|| Ok(vec![add_url(&queue, "always-flaky")]))
                        .await
                        .unwrap();
                    queue.stop().await.unwrap();
                }
                "parked" => {
                    add_url(&queue, "parked");
                }
                _ => {
                    queue.on_schedule_triggered("test".into()).await;
                    assert!(!queue.is_running());
                    assert_eq!(queue.snapshot().unwrap().waiting_for_space, [held.as_str()]);
                    let later = chrono::Utc::now() + chrono::Duration::hours(1);
                    queue
                        .schedule_at_utc(later, "later".into(), "later".into())
                        .unwrap();
                }
            }
            queue.set_free_space(|_| Some(u64::MAX));
            queue.check_free_space().await.unwrap();
            assert!(!queue.is_running());
            assert_eq!(
                queue.db.get_queue_item(&held).unwrap().unwrap().status,
                "queued"
            );
            assert!(queue.release_item(&held).await.unwrap());
            assert!(!queue.is_running());
            queue.cancel_schedule();
        }
    }

    #[tokio::test]
    async fn space_timer_cannot_bypass_a_schedule_on_an_initially_empty_queue() {
        let work = tempdir().unwrap();
        let (queue, _, _) = flaky_queue(work.path());
        queue.set_free_space(|_| Some(0));
        let later = chrono::Utc::now() + chrono::Duration::hours(1);
        queue
            .schedule_at_utc(later, "later".into(), "later".into())
            .unwrap();
        assert!(
            !queue
                .add_unattended(|| Ok(vec![automatic(&queue, "full")]))
                .await
                .unwrap()
        );
        assert_eq!(queue.snapshot().unwrap().waiting_for_space.len(), 1);
        queue.settings.write().unwrap().min_free_space_gb = 0;
        queue.check_free_space().await.unwrap();
        assert!(!queue.is_running());
        assert!(queue.cancel_schedule());
        queue.check_free_space().await.unwrap();
        finish(&queue).await;
        assert_eq!(queue.summary().unwrap().done, 1);
    }

    #[tokio::test]
    async fn space_unknown_or_disabled_never_blocks() {
        let work = tempdir().unwrap();
        let (queue, _, _) = flaky_queue(work.path());
        queue.set_free_space(|_| None);
        deliver_automatic(&queue, "unknown").await;
        finish(&queue).await;
        queue.settings.write().unwrap().min_free_space_gb = 0;
        queue.set_free_space(|_| panic!("disabled probe"));
        deliver_automatic(&queue, "disabled").await;
        finish(&queue).await;
        assert_eq!(queue.summary().unwrap().done, 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn space_wakeup_and_add_at_run_end_do_not_spin_or_lose_work() {
        use std::sync::atomic::AtomicUsize;
        let work = tempdir().unwrap();
        let (queue, _, _) = flaky_queue(work.path());
        queue.settings.write().unwrap().max_concurrent_downloads = 2;
        let probes = Arc::new(AtomicUsize::new(0));
        for i in 0..12 {
            let count = Arc::clone(&probes);
            queue.set_free_space(move |_| {
                count.fetch_add(1, Ordering::Relaxed);
                Some(0)
            });
            let held = deliver_automatic(&queue, "held").await;
            let mut events = queue.subscribe_broadcast();
            queue
                .add_unattended(|| Ok(vec![add_url(&queue, "always-flaky")]))
                .await
                .unwrap();
            wait_for_retry(&mut events).await;
            assert!(queue.is_running());
            match i % 3 {
                0 => {
                    queue.set_free_space(|_| Some(u64::MAX));
                    queue.check_free_space().await.unwrap();
                }
                1 => {
                    queue.start().await.unwrap();
                }
                _ => {
                    assert!(!queue.release_item(&held).await.unwrap());
                }
            }
            // The other worker is waiting on a long retry. A wake must dispatch immediately.
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let QueueEvent::ItemStatusChanged {
                        item_id,
                        status: QueueItemStatus::Done,
                        ..
                    } = events.recv().await.unwrap()
                        && item_id == held
                    {
                        break;
                    }
                }
            })
            .await
            .unwrap();
            let retry = queue
                .list_items()
                .unwrap()
                .into_iter()
                .find(|item| item.retry_at.is_some())
                .unwrap();
            queue.cancel_item(&retry.id).unwrap();
            let last = deliver_automatic(&queue, "late").await;
            finish(&queue).await;
            assert_eq!(
                queue.db.get_queue_item(&last).unwrap().unwrap().status,
                if i % 3 == 0 { "done" } else { "queued" }
            );
            assert!(probes.swap(0, Ordering::Relaxed) < 40);
            queue.clear(false).await.unwrap();
        }
    }

    async fn wait_for_retry(events: &mut broadcast::Receiver<QueueEvent>) -> (u32, i64) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let QueueEvent::ItemRetryScheduled {
                    retry_count,
                    retry_at,
                    ..
                } = events.recv().await.unwrap()
                {
                    return (retry_count, retry_at);
                }
            }
        })
        .await
        .unwrap()
    }

    async fn finish(queue: &QueueManager) {
        tokio::time::timeout(Duration::from_secs(10), queue.wait_until_idle())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn unattended_downloads_serialize_with_stop_in_both_orders() {
        let work = tempdir().unwrap();
        let (queue, _, _) = flaky_queue(work.path());
        add_url(&queue, "first");
        queue.start().await.unwrap();
        // On this single-thread runtime the dispatcher cannot claim work before stop.
        let (added, stopped) = tokio::join!(biased;
            queue.add_unattended(|| Ok(vec![add_url(&queue, "during")])),
            queue.stop(),
        );
        assert!(added.unwrap());
        stopped.unwrap();
        assert!(!queue.is_running());
        assert_eq!(queue.summary().unwrap().queued, 2);
        assert!(!queue.resume_unattended().await.unwrap());

        queue.start().await.unwrap();
        let (stopped, added) = tokio::join!(biased;
            queue.stop(),
            queue.add_unattended(|| {
                assert!(!queue.is_running());
                Ok(vec![add_url(&queue, "after")])
            }),
        );
        stopped.unwrap();
        assert!(!added.unwrap());
        assert!(!queue.is_running());
        assert_eq!(queue.summary().unwrap().queued, 3);
    }

    #[tokio::test]
    async fn unattended_downloads_start_together_on_an_empty_queue() {
        let work = tempdir().unwrap();
        let (queue, _, _) = flaky_queue(work.path());
        let guard = queue.lifecycle_lock.lock().await;
        let (first, second, ()) = tokio::join!(biased;
            queue.add_unattended(|| Ok(vec![add_url(&queue, "one")])),
            queue.add_unattended(|| Ok(vec![add_url(&queue, "two")])),
            async {
                assert!(queue.list_items().unwrap().is_empty());
                drop(guard);
            },
        );
        assert!(first.unwrap() && second.unwrap());
        finish(&queue).await;
        let items = queue.list_items().unwrap();
        assert_eq!(items.len(), 2);
        assert!(
            items
                .iter()
                .all(|item| item.status == QueueItemStatus::Done)
        );
    }

    #[tokio::test]
    async fn unattended_downloads_recheck_parked_items_and_schedule_after_draining() {
        for schedule in [false, true] {
            let work = tempdir().unwrap();
            let (queue, _, _) = flaky_queue(work.path());
            if schedule {
                add_url(&queue, "interrupted");
                queue.db.mark_queue_started(true).unwrap();
            }
            // Hold a run between the final DB check and RunExitGuard::drop.
            queue.runtime.lock().unwrap().running = true;
            queue.running_flag.store(true, Ordering::Release);
            queue.running_watch_tx.send_replace(true);
            let (started, ()) = tokio::join!(biased;
                queue.add_unattended(|| Ok(vec![add_url(&queue, "new")])),
                async {
                    assert!(queue.lifecycle_lock.try_lock().is_err());
                    assert_eq!(queue.running_watch_tx.receiver_count(), 1);
                    if schedule {
                        let later = chrono::Utc::now() + chrono::Duration::hours(1);
                        queue.schedule_at_utc(later, "later".into(), "later".into()).unwrap();
                    } else {
                        add_url(&queue, "parked");
                    }
                    queue.runtime.lock().unwrap().running = false;
                    queue.running_flag.store(false, Ordering::Release);
                    queue.running_watch_tx.send_replace(false);
                },
            );
            assert!(!started.unwrap());
            assert!(!queue.is_running());
            assert_eq!(queue.summary().unwrap().queued, 2);
            assert_eq!(queue.cancel_schedule(), schedule);
        }
    }

    #[tokio::test]
    async fn unattended_start_waits_for_stop_and_excludes_only_its_own_items() {
        let work = tempdir().unwrap();
        let (queue, _, _) = flaky_queue(work.path());
        let left = add_url(&queue, "always-flaky");
        let mut events = queue.subscribe_broadcast();
        queue.start().await.unwrap();
        wait_for_retry(&mut events).await;
        let (stopped, started) = tokio::join!(biased;
            queue.stop(),
            queue.resume_unattended(),
        );
        stopped.unwrap();
        assert!(!started.unwrap());
        assert!(!queue.is_running());
        queue.join_running_queue();
        let mut added = Vec::new();
        let started = queue
            .add_unattended(|| {
                added.push(add_url(&queue, "steady"));
                Ok(added.clone())
            })
            .await
            .unwrap();
        assert!(!started);
        assert!(
            queue
                .db
                .get_queue_item(&left)
                .unwrap()
                .unwrap()
                .retry_at
                .is_some()
        );
        queue.db.mark_queue_started(true).unwrap();
        let later = chrono::Utc::now() + chrono::Duration::hours(1);
        queue
            .schedule_at_utc(later, "later".into(), "later".into())
            .unwrap();
        assert!(!queue.add_unattended(|| Ok(added.clone())).await.unwrap());
        queue.remove_item(&left).await.unwrap();
        assert!(queue.add_unattended(|| Ok(added.clone())).await.unwrap());
        finish(&queue).await;
        queue.cancel_schedule();
        assert_eq!(
            queue.db.get_queue_item(&added[0]).unwrap().unwrap().status,
            "done"
        );
    }

    #[tokio::test]
    async fn retry_ignores_removal_and_pending_cancel_has_the_last_event() {
        let work = tempdir().unwrap();
        let (queue, _, _) = flaky_queue(work.path());
        let err = AppError::Process("HTTP Error 503".into());
        let id = add_url(&queue, "removed");
        let record = queue.db.claim_next_queued_item(&[]).unwrap().unwrap();
        queue.remove_item(&id).await.unwrap();
        let mut events = queue.subscribe_broadcast();
        assert!(queue.schedule_retry(&record, &err));
        assert!(!queue.runtime.lock().unwrap().run_progress.contains_key(&id));
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));

        let id = add_url(&queue, "cancelled");
        let record = queue.db.claim_next_queued_item(&[]).unwrap().unwrap();
        queue
            .runtime
            .lock()
            .unwrap()
            .pending_cancellations
            .insert(id.clone());
        let mut events = queue.subscribe_broadcast();
        assert!(queue.schedule_retry(&record, &err));
        assert!(matches!(
            events.try_recv(),
            Ok(QueueEvent::ItemRetryScheduled { .. })
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(QueueEvent::ItemStatusChanged {
                status: QueueItemStatus::Cancelled,
                ..
            })
        ));
        assert_eq!(
            queue.db.get_queue_item(&id).unwrap().unwrap().status,
            "cancelled"
        );
    }

    #[tokio::test]
    async fn database_error_scheduling_a_retry_is_a_final_failure() {
        let work = tempdir().unwrap();
        let (mut queue, _, _) = flaky_queue(work.path());
        let path = work.path().join("queue.db");
        Arc::get_mut(&mut queue).unwrap().db = Database::open(&path).unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER reject_retry BEFORE UPDATE OF retry_at ON queue_items
             WHEN NEW.retry_at IS NOT NULL BEGIN SELECT RAISE(ABORT, 'retry failed'); END;",
            )
            .unwrap();
        let id = add_url(&queue, "always-flaky");
        queue.start().await.unwrap();
        finish(&queue).await;
        assert_eq!(
            queue.db.get_queue_item(&id).unwrap().unwrap().status,
            "error"
        );
        assert_eq!(queue.runtime.lock().unwrap().failed_in_run, 1);
    }

    #[tokio::test]
    async fn temporary_failures_retry_without_holding_up_other_items() {
        let work = tempdir().unwrap();
        let (mut queue, sink, calls) = flaky_queue(work.path());
        // 30 and 120 "seconds" become 0.6 and 2.4 real ones.
        Arc::get_mut(&mut queue).unwrap().retry_second = Duration::from_millis(20);
        let flaky = add_url(&queue, "flaky");
        let steady = add_url(&queue, "steady");
        queue
            .set_post_queue_action(PostQueueAction::OpenFolder)
            .unwrap();
        let mut events = queue.subscribe_broadcast();
        queue.start().await.unwrap();

        assert_eq!(wait_for_retry(&mut events).await.0, 1);
        let waiting = queue.db.get_queue_item(&flaky).unwrap().unwrap();
        assert_eq!(waiting.status, "queued");
        assert!(waiting.error_msg.unwrap().contains("HTTP Error 503"));

        assert_eq!(wait_for_retry(&mut events).await.0, 2);
        let item = queue.db.get_queue_item(&steady).unwrap().unwrap();
        assert_eq!(item.status, "done", "the next item ran during the wait");
        assert!(queue.is_running());
        assert!(sink.folders.lock().unwrap().is_empty());
        assert!(sink.notifications.lock().unwrap().is_empty());

        finish(&queue).await;
        let item = queue.db.get_queue_item(&flaky).unwrap().unwrap();
        assert_eq!((item.status.as_str(), item.retry_count), ("done", 0));
        assert_eq!((item.retry_at, item.error_msg), (None, None));
        assert_eq!(fs::read_to_string(&calls).unwrap(), "xxx");
        assert_eq!(sink.folders.lock().unwrap().len(), 1);
        let notes = sink.notifications.lock().unwrap();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].1.contains('2'), "{}", notes[0].1);
    }

    #[tokio::test]
    async fn retries_end_in_an_error_or_are_skipped_when_disabled() {
        let work = tempdir().unwrap();
        let (mut queue, _, calls) = flaky_queue(work.path());
        Arc::get_mut(&mut queue).unwrap().retry_second = Duration::from_millis(1);
        let id = add_url(&queue, "always-flaky");
        queue.start().await.unwrap();
        finish(&queue).await;
        let item = queue.db.get_queue_item(&id).unwrap().unwrap();
        assert_eq!((item.status.as_str(), item.retry_count), ("error", 0));
        assert_eq!(fs::read_to_string(&calls).unwrap(), "xxxx");

        queue.settings.write().unwrap().auto_retry_downloads = false;
        queue.retry_item(&id).unwrap();
        queue.start().await.unwrap();
        finish(&queue).await;
        let item = queue.db.get_queue_item(&id).unwrap().unwrap();
        assert_eq!(item.status, "error");
        assert_eq!(fs::read_to_string(&calls).unwrap(), "xxxxx");
    }

    #[tokio::test]
    async fn waiting_items_react_at_once_to_the_user() {
        let work = tempdir().unwrap();
        let (queue, _, calls) = flaky_queue(work.path());
        let mut events = queue.subscribe_broadcast();

        // Stopping leaves the item queued, and starting again does not wait.
        let id = add_url(&queue, "always-flaky");
        queue.start().await.unwrap();
        let (_, retry_at) = wait_for_retry(&mut events).await;
        assert!(retry_at > chrono::Utc::now().timestamp_millis() + 20_000);
        queue.stop().await.unwrap();
        let item = queue.db.get_queue_item(&id).unwrap().unwrap();
        assert_eq!(item.status, "queued");
        queue.start().await.unwrap();
        assert_eq!(wait_for_retry(&mut events).await.0, 1);
        assert_eq!(fs::read_to_string(&calls).unwrap(), "xx");

        // Retrying by hand skips the wait and starts a new set of attempts.
        queue.retry_item(&id).unwrap();
        assert_eq!(wait_for_retry(&mut events).await.0, 1);

        // A new item is picked up during the wait.
        let steady = add_url(&queue, "steady");
        tokio::time::timeout(Duration::from_secs(10), async {
            while queue.db.get_queue_item(&steady).unwrap().unwrap().status != "done" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(queue.is_running());

        // Cancelling the last waiting item ends the run.
        assert!(queue.cancel_item(&id).unwrap());
        finish(&queue).await;
        let item = queue.db.get_queue_item(&id).unwrap().unwrap();
        assert_eq!((item.status.as_str(), item.retry_at), ("cancelled", None));

        // Only the user's stop leaves the items waiting for the user. Quitting does not.
        let left = add_url(&queue, "always-flaky-3");
        assert!(!queue.resume_unattended().await.unwrap());
        for quit in [true, false] {
            queue.start().await.unwrap();
            wait_for_retry(&mut events).await;
            let during = add_url(&queue, "always-flaky-4");
            wait_for_retry(&mut events).await;
            assert!(queue.resume_unattended().await.unwrap());
            if quit {
                queue.cancel_all_nonblocking();
                finish(&queue).await;
            } else {
                queue.stop().await.unwrap();
            }
            assert!(queue.db.has_queued_items(&[]).unwrap());
            assert_eq!(queue.db.has_parked_queue_items(&[], false).unwrap(), !quit);
            queue.remove_item(&during).await.unwrap();
        }
        // An interrupted queue still keeps to a start time that the user has set.
        queue.db.mark_queue_started(true).unwrap();
        assert!(!queue.db.has_parked_queue_items(&[], false).unwrap());
        let later = chrono::Utc::now() + chrono::Duration::hours(1);
        queue
            .schedule_at_utc(later, "later".into(), "later".into())
            .unwrap();
        assert!(!queue.resume_unattended().await.unwrap());
        queue.cancel_schedule();
        queue.remove_item(&left).await.unwrap();
        assert!(queue.resume_unattended().await.unwrap());

        // Removing the last waiting item ends the run too.
        let removed = add_url(&queue, "always-flaky-2");
        queue.start().await.unwrap();
        wait_for_retry(&mut events).await;
        assert!(queue.remove_item(&removed).await.unwrap());
        finish(&queue).await;
    }
}
