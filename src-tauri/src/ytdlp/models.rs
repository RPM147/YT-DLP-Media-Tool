use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::storage::db::HistoryEntry;

pub const DEFAULT_OUTPUT_TEMPLATE: &str = "%(title)s [%(id)s].%(ext)s";
pub const SPONSORBLOCK_CATEGORIES: &[&str] = &[
    "sponsor",
    "intro",
    "outro",
    "selfpromo",
    "interaction",
    "preview",
    "music_offtopic",
    "filler",
];

pub fn default_sponsorblock_categories() -> Vec<String> {
    vec!["sponsor".to_string()]
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SponsorBlockMode {
    #[default]
    Off,
    Mark,
    Remove,
}

pub const SUBTITLE_FORMATS: &[&str] = &["srt", "vtt", "ass", "lrc"];
pub const SUBTITLE_EMBED_SUPPORTED: &[&str] = &["mp4", "mkv", "webm"];

pub(crate) fn default_subtitle_include_auto() -> bool {
    true
}

pub const AUDIO_FORMATS: &[&str] = &["mp3", "aac", "flac", "wav", "opus", "m4a"];
pub const VIDEO_FORMATS: &[&str] = &["mp4", "webm", "mkv"];

pub(crate) fn is_media_or_subtitle_extension(ext: &str) -> bool {
    let ext = ext.to_ascii_lowercase();
    let ext = ext.as_str();
    VIDEO_FORMATS.contains(&ext)
        || SUBTITLE_FORMATS.contains(&ext)
        || AUDIO_FORMATS.contains(&ext)
        || matches!(
            ext,
            "ogg"
                | "m4v"
                | "mov"
                | "avi"
                | "ts"
                | "m2ts"
                | "flv"
                | "mka"
                | "gif"
                | "webp"
                | "png"
                | "jpg"
                | "jpeg"
        )
}

pub const AUDIO_QUALITIES: &[&str] = &["best", "320", "256", "192", "128", "96"];
pub const VIDEO_QUALITIES: &[&str] = &[
    "Best Quality",
    "2160p",
    "1440p",
    "1080p",
    "720p",
    "480p",
    "360p",
    "Audio Only",
];
pub const SUPPORTED_BROWSERS: &[&str] = &[
    "brave", "chrome", "firefox", "edge", "opera", "chromium", "vivaldi", "safari",
];
pub const THUMBNAIL_EMBED_SUPPORTED: &[&str] = &["mp4", "mkv", "m4a", "mp3", "ogg", "opus", "flac"];
pub const VALID_AUDIO_CODECS: &[&str] =
    &["mp3", "aac", "flac", "wav", "opus", "m4a", "vorbis", "alac"];

/// Authentication cookie source for yt-dlp commands.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CookieSource {
    #[default]
    None,
    Browser {
        browser: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
    },
    File {
        path: String,
    },
}

/// Availability and profile path discovery status for a single browser.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserProfileStatus {
    pub browser: String,
    pub detected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_path: Option<String>,
    #[serde(default)]
    pub profiles: Vec<String>,
}

/// Single media stream/format entry reported by `yt-dlp`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FormatOption {
    #[serde(default, skip_serializing)]
    pub http_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_channels: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_range: Option<String>,
    pub format_id: String,
    pub ext: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcodec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acodec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesize: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesize_approx: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tbr: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abr: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vbr: Option<f64>,
}

/// Single item inside a playlist returned by `get_playlist_entries` or `get_info`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlaylistEntry {
    pub index: usize,
    pub id: String,
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploader: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_date: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtitleTrackInfo {
    pub lang: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub is_auto: bool,
    #[serde(default)]
    pub formats: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChapterInfo {
    pub title: String,
    pub start_time: f64,
    pub end_time: f64,
}

impl ChapterInfo {
    pub(crate) fn validated(
        idx: usize,
        title: Option<&str>,
        start_time: f64,
        end_time: f64,
    ) -> Option<Self> {
        if !start_time.is_finite()
            || !end_time.is_finite()
            || start_time < 0.0
            || end_time <= start_time
        {
            return None;
        }
        let clean = title.unwrap_or_default().replace(char::is_control, " ");
        let title = match clean.trim() {
            "" => format!("Chapter {}", idx + 1),
            title => title.to_owned(),
        };
        Some(Self {
            title,
            start_time,
            end_time,
        })
    }

    pub(crate) fn by_time(a: &Self, b: &Self) -> std::cmp::Ordering {
        a.start_time
            .total_cmp(&b.start_time)
            .then_with(|| a.end_time.total_cmp(&b.end_time))
    }
}

/// Extracted metadata for a single media item or playlist.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VideoInfo {
    #[serde(default)]
    pub chapters: Vec<ChapterInfo>,
    #[serde(default, skip_serializing)]
    pub http_headers: BTreeMap<String, String>,
    pub id: String,
    pub title: String,
    pub webpage_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uploader: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesize: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesize_approx: Option<u64>,
    pub is_playlist: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_count: Option<usize>,
    #[serde(default)]
    pub formats: Vec<FormatOption>,
    #[serde(default)]
    pub available_subtitles: Vec<SubtitleTrackInfo>,
    #[serde(default)]
    pub entries: Vec<PlaylistEntry>,
}

/// Single search entry returned by `search_youtube`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchResult {
    pub id: String,
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    pub uploader: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default)]
    pub thumbnails: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_count: Option<u64>,
}

/// Request options for a media download, mirroring `legacy-python/downloader.py`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DownloadOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_format: Option<String>,
    #[serde(default)]
    pub use_download_archive: bool,
    pub url: String,
    pub quality: String,
    pub format: String,
    pub output_dir: String,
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
    pub audio_quality: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_items: Option<String>,
    pub embed_thumbnail: bool,
    pub write_description: bool,
    pub concurrent_fragments: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
    pub output_template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_url: Option<String>,
    pub embed_chapters: bool,
    pub sponsorblock_mode: SponsorBlockMode,
    pub sponsorblock_categories: Vec<String>,
    pub embed_metadata: bool,
    pub cookie_source: CookieSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_id: Option<String>,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            url: String::new(),
            custom_format: None,
            use_download_archive: false,
            quality: "Best Quality".to_string(),
            format: "mp4".to_string(),
            output_dir: String::new(),
            subtitle_include_auto: default_subtitle_include_auto(),
            subtitle_embed: false,
            subtitle_format: None,
            subtitle_only: false,
            subtitles: false,
            subtitle_langs: vec!["en".to_string(), "tr".to_string()],
            audio_quality: "192".to_string(),
            playlist_items: None,
            embed_thumbnail: false,
            write_description: false,
            concurrent_fragments: 4,
            start_time: None,
            end_time: None,
            output_template: DEFAULT_OUTPUT_TEMPLATE.to_string(),
            rate_limit: None,
            proxy_url: None,
            embed_chapters: false,
            sponsorblock_mode: SponsorBlockMode::Off,
            sponsorblock_categories: default_sponsorblock_categories(),
            embed_metadata: true,
            cookie_source: CookieSource::None,
            download_id: None,
        }
    }
}

/// High-level post-processing stage detected from `yt-dlp` / `ffmpeg`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PostProcessStage {
    Merging,
    ConvertingAudio,
    EmbeddingMetadata,
    EmbeddingThumbnail,
    PostProcessing,
    Finished,
}

/// Metadata for a single downloaded file produced by `download_media`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DownloadedFileInfo {
    pub title: String,
    pub url: String,
    pub ext: String,
    pub size_mb: f64,
    pub output_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
}

/// Return value of `download_media` after all files complete and are logged to SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DownloadResult {
    #[serde(default)]
    pub failed_count: usize,
    #[serde(default)]
    pub existing_file_count: usize,
    #[serde(default)]
    pub skipped_archive_count: usize,
    pub download_id: String,
    pub items: Vec<DownloadedFileInfo>,
    pub history_entries: Vec<HistoryEntry>,
}

/// Streaming event emitted via `tauri::ipc::Channel<DownloadProgressEvent>`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DownloadProgressEvent {
    Started {
        download_id: String,
        url: String,
    },
    Progress {
        download_id: String,
        percent: f64,
        downloaded_bytes: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_bytes: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speed_bytes_per_sec: Option<f64>,
        speed_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        eta_seconds: Option<u64>,
        eta_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fragment_index: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fragment_count: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filename: Option<String>,
    },
    PostProcess {
        download_id: String,
        stage: PostProcessStage,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        postprocessor: Option<String>,
        message: String,
    },
    Log {
        download_id: String,
        stream: String,
        line: String,
    },
    Completed {
        download_id: String,
        result: DownloadResult,
    },
    Cancelled {
        download_id: String,
    },
    Error {
        download_id: String,
        code: String,
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_options_default_matches_legacy_parity() {
        let opts = DownloadOptions::default();
        assert_eq!(opts.quality, "Best Quality");
        assert_eq!(opts.format, "mp4");
        assert_eq!(opts.audio_quality, "192");
        assert_eq!(opts.concurrent_fragments, 4);
        assert!(opts.embed_metadata);
        assert!(!opts.embed_thumbnail);
        assert!(!opts.subtitles);
        assert!(!opts.write_description);
        assert_eq!(opts.subtitle_langs, vec!["en", "tr"]);
        assert_eq!(opts.cookie_source, CookieSource::None);
    }

    #[test]
    fn cookie_source_and_progress_events_roundtrip_json() {
        let cookie = CookieSource::Browser {
            browser: "chrome".to_string(),
            profile: Some("Default".to_string()),
        };
        let encoded = serde_json::to_value(&cookie).expect("serialize cookie");
        assert_eq!(encoded["kind"], "browser");
        assert_eq!(encoded["browser"], "chrome");
        assert_eq!(encoded["profile"], "Default");
        let decoded: CookieSource = serde_json::from_value(encoded).expect("deserialize cookie");
        assert_eq!(decoded, cookie);

        let evt = DownloadProgressEvent::Progress {
            download_id: "dl-1".to_string(),
            percent: 42.5,
            downloaded_bytes: 500_000,
            total_bytes: Some(1_000_000),
            speed_bytes_per_sec: Some(250_000.0),
            speed_text: "250.00 KiB/s".to_string(),
            eta_seconds: Some(2),
            eta_text: "00:02".to_string(),
            fragment_index: Some(3),
            fragment_count: Some(10),
            filename: Some("demo.mp4".to_string()),
        };
        let encoded_evt = serde_json::to_value(&evt).expect("serialize progress");
        assert_eq!(encoded_evt["event"], "progress");
        assert_eq!(encoded_evt["fragment_index"], 3);
        let decoded_evt: DownloadProgressEvent =
            serde_json::from_value(encoded_evt).expect("deserialize progress");
        assert_eq!(decoded_evt, evt);
    }
}
