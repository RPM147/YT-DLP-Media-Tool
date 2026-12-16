pub mod io;
pub mod models;
pub mod preview;
pub mod queue;
pub mod service;
pub mod subtitle_parser;

#[cfg(test)]
mod tests;

pub use models::{
    DEFAULT_TRANSCRIPT_LANGUAGES, DEFAULT_TRANSCRIPT_OUTPUT_FORMAT,
    DEFAULT_TRANSCRIPT_PROGRESS_INTERVAL, MetadataVideoRow, RawVideoEntry, SubtitleType,
    TranscriptDirectorySearchHit, TranscriptDirectorySearchResult, TranscriptEvent,
    TranscriptJobRecord, TranscriptMergeExportRequest, TranscriptMergeExportResult,
    TranscriptOutputFormat, TranscriptPlannedItem, TranscriptPreviewFile, TranscriptPreviewResult,
    TranscriptProcessedItem, TranscriptProgress, TranscriptQueueAddRequest, TranscriptQueueItem,
    TranscriptQueueSnapshot, TranscriptQueueStatus, TranscriptQueueSummary, TranscriptReport,
    TranscriptRequest, TranscriptSearchMatch, TranscriptSkippedItem, TranscriptVideo, VideoAction,
    VideoSubtitleMetadata,
};
pub use preview::{
    MAX_MERGED_EXPORT_BYTES, estimate_token_count, export_merged_transcripts,
    list_transcript_files, read_transcript_preview, search_transcripts_in_dir,
    strip_leading_timestamps,
};
pub use queue::TranscriptQueueManager;
pub use service::{
    CliYtDlpTranscriptAdapter, TranscriptService, TranscriptServiceHooks, TranscriptYtDlpAdapter,
    validate_transcript_request,
};
