use std::path::Path;

use tauri::State;
use tauri::ipc::Channel;

use crate::AppState;
use crate::error::AppResult;
use crate::transcripts::{
    TranscriptDirectorySearchResult, TranscriptEvent, TranscriptJobRecord, TranscriptPreviewFile,
    TranscriptPreviewResult, TranscriptQueueAddRequest, TranscriptQueueItem,
    TranscriptQueueSnapshot, TranscriptQueueSummary, TranscriptReport, TranscriptRequest,
    list_transcript_files as preview_list_files, read_transcript_preview as preview_read_file,
    search_transcripts_in_dir as preview_search_dir,
};

#[tauri::command]
pub async fn run_transcript(
    request: TranscriptRequest,
    on_event: Channel<TranscriptEvent>,
    state: State<'_, AppState>,
) -> AppResult<TranscriptReport> {
    state
        .transcript_queue
        .run_single(request, Some(on_event))
        .await
}

#[tauri::command]
pub async fn cancel_transcript_run(job_id: String, state: State<'_, AppState>) -> AppResult<bool> {
    state.transcript_queue.cancel_single_run(&job_id)
}

#[tauri::command]
pub async fn list_transcript_queue(
    state: State<'_, AppState>,
) -> AppResult<Vec<TranscriptQueueItem>> {
    state.transcript_queue.list_items()
}

#[tauri::command]
pub async fn get_transcript_queue_snapshot(
    state: State<'_, AppState>,
) -> AppResult<TranscriptQueueSnapshot> {
    state.transcript_queue.snapshot()
}

#[tauri::command]
pub async fn add_transcript_queue_item(
    request: TranscriptQueueAddRequest,
    state: State<'_, AppState>,
) -> AppResult<TranscriptQueueItem> {
    state.transcript_queue.add_item(request)
}

#[tauri::command]
pub async fn add_transcript_queue_items(
    requests: Vec<TranscriptQueueAddRequest>,
    state: State<'_, AppState>,
) -> AppResult<Vec<TranscriptQueueItem>> {
    state.transcript_queue.add_items(requests)
}

#[tauri::command]
pub async fn remove_transcript_queue_item(
    item_id: String,
    state: State<'_, AppState>,
) -> AppResult<bool> {
    state.transcript_queue.remove_item(&item_id).await
}

#[tauri::command]
pub async fn clear_transcript_queue(
    only_finished: Option<bool>,
    state: State<'_, AppState>,
) -> AppResult<usize> {
    state
        .transcript_queue
        .clear(only_finished.unwrap_or(false))
        .await
}

#[tauri::command]
pub async fn reorder_transcript_queue(
    ordered_ids: Vec<String>,
    state: State<'_, AppState>,
) -> AppResult<Vec<TranscriptQueueItem>> {
    state.transcript_queue.reorder(ordered_ids)
}

#[tauri::command]
pub async fn retry_transcript_queue_item(
    item_id: String,
    state: State<'_, AppState>,
) -> AppResult<TranscriptQueueItem> {
    state.transcript_queue.retry_item(&item_id)
}

#[tauri::command]
pub async fn retry_failed_transcript_queue_items(state: State<'_, AppState>) -> AppResult<usize> {
    state.transcript_queue.retry_failed()
}

#[tauri::command]
pub async fn start_transcript_queue(
    state: State<'_, AppState>,
) -> AppResult<TranscriptQueueSummary> {
    state.transcript_queue.start().await
}

#[tauri::command]
pub async fn stop_transcript_queue(state: State<'_, AppState>) -> AppResult<usize> {
    state.transcript_queue.stop().await
}

#[tauri::command]
pub async fn cancel_transcript_queue_item(
    item_id: String,
    state: State<'_, AppState>,
) -> AppResult<bool> {
    state.transcript_queue.cancel_item(&item_id)
}

#[tauri::command]
pub async fn subscribe_transcript_events(
    on_event: Channel<TranscriptEvent>,
    state: State<'_, AppState>,
) -> AppResult<TranscriptQueueSnapshot> {
    state.transcript_queue.attach_channel(on_event)
}

#[tauri::command]
pub async fn list_transcript_jobs(
    query: Option<String>,
    limit: Option<u32>,
    state: State<'_, AppState>,
) -> AppResult<Vec<TranscriptJobRecord>> {
    state.transcript_queue.list_jobs(query.as_deref(), limit)
}

#[tauri::command]
pub async fn delete_transcript_job(job_id: String, state: State<'_, AppState>) -> AppResult<bool> {
    state.transcript_queue.delete_job(&job_id)
}

#[tauri::command]
pub async fn clear_transcript_jobs(state: State<'_, AppState>) -> AppResult<usize> {
    state.transcript_queue.clear_jobs()
}

#[tauri::command]
pub async fn export_merged_transcripts(
    request: crate::transcripts::TranscriptMergeExportRequest,
) -> AppResult<crate::transcripts::TranscriptMergeExportResult> {
    tokio::task::spawn_blocking(move || crate::transcripts::export_merged_transcripts(&request))
        .await
        .map_err(|err| crate::error::AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn list_transcript_files(root_dir: String) -> AppResult<Vec<TranscriptPreviewFile>> {
    let dir = root_dir.trim().to_string();
    tokio::task::spawn_blocking(move || preview_list_files(Path::new(&dir)))
        .await
        .map_err(|err| {
            crate::error::AppError::Internal(format!("Preview task join error: {err}"))
        })?
}

#[tauri::command]
pub async fn read_transcript_preview(
    file_path: String,
    root_dir: Option<String>,
    query: Option<String>,
    case_sensitive: Option<bool>,
    max_bytes: Option<usize>,
) -> AppResult<TranscriptPreviewResult> {
    let path = file_path.trim().to_string();
    let root = root_dir
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let cs = case_sensitive.unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        preview_read_file(
            Path::new(&path),
            root.as_deref().map(Path::new),
            query.as_deref(),
            cs,
            max_bytes,
        )
    })
    .await
    .map_err(|err| crate::error::AppError::Internal(format!("Preview task join error: {err}")))?
}

#[tauri::command]
pub async fn search_transcripts(
    root_dir: String,
    query: String,
    case_sensitive: Option<bool>,
    format_filter: Option<String>,
    max_hits: Option<usize>,
) -> AppResult<TranscriptDirectorySearchResult> {
    let dir = root_dir.trim().to_string();
    let cs = case_sensitive.unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        preview_search_dir(
            Path::new(&dir),
            &query,
            cs,
            format_filter.as_deref(),
            max_hits,
        )
    })
    .await
    .map_err(|err| crate::error::AppError::Internal(format!("Search task join error: {err}")))?
}
