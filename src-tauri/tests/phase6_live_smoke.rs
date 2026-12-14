use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rpms_media_tool_lib::AppState;
use rpms_media_tool_lib::error::AppError;
use rpms_media_tool_lib::player::{PreviewStreamKind, resolve_html5_preview};
use rpms_media_tool_lib::queue::{QueueAddRequest, QueueEvent, QueueItemStatus};
use rpms_media_tool_lib::storage::AppLanguage;
use rpms_media_tool_lib::tools::{ToolKind, require_tool};
use rpms_media_tool_lib::transcripts::{
    TranscriptOutputFormat, TranscriptQueueAddRequest, TranscriptQueueStatus, TranscriptRequest,
    TranscriptService, TranscriptServiceHooks, list_transcript_files, read_transcript_preview,
    search_transcripts_in_dir,
};
use rpms_media_tool_lib::tray::{OsIntegrationSink, TaskbarProgressMode, TaskbarProgressUpdate};
use rpms_media_tool_lib::ytdlp::cookies::detect_system_browser_profiles;
use rpms_media_tool_lib::ytdlp::models::{
    CookieSource, DownloadOptions, FormatOption, SUPPORTED_BROWSERS, VideoInfo,
};
use tempfile::tempdir;

const URL_ZOO: &str = "https://www.youtube.com/watch?v=jNQXAC9IVRw";
const URL_BBB: &str = "https://www.youtube.com/watch?v=YE7VzlLtp-4";
const URL_BBB_4K: &str = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";
const URL_JAWED_CHANNEL: &str = "https://www.youtube.com/@jawed";
const URL_PLAYLIST: &str =
    "https://www.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI";

#[derive(Default)]
struct RecordingOsSink {
    taskbar_updates: Mutex<Vec<TaskbarProgressUpdate>>,
    notifications: Mutex<Vec<(String, String)>>,
    tray_states: Mutex<Vec<(bool, AppLanguage)>>,
}

impl OsIntegrationSink for RecordingOsSink {
    fn set_taskbar_progress(&self, update: TaskbarProgressUpdate) {
        if let Ok(mut guard) = self.taskbar_updates.lock() {
            guard.push(update);
        }
    }

    fn notify(&self, title: &str, body: &str) {
        if let Ok(mut guard) = self.notifications.lock() {
            guard.push((title.to_string(), body.to_string()));
        }
    }

    fn sync_tray_state(&self, queue_running: bool, language: AppLanguage) {
        if let Ok(mut guard) = self.tray_states.lock() {
            guard.push((queue_running, language));
        }
    }

    fn sync_window_visibility(&self, _visible: bool, _queue_running: bool, _language: AppLanguage) {
    }
}

#[cfg(windows)]
fn count_running_processes(image_name: &str) -> usize {
    let output = StdCommand::new("tasklist")
        .args([
            "/FO",
            "CSV",
            "/NH",
            "/FI",
            &format!("IMAGENAME eq {image_name}"),
        ])
        .output()
        .expect("tasklist should run on Windows");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let needle = format!("\"{}\"", image_name.to_ascii_lowercase());
    stdout
        .lines()
        .filter(|line| line.to_ascii_lowercase().starts_with(&needle))
        .count()
}

#[cfg(not(windows))]
fn count_running_processes(_image_name: &str) -> usize {
    0
}

fn ffprobe_json(ffprobe_path: &Path, media_path: &Path) -> serde_json::Value {
    let output = StdCommand::new(ffprobe_path)
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-print_format",
            "json",
        ])
        .arg(media_path)
        .output()
        .expect("ffprobe executes");
    assert!(
        output.status.success(),
        "ffprobe failed on {}: {}",
        media_path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("parse ffprobe JSON")
}

#[tokio::test]
#[ignore = "requires live internet access to YouTube and local media tools"]
async fn phase6_live_formats_trim_metadata_thumbnail_and_playlist_items() {
    let data = tempdir().expect("data dir");
    let out = tempdir().expect("output dir");
    let state = AppState::initialize(data.path().to_path_buf(), None).expect("init AppState");

    let tools_cfg = state.tool_search_config().expect("tool cfg");
    let ffprobe_path = require_tool(ToolKind::Ffprobe, &tools_cfg).expect("ffprobe required");

    // 1. MP4 video download with embedded metadata & thumbnail
    let mp4_dir = out.path().join("mp4");
    let mp4_opts = DownloadOptions {
        url: URL_ZOO.to_string(),
        quality: "360p".to_string(),
        format: "mp4".to_string(),
        output_dir: mp4_dir.to_string_lossy().into_owned(),
        embed_metadata: true,
        embed_thumbnail: true,
        concurrent_fragments: 4,
        download_id: Some("p6-mp4".to_string()),
        ..Default::default()
    };
    let mp4_res = state
        .download_media(mp4_opts, |_| {})
        .await
        .expect("live mp4 download succeeds");
    assert_eq!(mp4_res.items.len(), 1);
    let mp4_path = PathBuf::from(mp4_res.items[0].file_path.as_deref().expect("mp4 path"));
    assert!(mp4_path.is_file(), "mp4 must exist on disk");
    let mp4_probe = ffprobe_json(&ffprobe_path, &mp4_path);
    let mp4_streams = mp4_probe["streams"].as_array().expect("streams array");
    assert!(
        mp4_streams.iter().any(|s| s["codec_type"] == "video"),
        "mp4 must contain a video stream"
    );
    assert!(
        mp4_streams.iter().any(|s| s["codec_type"] == "audio"),
        "mp4 must contain an audio stream"
    );
    assert!(
        mp4_probe["format"]["tags"]["title"]
            .as_str()
            .is_some_and(|t| t.to_ascii_lowercase().contains("zoo")),
        "mp4 must have embedded title metadata: {:?}",
        mp4_probe["format"]["tags"]
    );

    // 2. Trimmed MP3 (00:00:02..00:00:07) with embedded metadata & cover thumbnail
    let mp3_dir = out.path().join("mp3");
    let mp3_opts = DownloadOptions {
        url: URL_ZOO.to_string(),
        quality: "Audio Only".to_string(),
        format: "mp3".to_string(),
        audio_quality: "192".to_string(),
        output_dir: mp3_dir.to_string_lossy().into_owned(),
        embed_metadata: true,
        embed_thumbnail: true,
        start_time: Some("00:00:02".to_string()),
        end_time: Some("00:00:07".to_string()),
        download_id: Some("p6-mp3".to_string()),
        ..Default::default()
    };
    let mp3_res = state
        .download_media(mp3_opts, |_| {})
        .await
        .expect("live trimmed mp3 download succeeds");
    assert_eq!(mp3_res.items.len(), 1);
    assert_eq!(mp3_res.items[0].ext, "mp3");
    let mp3_path = PathBuf::from(mp3_res.items[0].file_path.as_deref().expect("mp3 path"));
    assert!(mp3_path.is_file(), "mp3 must exist on disk");
    let mp3_probe = ffprobe_json(&ffprobe_path, &mp3_path);
    let duration_sec: f64 = mp3_probe["format"]["duration"]
        .as_str()
        .expect("duration str")
        .parse()
        .expect("duration f64");
    assert!(
        (2.5..=9.0).contains(&duration_sec),
        "expected trimmed ~5s MP3 duration, got {duration_sec}s"
    );
    let mp3_streams = mp3_probe["streams"].as_array().expect("mp3 streams");
    assert!(
        mp3_streams.iter().any(|s| s["codec_name"] == "mp3"),
        "expected mp3 audio stream"
    );
    assert!(
        mp3_streams
            .iter()
            .any(|s| s["disposition"]["attached_pic"] == 1),
        "expected embedded cover art attached_pic stream in MP3: {mp3_streams:?}"
    );

    // 3. Playlist inspection + `--playlist-items` single-item trimmed download
    let entries = state
        .get_playlist_entries(URL_PLAYLIST, None)
        .await
        .expect("playlist entries");
    assert!(entries.len() >= 2, "expected at least 2 playlist entries");

    let pl_dir = out.path().join("playlist_item1");
    let pl_opts = DownloadOptions {
        url: URL_PLAYLIST.to_string(),
        quality: "Audio Only".to_string(),
        format: "mp3".to_string(),
        audio_quality: "128".to_string(),
        output_dir: pl_dir.to_string_lossy().into_owned(),
        playlist_items: Some("1".to_string()),
        start_time: Some("00:00:00".to_string()),
        end_time: Some("00:00:04".to_string()),
        embed_metadata: true,
        download_id: Some("p6-pl-1".to_string()),
        ..Default::default()
    };
    let pl_res = state
        .download_media(pl_opts, |_| {})
        .await
        .expect("live --playlist-items 1 download succeeds");
    assert_eq!(
        pl_res.items.len(),
        1,
        "--playlist-items 1 must download exactly 1 item"
    );
    let pl_fp = PathBuf::from(pl_res.items[0].file_path.as_deref().expect("pl file path"));
    assert!(pl_fp.is_file(), "playlist selected file must exist on disk");

    // SQLite history should contain all 3 completed downloads
    let history = state.list_history(None, Some(20)).expect("list history");
    assert_eq!(history.len(), 3);
}

#[tokio::test]
#[ignore = "requires live internet access to YouTube and local media tools"]
async fn phase6_live_parallel_queue_cancel_one_and_zero_zombies() {
    let data = tempdir().expect("data dir");
    let out = tempdir().expect("output dir");
    let state = AppState::initialize(data.path().to_path_buf(), None).expect("init AppState");

    let sink = Arc::new(RecordingOsSink::default());
    state.attach_os_sink(sink.clone());

    let mut settings = state.get_settings().expect("settings");
    settings.max_concurrent_downloads = 3;
    settings.notify_on_complete = true;
    settings.download_path = out.path().to_string_lossy().into_owned();
    state.save_settings(settings).expect("save settings");

    let item_fast_1 = state
        .queue
        .add_item(QueueAddRequest {
            url: URL_ZOO.to_string(),
            title: Some("Zoo MP4".to_string()),
            options: Some(DownloadOptions {
                url: URL_ZOO.to_string(),
                quality: "360p".to_string(),
                format: "mp4".to_string(),
                output_dir: out.path().join("q1").to_string_lossy().into_owned(),
                ..Default::default()
            }),
        })
        .expect("add item 1");

    let item_cancel = state
        .queue
        .add_item(QueueAddRequest {
            url: URL_BBB_4K.to_string(),
            title: Some("BBB 4K To Cancel".to_string()),
            options: Some(DownloadOptions {
                url: URL_BBB_4K.to_string(),
                quality: "Best Quality".to_string(),
                format: "mp4".to_string(),
                output_dir: out.path().join("q2_cancel").to_string_lossy().into_owned(),
                ..Default::default()
            }),
        })
        .expect("add item 2");

    let item_fast_3 = state
        .queue
        .add_item(QueueAddRequest {
            url: URL_ZOO.to_string(),
            title: Some("Zoo MP3 Trimmed".to_string()),
            options: Some(DownloadOptions {
                url: URL_ZOO.to_string(),
                quality: "Audio Only".to_string(),
                format: "mp3".to_string(),
                audio_quality: "128".to_string(),
                output_dir: out.path().join("q3").to_string_lossy().into_owned(),
                start_time: Some("00:00:01".to_string()),
                end_time: Some("00:00:05".to_string()),
                ..Default::default()
            }),
        })
        .expect("add item 3");

    let mut rx = state.queue.subscribe_broadcast();
    let cancel_target_id = item_cancel.id.clone();
    let queue_for_cancel = Arc::clone(&state.queue);
    let cancel_task = tokio::spawn(async move {
        let mut saw_downloading = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
                Ok(Ok(QueueEvent::ItemStatusChanged {
                    item_id,
                    status: QueueItemStatus::Downloading,
                    ..
                })) if item_id == cancel_target_id => {
                    saw_downloading = true;
                }
                Ok(Ok(QueueEvent::ItemProgress { item_id, .. }))
                | Ok(Ok(QueueEvent::ItemLog { item_id, .. }))
                    if item_id == cancel_target_id =>
                {
                    let cancelled = queue_for_cancel
                        .cancel_item(&cancel_target_id)
                        .expect("cancel item 2");
                    assert!(cancelled, "cancel_item must return true for active item");
                    return true;
                }
                Ok(Ok(QueueEvent::QueueCompleted { .. })) => break,
                _ => {
                    if saw_downloading {
                        let _ = queue_for_cancel.cancel_item(&cancel_target_id);
                        return true;
                    }
                }
            }
        }
        false
    });

    let summary = state.queue.start().await.expect("start parallel queue");
    assert_eq!(summary.max_concurrent, 3);

    let cancelled_mid_flight = cancel_task.await.expect("cancel task join");
    assert!(
        cancelled_mid_flight,
        "target parallel item must be cancelled mid-flight"
    );

    tokio::time::timeout(Duration::from_secs(60), state.queue.wait_until_idle())
        .await
        .expect("parallel queue must settle cleanly");

    let items = state.queue.list_items().expect("list queue");
    let status_of = |id: &str| {
        items
            .iter()
            .find(|i| i.id == id)
            .expect("item present")
            .status
    };
    assert_eq!(status_of(&item_fast_1.id), QueueItemStatus::Done);
    assert_eq!(status_of(&item_cancel.id), QueueItemStatus::Cancelled);
    assert_eq!(status_of(&item_fast_3.id), QueueItemStatus::Done);

    // Allow OS process table a short moment to reap terminated handles, then verify ZERO zombies.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        count_running_processes("yt-dlp.exe"),
        0,
        "no zombie yt-dlp.exe process may remain after mid-flight parallel cancellation"
    );
    assert_eq!(
        count_running_processes("ffmpeg.exe"),
        0,
        "no zombie ffmpeg.exe process may remain after mid-flight parallel cancellation"
    );

    // Verify OS integration hooks (taskbar progress, tray state, desktop notification)
    let bars = sink.taskbar_updates.lock().expect("bars").clone();
    assert!(
        bars.iter().any(|u| u.mode == TaskbarProgressMode::Normal),
        "expected Normal taskbar progress updates during active run: {bars:?}"
    );
    assert_eq!(
        bars.last().map(|u| u.mode),
        Some(TaskbarProgressMode::None),
        "taskbar progress must reset to None after completion"
    );

    let tray_states = sink.tray_states.lock().expect("tray").clone();
    assert!(tray_states.iter().any(|(running, _)| *running));
    assert_eq!(tray_states.last().map(|(running, _)| *running), Some(false));

    let notes = sink.notifications.lock().expect("notes").clone();
    assert!(
        !notes.is_empty(),
        "expected queue completion desktop notification"
    );
}

#[test]
#[ignore = "requires live internet access to YouTube and local media tools"]
fn phase6_live_sqlite_crash_recovery_downloading_to_queued() {
    let data = tempdir().expect("data dir");
    let out = tempdir().expect("output dir");

    let item_id = {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("build isolated runtime");

        let state = AppState::initialize(data.path().to_path_buf(), None).expect("init AppState");
        let item = state
            .queue
            .add_item(QueueAddRequest {
                url: URL_BBB_4K.to_string(),
                title: Some("Crash Recovery Video".to_string()),
                options: Some(DownloadOptions {
                    url: URL_BBB_4K.to_string(),
                    quality: "Best Quality".to_string(),
                    format: "mp4".to_string(),
                    output_dir: out.path().to_string_lossy().into_owned(),
                    ..Default::default()
                }),
            })
            .expect("add queue item");

        rt.block_on(async {
            let _ = state.queue.start().await.expect("start queue");
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let row = state
                    .db
                    .get_queue_item(&item.id)
                    .expect("get queue row")
                    .expect("row exists");
                if row.status == "downloading" && count_running_processes("yt-dlp.exe") > 0 {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for real yt-dlp item to enter 'downloading' in SQLite"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });

        // Simulate abrupt app exit while item is persisted as `downloading` in SQLite:
        // Do NOT call `queue.stop()`. Cancel OS handles via emergency cancel + abrupt runtime shutdown.
        let id_copy = item.id.clone();
        drop(state);
        rt.shutdown_timeout(Duration::from_millis(50));
        id_copy
    };

    // Wait briefly for Win32 Job Object handle closure to terminate child processes.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        count_running_processes("yt-dlp.exe"),
        0,
        "Job Object must terminate yt-dlp.exe on abrupt drop/shutdown"
    );

    // Verify directly against raw on-disk SQLite BEFORE AppState::initialize runs that
    // the abrupt shutdown genuinely left the row stuck in `'downloading'`.
    {
        let raw_conn =
            rusqlite::Connection::open(data.path().join("app.db")).expect("open raw app.db");
        let persisted_status: String = raw_conn
            .query_row(
                "SELECT status FROM queue_items WHERE id = ?1",
                rusqlite::params![item_id],
                |row| row.get(0),
            )
            .expect("query raw persisted status");
        assert_eq!(
            persisted_status, "downloading",
            "abrupt crash must leave queue row in 'downloading' on disk prior to startup recovery"
        );
    }

    // Reopen fresh AppState on the same data_dir -> startup SQLite recovery must transition
    // `'downloading'` -> `'queued'` and reset progress to 0.0!
    let reopened =
        AppState::initialize(data.path().to_path_buf(), None).expect("reopen AppState after crash");
    let recovered = reopened
        .queue
        .list_items()
        .expect("list recovered items")
        .into_iter()
        .find(|i| i.id == item_id)
        .expect("recovered item exists");
    assert_eq!(
        recovered.status,
        QueueItemStatus::Queued,
        "interrupted 'downloading' row must recover to 'queued' on startup"
    );
    assert!((recovered.progress_pct - 0.0).abs() < f64::EPSILON);
}

#[tokio::test]
#[ignore = "requires live internet access to YouTube and local media tools"]
async fn phase6_live_transcript_matrix_resume_queue_and_turkish_preview() {
    let data = tempdir().expect("data dir");
    let work = tempdir().expect("transcript work dir");
    let state = AppState::initialize(data.path().to_path_buf(), None).expect("init AppState");
    let runtime = state.resolve_ytdlp_runtime().expect("discover runtime");
    let service = TranscriptService::from_runtime(runtime);

    let make_req = |url: &str, out_dir: &Path| TranscriptRequest {
        url: url.to_string(),
        output_dir: out_dir.to_string_lossy().into_owned(),
        languages: vec!["en".to_string(), "en-US".to_string(), "en-orig".to_string()],
        output_format: TranscriptOutputFormat::Both,
        timestamps: false,
        metadata_only: false,
        dry_run: false,
        force: false,
        manual_only: false,
        auto_fallback: true,
        keep_cues: false,
        start_index: None,
        end_index: None,
        max_videos: Some(1),
        retries: 2,
        retry_delay: 1.0,
        progress_interval: 10,
        delay: 0.0,
        cookie_source: CookieSource::None,
        job_id: None,
    };

    // 1. dry_run: plans work without writing transcript files
    let dry_dir = work.path().join("dry");
    let mut dry_req = make_req(URL_JAWED_CHANNEL, &dry_dir);
    dry_req.dry_run = true;
    let dry_rep = service
        .process(&dry_req, &TranscriptServiceHooks::default())
        .await
        .expect("live dry_run");
    assert!(dry_rep.dry_run);
    assert_eq!(dry_rep.would_process_count, Some(1));
    assert!(
        !dry_dir.exists()
            || list_transcript_files(&dry_dir)
                .map(|v| v.is_empty())
                .unwrap_or(true),
        "dry_run must not write transcript files"
    );

    // 2. metadata_only: writes videos.json + videos.csv without transcript .txt/.md files
    let meta_dir = work.path().join("meta_only");
    let mut meta_req = make_req(URL_JAWED_CHANNEL, &meta_dir);
    meta_req.metadata_only = true;
    let meta_rep = service
        .process(&meta_req, &TranscriptServiceHooks::default())
        .await
        .expect("live metadata_only");
    assert!(meta_rep.metadata_only);
    assert!(
        Path::new(meta_rep.videos_json_path.as_deref().expect("videos.json")).is_file(),
        "videos.json must exist"
    );
    assert!(
        Path::new(meta_rep.videos_csv_path.as_deref().expect("videos.csv")).is_file(),
        "videos.csv must exist"
    );
    assert!(
        list_transcript_files(&meta_dir)
            .expect("list meta dir")
            .is_empty(),
        "metadata_only must not create .txt/.md transcripts"
    );

    // 3. txt + timestamps -> format-aware resume/repair to `both` -> full resume skip
    let resume_dir = work.path().join("resume_matrix");
    let mut txt_req = make_req(URL_JAWED_CHANNEL, &resume_dir);
    txt_req.output_format = TranscriptOutputFormat::Txt;
    txt_req.timestamps = true;
    let txt_rep = service
        .process(&txt_req, &TranscriptServiceHooks::default())
        .await
        .expect("live txt + timestamps");
    assert_eq!(txt_rep.processed_count, Some(1));
    let files_after_txt = list_transcript_files(&resume_dir).expect("list after txt");
    assert_eq!(files_after_txt.len(), 1);
    assert_eq!(files_after_txt[0].format, "txt");
    assert!(files_after_txt[0].timestamps);

    // Upgrade same dir to `both`: must repair missing `.md`!
    let mut repair_req = make_req(URL_JAWED_CHANNEL, &resume_dir);
    repair_req.output_format = TranscriptOutputFormat::Both;
    repair_req.timestamps = true;
    let repair_rep = service
        .process(&repair_req, &TranscriptServiceHooks::default())
        .await
        .expect("live format-aware partial repair");
    assert_eq!(repair_rep.partial_repaired_count, Some(1));
    assert_eq!(repair_rep.processed_count, Some(1));
    let files_after_repair = list_transcript_files(&resume_dir).expect("list after repair");
    assert_eq!(files_after_repair.len(), 2);
    assert!(files_after_repair.iter().any(|f| f.format == "md"));
    assert!(files_after_repair.iter().any(|f| f.format == "txt"));

    // Run `both` again without `force`: must skip existing cleanly!
    let skip_rep = service
        .process(&repair_req, &TranscriptServiceHooks::default())
        .await
        .expect("live resume skip");
    assert_eq!(skip_rep.existing_count, Some(1));
    assert_eq!(skip_rep.processed_count, Some(0));

    // 4. md-only on fresh directory
    let md_dir = work.path().join("md_only");
    let mut md_req = make_req(URL_ZOO, &md_dir);
    md_req.output_format = TranscriptOutputFormat::Md;
    let md_rep = service
        .process(&md_req, &TranscriptServiceHooks::default())
        .await
        .expect("live md-only");
    assert_eq!(md_rep.processed_count, Some(1));
    let md_files = list_transcript_files(&md_dir).expect("list md dir");
    assert_eq!(md_files.len(), 1);
    assert_eq!(md_files[0].format, "md");

    // 5. Multi-URL sequential transcript queue via AppState::transcript_queue + SQLite transcript_jobs
    let q_dir = work.path().join("seq_queue");
    let q_req_1 = make_req(URL_ZOO, &q_dir);
    let q_req_2 = make_req(URL_BBB, &q_dir);
    let added = state
        .transcript_queue
        .add_items(vec![
            TranscriptQueueAddRequest {
                url: URL_ZOO.to_string(),
                request: Some(q_req_1),
            },
            TranscriptQueueAddRequest {
                url: URL_BBB.to_string(),
                request: Some(q_req_2),
            },
        ])
        .expect("enqueue 2 live transcript URLs");
    assert_eq!(added.len(), 2);

    let _ = state
        .transcript_queue
        .start()
        .await
        .expect("start sequential transcript queue");
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let snap = state.transcript_queue.snapshot().expect("snapshot");
        if !snap.summary.running && snap.summary.done == 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "transcript queue timed out: {snap:?}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let q_items = state.transcript_queue.list_items().expect("list tq items");
    assert!(
        q_items
            .iter()
            .all(|i| i.status == TranscriptQueueStatus::Done),
        "both queued transcript URLs must complete: {q_items:?}"
    );
    let jobs = state
        .transcript_queue
        .list_jobs(None, Some(20))
        .expect("list transcript jobs");
    assert_eq!(jobs.len(), 2, "SQLite must record both transcript jobs");

    // 6. In-app preview & UTF-8 / Turkish in-file + folder-wide search
    let live_md = files_after_repair
        .iter()
        .find(|f| f.format == "md")
        .expect("live md");
    let live_preview = read_transcript_preview(
        Path::new(&live_md.path),
        Some(&resume_dir),
        Some("elephants"),
        false,
        None,
    )
    .expect("preview live md");
    assert!(live_preview.total_matches >= 1);
    assert_eq!(
        live_preview.frontmatter.get("video_id").map(String::as_str),
        Some("jNQXAC9IVRw")
    );

    let live_dir_search = search_transcripts_in_dir(&resume_dir, "elephants", false, None, None)
        .expect("dir search live");
    assert_eq!(live_dir_search.files_scanned, 2);
    assert!(live_dir_search.total_matches >= 2);

    // UTF-8 Turkish preview & folder-wide search verification (İ/ı/ş/ğ/ç/ö/ü)
    let tr_dir = work.path().join("turkish_utf8").join("kanal").join("md");
    fs::create_dir_all(&tr_dir).expect("mkdir tr");
    let tr_file = tr_dir.join("001_istanbul_sohbeti.md");
    fs::write(
        &tr_file,
        "---\ntitle: \"İstanbul Şehir Günlüğü\"\nvideo_id: tr001\ntimestamps: true\n---\n\n[00:00:01] İstanbul'da ışıklar çok güzel görünüyor.\n[00:00:05] Öğrenciler Türkçe çağdaş edebiyat konuşuyor.\n",
    )
    .expect("write tr md");

    let tr_prev = read_transcript_preview(
        &tr_file,
        Some(&work.path().join("turkish_utf8")),
        Some("istanbul"),
        false,
        None,
    )
    .expect("preview turkish md");
    assert_eq!(tr_prev.total_matches, 1);
    assert_eq!(tr_prev.matches[0].line_number, 1);
    let matched_slice: String = tr_prev.matches[0]
        .line_text
        .chars()
        .skip(tr_prev.matches[0].column_start)
        .take(tr_prev.matches[0].column_end - tr_prev.matches[0].column_start)
        .collect();
    assert_eq!(matched_slice, "İstanbul");

    let tr_search = search_transcripts_in_dir(
        &work.path().join("turkish_utf8"),
        "ISIKLAR".replace('S', "Ş").as_str(),
        false,
        Some("md"),
        None,
    )
    .expect("turkish folder search");
    assert_eq!(tr_search.total_matches, 1);
    assert_eq!(tr_search.hits[0].file.video_id.as_deref(), Some("tr001"));
}

#[tokio::test]
#[ignore = "requires live internet access to YouTube and local media tools"]
async fn phase6_live_player_ffplay_cookies_lock_retry_and_os_hooks() {
    let data = tempdir().expect("data dir");
    let out = tempdir().expect("out dir");
    let state = AppState::initialize(data.path().to_path_buf(), None).expect("init AppState");

    // 1. Live Player stream resolution on real YouTube
    let resolution = state
        .resolve_player_preview(URL_ZOO, None)
        .await
        .expect("resolve live player preview");
    assert!(resolution.title.to_ascii_lowercase().contains("zoo"));
    assert!(
        resolution.ffplay_stream_url.is_some(),
        "real video must always resolve an ffplay stream URL"
    );
    if resolution.warning_code.as_deref() == Some("SPLIT_STREAMS_ONLY") {
        assert!(
            resolution.ffplay_audio_url.is_some(),
            "split-DASH YouTube stream must resolve a paired audio stream URL for ffplay muxing"
        );
    }

    // Launch real ffplay directly against the live YouTube URL (exercising split-DASH ffmpeg|ffplay
    // muxing when YouTube serves separate video+audio tracks), then kill ffplay and confirm ZERO
    // zombie ffmpeg.exe or ffplay.exe remain.
    let live_launched = state
        .launch_ffplay(
            URL_ZOO,
            Some("Phase 6 Live Split-DASH ffplay Smoke"),
            None,
            false,
            None,
        )
        .await
        .expect("live YouTube ffplay launch succeeds");
    assert!(
        live_launched
            .program
            .to_ascii_lowercase()
            .contains("ffplay"),
        "expected ffplay binary, got {}",
        live_launched.program
    );
    if resolution.ffplay_audio_url.is_some() {
        assert!(
            live_launched.split_muxed,
            "split-DASH YouTube launch must use ffmpeg->ffplay Matroska copy pipe"
        );
        assert!(live_launched.audio_target.is_some());
    }
    let live_ffplay_pid = live_launched.pid.expect("live ffplay pid");
    assert!(live_ffplay_pid > 0);
    tokio::time::sleep(Duration::from_millis(800)).await;
    #[cfg(windows)]
    {
        let _ = StdCommand::new("taskkill")
            .args(["/F", "/PID", &live_ffplay_pid.to_string()])
            .output();
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        count_running_processes("ffplay.exe"),
        0,
        "no ffplay.exe may linger after terminating live test player"
    );
    assert_eq!(
        count_running_processes("ffmpeg.exe"),
        0,
        "no zombie ffmpeg.exe may linger after closing split-DASH ffplay window"
    );

    // Also verify HTML5 progressive resolution contract on progressive H.264 MP4 metadata
    let synthetic_progressive = VideoInfo {
        http_headers: Default::default(),
        id: "prog1".to_string(),
        title: "Progressive Test".to_string(),
        webpage_url: "https://example.com/v".to_string(),
        uploader: None,
        channel: None,
        duration: Some(15.0),
        view_count: None,
        upload_date: None,
        description: None,
        thumbnail: None,
        ext: Some("mp4".to_string()),
        stream_url: None,
        filesize: None,
        filesize_approx: None,
        is_playlist: false,
        playlist_count: None,
        formats: vec![FormatOption {
            http_headers: Default::default(),
            format_id: "18".to_string(),
            ext: "mp4".to_string(),
            format_note: Some("360p".to_string()),
            resolution: Some("640x360".to_string()),
            width: Some(640),
            height: Some(360),
            fps: Some(30.0),
            vcodec: Some("avc1.42001E".to_string()),
            acodec: Some("mp4a.40.2".to_string()),
            protocol: Some("https".to_string()),
            url: Some("https://cdn.example/video.mp4".to_string()),
            filesize: None,
            filesize_approx: None,
            tbr: Some(500.0),
            abr: None,
            vbr: None,
        }],
        entries: Vec::new(),
    };
    let prog_res = resolve_html5_preview(&synthetic_progressive, &CookieSource::None);
    assert!(prog_res.html5_compatible);
    assert_eq!(
        prog_res.preview_stream.as_ref().map(|s| s.kind),
        Some(PreviewStreamKind::Progressive)
    );

    // 2. Real local ffplay.exe launch against a freshly downloaded tiny clip (then cleanly terminate PID)
    let dl = state
        .download_media(
            DownloadOptions {
                url: URL_ZOO.to_string(),
                quality: "360p".to_string(),
                format: "mp4".to_string(),
                output_dir: out.path().to_string_lossy().into_owned(),
                start_time: Some("00:00:00".to_string()),
                end_time: Some("00:00:04".to_string()),
                download_id: Some("p6-ffplay-clip".to_string()),
                ..Default::default()
            },
            |_| {},
        )
        .await
        .expect("download tiny clip for ffplay");
    let local_clip = dl.items[0]
        .file_path
        .as_deref()
        .expect("local clip file path");

    let launched = state
        .launch_ffplay(
            local_clip,
            Some("Phase 6 Live ffplay Smoke"),
            None,
            true,
            None,
        )
        .await
        .expect("real ffplay.exe launch succeeds");
    assert!(!launched.split_muxed);
    assert!(
        launched.program.to_ascii_lowercase().contains("ffplay"),
        "expected ffplay binary, got {}",
        launched.program
    );
    let ffplay_pid = launched.pid.expect("ffplay pid");
    assert!(ffplay_pid > 0);
    // Terminate test ffplay window immediately so it doesn't linger on desktop
    #[cfg(windows)]
    {
        let _ = StdCommand::new("taskkill")
            .args(["/F", "/PID", &ffplay_pid.to_string()])
            .output();
    }

    // 3. Real OS browser profile detection
    let browsers = detect_system_browser_profiles();
    assert_eq!(browsers.len(), SUPPORTED_BROWSERS.len());

    // 4. COOKIE_DB_LOCKED -> 1-click retry flow through AppState
    let retry_work = tempdir().expect("retry stub dir");
    let marker = retry_work.path().join("attempt1.done");
    let info_json = retry_work.path().join("retry_info.json");
    fs::write(
        &info_json,
        r#"{"id":"retry1","title":"Unlocked After Retry","webpage_url":"https://example.com/retry","duration":10,"formats":[{"format_id":"18","ext":"mp4","height":360,"vcodec":"avc1","acodec":"mp4a","protocol":"https","url":"https://cdn.example/r.mp4"}]}"#,
    )
    .expect("write retry info");

    #[cfg(windows)]
    let stub = {
        let p = retry_work.path().join("cookie_lock_retry_stub.cmd");
        let script = format!(
            "@echo off\r\nif exist \"{}\" (\r\n  type \"{}\"\r\n  exit /b 0\r\n)\r\necho 1>\"{}\"\r\necho ERROR: Could not copy Chrome cookie database. 1>&2\r\nexit /b 1\r\n",
            marker.display(),
            info_json.display(),
            marker.display()
        );
        fs::write(&p, script).expect("write cmd stub");
        p
    };
    #[cfg(unix)]
    let stub = {
        use std::os::unix::fs::PermissionsExt;
        let p = retry_work.path().join("cookie_lock_retry_stub.sh");
        let script = format!(
            "#!/bin/sh\nif [ -f '{}' ]; then cat '{}'; exit 0; fi\ntouch '{}'\necho 'ERROR: Could not copy Chrome cookie database.' >&2\nexit 1\n",
            marker.display(),
            info_json.display(),
            marker.display()
        );
        fs::write(&p, script).expect("write sh stub");
        let mut perms = fs::metadata(&p).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&p, perms).expect("chmod");
        p
    };

    let mut settings = state.get_settings().expect("settings");
    settings
        .custom_tool_paths
        .insert(ToolKind::YtDlp, stub.to_string_lossy().into_owned());
    state.save_settings(settings).expect("save stub path");

    let cookie_src = Some(CookieSource::Browser {
        browser: "chrome".to_string(),
        profile: None,
    });
    let first_err = state
        .get_info("https://example.com/retry", cookie_src.clone())
        .await
        .expect_err("first attempt must fail with COOKIE_DB_LOCKED");
    assert!(matches!(first_err, AppError::CookieDbLocked { .. }));
    assert_eq!(first_err.code(), "COOKIE_DB_LOCKED");

    // 1-click retry immediately succeeds once browser lock clears
    let second_ok = state
        .get_info("https://example.com/retry", cookie_src)
        .await
        .expect("retry attempt must succeed after browser unlocked");
    assert_eq!(second_ok.title, "Unlocked After Retry");
}
