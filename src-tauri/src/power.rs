use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use crate::error::AppResult;

pub trait PowerBackend: Send + Sync {
    fn set_sleep_prevented(&self, prevented: bool);
    fn request_system_sleep(&self) -> AppResult<()>;
}

#[cfg(windows)]
pub struct WindowsPowerBackend;

#[cfg(windows)]
impl PowerBackend for WindowsPowerBackend {
    fn set_sleep_prevented(&self, prevented: bool) {
        use windows_sys::Win32::System::Power::{
            ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
        };
        let flags = if prevented {
            ES_CONTINUOUS | ES_SYSTEM_REQUIRED
        } else {
            ES_CONTINUOUS
        };
        // SAFETY: The worker owns this thread's execution state for its entire lifetime.
        if unsafe { SetThreadExecutionState(flags) } == 0 {
            eprintln!(
                "SetThreadExecutionState failed: {}",
                std::io::Error::last_os_error()
            );
        }
    }

    fn request_system_sleep(&self) -> AppResult<()> {
        use windows_sys::Win32::System::Power::SetSuspendState;
        // SAFETY: No pointers. Request normal sleep, preserving wake events.
        if unsafe { SetSuspendState(0, 0, 0) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
}

#[cfg(not(windows))]
pub struct NoopPowerBackend;

#[cfg(not(windows))]
impl PowerBackend for NoopPowerBackend {
    fn set_sleep_prevented(&self, _: bool) {}
    fn request_system_sleep(&self) -> AppResult<()> {
        Ok(())
    }
}

#[cfg(not(windows))]
use NoopPowerBackend as NativeBackend;
#[cfg(windows)]
use WindowsPowerBackend as NativeBackend;

pub fn request_system_sleep_native() -> AppResult<()> {
    NativeBackend.request_system_sleep()
}

struct State {
    count: usize,
    enabled: bool,
    preventing: bool,
}

struct Inner {
    state: Mutex<State>,
    backend: Arc<dyn PowerBackend>,
    tx: mpsc::Sender<(bool, mpsc::Sender<()>)>,
}

impl Inner {
    fn update(&self, change: impl FnOnce(&mut State)) {
        // Serialize the update and acknowledgement together. The worker never takes this lock.
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        change(&mut state);
        let desired = state.enabled && state.count > 0;
        if desired != state.preventing {
            let (ack, done) = mpsc::channel();
            if self.tx.send((desired, ack)).is_err() || done.recv().is_err() {
                state.preventing = false;
                eprintln!("Sleep inhibitor worker stopped unexpectedly");
                return;
            }
            state.preventing = desired;
        }
    }
}

pub struct SleepInhibitor(Arc<Inner>);

#[must_use]
pub struct SleepGuard(Arc<Inner>);

impl Drop for SleepGuard {
    fn drop(&mut self) {
        self.0.update(|state| state.count -= 1);
    }
}

impl SleepInhibitor {
    pub fn new(enabled: bool) -> AppResult<Self> {
        Self::with_backend(Arc::new(NativeBackend), enabled)
    }

    pub fn with_backend(backend: Arc<dyn PowerBackend>, enabled: bool) -> AppResult<Self> {
        let (tx, rx) = mpsc::channel::<(bool, mpsc::Sender<()>)>();
        let worker = backend.clone();
        // Guards own Inner too. The final release is acknowledged before the sender closes.
        thread::Builder::new()
            .name("rpms-sleep-inhibitor".into())
            .spawn(move || {
                for (prevented, ack) in rx {
                    worker.set_sleep_prevented(prevented);
                    let _ = ack.send(());
                }
            })?;
        Ok(Self(Arc::new(Inner {
            state: Mutex::new(State {
                count: 0,
                enabled,
                preventing: false,
            }),
            backend,
            tx,
        })))
    }

    pub fn acquire(&self) -> SleepGuard {
        self.0.update(|state| state.count += 1);
        SleepGuard(self.0.clone())
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.0.update(|state| state.enabled = enabled);
    }

    pub fn active_count(&self) -> usize {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner()).count
    }

    pub fn is_preventing_sleep(&self) -> bool {
        self.0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .preventing
    }

    pub fn request_system_sleep(&self) -> AppResult<()> {
        self.0.backend.request_system_sleep()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Mock(Mutex<Vec<(bool, thread::ThreadId)>>);
    impl PowerBackend for Mock {
        fn set_sleep_prevented(&self, prevented: bool) {
            assert_eq!(thread::current().name(), Some("rpms-sleep-inhibitor"));
            self.0
                .lock()
                .unwrap()
                .push((prevented, thread::current().id()));
        }
        fn request_system_sleep(&self) -> AppResult<()> {
            Err(crate::error::AppError::Internal("mock sleep".into()))
        }
    }

    #[test]
    fn guards_share_one_worker_and_release_after_owner_drops() {
        let mock = Arc::new(Mock::default());
        let power = SleepInhibitor::with_backend(mock.clone(), true).unwrap();
        assert_eq!(power.active_count(), 0);
        let a = power.acquire();
        assert_eq!(power.active_count(), 1);
        let b = power.acquire();
        assert_eq!(power.active_count(), 2);
        thread::spawn(move || drop(a)).join().unwrap();
        assert_eq!(power.active_count(), 1);
        assert!(power.is_preventing_sleep());
        drop(b);
        assert_eq!(power.active_count(), 0);
        assert!(!power.is_preventing_sleep());
        let last = power.acquire();
        drop(power);
        drop(last);
        let log = mock.0.lock().unwrap();
        let worker = log[0].1;
        assert_ne!(worker, thread::current().id());
        assert_eq!(*log, [true, false, true, false].map(|v| (v, worker)));
    }

    #[test]
    fn toggles_are_synchronous_and_sleep_errors_propagate() {
        let mock = Arc::new(Mock::default());
        let power = SleepInhibitor::with_backend(mock.clone(), false).unwrap();
        let guard = power.acquire();
        assert!(!power.is_preventing_sleep());
        power.set_enabled(true);
        power.set_enabled(true);
        assert!(power.is_preventing_sleep());
        power.set_enabled(false);
        assert!(!power.is_preventing_sleep());
        drop(guard);
        power.set_enabled(true);
        assert_eq!(mock.0.lock().unwrap().len(), 2);
        assert!(
            power
                .request_system_sleep()
                .unwrap_err()
                .to_string()
                .contains("mock sleep")
        );
    }
}
