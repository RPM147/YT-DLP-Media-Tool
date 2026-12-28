use std::path::Path;

/// Available to this caller (including quotas), on the volume that will hold the output.
#[cfg(windows)]
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    for parent in dir.ancestors() {
        if !parent.try_exists().ok()? {
            continue;
        }
        let mut wide: Vec<u16> = parent.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return None;
        }
        // UNC shares require a trailing backslash.
        if !wide.ends_with(&[b'\\' as u16]) {
            wide.push(b'\\' as u16);
        }
        wide.push(0);
        let mut available = 0;
        // SAFETY: wide is NUL-terminated and available is writable for the call.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        return (ok != 0).then_some(available);
    }
    None
}

#[cfg(not(windows))]
pub fn free_space(_: &Path) -> Option<u64> {
    None
}

#[cfg(all(test, windows))]
#[test]
fn checks_existing_parent_for_future_output() {
    let root = tempfile::tempdir().unwrap();
    assert!(free_space(&root.path().join("missing").join("nested")).is_some());
}
