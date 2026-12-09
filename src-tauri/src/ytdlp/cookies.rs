use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{AppError, AppResult};
use crate::ytdlp::models::{BrowserProfileStatus, CookieSource, SUPPORTED_BROWSERS};

/// Injectable environment directories for deterministic browser profile detection.
#[derive(Debug, Clone, Default)]
pub struct BrowserEnv {
    pub local_app_data: Option<PathBuf>,
    pub app_data: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
}

impl BrowserEnv {
    pub fn from_system() -> Self {
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::data_local_dir);
        let app_data = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::config_dir);
        let home_dir = dirs::home_dir();

        Self {
            local_app_data,
            app_data,
            home_dir,
        }
    }
}

/// Validates and normalizes a browser identifier against `SUPPORTED_BROWSERS`.
pub fn normalize_browser_name(raw: &str) -> AppResult<String> {
    let normalized = raw.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return Err(AppError::Validation(
            "Cookie browser name cannot be empty".to_string(),
        ));
    }
    if SUPPORTED_BROWSERS.contains(&normalized.as_str()) {
        Ok(normalized)
    } else {
        Err(AppError::Validation(format!(
            "Unsupported cookie browser '{raw}'. Supported browsers: {}",
            SUPPORTED_BROWSERS.join(", ")
        )))
    }
}

/// Operating system family for browser profile path resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetPlatform {
    Windows,
    MacOs,
    Linux,
}

impl TargetPlatform {
    pub const fn current() -> Self {
        #[cfg(windows)]
        {
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(all(not(windows), not(target_os = "macos")))]
        {
            Self::Linux
        }
    }
}

/// Returns candidate profile root directories for a browser on a given `platform`.
/// Mirrors `BROWSER_PROFILE_PATHS` in `legacy-python/downloader.py`.
pub fn browser_profile_candidates_for_platform(
    browser: &str,
    env: &BrowserEnv,
    platform: TargetPlatform,
) -> Vec<PathBuf> {
    let name = browser.trim().to_ascii_lowercase();
    let mut candidates = Vec::new();

    match platform {
        TargetPlatform::Windows => match name.as_str() {
            "chrome" => {
                if let Some(local) = &env.local_app_data {
                    candidates.push(local.join("Google").join("Chrome").join("User Data"));
                }
            }
            "brave" => {
                if let Some(local) = &env.local_app_data {
                    candidates.push(
                        local
                            .join("BraveSoftware")
                            .join("Brave-Browser")
                            .join("User Data"),
                    );
                }
            }
            "firefox" => {
                if let Some(roaming) = &env.app_data {
                    candidates.push(roaming.join("Mozilla").join("Firefox").join("Profiles"));
                }
            }
            "edge" => {
                if let Some(local) = &env.local_app_data {
                    candidates.push(local.join("Microsoft").join("Edge").join("User Data"));
                }
            }
            "opera" => {
                if let Some(roaming) = &env.app_data {
                    candidates.push(roaming.join("Opera Software").join("Opera Stable"));
                    candidates.push(roaming.join("Opera Software").join("Opera GX Stable"));
                }
            }
            "chromium" => {
                if let Some(local) = &env.local_app_data {
                    candidates.push(local.join("Chromium").join("User Data"));
                }
            }
            "vivaldi" => {
                if let Some(local) = &env.local_app_data {
                    candidates.push(local.join("Vivaldi").join("User Data"));
                }
            }
            _ => {}
        },
        TargetPlatform::MacOs => {
            if let Some(home) = &env.home_dir {
                let app_support = home.join("Library").join("Application Support");
                match name.as_str() {
                    "chrome" => candidates.push(app_support.join("Google").join("Chrome")),
                    "brave" => {
                        candidates.push(app_support.join("BraveSoftware").join("Brave-Browser"));
                    }
                    "firefox" => candidates.push(app_support.join("Firefox").join("Profiles")),
                    "edge" => candidates.push(app_support.join("Microsoft Edge")),
                    "opera" => {
                        candidates.push(app_support.join("com.operasoftware.Opera"));
                        candidates.push(app_support.join("com.operasoftware.OperaGX"));
                    }
                    "chromium" => candidates.push(app_support.join("Chromium")),
                    "vivaldi" => candidates.push(app_support.join("Vivaldi")),
                    "safari" => {
                        candidates.push(
                            home.join("Library")
                                .join("Containers")
                                .join("com.apple.Safari")
                                .join("Data")
                                .join("Library")
                                .join("Cookies"),
                        );
                        candidates.push(home.join("Library").join("Cookies"));
                    }
                    _ => {}
                }
            }
        }
        TargetPlatform::Linux => {
            if let Some(home) = &env.home_dir {
                let config = home.join(".config");
                match name.as_str() {
                    "chrome" => candidates.push(config.join("google-chrome")),
                    "brave" => candidates.push(config.join("BraveSoftware").join("Brave-Browser")),
                    "firefox" => candidates.push(home.join(".mozilla").join("firefox")),
                    "edge" => candidates.push(config.join("microsoft-edge")),
                    "opera" => candidates.push(config.join("opera")),
                    "chromium" => candidates.push(config.join("chromium")),
                    "vivaldi" => candidates.push(config.join("vivaldi")),
                    _ => {}
                }
            }
        }
    }

    candidates
}

/// Returns candidate profile root directories for a browser on the current OS.
pub fn browser_profile_candidates(browser: &str, env: &BrowserEnv) -> Vec<PathBuf> {
    browser_profile_candidates_for_platform(browser, env, TargetPlatform::current())
}

/// Returns the first existing browser profile root directory for `browser`.
pub fn detect_browser_profile_path(browser: &str, env: &BrowserEnv) -> Option<PathBuf> {
    browser_profile_candidates(browser, env)
        .into_iter()
        .find(|candidate| candidate.is_dir())
}

/// Discovers named sub-profiles inside a detected browser user-data directory.
pub fn discover_browser_subprofiles(browser: &str, root: &Path) -> Vec<String> {
    let name = browser.trim().to_ascii_lowercase();
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };

    let mut profiles = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(dir_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };

        let is_profile = match name.as_str() {
            "firefox" => path.join("cookies.sqlite").is_file() || path.join("prefs.js").is_file(),
            "chrome" | "brave" | "edge" | "chromium" | "vivaldi" => {
                (dir_name == "Default" || dir_name.starts_with("Profile "))
                    && (path.join("Network").join("Cookies").is_file()
                        || path.join("Cookies").is_file()
                        || path.join("Preferences").is_file())
            }
            _ => false,
        };

        if is_profile {
            profiles.push(dir_name.to_string());
        }
    }

    profiles.sort();
    profiles
}

/// Probes all supported browsers using `env` and returns their detection status.
pub fn detect_all_browser_profiles(env: &BrowserEnv) -> Vec<BrowserProfileStatus> {
    SUPPORTED_BROWSERS
        .iter()
        .map(|browser| {
            let detected_path = detect_browser_profile_path(browser, env);
            let profiles = detected_path
                .as_deref()
                .map(|root| discover_browser_subprofiles(browser, root))
                .unwrap_or_default();
            BrowserProfileStatus {
                browser: (*browser).to_string(),
                detected: detected_path.is_some(),
                profile_path: detected_path.map(|p| p.to_string_lossy().into_owned()),
                profiles,
            }
        })
        .collect()
}

/// Probes all supported browsers against the current OS environment.
pub fn detect_system_browser_profiles() -> Vec<BrowserProfileStatus> {
    let env = BrowserEnv::from_system();
    detect_all_browser_profiles(&env)
}

/// Inspects `yt-dlp` stderr output and maps browser cookie DB lock errors to
/// `AppError::CookieDbLocked` (`COOKIE_DB_LOCKED`).
pub fn detect_cookie_db_locked(stderr: &str, cookie_source: &CookieSource) -> Option<AppError> {
    // Plain Netscape cookie files (`--cookies <file>`) do not read a browser SQLite DB;
    // file permission/sharing errors on them must not trigger the browser-locked flow.
    if matches!(cookie_source, CookieSource::File { .. }) {
        return None;
    }

    let browser_from_source = match cookie_source {
        CookieSource::Browser { browser, .. } if !browser.trim().is_empty() => {
            Some(browser.trim().to_ascii_lowercase())
        }
        _ => None,
    };

    let matched_line = find_cookie_lock_line(stderr, browser_from_source.is_some())?;
    let browser = browser_from_source
        .or_else(|| infer_browser_from_error_text(stderr))
        .unwrap_or_else(|| "browser".to_string());

    Some(AppError::CookieDbLocked {
        browser,
        detail: matched_line,
    })
}

fn is_lock_phrase(lower: &str) -> bool {
    lower.contains("could not copy")
        || lower.contains("database is locked")
        || lower.contains("being used by another process")
        || lower.contains("winerror 32")
        || lower.contains("sharing violation")
        || lower.contains("failed to copy")
        || lower.contains("permission denied")
}

fn find_cookie_lock_line(stderr: &str, using_browser_cookies: bool) -> Option<String> {
    for raw_line in stderr.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();

        let is_copy_lock = lower.contains("could not copy") && lower.contains("cookie");
        let is_cookie_file_lock = lower.contains("cookie") && is_lock_phrase(&lower);
        let is_sqlite_lock_with_browser =
            using_browser_cookies && lower.contains("sqlite3.operationalerror: database is locked");

        if is_copy_lock || is_cookie_file_lock || is_sqlite_lock_with_browser {
            return Some(trimmed.to_string());
        }
    }

    // Handle multi-line errors where "cookie" appears on one line (e.g., traceback path)
    // and the lock phrase appears on a subsequent line.
    let full_lower = stderr.to_ascii_lowercase();
    if (full_lower.contains("could not copy") && full_lower.contains("cookie"))
        || (full_lower.contains("cookie")
            && (full_lower.contains("database is locked")
                || full_lower.contains("being used by another process")
                || full_lower.contains("winerror 32")
                || full_lower.contains("sharing violation")
                || (using_browser_cookies && full_lower.contains("permission denied"))))
    {
        let fallback = stderr
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| {
                if l.is_empty() {
                    return false;
                }
                let low = l.to_ascii_lowercase();
                low.starts_with("error:") || is_lock_phrase(&low)
            })
            .or_else(|| stderr.lines().rev().map(str::trim).find(|l| !l.is_empty()))
            .unwrap_or("Browser cookie database is locked")
            .to_string();
        return Some(fallback);
    }

    None
}

fn contains_ascii_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut search_start = 0;
    while let Some(offset) = haystack[search_start..].find(needle) {
        let start = search_start + offset;
        let end = start + needle.len();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        search_start = start + 1;
    }
    false
}

fn infer_browser_from_error_text(stderr: &str) -> Option<String> {
    let lower = stderr.to_ascii_lowercase();
    for browser in SUPPORTED_BROWSERS {
        let copy_pattern = format!("could not copy {browser} cookie");
        if lower.contains(&copy_pattern) {
            return Some((*browser).to_string());
        }
    }
    for browser in SUPPORTED_BROWSERS {
        if contains_ascii_word(&lower, browser) {
            return Some((*browser).to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn normalize_browser_name_accepts_supported_and_rejects_invalid() {
        assert_eq!(normalize_browser_name(" Chrome ").unwrap(), "chrome");
        assert_eq!(normalize_browser_name("FIREFOX").unwrap(), "firefox");
        assert_eq!(normalize_browser_name("brave").unwrap(), "brave");

        let empty_err = normalize_browser_name("   ").expect_err("empty must fail");
        assert_eq!(empty_err.code(), "VALIDATION_ERROR");

        let unknown_err = normalize_browser_name("netscape").expect_err("unknown must fail");
        assert_eq!(unknown_err.code(), "VALIDATION_ERROR");
    }

    #[test]
    fn detects_browser_profiles_and_subprofiles_from_injectable_env() {
        let root = tempdir().expect("tempdir");
        let local = root.path().join("LocalAppData");
        let roaming = root.path().join("RoamingAppData");
        let home = root.path().join("Home");

        let env = BrowserEnv {
            local_app_data: Some(local.clone()),
            app_data: Some(roaming.clone()),
            home_dir: Some(home.clone()),
        };

        // Create Chrome + Default & Profile 1 under the active platform's expected candidate path
        let chrome_root = browser_profile_candidates("chrome", &env)
            .into_iter()
            .next()
            .expect("chrome candidate");
        fs::create_dir_all(chrome_root.join("Default").join("Network")).expect("mkdir default");
        fs::write(
            chrome_root.join("Default").join("Network").join("Cookies"),
            b"sqlite",
        )
        .expect("write cookies");
        fs::create_dir_all(chrome_root.join("Profile 1")).expect("mkdir profile 1");
        fs::write(chrome_root.join("Profile 1").join("Preferences"), b"{}").expect("write prefs");
        fs::create_dir_all(chrome_root.join("Crashpad")).expect("mkdir non-profile");

        // Create Firefox profile dir with cookies.sqlite
        let firefox_root = browser_profile_candidates("firefox", &env)
            .into_iter()
            .next()
            .expect("firefox candidate");
        fs::create_dir_all(firefox_root.join("abcd1234.default-release")).expect("mkdir ff");
        fs::write(
            firefox_root
                .join("abcd1234.default-release")
                .join("cookies.sqlite"),
            b"sqlite",
        )
        .expect("write ff cookies");

        assert_eq!(
            detect_browser_profile_path("chrome", &env),
            Some(chrome_root.clone())
        );
        assert_eq!(
            detect_browser_profile_path("firefox", &env),
            Some(firefox_root.clone())
        );
        assert_eq!(detect_browser_profile_path("edge", &env), None);

        let all = detect_all_browser_profiles(&env);
        assert_eq!(all.len(), SUPPORTED_BROWSERS.len());

        let chrome_status = all.iter().find(|s| s.browser == "chrome").expect("chrome");
        assert!(chrome_status.detected);
        assert_eq!(
            chrome_status.profile_path.as_deref(),
            Some(chrome_root.to_string_lossy().as_ref())
        );
        assert_eq!(chrome_status.profiles, vec!["Default", "Profile 1"]);

        let ff_status = all
            .iter()
            .find(|s| s.browser == "firefox")
            .expect("firefox");
        assert!(ff_status.detected);
        assert_eq!(ff_status.profiles, vec!["abcd1234.default-release"]);

        let edge_status = all.iter().find(|s| s.browser == "edge").expect("edge");
        assert!(!edge_status.detected);
        assert!(edge_status.profile_path.is_none());
        assert!(edge_status.profiles.is_empty());
    }

    #[test]
    fn maps_chromium_could_not_copy_cookie_database_to_cookie_db_locked() {
        let stderr = "WARNING: something\nERROR: Could not copy Chrome cookie database. See  https://github.com/yt-dlp/yt-dlp/issues/7271  for more info\n";
        let err = detect_cookie_db_locked(
            stderr,
            &CookieSource::Browser {
                browser: "chrome".to_string(),
                profile: None,
            },
        )
        .expect("must detect COOKIE_DB_LOCKED");

        assert_eq!(err.code(), "COOKIE_DB_LOCKED");
        let encoded = serde_json::to_value(&err).expect("serialize");
        assert_eq!(encoded["code"], "COOKIE_DB_LOCKED");
        assert_eq!(encoded["details"]["browser"], "chrome");
        assert!(
            encoded["details"]["detail"]
                .as_str()
                .expect("detail")
                .contains("Could not copy Chrome cookie database")
        );
    }

    #[test]
    fn maps_winerror_32_and_sqlite_locked_and_infers_browser_when_source_none() {
        let win32_stderr = "ERROR: [WinError 32] The process cannot access the file because it is being used by another process: 'C:\\Users\\test\\AppData\\Local\\BraveSoftware\\Brave-Browser\\User Data\\Default\\Network\\Cookies'";
        let err = detect_cookie_db_locked(win32_stderr, &CookieSource::None)
            .expect("must detect WinError 32 cookie lock");
        assert_eq!(err.code(), "COOKIE_DB_LOCKED");
        let encoded = serde_json::to_value(&err).expect("serialize");
        assert_eq!(encoded["details"]["browser"], "brave");

        let sqlite_stderr = "Traceback...\nsqlite3.OperationalError: database is locked\n";
        let err2 = detect_cookie_db_locked(
            sqlite_stderr,
            &CookieSource::Browser {
                browser: "edge".to_string(),
                profile: Some("Default".to_string()),
            },
        )
        .expect("must detect sqlite lock when browser cookies enabled");
        assert_eq!(err2.code(), "COOKIE_DB_LOCKED");
        assert_eq!(
            serde_json::to_value(&err2).expect("ser")["details"]["browser"],
            "edge"
        );
    }

    #[test]
    fn does_not_falsely_map_unrelated_errors_to_cookie_db_locked() {
        let network_err = "ERROR: [youtube] dQw4w9WgXcQ: Video unavailable. This video is private.";
        assert!(
            detect_cookie_db_locked(
                network_err,
                &CookieSource::Browser {
                    browser: "chrome".to_string(),
                    profile: None,
                },
            )
            .is_none()
        );

        let sqlite_without_browser = "sqlite3.OperationalError: database is locked";
        assert!(detect_cookie_db_locked(sqlite_without_browser, &CookieSource::None).is_none());

        // CookieSource::File permission/sharing errors are text-file I/O errors, not browser DB locks.
        let file_perm_err =
            "ERROR: [Errno 13] Permission denied: 'C:\\restricted\\chrome_cookies.txt'";
        assert!(
            detect_cookie_db_locked(
                file_perm_err,
                &CookieSource::File {
                    path: r"C:\restricted\chrome_cookies.txt".to_string(),
                },
            )
            .is_none()
        );
    }

    #[test]
    fn avoids_substring_browser_false_matches_and_selects_real_traceback_error_line() {
        // "OperationalError" contains "opera" and "knowledge" contains "edge":
        // neither may be mis-inferred as a browser name.
        let traceback = "Traceback (most recent call last):\n\
                         File \"yt_dlp/cookies.py\", line 120, in extract_cookies\n\
                         # See knowledge base for cookie operation details\n\
                         sqlite3.OperationalError: database is locked\n";

        let err = detect_cookie_db_locked(traceback, &CookieSource::None)
            .expect("must detect multi-line cookie sqlite lock");
        assert_eq!(err.code(), "COOKIE_DB_LOCKED");
        let encoded = serde_json::to_value(&err).expect("serialize");
        assert_eq!(encoded["details"]["browser"], "browser");
        assert_eq!(
            encoded["details"]["detail"],
            "sqlite3.OperationalError: database is locked"
        );
    }

    #[test]
    fn builds_candidate_paths_for_windows_macos_and_linux_platforms() {
        let env = BrowserEnv {
            local_app_data: Some(PathBuf::from("C:/Local")),
            app_data: Some(PathBuf::from("C:/Roaming")),
            home_dir: Some(PathBuf::from("/home/tester")),
        };

        let win_chrome =
            browser_profile_candidates_for_platform("chrome", &env, TargetPlatform::Windows);
        assert_eq!(
            win_chrome,
            vec![PathBuf::from("C:/Local/Google/Chrome/User Data")]
        );
        let win_opera =
            browser_profile_candidates_for_platform("opera", &env, TargetPlatform::Windows);
        assert_eq!(win_opera.len(), 2);

        let mac_safari =
            browser_profile_candidates_for_platform("safari", &env, TargetPlatform::MacOs);
        assert_eq!(mac_safari.len(), 2);
        assert!(mac_safari[0].to_string_lossy().contains("com.apple.Safari"));

        let linux_ff =
            browser_profile_candidates_for_platform("firefox", &env, TargetPlatform::Linux);
        assert_eq!(
            linux_ff,
            vec![PathBuf::from("/home/tester/.mozilla/firefox")]
        );
        let linux_chrome =
            browser_profile_candidates_for_platform("chrome", &env, TargetPlatform::Linux);
        assert_eq!(
            linux_chrome,
            vec![PathBuf::from("/home/tester/.config/google-chrome")]
        );
    }
}
