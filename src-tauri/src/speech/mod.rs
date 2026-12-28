mod engine;
#[cfg(test)]
mod tests;

pub use engine::SpeechResult;

use crate::error::{AppError, AppResult};
use crate::storage::AppSettings;
use crate::tools::updater::{Download, build_http_client, download_verified, extract_zip_binaries};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tokio_util::sync::CancellationToken;

const ENGINE: &str = "engine-b5907";
const CLI: &str = "whisper-cli.exe";
const BINARIES: &[&str] = &[
    CLI,
    "whisper.dll",
    "ggml.dll",
    "ggml-base.dll",
    "ggml-cpu-alderlake.dll",
    "ggml-cpu-cannonlake.dll",
    "ggml-cpu-cascadelake.dll",
    "ggml-cpu-haswell.dll",
    "ggml-cpu-icelake.dll",
    "ggml-cpu-sandybridge.dll",
    "ggml-cpu-skylakex.dll",
    "ggml-cpu-sse42.dll",
    "ggml-cpu-x64.dll",
];
const RUNTIME: [&str; 4] = [
    "MSVCP140.dll",
    "VCRUNTIME140.dll",
    "VCRUNTIME140_1.dll",
    "VCOMP140.dll",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeechModel {
    Large,
    Small,
}

struct Asset {
    name: &'static str,
    url: String,
    size: u64,
    sha256: String,
}

impl Asset {
    fn new(base: &str, name: &'static str, size: u64, sha256: &str) -> Self {
        Self {
            name,
            url: format!("{base}/{name}"),
            size,
            sha256: sha256.into(),
        }
    }

    fn present(&self, root: &Path) -> bool {
        fs::symlink_metadata(root.join("models").join(self.name))
            .is_ok_and(|m| m.is_file() && m.len() == self.size)
    }
}

struct Assets {
    engine: Asset,
    vad: Asset,
    large: Asset,
    small: Asset,
}

impl Assets {
    fn pinned() -> Self {
        let models = "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1";
        Self {
            engine: Asset::new(
                "https://github.com/ggml-org/whisper.cpp/releases/download/b5907",
                "whisper-bin-x64.zip",
                9_168_428,
                "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b",
            ),
            vad: Asset::new(
                "https://huggingface.co/ggml-org/whisper-vad/resolve/9ffd54a1e1ee413ddf265af9913beaf518d1639b",
                "ggml-silero-v6.2.0.bin",
                885_098,
                "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987",
            ),
            large: Asset::new(
                models,
                "ggml-large-v3-turbo-q5_0.bin",
                574_041_195,
                "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
            ),
            small: Asset::new(
                models,
                "ggml-small-q5_1.bin",
                190_085_487,
                "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
            ),
        }
    }

    fn model(&self, id: SpeechModel) -> &Asset {
        match id {
            SpeechModel::Large => &self.large,
            SpeechModel::Small => &self.small,
        }
    }
}

#[derive(Serialize)]
pub struct ModelStatus {
    pub id: SpeechModel,
    pub size_bytes: u64,
    pub installed: bool,
}

#[derive(Serialize)]
pub struct SpeechStatus {
    pub engine_version: &'static str,
    pub models: [ModelStatus; 2],
    pub runtime_missing: Vec<&'static str>,
    pub installing: Option<SpeechModel>,
}

#[derive(Serialize, Clone)]
pub struct InstallProgress {
    pub file: &'static str,
    pub received: u64,
    pub total: u64,
    pub verifying: bool,
}

#[cfg(windows)]
fn system_directory() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buf = vec![0u16; 32768];
    // SAFETY: buf is writable for the supplied length in UTF-16 code units.
    let len = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    } as usize;
    (len > 0 && len < buf.len()).then(|| std::ffi::OsString::from_wide(&buf[..len]).into())
}

#[cfg(not(windows))]
fn system_directory() -> Option<PathBuf> {
    None
}

// Refuse redirects (including Windows junctions) before cleanup, writes or execution.
fn check_dir(path: &Path) -> AppResult<()> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    #[cfg(windows)]
    let redirected = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0;
    #[cfg(not(windows))]
    let redirected = meta.is_symlink();
    if !meta.is_dir() || redirected {
        return Err(AppError::Validation("Invalid speech directory".into()));
    }
    Ok(())
}

#[derive(Debug)]
struct WorkDir(PathBuf);

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct SpeechManager {
    root: PathBuf,
    settings: Arc<RwLock<AppSettings>>,
    assets: Assets,
    system: Option<PathBuf>,
    free_space: fn(&Path) -> Option<u64>,
    install: Mutex<Option<(SpeechModel, CancellationToken)>>,
    recognition: tokio::sync::Mutex<()>,
    shutdown: CancellationToken,
}

struct Installing<'a>(&'a SpeechManager);
impl Drop for Installing<'_> {
    fn drop(&mut self) {
        self.0
            .install
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

impl SpeechManager {
    pub(crate) fn new(data: &Path, settings: Arc<RwLock<AppSettings>>) -> Self {
        let root = data.join("speech");
        // Every partial download and staging folder lives under tmp.
        if check_dir(&root).is_ok() && check_dir(&root.join("tmp")).is_ok() {
            let _ = fs::remove_dir_all(root.join("tmp"));
        }
        Self {
            root,
            settings,
            assets: Assets::pinned(),
            system: system_directory(),
            free_space: crate::disk::free_space,
            install: Mutex::default(),
            recognition: tokio::sync::Mutex::new(()),
            shutdown: CancellationToken::new(),
        }
    }

    fn validate_dirs(&self) -> AppResult<()> {
        check_dir(&self.root)?;
        for name in ["models", ENGINE, "tmp"] {
            check_dir(&self.root.join(name))?;
        }
        Ok(())
    }

    fn work_dir(&self) -> AppResult<WorkDir> {
        let tmp = self.root.join("tmp");
        fs::create_dir_all(&tmp)?;
        let path = tmp.join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&path)?;
        Ok(WorkDir(path))
    }

    fn runtime_missing(&self) -> Vec<&'static str> {
        RUNTIME
            .into_iter()
            .filter(|dll| {
                self.system
                    .as_ref()
                    .is_none_or(|dir| !dir.join(dll).is_file())
            })
            .collect()
    }

    fn has_engine(&self) -> bool {
        fs::symlink_metadata(self.root.join(ENGINE).join(CLI)).is_ok_and(|m| m.is_file())
    }

    pub fn status(&self) -> AppResult<SpeechStatus> {
        self.validate_dirs()?;
        let ready = self.has_engine() && self.assets.vad.present(&self.root);
        Ok(SpeechStatus {
            engine_version: "b5907",
            models: [SpeechModel::Large, SpeechModel::Small].map(|id| {
                let model = self.assets.model(id);
                ModelStatus {
                    id,
                    size_bytes: model.size,
                    installed: ready && model.present(&self.root),
                }
            }),
            runtime_missing: self.runtime_missing(),
            installing: self
                .install
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|v| v.0),
        })
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }

    pub fn cancel_install(&self) -> bool {
        if let Some((_, token)) = self
            .install
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            token.cancel();
            return true;
        }
        false
    }

    pub fn remove(&self, id: SpeechModel) -> AppResult<()> {
        let _recognition = self
            .recognition
            .try_lock()
            .map_err(|_| AppError::Validation("Speech recognition is running".into()))?;
        let install = self.install.lock().unwrap_or_else(|e| e.into_inner());
        if install.is_some() {
            return Err(AppError::Validation(
                "Speech installation is running".into(),
            ));
        }
        self.validate_dirs()?;
        let models = self.root.join("models");
        let delete = |asset: &Asset| -> AppResult<()> {
            let path = models.join(asset.name);
            if path.try_exists()? {
                fs::remove_file(path)?;
            }
            Ok(())
        };
        delete(self.assets.model(id))?;
        if !self.assets.large.present(&self.root) && !self.assets.small.present(&self.root) {
            delete(&self.assets.vad)?;
            let engine = self.root.join(ENGINE);
            if engine.try_exists()? {
                fs::remove_dir_all(engine)?;
            }
        }
        Ok(())
    }

    pub async fn install(
        &self,
        id: SpeechModel,
        mut progress: impl FnMut(InstallProgress) + Send,
    ) -> AppResult<()> {
        let token = self.shutdown.child_token();
        {
            let mut active = self.install.lock().unwrap_or_else(|e| e.into_inner());
            if active.is_some() {
                return Err(AppError::Validation(
                    "Speech installation is running".into(),
                ));
            }
            *active = Some((id, token.clone()));
        }
        let _guard = Installing(self);
        self.validate_dirs()?;
        let engine = !self.has_engine();
        let mut missing = Vec::new();
        if engine {
            missing.push(&self.assets.engine);
        }
        for file in [&self.assets.vad, self.assets.model(id)] {
            if !file.present(&self.root) {
                missing.push(file);
            }
        }
        let total: u64 = missing.iter().map(|f| f.size).sum();
        if total == 0 {
            return Ok(());
        }
        if (self.free_space)(&self.root).is_some_and(|n| n < total + 200 * 1024 * 1024) {
            return Err(AppError::Validation(
                "Not enough free space to install speech recognition".into(),
            ));
        }
        let proxy = self
            .settings
            .read()
            .map_err(|_| AppError::Internal("Settings lock poisoned".into()))?
            .proxy_url
            .clone();
        let client = build_http_client(proxy.as_deref())?;
        let stage = self.work_dir()?;
        let mut received = 0;
        let mut publish = Vec::new();
        for file in missing {
            let path = stage.0.join(file.name);
            let mut report = |bytes, verifying| {
                progress(InstallProgress {
                    file: file.name,
                    received: received + bytes,
                    total,
                    verifying,
                })
            };
            report(0, false);
            download_verified(
                &client,
                Download {
                    name: file.name,
                    url: &file.url,
                    sha256: &file.sha256,
                    limit: file.size,
                    exact_size: true,
                },
                &path,
                &token,
                report,
            )
            .await?;
            received += file.size;
            if file.name == self.assets.engine.name {
                let dir = stage.0.join(ENGINE);
                fs::create_dir(&dir)?;
                let cancel = token.clone();
                let extracted = tokio::task::spawn_blocking(move || {
                    let names = BINARIES.iter().map(|s| s.to_string()).collect::<Vec<_>>();
                    extract_zip_binaries(
                        &path,
                        &dir,
                        &names,
                        Some("Release/"),
                        8 * 1024 * 1024,
                        &cancel,
                    )?;
                    Ok::<_, AppError>(dir)
                })
                .await
                .map_err(|e| AppError::Internal(e.to_string()))??;
                publish.push((extracted, self.root.join(ENGINE)));
            } else {
                publish.push((path, self.root.join("models").join(file.name)));
            }
        }
        if token.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        self.validate_dirs()?;
        fs::create_dir_all(self.root.join("models"))?;
        // Only incomplete destinations can exist here. Publish after every hash matched.
        if engine && self.root.join(ENGINE).try_exists()? {
            fs::remove_dir_all(self.root.join(ENGINE))?;
        }
        for (i, (src, dest)) in publish.iter().enumerate() {
            if let Err(e) = fs::rename(src, dest) {
                for (src, dest) in publish[..i].iter().rev() {
                    let _ = fs::rename(dest, src);
                }
                return Err(e.into());
            }
        }
        Ok(())
    }
}
