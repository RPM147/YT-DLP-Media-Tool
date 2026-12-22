use serde_json::Value;

use crate::ytdlp::args::{PRINT_DONE_PREFIX, PROGRESS_DL_PREFIX, PROGRESS_PP_PREFIX};
use crate::ytdlp::models::PostProcessStage;

/// Parsed download progress values from a single `yt-dlp` output line.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgressSnapshot {
    pub structured: bool,
    pub status: String,
    pub percent: f64,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bytes_per_sec: Option<f64>,
    pub speed_text: String,
    pub eta_seconds: Option<u64>,
    pub eta_text: String,
    pub fragment_index: Option<u64>,
    pub fragment_count: Option<u64>,
    pub filename: Option<String>,
}

/// Parsed post-processing phase update (ffmpeg merge, audio extraction, metadata/thumbnail embed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostProcessSnapshot {
    pub structured: bool,
    pub stage: PostProcessStage,
    pub postprocessor: Option<String>,
    pub message: String,
    pub filepath: Option<String>,
}

/// Parsed completion record emitted by `--print after_move:RPM_DONE:...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionRecord {
    pub title: Option<String>,
    pub ext: Option<String>,
    pub webpage_url: Option<String>,
    pub original_url: Option<String>,
    pub filepath: Option<String>,
    pub filesize: Option<u64>,
    pub filesize_approx: Option<u64>,
}

/// Classification of one stdout/stderr line emitted by `yt-dlp`.
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedOutputLine {
    Progress(ProgressSnapshot),
    PostProcess(PostProcessSnapshot),
    CompletedItem(CompletionRecord),
    SubtitleFile(String),
    Destination(String),
    ExistingFile(String),
    ArchiveSkipped(String),
    Other,
}

/// Removes ANSI CSI escape sequences (e.g. `\x1b[0;32m`) from terminal output.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            let _ = chars.next(); // consume '['
            for seq_ch in chars.by_ref() {
                if ('@'..='~').contains(&seq_ch) {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }

    out
}

/// Parses one line of `yt-dlp` output into a structured progress/postprocess/completion event.
pub fn parse_ytdlp_line(raw_line: &str) -> ParsedOutputLine {
    let cleaned = strip_ansi(raw_line);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return ParsedOutputLine::Other;
    }

    if let Some(rest) = trimmed.strip_prefix(PROGRESS_DL_PREFIX)
        && let Some(snapshot) = parse_structured_download_progress(rest)
    {
        return ParsedOutputLine::Progress(snapshot);
    }

    if let Some(rest) = trimmed.strip_prefix(PROGRESS_PP_PREFIX)
        && let Some(snapshot) = parse_structured_postprocess(rest)
    {
        return ParsedOutputLine::PostProcess(snapshot);
    }

    if let Some(rest) = trimmed.strip_prefix(PRINT_DONE_PREFIX)
        && let Some(record) = parse_completion_record(rest)
    {
        return ParsedOutputLine::CompletedItem(record);
    }

    if let Some(path) = trimmed
        .strip_prefix("[info] Writing video subtitles to:")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ParsedOutputLine::SubtitleFile(path.to_owned());
    }

    if let Some(snapshot) = parse_fallback_postprocess(trimmed) {
        return ParsedOutputLine::PostProcess(snapshot);
    }

    if let Some(dest) = parse_destination_line(trimmed) {
        return dest;
    }

    if trimmed
        .to_ascii_lowercase()
        .contains("has already been recorded in the archive")
    {
        return ParsedOutputLine::ArchiveSkipped(trimmed.to_owned());
    }

    if let Some(snapshot) = parse_fallback_download_progress(trimmed) {
        return ParsedOutputLine::Progress(snapshot);
    }

    ParsedOutputLine::Other
}

fn is_na_token(raw: &str) -> bool {
    let t = raw.trim();
    t.is_empty()
        || t.eq_ignore_ascii_case("na")
        || t.eq_ignore_ascii_case("n/a")
        || t.eq_ignore_ascii_case("none")
        || t.eq_ignore_ascii_case("null")
        || t.eq_ignore_ascii_case("unknown")
}

fn is_unknown_metric_token(raw: &str) -> bool {
    let t = raw.trim();
    is_na_token(t)
        || t == "--:--"
        || t.eq_ignore_ascii_case("unknown b/s")
        || t.eq_ignore_ascii_case("unknown speed")
        || t.eq_ignore_ascii_case("unknown eta")
        || t.eq_ignore_ascii_case("n/a b/s")
}

fn parse_opt_u64(raw: &str) -> Option<u64> {
    let t = raw.trim();
    if is_na_token(t) {
        return None;
    }
    if let Ok(v) = t.parse::<u64>() {
        return Some(v);
    }
    t.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.round() as u64)
}

fn parse_opt_f64(raw: &str) -> Option<f64> {
    let t = raw.trim();
    if is_na_token(t) {
        return None;
    }
    t.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0)
}

fn parse_percent_str(raw: &str) -> Option<f64> {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    cleaned
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 100.0))
}

/// Parses human-readable byte sizes such as `"12.34MiB"`, `"~512KiB"`, `"1.5MB"`, `"800B"`.
pub fn parse_size_bytes(raw: &str) -> Option<f64> {
    let t = raw.trim().trim_start_matches('~').trim();
    if is_na_token(t) {
        return None;
    }

    let split_idx = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    let num_part = &t[..split_idx];
    let unit_part = t[split_idx..].trim();

    let value: f64 = num_part
        .parse()
        .ok()
        .filter(|v: &f64| v.is_finite() && *v >= 0.0)?;
    let unit_lower = unit_part.to_ascii_lowercase();
    let multiplier = match unit_lower.as_str() {
        "" | "b" => 1.0,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "kb" | "k" => 1000.0,
        "mb" | "m" => 1_000_000.0,
        "gb" | "g" => 1_000_000_000.0,
        "tb" | "t" => 1_000_000_000_000.0,
        _ => return None,
    };

    Some(value * multiplier)
}

/// Parses human-readable transfer speeds such as `"2.50MiB/s"` or `"512.0KB/s"` into bytes/sec.
pub fn parse_speed_bytes_per_sec(raw: &str) -> Option<f64> {
    let t = raw.trim();
    if is_na_token(t) {
        return None;
    }
    let without_suffix = t.strip_suffix("/s").or_else(|| t.strip_suffix("/S"))?;
    parse_size_bytes(without_suffix)
}

/// Parses `"MM:SS"` or `"HH:MM:SS"` ETA strings into seconds.
pub fn parse_eta_seconds(raw: &str) -> Option<u64> {
    let t = raw.trim();
    if is_na_token(t) {
        return None;
    }
    let mut parts = t.rsplit(':');
    let seconds = parts.next()?.parse::<u64>().ok()?;
    let minutes = parts.next()?.parse::<u64>().ok()?;
    let hours = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    parts.next().is_none().then(|| {
        hours
            .saturating_mul(3600)
            .saturating_add(minutes.saturating_mul(60))
            .saturating_add(seconds)
    })
}

pub fn format_speed(bytes_per_sec: f64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    if !bytes_per_sec.is_finite() || bytes_per_sec <= 0.0 {
        "0 B/s".to_string()
    } else if bytes_per_sec >= GIB {
        format!("{:.2} GiB/s", bytes_per_sec / GIB)
    } else if bytes_per_sec >= MIB {
        format!("{:.2} MiB/s", bytes_per_sec / MIB)
    } else if bytes_per_sec >= KIB {
        format!("{:.2} KiB/s", bytes_per_sec / KIB)
    } else {
        format!("{:.0} B/s", bytes_per_sec)
    }
}

pub fn format_eta(seconds: u64) -> String {
    let hrs = seconds / 3600;
    let mins = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hrs > 0 {
        format!("{hrs:02}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

fn parse_structured_download_progress(rest: &str) -> Option<ProgressSnapshot> {
    // 12 fields after `RPM_DL|`; filename is last so '|' inside titles/filenames stays intact.
    let mut fields = rest.splitn(12, '|');
    let status = fields.next()?.trim().to_ascii_lowercase();
    let downloaded_bytes = parse_opt_u64(fields.next()?).unwrap_or(0);
    let total = fields.next()?;
    let estimate = fields.next()?;
    let total_bytes = parse_opt_u64(total).or_else(|| parse_opt_u64(estimate));
    let raw_percent = fields.next()?.trim();
    let raw_speed = fields.next()?;
    let raw_speed_str = fields.next()?.trim();
    let raw_eta = fields.next()?;
    let raw_eta_str = fields.next()?.trim();
    let fragment_index = parse_opt_u64(fields.next()?);
    let fragment_count = parse_opt_u64(fields.next()?);
    let path = fields.next()?.trim();
    let filename = (!is_na_token(path)).then(|| path.to_owned());

    let is_finished = status == "finished";

    let percent = if is_finished {
        100.0
    } else if let Some(total) = total_bytes
        && total > 0
    {
        ((downloaded_bytes as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
    } else {
        parse_percent_str(raw_percent).unwrap_or(0.0)
    };

    let speed_bytes_per_sec = if is_finished {
        None
    } else {
        parse_opt_f64(raw_speed).or_else(|| parse_speed_bytes_per_sec(raw_speed_str))
    };

    let speed_text = if is_finished {
        "Done".to_string()
    } else if !is_unknown_metric_token(raw_speed_str) {
        raw_speed_str.to_string()
    } else if let Some(bps) = speed_bytes_per_sec {
        format_speed(bps)
    } else {
        "0 B/s".to_string()
    };

    let eta_seconds = if is_finished {
        Some(0)
    } else {
        parse_opt_u64(raw_eta).or_else(|| parse_eta_seconds(raw_eta_str))
    };

    let eta_text = if is_finished {
        "00:00".to_string()
    } else if !is_unknown_metric_token(raw_eta_str) {
        raw_eta_str.to_string()
    } else if let Some(secs) = eta_seconds {
        format_eta(secs)
    } else {
        "--:--".to_string()
    };

    Some(ProgressSnapshot {
        structured: true,
        status,
        percent,
        downloaded_bytes,
        total_bytes,
        speed_bytes_per_sec,
        speed_text,
        eta_seconds,
        eta_text,
        fragment_index,
        fragment_count,
        filename,
    })
}

fn classify_postprocessor_stage(status: &str, postprocessor: &str) -> PostProcessStage {
    if status.eq_ignore_ascii_case("finished") {
        return PostProcessStage::Finished;
    }

    let lower = postprocessor.to_ascii_lowercase();
    if lower.contains("merger") || lower.contains("remux") || lower.contains("videoconvertor") {
        PostProcessStage::Merging
    } else if lower.contains("extractaudio") || lower.contains("audio") {
        PostProcessStage::ConvertingAudio
    } else if lower.contains("metadata") {
        PostProcessStage::EmbeddingMetadata
    } else if lower.contains("thumbnail") {
        PostProcessStage::EmbeddingThumbnail
    } else {
        PostProcessStage::PostProcessing
    }
}

fn parse_structured_postprocess(rest: &str) -> Option<PostProcessSnapshot> {
    // 3 fields after `RPM_PP|`; filepath is last so '|' inside paths stays intact.
    let mut fields = rest.splitn(3, '|');
    let status = fields.next()?.trim();
    let pp_raw = fields.next()?.trim();
    let filepath = fields
        .next()
        .map(str::trim)
        .filter(|s| !is_na_token(s))
        .map(ToString::to_string);

    let postprocessor = if is_na_token(pp_raw) {
        None
    } else {
        Some(pp_raw.to_string())
    };

    let stage = classify_postprocessor_stage(status, pp_raw);
    let message = match (&postprocessor, status.to_ascii_lowercase().as_str()) {
        (Some(pp), "finished") => format!("{pp} finished"),
        (Some(pp), st) if !st.is_empty() => format!("{pp}: {st}"),
        (Some(pp), _) => pp.clone(),
        (None, st) if !st.is_empty() => format!("Post-processing: {st}"),
        _ => "Post-processing".to_string(),
    };

    Some(PostProcessSnapshot {
        structured: true,
        stage,
        postprocessor,
        message,
        filepath,
    })
}

fn parse_completion_record(raw_json: &str) -> Option<CompletionRecord> {
    let trimmed = raw_json.trim();
    let value: Value = serde_json::from_str(trimmed).ok()?;
    let obj = value.as_object()?;

    // In JSON emitted by `%(.{...})j`, absent fields are omitted or `null`, never plain-text
    // `"NA"` placeholders; preserve legitimate video titles such as `"Unknown"` or `"None"`.
    let read_str = |key: &str| -> Option<String> {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let read_u64 = |key: &str| -> Option<u64> {
        obj.get(key).and_then(|v| {
            if v.is_boolean() {
                return None;
            }
            v.as_u64().or_else(|| {
                v.as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .map(|n| n.round() as u64)
            })
        })
    };

    Some(CompletionRecord {
        title: read_str("title"),
        ext: read_str("ext"),
        webpage_url: read_str("webpage_url"),
        original_url: read_str("original_url"),
        filepath: read_str("filepath"),
        filesize: read_u64("filesize"),
        filesize_approx: read_u64("filesize_approx"),
    })
}

fn parse_fallback_postprocess(trimmed: &str) -> Option<PostProcessSnapshot> {
    if let Some(rest) = trimmed.strip_prefix("[Merger]") {
        let filepath = extract_quoted_path(rest);
        return Some(PostProcessSnapshot {
            structured: false,
            stage: PostProcessStage::Merging,
            postprocessor: Some("Merger".to_string()),
            message: trimmed.to_string(),
            filepath,
        });
    }
    if let Some(rest) = trimmed.strip_prefix("[VideoRemuxer]") {
        let filepath = extract_quoted_path(rest);
        return Some(PostProcessSnapshot {
            structured: false,
            stage: PostProcessStage::Merging,
            postprocessor: Some("VideoRemuxer".to_string()),
            message: trimmed.to_string(),
            filepath,
        });
    }
    if let Some(rest) = trimmed.strip_prefix("[ExtractAudio]") {
        let filepath = rest
            .trim()
            .strip_prefix("Destination:")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        return Some(PostProcessSnapshot {
            structured: false,
            stage: PostProcessStage::ConvertingAudio,
            postprocessor: Some("ExtractAudio".to_string()),
            message: trimmed.to_string(),
            filepath,
        });
    }
    if trimmed.starts_with("[Metadata]") {
        return Some(PostProcessSnapshot {
            structured: false,
            stage: PostProcessStage::EmbeddingMetadata,
            postprocessor: Some("Metadata".to_string()),
            message: trimmed.to_string(),
            filepath: None,
        });
    }
    if trimmed.starts_with("[EmbedThumbnail]") {
        return Some(PostProcessSnapshot {
            structured: false,
            stage: PostProcessStage::EmbeddingThumbnail,
            postprocessor: Some("EmbedThumbnail".to_string()),
            message: trimmed.to_string(),
            filepath: None,
        });
    }
    if trimmed.starts_with("[Fixup") || trimmed.starts_with("[ModifyChapters]") {
        let tag = trimmed
            .trim_start_matches('[')
            .split(']')
            .next()
            .unwrap_or("PostProcess")
            .to_string();
        return Some(PostProcessSnapshot {
            structured: false,
            stage: PostProcessStage::PostProcessing,
            postprocessor: Some(tag),
            message: trimmed.to_string(),
            filepath: None,
        });
    }

    None
}

fn extract_quoted_path(text: &str) -> Option<String> {
    let start = text.find('"')?;
    let tail = &text[start + 1..];
    let end = tail.rfind('"')?;
    let inner = tail[..end].trim();
    if inner.is_empty() {
        None
    } else {
        Some(inner.to_string())
    }
}

fn parse_destination_line(trimmed: &str) -> Option<ParsedOutputLine> {
    let rest = trimmed.strip_prefix("[download]")?.trim();
    if let Some(path) = rest.strip_prefix("Destination:") {
        let p = path.trim();
        if !p.is_empty() {
            return Some(ParsedOutputLine::Destination(p.to_string()));
        }
    }
    if let Some(path) = rest.strip_suffix(" has already been downloaded") {
        let p = path.trim();
        if !p.is_empty() {
            return Some(ParsedOutputLine::ExistingFile(p.to_string()));
        }
    }
    None
}

/// Fallback parser for default `yt-dlp` progress lines such as:
/// `[download]  45.2% of ~ 12.34MiB at  2.50MiB/s ETA 00:04 (frag 3/10)`
fn parse_fallback_download_progress(trimmed: &str) -> Option<ProgressSnapshot> {
    let rest = trimmed.strip_prefix("[download]")?.trim();
    let mut tokens = rest.split_whitespace();
    let pct_token = tokens.next()?;
    if !pct_token.ends_with('%') {
        return None;
    }
    let percent = parse_percent_str(pct_token)?;

    let mut total_bytes: Option<u64> = None;
    let mut speed_bytes_per_sec: Option<f64> = None;
    let mut speed_text = "0 B/s".to_string();
    let mut eta_seconds: Option<u64> = None;
    let mut eta_text = "--:--".to_string();
    let mut fragment_index: Option<u64> = None;
    let mut fragment_count: Option<u64> = None;

    while let Some(token) = tokens.next() {
        match token {
            "of" => {
                // Accept both "~12.50MiB" and "~ 12.50MiB".
                let mut size = tokens.next();
                if size == Some("~") {
                    size = tokens.next();
                }
                if let Some(bytes) = size.and_then(parse_size_bytes) {
                    total_bytes = Some(bytes.round() as u64);
                }
            }
            "at" => {
                if let Some(tok) = tokens.next()
                    && let Some(bps) = parse_speed_bytes_per_sec(tok)
                {
                    speed_bytes_per_sec = Some(bps);
                    speed_text = tok.to_string();
                }
            }
            "ETA" => {
                if let Some(tok) = tokens.next()
                    && let Some(secs) = parse_eta_seconds(tok)
                {
                    eta_seconds = Some(secs);
                    eta_text = tok.to_string();
                }
            }
            "(frag" => {
                if let Some(tok) = tokens.next()
                    && let Some((a, b)) = tok.trim_end_matches(')').split_once('/')
                {
                    fragment_index = a.parse::<u64>().ok();
                    fragment_count = b.parse::<u64>().ok();
                }
            }
            _ => {}
        }
    }

    let downloaded_bytes = total_bytes
        .map(|total| ((total as f64) * (percent / 100.0)).round() as u64)
        .unwrap_or(0);

    let is_finished = (percent - 100.0).abs() < f64::EPSILON && rest.contains(" in ");
    if is_finished {
        speed_bytes_per_sec = None;
        speed_text = "Done".to_string();
        eta_seconds = Some(0);
        eta_text = "00:00".to_string();
    }

    Some(ProgressSnapshot {
        structured: false,
        status: if is_finished {
            "finished".to_string()
        } else {
            "downloading".to_string()
        },
        percent,
        downloaded_bytes,
        total_bytes,
        speed_bytes_per_sec,
        speed_text,
        eta_seconds,
        eta_text,
        fragment_index,
        fragment_count,
        filename: None,
    })
}

#[test]
fn split_fields_preserve_paths_missing_values_and_eta_limits() {
    let line = "downloading|5|NA|20|25%|NA|NA|NA|01:02:03|1|4";
    assert!(parse_structured_download_progress(line).is_none());
    let dl = parse_structured_download_progress(&format!("{line}|a|b")).unwrap();
    assert_eq!(
        (dl.filename.as_deref(), dl.total_bytes, dl.eta_seconds),
        (Some("a|b"), Some(20), Some(3723))
    );
    assert_eq!(
        parse_structured_postprocess("started|x|a|b")
            .unwrap()
            .filepath
            .as_deref(),
        Some("a|b")
    );
    assert_eq!(
        parse_structured_postprocess("started|x").unwrap().filepath,
        None
    );
    assert_eq!(parse_eta_seconds("00:00:00:00"), None);
    assert_eq!(parse_eta_seconds("18446744073709551615:02"), Some(u64::MAX));
    let fallback = parse_fallback_download_progress(
        "[download] 25% of ~ 4MiB at 1MiB/s ETA 00:03 (frag 1/2) at",
    )
    .unwrap();
    assert_eq!(
        (
            fallback.total_bytes,
            fallback.eta_seconds,
            fallback.fragment_count
        ),
        (Some(4194304), Some(3), Some(2))
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn recognizes_only_nonempty_subtitle_paths() {
        assert_eq!(
            parse_ytdlp_line(" [info] Writing video subtitles to:  File name.en.vtt  "),
            ParsedOutputLine::SubtitleFile("File name.en.vtt".into())
        );
        assert_eq!(
            parse_ytdlp_line("[info] Writing video subtitles to:   "),
            ParsedOutputLine::Other
        );
    }

    #[test]
    fn recognizes_archive_skips_case_insensitively() {
        let msg = "[download] abc HAS ALREADY BEEN RECORDED in the archive";
        assert_eq!(
            parse_ytdlp_line(msg),
            ParsedOutputLine::ArchiveSkipped(msg.to_owned())
        );
        assert_eq!(
            parse_ytdlp_line("already downloaded"),
            ParsedOutputLine::Other
        );
    }
    use super::*;

    #[test]
    fn parses_structured_download_progress_with_fragments_and_pipe_in_filename() {
        let line = "RPM_DL|downloading|5242880|10485760|NA| 50.0%|2621440.0| 2.50MiB/s|2|00:02|4|12|C:\\Downloads\\A | B Video.mp4";
        let ParsedOutputLine::Progress(p) = parse_ytdlp_line(line) else {
            panic!("expected Progress");
        };

        assert_eq!(p.status, "downloading");
        assert!((p.percent - 50.0).abs() < 0.01);
        assert_eq!(p.downloaded_bytes, 5_242_880);
        assert_eq!(p.total_bytes, Some(10_485_760));
        assert_eq!(p.speed_bytes_per_sec, Some(2_621_440.0));
        assert_eq!(p.speed_text, "2.50MiB/s");
        assert_eq!(p.eta_seconds, Some(2));
        assert_eq!(p.eta_text, "00:02");
        assert_eq!(p.fragment_index, Some(4));
        assert_eq!(p.fragment_count, Some(12));
        assert_eq!(p.filename.as_deref(), Some(r"C:\Downloads\A | B Video.mp4"));
    }

    #[test]
    fn handles_na_totals_estimate_fallback_and_finished_state() {
        // total_bytes is NA, falls back to total_bytes_estimate
        let est_line =
            "RPM_DL|downloading|2500|NA|10000|~25.0%|NA|512.00KiB/s|NA|00:15|NA|NA|demo.mp4";
        let ParsedOutputLine::Progress(p) = parse_ytdlp_line(est_line) else {
            panic!("expected Progress");
        };
        assert!((p.percent - 25.0).abs() < 0.01);
        assert_eq!(p.total_bytes, Some(10_000));
        assert_eq!(p.speed_bytes_per_sec, Some(512.0 * 1024.0));
        assert_eq!(p.eta_seconds, Some(15));
        assert_eq!(p.fragment_index, None);

        // Both totals NA + Unknown B/s speed: falls back to _percent_str and preserves filename
        let pct_only = "RPM_DL|downloading|1024|NA|NA| ~63.4% |NA|Unknown B/s|NA|Unknown|NA|NA|Unknown Pleasures.mp4";
        let ParsedOutputLine::Progress(p2) = parse_ytdlp_line(pct_only) else {
            panic!("expected Progress");
        };
        assert!((p2.percent - 63.4).abs() < 0.01);
        assert_eq!(p2.total_bytes, None);
        assert_eq!(p2.speed_text, "0 B/s");
        assert_eq!(p2.eta_text, "--:--");
        assert_eq!(p2.filename.as_deref(), Some("Unknown Pleasures.mp4"));

        // Finished download forces 100%, "Done", "00:00"
        let finished = "RPM_DL|finished|1048576|1048576|NA|100%|NA|NA|NA|NA|NA|NA|clip.mp4";
        let ParsedOutputLine::Progress(p3) = parse_ytdlp_line(finished) else {
            panic!("expected Progress");
        };
        assert_eq!(p3.status, "finished");
        assert!((p3.percent - 100.0).abs() < f64::EPSILON);
        assert_eq!(p3.speed_text, "Done");
        assert_eq!(p3.eta_text, "00:00");
        assert_eq!(p3.eta_seconds, Some(0));
    }

    #[test]
    fn parses_structured_and_fallback_postprocess_stages() {
        let merge = parse_ytdlp_line(r"RPM_PP|started|Merger|C:\DL\part1 | part2.mp4");
        let ParsedOutputLine::PostProcess(merge_pp) = merge else {
            panic!("expected structured Merger");
        };
        assert_eq!(merge_pp.stage, PostProcessStage::Merging);
        assert_eq!(
            merge_pp.filepath.as_deref(),
            Some(r"C:\DL\part1 | part2.mp4")
        );

        let audio = parse_ytdlp_line(r"RPM_PP|processing|ExtractAudio|C:\DL\song.mp3");
        assert!(matches!(
            audio,
            ParsedOutputLine::PostProcess(PostProcessSnapshot {
                stage: PostProcessStage::ConvertingAudio,
                ..
            })
        ));

        let meta = parse_ytdlp_line("RPM_PP|started|Metadata|NA");
        assert!(matches!(
            meta,
            ParsedOutputLine::PostProcess(PostProcessSnapshot {
                stage: PostProcessStage::EmbeddingMetadata,
                ..
            })
        ));

        let thumb = parse_ytdlp_line("RPM_PP|started|EmbedThumbnail|NA");
        assert!(matches!(
            thumb,
            ParsedOutputLine::PostProcess(PostProcessSnapshot {
                stage: PostProcessStage::EmbeddingThumbnail,
                ..
            })
        ));

        let done = parse_ytdlp_line(r"RPM_PP|finished|Merger|C:\DL\video.mp4");
        assert!(matches!(
            done,
            ParsedOutputLine::PostProcess(PostProcessSnapshot {
                stage: PostProcessStage::Finished,
                ..
            })
        ));

        // Fallback yt-dlp log lines
        let fb_merge = parse_ytdlp_line(r#"[Merger] Merging formats into "C:\DL\clip.mkv""#);
        let ParsedOutputLine::PostProcess(pp) = fb_merge else {
            panic!("expected fallback Merger");
        };
        assert_eq!(pp.stage, PostProcessStage::Merging);
        assert_eq!(pp.filepath.as_deref(), Some(r"C:\DL\clip.mkv"));

        let fb_audio = parse_ytdlp_line(r"[ExtractAudio] Destination: C:\DL\track.mp3");
        let ParsedOutputLine::PostProcess(pp2) = fb_audio else {
            panic!("expected fallback ExtractAudio");
        };
        assert_eq!(pp2.stage, PostProcessStage::ConvertingAudio);
        assert_eq!(pp2.filepath.as_deref(), Some(r"C:\DL\track.mp3"));
    }

    #[test]
    fn parses_completion_json_destinations_fallback_progress_and_strips_ansi() {
        let done_line = r#"RPM_DONE:{"title":"Me at the zoo","ext":"mp4","webpage_url":"https://www.youtube.com/watch?v=jNQXAC9IVRw","filepath":"C:\\DL\\Me at the zoo.mp4","filesize":475961}"#;
        let ParsedOutputLine::CompletedItem(rec) = parse_ytdlp_line(done_line) else {
            panic!("expected CompletedItem");
        };
        assert_eq!(rec.title.as_deref(), Some("Me at the zoo"));
        assert_eq!(rec.ext.as_deref(), Some("mp4"));
        assert_eq!(rec.filepath.as_deref(), Some(r"C:\DL\Me at the zoo.mp4"));
        assert_eq!(rec.filesize, Some(475_961));

        let ansi_dest = "\x1b[0;32m[download]\x1b[0m Destination: C:\\DL\\test.webm";
        assert_eq!(
            parse_ytdlp_line(ansi_dest),
            ParsedOutputLine::Destination(r"C:\DL\test.webm".to_string())
        );

        let fb_dl = "[download]  45.2% of ~12.50MiB at  2.50MiB/s ETA 00:04 (frag 3/10)";
        let ParsedOutputLine::Progress(p) = parse_ytdlp_line(fb_dl) else {
            panic!("expected fallback Progress");
        };
        assert!(!p.structured);
        assert!((p.percent - 45.2).abs() < 0.01);
        assert_eq!(p.speed_text, "2.50MiB/s");
        assert_eq!(p.eta_seconds, Some(4));
        assert_eq!(p.fragment_index, Some(3));
        assert_eq!(p.fragment_count, Some(10));
    }

    #[test]
    fn handles_slash_na_metrics_spaced_tilde_fallback_and_literal_unknown_json_titles() {
        // N/A metrics in structured download progress
        let na_line = "RPM_DL|downloading|440|N/A|N/A| N/A% |N/A| N/A |N/A| N/A |N/A|N/A|clip.mp4";
        let ParsedOutputLine::Progress(p) = parse_ytdlp_line(na_line) else {
            panic!("expected structured Progress");
        };
        assert!(p.structured);
        assert_eq!(p.total_bytes, None);
        assert_eq!(p.speed_bytes_per_sec, None);
        assert_eq!(p.speed_text, "0 B/s");
        assert_eq!(p.eta_seconds, None);
        assert_eq!(p.eta_text, "--:--");

        // Fallback progress with space after '~' (actual yt-dlp output)
        let spaced_tilde = "[download]  50.0% of ~ 10.00MiB at  2.00MiB/s ETA 00:02";
        let ParsedOutputLine::Progress(fb) = parse_ytdlp_line(spaced_tilde) else {
            panic!("expected fallback Progress");
        };
        assert!(!fb.structured);
        assert_eq!(fb.total_bytes, Some(10 * 1024 * 1024));
        assert_eq!(fb.downloaded_bytes, 5 * 1024 * 1024);

        // Fallback finished progress clears speed_bytes_per_sec
        let fb_done = "[download] 100% of    4.00MiB in 00:00:01 at 4.00MiB/s";
        let ParsedOutputLine::Progress(done) = parse_ytdlp_line(fb_done) else {
            panic!("expected finished fallback Progress");
        };
        assert_eq!(done.status, "finished");
        assert_eq!(done.speed_bytes_per_sec, None);
        assert_eq!(done.speed_text, "Done");
        assert_eq!(done.eta_seconds, Some(0));

        // JSON completion record preserves literal titles "Unknown" / "None", while JSON null -> None
        let json_unknown = r#"RPM_DONE:{"title":"Unknown","ext":"mp3","webpage_url":"https://example.com/u","filepath":"C:\\DL\\Unknown.mp3","filesize":null}"#;
        let ParsedOutputLine::CompletedItem(rec) = parse_ytdlp_line(json_unknown) else {
            panic!("expected CompletedItem");
        };
        assert_eq!(rec.title.as_deref(), Some("Unknown"));
        assert_eq!(rec.filesize, None);
    }
}
