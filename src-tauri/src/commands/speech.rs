use crate::AppState;
use crate::error::AppResult;
use crate::speech::{InstallProgress, SpeechModel, SpeechStatus};
use tauri::{State, ipc::Channel};

#[tauri::command]
pub fn get_speech_status(state: State<'_, AppState>) -> AppResult<SpeechStatus> {
    state.speech.status()
}

#[tauri::command]
pub async fn install_speech_model(
    model: SpeechModel,
    channel: Channel<InstallProgress>,
    state: State<'_, AppState>,
) -> AppResult<()> {
    state
        .speech
        .install(model, |event| {
            let _ = channel.send(event);
        })
        .await
}

#[tauri::command]
pub fn cancel_speech_install(state: State<'_, AppState>) -> bool {
    state.speech.cancel_install()
}

#[tauri::command]
pub async fn remove_speech_model(model: SpeechModel, state: State<'_, AppState>) -> AppResult<()> {
    state.speech.remove(model)
}
