//! Shared between the library tests and the integration test binary.
use crate::process::{ProcessSpec, run_command_capture};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub fn compile_stub(source: &str, exe: &Path) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(source);
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let spec = ProcessSpec::new(rustc).args([
        "--edition=2024",
        "-C",
        "debuginfo=0",
        source.to_str().unwrap(),
        "-o",
        exe.to_str().unwrap(),
    ]);
    // Both synchronous tests and tests already inside a Tokio runtime use these fixtures.
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let output = rt.block_on(run_command_capture(&spec, None)).unwrap();
        assert!(
            output.success,
            "failed to compile native stub: {}",
            output.stderr_text()
        );
    })
    .join()
    .unwrap();
}

pub(crate) fn process_stub_exe() -> &'static Path {
    static STUB: OnceLock<PathBuf> = OnceLock::new();
    STUB.get_or_init(|| {
        // Each test binary owns a fresh directory, even if the OS reuses a PID.
        let dir = tempfile::Builder::new()
            .prefix(&format!("rpms-process-{}-", std::process::id()))
            .tempdir()
            .expect("create process stub directory");
        let exe = dir
            .path()
            .join(format!("process_stub{}", std::env::consts::EXE_SUFFIX));
        compile_stub("process_stub.rs", &exe);
        // The executable must outlive the test that initialized the OnceLock.
        let _ = dir.keep();
        exe
    })
}

/// Install a private copy so concurrent tests can configure independent responses.
pub fn media_stub(dir: &Path, mode: &str, paths: &[&Path]) -> PathBuf {
    let exe = dir.join(format!("{mode}{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(process_stub_exe(), &exe).unwrap();
    let inputs = paths
        .iter()
        .map(|p| p.to_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(exe.with_extension("inputs"), inputs).unwrap();
    exe
}
