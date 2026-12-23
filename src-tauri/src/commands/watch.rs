use tauri::State;
use tauri::ipc::Channel;

use crate::AppState;
use crate::error::AppResult;
use crate::watch::{
    Watch, WatchAddRequest, WatchCheckSummary, WatchConfig, WatchSnapshot, WatchVideoAction,
    WatchVideoRef, WatchVideoResult,
};

#[tauri::command]
pub async fn get_watch_snapshot(state: State<'_, AppState>) -> AppResult<WatchSnapshot> {
    state.watch.snapshot()
}

#[tauri::command]
pub async fn subscribe_watch_events(
    on_event: Channel<WatchSnapshot>,
    state: State<'_, AppState>,
) -> AppResult<WatchSnapshot> {
    state.watch.attach_channel(on_event)
}

#[tauri::command]
pub async fn add_watch(request: WatchAddRequest, state: State<'_, AppState>) -> AppResult<Watch> {
    state.watch.add(request).await
}

#[tauri::command]
pub async fn update_watch(
    id: String,
    config: WatchConfig,
    enabled: bool,
    state: State<'_, AppState>,
) -> AppResult<()> {
    state.watch.update(&id, config, enabled)
}

#[tauri::command]
pub async fn remove_watch(id: String, state: State<'_, AppState>) -> AppResult<bool> {
    state.watch.remove(&id)
}

#[tauri::command]
pub async fn check_watches(
    id: Option<String>,
    state: State<'_, AppState>,
) -> AppResult<WatchCheckSummary> {
    state.watch.check_now(id.as_deref()).await
}

#[tauri::command]
pub async fn handle_watch_videos(
    videos: Vec<WatchVideoRef>,
    action: WatchVideoAction,
    state: State<'_, AppState>,
) -> AppResult<WatchVideoResult> {
    state.watch.handle_videos(videos, action).await
}
