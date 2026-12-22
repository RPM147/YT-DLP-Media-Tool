use super::{
    AppError, AppResult, AudioExtractFormat, AudioExtractRequest, ChapterInfo, MediaProbeInfo,
    Stage, TargetBitratePlan, TrimClipMode, TrimClipRequest,
};
use std::path::Path;

pub fn compute_target_bitrates(
    duration_sec: f64,
    target_mb: f64,
    has_audio: bool,
    audio_kbps_override: Option<u32>,
) -> AppResult<TargetBitratePlan> {
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return Err(AppError::Validation(
            "A positive media duration is required".into(),
        ));
    }
    if !(0.5..=10240.).contains(&target_mb) {
        return Err(AppError::Validation(
            "Target size must be between 0.5 and 10240 MB".into(),
        ));
    }
    if audio_kbps_override.is_some_and(|n| !(32..=320).contains(&n)) {
        return Err(AppError::Validation(
            "Audio bitrate must be 32–320 kbps".into(),
        ));
    }
    const BITS_PER_MB: f64 = 1024.0 * 1024.0 * 0.95 * 8.0;
    let total = target_mb * BITS_PER_MB / (duration_sec * 1000.0);
    let audio_kbps = if !has_audio {
        0
    } else if let Some(n) = audio_kbps_override {
        n
    } else if total >= 600. {
        128
    } else if total >= 350. {
        96
    } else if total >= 200. {
        64
    } else {
        48
    };
    let video = (total - f64::from(audio_kbps)).floor();
    if video < 80. {
        let minimum =
            ((80. + f64::from(audio_kbps)) * 1000. * duration_sec / BITS_PER_MB * 10.).ceil() / 10.;
        return Err(AppError::Validation(format!(
            "Target too small. Minimum size is {minimum:.1} MB for this duration and audio bitrate."
        )));
    }
    Ok(TargetBitratePlan {
        total_kbps: total.floor() as u32,
        video_kbps: video.clamp(80., 100_000.) as u32,
        audio_kbps,
    })
}

fn base_args() -> Vec<String> {
    base_args_with_level("error")
}

fn base_args_with_level(level: &str) -> Vec<String> {
    [
        "-hide_banner",
        "-y",
        "-v",
        level,
        "-progress",
        "pipe:1",
        "-nostats",
    ]
    .map(String::from)
    .into()
}

fn lossless_streams(args: &mut Vec<String>, p: &MediaProbeInfo, subtitles: bool) {
    // Ogg cannot mux attached pictures as separate video streams.
    let ogg_audio = !p.has_video
        && ["opus", "ogg", "oga"]
            .iter()
            .any(|ext| p.extension.eq_ignore_ascii_case(ext));
    if !ogg_audio {
        args.extend(["-map", "0:v?"].map(String::from));
    }
    args.extend(["-map", "0:a?"].map(String::from));
    if subtitles {
        args.extend(["-map", "0:s?"].map(String::from));
    }
    args.extend(["-c", "copy"].map(String::from));
    // Regenerate FLAC STREAMINFO with the actual output sample count.
    if p.extension.eq_ignore_ascii_case("flac") {
        args.extend(["-c:a", "flac"].map(String::from));
    }
}

pub fn build_chapter_split_args(
    probe: &MediaProbeInfo,
    chapter: &ChapterInfo,
    chapter_num: usize,
    total_chapters: usize,
    output_part: &Path,
) -> Vec<String> {
    let mut args = base_args();
    let title = chapter.title.replace(char::is_control, " ");
    args.extend(
        [
            "-ss",
            &chapter.start_time.to_string(),
            "-i",
            &probe.path,
            "-t",
            &(chapter.end_time - chapter.start_time).to_string(),
        ]
        .map(String::from),
    );
    lossless_streams(&mut args, probe, true);
    args.extend(
        [
            "-map_chapters",
            "-1",
            "-avoid_negative_ts",
            "make_zero",
            "-metadata",
            &format!("title={}", title.trim()),
            "-metadata",
            &format!("track={chapter_num}/{total_chapters}"),
            &output_part.to_string_lossy(),
        ]
        .map(String::from),
    );
    args
}

fn video_args(
    input: &Path,
    codec: &str,
    plan: &TargetBitratePlan,
    max_height: Option<u32>,
    has_audio: bool,
) -> Vec<String> {
    let mut args = base_args();
    // Uppercase V maps the first non-attached-picture video stream (skips cover art).
    args.extend(["-i", &input.to_string_lossy(), "-map", "0:V:0"].map(String::from));
    if has_audio {
        args.extend(["-map", "0:a:0?"].map(String::from));
    }
    // Always guarantee even dimensions for yuv420p (odd widths/heights fail libx264 and HW encoders).
    let scale = match max_height {
        Some(h) => format!("scale=-2:'max(2,trunc(min(ih,{h})/2)*2)'"),
        None => EVEN_SCALE.into(),
    };
    args.extend(["-vf".into(), scale]);
    let vk = plan.video_kbps;
    args.extend(["-c:v", codec, "-b:v", &format!("{vk}k")].map(String::from));
    if codec != "libx264" {
        args.extend(
            [
                "-maxrate",
                &format!("{}k", (f64::from(vk) * 1.2).round() as u64),
                "-bufsize",
                &format!("{}k", u64::from(vk) * 2),
            ]
            .map(String::from),
        );
    }
    args.extend(["-pix_fmt", "yuv420p"].map(String::from));
    args
}

fn add_output(
    args: &mut Vec<String>,
    plan: &TargetBitratePlan,
    has_audio: bool,
    output_part: &Path,
) {
    if has_audio {
        args.extend(["-c:a", "aac", "-b:a", &format!("{}k", plan.audio_kbps)].map(String::from));
    } else {
        args.push("-an".into());
    }
    args.extend(["-movflags", "+faststart", &output_part.to_string_lossy()].map(String::from));
}

pub fn build_compress_pass1_args(
    input: &Path,
    plan: &TargetBitratePlan,
    max_height: Option<u32>,
    passlog_prefix: &Path,
) -> Vec<String> {
    let mut args = video_args(input, "libx264", plan, max_height, false);
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    args.extend(
        [
            "-pass",
            "1",
            "-passlogfile",
            &passlog_prefix.to_string_lossy(),
            "-an",
            "-f",
            "null",
            null,
        ]
        .map(String::from),
    );
    args
}

pub fn build_compress_pass2_args(
    input: &Path,
    plan: &TargetBitratePlan,
    max_height: Option<u32>,
    has_audio: bool,
    passlog_prefix: &Path,
    output_part: &Path,
) -> Vec<String> {
    let mut args = video_args(input, "libx264", plan, max_height, has_audio);
    args.extend(
        [
            "-pass",
            "2",
            "-passlogfile",
            &passlog_prefix.to_string_lossy(),
        ]
        .map(String::from),
    );
    add_output(&mut args, plan, has_audio, output_part);
    args
}

pub fn build_compress_hw_args(
    input: &Path,
    codec: &str,
    plan: &TargetBitratePlan,
    max_height: Option<u32>,
    has_audio: bool,
    output_part: &Path,
) -> Vec<String> {
    let mut args = video_args(input, codec, plan, max_height, has_audio);
    add_output(&mut args, plan, has_audio, output_part);
    args
}

#[derive(Debug, PartialEq)]
pub enum ProgressLine<'a> {
    Seconds(f64),
    Speed(&'a str),
    Continue,
    End,
}

pub fn parse_ffmpeg_progress_line(line: &str) -> Option<ProgressLine<'_>> {
    let (key, value) = line.trim().split_once('=')?;
    let value = value.trim();
    let seconds = match key {
        // Despite its historical name, out_time_ms also reports microseconds.
        "out_time_us" | "out_time_ms" => value.parse::<f64>().ok()? / 1_000_000.,
        "out_time" => {
            let mut fields = value.split(':');
            let h = fields.next()?.parse::<u32>().ok()?;
            let m = fields.next()?.parse::<u32>().ok()?;
            let s = fields.next()?.parse::<f64>().ok()?;
            if fields.next().is_some() || m >= 60 || !(0.0..60.).contains(&s) {
                return None;
            }
            f64::from(h) * 3600. + f64::from(m) * 60. + s
        }
        "speed" if !value.is_empty() && value != "N/A" => return Some(ProgressLine::Speed(value)),
        "progress" if value == "continue" => return Some(ProgressLine::Continue),
        "progress" if value == "end" => return Some(ProgressLine::End),
        _ => return None,
    };
    seconds
        .is_finite()
        .then_some(ProgressLine::Seconds(seconds))
}

#[derive(Default)]
pub struct FfmpegProgressTracker {
    percent: f64,
    pub speed_text: Option<String>,
}

impl FfmpegProgressTracker {
    // Emit one update per FFmpeg block, after its speed and duplicate timestamps.
    pub fn update(&mut self, line: &str, duration: f64) -> Option<f64> {
        match parse_ffmpeg_progress_line(line)? {
            ProgressLine::Seconds(s) if duration > 0. => {
                self.percent = self.percent.max((100. * s / duration).clamp(0., 100.))
            }
            ProgressLine::Seconds(_) => (),
            ProgressLine::Speed(s) => s.clone_into(self.speed_text.get_or_insert_with(String::new)),
            ProgressLine::Continue => return Some(self.percent),
            ProgressLine::End => return Some(100.),
        }
        None
    }
}

const EVEN_SCALE: &str = "scale='max(2,trunc(iw/2)*2)':'max(2,trunc(ih/2)*2)'";

// The job appends its uniquely reserved part path only after validation.
pub(super) struct RenderPlan {
    pub args: Vec<String>,
    pub ext: String,
    pub duration: f64,
    pub stage: Stage<'static>,
}

fn map_video(args: &mut Vec<String>, audio: bool) {
    args.extend(["-map", "0:V:0"].map(String::from));
    if audio {
        args.extend(["-map", "0:a:0?"].map(String::from));
    }
}

fn encode_mp4(args: &mut Vec<String>, audio: bool, copy_audio: bool) {
    args.extend(
        [
            "-c:v", "libx264", "-crf", "20", "-preset", "medium", "-pix_fmt", "yuv420p",
        ]
        .map(String::from),
    );
    if !audio {
        args.push("-an".into());
    } else if copy_audio {
        args.extend(["-c:a", "copy"].map(String::from));
    } else {
        args.extend(["-c:a", "aac", "-b:a", "192k"].map(String::from));
    }
    args.extend(["-movflags", "+faststart"].map(String::from));
}

fn clip_duration(start: f64, end: f64, total: f64) -> AppResult<f64> {
    let stop = end.min(total);
    // Compare endpoints so that e.g. 1.20 - 1.15 rounding below 0.05 is accepted.
    if !start.is_finite()
        || start < 0.
        || !end.is_finite()
        || start >= total
        || stop <= start
        || stop < start + 0.05
    {
        return Err(AppError::Validation(
            "Select at least 0.05 seconds within the input".into(),
        ));
    }
    Ok((stop - start).max(0.05))
}

pub(super) fn snapshot_args(input: &str, ext: &str, seek: f64, fallback: bool) -> Vec<String> {
    let mut args = base_args();
    let base = if fallback { (seek - 10.).max(0.) } else { seek };
    args.extend(["-ss", &base.to_string(), "-i", input, "-map", "0:V:0"].map(String::from));
    if fallback {
        let wait = seek - base;
        args.extend([
            "-vf".into(),
            format!("tpad=stop_mode=clone:stop_duration=11,select='gte(t,{wait})'"),
        ]);
    }
    args.extend(["-frames:v", "1", "-update", "1"].map(String::from));
    if ext == "jpg" {
        args.extend(["-q:v", "2"].map(String::from));
    }
    args
}

pub(super) fn build_trim_clip_args(
    p: &MediaProbeInfo,
    r: &TrimClipRequest,
) -> AppResult<RenderPlan> {
    use TrimClipMode::*;
    let start = r.start_seconds;
    let total = p.duration_seconds;
    if !start.is_finite() || start < 0. || start > total {
        return Err(AppError::Validation("Invalid clip start time".into()));
    }
    if !p.has_video && (r.mode != Lossless || !p.has_audio) {
        return Err(AppError::Validation(
            "This trim mode requires a video stream".into(),
        ));
    }
    if r.mode == Snapshot {
        let ext = r
            .snapshot_format
            .as_deref()
            .unwrap_or("png")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "jpg" | "png") {
            return Err(AppError::Validation(
                "Snapshot format must be PNG or JPG".into(),
            ));
        }
        let video_end = total.min(p.video_duration_seconds.unwrap_or(total));
        let seek = if video_end > 0.1 {
            start.min(video_end - 0.05)
        } else {
            start.min(video_end)
        };
        return Ok(RenderPlan {
            args: snapshot_args(&p.path, &ext, seek, false),
            ext,
            duration: 0.,
            stage: Stage::Snapshot(seek),
        });
    }
    let mut args = base_args();
    let end = r
        .end_seconds
        .ok_or_else(|| AppError::Validation("Clip end time is required".into()))?;
    let duration = clip_duration(start, end, total)?;
    args.extend(
        [
            "-ss",
            &start.to_string(),
            "-i",
            &p.path,
            "-t",
            &duration.to_string(),
        ]
        .map(String::from),
    );
    let ext = match r.mode {
        Lossless => {
            lossless_streams(&mut args, p, true);
            args.extend(["-avoid_negative_ts", "make_zero"].map(String::from));
            p.extension.as_str()
        }
        Reencode => {
            map_video(&mut args, p.has_audio);
            args.extend(["-vf", EVEN_SCALE].map(String::from));
            encode_mp4(&mut args, p.has_audio, false);
            "mp4"
        }
        Gif | Webp => {
            let fps = r.gif_fps.unwrap_or(12);
            let w = r.gif_width.unwrap_or(480);
            let loops = r.gif_loop.unwrap_or(0);
            if duration > 120. {
                return Err(AppError::Validation(
                    "GIF and WebP clips must be at most 120 seconds".into(),
                ));
            }
            if !(5..=30).contains(&fps) || !(160..=1280).contains(&w) || loops > 100 {
                return Err(AppError::Validation(
                    "Expected 5–30 fps, width 160–1280 and loop count 0–100".into(),
                ));
            }
            let scale = format!("fps={fps},scale='min(iw,{w})':-2:flags=lanczos");
            let ext = if r.mode == Gif {
                let graph = format!(
                    "[0:V:0]{scale},split[s0][s1];[s0]palettegen=stats_mode=diff[p];\
                     [s1][p]paletteuse=dither=bayer:bayer_scale=5"
                );
                args.extend(["-filter_complex".into(), graph]);
                "gif"
            } else {
                args.extend(
                    [
                        "-map",
                        "0:V:0",
                        "-vf",
                        &scale,
                        "-c:v",
                        "libwebp_anim",
                        "-lossless",
                        "0",
                        "-q:v",
                        "75",
                    ]
                    .map(String::from),
                );
                "webp"
            };
            args.extend(["-loop", &loops.to_string(), "-an"].map(String::from));
            ext
        }
        Snapshot => unreachable!("handled before range validation"),
    };
    Ok(RenderPlan {
        args,
        ext: ext.into(),
        duration,
        stage: Stage::Single("trim_clip"),
    })
}

#[derive(Debug, PartialEq)]
pub struct LoudnormStats {
    pub input_i: f64,
    pub input_tp: f64,
    pub input_lra: f64,
    pub input_thresh: f64,
    pub target_offset: f64,
}

pub fn parse_loudnorm_stats(stderr_lines: &[String]) -> Option<LoudnormStats> {
    let text = stderr_lines.join("\n");
    for (index, _) in text.rmatch_indices('{') {
        // A streaming deserializer stops at the closing brace, ignoring trailing logs.
        let mut values =
            serde_json::Deserializer::from_str(&text[index..]).into_iter::<serde_json::Value>();
        let Some(Ok(obj)) = values.next() else {
            continue;
        };
        if ![
            "input_i",
            "input_tp",
            "input_lra",
            "input_thresh",
            "target_offset",
        ]
        .iter()
        .all(|k| obj.get(*k).is_some())
        {
            continue;
        }
        let number = |key: &str| {
            let v = &obj[key];
            v.as_f64()
                .or_else(|| v.as_str()?.parse().ok())
                .filter(|n| n.is_finite())
        };
        return Some(LoudnormStats {
            input_i: number("input_i")?,
            input_tp: number("input_tp")?,
            input_lra: number("input_lra")?,
            input_thresh: number("input_thresh")?,
            target_offset: number("target_offset")?,
        });
    }
    None
}

const OPUS_LAYOUTS: &str = "aformat=channel_layouts=mono|stereo|3.0|quad|5.0|5.1|6.1|7.1";

pub(super) struct LoudnormMeasurement {
    pub args: Vec<String>,
    filter: String,
    opus: bool,
}

impl LoudnormMeasurement {
    pub fn output_filter(&self, stats: Option<LoudnormStats>) -> String {
        let base = &self.filter;
        let mut filter = match stats {
            Some(s) => format!(
                "{base}:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true:print_format=summary",
                s.input_i, s.input_tp, s.input_lra, s.input_thresh, s.target_offset
            ),
            None => base.clone(),
        };
        if self.opus {
            filter.push(',');
            filter.push_str(OPUS_LAYOUTS);
        }
        filter
    }
}

pub(super) fn build_audio_extract_args(
    p: &MediaProbeInfo,
    r: &AudioExtractRequest,
) -> AppResult<(RenderPlan, Option<LoudnormMeasurement>)> {
    use AudioExtractFormat::*;
    if !p.has_audio {
        return Err(AppError::Validation(
            "Audio extraction requires an audio stream".into(),
        ));
    }
    let (ext, codec, default_rate) = match r.format {
        Mp3 => ("mp3", "libmp3lame", Some(192)),
        Opus => ("opus", "libopus", Some(128)),
        Flac => ("flac", "flac", None),
        M4a => ("m4a", "aac", Some(192)),
        Wav => ("wav", "pcm_s16le", None),
    };
    let lufs = r.target_lufs.unwrap_or(-14.);
    if !(-24.0..=-9.0).contains(&lufs) {
        return Err(AppError::Validation(
            "Loudness must be between -24 and -9 LUFS".into(),
        ));
    }
    let start = r.start_seconds.unwrap_or(0.);
    if r.start_seconds.is_some()
        && (!start.is_finite() || start < 0. || start >= p.duration_seconds)
    {
        return Err(AppError::Validation("Invalid audio start time".into()));
    }
    let mut duration = if r.start_seconds.is_some() && r.end_seconds.is_none() {
        clip_duration(start, p.duration_seconds, p.duration_seconds)?
    } else {
        p.duration_seconds - start
    };
    let mut input = vec![];
    if r.start_seconds.is_some() {
        input.extend(["-ss".into(), start.to_string()]);
    }
    if let Some(end) = r.end_seconds {
        duration = clip_duration(start, end, p.duration_seconds)?;
        // Input-side duration also limits the samples measured by loudnorm.
        input.extend(["-t".into(), duration.to_string()]);
    }
    input.extend(["-i", &p.path, "-vn", "-map", "0:a:0"].map(String::from));
    let mut args = base_args();
    args.extend_from_slice(&input);
    args.extend(["-c:a", codec].map(String::from));
    if let Some(default) = default_rate {
        let rate = r.bitrate_kbps.unwrap_or(default);
        if !(64..=320).contains(&rate) {
            return Err(AppError::Validation(
                "Audio bitrate must be 64–320 kbps".into(),
            ));
        }
        let rate = if r.format == Opus {
            rate.min(p.audio_channels.unwrap_or(1).max(1).saturating_mul(256))
        } else {
            rate
        };
        args.extend(["-b:a".into(), format!("{rate}k")]);
    }
    let (stage, measurement) = if r.normalize_loudness {
        // Both linear and fallback filters can output 192 kHz audio.
        args.extend(["-ar", "48000"].map(String::from));
        let filter = format!("loudnorm=I={lufs}:TP=-1.5:LRA=11");
        let mut first = base_args_with_level("info");
        first.extend(input);
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        first.extend(
            [
                "-af",
                &format!("{filter}:print_format=json"),
                "-f",
                "null",
                null,
            ]
            .map(String::from),
        );
        (
            Stage::LoudnormPass2,
            Some(LoudnormMeasurement {
                args: first,
                filter,
                opus: r.format == Opus,
            }),
        )
    } else {
        if r.format == Opus {
            args.extend(["-af", OPUS_LAYOUTS].map(String::from));
        }
        (Stage::Single("audio_extract"), None)
    };
    Ok((
        RenderPlan {
            args,
            ext: ext.into(),
            duration,
            stage,
        },
        measurement,
    ))
}

fn subtitle_language(p: &MediaProbeInfo, language: Option<&str>) -> AppResult<Option<String>> {
    if !p.has_video {
        return Err(AppError::Validation(
            "Subtitles require a video stream".into(),
        ));
    }
    if language
        .is_some_and(|s| !(2..=3).contains(&s.len()) || !s.bytes().all(|c| c.is_ascii_alphabetic()))
    {
        return Err(AppError::Validation(
            "Subtitle language must be two or three ASCII letters".into(),
        ));
    }
    Ok(language.map(str::to_ascii_lowercase))
}

fn faststart(ext: &str) -> bool {
    matches!(ext, "mp4" | "m4v" | "mov")
}

pub(super) fn build_subtitle_soft_args(
    p: &MediaProbeInfo,
    subtitle: &Path,
    language: Option<&str>,
) -> AppResult<RenderPlan> {
    let lang = subtitle_language(p, language)?;
    let mut ext = p.extension.to_ascii_lowercase();
    let codec = match ext.as_str() {
        e if faststart(e) => "mov_text",
        "webm" => "webvtt",
        _ => {
            ext = "mkv".into();
            "copy"
        }
    };
    let mut args = base_args();
    args.extend(
        [
            "-i",
            &p.path,
            "-i",
            &subtitle.to_string_lossy(),
            "-map",
            "0:V:0",
            "-map",
            "0:a?",
            "-map",
            "1:0",
            "-c:v",
            "copy",
            "-c:a",
            "copy",
            "-c:s",
            codec,
        ]
        .map(String::from),
    );
    if let Some(lang) = lang {
        args.extend(["-metadata:s:s:0".into(), format!("language={lang}")]);
    }
    if faststart(&ext) {
        args.extend(["-movflags", "+faststart"].map(String::from));
    }
    Ok(RenderPlan {
        args,
        ext,
        duration: p.duration_seconds,
        stage: Stage::Single("subtitle_soft"),
    })
}

pub(super) fn build_subtitle_hard_args(
    p: &MediaProbeInfo,
    sub_ext: &str,
    language: Option<&str>,
) -> AppResult<RenderPlan> {
    subtitle_language(p, language)?;
    let mut args = base_args();
    args.extend(["-i", &p.path].map(String::from));
    map_video(&mut args, p.has_audio);
    args.extend([
        "-vf".into(),
        format!("{EVEN_SCALE},subtitles=sub.{sub_ext}"),
    ]);
    encode_mp4(
        &mut args,
        p.has_audio,
        matches!(p.audio_codec.as_deref(), Some("aac" | "mp3")),
    );
    Ok(RenderPlan {
        args,
        ext: "mp4".into(),
        duration: p.duration_seconds,
        stage: Stage::Single("subtitle_hard"),
    })
}

pub(super) fn validate_clip_count(n: usize) -> AppResult<()> {
    if !(2..=50).contains(&n) {
        return Err(AppError::Validation("Select between 2 and 50 clips".into()));
    }
    Ok(())
}

fn concat_plan(probes: &[MediaProbeInfo], args: Vec<String>, ext: String) -> AppResult<RenderPlan> {
    let duration: f64 = probes.iter().map(|p| p.duration_seconds).sum();
    if !duration.is_finite() {
        return Err(AppError::Validation("Invalid total clip duration".into()));
    }
    Ok(RenderPlan {
        args,
        ext,
        duration,
        stage: Stage::Single("concat_clips"),
    })
}

// Keep in sync with StudioStore.mergeCompatibility. Only the extra stream
// parameters may be unknown on both sides.
fn lossless_compatible(first: &MediaProbeInfo, other: &MediaProbeInfo) -> bool {
    if first.has_video != other.has_video || first.has_audio != other.has_audio {
        return false;
    }
    let video_matches = !first.has_video
        || (first.video_codec.as_deref().is_some_and(|s| !s.is_empty())
            && first.video_codec == other.video_codec
            && first.width.is_some_and(|w| w > 0)
            && first.height.is_some_and(|h| h > 0)
            && first.width == other.width
            && first.height == other.height
            && first.rotation == other.rotation
            && first.video_time_base == other.video_time_base
            && first.pixel_format == other.pixel_format);
    let audio_matches = !first.has_audio
        || (first.audio_codec.as_deref().is_some_and(|s| !s.is_empty())
            && first.audio_codec == other.audio_codec
            && first.audio_time_base == other.audio_time_base
            && first.audio_sample_rate == other.audio_sample_rate
            && first.audio_channels == other.audio_channels);
    video_matches && audio_matches
}

pub(super) fn build_concat_lossless_args(
    probes: &[MediaProbeInfo],
    list: &Path,
) -> AppResult<RenderPlan> {
    validate_clip_count(probes.len())?;
    let first = &probes[0];
    if probes[1..].iter().any(|p| !lossless_compatible(first, p)) {
        return Err(AppError::Validation(
            "Clips are incompatible for lossless merging. Switch to re-encode.".into(),
        ));
    }
    let ext = first.extension.to_ascii_lowercase();
    let mut args = base_args();
    args.extend(["-f", "concat", "-safe", "0", "-i", &list.to_string_lossy()].map(String::from));
    lossless_streams(&mut args, first, false);
    if faststart(&ext) {
        args.extend(["-movflags", "+faststart"].map(String::from));
    }
    concat_plan(probes, args, ext)
}

pub(super) fn build_concat_reencode_args(probes: &[MediaProbeInfo]) -> AppResult<RenderPlan> {
    let n = probes.len();
    validate_clip_count(n)?;
    let video = probes.iter().all(|p| p.has_video);
    if !video && !probes.iter().all(|p| !p.has_video && p.has_audio) {
        return Err(AppError::Validation(
            "Cannot join video and audio-only clips in re-encode mode".into(),
        ));
    }
    let audio = probes.iter().any(|p| p.has_audio);
    let even = |dim: u32| (dim / 2 * 2).max(2);
    let w = even(probes[0].width.unwrap_or(1280));
    let h = even(probes[0].height.unwrap_or(720));
    let mut args = base_args();
    let mut filters = Vec::new();
    let mut labels = String::new();
    for (i, p) in probes.iter().enumerate() {
        args.extend(["-i", &p.path].map(String::from));
        if video {
            filters.push(format!(
                "[{i}:V:0]scale={w}:{h}:force_original_aspect_ratio=decrease,\
                 pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps=30,format=yuv420p[v{i}]"
            ));
            labels.push_str(&format!("[v{i}]"));
        }
        if audio {
            if p.has_audio {
                filters.push(format!(
                    "[{i}:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo[a{i}]"
                ));
            } else {
                let dur = p.duration_seconds;
                if dur < 0.0005 {
                    return Err(AppError::Validation(
                        "Missing clip duration for silence generation".into(),
                    ));
                }
                filters.push(format!("anullsrc=r=48000:cl=stereo:d={dur:.3},atrim=0:{dur:.3},asetpts=PTS-STARTPTS[a{i}]"));
            }
            labels.push_str(&format!("[a{i}]"));
        }
    }
    let streams = match (video, audio) {
        (true, true) => "v=1:a=1[v][a]",
        (true, false) => "v=1:a=0[v]",
        _ => "v=0:a=1[a]",
    };
    filters.push(format!("{labels}concat=n={n}:{streams}"));
    args.extend(["-filter_complex".into(), filters.join(";")]);
    if video {
        args.extend(["-map", "[v]"].map(String::from));
        if audio {
            args.extend(["-map", "[a]"].map(String::from));
        }
        encode_mp4(&mut args, audio, false);
        concat_plan(probes, args, "mp4".into())
    } else {
        args.extend(
            [
                "-map",
                "[a]",
                "-vn",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-movflags",
                "+faststart",
            ]
            .map(String::from),
        );
        concat_plan(probes, args, "m4a".into())
    }
}
