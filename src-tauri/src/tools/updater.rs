use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::tools::{ToolKind, probe_tool_version};

pub const USER_AGENT: &str = "RPMsMediaTool/3.0 (+https://github.com/RPM147/YT-DLP-Media-Tool)";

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
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

/// Builds a shared HTTP client configured with rustls and a proper User-Agent.
pub fn build_http_client() -> AppResult<Client> {
    Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(AppError::from)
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

    #[cfg(not(target_os = "windows"))]
    {
        match tool {
            ToolKind::YtDlp => {
                #[cfg(target_os = "macos")]
                let asset = "yt-dlp_macos";
                #[cfg(not(target_os = "macos"))]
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

/// Parses GNU sha256sum manifests (`SHA2-256SUMS`, `checksums.sha256`) or
/// single-file `.sha256sum` files to extract the expected SHA256 for `artifact_name`.
pub fn parse_sha256_for_artifact(checksum_text: &str, artifact_name: &str) -> AppResult<String> {
    let non_empty_lines: Vec<&str> = checksum_text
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
        let mut parts = line.split_whitespace();
        let Some(hash_candidate) = parts.next() else {
            continue;
        };
        let Some(normalized_hash) = normalize_sha256(hash_candidate) else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };

        let cleaned = raw_name
            .trim_start_matches('*')
            .trim_start_matches("./")
            .trim_start_matches(".\\");
        let base_name = cleaned.rsplit(['/', '\\']).next().unwrap_or(cleaned);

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

/// Resolves release assets from a GitHub Releases API JSON endpoint.
pub async fn resolve_release_from_api_url(
    client: &Client,
    api_url: &str,
    asset_name: &str,
    checksum_asset_name: &str,
    packaging: ArtifactPackaging,
) -> AppResult<ResolvedArtifact> {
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

async fn resolve_official_artifact(client: &Client, tool: ToolKind) -> AppResult<ResolvedArtifact> {
    let mapping = official_mapping_for(tool)?;
    let api_url = format!(
        "https://api.github.com/repos/{}/{}/releases/latest",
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
            // so binary and checksum URLs remain pinned to the same tag.
            let latest_web = format!(
                "https://github.com/{}/{}/releases/latest",
                mapping.owner, mapping.repo
            );
            let resp = client.head(&latest_web).send().await?;
            let final_url = resp.url().as_str().to_string();
            let tag = final_url
                .rsplit("/tag/")
                .next()
                .filter(|seg| !seg.is_empty() && !seg.contains('/'))
                .map(ToString::to_string);

            let base = match &tag {
                Some(t) => format!(
                    "https://github.com/{}/{}/releases/download/{}",
                    mapping.owner, mapping.repo, t
                ),
                None => format!(
                    "https://github.com/{}/{}/releases/latest/download",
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

async fn resolve_expected_sha256(client: &Client, spec: &ResolvedArtifact) -> AppResult<String> {
    let manifest_hash = match &spec.checksum_url {
        Some(url) => {
            let response = client.get(url).send().await?;
            if !response.status().is_success() {
                return Err(AppError::Network(format!(
                    "Failed to download checksum file {} (HTTP {})",
                    url,
                    response.status()
                )));
            }
            let text = response.text().await?;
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

/// Atomically replaces `dest` with `staged_tmp` inside the same filesystem directory.
pub fn atomic_replace_file(staged_tmp: &Path, dest: &Path) -> AppResult<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    set_executable_permissions(staged_tmp)?;
    if let Err(err) = fs::rename(staged_tmp, dest) {
        let _ = fs::remove_file(staged_tmp);
        return Err(AppError::Io(err));
    }
    Ok(())
}

fn extract_zip_binaries_atomically(
    zip_path: &Path,
    managed_bin_dir: &Path,
    target_filenames: &[String],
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
        let mut entry = archive.by_index(idx)?;
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }

        // Strict filename-only matching prevents Zip-Slip path traversal completely.
        let entry_name = entry.name().to_string();
        let base_name = entry_name.rsplit(['/', '\\']).next().unwrap_or(&entry_name);

        let Some(matched_target) = target_filenames
            .iter()
            .find(|expected| expected.eq_ignore_ascii_case(base_name))
        else {
            continue;
        };

        if staged.contains_key(matched_target) {
            continue;
        }

        let stage_path = managed_bin_dir.join(format!(
            ".{matched_target}.{}.stage.tmp",
            Uuid::new_v4().simple()
        ));

        let write_result = (|| -> AppResult<()> {
            let mut out = File::create(&stage_path)?;
            std::io::copy(&mut entry, &mut out)?;
            out.flush()?;
            out.sync_all()?;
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

    let mut placed = Vec::with_capacity(target_filenames.len());
    for target in target_filenames {
        let stage_path = staged.remove(target).expect("verified staged binary");
        let final_path = managed_bin_dir.join(target);
        if let Err(err) = atomic_replace_file(&stage_path, &final_path) {
            cleanup_staged(&staged);
            return Err(err);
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
    let expected_sha256 = resolve_expected_sha256(client, spec).await?;
    fs::create_dir_all(managed_bin_dir)?;

    let download_tmp = managed_bin_dir.join(format!(
        ".download-{}-{}.tmp",
        requested_tool.id(),
        Uuid::new_v4().simple()
    ));

    let download_result: AppResult<String> = async {
        let response = client.get(&spec.download_url).send().await?;
        if !response.status().is_success() {
            return Err(AppError::Network(format!(
                "Download failed for '{}' (HTTP {})",
                spec.download_url,
                response.status()
            )));
        }

        let mut file = tokio::fs::File::create(&download_tmp).await?;
        let mut hasher = Sha256::new();
        let mut stream = response.bytes_stream();

        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            hasher.update(&bytes);
            file.write_all(&bytes).await?;
        }

        file.flush().await?;
        file.sync_all().await?;
        Ok(hex::encode(hasher.finalize()))
    }
    .await;

    let actual_sha256 = match download_result {
        Ok(hash) => hash,
        Err(err) => {
            let _ = fs::remove_file(&download_tmp);
            return Err(err);
        }
    };

    if actual_sha256 != expected_sha256 {
        let _ = fs::remove_file(&download_tmp);
        return Err(AppError::ChecksumMismatch {
            artifact: spec.artifact_name.clone(),
            expected: expected_sha256,
            actual: actual_sha256,
        });
    }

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
            let extracted = tokio::task::spawn_blocking(move || {
                extract_zip_binaries_atomically(&zip_tmp, &bin_dir, &targets)
            })
            .await
            .map_err(|err| AppError::Internal(format!("Zip extraction task failed: {err}")))?;
            let _ = fs::remove_file(&download_tmp);
            extracted?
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
mod tests {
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

    fn build_test_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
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

    async fn spawn_mock_http_server(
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
        let client = build_http_client().expect("http client");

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
        let client = build_http_client().expect("http client");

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
        let client = build_http_client().expect("http client");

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
        let client = build_http_client().expect("client");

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
        let client = build_http_client().expect("client");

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
        let client = build_http_client().expect("client");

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
        let client = build_http_client().expect("client");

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
        let client = build_http_client().expect("client");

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
}
