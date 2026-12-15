//! Native subprocesses for testing process trees, streams and detached pipelines.
use std::io::{self, Write};
use std::process::{self, Command, Stdio};
use std::time::Duration;
use std::{env, fs, thread};

const SLEEP: Duration = Duration::from_secs(60);

fn write_atomic(path: &str, text: &str) -> io::Result<()> {
    let tmp = format!("{path}.tmp");
    fs::write(&tmp, text)?;
    fs::rename(tmp, path)
}

mod media;

fn spawn_sleeper() -> io::Result<process::Child> {
    let mut child = Command::new(env::current_exe()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        child.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    child
        .arg("sleep")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let exe = env::current_exe()?;
    if args.first().is_none_or(|arg| arg != "sleep") && exe.with_extension("inputs").is_file() {
        return media::run(&exe, &args);
    }
    match args[0].as_str() {
        "tree" => {
            let grandchild = spawn_sleeper()?;
            println!("PARENT_PID={}", process::id());
            println!("GRANDCHILD_PID={}", grandchild.id());
            io::stdout().flush()?;
            thread::sleep(SLEEP);
        }
        "sleep" => thread::sleep(SLEEP),
        "-version" | "--version" => println!("stub version 1.0"),
        "echo-both" => {
            println!("hello-out");
            eprintln!("hello-err");
        }
        "exit" => process::exit(args[1].parse().expect("exit code")),
        "lossy-utf8" => {
            io::stdout().write_all(&[0x61, 0xFF, 0xFE, 0x62, 0x0A])?;
            io::stdout().flush()?;
        }
        "write-marker" => write_atomic(&args[1], &args[2])?,
        "burst" => {
            for i in 1..=args[1].parse::<usize>().expect("line count") {
                println!("line-{i}");
            }
            io::stdout().flush()?;
        }
        "pipe-producer" => {
            write_atomic(&args[1], &process::id().to_string())?;
            println!("split-mux-ok");
            io::stdout().flush()?;
            thread::sleep(SLEEP);
        }
        "pipe-consumer" => {
            let mut line = String::new();
            io::stdin().read_line(&mut line)?;
            write_atomic(&args[1], line.trim_end_matches(['\r', '\n']))?;
        }
        other => panic!("unexpected subcommand: {other}"),
    }
    Ok(())
}
