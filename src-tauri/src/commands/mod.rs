pub mod player;
pub mod queue;
pub mod transcripts;
pub mod ytdlp;

pub use player::{launch_ffplay, resolve_player_preview};
pub use queue::{
    add_queue_item, add_queue_items, cancel_post_queue_action, cancel_queue_item,
    cancel_queue_schedule, clear_download_archive, clear_queue, export_queue_batch_file,
    get_download_archive_status, get_queue_schedule, get_queue_snapshot, import_queue_batch_file,
    import_queue_batch_text, import_queue_drop, list_queue, remove_queue_item, reorder_queue,
    retry_failed_queue_items, retry_queue_item, schedule_queue, set_post_queue_action, start_queue,
    stop_queue, subscribe_queue_events,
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

use std::path::{Path, PathBuf};
use tauri::State;

use crate::error::AppResult;
use crate::storage::AppSettings;
use crate::storage::db::HistoryEntry;
use crate::tools::updater::{AppUpdateCheckResult, ToolInstallResult};
use crate::tools::{ToolKind, ToolsStatusReport};
use crate::{AppInfo, AppState, build_app_info};

// Output folders are user-selectable. Resolve links before checking the actual file type.
fn checked_output_path(path: &Path) -> AppResult<PathBuf> {
    use crate::ytdlp::models::{AUDIO_FORMATS, VIDEO_FORMATS};
    let target = dunce::canonicalize(path)?;
    let metadata = target.metadata()?;
    let ext = target
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if metadata.is_dir()
        || (metadata.is_file()
            && (VIDEO_FORMATS.contains(&ext.as_str())
                || AUDIO_FORMATS.contains(&ext.as_str())
                || matches!(
                    ext.as_str(),
                    "ogg" | "m4v" | "mov" | "avi" | "ts" | "mka" | "txt" | "md" | "json" | "csv"
                )))
    {
        return Ok(target);
    }
    Err(crate::error::AppError::Validation(
        "Only directories, media files and transcript outputs can be opened.".into(),
    ))
}

#[tauri::command]
pub async fn open_local_output(path: String) -> AppResult<()> {
    tokio::task::spawn_blocking(move || {
        let target = checked_output_path(Path::new(path.trim()))?;
        tauri_plugin_opener::open_path(target, None::<&str>)
            .map_err(|err| crate::error::AppError::Io(std::io::Error::other(err)))
    })
    .await
    .map_err(|err| crate::error::AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub fn get_app_info() -> AppInfo {
    build_app_info()
}

#[tauri::command]
pub async fn get_tools_status(state: State<'_, AppState>) -> AppResult<ToolsStatusReport> {
    state.get_tools_status().await
}

#[tauri::command]
pub async fn check_app_update(state: State<'_, AppState>) -> AppResult<AppUpdateCheckResult> {
    state.check_app_update().await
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_output_accepts_media_reports_and_folders_but_rejects_programs() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Özel Klasör");
        std::fs::create_dir(&folder).unwrap();
        assert!(checked_output_path(&folder).is_ok());
        for file in [
            "İstanbul.MP4",
            "ses.opus",
            "report.json",
            "index.md",
            "videos.csv",
            "a.txt",
        ] {
            let path = folder.join(file);
            std::fs::write(&path, b"sample").unwrap();
            assert!(checked_output_path(&path).is_ok());
        }
        for file in ["a.mp4.exe", "a.cmd", "a.lnk", "a.url", "a.ps1", "a"] {
            let path = folder.join(file);
            std::fs::write(&path, b"sample").unwrap();
            assert!(checked_output_path(&path).is_err());
        }
        assert!(checked_output_path(&folder.join("missing.mp4")).is_err());
    }
}
