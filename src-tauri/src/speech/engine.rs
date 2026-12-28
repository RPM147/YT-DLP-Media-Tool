use super::{CLI, ENGINE, SpeechManager, SpeechModel, WorkDir};
use crate::error::{AppError, AppResult};
use crate::process::{OutputStream, ProcessSpec, run_command_capture, run_command_streaming};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const BYTES_PER_SECOND: u64 = 16_000 * 2;
const MAX_SECONDS: u64 = 12 * 3600;

/// Keep this value alive until the caller has copied or consumed the SRT.
#[derive(Debug)]
pub struct SpeechResult {
    pub srt_path: PathBuf,
    pub language: String,
    _dir: WorkDir,
}

fn language_code(language: Option<&str>) -> &'static str {
    const CODES: &str = "en zh de es ru ko fr ja pt tr pl ca nl ar sv it id hi fi vi he uk el ms cs ro da hu ta no th ur hr bg lt la mi ml cy sk te fa lv bn sr az sl kn et mk br eu is hy ne mn bs kk sq sw gl mr pa si km sn yo so af oc ka be tg sd gu am yi lo uz fo ht ps tk nn mt sa lb my bo tl mg as tt haw ln ha ba jw su yue";
    let code = language
        .unwrap_or_default()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match code.as_str() {
        "iw" => "he",
        "fil" => "tl",
        "nb" => "no",
        _ => CODES
            .split_ascii_whitespace()
            .find(|s| *s == code)
            .unwrap_or("auto"),
    }
}

// A standard PCM WAV exposes its duration in the first 44 bytes. Other containers
// (including WAVs with extra chunks) can skip the preflight without a probe process.
fn estimated_wav_bytes(input: &Path) -> Option<u64> {
    use std::io::Read;
    let mut header = [0u8; 44];
    let mut file = fs::File::open(input).ok()?;
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"RIFF"
        || &header[8..22] != b"WAVEfmt \x10\0\0\0\x01\0"
        || &header[36..40] != b"data"
    {
        return None;
    }
    let rate = u32::from_le_bytes(header[28..32].try_into().ok()?) as u64;
    let size = u32::from_le_bytes(header[40..44].try_into().ok()?) as u64;
    if rate == 0 || size + 44 > file.metadata().ok()?.len() {
        return None;
    }
    Some(44 + (size * BYTES_PER_SECOND).div_ceil(rate))
}

fn has_text(srt: &str) -> bool {
    let mut lines = srt
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .peekable();
    while let Some(line) = lines.next() {
        if line.is_empty() || line.contains(" --> ") {
            continue;
        }
        if line.bytes().all(|c| c.is_ascii_digit())
            && lines.peek().is_some_and(|next| next.contains(" --> "))
        {
            continue;
        }
        return true;
    }
    false
}

fn check_runtime(missing: &[&str]) -> AppResult<()> {
    if !missing.is_empty() {
        return Err(AppError::Validation(format!(
            "Missing Microsoft Visual C++ runtime: {}",
            missing.join(", ")
        )));
    }
    Ok(())
}

impl SpeechManager {
    pub(crate) fn ready_model(&self) -> AppResult<SpeechModel> {
        let status = self.status()?;
        let small = self
            .settings
            .read()
            .map_err(|_| AppError::Internal("Settings lock poisoned".into()))?
            .speech_model
            == "small";
        let id = status
            .models
            .iter()
            .filter(|m| m.installed)
            .max_by_key(|m| (m.id == SpeechModel::Small) == small)
            .ok_or(AppError::SpeechNotInstalled)?
            .id;
        check_runtime(&status.runtime_missing)?;
        Ok(id)
    }

    pub(crate) fn busy(&self) -> bool {
        self.recognition.try_lock().is_err()
    }

    pub async fn transcribe(
        &self,
        input: &Path,
        language: Option<&str>,
        ffmpeg: &Path,
        cancel: CancellationToken,
        on_progress: impl FnMut(u8) + Send,
    ) -> AppResult<Option<SpeechResult>> {
        let _lock = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AppError::Cancelled),
            _ = self.shutdown.cancelled() => return Err(AppError::Cancelled),
            guard = self.recognition.lock() => guard,
        };
        let token = cancel.child_token();
        let run = self.recognize(input, language, ffmpeg, &token, on_progress);
        tokio::pin!(run);
        tokio::select! {
            result = &mut run => result,
            _ = self.shutdown.cancelled() => {
                token.cancel();
                // Let ProcessSpec terminate and reap the job before dropping the work directory.
                run.await
            }
        }
    }

    async fn recognize(
        &self,
        input: &Path,
        language: Option<&str>,
        ffmpeg: &Path,
        token: &CancellationToken,
        mut progress: impl FnMut(u8) + Send,
    ) -> AppResult<Option<SpeechResult>> {
        let id = self.ready_model()?;
        if !input.is_file() || !ffmpeg.is_file() {
            return Err(AppError::Validation(
                "Expected a local media file and FFmpeg executable".into(),
            ));
        }
        let input = dunce::canonicalize(input)?;
        if let Some(needed) = estimated_wav_bytes(&input) {
            if needed > 44 + MAX_SECONDS * BYTES_PER_SECOND {
                return Err(AppError::Validation(
                    "Audio longer than 12 hours is not supported".into(),
                ));
            }
            if (self.free_space)(&self.root).is_some_and(|n| n < needed) {
                return Err(AppError::Validation(
                    "Not enough free space for the temporary WAV".into(),
                ));
            }
        }
        let dir = self.work_dir()?;
        let wav = dir.0.join("a.wav");
        // Limit decoded samples even for malformed inputs.
        let convert = ProcessSpec::new(ffmpeg)
            .args([
                "-nostdin",
                "-hide_banner",
                "-v",
                "error",
                "-protocol_whitelist",
                "file",
                "-i",
                &input.to_string_lossy(),
                "-map",
                "0:a:0",
                "-vn",
                "-sn",
                "-dn",
                "-ar",
                "16000",
                "-ac",
                "1",
                "-c:a",
                "pcm_s16le",
                "-t",
                &(MAX_SECONDS + 1).to_string(),
                "-map_metadata",
                "-1",
                "-fflags",
                "+bitexact",
                &wav.to_string_lossy(),
            ])
            .timeout(Duration::from_secs(3 * 3600))
            .max_captured_lines(16);
        progress(0);
        let output = run_command_capture(&convert, Some(token.clone())).await?;
        if !output.success {
            let error = output.stderr_text();
            if error.contains("matches no streams") || error.contains("does not contain any stream")
            {
                return Err(AppError::Validation(
                    "The media file has no audio stream".into(),
                ));
            }
            return Err(AppError::Process(format!(
                "Audio conversion failed: {error}"
            )));
        }
        // Bitexact mono PCM WAV with metadata disabled has a 44-byte RIFF header.
        let bytes = fs::metadata(&wav)?.len().saturating_sub(44);
        if bytes > MAX_SECONDS * BYTES_PER_SECOND {
            return Err(AppError::Validation(
                "Audio longer than 12 hours is not supported".into(),
            ));
        }
        if bytes == 0 {
            progress(100);
            return Ok(None);
        }
        progress(10);
        let base = format!(
            "tmp/{}/a",
            dir.0
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| AppError::Internal("Invalid work directory".into()))?
        );
        let threads =
            (std::thread::available_parallelism().map_or(1, usize::from) / 2).clamp(1, 16);
        let whisper = ProcessSpec::new(self.root.join(ENGINE).join(CLI))
            .cwd(&self.root)
            .args([
                "-m",
                &format!("models/{}", self.assets.model(id).name),
                "-f",
                &format!("{base}.wav"),
                "-l",
                language_code(language),
                "-t",
                &threads.to_string(),
                "-osrt",
                "-oj",
                "-of",
                &base,
                "-pp",
                "--vad",
                "-vm",
                &format!("models/{}", self.assets.vad.name),
            ])
            .timeout(Duration::from_secs(
                600 + 20 * bytes.div_ceil(BYTES_PER_SECOND),
            ))
            .max_captured_lines(16);
        check_runtime(&self.runtime_missing())?;
        let mut last = 10;
        let output = run_command_streaming(&whisper, Some(token.clone()), |line| {
            if line.stream == OutputStream::Stderr
                && let Some(raw) = line
                    .line
                    .strip_prefix("whisper_print_progress_callback: progress =")
                && let Some(raw) = raw.trim().strip_suffix('%')
                && let Ok(percent) = raw.trim().parse::<u16>()
            {
                let value = (10 + percent.min(100) * 90 / 100).min(99) as u8;
                if value > last {
                    last = value;
                    progress(value);
                }
            }
        })
        .await?;
        if !output.success {
            return Err(AppError::Process(format!(
                "Speech recognition failed: {}",
                output.stderr_text()
            )));
        }
        let _ = fs::remove_file(wav);
        let srt_path = dir.0.join("a.srt");
        let raw = fs::read(&srt_path)?;
        let text = String::from_utf8_lossy(&raw);
        if !has_text(&text) {
            progress(100);
            return Ok(None);
        }
        // A cue can end in the middle of a character. Keep the rest of the transcript.
        if let std::borrow::Cow::Owned(repaired) = &text {
            fs::write(&srt_path, repaired)?;
        }
        #[derive(serde::Deserialize)]
        struct Output {
            result: Detection,
        }
        #[derive(serde::Deserialize)]
        struct Detection {
            language: String,
        }
        let json = fs::File::open(dir.0.join("a.json"))?;
        let output: Output = serde_json::from_reader(std::io::BufReader::new(json))?;
        let language = output.result.language;
        if language.is_empty() {
            return Err(AppError::Process("Missing detected speech language".into()));
        }
        progress(100);
        Ok(Some(SpeechResult {
            srt_path,
            language,
            _dir: dir,
        }))
    }
}

#[cfg(test)]
#[test]
fn language_mapping_and_empty_cues() {
    for (input, expected) in [
        ("tr-TR", "tr"),
        ("EN_us", "en"),
        ("iw", "he"),
        ("FIL_ph", "tl"),
        ("nb-NO", "no"),
        ("haw", "haw"),
        ("../en", "auto"),
        ("xx", "auto"),
    ] {
        assert_eq!(language_code(Some(input)), expected);
    }
    assert_eq!(language_code(None), "auto");
    assert!(!has_text(
        "\u{feff}1\r\n00:00:01,000 --> 00:00:02,000\r\n \r\n"
    ));
    assert!(has_text("1\n00:00:01,000 --> 00:00:02,000\n42\n"));
}
