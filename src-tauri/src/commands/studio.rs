use tauri::{State, ipc::Channel};

use crate::AppState;
use crate::error::AppResult;
use crate::studio::{
    ChapterSplitRequest, CompressTargetRequest, HardwareEncoderInfo, MediaProbeInfo, StudioEvent,
    StudioJobResult,
};

#[tauri::command]
pub async fn probe_media_file(
    path: String,
    state: State<'_, AppState>,
) -> AppResult<MediaProbeInfo> {
    state.probe_media_file(&path).await
}

#[tauri::command]
pub async fn list_studio_encoders(
    state: State<'_, AppState>,
) -> AppResult<Vec<HardwareEncoderInfo>> {
    state.list_studio_encoders().await
}

#[tauri::command]
pub async fn run_studio_chapter_split(
    request: ChapterSplitRequest,
    on_event: Channel<StudioEvent>,
    state: State<'_, AppState>,
) -> AppResult<StudioJobResult> {
    state
        .run_studio_chapter_split(request, move |event| {
            let _ = on_event.send(event);
        })
        .await
}

#[tauri::command]
pub async fn run_studio_compress(
    request: CompressTargetRequest,
    on_event: Channel<StudioEvent>,
    state: State<'_, AppState>,
) -> AppResult<StudioJobResult> {
    state
        .run_studio_compress(request, move |event| {
            let _ = on_event.send(event);
        })
        .await
}

#[tauri::command]
pub fn cancel_studio_job(job_id: String, state: State<'_, AppState>) -> AppResult<bool> {
    state.cancel_studio_job(&job_id)
}
