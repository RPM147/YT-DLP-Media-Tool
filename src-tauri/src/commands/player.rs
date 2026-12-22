use tauri::State;

use crate::AppState;
use crate::error::AppResult;
use crate::player::{FfplayLaunchResult, PlayerPreviewResolution};
use crate::ytdlp::models::CookieSource;

#[tauri::command]
pub async fn resolve_player_preview(
    url: String,
    cookie_source: Option<CookieSource>,
    state: State<'_, AppState>,
) -> AppResult<PlayerPreviewResolution> {
    state.resolve_player_preview(&url, cookie_source).await
}

#[tauri::command]
pub async fn launch_ffplay(
    target: String,
    window_title: Option<String>,
    cookie_source: Option<CookieSource>,
    is_direct_stream: Option<bool>,
    audio_url: Option<String>,
    start_seconds: Option<f64>,
    state: State<'_, AppState>,
) -> AppResult<FfplayLaunchResult> {
    state
        .launch_ffplay(
            &target,
            window_title.as_deref(),
            cookie_source,
            is_direct_stream.unwrap_or(false),
            audio_url.as_deref(),
            start_seconds,
        )
        .await
}
