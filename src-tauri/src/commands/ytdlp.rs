use tauri::State;
use tauri::ipc::Channel;

use crate::AppState;
use crate::error::AppResult;
use crate::ytdlp::cookies::detect_system_browser_profiles;
use crate::ytdlp::models::{
    BrowserProfileStatus, CookieSource, DownloadOptions, DownloadProgressEvent, DownloadResult,
    PlaylistEntry, SearchResult, VideoInfo,
};

#[tauri::command]
pub async fn get_info(
    url: String,
    cookie_source: Option<CookieSource>,
    state: State<'_, AppState>,
) -> AppResult<VideoInfo> {
    state.get_info(&url, cookie_source).await
}

#[tauri::command]
pub async fn get_playlist_entries(
    url: String,
    cookie_source: Option<CookieSource>,
    state: State<'_, AppState>,
) -> AppResult<Vec<PlaylistEntry>> {
    state.get_playlist_entries(&url, cookie_source).await
}

#[tauri::command]
pub async fn search_youtube(
    query: String,
    limit: Option<u32>,
    cookie_source: Option<CookieSource>,
    state: State<'_, AppState>,
) -> AppResult<Vec<SearchResult>> {
    state.search_youtube(&query, limit, cookie_source).await
}

#[tauri::command]
pub async fn download_media(
    options: DownloadOptions,
    on_event: Channel<DownloadProgressEvent>,
    state: State<'_, AppState>,
) -> AppResult<DownloadResult> {
    state
        .download_media(options, move |event| {
            let _ = on_event.send(event);
        })
        .await
}

#[tauri::command]
pub async fn cancel_download(download_id: String, state: State<'_, AppState>) -> AppResult<bool> {
    state.cancel_download(&download_id)
}

#[tauri::command]
pub async fn detect_browser_profiles() -> AppResult<Vec<BrowserProfileStatus>> {
    Ok(detect_system_browser_profiles())
}
