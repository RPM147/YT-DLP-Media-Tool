use super::*;
use crate::AppState;
use crate::process::fixtures::media_stub;
use crate::tools::ToolKind;
use crate::tray::TaskbarProgressUpdate;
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
    f.list_ids(&["old", "a", "b", "c", "d"]);
    f.check().await;
    assert_eq!(f.state.queue.list_items().unwrap().len(), 2);
    assert!(f.new_ids().is_empty());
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
    f.state.watch.check_due(now + 5 * HOUR_MS).await;
    assert_eq!(f.limits().len(), 2, "six hours have not passed");

    f.state.watch.check_due(now + 7 * HOUR_MS).await;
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
    f.state.watch.check_due(now - HOUR_MS).await;
    assert_eq!(f.limits().len(), calls + 1);
    let now = Utc::now().timestamp_millis();
    f.state.watch.check_due(now + HOUR_MS / 2).await;
    assert_eq!(f.limits().len(), calls + 1);
    f.state.watch.check_due(now + 2 * HOUR_MS).await;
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
