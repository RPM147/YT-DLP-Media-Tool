# RPM's Media Tool v3.4

**English** | [Türkçe](README.tr.md)

Download video and audio, schedule a batch, trim by chapters, edit local media in FFmpeg Studio, preview streams and build searchable transcript archives on Windows x64. Version 3.4.2 uses Rust, Tauri v2 and Svelte 5. English is the default language. To switch to Turkish, open **Settings → General → Language**.

See the [changelog](CHANGELOG.md) for new features and fixes in each release.

## Install on Windows

1. Download the [Windows x64 installer](https://github.com/RPM147/YT-DLP-Media-Tool/releases/download/v3.4.2/RPMs-Media-Tool_3.4.2_x64-setup.exe) and its [SHA256 checksum](https://github.com/RPM147/YT-DLP-Media-Tool/releases/download/v3.4.2/RPMs-Media-Tool_3.4.2_x64-setup.exe.sha256) from [v3.4.2](https://github.com/RPM147/YT-DLP-Media-Tool/releases/tag/v3.4.2). Verify the download before running it. Choose English or Turkish in the NSIS installer. Setup installs for the current user and downloads the WebView2 bootstrapper if the runtime is missing.
2. Launch **RPM's Media Tool**. If the top banner lists missing tools, choose **Install All Missing**. Internet access is required for these downloads. The FFmpeg archive supplies `ffmpeg`, `ffprobe` and `ffplay` together.
3. Open **Settings → Tools & Updates** to review tool paths and versions. Choose **Check for Updates** to compare the app version with the latest GitHub release. **Reinstall / Update** next to `yt-dlp` refreshes its managed copy.
4. Paste a URL into **Download**, select the format and output folder, then choose **Download Now** or **Add to Queue**.

The installer is unsigned. In PowerShell, run the following in the download folder and compare the hash with the first field in the checksum file. The five external tools are separate and can require several hundred MiB of additional space.

```powershell
Get-FileHash -Algorithm SHA256 .\RPMs-Media-Tool_3.4.2_x64-setup.exe
```

### How tools are selected

The first matching executable wins, in this order.

1. A custom path configured in **Tools & Updates**
2. The folder containing the application executable
3. `%APPDATA%\RPMsMediaTool\bin`
4. Directories on the system `PATH`

The app verifies the SHA256 of each downloaded executable or ZIP before installing it in the managed folder. Updating a managed copy leaves custom and adjacent executables in place. If the displayed version stays the same, check the active path. Only use trusted executables and directories.

## Features

| Workspace | What you can do |
| --- | --- |
| Download | Inspect metadata, filter playlists and select entries or ranges. Trim clips visually with dual handles or clickable chapter chips. Save MP4, WebM, MKV, MP3, AAC, FLAC, WAV, Opus or M4A. Set quality, bitrate, concurrent fragments, clip boundaries and a custom output filename template. Limit download speed or use an HTTP or SOCKS proxy. Embed chapters, supported subtitles, metadata and thumbnails. Save descriptions. Mark or remove segments by SponsorBlock category. Track speed and ETA, cancel, or open completed media directly in Studio. |
| Presets and streams | Choose a built-in preset for 1080p MP4, MP3 podcasts or subtitled MKV, or save your own. In the interactive stream picker, filter by video codec and audio language. Compare HDR labels and estimated sizes before selecting video and audio streams. |
| Download archive | Turn on **Skip archived videos** to have `yt-dlp` record video IDs in a text file and skip IDs already listed (`--download-archive`). Choose the file and check the entry count in Settings. |
| Queue | Paste or drop links, or import a text file. A warning lets you decide whether to add a link that’s already queued or downloading. Batch imports skip duplicates automatically. View each item's target folder, format and options. Pause and resume individual queued jobs. Reorder, cancel, retry or clear jobs. Export URLs for unfinished jobs, including pending and failed downloads, to a `.txt` file you can import again. |
| Search | Search YouTube and send results to Download, Queue or Player. |
| Transcripts | Archive videos, playlists or channels in a separate sequential queue. Prioritize languages, use manual captions or automatic fallback, retain cues and timestamps, and save TXT, Markdown or both. Copy previews with built-in or custom LLM prompt recipes and merge archives into one Markdown file. |
| Studio | Inspect local video and audio files with `ffprobe`. Split embedded chapters losslessly (`-c copy`) with title and track metadata, or compress video to a target MB size (Discord 10 MB, WhatsApp 16 MB, Email 25 MB, Telegram 50 MB or custom) using two-pass `libx264` or detected NVENC/QSV/AMF encoders. |
| Player | Preview compatible streams in HTML5 or open them in `ffplay`. For separate DASH audio and video, `ffmpeg` pipes the combined stream to `ffplay`. Both external playback modes validate and forward only the `Cookie`, `Referer` and `User-Agent` HTTP headers from `yt-dlp` without invoking a shell. Queue the current URL directly. |
| History | Search downloads by title, URL or extension. Open or reveal files, send local media to Studio, play locally, copy URLs and queue items again. |
| Logs | Filter live events by text, source and severity, inspect older entries, auto-scroll and copy logs. |

**Queue settings** allow 1–4 parallel downloads (default 2). Set a local start time with `HH:mm` or `YYYY-MM-DD HH:mm`. Keep the app running until the start time.

Under **When queue finishes**, choose a one-time action. **Open Output Folder** opens the folder as soon as the queue finishes. **Quit App** and **Put PC to Sleep** start a 30-second countdown. Press `Esc` or start a download to cancel it.

**Transcript controls** include range limits, retries, delays, dry runs, metadata-only runs, forced processing, resume and repair of missing formats. Browse job history, preview files, search their contents and open reports, the Markdown index and JSON/CSV catalogs.

**Desktop integration** includes tray controls, optional close-to-tray, Windows taskbar progress and completion notifications. By default, the app keeps Windows awake during downloads, transcript jobs, FFmpeg Studio jobs and scheduled queue waits. The display can still turn off.

Choose Catppuccin Mocha or Latte and a custom accent. For authorized private media, select a browser profile or a Netscape `cookies.txt` file. The app saves your cookie source in `settings.json` and restores it on startup. A locked browser database prompts you to retry or switch sources.

### What's new in v3.4

#### Visual chapter & timeline trimmer

After fetching metadata for a single video in **Download**, the **Visual Trimmer** appears above stream and format options. Drag the start and end handles, use arrow keys (`Shift` for 10-second steps), or click chapter chips to set clip boundaries (`Shift`-click a second chapter to span a range). Leaving the full duration selected keeps `start_time` and `end_time` unset so full downloads do not invoke `--download-sections`.

#### Lossless chapter splitter (FFmpeg Studio)

Open local media in the **Studio** tab by browsing, dragging and dropping a file onto the page, or clicking **Open in Studio** from completed downloads or **History**. Studio inspects tracks and embedded chapters with `ffprobe`, then splits selected chapters losslessly (`-c copy`) into safely named files with title and track metadata while keeping every child process inside a Windows Job Object for clean cancellation.

#### Target MB video compressor

In **Studio → Target Size Compressor**, pick a preset (**10 MB · Discord**, **16 MB · WhatsApp**, **25 MB · Email**, **50 MB · Telegram**) or enter a custom target size. A live calculator previews the video and audio bitrates with a 5% container margin and warns if the target is too small for the video’s duration. The default two-pass `libx264` mode prioritizes exact file sizes; detected `h264_nvenc`, `h264_qsv` and `h264_amf` encoders are available for faster single-pass encoding with a one-click software fallback prompt if GPU encoding fails.

#### LLM prompt recipes for transcripts

In **Transcripts → Preview & Search**, choose from five built-in localized prompt recipes (**Clean Transcript**, **Summary & Action Items**, **Structured Study Notes**, **Anki Flashcards CSV**, **Key Claims & Critical Analysis**) or save up to 30 custom recipes in **Recipes**. Each recipe controls whether timestamps are stripped and updates the live token count preview before copying to the clipboard.

## Data and migration

Under `%APPDATA%\RPMsMediaTool`, `settings.json` stores preferences, `app.db` stores queues and history, and `bin\` holds managed tools. Media and transcripts go to the output folders you choose.

On first launch, v3 reads `~/.mediafetch_settings.json` and `~/.mediafetch_history.json` from your user profile. Existing v3 settings take precedence. The history import is recorded in SQLite, so clearing history and restarting keeps it empty. The original v2 files remain intact.

For an isolated run, set `RPMS_DATA_DIR` to a fresh folder before starting the executable. This skips the normal profile import. To test migration, also set `RPMS_LEGACY_HOME` to a folder containing both sample files. This second variable only applies with `RPMS_DATA_DIR`. Configure output folders separately.

## Architecture

- **Frontend** — Svelte 5 Runes, TypeScript, Tailwind CSS v4 and Vite. `src/lib/api` provides typed Tauri commands and channels for progress, logs and transcript events.
- **Backend** — Rust 2024, Tauri v2 and Tokio. `src-tauri/src` contains the tool manager, yt-dlp argument builder, download and transcript queues, player and tray. Windows Job Objects group subprocesses for cancellation.
- **Storage** — Bundled SQLite via `rusqlite` in WAL mode, startup recovery for interrupted jobs and atomic settings writes.

## Build from source

Use Windows x64, Node.js 20+ (tested on 26) with npm, rustup, Visual Studio 2022 Build Tools with Desktop development with C++ and a Windows SDK, and WebView2. For Node.js 20, Vite requires at least 20.19. Vitest requires Node.js 22.12+ (22.x), 24.x, or 26+. CI uses Node.js 24. `rust-toolchain.toml` selects `stable-x86_64-pc-windows-msvc`. The first build needs network access for dependencies and packaging tools.

```powershell
git clone https://github.com/RPM147/YT-DLP-Media-Tool.git
cd YT-DLP-Media-Tool
npm ci
npm run tauri dev
```

Stop the development session before building the installer. Development builds can also discover tools in the repository root. Release builds use the search order above.

```powershell
npm run tauri build
Get-FileHash -Algorithm SHA256 .\src-tauri\target\release\bundle\nsis\*-setup.exe
Get-FileHash -Algorithm SHA256 .\src-tauri\target\release\rpms-media-tool.exe
```

The installer is in `src-tauri/target/release/bundle/nsis/`. Keep the typographic apostrophe in the Tauri product name. A straight apostrophe breaks the NSIS shortcut macros. Tauri marks the packaged executable with the bundle type, so its hash can differ from the standalone executable.

### Verification

The [GitHub Actions workflows](.github/workflows/) run Windows CI on pushes and pull requests to `main`. Pushing a `v*` tag that matches the app manifests runs the checks below, builds the NSIS installer and publishes it with its SHA256 checksum on GitHub Releases.

```powershell
npm run check
npm run test
npm run build
cd src-tauri
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
```

Optional live tests use the network. The first downloads yt-dlp and Deno into a temporary directory. The second runs the media smoke suite with local tools.

```powershell
cargo test --lib live_github_install_verifies_and_probes_ytdlp_and_deno -- --ignored --nocapture
cargo test --test phase6_live_smoke -- --ignored --test-threads=1 --nocapture
```

## Migration status

All phases are complete. The [Python v2.3 source](https://github.com/RPM147/YT-DLP-Media-Tool/tree/legacy-python-v2.3) remains available under the `legacy-python-v2.3` tag.

| Phase | Delivered | Status |
| --- | --- | --- |
| 0 | Python archive, MSVC toolchain and app scaffold | Complete |
| 1 | Process control, tool discovery and installation, storage and import | Complete |
| 2 | yt-dlp integration, metadata, playlists, search and cookies | Complete |
| 3 | Persistent queue, scheduling, playback and desktop integration | Complete |
| 4 | Transcript engine, job queue, preview and search | Complete |
| 5 | Seven Svelte workspaces, themes and English/Turkish UI | Complete |
| 6 | End-to-end tests, error handling and profiling | Complete |
| 7 | NSIS packaging, isolated installation and update tests, legacy cleanup | Complete |
| 8 | Dependency audit, desktop hardening, search memory limits, UI race fixes and v3.0.0 release | Complete |
| v3.1 | Advanced download options, queue export and per-item controls, playback headers, saved cookie source, update checks, Windows CI and automated NSIS releases | Complete |
| v3.2 | Download presets, stream picker, optional download archive, duplicate link detection, Windows sleep prevention and one-time actions when the queue finishes | Complete |
| v3.3 | Optional clipboard watcher, subtitle selection and subtitles-only downloads, Copy for LLM and combined Markdown export, in-app installer download and launch with SHA256 verification | Complete |
| v3.4 | Visual chapter & timeline trimmer, FFmpeg Studio (lossless chapter splitter & target-size video compressor with 2-pass software and HW encoders), built-in and custom LLM prompt recipes, CI/test reliability upgrades | Complete |

## Credits and license

Powered by [yt-dlp](https://github.com/yt-dlp/yt-dlp), [FFmpeg](https://ffmpeg.org/) and [Deno](https://deno.com/). Transcript archiving draws on Ali Yasin Özyüksel's [yt-dlp-video-transcripts](https://github.com/aliyasinozyuksel/yt-dlp-video-transcripts).

The application uses the [MIT License](LICENSE). External tools retain their own licenses. Only download or archive content you have permission to use under applicable law and platform terms.
