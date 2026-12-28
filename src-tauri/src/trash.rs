use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

use crate::error::{AppError, AppResult};
use crate::storage::db::Database;
use crate::ytdlp::models::is_media_or_subtitle_extension;

pub(crate) fn check_history_files(db: &Database, ids: Vec<String>) -> AppResult<Vec<String>> {
    if ids.len() > 1000 {
        return Err(AppError::Validation(
            "At most 1000 history IDs can be checked.".into(),
        ));
    }
    let mut missing = Vec::new();
    for id in ids {
        if let Some(path) = db.get_history_entry(&id)?.and_then(|row| row.file_path)
            && fs::metadata(path).is_err_and(|err| err.kind() == ErrorKind::NotFound)
        {
            missing.push(id);
        }
    }
    Ok(missing)
}

pub(crate) fn remove_history_entry(
    db: &Database,
    id: &str,
    trash_file: bool,
    trash: impl FnOnce(&Path) -> AppResult<()>,
) -> AppResult<bool> {
    if trash_file && let Some(path) = db.get_history_entry(id)?.and_then(|row| row.file_path) {
        trash_if_present(&path, trash)?;
    }
    db.delete_history_entry(id)
}

fn trash_if_present(raw: &str, trash: impl FnOnce(&Path) -> AppResult<()>) -> AppResult<()> {
    let path = Path::new(raw);
    if !path.is_absolute() || raw.contains('\0') {
        return Err(AppError::Validation("Invalid history file path.".into()));
    }
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(AppError::Validation(format!(
                "Cannot inspect history file: {err}"
            )));
        }
    };
    #[cfg(windows)]
    {
        use std::path::Component;
        // A named NTFS stream can give a non-media file an apparent media extension.
        if path.components().any(
            |part| matches!(part, Component::Normal(name) if name.to_string_lossy().contains(':')),
        ) {
            return Err(AppError::Validation(
                "Cannot recycle a named stream.".into(),
            ));
        }
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    // is_file() is false for links and junctions, but true for OneDrive files, which are reparse
    // points too.
    if !metadata.is_file() || !is_media_or_subtitle_extension(ext) {
        return Err(AppError::Validation(
            "Only regular media or subtitle files can be recycled.".into(),
        ));
    }
    trash(path)?;
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
        Ok(_) => {
            Err(io::Error::other("The file still exists after the Recycle Bin operation.").into())
        }
    }
}

#[cfg(windows)]
pub(crate) fn recycle(path: &Path) -> AppResult<()> {
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, FOF_WANTNUKEWARNING,
        SHFILEOPSTRUCTW, SHFileOperationW,
    };

    // The shell interprets wildcards and a NUL-separated list of source paths.
    let source = path
        .to_str()
        .filter(|s| !s.contains(['\0', '*', '?']))
        .ok_or_else(|| AppError::Validation("Invalid Recycle Bin path.".into()))?;
    let mut from: Vec<u16> = source.replace('/', "\\").encode_utf16().collect();
    from.extend([0, 0]);
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_SILENT) as u16,
        // SAFETY: The remaining fields are optional pointers, handles and output flags.
        ..unsafe { std::mem::zeroed() }
    };
    // SAFETY: The double-NUL-terminated buffer stays alive for this synchronous call.
    let result = unsafe { SHFileOperationW(&mut operation) };
    if operation.fAnyOperationsAborted != 0 {
        return Err(AppError::Cancelled);
    }
    if result != 0 {
        return Err(io::Error::other(format!(
            "Windows could not move the file to the Recycle Bin (shell error {result:#x})."
        ))
        .into());
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn recycle(_: &Path) -> AppResult<()> {
    Err(AppError::Validation(
        "The Recycle Bin is only supported on Windows.".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::db::NewHistoryEntry;
    use tempfile::tempdir;

    fn add(db: &Database, path: Option<&Path>) -> String {
        db.add_history_entry(
            &NewHistoryEntry {
                title: "Clip".into(),
                url: "https://example.org/clip".into(),
                ext: "mp4".into(),
                size_mb: 1.0,
                output_dir: String::new(),
                file_path: path.map(|p| p.to_string_lossy().into_owned()),
                created_at: None,
            },
            None,
        )
        .unwrap()
        .id
    }

    fn unexpected(_: &Path) -> AppResult<()> {
        panic!("trash must not be called")
    }

    #[test]
    fn row_only_and_absent_files_skip_trash() {
        let db = Database::open_in_memory().unwrap();
        let dir = tempdir().unwrap();
        let file = dir.path().join("clip.mp4");
        fs::write(&file, b"clip").unwrap();
        let id = add(&db, Some(&file));
        assert!(remove_history_entry(&db, &id, false, unexpected).unwrap());
        assert!(file.exists());
        assert!(!remove_history_entry(&db, &id, true, unexpected).unwrap());
        for path in [None, Some(dir.path().join("missing.mp4"))] {
            let id = add(&db, path.as_deref());
            assert!(remove_history_entry(&db, &id, true, unexpected).unwrap());
            assert!(db.get_history_entry(&id).unwrap().is_none());
        }
    }

    #[test]
    fn removes_row_only_after_trash_moves_the_file() {
        let db = Database::open_in_memory().unwrap();
        let dir = tempdir().unwrap();
        let file = dir.path().join("İstanbul.MP4");
        let subtitle = file.with_extension("srt");
        fs::write(&file, b"clip").unwrap();
        fs::write(&subtitle, b"text").unwrap();
        let id = add(&db, Some(&file));
        let remove =
            |trash: fn(&Path) -> AppResult<()>| remove_history_entry(&db, &id, true, trash);
        assert!(matches!(
            remove(|_| Err(io::Error::other("failed").into())),
            Err(AppError::Io(_))
        ));
        assert!(db.get_history_entry(&id).unwrap().is_some());
        assert!(matches!(
            remove(|_| Err(AppError::Cancelled)),
            Err(AppError::Cancelled)
        ));
        assert!(db.get_history_entry(&id).unwrap().is_some());
        assert!(matches!(remove(|_| Ok(())), Err(AppError::Io(_))));
        assert!(db.get_history_entry(&id).unwrap().is_some());
        assert!(
            remove_history_entry(&db, &id, true, |path| {
                assert_eq!(path, file);
                assert!(db.get_history_entry(&id).unwrap().is_some());
                fs::rename(path, dir.path().join("fake-bin"))?;
                Ok(())
            })
            .unwrap()
        );
        assert!(db.get_history_entry(&id).unwrap().is_none());
        assert!(subtitle.exists());
    }

    #[test]
    fn invalid_paths_keep_rows() {
        let db = Database::open_in_memory().unwrap();
        let dir = tempdir().unwrap();
        let folder = dir.path().join("folder.mp4");
        fs::create_dir(&folder).unwrap();
        let exe = dir.path().join("clip.mp4.exe");
        fs::write(&exe, b"sample").unwrap();
        let report = dir.path().join("report.json");
        fs::write(&report, b"{}").unwrap();
        let mut paths = vec![
            folder,
            exe,
            report,
            "relative.mp4".into(),
            dir.path().join("a\0b.mp4"),
        ];
        let target = dir.path().join("target.mp4");
        fs::write(&target, b"sample").unwrap();
        let link = dir.path().join("link.mp4");
        #[cfg(unix)]
        use std::os::unix::fs::symlink as symlink_file;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file;
        match symlink_file(&target, &link) {
            Ok(()) => paths.push(link),
            Err(err)
                if err.kind() == ErrorKind::PermissionDenied
                    || err.raw_os_error() == Some(1314) =>
            {
                eprintln!("Symlink creation unavailable: {err}");
            }
            Err(err) => panic!("Cannot create test symlink: {err}"),
        }
        for path in paths {
            let id = add(&db, Some(&path));
            assert!(matches!(
                remove_history_entry(&db, &id, true, unexpected),
                Err(AppError::Validation(_))
            ));
            assert!(db.get_history_entry(&id).unwrap().is_some());
        }
    }

    #[test]
    fn only_not_found_is_missing_and_input_is_bounded() {
        let db = Database::open_in_memory().unwrap();
        let dir = tempdir().unwrap();
        let file = dir.path().join("clip.mp4");
        fs::write(&file, b"clip").unwrap();
        let missing = add(&db, Some(&dir.path().join("gone.srt")));
        let ids = vec![
            add(&db, Some(&file)),
            missing.clone(),
            add(&db, None),
            "unknown".into(),
            add(&db, Some(&dir.path().join("invalid\0.mp4"))),
        ];
        assert_eq!(check_history_files(&db, ids).unwrap(), [missing]);
        assert!(matches!(
            check_history_files(&db, vec![String::new(); 1001]),
            Err(AppError::Validation(_))
        ));
    }
}
