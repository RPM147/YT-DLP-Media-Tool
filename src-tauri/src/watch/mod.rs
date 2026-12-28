//! Follows channels and playlists: looks for new videos while the app is open and hands them to
//! the download and transcript queues.

mod listing;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, AppResult};
use crate::queue::{QueueAddRequest, QueueItemStatus, QueueManager, normalize_queue_url};
use crate::storage::AppSettings;
use crate::storage::db::Database;
pub use crate::storage::watches::WatchVideo;
use crate::storage::watches::{ImportedWatch, TranscriptRetry, WatchRecord, WatchRetry};
use crate::tools::ToolSearchConfig;
use crate::transcripts::models::{
    TranscriptEvent, TranscriptQueueAddRequest, TranscriptReport, TranscriptRequest,
};
use crate::transcripts::queue::TranscriptQueueManager;
use crate::transcripts::service::validate_transcript_request;
use crate::tray::{OsIntegrationSink, format_new_videos_notification};
use crate::ytdlp::ResolvedYtDlpRuntime;
use crate::ytdlp::args::{YtDlpRuntimePaths, build_download_args, validate_output_template};
use crate::ytdlp::models::{CookieSource, DownloadOptions};

use listing::{
    ERR_DUPLICATE, Listing, fetch_listing, find_channel, is_running_stream, normalize_watch_url,
};

const HOUR_MS: i64 = 60 * 60 * 1000;
const STARTUP_DELAY: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_secs(60);
const PAUSE_BETWEEN_WATCHES: Duration = Duration::from_secs(3);
/// Newest videos read from a channel. The first check reads more, so that videos do not look new
/// when others above them are deleted.
const CHANNEL_LIMIT: u32 = 50;
const CHANNEL_WIDE_LIMIT: u32 = 200;
const PLAYLIST_LIMIT: u32 = 5000;
/// More new videos than this are only listed, whatever the watch asks for.
const MAX_AUTOMATIC: usize = 20;
/// Automatic subtitles can appear well after the video.
const DAY_MS: i64 = 24 * HOUR_MS;
const TRANSCRIPT_RETRY_MS: i64 = 3 * DAY_MS;
const SPEECH_RETRY_MS: i64 = 7 * DAY_MS;
const SNAPSHOT_VIDEO_LIMIT: u32 = 500;
const MAX_BACKUP_WATCHES: usize = 1000;
const MAX_BACKUP_TITLE_CHARS: usize = 256;

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WatchTab {
    #[default]
    Videos,
    Shorts,
    Streams,
}

impl WatchTab {
    fn as_path(self) -> &'static str {
        match self {
            Self::Videos => "videos",
            Self::Shorts => "shorts",
            Self::Streams => "streams",
        }
    }

    fn from_path(segment: &str) -> Option<Self> {
        [Self::Videos, Self::Shorts, Self::Streams]
            .into_iter()
            .find(|tab| tab.as_path().eq_ignore_ascii_case(segment))
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WatchTarget {
    #[default]
    Video,
    Transcript,
    Both,
}

impl WatchTarget {
    fn wants_video(self) -> bool {
        self != Self::Transcript
    }

    fn wants_transcript(self) -> bool {
        self != Self::Video
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WatchAction {
    /// Only list new videos.
    #[default]
    Notify,
    /// Add them to the queue and leave starting it to the user.
    Queue,
    Download,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WatchConfig {
    pub target: WatchTarget,
    pub action: WatchAction,
    pub options: DownloadOptions,
    pub transcript: TranscriptRequest,
}

impl WatchConfig {
    /// Drops everything that belongs to a single video. The proxy is dropped too, because the
    /// current setting applies and it can hold a password.
    fn sanitize(&mut self) {
        let options = &mut self.options;
        options.url.clear();
        options.custom_format = None;
        options.playlist_items = None;
        options.start_time = None;
        options.end_time = None;
        options.proxy_url = None;
        options.download_id = None;
        let transcript = &mut self.transcript;
        transcript.url.clear();
        transcript.dry_run = false;
        transcript.force = false;
        transcript.max_videos = None;
        transcript.start_index = None;
        transcript.end_index = None;
        transcript.job_id = None;
    }

    /// Applied in both directions, including to the inactive half of the configuration.
    fn strip_local_data(&mut self) {
        self.sanitize();
        let options = &mut self.options;
        let transcript = &mut self.transcript;
        options.output_dir.clear();
        transcript.output_dir.clear();
        options.cookie_source = CookieSource::None;
        transcript.cookie_source = CookieSource::None;

        // Only the output template can legitimately contain relative path separators.
        let portable = |value: &str| !value.contains(['/', '\\', ':', '@']);
        let defaults = DownloadOptions::default();
        if !portable(&options.quality) {
            options.quality = defaults.quality;
        }
        if !portable(&options.format) {
            options.format = defaults.format;
        }
        if !portable(&options.audio_quality) {
            options.audio_quality = defaults.audio_quality;
        }
        options.rate_limit = options.rate_limit.take().filter(|s| portable(s));
        options.subtitle_format = options.subtitle_format.take().filter(|s| portable(s));
        options.subtitle_langs.retain(|s| portable(s));
        options.sponsorblock_categories.retain(|s| portable(s));
        transcript.languages.retain(|s| portable(s));
        // Colons inside yt-dlp expressions are legal, including in fallback text.
        let template = &options.output_template;
        if template.contains(":/") || template.contains(r":\") || template.contains(r"\\") {
            options.output_template = defaults.output_template;
        } else {
            options.output_template =
                validate_output_template(template).unwrap_or(defaults.output_template);
        }
    }

    fn download_options(&self, url: &str, settings: &AppSettings) -> DownloadOptions {
        let mut options = self.options.clone();
        options.url = url.to_string();
        options.proxy_url = settings.proxy_url.clone();
        if options.output_dir.trim().is_empty() {
            options.output_dir = settings.download_path.clone();
        }
        options
    }

    fn speech_due(&self, video: &WatchVideo, now: i64) -> bool {
        self.transcript.speech_fallback && video.first_seen_at <= now - DAY_MS
    }

    fn transcript_request(&self, url: &str, settings: &AppSettings) -> TranscriptRequest {
        let mut request = self.transcript.clone();
        request.url = url.to_string();
        if request.output_dir.trim().is_empty() {
            request.output_dir = settings.transcript_output_path.clone();
        }
        request
    }

    fn validate(&self, url: &str, settings: &AppSettings) -> AppResult<()> {
        if self.target.wants_video() {
            build_download_args(
                &self.download_options(url, settings),
                &YtDlpRuntimePaths::default(),
            )?;
        }
        if self.target.wants_transcript() {
            validate_transcript_request(&self.transcript_request(url, settings))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct WatchBackup {
    url: String,
    title: String,
    enabled: bool,
    config: WatchConfig,
    uses_cookies: bool,
}

impl WatchBackup {
    fn from_record(record: WatchRecord) -> AppResult<Self> {
        let config: WatchConfig = serde_json::from_str(&record.config_json)?;
        let uses_cookies = config.options.cookie_source != CookieSource::None
            || config.transcript.cookie_source != CookieSource::None;
        let mut backup = Self {
            url: record.url,
            title: record.title,
            enabled: record.enabled,
            config,
            uses_cookies,
        };
        backup.strip_local_data();
        Ok(backup)
    }

    fn strip_local_data(&mut self) {
        self.config.strip_local_data();
        // A title can itself be the address when the site supplied no title.
        if let Ok(mut url) = url::Url::parse(&self.url)
            && (!url.username().is_empty() || url.password().is_some())
        {
            let _ = url.set_password(None);
            let _ = url.set_username("");
            self.url = url.into();
        }
        let title = self.title.trim();
        if title.contains(r":\") || title.contains(":/") || title.starts_with(['/', '\\']) {
            self.title = self.url.clone();
        }
    }

    fn into_imported(mut self, settings: &AppSettings) -> AppResult<ImportedWatch> {
        self.strip_local_data();
        let url = normalize_watch_url(&self.url, None)?.url;
        if self.uses_cookies {
            self.config.options.cookie_source = settings.cookie_source.clone();
            self.config.transcript.cookie_source = settings.cookie_source.clone();
        }
        self.config.validate(&url, settings)?;
        let title = self.title.trim();
        Ok(ImportedWatch {
            title: if title.is_empty() {
                url.clone()
            } else {
                title.chars().take(MAX_BACKUP_TITLE_CHARS).collect()
            },
            url,
            enabled: self.enabled,
            config_json: serde_json::to_string(&self.config)?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Watch {
    pub id: String,
    pub url: String,
    pub title: String,
    pub config: WatchConfig,
    pub enabled: bool,
    pub created_at: String,
    /// Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub new_count: usize,
}

impl Watch {
    fn from_record(record: WatchRecord, new_count: usize) -> Self {
        Self {
            config: serde_json::from_str(&record.config_json).unwrap_or_default(),
            id: record.id,
            url: record.url,
            title: record.title,
            enabled: record.enabled,
            created_at: record.created_at,
            last_checked_at: record.last_checked_at,
            last_error: record.last_error,
            new_count,
        }
    }
}

/// Complete state for the UI, sent again after every change.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WatchSnapshot {
    pub watches: Vec<Watch>,
    /// Newest first, limited to the first 500.
    pub videos: Vec<WatchVideo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checking_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WatchAddRequest {
    pub url: String,
    #[serde(default)]
    pub tab: Option<WatchTab>,
    pub config: WatchConfig,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchCheckSummary {
    pub checked: usize,
    pub new_count: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchVideoRef {
    pub watch_id: String,
    pub video_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WatchVideoAction {
    Download,
    Transcript,
    Dismiss,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchVideoResult {
    pub added: usize,
    /// The queue holds items that the user has not started, so it was left alone.
    pub waiting: bool,
}

type RuntimeFactory = Arc<dyn Fn() -> AppResult<ResolvedYtDlpRuntime> + Send + Sync>;

/// Counts running checks, so that the PC does not sleep and the app does not quit in the middle.
#[derive(Clone, Default)]
pub struct ActiveChecks(Arc<AtomicUsize>);

struct ActiveCheck(ActiveChecks);

impl ActiveChecks {
    fn begin(&self) -> ActiveCheck {
        self.0.fetch_add(1, Ordering::AcqRel);
        ActiveCheck(self.clone())
    }

    pub fn any(&self) -> bool {
        self.0.load(Ordering::Acquire) > 0
    }
}

impl Drop for ActiveCheck {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One video to hand over, and which parts of it.
struct Delivery<'a> {
    config: &'a WatchConfig,
    video: &'a WatchVideo,
    download: bool,
    automatic: bool,
    transcript: bool,
    speech_fallback: bool,
}

pub struct WatchManager {
    db: Database,
    settings: Arc<RwLock<AppSettings>>,
    queue: Arc<QueueManager>,
    transcripts: Arc<TranscriptQueueManager>,
    os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>>,
    runtime: RuntimeFactory,
    active: ActiveChecks,
    checking_id: Mutex<Option<String>>,
    check_lock: tokio::sync::Mutex<()>,
    shutdown: CancellationToken,
    events_tx: broadcast::Sender<()>,
    pause: Duration,
}

impl WatchManager {
    pub fn new(
        db: Database,
        settings: Arc<RwLock<AppSettings>>,
        managed_bin_dir: PathBuf,
        queue: Arc<QueueManager>,
        transcripts: Arc<TranscriptQueueManager>,
        os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>>,
        active: ActiveChecks,
    ) -> Arc<Self> {
        let runtime_settings = Arc::clone(&settings);
        let runtime: RuntimeFactory = Arc::new(move || {
            let (custom_paths, proxy_url) = runtime_settings
                .read()
                .map(|s| (s.custom_tool_path_map(), s.proxy_url.clone()))
                .map_err(|_| AppError::Internal("Settings lock poisoned".into()))?;
            let config = ToolSearchConfig::from_runtime(managed_bin_dir.clone(), custom_paths);
            let mut runtime = ResolvedYtDlpRuntime::discover(&config)?;
            runtime.paths.proxy_url = proxy_url;
            Ok(runtime)
        });
        Arc::new(Self {
            db,
            settings,
            queue,
            transcripts,
            os_sink,
            runtime,
            active,
            checking_id: Mutex::new(None),
            check_lock: tokio::sync::Mutex::new(()),
            shutdown: CancellationToken::new(),
            events_tx: broadcast::channel(16).0,
            pause: PAUSE_BETWEEN_WATCHES,
        })
    }

    /// Runs the timer and listens for finished transcripts until the app closes.
    pub fn spawn_background(self: &Arc<Self>) {
        let mut events = self.transcripts.subscribe_broadcast();
        let manager = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            loop {
                let event = tokio::select! {
                    _ = manager.shutdown.cancelled() => return,
                    event = events.recv() => event,
                };
                match event {
                    Ok(event) => manager.on_transcript_event(&event),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });

        // A long sequence of network checks must not delay a disk-space recheck.
        let manager = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let mut timer =
                tokio::time::interval_at(tokio::time::Instant::now() + STARTUP_DELAY, TICK);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = manager.shutdown.cancelled() => return,
                    _ = timer.tick() => { let _ = manager.queue.check_free_space().await; }
                }
            }
        });

        let manager = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let mut delay = STARTUP_DELAY;
            loop {
                tokio::select! {
                    _ = manager.shutdown.cancelled() => return,
                    _ = tokio::time::sleep(delay) => {}
                }
                if delay == STARTUP_DELAY {
                    // On failure the items stay queued, and the page says that they wait.
                    let _ = manager.resume_interrupted().await;
                }
                manager.check_due(|| Utc::now().timestamp_millis()).await;
                delay = TICK;
            }
        });
    }

    /// Goes on with queues that closing the app interrupted, if a watch downloads on its own.
    /// Without such a watch the user is there to start them again.
    async fn resume_interrupted(&self) -> AppResult<()> {
        let automatic = self.db.list_watches()?.iter().any(|watch| {
            watch.enabled
                && serde_json::from_str::<WatchConfig>(&watch.config_json)
                    .is_ok_and(|config| config.action == WatchAction::Download)
        });
        if !automatic {
            return Ok(());
        }
        // Starting an empty queue does nothing.
        self.transcripts.resume_unattended().await?;
        self.queue.resume_unattended().await?;
        Ok(())
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }

    fn settings(&self) -> AppResult<AppSettings> {
        self.settings
            .read()
            .map(|guard| guard.clone())
            .map_err(|_| AppError::Internal("Settings lock poisoned".into()))
    }

    // ── State for the UI ────────────────────────────────────────────────────

    pub fn snapshot(&self) -> AppResult<WatchSnapshot> {
        let counts: HashMap<_, _> = self.db.count_new_watch_videos()?.into_iter().collect();
        Ok(WatchSnapshot {
            watches: self
                .db
                .list_watches()?
                .into_iter()
                .map(|record| {
                    let count = counts.get(&record.id).copied().unwrap_or(0);
                    Watch::from_record(record, count)
                })
                .collect(),
            videos: self.db.list_new_watch_videos(SNAPSHOT_VIDEO_LIMIT)?,
            checking_id: self
                .checking_id
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        })
    }

    pub fn attach_channel(
        self: &Arc<Self>,
        channel: Channel<WatchSnapshot>,
    ) -> AppResult<WatchSnapshot> {
        // Subscribe before taking the snapshot so that no change is missed.
        let mut changes = self.events_tx.subscribe();
        let snapshot = self.snapshot()?;
        let manager = Arc::downgrade(self);
        tokio::spawn(async move {
            while !matches!(
                changes.recv().await,
                Err(broadcast::error::RecvError::Closed)
            ) {
                let Some(manager) = manager.upgrade() else {
                    return;
                };
                if let Ok(snapshot) = manager.snapshot()
                    && channel.send(snapshot).is_err()
                {
                    return;
                }
            }
        });
        Ok(snapshot)
    }

    fn changed(&self) {
        let _ = self.events_tx.send(());
    }

    fn set_checking(&self, id: Option<&str>) {
        *self.checking_id.lock().unwrap_or_else(|e| e.into_inner()) = id.map(str::to_owned);
        self.changed();
    }

    // ── Managing watches ────────────────────────────────────────────────────

    pub(crate) fn export_backup(&self) -> AppResult<Vec<serde_json::Value>> {
        self.db
            .list_watches()?
            .into_iter()
            .map(|record| Ok(serde_json::to_value(WatchBackup::from_record(record)?)?))
            .collect()
    }

    pub(crate) fn import_backup(
        &self,
        entries: Vec<serde_json::Value>,
        settings: &AppSettings,
    ) -> AppResult<(usize, usize)> {
        let mut skipped = entries.len().saturating_sub(MAX_BACKUP_WATCHES);
        let mut watches = Vec::new();
        for entry in entries.into_iter().take(MAX_BACKUP_WATCHES) {
            let parsed = serde_json::from_value::<WatchBackup>(entry)
                .map_err(AppError::from)
                .and_then(|backup| backup.into_imported(settings));
            match parsed {
                Ok(watch) => watches.push(watch),
                Err(_) => skipped += 1,
            }
        }
        if watches.is_empty() {
            return Ok((0, skipped));
        }
        let added = self.db.import_watches(&watches)?;
        if added > 0 {
            self.changed();
        }
        Ok((added, skipped))
    }

    /// Reads the list once and remembers it. Only videos that appear later count as new.
    pub async fn add(&self, request: WatchAddRequest) -> AppResult<Watch> {
        let mut target = normalize_watch_url(&request.url, request.tab)?;
        let mut config = request.config;
        config.sanitize();
        config.validate(&target.url, &self.settings()?)?;
        self.reject_duplicate(&target.url)?;

        let _active = self.active.begin();
        let runtime = (self.runtime)()?;
        let cookies = &config.options.cookie_source;
        if target.may_be_channel
            && let Some(channel) =
                find_channel(&target.url, cookies, &runtime, self.shutdown.child_token()).await?
        {
            target = normalize_watch_url(&channel, request.tab)?;
        }
        let listing = self.fetch_baseline(&target, cookies, &runtime).await?;
        let record = self
            .db
            .insert_watch(
                &target.url,
                listing.title.as_deref().unwrap_or(&target.url),
                &serde_json::to_string(&config)?,
                Utc::now().timestamp_millis(),
                &listing.videos,
            )?
            .ok_or_else(|| AppError::Validation(ERR_DUPLICATE.into()))?;
        self.changed();
        Ok(Watch::from_record(record, 0))
    }

    async fn fetch_baseline(
        &self,
        target: &listing::WatchUrl,
        cookies: &CookieSource,
        runtime: &ResolvedYtDlpRuntime,
    ) -> AppResult<Listing> {
        let limit = if target.newest_first {
            CHANNEL_WIDE_LIMIT
        } else {
            PLAYLIST_LIMIT
        };
        let mut listing = fetch_listing(
            &target.url,
            limit,
            cookies,
            runtime,
            self.shutdown.child_token(),
        )
        .await?;
        // Only the newest entry can be a stream that is still running.
        self.drop_running_streams(&mut listing, &HashSet::new(), 1, cookies, runtime)
            .await?;
        Ok(listing)
    }

    fn reject_duplicate(&self, url: &str) -> AppResult<()> {
        if self.db.follows_url(url)? {
            return Err(AppError::Validation(ERR_DUPLICATE.into()));
        }
        Ok(())
    }

    fn find(&self, id: &str) -> AppResult<WatchRecord> {
        self.db
            .get_watch(id)?
            .ok_or_else(|| AppError::Validation(format!("Watch not found: '{id}'")))
    }

    pub fn update(&self, id: &str, mut config: WatchConfig, enabled: bool) -> AppResult<()> {
        let record = self.find(id)?;
        config.sanitize();
        config.validate(&record.url, &self.settings()?)?;
        self.db
            .update_watch(id, &serde_json::to_string(&config)?, enabled)?;
        self.changed();
        Ok(())
    }

    pub fn remove(&self, id: &str) -> AppResult<bool> {
        let removed = self.db.delete_watch(id)?;
        self.changed();
        Ok(removed)
    }

    // ── Checking ────────────────────────────────────────────────────────────

    /// Checks one watch, or every enabled one, right away.
    pub async fn check_now(&self, id: Option<&str>) -> AppResult<WatchCheckSummary> {
        let _guard = self.check_lock.lock().await;
        let watches = match id {
            Some(id) => vec![self.find(id)?],
            None => self
                .db
                .list_watches()?
                .into_iter()
                .filter(|watch| watch.enabled)
                .collect(),
        };
        Ok(self.check_all(watches, id.is_some()).await.0)
    }

    async fn check_due(&self, clock: impl FnOnce() -> i64) {
        let _guard = self.check_lock.lock().await;
        let now = clock();
        let Ok(settings) = self.settings() else {
            return;
        };
        let interval = i64::from(settings.watch_interval_hours) * HOUR_MS;
        let due: Vec<_> = self
            .db
            .list_watches()
            .unwrap_or_default()
            .into_iter()
            .filter(|watch| {
                // Failures are often short, such as a missing connection right after startup.
                let interval = if watch.last_error.is_some() {
                    interval.min(HOUR_MS)
                } else {
                    interval
                };
                watch.enabled
                    && watch
                        .last_checked_at
                        .is_none_or(|last| last > now || now - last >= interval)
            })
            .collect();
        if due.is_empty() {
            return;
        }
        let (_, titles) = self.check_all(due, false).await;
        if !titles.is_empty() {
            let (title, body) = format_new_videos_notification(settings.language, &titles);
            let sink = self
                .os_sink
                .read()
                .map(|sink| Arc::clone(&sink))
                .unwrap_or_else(|_| Arc::new(crate::tray::NoopOsSink));
            sink.notify(&title, &body);
        }
    }

    fn watch_for_check(&self, id: &str, allow_paused: bool) -> AppResult<Option<WatchRecord>> {
        Ok(self.db.get_watch(id)?.filter(|w| allow_paused || w.enabled))
    }

    async fn check_all(
        &self,
        watches: Vec<WatchRecord>,
        allow_paused: bool,
    ) -> (WatchCheckSummary, Vec<String>) {
        let _active = self.active.begin();
        let mut summary = WatchCheckSummary::default();
        let mut titles = Vec::new();
        for (index, watch) in watches.iter().enumerate() {
            if index > 0 {
                tokio::select! {
                    _ = self.shutdown.cancelled() => break,
                    _ = tokio::time::sleep(self.pause) => {}
                }
            }
            let result = match self.watch_for_check(&watch.id, allow_paused) {
                Ok(None) => continue,
                Ok(Some(current)) => {
                    self.set_checking(Some(&current.id));
                    self.check_watch(&current, allow_paused).await
                }
                Err(err) => Err(err),
            };
            match result {
                Ok(None) => continue,
                Ok(Some(found)) => {
                    summary.new_count += found.len();
                    titles.extend(found.into_iter().map(|video| video.title));
                }
                Err(AppError::Cancelled) => break,
                Err(err) => {
                    if matches!(self.watch_for_check(&watch.id, allow_paused), Ok(None)) {
                        continue;
                    }
                    summary.failed += 1;
                    let _ = self.db.record_watch_error(
                        &watch.id,
                        Utc::now().timestamp_millis(),
                        &err.to_string(),
                    );
                }
            }
            summary.checked += 1;
        }
        self.set_checking(None);
        (summary, titles)
    }

    async fn check_watch(
        &self,
        watch: &WatchRecord,
        allow_paused: bool,
    ) -> AppResult<Option<Vec<WatchVideo>>> {
        let target = normalize_watch_url(&watch.url, None)?;
        let newest_first = target.newest_first;
        let runtime = (self.runtime)()?;
        let config: WatchConfig = serde_json::from_str(&watch.config_json)?;
        let cookies = &config.options.cookie_source;
        if watch.needs_baseline {
            let listing = self.fetch_baseline(&target, cookies, &runtime).await?;
            if self.shutdown.is_cancelled() {
                return Err(AppError::Cancelled);
            }
            if self.watch_for_check(&watch.id, allow_paused)?.is_none() {
                return Ok(None);
            }
            self.db.finish_watch_baseline(
                &watch.id,
                Utc::now().timestamp_millis(),
                &listing.videos,
            )?;
            return Ok(Some(Vec::new()));
        }
        let known = self.db.known_watch_video_ids(&watch.id)?;
        // Version 3.6.0 accepted such an address without finding a single video in it.
        if target.may_be_channel
            && known.is_empty()
            && find_channel(&watch.url, cookies, &runtime, self.shutdown.child_token())
                .await?
                .is_some()
        {
            return Err(AppError::Validation(listing::ERR_ONLY_LISTS.into()));
        }
        let list = |limit| {
            fetch_listing(
                &watch.url,
                limit,
                cookies,
                &runtime,
                self.shutdown.child_token(),
            )
        };
        let mut listing = if newest_first {
            list(CHANNEL_LIMIT).await?
        } else {
            list(PLAYLIST_LIMIT).await?
        };
        // Nothing familiar: the app was closed for long, so older new videos may follow.
        if newest_first
            && listing.videos.len() > 1
            && !listing.videos.iter().any(|v| known.contains(&v.video_id))
        {
            listing = list(CHANNEL_WIDE_LIMIT).await?;
        }
        self.drop_running_streams(&mut listing, &known, MAX_AUTOMATIC, cookies, &runtime)
            .await?;

        // The user may have edited or removed the watch in the meantime.
        let Some(current) = self.watch_for_check(&watch.id, allow_paused)? else {
            return Ok(None);
        };
        let config: WatchConfig = serde_json::from_str(&current.config_json)?;
        let now = Utc::now().timestamp_millis();
        let found = self.db.record_watch_check(
            &watch.id,
            now,
            &listing.videos,
            config.target.wants_video(),
            config.target.wants_transcript(),
        )?;
        if let Err(err) = self.hand_over(&watch.id, &config, &found, now).await {
            // The new videos stay in the list, and the user sees why nothing happened.
            self.db
                .record_watch_error(&watch.id, now, &err.to_string())?;
        }
        Ok(Some(found))
    }

    /// Leaves out streams that have not ended, so that a later check finds the whole recording.
    /// Asks the site about the first `limit` unknown videos if the list itself does not tell.
    async fn drop_running_streams(
        &self,
        listing: &mut Listing,
        known: &HashSet<String>,
        limit: usize,
        cookies: &CookieSource,
        runtime: &ResolvedYtDlpRuntime,
    ) -> AppResult<()> {
        let unsure: Vec<String> = listing
            .videos
            .iter()
            .filter(|video| video.may_be_live && !known.contains(&video.video_id))
            .take(limit)
            .map(|video| video.url.clone())
            .collect();
        for url in unsure {
            if is_running_stream(&url, cookies, runtime, self.shutdown.child_token()).await? {
                listing.videos.retain(|video| video.url != url);
            }
        }
        Ok(())
    }

    /// Queues what the watch asks for after a check.
    async fn hand_over(
        &self,
        watch_id: &str,
        config: &WatchConfig,
        found: &[WatchVideo],
        now: i64,
    ) -> AppResult<()> {
        let window = if config.transcript.speech_fallback {
            SPEECH_RETRY_MS
        } else {
            TRANSCRIPT_RETRY_MS
        };
        let retries = self
            .db
            .list_watch_transcript_retries(watch_id, now - window)?;
        if !retries.is_empty() {
            self.retry_transcripts(config, &retries, now).await?;
        }
        if config.action != WatchAction::Notify && found.len() <= MAX_AUTOMATIC {
            let deliveries: Vec<_> = found
                .iter()
                .map(|video| Delivery {
                    config,
                    video,
                    download: video.wants_video,
                    automatic: config.action == WatchAction::Download,
                    transcript: video.wants_transcript,
                    speech_fallback: config.speech_due(video, now),
                })
                .collect();
            self.deliver(&deliveries, config.action == WatchAction::Download)
                .await?;
        }
        Ok(())
    }

    // ── Handing videos to the queues ────────────────────────────────────────

    /// What the user chose for videos in the list.
    pub async fn handle_videos(
        &self,
        refs: Vec<WatchVideoRef>,
        action: WatchVideoAction,
    ) -> AppResult<WatchVideoResult> {
        if action == WatchVideoAction::Dismiss {
            for item in &refs {
                self.db
                    .settle_watch_video(&item.watch_id, &item.video_id, true, true)?;
            }
            self.changed();
            return Ok(WatchVideoResult::default());
        }
        let configs: HashMap<String, WatchConfig> = self
            .db
            .list_watches()?
            .into_iter()
            .filter_map(|w| Some((w.id, serde_json::from_str(&w.config_json).ok()?)))
            .collect();
        let mut videos = Vec::with_capacity(refs.len());
        for item in &refs {
            videos.extend(self.db.get_watch_video(&item.watch_id, &item.video_id)?);
        }
        let deliveries: Vec<_> = videos
            .iter()
            .filter_map(|video| {
                let download = action == WatchVideoAction::Download && video.wants_video;
                let transcript = action == WatchVideoAction::Transcript && video.wants_transcript;
                let config = configs.get(&video.watch_id)?;
                (download || transcript).then_some(Delivery {
                    config,
                    speech_fallback: config.transcript.speech_fallback,
                    video,
                    download,
                    automatic: false,
                    transcript,
                })
            })
            .collect();
        let result = self.deliver(&deliveries, true).await;
        self.changed();
        result
    }

    async fn deliver(
        &self,
        deliveries: &[Delivery<'_>],
        start: bool,
    ) -> AppResult<WatchVideoResult> {
        let settings = self.settings()?;
        let mut waiting = false;
        let mut failure = None;
        // A transcript may proceed once its download (if requested) was handed over.
        let mut ready: Vec<_> = deliveries.iter().map(|d| !d.download).collect();
        if deliveries.iter().any(|d| d.download) {
            let mut add = || {
                let mut pending: HashSet<_> = self
                    .queue
                    .list_items()?
                    .into_iter()
                    .filter(|item| {
                        matches!(
                            item.status,
                            QueueItemStatus::Queued | QueueItemStatus::Downloading
                        )
                    })
                    .map(|item| normalize_queue_url(&item.url))
                    .collect();
                let mut ids = Vec::new();
                for (delivery, ok) in deliveries.iter().zip(&mut ready) {
                    if !delivery.download {
                        continue;
                    }
                    match self.queue_download(delivery, &settings, &mut pending, &mut ids) {
                        Ok(()) => *ok = true,
                        Err(err) => {
                            failure.get_or_insert(err);
                        }
                    }
                }
                Ok(ids)
            };
            let result = if start {
                self.queue.add_unattended(add).await
            } else {
                add().map(|_| true)
            };
            match result {
                Ok(started) => waiting = !started,
                Err(err) => {
                    failure.get_or_insert(err);
                }
            }
        }

        let mut added = 0;
        let mut transcripts = Vec::new();
        for (delivery, ok) in deliveries.iter().zip(ready) {
            if !ok {
                continue;
            }
            if delivery.transcript {
                transcripts.push(delivery);
            } else {
                added += 1;
            }
        }
        if !transcripts.is_empty() {
            let mut add = || {
                let mut ids = Vec::new();
                for delivery in &transcripts {
                    match self.queue_transcript(
                        delivery.config,
                        delivery.video,
                        &settings,
                        delivery.speech_fallback,
                    ) {
                        Ok(id) => {
                            ids.push(id);
                            added += 1;
                        }
                        Err(err) => {
                            failure.get_or_insert(err);
                        }
                    }
                }
                Ok(ids)
            };
            let result = if start {
                self.transcripts.add_unattended(add).await
            } else {
                add().map(|_| true)
            };
            match result {
                Ok(started) => waiting |= !started,
                Err(err) => {
                    failure.get_or_insert(err);
                }
            }
        }

        if let Some(err) = failure {
            return Err(err);
        }
        Ok(WatchVideoResult { added, waiting })
    }

    fn queue_download(
        &self,
        delivery: &Delivery<'_>,
        settings: &AppSettings,
        pending: &mut HashSet<String>,
        ids: &mut Vec<String>,
    ) -> AppResult<()> {
        let video = delivery.video;
        let key = normalize_queue_url(&video.url);
        if !pending.contains(&key) {
            let item = self.queue.add_item_with_origin(
                QueueAddRequest {
                    url: video.url.clone(),
                    title: Some(video.title.clone()),
                    options: Some(delivery.config.download_options(&video.url, settings)),
                },
                delivery.automatic,
            )?;
            pending.insert(key);
            ids.push(item.id);
        }
        self.db
            .settle_watch_video(&video.watch_id, &video.video_id, true, false)
    }

    fn queue_transcript(
        &self,
        config: &WatchConfig,
        video: &WatchVideo,
        settings: &AppSettings,
        speech_fallback: bool,
    ) -> AppResult<String> {
        let mut request = config.transcript_request(&video.url, settings);
        request.speech_fallback = speech_fallback;
        let item = self.transcripts.add_item_with_watch(
            TranscriptQueueAddRequest {
                url: video.url.clone(),
                request: Some(request),
            },
            Some(video),
        )?;
        self.db
            .settle_watch_video(&video.watch_id, &video.video_id, false, true)?;
        Ok(item.id)
    }

    async fn retry_transcripts(
        &self,
        config: &WatchConfig,
        retries: &[TranscriptRetry],
        now: i64,
    ) -> AppResult<()> {
        let settings = self.settings()?;
        let add = || {
            let mut added = Vec::new();
            for retry in retries {
                let speech = config.speech_due(&retry.video, now);
                match self.db.retry_watch_transcript(retry, speech)? {
                    WatchRetry::Pending => {}
                    WatchRetry::Requeued(id) => {
                        self.transcripts.item_requeued(&id);
                        added.push(id);
                    }
                    WatchRetry::Missing => {
                        added.push(self.queue_transcript(
                            config,
                            &retry.video,
                            &settings,
                            speech,
                        )?);
                    }
                }
            }
            Ok(added)
        };
        if config.action == WatchAction::Queue {
            add()?;
        } else {
            self.transcripts.add_unattended(add).await?;
        }
        Ok(())
    }

    fn on_transcript_event(&self, event: &TranscriptEvent) {
        let (id, try_again) = match event {
            TranscriptEvent::ItemCompleted {
                item_id: Some(id),
                report,
                ..
            } => (id, has_no_transcript(report)),
            TranscriptEvent::ItemFailed {
                item_id: Some(id), ..
            } => (id, true),
            _ => return,
        };
        let _ = self.db.finish_watch_transcript(id, try_again);
    }
}

/// True when nothing was saved, most often because the video has no matching subtitles yet.
fn has_no_transcript(report: &TranscriptReport) -> bool {
    report.processed_count == Some(0)
        && report.existing_count.unwrap_or(0) == 0
        && !report
            .skipped
            .iter()
            .flatten()
            .any(|s| s.reason == "no_speech")
}

#[cfg(test)]
mod tests;
