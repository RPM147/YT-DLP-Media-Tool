use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{SecondsFormat, Utc};
use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::transcripts::models::{
    MetadataVideoRow, RawVideoEntry, TranscriptOutputFormat, TranscriptProcessedItem,
    TranscriptSkippedItem, TranscriptVideo, VideoAction,
};

pub const CHANNEL_TAB_SUFFIXES: [&str; 6] = [
    "/videos",
    "/shorts",
    "/streams",
    "/playlists",
    "/featured",
    "/about",
];

fn md_index_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d+)_.+\.md$").expect("valid md index regex"))
}

fn txt_index_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d+)_.+\.txt$").expect("valid txt index regex"))
}

fn slug_strip_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^\w\s-]").expect("valid slug strip regex"))
}

fn slug_dash_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[-\s]+").expect("valid slug dash regex"))
}

fn heading_breaks_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[\r\n\t]+").expect("valid heading breaks regex"))
}

fn whitespace_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").expect("valid whitespace regex"))
}

fn video_id_non_word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^\w-]").expect("valid video id strip regex"))
}

fn multi_dash_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"-+").expect("valid multi dash regex"))
}

/// Normalizes YouTube channel URLs (`/@handle` or `/channel/...`) to their `/videos` tab
/// while preserving query parameters, fragments, watch URLs, playlist URLs, and explicit tabs.
pub fn normalize_channel_url(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    if trimmed.contains("watch?v=") || trimmed.contains("playlist?list=") {
        return trimmed.trim_end_matches('/').to_string();
    }

    if let Ok(mut parsed) = Url::parse(trimmed) {
        let mut path = parsed.path().trim_end_matches('/').to_string();
        let has_tab_suffix = CHANNEL_TAB_SUFFIXES
            .iter()
            .any(|suffix| path.ends_with(suffix));

        if (path.contains("/@") || path.contains("/channel/")) && !has_tab_suffix {
            path.push_str("/videos");
            parsed.set_path(&path);
            return parsed.to_string();
        }

        // Preserve non-channel URLs with trailing slash stripped on non-root paths.
        if parsed.path() != "/" && parsed.path().ends_with('/') {
            parsed.set_path(&path);
            return parsed.to_string();
        }
        return trimmed.to_string();
    }

    trimmed.trim_end_matches('/').to_string()
}

/// Resolves a playable video URL from flat/full yt-dlp entry fields with YouTube watch fallback.
pub fn resolve_video_url(webpage_url: Option<&str>, url: Option<&str>, video_id: &str) -> String {
    let candidate = webpage_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| url.map(str::trim).filter(|s| !s.is_empty()));

    if let Some(raw) = candidate
        && raw.starts_with("http")
    {
        return raw.to_string();
    }

    format!("https://www.youtube.com/watch?v={video_id}")
}

/// Preserve legacy ASCII archive paths, falling back to Unicode for other scripts.
pub fn slugify(text: &str, max_length: usize) -> String {
    const NFKD: DecomposingNormalizerBorrowed<'static> = DecomposingNormalizerBorrowed::new_nfkd();
    let decomposed = NFKD.normalize(text);
    let ascii: String = decomposed.chars().filter(char::is_ascii).collect();
    let lower = ascii.to_ascii_lowercase();
    let stripped = slug_strip_re().replace_all(&lower, "");
    let dashed = slug_dash_re().replace_all(&stripped, "-");
    let trimmed = dashed.trim_matches('-');
    let truncated: String = trimmed.chars().take(max_length).collect();
    let final_slug = truncated.trim_end_matches('-');
    if !final_slug.is_empty() {
        return final_slug.to_string();
    }

    const NFKC: ComposingNormalizerBorrowed<'static> = ComposingNormalizerBorrowed::new_nfkc();
    static STRIP: OnceLock<Regex> = OnceLock::new();
    static DASH: OnceLock<Regex> = OnceLock::new();
    let strip = STRIP.get_or_init(|| {
        Regex::new(r"[^\p{L}\p{Nd}\p{M}\s\p{Pd}]").expect("valid Unicode slug regex")
    });
    let dash = DASH.get_or_init(|| Regex::new(r"[\s\p{Pd}]+").expect("valid Unicode dash regex"));
    let lower = NFKC.normalize(text).to_lowercase();
    let stripped = strip.replace_all(&lower, "");
    let dashed = dash.replace_all(&stripped, "-");
    let truncated: String = dashed.trim_matches('-').chars().take(max_length).collect();
    let slug = truncated.trim_end_matches('-');
    if slug.is_empty() {
        "untitled".into()
    } else {
        slug.into()
    }
}

/// Formats a `YYYYMMDD` upload date string as `YYYY-MM-DD`, or `""` if missing/malformed.
pub fn format_upload_date(raw: Option<&str>) -> String {
    let Some(s) = raw else {
        return String::new();
    };
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return String::new();
    }
    format!("{}-{}-{}", &s[0..4], &s[4..6], &s[6..8])
}

/// Returns current UTC timestamp in ISO-8601 seconds precision (`YYYY-MM-DDTHH:MM:SS+00:00`).
pub fn utc_now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, false)
}

/// Serializes a string as a JSON-quoted YAML scalar without escaping non-ASCII Unicode.
pub fn yaml_str(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

/// Escapes pipes and line breaks for Markdown table cells.
pub fn md_table_cell(value: &str) -> String {
    value
        .replace('|', "\\|")
        .replace("\r\n", " ")
        .replace(['\n', '\r'], " ")
}

/// Sanitizes a title for safe use inside a single-line Markdown H1 heading.
pub fn md_heading_text(value: &str) -> String {
    let no_breaks = heading_breaks_re().replace_all(value, " ");
    let escaped = no_breaks.replace('<', "&lt;").replace('>', "&gt;");
    let collapsed = whitespace_re().replace_all(&escaped, " ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        "Untitled".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Atomically writes UTF-8 `content` to `path` using a same-directory temp file, `sync_all`,
/// and `replace_fn`, cleaning up the temp file on any failure so existing files remain untouched.
pub fn atomic_write_text_with_replacer<F>(
    path: &Path,
    content: &str,
    mut replace_fn: F,
) -> AppResult<()>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("transcript");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", Uuid::new_v4().simple()));

    let write_res = (|| -> AppResult<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(content.as_bytes())?;
        file.flush()?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = replace_fn(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(AppError::Io(err));
    }

    Ok(())
}

/// Atomically writes UTF-8 text to `path` via same-directory temp file + rename.
pub fn atomic_write_text(path: &Path, content: &str) -> AppResult<()> {
    atomic_write_text_with_replacer(path, content, |src, dst| fs::rename(src, dst))
}

/// Atomically writes pretty-printed JSON terminated with a single LF newline.
pub fn atomic_write_json<T: Serialize>(path: &Path, data: &T) -> AppResult<()> {
    let mut encoded = serde_json::to_string_pretty(data)?;
    encoded.push('\n');
    atomic_write_text(path, &encoded)
}

/// Distinguishes transient errors eligible for retry from deterministic/fatal errors.
/// Non-retryable: `Cancelled`, `CookieDbLocked`, `Validation`, `ToolMissing`, `Internal`.
pub fn is_retryable_error(err: &AppError) -> bool {
    !matches!(
        err,
        AppError::Cancelled
            | AppError::CookieDbLocked { .. }
            | AppError::Validation(_)
            | AppError::ToolMissing { .. }
            | AppError::Internal(_)
    )
}

/// Selects a 1-based indexed slice of videos according to `start_index`/`end_index` or `max_videos`.
pub fn select_videos(
    all_videos: &[RawVideoEntry],
    max_videos: Option<usize>,
    start_index: Option<usize>,
    end_index: Option<usize>,
) -> Vec<(usize, RawVideoEntry)> {
    let total = all_videos.len();
    if start_index.is_some() || end_index.is_some() {
        let start = start_index.unwrap_or(1);
        let end = end_index.unwrap_or(total);
        if start == 0 || start > total || end < start {
            return Vec::new();
        }
        let clamped_end = end.min(total);
        return (start..=clamped_end)
            .map(|idx| (idx, all_videos[idx - 1].clone()))
            .collect();
    }

    if let Some(max) = max_videos {
        let count = max.min(total);
        return (1..=count)
            .map(|idx| (idx, all_videos[idx - 1].clone()))
            .collect();
    }

    (1..=total)
        .map(|idx| (idx, all_videos[idx - 1].clone()))
        .collect()
}

pub fn build_txt_content(transcript: &str) -> String {
    format!("{}\n", transcript.trim())
}

#[allow(clippy::too_many_arguments)]
pub fn build_md_content(
    title: &str,
    url: &str,
    upload_date: &str,
    channel: &str,
    video_id: &str,
    transcript: &str,
    timestamps: bool,
    speech: bool,
) -> String {
    let mut lines = vec![
        "---".to_string(),
        format!("title: {}", yaml_str(title)),
        format!("url: {}", yaml_str(url)),
        format!("upload_date: {}", yaml_str(upload_date)),
        format!("channel: {}", yaml_str(channel)),
        format!("video_id: {}", yaml_str(video_id)),
    ];
    if speech {
        lines.push("source: speech".to_string());
    }
    if timestamps {
        lines.push("timestamps: true".to_string());
    }
    lines.push("---".to_string());
    lines.push(String::new());
    lines.push(format!("# {}", md_heading_text(title)));
    lines.push(String::new());
    lines.push(transcript.trim().to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// Normalizes a relative path string with `/` separators for cross-platform JSON/Markdown output.
pub fn relative_path_string(path: &Path, base_dir: &Path) -> String {
    let rel = path.strip_prefix(base_dir).unwrap_or(path);
    rel.to_string_lossy().replace('\\', "/")
}

/// Computes `txt_file` / `md_file` report fields for the selected `output_format`.
pub fn transcript_file_fields(
    output_format: TranscriptOutputFormat,
    txt_path: &Path,
    md_path: &Path,
    base_dir: &Path,
) -> (Option<String>, Option<String>) {
    let txt_file = output_format
        .includes_txt()
        .then(|| relative_path_string(txt_path, base_dir));
    let md_file = output_format
        .includes_md()
        .then(|| relative_path_string(md_path, base_dir));
    (txt_file, md_file)
}

fn frontmatter_value_to_str(value: &Value) -> String {
    match value {
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Splits YAML frontmatter and body from Markdown text, normalizing all frontmatter values to strings.
/// Matches standalone `---` delimiter lines so `---` inside title/channel values never splits frontmatter.
pub fn split_md_frontmatter(content: &str) -> (BTreeMap<String, String>, String) {
    let (fields, body) = frontmatter_and_body(content);
    (fields, body.to_owned())
}

pub(super) fn markdown_parts(content: &str) -> (&str, &str) {
    let clean = content.trim_start_matches('\u{feff}');
    let rest = if let Some(after) = clean.strip_prefix("---\r\n") {
        after
    } else if let Some(after) = clean.strip_prefix("---\n") {
        after
    } else {
        return ("", clean);
    };

    let mut offset = 0usize;
    let mut closing_range: Option<(usize, usize)> = None;
    for raw_line in rest.split_inclusive('\n') {
        let line_trimmed = raw_line.trim_end_matches(['\r', '\n']);
        if line_trimmed == "---" {
            closing_range = Some((offset, offset + raw_line.len()));
            break;
        }
        offset += raw_line.len();
    }

    let Some((header_end, body_start)) = closing_range else {
        return ("", clean);
    };

    let header = &rest[..header_end];
    let body = &rest[body_start..];

    (header, body.trim_start_matches(['\r', '\n']))
}

pub(super) fn frontmatter_and_body(content: &str) -> (BTreeMap<String, String>, &str) {
    let (header, body) = markdown_parts(content);
    let mut fields = BTreeMap::new();
    for line in header.lines() {
        let Some((raw_key, raw_value)) = line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        let value = raw_value.trim();
        let parsed = match serde_json::from_str::<Value>(value) {
            Ok(val) => frontmatter_value_to_str(&val),
            Err(_) => value.trim_matches('"').to_string(),
        };
        fields.insert(key.to_string(), parsed);
    }

    (fields, body)
}

pub(super) const FRONTMATTER_FAST_READ_BYTES: usize = 16 * 1024;

pub(super) fn read_file_head<'a>(path: &Path, buf: &'a mut [u8]) -> Option<&'a [u8]> {
    let mut file = File::open(path).ok()?.take(buf.len() as u64);
    let len = std::io::copy(&mut file, &mut &mut buf[..]).ok()? as usize;
    Some(&buf[..len])
}

/// Parses YAML frontmatter from a Markdown file on disk into string key/value pairs.
/// Reads only the first 16 KiB in the common case, falling back to a full read only if
/// an opening frontmatter block extends past 16 KiB.
pub fn parse_md_frontmatter(md_path: &Path) -> BTreeMap<String, String> {
    let mut buf = [0; FRONTMATTER_FAST_READ_BYTES + 1];
    let Some(head) = read_file_head(md_path, &mut buf) else {
        return BTreeMap::new();
    };
    let truncated = head.len() > FRONTMATTER_FAST_READ_BYTES;
    let content = String::from_utf8_lossy(&head[..head.len().min(FRONTMATTER_FAST_READ_BYTES)]);
    let clean = content.trim_start_matches('\u{feff}');
    if !clean.starts_with("---\n") && !clean.starts_with("---\r\n") {
        return BTreeMap::new();
    }

    let (fields, _) = frontmatter_and_body(&content);
    if !fields.is_empty() || !truncated {
        return fields;
    }

    let Ok(full_bytes) = fs::read(md_path) else {
        return BTreeMap::new();
    };
    let full_content = String::from_utf8_lossy(&full_bytes);
    frontmatter_and_body(&full_content).0
}

pub fn build_metadata_videos_list(selected_videos: &[TranscriptVideo]) -> Vec<MetadataVideoRow> {
    selected_videos
        .iter()
        .map(|video| MetadataVideoRow {
            index: video.index,
            video_id: video.video_id.clone(),
            title: video.title.clone(),
            url: video.url.clone(),
            upload_date: format_upload_date(video.upload_date.as_deref()),
        })
        .collect()
}

/// JSON schema written to `videos.json` during `metadata_only` runs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MetadataPayload {
    pub channel_url: String,
    pub channel_name: String,
    pub total_channel_videos: usize,
    pub total_videos: usize,
    pub selected_count: usize,
    pub start_index: Option<usize>,
    pub end_index: Option<usize>,
    pub max_videos: Option<usize>,
    pub generated_at: String,
    pub videos: Vec<MetadataVideoRow>,
}

#[allow(clippy::too_many_arguments)]
pub fn build_metadata_payload(
    channel_url: &str,
    channel_name: &str,
    total_channel_videos: usize,
    selected_count: usize,
    start_index: Option<usize>,
    end_index: Option<usize>,
    max_videos: Option<usize>,
    videos: Vec<MetadataVideoRow>,
    generated_at: Option<String>,
) -> MetadataPayload {
    MetadataPayload {
        channel_url: channel_url.to_string(),
        channel_name: channel_name.to_string(),
        total_channel_videos,
        total_videos: total_channel_videos,
        selected_count,
        start_index,
        end_index,
        max_videos,
        generated_at: generated_at.unwrap_or_else(utc_now),
        videos,
    }
}

pub fn write_videos_json(path: &Path, payload: &MetadataPayload) -> AppResult<()> {
    atomic_write_json(path, payload)
}

/// Protects spreadsheet tools against CSV formula injection (`=`, `+`, `-`, `@`, `\t`, `\r`).
pub fn safe_csv_cell(value: &str) -> String {
    if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}")
    } else {
        value.to_string()
    }
}

fn escape_csv_field(value: &str) -> String {
    let safe = safe_csv_cell(value);
    if safe.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

/// Writes `videos.csv` atomically with strict LF (`\n`) line endings, RFC 4180 escaping,
/// and CSV formula-injection hardening.
pub fn write_videos_csv(path: &Path, videos: &[MetadataVideoRow]) -> AppResult<()> {
    let mut out = String::from("index,id,title,url,upload_date\n");
    for video in videos {
        let index_str = video.index.to_string();
        let row = [
            escape_csv_field(&index_str),
            escape_csv_field(&video.video_id),
            escape_csv_field(&video.title),
            escape_csv_field(&video.url),
            escape_csv_field(&video.upload_date),
        ]
        .join(",");
        out.push_str(&row);
        out.push('\n');
    }
    atomic_write_text(path, &out)
}

fn reserved_device_name(name: &str) -> bool {
    static DEVICE: OnceLock<Regex> = OnceLock::new();
    DEVICE
        .get_or_init(|| {
            Regex::new(r"(?i)^(con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[1-9¹²³])$")
                .expect("valid device name regex")
        })
        .is_match(name.split('.').next().unwrap_or_default().trim_end())
}

/// A channel slug stands alone, unlike a title slug with its numeric prefix.
pub fn channel_folder(name: &str) -> String {
    let slug = slugify(name, 80);
    if reserved_device_name(&slug) {
        format!("_{slug}")
    } else {
        slug
    }
}

fn valid_basename(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && !name.ends_with([' ', '.'])
        && !name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        && !name.chars().any(char::is_control)
        && !reserved_device_name(name)
}

#[derive(Serialize, Deserialize)]
struct TxtManifest {
    version: u8,
    videos: BTreeMap<String, String>,
}

impl TxtManifest {
    fn load(base_dir: &Path) -> Self {
        let mut manifest = fs::read(base_dir.join("txt_index.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .filter(|m| m.version == 1)
            .unwrap_or_else(|| Self {
                version: 1,
                videos: BTreeMap::new(),
            });
        manifest
            .videos
            .retain(|id, name| !id.is_empty() && valid_basename(name));
        manifest
    }

    fn owners(&self) -> HashMap<String, String> {
        let mut owners = HashMap::new();
        for (id, name) in &self.videos {
            // Conflicting claims reserve the file but cannot identify it.
            owners
                .entry(name.to_uppercase())
                .and_modify(|owner: &mut String| owner.clear())
                .or_insert_with(|| id.clone());
        }
        owners
    }
}

/// Index both directions: IDs survive reordering, and names protect other videos
/// even when the current output format only writes one half of a pair.
pub struct ResumeIndex {
    md_dir: PathBuf,
    txt_dir: PathBuf,
    manifest: TxtManifest,
    by_id: HashMap<String, String>,
    owners: HashMap<String, String>,
    legacy: HashMap<String, Vec<String>>,
    used: HashSet<String>,
}

impl ResumeIndex {
    pub fn load(base_dir: &Path, format: TranscriptOutputFormat) -> Self {
        let md_dir = base_dir.join("md");
        let txt_dir = base_dir.join("txt");
        let manifest = TxtManifest::load(base_dir);
        let mut owners = manifest.owners();
        let mut by_id: HashMap<_, _> = manifest.videos.clone().into_iter().collect();

        let mut paths: Vec<_> = fs::read_dir(&md_dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
                    && p.is_file()
            })
            .collect();
        paths.sort();
        for path in paths {
            let meta = parse_md_frontmatter(&path);
            let Some(id) = meta.get("video_id").filter(|id| !id.is_empty()) else {
                continue;
            };
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let owner = owners
                .entry(name.to_uppercase())
                .or_insert_with(|| id.clone());
            if owner != id {
                owner.clear();
            }
            by_id.insert(id.clone(), name.to_owned());
        }
        by_id.retain(|id, name| owners.get(&name.to_uppercase()) == Some(id));

        let mut legacy: HashMap<String, Vec<String>> = HashMap::new();
        if format == TranscriptOutputFormat::Txt
            && let Ok(entries) = fs::read_dir(&txt_dir)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(file) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !txt_index_re().is_match(file) || !path.is_file() {
                    continue;
                }
                let Some((name, _)) = file.rsplit_once('.') else {
                    continue;
                };
                if !owners.contains_key(&name.to_uppercase())
                    && let Some((_, slug)) = name.split_once('_')
                {
                    legacy
                        .entry(slug.to_owned())
                        .or_default()
                        .push(name.to_owned());
                }
            }
        }
        Self {
            md_dir,
            txt_dir,
            manifest,
            by_id,
            owners,
            legacy,
            used: HashSet::new(),
        }
    }

    fn legacy_match(&self, video: &TranscriptVideo) -> Option<String> {
        let slug = slugify(&video.title, 80);
        if slug == "untitled" {
            return None;
        }
        let suffixed = format!("{slug}_{}", sanitize_video_id_for_filename(&video.video_id));
        let keys = [slug, suffixed];
        let mut matches = keys
            .iter()
            .filter_map(|key| self.legacy.get(key))
            .flatten()
            .filter(|name| !self.owners.contains_key(&name.to_uppercase()));
        let first = matches.next()?;
        matches.next().is_none().then(|| first.clone())
    }

    pub fn resolve(
        &mut self,
        video: &TranscriptVideo,
        force: bool,
        format: TranscriptOutputFormat,
    ) -> ResolvedVideoAction {
        let id = &video.video_id;
        let existing = self
            .by_id
            .get(id)
            .cloned()
            .or_else(|| self.legacy_match(video));
        let basename = existing.unwrap_or_else(|| {
            let proposed = make_basename(video.index, &video.title, id, &mut self.used);
            // In TXT-only mode a rejected legacy match (ambiguous or untitled)
            // must not sneak back in through the proposed path.
            let occupied = |name: &str| {
                self.owners.contains_key(&name.to_uppercase())
                    || (format == TranscriptOutputFormat::Txt
                        && self.txt_dir.join(format!("{name}.txt")).is_file())
            };
            if !occupied(&proposed) {
                return proposed;
            }
            let suffixed = format!("{proposed}_{}", sanitize_video_id_for_filename(id));
            let mut candidate = suffixed.clone();
            let mut counter = 2;
            while occupied(&candidate) {
                candidate = format!("{suffixed}_{counter}");
                counter += 1;
            }
            candidate
        });
        self.owners.insert(basename.to_uppercase(), id.clone());
        self.by_id.insert(id.clone(), basename.clone());
        resolve_video_action(
            self.txt_dir.join(format!("{basename}.txt")),
            self.md_dir.join(format!("{basename}.md")),
            basename,
            force,
            format,
        )
    }

    pub fn record_txt(
        &mut self,
        base_dir: &Path,
        id: &str,
        basename: &str,
        written: bool,
    ) -> AppResult<()> {
        if !written
            && self
                .manifest
                .videos
                .get(id)
                .is_some_and(|name| name == basename)
        {
            return Ok(());
        }
        self.manifest
            .videos
            .insert(id.to_owned(), basename.to_owned());
        atomic_write_json(&base_dir.join("txt_index.json"), &self.manifest)
    }
}

/// Result of resolving format-aware resume/repair action for one video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedVideoAction {
    pub action: VideoAction,
    pub txt_path: PathBuf,
    pub md_path: PathBuf,
    pub basename: String,
    pub partial_repair: bool,
}

fn resolve_video_action(
    txt_path: PathBuf,
    md_path: PathBuf,
    basename: String,
    force: bool,
    output_format: TranscriptOutputFormat,
) -> ResolvedVideoAction {
    let txt_exists = txt_path.exists();
    let md_exists = md_path.exists();

    match output_format {
        TranscriptOutputFormat::Txt => {
            let action = if !force && txt_exists {
                VideoAction::Skip
            } else {
                VideoAction::Process
            };
            ResolvedVideoAction {
                action,
                txt_path,
                md_path,
                basename,
                partial_repair: false,
            }
        }
        TranscriptOutputFormat::Md => {
            let action = if !force && md_exists {
                VideoAction::Skip
            } else {
                VideoAction::Process
            };
            ResolvedVideoAction {
                action,
                txt_path,
                md_path,
                basename,
                partial_repair: false,
            }
        }
        TranscriptOutputFormat::Both => {
            if !force && txt_exists && md_exists {
                ResolvedVideoAction {
                    action: VideoAction::Skip,
                    txt_path,
                    md_path,
                    basename,
                    partial_repair: false,
                }
            } else if !force && (txt_exists || md_exists) {
                ResolvedVideoAction {
                    action: VideoAction::Repair,
                    txt_path,
                    md_path,
                    basename,
                    partial_repair: true,
                }
            } else {
                ResolvedVideoAction {
                    action: VideoAction::Process,
                    txt_path,
                    md_path,
                    basename,
                    partial_repair: false,
                }
            }
        }
    }
}

pub fn run_report_filename(
    start_index: Option<usize>,
    end_index: Option<usize>,
    max_videos: Option<usize>,
    total_channel_videos: usize,
) -> String {
    if start_index.is_some() || end_index.is_some() {
        let start = start_index.unwrap_or(1);
        let end = end_index.unwrap_or(total_channel_videos);
        return format!("report_{start:03}_{end:03}.json");
    }
    if let Some(max) = max_videos {
        return format!("report_001_{max:03}.json");
    }
    format!("report_001_{total_channel_videos:03}.json")
}

/// One completed transcript entry discovered on disk for `cumulative_report.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompletedDiskItem {
    pub index: usize,
    #[serde(rename = "id")]
    pub video_id: String,
    pub title: String,
    pub url: String,
    pub upload_date: String,
    pub basename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub md_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txt_file: Option<String>,
}

pub fn collect_completed_from_disk(
    md_dir: &Path,
    txt_dir: &Path,
    output_format: TranscriptOutputFormat,
) -> Vec<CompletedDiskItem> {
    let base_dir = md_dir.parent().unwrap_or(md_dir);
    let mut items = Vec::new();

    if output_format == TranscriptOutputFormat::Txt {
        let owners = TxtManifest::load(base_dir).owners();
        let Ok(entries) = fs::read_dir(txt_dir) else {
            return items;
        };
        for entry in entries.flatten() {
            let txt_path = entry.path();
            if !txt_path.is_file() {
                continue;
            }
            let file_name = txt_path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let Some(caps) = txt_index_re().captures(file_name) else {
                continue;
            };
            let Ok(file_index) = caps[1].parse::<usize>() else {
                continue;
            };
            let basename = txt_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            items.push(CompletedDiskItem {
                index: file_index,
                video_id: owners
                    .get(&basename.to_uppercase())
                    .cloned()
                    .unwrap_or_default(),
                title: basename.clone(),
                url: String::new(),
                upload_date: String::new(),
                basename,
                md_file: None,
                txt_file: Some(relative_path_string(&txt_path, base_dir)),
            });
        }
        items.sort_by(|a, b| {
            a.index
                .cmp(&b.index)
                .then_with(|| a.basename.cmp(&b.basename))
        });
        return items;
    }

    let Ok(entries) = fs::read_dir(md_dir) else {
        return items;
    };
    for entry in entries.flatten() {
        let md_path = entry.path();
        if !md_path.is_file() {
            continue;
        }
        let file_name = md_path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let Some(caps) = md_index_re().captures(file_name) else {
            continue;
        };
        let Ok(file_index) = caps[1].parse::<usize>() else {
            continue;
        };
        let basename = md_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let txt_path = txt_dir.join(format!("{basename}.txt"));
        if output_format == TranscriptOutputFormat::Both && !txt_path.exists() {
            continue;
        }

        let meta = parse_md_frontmatter(&md_path);
        items.push(CompletedDiskItem {
            index: file_index,
            video_id: meta.get("video_id").cloned().unwrap_or_default(),
            title: meta
                .get("title")
                .filter(|t| !t.is_empty())
                .cloned()
                .unwrap_or_else(|| basename.clone()),
            url: meta.get("url").cloned().unwrap_or_default(),
            upload_date: meta.get("upload_date").cloned().unwrap_or_default(),
            basename,
            md_file: Some(relative_path_string(&md_path, base_dir)),
            txt_file: (output_format == TranscriptOutputFormat::Both)
                .then(|| relative_path_string(&txt_path, base_dir)),
        });
    }

    items.sort_by(|a, b| {
        a.index
            .cmp(&b.index)
            .then_with(|| a.basename.cmp(&b.basename))
    });
    items
}

/// Cumulative multi-run channel archive report written to `cumulative_report.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CumulativeReport {
    pub channel_url: String,
    pub channel_name: String,
    pub total_channel_videos: usize,
    pub total_videos: usize,
    pub output_format: TranscriptOutputFormat,
    pub timestamps: bool,
    pub completed_count: usize,
    pub skipped_count: usize,
    pub partial_repaired_count: usize,
    pub run_reports: Vec<String>,
    pub completed: Vec<CompletedDiskItem>,
    pub skipped: Vec<Value>,
    pub last_updated_at: String,
    pub output_path: String,
    pub cumulative_report_path: String,
}

#[allow(clippy::too_many_arguments)]
pub fn build_cumulative_report(
    base_dir: &Path,
    channel_url: &str,
    channel_name: &str,
    total_channel_videos: usize,
    md_dir: &Path,
    txt_dir: &Path,
    reports_dir: &Path,
    output_format: TranscriptOutputFormat,
    timestamps: bool,
) -> CumulativeReport {
    let completed = collect_completed_from_disk(md_dir, txt_dir, output_format);
    let completed_ids: HashSet<String> = completed
        .iter()
        .filter(|item| !item.video_id.is_empty())
        .map(|item| item.video_id.clone())
        .collect();

    let mut skipped_by_id: HashMap<String, Value> = HashMap::new();
    let mut partial_repaired_count = 0usize;
    let mut run_report_files = Vec::new();

    if let Ok(entries) = fs::read_dir(reports_dir) {
        let mut report_paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("report_") && n.ends_with(".json"))
            })
            .collect();
        report_paths.sort();

        for report_path in report_paths {
            run_report_files.push(relative_path_string(&report_path, base_dir));
            let Ok(raw) = fs::read_to_string(&report_path) else {
                continue;
            };
            let Ok(run_report) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };

            if let Some(processed_arr) = run_report.get("processed").and_then(Value::as_array) {
                partial_repaired_count += processed_arr
                    .iter()
                    .filter(|item| {
                        item.get("partial_repaired")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                    })
                    .count();
            }

            if let Some(skipped_arr) = run_report.get("skipped").and_then(Value::as_array) {
                for item in skipped_arr {
                    let Some(vid) = item
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    if completed_ids.contains(vid) {
                        continue;
                    }
                    if item.get("reason").and_then(Value::as_str) == Some("already_exists") {
                        continue;
                    }
                    skipped_by_id.insert(vid.to_string(), item.clone());
                }
            }
        }
    }

    let mut cumulative_skipped: Vec<Value> = skipped_by_id.into_values().collect();
    cumulative_skipped.sort_by(|a, b| {
        let a_idx = a.get("index").and_then(Value::as_u64).unwrap_or(0);
        let b_idx = b.get("index").and_then(Value::as_u64).unwrap_or(0);
        a_idx.cmp(&b_idx).then_with(|| {
            let a_id = a.get("id").and_then(Value::as_str).unwrap_or("");
            let b_id = b.get("id").and_then(Value::as_str).unwrap_or("");
            a_id.cmp(b_id)
        })
    });

    CumulativeReport {
        channel_url: channel_url.to_string(),
        channel_name: channel_name.to_string(),
        total_channel_videos,
        total_videos: total_channel_videos,
        output_format,
        timestamps,
        completed_count: completed.len(),
        skipped_count: cumulative_skipped.len(),
        partial_repaired_count,
        run_reports: run_report_files,
        completed,
        skipped: cumulative_skipped,
        last_updated_at: utc_now(),
        output_path: base_dir.to_string_lossy().into_owned(),
        cumulative_report_path: base_dir
            .join("cumulative_report.json")
            .to_string_lossy()
            .into_owned(),
    }
}

/// One row collected from disk for `index.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexDiskItem {
    pub index: usize,
    pub title: String,
    pub upload_date: String,
    pub basename: String,
}

pub fn collect_index_items_from_disk(
    md_dir: &Path,
    txt_dir: &Path,
    output_format: TranscriptOutputFormat,
) -> Vec<IndexDiskItem> {
    let mut items = Vec::new();

    if output_format == TranscriptOutputFormat::Txt {
        let Ok(entries) = fs::read_dir(txt_dir) else {
            return items;
        };
        for entry in entries.flatten() {
            let txt_path = entry.path();
            if !txt_path.is_file() {
                continue;
            }
            let file_name = txt_path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let Some(caps) = txt_index_re().captures(file_name) else {
                continue;
            };
            let Ok(file_index) = caps[1].parse::<usize>() else {
                continue;
            };
            let basename = txt_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            items.push(IndexDiskItem {
                index: file_index,
                title: basename.clone(),
                upload_date: String::new(),
                basename,
            });
        }
        items.sort_by(|a, b| {
            a.index
                .cmp(&b.index)
                .then_with(|| a.basename.cmp(&b.basename))
        });
        return items;
    }

    let Ok(entries) = fs::read_dir(md_dir) else {
        return items;
    };
    for entry in entries.flatten() {
        let md_path = entry.path();
        if !md_path.is_file() {
            continue;
        }
        let file_name = md_path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let Some(caps) = md_index_re().captures(file_name) else {
            continue;
        };
        let Ok(file_index) = caps[1].parse::<usize>() else {
            continue;
        };
        let basename = md_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let meta = parse_md_frontmatter(&md_path);
        items.push(IndexDiskItem {
            index: file_index,
            title: meta
                .get("title")
                .filter(|t| !t.is_empty())
                .cloned()
                .unwrap_or_else(|| basename.clone()),
            upload_date: meta.get("upload_date").cloned().unwrap_or_default(),
            basename,
        });
    }

    items.sort_by(|a, b| {
        a.index
            .cmp(&b.index)
            .then_with(|| a.basename.cmp(&b.basename))
    });
    items
}

pub fn write_index_md(
    path: &Path,
    channel: &str,
    index_items: &[IndexDiskItem],
    output_format: TranscriptOutputFormat,
) -> AppResult<()> {
    let (subdir, ext) = if output_format == TranscriptOutputFormat::Txt {
        ("txt", "txt")
    } else {
        ("md", "md")
    };

    let mut lines = vec![
        format!("# {} - Transcript Index", md_heading_text(channel)),
        String::new(),
        format!("Total transcripts: {}", index_items.len()),
        String::new(),
        "| # | Title | Date | File |".to_string(),
        "|---|-------|------|------|".to_string(),
    ];

    for item in index_items {
        let date_raw = if item.upload_date.is_empty() {
            "-"
        } else {
            item.upload_date.as_str()
        };
        let date = md_table_cell(date_raw);
        let title = md_table_cell(&item.title);
        let file_label = md_table_cell(&format!("{}.{ext}", item.basename));
        lines.push(format!(
            "| {:03} | {title} | {date} | [{file_label}]({subdir}/{}.{ext}) |",
            item.index, item.basename
        ));
    }
    lines.push(String::new());
    atomic_write_text(path, &lines.join("\n"))
}

/// Sanitizes a video ID for safe inclusion in a deduplicated filename suffix.
pub fn sanitize_video_id_for_filename(video_id: &str) -> String {
    let replaced = video_id_non_word_re().replace_all(video_id, "-");
    let collapsed = multi_dash_re().replace_all(&replaced, "-");
    let trimmed = collapsed.trim_matches('-');
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Builds a unique `NNN_slug` basename, appending `_<sanitized_video_id>` on collision.
pub fn make_basename(
    index: usize,
    title: &str,
    video_id: &str,
    used_basenames: &mut HashSet<String>,
) -> String {
    let mut basename = format!("{index:03}_{}", slugify(title, 80));
    if used_basenames.contains(&basename) {
        basename = format!("{basename}_{}", sanitize_video_id_for_filename(video_id));
    }
    used_basenames.insert(basename.clone());
    basename
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SkipReasonCounts {
    pub existing_count: usize,
    pub error_count: usize,
    pub other_skipped_count: usize,
}

pub fn count_skip_reasons(skipped: &[TranscriptSkippedItem]) -> SkipReasonCounts {
    let mut counts = SkipReasonCounts::default();
    for item in skipped {
        match item.reason.as_str() {
            "already_exists" => counts.existing_count += 1,
            "error" => counts.error_count += 1,
            _ => counts.other_skipped_count += 1,
        }
    }
    counts
}

pub fn count_partial_repaired(processed: &[TranscriptProcessedItem]) -> usize {
    processed
        .iter()
        .filter(|item| item.partial_repaired)
        .count()
}

pub fn should_write_progress(
    position: usize,
    progress_interval: u32,
    is_last: bool,
    on_error: bool,
) -> bool {
    if on_error || is_last || position == 1 {
        return true;
    }
    let interval = usize::try_from(progress_interval.max(1)).unwrap_or(1);
    position.is_multiple_of(interval)
}

/// Checkpoint payload written to `progress.json` during a run.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProgressSnapshot {
    pub channel_url: String,
    pub channel_name: String,
    pub total_channel_videos: usize,
    pub total_videos: usize,
    pub run_videos: usize,
    pub start_index: Option<usize>,
    pub end_index: Option<usize>,
    pub max_videos: Option<usize>,
    pub forced: bool,
    pub manual_only: bool,
    pub retries: u32,
    pub run_started_at: String,
    pub last_updated_at: String,
    pub last_global_index: Option<usize>,
    pub processed_count: usize,
    pub skipped_count: usize,
    pub existing_count: usize,
    pub partial_repaired_count: usize,
    pub error_count: usize,
    pub other_skipped_count: usize,
    pub processed: Vec<TranscriptProcessedItem>,
    pub skipped: Vec<TranscriptSkippedItem>,
    pub auto_fallback: bool,
    pub languages: Vec<String>,
    pub keep_cues: bool,
    pub output_format: TranscriptOutputFormat,
    pub timestamps: bool,
    pub metadata_only: bool,
    pub progress_interval: u32,
}

pub fn save_progress(progress_path: &Path, snapshot: &ProgressSnapshot) -> AppResult<()> {
    atomic_write_json(progress_path, snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn normalize_channel_url_appends_videos_preserves_query_and_skips_watch_or_tabs() {
        assert_eq!(
            normalize_channel_url("https://www.youtube.com/@foo?x=1"),
            "https://www.youtube.com/@foo/videos?x=1"
        );
        assert_eq!(
            normalize_channel_url("https://www.youtube.com/@foo/"),
            "https://www.youtube.com/@foo/videos"
        );
        assert_eq!(
            normalize_channel_url("https://www.youtube.com/channel/UC12345"),
            "https://www.youtube.com/channel/UC12345/videos"
        );
        assert_eq!(
            normalize_channel_url("https://www.youtube.com/@foo/shorts"),
            "https://www.youtube.com/@foo/shorts"
        );
        assert_eq!(
            normalize_channel_url("https://www.youtube.com/watch?v=abc123/"),
            "https://www.youtube.com/watch?v=abc123"
        );
        assert_eq!(
            normalize_channel_url("https://www.youtube.com/playlist?list=PL123/"),
            "https://www.youtube.com/playlist?list=PL123"
        );
        assert_eq!(normalize_channel_url("   "), "");
    }

    #[test]
    fn slugify_preserves_ascii_and_falls_back_to_unicode() {
        assert_eq!(slugify("Işık Çağ", 80), "isk-cag");
        assert_eq!(slugify("日本語 12", 80), "12");
        assert_eq!(slugify("Привет —  Мир!", 80), "привет-мир");
        assert_eq!(slugify("مَرْحَبًا ١٢", 80), "مَرْحَبًا-١٢");
        assert_eq!(slugify("ｶﾅ:/\\*?<>|\". 東京", 80), "カナ-東京");
        assert_eq!(slugify("東京 大阪", 3), "東京");
        assert_eq!(slugify("東京 大阪", 4), "東京-大");
        assert_eq!(slugify("東京", 0), "untitled");
        assert_eq!(slugify("🎞!", 80), "untitled");
        assert_eq!(slugify("CON", 80), "con");
        assert_eq!(channel_folder("CON"), "_con");
        assert_eq!(channel_folder("東京"), "東京");
    }

    #[test]
    fn slugify_matches_nfkd_ascii_rules_and_fallback() {
        assert_eq!(slugify("Phase 6 Channel", 80), "phase-6-channel");
        assert_eq!(slugify("Café & Şehir Turu!", 80), "cafe-sehir-turu");
        assert_eq!(slugify("   !!!   ", 80), "untitled");
        assert_eq!(slugify("a---b   c", 80), "a-b-c");
        assert_eq!(slugify("hello-world-extra", 11), "hello-world");
    }

    #[test]
    fn format_upload_date_handles_valid_missing_and_non_ascii() {
        assert_eq!(format_upload_date(Some("20260607")), "2026-06-07");
        assert_eq!(format_upload_date(Some("2026")), "");
        assert_eq!(format_upload_date(Some("ğüşı")), ""); // 8 UTF-8 bytes, non-ASCII
        assert_eq!(format_upload_date(Some("abcdefgh")), ""); // 8 ASCII non-digits
        assert_eq!(format_upload_date(None), "");
    }

    #[test]
    fn md_heading_and_frontmatter_and_table_escaping_match_legacy_parity() {
        let content = build_md_content(
            "Bad\nTitle <b>bold</b>",
            "https://example.com",
            "2026-06-07",
            "Channel",
            "vid1",
            "Hello",
            false,
            false,
        );
        let heading_lines: Vec<&str> = content.lines().filter(|l| l.starts_with("# ")).collect();
        assert_eq!(heading_lines, vec!["# Bad Title &lt;b&gt;bold&lt;/b&gt;"]);
        assert!(!content.contains("timestamps:"));

        let ts_content = build_md_content(
            "Normal",
            "https://example.com",
            "2026-06-07",
            "Channel",
            "vid1",
            "[00:00:01] Hello",
            true,
            false,
        );
        assert!(ts_content.contains("timestamps: true"));

        assert_eq!(md_table_cell("Video | One\nLine2"), "Video \\| One Line2");

        // Frontmatter string normalization (Phase 9 parity)
        let dir = tempdir().expect("tempdir");
        let md_path = dir.path().join("001_test.md");
        fs::write(
            &md_path,
            "---\nvideo_id: abc123\ntimestamps: true\nyear: 2024\n---\n\n# Example\n",
        )
        .expect("write md");
        let meta = parse_md_frontmatter(&md_path);
        assert_eq!(meta.get("video_id").map(String::as_str), Some("abc123"));
        assert_eq!(meta.get("timestamps").map(String::as_str), Some("true"));
        assert_eq!(meta.get("year").map(String::as_str), Some("2024"));

        // Regression: titles containing `---` must not prematurely terminate YAML frontmatter
        let dashed_md = build_md_content(
            "Part 1 --- Rust Tutorial",
            "https://www.youtube.com/watch?v=dash99",
            "2026-06-08",
            "Dev --- Channel",
            "dash99",
            "Body text here.",
            true,
            false,
        );
        let (dash_fm, dash_body) = split_md_frontmatter(&dashed_md);
        assert_eq!(
            dash_fm.get("title").map(String::as_str),
            Some("Part 1 --- Rust Tutorial")
        );
        assert_eq!(
            dash_fm.get("channel").map(String::as_str),
            Some("Dev --- Channel")
        );
        assert_eq!(dash_fm.get("video_id").map(String::as_str), Some("dash99"));
        assert_eq!(dash_fm.get("timestamps").map(String::as_str), Some("true"));
        assert!(dash_body.starts_with("# Part 1 --- Rust Tutorial"));
        assert!(dash_body.contains("Body text here."));

        // Frontmatter fast-read fallback when frontmatter itself exceeds 16 KiB
        let huge_title = "A".repeat(20_000);
        let huge_md_path = dir.path().join("002_huge.md");
        fs::write(
            &huge_md_path,
            build_md_content(
                &huge_title,
                "https://example.com/huge",
                "2026-06-09",
                "Channel",
                "huge1",
                "Short body",
                false,
                false,
            ),
        )
        .expect("write huge md");
        let huge_meta = parse_md_frontmatter(&huge_md_path);
        assert_eq!(huge_meta.get("video_id").map(String::as_str), Some("huge1"));
    }

    #[test]
    fn videos_csv_uses_lf_only_and_sanitizes_formulas() {
        let dir = tempdir().expect("tempdir");
        let csv_path = dir.path().join("videos.csv");
        write_videos_csv(
            &csv_path,
            &[
                MetadataVideoRow {
                    index: 1,
                    video_id: "=cmd".to_string(),
                    title: r#"=HYPERLINK("http://evil.example","click")"#.to_string(),
                    url: "https://www.youtube.com/watch?v=vid1".to_string(),
                    upload_date: "2026-01-01".to_string(),
                },
                MetadataVideoRow {
                    index: 2,
                    video_id: "vid2".to_string(),
                    title: "+title".to_string(),
                    url: "https://example.com".to_string(),
                    upload_date: "-neg".to_string(),
                },
            ],
        )
        .expect("write csv");

        let raw = fs::read(&csv_path).expect("read bytes");
        assert!(!raw.windows(2).any(|w| w == b"\r\n"));
        assert_eq!(raw.iter().filter(|&&b| b == b'\n').count(), 3);

        let text = String::from_utf8(raw).expect("utf8");
        assert!(!text.ends_with("\n\n"));
        assert!(text.contains(r#"1,'=cmd,"'=HYPERLINK(""http://evil.example"",""click"")",https://www.youtube.com/watch?v=vid1,2026-01-01"#));
        assert!(text.contains("2,vid2,'+title,https://example.com,'-neg"));
    }

    #[test]
    fn video_id_sanitization_and_duplicate_basename() {
        assert_eq!(sanitize_video_id_for_filename("abc/def"), "abc-def");
        assert_eq!(sanitize_video_id_for_filename("///"), "unknown");

        let mut used = HashSet::from(["001_same-title".to_string()]);
        let basename = make_basename(1, "Same Title", "abc/def", &mut used);
        assert_eq!(basename, "001_same-title_abc-def");
    }

    #[test]
    fn atomic_write_failure_preserves_existing_file_and_cleans_temp_files() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("out.txt");
        fs::write(&target, "original\n").expect("write original");

        let before: HashSet<String> = fs::read_dir(dir.path())
            .expect("readdir")
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();

        let err = atomic_write_text_with_replacer(&target, "updated\n", |_src, _dst| {
            Err(std::io::Error::other("simulated replace failure"))
        })
        .expect_err("replace failure must propagate");
        assert_eq!(err.code(), "IO_ERROR");

        let after: HashSet<String> = fs::read_dir(dir.path())
            .expect("readdir")
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        assert_eq!(after, before);
        assert_eq!(fs::read_to_string(&target).expect("read"), "original\n");
    }

    #[test]
    fn should_write_progress_interval_logic() {
        assert!(should_write_progress(1, 10, false, false));
        assert!(should_write_progress(10, 10, false, false));
        assert!(!should_write_progress(5, 10, false, false));
        assert!(should_write_progress(25, 10, true, false));
        assert!(should_write_progress(5, 10, false, true));
    }

    #[test]
    fn is_retryable_error_distinguishes_fatal_and_transient_errors() {
        assert!(!is_retryable_error(&AppError::Cancelled));
        assert!(!is_retryable_error(&AppError::CookieDbLocked {
            browser: "chrome".into(),
            detail: "locked".into()
        }));
        assert!(!is_retryable_error(&AppError::Validation("bad".into())));
        assert!(!is_retryable_error(&AppError::ToolMissing {
            tool: "yt-dlp".into(),
            detail: "missing".into()
        }));
        assert!(!is_retryable_error(&AppError::Internal("bug".into())));

        assert!(is_retryable_error(&AppError::Process("transient".into())));
        assert!(is_retryable_error(&AppError::Network("timeout".into())));
        assert!(is_retryable_error(&AppError::Io(std::io::Error::other(
            "temp io"
        ))));
    }
}
