use super::*;
use crate::power::SleepInhibitor;
use crate::studio::{
    StudioEvent, StudioJobKind, StudioJobResult, StudioManager, SubtitleCreateRequest,
};

struct Studio {
    manager: StudioManager,
    speech: Arc<SpeechManager>,
    probe: PathBuf,
    ffmpeg: PathBuf,
    cli: PathBuf,
    request: SubtitleCreateRequest,
    dir: TempDir,
}

impl Studio {
    fn new() -> Self {
        let Fixture {
            m,
            ffmpeg,
            cli,
            _dir: dir,
            ..
        } = Fixture::new();
        let speech = Arc::new(m);
        let input = dir.path().join("Çağrı 日本語.wav");
        fs::write(&input, "audio").unwrap();
        let streams = dir.path().join("probe.json");
        fs::write(
            &streams,
            r#"{"format":{"duration":"2"},"streams":[{"codec_type":"audio"}]}"#,
        )
        .unwrap();
        Self {
            manager: StudioManager::new(
                dir.path().into(),
                speech.clone(),
                Arc::new(SleepInhibitor::new(true).unwrap()),
            ),
            speech,
            probe: media_stub(dir.path(), "studio_probe", &[&streams]),
            ffmpeg,
            cli,
            request: SubtitleCreateRequest {
                input_path: input.display().to_string(),
                job_id: Some("captions".into()),
                language: Some("tr-TR".into()),
            },
            dir,
        }
    }

    async fn run(&self, emit: impl FnMut(StudioEvent) + Send) -> AppResult<StudioJobResult> {
        self.manager
            .create_media_subtitles(&self.probe, &self.ffmpeg, self.request.clone(), emit)
            .await
    }

    fn assert_unpublished(&self) {
        assert_clean(&self.speech);
        assert!(!self.manager.has_active_work());
        assert!(
            !fs::read_dir(self.dir.path())
                .unwrap()
                .flatten()
                .any(|e| e.path().extension().is_some_and(|ext| ext == "srt"))
        );
    }
}

#[tokio::test]
async fn publishes_bom_free_srt_beside_audio_without_overwriting() {
    let s = Studio::new();
    fs::write(s.cli.with_extension("inputs"), "bom").unwrap();
    let existing = s.dir.path().join("Çağrı 日本語.tr.srt");
    fs::write(&existing, "original").unwrap();
    let mut stages = vec![];
    let result = s
        .run(|event| {
            if let StudioEvent::Progress { stage, percent, .. } = event {
                stages.push((stage, percent));
            }
        })
        .await
        .unwrap();
    assert!(stages.iter().all(|(stage, _)| stage == "subtitle_create"));
    assert_eq!(
        stages.iter().map(|(_, p)| *p).collect::<Vec<_>>(),
        [0., 10., 24., 80., 99., 100.]
    );
    assert_eq!(result.kind, StudioJobKind::SubtitleCreate);
    assert_eq!(result.detected_language.as_deref(), Some("tr"));
    assert_eq!(result.outputs.len(), 1);
    let file = &result.outputs[0];
    assert_eq!(
        Path::new(&file.path),
        dunce::canonicalize(s.dir.path())
            .unwrap()
            .join("Çağrı 日本語.tr (2).srt")
    );
    let text = fs::read_to_string(&file.path).unwrap();
    assert!(text.starts_with("1\n") && text.contains("Çığ"));
    assert_eq!(result.total_output_bytes, text.len() as u64);
    assert_eq!(fs::read_to_string(existing).unwrap(), "original");
    assert!(
        fs::read_to_string(s.cli.with_extension("args"))
            .unwrap()
            .contains("-l\ntr\n")
    );
    assert_clean(&s.speech);
}

#[tokio::test]
async fn rejects_missing_runtime_or_model_before_probe() {
    let s = Studio::new();
    fs::remove_file(&s.probe).unwrap();
    fs::remove_file(s.speech.system.as_ref().unwrap().join(RUNTIME[0])).unwrap();
    assert!(
        s.run(|_| {})
            .await
            .unwrap_err()
            .to_string()
            .contains("Microsoft Visual C++")
    );
    s.speech.remove(SpeechModel::Small).unwrap();
    assert!(matches!(
        s.run(|_| {}).await,
        Err(AppError::SpeechNotInstalled)
    ));
    s.assert_unpublished();
}

#[tokio::test]
async fn silent_or_video_only_inputs_leave_no_subtitle() {
    let s = Studio::new();
    fs::write(s.cli.with_extension("inputs"), "empty").unwrap();
    assert!(
        matches!(s.run(|_| {}).await, Err(AppError::Validation(m)) if m == "No speech was detected")
    );
    s.assert_unpublished();
    fs::write(
        s.dir.path().join("probe.json"),
        r#"{"format":{"duration":"2"},"streams":[{"codec_type":"video"}]}"#,
    )
    .unwrap();
    fs::remove_file(s.ffmpeg.with_extension("args")).unwrap();
    assert!(
        s.run(|_| {})
            .await
            .unwrap_err()
            .to_string()
            .contains("audio stream")
    );
    assert!(!s.ffmpeg.with_extension("args").exists());
    s.assert_unpublished();
}

#[tokio::test]
async fn cancellation_reaps_conversion_and_recognition_and_rejects_duplicate_job() {
    for converting in [true, false] {
        let s = Studio::new();
        let exe = if converting { &s.ffmpeg } else { &s.cli };
        fs::write(exe.with_extension("inputs"), "sleep").unwrap();
        let cancel = async {
            let pid = loop {
                if let Ok(pid) = fs::read_to_string(exe.with_extension("pid")) {
                    break pid.parse::<u32>().unwrap();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            assert!(is_process_alive(pid));
            assert!(
                matches!(s.run(|_| {}).await, Err(AppError::Validation(m)) if m.contains("already active"))
            );
            // A distinct job may wait for the shared engine and cancel independently.
            let mut other = s.request.clone();
            other.job_id = Some("other".into());
            let waiting = s
                .manager
                .create_media_subtitles(&s.probe, &s.ffmpeg, other, |event| {
                    if let StudioEvent::Progress { stage, percent, .. } = event {
                        assert_eq!((stage.as_str(), percent), ("subtitle_wait", 0.));
                        assert!(s.manager.cancel_job("other").unwrap());
                    }
                })
                .await;
            assert!(matches!(waiting, Err(AppError::Cancelled)));
            assert!(is_process_alive(pid));
            assert!(s.manager.cancel_job("captions").unwrap());
            pid
        };
        let mut events = vec![];
        let (result, pid) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(s.run(|e| events.push(e)), cancel)
        })
        .await
        .unwrap();
        assert!(matches!(result, Err(AppError::Cancelled)));
        assert!(matches!(events.last(), Some(StudioEvent::Cancelled { .. })));
        assert!(!is_process_alive(pid));
        s.assert_unpublished();
    }
}

#[test]
fn ipc_router_creates_subtitles_with_auto_detection() {
    use crate::{AppState, commands, tools::ToolKind};
    let s = Studio::new();
    let mut state = AppState::initialize(s.dir.path().join("data"), None).unwrap();
    let mut settings = state.get_settings().unwrap();
    for (kind, path) in [(ToolKind::Ffprobe, &s.probe), (ToolKind::Ffmpeg, &s.ffmpeg)] {
        settings
            .custom_tool_paths
            .insert(kind, path.display().to_string());
    }
    state.save_settings(settings).unwrap();
    state.studio = Arc::new(s.manager);
    let app = tauri::test::mock_builder()
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            commands::studio::run_studio_create_subtitles
        ])
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let result: serde_json::Value = tauri::test::get_ipc_response(
        &webview,
        tauri::webview::InvokeRequest {
            cmd: "run_studio_create_subtitles".into(),
            callback: tauri::ipc::CallbackFn(0),
            error: tauri::ipc::CallbackFn(1),
            url: "http://tauri.localhost".parse().unwrap(),
            body: serde_json::json!({
                "request": {"job_id":"ipc", "input_path":s.request.input_path},
                "onEvent": "__CHANNEL__:42"
            })
            .into(),
            headers: Default::default(),
            invoke_key: tauri::test::INVOKE_KEY.to_string(),
        },
    )
    .unwrap()
    .deserialize()
    .unwrap();
    assert_eq!(result["kind"], "subtitle_create");
    assert_eq!(result["job_id"], "ipc");
    assert_eq!(result["detected_language"], "tr");
    assert_eq!(result["outputs"][0]["file_name"], "Çağrı 日本語.tr.srt");
    assert!(
        fs::read_to_string(s.cli.with_extension("args"))
            .unwrap()
            .contains("-l\nauto\n")
    );
}
