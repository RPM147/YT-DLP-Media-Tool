pub mod player;
pub mod queue;
pub mod transcripts;
pub mod ytdlp;

pub use player::{launch_ffplay, resolve_player_preview};
pub use queue::{
    add_queue_item, add_queue_items, cancel_queue_item, cancel_queue_schedule, clear_queue,
    get_queue_schedule, get_queue_snapshot, import_queue_batch_file, import_queue_batch_text,
    import_queue_drop, list_queue, remove_queue_item, reorder_queue, retry_failed_queue_items,
    retry_queue_item, schedule_queue, start_queue, stop_queue, subscribe_queue_events,
};
pub use transcripts::{
    add_transcript_queue_item, add_transcript_queue_items, cancel_transcript_queue_item,
    cancel_transcript_run, clear_transcript_jobs, clear_transcript_queue, delete_transcript_job,
    get_transcript_queue_snapshot, list_transcript_files, list_transcript_jobs,
    list_transcript_queue, read_transcript_preview, remove_transcript_queue_item,
    reorder_transcript_queue, retry_failed_transcript_queue_items, retry_transcript_queue_item,
    run_transcript, search_transcripts, start_transcript_queue, stop_transcript_queue,
    subscribe_transcript_events,
};
pub use ytdlp::{
    cancel_download, detect_browser_profiles, download_media, get_info, get_playlist_entries,
    search_youtube,
};

use tauri::State;

use crate::error::AppResult;
use crate::storage::AppSettings;
use crate::storage::db::HistoryEntry;
use crate::tools::updater::ToolInstallResult;
use crate::tools::{ToolKind, ToolsStatusReport};
use crate::{AppInfo, AppState, build_app_info};

#[tauri::command]
pub fn get_app_info() -> AppInfo {
    build_app_info()
}

#[tauri::command]
pub async fn get_tools_status(state: State<'_, AppState>) -> AppResult<ToolsStatusReport> {
    state.get_tools_status().await
}

#[tauri::command]
pub async fn install_or_update_tool(
    tool: ToolKind,
    state: State<'_, AppState>,
) -> AppResult<ToolInstallResult> {
    state.install_or_update_tool(tool).await
}

#[tauri::command]
pub async fn get_settings(state: State<'_, AppState>) -> AppResult<AppSettings> {
    state.get_settings()
}

#[tauri::command]
pub async fn save_settings(
    settings: AppSettings,
    state: State<'_, AppState>,
) -> AppResult<AppSettings> {
    state.save_settings(settings)
}

#[tauri::command]
pub async fn list_history(
    query: Option<String>,
    limit: Option<u32>,
    state: State<'_, AppState>,
) -> AppResult<Vec<HistoryEntry>> {
    state.list_history(query.as_deref(), limit)
}

#[tauri::command]
pub async fn clear_history(state: State<'_, AppState>) -> AppResult<usize> {
    state.clear_history()
}
