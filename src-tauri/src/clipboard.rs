//! Opt-in, memory-only detection. Never log clipboard contents or send them to storage.
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, AppResult};
use crate::queue::normalize_queue_url;
use crate::storage::AppSettings;
use crate::tray::{OsIntegrationSink, format_clipboard_detected_notification};

const MAX_URL_BYTES: usize = 2048;
const MEDIA_HOSTS: &[&str] = &[
    "youtube.com",
    "youtu.be",
    "vimeo.com",
    "twitch.tv",
    "soundcloud.com",
    "dailymotion.com",
    "x.com",
    "twitter.com",
    "tiktok.com",
    "instagram.com",
    "facebook.com",
    "fb.watch",
    "reddit.com",
    "bandcamp.com",
    "bilibili.com",
    "rumble.com",
    "kick.com",
    "odysee.com",
];

pub trait ClipboardBackend: Send + Sync {
    fn sequence_number(&self) -> u32;
    fn read_unicode_text(&self, max_chars: usize) -> Option<String>;
}

#[cfg(windows)]
pub struct WindowsClipboardBackend;

#[cfg(windows)]
impl ClipboardBackend for WindowsClipboardBackend {
    fn sequence_number(&self) -> u32 {
        unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }
    }

    fn read_unicode_text(&self, max_chars: usize) -> Option<String> {
        use windows_sys::Win32::Foundation::HGLOBAL;
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        };
        use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

        const CF_UNICODETEXT: u32 = 13;
        struct OpenClipboardGuard;
        impl Drop for OpenClipboardGuard {
            fn drop(&mut self) {
                unsafe {
                    CloseClipboard();
                }
            }
        }
        struct LockedMemory(HGLOBAL);
        impl Drop for LockedMemory {
            fn drop(&mut self) {
                unsafe {
                    GlobalUnlock(self.0);
                }
            }
        }

        // SAFETY: Both guards live on this thread. The lock outlives the borrowed
        // UTF-16 data and is released before closing the clipboard. GlobalSize
        // bounds the scan even if the producer omitted the NUL terminator.
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return None;
            }
            let _open = OpenClipboardGuard;
            if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
                return None;
            }
            let handle = GetClipboardData(CF_UNICODETEXT);
            if handle.is_null() {
                return None;
            }
            let ptr = GlobalLock(handle).cast::<u16>();
            if ptr.is_null() {
                return None;
            }
            let _lock = LockedMemory(handle);
            let units = (GlobalSize(handle) / 2).min(max_chars.saturating_add(1));
            if !ptr.is_aligned() || units > isize::MAX as usize / 2 {
                return None;
            }
            let buf = std::slice::from_raw_parts(ptr, units);
            let len = buf.iter().position(|&unit| unit == 0)?;
            String::from_utf16(&buf[..len])
                .ok()
                .filter(|s| !s.is_empty())
        }
    }
}

#[cfg(not(windows))]
pub struct NoopClipboardBackend;
#[cfg(not(windows))]
impl ClipboardBackend for NoopClipboardBackend {
    fn sequence_number(&self) -> u32 {
        0
    }
    fn read_unicode_text(&self, _: usize) -> Option<String> {
        None
    }
}

pub fn extract_supported_media_url(raw: &str) -> Option<(String, String)> {
    if raw.len() > MAX_URL_BYTES || raw.chars().any(char::is_control) {
        return None;
    }
    let text = raw.trim();
    if text.chars().any(char::is_whitespace) || text.contains('\\') {
        return None;
    }
    let parsed = url::Url::parse(text).ok()?;
    let host = parsed.host_str()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !MEDIA_HOSTS.iter().any(|&domain| {
            host == domain
                || host
                    .strip_suffix(domain)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
        || (parsed.path().trim_matches('/').is_empty() && parsed.query().is_none_or(str::is_empty))
    {
        return None;
    }
    Some((
        crate::ytdlp::args::validate_media_url(text).ok()?,
        host.to_owned(),
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ClipboardEvent {
    StatusChanged { enabled: bool },
    MediaUrlDetected { url: String, host: String },
}

type SharedSink = Arc<RwLock<Arc<dyn OsIntegrationSink>>>;

pub struct ClipboardWatcher {
    backend: Arc<dyn ClipboardBackend>,
    settings: Arc<RwLock<AppSettings>>,
    os_sink: SharedSink,
    interval: Duration,
    active: Arc<Mutex<Option<CancellationToken>>>,
    events: broadcast::Sender<ClipboardEvent>,
}

impl ClipboardWatcher {
    pub fn new(settings: Arc<RwLock<AppSettings>>, os_sink: SharedSink) -> Arc<Self> {
        #[cfg(windows)]
        let backend = WindowsClipboardBackend;
        #[cfg(not(windows))]
        let backend = NoopClipboardBackend;
        Self::with_backend(
            Arc::new(backend),
            settings,
            os_sink,
            Duration::from_millis(750),
        )
    }

    pub fn with_backend(
        backend: Arc<dyn ClipboardBackend>,
        settings: Arc<RwLock<AppSettings>>,
        os_sink: SharedSink,
        poll_interval: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            backend,
            settings,
            os_sink,
            interval: poll_interval,
            active: Arc::default(),
            events: broadcast::channel(32).0,
        })
    }

    pub fn set_enabled(&self, enabled: bool) {
        let Ok(mut active) = self.active.lock() else {
            return;
        };
        if !enabled {
            if let Some(token) = active.take() {
                token.cancel();
            }
            let _ = self.events.send(ClipboardEvent::StatusChanged { enabled });
            return;
        }
        if active.is_some() {
            return;
        }
        let backend = self.backend.clone();
        let mut sequence = backend.sequence_number();
        let token = CancellationToken::new();
        *active = Some(token.clone());
        let _ = self.events.send(ClipboardEvent::StatusChanged { enabled });
        let (settings, sink, events) = (
            self.settings.clone(),
            self.os_sink.clone(),
            self.events.clone(),
        );
        let interval = self.interval;
        let state = self.active.clone();
        tauri::async_runtime::spawn(async move {
            let mut last_emitted_key = None;
            loop {
                tokio::select! {
                    biased;
                    _ = token.cancelled() => break,
                    _ = tokio::time::sleep(interval) => {}
                }
                let next = backend.sequence_number();
                if next == sequence || next == 0 {
                    continue;
                }
                sequence = next;
                if token.is_cancelled() {
                    break;
                }
                let Some((url, host)) = backend
                    .read_unicode_text(MAX_URL_BYTES)
                    .and_then(|raw| extract_supported_media_url(&raw))
                else {
                    continue;
                };
                let key = normalize_queue_url(&url);
                if last_emitted_key.as_ref() == Some(&key) {
                    continue;
                }
                {
                    // Serialize publication with disable/re-enable, without calling
                    // window APIs or taking the settings lock under the state lock.
                    let Ok(_guard) = state.lock() else { break };
                    if token.is_cancelled() {
                        break;
                    }
                    last_emitted_key = Some(key);
                    let _ = events.send(ClipboardEvent::MediaUrlDetected {
                        url,
                        host: host.clone(),
                    });
                }
                let language = settings
                    .read()
                    .ok()
                    .and_then(|s| s.notify_on_complete.then_some(s.language));
                if let Some(language) = language
                    && let Ok(sink) = sink.read().map(|s| s.clone())
                    && !sink.is_main_window_visible()
                    && !token.is_cancelled()
                {
                    let (title, body) = format_clipboard_detected_notification(language, &host);
                    sink.notify(&title, &body);
                }
            }
        });
    }

    pub fn attach_channel(&self, channel: Channel<ClipboardEvent>) -> AppResult<bool> {
        let (enabled, mut rx) = {
            let active = self
                .active
                .lock()
                .map_err(|_| AppError::Internal("Clipboard watcher lock poisoned".into()))?;
            (active.is_some(), self.events.subscribe())
        };
        channel
            .send(ClipboardEvent::StatusChanged { enabled })
            .map_err(|_| AppError::Internal("Clipboard channel closed".into()))?;
        tauri::async_runtime::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        if channel.send(event).is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Ok(enabled)
    }

    pub fn stop(&self) {
        self.set_enabled(false);
    }
}

impl Drop for ClipboardWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::AppLanguage;
    use crate::tray::TaskbarProgressUpdate;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
    use tokio::time::{sleep, timeout};

    #[derive(Default)]
    struct MockClipboardBackend {
        seq: AtomicU32,
        polls: AtomicU32,
        reads: AtomicU32,
        text: Mutex<String>,
    }

    impl MockClipboardBackend {
        fn copy(&self, text: &str) {
            *self.text.lock().unwrap() = text.into();
            self.seq.fetch_add(1, SeqCst);
        }
    }

    impl ClipboardBackend for MockClipboardBackend {
        fn sequence_number(&self) -> u32 {
            self.polls.fetch_add(1, SeqCst);
            self.seq.load(SeqCst)
        }
        fn read_unicode_text(&self, max: usize) -> Option<String> {
            assert_eq!(max, 2048);
            let value = self.text.lock().unwrap().clone();
            self.reads.fetch_add(1, SeqCst);
            Some(value)
        }
    }
    #[derive(Default)]
    struct Sink {
        visible: AtomicBool,
        notifications: Mutex<Vec<String>>,
    }
    impl OsIntegrationSink for Sink {
        fn is_main_window_visible(&self) -> bool {
            self.visible.load(SeqCst)
        }
        fn notify(&self, title: &str, body: &str) {
            self.notifications
                .lock()
                .unwrap()
                .push(format!("{title} {body}"));
        }
        fn set_taskbar_progress(&self, _: TaskbarProgressUpdate) {}
        fn sync_tray_state(&self, _: bool, _: AppLanguage) {}
        fn sync_window_visibility(&self, _: bool, _: bool, _: AppLanguage) {}
    }

    #[test]
    fn url_policy() {
        for host in MEDIA_HOSTS {
            assert!(extract_supported_media_url(&format!(" https://{host}/a ")).is_some());
        }
        assert_eq!(
            extract_supported_media_url("http://M.YouTube.com/?v=x")
                .unwrap()
                .1,
            "m.youtube.com"
        );
        for bad in [
            "https://youtube.com/",
            "https://youtube.com?#fragment",
            "https://youtu.be",
            "ftp://vimeo.com/x",
            "https://fakevimeo.com/x",
            "https://youtube.com.evil.org/x",
            "https://user@youtu.be/1",
            "https://:pass@youtu.be/x",
            "https://x.com/a b",
            "https://x.com/a\n",
            "https://x.com/a\rmore",
            "\thttps://x.com/a",
            "https://x.com/a\0",
            &format!("https://x.com/{}", "x".repeat(2048)),
        ] {
            assert!(extract_supported_media_url(bad).is_none());
        }
    }

    async fn wait_for(condition: impl Fn() -> bool) {
        timeout(Duration::from_secs(3), async {
            while !condition() {
                sleep(Duration::from_millis(3)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn channel_receives_initial_status_then_only_new_links() {
        let backend = Arc::new(MockClipboardBackend::default());
        let watcher = ClipboardWatcher::with_backend(
            backend.clone(),
            Arc::new(RwLock::new(AppSettings::default())),
            Arc::new(RwLock::new(Arc::new(crate::tray::NoopOsSink))),
            Duration::from_millis(5),
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<serde_json::Value>();
        let channel = Channel::new(move |body| {
            let tauri::ipc::InvokeResponseBody::Json(raw) = body else {
                panic!("expected JSON")
            };
            let _ = tx.send(serde_json::from_str(&raw).unwrap());
            Ok(())
        });
        assert!(!watcher.attach_channel(channel).unwrap());
        assert_eq!(
            rx.try_recv().unwrap(),
            serde_json::json!({"event":"status_changed","enabled":false})
        );
        backend.copy("https://youtu.be/old");
        watcher.set_enabled(true);
        backend.copy("https://youtu.be/new");
        timeout(Duration::from_secs(3), async {
            assert_eq!(rx.recv().await.unwrap(),serde_json::json!({"event":"status_changed","enabled":true}));
            assert_eq!(rx.recv().await.unwrap(),serde_json::json!({"event":"media_url_detected","url":"https://youtu.be/new","host":"youtu.be"}));
            watcher.stop();
            assert_eq!(rx.recv().await.unwrap(),serde_json::json!({"event":"status_changed","enabled":false}));
        }).await.unwrap();
    }

    #[tokio::test]
    async fn opt_in_sequence_dedup_and_private_notifications() {
        let backend = Arc::new(MockClipboardBackend::default());
        let sink = Arc::new(Sink::default());
        sink.visible.store(true, SeqCst);
        let settings = Arc::new(RwLock::new(AppSettings {
            language: AppLanguage::Tr,
            notify_on_complete: true,
            ..Default::default()
        }));
        let watcher = ClipboardWatcher::with_backend(
            backend.clone(),
            settings.clone(),
            Arc::new(RwLock::new(sink.clone())),
            Duration::from_millis(5),
        );
        let mut rx = watcher.events.subscribe();
        backend.copy("https://youtu.be/old");
        sleep(Duration::from_millis(25)).await;
        assert_eq!(backend.polls.load(SeqCst), 0);
        watcher.set_enabled(true);
        assert_eq!(
            rx.try_recv().unwrap(),
            ClipboardEvent::StatusChanged { enabled: true }
        );
        wait_for(|| backend.polls.load(SeqCst) >= 4).await;
        assert_eq!(backend.reads.load(SeqCst), 0);
        backend.copy("https://youtu.be/new");
        wait_for(|| !rx.is_empty()).await;
        assert!(
            matches!(rx.try_recv().unwrap(),ClipboardEvent::MediaUrlDetected{url,..} if url.ends_with("/new"))
        );
        backend.copy("https://www.youtube.com/watch?v=new&t=3");
        wait_for(|| backend.reads.load(SeqCst) == 2).await;
        assert!(sink.notifications.lock().unwrap().is_empty());
        sink.visible.store(false, SeqCst);
        backend.copy("https://vimeo.com/42?secret=hidden");
        wait_for(|| !sink.notifications.lock().unwrap().is_empty()).await;
        assert!(
            matches!(rx.try_recv().unwrap(),ClipboardEvent::MediaUrlDetected{host,..} if host=="vimeo.com")
        );
        let notes = sink.notifications.lock().unwrap().clone();
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].contains("vimeo.com")
                && notes[0].contains("uygulamayı")
                && !notes[0].contains("secret")
        );
        settings.write().unwrap().notify_on_complete = false;
        backend.copy("https://x.com/another");
        wait_for(|| !rx.is_empty()).await;
        assert!(matches!(
            rx.try_recv().unwrap(),
            ClipboardEvent::MediaUrlDetected { .. }
        ));
        watcher.stop();
        assert_eq!(
            rx.try_recv().unwrap(),
            ClipboardEvent::StatusChanged { enabled: false }
        );
        backend.copy("https://youtu.be/disabled");
        sleep(Duration::from_millis(30)).await;
        assert_eq!(backend.reads.load(SeqCst), 4);
        assert_eq!(sink.notifications.lock().unwrap().len(), 1);
        watcher.set_enabled(true);
        let polls = backend.polls.load(SeqCst);
        wait_for(|| backend.polls.load(SeqCst) > polls + 1).await;
        assert_eq!(backend.reads.load(SeqCst), 4);
        watcher.stop();
    }
}
