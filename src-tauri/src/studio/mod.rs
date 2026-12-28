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
use crate::speech::SpeechManager;
use crate::ytdlp::models::ChapterInfo;
use crate::ytdlp::{
    ActiveDownloadGuard as ActiveStudioJobGuard, ActiveDownloads as ActiveStudioJobs,
};

pub use ffmpeg::*;
use paths::{PartFileGuard, TempDirGuard};
pub use paths::{
    escape_concat_path, sanitize_windows_filename, validate_media_input_path, validate_output_dir,
    validate_subtitle_input_path,
};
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
    pub rotation: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_duration_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_time_base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_time_base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_sample_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_channels: Option<u32>,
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
pub enum TrimClipMode {
    Lossless,
    Reencode,
    Gif,
    Webp,
    Snapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrimClipRequest {
    pub input_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_name: Option<String>,
    pub start_seconds: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_seconds: Option<f64>,
    pub mode: TrimClipMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gif_fps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gif_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gif_loop: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioExtractFormat {
    Mp3,
    Opus,
    Flac,
    M4a,
    Wav,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AudioExtractRequest {
    pub input_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_name: Option<String>,
    pub format: AudioExtractFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    pub normalize_loudness: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_lufs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SubtitleApplyMode {
    Soft,
    Hard,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtitleCreateRequest {
    pub input_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtitleApplyRequest {
    pub input_path: String,
    pub subtitle_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_name: Option<String>,
    pub mode: SubtitleApplyMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConcatMode {
    Lossless,
    Reencode,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConcatClipsRequest {
    pub input_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_name: Option<String>,
    pub mode: ConcatMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StudioJobKind {
    ChapterSplit,
    CompressTarget,
    TrimClip,
    AudioExtract,
    SubtitleCreate,
    SubtitleApply,
    ConcatClips,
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
    pub detected_language: Option<String>,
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
    speech: Arc<SpeechManager>,
    sleep_inhibitor: Arc<SleepInhibitor>,
    active_jobs: ActiveStudioJobs,
}

enum Work {
    Split(ChapterSplitRequest),
    Compress(CompressTargetRequest),
    TrimClip(TrimClipRequest),
    AudioExtract(AudioExtractRequest),
    SubtitleCreate(SubtitleCreateRequest),
    SubtitleApply(SubtitleApplyRequest),
    ConcatClips(ConcatClipsRequest),
}

impl StudioManager {
    pub fn new(
        data_dir: PathBuf,
        speech: Arc<SpeechManager>,
        sleep_inhibitor: Arc<SleepInhibitor>,
    ) -> Self {
        Self {
            data_dir,
            speech,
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

    pub async fn trim_media_clip(
        &self,
        ffprobe: &Path,
        ffmpeg: &Path,
        request: TrimClipRequest,
        emit: impl FnMut(StudioEvent) + Send,
    ) -> AppResult<StudioJobResult> {
        self.run(ffprobe, ffmpeg, Work::TrimClip(request), emit)
            .await
    }

    pub async fn extract_media_audio(
        &self,
        ffprobe: &Path,
        ffmpeg: &Path,
        request: AudioExtractRequest,
        emit: impl FnMut(StudioEvent) + Send,
    ) -> AppResult<StudioJobResult> {
        self.run(ffprobe, ffmpeg, Work::AudioExtract(request), emit)
            .await
    }

    pub async fn create_media_subtitles(
        &self,
        ffprobe: &Path,
        ffmpeg: &Path,
        request: SubtitleCreateRequest,
        emit: impl FnMut(StudioEvent) + Send,
    ) -> AppResult<StudioJobResult> {
        self.run(ffprobe, ffmpeg, Work::SubtitleCreate(request), emit)
            .await
    }

    pub async fn apply_media_subtitles(
        &self,
        ffprobe: &Path,
        ffmpeg: &Path,
        request: SubtitleApplyRequest,
        emit: impl FnMut(StudioEvent) + Send,
    ) -> AppResult<StudioJobResult> {
        self.run(ffprobe, ffmpeg, Work::SubtitleApply(request), emit)
            .await
    }

    pub async fn concat_media_clips(
        &self,
        ffprobe: &Path,
        ffmpeg: &Path,
        request: ConcatClipsRequest,
        emit: impl FnMut(StudioEvent) + Send,
    ) -> AppResult<StudioJobResult> {
        self.run(ffprobe, ffmpeg, Work::ConcatClips(request), emit)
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
            Work::TrimClip(r) => r.job_id.take(),
            Work::AudioExtract(r) => r.job_id.take(),
            Work::SubtitleCreate(r) => r.job_id.take(),
            Work::SubtitleApply(r) => r.job_id.take(),
            Work::ConcatClips(r) => r.job_id.take(),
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
            match work {
                Work::Split(r) => {
                    let probe = job.probe(ffprobe, &r.input_path).await?;
                    job.split(probe, r).await
                }
                Work::Compress(r) => {
                    let probe = job.probe(ffprobe, &r.input_path).await?;
                    job.compress(probe, r, &self.data_dir).await
                }
                Work::TrimClip(r) => {
                    let probe = job.probe(ffprobe, &r.input_path).await?;
                    let plan = build_trim_clip_args(&probe, &r)?;
                    job.render(
                        &[probe],
                        StudioJobKind::TrimClip,
                        (r.output_dir, r.output_name),
                        plan,
                        None,
                        None,
                    )
                    .await
                }
                Work::AudioExtract(r) => {
                    let probe = job.probe(ffprobe, &r.input_path).await?;
                    let (plan, measurement) = build_audio_extract_args(&probe, &r)?;
                    job.render(
                        &[probe],
                        StudioJobKind::AudioExtract,
                        (r.output_dir, r.output_name),
                        plan,
                        None,
                        measurement,
                    )
                    .await
                }
                Work::SubtitleCreate(r) => {
                    self.speech.ready_model()?;
                    let probe = job.probe(ffprobe, &r.input_path).await?;
                    job.create_subtitles(probe, r.language.as_deref(), &self.speech)
                        .await
                }
                Work::SubtitleApply(r) => {
                    let probe = job.probe(ffprobe, &r.input_path).await?;
                    job.subtitles(probe, r, &self.data_dir).await
                }
                Work::ConcatClips(r) => job.concat(ffprobe, r, &self.data_dir).await,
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

#[derive(Clone, Copy)]
enum Stage<'a> {
    Chapter {
        index: usize,
        total: usize,
        title: &'a str,
    },
    Pass1,
    Pass2,
    Hardware,
    Single(&'static str),
    Snapshot(f64),
    LoudnormPass1,
    LoudnormPass2,
}

fn subtitle_utf8<'a>(bytes: &'a [u8], language: Option<&str>) -> std::borrow::Cow<'a, str> {
    use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
    if let Some((encoding, len)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding.decode_without_bom_handling(&bytes[len..]).0;
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.into();
    }
    let tld = language
        .is_some_and(|lang| lang.eq_ignore_ascii_case("tr") || lang.eq_ignore_ascii_case("tur"))
        .then_some(b"tr".as_slice());
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    detector
        .guess(tld, Utf8Detection::Deny)
        .decode_without_bom_handling(bytes)
        .0
}

impl Job<'_> {
    async fn probe(&mut self, ffprobe: &Path, path: &str) -> AppResult<MediaProbeInfo> {
        self.check_cancelled()?;
        let info = probe_media_file(ffprobe, path, Some(self.cancel.clone())).await?;
        self.check_cancelled()?;
        Ok(info)
    }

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
            detected_language: None,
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
        self.execute_spec(ProcessSpec::new(self.ffmpeg).args(args), duration, stage)
            .await?;
        Ok(())
    }

    async fn execute_spec(
        &mut self,
        spec: ProcessSpec,
        duration: f64,
        stage: Stage<'_>,
    ) -> AppResult<Vec<String>> {
        self.check_cancelled()?;
        let spec = spec.max_captured_lines(if matches!(stage, Stage::LoudnormPass1) {
            256
        } else {
            32
        });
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
                Stage::Single(name) => (name, p, None, None, None),
                Stage::Snapshot(_) => ("trim_clip", p, None, None, None),
                Stage::LoudnormPass1 => ("loudnorm_pass1", p * 0.45, None, None, None),
                Stage::LoudnormPass2 => ("loudnorm_pass2", 45. + p * 0.55, None, None, None),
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
        Ok(output.stderr)
    }

    async fn render(
        &mut self,
        probes: &[MediaProbeInfo],
        kind: StudioJobKind,
        output: (Option<String>, Option<String>),
        mut plan: RenderPlan,
        temp: Option<TempDirGuard>,
        measurement: Option<LoudnormMeasurement>,
    ) -> AppResult<StudioJobResult> {
        let first = probes
            .first()
            .ok_or_else(|| AppError::Validation("Missing input clip".into()))?;
        let canonical_inputs: Vec<_> = probes.iter().map(|p| Path::new(&p.path)).collect();
        let size = probes
            .iter()
            .try_fold(0u64, |sum, p| sum.checked_add(p.size_bytes))
            .ok_or_else(|| AppError::Validation("Total input size is too large".into()))?;
        let input = Path::new(&first.path);
        let (output_dir, output_name) = output;
        let dir = validate_output_dir(output_dir.as_deref(), parent(input)?)?;
        if let Some(tmp) = &temp
            && dir.starts_with(dunce::canonicalize(&tmp.0)?)
        {
            return Err(AppError::Validation(
                "Output cannot be stored in the job's temporary directory".into(),
            ));
        }
        let ext = &plan.ext;
        let name = output_name.as_deref().unwrap_or_default().trim();
        let name = name
            .rsplit_once('.')
            .filter(|(_, suffix)| suffix.eq_ignore_ascii_case(ext))
            .map_or(name, |(s, _)| s);
        let fallback = input.file_stem().unwrap_or_default().to_string_lossy();
        let stem = sanitize_windows_filename(name, &fallback, 110);
        let mut result = self.start(kind, 1, first, &dir);
        result.input_size_bytes = size;
        let part = PartFileGuard::new(&dir, &stem, ext)?;
        if let Some(mut pass) = measurement {
            let spec = ProcessSpec::new(self.ffmpeg).args(std::mem::take(&mut pass.args));
            let stderr = self
                .execute_spec(spec, plan.duration, Stage::LoudnormPass1)
                .await?;
            let filter = pass.output_filter(parse_loudnorm_stats(&stderr));
            plan.args.extend(["-af".into(), filter]);
        }
        plan.args.push(part.path.display().to_string());
        let mut spec = ProcessSpec::new(self.ffmpeg).args(plan.args);
        if let Some(tmp) = &temp
            && kind == StudioJobKind::SubtitleApply
        {
            spec = spec.cwd(&tmp.0);
        }
        self.execute_spec(spec, plan.duration, plan.stage).await?;
        // A successful seek past the last frame can leave the reserved part empty.
        if let Stage::Snapshot(seek) = plan.stage
            && (!part.path.try_exists()? || part.path.metadata()?.len() == 0)
        {
            let mut retry = snapshot_args(&first.path, ext, seek, true);
            retry.push(part.path.display().to_string());
            self.execute(retry, plan.duration, plan.stage).await?;
        }
        let file = part.finish_excluding(&canonical_inputs, &stem, ext, None)?;
        result.total_output_bytes = file.size_bytes;
        result.outputs.push(file);
        Ok(result)
    }

    async fn create_subtitles(
        &mut self,
        probe: MediaProbeInfo,
        language: Option<&str>,
        speech: &SpeechManager,
    ) -> AppResult<StudioJobResult> {
        if !probe.has_audio {
            return Err(AppError::Validation(
                "Subtitle creation requires an audio stream".into(),
            ));
        }
        let input = Path::new(&probe.path);
        let dir = parent(input)?;
        let mut result = self.start(StudioJobKind::SubtitleCreate, 1, &probe, dir);
        let mut progress = |stage: &str, percent: u8| {
            (self.emit)(StudioEvent::Progress {
                job_id: self.id.into(),
                stage: stage.into(),
                percent: percent.into(),
                speed_text: None,
                current_index: None,
                total_count: None,
                current_label: None,
            });
        };
        if speech.busy() {
            progress("subtitle_wait", 0);
        }
        let recognized = speech
            .transcribe(input, language, self.ffmpeg, self.cancel.clone(), |p| {
                progress("subtitle_create", p)
            })
            .await?;
        self.check_cancelled()?;
        let recognized =
            recognized.ok_or_else(|| AppError::Validation("No speech was detected".into()))?;
        let name = input.file_stem().unwrap_or_default().to_string_lossy();
        let stem = format!(
            "{}.{}",
            sanitize_windows_filename(&name, "Subtitles", 110),
            sanitize_windows_filename(&recognized.language, "und", 12)
        );
        let part = PartFileGuard::new(dir, &stem, "srt")?;
        let text = std::fs::read_to_string(&recognized.srt_path)?;
        std::fs::write(&part.path, text.trim_start_matches('\u{feff}'))?;
        self.check_cancelled()?;
        let file = part.finish(input, &stem, "srt", None)?;
        result.total_output_bytes = file.size_bytes;
        result.outputs.push(file);
        result.detected_language = Some(recognized.language);
        Ok(result)
    }

    async fn subtitles(
        &mut self,
        probe: MediaProbeInfo,
        r: SubtitleApplyRequest,
        data_dir: &Path,
    ) -> AppResult<StudioJobResult> {
        let subtitle = validate_subtitle_input_path(&r.subtitle_path)?;
        let lang = r.language.as_deref();
        let ext = subtitle
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let temp = TempDirGuard::new(data_dir, self.id)?;
        let copy = dunce::canonicalize(&temp.0)?.join(format!("sub.{ext}"));
        let plan = match r.mode {
            SubtitleApplyMode::Soft => build_subtitle_soft_args(&probe, &copy, lang)?,
            SubtitleApplyMode::Hard => build_subtitle_hard_args(&probe, &ext, lang)?,
        };
        tokio::task::spawn_blocking(move || {
            let bytes = std::fs::read(subtitle)?;
            let text = subtitle_utf8(&bytes, r.language.as_deref());
            std::fs::write(copy, text.as_bytes())
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??;
        self.check_cancelled()?;
        self.render(
            &[probe],
            StudioJobKind::SubtitleApply,
            (r.output_dir, r.output_name),
            plan,
            Some(temp),
            None,
        )
        .await
    }

    async fn concat(
        &mut self,
        ffprobe: &Path,
        r: ConcatClipsRequest,
        data_dir: &Path,
    ) -> AppResult<StudioJobResult> {
        validate_clip_count(r.input_paths.len())?;
        let mut probes = Vec::with_capacity(r.input_paths.len());
        for input in &r.input_paths {
            probes.push(self.probe(ffprobe, input).await?);
        }
        let (plan, temp) = match r.mode {
            ConcatMode::Lossless => {
                let tmp = TempDirGuard::new(data_dir, self.id)?;
                let path = tmp.0.join("concat.txt");
                let mut lines = String::new();
                for p in &probes {
                    let escaped = escape_concat_path(Path::new(&p.path))?;
                    lines.push_str(&format!("file '{escaped}'\n"));
                }
                std::fs::write(&path, lines)?;
                (build_concat_lossless_args(&probes, &path)?, Some(tmp))
            }
            ConcatMode::Reencode => (build_concat_reencode_args(&probes)?, None),
        };
        self.render(
            &probes,
            StudioJobKind::ConcatClips,
            (r.output_dir, r.output_name),
            plan,
            temp,
            None,
        )
        .await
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
                build_chapter_split_args(&probe, chapter, i + 1, probe.chapters.len(), &part.path);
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
