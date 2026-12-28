use super::*;
use crate::process::fixtures::media_stub;
use crate::process::job_object::is_process_alive;
use std::{fs, time::Duration};
use tempfile::tempdir;

#[test]
fn probe_streams_chapters_and_wire_shapes() {
    let info = parse_ffprobe_json(
        r#"{
        "format":{"duration":"60.25","bit_rate":"4500000"},
        "streams":[
            {"codec_type":"video","codec_name":"mjpeg","disposition":{"attached_pic":1}},
            {"codec_type":"video","codec_name":"h264","width":1920,"height":1080,"duration":"59"},
            {"codec_type":"audio","codec_name":"aac","bit_rate":128000}
        ],
        "chapters":[
            {"start_time":"11.5","end_time":60,"tags":{"title":" End\ncredits "}},
            {"start_time":0,"end_time":"11.5"},
            {"start_time":-1,"end_time":12},{"start_time":1,"end_time":"NaN"},
            {"start_time":2,"end_time":1},{"start_time":1,"end_time":"inf"}
        ]
    }"#,
        Path::new("Clip.MKV"),
        42,
    )
    .unwrap();
    assert_eq!(info.file_name, "Clip.MKV");
    assert_eq!(info.extension, "mkv");
    assert_eq!(
        (info.size_bytes, info.duration_seconds, info.bit_rate),
        (42, 60.25, Some(4500000))
    );
    assert!(info.has_video && info.has_audio);
    assert_eq!((info.width, info.height), (Some(1920), Some(1080)));
    assert_eq!(info.video_codec.as_deref(), Some("h264"));
    assert_eq!(info.audio_codec.as_deref(), Some("aac"));
    assert_eq!(info.audio_bitrate, Some(128000));
    assert_eq!(info.chapters.len(), 2);
    assert_eq!(info.chapters[0].title, "Chapter 2");
    assert_eq!(info.chapters[1].title, "End credits");
    assert_eq!(info.chapters[1].start_time, 11.5);

    let audio = parse_ffprobe_json(
        r#"{"format":{"duration":"N/A"},"streams":[
        {"codec_type":"video","disposition":{"attached_pic":1},"duration":"1"},
        {"codec_type":"audio","duration":"65.3"}
    ]}"#,
        Path::new("a.mp3"),
        7,
    )
    .unwrap();
    assert!(audio.has_audio && !audio.has_video && audio.chapters.is_empty());
    assert_eq!(audio.duration_seconds, 65.3);
    assert!(
        serde_json::to_value(audio)
            .unwrap()
            .get("video_codec")
            .is_none()
    );
    let audio = parse_ffprobe_json(
        r#"{"streams":[{"codec_type":"audio","duration":5}]}"#,
        Path::new("a.ogg"),
        0,
    )
    .unwrap();
    assert!(audio.has_audio && !audio.has_video);
    assert_eq!(audio.duration_seconds, 5.);
    let mkv_tags = parse_ffprobe_json(
        r#"{
        "format":{"duration":"N/A"},
        "streams":[
            {"codec_type":"video","codec_name":"vp9","tags":{"DURATION":"00:01:30.250000000"}},
            {"codec_type":"audio","codec_name":"opus","tags":{"duration":"00:01:30.500000000"}}
        ],
        "chapters":[
            {"start_time":"0","end_time":"30","tags":{"TITLE":"Upper Chapter"}}
        ]
    }"#,
        Path::new("stream.mkv"),
        128,
    )
    .unwrap();
    assert_eq!(mkv_tags.duration_seconds, 90.5);
    assert_eq!(mkv_tags.chapters[0].title, "Upper Chapter");
    assert!(parse_ffprobe_json("bad", Path::new("a"), 1).is_err());
    let req: CompressTargetRequest =
        serde_json::from_str(r#"{"input_path":"clip","target_mb":10}"#).unwrap();
    assert_eq!(req.encoder, "software");
    let wire = serde_json::to_value(StudioEvent::Started {
        job_id: "a".into(),
        kind: StudioJobKind::ChapterSplit,
        total_count: 2,
    })
    .unwrap();
    assert_eq!(
        wire,
        serde_json::json!({"event":"started","kind":"chapter_split","job_id":"a","total_count":2})
    );
}

#[test]
fn encoders_require_exact_video_tokens() {
    let encoders = parse_ffmpeg_encoders(
        "A.... h264_amf\nV.... h264_nvenc_extra\n V... h264_qsv Intel\n V... h264_qsv\n",
    );
    assert_eq!(encoders.len(), 2);
    assert_eq!(encoders[0].codec, "libx264");
    assert!(encoders[0].two_pass && !encoders[0].is_hardware);
    assert_eq!(encoders[1].id, "qsv");
    assert!(!encoders[1].two_pass && encoders[1].is_hardware);
    assert_eq!(parse_ffmpeg_encoders("")[0].id, "software");
}

#[test]
fn windows_names_are_bounded_and_cannot_escape() {
    for name in ["CON", "nul", "COM1", "LPT9.txt", "pRn", "aux.mp4"] {
        assert_eq!(sanitize_windows_filename(name, "x", 40), format!("_{name}"));
    }
    assert_eq!(
        sanitize_windows_filename("   Merhaba    dünya. . ", "x", 40),
        "Merhaba dünya"
    );
    assert_eq!(sanitize_windows_filename("İçerik", "x", 3), "İçe");
    assert_eq!(sanitize_windows_filename("... ", "Dosya", 30), "Dosya");
    assert_eq!(sanitize_windows_filename("CONCERT", "x", 3), "_CO");
    assert_eq!(
        sanitize_windows_filename("a<>:\"/\\|?*\nb", "x", 40),
        "a__________b"
    );
}

#[test]
fn paths_and_publication_reject_traversal_ads_and_collisions() {
    let tmp = tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let input = root.join("a.MP4");
    fs::write(&input, "original").unwrap();
    assert_eq!(
        validate_media_input_path(input.to_str().unwrap()).unwrap(),
        input
    );
    let exe = root.join("a.exe");
    fs::write(&exe, "dummy").unwrap();
    assert!(validate_media_input_path(exe.to_str().unwrap()).is_err());
    assert!(validate_media_input_path("").is_err());
    assert_eq!(validate_output_dir(None, &root).unwrap(), root);
    assert_eq!(validate_output_dir(Some(" "), &root).unwrap(), root);
    assert!(validate_output_dir(None, &input).is_err());
    let child = root.join("out").join("new");
    assert_eq!(validate_output_dir(child.to_str(), &root).unwrap(), child);
    for name in [
        "foo.mp4:bar",
        "out/../a.MP4",
        "out\\..\\a.MP4",
        "bad\npath",
        "a.MP4\t",
    ] {
        let path = root.join(name);
        let raw = path.to_str().unwrap();
        assert!(matches!(
            validate_media_input_path(raw),
            Err(AppError::Validation(_))
        ));
        assert!(matches!(
            validate_output_dir(Some(raw), &root),
            Err(AppError::Validation(_))
        ));
    }
    for raw in [
        r"\\.\COM1",
        r"\\?\C:\Windows\win.ini",
        "//./COM1",
        "//./pipe/studio",
        "//?/C:/Windows/win.ini",
        r"\/.\COM1",
        r"\\?/C:/tmp",
    ] {
        assert!(matches!(
            validate_media_input_path(raw),
            Err(AppError::Validation(_))
        ));
        assert!(matches!(
            validate_output_dir(Some(raw), &root),
            Err(AppError::Validation(_))
        ));
    }
    assert!(matches!(
        validate_output_dir(Some("relative-subdir"), &root),
        Err(AppError::Validation(_))
    ));
    let part = PartFileGuard::new(&root, "a", "MP4").unwrap();
    let path = part.path.clone();
    assert!(path.to_string_lossy().ends_with(".part.MP4"));
    fs::write(&path, "new").unwrap();
    fs::write(root.join("a (2).MP4"), "other").unwrap();
    let file = part.finish(&input, "a", "MP4", None).unwrap();
    assert_eq!(file.file_name, "a (3).MP4");
    assert!(!path.exists());
    assert_eq!(fs::read_to_string(input).unwrap(), "original");
    let temp = TempDirGuard::new(&root, "abc").unwrap();
    assert!(TempDirGuard::new(&root, "abc").is_err());
    assert!(temp.0.is_dir());
}

#[test]
fn concurrent_outputs_keep_both_encodes() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for data in ["first", "second"] {
            let barrier = &barrier;
            let part = PartFileGuard::new(root, "clip", "mp4").unwrap();
            fs::write(&part.path, data).unwrap();
            scope.spawn(move || {
                barrier.wait();
                let file = part
                    .finish(&root.join("source.mp4"), "clip", "mp4", None)
                    .unwrap();
                assert_eq!(fs::read_to_string(file.path).unwrap(), data);
            });
        }
    });
    assert!(root.join("clip.mp4").is_file());
    assert!(root.join("clip (2).mp4").is_file());
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}

#[test]
fn target_budget_tiers_bounds_and_minimum() {
    let plan = |duration, target, audio, rate| {
        compute_target_bitrates(duration, target, audio, rate).unwrap()
    };
    assert_eq!(
        plan(60., 10., true, None),
        TargetBitratePlan {
            total_kbps: 1328,
            video_kbps: 1200,
            audio_kbps: 128
        }
    );
    assert_eq!(
        plan(300., 16., true, None),
        TargetBitratePlan {
            total_kbps: 425,
            video_kbps: 329,
            audio_kbps: 96
        }
    );
    assert_eq!(plan(300., 10., true, None).audio_kbps, 64);
    assert_eq!(plan(500., 10., true, None).audio_kbps, 48);
    assert_eq!(plan(60., 10., false, Some(320)).video_kbps, 1328);
    assert_eq!(plan(60., 10., true, Some(192)).video_kbps, 1136);
    assert_eq!(plan(1., 10240., true, Some(32)).video_kbps, 100000);
    assert_eq!(plan(1., 0.5, false, None).audio_kbps, 0);
    for (duration, target, rate) in [
        (0., 1., None),
        (-1., 1., None),
        (f64::NAN, 1., None),
        (1., f64::INFINITY, None),
        (1., f64::NAN, None),
        (1., 0.49, None),
        (1., 10241., None),
        (1., 10., Some(31)),
        (1., 10., Some(321)),
    ] {
        assert!(matches!(
            compute_target_bitrates(duration, target, true, rate),
            Err(AppError::Validation(_))
        ));
    }
    assert!(
        matches!(compute_target_bitrates(600.,1.,true,None),Err(AppError::Validation(s)) if s.contains("9.7 MB"))
    );
    assert!(
        matches!(compute_target_bitrates(600.,1.,false,None),Err(AppError::Validation(s)) if s.contains("6.1 MB"))
    );
}

#[test]
fn args_preserve_paths_metadata_mapping_and_rate_constraints() {
    let input = Path::new("in put.mkv");
    let output = Path::new("out.part.mp4");
    let log = Path::new("log prefix");
    let chapter = ChapterInfo {
        title: "A\nB".into(),
        start_time: 2.5,
        end_time: 7.,
    };
    let probe = parse_ffprobe_json(r#"{"streams":[{"codec_type":"video"}]}"#, input, 0).unwrap();
    let args = build_chapter_split_args(&probe, &chapter, 2, 3, output);
    assert_eq!(
        args,
        [
            "-hide_banner",
            "-y",
            "-v",
            "error",
            "-progress",
            "pipe:1",
            "-nostats",
            "-ss",
            "2.5",
            "-i",
            "in put.mkv",
            "-t",
            "4.5",
            "-map",
            "0:v?",
            "-map",
            "0:a?",
            "-map",
            "0:s?",
            "-c",
            "copy",
            "-map_chapters",
            "-1",
            "-avoid_negative_ts",
            "make_zero",
            "-metadata",
            "title=A B",
            "-metadata",
            "track=2/3",
            "out.part.mp4"
        ]
    );
    let plan = TargetBitratePlan {
        total_kbps: 1128,
        video_kbps: 1000,
        audio_kbps: 128,
    };
    let pair = |args: &[String], a: &str, b: &str| args.windows(2).any(|p| p == [a, b]);
    let pass1 = build_compress_pass1_args(input, &plan, Some(720), log);
    assert!(
        pair(&pass1, "-pass", "1")
            && pair(&pass1, "-passlogfile", "log prefix")
            && pair(&pass1, "-an", "-f")
    );
    assert!(pair(
        &pass1,
        "-vf",
        "scale=-2:'max(2,trunc(min(ih,720)/2)*2)'"
    ));
    assert_eq!(
        pass1.last().unwrap(),
        if cfg!(windows) { "NUL" } else { "/dev/null" }
    );
    for (height, audio) in [(Some(480), true), (None, false)] {
        let second = build_compress_pass2_args(input, &plan, height, audio, log, output);
        assert!(
            pair(&second, "-pass", "2")
                && pair(&second, "-c:v", "libx264")
                && pair(&second, "-passlogfile", "log prefix")
        );
        let hw = build_compress_hw_args(input, "h264_amf", &plan, height, audio, output);
        assert!(
            pair(&hw, "-maxrate", "1200k")
                && pair(&hw, "-bufsize", "2000k")
                && pair(&hw, "-c:v", "h264_amf")
        );
        assert!(!hw.iter().any(|a| a.starts_with("-pass")));
        let expected_vf = match height {
            Some(h) => format!("scale=-2:'max(2,trunc(min(ih,{h})/2)*2)'"),
            None => "scale='max(2,trunc(iw/2)*2)':'max(2,trunc(ih/2)*2)'".into(),
        };
        for args in [second, hw] {
            assert!(
                pair(&args, "-map", "0:V:0")
                    && pair(&args, "-pix_fmt", "yuv420p")
                    && pair(&args, "-b:v", "1000k")
            );
            assert_eq!(pair(&args, "-map", "0:a:0?"), audio);
            assert_eq!(pair(&args, "-c:a", "aac"), audio);
            assert_eq!(pair(&args, "-b:a", "128k"), audio);
            assert_eq!(args.iter().any(|a| a == "-an"), !audio);
            assert!(pair(&args, "-vf", &expected_vf));
            assert!(pair(&args, "-movflags", "+faststart"));
            assert_eq!(args.last().unwrap(), "out.part.mp4");
        }
    }
}

#[test]
fn progress_is_bounded_and_uses_microseconds_for_both_keys() {
    for key in ["out_time_us", "out_time_ms"] {
        assert_eq!(
            parse_ffmpeg_progress_line(&format!("{key}=1250000")),
            Some(ProgressLine::Seconds(1.25))
        );
    }
    assert_eq!(
        parse_ffmpeg_progress_line("out_time=01:02:03.250000"),
        Some(ProgressLine::Seconds(3723.25))
    );
    for invalid in [
        "out_time=00:65:01",
        "out_time_ms=N/A",
        "out_time_us=NaN",
        "speed=N/A",
        "progress=no",
    ] {
        assert_eq!(parse_ffmpeg_progress_line(invalid), None);
    }
    let mut t = FfmpegProgressTracker::default();
    t.update("out_time_us=-1", 10.);
    assert_eq!(t.update("progress=continue", 10.), Some(0.));
    t.update("out_time=00:00:05.000000", 10.);
    t.update("speed= 2x", 10.);
    assert_eq!(t.update("progress=continue", 10.), Some(50.));
    assert_eq!(t.speed_text.as_deref(), Some("2x"));
    t.update("out_time_us=20000000", 10.);
    assert_eq!(t.update("progress=continue", 10.), Some(100.));
    assert_eq!(t.update("progress=end", 10.), Some(100.));
}

fn manager(root: &Path) -> StudioManager {
    StudioManager::new(
        root.into(),
        Arc::new(SpeechManager::new(root, Arc::default())),
        Arc::new(SleepInhibitor::new(true).unwrap()),
    )
}

fn request(root: &Path) -> CompressTargetRequest {
    let file = root.join("input.mp4");
    fs::write(&file, "source").unwrap();
    CompressTargetRequest {
        input_path: file.display().to_string(),
        output_dir: None,
        output_name: Some("input.mp4".into()),
        target_mb: 10.,
        max_height: Some(720),
        audio_kbps: None,
        encoder: "software".into(),
        job_id: Some("job".into()),
    }
}

fn assert_clean(manager: &StudioManager) {
    assert!(!manager.has_active_work());
    assert_eq!(manager.sleep_inhibitor.active_count(), 0);
    assert!(!manager.sleep_inhibitor.is_preventing_sleep());
    assert!(!manager.data_dir.join("studio-tmp/job").exists());
    assert!(
        !fs::read_dir(&manager.data_dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().contains(".part."))
    );
}

#[tokio::test]
async fn encoder_cache_reuses_success_and_reprobes_on_binary_change() {
    let tmp = tempdir().unwrap();
    let manager = manager(tmp.path());
    let exe = media_stub(tmp.path(), "studio_ffmpeg", &[]);
    let inputs = exe.with_extension("inputs");
    let first = manager.list_encoders(&exe).await.unwrap();
    // Without the fixture input, a real probe will fail.
    fs::remove_file(&inputs).unwrap();
    assert_eq!(manager.list_encoders(&exe).await.unwrap(), first);

    let modified = exe.metadata().unwrap().modified().unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&exe)
        .unwrap()
        .set_modified(modified + std::time::Duration::from_secs(10))
        .unwrap();
    assert!(manager.list_encoders(&exe).await.is_err());
    fs::write(&inputs, "").unwrap();
    assert_eq!(manager.list_encoders(&exe).await.unwrap(), first);

    let file = fs::OpenOptions::new().write(true).open(&exe).unwrap();
    let meta = file.metadata().unwrap();
    file.set_len(meta.len() + 1).unwrap();
    file.set_modified(meta.modified().unwrap()).unwrap();
    drop(file);
    fs::remove_file(&inputs).unwrap();
    assert!(manager.list_encoders(&exe).await.is_err());
}

#[test]
fn speed_replacement_keeps_only_the_latest_value() {
    let mut tracker = FfmpegProgressTracker::default();
    for speed in ["1.234x", "2x", "1.5x"] {
        tracker.update(&format!("speed={speed}"), 10.);
        assert_eq!(tracker.speed_text.as_deref(), Some(speed));
    }
}

#[tokio::test]
async fn native_probe_encoders_and_sorted_unique_split() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let manager = manager(root);
    let probe = media_stub(root, "studio_probe", &[]);
    let ffmpeg = media_stub(root, "studio_ffmpeg", &[]);
    let input_path = request(root).input_path;
    let info = probe_media_file(&probe, &input_path, None).await.unwrap();
    assert_eq!(info.size_bytes, 6);
    assert_eq!(info.chapters.len(), 2);
    let list = list_studio_encoders(&ffmpeg).await.unwrap();
    assert_eq!(
        list.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
        ["software", "nvenc", "qsv", "amf"]
    );
    let mut split = ChapterSplitRequest {
        input_path,
        output_dir: None,
        chapter_indices: vec![1, 0, 1],
        job_id: None,
    };
    let mut events = vec![];
    let result = manager
        .split_media_chapters(&probe, &ffmpeg, split.clone(), |e| events.push(e))
        .await
        .unwrap();
    assert_eq!(result.outputs.len(), 2);
    assert_eq!(result.total_output_bytes, 12);
    assert_eq!(result.outputs[0].title.as_deref(), Some("One"));
    assert!(result.outputs.iter().all(|f| Path::new(&f.path).is_file()));
    assert!(matches!(
        events.first(),
        Some(StudioEvent::Started { total_count: 2, .. })
    ));
    assert!(events.iter().any(
        |e| matches!(e,StudioEvent::Progress{current_index:Some(2),percent,..} if *percent==100.)
    ));
    assert!(matches!(events.last(),Some(StudioEvent::Completed{result:r,..}) if r==&result));
    for indices in [vec![], vec![0, 2]] {
        split.chapter_indices = indices;
        assert!(matches!(
            manager
                .split_media_chapters(&probe, &ffmpeg, split.clone(), |_| {})
                .await,
            Err(AppError::Validation(_))
        ));
    }
    assert_clean(&manager);
}

#[tokio::test]
async fn native_two_pass_and_single_pass_publish_unique_mp4() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let manager = manager(root);
    let probe = media_stub(root, "studio_probe", &[]);
    let ffmpeg = media_stub(root, "studio_ffmpeg", &[]);
    let mut req = request(root);
    let mut events = vec![];
    let result = manager
        .compress_media_target_size(&probe, &ffmpeg, req.clone(), |e| events.push(e))
        .await
        .unwrap();
    assert_eq!(result.outputs[0].file_name, "input (2).mp4");
    assert_eq!(fs::read_to_string(&result.outputs[0].path).unwrap(), "2");
    assert_eq!(fs::read_to_string(&req.input_path).unwrap(), "source");
    assert_eq!(result.encoder_used.as_deref(), Some("software"));
    assert_eq!(
        (result.video_kbps, result.audio_kbps),
        (Some(1200), Some(128))
    );
    let percentages: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            StudioEvent::Progress {
                stage,
                percent,
                speed_text,
                ..
            } => {
                assert_eq!(speed_text.as_deref(), Some("2.0x"));
                Some((stage.as_str(), *percent))
            }
            _ => None,
        })
        .collect();
    assert_eq!(percentages[1], ("compress_pass1", 45.));
    assert_eq!(percentages[3], ("compress_pass2", 100.));
    assert!(matches!(events.last(), Some(StudioEvent::Completed { .. })));
    assert_clean(&manager);
    req.encoder = "amf".into();
    events.clear();
    let result = manager
        .compress_media_target_size(&probe, &ffmpeg, req, |e| events.push(e))
        .await
        .unwrap();
    assert_eq!(result.outputs[0].file_name, "input (3).mp4");
    assert_eq!(
        fs::read_to_string(&result.outputs[0].path).unwrap(),
        "single"
    );
    assert!(events.iter().any(|e|matches!(e,StudioEvent::Progress{stage,percent,..} if stage=="compress_hw" && *percent==100.)));
    assert_clean(&manager);
}

#[tokio::test]
async fn invalid_options_and_audio_only_rejected_and_hw_exit_suggests_software() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let manager = manager(root);
    let probe = media_stub(root, "studio_probe", &[]);
    let ffmpeg = media_stub(root, "studio_ffmpeg_hw_fail", &[]);
    let mut req = request(root);
    for bad in [
        CompressTargetRequest {
            encoder: "custom".into(),
            ..req.clone()
        },
        CompressTargetRequest {
            max_height: Some(960),
            ..req.clone()
        },
        CompressTargetRequest {
            job_id: Some("../outside".into()),
            ..req.clone()
        },
    ] {
        assert!(matches!(
            manager
                .compress_media_target_size(&probe, &ffmpeg, bad, |_| {})
                .await,
            Err(AppError::Validation(_))
        ));
    }
    req.encoder = "nvenc".into();
    let mut events = vec![];
    let err = manager
        .compress_media_target_size(&probe, &ffmpeg, req.clone(), |e| events.push(e))
        .await
        .unwrap_err();
    assert!(matches!(err,AppError::Process(ref s) if s.contains("software")));
    assert!(
        matches!(events.last(),Some(StudioEvent::Error{hardware_fallback_suggested:true,code,..}) if code=="PROCESS_ERROR")
    );
    let json = root.join("audio.json");
    fs::write(
        &json,
        r#"{"streams":[{"codec_type":"audio","duration":5}]}"#,
    )
    .unwrap();
    fs::write(probe.with_extension("inputs"), json.to_str().unwrap()).unwrap();
    assert!(matches!(
        manager
            .compress_media_target_size(&probe, &ffmpeg, req, |e| events.push(e))
            .await,
        Err(AppError::Validation(_))
    ));
    assert!(matches!(
        events.last(),
        Some(StudioEvent::Error {
            hardware_fallback_suggested: false,
            ..
        })
    ));
    assert!(!root.join("input (2).mp4").exists());
    assert_clean(&manager);
}

#[tokio::test]
async fn cancel_pass_two_kills_tree_removes_part_logs_and_releases_sleep() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let manager = manager(root);
    let marker = root.join("pids");
    let probe = media_stub(root, "studio_probe", &[]);
    let ffmpeg = media_stub(root, "studio_ffmpeg_slow", &[&marker]);
    let req = request(root);
    let mut events = vec![];
    let cancel = async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let pids: Vec<u32> = fs::read_to_string(marker)
            .unwrap()
            .split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(pids.len(), 2);
        assert!(pids.iter().all(|&id| is_process_alive(id)));
        assert!(manager.has_active_work() && manager.sleep_inhibitor.is_preventing_sleep());
        assert!(root.join("studio-tmp/job/pass-0.log").is_file());
        assert!(
            fs::read_dir(root)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().contains(".part.mp4"))
        );
        assert!(matches!(
            manager
                .compress_media_target_size(&probe, &ffmpeg, req.clone(), |_| {})
                .await,
            Err(AppError::Validation(_))
        ));
        assert!(manager.cancel_job("job").unwrap());
        while pids.iter().any(|&id| is_process_alive(id)) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(
            manager.compress_media_target_size(&probe, &ffmpeg, req.clone(), |e| events.push(e)),
            cancel
        )
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(AppError::Cancelled)));
    assert!(matches!(events.last(), Some(StudioEvent::Cancelled { .. })));
    assert!(!manager.cancel_job("job").unwrap());
    assert!(!root.join("input (2).mp4").exists());
    assert_clean(&manager);
}

#[test]
fn subtitle_paths_and_concat_escaping_are_strict() {
    let tmp = tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    for ext in ["srt", "VTT", "aSs", "mp4", "exe"] {
        let file = root.join(format!("İzmir'in altyazısı.{ext}"));
        fs::write(&file, "text").unwrap();
        let result = validate_subtitle_input_path(file.to_str().unwrap());
        if matches!(ext, "mp4" | "exe") {
            assert!(matches!(result, Err(AppError::Validation(_))));
        } else {
            assert_eq!(result.unwrap(), file);
        }
    }
    let dir = root.join("folder.srt");
    fs::create_dir(&dir).unwrap();
    assert!(validate_subtitle_input_path(dir.to_str().unwrap()).is_err());
    for bad in [
        "../a.srt",
        r"a\..\a.srt",
        "file.srt:x.vtt",
        r"\\.\a.srt",
        "//./a.srt",
        "bad\nfile.srt",
        "a.srt\t",
        "a\0.srt",
    ] {
        assert!(matches!(
            validate_subtitle_input_path(bad),
            Err(AppError::Validation(_))
        ));
    }
    assert_eq!(
        escape_concat_path(Path::new(r"C:\Kayıtlar\Ömer'in filmi.mp4")).unwrap(),
        r"C:/Kayıtlar/Ömer'\''in filmi.mp4"
    );
    for control in ['\r', '\n', '\0', '\t', '\u{7f}'] {
        assert!(escape_concat_path(Path::new(&format!("a{control}b.mp4"))).is_err());
    }
    // Even if a second input disappears during encoding, its name stays reserved.
    let part = PartFileGuard::new(&root, "second", "mp4").unwrap();
    fs::write(&part.path, "done").unwrap();
    let file = part
        .finish_excluding(
            &[&root.join("first.mp4"), &root.join("second.mp4")],
            "second",
            "mp4",
            None,
        )
        .unwrap();
    assert_eq!(file.file_name, "second (2).mp4");
}

#[test]
fn probe_display_geometry_and_stream_parameters() {
    use serde_json::json;
    for (angle, expected) in [
        (-90., Some(270)),
        (90., Some(90)),
        (180., Some(180)),
        (270., Some(270)),
        (89., Some(90)),
        (91.01, None),
        (359.5, Some(0)),
        (45., None),
    ] {
        let raw = json!({"format":{"duration":65},"streams":[
            {"codec_type":"video","disposition":{"attached_pic":1},"width":100,"height":100},
            {"codec_type":"video","width":1920,"height":1080,"time_base":"1/90000","pix_fmt":"yuv420p",
             "side_data_list":[{},{"rotation":angle}],"duration":"60.5","tags":{"rotate":"180","DURATION":"00:01:01"}},
            {"codec_type":"audio","channels":6,"sample_rate":"48000","time_base":"1/48000"}
        ]});
        let p = parse_ffprobe_json(&raw.to_string(), Path::new("phone.mp4"), 1).unwrap();
        assert_eq!(p.rotation, expected);
        let portrait = matches!(expected, Some(90 | 270));
        assert_eq!(
            (p.width, p.height),
            if portrait {
                (Some(1080), Some(1920))
            } else {
                (Some(1920), Some(1080))
            }
        );
        assert_eq!(p.video_duration_seconds, Some(60.5));
        assert_eq!(p.video_time_base.as_deref(), Some("1/90000"));
        assert_eq!(p.pixel_format.as_deref(), Some("yuv420p"));
        assert_eq!(p.audio_time_base.as_deref(), Some("1/48000"));
        assert_eq!(
            (p.audio_sample_rate, p.audio_channels),
            (Some(48000), Some(6))
        );
    }
    let p = parse_ffprobe_json(
        r#"{"streams":[{"codec_type":"video","width":1920,"height":1080,
        "duration":"N/A","tags":{"ROTATE":"-90","DURATION":"00:00:20.25"}}]}"#,
        Path::new("phone.mov"),
        1,
    )
    .unwrap();
    assert_eq!(
        (p.rotation, p.video_duration_seconds),
        (Some(270), Some(20.25))
    );
    let plan = build_concat_reencode_args(&[p.clone(), p]).unwrap();
    let graph = arg(&plan.args, "-filter_complex").unwrap();
    assert_eq!(
        graph
            .matches("scale=1080:1920:force_original_aspect_ratio=decrease,pad=1080:1920")
            .count(),
        2
    );

    let missing = serde_json::to_value(edit_probe()).unwrap();
    for key in [
        "rotation",
        "video_duration_seconds",
        "video_time_base",
        "pixel_format",
        "audio_time_base",
        "audio_sample_rate",
        "audio_channels",
    ] {
        assert!(missing.get(key).is_none(), "{key}");
    }
}

#[test]
fn lossless_concat_checks_streams_and_parameters_but_ignores_profile_and_fps() {
    use serde_json::json;
    let list = Path::new("concat.txt");
    let mut p = edit_probe();
    p.rotation = Some(0);
    p.video_time_base = Some("1/90000".into());
    p.pixel_format = Some("yuv420p".into());
    p.audio_time_base = Some("1/48000".into());
    p.audio_sample_rate = Some(48000);
    p.audio_channels = Some(2);
    for (key, different, optional) in [
        ("has_video", json!(false), false),
        ("has_audio", json!(false), false),
        ("video_codec", json!("vp9"), false),
        ("audio_codec", json!("opus"), false),
        ("width", json!(640), false),
        ("height", json!(480), false),
        ("rotation", json!(180), true),
        ("video_time_base", json!("1/1000"), true),
        ("pixel_format", json!("yuv444p"), true),
        ("audio_time_base", json!("1/44100"), true),
        ("audio_sample_rate", json!(44100), true),
        ("audio_channels", json!(1), true),
    ] {
        let mut changed = serde_json::to_value(&p).unwrap();
        for value in [different, json!(null)] {
            if value.is_null() && key.starts_with("has_") {
                continue;
            }
            changed[key] = value;
            let other: MediaProbeInfo = serde_json::from_value(changed.clone()).unwrap();
            assert!(
                matches!(build_concat_lossless_args(&[p.clone(),p.clone(),other.clone()], list),
                Err(AppError::Validation(msg)) if msg.contains("re-encode")),
                "{key}"
            );
            if changed[key].is_null() {
                assert_eq!(
                    build_concat_lossless_args(&[other.clone(), other], list).is_ok(),
                    optional,
                    "{key}"
                );
            }
        }
    }
    let clips = [("Main", "24/1"), ("High", "30/1")].map(|(profile, fps)| {
        let raw = json!({"streams":[{"codec_type":"video","width":640,"height":480,
            "codec_name":"h264","profile":profile,"r_frame_rate":fps,"avg_frame_rate":fps}]});
        parse_ffprobe_json(&raw.to_string(), Path::new("clip.mp4"), 0).unwrap()
    });
    assert!(build_concat_lossless_args(&clips, list).is_ok());
}

#[test]
fn chapter_trim_and_concat_map_cover_art_and_refresh_flac_duration() {
    let tmp = tempdir().unwrap();
    let chapter = ChapterInfo {
        title: "Intro".into(),
        start_time: 1.,
        end_time: 10.,
    };
    for (ext, real_video, map_video) in [
        ("opus", false, false),
        ("ogg", false, false),
        ("oga", false, false),
        ("ogg", true, true),
        ("flac", false, true),
        ("mp3", false, true),
        ("m4a", false, true),
        ("mkv", true, true),
    ] {
        let file = tmp.path().join(format!("track.{ext}"));
        fs::write(&file, "track").unwrap();
        let path = validate_media_input_path(file.to_str().unwrap()).unwrap();
        let raw = serde_json::json!({"format":{"duration":20},"streams":[
            {"codec_type":"video","codec_name":"mjpeg","width":64,"height":64,"disposition":{"attached_pic":u8::from(!real_video)}},
            {"codec_type":"audio","codec_name":ext}
        ]});
        let p = parse_ffprobe_json(&raw.to_string(), &path, 1).unwrap();
        let split = build_chapter_split_args(&p, &chapter, 1, 1, &file);
        let trim = build_trim_clip_args(&p, &trim_request(&p.path)).unwrap();
        let concat = build_concat_lossless_args(&[p.clone(), p], Path::new("concat.txt")).unwrap();
        for (args, subs) in [(split, true), (trim.args, true), (concat.args, false)] {
            let maps: Vec<_> = args
                .windows(2)
                .filter(|a| a[0] == "-map")
                .map(|a| a[1].as_str())
                .collect();
            let mut expected = vec!["0:a?"];
            if map_video {
                expected.insert(0, "0:v?");
            }
            if subs {
                expected.push("0:s?");
            }
            assert_eq!(maps, expected, "{ext}");
            assert_eq!(arg(&args, "-c"), Some("copy"));
            assert_eq!(arg(&args, "-c:a"), (ext == "flac").then_some("flac"));
            if ext == "flac" {
                assert!(args.windows(4).any(|w| w == ["-c", "copy", "-c:a", "flac"]));
            }
        }
    }
}

#[tokio::test]
async fn opus_limits_bitrate_and_chains_layout_after_loudnorm() {
    use AudioExtractFormat::*;
    let layouts = "aformat=channel_layouts=mono|stereo|3.0|quad|5.0|5.1|6.1|7.1";
    let mut p = edit_probe();
    let mut r = audio_request(&p.path);
    r.format = Opus;
    r.bitrate_kbps = Some(320);
    for (channels, rate) in [
        (None, "256k"),
        (Some(1), "256k"),
        (Some(2), "320k"),
        (Some(6), "320k"),
    ] {
        p.audio_channels = channels;
        let (plan, _) = build_audio_extract_args(&p, &r).unwrap();
        assert_eq!(arg(&plan.args, "-b:a"), Some(rate));
        assert_eq!(arg(&plan.args, "-af"), Some(layouts));
    }
    p.audio_channels = Some(1);
    for format in [Mp3, M4a, Flac, Wav] {
        r.format = format;
        let (plan, _) = build_audio_extract_args(&p, &r).unwrap();
        assert_eq!(arg(&plan.args, "-af"), None);
        assert_eq!(
            arg(&plan.args, "-b:a"),
            matches!(format, Mp3 | M4a).then_some("320k")
        );
    }
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let manager = manager(root);
    let probe = media_stub(root, "studio_probe", &[]);
    let ffmpeg = media_stub(root, "studio_ffmpeg", &[]);
    r.format = Opus;
    for (file, normalize, measured) in [
        ("mix.mp4", false, false),
        ("mix.mp4", true, true),
        ("silent.mp4", true, false),
    ] {
        let path = root.join(file);
        fs::write(&path, "input").unwrap();
        r.input_path = path.display().to_string();
        r.normalize_loudness = normalize;
        let output = manager
            .extract_media_audio(&probe, &ffmpeg, r.clone(), |_| {})
            .await
            .unwrap();
        let filter = fs::read_to_string(&output.outputs[0].path).unwrap();
        if normalize {
            assert!(filter.starts_with("loudnorm="));
            assert_eq!(filter.contains("measured_I="), measured);
            assert!(filter.ends_with(&format!(",{layouts}")));
        } else {
            assert_eq!(filter, layouts);
        }
        assert_clean(&manager);
    }
}

#[tokio::test]
async fn native_subtitles_reach_both_modes_as_bom_free_utf8() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let manager = manager(root);
    let probe = media_stub(root, "studio_probe", &[]);
    let ffmpeg = media_stub(root, "studio_ffmpeg", &[]);
    let input = request(root).input_path;
    let text = "1\r\n00:00:01,000 --> 00:00:02,000\r\nİstanbul'da yağmur yağıyor. Şimdi dışarı çıkıyorum, görüşürüz!\r\n";
    let utf8 = text.as_bytes();
    let le = [0xff, 0xfe]
        .into_iter()
        .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let be = [0xfe, 0xff]
        .into_iter()
        .chain(text.encode_utf16().flat_map(u16::to_be_bytes))
        .collect();
    let (legacy, _, errors) = encoding_rs::WINDOWS_1254.encode(text);
    assert!(!errors);
    for (bytes, language) in [
        (utf8.to_vec(), None),
        ([b"\xef\xbb\xbf".as_slice(), utf8].concat(), Some("en")),
        (le, None),
        (be, None),
        (legacy.to_vec(), Some("TR")),
        (legacy.to_vec(), Some("tur")),
    ] {
        for mode in [SubtitleApplyMode::Soft, SubtitleApplyMode::Hard] {
            let mut r = subtitle_request(root, &input);
            r.mode = mode;
            r.language = language.map(str::to_string);
            let source = root.join("original.SRT");
            r.subtitle_path = source.display().to_string();
            fs::write(&source, &bytes).unwrap();
            let result = manager
                .apply_media_subtitles(&probe, &ffmpeg, r, |_| {})
                .await
                .unwrap();
            assert_eq!(fs::read(&result.outputs[0].path).unwrap(), utf8);
            assert_eq!(fs::read(&source).unwrap(), bytes);
            assert_clean(&manager);
        }
    }
}

#[tokio::test]
async fn subtitle_temp_is_removed_after_failure_or_cancel() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let manager = manager(root);
    let probe = media_stub(root, "studio_probe", &[]);
    let ffmpeg = media_stub(root, "studio_ffmpeg", &[]);
    let input = request(root).input_path;
    for mode in [SubtitleApplyMode::Soft, SubtitleApplyMode::Hard] {
        let mut r = subtitle_request(root, &input);
        r.mode = mode;
        let result = manager
            .apply_media_subtitles(&probe, &root.join("absent.exe"), r.clone(), |_| {})
            .await;
        assert!(result.is_err());
        assert_clean(&manager);
        let result = manager
            .apply_media_subtitles(&probe, &ffmpeg, r, |e| {
                if matches!(e, StudioEvent::Started { .. }) {
                    assert!(root.join("studio-tmp/job/sub.ass").is_file());
                    assert!(manager.cancel_job("job").unwrap());
                }
            })
            .await;
        assert!(matches!(result, Err(AppError::Cancelled)));
        assert_clean(&manager);
    }
}

#[test]
fn snapshot_seek_uses_shorter_duration_and_retry_keeps_format() {
    let mut p = edit_probe();
    let mut r = trim_request(&p.path);
    r.mode = TrimClipMode::Snapshot;
    r.start_seconds = 150.;
    for (end, seek) in [(160., "149.95"), (13.05, "13"), (0.08, "0.08")] {
        p.video_duration_seconds = Some(end);
        let plan = build_trim_clip_args(&p, &r).unwrap();
        assert_eq!(arg(&plan.args, "-ss"), Some(seek));
        assert_eq!(arg(&plan.args, "-vf"), None);
    }
    for (ext, seek, base, wait) in [("png", 3.25, "0", "3.25"), ("jpg", 19.5, "9.5", "10")] {
        let retry = snapshot_args(&p.path, ext, seek, true);
        let filter = format!("tpad=stop_mode=clone:stop_duration=11,select='gte(t,{wait})'");
        let mut expected = vec![
            "-ss",
            base,
            "-i",
            &p.path,
            "-map",
            "0:V:0",
            "-vf",
            &filter,
            "-frames:v",
            "1",
            "-update",
            "1",
        ];
        if ext == "jpg" {
            expected.extend(["-q:v", "2"]);
        }
        assert_eq!(&retry[7..], expected);
    }
}

#[tokio::test]
async fn native_snapshot_retries_once_only_after_success_without_a_frame() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let manager = manager(root);
    let probe = media_stub(root, "studio_probe", &[]);
    let log = root.join("calls");
    let ffmpeg = media_stub(root, "studio_ffmpeg", &[&log]);
    for case in [
        "ok",
        "empty",
        "missing",
        "always_empty",
        "retry_fail",
        "fail",
        "cancel",
    ] {
        fs::write(&log, "").unwrap();
        let input = root.join(format!("{case}.mp4"));
        fs::write(&input, "source").unwrap();
        let mut r = trim_request(input.to_str().unwrap());
        r.mode = TrimClipMode::Snapshot;
        r.start_seconds = 23.;
        let result = manager
            .trim_media_clip(&probe, &ffmpeg, r, |e| {
                if case == "cancel" && matches!(e, StudioEvent::Progress { .. }) {
                    assert!(manager.cancel_job("job").unwrap());
                }
            })
            .await;
        let calls = fs::read_to_string(&log).unwrap();
        let mut expected = vec!["23 normal"];
        if matches!(case, "empty" | "missing" | "always_empty" | "retry_fail") {
            expected.push("13 tpad=stop_mode=clone:stop_duration=11,select='gte(t,10)'");
        }
        assert_eq!(calls.lines().collect::<Vec<_>>(), expected, "{case}");
        let output = root.join(format!("{case}.png"));
        if result.is_err() {
            assert!(!output.exists());
        }
        match case {
            "cancel" => assert!(matches!(result, Err(AppError::Cancelled))),
            "fail" | "retry_fail" => assert!(
                matches!(result,Err(AppError::Process(msg)) if msg.contains("snapshot error"))
            ),
            "always_empty" => {
                assert!(matches!(result,Err(AppError::Process(msg)) if msg.contains("empty file")))
            }
            _ => assert_eq!(
                fs::read_to_string(&result.unwrap().outputs[0].path).unwrap(),
                "frame"
            ),
        }
        assert_clean(&manager);
    }
}

fn edit_probe() -> MediaProbeInfo {
    parse_ffprobe_json(r#"{"format":{"duration":150},"streams":[{"codec_type":"video","codec_name":"h264","width":641,"height":481},{"codec_type":"audio","codec_name":"aac"}]}"#,Path::new("clip 1.mp4"),9).unwrap()
}

fn trim_request(path: &str) -> TrimClipRequest {
    serde_json::from_value(serde_json::json!({"input_path":path,"mode":"lossless","start_seconds":1,"end_seconds":10,"job_id":"job"})).unwrap()
}

fn audio_request(path: &str) -> AudioExtractRequest {
    serde_json::from_value(serde_json::json!({"input_path":path,"format":"mp3","normalize_loudness":false,"job_id":"job"})).unwrap()
}

fn arg<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.windows(2).find(|a| a[0] == key).map(|a| a[1].as_str())
}

#[test]
fn trim_modes_clamp_seek_and_map_only_required_streams() {
    use TrimClipMode::*;
    let mut p = edit_probe();
    let mut r = trim_request(&p.path);
    r.end_seconds = Some(190.);
    let plan = build_trim_clip_args(&p, &r).unwrap();
    assert_eq!(plan.ext, "mp4");
    assert_eq!(plan.duration, 149.);
    assert!(
        plan.args.ends_with(
            &[
                "-ss",
                "1",
                "-i",
                "clip 1.mp4",
                "-t",
                "149",
                "-map",
                "0:v?",
                "-map",
                "0:a?",
                "-map",
                "0:s?",
                "-c",
                "copy",
                "-avoid_negative_ts",
                "make_zero"
            ]
            .map(String::from)
        )
    );
    r.mode = Reencode;
    let plan = build_trim_clip_args(&p, &r).unwrap();
    assert_eq!(arg(&plan.args, "-map"), Some("0:V:0"));
    assert!(plan.args.iter().any(|v| v == "0:a:0?"));
    assert_eq!(
        arg(&plan.args, "-vf"),
        Some("scale='max(2,trunc(iw/2)*2)':'max(2,trunc(ih/2)*2)'")
    );
    assert_eq!(arg(&plan.args, "-c:v"), Some("libx264"));
    assert_eq!(arg(&plan.args, "-b:a"), Some("192k"));
    p.has_audio = false;
    assert!(
        build_trim_clip_args(&p, &r)
            .unwrap()
            .args
            .iter()
            .any(|a| a == "-an")
    );
    r.mode = Snapshot;
    r.start_seconds = 150.;
    r.end_seconds = None;
    let plan = build_trim_clip_args(&p, &r).unwrap();
    assert_eq!(plan.ext, "png");
    assert_eq!(arg(&plan.args, "-ss"), Some("149.95"));
    assert_eq!(arg(&plan.args, "-frames:v"), Some("1"));
    assert_eq!(arg(&plan.args, "-update"), Some("1"));
    assert_eq!(arg(&plan.args, "-q:v"), None);
    r.snapshot_format = Some("JpG".into());
    r.end_seconds = Some(f64::NAN);
    let plan = build_trim_clip_args(&p, &r).unwrap();
    assert_eq!(plan.ext, "jpg");
    assert_eq!(arg(&plan.args, "-q:v"), Some("2"));
    r.snapshot_format = Some("bmp".into());
    assert!(build_trim_clip_args(&p, &r).is_err());
    r.snapshot_format = None;
    r.start_seconds = 150.01;
    assert!(build_trim_clip_args(&p, &r).is_err());
}

#[test]
fn trim_ranges_streams_and_animation_limits() {
    use TrimClipMode::*;
    let mut p = edit_probe();
    let mut r = trim_request(&p.path);
    for (start, end) in [
        (0., None),
        (-1., Some(1.)),
        (f64::NAN, Some(4.)),
        (0., Some(f64::INFINITY)),
        (1., Some(1.)),
        (0., Some(0.049)),
        (149.96, Some(200.)),
        (150., Some(160.)),
    ] {
        r.start_seconds = start;
        r.end_seconds = end;
        assert!(build_trim_clip_args(&p, &r).is_err());
    }
    r.start_seconds = 1.15;
    r.end_seconds = Some(1.2);
    assert!(build_trim_clip_args(&p, &r).is_ok());
    r.start_seconds = 0.;
    for mode in [Gif, Webp] {
        r.mode = mode;
        r.end_seconds = Some(120.001);
        assert!(build_trim_clip_args(&p, &r).is_err());
        r.end_seconds = Some(120.);
        let plan = build_trim_clip_args(&p, &r).unwrap();
        assert_eq!(arg(&plan.args, "-loop"), Some("0"));
        assert!(plan.args.iter().any(|a| a == "-an"));
        if mode == Gif {
            assert_eq!(plan.ext, "gif");
            assert_eq!(
                arg(&plan.args, "-filter_complex"),
                Some(
                    "[0:V:0]fps=12,scale='min(iw,480)':-2:flags=lanczos,split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=5"
                )
            );
        } else {
            assert_eq!(plan.ext, "webp");
            assert_eq!(
                arg(&plan.args, "-vf"),
                Some("fps=12,scale='min(iw,480)':-2:flags=lanczos")
            );
            assert_eq!(arg(&plan.args, "-c:v"), Some("libwebp_anim"));
            assert_eq!(arg(&plan.args, "-q:v"), Some("75"));
        }
        for (fps, w, loops, valid) in [
            (5, 160, 0, true),
            (30, 1280, 100, true),
            (4, 480, 0, false),
            (31, 480, 0, false),
            (12, 159, 0, false),
            (12, 1281, 0, false),
            (12, 480, 101, false),
        ] {
            let clip = TrimClipRequest {
                gif_fps: Some(fps),
                gif_width: Some(w),
                gif_loop: Some(loops),
                ..r.clone()
            };
            assert_eq!(build_trim_clip_args(&p, &clip).is_ok(), valid);
        }
    }
    p.has_video = false;
    p.extension = "flac".into();
    for mode in [Gif, Webp, Reencode, Snapshot] {
        r.mode = mode;
        assert!(build_trim_clip_args(&p, &r).is_err());
    }
    r.mode = Lossless;
    assert_eq!(build_trim_clip_args(&p, &r).unwrap().ext, "flac");
}

#[test]
fn audio_formats_ranges_and_loudness_validation() {
    use AudioExtractFormat::*;
    let mut p = edit_probe();
    let mut r = audio_request(&p.path);
    for (format, codec, ext, rate) in [
        (Mp3, "libmp3lame", "mp3", Some("192k")),
        (Opus, "libopus", "opus", Some("128k")),
        (Flac, "flac", "flac", None),
        (M4a, "aac", "m4a", Some("192k")),
        (Wav, "pcm_s16le", "wav", None),
    ] {
        r.format = format;
        r.bitrate_kbps = rate.is_none().then_some(999);
        let (plan, pass) = build_audio_extract_args(&p, &r).unwrap();
        assert_eq!(plan.ext, ext);
        assert_eq!(arg(&plan.args, "-c:a"), Some(codec));
        assert_eq!(arg(&plan.args, "-b:a"), rate);
        assert_eq!(arg(&plan.args, "-map"), Some("0:a:0"));
        assert!(plan.args.iter().any(|a| a == "-vn"));
        assert!(pass.is_none() && arg(&plan.args, "-ar").is_none());
    }
    r.format = Opus;
    for rate in [63, 321, 64, 320] {
        r.bitrate_kbps = Some(rate);
        assert_eq!(
            build_audio_extract_args(&p, &r).is_ok(),
            (64..=320).contains(&rate)
        );
    }
    r.normalize_loudness = true;
    for target in [-25., -8., f64::NAN, f64::INFINITY, -24., -9.] {
        r.target_lufs = Some(target);
        assert_eq!(
            build_audio_extract_args(&p, &r).is_ok(),
            (-24.0..=-9.).contains(&target)
        );
    }
    for (start, end) in [
        (Some(-1.), None),
        (Some(f64::NAN), None),
        (Some(150.), None),
        (Some(149.99), None),
        (None, Some(-1.)),
        (None, Some(f64::INFINITY)),
        (Some(1.), Some(1.)),
        (Some(149.99), Some(155.)),
    ] {
        r.start_seconds = start;
        r.end_seconds = end;
        assert!(build_audio_extract_args(&p, &r).is_err());
    }
    r.start_seconds = Some(20.);
    r.target_lufs = None;
    let (plan, pass) = build_audio_extract_args(&p, &r).unwrap();
    let pass = pass.unwrap();
    assert_eq!(arg(&pass.args, "-v"), Some("info"));
    assert_eq!(
        arg(&pass.args, "-af"),
        Some("loudnorm=I=-14:TP=-1.5:LRA=11:print_format=json")
    );
    for args in [&pass.args, &plan.args] {
        assert_eq!(arg(args, "-ss"), Some("20"));
        assert_eq!(arg(args, "-t"), Some("130"));
    }
    assert_eq!(arg(&plan.args, "-ar"), Some("48000"));
    assert_eq!(
        pass.output_filter(None),
        "loudnorm=I=-14:TP=-1.5:LRA=11,aformat=channel_layouts=mono|stereo|3.0|quad|5.0|5.1|6.1|7.1"
    );
    p.has_audio = false;
    assert!(build_audio_extract_args(&p, &r).is_err());
}

#[test]
fn loudnorm_reads_last_complete_stats_and_rejects_nonfinite_values() {
    let json = r#"{"input_i":"-20.2","input_tp":-1.2,"input_lra":"4","input_thresh":-34,"target_offset":"0.25"}"#;
    let stats = parse_loudnorm_stats(&[
        json.replace("-20.2", "10"),
        format!("[Parsed_loudnorm] {json}"),
        "output complete {\"other\":1}".into(),
    ])
    .unwrap();
    assert_eq!(
        stats,
        LoudnormStats {
            input_i: -20.2,
            input_tp: -1.2,
            input_lra: 4.,
            input_thresh: -34.,
            target_offset: 0.25
        }
    );
    for bad in ["-inf", "inf", "NaN", ""] {
        assert!(parse_loudnorm_stats(&[json.into(), json.replace("-20.2", bad)]).is_none());
    }
    for bad in ["{broken", r#"{"input_i":1}"#, ""] {
        assert!(parse_loudnorm_stats(&[bad.into()]).is_none());
    }
}

#[test]
fn subtitle_containers_language_and_relative_burn_in() {
    let mut p = edit_probe();
    let path = Path::new("Ömer's [1].ass");
    for (input, output, codec, fast) in [
        ("MP4", "mp4", "mov_text", true),
        ("mov", "mov", "mov_text", true),
        ("m4v", "m4v", "mov_text", true),
        ("mkv", "mkv", "copy", false),
        ("webm", "webm", "webvtt", false),
        ("avi", "mkv", "copy", false),
    ] {
        p.extension = input.into();
        let plan = build_subtitle_soft_args(&p, path, Some("TuR")).unwrap();
        assert_eq!(plan.ext, output);
        assert_eq!(arg(&plan.args, "-c:s"), Some(codec));
        assert_eq!(arg(&plan.args, "-metadata:s:s:0"), Some("language=tur"));
        assert_eq!(arg(&plan.args, "-movflags"), fast.then_some("+faststart"));
        assert!(
            plan.args
                .windows(6)
                .any(|a| a == ["-map", "0:V:0", "-map", "0:a?", "-map", "1:0"])
        );
    }
    for bad in ["", "a", "tr-TR", "üü", "a1", "tr\n", " eng"] {
        assert!(build_subtitle_soft_args(&p, path, Some(bad)).is_err());
        assert!(build_subtitle_hard_args(&p, "ass", Some(bad)).is_err());
    }
    for (codec, out) in [("aac", "copy"), ("mp3", "copy"), ("opus", "aac")] {
        p.audio_codec = Some(codec.into());
        let plan = build_subtitle_hard_args(&p, "ass", Some("EN")).unwrap();
        assert_eq!(plan.ext, "mp4");
        assert_eq!(
            arg(&plan.args, "-vf"),
            Some("scale='max(2,trunc(iw/2)*2)':'max(2,trunc(ih/2)*2)',subtitles=sub.ass")
        );
        assert_eq!(arg(&plan.args, "-c:a"), Some(out));
        assert_eq!(arg(&plan.args, "-b:a"), (out == "aac").then_some("192k"));
    }
    p.has_audio = false;
    assert!(
        build_subtitle_hard_args(&p, "srt", None)
            .unwrap()
            .args
            .iter()
            .any(|a| a == "-an")
    );
    p.has_video = false;
    assert!(build_subtitle_hard_args(&p, "ass", None).is_err());
    assert!(build_subtitle_soft_args(&p, path, None).is_err());
}

#[test]
fn concat_counts_stream_layouts_scaling_and_silence() {
    let p = edit_probe();
    let list = Path::new("concat.txt");
    for count in [0, 1, 2, 50, 51] {
        let probes = vec![p.clone(); count];
        let valid = matches!(count, 2 | 50);
        assert_eq!(build_concat_lossless_args(&probes, list).is_ok(), valid);
        assert_eq!(build_concat_reencode_args(&probes).is_ok(), valid);
    }
    let mut clips = vec![p.clone(), p];
    clips[1].path = "clip 2.mp4".into();
    let lossless = build_concat_lossless_args(&clips, list).unwrap();
    assert_eq!(lossless.ext, "mp4");
    assert_eq!(lossless.duration, 300.);
    assert!(
        lossless.args.ends_with(
            &[
                "-f",
                "concat",
                "-safe",
                "0",
                "-i",
                "concat.txt",
                "-map",
                "0:v?",
                "-map",
                "0:a?",
                "-c",
                "copy",
                "-movflags",
                "+faststart"
            ]
            .map(String::from)
        )
    );
    clips[0].extension = "MKV".into();
    let lossless = build_concat_lossless_args(&clips, list).unwrap();
    assert_eq!(lossless.ext, "mkv");
    assert_eq!(arg(&lossless.args, "-movflags"), None);
    let plan = build_concat_reencode_args(&clips).unwrap();
    assert_eq!(plan.ext, "mp4");
    assert!(
        plan.args
            .windows(4)
            .any(|w| w == ["-i", "clip 1.mp4", "-i", "clip 2.mp4"])
    );
    let fc = arg(&plan.args, "-filter_complex").unwrap();
    assert!(fc.contains("[0:V:0]scale=640:480:force_original_aspect_ratio=decrease,pad=640:480:(ow-iw)/2:(oh-ih)/2,setsar=1,fps=30,format=yuv420p[v0]"));
    assert!(
        fc.contains("[1:a:0]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo[a1]")
    );
    assert!(fc.ends_with("[v0][a0][v1][a1]concat=n=2:v=1:a=1[v][a]"));
    clips[0].width = None;
    clips[0].height = None;
    clips[1].has_audio = false;
    clips[1].duration_seconds = 7.125;
    let plan = build_concat_reencode_args(&clips).unwrap();
    let fc = arg(&plan.args, "-filter_complex").unwrap();
    assert!(fc.contains("scale=1280:720:"));
    assert!(
        fc.contains("anullsrc=r=48000:cl=stereo:d=7.125,atrim=0:7.125,asetpts=PTS-STARTPTS[a1]")
    );
    clips[0].has_audio = false;
    let plan = build_concat_reencode_args(&clips).unwrap();
    assert!(
        arg(&plan.args, "-filter_complex")
            .unwrap()
            .ends_with("[v0][v1]concat=n=2:v=1:a=0[v]")
    );
    assert!(plan.args.iter().any(|a| a == "-an"));
    clips[0].has_video = false;
    clips[0].has_audio = true;
    assert!(matches!(
        build_concat_reencode_args(&clips),
        Err(AppError::Validation(_))
    ));
    clips[1].has_video = false;
    clips[1].has_audio = true;
    let plan = build_concat_reencode_args(&clips).unwrap();
    assert_eq!(plan.ext, "m4a");
    assert!(
        arg(&plan.args, "-filter_complex")
            .unwrap()
            .ends_with("[a0][a1]concat=n=2:v=0:a=1[a]")
    );
    assert!(
        plan.args.ends_with(
            &[
                "-map",
                "[a]",
                "-vn",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-movflags",
                "+faststart"
            ]
            .map(String::from)
        )
    );
}

fn assert_edit(events: &[StudioEvent], result: &StudioJobResult, kind: StudioJobKind, stage: &str) {
    assert_eq!(result.kind, kind);
    assert_eq!(result.outputs.len(), 1);
    assert!(result.total_output_bytes > 0);
    assert_eq!(result.outputs[0].size_bytes, result.total_output_bytes);
    assert!(
        matches!(events.first(),Some(StudioEvent::Started{kind:k,total_count:1,..}) if *k==kind)
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e,StudioEvent::Progress{stage:s,percent:100.,..} if s==stage))
    );
    assert!(matches!(events.last(),Some(StudioEvent::Completed{result:r,..}) if r==result));
}

#[tokio::test]
async fn native_trim_and_audio_measurement_publish_clean_outputs() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let manager = manager(root);
    let probe = media_stub(root, "studio_probe", &[]);
    let ffmpeg = media_stub(root, "studio_ffmpeg", &[]);
    let input = request(root).input_path;
    let mut events = vec![];
    let mut trim = trim_request(&input);
    trim.mode = TrimClipMode::Gif;
    trim.output_name = Some("demo.GIF".into());
    let result = manager
        .trim_media_clip(&probe, &ffmpeg, trim, |e| events.push(e))
        .await
        .unwrap();
    assert_edit(&events, &result, StudioJobKind::TrimClip, "trim_clip");
    assert_eq!(result.outputs[0].file_name, "demo.gif");
    assert_clean(&manager);

    for (file, normalize, expected) in [
        ("input.mp4", false, "single"),
        (
            "input.mp4",
            true,
            "loudnorm=I=-14:TP=-1.5:LRA=11:measured_I=-20.25:measured_TP=-3:measured_LRA=4:measured_thresh=-30:offset=0.5:linear=true:print_format=summary",
        ),
        ("silent.mp4", true, "loudnorm=I=-14:TP=-1.5:LRA=11"),
    ] {
        let path = root.join(file);
        fs::write(&path, "source").unwrap();
        let mut r = audio_request(path.to_str().unwrap());
        r.normalize_loudness = normalize;
        events.clear();
        let result = manager
            .extract_media_audio(&probe, &ffmpeg, r, |e| events.push(e))
            .await
            .unwrap();
        assert_edit(
            &events,
            &result,
            StudioJobKind::AudioExtract,
            if normalize {
                "loudnorm_pass2"
            } else {
                "audio_extract"
            },
        );
        assert_eq!(
            fs::read_to_string(&result.outputs[0].path).unwrap(),
            expected
        );
        if normalize {
            let mut progress = 0.;
            for e in &events {
                if let StudioEvent::Progress { stage, percent, .. } = e {
                    assert!(*percent >= progress);
                    match stage.as_str() {
                        "loudnorm_pass1" => assert!(*percent <= 45.),
                        "loudnorm_pass2" => assert!(*percent >= 45.),
                        _ => panic!("unexpected stage {stage}"),
                    }
                    progress = *percent;
                }
            }
            assert!(events.iter().any(|e|matches!(e,StudioEvent::Progress{stage,percent:45.,..} if stage=="loudnorm_pass1")));
        }
        assert_clean(&manager);
    }
}

fn subtitle_request(root: &Path, input: &str) -> SubtitleApplyRequest {
    let file = root.join("İstanbul'un [altyazısı], 1.ASS");
    fs::write(&file, "altyazı").unwrap();
    SubtitleApplyRequest {
        input_path: input.into(),
        subtitle_path: file.display().to_string(),
        output_dir: None,
        output_name: None,
        mode: SubtitleApplyMode::Hard,
        language: Some("TR".into()),
        job_id: Some("job".into()),
    }
}

fn concat_request(root: &Path, input: &str) -> ConcatClipsRequest {
    let other = root.join("Ömer'in klibi.mp4");
    fs::write(&other, "other").unwrap();
    ConcatClipsRequest {
        input_paths: vec![input.into(), other.display().to_string()],
        output_dir: None,
        output_name: Some("Ömer'in klibi.mp4".into()),
        mode: ConcatMode::Lossless,
        job_id: Some("job".into()),
    }
}

#[tokio::test]
async fn native_subtitles_and_concat_use_private_temp_files_and_preserve_inputs() {
    let tmp = tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let manager = manager(&root);
    let probe = media_stub(&root, "studio_probe", &[]);
    let ffmpeg = media_stub(&root, "studio_ffmpeg", &[]);
    let input = request(&root).input_path;
    for mode in [SubtitleApplyMode::Hard, SubtitleApplyMode::Soft] {
        let mut r = subtitle_request(&root, &input);
        r.mode = mode;
        let mut events = vec![];
        let result = manager
            .apply_media_subtitles(&probe, &ffmpeg, r, |e| events.push(e))
            .await
            .unwrap();
        let hard = mode == SubtitleApplyMode::Hard;
        assert_edit(
            &events,
            &result,
            StudioJobKind::SubtitleApply,
            if hard {
                "subtitle_hard"
            } else {
                "subtitle_soft"
            },
        );
        if hard {
            assert_eq!(
                fs::read_to_string(&result.outputs[0].path).unwrap(),
                "altyazı"
            );
        }
        assert_clean(&manager);
    }
    let mut r = concat_request(&root, &input);
    let other = r.input_paths[1].clone();
    for mode in [ConcatMode::Lossless, ConcatMode::Reencode] {
        r.mode = mode;
        let mut events = vec![];
        let result = manager
            .concat_media_clips(&probe, &ffmpeg, r.clone(), |e| events.push(e))
            .await
            .unwrap();
        assert_edit(&events, &result, StudioJobKind::ConcatClips, "concat_clips");
        assert_eq!(result.input_path, input);
        assert_eq!(result.output_dir, root.to_str().unwrap());
        assert_eq!(result.input_size_bytes, 11);
        assert_eq!(fs::read_to_string(&input).unwrap(), "source");
        assert_eq!(fs::read_to_string(&other).unwrap(), "other");
        if mode == ConcatMode::Lossless {
            let prefix = escape_concat_path(&root).unwrap();
            assert_eq!(result.outputs[0].file_name, "Ömer'in klibi (2).mp4");
            assert_eq!(
                fs::read_to_string(&result.outputs[0].path).unwrap(),
                format!("file '{prefix}/input.mp4'\nfile '{prefix}/Ömer'\\''in klibi.mp4'\n")
            );
        }
        assert_clean(&manager);
    }
    r.input_paths[1] = root.join("missing.mp4").display().to_string();
    assert!(
        manager
            .concat_media_clips(&probe, &ffmpeg, r, |_| {})
            .await
            .is_err()
    );
    assert_clean(&manager);
}

#[tokio::test]
async fn private_working_directory_cannot_be_used_for_final_output() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let manager = manager(root);
    let probe = media_stub(root, "studio_probe", &[]);
    let ffmpeg = media_stub(root, "studio_ffmpeg", &[]);
    let input = request(root).input_path;
    let mut sub = subtitle_request(root, &input);
    sub.output_dir = Some(root.join("studio-tmp/job").display().to_string());
    let mut concat = concat_request(root, &input);
    concat.output_dir = Some(root.join("studio-tmp/job/output").display().to_string());
    for work in [Work::SubtitleApply(sub), Work::ConcatClips(concat)] {
        assert!(matches!(
            manager.run(&probe, &ffmpeg, work, |_| {}).await,
            Err(AppError::Validation(_))
        ));
        assert_clean(&manager);
    }
}

#[tokio::test]
async fn cancelling_each_edit_removes_partial_output_and_private_files() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let manager = manager(root);
    let probe = media_stub(root, "studio_probe", &[]);
    let ffmpeg = media_stub(root, "studio_ffmpeg_slow", &[&root.join("marker")]);
    let input = request(root).input_path;
    let mut audio = audio_request(&input);
    audio.normalize_loudness = true;
    for work in [
        Work::TrimClip(trim_request(&input)),
        Work::AudioExtract(audio),
        Work::SubtitleApply(subtitle_request(root, &input)),
        Work::ConcatClips(concat_request(root, &input)),
    ] {
        let mut cancelled = false;
        let result = tokio::time::timeout(
            Duration::from_secs(15),
            manager.run(&probe, &ffmpeg, work, |e| match e {
                StudioEvent::Progress { stage, .. } => {
                    let dir = root.join("studio-tmp/job");
                    match stage.as_str() {
                        "subtitle_hard" => {
                            assert_eq!(fs::read_to_string(dir.join("sub.ass")).unwrap(), "altyazı")
                        }
                        "concat_clips" => assert!(dir.join("concat.txt").is_file()),
                        "trim_clip" | "loudnorm_pass1" => {}
                        _ => panic!("unexpected stage {stage}"),
                    }
                    assert!(manager.cancel_job("job").unwrap());
                }
                StudioEvent::Cancelled { .. } => cancelled = true,
                _ => {}
            }),
        )
        .await
        .unwrap();
        assert!(matches!(result, Err(AppError::Cancelled)));
        assert!(cancelled);
        assert!(!root.join("input (2).mp4").exists());
        assert!(!root.join("input.mp3").exists());
        assert!(!root.join("Ömer'in klibi (2).mp4").exists());
        assert_clean(&manager);
    }
}

#[test]
fn edit_ipc_uses_snake_case_and_omits_unset_options() {
    use serde_json::{json, to_value};
    assert_eq!(
        to_value([
            StudioJobKind::TrimClip,
            StudioJobKind::AudioExtract,
            StudioJobKind::SubtitleApply,
            StudioJobKind::ConcatClips
        ])
        .unwrap(),
        json!([
            "trim_clip",
            "audio_extract",
            "subtitle_apply",
            "concat_clips"
        ])
    );
    assert_eq!(
        to_value([
            TrimClipMode::Lossless,
            TrimClipMode::Reencode,
            TrimClipMode::Gif,
            TrimClipMode::Webp,
            TrimClipMode::Snapshot
        ])
        .unwrap(),
        json!(["lossless", "reencode", "gif", "webp", "snapshot"])
    );
    assert_eq!(
        to_value([
            AudioExtractFormat::Mp3,
            AudioExtractFormat::Opus,
            AudioExtractFormat::Flac,
            AudioExtractFormat::M4a,
            AudioExtractFormat::Wav
        ])
        .unwrap(),
        json!(["mp3", "opus", "flac", "m4a", "wav"])
    );
    let sub = json!({"input_path":"a.mp4","subtitle_path":"tr.ass","mode":"soft","language":"tur"});
    let concat = json!({"input_paths":["a.mp4","b.mp4"],"mode":"reencode","job_id":"join"});
    assert_eq!(
        to_value(serde_json::from_value::<SubtitleApplyRequest>(sub.clone()).unwrap()).unwrap(),
        sub
    );
    assert_eq!(
        to_value(serde_json::from_value::<ConcatClipsRequest>(concat.clone()).unwrap()).unwrap(),
        concat
    );
}
