use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::process::{ProcessSpec, spawn_detached, spawn_detached_piped};
use crate::ytdlp::args::validate_media_url;
use crate::ytdlp::models::{CookieSource, FormatOption, VideoInfo};

const DEFAULT_PLAYER_WINDOW_TITLE: &str = "RPM's Media Tool Player";
const MAX_WINDOW_TITLE_CHARS: usize = 120;

/// Kind of stream resolved for the embedded HTML5 `<video>` / `<audio>` preview player.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PreviewStreamKind {
    Progressive,
    Hls,
    AudioOnly,
}

/// Concrete stream selected for embedded HTML5 preview.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SelectedStream {
    pub url: String,
    pub kind: PreviewStreamKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcodec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acodec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
}

/// Resolution result for dual-mode playback (embedded HTML5 preview + external `ffplay`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlayerPreviewResolution {
    pub title: String,
    pub webpage_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    pub html5_compatible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_stream: Option<SelectedStream>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ffplay_stream_url: Option<String>,
    /// Paired audio-only stream URL when `ffplay_stream_url` is a split-DASH video-only track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ffplay_audio_url: Option<String>,
    pub recommend_ffplay: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning_message: Option<String>,
}

/// Result returned when an external `ffplay` window is launched.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FfplayLaunchResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub program: String,
    pub args: Vec<String>,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_target: Option<String>,
    #[serde(default)]
    pub split_muxed: bool,
    pub window_title: String,
}

/// Resolves the best HTML5 `<video>`-compatible progressive or HLS stream from `VideoInfo`,
/// plus the best `ffplay` stream URL and explicit warnings/recommendations when embedded
/// preview is unsupported or auth-constrained.
pub fn resolve_html5_preview(
    info: &VideoInfo,
    cookie_source: &CookieSource,
) -> PlayerPreviewResolution {
    if info.is_playlist {
        return PlayerPreviewResolution {
            title: info.title.clone(),
            webpage_url: info.webpage_url.clone(),
            thumbnail: info.thumbnail.clone(),
            duration: info.duration,
            html5_compatible: false,
            preview_stream: None,
            ffplay_stream_url: None,
            ffplay_audio_url: None,
            recommend_ffplay: false,
            warning_code: Some("PLAYLIST_NOT_PLAYABLE".to_string()),
            warning_message: Some(
                "Playlists cannot be previewed directly. Select an individual video to preview or open in ffplay."
                    .to_string(),
            ),
        };
    }

    let mut best_progressive: Option<(u64, SelectedStream)> = None;
    let mut best_hls: Option<(u64, SelectedStream)> = None;
    let mut best_audio_only: Option<(u64, SelectedStream)> = None;

    let mut any_video_format = false;
    let mut any_split_format = false;
    let mut any_playable_format = false;

    for fmt in &info.formats {
        if is_non_media_format(fmt) {
            continue;
        }
        let Some(url) = valid_format_url(fmt.url.as_deref()) else {
            continue;
        };
        any_playable_format = true;

        let has_video = format_has_video(fmt);
        let has_audio = format_has_audio(fmt);
        if has_video {
            any_video_format = true;
        }
        if has_video != has_audio {
            any_split_format = true;
        }

        if let Some((score, stream)) = evaluate_progressive_video_format(fmt, &url)
            && best_progressive
                .as_ref()
                .is_none_or(|(best_score, _)| score > *best_score)
        {
            best_progressive = Some((score, stream));
        }

        if let Some((score, stream)) = evaluate_hls_video_format(fmt, &url)
            && best_hls
                .as_ref()
                .is_none_or(|(best_score, _)| score > *best_score)
        {
            best_hls = Some((score, stream));
        }

        if !has_video
            && has_audio
            && let Some((score, stream)) = evaluate_audio_only_format(fmt, &url)
            && best_audio_only
                .as_ref()
                .is_none_or(|(best_score, _)| score > *best_score)
        {
            best_audio_only = Some((score, stream));
        }
    }

    let mut preview_stream = best_progressive
        .map(|(_, s)| s)
        .or_else(|| best_hls.map(|(_, s)| s));

    // Only allow pure audio preview when the media itself has no video streams.
    if preview_stream.is_none() && !any_video_format {
        preview_stream = best_audio_only.map(|(_, s)| s);
    }

    // Fallback to top-level `info.stream_url` ONLY when `info.formats` did not list any
    // playable media streams; otherwise `formats` already gave us authoritative codec/mux
    // metadata and we must not bypass split-DASH or AV1/HEVC rejection via an untyped URL.
    if preview_stream.is_none()
        && !any_playable_format
        && let Some(direct_url) = valid_format_url(info.stream_url.as_deref())
    {
        any_playable_format = true;
        preview_stream = evaluate_top_level_stream_url(info, &direct_url);
    }

    let (ffplay_stream_url, ffplay_audio_url) = select_best_ffplay_streams(info);
    let uses_cookies = !matches!(cookie_source, CookieSource::None);

    let (html5_compatible, recommend_ffplay, warning_code, warning_message) =
        match &preview_stream {
            Some(_) if uses_cookies => (
                true,
                true,
                Some("AUTHENTICATED_STREAM_MAY_REQUIRE_FFPLAY".to_string()),
                Some(
                    "This stream was resolved with cookies/authentication and may fail in the embedded HTML5 player. Open in external ffplay if playback fails."
                        .to_string(),
                ),
            ),
            Some(selected) if selected.kind == PreviewStreamKind::Hls => (
                true,
                false,
                Some("HLS_PREVIEW_STREAM".to_string()),
                Some(
                    "HLS stream selected for preview. If embedded playback does not start in your browser runtime, open in external ffplay."
                        .to_string(),
                ),
            ),
            Some(_) => (true, false, None, None),
            None => {
                let recommend = ffplay_stream_url.is_some();
                if any_split_format && any_playable_format {
                    (
                        false,
                        recommend,
                        Some("SPLIT_STREAMS_ONLY".to_string()),
                        Some(
                            "No combined HTML5-compatible progressive or HLS stream is available (only separate video/audio streams were found). Open in external ffplay instead."
                                .to_string(),
                        ),
                    )
                } else if any_playable_format {
                    (
                        false,
                        recommend,
                        Some("UNSUPPORTED_HTML5_STREAM".to_string()),
                        Some(
                            "No HTML5-compatible progressive or HLS stream is available for embedded preview (unsupported codec or protocol). Open in external ffplay instead."
                                .to_string(),
                        ),
                    )
                } else {
                    (
                        false,
                        false,
                        Some("NO_PLAYABLE_STREAM".to_string()),
                        Some("No playable media stream URL was found for this item.".to_string()),
                    )
                }
            }
        };

    PlayerPreviewResolution {
        title: info.title.clone(),
        webpage_url: info.webpage_url.clone(),
        thumbnail: info.thumbnail.clone(),
        duration: info.duration,
        html5_compatible,
        preview_stream,
        ffplay_stream_url,
        ffplay_audio_url,
        recommend_ffplay,
        warning_code,
        warning_message,
    }
}

/// Selects the highest quality stream URL(s) suitable for external `ffplay` playback.
/// Returns `(primary_stream_url, optional_paired_audio_url)`.
/// - When a muxed video+audio stream is available, returns `(Some(muxed), None)` so `ffplay`
///   can seek directly without remuxing.
/// - When only split-DASH video-only and audio-only streams exist (standard on modern YouTube),
///   returns `(Some(best_video), Some(best_audio))` so `ffmpeg` can remux both tracks live into
///   `ffplay` without losing audio.
pub fn select_best_ffplay_streams(info: &VideoInfo) -> (Option<String>, Option<String>) {
    if info.is_playlist {
        return (None, None);
    }

    let mut best_muxed: Option<(u64, String)> = None;
    let mut best_video_only: Option<(u64, String)> = None;
    let mut best_audio_only: Option<(u64, String)> = None;
    let mut best_any: Option<(u64, String)> = None;

    for fmt in &info.formats {
        if is_non_media_format(fmt) {
            continue;
        }
        let Some(url) = valid_format_url(fmt.url.as_deref()) else {
            continue;
        };

        let proto_tier: u64 = match fmt
            .protocol
            .as_deref()
            .map(|p| p.trim().to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("https") | Some("http") => 2,
            Some("m3u8") | Some("m3u8_native") => 1,
            _ => 0,
        };
        let height = u64::from(fmt.height.unwrap_or(0));
        let tbr = fmt.tbr.unwrap_or(0.0).max(0.0).round() as u64;
        let score = proto_tier
            .saturating_mul(1_000_000_000_000)
            .saturating_add(height.saturating_mul(1_000_000))
            .saturating_add(tbr);

        let has_video = format_has_video(fmt);
        let has_audio = format_has_audio(fmt);
        if has_video && has_audio {
            if best_muxed.as_ref().is_none_or(|(best, _)| score >= *best) {
                best_muxed = Some((score, url.clone()));
            }
        } else if has_video && !has_audio {
            if best_video_only
                .as_ref()
                .is_none_or(|(best, _)| score >= *best)
            {
                best_video_only = Some((score, url.clone()));
            }
        } else if !has_video && has_audio {
            let abr = fmt
                .abr
                .or(fmt.tbr)
                .unwrap_or(0.0)
                .clamp(0.0, 100_000.0)
                .round() as u64;
            let non_drc_bonus: u64 = if fmt.format_id.to_ascii_lowercase().contains("-drc") {
                0
            } else {
                1
            };
            let audio_score = proto_tier
                .saturating_mul(1_000_000_000_000)
                .saturating_add(abr.saturating_mul(10))
                .saturating_add(non_drc_bonus);
            if best_audio_only
                .as_ref()
                .is_none_or(|(best, _)| audio_score >= *best)
            {
                best_audio_only = Some((audio_score, url.clone()));
            }
        }

        if best_any.as_ref().is_none_or(|(best, _)| score >= *best) {
            best_any = Some((score, url));
        }
    }

    if let Some((_, muxed)) = best_muxed {
        return (Some(muxed), None);
    }

    if let Some((_, video)) = best_video_only {
        return (Some(video), best_audio_only.map(|(_, a)| a));
    }

    let fallback = valid_format_url(info.stream_url.as_deref())
        .or_else(|| best_audio_only.map(|(_, a)| a))
        .or_else(|| best_any.map(|(_, u)| u));
    (fallback, None)
}

/// Selects the highest quality primary stream URL suitable for external `ffplay` playback.
pub fn select_best_ffplay_stream_url(info: &VideoInfo) -> Option<String> {
    select_best_ffplay_streams(info).0
}

fn is_http_target(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn push_http_reconnect_args(args: &mut Vec<String>) {
    args.extend([
        "-reconnect".to_string(),
        "1".to_string(),
        "-reconnect_streamed".to_string(),
        "1".to_string(),
        "-reconnect_on_network_error".to_string(),
        "1".to_string(),
        "-reconnect_delay_max".to_string(),
        "2".to_string(),
    ]);
}

/// Builds a shell-free `ProcessSpec` to launch an external `ffplay` playback window.
/// Accepts either a validated `http://`/`https://` stream URL or an existing local file path.
pub fn build_ffplay_spec(
    ffplay_path: &Path,
    target: &str,
    window_title: Option<&str>,
) -> AppResult<ProcessSpec> {
    let validated_target = validate_ffplay_target(target)?;
    let sanitized_title = sanitize_window_title(window_title);

    let mut args = vec![
        "-window_title".to_string(),
        sanitized_title,
        "-autoexit".to_string(),
        "-loglevel".to_string(),
        "warning".to_string(),
    ];
    if is_http_target(&validated_target) {
        push_http_reconnect_args(&mut args);
    }
    args.push("-i".to_string());
    args.push(validated_target);

    Ok(ProcessSpec::new(ffplay_path).args(args).no_window(true))
}

/// Builds a shell-free `(ffmpeg_producer, ffplay_consumer)` pipeline pair that remuxes a
/// separate video stream and audio stream via Matroska stream copy (`-c copy`) over an OS pipe
/// into external `ffplay`, without transcoding or temporary files.
pub fn build_ffplay_split_specs(
    ffplay_path: &Path,
    ffmpeg_path: &Path,
    video_target: &str,
    audio_target: &str,
    window_title: Option<&str>,
) -> AppResult<(ProcessSpec, ProcessSpec)> {
    let validated_video = validate_ffplay_target(video_target)?;
    let validated_audio = validate_ffplay_target(audio_target)?;
    let sanitized_title = sanitize_window_title(window_title);

    let mut ffmpeg_args = vec!["-v".to_string(), "error".to_string()];
    if is_http_target(&validated_video) {
        push_http_reconnect_args(&mut ffmpeg_args);
    }
    ffmpeg_args.push("-i".to_string());
    ffmpeg_args.push(validated_video);

    if is_http_target(&validated_audio) {
        push_http_reconnect_args(&mut ffmpeg_args);
    }
    ffmpeg_args.push("-i".to_string());
    ffmpeg_args.push(validated_audio);

    ffmpeg_args.extend([
        "-map".to_string(),
        "0:v:0".to_string(),
        "-map".to_string(),
        "1:a:0".to_string(),
        "-c".to_string(),
        "copy".to_string(),
        "-f".to_string(),
        "matroska".to_string(),
        "pipe:1".to_string(),
    ]);

    let ffplay_args = vec![
        "-window_title".to_string(),
        sanitized_title,
        "-autoexit".to_string(),
        "-loglevel".to_string(),
        "warning".to_string(),
        "-i".to_string(),
        "pipe:0".to_string(),
    ];

    Ok((
        ProcessSpec::new(ffmpeg_path)
            .args(ffmpeg_args)
            .no_window(true),
        ProcessSpec::new(ffplay_path)
            .args(ffplay_args)
            .no_window(true),
    ))
}

/// Spawns `ffplay` as a detached external window directly without invoking a shell.
pub fn launch_ffplay(
    ffplay_path: &Path,
    target: &str,
    window_title: Option<&str>,
) -> AppResult<FfplayLaunchResult> {
    let validated_target = validate_ffplay_target(target)?;
    let sanitized_title = sanitize_window_title(window_title);
    let spec = build_ffplay_spec(ffplay_path, &validated_target, Some(&sanitized_title))?;
    let pid = spawn_detached(&spec)?;

    Ok(FfplayLaunchResult {
        pid,
        program: spec.program.to_string_lossy().into_owned(),
        args: spec.args,
        target: validated_target,
        audio_target: None,
        split_muxed: false,
        window_title: sanitized_title,
    })
}

/// Spawns a live shell-free `ffmpeg | ffplay` Matroska copy pipeline for split-DASH video + audio
/// playback. Closing `ffplay` immediately terminates and reaps the `ffmpeg` muxer process.
pub fn launch_ffplay_split(
    ffplay_path: &Path,
    ffmpeg_path: &Path,
    video_target: &str,
    audio_target: &str,
    window_title: Option<&str>,
) -> AppResult<FfplayLaunchResult> {
    let validated_video = validate_ffplay_target(video_target)?;
    let validated_audio = validate_ffplay_target(audio_target)?;
    let sanitized_title = sanitize_window_title(window_title);
    let (ffmpeg_spec, ffplay_spec) = build_ffplay_split_specs(
        ffplay_path,
        ffmpeg_path,
        &validated_video,
        &validated_audio,
        Some(&sanitized_title),
    )?;
    let pid = spawn_detached_piped(&ffmpeg_spec, &ffplay_spec)?;

    Ok(FfplayLaunchResult {
        pid,
        program: ffplay_spec.program.to_string_lossy().into_owned(),
        args: ffplay_spec.args,
        target: validated_video,
        audio_target: Some(validated_audio),
        split_muxed: true,
        window_title: sanitized_title,
    })
}

fn validate_ffplay_target(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation(
            "Playback target URL or file path cannot be empty".to_string(),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(AppError::Validation(
            "Playback target contains invalid control characters".to_string(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(AppError::Validation(
            "Playback target cannot start with '-'".to_string(),
        ));
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return validate_media_url(trimmed);
    }

    let path = Path::new(trimmed);
    if path.is_file() {
        return Ok(trimmed.to_string());
    }

    Err(AppError::Validation(format!(
        "Playback target must be a valid http(s) URL or an existing local file: '{trimmed}'"
    )))
}

fn sanitize_window_title(raw: Option<&str>) -> String {
    let cleaned: String = raw
        .unwrap_or("")
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return DEFAULT_PLAYER_WINDOW_TITLE.to_string();
    }
    collapsed.chars().take(MAX_WINDOW_TITLE_CHARS).collect()
}

fn valid_format_url(raw: Option<&str>) -> Option<String> {
    let candidate = raw?.trim();
    validate_media_url(candidate).ok()
}

fn url_path_extension(url: &str) -> Option<String> {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    let file_part = without_query.rsplit('/').next()?;
    let (_, ext) = file_part.rsplit_once('.')?;
    let trimmed = ext.trim();
    if trimmed.is_empty() || trimmed.len() > 8 {
        None
    } else {
        Some(trimmed.to_ascii_lowercase())
    }
}

fn is_non_media_format(fmt: &FormatOption) -> bool {
    let ext = fmt.ext.trim().to_ascii_lowercase();
    if matches!(
        ext.as_str(),
        "mhtml"
            | "jpg"
            | "jpeg"
            | "png"
            | "webp"
            | "vtt"
            | "srt"
            | "ttml"
            | "json3"
            | "srv1"
            | "srv2"
            | "srv3"
    ) {
        return true;
    }
    if let Some(proto) = fmt.protocol.as_deref()
        && proto.eq_ignore_ascii_case("mhtml")
    {
        return true;
    }
    if let Some(note) = fmt.format_note.as_deref()
        && note.to_ascii_lowercase().contains("storyboard")
    {
        return true;
    }
    false
}

fn is_hls_format(protocol: Option<&str>, url: &str) -> bool {
    if let Some(proto) = protocol {
        let lower = proto.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "m3u8" | "m3u8_native") {
            return true;
        }
    }
    url_path_extension(url).is_some_and(|ext| ext == "m3u8")
}

fn is_unsupported_html5_protocol(protocol: Option<&str>) -> bool {
    let Some(proto) = protocol else {
        return false;
    };
    let lower = proto.trim().to_ascii_lowercase();
    !matches!(
        lower.as_str(),
        "" | "http" | "https" | "m3u8" | "m3u8_native"
    )
}

fn format_has_video(fmt: &FormatOption) -> bool {
    match fmt.vcodec.as_deref().map(str::trim) {
        Some(vc) if vc.eq_ignore_ascii_case("none") => false,
        Some(vc) if !vc.is_empty() => true,
        _ => {
            fmt.height.is_some()
                || fmt.width.is_some()
                || matches!(
                    fmt.ext.trim().to_ascii_lowercase().as_str(),
                    "mp4" | "webm" | "m4v" | "ogv" | "mkv" | "mov" | "ts"
                )
        }
    }
}

fn format_has_audio(fmt: &FormatOption) -> bool {
    match fmt.acodec.as_deref().map(str::trim) {
        Some(ac) if ac.eq_ignore_ascii_case("none") => false,
        Some(ac) if !ac.is_empty() => true,
        _ => {
            // Generic extractors / HLS manifests often omit `acodec` for muxed streams.
            !matches!(
                fmt.ext.trim().to_ascii_lowercase().as_str(),
                "mhtml" | "jpg" | "png" | "webp"
            )
        }
    }
}

fn html5_video_codec_rank(vcodec: Option<&str>) -> Option<u64> {
    let Some(raw) = vcodec.map(str::trim).filter(|s| !s.is_empty()) else {
        return Some(1);
    };
    let lower = raw.to_ascii_lowercase();
    if lower == "none" {
        return None;
    }
    if lower.starts_with("avc") || lower.contains("h264") || lower.contains("h.264") {
        Some(3)
    } else if lower.starts_with("vp9") || lower.starts_with("vp09") || lower.starts_with("vp8") {
        Some(2)
    } else {
        // AV1 (`av01`), HEVC (`hev1`/`hvc1`), FLV, etc. -> recommend ffplay for guaranteed playback.
        None
    }
}

fn is_html5_audio_codec_compatible(acodec: Option<&str>) -> bool {
    let Some(raw) = acodec.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let lower = raw.to_ascii_lowercase();
    if lower == "none" {
        return false;
    }
    lower.starts_with("mp4a")
        || lower.starts_with("aac")
        || lower.starts_with("opus")
        || lower.starts_with("vorbis")
        || lower.starts_with("mp3")
        || lower == "mp4a.40.2"
}

fn height_preference_score(height: Option<u32>) -> u64 {
    let h = u64::from(height.unwrap_or(0));
    if h == 0 {
        return 300;
    }
    if h <= 1080 {
        // Prefer crisp HD progressive/HLS streams up to 1080p for smooth embedded preview.
        10_000 + h
    } else {
        // Streams > 1080p (e.g. 4K) still work if H.264, but rank below <= 1080p preview.
        5_000 + (2160u64.saturating_sub(h.min(2160)))
    }
}

fn evaluate_progressive_video_format(
    fmt: &FormatOption,
    url: &str,
) -> Option<(u64, SelectedStream)> {
    if is_hls_format(fmt.protocol.as_deref(), url)
        || is_unsupported_html5_protocol(fmt.protocol.as_deref())
    {
        return None;
    }
    if !format_has_video(fmt) || !format_has_audio(fmt) {
        return None;
    }

    let ext = {
        let e = fmt.ext.trim().to_ascii_lowercase();
        if e.is_empty() {
            url_path_extension(url).unwrap_or_default()
        } else {
            e
        }
    };

    let (container_rank, mime_type) = match ext.as_str() {
        "mp4" | "m4v" => (3u64, "video/mp4"),
        "webm" => (2u64, "video/webm"),
        "ogv" => (1u64, "video/ogg"),
        _ => return None,
    };

    let vcodec_rank = html5_video_codec_rank(fmt.vcodec.as_deref())?;
    if !is_html5_audio_codec_compatible(fmt.acodec.as_deref()) {
        return None;
    }

    let height_score = height_preference_score(fmt.height);
    let tbr = fmt.tbr.unwrap_or(0.0).clamp(0.0, 100_000.0).round() as u64;
    let score =
        container_rank * 100_000_000 + vcodec_rank * 10_000_000 + height_score * 1_000 + tbr;

    Some((
        score,
        SelectedStream {
            url: url.to_string(),
            kind: PreviewStreamKind::Progressive,
            format_id: Some(fmt.format_id.clone()),
            ext: Some(ext),
            mime_type: Some(mime_type.to_string()),
            width: fmt.width,
            height: fmt.height,
            vcodec: fmt.vcodec.clone(),
            acodec: fmt.acodec.clone(),
            protocol: fmt.protocol.clone(),
        },
    ))
}

fn evaluate_hls_video_format(fmt: &FormatOption, url: &str) -> Option<(u64, SelectedStream)> {
    if !is_hls_format(fmt.protocol.as_deref(), url) {
        return None;
    }
    if !format_has_video(fmt) || !format_has_audio(fmt) {
        return None;
    }
    let vcodec_rank = html5_video_codec_rank(fmt.vcodec.as_deref())?;
    if !is_html5_audio_codec_compatible(fmt.acodec.as_deref()) {
        return None;
    }

    let height_score = height_preference_score(fmt.height);
    let tbr = fmt.tbr.unwrap_or(0.0).clamp(0.0, 100_000.0).round() as u64;
    let score = vcodec_rank * 10_000_000 + height_score * 1_000 + tbr;

    Some((
        score,
        SelectedStream {
            url: url.to_string(),
            kind: PreviewStreamKind::Hls,
            format_id: Some(fmt.format_id.clone()),
            ext: if fmt.ext.trim().is_empty() {
                Some("m3u8".to_string())
            } else {
                Some(fmt.ext.trim().to_ascii_lowercase())
            },
            mime_type: Some("application/vnd.apple.mpegurl".to_string()),
            width: fmt.width,
            height: fmt.height,
            vcodec: fmt.vcodec.clone(),
            acodec: fmt.acodec.clone(),
            protocol: fmt.protocol.clone().or_else(|| Some("m3u8".to_string())),
        },
    ))
}

fn evaluate_audio_only_format(fmt: &FormatOption, url: &str) -> Option<(u64, SelectedStream)> {
    if is_unsupported_html5_protocol(fmt.protocol.as_deref())
        || is_hls_format(fmt.protocol.as_deref(), url)
    {
        return None;
    }
    if !is_html5_audio_codec_compatible(fmt.acodec.as_deref()) {
        return None;
    }

    let ext = fmt.ext.trim().to_ascii_lowercase();
    let (rank, mime_type) = match ext.as_str() {
        "m4a" | "mp4" => (4u64, "audio/mp4"),
        "mp3" => (3u64, "audio/mpeg"),
        "webm" => (2u64, "audio/webm"),
        "ogg" | "opus" => (2u64, "audio/ogg"),
        "wav" => (1u64, "audio/wav"),
        _ => return None,
    };

    let abr = fmt
        .abr
        .or(fmt.tbr)
        .unwrap_or(0.0)
        .clamp(0.0, 100_000.0)
        .round() as u64;
    let score = rank * 1_000_000 + abr;

    Some((
        score,
        SelectedStream {
            url: url.to_string(),
            kind: PreviewStreamKind::AudioOnly,
            format_id: Some(fmt.format_id.clone()),
            ext: Some(ext),
            mime_type: Some(mime_type.to_string()),
            width: None,
            height: None,
            vcodec: fmt.vcodec.clone(),
            acodec: fmt.acodec.clone(),
            protocol: fmt.protocol.clone(),
        },
    ))
}

fn evaluate_top_level_stream_url(info: &VideoInfo, url: &str) -> Option<SelectedStream> {
    let ext = info
        .ext
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .or_else(|| url_path_extension(url))
        .unwrap_or_default();

    if is_hls_format(None, url) {
        return Some(SelectedStream {
            url: url.to_string(),
            kind: PreviewStreamKind::Hls,
            format_id: None,
            ext: Some("m3u8".to_string()),
            mime_type: Some("application/vnd.apple.mpegurl".to_string()),
            width: None,
            height: None,
            vcodec: None,
            acodec: None,
            protocol: Some("m3u8".to_string()),
        });
    }

    let (kind, mime_type) = match ext.as_str() {
        "mp4" | "m4v" => (PreviewStreamKind::Progressive, "video/mp4"),
        "webm" => (PreviewStreamKind::Progressive, "video/webm"),
        "ogv" => (PreviewStreamKind::Progressive, "video/ogg"),
        "m4a" => (PreviewStreamKind::AudioOnly, "audio/mp4"),
        "mp3" => (PreviewStreamKind::AudioOnly, "audio/mpeg"),
        "ogg" | "opus" => (PreviewStreamKind::AudioOnly, "audio/ogg"),
        "wav" => (PreviewStreamKind::AudioOnly, "audio/wav"),
        _ => return None,
    };

    Some(SelectedStream {
        url: url.to_string(),
        kind,
        format_id: None,
        ext: Some(ext),
        mime_type: Some(mime_type.to_string()),
        width: None,
        height: None,
        vcodec: None,
        acodec: None,
        protocol: Some("https".to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn base_video(formats: Vec<FormatOption>) -> VideoInfo {
        VideoInfo {
            id: "vid1".into(),
            title: "Sample Video".into(),
            webpage_url: "https://example.com/watch?v=vid1".into(),
            uploader: Some("Channel".into()),
            channel: Some("Channel".into()),
            duration: Some(120.0),
            view_count: Some(1000),
            upload_date: Some("20260701".into()),
            description: None,
            thumbnail: Some("https://example.com/thumb.jpg".into()),
            ext: Some("mp4".into()),
            stream_url: None,
            filesize: None,
            filesize_approx: None,
            is_playlist: false,
            playlist_count: None,
            formats,
            entries: vec![],
        }
    }

    fn make_fmt(
        id: &str,
        ext: &str,
        height: Option<u32>,
        vcodec: Option<&str>,
        acodec: Option<&str>,
        protocol: Option<&str>,
        url: &str,
    ) -> FormatOption {
        FormatOption {
            format_id: id.into(),
            ext: ext.into(),
            format_note: height.map(|h| format!("{h}p")),
            resolution: height.map(|h| format!("{}x{h}", h * 16 / 9)),
            width: height.map(|h| h * 16 / 9),
            height,
            fps: Some(30.0),
            vcodec: vcodec.map(ToString::to_string),
            acodec: acodec.map(ToString::to_string),
            protocol: protocol.map(ToString::to_string),
            url: Some(url.into()),
            filesize: None,
            filesize_approx: None,
            tbr: height.map(|h| f64::from(h) * 2.0),
            abr: Some(128.0),
            vbr: height.map(|h| f64::from(h) * 1.8),
        }
    }

    #[test]
    fn prefers_highest_hd_progressive_h264_mp4_over_360p_webm_and_hls() {
        let info = base_video(vec![
            make_fmt(
                "sb0",
                "mhtml",
                Some(90),
                Some("none"),
                Some("none"),
                Some("mhtml"),
                "https://cdn.example/sb.mhtml",
            ),
            make_fmt(
                "18",
                "mp4",
                Some(360),
                Some("avc1.42001E"),
                Some("mp4a.40.2"),
                Some("https"),
                "https://cdn.example/360.mp4",
            ),
            make_fmt(
                "22",
                "mp4",
                Some(720),
                Some("avc1.64001F"),
                Some("mp4a.40.2"),
                Some("https"),
                "https://cdn.example/720.mp4",
            ),
            make_fmt(
                "43",
                "webm",
                Some(720),
                Some("vp9"),
                Some("opus"),
                Some("https"),
                "https://cdn.example/720.webm",
            ),
            make_fmt(
                "96",
                "mp4",
                Some(1080),
                Some("avc1.640028"),
                Some("mp4a.40.2"),
                Some("m3u8_native"),
                "https://cdn.example/1080.m3u8",
            ),
            make_fmt(
                "137",
                "mp4",
                Some(1080),
                Some("avc1.640028"),
                Some("none"),
                Some("https"),
                "https://cdn.example/1080_video_only.mp4",
            ),
        ]);

        let res = resolve_html5_preview(&info, &CookieSource::None);
        assert!(res.html5_compatible);
        assert!(!res.recommend_ffplay);
        assert!(res.warning_code.is_none());
        let selected = res.preview_stream.expect("progressive stream selected");
        assert_eq!(selected.kind, PreviewStreamKind::Progressive);
        assert_eq!(selected.format_id.as_deref(), Some("22"));
        assert_eq!(selected.url, "https://cdn.example/720.mp4");
        assert_eq!(selected.mime_type.as_deref(), Some("video/mp4"));
    }

    #[test]
    fn falls_back_to_hls_when_no_progressive_muxed_stream_exists() {
        let info = base_video(vec![
            make_fmt(
                "248",
                "webm",
                Some(1080),
                Some("vp9"),
                Some("none"),
                Some("https"),
                "https://cdn.example/video_only.webm",
            ),
            make_fmt(
                "95",
                "mp4",
                Some(720),
                Some("avc1.64001F"),
                Some("mp4a.40.2"),
                Some("m3u8_native"),
                "https://cdn.example/master_720.m3u8",
            ),
        ]);

        let res = resolve_html5_preview(&info, &CookieSource::None);
        assert!(res.html5_compatible);
        assert_eq!(res.warning_code.as_deref(), Some("HLS_PREVIEW_STREAM"));
        let selected = res.preview_stream.expect("hls selected");
        assert_eq!(selected.kind, PreviewStreamKind::Hls);
        assert_eq!(selected.url, "https://cdn.example/master_720.m3u8");
        assert_eq!(
            selected.mime_type.as_deref(),
            Some("application/vnd.apple.mpegurl")
        );
    }

    #[test]
    fn reports_clear_warning_and_recommends_ffplay_for_split_dash_or_av1_hevc_only() {
        // 1. Split video-only + audio-only DASH streams -> incompatible with embedded <video>
        let split_info = base_video(vec![
            make_fmt(
                "137",
                "mp4",
                Some(1080),
                Some("avc1.640028"),
                Some("none"),
                Some("https"),
                "https://cdn.example/1080_v.mp4",
            ),
            make_fmt(
                "140",
                "m4a",
                None,
                Some("none"),
                Some("mp4a.40.2"),
                Some("https"),
                "https://cdn.example/audio.m4a",
            ),
        ]);

        let split_res = resolve_html5_preview(&split_info, &CookieSource::None);
        assert!(!split_res.html5_compatible);
        assert!(split_res.preview_stream.is_none());
        assert!(split_res.recommend_ffplay);
        assert_eq!(
            split_res.warning_code.as_deref(),
            Some("SPLIT_STREAMS_ONLY")
        );
        assert!(
            split_res
                .warning_message
                .as_deref()
                .is_some_and(|m| m.contains("ffplay"))
        );
        assert_eq!(
            split_res.ffplay_stream_url.as_deref(),
            Some("https://cdn.example/1080_v.mp4")
        );
        assert_eq!(
            split_res.ffplay_audio_url.as_deref(),
            Some("https://cdn.example/audio.m4a")
        );

        // 2. AV1 / HEVC / MKV only -> incompatible with guaranteed HTML5, recommends ffplay
        let codec_info = base_video(vec![
            make_fmt(
                "401",
                "mp4",
                Some(2160),
                Some("av01.0.12M.08"),
                Some("mp4a.40.2"),
                Some("https"),
                "https://cdn.example/4k_av1.mp4",
            ),
            make_fmt(
                "500",
                "mkv",
                Some(1080),
                Some("hev1.1.6.L120"),
                Some("ac-3"),
                Some("https"),
                "https://cdn.example/hevc.mkv",
            ),
        ]);

        let codec_res = resolve_html5_preview(&codec_info, &CookieSource::None);
        assert!(!codec_res.html5_compatible);
        assert!(codec_res.preview_stream.is_none());
        assert!(codec_res.recommend_ffplay);
        assert_eq!(
            codec_res.warning_code.as_deref(),
            Some("UNSUPPORTED_HTML5_STREAM")
        );
        assert_eq!(
            codec_res.ffplay_stream_url.as_deref(),
            Some("https://cdn.example/4k_av1.mp4")
        );
        assert!(codec_res.ffplay_audio_url.is_none());
    }

    #[test]
    fn warns_for_authenticated_cookie_streams_and_handles_audio_only_and_playlists() {
        let info = base_video(vec![make_fmt(
            "18",
            "mp4",
            Some(360),
            Some("avc1.42001E"),
            Some("mp4a.40.2"),
            Some("https"),
            "https://cdn.example/auth.mp4",
        )]);
        let auth_res = resolve_html5_preview(
            &info,
            &CookieSource::Browser {
                browser: "chrome".into(),
                profile: None,
            },
        );
        assert!(auth_res.html5_compatible);
        assert!(auth_res.recommend_ffplay);
        assert_eq!(
            auth_res.warning_code.as_deref(),
            Some("AUTHENTICATED_STREAM_MAY_REQUIRE_FFPLAY")
        );

        // Audio-only track (e.g. SoundCloud)
        let audio_info = base_video(vec![make_fmt(
            "mp3_128",
            "mp3",
            None,
            Some("none"),
            Some("mp3"),
            Some("https"),
            "https://cdn.example/track.mp3",
        )]);
        let audio_res = resolve_html5_preview(&audio_info, &CookieSource::None);
        assert!(audio_res.html5_compatible);
        assert_eq!(
            audio_res.preview_stream.expect("audio stream").kind,
            PreviewStreamKind::AudioOnly
        );

        // Playlist cannot be directly played
        let mut pl = base_video(vec![]);
        pl.is_playlist = true;
        let pl_res = resolve_html5_preview(&pl, &CookieSource::None);
        assert!(!pl_res.html5_compatible);
        assert_eq!(
            pl_res.warning_code.as_deref(),
            Some("PLAYLIST_NOT_PLAYABLE")
        );
    }

    #[test]
    fn top_level_stream_url_fallback_supports_mp4_and_hls_when_formats_empty() {
        let mut mp4_info = base_video(vec![]);
        mp4_info.ext = Some("mp4".into());
        mp4_info.stream_url = Some("https://cdn.example/direct.mp4".into());
        let mp4_res = resolve_html5_preview(&mp4_info, &CookieSource::None);
        assert!(mp4_res.html5_compatible);
        assert_eq!(
            mp4_res.preview_stream.as_ref().expect("mp4 stream").kind,
            PreviewStreamKind::Progressive
        );
        assert_eq!(
            mp4_res.ffplay_stream_url.as_deref(),
            Some("https://cdn.example/direct.mp4")
        );

        let mut hls_info = base_video(vec![]);
        hls_info.ext = None;
        hls_info.stream_url = Some("https://cdn.example/live/index.m3u8?token=abc".into());
        let hls_res = resolve_html5_preview(&hls_info, &CookieSource::None);
        assert!(hls_res.html5_compatible);
        assert_eq!(
            hls_res.preview_stream.as_ref().expect("hls stream").kind,
            PreviewStreamKind::Hls
        );
        assert_eq!(hls_res.warning_code.as_deref(), Some("HLS_PREVIEW_STREAM"));
    }

    #[test]
    fn build_ffplay_spec_validates_inputs_and_avoids_option_injection() {
        let ffplay = PathBuf::from("ffplay.exe");
        let spec = build_ffplay_spec(
            &ffplay,
            "https://cdn.example/video.mp4",
            Some("My\nVideo\tTitle"),
        )
        .expect("valid spec");

        assert_eq!(spec.program, ffplay);
        assert!(spec.no_window);
        assert_eq!(
            spec.args,
            vec![
                "-window_title",
                "My Video Title",
                "-autoexit",
                "-loglevel",
                "warning",
                "-reconnect",
                "1",
                "-reconnect_streamed",
                "1",
                "-reconnect_on_network_error",
                "1",
                "-reconnect_delay_max",
                "2",
                "-i",
                "https://cdn.example/video.mp4",
            ]
        );

        let dir = tempdir().expect("tempdir");
        let local_clip = dir.path().join("local.mp4");
        fs::write(&local_clip, b"mp4").expect("write clip");
        let local_spec = build_ffplay_spec(&ffplay, &local_clip.to_string_lossy(), Some("Local"))
            .expect("valid local spec");
        assert!(
            !local_spec.args.iter().any(|a| a == "-reconnect"),
            "local files must not receive HTTP reconnect flags"
        );

        for bad in [
            "",
            "   ",
            "-fs",
            "--help",
            "https://cdn.example/a\nb",
            "ftp://x/a.mp4",
        ] {
            let err =
                build_ffplay_spec(&ffplay, bad, None).expect_err(&format!("must reject '{bad}'"));
            assert_eq!(err.code(), "VALIDATION_ERROR");
        }
    }

    #[tokio::test]
    async fn launch_ffplay_spawns_stub_without_shell_for_url_and_local_file() {
        let dir = tempdir().expect("tempdir");
        let marker = dir.path().join("ffplay_args.txt");
        let media = dir.path().join("clip.mp4");
        fs::write(&media, b"fake-mp4").expect("write clip");

        #[cfg(windows)]
        let stub = {
            let p = dir.path().join("stub_ffplay.cmd");
            fs::write(
                &p,
                format!("@echo off\r\necho %* > \"{}\"\r\n", marker.display()),
            )
            .expect("write stub");
            p
        };
        #[cfg(unix)]
        let stub = {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.path().join("stub_ffplay.sh");
            fs::write(
                &p,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\n",
                    marker.display()
                ),
            )
            .expect("write stub");
            let mut perms = fs::metadata(&p).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).expect("chmod");
            p
        };

        let launched = launch_ffplay(&stub, &media.to_string_lossy(), Some("Clip Title"))
            .expect("launch local clip");
        assert!(launched.pid.is_some_and(|p| p > 0));
        assert_eq!(launched.window_title, "Clip Title");

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if marker.is_file() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let logged = fs::read_to_string(&marker).expect("read marker");
        assert!(logged.contains("-window_title"));
        assert!(logged.contains("Clip Title"));
        assert!(logged.contains("-autoexit"));
    }

    #[test]
    fn top_level_stream_url_does_not_bypass_split_dash_or_av1_rejection_when_formats_present() {
        let mut split_info = base_video(vec![
            make_fmt(
                "137",
                "mp4",
                Some(1080),
                Some("avc1.640028"),
                Some("none"),
                Some("https"),
                "https://cdn.example/1080_v.mp4",
            ),
            make_fmt(
                "140",
                "m4a",
                None,
                Some("none"),
                Some("mp4a.40.2"),
                Some("https"),
                "https://cdn.example/audio.m4a",
            ),
        ]);
        split_info.ext = Some("mp4".into());
        split_info.stream_url = Some("https://cdn.example/1080_v.mp4".into());

        let split_res = resolve_html5_preview(&split_info, &CookieSource::None);
        assert!(!split_res.html5_compatible);
        assert!(split_res.preview_stream.is_none());
        assert!(split_res.recommend_ffplay);
        assert_eq!(
            split_res.warning_code.as_deref(),
            Some("SPLIT_STREAMS_ONLY")
        );

        let mut av1_info = base_video(vec![make_fmt(
            "401",
            "mp4",
            Some(2160),
            Some("av01.0.12M.08"),
            Some("mp4a.40.2"),
            Some("https"),
            "https://cdn.example/4k_av1.mp4",
        )]);
        av1_info.ext = Some("mp4".into());
        av1_info.stream_url = Some("https://cdn.example/4k_av1.mp4".into());

        let av1_res = resolve_html5_preview(&av1_info, &CookieSource::None);
        assert!(!av1_res.html5_compatible);
        assert!(av1_res.preview_stream.is_none());
        assert!(av1_res.recommend_ffplay);
        assert_eq!(
            av1_res.warning_code.as_deref(),
            Some("UNSUPPORTED_HTML5_STREAM")
        );

        // Also ensure ffplay stream selector prefers direct HTTPS/HLS over http_dash_segments.
        let dash_info = base_video(vec![
            make_fmt(
                "dash_1080",
                "mp4",
                Some(1080),
                Some("avc1.640028"),
                Some("mp4a.40.2"),
                Some("http_dash_segments"),
                "https://cdn.example/dash_manifest.mpd",
            ),
            make_fmt(
                "https_720",
                "mp4",
                Some(720),
                Some("avc1.64001F"),
                Some("mp4a.40.2"),
                Some("https"),
                "https://cdn.example/direct_720.mp4",
            ),
        ]);
        assert_eq!(
            select_best_ffplay_stream_url(&dash_info).as_deref(),
            Some("https://cdn.example/direct_720.mp4")
        );
    }

    #[test]
    fn split_dash_selector_prefers_non_drc_audio_and_builds_matroska_copy_specs() {
        let mut drc_audio = make_fmt(
            "140-drc",
            "m4a",
            None,
            Some("none"),
            Some("mp4a.40.2"),
            Some("https"),
            "https://cdn.example/audio_drc.m4a",
        );
        drc_audio.abr = Some(130.0);

        let mut std_audio = make_fmt(
            "140",
            "m4a",
            None,
            Some("none"),
            Some("mp4a.40.2"),
            Some("https"),
            "https://cdn.example/audio_std.m4a",
        );
        std_audio.abr = Some(130.0);

        let info = base_video(vec![
            make_fmt(
                "399",
                "mp4",
                Some(1080),
                Some("av01.0.08M.08"),
                Some("none"),
                Some("https"),
                "https://cdn.example/1080_av1.mp4",
            ),
            std_audio,
            drc_audio,
        ]);

        let (v, a) = select_best_ffplay_streams(&info);
        assert_eq!(v.as_deref(), Some("https://cdn.example/1080_av1.mp4"));
        assert_eq!(a.as_deref(), Some("https://cdn.example/audio_std.m4a"));

        let (ffmpeg_spec, ffplay_spec) = build_ffplay_split_specs(
            &PathBuf::from("ffplay.exe"),
            &PathBuf::from("ffmpeg.exe"),
            v.as_deref().unwrap(),
            a.as_deref().unwrap(),
            Some("4K\nSplit Title"),
        )
        .expect("build split specs");

        assert_eq!(ffmpeg_spec.program, PathBuf::from("ffmpeg.exe"));
        assert!(ffmpeg_spec.args.windows(2).any(|w| w == ["-c", "copy"]));
        assert!(ffmpeg_spec.args.windows(2).any(|w| w == ["-f", "matroska"]));
        assert!(ffmpeg_spec.args.windows(2).any(|w| w == ["-map", "0:v:0"]));
        assert!(ffmpeg_spec.args.windows(2).any(|w| w == ["-map", "1:a:0"]));
        assert_eq!(ffmpeg_spec.args.last().map(String::as_str), Some("pipe:1"));

        assert_eq!(ffplay_spec.program, PathBuf::from("ffplay.exe"));
        assert_eq!(
            ffplay_spec.args,
            vec![
                "-window_title",
                "4K Split Title",
                "-autoexit",
                "-loglevel",
                "warning",
                "-i",
                "pipe:0",
            ]
        );

        // Must reject option injection on audio target as well
        let bad = build_ffplay_split_specs(
            &PathBuf::from("ffplay.exe"),
            &PathBuf::from("ffmpeg.exe"),
            "https://cdn.example/v.mp4",
            "-malicious",
            None,
        )
        .expect_err("must reject leading dash audio target");
        assert_eq!(bad.code(), "VALIDATION_ERROR");
    }
}
