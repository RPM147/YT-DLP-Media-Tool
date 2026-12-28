pub mod db;
pub mod watches;

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::tools::{MANAGED_APP_DIR_NAME, ToolKind};
use crate::ytdlp::args::{
    normalize_sponsorblock_categories, validate_output_template, validate_proxy_url,
    validate_rate_limit, validate_subtitle_format,
};
use crate::ytdlp::cookies::normalize_browser_name;
use crate::ytdlp::models::{
    CookieSource, DEFAULT_OUTPUT_TEMPLATE, SponsorBlockMode, default_sponsorblock_categories,
    default_subtitle_include_auto,
};

pub const DOWNLOAD_ARCHIVE_FILENAME: &str = "download-archive.txt";
pub const MAX_ROUTING_RULES: usize = 50;
pub const SETTINGS_BUNDLE_SCHEMA_VERSION: u32 = 1;
pub const MAX_SETTINGS_BUNDLE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_CUSTOM_PRESETS: usize = 50;
pub const MAX_CUSTOM_PROMPT_RECIPES: usize = 30;
pub const SETTINGS_FILENAME: &str = "settings.json";
pub const DATABASE_FILENAME: &str = "app.db";
pub const LEGACY_SETTINGS_FILENAME: &str = ".mediafetch_settings.json";
pub const LEGACY_HISTORY_FILENAME: &str = ".mediafetch_history.json";
pub const DEFAULT_ACCENT_HEX: &str = "#89b4fa";

fn default_strip_timestamps() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct LlmPromptRecipe {
    pub id: String,
    pub name: String,
    pub prompt: String,
    #[serde(default = "default_strip_timestamps")]
    pub strip_timestamps: bool,
}

impl Default for LlmPromptRecipe {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            prompt: String::new(),
            strip_timestamps: default_strip_timestamps(),
        }
    }
}

impl LlmPromptRecipe {
    fn sanitize(&mut self, ids: &mut HashSet<String>) -> bool {
        if self.id.contains(char::is_control)
            || self.name.contains(char::is_control)
            || self
                .prompt
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return false;
        }
        self.id = self.id.trim().to_owned();
        if self.id.is_empty() || self.id.starts_with("builtin-") || ids.contains(&self.id) {
            return false;
        }
        self.name = self
            .name
            .trim()
            .chars()
            .take(60)
            .collect::<String>()
            .trim_end()
            .to_owned();
        self.prompt = self
            .prompt
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .trim()
            .chars()
            .take(4000)
            .collect::<String>()
            .trim_end()
            .to_owned();
        !self.name.is_empty() && !self.prompt.is_empty() && ids.insert(self.id.clone())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AutoRoutingRule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_contains: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_duration_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_duration_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
}

impl Default for AutoRoutingRule {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            enabled: true,
            host_pattern: None,
            channel_contains: None,
            min_duration_secs: None,
            max_duration_secs: None,
            preset_id: None,
            output_dir: None,
        }
    }
}

// Inspect raw separators before path normalization, including mixed Win32 device prefixes.
fn safe_absolute_path(raw: &str) -> Option<&str> {
    let path = raw.trim();
    let rest = match path.as_bytes() {
        [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => &path[2..],
        [b'/' | b'\\', b'/' | b'\\', b'.' | b'?', b'/' | b'\\', ..] => return None,
        _ => path,
    };
    (!raw.contains(char::is_control)
        && !rest.contains(':')
        && !rest.split(['/', '\\']).any(|part| part.trim_end() == "..")
        && Path::new(path).is_absolute())
    .then_some(path)
}

impl AutoRoutingRule {
    pub fn sanitize(&mut self, ids: &mut HashSet<String>) -> bool {
        if self.id.contains(char::is_control) || self.name.contains(char::is_control) {
            return false;
        }
        self.id = self.id.trim().to_owned();
        self.name = self
            .name
            .trim()
            .chars()
            .take(60)
            .collect::<String>()
            .trim_end()
            .to_owned();
        if self.id.is_empty() || self.id.chars().count() > 80 || self.name.is_empty() {
            return false;
        }
        let clean = |value: &Option<String>, max: usize| {
            value
                .as_deref()
                .filter(|s| !s.contains(char::is_control))
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.chars().count() <= max)
                .map(str::to_owned)
        };
        self.host_pattern = clean(&self.host_pattern, 240);
        self.channel_contains = clean(&self.channel_contains, 120);
        self.preset_id = clean(&self.preset_id, 80);
        self.output_dir = self
            .output_dir
            .as_deref()
            .and_then(safe_absolute_path)
            .map(str::to_owned);
        if matches!((self.min_duration_secs, self.max_duration_secs), (Some(min), Some(max)) if min > max)
        {
            return false;
        }
        self.min_duration_secs = self.min_duration_secs.map(|s| s.min(604_800));
        self.max_duration_secs = self.max_duration_secs.map(|s| s.min(604_800));
        (self.host_pattern.is_some()
            || self.channel_contains.is_some()
            || self.min_duration_secs.is_some()
            || self.max_duration_secs.is_some())
            && (self.preset_id.is_some() || self.output_dir.is_some())
            && ids.insert(self.id.clone())
    }
}

/// Application UI theme mode (Catppuccin Mocha dark / Latte light).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

/// Application UI language.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum AppLanguage {
    #[default]
    En,
    Tr,
}

/// Only reusable download preferences belong here. Credentials and per-video selectors stay out.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DownloadPreset {
    pub id: String,
    pub name: String,
    pub quality: String,
    pub format: String,
    pub audio_quality: String,
    pub subtitles: bool,
    #[serde(default = "default_subtitle_include_auto")]
    pub subtitle_include_auto: bool,
    #[serde(default)]
    pub subtitle_embed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_format: Option<String>,
    #[serde(default)]
    pub subtitle_only: bool,
    pub subtitle_langs: Vec<String>,
    pub embed_thumbnail: bool,
    pub embed_metadata: bool,
    pub embed_chapters: bool,
    pub write_description: bool,
    pub output_template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<String>,
    pub sponsorblock_mode: SponsorBlockMode,
    pub sponsorblock_categories: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    #[serde(default)]
    pub use_download_archive: bool,
}

impl Default for DownloadPreset {
    fn default() -> Self {
        let opts = crate::ytdlp::models::DownloadOptions::default();
        Self {
            id: String::new(),
            name: String::new(),
            quality: opts.quality,
            format: opts.format,
            audio_quality: opts.audio_quality,
            subtitle_include_auto: opts.subtitle_include_auto,
            subtitle_embed: opts.subtitle_embed,
            subtitle_format: opts.subtitle_format,
            subtitle_only: opts.subtitle_only,
            subtitles: opts.subtitles,
            subtitle_langs: opts.subtitle_langs,
            embed_thumbnail: opts.embed_thumbnail,
            embed_metadata: opts.embed_metadata,
            embed_chapters: opts.embed_chapters,
            write_description: opts.write_description,
            output_template: opts.output_template,
            rate_limit: opts.rate_limit,
            sponsorblock_mode: opts.sponsorblock_mode,
            sponsorblock_categories: opts.sponsorblock_categories,
            output_dir: None,
            use_download_archive: false,
        }
    }
}

impl DownloadPreset {
    fn sanitize(&mut self, ids: &mut HashSet<String>) -> bool {
        use crate::ytdlp::models::{AUDIO_QUALITIES, VIDEO_QUALITIES};
        if self.name.trim().is_empty()
            || self.name.chars().any(char::is_control)
            || self.id.chars().any(char::is_control)
        {
            return false;
        }
        self.id = self.id.trim().to_owned();
        if self.id.is_empty() || self.id.starts_with("builtin-") || !ids.insert(self.id.clone()) {
            return false;
        }
        self.name = self
            .name
            .trim()
            .chars()
            .take(60)
            .collect::<String>()
            .trim_end()
            .to_owned();
        self.quality = VIDEO_QUALITIES
            .iter()
            .copied()
            .find(|q| q.eq_ignore_ascii_case(self.quality.trim()))
            .unwrap_or("Best Quality")
            .to_owned();
        self.format = crate::ytdlp::args::effective_output_format(&self.quality, &self.format);
        self.audio_quality = AUDIO_QUALITIES
            .iter()
            .copied()
            .find(|q| q.eq_ignore_ascii_case(self.audio_quality.trim()))
            .unwrap_or("192")
            .to_owned();
        let mut langs = HashSet::new();
        self.subtitle_langs.retain_mut(|lang| {
            if lang.chars().any(char::is_control) {
                return false;
            }
            *lang = lang.trim().to_owned();
            !lang.is_empty() && !lang.starts_with("--") && langs.insert(lang.clone())
        });
        if self.subtitle_langs.is_empty() {
            self.subtitle_langs = Self::default().subtitle_langs;
        }
        self.output_template = validate_output_template(&self.output_template)
            .unwrap_or_else(|_| DEFAULT_OUTPUT_TEMPLATE.to_owned());
        self.subtitle_format =
            validate_subtitle_format(self.subtitle_format.as_deref()).unwrap_or_default();
        self.rate_limit = validate_rate_limit(self.rate_limit.as_deref()).unwrap_or_default();
        self.sponsorblock_categories =
            normalize_sponsorblock_categories(&self.sponsorblock_categories, false)
                .unwrap_or_default();
        if self.sponsorblock_categories.is_empty() {
            self.sponsorblock_categories = default_sponsorblock_categories();
        }
        self.output_dir = self
            .output_dir
            .as_deref()
            .filter(|s| !s.chars().any(char::is_control) && !s.trim().is_empty())
            .map(|s| s.trim().to_owned());
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadArchiveStatus {
    pub path: String,
    pub exists: bool,
    pub entry_count: usize,
    pub file_size_bytes: u64,
}

pub fn validate_download_archive_path(raw: Option<&str>) -> AppResult<Option<String>> {
    let Some(raw) = raw else { return Ok(None) };
    let path = raw.trim();
    if raw.chars().any(char::is_control) {
        return Err(AppError::Validation(
            "Control characters in archive path".into(),
        ));
    }
    if path.is_empty() {
        return Ok(None);
    }
    // Only a drive prefix may contain a colon, never an NTFS stream name.
    let rest = match path.as_bytes() {
        [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => &path[2..],
        _ => path,
    };
    let filename = rest.rsplit(['/', '\\']).next().unwrap_or_default();
    if rest.contains(':')
        || Path::new(path)
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        || rest.split(['/', '\\']).any(|part| part == "..")
        || !Path::new(filename)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
    {
        return Err(AppError::Validation(
            "Expected a .txt download archive without parent traversal or alternate streams".into(),
        ));
    }
    Ok(Some(path.to_owned()))
}

pub fn resolve_download_archive_path(data_dir: &Path, settings: &AppSettings) -> PathBuf {
    data_dir.join(
        settings
            .download_archive_path
            .as_deref()
            .unwrap_or(DOWNLOAD_ARCHIVE_FILENAME),
    )
}

pub fn inspect_download_archive(path: &Path) -> AppResult<DownloadArchiveStatus> {
    let mut status = DownloadArchiveStatus {
        path: path.to_string_lossy().into_owned(),
        exists: false,
        entry_count: 0,
        file_size_bytes: 0,
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(status),
        Err(err) => return Err(err.into()),
    };
    status.exists = true;
    status.file_size_bytes = file.metadata()?.len();
    for line in BufReader::new(file).lines() {
        let line = line?;
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') {
            status.entry_count += 1;
        }
    }
    Ok(status)
}

pub fn clear_download_archive(path: &Path) -> AppResult<usize> {
    let status = inspect_download_archive(path)?;
    if status.exists {
        fs::remove_file(path)?;
    }
    Ok(status.entry_count)
}

/// Offered intervals between checks of followed channels and playlists.
const WATCH_INTERVAL_HOURS: [u32; 5] = [1, 3, 6, 12, 24];
const DEFAULT_WATCH_INTERVAL_HOURS: u32 = 6;

/// Persistent user configuration (`%APPDATA%/RPMsMediaTool/settings.json`).
/// Fully backward-compatible with legacy `~/.mediafetch_settings.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppSettings {
    // Legacy v2.3 fields (compatible with legacy-python/core/config.py)
    pub download_path: String,
    pub default_quality: String,
    pub default_format: String,
    pub default_audio_quality: String,
    #[serde(default = "default_subtitle_include_auto")]
    pub subtitle_include_auto: bool,
    #[serde(default)]
    pub subtitle_embed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_format: Option<String>,
    #[serde(default)]
    pub clipboard_watcher_enabled: bool,
    pub embed_subtitles: bool,
    pub embed_thumbnail: bool,
    pub embed_metadata: bool,
    pub write_description: bool,
    pub max_history: u32,
    pub theme_accent: String,
    pub concurrent_fragments: u32,
    pub transcript_output_path: String,
    pub speech_model: String,
    pub transcript_languages: String,
    pub transcript_output_format: String,
    pub transcript_timestamps: bool,
    pub transcript_metadata_only: bool,
    pub transcript_auto_fallback: bool,
    pub transcript_speech_fallback: bool,
    pub transcript_manual_only: bool,
    pub transcript_keep_cues: bool,
    pub transcript_retries: u32,
    pub transcript_retry_delay: f64,
    pub transcript_progress_interval: u32,
    pub transcript_delay: f64,

    // New v3 fields
    pub download_presets: Vec<DownloadPreset>,
    #[serde(default)]
    pub llm_prompt_recipes: Vec<LlmPromptRecipe>,
    #[serde(default)]
    pub routing_rules: Vec<AutoRoutingRule>,
    pub use_download_archive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_archive_path: Option<String>,
    pub prevent_sleep_while_active: bool,
    #[serde(default)]
    pub output_template_revision: u32,
    pub output_template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_url: Option<String>,
    pub embed_chapters: bool,
    pub sponsorblock_mode: SponsorBlockMode,
    pub sponsorblock_categories: Vec<String>,
    pub cookie_source: CookieSource,
    pub theme_mode: ThemeMode,
    pub language: AppLanguage,
    pub max_concurrent_downloads: u32,
    pub minimize_to_tray: bool,
    pub notify_on_complete: bool,
    pub check_ytdlp_updates: bool,
    pub check_app_updates: bool,
    pub auto_retry_downloads: bool,
    /// Hours between checks of followed channels and playlists.
    pub watch_interval_hours: u32,
    /// Minimum available GiB for automatic downloads. Zero disables the check.
    pub min_free_space_gb: u32,
    pub custom_tool_paths: BTreeMap<ToolKind, String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        let downloads_dir = default_downloads_dir();
        let transcript_dir = downloads_dir.join("Transcripts");
        Self {
            download_presets: Vec::new(),
            llm_prompt_recipes: Vec::new(),
            routing_rules: Vec::new(),
            use_download_archive: false,
            download_archive_path: None,
            prevent_sleep_while_active: true,
            download_path: downloads_dir.to_string_lossy().into_owned(),
            default_quality: "Best Quality".to_string(),
            default_format: "mp4".to_string(),
            default_audio_quality: "192".to_string(),
            subtitle_include_auto: default_subtitle_include_auto(),
            subtitle_embed: false,
            subtitle_format: None,
            clipboard_watcher_enabled: false,
            embed_subtitles: false,
            embed_thumbnail: false,
            embed_metadata: true,
            write_description: false,
            max_history: 50,
            theme_accent: DEFAULT_ACCENT_HEX.to_string(),
            concurrent_fragments: 4,
            transcript_output_path: transcript_dir.to_string_lossy().into_owned(),
            speech_model: "large".into(),
            transcript_languages: "en,en-US,en-GB,en-orig".to_string(),
            transcript_output_format: "both".to_string(),
            transcript_timestamps: false,
            transcript_metadata_only: false,
            transcript_auto_fallback: true,
            transcript_speech_fallback: false,
            transcript_manual_only: false,
            transcript_keep_cues: false,
            transcript_retries: 3,
            transcript_retry_delay: 2.0,
            transcript_progress_interval: 10,
            transcript_delay: 0.5,
            cookie_source: CookieSource::None,
            output_template_revision: 1,
            output_template: DEFAULT_OUTPUT_TEMPLATE.to_string(),
            rate_limit: None,
            proxy_url: None,
            embed_chapters: false,
            sponsorblock_mode: SponsorBlockMode::Off,
            sponsorblock_categories: default_sponsorblock_categories(),
            theme_mode: ThemeMode::Dark,
            language: AppLanguage::En,
            max_concurrent_downloads: 2,
            minimize_to_tray: false,
            notify_on_complete: true,
            check_ytdlp_updates: true,
            check_app_updates: true,
            auto_retry_downloads: true,
            watch_interval_hours: DEFAULT_WATCH_INTERVAL_HOURS,
            min_free_space_gb: 10,
            custom_tool_paths: BTreeMap::new(),
        }
    }
}

impl AppSettings {
    /// Clamps numeric bounds and normalizes string fields so persisted settings
    /// are always internally consistent.
    pub fn sanitize(&mut self) {
        let defaults = Self::default();

        let mut ids = HashSet::new();
        self.download_presets
            .retain_mut(|p| ids.len() < MAX_CUSTOM_PRESETS && p.sanitize(&mut ids));
        let mut recipe_ids = HashSet::new();
        self.llm_prompt_recipes.retain_mut(|r| {
            recipe_ids.len() < MAX_CUSTOM_PROMPT_RECIPES && r.sanitize(&mut recipe_ids)
        });
        let mut rule_ids = HashSet::new();
        self.routing_rules
            .retain_mut(|r| rule_ids.len() < MAX_ROUTING_RULES && r.sanitize(&mut rule_ids));
        self.download_archive_path =
            validate_download_archive_path(self.download_archive_path.as_deref())
                .unwrap_or_default();

        let normalize_non_empty = |field: &mut String, fallback: String| {
            let trimmed = field.trim();
            if trimmed.is_empty() {
                *field = fallback;
            } else if trimmed.len() != field.len() {
                *field = trimmed.to_string();
            }
        };

        if !matches!(self.speech_model.as_str(), "large" | "small") {
            self.speech_model = defaults.speech_model;
        }
        normalize_non_empty(&mut self.download_path, defaults.download_path);
        normalize_non_empty(&mut self.default_quality, defaults.default_quality);
        normalize_non_empty(&mut self.default_format, defaults.default_format);
        normalize_non_empty(
            &mut self.default_audio_quality,
            defaults.default_audio_quality,
        );
        normalize_non_empty(
            &mut self.transcript_output_path,
            defaults.transcript_output_path,
        );
        normalize_non_empty(
            &mut self.transcript_languages,
            defaults.transcript_languages,
        );

        self.output_template =
            validate_output_template(&self.output_template).unwrap_or(defaults.output_template);
        self.subtitle_format =
            validate_subtitle_format(self.subtitle_format.as_deref()).unwrap_or_default();
        self.rate_limit = validate_rate_limit(self.rate_limit.as_deref()).unwrap_or_default();
        self.proxy_url = validate_proxy_url(self.proxy_url.as_deref()).unwrap_or_default();
        self.sponsorblock_categories =
            normalize_sponsorblock_categories(&self.sponsorblock_categories, false)
                .unwrap_or_default();
        if self.sponsorblock_categories.is_empty() {
            self.sponsorblock_categories = defaults.sponsorblock_categories;
        }

        let normalized_format = self.transcript_output_format.trim().to_ascii_lowercase();
        if matches!(normalized_format.as_str(), "both" | "txt" | "md") {
            self.transcript_output_format = normalized_format;
        } else {
            self.transcript_output_format = defaults.transcript_output_format;
        }

        if !is_valid_hex_color(&self.theme_accent) {
            self.theme_accent = DEFAULT_ACCENT_HEX.to_string();
        } else {
            self.theme_accent = self.theme_accent.trim().to_ascii_lowercase();
        }

        self.max_history = self.max_history.clamp(1, 10_000);
        self.concurrent_fragments = self.concurrent_fragments.clamp(1, 32);
        self.max_concurrent_downloads = self.max_concurrent_downloads.clamp(1, 4);
        self.min_free_space_gb = self.min_free_space_gb.min(10_000);
        if !WATCH_INTERVAL_HOURS.contains(&self.watch_interval_hours) {
            self.watch_interval_hours = DEFAULT_WATCH_INTERVAL_HOURS;
        }
        self.transcript_retries = self.transcript_retries.clamp(0, 20);
        self.transcript_progress_interval = self.transcript_progress_interval.clamp(1, 1_000);

        if !self.transcript_retry_delay.is_finite() || self.transcript_retry_delay < 0.0 {
            self.transcript_retry_delay = defaults.transcript_retry_delay;
        } else {
            self.transcript_retry_delay = self.transcript_retry_delay.min(3_600.0);
        }
        if !self.transcript_delay.is_finite() || self.transcript_delay < 0.0 {
            self.transcript_delay = defaults.transcript_delay;
        } else {
            self.transcript_delay = self.transcript_delay.min(3_600.0);
        }

        let clean_cookie_field = |raw: &str| {
            let trimmed = raw.trim();
            (!trimmed.is_empty() && !raw.chars().any(char::is_control)).then(|| trimmed.to_owned())
        };
        self.cookie_source = match &self.cookie_source {
            CookieSource::None => CookieSource::None,
            CookieSource::Browser { browser, profile } => match normalize_browser_name(browser) {
                Ok(browser) => CookieSource::Browser {
                    browser,
                    profile: profile.as_deref().and_then(clean_cookie_field),
                },
                Err(_) => CookieSource::None,
            },
            CookieSource::File { path } => clean_cookie_field(path)
                .map(|path| CookieSource::File { path })
                .unwrap_or_default(),
        };

        self.custom_tool_paths.retain(|_, value| {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                false
            } else {
                *value = trimmed.to_string();
                true
            }
        });
    }

    pub fn custom_tool_path_map(&self) -> BTreeMap<ToolKind, PathBuf> {
        self.custom_tool_paths
            .iter()
            .filter_map(|(tool, raw)| {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some((*tool, PathBuf::from(trimmed)))
                }
            })
            .collect()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SettingsImportMode {
    Merge,
    Replace,
}

/// Explicit allowlist. Adding an AppSettings field never adds it to backups.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PortableSettings {
    pub default_quality: String,
    pub default_format: String,
    pub default_audio_quality: String,
    pub subtitle_include_auto: bool,
    pub subtitle_embed: bool,
    pub subtitle_format: Option<String>,
    pub clipboard_watcher_enabled: bool,
    pub embed_subtitles: bool,
    pub embed_thumbnail: bool,
    pub embed_metadata: bool,
    pub write_description: bool,
    pub max_history: u32,
    pub theme_accent: String,
    pub concurrent_fragments: u32,
    pub speech_model: String,
    pub transcript_languages: String,
    pub transcript_output_format: String,
    pub transcript_timestamps: bool,
    pub transcript_metadata_only: bool,
    pub transcript_auto_fallback: bool,
    pub transcript_speech_fallback: bool,
    pub transcript_manual_only: bool,
    pub transcript_keep_cues: bool,
    pub transcript_retries: u32,
    pub transcript_retry_delay: f64,
    pub transcript_progress_interval: u32,
    pub transcript_delay: f64,
    pub download_presets: Vec<DownloadPreset>,
    pub llm_prompt_recipes: Vec<LlmPromptRecipe>,
    pub routing_rules: Vec<AutoRoutingRule>,
    pub use_download_archive: bool,
    pub prevent_sleep_while_active: bool,
    pub output_template: String,
    pub rate_limit: Option<String>,
    pub embed_chapters: bool,
    pub sponsorblock_mode: SponsorBlockMode,
    pub sponsorblock_categories: Vec<String>,
    pub theme_mode: ThemeMode,
    pub language: AppLanguage,
    pub max_concurrent_downloads: u32,
    pub minimize_to_tray: bool,
    pub notify_on_complete: bool,
    pub check_ytdlp_updates: bool,
    pub check_app_updates: bool,
    pub auto_retry_downloads: bool,
    /// Hours between checks of followed channels and playlists.
    pub watch_interval_hours: u32,
    /// Minimum available GiB for automatic downloads. Zero disables the check.
    pub min_free_space_gb: u32,
}

impl Default for PortableSettings {
    fn default() -> Self {
        Self::from(AppSettings::default())
    }
}

impl From<AppSettings> for PortableSettings {
    fn from(settings: AppSettings) -> Self {
        Self {
            default_quality: settings.default_quality,
            default_format: settings.default_format,
            default_audio_quality: settings.default_audio_quality,
            subtitle_include_auto: settings.subtitle_include_auto,
            subtitle_embed: settings.subtitle_embed,
            subtitle_format: settings.subtitle_format,
            clipboard_watcher_enabled: settings.clipboard_watcher_enabled,
            embed_subtitles: settings.embed_subtitles,
            embed_thumbnail: settings.embed_thumbnail,
            embed_metadata: settings.embed_metadata,
            write_description: settings.write_description,
            max_history: settings.max_history,
            theme_accent: settings.theme_accent,
            concurrent_fragments: settings.concurrent_fragments,
            speech_model: settings.speech_model,
            transcript_languages: settings.transcript_languages,
            transcript_output_format: settings.transcript_output_format,
            transcript_timestamps: settings.transcript_timestamps,
            transcript_metadata_only: settings.transcript_metadata_only,
            transcript_auto_fallback: settings.transcript_auto_fallback,
            transcript_speech_fallback: settings.transcript_speech_fallback,
            transcript_manual_only: settings.transcript_manual_only,
            transcript_keep_cues: settings.transcript_keep_cues,
            transcript_retries: settings.transcript_retries,
            transcript_retry_delay: settings.transcript_retry_delay,
            transcript_progress_interval: settings.transcript_progress_interval,
            transcript_delay: settings.transcript_delay,
            download_presets: settings.download_presets,
            llm_prompt_recipes: settings.llm_prompt_recipes,
            routing_rules: settings.routing_rules,
            use_download_archive: settings.use_download_archive,
            prevent_sleep_while_active: settings.prevent_sleep_while_active,
            output_template: settings.output_template,
            rate_limit: settings.rate_limit,
            embed_chapters: settings.embed_chapters,
            sponsorblock_mode: settings.sponsorblock_mode,
            sponsorblock_categories: settings.sponsorblock_categories,
            theme_mode: settings.theme_mode,
            language: settings.language,
            max_concurrent_downloads: settings.max_concurrent_downloads,
            minimize_to_tray: settings.minimize_to_tray,
            notify_on_complete: settings.notify_on_complete,
            check_ytdlp_updates: settings.check_ytdlp_updates,
            check_app_updates: settings.check_app_updates,
            auto_retry_downloads: settings.auto_retry_downloads,
            watch_interval_hours: settings.watch_interval_hours,
            min_free_space_gb: settings.min_free_space_gb,
        }
    }
}

impl From<PortableSettings> for AppSettings {
    fn from(portable: PortableSettings) -> Self {
        Self {
            default_quality: portable.default_quality,
            default_format: portable.default_format,
            default_audio_quality: portable.default_audio_quality,
            subtitle_include_auto: portable.subtitle_include_auto,
            subtitle_embed: portable.subtitle_embed,
            subtitle_format: portable.subtitle_format,
            clipboard_watcher_enabled: portable.clipboard_watcher_enabled,
            embed_subtitles: portable.embed_subtitles,
            embed_thumbnail: portable.embed_thumbnail,
            embed_metadata: portable.embed_metadata,
            write_description: portable.write_description,
            max_history: portable.max_history,
            theme_accent: portable.theme_accent,
            concurrent_fragments: portable.concurrent_fragments,
            speech_model: portable.speech_model,
            transcript_languages: portable.transcript_languages,
            transcript_output_format: portable.transcript_output_format,
            transcript_timestamps: portable.transcript_timestamps,
            transcript_metadata_only: portable.transcript_metadata_only,
            transcript_auto_fallback: portable.transcript_auto_fallback,
            transcript_speech_fallback: portable.transcript_speech_fallback,
            transcript_manual_only: portable.transcript_manual_only,
            transcript_keep_cues: portable.transcript_keep_cues,
            transcript_retries: portable.transcript_retries,
            transcript_retry_delay: portable.transcript_retry_delay,
            transcript_progress_interval: portable.transcript_progress_interval,
            transcript_delay: portable.transcript_delay,
            download_presets: portable.download_presets,
            llm_prompt_recipes: portable.llm_prompt_recipes,
            routing_rules: portable.routing_rules,
            use_download_archive: portable.use_download_archive,
            prevent_sleep_while_active: portable.prevent_sleep_while_active,
            output_template: portable.output_template,
            rate_limit: portable.rate_limit,
            embed_chapters: portable.embed_chapters,
            sponsorblock_mode: portable.sponsorblock_mode,
            sponsorblock_categories: portable.sponsorblock_categories,
            theme_mode: portable.theme_mode,
            language: portable.language,
            max_concurrent_downloads: portable.max_concurrent_downloads,
            minimize_to_tray: portable.minimize_to_tray,
            notify_on_complete: portable.notify_on_complete,
            check_ytdlp_updates: portable.check_ytdlp_updates,
            check_app_updates: portable.check_app_updates,
            auto_retry_downloads: portable.auto_retry_downloads,
            watch_interval_hours: portable.watch_interval_hours,
            min_free_space_gb: portable.min_free_space_gb,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SettingsBundle {
    pub schema_version: u32,
    pub exported_at: String,
    pub app_version: String,
    pub settings: PortableSettings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watches: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SettingsBundleSummary {
    pub path: String,
    pub preset_count: usize,
    pub recipe_count: usize,
    pub routing_rule_count: usize,
    pub watch_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SettingsBundleImportResult {
    pub settings: AppSettings,
    pub mode: SettingsImportMode,
    pub presets_imported: usize,
    pub recipes_imported: usize,
    pub routing_rules_imported: usize,
    pub watches_imported: usize,
    pub watches_skipped: usize,
}

pub fn validate_settings_bundle_path(raw: &str) -> AppResult<PathBuf> {
    safe_absolute_path(raw)
        .map(PathBuf::from)
        .filter(|p| {
            p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .ok_or_else(|| AppError::Validation("Expected a safe absolute .json backup path".into()))
}

fn bundle_path(path: &Path) -> AppResult<PathBuf> {
    validate_settings_bundle_path(
        path.to_str()
            .ok_or_else(|| AppError::Validation("Invalid backup path".into()))?,
    )
}

fn check_bundle_size(bytes: u64) -> AppResult<()> {
    if bytes > MAX_SETTINGS_BUNDLE_BYTES {
        return Err(AppError::Validation("Settings backup exceeds 2 MiB".into()));
    }
    Ok(())
}

pub fn export_settings_bundle_to_path(
    path: &Path,
    settings: &AppSettings,
    watches: Vec<Value>,
) -> AppResult<SettingsBundleSummary> {
    let path = bundle_path(path)?;
    let mut clean = settings.clone();
    clean.sanitize();
    // Nested destinations are local too. Keep rule IDs so a same-machine
    // restore can reconnect folder-only rules before validation.
    for preset in &mut clean.download_presets {
        preset.output_dir = None;
    }
    for rule in &mut clean.routing_rules {
        rule.output_dir = None;
    }
    let bundle = SettingsBundle {
        schema_version: SETTINGS_BUNDLE_SCHEMA_VERSION,
        exported_at: chrono::Utc::now().to_rfc3339(),
        app_version: env!("CARGO_PKG_VERSION").into(),
        settings: clean.into(),
        watches,
    };
    // A thousand full watch configurations can exceed the v1 size limit with indentation.
    let bytes = if bundle.watches.is_empty() {
        serde_json::to_vec_pretty(&bundle)?
    } else {
        serde_json::to_vec(&bundle)?
    };
    check_bundle_size(bytes.len() as u64)?;
    atomic_write_bytes(&path, &bytes)?;
    Ok(SettingsBundleSummary {
        path: path.to_string_lossy().into_owned(),
        preset_count: bundle.settings.download_presets.len(),
        recipe_count: bundle.settings.llm_prompt_recipes.len(),
        routing_rule_count: bundle.settings.routing_rules.len(),
        watch_count: bundle.watches.len(),
    })
}

pub fn import_settings_bundle_from_path(
    path: &Path,
    current: &AppSettings,
    mode: SettingsImportMode,
) -> AppResult<(SettingsBundleImportResult, Vec<Value>)> {
    let file = File::open(bundle_path(path)?)?;
    check_bundle_size(file.metadata()?.len())?;
    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS_BUNDLE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    check_bundle_size(bytes.len() as u64)?;
    let mut bundle: SettingsBundle =
        serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))?;
    if bundle.schema_version != SETTINGS_BUNDLE_SCHEMA_VERSION {
        return Err(AppError::Validation(
            "Unsupported settings backup version".into(),
        ));
    }

    // Never trust destinations from another machine, even in edited JSON.
    for preset in &mut bundle.settings.download_presets {
        preset.output_dir = current
            .download_presets
            .iter()
            .find(|local| local.id == preset.id.trim())
            .and_then(|local| local.output_dir.clone());
    }
    for rule in &mut bundle.settings.routing_rules {
        rule.output_dir = current
            .routing_rules
            .iter()
            .find(|local| local.id == rule.id.trim())
            .and_then(|local| local.output_dir.clone());
    }

    // Sanitize existing entries first. AppSettings keeps the first valid occurrence
    // of each ID, so appending before the final pass also enforces all three caps.
    let (mut settings, before) = match mode {
        SettingsImportMode::Replace => (AppSettings::from(bundle.settings), (0, 0, 0)),
        SettingsImportMode::Merge => {
            let mut merged = current.clone();
            merged.sanitize();
            let counts = (
                merged.download_presets.len(),
                merged.llm_prompt_recipes.len(),
                merged.routing_rules.len(),
            );
            merged
                .download_presets
                .extend(bundle.settings.download_presets);
            merged
                .llm_prompt_recipes
                .extend(bundle.settings.llm_prompt_recipes);
            merged.routing_rules.extend(bundle.settings.routing_rules);
            (merged, counts)
        }
    };
    settings.sanitize();
    // Machine-local values always come from the caller, even for replace.
    settings.cookie_source = current.cookie_source.clone();
    settings.proxy_url = current.proxy_url.clone();
    settings.custom_tool_paths = current.custom_tool_paths.clone();
    settings.download_path = current.download_path.clone();
    settings.transcript_output_path = current.transcript_output_path.clone();
    settings.download_archive_path = current.download_archive_path.clone();
    Ok((
        SettingsBundleImportResult {
            presets_imported: settings.download_presets.len() - before.0,
            recipes_imported: settings.llm_prompt_recipes.len() - before.1,
            routing_rules_imported: settings.routing_rules.len() - before.2,
            watches_imported: 0,
            watches_skipped: 0,
            settings,
            mode,
        },
        bundle.watches,
    ))
}

fn is_valid_hex_color(value: &str) -> bool {
    let trimmed = value.trim();
    let Some(hex_part) = trimmed.strip_prefix('#') else {
        return false;
    };
    hex_part.len() == 6 && hex_part.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Resolves the platform app data directory (`%APPDATA%/RPMsMediaTool` on Windows).
pub fn default_app_data_dir() -> PathBuf {
    dirs::config_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(MANAGED_APP_DIR_NAME)
}

pub fn default_home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_downloads_dir() -> PathBuf {
    dirs::download_dir().unwrap_or_else(|| default_home_dir().join("Downloads"))
}

/// Writes `bytes` atomically to `target` using a same-directory temporary file,
/// `sync_all`, and atomic rename.
pub fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> AppResult<()> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", Uuid::new_v4().simple()));

    let write_res = (|| -> AppResult<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::Io(err));
    }

    Ok(())
}

/// Atomically persists `AppSettings` to `settings_path`.
pub fn save_settings_to_path(
    settings_path: &Path,
    settings: &AppSettings,
) -> AppResult<AppSettings> {
    let mut sanitized = settings.clone();
    sanitized.sanitize();
    let encoded = serde_json::to_vec_pretty(&sanitized)?;
    atomic_write_bytes(settings_path, &encoded)?;
    Ok(sanitized)
}

fn read_str(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

fn read_bool(obj: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    obj.get(key).and_then(Value::as_bool)
}

fn read_u32(obj: &serde_json::Map<String, Value>, key: &str) -> Option<u32> {
    let val = obj.get(key)?;
    if val.is_boolean() {
        return None;
    }
    val.as_u64().and_then(|n| u32::try_from(n).ok())
}

fn read_f64(obj: &serde_json::Map<String, Value>, key: &str) -> Option<f64> {
    let val = obj.get(key)?;
    if val.is_boolean() {
        return None;
    }
    val.as_f64().filter(|n| n.is_finite())
}

/// Parses a legacy `~/.mediafetch_settings.json` payload with per-field type safety,
/// mirroring `legacy-python/core/config.py` so a single malformed field never drops
/// the rest of the user's preferences.
pub fn import_legacy_settings_from_str(raw: &str) -> Option<AppSettings> {
    let value: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
    let obj = value.as_object()?;

    let mut settings = AppSettings::default();
    if let Some(v) = read_str(obj, "download_path") {
        settings.download_path = v;
    }
    if let Some(v) = read_str(obj, "default_quality") {
        settings.default_quality = v;
    }
    if let Some(v) = read_str(obj, "default_format") {
        settings.default_format = v;
    }
    if let Some(v) = read_str(obj, "default_audio_quality") {
        settings.default_audio_quality = v;
    }
    if let Some(v) = read_bool(obj, "embed_subtitles") {
        settings.embed_subtitles = v;
    }
    if let Some(v) = read_bool(obj, "embed_thumbnail") {
        settings.embed_thumbnail = v;
    }
    if let Some(v) = read_bool(obj, "embed_metadata") {
        settings.embed_metadata = v;
    }
    if let Some(v) = read_bool(obj, "write_description") {
        settings.write_description = v;
    }
    if let Some(v) = read_u32(obj, "max_history") {
        settings.max_history = v;
    }
    if let Some(v) = read_str(obj, "theme_accent") {
        settings.theme_accent = v;
    }
    if let Some(v) = read_u32(obj, "concurrent_fragments") {
        settings.concurrent_fragments = v;
    }
    if let Some(v) = read_str(obj, "transcript_output_path") {
        settings.transcript_output_path = v;
    }
    if let Some(v) = read_str(obj, "transcript_languages") {
        settings.transcript_languages = v;
    }
    if let Some(v) = read_str(obj, "transcript_output_format") {
        settings.transcript_output_format = v;
    }
    if let Some(v) = read_bool(obj, "transcript_timestamps") {
        settings.transcript_timestamps = v;
    }
    if let Some(v) = read_bool(obj, "transcript_metadata_only") {
        settings.transcript_metadata_only = v;
    }
    if let Some(v) = read_bool(obj, "transcript_auto_fallback") {
        settings.transcript_auto_fallback = v;
    }
    if let Some(v) = read_bool(obj, "transcript_manual_only") {
        settings.transcript_manual_only = v;
    }
    if let Some(v) = read_bool(obj, "transcript_keep_cues") {
        settings.transcript_keep_cues = v;
    }
    if let Some(v) = read_u32(obj, "transcript_retries") {
        settings.transcript_retries = v;
    }
    if let Some(v) = read_f64(obj, "transcript_retry_delay") {
        settings.transcript_retry_delay = v;
    }
    if let Some(v) = read_u32(obj, "transcript_progress_interval") {
        settings.transcript_progress_interval = v;
    }
    if let Some(v) = read_f64(obj, "transcript_delay") {
        settings.transcript_delay = v;
    }

    settings.sanitize();
    Some(settings)
}

/// Loads `data_dir/settings.json` if present; otherwise performs a safe, read-only
/// first-launch import from `legacy_home/.mediafetch_settings.json` (if present) and
/// persists the initialized `settings.json` atomically.
pub fn load_or_init_settings(
    data_dir: &Path,
    legacy_home: Option<&Path>,
) -> AppResult<AppSettings> {
    fs::create_dir_all(data_dir)?;
    let settings_path = data_dir.join(SETTINGS_FILENAME);

    if settings_path.is_file() {
        let bytes = fs::read(&settings_path)?;
        let parsed_res = std::str::from_utf8(&bytes).ok().and_then(|raw| {
            serde_json::from_str::<AppSettings>(raw.trim_start_matches('\u{feff}')).ok()
        });

        match parsed_res {
            Some(mut parsed) => {
                if parsed.output_template_revision < 1 {
                    for template in std::iter::once(&mut parsed.output_template).chain(
                        parsed
                            .download_presets
                            .iter_mut()
                            .map(|p| &mut p.output_template),
                    ) {
                        if template == "%(title)s.%(ext)s" {
                            *template = DEFAULT_OUTPUT_TEMPLATE.to_owned();
                        }
                    }
                    parsed.output_template_revision = 1;
                    parsed.sanitize();
                    // An unwritable file must not block startup. The next load simply retries.
                    let _ = save_settings_to_path(&settings_path, &parsed);
                    return Ok(parsed);
                }
                parsed.sanitize();
                return Ok(parsed);
            }
            None => {
                // Preserve corrupted (invalid UTF-8 or malformed JSON) settings file and recover cleanly.
                let backup = data_dir.join(format!("{SETTINGS_FILENAME}.corrupt"));
                let _ = fs::rename(&settings_path, &backup);
                let defaults = AppSettings::default();
                return save_settings_to_path(&settings_path, &defaults);
            }
        }
    }

    let imported = legacy_home
        .map(|home| home.join(LEGACY_SETTINGS_FILENAME))
        .filter(|path| path.is_file())
        .and_then(|path| fs::read_to_string(path).ok())
        .and_then(|raw| import_legacy_settings_from_str(&raw));

    let initial = imported.unwrap_or_default();
    save_settings_to_path(&settings_path, &initial)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn rule(id: &str) -> AutoRoutingRule {
        AutoRoutingRule {
            id: id.into(),
            name: " demo ".into(),
            host_pattern: Some(" example.org ".into()),
            preset_id: Some(" preset ".into()),
            ..Default::default()
        }
    }

    #[test]
    fn routing_filters_invalid_rules_and_caps_unique_ids() {
        let mut settings: AppSettings = serde_json::from_str("{}").unwrap();
        let mut valid: AutoRoutingRule = serde_json::from_str(
            r#"{"id":" a ","name":"Demo","min_duration_secs":2,"max_duration_secs":800000}"#,
        )
        .unwrap();
        assert!(valid.enabled);
        valid.output_dir = Some(default_home_dir().to_string_lossy().into_owned());
        valid.name = "Ü".repeat(80);
        valid.channel_contains = Some(" Test ".into());
        settings.routing_rules = vec![
            AutoRoutingRule {
                min_duration_secs: Some(5),
                max_duration_secs: Some(4),
                ..rule("a")
            },
            AutoRoutingRule {
                host_pattern: None,
                ..rule("a")
            },
            AutoRoutingRule {
                preset_id: None,
                ..rule("a")
            },
            AutoRoutingRule {
                name: "\tx".into(),
                ..rule("a")
            },
            rule("a\n"),
            rule(&"a".repeat(81)),
            valid,
            rule("a"),
        ];
        settings
            .routing_rules
            .extend((0..60).map(|i| rule(&i.to_string())));
        settings.sanitize();
        assert_eq!(settings.routing_rules.len(), 50);
        let first = &settings.routing_rules[0];
        assert_eq!(first.id, "a");
        assert_eq!(first.name.chars().count(), 60);
        assert_eq!(first.max_duration_secs, Some(604800));
        assert_eq!(first.channel_contains.as_deref(), Some("Test"));
        assert_eq!(settings.routing_rules[49].id, "48");
        assert_eq!(
            settings.routing_rules[1].host_pattern.as_deref(),
            Some("example.org")
        );
        assert_eq!(
            settings.routing_rules[1].preset_id.as_deref(),
            Some("preset")
        );
    }

    #[test]
    fn routing_and_backups_reject_unsafe_paths() {
        for raw in [
            "",
            "relative.json",
            "C:/a/../b.json",
            "C:/a\\..\\b.json",
            "C:/a:stream.json",
            "C:/a\nb.json",
            r"\\.\C:\x.json",
            r"\\?\C:\x.json",
            "//./C:/x.json",
            "//?/C:/x.json",
            r"\/?\UNC\server\share\a.json",
            r"/\./server/share/a.json",
        ] {
            assert!(validate_settings_bundle_path(raw).is_err(), "{raw}");
            let mut r = rule("r");
            r.output_dir = Some(raw.into());
            assert!(r.sanitize(&mut HashSet::new()));
            assert!(r.output_dir.is_none(), "{raw}");
            r.preset_id = None;
            assert!(!r.sanitize(&mut HashSet::new()));
        }
    }

    fn preferences(ids: &[&str]) -> AppSettings {
        AppSettings {
            download_presets: ids
                .iter()
                .map(|id| DownloadPreset {
                    id: id.to_string(),
                    name: "Demo".into(),
                    ..Default::default()
                })
                .collect(),
            llm_prompt_recipes: ids
                .iter()
                .map(|id| LlmPromptRecipe {
                    id: id.to_string(),
                    name: "Demo".into(),
                    prompt: "Summarize".into(),
                    ..Default::default()
                })
                .collect(),
            routing_rules: ids.iter().map(|id| rule(id)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn ytdlp_update_check_defaults_on_for_old_files_and_survives_backups() {
        let mut old = serde_json::to_value(AppSettings::default()).unwrap();
        old.as_object_mut().unwrap().remove("check_ytdlp_updates");
        let loaded: AppSettings = serde_json::from_value(old).unwrap();
        assert!(loaded.check_ytdlp_updates);

        let dir = tempdir().unwrap();
        let path = dir.path().join("backup.json");
        let disabled = AppSettings {
            check_ytdlp_updates: false,
            ..Default::default()
        };
        let restore = || {
            import_settings_bundle_from_path(
                &path,
                &AppSettings::default(),
                SettingsImportMode::Replace,
            )
            .unwrap()
            .0
            .settings
            .check_ytdlp_updates
        };
        export_settings_bundle_to_path(&path, &disabled, vec![]).unwrap();
        assert!(!restore());

        let mut bundle: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        bundle["settings"]
            .as_object_mut()
            .unwrap()
            .remove("check_ytdlp_updates");
        fs::write(&path, bundle.to_string()).unwrap();
        assert!(
            restore(),
            "a backup from an older version keeps the default"
        );
    }

    #[test]
    fn speech_model_defaults_sanitizes_and_survives_backup() {
        let mut settings: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.speech_model, "large");
        settings.speech_model = "../bad".into();
        settings.sanitize();
        assert_eq!(settings.speech_model, "large");
        assert!(!settings.transcript_speech_fallback);
        settings.transcript_speech_fallback = true;
        settings.speech_model = "small".into();
        let dir = tempdir().unwrap();
        let path = dir.path().join("speech.json");
        export_settings_bundle_to_path(&path, &settings, vec![]).unwrap();
        let (result, _) = import_settings_bundle_from_path(
            &path,
            &AppSettings::default(),
            SettingsImportMode::Replace,
        )
        .unwrap();
        assert_eq!(result.settings.speech_model, "small");
        assert!(result.settings.transcript_speech_fallback);
    }

    #[test]
    fn background_settings_have_safe_defaults_and_survive_backups() {
        let mut old = serde_json::to_value(AppSettings::default()).unwrap();
        for key in [
            "check_app_updates",
            "auto_retry_downloads",
            "watch_interval_hours",
            "min_free_space_gb",
        ] {
            old.as_object_mut().unwrap().remove(key).unwrap();
        }
        let loaded: AppSettings = serde_json::from_value(old).unwrap();
        assert!(loaded.check_app_updates && loaded.auto_retry_downloads);
        assert_eq!(loaded.min_free_space_gb, 10);
        assert_eq!(loaded.watch_interval_hours, 6);

        let mut changed = AppSettings {
            check_app_updates: false,
            auto_retry_downloads: false,
            watch_interval_hours: 24,
            min_free_space_gb: 0,
            ..Default::default()
        };
        let dir = tempdir().unwrap();
        let path = dir.path().join("backup.json");
        export_settings_bundle_to_path(&path, &changed, vec![]).unwrap();
        let restored = import_settings_bundle_from_path(
            &path,
            &AppSettings::default(),
            SettingsImportMode::Replace,
        )
        .unwrap()
        .0
        .settings;
        assert!(!restored.check_app_updates && !restored.auto_retry_downloads);
        assert_eq!(restored.watch_interval_hours, 24);

        assert_eq!(restored.min_free_space_gb, 0);
        changed.min_free_space_gb = 10_001;
        changed.watch_interval_hours = 0;
        changed.sanitize();
        assert_eq!(changed.min_free_space_gb, 10_000);
        assert_eq!(changed.watch_interval_hours, 6);
    }

    #[test]
    fn portable_destinations_stay_local_even_for_folder_only_rules() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("backup.json");
        let folder = Some(
            dir.path()
                .join("private-folder")
                .to_string_lossy()
                .into_owned(),
        );
        let mut current = preferences(&["a"]);
        current.download_presets[0].output_dir = folder.clone();
        current.routing_rules[0].output_dir = folder.clone();
        current.routing_rules[0].preset_id = None;
        export_settings_bundle_to_path(&path, &current, vec![]).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("private-folder"));
        let mut bundle: Value = serde_json::from_str(&text).unwrap();
        for key in ["routing_rules", "download_presets"] {
            bundle["settings"][key][0]["output_dir"] = serde_json::json!(dir.path());
        }
        fs::write(&path, bundle.to_string()).unwrap();
        let restored =
            import_settings_bundle_from_path(&path, &current, SettingsImportMode::Replace)
                .unwrap()
                .0
                .settings;
        assert_eq!(restored.download_presets[0].output_dir, folder);
        assert_eq!(restored.routing_rules[0].output_dir, folder);
        let fresh = import_settings_bundle_from_path(
            &path,
            &AppSettings::default(),
            SettingsImportMode::Merge,
        )
        .unwrap()
        .0
        .settings;
        assert!(fresh.download_presets[0].output_dir.is_none());
        assert!(fresh.routing_rules.is_empty());
    }

    #[test]
    fn private_fields_never_cross_the_bundle_boundary_and_counts_are_exact() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.JSON");
        let mut current = preferences(&["keep", "common"]);
        current.cookie_source = CookieSource::File {
            path: "private-cookie".into(),
        };
        current.proxy_url = Some("http://private-proxy:9999".into());
        current
            .custom_tool_paths
            .insert(ToolKind::Ffmpeg, "private-tool".into());
        current.download_path = "private-download".into();
        current.transcript_output_path = "private-transcripts".into();
        current.download_archive_path = Some("private-archive.txt".into());
        current.sanitize();
        let summary = export_settings_bundle_to_path(&path, &current, vec![]).unwrap();
        assert_eq!(
            (
                summary.preset_count,
                summary.recipe_count,
                summary.routing_rule_count
            ),
            (2, 2, 2)
        );
        let text = fs::read_to_string(&path).unwrap();
        for field in [
            "cookie_source",
            "proxy_url",
            "custom_tool_paths",
            "download_path",
            "transcript_output_path",
            "download_archive_path",
            "private-",
        ] {
            assert!(!text.contains(field), "{field}");
        }
        let mut incoming = preferences(&["common", " new ", "new", ""]);
        incoming.max_history = 213;
        incoming.routing_rules[0].name = "Changed".into();
        let mut bundle: Value = serde_json::from_str(&text).unwrap();
        // Even a hand-crafted bundle cannot replace local fields.
        bundle["settings"] = serde_json::to_value(&incoming).unwrap();
        fs::write(&path, format!("\u{feff}{bundle}")).unwrap();
        for (mode, count) in [
            (SettingsImportMode::Merge, 1),
            (SettingsImportMode::Replace, 2),
        ] {
            let (result, _) = import_settings_bundle_from_path(&path, &current, mode).unwrap();
            assert_eq!(
                (
                    result.presets_imported,
                    result.recipes_imported,
                    result.routing_rules_imported
                ),
                (count, count, count)
            );
            let mut expected = current.clone();
            if mode == SettingsImportMode::Merge {
                let mut extra = preferences(&["new"]);
                expected
                    .download_presets
                    .append(&mut extra.download_presets);
                expected
                    .llm_prompt_recipes
                    .append(&mut extra.llm_prompt_recipes);
                expected.routing_rules.append(&mut extra.routing_rules);
            } else {
                expected.max_history = incoming.max_history;
                expected.download_presets = incoming.download_presets.clone();
                expected.llm_prompt_recipes = incoming.llm_prompt_recipes.clone();
                expected.routing_rules = incoming.routing_rules.clone();
            }
            expected.sanitize();
            assert_eq!(result.settings, expected);
        }
        let ids: Vec<_> = (0..50).map(|i| i.to_string()).collect();
        let full = preferences(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        let (capped, _) =
            import_settings_bundle_from_path(&path, &full, SettingsImportMode::Merge).unwrap();
        assert_eq!(
            (
                capped.presets_imported,
                capped.recipes_imported,
                capped.routing_rules_imported
            ),
            (0, 0, 0)
        );
    }

    #[test]
    fn rejects_invalid_or_oversized_settings_bundles() {
        let dir = tempdir().unwrap();
        let settings = AppSettings::default();
        let path = dir.path().join("test.json");
        let import =
            |p: &Path| import_settings_bundle_from_path(p, &settings, SettingsImportMode::Replace);
        for bad in ["bad.txt", "../test.json", "bad:stream.json"] {
            assert!(matches!(
                import(&dir.path().join(bad)),
                Err(AppError::Validation(_))
            ));
        }
        export_settings_bundle_to_path(&path, &settings, vec![]).unwrap();
        let mut bundle: SettingsBundle = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        bundle.schema_version += 1;
        fs::write(&path, serde_json::to_vec(&bundle).unwrap()).unwrap();
        assert!(matches!(import(&path), Err(AppError::Validation(_))));
        File::create(&path)
            .unwrap()
            .set_len(MAX_SETTINGS_BUNDLE_BYTES + 1)
            .unwrap();
        assert!(matches!(import(&path), Err(AppError::Validation(_))));
    }

    #[test]
    fn prompt_recipes_upgrade_validate_and_persist() {
        let mut settings: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(settings.llm_prompt_recipes.is_empty());
        settings.llm_prompt_recipes = serde_json::from_value(serde_json::json!([
            {"id":" builtin-x","name":"Test","prompt":"Text"},
            {"id":" ","name":"Test","prompt":"Text"},
            {"id":"x\n","name":"Test","prompt":"Text"},
            {"id":"x","name":"Test\t","prompt":"Text"},
            {"id":"x","name":" ","prompt":"Text"},
            {"id":"x","name":"Test","prompt":" \n"},
            {"id":"x","name":"Test","prompt":"Text\u{0}"},
            {"id":" x ","name":" Test ","prompt":" A\r\nB\rC\tD "},
            {"id":"x","name":"Duplicate","prompt":"Text"},
            {"id":"y","name":"Ö".repeat(61),"prompt":"ş".repeat(4001),"strip_timestamps":false}
        ]))
        .unwrap();
        settings.sanitize();
        let recipes = &settings.llm_prompt_recipes;
        assert_eq!(recipes.len(), 2);
        assert_eq!(
            recipes[0],
            LlmPromptRecipe {
                id: "x".into(),
                name: "Test".into(),
                prompt: "A\nB\nC\tD".into(),
                strip_timestamps: true
            }
        );
        assert_eq!(recipes[1].name.chars().count(), 60);
        assert_eq!(recipes[1].prompt.chars().count(), 4000);
        assert!(!recipes[1].strip_timestamps);
        let dir = tempdir().unwrap();
        save_settings_to_path(&dir.path().join(SETTINGS_FILENAME), &settings).unwrap();
        assert_eq!(
            load_or_init_settings(dir.path(), None)
                .unwrap()
                .llm_prompt_recipes,
            *recipes
        );
        settings
            .llm_prompt_recipes
            .extend((0..40).map(|n| LlmPromptRecipe {
                id: n.to_string(),
                name: "N".into(),
                prompt: "P".into(),
                ..Default::default()
            }));
        settings.sanitize();
        assert_eq!(settings.llm_prompt_recipes.len(), 30);
        assert_eq!(settings.llm_prompt_recipes[29].id, "27");
    }

    #[test]
    fn legacy_subtitle_defaults_and_sanitized_preset_round_trip() {
        let mut settings: AppSettings = serde_json::from_str("{}").unwrap();
        let preset: DownloadPreset = serde_json::from_str("{}").unwrap();
        let options: crate::ytdlp::models::DownloadOptions = serde_json::from_str("{}").unwrap();
        assert!(
            settings.subtitle_include_auto
                && preset.subtitle_include_auto
                && options.subtitle_include_auto
        );
        assert!(
            !settings.clipboard_watcher_enabled && !preset.subtitle_only && !options.subtitle_embed
        );
        settings.clipboard_watcher_enabled = true;
        settings.subtitle_include_auto = false;
        settings.subtitle_format = Some(" VTT ".into());
        settings.download_presets.push(DownloadPreset {
            id: "id".into(),
            name: "Subs".into(),
            subtitle_format: Some("ASS".into()),
            subtitle_only: true,
            ..preset
        });
        settings.sanitize();
        assert_eq!(settings.subtitle_format.as_deref(), Some("vtt"));
        assert_eq!(
            settings.download_presets[0].subtitle_format.as_deref(),
            Some("ass")
        );
        assert_eq!(
            serde_json::from_value::<AppSettings>(serde_json::to_value(&settings).unwrap())
                .unwrap(),
            settings
        );
        settings.subtitle_format = Some("srt\t".into());
        settings.download_presets[0].subtitle_format = Some("bad".into());
        settings.sanitize();
        assert!(
            settings.subtitle_format.is_none()
                && settings.download_presets[0].subtitle_format.is_none()
        );
    }

    #[test]
    fn presets_are_bounded_safe_and_backward_compatible() {
        let mut settings: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(settings.download_presets.is_empty() && settings.prevent_sleep_while_active);
        assert!(!settings.use_download_archive && settings.download_archive_path.is_none());
        settings.download_presets = serde_json::from_value(serde_json::json!([
            {"id":"builtin-1","name":"reserved"}, {"id":"x","name":" "}, {"id":"x","name":"a\nb"},
            {"id":"", "name":"empty id"},
            {"id":" x ", "name":format!("  {} ", "ş".repeat(61)), "quality":" audio ONLY ", "format":" MP3 ",
            "audio_quality":" bad ", "subtitle_langs":[" tr ","tr","--bad","en\n"], "rate_limit":"1m",
            "output_template":"../bad", "output_dir":"bad\n", "sponsorblock_categories":[" INTRO ","intro","bad"],
            "proxy_url":"ignored","cookie_source":{},"url":"ignored","custom_format":"1", "use_download_archive":true},
            {"id":"x","name":"duplicate"}
        ])).unwrap();
        settings.download_archive_path = Some("bad.exe".into());
        settings.sanitize();
        assert!(settings.download_archive_path.is_none());
        assert_eq!(settings.download_presets.len(), 1);
        let preset = &settings.download_presets[0];
        assert_eq!(preset.name, "ş".repeat(60));
        assert_eq!(preset.quality, "Audio Only");
        assert_eq!(preset.format, "mp3");
        assert_eq!(preset.audio_quality, "192");
        assert_eq!(preset.subtitle_langs, ["tr"]);
        assert_eq!(preset.sponsorblock_categories, ["intro"]);
        assert_eq!(preset.output_template, DEFAULT_OUTPUT_TEMPLATE);
        assert!(preset.output_dir.is_none() && preset.use_download_archive);
        assert_eq!(preset.rate_limit.as_deref(), Some("1M"));
        let json = serde_json::to_value(preset).unwrap();
        for key in ["proxy_url", "cookie_source", "url", "custom_format"] {
            assert!(json.get(key).is_none());
        }
        settings
            .download_presets
            .extend((0..60).map(|n| DownloadPreset {
                id: n.to_string(),
                name: "ok".into(),
                ..Default::default()
            }));
        settings.sanitize();
        assert_eq!(settings.download_presets.len(), MAX_CUSTOM_PRESETS);
    }

    #[test]
    fn validates_archive_paths_counts_entries_and_clears() {
        for bad in [
            "a.exe",
            "a.exe:stream.txt",
            "a.txt:evil.txt",
            "a\n.txt",
            "foo.txt\t",
            "x.txt/",
        ] {
            assert!(validate_download_archive_path(Some(bad)).is_err(), "{bad}");
        }
        assert_eq!(
            validate_download_archive_path(Some(r" C:\Data\A.TXT "))
                .unwrap()
                .as_deref(),
            Some(r"C:\Data\A.TXT")
        );
        let dir = tempdir().unwrap();
        let path = resolve_download_archive_path(dir.path(), &AppSettings::default());
        assert_eq!(path, dir.path().join(DOWNLOAD_ARCHIVE_FILENAME));
        let missing = inspect_download_archive(&path).unwrap();
        assert!(!missing.exists);
        assert_eq!((missing.entry_count, missing.file_size_bytes), (0, 0));
        let text = "# header\r\n   # note\n\n youtube abc\n  \nyoutube def";
        fs::write(&path, text).unwrap();
        let status = inspect_download_archive(&path).unwrap();
        assert!(status.exists);
        assert_eq!(
            (status.entry_count, status.file_size_bytes),
            (2, text.len() as u64)
        );
        assert_eq!(clear_download_archive(&path).unwrap(), 2);
        assert!(!path.exists());
        assert_eq!(clear_download_archive(&path).unwrap(), 0);
    }

    #[test]
    fn old_template_migrates_once_in_settings_and_presets_only() {
        let plain = "%(title)s.%(ext)s";
        let custom = "%(id)s.%(ext)s";
        for template in [plain, custom] {
            let dir = tempdir().unwrap();
            let path = dir.path().join(SETTINGS_FILENAME);
            let mut settings = preferences(&["first", "second"]);
            settings.output_template = template.into();
            settings.download_presets[0].output_template = plain.into();
            settings.download_presets[1].output_template = custom.into();
            let mut old = serde_json::to_value(settings).unwrap();
            old.as_object_mut()
                .unwrap()
                .remove("output_template_revision");
            fs::write(&path, old.to_string()).unwrap();
            let mut loaded = load_or_init_settings(dir.path(), None).unwrap();
            assert_eq!(loaded.output_template_revision, 1);
            assert_eq!(
                loaded.output_template,
                if template == plain {
                    DEFAULT_OUTPUT_TEMPLATE
                } else {
                    custom
                }
            );
            assert_eq!(
                loaded.download_presets[0].output_template,
                DEFAULT_OUTPUT_TEMPLATE
            );
            assert_eq!(loaded.download_presets[1].output_template, custom);
            let persisted: AppSettings = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(persisted, loaded);
            let portable = serde_json::to_value(PortableSettings::from(loaded.clone())).unwrap();
            assert!(portable.get("output_template_revision").is_none());

            loaded.output_template = plain.into();
            loaded.download_presets[0].output_template = plain.into();
            save_settings_to_path(&path, &loaded).unwrap();
            assert_eq!(load_or_init_settings(dir.path(), None).unwrap(), loaded);
        }
    }

    #[test]
    fn advanced_download_settings_upgrade_sanitize_and_round_trip() {
        let data = tempdir().unwrap();
        let path = data.path().join(SETTINGS_FILENAME);
        fs::write(&path, r#"{"default_quality":"720p"}"#).unwrap();
        let mut settings = load_or_init_settings(data.path(), None).unwrap();
        assert_eq!(settings.default_quality, "720p");
        assert_eq!(settings.output_template, DEFAULT_OUTPUT_TEMPLATE);
        assert!(settings.rate_limit.is_none() && settings.proxy_url.is_none());
        assert!(!settings.embed_chapters);
        assert_eq!(settings.sponsorblock_mode, SponsorBlockMode::Off);
        assert_eq!(settings.sponsorblock_categories, ["sponsor"]);

        settings.output_template = " %(id)s.%(ext)s ".into();
        settings.rate_limit = Some("500k".into());
        settings.proxy_url = Some("https://example.com".into());
        settings.embed_chapters = true;
        settings.sponsorblock_mode = SponsorBlockMode::Remove;
        settings.sponsorblock_categories = [" Intro ", "intro", "unknown", "preview"]
            .map(String::from)
            .into();
        let saved = save_settings_to_path(&path, &settings).unwrap();
        assert_eq!(saved.output_template, "%(id)s.%(ext)s");
        assert_eq!(saved.rate_limit.as_deref(), Some("500K"));
        assert_eq!(saved.sponsorblock_categories, ["intro", "preview"]);
        assert_eq!(load_or_init_settings(data.path(), None).unwrap(), saved);

        settings.output_template = "../x".into();
        settings.rate_limit = Some("-1".into());
        settings.proxy_url = Some("file:///x".into());
        settings.sponsorblock_categories = vec!["invalid".into()];
        settings.sanitize();
        assert_eq!(settings.output_template, DEFAULT_OUTPUT_TEMPLATE);
        assert!(settings.rate_limit.is_none() && settings.proxy_url.is_none());
        assert_eq!(settings.sponsorblock_categories, ["sponsor"]);
    }

    #[test]
    fn imports_legacy_mediafetch_settings_preserving_valid_fields_and_v3_defaults() {
        let data = tempdir().expect("data dir");
        let legacy_home = tempdir().expect("legacy home");

        let legacy_json = r##"{
            "download_path": "D:/Videos",
            "default_quality": "1080p",
            "default_format": "mkv",
            "default_audio_quality": "320",
            "embed_subtitles": true,
            "embed_thumbnail": true,
            "embed_metadata": false,
            "write_description": true,
            "max_history": 120,
            "theme_accent": "#CBA6F7",
            "concurrent_fragments": 8,
            "transcript_output_path": "D:/Transcripts",
            "transcript_languages": "tr,en",
            "transcript_output_format": "md",
            "transcript_timestamps": true,
            "transcript_metadata_only": false,
            "transcript_auto_fallback": false,
            "transcript_manual_only": true,
            "transcript_keep_cues": true,
            "transcript_retries": 5,
            "transcript_retry_delay": 3.5,
            "transcript_progress_interval": 25,
            "transcript_delay": 1.25
        }"##;
        fs::write(
            legacy_home.path().join(LEGACY_SETTINGS_FILENAME),
            legacy_json,
        )
        .expect("write legacy settings");

        let loaded = load_or_init_settings(data.path(), Some(legacy_home.path()))
            .expect("load/import settings");

        assert_eq!(loaded.download_path, "D:/Videos");
        assert_eq!(loaded.default_quality, "1080p");
        assert_eq!(loaded.default_format, "mkv");
        assert_eq!(loaded.default_audio_quality, "320");
        assert!(loaded.embed_subtitles);
        assert!(loaded.embed_thumbnail);
        assert!(!loaded.embed_metadata);
        assert!(loaded.write_description);
        assert_eq!(loaded.max_history, 120);
        assert_eq!(loaded.theme_accent, "#cba6f7");
        assert_eq!(loaded.concurrent_fragments, 8);
        assert_eq!(loaded.transcript_output_path, "D:/Transcripts");
        assert_eq!(loaded.transcript_languages, "tr,en");
        assert_eq!(loaded.transcript_output_format, "md");
        assert!(loaded.transcript_timestamps);
        assert!(!loaded.transcript_auto_fallback);
        assert!(loaded.transcript_manual_only);
        assert!(loaded.transcript_keep_cues);
        assert_eq!(loaded.transcript_retries, 5);
        assert!((loaded.transcript_retry_delay - 3.5).abs() < f64::EPSILON);
        assert_eq!(loaded.transcript_progress_interval, 25);
        assert!((loaded.transcript_delay - 1.25).abs() < f64::EPSILON);

        // v3 defaults applied cleanly
        assert_eq!(loaded.theme_mode, ThemeMode::Dark);
        assert_eq!(loaded.language, AppLanguage::En);
        assert_eq!(loaded.max_concurrent_downloads, 2);

        // Persisted to settings.json and subsequent saves win over legacy file
        assert!(data.path().join(SETTINGS_FILENAME).is_file());

        let mut modified = loaded.clone();
        modified.language = AppLanguage::Tr;
        modified.theme_mode = ThemeMode::Light;
        modified.max_concurrent_downloads = 4;
        save_settings_to_path(&data.path().join(SETTINGS_FILENAME), &modified)
            .expect("save updated settings");

        let reloaded =
            load_or_init_settings(data.path(), Some(legacy_home.path())).expect("reload settings");
        assert_eq!(reloaded.language, AppLanguage::Tr);
        assert_eq!(reloaded.theme_mode, ThemeMode::Light);
        assert_eq!(reloaded.max_concurrent_downloads, 4);
    }

    #[test]
    fn legacy_import_handles_type_mismatches_and_corrupt_json_safely() {
        // Mixed valid & wrong-typed fields (like legacy Python type check)
        let partial_bad = r#"{
            "download_path": "C:/Media",
            "max_history": "not-a-number",
            "embed_subtitles": "yes",
            "theme_accent": "invalid-color",
            "concurrent_fragments": 999,
            "transcript_output_format": "docx",
            "transcript_delay": -5.0
        }"#;
        let parsed = import_legacy_settings_from_str(partial_bad).expect("should parse object");
        assert_eq!(parsed.download_path, "C:/Media");
        assert_eq!(parsed.max_history, 50);
        assert!(!parsed.embed_subtitles);
        assert_eq!(parsed.theme_accent, DEFAULT_ACCENT_HEX);
        assert_eq!(parsed.concurrent_fragments, 32);
        assert_eq!(parsed.transcript_output_format, "both");
        assert!((parsed.transcript_delay - 0.5).abs() < f64::EPSILON);

        // Completely corrupt legacy JSON falls back to defaults without failing startup
        let data = tempdir().expect("data dir");
        let legacy_home = tempdir().expect("legacy home");
        fs::write(
            legacy_home.path().join(LEGACY_SETTINGS_FILENAME),
            "{not valid json",
        )
        .expect("write corrupt legacy");

        let loaded = load_or_init_settings(data.path(), Some(legacy_home.path()))
            .expect("must recover with defaults");
        assert_eq!(loaded.default_format, "mp4");
        assert_eq!(loaded.max_concurrent_downloads, 2);
    }

    #[test]
    fn sanitize_clamps_bounds_and_strips_blank_custom_tool_paths() {
        let mut settings = AppSettings {
            max_concurrent_downloads: 99,
            concurrent_fragments: 0,
            max_history: 0,
            ..Default::default()
        };
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, "  ".into());
        settings
            .custom_tool_paths
            .insert(ToolKind::Deno, " C:/tools/deno.exe ".into());

        settings.sanitize();
        assert_eq!(settings.max_concurrent_downloads, 4);
        assert_eq!(settings.concurrent_fragments, 1);
        assert_eq!(settings.max_history, 1);
        assert!(!settings.custom_tool_paths.contains_key(&ToolKind::YtDlp));
        assert_eq!(
            settings
                .custom_tool_paths
                .get(&ToolKind::Deno)
                .map(String::as_str),
            Some("C:/tools/deno.exe")
        );
    }

    #[test]
    fn partial_settings_json_fills_missing_fields_with_defaults() {
        let data = tempdir().expect("data dir");
        fs::write(
            data.path().join(SETTINGS_FILENAME),
            r#"{"download_path":"E:/Media","language":"tr"}"#,
        )
        .expect("write partial settings");

        let loaded = load_or_init_settings(data.path(), None).expect("load partial");
        assert_eq!(loaded.cookie_source, CookieSource::None);
        assert_eq!(loaded.download_path, "E:/Media");
        assert_eq!(loaded.language, AppLanguage::Tr);
        assert_eq!(loaded.theme_mode, ThemeMode::Dark);
        assert_eq!(loaded.max_concurrent_downloads, 2);
        assert_eq!(loaded.default_format, "mp4");
    }

    #[test]
    fn cookie_selections_round_trip_without_requiring_a_local_file() {
        let data = tempdir().unwrap();
        for source in [
            CookieSource::Browser {
                browser: "firefox".into(),
                profile: Some("Work".into()),
            },
            CookieSource::Browser {
                browser: "edge".into(),
                profile: None,
            },
            CookieSource::File {
                path: "C:/Missing/cookies.txt".into(),
            },
            CookieSource::None,
        ] {
            let settings = AppSettings {
                cookie_source: source.clone(),
                ..Default::default()
            };
            save_settings_to_path(&data.path().join(SETTINGS_FILENAME), &settings).unwrap();
            assert_eq!(
                load_or_init_settings(data.path(), None)
                    .unwrap()
                    .cookie_source,
                source
            );
        }
    }

    #[test]
    fn sanitizes_cookie_browser_profile_and_path() {
        let sanitize = |cookie_source| {
            let mut settings = AppSettings {
                cookie_source,
                ..Default::default()
            };
            settings.sanitize();
            settings.cookie_source
        };
        let browser = |name: &str, profile: Option<&str>| CookieSource::Browser {
            browser: name.into(),
            profile: profile.map(str::to_owned),
        };
        let file = |path: &str| CookieSource::File { path: path.into() };
        assert_eq!(
            sanitize(browser(" ChRoMe ", Some(" Work "))),
            browser("chrome", Some("Work"))
        );
        assert_eq!(sanitize(browser("unknown", None)), CookieSource::None);
        assert_eq!(sanitize(file(" cookies.txt ")), file("cookies.txt"));
        for invalid in ["", "  ", "bad\nprofile", "abc\0", "\rfile", "x\u{85}y"] {
            assert_eq!(
                sanitize(browser("edge", Some(invalid))),
                browser("edge", None)
            );
            assert_eq!(sanitize(file(invalid)), CookieSource::None);
        }
    }

    #[test]
    fn corrupted_settings_json_is_backed_up_and_reset_cleanly() {
        let data = tempdir().expect("data dir");
        let settings_path = data.path().join(SETTINGS_FILENAME);
        fs::write(&settings_path, "corrupted-json!!!").expect("write corrupt");

        let recovered = load_or_init_settings(data.path(), None).expect("recover");
        assert_eq!(recovered.default_format, "mp4");
        assert!(
            data.path()
                .join(format!("{SETTINGS_FILENAME}.corrupt"))
                .is_file()
        );
        assert!(settings_path.is_file());
    }

    #[test]
    fn non_utf8_corrupt_settings_recovers_without_crashing_startup() {
        let data = tempdir().expect("data dir");
        let settings_path = data.path().join(SETTINGS_FILENAME);
        fs::write(&settings_path, [0xFF, 0xFE, 0x00, 0x80]).expect("write invalid utf8");

        let recovered = load_or_init_settings(data.path(), None).expect("recover non-utf8");
        assert_eq!(recovered.default_format, "mp4");
        assert!(
            data.path()
                .join(format!("{SETTINGS_FILENAME}.corrupt"))
                .is_file()
        );
    }

    #[test]
    fn utf8_bom_settings_and_legacy_files_load_cleanly_and_sanitize_caps_huge_delays() {
        let data = tempdir().expect("data dir");
        let legacy_home = tempdir().expect("legacy home");

        let bom_legacy = "\u{feff}{\"download_path\":\"  D:/BOMDownloads  \",\"transcript_output_format\":\" MD \",\"transcript_delay\":1e300,\"transcript_retry_delay\":999999.0}";
        fs::write(
            legacy_home.path().join(LEGACY_SETTINGS_FILENAME),
            bom_legacy,
        )
        .expect("write bom legacy");

        let loaded = load_or_init_settings(data.path(), Some(legacy_home.path()))
            .expect("import bom legacy");
        assert_eq!(loaded.download_path, "D:/BOMDownloads");
        assert_eq!(loaded.transcript_output_format, "md");
        assert!((loaded.transcript_delay - 3_600.0).abs() < f64::EPSILON);
        assert!((loaded.transcript_retry_delay - 3_600.0).abs() < f64::EPSILON);

        // Also verify BOM on v3 settings.json directly.
        let bom_v3 = "\u{feff}{\"download_path\":\"E:/V3Bom\",\"language\":\"tr\"}";
        fs::write(data.path().join(SETTINGS_FILENAME), bom_v3).expect("write bom v3");
        let reloaded = load_or_init_settings(data.path(), None).expect("reload bom v3");
        assert_eq!(reloaded.download_path, "E:/V3Bom");
        assert_eq!(reloaded.language, AppLanguage::Tr);
    }
}
