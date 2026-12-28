use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::process::{ProcessOutput, ProcessSpec};
use crate::speech::SpeechManager;
use crate::transcripts::io::{
    self, ProgressSnapshot, ResumeIndex, atomic_write_json, atomic_write_text_with_replacer,
    build_cumulative_report, build_md_content, build_metadata_payload, build_metadata_videos_list,
    build_txt_content, channel_folder, collect_index_items_from_disk, count_partial_repaired,
    count_skip_reasons, format_upload_date, is_retryable_error, normalize_channel_url,
    relative_path_string, resolve_video_url, run_report_filename, save_progress, select_videos,
    should_write_progress, transcript_file_fields, utc_now, write_index_md, write_videos_csv,
    write_videos_json,
};
use crate::transcripts::models::{
    RawVideoEntry, SubtitleType, TranscriptOutputFormat, TranscriptPlannedItem,
    TranscriptProcessedItem, TranscriptProgress, TranscriptReport, TranscriptRequest,
    TranscriptSkippedItem, TranscriptVideo, VideoAction, VideoSubtitleMetadata,
};
use crate::transcripts::subtitle_parser::{
    find_subtitle_file, parse_subtitle_file, pick_subtitle, subtitle_skip_reason,
};
use crate::ytdlp::args::{
    YtDlpRuntimePaths, append_cookie_args, append_proxy_args, append_runtime_args, push_flag_value,
    validate_media_url,
};
use crate::ytdlp::cookies::detect_cookie_db_locked;
use crate::ytdlp::models::CookieSource;
use crate::ytdlp::{ResolvedYtDlpRuntime, summarize_ytdlp_error};

pub const TRANSCRIPT_LIST_TIMEOUT: Duration = Duration::from_secs(180);
pub const TRANSCRIPT_METADATA_TIMEOUT: Duration = Duration::from_secs(90);
pub const TRANSCRIPT_SUBTITLE_TIMEOUT: Duration = Duration::from_secs(90);

pub type SleeperFn =
    Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

pub type AtomicReplacerFn = Arc<dyn Fn(&Path, &Path) -> std::io::Result<()> + Send + Sync>;

/// Injectable `yt-dlp` adapter abstraction for transcript listing, metadata fetching,
/// and subtitle downloading. Enables fast deterministic unit/integration testing.
#[async_trait]
pub trait TranscriptYtDlpAdapter: Send + Sync {
    async fn list_videos(
        &self,
        url: &str,
        cookie_source: &CookieSource,
        cancel: Option<CancellationToken>,
    ) -> AppResult<(String, Vec<RawVideoEntry>)>;

    async fn fetch_metadata(
        &self,
        video_url: &str,
        cookie_source: &CookieSource,
        cancel: Option<CancellationToken>,
    ) -> AppResult<VideoSubtitleMetadata>;

    #[allow(clippy::too_many_arguments)]
    async fn download_subtitle(
        &self,
        video_url: &str,
        video_id: &str,
        lang: &str,
        sub_type: SubtitleType,
        out_dir: &Path,
        cookie_source: &CookieSource,
        cancel: Option<CancellationToken>,
    ) -> AppResult<Option<PathBuf>>;

    fn ffmpeg(&self) -> Option<&Path> {
        None
    }

    async fn download_audio(
        &self,
        _video_url: &str,
        _out_dir: &Path,
        _cookies: &CookieSource,
        _cancel: Option<CancellationToken>,
    ) -> AppResult<PathBuf> {
        Err(AppError::Internal("Audio download unavailable".into()))
    }
}

/// Production `yt-dlp` CLI adapter backed by `ResolvedYtDlpRuntime` and `crate::process`.
#[derive(Debug, Clone)]
pub struct CliYtDlpTranscriptAdapter {
    runtime: ResolvedYtDlpRuntime,
}

impl CliYtDlpTranscriptAdapter {
    pub fn new(runtime: ResolvedYtDlpRuntime) -> Self {
        Self { runtime }
    }

    pub fn runtime(&self) -> &ResolvedYtDlpRuntime {
        &self.runtime
    }
}

fn validate_cookie_file_exists(cookie_source: &CookieSource) -> AppResult<()> {
    if let CookieSource::File { path } = cookie_source {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(AppError::Validation(
                "Cookie file path cannot be empty".to_string(),
            ));
        }
        if !Path::new(trimmed).is_file() {
            return Err(AppError::Validation(format!(
                "Cookie file not found: '{trimmed}'"
            )));
        }
    }
    Ok(())
}

/// Builds shell-less CLI arguments for flat channel/playlist/video listing.
pub fn build_transcript_list_args(
    url: &str,
    cookie_source: &CookieSource,
    runtime: &YtDlpRuntimePaths,
) -> AppResult<Vec<String>> {
    let normalized = normalize_channel_url(url);
    let valid_url = validate_media_url(&normalized)?;
    let mut args = vec![
        "--dump-single-json".to_string(),
        "--flat-playlist".to_string(),
        "--skip-download".to_string(),
        "--no-warnings".to_string(),
        "--quiet".to_string(),
        "--color".to_string(),
        "never".to_string(),
    ];
    append_runtime_args(&mut args, runtime);
    append_proxy_args(&mut args, runtime.proxy_url.as_deref())?;
    append_cookie_args(&mut args, cookie_source)?;
    args.push("--".to_string());
    args.push(valid_url);
    Ok(args)
}

/// Builds shell-less CLI arguments for per-video subtitle metadata extraction.
pub fn build_transcript_metadata_args(
    video_url: &str,
    cookie_source: &CookieSource,
    runtime: &YtDlpRuntimePaths,
) -> AppResult<Vec<String>> {
    let valid_url = validate_media_url(video_url)?;
    let mut args = vec![
        "--dump-single-json".to_string(),
        "--no-playlist".to_string(),
        "--skip-download".to_string(),
        "--no-warnings".to_string(),
        "--quiet".to_string(),
        "--color".to_string(),
        "never".to_string(),
    ];
    append_runtime_args(&mut args, runtime);
    append_proxy_args(&mut args, runtime.proxy_url.as_deref())?;
    append_cookie_args(&mut args, cookie_source)?;
    args.push("--".to_string());
    args.push(valid_url);
    Ok(args)
}

/// Builds shell-less CLI arguments for downloading a single manual or auto subtitle file.
pub fn build_transcript_download_subtitle_args(
    video_url: &str,
    lang: &str,
    sub_type: SubtitleType,
    out_dir: &Path,
    cookie_source: &CookieSource,
    runtime: &YtDlpRuntimePaths,
) -> AppResult<Vec<String>> {
    let valid_url = validate_media_url(video_url)?;
    let clean_lang = lang.trim();
    if clean_lang.is_empty()
        || clean_lang.starts_with('-')
        || clean_lang.contains(',')
        || clean_lang.chars().any(char::is_control)
    {
        return Err(AppError::Validation(
            "Subtitle language must be a valid non-empty identifier".to_string(),
        ));
    }

    let mut args = vec![
        "--skip-download".to_string(),
        "--no-playlist".to_string(),
        "--no-progress".to_string(),
        "--no-warnings".to_string(),
        "--quiet".to_string(),
        "--color".to_string(),
        "never".to_string(),
        "--sub-format".to_string(),
        "vtt/best".to_string(),
    ];

    match sub_type {
        SubtitleType::Speech => {
            return Err(AppError::Validation(
                "Speech is not a subtitle track".into(),
            ));
        }
        SubtitleType::Manual => {
            args.push("--write-subs".to_string());
            args.push("--no-write-auto-subs".to_string());
        }
        SubtitleType::Auto => {
            args.push("--no-write-subs".to_string());
            args.push("--write-auto-subs".to_string());
        }
    }

    push_flag_value(&mut args, "--sub-langs", clean_lang.to_string());
    let escaped_dir = out_dir.to_string_lossy().replace('%', "%%");
    let out_tmpl = PathBuf::from(escaped_dir)
        .join("%(id)s")
        .to_string_lossy()
        .into_owned();
    push_flag_value(&mut args, "-o", out_tmpl);

    append_runtime_args(&mut args, runtime);
    append_proxy_args(&mut args, runtime.proxy_url.as_deref())?;
    append_cookie_args(&mut args, cookie_source)?;
    args.push("--".to_string());
    args.push(valid_url);
    Ok(args)
}

fn parse_json_object(raw: &str) -> AppResult<Value> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err(AppError::Process(
            "yt-dlp returned empty JSON output".to_string(),
        ));
    }

    if let Ok(val) = serde_json::from_str::<Value>(trimmed)
        && val.is_object()
    {
        return Ok(val);
    }

    for line in trimmed.lines().rev() {
        let candidate = line.trim();
        if candidate.starts_with('{')
            && let Ok(val) = serde_json::from_str::<Value>(candidate)
            && val.is_object()
        {
            return Ok(val);
        }
    }

    Err(AppError::Process(
        "Failed to parse JSON object from yt-dlp output".to_string(),
    ))
}

fn read_str(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn live_or_upcoming(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("is_live") == Some(&Value::Bool(true))
        || obj.get("is_upcoming") == Some(&Value::Bool(true))
        || matches!(
            obj.get("live_status").and_then(Value::as_str),
            Some("is_live" | "is_upcoming" | "post_live")
        )
}

fn over_speech_limit(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("duration")
        .and_then(Value::as_f64)
        .is_some_and(|s| s > 12.0 * 3600.0)
}

fn collect_flat_entries(entries: &[Value], videos: &mut Vec<RawVideoEntry>) {
    for entry in entries {
        let Some(entry_obj) = entry.as_object() else {
            continue;
        };
        if let Some(nested) = entry_obj.get("entries").and_then(Value::as_array) {
            collect_flat_entries(nested, videos);
            continue;
        }
        if entry_obj.get("_type").and_then(Value::as_str) == Some("playlist") {
            continue;
        }
        let Some(video_id) = read_str(entry_obj, "id") else {
            continue;
        };
        let title = read_str(entry_obj, "title").unwrap_or_else(|| video_id.clone());
        let webpage_url = read_str(entry_obj, "webpage_url");
        let url_field = read_str(entry_obj, "url");
        let url = resolve_video_url(webpage_url.as_deref(), url_field.as_deref(), &video_id);
        let upload_date = read_str(entry_obj, "upload_date");
        videos.push(RawVideoEntry {
            live_or_upcoming: live_or_upcoming(entry_obj),
            over_speech_limit: over_speech_limit(entry_obj),
            id: video_id,
            title,
            url,
            upload_date,
        });
    }
}

/// Parses `yt-dlp --dump-single-json --flat-playlist` output into `(channel_name, entries)`,
/// matching `legacy-python/core/transcripts/ytdlp_adapter.py::list_videos`.
pub fn parse_list_videos_json(raw: &str) -> AppResult<(String, Vec<RawVideoEntry>)> {
    let root = parse_json_object(raw)?;
    let obj = root
        .as_object()
        .ok_or_else(|| AppError::Process("yt-dlp JSON root is not an object".to_string()))?;

    let mut channel_name = read_str(obj, "channel")
        .or_else(|| read_str(obj, "uploader"))
        .or_else(|| read_str(obj, "title"))
        .unwrap_or_else(|| "channel".to_string());

    let mut videos = Vec::new();
    if let Some(entries) = obj.get("entries").and_then(Value::as_array) {
        collect_flat_entries(entries, &mut videos);
    } else if obj.get("_type").and_then(Value::as_str) != Some("playlist")
        && let Some(video_id) = read_str(obj, "id")
    {
        let title = read_str(obj, "title").unwrap_or_else(|| video_id.clone());
        let webpage_url = read_str(obj, "webpage_url");
        let url_field = read_str(obj, "url");
        let url = resolve_video_url(webpage_url.as_deref(), url_field.as_deref(), &video_id);
        let upload_date = read_str(obj, "upload_date");
        videos.push(RawVideoEntry {
            live_or_upcoming: live_or_upcoming(obj),
            over_speech_limit: over_speech_limit(obj),
            id: video_id,
            title,
            url,
            upload_date,
        });
        channel_name = read_str(obj, "channel")
            .or_else(|| read_str(obj, "uploader"))
            .unwrap_or(channel_name);
    }

    Ok((channel_name, videos))
}

fn extract_language_keys(obj: &serde_json::Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter(|(_, val)| !val.is_null())
                .map(|(lang, _)| lang.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// Parses `yt-dlp --dump-single-json --skip-download` video metadata including subtitle tracks.
pub fn parse_video_subtitle_metadata_json(raw: &str) -> AppResult<VideoSubtitleMetadata> {
    let root = parse_json_object(raw)?;
    let obj = root
        .as_object()
        .ok_or_else(|| AppError::Process("yt-dlp JSON root is not an object".to_string()))?;

    Ok(VideoSubtitleMetadata {
        language: read_str(obj, "language"),
        live_or_upcoming: live_or_upcoming(obj),
        over_speech_limit: over_speech_limit(obj),
        id: read_str(obj, "id").unwrap_or_default(),
        title: read_str(obj, "title"),
        channel: read_str(obj, "channel"),
        uploader: read_str(obj, "uploader"),
        upload_date: read_str(obj, "upload_date"),
        subtitles: extract_language_keys(obj, "subtitles"),
        automatic_captions: extract_language_keys(obj, "automatic_captions"),
    })
}

fn map_transcript_process_failure(
    output: &ProcessOutput,
    cookie_source: &CookieSource,
) -> AppError {
    let stderr = output.stderr_text();
    if let Some(cookie_err) = detect_cookie_db_locked(&stderr, cookie_source) {
        return cookie_err;
    }
    let stdout = output.stdout_text();
    if let Some(cookie_err) = detect_cookie_db_locked(&stdout, cookie_source) {
        return cookie_err;
    }
    AppError::Process(summarize_ytdlp_error(output))
}

fn build_ytdlp_spec(
    runtime: &ResolvedYtDlpRuntime,
    args: Vec<String>,
    timeout: Duration,
) -> ProcessSpec {
    ProcessSpec::new(&runtime.ytdlp_path)
        .args(args)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .no_window(true)
        .timeout(timeout)
}

#[async_trait]
impl TranscriptYtDlpAdapter for CliYtDlpTranscriptAdapter {
    async fn list_videos(
        &self,
        url: &str,
        cookie_source: &CookieSource,
        cancel: Option<CancellationToken>,
    ) -> AppResult<(String, Vec<RawVideoEntry>)> {
        validate_cookie_file_exists(cookie_source)?;
        let args = build_transcript_list_args(url, cookie_source, &self.runtime.paths)?;
        let spec = build_ytdlp_spec(&self.runtime, args, TRANSCRIPT_LIST_TIMEOUT);
        let output = self.runtime.capture(&spec, cancel).await?;
        if !output.success {
            return Err(map_transcript_process_failure(&output, cookie_source));
        }
        parse_list_videos_json(&output.stdout_text())
    }

    async fn fetch_metadata(
        &self,
        video_url: &str,
        cookie_source: &CookieSource,
        cancel: Option<CancellationToken>,
    ) -> AppResult<VideoSubtitleMetadata> {
        validate_cookie_file_exists(cookie_source)?;
        let args = build_transcript_metadata_args(video_url, cookie_source, &self.runtime.paths)?;
        let spec = build_ytdlp_spec(&self.runtime, args, TRANSCRIPT_METADATA_TIMEOUT);
        let output = self.runtime.capture(&spec, cancel).await?;
        if !output.success {
            return Err(map_transcript_process_failure(&output, cookie_source));
        }
        parse_video_subtitle_metadata_json(&output.stdout_text())
    }

    async fn download_subtitle(
        &self,
        video_url: &str,
        video_id: &str,
        lang: &str,
        sub_type: SubtitleType,
        out_dir: &Path,
        cookie_source: &CookieSource,
        cancel: Option<CancellationToken>,
    ) -> AppResult<Option<PathBuf>> {
        validate_cookie_file_exists(cookie_source)?;
        let args = build_transcript_download_subtitle_args(
            video_url,
            lang,
            sub_type,
            out_dir,
            cookie_source,
            &self.runtime.paths,
        )?;
        let spec = build_ytdlp_spec(&self.runtime, args, TRANSCRIPT_SUBTITLE_TIMEOUT);
        let output = self.runtime.capture(&spec, cancel).await?;
        if !output.success {
            return Err(map_transcript_process_failure(&output, cookie_source));
        }
        Ok(find_subtitle_file(out_dir, video_id, lang))
    }

    fn ffmpeg(&self) -> Option<&Path> {
        self.runtime.paths.ffmpeg_location.as_deref()
    }

    async fn download_audio(
        &self,
        video_url: &str,
        out_dir: &Path,
        cookies: &CookieSource,
        cancel: Option<CancellationToken>,
    ) -> AppResult<PathBuf> {
        validate_cookie_file_exists(cookies)?;
        let path = out_dir.join("audio");
        let mut args = [
            "--ignore-config",
            "--no-playlist",
            "--no-progress",
            "--quiet",
            "--fixup",
            "never",
            "-f",
            "ba/b",
            "-S",
            "lang,abr~64",
        ]
        .map(String::from)
        .to_vec();
        push_flag_value(&mut args, "-o", path.to_string_lossy().replace('%', "%%"));
        let paths = &self.runtime.paths;
        append_runtime_args(&mut args, paths);
        append_proxy_args(&mut args, paths.proxy_url.as_deref())?;
        append_cookie_args(&mut args, cookies)?;
        args.push("--".into());
        args.push(validate_media_url(video_url)?);
        let spec = build_ytdlp_spec(&self.runtime, args, Duration::from_secs(2 * 3600));
        let output = self.runtime.capture(&spec, cancel).await?;
        if !output.success {
            return Err(map_transcript_process_failure(&output, cookies));
        }
        if !path.is_file() {
            return Err(AppError::Process("Audio file was not downloaded".into()));
        }
        Ok(path)
    }
}

pub type ProgressCallbackFn = Arc<dyn Fn(TranscriptProgress) + Send + Sync>;
pub type LogCallbackFn = Arc<dyn Fn(String) + Send + Sync>;
pub type ProgressSavedCallbackFn = Arc<dyn Fn(&ProgressSnapshot) + Send + Sync>;

/// Optional live progress/log hooks and cancellation token passed into `TranscriptService::process`.
#[derive(Clone, Default)]
pub struct TranscriptServiceHooks {
    pub on_progress: Option<ProgressCallbackFn>,
    pub on_log: Option<LogCallbackFn>,
    pub on_progress_saved: Option<ProgressSavedCallbackFn>,
    pub cancel: CancellationToken,
}

impl TranscriptServiceHooks {
    pub fn with_cancel(cancel: CancellationToken) -> Self {
        Self {
            cancel,
            ..Default::default()
        }
    }

    fn check_cancelled(&self) -> AppResult<()> {
        if self.cancel.is_cancelled() {
            Err(AppError::Cancelled)
        } else {
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit(
        &self,
        index: usize,
        total: usize,
        global_index: usize,
        video_id: &str,
        title: &str,
        action: &str,
        message: &str,
    ) {
        if let Some(cb) = &self.on_progress {
            cb(TranscriptProgress {
                index,
                total,
                global_index,
                video_id: video_id.to_string(),
                title: title.to_string(),
                action: action.to_string(),
                message: message.to_string(),
            });
        }
        // The page renders speech events from structured progress. Avoid duplicating
        // every percentage and non-localized status in its live log.
        if !action.starts_with("speech")
            && message != "no_speech"
            && !message.starts_with("speech, ")
            && let Some(log_cb) = &self.on_log
        {
            log_cb(format!(
                "[{index}/{total}] #{global_index} {title}: {message}"
            ));
        }
    }
}

/// Validates and normalizes a `TranscriptRequest` with 100% parity with `service.py::_validate_request`.
pub fn validate_transcript_request(request: &TranscriptRequest) -> AppResult<TranscriptRequest> {
    let mut normalized = request.normalized();
    if normalized.url.trim().is_empty() {
        return Err(AppError::Validation("URL is required.".to_string()));
    }
    normalized.url = validate_media_url(&normalized.url)?;

    let trimmed_output_dir = normalized.output_dir.trim();
    if trimmed_output_dir.is_empty() {
        return Err(AppError::Validation("output_dir is required.".to_string()));
    }
    normalized.output_dir = trimmed_output_dir.to_string();
    if normalized.progress_interval < 1 {
        return Err(AppError::Validation(
            "progress_interval must be at least 1.".to_string(),
        ));
    }
    if normalized.languages.is_empty() {
        return Err(AppError::Validation(
            "At least one transcript language is required.".to_string(),
        ));
    }
    if let Some(max_v) = normalized.max_videos {
        if max_v == 0 {
            return Err(AppError::Validation(
                "max_videos must be a positive integer.".to_string(),
            ));
        }
        if normalized.start_index.is_some() || normalized.end_index.is_some() {
            return Err(AppError::Validation(
                "max_videos cannot be combined with start_index/end_index.".to_string(),
            ));
        }
    }
    if normalized.start_index == Some(0) {
        return Err(AppError::Validation(
            "start_index must be a positive integer.".to_string(),
        ));
    }
    if normalized.end_index == Some(0) {
        return Err(AppError::Validation(
            "end_index must be a positive integer.".to_string(),
        ));
    }
    if let (Some(start), Some(end)) = (normalized.start_index, normalized.end_index)
        && end < start
    {
        return Err(AppError::Validation(
            "end_index must be greater than or equal to start_index.".to_string(),
        ));
    }
    if !normalized.delay.is_finite() || normalized.delay < 0.0 {
        return Err(AppError::Validation(
            "delay must not be negative.".to_string(),
        ));
    }
    if normalized.retries < 1 {
        return Err(AppError::Validation(
            "retries must be at least 1.".to_string(),
        ));
    }
    if !normalized.retry_delay.is_finite() || normalized.retry_delay < 0.0 {
        return Err(AppError::Validation(
            "retry_delay must not be negative.".to_string(),
        ));
    }

    Ok(normalized)
}

pub fn default_sleeper() -> SleeperFn {
    Arc::new(|duration| Box::pin(tokio::time::sleep(duration)))
}

async fn sleep_cancellable(
    delay_secs: f64,
    cancel: &CancellationToken,
    sleeper: &SleeperFn,
) -> AppResult<()> {
    if cancel.is_cancelled() {
        return Err(AppError::Cancelled);
    }
    if !delay_secs.is_finite() || delay_secs <= 0.0 {
        return Ok(());
    }

    let mut remaining = delay_secs;
    while remaining > 1e-9 {
        let step_secs = remaining.min(0.1);
        let step = Duration::from_secs_f64(step_secs);
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(AppError::Cancelled),
            () = (sleeper)(step) => {}
        }
        remaining -= step_secs;
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
    }
    Ok(())
}

/// Retries an async operation up to `attempts` times on retryable errors with cancellable backoff.
pub async fn retry_async<T, F, Fut>(
    attempts: u32,
    delay_secs: f64,
    action: &str,
    cancel: &CancellationToken,
    sleeper: &SleeperFn,
    mut op: F,
) -> AppResult<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = AppResult<T>>,
{
    let total_attempts = attempts.max(1);
    let mut last_err: Option<AppError> = None;

    for attempt in 0..total_attempts {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        match op().await {
            Ok(value) => return Ok(value),
            Err(err) => {
                if !is_retryable_error(&err) {
                    return Err(err);
                }
                last_err = Some(err);
                if attempt + 1 < total_attempts {
                    sleep_cancellable(delay_secs, cancel, sleeper).await?;
                }
            }
        }
    }

    let err_detail = last_err
        .map(|e| e.to_string())
        .unwrap_or_else(|| "unknown error".to_string());
    Err(AppError::Process(format!(
        "{action} failed after {total_attempts} attempt(s): {err_detail}"
    )))
}

struct ScopedTempDir {
    path: PathBuf,
}

impl ScopedTempDir {
    fn create(prefix: &str) -> AppResult<Self> {
        let path = std::env::temp_dir().join(format!("{prefix}{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScopedTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Core transcript archiving service with 100% behavioral parity with
/// `legacy-python/core/transcripts/service.py`.
pub struct TranscriptService {
    speech: Option<Arc<SpeechManager>>,
    adapter: Arc<dyn TranscriptYtDlpAdapter>,
    sleeper: SleeperFn,
    atomic_replacer: Option<AtomicReplacerFn>,
}

impl TranscriptService {
    pub fn new(adapter: Arc<dyn TranscriptYtDlpAdapter>) -> Self {
        Self {
            adapter,
            speech: None,
            sleeper: default_sleeper(),
            atomic_replacer: None,
        }
    }

    pub fn from_runtime(runtime: ResolvedYtDlpRuntime) -> Self {
        Self::new(Arc::new(CliYtDlpTranscriptAdapter::new(runtime)))
    }

    pub fn with_speech(mut self, speech: Arc<SpeechManager>) -> Self {
        self.speech = Some(speech);
        self
    }

    pub fn with_sleeper(mut self, sleeper: SleeperFn) -> Self {
        self.sleeper = sleeper;
        self
    }

    pub fn with_atomic_replacer(mut self, replacer: AtomicReplacerFn) -> Self {
        self.atomic_replacer = Some(replacer);
        self
    }

    fn write_text_atomic(&self, path: &Path, content: &str) -> AppResult<()> {
        if let Some(replacer) = &self.atomic_replacer {
            let r = Arc::clone(replacer);
            atomic_write_text_with_replacer(path, content, move |src, dst| r(src, dst))
        } else {
            io::atomic_write_text(path, content)
        }
    }

    /// Processes a single transcript archiving request (normal, dry-run, or metadata-only).
    pub async fn process(
        &self,
        request: &TranscriptRequest,
        hooks: &TranscriptServiceHooks,
    ) -> AppResult<TranscriptReport> {
        let req = validate_transcript_request(request)?;
        hooks.check_cancelled()?;

        let (channel_name, all_videos) = self
            .adapter
            .list_videos(&req.url, &req.cookie_source, Some(hooks.cancel.clone()))
            .await?;
        hooks.check_cancelled()?;

        let total_channel_videos = all_videos.len();
        if total_channel_videos == 0 {
            return Err(AppError::Validation(
                "No videos found for the provided URL.".to_string(),
            ));
        }

        let selected_rows =
            select_videos(&all_videos, req.max_videos, req.start_index, req.end_index);
        let selected_videos: Vec<TranscriptVideo> = selected_rows
            .iter()
            .map(|(index, entry)| TranscriptVideo::from_entry(*index, entry))
            .collect();
        let run_videos = selected_videos.len();
        if run_videos == 0 {
            return Err(AppError::Validation(
                "The selected range contains no videos.".to_string(),
            ));
        }

        let channel_slug = channel_folder(&channel_name);
        let base_dir = req.output_path().join(channel_slug);

        if req.metadata_only {
            return Self::process_metadata_only(
                &req,
                &channel_name,
                total_channel_videos,
                &selected_videos,
                &base_dir,
            );
        }

        let txt_dir = base_dir.join("txt");
        let md_dir = base_dir.join("md");
        let progress_path = base_dir.join("progress.json");
        let report_path = base_dir.join("report.json");
        let last_run_report_path = base_dir.join("last_run_report.json");
        let cumulative_report_path = base_dir.join("cumulative_report.json");
        let reports_dir = base_dir.join("reports");
        let index_path = base_dir.join("index.md");

        hooks.check_cancelled()?;
        if !req.dry_run {
            fs::create_dir_all(&txt_dir)?;
            fs::create_dir_all(&md_dir)?;
            fs::create_dir_all(&reports_dir)?;
        }

        let mut processed: Vec<TranscriptProcessedItem> = Vec::new();
        let mut skipped: Vec<TranscriptSkippedItem> = Vec::new();
        let mut planned: Vec<TranscriptPlannedItem> = Vec::new();
        let mut resume = ResumeIndex::load(&base_dir, req.output_format);
        let run_started_at = utc_now();
        let mut last_global_index: Option<usize>;
        let mut would_process_count = 0usize;
        let mut would_skip_existing_count = 0usize;
        let mut would_repair_partial_count = 0usize;

        for (idx, video) in selected_videos.iter().enumerate() {
            let position = idx + 1;
            hooks.check_cancelled()?;

            let global_index = video.index;
            last_global_index = Some(global_index);
            let video_id = &video.video_id;
            let title = &video.title;
            let video_url = &video.url;

            let resolved = resume.resolve(video, req.force, req.output_format);
            if req.dry_run {
                let plan = Self::record_dry_run_plan(
                    resolved.action,
                    global_index,
                    video_id,
                    title,
                    video_url,
                    &resolved.basename,
                    req.force,
                    &mut planned,
                );
                match plan {
                    VideoAction::Skip => would_skip_existing_count += 1,
                    VideoAction::Repair => would_repair_partial_count += 1,
                    VideoAction::Process => would_process_count += 1,
                }
                hooks.emit(
                    position,
                    run_videos,
                    global_index,
                    video_id,
                    title,
                    plan.as_str(),
                    plan.as_str(),
                );
                continue;
            }

            if resolved.action == VideoAction::Skip {
                if req.output_format == TranscriptOutputFormat::Txt {
                    resume.record_txt(&base_dir, video_id, &resolved.basename, false)?;
                }
                let (txt_file, md_file) = transcript_file_fields(
                    req.output_format,
                    &resolved.txt_path,
                    &resolved.md_path,
                    &base_dir,
                );
                skipped.push(TranscriptSkippedItem {
                    index: global_index,
                    video_id: video_id.clone(),
                    title: title.clone(),
                    url: video_url.clone(),
                    reason: "already_exists".to_string(),
                    error: None,
                    basename: Some(resolved.basename.clone()),
                    txt_file,
                    md_file,
                });
                hooks.emit(
                    position,
                    run_videos,
                    global_index,
                    video_id,
                    title,
                    "skip",
                    "already exists",
                );
                Self::maybe_save_progress(
                    &progress_path,
                    &req,
                    &channel_name,
                    total_channel_videos,
                    run_videos,
                    position,
                    &processed,
                    &skipped,
                    last_global_index,
                    &run_started_at,
                    false,
                    hooks,
                )?;
                sleep_cancellable(req.delay, &hooks.cancel, &self.sleeper).await?;
                continue;
            }

            let mut on_error = false;
            let step_result = self
                .process_single_video(
                    &req,
                    &channel_name,
                    &base_dir,
                    video,
                    position,
                    run_videos,
                    &resolved,
                    &mut processed,
                    &mut skipped,
                    &mut resume,
                    hooks,
                )
                .await;

            match step_result {
                Ok(()) => {}
                Err(
                    err @ (AppError::CookieDbLocked { .. }
                    | AppError::Cancelled
                    | AppError::ToolMissing { .. }),
                ) => {
                    return Err(err);
                }
                Err(err) => {
                    on_error = true;
                    let err_text = err.to_string();
                    skipped.push(TranscriptSkippedItem {
                        index: global_index,
                        video_id: video_id.clone(),
                        title: title.clone(),
                        url: video_url.clone(),
                        reason: "error".to_string(),
                        error: Some(err_text.clone()),
                        basename: None,
                        txt_file: None,
                        md_file: None,
                    });
                    hooks.emit(
                        position,
                        run_videos,
                        global_index,
                        video_id,
                        title,
                        "error",
                        &err_text,
                    );
                }
            }

            Self::maybe_save_progress(
                &progress_path,
                &req,
                &channel_name,
                total_channel_videos,
                run_videos,
                position,
                &processed,
                &skipped,
                last_global_index,
                &run_started_at,
                on_error,
                hooks,
            )?;
            sleep_cancellable(req.delay, &hooks.cancel, &self.sleeper).await?;
        }

        if req.dry_run {
            return Ok(TranscriptReport {
                channel_url: req.url,
                channel_name,
                total_channel_videos,
                total_videos: total_channel_videos,
                start_index: req.start_index,
                end_index: req.end_index,
                max_videos: req.max_videos,
                languages: req.languages,
                manual_only: req.manual_only,
                auto_fallback: req.auto_fallback,
                keep_cues: req.keep_cues,
                dry_run: true,
                forced: req.force,
                retries: req.retries,
                output_format: req.output_format,
                timestamps: req.timestamps,
                metadata_only: req.metadata_only,
                progress_interval: req.progress_interval,
                output_path: base_dir.to_string_lossy().into_owned(),
                run_videos: Some(run_videos),
                run_started_at: Some(run_started_at),
                run_finished_at: Some(utc_now()),
                processed_count: None,
                skipped_count: None,
                existing_count: None,
                partial_repaired_count: None,
                error_count: None,
                other_skipped_count: None,
                report_path: None,
                last_run_report_path: None,
                cumulative_report_path: None,
                progress_path: None,
                index_path: None,
                chunk_report_path: None,
                processed: None,
                skipped: None,
                would_process_count: Some(would_process_count),
                would_skip_existing_count: Some(would_skip_existing_count),
                would_repair_partial_count: Some(would_repair_partial_count),
                would_write_files: Some(false),
                planned: Some(planned),
                selected_count: None,
                generated_at: None,
                videos_json_path: None,
                videos_csv_path: None,
                videos: None,
                would_write_metadata_files: None,
            });
        }

        Self::build_final_report(
            &req,
            &channel_name,
            total_channel_videos,
            run_videos,
            &base_dir,
            &report_path,
            &last_run_report_path,
            &cumulative_report_path,
            &progress_path,
            &index_path,
            &reports_dir,
            processed,
            skipped,
            run_started_at,
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_single_video(
        &self,
        req: &TranscriptRequest,
        channel_name: &str,
        base_dir: &Path,
        video: &TranscriptVideo,
        position: usize,
        run_videos: usize,
        resolved: &io::ResolvedVideoAction,
        processed: &mut Vec<TranscriptProcessedItem>,
        skipped: &mut Vec<TranscriptSkippedItem>,
        resume: &mut ResumeIndex,
        hooks: &TranscriptServiceHooks,
    ) -> AppResult<()> {
        let global_index = video.index;
        let video_id = &video.video_id;
        let video_url = &video.url;

        // Upcoming premieres may not have a playable format for the metadata call yet.
        let metadata = if req.speech_fallback && video.live_or_upcoming {
            VideoSubtitleMetadata {
                live_or_upcoming: true,
                ..Default::default()
            }
        } else {
            retry_async(
                req.retries,
                req.retry_delay,
                "Fetching video metadata",
                &hooks.cancel,
                &self.sleeper,
                || {
                    self.adapter.fetch_metadata(
                        video_url,
                        &req.cookie_source,
                        Some(hooks.cancel.clone()),
                    )
                },
            )
            .await?
        };

        hooks.check_cancelled()?;

        let upload_date = format_upload_date(
            metadata
                .upload_date
                .as_deref()
                .or(video.upload_date.as_deref()),
        );
        let resolved_title = metadata
            .title
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&video.title)
            .to_string();
        let resolved_channel = metadata
            .channel
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| metadata.uploader.as_deref().filter(|s| !s.is_empty()))
            .unwrap_or(channel_name)
            .to_string();

        let emit = |action: &str, message: &str| {
            hooks.emit(
                position,
                run_videos,
                global_index,
                video_id,
                &resolved_title,
                action,
                message,
            );
        };
        let mut skip = |reason: &str, message: &str| {
            skipped.push(TranscriptSkippedItem {
                index: global_index,
                video_id: video_id.clone(),
                title: resolved_title.clone(),
                url: video_url.clone(),
                reason: reason.to_string(),
                error: None,
                basename: None,
                txt_file: None,
                md_file: None,
            });
            emit("skip", message);
        };
        if req.speech_fallback && metadata.live_or_upcoming {
            skip(
                subtitle_skip_reason(req.manual_only, Some(&req.languages)),
                "no subtitles",
            );
            return Ok(());
        }
        let track = pick_subtitle(
            &metadata.subtitles,
            &metadata.automatic_captions,
            &req.languages,
            req.manual_only,
            req.auto_fallback,
        );
        let mut content = None;
        if let Some((lang, sub_type)) = track {
            let dir = ScopedTempDir::create("rpm_sub_")?;
            let download = retry_async(
                req.retries,
                req.retry_delay,
                "Downloading subtitles",
                &hooks.cancel,
                &self.sleeper,
                || {
                    self.adapter.download_subtitle(
                        video_url,
                        video_id,
                        &lang,
                        sub_type,
                        dir.path(),
                        &req.cookie_source,
                        Some(hooks.cancel.clone()),
                    )
                },
            )
            .await;
            hooks.check_cancelled()?;
            let path = match download {
                Ok(path) => path,
                Err(AppError::Cancelled) => return Err(AppError::Cancelled),
                Err(err @ AppError::CookieDbLocked { .. }) => return Err(err),
                Err(err) if !req.speech_fallback => return Err(err),
                Err(_) => None,
            };
            if let Some(path) = path {
                let text = parse_subtitle_file(&path, req.keep_cues, req.timestamps)?;
                if !text.trim().is_empty() {
                    content = Some((lang, sub_type, text));
                } else if !req.speech_fallback {
                    skip("empty_transcript", "empty transcript");
                    return Ok(());
                }
            } else if !req.speech_fallback {
                skip("subtitle_download_failed", "empty transcript");
                return Ok(());
            }
        } else if !req.speech_fallback {
            skip(
                subtitle_skip_reason(req.manual_only, Some(&req.languages)),
                "no subtitles",
            );
            return Ok(());
        }

        let (lang, sub_type, transcript) = if let Some(content) = content {
            content
        } else {
            if metadata.over_speech_limit || video.over_speech_limit {
                return Err(AppError::Validation(
                    "Audio longer than 12 hours is not supported".into(),
                ));
            }
            let Some((lang, text)) = self
                .transcribe_audio(req, video_url, metadata.language.as_deref(), hooks, emit)
                .await?
            else {
                skip("no_speech", "no_speech");
                return Ok(());
            };
            (lang, SubtitleType::Speech, text)
        };
        hooks.check_cancelled()?;

        if req.output_format.includes_txt() {
            self.write_text_atomic(&resolved.txt_path, &build_txt_content(&transcript))?;
            if req.output_format == TranscriptOutputFormat::Txt {
                resume.record_txt(base_dir, video_id, &resolved.basename, true)?;
            }
        }
        if req.output_format.includes_md() {
            let md_body = build_md_content(
                &resolved_title,
                video_url,
                &upload_date,
                &resolved_channel,
                video_id,
                &transcript,
                req.timestamps,
                sub_type == SubtitleType::Speech,
            );
            self.write_text_atomic(&resolved.md_path, &md_body)?;
        }

        let (txt_file, md_file) = transcript_file_fields(
            req.output_format,
            &resolved.txt_path,
            &resolved.md_path,
            base_dir,
        );
        processed.push(TranscriptProcessedItem {
            index: global_index,
            video_id: video_id.clone(),
            title: resolved_title.clone(),
            url: video_url.clone(),
            upload_date,
            basename: resolved.basename.clone(),
            subtitle_lang: lang.clone(),
            subtitle_type: sub_type,
            txt_file,
            md_file,
            partial_repaired: resolved.partial_repair,
        });
        hooks.emit(
            position,
            run_videos,
            global_index,
            video_id,
            &resolved_title,
            "saved",
            &format!("{sub_type}, {lang}"),
        );
        Ok(())
    }

    async fn transcribe_audio(
        &self,
        req: &TranscriptRequest,
        video_url: &str,
        language: Option<&str>,
        hooks: &TranscriptServiceHooks,
        emit: impl Fn(&str, &str) + Send,
    ) -> AppResult<Option<(String, String)>> {
        let speech = self.speech.as_ref().ok_or(AppError::SpeechNotInstalled)?;
        speech.ready_model()?;
        let ffmpeg = self
            .adapter
            .ffmpeg()
            .filter(|p| p.is_file())
            .ok_or_else(|| AppError::Validation("FFmpeg not found".into()))?;
        let temp = ScopedTempDir::create("rpm_audio_")?;
        emit("speech_audio", "downloading audio");
        let audio = retry_async(
            req.retries,
            req.retry_delay,
            "Downloading audio",
            &hooks.cancel,
            &self.sleeper,
            || {
                self.adapter.download_audio(
                    video_url,
                    temp.path(),
                    &req.cookie_source,
                    Some(hooks.cancel.clone()),
                )
            },
        )
        .await?;
        hooks.check_cancelled()?;
        if speech.busy() {
            emit("speech_wait", "waiting for speech recognition");
        }
        let mut input = Some(temp);
        let result = speech
            .transcribe(
                &audio,
                language,
                ffmpeg,
                hooks.cancel.clone(),
                move |percent| {
                    // The engine has finished reading the input once conversion completes.
                    if percent >= 10 {
                        input.take();
                    }
                    emit("speech", &format!("{percent}%"));
                },
            )
            .await?;
        hooks.check_cancelled()?;
        let Some(result) = result else {
            return Ok(None);
        };
        let text = parse_subtitle_file(&result.srt_path, req.keep_cues, req.timestamps)?;
        Ok((!text.trim().is_empty()).then_some((result.language, text)))
    }

    #[allow(clippy::too_many_arguments)]
    fn record_dry_run_plan(
        action: VideoAction,
        global_index: usize,
        video_id: &str,
        title: &str,
        video_url: &str,
        basename: &str,
        force: bool,
        planned: &mut Vec<TranscriptPlannedItem>,
    ) -> VideoAction {
        match action {
            VideoAction::Skip => {
                planned.push(TranscriptPlannedItem {
                    index: global_index,
                    video_id: video_id.to_string(),
                    title: title.to_string(),
                    url: video_url.to_string(),
                    action: VideoAction::Skip,
                    reason: Some("already_exists".to_string()),
                    basename: basename.to_string(),
                    forced: None,
                });
                VideoAction::Skip
            }
            VideoAction::Repair => {
                planned.push(TranscriptPlannedItem {
                    index: global_index,
                    video_id: video_id.to_string(),
                    title: title.to_string(),
                    url: video_url.to_string(),
                    action: VideoAction::Repair,
                    reason: None,
                    basename: basename.to_string(),
                    forced: None,
                });
                VideoAction::Repair
            }
            VideoAction::Process => {
                planned.push(TranscriptPlannedItem {
                    index: global_index,
                    video_id: video_id.to_string(),
                    title: title.to_string(),
                    url: video_url.to_string(),
                    action: VideoAction::Process,
                    reason: None,
                    basename: basename.to_string(),
                    forced: Some(force),
                });
                VideoAction::Process
            }
        }
    }

    fn process_metadata_only(
        req: &TranscriptRequest,
        channel_name: &str,
        total_channel_videos: usize,
        selected_videos: &[TranscriptVideo],
        base_dir: &Path,
    ) -> AppResult<TranscriptReport> {
        let selected_count = selected_videos.len();
        let metadata_videos = build_metadata_videos_list(selected_videos);
        let generated_at = utc_now();
        let videos_json_path = base_dir.join("videos.json");
        let videos_csv_path = base_dir.join("videos.csv");

        let payload = build_metadata_payload(
            &req.url,
            channel_name,
            total_channel_videos,
            selected_count,
            req.start_index,
            req.end_index,
            req.max_videos,
            metadata_videos.clone(),
            Some(generated_at.clone()),
        );

        if !req.dry_run {
            fs::create_dir_all(base_dir)?;
            write_videos_json(&videos_json_path, &payload)?;
            write_videos_csv(&videos_csv_path, &metadata_videos)?;
        }

        Ok(TranscriptReport {
            channel_url: req.url.clone(),
            channel_name: channel_name.to_string(),
            total_channel_videos,
            total_videos: total_channel_videos,
            start_index: req.start_index,
            end_index: req.end_index,
            max_videos: req.max_videos,
            languages: req.languages.clone(),
            manual_only: req.manual_only,
            auto_fallback: req.auto_fallback,
            keep_cues: req.keep_cues,
            dry_run: req.dry_run,
            forced: req.force,
            retries: req.retries,
            output_format: req.output_format,
            timestamps: req.timestamps,
            metadata_only: true,
            progress_interval: req.progress_interval,
            output_path: base_dir.to_string_lossy().into_owned(),
            run_videos: None,
            run_started_at: None,
            run_finished_at: None,
            processed_count: None,
            skipped_count: None,
            existing_count: None,
            partial_repaired_count: None,
            error_count: None,
            other_skipped_count: None,
            report_path: None,
            last_run_report_path: None,
            cumulative_report_path: None,
            progress_path: None,
            index_path: None,
            chunk_report_path: None,
            processed: None,
            skipped: None,
            would_process_count: None,
            would_skip_existing_count: None,
            would_repair_partial_count: None,
            would_write_files: None,
            planned: None,
            selected_count: Some(selected_count),
            generated_at: Some(generated_at),
            videos_json_path: Some(videos_json_path.to_string_lossy().into_owned()),
            videos_csv_path: Some(videos_csv_path.to_string_lossy().into_owned()),
            videos: Some(metadata_videos),
            would_write_metadata_files: Some(!req.dry_run),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn maybe_save_progress(
        progress_path: &Path,
        req: &TranscriptRequest,
        channel_name: &str,
        total_channel_videos: usize,
        run_videos: usize,
        position: usize,
        processed: &[TranscriptProcessedItem],
        skipped: &[TranscriptSkippedItem],
        last_global_index: Option<usize>,
        run_started_at: &str,
        on_error: bool,
        hooks: &TranscriptServiceHooks,
    ) -> AppResult<()> {
        if !should_write_progress(
            position,
            req.progress_interval,
            position == run_videos,
            on_error,
        ) {
            return Ok(());
        }

        let skip_counts = count_skip_reasons(skipped);
        let snapshot = ProgressSnapshot {
            channel_url: req.url.clone(),
            channel_name: channel_name.to_string(),
            total_channel_videos,
            total_videos: total_channel_videos,
            run_videos,
            start_index: req.start_index,
            end_index: req.end_index,
            max_videos: req.max_videos,
            forced: req.force,
            manual_only: req.manual_only,
            retries: req.retries,
            run_started_at: run_started_at.to_string(),
            last_updated_at: utc_now(),
            last_global_index,
            processed_count: processed.len(),
            skipped_count: skipped.len(),
            existing_count: skip_counts.existing_count,
            partial_repaired_count: count_partial_repaired(processed),
            error_count: skip_counts.error_count,
            other_skipped_count: skip_counts.other_skipped_count,
            processed: processed.to_vec(),
            skipped: skipped.to_vec(),
            auto_fallback: req.auto_fallback,
            languages: req.languages.clone(),
            keep_cues: req.keep_cues,
            output_format: req.output_format,
            timestamps: req.timestamps,
            metadata_only: req.metadata_only,
            progress_interval: req.progress_interval,
        };

        save_progress(progress_path, &snapshot)?;
        if let Some(cb) = &hooks.on_progress_saved {
            cb(&snapshot);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn build_final_report(
        req: &TranscriptRequest,
        channel_name: &str,
        total_channel_videos: usize,
        run_videos: usize,
        base_dir: &Path,
        report_path: &Path,
        last_run_report_path: &Path,
        cumulative_report_path: &Path,
        progress_path: &Path,
        index_path: &Path,
        reports_dir: &Path,
        processed: Vec<TranscriptProcessedItem>,
        skipped: Vec<TranscriptSkippedItem>,
        run_started_at: String,
    ) -> AppResult<TranscriptReport> {
        let skip_counts = count_skip_reasons(&skipped);
        let partial_repaired_count = count_partial_repaired(&processed);
        let chunk_report_path = reports_dir.join(run_report_filename(
            req.start_index,
            req.end_index,
            req.max_videos,
            total_channel_videos,
        ));

        let report = TranscriptReport {
            channel_url: req.url.clone(),
            channel_name: channel_name.to_string(),
            total_channel_videos,
            total_videos: total_channel_videos,
            start_index: req.start_index,
            end_index: req.end_index,
            max_videos: req.max_videos,
            languages: req.languages.clone(),
            manual_only: req.manual_only,
            auto_fallback: req.auto_fallback,
            keep_cues: req.keep_cues,
            dry_run: req.dry_run,
            forced: req.force,
            retries: req.retries,
            output_format: req.output_format,
            timestamps: req.timestamps,
            metadata_only: req.metadata_only,
            progress_interval: req.progress_interval,
            output_path: base_dir.to_string_lossy().into_owned(),
            run_videos: Some(run_videos),
            run_started_at: Some(run_started_at),
            run_finished_at: Some(utc_now()),
            processed_count: Some(processed.len()),
            skipped_count: Some(skipped.len()),
            existing_count: Some(skip_counts.existing_count),
            partial_repaired_count: Some(partial_repaired_count),
            error_count: Some(skip_counts.error_count),
            other_skipped_count: Some(skip_counts.other_skipped_count),
            report_path: Some(report_path.to_string_lossy().into_owned()),
            last_run_report_path: Some(last_run_report_path.to_string_lossy().into_owned()),
            cumulative_report_path: Some(cumulative_report_path.to_string_lossy().into_owned()),
            progress_path: Some(progress_path.to_string_lossy().into_owned()),
            index_path: Some(index_path.to_string_lossy().into_owned()),
            chunk_report_path: Some(relative_path_string(&chunk_report_path, base_dir)),
            processed: Some(processed),
            skipped: Some(skipped),
            would_process_count: None,
            would_skip_existing_count: None,
            would_repair_partial_count: None,
            would_write_files: None,
            planned: None,
            selected_count: None,
            generated_at: None,
            videos_json_path: None,
            videos_csv_path: None,
            videos: None,
            would_write_metadata_files: None,
        };

        atomic_write_json(&chunk_report_path, &report)?;
        atomic_write_json(last_run_report_path, &report)?;
        atomic_write_json(report_path, &report)?;

        let cumulative = build_cumulative_report(
            base_dir,
            &req.url,
            channel_name,
            total_channel_videos,
            &base_dir.join("md"),
            &base_dir.join("txt"),
            reports_dir,
            req.output_format,
            req.timestamps,
        );
        atomic_write_json(cumulative_report_path, &cumulative)?;

        let index_items = collect_index_items_from_disk(
            &base_dir.join("md"),
            &base_dir.join("txt"),
            req.output_format,
        );
        write_index_md(index_path, channel_name, &index_items, req.output_format)?;

        Ok(report)
    }
}
