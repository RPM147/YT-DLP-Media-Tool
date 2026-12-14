use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ytdlp::args::validate_media_url;

pub(super) const EXPORT_HEADER: &str = "# RPM's Media Tool queue export";

/// Maximum `.txt` batch file size (10 MiB) to guard against accidentally dropping huge files.
pub const MAX_BATCH_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// Result of extracting media URLs from raw text, `.txt` files, or drag-and-drop payloads.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct BatchExtractResult {
    pub urls: Vec<String>,
    pub duplicate_count: usize,
    pub skipped_count: usize,
    #[serde(default)]
    pub source_files: Vec<String>,
}

/// Extracts and validates unique `http://` / `https://` media URLs from arbitrary text
/// (newlines, whitespace, markdown links, quoted/parenthesized/comma-separated lists).
/// Lines starting with `#` are treated as comments and ignored.
pub fn extract_urls_from_text(text: &str) -> BatchExtractResult {
    let mut seen = HashSet::new();
    let mut result = BatchExtractResult::default();
    extract_text_into(text, &mut seen, &mut result);
    result
}

/// Reads a UTF-8 text file (`.txt`, BOM-safe) and extracts all valid unique media URLs.
pub fn extract_urls_from_file(path: &Path) -> AppResult<BatchExtractResult> {
    let raw = read_batch_text_file(path)?;
    let mut result = extract_urls_from_text(&raw);
    result
        .source_files
        .push(path.to_string_lossy().into_owned());
    Ok(result)
}

/// Extracts valid unique media URLs from drag-and-drop payloads containing a mix of
/// local `.txt` file paths, direct `http(s)://` URLs, and optional dropped text.
/// Non-`.txt` local files are ignored safely and counted in `skipped_count`.
pub fn extract_urls_from_drop(
    paths: &[String],
    text: Option<&str>,
) -> AppResult<BatchExtractResult> {
    let mut seen = HashSet::new();
    let mut result = BatchExtractResult::default();

    for raw_entry in paths {
        let trimmed = raw_entry.trim();
        if trimmed.is_empty() {
            continue;
        }

        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            extract_text_into(trimmed, &mut seen, &mut result);
            continue;
        }

        let path = Path::new(trimmed);
        let is_txt = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"));

        if !is_txt {
            result.skipped_count += 1;
            continue;
        }

        let content = read_batch_text_file(path)?;
        result.source_files.push(trimmed.to_string());
        extract_text_into(&content, &mut seen, &mut result);
    }

    if let Some(raw_text) = text {
        extract_text_into(raw_text, &mut seen, &mut result);
    }

    Ok(result)
}

fn read_batch_text_file(path: &Path) -> AppResult<String> {
    if !path.exists() {
        return Err(AppError::Validation(format!(
            "Batch file not found: '{}'",
            path.display()
        )));
    }
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Err(AppError::Validation(format!(
            "Batch path is not a regular file: '{}'",
            path.display()
        )));
    }
    if meta.len() > MAX_BATCH_FILE_BYTES {
        return Err(AppError::Validation(format!(
            "Batch file exceeds maximum size of {} bytes: '{}'",
            MAX_BATCH_FILE_BYTES,
            path.display()
        )));
    }

    let bytes = fs::read(path)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| {
        AppError::Validation(format!(
            "Batch file is not valid UTF-8 text: '{}'",
            path.display()
        ))
    })?;
    Ok(text.to_string())
}

fn record_url(url: String, seen: &mut HashSet<String>, result: &mut BatchExtractResult) {
    if seen.insert(url.clone()) {
        result.urls.push(url);
    } else {
        result.duplicate_count += 1;
    }
}

fn extract_text_into(text: &str, seen: &mut HashSet<String>, result: &mut BatchExtractResult) {
    let cleaned_text = text.trim_start_matches('\u{feff}');
    let is_export = cleaned_text.lines().next() == Some(EXPORT_HEADER);
    for line in cleaned_text.lines() {
        let trimmed_line = line.trim();
        if trimmed_line.is_empty() || trimmed_line.starts_with('#') {
            continue;
        }

        // Exports contain one exact URL per line. Punctuation can be part of the URL.
        if is_export && let Ok(url) = validate_media_url(trimmed_line) {
            record_url(url, seen, result);
            continue;
        }

        let mut found_in_line = false;
        for token in trimmed_line.split_whitespace() {
            for candidate in split_glued_url_candidates(token) {
                if let Some(normalized) = clean_url_candidate(candidate) {
                    found_in_line = true;
                    match validate_media_url(&normalized) {
                        Ok(valid) => record_url(valid, seen, result),
                        Err(_) => {
                            result.skipped_count += 1;
                        }
                    }
                }
            }
        }

        if !found_in_line {
            result.skipped_count += 1;
        }
    }
}

/// Splits delimiter-glued URLs such as `https://a.com,https://b.com` or
/// `https://a.com;https://b.com` without breaking URLs that embed another URL
/// inside a query parameter (e.g. `https://a.com/go?u=https://b.com`).
fn split_glued_url_candidates(token: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let bytes = token.as_bytes();

    for idx in 0..bytes.len() {
        if matches!(bytes[idx], b',' | b';' | b'|') {
            let after = &token[idx + 1..];
            if starts_with_http_scheme_ignoring_wrappers(after) {
                parts.push(&token[start..idx]);
                start = idx + 1;
            }
        }
    }
    parts.push(&token[start..]);
    parts
}

fn starts_with_http_scheme_ignoring_wrappers(s: &str) -> bool {
    let trimmed = s.trim_start_matches(['(', '[', '{', '<', '"', '\'', '`']);
    let lower = trimmed.as_bytes();
    lower
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"https://"))
        || lower
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"http://"))
}

/// Finds an `http://` or `https://` URL inside a token (supporting markdown `[label](url)`,
/// angle brackets `<url>`, quotes `"url"`, etc.) and strips trailing punctuation while
/// keeping balanced parentheses/brackets intact.
fn clean_url_candidate(token: &str) -> Option<String> {
    // Handle markdown `[label](https://...)` explicitly so URL-like labels such as
    // `[https://a.example](https://b.example)` extract the actual link target cleanly.
    if let Some(md_idx) = token.find("](") {
        let after_md = &token[md_idx + 2..];
        if starts_with_http_scheme_ignoring_wrappers(after_md) {
            return clean_url_candidate(&token[md_idx + 1..]);
        }
    }

    let lower = token.to_ascii_lowercase();
    let start_idx = match (lower.find("https://"), lower.find("http://")) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };

    // Guard against schemes like `foohttps://...` or `javascript:https://...`.
    let opening_wrapper = if start_idx > 0 {
        let prev = token[..start_idx].chars().next_back()?;
        if !matches!(prev, '(' | '[' | '{' | '<' | '"' | '\'' | '`') {
            return None;
        }
        Some(prev)
    } else {
        None
    };

    let mut slice = &token[start_idx..];

    // If wrapped in an explicit quote or angle bracket, terminate at its matching close.
    let closing_delim = match opening_wrapper {
        Some('<') => Some('>'),
        Some('"') => Some('"'),
        Some('\'') => Some('\''),
        Some('`') => Some('`'),
        _ => None,
    };
    if let Some(delim) = closing_delim
        && let Some(end_idx) = slice.find(delim)
    {
        slice = &slice[..end_idx];
    }

    loop {
        let before = slice;
        slice = slice.trim_end_matches(['"', '\'', '`', '>', ',', ';', '.', '!', '?']);

        if slice.ends_with(')') {
            let opens = slice.matches('(').count();
            let closes = slice.matches(')').count();
            if closes > opens {
                slice = &slice[..slice.len() - 1];
            }
        }
        if slice.ends_with(']') {
            let opens = slice.matches('[').count();
            let closes = slice.matches(']').count();
            if closes > opens {
                slice = &slice[..slice.len() - 1];
            }
        }
        if slice.ends_with('}') {
            let opens = slice.matches('{').count();
            let closes = slice.matches('}').count();
            if closes > opens {
                slice = &slice[..slice.len() - 1];
            }
        }

        if slice.len() == before.len() {
            break;
        }
    }

    if slice.is_empty() {
        None
    } else {
        Some(slice.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn extracts_deduplicates_and_cleans_text_markdown_and_glued_urls() {
        let input = "\u{feff}\
# Commented out URL https://example.com/ignored\n\
https://www.youtube.com/watch?v=abc123\n\
Check [this video](https://youtu.be/xyz789), and <https://vimeo.com/12345>.\n\
https://a.example/1,https://b.example/2;https://www.youtube.com/watch?v=abc123\n\
https://en.wikipedia.org/wiki/Rust_(programming_language)\n\
https://example.com/watch?v=1&next=https://other.example/2\n\
--exec calc.exe\n\
ftp://example.com/video.mp4\n\
javascript:https://evil.example/x\n\
https://\n";

        let res = extract_urls_from_text(input);
        assert_eq!(
            res.urls,
            vec![
                "https://www.youtube.com/watch?v=abc123",
                "https://youtu.be/xyz789",
                "https://vimeo.com/12345",
                "https://a.example/1",
                "https://b.example/2",
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
                "https://example.com/watch?v=1&next=https://other.example/2",
            ]
        );
        assert_eq!(res.duplicate_count, 1);
        assert_eq!(res.skipped_count, 4);
    }

    #[test]
    fn reads_txt_batch_file_and_rejects_missing_or_binary_files() {
        let dir = tempdir().expect("tempdir");
        let txt_path = dir.path().join("batch.txt");
        fs::write(
            &txt_path,
            "\u{feff}# My list\r\nhttps://example.com/v1\r\nhttps://example.com/v2\r\nhttps://example.com/v1\r\n",
        )
        .expect("write txt");

        let res = extract_urls_from_file(&txt_path).expect("extract file");
        assert_eq!(
            res.urls,
            vec!["https://example.com/v1", "https://example.com/v2"]
        );
        assert_eq!(res.duplicate_count, 1);
        assert_eq!(res.source_files.len(), 1);

        let missing_err =
            extract_urls_from_file(&dir.path().join("missing.txt")).expect_err("missing");
        assert_eq!(missing_err.code(), "VALIDATION_ERROR");

        let bin_path = dir.path().join("binary.txt");
        fs::write(&bin_path, [0xFF, 0xFE, 0x00, 0x99]).expect("write binary");
        let utf8_err = extract_urls_from_file(&bin_path).expect_err("non-utf8");
        assert_eq!(utf8_err.code(), "VALIDATION_ERROR");
    }

    #[test]
    fn drag_and_drop_combines_txt_files_direct_urls_and_text_ignoring_non_txt() {
        let dir = tempdir().expect("tempdir");
        let txt_path = dir.path().join("links.TXT");
        let mp4_path = dir.path().join("movie.mp4");
        fs::write(
            &txt_path,
            "https://example.com/from-file\nhttps://example.com/shared\n",
        )
        .expect("write txt");
        fs::write(&mp4_path, b"not-a-text-file").expect("write mp4");

        let paths = vec![
            txt_path.to_string_lossy().into_owned(),
            mp4_path.to_string_lossy().into_owned(),
            "https://example.com/direct".to_string(),
        ];
        let res = extract_urls_from_drop(
            &paths,
            Some("https://example.com/shared https://example.com/from-text"),
        )
        .expect("extract drop");

        assert_eq!(
            res.urls,
            vec![
                "https://example.com/from-file",
                "https://example.com/shared",
                "https://example.com/direct",
                "https://example.com/from-text",
            ]
        );
        assert_eq!(res.duplicate_count, 1);
        assert_eq!(res.skipped_count, 1); // movie.mp4 skipped
        assert_eq!(res.source_files.len(), 1);
    }

    #[test]
    fn preserves_url_fragments_while_skipping_comment_lines() {
        let res = extract_urls_from_text(
            "# https://example.com/comment\nhttps://example.com/video#t=42\n",
        );
        assert_eq!(res.urls, vec!["https://example.com/video#t=42"]);
        assert_eq!(res.skipped_count, 0);
    }

    #[test]
    fn extracts_markdown_url_labels_and_quoted_or_angle_bracketed_urls_cleanly() {
        let input = "\
[https://youtu.be/label](https://youtu.be/target_(hd)).\n\
[https://youtu.be/same](https://youtu.be/same)\n\
\"https://example.com/quoted\"trailing\n\
<https://example.com/angle>note\n";
        let res = extract_urls_from_text(input);
        assert_eq!(
            res.urls,
            vec![
                "https://youtu.be/target_(hd)",
                "https://youtu.be/same",
                "https://example.com/quoted",
                "https://example.com/angle",
            ]
        );
        assert_eq!(res.skipped_count, 0);
    }
}
