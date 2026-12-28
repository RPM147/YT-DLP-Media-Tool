use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::error::{AppError, AppResult};
use crate::transcripts::io::{
    FRONTMATTER_FAST_READ_BYTES, frontmatter_and_body, markdown_parts, parse_md_frontmatter,
    read_file_head, relative_path_string, split_md_frontmatter,
};
use crate::transcripts::models::{
    TranscriptDirectorySearchHit, TranscriptDirectorySearchResult, TranscriptMergeExportRequest,
    TranscriptMergeExportResult, TranscriptPreviewFile, TranscriptPreviewResult,
    TranscriptSearchMatch,
};

pub const DEFAULT_PREVIEW_MAX_BYTES: usize = 5 * 1024 * 1024; // 5 MiB
pub const MAX_PREVIEW_MAX_BYTES: usize = 25 * 1024 * 1024; // 25 MiB
const MAX_WALK_DEPTH: usize = 4;
const MAX_MATCHES_PER_FILE_PREVIEW: usize = 200;
const MAX_MATCHES_PER_DIR_HIT: usize = 20;
const SNIPPET_RADIUS_CHARS: usize = 60;
const MAX_MATCH_CONTEXT_CHARS: usize = 256;

fn transcript_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("txt") {
        Some("txt")
    } else if ext.eq_ignore_ascii_case("md") {
        Some("md")
    } else {
        None
    }
}

fn parse_leading_index(stem: &str) -> Option<usize> {
    let (prefix, _rest) = stem.split_once('_')?;
    if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    prefix.parse::<usize>().ok()
}

fn detect_channel_slug(root_dir: &Path, relative_path: &str) -> Option<String> {
    let parts: Vec<&str> = relative_path.split('/').filter(|s| !s.is_empty()).collect();
    match parts.as_slice() {
        [channel, sub, _file]
            if sub.eq_ignore_ascii_case("md") || sub.eq_ignore_ascii_case("txt") =>
        {
            Some((*channel).to_string())
        }
        [sub, _file] if sub.eq_ignore_ascii_case("md") || sub.eq_ignore_ascii_case("txt") => {
            root_dir
                .file_name()
                .and_then(|n| n.to_str())
                .map(ToString::to_string)
        }
        [channel, _file] => Some((*channel).to_string()),
        _ => root_dir
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToString::to_string),
    }
}

fn display_path_string(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}");
        }
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            return stripped.to_string();
        }
    }
    raw.into_owned()
}

fn looks_timestamped(text: &str) -> bool {
    text.lines().take(5).any(|line| {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix('[') else {
            return false;
        };
        let Some((ts, _after)) = rest.split_once(']') else {
            return false;
        };
        let mut parts = ts.split(':');
        let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        let pair = |s: &str| s.len() == 2 && digits(s);
        parts
            .next()
            .is_some_and(|h| (2..=3).contains(&h.len()) && digits(h))
            && parts.next().is_some_and(pair)
            && parts.next().is_some_and(pair)
            && parts.next().is_none()
    })
}

fn trim_incomplete_trailing_utf8(buf: &mut Vec<u8>) {
    if buf.is_empty() {
        return;
    }
    // Walk back across up to 3 trailing continuation bytes (10xxxxxx) to locate the start
    // of the final UTF-8 codepoint in O(1), without rescanning the entire buffer.
    let mut start = buf.len() - 1;
    let floor = buf.len().saturating_sub(4);
    while start > floor && (buf[start] & 0b1100_0000) == 0b1000_0000 {
        start -= 1;
    }
    let lead = buf[start];
    let expected_len = if lead < 0x80 {
        1
    } else if (lead & 0b1110_0000) == 0b1100_0000 {
        2
    } else if (lead & 0b1111_0000) == 0b1110_0000 {
        3
    } else if (lead & 0b1111_1000) == 0b1111_0000 {
        4
    } else {
        // Standalone invalid byte/continuation at truncation boundary; leave for lossy decode.
        return;
    };
    if buf.len() - start < expected_len {
        buf.truncate(start);
    }
}

fn read_bounded(file: File, max_bytes: usize, buf: &mut Vec<u8>) -> std::io::Result<bool> {
    buf.clear();
    file.take(max_bytes as u64 + 1).read_to_end(buf)?;
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
        trim_incomplete_trailing_utf8(buf);
    }
    Ok(truncated)
}

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> AppResult<(String, bool, u64)> {
    let file = File::open(path)?;
    let size_bytes = file.metadata()?.len();
    let mut buf = Vec::with_capacity((size_bytes as usize).min(max_bytes + 1));
    let truncated = read_bounded(file, max_bytes, &mut buf)?;
    let content = String::from_utf8(buf)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned());
    Ok((content, truncated, size_bytes))
}

// The frontmatter parser normally reads a short prefix, but an unterminated
// header can trigger a full read before the merge loop checks the file size.
fn bounded_transcript_metadata(path: &Path, size: u64) -> BTreeMap<String, String> {
    if size > MAX_MERGED_EXPORT_BYTES as u64 {
        return read_file_head(path, &mut [0; FRONTMATTER_FAST_READ_BYTES])
            .map(|head| frontmatter_and_body(&String::from_utf8_lossy(head)).0)
            .unwrap_or_default();
    }
    parse_md_frontmatter(path)
}

fn build_file_entry(
    file_path: &Path,
    root_dir: &Path,
    format: &str,
    size_bytes: u64,
    preloaded_frontmatter: Option<&BTreeMap<String, String>>,
    preloaded_body: Option<&str>,
    enforce_sibling_in_root: bool,
) -> TranscriptPreviewFile {
    let relative_path = relative_path_string(file_path, root_dir);
    let file_name = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let basename = file_path
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let index = parse_leading_index(&basename);
    let channel_slug = detect_channel_slug(root_dir, &relative_path);

    let owned_meta;
    let meta: &BTreeMap<String, String> = if let Some(fm) = preloaded_frontmatter {
        fm
    } else if format == "md" {
        owned_meta = bounded_transcript_metadata(file_path, size_bytes);
        &owned_meta
    } else {
        // For `.txt`, check sibling `../md/<basename>.md` to enrich title/video_id when available
        // (staying strictly inside `root_dir` when containment is enforced).
        let sibling_md = file_path
            .parent()
            .and_then(|p| p.parent())
            .map(|channel_dir| channel_dir.join("md").join(format!("{basename}.md")))
            .filter(|p| {
                p.is_file()
                    && !fs::symlink_metadata(p)
                        .map(|m| m.file_type().is_symlink())
                        .unwrap_or(true)
                    && (!enforce_sibling_in_root
                        || (p.starts_with(root_dir)
                            && dunce::canonicalize(p).is_ok_and(|real| {
                                dunce::canonicalize(root_dir)
                                    .is_ok_and(|root| real.starts_with(root))
                            })))
            });
        owned_meta = sibling_md
            .as_deref()
            .and_then(|p| Some(bounded_transcript_metadata(p, p.metadata().ok()?.len())))
            .unwrap_or_default();
        &owned_meta
    };

    let video_id = meta.get("video_id").filter(|s| !s.is_empty()).cloned();
    let title = meta
        .get("title")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| basename.clone());
    let url = meta.get("url").filter(|s| !s.is_empty()).cloned();
    let upload_date = meta.get("upload_date").filter(|s| !s.is_empty()).cloned();
    let timestamps = meta.get("timestamps").map(String::as_str) == Some("true")
        || preloaded_body.is_some_and(looks_timestamped)
        || (preloaded_body.is_none()
            && format == "txt"
            && read_file_head(file_path, &mut [0; 512])
                .is_some_and(|head| looks_timestamped(&String::from_utf8_lossy(head))));

    TranscriptPreviewFile {
        path: display_path_string(file_path),
        relative_path,
        file_name,
        basename,
        format: format.to_string(),
        channel_slug,
        index,
        video_id,
        title,
        url,
        upload_date,
        timestamps,
        size_bytes,
    }
}

fn walk_transcript_files(
    current: &Path,
    depth: usize,
    visit: &mut impl FnMut(&Path, &'static str, u64),
) -> AppResult<()> {
    if depth > MAX_WALK_DEPTH {
        return Ok(());
    }
    let Ok(entries) = fs::read_dir(current) else {
        return Ok(());
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(sym_meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        #[cfg(windows)]
        if std::os::windows::fs::MetadataExt::file_attributes(&sym_meta) & 0x400 != 0 {
            // Directory junctions are reparse points too, but not necessarily symlinks.
            continue;
        }
        if sym_meta.file_type().is_symlink() {
            continue;
        }
        if sym_meta.is_dir() {
            walk_transcript_files(&path, depth + 1, visit)?;
        } else if sym_meta.is_file() {
            let Some(format) = transcript_extension(&path) else {
                continue;
            };
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name.eq_ignore_ascii_case("index.md") {
                continue;
            }
            visit(&path, format, sym_meta.len());
        }
    }
    Ok(())
}

fn validate_transcript_root(root_dir: &Path) -> AppResult<()> {
    if root_dir.as_os_str().is_empty() {
        return Err(AppError::Validation(
            "Transcript output directory path is required.".to_string(),
        ));
    }
    if !root_dir.is_dir() {
        return Err(AppError::Validation(format!(
            "Transcript directory not found: '{}'",
            root_dir.display()
        )));
    }

    Ok(())
}

/// Lists all `.txt` and `.md` transcript files under `root_dir` (recursively up to 4 levels),
/// sorted by channel, numeric video index, basename, and format.
pub fn list_transcript_files(root_dir: &Path) -> AppResult<Vec<TranscriptPreviewFile>> {
    validate_transcript_root(root_dir)?;
    let mut files = Vec::new();
    walk_transcript_files(root_dir, 0, &mut |path, format, size| {
        files.push(build_file_entry(
            path, root_dir, format, size, None, None, true,
        ));
    })?;

    files.sort_by(|a, b| {
        a.channel_slug
            .cmp(&b.channel_slug)
            .then_with(|| {
                a.index
                    .unwrap_or(usize::MAX)
                    .cmp(&b.index.unwrap_or(usize::MAX))
            })
            .then_with(|| a.basename.cmp(&b.basename))
            .then_with(|| a.format.cmp(&b.format))
    });
    Ok(files)
}

/// 1-to-1 Unicode/Turkish case-folding helper so char offsets align identically with the source line.
fn fold_char_1to1(ch: char) -> char {
    match ch {
        'İ' | 'I' | 'ı' => 'i',
        other => other.to_lowercase().next().unwrap_or(other),
    }
}

// Reuse original characters only for Unicode lines with a displayed hit.
fn search_hit(
    line: &str,
    line_number: usize,
    column_start: usize,
    mut column_end: usize,
    chars: &[char],
) -> TranscriptSearchMatch {
    // Even exact searches include dots attached to the last matched character.
    while chars.get(column_end) == Some(&'\u{0307}') {
        column_end += 1;
    }
    let len = if chars.is_empty() {
        line.len()
    } else {
        chars.len()
    };
    let start = column_start.saturating_sub(SNIPPET_RADIUS_CHARS);
    let end = (column_end + SNIPPET_RADIUS_CHARS)
        .min(len)
        .min(start + MAX_MATCH_CONTEXT_CHARS);
    let mut snippet = String::with_capacity(end - start + 6);
    if start > 0 {
        snippet.push_str("...");
    }
    if chars.is_empty() {
        snippet.push_str(&line[start..end]);
    } else {
        snippet.extend(&chars[start..end]);
    }
    if end < len {
        snippet.push_str("...");
    }
    TranscriptSearchMatch {
        line_number,
        column_start,
        column_end,
        line_text: if len > MAX_MATCH_CONTEXT_CHARS {
            snippet.clone()
        } else {
            line.to_owned()
        },
        snippet,
    }
}

/// Searches `text` line-by-line for `query` and returns `(matches_capped, total_match_count)`.
pub fn find_text_matches(
    text: &str,
    query: &str,
    case_sensitive: bool,
    max_matches: usize,
) -> (Vec<TranscriptSearchMatch>, usize) {
    let query = query.trim();
    if query.is_empty() {
        return (Vec::new(), 0);
    }

    let ascii_query = query.is_ascii();
    let mut folded_query = String::new();
    let mut folded = String::new();
    let mut indices = Vec::new();
    let mut chars = Vec::new();
    let mut matches = Vec::new();
    let mut total = 0;
    for (idx, line) in text.lines().enumerate() {
        if !case_sensitive && ascii_query && line.is_ascii() {
            let bytes = line.as_bytes();
            let mut pos = 0;
            while pos + query.len() <= bytes.len() {
                let end = pos + query.len();
                if bytes[pos..end].eq_ignore_ascii_case(query.as_bytes()) {
                    total += 1;
                    if matches.len() < max_matches {
                        matches.push(search_hit(line, idx + 1, pos, end, &[]));
                    }
                    pos = end;
                } else {
                    pos += 1;
                }
            }
            continue;
        }

        indices.clear();
        let (haystack, needle) = if case_sensitive {
            (line, query)
        } else {
            if folded_query.is_empty() {
                folded_query.extend(
                    query
                        .chars()
                        .filter(|&c| c != '\u{0307}')
                        .map(fold_char_1to1),
                );
                if folded_query.is_empty() {
                    return (matches, total);
                }
            }
            // Only removed combining dots can shift the character positions.
            let map_columns = matches.len() < max_matches && line.contains('\u{0307}');
            folded.clear();
            for (column, ch) in line.chars().enumerate() {
                if ch != '\u{0307}' {
                    folded.push(fold_char_1to1(ch));
                    if map_columns {
                        indices.push(column);
                    }
                }
            }
            (folded.as_str(), folded_query.as_str())
        };

        // Convert byte offsets incrementally only for retained, non-overlapping hits.
        let mut byte = 0;
        let mut column = 0;
        chars.clear();
        for (offset, _) in haystack.match_indices(needle) {
            total += 1;
            if matches.len() >= max_matches {
                continue;
            }
            if byte == 0 && !line.is_ascii() {
                chars.extend(line.chars());
            }
            let start = column + haystack[byte..offset].chars().count();
            byte = offset + needle.len();
            column = start + needle.chars().count();
            let (start, end) = if indices.is_empty() {
                (start, column)
            } else {
                (indices[start], indices[column - 1] + 1)
            };
            matches.push(search_hit(line, idx + 1, start, end, &chars));
        }
    }
    (matches, total)
}

/// Reads a single `.txt` or `.md` transcript file for in-app preview, optionally enforcing
/// containment inside `root_dir` and running an in-file search query.
pub fn read_transcript_preview(
    file_path: &Path,
    root_dir: Option<&Path>,
    query: Option<&str>,
    case_sensitive: bool,
    max_bytes: Option<usize>,
) -> AppResult<TranscriptPreviewResult> {
    if file_path.as_os_str().is_empty() {
        return Err(AppError::Validation(
            "Transcript file path is required.".to_string(),
        ));
    }

    if transcript_extension(file_path).is_none() {
        return Err(AppError::Validation(
            "Only .txt and .md transcript files can be previewed.".to_string(),
        ));
    }

    if !file_path.is_file() {
        return Err(AppError::Validation(format!(
            "Transcript file not found: '{}'",
            file_path.display()
        )));
    }

    let canonical_file = fs::canonicalize(file_path)?;
    // Re-verify extension on the canonical target so a `.txt` symlink to a non-transcript file
    // cannot bypass the extension allowlist.
    let Some(format) = transcript_extension(&canonical_file) else {
        return Err(AppError::Validation(
            "Only .txt and .md transcript files can be previewed.".to_string(),
        ));
    };

    let (effective_root, enforce_root): (PathBuf, bool) = if let Some(root) = root_dir {
        if !root.is_dir() {
            return Err(AppError::Validation(format!(
                "Transcript root directory not found: '{}'",
                root.display()
            )));
        }
        let canonical_root = fs::canonicalize(root)?;
        if !canonical_file.starts_with(&canonical_root) {
            return Err(AppError::Validation(
                "Transcript file path is outside the allowed output directory.".to_string(),
            ));
        }
        (canonical_root, true)
    } else {
        (
            canonical_file
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(".")),
            false,
        )
    };

    let limit = max_bytes
        .unwrap_or(DEFAULT_PREVIEW_MAX_BYTES)
        .clamp(1_024, MAX_PREVIEW_MAX_BYTES);
    let (content, truncated, size_bytes) = read_bounded_utf8(&canonical_file, limit)?;

    let (frontmatter, body) = if format == "md" {
        split_md_frontmatter(&content)
    } else {
        (BTreeMap::new(), content.clone())
    };

    // For `.txt`, pass `None` so `build_file_entry` enriches metadata from sibling `../md/<basename>.md`.
    let preloaded_fm = (format == "md").then_some(&frontmatter);
    let file = build_file_entry(
        &canonical_file,
        &effective_root,
        format,
        size_bytes,
        preloaded_fm,
        Some(&body),
        enforce_root,
    );

    let line_count = body.lines().count();
    let word_count = body.split_whitespace().count();

    let clean_query = query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(ToString::to_string);
    let (matches, total_matches) = match &clean_query {
        Some(q) => find_text_matches(&body, q, case_sensitive, MAX_MATCHES_PER_FILE_PREVIEW),
        None => (Vec::new(), 0),
    };

    Ok(TranscriptPreviewResult {
        file,
        content,
        body,
        frontmatter,
        line_count,
        word_count,
        truncated,
        query: clean_query,
        matches,
        total_matches,
    })
}

/// Searches across all `.txt`/`.md` transcript files under `root_dir` for `query`.
pub fn search_transcripts_in_dir(
    root_dir: &Path,
    query: &str,
    case_sensitive: bool,
    format_filter: Option<&str>,
    max_hits: Option<usize>,
) -> AppResult<TranscriptDirectorySearchResult> {
    let trimmed_query = query.trim();
    if trimmed_query.is_empty() {
        return Err(AppError::Validation(
            "Search query cannot be empty.".to_string(),
        ));
    }

    let normalized_filter: Option<&'static str> = match format_filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("all") => None,
        Some("txt") => Some("txt"),
        Some("md") => Some("md"),
        Some(other) => {
            return Err(AppError::Validation(format!(
                "Invalid format_filter '{other}' (expected 'txt', 'md', or 'all')."
            )));
        }
    };

    validate_transcript_root(root_dir)?;
    let mut files_scanned = 0;
    let hit_limit = max_hits.unwrap_or(200).clamp(1, 2_000);
    let mut hits: Vec<TranscriptDirectorySearchHit> = Vec::with_capacity(hit_limit);
    let mut total_matches = 0usize;

    let mut bytes = Vec::new();
    // Ranking depends only on count and relative path. Defer sibling metadata
    // and timestamp reads until a file actually qualifies for the result.
    walk_transcript_files(root_dir, 0, &mut |path, format, size| {
        if normalized_filter.is_some_and(|ext| format != ext) {
            return;
        }
        files_scanned += 1;
        if File::open(path)
            .and_then(|file| read_bounded(file, DEFAULT_PREVIEW_MAX_BYTES, &mut bytes))
            .is_err()
        {
            return;
        }
        let content = String::from_utf8_lossy(&bytes);
        let body = if format == "md" {
            markdown_parts(&content).1
        } else {
            &content
        };
        let (matches, count) =
            find_text_matches(body, trimmed_query, case_sensitive, MAX_MATCHES_PER_DIR_HIT);
        if count > 0 {
            total_matches += count;
            // Keep only the best results while still counting every file and match.
            let relative_path = relative_path_string(path, root_dir);
            let rank = hits.partition_point(|hit| {
                hit.match_count > count
                    || (hit.match_count == count && hit.file.relative_path < relative_path)
            });
            if rank >= hit_limit {
                return;
            }
            if hits.len() == hit_limit {
                hits.pop();
            }
            // Preserve listing semantics: inspect only the first 512 raw bytes for TXT,
            // and use the normal bounded metadata fallback for long Markdown headers.
            let head =
                (format == "txt").then(|| String::from_utf8_lossy(&bytes[..bytes.len().min(512)]));
            let fields = (format == "md" && bytes.len() <= FRONTMATTER_FAST_READ_BYTES)
                .then(|| frontmatter_and_body(&content).0);
            hits.insert(
                rank,
                TranscriptDirectorySearchHit {
                    file: build_file_entry(
                        path,
                        root_dir,
                        format,
                        size,
                        fields.as_ref(),
                        head.as_deref(),
                        true,
                    ),
                    match_count: count,
                    matches,
                },
            );
        }
    })?;

    Ok(TranscriptDirectorySearchResult {
        root_dir: root_dir.to_string_lossy().into_owned(),
        query: trimmed_query.to_string(),
        case_sensitive,
        files_scanned,
        total_matches,
        hits,
    })
}

pub const MAX_MERGED_EXPORT_BYTES: usize = 100 * 1024 * 1024;

pub fn strip_leading_timestamps(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    append_without_timestamps(&mut result, text);
    result
}

fn append_without_timestamps(result: &mut String, text: &str) {
    for line in text.split_inclusive('\n') {
        let prefix = line
            .trim_start_matches([' ', '\t'])
            .strip_prefix('[')
            .and_then(|rest| rest.split_once(']'));
        if let Some((stamp, body)) = prefix {
            let mut parts = stamp.rsplit(':');
            let two_digits =
                |part: &str| part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit());
            if parts.next().is_some_and(two_digits)
                && parts.next().is_some_and(two_digits)
                && parts.next().is_none_or(|h| {
                    (2..=3).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_digit())
                })
                && parts.next().is_none()
            {
                result.push_str(body.trim_start_matches([' ', '\t']));
                continue;
            }
        }
        result.push_str(line);
    }
}

pub fn estimate_token_count(words: usize, chars: usize) -> usize {
    (words as f64 * 1.3).ceil().max((chars as f64 / 4.0).ceil()) as usize
}

fn unsafe_export_path(path: &Path) -> bool {
    path.as_os_str().is_empty()
        || path.to_string_lossy().chars().any(char::is_control)
        || path.components().any(|part| match part {
            std::path::Component::Prefix(_) => !path.is_absolute(),
            std::path::Component::ParentDir => true,
            std::path::Component::Normal(name) => name.to_string_lossy().contains(':'),
            _ => false,
        })
        || path.to_string_lossy().split(['/', '\\']).any(|s| s == "..")
}

fn checked_transcript(path: &Path, root: &Path) -> AppResult<(PathBuf, &'static str, u64)> {
    let invalid = || {
        AppError::Validation(
            "Expected a regular .md or .txt transcript inside the selected folder".into(),
        )
    };
    if unsafe_export_path(path) || transcript_extension(path).is_none() {
        return Err(invalid());
    }
    let path = root.join(path);
    let meta = fs::symlink_metadata(&path).map_err(|_| invalid())?;
    if !meta.is_file() || meta.is_symlink() {
        return Err(invalid());
    }
    let real = dunce::canonicalize(path).map_err(|_| invalid())?;
    if !real.starts_with(root) {
        return Err(invalid());
    }
    let format = transcript_extension(&real).ok_or_else(invalid)?;
    Ok((real, format, meta.len()))
}

fn unique_transcripts(files: Vec<TranscriptPreviewFile>) -> Vec<TranscriptPreviewFile> {
    let channel =
        |f: &TranscriptPreviewFile| f.channel_slug.as_deref().unwrap_or_default().to_lowercase();
    // Side-by-side TXT files may lack the video ID available in the matching Markdown.
    let ids: BTreeMap<_, _> = files
        .iter()
        .filter_map(|file| {
            Some((
                (channel(file), file.basename.to_lowercase()),
                file.video_id.as_ref()?.to_lowercase(),
            ))
        })
        .collect();
    let mut seen = BTreeMap::new();
    let mut unique: Vec<TranscriptPreviewFile> = Vec::new();
    for file in files {
        let base = (channel(&file), file.basename.to_lowercase());
        let id = file
            .video_id
            .as_ref()
            .map(|s| s.to_lowercase())
            .or_else(|| ids.get(&base).cloned())
            .unwrap_or(base.1);
        match seen.entry((base.0, id)) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(unique.len());
                unique.push(file);
            }
            std::collections::btree_map::Entry::Occupied(slot) => {
                let previous: &mut TranscriptPreviewFile = &mut unique[*slot.get()];
                if previous.format == "txt" && file.format == "md" {
                    *previous = file;
                }
            }
        }
    }
    unique.sort_by_cached_key(|file| {
        (
            file.channel_slug.clone(),
            file.index.unwrap_or(usize::MAX),
            file.title.to_lowercase(),
        )
    });
    unique
}

pub fn export_merged_transcripts(
    request: &TranscriptMergeExportRequest,
) -> AppResult<TranscriptMergeExportResult> {
    use super::io::md_heading_text;
    let output = Path::new(&request.output_path);
    if unsafe_export_path(output)
        || transcript_extension(output) != Some("md")
        || fs::symlink_metadata(output).is_ok_and(|m| !m.is_file() || m.is_symlink())
    {
        return Err(AppError::Validation(
            "Choose a valid Markdown output file".into(),
        ));
    }
    let root = dunce::canonicalize(&request.root_dir)
        .ok()
        .filter(|p| p.is_dir() && !request.root_dir.trim().is_empty())
        .ok_or_else(|| AppError::Validation("Select a transcript folder".into()))?;
    let target = dunce::canonicalize(output).ok();
    let files = if let Some(paths) = &request.file_paths {
        let mut files = Vec::with_capacity(paths.len());
        for path in paths {
            let (real, format, size) = checked_transcript(Path::new(path), &root)?;
            if target.as_ref() == Some(&real) {
                return Err(AppError::Validation(
                    "Cannot overwrite a selected transcript".into(),
                ));
            }
            files.push(build_file_entry(
                &real, &root, format, size, None, None, true,
            ));
        }
        files
    } else {
        let filter = request
            .channel_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut files = list_transcript_files(&root)?;
        files.retain(|f| {
            filter.is_none_or(|slug| {
                f.channel_slug
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(slug))
            }) && target
                .as_ref()
                .is_none_or(|out| dunce::canonicalize(&f.path).as_ref().ok() != Some(out))
        });
        files
    };
    let count = files.len();
    let files = unique_transcripts(files);
    let Some(first) = files.first() else {
        return Err(AppError::Validation("No matching transcripts".into()));
    };
    let name = first
        .channel_slug
        .as_deref()
        .filter(|_| files.iter().all(|f| f.channel_slug == first.channel_slug))
        .or_else(|| root.file_name()?.to_str())
        .unwrap_or("Transcripts");
    let too_large = || AppError::Validation("Merged export exceeds 100 MiB".into());
    let mut contents = String::from("## Contents\n\n");
    let mut sections = String::new();
    let mut stripped = String::new();
    let (mut total_words, mut chars) = (0, 0);
    for (i, file) in files.iter().enumerate() {
        let (path, format, size) = checked_transcript(Path::new(&file.path), &root)?;
        if size > MAX_MERGED_EXPORT_BYTES as u64 {
            return Err(too_large());
        }
        let mut raw = String::new();
        File::open(path)?
            .take(MAX_MERGED_EXPORT_BYTES as u64 + 1)
            .read_to_string(&mut raw)?;
        if raw.len() > MAX_MERGED_EXPORT_BYTES {
            return Err(too_large());
        }
        let (meta, body) = if format == "md" {
            frontmatter_and_body(&raw)
        } else {
            (BTreeMap::new(), raw.as_str())
        };
        let title = md_heading_text(&file.title);
        let mut body = body.trim_start_matches('\u{feff}').trim();
        if format == "md"
            && body.lines().next().and_then(|line| line.strip_prefix("# ")) == Some(&title)
        {
            body = body.split_once('\n').map_or("", |(_, rest)| rest.trim());
        }
        if request.strip_timestamps && body.contains('[') {
            stripped.clear();
            append_without_timestamps(&mut stripped, body);
            body = stripped.trim();
        }
        total_words += body.split_whitespace().count();
        chars += body.chars().count();
        let number = i + 1;
        contents.push_str(&format!("{number}. {title}\n"));
        sections.push_str(&format!("\n## {number}. {title}\n\n"));
        for (label, value) in [
            (
                "Channel",
                meta.get("channel").or(file.channel_slug.as_ref()),
            ),
            ("URL", file.url.as_ref()),
            ("Date", file.upload_date.as_ref()),
        ] {
            if let Some(value) = value.filter(|v| !v.trim().is_empty()) {
                sections.push_str(&format!("- {label}: {}\n", md_heading_text(value)));
            }
        }
        if contents.len() + sections.len() + body.len() + 7 > MAX_MERGED_EXPORT_BYTES {
            return Err(too_large());
        }
        sections.push('\n');
        sections.push_str(body);
        sections.push_str("\n\n---\n");
    }
    let estimated_tokens = estimate_token_count(total_words, chars);
    let video_count = files.len();
    let mut markdown = format!(
        "# {}\n\n- Videos: {video_count}\n- Words: {total_words}\n- Estimated tokens: {estimated_tokens}\n- Exported: {}\n\n",
        md_heading_text(name),
        chrono::Utc::now().to_rfc3339()
    );
    if markdown.len() + contents.len() + sections.len() > MAX_MERGED_EXPORT_BYTES {
        return Err(too_large());
    }
    markdown.reserve(contents.len() + sections.len());
    markdown.push_str(&contents);
    markdown.push_str(&sections);
    crate::storage::atomic_write_bytes(output, markdown.as_bytes())?;
    Ok(TranscriptMergeExportResult {
        path: display_path_string(output),
        video_count,
        total_words,
        estimated_tokens,
        skipped_duplicates: count - video_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcripts::io::{build_md_content, build_txt_content};
    use tempfile::tempdir;

    fn merge_request(root: &Path) -> TranscriptMergeExportRequest {
        TranscriptMergeExportRequest {
            root_dir: root.display().to_string(),
            output_path: root.join("combined.md").display().to_string(),
            channel_slug: None,
            file_paths: None,
            strip_timestamps: true,
        }
    }

    #[test]
    fn merge_prefers_markdown_filters_sorts_and_counts_only_bodies() {
        let dir = tempdir().unwrap();
        seed_archive(dir.path());
        fs::write(dir.path().join("other.txt"), "Other channel").unwrap();
        let mut request = merge_request(dir.path());
        request.channel_slug = Some("DEMO-CHANNEL".into());
        let result = export_merged_transcripts(&request).unwrap();
        assert_eq!(
            (
                result.video_count,
                result.skipped_duplicates,
                result.total_words
            ),
            (2, 1, 13)
        );
        let md = fs::read_to_string(&result.path).unwrap();
        assert!(md.starts_with("# demo-channel\n\n- Videos: 2\n- Words: 13"));
        assert!(md.contains("## Contents\n\n1. İstanbul Rust Giriş\n2. Second Episode"));
        assert!(md.contains("## 1. İstanbul Rust Giriş\n\n- Channel: Demo Channel\n- URL: https://www.youtube.com/watch?v=vid1\n- Date: 2026-06-01"));
        assert!(!md.contains("video_id:") && !md.contains("[00:") && !md.contains("Other channel"));
        assert_eq!(result.estimated_tokens,estimate_token_count(13,"İstanbul'da Rust programlama öğreniyoruz.\nRust bellek güvenliği harika.Hello world from episode two.".chars().count()));
        request.channel_slug = Some("unknown".into());
        assert!(matches!(
            export_merged_transcripts(&request),
            Err(AppError::Validation(_))
        ));
        request.file_paths = Some(vec![
            "demo-channel/txt/001_intro.txt".into(),
            "demo-channel/md/001_intro.md".into(),
        ]);
        request.strip_timestamps = false;
        let selected = export_merged_transcripts(&request).unwrap();
        assert_eq!((selected.video_count, selected.skipped_duplicates), (1, 1));
        assert!(
            fs::read_to_string(selected.path)
                .unwrap()
                .contains("[00:00:01]")
        );
        request.file_paths = None;
        request.channel_slug = None;
        assert_eq!(export_merged_transcripts(&request).unwrap().video_count, 3);
    }

    #[test]
    fn timestamp_prefixes_and_token_estimates() {
        assert_eq!(
            strip_leading_timestamps(
                "[01:23] Hi\r\n [123:00:42] there\n[01:02:03]ok\n[1:2] keep [11:22]"
            ),
            "Hi\r\nthere\nok\n[1:2] keep [11:22]"
        );
        assert_eq!(estimate_token_count(0, 0), 0);
        assert_eq!(estimate_token_count(3, 8), 4);
        assert_eq!(estimate_token_count(2, 17), 5);
    }

    #[test]
    fn merge_rejects_unsafe_paths_links_and_oversize_without_overwriting() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir(&root).unwrap();
        let outside = dir.path().join("outside.md");
        fs::write(&outside, "private").unwrap();
        let original = root.join("source.md");
        fs::write(&original, "keep").unwrap();
        let mut request = merge_request(&root);
        for bad in [
            "",
            "a.json",
            "file:stream.md",
            "a:stream.md",
            "../report.md",
            r"..\report.md",
            "a\n.md",
        ] {
            request.output_path = bad.into();
            assert!(matches!(
                export_merged_transcripts(&request),
                Err(AppError::Validation(_))
            ));
        }
        request.output_path = original.display().to_string();
        for bad in [
            "source.md",
            "../outside.md",
            outside.to_str().unwrap(),
            "source.md:stream.txt",
            "bad.exe",
        ] {
            request.file_paths = Some(vec![bad.into()]);
            assert!(matches!(
                export_merged_transcripts(&request),
                Err(AppError::Validation(_))
            ));
        }
        let link = root.join("alias.md");
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(&outside, &link);
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &link);
        if let Err(err) = linked {
            #[cfg(windows)]
            assert!(
                err.raw_os_error() == Some(1314)
                    || err.kind() == std::io::ErrorKind::PermissionDenied
            );
            #[cfg(unix)]
            panic!("Could not create test symlink: {err}");
            #[cfg(windows)]
            eprintln!("Symlink creation unavailable: {err}");
        } else {
            request.file_paths = Some(vec![link.display().to_string()]);
            assert!(matches!(
                export_merged_transcripts(&request),
                Err(AppError::Validation(_))
            ));
        }
        File::create(root.join("huge.txt"))
            .unwrap()
            .set_len(MAX_MERGED_EXPORT_BYTES as u64 + 1)
            .unwrap();
        request.file_paths = Some(vec!["huge.txt".into()]);
        assert!(matches!(
            export_merged_transcripts(&request),
            Err(AppError::Validation(_))
        ));
        assert_eq!(fs::read_to_string(original).unwrap(), "keep");
    }

    fn seed_archive(root: &Path) {
        let ch = root.join("demo-channel");
        fs::create_dir_all(ch.join("md")).expect("mkdir md");
        fs::create_dir_all(ch.join("txt")).expect("mkdir txt");

        fs::write(
            ch.join("index.md"),
            "# Demo Channel - Transcript Index\n\n| # | Title |\n",
        )
        .expect("write index");

        fs::write(
            ch.join("md").join("001_intro.md"),
            build_md_content(
                "İstanbul Rust Giriş",
                "https://www.youtube.com/watch?v=vid1",
                "2026-06-01",
                "Demo Channel",
                "vid1",
                "[00:00:01] İstanbul'da Rust programlama öğreniyoruz.\n[00:00:05] Rust bellek güvenliği harika.",
                true,
                false,
            ),
        )
        .expect("write md 1");

        fs::write(
            ch.join("txt").join("001_intro.txt"),
            build_txt_content(
                "[00:00:01] İstanbul'da Rust programlama öğreniyoruz.\n[00:00:05] Rust bellek güvenliği harika.",
            ),
        )
        .expect("write txt 1");

        fs::write(
            ch.join("md").join("002_second.md"),
            build_md_content(
                "Second Episode",
                "https://www.youtube.com/watch?v=vid2",
                "2026-06-02",
                "Demo Channel",
                "vid2",
                "Hello world from episode two.",
                false,
                false,
            ),
        )
        .expect("write md 2");
    }

    #[test]
    fn search_paths_preserve_original_columns_context_and_capped_totals() {
        let line = "😃İI\u{307}\u{307}ıi";
        let text = format!("AIIIi\r\n{line}\nI\u{307}iİı");
        for query in ["ii", " İı ", "I\u{307}i"] {
            let (hits, total) = find_text_matches(&text, query, false, 10);
            assert_eq!(total, 6);
            let expected = [
                (1, 1, 3),
                (1, 3, 5),
                (2, 1, 5),
                (2, 5, 7),
                (3, 0, 3),
                (3, 3, 5),
            ];
            for (hit, (number, start, end)) in hits.iter().zip(expected) {
                assert_eq!(
                    (hit.line_number, hit.column_start, hit.column_end),
                    (number, start, end)
                );
                assert_eq!(hit.snippet, text.lines().nth(number - 1).unwrap());
                assert_eq!(hit.line_text, hit.snippet);
            }
            for cap in 0..=total {
                assert_eq!(
                    find_text_matches(&text, query, false, cap),
                    (hits[..cap].to_vec(), total)
                );
            }
        }
        assert_eq!(find_text_matches(&text, "\u{307}", false, 3).1, 0);
        let (hits, total) = find_text_matches("🌍İ\u{307}xİİ", "İ", true, 2);
        assert_eq!(total, 3);
        assert_eq!((hits[0].column_start, hits[0].column_end), (1, 3));
        assert_eq!((hits[1].column_start, hits[1].column_end), (4, 5));
        let text = format!("{}AaA{}", "a".repeat(75), "x".repeat(300));
        let (hits, total) = find_text_matches(&text, "AaA", true, 1);
        assert_eq!(total, 1);
        assert_eq!(
            hits[0].snippet,
            format!("...{}AaA{}...", "a".repeat(60), "x".repeat(60))
        );
        assert_eq!(hits[0].line_text, hits[0].snippet);
    }

    #[test]
    fn directory_skips_metadata_only_hits_and_preserves_listing_fields() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("a.md"),
            "\u{feff}---\r\ntitle: needle\r\n---\r\nbody",
        )
        .unwrap();
        fs::write(root.join("b.txt"), "[123:45:00] needle").unwrap();
        fs::write(root.join("c.md"), "---\ntitle: Title\n---\nneedle").unwrap();
        let listed = list_transcript_files(root).unwrap();
        let all = search_transcripts_in_dir(root, "needle", false, None, None).unwrap();
        assert_eq!((all.files_scanned, all.total_matches), (3, 2));
        assert_eq!(all.hits[0].file, listed[1]);
        assert_eq!(all.hits[1].file, listed[2]);
        assert!(all.hits[0].file.timestamps);
        let md = search_transcripts_in_dir(root, "needle", true, Some("md"), None).unwrap();
        assert_eq!(
            (
                md.files_scanned,
                md.total_matches,
                md.hits[0].matches[0].line_number
            ),
            (2, 1, 1)
        );
    }

    #[test]
    fn directory_reuses_bytes_without_leaking_tail_or_widening_timestamp_probe() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("a.txt"),
            format!("{}İ\n[00:00:01] needle", "x".repeat(511)),
        )
        .unwrap();
        fs::write(root.join("b.txt"), b"needle\xff").unwrap();
        fs::write(
            root.join("c.md"),
            format!(
                "---\ntitle: late\nextra: {}\n---\nneedle",
                "x".repeat(17000)
            ),
        )
        .unwrap();
        let result = search_transcripts_in_dir(root, "needle", false, None, None).unwrap();
        assert_eq!(result.total_matches, 3);
        assert!(!result.hits[0].file.timestamps);
        assert_eq!(result.hits[1].matches[0].snippet, "needle\u{fffd}");
        assert_eq!(result.hits[2].file.title, "late");
    }

    #[test]
    fn long_line_matches_keep_offsets_without_copying_the_entire_line() {
        let text = format!("{}{}", "x".repeat(100_000), "İzmir ".repeat(300));
        let (matches, count) = find_text_matches(&text, "izmir", false, 200);
        assert_eq!((matches.len(), count), (200, 300));
        assert_eq!(matches[0].column_start, 100_000);
        assert_eq!(matches[199].column_end, 101_199);
        assert!(
            matches
                .iter()
                .all(|m| m.line_text.len() < 512 && m.snippet.contains("İzmir"))
        );
    }

    #[test]
    fn directory_limit_preserves_total_and_ranks_late_hits_and_ties() {
        let dir = tempfile::tempdir().unwrap();
        for (name, n) in [("a", 1), ("b", 2), ("c", 2), ("d", 3), ("e", 1)] {
            fs::write(dir.path().join(format!("{name}.txt")), "hit ".repeat(n)).unwrap();
        }
        let result = search_transcripts_in_dir(dir.path(), "hit", true, None, Some(2)).unwrap();
        assert_eq!((result.files_scanned, result.total_matches), (5, 9));
        assert_eq!(result.hits.len(), 2);
        assert_eq!(result.hits[0].file.basename, "d");
        assert_eq!(result.hits[1].file.basename, "b");
    }

    #[test]
    fn list_read_and_search_transcripts_with_turkish_unicode_folding() {
        let dir = tempdir().expect("tempdir");
        seed_archive(dir.path());

        let listed = list_transcript_files(dir.path()).expect("list files");
        assert_eq!(listed.len(), 3); // index.md excluded
        assert!(listed.iter().all(|f| f.file_name != "index.md"));
        assert_eq!(listed[0].index, Some(1));
        assert_eq!(listed[0].title, "İstanbul Rust Giriş");
        assert_eq!(listed[0].video_id.as_deref(), Some("vid1"));
        assert_eq!(listed[0].channel_slug.as_deref(), Some("demo-channel"));

        // Sibling .md enriches .txt title & video_id in BOTH list and read_transcript_preview
        let txt_entry = listed.iter().find(|f| f.format == "txt").expect("txt");
        assert_eq!(txt_entry.title, "İstanbul Rust Giriş");
        assert_eq!(txt_entry.video_id.as_deref(), Some("vid1"));

        let txt_preview = read_transcript_preview(
            Path::new(&txt_entry.path),
            Some(dir.path()),
            Some("istanbul"),
            false,
            None,
        )
        .expect("preview txt");
        assert_eq!(txt_preview.file.title, "İstanbul Rust Giriş");
        assert_eq!(txt_preview.file.video_id.as_deref(), Some("vid1"));
        assert_eq!(
            txt_preview.file.url.as_deref(),
            Some("https://www.youtube.com/watch?v=vid1")
        );
        assert!(txt_preview.file.timestamps);
        assert!(!txt_preview.file.path.starts_with(r"\\?\"));
        assert_eq!(txt_preview.total_matches, 1);

        // Preview .md with Turkish case-insensitive search ("istanbul" matches "İstanbul")
        let md_path = dir
            .path()
            .join("demo-channel")
            .join("md")
            .join("001_intro.md");
        let preview =
            read_transcript_preview(&md_path, Some(dir.path()), Some("istanbul"), false, None)
                .expect("preview md");
        assert!(!preview.truncated);
        assert_eq!(
            preview.frontmatter.get("video_id").map(String::as_str),
            Some("vid1")
        );
        assert!(preview.file.timestamps);
        assert_eq!(preview.total_matches, 2); // Heading + transcript line
        assert!(preview.matches[1].snippet.contains("İstanbul"));

        // Case-sensitive search does NOT match lowercase "istanbul"
        let cs_preview =
            read_transcript_preview(&md_path, Some(dir.path()), Some("istanbul"), true, None)
                .expect("cs preview");
        assert_eq!(cs_preview.total_matches, 0);

        // Directory search with format filter
        let dir_search = search_transcripts_in_dir(dir.path(), "rust", false, Some("md"), None)
            .expect("dir search");
        assert_eq!(dir_search.files_scanned, 2);
        assert_eq!(dir_search.hits.len(), 1);
        assert_eq!(dir_search.hits[0].file.basename, "001_intro");
        assert_eq!(dir_search.hits[0].match_count, 3); // Heading + 2 lines
    }

    #[test]
    fn preview_handles_standalone_txt_timestamps_non_ascii_names_and_utf8_truncation() {
        let dir = tempdir().expect("tempdir");

        // Standalone .txt-only timestamped file with non-ASCII name reports timestamps=true
        let txt_only_dir = dir.path().join("txt-only-ch").join("txt");
        fs::create_dir_all(&txt_only_dir).expect("mkdir txt-only");
        fs::write(
            txt_only_dir.join("001_şarkı.txt"),
            "[00:00:01] Türkçe içerik\n",
        )
        .expect("write non-ascii txt");
        let listed = list_transcript_files(dir.path()).expect("list");
        let non_ascii = listed
            .iter()
            .find(|f| f.file_name == "001_şarkı.txt")
            .expect("non-ascii entry");
        assert!(non_ascii.timestamps);
        assert!(!looks_timestamped("[ab:cd:ef] not a timestamp"));

        // Truncation preserves valid trailing ASCII even when an earlier byte is non-UTF-8,
        // and trims incomplete multibyte chars at the exact truncation boundary.
        let mixed_path = dir.path().join("003_mixed.txt");
        let mut raw = vec![0xFFu8, b' '];
        raw.extend(std::iter::repeat_n(b'a', 1_021));
        raw.extend_from_slice("ş".as_bytes()); // bytes 1023..1025; cut at 1024 splits 'ş'
        raw.extend_from_slice(b"tail");
        fs::write(&mixed_path, raw).expect("write mixed");
        let mixed_prev =
            read_transcript_preview(&mixed_path, Some(dir.path()), None, false, Some(1_024))
                .expect("preview mixed");
        assert!(mixed_prev.truncated);
        assert!(mixed_prev.content.ends_with("aaa"));
        assert!(!mixed_prev.content.ends_with('\u{FFFD}'));

        // Truncated .md cut mid-frontmatter handles gracefully without panicking
        let huge_fm_md = dir.path().join("004_huge_fm.md");
        fs::write(
            &huge_fm_md,
            format!(
                "---\ntitle: \"{}\"\nvideo_id: \"v4\"\n---\n\nBody\n",
                "x".repeat(2_000)
            ),
        )
        .expect("write huge fm");
        let trunc_md =
            read_transcript_preview(&huge_fm_md, Some(dir.path()), None, false, Some(1_024))
                .expect("preview truncated fm");
        assert!(trunc_md.truncated);
        assert!(trunc_md.frontmatter.is_empty());

        // Symlink inside root pointing to a non-transcript file must be rejected by canonical extension check
        let secret_db = dir.path().join("app.db");
        fs::write(&secret_db, "sqlite-secret").expect("write db");
        let link_txt = dir.path().join("005_link.txt");
        #[cfg(windows)]
        let link_res = std::os::windows::fs::symlink_file(&secret_db, &link_txt);
        #[cfg(unix)]
        let link_res = std::os::unix::fs::symlink(&secret_db, &link_txt);
        if link_res.is_ok() {
            let err = read_transcript_preview(&link_txt, Some(dir.path()), None, false, None)
                .expect_err("symlink to non-transcript extension must be rejected");
            assert_eq!(err.code(), "VALIDATION_ERROR");
        }
    }

    #[test]
    fn preview_enforces_extension_allowlist_root_containment_and_truncation() {
        let dir = tempdir().expect("tempdir");
        let other = tempdir().expect("other dir");

        let allowed_txt = dir.path().join("001_big.txt");
        fs::write(&allowed_txt, "abcdefghij".repeat(300)).expect("write big");
        let outside_txt = other.path().join("secret.txt");
        fs::write(&outside_txt, "secret").expect("write outside");
        let bad_ext = dir.path().join("evil.exe");
        fs::write(&bad_ext, "MZ").expect("write exe");

        // Extension allowlist
        let ext_err = read_transcript_preview(&bad_ext, Some(dir.path()), None, false, None)
            .expect_err("non-transcript extension must fail");
        assert_eq!(ext_err.code(), "VALIDATION_ERROR");

        // Root containment (path traversal protection)
        let trav_err = read_transcript_preview(&outside_txt, Some(dir.path()), None, false, None)
            .expect_err("outside root must fail");
        assert_eq!(trav_err.code(), "VALIDATION_ERROR");

        // Truncation limit
        let truncated =
            read_transcript_preview(&allowed_txt, Some(dir.path()), None, false, Some(1_024))
                .expect("truncated preview");
        assert!(truncated.truncated);
        assert_eq!(truncated.content.len(), 1_024);

        // Empty query rejected in dir search
        let empty_q = search_transcripts_in_dir(dir.path(), "   ", false, None, None)
            .expect_err("empty query must fail");
        assert_eq!(empty_q.code(), "VALIDATION_ERROR");
    }
}
