use std::path::Path;

use tauri::State;
use tauri::ipc::Channel;

use crate::AppState;
use crate::error::AppResult;
use crate::queue::scheduler::ScheduleStatus;
use crate::queue::{
    BatchImportResponse, PostQueueAction, QueueAddRequest, QueueEvent, QueueExportResult,
    QueueItem, QueueSnapshot, QueueSummary,
};
use crate::storage::{self, DownloadArchiveStatus};
use crate::ytdlp::models::DownloadOptions;

#[tauri::command]
pub async fn get_download_archive_status(
    state: State<'_, AppState>,
) -> AppResult<DownloadArchiveStatus> {
    let path = state.download_archive_path()?;
    tokio::task::spawn_blocking(move || storage::inspect_download_archive(&path))
        .await
        .map_err(|err| crate::error::AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn clear_download_archive(state: State<'_, AppState>) -> AppResult<usize> {
    let path = state.download_archive_path()?;
    tokio::task::spawn_blocking(move || storage::clear_download_archive(&path))
        .await
        .map_err(|err| crate::error::AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn set_post_queue_action(
    action: PostQueueAction,
    state: State<'_, AppState>,
) -> AppResult<PostQueueAction> {
    state.queue.set_post_queue_action(action)
}

#[tauri::command]
pub async fn cancel_post_queue_action(state: State<'_, AppState>) -> AppResult<bool> {
    Ok(state.queue.cancel_post_queue_action())
}

#[tauri::command]
pub async fn list_queue(state: State<'_, AppState>) -> AppResult<Vec<QueueItem>> {
    state.queue.list_items()
}

#[tauri::command]
pub async fn get_queue_snapshot(state: State<'_, AppState>) -> AppResult<QueueSnapshot> {
    state.queue.snapshot()
}

#[tauri::command]
pub async fn add_queue_item(
    request: QueueAddRequest,
    state: State<'_, AppState>,
) -> AppResult<QueueItem> {
    state.queue.add_item(request)
}

#[tauri::command]
pub async fn add_queue_items(
    requests: Vec<QueueAddRequest>,
    state: State<'_, AppState>,
) -> AppResult<Vec<QueueItem>> {
    state.queue.add_items(requests)
}

#[tauri::command]
pub async fn import_queue_batch_text(
    text: String,
    options: Option<DownloadOptions>,
    state: State<'_, AppState>,
) -> AppResult<BatchImportResponse> {
    state.queue.import_batch_text(&text, options)
}

#[tauri::command]
pub async fn import_queue_batch_file(
    path: String,
    options: Option<DownloadOptions>,
    state: State<'_, AppState>,
) -> AppResult<BatchImportResponse> {
    state.queue.import_batch_file(Path::new(&path), options)
}

#[tauri::command]
pub async fn export_queue_batch_file(
    path: String,
    include_completed: Option<bool>,
    state: State<'_, AppState>,
) -> AppResult<QueueExportResult> {
    state
        .queue
        .export_batch_file(Path::new(&path), include_completed.unwrap_or(false))
}

#[tauri::command]
pub async fn import_queue_drop(
    paths: Vec<String>,
    text: Option<String>,
    options: Option<DownloadOptions>,
    state: State<'_, AppState>,
) -> AppResult<BatchImportResponse> {
    state.queue.import_drop(&paths, text.as_deref(), options)
}

#[tauri::command]
pub async fn remove_queue_item(item_id: String, state: State<'_, AppState>) -> AppResult<bool> {
    state.queue.remove_item(&item_id).await
}

#[tauri::command]
pub async fn clear_queue(
    only_finished: Option<bool>,
    state: State<'_, AppState>,
) -> AppResult<usize> {
    state.queue.clear(only_finished.unwrap_or(false)).await
}

#[tauri::command]
pub async fn reorder_queue(
    ordered_ids: Vec<String>,
    state: State<'_, AppState>,
) -> AppResult<Vec<QueueItem>> {
    state.queue.reorder(ordered_ids)
}

#[tauri::command]
pub async fn retry_queue_item(item_id: String, state: State<'_, AppState>) -> AppResult<QueueItem> {
    state.queue.retry_item(&item_id)
}

#[tauri::command]
pub async fn retry_failed_queue_items(state: State<'_, AppState>) -> AppResult<usize> {
    state.queue.retry_failed()
}

#[tauri::command]
pub async fn release_queue_item(item_id: String, state: State<'_, AppState>) -> AppResult<bool> {
    state.queue.release_item(&item_id).await
}

#[tauri::command]
pub async fn start_queue(state: State<'_, AppState>) -> AppResult<QueueSummary> {
    state.queue.start().await
}

#[tauri::command]
pub async fn stop_queue(state: State<'_, AppState>) -> AppResult<usize> {
    state.queue.stop().await
}

#[tauri::command]
pub async fn cancel_queue_item(item_id: String, state: State<'_, AppState>) -> AppResult<bool> {
    state.queue.cancel_item(&item_id)
}

#[tauri::command]
pub async fn subscribe_queue_events(
    on_event: Channel<QueueEvent>,
    state: State<'_, AppState>,
) -> AppResult<QueueSnapshot> {
    state.queue.attach_channel(on_event)
}

#[tauri::command]
pub async fn schedule_queue(
    time_input: String,
    state: State<'_, AppState>,
) -> AppResult<ScheduleStatus> {
    state.queue.schedule(&time_input)
}

#[tauri::command]
pub async fn cancel_queue_schedule(state: State<'_, AppState>) -> AppResult<bool> {
    Ok(state.queue.cancel_schedule())
}

#[tauri::command]
pub async fn get_queue_schedule(state: State<'_, AppState>) -> AppResult<ScheduleStatus> {
    Ok(state.queue.schedule_status())
}
