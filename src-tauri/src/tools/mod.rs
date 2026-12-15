pub mod updater;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::process::{ProcessOutput, ProcessSpec, run_command_capture};

pub const MANAGED_APP_DIR_NAME: &str = "RPMsMediaTool";
pub const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// External media and runtime tools managed by RPM's Media Tool.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum ToolKind {
    YtDlp,
    Ffmpeg,
    Ffprobe,
    Ffplay,
    Deno,
}

impl ToolKind {
    pub const ALL: [ToolKind; 5] = [
        ToolKind::YtDlp,
        ToolKind::Ffmpeg,
        ToolKind::Ffprobe,
        ToolKind::Ffplay,
        ToolKind::Deno,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::YtDlp => "yt-dlp",
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
            Self::Ffplay => "ffplay",
            Self::Deno => "deno",
        }
    }

    pub fn binary_name(self) -> &'static str {
        #[cfg(windows)]
        {
            match self {
                Self::YtDlp => "yt-dlp.exe",
                Self::Ffmpeg => "ffmpeg.exe",
                Self::Ffprobe => "ffprobe.exe",
                Self::Ffplay => "ffplay.exe",
                Self::Deno => "deno.exe",
            }
        }
        #[cfg(not(windows))]
        {
            self.id()
        }
    }

    pub fn version_args(self) -> &'static [&'static str] {
        match self {
            Self::YtDlp | Self::Deno => &["--version"],
            Self::Ffmpeg | Self::Ffprobe | Self::Ffplay => &["-version"],
        }
    }
}

/// Where an external binary was discovered.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolSource {
    Custom,
    AppLocal,
    Managed,
    SystemPath,
}

/// Discovery and version probe result for a single tool.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolStatus {
    pub tool: ToolKind,
    pub available: bool,
    pub path: Option<PathBuf>,
    pub source: Option<ToolSource>,
    pub version: Option<String>,
    pub error: Option<String>,
}

/// Aggregated status report for all external tools.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolsStatusReport {
    pub managed_bin_dir: PathBuf,
    pub all_available: bool,
    pub tools: Vec<ToolStatus>,
}

/// Injectable search configuration for deterministic tool discovery.
#[derive(Debug, Clone)]
pub struct ToolSearchConfig {
    pub custom_paths: BTreeMap<ToolKind, PathBuf>,
    pub app_local_dirs: Vec<PathBuf>,
    pub managed_bin_dir: PathBuf,
    pub system_path_dirs: Vec<PathBuf>,
}

#[cfg(any(debug_assertions, test))]
fn is_repo_root(dir: &Path) -> bool {
    dir.join("src-tauri").is_dir() && dir.join("package.json").is_file()
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_file()
        && std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

impl ToolSearchConfig {
    /// Builds the runtime discovery configuration using the priority:
    /// custom overrides -> app/repo directory -> managed AppData bin -> system PATH.
    pub fn from_runtime(
        managed_bin_dir: PathBuf,
        custom_paths: BTreeMap<ToolKind, PathBuf>,
    ) -> Self {
        let mut app_local_dirs = Vec::new();
        let mut push_unique = |dir: PathBuf| {
            if !app_local_dirs.iter().any(|existing| existing == &dir) {
                app_local_dirs.push(dir);
            }
        };

        if let Ok(exe_path) = std::env::current_exe()
            && let Some(exe_dir) = exe_path.parent()
        {
            push_unique(exe_dir.to_path_buf());

            // During development/tests (`.../src-tauri/target/{debug|release}[/deps]`),
            // walk up to detect the repository root where local sidecar binaries may live.
            #[cfg(any(debug_assertions, test))]
            for ancestor in exe_dir.ancestors() {
                if is_repo_root(ancestor) {
                    push_unique(ancestor.to_path_buf());
                    break;
                }
            }
        }

        // A release must never trust the working directory based on project filenames.
        #[cfg(any(debug_assertions, test))]
        if let Ok(cwd) = std::env::current_dir() {
            if is_repo_root(&cwd) {
                push_unique(cwd);
            } else if cwd.join("Cargo.toml").is_file()
                && cwd.join("tauri.conf.json").is_file()
                && let Some(parent) = cwd.parent()
                && is_repo_root(parent)
            {
                push_unique(parent.to_path_buf());
            }
        }

        let system_path_dirs = std::env::var_os("PATH")
            .map(|raw| std::env::split_paths(&raw).collect())
            .unwrap_or_default();

        Self {
            custom_paths,
            app_local_dirs,
            managed_bin_dir,
            system_path_dirs,
        }
    }
}

/// Resolves the managed binary directory (`%APPDATA%/RPMsMediaTool/bin` on Windows).
pub fn default_managed_bin_dir() -> PathBuf {
    crate::storage::default_app_data_dir().join("bin")
}

/// Discovers a tool executable strictly following priority:
/// custom override -> app/repo adjacent -> managed AppData bin -> system PATH.
pub fn discover_tool_path(
    tool: ToolKind,
    config: &ToolSearchConfig,
) -> Option<(PathBuf, ToolSource)> {
    if let Some(custom_path) = config.custom_paths.get(&tool)
        && is_executable_file(custom_path)
    {
        return Some((custom_path.clone(), ToolSource::Custom));
    }

    let binary_name = tool.binary_name();

    for dir in &config.app_local_dirs {
        let candidate = dir.join(binary_name);
        if is_executable_file(&candidate) {
            return Some((candidate, ToolSource::AppLocal));
        }
    }

    let managed_candidate = config.managed_bin_dir.join(binary_name);
    if is_executable_file(&managed_candidate) {
        return Some((managed_candidate, ToolSource::Managed));
    }

    for dir in &config.system_path_dirs {
        let candidate = dir.join(binary_name);
        if is_executable_file(&candidate) {
            return Some((candidate, ToolSource::SystemPath));
        }
    }

    None
}

/// Extracts a concise version string from a tool's `--version`/`-version` output.
pub fn parse_tool_version(tool: ToolKind, output: &ProcessOutput) -> Option<String> {
    let lines: Vec<&str> = output
        .stdout
        .iter()
        .chain(output.stderr.iter())
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();

    let first_line = *lines.first()?;

    let parsed = match tool {
        ToolKind::YtDlp => first_line.split_whitespace().next().unwrap_or(first_line),
        ToolKind::Ffmpeg | ToolKind::Ffprobe | ToolKind::Ffplay => {
            if let Some(version_line) = lines.iter().find(|line| line.contains("version "))
                && let Some(rest) = version_line.split("version ").nth(1)
            {
                rest.split_whitespace().next().unwrap_or(version_line)
            } else {
                first_line
            }
        }
        ToolKind::Deno => {
            if let Some(deno_line) = lines.iter().find(|line| line.starts_with("deno "))
                && let Some(rest) = deno_line.strip_prefix("deno ")
            {
                rest.split_whitespace().next().unwrap_or(deno_line)
            } else {
                first_line.split_whitespace().next().unwrap_or(first_line)
            }
        }
    };

    Some(parsed.to_string())
}

/// Probes the version of an external tool executable without invoking any shell.
pub async fn probe_tool_version(tool: ToolKind, path: &Path) -> AppResult<String> {
    let spec = ProcessSpec::new(path)
        .args(tool.version_args().iter().copied())
        .timeout(VERSION_PROBE_TIMEOUT);

    let output = run_command_capture(&spec, None).await?;
    if !output.success {
        let detail = output
            .stderr
            .first()
            .or_else(|| output.stdout.first())
            .cloned()
            .unwrap_or_else(|| format!("exit code {:?}", output.exit_code));
        return Err(AppError::Process(format!(
            "Version probe for '{}' failed: {detail}",
            tool.id()
        )));
    }

    parse_tool_version(tool, &output).ok_or_else(|| {
        AppError::Process(format!(
            "Version probe for '{}' produced empty output",
            tool.id()
        ))
    })
}

/// Discovers and probes a single tool.
pub async fn inspect_single_tool(tool: ToolKind, config: &ToolSearchConfig) -> ToolStatus {
    let Some((path, source)) = discover_tool_path(tool, config) else {
        return ToolStatus {
            tool,
            available: false,
            path: None,
            source: None,
            version: None,
            error: None,
        };
    };

    match probe_tool_version(tool, &path).await {
        Ok(version) => ToolStatus {
            tool,
            available: true,
            path: Some(path),
            source: Some(source),
            version: Some(version),
            error: None,
        },
        Err(err) => ToolStatus {
            tool,
            available: false,
            path: Some(path),
            source: Some(source),
            version: None,
            error: Some(err.to_string()),
        },
    }
}

/// Discovers all five required tools and probes their versions concurrently.
pub async fn inspect_tools(config: &ToolSearchConfig) -> ToolsStatusReport {
    let (yt_dlp, ffmpeg, ffprobe, ffplay, deno) = tokio::join!(
        inspect_single_tool(ToolKind::YtDlp, config),
        inspect_single_tool(ToolKind::Ffmpeg, config),
        inspect_single_tool(ToolKind::Ffprobe, config),
        inspect_single_tool(ToolKind::Ffplay, config),
        inspect_single_tool(ToolKind::Deno, config),
    );

    let tools = vec![yt_dlp, ffmpeg, ffprobe, ffplay, deno];
    let all_available = tools.iter().all(|item| item.available);

    ToolsStatusReport {
        managed_bin_dir: config.managed_bin_dir.clone(),
        all_available,
        tools,
    }
}

/// Resolves a required tool or returns `AppError::ToolMissing`.
pub fn require_tool(tool: ToolKind, config: &ToolSearchConfig) -> AppResult<PathBuf> {
    discover_tool_path(tool, config)
        .map(|(path, _)| path)
        .ok_or_else(|| AppError::ToolMissing {
            tool: tool.id().to_string(),
            detail: format!(
                "{} not found in custom paths, app directory, {}, or system PATH",
                tool.binary_name(),
                config.managed_bin_dir.display()
            ),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn touch_fake_bin(dir: &Path, tool: ToolKind) -> PathBuf {
        fs::create_dir_all(dir).expect("create dir");
        let path = dir.join(tool.binary_name());
        fs::write(&path, b"stub").expect("write stub binary");
        path
    }

    #[test]
    fn discovery_respects_priority_custom_applocal_managed_path() {
        let root = tempdir().expect("tempdir");
        let custom_dir = root.path().join("custom");
        let app_dir = root.path().join("app");
        let managed_dir = root.path().join("managed");
        let path_dir = root.path().join("syspath");

        let custom_bin = touch_fake_bin(&custom_dir, ToolKind::YtDlp);
        let app_bin = touch_fake_bin(&app_dir, ToolKind::YtDlp);
        let managed_bin = touch_fake_bin(&managed_dir, ToolKind::YtDlp);
        let sys_bin = touch_fake_bin(&path_dir, ToolKind::YtDlp);

        // 1. Custom wins over everything
        let mut custom_paths = BTreeMap::new();
        custom_paths.insert(ToolKind::YtDlp, custom_bin.clone());
        let cfg = ToolSearchConfig {
            custom_paths,
            app_local_dirs: vec![app_dir.clone()],
            managed_bin_dir: managed_dir.clone(),
            system_path_dirs: vec![path_dir.clone()],
        };
        assert_eq!(
            discover_tool_path(ToolKind::YtDlp, &cfg),
            Some((custom_bin, ToolSource::Custom))
        );

        // 2. AppLocal wins over Managed and SystemPath
        let cfg = ToolSearchConfig {
            custom_paths: BTreeMap::new(),
            app_local_dirs: vec![app_dir.clone()],
            managed_bin_dir: managed_dir.clone(),
            system_path_dirs: vec![path_dir.clone()],
        };
        assert_eq!(
            discover_tool_path(ToolKind::YtDlp, &cfg),
            Some((app_bin, ToolSource::AppLocal))
        );

        // 3. Managed wins over SystemPath
        let cfg = ToolSearchConfig {
            custom_paths: BTreeMap::new(),
            app_local_dirs: vec![root.path().join("empty_app")],
            managed_bin_dir: managed_dir.clone(),
            system_path_dirs: vec![path_dir.clone()],
        };
        assert_eq!(
            discover_tool_path(ToolKind::YtDlp, &cfg),
            Some((managed_bin, ToolSource::Managed))
        );

        // 4. SystemPath used as fallback
        let cfg = ToolSearchConfig {
            custom_paths: BTreeMap::new(),
            app_local_dirs: vec![root.path().join("empty_app")],
            managed_bin_dir: root.path().join("empty_managed"),
            system_path_dirs: vec![path_dir],
        };
        assert_eq!(
            discover_tool_path(ToolKind::YtDlp, &cfg),
            Some((sys_bin, ToolSource::SystemPath))
        );

        // 5. Missing returns None and require_tool yields ToolMissing
        let empty_cfg = ToolSearchConfig {
            custom_paths: BTreeMap::new(),
            app_local_dirs: vec![],
            managed_bin_dir: root.path().join("none"),
            system_path_dirs: vec![],
        };
        assert_eq!(discover_tool_path(ToolKind::Deno, &empty_cfg), None);
        let err = require_tool(ToolKind::Deno, &empty_cfg).expect_err("must be ToolMissing");
        assert_eq!(err.code(), "TOOL_MISSING");
    }

    #[test]
    fn parses_real_version_formats_for_all_tools() {
        let make_out = |line: &str| ProcessOutput {
            exit_code: Some(0),
            success: true,
            stdout: vec![line.to_string()],
            stderr: vec![],
        };

        assert_eq!(
            parse_tool_version(ToolKind::YtDlp, &make_out("2026.08.19")),
            Some("2026.08.19".to_string())
        );
        assert_eq!(
            parse_tool_version(
                ToolKind::Ffmpeg,
                &make_out(
                    "ffmpeg version 2026-05-21-git-0857141823-full_build-www.gyan.dev Copyright (c) 2000-2026"
                )
            ),
            Some("2026-05-21-git-0857141823-full_build-www.gyan.dev".to_string())
        );
        assert_eq!(
            parse_tool_version(
                ToolKind::Ffprobe,
                &make_out("ffprobe version 7.1.1 Copyright (c) 2007-2025")
            ),
            Some("7.1.1".to_string())
        );
        assert_eq!(
            parse_tool_version(
                ToolKind::Ffplay,
                &make_out("ffplay version 7.1.1-essentials Copyright (c) 2003-2025")
            ),
            Some("7.1.1-essentials".to_string())
        );
        assert_eq!(
            parse_tool_version(
                ToolKind::Deno,
                &make_out("deno 2.9.8 (stable, release, x86_64-pc-windows-msvc)")
            ),
            Some("2.9.8".to_string())
        );
    }

    #[test]
    fn falls_back_to_stderr_when_stdout_is_empty() {
        let out = ProcessOutput {
            exit_code: Some(0),
            success: true,
            stdout: vec![],
            stderr: vec!["ffplay version 6.1.1 Copyright".to_string()],
        };
        assert_eq!(
            parse_tool_version(ToolKind::Ffplay, &out),
            Some("6.1.1".to_string())
        );
    }

    #[test]
    fn skips_leading_warning_lines_when_parsing_ffmpeg_and_deno_versions() {
        let ffmpeg_out = ProcessOutput {
            exit_code: Some(0),
            success: true,
            stdout: vec![],
            stderr: vec![
                "Warning: audio device not found".to_string(),
                "ffplay version 7.1.1 Copyright (c) 2003-2025".to_string(),
            ],
        };
        assert_eq!(
            parse_tool_version(ToolKind::Ffplay, &ffmpeg_out),
            Some("7.1.1".to_string())
        );

        let deno_out = ProcessOutput {
            exit_code: Some(0),
            success: true,
            stdout: vec![
                "Warning: DENO_DIR fallback".to_string(),
                "deno 2.9.9 (stable, release, x86_64-pc-windows-msvc)".to_string(),
            ],
            stderr: vec![],
        };
        assert_eq!(
            parse_tool_version(ToolKind::Deno, &deno_out),
            Some("2.9.9".to_string())
        );
    }

    #[tokio::test]
    async fn broken_or_unexecutable_binary_reports_available_false_with_error() {
        let dir = tempdir().expect("tempdir");
        let fake_bin = touch_fake_bin(dir.path(), ToolKind::YtDlp);

        let mut custom_paths = BTreeMap::new();
        custom_paths.insert(ToolKind::YtDlp, fake_bin.clone());

        let cfg = ToolSearchConfig {
            custom_paths,
            app_local_dirs: vec![],
            managed_bin_dir: dir.path().join("empty_managed"),
            system_path_dirs: vec![],
        };

        let status = inspect_single_tool(ToolKind::YtDlp, &cfg).await;
        assert!(!status.available, "broken binary must not report available");
        assert_eq!(status.path, Some(fake_bin));
        assert_eq!(status.source, Some(ToolSource::Custom));
        assert!(status.version.is_none());
        assert!(status.error.is_some());

        let report = inspect_tools(&cfg).await;
        assert!(!report.all_available);
    }

    #[tokio::test]
    async fn runtime_discovery_includes_repo_root_and_probes_local_fixtures() {
        let managed = tempdir().expect("tempdir");
        let mut cfg = ToolSearchConfig::from_runtime(managed.path().to_path_buf(), BTreeMap::new());
        assert!(
            cfg.app_local_dirs
                .iter()
                .any(|dir| dir.join("src-tauri").is_dir() && dir.join("package.json").is_file()),
            "expected repo root in app_local_dirs: {:?}",
            cfg.app_local_dirs
        );

        // Probe only native fixtures, never the developer's local sidecars or PATH.
        let local = tempdir().unwrap();
        cfg.app_local_dirs = vec![local.path().to_owned()];
        cfg.system_path_dirs.clear();
        for tool in ToolKind::ALL {
            std::fs::copy(
                crate::process::fixtures::process_stub_exe(),
                local.path().join(tool.binary_name()),
            )
            .unwrap();
        }
        let report = inspect_tools(&cfg).await;
        assert!(report.all_available);
        assert_eq!(report.tools.len(), 5);

        // Verify that any discovered tool has a real path on disk and non-empty probed version.
        for status in &report.tools {
            if status.available {
                let path = status.path.as_ref().expect("available tool must have path");
                assert!(path.is_file(), "tool path must exist: {}", path.display());
                assert!(
                    status.version.as_deref().is_some_and(|v| !v.is_empty()),
                    "expected version for {:?}, error: {:?}",
                    status.tool,
                    status.error
                );
            }
        }
    }
}
