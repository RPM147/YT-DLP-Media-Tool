use std::path::{Component, Path, PathBuf};

use crate::error::{AppError, AppResult};
use crate::ytdlp::cookies::normalize_browser_name;
use crate::ytdlp::models::{
    CookieSource, DEFAULT_OUTPUT_TEMPLATE, DownloadOptions, SPONSORBLOCK_CATEGORIES,
    SUBTITLE_EMBED_SUPPORTED, SUBTITLE_FORMATS, SponsorBlockMode, THUMBNAIL_EMBED_SUPPORTED,
    VALID_AUDIO_CODECS, VIDEO_FORMATS,
};

const MAX_SECTION_SECONDS: f64 = 31_536_000.0; // 365 days; prevents u64 millisecond overflow

pub const PROGRESS_DL_PREFIX: &str = "RPM_DL|";
pub const PROGRESS_PP_PREFIX: &str = "RPM_PP|";
pub const PRINT_DONE_PREFIX: &str = "RPM_DONE:";

pub const DOWNLOAD_PROGRESS_TEMPLATE: &str = "download:RPM_DL|%(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress._percent_str)s|%(progress.speed)s|%(progress._speed_str)s|%(progress.eta)s|%(progress._eta_str)s|%(progress.fragment_index)s|%(progress.fragment_count)s|%(progress.filename)s";

pub const POSTPROCESS_PROGRESS_TEMPLATE: &str =
    "postprocess:RPM_PP|%(progress.status)s|%(progress.postprocessor)s|%(info.filepath)s";

pub const DONE_PRINT_TEMPLATE: &str = "after_move:RPM_DONE:%(.{title,ext,webpage_url,original_url,filepath,filesize,filesize_approx})j";

/// FFmpeg input reconnect and seek options passed via `--downloader-args` during trimmed section
/// downloads so transient CDN TCP drops (`ETIMEDOUT` / `-138`) recover automatically.
pub const FFMPEG_SECTION_RECONNECT_ARGS: &str = "ffmpeg_i:-reconnect 1 -reconnect_streamed 1 -reconnect_on_network_error 1 -reconnect_delay_max 2 -short_seek_size 1";

/// Optional companion binary locations injected into `yt-dlp` CLI arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct YtDlpRuntimePaths {
    pub proxy_url: Option<String>,
    pub ffmpeg_location: Option<PathBuf>,
    pub deno_path: Option<PathBuf>,
    pub download_archive_path: Option<PathBuf>,
}

pub fn validate_custom_format_selector(raw: Option<&str>) -> AppResult<Option<String>> {
    let Some(raw) = raw.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    fn concrete(id: &str) -> bool {
        id.len() <= 80
            && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
            && !matches!(id, "bestvideo" | "bestaudio")
    }
    let valid = match raw.split_once('+') {
        None => concrete(raw),
        Some(("bestvideo", audio)) => concrete(audio),
        Some((video, "bestaudio")) => concrete(video),
        Some((video, audio)) => concrete(video) && concrete(audio),
    };
    if !valid {
        return Err(AppError::Validation(
            "Invalid custom format selector".into(),
        ));
    }
    Ok(Some(raw.to_owned()))
}

pub fn validate_output_template(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_OUTPUT_TEMPLATE.to_string());
    }
    let path = Path::new(trimmed);
    if contains_control_chars(raw)
        || trimmed.starts_with(['-', '/', '\\'])
        || trimmed.chars().count() > 240
        || path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                Component::Prefix(_) | Component::RootDir | Component::ParentDir
            )
        })
        || trimmed.split(['/', '\\']).any(|part| {
            matches!(part, "." | "..")
                || matches!(part.as_bytes(), [letter, b':', ..] if letter.is_ascii_alphabetic())
        })
    {
        return Err(AppError::Validation(
            "Use a relative output template of at most 240 characters without traversal or control characters".into(),
        ));
    }

    // yt-dlp interprets a leading TYPE: separately. Allow colons only in expressions.
    let mut chars = trimmed.chars().peekable();
    let mut depth = 0;
    while let Some(ch) = chars.next() {
        match ch {
            '%' if chars.next_if_eq(&'%').is_some() => {}
            '%' if chars.next_if_eq(&'(').is_some() => depth += 1,
            '(' if depth > 0 => depth += 1,
            ')' if depth > 0 => depth -= 1,
            ':' if depth == 0 => {
                return Err(AppError::Validation(
                    "Unexpected colon in output template".into(),
                ));
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(AppError::Validation(
            "Unclosed output template expression".into(),
        ));
    }
    Ok(trimmed.to_string())
}

pub fn validate_subtitle_format(raw: Option<&str>) -> AppResult<Option<String>> {
    let raw = raw.unwrap_or_default();
    let fmt = raw.trim().to_ascii_lowercase();
    if contains_control_chars(raw) || (!fmt.is_empty() && !SUBTITLE_FORMATS.contains(&fmt.as_str()))
    {
        return Err(AppError::Validation("Unsupported subtitle format".into()));
    }
    Ok((!fmt.is_empty()).then_some(fmt))
}

pub fn validate_rate_limit(raw: Option<&str>) -> AppResult<Option<String>> {
    let Some(raw) = raw.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    let limit = raw.trim().to_ascii_uppercase();
    let number = limit
        .strip_suffix(['B', 'K', 'M', 'G', 'T'])
        .unwrap_or(&limit);
    if contains_control_chars(raw)
        || number.split('.').count() > 2
        || !number
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        || !number
            .parse::<f64>()
            .is_ok_and(|n| n.is_finite() && n > 0.0)
    {
        return Err(AppError::Validation(
            "Rate limit must be a positive number with an optional B, K, M, G or T suffix".into(),
        ));
    }
    Ok(Some(limit))
}

pub fn validate_proxy_url(raw: Option<&str>) -> AppResult<Option<String>> {
    let Some(raw) = raw.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    let invalid = || {
        AppError::Validation(
            "Expected a valid HTTP, HTTPS, SOCKS4, SOCKS5 or SOCKS5H proxy URL with a host".into(),
        )
    };
    if contains_control_chars(raw)
        || raw.chars().any(char::is_whitespace)
        || trimmed.starts_with('-')
    {
        return Err(invalid());
    }
    let url = url::Url::parse(trimmed).map_err(|_| invalid())?;
    // The URL parser can repair malformed HTTP authorities like http:///path.
    if !matches!(
        url.scheme(),
        "http" | "https" | "socks4" | "socks5" | "socks5h"
    ) || !url.host_str().is_some_and(|host| !host.is_empty())
        || !trimmed.split_once("://").is_some_and(|(scheme, rest)| {
            scheme.eq_ignore_ascii_case(url.scheme()) && !rest.starts_with('/')
        })
        || trimmed.contains('\\')
    {
        return Err(invalid());
    }
    Ok(Some(trimmed.to_string()))
}

pub(crate) fn append_proxy_args(args: &mut Vec<String>, proxy_url: Option<&str>) -> AppResult<()> {
    if let Some(proxy) = validate_proxy_url(proxy_url)? {
        push_flag_value(args, "--proxy", proxy);
    }
    Ok(())
}

pub fn validate_sponsorblock_categories(raw: &[String]) -> AppResult<Vec<String>> {
    normalize_sponsorblock_categories(raw, true)
}

pub(crate) fn normalize_sponsorblock_categories(
    raw: &[String],
    strict: bool,
) -> AppResult<Vec<String>> {
    let mut categories = Vec::new();
    for entry in raw {
        let name = entry.trim().to_ascii_lowercase();
        if contains_control_chars(entry)
            || (!name.is_empty() && !SPONSORBLOCK_CATEGORIES.contains(&name.as_str()))
        {
            if strict {
                return Err(AppError::Validation("Invalid SponsorBlock category".into()));
            }
        } else if !name.is_empty() && !categories.contains(&name) {
            categories.push(name);
        }
    }
    Ok(categories)
}

/// Validates a media/playlist URL before passing it as a direct argv element.
pub fn validate_media_url(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation("URL cannot be empty".to_string()));
    }
    if contains_control_chars(trimmed) {
        return Err(AppError::Validation(
            "URL contains invalid control characters".to_string(),
        ));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(AppError::Validation(
            "URL cannot contain whitespace".to_string(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(AppError::Validation(
            "URL cannot start with '-'".to_string(),
        ));
    }

    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return Err(AppError::Validation(
            "URL must start with http:// or https://".to_string(),
        ));
    };

    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return Err(AppError::Validation("URL must include a host".to_string()));
    }

    Ok(trimmed.to_string())
}

/// Validates a YouTube search query string.
pub fn validate_search_query(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation(
            "Search query cannot be empty".to_string(),
        ));
    }
    if contains_control_chars(trimmed) {
        return Err(AppError::Validation(
            "Search query contains invalid control characters".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn contains_control_chars(input: &str) -> bool {
    input.chars().any(|c| c.is_control())
}

/// Parses a human timestamp (`SS`, `MM:SS`, `HH:MM:SS`, optionally with fractional seconds)
/// into total non-negative seconds.
pub fn parse_time_seconds(raw: &str) -> AppResult<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation(
            "Timestamp cannot be empty".to_string(),
        ));
    }
    if trimmed.starts_with('-') || trimmed.starts_with('+') {
        return Err(AppError::Validation(format!(
            "Timestamp must be non-negative: '{raw}'"
        )));
    }

    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return Err(AppError::Validation(format!(
            "Invalid timestamp format '{raw}' (expected SS, MM:SS, or HH:MM:SS)"
        )));
    }

    let seconds: f64 = match parts.as_slice() {
        [sec] => parse_non_negative_f64(sec, raw)?,
        [min, sec] => {
            let m = parse_u64_component(min, raw)?;
            let s = parse_non_negative_f64(sec, raw)?;
            if s >= 60.0 {
                return Err(AppError::Validation(format!(
                    "Seconds component must be < 60 in '{raw}'"
                )));
            }
            (m as f64) * 60.0 + s
        }
        [hr, min, sec] => {
            let h = parse_u64_component(hr, raw)?;
            let m = parse_u64_component(min, raw)?;
            let s = parse_non_negative_f64(sec, raw)?;
            if m >= 60 || s >= 60.0 {
                return Err(AppError::Validation(format!(
                    "Minutes and seconds must be < 60 in '{raw}'"
                )));
            }
            (h as f64) * 3600.0 + (m as f64) * 60.0 + s
        }
        _ => unreachable!(),
    };

    if !seconds.is_finite() || seconds < 0.0 || seconds > MAX_SECTION_SECONDS {
        return Err(AppError::Validation(format!(
            "Invalid timestamp value: '{raw}'"
        )));
    }

    Ok(seconds)
}

fn parse_u64_component(component: &str, original: &str) -> AppResult<u64> {
    if component.is_empty() || !component.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::Validation(format!(
            "Invalid numeric timestamp component in '{original}'"
        )));
    }
    component
        .parse::<u64>()
        .map_err(|_| AppError::Validation(format!("Timestamp component overflow in '{original}'")))
}

fn parse_non_negative_f64(component: &str, original: &str) -> AppResult<f64> {
    if component.is_empty()
        || component.bytes().filter(|&b| b == b'.').count() > 1
        || !component.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || !component.bytes().any(|b| b.is_ascii_digit())
    {
        return Err(AppError::Validation(format!(
            "Invalid seconds component in '{original}'"
        )));
    }
    let val: f64 = component
        .parse()
        .map_err(|_| AppError::Validation(format!("Invalid seconds component in '{original}'")))?;
    if !val.is_finite() || val < 0.0 {
        return Err(AppError::Validation(format!(
            "Invalid seconds component in '{original}'"
        )));
    }
    Ok(val)
}

fn seconds_to_millis(seconds: f64) -> u64 {
    (seconds.clamp(0.0, MAX_SECTION_SECONDS) * 1000.0).round() as u64
}

fn format_millis_timestamp(total_millis: u64) -> String {
    let millis = total_millis % 1000;
    let total_secs = total_millis / 1000;
    let secs = total_secs % 60;
    let total_mins = total_secs / 60;
    let mins = total_mins % 60;
    let hours = total_mins / 60;

    if millis == 0 {
        format!("{hours:02}:{mins:02}:{secs:02}")
    } else {
        format!("{hours:02}:{mins:02}:{secs:02}.{millis:03}")
    }
}

/// Formats seconds into a canonical `yt-dlp --download-sections` timestamp (`HH:MM:SS` or `HH:MM:SS.mmm`).
pub fn format_section_timestamp(seconds: f64) -> String {
    format_millis_timestamp(seconds_to_millis(seconds))
}

/// Builds a `*START-END` spec for `yt-dlp --download-sections`, matching legacy trim semantics.
pub fn build_download_section(
    start_time: Option<&str>,
    end_time: Option<&str>,
) -> AppResult<Option<String>> {
    let start_trimmed = start_time.map(str::trim).filter(|s| !s.is_empty());
    let end_trimmed = end_time.map(str::trim).filter(|s| !s.is_empty());

    if start_trimmed.is_none() && end_trimmed.is_none() {
        return Ok(None);
    }

    let start_sec = match start_trimmed {
        Some(raw) => parse_time_seconds(raw)?,
        None => 0.0,
    };
    let end_sec = match end_trimmed {
        Some(raw) => Some(parse_time_seconds(raw)?),
        None => None,
    };

    let start_millis = seconds_to_millis(start_sec);
    let end_millis = end_sec.map(seconds_to_millis);

    if let Some(end_ms) = end_millis
        && end_ms <= start_millis
    {
        return Err(AppError::Validation(
            "End time must be greater than start time".to_string(),
        ));
    }

    if start_millis == 0 && end_millis.is_none() {
        return Ok(None);
    }

    let start_formatted = format_millis_timestamp(start_millis);
    let end_formatted = match end_millis {
        Some(end_ms) => format_millis_timestamp(end_ms),
        None => "inf".to_string(),
    };

    Ok(Some(format!("*{start_formatted}-{end_formatted}")))
}

/// Resolves the canonical output format/codec matching `legacy-python/downloader.py`.
pub fn effective_output_format(quality: &str, format: &str) -> String {
    let is_audio = quality.trim().eq_ignore_ascii_case("audio only");
    let raw_fmt = format.trim().to_ascii_lowercase();

    if is_audio {
        if VALID_AUDIO_CODECS.contains(&raw_fmt.as_str()) {
            raw_fmt
        } else {
            "mp3".to_string()
        }
    } else if VIDEO_FORMATS.contains(&raw_fmt.as_str()) {
        raw_fmt
    } else {
        "mp4".to_string()
    }
}

/// Builds the default video or audio selector for the requested quality.
pub fn build_format_selector(quality: &str, format: &str) -> String {
    let q_norm = quality.trim().to_ascii_lowercase();
    let fmt_norm = format.trim().to_ascii_lowercase();

    if q_norm == "audio only" {
        return "bestaudio/best".to_string();
    }

    let build_video_fmt = |height: Option<u32>| -> String {
        let h = height
            .map(|px| format!("[height<={px}]"))
            .unwrap_or_default();
        let fallback = format!("bestvideo{h}+bestaudio/best{h}");
        match fmt_norm.as_str() {
            "webm" => format!("bestvideo{h}[ext=webm]+bestaudio[ext=webm]/{fallback}"),
            "mkv" => fallback,
            _ => {
                // Prefer resolution over container, excluding VP8 but retaining unknown codecs.
                let video = format!("bestvideo{h}[vcodec!^=?vp8]");
                format!("{video}+bestaudio[ext=m4a]/{video}+bestaudio/{fallback}")
            }
        }
    };

    match q_norm.as_str() {
        "best quality" => build_video_fmt(None),
        "2160p" => build_video_fmt(Some(2160)),
        "1440p" => build_video_fmt(Some(1440)),
        "1080p" => build_video_fmt(Some(1080)),
        "720p" => build_video_fmt(Some(720)),
        "480p" => build_video_fmt(Some(480)),
        "360p" => build_video_fmt(Some(360)),
        _ => "best".to_string(),
    }
}

/// Normalizes audio quality for `yt-dlp --audio-quality`.
/// `"best"` / `"0"` -> `"0"`, VBR `0..=10` kept as-is, bitrates (`"192"`, `"320k"`, etc.) -> `"192K"`.
pub fn normalize_audio_quality(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("best") {
        return Ok("0".to_string());
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(num_part) = lower.strip_suffix('k') {
        if num_part.is_empty() || !num_part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AppError::Validation(format!(
                "Invalid audio quality '{raw}'"
            )));
        }
        let kbps: u32 = num_part
            .parse()
            .map_err(|_| AppError::Validation(format!("Invalid audio quality '{raw}'")))?;
        if kbps == 0 {
            return Err(AppError::Validation(format!(
                "Audio bitrate must be > 0: '{raw}'"
            )));
        }
        return Ok(format!("{kbps}K"));
    }

    if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::Validation(format!(
            "Invalid audio quality '{raw}'"
        )));
    }

    let numeric: u32 = trimmed
        .parse()
        .map_err(|_| AppError::Validation(format!("Invalid audio quality '{raw}'")))?;
    if numeric <= 10 {
        Ok(numeric.to_string())
    } else {
        Ok(format!("{numeric}K"))
    }
}

fn validate_playlist_items(raw: &str) -> AppResult<Option<String>> {
    if contains_control_chars(raw) {
        return Err(AppError::Validation(
            "playlist_items contains invalid control characters".to_string(),
        ));
    }
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Ok(None);
    }
    if !compact
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b',' | b':' | b'-'))
        || !compact.bytes().any(|b| b.is_ascii_digit())
    {
        return Err(AppError::Validation(format!(
            "Invalid playlist_items specification '{raw}'"
        )));
    }
    for segment in compact.split(',') {
        if segment.is_empty() || !segment.bytes().any(|b| b.is_ascii_digit()) {
            return Err(AppError::Validation(format!(
                "Invalid playlist_items segment in '{raw}'"
            )));
        }
    }
    Ok(Some(compact))
}

pub(crate) fn push_flag_value(args: &mut Vec<String>, flag: &str, value: String) {
    if value.starts_with('-') {
        args.push(format!("{flag}={value}"));
    } else {
        args.push(flag.to_string());
        args.push(value);
    }
}

pub(crate) fn append_runtime_args(args: &mut Vec<String>, runtime: &YtDlpRuntimePaths) {
    if let Some(ffmpeg) = &runtime.ffmpeg_location {
        let s = ffmpeg.to_string_lossy();
        if !s.trim().is_empty() {
            push_flag_value(args, "--ffmpeg-location", s.into_owned());
        }
    }

    if let Some(deno) = &runtime.deno_path {
        let s = deno.to_string_lossy();
        if !s.trim().is_empty() {
            args.push("--js-runtimes".to_string());
            args.push(format!("deno:{s}"));
        }
    }
}

pub(crate) fn append_cookie_args(
    args: &mut Vec<String>,
    cookie_source: &CookieSource,
) -> AppResult<()> {
    match cookie_source {
        CookieSource::None => Ok(()),
        CookieSource::Browser { browser, profile } => {
            let normalized = normalize_browser_name(browser)?;
            let spec = match profile.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
                Some(prof) => {
                    if contains_control_chars(prof) {
                        return Err(AppError::Validation(
                            "Cookie browser profile contains invalid control characters"
                                .to_string(),
                        ));
                    }
                    format!("{normalized}:{prof}")
                }
                None => normalized,
            };
            args.push("--cookies-from-browser".to_string());
            args.push(spec);
            Ok(())
        }
        CookieSource::File { path } => {
            let trimmed = path.trim();
            if trimmed.is_empty() {
                return Err(AppError::Validation(
                    "Cookie file path cannot be empty".to_string(),
                ));
            }
            if contains_control_chars(trimmed) {
                return Err(AppError::Validation(
                    "Cookie file path contains invalid control characters".to_string(),
                ));
            }
            push_flag_value(args, "--cookies", trimmed.to_string());
            Ok(())
        }
    }
}

/// Builds shell-less argv for `get_info` (single video with full formats, or fast flat playlist).
pub fn build_info_args(
    url: &str,
    cookie_source: &CookieSource,
    runtime: &YtDlpRuntimePaths,
) -> AppResult<Vec<String>> {
    let valid_url = validate_media_url(url)?;
    let mut args = vec![
        "--dump-single-json".to_string(),
        "--flat-playlist".to_string(),
        "--no-warnings".to_string(),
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

/// Builds shell-less argv for `get_playlist_entries`.
pub fn build_playlist_args(
    url: &str,
    cookie_source: &CookieSource,
    runtime: &YtDlpRuntimePaths,
) -> AppResult<Vec<String>> {
    let valid_url = validate_media_url(url)?;
    let mut args = vec![
        "--dump-single-json".to_string(),
        "--flat-playlist".to_string(),
        "--yes-playlist".to_string(),
        "--no-warnings".to_string(),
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

/// Builds shell-less argv for `search_youtube`.
pub fn build_search_args(
    query: &str,
    limit: u32,
    cookie_source: &CookieSource,
    runtime: &YtDlpRuntimePaths,
) -> AppResult<Vec<String>> {
    let valid_query = validate_search_query(query)?;
    let clamped_limit = limit.clamp(1, 50);
    let mut args = vec![
        "--dump-single-json".to_string(),
        "--flat-playlist".to_string(),
        "--no-warnings".to_string(),
        "--color".to_string(),
        "never".to_string(),
    ];
    append_runtime_args(&mut args, runtime);
    append_proxy_args(&mut args, runtime.proxy_url.as_deref())?;
    append_cookie_args(&mut args, cookie_source)?;
    args.push("--".to_string());
    args.push(format!("ytsearch{clamped_limit}:{valid_query}"));
    Ok(args)
}

/// Builds shell-less argv for `download_media` with full behavioral parity with
/// `legacy-python/downloader.py`.
pub fn build_download_args(
    options: &DownloadOptions,
    runtime: &YtDlpRuntimePaths,
) -> AppResult<Vec<String>> {
    let valid_url = validate_media_url(&options.url)?;

    let mut output_template = validate_output_template(&options.output_template)?;
    let section = if options.subtitle_only {
        None
    } else {
        build_download_section(options.start_time.as_deref(), options.end_time.as_deref())?
    };
    if let Some(range) = &section
        && !output_template.contains("%(section_")
        && let Some(stem) = output_template.strip_suffix(".%(ext)s")
    {
        let stamp = range
            .trim_start_matches('*')
            .replace(':', ".")
            .replace("inf", "end");
        output_template = format!("{stem} [{stamp}].%(ext)s");
    }
    let output_dir = options.output_dir.trim();
    if output_dir.is_empty() {
        return Err(AppError::Validation(
            "Output directory cannot be empty".to_string(),
        ));
    }
    if contains_control_chars(output_dir) {
        return Err(AppError::Validation(
            "Output directory contains invalid control characters".to_string(),
        ));
    }

    let is_audio = options.quality.trim().eq_ignore_ascii_case("audio only");
    let effective_fmt = effective_output_format(&options.quality, &options.format);

    let subtitle_format = validate_subtitle_format(options.subtitle_format.as_deref())?;
    let mut args = Vec::new();
    if options.subtitle_only {
        args.push("--skip-download".into());
    } else {
        let format_selector =
            match validate_custom_format_selector(options.custom_format.as_deref())? {
                Some(selector) if is_audio && selector.contains('+') => {
                    return Err(AppError::Validation(
                        "Audio-only downloads require one format ID".into(),
                    ));
                }
                Some(selector) => selector,
                None => {
                    let selector = build_format_selector(&options.quality, &effective_fmt);
                    if effective_fmt == "mp4" && selector != "best" {
                        push_flag_value(&mut args, "-S", "res,ext:mp4:m4a".into());
                    }
                    selector
                }
            };
        push_flag_value(&mut args, "-f", format_selector);
    }
    args.extend([
        "--paths".to_string(),
        format!("home:{output_dir}"),
        "-o".to_string(),
        output_template,
    ]);
    if !options.subtitle_only {
        push_flag_value(
            &mut args,
            "--concurrent-fragments",
            options.concurrent_fragments.clamp(1, 32).to_string(),
        );
    }
    args.extend([
        "--newline".to_string(),
        "--progress".to_string(),
        "--no-quiet".to_string(),
        "--no-simulate".to_string(),
        "--no-warnings".to_string(),
        "--color".to_string(),
        "never".to_string(),
    ]);
    if !options.subtitle_only {
        args.extend([
            "--progress-template".to_string(),
            DOWNLOAD_PROGRESS_TEMPLATE.to_string(),
            "--progress-template".to_string(),
            POSTPROCESS_PROGRESS_TEMPLATE.to_string(),
            "--print".to_string(),
            DONE_PRINT_TEMPLATE.to_string(),
        ]);
    }

    append_runtime_args(&mut args, runtime);

    if section.is_none()
        && options.use_download_archive
        && let Some(path) = &runtime.download_archive_path
    {
        let path = path
            .to_str()
            .filter(|s| !s.trim().is_empty() && !contains_control_chars(s))
            .ok_or_else(|| AppError::Validation("Invalid download archive path".into()))?;
        push_flag_value(&mut args, "--download-archive", path.to_owned());
    }
    if let Some(limit) = validate_rate_limit(options.rate_limit.as_deref())? {
        push_flag_value(&mut args, "--limit-rate", limit);
    }
    append_proxy_args(&mut args, options.proxy_url.as_deref())?;
    if !options.subtitle_only && options.embed_chapters {
        args.push("--embed-chapters".into());
    }
    let sponsorblock_flag = match options.sponsorblock_mode {
        SponsorBlockMode::Off => None,
        SponsorBlockMode::Mark => Some("--sponsorblock-mark"),
        SponsorBlockMode::Remove => Some("--sponsorblock-remove"),
    };
    if !options.subtitle_only
        && let Some(flag) = sponsorblock_flag
    {
        let categories = validate_sponsorblock_categories(&options.sponsorblock_categories)?;
        if categories.is_empty() {
            return Err(AppError::Validation(
                "Select at least one SponsorBlock category".into(),
            ));
        }
        push_flag_value(&mut args, flag, categories.join(","));
    }

    if let Some(raw_items) = options.playlist_items.as_deref()
        && let Some(items) = validate_playlist_items(raw_items)?
    {
        push_flag_value(&mut args, "--playlist-items", items);
    }

    if !options.subtitle_only {
        let can_embed_thumbnail =
            options.embed_thumbnail && THUMBNAIL_EMBED_SUPPORTED.contains(&effective_fmt.as_str());
        if is_audio {
            let aq = normalize_audio_quality(&options.audio_quality)?;
            args.push("-x".to_string());
            args.push("--audio-format".to_string());
            args.push(effective_fmt.clone());
            args.push("--audio-quality".to_string());
            args.push(aq);
        } else {
            args.push("--merge-output-format".to_string());
            args.push(effective_fmt.clone());
        }

        if can_embed_thumbnail {
            args.push("--embed-thumbnail".to_string());
        }

        if options.embed_metadata || (!is_audio && can_embed_thumbnail) {
            args.push("--embed-metadata".to_string());
        }
    }
    if options.subtitles || options.subtitle_only {
        let mut langs = Vec::new();
        for raw_lang in &options.subtitle_langs {
            let trimmed = raw_lang.trim();
            if trimmed.is_empty() {
                continue;
            }
            if contains_control_chars(trimmed) || trimmed.starts_with("--") {
                return Err(AppError::Validation(format!(
                    "Invalid subtitle language selector '{raw_lang}'"
                )));
            }
            langs.push(trimmed.to_string());
        }
        let joined_langs = if langs.is_empty() {
            "en,tr".to_string()
        } else {
            langs.join(",")
        };
        args.push("--write-subs".to_string());
        if options.subtitle_include_auto {
            args.push("--write-auto-subs".to_string());
        }
        push_flag_value(&mut args, "--sub-langs", joined_langs);
        if let Some(fmt) = subtitle_format {
            push_flag_value(&mut args, "--convert-subs", fmt);
        }
        if !options.subtitle_only
            && options.subtitle_embed
            && !is_audio
            && SUBTITLE_EMBED_SUPPORTED.contains(&effective_fmt.as_str())
        {
            args.push("--embed-subs".into());
        }
    }

    if options.write_description {
        args.push("--write-description".to_string());
    }

    if let Some(section) = section {
        args.push("--download-sections".to_string());
        args.push(section);
        args.push("--force-keyframes-at-cuts".to_string());
        args.push("--downloader-args".to_string());
        args.push(FFMPEG_SECTION_RECONNECT_ARGS.to_string());
    }

    append_cookie_args(&mut args, &options.cookie_source)?;

    args.push("--".to_string());
    args.push(valid_url);

    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_pair(args: &[String], flag: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    fn base_download_options() -> DownloadOptions {
        DownloadOptions {
            url: "https://www.youtube.com/watch?v=jNQXAC9IVRw".to_string(),
            output_dir: "C:/Downloads".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn subtitle_flags_are_independent_of_media_processing() {
        for raw in [None, Some("  ")] {
            assert_eq!(validate_subtitle_format(raw).unwrap(), None);
        }
        for fmt in SUBTITLE_FORMATS {
            assert_eq!(
                validate_subtitle_format(Some(&fmt.to_uppercase()))
                    .unwrap()
                    .as_deref(),
                Some(*fmt)
            );
        }
        for raw in ["ttml", "srt\n", "\t", "--exec"] {
            assert!(validate_subtitle_format(Some(raw)).is_err());
        }
        let mut opts = base_download_options();
        opts.subtitle_format = Some(" SRT ".into());
        opts.subtitle_embed = true;
        opts.subtitle_only = true;
        opts.quality = "Audio Only".into();
        opts.embed_thumbnail = true;
        opts.embed_chapters = true;
        opts.write_description = true;
        opts.sponsorblock_mode = SponsorBlockMode::Remove;
        opts.start_time = Some("3".into());
        opts.rate_limit = Some("1M".into());
        opts.playlist_items = Some("1-2".into());
        let runtime = YtDlpRuntimePaths::default();
        let args = build_download_args(&opts, &runtime).unwrap();
        assert_eq!(
            args,
            [
                "--skip-download",
                "--paths",
                "home:C:/Downloads",
                "-o",
                DEFAULT_OUTPUT_TEMPLATE,
                "--newline",
                "--progress",
                "--no-quiet",
                "--no-simulate",
                "--no-warnings",
                "--color",
                "never",
                "--limit-rate",
                "1M",
                "--playlist-items",
                "1-2",
                "--write-subs",
                "--write-auto-subs",
                "--sub-langs",
                "en,tr",
                "--convert-subs",
                "srt",
                "--write-description",
                "--",
                &opts.url
            ]
        );
        opts.subtitle_only = false;
        opts.subtitles = true;
        opts.subtitle_include_auto = false;
        for quality in ["Audio Only", "720p"] {
            opts.quality = quality.into();
            for fmt in SUBTITLE_EMBED_SUPPORTED {
                opts.format = fmt.to_string();
                let args = build_download_args(&opts, &runtime).unwrap();
                assert!(args.iter().any(|s| s == "--write-subs"));
                assert!(!args.iter().any(|s| s == "--write-auto-subs"));
                assert!(has_pair(&args, "--convert-subs", "srt"));
                assert_eq!(args.iter().any(|s| s == "--embed-subs"), quality == "720p");
            }
        }
        opts.subtitles = false;
        assert!(
            !build_download_args(&opts, &runtime)
                .unwrap()
                .iter()
                .any(|s| s.ends_with("-subs"))
        );
        opts.subtitle_format = Some("bad".into());
        assert!(build_download_args(&opts, &runtime).is_err());
    }

    #[test]
    fn selectors_allow_only_concrete_ids_and_supported_pairs() {
        for raw in [None, Some("  ")] {
            assert_eq!(validate_custom_format_selector(raw).unwrap(), None);
        }
        for id in [
            "140",
            "A1._:-",
            "137+140",
            "137+bestaudio",
            "bestvideo+140",
            &"x".repeat(80),
        ] {
            assert_eq!(
                validate_custom_format_selector(Some(id))
                    .unwrap()
                    .as_deref(),
                Some(id)
            );
        }
        for bad in [
            " 1",
            "1 ",
            "1\n",
            "-1",
            "é",
            "a+",
            "_id",
            "+2",
            "a+b+c",
            "1/2",
            "a,b",
            "a[b]",
            "(a)",
            "a;b",
            "bestvideo",
            "bestaudio",
            "bestvideo+bestaudio",
            "bestaudio+1",
            "1+bestvideo",
            &"a".repeat(81),
        ] {
            assert!(validate_custom_format_selector(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn custom_format_and_archive_are_opt_in_and_validated() {
        let mut opts = base_download_options();
        opts.custom_format = Some("137+140".into());
        let mut runtime = YtDlpRuntimePaths {
            download_archive_path: Some("a path.txt".into()),
            ..Default::default()
        };
        let args = build_download_args(&opts, &runtime).unwrap();
        assert!(has_pair(&args, "-f", "137+140"));
        assert!(!args.iter().any(|arg| arg == "--download-archive"));
        opts.quality = "Audio Only".into();
        assert!(build_download_args(&opts, &runtime).is_err());
        opts.custom_format = Some("140".into());
        opts.use_download_archive = true;
        let args = build_download_args(&opts, &runtime).unwrap();
        assert!(
            has_pair(&args, "-f", "140") && has_pair(&args, "--download-archive", "a path.txt")
        );
        for bad in ["", "a\nb"] {
            runtime.download_archive_path = Some(bad.into());
            assert!(build_download_args(&opts, &runtime).is_err());
        }
        runtime.download_archive_path = None;
        assert!(build_download_args(&opts, &runtime).is_ok());
    }

    #[test]
    fn output_template_is_relative_and_colons_are_scoped_to_expressions() {
        assert_eq!(
            validate_output_template("  ").unwrap(),
            DEFAULT_OUTPUT_TEMPLATE
        );
        for valid in [
            DEFAULT_OUTPUT_TEMPLATE,
            "%(uploader)s/%(title)s [%(id)s].%(ext)s",
            "%(upload_date>%Y-%m-%d)s %(duration>%H:%M:%S)s.%(ext)s",
            r"music\%(title)s.%(ext)s",
            &"ü".repeat(240),
        ] {
            assert_eq!(
                validate_output_template(&format!(" {valid} ")).unwrap(),
                valid
            );
        }
        for bad in [
            "../escape",
            "/etc/passwd",
            r"C:\abs",
            "C:rel",
            r"\\server\share",
            r"a\..\b",
            "a/./b",
            "sub/D:rel",
            "home:/tmp",
            "%(title)s:evil",
            "%(duration>%H:%M",
            "%%(title:evil)s",
            "bad\nname",
            "bad\0",
            "--exec",
            &"a".repeat(241),
        ] {
            assert!(
                matches!(validate_output_template(bad), Err(AppError::Validation(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn rate_and_proxy_validation() {
        for blank in [None, Some(" ")] {
            assert_eq!(validate_rate_limit(blank).unwrap(), None);
            assert_eq!(validate_proxy_url(blank).unwrap(), None);
        }
        for val in ["2M", "500k", "1.5M", "100000", "1b", "2g", "3t"] {
            assert_eq!(
                validate_rate_limit(Some(val)).unwrap(),
                Some(val.to_ascii_uppercase())
            );
        }
        for bad in [
            "0",
            "0M",
            "-2M",
            "2MB",
            "abc",
            "--exec",
            "1 2",
            "2\tM",
            "1e4",
            "2.",
            ".5",
            "1.2.3",
            &"9".repeat(400),
        ] {
            assert!(
                matches!(validate_rate_limit(Some(bad)), Err(AppError::Validation(_))),
                "{bad}"
            );
        }
        for scheme in ["http", "https", "SOCKS4", "socks5", "socks5h"] {
            let url = format!("{scheme}://user:secret@127.0.0.1:8080");
            assert_eq!(validate_proxy_url(Some(&url)).unwrap(), Some(url));
        }
        for bad in [
            "file:///tmp",
            "ftp://host",
            "javascript:bad",
            "http://",
            "https:///path",
            "http:invalid://host",
            "socks5://:80",
            "http://h ost",
            "--proxy",
            "http://a\nb",
        ] {
            assert!(
                matches!(validate_proxy_url(Some(bad)), Err(AppError::Validation(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn metadata_builders_validate_runtime_proxy_and_download_uses_only_its_options() {
        let proxy = "http://localhost:8080";
        let mut opts = base_download_options();
        let mut runtime = YtDlpRuntimePaths::default();
        for value in [None, Some(proxy), Some("invalid")] {
            runtime.proxy_url = value.map(String::from);
            for result in [
                build_info_args(&opts.url, &CookieSource::None, &runtime),
                build_playlist_args(&opts.url, &CookieSource::None, &runtime),
                build_search_args("demo", 5, &CookieSource::None, &runtime),
            ] {
                if value == Some("invalid") {
                    assert!(matches!(result, Err(AppError::Validation(_))));
                    continue;
                }
                let args = result.unwrap();
                assert_eq!(
                    args.iter().filter(|s| *s == "--proxy").count(),
                    usize::from(value.is_some())
                );
                assert_eq!(has_pair(&args, "--proxy", proxy), value.is_some());
            }
        }

        runtime.proxy_url = Some(proxy.into());
        let args = build_download_args(&opts, &runtime).unwrap();
        assert!(!args.iter().any(|s| s == "--proxy"));
        opts.proxy_url = Some("socks5://localhost:1080".into());
        let args = build_download_args(&opts, &runtime).unwrap();
        assert_eq!(args.iter().filter(|s| *s == "--proxy").count(), 1);
        assert!(has_pair(&args, "--proxy", "socks5://localhost:1080"));
    }

    #[test]
    fn advanced_flags_are_opt_in_and_checked_before_execution() {
        let mut options = base_download_options();
        let build =
            |opts: &DownloadOptions| build_download_args(opts, &YtDlpRuntimePaths::default());
        let args = build(&options).unwrap();
        assert!(!args.iter().any(|s| s.starts_with("--sponsorblock-")
            || matches!(s.as_str(), "--proxy" | "--limit-rate" | "--embed-chapters")));
        options.output_template = "%(id)s.%(ext)s".into();
        options.rate_limit = Some("2m".into());
        options.proxy_url = Some("socks5://localhost:1080".into());
        options.embed_chapters = true;
        options.sponsorblock_categories = [" Intro ", "SPONSOR", "", "intro", "filler"]
            .map(String::from)
            .into();
        for (mode, flag) in [
            (SponsorBlockMode::Mark, "--sponsorblock-mark"),
            (SponsorBlockMode::Remove, "--sponsorblock-remove"),
        ] {
            options.sponsorblock_mode = mode;
            let args = build(&options).unwrap();
            assert!(has_pair(&args, "-o", "%(id)s.%(ext)s"));
            assert!(has_pair(&args, "--limit-rate", "2M"));
            assert!(has_pair(&args, "--proxy", "socks5://localhost:1080"));
            assert!(args.iter().any(|s| s == "--embed-chapters"));
            assert!(has_pair(&args, flag, "intro,sponsor,filler"));
        }
        for bad in [" ", "all", "intro\n", "sponsor,outro"] {
            options.sponsorblock_categories = vec![bad.into()];
            assert!(matches!(build(&options), Err(AppError::Validation(_))));
        }
        options.sponsorblock_mode = SponsorBlockMode::Off;
        assert!(build(&options).is_ok());
    }

    #[test]
    fn format_selector_matches_legacy_downloader_for_all_qualities_and_containers() {
        assert_eq!(
            build_format_selector("Best Quality", "mp4"),
            "bestvideo[vcodec!^=?vp8]+bestaudio[ext=m4a]/bestvideo[vcodec!^=?vp8]+bestaudio/bestvideo+bestaudio/best"
        );
        assert_eq!(
            build_format_selector("1080p", "mp4"),
            "bestvideo[height<=1080][vcodec!^=?vp8]+bestaudio[ext=m4a]/bestvideo[height<=1080][vcodec!^=?vp8]+bestaudio/bestvideo[height<=1080]+bestaudio/best[height<=1080]"
        );
        assert_eq!(
            build_format_selector("720p", "webm"),
            "bestvideo[height<=720][ext=webm]+bestaudio[ext=webm]/bestvideo[height<=720]+bestaudio/best[height<=720]"
        );
        assert_eq!(
            build_format_selector("Best Quality", "mkv"),
            "bestvideo+bestaudio/best"
        );
        assert_eq!(
            build_format_selector("2160p", "mkv"),
            "bestvideo[height<=2160]+bestaudio/best[height<=2160]"
        );
        assert_eq!(build_format_selector("Audio Only", "mp3"), "bestaudio/best");
        assert_eq!(build_format_selector("UnknownPreset", "mp4"), "best");
    }

    #[test]
    fn builds_full_video_download_args_with_all_flags_and_runtime_paths() {
        let mut opts = base_download_options();
        opts.quality = "1080p".to_string();
        opts.format = "mp4".to_string();
        opts.subtitles = true;
        opts.embed_thumbnail = true;
        opts.write_description = true;
        opts.embed_metadata = true;
        opts.playlist_items = Some("1, 3-5".to_string());
        opts.concurrent_fragments = 8;
        opts.start_time = Some("00:00:10".to_string());
        opts.end_time = Some("00:01:25".to_string());
        opts.cookie_source = CookieSource::Browser {
            browser: "Chrome".to_string(),
            profile: Some("Default".to_string()),
        };

        let runtime = YtDlpRuntimePaths {
            proxy_url: None,
            download_archive_path: None,
            ffmpeg_location: Some(PathBuf::from(r"C:\tools\ffmpeg.exe")),
            deno_path: Some(PathBuf::from(r"C:\tools\deno.exe")),
        };

        let args = build_download_args(&opts, &runtime).expect("build video args");

        assert!(has_pair(
            &args,
            "-f",
            "bestvideo[height<=1080][vcodec!^=?vp8]+bestaudio[ext=m4a]/bestvideo[height<=1080][vcodec!^=?vp8]+bestaudio/bestvideo[height<=1080]+bestaudio/best[height<=1080]"
        ));
        assert!(has_pair(&args, "--paths", "home:C:/Downloads"));
        assert!(has_pair(
            &args,
            "-o",
            "%(title)s [%(id)s] [00.00.10-00.01.25].%(ext)s"
        ));
        assert!(has_pair(&args, "--merge-output-format", "mp4"));
        assert!(has_pair(&args, "--concurrent-fragments", "8"));
        assert!(has_pair(&args, "--playlist-items", "1,3-5"));
        assert!(has_pair(&args, "--download-sections", "*00:00:10-00:01:25"));
        assert!(args.contains(&"--force-keyframes-at-cuts".to_string()));
        assert!(has_pair(
            &args,
            "--downloader-args",
            FFMPEG_SECTION_RECONNECT_ARGS
        ));
        assert!(args.contains(&"--embed-thumbnail".to_string()));
        assert!(args.contains(&"--embed-metadata".to_string()));
        assert!(args.contains(&"--write-description".to_string()));
        assert!(args.contains(&"--write-subs".to_string()));
        assert!(args.contains(&"--write-auto-subs".to_string()));
        assert!(has_pair(&args, "--sub-langs", "en,tr"));
        assert!(has_pair(&args, "--ffmpeg-location", r"C:\tools\ffmpeg.exe"));
        assert!(has_pair(&args, "--js-runtimes", r"deno:C:\tools\deno.exe"));
        assert!(has_pair(&args, "--cookies-from-browser", "chrome:Default"));
        assert!(args.contains(&"--newline".to_string()));
        assert!(has_pair(
            &args,
            "--progress-template",
            DOWNLOAD_PROGRESS_TEMPLATE
        ));
        assert!(has_pair(
            &args,
            "--progress-template",
            POSTPROCESS_PROGRESS_TEMPLATE
        ));
        assert!(has_pair(&args, "--print", DONE_PRINT_TEMPLATE));
        assert!(args.contains(&"--no-simulate".to_string()));
        assert!(has_pair(&args, "--color", "never"));

        // Positional URL must immediately follow "--"
        let len = args.len();
        assert_eq!(args[len - 2], "--");
        assert_eq!(args[len - 1], "https://www.youtube.com/watch?v=jNQXAC9IVRw");
    }

    #[test]
    fn builds_audio_only_args_with_quality_normalization_and_thumbnail_restrictions() {
        let mut opts = base_download_options();
        opts.quality = "Audio Only".to_string();
        opts.format = "mp3".to_string();
        opts.audio_quality = "best".to_string();
        opts.embed_thumbnail = true;
        opts.embed_metadata = true;

        let args = build_download_args(&opts, &YtDlpRuntimePaths::default()).expect("audio best");
        assert!(has_pair(&args, "-f", "bestaudio/best"));
        assert!(args.contains(&"-x".to_string()));
        assert!(has_pair(&args, "--audio-format", "mp3"));
        assert!(has_pair(&args, "--audio-quality", "0"));
        assert!(args.contains(&"--embed-thumbnail".to_string()));
        assert!(args.contains(&"--embed-metadata".to_string()));
        assert!(!args.contains(&"--merge-output-format".to_string()));

        // WAV does not support thumbnail embedding; invalid codec falls back to mp3
        opts.format = "wav".to_string();
        opts.audio_quality = "320".to_string();
        let wav_args = build_download_args(&opts, &YtDlpRuntimePaths::default()).expect("wav");
        assert!(has_pair(&wav_args, "--audio-format", "wav"));
        assert!(has_pair(&wav_args, "--audio-quality", "320K"));
        assert!(!wav_args.contains(&"--embed-thumbnail".to_string()));

        // Switching to Audio Only while format is still "mp4" falls back to "mp3"
        opts.format = "mp4".to_string();
        let fallback_args =
            build_download_args(&opts, &YtDlpRuntimePaths::default()).expect("fallback mp3");
        assert!(has_pair(&fallback_args, "--audio-format", "mp3"));
    }

    #[test]
    fn webm_disables_thumbnail_embedding_and_clamps_concurrent_fragments() {
        let mut opts = base_download_options();
        opts.quality = "720p".to_string();
        opts.format = "webm".to_string();
        opts.embed_thumbnail = true;
        opts.embed_metadata = false;
        opts.concurrent_fragments = 0;

        let args = build_download_args(&opts, &YtDlpRuntimePaths::default()).expect("webm");
        assert!(!args.contains(&"--embed-thumbnail".to_string()));
        assert!(!args.contains(&"--embed-metadata".to_string()));
        assert!(has_pair(&args, "--merge-output-format", "webm"));
        assert!(has_pair(&args, "--concurrent-fragments", "1"));

        opts.concurrent_fragments = 999;
        let args_hi = build_download_args(&opts, &YtDlpRuntimePaths::default()).expect("clamp hi");
        assert!(has_pair(&args_hi, "--concurrent-fragments", "32"));
    }

    #[test]
    fn only_builtin_mp4_stream_selection_sorts_resolution_first() {
        let runtime = YtDlpRuntimePaths::default();
        for quality in ["Best Quality", "2160p", "1440p", "720p"] {
            let mut opts = base_download_options();
            opts.quality = quality.into();
            let args = build_download_args(&opts, &runtime).unwrap();
            assert!(has_pair(&args, "-S", "res,ext:mp4:m4a"));
            let h = quality
                .strip_suffix('p')
                .map(|px| format!("[height<={px}]"))
                .unwrap_or_default();
            let v = format!("bestvideo{h}[vcodec!^=?vp8]");
            assert!(has_pair(
                &args,
                "-f",
                &format!("{v}+bestaudio[ext=m4a]/{v}+bestaudio/bestvideo{h}+bestaudio/best{h}")
            ));
        }
        for (quality, format, custom, subs) in [
            ("Best Quality", "mp4", Some("137+140"), false),
            ("Best Quality", "mp4", None, true),
            ("Audio Only", "mp4", None, false),
            ("unknown", "mp4", None, false),
            ("2160p", "webm", None, false),
            ("1440p", "mkv", None, false),
        ] {
            let opts = DownloadOptions {
                quality: quality.into(),
                format: format.into(),
                custom_format: custom.map(str::to_owned),
                subtitle_only: subs,
                ..base_download_options()
            };
            assert!(
                !build_download_args(&opts, &runtime)
                    .unwrap()
                    .iter()
                    .any(|arg| arg == "-S")
            );
        }
    }

    #[test]
    fn clip_names_and_archive_flags_follow_the_effective_section() {
        let runtime = YtDlpRuntimePaths {
            download_archive_path: Some("archive.txt".into()),
            ..Default::default()
        };
        let mut opts = base_download_options();
        opts.use_download_archive = true;
        for (start, end, expected) in [
            (Some("10.5"), None, "00.00.10.500-end"),
            (None, Some("1:25"), "00.00.00-00.01.25"),
            (Some("10"), Some("85"), "00.00.10-00.01.25"),
        ] {
            opts.start_time = start.map(str::to_owned);
            opts.end_time = end.map(str::to_owned);
            let args = build_download_args(&opts, &runtime).unwrap();
            assert!(!args.iter().any(|arg| arg == "--download-archive"));
            assert!(has_pair(
                &args,
                "-o",
                &format!("%(title)s [%(id)s] [{expected}].%(ext)s")
            ));
        }
        for template in ["%(title)s.mp4", "%(section_title)s.%(ext)s"] {
            opts.output_template = template.into();
            let args = build_download_args(&opts, &runtime).unwrap();
            assert!(has_pair(&args, "-o", template));
            assert!(!args.iter().any(|arg| arg == "--download-archive"));
        }
        opts.output_template = "../bad.%(ext)s".into();
        assert!(build_download_args(&opts, &runtime).is_err());
        opts.output_template = DEFAULT_OUTPUT_TEMPLATE.into();
        for subtitle_only in [true, false] {
            opts.subtitle_only = subtitle_only;
            if !subtitle_only {
                opts.start_time = None;
                opts.end_time = None;
            }
            let args = build_download_args(&opts, &runtime).unwrap();
            assert!(has_pair(&args, "--download-archive", "archive.txt"));
            assert!(has_pair(&args, "-o", DEFAULT_OUTPUT_TEMPLATE));
        }
    }

    #[test]
    fn handles_trim_section_edge_cases_and_rejects_invalid_ranges() {
        assert_eq!(build_download_section(None, None).unwrap(), None);
        assert_eq!(build_download_section(Some(""), Some("  ")).unwrap(), None);
        assert_eq!(
            build_download_section(Some("00:00:00"), None).unwrap(),
            None
        );
        assert_eq!(
            build_download_section(None, Some("45")).unwrap(),
            Some("*00:00:00-00:00:45".to_string())
        );
        assert_eq!(
            build_download_section(Some("01:15"), None).unwrap(),
            Some("*00:01:15-inf".to_string())
        );
        assert_eq!(
            build_download_section(Some("5.5"), Some("12.25")).unwrap(),
            Some("*00:00:05.500-00:00:12.250".to_string())
        );

        assert!(build_download_section(Some("00:01:00"), Some("00:00:30")).is_err());
        assert!(build_download_section(Some("10"), Some("10")).is_err());
        assert!(build_download_section(Some("-5"), Some("10")).is_err());
        assert!(build_download_section(Some("00:65"), None).is_err());
        assert!(build_download_section(Some("not-a-time"), None).is_err());
    }

    #[test]
    fn rejects_flag_injection_invalid_urls_and_bad_cookie_configs() {
        let runtime = YtDlpRuntimePaths::default();

        assert!(build_info_args("", &CookieSource::None, &runtime).is_err());
        assert!(build_info_args("--exec calc.exe", &CookieSource::None, &runtime).is_err());
        assert!(build_info_args("file:///etc/passwd", &CookieSource::None, &runtime).is_err());
        assert!(
            build_info_args(
                "https://example.com/v\n--exec",
                &CookieSource::None,
                &runtime
            )
            .is_err()
        );
        assert!(build_search_args("   ", 10, &CookieSource::None, &runtime).is_err());

        let bad_cookie = CookieSource::File {
            path: "   ".to_string(),
        };
        assert!(build_info_args("https://example.com/v", &bad_cookie, &runtime).is_err());

        let mut bad_playlist = base_download_options();
        bad_playlist.playlist_items = Some("1; rm -rf /".to_string());
        assert!(build_download_args(&bad_playlist, &runtime).is_err());

        bad_playlist.playlist_items = Some("---".to_string());
        assert!(build_download_args(&bad_playlist, &runtime).is_err());
    }

    #[test]
    fn builds_info_playlist_and_search_args_safely() {
        let runtime = YtDlpRuntimePaths {
            proxy_url: None,
            download_archive_path: None,
            ffmpeg_location: Some(PathBuf::from("/usr/bin/ffmpeg")),
            deno_path: Some(PathBuf::from("/usr/bin/deno")),
        };
        let cookie = CookieSource::File {
            path: "/tmp/cookies.txt".to_string(),
        };

        let info = build_info_args("https://youtu.be/jNQXAC9IVRw", &cookie, &runtime).unwrap();
        assert!(info.contains(&"--dump-single-json".to_string()));
        assert!(info.contains(&"--flat-playlist".to_string()));
        assert!(has_pair(&info, "--cookies", "/tmp/cookies.txt"));
        assert!(has_pair(&info, "--js-runtimes", "deno:/usr/bin/deno"));
        assert_eq!(info[info.len() - 2], "--");
        assert_eq!(info[info.len() - 1], "https://youtu.be/jNQXAC9IVRw");

        let pl = build_playlist_args(
            "https://www.youtube.com/playlist?list=PL1",
            &CookieSource::None,
            &runtime,
        )
        .unwrap();
        assert!(pl.contains(&"--yes-playlist".to_string()));
        assert!(pl.contains(&"--flat-playlist".to_string()));

        let search = build_search_args("rust lang", 999, &CookieSource::None, &runtime).unwrap();
        assert_eq!(search[search.len() - 2], "--");
        assert_eq!(search[search.len() - 1], "ytsearch50:rust lang");
    }

    #[test]
    fn hardens_paths_templates_timestamps_urls_and_leading_dash_values() {
        let runtime = YtDlpRuntimePaths {
            proxy_url: None,
            download_archive_path: None,
            ffmpeg_location: Some(PathBuf::from("-ffmpeg/ffmpeg.exe")),
            deno_path: None,
        };

        // Output directory containing template syntax or leading '-' stays literal via `--paths home:...`
        let mut opts = base_download_options();
        opts.output_dir = r"C:\Downloads\%(id)s".to_string();
        opts.cookie_source = CookieSource::File {
            path: "-cookies.txt".to_string(),
        };
        opts.playlist_items = Some("-1".to_string());

        let args = build_download_args(&opts, &runtime).expect("build hardened args");
        assert!(has_pair(&args, "--paths", r"home:C:\Downloads\%(id)s"));
        assert!(has_pair(&args, "-o", "%(title)s [%(id)s].%(ext)s"));
        assert!(args.contains(&"--ffmpeg-location=-ffmpeg/ffmpeg.exe".to_string()));
        assert!(args.contains(&"--cookies=-cookies.txt".to_string()));
        assert!(args.contains(&"--playlist-items=-1".to_string()));

        // Reject scientific notation, overflow, and sub-millisecond rounding collision
        assert!(build_download_section(Some("1e2"), None).is_err());
        assert!(build_download_section(Some("1e308"), None).is_err());
        assert!(build_download_section(Some("0.0001"), Some("0.0002")).is_err());
        assert!(build_download_section(Some("."), Some("5")).is_err());

        // Reject URLs with missing host or internal whitespace
        assert!(validate_media_url("https://").is_err());
        assert!(validate_media_url("http:///only-path").is_err());
        assert!(validate_media_url("https://example.com/foo bar").is_err());

        // Reject newline/empty-segment playlist specs, signed audio quality, and flag-like sub-langs
        let mut bad_pl = base_download_options();
        bad_pl.playlist_items = Some("1\n2".to_string());
        assert!(build_download_args(&bad_pl, &YtDlpRuntimePaths::default()).is_err());
        bad_pl.playlist_items = Some("1,,2".to_string());
        assert!(build_download_args(&bad_pl, &YtDlpRuntimePaths::default()).is_err());
        bad_pl.playlist_items = Some(",1".to_string());
        assert!(build_download_args(&bad_pl, &YtDlpRuntimePaths::default()).is_err());

        assert!(normalize_audio_quality("+192").is_err());
        assert!(normalize_audio_quality("+5").is_err());

        let mut bad_sub = base_download_options();
        bad_sub.subtitles = true;
        bad_sub.subtitle_langs = vec!["--exec".to_string()];
        assert!(build_download_args(&bad_sub, &YtDlpRuntimePaths::default()).is_err());
    }
}
