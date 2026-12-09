pub mod commands;
pub mod error;
pub mod process;
pub mod storage;
pub mod tools;

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::Serialize;
use tauri::Manager;

use crate::error::{AppError, AppResult};
use crate::storage::db::{Database, HistoryEntry};
use crate::storage::{
    AppSettings, DATABASE_FILENAME, LEGACY_HISTORY_FILENAME, SETTINGS_FILENAME,
    default_app_data_dir, default_home_dir, load_or_init_settings, save_settings_to_path,
};
use crate::tools::updater::{
    ToolInstallResult, build_http_client, install_or_update_official_tool,
};
use crate::tools::{ToolKind, ToolSearchConfig, ToolsStatusReport, inspect_tools};

pub const APP_NAME: &str = "RPM's Media Tool";
pub const APP_ID: &str = "rpms.mediatool.downloader.3.0";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub app_id: String,
    pub platform: String,
}

pub fn build_app_info() -> AppInfo {
    AppInfo {
        name: APP_NAME.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        app_id: APP_ID.to_string(),
        platform: std::env::consts::OS.to_string(),
    }
}

/// Shared application state managed by Tauri across all IPC commands.
pub struct AppState {
    pub data_dir: PathBuf,
    pub managed_bin_dir: PathBuf,
    settings: RwLock<AppSettings>,
    pub db: Database,
    pub http_client: reqwest::Client,
    tool_install_lock: tokio::sync::Mutex<()>,
}

impl AppState {
    /// Initializes persistent settings, SQLite database (with legacy import),
    /// and shared HTTP client rooted at `data_dir`.
    pub fn initialize(data_dir: PathBuf, legacy_home: Option<&Path>) -> AppResult<Self> {
        let settings = load_or_init_settings(&data_dir, legacy_home)?;
        let db = Database::open(&data_dir.join(DATABASE_FILENAME))?;

        if let Some(home) = legacy_home {
            let legacy_history = home.join(LEGACY_HISTORY_FILENAME);
            let _ = db.import_legacy_history_once(&legacy_history, Some(settings.max_history))?;
        }

        let http_client = build_http_client()?;
        let managed_bin_dir = data_dir.join("bin");

        Ok(Self {
            data_dir,
            managed_bin_dir,
            settings: RwLock::new(settings),
            db,
            http_client,
            tool_install_lock: tokio::sync::Mutex::new(()),
        })
    }

    /// Initializes production application state under `%APPDATA%/RPMsMediaTool`.
    pub fn initialize_default() -> AppResult<Self> {
        let data_dir = default_app_data_dir();
        let home_dir = default_home_dir();
        Self::initialize(data_dir, Some(&home_dir))
    }

    pub fn settings_path(&self) -> PathBuf {
        self.data_dir.join(SETTINGS_FILENAME)
    }

    pub fn get_settings(&self) -> AppResult<AppSettings> {
        self.settings
            .read()
            .map(|guard| guard.clone())
            .map_err(|_| AppError::Internal("Settings lock poisoned".to_string()))
    }

    pub fn save_settings(&self, incoming: AppSettings) -> AppResult<AppSettings> {
        let mut guard = self
            .settings
            .write()
            .map_err(|_| AppError::Internal("Settings lock poisoned".to_string()))?;
        let saved = save_settings_to_path(&self.settings_path(), &incoming)?;
        *guard = saved.clone();
        Ok(saved)
    }

    pub fn tool_search_config(&self) -> AppResult<ToolSearchConfig> {
        let custom_paths = self.get_settings()?.custom_tool_path_map();
        Ok(ToolSearchConfig::from_runtime(
            self.managed_bin_dir.clone(),
            custom_paths,
        ))
    }

    pub async fn get_tools_status(&self) -> AppResult<ToolsStatusReport> {
        let config = self.tool_search_config()?;
        Ok(inspect_tools(&config).await)
    }

    pub async fn install_or_update_tool(&self, tool: ToolKind) -> AppResult<ToolInstallResult> {
        let _install_guard = self.tool_install_lock.lock().await;
        install_or_update_official_tool(&self.http_client, tool, &self.managed_bin_dir).await
    }

    pub fn list_history(
        &self,
        query: Option<&str>,
        limit: Option<u32>,
    ) -> AppResult<Vec<HistoryEntry>> {
        self.db.list_history(query, limit)
    }

    pub fn clear_history(&self) -> AppResult<usize> {
        self.db.clear_history()
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let state = AppState::initialize_default()
                .map_err(|err| std::io::Error::other(err.to_string()))?;
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_app_info,
            commands::get_tools_status,
            commands::install_or_update_tool,
            commands::get_settings,
            commands::save_settings,
            commands::list_history,
            commands::clear_history,
        ])
        .run(tauri::generate_context!())
        .expect("error while running RPM's Media Tool");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{AppLanguage, LEGACY_SETTINGS_FILENAME, ThemeMode};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn app_info_has_expected_metadata() {
        let info = build_app_info();
        assert_eq!(info.name, "RPM's Media Tool");
        assert_eq!(info.version, "3.0.0");
        assert_eq!(info.app_id, "rpms.mediatool.downloader.3.0");
        assert!(!info.platform.is_empty());
    }

    #[tokio::test]
    async fn app_state_initializes_imports_legacy_persists_settings_and_manages_history() {
        let data = tempdir().expect("data dir");
        let legacy_home = tempdir().expect("legacy home");

        fs::write(
            legacy_home.path().join(LEGACY_SETTINGS_FILENAME),
            r##"{"download_path":"C:/LegacyDL","max_history":25,"theme_accent":"#a6e3a1"}"##,
        )
        .expect("write legacy settings");
        fs::write(
            legacy_home.path().join(LEGACY_HISTORY_FILENAME),
            r#"[{"title":"Legacy Track","ext":"mp3","size_mb":4.2,"url":"https://example.com/t","timestamp":"2026-07-01 10:00","output_dir":"C:/LegacyDL"}]"#,
        )
        .expect("write legacy history");

        let state = AppState::initialize(data.path().to_path_buf(), Some(legacy_home.path()))
            .expect("init state");

        let initial_settings = state.get_settings().expect("get settings");
        assert_eq!(initial_settings.download_path, "C:/LegacyDL");
        assert_eq!(initial_settings.max_history, 25);
        assert_eq!(initial_settings.theme_accent, "#a6e3a1");

        let mut updated = initial_settings.clone();
        updated.theme_mode = ThemeMode::Light;
        updated.language = AppLanguage::En;
        updated.max_concurrent_downloads = 10; // should clamp to 4
        let saved = state.save_settings(updated).expect("save settings");
        assert_eq!(saved.theme_mode, ThemeMode::Light);
        assert_eq!(saved.language, AppLanguage::En);
        assert_eq!(saved.max_concurrent_downloads, 4);

        let history = state.list_history(None, None).expect("list history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].title, "Legacy Track");

        let cleared = state.clear_history().expect("clear history");
        assert_eq!(cleared, 1);
        assert!(state.list_history(None, None).expect("empty").is_empty());

        let tools_report = state.get_tools_status().await.expect("tools status");
        assert_eq!(tools_report.tools.len(), 5);
        assert_eq!(tools_report.managed_bin_dir, data.path().join("bin"));
    }

    #[test]
    fn tauri_ipc_router_executes_all_phase1_commands_and_serializes_responses() {
        let data = tempdir().expect("data dir");
        let legacy_home = tempdir().expect("legacy home");
        fs::write(
            legacy_home.path().join(LEGACY_HISTORY_FILENAME),
            r#"[{"title":"IPC Track","ext":"mp4","size_mb":12.5,"url":"https://example.com/ipc","timestamp":"2026-07-06 12:04","output_dir":"C:/DL"}]"#,
        )
        .expect("write legacy history");

        let state = AppState::initialize(data.path().to_path_buf(), Some(legacy_home.path()))
            .expect("init state");

        let app = tauri::test::mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![
                commands::get_app_info,
                commands::get_tools_status,
                commands::install_or_update_tool,
                commands::get_settings,
                commands::save_settings,
                commands::list_history,
                commands::clear_history,
            ])
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("build mock tauri app");

        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("build mock webview");

        // 1. get_app_info
        let info_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "get_app_info".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: tauri::ipc::InvokeBody::default(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("get_app_info response");
        let info_json: serde_json::Value = info_res.deserialize().expect("deserialize AppInfo");
        assert_eq!(info_json["app_id"], APP_ID);

        // 2. get_settings
        let settings_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "get_settings".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: tauri::ipc::InvokeBody::default(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("get_settings response");
        let mut settings: AppSettings = settings_res.deserialize().expect("deserialize settings");
        assert_eq!(settings.language, AppLanguage::Tr);

        // 3. save_settings
        settings.language = AppLanguage::En;
        settings.max_concurrent_downloads = 99;
        let save_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "save_settings".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: serde_json::json!({ "settings": settings }).into(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("save_settings response");
        let saved: AppSettings = save_res.deserialize().expect("deserialize saved settings");
        assert_eq!(saved.language, AppLanguage::En);
        assert_eq!(saved.max_concurrent_downloads, 4);

        // 4. list_history
        let list_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "list_history".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: serde_json::json!({ "query": "ipc", "limit": 10 }).into(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("list_history response");
        let entries: Vec<HistoryEntry> = list_res.deserialize().expect("deserialize history");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "IPC Track");

        // 5. clear_history
        let clear_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "clear_history".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: tauri::ipc::InvokeBody::default(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("clear_history response");
        let cleared: usize = clear_res.deserialize().expect("deserialize cleared count");
        assert_eq!(cleared, 1);

        // 6. get_tools_status
        let tools_res = tauri::test::get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: "get_tools_status".into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: "http://tauri.localhost".parse().unwrap(),
                body: tauri::ipc::InvokeBody::default(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.to_string(),
            },
        )
        .expect("get_tools_status response");
        let report: ToolsStatusReport = tools_res.deserialize().expect("deserialize tools report");
        assert_eq!(report.tools.len(), 5);
    }
}
