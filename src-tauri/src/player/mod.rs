use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::process::{ProcessSpec, spawn_detached, spawn_detached_piped};
use crate::ytdlp::args::{validate_media_url, validate_proxy_url};
use crate::ytdlp::canonical_http_header;
use crate::ytdlp::models::{CookieSource, FormatOption, VideoInfo};

const DEFAULT_PLAYER_WINDOW_TITLE: &str = "RPM's Media Tool Player";
const MAX_WINDOW_TITLE_CHARS: usize = 120;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FfplayHttpHeaders {
    pub user_agent: Option<String>,
    pub referer: Option<String>,
    pub cookie: Option<String>,
}

impl FfplayHttpHeaders {
    pub fn is_empty(&self) -> bool {
        self.user_agent.is_none() && self.referer.is_none() && self.cookie.is_none()
    }

    fn checked_value(raw: &str) -> AppResult<Option<String>> {
        if raw.chars().any(char::is_control) {
            return Err(AppError::Validation(
                "HTTP header contains control characters".into(),
            ));
        }
        let value = raw.trim();
        Ok((!value.is_empty()).then(|| value.to_owned()))
    }

    fn insert(&mut self, key: &str, value: &str) -> AppResult<()> {
        let field = match canonical_http_header(key) {
            Some("User-Agent") => &mut self.user_agent,
            Some("Referer") => &mut self.referer,
            Some("Cookie") => &mut self.cookie,
            _ => return Ok(()),
        };
        if let Some(clean) = Self::checked_value(value)? {
            *field = Some(clean);
        }
        Ok(())
    }

    pub fn from_map(raw: &BTreeMap<String, String>) -> AppResult<Self> {
        let mut headers = Self::default();
        for (key, value) in raw {
            headers.insert(key, value)?;
        }
        Ok(headers)
    }

    pub fn from_map_sanitized(raw: &BTreeMap<String, String>) -> Self {
        let mut headers = Self::default();
        for (key, value) in raw {
            let _ = headers.insert(key, value);
        }
        headers
    }

    pub fn validate(&self) -> AppResult<Self> {
        let clean =
            |value: &Option<String>| Self::checked_value(value.as_deref().unwrap_or_default());
        Ok(Self {
            user_agent: clean(&self.user_agent)?,
            referer: clean(&self.referer)?,
            cookie: clean(&self.cookie)?,
        })
    }

    pub fn merged(&self, overlay: &Self) -> Self {
        Self {
            user_agent: overlay
                .user_agent
                .as_ref()
                .or(self.user_agent.as_ref())
                .cloned(),
            referer: overlay.referer.as_ref().or(self.referer.as_ref()).cloned(),
            cookie: overlay.cookie.as_ref().or(self.cookie.as_ref()).cloned(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedFfplayStreams {
    pub video_url: Option<String>,
    pub video_headers: FfplayHttpHeaders,
    pub audio_url: Option<String>,
    pub audio_headers: FfplayHttpHeaders,
    /// Seekable alternative to the selected pair when FFmpeg is unavailable.
    pub muxed_fallback: Option<(String, FfplayHttpHeaders)>,
}

impl ResolvedFfplayStreams {
    pub(crate) fn use_muxed_fallback(&mut self) {
        if let Some((url, headers)) = self.muxed_fallback.take() {
            self.video_url = Some(url);
            self.video_headers = headers;
            self.audio_url = None;
            self.audio_headers = FfplayHttpHeaders::default();
        }
    }
}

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
    /// Paired audio-only stream URL when `ffplay_stream_url` is a video-only track to remux with FFmpeg.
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
    resolve_html5_preview_with_headers(info, cookie_source, None).0
}

pub fn resolve_html5_preview_with_headers(
    info: &VideoInfo,
    cookie_source: &CookieSource,
    proxy_url: Option<&str>,
) -> (PlayerPreviewResolution, ResolvedFfplayStreams) {
    // The WebView would also fetch a remote thumbnail outside the proxy.
    let thumbnail = if proxy_url.is_some() {
        None
    } else {
        info.thumbnail.clone()
    };
    if info.is_playlist {
        let preview = PlayerPreviewResolution {
            title: info.title.clone(),
            webpage_url: info.webpage_url.clone(),
            thumbnail,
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
        return (preview, ResolvedFfplayStreams::default());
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

    let streams = select_best_ffplay_streams_with_headers(info);
    if proxy_url.is_some() {
        preview_stream = None;
    }
    let uses_cookies = !matches!(cookie_source, CookieSource::None);

    let (html5_compatible, recommend_ffplay, warning_code, warning_message) =
        match &preview_stream {
            None if proxy_url.is_some() && any_playable_format => (
                false,
                proxy_url.and_then(http_proxy_address).is_some() && streams.video_url.is_some(),
                Some("PROXY_PREVIEW_DISABLED".into()),
                Some("Embedded preview is off while a proxy is set, because it would connect without the proxy. ffplay works with http:// proxies.".into()),
            ),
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
                let recommend = streams.video_url.is_some();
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

    let preview = PlayerPreviewResolution {
        title: info.title.clone(),
        webpage_url: info.webpage_url.clone(),
        thumbnail,
        duration: info.duration,
        html5_compatible,
        preview_stream,
        ffplay_stream_url: streams.video_url.clone(),
        ffplay_audio_url: streams.audio_url.clone(),
        recommend_ffplay,
        warning_code,
        warning_message,
    };
    (preview, streams)
}

/// Selects the highest quality stream URL(s) suitable for external `ffplay` playback.
/// Prefer a seekable muxed stream unless a playable video and separate audio
/// provide at least 25% more vertical resolution. If muxed height is unknown,
/// keep the muxed stream. Without one, use the best available tracks.
pub fn select_best_ffplay_streams(info: &VideoInfo) -> (Option<String>, Option<String>) {
    let streams = select_best_ffplay_streams_with_headers(info);
    (streams.video_url, streams.audio_url)
}

/// Rank video by playability, height, direct HTTP over HLS, then bitrate.
/// Preserve each input's own headers, including the optional muxed fallback.
pub fn select_best_ffplay_streams_with_headers(info: &VideoInfo) -> ResolvedFfplayStreams {
    if info.is_playlist {
        return ResolvedFfplayStreams::default();
    }

    type VideoRank = (bool, u64, bool, u64);
    let mut best_muxed: Option<(VideoRank, String, &FormatOption)> = None;
    let mut best_video_only: Option<(VideoRank, String, &FormatOption)> = None;
    let mut best_audio_only: Option<(u64, String, &FormatOption)> = None;
    let mut best_any: Option<(VideoRank, String, &FormatOption)> = None;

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
        let direct = proto_tier == 2 && !is_hls_format(fmt.protocol.as_deref(), &url);
        let score = (proto_tier > 0, height, direct, tbr);

        let has_video = format_has_video(fmt);
        let has_audio = format_has_audio(fmt);
        if has_video && has_audio {
            if best_muxed.as_ref().is_none_or(|(best, ..)| score >= *best) {
                best_muxed = Some((score, url.clone(), fmt));
            }
        } else if has_video && !has_audio {
            if best_video_only
                .as_ref()
                .is_none_or(|(best, ..)| score >= *best)
            {
                best_video_only = Some((score, url.clone(), fmt));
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
                .is_none_or(|(best, ..)| audio_score >= *best)
            {
                best_audio_only = Some((audio_score, url.clone(), fmt));
            }
        }

        if best_any.as_ref().is_none_or(|(best, ..)| score >= *best) {
            best_any = Some((score, url, fmt));
        }
    }

    let base = FfplayHttpHeaders::from_map_sanitized(&info.http_headers);
    let effective =
        |fmt: &FormatOption| base.merged(&FfplayHttpHeaders::from_map_sanitized(&fmt.http_headers));
    let mut streams = ResolvedFfplayStreams::default();
    if let Some(((_, muxed_height, ..), url, fmt)) = best_muxed {
        let prefer_pair = muxed_height > 0
            && best_audio_only.is_some()
            && matches!(&best_video_only, Some(((true, height, ..), ..)) if height * 4 >= muxed_height * 5);
        if !prefer_pair {
            streams.video_url = Some(url);
            streams.video_headers = effective(fmt);
            return streams;
        }
        streams.muxed_fallback = Some((url, effective(fmt)));
    }
    if let Some((_, url, fmt)) = best_video_only {
        streams.video_url = Some(url);
        streams.video_headers = effective(fmt);
        if let Some((_, audio, audio_fmt)) = best_audio_only {
            streams.audio_url = Some(audio);
            streams.audio_headers = effective(audio_fmt);
        }
    } else if let Some(url) = valid_format_url(info.stream_url.as_deref()) {
        streams.video_url = Some(url);
        streams.video_headers = base;
    } else if let Some((url, fmt)) = best_audio_only
        .map(|(_, url, fmt)| (url, fmt))
        .or_else(|| best_any.map(|(_, url, fmt)| (url, fmt)))
    {
        streams.video_url = Some(url);
        streams.video_headers = effective(fmt);
    }
    streams
}

/// Selects the highest quality primary stream URL suitable for external `ffplay` playback.
pub fn select_best_ffplay_stream_url(info: &VideoInfo) -> Option<String> {
    select_best_ffplay_streams(info).0
}

pub(crate) fn is_http_target(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn push_http_input_args(args: &mut Vec<String>) {
    args.extend([
        "-reconnect".to_string(),
        "1".to_string(),
        "-reconnect_streamed".to_string(),
        "1".to_string(),
        "-reconnect_on_network_error".to_string(),
        "1".to_string(),
        "-reconnect_delay_max".to_string(),
        "2".to_string(),
        // Some FFmpeg builds seek by downloading everything in between. This makes them reconnect.
        "-short_seek_size".to_string(),
        "1".to_string(),
    ]);
}

fn push_http_header_args(args: &mut Vec<String>, headers: &FfplayHttpHeaders) {
    if let Some(ua) = &headers.user_agent {
        args.extend(["-user_agent".into(), ua.clone()]);
    }
    let mut header_block = String::new();
    if let Some(cookie) = &headers.cookie {
        header_block.push_str(&format!("Cookie: {cookie}\r\n"));
    }
    if let Some(referer) = &headers.referer {
        header_block.push_str(&format!("Referer: {referer}\r\n"));
    }
    if !header_block.is_empty() {
        args.extend(["-headers".into(), header_block]);
    }
}

pub(crate) fn validate_start_seconds(start: Option<f64>) -> AppResult<()> {
    if start.is_some_and(|s| !(0.0..=604_800.0).contains(&s)) {
        return Err(AppError::Validation(
            "Start time must be between 0 and 604800 seconds".into(),
        ));
    }
    Ok(())
}

fn http_proxy_address(proxy: &str) -> Option<&str> {
    let (scheme, address) = proxy.split_once("://")?;
    scheme.eq_ignore_ascii_case("http").then_some(address)
}

pub(crate) fn validate_ffplay_proxy(proxy_url: Option<&str>) -> AppResult<Option<String>> {
    let Some(proxy) = proxy_url.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    let Some(address) = http_proxy_address(proxy) else {
        return Err(AppError::Validation(
            "ffplay supports only http:// proxies for remote playback".into(),
        ));
    };
    // FFmpeg expects a lowercase scheme. Preserve the authority and credentials verbatim.
    validate_proxy_url(Some(&format!("http://{address}")))
}

fn push_input_args(
    args: &mut Vec<String>,
    target: String,
    headers: Option<&FfplayHttpHeaders>,
    start_seconds: Option<f64>,
    proxy_url: Option<&str>,
) -> AppResult<()> {
    let validated = headers.map(FfplayHttpHeaders::validate).transpose()?;
    if is_http_target(&target) {
        if let Some(proxy) = validate_ffplay_proxy(proxy_url)? {
            args.extend(["-http_proxy".into(), proxy]);
        }
        push_http_input_args(args);
        if let Some(headers) = validated {
            push_http_header_args(args, &headers);
        }
    }
    validate_start_seconds(start_seconds)?;
    if let Some(s) = start_seconds.filter(|&s| s > 0.0) {
        let value = format!("{s:.3}");
        args.extend([
            "-ss".into(),
            value.trim_end_matches('0').trim_end_matches('.').into(),
        ]);
    }
    args.extend(["-i".into(), target]);
    Ok(())
}

fn redact_sensitive_ffplay_args(args: &[String]) -> Vec<String> {
    let mut redacted = args.to_vec();
    for (flag, value) in args.iter().zip(redacted.iter_mut().skip(1)) {
        if flag == "-http_proxy" {
            *value = "<redacted>".into();
        } else if flag == "-headers" {
            *value = value
                .split("\r\n")
                .map(|line| {
                    if line
                        .split_once(':')
                        .is_some_and(|(name, _)| name.eq_ignore_ascii_case("cookie"))
                    {
                        "Cookie: <redacted>"
                    } else {
                        line
                    }
                })
                .collect::<Vec<_>>()
                .join("\r\n");
        }
    }
    redacted
}

/// Builds a shell-free `ProcessSpec` to launch an external `ffplay` playback window.
/// Accepts either a validated `http://`/`https://` stream URL or an existing local file path.
pub fn build_ffplay_spec(
    ffplay_path: &Path,
    target: &str,
    window_title: Option<&str>,
    http_headers: Option<&FfplayHttpHeaders>,
    start_seconds: Option<f64>,
    proxy_url: Option<&str>,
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
    push_input_args(
        &mut args,
        validated_target,
        http_headers,
        start_seconds,
        proxy_url,
    )?;

    Ok(ProcessSpec::new(ffplay_path).args(args).no_window(true))
}

/// Builds a shell-free `(ffmpeg_producer, ffplay_consumer)` pipeline pair that remuxes a
/// separate video stream and audio stream via Matroska stream copy (`-c copy`) over an OS pipe
/// into external `ffplay`, without transcoding or temporary files.
#[allow(clippy::too_many_arguments)]
pub fn build_ffplay_split_specs(
    ffplay_path: &Path,
    ffmpeg_path: &Path,
    video_target: &str,
    audio_target: &str,
    window_title: Option<&str>,
    video_headers: Option<&FfplayHttpHeaders>,
    audio_headers: Option<&FfplayHttpHeaders>,
    start_seconds: Option<f64>,
    proxy_url: Option<&str>,
) -> AppResult<(ProcessSpec, ProcessSpec)> {
    let validated_video = validate_ffplay_target(video_target)?;
    let validated_audio = validate_ffplay_target(audio_target)?;
    let sanitized_title = sanitize_window_title(window_title);

    let mut ffmpeg_args = vec!["-v".to_string(), "error".to_string()];
    push_input_args(
        &mut ffmpeg_args,
        validated_video,
        video_headers,
        start_seconds,
        proxy_url,
    )?;
    push_input_args(
        &mut ffmpeg_args,
        validated_audio,
        audio_headers,
        start_seconds,
        proxy_url,
    )?;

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
    http_headers: Option<&FfplayHttpHeaders>,
    start_seconds: Option<f64>,
    proxy_url: Option<&str>,
) -> AppResult<FfplayLaunchResult> {
    let validated_target = validate_ffplay_target(target)?;
    let sanitized_title = sanitize_window_title(window_title);
    let spec = build_ffplay_spec(
        ffplay_path,
        &validated_target,
        Some(&sanitized_title),
        http_headers,
        start_seconds,
        proxy_url,
    )?;
    let pid = spawn_detached(&spec)?;

    Ok(FfplayLaunchResult {
        pid,
        program: spec.program.to_string_lossy().into_owned(),
        args: redact_sensitive_ffplay_args(&spec.args),
        target: validated_target,
        audio_target: None,
        split_muxed: false,
        window_title: sanitized_title,
    })
}

/// Spawns a live shell-free `ffmpeg | ffplay` Matroska copy pipeline for split-DASH video + audio
/// playback. Closing `ffplay` immediately terminates and reaps the `ffmpeg` muxer process.
#[allow(clippy::too_many_arguments)]
pub fn launch_ffplay_split(
    ffplay_path: &Path,
    ffmpeg_path: &Path,
    video_target: &str,
    audio_target: &str,
    window_title: Option<&str>,
    video_headers: Option<&FfplayHttpHeaders>,
    audio_headers: Option<&FfplayHttpHeaders>,
    start_seconds: Option<f64>,
    proxy_url: Option<&str>,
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
        video_headers,
        audio_headers,
        start_seconds,
        proxy_url,
    )?;
    let pid = spawn_detached_piped(&ffmpeg_spec, &ffplay_spec)?;

    Ok(FfplayLaunchResult {
        pid,
        program: ffplay_spec.program.to_string_lossy().into_owned(),
        args: redact_sensitive_ffplay_args(&ffplay_spec.args),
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
            chapters: Vec::new(),
            http_headers: BTreeMap::new(),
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
            available_subtitles: vec![],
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
            language: None,
            audio_channels: None,
            dynamic_range: None,
            http_headers: BTreeMap::new(),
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
    fn proxy_blocks_embedded_playback_and_preserves_non_playable_warnings() {
        let mut info = base_video(vec![]);
        let resolve = |info: &VideoInfo, proxy| {
            resolve_html5_preview_with_headers(info, &CookieSource::None, Some(proxy)).0
        };
        let http = "http://localhost:8080";
        assert_eq!(
            resolve(&info, http).warning_code.as_deref(),
            Some("NO_PLAYABLE_STREAM")
        );
        info.stream_url = Some("https://example.org/media.mp4".into());
        assert!(resolve_html5_preview(&info, &CookieSource::None).html5_compatible);
        for proxy in [http, "socks5://localhost:1080", "https://localhost:8080"] {
            let preview = resolve(&info, proxy);
            assert_eq!(
                preview.warning_code.as_deref(),
                Some("PROXY_PREVIEW_DISABLED")
            );
            assert!(preview.warning_message.is_some());
            assert!(!preview.html5_compatible);
            assert!(preview.preview_stream.is_none() && preview.thumbnail.is_none());
            assert_eq!(preview.recommend_ffplay, proxy == http);
        }
        info.is_playlist = true;
        assert_eq!(
            resolve(&info, http).warning_code.as_deref(),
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
    fn header_maps_and_specs_reject_control_characters_even_at_the_edges() {
        let path = Path::new("ffplay.exe");
        let url = "https://cdn.example/video";
        for invalid in [
            "\rvalue",
            "value\n",
            "bad\0value",
            "x\r\nOther: x",
            "a\u{85}b",
        ] {
            for key in ["CoOkie", "User-agent", "REFERER"] {
                let raw = BTreeMap::from([(key.to_string(), invalid.to_string())]);
                assert_eq!(
                    FfplayHttpHeaders::from_map(&raw).unwrap_err().code(),
                    "VALIDATION_ERROR"
                );
                assert!(FfplayHttpHeaders::from_map_sanitized(&raw).is_empty());
            }
            let bad = FfplayHttpHeaders {
                cookie: Some(invalid.into()),
                ..Default::default()
            };
            assert_eq!(
                build_ffplay_spec(path, url, None, Some(&bad), None, None)
                    .unwrap_err()
                    .code(),
                "VALIDATION_ERROR"
            );
            for (video, audio) in [(Some(&bad), None), (None, Some(&bad))] {
                assert_eq!(
                    build_ffplay_split_specs(path, path, url, url, None, video, audio, None, None)
                        .unwrap_err()
                        .code(),
                    "VALIDATION_ERROR"
                );
            }
        }
    }

    #[test]
    fn direct_http_input_has_one_header_block_and_only_ipc_args_are_redacted() {
        let headers = FfplayHttpHeaders::from_map(&BTreeMap::from([
            ("USER-agent".into(), " Test Agent ".into()),
            ("cookie".into(), " sid=secret ".into()),
            ("Referer".into(), " https://page.example/ ".into()),
            ("Authorization".into(), "ignored\n".into()),
            ("COOKIE".into(), " ".into()),
        ]))
        .unwrap();
        let path = Path::new("ffplay.exe");
        let url = "https://cdn.example/video";
        let spec = build_ffplay_spec(path, url, None, Some(&headers), None, None).unwrap();
        let redacted = redact_sensitive_ffplay_args(&spec.args);
        assert_eq!(
            &spec.args[spec.args.len() - 6..],
            [
                "-user_agent",
                "Test Agent",
                "-headers",
                "Cookie: sid=secret\r\nReferer: https://page.example/\r\n",
                "-i",
                url
            ]
        );
        assert!(!spec.args.iter().any(|arg| arg == "-cookies"));
        assert!(
            redacted
                .iter()
                .any(|arg| arg == "Cookie: <redacted>\r\nReferer: https://page.example/\r\n")
        );
        assert!(!redacted.join(" ").contains("secret"));

        let file = tempfile::NamedTempFile::new().unwrap();
        let local = file.path().to_string_lossy();
        let spec = build_ffplay_spec(path, &local, None, Some(&headers), None, None).unwrap();
        assert_eq!(
            spec.args,
            build_ffplay_spec(path, &local, None, None, None, None)
                .unwrap()
                .args
        );
        let (mixed, _) = build_ffplay_split_specs(
            path,
            path,
            &local,
            url,
            None,
            Some(&headers),
            Some(&headers),
            None,
            None,
        )
        .unwrap();
        assert_eq!(&mixed.args[..4], ["-v", "error", "-i", &local]);
        assert_eq!(
            mixed.args.iter().filter(|arg| *arg == "-headers").count(),
            1
        );
    }

    #[test]
    fn top_level_fallback_uses_base_headers_and_skips_invalid_values() {
        let mut info = base_video(vec![]);
        info.stream_url = Some("https://cdn.example/video.mp4".into());
        info.http_headers = BTreeMap::from([
            ("COOKIE".into(), " sid=base ".into()),
            ("Referer".into(), "invalid\r".into()),
        ]);
        let streams = select_best_ffplay_streams_with_headers(&info);
        assert_eq!(streams.video_url, info.stream_url);
        assert_eq!(streams.video_headers.cookie.as_deref(), Some("sid=base"));
        assert!(streams.video_headers.referer.is_none());
        assert!(streams.audio_headers.is_empty());
    }

    #[test]
    fn remote_player_inputs_reject_non_http_proxies_and_local_files_ignore_them() {
        let dir = tempdir().unwrap();
        let local = dir.path().join("local.mp4");
        fs::write(&local, b"clip").unwrap();
        let local = local.to_str().unwrap();
        let path = Path::new("ffplay.exe");
        let url = "https://cdn.example/video";
        for proxy in ["socks5://localhost:1080", "https://localhost:8080"] {
            let err = build_ffplay_spec(path, url, None, None, None, Some(proxy)).unwrap_err();
            assert!(matches!(err, AppError::Validation(msg) if msg.contains("only http://")));
            assert!(matches!(
                build_ffplay_split_specs(
                    path,
                    path,
                    local,
                    url,
                    None,
                    None,
                    None,
                    None,
                    Some(proxy)
                ),
                Err(AppError::Validation(_))
            ));
            let spec = build_ffplay_spec(path, local, None, None, None, Some(proxy)).unwrap();
            assert_eq!(
                spec.args,
                build_ffplay_spec(path, local, None, None, None, None)
                    .unwrap()
                    .args
            );
        }
    }

    #[test]
    fn seek_is_validated_and_applied_to_each_input_once() {
        let path = Path::new("stub");
        let video = "https://example.com/v.mp4";
        let audio = "https://example.com/a.m4a";
        let single = |s| build_ffplay_spec(path, video, None, None, s, None);
        let pair =
            |s| build_ffplay_split_specs(path, path, video, audio, None, None, None, s, None);
        for s in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 604800.001] {
            assert!(matches!(single(Some(s)), Err(AppError::Validation(_))));
            assert!(matches!(pair(Some(s)), Err(AppError::Validation(_))));
        }
        for s in [None, Some(0.0)] {
            let (mux, player) = pair(s).unwrap();
            for spec in [single(s).unwrap(), mux, player] {
                assert!(!spec.args.iter().any(|arg| arg == "-ss"));
            }
        }
        for (s, value) in [
            (12.5, "12.5"),
            (90.0, "90"),
            (1.2346, "1.235"),
            (604800.0, "604800"),
        ] {
            let (mux, player) = pair(Some(s)).unwrap();
            assert!(!player.args.iter().any(|arg| arg == "-ss"));
            for (spec, targets) in [
                (single(Some(s)).unwrap(), vec![video]),
                (mux, vec![video, audio]),
            ] {
                assert_eq!(
                    spec.args.iter().filter(|arg| *arg == "-ss").count(),
                    targets.len()
                );
                assert_eq!(
                    spec.args
                        .windows(4)
                        .filter(|w| w[..3] == ["-ss", value, "-i"])
                        .map(|w| w[3].as_str())
                        .collect::<Vec<_>>(),
                    targets
                );
            }
        }
    }

    #[test]
    fn build_ffplay_spec_validates_inputs_and_avoids_option_injection() {
        let ffplay = PathBuf::from("ffplay.exe");
        let spec = build_ffplay_spec(
            &ffplay,
            "https://cdn.example/video.mp4",
            Some("My\nVideo\tTitle"),
            None,
            None,
            None,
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
                "-short_seek_size",
                "1",
                "-i",
                "https://cdn.example/video.mp4",
            ]
        );

        let dir = tempdir().expect("tempdir");
        let local_clip = dir.path().join("local.mp4");
        fs::write(&local_clip, b"mp4").expect("write clip");
        let local_spec = build_ffplay_spec(
            &ffplay,
            &local_clip.to_string_lossy(),
            Some("Local"),
            None,
            None,
            None,
        )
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
            let err = build_ffplay_spec(&ffplay, bad, None, None, None, None)
                .expect_err(&format!("must reject '{bad}'"));
            assert_eq!(err.code(), "VALIDATION_ERROR");
        }
    }

    #[tokio::test]
    async fn launch_ffplay_spawns_stub_without_shell_for_url_and_local_file() {
        let dir = tempdir().expect("tempdir");
        let marker = dir.path().join("ffplay_args.txt");
        let media = dir.path().join("clip.mp4");
        fs::write(&media, b"fake-mp4").expect("write clip");

        let stub = crate::process::fixtures::media_stub(dir.path(), "player", &[&marker]);

        let launched = launch_ffplay(
            &stub,
            &media.to_string_lossy(),
            Some("Clip Title"),
            None,
            None,
            None,
        )
        .expect("launch local clip");
        assert!(launched.pid.is_some_and(|p| p > 0));
        assert_eq!(launched.window_title, "Clip Title");

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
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
    fn ffplay_selects_pairs_only_for_a_playable_resolution_gain() {
        let mut muxed = make_fmt(
            "m",
            "mp4",
            Some(360),
            Some("avc1"),
            Some("aac"),
            Some("https"),
            "https://cdn.example/m",
        );
        let mut video = make_fmt(
            "v",
            "mp4",
            Some(1080),
            Some("avc1"),
            Some("none"),
            Some("m3u8_native"),
            "https://cdn.example/v",
        );
        let mut audio = make_fmt(
            "a",
            "m4a",
            None,
            Some("none"),
            Some("aac"),
            Some("https"),
            "https://cdn.example/a",
        );
        for fmt in [&mut muxed, &mut video, &mut audio] {
            fmt.http_headers
                .insert("Cookie".into(), fmt.format_id.clone());
        }
        let mut info = base_video(vec![muxed, video, audio]);
        for height in [Some(360), Some(720), Some(864), Some(865), Some(1080), None] {
            info.formats[0].height = height;
            let (preview, mut streams) =
                resolve_html5_preview_with_headers(&info, &CookieSource::None, None);
            assert_eq!(preview.ffplay_stream_url, streams.video_url);
            assert_eq!(preview.ffplay_audio_url, streams.audio_url);
            if height.is_some_and(|h| h <= 864) {
                assert_eq!(streams.video_url, info.formats[1].url);
                assert_eq!(streams.audio_url, info.formats[2].url);
                assert_eq!(streams.video_headers.cookie.as_deref(), Some("v"));
                assert_eq!(streams.audio_headers.cookie.as_deref(), Some("a"));
                streams.use_muxed_fallback();
            }
            assert_eq!(streams.video_url, info.formats[0].url);
            assert_eq!(streams.video_headers.cookie.as_deref(), Some("m"));
            assert!(streams.audio_url.is_none() && streams.audio_headers.is_empty());
        }
        info.formats[0].height = Some(360);
        info.formats[1].protocol = Some("http_dash_segments".into());
        assert_eq!(
            select_best_ffplay_streams(&info),
            (info.formats[0].url.clone(), None)
        );
        info.formats[1].protocol = Some("m3u8".into());
        info.formats.pop();
        assert_eq!(
            select_best_ffplay_streams(&info),
            (info.formats[0].url.clone(), None)
        );
        info.formats[1].acodec = Some("aac".into());
        assert_eq!(
            select_best_ffplay_streams(&info),
            (info.formats[1].url.clone(), None)
        );
        info.formats[0].height = Some(1080);
        assert_eq!(
            select_best_ffplay_streams(&info),
            (info.formats[0].url.clone(), None)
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

        let mut info = base_video(vec![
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

        info.http_headers = BTreeMap::from([
            ("User-Agent".into(), "Base".into()),
            ("Cookie".into(), "sid=base".into()),
            ("Referer".into(), "https://page.example/".into()),
        ]);
        info.formats[0]
            .http_headers
            .insert("Cookie".into(), "sid=video".into());
        info.formats[1]
            .http_headers
            .insert("User-Agent".into(), "Audio".into());
        info.formats[2]
            .http_headers
            .insert("Cookie".into(), "sid=unused".into());
        let streams = select_best_ffplay_streams_with_headers(&info);
        let (v, a) = select_best_ffplay_streams(&info);
        assert_eq!(v.as_deref(), Some("https://cdn.example/1080_av1.mp4"));
        assert_eq!(a.as_deref(), Some("https://cdn.example/audio_std.m4a"));

        let (ffmpeg_spec, ffplay_spec) = build_ffplay_split_specs(
            &PathBuf::from("ffplay.exe"),
            &PathBuf::from("ffmpeg.exe"),
            v.as_deref().unwrap(),
            a.as_deref().unwrap(),
            Some("4K\nSplit Title"),
            Some(&streams.video_headers),
            Some(&streams.audio_headers),
            None,
            None,
        )
        .expect("build split specs");

        assert_eq!(ffmpeg_spec.program, PathBuf::from("ffmpeg.exe"));
        for (url, agent, block) in [
            (
                v.unwrap(),
                "Base",
                "Cookie: sid=video\r\nReferer: https://page.example/\r\n",
            ),
            (
                a.unwrap(),
                "Audio",
                "Cookie: sid=base\r\nReferer: https://page.example/\r\n",
            ),
        ] {
            assert!(
                ffmpeg_spec
                    .args
                    .windows(6)
                    .any(|w| w == ["-user_agent", agent, "-headers", block, "-i", &url])
            );
        }
        assert_eq!(
            ffmpeg_spec
                .args
                .iter()
                .filter(|arg| *arg == "-reconnect")
                .count(),
            2
        );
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
            None,
            None,
            None,
            None,
        )
        .expect_err("must reject leading dash audio target");
        assert_eq!(bad.code(), "VALIDATION_ERROR");
    }
}
