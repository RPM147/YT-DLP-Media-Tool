use super::*;
use crate::AppState;
use crate::process::fixtures::media_stub;
use crate::storage::SettingsImportMode;
use crate::tools::ToolKind;
use crate::tray::TaskbarProgressUpdate;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use tempfile::{TempDir, tempdir};

const PLAYLIST: &str = "https://www.youtube.com/playlist?list=PL1";
const CHANNEL: &str = "https://www.youtube.com/@demo";

#[derive(Default)]
struct RecordingSink(Mutex<Vec<(String, String)>>);

impl OsIntegrationSink for RecordingSink {
    fn set_taskbar_progress(&self, _: TaskbarProgressUpdate) {}
    fn notify(&self, title: &str, body: &str) {
        self.0.lock().unwrap().push((title.into(), body.into()));
    }
    fn sync_tray_state(&self, _: bool, _: crate::storage::AppLanguage) {}
    fn sync_window_visibility(&self, _: bool, _: bool, _: crate::storage::AppLanguage) {}
}

struct Fixture {
    state: AppState,
    work: TempDir,
}

fn entry(id: &str, extra: &str) -> String {
    format!(
        r#"{{"_type":"url","ie_key":"Youtube","id":"{id}","title":"Title {id}","url":"https://www.youtube.com/watch?v={id}"{extra}}}"#
    )
}

impl Fixture {
    fn new() -> Self {
        let work = tempdir().unwrap();
        let path = |name: &str| work.path().join(name);
        fs::write(
            path("done.txt"),
            "RPM_DONE:{\"title\":\"ok\",\"filepath\":\"a.mp4\"}\n",
        )
        .unwrap();
        fs::write(
            path("sub.vtt"),
            "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nHello there\n",
        )
        .unwrap();
        let stub = media_stub(
            work.path(),
            "watch",
            &[
                &path("list.txt"),
                &path("done.txt"),
                &path("sub.vtt"),
                &path("info.json"),
                &path("calls.log"),
            ],
        );
        let mut state = AppState::initialize(work.path().join("data"), None).unwrap();
        let mut settings = state.get_settings().unwrap();
        settings.download_path = path("downloads").to_string_lossy().into_owned();
        settings.transcript_output_path = path("transcripts").to_string_lossy().into_owned();
        settings.notify_on_complete = false;
        settings
            .custom_tool_paths
            .insert(ToolKind::YtDlp, stub.to_string_lossy().into_owned());
        state.save_settings(settings).unwrap();
        state.queue.set_free_space(|_| Some(u64::MAX));
        Arc::get_mut(&mut state.watch).unwrap().pause = Duration::ZERO;
        Self { state, work }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.work.path().join(name)
    }

    fn list(&self, entries: &[String]) {
        fs::write(self.path("list.txt"), entries.join("\n")).unwrap();
    }

    fn list_ids(&self, ids: &[&str]) {
        self.list(&ids.iter().map(|id| entry(id, "")).collect::<Vec<_>>());
    }

    async fn follow(&self, url: &str, target: WatchTarget, action: WatchAction) -> Watch {
        self.state
            .watch
            .add(request(url, target, action))
            .await
            .unwrap()
    }

    async fn check(&self) -> WatchCheckSummary {
        self.state.watch.check_now(None).await.unwrap()
    }

    fn new_ids(&self) -> Vec<String> {
        let videos = self.state.watch.snapshot().unwrap().videos;
        videos.into_iter().map(|video| video.video_id).collect()
    }

    fn limits(&self) -> Vec<String> {
        fs::read_to_string(self.path("calls.log"))
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix("--playlist-items "))
            .map(|line| line.split(' ').next().unwrap().to_string())
            .collect()
    }
}

fn request(url: &str, target: WatchTarget, action: WatchAction) -> WatchAddRequest {
    WatchAddRequest {
        url: url.into(),
        tab: None,
        config: WatchConfig {
            target,
            action,
            transcript: TranscriptRequest {
                delay: 0.0,
                retries: 1,
                ..Default::default()
            },
            ..Default::default()
        },
    }
}

fn backup_entry(url: &str) -> Value {
    json!({"url": url, "title": "  Demo  ", "config": {}, "enabled": true, "uses_cookies": false})
}

fn write_backup(f: &Fixture, entries: Vec<Value>) -> String {
    let path = f.path("import.json");
    let bundle = json!({
        "schema_version": 1, "app_version": "3.6.3", "exported_at": "today",
        "settings": {"watch_interval_hours": 12}, "watches": entries
    });
    fs::write(&path, bundle.to_string()).unwrap();
    path.to_str().unwrap().to_owned()
}

#[tokio::test]
async fn backups_omit_local_data_and_restore_only_local_cookies() {
    let source = Fixture::new();
    let path = source.path("export.json");
    let path = path.to_str().unwrap();
    assert_eq!(
        source
            .state
            .export_settings_bundle(path)
            .unwrap()
            .watch_count,
        0
    );
    assert!(!fs::read_to_string(path).unwrap().contains("\"watches\""));
    let old = source
        .state
        .import_settings_bundle(path, SettingsImportMode::Merge)
        .unwrap();
    assert_eq!((old.watches_imported, old.watches_skipped), (0, 0));

    source.list_ids(&["private-seen"]);
    let watch = source
        .follow(PLAYLIST, WatchTarget::Both, WatchAction::Queue)
        .await;
    let mut config = watch.config;
    let options = &mut config.options;
    options.cookie_source = CookieSource::File {
        path: "C:/private-cookie.txt".into(),
    };
    options.proxy_url = Some("http://private-proxy:1234".into());
    options.output_dir = "C:/private-video".into();
    options.download_id = Some("private-download".into());
    options.url = "https://private-video".into();
    options.output_template = r"C:\private-template".into();
    options.quality = "1080p".into();
    options.format = "/private-format".into();
    options.audio_quality = "http://private-host".into();
    options.subtitle_langs.push("C:/private-lang".into());
    options
        .sponsorblock_categories
        .push(r"\\private-share".into());
    config.transcript.output_dir = "C:/private-transcript".into();
    config.transcript.job_id = Some("private-job".into());
    config.transcript.languages.push("/private-text".into());
    config.transcript.cookie_source = CookieSource::Browser {
        browser: "chrome".into(),
        profile: Some("private-profile".into()),
    };
    source
        .state
        .db
        .update_watch(&watch.id, &serde_json::to_string(&config).unwrap(), false)
        .unwrap();
    source
        .state
        .db
        .record_watch_error(&watch.id, 123456789, "private-error")
        .unwrap();
    assert_eq!(
        source
            .state
            .export_settings_bundle(path)
            .unwrap()
            .watch_count,
        1
    );
    let text = fs::read_to_string(path).unwrap();
    for secret in [
        "private-",
        &watch.id,
        "123456789",
        "created_at",
        "last_checked_at",
        "last_error",
        "download_id",
        "job_id",
        "proxy_url",
        "profile",
        "video_id",
    ] {
        assert!(!text.contains(secret), "{secret}");
    }
    let mut bundle: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(bundle["schema_version"], 1);
    assert_eq!(bundle["watches"][0]["uses_cookies"], true);

    for local in [
        CookieSource::None,
        CookieSource::Browser {
            browser: "firefox".into(),
            profile: None,
        },
    ] {
        let f = Fixture::new();
        let mut settings = f.state.get_settings().unwrap();
        settings.cookie_source = local.clone();
        f.state.save_settings(settings).unwrap();
        if local != CookieSource::None {
            // Even an edited file cannot supply a cookie source or a destination.
            bundle["watches"][0]["config"] = json!(config);
            fs::write(path, bundle.to_string()).unwrap();
        }
        let mut events = f.state.watch.events_tx.subscribe();
        let result = f
            .state
            .import_settings_bundle(path, SettingsImportMode::Replace)
            .unwrap();
        assert_eq!((result.watches_imported, result.watches_skipped), (1, 0));
        events.try_recv().unwrap();
        let restored = &f.state.watch.snapshot().unwrap().watches[0];
        assert_ne!(restored.id, watch.id);
        assert_eq!(restored.url, PLAYLIST);
        assert_eq!(restored.title, watch.title);
        assert!(!restored.enabled);
        assert!(restored.last_checked_at.is_none() && restored.last_error.is_none());
        assert!(
            f.state
                .db
                .known_watch_video_ids(&restored.id)
                .unwrap()
                .is_empty()
        );
        assert_eq!(restored.config.options.cookie_source, local);
        assert_eq!(restored.config.transcript.cookie_source, local);
        assert_eq!(restored.config.options.quality, "1080p");
        assert_eq!(restored.config.action, WatchAction::Queue);
        assert_eq!(restored.config.target, WatchTarget::Both);
        assert!(
            !serde_json::to_string(&restored.config)
                .unwrap()
                .contains("private-")
        );
        assert_eq!(f.check().await.checked, 0);
    }
}

#[test]
fn portable_watch_strips_credentials_and_keeps_relative_templates() {
    let mut entry = backup_entry("https://private-user:private-password@example.org/list");
    entry["title"] = entry["url"].clone();
    entry["config"] = json!({
        "options": {"output_template": r"Music\%(title)s.%(ext)s"},
        "transcript": {"cookie_source": {"kind":"file", "path":"private-file"}}
    });
    let mut backup: WatchBackup = serde_json::from_value(entry).unwrap();
    backup.strip_local_data();
    assert_eq!(backup.url, "https://example.org/list");
    assert_eq!(
        backup.config.options.output_template,
        r"Music\%(title)s.%(ext)s"
    );
    assert!(!serde_json::to_string(&backup).unwrap().contains("private-"));
    backup.config.options.output_template = "%(title|http://private-proxy)s".into();
    backup.strip_local_data();
    assert!(!backup.config.options.output_template.contains("private-"));
}

#[tokio::test]
async fn cancelling_an_imported_check_keeps_the_baseline_pending() {
    let f = Fixture::new();
    let path = write_backup(&f, vec![backup_entry(CHANNEL)]);
    f.state
        .import_settings_bundle(&path, SettingsImportMode::Merge)
        .unwrap();
    fs::write(f.path("list.txt"), "slow").unwrap();
    fs::write(f.path("calls.log"), "").unwrap();
    let watch = Arc::clone(&f.state.watch);
    let check = tokio::spawn(async move { watch.check_now(None).await.unwrap() });
    until("baseline starts", || !f.limits().is_empty()).await;
    f.state.cancel_all_background_work();
    let summary = tokio::time::timeout(Duration::from_secs(5), check)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((summary.checked, summary.failed), (0, 0));
    let pending = &f.state.db.list_watches().unwrap()[0];
    assert!(pending.needs_baseline && pending.last_checked_at.is_none());
}

#[tokio::test]
async fn both_import_modes_only_add_missing_lists_and_skip_bad_entries() {
    for mode in [SettingsImportMode::Merge, SettingsImportMode::Replace] {
        let f = Fixture::new();
        f.list_ids(&["old"]);
        let existing = f
            .follow(CHANNEL, WatchTarget::Both, WatchAction::Queue)
            .await;
        f.state
            .watch
            .update(&existing.id, existing.config, false)
            .unwrap();
        let before = f.state.watch.find(&existing.id).unwrap();
        let mut blank = backup_entry("https://youtube.com/watch?v=x&list=PL1");
        blank["title"] = json!("  ");
        let mut invalid = backup_entry("https://example.org/invalid");
        invalid["config"] = json!({"options":{"rate_limit":"bad"}});
        let mut long = backup_entry("https://youtube.com/@other");
        long["title"] = json!("ğ".repeat(1000));
        let path = write_backup(
            &f,
            vec![
                backup_entry("https://youtube.com/@DEMO/videos"),
                blank,
                json!({"config": false}),
                backup_entry(PLAYLIST),
                backup_entry("https://youtube.com/playlist?list=pl1"),
                invalid,
                backup_entry("file:///bad"),
                long,
                backup_entry("https://youtube.com/@OTHER"),
            ],
        );
        let result = f.state.import_settings_bundle(&path, mode).unwrap();
        assert_eq!((result.watches_imported, result.watches_skipped), (3, 3));
        let records = f.state.db.list_watches().unwrap();
        assert_eq!(records.len(), 4);
        assert_eq!(records[0], before);
        assert_eq!(records[1].title, PLAYLIST);
        assert_eq!(records[2].title, "Demo");
        assert_eq!(records[3].title.chars().count(), MAX_BACKUP_TITLE_CHARS);
        assert!(
            records[1..]
                .iter()
                .all(|r| r.needs_baseline && r.last_checked_at.is_none())
        );
    }
}

#[tokio::test]
async fn import_caps_input_and_database_errors_leave_saved_settings_in_place() {
    let f = Fixture::new();
    let mut entries: Vec<_> = (0..1000)
        .map(|i| backup_entry(&format!("https://youtube.com/@channel{i}")))
        .collect();
    entries.push(backup_entry(PLAYLIST));
    let path = write_backup(&f, entries);
    let result = f
        .state
        .import_settings_bundle(&path, SettingsImportMode::Merge)
        .unwrap();
    assert_eq!((result.watches_imported, result.watches_skipped), (1000, 1));
    assert_eq!(
        f.state.export_settings_bundle(&path).unwrap().watch_count,
        1000
    );

    let db = rusqlite::Connection::open(f.state.data_dir.join(crate::storage::DATABASE_FILENAME))
        .unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_import BEFORE INSERT ON watches
                      BEGIN SELECT RAISE(ABORT, 'import failed'); END;",
    )
    .unwrap();
    let path = write_backup(&f, vec![backup_entry(PLAYLIST)]);
    assert!(
        f.state
            .import_settings_bundle(&path, SettingsImportMode::Replace)
            .is_err()
    );
    assert_eq!(f.state.get_settings().unwrap().watch_interval_hours, 12);
    assert_eq!(f.state.db.list_watches().unwrap().len(), 1000);
}

#[tokio::test]
async fn imported_lists_start_with_a_silent_baseline_even_after_a_failure() {
    for (url, limit, fail_first) in [
        (CHANNEL, "1:200", true),
        (PLAYLIST, "1:5000", false),
        ("https://www.youtube.com/OldName", "1:5000", false),
    ] {
        let f = Fixture::new();
        let sink = Arc::new(RecordingSink::default());
        f.state.attach_os_sink(sink.clone());
        let mut entry = backup_entry(url);
        entry["config"] = json!({"target":"both", "action":"queue"});
        let path = write_backup(&f, vec![entry]);
        f.state
            .import_settings_bundle(&path, SettingsImportMode::Merge)
            .unwrap();
        let id = &f.state.db.list_watches().unwrap()[0].id;
        if fail_first {
            assert_eq!(f.check().await.failed, 1);
            let failed = f.state.watch.find(id).unwrap();
            assert!(failed.needs_baseline && failed.last_checked_at.is_some());
        }
        f.list_ids(&["old", "older"]);
        f.state
            .watch
            .check_due(|| Utc::now().timestamp_millis() + 2 * HOUR_MS)
            .await;
        assert_eq!(f.limits(), vec![limit; if fail_first { 2 } else { 1 }]);
        let checked = f.state.watch.find(id).unwrap();
        assert!(!checked.needs_baseline && checked.last_error.is_none());
        assert!(checked.last_checked_at.is_some());
        assert_eq!(f.state.db.known_watch_video_ids(id).unwrap().len(), 2);
        assert!(f.new_ids().is_empty());
        assert!(sink.0.lock().unwrap().is_empty());
        assert!(f.state.queue.list_items().unwrap().is_empty());
        assert!(f.state.transcript_queue.list_items().unwrap().is_empty());

        f.list_ids(&["later", "old", "older"]);
        assert_eq!(f.check().await.new_count, 1);
        let items = f.state.queue.list_items().unwrap();
        assert_eq!(items.len(), 1);
        assert!(items[0].url.ends_with("later"));
        assert_eq!(f.state.transcript_queue.list_items().unwrap().len(), 1);
    }
}

fn is_code(result: AppResult<Watch>, code: &str) -> bool {
    matches!(result, Err(AppError::Validation(found)) if found == code)
}

#[tokio::test]
async fn only_videos_that_appear_later_are_new() {
    let f = Fixture::new();
    f.list(&[
        entry("old1", ""),
        entry("live", r#","live_status":"is_live""#),
        entry("old2", ""),
    ]);
    let watch = f
        .follow(PLAYLIST, WatchTarget::Video, WatchAction::Notify)
        .await;
    assert_eq!(
        (watch.title.as_str(), watch.new_count),
        ("Demo - Videos", 0)
    );
    assert_eq!(f.check().await.new_count, 0);

    // Playlists grow at the end, the stream has ended, and a removed video changes nothing.
    f.list_ids(&["live", "old2", "added"]);
    let summary = f.check().await;
    assert_eq!((summary.checked, summary.new_count), (1, 2));
    assert_eq!(f.new_ids(), ["live", "added"]);
    assert_eq!(f.state.watch.snapshot().unwrap().watches[0].new_count, 2);
    f.list_ids(&["old1", "live", "old2", "added"]);
    assert_eq!(f.check().await.new_count, 0);
    assert!(f.state.queue.list_items().unwrap().is_empty());

    // Broken and empty replies are shown and leave everything in place.
    fs::remove_file(f.path("list.txt")).unwrap();
    assert_eq!(f.check().await.failed, 1);
    let error = |f: &Fixture| {
        f.state.watch.snapshot().unwrap().watches[0]
            .last_error
            .clone()
    };
    assert!(error(&f).unwrap().contains("HTTP Error 500"));
    f.list(&[]);
    assert_eq!(f.check().await.failed, 1);
    assert!(error(&f).unwrap().contains(listing::ERR_EMPTY));
    assert_eq!(f.new_ids().len(), 2);
    f.list_ids(&["old1", "live", "old2", "added"]);
    let summary = f.check().await;
    assert_eq!((summary.failed, summary.new_count), (0, 0));
    assert_eq!(error(&f), None);

    let dismissed = WatchVideoRef {
        watch_id: watch.id.clone(),
        video_id: "live".into(),
    };
    f.state
        .watch
        .handle_videos(vec![dismissed], WatchVideoAction::Dismiss)
        .await
        .unwrap();
    assert_eq!(f.new_ids(), ["added"]);
    assert!(f.state.watch.remove(&watch.id).unwrap());
    assert!(f.new_ids().is_empty());
    let known = f.state.db.known_watch_video_ids(&watch.id).unwrap();
    assert!(known.is_empty());
}

#[tokio::test]
async fn running_streams_wait_until_they_end() {
    let f = Fixture::new();
    let vod = |id: &str, status: &str| {
        format!(
            r#"{{"_type":"url_transparent","ie_key":"TwitchVod","id":"{id}","title":"{id}","url":"https://www.twitch.tv/videos/{id}","page_live_status":"{status}"}}"#
        )
    };
    f.list(&[vod("now", "is_live"), vod("old", "was_live")]);
    f.follow(
        "https://www.twitch.tv/demo/videos",
        WatchTarget::Video,
        WatchAction::Download,
    )
    .await;

    // The stream that was running when the channel was added has ended, and another has begun.
    f.list(&[
        vod("next", "is_live"),
        vod("now", "was_live"),
        vod("old", "was_live"),
    ]);
    assert_eq!(f.check().await.new_count, 1);
    f.state.queue.wait_until_idle().await;
    let items = f.state.queue.list_items().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].url, "https://www.twitch.tv/videos/now");

    // Known videos are not asked about again.
    let calls = f.limits().len();
    f.list(&[
        vod("next", "was_live"),
        vod("now", "was_live"),
        vod("old", "was_live"),
    ]);
    assert_eq!(f.check().await.new_count, 1);
    assert_eq!(f.limits().len(), calls + 2);
    assert_eq!(f.check().await.new_count, 0);
    assert_eq!(f.limits().len(), calls + 3);
}

#[tokio::test]
async fn old_channel_addresses_lead_to_the_tab_with_the_videos() {
    let f = Fixture::new();
    let old = "https://www.youtube.com/DemoChannel";
    let tabs = [r#"{"_type":"playlist","entries":[]}"#.to_string()];
    // Another site, or a page that only holds lists, has nothing to follow.
    f.list(&tabs);
    for url in ["https://example.org/artist", old] {
        assert!(is_code(
            f.state
                .watch
                .add(request(url, WatchTarget::Video, WatchAction::Notify))
                .await,
            listing::ERR_ONLY_LISTS
        ));
    }

    // A single video is recognized without reading it a second time.
    f.list_ids(&["a"]);
    let calls = f.limits().len();
    let video = "https://www.youtube.com/watch?v=a";
    let add = request(video, WatchTarget::Video, WatchAction::Notify);
    assert!(is_code(
        f.state.watch.add(add).await,
        listing::ERR_NOT_A_LIST
    ));
    assert_eq!(f.limits().len(), calls + 1);

    fs::write(f.path("list.txt.tabs"), "").unwrap();
    let watch = f.follow(old, WatchTarget::Video, WatchAction::Notify).await;
    assert_eq!(watch.url, "https://www.youtube.com/channel/UCdemo/videos");
    f.list_ids(&["b", "a"]);
    assert_eq!(f.check().await.new_count, 1);
    assert!(is_code(
        f.state
            .watch
            .add(request(old, WatchTarget::Video, WatchAction::Notify))
            .await,
        listing::ERR_DUPLICATE
    ));

    // Such an address from version 3.6.0 never found a video. Now it says why.
    f.state.watch.remove(&watch.id).unwrap();
    f.state
        .db
        .insert_watch(old, "Demo", &watch_config_json(&watch), 0, &[])
        .unwrap();
    assert_eq!(f.check().await.failed, 1);
    let error = f.state.watch.snapshot().unwrap().watches[0]
        .last_error
        .clone();
    assert!(error.unwrap().contains(listing::ERR_ONLY_LISTS));
}

fn watch_config_json(watch: &Watch) -> String {
    serde_json::to_string(&watch.config).unwrap()
}

#[tokio::test]
async fn channels_read_a_short_window_and_widen_it_after_a_long_break() {
    let f = Fixture::new();
    let ids = |range: std::ops::Range<usize>| -> Vec<String> {
        range.rev().map(|n| entry(&format!("v{n}"), "")).collect()
    };
    f.list(&ids(0..300));
    f.follow(CHANNEL, WatchTarget::Video, WatchAction::Download)
        .await;
    f.list(&ids(0..302));
    assert_eq!(f.check().await.new_count, 2);
    // Videos deleted above do not turn older ones into new ones.
    f.list(&ids(0..200));
    assert_eq!(f.check().await.new_count, 0);
    f.state.queue.wait_until_idle().await;
    assert_eq!(f.state.queue.list_items().unwrap().len(), 2);

    // Sixty new videos do not fit in the first window, and too many are only listed.
    f.list(&ids(0..362));
    assert_eq!(f.check().await.new_count, 60);
    assert_eq!(f.limits(), ["1:200", "1:50", "1:50", "1:50", "1:200"]);
    assert_eq!(f.state.queue.list_items().unwrap().len(), 2);
    assert_eq!(f.new_ids().len(), 60);
}

#[tokio::test]
async fn space_hold_survives_restart_and_only_applies_to_watch_downloads() {
    let mut f = Fixture::new();
    f.state.queue.set_free_space(|_| Some(0));
    f.list_ids(&["old"]);
    let watch = f
        .follow(PLAYLIST, WatchTarget::Video, WatchAction::Download)
        .await;
    f.list_ids(&["old", "automatic"]);
    f.check().await;
    let id = f.state.queue.list_items().unwrap()[0].id.clone();
    assert_eq!(
        f.state.queue.snapshot().unwrap().waiting_for_space,
        [id.as_str()]
    );
    assert!(!f.state.queue.is_running());

    f.state = AppState::initialize(f.path("data"), None).unwrap();
    f.state.queue.set_free_space(|_| Some(0));
    assert_eq!(
        f.state.queue.snapshot().unwrap().waiting_for_space,
        [id.as_str()]
    );
    f.state.watch.resume_interrupted().await.unwrap();
    assert_eq!(
        f.state.queue.snapshot().unwrap().waiting_for_space,
        [id.as_str()]
    );
    let mut config = watch.config.clone();
    config.action = WatchAction::Notify;
    f.state
        .watch
        .update(&watch.id, config.clone(), true)
        .unwrap();
    f.list_ids(&["old", "automatic", "manual"]);
    f.check().await;
    let result = f
        .state
        .watch
        .handle_videos(
            vec![WatchVideoRef {
                watch_id: watch.id.clone(),
                video_id: "manual".into(),
            }],
            WatchVideoAction::Download,
        )
        .await
        .unwrap();
    assert!(!result.waiting);
    f.state.queue.wait_until_idle().await;
    assert_eq!(f.state.queue.summary().unwrap().done, 1);
    assert_eq!(f.state.queue.snapshot().unwrap().waiting_for_space, [id]);
    f.state.queue.set_free_space(|_| Some(u64::MAX));
    f.state.queue.check_free_space().await.unwrap();
    f.state.queue.wait_until_idle().await;
    assert_eq!(f.state.queue.summary().unwrap().done, 2);

    config.action = WatchAction::Queue;
    f.state.watch.update(&watch.id, config, true).unwrap();
    f.state.queue.set_free_space(|_| Some(0));
    f.list_ids(&["old", "automatic", "manual", "queued"]);
    f.check().await;
    assert_eq!(f.state.queue.summary().unwrap().queued, 1);
    assert!(f.state.db.automatic_queue_folders().unwrap().is_empty());
}

#[tokio::test]
async fn automatic_downloads_respect_a_stopped_queue_and_the_current_proxy() {
    let f = Fixture::new();
    f.list_ids(&["old"]);
    let watch = f
        .follow(PLAYLIST, WatchTarget::Video, WatchAction::Queue)
        .await;
    let mut settings = f.state.get_settings().unwrap();
    settings.proxy_url = Some("http://user:secret@localhost:9".into());
    f.state.save_settings(settings).unwrap();

    // Queue only: nothing starts.
    f.list_ids(&["old", "a"]);
    f.check().await;
    let items = f.state.queue.list_items().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "Title a");
    assert_eq!(
        items[0].options.proxy_url.as_deref(),
        Some("http://user:secret@localhost:9")
    );
    assert!(items[0].options.output_dir.ends_with("downloads"));
    assert!(!f.state.queue.is_running());
    assert!(f.new_ids().is_empty());
    let stored = f.state.db.list_watches().unwrap()[0].config_json.clone();
    assert!(!stored.contains("secret"));

    // "a" waits in a stopped queue, so a download is added without starting it.
    let mut config = watch.config.clone();
    config.action = WatchAction::Download;
    config.options.proxy_url = Some("http://user:secret@localhost:9".into());
    f.state.watch.update(&watch.id, config, true).unwrap();
    let stored = f.state.db.list_watches().unwrap()[0].config_json.clone();
    assert!(!stored.contains("secret"));
    f.list_ids(&["old", "a", "b"]);
    f.check().await;
    assert_eq!(f.state.queue.list_items().unwrap().len(), 2);
    assert!(!f.state.queue.is_running());

    // With an empty queue it runs. An address that is already waiting is not added twice.
    f.state.queue.clear(false).await.unwrap();
    f.list_ids(&["old", "a", "b", "c"]);
    f.check().await;
    f.state.queue.wait_until_idle().await;
    let items = f.state.queue.list_items().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].status, QueueItemStatus::Done);
    f.state
        .queue
        .add_item(QueueAddRequest {
            url: "https://youtu.be/d".into(),
            title: None,
            options: None,
        })
        .unwrap();
    let mut config = watch.config.clone();
    config.action = WatchAction::Notify;
    f.state.watch.update(&watch.id, config, true).unwrap();
    f.list_ids(&["old", "a", "b", "c", "d", "e"]);
    f.check().await;
    let refs = ["d", "e"].map(|id| WatchVideoRef {
        watch_id: watch.id.clone(),
        video_id: id.into(),
    });
    let result = f
        .state
        .watch
        .handle_videos(refs.into(), WatchVideoAction::Download)
        .await
        .unwrap();
    assert!(result.waiting);
    let items = f.state.queue.list_items().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[1].status, QueueItemStatus::Queued);
    assert_eq!(items[2].status, QueueItemStatus::Queued);
    assert!(!f.state.queue.is_running());
    assert!(f.new_ids().is_empty());
}

#[tokio::test]
async fn unattended_delivery_starts_transcript_even_if_download_start_fails() {
    let f = Fixture::new();
    f.list_ids(&["old"]);
    let watch = f
        .follow(PLAYLIST, WatchTarget::Both, WatchAction::Notify)
        .await;
    f.list_ids(&["old", "new1"]);
    assert_eq!(f.check().await.new_count, 1);
    let video = f
        .state
        .db
        .get_watch_video(&watch.id, "new1")
        .unwrap()
        .unwrap();
    write_info(&f.path("info.json"), r#"{"en":[{"ext":"vtt"}]}"#);

    // Let insertion succeed and fail only when start_locked clears retry waits.
    rusqlite::Connection::open(f.path("data").join(crate::storage::DATABASE_FILENAME))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER seed_retry AFTER INSERT ON queue_items BEGIN
                UPDATE queue_items SET retry_count = 1 WHERE id = NEW.id;
             END;
             CREATE TRIGGER reject_start BEFORE UPDATE OF retry_count ON queue_items
             WHEN NEW.retry_count = 0 BEGIN SELECT RAISE(ABORT, 'start failed'); END;",
        )
        .unwrap();
    let mut events = f.state.transcript_queue.subscribe_broadcast();
    let delivery = Delivery {
        config: &watch.config,
        video: &video,
        download: true,
        automatic: false,
        transcript: true,
        speech_fallback: false,
    };
    let err = f.state.watch.deliver(&[delivery], true).await.unwrap_err();
    assert!(err.to_string().contains("start failed"), "{err}");
    assert_eq!(f.state.queue.summary().unwrap().queued, 1);
    assert!(!f.state.queue.is_running());
    assert!(f.new_ids().is_empty());
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let TranscriptEvent::QueueCompleted {
                completed_count, ..
            } = events.recv().await.unwrap()
            {
                assert_eq!(completed_count, 1);
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        f.state.transcript_queue.list_jobs(None, None).unwrap()[0].processed_count,
        1
    );
}

#[tokio::test]
async fn chosen_videos_stay_listed_until_every_part_is_handled() {
    let f = Fixture::new();
    f.list_ids(&["old"]);
    let watch = f
        .follow(PLAYLIST, WatchTarget::Both, WatchAction::Notify)
        .await;
    f.list_ids(&["old", "a"]);
    f.check().await;
    let refs = vec![WatchVideoRef {
        watch_id: watch.id,
        video_id: "a".into(),
    }];
    let result = f
        .state
        .watch
        .handle_videos(refs.clone(), WatchVideoAction::Download)
        .await
        .unwrap();
    assert_eq!((result.added, result.waiting), (1, false));
    f.state.queue.wait_until_idle().await;
    assert_eq!(f.new_ids(), ["a"]);
    // The video part is done, so asking again adds nothing.
    let result = f
        .state
        .watch
        .handle_videos(refs.clone(), WatchVideoAction::Download)
        .await
        .unwrap();
    assert_eq!(result.added, 0);
    f.state
        .watch
        .handle_videos(refs, WatchVideoAction::Transcript)
        .await
        .unwrap();
    assert!(f.new_ids().is_empty());
    assert_eq!(f.state.transcript_queue.list_items().unwrap().len(), 1);
    f.state.transcript_queue.stop().await.unwrap();
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out: {what}"));
}

fn write_info(path: &Path, subtitles: &str) {
    fs::write(
        path,
        format!(
            r#"{{"id":"new1","title":"New one","channel":"Demo","webpage_url":"https://www.youtube.com/watch?v=new1","subtitles":{subtitles},"automatic_captions":{{}}}}"#
        ),
    )
    .unwrap();
}

#[tokio::test]
async fn watch_retries_link_pending_transcripts_and_only_replace_missing_ones() {
    let f = Fixture::new();
    f.list_ids(&["old"]);
    let watch = f
        .follow(PLAYLIST, WatchTarget::Transcript, WatchAction::Queue)
        .await;
    f.list_ids(&["old", "new"]);
    f.check().await;
    let db = &f.state.db;
    let queue = &f.state.transcript_queue;
    let id = queue.list_items().unwrap()[0].id.clone();
    let retry = || db.list_watch_transcript_retries(&watch.id, 0).unwrap();
    for status in ["queued", "running", "error"] {
        db.update_transcript_queue_item_status(&id, status, Some("original"))
            .unwrap();
        let before = db.get_transcript_queue_item(&id).unwrap().unwrap();
        db.finish_watch_transcript(&id, true).unwrap();
        assert_eq!(retry().len(), 1);
        f.check().await;
        assert!(retry().is_empty());
        assert!(!queue.is_running());
        assert_eq!(queue.list_items().unwrap().len(), 1);
        let after = db.get_transcript_queue_item(&id).unwrap().unwrap();
        if status == "error" {
            assert_eq!(after.status, "queued");
            assert!(after.error_msg.is_none());
        } else {
            assert_eq!(after, before);
        }
    }
    db.finish_watch_transcript(&id, true).unwrap();
    queue.remove_item(&id).await.unwrap();
    f.check().await;
    let items = queue.list_items().unwrap();
    assert_eq!(items.len(), 1);
    assert_ne!(items[0].id, id);
    assert!(!queue.is_running());
    assert!(retry().is_empty());
    db.finish_watch_transcript(&items[0].id, true).unwrap();
    assert_eq!(retry().len(), 1);
}

#[tokio::test]
async fn transcripts_are_tried_again_until_subtitles_appear() {
    let f = Fixture::new();
    f.state.watch.spawn_background();
    f.list_ids(&["old"]);
    let watch = f
        .follow(PLAYLIST, WatchTarget::Transcript, WatchAction::Download)
        .await;
    write_info(&f.path("info.json"), "{}");
    f.list_ids(&["old", "new1"]);
    assert_eq!(f.check().await.new_count, 1);
    assert!(f.new_ids().is_empty());
    let retries = |since| {
        f.state
            .db
            .list_watch_transcript_retries(&watch.id, since)
            .unwrap()
            .len()
    };
    until("the missing subtitles are noticed", || retries(0) == 1).await;

    write_info(&f.path("info.json"), r#"{"en":[{"ext":"vtt"}]}"#);
    until("the first run ends", || {
        !f.state.transcript_queue.is_running()
    })
    .await;
    assert_eq!(f.check().await.new_count, 0);
    until("the transcript is saved", || {
        let jobs = f.state.transcript_queue.list_jobs(None, None).unwrap();
        jobs.iter().any(|job| job.processed_count == 1)
    })
    .await;
    // The finished queue item was reused, and nothing is left to repeat.
    assert_eq!(f.state.transcript_queue.list_items().unwrap().len(), 1);
    let item = f.state.transcript_queue.list_items().unwrap()[0].id.clone();
    until("the result is recorded", || {
        f.state
            .db
            // Has no effect once the finished run has released the video.
            .finish_watch_transcript(&item, true)
            .is_ok_and(|()| retries(0) == 0)
    })
    .await;

    // After three days it gives up.
    f.state
        .db
        .set_watch_transcript_item(&watch.id, "new1", "x")
        .unwrap();
    f.state.db.finish_watch_transcript("x", true).unwrap();
    assert_eq!(retries(0), 1);
    assert_eq!(retries(Utc::now().timestamp_millis() + 1), 0);
    assert_eq!(retries(0), 0);
}

#[tokio::test]
async fn transcripts_that_failed_say_so_and_are_tried_again() {
    let f = Fixture::new();
    f.state.watch.spawn_background();
    f.list_ids(&["old"]);
    f.follow(PLAYLIST, WatchTarget::Transcript, WatchAction::Download)
        .await;
    write_info(&f.path("info.json"), r#"{"en":[{"ext":"vtt"}]}"#);
    let subtitle = fs::read(f.path("sub.vtt")).unwrap();
    fs::remove_file(f.path("sub.vtt")).unwrap();
    f.list_ids(&["old", "new1"]);
    assert_eq!(f.check().await.new_count, 1);
    let status = || {
        let items = f.state.transcript_queue.list_items().unwrap();
        assert_eq!(items.len(), 1);
        (items[0].status, items[0].error_msg.clone())
    };
    use crate::transcripts::models::TranscriptQueueStatus::{Done, Error};
    until("the failure is shown", || status().0 == Error).await;
    let message = status().1.unwrap();
    assert!(message.contains("HTTP Error 429"), "{message}");
    assert!(
        !message.contains("Process error: Process error"),
        "{message}"
    );
    let jobs = f.state.transcript_queue.list_jobs(None, None).unwrap();
    assert_eq!(jobs[0].status, "failed");
    until("the first run ends", || {
        !f.state.transcript_queue.is_running()
    })
    .await;

    fs::write(f.path("sub.vtt"), subtitle).unwrap();
    until("the failure reaches the watch", || {
        let id = &f.state.db.list_watches().unwrap()[0].id;
        !f.state
            .db
            .list_watch_transcript_retries(id, 0)
            .unwrap()
            .is_empty()
    })
    .await;
    assert_eq!(f.check().await.new_count, 0);
    until("the transcript is saved", || status() == (Done, None)).await;
}

#[tokio::test]
async fn queues_that_closing_the_app_interrupted_go_on() {
    let mut f = Fixture::new();
    let count = |f: &Fixture, status| {
        let items = f.state.queue.list_items().unwrap();
        items.iter().filter(|item| item.status == status).count()
    };
    let interrupt = |f: &mut Fixture| {
        f.state.db.mark_queue_started(true).unwrap();
        f.state.db.claim_next_queued_item(&[]).unwrap().unwrap();
        f.state = AppState::initialize(f.work.path().join("data"), None).unwrap();
        f.state.queue.set_free_space(|_| Some(u64::MAX));
        Arc::get_mut(&mut f.state.watch).unwrap().pause = Duration::ZERO;
    };
    let add = |f: &Fixture, id: &str| {
        let request = QueueAddRequest {
            url: format!("https://www.youtube.com/watch?v={id}"),
            title: None,
            options: None,
        };
        f.state.queue.add_item(request).unwrap();
    };
    f.list_ids(&["old"]);
    let watch = f
        .follow(PLAYLIST, WatchTarget::Video, WatchAction::Notify)
        .await;
    add(&f, "a");
    add(&f, "b");
    interrupt(&mut f);

    // Nothing starts by itself for someone who only wants to be told about new videos.
    f.state.watch.resume_interrupted().await.unwrap();
    assert!(!f.state.queue.is_running());
    assert_eq!(count(&f, QueueItemStatus::Queued), 2);

    let mut config = watch.config.clone();
    config.action = WatchAction::Download;
    f.state.watch.update(&watch.id, config, true).unwrap();
    f.state.watch.resume_interrupted().await.unwrap();
    f.state.queue.wait_until_idle().await;
    assert_eq!(count(&f, QueueItemStatus::Done), 2);

    // The next video does not wait for the interrupted one, and starts it too.
    add(&f, "c");
    interrupt(&mut f);
    f.list_ids(&["old", "d"]);
    f.check().await;
    f.state.queue.wait_until_idle().await;
    assert_eq!(count(&f, QueueItemStatus::Done), 4);

    // An item that the user added since then has not been started by anyone.
    add(&f, "e");
    interrupt(&mut f);
    add(&f, "f");
    f.state.watch.resume_interrupted().await.unwrap();
    f.list_ids(&["old", "d", "g"]);
    f.check().await;
    assert!(!f.state.queue.is_running());
    assert_eq!(count(&f, QueueItemStatus::Queued), 3);
}

#[tokio::test]
async fn unattended_checks_skip_watches_paused_or_removed_during_fetch() {
    for failing in [true, false] {
        for remove in [false, true] {
            let f = Fixture::new();
            f.list_ids(&["old"]);
            let watch = f
                .follow(PLAYLIST, WatchTarget::Video, WatchAction::Queue)
                .await;
            if failing {
                fs::remove_file(f.path("list.txt")).unwrap();
            } else {
                f.list_ids(&["old", "new"]);
            }
            let manager = &f.state.watch;
            // Poll through the start of the fetch, then edit before the stub's result is consumed.
            let (summary, ()) = tokio::join!(biased;
                f.check(),
                async {
                    assert_eq!(manager.snapshot().unwrap().checking_id.as_ref(), Some(&watch.id));
                    if remove {
                        assert!(manager.remove(&watch.id).unwrap());
                    } else {
                        manager.update(&watch.id, watch.config.clone(), false).unwrap();
                    }
                },
            );
            assert_eq!(f.limits().len(), 2);
            assert_eq!(
                (summary.checked, summary.failed, summary.new_count),
                (0, 0, 0)
            );
            assert!(f.state.queue.list_items().unwrap().is_empty());
            if remove {
                assert!(f.state.db.get_watch(&watch.id).unwrap().is_none());
            } else {
                let paused = manager.find(&watch.id).unwrap();
                assert_eq!(paused.last_error, None);
                assert_eq!(paused.last_checked_at, watch.last_checked_at);
                if failing {
                    let one = manager.check_now(Some(&watch.id)).await.unwrap();
                    assert_eq!((one.checked, one.failed), (1, 1));
                    assert!(manager.find(&watch.id).unwrap().last_error.is_some());
                }
            }
        }
    }
}

#[tokio::test]
async fn batch_checks_skip_removed_and_paused_watches_even_after_listing() {
    let f = Fixture::new();
    f.list_ids(&["old"]);
    let paused = f
        .follow(PLAYLIST, WatchTarget::Video, WatchAction::Queue)
        .await;
    let gone = f
        .follow(CHANNEL, WatchTarget::Video, WatchAction::Notify)
        .await;
    let stale = f.state.db.list_watches().unwrap();
    let manager = &f.state.watch;
    manager
        .update(&paused.id, paused.config.clone(), false)
        .unwrap();
    manager.remove(&gone.id).unwrap();
    f.list_ids(&["old", "new"]);
    let (summary, _) = manager.check_all(stale.clone(), false).await;
    assert_eq!(
        (summary.checked, summary.failed, f.limits().len()),
        (0, 0, 2)
    );
    let before = manager.find(&paused.id).unwrap();
    assert!(
        manager
            .check_watch(&stale[0], false)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(manager.find(&paused.id).unwrap(), before);
    assert!(f.state.queue.list_items().unwrap().is_empty());
    assert_eq!(f.check().await.checked, 0);
    let one = manager.check_now(Some(&paused.id)).await.unwrap();
    assert_eq!((one.checked, one.new_count), (1, 1));
    assert_eq!(f.state.queue.list_items().unwrap().len(), 1);
    assert!(!manager.find(&paused.id).unwrap().enabled);
}

#[tokio::test]
async fn the_timer_checks_what_is_due_and_notifies_once() {
    let f = Fixture::new();
    let sink = Arc::new(RecordingSink::default());
    f.state.attach_os_sink(sink.clone());
    f.list_ids(&["old"]);
    let first = f
        .follow(PLAYLIST, WatchTarget::Video, WatchAction::Notify)
        .await;
    f.follow(CHANNEL, WatchTarget::Video, WatchAction::Notify)
        .await;
    f.list_ids(&["old", "a", "b"]);
    let now = Utc::now().timestamp_millis();
    f.state
        .watch
        .check_due(|| {
            assert!(f.state.watch.check_lock.try_lock().is_err());
            now + 5 * HOUR_MS
        })
        .await;
    assert_eq!(f.limits().len(), 2, "six hours have not passed");

    f.state.watch.check_due(|| now + 7 * HOUR_MS).await;
    let notes = sink.0.lock().unwrap().clone();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].0, "4 new videos");
    assert_eq!(notes[0].1, "Title a\nTitle b\nTitle a\n…");

    // Disabled watches rest, failed ones come back after an hour, and a clock that was set back
    // does not stop the checks.
    let config = first.config.clone();
    f.state.watch.update(&first.id, config, false).unwrap();
    fs::remove_file(f.path("list.txt")).unwrap();
    let calls = f.limits().len();
    f.state.watch.check_due(|| now - HOUR_MS).await;
    assert_eq!(f.limits().len(), calls + 1);
    let now = Utc::now().timestamp_millis();
    f.state.watch.check_due(|| now + HOUR_MS / 2).await;
    assert_eq!(f.limits().len(), calls + 1);
    f.state.watch.check_due(|| now + 2 * HOUR_MS).await;
    assert_eq!(f.limits().len(), calls + 2);
    assert_eq!(sink.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn closing_the_app_ends_a_running_check() {
    let f = Fixture::new();
    f.list_ids(&["old"]);
    f.follow(PLAYLIST, WatchTarget::Video, WatchAction::Notify)
        .await;
    fs::write(f.path("list.txt"), "slow").unwrap();
    let watch = Arc::clone(&f.state.watch);
    let check = tokio::spawn(async move { watch.check_now(None).await.unwrap() });
    until("yt-dlp starts", || f.limits().len() == 2).await;
    assert!(f.state.watch.active.any());
    assert!(f.state.watch.snapshot().unwrap().checking_id.is_some());
    f.state.cancel_all_background_work();
    let summary = tokio::time::timeout(Duration::from_secs(5), check)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((summary.checked, summary.failed), (0, 0));
    assert!(!f.state.watch.active.any());
    let snapshot = f.state.watch.snapshot().unwrap();
    assert_eq!(snapshot.checking_id, None);
    assert_eq!(snapshot.watches[0].last_error, None);
}

#[tokio::test]
async fn addresses_and_options_are_checked_before_following() {
    let f = Fixture::new();
    f.list_ids(&["old"]);
    let add = |url: &str| {
        f.state
            .watch
            .add(request(url, WatchTarget::Both, WatchAction::Notify))
    };
    add(CHANNEL).await.unwrap();
    assert!(is_code(
        add("https://youtube.com/@DEMO/videos?x=1").await,
        listing::ERR_DUPLICATE
    ));
    // Another tab of the same channel is a list of its own.
    add("https://www.youtube.com/@demo/shorts").await.unwrap();
    assert!(is_code(
        add("https://www.youtube.com/watch?v=a&list=RDa").await,
        listing::ERR_MIX
    ));
    f.list(&[]);
    assert!(is_code(add(PLAYLIST).await, listing::ERR_EMPTY));

    let mut bad = request(PLAYLIST, WatchTarget::Video, WatchAction::Notify);
    bad.config.options.output_template = "../%(title)s.%(ext)s".into();
    assert!(f.state.watch.add(bad).await.is_err());
    let mut single = request(PLAYLIST, WatchTarget::Video, WatchAction::Notify);
    single.config.options.playlist_items = Some("1".into());
    single.config.options.start_time = Some("00:10".into());
    f.list_ids(&["old"]);
    let watch = f.state.watch.add(single).await.unwrap();
    assert_eq!(watch.config.options.playlist_items, None);
    assert_eq!(watch.config.options.start_time, None);
}

#[tokio::test]
async fn speech_watch_retry_uses_first_seen_current_option_and_only_the_linked_row() {
    for enabled in [false, true] {
        let f = Fixture::new();
        f.list_ids(&["old"]);
        let mut add = request(PLAYLIST, WatchTarget::Transcript, WatchAction::Queue);
        add.config.transcript.speech_fallback = true;
        let watch = f.state.watch.add(add).await.unwrap();
        f.list_ids(&["old", "new"]);
        f.check().await;
        let queue = &f.state.transcript_queue;
        let db = &f.state.db;
        let first = queue.list_items().unwrap().remove(0);
        assert!(!first.request.speech_fallback);
        let own = queue
            .add_item(TranscriptQueueAddRequest {
                url: first.url.clone(),
                request: Some(first.request.clone()),
            })
            .unwrap();
        let seen = db
            .get_watch_video(&watch.id, "new")
            .unwrap()
            .unwrap()
            .first_seen_at;
        let mut config = watch.config;
        config.transcript.timestamps = !first.request.timestamps;
        let limit = if enabled { 7 * DAY_MS } else { 3 * DAY_MS };
        for (age, option, expected) in [
            (DAY_MS - 1, true, false),
            (DAY_MS, true, true),
            (DAY_MS + 1, false, false),
            (2 * DAY_MS, true, true),
            (limit, enabled, enabled),
            (limit + 1, enabled, false),
        ] {
            db.update_transcript_queue_item_status(&first.id, "done", None)
                .unwrap();
            db.finish_watch_transcript(&first.id, true).unwrap();
            config.transcript.speech_fallback = option;
            f.state
                .watch
                .hand_over(&watch.id, &config, &[], seen + age)
                .await
                .unwrap();
            let row = db.get_transcript_queue_item(&first.id).unwrap().unwrap();
            if age > limit {
                assert_eq!(row.status, "done");
                assert!(
                    db.list_watch_transcript_retries(&watch.id, 0)
                        .unwrap()
                        .is_empty()
                );
            } else {
                assert_eq!(row.status, "queued");
                let mut original = first.request.clone();
                original.speech_fallback = expected;
                assert_eq!(
                    serde_json::from_str::<TranscriptRequest>(&row.request_json).unwrap(),
                    original
                );
            }
            assert!(!queue.is_running());
            assert_eq!(queue.list_items().unwrap()[1], own);
        }
    }
}

#[tokio::test]
async fn manual_watch_transcript_has_no_wait_and_no_speech_is_final() {
    let f = Fixture::new();
    f.list_ids(&["old"]);
    let mut add = request(PLAYLIST, WatchTarget::Transcript, WatchAction::Notify);
    add.config.transcript.speech_fallback = true;
    let watch = f.state.watch.add(add).await.unwrap();
    write_info(&f.path("info.json"), "{}");
    f.list_ids(&["old", "new"]);
    f.check().await;
    f.state
        .watch
        .handle_videos(
            vec![WatchVideoRef {
                watch_id: watch.id.clone(),
                video_id: "new".into(),
            }],
            WatchVideoAction::Transcript,
        )
        .await
        .unwrap();
    let queue = &f.state.transcript_queue;
    let item = queue.list_items().unwrap().remove(0);
    assert!(item.request.speech_fallback);
    until("manual run ends", || !queue.is_running()).await;
    let mut report = queue
        .run_single(
            TranscriptRequest {
                speech_fallback: false,
                ..item.request
            },
            None,
        )
        .await
        .unwrap();
    assert!(has_no_transcript(&report));
    report.skipped.as_mut().unwrap()[0].reason = "no_speech".into();
    f.state
        .watch
        .on_transcript_event(&TranscriptEvent::ItemCompleted {
            item_id: Some(item.id),
            report: Box::new(report),
            job: None,
        });
    assert!(
        f.state
            .db
            .list_watch_transcript_retries(&watch.id, 0)
            .unwrap()
            .is_empty()
    );
}
