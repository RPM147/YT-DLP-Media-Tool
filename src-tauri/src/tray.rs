use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::window::{ProgressBarState, ProgressBarStatus};
use tauri::{App, AppHandle, Manager, Runtime, Window, WindowEvent};

use crate::error::{AppError, AppResult};
use crate::queue::PostQueueAction;
use crate::storage::AppLanguage;
use crate::{APP_NAME, AppState};

pub const MAIN_WINDOW_LABEL: &str = "main";
pub const TRAY_ID: &str = "main-tray";
pub const MENU_TOGGLE_VISIBILITY: &str = "tray_toggle_visibility";
pub const MENU_TOGGLE_QUEUE: &str = "tray_toggle_queue";
pub const MENU_QUIT: &str = "tray_quit";
/// Passed by the Windows startup entry, so that the app opens in the tray.
pub const HIDDEN_START_ARG: &str = "--hidden";

/// Platform-neutral representation of Windows/desktop taskbar progress state.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskbarProgressMode {
    None,
    Normal,
    Indeterminate,
    Paused,
    Error,
}

/// Desired update to the main window's taskbar progress indicator.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskbarProgressUpdate {
    pub mode: TaskbarProgressMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u64>,
}

impl TaskbarProgressUpdate {
    pub const fn none() -> Self {
        Self {
            mode: TaskbarProgressMode::None,
            progress: None,
        }
    }

    pub const fn normal(progress: u64) -> Self {
        let clamped = if progress > 100 { 100 } else { progress };
        Self {
            mode: TaskbarProgressMode::Normal,
            progress: Some(clamped),
        }
    }

    pub const fn paused(progress: u64) -> Self {
        let clamped = if progress > 100 { 100 } else { progress };
        Self {
            mode: TaskbarProgressMode::Paused,
            progress: Some(clamped),
        }
    }
}

/// Decision for handling a window close request under `minimize_to_tray`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowCloseAction {
    HideToTray,
    AllowClose,
}

/// Localized system tray context menu labels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayLabels {
    pub toggle_visibility: &'static str,
    pub toggle_queue: &'static str,
    pub quit: &'static str,
}

impl TrayLabels {
    pub fn for_state(language: AppLanguage, window_visible: bool, queue_running: bool) -> Self {
        match language {
            AppLanguage::En => Self {
                toggle_visibility: if window_visible {
                    "Hide Window"
                } else {
                    "Show Window"
                },
                toggle_queue: if queue_running {
                    "Stop Queue"
                } else {
                    "Start Queue"
                },
                quit: "Quit",
            },
            AppLanguage::Tr => Self {
                toggle_visibility: if window_visible {
                    "Pencereyi Gizle"
                } else {
                    "Pencereyi Göster"
                },
                toggle_queue: if queue_running {
                    "Kuyruğu Durdur"
                } else {
                    "Kuyruğu Başlat"
                },
                quit: "Çıkış",
            },
        }
    }
}

/// Whether the command line asks the app to stay in the tray.
pub fn is_hidden_start(args: impl IntoIterator<Item = impl AsRef<str>>) -> bool {
    args.into_iter()
        .skip(1)
        .any(|arg| arg.as_ref() == HIDDEN_START_ARG)
}

/// Pure policy function for `WindowEvent::CloseRequested`.
pub fn resolve_close_action(minimize_to_tray: bool, is_quitting: bool) -> WindowCloseAction {
    if is_quitting || !minimize_to_tray {
        WindowCloseAction::AllowClose
    } else {
        WindowCloseAction::HideToTray
    }
}

/// Pure policy function for hiding the window to tray when minimized.
pub fn should_hide_on_minimize(
    minimize_to_tray: bool,
    is_minimized: bool,
    is_visible: bool,
) -> bool {
    minimize_to_tray && is_minimized && is_visible
}

/// Computes the aggregate taskbar progress state from queue execution metrics.
pub fn compute_taskbar_progress(
    running: bool,
    overall_progress_pct: f64,
    active_scope_count: usize,
    paused_with_remaining: bool,
) -> TaskbarProgressUpdate {
    let clamped = if overall_progress_pct.is_finite() {
        overall_progress_pct.clamp(0.0, 100.0).round() as u64
    } else {
        0
    };

    if running {
        if active_scope_count == 0 {
            TaskbarProgressUpdate::none()
        } else {
            TaskbarProgressUpdate::normal(clamped)
        }
    } else if paused_with_remaining && clamped > 0 && clamped < 100 {
        TaskbarProgressUpdate::paused(clamped)
    } else {
        TaskbarProgressUpdate::none()
    }
}

/// Formats localized desktop notification text when a queue run completes.
pub fn format_post_queue_countdown_notification(
    language: AppLanguage,
    action: PostQueueAction,
    seconds: u64,
) -> (String, String) {
    let (title, body) = match (language, action) {
        (AppLanguage::En, PostQueueAction::QuitApp) => (
            "Queue finished",
            format!("The app will quit in {seconds} seconds."),
        ),
        (AppLanguage::En, PostQueueAction::SleepSystem) => (
            "Queue finished",
            format!("Your computer will sleep in {seconds} seconds."),
        ),
        (AppLanguage::Tr, PostQueueAction::QuitApp) => (
            "Kuyruk tamamlandı",
            format!("Uygulama {seconds} saniye sonra kapanacak."),
        ),
        (AppLanguage::Tr, PostQueueAction::SleepSystem) => (
            "Kuyruk tamamlandı",
            format!("Bilgisayar {seconds} saniye sonra uyku moduna geçecek."),
        ),
        _ => return (String::new(), String::new()),
    };
    (title.into(), body)
}

pub fn format_clipboard_detected_notification(
    language: AppLanguage,
    host: &str,
) -> (String, String) {
    match language {
        AppLanguage::En => (
            "Media link copied".into(),
            format!("Open the app to download from {host}."),
        ),
        AppLanguage::Tr => (
            "Medya bağlantısı kopyalandı".into(),
            format!("{host} üzerinden indirmek için uygulamayı açın."),
        ),
    }
}

pub fn format_space_notification(language: AppLanguage, limit: u32) -> (String, String) {
    let body = match language {
        AppLanguage::En => {
            format!("Automatic downloads are waiting for at least {limit} GiB of free disk space.")
        }
        AppLanguage::Tr => {
            format!("Otomatik indirmeler diskte en az {limit} GiB boş alan açılmasını bekliyor.")
        }
    };
    (APP_NAME.to_string(), body)
}

pub fn format_queue_completion_notification(
    language: AppLanguage,
    completed_count: usize,
    failed_count: usize,
) -> (String, String) {
    let title = APP_NAME.to_string();
    let body = match (language, failed_count > 0) {
        (AppLanguage::En, false) => {
            if completed_count == 1 {
                "Queue completed: 1 download finished.".to_string()
            } else {
                format!("Queue completed: {completed_count} downloads finished.")
            }
        }
        (AppLanguage::En, true) => {
            format!(
                "Queue finished with errors: {completed_count} completed, {failed_count} failed."
            )
        }
        (AppLanguage::Tr, false) => {
            format!("Kuyruk tamamlandı: {completed_count} indirme bitti.")
        }
        (AppLanguage::Tr, true) => {
            format!(
                "Kuyruk hatalarla bitti: {completed_count} tamamlandı, {failed_count} başarısız."
            )
        }
    };
    (title, body)
}

/// Formats localized desktop notification text for a standalone single download.
pub fn format_single_download_notification(
    language: AppLanguage,
    media_title: &str,
    error_message: Option<&str>,
) -> (String, String) {
    let title = APP_NAME.to_string();
    let clean_title = media_title.trim();
    let display_title = if clean_title.is_empty() {
        match language {
            AppLanguage::En => "Media",
            AppLanguage::Tr => "Medya",
        }
    } else {
        clean_title
    };

    let body = match (language, error_message) {
        (AppLanguage::En, None) => format!("Download complete: {display_title}"),
        (AppLanguage::En, Some(err)) => format!("Download failed: {err}"),
        (AppLanguage::Tr, None) => format!("İndirme tamamlandı: {display_title}"),
        (AppLanguage::Tr, Some(err)) => format!("İndirme başarısız: {err}"),
    };
    (title, body)
}

/// Formats localized desktop notification text for a standalone transcript archiving run.
pub fn format_transcript_completion_notification(
    language: AppLanguage,
    channel_name: &str,
    processed_count: usize,
    skipped_count: usize,
    error_message: Option<&str>,
) -> (String, String) {
    let title = APP_NAME.to_string();
    let clean_name = channel_name.trim();
    let display_name = if clean_name.is_empty() {
        match language {
            AppLanguage::En => "Transcript",
            AppLanguage::Tr => "Transkript",
        }
    } else {
        clean_name
    };

    let body = match (language, error_message) {
        (AppLanguage::En, None) => format!(
            "Transcript archiving complete ({display_name}): {processed_count} saved, {skipped_count} skipped."
        ),
        (AppLanguage::En, Some(err)) => format!("Transcript archiving failed: {err}"),
        (AppLanguage::Tr, None) => format!(
            "Transkript arşivleme tamamlandı ({display_name}): {processed_count} kaydedildi, {skipped_count} atlandı."
        ),
        (AppLanguage::Tr, Some(err)) => format!("Transkript arşivleme başarısız: {err}"),
    };
    (title, body)
}

/// Names the first few new videos of followed channels and playlists.
pub fn format_new_videos_notification(
    language: AppLanguage,
    titles: &[String],
) -> (String, String) {
    const SHOWN: usize = 3;
    let count = titles.len();
    let heading = match language {
        AppLanguage::En if count == 1 => "1 new video".to_string(),
        AppLanguage::En => format!("{count} new videos"),
        AppLanguage::Tr => format!("{count} yeni video"),
    };
    let mut body = titles
        .iter()
        .take(SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    if count > SHOWN {
        body.push_str("\n…");
    }
    (heading, body)
}

/// Formats localized desktop notification text when a transcript queue run completes.
pub fn format_transcript_queue_notification(
    language: AppLanguage,
    completed_count: usize,
    failed_count: usize,
) -> (String, String) {
    let title = APP_NAME.to_string();
    let body = match (language, failed_count > 0) {
        (AppLanguage::En, false) => {
            if completed_count == 1 {
                "Transcript queue completed: 1 job finished.".to_string()
            } else {
                format!("Transcript queue completed: {completed_count} jobs finished.")
            }
        }
        (AppLanguage::En, true) => {
            format!(
                "Transcript queue finished with errors: {completed_count} completed, {failed_count} failed."
            )
        }
        (AppLanguage::Tr, false) => {
            format!("Transkript kuyruğu tamamlandı: {completed_count} iş bitti.")
        }
        (AppLanguage::Tr, true) => {
            format!(
                "Transkript kuyruğu hatalarla bitti: {completed_count} tamamlandı, {failed_count} başarısız."
            )
        }
    };
    (title, body)
}

/// Abstraction over OS-level desktop integration (taskbar progress, notifications,
/// and system tray menu label synchronization) so backend queue logic can be tested
/// deterministically without a live desktop shell.
pub trait OsIntegrationSink: Send + Sync {
    fn is_main_window_visible(&self) -> bool {
        true
    }
    fn open_output_folder(&self, _path: &std::path::Path) {}
    fn request_quit(&self) {}
    fn request_system_sleep(&self) -> AppResult<()> {
        Ok(())
    }
    fn set_taskbar_progress(&self, update: TaskbarProgressUpdate);
    fn notify(&self, title: &str, body: &str);
    fn sync_tray_state(&self, queue_running: bool, language: AppLanguage);
    fn sync_window_visibility(&self, visible: bool, queue_running: bool, language: AppLanguage);
}

/// Default no-op OS sink used during headless initialization and tests.
#[derive(Debug, Default)]
pub struct NoopOsSink;

impl OsIntegrationSink for NoopOsSink {
    fn set_taskbar_progress(&self, _update: TaskbarProgressUpdate) {}
    fn notify(&self, _title: &str, _body: &str) {}
    fn sync_tray_state(&self, _queue_running: bool, _language: AppLanguage) {}
    fn sync_window_visibility(&self, _visible: bool, _queue_running: bool, _language: AppLanguage) {
    }
}

/// Retained handles to system tray menu items so their text stays synchronized with
/// queue status, window visibility, and active UI language.
pub struct TrayMenuHandles<R: Runtime> {
    toggle_visibility: MenuItem<R>,
    toggle_queue: MenuItem<R>,
    quit: MenuItem<R>,
    last_state: Mutex<(AppLanguage, bool, bool)>,
}

impl<R: Runtime> TrayMenuHandles<R> {
    pub fn update_labels(&self, language: AppLanguage, window_visible: bool, queue_running: bool) {
        let desired = (language, window_visible, queue_running);
        if let Ok(mut guard) = self.last_state.lock() {
            if *guard == desired {
                return;
            }
            *guard = desired;
        }
        let labels = TrayLabels::for_state(language, window_visible, queue_running);
        let _ = self.toggle_visibility.set_text(labels.toggle_visibility);
        let _ = self.toggle_queue.set_text(labels.toggle_queue);
        let _ = self.quit.set_text(labels.quit);
    }

    pub fn update_queue_and_language(&self, queue_running: bool, language: AppLanguage) {
        let visible = self.last_state.lock().map(|guard| guard.1).unwrap_or(true);
        self.update_labels(language, visible, queue_running);
    }
}

/// Production Tauri v2 OS integration sink wired in `lib.rs::run()`.
pub struct TauriOsSink<R: Runtime> {
    app: AppHandle<R>,
    tray_handles: Option<Arc<TrayMenuHandles<R>>>,
}

impl<R: Runtime> TauriOsSink<R> {
    pub fn new(app: AppHandle<R>, tray_handles: Option<Arc<TrayMenuHandles<R>>>) -> Self {
        Self { app, tray_handles }
    }
}

impl<R: Runtime> OsIntegrationSink for TauriOsSink<R> {
    fn is_main_window_visible(&self) -> bool {
        self.app
            .get_webview_window(MAIN_WINDOW_LABEL)
            .is_some_and(|window| {
                window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(false)
            })
    }

    fn open_output_folder(&self, path: &std::path::Path) {
        if let Ok(target) = dunce::canonicalize(path)
            && target.metadata().is_ok_and(|metadata| metadata.is_dir())
        {
            let _ = tauri_plugin_opener::open_path(target, None::<&str>);
        }
    }

    fn request_quit(&self) {
        if let Some(state) = self.app.try_state::<AppState>() {
            state.mark_quitting();
            state.cancel_all_background_work();
        }
        self.app.exit(0);
    }

    fn request_system_sleep(&self) -> AppResult<()> {
        crate::power::request_system_sleep_native()
    }

    fn set_taskbar_progress(&self, update: TaskbarProgressUpdate) {
        apply_taskbar_progress(&self.app, update);
    }

    fn notify(&self, title: &str, body: &str) {
        send_desktop_notification(&self.app, title, body);
    }

    fn sync_tray_state(&self, queue_running: bool, language: AppLanguage) {
        if let Some(handles) = &self.tray_handles {
            handles.update_queue_and_language(queue_running, language);
        }
    }

    fn sync_window_visibility(&self, visible: bool, queue_running: bool, language: AppLanguage) {
        if let Some(handles) = &self.tray_handles {
            handles.update_labels(language, visible, queue_running);
        }
    }
}

/// Applies a `TaskbarProgressUpdate` to the main Tauri window (native Windows
/// `ITaskbarList3` progress indicator via Tauri v2).
pub fn apply_taskbar_progress<R: Runtime>(app: &AppHandle<R>, update: TaskbarProgressUpdate) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return;
    };
    let status = match update.mode {
        TaskbarProgressMode::None => ProgressBarStatus::None,
        TaskbarProgressMode::Normal => ProgressBarStatus::Normal,
        TaskbarProgressMode::Indeterminate => ProgressBarStatus::Indeterminate,
        TaskbarProgressMode::Paused => ProgressBarStatus::Paused,
        TaskbarProgressMode::Error => ProgressBarStatus::Error,
    };
    let state = ProgressBarState {
        status: Some(status),
        progress: update.progress.map(|p| p.min(100)),
    };
    let _ = window.set_progress_bar(state);
}

/// Dispatches an OS desktop notification if `tauri-plugin-notification` is active.
pub fn send_desktop_notification<R: Runtime>(app: &AppHandle<R>, title: &str, body: &str) {
    if let Some(notifier) = app.try_state::<tauri_plugin_notification::Notification<R>>() {
        let _ = notifier.builder().title(title).body(body).show();
    }
}

/// Shows, unminimizes, and focuses the main application window.
pub fn show_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    if let Some(state) = app.try_state::<AppState>() {
        let lang = state.get_settings().map(|s| s.language).unwrap_or_default();
        state.sync_window_visibility(true, lang);
    }
}

/// Hides the main application window to the system tray.
pub fn hide_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = window.hide();
    }
    if let Some(state) = app.try_state::<AppState>() {
        let lang = state.get_settings().map(|s| s.language).unwrap_or_default();
        state.sync_window_visibility(false, lang);
    }
}

/// Toggles main window visibility (hides if currently visible & not minimized;
/// otherwise restores and focuses it). Returns the new visibility state.
pub fn toggle_main_window_visibility<R: Runtime>(app: &AppHandle<R>) -> bool {
    let should_hide = app
        .get_webview_window(MAIN_WINDOW_LABEL)
        .map(|window| {
            let visible = window.is_visible().unwrap_or(false);
            let minimized = window.is_minimized().unwrap_or(false);
            visible && !minimized
        })
        .unwrap_or(false);

    if should_hide {
        hide_main_window(app);
        false
    } else {
        show_main_window(app);
        true
    }
}

/// Initializes the system tray icon and context menu (Show/Hide, Start/Stop Queue, Quit).
pub fn setup_tray<R: Runtime>(app: &App<R>) -> AppResult<Arc<TrayMenuHandles<R>>> {
    let language = app
        .try_state::<AppState>()
        .and_then(|state| state.get_settings().ok())
        .map(|s| s.language)
        .unwrap_or_default();
    let labels = TrayLabels::for_state(language, true, false);

    let toggle_visibility = MenuItem::with_id(
        app,
        MENU_TOGGLE_VISIBILITY,
        labels.toggle_visibility,
        true,
        None::<&str>,
    )
    .map_err(|err| AppError::Internal(format!("Failed to create tray visibility item: {err}")))?;

    let toggle_queue = MenuItem::with_id(
        app,
        MENU_TOGGLE_QUEUE,
        labels.toggle_queue,
        true,
        None::<&str>,
    )
    .map_err(|err| AppError::Internal(format!("Failed to create tray queue item: {err}")))?;

    let separator = PredefinedMenuItem::separator(app)
        .map_err(|err| AppError::Internal(format!("Failed to create tray separator: {err}")))?;

    let quit = MenuItem::with_id(app, MENU_QUIT, labels.quit, true, None::<&str>)
        .map_err(|err| AppError::Internal(format!("Failed to create tray quit item: {err}")))?;

    let menu = Menu::with_items(app, &[&toggle_visibility, &toggle_queue, &separator, &quit])
        .map_err(|err| AppError::Internal(format!("Failed to build tray menu: {err}")))?;

    let handles = Arc::new(TrayMenuHandles {
        toggle_visibility,
        toggle_queue,
        quit,
        last_state: Mutex::new((language, true, false)),
    });

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(APP_NAME)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => {
                show_main_window(tray.app_handle());
            }
            _ => {}
        })
        .on_menu_event(|app_handle, event| {
            handle_tray_menu_event(app_handle, event.id().as_ref());
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder
        .build(app)
        .map_err(|err| AppError::Internal(format!("Failed to build system tray icon: {err}")))?;

    Ok(handles)
}

fn handle_tray_menu_event<R: Runtime>(app: &AppHandle<R>, menu_id: &str) {
    match menu_id {
        MENU_TOGGLE_VISIBILITY => {
            let _ = toggle_main_window_visibility(app);
        }
        MENU_TOGGLE_QUEUE => {
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                let Some(state) = app_clone.try_state::<AppState>() else {
                    return;
                };
                if state.queue.is_running() {
                    let _ = state.queue.stop().await;
                } else {
                    let _ = state.queue.start().await;
                }
            });
        }
        MENU_QUIT => {
            if let Some(state) = app.try_state::<AppState>() {
                state.mark_quitting();
                state.cancel_all_background_work();
            }
            app.exit(0);
        }
        _ => {}
    }
}

/// Applies the `minimize_to_tray` close & minimize policy on the main window.
pub fn handle_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW_LABEL {
        return;
    }

    let app = window.app_handle();
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let settings = state.get_settings().unwrap_or_default();

    match event {
        WindowEvent::CloseRequested { api, .. } => {
            match resolve_close_action(settings.minimize_to_tray, state.is_quitting()) {
                WindowCloseAction::HideToTray => {
                    api.prevent_close();
                    hide_main_window(app);
                }
                WindowCloseAction::AllowClose => {
                    state.mark_quitting();
                    state.cancel_all_background_work();
                }
            }
        }
        WindowEvent::Resized(_) => {
            let is_minimized = window.is_minimized().unwrap_or(false);
            let is_visible = window.is_visible().unwrap_or(true);
            if should_hide_on_minimize(settings.minimize_to_tray, is_minimized, is_visible) {
                hide_main_window(app);
            } else {
                state.sync_window_visibility(is_visible && !is_minimized, settings.language);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_startup_argument_keeps_the_window_hidden() {
        assert!(is_hidden_start(["app.exe", "--hidden"]));
        assert!(!is_hidden_start(["app.exe"]));
        assert!(!is_hidden_start(["--hidden"]));
        assert!(!is_hidden_start(["app.exe", "--hidden-x"]));
        // The installer writes the entry again after an update.
        let command = format!(r#"$INSTDIR\${{MAINBINARYNAME}}.exe" {HIDDEN_START_ARG}'"#);
        assert!(include_str!("../installer/hooks.nsh").contains(&command));
    }

    #[test]
    fn close_policy_respects_minimize_to_tray_and_explicit_quit() {
        assert_eq!(
            resolve_close_action(false, false),
            WindowCloseAction::AllowClose
        );
        assert_eq!(
            resolve_close_action(true, false),
            WindowCloseAction::HideToTray
        );
        assert_eq!(
            resolve_close_action(true, true),
            WindowCloseAction::AllowClose
        );
        assert_eq!(
            resolve_close_action(false, true),
            WindowCloseAction::AllowClose
        );
    }

    #[test]
    fn minimize_policy_hides_only_when_enabled_minimized_and_visible() {
        assert!(should_hide_on_minimize(true, true, true));
        assert!(!should_hide_on_minimize(false, true, true));
        assert!(!should_hide_on_minimize(true, false, true));
        assert!(!should_hide_on_minimize(true, true, false));
    }

    #[test]
    fn tray_labels_support_english_primary_and_turkish_secondary() {
        let en_idle = TrayLabels::for_state(AppLanguage::En, true, false);
        assert_eq!(en_idle.toggle_visibility, "Hide Window");
        assert_eq!(en_idle.toggle_queue, "Start Queue");
        assert_eq!(en_idle.quit, "Quit");

        let en_hidden_running = TrayLabels::for_state(AppLanguage::En, false, true);
        assert_eq!(en_hidden_running.toggle_visibility, "Show Window");
        assert_eq!(en_hidden_running.toggle_queue, "Stop Queue");

        let tr_idle = TrayLabels::for_state(AppLanguage::Tr, true, false);
        assert_eq!(tr_idle.toggle_visibility, "Pencereyi Gizle");
        assert_eq!(tr_idle.toggle_queue, "Kuyruğu Başlat");
        assert_eq!(tr_idle.quit, "Çıkış");

        let tr_hidden_running = TrayLabels::for_state(AppLanguage::Tr, false, true);
        assert_eq!(tr_hidden_running.toggle_visibility, "Pencereyi Göster");
        assert_eq!(tr_hidden_running.toggle_queue, "Kuyruğu Durdur");
    }

    #[test]
    fn taskbar_progress_calculation_handles_running_paused_idle_and_nan() {
        assert_eq!(
            compute_taskbar_progress(true, 45.6, 3, false),
            TaskbarProgressUpdate::normal(46)
        );
        assert_eq!(
            compute_taskbar_progress(true, 150.0, 2, false),
            TaskbarProgressUpdate::normal(100)
        );
        assert_eq!(
            compute_taskbar_progress(true, f64::NAN, 1, false),
            TaskbarProgressUpdate::normal(0)
        );
        assert_eq!(
            compute_taskbar_progress(true, 50.0, 0, false),
            TaskbarProgressUpdate::none()
        );
        assert_eq!(
            compute_taskbar_progress(false, 50.0, 2, true),
            TaskbarProgressUpdate::paused(50)
        );
        assert_eq!(
            compute_taskbar_progress(false, 100.0, 2, false),
            TaskbarProgressUpdate::none()
        );
        assert_eq!(
            compute_taskbar_progress(false, 0.0, 2, true),
            TaskbarProgressUpdate::none()
        );
    }

    #[test]
    fn countdown_notifications_describe_the_action_in_both_languages() {
        for (language, action, expected) in [
            (AppLanguage::En, PostQueueAction::QuitApp, "quit"),
            (AppLanguage::En, PostQueueAction::SleepSystem, "sleep"),
            (AppLanguage::Tr, PostQueueAction::QuitApp, "kapanacak"),
            (
                AppLanguage::Tr,
                PostQueueAction::SleepSystem,
                "uyku moduna geçecek",
            ),
        ] {
            let (title, body) = format_post_queue_countdown_notification(language, action, 30);
            assert!(!title.is_empty() && body.contains("30") && body.contains(expected));
        }
    }

    #[test]
    fn completion_notifications_format_cleanly_in_en_and_tr() {
        let (title, body) = format_queue_completion_notification(AppLanguage::En, 1, 0);
        assert_eq!(title, APP_NAME);
        assert_eq!(body, "Queue completed: 1 download finished.");

        let (_, body_multi) = format_queue_completion_notification(AppLanguage::En, 3, 1);
        assert_eq!(
            body_multi,
            "Queue finished with errors: 3 completed, 1 failed."
        );

        let (_, body_tr) = format_queue_completion_notification(AppLanguage::Tr, 4, 0);
        assert_eq!(body_tr, "Kuyruk tamamlandı: 4 indirme bitti.");

        let (_, body_tr_err) = format_queue_completion_notification(AppLanguage::Tr, 2, 1);
        assert_eq!(
            body_tr_err,
            "Kuyruk hatalarla bitti: 2 tamamlandı, 1 başarısız."
        );

        let (_, single_en) = format_single_download_notification(AppLanguage::En, "Demo", None);
        assert_eq!(single_en, "Download complete: Demo");

        let (_, single_tr_err) =
            format_single_download_notification(AppLanguage::Tr, "", Some("timeout"));
        assert_eq!(single_tr_err, "İndirme başarısız: timeout");

        let (_, trans_en) =
            format_transcript_completion_notification(AppLanguage::En, "Rust Channel", 3, 1, None);
        assert_eq!(
            trans_en,
            "Transcript archiving complete (Rust Channel): 3 saved, 1 skipped."
        );

        let (_, trans_tr_err) =
            format_transcript_completion_notification(AppLanguage::Tr, "", 0, 0, Some("locked"));
        assert_eq!(trans_tr_err, "Transkript arşivleme başarısız: locked");

        let (_, tq_en_1) = format_transcript_queue_notification(AppLanguage::En, 1, 0);
        assert_eq!(tq_en_1, "Transcript queue completed: 1 job finished.");

        let (_, tq_tr_err) = format_transcript_queue_notification(AppLanguage::Tr, 2, 1);
        assert_eq!(
            tq_tr_err,
            "Transkript kuyruğu hatalarla bitti: 2 tamamlandı, 1 başarısız."
        );
    }
}
