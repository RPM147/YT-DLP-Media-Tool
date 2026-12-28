use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tempfile::tempdir;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, AppResult};
use crate::queue::QueueManager;
use crate::storage::db::Database;
use crate::storage::{AppLanguage, AppSettings};
use crate::transcripts::io::{
    build_md_content, build_txt_content, normalize_channel_url, write_videos_csv,
};
use crate::transcripts::models::{
    DEFAULT_TRANSCRIPT_LANGUAGES, DEFAULT_TRANSCRIPT_OUTPUT_FORMAT,
    DEFAULT_TRANSCRIPT_PROGRESS_INTERVAL, MetadataVideoRow, RawVideoEntry, SubtitleType,
    TranscriptEvent, TranscriptOutputFormat, TranscriptProcessedItem, TranscriptProgress,
    TranscriptQueueAddRequest, TranscriptQueueStatus, TranscriptRequest, TranscriptSkippedItem,
    TranscriptVideo, VideoAction, VideoSubtitleMetadata,
};
use crate::transcripts::service::{
    CliYtDlpTranscriptAdapter, SleeperFn, TranscriptService, TranscriptServiceHooks,
    TranscriptYtDlpAdapter, build_transcript_download_subtitle_args, build_transcript_list_args,
    build_transcript_metadata_args, parse_list_videos_json, parse_video_subtitle_metadata_json,
    retry_async, validate_transcript_request,
};
use crate::transcripts::subtitle_parser::{
    format_timestamp, parse_subtitle_file, pick_english_subtitle, pick_subtitle,
    subtitle_skip_message, subtitle_skip_reason,
};
use crate::transcripts::{TranscriptQueueManager, list_transcript_files, read_transcript_preview};
use crate::tray::{OsIntegrationSink, TaskbarProgressUpdate};
use crate::ytdlp::args::YtDlpRuntimePaths;
use crate::ytdlp::models::CookieSource;
use crate::ytdlp::{ActiveDownloads, ResolvedYtDlpRuntime};

fn instant_sleeper() -> SleeperFn {
    Arc::new(|_| Box::pin(async {}))
}

#[derive(Default)]
struct RecordingOsSink {
    notifications: Mutex<Vec<(String, String)>>,
}

impl OsIntegrationSink for RecordingOsSink {
    fn set_taskbar_progress(&self, _update: TaskbarProgressUpdate) {}
    fn notify(&self, title: &str, body: &str) {
        self.notifications
            .lock()
            .expect("lock")
            .push((title.to_string(), body.to_string()));
    }
    fn sync_tray_state(&self, _queue_running: bool, _language: AppLanguage) {}
    fn sync_window_visibility(&self, _visible: bool, _queue_running: bool, _language: AppLanguage) {
    }
}

type ListFn =
    Arc<dyn Fn(&str, &CookieSource) -> AppResult<(String, Vec<RawVideoEntry>)> + Send + Sync>;
type MetaFn = Arc<dyn Fn(&str, &CookieSource) -> AppResult<VideoSubtitleMetadata> + Send + Sync>;
type SubFn = Arc<
    dyn Fn(&str, &str, &str, SubtitleType, &Path, &CookieSource) -> AppResult<Option<PathBuf>>
        + Send
        + Sync,
>;

struct MockAdapter {
    list_fn: ListFn,
    meta_fn: MetaFn,
    sub_fn: SubFn,
}

impl MockAdapter {
    fn simple(
        channel: &str,
        videos: Vec<RawVideoEntry>,
        subtitles: Vec<&str>,
        vtt_body: &str,
    ) -> Arc<Self> {
        let ch = channel.to_string();
        let vids = videos;
        let subs: Vec<String> = subtitles.into_iter().map(ToString::to_string).collect();
        let body = vtt_body.to_string();
        let ch_meta = ch.clone();

        Arc::new(Self {
            list_fn: Arc::new(move |_url, _cookies| Ok((ch.clone(), vids.clone()))),
            meta_fn: Arc::new(move |url, _cookies| {
                let vid = url.rsplit('=').next().unwrap_or("vid1").to_string();
                Ok(VideoSubtitleMetadata {
                    id: vid.clone(),
                    title: Some("New Video".to_string()),
                    channel: Some(ch_meta.clone()),
                    uploader: None,
                    upload_date: Some("20240101".to_string()),
                    subtitles: subs.clone(),
                    automatic_captions: Vec::new(),
                    ..Default::default()
                })
            }),
            sub_fn: Arc::new(move |_url, video_id, lang, _sub_type, out_dir, _cookies| {
                let p = out_dir.join(format!("{video_id}.{lang}.vtt"));
                fs::write(&p, &body)?;
                Ok(Some(p))
            }),
        })
    }
}

#[async_trait]
impl TranscriptYtDlpAdapter for MockAdapter {
    async fn list_videos(
        &self,
        url: &str,
        cookie_source: &CookieSource,
        _cancel: Option<CancellationToken>,
    ) -> AppResult<(String, Vec<RawVideoEntry>)> {
        (self.list_fn)(url, cookie_source)
    }

    async fn fetch_metadata(
        &self,
        video_url: &str,
        cookie_source: &CookieSource,
        _cancel: Option<CancellationToken>,
    ) -> AppResult<VideoSubtitleMetadata> {
        (self.meta_fn)(video_url, cookie_source)
    }

    async fn download_subtitle(
        &self,
        video_url: &str,
        video_id: &str,
        lang: &str,
        sub_type: SubtitleType,
        out_dir: &Path,
        cookie_source: &CookieSource,
        _cancel: Option<CancellationToken>,
    ) -> AppResult<Option<PathBuf>> {
        (self.sub_fn)(video_url, video_id, lang, sub_type, out_dir, cookie_source)
    }
}

fn make_request(out_dir: &Path) -> TranscriptRequest {
    TranscriptRequest {
        url: "https://www.youtube.com/@test/videos".to_string(),
        output_dir: out_dir.to_string_lossy().into_owned(),
        delay: 0.0,
        ..Default::default()
    }
}

fn sample_video(id: &str, title: &str, upload_date: Option<&str>) -> RawVideoEntry {
    RawVideoEntry {
        live_or_upcoming: false,
        over_speech_limit: false,
        id: id.to_string(),
        title: title.to_string(),
        url: format!("https://www.youtube.com/watch?v={id}"),
        upload_date: upload_date.map(ToString::to_string),
    }
}

fn write_existing_pair(
    base_dir: &Path,
    channel: &str,
    basename: &str,
    video_id: &str,
    title: &str,
    include_txt: bool,
    include_md: bool,
) {
    let txt_dir = base_dir.join("txt");
    let md_dir = base_dir.join("md");
    fs::create_dir_all(&txt_dir).expect("mkdir txt");
    fs::create_dir_all(&md_dir).expect("mkdir md");
    if include_txt {
        fs::write(
            txt_dir.join(format!("{basename}.txt")),
            build_txt_content("Existing transcript"),
        )
        .expect("write txt");
    }
    if include_md {
        fs::write(
            md_dir.join(format!("{basename}.md")),
            build_md_content(
                title,
                &format!("https://www.youtube.com/watch?v={video_id}"),
                "2026-06-06",
                channel,
                video_id,
                "Existing transcript",
                false,
                false,
            ),
        )
        .expect("write md");
    }
}

// ═══════════════════════════════════════════════════════════════════════════
//  PHASE 2 & 3 PARITY TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn phase2_dry_run_writes_no_files_and_does_not_fetch_metadata() {
    let dir = tempdir().expect("tempdir");
    let adapter = Arc::new(MockAdapter {
        list_fn: Arc::new(|_, _| {
            Ok((
                "Test Channel".to_string(),
                vec![sample_video("vid1", "New Video", Some("20240101"))],
            ))
        }),
        meta_fn: Arc::new(|_, _| panic!("dry-run must not fetch metadata")),
        sub_fn: Arc::new(|_, _, _, _, _, _| panic!("dry-run must not download subtitle")),
    });

    let service = TranscriptService::new(adapter).with_sleeper(instant_sleeper());
    let mut req = make_request(dir.path());
    req.dry_run = true;

    let report = service
        .process(&req, &TranscriptServiceHooks::default())
        .await
        .expect("dry run");

    assert!(report.dry_run);
    assert_eq!(report.would_process_count, Some(1));
    assert_eq!(report.would_write_files, Some(false));
    assert_eq!(fs::read_dir(dir.path()).expect("readdir").count(), 0);
}

#[tokio::test]
async fn phase2_process_writes_transcript_pair_and_cleans_entities_and_cues() {
    let dir = tempdir().expect("tempdir");
    let adapter = MockAdapter::simple(
        "Test Channel",
        vec![sample_video("vid1", "New Video", Some("20240101"))],
        vec!["en"],
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHello &amp; welcome [Music]\n",
    );

    let service = TranscriptService::new(adapter).with_sleeper(instant_sleeper());
    let report = service
        .process(
            &make_request(dir.path()),
            &TranscriptServiceHooks::default(),
        )
        .await
        .expect("process");

    let base = dir.path().join("test-channel");
    let txt_path = base.join("txt").join("001_new-video.txt");
    let md_path = base.join("md").join("001_new-video.md");

    assert_eq!(report.processed_count, Some(1));
    assert!(txt_path.is_file());
    assert!(md_path.is_file());
    let txt = fs::read_to_string(&txt_path).expect("read txt");
    assert!(txt.contains("Hello & welcome"));
    assert!(!txt.contains("[Music]"));
    let md = fs::read_to_string(&md_path).expect("read md");
    assert!(md.contains("\"vid1\""));
    assert!(base.join("report.json").is_file());
    assert!(base.join("index.md").is_file());
}

#[tokio::test]
async fn phase3_request_normalization_defaults_and_legacy_json_keys() {
    let dir = tempdir().expect("tempdir");
    let default_req = make_request(dir.path());
    assert_eq!(
        default_req.languages,
        DEFAULT_TRANSCRIPT_LANGUAGES
            .iter()
            .map(|s| (*s).to_string())
            .collect::<Vec<_>>()
    );
    assert!(default_req.auto_fallback);
    assert!(!default_req.manual_only);
    assert_eq!(default_req.output_format, DEFAULT_TRANSCRIPT_OUTPUT_FORMAT);
    assert_eq!(
        default_req.progress_interval,
        DEFAULT_TRANSCRIPT_PROGRESS_INTERVAL
    );

    let mut custom = make_request(dir.path());
    custom.languages = vec![" tr ".into(), "".into(), "en".into()];
    let norm = custom.normalized();
    assert_eq!(norm.languages, vec!["tr", "en"]);

    // TranscriptVideo fills missing URL
    let video = TranscriptVideo::from_entry(
        7,
        &RawVideoEntry {
            live_or_upcoming: false,
            over_speech_limit: false,
            id: "abc123".into(),
            title: "A Video".into(),
            url: String::new(),
            upload_date: None,
        },
    );
    assert_eq!(video.index, 7);
    assert_eq!(video.video_id, "abc123");
    assert_eq!(video.url, "https://www.youtube.com/watch?v=abc123");
    let video_json = serde_json::to_value(&video).expect("json");
    assert_eq!(video_json["id"], "abc123");

    // Processed & Skipped legacy report keys
    let processed = TranscriptProcessedItem {
        index: 1,
        video_id: "vid1".into(),
        title: "Done".into(),
        url: "https://example.com".into(),
        upload_date: "2024-01-01".into(),
        basename: "001_done".into(),
        subtitle_lang: "en".into(),
        subtitle_type: SubtitleType::Manual,
        txt_file: Some("txt/001_done.txt".into()),
        md_file: Some("md/001_done.md".into()),
        partial_repaired: true,
    };
    let processed_json = serde_json::to_value(&processed).expect("json");
    assert_eq!(processed_json["id"], "vid1");
    assert_eq!(processed_json["partial_repaired"], true);

    let skipped = TranscriptSkippedItem {
        index: 2,
        video_id: "vid2".into(),
        title: "Skipped".into(),
        url: "https://example.com/2".into(),
        reason: "no_english_subtitles".into(),
        error: None,
        basename: None,
        txt_file: None,
        md_file: None,
    };
    let skipped_json = serde_json::to_value(&skipped).expect("json");
    assert_eq!(
        skipped_json,
        serde_json::json!({
            "index": 2,
            "id": "vid2",
            "title": "Skipped",
            "url": "https://example.com/2",
            "reason": "no_english_subtitles",
        })
    );

    // Dry-run report includes Phase 3 request fields
    let adapter = MockAdapter::simple(
        "Test Channel",
        vec![sample_video("vid1", "Video", None)],
        vec!["tr"],
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nMerhaba\n",
    );
    let service = TranscriptService::new(adapter).with_sleeper(instant_sleeper());
    let mut req = make_request(dir.path());
    req.languages = vec!["tr".into(), "en".into()];
    req.auto_fallback = false;
    req.dry_run = true;
    let report = service
        .process(&req, &TranscriptServiceHooks::default())
        .await
        .expect("dry run");
    assert_eq!(report.languages, vec!["tr", "en"]);
    assert!(!report.auto_fallback);
    assert_eq!(
        report.planned.expect("planned")[0].action,
        VideoAction::Process
    );
}

// ═══════════════════════════════════════════════════════════════════════════
//  PHASE 4 PARITY TESTS (Language Selection, Manual Only, Auto Fallback)
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn phase4_language_selection_manual_only_and_auto_fallback() {
    let dir = tempdir().expect("tempdir");

    // 1. Requested language manual preferred
    let adapter_manual = MockAdapter::simple(
        "Test Channel",
        vec![sample_video("vid1", "Video", None)],
        vec!["en", "tr"],
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nMerhaba\n",
    );
    let mut req = make_request(dir.path());
    req.languages = vec!["tr".into(), "en".into()];
    let report = TranscriptService::new(adapter_manual)
        .with_sleeper(instant_sleeper())
        .process(&req, &TranscriptServiceHooks::default())
        .await
        .expect("process");
    let item = &report.processed.expect("processed")[0];
    assert_eq!(item.subtitle_lang, "tr");
    assert_eq!(item.subtitle_type, SubtitleType::Manual);

    // 2. auto_fallback=false skips auto-only
    let dir2 = tempdir().expect("tempdir");
    let adapter_auto_only = Arc::new(MockAdapter {
        list_fn: Arc::new(|_, _| {
            Ok((
                "Test Channel".to_string(),
                vec![sample_video("vid1", "Video", None)],
            ))
        }),
        meta_fn: Arc::new(|_, _| {
            Ok(VideoSubtitleMetadata {
                id: "vid1".into(),
                title: Some("Video".into()),
                channel: Some("Test Channel".into()),
                uploader: None,
                upload_date: None,
                subtitles: Vec::new(),
                automatic_captions: vec!["tr".into()],
                ..Default::default()
            })
        }),
        sub_fn: Arc::new(|_, _, _, _, _, _| panic!("should not download")),
    });
    let mut req2 = make_request(dir2.path());
    req2.languages = vec!["tr".into()];
    req2.auto_fallback = false;
    let rep2 =
        TranscriptService::new(Arc::clone(&adapter_auto_only) as Arc<dyn TranscriptYtDlpAdapter>)
            .with_sleeper(instant_sleeper())
            .process(&req2, &TranscriptServiceHooks::default())
            .await
            .expect("process auto_fallback=false");
    assert_eq!(rep2.processed_count, Some(0));
    assert_eq!(
        rep2.skipped.expect("skipped")[0].reason,
        "no_selected_language_subtitles"
    );

    // 3. manual_only=true skips auto-only with manual reason
    let dir3 = tempdir().expect("tempdir");
    let mut req3 = make_request(dir3.path());
    req3.languages = vec!["tr".into()];
    req3.manual_only = true;
    let rep3 = TranscriptService::new(adapter_auto_only)
        .with_sleeper(instant_sleeper())
        .process(&req3, &TranscriptServiceHooks::default())
        .await
        .expect("process manual_only=true");
    assert_eq!(rep3.processed_count, Some(0));
    assert_eq!(
        rep3.skipped.expect("skipped")[0].reason,
        "no_manual_selected_language_subtitles"
    );

    // Language helpers sanity (Phase 4 & 13)
    assert_eq!(
        pick_english_subtitle(&[], &["en-US".to_string()], false),
        Some(("en-US".to_string(), SubtitleType::Auto))
    );
    assert_eq!(
        pick_subtitle(
            &["pt-BR".into(), "tr-TR".into()],
            &[],
            &["tr".into(), "pt".into()],
            false,
            true
        ),
        Some(("tr-TR".to_string(), SubtitleType::Manual))
    );
    assert_eq!(
        subtitle_skip_reason(true, Some(&["tr".into()])),
        "no_manual_selected_language_subtitles"
    );
    assert_eq!(
        subtitle_skip_message(true, Some(&["tr".into()])),
        "no manual subtitles for selected language"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
//  PHASE 5 & 13 PARITY TESTS (CLI Adapter Args, Cookies, Cookie Lock)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn transcript_builders_validate_runtime_proxy() {
    let dir = tempdir().unwrap();
    let proxy = "socks5://localhost:1080";
    let url = "https://example.org/media";
    let cookies = &CookieSource::None;
    for value in [None, Some(proxy), Some("invalid")] {
        let runtime = YtDlpRuntimePaths {
            proxy_url: value.map(String::from),
            ..Default::default()
        };
        for result in [
            build_transcript_list_args(url, cookies, &runtime),
            build_transcript_metadata_args(url, cookies, &runtime),
            build_transcript_download_subtitle_args(
                url,
                "tr",
                SubtitleType::Auto,
                dir.path(),
                cookies,
                &runtime,
            ),
        ] {
            if value == Some("invalid") {
                assert!(matches!(result, Err(AppError::Validation(_))));
                continue;
            }
            let args = result.unwrap();
            assert_eq!(
                args.iter().filter(|s| *s == "--proxy").count(),
                usize::from(value.is_some())
            );
            assert_eq!(
                args.windows(2).any(|w| w == ["--proxy", proxy]),
                value.is_some()
            );
        }
    }
}

#[tokio::test]
async fn proxy_credentials_are_redacted_from_transcript_errors() {
    let dir = tempdir().unwrap();
    let adapter = CliYtDlpTranscriptAdapter::new(ResolvedYtDlpRuntime {
        ytdlp_path: crate::process::fixtures::media_stub(dir.path(), "proxy", &[]),
        paths: YtDlpRuntimePaths {
            proxy_url: Some("http://alice:secret@localhost:8000".into()),
            ..Default::default()
        },
    });
    let url = "https://example.org/media";
    let cookies = &CookieSource::None;
    for err in [
        adapter.list_videos(url, cookies, None).await.unwrap_err(),
        adapter
            .fetch_metadata(url, cookies, None)
            .await
            .unwrap_err(),
        adapter
            .download_subtitle(
                url,
                "id",
                "tr",
                SubtitleType::Auto,
                dir.path(),
                cookies,
                None,
            )
            .await
            .unwrap_err(),
    ] {
        let message = err.to_string();
        assert!(message.contains("[redacted]@localhost"));
        assert!(!message.contains("alice") && !message.contains("secret"));
    }
}

#[test]
fn phase5_cli_adapter_args_cookies_and_json_parsing() {
    let dir = tempdir().expect("tempdir");
    let runtime = YtDlpRuntimePaths {
        proxy_url: None,
        download_archive_path: None,
        ffmpeg_location: None,
        deno_path: Some(PathBuf::from("C:/tools/deno.exe")),
    };

    // list_videos normalizes channel URL and applies browser cookie + profile
    let list_args = build_transcript_list_args(
        "https://www.youtube.com/@test",
        &CookieSource::Browser {
            browser: "chrome".into(),
            profile: Some("Default".into()),
        },
        &runtime,
    )
    .expect("list args");
    assert!(list_args.contains(&"--flat-playlist".to_string()));
    assert!(list_args.contains(&"--skip-download".to_string()));
    assert!(list_args.contains(&"--cookies-from-browser".to_string()));
    assert!(list_args.contains(&"chrome:Default".to_string()));
    assert!(list_args.contains(&"--js-runtimes".to_string()));
    assert_eq!(
        list_args.last().map(String::as_str),
        Some("https://www.youtube.com/@test/videos")
    );

    // fetch_metadata applies cookie file
    let cookie_file = dir.path().join("cookies.txt");
    fs::write(&cookie_file, "# cookies").expect("write cookie");
    let meta_args = build_transcript_metadata_args(
        "https://example.com/vid1",
        &CookieSource::File {
            path: cookie_file.to_string_lossy().into_owned(),
        },
        &runtime,
    )
    .expect("meta args");
    assert!(meta_args.contains(&"--cookies".to_string()));
    assert!(meta_args.contains(&cookie_file.to_string_lossy().into_owned()));

    // download_subtitle auto captions options
    let sub_args = build_transcript_download_subtitle_args(
        "https://example.com/vid1",
        "tr",
        SubtitleType::Auto,
        dir.path(),
        &CookieSource::None,
        &runtime,
    )
    .expect("sub args");
    assert!(sub_args.contains(&"--no-write-subs".to_string()));
    assert!(sub_args.contains(&"--write-auto-subs".to_string()));
    assert!(sub_args.contains(&"--sub-langs".to_string()));
    assert!(sub_args.contains(&"tr".to_string()));
    assert!(sub_args.contains(&"vtt/best".to_string()));

    // Phase 13 playlist parsing skips empty/id-less entries & resolves relative watch URLs
    let playlist_json = r#"{
        "channel": "Mock Channel",
        "entries": [
            {"id": "vid1", "title": "One", "url": "vid1"},
            {},
            {"title": "Missing ID"},
            {"id": "vid2", "title": "Two", "webpage_url": "https://www.youtube.com/watch?v=vid2"}
        ]
    }"#;
    let (ch, vids) = parse_list_videos_json(playlist_json).expect("parse playlist");
    assert_eq!(ch, "Mock Channel");
    assert_eq!(vids.len(), 2);
    assert_eq!(vids[0].id, "vid1");
    assert_eq!(vids[0].url, "https://www.youtube.com/watch?v=vid1");
    assert_eq!(vids[1].id, "vid2");
    assert_eq!(vids[1].url, "https://www.youtube.com/watch?v=vid2");

    // Metadata JSON parsing extracts manual + auto subtitle keys
    let meta_json = r#"{
        "id": "vid1",
        "title": "Video",
        "channel": "Mock Channel",
        "upload_date": "20260601",
        "subtitles": {"tr": [{"ext": "vtt"}]},
        "automatic_captions": {"en": [{"ext": "vtt"}]}
    }"#;
    let parsed_meta = parse_video_subtitle_metadata_json(meta_json).expect("parse meta");
    assert_eq!(parsed_meta.subtitles, vec!["tr"]);
    assert_eq!(parsed_meta.automatic_captions, vec!["en"]);
}

#[tokio::test]
async fn phase5_service_surfaces_cookie_db_locked_without_retrying_or_skipping() {
    let dir = tempdir().expect("tempdir");
    let meta_calls = Arc::new(AtomicUsize::new(0));
    let meta_calls_c = Arc::clone(&meta_calls);

    let adapter = Arc::new(MockAdapter {
        list_fn: Arc::new(|_, _| {
            Ok((
                "Phase 5 Channel".to_string(),
                vec![sample_video("vid1", "Video", None)],
            ))
        }),
        meta_fn: Arc::new(move |_, _| {
            meta_calls_c.fetch_add(1, Ordering::SeqCst);
            Err(AppError::CookieDbLocked {
                browser: "chrome".into(),
                detail: "Could not copy Chrome cookie database".into(),
            })
        }),
        sub_fn: Arc::new(|_, _, _, _, _, _| Ok(None)),
    });

    let mut req = make_request(dir.path());
    req.retries = 3;
    let err = TranscriptService::new(adapter)
        .with_sleeper(instant_sleeper())
        .process(&req, &TranscriptServiceHooks::default())
        .await
        .expect_err("COOKIE_DB_LOCKED must surface");

    assert_eq!(err.code(), "COOKIE_DB_LOCKED");
    assert_eq!(
        meta_calls.load(Ordering::SeqCst),
        1,
        "non-retryable COOKIE_DB_LOCKED must not retry"
    );
}

#[tokio::test]
async fn phase5_cli_adapter_stub_maps_cookie_lock_and_downloads_subtitles() {
    let work = tempdir().expect("work");
    let out = tempdir().expect("out");

    let cookie_lock_stub = crate::process::fixtures::media_stub(work.path(), "chrome", &[]);

    let cli_adapter = CliYtDlpTranscriptAdapter::new(ResolvedYtDlpRuntime {
        ytdlp_path: cookie_lock_stub,
        paths: YtDlpRuntimePaths::default(),
    });
    let err = cli_adapter
        .fetch_metadata(
            "https://example.com/watch?v=vid1",
            &CookieSource::Browser {
                browser: "chrome".into(),
                profile: None,
            },
            None,
        )
        .await
        .expect_err("must map to COOKIE_DB_LOCKED");
    assert_eq!(err.code(), "COOKIE_DB_LOCKED");

    // Verify full CLI stub download + parse pipeline
    let list_json = work.path().join("list.json");
    fs::write(
        &list_json,
        r#"{"channel":"CLI Channel","entries":[{"id":"vid1","title":"Hello CLI","url":"vid1","upload_date":"20260601"}]}"#,
    )
    .expect("write list");
    let meta_json = work.path().join("meta.json");
    fs::write(
        &meta_json,
        r#"{"id":"vid1","title":"Hello CLI","channel":"CLI Channel","upload_date":"20260601","subtitles":{"tr":[{"ext":"vtt"}]},"automatic_captions":{}}"#,
    )
    .expect("write meta");
    let vtt_src = work.path().join("sample.vtt");
    fs::write(
        &vtt_src,
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nMerhaba CLI\n",
    )
    .expect("write vtt");

    let full_stub = crate::process::fixtures::media_stub(
        work.path(),
        "subtitles",
        &[&list_json, &vtt_src, &meta_json],
    );

    let service = TranscriptService::from_runtime(ResolvedYtDlpRuntime {
        ytdlp_path: full_stub,
        paths: YtDlpRuntimePaths::default(),
    })
    .with_sleeper(instant_sleeper());

    let mut req = make_request(out.path());
    req.url = "https://www.youtube.com/@clitest".into();
    req.languages = vec!["tr".into()];
    let report = service
        .process(&req, &TranscriptServiceHooks::default())
        .await
        .expect("cli stub run");
    assert_eq!(report.processed_count, Some(1));
    assert_eq!(report.channel_name, "CLI Channel");
    let txt = fs::read_to_string(
        out.path()
            .join("cli-channel")
            .join("txt")
            .join("001_hello-cli.txt"),
    )
    .expect("read txt");
    assert_eq!(txt, "Merhaba CLI\n");
}

// ═══════════════════════════════════════════════════════════════════════════
//  PHASE 6 PARITY TESTS (Resume by video_id, Partial Repair, Atomic Safety)
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn phase6_resume_by_video_id_partial_repair_layout_and_atomic_write_failure() {
    // 1. Existing pair skips by video_id even when title changes
    let dir1 = tempdir().expect("dir1");
    let base1 = dir1.path().join("phase-6-channel");
    write_existing_pair(
        &base1,
        "Phase 6 Channel",
        "001_original-title",
        "vid1",
        "Original Title",
        true,
        true,
    );
    let adapter1 = Arc::new(MockAdapter {
        list_fn: Arc::new(|_, _| {
            Ok((
                "Phase 6 Channel".into(),
                vec![sample_video("vid1", "Changed Title", Some("20260606"))],
            ))
        }),
        meta_fn: Arc::new(|_, _| panic!("metadata must not be fetched for existing pair")),
        sub_fn: Arc::new(|_, _, _, _, _, _| panic!("sub must not download")),
    });
    let mut req1 = make_request(dir1.path());
    req1.languages = vec!["en".into()];
    let rep1 = TranscriptService::new(adapter1)
        .with_sleeper(instant_sleeper())
        .process(&req1, &TranscriptServiceHooks::default())
        .await
        .expect("skip existing");
    assert_eq!(rep1.processed_count, Some(0));
    assert_eq!(rep1.existing_count, Some(1));
    let skipped = rep1.skipped.expect("skipped");
    assert_eq!(skipped[0].reason, "already_exists");
    assert_eq!(skipped[0].basename.as_deref(), Some("001_original-title"));
    assert!(!base1.join("md").join("001_changed-title.md").exists());

    // 2. Partial .md-only repaired by video_id keeping original basename
    let dir2 = tempdir().expect("dir2");
    let base2 = dir2.path().join("phase-6-channel");
    write_existing_pair(
        &base2,
        "Phase 6 Channel",
        "001_original-title",
        "vid1",
        "Original Title",
        false,
        true,
    );
    let adapter2 = MockAdapter::simple(
        "Phase 6 Channel",
        vec![sample_video("vid1", "Changed Title", Some("20260606"))],
        vec!["en"],
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nFresh transcript\n",
    );
    let mut req2 = make_request(dir2.path());
    req2.languages = vec!["en".into()];
    let rep2 = TranscriptService::new(adapter2)
        .with_sleeper(instant_sleeper())
        .process(&req2, &TranscriptServiceHooks::default())
        .await
        .expect("repair md-only");
    assert_eq!(rep2.processed_count, Some(1));
    assert_eq!(rep2.partial_repaired_count, Some(1));
    let p2 = &rep2.processed.expect("processed")[0];
    assert!(p2.partial_repaired);
    assert_eq!(p2.basename, "001_original-title");
    assert_eq!(
        fs::read_to_string(base2.join("txt").join("001_original-title.txt")).expect("txt"),
        "Fresh transcript\n"
    );
    assert!(!base2.join("md").join("001_changed-title.md").exists());

    // 3. Partial .txt-only repaired when proposed pair is missing
    let dir3 = tempdir().expect("dir3");
    let base3 = dir3.path().join("phase-6-channel");
    write_existing_pair(
        &base3,
        "Phase 6 Channel",
        "001_original-title",
        "vid1",
        "Original Title",
        true,
        false,
    );
    let adapter3 = MockAdapter::simple(
        "Phase 6 Channel",
        vec![sample_video("vid1", "Original Title", Some("20260606"))],
        vec!["en"],
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nFresh transcript\n",
    );
    let mut req3 = make_request(dir3.path());
    req3.languages = vec!["en".into()];
    let rep3 = TranscriptService::new(adapter3)
        .with_sleeper(instant_sleeper())
        .process(&req3, &TranscriptServiceHooks::default())
        .await
        .expect("repair txt-only");
    assert_eq!(rep3.partial_repaired_count, Some(1));
    assert!(base3.join("md").join("001_original-title.md").is_file());
    assert!(base3.join("reports").join("report_001_001.json").is_file());
    assert!(base3.join("last_run_report.json").is_file());
    assert!(base3.join("cumulative_report.json").is_file());
    // Zero leftover .tmp files anywhere
    let has_tmp = walk_any_tmp(&base3);
    assert!(!has_tmp, "no .tmp files may remain after run");

    // 4. Dry-run reports partial repair without writing reports
    let dir4 = tempdir().expect("dir4");
    let base4 = dir4.path().join("phase-6-channel");
    write_existing_pair(
        &base4,
        "Phase 6 Channel",
        "001_original-title",
        "vid1",
        "Original Title",
        false,
        true,
    );
    let adapter4 = MockAdapter::simple(
        "Phase 6 Channel",
        vec![sample_video("vid1", "Original Title", Some("20260606"))],
        vec!["en"],
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nFresh\n",
    );
    let mut req4 = make_request(dir4.path());
    req4.dry_run = true;
    let rep4 = TranscriptService::new(adapter4)
        .with_sleeper(instant_sleeper())
        .process(&req4, &TranscriptServiceHooks::default())
        .await
        .expect("dry run partial");
    assert_eq!(rep4.would_repair_partial_count, Some(1));
    assert!(!base4.join("report.json").exists());
    assert!(!base4.join("reports").exists());

    // 5. Atomic write failure leaves existing file unchanged and records error
    let dir5 = tempdir().expect("dir5");
    let base5 = dir5.path().join("phase-6-channel");
    write_existing_pair(
        &base5,
        "Phase 6 Channel",
        "001_original-title",
        "vid1",
        "Original Title",
        true,
        true,
    );
    let target_txt = base5.join("txt").join("001_original-title.txt");
    let before = fs::read_to_string(&target_txt).expect("before");
    let fail_target = target_txt.clone();

    let adapter5 = MockAdapter::simple(
        "Phase 6 Channel",
        vec![sample_video("vid1", "Original Title", Some("20260606"))],
        vec!["en"],
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nNew\n",
    );
    let service5 = TranscriptService::new(adapter5)
        .with_sleeper(instant_sleeper())
        .with_atomic_replacer(Arc::new(move |src, dst| {
            if dst == fail_target {
                Err(std::io::Error::other("simulated replace failure"))
            } else {
                fs::rename(src, dst)
            }
        }));
    let mut req5 = make_request(dir5.path());
    req5.force = true;
    let rep5 = service5
        .process(&req5, &TranscriptServiceHooks::default())
        .await
        .expect("process with replace failure");
    assert_eq!(rep5.processed_count, Some(0));
    assert_eq!(rep5.error_count, Some(1));
    assert_eq!(fs::read_to_string(&target_txt).expect("after"), before);
    assert!(!walk_any_tmp(&base5));
}

fn walk_any_tmp(root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if walk_any_tmp(&p) {
                return true;
            }
        } else if p.extension().and_then(|e| e.to_str()) == Some("tmp") {
            return true;
        }
    }
    false
}

// ═══════════════════════════════════════════════════════════════════════════
//  PHASE 7 & 13 CANCELLATION PARITY TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn phase7_and_phase13_cancellation_before_start_and_during_retry_delay() {
    // 1. Cancellation before first video avoids network operations & writes nothing
    let dir1 = tempdir().expect("dir1");
    let fetch_called = Arc::new(AtomicBool::new(false));
    let sub_called = Arc::new(AtomicBool::new(false));
    let fc = Arc::clone(&fetch_called);
    let sc = Arc::clone(&sub_called);

    let adapter1 = Arc::new(MockAdapter {
        list_fn: Arc::new(|_, _| {
            Ok((
                "Phase 13 Channel".into(),
                vec![sample_video("vid1", "Video", Some("20260601"))],
            ))
        }),
        meta_fn: Arc::new(move |_, _| {
            fc.store(true, Ordering::SeqCst);
            panic!("metadata must not run after cancel");
        }),
        sub_fn: Arc::new(move |_, _, _, _, _, _| {
            sc.store(true, Ordering::SeqCst);
            panic!("sub must not run after cancel");
        }),
    });

    let token1 = CancellationToken::new();
    token1.cancel();
    let err1 = TranscriptService::new(adapter1)
        .with_sleeper(instant_sleeper())
        .process(
            &make_request(dir1.path()),
            &TranscriptServiceHooks::with_cancel(token1),
        )
        .await
        .expect_err("must cancel");
    assert_eq!(err1.code(), "CANCELLED");
    assert!(!fetch_called.load(Ordering::SeqCst));
    assert!(!sub_called.load(Ordering::SeqCst));
    assert!(
        !dir1
            .path()
            .join("phase-13-channel")
            .join("report.json")
            .exists()
    );
    assert!(
        !dir1
            .path()
            .join("phase-13-channel")
            .join("progress.json")
            .exists()
    );

    // 2. Cancellation during retry delay is NOT swallowed (stops after attempt 1)
    let dir2 = tempdir().expect("dir2");
    let attempts = Arc::new(AtomicUsize::new(0));
    let sleep_calls = Arc::new(Mutex::new(Vec::<Duration>::new()));
    let token2 = CancellationToken::new();

    let attempts_c = Arc::clone(&attempts);
    let adapter2 = Arc::new(MockAdapter {
        list_fn: Arc::new(|_, _| {
            Ok((
                "Phase 7 Channel".into(),
                vec![sample_video("vid1", "Video", None)],
            ))
        }),
        meta_fn: Arc::new(move |_, _| {
            attempts_c.fetch_add(1, Ordering::SeqCst);
            Err(AppError::Process("temporary metadata failure".into()))
        }),
        sub_fn: Arc::new(|_, _, _, _, _, _| Ok(None)),
    });

    let sleep_calls_c = Arc::clone(&sleep_calls);
    let token2_c = token2.clone();
    let sleeper: SleeperFn = Arc::new(move |d| {
        sleep_calls_c.lock().expect("lock").push(d);
        token2_c.cancel();
        Box::pin(async {})
    });

    let mut req2 = make_request(dir2.path());
    req2.retries = 3;
    req2.retry_delay = 0.2;

    let err2 = TranscriptService::new(adapter2)
        .with_sleeper(sleeper)
        .process(&req2, &TranscriptServiceHooks::with_cancel(token2))
        .await
        .expect_err("cancellation during retry must propagate");
    assert_eq!(err2.code(), "CANCELLED");
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert!(!sleep_calls.lock().expect("lock").is_empty());
}

// ═══════════════════════════════════════════════════════════════════════════
//  PHASE 8 PARITY TESTS (Output Formats, Format-Aware Resume, Timestamps, Index)
// ═══════════════════════════════════════════════════════════════════════════

fn archive_service(videos: &[(&str, &str)], revision: &'static str) -> TranscriptService {
    let mut adapter = MockAdapter::simple(
        "Archive",
        videos
            .iter()
            .map(|(id, title)| sample_video(id, title, None))
            .collect(),
        vec!["en"],
        "",
    );
    Arc::get_mut(&mut adapter).unwrap().sub_fn = Arc::new(move |_, id, _, _, dir, _| {
        let path = dir.join("subtitle.vtt");
        fs::write(
            &path,
            format!("WEBVTT\n\n00:00:01.000 --> 00:00:02.000\n{revision} {id}\n"),
        )?;
        Ok(Some(path))
    });
    TranscriptService::new(adapter).with_sleeper(instant_sleeper())
}

fn archive_json(base: &Path, file: &str) -> Value {
    serde_json::from_slice(&fs::read(base.join(file)).unwrap()).unwrap()
}

#[tokio::test]
async fn txt_resume_after_new_upload_uses_ids_even_with_force() {
    for force in [false, true] {
        let dir = tempdir().unwrap();
        let mut req = make_request(dir.path());
        req.output_format = TranscriptOutputFormat::Txt;
        let hooks = TranscriptServiceHooks::default();
        archive_service(&[("first", "Intro"), ("second", "Next")], "old")
            .process(&req, &hooks)
            .await
            .unwrap();
        let base = dir.path().join("archive");
        req.force = force;
        // New upload collides with the first file. The second position now
        // proposes the second file's name for the renamed first video too.
        let report = archive_service(
            &[("new", "Intro"), ("first", "Next"), ("second", "Last")],
            "updated",
        )
        .process(&req, &hooks)
        .await
        .unwrap();
        assert_eq!(report.processed_count, Some(if force { 3 } else { 1 }));
        assert_eq!(report.existing_count, Some(if force { 0 } else { 2 }));
        let revision = if force { "updated" } else { "old" };
        let manifest = archive_json(&base, "txt_index.json");
        assert_eq!(manifest["version"], 1);
        for (id, name, expected) in [
            ("new", "001_intro_new", "updated"),
            ("first", "001_intro", revision),
            ("second", "002_next", revision),
        ] {
            assert_eq!(manifest["videos"][id], name);
            assert_eq!(
                fs::read_to_string(base.join(format!("txt/{name}.txt")))
                    .unwrap()
                    .trim(),
                format!("{expected} {id}")
            );
        }
        let cumulative = archive_json(&base, "cumulative_report.json");
        assert_eq!(cumulative["completed_count"], 3);
        for item in cumulative["completed"].as_array().unwrap() {
            assert_eq!(
                manifest["videos"][item["id"].as_str().unwrap()],
                item["basename"]
            );
        }
        assert!(
            !fs::read_to_string(base.join("index.md"))
                .unwrap()
                .contains("txt_index.json")
        );
        assert_eq!(list_transcript_files(&base).unwrap().len(), 3);
        let search =
            super::search_transcripts_in_dir(&base, "001_intro_new", false, None, None).unwrap();
        assert_eq!((search.files_scanned, search.total_matches), (3, 0));
    }
}

#[tokio::test]
async fn txt_legacy_claims_unique_slug_and_matching_id_suffix_only_after_dry_run() {
    let dir = tempdir().unwrap();
    let base = dir.path().join("archive");
    fs::create_dir_all(base.join("txt")).unwrap();
    for name in ["008_intro", "009_other_abc_-X"] {
        fs::write(base.join(format!("txt/{name}.txt")), "legacy").unwrap();
    }
    let mut req = make_request(dir.path());
    req.output_format = TranscriptOutputFormat::Txt;
    let service = archive_service(
        &[("vid", "Intro"), ("abc_-X", "Other"), ("more", "Intro")],
        "new",
    );
    let hooks = TranscriptServiceHooks::default();
    req.dry_run = true;
    let dry = service.process(&req, &hooks).await.unwrap();
    assert_eq!(dry.would_skip_existing_count, Some(2));
    assert_eq!(dry.would_process_count, Some(1));
    assert_eq!(fs::read_dir(&base).unwrap().count(), 1);
    assert_eq!(fs::read_dir(base.join("txt")).unwrap().count(), 2);
    req.dry_run = false;
    let report = service.process(&req, &hooks).await.unwrap();
    assert_eq!(report.existing_count, Some(2));
    let manifest = archive_json(&base, "txt_index.json");
    assert_eq!(manifest["videos"]["vid"], "008_intro");
    assert_eq!(manifest["videos"]["abc_-X"], "009_other_abc_-X");
    assert_eq!(manifest["videos"]["more"], "003_intro");
    assert_eq!(
        fs::read_to_string(base.join("txt/008_intro.txt")).unwrap(),
        "legacy"
    );
}

#[tokio::test]
async fn txt_legacy_does_not_guess_ambiguous_or_untitled_files_at_proposed_paths() {
    let dir = tempdir().unwrap();
    let base = dir.path().join("archive");
    fs::create_dir_all(base.join("txt")).unwrap();
    let names = ["001_intro", "005_intro", "002_untitled"];
    for name in names {
        fs::write(base.join(format!("txt/{name}.txt")), "legacy").unwrap();
    }
    let mut req = make_request(dir.path());
    req.output_format = TranscriptOutputFormat::Txt;
    let report = archive_service(&[("vid", "Intro"), ("other", "!!!")], "new")
        .process(&req, &TranscriptServiceHooks::default())
        .await
        .unwrap();
    assert_eq!(report.processed_count, Some(2));
    for name in names {
        assert_eq!(
            fs::read_to_string(base.join(format!("txt/{name}.txt"))).unwrap(),
            "legacy"
        );
    }
}

#[tokio::test]
async fn known_owners_protect_complete_and_partial_pairs_across_formats() {
    use TranscriptOutputFormat::{Both, Md, Txt};
    for (format, force, has_txt) in [
        (Both, false, true),
        (Both, false, false),
        (Both, true, true),
        (Md, false, true),
        (Txt, true, true),
    ] {
        let dir = tempdir().unwrap();
        let base = dir.path().join("archive");
        write_existing_pair(&base, "Archive", "001_intro", "old", "Intro", has_txt, true);
        let mut req = make_request(dir.path());
        req.output_format = format;
        req.force = force;
        let report = archive_service(&[("new", "Intro")], "updated")
            .process(&req, &TranscriptServiceHooks::default())
            .await
            .unwrap();
        let processed = report.processed.unwrap();
        assert_eq!(processed[0].basename, "001_intro_new");
        assert!(!processed[0].partial_repaired);
        assert!(
            fs::read_to_string(base.join("md/001_intro.md"))
                .unwrap()
                .contains("video_id: \"old\"")
        );
        assert_eq!(base.join("txt/001_intro.txt").exists(), has_txt);
        if has_txt {
            assert_eq!(
                fs::read_to_string(base.join("txt/001_intro.txt"))
                    .unwrap()
                    .trim(),
                "Existing transcript"
            );
        }
        if format.includes_md() {
            assert!(
                fs::read_to_string(base.join("md/001_intro_new.md"))
                    .unwrap()
                    .contains("video_id: \"new\"")
            );
        }
    }
}

#[tokio::test]
async fn known_owners_reserve_even_the_sanitized_suffix_but_unknown_md_still_resumes() {
    let dir = tempdir().unwrap();
    let base = dir.path().join("archive");
    for (name, id) in [("001_intro", "old"), ("001_intro_new", "another")] {
        write_existing_pair(&base, "Archive", name, id, "Intro", true, true);
    }
    fs::write(base.join("md/002_next.md"), "No frontmatter").unwrap();
    let mut req = make_request(dir.path());
    req.output_format = TranscriptOutputFormat::Md;
    let report = archive_service(&[("new", "Intro"), ("next", "Next")], "updated")
        .process(&req, &TranscriptServiceHooks::default())
        .await
        .unwrap();
    assert_eq!(report.processed.unwrap()[0].basename, "001_intro_new_2");
    assert_eq!(report.skipped.unwrap()[0].video_id, "next");
    assert!(
        fs::read_to_string(base.join("md/001_intro_new.md"))
            .unwrap()
            .contains("video_id: \"another\"")
    );
}

#[tokio::test]
async fn manifest_protects_txt_when_switching_to_both_and_resuming_partial_pair() {
    let dir = tempdir().unwrap();
    let base = dir.path().join("archive");
    let mut req = make_request(dir.path());
    let hooks = TranscriptServiceHooks::default();
    req.output_format = TranscriptOutputFormat::Txt;
    archive_service(&[("old", "Intro")], "initial")
        .process(&req, &hooks)
        .await
        .unwrap();
    req.output_format = TranscriptOutputFormat::Both;
    let report = archive_service(&[("new", "Intro"), ("old", "Changed")], "updated")
        .process(&req, &hooks)
        .await
        .unwrap();
    let processed = report.processed.unwrap();
    assert_eq!(processed[0].basename, "001_intro_new");
    assert!(!processed[0].partial_repaired);
    assert_eq!(processed[1].basename, "001_intro");
    assert!(processed[1].partial_repaired);
    assert_eq!(
        fs::read_to_string(base.join("txt/001_intro.txt"))
            .unwrap()
            .trim(),
        "updated old"
    );
}

#[tokio::test]
async fn corrupt_and_unsafe_txt_manifests_do_not_select_paths() {
    let malicious = serde_json::json!({"version": 1, "videos": {
        "vid": "../outside", "backslash": r"..\outside", "folder": "dir/file",
        "drive": "C:outside", "stream": "name:fork", "dots": "foo..bar",
        "device": "AUX", "empty": "", "trailing": "name.", "ok": "042_good"
    }})
    .to_string();
    for raw in [
        "{broken",
        r#"{"version":2,"videos":{"vid":"001_wrong"}}"#,
        malicious.as_str(),
    ] {
        let dir = tempdir().unwrap();
        let base = dir.path().join("archive");
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("outside.txt"), "safe").unwrap();
        fs::write(base.join("txt_index.json"), raw).unwrap();
        let mut req = make_request(dir.path());
        req.output_format = TranscriptOutputFormat::Txt;
        req.force = true;
        let report = archive_service(&[("vid", "Intro")], "new")
            .process(&req, &TranscriptServiceHooks::default())
            .await
            .unwrap();
        assert_eq!(report.processed.unwrap()[0].basename, "001_intro");
        assert_eq!(
            fs::read_to_string(base.join("outside.txt")).unwrap(),
            "safe"
        );
        let manifest = archive_json(&base, "txt_index.json");
        assert_eq!(manifest["videos"]["vid"], "001_intro");
        if raw == malicious {
            assert_eq!(manifest["videos"]["ok"], "042_good");
            assert_eq!(manifest["videos"].as_object().unwrap().len(), 2);
        }
    }
}

#[tokio::test]
async fn txt_cancel_after_first_save_resumes_from_manifest_without_final_report() {
    let dir = tempdir().unwrap();
    let base = dir.path().join("archive");
    let mut req = make_request(dir.path());
    req.output_format = TranscriptOutputFormat::Txt;
    let token = CancellationToken::new();
    let mut hooks = TranscriptServiceHooks::with_cancel(token.clone());
    hooks.on_progress = Some(Arc::new(move |event| {
        if event.action == "saved" {
            token.cancel();
        }
    }));
    let result = archive_service(&[("first", "Intro"), ("second", "Next")], "initial")
        .process(&req, &hooks)
        .await;
    assert!(matches!(result, Err(AppError::Cancelled)));
    assert!(!base.join("report.json").exists());
    let manifest = archive_json(&base, "txt_index.json");
    assert_eq!(
        manifest["videos"],
        serde_json::json!({"first": "001_intro"})
    );
    let report = archive_service(&[("second", "Next"), ("first", "Renamed")], "resumed")
        .process(&req, &TranscriptServiceHooks::default())
        .await
        .unwrap();
    assert_eq!(report.processed.unwrap()[0].video_id, "second");
    assert_eq!(report.skipped.unwrap()[0].video_id, "first");
    assert_eq!(
        fs::read_to_string(base.join("txt/001_intro.txt"))
            .unwrap()
            .trim(),
        "initial first"
    );
}

#[tokio::test]
async fn phase8_output_formats_format_aware_resume_timestamps_and_index_links() {
    let vtt = "WEBVTT\n\n00:00:01.000 --> 00:00:04.000\nHello world\n\n00:00:05.000 --> 00:00:08.000\nSecond cue\n";

    // 1. txt-only writes only .txt, omits md_file, index links to txt/
    let dir_txt = tempdir().expect("dir_txt");
    let adapter_txt = MockAdapter::simple(
        "Phase 8 Channel",
        vec![sample_video("vid1", "Original Title", Some("20260606"))],
        vec!["en"],
        vtt,
    );
    let mut req_txt = make_request(dir_txt.path());
    req_txt.output_format = TranscriptOutputFormat::Txt;
    let rep_txt = TranscriptService::new(adapter_txt)
        .with_sleeper(instant_sleeper())
        .process(&req_txt, &TranscriptServiceHooks::default())
        .await
        .expect("txt run");
    let base_txt = dir_txt.path().join("phase-8-channel");
    assert!(
        base_txt
            .join("txt")
            .join("001_original-title.txt")
            .is_file()
    );
    assert_eq!(fs::read_dir(base_txt.join("md")).expect("md").count(), 0);
    let item_txt = &rep_txt.processed.expect("processed")[0];
    assert!(item_txt.txt_file.is_some());
    assert!(item_txt.md_file.is_none());
    let index_txt = fs::read_to_string(base_txt.join("index.md")).expect("index");
    assert!(index_txt.contains("(txt/001_original-title.txt)"));
    assert!(!index_txt.contains("(md/001_original-title.md)"));

    // 2. txt title change does not duplicate when index matches
    let adapter_txt_changed = Arc::new(MockAdapter {
        list_fn: Arc::new(|_, _| {
            Ok((
                "Phase 8 Channel".into(),
                vec![sample_video("vid1", "Changed Title", Some("20260606"))],
            ))
        }),
        meta_fn: Arc::new(|_, _| panic!("must skip existing txt by index")),
        sub_fn: Arc::new(|_, _, _, _, _, _| panic!("must not download")),
    });
    let rep_txt_skip = TranscriptService::new(adapter_txt_changed)
        .with_sleeper(instant_sleeper())
        .process(&req_txt, &TranscriptServiceHooks::default())
        .await
        .expect("txt resume");
    assert_eq!(rep_txt_skip.processed_count, Some(0));
    assert_eq!(rep_txt_skip.existing_count, Some(1));
    assert!(!base_txt.join("txt").join("001_changed-title.txt").exists());

    // 3. dry-run txt reports skip when txt exists
    let mut req_txt_dry = req_txt.clone();
    req_txt_dry.dry_run = true;
    let adapter_txt_dry = MockAdapter::simple(
        "Phase 8 Channel",
        vec![sample_video("vid1", "Original Title", Some("20260606"))],
        vec!["en"],
        vtt,
    );
    let rep_txt_dry = TranscriptService::new(adapter_txt_dry)
        .with_sleeper(instant_sleeper())
        .process(&req_txt_dry, &TranscriptServiceHooks::default())
        .await
        .expect("txt dry run");
    assert_eq!(rep_txt_dry.would_skip_existing_count, Some(1));
    assert_eq!(
        rep_txt_dry.planned.expect("planned")[0].action,
        VideoAction::Skip
    );

    // 4. md-only with timestamps=true includes `timestamps: true` and [HH:MM:SS] lines; omits txt_file
    let dir_md = tempdir().expect("dir_md");
    let adapter_md = MockAdapter::simple(
        "Phase 8 Channel",
        vec![sample_video("vid1", "Original Title", Some("20260606"))],
        vec!["en"],
        vtt,
    );
    let mut req_md = make_request(dir_md.path());
    req_md.output_format = TranscriptOutputFormat::Md;
    req_md.timestamps = true;
    let rep_md = TranscriptService::new(adapter_md)
        .with_sleeper(instant_sleeper())
        .process(&req_md, &TranscriptServiceHooks::default())
        .await
        .expect("md run");
    let base_md = dir_md.path().join("phase-8-channel");
    assert!(base_md.join("md").join("001_original-title.md").is_file());
    assert_eq!(fs::read_dir(base_md.join("txt")).expect("txt").count(), 0);
    let item_md = &rep_md.processed.expect("processed")[0];
    assert!(item_md.md_file.is_some());
    assert!(item_md.txt_file.is_none());
    let md_content =
        fs::read_to_string(base_md.join("md").join("001_original-title.md")).expect("md");
    assert!(md_content.contains("timestamps: true"));
    assert!(md_content.contains("[00:00:01] Hello world"));
    assert!(
        fs::read_to_string(base_md.join("index.md"))
            .expect("idx")
            .contains("(md/001_original-title.md)")
    );

    // 5. md title change skips by video_id
    let adapter_md_changed = Arc::new(MockAdapter {
        list_fn: Arc::new(|_, _| {
            Ok((
                "Phase 8 Channel".into(),
                vec![sample_video("vid1", "Changed Title", Some("20260606"))],
            ))
        }),
        meta_fn: Arc::new(|_, _| panic!("must skip existing md by video_id")),
        sub_fn: Arc::new(|_, _, _, _, _, _| panic!("must not download")),
    });
    let rep_md_skip = TranscriptService::new(adapter_md_changed)
        .with_sleeper(instant_sleeper())
        .process(&req_md, &TranscriptServiceHooks::default())
        .await
        .expect("md resume");
    assert_eq!(rep_md_skip.processed_count, Some(0));
    assert!(!base_md.join("md").join("001_changed-title.md").exists());

    // Timestamps parser sanity check
    let tmp = tempdir().expect("tmp");
    let srt_path = tmp.path().join("a.srt");
    fs::write(
        &srt_path,
        "1\n00:00:01,000 --> 00:00:04,000\nHello world\n\n2\n00:00:05,000 --> 00:00:08,000\nSecond cue\n",
    )
    .expect("srt");
    assert_eq!(
        parse_subtitle_file(&srt_path, false, true).expect("parse"),
        "[00:00:01] Hello world\n[00:00:05] Second cue"
    );
    assert_eq!(format_timestamp("1:02:03,456"), "01:02:03");
}

// ═══════════════════════════════════════════════════════════════════════════
//  PHASE 9 & 13 PARITY TESTS (Metadata-Only, Validation, Progress Interval, Retry, Reports)
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn phase9_metadata_only_progress_interval_validation_and_retry() {
    let videos: Vec<RawVideoEntry> = (1..=5)
        .map(|i| {
            sample_video(
                &format!("vid{i}"),
                &format!("Video {i}"),
                Some(&format!("20260{}0{i}", i.min(3))),
            )
        })
        .collect();

    // 1. metadata_only writes videos.json + videos.csv without fetching per-video metadata
    let dir1 = tempdir().expect("dir1");
    let vids1 = videos.clone();
    let adapter_meta_only = Arc::new(MockAdapter {
        list_fn: Arc::new(move |_, _| Ok(("Phase 9 Channel".into(), vids1.clone()))),
        meta_fn: Arc::new(|_, _| panic!("metadata_only must not fetch per-video metadata")),
        sub_fn: Arc::new(|_, _, _, _, _, _| panic!("metadata_only must not download subtitles")),
    });
    let mut req1 = make_request(dir1.path());
    req1.metadata_only = true;
    req1.max_videos = Some(3);
    let rep1 =
        TranscriptService::new(Arc::clone(&adapter_meta_only) as Arc<dyn TranscriptYtDlpAdapter>)
            .with_sleeper(instant_sleeper())
            .process(&req1, &TranscriptServiceHooks::default())
            .await
            .expect("metadata_only");
    let base1 = dir1.path().join("phase-9-channel");
    assert!(rep1.metadata_only);
    assert_eq!(rep1.selected_count, Some(3));
    assert_eq!(rep1.total_videos, 5);
    assert!(base1.join("videos.json").is_file());
    assert!(base1.join("videos.csv").is_file());
    assert!(!base1.join("txt").exists());
    assert!(!base1.join("md").exists());
    assert!(!base1.join("report.json").exists());
    assert!(!base1.join("progress.json").exists());

    // 2. metadata_only with start_index..end_index
    let dir2 = tempdir().expect("dir2");
    let mut req2 = make_request(dir2.path());
    req2.metadata_only = true;
    req2.start_index = Some(2);
    req2.end_index = Some(4);
    let rep2 =
        TranscriptService::new(Arc::clone(&adapter_meta_only) as Arc<dyn TranscriptYtDlpAdapter>)
            .with_sleeper(instant_sleeper())
            .process(&req2, &TranscriptServiceHooks::default())
            .await
            .expect("metadata_only range");
    let payload: Value = serde_json::from_str(
        &fs::read_to_string(dir2.path().join("phase-9-channel").join("videos.json")).expect("json"),
    )
    .expect("parse");
    assert_eq!(rep2.selected_count, Some(3));
    assert_eq!(payload["videos"][0]["index"], 2);
    assert_eq!(payload["videos"][0]["id"], "vid2");
    assert_eq!(payload["videos"][0]["upload_date"], "2026-02-02");

    // 3. metadata_only + dry_run writes no files
    let dir3 = tempdir().expect("dir3");
    let mut req3 = make_request(dir3.path());
    req3.metadata_only = true;
    req3.dry_run = true;
    req3.max_videos = Some(2);
    let rep3 = TranscriptService::new(adapter_meta_only)
        .with_sleeper(instant_sleeper())
        .process(&req3, &TranscriptServiceHooks::default())
        .await
        .expect("metadata_only dry_run");
    assert_eq!(rep3.would_write_metadata_files, Some(false));
    assert!(!dir3.path().join("phase-9-channel").exists());

    // 4. progress_interval writes on positions 1, 2, and 4 (for 4 videos, interval=2)
    let dir4 = tempdir().expect("dir4");
    let vids4: Vec<RawVideoEntry> = videos.iter().take(4).cloned().collect();
    let adapter4 = MockAdapter::simple(
        "Phase 9 Channel",
        vids4,
        vec!["en"],
        "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHello\n",
    );
    let saved_counts = Arc::new(Mutex::new(Vec::<(usize, usize, u32)>::new()));
    let sc = Arc::clone(&saved_counts);
    let hooks = TranscriptServiceHooks {
        on_progress_saved: Some(Arc::new(move |snap| {
            sc.lock().expect("lock").push((
                snap.processed_count,
                snap.skipped_count,
                snap.progress_interval,
            ));
        })),
        ..Default::default()
    };
    let mut req4 = make_request(dir4.path());
    req4.progress_interval = 2;
    TranscriptService::new(adapter4)
        .with_sleeper(instant_sleeper())
        .process(&req4, &hooks)
        .await
        .expect("progress interval run");
    assert_eq!(
        *saved_counts.lock().expect("lock"),
        vec![(1, 0, 2), (2, 0, 2), (4, 0, 2)]
    );

    // 5. Validation rejects invalid requests
    let mut bad_interval = make_request(dir1.path());
    bad_interval.progress_interval = 0;
    assert_eq!(
        validate_transcript_request(&bad_interval)
            .unwrap_err()
            .code(),
        "VALIDATION_ERROR"
    );

    let mut bad_combo = make_request(dir1.path());
    bad_combo.max_videos = Some(2);
    bad_combo.start_index = Some(1);
    assert_eq!(
        validate_transcript_request(&bad_combo).unwrap_err().code(),
        "VALIDATION_ERROR"
    );

    let mut bad_retries = make_request(dir1.path());
    bad_retries.retries = 0;
    assert_eq!(
        validate_transcript_request(&bad_retries)
            .unwrap_err()
            .code(),
        "VALIDATION_ERROR"
    );

    let mut bad_range = make_request(dir1.path());
    bad_range.start_index = Some(5);
    bad_range.end_index = Some(2);
    assert_eq!(
        validate_transcript_request(&bad_range).unwrap_err().code(),
        "VALIDATION_ERROR"
    );

    // 6. retry_async does not retry non-retryable Internal/Validation errors, does retry transient Io
    let non_retry_calls = Arc::new(AtomicUsize::new(0));
    let nrc = Arc::clone(&non_retry_calls);
    let token = CancellationToken::new();
    let res: AppResult<()> = retry_async(3, 0.0, "Test", &token, &instant_sleeper(), || {
        let c = Arc::clone(&nrc);
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            Err(AppError::Internal("programming bug".into()))
        }
    })
    .await;
    assert_eq!(res.unwrap_err().code(), "INTERNAL_ERROR");
    assert_eq!(non_retry_calls.load(Ordering::SeqCst), 1);

    let flaky_calls = Arc::new(AtomicUsize::new(0));
    let fc = Arc::clone(&flaky_calls);
    let ok = retry_async(3, 0.0, "Test", &token, &instant_sleeper(), || {
        let c = Arc::clone(&fc);
        async move {
            if c.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(AppError::Io(std::io::Error::other("temporary")))
            } else {
                Ok("ok")
            }
        }
    })
    .await
    .expect("retry succeeds");
    assert_eq!(ok, "ok");
    assert_eq!(flaky_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn phase13_full_reports_progress_cumulative_and_index_pipe_escape() {
    let dir = tempdir().expect("dir");
    let videos = vec![
        sample_video("vid1", "Video | One", Some("20260601")),
        sample_video("vid2", "No Subs", Some("20260602")),
    ];

    let adapter = Arc::new(MockAdapter {
        list_fn: Arc::new(move |_, _| Ok(("Phase 13 Channel".into(), videos.clone()))),
        meta_fn: Arc::new(|url, _| {
            if url.ends_with("vid1") {
                Ok(VideoSubtitleMetadata {
                    id: "vid1".into(),
                    title: Some("Video | One".into()),
                    channel: Some("Phase 13 Channel".into()),
                    uploader: None,
                    upload_date: Some("20260601".into()),
                    subtitles: vec!["en".into()],
                    automatic_captions: Vec::new(),
                    ..Default::default()
                })
            } else {
                Ok(VideoSubtitleMetadata {
                    id: "vid2".into(),
                    title: Some("No Subs".into()),
                    channel: Some("Phase 13 Channel".into()),
                    uploader: None,
                    upload_date: Some("20260602".into()),
                    subtitles: Vec::new(),
                    automatic_captions: Vec::new(),
                    ..Default::default()
                })
            }
        }),
        sub_fn: Arc::new(|_, video_id, lang, _, out_dir, _| {
            let p = out_dir.join(format!("{video_id}.{lang}.vtt"));
            fs::write(&p, "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nHello world\n")?;
            Ok(Some(p))
        }),
    });

    let mut req = make_request(dir.path());
    req.languages = vec!["en".into()];
    req.timestamps = true;
    req.progress_interval = 1;

    let report = TranscriptService::new(adapter)
        .with_sleeper(instant_sleeper())
        .process(&req, &TranscriptServiceHooks::default())
        .await
        .expect("phase13 run");

    let base = dir.path().join("phase-13-channel");
    assert_eq!(report.processed_count, Some(1));
    assert_eq!(report.skipped_count, Some(1));
    assert_eq!(report.other_skipped_count, Some(1));
    assert!(report.timestamps);
    assert!(Path::new(report.report_path.as_deref().unwrap()).is_file());
    assert!(Path::new(report.last_run_report_path.as_deref().unwrap()).is_file());
    assert!(Path::new(report.cumulative_report_path.as_deref().unwrap()).is_file());
    assert!(Path::new(report.progress_path.as_deref().unwrap()).is_file());
    assert!(Path::new(report.index_path.as_deref().unwrap()).is_file());
    assert!(
        base.join(report.chunk_report_path.as_deref().unwrap())
            .is_file()
    );

    let progress: Value = serde_json::from_str(
        &fs::read_to_string(report.progress_path.as_deref().unwrap()).expect("progress"),
    )
    .expect("parse progress");
    assert_eq!(progress["last_global_index"], 2);
    assert_eq!(progress["processed_count"], 1);
    assert_eq!(progress["skipped_count"], 1);
    assert_eq!(progress["timestamps"], true);

    let cumulative: Value = serde_json::from_str(
        &fs::read_to_string(report.cumulative_report_path.as_deref().unwrap()).expect("cum"),
    )
    .expect("parse cum");
    assert_eq!(cumulative["completed_count"], 1);
    assert_eq!(cumulative["skipped_count"], 1);
    assert_eq!(
        cumulative["run_reports"],
        serde_json::json!(["reports/report_001_002.json"])
    );

    let index_text = fs::read_to_string(report.index_path.as_deref().unwrap()).expect("index");
    assert!(index_text.contains(r"Video \| One"));
    assert!(index_text.contains("(md/001_video-one.md)"));

    // CSV LF + formula check + URL normalization sanity
    let csv_path = dir.path().join("check.csv");
    write_videos_csv(
        &csv_path,
        &[MetadataVideoRow {
            index: 1,
            video_id: "=cmd".into(),
            title: "+title".into(),
            url: "https://example.com".into(),
            upload_date: "2026-06-07".into(),
        }],
    )
    .expect("write csv");
    let raw = fs::read(&csv_path).expect("read csv");
    assert!(!raw.windows(2).any(|w| w == b"\r\n"));
    assert_eq!(
        normalize_channel_url("https://www.youtube.com/@foo?x=1"),
        "https://www.youtube.com/@foo/videos?x=1"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
//  PHASE 10/11/12 & PHASE 4 SEQUENTIAL QUEUE + RECOVERY + INDEPENDENCE TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn phase10_and_phase11_request_from_settings_preserves_all_defaults() {
    let settings = AppSettings {
        transcript_output_path: "C:/Out/Transcripts".into(),
        transcript_languages: "tr, en".into(),
        transcript_output_format: "md".into(),
        transcript_timestamps: true,
        transcript_metadata_only: true,
        transcript_auto_fallback: false,
        transcript_speech_fallback: true,
        transcript_manual_only: true,
        transcript_keep_cues: true,
        transcript_retries: 5,
        transcript_retry_delay: 1.25,
        transcript_progress_interval: 8,
        transcript_delay: 0.25,
        ..Default::default()
    };

    let req = TranscriptRequest::from_settings("https://www.youtube.com/@phase11", &settings);
    assert_eq!(req.url, "https://www.youtube.com/@phase11");
    assert_eq!(req.output_dir, "C:/Out/Transcripts");
    assert_eq!(req.languages, vec!["tr", "en"]);
    assert_eq!(req.output_format, TranscriptOutputFormat::Md);
    assert!(req.timestamps);
    assert!(req.metadata_only);
    assert!(!req.auto_fallback);
    assert!(req.speech_fallback);
    assert!(req.manual_only);
    assert!(req.keep_cues);
    assert_eq!(req.retries, 5);
    assert_eq!(req.retry_delay, 1.25);
    assert_eq!(req.progress_interval, 8);
    assert_eq!(req.delay, 0.25);
}

fn unattended_transcript_queue(work: &Path) -> Arc<TranscriptQueueManager> {
    let list = work.join("list.json");
    let meta = work.join("meta.json");
    let sub = work.join("sub.vtt");
    fs::write(
        &list,
        r#"{"channel":"Demo","entries":[{"id":"tv1","title":"Test","url":"tv1"}]}"#,
    )
    .unwrap();
    fs::write(
        &meta,
        r#"{"id":"tv1","title":"Test","channel":"Demo","subtitles":{"en":[{"ext":"vtt"}]}}"#,
    )
    .unwrap();
    fs::write(&sub, "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHello\n").unwrap();
    let stub = crate::process::fixtures::media_stub(work, "transcript", &[&list, &sub, &meta]);
    let mut settings = AppSettings::default();
    settings.custom_tool_paths.insert(
        crate::tools::ToolKind::YtDlp,
        stub.to_string_lossy().into_owned(),
    );
    TranscriptQueueManager::new(
        Database::open_in_memory().unwrap(),
        Arc::new(RwLock::new(settings)),
        work.join("bin"),
        Arc::new(crate::speech::SpeechManager::new(work, Default::default())),
        Arc::new(crate::power::SleepInhibitor::new(false).unwrap()),
        Arc::new(RwLock::new(Arc::new(RecordingOsSink::default()))),
    )
}

fn add_transcript(
    queue: &TranscriptQueueManager,
    work: &Path,
    name: &str,
) -> AppResult<Vec<String>> {
    let item = queue.add_item(TranscriptQueueAddRequest {
        url: format!("https://www.youtube.com/@{name}"),
        request: Some(make_request(&work.join(name))),
    })?;
    Ok(vec![item.id])
}

#[tokio::test]
async fn unattended_transcripts_serialize_with_stop_in_both_orders() {
    let work = tempdir().unwrap();
    let queue = unattended_transcript_queue(work.path());
    let add = |name| add_transcript(&queue, work.path(), name);
    add("first").unwrap();
    queue.start().await.unwrap();
    let (added, stopped) = tokio::join!(biased;
        queue.add_unattended(|| add("during")),
        queue.stop(),
    );
    assert!(added.unwrap());
    stopped.unwrap();
    assert!(!queue.is_running());
    assert_eq!(queue.summary().unwrap().queued, 2);
    assert!(!queue.resume_unattended().await.unwrap());

    queue.start().await.unwrap();
    let (stopped, added) = tokio::join!(biased;
        queue.stop(),
        queue.add_unattended(|| {
            assert!(!queue.is_running());
            add("after")
        }),
    );
    stopped.unwrap();
    assert!(!added.unwrap());
    assert!(!queue.is_running());
    assert_eq!(queue.summary().unwrap().queued, 3);
}

#[tokio::test]
async fn unattended_transcripts_start_together_on_an_empty_queue() {
    let work = tempdir().unwrap();
    let queue = unattended_transcript_queue(work.path());
    let add = |name| add_transcript(&queue, work.path(), name);
    let mut events = queue.subscribe_broadcast();
    let guard = queue.hold_lifecycle().await;
    let (first, second, ()) = tokio::join!(biased;
        queue.add_unattended(|| add("one")),
        queue.add_unattended(|| add("two")),
        async {
            assert!(queue.list_items().unwrap().is_empty());
            drop(guard);
        },
    );
    assert!(first.unwrap() && second.unwrap());
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let TranscriptEvent::QueueCompleted {
                completed_count, ..
            } = events.recv().await.unwrap()
            {
                assert_eq!(completed_count, 2);
                break;
            }
        }
    })
    .await
    .unwrap();
    let items = queue.list_items().unwrap();
    assert_eq!(items.len(), 2);
    assert!(
        items
            .iter()
            .all(|item| item.status == TranscriptQueueStatus::Done)
    );
}

#[tokio::test]
async fn transcript_queue_runs_sequentially_records_jobs_notifies_and_stays_independent_of_media_queue()
 {
    let dir = tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("app.db")).expect("open db");
    let settings_val = AppSettings {
        transcript_output_path: dir.path().join("out").to_string_lossy().into_owned(),
        transcript_delay: 0.0,
        notify_on_complete: true,
        ..Default::default()
    };
    let settings = Arc::new(RwLock::new(settings_val));

    let os_sink = Arc::new(RecordingOsSink::default());
    let os_sink_dyn: Arc<dyn OsIntegrationSink> = os_sink.clone();
    let os_sink_lock = Arc::new(RwLock::new(os_sink_dyn));

    // Seed an untouched item in the parallel media QueueManager (Phase 12 independence check)
    let media_queue = QueueManager::new(
        db.clone(),
        Arc::clone(&settings),
        dir.path().to_owned(),
        Arc::new(crate::power::SleepInhibitor::new(false).unwrap()),
        Arc::new(|| false),
        ActiveDownloads::default(),
        Arc::clone(&os_sink_lock),
    );
    let media_item = media_queue
        .add_item(crate::queue::QueueAddRequest {
            url: "https://example.com/media-1".into(),
            title: Some("Untouched Media".into()),
            options: None,
        })
        .expect("add media item");

    // Track concurrent executions and execution order to prove strict sequential execution
    let active_now = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let order = Arc::new(Mutex::new(Vec::<String>::new()));

    let active_c = Arc::clone(&active_now);
    let max_c = Arc::clone(&max_active);
    let order_c = Arc::clone(&order);

    let adapter_factory = Arc::new(move || -> AppResult<Arc<dyn TranscriptYtDlpAdapter>> {
        let active_c = Arc::clone(&active_c);
        let max_c = Arc::clone(&max_c);
        let order_c = Arc::clone(&order_c);
        Ok(Arc::new(MockAdapter {
            list_fn: Arc::new(move |url, _| {
                let cur = active_c.fetch_add(1, Ordering::SeqCst) + 1;
                max_c.fetch_max(cur, Ordering::SeqCst);
                order_c.lock().expect("lock").push(url.to_string());
                let slug_id = if url.contains("ch1") { "ch1" } else { "ch2" };
                let res = Ok((
                    format!("Channel {slug_id}"),
                    vec![sample_video(
                        &format!("v_{slug_id}"),
                        &format!("Title {slug_id}"),
                        Some("20260601"),
                    )],
                ));
                active_c.fetch_sub(1, Ordering::SeqCst);
                res
            }),
            meta_fn: Arc::new(|url, _| {
                let vid = url.rsplit('=').next().unwrap_or("v").to_string();
                Ok(VideoSubtitleMetadata {
                    id: vid,
                    title: Some("Video Title".into()),
                    channel: None,
                    uploader: None,
                    upload_date: Some("20260601".into()),
                    subtitles: vec!["en".into()],
                    automatic_captions: Vec::new(),
                    ..Default::default()
                })
            }),
            sub_fn: Arc::new(|_, video_id, lang, _, out_dir, _| {
                let p = out_dir.join(format!("{video_id}.{lang}.vtt"));
                fs::write(
                    &p,
                    "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nQueued transcript text\n",
                )?;
                Ok(Some(p))
            }),
        }))
    });

    let tq = TranscriptQueueManager::with_adapter_factory(
        db.clone(),
        Arc::clone(&settings),
        Arc::clone(&os_sink_lock),
        adapter_factory,
        instant_sleeper(),
        Arc::new(crate::speech::SpeechManager::new(
            dir.path(),
            settings.clone(),
        )),
        Arc::new(crate::power::SleepInhibitor::new(false).unwrap()),
    );

    let mut rx = tq.subscribe_broadcast();

    let added = tq
        .add_items(vec![
            TranscriptQueueAddRequest {
                url: "https://www.youtube.com/@ch1".into(),
                request: None,
            },
            TranscriptQueueAddRequest {
                url: "https://www.youtube.com/@ch2".into(),
                request: None,
            },
        ])
        .expect("enqueue 2");
    assert_eq!(added.len(), 2);

    // Reorder so ch2 runs BEFORE ch1
    let reordered = tq
        .reorder(vec![added[1].id.clone(), added[0].id.clone()])
        .expect("reorder");
    assert_eq!(reordered[0].url, "https://www.youtube.com/@ch2");
    assert_eq!(reordered[1].url, "https://www.youtube.com/@ch1");

    tq.start().await.expect("start transcript queue");

    // Wait for QueueCompleted event
    let mut completed_ev = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            && matches!(ev, TranscriptEvent::QueueCompleted { .. })
        {
            completed_ev = Some(ev);
            break;
        }
    }

    assert_eq!(
        completed_ev,
        Some(TranscriptEvent::QueueCompleted {
            completed_count: 2,
            failed_count: 0,
            cancelled_count: 0,
        })
    );
    assert_eq!(
        max_active.load(Ordering::SeqCst),
        1,
        "must run sequentially"
    );
    assert_eq!(
        *order.lock().expect("lock"),
        vec![
            "https://www.youtube.com/@ch2".to_string(),
            "https://www.youtube.com/@ch1".to_string(),
        ]
    );

    // Jobs persisted in SQLite transcript_jobs
    let jobs = tq.list_jobs(None, None).expect("list jobs");
    assert_eq!(jobs.len(), 2);
    assert!(
        jobs.iter()
            .all(|j| j.status == "completed" && j.processed_count == 1)
    );
    assert!(
        jobs.iter()
            .all(|j| j.report_path.is_some() && j.index_path.is_some())
    );

    // Preview service sees both channels' archived transcripts
    let files = list_transcript_files(&dir.path().join("out")).expect("list preview");
    assert_eq!(files.len(), 4); // 2 channels x (txt + md)
    let preview = read_transcript_preview(
        Path::new(&files[0].path),
        Some(&dir.path().join("out")),
        Some("queued transcript"),
        false,
        None,
    )
    .expect("read preview");
    assert_eq!(preview.total_matches, 1);

    // Media queue was completely untouched
    let media_items = media_queue.list_items().expect("media items");
    assert_eq!(media_items.len(), 1);
    assert_eq!(media_items[0].id, media_item.id);
    assert_eq!(media_items[0].status, crate::queue::QueueItemStatus::Queued);

    // Notification emitted
    let notes = os_sink.notifications.lock().expect("notes");
    assert_eq!(notes.len(), 1);
    assert!(notes[0].1.contains("2 jobs finished"));
}

#[tokio::test]
async fn transcript_queue_per_item_cancel_advances_and_stop_requeues_and_db_recovers_on_reopen() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("recover.db");
    let db = Database::open(&db_path).expect("open db");

    let settings_val = AppSettings {
        transcript_output_path: dir.path().join("out").to_string_lossy().into_owned(),
        transcript_delay: 0.0,
        ..Default::default()
    };
    let settings = Arc::new(RwLock::new(settings_val));
    let os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>> =
        Arc::new(RwLock::new(Arc::new(crate::tray::NoopOsSink)));

    // Adapter where ch1 waits until cancelled, and ch2 completes immediately
    let ch1_started = Arc::new(Notify::new());
    let ch1_started_c = Arc::clone(&ch1_started);

    struct BlockingFirstAdapter {
        ch1_started: Arc<Notify>,
    }

    #[async_trait]
    impl TranscriptYtDlpAdapter for BlockingFirstAdapter {
        async fn list_videos(
            &self,
            url: &str,
            _cookie_source: &CookieSource,
            cancel: Option<CancellationToken>,
        ) -> AppResult<(String, Vec<RawVideoEntry>)> {
            if url.contains("ch1") {
                self.ch1_started.notify_one();
                if let Some(tok) = cancel {
                    tok.cancelled().await;
                }
                return Err(AppError::Cancelled);
            }
            Ok((
                "Channel Two".into(),
                vec![sample_video("v2", "Two", Some("20260601"))],
            ))
        }

        async fn fetch_metadata(
            &self,
            _video_url: &str,
            _cookie_source: &CookieSource,
            _cancel: Option<CancellationToken>,
        ) -> AppResult<VideoSubtitleMetadata> {
            Ok(VideoSubtitleMetadata {
                id: "v2".into(),
                title: Some("Two".into()),
                channel: Some("Channel Two".into()),
                uploader: None,
                upload_date: Some("20260601".into()),
                subtitles: vec!["en".into()],
                automatic_captions: Vec::new(),
                ..Default::default()
            })
        }

        async fn download_subtitle(
            &self,
            _video_url: &str,
            video_id: &str,
            lang: &str,
            _sub_type: SubtitleType,
            out_dir: &Path,
            _cookie_source: &CookieSource,
            _cancel: Option<CancellationToken>,
        ) -> AppResult<Option<PathBuf>> {
            let p = out_dir.join(format!("{video_id}.{lang}.vtt"));
            fs::write(&p, "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nSecond done\n")?;
            Ok(Some(p))
        }
    }

    let power = Arc::new(crate::power::SleepInhibitor::new(false).unwrap());
    let tq = TranscriptQueueManager::with_adapter_factory(
        db.clone(),
        Arc::clone(&settings),
        Arc::clone(&os_sink),
        Arc::new(move || {
            Ok(Arc::new(BlockingFirstAdapter {
                ch1_started: Arc::clone(&ch1_started_c),
            }))
        }),
        instant_sleeper(),
        Arc::new(crate::speech::SpeechManager::new(
            dir.path(),
            settings.clone(),
        )),
        power.clone(),
    );

    let mut rx = tq.subscribe_broadcast();
    let i1 = tq
        .add_item(TranscriptQueueAddRequest {
            url: "https://www.youtube.com/@ch1".into(),
            request: None,
        })
        .expect("add i1");
    let i2 = tq
        .add_item(TranscriptQueueAddRequest {
            url: "https://www.youtube.com/@ch2".into(),
            request: None,
        })
        .expect("add i2");

    tq.start().await.expect("start");
    tokio::time::timeout(Duration::from_secs(3), ch1_started.notified())
        .await
        .expect("ch1 started");

    assert_eq!(power.active_count(), 1);
    let mut single = make_request(&dir.path().join("single"));
    single.url = "https://www.youtube.com/@ch1".into();
    single.job_id = Some("standalone".into());
    let manager = tq.clone();
    let task = tokio::spawn(async move { manager.run_single(single, None).await });
    tokio::time::timeout(Duration::from_secs(3), ch1_started.notified())
        .await
        .unwrap();
    assert_eq!(power.active_count(), 2);
    assert!(tq.cancel_single_run("standalone").unwrap());
    assert!(matches!(task.await.unwrap(), Err(AppError::Cancelled)));
    assert_eq!(power.active_count(), 1);

    // Cancel running item 1 -> item 1 transitions to cancelled, item 2 still runs and completes!
    assert!(tq.cancel_item(&i1.id).expect("cancel i1"));

    let mut completed = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(TranscriptEvent::QueueCompleted {
            completed_count,
            cancelled_count,
            ..
        })) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
        {
            assert_eq!(completed_count, 1);
            assert_eq!(cancelled_count, 1);
            completed = true;
            break;
        }
    }
    assert!(completed, "queue must advance to ch2 and complete");
    assert_eq!(power.active_count(), 0);

    let items = tq.list_items().expect("list");
    let map: HashMap<String, TranscriptQueueStatus> =
        items.into_iter().map(|i| (i.id, i.status)).collect();
    assert_eq!(map.get(&i1.id), Some(&TranscriptQueueStatus::Cancelled));
    assert_eq!(map.get(&i2.id), Some(&TranscriptQueueStatus::Done));

    // Retry item 1 -> becomes queued, start again, then stop() -> requeued back to queued!
    let retried = tq.retry_item(&i1.id).expect("retry i1");
    assert_eq!(retried.status, TranscriptQueueStatus::Queued);
    tq.start().await.expect("restart");
    tokio::time::timeout(Duration::from_secs(3), ch1_started.notified())
        .await
        .expect("ch1 restarted");
    assert!(tq.resume_unattended().await.unwrap());
    let (requeued, unattended) = tokio::join!(biased; tq.stop(), tq.resume_unattended());
    let requeued = requeued.expect("stop");
    assert!(!unattended.unwrap());
    assert_eq!(requeued, 1);
    let after_stop = tq.list_items().expect("after stop");
    assert_eq!(
        after_stop.iter().find(|i| i.id == i1.id).unwrap().status,
        TranscriptQueueStatus::Queued
    );

    // The user stopped it, so it waits for the user. Quitting the app does not have that meaning.
    assert!(!tq.resume_unattended().await.unwrap());
    assert!(!tq.add_unattended(|| Ok(vec![i2.id.clone()])).await.unwrap());
    assert!(tq.add_unattended(|| Ok(vec![i1.id.clone()])).await.unwrap());
    tokio::time::timeout(Duration::from_secs(3), ch1_started.notified())
        .await
        .expect("ch1 started again");
    let i3 = tq
        .add_item(TranscriptQueueAddRequest {
            url: "https://www.youtube.com/@ch2".into(),
            request: None,
        })
        .expect("add i3");
    tq.cancel_all_nonblocking();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tq.is_running() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let queued = tq.summary().unwrap().queued;
    assert_eq!((tq.is_running(), queued), (false, 2));
    assert!(!db.has_parked_transcript_items(&[]).unwrap());
    assert!(tq.remove_item(&i3.id).await.unwrap());

    // Simulate crash while an item is 'running' -> reopen recovers to 'queued'
    db.update_transcript_queue_item_status(&i1.id, "running", None)
        .expect("mark running");
    drop(tq);
    drop(db);

    let reopened = Database::open(&db_path).expect("reopen db");
    let recovered = reopened.list_transcript_queue_items().expect("list");
    assert_eq!(
        recovered.iter().find(|i| i.id == i1.id).unwrap().status,
        "queued"
    );

    // Progress event struct parity check
    let progress = TranscriptProgress {
        index: 1,
        total: 1,
        global_index: 1,
        video_id: "vid1".into(),
        title: "Video".into(),
        action: "saved".into(),
        message: "manual, en".into(),
    };
    assert_eq!(progress.video_id, "vid1");
}

#[tokio::test]
async fn transcript_queue_clear_while_running_cookie_lock_and_metadata_vs_dry_run_job_history() {
    let dir = tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("edge.db")).expect("open db");
    let settings_val = AppSettings {
        transcript_output_path: dir.path().join("out").to_string_lossy().into_owned(),
        transcript_delay: 0.0,
        ..Default::default()
    };
    let settings = Arc::new(RwLock::new(settings_val));
    let os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>> =
        Arc::new(RwLock::new(Arc::new(crate::tray::NoopOsSink)));

    let locked_seen = Arc::new(AtomicBool::new(false));
    let second_started = Arc::new(AtomicBool::new(false));
    let block_started = Arc::new(Notify::new());

    let locked_c = Arc::clone(&locked_seen);
    let second_c = Arc::clone(&second_started);
    let block_c = Arc::clone(&block_started);

    struct EdgeAdapter {
        locked_seen: Arc<AtomicBool>,
        second_started: Arc<AtomicBool>,
        block_started: Arc<Notify>,
    }

    #[async_trait]
    impl TranscriptYtDlpAdapter for EdgeAdapter {
        async fn list_videos(
            &self,
            url: &str,
            _cookie_source: &CookieSource,
            cancel: Option<CancellationToken>,
        ) -> AppResult<(String, Vec<RawVideoEntry>)> {
            if url.contains("block") {
                self.block_started.notify_one();
                if let Some(tok) = cancel {
                    tok.cancelled().await;
                }
                return Err(AppError::Cancelled);
            }
            if url.contains("afterblock") {
                self.second_started.store(true, Ordering::SeqCst);
            }
            if url.contains("cookielock") {
                self.locked_seen.store(true, Ordering::SeqCst);
                return Err(AppError::CookieDbLocked {
                    browser: "chrome".into(),
                    detail: "locked".into(),
                });
            }
            Ok((
                "Edge Channel".into(),
                vec![sample_video("ev1", "Edge Video", Some("20260702"))],
            ))
        }

        async fn fetch_metadata(
            &self,
            _video_url: &str,
            _cookie_source: &CookieSource,
            _cancel: Option<CancellationToken>,
        ) -> AppResult<VideoSubtitleMetadata> {
            Ok(VideoSubtitleMetadata {
                id: "ev1".into(),
                title: Some("Edge Video".into()),
                channel: Some("Edge Channel".into()),
                uploader: None,
                upload_date: Some("20260702".into()),
                subtitles: vec!["en".into()],
                automatic_captions: Vec::new(),
                ..Default::default()
            })
        }

        async fn download_subtitle(
            &self,
            _video_url: &str,
            video_id: &str,
            lang: &str,
            _sub_type: SubtitleType,
            out_dir: &Path,
            _cookie_source: &CookieSource,
            _cancel: Option<CancellationToken>,
        ) -> AppResult<Option<PathBuf>> {
            let p = out_dir.join(format!("{video_id}.{lang}.vtt"));
            fs::write(&p, "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nEdge ok\n")?;
            Ok(Some(p))
        }
    }

    let tq = TranscriptQueueManager::with_adapter_factory(
        db.clone(),
        Arc::clone(&settings),
        Arc::clone(&os_sink),
        Arc::new(move || {
            Ok(Arc::new(EdgeAdapter {
                locked_seen: Arc::clone(&locked_c),
                second_started: Arc::clone(&second_c),
                block_started: Arc::clone(&block_c),
            }))
        }),
        instant_sleeper(),
        Arc::new(crate::speech::SpeechManager::new(
            dir.path(),
            settings.clone(),
        )),
        Arc::new(crate::power::SleepInhibitor::new(false).unwrap()),
    );

    // 1. clear(false) while running cancels active item and never claims queued item 2
    tq.add_items(vec![
        TranscriptQueueAddRequest {
            url: "https://www.youtube.com/@block".into(),
            request: None,
        },
        TranscriptQueueAddRequest {
            url: "https://www.youtube.com/@afterblock".into(),
            request: None,
        },
    ])
    .expect("add 2");
    tq.start().await.expect("start");
    tokio::time::timeout(Duration::from_secs(3), block_started.notified())
        .await
        .expect("block started");

    let cleared = tq.clear(false).await.expect("clear all");
    assert_eq!(cleared, 2);
    assert!(tq.list_items().expect("empty").is_empty());
    assert!(
        !second_started.load(Ordering::SeqCst),
        "second queued item must never start after clear(false)"
    );

    // Wait briefly for worker loop to finish cleanly
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tq.is_running() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!tq.is_running());

    // 2. COOKIE_DB_LOCKED inside queue emits ItemFailed(COOKIE_DB_LOCKED) & continues to next item
    let mut rx = tq.subscribe_broadcast();
    tq.add_items(vec![
        TranscriptQueueAddRequest {
            url: "https://www.youtube.com/@cookielock".into(),
            request: None,
        },
        TranscriptQueueAddRequest {
            url: "https://www.youtube.com/@okchannel".into(),
            request: None,
        },
    ])
    .expect("add lock + ok");
    tq.start().await.expect("start lock + ok");

    let mut saw_cookie_failed = false;
    let mut saw_completed = false;
    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::time::Instant::now() < deadline2 {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            match ev {
                TranscriptEvent::ItemFailed { error_code, .. }
                    if error_code == "COOKIE_DB_LOCKED" =>
                {
                    saw_cookie_failed = true;
                }
                TranscriptEvent::QueueCompleted {
                    completed_count,
                    failed_count,
                    ..
                } => {
                    assert_eq!(completed_count, 1);
                    assert_eq!(failed_count, 1);
                    saw_completed = true;
                    break;
                }
                _ => {}
            }
        }
    }
    assert!(locked_seen.load(Ordering::SeqCst));
    assert!(saw_cookie_failed);
    assert!(saw_completed);

    // 3. dry_run single run skips job history; metadata_only single run records JSON/CSV paths
    tq.clear_jobs().expect("clear jobs");
    let mut dry_req = make_request(&dir.path().join("out"));
    dry_req.url = "https://www.youtube.com/@drytest".into();
    dry_req.dry_run = true;
    tq.run_single(dry_req, None).await.expect("dry single");
    assert!(tq.list_jobs(None, None).expect("jobs").is_empty());

    let mut meta_req = make_request(&dir.path().join("out"));
    meta_req.url = "https://www.youtube.com/@metatest".into();
    meta_req.metadata_only = true;
    tq.run_single(meta_req, None).await.expect("meta single");
    let meta_jobs = tq.list_jobs(None, None).expect("meta jobs");
    assert_eq!(meta_jobs.len(), 1);
    assert_eq!(meta_jobs[0].status, "completed");
    assert!(meta_jobs[0].videos_json_path.is_some());
    assert!(meta_jobs[0].videos_csv_path.is_some());
    assert!(meta_jobs[0].report_path.is_none());
}

#[tokio::test]
async fn regressions_empty_playlist_nested_tabs_args_hardening_and_dashed_frontmatter_resume() {
    // 1. Empty channel/playlist JSON must NOT fabricate a fake video from the channel/playlist ID
    let empty_playlist_json = r#"{
        "_type": "playlist",
        "id": "UC_empty_channel",
        "channel": "Empty Channel",
        "entries": []
    }"#;
    let (ch, vids) = parse_list_videos_json(empty_playlist_json).expect("parse empty playlist");
    assert_eq!(ch, "Empty Channel");
    assert!(vids.is_empty());

    let empty_dir = tempdir().expect("empty_dir");
    let empty_adapter = Arc::new(MockAdapter {
        list_fn: Arc::new(|_, _| Ok(("Empty Channel".into(), Vec::new()))),
        meta_fn: Arc::new(|_, _| panic!("must not fetch metadata for empty channel")),
        sub_fn: Arc::new(|_, _, _, _, _, _| panic!("must not download for empty channel")),
    });
    let empty_err = TranscriptService::new(empty_adapter)
        .with_sleeper(instant_sleeper())
        .process(
            &make_request(empty_dir.path()),
            &TranscriptServiceHooks::default(),
        )
        .await
        .expect_err("empty channel must return Validation error");
    assert_eq!(empty_err.code(), "VALIDATION_ERROR");

    // 2. Nested playlist tabs (e.g. /c/Channel root JSON) flatten into real video rows
    let nested_tabs_json = r#"{
        "_type": "playlist",
        "id": "UC_nested",
        "channel": "Nested Channel",
        "entries": [
            {
                "_type": "playlist",
                "id": "UC_nested_videos",
                "title": "Nested Channel - Videos",
                "entries": [
                    {"id": "v1", "title": "First", "url": "v1"}
                ]
            },
            {
                "_type": "playlist",
                "id": "UC_nested_shorts",
                "title": "Nested Channel - Shorts",
                "entries": [
                    {"id": "v2", "title": "Second", "url": "https://www.youtube.com/shorts/v2"}
                ]
            }
        ]
    }"#;
    let (n_ch, n_vids) = parse_list_videos_json(nested_tabs_json).expect("parse nested");
    assert_eq!(n_ch, "Nested Channel");
    assert_eq!(n_vids.len(), 2);
    assert_eq!(n_vids[0].id, "v1");
    assert_eq!(n_vids[1].id, "v2");

    // 3. Subtitle download arg hardening: escapes `%` in out_dir, rejects leading `-` or `,` in lang
    let pct_dir = PathBuf::from(r"C:\Users\100%real\tmp");
    let sub_args = build_transcript_download_subtitle_args(
        "https://example.com/watch?v=v1",
        "en-US",
        SubtitleType::Manual,
        &pct_dir,
        &CookieSource::None,
        &YtDlpRuntimePaths::default(),
    )
    .expect("args with % dir");
    let out_pos = sub_args.iter().position(|a| a == "-o").expect("-o flag");
    assert!(sub_args[out_pos + 1].contains("100%%real"));
    assert!(sub_args[out_pos + 1].ends_with("%(id)s"));

    assert_eq!(
        build_transcript_download_subtitle_args(
            "https://example.com/watch?v=v1",
            "-en",
            SubtitleType::Manual,
            &pct_dir,
            &CookieSource::None,
            &YtDlpRuntimePaths::default(),
        )
        .unwrap_err()
        .code(),
        "VALIDATION_ERROR"
    );
    assert_eq!(
        build_transcript_download_subtitle_args(
            "https://example.com/watch?v=v1",
            "en,tr",
            SubtitleType::Manual,
            &pct_dir,
            &CookieSource::None,
            &YtDlpRuntimePaths::default(),
        )
        .unwrap_err()
        .code(),
        "VALIDATION_ERROR"
    );

    // 4. validate_transcript_request trims url and output_dir
    let mut padded = make_request(empty_dir.path());
    padded.url = "  https://www.youtube.com/@padded  ".into();
    padded.output_dir = format!("  {}  ", empty_dir.path().display());
    let validated = validate_transcript_request(&padded).expect("validate padded");
    assert_eq!(validated.url, "https://www.youtube.com/@padded");
    assert_eq!(validated.output_dir, empty_dir.path().to_string_lossy());

    // 5. Resume by video_id still works when video title contains `---`
    let dash_dir = tempdir().expect("dash_dir");
    let dash_base = dash_dir.path().join("dash-channel");
    write_existing_pair(
        &dash_base,
        "Dash Channel",
        "001_part-1-rust",
        "dash1",
        "Part 1 --- Rust",
        true,
        true,
    );
    let dash_adapter = Arc::new(MockAdapter {
        list_fn: Arc::new(|_, _| {
            Ok((
                "Dash Channel".into(),
                vec![sample_video("dash1", "Renamed Title", Some("20260606"))],
            ))
        }),
        meta_fn: Arc::new(|_, _| panic!("existing dashed-title video must skip by video_id")),
        sub_fn: Arc::new(|_, _, _, _, _, _| panic!("must not download")),
    });
    let dash_rep = TranscriptService::new(dash_adapter)
        .with_sleeper(instant_sleeper())
        .process(
            &make_request(dash_dir.path()),
            &TranscriptServiceHooks::default(),
        )
        .await
        .expect("skip dashed");
    assert_eq!(dash_rep.processed_count, Some(0));
    assert_eq!(dash_rep.existing_count, Some(1));
}

#[tokio::test]
async fn transcript_queue_concurrency_stress_template_url_precedence_and_panic_recovery() {
    let dir = tempdir().expect("tempdir");
    let db = Database::open(&dir.path().join("stress.db")).expect("open db");
    let settings = Arc::new(RwLock::new(AppSettings {
        transcript_output_path: dir.path().join("out").to_string_lossy().into_owned(),
        transcript_delay: 0.0,
        ..Default::default()
    }));
    let os_sink: Arc<RwLock<Arc<dyn OsIntegrationSink>>> =
        Arc::new(RwLock::new(Arc::new(crate::tray::NoopOsSink)));

    // 1. Batch add_items with cloned template `request` prefers each `add_req.url`
    let template_req = TranscriptRequest {
        url: "https://www.youtube.com/@form-url".into(),
        output_dir: dir.path().join("out").to_string_lossy().into_owned(),
        timestamps: true,
        delay: 0.0,
        ..Default::default()
    };

    struct StressAdapter;

    #[async_trait]
    impl TranscriptYtDlpAdapter for StressAdapter {
        async fn list_videos(
            &self,
            url: &str,
            _cookie_source: &CookieSource,
            cancel: Option<CancellationToken>,
        ) -> AppResult<(String, Vec<RawVideoEntry>)> {
            if url.contains("panicme") {
                panic!("simulated adapter panic");
            }
            if let Some(tok) = cancel {
                tokio::select! {
                    biased;
                    () = tok.cancelled() => return Err(AppError::Cancelled),
                    () = tokio::time::sleep(Duration::from_millis(15)) => {}
                }
            }
            let tag = url.rsplit('@').next().unwrap_or("ch");
            Ok((
                format!("Stress {tag}"),
                vec![sample_video(&format!("v_{tag}"), "Ep", Some("20260703"))],
            ))
        }

        async fn fetch_metadata(
            &self,
            video_url: &str,
            _cookie_source: &CookieSource,
            cancel: Option<CancellationToken>,
        ) -> AppResult<VideoSubtitleMetadata> {
            if let Some(tok) = cancel
                && tok.is_cancelled()
            {
                return Err(AppError::Cancelled);
            }
            let vid = video_url.rsplit('=').next().unwrap_or("v").to_string();
            Ok(VideoSubtitleMetadata {
                id: vid,
                title: Some("Ep".into()),
                channel: None,
                uploader: None,
                upload_date: Some("20260703".into()),
                subtitles: vec!["en".into()],
                automatic_captions: Vec::new(),
                ..Default::default()
            })
        }

        async fn download_subtitle(
            &self,
            _video_url: &str,
            video_id: &str,
            lang: &str,
            _sub_type: SubtitleType,
            out_dir: &Path,
            _cookie_source: &CookieSource,
            _cancel: Option<CancellationToken>,
        ) -> AppResult<Option<PathBuf>> {
            let p = out_dir.join(format!("{video_id}.{lang}.vtt"));
            fs::write(&p, "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nStress ok\n")?;
            Ok(Some(p))
        }
    }

    let tq = TranscriptQueueManager::with_adapter_factory(
        db.clone(),
        Arc::clone(&settings),
        Arc::clone(&os_sink),
        Arc::new(|| Ok(Arc::new(StressAdapter))),
        instant_sleeper(),
        Arc::new(crate::speech::SpeechManager::new(
            dir.path(),
            settings.clone(),
        )),
        Arc::new(crate::power::SleepInhibitor::new(false).unwrap()),
    );

    let batch = tq
        .add_items(vec![
            TranscriptQueueAddRequest {
                url: "https://www.youtube.com/@alpha".into(),
                request: Some(template_req.clone()),
            },
            TranscriptQueueAddRequest {
                url: "https://www.youtube.com/@beta".into(),
                request: Some(template_req.clone()),
            },
        ])
        .expect("batch add");
    assert_eq!(batch[0].url, "https://www.youtube.com/@alpha");
    assert_eq!(batch[0].request.url, "https://www.youtube.com/@alpha");
    assert!(batch[0].request.timestamps);
    assert_eq!(batch[1].url, "https://www.youtube.com/@beta");
    assert_eq!(batch[1].request.url, "https://www.youtube.com/@beta");

    // 2. Run to completion, then verify cancelling a Done item returns false and retrying works
    tq.start().await.expect("start batch");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while tq.is_running() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(!tq.is_running());
    assert!(!tq.cancel_item(&batch[0].id).expect("cancel done"));

    let retried = tq.retry_item(&batch[0].id).expect("retry done item");
    assert_eq!(retried.status, TranscriptQueueStatus::Queued);
    tq.start().await.expect("restart retried");
    let deadline2 = tokio::time::Instant::now() + Duration::from_secs(20);
    while tq.is_running() && tokio::time::Instant::now() < deadline2 {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        tq.list_items()
            .expect("list")
            .iter()
            .find(|i| i.id == batch[0].id)
            .unwrap()
            .status,
        TranscriptQueueStatus::Done
    );

    // 3. Interleaved concurrency stress: add / remove / cancel / clear / stop concurrently
    tq.clear(false).await.expect("clear before stress");
    for round in 0..8 {
        let items = tq
            .add_items(vec![
                TranscriptQueueAddRequest {
                    url: format!("https://www.youtube.com/@s{round}a"),
                    request: None,
                },
                TranscriptQueueAddRequest {
                    url: format!("https://www.youtube.com/@s{round}b"),
                    request: None,
                },
                TranscriptQueueAddRequest {
                    url: format!("https://www.youtube.com/@s{round}c"),
                    request: None,
                },
            ])
            .expect("add 3");

        tq.start().await.expect("start stress");
        let _ = tq.cancel_item(&items[1].id);
        let _ = tq.remove_item(&items[0].id).await;
        if round % 2 == 0 {
            let _ = tq.clear(false).await;
        } else {
            let _ = tq.stop().await;
            let _ = tq.clear(false).await;
        }
        let d = tokio::time::Instant::now() + Duration::from_secs(3);
        while tq.is_running() && tokio::time::Instant::now() < d {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!tq.is_running());
        assert!(tq.list_items().expect("empty after clear").is_empty());
    }

    // 4. Panic guard recovery: a panicking adapter never wedges the queue or leaves status='running'
    let panic_item = tq
        .add_item(TranscriptQueueAddRequest {
            url: "https://www.youtube.com/@panicme".into(),
            request: None,
        })
        .expect("add panic item");
    tq.start().await.expect("start panic item");
    let deadline3 = tokio::time::Instant::now() + Duration::from_secs(3);
    while tq.is_running() && tokio::time::Instant::now() < deadline3 {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(!tq.is_running(), "panic guard must clear running state");
    let after_panic = tq.list_items().expect("list after panic");
    let row = after_panic
        .iter()
        .find(|i| i.id == panic_item.id)
        .expect("panic row");
    assert_eq!(row.status, TranscriptQueueStatus::Error);
    assert!(row.error_msg.is_some());
}

#[tokio::test]
#[ignore = "requires live internet access to YouTube"]
async fn live_ytdlp_smoke_transcript_archiving_on_jawed_channel() {
    use crate::tools::ToolSearchConfig;

    let dir = tempdir().expect("tempdir");
    let config = ToolSearchConfig::from_runtime(dir.path().join("bin"), Default::default());
    let runtime = ResolvedYtDlpRuntime::discover(&config).expect("discover yt-dlp runtime");

    let service = TranscriptService::from_runtime(runtime);
    let mut req = make_request(dir.path());
    req.url = "https://www.youtube.com/@jawed".to_string();
    req.languages = vec!["en".into()];
    req.timestamps = true;
    req.max_videos = Some(1);

    let report = service
        .process(&req, &TranscriptServiceHooks::default())
        .await
        .expect("live transcript archiving");

    assert_eq!(report.processed_count, Some(1));
    let processed = report.processed.as_ref().expect("processed");
    assert_eq!(processed[0].video_id, "jNQXAC9IVRw");
    assert_eq!(processed[0].subtitle_lang, "en");

    let listed = list_transcript_files(dir.path()).expect("list live files");
    assert_eq!(listed.len(), 2);
    let txt_file = listed.iter().find(|f| f.format == "txt").expect("txt");
    let prev = read_transcript_preview(
        Path::new(&txt_file.path),
        Some(dir.path()),
        Some("elephants"),
        false,
        None,
    )
    .expect("preview live txt");
    assert!(prev.total_matches >= 1);
    assert_eq!(prev.file.video_id.as_deref(), Some("jNQXAC9IVRw"));
    assert!(prev.file.timestamps);
}
