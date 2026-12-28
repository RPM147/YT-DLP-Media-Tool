use super::*;
use crate::process::{fixtures::media_stub, job_object::is_process_alive};
use crate::tools::updater::tests::{build_test_zip, spawn_mock_http_server};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tempfile::TempDir;

fn manager() -> (TempDir, SpeechManager) {
    let dir = tempfile::tempdir().unwrap();
    let mut m = SpeechManager::new(&dir.path().join("Çağrı-日本語"), Arc::default());
    m.system = Some(dir.path().join("system"));
    m.free_space = |_| None;
    (dir, m)
}

fn assert_clean(m: &SpeechManager) {
    let tmp = m.root.join("tmp");
    assert!(!tmp.exists() || fs::read_dir(tmp).unwrap().next().is_none());
}

async fn serve(m: &mut SpeechManager, hostile: bool) {
    let names: Vec<_> = BINARIES.iter().map(|s| format!("Release/{s}")).collect();
    let mut entries: Vec<_> = names
        .iter()
        .map(|s| (s.as_str(), b"ok".as_slice()))
        .collect();
    if hostile {
        entries.remove(0);
    }
    entries.extend([
        ("Release/../../whisper-cli.exe", b"bad".as_slice()),
        ("release/WHISPER-CLI.exe", b"bad"),
        ("Release/ggml-other.dll", b"bad"),
        ("Release/main.exe", b"bad"),
        ("Release/sub/whisper-cli.exe", b"bad"),
    ]);
    let zip = build_test_zip(&entries);
    let a = &mut m.assets;
    let mut routes = std::collections::HashMap::new();
    for (file, body) in [
        (&mut a.engine, zip),
        (&mut a.vad, vec![1]),
        (&mut a.large, vec![2; 300_000]),
        (&mut a.small, vec![3; 10]),
    ] {
        file.size = body.len() as u64;
        file.sha256 = hex::encode(Sha256::digest(&body));
        routes.insert(
            format!("/{}", file.name),
            (200, "application/octet-stream".into(), body),
        );
    }
    let (base, _server) = spawn_mock_http_server(routes).await;
    for file in [&mut a.engine, &mut a.vad, &mut a.large, &mut a.small] {
        file.url = format!("{base}/{}", file.name);
    }
}

#[tokio::test]
async fn installs_only_missing_files_then_removes_shared_files_last() {
    let (_dir, mut m) = manager();
    serve(&mut m, false).await;
    let mut events = vec![];
    let (install, concurrent) = tokio::join!(
        biased;
        m.install(SpeechModel::Large, |e| {
            assert_eq!(m.status().unwrap().installing, Some(SpeechModel::Large));
            assert!(m.remove(SpeechModel::Small).is_err());
            events.push(e);
        }),
        m.install(SpeechModel::Small, |_| panic!("second install started")),
    );
    install.unwrap();
    assert!(concurrent.unwrap_err().to_string().contains("running"));
    let a = &mut m.assets;
    let total = a.engine.size + a.vad.size + a.large.size;
    assert!(events.iter().all(|e| e.total == total));
    assert!(events.windows(2).all(|p| p[0].received <= p[1].received));
    assert_eq!(events.last().unwrap().received, total);
    assert_eq!(events.iter().filter(|e| e.verifying).count(), 3);
    assert_eq!(
        fs::read_dir(m.root.join(ENGINE)).unwrap().count(),
        BINARIES.len()
    );
    assert_eq!(fs::read(m.root.join(ENGINE).join(CLI)).unwrap(), b"ok");
    a.engine.url.clear();
    a.vad.url.clear();
    a.large.url.clear();
    m.install(SpeechModel::Large, |_| panic!()).await.unwrap();
    m.install(SpeechModel::Small, |e| assert_eq!(e.total, 10))
        .await
        .unwrap();
    assert!(m.status().unwrap().models.iter().all(|s| s.installed));
    m.remove(SpeechModel::Large).unwrap();
    assert!(m.status().unwrap().models[1].installed);
    m.remove(SpeechModel::Small).unwrap();
    assert!(!m.has_engine() && !m.assets.vad.present(&m.root));
    assert_clean(&m);
}

#[tokio::test]
async fn failures_cancel_shutdown_and_low_space_leave_no_files() {
    for case in [
        "hash", "size", "http", "cancel", "space", "hostile", "shutdown",
    ] {
        let (_dir, mut m) = manager();
        serve(&mut m, case == "hostile").await;
        match case {
            "hash" => m.assets.large.sha256.clear(),
            "size" => m.assets.large.size += 1,
            "http" => m.assets.large.url.push_str(".missing"),
            "space" => m.free_space = |_| Some(200 * 1024 * 1024),
            _ => {}
        }
        let result = m
            .install(SpeechModel::Large, |e| {
                assert_ne!(case, "space");
                if e.file == m.assets.large.name
                    && !e.verifying
                    && e.received > m.assets.engine.size + m.assets.vad.size
                {
                    if case == "cancel" {
                        assert!(m.cancel_install());
                    }
                    if case == "shutdown" {
                        m.shutdown();
                    }
                }
            })
            .await
            .unwrap_err();
        assert_eq!(
            result.code(),
            match case {
                "hash" => "CHECKSUM_MISMATCH",
                "cancel" | "shutdown" => "CANCELLED",
                "space" => "VALIDATION_ERROR",
                "hostile" => "ARCHIVE_ERROR",
                _ => "NETWORK_ERROR",
            },
            "{case}: {result}"
        );
        assert!(m.status().unwrap().installing.is_none());
        assert!(!m.root.join(ENGINE).exists() && !m.root.join("models").exists());
        assert_clean(&m);
    }
}

#[test]
fn startup_sweeps_only_speech_work() {
    let (dir, m) = manager();
    let tmp = m.root.join("tmp/staging");
    fs::create_dir_all(&tmp).unwrap();
    fs::write(tmp.join("engine.part"), "").unwrap();
    let keep = dir.path().join("other.part");
    fs::write(&keep, "").unwrap();
    let next = SpeechManager::new(m.root.parent().unwrap(), Arc::default());
    assert_clean(&next);
    assert!(keep.exists());
}

struct Fixture {
    m: SpeechManager,
    ffmpeg: PathBuf,
    cli: PathBuf,
    input: PathBuf,
    _dir: TempDir,
}
impl Fixture {
    fn new() -> Self {
        let (dir, mut m) = manager();
        let system = m.system.as_ref().unwrap();
        fs::create_dir(system).unwrap();
        for dll in RUNTIME {
            fs::write(system.join(dll), "").unwrap();
        }
        fs::create_dir_all(m.root.join(ENGINE)).unwrap();
        fs::create_dir_all(m.root.join("models")).unwrap();
        for asset in [&mut m.assets.small, &mut m.assets.vad] {
            asset.size = 1;
            fs::write(m.root.join("models").join(asset.name), [1]).unwrap();
        }
        let cli = media_stub(&m.root.join(ENGINE), "whisper-cli", &[]);
        let ffmpeg = media_stub(dir.path(), "speech_ffmpeg", &[]);
        let input = dir.path().join("映像.mp4");
        fs::write(&input, "").unwrap();
        Self {
            m,
            ffmpeg,
            cli,
            input,
            _dir: dir,
        }
    }
    async fn run(&self, token: CancellationToken) -> AppResult<Option<SpeechResult>> {
        self.m
            .transcribe(&self.input, None, &self.ffmpeg, token, |_| {})
            .await
    }
}

#[tokio::test]
async fn exact_ascii_paths_fallback_progress_and_result_lifetime() {
    let f = Fixture::new();
    let mut events = vec![];
    let result =
        f.m.transcribe(
            &f.input,
            Some("TR-tr"),
            &f.ffmpeg,
            CancellationToken::new(),
            |p| events.push(p),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(events, [0, 10, 24, 80, 99, 100]);
    assert_eq!(result.language, "tr");
    assert!(
        fs::read_to_string(&result.srt_path)
            .unwrap()
            .contains("Çığ")
    );
    let args = fs::read_to_string(f.cli.with_extension("args")).unwrap();
    assert!(args.is_ascii());
    let base = format!(
        "tmp/{}/a",
        result
            .srt_path
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
    );
    let threads = (std::thread::available_parallelism().map_or(1, usize::from) / 2).clamp(1, 16);
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        [
            "-m",
            "models/ggml-small-q5_1.bin",
            "-f",
            &format!("{base}.wav"),
            "-l",
            "tr",
            "-t",
            &threads.to_string(),
            "-osrt",
            "-oj",
            "-of",
            &base,
            "-pp",
            "--vad",
            "-vm",
            "models/ggml-silero-v6.2.0.bin"
        ]
    );
    let convert = fs::read_to_string(f.ffmpeg.with_extension("args")).unwrap();
    assert!(
        convert
            .contains("-map\n0:a:0\n-vn\n-sn\n-dn\n-ar\n16000\n-ac\n1\n-c:a\npcm_s16le\n-t\n43201")
    );
    drop(result);
    assert_clean(&f.m);
    fs::write(f.cli.with_extension("inputs"), "empty").unwrap();
    assert!(f.run(CancellationToken::new()).await.unwrap().is_none());
    assert_clean(&f.m);
}

#[tokio::test]
async fn checks_known_wav_space_and_rechecks_runtime_after_conversion() {
    let mut f = Fixture::new();
    let mut pcm = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0".to_vec();
    pcm.resize(28, 0);
    pcm.extend_from_slice(&32000u32.to_le_bytes());
    pcm.extend_from_slice(b"\x02\0\x10\0data\x02\0\0\0\0\0");
    fs::write(&f.input, pcm).unwrap();
    f.m.free_space = |_| Some(45);
    let error = f.run(CancellationToken::new()).await.unwrap_err();
    assert!(error.to_string().contains("free space"));
    assert!(!f.ffmpeg.with_extension("args").exists());
    f.m.free_space = |_| Some(46);
    let error =
        f.m.transcribe(&f.input, None, &f.ffmpeg, CancellationToken::new(), |p| {
            if p == 10 {
                fs::remove_file(f.m.system.as_ref().unwrap().join(RUNTIME[0])).unwrap();
            }
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains(RUNTIME[0]));
    assert!(!f.cli.with_extension("args").exists());
    assert_clean(&f.m);
}

#[tokio::test]
async fn rejects_missing_runtime_no_audio_overlong_and_missing_install() {
    let f = Fixture::new();
    for (action, error) in [("long", "12 hours"), ("mute", "no audio")] {
        fs::write(f.ffmpeg.with_extension("inputs"), action).unwrap();
        assert!(
            f.run(CancellationToken::new())
                .await
                .unwrap_err()
                .to_string()
                .contains(error)
        );
        assert_clean(&f.m);
    }
    for dll in RUNTIME {
        let path = f.m.system.as_ref().unwrap().join(dll);
        fs::remove_file(&path).unwrap();
        assert_eq!(f.m.status().unwrap().runtime_missing, [dll]);
        assert!(
            f.run(CancellationToken::new())
                .await
                .unwrap_err()
                .to_string()
                .contains(dll)
        );
        fs::write(path, "").unwrap();
    }
    assert!(!f.cli.with_extension("args").exists());
    f.m.remove(SpeechModel::Small).unwrap();
    assert_eq!(
        f.run(CancellationToken::new()).await.unwrap_err().code(),
        "SPEECH_NOT_INSTALLED"
    );
}

#[tokio::test]
async fn cancellation_reaps_each_step_and_waiters_are_cancellable() {
    for step in ["ffmpeg", "whisper", "shutdown"] {
        let f = Fixture::new();
        let exe = if step == "ffmpeg" { &f.ffmpeg } else { &f.cli };
        fs::write(exe.with_extension("inputs"), "sleep").unwrap();
        let cancel = CancellationToken::new();
        let stop = async {
            let pid = tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if let Ok(pid) = fs::read_to_string(exe.with_extension("pid")) {
                        break pid.parse::<u32>().unwrap();
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert!(is_process_alive(pid));
            assert!(f.m.remove(SpeechModel::Small).is_err());
            let waiting = CancellationToken::new();
            let second = f.run(waiting.clone());
            tokio::pin!(second);
            assert!(
                tokio::time::timeout(Duration::from_millis(50), &mut second)
                    .await
                    .is_err()
            );
            assert_eq!(fs::read_dir(f.m.root.join("tmp")).unwrap().count(), 1);
            waiting.cancel();
            assert!(matches!(second.await, Err(AppError::Cancelled)));
            if step == "shutdown" {
                f.m.shutdown();
            } else {
                cancel.cancel();
            }
            pid
        };
        let (out, pid) = tokio::join!(f.run(cancel.clone()), stop);
        assert!(matches!(out, Err(AppError::Cancelled)));
        assert!(!is_process_alive(pid));
        assert_clean(&f.m);
    }
}

#[tokio::test]
async fn broken_utf8_in_srt_preserves_surrounding_text() {
    let f = Fixture::new();
    fs::write(f.cli.with_extension("inputs"), "broken").unwrap();
    let result = f.run(CancellationToken::new()).await.unwrap().unwrap();
    assert!(
        fs::read_to_string(&result.srt_path)
            .unwrap()
            .contains("hello\u{fffd} world")
    );
}

mod studio;
mod transcripts;
