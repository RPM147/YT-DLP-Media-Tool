use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::error::{AppError, AppResult};
use crate::transcripts::io::{parse_md_frontmatter, relative_path_string, split_md_frontmatter};
use crate::transcripts::models::{
    TranscriptDirectorySearchHit, TranscriptDirectorySearchResult, TranscriptPreviewFile,
    TranscriptPreviewResult, TranscriptSearchMatch,
};

pub const DEFAULT_PREVIEW_MAX_BYTES: usize = 5 * 1024 * 1024; // 5 MiB
pub const MAX_PREVIEW_MAX_BYTES: usize = 25 * 1024 * 1024; // 25 MiB
const MAX_WALK_DEPTH: usize = 4;
const MAX_MATCHES_PER_FILE_PREVIEW: usize = 200;
const MAX_MATCHES_PER_DIR_HIT: usize = 20;
const SNIPPET_RADIUS_CHARS: usize = 60;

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

fn looks_timestamped(text: &str) -> bool {
    text.lines().take(5).any(|line| {
        let trimmed = line.trim();
        trimmed.len() >= 10
            && trimmed.starts_with('[')
            && trimmed.as_bytes().get(9) == Some(&b']')
            && trimmed.as_bytes().get(3) == Some(&b':')
            && trimmed.as_bytes().get(6) == Some(&b':')
    })
}

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> AppResult<(String, bool, u64)> {
    let meta = fs::metadata(path)?;
    let size_bytes = meta.len();
    let file = File::open(path)?;
    let mut buf = Vec::with_capacity((size_bytes as usize).min(max_bytes + 1));
    file.take((max_bytes as u64) + 1).read_to_end(&mut buf)?;

    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
        // Trim trailing incomplete UTF-8 sequence if sliced mid-character.
        while !buf.is_empty() && std::str::from_utf8(&buf).is_err() {
            let last_byte = *buf.last().expect("non-empty");
            buf.pop();
            // Stop once we popped the leading byte of the broken multibyte sequence.
            if (last_byte & 0b1100_0000) != 0b1000_0000 {
                break;
            }
        }
    }

    let content = String::from_utf8_lossy(&buf).into_owned();
    Ok((content, truncated, size_bytes))
}

fn build_file_entry(
    file_path: &Path,
    root_dir: &Path,
    format: &str,
    size_bytes: u64,
    preloaded_frontmatter: Option<&BTreeMap<String, String>>,
    preloaded_body: Option<&str>,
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
        owned_meta = parse_md_frontmatter(file_path);
        &owned_meta
    } else {
        // For `.txt`, check sibling `../md/<basename>.md` to enrich title/video_id when available.
        let sibling_md = file_path
            .parent()
            .and_then(|p| p.parent())
            .map(|channel_dir| channel_dir.join("md").join(format!("{basename}.md")))
            .filter(|p| p.is_file());
        owned_meta = sibling_md
            .as_deref()
            .map(parse_md_frontmatter)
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
        || preloaded_body.is_some_and(looks_timestamped);

    TranscriptPreviewFile {
        path: file_path.to_string_lossy().into_owned(),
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
    root: &Path,
    depth: usize,
    out: &mut Vec<TranscriptPreviewFile>,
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
        if sym_meta.file_type().is_symlink() {
            continue;
        }
        if sym_meta.is_dir() {
            walk_transcript_files(&path, root, depth + 1, out)?;
        } else if sym_meta.is_file() {
            let Some(format) = transcript_extension(&path) else {
                continue;
            };
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name.eq_ignore_ascii_case("index.md") {
                continue;
            }
            out.push(build_file_entry(
                &path,
                root,
                format,
                sym_meta.len(),
                None,
                None,
            ));
        }
    }
    Ok(())
}

/// Lists all `.txt` and `.md` transcript files under `root_dir` (recursively up to 4 levels),
/// sorted by channel, numeric video index, basename, and format.
pub fn list_transcript_files(root_dir: &Path) -> AppResult<Vec<TranscriptPreviewFile>> {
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

    let mut files = Vec::new();
    walk_transcript_files(root_dir, root_dir, 0, &mut files)?;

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

fn make_snippet(chars: &[char], col_start: usize, col_end: usize) -> String {
    let start = col_start.saturating_sub(SNIPPET_RADIUS_CHARS);
    let end = (col_end + SNIPPET_RADIUS_CHARS).min(chars.len());
    let mut snippet = String::new();
    if start > 0 {
        snippet.push_str("...");
    }
    for &ch in &chars[start..end] {
        snippet.push(ch);
    }
    if end < chars.len() {
        snippet.push_str("...");
    }
    snippet
}

/// Searches `text` line-by-line for `query` and returns `(matches_capped, total_match_count)`.
pub fn find_text_matches(
    text: &str,
    query: &str,
    case_sensitive: bool,
    max_matches: usize,
) -> (Vec<TranscriptSearchMatch>, usize) {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return (Vec::new(), 0);
    }

    let needle_chars: Vec<char> = if case_sensitive {
        trimmed.chars().collect()
    } else {
        trimmed
            .chars()
            .filter(|&c| c != '\u{0307}')
            .map(fold_char_1to1)
            .collect()
    };
    if needle_chars.is_empty() {
        return (Vec::new(), 0);
    }

    let mut matches = Vec::new();
    let mut total_matches = 0usize;

    for (line_idx, line_text) in text.lines().enumerate() {
        let orig_chars: Vec<char> = line_text.chars().collect();
        if orig_chars.len() < needle_chars.len() {
            continue;
        }

        // Build folded char array plus mapping back to original char index (skipping combining dot above).
        let (haystack, orig_indices): (Vec<char>, Vec<usize>) = if case_sensitive {
            let indices = (0..orig_chars.len()).collect();
            (orig_chars.clone(), indices)
        } else {
            let mut h = Vec::with_capacity(orig_chars.len());
            let mut idx_map = Vec::with_capacity(orig_chars.len());
            for (idx, &ch) in orig_chars.iter().enumerate() {
                if ch == '\u{0307}' {
                    continue;
                }
                h.push(fold_char_1to1(ch));
                idx_map.push(idx);
            }
            (h, idx_map)
        };

        if haystack.len() < needle_chars.len() {
            continue;
        }

        let mut pos = 0usize;
        while pos + needle_chars.len() <= haystack.len() {
            if haystack[pos..pos + needle_chars.len()] == needle_chars[..] {
                total_matches += 1;
                if matches.len() < max_matches {
                    let col_start = orig_indices[pos];
                    let last_orig = orig_indices[pos + needle_chars.len() - 1];
                    let mut col_end = last_orig + 1;
                    // Include trailing combining dot if attached to final matched char.
                    while col_end < orig_chars.len() && orig_chars[col_end] == '\u{0307}' {
                        col_end += 1;
                    }
                    let snippet = make_snippet(&orig_chars, col_start, col_end);
                    matches.push(TranscriptSearchMatch {
                        line_number: line_idx + 1,
                        column_start: col_start,
                        column_end: col_end,
                        line_text: line_text.to_string(),
                        snippet,
                    });
                }
                pos += needle_chars.len();
            } else {
                pos += 1;
            }
        }
    }

    (matches, total_matches)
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

    let Some(format) = transcript_extension(file_path) else {
        return Err(AppError::Validation(
            "Only .txt and .md transcript files can be previewed.".to_string(),
        ));
    };

    if !file_path.is_file() {
        return Err(AppError::Validation(format!(
            "Transcript file not found: '{}'",
            file_path.display()
        )));
    }

    let canonical_file = fs::canonicalize(file_path)?;
    let effective_root: PathBuf = if let Some(root) = root_dir {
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
        canonical_root
    } else {
        canonical_file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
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

    let file = build_file_entry(
        &canonical_file,
        &effective_root,
        format,
        size_bytes,
        Some(&frontmatter),
        Some(&body),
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

    let files = list_transcript_files(root_dir)?;
    let filtered: Vec<TranscriptPreviewFile> = files
        .into_iter()
        .filter(|f| normalized_filter.is_none_or(|ext| f.format == ext))
        .collect();

    let files_scanned = filtered.len();
    let mut hits = Vec::new();
    let mut total_matches = 0usize;

    for file in filtered {
        let path = Path::new(&file.path);
        let Ok((content, _, _)) = read_bounded_utf8(path, DEFAULT_PREVIEW_MAX_BYTES) else {
            continue;
        };
        let body = if file.format == "md" {
            split_md_frontmatter(&content).1
        } else {
            content
        };
        let (matches, count) = find_text_matches(
            &body,
            trimmed_query,
            case_sensitive,
            MAX_MATCHES_PER_DIR_HIT,
        );
        if count > 0 {
            total_matches += count;
            hits.push(TranscriptDirectorySearchHit {
                file,
                match_count: count,
                matches,
            });
        }
    }

    hits.sort_by(|a, b| {
        b.match_count
            .cmp(&a.match_count)
            .then_with(|| a.file.relative_path.cmp(&b.file.relative_path))
    });

    let hit_limit = max_hits.unwrap_or(200).clamp(1, 2_000);
    hits.truncate(hit_limit);

    Ok(TranscriptDirectorySearchResult {
        root_dir: root_dir.to_string_lossy().into_owned(),
        query: trimmed_query.to_string(),
        case_sensitive,
        files_scanned,
        total_matches,
        hits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcripts::io::{build_md_content, build_txt_content};
    use tempfile::tempdir;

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
            ),
        )
        .expect("write md 2");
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

        // Sibling .md enriches .txt title & video_id
        let txt_entry = listed.iter().find(|f| f.format == "txt").expect("txt");
        assert_eq!(txt_entry.title, "İstanbul Rust Giriş");
        assert_eq!(txt_entry.video_id.as_deref(), Some("vid1"));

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
