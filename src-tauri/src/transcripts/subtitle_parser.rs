use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;

use crate::error::AppResult;
use crate::transcripts::models::{DEFAULT_TRANSCRIPT_LANGUAGES, SubtitleType};

pub const EN_SUB_LANGS: [&str; 4] = DEFAULT_TRANSCRIPT_LANGUAGES;

fn html_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<[^>]+>").expect("valid html tag regex"))
}

fn brace_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{[^}]+\}").expect("valid brace tag regex"))
}

fn whitespace_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").expect("valid whitespace regex"))
}

fn cue_timing_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?P<start>\d{1,2}:\d{2}(?::\d{2})?[.,]\d{3})\s*-->")
            .expect("valid cue timing regex")
    })
}

fn subtitle_cue_patterns() -> &'static [Regex] {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            r"(?i)\[Music\]",
            r"(?i)\[Applause\]",
            r"(?i)\[Laughter\]",
            r"(?i)\[applause and cheering\]",
            r"(?i)\[Submit subtitle corrections at[^\]]*\]",
        ]
        .iter()
        .map(|pat| Regex::new(pat).expect("valid subtitle cue regex"))
        .collect()
    })
}

fn language_base(language: &str) -> String {
    let lower = language.to_ascii_lowercase();
    lower.split('-').next().unwrap_or(&lower).to_string()
}

pub fn is_default_english(languages: &[String]) -> bool {
    if languages.is_empty() {
        return true;
    }
    languages.len() == EN_SUB_LANGS.len()
        && languages
            .iter()
            .zip(EN_SUB_LANGS.iter())
            .all(|(lhs, rhs)| lhs == rhs)
}

/// Resolves the best matching language key from `available` using priority order:
/// 1. Exact match against requested languages
/// 2. Case-insensitive prefix match (`{lang}-*`)
/// 3. Case-insensitive base language match (`split('-')[0]`)
pub fn find_language(available: &[String], languages: &[String]) -> Option<String> {
    if available.is_empty() || languages.is_empty() {
        return None;
    }

    // 1. Exact match
    for language in languages {
        if available.iter().any(|candidate| candidate == language) {
            return Some(language.clone());
        }
    }

    // 2. Prefix match (e.g. "tr" -> "tr-TR", "zh" -> "zh-Hant")
    for language in languages {
        let prefix = format!("{}-", language.to_ascii_lowercase());
        if let Some(candidate) = available
            .iter()
            .find(|candidate| candidate.to_ascii_lowercase().starts_with(&prefix))
        {
            return Some(candidate.clone());
        }
    }

    // 3. Base language match (e.g. "en-AU" -> "en-US" or "en")
    let requested_bases: Vec<String> = languages.iter().map(|lang| language_base(lang)).collect();
    for requested_base in &requested_bases {
        if let Some(candidate) = available
            .iter()
            .find(|candidate| &language_base(candidate) == requested_base)
        {
            return Some(candidate.clone());
        }
    }

    None
}

/// Picks the best manual or automatic subtitle track respecting `manual_only` and `auto_fallback`.
pub fn pick_subtitle(
    subtitles: &[String],
    automatic_captions: &[String],
    languages: &[String],
    manual_only: bool,
    auto_fallback: bool,
) -> Option<(String, SubtitleType)> {
    if let Some(lang) = find_language(subtitles, languages) {
        return Some((lang, SubtitleType::Manual));
    }

    if manual_only || !auto_fallback {
        return None;
    }

    if let Some(lang) = find_language(automatic_captions, languages) {
        return Some((lang, SubtitleType::Auto));
    }

    None
}

/// Legacy default helper picking English subtitles (`en`, `en-US`, `en-GB`, `en-orig`).
pub fn pick_english_subtitle(
    subtitles: &[String],
    automatic_captions: &[String],
    manual_only: bool,
) -> Option<(String, SubtitleType)> {
    let default_langs: Vec<String> = EN_SUB_LANGS.iter().map(|s| (*s).to_string()).collect();
    pick_subtitle(
        subtitles,
        automatic_captions,
        &default_langs,
        manual_only,
        true,
    )
}

pub fn subtitle_skip_reason(manual_only: bool, languages: Option<&[String]>) -> &'static str {
    let default_en = languages.is_none_or(is_default_english);
    if manual_only {
        if default_en {
            "no_manual_english_subtitles"
        } else {
            "no_manual_selected_language_subtitles"
        }
    } else if default_en {
        "no_english_subtitles"
    } else {
        "no_selected_language_subtitles"
    }
}

pub fn subtitle_skip_message(manual_only: bool, languages: Option<&[String]>) -> &'static str {
    let default_en = languages.is_none_or(is_default_english);
    if manual_only {
        if default_en {
            "no manual English subtitles"
        } else {
            "no manual subtitles for selected language"
        }
    } else if default_en {
        "no English subtitles"
    } else {
        "no subtitles for selected language"
    }
}

/// Decodes common named and numeric (decimal & hexadecimal) HTML entities.
pub fn unescape_html(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }

    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some((decoded, consumed)) = decode_html_entity(&input[i..])
        {
            out.push_str(decoded.as_str());
            i += consumed;
            continue;
        }
        let ch = input[i..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn decode_html_entity(slice: &str) -> Option<(String, usize)> {
    // Expects `slice` to start with '&'. Scan ASCII bytes up to ';' within a bounded window
    // so we never slice on an arbitrary byte offset inside multibyte UTF-8 text.
    let rest = &slice.as_bytes()[1..];
    let max_scan = rest.len().min(32);
    let mut semi_pos = None;
    for (idx, &byte) in rest[..max_scan].iter().enumerate() {
        if byte == b';' {
            semi_pos = Some(idx);
            break;
        }
        if !byte.is_ascii_alphanumeric() && byte != b'#' {
            return None;
        }
    }
    let semi_pos = semi_pos?;
    if semi_pos == 0 {
        return None;
    }
    // Guaranteed valid UTF-8 slice because every byte in `rest[..semi_pos]` is ASCII.
    let entity = &slice[1..1 + semi_pos];
    let consumed = 1 + semi_pos + 1;

    if let Some(num) = entity.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u32::from_str_radix(hex, 16).unwrap_or(u32::MAX)
        } else {
            if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            num.parse::<u32>().unwrap_or(u32::MAX)
        };

        // Match HTML5 numeric character reference rules (Windows-1252 C1 remapping + replacement char).
        let ch = html5_numeric_char(code);
        return Some((ch.to_string(), consumed));
    }

    let mapped = match entity {
        "amp" | "AMP" => "&",
        "lt" | "LT" => "<",
        "gt" | "GT" => ">",
        "quot" | "QUOT" => "\"",
        "apos" => "'",
        "nbsp" => "\u{00A0}",
        "ndash" => "\u{2013}",
        "mdash" => "\u{2014}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "ldquo" => "\u{201C}",
        "rdquo" => "\u{201D}",
        "hellip" => "\u{2026}",
        "copy" | "COPY" => "\u{00A9}",
        "reg" | "REG" => "\u{00AE}",
        "trade" => "\u{2122}",
        "euro" => "\u{20AC}",
        "pound" => "\u{00A3}",
        "yen" => "\u{00A5}",
        "cent" => "\u{00A2}",
        "deg" => "\u{00B0}",
        "plusmn" => "\u{00B1}",
        "times" => "\u{00D7}",
        "divide" => "\u{00F7}",
        "middot" => "\u{00B7}",
        "bull" => "\u{2022}",
        "laquo" => "\u{00AB}",
        "raquo" => "\u{00BB}",
        "iexcl" => "\u{00A1}",
        "iquest" => "\u{00BF}",
        "sect" => "\u{00A7}",
        "para" => "\u{00B6}",
        "shy" => "\u{00AD}",
        "lrm" => "\u{200E}",
        "rlm" => "\u{200F}",
        "ensp" => "\u{2002}",
        "emsp" => "\u{2003}",
        "thinsp" => "\u{2009}",
        "aacute" => "á",
        "Aacute" => "Á",
        "agrave" => "à",
        "Agrave" => "À",
        "acirc" => "â",
        "Acirc" => "Â",
        "auml" => "ä",
        "Auml" => "Ä",
        "atilde" => "ã",
        "Atilde" => "Ã",
        "aring" => "å",
        "Aring" => "Å",
        "ccedil" => "ç",
        "Ccedil" => "Ç",
        "eacute" => "é",
        "Eacute" => "É",
        "egrave" => "è",
        "Egrave" => "È",
        "ecirc" => "ê",
        "Ecirc" => "Ê",
        "euml" => "ë",
        "Euml" => "Ë",
        "iacute" => "í",
        "Iacute" => "Í",
        "igrave" => "ì",
        "Igrave" => "Ì",
        "icirc" => "î",
        "Icirc" => "Î",
        "iuml" => "ï",
        "Iuml" => "Ï",
        "ntilde" => "ñ",
        "Ntilde" => "Ñ",
        "oacute" => "ó",
        "Oacute" => "Ó",
        "ograve" => "ò",
        "Ograve" => "Ò",
        "ocirc" => "ô",
        "Ocirc" => "Ô",
        "ouml" => "ö",
        "Ouml" => "Ö",
        "otilde" => "õ",
        "Otilde" => "Õ",
        "szlig" => "ß",
        "uacute" => "ú",
        "Uacute" => "Ú",
        "ugrave" => "ù",
        "Ugrave" => "Ù",
        "ucirc" => "û",
        "Ucirc" => "Û",
        "uuml" => "ü",
        "Uuml" => "Ü",
        "yacute" => "ý",
        "Yacute" => "Ý",
        "yuml" => "ÿ",
        _ => return None,
    };

    Some((mapped.to_string(), consumed))
}

fn html5_numeric_char(code: u32) -> char {
    match code {
        0x00 | 0xD800..=0xDFFF | 0x110000..=u32::MAX => '\u{FFFD}',
        0x80 => '\u{20AC}',
        0x82 => '\u{201A}',
        0x83 => '\u{0192}',
        0x84 => '\u{201E}',
        0x85 => '\u{2026}',
        0x86 => '\u{2020}',
        0x87 => '\u{2021}',
        0x88 => '\u{02C6}',
        0x89 => '\u{2030}',
        0x8A => '\u{0160}',
        0x8B => '\u{2039}',
        0x8C => '\u{0152}',
        0x8E => '\u{017D}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201C}',
        0x94 => '\u{201D}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x98 => '\u{02DC}',
        0x99 => '\u{2122}',
        0x9A => '\u{0161}',
        0x9B => '\u{203A}',
        0x9C => '\u{0153}',
        0x9E => '\u{017E}',
        0x9F => '\u{0178}',
        other => char::from_u32(other).unwrap_or('\u{FFFD}'),
    }
}

/// Removes HTML/VTT markup tags and decodes HTML entities.
pub fn strip_html(text: &str) -> String {
    let without_tags = html_tag_re().replace_all(text, "");
    unescape_html(&without_tags)
}

/// Strips HTML tags, ASS/position `{...}` blocks, optional sound cues (`[Music]`, `♪`, etc.),
/// and collapses whitespace to single spaces.
pub fn clean_transcript_text(text: &str, keep_cues: bool) -> String {
    let mut cleaned = strip_html(text);
    if let std::borrow::Cow::Owned(value) = brace_tag_re().replace_all(&cleaned, "") {
        cleaned = value;
    }
    if !keep_cues {
        if cleaned.contains('[') {
            for pattern in subtitle_cue_patterns() {
                if let std::borrow::Cow::Owned(value) = pattern.replace_all(&cleaned, "") {
                    cleaned = value;
                }
            }
        }
        cleaned.retain(|c| c != '♪');
    }
    whitespace_re()
        .replace_all(&cleaned, " ")
        .trim()
        .to_string()
}

/// Normalizes a VTT/SRT cue start timestamp into `HH:MM:SS`.
pub fn format_timestamp(raw: &str) -> String {
    let whole = raw.trim().split(['.', ',']).next().unwrap_or("");
    let mut parts = whole.rsplit(':');
    let mut number = |default: &str| parts.next().unwrap_or(default).parse::<u64>();
    let (Ok(mut seconds), Ok(mut minutes), Ok(mut hours)) = (number(""), number("0"), number("0"))
    else {
        return "00:00:00".to_string();
    };
    if parts.next().is_some() {
        return "00:00:00".to_string();
    }

    minutes += seconds / 60;
    seconds %= 60;
    hours += minutes / 60;
    minutes %= 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

fn parse_cue_timestamp(line: &str) -> Option<String> {
    let caps = cue_timing_re().captures(line.trim())?;
    let start = caps.name("start")?.as_str();
    Some(format_timestamp(start))
}

fn is_metadata_line(line: &str) -> bool {
    if line.starts_with("WEBVTT") || line.starts_with("NOTE") {
        return true;
    }
    if !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if line.starts_with("Kind:") || line.starts_with("Language:") {
        return true;
    }
    false
}

fn subtitle_lines(content: &str) -> impl Iterator<Item = &str> {
    // Empty lines are ignored, including the extra separator in CRLF.
    content
        .trim_start_matches('\u{feff}')
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
}

fn parse_plain(content: &str, keep_cues: bool) -> String {
    let mut output = String::new();
    let mut previous = String::new();
    for line in subtitle_lines(content) {
        if is_metadata_line(line) || cue_timing_re().is_match(line) {
            continue;
        }
        let cleaned = clean_transcript_text(line, keep_cues);
        if cleaned.is_empty() || previous == cleaned {
            continue;
        }
        // Individual lines already have trimmed, normalized whitespace.
        if !output.is_empty() {
            output.push(' ');
        }
        output.push_str(&cleaned);
        previous = cleaned;
    }
    output
}

/// Match the current prefix against the previous suffix. KMP keeps even long,
/// repetitive cues linear. Most subtitles have just one or two lines.
fn rolling_overlap(previous: &[String], current: &[String]) -> usize {
    let n = previous.len().min(current.len());
    if n == 0 {
        return 0;
    }
    let mut prefix = vec![0; n];
    let mut matched = 0;
    for i in 1..n {
        while matched > 0 && current[matched] != current[i] {
            matched = prefix[matched - 1];
        }
        if current[matched] == current[i] {
            matched += 1;
        }
        prefix[i] = matched;
    }
    matched = 0;
    for line in &previous[previous.len() - n..] {
        while matched > 0 && current[matched] != *line {
            matched = prefix[matched - 1];
        }
        if current[matched] == *line {
            matched += 1;
        }
    }
    matched
}

fn parse_timestamped(content: &str, keep_cues: bool) -> String {
    let mut output = String::new();
    let mut previous = Vec::new();
    let mut previous_text = String::new();
    let mut pending = Vec::new();
    let mut timestamp = None;
    let mut flush = |timestamp: Option<&str>, pending: &mut Vec<&str>| {
        if let Some(ts) = timestamp
            && !pending.is_empty()
            && let full = clean_transcript_text(&pending.join(" "), keep_cues)
            && !full.is_empty()
        {
            // Inline tags can hide a whitespace-only line. Keep the raw and
            // comparison lists aligned so the overlap cuts at the same line.
            let mut lines = Vec::with_capacity(pending.len());
            pending.retain(|line| {
                let cleaned = clean_transcript_text(line, keep_cues);
                if cleaned.is_empty() {
                    return false;
                }
                lines.push(cleaned);
                true
            });
            let overlap = rolling_overlap(&previous, &lines);
            // Compare whole cues too, in case the same sentence was rewrapped.
            let text = if overlap == 0 {
                full.as_str()
            } else {
                &clean_transcript_text(&pending[overlap..].join(" "), keep_cues)
            };
            if !text.is_empty() && full != previous_text {
                if !output.is_empty() {
                    output.push('\n');
                }
                output.push('[');
                output.push_str(ts);
                output.push_str("] ");
                output.push_str(text);
            }
            previous = lines;
            previous_text = full;
        }
        pending.clear();
    };

    for line in subtitle_lines(content) {
        if let Some(ts) = parse_cue_timestamp(line) {
            flush(timestamp.as_deref(), &mut pending);
            timestamp = Some(ts);
        } else if timestamp.is_some() && !is_metadata_line(line) {
            pending.push(line);
        }
    }
    flush(timestamp.as_deref(), &mut pending);
    output
}

/// Parses raw VTT or SRT subtitle text into plain or `[HH:MM:SS]` timestamped transcript text.
pub fn parse_subtitle_content(content: &str, keep_cues: bool, timestamps: bool) -> String {
    if timestamps {
        parse_timestamped(content, keep_cues)
    } else {
        parse_plain(content, keep_cues)
    }
}

/// Reads and parses a VTT/SRT subtitle file from disk (UTF-8 lossy, matching Python `errors="replace"`).
pub fn parse_subtitle_file(path: &Path, keep_cues: bool, timestamps: bool) -> AppResult<String> {
    let raw_bytes = fs::read(path)?;
    let content = String::from_utf8_lossy(&raw_bytes);
    Ok(parse_subtitle_content(&content, keep_cues, timestamps))
}

fn matches_lang_subtitle_name(file_name: &str, video_id: &str, lang: &str) -> bool {
    let ext = if file_name.ends_with(".vtt") {
        ".vtt"
    } else if file_name.ends_with(".srt") {
        ".srt"
    } else {
        return false;
    };

    let stem = &file_name[..file_name.len() - ext.len()];
    let exact_id_lang = format!("{video_id}.{lang}");
    let id_lang_prefix = format!("{video_id}.{lang}.");
    let dot_lang_suffix = format!(".{lang}");
    let dot_lang_mid = format!(".{lang}.");

    stem == exact_id_lang
        || stem.starts_with(&id_lang_prefix)
        || stem.ends_with(&dot_lang_suffix)
        || stem.contains(&dot_lang_mid)
}

/// Locates the downloaded `.vtt` or `.srt` subtitle file for `(video_id, lang)` in `out_dir`,
/// mirroring `legacy-python/core/transcripts/subtitle_parser.py::find_subtitle_file`.
pub fn find_subtitle_file(out_dir: &Path, video_id: &str, lang: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(out_dir).ok()?;
    let mut matched: Vec<PathBuf> = Vec::new();
    let mut fallback_vtt: Vec<PathBuf> = Vec::new();
    let mut fallback_srt: Vec<PathBuf> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };

        if matches_lang_subtitle_name(name, video_id, lang) {
            matched.push(path);
        } else if name.ends_with(".vtt") {
            fallback_vtt.push(path);
        } else if name.ends_with(".srt") {
            fallback_srt.push(path);
        }
    }

    if !matched.is_empty() {
        matched.sort();
        matched.dedup();
        return matched.into_iter().next();
    }

    fallback_vtt.sort();
    fallback_srt.sort();
    fallback_vtt.into_iter().chain(fallback_srt).next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn pick_subtitle_priority_exact_prefix_base_and_flags() {
        // Exact match prefers requested language manual over auto
        assert_eq!(
            pick_subtitle(
                &vec_s(&["en", "tr"]),
                &vec_s(&["tr"]),
                &vec_s(&["tr", "en"]),
                false,
                true
            ),
            Some(("tr".to_string(), SubtitleType::Manual))
        );

        // Prefix match (tr -> tr-TR, zh -> zh-Hant)
        assert_eq!(
            pick_subtitle(
                &vec_s(&["pt-BR", "tr-TR"]),
                &[],
                &vec_s(&["tr", "pt"]),
                false,
                true
            ),
            Some(("tr-TR".to_string(), SubtitleType::Manual))
        );
        assert_eq!(
            pick_subtitle(&[], &vec_s(&["zh-Hant"]), &vec_s(&["zh"]), false, true),
            Some(("zh-Hant".to_string(), SubtitleType::Auto))
        );

        // Base match (en-AU requested -> en-US available)
        assert_eq!(
            pick_subtitle(&vec_s(&["en-US"]), &[], &vec_s(&["en-AU"]), false, true),
            Some(("en-US".to_string(), SubtitleType::Manual))
        );

        // auto_fallback = false and manual_only = true ignore automatic captions
        assert_eq!(
            pick_subtitle(&[], &vec_s(&["tr"]), &vec_s(&["tr"]), false, false),
            None
        );
        assert_eq!(
            pick_subtitle(&[], &vec_s(&["tr"]), &vec_s(&["tr"]), true, true),
            None
        );
        assert_eq!(
            pick_subtitle(&[], &vec_s(&["en-US"]), &vec_s(&["en"]), false, false),
            None
        );

        // Legacy English default helper
        assert_eq!(
            pick_english_subtitle(&[], &vec_s(&["en-US"]), false),
            Some(("en-US".to_string(), SubtitleType::Auto))
        );
    }

    #[test]
    fn subtitle_skip_reason_and_message_are_language_aware() {
        let tr = vec_s(&["tr"]);
        assert_eq!(
            subtitle_skip_reason(false, Some(&tr)),
            "no_selected_language_subtitles"
        );
        assert_eq!(
            subtitle_skip_reason(true, Some(&tr)),
            "no_manual_selected_language_subtitles"
        );
        assert_eq!(subtitle_skip_reason(false, None), "no_english_subtitles");
        assert_eq!(
            subtitle_skip_reason(true, None),
            "no_manual_english_subtitles"
        );
        assert_eq!(
            subtitle_skip_message(true, Some(&tr)),
            "no manual subtitles for selected language"
        );
        assert_eq!(subtitle_skip_message(false, None), "no English subtitles");
    }

    #[test]
    fn format_timestamp_handles_variants_overflow_and_invalid() {
        assert_eq!(format_timestamp("00:00:01.000"), "00:00:01");
        assert_eq!(format_timestamp("01:02.500"), "00:01:02");
        assert_eq!(format_timestamp("1:02:03,456"), "01:02:03");
        assert_eq!(format_timestamp("00:65.000"), "00:01:05");
        assert_eq!(format_timestamp("75.000"), "00:01:15");
        assert_eq!(format_timestamp("invalid"), "00:00:00");
    }

    #[test]
    fn html_entities_cue_tags_and_position_tags_are_cleaned() {
        let raw = "<i>Hello</i> &amp; &#39;world&#x21; {\\an8} [Music] [Applause] [Submit subtitle corrections at foo] ♪";
        assert_eq!(clean_transcript_text(raw, false), "Hello & 'world!");
        assert_eq!(
            clean_transcript_text(raw, true),
            "Hello & 'world! [Music] [Applause] [Submit subtitle corrections at foo] ♪"
        );

        // Regression: '&' followed by multibyte UTF-8 crossing byte offset 32 must never panic
        let utf8_amp = format!("AT&T {}", "şğüöçı".repeat(10));
        assert_eq!(unescape_html(&utf8_amp), utf8_amp);
        let utf8_boundary_32 = format!("A&BC {}", "ş".repeat(20));
        assert_eq!(unescape_html(&utf8_boundary_32), utf8_boundary_32);

        // Numeric overflow decodes to Unicode replacement char (matching Python html.unescape)
        assert_eq!(unescape_html("&#999999999999;"), "\u{FFFD}");
        assert_eq!(unescape_html("&#xFFFFFFFFFFFF;"), "\u{FFFD}");
    }

    #[test]
    fn rolling_vtt_keeps_first_appearance_and_full_previous_cue() {
        let vtt = "WEBVTT\nKind: captions\nLanguage: en\n\n\
            00:00:00.080 --> 00:00:01.000 align:start position:0%\n \t \nFirst<00:00:00.480><c> line</c>\n\n\
            00:00:01.000 --> 00:00:01.010 align:start position:0%\nFirst line\n \n\
            00:00:01.010 --> 00:00:03.000 align:start position:0%\nFirst line\nNext<00:00:02.480><c> line</c>\n\n\
            00:00:03.000 --> 00:00:03.010\nNext line\n   \n\
            00:00:03.010 --> 00:00:05.000\nNext line\nLast<00:00:04.480><c> line</c>\n\n\
            00:00:05.000 --> 00:00:06.000\nLast line\n";
        assert_eq!(
            parse_timestamped(vtt, false),
            "[00:00:00] First line\n[00:00:01] Next line\n[00:00:03] Last line"
        );
    }

    #[test]
    fn rolling_overlap_uses_longest_suffix_and_ignores_tag_only_lines() {
        let vtt = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nStart\nA\nB\nA\n<c> </c>\n\n\
            00:00:02.000 --> 00:00:03.000\nA\nB\nA\nB\nC\n\n\
            00:00:03.000 --> 00:00:04.000\n<c> </c>\nA\nB\nC\n[applause and\ncheering]\nEnd\n";
        assert_eq!(
            parse_timestamped(vtt, false),
            "[00:00:01] Start A B A\n[00:00:02] B C\n[00:00:03] End"
        );
    }

    #[test]
    fn manual_srt_keeps_multiline_cues_and_ignores_empty_and_identical_cues() {
        let srt = "1\n00:00:01,000 --> 00:00:02,000\nA\nB\n\n\
            2\n00:00:02,000 --> 00:00:03,000\nC\nD\n\n\
            3\n00:00:03,000 --> 00:00:04,000\nC\nD\n\n\
            4\n00:00:04,000 --> 00:00:05,000\n[applause and\ncheering]\n\n\
            5\n00:00:05,000 --> 00:00:06,000\nC\nD\nE\n";
        assert_eq!(
            parse_timestamped(srt, false),
            "[00:00:01] A B\n[00:00:02] C D\n[00:00:05] E"
        );
        assert!(parse_timestamped(srt, true).contains("[00:00:04] [applause and cheering]"));
    }

    #[test]
    fn dedup_skips_empty_cues_and_preserves_first_timestamp() {
        let text = "WEBVTT\r\n00:00:01,000 --> 00:00:02.000\r\nA  B\rC\r\n\
            00:00:02.000 --> 00:00:03.000\n[Music]\n\
            00:00:03.000 --> 00:00:04.000\nA B C\n\
            00:00:04.000 --> 00:00:05.000\nD &amp; E\n";
        assert_eq!(
            parse_subtitle_content(text, false, true),
            "[00:00:01] A B C\n[00:00:04] D & E"
        );
        assert_eq!(
            parse_subtitle_content("A\r[Music]\nA\nB\nA", false, false),
            "A B A"
        );
        assert_eq!(format_timestamp("1:2:3:4"), "00:00:00");
        assert_eq!(format_timestamp("1::3"), "00:00:00");
    }

    #[test]
    fn parse_handles_bare_cr_line_endings_like_python_splitlines() {
        let cr_vtt = "WEBVTT\r\r00:00:01.000 --> 00:00:02.000\rFirst line\r\r00:00:03.000 --> 00:00:04.000\rSecond line\r";
        assert_eq!(
            parse_subtitle_content(cr_vtt, false, false),
            "First line Second line"
        );
        assert_eq!(
            parse_subtitle_content(cr_vtt, false, true),
            "[00:00:01] First line\n[00:00:03] Second line"
        );
    }

    #[test]
    fn parse_vtt_and_srt_plain_timestamped_dedup_and_bom() {
        let dir = tempdir().expect("tempdir");

        let vtt = "\u{feff}WEBVTT\nKind: captions\nLanguage: en\n\n00:00:01.000 --> 00:00:04.000 align:start position:0%\n<00:00:01.500><c>Hello</c> world\n\n00:00:05.000 --> 00:00:08.000\nSecond cue\n";
        let vtt_path = dir.path().join("a.vtt");
        fs::write(&vtt_path, vtt).expect("write vtt");

        assert_eq!(
            parse_subtitle_file(&vtt_path, false, false).expect("plain vtt"),
            "Hello world Second cue"
        );
        assert_eq!(
            parse_subtitle_file(&vtt_path, false, true).expect("ts vtt"),
            "[00:00:01] Hello world\n[00:00:05] Second cue"
        );

        let srt = "1\n00:00:01,000 --> 00:00:04,000\nHello world\n\n2\n00:00:05,000 --> 00:00:08,000\nSecond cue\n";
        let srt_path = dir.path().join("a.srt");
        fs::write(&srt_path, srt).expect("write srt");
        assert_eq!(
            parse_subtitle_file(&srt_path, false, true).expect("ts srt"),
            "[00:00:01] Hello world\n[00:00:05] Second cue"
        );

        // Duplicate consecutive cue deduplication & keep_cues toggle
        let dup_vtt = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\n[Music]\n\n00:00:02.000 --> 00:00:03.000\nHello world\n\n00:00:03.000 --> 00:00:04.000\nHello world\n\n00:00:04.000 --> 00:00:05.000\nBye\n";
        assert_eq!(
            parse_subtitle_content(dup_vtt, false, true),
            "[00:00:02] Hello world\n[00:00:04] Bye"
        );
        assert_eq!(
            parse_subtitle_content(dup_vtt, true, true),
            "[00:00:01] [Music]\n[00:00:02] Hello world\n[00:00:04] Bye"
        );
    }

    #[test]
    fn find_subtitle_file_prefers_lang_match_then_vtt_srt_fallback() {
        let dir = tempdir().expect("tempdir");
        let other = dir.path().join("other.srt");
        let vtt = dir.path().join("vid1.tr.vtt");
        fs::write(&other, "1\n00:00:01,000 --> 00:00:02,000\nhi\n").expect("write other");
        fs::write(&vtt, "WEBVTT\n").expect("write vtt");

        assert_eq!(find_subtitle_file(dir.path(), "vid1", "tr"), Some(vtt));
        assert_eq!(
            find_subtitle_file(dir.path(), "vid1", "de"),
            Some(dir.path().join("vid1.tr.vtt"))
        );

        fs::remove_file(dir.path().join("vid1.tr.vtt")).expect("rm");
        assert_eq!(find_subtitle_file(dir.path(), "vid1", "de"), Some(other));
    }
}
