//! Native test double for yt-dlp, ffmpeg and ffplay. Preserve argv boundaries and CRLF on Windows.
use std::{env, fs, io};

fn main() {
    let exe = env::current_exe().unwrap();
    let args: Vec<_> = env::args().skip(1).collect();
    match args[0].as_str() {
        "--dump-single-json" => print!(
            "{}",
            fs::read_to_string(exe.with_extension("json")).unwrap()
        ),
        "-v" => print!("{}", args.join("\0")),
        "-window_title" => {
            let mut record = args.join("\0");
            if args.last().unwrap() == "pipe:0" {
                record.push_str("\0\0");
                record.push_str(&io::read_to_string(io::stdin()).unwrap());
            }
            let tmp = exe.with_extension("tmp");
            fs::write(&tmp, record).unwrap();
            fs::rename(tmp, exe.with_extension("log")).unwrap();
        }
        _ => panic!("Unexpected invocation"),
    }
}
