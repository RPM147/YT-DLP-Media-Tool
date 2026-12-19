mod ffmpeg;
mod paths;
mod probe;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::power::{SleepGuard, SleepInhibitor};
use crate::process::{OutputStream, ProcessSpec, run_command_streaming};
use crate::ytdlp::models::ChapterInfo;
use crate::ytdlp::{
    ActiveDownloadGuard as ActiveStudioJobGuard, ActiveDownloads as ActiveStudioJobs,
};

pub use ffmpeg::*;
use paths::{PartFileGuard, TempDirGuard};
pub use paths::{sanitize_windows_filename, validate_media_input_path, validate_output_dir};
pub use probe::*;

fn default_encoder_id() -> String {
    "software".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MediaProbeInfo {
    pub path: String,
    pub file_name: String,
    pub extension: String,
    pub size_bytes: u64,
    pub duration_seconds: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_rate: Option<u64>,
    pub has_video: bool,
    pub has_audio: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_bitrate: Option<u64>,
    #[serde(default)]
    pub chapters: Vec<ChapterInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HardwareEncoderInfo {
    pub id: String,
    pub codec: String,
    pub label: String,
    pub is_hardware: bool,
    pub two_pass: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChapterSplitRequest {
    pub input_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    pub chapter_indices: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CompressTargetRequest {
    pub input_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_name: Option<String>,
    pub target_mb: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_kbps: Option<u32>,
    #[serde(default = "default_encoder_id")]
    pub encoder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StudioJobKind {
    ChapterSplit,
    CompressTarget,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StudioOutputFile {
    pub path: String,
    pub file_name: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StudioJobResult {
    pub job_id: String,
    pub kind: StudioJobKind,
    pub input_path: String,
    pub input_size_bytes: u64,
    pub output_dir: String,
    pub outputs: Vec<StudioOutputFile>,
    pub total_output_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoder_used: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_kbps: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TargetBitratePlan {
    pub total_kbps: u32,
    pub video_kbps: u32,
    pub audio_kbps: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum StudioEvent {
    Started {
        job_id: String,
        kind: StudioJobKind,
        total_count: usize,
    },
    Progress {
        job_id: String,
        percent: f64,
        stage: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed_text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_index: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_count: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_label: Option<String>,
    },
    Completed {
        job_id: String,
        result: StudioJobResult,
    },
    Cancelled {
        job_id: String,
    },
    Error {
        job_id: String,
        code: String,
        message: String,
        hardware_fallback_suggested: bool,
    },
}

fn parent(path: &Path) -> AppResult<&Path> {
    path.parent()
        .ok_or_else(|| AppError::Validation("Missing parent directory".into()))
}

struct EncoderCache {
    path: PathBuf,
    stamp: (u64, std::time::SystemTime),
    encoders: Vec<HardwareEncoderInfo>,
}

fn encoder_stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let metadata = path.metadata().ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

pub struct StudioManager {
    encoder_cache: tokio::sync::Mutex<Option<EncoderCache>>,
    data_dir: PathBuf,
    sleep_inhibitor: Arc<SleepInhibitor>,
    active_jobs: ActiveStudioJobs,
}

enum Work {
    Split(ChapterSplitRequest),
    Compress(CompressTargetRequest),
}

impl StudioManager {
    pub fn new(data_dir: PathBuf, sleep_inhibitor: Arc<SleepInhibitor>) -> Self {
        Self {
            data_dir,
            sleep_inhibitor,
            active_jobs: ActiveStudioJobs::default(),
            encoder_cache: tokio::sync::Mutex::new(None),
        }
    }

    pub async fn list_encoders(&self, path: &Path) -> AppResult<Vec<HardwareEncoderInfo>> {
        // Serialize only encoder discovery. Concurrent page opens share one probe.
        let mut cache = self.encoder_cache.lock().await;
        let before = encoder_stamp(path);
        if let Some(entry) = cache.as_ref()
            && entry.path == path
            && Some(entry.stamp) == before
        {
            return Ok(entry.encoders.clone());
        }
        *cache = None;
        let encoders = list_studio_encoders(path).await?;
        if let Some(stamp) = before
            && encoder_stamp(path) == Some(stamp)
        {
            *cache = Some(EncoderCache {
                path: path.into(),
                stamp,
                encoders: encoders.clone(),
            });
        }
        Ok(encoders)
    }

    pub fn has_active_work(&self) -> bool {
        self.active_jobs.active_count() != 0
    }
    pub fn cancel_job(&self, job_id: &str) -> AppResult<bool> {
        self.active_jobs.cancel(job_id)
    }
    pub fn cancel_all(&self) -> usize {
        self.active_jobs.cancel_all().unwrap_or_default()
    }

    pub async fn split_media_chapters(
        &self,
        ffprobe: &Path,
        ffmpeg: &Path,
        request: ChapterSplitRequest,
        emit: impl FnMut(StudioEvent) + Send,
    ) -> AppResult<StudioJobResult> {
        self.run(ffprobe, ffmpeg, Work::Split(request), emit).await
    }

    pub async fn compress_media_target_size(
        &self,
        ffprobe: &Path,
        ffmpeg: &Path,
        request: CompressTargetRequest,
        emit: impl FnMut(StudioEvent) + Send,
    ) -> AppResult<StudioJobResult> {
        self.run(ffprobe, ffmpeg, Work::Compress(request), emit)
            .await
    }

    async fn run(
        &self,
        ffprobe: &Path,
        ffmpeg: &Path,
        mut work: Work,
        mut emit: impl FnMut(StudioEvent) + Send,
    ) -> AppResult<StudioJobResult> {
        let job_id = match &mut work {
            Work::Split(r) => r.job_id.take(),
            Work::Compress(r) => r.job_id.take(),
        }
        .unwrap_or_else(|| Uuid::new_v4().to_string());
        let mut hardware_fallback_suggested = false;
        let result = async {
            // The ID is also a single directory name under studio-tmp.
            if job_id.is_empty()
                || job_id.len() > 128
                || !job_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                || sanitize_windows_filename(&job_id, "", 128) != job_id
            {
                return Err(AppError::Validation("Invalid Studio job ID".into()));
            }
            let (cancel, guard) = self.active_jobs.register(job_id.clone())?;
            let mut job = Job {
                id: &job_id,
                ffmpeg,
                cancel,
                _guard: guard,
                _sleep: self.sleep_inhibitor.acquire(),
                emit: &mut emit,
                hardware_fallback_suggested: &mut hardware_fallback_suggested,
            };
            let input = match &work {
                Work::Split(r) => &r.input_path,
                Work::Compress(r) => &r.input_path,
            };
            let probe = probe_media_file(ffprobe, input, Some(job.cancel.clone())).await?;
            job.check_cancelled()?;
            match work {
                Work::Split(r) => job.split(probe, r).await,
                Work::Compress(r) => job.compress(probe, r, &self.data_dir).await,
            }
        }
        .await;
        emit(match &result {
            Ok(r) => StudioEvent::Completed {
                job_id,
                result: r.clone(),
            },
            Err(AppError::Cancelled) => StudioEvent::Cancelled { job_id },
            Err(err) => StudioEvent::Error {
                job_id,
                code: err.code().to_owned(),
                message: err.to_string(),
                hardware_fallback_suggested,
            },
        });
        result
    }
}

struct Job<'a> {
    id: &'a str,
    ffmpeg: &'a Path,
    cancel: CancellationToken,
    _guard: ActiveStudioJobGuard,
    _sleep: SleepGuard,
    emit: &'a mut (dyn FnMut(StudioEvent) + Send),
    hardware_fallback_suggested: &'a mut bool,
}

enum Stage<'a> {
    Chapter {
        index: usize,
        total: usize,
        title: &'a str,
    },
    Pass1,
    Pass2,
    Hardware,
}

impl Job<'_> {
    fn check_cancelled(&self) -> AppResult<()> {
        if self.cancel.is_cancelled() {
            Err(AppError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn start(
        &mut self,
        kind: StudioJobKind,
        total_count: usize,
        probe: &MediaProbeInfo,
        dir: &Path,
    ) -> StudioJobResult {
        (self.emit)(StudioEvent::Started {
            job_id: self.id.into(),
            kind,
            total_count,
        });
        StudioJobResult {
            job_id: self.id.into(),
            kind,
            input_path: probe.path.clone(),
            input_size_bytes: probe.size_bytes,
            output_dir: dir.display().to_string(),
            outputs: Vec::with_capacity(total_count),
            total_output_bytes: 0,
            encoder_used: None,
            video_kbps: None,
            audio_kbps: None,
        }
    }

    async fn execute(
        &mut self,
        args: Vec<String>,
        duration: f64,
        stage: Stage<'_>,
    ) -> AppResult<()> {
        let spec = ProcessSpec::new(self.ffmpeg)
            .args(args)
            .max_captured_lines(32);
        let mut tracker = FfmpegProgressTracker::default();
        let output = run_command_streaming(&spec, Some(self.cancel.clone()), |line| {
            if line.stream != OutputStream::Stdout {
                return;
            }
            let Some(p) = tracker.update(&line.line, duration) else {
                return;
            };
            let (name, percent, current_index, total_count, current_label) = match stage {
                Stage::Chapter {
                    index,
                    total,
                    title,
                } => (
                    "chapter_split",
                    (100. * index as f64 + p) / total as f64,
                    Some(index + 1),
                    Some(total),
                    Some(title.into()),
                ),
                Stage::Pass1 => ("compress_pass1", p * 0.45, None, None, None),
                Stage::Pass2 => ("compress_pass2", 45. + p * 0.55, None, None, None),
                Stage::Hardware => ("compress_hw", p, None, None, None),
            };
            (self.emit)(StudioEvent::Progress {
                job_id: self.id.into(),
                percent: percent.clamp(0., 100.),
                stage: name.into(),
                speed_text: tracker.speed_text.clone(),
                current_index,
                total_count,
                current_label,
            });
        })
        .await?;
        self.check_cancelled()?;
        if !output.success {
            let detail = output
                .stderr
                .iter()
                .rev()
                .map(|line| line.trim())
                .find(|line| !line.is_empty())
                .map(|line| line.chars().take(240).collect::<String>());
            let mut message = match detail {
                Some(detail) => format!("FFmpeg failed (exit {:?}): {detail}", output.exit_code),
                None => format!("FFmpeg failed (exit {:?}).", output.exit_code),
            };
            if matches!(stage, Stage::Hardware) {
                *self.hardware_fallback_suggested = true;
                message.push_str(
                    " Hardware encoding failed. Retry with the software encoder (libx264).",
                );
            }
            return Err(AppError::Process(message));
        }
        Ok(())
    }

    async fn split(
        &mut self,
        probe: MediaProbeInfo,
        mut request: ChapterSplitRequest,
    ) -> AppResult<StudioJobResult> {
        let indices = &mut request.chapter_indices;
        indices.sort_unstable();
        indices.dedup();
        if indices.is_empty() || indices.iter().any(|&i| i >= probe.chapters.len()) {
            return Err(AppError::Validation(
                "Select at least one chapter and only valid chapter indices".into(),
            ));
        }
        let input = Path::new(&probe.path);
        let dir = validate_output_dir(request.output_dir.as_deref(), parent(input)?)?;
        let count = indices.len();
        let width = probe.chapters.len().to_string().len().max(2);
        let mut result = self.start(StudioJobKind::ChapterSplit, count, &probe, &dir);
        for (index, &i) in indices.iter().enumerate() {
            self.check_cancelled()?;
            let chapter = &probe.chapters[i];
            let stem = sanitize_windows_filename(
                &format!("{:0width$} - {}", i + 1, chapter.title),
                "Chapter",
                110,
            );
            let part = PartFileGuard::new(&dir, &stem, &probe.extension)?;
            let args =
                build_chapter_split_args(input, chapter, i + 1, probe.chapters.len(), &part.path);
            self.execute(
                args,
                chapter.end_time - chapter.start_time,
                Stage::Chapter {
                    index,
                    total: count,
                    title: &chapter.title,
                },
            )
            .await?;
            let file = part.finish(input, &stem, &probe.extension, Some(chapter.title.clone()))?;
            result.total_output_bytes += file.size_bytes;
            result.outputs.push(file);
        }
        Ok(result)
    }

    async fn compress(
        &mut self,
        probe: MediaProbeInfo,
        request: CompressTargetRequest,
        data_dir: &Path,
    ) -> AppResult<StudioJobResult> {
        if !probe.has_video {
            return Err(AppError::Validation(
                "Compression requires a video stream".into(),
            ));
        }
        let height = request.max_height;
        if !matches!(height, None | Some(1080 | 720 | 480 | 360)) {
            return Err(AppError::Validation(
                "Maximum height must be 1080, 720, 480 or 360".into(),
            ));
        }
        let codec = probe::encoder_codec(&request.encoder)?;
        let duration = probe.duration_seconds;
        let plan = compute_target_bitrates(
            duration,
            request.target_mb,
            probe.has_audio,
            request.audio_kbps,
        )?;
        let input = Path::new(&probe.path);
        let dir = validate_output_dir(request.output_dir.as_deref(), parent(input)?)?;
        let fallback = format!(
            "{} compressed",
            input.file_stem().unwrap_or_default().to_string_lossy()
        );
        let name = request.output_name.as_deref().unwrap_or_default().trim();
        let name = name
            .rsplit_once('.')
            .filter(|(_, ext)| ext.eq_ignore_ascii_case("mp4"))
            .map_or(name, |(stem, _)| stem);
        let stem = sanitize_windows_filename(name, &fallback, 110);
        let mut result = self.start(StudioJobKind::CompressTarget, 1, &probe, &dir);
        let part = PartFileGuard::new(&dir, &stem, "mp4")?;
        if request.encoder == "software" {
            let tmp = TempDirGuard::new(data_dir, self.id)?;
            let prefix = tmp.0.join("pass");
            self.execute(
                build_compress_pass1_args(input, &plan, height, &prefix),
                duration,
                Stage::Pass1,
            )
            .await?;
            self.execute(
                build_compress_pass2_args(
                    input,
                    &plan,
                    height,
                    probe.has_audio,
                    &prefix,
                    &part.path,
                ),
                duration,
                Stage::Pass2,
            )
            .await?;
        } else {
            self.execute(
                build_compress_hw_args(input, codec, &plan, height, probe.has_audio, &part.path),
                duration,
                Stage::Hardware,
            )
            .await?;
        }
        self.check_cancelled()?;
        let file = part.finish(input, &stem, "mp4", None)?;
        result.total_output_bytes = file.size_bytes;
        result.outputs.push(file);
        result.encoder_used = Some(request.encoder);
        result.video_kbps = Some(plan.video_kbps);
        result.audio_kbps = Some(plan.audio_kbps);
        Ok(result)
    }
}
