use tauri::State;

use crate::error::{AppError, AppResult};
use crate::{AppState, trash};

#[tauri::command]
pub async fn remove_history_entry(
    state: State<'_, AppState>,
    id: String,
    trash_file: bool,
) -> AppResult<bool> {
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        trash::remove_history_entry(&db, &id, trash_file, trash::recycle)
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn check_history_files(
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> AppResult<Vec<String>> {
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || trash::check_history_files(&db, ids))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}
