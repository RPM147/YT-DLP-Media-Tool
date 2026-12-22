use super::{AppError, AppResult, StudioOutputFile};
use std::path::{Path, PathBuf};
use std::{fs, io};
use uuid::Uuid;

const MEDIA_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "webm", "mov", "m4v", "avi", "ts", "m2ts", "flv", "mp3", "m4a", "mka", "aac",
    "flac", "wav", "opus", "ogg", "oga",
];

fn checked_path(raw: &str) -> AppResult<&Path> {
    let s = raw.trim();
    let rest = match s.as_bytes() {
        [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => &s[2..],
        _ => s,
    };
    let device_prefix: String = s
        .chars()
        .take(4)
        .map(|c| if c == '/' { '\\' } else { c })
        .collect();
    if s.is_empty()
        || raw.contains(char::is_control)
        || rest.contains(':')
        || s.split(['/', '\\']).any(|part| part.trim_end() == "..")
        || device_prefix == r"\\.\"
        || device_prefix == r"\\?\"
    {
        return Err(AppError::Validation("Invalid local media path".into()));
    }
    Ok(Path::new(s))
}

pub fn validate_media_input_path(raw: &str) -> AppResult<PathBuf> {
    let path = dunce::canonicalize(checked_path(raw)?)?;
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    if !path.is_file()
        || !MEDIA_EXTENSIONS
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(ext))
    {
        return Err(AppError::Validation(
            "Expected a supported media file".into(),
        ));
    }
    Ok(path)
}

pub fn validate_subtitle_input_path(raw: &str) -> AppResult<PathBuf> {
    let path = dunce::canonicalize(checked_path(raw)?)?;
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default();
    if !path.is_file()
        || !["srt", "vtt", "ass"]
            .iter()
            .any(|e| e.eq_ignore_ascii_case(ext))
    {
        return Err(AppError::Validation(
            "Expected an SRT, VTT or ASS subtitle file".into(),
        ));
    }
    Ok(path)
}

pub fn escape_concat_path(path: &Path) -> AppResult<String> {
    let raw = path
        .to_str()
        .filter(|s| !s.contains(char::is_control))
        .ok_or_else(|| AppError::Validation("Invalid concat input path".into()))?;
    Ok(raw.replace('\\', "/").replace('\'', r"'\''"))
}

pub fn validate_output_dir(raw: Option<&str>, fallback_parent: &Path) -> AppResult<PathBuf> {
    let dir = match raw {
        Some(s) if !s.trim().is_empty() => {
            let path = checked_path(s)?;
            if !path.is_absolute() {
                return Err(AppError::Validation(
                    "Output directory must be an absolute path".into(),
                ));
            }
            fs::create_dir_all(path)?;
            path
        }
        _ => fallback_parent,
    };
    let dir = dunce::canonicalize(dir)?;
    if !dir.is_dir() {
        return Err(AppError::Validation("Expected an output directory".into()));
    }
    Ok(dir)
}

fn reserved(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || matches!(
        base.as_bytes(),
        [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
    )
}

pub fn sanitize_windows_filename(raw: &str, fallback: &str, max_chars: usize) -> String {
    let clean = |value: &str| {
        let name = value
            .replace(|c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c), "_")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let mut name = name
            .chars()
            .take(max_chars)
            .collect::<String>()
            .trim_end_matches([' ', '.'])
            .to_owned();
        if reserved(&name) {
            name.insert(0, '_');
            name = name
                .chars()
                .take(max_chars)
                .collect::<String>()
                .trim_end_matches([' ', '.'])
                .to_owned();
        }
        name
    };
    let name = clean(raw);
    if name.is_empty() {
        clean(fallback)
    } else {
        name
    }
}

// Unlike fs::rename, this atomic rename cannot replace a concurrently created target.
#[cfg(windows)]
fn publish(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (from, to) = (wide(from), wide(to));
    // SAFETY: Both paths are NUL-terminated UTF-16 buffers alive through the call.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn publish(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)
}

pub(super) struct PartFileGuard {
    pub path: PathBuf,
    armed: bool,
}

impl PartFileGuard {
    // Claim the name and publish in one operation. A concurrent winner simply
    // advances this job to the next suffix without discarding its encode.
    fn allocate_unique_output_path(
        &self,
        dir: &Path,
        stem: &str,
        ext: &str,
        inputs: &[&Path],
    ) -> AppResult<PathBuf> {
        for n in 1..=10000 {
            let file = if n == 1 {
                format!("{stem}.{ext}")
            } else {
                format!("{stem} ({n}).{ext}")
            };
            let candidate = dir.join(file);
            if inputs.iter().any(|input| {
                candidate == *input
                    || candidate
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&input.to_string_lossy())
            }) || candidate.try_exists()?
            {
                continue;
            }
            match publish(&self.path, &candidate) {
                Ok(()) => return Ok(candidate),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err.into()),
            }
        }
        Err(AppError::Validation("No free output filename".into()))
    }

    pub fn new(dir: &Path, stem: &str, ext: &str) -> AppResult<Self> {
        let prefix: String = stem.chars().take(32).collect();
        let path = dir.join(format!(
            ".{prefix}.{}.part.{ext}",
            &Uuid::new_v4().simple().to_string()[..16]
        ));
        fs::File::create_new(&path)?;
        Ok(Self { path, armed: true })
    }

    pub fn finish(
        self,
        input: &Path,
        stem: &str,
        ext: &str,
        title: Option<String>,
    ) -> AppResult<StudioOutputFile> {
        self.finish_excluding(&[input], stem, ext, title)
    }

    pub fn finish_excluding(
        mut self,
        inputs: &[&Path],
        stem: &str,
        ext: &str,
        title: Option<String>,
    ) -> AppResult<StudioOutputFile> {
        let size_bytes = fs::metadata(&self.path)?.len();
        if size_bytes == 0 {
            return Err(AppError::Process("FFmpeg produced an empty file".into()));
        }
        let dir = super::parent(&self.path)?;
        let target = self.allocate_unique_output_path(dir, stem, ext, inputs)?;
        self.armed = false;
        Ok(StudioOutputFile {
            file_name: target
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            path: target.display().to_string(),
            size_bytes,
            title,
        })
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(super) struct TempDirGuard(pub PathBuf);
impl TempDirGuard {
    pub fn new(data_dir: &Path, id: &str) -> AppResult<Self> {
        let root = data_dir.join("studio-tmp");
        fs::create_dir_all(&root)?;
        let dir = root.join(id);
        // Never acquire ownership of (or later delete) a pre-existing directory.
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
