use serde::Serialize;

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

#[tauri::command]
fn get_app_info() -> AppInfo {
    build_app_info()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![get_app_info])
        .run(tauri::generate_context!())
        .expect("error while running RPM's Media Tool");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_info_has_expected_metadata() {
        let info = build_app_info();
        assert_eq!(info.name, "RPM's Media Tool");
        assert_eq!(info.version, "3.0.0");
        assert_eq!(info.app_id, "rpms.mediatool.downloader.3.0");
        assert!(!info.platform.is_empty());
    }
}
