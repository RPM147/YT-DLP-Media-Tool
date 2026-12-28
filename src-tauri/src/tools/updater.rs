use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::tools::{ToolKind, probe_tool_version};
use crate::ytdlp::args::validate_proxy_url;

pub const USER_AGENT: &str = concat!(
    "RPMsMediaTool/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/RPM147/YT-DLP-Media-Tool)"
);
pub const APP_GITHUB_OWNER: &str = "RPM147";
pub const APP_GITHUB_REPO: &str = "YT-DLP-Media-Tool";
pub const MAX_APP_INSTALLER_BYTES: u64 = 256 * 1024 * 1024;
const MAX_APP_RELEASE_BYTES: usize = 2 * 1024 * 1024;
const GITHUB_API_BASE: &str = "https://api.github.com";
const GITHUB_WEB_BASE: &str = "https://github.com";
const MAX_CHECKSUM_MANIFEST_BYTES: usize = 2 * 1024 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EXTRACTED_BINARY_BYTES: u64 = 512 * 1024 * 1024;

/// How a downloaded release artifact should be unpacked and placed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtifactPackaging {
    DirectBinary { target_filename: String },
    ZipExtract { target_filenames: Vec<String> },
}

/// Concrete download + checksum specification for one release artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedArtifact {
    pub artifact_name: String,
    pub download_url: String,
    pub checksum_url: Option<String>,
    pub expected_sha256: Option<String>,
    pub release_tag: Option<String>,
    pub packaging: ArtifactPackaging,
}

/// Result returned to callers / frontend after installing or updating a tool.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolInstallResult {
    pub tool: ToolKind,
    pub path: PathBuf,
    pub version: Option<String>,
    pub release_tag: Option<String>,
    pub sha256: String,
    pub installed_binaries: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
struct OfficialReleaseMapping {
    owner: &'static str,
    repo: &'static str,
    asset_name: &'static str,
    checksum_asset_name: &'static str,
    packaging: ArtifactPackaging,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppUpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub update_available: bool,
    pub release_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installer_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installer_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installer_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppUpdateDownloadResult {
    pub version: String,
    pub latest_tag: String,
    pub installer_name: String,
    pub path: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AppUpdateDownloadEvent {
    Started {
        version: String,
        installer_name: String,
        total_bytes: Option<u64>,
    },
    Progress {
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        percent: f64,
    },
    Verifying,
    Verified {
        result: AppUpdateDownloadResult,
    },
    Cancelled,
    Error {
        code: String,
        message: String,
    },
}

/// Builds an HTTP client configured with rustls, timeouts, and a proper User-Agent.
/// A configured proxy carries every request; there is no fallback to a direct connection.
pub fn build_http_client(proxy_url: Option<&str>) -> AppResult<Client> {
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error("Too many redirects");
            }
            // Reject a downgrade or unrelated redirect before making the request.
            if let Some(origin) = attempt.previous().first() {
                let next = attempt.url();
                if origin.host_str() == Some("api.github.com")
                    && (next.scheme() != "https" || next.host_str() != Some("api.github.com"))
                {
                    return attempt.error("Untrusted GitHub API redirect");
                }
                if is_github_asset(origin) && !is_github_asset(next) {
                    return attempt.error("Untrusted release asset redirect");
                }
            }
            attempt.follow()
        }))
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60));
    if let Some(proxy_url) = validate_proxy_url(proxy_url)? {
        // Like yt-dlp, let a SOCKS5 proxy resolve hostnames. Local DNS can be blocked or leak them.
        let proxy_url = match proxy_url.split_once("://") {
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("socks5") => {
                format!("socks5h://{rest}")
            }
            _ => proxy_url,
        };
        // Keep the address out of the error because it can contain credentials.
        let proxy = reqwest::Proxy::all(proxy_url)
            .map_err(|_| AppError::Validation("Invalid proxy URL".into()))?;
        builder = builder.proxy(proxy);
    }
    builder.build().map_err(AppError::from)
}

fn official_mapping_for(tool: ToolKind) -> AppResult<OfficialReleaseMapping> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Ok(match tool {
            ToolKind::YtDlp => OfficialReleaseMapping {
                owner: "yt-dlp",
                repo: "yt-dlp",
                asset_name: "yt-dlp.exe",
                checksum_asset_name: "SHA2-256SUMS",
                packaging: ArtifactPackaging::DirectBinary {
                    target_filename: "yt-dlp.exe".to_string(),
                },
            },
            ToolKind::Ffmpeg | ToolKind::Ffprobe | ToolKind::Ffplay => OfficialReleaseMapping {
                owner: "yt-dlp",
                repo: "FFmpeg-Builds",
                asset_name: "ffmpeg-master-latest-win64-gpl.zip",
                checksum_asset_name: "checksums.sha256",
                packaging: ArtifactPackaging::ZipExtract {
                    target_filenames: vec![
                        "ffmpeg.exe".to_string(),
                        "ffprobe.exe".to_string(),
                        "ffplay.exe".to_string(),
                    ],
                },
            },
            ToolKind::Deno => OfficialReleaseMapping {
                owner: "denoland",
                repo: "deno",
                asset_name: "deno-x86_64-pc-windows-msvc.zip",
                checksum_asset_name: "deno-x86_64-pc-windows-msvc.zip.sha256sum",
                packaging: ArtifactPackaging::ZipExtract {
                    target_filenames: vec!["deno.exe".to_string()],
                },
            },
        })
    }

    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        Ok(match tool {
            ToolKind::YtDlp => OfficialReleaseMapping {
                owner: "yt-dlp",
                repo: "yt-dlp",
                asset_name: "yt-dlp_arm64.exe",
                checksum_asset_name: "SHA2-256SUMS",
                packaging: ArtifactPackaging::DirectBinary {
                    target_filename: "yt-dlp.exe".to_string(),
                },
            },
            ToolKind::Ffmpeg | ToolKind::Ffprobe | ToolKind::Ffplay => OfficialReleaseMapping {
                owner: "yt-dlp",
                repo: "FFmpeg-Builds",
                asset_name: "ffmpeg-master-latest-winarm64-gpl.zip",
                checksum_asset_name: "checksums.sha256",
                packaging: ArtifactPackaging::ZipExtract {
                    target_filenames: vec![
                        "ffmpeg.exe".to_string(),
                        "ffprobe.exe".to_string(),
                        "ffplay.exe".to_string(),
                    ],
                },
            },
            ToolKind::Deno => OfficialReleaseMapping {
                owner: "denoland",
                repo: "deno",
                asset_name: "deno-aarch64-pc-windows-msvc.zip",
                checksum_asset_name: "deno-aarch64-pc-windows-msvc.zip.sha256sum",
                packaging: ArtifactPackaging::ZipExtract {
                    target_filenames: vec!["deno.exe".to_string()],
                },
            },
        })
    }

    #[cfg(all(
        target_os = "windows",
        not(any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    {
        Err(AppError::Validation(format!(
            "Automatic download for '{}' is not supported on this Windows architecture",
            tool.id()
        )))
    }

    #[cfg(not(target_os = "windows"))]
    {
        match tool {
            ToolKind::YtDlp => {
                #[cfg(target_os = "macos")]
                let asset = "yt-dlp_macos";
                #[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
                let asset = "yt-dlp_linux_aarch64";
                #[cfg(all(not(target_os = "macos"), not(target_arch = "aarch64")))]
                let asset = "yt-dlp_linux";

                Ok(OfficialReleaseMapping {
                    owner: "yt-dlp",
                    repo: "yt-dlp",
                    asset_name: asset,
                    checksum_asset_name: "SHA2-256SUMS",
                    packaging: ArtifactPackaging::DirectBinary {
                        target_filename: "yt-dlp".to_string(),
                    },
                })
            }
            ToolKind::Deno => {
                #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                let (asset, sum) = (
                    "deno-aarch64-apple-darwin.zip",
                    "deno-aarch64-apple-darwin.zip.sha256sum",
                );
                #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
                let (asset, sum) = (
                    "deno-x86_64-apple-darwin.zip",
                    "deno-x86_64-apple-darwin.zip.sha256sum",
                );
                #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
                let (asset, sum) = (
                    "deno-aarch64-unknown-linux-gnu.zip",
                    "deno-aarch64-unknown-linux-gnu.zip.sha256sum",
                );
                #[cfg(not(any(
                    all(target_os = "macos", target_arch = "aarch64"),
                    all(target_os = "macos", target_arch = "x86_64"),
                    all(target_os = "linux", target_arch = "aarch64")
                )))]
                let (asset, sum) = (
                    "deno-x86_64-unknown-linux-gnu.zip",
                    "deno-x86_64-unknown-linux-gnu.zip.sha256sum",
                );

                Ok(OfficialReleaseMapping {
                    owner: "denoland",
                    repo: "deno",
                    asset_name: asset,
                    checksum_asset_name: sum,
                    packaging: ArtifactPackaging::ZipExtract {
                        target_filenames: vec!["deno".to_string()],
                    },
                })
            }
            ToolKind::Ffmpeg | ToolKind::Ffprobe | ToolKind::Ffplay => Err(AppError::Validation(
                "Automatic FFmpeg zip download is currently supported on Windows; please install ffmpeg via your system package manager".to_string(),
            )),
        }
    }
}

/// Validates and normalizes a 64-character lowercase SHA256 hex digest.
pub fn normalize_sha256(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(trimmed.to_ascii_lowercase())
    } else {
        None
    }
}

/// Parses GitHub release asset `digest` strings such as `"sha256:<64-hex>"`.
pub fn parse_github_digest(digest: &str) -> Option<String> {
    let trimmed = digest.trim();
    let hex_part = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))?;
    normalize_sha256(hex_part)
}

fn basename_of(raw_path: &str) -> &str {
    let cleaned = raw_path
        .trim()
        .trim_matches('"')
        .trim_start_matches('*')
        .trim_start_matches("./")
        .trim_start_matches(".\\");
    cleaned.rsplit(['/', '\\']).next().unwrap_or(cleaned)
}

/// Parses PowerShell `Get-FileHash | Format-List` output (used by official Windows Deno releases):
/// ```text
/// Algorithm : SHA256
/// Hash      : EFDEB5D7...
/// Path      : C:\a\deno\deno\target\release\deno-x86_64-pc-windows-msvc.zip
/// ```
fn parse_powershell_filehash(text: &str, artifact_name: &str) -> Option<String> {
    #[derive(Default)]
    struct Record {
        algorithm: Option<String>,
        hash: Option<String>,
        path: Option<String>,
    }

    let mut records: Vec<Record> = Vec::new();
    let mut current = Record::default();
    let mut last_field: Option<&'static str> = None;

    let flush_record = |records: &mut Vec<Record>, current: &mut Record| {
        if current.algorithm.is_some() || current.hash.is_some() || current.path.is_some() {
            records.push(std::mem::take(current));
        }
    };

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            flush_record(&mut records, &mut current);
            last_field = None;
            continue;
        }

        // Indented continuation line (e.g. wrapped Path in PowerShell Format-List)
        if (raw_line.starts_with(' ') || raw_line.starts_with('\t'))
            && !trimmed.contains(':')
            && let Some(field) = last_field
        {
            match field {
                "algorithm" => {
                    if let Some(v) = &mut current.algorithm {
                        v.push_str(trimmed);
                    }
                }
                "hash" => {
                    if let Some(v) = &mut current.hash {
                        v.push_str(trimmed);
                    }
                }
                "path" => {
                    if let Some(v) = &mut current.path {
                        v.push_str(trimmed);
                    }
                }
                _ => {}
            }
            continue;
        }

        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key_norm = key.trim().to_ascii_lowercase();
        let val_norm = value.trim().to_string();

        match key_norm.as_str() {
            "algorithm" => {
                if current.algorithm.is_some() {
                    flush_record(&mut records, &mut current);
                }
                current.algorithm = Some(val_norm);
                last_field = Some("algorithm");
            }
            "hash" => {
                if current.hash.is_some() {
                    flush_record(&mut records, &mut current);
                }
                current.hash = Some(val_norm);
                last_field = Some("hash");
            }
            "path" => {
                if current.path.is_some() {
                    flush_record(&mut records, &mut current);
                }
                current.path = Some(val_norm);
                last_field = Some("path");
            }
            _ => {
                last_field = None;
            }
        }
    }
    flush_record(&mut records, &mut current);

    let mut ci_fallback: Option<String> = None;
    for rec in records {
        if let Some(algo) = &rec.algorithm
            && !algo.trim().eq_ignore_ascii_case("sha256")
        {
            continue;
        }
        let Some(hash) = rec.hash.as_deref().and_then(normalize_sha256) else {
            continue;
        };
        let Some(path) = rec.path.as_deref() else {
            continue;
        };
        let base = basename_of(path);
        if base == artifact_name || path.trim() == artifact_name {
            return Some(hash);
        }
        if ci_fallback.is_none() && base.eq_ignore_ascii_case(artifact_name) {
            ci_fallback = Some(hash);
        }
    }

    ci_fallback
}

/// Parses GNU sha256sum (`SHA2-256SUMS`, `checksums.sha256`), BSD `SHA256 (file) = hash`,
/// PowerShell `Get-FileHash | Format-List` (`deno-*.zip.sha256sum` on Windows), or
/// single-file `.sha256sum` files to extract the expected SHA256 for `artifact_name`.
pub fn parse_sha256_for_artifact(checksum_text: &str, artifact_name: &str) -> AppResult<String> {
    let text = checksum_text.trim_start_matches('\u{feff}');
    let non_empty_lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();

    if non_empty_lines.is_empty() {
        return Err(AppError::Validation(format!(
            "Checksum manifest is empty for artifact '{artifact_name}'"
        )));
    }

    let mut ci_fallback: Option<String> = None;

    for line in &non_empty_lines {
        // BSD format: `SHA256 (filename) = <64-hex>`
        if let Some(rest) = line
            .strip_prefix("SHA256 (")
            .or_else(|| line.strip_prefix("sha256 ("))
            && let Some((raw_name, hash_part)) = rest.split_once(") =")
            && let Some(normalized_hash) = normalize_sha256(hash_part)
        {
            let base = basename_of(raw_name);
            if base == artifact_name || raw_name.trim() == artifact_name {
                return Ok(normalized_hash);
            }
            if ci_fallback.is_none() && base.eq_ignore_ascii_case(artifact_name) {
                ci_fallback = Some(normalized_hash);
            }
            continue;
        }

        // GNU sha256sum format: `<64-hex>  <filename>` or `<64-hex> *<filename>`
        let Some((hash_candidate, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let Some(normalized_hash) = normalize_sha256(hash_candidate) else {
            continue;
        };
        let raw_name = rest.trim();
        if raw_name.is_empty() {
            continue;
        }

        let cleaned = raw_name
            .trim_start_matches('*')
            .trim_start_matches("./")
            .trim_start_matches(".\\");
        let base_name = basename_of(cleaned);

        if base_name == artifact_name || cleaned == artifact_name {
            return Ok(normalized_hash);
        }
        if ci_fallback.is_none() && base_name.eq_ignore_ascii_case(artifact_name) {
            ci_fallback = Some(normalized_hash);
        }
    }

    if let Some(hash) = ci_fallback {
        return Ok(hash);
    }

    // PowerShell `Get-FileHash | Format-List` format (official Windows Deno `.sha256sum`).
    if let Some(ps_hash) = parse_powershell_filehash(text, artifact_name) {
        return Ok(ps_hash);
    }

    // Single-hash file fallback (e.g. `foo.zip.sha256sum` containing only the 64-hex hash).
    if non_empty_lines.len() == 1
        && let Some(only_hash) = normalize_sha256(non_empty_lines[0])
    {
        return Ok(only_hash);
    }

    Err(AppError::Validation(format!(
        "Could not find a valid SHA256 entry for '{artifact_name}' in checksum manifest"
    )))
}

// Numeric identifiers sort by digit count, then lexically, without integer overflow.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Identifier<'a> {
    Numeric(usize, &'a str),
    Text(&'a str),
}

fn valid_identifier(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn numeric_identifier(s: &str) -> Option<Identifier<'_>> {
    if s.is_empty() || (s.len() > 1 && s.starts_with('0')) || !s.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(Identifier::Numeric(s.len(), s))
}

fn strip_version_prefix(version: &str) -> &str {
    version.strip_prefix(['v', 'V']).unwrap_or(version)
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Semver<'a> {
    core: [Identifier<'a>; 3],
    stable: bool,
    prerelease: Vec<Identifier<'a>>,
}

fn parse_semver(version: &str) -> Option<Semver<'_>> {
    let mut version = strip_version_prefix(version);
    if let Some((base, build)) = version.split_once('+') {
        if !build.split('.').all(valid_identifier) {
            return None;
        }
        version = base;
    }
    let mut prerelease = Vec::new();
    if let Some((base, pre)) = version.split_once('-') {
        version = base;
        for part in pre.split('.') {
            if !valid_identifier(part) {
                return None;
            }
            prerelease.push(if part.bytes().all(|b| b.is_ascii_digit()) {
                numeric_identifier(part)?
            } else {
                Identifier::Text(part)
            });
        }
    }
    let mut parts = version.split('.');
    let core = [
        numeric_identifier(parts.next()?)?,
        numeric_identifier(parts.next()?)?,
        numeric_identifier(parts.next()?)?,
    ];
    parts.next().is_none().then_some(Semver {
        core,
        stable: prerelease.is_empty(),
        prerelease,
    })
}

pub fn is_newer_semver(current: &str, candidate: &str) -> Option<bool> {
    Some(parse_semver(candidate)? > parse_semver(current)?)
}

fn validate_http_url(raw: &str) -> AppResult<String> {
    let valid = raw.split_once("://").is_some_and(|(scheme, rest)| {
        (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            && !rest.starts_with('/')
    }) && !raw.contains('\\')
        && !raw.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        && url::Url::parse(raw).is_ok_and(|url| url.has_host());
    if !valid {
        return Err(AppError::Validation("Invalid HTTP(S) release URL".into()));
    }
    Ok(raw.to_string())
}

async fn fetch_github_release(client: &Client, api_url: &str) -> AppResult<reqwest::Response> {
    let response = client
        .get(api_url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await?;

    if !response.status().is_success() {
        return Err(AppError::Network(format!(
            "GitHub release API returned HTTP {} for {}",
            response.status(),
            api_url
        )));
    }

    Ok(response)
}

pub async fn check_app_update_from_api_url(
    client: &Client,
    api_url: &str,
    current_version: &str,
) -> AppResult<AppUpdateCheckResult> {
    let response = fetch_github_release(client, api_url).await?;
    let body = read_bounded_text(response, MAX_APP_RELEASE_BYTES).await?;
    let release: GithubRelease = serde_json::from_str(&body)?;
    let latest_tag = release.tag_name;
    let update_available = is_newer_semver(current_version, &latest_tag)
        .ok_or_else(|| AppError::Validation("Invalid application release version".into()))?;
    let release_url = release.html_url.unwrap_or_else(|| {
        format!("{GITHUB_WEB_BASE}/{APP_GITHUB_OWNER}/{APP_GITHUB_REPO}/releases/tag/{latest_tag}")
    });

    let find_suffix = |suffix: &str| {
        release
            .assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(suffix))
    };
    let installer = find_suffix("_x64-setup.exe").or_else(|| find_suffix("-setup.exe"));
    let checksum = installer
        .and_then(|asset| {
            let name = format!("{}.sha256", asset.name);
            release
                .assets
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case(&name))
        })
        .or_else(|| find_suffix(".sha256"))
        .or_else(|| find_suffix(".sha256sum"));
    let asset_url = |asset: &GithubAsset| validate_http_url(&asset.browser_download_url);

    Ok(AppUpdateCheckResult {
        current_version: strip_version_prefix(current_version).to_string(),
        latest_version: strip_version_prefix(&latest_tag).to_string(),
        latest_tag,
        update_available,
        release_url: validate_http_url(&release_url)?,
        installer_name: installer.map(|a| a.name.clone()),
        installer_url: installer.map(asset_url).transpose()?,
        checksum_url: checksum.map(asset_url).transpose()?,
        installer_sha256: installer
            .and_then(|a| a.digest.as_deref())
            .and_then(parse_github_digest),
        published_at: release.published_at,
    })
}

pub async fn check_official_app_update(
    client: &Client,
    current_version: &str,
) -> AppResult<AppUpdateCheckResult> {
    let url =
        format!("{GITHUB_API_BASE}/repos/{APP_GITHUB_OWNER}/{APP_GITHUB_REPO}/releases/latest");
    check_app_update_from_api_url(client, &url, current_version).await
}

fn is_github_asset(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url
            .host_str()
            .is_some_and(|host| host == "github.com" || host.ends_with(".githubusercontent.com"))
}

pub fn validate_trusted_release_asset_url(raw: &str, allow_local_http: bool) -> AppResult<String> {
    let validated = validate_http_url(raw)?;
    let url = url::Url::parse(raw)
        .map_err(|_| AppError::Validation("Invalid release asset URL".into()))?;
    let local = allow_local_http
        && url.scheme() == "http"
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
    if !local && !is_github_asset(&url) {
        return Err(AppError::Validation("Untrusted release asset URL".into()));
    }
    Ok(validated)
}

pub fn validate_installer_filename(name: &str) -> AppResult<String> {
    if name.chars().count() > 120
        || name.trim() != name
        || name.contains("..")
        || name.contains(['/', '\\', ':', '"', '<', '>', '|', '?', '*'])
        || name.chars().any(char::is_control)
        || !name.to_ascii_lowercase().ends_with("-setup.exe")
    {
        return Err(AppError::Validation("Invalid installer filename".into()));
    }
    Ok(name.to_owned())
}

pub fn compute_file_sha256(path: &Path) -> AppResult<String> {
    let mut file = File::open(path)?;
    let mut buffer = [0u8; 64 * 1024];
    let mut hash = Sha256::new();
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(hex::encode(hash.finalize()))
}

fn check_installer_hash(name: &str, expected: &str, actual: &str) -> AppResult<()> {
    if !expected.eq_ignore_ascii_case(actual) {
        return Err(AppError::ChecksumMismatch {
            artifact: name.into(),
            expected: expected.into(),
            actual: actual.into(),
        });
    }
    Ok(())
}

pub fn verify_staged_app_installer(
    path: &Path,
    expected_sha256: &str,
    installer_name: &str,
) -> AppResult<()> {
    validate_installer_filename(installer_name)?;
    let meta = fs::symlink_metadata(path)?;
    if path.file_name().and_then(|s| s.to_str()) != Some(installer_name)
        || !meta.is_file()
        || meta.is_symlink()
        || meta.len() == 0
        || meta.len() > MAX_APP_INSTALLER_BYTES
    {
        return Err(AppError::Validation("Invalid staged installer".into()));
    }
    check_installer_hash(installer_name, expected_sha256, &compute_file_sha256(path)?)
}

struct PartialInstaller(PathBuf);
impl Drop for PartialInstaller {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn remove_old_installers(dir: &Path, current: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.eq_ignore_ascii_case(current)
            && name.to_ascii_lowercase().ends_with("-setup.exe")
            && entry.file_type().is_ok_and(|t| t.is_file())
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

async fn stream_installer<F: FnMut(AppUpdateDownloadEvent)>(
    response: reqwest::Response,
    mut file: tokio::fs::File,
    token: &CancellationToken,
    on_event: &mut F,
) -> AppResult<(u64, String)> {
    let total_bytes = response.content_length();
    let mut hash = Sha256::new();
    let mut downloaded_bytes = 0u64;
    let mut last_bytes = 0;
    let mut last_tick = std::time::Instant::now();
    let mut stream = response.bytes_stream();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = token.cancelled() => return Err(AppError::Cancelled),
            next = stream.next() => next,
        };
        let Some(chunk) = chunk else { break };
        let data = chunk?;
        downloaded_bytes += data.len() as u64;
        if downloaded_bytes > MAX_APP_INSTALLER_BYTES {
            return Err(AppError::Validation("Installer exceeds 256 MiB".into()));
        }
        file.write_all(&data).await?;
        hash.update(&data);
        if downloaded_bytes - last_bytes >= 128 * 1024
            || last_tick.elapsed() >= Duration::from_millis(100)
        {
            let percent = total_bytes
                .filter(|&n| n > 0)
                .map_or(0.0, |n| 100.0 * downloaded_bytes as f64 / n as f64);
            on_event(AppUpdateDownloadEvent::Progress {
                downloaded_bytes,
                total_bytes,
                percent,
            });
            last_tick = std::time::Instant::now();
            last_bytes = downloaded_bytes;
        }
    }
    if downloaded_bytes == 0 || total_bytes.is_some_and(|n| n != downloaded_bytes) {
        return Err(AppError::Network(
            "Empty or incomplete installer download".into(),
        ));
    }
    file.flush().await?;
    file.sync_all().await?;
    if last_bytes != downloaded_bytes || total_bytes.is_none() {
        on_event(AppUpdateDownloadEvent::Progress {
            downloaded_bytes,
            total_bytes,
            percent: 100.0,
        });
    }
    Ok((downloaded_bytes, hex::encode(hash.finalize())))
}

pub async fn download_and_verify_app_update_from_api_url<F>(
    client: &Client,
    api_url: &str,
    current_version: &str,
    updates_dir: &Path,
    cancel_token: CancellationToken,
    allow_local_http: bool,
    mut on_event: F,
) -> AppResult<AppUpdateDownloadResult>
where
    F: FnMut(AppUpdateDownloadEvent) + Send,
{
    let result: AppResult<AppUpdateDownloadResult> = async {
        let check = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => return Err(AppError::Cancelled),
            check = check_app_update_from_api_url(client,api_url,current_version) => check?,
        };
        if !check.update_available {
            return Err(AppError::Validation(
                "Application is already up to date".into(),
            ));
        }
        let installer_name =
            validate_installer_filename(check.installer_name.as_deref().unwrap_or_default())?;
        let validate = |url: &str| validate_trusted_release_asset_url(url, allow_local_http);
        let spec = ResolvedArtifact {
            artifact_name: installer_name.clone(),
            download_url: validate(check.installer_url.as_deref().unwrap_or_default())?,
            checksum_url: check.checksum_url.as_deref().map(validate).transpose()?,
            expected_sha256: check.installer_sha256,
            release_tag: Some(check.latest_tag.clone()),
            packaging: ArtifactPackaging::DirectBinary {
                target_filename: installer_name.clone(),
            },
        };
        let (expected, response) = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => return Err(AppError::Cancelled),
            result = async {
                let expected = resolve_expected_sha256(client,&spec,Some(allow_local_http)).await?;
                let response = client.get(&spec.download_url).send().await?.error_for_status()?;
                Ok::<_,AppError>((expected,response))
            } => result?,
        };
        validate(response.url().as_str())?;
        if !response.status().is_success() {
            return Err(AppError::Network("Installer download failed".into()));
        }
        let total_bytes = response.content_length();
        if total_bytes.is_some_and(|n| n > MAX_APP_INSTALLER_BYTES) {
            return Err(AppError::Validation("Installer exceeds 256 MiB".into()));
        }
        on_event(AppUpdateDownloadEvent::Started {
            version: check.latest_version.clone(),
            installer_name: installer_name.clone(),
            total_bytes,
        });
        fs::create_dir_all(updates_dir)?;
        let metadata = fs::symlink_metadata(updates_dir)?;
        #[cfg(windows)]
        let redirected = std::os::windows::fs::MetadataExt::file_attributes(&metadata) & 0x400 != 0;
        #[cfg(not(windows))]
        let redirected = metadata.is_symlink();
        if !metadata.is_dir() || redirected {
            return Err(AppError::Validation("Invalid updates directory".into()));
        }
        let dir = dunce::canonicalize(updates_dir)?;
        let path = dir.join(&installer_name);
        let part_path = dir.join(format!("{installer_name}.{}.part", Uuid::new_v4()));
        let file = File::create_new(&part_path)?;
        let part = PartialInstaller(part_path);
        let (size_bytes, sha256) = stream_installer(
            response,
            tokio::fs::File::from_std(file),
            &cancel_token,
            &mut on_event,
        )
        .await?;
        if cancel_token.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        on_event(AppUpdateDownloadEvent::Verifying);
        check_installer_hash(&installer_name, &expected, &sha256)?;
        if cancel_token.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        fs::rename(&part.0, &path)?;
        remove_old_installers(&dir, &installer_name);
        Ok(AppUpdateDownloadResult {
            version: check.latest_version,
            latest_tag: check.latest_tag,
            installer_name,
            path: path.to_string_lossy().into_owned(),
            sha256,
            size_bytes,
        })
    }
    .await;
    on_event(match &result {
        Ok(result) => AppUpdateDownloadEvent::Verified {
            result: result.clone(),
        },
        Err(AppError::Cancelled) => AppUpdateDownloadEvent::Cancelled,
        Err(err) => AppUpdateDownloadEvent::Error {
            code: err.code().into(),
            message: err.to_string(),
        },
    });
    result
}

pub async fn download_and_verify_official_app_update<F>(
    client: &Client,
    current_version: &str,
    updates_dir: &Path,
    cancel_token: CancellationToken,
    on_event: F,
) -> AppResult<AppUpdateDownloadResult>
where
    F: FnMut(AppUpdateDownloadEvent) + Send,
{
    let url =
        format!("{GITHUB_API_BASE}/repos/{APP_GITHUB_OWNER}/{APP_GITHUB_REPO}/releases/latest");
    download_and_verify_app_update_from_api_url(
        client,
        &url,
        current_version,
        updates_dir,
        cancel_token,
        false,
        on_event,
    )
    .await
}

/// Resolves release assets from a GitHub Releases API JSON endpoint.
pub async fn resolve_release_from_api_url(
    client: &Client,
    api_url: &str,
    asset_name: &str,
    checksum_asset_name: &str,
    packaging: ArtifactPackaging,
) -> AppResult<ResolvedArtifact> {
    let response = fetch_github_release(client, api_url).await?;
    let release: GithubRelease = response.json().await?;

    let binary_asset = release
        .assets
        .iter()
        .find(|asset| asset.name == asset_name)
        .ok_or_else(|| {
            AppError::Network(format!(
                "Asset '{asset_name}' not found in release '{}'",
                release.tag_name
            ))
        })?;

    let checksum_url = release
        .assets
        .iter()
        .find(|asset| asset.name == checksum_asset_name)
        .map(|asset| asset.browser_download_url.clone());

    let expected_sha256 = binary_asset.digest.as_deref().and_then(parse_github_digest);

    Ok(ResolvedArtifact {
        artifact_name: asset_name.to_string(),
        download_url: binary_asset.browser_download_url.clone(),
        checksum_url,
        expected_sha256,
        release_tag: Some(release.tag_name),
        packaging,
    })
}

fn extract_release_tag_from_url(url: &reqwest::Url) -> Option<String> {
    let (_, after_tag) = url.path().split_once("/releases/tag/")?;
    let trimmed = after_tag.trim_end_matches('/');
    if trimmed.is_empty() || trimmed.contains('/') {
        None
    } else {
        Some(trimmed.to_string())
    }
}

async fn resolve_official_artifact_with_bases(
    client: &Client,
    tool: ToolKind,
    api_base: &str,
    web_base: &str,
) -> AppResult<ResolvedArtifact> {
    let mapping = official_mapping_for(tool)?;
    let api_base = api_base.trim_end_matches('/');
    let web_base = web_base.trim_end_matches('/');
    let api_url = format!(
        "{api_base}/repos/{}/{}/releases/latest",
        mapping.owner, mapping.repo
    );

    match resolve_release_from_api_url(
        client,
        &api_url,
        mapping.asset_name,
        mapping.checksum_asset_name,
        mapping.packaging.clone(),
    )
    .await
    {
        Ok(resolved) => Ok(resolved),
        Err(_) => {
            // Fallback when GitHub API is rate-limited: resolve the web redirect for `releases/latest`
            // so binary and checksum URLs remain pinned to the exact same release tag.
            let latest_web = format!(
                "{web_base}/{}/{}/releases/latest",
                mapping.owner, mapping.repo
            );
            let resp = client.head(&latest_web).send().await?;
            if !resp.status().is_success() {
                return Err(AppError::Network(format!(
                    "GitHub release fallback returned HTTP {} for {}",
                    resp.status(),
                    latest_web
                )));
            }

            let tag = extract_release_tag_from_url(resp.url());
            let base = match &tag {
                Some(t) => format!(
                    "{web_base}/{}/{}/releases/download/{t}",
                    mapping.owner, mapping.repo
                ),
                None => format!(
                    "{web_base}/{}/{}/releases/latest/download",
                    mapping.owner, mapping.repo
                ),
            };

            Ok(ResolvedArtifact {
                artifact_name: mapping.asset_name.to_string(),
                download_url: format!("{base}/{}", mapping.asset_name),
                checksum_url: Some(format!("{base}/{}", mapping.checksum_asset_name)),
                expected_sha256: None,
                release_tag: tag,
                packaging: mapping.packaging,
            })
        }
    }
}

async fn resolve_official_artifact(client: &Client, tool: ToolKind) -> AppResult<ResolvedArtifact> {
    resolve_official_artifact_with_bases(client, tool, GITHUB_API_BASE, GITHUB_WEB_BASE).await
}

/// yt-dlp releases are tagged `YYYY.MM.DD`, with an optional build number.
fn is_ytdlp_version(tag: &str) -> bool {
    let parts: Vec<&str> = tag.split('.').collect();
    matches!(parts.len(), 3 | 4)
        && parts[0].len() == 4
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

async fn latest_ytdlp_version_with_bases(
    client: &Client,
    api_base: &str,
    web_base: &str,
) -> AppResult<String> {
    resolve_official_artifact_with_bases(client, ToolKind::YtDlp, api_base, web_base)
        .await?
        .release_tag
        .filter(|tag| is_ytdlp_version(tag))
        .ok_or_else(|| AppError::Network("Could not read the latest yt-dlp version".into()))
}

/// Returns the version of the latest stable yt-dlp release without downloading it.
pub async fn latest_official_ytdlp_version(client: &Client) -> AppResult<String> {
    latest_ytdlp_version_with_bases(client, GITHUB_API_BASE, GITHUB_WEB_BASE).await
}

async fn read_bounded_text(response: reqwest::Response, max_bytes: usize) -> AppResult<String> {
    let mut buf = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk?;
        if buf.len().saturating_add(bytes.len()) > max_bytes {
            return Err(AppError::Validation(format!(
                "Response exceeded maximum allowed size ({max_bytes} bytes)"
            )));
        }
        buf.extend_from_slice(&bytes);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

async fn resolve_expected_sha256(
    client: &Client,
    spec: &ResolvedArtifact,
    app_allow_local_http: Option<bool>,
) -> AppResult<String> {
    let manifest_hash = match &spec.checksum_url {
        Some(url) => {
            let response = client.get(url).send().await?;
            if let Some(allow_local) = app_allow_local_http {
                validate_trusted_release_asset_url(response.url().as_str(), allow_local)?;
            }
            if !response.status().is_success() {
                return Err(AppError::Network(format!(
                    "Failed to download checksum file {} (HTTP {})",
                    url,
                    response.status()
                )));
            }
            let text = read_bounded_text(response, MAX_CHECKSUM_MANIFEST_BYTES).await?;
            Some(parse_sha256_for_artifact(&text, &spec.artifact_name)?)
        }
        None => None,
    };

    match (manifest_hash, &spec.expected_sha256) {
        (Some(from_manifest), Some(from_digest)) => {
            let normalized_digest = normalize_sha256(from_digest).ok_or_else(|| {
                AppError::Validation(format!(
                    "Invalid SHA256 digest format for '{}'",
                    spec.artifact_name
                ))
            })?;
            if from_manifest != normalized_digest {
                return Err(AppError::ChecksumMismatch {
                    artifact: spec.artifact_name.clone(),
                    expected: from_manifest,
                    actual: normalized_digest,
                });
            }
            Ok(from_manifest)
        }
        (Some(from_manifest), None) => Ok(from_manifest),
        (None, Some(from_digest)) => normalize_sha256(from_digest).ok_or_else(|| {
            AppError::Validation(format!(
                "Invalid SHA256 digest format for '{}'",
                spec.artifact_name
            ))
        }),
        (None, None) => Err(AppError::Validation(format!(
            "Refusing to install '{}' without a verified SHA256 checksum",
            spec.artifact_name
        ))),
    }
}

#[cfg(unix)]
fn set_executable_permissions(path: &Path) -> AppResult<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)?;
    Ok(())
}

#[cfg(not(unix))]
fn set_executable_permissions(_path: &Path) -> AppResult<()> {
    Ok(())
}

fn non_empty_parent(path: &Path) -> Option<&Path> {
    path.parent().filter(|p| !p.as_os_str().is_empty())
}

fn backup_path_for(dest: &Path) -> PathBuf {
    let parent = non_empty_parent(dest).unwrap_or_else(|| Path::new("."));
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("binary");
    parent.join(format!(".{name}.{}.old", Uuid::new_v4().simple()))
}

fn cleanup_stale_old_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let Some((binary, id)) = name_str
            .strip_prefix('.')
            .and_then(|name| name.strip_suffix(".old"))
            .and_then(|name| name.rsplit_once('.'))
        else {
            continue;
        };
        // Leave unrelated files and the only remaining copy after a failed rollback intact.
        if ToolKind::ALL
            .iter()
            .any(|tool| tool.binary_name() == binary)
            && id.len() == 32
            && Uuid::parse_str(id).is_ok_and(|uuid| uuid.get_version_num() == 4)
            && dir.join(binary).is_file()
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Atomically replaces `dest` with `staged_tmp` inside the same filesystem directory.
/// On Windows, if `dest` is currently executing (blocking direct overwrite), it safely
/// renames the running binary aside to a hidden `.old` sibling, moves `staged_tmp` into
/// place, and best-effort removes the `.old` file (rolling back on failure).
pub fn atomic_replace_file(staged_tmp: &Path, dest: &Path) -> AppResult<()> {
    if let Some(parent) = non_empty_parent(dest) {
        fs::create_dir_all(parent)?;
    }
    set_executable_permissions(staged_tmp)?;

    match fs::rename(staged_tmp, dest) {
        Ok(()) => Ok(()),
        Err(initial_err) => {
            #[cfg(windows)]
            if dest.is_file() {
                let backup = backup_path_for(dest);
                if fs::rename(dest, &backup).is_ok() {
                    match fs::rename(staged_tmp, dest) {
                        Ok(()) => {
                            let _ = fs::remove_file(&backup);
                            return Ok(());
                        }
                        Err(second_err) => {
                            let _ = fs::rename(&backup, dest);
                            let _ = fs::remove_file(staged_tmp);
                            return Err(AppError::Io(second_err));
                        }
                    }
                }
            }

            let _ = fs::remove_file(staged_tmp);
            Err(AppError::Io(initial_err))
        }
    }
}

pub(crate) struct Download<'a> {
    pub name: &'a str,
    pub url: &'a str,
    pub sha256: &'a str,
    pub limit: u64,
    pub exact_size: bool,
}

pub(crate) async fn download_verified(
    client: &Client,
    spec: Download<'_>,
    path: &Path,
    token: &CancellationToken,
    mut progress: impl FnMut(u64, bool),
) -> AppResult<String> {
    let Download {
        name,
        url,
        sha256: expected,
        limit,
        exact_size,
    } = spec;
    let response = tokio::select! {
        biased;
        _ = token.cancelled() => return Err(AppError::Cancelled),
        response = client.get(url).send() => response?,
    };
    if !response.status().is_success() {
        return Err(AppError::Network(format!(
            "Download failed for '{url}' (HTTP {})",
            response.status()
        )));
    }
    let total = response.content_length();
    if exact_size && total.is_some_and(|len| len != limit) {
        return Err(AppError::Network(format!("Unexpected size for {name}")));
    }
    let mut file = tokio::fs::File::create_new(path).await?;
    let mut hasher = Sha256::new();
    let mut stream = response.bytes_stream();
    let mut received = 0;
    let mut last = 0;
    loop {
        let chunk = tokio::select! {
            biased;
            _ = token.cancelled() => return Err(AppError::Cancelled),
            chunk = stream.next() => chunk,
        };
        let Some(chunk) = chunk else { break };
        let bytes = chunk?;
        received += bytes.len() as u64;
        if received > limit {
            return Err(AppError::Validation(format!(
                "Tool download exceeds {limit} bytes"
            )));
        }
        hasher.update(&bytes);
        file.write_all(&bytes).await?;
        if received - last >= 256 * 1024 {
            progress(received, false);
            last = received;
        }
    }
    file.flush().await?;
    file.sync_all().await?;
    progress(received, true);
    if (exact_size && received != limit) || total.is_some_and(|len| len != received) {
        return Err(AppError::Network("Incomplete download".into()));
    }
    let actual = hex::encode(hasher.finalize());
    if actual != expected {
        return Err(AppError::ChecksumMismatch {
            artifact: name.to_owned(),
            expected: expected.to_owned(),
            actual,
        });
    }
    Ok(actual)
}

fn extract_zip_binaries_atomically(
    zip_path: &Path,
    managed_bin_dir: &Path,
    target_filenames: &[String],
) -> AppResult<Vec<PathBuf>> {
    extract_zip_binaries(
        zip_path,
        managed_bin_dir,
        target_filenames,
        None,
        MAX_EXTRACTED_BINARY_BYTES,
        &CancellationToken::new(),
    )
}

pub(crate) fn extract_zip_binaries(
    zip_path: &Path,
    managed_bin_dir: &Path,
    target_filenames: &[String],
    exact_prefix: Option<&str>,
    limit: u64,
    token: &CancellationToken,
) -> AppResult<Vec<PathBuf>> {
    let archive_file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(archive_file)?;

    let mut staged: HashMap<String, PathBuf> = HashMap::new();
    let cleanup_staged = |entries: &HashMap<String, PathBuf>| {
        for path in entries.values() {
            let _ = fs::remove_file(path);
        }
    };

    for idx in 0..archive.len() {
        if token.is_cancelled() {
            cleanup_staged(&staged);
            return Err(AppError::Cancelled);
        }
        let entry = archive
            .by_index(idx)
            .inspect_err(|_| cleanup_staged(&staged))?;
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }

        // Strict filename-only matching prevents Zip-Slip path traversal completely.
        let entry_name = entry
            .name()
            .inspect_err(|_| cleanup_staged(&staged))?
            .into_owned();
        let base_name = entry_name.rsplit(['/', '\\']).next().unwrap_or(&entry_name);

        let Some(matched_target) = target_filenames.iter().find(|expected| match exact_prefix {
            Some(prefix) => entry_name.strip_prefix(prefix) == Some(expected.as_str()),
            None => expected.eq_ignore_ascii_case(base_name),
        }) else {
            continue;
        };

        if staged.contains_key(matched_target) {
            continue;
        }

        if entry.size() > limit {
            cleanup_staged(&staged);
            return Err(AppError::Archive(format!(
                "Archive entry '{}' exceeds maximum allowed size ({limit} bytes)",
                entry_name
            )));
        }

        let stage_path = managed_bin_dir.join(format!(
            ".{matched_target}.{}.stage.tmp",
            Uuid::new_v4().simple()
        ));

        let write_result = (|| -> AppResult<()> {
            let mut out = File::create(&stage_path)?;
            let mut limited = entry.take(limit + 1);
            let copied = std::io::copy(&mut limited, &mut out)?;
            if copied > limit {
                return Err(AppError::Archive(format!(
                    "Archive entry '{}' exceeded maximum allowed uncompressed size ({limit} bytes)",
                    entry_name
                )));
            }
            out.flush()?;
            out.sync_all()?;
            set_executable_permissions(&stage_path)?;
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&stage_path);
            cleanup_staged(&staged);
            return Err(err);
        }

        staged.insert(matched_target.clone(), stage_path);
    }

    // Ensure every expected binary was present before replacing any existing files.
    for required in target_filenames {
        if !staged.contains_key(required) {
            cleanup_staged(&staged);
            return Err(AppError::Archive(format!(
                "Archive '{}' did not contain required binary '{}'",
                zip_path.display(),
                required
            )));
        }
    }

    // Replace all binaries with rollback on partial failure so a suite (ffmpeg/ffprobe/ffplay)
    // is never left half-upgraded.
    let mut committed: Vec<(PathBuf, Option<PathBuf>)> = Vec::with_capacity(target_filenames.len());
    let rollback = |committed: &[(PathBuf, Option<PathBuf>)],
                    remaining_staged: &HashMap<String, PathBuf>| {
        for (dest, backup) in committed.iter().rev() {
            let _ = fs::remove_file(dest);
            if let Some(old) = backup {
                let _ = fs::rename(old, dest);
            }
        }
        cleanup_staged(remaining_staged);
    };

    for target in target_filenames {
        let stage_path = staged.remove(target).expect("verified staged binary");
        let final_path = managed_bin_dir.join(target);

        if final_path.exists() && !final_path.is_file() {
            let _ = fs::remove_file(&stage_path);
            rollback(&committed, &staged);
            return Err(AppError::Validation(format!(
                "Cannot replace a non-file tool path: {}",
                final_path.display()
            )));
        }
        let backup = if final_path.exists() {
            let old = backup_path_for(&final_path);
            if let Err(err) = fs::rename(&final_path, &old) {
                let _ = fs::remove_file(&stage_path);
                rollback(&committed, &staged);
                return Err(AppError::Io(err));
            }
            Some(old)
        } else {
            None
        };

        if let Err(err) = fs::rename(&stage_path, &final_path) {
            let _ = fs::remove_file(&stage_path);
            if let Some(old) = backup {
                let _ = fs::rename(&old, &final_path);
            }
            rollback(&committed, &staged);
            return Err(AppError::Io(err));
        }

        committed.push((final_path, backup));
    }

    let mut placed = Vec::with_capacity(committed.len());
    for (final_path, backup) in committed {
        if let Some(old) = backup {
            // Best-effort removal; if running on Windows, swept on next install.
            let _ = fs::remove_file(old);
        }
        placed.push(final_path);
    }

    Ok(placed)
}

/// Downloads a resolved artifact, verifies its SHA256 digest strictly, and places
/// the resulting binary (or extracted archive binaries) atomically into `managed_bin_dir`.
pub async fn install_resolved_artifact(
    client: &Client,
    spec: &ResolvedArtifact,
    managed_bin_dir: &Path,
    requested_tool: ToolKind,
) -> AppResult<ToolInstallResult> {
    let expected_sha256 = resolve_expected_sha256(client, spec, None).await?;
    fs::create_dir_all(managed_bin_dir)?;
    cleanup_stale_old_files(managed_bin_dir);

    let download_tmp = managed_bin_dir.join(format!(
        ".download-{}-{}.tmp",
        requested_tool.id(),
        Uuid::new_v4().simple()
    ));

    let actual_sha256 = download_verified(
        client,
        Download {
            name: &spec.artifact_name,
            url: &spec.download_url,
            sha256: &expected_sha256,
            limit: MAX_DOWNLOAD_BYTES,
            exact_size: false,
        },
        &download_tmp,
        &CancellationToken::new(),
        |_, _| {},
    )
    .await
    .inspect_err(|_| {
        let _ = fs::remove_file(&download_tmp);
    })?;

    let installed_binaries = match &spec.packaging {
        ArtifactPackaging::DirectBinary { target_filename } => {
            let final_path = managed_bin_dir.join(target_filename);
            atomic_replace_file(&download_tmp, &final_path)?;
            vec![final_path]
        }
        ArtifactPackaging::ZipExtract { target_filenames } => {
            let zip_tmp = download_tmp.clone();
            let bin_dir = managed_bin_dir.to_path_buf();
            let targets = target_filenames.clone();
            let join_res = tokio::task::spawn_blocking(move || {
                extract_zip_binaries_atomically(&zip_tmp, &bin_dir, &targets)
            })
            .await;
            let _ = fs::remove_file(&download_tmp);
            join_res
                .map_err(|err| AppError::Internal(format!("Zip extraction task failed: {err}")))??
        }
    };

    let primary_path = managed_bin_dir.join(requested_tool.binary_name());
    let final_primary = if primary_path.is_file() {
        primary_path
    } else {
        installed_binaries
            .first()
            .cloned()
            .ok_or_else(|| AppError::Internal("No binaries installed".to_string()))?
    };

    let version = probe_tool_version(requested_tool, &final_primary)
        .await
        .ok();

    Ok(ToolInstallResult {
        tool: requested_tool,
        path: final_primary,
        version,
        release_tag: spec.release_tag.clone(),
        sha256: actual_sha256,
        installed_binaries,
    })
}

/// Downloads, SHA256-verifies, and atomically installs or updates an official tool binary
/// into `managed_bin_dir`.
pub async fn install_or_update_official_tool(
    client: &Client,
    tool: ToolKind,
    managed_bin_dir: &Path,
) -> AppResult<ToolInstallResult> {
    let resolved = resolve_official_artifact(client, tool).await?;
    install_resolved_artifact(client, &resolved, managed_bin_dir, tool).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use zip::write::SimpleFileOptions;

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hex::encode(hasher.finalize())
    }

    pub(crate) fn build_test_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = SimpleFileOptions::default();
            for (name, data) in entries {
                writer.start_file(*name, options).expect("start zip entry");
                writer.write_all(data).expect("write zip entry");
            }
            writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    pub(crate) async fn spawn_mock_http_server(
        routes: HashMap<String, (u16, String, Vec<u8>)>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local test server");
        let addr = listener.local_addr().expect("local addr");
        let routes = Arc::new(routes);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let routes = Arc::clone(&routes);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");

                    let (status, content_type, body) = routes
                        .get(path)
                        .cloned()
                        .unwrap_or_else(|| (404, "text/plain".to_string(), b"not found".to_vec()));

                    let header = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });

        (format!("http://{addr}"), handle)
    }

    #[test]
    fn app_update_restricts_asset_hosts_and_installer_names() {
        for host in [
            "github.com",
            "objects.githubusercontent.com",
            "release-assets.githubusercontent.com",
            "cdn.githubusercontent.com",
        ] {
            assert!(
                validate_trusted_release_asset_url(&format!("https://{host}/file"), false).is_ok()
            );
        }
        for bad in [
            "http://github.com/app",
            "https://evilgithubusercontent.com/file",
            "https://github.com.example.org/file",
            "https://evil.test@github.com/file",
            "https://github.com@bad.test/file",
            "ftp://github.com/file",
            "http://example.com",
        ] {
            assert!(validate_trusted_release_asset_url(bad, true).is_err());
        }
        for url in ["http://127.0.0.1:1234/a", "http://localhost/file"] {
            assert!(validate_trusted_release_asset_url(url, false).is_err());
            assert!(validate_trusted_release_asset_url(url, true).is_ok());
        }
        assert!(validate_installer_filename("Media Tool_x64-SETUP.EXE").is_ok());
        for bad in [
            "app.exe",
            "../x-setup.exe",
            r"a\b-setup.exe",
            "x:y-setup.exe",
            "a\n-setup.exe",
            "x..y-setup.exe",
            "x-setup.exe.cmd",
            &format!("{}-setup.exe", "x".repeat(111)),
        ] {
            assert!(validate_installer_filename(bad).is_err());
        }
    }

    const INSTALLER: &str = "Media_x64-setup.exe";
    async fn mock_app_download(
        dir: &Path,
        bytes: Vec<u8>,
        digest: Option<&str>,
        manifest: Option<&str>,
        cancel_on_progress: bool,
    ) -> (
        AppResult<AppUpdateDownloadResult>,
        Vec<AppUpdateDownloadEvent>,
    ) {
        let (assets, server) = spawn_mock_http_server(HashMap::from([
            (
                "/installer".into(),
                (200, "application/octet-stream".into(), bytes),
            ),
            (
                "/manifest".into(),
                (
                    200,
                    "text/plain".into(),
                    format!("{} *{INSTALLER}\n", manifest.unwrap_or_default()).into_bytes(),
                ),
            ),
        ]))
        .await;
        let mut files = vec![serde_json::json!({
            "name": INSTALLER, "browser_download_url": format!("{assets}/installer"),
            "digest":digest.map(|hash|format!("sha256:{hash}"))
        })];
        if manifest.is_some() {
            files.push(serde_json::json!({"name":format!("{INSTALLER}.sha256"),"browser_download_url":format!("{assets}/manifest")}));
        }
        let body = serde_json::json!({"tag_name":"v3.5.1","assets":files});
        let (api, api_server) = spawn_mock_http_server(HashMap::from([(
            "/latest".into(),
            (
                200,
                "application/json".into(),
                serde_json::to_vec(&body).unwrap(),
            ),
        )]))
        .await;
        let token = CancellationToken::new();
        let mut events = Vec::new();
        let result = download_and_verify_app_update_from_api_url(
            &Client::builder().no_proxy().build().unwrap(),
            &format!("{api}/latest"),
            "3.5.0",
            dir,
            token.clone(),
            true,
            |event| {
                if cancel_on_progress && matches!(event, AppUpdateDownloadEvent::Progress { .. }) {
                    assert!(
                        fs::read_dir(dir)
                            .unwrap()
                            .flatten()
                            .any(|f| f.path().extension().is_some_and(|s| s == "part"))
                    );
                    token.cancel();
                }
                events.push(event);
            },
        )
        .await;
        server.abort();
        api_server.abort();
        assert!(
            !fs::read_dir(dir)
                .unwrap()
                .flatten()
                .any(|f| f.path().extension().is_some_and(|s| s == "part"))
        );
        (result, events)
    }

    #[tokio::test]
    async fn app_update_streams_verifies_publishes_and_rechecks_before_launch() {
        let dir = tempdir().unwrap();
        let stale = dir.path().join("old-setup.exe");
        let unrelated = dir.path().join("other.exe");
        for path in [&stale, &unrelated, &dir.path().join(INSTALLER)] {
            fs::write(path, b"old").unwrap();
        }
        let bytes = vec![42; 400_000];
        let hash = sha256_hex(&bytes);
        let (result, events) =
            mock_app_download(dir.path(), bytes.clone(), Some(&hash), Some(&hash), false).await;
        let result = result.unwrap();
        assert_eq!(result.version, "3.5.1");
        assert_eq!(result.size_bytes, 400_000);
        assert_eq!(result.sha256, hash);
        assert!(matches!(
            events.first(),
            Some(AppUpdateDownloadEvent::Started {
                total_bytes: Some(400_000),
                ..
            })
        ));
        assert!(events.iter().any(|e| matches!(
            e,
            AppUpdateDownloadEvent::Progress {
                downloaded_bytes: 400_000,
                percent: 100.0,
                ..
            }
        )));
        assert!(
            matches!(&events[events.len()-2..],[AppUpdateDownloadEvent::Verifying,AppUpdateDownloadEvent::Verified{result:r}] if r==&result)
        );
        assert!(!stale.exists() && unrelated.exists());
        let path = Path::new(&result.path);
        assert_eq!(fs::read(path).unwrap(), bytes);
        verify_staged_app_installer(path, &hash, INSTALLER).unwrap();
        assert!(verify_staged_app_installer(path, &hash, "other-setup.exe").is_err());
        fs::write(path, b"tampered").unwrap();
        assert!(matches!(
            verify_staged_app_installer(path, &hash, INSTALLER),
            Err(AppError::ChecksumMismatch { .. })
        ));
    }

    #[tokio::test]
    async fn app_update_rejects_missing_and_conflicting_checksums_before_download() {
        let dir = tempdir().unwrap();
        let (result, events) = mock_app_download(dir.path(), vec![1], None, None, false).await;
        assert!(matches!(result, Err(AppError::Validation(_))));
        assert!(matches!(
            events.as_slice(),
            [AppUpdateDownloadEvent::Error { .. }]
        ));
        let (result, events) = mock_app_download(
            dir.path(),
            vec![1],
            Some(&"ab".repeat(32)),
            Some(&"cd".repeat(32)),
            false,
        )
        .await;
        assert!(matches!(result, Err(AppError::ChecksumMismatch { .. })));
        assert!(matches!(
            events.as_slice(),
            [AppUpdateDownloadEvent::Error { .. }]
        ));
        assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn app_update_mismatch_and_cancel_remove_partial_file_and_preserve_prior_installer() {
        let dir = tempdir().unwrap();
        let original = dir.path().join(INSTALLER);
        fs::write(&original, b"previous").unwrap();
        let (result, events) =
            mock_app_download(dir.path(), vec![1], None, Some(&"ab".repeat(32)), false).await;
        assert!(matches!(result, Err(AppError::ChecksumMismatch { .. })));
        assert!(
            matches!(events.last(),Some(AppUpdateDownloadEvent::Error{code,..}) if code=="CHECKSUM_MISMATCH")
        );
        let (result, events) = mock_app_download(
            dir.path(),
            vec![1; 500_000],
            Some(&"ab".repeat(32)),
            None,
            true,
        )
        .await;
        assert!(matches!(result, Err(AppError::Cancelled)));
        assert_eq!(events.last(), Some(&AppUpdateDownloadEvent::Cancelled));
        assert_eq!(fs::read(original).unwrap(), b"previous");
    }

    #[tokio::test]
    async fn app_update_refuses_untrusted_urls_and_current_version() {
        for (tag, asset, checksum) in [
            ("v3.5.0", "https://github.com/a", "https://github.com/b"),
            (
                "v3.5.1",
                "https://example.invalid/a",
                "https://github.com/b",
            ),
            (
                "v3.5.1",
                "https://github.com/a",
                "https://example.invalid/b",
            ),
        ] {
            let body = serde_json::json!({"tag_name":tag,"assets":[
                {"name":INSTALLER,"browser_download_url":asset},
                {"name":"checks.sha256","browser_download_url":checksum}
            ]});
            let (base, server) = spawn_mock_http_server(HashMap::from([(
                "/latest".into(),
                (
                    200,
                    "application/json".into(),
                    serde_json::to_vec(&body).unwrap(),
                ),
            )]))
            .await;
            let client = Client::builder()
                .no_proxy()
                .resolve_to_addrs("github.com", &[])
                .resolve_to_addrs("example.invalid", &[])
                .build()
                .unwrap();
            let result = download_and_verify_app_update_from_api_url(
                &client,
                &format!("{base}/latest"),
                "3.5.0",
                tempdir().unwrap().path(),
                CancellationToken::new(),
                false,
                |_| {},
            )
            .await;
            server.abort();
            assert!(matches!(result, Err(AppError::Validation(_))));
        }
    }

    #[test]
    fn app_versions_follow_semver_precedence() {
        let ordered = [
            "v2.99.99",
            "V3.0.0",
            "3.1.0-1",
            "3.1.0-alpha",
            "3.1.0-alpha.2",
            "3.1.0-alpha.10",
            "3.1.0-beta.1",
            "3.1.0",
            "3.1.1",
            "3.10.0",
            "10.0.0",
        ];
        for pair in ordered.windows(2) {
            assert_eq!(is_newer_semver(pair[0], pair[1]), Some(true));
            assert_eq!(is_newer_semver(pair[1], pair[0]), Some(false));
        }
        assert_eq!(is_newer_semver("3.0.0+abc", "v3.0.0+def"), Some(false));
        for invalid in [
            "3",
            "3.1",
            "3.1.0.0",
            "03.1.0",
            "3.1.0-alpha.01",
            "3.1.0-",
            "3.1.0-a..b",
            "3.1.0+",
            "3.1.0+bad!",
            "vv3.1.0",
        ] {
            assert_eq!(is_newer_semver("3.0.0", invalid), None);
            assert_eq!(is_newer_semver(invalid, "3.0.0"), None);
        }
    }

    async fn check_mock_release(
        status: u16,
        body: serde_json::Value,
    ) -> AppResult<AppUpdateCheckResult> {
        let (url, server) = spawn_mock_http_server(HashMap::from([(
            "/latest".into(),
            (
                status,
                "application/json".into(),
                serde_json::to_vec(&body).unwrap(),
            ),
        )]))
        .await;
        let result = check_app_update_from_api_url(
            &Client::builder().no_proxy().build().unwrap(),
            &format!("{url}/latest"),
            "3.0.0",
        )
        .await;
        server.abort();
        result
    }

    #[tokio::test]
    async fn app_update_selects_x64_matching_checksum_and_digest() {
        let sha = "ab".repeat(32);
        let result = check_mock_release(200,serde_json::json!({
            "tag_name":"v3.1.0", "html_url":"https://example.org/release", "published_at":"2026-12-12T00:00:00Z",
            "assets":[
                {"name":"other-setup.exe","browser_download_url":"https://example.org/other"},
                {"name":"other.sha256","browser_download_url":"https://example.org/other-sha"},
                {"name":"app_X64-SETUP.EXE","browser_download_url":"https://example.org/app","digest":format!("sha256:{sha}")},
                {"name":"app_x64-setup.exe.sha256","browser_download_url":"https://example.org/check"}
            ]
        })).await.unwrap();
        assert!(result.update_available);
        assert_eq!(result.latest_version, "3.1.0");
        assert_eq!(result.latest_tag, "v3.1.0");
        assert_eq!(result.release_url, "https://example.org/release");
        assert_eq!(result.installer_name.as_deref(), Some("app_X64-SETUP.EXE"));
        assert_eq!(
            result.installer_url.as_deref(),
            Some("https://example.org/app")
        );
        assert_eq!(
            result.checksum_url.as_deref(),
            Some("https://example.org/check")
        );
        assert_eq!(result.installer_sha256, Some(sha));
        assert!(result.published_at.is_some());
    }

    #[tokio::test]
    async fn app_update_handles_fallback_links_and_current_version() {
        let result = check_mock_release(
            200,
            serde_json::json!({
                "tag_name":"v3.0.0", "assets":[
                    {"name":"app-setup.exe","browser_download_url":"https://example.org/app"},
                    {"name":"checks.sha256sum","browser_download_url":"http://example.org/check"}
                ]
            }),
        )
        .await
        .unwrap();
        assert!(!result.update_available);
        assert_eq!(
            result.release_url,
            "https://github.com/RPM147/YT-DLP-Media-Tool/releases/tag/v3.0.0"
        );
        assert_eq!(
            result.checksum_url.as_deref(),
            Some("http://example.org/check")
        );
        assert!(result.installer_sha256.is_none());
    }

    #[tokio::test]
    async fn app_update_rejects_http_errors_oversize_invalid_versions_and_unsafe_links() {
        use serde_json::json;
        assert!(matches!(
            check_mock_release(403, json!({})).await,
            Err(AppError::Network(_))
        ));
        for release in [
            json!({"tag_name":"v3.1.0","padding":"x".repeat(MAX_APP_RELEASE_BYTES)}),
            json!({"tag_name":"latest"}),
            json!({"tag_name":"v3.1.0","html_url":"javascript:alert(1)"}),
            json!({"tag_name":"v3.1.0","assets":[{"name":"app-setup.exe","browser_download_url":"file:///bad"}]}),
            json!({"tag_name":"v3.1.0","assets":[{"name":"app.sha256","browser_download_url":"ftp://bad"}]}),
        ] {
            assert!(matches!(
                check_mock_release(200, release).await,
                Err(AppError::Validation(_))
            ));
        }
    }

    #[test]
    fn cleanup_only_removes_superseded_tool_backups() {
        let dir = tempdir().unwrap();
        let dest = dir.path().join(ToolKind::YtDlp.binary_name());
        let backup = backup_path_for(&dest);
        let unrelated = dir.path().join(".notes.old");
        let custom = backup_path_for(&dir.path().join("custom.exe"));
        for path in [&backup, &unrelated, &custom] {
            fs::write(path, b"keep").unwrap();
        }
        cleanup_stale_old_files(dir.path());
        assert!(backup.is_file());
        fs::write(&dest, b"current").unwrap();
        cleanup_stale_old_files(dir.path());
        assert!(!backup.exists());
        assert!(unrelated.is_file() && custom.is_file() && dest.is_file());
    }

    #[test]
    fn zip_install_rolls_back_without_moving_directories() {
        let dir = tempdir().unwrap();
        let zip = dir.path().join("tools.zip");
        fs::write(&zip, build_test_zip(&[("one", b"new"), ("two", b"new")])).unwrap();
        fs::write(dir.path().join("one"), b"original").unwrap();
        fs::create_dir(dir.path().join("two")).unwrap();
        let targets = ["one".to_string(), "two".to_string()];
        assert!(extract_zip_binaries_atomically(&zip, dir.path(), &targets).is_err());
        assert_eq!(fs::read(dir.path().join("one")).unwrap(), b"original");
        assert!(dir.path().join("two").is_dir());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[test]
    fn checksum_parser_supports_gnu_star_prefix_and_single_hash_formats() {
        let hash_a = "a".repeat(64);
        let hash_b = "B".repeat(64);
        let manifest = format!(
            "# comment\n{hash_a}  yt-dlp.exe\n{hash_b} *./dist/ffmpeg-master-latest-win64-gpl.zip\n"
        );

        assert_eq!(
            parse_sha256_for_artifact(&manifest, "yt-dlp.exe").expect("yt-dlp hash"),
            hash_a
        );
        assert_eq!(
            parse_sha256_for_artifact(&manifest, "ffmpeg-master-latest-win64-gpl.zip")
                .expect("ffmpeg hash"),
            "b".repeat(64)
        );
        assert_eq!(
            parse_sha256_for_artifact(&hash_b, "deno.zip").expect("single hash"),
            "b".repeat(64)
        );
        assert!(parse_sha256_for_artifact(&manifest, "missing.exe").is_err());
        assert!(parse_sha256_for_artifact("not-a-hash  yt-dlp.exe", "yt-dlp.exe").is_err());
    }

    #[test]
    fn github_digest_parser_validates_prefix_and_length() {
        let valid = format!("sha256:{}", "0123456789abcdef".repeat(4));
        assert_eq!(
            parse_github_digest(&valid),
            Some("0123456789abcdef".repeat(4))
        );
        assert_eq!(parse_github_digest("sha256:short"), None);
        assert_eq!(parse_github_digest("md5:0123456789abcdef"), None);
    }

    #[tokio::test]
    async fn installs_and_atomically_updates_direct_binary_with_verified_sha256() {
        let dir = tempdir().expect("tempdir");
        let managed_bin = dir.path().join("bin");

        let v1_bytes = b"fake-yt-dlp-v1-binary-payload".to_vec();
        let v1_hash = sha256_hex(&v1_bytes);
        let v1_sums = format!("{v1_hash}  yt-dlp.exe\n");

        let v2_bytes = b"fake-yt-dlp-v2-updated-payload".to_vec();
        let v2_hash = sha256_hex(&v2_bytes);
        let v2_sums = format!("{v2_hash}  yt-dlp.exe\n");

        let mut routes = HashMap::new();
        routes.insert(
            "/v1/yt-dlp.exe".to_string(),
            (
                200,
                "application/octet-stream".to_string(),
                v1_bytes.clone(),
            ),
        );
        routes.insert(
            "/v1/SHA2-256SUMS".to_string(),
            (200, "text/plain".to_string(), v1_sums.into_bytes()),
        );
        routes.insert(
            "/v2/yt-dlp.exe".to_string(),
            (
                200,
                "application/octet-stream".to_string(),
                v2_bytes.clone(),
            ),
        );
        routes.insert(
            "/v2/SHA2-256SUMS".to_string(),
            (200, "text/plain".to_string(), v2_sums.into_bytes()),
        );

        let (base_url, server) = spawn_mock_http_server(routes).await;
        let client = build_http_client(None).expect("http client");

        // Initial install (v1)
        let spec_v1 = ResolvedArtifact {
            artifact_name: "yt-dlp.exe".to_string(),
            download_url: format!("{base_url}/v1/yt-dlp.exe"),
            checksum_url: Some(format!("{base_url}/v1/SHA2-256SUMS")),
            expected_sha256: Some(v1_hash.clone()),
            release_tag: Some("2026.01.01".to_string()),
            packaging: ArtifactPackaging::DirectBinary {
                target_filename: ToolKind::YtDlp.binary_name().to_string(),
            },
        };
        let res1 = install_resolved_artifact(&client, &spec_v1, &managed_bin, ToolKind::YtDlp)
            .await
            .expect("v1 install");
        assert_eq!(res1.sha256, v1_hash);
        assert_eq!(fs::read(&res1.path).expect("read v1"), v1_bytes);

        // One-click update (v2 replaces v1 atomically)
        let spec_v2 = ResolvedArtifact {
            artifact_name: "yt-dlp.exe".to_string(),
            download_url: format!("{base_url}/v2/yt-dlp.exe"),
            checksum_url: Some(format!("{base_url}/v2/SHA2-256SUMS")),
            expected_sha256: None,
            release_tag: Some("2026.12.06".to_string()),
            packaging: ArtifactPackaging::DirectBinary {
                target_filename: ToolKind::YtDlp.binary_name().to_string(),
            },
        };
        let res2 = install_resolved_artifact(&client, &spec_v2, &managed_bin, ToolKind::YtDlp)
            .await
            .expect("v2 update");
        assert_eq!(res2.sha256, v2_hash);
        assert_eq!(res2.release_tag.as_deref(), Some("2026.12.06"));
        assert_eq!(fs::read(&res2.path).expect("read v2"), v2_bytes);

        // No leftover temp files
        let entries: Vec<_> = fs::read_dir(&managed_bin)
            .expect("read bin dir")
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);

        server.abort();
    }

    #[tokio::test]
    async fn checksum_mismatch_rejects_corrupted_download_and_preserves_existing_binary() {
        let dir = tempdir().expect("tempdir");
        let managed_bin = dir.path().join("bin");
        fs::create_dir_all(&managed_bin).expect("create bin dir");

        let existing_path = managed_bin.join(ToolKind::YtDlp.binary_name());
        fs::write(&existing_path, b"known-good-existing-binary").expect("write existing");

        let corrupted_bytes = b"tampered-payload".to_vec();
        let expected_good_hash = sha256_hex(b"expected-good-payload");
        let sums = format!("{expected_good_hash}  yt-dlp.exe\n");

        let mut routes = HashMap::new();
        routes.insert(
            "/yt-dlp.exe".to_string(),
            (200, "application/octet-stream".to_string(), corrupted_bytes),
        );
        routes.insert(
            "/SHA2-256SUMS".to_string(),
            (200, "text/plain".to_string(), sums.into_bytes()),
        );

        let (base_url, server) = spawn_mock_http_server(routes).await;
        let client = build_http_client(None).expect("http client");

        let spec = ResolvedArtifact {
            artifact_name: "yt-dlp.exe".to_string(),
            download_url: format!("{base_url}/yt-dlp.exe"),
            checksum_url: Some(format!("{base_url}/SHA2-256SUMS")),
            expected_sha256: None,
            release_tag: Some("2026.12.06".to_string()),
            packaging: ArtifactPackaging::DirectBinary {
                target_filename: ToolKind::YtDlp.binary_name().to_string(),
            },
        };

        let err = install_resolved_artifact(&client, &spec, &managed_bin, ToolKind::YtDlp)
            .await
            .expect_err("corrupted payload must fail checksum verification");
        assert_eq!(err.code(), "CHECKSUM_MISMATCH");

        // Existing binary must remain completely untouched, and no .tmp files may remain.
        assert_eq!(
            fs::read(&existing_path).expect("read existing"),
            b"known-good-existing-binary"
        );
        let leftovers: Vec<_> = fs::read_dir(&managed_bin)
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");

        server.abort();
    }

    #[tokio::test]
    async fn extracts_ffmpeg_suite_zip_safely_and_ignores_zip_slip_entries() {
        let dir = tempdir().expect("tempdir");
        let managed_bin = dir.path().join("bin");

        let zip_bytes = build_test_zip(&[
            ("ffmpeg-build/bin/ffmpeg.exe", b"FFMPEG-BIN"),
            ("ffmpeg-build/bin/ffprobe.exe", b"FFPROBE-BIN"),
            ("ffmpeg-build/bin/ffplay.exe", b"FFPLAY-BIN"),
            ("../../escaped-evil.txt", b"EVIL"),
        ]);
        let zip_hash = sha256_hex(&zip_bytes);
        let sums = format!("{zip_hash}  ffmpeg-master-latest-win64-gpl.zip\n");

        let mut routes = HashMap::new();
        routes.insert(
            "/ffmpeg.zip".to_string(),
            (200, "application/zip".to_string(), zip_bytes),
        );
        routes.insert(
            "/checksums.sha256".to_string(),
            (200, "text/plain".to_string(), sums.into_bytes()),
        );

        let (base_url, server) = spawn_mock_http_server(routes).await;
        let client = build_http_client(None).expect("http client");

        let spec = ResolvedArtifact {
            artifact_name: "ffmpeg-master-latest-win64-gpl.zip".to_string(),
            download_url: format!("{base_url}/ffmpeg.zip"),
            checksum_url: Some(format!("{base_url}/checksums.sha256")),
            expected_sha256: None,
            release_tag: Some("latest".to_string()),
            packaging: ArtifactPackaging::ZipExtract {
                target_filenames: vec![
                    "ffmpeg.exe".to_string(),
                    "ffprobe.exe".to_string(),
                    "ffplay.exe".to_string(),
                ],
            },
        };

        let result = install_resolved_artifact(&client, &spec, &managed_bin, ToolKind::Ffmpeg)
            .await
            .expect("zip extract install");
        assert_eq!(result.installed_binaries.len(), 3);
        assert_eq!(
            fs::read(managed_bin.join("ffmpeg.exe")).expect("ffmpeg"),
            b"FFMPEG-BIN"
        );
        assert_eq!(
            fs::read(managed_bin.join("ffprobe.exe")).expect("ffprobe"),
            b"FFPROBE-BIN"
        );
        assert_eq!(
            fs::read(managed_bin.join("ffplay.exe")).expect("ffplay"),
            b"FFPLAY-BIN"
        );
        assert!(!dir.path().join("escaped-evil.txt").exists());
        assert!(!managed_bin.join("escaped-evil.txt").exists());

        server.abort();
    }

    #[tokio::test]
    async fn resolves_release_from_mock_github_api_json() {
        let mut routes = HashMap::new();
        let digest_hex = "a".repeat(64);
        let api_json = serde_json::json!({
            "tag_name": "2026.12.06",
            "assets": [
                {
                    "name": "yt-dlp.exe",
                    "browser_download_url": "https://example.invalid/yt-dlp.exe",
                    "digest": format!("sha256:{digest_hex}")
                },
                {
                    "name": "SHA2-256SUMS",
                    "browser_download_url": "https://example.invalid/SHA2-256SUMS",
                    "digest": null
                }
            ]
        });

        routes.insert(
            "/repos/yt-dlp/yt-dlp/releases/latest".to_string(),
            (
                200,
                "application/json".to_string(),
                serde_json::to_vec(&api_json).expect("json"),
            ),
        );

        let (base_url, server) = spawn_mock_http_server(routes).await;
        let client = build_http_client(None).expect("client");

        let resolved = resolve_release_from_api_url(
            &client,
            &format!("{base_url}/repos/yt-dlp/yt-dlp/releases/latest"),
            "yt-dlp.exe",
            "SHA2-256SUMS",
            ArtifactPackaging::DirectBinary {
                target_filename: "yt-dlp.exe".to_string(),
            },
        )
        .await
        .expect("resolve release");

        assert_eq!(resolved.release_tag.as_deref(), Some("2026.12.06"));
        assert_eq!(resolved.download_url, "https://example.invalid/yt-dlp.exe");
        assert_eq!(
            resolved.checksum_url.as_deref(),
            Some("https://example.invalid/SHA2-256SUMS")
        );
        assert_eq!(
            resolved.expected_sha256.as_deref(),
            Some(digest_hex.as_str())
        );

        server.abort();
    }

    #[tokio::test]
    async fn disagreeing_manifest_and_digest_returns_checksum_mismatch() {
        let dir = tempdir().expect("tempdir");
        let managed_bin = dir.path().join("bin");

        let hash_manifest = "a".repeat(64);
        let hash_digest = "b".repeat(64);
        let mut routes = HashMap::new();
        routes.insert(
            "/SHA2-256SUMS".to_string(),
            (
                200,
                "text/plain".to_string(),
                format!("{hash_manifest}  yt-dlp.exe\n").into_bytes(),
            ),
        );

        let (base_url, server) = spawn_mock_http_server(routes).await;
        let client = build_http_client(None).expect("client");

        let spec = ResolvedArtifact {
            artifact_name: "yt-dlp.exe".to_string(),
            download_url: format!("{base_url}/yt-dlp.exe"),
            checksum_url: Some(format!("{base_url}/SHA2-256SUMS")),
            expected_sha256: Some(hash_digest),
            release_tag: None,
            packaging: ArtifactPackaging::DirectBinary {
                target_filename: ToolKind::YtDlp.binary_name().to_string(),
            },
        };

        let err = install_resolved_artifact(&client, &spec, &managed_bin, ToolKind::YtDlp)
            .await
            .expect_err("disagreeing hashes must fail");
        assert_eq!(err.code(), "CHECKSUM_MISMATCH");

        server.abort();
    }

    #[tokio::test]
    async fn refuses_install_when_no_checksum_source_is_provided() {
        let dir = tempdir().expect("tempdir");
        let client = build_http_client(None).expect("client");

        let spec = ResolvedArtifact {
            artifact_name: "yt-dlp.exe".to_string(),
            download_url: "http://127.0.0.1:1/unused".to_string(),
            checksum_url: None,
            expected_sha256: None,
            release_tag: None,
            packaging: ArtifactPackaging::DirectBinary {
                target_filename: "yt-dlp.exe".to_string(),
            },
        };

        let err = install_resolved_artifact(&client, &spec, dir.path(), ToolKind::YtDlp)
            .await
            .expect_err("missing checksum must be rejected");
        assert_eq!(err.code(), "VALIDATION_ERROR");
    }

    #[tokio::test]
    async fn incomplete_zip_fails_atomically_without_overwriting_existing_binaries() {
        let dir = tempdir().expect("tempdir");
        let managed_bin = dir.path().join("bin");
        fs::create_dir_all(&managed_bin).expect("create bin");
        fs::write(managed_bin.join("ffmpeg.exe"), b"OLD-FFMPEG").expect("write old ffmpeg");

        // Zip contains ffmpeg.exe and ffprobe.exe, but is missing ffplay.exe.
        let zip_bytes = build_test_zip(&[
            ("ffmpeg-build/bin/ffmpeg.exe", b"NEW-FFMPEG"),
            ("ffmpeg-build/bin/ffprobe.exe", b"NEW-FFPROBE"),
        ]);
        let zip_hash = sha256_hex(&zip_bytes);

        let mut routes = HashMap::new();
        routes.insert(
            "/ffmpeg.zip".to_string(),
            (200, "application/zip".to_string(), zip_bytes),
        );

        let (base_url, server) = spawn_mock_http_server(routes).await;
        let client = build_http_client(None).expect("client");

        let spec = ResolvedArtifact {
            artifact_name: "ffmpeg.zip".to_string(),
            download_url: format!("{base_url}/ffmpeg.zip"),
            checksum_url: None,
            expected_sha256: Some(zip_hash),
            release_tag: None,
            packaging: ArtifactPackaging::ZipExtract {
                target_filenames: vec![
                    "ffmpeg.exe".to_string(),
                    "ffprobe.exe".to_string(),
                    "ffplay.exe".to_string(),
                ],
            },
        };

        let err = install_resolved_artifact(&client, &spec, &managed_bin, ToolKind::Ffmpeg)
            .await
            .expect_err("missing ffplay.exe must fail extraction");
        assert_eq!(err.code(), "ARCHIVE_ERROR");

        // Existing ffmpeg.exe must still be OLD-FFMPEG and no .tmp files left behind.
        assert_eq!(
            fs::read(managed_bin.join("ffmpeg.exe")).expect("read old"),
            b"OLD-FFMPEG"
        );
        assert!(!managed_bin.join("ffprobe.exe").exists());
        let tmps: Vec<_> = fs::read_dir(&managed_bin)
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(tmps.is_empty(), "leftover tmp files: {tmps:?}");

        server.abort();
    }

    #[tokio::test]
    async fn http_404_download_returns_network_error_and_cleans_up_temp_files() {
        let dir = tempdir().expect("tempdir");
        let managed_bin = dir.path().join("bin");
        let (base_url, server) = spawn_mock_http_server(HashMap::new()).await;
        let client = build_http_client(None).expect("client");

        let spec = ResolvedArtifact {
            artifact_name: "yt-dlp.exe".to_string(),
            download_url: format!("{base_url}/missing"),
            checksum_url: None,
            expected_sha256: Some("a".repeat(64)),
            release_tag: None,
            packaging: ArtifactPackaging::DirectBinary {
                target_filename: "yt-dlp.exe".to_string(),
            },
        };

        let err = install_resolved_artifact(&client, &spec, &managed_bin, ToolKind::YtDlp)
            .await
            .expect_err("404 must fail");
        assert_eq!(err.code(), "NETWORK_ERROR");

        let tmps: Vec<_> = fs::read_dir(&managed_bin)
            .expect("read dir")
            .filter_map(Result::ok)
            .collect();
        assert!(
            tmps.is_empty(),
            "expected clean dir after 404, got {tmps:?}"
        );

        server.abort();
    }

    #[test]
    fn checksum_parser_supports_windows_deno_powershell_format_bsd_and_bom() {
        let deno_real_windows_sha256sum = "\u{feff}\r\nAlgorithm : SHA256\r\nHash      : EFDEB5D780FABA02B4AF2DDDAAAE6B360C188F97F0E43774DF56E0240B7AEADE\r\nPath      : C:\\a\\deno\\deno\\target\\release\\deno-x86_64-pc-windows-msvc.zip\r\n\r\n";

        assert_eq!(
            parse_sha256_for_artifact(
                deno_real_windows_sha256sum,
                "deno-x86_64-pc-windows-msvc.zip"
            )
            .expect("PowerShell Get-FileHash output must parse"),
            "efdeb5d780faba02b4af2dddaaae6b360c188f97f0e43774df56e0240b7aeade"
        );

        // Wrong artifact name in Path must be rejected.
        assert!(
            parse_sha256_for_artifact(deno_real_windows_sha256sum, "other-artifact.zip").is_err()
        );

        // Non-SHA256 algorithm (e.g. SHA1) must be rejected.
        let wrong_algo = "Algorithm : SHA1\r\nHash      : EFDEB5D780FABA02B4AF2DDDAAAE6B360C188F97F0E43774DF56E0240B7AEADE\r\nPath      : C:\\deno-x86_64-pc-windows-msvc.zip\r\n";
        assert!(parse_sha256_for_artifact(wrong_algo, "deno-x86_64-pc-windows-msvc.zip").is_err());

        // BSD format + UTF-8 BOM.
        let hash = "c".repeat(64);
        let bsd = format!("\u{feff}SHA256 (./bin/yt-dlp.exe) = {hash}\n");
        assert_eq!(
            parse_sha256_for_artifact(&bsd, "yt-dlp.exe").expect("BSD format"),
            hash
        );
    }

    #[test]
    fn release_tag_extraction_handles_trailing_slash_query_and_non_tag_urls() {
        let normal =
            reqwest::Url::parse("https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.06")
                .unwrap();
        assert_eq!(
            extract_release_tag_from_url(&normal).as_deref(),
            Some("2026.12.06")
        );

        let with_query_and_slash = reqwest::Url::parse(
            "https://github.com/denoland/deno/releases/tag/v2.9.9/?ref=abc#top",
        )
        .unwrap();
        assert_eq!(
            extract_release_tag_from_url(&with_query_and_slash).as_deref(),
            Some("v2.9.9")
        );

        let non_tag =
            reqwest::Url::parse("https://github.com/yt-dlp/yt-dlp/releases/latest").unwrap();
        assert_eq!(extract_release_tag_from_url(&non_tag), None);
    }

    #[test]
    fn ytdlp_version_tags_are_dates_with_an_optional_build_number() {
        for valid in ["2026.12.06", "2026.12.06.1", "2026.12.06.232843"] {
            assert!(is_ytdlp_version(valid), "{valid}");
        }
        for invalid in [
            "",
            "latest",
            "v2026.12.06",
            "2026.12",
            "2026.12.",
            "26.12.06",
            "2026.12.06.1.2",
            "2026.12.06-rc1",
        ] {
            assert!(!is_ytdlp_version(invalid), "{invalid}");
        }
    }

    /// Accepts one connection, answers it as a proxy and returns what the client sent.
    /// The `.invalid` targets used below can only be reached through it.
    async fn spawn_one_shot_proxy(socks: bool) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
        let addr = listener.local_addr().expect("proxy addr").to_string();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("proxy client");
            let mut seen = String::new();
            if socks {
                let mut head = [0u8; 2];
                socket.read_exact(&mut head).await.expect("greeting");
                let mut methods = vec![0u8; head[1] as usize];
                socket.read_exact(&mut methods).await.expect("methods");
                socket.write_all(&[5, 0]).await.expect("no auth");
                let mut request = [0u8; 5];
                socket.read_exact(&mut request).await.expect("request");
                assert_eq!(request[3], 3, "the proxy must resolve the hostname");
                let mut target = vec![0u8; request[4] as usize + 2];
                socket.read_exact(&mut target).await.expect("target");
                target.truncate(request[4] as usize);
                seen = format!("SOCKS {}\n", String::from_utf8_lossy(&target));
                socket
                    .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
                    .await
                    .expect("connected");
            }
            let mut buf = vec![0u8; 4096];
            let n = socket.read(&mut buf).await.expect("http request");
            seen.push_str(&String::from_utf8_lossy(&buf[..n]));
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
            seen
        });
        (addr, handle)
    }

    #[tokio::test]
    async fn http_client_sends_requests_through_http_and_socks_proxies() {
        let (addr, seen) = spawn_one_shot_proxy(false).await;
        let client = build_http_client(Some(&format!("HTTP://user:p%40ss@{addr}"))).unwrap();
        let response = client.get("http://updates.invalid/file").send().await;
        assert_eq!(response.unwrap().text().await.unwrap(), "ok");
        let seen = seen.await.unwrap();
        assert!(
            seen.starts_with("GET http://updates.invalid/file HTTP/1.1"),
            "{seen}"
        );
        // base64("user:p@ss")
        assert!(
            seen.to_ascii_lowercase()
                .contains("proxy-authorization: basic dxnlcjpwqhnz"),
            "{seen}"
        );

        for scheme in ["socks5h", "socks5", "SOCKS5"] {
            let (addr, seen) = spawn_one_shot_proxy(true).await;
            let client = build_http_client(Some(&format!("{scheme}://{addr}"))).unwrap();
            let response = client.get("http://updates.invalid/file").send().await;
            assert_eq!(response.expect(scheme).text().await.unwrap(), "ok");
            assert!(
                seen.await
                    .unwrap()
                    .starts_with("SOCKS updates.invalid\nGET /file")
            );
        }
    }

    #[tokio::test]
    async fn broken_proxy_never_falls_back_to_a_direct_connection_or_leaks_credentials() {
        let body = b"direct".to_vec();
        let routes = HashMap::from([("/file".to_string(), (200, "text/plain".to_string(), body))]);
        let (target, server) = spawn_mock_http_server(routes).await;
        let url = format!("{target}/file");
        let direct = build_http_client(None).unwrap().get(&url).send().await;
        assert!(direct.unwrap().status().is_success());

        // Bound and dropped, so nothing listens there.
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = closed.local_addr().unwrap();
        drop(closed);
        for scheme in ["http", "https", "socks4", "socks5", "socks5h"] {
            let proxy = format!("{scheme}://user:secret@{addr}");
            let client = build_http_client(Some(&proxy)).expect(scheme);
            let err = AppError::from(client.get(&url).send().await.expect_err(scheme));
            assert_eq!(err.code(), "NETWORK_ERROR");
            assert!(!err.to_string().contains("secret"), "{err}");
        }
        server.abort();

        for blank in [None, Some(""), Some("  ")] {
            build_http_client(blank).expect("no proxy");
        }
        let err = build_http_client(Some("ftp://user:secret@host")).unwrap_err();
        assert_eq!(err.code(), "VALIDATION_ERROR");
        assert!(!err.to_string().contains("secret"));
    }

    #[tokio::test]
    async fn api_rate_limit_403_falls_back_to_pinned_web_redirect_and_verifies_sha256() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind redirect test server");
        let addr = listener.local_addr().expect("addr");
        let base_url = format!("http://{addr}");

        let mapping = official_mapping_for(ToolKind::YtDlp).expect("yt-dlp mapping");
        let payload = b"rate-limit-fallback-yt-dlp-binary".to_vec();
        let payload_hash = sha256_hex(&payload);
        let sums = format!("{payload_hash}  {}\n", mapping.asset_name).into_bytes();

        let api_path = format!("/repos/{}/{}/releases/latest", mapping.owner, mapping.repo);
        let web_latest = format!("/{}/{}/releases/latest", mapping.owner, mapping.repo);
        let web_tag = format!(
            "/{}/{}/releases/tag/2026.12.06",
            mapping.owner, mapping.repo
        );
        let dl_path = format!(
            "/{}/{}/releases/download/2026.12.06/{}",
            mapping.owner, mapping.repo, mapping.asset_name
        );
        let sum_path = format!(
            "/{}/{}/releases/download/2026.12.06/{}",
            mapping.owner, mapping.repo, mapping.checksum_asset_name
        );

        let server_base = base_url.clone();
        let server_payload = payload.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let server_base = server_base.clone();
                let api_path = api_path.clone();
                let web_latest = web_latest.clone();
                let web_tag = web_tag.clone();
                let dl_path = dl_path.clone();
                let sum_path = sum_path.clone();
                let server_payload = server_payload.clone();
                let sums = sums.clone();

                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let mut line_parts = req.lines().next().unwrap_or("").split_whitespace();
                    let method = line_parts.next().unwrap_or("GET");
                    let path = line_parts.next().unwrap_or("/");

                    if path == api_path {
                        let body = b"{\"message\":\"API rate limit exceeded\"}";
                        let hdr = format!(
                            "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = socket.write_all(hdr.as_bytes()).await;
                        if method != "HEAD" {
                            let _ = socket.write_all(body).await;
                        }
                    } else if path == web_latest {
                        let hdr = format!(
                            "HTTP/1.1 302 Found\r\nLocation: {server_base}{web_tag}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = socket.write_all(hdr.as_bytes()).await;
                    } else if path == web_tag {
                        let hdr =
                            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = socket.write_all(hdr.as_bytes()).await;
                    } else if path == dl_path {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            server_payload.len()
                        );
                        let _ = socket.write_all(hdr.as_bytes()).await;
                        if method != "HEAD" {
                            let _ = socket.write_all(&server_payload).await;
                        }
                    } else if path == sum_path {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            sums.len()
                        );
                        let _ = socket.write_all(hdr.as_bytes()).await;
                        if method != "HEAD" {
                            let _ = socket.write_all(&sums).await;
                        }
                    } else {
                        let hdr = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = socket.write_all(hdr.as_bytes()).await;
                    }
                });
            }
        });

        let client = build_http_client(None).expect("http client");
        let resolved =
            resolve_official_artifact_with_bases(&client, ToolKind::YtDlp, &base_url, &base_url)
                .await
                .expect("fallback should resolve pinned release tag");

        assert_eq!(resolved.release_tag.as_deref(), Some("2026.12.06"));
        assert_eq!(
            latest_ytdlp_version_with_bases(&client, &base_url, &base_url)
                .await
                .expect("latest version via fallback"),
            "2026.12.06"
        );
        assert!(
            resolved
                .download_url
                .contains("/releases/download/2026.12.06/")
        );

        let dir = tempdir().expect("tempdir");
        let managed_bin = dir.path().join("bin");
        let installed =
            install_resolved_artifact(&client, &resolved, &managed_bin, ToolKind::YtDlp)
                .await
                .expect("install via fallback");
        assert_eq!(installed.sha256, payload_hash);
        assert_eq!(fs::read(&installed.path).expect("read installed"), payload);

        server.abort();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn atomic_replace_replaces_currently_running_windows_executable() {
        use crate::process::{ManagedChild, ProcessSpec};

        let dir = tempdir().expect("tempdir");
        let target_exe = dir.path().join("running-tool.exe");
        fs::copy(crate::process::fixtures::process_stub_exe(), &target_exe).expect("copy stub");

        // Launch the copied executable so Windows holds an active image lock on `target_exe`.
        let spec = ProcessSpec::new(&target_exe).args(["sleep"]);
        let mut child = ManagedChild::spawn(&spec).expect("spawn running exe");
        tokio::time::sleep(Duration::from_millis(200)).await;

        let staged = dir.path().join(".running-tool.stage.tmp");
        fs::write(&staged, b"NEW-UPDATED-BINARY-BYTES").expect("write staged");

        atomic_replace_file(&staged, &target_exe)
            .expect("atomic_replace_file should side-step running Windows executable");
        assert_eq!(
            fs::read(&target_exe).expect("read replaced binary"),
            b"NEW-UPDATED-BINARY-BYTES"
        );

        child.terminate_and_reap().await;
        cleanup_stale_old_files(dir.path());
    }

    #[tokio::test]
    #[ignore = "requires live internet access to GitHub Releases"]
    async fn live_github_install_verifies_and_probes_ytdlp_and_deno() {
        let dir = tempdir().expect("tempdir");
        let managed_bin = dir.path().join("bin");
        let client = build_http_client(None).expect("client");

        let ytdlp = install_or_update_official_tool(&client, ToolKind::YtDlp, &managed_bin)
            .await
            .expect("live yt-dlp install");
        assert!(ytdlp.path.is_file());
        assert!(
            ytdlp.version.as_deref().is_some_and(|v| !v.is_empty()),
            "expected probed yt-dlp version"
        );

        let deno = install_or_update_official_tool(&client, ToolKind::Deno, &managed_bin)
            .await
            .expect("live deno install (verifies Windows PowerShell .sha256sum parser)");
        assert!(deno.path.is_file());
        assert!(
            deno.version.as_deref().is_some_and(|v| !v.is_empty()),
            "expected probed deno version"
        );
    }
}
