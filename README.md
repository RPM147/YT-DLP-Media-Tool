# RPM's Media Tool (v3)

**English** | [Türkçe](README.tr.md)

![Rust](https://img.shields.io/badge/Rust-2024-orange?style=for-the-badge&logo=rust)
![Tauri](https://img.shields.io/badge/Tauri-v2-24C8DB?style=for-the-badge&logo=tauri)
![Svelte](https://img.shields.io/badge/Svelte-5-FF3E00?style=for-the-badge&logo=svelte)
![License](https://img.shields.io/badge/License-MIT-green?style=for-the-badge)

**RPM's Media Tool** is a modern desktop application for downloading high-quality video and audio, managing playlists, and archiving transcripts from YouTube and hundreds of `yt-dlp`-supported platforms.

> **Development Status (v3.0 — Active Rewrite):** The project is being rewritten from the legacy Python + PyQt6 version into a **Rust + Tauri v2 + Svelte 5** architecture. The archived Python version remains available at the [`legacy-python-v2.3`](https://github.com/RPM147/YT-DLP-Media-Tool/tree/legacy-python-v2.3) git tag.

---

## Architecture & Tech Stack

- **Desktop Shell & Backend:** Rust (edition 2024) + Tauri v2 + Tokio
- **Frontend:** Svelte 5 (Runes) + TypeScript + Tailwind CSS v4 + Vite
- **Theme & Localization:** Catppuccin Mocha (dark) / Latte (light) + custom accent color + **EN (default) / TR** i18n
- **Persistence:** SQLite (`rusqlite` bundled, WAL mode) + atomic `settings.json` (automatic one-time import from legacy `~/.mediafetch_*` settings and history)
- **Process Management:** Direct `tokio::process` execution (zero shell invocation) + Windows Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) for instant, clean process-tree termination
- **Hybrid Tool Management:** Local/PATH discovery for `yt-dlp`, `ffmpeg`, `ffprobe`, `ffplay`, and `deno` + SHA256-verified in-app installation and updates into `%APPDATA%/RPMsMediaTool/bin`

---

## Migration Roadmap & Status

| Phase | Scope | Status |
|---|---|---|
| **Phase 0** | Git archive (`legacy-python-v2.3`), MSVC toolchain, Tauri v2 + Svelte 5 + Tailwind v4 scaffold | Completed |
| **Phase 1** | `error`, Win32 Job Object `process`, hybrid `tools`/`updater` (SHA256), SQLite `storage`, and legacy import | Completed |
| **Phase 2** | `yt-dlp` core engine (format/trim/subtitles/metadata args, `--progress-template` parser, browser cookies & `COOKIE_DB_LOCKED`, `Channel` streaming, search & playlists) | Completed |
| **Phase 3** | Persistent parallel download queue (`1..4`), scheduler, HTML5/`ffplay` player, system tray & Windows taskbar progress | Completed |
| **Phase 4** | Transcript archiving engine Rust port (`both`/`txt`/`md`, timestamps, `metadata-only`, format-aware resume, sequential queue, preview & search) | Completed |
| **Phase 5** | 7-page modern Svelte 5 UI (Download, Queue, Search, Transcripts, Player, History, Logs), modals, Catppuccin Mocha/Latte + EN/TR i18n | Completed |
| **Phase 6** | End-to-end verification, live cancellation/queue/transcript smoke tests, and performance profiling | Completed |
| **Phase 7** | Windows NSIS installer packaging, clean-room verification, and legacy cleanup | Up Next |

---

## Development Setup (Windows)

### Prerequisites

- **Rust** (`rustup` — automatically pinned to `stable-x86_64-pc-windows-msvc` via `rust-toolchain.toml`)
- **Visual Studio 2022 Build Tools** (*Desktop development with C++* — `MSVC v143` + Windows 10/11 SDK)
- **Node.js** (v20+ / npm)
- **WebView2 Runtime** (preinstalled on Windows 10/11)
- *(Optional)* `yt-dlp`, `ffmpeg`, `ffprobe`, `ffplay`, `deno` on `PATH` or beside the executable — missing tools can be downloaded and SHA256-verified into the managed AppData directory.

### Install & Run

```bash
git clone https://github.com/RPM147/YT-DLP-Media-Tool.git
cd YT-DLP-Media-Tool
npm install
npm run tauri dev
```

### Verification & Test Commands

```bash
# Frontend typecheck, unit tests, and production build
npm run check
npm run test
npm run build

# Rust formatting, unit/IPC tests, and Clippy (inside src-tauri)
cd src-tauri
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings

# Optional live internet smoke matrix (real yt-dlp / ffmpeg / ffprobe / ffplay / deno)
cargo test --test phase6_live_smoke -- --ignored --test-threads=1 --nocapture
```

---

## Project Structure

```text
YT-DLP-Media-Tool/
├── src/                        # Svelte 5 + TypeScript + Tailwind CSS v4 frontend
│   ├── App.svelte              # Shell, global drag & drop, single app-wide subscriptions
│   ├── app.css                 # Catppuccin Mocha/Latte tokens + dynamic accent CSS vars
│   ├── lib/
│   │   ├── api/                # 100% typed Tauri v2 invoke/Channel IPC & native bridge
│   │   ├── i18n/               # EN (default) / TR dictionaries & reactive t() helper
│   │   ├── stores/             # Svelte 5 Runes stores (settings, tools, downloads, queue, transcripts, history, logs, toast, ui)
│   │   └── components/         # Sidebar, ToolStatusBanner, OptionsCard, SpeedGraph, ToastHost & 4 modals
│   └── pages/                  # Download, Queue, Search, Transcripts, Player, History, Logs
├── src-tauri/
│   ├── tauri.conf.json         # Tauri v2 app and bundler configuration
│   ├── capabilities/           # Least-privilege Tauri v2 permissions
│   └── src/
│       ├── error.rs            # Serializable AppError contract
│       ├── process/            # Async subprocess streaming & Win32 Job Object guard
│       ├── tools/              # yt-dlp / ffmpeg / deno discovery & SHA256 updater
│       ├── storage/            # Atomic settings.json + SQLite (WAL) + legacy import
│       ├── ytdlp/              # Safe arg builder, progress parser, cookie detection
│       ├── queue/              # Persistent parallel download pool, batch import, scheduler
│       ├── player/             # HTML5 preview stream resolver & detached ffplay launcher
│       ├── transcripts/        # VTT/SRT parser, resume/repair IO, service, sequential queue & preview/search
│       ├── tray.rs             # System tray menu, minimize-to-tray, taskbar progress, notifications
│       └── commands/           # Tauri IPC command handlers
├── rust-toolchain.toml         # Pinned MSVC Rust toolchain
├── README.tr.md                # Turkish documentation
└── LICENSE                     # MIT License
```

---

## Credits

- **[yt-dlp](https://github.com/yt-dlp/yt-dlp)** — video/audio downloading, metadata extraction, and subtitle fetching engine.
- **[FFmpeg](https://ffmpeg.org/)** — media muxing, conversion, trimming, and `ffplay` playback engine.
- **[Deno](https://deno.com/)** — JavaScript runtime support for `yt-dlp` YouTube extractors.
- **[yt-dlp-video-transcripts](https://github.com/aliyasinozyuksel/yt-dlp-video-transcripts)** (Ali Yasin Özyüksel) — core reference and design inspiration for transcript archiving.

---

## License & Legal Notice

This project is licensed under the [MIT License](LICENSE).

This tool is intended solely for personal use, education, and open-source development. Only download media or archive transcripts for content you own, are licensed to use, or are permitted to access under the relevant platform's Terms of Service and applicable law. All responsibility rests with the end user.
