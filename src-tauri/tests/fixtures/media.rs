//! Native media CLI responses. Each test supplies its own input files next to the executable.
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;
use std::{fs, process, thread};

fn fail(message: &str) -> ! {
    eprintln!("ERROR: {message}");
    process::exit(1);
}

fn print_file(path: &str) -> io::Result<()> {
    print!("{}", fs::read_to_string(path)?);
    io::stdout().flush()
}

fn progress() {
    eprintln!(
        "RPM_DL|downloading|1048576|2097152|NA|50.0%|1048576.0|1.00MiB/s|1|00:01|2|4|Demo Track.mp4"
    );
}

pub fn run(exe: &Path, args: &[String]) -> io::Result<()> {
    let inputs = fs::read_to_string(exe.with_extension("inputs"))?;
    let files: Vec<_> = inputs.lines().collect();
    let mode = exe.file_stem().unwrap().to_str().unwrap();
    let url = args.last().map(String::as_str).unwrap_or_default();
    let has = |flag| args.iter().any(|a| a == flag);
    match mode {
        "speech_ffmpeg" | "whisper-cli" => {
            let action = files.first().copied().unwrap_or_default();
            fs::write(exe.with_extension("args"), args.join("\n"))?;
            if action == "sleep" {
                super::write_atomic(
                    exe.with_extension("pid").to_str().unwrap(),
                    &process::id().to_string(),
                )?;
                thread::sleep(super::SLEEP);
            }
            if mode == "speech_ffmpeg" {
                if action == "mute" {
                    fail("Stream map '0:a:0' matches no streams.");
                }
                let seconds = if action == "long" { 43201 } else { 2 };
                return fs::File::create(url)?.set_len(44 + 32000 * seconds);
            }
            let base = &args[args.iter().position(|s| s == "-of").unwrap() + 1];
            assert!(Path::new(&format!("{base}.wav")).is_file());
            assert!(Path::new(&args[1]).is_file() && Path::new(url).is_file());
            for percent in [16, 10, 78, 100] {
                eprintln!("whisper_print_progress_callback: progress =  {percent}%");
            }
            let text: &[u8] = match action {
                "empty" => b"",
                "bom" => "\u{feff}1\n00:00:00,000 --> 00:00:01,000\nÇığ\n".as_bytes(),
                "broken" => b"1\n00:00:00,000 --> 00:00:01,000\nhello\xff world\n",
                "cue" => b"1\n00:00:00,000 --> 00:00:01,000\n[Music]\n",
                _ => "1\n00:00:00,000 --> 00:00:01,000\nÇığ\n".as_bytes(),
            };
            fs::write(format!("{base}.srt"), text)?;
            fs::write(format!("{base}.json"), r#"{"result":{"language":"tr"}}"#)
        }
        "studio_probe" => {
            assert_eq!(
                &args[..7],
                [
                    "-v",
                    "error",
                    "-print_format",
                    "json",
                    "-show_format",
                    "-show_streams",
                    "-show_chapters"
                ]
            );
            assert!(Path::new(url).is_absolute() && Path::new(url).is_file());
            if let Some(file) = files.first() {
                return print_file(file);
            }
            println!(
                "{}",
                r#"{"format":{"duration":"60"},"streams":[{"codec_type":"video","codec_name":"h264","width":1280,"height":720},{"codec_type":"audio","codec_name":"aac"}],"chapters":[{"start_time":"0","end_time":20,"tags":{"title":"One"}},{"start_time":20,"end_time":"60","tags":{"title":"Two"}}]}"#
            );
            Ok(())
        }
        "studio_ffmpeg" | "studio_ffmpeg_slow" | "studio_ffmpeg_hw_fail" => {
            if has("-encoders") {
                assert_eq!(args, ["-hide_banner", "-encoders"]);
                println!(" V....D h264_nvenc NVIDIA\n V..... h264_qsv Intel\n V..... h264_amf AMD");
                return Ok(());
            }
            let value = |key| args.windows(2).find(|a| a[0] == key).map(|a| a[1].as_str());
            assert_eq!(value("-progress"), Some("pipe:1"));
            assert!(has("-nostats"));
            let pass = value("-pass");
            if let Some(prefix) = value("-passlogfile") {
                let log = format!("{prefix}-0.log");
                match pass {
                    Some("1") => fs::write(log, "pass one")?,
                    Some("2") => assert_eq!(fs::read_to_string(log)?, "pass one"),
                    _ => fail("bad pass"),
                }
            }
            if value("-f") == Some("null") && has("-af") {
                assert_eq!(value("-v"), Some("info"));
                assert_eq!(url, if cfg!(windows) { "NUL" } else { "/dev/null" });
                assert!(value("-af").unwrap().ends_with(":print_format=json"));
                for _ in 0..300 {
                    eprintln!("input stream metadata");
                }
                let input = value("-i").unwrap();
                let level = if input.ends_with("silent.mp4") { "-inf" } else { "-20.25" };
                eprintln!("{{\n\"input_i\":\"{level}\",\n\"input_tp\":-3,\n\"input_lra\":4,\n\"input_thresh\":-30,\n\"target_offset\":0.5\n}}");
                for _ in 0..40 {
                    eprintln!("trailing diagnostic");
                }
            } else if pass != Some("1") {
                if has("-frames:v")
                    && let Some(log) = files.first()
                {
                    let retry = has("-vf");
                    let mut calls = fs::OpenOptions::new().append(true).create(true).open(log)?;
                    writeln!(
                        calls,
                        "{} {}",
                        value("-ss").unwrap(),
                        value("-vf").unwrap_or("normal")
                    )?;
                    let input = Path::new(value("-i").unwrap())
                        .file_stem()
                        .unwrap()
                        .to_str()
                        .unwrap();
                    match (input, retry) {
                        ("fail", false) | ("retry_fail", true) => fail("snapshot error"),
                        ("missing", false) => return fs::remove_file(url),
                        ("cancel", false) => {
                            println!("progress=end");
                            return Ok(());
                        }
                        ("always_empty", _) | ("empty" | "retry_fail", false) => return Ok(()),
                        _ => return fs::write(url, "frame"),
                    }
                }
                assert!(url.contains(".part.") && Path::new(url).is_file());
                let mut content = pass.unwrap_or("single").to_string();
                if let Some(filter) = value("-af") {
                    assert_eq!(args.iter().filter(|s| *s == "-af").count(), 1);
                    if filter.starts_with("loudnorm=") {
                        assert_eq!(value("-ar"), Some("48000"));
                    }
                    content = filter.to_string();
                }
                if has("-c:s") {
                    let sub = args.windows(2).filter(|a| a[0] == "-i").nth(1).unwrap();
                    let path = Path::new(&sub[1]);
                    assert!(path.is_absolute());
                    assert!(path.ancestors().nth(2).unwrap().ends_with("studio-tmp"));
                    assert!(matches!(
                        path.file_name().unwrap().to_str().unwrap(),
                        "sub.srt" | "sub.ass" | "sub.vtt"
                    ));
                    content = fs::read_to_string(path)?;
                }
                if let Some(filter) = value("-vf")
                    && let Some((_, name)) = filter.split_once(",subtitles=")
                {
                    assert!(matches!(name, "sub.srt" | "sub.ass" | "sub.vtt"));
                    assert!(std::env::current_dir()?.parent().unwrap().ends_with("studio-tmp"));
                    content = fs::read_to_string(name)?;
                }
                if value("-f") == Some("concat") {
                    let list = Path::new(value("-i").unwrap());
                    assert!(list.ends_with("concat.txt"));
                    assert!(list.ancestors().nth(2).unwrap().ends_with("studio-tmp"));
                    content = fs::read_to_string(list)?;
                }
                fs::write(url, content)?;
            }
            if mode == "studio_ffmpeg_hw_fail" {
                assert_eq!(value("-c:v"), Some("h264_nvenc"));
                fail("hardware unavailable")
            }
            println!("out_time_us=10000000\nspeed=2.0x\nprogress=continue");
            io::stdout().flush()?;
            if mode == "studio_ffmpeg_slow" && pass != Some("1") {
                let child = super::spawn_sleeper()?;
                super::write_atomic(files[0], &format!("{} {}", process::id(), child.id()))?;
                thread::sleep(super::SLEEP);
            }
            println!("progress=end");
            Ok(())
        }
        "player" => super::write_atomic(files[0], &args.join(" ")),
        "info" | "done" => print_file(files[0]),
        "partial" | "partial_long" | "exit_two" | "partial_lock" | "no_errors" => {
            print_file(files[0])?;
            println!("ERROR: stdout is not stderr");
            eprintln!("warning: ERROR: embedded");
            if mode == "no_errors" {
                process::exit(1);
            }
            if mode == "partial_lock" {
                fail("Could not copy Chrome cookie database.")
            }
            eprintln!("\x1b[31mERROR:\x1b[0m unavailable");
            if mode == "partial_long" {
                for _ in 0..520 {
                    eprintln!("diagnostic");
                }
            }
            eprintln!("ERROR: private video");
            process::exit(if mode == "exit_two" { 2 } else { 1 });
        }
        "empty" => Ok(()),
        "ipc" if has("--yes-playlist") => print_file(files[1]),
        "ipc" if url.starts_with("ytsearch") => print_file(files[2]),
        "ipc" if has("--dump-single-json") => print_file(files[3]),
        "preview" if has("--dump-single-json") => {
            print_file(files[if url.contains("split1") { 1 } else { 2 }])
        }
        "demo" | "ipc" | "preview" | "channel" => {
            eprintln!("[youtube] Extracting URL");
            if mode == "demo" {
                progress();
            } else {
                eprintln!(
                    "RPM_DL|downloading|262144|524288|NA|50.0%|262144.0|256.00KiB/s|1|00:01|1|2|Channel Video.mp4"
                );
            }
            eprintln!("RPM_PP|started|Merger|Demo Track.mp4");
            eprintln!("RPM_PP|finished|Merger|Demo Track.mp4");
            print_file(files[0])
        }
        "speech_video" => {
            if has("--flat-playlist") {
                return print_file(files[0]);
            }
            let id = url.rsplit('=').next().unwrap();
            if has("--dump-single-json") {
                let extra = match id {
                    "none" => "",
                    "live" => r#","live_status":"is_live""#,
                    "soon" => r#","live_status":"is_upcoming""#,
                    "long" => r#","duration":43200.1"#,
                    _ => r#","subtitles":{"en":[{}]}"#,
                };
                println!(r#"{{"id":"{id}","language":"de-DE"{extra}}}"#);
                return Ok(());
            }
            let output = &args[args.iter().position(|s| s == "-o").unwrap() + 1];
            if has("--write-subs") {
                match id {
                    "missing" => return Ok(()),
                    "failed" => {
                        writeln!(
                            fs::OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(exe.with_extension("attempts"))?,
                            "retry"
                        )?;
                        fail("subtitle failed");
                    }
                    "locked" => fail("Could not copy Chrome cookie database."),
                    _ => {}
                }
                let body = if id == "empty" { "" } else { "Hello" };
                return fs::write(
                    Path::new(output).with_file_name(format!("{id}.en.vtt")),
                    format!("WEBVTT\n\n00:00:01.000 --> 00:00:02.000\n{body}\n"),
                );
            }
            assert!(has("--no-playlist") && has("ba/b") && has("lang,abr~64") && !has("-x"));
            fs::write(output, "audio")?;
            fs::write(exe.with_extension("audio"), output)?;
            if files.len() > 1 {
                super::write_atomic(
                    exe.with_extension("pid").to_str().unwrap(),
                    &process::id().to_string(),
                )?;
                thread::sleep(super::SLEEP);
            }
            Ok(())
        }
        "subtitles" | "transcript" => {
            if has("--flat-playlist") {
                return print_file(files[0]);
            }
            if has("--write-subs") || has("--write-auto-subs") {
                let output = args.windows(2).find(|pair| pair[0] == "-o").unwrap();
                let filename = if mode == "subtitles" {
                    "vid1.tr.vtt"
                } else {
                    "tv1.en.vtt"
                };
                fs::copy(files[1], Path::new(&output[1]).with_file_name(filename))?;
                return Ok(());
            }
            print_file(files[2])
        }
        "archive" => {
            let path = &args
                .windows(2)
                .find(|pair| pair[0] == "--download-archive")
                .unwrap()[1];
            fs::write(path, "youtube old\n")?;
            eprintln!("[download] old has already been recorded in the archive");
            println!("[download] other has already been recorded in the archive");
            Ok(())
        }
        "edge" => fail("Could not copy Edge cookie database."),
        "chrome" => fail("Could not copy Chrome cookie database."),
        "proxy" => fail("failed via http://alice:secret@localhost:8000"),
        "slow" => {
            progress();
            thread::sleep(super::SLEEP);
            Ok(())
        }
        "extract" => {
            eprintln!("RPM_PP|started|ExtractAudio|{}", files[0]);
            eprintln!("[ExtractAudio] Destination: {}", files[1]);
            eprintln!("RPM_PP|finished|ExtractAudio|{}", files[0]);
            Ok(())
        }
        "retry" | "cookie_retry" => {
            if Path::new(files[0]).exists() {
                return print_file(files[1]);
            }
            fs::write(files[0], "1")?;
            if mode == "cookie_retry" {
                fail("Could not copy Chrome cookie database.")
            }
            if let Some(first) = files.get(2) {
                print_file(first)?;
            }
            fail("ffmpeg exited with code 4294967158")
        }
        // files: list entries (one JSON per line), completed download, subtitle, video info, call log
        "watch" => {
            let mut log = fs::OpenOptions::new().append(true).create(true).open(files[4])?;
            writeln!(log, "{}", args.join(" "))?;
            if let Some(items) = args.windows(2).find(|a| a[0] == "--playlist-items") {
                let Ok(entries) = fs::read_to_string(files[0]) else {
                    fail("Unable to download webpage: HTTP Error 500");
                };
                // The old form of a channel address leads to its tabs.
                let tabs = Path::new(files[0]).with_extension("txt.tabs").exists();
                if tabs && url.ends_with("/DemoChannel") {
                    println!(r#"{{"channel_id":"UCdemo","entries":[{{"entries":[]}}]}}"#);
                    return Ok(());
                }
                // A single video from the list. Its page tells more than the list does.
                let quoted = format!(r#""url":"{url}""#);
                if let Some(entry) = entries.lines().find(|line| line.contains(&quoted)) {
                    println!("{}", entry.replace("page_live_status", "live_status"));
                    return Ok(());
                }
                if entries == "slow" {
                    thread::sleep(super::SLEEP);
                }
                let limit = items[1].strip_prefix("1:").unwrap().parse().unwrap();
                let entries: Vec<_> = entries.lines().take(limit).collect();
                println!(r#"{{"title":"Demo - Videos","entries":[{}]}}"#, entries.join(","));
                return Ok(());
            }
            if has("--write-subs") || has("--write-auto-subs") {
                if !Path::new(files[2]).exists() {
                    fail("Unable to download video subtitles for 'en': HTTP Error 429: Too Many Requests");
                }
                let output = args.windows(2).find(|pair| pair[0] == "-o").unwrap();
                fs::copy(files[2], Path::new(&output[1]).with_file_name("new1.en.vtt"))?;
                return Ok(());
            }
            print_file(files[if has("--dump-single-json") { 3 } else { 1 }])
        }
        "flaky" => {
            if url.contains("flaky") {
                let calls = fs::read_to_string(files[1]).unwrap_or_default() + "x";
                fs::write(files[1], &calls)?;
                if url.contains("always") || calls.len() < 3 {
                    fail("unable to download video data: HTTP Error 503: Service Unavailable");
                }
            }
            print_file(files[0])
        }
        "private" => {
            writeln!(
                fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(files[0])?,
                "call"
            )?;
            println!("[youtube] Downloading: Why FFmpeg timed out on my server");
            fail("Video unavailable. This video is private.")
        }
        "parallel" | "tree" | "stop" | "clear" => {
            let id = process::id();
            match mode {
                "parallel" => {
                    let stats = Path::new(files[1]);
                    let slot = stats.join(format!("active_{id}.tmp"));
                    fs::write(&slot, "1")?;
                    thread::sleep(Duration::from_millis(120));
                    let count = stats
                        .read_dir()?
                        .flatten()
                        .filter(|f| f.file_name().to_string_lossy().starts_with("active_"))
                        .count();
                    fs::write(stats.join(format!("sample_{id}.txt")), count.to_string())?;
                    progress();
                    thread::sleep(Duration::from_millis(220));
                    fs::remove_file(slot)?;
                }
                "tree" if url.contains("slow") || url.contains("removable") => {
                    let mut child = super::spawn_sleeper()?;
                    super::write_atomic(files[1], &format!("{id},{}", child.id()))?;
                    progress();
                    child.wait()?;
                }
                "tree" => thread::sleep(Duration::from_millis(250)),
                "stop" if url.contains("sleepy") => {
                    fs::write(files[1], "1")?;
                    thread::sleep(super::SLEEP);
                }
                "stop" if Path::new(files[2]).exists() => fail("simulated transient failure"),
                "clear" if url.contains("hold") => {
                    fs::write(files[1], "1")?;
                    progress();
                    thread::sleep(super::SLEEP);
                }
                _ => {}
            }
            eprintln!(
                "RPM_DL|downloading|524288|524288|NA|100.0%|262144.0|256.00KiB/s|0|00:00|2|2|queued_sample.mp4"
            );
            eprintln!("RPM_PP|started|Merger|queued_sample.mp4");
            let path = files[0].replace('\\', "\\\\");
            println!(
                r#"RPM_DONE:{{"title":"Title {url}","ext":"mp4","webpage_url":"{url}","filepath":"{path}"}}"#
            );
            Ok(())
        }
        _ => panic!("unknown media fixture {mode}"),
    }
}
