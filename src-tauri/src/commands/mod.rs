pub mod ytdlp;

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
