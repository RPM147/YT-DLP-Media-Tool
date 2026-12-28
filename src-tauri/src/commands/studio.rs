use tauri::{State, ipc::Channel};

use crate::AppState;
use crate::error::AppResult;
use crate::studio::{
    AudioExtractRequest, ChapterSplitRequest, CompressTargetRequest, ConcatClipsRequest,
    HardwareEncoderInfo, MediaProbeInfo, StudioEvent, StudioJobResult, SubtitleApplyRequest,
    SubtitleCreateRequest, TrimClipRequest,
};

#[tauri::command]
pub async fn studio_media_exists(path: String) -> AppResult<bool> {
    tokio::task::spawn_blocking(move || crate::studio::validate_media_input_path(&path).is_ok())
        .await
        .map_err(|err| crate::error::AppError::Internal(err.to_string()))
}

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
pub async fn run_studio_trim_clip(
    request: TrimClipRequest,
    on_event: Channel<StudioEvent>,
    state: State<'_, AppState>,
) -> AppResult<StudioJobResult> {
    state
        .run_studio_trim_clip(request, move |event| {
            let _ = on_event.send(event);
        })
        .await
}

#[tauri::command]
pub async fn run_studio_audio_extract(
    request: AudioExtractRequest,
    on_event: Channel<StudioEvent>,
    state: State<'_, AppState>,
) -> AppResult<StudioJobResult> {
    state
        .run_studio_audio_extract(request, move |event| {
            let _ = on_event.send(event);
        })
        .await
}

#[tauri::command]
pub async fn run_studio_create_subtitles(
    request: SubtitleCreateRequest,
    on_event: Channel<StudioEvent>,
    state: State<'_, AppState>,
) -> AppResult<StudioJobResult> {
    state
        .run_studio_create_subtitles(request, move |event| {
            let _ = on_event.send(event);
        })
        .await
}

#[tauri::command]
pub async fn run_studio_subtitles(
    request: SubtitleApplyRequest,
    on_event: Channel<StudioEvent>,
    state: State<'_, AppState>,
) -> AppResult<StudioJobResult> {
    state
        .run_studio_subtitles(request, move |event| {
            let _ = on_event.send(event);
        })
        .await
}

#[tauri::command]
pub async fn run_studio_concat(
    request: ConcatClipsRequest,
    on_event: Channel<StudioEvent>,
    state: State<'_, AppState>,
) -> AppResult<StudioJobResult> {
    state
        .run_studio_concat(request, move |event| {
            let _ = on_event.send(event);
        })
        .await
}

#[tauri::command]
pub fn cancel_studio_job(job_id: String, state: State<'_, AppState>) -> AppResult<bool> {
    state.cancel_studio_job(&job_id)
}
