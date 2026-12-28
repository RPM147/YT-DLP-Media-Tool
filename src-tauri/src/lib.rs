pub mod clipboard;
pub mod commands;
mod disk;
pub mod error;
#[cfg(windows)]
mod file_drop;
pub mod player;
pub mod power;
pub mod process;
pub mod queue;
pub mod speech;
pub mod storage;
pub mod studio;
pub mod tools;
pub mod transcripts;
mod trash;
pub mod tray;
pub mod watch;
pub mod ytdlp;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use serde::Serialize;
use tauri::Manager;
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, AppResult};
use crate::player::{
    FfplayHttpHeaders, FfplayLaunchResult, PlayerPreviewResolution, ResolvedFfplayStreams,
    resolve_html5_preview_with_headers,
};
use crate::queue::QueueManager;
use crate::storage::db::{Database, HistoryEntry};
use crate::storage::{
    AppLanguage, AppSettings, DATABASE_FILENAME, LEGACY_HISTORY_FILENAME, SETTINGS_FILENAME,
    default_app_data_dir, default_home_dir, load_or_init_settings, save_settings_to_path,
};
use crate::tools::updater::{
    AppUpdateCheckResult, AppUpdateDownloadEvent, AppUpdateDownloadResult, ToolInstallResult,
    build_http_client, check_official_app_update, download_and_verify_official_app_update,
    install_or_update_official_tool, latest_official_ytdlp_version, verify_staged_app_installer,
};
use crate::tools::{ToolKind, ToolSearchConfig, ToolsStatusReport, inspect_tools, require_tool};
use crate::transcripts::TranscriptQueueManager;
use crate::tray::{
    NoopOsSink, OsIntegrationSink, TauriOsSink, format_single_download_notification,
};
use crate::ytdlp::models::{
    CookieSource, DownloadOptions, DownloadProgressEvent, DownloadResult, PlaylistEntry,
    SearchResult, VideoInfo,
};
use crate::ytdlp::{ActiveDownloads, ResolvedYtDlpRuntime};

pub const APP_NAME: &str = "RPM's Media Tool";
pub const APP_ID: &str = "rpms.mediatool.downloader.3.0";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub app_id: String,
    pub platform: String,
}

pub fn build_app_info() -> AppInfo {
    AppInfo {
        name: APP_NAME.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        app_id: APP_ID.to_string(),
        platform: std::env::consts::OS.to_string(),
    }
}

fn resolve_startup_paths_with<F>(
    get_env: F,
    default_data_dir: PathBuf,
    default_home: PathBuf,
) -> (PathBuf, Option<PathBuf>)
where
    F: Fn(&str) -> Option<OsString>,
{
    let env_path = |key: &str| {
        get_env(key)
            .filter(|value| !value.to_string_lossy().trim().is_empty())
            .map(PathBuf::from)
    };
    match env_path("RPMS_DATA_DIR") {
        Some(dir) => (dir, env_path("RPMS_LEGACY_HOME")),
        None => (default_data_dir, Some(default_home)),
    }
}

struct CachedStream {
    url: String,
    headers: FfplayHttpHeaders,
    // Paired audio URL and the matching muxed alternative. Credentials
    // are always looked up by their own URL.
    fallback: Option<(String, String)>,
}

#[derive(Default)]
struct StreamHeaderCache {
    entries: VecDeque<CachedStream>,
}

impl StreamHeaderCache {
    const CAPACITY: usize = 32;

    fn update(&mut self, url: &str, headers: &FfplayHttpHeaders) {
        self.insert(url, headers, None);
    }

    fn insert(
        &mut self,
        url: &str,
        headers: &FfplayHttpHeaders,
        fallback: Option<(String, String)>,
    ) {
        self.entries.retain(|entry| entry.url != url);
        if headers.is_empty() && fallback.is_none() {
            return;
        }
        if self.entries.len() == Self::CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(CachedStream {
            url: url.to_owned(),
            headers: headers.clone(),
            fallback,
        });
    }

    fn get(&self, url: &str) -> Option<FfplayHttpHeaders> {
        self.entries
            .iter()
            .find(|entry| entry.url == url)
            .map(|entry| entry.headers.clone())
    }

    fn remember(&mut self, streams: &ResolvedFfplayStreams) {
        if let Some(url) = &streams.video_url {
            let fallback = streams
                .audio_url
                .as_ref()
                .zip(streams.muxed_fallback.as_ref())
                .map(|(audio, (muxed, _))| (audio.clone(), muxed.clone()));
            self.insert(url, &streams.video_headers, fallback);
        }
        if let Some(url) = &streams.audio_url {
            self.update(url, &streams.audio_headers);
        }
        if let Some((url, headers)) = &streams.muxed_fallback {
            self.update(url, headers);
        }
    }

    fn direct(&self, video: &str, audio: Option<&str>) -> ResolvedFfplayStreams {
        let muxed_fallback = self
            .entries
            .iter()
            .find(|entry| entry.url == video)
            .and_then(|entry| entry.fallback.as_ref())
            .filter(|(paired, _)| Some(paired.as_str()) == audio)
            .map(|(_, url)| (url.clone(), self.get(url).unwrap_or_default()));
        ResolvedFfplayStreams {
            video_url: Some(video.to_owned()),
            video_headers: self.get(video).unwrap_or_default(),
            audio_url: audio.map(str::to_owned),
            audio_headers: audio.and_then(|url| self.get(url)).unwrap_or_default(),
            muxed_fallback,
        }
    }
}

/// A cached preview can outlive its FFmpeg installation. Recheck before
/// deciding which URL and headers to pass to ffplay.
fn ffmpeg_for_playback(
    streams: &mut ResolvedFfplayStreams,
    config: &ToolSearchConfig,
) -> Option<PathBuf> {
    streams.audio_url.as_ref()?;
    let ffmpeg = require_tool(ToolKind::Ffmpeg, config).ok();
    if ffmpeg.is_none() {
        streams.use_muxed_fallback();
    }
    ffmpeg
}

/// Shared application state managed by Tauri across all IPC commands.
pub struct AppState {
    pub data_dir: PathBuf,
    pub managed_bin_dir: PathBuf,
    settings: Arc<RwLock<AppSettings>>,
    pub db: Database,
    pub clipboard_watcher: Arc<clipboard::ClipboardWatcher>,
    app_update_lock: tokio::sync::Mutex<()>,
    app_update_cancel: Mutex<Option<CancellationToken>>,
    verified_app_update: Mutex<Option<AppUpdateDownloadResult>>,
    tool_install_lock: tokio::sync::Mutex<()>,
    stream_headers: Mutex<StreamHeaderCache>,
    pub active_downloads: ActiveDownloads,
    pub sleep_inhibitor: Arc<power::SleepInhibitor>,
    os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>>,
    is_quitting: Arc<AtomicBool>,
    pub queue: Arc<QueueManager>,
    pub transcript_queue: Arc<TranscriptQueueManager>,
    pub speech: Arc<speech::SpeechManager>,
    pub studio: Arc<studio::StudioManager>,
    pub watch: Arc<watch::WatchManager>,
}

impl AppState {
    /// Initializes persistent settings, SQLite database (with legacy import),
    /// and persistent parallel download queue rooted at `data_dir`.
    pub fn initialize(data_dir: PathBuf, legacy_home: Option<&Path>) -> AppResult<Self> {
        let settings = load_or_init_settings(&data_dir, legacy_home)?;
        let db = Database::open(&data_dir.join(DATABASE_FILENAME))?;

        if let Some(home) = legacy_home {
            let legacy_history = home.join(LEGACY_HISTORY_FILENAME);
            let _ = db.import_legacy_history_once(&legacy_history, Some(settings.max_history))?;
        }

        let managed_bin_dir = data_dir.join("bin");
        let sleep_inhibitor = Arc::new(power::SleepInhibitor::new(
            settings.prevent_sleep_while_active,
        )?);
        let settings_shared = Arc::new(RwLock::new(settings));
        let active_downloads = ActiveDownloads::default();
        let os_sink_dyn: Arc<dyn OsIntegrationSink> = Arc::new(NoopOsSink);
        let os_sink = Arc::new(RwLock::new(os_sink_dyn));
        let speech = Arc::new(speech::SpeechManager::new(
            &data_dir,
            settings_shared.clone(),
        ));
        let transcript_queue = TranscriptQueueManager::new(
            db.clone(),
            Arc::clone(&settings_shared),
            managed_bin_dir.clone(),
            speech.clone(),
            sleep_inhibitor.clone(),
            Arc::clone(&os_sink),
        );
        let transcripts = transcript_queue.clone();
        let studio = Arc::new(studio::StudioManager::new(
            data_dir.clone(),
            speech.clone(),
            sleep_inhibitor.clone(),
        ));
        let studio_for_queue = studio.clone();
        let active_checks = watch::ActiveChecks::default();
        let checks_for_queue = active_checks.clone();
        let queue = QueueManager::new(
            db.clone(),
            Arc::clone(&settings_shared),
            data_dir.clone(),
            sleep_inhibitor.clone(),
            Arc::new(move || {
                transcripts.has_active_work()
                    || studio_for_queue.has_active_work()
                    || checks_for_queue.any()
            }),
            active_downloads.clone(),
            Arc::clone(&os_sink),
        );
        let watch = watch::WatchManager::new(
            db.clone(),
            Arc::clone(&settings_shared),
            managed_bin_dir.clone(),
            queue.clone(),
            transcript_queue.clone(),
            Arc::clone(&os_sink),
            active_checks,
        );

        Ok(Self {
            speech,
            data_dir,
            managed_bin_dir,
            clipboard_watcher: clipboard::ClipboardWatcher::new(
                settings_shared.clone(),
                os_sink.clone(),
            ),
            settings: settings_shared,
            db,
            app_update_lock: tokio::sync::Mutex::new(()),
            app_update_cancel: Mutex::new(None),
            verified_app_update: Mutex::new(None),
            tool_install_lock: tokio::sync::Mutex::new(()),
            stream_headers: Mutex::default(),
            active_downloads,
            sleep_inhibitor,
            os_sink,
            is_quitting: Arc::new(AtomicBool::new(false)),
            queue,
            transcript_queue,
            studio,
            watch,
        })
    }

    /// Attaches a concrete OS integration sink (system tray, taskbar progress, notifications).
    pub fn attach_os_sink(&self, sink: Arc<dyn OsIntegrationSink>) {
        if let Ok(mut guard) = self.os_sink.write() {
            *guard = sink;
        }
        if let Ok(settings) = self.settings.read() {
            self.clipboard_watcher
                .set_enabled(settings.clipboard_watcher_enabled);
        }
    }

    fn current_os_sink(&self) -> Arc<dyn OsIntegrationSink> {
        self.os_sink
            .read()
            .map(|guard| Arc::clone(&guard))
            .unwrap_or_else(|_| Arc::new(NoopOsSink))
    }

    pub fn mark_quitting(&self) {
        self.is_quitting.store(true, Ordering::SeqCst);
    }

    pub fn is_quitting(&self) -> bool {
        self.is_quitting.load(Ordering::SeqCst)
    }

    pub fn cancel_all_background_work(&self) {
        let _ = self.cancel_app_update_download();
        self.clipboard_watcher.stop();
        self.speech.shutdown();
        self.watch.shutdown();
        self.queue.cancel_all_nonblocking();
        self.transcript_queue.cancel_all_nonblocking();
        self.studio.cancel_all();
        let _ = self.active_downloads.cancel_all();
    }

    pub fn sync_window_visibility(&self, visible: bool, language: AppLanguage) {
        self.current_os_sink()
            .sync_window_visibility(visible, self.queue.is_running(), language);
    }

    /// Initializes production application state under `%APPDATA%/RPMsMediaTool`
    /// Isolated runs skip legacy import unless a separate source is explicitly supplied.
    pub fn initialize_default() -> AppResult<Self> {
        let (data_dir, legacy_home) = resolve_startup_paths_with(
            |key| std::env::var_os(key),
            default_app_data_dir(),
            default_home_dir(),
        );
        Self::initialize(data_dir, legacy_home.as_deref())
    }

    pub fn settings_path(&self) -> PathBuf {
        self.data_dir.join(SETTINGS_FILENAME)
    }

    pub fn get_settings(&self) -> AppResult<AppSettings> {
        self.settings
            .read()
            .map(|guard| guard.clone())
            .map_err(|_| AppError::Internal("Settings lock poisoned".to_string()))
    }

    pub fn export_settings_bundle(&self, path: &str) -> AppResult<storage::SettingsBundleSummary> {
        let path = storage::validate_settings_bundle_path(path)?;
        if path.exists()
            && let (Ok(target), Ok(live)) = (
                dunce::canonicalize(&path),
                dunce::canonicalize(self.settings_path()),
            )
            && target == live
        {
            return Err(AppError::Validation(
                "Choose a backup file separate from settings.json".into(),
            ));
        }
        storage::export_settings_bundle_to_path(
            &path,
            &self.get_settings()?,
            self.watch.export_backup()?,
        )
    }

    pub fn import_settings_bundle(
        &self,
        path: &str,
        mode: storage::SettingsImportMode,
    ) -> AppResult<storage::SettingsBundleImportResult> {
        let path = storage::validate_settings_bundle_path(path)?;
        let (mut result, watches) =
            storage::import_settings_bundle_from_path(&path, &self.get_settings()?, mode)?;
        result.settings = self.save_settings(result.settings)?;
        (result.watches_imported, result.watches_skipped) =
            self.watch.import_backup(watches, &result.settings)?;
        Ok(result)
    }

    pub fn save_settings(&self, incoming: AppSettings) -> AppResult<AppSettings> {
        let (saved, space_limit_changed) = {
            let mut guard = self
                .settings
                .write()
                .map_err(|_| AppError::Internal("Settings lock poisoned".to_string()))?;
            let saved = save_settings_to_path(&self.settings_path(), &incoming)?;
            let space_limit_changed = saved.min_free_space_gb != guard.min_free_space_gb;
            self.sleep_inhibitor
                .set_enabled(saved.prevent_sleep_while_active);
            *guard = saved.clone();
            self.clipboard_watcher
                .set_enabled(saved.clipboard_watcher_enabled);
            (saved, space_limit_changed)
        };
        if space_limit_changed {
            // Apply the new limit now instead of at the next minute.
            let queue = Arc::clone(&self.queue);
            tauri::async_runtime::spawn(async move {
                let _ = queue.check_free_space().await;
            });
        }
        self.current_os_sink()
            .sync_tray_state(self.queue.is_running(), saved.language);
        Ok(saved)
    }

    pub fn tool_search_config(&self) -> AppResult<ToolSearchConfig> {
        let custom_paths = self.get_settings()?.custom_tool_path_map();
        Ok(ToolSearchConfig::from_runtime(
            self.managed_bin_dir.clone(),
            custom_paths,
        ))
    }

    pub async fn probe_media_file(&self, path: &str) -> AppResult<studio::MediaProbeInfo> {
        let ffprobe = require_tool(ToolKind::Ffprobe, &self.tool_search_config()?)?;
        studio::probe_media_file(&ffprobe, path, None).await
    }

    pub async fn list_studio_encoders(&self) -> AppResult<Vec<studio::HardwareEncoderInfo>> {
        let ffmpeg = require_tool(ToolKind::Ffmpeg, &self.tool_search_config()?)?;
        self.studio.list_encoders(&ffmpeg).await
    }

    fn studio_tools(&self) -> AppResult<(PathBuf, PathBuf)> {
        let config = self.tool_search_config()?;
        let ffprobe = require_tool(ToolKind::Ffprobe, &config)?;
        let ffmpeg = require_tool(ToolKind::Ffmpeg, &config)?;
        if self.is_quitting() {
            return Err(AppError::Cancelled);
        }
        self.queue.cancel_countdown();
        Ok((ffprobe, ffmpeg))
    }

    pub async fn run_studio_chapter_split(
        &self,
        request: studio::ChapterSplitRequest,
        emit: impl FnMut(studio::StudioEvent) + Send,
    ) -> AppResult<studio::StudioJobResult> {
        let (ffprobe, ffmpeg) = self.studio_tools()?;
        self.studio
            .split_media_chapters(&ffprobe, &ffmpeg, request, emit)
            .await
    }

    pub async fn run_studio_compress(
        &self,
        request: studio::CompressTargetRequest,
        emit: impl FnMut(studio::StudioEvent) + Send,
    ) -> AppResult<studio::StudioJobResult> {
        let (ffprobe, ffmpeg) = self.studio_tools()?;
        self.studio
            .compress_media_target_size(&ffprobe, &ffmpeg, request, emit)
            .await
    }

    pub async fn run_studio_trim_clip(
        &self,
        request: studio::TrimClipRequest,
        emit: impl FnMut(studio::StudioEvent) + Send,
    ) -> AppResult<studio::StudioJobResult> {
        let (ffprobe, ffmpeg) = self.studio_tools()?;
        self.studio
            .trim_media_clip(&ffprobe, &ffmpeg, request, emit)
            .await
    }

    pub async fn run_studio_audio_extract(
        &self,
        request: studio::AudioExtractRequest,
        emit: impl FnMut(studio::StudioEvent) + Send,
    ) -> AppResult<studio::StudioJobResult> {
        let (ffprobe, ffmpeg) = self.studio_tools()?;
        self.studio
            .extract_media_audio(&ffprobe, &ffmpeg, request, emit)
            .await
    }

    pub async fn run_studio_create_subtitles(
        &self,
        request: studio::SubtitleCreateRequest,
        emit: impl FnMut(studio::StudioEvent) + Send,
    ) -> AppResult<studio::StudioJobResult> {
        let (ffprobe, ffmpeg) = self.studio_tools()?;
        self.studio
            .create_media_subtitles(&ffprobe, &ffmpeg, request, emit)
            .await
    }

    pub async fn run_studio_subtitles(
        &self,
        request: studio::SubtitleApplyRequest,
        emit: impl FnMut(studio::StudioEvent) + Send,
    ) -> AppResult<studio::StudioJobResult> {
        let (ffprobe, ffmpeg) = self.studio_tools()?;
        self.studio
            .apply_media_subtitles(&ffprobe, &ffmpeg, request, emit)
            .await
    }

    pub async fn run_studio_concat(
        &self,
        request: studio::ConcatClipsRequest,
        emit: impl FnMut(studio::StudioEvent) + Send,
    ) -> AppResult<studio::StudioJobResult> {
        let (ffprobe, ffmpeg) = self.studio_tools()?;
        self.studio
            .concat_media_clips(&ffprobe, &ffmpeg, request, emit)
            .await
    }

    pub fn cancel_studio_job(&self, job_id: &str) -> AppResult<bool> {
        self.studio.cancel_job(job_id)
    }

    pub async fn get_tools_status(&self) -> AppResult<ToolsStatusReport> {
        let config = self.tool_search_config()?;
        Ok(inspect_tools(&config).await)
    }

    /// Built per operation so a proxy change applies without restarting the app.
    fn http_client(&self) -> AppResult<reqwest::Client> {
        build_http_client(self.get_settings()?.proxy_url.as_deref())
    }

    pub async fn check_app_update(&self) -> AppResult<AppUpdateCheckResult> {
        check_official_app_update(&self.http_client()?, env!("CARGO_PKG_VERSION")).await
    }

    pub async fn get_latest_ytdlp_version(&self) -> AppResult<String> {
        latest_official_ytdlp_version(&self.http_client()?).await
    }

    pub async fn download_app_update(
        &self,
        mut on_event: impl FnMut(AppUpdateDownloadEvent) + Send,
    ) -> AppResult<AppUpdateDownloadResult> {
        let _guard = self.app_update_lock.try_lock().map_err(|_| {
            AppError::Validation("An application update is already in progress".into())
        })?;
        let http_client = self.http_client()?;
        let token = CancellationToken::new();
        self.verified_app_update
            .lock()
            .map_err(|_| AppError::Internal("Update state unavailable".into()))?
            .take();
        {
            let mut cancel = self
                .app_update_cancel
                .lock()
                .map_err(|_| AppError::Internal("Update cancellation unavailable".into()))?;
            if self.is_quitting() {
                return Err(AppError::Cancelled);
            }
            *cancel = Some(token.clone());
        }
        let result = download_and_verify_official_app_update(
            &http_client,
            env!("CARGO_PKG_VERSION"),
            &self.data_dir.join("updates"),
            token,
            |event| {
                // Publish success only after launch state is ready.
                if !matches!(event, AppUpdateDownloadEvent::Verified { .. }) {
                    on_event(event);
                }
            },
        )
        .await;
        self.app_update_cancel
            .lock()
            .map_err(|_| AppError::Internal("Update cancellation unavailable".into()))?
            .take();
        let result = result?;
        *self
            .verified_app_update
            .lock()
            .map_err(|_| AppError::Internal("Update state unavailable".into()))? =
            Some(result.clone());
        on_event(AppUpdateDownloadEvent::Verified {
            result: result.clone(),
        });
        Ok(result)
    }

    pub fn cancel_app_update_download(&self) -> AppResult<bool> {
        let cancel = self
            .app_update_cancel
            .lock()
            .map_err(|_| AppError::Internal("Update cancellation unavailable".into()))?;
        if let Some(token) = cancel.as_ref().filter(|t| !t.is_cancelled()) {
            token.cancel();
            return Ok(true);
        }
        Ok(false)
    }

    fn staged_app_update(&self) -> AppResult<AppUpdateDownloadResult> {
        self.verified_app_update
            .lock()
            .map_err(|_| AppError::Internal("Update state unavailable".into()))?
            .clone()
            .ok_or_else(|| AppError::Validation("No verified application update is ready".into()))
    }

    /// Hold this handle across the final hash check and CreateProcess. Windows
    /// rejects conflicting writers, replacements and deletions while it is open.
    #[cfg(windows)]
    fn lock_staged_app_installer(&self) -> AppResult<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        Ok(std::fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(self.staged_app_update()?.path)?)
    }

    pub fn prepare_verified_app_update_launch(&self) -> AppResult<PathBuf> {
        let staged = self.staged_app_update()?;
        let directory = dunce::canonicalize(self.data_dir.join("updates"))?;
        let path = Path::new(&staged.path);
        let canonical = dunce::canonicalize(path)?;
        if canonical.parent() != Some(directory.as_path()) || canonical != path {
            return Err(AppError::Validation("Unexpected installer location".into()));
        }
        verify_staged_app_installer(&canonical, &staged.sha256, &staged.installer_name)?;
        Ok(canonical)
    }

    pub async fn install_or_update_tool(&self, tool: ToolKind) -> AppResult<ToolInstallResult> {
        let _install_guard = self.tool_install_lock.lock().await;
        install_or_update_official_tool(&self.http_client()?, tool, &self.managed_bin_dir).await
    }

    pub fn list_history(
        &self,
        query: Option<&str>,
        limit: Option<u32>,
    ) -> AppResult<Vec<HistoryEntry>> {
        self.db.list_history(query, limit)
    }

    pub fn clear_history(&self) -> AppResult<usize> {
        self.db.clear_history()
    }

    pub fn resolve_ytdlp_runtime(&self) -> AppResult<ResolvedYtDlpRuntime> {
        let config = self.tool_search_config()?;
        let mut runtime = ResolvedYtDlpRuntime::discover(&config)?;
        let settings = self.get_settings()?;
        runtime.paths.download_archive_path = Some(storage::resolve_download_archive_path(
            &self.data_dir,
            &settings,
        ));
        runtime.paths.proxy_url = settings.proxy_url;
        Ok(runtime)
    }

    pub fn download_archive_path(&self) -> AppResult<PathBuf> {
        Ok(storage::resolve_download_archive_path(
            &self.data_dir,
            &self.get_settings()?,
        ))
    }

    pub async fn get_info(
        &self,
        url: &str,
        cookie_source: Option<CookieSource>,
    ) -> AppResult<VideoInfo> {
        let runtime = self.resolve_ytdlp_runtime()?;
        let cookies = cookie_source.unwrap_or_default();
        ytdlp::get_info(url, &cookies, &runtime, None).await
    }

    pub async fn get_playlist_entries(
        &self,
        url: &str,
        cookie_source: Option<CookieSource>,
    ) -> AppResult<Vec<PlaylistEntry>> {
        let runtime = self.resolve_ytdlp_runtime()?;
        let cookies = cookie_source.unwrap_or_default();
        ytdlp::get_playlist_entries(url, &cookies, &runtime, None).await
    }

    pub async fn search_youtube(
        &self,
        query: &str,
        limit: Option<u32>,
        cookie_source: Option<CookieSource>,
    ) -> AppResult<Vec<SearchResult>> {
        let runtime = self.resolve_ytdlp_runtime()?;
        let cookies = cookie_source.unwrap_or_default();
        ytdlp::search_youtube(query, limit.unwrap_or(10), &cookies, &runtime, None).await
    }

    pub async fn download_media<F>(
        &self,
        options: DownloadOptions,
        on_event: F,
    ) -> AppResult<DownloadResult>
    where
        F: FnMut(DownloadProgressEvent) + Send,
    {
        self.queue.cancel_countdown();
        let _sleep = self.sleep_inhibitor.acquire();
        let runtime = self.resolve_ytdlp_runtime()?;
        let settings = self.get_settings()?;
        let result = ytdlp::run_download(
            &options,
            &runtime,
            &self.db,
            settings.max_history,
            &self.active_downloads,
            on_event,
        )
        .await;

        let latest_settings = self.get_settings().unwrap_or(settings);
        if latest_settings.notify_on_complete {
            match &result {
                Ok(dl) => {
                    let media_title = dl
                        .items
                        .first()
                        .map(|item| item.title.as_str())
                        .unwrap_or(options.url.as_str());
                    let (title, body) = format_single_download_notification(
                        latest_settings.language,
                        media_title,
                        None,
                    );
                    self.current_os_sink().notify(&title, &body);
                }
                Err(AppError::Cancelled) => {}
                Err(err) => {
                    let err_text = err.to_string();
                    let (title, body) = format_single_download_notification(
                        latest_settings.language,
                        &options.url,
                        Some(&err_text),
                    );
                    self.current_os_sink().notify(&title, &body);
                }
            }
        }

        result
    }

    pub fn cancel_download(&self, download_id: &str) -> AppResult<bool> {
        self.active_downloads.cancel(download_id)
    }

    pub async fn resolve_player_preview(
        &self,
        url: &str,
        cookie_source: Option<CookieSource>,
    ) -> AppResult<PlayerPreviewResolution> {
        let runtime = self.resolve_ytdlp_runtime()?;
        Ok(self
            .resolve_preview_with_headers(url, cookie_source, &runtime)
            .await?
            .0)
    }

    fn header_cache(&self) -> AppResult<MutexGuard<'_, StreamHeaderCache>> {
        self.stream_headers
            .lock()
            .map_err(|_| AppError::Internal("Stream header cache lock poisoned".into()))
    }

    async fn resolve_preview_with_headers(
        &self,
        url: &str,
        cookie_source: Option<CookieSource>,
        runtime: &ResolvedYtDlpRuntime,
    ) -> AppResult<(PlayerPreviewResolution, ResolvedFfplayStreams)> {
        let cookies = cookie_source.unwrap_or_default();
        let info = ytdlp::get_info(url, &cookies, runtime, None).await?;
        let (mut preview, mut streams) =
            resolve_html5_preview_with_headers(&info, &cookies, runtime.paths.proxy_url.as_deref());
        self.header_cache()?.remember(&streams);
        if runtime.paths.ffmpeg_location.is_none() {
            streams.use_muxed_fallback();
            preview.ffplay_stream_url.clone_from(&streams.video_url);
            preview.ffplay_audio_url.clone_from(&streams.audio_url);
        }
        Ok((preview, streams))
    }

    pub async fn launch_ffplay(
        &self,
        target: &str,
        window_title: Option<&str>,
        cookie_source: Option<CookieSource>,
        is_direct_stream: bool,
        audio_url: Option<&str>,
        start_seconds: Option<f64>,
    ) -> AppResult<FfplayLaunchResult> {
        player::validate_start_seconds(start_seconds)?;
        let trimmed = target.trim();
        let explicit_audio = audio_url.map(str::trim).filter(|s| !s.is_empty());
        let local = !trimmed.is_empty() && Path::new(trimmed).is_file();
        let proxy_url = self.get_settings()?.proxy_url;
        // Reject unsupported proxies before even starting yt-dlp for a page URL.
        if !local || explicit_audio.is_some_and(player::is_http_target) {
            player::validate_ffplay_proxy(proxy_url.as_deref())?;
        }
        let config = self.tool_search_config()?;
        let ffplay_path = require_tool(ToolKind::Ffplay, &config)?;
        let (mut streams, preview) = if local {
            let streams = ResolvedFfplayStreams {
                video_url: Some(trimmed.to_owned()),
                audio_url: explicit_audio.map(str::to_owned),
                ..Default::default()
            };
            (streams, None)
        } else if is_direct_stream {
            (self.header_cache()?.direct(trimmed, explicit_audio), None)
        } else {
            // Use the same proxy for page resolution and playback even if settings change.
            let mut runtime = ResolvedYtDlpRuntime::discover(&config)?;
            runtime.paths.proxy_url = proxy_url.clone();
            let (preview, mut streams) = self
                .resolve_preview_with_headers(trimmed, cookie_source, &runtime)
                .await?;
            if let Some(url) = explicit_audio {
                streams.audio_url = Some(url.to_owned());
                streams.audio_headers = self.header_cache()?.get(url).unwrap_or_default();
            }
            (streams, Some(preview))
        };
        let ffmpeg = ffmpeg_for_playback(&mut streams, &config);
        let stream_url = streams.video_url.as_deref().ok_or_else(|| {
            AppError::Validation(
                preview
                    .as_ref()
                    .and_then(|p| p.warning_message.clone())
                    .unwrap_or_else(|| "No playable stream URL found for ffplay".to_string()),
            )
        })?;
        let title = window_title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| preview.as_ref().map(|p| p.title.as_str()));
        if let (Some(audio), Some(ffmpeg)) = (streams.audio_url.as_deref(), ffmpeg) {
            return player::launch_ffplay_split(
                &ffplay_path,
                &ffmpeg,
                stream_url,
                audio,
                title,
                Some(&streams.video_headers),
                Some(&streams.audio_headers),
                start_seconds,
                proxy_url.as_deref(),
            );
        }

        player::launch_ffplay(
            &ffplay_path,
            stream_url,
            title,
            Some(&streams.video_headers),
            start_seconds,
            proxy_url.as_deref(),
        )
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // Windows may run the startup entry after the user has already opened the app.
            if !tray::is_hidden_start(&args) {
                tray::show_main_window(app)
            }
        }))
        // Used from Rust only. The entry carries the product name, which the uninstaller removes.
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .arg(tray::HIDDEN_START_ARG)
                .build(),
        )
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let state = AppState::initialize_default()
                .map_err(|err| std::io::Error::other(err.to_string()))?;
            app.manage(state);
            #[cfg(windows)]
            file_drop::register(app.handle());

            let tray_handles = match tray::setup_tray(app) {
                Ok(handles) => Some(handles),
                Err(err) => {
                    eprintln!("Warning: failed to initialize system tray: {err}");
                    None
                }
            };

            let has_tray = tray_handles.is_some();
            let state = app.state::<AppState>();
            state.attach_os_sink(Arc::new(TauriOsSink::new(
                app.handle().clone(),
                tray_handles,
            )));
            state.watch.spawn_background();

            // The window is created hidden. Without a tray icon nothing could bring it back.
            if has_tray && tray::is_hidden_start(std::env::args()) {
                tray::hide_main_window(app.handle());
            } else {
                tray::show_main_window(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            tray::handle_window_event(window, event);
        })
        .invoke_handler(tauri::generate_handler![
            commands::studio::probe_media_file,
            commands::studio::studio_media_exists,
            commands::studio::list_studio_encoders,
            commands::studio::run_studio_chapter_split,
            commands::studio::run_studio_compress,
            commands::studio::run_studio_trim_clip,
            commands::studio::run_studio_audio_extract,
            commands::studio::run_studio_create_subtitles,
            commands::studio::run_studio_subtitles,
            commands::studio::run_studio_concat,
            commands::studio::cancel_studio_job,
            commands::get_app_info,
            commands::get_autostart,
            commands::set_autostart,
            commands::open_local_output,
            commands::download_app_update,
            commands::cancel_app_update_download,
            commands::launch_verified_app_update,
            commands::subscribe_clipboard_events,
            commands::get_tools_status,
            commands::check_app_update,
            commands::get_latest_ytdlp_version,
            commands::install_or_update_tool,
            commands::speech::get_speech_status,
            commands::speech::install_speech_model,
            commands::speech::cancel_speech_install,
            commands::speech::remove_speech_model,
            commands::get_settings,
            commands::save_settings,
            commands::export_settings_bundle,
            commands::import_settings_bundle,
            commands::list_history,
            commands::history::check_history_files,
            commands::history::remove_history_entry,
            commands::clear_history,
            commands::ytdlp::get_info,
            commands::ytdlp::get_playlist_entries,
            commands::ytdlp::search_youtube,
            commands::ytdlp::download_media,
            commands::ytdlp::cancel_download,
            commands::ytdlp::detect_browser_profiles,
            commands::queue::list_queue,
            commands::queue::get_queue_snapshot,
            commands::queue::get_download_archive_status,
            commands::queue::clear_download_archive,
            commands::queue::set_post_queue_action,
            commands::queue::cancel_post_queue_action,
            commands::queue::add_queue_item,
            commands::queue::add_queue_items,
            commands::queue::import_queue_batch_text,
            commands::queue::import_queue_batch_file,
            commands::queue::export_queue_batch_file,
            commands::queue::import_queue_drop,
            commands::queue::remove_queue_item,
            commands::queue::clear_queue,
            commands::queue::reorder_queue,
            commands::queue::retry_queue_item,
            commands::queue::release_queue_item,
            commands::queue::retry_failed_queue_items,
            commands::queue::start_queue,
            commands::queue::stop_queue,
            commands::queue::cancel_queue_item,
            commands::queue::subscribe_queue_events,
            commands::queue::schedule_queue,
            commands::queue::cancel_queue_schedule,
            commands::queue::get_queue_schedule,
            commands::player::resolve_player_preview,
            commands::player::launch_ffplay,
            commands::transcripts::export_merged_transcripts,
            commands::transcripts::run_transcript,
            commands::transcripts::cancel_transcript_run,
            commands::transcripts::list_transcript_queue,
            commands::transcripts::get_transcript_queue_snapshot,
            commands::transcripts::add_transcript_queue_item,
            commands::transcripts::add_transcript_queue_items,
            commands::transcripts::remove_transcript_queue_item,
            commands::transcripts::clear_transcript_queue,
            commands::transcripts::reorder_transcript_queue,
            commands::transcripts::retry_transcript_queue_item,
            commands::transcripts::retry_failed_transcript_queue_items,
            commands::transcripts::start_transcript_queue,
            commands::transcripts::stop_transcript_queue,
            commands::transcripts::cancel_transcript_queue_item,
            commands::transcripts::subscribe_transcript_events,
            commands::transcripts::list_transcript_jobs,
            commands::transcripts::delete_transcript_job,
            commands::transcripts::clear_transcript_jobs,
            commands::transcripts::list_transcript_files,
            commands::transcripts::read_transcript_preview,
            commands::transcripts::search_transcripts,
            commands::watch::get_watch_snapshot,
            commands::watch::subscribe_watch_events,
            commands::watch::add_watch,
            commands::watch::update_watch,
            commands::watch::remove_watch,
            commands::watch::check_watches,
            commands::watch::handle_watch_videos,
        ])
        .build(tauri::generate_context!())
        .expect("error while building RPM's Media Tool");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event
            && let Some(state) = app_handle.try_state::<AppState>()
        {
            state.mark_quitting();
            state.cancel_all_background_work();
            // Let cancelled ProcessSpec jobs reap their children and drop temporary files
            // before Tauri exits the process.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while state.transcript_queue.has_active_work() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{AppLanguage, LEGACY_SETTINGS_FILENAME, ThemeMode};
    use std::fs;
    use tempfile::tempdir;

    #[tokio::test]
    async fn shutdown_cancels_a_live_studio_job() {
        use process::fixtures::media_stub;
        let dir = tempdir().unwrap();
        let state = AppState::initialize(dir.path().into(), None).unwrap();
        let marker = dir.path().join("pids");
        let input = dir.path().join("input.mp4");
        fs::write(&input, "video").unwrap();
        let probe = media_stub(dir.path(), "studio_probe", &[]);
        let ffmpeg = media_stub(dir.path(), "studio_ffmpeg_slow", &[&marker]);
        let mut settings = state.get_settings().unwrap();
        for (kind, path) in [(ToolKind::Ffprobe, probe), (ToolKind::Ffmpeg, ffmpeg)] {
            settings
                .custom_tool_paths
                .insert(kind, path.display().to_string());
        }
        state.save_settings(settings).unwrap();
        let request = studio::ChapterSplitRequest {
            input_path: input.display().to_string(),
            output_dir: None,
            chapter_indices: vec![0],
            job_id: Some("shutdown".into()),
        };
        let shutdown = async {
            tokio::time::timeout(std::time::Duration::from_secs(20), async {
                while !marker.exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            assert!(state.studio.has_active_work());
            state.cancel_all_background_work();
        };
        let (result, ()) = tokio::join!(state.run_studio_chapter_split(request, |_| {}), shutdown);
        assert!(matches!(result, Err(AppError::Cancelled)));
        assert!(!state.studio.has_active_work());
        assert_eq!(state.sleep_inhibitor.active_count(), 0);
        assert!(
            !dir.path()
                .read_dir()
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().contains(".part."))
        );
    }

    #[test]
    fn app_update_launch_requires_verified_local_bytes_and_shutdown_cancels() {
        let dir = tempdir().unwrap();
        let state = AppState::initialize(dir.path().into(), None).unwrap();
        assert!(state.prepare_verified_app_update_launch().is_err());
        let updates = dir.path().join("updates");
        fs::create_dir(&updates).unwrap();
        let path = updates.join("test-setup.exe");
        fs::write(&path, b"fixture").unwrap();
        let path = dunce::canonicalize(path).unwrap();
        *state.verified_app_update.lock().unwrap() = Some(AppUpdateDownloadResult {
            version: "3.5.1".into(),
            latest_tag: "v3.5.1".into(),
            installer_name: "test-setup.exe".into(),
            path: path.display().to_string(),
            sha256: tools::updater::compute_file_sha256(&path).unwrap(),
            size_bytes: 7,
        });
        #[cfg(windows)]
        let read_guard = state.lock_staged_app_installer().unwrap();
        assert_eq!(state.prepare_verified_app_update_launch().unwrap(), path);
        #[cfg(windows)]
        {
            assert!(fs::write(&path, b"changed").is_err());
            assert!(fs::remove_file(&path).is_err());
            drop(read_guard);
        }
        fs::write(&path, b"changed").unwrap();
        assert!(matches!(
            state.prepare_verified_app_update_launch(),
            Err(AppError::ChecksumMismatch { .. })
        ));
        let token = CancellationToken::new();
        *state.app_update_cancel.lock().unwrap() = Some(token.clone());
        state.cancel_all_background_work();
        assert!(token.is_cancelled());
        assert!(!state.cancel_app_update_download().unwrap());
    }

    pub fn set_tool_stubs(settings: &mut crate::storage::AppSettings) {
        for tool in crate::tools::ToolKind::ALL {
            settings.custom_tool_paths.insert(
                tool,
                process::fixtures::process_stub_exe()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }

    #[tokio::test]
    async fn single_and_queued_downloads_share_the_configured_archive() {
        let dir = tempdir().unwrap();
        let state = AppState::initialize(dir.path().to_owned(), None).unwrap();
        let mut settings = state.get_settings().unwrap();
        set_tool_stubs(&mut settings);
        let stub = process::fixtures::media_stub(dir.path(), "archive", &[]);
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, stub.to_string_lossy().into_owned());
        settings.download_archive_path = Some("archive/custom.txt".into());
        settings.use_download_archive = true;
        settings.download_path = dir.path().join("output").to_string_lossy().into_owned();
        let saved = state.save_settings(settings).unwrap();
        let options = DownloadOptions {
            url: "https://example.org/media".into(),
            output_dir: saved.download_path,
            use_download_archive: true,
            ..Default::default()
        };
        let result = state.download_media(options, |_| {}).await.unwrap();
        assert_eq!(result.skipped_archive_count, 2);
        let archive = dir.path().join("archive/custom.txt");
        assert_eq!(storage::clear_download_archive(&archive).unwrap(), 1);
        state
            .queue
            .import_batch_text("https://example.org/media", None)
            .unwrap();
        state.queue.start().await.unwrap();
        state.queue.wait_until_idle().await;
        assert_eq!(state.queue.summary().unwrap().done, 1);
        assert_eq!(
            storage::inspect_download_archive(&archive)
                .unwrap()
                .entry_count,
            1
        );
        assert!(!dir.path().join(storage::DOWNLOAD_ARCHIVE_FILENAME).exists());
        assert!(state.list_history(None, None).unwrap().is_empty());
    }

    #[test]
    fn saving_preferences_updates_live_guards_and_archive_paths() {
        let dir = tempdir().unwrap();
        let state = AppState::initialize(dir.path().to_owned(), None).unwrap();
        let mut settings = state.get_settings().unwrap();
        set_tool_stubs(&mut settings);
        settings.prevent_sleep_while_active = false;
        settings.download_archive_path = Some("custom/path.txt".into());
        let mut saved = state.save_settings(settings).unwrap();
        let _guard = state.sleep_inhibitor.acquire();
        assert!(!state.sleep_inhibitor.is_preventing_sleep());
        saved.prevent_sleep_while_active = true;
        state.save_settings(saved).unwrap();
        assert!(state.sleep_inhibitor.is_preventing_sleep());
        let path = dir.path().join("custom/path.txt");
        assert_eq!(
            state
                .resolve_ytdlp_runtime()
                .unwrap()
                .paths
                .download_archive_path,
            Some(path)
        );
    }

    #[test]
    fn startup_paths_ignore_blank_overrides() {
        let data = PathBuf::from("data");
        let home = PathBuf::from("home");
        for blank in ["", "  ", "\t\n"] {
            let resolve = |dir: &str, legacy: &str| {
                resolve_startup_paths_with(
                    |name| Some(if name == "RPMS_DATA_DIR" { dir } else { legacy }.into()),
                    data.clone(),
                    home.clone(),
                )
            };
            assert_eq!(resolve(blank, "other"), (data.clone(), Some(home.clone())));
            assert_eq!(
                resolve("isolated", blank),
                (PathBuf::from("isolated"), None)
            );
        }
    }

    #[tokio::test]
    async fn startup_imports_only_the_selected_legacy_settings_and_history() {
        for (isolated, explicit_home) in
            [(false, false), (true, false), (true, true), (false, true)]
        {
            let root = tempdir().unwrap();
            let data = root.path().join("data");
            let other_data = root.path().join("isolated");
            let home = root.path().join("home");
            let other_home = root.path().join("other");
            for (dir, label) in [(&home, "default"), (&other_home, "custom")] {
                fs::create_dir(dir).unwrap();
                fs::write(
                    dir.join(LEGACY_SETTINGS_FILENAME),
                    serde_json::json!({"download_path": label}).to_string(),
                )
                .unwrap();
                fs::write(
                    dir.join(LEGACY_HISTORY_FILENAME),
                    serde_json::json!([{"title": label, "url": "https://example.com/video"}])
                        .to_string(),
                )
                .unwrap();
            }
            let (dir, legacy) = resolve_startup_paths_with(
                |key| match key {
                    "RPMS_DATA_DIR" if isolated => Some(other_data.clone().into_os_string()),
                    "RPMS_LEGACY_HOME" if explicit_home => {
                        Some(other_home.clone().into_os_string())
                    }
                    _ => None,
                },
                data.clone(),
                home.clone(),
            );
            assert_eq!(dir, if isolated { other_data } else { data });
            let expected = match (isolated, explicit_home) {
                (false, _) => Some((home, "default")),
                (true, true) => Some((other_home, "custom")),
                (true, false) => None,
            };
            assert_eq!(legacy.as_ref(), expected.as_ref().map(|(path, _)| path));
            let state = AppState::initialize(dir, legacy.as_deref()).unwrap();
            let settings = state.get_settings().unwrap();
            assert_eq!(settings.cookie_source, CookieSource::None);
            let history = state.list_history(None, None).unwrap();
            if let Some((_, label)) = expected {
                assert_eq!(settings.download_path, label);
                assert_eq!(history.len(), 1);
                assert_eq!(history[0].title, label);
            } else {
                assert_eq!(settings, AppSettings::default());
                assert!(history.is_empty());
            }
        }
    }

    #[test]
    fn stream_header_cache_is_bounded_and_clears_stale_entries() {
        let mut cache = StreamHeaderCache::default();
        let headers = FfplayHttpHeaders {
            cookie: Some("sid=a".into()),
            ..Default::default()
        };
        for i in 0..=32 {
            cache.update(&i.to_string(), &headers);
        }
        assert_eq!(cache.entries.len(), 32);
        assert_eq!(cache.get("0"), None);
        assert_eq!(cache.get("1"), Some(headers));
        cache.update("1", &FfplayHttpHeaders::default());
        assert_eq!(cache.get("1"), None);
    }

    #[test]
    fn app_info_has_expected_metadata() {
        let info = build_app_info();
        assert_eq!(info.name, "RPM's Media Tool");
        assert_eq!(info.version, "3.7.0");
        assert_eq!(info.app_id, "rpms.mediatool.downloader.3.0");
        assert!(!info.platform.is_empty());
    }

    #[tokio::test]
    async fn missing_ffmpeg_uses_muxed_preview_and_cached_fallback_with_own_headers() {
        let work = tempdir().unwrap();
        let page = "https://example.org/page";
        let muxed = "https://cdn.example/muxed";
        let video = "https://cdn.example/video";
        let audio = "https://cdn.example/audio";
        let file = work.path().join("info.json");
        fs::write(&file, serde_json::json!({"title":"Page","webpage_url":page,"formats":[
            {"format_id":"m","url":muxed,"height":360,"vcodec":"avc1","acodec":"aac","http_headers":{"Cookie":"m"}},
            {"format_id":"v","url":video,"height":1080,"vcodec":"avc1","acodec":"none","http_headers":{"Cookie":"v"}},
            {"format_id":"a","url":audio,"vcodec":"none","acodec":"aac","http_headers":{"Cookie":"a"}}
        ]}).to_string()).unwrap();
        let stub = process::fixtures::media_stub(work.path(), "info", &[&file]);
        let config = ToolSearchConfig {
            custom_paths: [(ToolKind::YtDlp, stub.clone())].into(),
            app_local_dirs: vec![],
            managed_bin_dir: work.path().join("bin"),
            system_path_dirs: vec![],
        };
        let state = AppState::initialize(work.path().join("data"), None).unwrap();
        let mut runtime = ResolvedYtDlpRuntime::discover(&config).unwrap();
        let (preview, streams) = state
            .resolve_preview_with_headers(page, None, &runtime)
            .await
            .unwrap();
        assert_eq!(preview.ffplay_stream_url.as_deref(), Some(muxed));
        assert_eq!(preview.ffplay_stream_url, streams.video_url);
        assert!(preview.ffplay_audio_url.is_none() && streams.audio_url.is_none());
        assert_eq!(streams.video_headers.cookie.as_deref(), Some("m"));

        runtime.paths.ffmpeg_location = Some(stub);
        let (preview, pair) = state
            .resolve_preview_with_headers(page, None, &runtime)
            .await
            .unwrap();
        assert_eq!(preview.ffplay_stream_url.as_deref(), Some(video));
        assert_eq!(preview.ffplay_audio_url.as_deref(), Some(audio));
        let mut cache = state.header_cache().unwrap();
        let mut reused = cache.direct(video, Some(audio));
        assert_eq!(reused, pair);
        assert!(ffmpeg_for_playback(&mut reused, &config).is_none());
        assert_eq!(reused, streams);
        assert!(
            cache
                .direct(video, Some("https://example.org/other"))
                .muxed_fallback
                .is_none()
        );
        cache.remember(&ResolvedFfplayStreams {
            video_url: Some(video.into()),
            ..Default::default()
        });
        assert!(cache.direct(video, Some(audio)).muxed_fallback.is_none());
    }

    #[tokio::test]
    async fn preview_and_page_launch_forward_private_headers_to_native_player_inputs() {
        // Batch files cannot faithfully receive CRLF-delimited arguments on Windows.
        let work = tempdir().unwrap();
        let stub = work
            .path()
            .join(format!("player_stub{}", std::env::consts::EXE_SUFFIX));
        process::fixtures::compile_stub("player_stub.rs", &stub);
        let state = AppState::initialize(work.path().join("data"), None).unwrap();
        let mut settings = state.get_settings().unwrap();
        for tool in [ToolKind::YtDlp, ToolKind::Ffplay, ToolKind::Ffmpeg] {
            settings
                .custom_tool_paths
                .insert(tool, stub.to_string_lossy().into_owned());
        }
        state.save_settings(settings).unwrap();

        async fn read_record(stub: &Path) -> String {
            let log = stub.with_extension("log");
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                while !log.is_file() {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("native player did not write argv");
            let record = fs::read_to_string(&log).unwrap();
            fs::remove_file(log).unwrap();
            record
        }

        let page = "https://example.com/page";
        let video = "https://cdn.example/video";
        let audio = "https://cdn.example/audio";
        let video_block = "Cookie: sid=video&x=y\r\nReferer: https://example.com/page\r\n";
        let audio_block = "Cookie: sid=base\r\nReferer: https://example.com/audio\r\n";
        for split in [false, true] {
            let mut formats = vec![serde_json::json!({
                "format_id": "v", "ext": "mp4", "url": video, "vcodec": "avc1",
                "acodec": if split { "none" } else { "mp4a" },
                "http_headers": { "Cookie": "sid=video&x=y" }
            })];
            if split {
                formats.push(serde_json::json!({
                    "format_id": "a", "url": audio, "vcodec": "none", "acodec": "mp4a",
                    "http_headers": { "User-Agent": "Audio Agent", "Referer": "https://example.com/audio" }
                }));
            }
            let info = serde_json::json!({
                "title": "Page", "webpage_url": page, "formats": formats,
                "http_headers": { "cookie": "sid=base", "referer": page, "user-agent": "Base Agent" }
            });
            fs::write(stub.with_extension("json"), info.to_string()).unwrap();
            let preview = state.resolve_player_preview(page, None).await.unwrap();
            assert_eq!(preview.ffplay_stream_url.as_deref(), Some(video));
            assert_eq!(preview.ffplay_audio_url.as_deref(), split.then_some(audio));
            assert!(!serde_json::to_string(&preview).unwrap().contains("sid="));

            let proxy = "http://alice:secret@localhost:8000";
            for direct in [true, false] {
                let mut settings = state.get_settings().unwrap();
                settings.proxy_url = direct.then(|| proxy.into());
                state.save_settings(settings).unwrap();
                let target = if direct { video } else { page };
                let paired = if direct {
                    preview.ffplay_audio_url.as_deref()
                } else {
                    None
                };
                let launched = state
                    .launch_ffplay(target, None, None, direct, paired, None)
                    .await
                    .unwrap();
                assert_eq!(launched.split_muxed, split);
                let returned = serde_json::to_string(&launched).unwrap();
                assert!(
                    !returned.contains("sid=")
                        && !returned.contains("alice")
                        && !returned.contains("secret")
                );
                if direct && !split {
                    assert!(
                        launched
                            .args
                            .windows(2)
                            .any(|pair| pair == ["-http_proxy", "<redacted>"])
                    );
                }
                let record = read_record(&stub).await;
                let inputs = if split {
                    let (consumer, producer) = record.split_once("\0\0").unwrap();
                    assert!(consumer.ends_with("-i\0pipe:0"));
                    assert!(!consumer.contains("-http_proxy"));
                    assert!(!consumer.contains("Agent") && !consumer.contains("-headers"));
                    assert!(producer.contains(&format!(
                        "-user_agent\0Audio Agent\0-headers\0{audio_block}\0-i\0{audio}"
                    )));
                    producer
                } else {
                    assert!(launched.args.iter().any(
                        |s| s == "Cookie: <redacted>\r\nReferer: https://example.com/page\r\n"
                    ));
                    &record
                };
                let mut remaining = inputs;
                for _ in 0..if split { 2 } else { 1 } {
                    let (before_input, rest) = remaining.split_once("-i\0").unwrap();
                    assert_eq!(
                        before_input
                            .matches(&format!("-http_proxy\0{proxy}\0"))
                            .count(),
                        usize::from(direct)
                    );
                    remaining = rest;
                }
                assert!(!remaining.contains("-http_proxy"));
                assert!(inputs.contains(&format!(
                    "-user_agent\0Base Agent\0-headers\0{video_block}\0-i\0{video}"
                )));
            }
        }

        // An explicit audio URL must never inherit a different track's credentials.
        let other = "https://cdn.example/other";
        state
            .launch_ffplay(page, None, None, false, Some(other), None)
            .await
            .unwrap();
        let record = read_record(&stub).await;
        assert!(record.ends_with("pipe:1"));
        assert!(record.contains(&format!("-i\0{other}")));
        assert!(!record.contains("sid=base"));

        // A previously resolved override uses its own headers, not the page's paired audio.
        let page_info = fs::read(stub.with_extension("json")).unwrap();
        fs::write(
            stub.with_extension("json"),
            serde_json::json!({"url": other, "http_headers": {"Cookie": "sid=other"}}).to_string(),
        )
        .unwrap();
        state.resolve_player_preview(page, None).await.unwrap();
        fs::write(stub.with_extension("json"), page_info).unwrap();
        state
            .launch_ffplay(page, None, None, false, Some(other), None)
            .await
            .unwrap();
        let record = read_record(&stub).await;
        assert!(record.contains(&format!("-headers\0Cookie: sid=other\r\n\0-i\0{other}")));
        assert!(!record.contains("sid=base"));

        // The same URL may later be resolved without authentication.
        fs::write(
            stub.with_extension("json"),
            serde_json::json!({"url": video}).to_string(),
        )
        .unwrap();
        state.resolve_player_preview(page, None).await.unwrap();
        state
            .launch_ffplay(video, None, None, true, None, None)
            .await
            .unwrap();
        let record = read_record(&stub).await;
        assert!(!record.contains("-headers") && !record.contains("-user_agent"));
    }

    #[tokio::test]
    async fn player_reads_current_proxy_and_rejects_socks_before_page_resolution() {
        let work = tempdir().unwrap();
        let state = AppState::initialize(work.path().join("data"), None).unwrap();
        let mut settings = state.get_settings().unwrap();
        let page = "https://example.org/page";
        let file = work.path().join("info.json");
        fs::write(
            &file,
            r#"{"title":"Page","url":"https://cdn.example/media.mp4"}"#,
        )
        .unwrap();
        let stub = process::fixtures::media_stub(work.path(), "info", &[&file]);
        for tool in [ToolKind::YtDlp, ToolKind::Ffplay, ToolKind::Ffmpeg] {
            settings
                .custom_tool_paths
                .insert(tool, stub.to_string_lossy().into_owned());
        }
        settings.proxy_url = Some("socks5://localhost:1080".into());
        state.save_settings(settings.clone()).unwrap();
        let err = state
            .launch_ffplay(page, None, None, false, None, None)
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::Validation(msg) if msg.contains("only http://")));

        for proxy in ["socks5://localhost:1080", "http://localhost:8080"] {
            settings.proxy_url = Some(proxy.into());
            state.save_settings(settings.clone()).unwrap();
            let preview = state.resolve_player_preview(page, None).await.unwrap();
            assert_eq!(
                preview.warning_code.as_deref(),
                Some("PROXY_PREVIEW_DISABLED")
            );
            assert_eq!(preview.recommend_ffplay, proxy.starts_with("http://"));
            assert!(preview.preview_stream.is_none());
        }
    }

    #[tokio::test]
    async fn app_state_initializes_imports_legacy_persists_settings_and_manages_history() {
        let data = tempdir().expect("data dir");
        let legacy_home = tempdir().expect("legacy home");

        fs::write(
            legacy_home.path().join(LEGACY_SETTINGS_FILENAME),
            r##"{"download_path":"C:/LegacyDL","max_history":25,"theme_accent":"#a6e3a1"}"##,
        )
        .expect("write legacy settings");
        fs::write(
            legacy_home.path().join(LEGACY_HISTORY_FILENAME),
            r#"[{"title":"Legacy Track","ext":"mp3","size_mb":4.2,"url":"https://example.com/t","timestamp":"2026-07-01 10:00","output_dir":"C:/LegacyDL"}]"#,
        )
        .expect("write legacy history");

        let state = AppState::initialize(data.path().to_path_buf(), Some(legacy_home.path()))
            .expect("init state");

        let initial_settings = state.get_settings().expect("get settings");
        assert_eq!(initial_settings.download_path, "C:/LegacyDL");
        assert_eq!(initial_settings.max_history, 25);
        assert_eq!(initial_settings.theme_accent, "#a6e3a1");

        let mut updated = initial_settings.clone();
        set_tool_stubs(&mut updated);
        updated.theme_mode = ThemeMode::Light;
        updated.language = AppLanguage::Tr;
        updated.max_concurrent_downloads = 10; // should clamp to 4
        let saved = state.save_settings(updated).expect("save settings");
        assert_eq!(saved.theme_mode, ThemeMode::Light);
        assert_eq!(saved.language, AppLanguage::Tr);
        assert_eq!(saved.max_concurrent_downloads, 4);

        let history = state.list_history(None, None).expect("list history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].title, "Legacy Track");

        let cleared = state.clear_history().expect("clear history");
        assert_eq!(cleared, 1);
        assert!(state.list_history(None, None).expect("empty").is_empty());

        let tools_report = state.get_tools_status().await.expect("tools status");
        assert_eq!(tools_report.tools.len(), 5);
        assert_eq!(tools_report.managed_bin_dir, data.path().join("bin"));

        // The v2 files still exist. Restarting must keep v3 edits and the cleared history.
        drop(state);
        let reopened = AppState::initialize(data.path().to_path_buf(), Some(legacy_home.path()))
            .expect("reopen state");
        assert_eq!(reopened.get_settings().expect("saved settings"), saved);
        assert!(
            reopened
                .list_history(None, None)
                .expect("history")
                .is_empty()
        );
    }

    /// Answers every request with 502 and reports its first line.
    fn refusing_proxy() -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind proxy");
        let url = format!("http://{}", listener.local_addr().expect("proxy addr"));
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                let mut buf = [0u8; 2048];
                let n = socket.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]);
                let line = request.lines().next().unwrap_or_default().to_owned();
                if sender.send(line).is_err() {
                    break;
                }
                let _ = socket.write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        (url, receiver)
    }

    #[tokio::test]
    async fn proxy_changes_apply_to_the_next_update_request() {
        let data = tempdir().expect("data dir");
        let state = AppState::initialize(data.path().to_path_buf(), None).expect("init state");
        for _ in 0..2 {
            let (proxy_url, requests) = refusing_proxy();
            let mut settings = state.get_settings().expect("settings");
            settings.proxy_url = Some(proxy_url);
            state.save_settings(settings).expect("save proxy");
            assert!(state.check_app_update().await.is_err());
            assert!(state.download_app_update(|_| {}).await.is_err());
            assert_eq!(requests.try_iter().count(), 2);
        }
    }

    #[test]
    fn tauri_ipc_router_executes_all_phase1_commands_and_serializes_responses() {
        let data = tempdir().expect("data dir");
        let legacy_home = tempdir().expect("legacy home");
        fs::write(
            legacy_home.path().join(LEGACY_HISTORY_FILENAME),
            r#"[{"title":"IPC Track","ext":"mp4","size_mb":12.5,"url":"https://example.com/ipc","timestamp":"2026-07-06 12:04","output_dir":"C:/DL"}]"#,
        )
        .expect("write legacy history");

        let state = AppState::initialize(data.path().to_path_buf(), Some(legacy_home.path()))
            .expect("init state");
        let missing = state
            .db
            .add_history_entry(
                &storage::db::NewHistoryEntry {
                    title: "Missing".into(),
                    url: "https://example.org/missing".into(),
                    ext: "mp4".into(),
                    size_mb: 1.0,
                    output_dir: data.path().to_string_lossy().into_owned(),
                    file_path: Some(
                        data.path()
                            .join("missing.mp4")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    created_at: None,
                },
                None,
            )
            .unwrap();
        // A local proxy that refuses every tunnel keeps the test offline.
        let (proxy_url, proxy_requests) = refusing_proxy();
        let mut proxied = state.get_settings().expect("settings");
        proxied.proxy_url = Some(proxy_url);
        state.save_settings(proxied).expect("save proxy");

        let app = tauri::test::mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![
                commands::get_app_info,
                commands::get_tools_status,
                commands::check_app_update,
                commands::get_latest_ytdlp_version,
                commands::install_or_update_tool,
                commands::speech::get_speech_status,
                commands::speech::install_speech_model,
                commands::speech::cancel_speech_install,
                commands::speech::remove_speech_model,
                commands::get_settings,
                commands::save_settings,
                commands::list_history,
                commands::history::check_history_files,
                commands::history::remove_history_entry,
                commands::clear_history,
            ])
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("build mock tauri app");

        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("build mock webview");

        // 1. get_app_info
        let info_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "get_app_info".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: tauri::ipc::InvokeBody::default(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("get_app_info response");
        let info_json: serde_json::Value = info_res.deserialize().expect("deserialize AppInfo");
        assert_eq!(info_json["app_id"], APP_ID);

        for (cmd, body, hosts) in [
            (
                "install_speech_model",
                serde_json::json!({"model": "small", "channel": "__CHANNEL__:88"}),
                &["github.com"][..],
            ),
            (
                "check_app_update",
                serde_json::json!({}),
                &["api.github.com"][..],
            ),
            (
                "get_latest_ytdlp_version",
                serde_json::json!({}),
                &["api.github.com", "github.com"],
            ),
            (
                "install_or_update_tool",
                serde_json::json!({ "tool": "deno" }),
                &["api.github.com", "github.com"],
            ),
        ] {
            let error = tauri::test::get_ipc_response(
                &webview,
                tauri::webview::InvokeRequest {
                    cmd: cmd.into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: "http://tauri.localhost".parse().unwrap(),
                    body: body.into(),
                    headers: Default::default(),
                    invoke_key: tauri::test::INVOKE_KEY.to_string(),
                },
            )
            .expect_err("a refusing proxy must cause a network error");
            assert_eq!(error["code"], "NETWORK_ERROR", "{cmd}");
            let requests: Vec<String> = proxy_requests.try_iter().collect();
            let expected: Vec<String> = hosts
                .iter()
                .map(|host| format!("CONNECT {host}:443 HTTP/1.1"))
                .collect();
            assert_eq!(requests, expected, "{cmd}");
        }

        // 2. get_settings
        let settings_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "get_settings".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: tauri::ipc::InvokeBody::default(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("get_settings response");
        let mut settings: AppSettings = settings_res.deserialize().expect("deserialize settings");
        assert_eq!(settings.language, AppLanguage::En);

        // 3. save_settings
        settings.language = AppLanguage::Tr;
        set_tool_stubs(&mut settings);
        settings.max_concurrent_downloads = 99;
        let save_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "save_settings".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: serde_json::json!({ "settings": settings }).into(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("save_settings response");
        let saved: AppSettings = save_res.deserialize().expect("deserialize saved settings");
        assert_eq!(saved.language, AppLanguage::Tr);
        assert_eq!(saved.max_concurrent_downloads, 4);

        // 4. list_history
        let list_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "list_history".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: serde_json::json!({ "query": "ipc", "limit": 10 }).into(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("list_history response");
        let entries: Vec<HistoryEntry> = list_res.deserialize().expect("deserialize history");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "IPC Track");

        let speech = app.state::<AppState>().speech.status().unwrap();
        assert_eq!(speech.engine_version, "b5907");
        assert!(speech.models.iter().all(|m| !m.installed));
        for (cmd, body, expected) in [
            (
                "get_speech_status",
                serde_json::json!({}),
                serde_json::json!(speech),
            ),
            (
                "cancel_speech_install",
                serde_json::json!({}),
                serde_json::json!(false),
            ),
            (
                "remove_speech_model",
                serde_json::json!({"model": "small"}),
                serde_json::json!(null),
            ),
            (
                "check_history_files",
                serde_json::json!({ "ids": [entries[0].id, missing.id] }),
                serde_json::json!([missing.id]),
            ),
            (
                "remove_history_entry",
                serde_json::json!({ "id": entries[0].id, "trashFile": false }),
                serde_json::json!(true),
            ),
        ] {
            let response = tauri::test::get_ipc_response(
                &webview,
                tauri::webview::InvokeRequest {
                    cmd: cmd.into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: "http://tauri.localhost".parse().unwrap(),
                    body: body.into(),
                    headers: Default::default(),
                    invoke_key: tauri::test::INVOKE_KEY.to_string(),
                },
            )
            .expect("history response");
            assert_eq!(
                response.deserialize::<serde_json::Value>().unwrap(),
                expected
            );
        }

        // 5. clear_history
        let clear_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "clear_history".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: tauri::ipc::InvokeBody::default(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("clear_history response");
        let cleared: usize = clear_res.deserialize().expect("deserialize cleared count");
        assert_eq!(cleared, 1);

        // 6. get_tools_status
        let tools_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "get_tools_status".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: tauri::ipc::InvokeBody::default(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("get_tools_status response");
        let report: ToolsStatusReport = tools_res.deserialize().expect("deserialize tools report");
        assert_eq!(report.tools.len(), 5);
    }

    #[test]
    fn tauri_ipc_router_executes_all_phase2_ytdlp_commands_end_to_end() {
        use crate::ytdlp::models::{BrowserProfileStatus, SUPPORTED_BROWSERS};

        let data = tempdir().expect("data dir");
        let work = tempdir().expect("work dir");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir out");

        let media_file = out_dir.join("IPC Video.mp4");
        fs::write(&media_file, vec![0u8; 1024 * 1024]).expect("write 1MB media");

        // Create deterministic stub payloads for info, playlist, search, and download
        let info_payload = work.path().join("info.json");
        fs::write(
            &info_payload,
            r#"{"id":"abc12345678","title":"IPC Video","webpage_url":"https://example.com/watch?v=abc12345678","duration":19,"formats":[{"format_id":"18","ext":"mp4","height":360}]}"#,
        )
        .expect("write info payload");

        let playlist_payload = work.path().join("playlist.json");
        fs::write(
            &playlist_payload,
            r#"{"_type":"playlist","id":"PL1","title":"My Playlist","entries":[{"id":"v1","ie_key":"Youtube","title":"First","duration":30},{"id":"v2","ie_key":"Youtube","title":"Second","duration":45}]}"#,
        )
        .expect("write playlist payload");

        let search_payload = work.path().join("search.json");
        fs::write(
            &search_payload,
            r#"{"_type":"playlist","id":"rust","entries":[{"id":"jNQXAC9IVRw","ie_key":"Youtube","title":"Me at the zoo","duration":19,"uploader":"jawed"}]}"#,
        )
        .expect("write search payload");

        let done_payload = work.path().join("done.txt");
        let done_json = serde_json::json!({
            "title": "IPC Video",
            "ext": "mp4",
            "webpage_url": "https://example.com/watch?v=abc12345678",
            "filepath": media_file.to_string_lossy().into_owned(),
        });
        fs::write(&done_payload, format!("RPM_DONE:{done_json}\n")).expect("write done");

        // Build a single stub executable that dispatches based on CLI flags
        let stub_path = crate::process::fixtures::media_stub(
            work.path(),
            "ipc",
            &[
                &done_payload,
                &playlist_payload,
                &search_payload,
                &info_payload,
            ],
        );

        let state = AppState::initialize(data.path().to_path_buf(), None).expect("init state");
        let mut settings = state.get_settings().expect("get settings");
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, stub_path.to_string_lossy().into_owned());
        state.save_settings(settings).expect("save stub tool path");

        let app = tauri::test::mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![
                commands::list_history,
                commands::ytdlp::get_info,
                commands::ytdlp::get_playlist_entries,
                commands::ytdlp::search_youtube,
                commands::ytdlp::download_media,
                commands::ytdlp::cancel_download,
                commands::ytdlp::detect_browser_profiles,
            ])
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("build mock tauri app");

        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("build mock webview");

        let invoke_cmd = |cmd: &str, body: serde_json::Value| {
            tauri::test::get_ipc_response(
                &webview,
                tauri::webview::InvokeRequest {
                    cmd: cmd.into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: "http://tauri.localhost".parse().unwrap(),
                    body: body.into(),
                    headers: Default::default(),
                    invoke_key: tauri::test::INVOKE_KEY.to_string(),
                },
            )
        };

        // 1. detect_browser_profiles
        let profiles: Vec<BrowserProfileStatus> =
            invoke_cmd("detect_browser_profiles", serde_json::json!({}))
                .expect("detect_browser_profiles")
                .deserialize()
                .expect("deserialize profiles");
        assert_eq!(profiles.len(), SUPPORTED_BROWSERS.len());

        // 2. cancel_download (unknown ID -> false)
        let cancelled: bool = invoke_cmd(
            "cancel_download",
            serde_json::json!({ "downloadId": "missing-id" }),
        )
        .expect("cancel_download")
        .deserialize()
        .expect("deserialize bool");
        assert!(!cancelled);

        // 3. get_info (validation error on malicious flag-like URL)
        let bad_info_err = invoke_cmd("get_info", serde_json::json!({ "url": "--exec calc.exe" }))
            .expect_err("malicious URL must return IPC error");
        let err_val: serde_json::Value = bad_info_err;
        assert_eq!(err_val["code"], "VALIDATION_ERROR");

        // 4. get_info (valid)
        let info: VideoInfo = invoke_cmd(
            "get_info",
            serde_json::json!({ "url": "https://example.com/watch?v=abc12345678" }),
        )
        .expect("get_info")
        .deserialize()
        .expect("deserialize VideoInfo");
        assert_eq!(info.id, "abc12345678");
        assert_eq!(info.title, "IPC Video");
        assert_eq!(info.formats.len(), 1);

        // 5. get_playlist_entries
        let entries: Vec<PlaylistEntry> = invoke_cmd(
            "get_playlist_entries",
            serde_json::json!({ "url": "https://example.com/playlist?list=PL1" }),
        )
        .expect("get_playlist_entries")
        .deserialize()
        .expect("deserialize entries");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "First");
        assert_eq!(entries[1].index, 2);

        // 6. search_youtube
        let search: Vec<SearchResult> = invoke_cmd(
            "search_youtube",
            serde_json::json!({ "query": "Me at the zoo", "limit": 5 }),
        )
        .expect("search_youtube")
        .deserialize()
        .expect("deserialize search");
        assert_eq!(search.len(), 1);
        assert_eq!(search[0].uploader, "jawed");

        // 7. download_media (with Channel + SQLite history persistence)
        let dl_opts = DownloadOptions {
            url: "https://example.com/watch?v=abc12345678".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            download_id: Some("ipc-dl-1".to_string()),
            ..Default::default()
        };
        let dl_res: DownloadResult = invoke_cmd(
            "download_media",
            serde_json::json!({
                "options": dl_opts,
                "onEvent": "__CHANNEL__:42"
            }),
        )
        .expect("download_media")
        .deserialize()
        .expect("deserialize DownloadResult");
        assert_eq!(dl_res.download_id, "ipc-dl-1");
        assert_eq!(dl_res.items.len(), 1);
        assert!((dl_res.items[0].size_mb - 1.0).abs() < 0.01);

        // 8. Verify download was persisted to SQLite download_history via list_history IPC
        let history: Vec<HistoryEntry> = invoke_cmd("list_history", serde_json::json!({}))
            .expect("list_history")
            .deserialize()
            .expect("deserialize history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].title, "IPC Video");
    }

    #[tokio::test]
    async fn tauri_channel_delivers_serialized_download_progress_events_in_order() {
        use std::sync::{Arc, Mutex};
        use tauri::ipc::{Channel, InvokeResponseBody};

        let data = tempdir().expect("data dir");
        let work = tempdir().expect("work dir");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir out");

        let media_file = out_dir.join("Channel Video.mp4");
        fs::write(&media_file, vec![0u8; 512 * 1024]).expect("write media");

        let done_payload = work.path().join("done.txt");
        let done_json = serde_json::json!({
            "title": "Channel Video",
            "ext": "mp4",
            "webpage_url": "https://example.com/watch?v=chan123",
            "filepath": media_file.to_string_lossy().into_owned(),
        });
        fs::write(&done_payload, format!("RPM_DONE:{done_json}\n")).expect("write done");

        let stub_path =
            crate::process::fixtures::media_stub(work.path(), "channel", &[&done_payload]);

        let state = AppState::initialize(data.path().to_path_buf(), None).expect("init state");
        let mut settings = state.get_settings().expect("get settings");
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, stub_path.to_string_lossy().into_owned());
        state.save_settings(settings).expect("save stub tool path");

        let received = Arc::new(Mutex::new(Vec::<DownloadProgressEvent>::new()));
        let received_cb = Arc::clone(&received);
        let channel: Channel<DownloadProgressEvent> = Channel::new(move |body| {
            let InvokeResponseBody::Json(raw) = body else {
                panic!("expected JSON channel payload");
            };
            let evt: DownloadProgressEvent =
                serde_json::from_str(&raw).expect("deserialize channel event");
            received_cb.lock().expect("lock").push(evt);
            Ok(())
        });

        let dl_opts = DownloadOptions {
            url: "https://example.com/watch?v=chan123".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            download_id: Some("chan-dl-1".to_string()),
            ..Default::default()
        };

        let inhibitor = state.sleep_inhibitor.clone();
        let res = state
            .download_media(dl_opts, move |event| {
                assert_eq!(inhibitor.active_count(), 1);
                channel.send(event).expect("send on Channel");
            })
            .await
            .expect("download_media succeeds");

        assert_eq!(state.sleep_inhibitor.active_count(), 0);
        assert_eq!(res.download_id, "chan-dl-1");
        let events = received.lock().expect("lock");
        assert!(matches!(
            events.first(),
            Some(DownloadProgressEvent::Started { download_id, .. }) if download_id == "chan-dl-1"
        ));
        assert!(events.iter().any(|e| matches!(
            e,
            DownloadProgressEvent::Progress {
                percent,
                fragment_index: Some(1),
                fragment_count: Some(2),
                ..
            } if (*percent - 50.0).abs() < 0.01
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            DownloadProgressEvent::PostProcess {
                stage: crate::ytdlp::models::PostProcessStage::Merging,
                ..
            }
        )));
        assert!(matches!(
            events.last(),
            Some(DownloadProgressEvent::Completed { download_id, .. }) if download_id == "chan-dl-1"
        ));
    }

    #[test]
    fn tauri_ipc_router_executes_all_phase3_queue_scheduler_and_player_commands() {
        use crate::player::{FfplayLaunchResult, PlayerPreviewResolution, PreviewStreamKind};
        use crate::queue::scheduler::ScheduleStatus;
        use crate::queue::{
            BatchImportResponse, QueueAddRequest, QueueItem, QueueItemStatus, QueueSnapshot,
            QueueSummary,
        };
        use crate::tray::{TaskbarProgressUpdate, apply_taskbar_progress};

        let data = tempdir().expect("data dir");
        let work = tempdir().expect("work dir");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir out");

        let media_file = out_dir.join("Queue IPC.mp4");
        fs::write(&media_file, vec![0u8; 256 * 1024]).expect("write media");

        let prog_info_path = work.path().join("prog_info.json");
        fs::write(
            &prog_info_path,
            r#"{
                "id": "prog1",
                "title": "Progressive Preview",
                "webpage_url": "https://example.com/watch?v=prog1",
                "duration": 42,
                "formats": [
                    {
                        "format_id": "22",
                        "ext": "mp4",
                        "height": 720,
                        "vcodec": "avc1.64001F",
                        "acodec": "mp4a.40.2",
                        "protocol": "https",
                        "url": "https://cdn.example/prog_720.mp4"
                    }
                ]
            }"#,
        )
        .expect("write prog info");

        let split_info_path = work.path().join("split_info.json");
        fs::write(
            &split_info_path,
            r#"{
                "id": "split1",
                "title": "DASH Split Only",
                "webpage_url": "https://example.com/watch?v=split1",
                "duration": 90,
                "formats": [
                    {
                        "format_id": "137",
                        "ext": "mp4",
                        "height": 1080,
                        "vcodec": "avc1.640028",
                        "acodec": "none",
                        "protocol": "https",
                        "url": "https://cdn.example/split_1080.mp4"
                    },
                    {
                        "format_id": "140",
                        "ext": "m4a",
                        "vcodec": "none",
                        "acodec": "mp4a.40.2",
                        "protocol": "https",
                        "url": "https://cdn.example/split_audio.m4a"
                    }
                ]
            }"#,
        )
        .expect("write split info");

        let done_payload = work.path().join("q_done.txt");
        let done_json = serde_json::json!({
            "title": "Queue IPC",
            "ext": "mp4",
            "webpage_url": "https://example.com/watch?v=q1",
            "filepath": media_file.to_string_lossy().into_owned(),
        });
        fs::write(&done_payload, format!("RPM_DONE:{done_json}\n")).expect("write done");

        let ffplay_log = work.path().join("ffplay_ipc_log.txt");

        let ytdlp_stub = crate::process::fixtures::media_stub(
            work.path(),
            "preview",
            &[&done_payload, &split_info_path, &prog_info_path],
        );
        let ffplay_stub =
            crate::process::fixtures::media_stub(work.path(), "player", &[&ffplay_log]);

        let state = AppState::initialize(data.path().to_path_buf(), None).expect("init state");
        let mut settings = state.get_settings().expect("get settings");
        settings.download_path = out_dir.to_string_lossy().into_owned();
        settings.max_concurrent_downloads = 2;
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, ytdlp_stub.to_string_lossy().into_owned());
        settings
            .custom_tool_paths
            .insert(ToolKind::Ffplay, ffplay_stub.to_string_lossy().into_owned());
        state.save_settings(settings).expect("save settings");

        let app = tauri::test::mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![
                commands::list_history,
                commands::queue::list_queue,
                commands::queue::get_queue_snapshot,
                commands::queue::get_download_archive_status,
                commands::queue::clear_download_archive,
                commands::queue::set_post_queue_action,
                commands::queue::cancel_post_queue_action,
                commands::queue::add_queue_item,
                commands::queue::add_queue_items,
                commands::queue::import_queue_batch_text,
                commands::queue::import_queue_batch_file,
                commands::queue::export_queue_batch_file,
                commands::queue::import_queue_drop,
                commands::queue::remove_queue_item,
                commands::queue::clear_queue,
                commands::queue::reorder_queue,
                commands::queue::retry_queue_item,
                commands::queue::release_queue_item,
                commands::queue::retry_failed_queue_items,
                commands::queue::start_queue,
                commands::queue::stop_queue,
                commands::queue::cancel_queue_item,
                commands::queue::subscribe_queue_events,
                commands::queue::schedule_queue,
                commands::queue::cancel_queue_schedule,
                commands::queue::get_queue_schedule,
                commands::player::resolve_player_preview,
                commands::player::launch_ffplay,
                commands::export_settings_bundle,
                commands::import_settings_bundle,
            ])
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("build mock tauri app");

        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("build mock webview");

        // Verify taskbar helper runs safely against mock webview without panicking.
        apply_taskbar_progress(app.handle(), TaskbarProgressUpdate::normal(40));
        apply_taskbar_progress(app.handle(), TaskbarProgressUpdate::none());

        let invoke_cmd = |cmd: &str, body: serde_json::Value| {
            tauri::test::get_ipc_response(
                &webview,
                tauri::webview::InvokeRequest {
                    cmd: cmd.into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: "http://tauri.localhost".parse().unwrap(),
                    body: body.into(),
                    headers: Default::default(),
                    invoke_key: tauri::test::INVOKE_KEY.to_string(),
                },
            )
        };

        let backup = data.path().join("portable.json");
        let summary: storage::SettingsBundleSummary =
            invoke_cmd("export_settings_bundle", serde_json::json!({"path":backup}))
                .unwrap()
                .deserialize()
                .unwrap();
        assert_eq!(summary.path, backup.to_string_lossy());
        let mut bundle: storage::SettingsBundle =
            serde_json::from_slice(&fs::read(&backup).unwrap()).unwrap();
        bundle.settings.max_history = 301;
        fs::write(&backup, serde_json::to_vec(&bundle).unwrap()).unwrap();
        let imported: storage::SettingsBundleImportResult = invoke_cmd(
            "import_settings_bundle",
            serde_json::json!({"path":backup, "mode":"replace"}),
        )
        .unwrap()
        .deserialize()
        .unwrap();
        assert_eq!(imported.settings.max_history, 301);
        let saved: AppSettings =
            serde_json::from_slice(&fs::read(data.path().join(SETTINGS_FILENAME)).unwrap())
                .unwrap();
        assert_eq!(saved, imported.settings);

        let archive = data.path().join(storage::DOWNLOAD_ARCHIVE_FILENAME);
        fs::write(&archive, "youtube one\nyoutube two\n").unwrap();
        let status: storage::DownloadArchiveStatus =
            invoke_cmd("get_download_archive_status", serde_json::json!({}))
                .unwrap()
                .deserialize()
                .unwrap();
        assert_eq!(status.entry_count, 2);
        let cleared: usize = invoke_cmd("clear_download_archive", serde_json::json!({}))
            .unwrap()
            .deserialize()
            .unwrap();
        assert_eq!(cleared, 2);
        assert!(!archive.exists());
        let armed: queue::PostQueueAction = invoke_cmd(
            "set_post_queue_action",
            serde_json::json!({"action":"quit_app"}),
        )
        .unwrap()
        .deserialize()
        .unwrap();
        assert_eq!(armed, queue::PostQueueAction::QuitApp);
        let cancelled: bool = invoke_cmd("cancel_post_queue_action", serde_json::json!({}))
            .unwrap()
            .deserialize()
            .unwrap();
        assert!(cancelled);
        assert!(
            !fs::read_to_string(data.path().join(SETTINGS_FILENAME))
                .unwrap()
                .contains("post_queue")
        );

        // 1. add_queue_item validation error + valid add
        let bad_add = invoke_cmd(
            "add_queue_item",
            serde_json::json!({ "request": { "url": "--exec calc.exe" } }),
        )
        .expect_err("malicious URL must fail");
        assert_eq!(bad_add["code"], "VALIDATION_ERROR");

        let item1: QueueItem = invoke_cmd(
            "add_queue_item",
            serde_json::json!({
                "request": QueueAddRequest {
                    url: "https://example.com/watch?v=q1".into(),
                    title: Some("First Item".into()),
                    options: None,
                }
            }),
        )
        .expect("add_queue_item")
        .deserialize()
        .expect("deserialize QueueItem");
        assert_eq!(item1.status, QueueItemStatus::Queued);

        // 2. add_queue_items
        let bulk: Vec<QueueItem> = invoke_cmd(
            "add_queue_items",
            serde_json::json!({
                "requests": [
                    { "url": "https://example.com/watch?v=q2", "title": "Second Item" }
                ]
            }),
        )
        .expect("add_queue_items")
        .deserialize()
        .expect("deserialize bulk");
        assert_eq!(bulk.len(), 1);
        let item2 = bulk[0].clone();

        // 3. import_queue_batch_text, import_queue_batch_file, import_queue_drop
        let text_imp: BatchImportResponse = invoke_cmd(
            "import_queue_batch_text",
            serde_json::json!({
                "text": "https://example.com/watch?v=q3\nhttps://example.com/watch?v=q3"
            }),
        )
        .expect("import_queue_batch_text")
        .deserialize()
        .expect("deserialize batch text");
        assert_eq!(text_imp.added_items.len(), 1);
        assert_eq!(text_imp.duplicate_count, 1);
        let item3 = text_imp.added_items[0].clone();

        let txt_file = work.path().join("urls.txt");
        fs::write(&txt_file, "# comment\nhttps://example.com/watch?v=q4\n").expect("write txt");
        let file_imp: BatchImportResponse = invoke_cmd(
            "import_queue_batch_file",
            serde_json::json!({ "path": txt_file.to_string_lossy() }),
        )
        .expect("import_queue_batch_file")
        .deserialize()
        .expect("deserialize batch file");
        assert_eq!(file_imp.added_items.len(), 1);
        let item4 = file_imp.added_items[0].clone();

        let export: crate::queue::QueueExportResult = invoke_cmd(
            "export_queue_batch_file",
            serde_json::json!({ "path": work.path().join("export.txt") }),
        )
        .expect("export_queue_batch_file")
        .deserialize()
        .expect("deserialize export");
        assert_eq!(export.exported_count, 4);
        assert!(
            fs::read_to_string(export.path)
                .unwrap()
                .contains(&item4.url)
        );

        let drop_imp: BatchImportResponse = invoke_cmd(
            "import_queue_drop",
            serde_json::json!({
                "paths": [work.path().join("ignored.mp4").to_string_lossy()],
                "text": "https://example.com/watch?v=q5"
            }),
        )
        .expect("import_queue_drop")
        .deserialize()
        .expect("deserialize drop");
        assert_eq!(drop_imp.added_items.len(), 1);
        assert_eq!(drop_imp.skipped_count, 1);
        let item5 = drop_imp.added_items[0].clone();

        // 4. reorder_queue, remove_queue_item, cancel_queue_item, retry_queue_item, retry_failed_queue_items
        let reordered: Vec<QueueItem> = invoke_cmd(
            "reorder_queue",
            serde_json::json!({ "orderedIds": [item2.id, item1.id] }),
        )
        .expect("reorder_queue")
        .deserialize()
        .expect("deserialize reorder");
        assert_eq!(reordered[0].id, item2.id);
        assert_eq!(reordered[1].id, item1.id);

        assert!(
            invoke_cmd(
                "remove_queue_item",
                serde_json::json!({ "itemId": item5.id })
            )
            .expect("remove")
            .deserialize::<bool>()
            .expect("bool")
        );
        assert!(
            invoke_cmd(
                "cancel_queue_item",
                serde_json::json!({ "itemId": item4.id })
            )
            .expect("cancel queued")
            .deserialize::<bool>()
            .expect("bool")
        );
        let retried: QueueItem = invoke_cmd(
            "retry_queue_item",
            serde_json::json!({ "itemId": item4.id }),
        )
        .expect("retry_queue_item")
        .deserialize()
        .expect("deserialize retry");
        assert_eq!(retried.status, QueueItemStatus::Queued);

        assert!(
            invoke_cmd(
                "cancel_queue_item",
                serde_json::json!({ "itemId": item3.id })
            )
            .expect("cancel q3")
            .deserialize::<bool>()
            .expect("bool")
        );
        let retried_count: usize = invoke_cmd("retry_failed_queue_items", serde_json::json!({}))
            .expect("retry_failed")
            .deserialize()
            .expect("usize");
        assert_eq!(retried_count, 1);

        // 5. subscribe_queue_events via Channel + get_queue_snapshot
        let sub_snap: QueueSnapshot = invoke_cmd(
            "subscribe_queue_events",
            serde_json::json!({ "onEvent": "__CHANNEL__:77" }),
        )
        .expect("subscribe_queue_events")
        .deserialize()
        .expect("deserialize snapshot");
        assert_eq!(sub_snap.items.len(), 4);

        let snap: QueueSnapshot = invoke_cmd("get_queue_snapshot", serde_json::json!({}))
            .expect("get_queue_snapshot")
            .deserialize()
            .expect("deserialize snap");
        assert_eq!(snap.summary.queued, 4);
        assert!(snap.waiting_for_space.is_empty());

        // The four existing rows are parked. Releasing a held item must leave them alone.
        let queue = app.state::<AppState>().queue.clone();
        queue.set_free_space(|_| Some(0));
        let held = queue
            .add_item_with_origin(
                QueueAddRequest {
                    url: "https://example.org/automatic".into(),
                    title: None,
                    options: None,
                },
                true,
            )
            .unwrap();
        tauri::async_runtime::block_on(queue.check_free_space()).unwrap();
        let snapshot: QueueSnapshot = invoke_cmd("get_queue_snapshot", serde_json::json!({}))
            .unwrap()
            .deserialize()
            .unwrap();
        assert_eq!(snapshot.waiting_for_space, [held.id.as_str()]);
        // A new limit applies at once. The event shows it, because a snapshot checks space itself.
        let mut events = queue.subscribe_broadcast();
        for (limit, expected) in [(0, vec![]), (10, vec![held.id.clone()])] {
            let mut settings = app.state::<AppState>().get_settings().unwrap();
            settings.min_free_space_gb = limit;
            app.state::<AppState>().save_settings(settings).unwrap();
            tauri::async_runtime::block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    loop {
                        if let queue::QueueEvent::WaitingForSpace { item_ids } =
                            events.recv().await.unwrap()
                        {
                            assert_eq!(item_ids, expected);
                            break;
                        }
                    }
                })
                .await
                .expect("the new limit was not applied")
            });
        }
        let waiting: bool = invoke_cmd(
            "release_queue_item",
            serde_json::json!({ "itemId": held.id }),
        )
        .expect("release_queue_item")
        .deserialize()
        .unwrap();
        assert!(waiting);
        assert!(queue.snapshot().unwrap().waiting_for_space.is_empty());
        assert!(!queue.is_running());
        tauri::async_runtime::block_on(queue.remove_item(&held.id)).unwrap();

        // 6. schedule_queue / get_queue_schedule / cancel_queue_schedule
        let bad_sched = invoke_cmd(
            "schedule_queue",
            serde_json::json!({ "timeInput": "25:99" }),
        )
        .expect_err("invalid schedule");
        assert_eq!(bad_sched["code"], "VALIDATION_ERROR");

        let sched: ScheduleStatus = invoke_cmd(
            "schedule_queue",
            serde_json::json!({ "timeInput": "23:59" }),
        )
        .expect("schedule_queue")
        .deserialize()
        .expect("deserialize ScheduleStatus");
        assert!(sched.active);

        let got_sched: ScheduleStatus = invoke_cmd("get_queue_schedule", serde_json::json!({}))
            .expect("get_queue_schedule")
            .deserialize()
            .expect("deserialize");
        assert!(got_sched.active);

        let cancelled_sched: bool = invoke_cmd("cancel_queue_schedule", serde_json::json!({}))
            .expect("cancel_queue_schedule")
            .deserialize()
            .expect("bool");
        assert!(cancelled_sched);

        // 7. start_queue -> executes all 4 queued items in parallel -> stop_queue -> clear_queue
        let start_summary: QueueSummary = invoke_cmd("start_queue", serde_json::json!({}))
            .expect("start_queue")
            .deserialize()
            .expect("deserialize QueueSummary");
        assert_eq!(start_summary.max_concurrent, 2);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let cur: QueueSnapshot = invoke_cmd("get_queue_snapshot", serde_json::json!({}))
                .expect("poll snapshot")
                .deserialize()
                .expect("deserialize");
            if !cur.summary.running && cur.summary.done == 4 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "IPC queue did not complete in time: {cur:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }

        let stopped: usize = invoke_cmd("stop_queue", serde_json::json!({}))
            .expect("stop_queue")
            .deserialize()
            .expect("usize");
        assert_eq!(stopped, 0);

        let history: Vec<HistoryEntry> = invoke_cmd("list_history", serde_json::json!({}))
            .expect("list_history")
            .deserialize()
            .expect("history");
        assert_eq!(history.len(), 4);

        let cleared: usize = invoke_cmd("clear_queue", serde_json::json!({ "onlyFinished": true }))
            .expect("clear_queue")
            .deserialize()
            .expect("usize");
        assert_eq!(cleared, 4);

        let after_clear: Vec<QueueItem> = invoke_cmd("list_queue", serde_json::json!({}))
            .expect("list_queue")
            .deserialize()
            .expect("list");
        assert!(after_clear.is_empty());

        // 8. resolve_player_preview (HTML5 compatible progressive + incompatible split DASH)
        let prog_preview: PlayerPreviewResolution = invoke_cmd(
            "resolve_player_preview",
            serde_json::json!({ "url": "https://example.com/watch?v=prog1" }),
        )
        .expect("resolve progressive")
        .deserialize()
        .expect("deserialize preview");
        assert!(prog_preview.html5_compatible);
        assert!(!prog_preview.recommend_ffplay);
        assert_eq!(
            prog_preview.preview_stream.as_ref().expect("stream").kind,
            PreviewStreamKind::Progressive
        );

        let split_preview: PlayerPreviewResolution = invoke_cmd(
            "resolve_player_preview",
            serde_json::json!({ "url": "https://example.com/watch?v=split1" }),
        )
        .expect("resolve split")
        .deserialize()
        .expect("deserialize split");
        assert!(!split_preview.html5_compatible);
        assert!(split_preview.recommend_ffplay);
        assert_eq!(
            split_preview.warning_code.as_deref(),
            Some("SPLIT_STREAMS_ONLY")
        );

        // 9. launch_ffplay (resolving webpage URL -> stream URL -> spawning ffplay stub)
        let launched: FfplayLaunchResult = invoke_cmd(
            "launch_ffplay",
            serde_json::json!({
                "target": "https://example.com/watch?v=prog1",
                "startSeconds": 12.5,
                "isDirectStream": false
            }),
        )
        .expect("launch_ffplay")
        .deserialize()
        .expect("deserialize FfplayLaunchResult");
        assert_eq!(launched.target, "https://cdn.example/prog_720.mp4");
        assert_eq!(launched.window_title, "Progressive Preview");
        assert!(launched.args.windows(2).any(|w| w == ["-ss", "12.5"]));

        let ffplay_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ffplay_log.is_file() && std::time::Instant::now() < ffplay_deadline {
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        let logged = fs::read_to_string(&ffplay_log).expect("read ffplay log");
        assert!(logged.contains("https://cdn.example/prog_720.mp4"));
        assert!(logged.contains("-autoexit"));
    }

    #[tokio::test]
    async fn app_state_reopen_recovers_queue_and_notifies_on_single_download_completion() {
        use crate::queue::{QueueAddRequest, QueueItemStatus};
        use crate::tray::{OsIntegrationSink, TaskbarProgressUpdate};
        use std::sync::Mutex;

        #[derive(Default)]
        struct TestSink {
            notifications: Mutex<Vec<(String, String)>>,
            tray_syncs: Mutex<Vec<(bool, AppLanguage)>>,
        }
        impl OsIntegrationSink for TestSink {
            fn set_taskbar_progress(&self, _update: TaskbarProgressUpdate) {}
            fn notify(&self, title: &str, body: &str) {
                self.notifications
                    .lock()
                    .expect("lock")
                    .push((title.to_string(), body.to_string()));
            }
            fn sync_tray_state(&self, queue_running: bool, language: AppLanguage) {
                self.tray_syncs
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

        let data = tempdir().expect("data dir");
        let work = tempdir().expect("work dir");
        let out_dir = work.path().join("dl");
        fs::create_dir_all(&out_dir).expect("mkdir");
        let media = out_dir.join("Notify Video.mp4");
        fs::write(&media, vec![0u8; 64 * 1024]).expect("write media");
        let done_file = work.path().join("notify_done.txt");
        fs::write(
            &done_file,
            format!(
                "RPM_DONE:{}\n",
                serde_json::json!({
                    "title": "Notify Video",
                    "ext": "mp4",
                    "webpage_url": "https://example.com/watch?v=notify1",
                    "filepath": media.to_string_lossy().into_owned(),
                })
            ),
        )
        .expect("write done");

        let stub = crate::process::fixtures::media_stub(work.path(), "done", &[&done_file]);

        // Session 1: persist a queue item and force its DB status to `downloading` (crash simulation).
        let crashed_id = {
            let s1 = AppState::initialize(data.path().to_path_buf(), None).expect("init s1");
            let item = s1
                .queue
                .add_item(QueueAddRequest {
                    url: "https://example.com/watch?v=crashed".into(),
                    title: Some("Crashed Item".into()),
                    options: None,
                })
                .expect("add item");
            s1.db
                .update_queue_item_status(&item.id, "downloading", 55.0, None)
                .expect("mark downloading");
            item.id
        };

        // Session 2: reopen AppState -> crashed item automatically recovered to `queued`.
        let s2 = AppState::initialize(data.path().to_path_buf(), None).expect("init s2");
        let items = s2.queue.list_items().expect("list recovered");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, crashed_id);
        assert_eq!(items[0].status, QueueItemStatus::Queued);
        assert_eq!(items[0].progress_pct, 0.0);

        // Attach test OS sink and verify language tray sync + single download notification.
        let sink = Arc::new(TestSink::default());
        s2.attach_os_sink(sink.clone());

        let mut settings = s2.get_settings().expect("settings");
        settings.language = AppLanguage::Tr;
        settings.notify_on_complete = true;
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, stub.to_string_lossy().into_owned());
        s2.save_settings(settings).expect("save settings");

        assert_eq!(
            sink.tray_syncs.lock().expect("lock").as_slice(),
            &[(false, AppLanguage::Tr)]
        );

        let dl_opts = DownloadOptions {
            url: "https://example.com/watch?v=notify1".into(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            ..Default::default()
        };
        s2.download_media(dl_opts, |_| {})
            .await
            .expect("download succeeds");

        let notifs = sink.notifications.lock().expect("lock");
        assert_eq!(notifs.len(), 1);
        assert_eq!(notifs[0].1, "İndirme tamamlandı: Notify Video");
    }

    #[test]
    fn tauri_ipc_router_executes_all_watch_commands() {
        use crate::watch::{Watch, WatchCheckSummary, WatchSnapshot, WatchVideoResult};
        use serde_json::json;

        let work = tempdir().unwrap();
        let list = work.path().join("list.txt");
        let line = |id: &str| {
            json!({"id": id, "title": id, "url": format!("https://example.org/{id}")}).to_string()
        };
        fs::write(&list, line("old")).unwrap();
        let log = work.path().join("calls.log");
        let unused = Path::new("unused");
        let stub = crate::process::fixtures::media_stub(
            work.path(),
            "watch",
            &[&list, unused, unused, unused, &log],
        );
        let state = AppState::initialize(work.path().join("data"), None).unwrap();
        let mut settings = state.get_settings().unwrap();
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, stub.to_string_lossy().into_owned());
        state.save_settings(settings).unwrap();
        let app = tauri::test::mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![
                commands::watch::get_watch_snapshot,
                commands::watch::subscribe_watch_events,
                commands::watch::add_watch,
                commands::watch::update_watch,
                commands::watch::remove_watch,
                commands::watch::check_watches,
                commands::watch::handle_watch_videos,
            ])
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let invoke = |cmd: &str, body: serde_json::Value| {
            tauri::test::get_ipc_response(
                &webview,
                tauri::webview::InvokeRequest {
                    cmd: cmd.into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: "http://tauri.localhost".parse().unwrap(),
                    body: body.into(),
                    headers: Default::default(),
                    invoke_key: tauri::test::INVOKE_KEY.to_string(),
                },
            )
            .unwrap()
        };

        let config = json!({"target": "both", "action": "notify"});
        let watch: Watch = invoke(
            "add_watch",
            json!({"request": {"url": "https://example.org/list", "tab": null, "config": config}}),
        )
        .deserialize()
        .unwrap();
        let first: WatchSnapshot = invoke(
            "subscribe_watch_events",
            json!({"onEvent": "__CHANNEL__:9"}),
        )
        .deserialize()
        .unwrap();
        assert_eq!(first.watches, std::slice::from_ref(&watch));
        fs::write(&list, [line("old"), line("new")].join("\n")).unwrap();
        let summary: WatchCheckSummary = invoke("check_watches", json!({"id": watch.id}))
            .deserialize()
            .unwrap();
        assert_eq!((summary.checked, summary.new_count), (1, 1));
        let snapshot: WatchSnapshot = invoke("get_watch_snapshot", json!({}))
            .deserialize()
            .unwrap();
        assert_eq!(snapshot.videos[0].video_id, "new");
        let result: WatchVideoResult = invoke(
            "handle_watch_videos",
            json!({"videos": [{"watch_id": watch.id, "video_id": "new"}], "action": "dismiss"}),
        )
        .deserialize()
        .unwrap();
        assert_eq!(result, WatchVideoResult::default());
        invoke(
            "update_watch",
            json!({"id": watch.id, "config": config, "enabled": false}),
        );
        let snapshot: WatchSnapshot = invoke("get_watch_snapshot", json!({}))
            .deserialize()
            .unwrap();
        assert!(snapshot.videos.is_empty() && !snapshot.watches[0].enabled);
        let removed: bool = invoke("remove_watch", json!({"id": watch.id}))
            .deserialize()
            .unwrap();
        assert!(removed);
    }

    #[test]
    fn tauri_ipc_router_executes_all_phase4_transcript_commands_end_to_end() {
        use crate::transcripts::{
            TranscriptDirectorySearchResult, TranscriptJobRecord, TranscriptOutputFormat,
            TranscriptPreviewFile, TranscriptPreviewResult, TranscriptQueueItem,
            TranscriptQueueSnapshot, TranscriptQueueStatus, TranscriptQueueSummary,
            TranscriptReport, TranscriptRequest,
        };

        let data = tempdir().expect("data dir");
        let work = tempdir().expect("work dir");
        let out_dir = work.path().join("transcripts");
        fs::create_dir_all(&out_dir).expect("mkdir out");

        let list_payload = work.path().join("t_list.json");
        fs::write(
            &list_payload,
            r#"{"channel":"IPC Transcript Channel","entries":[{"id":"tv1","title":"IPC Episode One","url":"tv1","upload_date":"20260701"}]}"#,
        )
        .expect("write list payload");

        let meta_payload = work.path().join("t_meta.json");
        fs::write(
            &meta_payload,
            r#"{"id":"tv1","title":"IPC Episode One","channel":"IPC Transcript Channel","upload_date":"20260701","subtitles":{"en":[{"ext":"vtt"}]},"automatic_captions":{}}"#,
        )
        .expect("write meta payload");

        let vtt_payload = work.path().join("t_sub.vtt");
        fs::write(
            &vtt_payload,
            "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nWelcome to IPC Rust archiving\n\n00:00:04.000 --> 00:00:06.000\nİstanbul searchable phrase\n",
        )
        .expect("write vtt payload");

        let stub_path = crate::process::fixtures::media_stub(
            work.path(),
            "transcript",
            &[&list_payload, &vtt_payload, &meta_payload],
        );

        let state = AppState::initialize(data.path().to_path_buf(), None).expect("init state");
        let mut settings = state.get_settings().expect("get settings");
        settings.transcript_output_path = out_dir.to_string_lossy().into_owned();
        settings.transcript_delay = 0.0;
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, stub_path.to_string_lossy().into_owned());
        state.save_settings(settings).expect("save settings");

        let app = tauri::test::mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![
                commands::transcripts::run_transcript,
                commands::transcripts::cancel_transcript_run,
                commands::transcripts::list_transcript_queue,
                commands::transcripts::get_transcript_queue_snapshot,
                commands::transcripts::add_transcript_queue_item,
                commands::transcripts::add_transcript_queue_items,
                commands::transcripts::remove_transcript_queue_item,
                commands::transcripts::clear_transcript_queue,
                commands::transcripts::reorder_transcript_queue,
                commands::transcripts::retry_transcript_queue_item,
                commands::transcripts::retry_failed_transcript_queue_items,
                commands::transcripts::start_transcript_queue,
                commands::transcripts::stop_transcript_queue,
                commands::transcripts::cancel_transcript_queue_item,
                commands::transcripts::subscribe_transcript_events,
                commands::transcripts::list_transcript_jobs,
                commands::transcripts::delete_transcript_job,
                commands::transcripts::clear_transcript_jobs,
                commands::transcripts::list_transcript_files,
                commands::transcripts::read_transcript_preview,
                commands::transcripts::search_transcripts,
            ])
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("build mock tauri app");

        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("build mock webview");

        let invoke_cmd = |cmd: &str, body: serde_json::Value| {
            tauri::test::get_ipc_response(
                &webview,
                tauri::webview::InvokeRequest {
                    cmd: cmd.into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: "http://tauri.localhost".parse().unwrap(),
                    body: body.into(),
                    headers: Default::default(),
                    invoke_key: tauri::test::INVOKE_KEY.to_string(),
                },
            )
        };

        // 1. cancel_transcript_run on unknown ID returns false
        let cancelled: bool = invoke_cmd(
            "cancel_transcript_run",
            serde_json::json!({ "jobId": "missing" }),
        )
        .expect("cancel_transcript_run")
        .deserialize()
        .expect("bool");
        assert!(!cancelled);

        // 2. run_transcript standalone with timestamps=true
        let single_req = TranscriptRequest {
            url: "https://www.youtube.com/@ipcchannel".into(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            languages: vec!["en".into()],
            output_format: TranscriptOutputFormat::Both,
            timestamps: true,
            delay: 0.0,
            ..Default::default()
        };
        let single_report: TranscriptReport = invoke_cmd(
            "run_transcript",
            serde_json::json!({
                "request": single_req,
                "onEvent": "__CHANNEL__:71"
            }),
        )
        .expect("run_transcript")
        .deserialize()
        .expect("TranscriptReport");
        assert_eq!(single_report.processed_count, Some(1));
        assert_eq!(single_report.channel_name, "IPC Transcript Channel");

        // 3. list_transcript_files / read_transcript_preview / search_transcripts
        let files: Vec<TranscriptPreviewFile> = invoke_cmd(
            "list_transcript_files",
            serde_json::json!({ "rootDir": out_dir.to_string_lossy().into_owned() }),
        )
        .expect("list_transcript_files")
        .deserialize()
        .expect("files");
        assert_eq!(files.len(), 2); // md + txt

        let md_entry = files.iter().find(|f| f.format == "md").expect("md entry");
        let preview: TranscriptPreviewResult = invoke_cmd(
            "read_transcript_preview",
            serde_json::json!({
                "filePath": md_entry.path,
                "rootDir": out_dir.to_string_lossy().into_owned(),
                "query": "istanbul",
                "caseSensitive": false
            }),
        )
        .expect("read_transcript_preview")
        .deserialize()
        .expect("preview");
        assert_eq!(preview.total_matches, 1);
        assert!(
            preview
                .body
                .contains("[00:00:01] Welcome to IPC Rust archiving")
        );

        let search_res: TranscriptDirectorySearchResult = invoke_cmd(
            "search_transcripts",
            serde_json::json!({
                "rootDir": out_dir.to_string_lossy().into_owned(),
                "query": "rust archiving",
                "formatFilter": "txt"
            }),
        )
        .expect("search_transcripts")
        .deserialize()
        .expect("search res");
        assert_eq!(search_res.files_scanned, 1);
        assert_eq!(search_res.total_matches, 1);

        // 4. subscribe_transcript_events + queue CRUD (add, batch add, reorder, cancel, retry, start, stop, clear)
        let init_snap: TranscriptQueueSnapshot = invoke_cmd(
            "subscribe_transcript_events",
            serde_json::json!({ "onEvent": "__CHANNEL__:72" }),
        )
        .expect("subscribe_transcript_events")
        .deserialize()
        .expect("snapshot");
        assert_eq!(init_snap.recent_jobs.len(), 1);

        let q1: TranscriptQueueItem = invoke_cmd(
            "add_transcript_queue_item",
            serde_json::json!({ "request": {
                "url": "https://www.youtube.com/@q1",
                "request": { "speech_fallback": true }
            } }),
        )
        .expect("add_transcript_queue_item")
        .deserialize()
        .expect("q1");
        assert!(q1.request.speech_fallback);

        let q_batch: Vec<TranscriptQueueItem> = invoke_cmd(
            "add_transcript_queue_items",
            serde_json::json!({
                "requests": [
                    { "url": "https://www.youtube.com/@q2" },
                    { "url": "https://www.youtube.com/@q3" }
                ]
            }),
        )
        .expect("add_transcript_queue_items")
        .deserialize()
        .expect("q_batch");
        assert_eq!(q_batch.len(), 2);

        let listed: Vec<TranscriptQueueItem> =
            invoke_cmd("list_transcript_queue", serde_json::json!({}))
                .expect("list_transcript_queue")
                .deserialize()
                .expect("listed");
        assert_eq!(listed.len(), 3);

        // Reorder puts q3 first
        let reordered: Vec<TranscriptQueueItem> = invoke_cmd(
            "reorder_transcript_queue",
            serde_json::json!({ "orderedIds": [q_batch[1].id, q1.id, q_batch[0].id] }),
        )
        .expect("reorder_transcript_queue")
        .deserialize()
        .expect("reordered");
        assert_eq!(reordered[0].id, q_batch[1].id);

        // Cancel q1 while queued, then retry it back to queued; cancel q2 then retry_failed
        let c1: bool = invoke_cmd(
            "cancel_transcript_queue_item",
            serde_json::json!({ "itemId": q1.id }),
        )
        .expect("cancel_transcript_queue_item")
        .deserialize()
        .expect("bool");
        assert!(c1);

        let retried_q1: TranscriptQueueItem = invoke_cmd(
            "retry_transcript_queue_item",
            serde_json::json!({ "itemId": q1.id }),
        )
        .expect("retry_transcript_queue_item")
        .deserialize()
        .expect("retried");
        assert_eq!(retried_q1.status, TranscriptQueueStatus::Queued);

        let _: bool = invoke_cmd(
            "cancel_transcript_queue_item",
            serde_json::json!({ "itemId": q_batch[0].id }),
        )
        .expect("cancel q2")
        .deserialize()
        .expect("bool");
        let reset_count: usize =
            invoke_cmd("retry_failed_transcript_queue_items", serde_json::json!({}))
                .expect("retry_failed")
                .deserialize()
                .expect("usize");
        assert_eq!(reset_count, 1);

        // Remove q3 so 2 items remain, then start_transcript_queue and wait for completion
        let removed: bool = invoke_cmd(
            "remove_transcript_queue_item",
            serde_json::json!({ "itemId": q_batch[1].id }),
        )
        .expect("remove_transcript_queue_item")
        .deserialize()
        .expect("bool");
        assert!(removed);

        let start_summary: TranscriptQueueSummary =
            invoke_cmd("start_transcript_queue", serde_json::json!({}))
                .expect("start_transcript_queue")
                .deserialize()
                .expect("summary");
        assert_eq!(start_summary.total, 2);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let snap: TranscriptQueueSnapshot =
                invoke_cmd("get_transcript_queue_snapshot", serde_json::json!({}))
                    .expect("get_transcript_queue_snapshot")
                    .deserialize()
                    .expect("snap");
            if !snap.summary.running && snap.summary.done == 2 {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "transcript queue did not finish in time: {snap:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }

        let stopped: usize = invoke_cmd("stop_transcript_queue", serde_json::json!({}))
            .expect("stop_transcript_queue")
            .deserialize()
            .expect("usize");
        assert_eq!(stopped, 0);

        let cleared_q: usize = invoke_cmd(
            "clear_transcript_queue",
            serde_json::json!({ "onlyFinished": true }),
        )
        .expect("clear_transcript_queue")
        .deserialize()
        .expect("usize");
        assert_eq!(cleared_q, 2);

        // 5. list_transcript_jobs / delete_transcript_job / clear_transcript_jobs
        let jobs: Vec<TranscriptJobRecord> = invoke_cmd(
            "list_transcript_jobs",
            serde_json::json!({ "query": "IPC Transcript", "limit": 20 }),
        )
        .expect("list_transcript_jobs")
        .deserialize()
        .expect("jobs");
        assert_eq!(jobs.len(), 3); // 1 single + 2 queued

        let del_job: bool = invoke_cmd(
            "delete_transcript_job",
            serde_json::json!({ "jobId": jobs[0].id }),
        )
        .expect("delete_transcript_job")
        .deserialize()
        .expect("bool");
        assert!(del_job);

        let cleared_jobs: usize = invoke_cmd("clear_transcript_jobs", serde_json::json!({}))
            .expect("clear_transcript_jobs")
            .deserialize()
            .expect("usize");
        assert_eq!(cleared_jobs, 2);
    }

    #[test]
    fn webview_cannot_bypass_output_validation_with_a_direct_path_permission() {
        let cap = include_str!("../capabilities/default.json");
        assert!(!cap.contains("opener:allow-open-path"));
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let csp = config["app"]["security"]["csp"].as_str().unwrap();
        assert!(
            csp.split(';')
                .any(|rule| rule.trim() == "script-src 'self'")
        );
    }
}
