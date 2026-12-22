use super::{
    AppError, AppResult, ChapterInfo, HardwareEncoderInfo, MediaProbeInfo,
    validate_media_input_path,
};
use crate::process::{ProcessSpec, run_command_capture};
use serde_json::Value;
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
}

fn integer(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

fn tag_str<'a>(tags: &'a Value, key: &str) -> Option<&'a str> {
    tags.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .and_then(|(_, v)| v.as_str())
}

fn hms_duration(raw: &str) -> Option<f64> {
    let mut parts = raw.trim().split(':');
    let h = parts.next()?.parse::<u64>().ok()?;
    let m = parts.next()?.parse::<u64>().ok()?;
    let s = parts.next()?.parse::<f64>().ok()?;
    if parts.next().is_some() || m >= 60 || !(0.0..60.0).contains(&s) || !s.is_finite() {
        return None;
    }
    let total = (h as f64) * 3600.0 + (m as f64) * 60.0 + s;
    (total.is_finite() && total > 0.0).then_some(total)
}

fn stream_duration(stream: &Value) -> Option<f64> {
    number(&stream["duration"])
        .filter(|n| *n > 0.)
        .or_else(|| tag_str(&stream["tags"], "duration").and_then(hms_duration))
}

fn video_rotation(video: &Value) -> Option<u16> {
    let angle = video["side_data_list"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|entry| number(&entry["rotation"]))
        .or_else(|| {
            tag_str(&video["tags"], "rotate")?
                .trim()
                .parse::<f64>()
                .ok()
        })?
        .rem_euclid(360.);
    let nearest = (angle / 90.).round() * 90.;
    ((angle - nearest).abs() <= 1.).then_some(nearest as u16 % 360)
}

pub fn parse_ffprobe_json(raw: &str, path: &Path, size_bytes: u64) -> AppResult<MediaProbeInfo> {
    let data: Value = serde_json::from_str(raw)?;
    if !data.is_object() {
        return Err(AppError::Process("Invalid ffprobe response".into()));
    }
    let streams = data["streams"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let video = streams.iter().find(|s| {
        s["codec_type"] == "video" && integer(&s["disposition"]["attached_pic"]) != Some(1)
    });
    let audio = streams.iter().find(|s| s["codec_type"] == "audio");
    let codec = |s: &Value| s["codec_name"].as_str().map(str::to_owned);
    let dimension = |key: &str| u32::try_from(integer(&video?[key])?).ok();
    let rotation = video.and_then(video_rotation);
    // FFmpeg applies the display matrix before the re-encode filters.
    let (width, height) = if matches!(rotation, Some(90 | 270)) {
        (dimension("height"), dimension("width"))
    } else {
        (dimension("width"), dimension("height"))
    };
    let time_base = |s: &Value| s["time_base"].as_str().map(str::to_owned);
    let audio_param = |key: &str| {
        u32::try_from(integer(&audio?[key])?)
            .ok()
            .filter(|n| *n > 0)
    };
    let duration_seconds = number(&data["format"]["duration"])
        .filter(|n| *n > 0.)
        .unwrap_or_else(|| {
            streams
                .iter()
                .filter_map(stream_duration)
                .fold(0.0, f64::max)
        });
    let mut chapters: Vec<_> = data["chapters"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(idx, c)| {
            ChapterInfo::validated(
                idx,
                tag_str(&c["tags"], "title"),
                number(&c["start_time"])?,
                number(&c["end_time"])?,
            )
        })
        .collect();
    chapters.sort_by(ChapterInfo::by_time);
    Ok(MediaProbeInfo {
        path: path.display().to_string(),
        file_name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        extension: path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase(),
        size_bytes,
        duration_seconds,
        bit_rate: integer(&data["format"]["bit_rate"]),
        has_video: video.is_some(),
        has_audio: audio.is_some(),
        video_codec: video.and_then(codec),
        audio_codec: audio.and_then(codec),
        width,
        height,
        rotation,
        video_duration_seconds: video.and_then(stream_duration),
        video_time_base: video.and_then(time_base),
        pixel_format: video.and_then(|s| s["pix_fmt"].as_str().map(str::to_owned)),
        audio_time_base: audio.and_then(time_base),
        audio_sample_rate: audio_param("sample_rate"),
        audio_channels: audio_param("channels"),
        audio_bitrate: audio.and_then(|s| integer(&s["bit_rate"])),
        chapters,
    })
}

pub async fn probe_media_file(
    ffprobe_path: &Path,
    input_path: &str,
    cancel: Option<CancellationToken>,
) -> AppResult<MediaProbeInfo> {
    let path = validate_media_input_path(input_path)?;
    let size = path.metadata()?.len();
    let spec = ProcessSpec::new(ffprobe_path)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-show_chapters",
            &path.to_string_lossy(),
        ])
        .timeout(Duration::from_secs(30));
    let output = run_command_capture(&spec, cancel).await?;
    if !output.success {
        let detail = output
            .stderr
            .iter()
            .rev()
            .map(|line| line.trim())
            .find(|line| !line.is_empty())
            .map(|line| line.chars().take(240).collect::<String>());
        return Err(AppError::Process(match detail {
            Some(detail) => format!("ffprobe failed (exit {:?}): {detail}", output.exit_code),
            None => format!("ffprobe failed (exit {:?})", output.exit_code),
        }));
    }
    parse_ffprobe_json(&output.stdout_text(), &path, size)
}

const ENCODERS: [(&str, &str, &str); 4] = [
    ("software", "libx264", "Software (x264)"),
    ("nvenc", "h264_nvenc", "NVIDIA NVENC"),
    ("qsv", "h264_qsv", "Intel Quick Sync"),
    ("amf", "h264_amf", "AMD AMF"),
];

pub(super) fn encoder_codec(id: &str) -> AppResult<&'static str> {
    ENCODERS
        .iter()
        .find(|e| e.0 == id)
        .map(|e| e.1)
        .ok_or_else(|| AppError::Validation("Unsupported encoder".into()))
}

pub fn parse_ffmpeg_encoders(stdout: &str) -> Vec<HardwareEncoderInfo> {
    let mut found = vec![];
    for line in stdout.lines() {
        let mut tokens = line.split_whitespace();
        if tokens.next().is_some_and(|flags| flags.starts_with('V'))
            && let Some(codec) = tokens.next()
        {
            found.push(codec);
        }
    }
    ENCODERS
        .into_iter()
        .filter(|(id, codec, _)| *id == "software" || found.contains(codec))
        .map(|(id, codec, label)| HardwareEncoderInfo {
            id: id.into(),
            codec: codec.into(),
            label: label.into(),
            is_hardware: id != "software",
            two_pass: id == "software",
        })
        .collect()
}

pub async fn list_studio_encoders(ffmpeg_path: &Path) -> AppResult<Vec<HardwareEncoderInfo>> {
    let spec = ProcessSpec::new(ffmpeg_path)
        .args(["-hide_banner", "-encoders"])
        .timeout(Duration::from_secs(10));
    let output = run_command_capture(&spec, None).await?;
    if !output.success {
        return Err(AppError::Process("Failed to list FFmpeg encoders".into()));
    }
    Ok(parse_ffmpeg_encoders(&output.stdout_text()))
}
