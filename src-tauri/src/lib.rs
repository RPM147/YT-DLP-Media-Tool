pub mod commands;
pub mod error;
pub mod process;
pub mod storage;
pub mod tools;
pub mod ytdlp;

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
use crate::ytdlp::models::{
    CookieSource, DownloadOptions, DownloadProgressEvent, DownloadResult, PlaylistEntry,
    SearchResult, VideoInfo,
};
use crate::ytdlp::{ActiveDownloads, ResolvedYtDlpRuntime};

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
    pub active_downloads: ActiveDownloads,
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
            active_downloads: ActiveDownloads::default(),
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

    pub fn resolve_ytdlp_runtime(&self) -> AppResult<ResolvedYtDlpRuntime> {
        let config = self.tool_search_config()?;
        ResolvedYtDlpRuntime::discover(&config)
    }

    pub async fn get_info(
        &self,
        url: &str,
        cookie_source: Option<CookieSource>,
    ) -> AppResult<VideoInfo> {
        let runtime = self.resolve_ytdlp_runtime()?;
        let cookies = cookie_source.unwrap_or_default();
        ytdlp::get_info(url, &cookies, &runtime, None).await
    }

    pub async fn get_playlist_entries(
        &self,
        url: &str,
        cookie_source: Option<CookieSource>,
    ) -> AppResult<Vec<PlaylistEntry>> {
        let runtime = self.resolve_ytdlp_runtime()?;
        let cookies = cookie_source.unwrap_or_default();
        ytdlp::get_playlist_entries(url, &cookies, &runtime, None).await
    }

    pub async fn search_youtube(
        &self,
        query: &str,
        limit: Option<u32>,
        cookie_source: Option<CookieSource>,
    ) -> AppResult<Vec<SearchResult>> {
        let runtime = self.resolve_ytdlp_runtime()?;
        let cookies = cookie_source.unwrap_or_default();
        ytdlp::search_youtube(query, limit.unwrap_or(10), &cookies, &runtime, None).await
    }

    pub async fn download_media<F>(
        &self,
        options: DownloadOptions,
        on_event: F,
    ) -> AppResult<DownloadResult>
    where
        F: FnMut(DownloadProgressEvent) + Send,
    {
        let runtime = self.resolve_ytdlp_runtime()?;
        let max_history = self.get_settings()?.max_history;
        ytdlp::run_download(
            &options,
            &runtime,
            &self.db,
            max_history,
            &self.active_downloads,
            on_event,
        )
        .await
    }

    pub fn cancel_download(&self, download_id: &str) -> AppResult<bool> {
        self.active_downloads.cancel(download_id)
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
            commands::ytdlp::get_info,
            commands::ytdlp::get_playlist_entries,
            commands::ytdlp::search_youtube,
            commands::ytdlp::download_media,
            commands::ytdlp::cancel_download,
            commands::ytdlp::detect_browser_profiles,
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
        updated.language = AppLanguage::Tr;
        updated.max_concurrent_downloads = 10; // should clamp to 4
        let saved = state.save_settings(updated).expect("save settings");
        assert_eq!(saved.theme_mode, ThemeMode::Light);
        assert_eq!(saved.language, AppLanguage::Tr);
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
        assert_eq!(settings.language, AppLanguage::En);

        // 3. save_settings
        settings.language = AppLanguage::Tr;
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
        assert_eq!(saved.language, AppLanguage::Tr);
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

    #[test]
    fn tauri_ipc_router_executes_all_phase2_ytdlp_commands_end_to_end() {
        use crate::ytdlp::models::{BrowserProfileStatus, SUPPORTED_BROWSERS};

        let data = tempdir().expect("data dir");
        let work = tempdir().expect("work dir");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir out");

        let media_file = out_dir.join("IPC Video.mp4");
        fs::write(&media_file, vec![0u8; 1024 * 1024]).expect("write 1MB media");

        // Create deterministic stub payloads for info, playlist, search, and download
        let info_payload = work.path().join("info.json");
        fs::write(
            &info_payload,
            r#"{"id":"abc12345678","title":"IPC Video","webpage_url":"https://example.com/watch?v=abc12345678","duration":19,"formats":[{"format_id":"18","ext":"mp4","height":360}]}"#,
        )
        .expect("write info payload");

        let playlist_payload = work.path().join("playlist.json");
        fs::write(
            &playlist_payload,
            r#"{"_type":"playlist","id":"PL1","title":"My Playlist","entries":[{"id":"v1","ie_key":"Youtube","title":"First","duration":30},{"id":"v2","ie_key":"Youtube","title":"Second","duration":45}]}"#,
        )
        .expect("write playlist payload");

        let search_payload = work.path().join("search.json");
        fs::write(
            &search_payload,
            r#"{"_type":"playlist","id":"rust","entries":[{"id":"jNQXAC9IVRw","ie_key":"Youtube","title":"Me at the zoo","duration":19,"uploader":"jawed"}]}"#,
        )
        .expect("write search payload");

        let done_payload = work.path().join("done.txt");
        let done_json = serde_json::json!({
            "title": "IPC Video",
            "ext": "mp4",
            "webpage_url": "https://example.com/watch?v=abc12345678",
            "filepath": media_file.to_string_lossy().into_owned(),
        });
        fs::write(&done_payload, format!("RPM_DONE:{done_json}\n")).expect("write done");

        // Build a single stub executable that dispatches based on CLI flags
        #[cfg(windows)]
        let stub_path = {
            let p = work.path().join("stub_ytdlp.cmd");
            let script = format!(
                "@echo off\r\n\
                 set MODE=download\r\n\
                 :loop\r\n\
                 if \"%~1\"==\"\" goto run\r\n\
                 if \"%~1\"==\"--yes-playlist\" set MODE=playlist\r\n\
                 if \"%~1\"==\"--dump-single-json\" if \"%MODE%\"==\"download\" set MODE=info\r\n\
                 if \"%~1\"==\"--\" (\r\n\
                   set \"TARGET=%~2\"\r\n\
                   goto check_target\r\n\
                 )\r\n\
                 shift\r\n\
                 goto loop\r\n\
                 :check_target\r\n\
                 if \"%TARGET:~0,8%\"==\"ytsearch\" set MODE=search\r\n\
                 :run\r\n\
                 if \"%MODE%\"==\"playlist\" (type \"{}\" & exit /b 0)\r\n\
                 if \"%MODE%\"==\"search\" (type \"{}\" & exit /b 0)\r\n\
                 if \"%MODE%\"==\"info\" (type \"{}\" & exit /b 0)\r\n\
                 echo RPM_DL^|downloading^|524288^|1048576^|NA^|50.0%%^|524288.0^|512.00KiB/s^|1^|00:01^|1^|2^|IPC Video.mp4 1>&2\r\n\
                 type \"{}\"\r\n\
                 exit /b 0\r\n",
                playlist_payload.display(),
                search_payload.display(),
                info_payload.display(),
                done_payload.display()
            );
            fs::write(&p, script).expect("write stub cmd");
            p
        };
        #[cfg(unix)]
        let stub_path = {
            use std::os::unix::fs::PermissionsExt;
            let p = work.path().join("stub_ytdlp.sh");
            let script = format!(
                "#!/bin/sh\n\
                 case \"$*\" in\n\
                   *--yes-playlist*) cat '{}' ; exit 0 ;;\n\
                   *ytsearch*) cat '{}' ; exit 0 ;;\n\
                   *--dump-single-json*) cat '{}' ; exit 0 ;;\n\
                 esac\n\
                 echo 'RPM_DL|downloading|524288|1048576|NA|50.0%|524288.0|512.00KiB/s|1|00:01|1|2|IPC Video.mp4' >&2\n\
                 cat '{}'\n",
                playlist_payload.display(),
                search_payload.display(),
                info_payload.display(),
                done_payload.display()
            );
            fs::write(&p, script).expect("write stub sh");
            let mut perms = fs::metadata(&p).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).expect("chmod");
            p
        };

        let state = AppState::initialize(data.path().to_path_buf(), None).expect("init state");
        let mut settings = state.get_settings().expect("get settings");
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, stub_path.to_string_lossy().into_owned());
        state.save_settings(settings).expect("save stub tool path");

        let app = tauri::test::mock_builder()
            .manage(state)
            .invoke_handler(tauri::generate_handler![
                commands::list_history,
                commands::ytdlp::get_info,
                commands::ytdlp::get_playlist_entries,
                commands::ytdlp::search_youtube,
                commands::ytdlp::download_media,
                commands::ytdlp::cancel_download,
                commands::ytdlp::detect_browser_profiles,
            ])
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .expect("build mock tauri app");

        let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("build mock webview");

        let invoke_cmd = |cmd: &str, body: serde_json::Value| {
            tauri::test::get_ipc_response(
                &webview,
                tauri::webview::InvokeRequest {
                    cmd: cmd.into(),
                    callback: tauri::ipc::CallbackFn(0),
                    error: tauri::ipc::CallbackFn(1),
                    url: "http://tauri.localhost".parse().unwrap(),
                    body: body.into(),
                    headers: Default::default(),
                    invoke_key: tauri::test::INVOKE_KEY.to_string(),
                },
            )
        };

        // 1. detect_browser_profiles
        let profiles: Vec<BrowserProfileStatus> =
            invoke_cmd("detect_browser_profiles", serde_json::json!({}))
                .expect("detect_browser_profiles")
                .deserialize()
                .expect("deserialize profiles");
        assert_eq!(profiles.len(), SUPPORTED_BROWSERS.len());

        // 2. cancel_download (unknown ID -> false)
        let cancelled: bool = invoke_cmd(
            "cancel_download",
            serde_json::json!({ "downloadId": "missing-id" }),
        )
        .expect("cancel_download")
        .deserialize()
        .expect("deserialize bool");
        assert!(!cancelled);

        // 3. get_info (validation error on malicious flag-like URL)
        let bad_info_err = invoke_cmd("get_info", serde_json::json!({ "url": "--exec calc.exe" }))
            .expect_err("malicious URL must return IPC error");
        let err_val: serde_json::Value = bad_info_err;
        assert_eq!(err_val["code"], "VALIDATION_ERROR");

        // 4. get_info (valid)
        let info: VideoInfo = invoke_cmd(
            "get_info",
            serde_json::json!({ "url": "https://example.com/watch?v=abc12345678" }),
        )
        .expect("get_info")
        .deserialize()
        .expect("deserialize VideoInfo");
        assert_eq!(info.id, "abc12345678");
        assert_eq!(info.title, "IPC Video");
        assert_eq!(info.formats.len(), 1);

        // 5. get_playlist_entries
        let entries: Vec<PlaylistEntry> = invoke_cmd(
            "get_playlist_entries",
            serde_json::json!({ "url": "https://example.com/playlist?list=PL1" }),
        )
        .expect("get_playlist_entries")
        .deserialize()
        .expect("deserialize entries");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "First");
        assert_eq!(entries[1].index, 2);

        // 6. search_youtube
        let search: Vec<SearchResult> = invoke_cmd(
            "search_youtube",
            serde_json::json!({ "query": "Me at the zoo", "limit": 5 }),
        )
        .expect("search_youtube")
        .deserialize()
        .expect("deserialize search");
        assert_eq!(search.len(), 1);
        assert_eq!(search[0].uploader, "jawed");

        // 7. download_media (with Channel + SQLite history persistence)
        let dl_opts = DownloadOptions {
            url: "https://example.com/watch?v=abc12345678".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            download_id: Some("ipc-dl-1".to_string()),
            ..Default::default()
        };
        let dl_res: DownloadResult = invoke_cmd(
            "download_media",
            serde_json::json!({
                "options": dl_opts,
                "onEvent": "__CHANNEL__:42"
            }),
        )
        .expect("download_media")
        .deserialize()
        .expect("deserialize DownloadResult");
        assert_eq!(dl_res.download_id, "ipc-dl-1");
        assert_eq!(dl_res.items.len(), 1);
        assert!((dl_res.items[0].size_mb - 1.0).abs() < 0.01);

        // 8. Verify download was persisted to SQLite download_history via list_history IPC
        let history: Vec<HistoryEntry> = invoke_cmd("list_history", serde_json::json!({}))
            .expect("list_history")
            .deserialize()
            .expect("deserialize history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].title, "IPC Video");
    }

    #[tokio::test]
    async fn tauri_channel_delivers_serialized_download_progress_events_in_order() {
        use std::sync::{Arc, Mutex};
        use tauri::ipc::{Channel, InvokeResponseBody};

        let data = tempdir().expect("data dir");
        let work = tempdir().expect("work dir");
        let out_dir = work.path().join("downloads");
        fs::create_dir_all(&out_dir).expect("mkdir out");

        let media_file = out_dir.join("Channel Video.mp4");
        fs::write(&media_file, vec![0u8; 512 * 1024]).expect("write media");

        let done_payload = work.path().join("done.txt");
        let done_json = serde_json::json!({
            "title": "Channel Video",
            "ext": "mp4",
            "webpage_url": "https://example.com/watch?v=chan123",
            "filepath": media_file.to_string_lossy().into_owned(),
        });
        fs::write(&done_payload, format!("RPM_DONE:{done_json}\n")).expect("write done");

        #[cfg(windows)]
        let stub_path = {
            let p = work.path().join("chan_stub.cmd");
            let script = format!(
                "@echo off\r\n\
                 echo RPM_DL^|downloading^|262144^|524288^|NA^|50.0%%^|262144.0^|256.00KiB/s^|1^|00:01^|1^|2^|Channel Video.mp4 1>&2\r\n\
                 echo RPM_PP^|started^|Merger^|Channel Video.mp4 1>&2\r\n\
                 type \"{}\"\r\n\
                 exit /b 0\r\n",
                done_payload.display()
            );
            fs::write(&p, script).expect("write cmd");
            p
        };
        #[cfg(unix)]
        let stub_path = {
            use std::os::unix::fs::PermissionsExt;
            let p = work.path().join("chan_stub.sh");
            let script = format!(
                "#!/bin/sh\n\
                 echo 'RPM_DL|downloading|262144|524288|NA|50.0%|262144.0|256.00KiB/s|1|00:01|1|2|Channel Video.mp4' >&2\n\
                 echo 'RPM_PP|started|Merger|Channel Video.mp4' >&2\n\
                 cat '{}'\n",
                done_payload.display()
            );
            fs::write(&p, script).expect("write sh");
            let mut perms = fs::metadata(&p).expect("meta").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).expect("chmod");
            p
        };

        let state = AppState::initialize(data.path().to_path_buf(), None).expect("init state");
        let mut settings = state.get_settings().expect("get settings");
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, stub_path.to_string_lossy().into_owned());
        state.save_settings(settings).expect("save stub tool path");

        let received = Arc::new(Mutex::new(Vec::<DownloadProgressEvent>::new()));
        let received_cb = Arc::clone(&received);
        let channel: Channel<DownloadProgressEvent> = Channel::new(move |body| {
            let InvokeResponseBody::Json(raw) = body else {
                panic!("expected JSON channel payload");
            };
            let evt: DownloadProgressEvent =
                serde_json::from_str(&raw).expect("deserialize channel event");
            received_cb.lock().expect("lock").push(evt);
            Ok(())
        });

        let dl_opts = DownloadOptions {
            url: "https://example.com/watch?v=chan123".to_string(),
            output_dir: out_dir.to_string_lossy().into_owned(),
            download_id: Some("chan-dl-1".to_string()),
            ..Default::default()
        };

        let res = state
            .download_media(dl_opts, move |event| {
                channel.send(event).expect("send on Channel");
            })
            .await
            .expect("download_media succeeds");

        assert_eq!(res.download_id, "chan-dl-1");
        let events = received.lock().expect("lock");
        assert!(matches!(
            events.first(),
            Some(DownloadProgressEvent::Started { download_id, .. }) if download_id == "chan-dl-1"
        ));
        assert!(events.iter().any(|e| matches!(
            e,
            DownloadProgressEvent::Progress {
                percent,
                fragment_index: Some(1),
                fragment_count: Some(2),
                ..
            } if (*percent - 50.0).abs() < 0.01
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            DownloadProgressEvent::PostProcess {
                stage: crate::ytdlp::models::PostProcessStage::Merging,
                ..
            }
        )));
        assert!(matches!(
            events.last(),
            Some(DownloadProgressEvent::Completed { download_id, .. }) if download_id == "chan-dl-1"
        ));
    }
}
