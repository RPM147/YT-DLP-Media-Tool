use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use chrono::{SecondsFormat, Utc};
use tauri::ipc::Channel;
use tokio::sync::{Notify, broadcast, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::storage::AppSettings;
use crate::storage::db::{Database, TranscriptJobRecord, TranscriptQueueRecord};
use crate::tools::ToolSearchConfig;
use crate::transcripts::models::{
    TranscriptEvent, TranscriptQueueAddRequest, TranscriptQueueItem, TranscriptQueueSnapshot,
    TranscriptQueueStatus, TranscriptQueueSummary, TranscriptReport, TranscriptRequest,
};
use crate::transcripts::service::{
    CliYtDlpTranscriptAdapter, SleeperFn, TranscriptService, TranscriptServiceHooks,
    TranscriptYtDlpAdapter, default_sleeper, validate_transcript_request,
};
use crate::tray::{
    OsIntegrationSink, format_transcript_completion_notification,
    format_transcript_queue_notification,
};
use crate::ytdlp::ResolvedYtDlpRuntime;

const TRANSCRIPT_EVENT_CHANNEL_CAPACITY: usize = 512;
const RECENT_JOBS_SNAPSHOT_LIMIT: u32 = 50;

pub type AdapterFactoryFn =
    Arc<dyn Fn() -> AppResult<Arc<dyn TranscriptYtDlpAdapter>> + Send + Sync>;

struct ActiveRunGuard {
    job_id: String,
    runs: Arc<Mutex<HashMap<String, CancellationToken>>>,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.runs.lock() {
            map.remove(&self.job_id);
        }
    }
}

#[derive(Default)]
struct TranscriptQueueRuntime {
    running: bool,
    accepting_work: bool,
    run_cancel: Option<CancellationToken>,
    active_item_id: Option<String>,
    active_item_token: Option<CancellationToken>,
    active_worker_done: Option<watch::Receiver<bool>>,
    explicitly_cancelled: HashSet<String>,
    pending_cancellations: HashSet<String>,
    removed_ids: HashSet<String>,
    completed_in_run: usize,
    failed_in_run: usize,
    cancelled_in_run: usize,
    requeued_on_stop: usize,
}

/// Persistent SQLite-backed sequential multi-URL transcript queue and standalone transcript runner.
/// Completely independent from the parallel media download queue (`crate::queue::QueueManager`).
pub struct TranscriptQueueManager {
    db: Database,
    settings: Arc<RwLock<AppSettings>>,
    os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>>,
    adapter_factory: AdapterFactoryFn,
    sleeper: SleeperFn,
    events_tx: broadcast::Sender<TranscriptEvent>,
    runtime: Arc<Mutex<TranscriptQueueRuntime>>,
    running_flag: Arc<AtomicBool>,
    work_notify: Arc<Notify>,
    running_watch_tx: watch::Sender<bool>,
    lifecycle_lock: tokio::sync::Mutex<()>,
    active_single_runs: Arc<Mutex<HashMap<String, CancellationToken>>>,
}

impl TranscriptQueueManager {
    pub fn new(
        db: Database,
        settings: Arc<RwLock<AppSettings>>,
        managed_bin_dir: PathBuf,
        os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>>,
    ) -> Arc<Self> {
        let settings_for_factory = Arc::clone(&settings);
        let factory: AdapterFactoryFn = Arc::new(move || {
            let custom_paths = settings_for_factory
                .read()
                .map(|s| s.custom_tool_path_map())
                .unwrap_or_default();
            let config = ToolSearchConfig::from_runtime(managed_bin_dir.clone(), custom_paths);
            let runtime = ResolvedYtDlpRuntime::discover(&config)?;
            Ok(Arc::new(CliYtDlpTranscriptAdapter::new(runtime)))
        });

        Self::with_adapter_factory(db, settings, os_sink, factory, default_sleeper())
    }

    pub fn with_adapter_factory(
        db: Database,
        settings: Arc<RwLock<AppSettings>>,
        os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>>,
        adapter_factory: AdapterFactoryFn,
        sleeper: SleeperFn,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(TRANSCRIPT_EVENT_CHANNEL_CAPACITY);
        let (running_watch_tx, _) = watch::channel(false);

        Arc::new(Self {
            db,
            settings,
            os_sink,
            adapter_factory,
            sleeper,
            events_tx,
            runtime: Arc::new(Mutex::new(TranscriptQueueRuntime::default())),
            running_flag: Arc::new(AtomicBool::new(false)),
            work_notify: Arc::new(Notify::new()),
            running_watch_tx,
            lifecycle_lock: tokio::sync::Mutex::new(()),
            active_single_runs: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn is_running(&self) -> bool {
        self.running_flag.load(Ordering::Acquire)
    }

    pub fn subscribe_broadcast(&self) -> broadcast::Receiver<TranscriptEvent> {
        self.events_tx.subscribe()
    }

    fn emit(&self, event: TranscriptEvent) {
        let _ = self.events_tx.send(event);
    }

    fn current_settings(&self) -> AppSettings {
        self.settings
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn current_os_sink(&self) -> Arc<dyn OsIntegrationSink> {
        self.os_sink
            .read()
            .map(|guard| Arc::clone(&guard))
            .unwrap_or_else(|_| Arc::new(crate::tray::NoopOsSink))
    }

    fn hydrate_record(&self, record: TranscriptQueueRecord) -> TranscriptQueueItem {
        let settings = self.current_settings();
        let request = serde_json::from_str::<TranscriptRequest>(&record.request_json)
            .unwrap_or_else(|_| TranscriptRequest::from_settings(record.url.clone(), &settings));

        TranscriptQueueItem {
            id: record.id,
            url: record.url,
            request,
            status: TranscriptQueueStatus::from_db_str(&record.status),
            error_msg: record.error_msg,
            sort_order: record.sort_order,
            created_at: record.created_at,
            updated_at: record.updated_at,
        }
    }

    fn prepare_request(
        &self,
        url: &str,
        raw: Option<TranscriptRequest>,
    ) -> AppResult<TranscriptRequest> {
        let settings = self.current_settings();
        let mut req = match raw {
            Some(mut custom) => {
                if custom.url.trim().is_empty() {
                    custom.url = url.trim().to_string();
                }
                if custom.output_dir.trim().is_empty() {
                    custom.output_dir = settings.transcript_output_path.clone();
                }
                custom
            }
            None => TranscriptRequest::from_settings(url.trim(), &settings),
        };
        req.url = req.url.trim().to_string();
        req.output_dir = req.output_dir.trim().to_string();
        validate_transcript_request(&req)
    }

    pub fn list_items(&self) -> AppResult<Vec<TranscriptQueueItem>> {
        let rows = self.db.list_transcript_queue_items()?;
        Ok(rows.into_iter().map(|r| self.hydrate_record(r)).collect())
    }

    pub fn summary(&self) -> AppResult<TranscriptQueueSummary> {
        let items = self.list_items()?;
        Ok(self.build_summary(&items))
    }

    fn build_summary(&self, items: &[TranscriptQueueItem]) -> TranscriptQueueSummary {
        let mut queued = 0usize;
        let mut running_count = 0usize;
        let mut done = 0usize;
        let mut error = 0usize;
        let mut cancelled = 0usize;

        for item in items {
            match item.status {
                TranscriptQueueStatus::Queued => queued += 1,
                TranscriptQueueStatus::Running => running_count += 1,
                TranscriptQueueStatus::Done => done += 1,
                TranscriptQueueStatus::Error => error += 1,
                TranscriptQueueStatus::Cancelled => cancelled += 1,
            }
        }

        let active_item_id = self
            .runtime
            .lock()
            .ok()
            .and_then(|rt| rt.active_item_id.clone());

        TranscriptQueueSummary {
            running: self.is_running(),
            active_item_id,
            total: items.len(),
            queued,
            running_count,
            done,
            error,
            cancelled,
        }
    }

    pub fn snapshot(&self) -> AppResult<TranscriptQueueSnapshot> {
        let items = self.list_items()?;
        let summary = self.build_summary(&items);
        let recent_jobs = self
            .db
            .list_transcript_jobs(Some(RECENT_JOBS_SNAPSHOT_LIMIT))?;
        Ok(TranscriptQueueSnapshot {
            summary,
            items,
            recent_jobs,
        })
    }

    /// Attaches a `tauri::ipc::Channel<TranscriptEvent>`, sends an immediate `Snapshot`,
    /// and forwards live queue/progress/log events until the channel closes.
    pub fn attach_channel(
        self: &Arc<Self>,
        channel: Channel<TranscriptEvent>,
    ) -> AppResult<TranscriptQueueSnapshot> {
        let snapshot = self.snapshot()?;
        let mut rx = self.events_tx.subscribe();
        let _ = channel.send(TranscriptEvent::Snapshot {
            summary: snapshot.summary.clone(),
            items: snapshot.items.clone(),
            recent_jobs: snapshot.recent_jobs.clone(),
        });

        let manager = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        if channel.send(event).is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Ok(snap) = manager.snapshot()
                            && channel
                                .send(TranscriptEvent::Snapshot {
                                    summary: snap.summary,
                                    items: snap.items,
                                    recent_jobs: snap.recent_jobs,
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

    pub fn add_item(&self, add_req: TranscriptQueueAddRequest) -> AppResult<TranscriptQueueItem> {
        let req = self.prepare_request(&add_req.url, add_req.request)?;
        let req_json = serde_json::to_string(&req)?;
        let record = self.db.append_transcript_queue_item(
            &req.url,
            &req_json,
            TranscriptQueueStatus::Queued.as_str(),
        )?;
        let item = self.hydrate_record(record);
        self.emit(TranscriptEvent::ItemAdded {
            item: Box::new(item.clone()),
        });
        self.work_notify.notify_one();
        Ok(item)
    }

    pub fn add_items(
        &self,
        requests: Vec<TranscriptQueueAddRequest>,
    ) -> AppResult<Vec<TranscriptQueueItem>> {
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        // Validate all upfront before inserting so invalid batches fail cleanly.
        let mut validated = Vec::with_capacity(requests.len());
        for add_req in requests {
            let req = self.prepare_request(&add_req.url, add_req.request)?;
            let req_json = serde_json::to_string(&req)?;
            validated.push((req.url, req_json));
        }

        let mut added = Vec::with_capacity(validated.len());
        for (url, req_json) in validated {
            let record = self.db.append_transcript_queue_item(
                &url,
                &req_json,
                TranscriptQueueStatus::Queued.as_str(),
            )?;
            let item = self.hydrate_record(record);
            self.emit(TranscriptEvent::ItemAdded {
                item: Box::new(item.clone()),
            });
            added.push(item);
        }
        self.work_notify.notify_one();
        Ok(added)
    }

    pub async fn remove_item(&self, item_id: &str) -> AppResult<bool> {
        let wait_done = {
            let mut rt = self
                .runtime
                .lock()
                .map_err(|_| AppError::Internal("TranscriptQueueRuntime lock poisoned".into()))?;
            rt.removed_ids.insert(item_id.to_string());
            if rt.active_item_id.as_deref() == Some(item_id) {
                if let Some(tok) = &rt.active_item_token {
                    tok.cancel();
                }
                rt.active_worker_done.clone()
            } else {
                None
            }
        };

        // Delete before awaiting worker termination so a queued item cannot be claimed in the gap.
        let deleted = self.db.delete_transcript_queue_item(item_id)?;

        if let Some(mut done_rx) = wait_done {
            let _ = done_rx.wait_for(|done| *done).await;
        }

        if deleted {
            self.emit(TranscriptEvent::ItemRemoved {
                item_id: item_id.to_string(),
            });
        }
        Ok(deleted)
    }

    pub async fn clear(&self, only_finished: bool) -> AppResult<usize> {
        let wait_done = if !only_finished {
            let mut rt = self
                .runtime
                .lock()
                .map_err(|_| AppError::Internal("TranscriptQueueRuntime lock poisoned".into()))?;
            if let Some(active_id) = rt.active_item_id.clone() {
                rt.removed_ids.insert(active_id);
                if let Some(tok) = &rt.active_item_token {
                    tok.cancel();
                }
                rt.active_worker_done.clone()
            } else {
                None
            }
        } else {
            None
        };

        // Delete DB rows before awaiting worker termination so the worker cannot claim another item.
        let removed_ids = self
            .db
            .clear_transcript_queue_items_returning_ids(only_finished)?;

        if let Some(mut done_rx) = wait_done {
            let _ = done_rx.wait_for(|done| *done).await;
        }

        let count = removed_ids.len();
        if count > 0 {
            self.emit(TranscriptEvent::QueueCleared {
                removed_count: count,
            });
        }
        Ok(count)
    }

    pub fn reorder(&self, ordered_ids: Vec<String>) -> AppResult<Vec<TranscriptQueueItem>> {
        let records = self.db.reorder_transcript_queue_items(&ordered_ids)?;
        let items: Vec<TranscriptQueueItem> = records
            .into_iter()
            .map(|r| self.hydrate_record(r))
            .collect();
        let final_ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        self.emit(TranscriptEvent::QueueReordered {
            ordered_ids: final_ids,
        });
        Ok(items)
    }

    pub fn retry_item(&self, item_id: &str) -> AppResult<TranscriptQueueItem> {
        let rec = self.db.retry_transcript_queue_item_atomic(item_id)?;
        let item = self.hydrate_record(rec);
        self.emit(TranscriptEvent::ItemStatusChanged {
            item_id: item.id.clone(),
            status: TranscriptQueueStatus::Queued,
            error_code: None,
            error_msg: None,
        });
        self.work_notify.notify_one();
        Ok(item)
    }

    pub fn retry_failed(&self) -> AppResult<usize> {
        let reset = self.db.reset_failed_transcript_queue_items()?;
        let count = reset.len();
        for rec in reset {
            self.emit(TranscriptEvent::ItemStatusChanged {
                item_id: rec.id,
                status: TranscriptQueueStatus::Queued,
                error_code: None,
                error_msg: None,
            });
        }
        if count > 0 {
            self.work_notify.notify_one();
        }
        Ok(count)
    }

    pub fn cancel_item(&self, item_id: &str) -> AppResult<bool> {
        // First try to atomically cancel a still-queued item in DB.
        if self.db.cancel_queued_transcript_item_if_queued(item_id)? {
            self.emit(TranscriptEvent::ItemStatusChanged {
                item_id: item_id.to_string(),
                status: TranscriptQueueStatus::Cancelled,
                error_code: None,
                error_msg: None,
            });
            self.emit(TranscriptEvent::ItemCancelled {
                item_id: Some(item_id.to_string()),
            });
            return Ok(true);
        }

        // Otherwise check if it's currently active (or just claimed).
        let mut rt = self
            .runtime
            .lock()
            .map_err(|_| AppError::Internal("TranscriptQueueRuntime lock poisoned".into()))?;
        if rt.active_item_id.as_deref() == Some(item_id) {
            rt.explicitly_cancelled.insert(item_id.to_string());
            if let Some(tok) = &rt.active_item_token {
                tok.cancel();
            }
            return Ok(true);
        }
        if rt.running
            && self
                .db
                .get_transcript_queue_item(item_id)?
                .is_some_and(|rec| rec.status == "running")
        {
            rt.pending_cancellations.insert(item_id.to_string());
            rt.explicitly_cancelled.insert(item_id.to_string());
            return Ok(true);
        }

        Ok(false)
    }

    /// Starts sequential execution of all `queued` items in `transcript_queue`.
    pub async fn start(self: &Arc<Self>) -> AppResult<TranscriptQueueSummary> {
        let _guard = self.lifecycle_lock.lock().await;

        let queued_count = {
            let items = self.list_items()?;
            items
                .iter()
                .filter(|i| i.status == TranscriptQueueStatus::Queued)
                .count()
        };

        {
            let mut rt = self
                .runtime
                .lock()
                .map_err(|_| AppError::Internal("TranscriptQueueRuntime lock poisoned".into()))?;
            if rt.running {
                rt.accepting_work = true;
                self.work_notify.notify_one();
                drop(rt);
                return self.summary();
            }

            if queued_count == 0 {
                drop(rt);
                return self.summary();
            }

            rt.running = true;
            rt.accepting_work = true;
            rt.run_cancel = Some(CancellationToken::new());
            rt.active_item_id = None;
            rt.active_item_token = None;
            rt.active_worker_done = None;
            rt.explicitly_cancelled.clear();
            rt.pending_cancellations.clear();
            rt.removed_ids.clear();
            rt.completed_in_run = 0;
            rt.failed_in_run = 0;
            rt.cancelled_in_run = 0;
            rt.requeued_on_stop = 0;
            self.running_flag.store(true, Ordering::Release);
            let _ = self.running_watch_tx.send_replace(true);
        }

        self.emit(TranscriptEvent::QueueStarted { queued_count });

        let manager = Arc::clone(self);
        tokio::spawn(async move {
            manager.worker_loop().await;
        });

        self.summary()
    }

    /// Stops sequential queue execution, cancels any active job, and requeues it as `queued`.
    pub async fn stop(&self) -> AppResult<usize> {
        let _guard = self.lifecycle_lock.lock().await;

        let mut running_rx = self.running_watch_tx.subscribe();
        let was_running = {
            let mut rt = self
                .runtime
                .lock()
                .map_err(|_| AppError::Internal("TranscriptQueueRuntime lock poisoned".into()))?;
            if !rt.running {
                false
            } else {
                rt.accepting_work = false;
                if let Some(tok) = &rt.run_cancel {
                    tok.cancel();
                }
                if let Some(tok) = &rt.active_item_token {
                    tok.cancel();
                }
                self.work_notify.notify_waiters();
                true
            }
        };

        if !was_running {
            return Ok(0);
        }

        let _ = running_rx.wait_for(|running| !*running).await;

        let requeued = self
            .runtime
            .lock()
            .map(|rt| rt.requeued_on_stop)
            .unwrap_or(0);
        Ok(requeued)
    }

    /// Non-blocking emergency cancellation called during application shutdown.
    pub fn cancel_all_nonblocking(&self) {
        if let Ok(mut rt) = self.runtime.lock() {
            rt.accepting_work = false;
            if let Some(tok) = &rt.run_cancel {
                tok.cancel();
            }
            if let Some(tok) = &rt.active_item_token {
                tok.cancel();
            }
        }
        self.work_notify.notify_waiters();

        if let Ok(runs) = self.active_single_runs.lock() {
            for tok in runs.values() {
                tok.cancel();
            }
        }
    }

    async fn worker_loop(self: Arc<Self>) {
        struct WorkerPanicGuard {
            runtime: Arc<Mutex<TranscriptQueueRuntime>>,
            running_flag: Arc<AtomicBool>,
            running_watch_tx: watch::Sender<bool>,
            disarmed: bool,
        }

        impl Drop for WorkerPanicGuard {
            fn drop(&mut self) {
                if !self.disarmed {
                    if let Ok(mut rt) = self.runtime.lock() {
                        rt.running = false;
                        rt.accepting_work = false;
                        rt.run_cancel = None;
                        rt.active_item_id = None;
                        rt.active_item_token = None;
                        rt.active_worker_done = None;
                    }
                    self.running_flag.store(false, Ordering::Release);
                    let _ = self.running_watch_tx.send_replace(false);
                }
            }
        }

        let mut panic_guard = WorkerPanicGuard {
            runtime: Arc::clone(&self.runtime),
            running_flag: Arc::clone(&self.running_flag),
            running_watch_tx: self.running_watch_tx.clone(),
            disarmed: false,
        };

        let (stopped, completed, failed, cancelled, requeued) = loop {
            let should_continue = self
                .runtime
                .lock()
                .map(|rt| rt.accepting_work)
                .unwrap_or(false);
            if !should_continue {
                break self.finish_worker_state();
            }

            let next_record = match self.db.claim_next_queued_transcript_item() {
                Ok(Some(rec)) => rec,
                Ok(None) => {
                    if let Some(summary) = self.try_finish_worker_if_idle() {
                        break summary;
                    }
                    continue;
                }
                Err(_) => break self.finish_worker_state(),
            };

            let item_id = next_record.id.clone();
            let item_token = CancellationToken::new();
            let (done_tx, done_rx) = watch::channel(false);

            let pre_cancelled = {
                let Ok(mut rt) = self.runtime.lock() else {
                    break self.finish_worker_state();
                };
                if !rt.accepting_work {
                    item_token.cancel();
                }
                if rt.pending_cancellations.remove(&item_id) {
                    item_token.cancel();
                }
                if rt.removed_ids.contains(&item_id) {
                    item_token.cancel();
                }
                rt.active_item_id = Some(item_id.clone());
                rt.active_item_token = Some(item_token.clone());
                rt.active_worker_done = Some(done_rx);
                item_token.is_cancelled()
            };

            self.emit(TranscriptEvent::ItemStatusChanged {
                item_id: item_id.clone(),
                status: TranscriptQueueStatus::Running,
                error_code: None,
                error_msg: None,
            });

            let item = self.hydrate_record(next_record);
            let created_at = now_utc_iso();

            let result = if pre_cancelled {
                Err(AppError::Cancelled)
            } else {
                self.execute_request_with_events(
                    &item.request,
                    Some(item_id.clone()),
                    item_token.clone(),
                    None,
                )
                .await
            };

            let (was_removed, was_explicitly_cancelled, still_accepting) = self
                .runtime
                .lock()
                .map(|mut rt| {
                    let removed = rt.removed_ids.remove(&item_id);
                    let cancelled = rt.explicitly_cancelled.remove(&item_id);
                    let accepting = rt.accepting_work;
                    rt.active_item_id = None;
                    rt.active_item_token = None;
                    rt.active_worker_done = None;
                    (removed, cancelled, accepting)
                })
                .unwrap_or((false, false, false));

            match result {
                Ok(report) => {
                    let job = if !item.request.dry_run {
                        let rec = build_completed_job_record(&item.request, &report, created_at);
                        let _ = self.db.insert_transcript_job(&rec);
                        Some(rec)
                    } else {
                        None
                    };

                    if !was_removed {
                        let _ = self.db.update_transcript_queue_item_status(
                            &item_id,
                            TranscriptQueueStatus::Done.as_str(),
                            None,
                        );
                        self.emit(TranscriptEvent::ItemStatusChanged {
                            item_id: item_id.clone(),
                            status: TranscriptQueueStatus::Done,
                            error_code: None,
                            error_msg: None,
                        });
                        self.emit(TranscriptEvent::ItemCompleted {
                            item_id: Some(item_id),
                            report: Box::new(report),
                            job: job.map(Box::new),
                        });
                    }
                    if let Ok(mut rt) = self.runtime.lock() {
                        rt.completed_in_run += 1;
                    }
                }
                Err(AppError::Cancelled) => {
                    if was_removed {
                        // Already deleted from DB.
                    } else if was_explicitly_cancelled || still_accepting {
                        let _ = self.db.update_transcript_queue_item_status(
                            &item_id,
                            TranscriptQueueStatus::Cancelled.as_str(),
                            None,
                        );
                        if !item.request.dry_run {
                            let rec = build_failed_or_cancelled_job_record(
                                &item.request,
                                "cancelled",
                                created_at,
                            );
                            let _ = self.db.insert_transcript_job(&rec);
                        }
                        self.emit(TranscriptEvent::ItemStatusChanged {
                            item_id: item_id.clone(),
                            status: TranscriptQueueStatus::Cancelled,
                            error_code: None,
                            error_msg: None,
                        });
                        self.emit(TranscriptEvent::ItemCancelled {
                            item_id: Some(item_id),
                        });
                        if let Ok(mut rt) = self.runtime.lock() {
                            rt.cancelled_in_run += 1;
                        }
                    } else {
                        // Stopped via `stop()` -> requeue for next run.
                        let _ = self.db.update_transcript_queue_item_status(
                            &item_id,
                            TranscriptQueueStatus::Queued.as_str(),
                            None,
                        );
                        self.emit(TranscriptEvent::ItemStatusChanged {
                            item_id: item_id.clone(),
                            status: TranscriptQueueStatus::Queued,
                            error_code: None,
                            error_msg: None,
                        });
                        if let Ok(mut rt) = self.runtime.lock() {
                            rt.requeued_on_stop += 1;
                        }
                    }
                }
                Err(err) => {
                    let error_code = err.code().to_string();
                    let error_msg = err.to_string();
                    if !was_removed {
                        let _ = self.db.update_transcript_queue_item_status(
                            &item_id,
                            TranscriptQueueStatus::Error.as_str(),
                            Some(&error_msg),
                        );
                        if !item.request.dry_run {
                            let rec = build_failed_or_cancelled_job_record(
                                &item.request,
                                "failed",
                                created_at,
                            );
                            let _ = self.db.insert_transcript_job(&rec);
                        }
                        self.emit(TranscriptEvent::ItemStatusChanged {
                            item_id: item_id.clone(),
                            status: TranscriptQueueStatus::Error,
                            error_code: Some(error_code.clone()),
                            error_msg: Some(error_msg.clone()),
                        });
                        self.emit(TranscriptEvent::ItemFailed {
                            item_id: Some(item_id),
                            error_code,
                            error_msg,
                        });
                    }
                    if let Ok(mut rt) = self.runtime.lock() {
                        rt.failed_in_run += 1;
                    }
                }
            }

            let _ = done_tx.send_replace(true);
        };

        panic_guard.disarmed = true;

        if stopped {
            self.emit(TranscriptEvent::QueueStopped {
                requeued_count: requeued,
            });
        } else {
            self.emit(TranscriptEvent::QueueCompleted {
                completed_count: completed,
                failed_count: failed,
                cancelled_count: cancelled,
            });
            let settings = self.current_settings();
            if settings.notify_on_complete && (completed > 0 || failed > 0) {
                let (title, body) =
                    format_transcript_queue_notification(settings.language, completed, failed);
                self.current_os_sink().notify(&title, &body);
            }
        }
    }

    fn finish_worker_state(&self) -> (bool, usize, usize, usize, usize) {
        self.runtime
            .lock()
            .map(|mut rt| {
                let stopped = !rt.accepting_work;
                let completed = rt.completed_in_run;
                let failed = rt.failed_in_run;
                let cancelled = rt.cancelled_in_run;
                let requeued = rt.requeued_on_stop;
                rt.running = false;
                rt.accepting_work = false;
                rt.run_cancel = None;
                rt.active_item_id = None;
                rt.active_item_token = None;
                rt.active_worker_done = None;
                self.running_flag.store(false, Ordering::Release);
                let _ = self.running_watch_tx.send_replace(false);
                (stopped, completed, failed, cancelled, requeued)
            })
            .unwrap_or_else(|_| {
                self.running_flag.store(false, Ordering::Release);
                let _ = self.running_watch_tx.send_replace(false);
                (true, 0, 0, 0, 0)
            })
    }

    fn try_finish_worker_if_idle(&self) -> Option<(bool, usize, usize, usize, usize)> {
        let mut rt = self.runtime.lock().ok()?;
        if rt.accepting_work && self.db.has_queued_transcript_items().unwrap_or(false) {
            return None;
        }
        let stopped = !rt.accepting_work;
        let completed = rt.completed_in_run;
        let failed = rt.failed_in_run;
        let cancelled = rt.cancelled_in_run;
        let requeued = rt.requeued_on_stop;
        rt.running = false;
        rt.accepting_work = false;
        rt.run_cancel = None;
        rt.active_item_id = None;
        rt.active_item_token = None;
        rt.active_worker_done = None;
        self.running_flag.store(false, Ordering::Release);
        let _ = self.running_watch_tx.send_replace(false);
        Some((stopped, completed, failed, cancelled, requeued))
    }

    async fn execute_request_with_events(
        &self,
        request: &TranscriptRequest,
        item_id: Option<String>,
        cancel: CancellationToken,
        direct_channel: Option<&Channel<TranscriptEvent>>,
    ) -> AppResult<TranscriptReport> {
        let adapter = (self.adapter_factory)()?;
        let service = TranscriptService::new(adapter).with_sleeper(Arc::clone(&self.sleeper));

        let tx_progress = self.events_tx.clone();
        let ch_progress = direct_channel.cloned();
        let item_id_progress = item_id.clone();

        let tx_log = self.events_tx.clone();
        let ch_log = direct_channel.cloned();
        let item_id_log = item_id.clone();

        let hooks = TranscriptServiceHooks {
            on_progress: Some(Arc::new(move |progress| {
                let ev = TranscriptEvent::ItemProgress {
                    item_id: item_id_progress.clone(),
                    progress,
                };
                if let Some(ch) = &ch_progress {
                    let _ = ch.send(ev.clone());
                } else {
                    let _ = tx_progress.send(ev);
                }
            })),
            on_log: Some(Arc::new(move |line| {
                let ev = TranscriptEvent::ItemLog {
                    item_id: item_id_log.clone(),
                    line,
                };
                if let Some(ch) = &ch_log {
                    let _ = ch.send(ev.clone());
                } else {
                    let _ = tx_log.send(ev);
                }
            })),
            on_progress_saved: None,
            cancel,
        };

        service.process(request, &hooks).await
    }

    /// Executes a standalone single transcript archiving job with live `Channel<TranscriptEvent>`
    /// streaming, cancellation registry support, SQLite job history persistence, and notifications.
    pub async fn run_single(
        &self,
        request: TranscriptRequest,
        on_event: Option<Channel<TranscriptEvent>>,
    ) -> AppResult<TranscriptReport> {
        let url = request.url.clone();
        let req = self.prepare_request(&url, Some(request))?;
        let job_id = req
            .job_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let cancel = CancellationToken::new();
        let _guard = {
            let mut runs = self
                .active_single_runs
                .lock()
                .map_err(|_| AppError::Internal("Active transcript runs lock poisoned".into()))?;
            if runs.contains_key(&job_id) {
                return Err(AppError::Validation(format!(
                    "Transcript job '{job_id}' is already active"
                )));
            }
            runs.insert(job_id.clone(), cancel.clone());
            ActiveRunGuard {
                job_id: job_id.clone(),
                runs: Arc::clone(&self.active_single_runs),
            }
        };

        let created_at = now_utc_iso();
        let result = self
            .execute_request_with_events(&req, Some(job_id.clone()), cancel, on_event.as_ref())
            .await;

        let settings = self.current_settings();
        match &result {
            Ok(report) => {
                let job = if !req.dry_run {
                    let rec = build_completed_job_record(&req, report, created_at);
                    let _ = self.db.insert_transcript_job(&rec);
                    Some(rec)
                } else {
                    None
                };

                if let Some(ch) = &on_event {
                    let _ = ch.send(TranscriptEvent::ItemCompleted {
                        item_id: Some(job_id),
                        report: Box::new(report.clone()),
                        job: job.map(Box::new),
                    });
                }

                if settings.notify_on_complete && !req.dry_run {
                    let processed = report
                        .processed_count
                        .or(report.selected_count)
                        .unwrap_or(0);
                    let skipped = report.skipped_count.unwrap_or(0);
                    let (title, body) = format_transcript_completion_notification(
                        settings.language,
                        &report.channel_name,
                        processed,
                        skipped,
                        None,
                    );
                    self.current_os_sink().notify(&title, &body);
                }
            }
            Err(AppError::Cancelled) => {
                if !req.dry_run {
                    let rec = build_failed_or_cancelled_job_record(&req, "cancelled", created_at);
                    let _ = self.db.insert_transcript_job(&rec);
                }
                if let Some(ch) = &on_event {
                    let _ = ch.send(TranscriptEvent::ItemCancelled {
                        item_id: Some(job_id),
                    });
                }
            }
            Err(err) => {
                if !req.dry_run {
                    let rec = build_failed_or_cancelled_job_record(&req, "failed", created_at);
                    let _ = self.db.insert_transcript_job(&rec);
                }
                if let Some(ch) = &on_event {
                    let _ = ch.send(TranscriptEvent::ItemFailed {
                        item_id: Some(job_id),
                        error_code: err.code().to_string(),
                        error_msg: err.to_string(),
                    });
                }
                if settings.notify_on_complete && !req.dry_run {
                    let err_text = err.to_string();
                    let (title, body) = format_transcript_completion_notification(
                        settings.language,
                        &req.url,
                        0,
                        0,
                        Some(&err_text),
                    );
                    self.current_os_sink().notify(&title, &body);
                }
            }
        }

        result
    }

    pub fn cancel_single_run(&self, job_id: &str) -> AppResult<bool> {
        let runs = self
            .active_single_runs
            .lock()
            .map_err(|_| AppError::Internal("Active transcript runs lock poisoned".into()))?;
        if let Some(tok) = runs.get(job_id) {
            tok.cancel();
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn list_jobs(
        &self,
        query: Option<&str>,
        limit: Option<u32>,
    ) -> AppResult<Vec<TranscriptJobRecord>> {
        self.db.list_transcript_jobs_filtered(query, limit)
    }

    pub fn delete_job(&self, job_id: &str) -> AppResult<bool> {
        self.db.delete_transcript_job(job_id)
    }

    pub fn clear_jobs(&self) -> AppResult<usize> {
        self.db.clear_transcript_jobs()
    }
}

fn now_utc_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn build_completed_job_record(
    req: &TranscriptRequest,
    report: &TranscriptReport,
    created_at: String,
) -> TranscriptJobRecord {
    let processed = report
        .processed_count
        .or(report.selected_count)
        .unwrap_or(0) as i64;
    let skipped = report.skipped_count.unwrap_or(0) as i64;
    TranscriptJobRecord {
        id: Uuid::new_v4().to_string(),
        channel_name: report.channel_name.clone(),
        url: report.channel_url.clone(),
        output_dir: report.output_path.clone(),
        output_format: req.output_format.as_str().to_string(),
        processed_count: processed,
        skipped_count: skipped,
        status: "completed".to_string(),
        report_path: report.report_path.clone(),
        index_path: report.index_path.clone(),
        videos_json_path: report.videos_json_path.clone(),
        videos_csv_path: report.videos_csv_path.clone(),
        created_at,
        finished_at: Some(now_utc_iso()),
    }
}

fn build_failed_or_cancelled_job_record(
    req: &TranscriptRequest,
    status: &str,
    created_at: String,
) -> TranscriptJobRecord {
    TranscriptJobRecord {
        id: Uuid::new_v4().to_string(),
        channel_name: req.url.clone(),
        url: req.url.clone(),
        output_dir: req.output_dir.clone(),
        output_format: req.output_format.as_str().to_string(),
        processed_count: 0,
        skipped_count: 0,
        status: status.to_string(),
        report_path: None,
        index_path: None,
        videos_json_path: None,
        videos_csv_path: None,
        created_at,
        finished_at: Some(now_utc_iso()),
    }
}
