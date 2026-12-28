use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use chrono::{SecondsFormat, Utc};
use tauri::ipc::Channel;
use tokio::sync::{broadcast, watch};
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
    active_item_id: Option<String>,
    active_item_token: Option<CancellationToken>,
    active_worker_done: Option<watch::Receiver<bool>>,
    explicitly_cancelled: HashSet<String>,
    removed_ids: HashSet<String>,
    completed_in_run: usize,
    failed_in_run: usize,
    cancelled_in_run: usize,
    requeued_on_stop: usize,
}

/// Persistent SQLite-backed sequential multi-URL transcript queue and standalone transcript runner.
/// Completely independent from the parallel media download queue (`crate::queue::QueueManager`).
///
/// Concurrency invariant: lock ordering is strictly `runtime -> db` whenever both are needed.
/// Claiming, cancelling, removing, clearing, and finalizing the active item all coordinate under
/// `runtime` so DB `'running'` status and `active_item_id` never diverge.
pub struct TranscriptQueueManager {
    speech: Arc<crate::speech::SpeechManager>,
    sleep_inhibitor: Arc<crate::power::SleepInhibitor>,
    db: Database,
    settings: Arc<RwLock<AppSettings>>,
    os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>>,
    adapter_factory: AdapterFactoryFn,
    sleeper: SleeperFn,
    events_tx: broadcast::Sender<TranscriptEvent>,
    runtime: Arc<Mutex<TranscriptQueueRuntime>>,
    running_flag: Arc<AtomicBool>,
    running_watch_tx: watch::Sender<bool>,
    lifecycle_lock: tokio::sync::Mutex<()>,
    active_single_runs: Arc<Mutex<HashMap<String, CancellationToken>>>,
}

impl TranscriptQueueManager {
    pub fn new(
        db: Database,
        settings: Arc<RwLock<AppSettings>>,
        managed_bin_dir: PathBuf,
        speech: Arc<crate::speech::SpeechManager>,
        sleep_inhibitor: Arc<crate::power::SleepInhibitor>,
        os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>>,
    ) -> Arc<Self> {
        let settings_for_factory = Arc::clone(&settings);
        let factory: AdapterFactoryFn = Arc::new(move || {
            let (custom_paths, proxy_url) = settings_for_factory
                .read()
                .map(|s| (s.custom_tool_path_map(), s.proxy_url.clone()))
                .map_err(|_| AppError::Internal("Settings lock poisoned".into()))?;
            let config = ToolSearchConfig::from_runtime(managed_bin_dir.clone(), custom_paths);
            let mut runtime = ResolvedYtDlpRuntime::discover(&config)?;
            runtime.paths.proxy_url = proxy_url;
            Ok(Arc::new(CliYtDlpTranscriptAdapter::new(runtime)))
        });

        Self::with_adapter_factory(
            db,
            settings,
            os_sink,
            factory,
            default_sleeper(),
            speech,
            sleep_inhibitor,
        )
    }

    pub fn with_adapter_factory(
        db: Database,
        settings: Arc<RwLock<AppSettings>>,
        os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>>,
        adapter_factory: AdapterFactoryFn,
        sleeper: SleeperFn,
        speech: Arc<crate::speech::SpeechManager>,
        sleep_inhibitor: Arc<crate::power::SleepInhibitor>,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(TRANSCRIPT_EVENT_CHANNEL_CAPACITY);
        let (running_watch_tx, _) = watch::channel(false);

        Arc::new(Self {
            speech,
            sleep_inhibitor,
            db,
            settings,
            os_sink,
            adapter_factory,
            sleeper,
            events_tx,
            runtime: Arc::new(Mutex::new(TranscriptQueueRuntime::default())),
            running_flag: Arc::new(AtomicBool::new(false)),
            running_watch_tx,
            lifecycle_lock: tokio::sync::Mutex::new(()),
            active_single_runs: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn is_running(&self) -> bool {
        self.running_flag.load(Ordering::Acquire)
    }

    pub fn has_active_work(&self) -> bool {
        self.is_running()
            || self
                .active_single_runs
                .lock()
                .map(|runs| !runs.is_empty())
                .unwrap_or(true)
    }

    /// Hands new items to the current run, which also goes on with them after a restart.
    fn join_running_queue(&self) {
        if let Ok(rt) = self.runtime.lock()
            && rt.accepting_work
        {
            let _ = self.db.mark_transcript_queue_started(true);
        }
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
        let trimmed_url = url.trim();
        let mut req = match raw {
            Some(mut custom) => {
                if !trimmed_url.is_empty() {
                    custom.url = trimmed_url.to_string();
                }
                if custom.output_dir.trim().is_empty() {
                    custom.output_dir = settings.transcript_output_path.clone();
                }
                custom
            }
            None => TranscriptRequest::from_settings(trimmed_url, &settings),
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
        self.add_item_with_watch(add_req, None)
    }

    pub(crate) fn add_item_with_watch(
        &self,
        add_req: TranscriptQueueAddRequest,
        watch: Option<&crate::storage::watches::WatchVideo>,
    ) -> AppResult<TranscriptQueueItem> {
        let req = self.prepare_request(&add_req.url, add_req.request)?;
        let req_json = serde_json::to_string(&req)?;
        let record = self.db.append_transcript_queue_item(
            &req.url,
            &req_json,
            TranscriptQueueStatus::Queued.as_str(),
            watch,
        )?;
        self.join_running_queue();
        let item = self.hydrate_record(record);
        self.emit(TranscriptEvent::ItemAdded {
            item: Box::new(item.clone()),
        });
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
                None,
            )?;
            self.join_running_queue();
            let item = self.hydrate_record(record);
            self.emit(TranscriptEvent::ItemAdded {
                item: Box::new(item.clone()),
            });
            added.push(item);
        }
        Ok(added)
    }

    pub async fn remove_item(&self, item_id: &str) -> AppResult<bool> {
        let (deleted, wait_done) = {
            let mut rt = self
                .runtime
                .lock()
                .map_err(|_| AppError::Internal("TranscriptQueueRuntime lock poisoned".into()))?;
            let wait_done = if rt.active_item_id.as_deref() == Some(item_id) {
                rt.removed_ids.insert(item_id.to_string());
                if let Some(tok) = &rt.active_item_token {
                    tok.cancel();
                }
                rt.active_worker_done.clone()
            } else {
                None
            };
            // Delete under `runtime` lock so worker_loop can never claim `item_id` in a gap.
            let deleted = self.db.delete_transcript_queue_item(item_id)?;
            (deleted, wait_done)
        };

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
        let (removed_ids, wait_done) = {
            let mut rt = self
                .runtime
                .lock()
                .map_err(|_| AppError::Internal("TranscriptQueueRuntime lock poisoned".into()))?;
            let wait_done = if !only_finished {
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
            // Delete under `runtime` lock so worker_loop can never claim a deleted row.
            let removed_ids = self
                .db
                .clear_transcript_queue_items_returning_ids(only_finished)?;
            (removed_ids, wait_done)
        };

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
        self.item_requeued(item_id);
        Ok(self.hydrate_record(rec))
    }

    pub(crate) fn item_requeued(&self, item_id: &str) {
        self.join_running_queue();
        self.emit(TranscriptEvent::ItemStatusChanged {
            item_id: item_id.to_string(),
            status: TranscriptQueueStatus::Queued,
            error_code: None,
            error_msg: None,
        });
    }

    pub fn retry_failed(&self) -> AppResult<usize> {
        let reset = self.db.reset_failed_transcript_queue_items()?;
        self.join_running_queue();
        let count = reset.len();
        for rec in reset {
            self.emit(TranscriptEvent::ItemStatusChanged {
                item_id: rec.id,
                status: TranscriptQueueStatus::Queued,
                error_code: None,
                error_msg: None,
            });
        }
        Ok(count)
    }

    pub fn cancel_item(&self, item_id: &str) -> AppResult<bool> {
        let cancelled_in_db = {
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
            // Cancel atomically under `runtime` lock so worker_loop cannot claim `item_id`.
            self.db.cancel_queued_transcript_item_if_queued(item_id)?
        };

        if cancelled_in_db {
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

        Ok(false)
    }

    #[cfg(test)]
    pub(super) async fn hold_lifecycle(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.lifecycle_lock.lock().await
    }

    /// Starts sequential execution of all `queued` items in `transcript_queue`.
    pub async fn start(self: &Arc<Self>) -> AppResult<TranscriptQueueSummary> {
        let _guard = self.lifecycle_lock.lock().await;
        self.start_locked()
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
        self.start_unattended_locked(&added)
    }

    pub async fn resume_unattended(self: &Arc<Self>) -> AppResult<bool> {
        let _guard = self.lifecycle_lock.lock().await;
        self.start_unattended_locked(&[])
    }

    fn start_unattended_locked(self: &Arc<Self>, added: &[String]) -> AppResult<bool> {
        if self
            .runtime
            .lock()
            .is_ok_and(|rt| rt.running && rt.accepting_work)
        {
            return Ok(true);
        }
        if self.db.has_parked_transcript_items(added)? {
            return Ok(false);
        }
        self.start_locked()?;
        Ok(true)
    }

    fn start_locked(self: &Arc<Self>) -> AppResult<TranscriptQueueSummary> {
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
                drop(rt);
                self.join_running_queue();
                return self.summary();
            }

            if queued_count == 0 {
                drop(rt);
                return self.summary();
            }

            rt.running = true;
            rt.accepting_work = true;
            rt.active_item_id = None;
            rt.active_item_token = None;
            rt.active_worker_done = None;
            rt.explicitly_cancelled.clear();
            rt.removed_ids.clear();
            rt.completed_in_run = 0;
            rt.failed_in_run = 0;
            rt.cancelled_in_run = 0;
            rt.requeued_on_stop = 0;
            self.running_flag.store(true, Ordering::Release);
            let _ = self.running_watch_tx.send_replace(true);
        }

        self.join_running_queue();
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
                if let Some(tok) = &rt.active_item_token {
                    tok.cancel();
                }
                true
            }
        };

        if !was_running {
            return Ok(0);
        }

        let _ = running_rx.wait_for(|running| !*running).await;
        self.db.mark_transcript_queue_started(false)?;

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
            if let Some(tok) = &rt.active_item_token {
                tok.cancel();
            }
        }

        if let Ok(runs) = self.active_single_runs.lock() {
            for tok in runs.values() {
                tok.cancel();
            }
        }
    }

    async fn worker_loop(self: Arc<Self>) {
        struct WorkerPanicGuard {
            db: Database,
            runtime: Arc<Mutex<TranscriptQueueRuntime>>,
            running_flag: Arc<AtomicBool>,
            running_watch_tx: watch::Sender<bool>,
            disarmed: bool,
        }

        impl Drop for WorkerPanicGuard {
            fn drop(&mut self) {
                if !self.disarmed {
                    if let Ok(mut rt) = self.runtime.lock() {
                        if let Some(active_id) = rt.active_item_id.take()
                            && !rt.removed_ids.remove(&active_id)
                        {
                            let _ = self.db.update_transcript_queue_item_status(
                                &active_id,
                                TranscriptQueueStatus::Error.as_str(),
                                Some("Transcript worker terminated unexpectedly"),
                            );
                        }
                        rt.running = false;
                        rt.accepting_work = false;
                        rt.active_item_token = None;
                        rt.active_worker_done = None;
                    }
                    self.running_flag.store(false, Ordering::Release);
                    let _ = self.running_watch_tx.send_replace(false);
                }
            }
        }

        let _sleep = self.sleep_inhibitor.acquire();
        let mut panic_guard = WorkerPanicGuard {
            db: self.db.clone(),
            runtime: Arc::clone(&self.runtime),
            running_flag: Arc::clone(&self.running_flag),
            running_watch_tx: self.running_watch_tx.clone(),
            disarmed: false,
        };

        let (stopped, completed, failed, cancelled, requeued) = loop {
            // Atomically check `accepting_work`, claim next queued item from SQLite, and
            // install active tracking under `runtime` lock (strict `runtime -> db` order).
            let (next_record, item_token, done_tx) = {
                let Ok(mut rt) = self.runtime.lock() else {
                    break self.finish_worker_state();
                };
                if !rt.accepting_work {
                    break Self::finish_runtime_locked(
                        &mut rt,
                        &self.running_flag,
                        &self.running_watch_tx,
                    );
                }
                match self.db.claim_next_queued_transcript_item() {
                    Ok(Some(rec)) => {
                        let token = CancellationToken::new();
                        let (done_tx, done_rx) = watch::channel(false);
                        rt.active_item_id = Some(rec.id.clone());
                        rt.active_item_token = Some(token.clone());
                        rt.active_worker_done = Some(done_rx);
                        (rec, token, done_tx)
                    }
                    Ok(None) | Err(_) => {
                        break Self::finish_runtime_locked(
                            &mut rt,
                            &self.running_flag,
                            &self.running_watch_tx,
                        );
                    }
                }
            };

            let item_id = next_record.id.clone();
            self.emit(TranscriptEvent::ItemStatusChanged {
                item_id: item_id.clone(),
                status: TranscriptQueueStatus::Running,
                error_code: None,
                error_msg: None,
            });

            let item = self.hydrate_record(next_record);
            let created_at = now_utc_iso();
            let result = self
                .execute_request_with_events(&item.request, Some(item_id.clone()), item_token, None)
                .await
                .and_then(reject_failed_run);

            // Finalize DB status and clear `active_item_id` atomically under `runtime` lock
            // so `cancel_item` / `remove_item` / `clear` can never observe a stale `'running'` row.
            let mut pending_events: Vec<TranscriptEvent> = Vec::with_capacity(2);
            {
                if let Ok(mut rt) = self.runtime.lock() {
                    let was_removed = rt.removed_ids.remove(&item_id);
                    let was_explicitly_cancelled = rt.explicitly_cancelled.remove(&item_id);
                    let still_accepting = rt.accepting_work;

                    match result {
                        Ok(report) => {
                            let job = if !item.request.dry_run {
                                let rec =
                                    build_completed_job_record(&item.request, &report, created_at);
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
                                pending_events.push(TranscriptEvent::ItemStatusChanged {
                                    item_id: item_id.clone(),
                                    status: TranscriptQueueStatus::Done,
                                    error_code: None,
                                    error_msg: None,
                                });
                                pending_events.push(TranscriptEvent::ItemCompleted {
                                    item_id: Some(item_id.clone()),
                                    report: Box::new(report),
                                    job: job.map(Box::new),
                                });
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
                                pending_events.push(TranscriptEvent::ItemStatusChanged {
                                    item_id: item_id.clone(),
                                    status: TranscriptQueueStatus::Cancelled,
                                    error_code: None,
                                    error_msg: None,
                                });
                                pending_events.push(TranscriptEvent::ItemCancelled {
                                    item_id: Some(item_id.clone()),
                                });
                                rt.cancelled_in_run += 1;
                            } else {
                                // Stopped via `stop()` -> requeue for next run.
                                let _ = self.db.update_transcript_queue_item_status(
                                    &item_id,
                                    TranscriptQueueStatus::Queued.as_str(),
                                    None,
                                );
                                pending_events.push(TranscriptEvent::ItemStatusChanged {
                                    item_id: item_id.clone(),
                                    status: TranscriptQueueStatus::Queued,
                                    error_code: None,
                                    error_msg: None,
                                });
                                rt.requeued_on_stop += 1;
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
                                pending_events.push(TranscriptEvent::ItemStatusChanged {
                                    item_id: item_id.clone(),
                                    status: TranscriptQueueStatus::Error,
                                    error_code: Some(error_code.clone()),
                                    error_msg: Some(error_msg.clone()),
                                });
                                pending_events.push(TranscriptEvent::ItemFailed {
                                    item_id: Some(item_id.clone()),
                                    error_code,
                                    error_msg,
                                });
                                rt.failed_in_run += 1;
                            }
                        }
                    }

                    rt.active_item_id = None;
                    rt.active_item_token = None;
                    rt.active_worker_done = None;
                }
            }

            for ev in pending_events {
                self.emit(ev);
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

    fn finish_runtime_locked(
        rt: &mut TranscriptQueueRuntime,
        running_flag: &AtomicBool,
        running_watch_tx: &watch::Sender<bool>,
    ) -> (bool, usize, usize, usize, usize) {
        let stopped = !rt.accepting_work;
        let completed = rt.completed_in_run;
        let failed = rt.failed_in_run;
        let cancelled = rt.cancelled_in_run;
        let requeued = rt.requeued_on_stop;
        rt.running = false;
        rt.accepting_work = false;
        rt.active_item_id = None;
        rt.active_item_token = None;
        rt.active_worker_done = None;
        running_flag.store(false, Ordering::Release);
        let _ = running_watch_tx.send_replace(false);
        (stopped, completed, failed, cancelled, requeued)
    }

    fn finish_worker_state(&self) -> (bool, usize, usize, usize, usize) {
        self.runtime
            .lock()
            .map(|mut rt| {
                Self::finish_runtime_locked(&mut rt, &self.running_flag, &self.running_watch_tx)
            })
            .unwrap_or_else(|_| {
                self.running_flag.store(false, Ordering::Release);
                let _ = self.running_watch_tx.send_replace(false);
                (true, 0, 0, 0, 0)
            })
    }

    async fn execute_request_with_events(
        &self,
        request: &TranscriptRequest,
        item_id: Option<String>,
        cancel: CancellationToken,
        direct_channel: Option<&Channel<TranscriptEvent>>,
    ) -> AppResult<TranscriptReport> {
        let adapter = (self.adapter_factory)()?;
        let service = TranscriptService::new(adapter)
            .with_speech(self.speech.clone())
            .with_sleeper(Arc::clone(&self.sleeper));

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
        let _sleep = self.sleep_inhibitor.acquire();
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

/// A run records the problem of each video and goes on. If that left nothing at all, the item
/// failed, and the user can see why and try again.
fn reject_failed_run(report: TranscriptReport) -> AppResult<TranscriptReport> {
    if report.processed_count != Some(0) || report.existing_count.unwrap_or(0) > 0 {
        return Ok(report);
    }
    let failed = report
        .skipped
        .iter()
        .flatten()
        .find(|item| matches!(item.reason.as_str(), "error" | "subtitle_download_failed"));
    let Some(failed) = failed else {
        return Ok(report);
    };
    let detail = failed
        .error
        .as_deref()
        .unwrap_or("Subtitle download failed");
    let detail = detail.strip_prefix("Process error: ").unwrap_or(detail);
    Err(AppError::Process(detail.to_string()))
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
