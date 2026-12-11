pub mod job_object;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, AppResult};
use crate::process::job_object::ProcessGuard;

/// Indicates which pipe produced a streamed output line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// One line emitted by a managed child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessLine {
    pub stream: OutputStream,
    pub line: String,
}

/// Direct executable invocation specification (never routed through a shell).
#[derive(Debug, Clone)]
pub struct ProcessSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub no_window: bool,
    pub timeout: Option<Duration>,
    /// Optional cap on how many trailing lines are retained per stream in `ProcessOutput`.
    /// When `Some(limit)`, all lines are still delivered to the streaming callback while
    /// captured `stdout`/`stderr` vectors keep only the most recent `limit` lines.
    pub max_captured_lines: Option<usize>,
}

impl ProcessSpec {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            no_window: true,
            timeout: None,
            max_captured_lines: None,
        }
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    pub fn no_window(mut self, no_window: bool) -> Self {
        self.no_window = no_window;
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn max_captured_lines(mut self, limit: usize) -> Self {
        self.max_captured_lines = Some(limit.max(1));
        self
    }
}

/// Captured result of a completed managed child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    pub exit_code: Option<i32>,
    pub success: bool,
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
}

impl ProcessOutput {
    pub fn stdout_text(&self) -> String {
        self.stdout.join("\n")
    }

    pub fn stderr_text(&self) -> String {
        self.stderr.join("\n")
    }
}

/// A spawned child process attached to an OS-level process tree guard.
///
/// Field declaration order matters: `guard` is declared before `child` so that on
/// `Drop`, OS-level process-tree termination runs before `Child::drop`.
pub struct ManagedChild {
    pub guard: ProcessGuard,
    pub child: Child,
}

impl ManagedChild {
    pub fn spawn(spec: &ProcessSpec) -> AppResult<Self> {
        let mut guard = ProcessGuard::new()?;
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        for (key, value) in &spec.env {
            cmd.env(key, value);
        }

        ProcessGuard::configure_command(&mut cmd, spec.no_window);

        let mut child = cmd.spawn().map_err(|err| {
            AppError::Process(format!(
                "Failed to spawn '{}': {err}",
                spec.program.display()
            ))
        })?;

        if let Err(err) = guard.assign_child(&child) {
            let _ = child.start_kill();
            return Err(err);
        }

        Ok(Self { guard, child })
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    pub async fn terminate_and_reap(&mut self) {
        self.guard.terminate();
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await;
    }
}

async fn pump_lines<R>(reader: R, stream: OutputStream, tx: mpsc::Sender<ProcessLine>)
where
    R: AsyncRead + Unpin,
{
    let mut buf_reader = BufReader::new(reader);
    let mut line_buf = Vec::with_capacity(256);
    let mut pending_cr = false;

    while let Ok(available) = buf_reader.fill_buf().await {
        if available.is_empty() {
            if !line_buf.is_empty() {
                let text = String::from_utf8_lossy(&line_buf).into_owned();
                let _ = tx.send(ProcessLine { stream, line: text }).await;
            }
            break;
        }

        let mut consumed = 0usize;
        let mut to_emit: Vec<String> = Vec::new();

        for (idx, &byte) in available.iter().enumerate() {
            consumed = idx + 1;
            if pending_cr {
                pending_cr = false;
                if byte == b'\n' {
                    continue;
                }
            }

            if byte == b'\r' {
                to_emit.push(String::from_utf8_lossy(&line_buf).into_owned());
                line_buf.clear();
                pending_cr = true;
            } else if byte == b'\n' {
                to_emit.push(String::from_utf8_lossy(&line_buf).into_owned());
                line_buf.clear();
            } else {
                line_buf.push(byte);
            }
        }

        buf_reader.consume(consumed);

        for text in to_emit {
            if tx.send(ProcessLine { stream, line: text }).await.is_err() {
                return;
            }
        }
    }
}

async fn wait_optional_cancel(cancel: &Option<CancellationToken>) {
    match cancel {
        Some(token) => token.cancelled().await,
        None => std::future::pending::<()>().await,
    }
}

async fn wait_optional_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(instant) => tokio::time::sleep_until(instant).await,
        None => std::future::pending::<()>().await,
    }
}

/// Runs a direct executable without shell invocation, streaming stdout and stderr
/// line-by-line while enforcing OS process-tree termination on cancellation or timeout.
pub async fn run_command_streaming<F>(
    spec: &ProcessSpec,
    cancel: Option<CancellationToken>,
    mut on_line: F,
) -> AppResult<ProcessOutput>
where
    F: FnMut(ProcessLine) + Send,
{
    if let Some(token) = &cancel
        && token.is_cancelled()
    {
        return Err(AppError::Cancelled);
    }

    let mut managed = ManagedChild::spawn(spec)?;
    let stdout_pipe = managed.child.stdout.take();
    let stderr_pipe = managed.child.stderr.take();

    let (tx, mut rx) = mpsc::channel::<ProcessLine>(256);

    let stdout_task = stdout_pipe.map(|pipe| {
        let tx = tx.clone();
        tokio::spawn(async move { pump_lines(pipe, OutputStream::Stdout, tx).await })
    });
    let stderr_task = stderr_pipe.map(|pipe| {
        let tx = tx.clone();
        tokio::spawn(async move { pump_lines(pipe, OutputStream::Stderr, tx).await })
    });
    drop(tx);

    let deadline = spec.timeout.map(|d| tokio::time::Instant::now() + d);
    let capture_limit = spec.max_captured_lines;
    let mut stdout_lines: VecDeque<String> = VecDeque::new();
    let mut stderr_lines: VecDeque<String> = VecDeque::new();

    let push_bounded = |buf: &mut VecDeque<String>, line: String| {
        if let Some(limit) = capture_limit
            && buf.len() >= limit
        {
            buf.pop_front();
        }
        buf.push_back(line);
    };

    let abort_readers = |stdout_t: &Option<tokio::task::JoinHandle<()>>,
                         stderr_t: &Option<tokio::task::JoinHandle<()>>| {
        if let Some(handle) = stdout_t {
            handle.abort();
        }
        if let Some(handle) = stderr_t {
            handle.abort();
        }
    };

    loop {
        tokio::select! {
            biased;
            _ = wait_optional_cancel(&cancel) => {
                managed.terminate_and_reap().await;
                abort_readers(&stdout_task, &stderr_task);
                return Err(AppError::Cancelled);
            }
            _ = wait_optional_deadline(deadline) => {
                managed.terminate_and_reap().await;
                abort_readers(&stdout_task, &stderr_task);
                return Err(AppError::Process(format!(
                    "Process '{}' timed out after {:?}",
                    spec.program.display(),
                    spec.timeout.unwrap_or_default()
                )));
            }
            maybe_line = rx.recv() => {
                match maybe_line {
                    Some(item) => {
                        match item.stream {
                            OutputStream::Stdout => push_bounded(&mut stdout_lines, item.line.clone()),
                            OutputStream::Stderr => push_bounded(&mut stderr_lines, item.line.clone()),
                        }
                        on_line(item);
                    }
                    None => break,
                }
            }
        }
    }

    let status = tokio::select! {
        biased;
        _ = wait_optional_cancel(&cancel) => {
            managed.terminate_and_reap().await;
            abort_readers(&stdout_task, &stderr_task);
            return Err(AppError::Cancelled);
        }
        _ = wait_optional_deadline(deadline) => {
            managed.terminate_and_reap().await;
            abort_readers(&stdout_task, &stderr_task);
            return Err(AppError::Process(format!(
                "Process '{}' timed out after {:?}",
                spec.program.display(),
                spec.timeout.unwrap_or_default()
            )));
        }
        status = managed.child.wait() => {
            status.map_err(|err| {
                AppError::Process(format!(
                    "Failed waiting for '{}': {err}",
                    spec.program.display()
                ))
            })?
        }
    };

    managed.guard.disarm();

    if let Some(handle) = stdout_task {
        let _ = handle.await;
    }
    if let Some(handle) = stderr_task {
        let _ = handle.await;
    }

    Ok(ProcessOutput {
        exit_code: status.code(),
        success: status.success(),
        stdout: stdout_lines.into_iter().collect(),
        stderr: stderr_lines.into_iter().collect(),
    })
}

/// Convenience helper that runs a process and captures stdout/stderr without a callback.
pub async fn run_command_capture(
    spec: &ProcessSpec,
    cancel: Option<CancellationToken>,
) -> AppResult<ProcessOutput> {
    run_command_streaming(spec, cancel, |_| {}).await
}

/// Spawns an independent direct executable without invoking a shell (e.g., an external
/// `ffplay` player window). The process is NOT bound to a kill-on-drop guard, and a
/// lightweight background reaper awaits exit so OS process handles are never leaked.
pub fn spawn_detached(spec: &ProcessSpec) -> AppResult<Option<u32>> {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false);

        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        for (key, value) in &spec.env {
            cmd.env(key, value);
        }

        ProcessGuard::configure_command(&mut cmd, spec.no_window);

        let mut child = cmd.spawn().map_err(|err| {
            AppError::Process(format!(
                "Failed to spawn '{}': {err}",
                spec.program.display()
            ))
        })?;

        let pid = child.id();
        handle.spawn(async move {
            let _ = child.wait().await;
        });
        return Ok(pid);
    }

    let mut std_cmd = std::process::Command::new(&spec.program);
    std_cmd
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if let Some(cwd) = &spec.cwd {
        std_cmd.current_dir(cwd);
    }
    for (key, value) in &spec.env {
        std_cmd.env(key, value);
    }

    ProcessGuard::configure_std_command(&mut std_cmd, spec.no_window);

    let mut child = std_cmd.spawn().map_err(|err| {
        AppError::Process(format!(
            "Failed to spawn '{}': {err}",
            spec.program.display()
        ))
    })?;

    let pid = Some(child.id());
    std::thread::spawn(move || {
        let _ = child.wait();
    });

    Ok(pid)
}

/// Spawns a shell-free detached pipeline `producer | consumer` connected via an OS anonymous
/// pipe (e.g., `ffmpeg` Matroska copy muxer piped directly into an external `ffplay` window).
/// Returns the consumer's PID. A lightweight background reaper awaits the consumer's exit and
/// immediately kills & reaps the producer so closing the external player never leaves a zombie
/// `ffmpeg` process behind.
pub fn spawn_detached_piped(
    producer: &ProcessSpec,
    consumer: &ProcessSpec,
) -> AppResult<Option<u32>> {
    let (pipe_reader, pipe_writer) = std::io::pipe()
        .map_err(|err| AppError::Process(format!("Failed to create OS pipe: {err}")))?;

    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let mut prod_cmd = Command::new(&producer.program);
        prod_cmd
            .args(&producer.args)
            .stdin(Stdio::null())
            .stdout(Stdio::from(pipe_writer))
            .stderr(Stdio::null())
            .kill_on_drop(false);
        if let Some(cwd) = &producer.cwd {
            prod_cmd.current_dir(cwd);
        }
        for (key, value) in &producer.env {
            prod_cmd.env(key, value);
        }
        ProcessGuard::configure_command(&mut prod_cmd, producer.no_window);

        let mut producer_child = prod_cmd.spawn().map_err(|err| {
            AppError::Process(format!(
                "Failed to spawn '{}': {err}",
                producer.program.display()
            ))
        })?;
        // Drop parent's copy of the write end right after spawning producer so consumer gets EOF
        // cleanly if producer exits early.
        drop(prod_cmd);

        let mut cons_cmd = Command::new(&consumer.program);
        cons_cmd
            .args(&consumer.args)
            .stdin(Stdio::from(pipe_reader))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false);
        if let Some(cwd) = &consumer.cwd {
            cons_cmd.current_dir(cwd);
        }
        for (key, value) in &consumer.env {
            cons_cmd.env(key, value);
        }
        ProcessGuard::configure_command(&mut cons_cmd, consumer.no_window);

        let mut consumer_child = match cons_cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                let _ = producer_child.start_kill();
                handle.spawn(async move {
                    let _ = producer_child.wait().await;
                });
                return Err(AppError::Process(format!(
                    "Failed to spawn '{}': {err}",
                    consumer.program.display()
                )));
            }
        };
        drop(cons_cmd);

        let consumer_pid = consumer_child.id();
        handle.spawn(async move {
            let _ = consumer_child.wait().await;
            let _ = producer_child.kill().await;
            let _ = producer_child.wait().await;
        });
        return Ok(consumer_pid);
    }

    let mut prod_std = std::process::Command::new(&producer.program);
    prod_std
        .args(&producer.args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(pipe_writer))
        .stderr(Stdio::null());
    if let Some(cwd) = &producer.cwd {
        prod_std.current_dir(cwd);
    }
    for (key, value) in &producer.env {
        prod_std.env(key, value);
    }
    ProcessGuard::configure_std_command(&mut prod_std, producer.no_window);

    let mut producer_child = prod_std.spawn().map_err(|err| {
        AppError::Process(format!(
            "Failed to spawn '{}': {err}",
            producer.program.display()
        ))
    })?;
    drop(prod_std);

    let mut cons_std = std::process::Command::new(&consumer.program);
    cons_std
        .args(&consumer.args)
        .stdin(Stdio::from(pipe_reader))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(cwd) = &consumer.cwd {
        cons_std.current_dir(cwd);
    }
    for (key, value) in &consumer.env {
        cons_std.env(key, value);
    }
    ProcessGuard::configure_std_command(&mut cons_std, consumer.no_window);

    let mut consumer_child = match cons_std.spawn() {
        Ok(child) => child,
        Err(err) => {
            let _ = producer_child.kill();
            let _ = producer_child.wait();
            return Err(AppError::Process(format!(
                "Failed to spawn '{}': {err}",
                consumer.program.display()
            )));
        }
    };
    drop(cons_std);

    let consumer_pid = Some(consumer_child.id());
    std::thread::spawn(move || {
        let _ = consumer_child.wait();
        let _ = producer_child.kill();
        let _ = producer_child.wait();
    });

    Ok(consumer_pid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::job_object::is_process_alive;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    async fn wait_until_dead(pid: u32, max_wait: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + max_wait;
        while tokio::time::Instant::now() < deadline {
            if !is_process_alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        !is_process_alive(pid)
    }

    #[cfg(windows)]
    fn build_tree_spawner_spec() -> ProcessSpec {
        // Starts a real child powershell.exe which spawns a real grandchild powershell.exe,
        // reports both PIDs on stdout, and waits for 60 seconds.
        let script = r#"
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = 'powershell.exe'
$psi.Arguments = '-NoProfile -NonInteractive -Command "Start-Sleep -Seconds 60"'
$psi.UseShellExecute = $false
$psi.CreateNoWindow = $true
$child = [System.Diagnostics.Process]::Start($psi)
[Console]::Out.WriteLine("PARENT_PID=$PID")
[Console]::Out.WriteLine("GRANDCHILD_PID=$($child.Id)")
[Console]::Out.Flush()
Start-Sleep -Seconds 60
"#;
        ProcessSpec::new("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
    }

    #[cfg(unix)]
    fn build_tree_spawner_spec() -> ProcessSpec {
        let script = r#"
sleep 60 &
GC=$!
echo "PARENT_PID=$$"
echo "GRANDCHILD_PID=$GC"
wait
"#;
        ProcessSpec::new("sh").args(["-c", script])
    }

    #[tokio::test]
    async fn streams_stdout_and_stderr_lines_without_shell() {
        #[cfg(windows)]
        let spec = ProcessSpec::new("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::Out.WriteLine('hello-out'); [Console]::Error.WriteLine('hello-err')",
        ]);
        #[cfg(unix)]
        let spec = ProcessSpec::new("sh").args(["-c", "echo hello-out; echo hello-err >&2"]);

        let mut streamed = Vec::new();
        let output = run_command_streaming(&spec, None, |line| streamed.push(line))
            .await
            .expect("process runs cleanly");

        assert!(output.success);
        assert_eq!(output.exit_code, Some(0));
        assert!(output.stdout.iter().any(|l| l.trim() == "hello-out"));
        assert!(output.stderr.iter().any(|l| l.trim() == "hello-err"));
        assert!(
            streamed
                .iter()
                .any(|item| item.stream == OutputStream::Stdout && item.line.trim() == "hello-out")
        );
        assert!(
            streamed
                .iter()
                .any(|item| item.stream == OutputStream::Stderr && item.line.trim() == "hello-err")
        );
    }

    #[tokio::test]
    async fn cancelling_process_tree_kills_both_parent_and_grandchild() {
        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        let parent_pid = Arc::new(AtomicU32::new(0));
        let grandchild_pid = Arc::new(AtomicU32::new(0));
        let parent_pid_cb = Arc::clone(&parent_pid);
        let grandchild_pid_cb = Arc::clone(&grandchild_pid);

        let spec = build_tree_spawner_spec().timeout(Duration::from_secs(20));

        let result = run_command_streaming(&spec, Some(cancel), move |item| {
            if item.stream != OutputStream::Stdout {
                return;
            }
            if let Some(raw) = item.line.trim().strip_prefix("PARENT_PID=")
                && let Ok(pid) = raw.parse::<u32>()
            {
                parent_pid_cb.store(pid, Ordering::SeqCst);
            }
            if let Some(raw) = item.line.trim().strip_prefix("GRANDCHILD_PID=")
                && let Ok(pid) = raw.parse::<u32>()
            {
                grandchild_pid_cb.store(pid, Ordering::SeqCst);
                assert!(
                    is_process_alive(pid),
                    "grandchild process {pid} should be alive before cancellation"
                );
                cancel_clone.cancel();
            }
        })
        .await;

        assert!(
            matches!(result, Err(AppError::Cancelled)),
            "expected AppError::Cancelled, got: {result:?}"
        );

        let p_pid = parent_pid.load(Ordering::SeqCst);
        let gc_pid = grandchild_pid.load(Ordering::SeqCst);
        assert!(p_pid > 0, "expected parent PID to be captured");
        assert!(gc_pid > 0, "expected grandchild PID to be captured");

        assert!(
            wait_until_dead(p_pid, Duration::from_secs(3)).await,
            "parent process {p_pid} was still alive after cancellation"
        );
        assert!(
            wait_until_dead(gc_pid, Duration::from_secs(3)).await,
            "grandchild process {gc_pid} survived cancellation"
        );
    }

    #[tokio::test]
    async fn dropping_managed_child_triggers_raii_tree_termination() {
        let spec = build_tree_spawner_spec();
        let mut managed = ManagedChild::spawn(&spec).expect("spawn tree");
        let stdout = managed.child.stdout.take().expect("stdout pipe");
        let mut reader = BufReader::new(stdout);

        let mut parent_pid = 0u32;
        let mut grandchild_pid = 0u32;
        let mut line = String::new();

        tokio::time::timeout(Duration::from_secs(10), async {
            while parent_pid == 0 || grandchild_pid == 0 {
                line.clear();
                let n = reader.read_line(&mut line).await.expect("read line");
                assert!(n > 0, "unexpected EOF before PIDs emitted");
                if let Some(raw) = line.trim().strip_prefix("PARENT_PID=") {
                    parent_pid = raw.parse().expect("parse parent pid");
                }
                if let Some(raw) = line.trim().strip_prefix("GRANDCHILD_PID=") {
                    grandchild_pid = raw.parse().expect("parse grandchild pid");
                }
            }
        })
        .await
        .expect("timed out waiting for child/grandchild PIDs");

        assert!(is_process_alive(parent_pid));
        assert!(is_process_alive(grandchild_pid));

        // Drop without calling terminate_and_reap(): RAII Drop must kill the whole tree.
        drop(reader);
        drop(managed);

        assert!(
            wait_until_dead(parent_pid, Duration::from_secs(3)).await,
            "parent process {parent_pid} survived RAII drop"
        );
        assert!(
            wait_until_dead(grandchild_pid, Duration::from_secs(3)).await,
            "grandchild process {grandchild_pid} survived RAII drop"
        );
    }

    #[tokio::test]
    async fn pre_cancelled_token_returns_cancelled_without_spawning() {
        let token = CancellationToken::new();
        token.cancel();
        let spec = ProcessSpec::new("nonexistent-binary-that-must-not-run");
        let err = run_command_capture(&spec, Some(token))
            .await
            .expect_err("should cancel before spawning");
        assert!(matches!(err, AppError::Cancelled));
    }

    #[tokio::test]
    async fn missing_executable_returns_process_error() {
        let spec = ProcessSpec::new("definitely_missing_binary_rpm_3_0_test_xyz");
        let err = run_command_capture(&spec, None)
            .await
            .expect_err("missing binary must fail");
        assert!(matches!(err, AppError::Process(_)));
    }

    #[tokio::test]
    async fn nonzero_exit_code_is_reported_accurately() {
        #[cfg(windows)]
        let spec = ProcessSpec::new("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "exit 42",
        ]);
        #[cfg(unix)]
        let spec = ProcessSpec::new("sh").args(["-c", "exit 42"]);

        let output = run_command_capture(&spec, None)
            .await
            .expect("process should complete");
        assert!(!output.success);
        assert_eq!(output.exit_code, Some(42));
    }

    #[tokio::test]
    async fn timeout_terminates_hung_process_tree() {
        let parent_pid = Arc::new(AtomicU32::new(0));
        let grandchild_pid = Arc::new(AtomicU32::new(0));
        let p_cb = Arc::clone(&parent_pid);
        let gc_cb = Arc::clone(&grandchild_pid);

        // Give the script enough time to print PIDs (~1s), then trigger timeout at 3.5s.
        let spec = build_tree_spawner_spec().timeout(Duration::from_millis(3500));

        let err = run_command_streaming(&spec, None, move |item| {
            if let Some(raw) = item.line.trim().strip_prefix("PARENT_PID=")
                && let Ok(pid) = raw.parse::<u32>()
            {
                p_cb.store(pid, Ordering::SeqCst);
            }
            if let Some(raw) = item.line.trim().strip_prefix("GRANDCHILD_PID=")
                && let Ok(pid) = raw.parse::<u32>()
            {
                gc_cb.store(pid, Ordering::SeqCst);
            }
        })
        .await
        .expect_err("hung process must time out");

        assert_eq!(err.code(), "PROCESS_ERROR");
        assert!(err.to_string().contains("timed out"));

        let p_pid = parent_pid.load(Ordering::SeqCst);
        let gc_pid = grandchild_pid.load(Ordering::SeqCst);
        assert!(
            p_pid > 0,
            "expected parent PID before timeout so termination is actually verified"
        );
        assert!(
            gc_pid > 0,
            "expected grandchild PID before timeout so tree termination is actually verified"
        );
        assert!(
            wait_until_dead(p_pid, Duration::from_secs(3)).await,
            "parent {p_pid} survived timeout"
        );
        assert!(
            wait_until_dead(gc_pid, Duration::from_secs(3)).await,
            "grandchild {gc_pid} survived timeout"
        );
    }

    #[tokio::test]
    async fn pump_lines_splits_cr_crlf_and_lf_across_chunks() {
        use tokio::io::AsyncWriteExt;

        let (mut writer, reader) = tokio::io::duplex(16);
        let (tx, mut rx) = mpsc::channel(32);

        let pump = tokio::spawn(async move {
            pump_lines(reader, OutputStream::Stderr, tx).await;
        });

        // Simulate ffmpeg `\r` progress lines and `\r\n` split across two writes.
        writer.write_all(b"frame=1\rframe=2\r").await.expect("w1");
        writer.flush().await.expect("f1");
        writer.write_all(b"\nframe=3\nfinal").await.expect("w2");
        drop(writer);

        let mut lines = Vec::new();
        while let Some(item) = rx.recv().await {
            assert_eq!(item.stream, OutputStream::Stderr);
            lines.push(item.line);
        }
        pump.await.expect("pump join");

        assert_eq!(lines, vec!["frame=1", "frame=2", "frame=3", "final"]);
    }

    #[tokio::test]
    async fn lossy_utf8_output_does_not_abort_stream() {
        #[cfg(windows)]
        let spec = ProcessSpec::new("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$s = [Console]::OpenStandardOutput(); $b = [byte[]](0x61, 0xFF, 0xFE, 0x62, 0x0A); $s.Write($b, 0, $b.Length); $s.Flush()",
        ]);
        #[cfg(unix)]
        let spec = ProcessSpec::new("sh").args(["-c", "printf 'a\\377\\376b\\n'"]);

        let output = run_command_capture(&spec, None)
            .await
            .expect("non-UTF8 bytes must decode lossily");
        assert!(output.success);
        assert!(
            output
                .stdout
                .iter()
                .any(|line| line.starts_with('a') && line.ends_with('b'))
        );
    }

    #[tokio::test]
    async fn spawn_detached_launches_executable_and_rejects_missing_binary() {
        let missing = ProcessSpec::new("definitely_missing_detached_binary_rpm_3_0");
        let err = spawn_detached(&missing).expect_err("missing detached binary must fail");
        assert_eq!(err.code(), "PROCESS_ERROR");

        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("detached_ok.txt");

        #[cfg(windows)]
        let spec = ProcessSpec::new("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("Set-Content -Path '{}' -Value 'ok'", marker.display()),
        ]);
        #[cfg(unix)]
        let spec =
            ProcessSpec::new("sh").args(["-c", &format!("printf ok > '{}'", marker.display())]);

        let pid = spawn_detached(&spec).expect("spawn detached succeeds");
        assert!(pid.is_some_and(|p| p > 0));

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if marker.is_file() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            marker.is_file(),
            "detached process should run to completion"
        );
    }

    #[test]
    fn spawn_detached_works_outside_tokio_runtime_and_reaps_child() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("detached_sync_ok.txt");

        #[cfg(windows)]
        let spec = ProcessSpec::new("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("Set-Content -Path '{}' -Value 'ok'", marker.display()),
        ]);
        #[cfg(unix)]
        let spec =
            ProcessSpec::new("sh").args(["-c", &format!("printf ok > '{}'", marker.display())]);

        let pid = spawn_detached(&spec).expect("spawn detached outside tokio succeeds");
        assert!(pid.is_some_and(|p| p > 0));

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline && !marker.is_file() {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            marker.is_file(),
            "detached sync process should run to completion"
        );
    }

    #[tokio::test]
    async fn streaming_with_max_captured_lines_bounds_memory_while_delivering_all_lines() {
        #[cfg(windows)]
        let spec = ProcessSpec::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "1..25 | ForEach-Object { [Console]::Out.WriteLine(\"line-$_\") }",
            ])
            .max_captured_lines(5);
        #[cfg(unix)]
        let spec = ProcessSpec::new("sh")
            .args(["-c", "for i in $(seq 1 25); do echo \"line-$i\"; done"])
            .max_captured_lines(5);

        let mut streamed_count = 0usize;
        let output = run_command_streaming(&spec, None, |item| {
            if item.stream == OutputStream::Stdout && item.line.starts_with("line-") {
                streamed_count += 1;
            }
        })
        .await
        .expect("bounded streaming runs cleanly");

        assert!(output.success);
        assert_eq!(
            streamed_count, 25,
            "callback must receive every emitted line"
        );
        assert_eq!(
            output.stdout.len(),
            5,
            "captured tail must stay capped at 5"
        );
        assert_eq!(
            output.stdout,
            vec!["line-21", "line-22", "line-23", "line-24", "line-25"]
        );
    }

    #[tokio::test]
    async fn spawn_detached_piped_transfers_bytes_and_reaps_producer_when_consumer_exits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let received_file = dir.path().join("piped.txt");
        let producer_pid_file = dir.path().join("producer_pid.txt");

        // Producer writes its PID to a file, streams a greeting on stdout, then sleeps 60s.
        // Consumer reads one line from stdin, saves it to received_file, and exits immediately.
        #[cfg(windows)]
        let producer = ProcessSpec::new("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "Set-Content -Path '{}' -Value $PID; [Console]::Out.WriteLine('split-mux-ok'); [Console]::Out.Flush(); Start-Sleep -Seconds 60",
                producer_pid_file.display()
            ),
        ]);
        #[cfg(unix)]
        let producer = ProcessSpec::new("sh").args([
            "-c",
            &format!(
                "echo $$ > '{}'; echo 'split-mux-ok'; sleep 60",
                producer_pid_file.display()
            ),
        ]);

        #[cfg(windows)]
        let consumer = ProcessSpec::new("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "$line = [Console]::In.ReadLine(); Set-Content -Path '{}' -Value $line",
                received_file.display()
            ),
        ]);
        #[cfg(unix)]
        let consumer = ProcessSpec::new("sh").args([
            "-c",
            &format!(
                "read line; printf '%s\\n' \"$line\" > '{}'",
                received_file.display()
            ),
        ]);

        let consumer_pid = spawn_detached_piped(&producer, &consumer)
            .expect("piped detached spawn succeeds")
            .expect("consumer pid present");
        assert!(consumer_pid > 0);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            if received_file.is_file() && producer_pid_file.is_file() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let piped_text = std::fs::read_to_string(&received_file).expect("read piped payload");
        assert_eq!(piped_text.trim(), "split-mux-ok");

        let prod_pid: u32 = std::fs::read_to_string(&producer_pid_file)
            .expect("read producer pid")
            .trim()
            .parse()
            .expect("valid producer pid");

        assert!(
            wait_until_dead(prod_pid, Duration::from_secs(5)).await,
            "producer process {prod_pid} must be terminated immediately after consumer exits"
        );
    }
}
