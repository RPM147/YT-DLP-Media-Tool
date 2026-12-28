use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::storage::AppSettings;
pub use crate::storage::db::TranscriptJobRecord;
use crate::ytdlp::models::CookieSource;

pub const DEFAULT_TRANSCRIPT_LANGUAGES: [&str; 4] = ["en", "en-US", "en-GB", "en-orig"];
pub const DEFAULT_TRANSCRIPT_OUTPUT_FORMAT: TranscriptOutputFormat = TranscriptOutputFormat::Both;
pub const DEFAULT_TRANSCRIPT_PROGRESS_INTERVAL: u32 = 10;

/// Supported transcript output formats matching `legacy-python/core/transcripts/models.py`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptOutputFormat {
    #[default]
    Both,
    Txt,
    Md,
}

impl TranscriptOutputFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::Txt => "txt",
            Self::Md => "md",
        }
    }

    pub const fn includes_txt(self) -> bool {
        matches!(self, Self::Both | Self::Txt)
    }

    pub const fn includes_md(self) -> bool {
        matches!(self, Self::Both | Self::Md)
    }
}

impl fmt::Display for TranscriptOutputFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TranscriptOutputFormat {
    type Err = AppError;

    fn from_str(raw: &str) -> AppResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "both" => Ok(Self::Both),
            "txt" => Ok(Self::Txt),
            "md" => Ok(Self::Md),
            _ => Err(AppError::Validation(
                "output_format must be one of: both, txt, md.".to_string(),
            )),
        }
    }
}

/// Subtitle source track type selected by the subtitle picker.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SubtitleType {
    Manual,
    Auto,
    Speech,
}

impl SubtitleType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
            Self::Speech => "speech",
        }
    }
}

impl fmt::Display for SubtitleType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Resume/repair action planned for a single video during transcript archiving.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VideoAction {
    Skip,
    Repair,
    Process,
}

impl VideoAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::Repair => "repair",
            Self::Process => "process",
        }
    }
}

impl fmt::Display for VideoAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle state of an item persisted in SQLite `transcript_queue`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptQueueStatus {
    Queued,
    Running,
    Done,
    Error,
    Cancelled,
}

impl TranscriptQueueStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_db_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "done" | "completed" => Self::Done,
            "error" | "failed" => Self::Error,
            "cancelled" | "canceled" => Self::Cancelled,
            _ => Self::Queued,
        }
    }
}

/// Inputs for one transcript archiving job.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TranscriptRequest {
    pub url: String,
    pub output_dir: String,
    pub languages: Vec<String>,
    pub manual_only: bool,
    pub auto_fallback: bool,
    #[serde(default)]
    pub speech_fallback: bool,
    pub keep_cues: bool,
    pub dry_run: bool,
    pub force: bool,
    pub delay: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_videos: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_index: Option<usize>,
    pub retries: u32,
    pub retry_delay: f64,
    pub output_format: TranscriptOutputFormat,
    pub timestamps: bool,
    pub metadata_only: bool,
    pub progress_interval: u32,
    pub cookie_source: CookieSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

impl Default for TranscriptRequest {
    fn default() -> Self {
        Self {
            url: String::new(),
            output_dir: String::new(),
            languages: DEFAULT_TRANSCRIPT_LANGUAGES
                .iter()
                .map(|lang| (*lang).to_string())
                .collect(),
            manual_only: false,
            auto_fallback: true,
            speech_fallback: false,
            keep_cues: false,
            dry_run: false,
            force: false,
            delay: 0.5,
            max_videos: None,
            start_index: None,
            end_index: None,
            retries: 3,
            retry_delay: 2.0,
            output_format: DEFAULT_TRANSCRIPT_OUTPUT_FORMAT,
            timestamps: false,
            metadata_only: false,
            progress_interval: DEFAULT_TRANSCRIPT_PROGRESS_INTERVAL,
            cookie_source: CookieSource::None,
            job_id: None,
        }
    }
}

impl TranscriptRequest {
    /// Builds a request seeded with persisted user transcript defaults from `AppSettings`.
    pub fn from_settings(url: impl Into<String>, settings: &AppSettings) -> Self {
        let parsed_languages: Vec<String> = settings
            .transcript_languages
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
        let languages = if parsed_languages.is_empty() {
            DEFAULT_TRANSCRIPT_LANGUAGES
                .iter()
                .map(|lang| (*lang).to_string())
                .collect()
        } else {
            parsed_languages
        };

        let output_format = TranscriptOutputFormat::from_str(&settings.transcript_output_format)
            .unwrap_or_default();

        Self {
            url: url.into(),
            output_dir: settings.transcript_output_path.clone(),
            languages,
            manual_only: settings.transcript_manual_only,
            auto_fallback: settings.transcript_auto_fallback,
            speech_fallback: settings.transcript_speech_fallback,
            keep_cues: settings.transcript_keep_cues,
            dry_run: false,
            force: false,
            delay: settings.transcript_delay,
            max_videos: None,
            start_index: None,
            end_index: None,
            retries: settings.transcript_retries.max(1),
            retry_delay: settings.transcript_retry_delay,
            output_format,
            timestamps: settings.transcript_timestamps,
            metadata_only: settings.transcript_metadata_only,
            progress_interval: settings.transcript_progress_interval.max(1),
            cookie_source: CookieSource::None,
            job_id: None,
        }
    }

    /// Returns a copy with trimmed, non-empty languages (mirroring legacy `__post_init__`).
    pub fn normalized(&self) -> Self {
        let mut copy = self.clone();
        copy.languages = copy
            .languages
            .into_iter()
            .map(|lang| lang.trim().to_string())
            .filter(|lang| !lang.is_empty())
            .collect();
        copy
    }

    pub fn output_path(&self) -> PathBuf {
        PathBuf::from(self.output_dir.trim())
    }
}

/// Raw video row returned by a `TranscriptYtDlpAdapter::list_videos` call.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RawVideoEntry {
    #[serde(skip)]
    pub live_or_upcoming: bool,
    #[serde(skip)]
    pub over_speech_limit: bool,
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_date: Option<String>,
}

/// Selected video row normalized for transcript processing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptVideo {
    #[serde(skip)]
    pub live_or_upcoming: bool,
    #[serde(skip)]
    pub over_speech_limit: bool,
    pub index: usize,
    #[serde(rename = "id")]
    pub video_id: String,
    pub title: String,
    pub url: String,
    pub upload_date: Option<String>,
}

impl TranscriptVideo {
    pub fn from_entry(index: usize, entry: &RawVideoEntry) -> Self {
        let video_id = entry.id.clone();
        let title = if !entry.title.is_empty() {
            entry.title.clone()
        } else if !video_id.is_empty() {
            video_id.clone()
        } else {
            "untitled".to_string()
        };
        let url = if !entry.url.is_empty() {
            entry.url.clone()
        } else {
            format!("https://www.youtube.com/watch?v={video_id}")
        };
        Self {
            index,
            video_id,
            title,
            url,
            upload_date: entry.upload_date.clone(),
            live_or_upcoming: entry.live_or_upcoming,
            over_speech_limit: entry.over_speech_limit,
        }
    }
}

/// Video metadata row emitted in `videos.json`, `videos.csv`, and metadata-only reports.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MetadataVideoRow {
    pub index: usize,
    #[serde(rename = "id")]
    pub video_id: String,
    pub title: String,
    pub url: String,
    pub upload_date: String,
}

/// Available subtitle language catalogs and video metadata returned by `fetch_metadata`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct VideoSubtitleMetadata {
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub live_or_upcoming: bool,
    #[serde(default)]
    pub over_speech_limit: bool,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploader: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_date: Option<String>,
    #[serde(default)]
    pub subtitles: Vec<String>,
    #[serde(default)]
    pub automatic_captions: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// One successfully written transcript entry (legacy report schema compatible).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptProcessedItem {
    pub index: usize,
    #[serde(rename = "id")]
    pub video_id: String,
    pub title: String,
    pub url: String,
    pub upload_date: String,
    pub basename: String,
    pub subtitle_lang: String,
    pub subtitle_type: SubtitleType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txt_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md_file: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub partial_repaired: bool,
}

/// One skipped transcript entry (legacy report schema compatible).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptSkippedItem {
    pub index: usize,
    #[serde(rename = "id")]
    pub video_id: String,
    pub title: String,
    pub url: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txt_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md_file: Option<String>,
}

/// Planned action recorded for each video during `dry_run`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptPlannedItem {
    pub index: usize,
    #[serde(rename = "id")]
    pub video_id: String,
    pub title: String,
    pub url: String,
    pub action: VideoAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub basename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forced: Option<bool>,
}

/// Live progress update emitted per processed/skipped/planned video.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptProgress {
    pub index: usize,
    pub total: usize,
    pub global_index: usize,
    pub video_id: String,
    pub title: String,
    pub action: String,
    pub message: String,
}

/// Unified typed report returned by `TranscriptService::process` and persisted to `report.json`,
/// preserving 100% JSON schema parity across normal, dry-run, and metadata-only modes.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptReport {
    pub channel_url: String,
    pub channel_name: String,
    pub total_channel_videos: usize,
    pub total_videos: usize,
    pub start_index: Option<usize>,
    pub end_index: Option<usize>,
    pub max_videos: Option<usize>,
    pub languages: Vec<String>,
    pub manual_only: bool,
    pub auto_fallback: bool,
    pub keep_cues: bool,
    pub dry_run: bool,
    pub forced: bool,
    pub retries: u32,
    pub output_format: TranscriptOutputFormat,
    pub timestamps: bool,
    pub metadata_only: bool,
    pub progress_interval: u32,
    pub output_path: String,

    // Normal & dry-run fields
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_videos: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_finished_at: Option<String>,

    // Normal run fields
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processed_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_repaired_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_skipped_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_report_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cumulative_report_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_report_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processed: Option<Vec<TranscriptProcessedItem>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped: Option<Vec<TranscriptSkippedItem>>,

    // Dry-run fields
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub would_process_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub would_skip_existing_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub would_repair_partial_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub would_write_files: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planned: Option<Vec<TranscriptPlannedItem>>,

    // Metadata-only fields
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub videos_json_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub videos_csv_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub videos: Option<Vec<MetadataVideoRow>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub would_write_metadata_files: Option<bool>,
}

/// Hydrated item persisted in SQLite `transcript_queue`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptQueueItem {
    pub id: String,
    pub url: String,
    pub request: TranscriptRequest,
    pub status: TranscriptQueueStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_msg: Option<String>,
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
}

/// Request payload for enqueueing a URL into the sequential transcript queue.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptQueueAddRequest {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<TranscriptRequest>,
}

/// Aggregate counters and execution state for the sequential transcript queue.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptQueueSummary {
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_item_id: Option<String>,
    pub total: usize,
    pub queued: usize,
    pub running_count: usize,
    pub done: usize,
    pub error: usize,
    pub cancelled: usize,
}

/// Full transcript queue state snapshot returned on initial subscribe or reconnect.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TranscriptQueueSnapshot {
    pub summary: TranscriptQueueSummary,
    pub items: Vec<TranscriptQueueItem>,
    pub recent_jobs: Vec<TranscriptJobRecord>,
}

/// Live streaming events emitted over `tauri::ipc::Channel<TranscriptEvent>`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum TranscriptEvent {
    Snapshot {
        summary: TranscriptQueueSummary,
        items: Vec<TranscriptQueueItem>,
        recent_jobs: Vec<TranscriptJobRecord>,
    },
    QueueStarted {
        queued_count: usize,
    },
    QueueStopped {
        requeued_count: usize,
    },
    QueueCompleted {
        completed_count: usize,
        failed_count: usize,
        cancelled_count: usize,
    },
    ItemAdded {
        item: Box<TranscriptQueueItem>,
    },
    ItemRemoved {
        item_id: String,
    },
    QueueReordered {
        ordered_ids: Vec<String>,
    },
    QueueCleared {
        removed_count: usize,
    },
    ItemStatusChanged {
        item_id: String,
        status: TranscriptQueueStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_msg: Option<String>,
    },
    ItemProgress {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
        progress: TranscriptProgress,
    },
    ItemLog {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
        line: String,
    },
    ItemCompleted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
        report: Box<TranscriptReport>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        job: Option<Box<TranscriptJobRecord>>,
    },
    ItemFailed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
        error_code: String,
        error_msg: String,
    },
    ItemCancelled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_id: Option<String>,
    },
}

/// Metadata summary for one `.txt` or `.md` transcript file discovered in an output directory.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptPreviewFile {
    pub path: String,
    pub relative_path: String,
    pub file_name: String,
    pub basename: String,
    pub format: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_id: Option<String>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_date: Option<String>,
    pub timestamps: bool,
    pub size_bytes: u64,
}

/// Single in-text search match within a transcript preview.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptSearchMatch {
    pub line_number: usize,
    pub column_start: usize,
    pub column_end: usize,
    pub line_text: String,
    pub snippet: String,
}

/// Full preview result returned when reading and optionally searching a transcript file.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptPreviewResult {
    pub file: TranscriptPreviewFile,
    pub content: String,
    pub body: String,
    pub frontmatter: BTreeMap<String, String>,
    pub line_count: usize,
    pub word_count: usize,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    pub matches: Vec<TranscriptSearchMatch>,
    pub total_matches: usize,
}

/// Per-file hit returned when searching across all transcript files in an output directory.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptDirectorySearchHit {
    pub file: TranscriptPreviewFile,
    pub match_count: usize,
    pub matches: Vec<TranscriptSearchMatch>,
}

/// Aggregated cross-file search result for a transcript output directory.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptDirectorySearchResult {
    pub root_dir: String,
    pub query: String,
    pub case_sensitive: bool,
    pub files_scanned: usize,
    pub total_matches: usize,
    pub hits: Vec<TranscriptDirectorySearchHit>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptMergeExportRequest {
    pub root_dir: String,
    pub output_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_paths: Option<Vec<String>>,
    #[serde(default)]
    pub strip_timestamps: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranscriptMergeExportResult {
    pub path: String,
    pub video_count: usize,
    pub total_words: usize,
    pub estimated_tokens: usize,
    pub skipped_duplicates: usize,
}
