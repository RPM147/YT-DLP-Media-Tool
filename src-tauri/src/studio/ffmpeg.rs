use super::{AppError, AppResult, ChapterInfo, TargetBitratePlan};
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
    [
        "-hide_banner",
        "-y",
        "-v",
        "error",
        "-progress",
        "pipe:1",
        "-nostats",
    ]
    .map(String::from)
    .into()
}

pub fn build_chapter_split_args(
    input: &Path,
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
            &input.to_string_lossy(),
            "-t",
            &(chapter.end_time - chapter.start_time).to_string(),
            "-map",
            "0:v?",
            "-map",
            "0:a?",
            "-map",
            "0:s?",
            "-c",
            "copy",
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
        None => "scale='max(2,trunc(iw/2)*2)':'max(2,trunc(ih/2)*2)'".into(),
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
