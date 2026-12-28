pub mod args;
pub mod cookies;
pub mod models;
pub mod progress;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::process::{
    OutputStream, ProcessOutput, ProcessSpec, run_command_capture, run_command_streaming,
};
use crate::storage::db::{Database, NewHistoryEntry};
use crate::tools::{ToolKind, ToolSearchConfig, discover_tool_path, require_tool};
use crate::ytdlp::args::{
    PRINT_DONE_PREFIX, PROGRESS_DL_PREFIX, PROGRESS_PP_PREFIX, YtDlpRuntimePaths,
    build_download_args, build_info_args, build_playlist_args, build_search_args,
    effective_output_format,
};
use crate::ytdlp::cookies::detect_cookie_db_locked;
use crate::ytdlp::models::{
    ChapterInfo, CookieSource, DownloadOptions, DownloadProgressEvent, DownloadResult,
    DownloadedFileInfo, FormatOption, PlaylistEntry, SearchResult, SubtitleTrackInfo, VideoInfo,
};
use crate::ytdlp::progress::{CompletionRecord, ParsedOutputLine, parse_ytdlp_line, strip_ansi};

pub const INFO_TIMEOUT: Duration = Duration::from_secs(60);
pub const PLAYLIST_TIMEOUT: Duration = Duration::from_secs(90);
pub const SEARCH_TIMEOUT: Duration = Duration::from_secs(45);

/// Resolved executable paths for `yt-dlp` and its optional companion binaries.
#[derive(Debug, Clone)]
pub struct ResolvedYtDlpRuntime {
    pub ytdlp_path: PathBuf,
    pub paths: YtDlpRuntimePaths,
}

// yt-dlp can echo the proxy on either stream, including in errors saved by the queue.
struct ProxyRedactor(Option<String>);

impl ProxyRedactor {
    fn new(proxy_url: Option<&str>) -> Self {
        Self(
            proxy_url
                .and_then(|url| url.split_once("://"))
                .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
                .and_then(|authority| authority.rsplit_once('@'))
                .filter(|(auth, _)| !auth.is_empty())
                .map(|(auth, _)| format!("{auth}@")),
        )
    }

    fn redact(&self, line: &mut String) {
        if let Some(auth) = &self.0
            && line.contains(auth)
        {
            *line = line.replace(auth, "[redacted]@");
        }
    }

    fn redact_output(&self, output: &mut ProcessOutput) {
        if self.0.is_some() {
            for line in output.stderr.iter_mut().chain(&mut output.stdout) {
                self.redact(line);
            }
        }
    }
}

impl ResolvedYtDlpRuntime {
    pub(crate) async fn capture(
        &self,
        spec: &ProcessSpec,
        cancel: Option<CancellationToken>,
    ) -> AppResult<ProcessOutput> {
        let mut output = run_command_capture(spec, cancel).await?;
        if !output.success {
            ProxyRedactor::new(self.paths.proxy_url.as_deref()).redact_output(&mut output);
        }
        Ok(output)
    }

    /// Resolves `yt-dlp` (required) plus `ffmpeg` and `deno` (optional) using Phase 1 tool discovery.
    pub fn discover(config: &ToolSearchConfig) -> AppResult<Self> {
        let ytdlp_path = require_tool(ToolKind::YtDlp, config)?;
        let ffmpeg_location = discover_tool_path(ToolKind::Ffmpeg, config).map(|(path, _)| path);
        let deno_path = discover_tool_path(ToolKind::Deno, config).map(|(path, _)| path);

        Ok(Self {
            ytdlp_path,
            paths: YtDlpRuntimePaths {
                proxy_url: None,
                download_archive_path: None,
                ffmpeg_location,
                deno_path,
            },
        })
    }
}

/// Thread-safe registry of active download cancellation tokens.
#[derive(Clone, Default)]
pub struct ActiveDownloads {
    tokens: Arc<Mutex<HashMap<String, CancellationToken>>>,
}

/// RAII drop guard that guarantees a download ID is removed from `ActiveDownloads`
/// upon completion, error, cancellation, or panic.
pub struct ActiveDownloadGuard {
    id: String,
    tokens: Arc<Mutex<HashMap<String, CancellationToken>>>,
}

impl Drop for ActiveDownloadGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.tokens.lock() {
            map.remove(&self.id);
        }
    }
}

impl ActiveDownloads {
    pub fn register(
        &self,
        download_id: String,
    ) -> AppResult<(CancellationToken, ActiveDownloadGuard)> {
        let token = CancellationToken::new();
        let guard = self.register_with_token(download_id, token.clone())?;
        Ok((token, guard))
    }

    pub fn register_with_token(
        &self,
        download_id: String,
        token: CancellationToken,
    ) -> AppResult<ActiveDownloadGuard> {
        let mut map = self
            .tokens
            .lock()
            .map_err(|_| AppError::Internal("ActiveDownloads lock poisoned".to_string()))?;

        if map.contains_key(&download_id) {
            return Err(AppError::Validation(format!(
                "Download '{download_id}' is already active"
            )));
        }

        map.insert(download_id.clone(), token);
        Ok(ActiveDownloadGuard {
            id: download_id,
            tokens: Arc::clone(&self.tokens),
        })
    }

    /// Cancels an active download by ID. Returns `true` if a matching active download was found.
    pub fn cancel(&self, download_id: &str) -> AppResult<bool> {
        let map = self
            .tokens
            .lock()
            .map_err(|_| AppError::Internal("ActiveDownloads lock poisoned".to_string()))?;
        if let Some(token) = map.get(download_id) {
            token.cancel();
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Cancels all active downloads and returns how many tokens were triggered.
    pub fn cancel_all(&self) -> AppResult<usize> {
        let map = self
            .tokens
            .lock()
            .map_err(|_| AppError::Internal("ActiveDownloads lock poisoned".to_string()))?;
        let count = map.len();
        for token in map.values() {
            token.cancel();
        }
        Ok(count)
    }

    pub fn active_count(&self) -> usize {
        self.tokens.lock().map(|map| map.len()).unwrap_or(0)
    }
}

fn validate_cookie_source_runtime(cookie_source: &CookieSource) -> AppResult<()> {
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

pub(crate) fn summarize_ytdlp_error(output: &ProcessOutput) -> String {
    if let Some(index) = output.stderr.iter().rposition(|l| l.contains("ERROR:")) {
        let line = output.stderr[index].trim();
        // Some messages begin with a carriage return, so their text arrives as the next line.
        let text = output.stderr[index + 1..]
            .iter()
            .map(|l| l.trim())
            .find(|l| line.ends_with("ERROR:") && !l.is_empty());
        return match text {
            Some(text) => format!("{line} {text}"),
            None => line.to_string(),
        };
    }
    if let Some(last_err) = output
        .stderr
        .iter()
        .rev()
        .map(|l| l.trim())
        .find(|l| !l.is_empty())
    {
        return last_err.to_string();
    }
    if let Some(last_out) = output
        .stdout
        .iter()
        .rev()
        .map(|l| l.trim())
        .find(|l| !l.is_empty())
    {
        return last_out.to_string();
    }
    format!("yt-dlp exited unsuccessfully (code {:?})", output.exit_code)
}

fn map_ytdlp_failure(output: &ProcessOutput, cookie_source: &CookieSource) -> AppError {
    let stderr = output.stderr_text();
    if let Some(cookie_err) = detect_cookie_db_locked(&stderr, cookie_source) {
        return cookie_err;
    }
    AppError::Process(summarize_ytdlp_error(output))
}

// ═══════════════════════════════════════════════════════════════════════════
//  JSON PARSERS
// ═══════════════════════════════════════════════════════════════════════════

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

    // Fallback: if stray warning lines preceded the JSON payload, pick the last JSON object line.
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

fn read_u64(obj: &serde_json::Map<String, Value>, key: &str) -> Option<u64> {
    let val = obj.get(key)?;
    if val.is_boolean() {
        return None;
    }
    val.as_u64().or_else(|| {
        val.as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map(|n| n.round() as u64)
    })
}

fn read_u32(obj: &serde_json::Map<String, Value>, key: &str) -> Option<u32> {
    read_u64(obj, key).and_then(|n| u32::try_from(n).ok())
}

fn read_f64(obj: &serde_json::Map<String, Value>, key: &str) -> Option<f64> {
    let val = obj.get(key)?;
    if val.is_boolean() {
        return None;
    }
    val.as_f64().filter(|n| n.is_finite())
}

fn extract_thumbnails(obj: &serde_json::Map<String, Value>) -> (Option<String>, Vec<String>) {
    let mut urls = Vec::new();
    let mut best_url: Option<String> = None;
    let mut best_area: u64 = 0;

    if let Some(items) = obj.get("thumbnails").and_then(Value::as_array) {
        for item in items {
            let Some(t_obj) = item.as_object() else {
                continue;
            };
            let Some(url) = read_str(t_obj, "url") else {
                continue;
            };
            let w = read_u64(t_obj, "width").unwrap_or(0);
            let h = read_u64(t_obj, "height").unwrap_or(0);
            let area = w.saturating_mul(h);
            if best_url.is_none() || area >= best_area {
                best_area = area;
                best_url = Some(url.clone());
            }
            urls.push(url);
        }
    }

    let primary = read_str(obj, "thumbnail").or(best_url);
    (primary, urls)
}

fn resolve_entry_url(obj: &serde_json::Map<String, Value>, id: &str) -> String {
    for key in ["webpage_url", "original_url", "url"] {
        if let Some(u) = read_str(obj, key) {
            let lower = u.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                return u;
            }
        }
    }

    let ie_key = read_str(obj, "ie_key")
        .or_else(|| read_str(obj, "extractor_key"))
        .unwrap_or_default();
    let ie_lower = ie_key.to_ascii_lowercase();
    let is_youtube_ie = ie_lower.contains("youtube");

    if !id.is_empty() && is_youtube_ie {
        return format!("https://www.youtube.com/watch?v={id}");
    }

    if let Some(raw_url) = read_str(obj, "url") {
        if !raw_url.contains("://")
            && (ie_lower.is_empty() || is_youtube_ie)
            && raw_url == id
            && id.len() == 11
        {
            return format!("https://www.youtube.com/watch?v={id}");
        }
        return raw_url;
    }

    if !id.is_empty() && ie_lower.is_empty() {
        format!("https://www.youtube.com/watch?v={id}")
    } else {
        String::new()
    }
}

pub(crate) fn canonical_http_header(name: &str) -> Option<&'static str> {
    ["Cookie", "Referer", "User-Agent"]
        .into_iter()
        .find(|allowed| name.eq_ignore_ascii_case(allowed))
}

fn extract_allowlisted_http_headers(
    obj: &serde_json::Map<String, Value>,
) -> BTreeMap<String, String> {
    let Some(headers) = obj.get("http_headers").and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    headers
        .iter()
        .filter_map(|(name, value)| {
            let key = canonical_http_header(name)?;
            let raw = value.as_str()?;
            let trimmed = raw.trim();
            if trimmed.is_empty() || raw.chars().any(char::is_control) {
                return None;
            }
            Some((key.to_owned(), trimmed.to_owned()))
        })
        .collect()
}

fn parse_format_option(val: &Value) -> Option<FormatOption> {
    let obj = val.as_object()?;
    let format_id = read_str(obj, "format_id")?;
    let ext = read_str(obj, "ext").unwrap_or_default();

    Some(FormatOption {
        http_headers: extract_allowlisted_http_headers(obj),
        format_id,
        ext,
        language: read_str(obj, "language"),
        audio_channels: read_u32(obj, "audio_channels"),
        dynamic_range: read_str(obj, "dynamic_range"),
        format_note: read_str(obj, "format_note"),
        resolution: read_str(obj, "resolution"),
        width: read_u32(obj, "width"),
        height: read_u32(obj, "height"),
        fps: read_f64(obj, "fps"),
        vcodec: read_str(obj, "vcodec"),
        acodec: read_str(obj, "acodec"),
        protocol: read_str(obj, "protocol"),
        url: read_str(obj, "url"),
        filesize: read_u64(obj, "filesize"),
        filesize_approx: read_u64(obj, "filesize_approx"),
        tbr: read_f64(obj, "tbr"),
        abr: read_f64(obj, "abr"),
        vbr: read_f64(obj, "vbr"),
    })
}

pub(crate) fn parse_playlist_entry(val: &Value, index: usize) -> Option<PlaylistEntry> {
    let obj = val.as_object()?;
    let id = read_str(obj, "id").unwrap_or_default();
    let url = resolve_entry_url(obj, &id);
    let resolved_index = read_u64(obj, "playlist_index")
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n > 0)
        .unwrap_or(index);
    let title = read_str(obj, "title")
        .or_else(|| (!url.is_empty()).then(|| url.clone()))
        .unwrap_or_else(|| format!("Video {resolved_index}"));
    let (thumbnail, _) = extract_thumbnails(obj);

    Some(PlaylistEntry {
        index: resolved_index,
        id,
        title,
        url,
        duration: read_f64(obj, "duration"),
        uploader: read_str(obj, "uploader").or_else(|| read_str(obj, "channel")),
        thumbnail,
        upload_date: read_str(obj, "upload_date"),
    })
}

/// Parses `yt-dlp --dump-single-json` output into a typed `VideoInfo`.
pub fn parse_video_info_json(raw: &str) -> AppResult<VideoInfo> {
    let root = parse_json_object(raw)?;
    let obj = root
        .as_object()
        .ok_or_else(|| AppError::Process("yt-dlp JSON root is not an object".to_string()))?;

    let id = read_str(obj, "id").unwrap_or_default();
    let webpage_url = read_str(obj, "webpage_url")
        .or_else(|| read_str(obj, "original_url"))
        .or_else(|| read_str(obj, "url"))
        .unwrap_or_default();
    let title = read_str(obj, "title")
        .or_else(|| (!webpage_url.is_empty()).then(|| webpage_url.clone()))
        .unwrap_or_else(|| "Bilinmiyor".to_string());

    let type_tag = read_str(obj, "_type").unwrap_or_default();
    let entries_array = obj.get("entries").and_then(Value::as_array);
    let is_playlist =
        matches!(type_tag.as_str(), "playlist" | "multi_video") || entries_array.is_some();

    let entries: Vec<PlaylistEntry> = entries_array
        .map(|arr| {
            arr.iter()
                .enumerate()
                .filter_map(|(idx, item)| parse_playlist_entry(item, idx + 1))
                .collect()
        })
        .unwrap_or_default();

    let formats: Vec<FormatOption> = obj
        .get("formats")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_format_option).collect())
        .unwrap_or_default();

    let (thumbnail, _) = extract_thumbnails(obj);
    let playlist_count = if is_playlist {
        read_u64(obj, "playlist_count")
            .and_then(|n| usize::try_from(n).ok())
            .or(Some(entries.len()))
    } else {
        None
    };

    let stream_url = if is_playlist {
        None
    } else {
        read_str(obj, "url")
    };

    let mut available_subtitles = Vec::new();
    for (key, is_auto) in [("subtitles", false), ("automatic_captions", true)] {
        let Some(tracks) = obj.get(key).and_then(Value::as_object) else {
            continue;
        };
        for (lang, variants) in tracks {
            let Some(variants) = variants.as_array() else {
                continue;
            };
            if lang.trim().is_empty()
                || lang.eq_ignore_ascii_case("live_chat")
                || variants.is_empty()
            {
                continue;
            }
            let mut name = None;
            let mut formats = Vec::new();
            for variant in variants.iter().filter_map(Value::as_object) {
                name = name.or_else(|| read_str(variant, "name"));
                if let Some(ext) = read_str(variant, "ext") {
                    formats.push(ext);
                }
            }
            formats.sort();
            formats.dedup();
            available_subtitles.push(SubtitleTrackInfo {
                lang: lang.clone(),
                name,
                is_auto,
                formats,
            });
        }
    }
    available_subtitles.sort_by(|a, b| (a.is_auto, &a.lang).cmp(&(b.is_auto, &b.lang)));

    let mut chapters: Vec<_> = obj
        .get("chapters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(idx, c)| {
            ChapterInfo::validated(
                idx,
                c.get("title").and_then(Value::as_str),
                c.get("start_time")?.as_f64()?,
                c.get("end_time")?.as_f64()?,
            )
        })
        .collect();
    chapters.sort_by(ChapterInfo::by_time);
    Ok(VideoInfo {
        chapters,
        available_subtitles,
        http_headers: extract_allowlisted_http_headers(obj),
        id,
        title,
        webpage_url,
        uploader: read_str(obj, "uploader"),
        channel: read_str(obj, "channel"),
        duration: read_f64(obj, "duration"),
        view_count: read_u64(obj, "view_count"),
        upload_date: read_str(obj, "upload_date"),
        description: read_str(obj, "description"),
        thumbnail,
        ext: read_str(obj, "ext"),
        stream_url,
        filesize: read_u64(obj, "filesize"),
        filesize_approx: read_u64(obj, "filesize_approx"),
        is_playlist,
        playlist_count,
        formats,
        entries,
    })
}

/// Parses `yt-dlp` playlist output (single-JSON with `entries` or NDJSON lines) into `Vec<PlaylistEntry>`.
pub fn parse_playlist_entries_json(raw: &str) -> AppResult<Vec<PlaylistEntry>> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err(AppError::Process(
            "yt-dlp returned empty playlist output".to_string(),
        ));
    }

    if let Ok(root) = serde_json::from_str::<Value>(trimmed)
        && let Some(obj) = root.as_object()
    {
        if let Some(entries) = obj.get("entries").and_then(Value::as_array) {
            return Ok(entries
                .iter()
                .enumerate()
                .filter_map(|(idx, item)| parse_playlist_entry(item, idx + 1))
                .collect());
        }
        // Single video fallback when user submits a non-playlist URL.
        if let Some(single) = parse_playlist_entry(&root, 1) {
            return Ok(vec![single]);
        }
    }

    // Fallback for newline-delimited JSON output.
    let mut parsed = Vec::new();
    for line in trimmed.lines() {
        let candidate = line.trim();
        if !candidate.starts_with('{') {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(candidate) {
            if let Some(entries) = val.get("entries").and_then(Value::as_array) {
                return Ok(entries
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, item)| parse_playlist_entry(item, idx + 1))
                    .collect());
            }
            if let Some(entry) = parse_playlist_entry(&val, parsed.len() + 1) {
                parsed.push(entry);
            }
        }
    }

    if parsed.is_empty() {
        return Err(AppError::Process(
            "Failed to parse playlist entries from yt-dlp output".to_string(),
        ));
    }

    Ok(parsed)
}

/// Parses `yt-dlp --dump-single-json --flat-playlist ytsearchN:...` output into `Vec<SearchResult>`.
pub fn parse_search_results_json(raw: &str) -> AppResult<Vec<SearchResult>> {
    let root = parse_json_object(raw)?;
    let obj = root
        .as_object()
        .ok_or_else(|| AppError::Process("yt-dlp search JSON root is not an object".to_string()))?;

    let Some(entries) = obj.get("entries").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut results = Vec::with_capacity(entries.len());
    for item in entries {
        let Some(entry_obj) = item.as_object() else {
            continue;
        };
        let id = read_str(entry_obj, "id").unwrap_or_default();
        let url = resolve_entry_url(entry_obj, &id);
        let title = read_str(entry_obj, "title")
            .or_else(|| (!url.is_empty()).then(|| url.clone()))
            .unwrap_or_else(|| "Bilinmiyor".to_string());
        let uploader = read_str(entry_obj, "uploader")
            .or_else(|| read_str(entry_obj, "channel"))
            .unwrap_or_else(|| "Bilinmiyor".to_string());
        let (thumbnail, thumbnails) = extract_thumbnails(entry_obj);

        results.push(SearchResult {
            id,
            title,
            url,
            duration: read_f64(entry_obj, "duration"),
            uploader,
            thumbnail,
            thumbnails,
            view_count: read_u64(entry_obj, "view_count"),
        });
    }

    Ok(results)
}

// ═══════════════════════════════════════════════════════════════════════════
//  ASYNC ENGINE COMMANDS
// ═══════════════════════════════════════════════════════════════════════════

fn build_ytdlp_process_spec(runtime: &ResolvedYtDlpRuntime, args: Vec<String>) -> ProcessSpec {
    ProcessSpec::new(&runtime.ytdlp_path)
        .args(args)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
}

/// Fetches full metadata for a single video or fast summary for a playlist.
pub async fn get_info(
    url: &str,
    cookie_source: &CookieSource,
    runtime: &ResolvedYtDlpRuntime,
    cancel: Option<CancellationToken>,
) -> AppResult<VideoInfo> {
    validate_cookie_source_runtime(cookie_source)?;
    let args = build_info_args(url, cookie_source, &runtime.paths)?;
    let spec = build_ytdlp_process_spec(runtime, args).timeout(INFO_TIMEOUT);

    let output = runtime.capture(&spec, cancel).await?;
    if !output.success {
        return Err(map_ytdlp_failure(&output, cookie_source));
    }

    parse_video_info_json(&output.stdout_text())
}

/// Fetches flat playlist entries for a playlist/channel URL.
pub async fn get_playlist_entries(
    url: &str,
    cookie_source: &CookieSource,
    runtime: &ResolvedYtDlpRuntime,
    cancel: Option<CancellationToken>,
) -> AppResult<Vec<PlaylistEntry>> {
    validate_cookie_source_runtime(cookie_source)?;
    let args = build_playlist_args(url, cookie_source, &runtime.paths)?;
    let spec = build_ytdlp_process_spec(runtime, args).timeout(PLAYLIST_TIMEOUT);

    let output = runtime.capture(&spec, cancel).await?;
    if !output.success {
        return Err(map_ytdlp_failure(&output, cookie_source));
    }

    parse_playlist_entries_json(&output.stdout_text())
}

/// Reads the first `limit` entries of a channel or playlist without opening each video.
pub(crate) async fn get_flat_listing(
    url: &str,
    limit: u32,
    cookie_source: &CookieSource,
    runtime: &ResolvedYtDlpRuntime,
    timeout: Duration,
    cancel: CancellationToken,
) -> AppResult<Value> {
    validate_cookie_source_runtime(cookie_source)?;
    let mut args = build_playlist_args(url, cookie_source, &runtime.paths)?;
    args.splice(0..0, ["--playlist-items".to_string(), format!("1:{limit}")]);
    let spec = build_ytdlp_process_spec(runtime, args).timeout(timeout);
    let output = runtime.capture(&spec, Some(cancel)).await?;
    if !output.success {
        return Err(map_ytdlp_failure(&output, cookie_source));
    }
    parse_json_object(&output.stdout_text())
}

/// Runs a YouTube search via `ytsearchN:<query>` and returns structured results.
pub async fn search_youtube(
    query: &str,
    limit: u32,
    cookie_source: &CookieSource,
    runtime: &ResolvedYtDlpRuntime,
    cancel: Option<CancellationToken>,
) -> AppResult<Vec<SearchResult>> {
    validate_cookie_source_runtime(cookie_source)?;
    let args = build_search_args(query, limit, cookie_source, &runtime.paths)?;
    let spec = build_ytdlp_process_spec(runtime, args).timeout(SEARCH_TIMEOUT);

    let output = runtime.capture(&spec, cancel).await?;
    if !output.success {
        return Err(map_ytdlp_failure(&output, cookie_source));
    }

    parse_search_results_json(&output.stdout_text())
}

fn bytes_to_mb_rounded(bytes: u64) -> f64 {
    let mb = (bytes as f64) / (1024.0 * 1024.0);
    (mb * 100.0).round() / 100.0
}

fn build_downloaded_item(
    record: CompletionRecord,
    options: &DownloadOptions,
) -> DownloadedFileInfo {
    let file_path = record.filepath;
    let disk_size = file_path
        .as_deref()
        .and_then(|p| fs::metadata(p).ok())
        .map(|m| m.len());
    let size_bytes = disk_size
        .or(record.filesize)
        .or(record.filesize_approx)
        .unwrap_or(0);

    let path_ext = file_path.as_deref().and_then(|p| {
        Path::new(p)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
    });
    let path_stem = file_path.as_deref().and_then(|p| {
        Path::new(p)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(ToString::to_string)
    });

    let ext = path_ext
        .or(record.ext)
        .unwrap_or_else(|| effective_output_format(&options.quality, &options.format));
    let title = record
        .title
        .or(path_stem)
        .unwrap_or_else(|| options.url.trim().to_string());
    let url = record
        .webpage_url
        .or(record.original_url)
        .unwrap_or_else(|| options.url.trim().to_string());

    DownloadedFileInfo {
        title,
        url,
        ext,
        size_mb: bytes_to_mb_rounded(size_bytes),
        output_dir: options.output_dir.trim().to_string(),
        file_path,
    }
}

/// Runs a single media (or selected playlist) download with live structured progress/log
/// streaming, OS-level process-tree cancellation via `ActiveDownloads`, cookie-lock mapping,
/// and automatic SQLite `download_history` recording upon completion.
pub async fn run_download<F>(
    options: &DownloadOptions,
    runtime: &ResolvedYtDlpRuntime,
    db: &Database,
    max_history: u32,
    active_downloads: &ActiveDownloads,
    on_event: F,
) -> AppResult<DownloadResult>
where
    F: FnMut(DownloadProgressEvent) + Send,
{
    run_download_with_token(
        options,
        runtime,
        db,
        max_history,
        active_downloads,
        CancellationToken::new(),
        on_event,
    )
    .await
}

const MAX_TRIM_FFMPEG_NETWORK_ATTEMPTS: u32 = 3;

fn is_transient_ffmpeg_network_failure(output: &ProcessOutput) -> bool {
    // Inspect stderr specifically so video titles printed to stdout (e.g. "Why FFmpeg timed out")
    // can never trigger false retries on non-transient failures.
    let stderr = output.stderr_text().to_ascii_lowercase();

    // Windows UCRT `-ETIMEDOUT` (-138 -> 4294967158u32), Winsock reset (-10054),
    // Linux `-ETIMEDOUT` (-110), or explicit FFmpeg TCP/HTTPS network failure diagnostics.
    stderr.contains("ffmpeg exited with code 4294967158")
        || stderr.contains("ffmpeg exited with code -138")
        || stderr.contains("ffmpeg exited with code -110")
        || stderr.contains("ffmpeg exited with code -10054")
        || stderr.contains("error number -138")
        || stderr.contains("error number -10054")
        || ((stderr.contains("ffmpeg")
            || stderr.contains("[tcp @")
            || stderr.contains("[https @")
            || stderr.contains("[tls @"))
            && (stderr.contains("connection timed out")
                || stderr.contains("connection reset by peer")
                || stderr.contains("timed out")))
}

#[derive(Default)]
struct Completions {
    records: Vec<CompletionRecord>,
    by_path: HashMap<String, usize>,
    existing: HashSet<usize>,
    collisions: Vec<usize>,
}

impl Completions {
    fn push(&mut self, record: CompletionRecord, existing: bool, previous_completions: usize) {
        let index = self.records.len();
        if let Some(path) = &record.filepath {
            if let Some(&first) = self.by_path.get(path) {
                if !existing {
                    self.records[first] = record;
                    self.existing.remove(&first);
                } else if first >= previous_completions {
                    // Count a second request for this file, but never a replay on retry.
                    self.collisions.push(first);
                }
                return;
            }
            self.by_path.insert(path.clone(), index);
            if existing {
                self.existing.insert(index);
            }
        }
        self.records.push(record);
    }
}

/// Runs a download bound to an externally managed `CancellationToken` (e.g., per-item child
/// token from `QueueManager`), while also registering it in `ActiveDownloads`.
pub async fn run_download_with_token<F>(
    options: &DownloadOptions,
    runtime: &ResolvedYtDlpRuntime,
    db: &Database,
    max_history: u32,
    active_downloads: &ActiveDownloads,
    cancel_token: CancellationToken,
    mut on_event: F,
) -> AppResult<DownloadResult>
where
    F: FnMut(DownloadProgressEvent) + Send,
{
    validate_cookie_source_runtime(&options.cookie_source)?;
    let cli_args = build_download_args(options, &runtime.paths)?;
    let has_trim_section = cli_args.iter().any(|arg| arg == "--download-sections");
    if options.use_download_archive
        && !has_trim_section
        && let Some(parent) = runtime
            .paths
            .download_archive_path
            .as_deref()
            .and_then(Path::parent)
            .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }

    let output_dir = options.output_dir.trim();
    fs::create_dir_all(output_dir)?;

    let download_id = options
        .download_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let _active_guard =
        active_downloads.register_with_token(download_id.clone(), cancel_token.clone())?;

    on_event(DownloadProgressEvent::Started {
        download_id: download_id.clone(),
        url: options.url.trim().to_string(),
    });

    let redactor = ProxyRedactor::new(options.proxy_url.as_deref());
    let spec = build_ytdlp_process_spec(runtime, cli_args).max_captured_lines(512);
    let max_attempts = if has_trim_section {
        MAX_TRIM_FFMPEG_NETWORK_ATTEMPTS
    } else {
        1
    };

    let mut skipped_archive_count = 0;
    let mut failed_count = 0;
    let mut completed = Completions::default();
    let mut last_destination: Option<String> = None;

    for attempt in 1..=max_attempts {
        // Preserve already-completed playlist records across retry attempts (deduplicated by
        // filepath) so an item finished on attempt 1 is never lost if attempt 2 skips it.
        skipped_archive_count = 0;
        let mut errors = 0;
        let mut cookie_lock = None;
        let mut pending_existing = HashSet::new();
        let previous_completions = completed.records.len();
        let mut subtitle_paths = Vec::new();
        last_destination = None;
        let mut seen_structured_progress = false;
        let mut seen_structured_postprocess = false;

        let run_res = run_command_streaming(&spec, Some(cancel_token.clone()), |mut item| {
            redactor.redact(&mut item.line);
            let stream_name = match item.stream {
                OutputStream::Stdout => "stdout",
                OutputStream::Stderr => "stderr",
            };
            let cleaned = strip_ansi(&item.line);
            if item.stream == OutputStream::Stderr {
                if cleaned.starts_with("ERROR:") {
                    errors += 1;
                }
                if cookie_lock.is_none() {
                    cookie_lock = detect_cookie_db_locked(&cleaned, &options.cookie_source);
                }
            }
            let cleaned_trimmed = cleaned.trim();
            let is_internal_template = cleaned_trimmed.starts_with(PROGRESS_DL_PREFIX)
                || cleaned_trimmed.starts_with(PROGRESS_PP_PREFIX)
                || cleaned_trimmed.starts_with(PRINT_DONE_PREFIX);

            match parse_ytdlp_line(&item.line) {
                ParsedOutputLine::Progress(snap) => {
                    if snap.structured {
                        seen_structured_progress = true;
                    } else if seen_structured_progress {
                        return;
                    }
                    on_event(DownloadProgressEvent::Progress {
                        download_id: download_id.clone(),
                        percent: snap.percent,
                        downloaded_bytes: snap.downloaded_bytes,
                        total_bytes: snap.total_bytes,
                        speed_bytes_per_sec: snap.speed_bytes_per_sec,
                        speed_text: snap.speed_text,
                        eta_seconds: snap.eta_seconds,
                        eta_text: snap.eta_text,
                        fragment_index: snap.fragment_index,
                        fragment_count: snap.fragment_count,
                        filename: snap.filename,
                    });
                }
                ParsedOutputLine::PostProcess(pp) => {
                    if pp.structured {
                        seen_structured_postprocess = true;
                        // `ExtractAudio` emits the pre-conversion filepath in `RPM_PP` before
                        // updating `info.filepath`; do not overwrite the post-conversion path.
                        let is_extract_audio = pp
                            .postprocessor
                            .as_deref()
                            .is_some_and(|name| name.eq_ignore_ascii_case("extractaudio"));
                        if let Some(fp) = &pp.filepath
                            && (!is_extract_audio || last_destination.is_none())
                        {
                            last_destination = Some(fp.clone());
                        }
                        on_event(DownloadProgressEvent::PostProcess {
                            download_id: download_id.clone(),
                            stage: pp.stage,
                            postprocessor: pp.postprocessor,
                            message: pp.message,
                        });
                    } else {
                        if let Some(fp) = &pp.filepath {
                            last_destination = Some(fp.clone());
                        }
                        if !seen_structured_postprocess {
                            on_event(DownloadProgressEvent::PostProcess {
                                download_id: download_id.clone(),
                                stage: pp.stage,
                                postprocessor: pp.postprocessor,
                                message: pp.message,
                            });
                        }
                        if !cleaned_trimmed.is_empty() {
                            on_event(DownloadProgressEvent::Log {
                                download_id: download_id.clone(),
                                stream: stream_name.to_string(),
                                line: item.line,
                            });
                        }
                    }
                }
                ParsedOutputLine::CompletedItem(rec) => {
                    if let Some(fp) = &rec.filepath {
                        last_destination = Some(fp.clone());
                    }
                    let existing = rec
                        .filepath
                        .as_ref()
                        .is_some_and(|fp| pending_existing.contains(fp));
                    pending_existing.clear();
                    completed.push(rec, existing, previous_completions);
                }
                ParsedOutputLine::SubtitleFile(path) => {
                    if options.subtitle_only && !subtitle_paths.contains(&path) {
                        subtitle_paths.push(path);
                    }
                    on_event(DownloadProgressEvent::Log {
                        download_id: download_id.clone(),
                        stream: stream_name.to_owned(),
                        line: item.line,
                    });
                }
                ParsedOutputLine::ExistingFile(path) => {
                    pending_existing.insert(path.clone());
                    last_destination = Some(path);
                    on_event(DownloadProgressEvent::Log {
                        download_id: download_id.clone(),
                        stream: stream_name.to_string(),
                        line: item.line,
                    });
                }
                ParsedOutputLine::Destination(path) => {
                    last_destination = Some(path);
                    if !cleaned_trimmed.is_empty() {
                        on_event(DownloadProgressEvent::Log {
                            download_id: download_id.clone(),
                            stream: stream_name.to_string(),
                            line: item.line,
                        });
                    }
                }
                ParsedOutputLine::ArchiveSkipped(line) => {
                    skipped_archive_count += 1;
                    on_event(DownloadProgressEvent::Log {
                        download_id: download_id.clone(),
                        stream: stream_name.to_owned(),
                        line,
                    });
                }
                ParsedOutputLine::Other => {
                    if !is_internal_template && !cleaned_trimmed.is_empty() {
                        on_event(DownloadProgressEvent::Log {
                            download_id: download_id.clone(),
                            stream: stream_name.to_string(),
                            line: item.line,
                        });
                    }
                }
            }
        })
        .await;

        let mut output = match run_res {
            Ok(out) => {
                if cancel_token.is_cancelled() {
                    on_event(DownloadProgressEvent::Cancelled {
                        download_id: download_id.clone(),
                    });
                    return Err(AppError::Cancelled);
                }
                out
            }
            Err(AppError::Cancelled) => {
                on_event(DownloadProgressEvent::Cancelled {
                    download_id: download_id.clone(),
                });
                return Err(AppError::Cancelled);
            }
            Err(err) => {
                on_event(DownloadProgressEvent::Error {
                    download_id: download_id.clone(),
                    code: err.code().to_string(),
                    message: err.to_string(),
                });
                return Err(err);
            }
        };

        if options.subtitle_only && completed.records.is_empty() {
            // A generic Destination can also be a temporary download or description.
            last_destination = None;
            let format = args::validate_subtitle_format(options.subtitle_format.as_deref())?;
            for path in subtitle_paths {
                let original = PathBuf::from(path);
                let resolved = format
                    .as_ref()
                    .map(|fmt| original.with_extension(fmt))
                    .filter(|path| path.is_file())
                    .unwrap_or(original);
                if resolved.is_file() {
                    completed.push(
                        CompletionRecord {
                            filepath: Some(resolved.to_string_lossy().into_owned()),
                            title: None,
                            ext: None,
                            webpage_url: None,
                            original_url: None,
                            filesize: None,
                            filesize_approx: None,
                        },
                        false,
                        previous_completions,
                    );
                }
            }
        }

        if output.success {
            break;
        }

        redactor.redact_output(&mut output);
        let err = cookie_lock.unwrap_or_else(|| map_ytdlp_failure(&output, &options.cookie_source));
        if attempt < max_attempts
            && !matches!(err, AppError::CookieDbLocked { .. })
            && is_transient_ffmpeg_network_failure(&output)
        {
            let next_attempt = attempt + 1;
            on_event(DownloadProgressEvent::Log {
                download_id: download_id.clone(),
                stream: "stderr".to_string(),
                line: format!(
                    "Transient FFmpeg network timeout during trimmed download; retrying ({next_attempt}/{max_attempts})..."
                ),
            });
            let backoff = Duration::from_millis(500 * u64::from(attempt));
            tokio::select! {
                biased;
                _ = cancel_token.cancelled() => {
                    on_event(DownloadProgressEvent::Cancelled {
                        download_id: download_id.clone(),
                    });
                    return Err(AppError::Cancelled);
                }
                _ = tokio::time::sleep(backoff) => continue,
            }
        }

        if output.exit_code == Some(1)
            && errors > 0
            && !matches!(err, AppError::CookieDbLocked { .. })
            && (!completed.records.is_empty() || skipped_archive_count > 0)
        {
            failed_count = errors;
            // A failed entry may have emitted only a partial destination.
            last_destination = None;
            break;
        }

        on_event(DownloadProgressEvent::Error {
            download_id: download_id.clone(),
            code: err.code().to_string(),
            message: err.to_string(),
        });
        return Err(err);
    }

    let mut items: Vec<DownloadedFileInfo> = if !completed.records.is_empty() {
        completed
            .records
            .into_iter()
            .map(|rec| build_downloaded_item(rec, options))
            .collect()
    } else if let Some(dest) = last_destination {
        vec![build_downloaded_item(
            CompletionRecord {
                title: None,
                ext: None,
                webpage_url: Some(options.url.trim().to_string()),
                original_url: Some(options.url.trim().to_string()),
                filepath: Some(dest),
                filesize: None,
                filesize_approx: None,
            },
            options,
        )]
    } else {
        Vec::new()
    };

    let mut history_entries = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let entry = db.record_download(
            &NewHistoryEntry {
                title: item.title.clone(),
                url: item.url.clone(),
                ext: item.ext.clone(),
                size_mb: item.size_mb,
                output_dir: item.output_dir.clone(),
                file_path: item.file_path.clone(),
                created_at: None,
            },
            Some(max_history),
            completed.existing.contains(&index),
        );
        match entry {
            Ok(Some(saved)) => history_entries.push(saved),
            Ok(None) => {}
            Err(err) => {
                on_event(DownloadProgressEvent::Error {
                    download_id: download_id.clone(),
                    code: err.code().to_string(),
                    message: err.to_string(),
                });
                return Err(err);
            }
        }
    }

    // History is per file. Result counts are per item, including collisions that
    // share the original file's metadata, so items minus existing stays accurate.
    let existing_file_count = completed.existing.len() + completed.collisions.len();
    for first in completed.collisions {
        items.push(items[first].clone());
    }
    let result = DownloadResult {
        failed_count,
        existing_file_count,
        skipped_archive_count,
        download_id: download_id.clone(),
        items,
        history_entries,
    };

    on_event(DownloadProgressEvent::Completed {
        download_id,
        result: result.clone(),
    });

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ytdlp::models::PostProcessStage;
    use tempfile::tempdir;

    #[test]
    fn error_text_after_a_carriage_return_is_kept() {
        let output = |stderr: &[&str]| ProcessOutput {
            exit_code: Some(1),
            success: false,
            stdout: Vec::new(),
            stderr: stderr.iter().map(|l| l.to_string()).collect(),
        };
        let text = "[download] Got error: [SSL: INVALID_SESSION_ID] invalid session id (_ssl.c:1087). Giving up after 10 retries";
        let summary = summarize_ytdlp_error(&output(&["ERROR: ", "", text]));
        assert_eq!(summary, format!("ERROR: {text}"));
        assert_eq!(
            summarize_ytdlp_error(&output(&["ERROR: Video unavailable", "Traceback"])),
            "ERROR: Video unavailable"
        );
        assert_eq!(summarize_ytdlp_error(&output(&["ERROR:"])), "ERROR:");
    }

    #[test]
    fn chapters_filter_intervals_clean_titles_and_sort_by_both_times() {
        let info = parse_video_info_json(
            r#"{"chapters":[
            {"start_time":4,"end_time":6,"title":" A\nB\t "},
            {"start_time":0,"end_time":3,"title":" \r "},
            {"start_time":0,"end_time":1.5},
            {"start_time":-1,"end_time":2},{"start_time":2,"end_time":2},
            {"start_time":5,"end_time":3},{"start_time":"NaN","end_time":3},
            {"start_time":"0","end_time":3},null,{}
        ]}"#,
        )
        .unwrap();
        let times: Vec<_> = info
            .chapters
            .iter()
            .map(|c| (c.title.as_str(), c.start_time, c.end_time))
            .collect();
        assert_eq!(
            times,
            [
                ("Chapter 3", 0., 1.5),
                ("Chapter 2", 0., 3.),
                ("A B", 4., 6.)
            ]
        );
        assert!(ChapterInfo::validated(0, None, f64::NAN, 2.).is_none());
        assert!(ChapterInfo::validated(0, None, 0., f64::INFINITY).is_none());
        assert!(parse_video_info_json("{}").unwrap().chapters.is_empty());
    }

    #[test]
    fn tracks_are_sorted_and_exclude_live_chat_and_signed_links() {
        let info = parse_video_info_json(r#"{"subtitles":{"tr":[{"ext":"vtt"}],"en":[{"ext":"vtt","name":" ","url":"private"},{"ext":"srt","name":" English "},{"name":"ignored","ext":"vtt"}],"LIVE_CHAT":[{}]},"automatic_captions":{"de":[{"ext":"srv3"}],"live_chat":[{}]}}"#).unwrap();
        assert_eq!(
            serde_json::to_value(&info.available_subtitles).unwrap(),
            serde_json::json!([
                {"lang":"en","name":"English","formats":["srt","vtt"],"is_auto":false},
                {"lang":"tr","formats":["vtt"],"is_auto":false},
                {"lang":"de","formats":["srv3"],"is_auto":true}
            ])
        );
    }

    #[tokio::test]
    async fn subtitle_only_records_unique_converted_and_original_paths() {
        let dir = tempdir().unwrap();
        let converted = dir.path().join("One.en.srt");
        let other = dir.path().join("One.tr.vtt");
        fs::write(&converted, "English").unwrap();
        fs::write(&other, "Turkish").unwrap();
        let lines = dir.path().join("lines");
        let first = format!(
            "[info] Writing video subtitles to: {}",
            converted.with_extension("vtt").display()
        );
        fs::write(
            &lines,
            format!(
                "{first}\n{first}\n[info] Writing video subtitles to: {}\n",
                other.display()
            ),
        )
        .unwrap();
        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: media_stub(dir.path(), "done", &[&lines]),
            paths: Default::default(),
        };
        let opts = DownloadOptions {
            url: "https://example.org/sub".into(),
            output_dir: dir.path().display().to_string(),
            subtitle_only: true,
            subtitle_format: Some("SRT".into()),
            ..Default::default()
        };
        let db = Database::open_in_memory().unwrap();
        let mut logs = 0;
        let result = run_download(
            &opts,
            &runtime,
            &db,
            50,
            &ActiveDownloads::default(),
            |event| {
                if matches!(event, DownloadProgressEvent::Log { .. }) {
                    logs += 1;
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(logs, 3);
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.items[0].file_path.as_deref(), converted.to_str());
        assert_eq!(result.items[1].file_path.as_deref(), other.to_str());
        assert_eq!(result.history_entries[0].ext, "srt");
        assert_eq!(db.list_history(None, None).unwrap().len(), 2);
    }

    #[test]
    fn stream_metadata_is_optional_and_serialized() {
        let format = parse_format_option(&serde_json::json!({"format_id":"v","language":"tr","audio_channels":6,"dynamic_range":"HDR10"})).unwrap();
        assert_eq!(format.language.as_deref(), Some("tr"));
        assert_eq!(format.audio_channels, Some(6));
        assert_eq!(format.dynamic_range.as_deref(), Some("HDR10"));
        let old = parse_format_option(&serde_json::json!({"format_id":"v"})).unwrap();
        let json = serde_json::to_value(old).unwrap();
        for key in ["language", "audio_channels", "dynamic_range"] {
            assert!(json.get(key).is_none());
        }
    }

    #[test]
    fn parses_only_safe_http_headers_and_never_serializes_them_to_ipc() {
        let info = parse_video_info_json(
            r#"{
            "http_headers": {
                "coOKIE": "  sid=base  ", "refERer": " https://page.example/ ",
                "USER-AGENT": " Agent ", "Authorization": "secret", "X-Cookie": "no"
            },
            "formats": [
                {"format_id":"1", "http_headers": {
                    "cookie":"sid=override", "Referer":"bad\r\nX-Injected: true",
                    "User-Agent":"\u0000bad", "Accept":"ignored"
                }},
                {"format_id":"2", "http_headers": {
                    "Cookie":"x\n", "Referer":"  ", "User-Agent": 1
                }},
                {"format_id":"3","http_headers":false}
            ]
        }"#,
        )
        .unwrap();
        assert_eq!(
            info.http_headers,
            BTreeMap::from([
                ("Cookie".into(), "sid=base".into()),
                ("Referer".into(), "https://page.example/".into()),
                ("User-Agent".into(), "Agent".into()),
            ])
        );
        assert_eq!(
            info.formats[0].http_headers,
            BTreeMap::from([("Cookie".into(), "sid=override".into())])
        );
        assert!(info.formats[1].http_headers.is_empty());
        assert!(info.formats[2].http_headers.is_empty());
        let serialized = serde_json::to_string(&info).unwrap();
        assert!(!serialized.contains("http_headers"));
        assert!(!serialized.contains("sid="));
        let decoded: VideoInfo = serde_json::from_str(&serialized).unwrap();
        assert!(decoded.http_headers.is_empty());
        assert!(decoded.formats[0].http_headers.is_empty());
    }

    #[test]
    fn parses_single_video_info_json_with_formats_and_metadata() {
        let json = r#"{
            "id": "jNQXAC9IVRw",
            "title": "Me at the zoo",
            "webpage_url": "https://www.youtube.com/watch?v=jNQXAC9IVRw",
            "uploader": "jawed",
            "channel": "jawed",
            "duration": 19,
            "view_count": 350000000,
            "upload_date": "20050424",
            "description": "First video",
            "thumbnail": "https://i.ytimg.com/vi/jNQXAC9IVRw/hqdefault.jpg",
            "ext": "mp4",
            "url": "https://stream.example/direct.mp4",
            "filesize_approx": 475961,
            "formats": [
                {
                    "format_id": "18",
                    "ext": "mp4",
                    "format_note": "360p",
                    "resolution": "480x360",
                    "width": 480,
                    "height": 360,
                    "fps": 15.0,
                    "vcodec": "avc1.42001E",
                    "acodec": "mp4a.40.2",
                    "protocol": "https",
                    "url": "https://stream.example/18.mp4",
                    "filesize": 475961,
                    "tbr": 200.5
                },
                {
                    "format_id": "251",
                    "ext": "webm",
                    "vcodec": "none",
                    "acodec": "opus",
                    "abr": 128.0
                }
            ]
        }"#;

        let info = parse_video_info_json(json).expect("parse video info");
        assert_eq!(info.id, "jNQXAC9IVRw");
        assert_eq!(info.title, "Me at the zoo");
        assert!(!info.is_playlist);
        assert_eq!(info.playlist_count, None);
        assert_eq!(info.duration, Some(19.0));
        assert_eq!(info.view_count, Some(350_000_000));
        assert_eq!(info.formats.len(), 2);
        assert_eq!(info.formats[0].format_id, "18");
        assert_eq!(info.formats[0].height, Some(360));
        assert_eq!(info.formats[1].vcodec.as_deref(), Some("none"));
        assert_eq!(info.formats[1].acodec.as_deref(), Some("opus"));
    }

    #[test]
    fn parses_playlist_info_and_flat_entries_with_url_resolution() {
        let json = r#"\u{feff}WARNING: leading noise
{"_type":"playlist","id":"PL123","title":"Rust Talks","webpage_url":"https://www.youtube.com/playlist?list=PL123","entries":[{"id":"abc12345678","ie_key":"Youtube","title":"Talk 1","duration":615,"uploader":"RustConf","thumbnails":[{"url":"https://img/small.jpg","width":120,"height":90},{"url":"https://img/big.jpg","width":640,"height":360}]},{"id":"def98765432","url":"https://www.youtube.com/watch?v=def98765432","title":"Talk 2","duration":1200,"channel":"Ferris"}]}"#
            .replace("\\u{feff}", "\u{feff}");

        let info = parse_video_info_json(&json).expect("parse playlist VideoInfo");
        assert!(info.is_playlist);
        assert_eq!(info.playlist_count, Some(2));
        assert_eq!(info.entries.len(), 2);
        assert_eq!(info.entries[0].index, 1);
        assert_eq!(
            info.entries[0].url,
            "https://www.youtube.com/watch?v=abc12345678"
        );
        assert_eq!(
            info.entries[0].thumbnail.as_deref(),
            Some("https://img/big.jpg")
        );
        assert_eq!(info.entries[1].index, 2);
        assert_eq!(info.entries[1].uploader.as_deref(), Some("Ferris"));

        let entries = parse_playlist_entries_json(&json).expect("parse playlist entries");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "Talk 1");
        assert_eq!(entries[1].title, "Talk 2");
    }

    #[test]
    fn parses_search_results_json_with_defaults_for_missing_uploader() {
        let json = r#"{
            "_type": "playlist",
            "id": "rust",
            "entries": [
                {
                    "id": "jNQXAC9IVRw",
                    "ie_key": "Youtube",
                    "title": "Me at the zoo",
                    "url": "https://www.youtube.com/watch?v=jNQXAC9IVRw",
                    "duration": 19,
                    "uploader": "jawed",
                    "view_count": 450000000,
                    "thumbnails": [
                        {"url": "https://i.ytimg.com/vi/jNQXAC9IVRw/default.jpg", "width": 120, "height": 90},
                        {"url": "https://i.ytimg.com/vi/jNQXAC9IVRw/hqdefault.jpg", "width": 480, "height": 360}
                    ]
                },
                {
                    "id": "xyz12345678",
                    "ie_key": "Youtube",
                    "title": "No Uploader Video"
                }
            ]
        }"#;

        let results = parse_search_results_json(json).expect("parse search");
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].uploader, "jawed");
        assert_eq!(
            results[0].thumbnail.as_deref(),
            Some("https://i.ytimg.com/vi/jNQXAC9IVRw/hqdefault.jpg")
        );
        assert_eq!(results[0].thumbnails.len(), 2);
        assert_eq!(results[1].uploader, "Bilinmiyor");
        assert_eq!(
            results[1].url,
            "https://www.youtube.com/watch?v=xyz12345678"
        );
    }

    #[test]
    fn json_parsers_reject_empty_and_malformed_payloads() {
        assert!(parse_video_info_json("").is_err());
        assert!(parse_video_info_json("not json").is_err());
        assert!(parse_playlist_entries_json("   ").is_err());
        assert!(parse_playlist_entries_json("[]").is_err());
        assert!(parse_search_results_json("not json").is_err());
    }

    use crate::process::fixtures::media_stub;

    async fn run_playlist_stub(
        dir: &Path,
        db: &Database,
        mode: &str,
        output: &str,
    ) -> AppResult<DownloadResult> {
        let lines = dir.join("lines.txt");
        fs::write(&lines, output).unwrap();
        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: media_stub(dir, mode, &[&lines]),
            paths: Default::default(),
        };
        let opts = DownloadOptions {
            url: "https://example.org/list".into(),
            output_dir: dir.to_string_lossy().into_owned(),
            ..Default::default()
        };
        run_download(&opts, &runtime, db, 50, &ActiveDownloads::default(), |_| {}).await
    }

    #[tokio::test]
    async fn existing_files_match_only_final_paths_between_done_records_and_keep_history() {
        let dir = tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let output = r#"[download] name.f137.mp4 has already been downloaded
[download] later.mp4 has already been downloaded
RPM_DONE:{"filepath":"name.mp4","title":"New"}
RPM_DONE:{"filepath":"later.mp4","title":"Later"}
[download] old file.mp4 has already been downloaded
RPM_DONE:{"filepath":"old file.mp4","title":"Old"}
"#;
        let result = run_playlist_stub(dir.path(), &db, "done", output)
            .await
            .unwrap();
        assert_eq!(result.existing_file_count, 1);
        assert_eq!(result.history_entries.len(), 3);
        let again = run_playlist_stub(dir.path(), &db, "done",
            "[download] old file.mp4 has already been downloaded\nRPM_DONE:{\"filepath\":\"old file.mp4\",\"title\":\"Other\"}\n"
        ).await.unwrap();
        assert_eq!(again.existing_file_count, 1);
        assert!(again.history_entries.is_empty());
        assert_eq!(db.list_history(None, None).unwrap().len(), 3);
    }

    #[tokio::test]
    async fn same_run_collision_preserves_first_video_and_warns() {
        let dir = tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let result = run_playlist_stub(
            dir.path(),
            &db,
            "done",
            r#"RPM_DONE:{"filepath":"x.mp4","title":"First","webpage_url":"https://example.org/1"}
[download] x.mp4 has already been downloaded
RPM_DONE:{"filepath":"x.mp4","title":"Second","webpage_url":"https://example.org/2"}
"#,
        )
        .await
        .unwrap();
        assert_eq!(result.existing_file_count, 1);
        assert_eq!(result.items.len() - result.existing_file_count, 1);
        assert!(result.items.iter().all(|item| item.title == "First"));
        assert_eq!(result.history_entries.len(), 1);
        assert_eq!(result.history_entries[0].url, "https://example.org/1");
    }

    #[tokio::test]
    async fn retry_replay_is_not_an_existing_file_or_a_second_history_entry() {
        let dir = tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let marker = dir.path().join("attempt");
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        let done = "RPM_DONE:{\"filepath\":\"clip.mp4\"}\n";
        fs::write(&first, done).unwrap();
        fs::write(
            &second,
            format!("[download] clip.mp4 has already been downloaded\n{done}"),
        )
        .unwrap();
        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: media_stub(dir.path(), "retry", &[&marker, &second, &first]),
            paths: YtDlpRuntimePaths {
                download_archive_path: Some(dir.path().join("unused/archive")),
                ..Default::default()
            },
        };
        let opts = DownloadOptions {
            url: "https://example.org/list".into(),
            start_time: Some("2".into()),
            use_download_archive: true,
            output_dir: dir.path().to_string_lossy().into_owned(),
            ..Default::default()
        };
        let result = run_download(
            &opts,
            &runtime,
            &db,
            50,
            &ActiveDownloads::default(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!((result.items.len(), result.history_entries.len()), (1, 1));
        assert_eq!((result.existing_file_count, result.failed_count), (0, 0));
        assert!(!dir.path().join("unused").exists());
    }

    #[tokio::test]
    async fn playlist_exit_one_requires_streamed_errors_and_real_completions_or_archive_skips() {
        let dir = tempdir().unwrap();
        let db = Database::open_in_memory().unwrap();
        let done = "RPM_DONE:{\"filepath\":\"one.mp4\"}\n";
        for (mode, output) in [
            ("partial", "[download] Destination: unfinished.mp4\n"),
            ("exit_two", done),
            ("no_errors", done),
        ] {
            assert!(matches!(
                run_playlist_stub(dir.path(), &db, mode, output).await,
                Err(AppError::Process(_))
            ));
        }
        assert!(matches!(
            run_playlist_stub(dir.path(), &db, "partial_lock", done).await,
            Err(AppError::CookieDbLocked { .. })
        ));
        let skipped = run_playlist_stub(dir.path(), &db, "partial",
            "[download] old has already been recorded in the archive\n[download] Destination: unfinished.mp4\n"
        ).await.unwrap();
        assert_eq!(
            (skipped.failed_count, skipped.skipped_archive_count),
            (2, 1)
        );
        assert!(skipped.items.is_empty() && db.list_history(None, None).unwrap().is_empty());
        let completed = run_playlist_stub(dir.path(), &db, "partial_long", done)
            .await
            .unwrap();
        assert_eq!(completed.failed_count, 2);
        assert_eq!(
            (completed.items.len(), completed.history_entries.len()),
            (1, 1)
        );
    }

    #[tokio::test]
    async fn subtitle_only_partial_success_requires_a_saved_subtitle() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("one.en.vtt");
        let lines = dir.path().join("lines");
        fs::write(
            &lines,
            format!("[info] Writing video subtitles to: {}\n", path.display()),
        )
        .unwrap();
        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: media_stub(dir.path(), "partial", &[&lines]),
            paths: Default::default(),
        };
        let opts = DownloadOptions {
            url: "https://example.org/list".into(),
            subtitle_only: true,
            output_dir: dir.path().display().to_string(),
            ..Default::default()
        };
        let db = Database::open_in_memory().unwrap();
        let active = ActiveDownloads::default();
        assert!(
            run_download(&opts, &runtime, &db, 50, &active, |_| {})
                .await
                .is_err()
        );
        fs::write(&path, "WEBVTT").unwrap();
        let result = run_download(&opts, &runtime, &db, 50, &active, |_| {})
            .await
            .unwrap();
        assert_eq!((result.failed_count, result.history_entries.len()), (2, 1));
    }

    #[tokio::test]
    async fn archive_skips_are_logged_without_ghost_history() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested/archive.txt");
        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: media_stub(dir.path(), "archive", &[]),
            paths: YtDlpRuntimePaths {
                download_archive_path: Some(path.clone()),
                ..Default::default()
            },
        };
        let opts = DownloadOptions {
            url: "https://example.org/old".into(),
            output_dir: dir.path().to_string_lossy().into_owned(),
            use_download_archive: true,
            ..Default::default()
        };
        let db = Database::open_in_memory().unwrap();
        let mut logs = Vec::new();
        let result = run_download(
            &opts,
            &runtime,
            &db,
            50,
            &ActiveDownloads::default(),
            |event| {
                if let DownloadProgressEvent::Log { line, .. } = event {
                    logs.push(line);
                }
            },
        )
        .await
        .unwrap();
        assert!(path.is_file());
        assert_eq!(
            logs.iter()
                .filter(|line| line.contains("recorded in the archive"))
                .count(),
            2
        );
        assert_eq!(result.skipped_archive_count, 2);
        assert!(result.items.is_empty() && result.history_entries.is_empty());
        assert!(db.list_history(None, None).unwrap().is_empty());
    }

    #[tokio::test]
    async fn run_download_streams_events_and_records_history_in_sqlite() {
        let dir = tempdir().expect("tempdir");
        let out_dir = dir.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir out");
        let final_file = out_dir.join("Demo Track.mp4");
        fs::write(&final_file, vec![0u8; 2 * 1024 * 1024]).expect("write 2MB fake output");

        let done_payload = serde_json::json!({
            "title": "Demo Track",
            "ext": "mp4",
            "webpage_url": "https://example.com/demo",
            "filepath": final_file.to_string_lossy().into_owned(),
        });
        let done_file = dir.path().join("done.txt");
        fs::write(&done_file, format!("RPM_DONE:{done_payload}\n")).expect("write done payload");

        let stub = media_stub(dir.path(), "demo", &[&done_file]);

        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: stub,
            paths: YtDlpRuntimePaths::default(),
        };
        let db = Database::open_in_memory().expect("in-memory db");
        let active = ActiveDownloads::default();
        let options = DownloadOptions {
            url: "https://example.com/demo".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            download_id: Some("dl-test-1".to_string()),
            ..Default::default()
        };

        let mut events = Vec::new();
        let result = run_download(&options, &runtime, &db, 50, &active, |evt| {
            events.push(evt);
        })
        .await
        .expect("download succeeds");

        assert_eq!(active.active_count(), 0, "guard must release download ID");
        assert_eq!(result.download_id, "dl-test-1");
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].title, "Demo Track");
        assert_eq!(result.items[0].ext, "mp4");
        assert!((result.items[0].size_mb - 2.0).abs() < 0.01);
        assert_eq!(result.history_entries.len(), 1);

        // Verify SQLite download_history persistence
        let persisted = db.list_history(None, None).expect("list history");
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].title, "Demo Track");
        assert_eq!(persisted[0].url, "https://example.com/demo");
        assert_eq!(
            persisted[0].file_path.as_deref(),
            Some(final_file.to_string_lossy().as_ref())
        );

        // Verify structured events emitted in order and internal templates do not spam Log
        assert!(matches!(
            events.first(),
            Some(DownloadProgressEvent::Started { .. })
        ));
        assert!(events.iter().any(|e| matches!(
            e,
            DownloadProgressEvent::Progress {
                percent,
                fragment_index: Some(2),
                fragment_count: Some(4),
                ..
            } if (*percent - 50.0).abs() < 0.01
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            DownloadProgressEvent::PostProcess {
                stage: PostProcessStage::Merging,
                ..
            }
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            DownloadProgressEvent::Log { line, .. } if line.contains("[youtube] Extracting URL")
        )));
        assert!(!events.iter().any(|e| matches!(
            e,
            DownloadProgressEvent::Log { line, .. }
                if line.starts_with(PROGRESS_DL_PREFIX)
                    || line.starts_with(PROGRESS_PP_PREFIX)
                    || line.starts_with(PRINT_DONE_PREFIX)
        )));
        assert!(matches!(
            events.last(),
            Some(DownloadProgressEvent::Completed { .. })
        ));
    }

    #[tokio::test]
    async fn run_download_records_multiple_playlist_items_and_validates_cookie_file() {
        let dir = tempdir().expect("tempdir");
        let out_dir = dir.path().join("pl_out");
        fs::create_dir_all(&out_dir).expect("mkdir");

        let f1 = out_dir.join("One.mp3");
        let f2 = out_dir.join("Two.mp3");
        fs::write(&f1, vec![0u8; 512 * 1024]).expect("write f1");
        fs::write(&f2, vec![0u8; 1024 * 1024]).expect("write f2");

        let done_file = dir.path().join("pl_done.txt");
        let l1 = serde_json::json!({
            "title": "One",
            "ext": "mp3",
            "webpage_url": "https://example.com/1",
            "filepath": f1.to_string_lossy().into_owned(),
        });
        let l2 = serde_json::json!({
            "title": "Two",
            "ext": "mp3",
            "webpage_url": "https://example.com/2",
            "filepath": f2.to_string_lossy().into_owned(),
        });
        fs::write(&done_file, format!("RPM_DONE:{l1}\nRPM_DONE:{l2}\n")).expect("write");

        let stub = media_stub(dir.path(), "done", &[&done_file]);

        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: stub,
            paths: YtDlpRuntimePaths::default(),
        };
        let db = Database::open_in_memory().expect("db");
        let active = ActiveDownloads::default();

        // Missing cookie file fails validation before running yt-dlp
        let bad_opts = DownloadOptions {
            url: "https://example.com/playlist".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            cookie_source: CookieSource::File {
                path: dir
                    .path()
                    .join("missing_cookies.txt")
                    .to_string_lossy()
                    .into_owned(),
            },
            ..Default::default()
        };
        let err = run_download(&bad_opts, &runtime, &db, 50, &active, |_| {})
            .await
            .expect_err("missing cookie file must fail");
        assert_eq!(err.code(), "VALIDATION_ERROR");

        // Multi-item playlist persists all entries
        let ok_opts = DownloadOptions {
            url: "https://example.com/playlist".to_string(),
            quality: "Audio Only".to_string(),
            format: "mp3".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            playlist_items: Some("1,2".to_string()),
            ..Default::default()
        };
        let res = run_download(&ok_opts, &runtime, &db, 50, &active, |_| {})
            .await
            .expect("playlist download succeeds");
        assert_eq!(res.items.len(), 2);
        assert_eq!(res.history_entries.len(), 2);
        let history = db.list_history(None, None).expect("list history");
        assert_eq!(history.len(), 2);
    }

    #[tokio::test]
    async fn get_info_and_search_execute_against_stub_and_map_cookie_lock() {
        let dir = tempdir().expect("tempdir");

        let info_json = dir.path().join("info.json");
        fs::write(
            &info_json,
            r#"{"id":"vid1","title":"Stub Video","webpage_url":"https://example.com/v1","duration":42,"formats":[{"format_id":"18","ext":"mp4","height":360}]}"#,
        )
        .expect("write info json");

        let info_stub = media_stub(dir.path(), "info", &[&info_json]);

        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: info_stub,
            paths: YtDlpRuntimePaths::default(),
        };
        let info = get_info(
            "https://example.com/v1",
            &CookieSource::None,
            &runtime,
            None,
        )
        .await
        .expect("get_info succeeds");
        assert_eq!(info.id, "vid1");
        assert_eq!(info.title, "Stub Video");
        assert_eq!(info.formats.len(), 1);

        // Cookie lock mapping on get_info
        let lock_stub = media_stub(dir.path(), "edge", &[]);
        let lock_runtime = ResolvedYtDlpRuntime {
            ytdlp_path: lock_stub,
            paths: YtDlpRuntimePaths::default(),
        };
        let err = get_info(
            "https://example.com/v1",
            &CookieSource::Browser {
                browser: "edge".to_string(),
                profile: None,
            },
            &lock_runtime,
            None,
        )
        .await
        .expect_err("must map cookie lock");
        assert_eq!(err.code(), "COOKIE_DB_LOCKED");
    }

    #[tokio::test]
    async fn run_download_supports_live_cancellation_and_skips_history() {
        let dir = tempdir().expect("tempdir");
        let out_dir = dir.path().join("downloads");

        let stub = media_stub(dir.path(), "slow", &[]);

        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: stub,
            paths: YtDlpRuntimePaths::default(),
        };
        let db = Database::open_in_memory().expect("db");
        let active = ActiveDownloads::default();
        let active_for_cb = active.clone();

        let options = DownloadOptions {
            url: "https://example.com/slow".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            download_id: Some("dl-cancel-1".to_string()),
            ..Default::default()
        };

        let mut events = Vec::new();
        let err = run_download(&options, &runtime, &db, 50, &active, |evt| {
            if matches!(evt, DownloadProgressEvent::Progress { .. }) {
                let cancelled = active_for_cb.cancel("dl-cancel-1").expect("cancel call");
                assert!(cancelled);
            }
            events.push(evt);
        })
        .await
        .expect_err("download must be cancelled");

        assert!(matches!(err, AppError::Cancelled));
        assert_eq!(active.active_count(), 0);
        assert!(db.list_history(None, None).expect("history").is_empty());
        assert!(matches!(
            events.last(),
            Some(DownloadProgressEvent::Cancelled { download_id }) if download_id == "dl-cancel-1"
        ));
    }

    #[tokio::test]
    async fn proxy_credentials_are_redacted_from_metadata_errors() {
        let dir = tempdir().unwrap();
        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: media_stub(dir.path(), "proxy", &[]),
            paths: YtDlpRuntimePaths {
                proxy_url: Some("http://alice:secret@localhost:8000".into()),
                ..Default::default()
            },
        };
        let url = "https://example.org/media";
        let cookies = &CookieSource::None;
        for err in [
            get_info(url, cookies, &runtime, None).await.unwrap_err(),
            get_playlist_entries(url, cookies, &runtime, None)
                .await
                .unwrap_err(),
            search_youtube("demo", 5, cookies, &runtime, None)
                .await
                .unwrap_err(),
        ] {
            let message = err.to_string();
            assert!(message.contains("[redacted]@localhost"));
            assert!(!message.contains("alice") && !message.contains("secret"));
        }
    }

    #[tokio::test]
    async fn proxy_credentials_are_redacted_from_logs_and_queue_errors() {
        let dir = tempdir().unwrap();
        let stub = media_stub(dir.path(), "proxy", &[]);
        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: stub,
            paths: YtDlpRuntimePaths::default(),
        };
        let options = DownloadOptions {
            url: "https://example.org/media".into(),
            output_dir: dir.path().to_string_lossy().into_owned(),
            proxy_url: Some("http://alice:secret@localhost:8000".into()),
            ..Default::default()
        };
        let mut events = Vec::new();
        let err = run_download(
            &options,
            &runtime,
            &Database::open_in_memory().unwrap(),
            50,
            &ActiveDownloads::default(),
            |evt| events.push(evt),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("[redacted]@localhost"));
        let json = serde_json::to_string(&events).unwrap();
        assert!(!json.contains("alice") && !json.contains("secret"));
    }

    #[tokio::test]
    async fn run_download_maps_cookie_db_locked_error_and_emits_error_event() {
        let dir = tempdir().expect("tempdir");
        let out_dir = dir.path().join("downloads");

        let stub = media_stub(dir.path(), "chrome", &[]);

        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: stub,
            paths: YtDlpRuntimePaths::default(),
        };
        let db = Database::open_in_memory().expect("db");
        let active = ActiveDownloads::default();
        let options = DownloadOptions {
            url: "https://example.com/private".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            cookie_source: CookieSource::Browser {
                browser: "chrome".to_string(),
                profile: None,
            },
            ..Default::default()
        };

        let mut events = Vec::new();
        let err = run_download(&options, &runtime, &db, 50, &active, |evt| {
            events.push(evt);
        })
        .await
        .expect_err("must return CookieDbLocked");

        assert_eq!(err.code(), "COOKIE_DB_LOCKED");
        assert!(db.list_history(None, None).expect("history").is_empty());
        assert!(matches!(
            events.last(),
            Some(DownloadProgressEvent::Error { code, .. }) if code == "COOKIE_DB_LOCKED"
        ));
    }

    #[test]
    fn active_downloads_rejects_duplicate_id_and_releases_on_drop() {
        let active = ActiveDownloads::default();
        let (tok, guard) = active
            .register("same-id".to_string())
            .expect("initial registration");
        assert_eq!(active.active_count(), 1);

        let dup = active.register("same-id".to_string());
        assert!(
            dup.is_err(),
            "duplicate active download ID must be rejected"
        );

        assert!(active.cancel("same-id").expect("cancel"));
        assert!(tok.is_cancelled());
        assert!(!active.cancel("unknown-id").expect("unknown"));

        drop(guard);
        assert_eq!(active.active_count(), 0);

        // Re-registering after guard drop succeeds cleanly
        let (_tok2, _guard2) = active
            .register("same-id".to_string())
            .expect("re-register after drop");
        assert_eq!(active.active_count(), 1);
    }

    #[test]
    fn non_youtube_entry_without_url_does_not_fabricate_youtube_url_and_respects_playlist_index() {
        let json = r#"{
            "_type": "playlist",
            "id": "vimeo-album",
            "entries": [
                {"id": "987654321", "ie_key": "Vimeo", "title": "Vimeo Clip", "playlist_index": 5},
                {"id": "jNQXAC9IVRw", "ie_key": "Youtube", "title": "Zoo", "playlist_index": 9}
            ]
        }"#;
        let entries = parse_playlist_entries_json(json).expect("parse entries");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].index, 5);
        assert_eq!(
            entries[0].url, "",
            "non-YouTube entry without URL must not fabricate a youtube.com URL"
        );
        assert_eq!(entries[1].index, 9);
        assert_eq!(
            entries[1].url,
            "https://www.youtube.com/watch?v=jNQXAC9IVRw"
        );
    }

    #[test]
    fn build_downloaded_item_prefers_filepath_ext_and_effective_audio_fallback() {
        let opts = DownloadOptions {
            url: "https://example.com/song".to_string(),
            quality: "Audio Only".to_string(),
            format: "mp4".to_string(), // invalid audio codec -> effective format is mp3
            output_dir: "C:/DL".to_string(),
            ..Default::default()
        };

        let converted = build_downloaded_item(
            CompletionRecord {
                title: Some("Track".to_string()),
                ext: Some("webm".to_string()),
                webpage_url: None,
                original_url: None,
                filepath: Some(r"C:\DL\Track.mp3".to_string()),
                filesize: Some(1024 * 1024),
                filesize_approx: None,
            },
            &opts,
        );
        assert_eq!(converted.ext, "mp3");

        let no_path = build_downloaded_item(
            CompletionRecord {
                title: Some("Track".to_string()),
                ext: None,
                webpage_url: None,
                original_url: None,
                filepath: None,
                filesize: None,
                filesize_approx: None,
            },
            &opts,
        );
        assert_eq!(no_path.ext, "mp3");
    }

    #[tokio::test]
    async fn run_download_deduplicates_postprocess_preserves_extract_audio_path_and_avoids_ghost_history()
     {
        let dir = tempdir().expect("tempdir");
        let out_dir = dir.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir out");

        let mp3_file = out_dir.join("Song.mp3");
        fs::write(&mp3_file, vec![0u8; 512 * 1024]).expect("write mp3");
        let webm_path = out_dir.join("Song.webm");

        // 1. Structured RPM_PP| + fallback [ExtractAudio] without RPM_DONE:
        //    must NOT emit duplicate PostProcess events and must NOT overwrite Song.mp3 back to Song.webm.
        let pp_stub = media_stub(dir.path(), "extract", &[&webm_path, &mp3_file]);

        let db = Database::open_in_memory().expect("db");
        let active = ActiveDownloads::default();
        let opts = DownloadOptions {
            url: "https://example.com/song".to_string(),
            quality: "Audio Only".to_string(),
            format: "mp3".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            ..Default::default()
        };

        let mut events = Vec::new();
        let res = run_download(
            &opts,
            &ResolvedYtDlpRuntime {
                ytdlp_path: pp_stub,
                paths: YtDlpRuntimePaths::default(),
            },
            &db,
            50,
            &active,
            |evt| events.push(evt),
        )
        .await
        .expect("extract audio fallback succeeds");

        let converting_events = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    DownloadProgressEvent::PostProcess {
                        stage: PostProcessStage::ConvertingAudio,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            converting_events, 1,
            "fallback [ExtractAudio] must not emit a duplicate ConvertingAudio event when RPM_PP is active"
        );
        assert!(events.iter().any(|e| matches!(
            e,
            DownloadProgressEvent::Log { line, .. } if line.contains("[ExtractAudio] Destination:")
        )));
        assert_eq!(res.items.len(), 1);
        assert_eq!(res.items[0].ext, "mp3");
        assert_eq!(
            res.items[0].file_path.as_deref(),
            Some(mp3_file.to_string_lossy().as_ref())
        );

        // 2. Exit 0 with zero downloaded files (e.g. out-of-range playlist_items):
        //    must NOT fabricate a ghost history row.
        let empty_stub = media_stub(dir.path(), "empty", &[]);

        let db_empty = Database::open_in_memory().expect("db2");
        let res_empty = run_download(
            &opts,
            &ResolvedYtDlpRuntime {
                ytdlp_path: empty_stub,
                paths: YtDlpRuntimePaths::default(),
            },
            &db_empty,
            50,
            &active,
            |_| {},
        )
        .await
        .expect("empty run succeeds");

        assert!(res_empty.items.is_empty());
        assert!(res_empty.history_entries.is_empty());
        assert!(db_empty.list_history(None, None).expect("hist").is_empty());
    }

    #[tokio::test]
    async fn run_download_retries_transient_ffmpeg_timeout_on_trimmed_section() {
        let dir = tempdir().expect("tempdir");
        let out_dir = dir.path().join("trimmed_out");
        fs::create_dir_all(&out_dir).expect("mkdir");
        let clip_file = out_dir.join("Clip.mp3");
        fs::write(&clip_file, vec![0u8; 256 * 1024]).expect("write clip");

        let marker = dir.path().join("attempt1.marker");
        let done_file = dir.path().join("trim_done.txt");
        let done_json = serde_json::json!({
            "title": "Clip",
            "ext": "mp3",
            "webpage_url": "https://example.com/clip",
            "filepath": clip_file.to_string_lossy().into_owned(),
        });
        fs::write(&done_file, format!("RPM_DONE:{done_json}\n")).expect("write done");

        let stub = media_stub(dir.path(), "retry", &[&marker, &done_file]);

        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: stub,
            paths: YtDlpRuntimePaths::default(),
        };
        let db = Database::open_in_memory().expect("db");
        let active = ActiveDownloads::default();
        let opts = DownloadOptions {
            url: "https://example.com/clip".to_string(),
            quality: "Audio Only".to_string(),
            format: "mp3".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            start_time: Some("00:00:02".to_string()),
            end_time: Some("00:00:07".to_string()),
            download_id: Some("dl-trim-retry".to_string()),
            ..Default::default()
        };

        let mut events = Vec::new();
        let res = run_download(&opts, &runtime, &db, 50, &active, |evt| events.push(evt))
            .await
            .expect("trimmed download recovers on retry after transient ffmpeg -138 timeout");

        assert_eq!(res.items.len(), 1);
        assert_eq!(res.items[0].ext, "mp3");
        assert!(events.iter().any(|e| matches!(
            e,
            DownloadProgressEvent::Log { line, .. } if line.contains("retrying (2/3)")
        )));
    }

    #[tokio::test]
    async fn run_download_does_not_retry_stdout_title_mentioning_ffmpeg_timeout() {
        let dir = tempdir().expect("tempdir");
        let out_dir = dir.path().join("no_retry_out");
        fs::create_dir_all(&out_dir).expect("mkdir");
        let calls_file = dir.path().join("calls.log");

        let stub = media_stub(dir.path(), "private", &[&calls_file]);

        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: stub,
            paths: YtDlpRuntimePaths::default(),
        };
        let db = Database::open_in_memory().expect("db");
        let active = ActiveDownloads::default();
        let opts = DownloadOptions {
            url: "https://example.com/private".to_string(),
            quality: "360p".to_string(),
            format: "mp4".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            start_time: Some("00:00:01".to_string()),
            end_time: Some("00:00:05".to_string()),
            download_id: Some("dl-no-false-retry".to_string()),
            ..Default::default()
        };

        let _err = run_download(&opts, &runtime, &db, 50, &active, |_| {})
            .await
            .expect_err("non-transient private error must fail immediately");

        let invocations = fs::read_to_string(&calls_file)
            .expect("read calls")
            .lines()
            .count();
        assert_eq!(
            invocations, 1,
            "stdout title mentioning ffmpeg timeout must NOT trigger retry"
        );
    }

    #[tokio::test]
    async fn run_download_preserves_completed_playlist_items_across_trimmed_retry() {
        let dir = tempdir().expect("tempdir");
        let out_dir = dir.path().join("pl_retry_out");
        fs::create_dir_all(&out_dir).expect("mkdir");
        let clip1 = out_dir.join("Clip1.mp3");
        let clip2 = out_dir.join("Clip2.mp3");
        fs::write(&clip1, vec![0u8; 64 * 1024]).expect("write clip1");
        fs::write(&clip2, vec![0u8; 64 * 1024]).expect("write clip2");

        let marker = dir.path().join("pl_attempt1.marker");
        let done1_file = dir.path().join("done1.txt");
        let done2_file = dir.path().join("done2.txt");
        let done1_json = serde_json::json!({
            "title": "Clip 1",
            "ext": "mp3",
            "webpage_url": "https://example.com/clip1",
            "filepath": clip1.to_string_lossy().into_owned(),
        });
        let done2_json = serde_json::json!({
            "title": "Clip 2",
            "ext": "mp3",
            "webpage_url": "https://example.com/clip2",
            "filepath": clip2.to_string_lossy().into_owned(),
        });
        fs::write(&done1_file, format!("RPM_DONE:{done1_json}\n")).expect("write done1");
        fs::write(&done2_file, format!("RPM_DONE:{done2_json}\n")).expect("write done2");

        // Attempt 1 emits Clip 1 completion, then fails with FFmpeg -138 on Clip 2.
        // Attempt 2 skips Clip 1 (already downloaded) and emits only Clip 2 completion.
        let stub = media_stub(dir.path(), "retry", &[&marker, &done2_file, &done1_file]);

        let runtime = ResolvedYtDlpRuntime {
            ytdlp_path: stub,
            paths: YtDlpRuntimePaths::default(),
        };
        let db = Database::open_in_memory().expect("db");
        let active = ActiveDownloads::default();
        let opts = DownloadOptions {
            url: "https://example.com/playlist".to_string(),
            quality: "Audio Only".to_string(),
            format: "mp3".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            playlist_items: Some("1-2".to_string()),
            start_time: Some("00:00:01".to_string()),
            end_time: Some("00:00:05".to_string()),
            download_id: Some("dl-pl-trim-retry".to_string()),
            ..Default::default()
        };

        let res = run_download(&opts, &runtime, &db, 50, &active, |_| {})
            .await
            .expect("playlist trimmed download recovers and preserves all completed items");

        assert_eq!(res.items.len(), 2);
        assert_eq!(res.items[0].title, "Clip 1");
        assert_eq!(res.items[1].title, "Clip 2");
        assert_eq!(db.list_history(None, None).expect("hist").len(), 2);
    }

    #[tokio::test]
    #[ignore = "requires live internet access to YouTube"]
    async fn live_ytdlp_smoke_info_search_and_single_download() {
        let managed = tempdir().expect("managed dir");
        let cfg = ToolSearchConfig::from_runtime(
            managed.path().to_path_buf(),
            std::collections::BTreeMap::new(),
        );
        let runtime = ResolvedYtDlpRuntime::discover(&cfg).expect("discover real yt-dlp runtime");
        assert!(
            runtime.paths.ffmpeg_location.is_some(),
            "expected local ffmpeg to be discovered"
        );
        assert!(
            runtime.paths.deno_path.is_some(),
            "expected local deno to be discovered"
        );

        let url = "https://www.youtube.com/watch?v=jNQXAC9IVRw";

        // 1. Live get_info
        let info = get_info(url, &CookieSource::None, &runtime, None)
            .await
            .expect("live get_info succeeds");
        assert_eq!(info.id, "jNQXAC9IVRw");
        assert!(info.title.to_ascii_lowercase().contains("zoo"));
        assert!(!info.is_playlist);
        assert!(!info.formats.is_empty(), "expected non-empty formats");

        // 2. Live search_youtube
        let search = search_youtube("Me at the zoo", 3, &CookieSource::None, &runtime, None)
            .await
            .expect("live search_youtube succeeds");
        assert!(!search.is_empty(), "expected at least one search result");
        assert!(
            search
                .iter()
                .all(|item| item.url.starts_with("https://") && !item.title.is_empty())
        );

        // 3. Live single video download with live progress + deduplicated postprocess + SQLite history
        let out_dir = tempdir().expect("download tempdir");
        let db = Database::open_in_memory().expect("in-memory db");
        let active = ActiveDownloads::default();
        let options = DownloadOptions {
            url: url.to_string(),
            quality: "360p".to_string(),
            format: "mp4".to_string(),
            output_dir: out_dir.path().to_string_lossy().into_owned(),
            embed_metadata: true,
            concurrent_fragments: 4,
            download_id: Some("smoke-live-1".to_string()),
            ..Default::default()
        };

        let mut events = Vec::new();
        let result = run_download(&options, &runtime, &db, 50, &active, |evt| {
            events.push(evt);
        })
        .await
        .expect("live download succeeds");

        assert_eq!(result.items.len(), 1);
        let item = &result.items[0];
        assert_eq!(item.ext, "mp4");
        assert!(item.size_mb > 0.0, "expected non-zero downloaded file size");
        let fp = item.file_path.as_deref().expect("expected final file path");
        assert!(
            Path::new(fp).is_file(),
            "downloaded file must exist on disk: {fp}"
        );

        let progress_count = events
            .iter()
            .filter(|e| matches!(e, DownloadProgressEvent::Progress { .. }))
            .count();
        let metadata_pp_count = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    DownloadProgressEvent::PostProcess {
                        stage: PostProcessStage::EmbeddingMetadata,
                        ..
                    }
                )
            })
            .count();
        assert!(
            progress_count > 0,
            "expected at least one structured Progress event, got events: {events:?}"
        );
        assert_eq!(
            metadata_pp_count, 1,
            "expected exactly one EmbeddingMetadata PostProcess event (no fallback duplicate)"
        );

        let history = db.list_history(None, None).expect("list history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].ext, "mp4");
        assert_eq!(history[0].file_path.as_deref(), Some(fp));
    }

    #[tokio::test]
    #[ignore = "requires live internet access to YouTube"]
    async fn live_ytdlp_smoke_trimmed_mp3_playlist_and_cancel() {
        let managed = tempdir().expect("managed dir");
        let cfg = ToolSearchConfig::from_runtime(
            managed.path().to_path_buf(),
            std::collections::BTreeMap::new(),
        );
        let runtime = ResolvedYtDlpRuntime::discover(&cfg).expect("discover real yt-dlp runtime");

        // 1. Live trimmed Audio Only MP3 + embed_thumbnail + embed_metadata + write_description +
        //    subtitles inside a literal `%(id)s` directory to prove `--paths home:...` safety.
        let base_out = tempdir().expect("trim tempdir");
        let weird_dir = base_out.path().join("%(id)s");
        let db = Database::open_in_memory().expect("db");
        let active = ActiveDownloads::default();
        let audio_opts = DownloadOptions {
            url: "https://www.youtube.com/watch?v=jNQXAC9IVRw".to_string(),
            quality: "Audio Only".to_string(),
            format: "mp3".to_string(),
            audio_quality: "192".to_string(),
            output_dir: weird_dir.to_string_lossy().into_owned(),
            subtitles: true,
            embed_thumbnail: true,
            embed_metadata: true,
            write_description: true,
            start_time: Some("00:00:02".to_string()),
            end_time: Some("00:00:07".to_string()),
            download_id: Some("smoke-trim-mp3".to_string()),
            ..Default::default()
        };

        let mut events = Vec::new();
        let audio_res = run_download(&audio_opts, &runtime, &db, 50, &active, |evt| {
            events.push(evt);
        })
        .await
        .expect("live trimmed MP3 download succeeds");

        assert_eq!(audio_res.items.len(), 1);
        assert_eq!(audio_res.items[0].ext, "mp3");
        let mp3_fp = audio_res.items[0]
            .file_path
            .as_deref()
            .expect("expected mp3 path");
        assert!(Path::new(mp3_fp).is_file(), "mp3 must exist: {mp3_fp}");
        assert!(
            mp3_fp.contains("%(id)s"),
            "output directory %(id)s must stay literal, got: {mp3_fp}"
        );
        assert!(
            weird_dir.join("Me at the zoo.description").is_file(),
            "expected .description file"
        );
        let convert_count = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    DownloadProgressEvent::PostProcess {
                        stage: PostProcessStage::ConvertingAudio,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(convert_count, 1, "expected 1 ConvertingAudio event");

        // 2. Live get_playlist_entries against a real YouTube playlist
        let pl_entries = get_playlist_entries(
            "https://www.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI",
            &CookieSource::None,
            &runtime,
            None,
        )
        .await
        .expect("live get_playlist_entries succeeds");
        assert!(
            pl_entries.len() >= 2,
            "expected multiple real playlist entries, got {}",
            pl_entries.len()
        );
        assert_eq!(pl_entries[0].index, 1);
        assert!(pl_entries[0].url.starts_with("https://"));

        // 3. Live mid-flight cancellation on a real YouTube download
        let cancel_dir = tempdir().expect("cancel tempdir");
        let cancel_opts = DownloadOptions {
            url: "https://www.youtube.com/watch?v=jNQXAC9IVRw".to_string(),
            quality: "Best Quality".to_string(),
            format: "mp4".to_string(),
            output_dir: cancel_dir.path().to_string_lossy().into_owned(),
            download_id: Some("smoke-live-cancel".to_string()),
            ..Default::default()
        };
        let active_clone = active.clone();
        let mut cancel_events = Vec::new();
        let cancel_err = run_download(&cancel_opts, &runtime, &db, 50, &active, |evt| {
            if matches!(
                evt,
                DownloadProgressEvent::Log { .. } | DownloadProgressEvent::Progress { .. }
            ) {
                let _ = active_clone.cancel("smoke-live-cancel");
            }
            cancel_events.push(evt);
        })
        .await
        .expect_err("live download should be cancelled mid-flight");

        assert!(matches!(cancel_err, AppError::Cancelled));
        assert_eq!(active.active_count(), 0);
        assert!(matches!(
            cancel_events.last(),
            Some(DownloadProgressEvent::Cancelled { download_id }) if download_id == "smoke-live-cancel"
        ));
    }
}
