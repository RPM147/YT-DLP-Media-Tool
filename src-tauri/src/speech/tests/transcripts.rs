use super::*;
use crate::transcripts::*;
use crate::ytdlp::{ResolvedYtDlpRuntime, args::YtDlpRuntimePaths, models::CookieSource};
use std::sync::Mutex;

fn video_job(f: &Fixture, ids: &[&str]) -> (ResolvedYtDlpRuntime, TranscriptRequest) {
    let root = f._dir.path();
    let list = root.join("list.json");
    let entries: Vec<_> = ids
        .iter()
        .map(|id| serde_json::json!({"id":id,"title":id}))
        .collect();
    fs::write(
        &list,
        serde_json::json!({"channel":"Deneme","entries":entries}).to_string(),
    )
    .unwrap();
    let runtime = ResolvedYtDlpRuntime {
        ytdlp_path: media_stub(root, "speech_video", &[&list]),
        paths: YtDlpRuntimePaths {
            ffmpeg_location: Some(f.ffmpeg.clone()),
            ..Default::default()
        },
    };
    let request = TranscriptRequest {
        url: "https://www.youtube.com/@demo/videos".into(),
        output_dir: root.join("Çağrı İğdır").to_string_lossy().into_owned(),
        output_format: TranscriptOutputFormat::Both,
        timestamps: true,
        speech_fallback: true,
        manual_only: true,
        retries: 2,
        delay: 0.0,
        retry_delay: 0.0,
        ..Default::default()
    };
    (runtime, request)
}

#[tokio::test]
async fn speech_triggers_share_the_writer_search_and_resume() {
    let f = Fixture::new();
    let (runtime, req) = video_job(&f, &["none", "missing", "failed", "empty", "normal"]);
    let exe = runtime.ytdlp_path.clone();
    let speech = Arc::new(f.m);
    let service = TranscriptService::from_runtime(runtime).with_speech(speech.clone());
    let events = Arc::new(Mutex::new(Vec::new()));
    let log = events.clone();
    let hooks = TranscriptServiceHooks {
        on_progress: Some(Arc::new(move |p| {
            log.lock().unwrap().push((p.action, p.message))
        })),
        ..Default::default()
    };
    let report = service.process(&req, &hooks).await.unwrap();
    assert_eq!(report.processed_count, Some(5), "{report:?}");
    let root = Path::new(&report.output_path);
    for item in report.processed.unwrap() {
        let md = fs::read_to_string(root.join(item.md_file.unwrap())).unwrap();
        let txt = fs::read_to_string(root.join(item.txt_file.unwrap())).unwrap();
        if item.video_id == "normal" {
            assert_eq!(item.subtitle_type, SubtitleType::Manual);
            assert_eq!(txt, "[00:00:01] Hello\n");
            assert_eq!(
                md,
                concat!(
                    "---\ntitle: \"normal\"\nurl: \"https://www.youtube.com/watch?v=normal\"\n",
                    "upload_date: \"\"\nchannel: \"Deneme\"\nvideo_id: \"normal\"\n",
                    "timestamps: true\n---\n\n# normal\n\n[00:00:01] Hello\n"
                )
            );
        } else {
            assert_eq!(item.subtitle_type, SubtitleType::Speech);
            assert_eq!(item.subtitle_lang, "tr");
            assert!(md.contains("\nsource: speech\n"));
            assert_eq!(txt, "[00:00:00] Çığ\n");
        }
    }
    assert_eq!(
        search_transcripts_in_dir(root, "Çığ", false, Some("md"), None)
            .unwrap()
            .total_matches,
        4
    );
    assert_eq!(
        fs::read_to_string(exe.with_extension("attempts"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    assert!(
        fs::read_to_string(f.cli.with_extension("args"))
            .unwrap()
            .contains("-l\nde\n")
    );
    assert_clean(&speech);
    let pct: Vec<_> = events
        .lock()
        .unwrap()
        .iter()
        .filter(|(a, _)| a == "speech")
        .map(|(_, v)| v.clone())
        .collect();
    assert_eq!(pct, ["0%", "10%", "24%", "80%", "99%", "100%"].repeat(4));
    fs::remove_file(exe.with_extension("audio")).unwrap();
    assert_eq!(
        service.process(&req, &hooks).await.unwrap().existing_count,
        Some(5)
    );
    assert!(!exe.with_extension("audio").exists());
}

#[tokio::test]
async fn preflight_is_lazy_per_video_and_never_downloads_when_unavailable() {
    for failure in ["model", "runtime", "ffmpeg"] {
        let mut f = Fixture::new();
        let (mut runtime, req) = video_job(&f, &["none", "live", "soon", "long", "normal"]);
        let marker = runtime.ytdlp_path.with_extension("audio");
        let expected = match failure {
            "model" => {
                fs::remove_file(&f.cli).unwrap();
                "not installed"
            }
            "runtime" => {
                f.m.system = None;
                "Microsoft"
            }
            _ => {
                runtime.paths.ffmpeg_location = None;
                "FFmpeg"
            }
        };
        let service = TranscriptService::from_runtime(runtime).with_speech(Arc::new(f.m));
        let report = service.process(&req, &Default::default()).await.unwrap();
        assert_eq!(report.processed_count, Some(1));
        assert_eq!(report.error_count, Some(2));
        let skipped = report.skipped.unwrap();
        assert!(skipped[0].error.as_ref().unwrap().contains(expected));
        assert!(
            skipped[1..3]
                .iter()
                .all(|s| s.reason.starts_with("no_manual"))
        );
        assert!(skipped[3].error.as_ref().unwrap().contains("12 hours"));
        assert!(!marker.exists());
    }
}

#[tokio::test]
async fn old_requests_and_locked_cookies_never_start_speech() {
    let f = Fixture::new();
    let (runtime, req) = video_job(&f, &["none", "missing", "failed", "empty", "normal"]);
    let marker = runtime.ytdlp_path.with_extension("audio");
    let mut json = serde_json::to_value(&req).unwrap();
    json.as_object_mut().unwrap().remove("speech_fallback");
    let old: TranscriptRequest = serde_json::from_value(json).unwrap();
    assert!(!old.speech_fallback);
    let service = TranscriptService::from_runtime(runtime).with_speech(Arc::new(f.m));
    let hooks = TranscriptServiceHooks::default();
    let report = service.process(&old, &hooks).await.unwrap();
    let skipped = report.skipped.unwrap();
    assert_eq!(
        skipped
            .iter()
            .map(|s| s.reason.as_str())
            .collect::<Vec<_>>(),
        [
            "no_manual_english_subtitles",
            "subtitle_download_failed",
            "error",
            "empty_transcript"
        ]
    );
    for dry_run in [true, false] {
        service
            .process(
                &TranscriptRequest {
                    dry_run,
                    metadata_only: !dry_run,
                    ..req.clone()
                },
                &hooks,
            )
            .await
            .unwrap();
    }
    fs::write(
        f._dir.path().join("list.json"),
        r#"{"entries":[{"id":"locked"}]}"#,
    )
    .unwrap();
    let locked = TranscriptRequest {
        cookie_source: CookieSource::Browser {
            browser: "chrome".into(),
            profile: None,
        },
        ..req
    };
    assert!(matches!(
        service.process(&locked, &hooks).await,
        Err(AppError::CookieDbLocked { .. })
    ));
    assert!(!marker.exists());
}

fn queue(runtime: ResolvedYtDlpRuntime, speech: Arc<SpeechManager>) -> Arc<TranscriptQueueManager> {
    TranscriptQueueManager::with_adapter_factory(
        crate::storage::db::Database::open_in_memory().unwrap(),
        speech.settings.clone(),
        Arc::new(RwLock::new(Arc::new(crate::tray::NoopOsSink))),
        Arc::new(move || Ok(Arc::new(CliYtDlpTranscriptAdapter::new(runtime.clone())))),
        service::default_sleeper(),
        speech,
        Arc::new(crate::power::SleepInhibitor::new(false).unwrap()),
    )
}

async fn wait_idle(queue: &TranscriptQueueManager) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while queue.has_active_work() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn silence_and_removed_cues_finish_single_and_queued_items() {
    let f = Fixture::new();
    let (runtime, mut req) = video_job(&f, &["none"]);
    let speech = Arc::new(f.m);
    let queue = queue(runtime, speech.clone());
    for action in ["empty", "cue"] {
        fs::write(f.cli.with_extension("inputs"), action).unwrap();
        let report = queue.run_single(req.clone(), None).await.unwrap();
        assert_eq!(report.skipped.unwrap()[0].reason, "no_speech");
        assert_eq!(report.error_count, Some(0));
    }
    queue
        .add_item(TranscriptQueueAddRequest {
            url: req.url.clone(),
            request: Some(req.clone()),
        })
        .unwrap();
    queue.start().await.unwrap();
    wait_idle(&queue).await;
    assert_eq!(queue.summary().unwrap().done, 1);
    req.keep_cues = true;
    assert_eq!(
        queue.run_single(req, None).await.unwrap().processed_count,
        Some(1)
    );
    assert_clean(&speech);
}

#[tokio::test]
async fn speech_queue_cancellation_reaps_download_conversion_and_recognition() {
    for step in ["download", "convert", "recognize"] {
        let f = Fixture::new();
        let (runtime, req) = video_job(&f, &["none"]);
        let video = &runtime.ytdlp_path;
        let exe = match step {
            "download" => video,
            "convert" => &f.ffmpeg,
            _ => &f.cli,
        };
        let inputs = exe.with_extension("inputs");
        fs::write(
            &inputs,
            format!("{}\nsleep", fs::read_to_string(&inputs).unwrap()).trim_start(),
        )
        .unwrap();
        let pid_file = exe.with_extension("pid");
        let audio = video.with_extension("audio");
        let speech = Arc::new(f.m);
        let queue = queue(runtime, speech.clone());
        let item = queue
            .add_item(TranscriptQueueAddRequest {
                url: req.url.clone(),
                request: Some(req),
            })
            .unwrap();
        queue.start().await.unwrap();
        let pid = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(s) = fs::read_to_string(&pid_file) {
                    break s.parse().unwrap();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let path = PathBuf::from(fs::read_to_string(audio).unwrap());
        assert_eq!(path.exists(), step != "recognize");
        match step {
            "download" => {
                queue.stop().await.unwrap();
            }
            "convert" => assert!(queue.cancel_item(&item.id).unwrap()),
            _ => {
                speech.shutdown();
                queue.cancel_all_nonblocking();
            }
        }
        wait_idle(&queue).await;
        assert!(!is_process_alive(pid));
        assert!(!path.parent().unwrap().exists());
        assert_clean(&speech);
    }
}

#[tokio::test]
async fn waiting_for_another_recognition_is_visible_and_cancellable() {
    let f = Fixture::new();
    let (runtime, req) = video_job(&f, &["none"]);
    let marker = runtime.ytdlp_path.with_extension("audio");
    let speech = Arc::new(f.m);
    let _guard = speech.recognition.lock().await;
    let service = TranscriptService::from_runtime(runtime).with_speech(speech.clone());
    let cancel = CancellationToken::new();
    let hooks = TranscriptServiceHooks {
        cancel: cancel.clone(),
        on_progress: Some(Arc::new(move |p| {
            if p.action == "speech_wait" {
                cancel.cancel();
            }
        })),
        ..Default::default()
    };
    let result = tokio::time::timeout(Duration::from_secs(10), service.process(&req, &hooks))
        .await
        .unwrap();
    assert!(matches!(result, Err(AppError::Cancelled)));
    let audio = PathBuf::from(fs::read_to_string(marker).unwrap());
    assert!(!audio.parent().unwrap().exists());
    assert!(!f.ffmpeg.with_extension("args").exists());
    assert_clean(&speech);
}
