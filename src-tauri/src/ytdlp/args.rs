use std::path::PathBuf;

use crate::error::{AppError, AppResult};
use crate::ytdlp::cookies::normalize_browser_name;
use crate::ytdlp::models::{
    CookieSource, DownloadOptions, THUMBNAIL_EMBED_SUPPORTED, VALID_AUDIO_CODECS, VIDEO_FORMATS,
};

const MAX_SECTION_SECONDS: f64 = 31_536_000.0; // 365 days; prevents u64 millisecond overflow

pub const PROGRESS_DL_PREFIX: &str = "RPM_DL|";
pub const PROGRESS_PP_PREFIX: &str = "RPM_PP|";
pub const PRINT_DONE_PREFIX: &str = "RPM_DONE:";

pub const DOWNLOAD_PROGRESS_TEMPLATE: &str = "download:RPM_DL|%(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress._percent_str)s|%(progress.speed)s|%(progress._speed_str)s|%(progress.eta)s|%(progress._eta_str)s|%(progress.fragment_index)s|%(progress.fragment_count)s|%(progress.filename)s";

pub const POSTPROCESS_PROGRESS_TEMPLATE: &str =
    "postprocess:RPM_PP|%(progress.status)s|%(progress.postprocessor)s|%(info.filepath)s";

pub const DONE_PRINT_TEMPLATE: &str = "after_move:RPM_DONE:%(.{title,ext,webpage_url,original_url,filepath,filesize,filesize_approx})j";

/// FFmpeg input reconnect options passed via `--downloader-args` during trimmed section
/// downloads so transient CDN TCP drops (`ETIMEDOUT` / `-138`) recover automatically.
pub const FFMPEG_SECTION_RECONNECT_ARGS: &str = "ffmpeg_i:-reconnect 1 -reconnect_streamed 1 -reconnect_on_network_error 1 -reconnect_delay_max 2";

/// Optional companion binary locations injected into `yt-dlp` CLI arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct YtDlpRuntimePaths {
    pub ffmpeg_location: Option<PathBuf>,
    pub deno_path: Option<PathBuf>,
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

/// Computes the exact `-f` format selector matching `legacy-python/downloader.py`.
pub fn build_format_selector(quality: &str, format: &str) -> String {
    let q_norm = quality.trim().to_ascii_lowercase();
    let fmt_norm = format.trim().to_ascii_lowercase();

    if q_norm == "audio only" {
        return "bestaudio/best".to_string();
    }

    let (vext, aext): (Option<&str>, Option<&str>) = match fmt_norm.as_str() {
        "webm" => (Some("webm"), Some("webm")),
        "mkv" => (None, None),
        _ => (Some("mp4"), Some("m4a")),
    };

    let build_video_fmt = |height: Option<u32>| -> String {
        let h = height
            .map(|px| format!("[height<={px}]"))
            .unwrap_or_default();
        match (vext, aext) {
            (Some(v), Some(a)) => {
                let fallback = match height {
                    Some(px) => format!("/best[height<={px}]"),
                    None => "/best".to_string(),
                };
                format!("bestvideo{h}[ext={v}]+bestaudio[ext={a}]/bestvideo{h}+bestaudio{fallback}")
            }
            _ => match height {
                Some(_) => format!("bestvideo{h}+bestaudio/best{h}"),
                None => "bestvideo+bestaudio/best".to_string(),
            },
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

    let format_selector = build_format_selector(&options.quality, &effective_fmt);
    let can_embed_thumbnail =
        options.embed_thumbnail && THUMBNAIL_EMBED_SUPPORTED.contains(&effective_fmt.as_str());
    let concurrent_fragments = options.concurrent_fragments.clamp(1, 32);

    let mut args = vec![
        "-f".to_string(),
        format_selector,
        "--paths".to_string(),
        format!("home:{output_dir}"),
        "-o".to_string(),
        "%(title)s.%(ext)s".to_string(),
        "--concurrent-fragments".to_string(),
        concurrent_fragments.to_string(),
        "--newline".to_string(),
        "--progress".to_string(),
        "--no-quiet".to_string(),
        "--no-simulate".to_string(),
        "--no-warnings".to_string(),
        "--color".to_string(),
        "never".to_string(),
        "--progress-template".to_string(),
        DOWNLOAD_PROGRESS_TEMPLATE.to_string(),
        "--progress-template".to_string(),
        POSTPROCESS_PROGRESS_TEMPLATE.to_string(),
        "--print".to_string(),
        DONE_PRINT_TEMPLATE.to_string(),
    ];

    append_runtime_args(&mut args, runtime);

    if let Some(raw_items) = options.playlist_items.as_deref()
        && let Some(items) = validate_playlist_items(raw_items)?
    {
        push_flag_value(&mut args, "--playlist-items", items);
    }

    if is_audio {
        let aq = normalize_audio_quality(&options.audio_quality)?;
        args.push("-x".to_string());
        args.push("--audio-format".to_string());
        args.push(effective_fmt);
        args.push("--audio-quality".to_string());
        args.push(aq);
    } else {
        args.push("--merge-output-format".to_string());
        args.push(effective_fmt);
    }

    if can_embed_thumbnail {
        args.push("--embed-thumbnail".to_string());
    }

    if options.embed_metadata || (!is_audio && can_embed_thumbnail) {
        args.push("--embed-metadata".to_string());
    }

    if options.subtitles {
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
        args.push("--write-auto-subs".to_string());
        push_flag_value(&mut args, "--sub-langs", joined_langs);
    }

    if options.write_description {
        args.push("--write-description".to_string());
    }

    if let Some(section) =
        build_download_section(options.start_time.as_deref(), options.end_time.as_deref())?
    {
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
    fn format_selector_matches_legacy_downloader_for_all_qualities_and_containers() {
        assert_eq!(
            build_format_selector("Best Quality", "mp4"),
            "bestvideo[ext=mp4]+bestaudio[ext=m4a]/bestvideo+bestaudio/best"
        );
        assert_eq!(
            build_format_selector("1080p", "mp4"),
            "bestvideo[height<=1080][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<=1080]+bestaudio/best[height<=1080]"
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
            ffmpeg_location: Some(PathBuf::from(r"C:\tools\ffmpeg.exe")),
            deno_path: Some(PathBuf::from(r"C:\tools\deno.exe")),
        };

        let args = build_download_args(&opts, &runtime).expect("build video args");

        assert!(has_pair(
            &args,
            "-f",
            "bestvideo[height<=1080][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<=1080]+bestaudio/best[height<=1080]"
        ));
        assert!(has_pair(&args, "--paths", "home:C:/Downloads"));
        assert!(has_pair(&args, "-o", "%(title)s.%(ext)s"));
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
        assert!(has_pair(&args, "-o", "%(title)s.%(ext)s"));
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
