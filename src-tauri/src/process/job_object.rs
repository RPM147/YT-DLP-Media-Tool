use tokio::process::{Child, Command};

use crate::error::{AppError, AppResult};

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    const STILL_ACTIVE: u32 = 259;

    /// RAII wrapper around a Win32 Job Object configured with
    /// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so every child and descendant process
    /// is terminated automatically when cancelled or dropped.
    pub struct ProcessGuard {
        handle: HANDLE,
    }

    // SAFETY: Win32 kernel HANDLE values are process-global and `ProcessGuard`
    // only mutates its own `handle` field via `&mut self` / `Drop`.
    unsafe impl Send for ProcessGuard {}

    impl ProcessGuard {
        pub fn new() -> AppResult<Self> {
            let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                let err = std::io::Error::last_os_error();
                return Err(AppError::Process(format!("CreateJobObjectW failed: {err}")));
            }

            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            let ok = unsafe {
                SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast::<c_void>(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                let err = std::io::Error::last_os_error();
                unsafe { CloseHandle(handle) };
                return Err(AppError::Process(format!(
                    "SetInformationJobObject failed: {err}"
                )));
            }

            Ok(Self { handle })
        }

        pub fn configure_command(cmd: &mut Command, no_window: bool) {
            if no_window {
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
        }

        pub fn configure_std_command(cmd: &mut std::process::Command, no_window: bool) {
            use std::os::windows::process::CommandExt;
            if no_window {
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
        }

        pub fn assign_child(&mut self, child: &Child) -> AppResult<()> {
            if self.handle.is_null() {
                return Err(AppError::Process(
                    "Cannot assign child to closed Job Object".to_string(),
                ));
            }

            let Some(raw) = child.raw_handle() else {
                return Ok(());
            };
            let process_handle = raw as HANDLE;

            let ok = unsafe { AssignProcessToJobObject(self.handle, process_handle) };
            if ok != 0 {
                return Ok(());
            }

            let err = std::io::Error::last_os_error();

            // If the process already exited before assignment ran, there is nothing left to guard.
            let mut exit_code: u32 = 0;
            let got_exit = unsafe { GetExitCodeProcess(process_handle, &raw mut exit_code) };
            if got_exit != 0 && exit_code != STILL_ACTIVE {
                return Ok(());
            }

            Err(AppError::Process(format!(
                "AssignProcessToJobObject failed: {err}"
            )))
        }

        pub fn terminate(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    let _ = TerminateJobObject(self.handle, 1);
                    let _ = CloseHandle(self.handle);
                }
                self.handle = ptr::null_mut();
            }
        }

        /// No-op on Windows: Job Object handles are kernel-referenced (immune to PID reuse)
        /// and closing on Drop still guarantees cleanup of any stray descendant processes.
        pub fn disarm(&mut self) {}
    }

    impl Drop for ProcessGuard {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // Closing the handle triggers JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE in the kernel,
                // guaranteeing the whole process tree dies even on unexpected drops/panics.
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
                self.handle = ptr::null_mut();
            }
        }
    }

    pub fn is_process_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let handle = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if !handle.is_null() {
            let wait_state = unsafe { WaitForSingleObject(handle, 0) };
            unsafe {
                let _ = CloseHandle(handle);
            }
            return wait_state == WAIT_TIMEOUT;
        }

        // Fall back to query-only access if SYNCHRONIZE is denied by ACLs.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return unsafe { GetLastError() == ERROR_ACCESS_DENIED };
        }
        let mut exit_code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(handle, &raw mut exit_code) };
        unsafe {
            let _ = CloseHandle(handle);
        }
        ok != 0 && exit_code == STILL_ACTIVE
    }
}

#[cfg(unix)]
mod platform {
    use super::*;

    /// Unix fallback process-tree guard backed by process groups (`pgid`).
    pub struct ProcessGuard {
        pgid: Option<i32>,
    }

    impl ProcessGuard {
        pub fn new() -> AppResult<Self> {
            Ok(Self { pgid: None })
        }

        pub fn configure_command(cmd: &mut Command, _no_window: bool) {
            // Place the child in its own process group (pgid == child pid).
            cmd.process_group(0);
        }

        pub fn configure_std_command(cmd: &mut std::process::Command, _no_window: bool) {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        pub fn assign_child(&mut self, child: &Child) -> AppResult<()> {
            if let Some(pid) = child.id() {
                self.pgid = i32::try_from(pid).ok();
            }
            Ok(())
        }

        pub fn terminate(&mut self) {
            if let Some(pgid) = self.pgid.take() {
                unsafe {
                    let _ = libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }

        /// Disarms the Unix process-group guard after the child has been waited/reaped
        /// cleanly so a later `Drop` cannot signal a recycled PID.
        pub fn disarm(&mut self) {
            self.pgid = None;
        }
    }

    impl Drop for ProcessGuard {
        fn drop(&mut self) {
            self.terminate();
        }
    }

    pub fn is_process_alive(pid: u32) -> bool {
        let Ok(pid_i32) = i32::try_from(pid) else {
            return false;
        };
        if pid_i32 <= 0 {
            return false;
        }
        let rc = unsafe { libc::kill(pid_i32, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

pub use platform::{ProcessGuard, is_process_alive};
