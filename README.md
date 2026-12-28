# RPM's Media Tool v3.7

**English** | [Türkçe](README.tr.md)

Download video and audio on Windows x64, route downloads to folders automatically and schedule batches. Search your transcript archive, play a passage from its timestamp or edit a clip in FFmpeg Studio. Version 3.7.0 uses Rust, Tauri v2 and Svelte 5. English is the default language. To switch to Turkish, open **Settings → General → Language**.

See the [changelog](CHANGELOG.md) for new features and fixes in each release.

## Install on Windows

1. Download the [Windows x64 installer](https://github.com/RPM147/YT-DLP-Media-Tool/releases/download/v3.7.0/RPMs-Media-Tool_3.7.0_x64-setup.exe) and its [SHA256 checksum](https://github.com/RPM147/YT-DLP-Media-Tool/releases/download/v3.7.0/RPMs-Media-Tool_3.7.0_x64-setup.exe.sha256) from [v3.7.0](https://github.com/RPM147/YT-DLP-Media-Tool/releases/tag/v3.7.0). Verify the download before running it. Choose English or Turkish in the NSIS installer. Setup installs for the current user and downloads the WebView2 bootstrapper if the runtime is missing.
2. Launch **RPM's Media Tool**. If the top banner lists missing tools, choose **Install All Missing**. Internet access is required for these downloads. The FFmpeg archive supplies `ffmpeg`, `ffprobe` and `ffplay` together.
3. Open **Settings → Tools & Updates** to review tool paths and versions. Choose **Check for Updates** to compare the app version with the latest GitHub release. **Reinstall / Update** next to `yt-dlp` refreshes its managed copy. While open, the app asks GitHub once a day for a newer `yt-dlp` and shows a banner if there is one. It installs nothing until you choose **Update**. New versions of the app are checked and announced the same way. You can turn both checks off here.
4. Paste a URL into **Download**, select the format and output folder, then choose **Download Now** or **Add to Queue**.

The installer is unsigned. In PowerShell, run the following in the download folder and compare the hash with the first field in the checksum file. The five external tools are separate and can require several hundred MiB of additional space.

```powershell
Get-FileHash -Algorithm SHA256 .\RPMs-Media-Tool_3.7.0_x64-setup.exe
```

### How tools are selected

The first matching executable wins, in this order.

1. A custom path configured in **Tools & Updates**
2. The folder containing the application executable
3. `%APPDATA%\RPMsMediaTool\bin`
4. Directories on the system `PATH`

The app verifies the SHA256 of each downloaded executable or ZIP before installing it in the managed folder. Updating a managed copy leaves custom and adjacent executables in place. If the displayed version stays the same, check the active path. Only use trusted executables and directories.

App updates, tool downloads and the daily update checks use the proxy saved in **Settings → Advanced**. If that proxy fails, the app reports an error and does not connect directly.

## Features

| Workspace | What you can do |
| --- | --- |
| Download | Inspect metadata, filter playlists and select entries or ranges. Apply presets and destination folders automatically with one-click undo. Trim clips on the timeline or select chapters. Save MP4, WebM, MKV, MP3, AAC, FLAC, WAV, Opus or M4A. Set quality, bitrate, concurrent fragments and a filename template. Limit speed or use an HTTP or SOCKS proxy. Embed chapters, supported subtitles, metadata and thumbnails. Save descriptions. Mark or remove segments by SponsorBlock category. Track speed and ETA, cancel downloads or open completed files in Studio. Read a short explanation of common errors with a suggested fix. |
| Presets and streams | Choose a built-in preset for 1080p MP4, MP3 podcasts or subtitled MKV, or save your own. In the interactive stream picker, filter by video codec and audio language. Compare HDR labels and estimated sizes before selecting video and audio streams. |
| Download archive | Turn on **Skip archived videos** to have `yt-dlp` record video IDs in a text file and skip IDs already listed (`--download-archive`). Choose the file and check the entry count in Settings. |
| Queue | Paste or drop links, or import a text file. A warning lets you decide whether to add a link that’s already queued or downloading. Batch imports skip duplicates automatically. View each item's target folder, format and options. Pause and resume individual queued jobs. Reorder, cancel, retry or clear jobs. Export URLs for unfinished jobs, including pending and failed downloads, to a `.txt` file you can import again. Downloads that fail because of a connection problem, a server error or "too many requests" are retried automatically up to 3 times. |
| Search | Search YouTube and send results to Download, Queue or Player. |
| Following | Follow YouTube channels (videos, Shorts or live streams), playlists and lists on other supported sites. Videos that are already there are not downloaded. For later ones, choose whether the app only tells you, adds them to the queue or downloads them, and whether to get the video, the transcript or both. Each followed list keeps its own preset, folder and cookies. |
| Transcripts | Archive videos, playlists or channels in a separate sequential queue. Prioritize languages and fall back to automatic captions if needed. If a video has no subtitles, create the transcript from speech. Save cues and timestamps as TXT, Markdown or both. Click a timestamp to play or mark A and B to select a clip. Copy text with built-in or custom LLM prompt recipes and merge archives into one Markdown file. |
| Studio | Inspect local files with `ffprobe`. Trim clips, create GIF or WebP animations and save snapshots. Extract and normalize audio, add subtitles, create an SRT file from speech or merge clips in your chosen order. Split chapters losslessly (`-c copy`) or compress video to a target size with two-pass `libx264` or NVENC/QSV/AMF. |
| Player | Preview compatible streams in HTML5 or `ffplay` and start at a transcript timestamp. For separate DASH audio and video, `ffmpeg` seeks both streams and pipes them together to `ffplay`. Both external playback modes validate and forward only the `Cookie`, `Referer` and `User-Agent` HTTP headers from `yt-dlp` without invoking a shell. Queue the current URL directly. |
| History | Search by title, URL or extension. Open, reveal or play files, send them to Studio, copy URLs or queue items again. Entries whose file is no longer there are marked. Remove single entries, and move the file to the Recycle Bin if you want. Find recent downloads with `Ctrl+K`. When you cut a clip from a transcript, Studio opens the matching local file from History. |
| Logs | Filter live events by text, source and severity, inspect older entries, auto-scroll and copy logs. |

**Queue settings** allow 1–4 parallel downloads (default 2). Set a local start time with `HH:mm` or `YYYY-MM-DD HH:mm`. Keep the app running until the start time.

Under **When queue finishes**, choose a one-time action. **Open Output Folder** opens the folder as soon as the queue finishes. **Quit App** and **Put PC to Sleep** start a 30-second countdown. Press `Esc` or start a download to cancel it.

**Transcript controls** include range limits, retries, delays, dry runs, metadata-only runs, forced processing, resume and repair of missing formats. Browse job history, preview files, search their contents and open reports, the Markdown index and JSON/CSV catalogs.

**Following** checks for new videos every 1, 3, 6, 12 or 24 hours (6 by default) while the app is open, also from the system tray. If more than 20 new videos appear at once, they are only listed. A stream counts as new once it has ended. Automatic downloads wait if the queue holds items you have not started, or if free disk space falls below the limit in **Settings → General** (10 GiB by default). Downloads you add yourself are not held back. If you close the app while a queue runs, a list that downloads automatically goes on with it the next time the app opens. Transcripts that could not be fetched, for example because a new video has no subtitles yet, are tried again for 3 days.

**Speech recognition** runs on your computer with [whisper.cpp](https://github.com/ggml-org/whisper.cpp), and no audio is uploaded. Download a model in **Settings → Transcripts**: Accurate (547 MiB, default) or Fast (181 MiB). Then turn on **Create from speech if there are no subtitles**. The text is in the spoken language and can contain mistakes. How long it takes depends on your processor: on an 8-core desktop, 3 minutes of speech took about 1 minute with Accurate and 20 seconds with Fast. In followed lists, the app first waits 24 hours for subtitles and keeps trying for 7 days.

**Desktop integration** includes tray controls, optional close-to-tray, an optional start with Windows in the tray, Windows taskbar progress and completion notifications. By default, the app keeps Windows awake during downloads, transcript jobs, FFmpeg Studio jobs and scheduled queue waits. The display can still turn off. Press `Ctrl+K` anywhere in the app to open the **Command Palette**.

Choose Catppuccin Mocha or Latte and a custom accent. For authorized private media, select a browser profile or a Netscape `cookies.txt` file. The app saves your cookie source in `settings.json` and restores it on startup. A locked browser database prompts you to retry or switch sources. In **Settings → General**, back up your portable settings to a JSON file.

### What's new in v3.7

- **Transcripts from speech:** create a transcript on your computer for videos without subtitles, or an SRT file in Studio.
- **Download History:** see which files are missing and remove single entries, with the file if you want.
- **Backup of followed lists:** portable backups now include the channels and playlists you follow.
- **Disk space limit:** automatic downloads wait when the disk is nearly full.

### What's new in v3.6

- **Following:** follow channels and playlists, and let the app announce, queue or download new videos.
- **Automatic retries:** downloads that fail for a temporary reason are tried again without holding up the queue.
- **App update notice:** a banner tells you when a new version is out.
- **Start with Windows:** optionally open the app in the system tray when you sign in.

### What's new in v3.5

#### FFmpeg Studio v2

Trim a local file on the timeline, export an animated GIF or WebP, or save a PNG or JPG snapshot. Open the image directly from Studio. Extract audio with optional two-pass EBU R128 loudness normalization. Add a switchable subtitle track (**Softsub**) or burn subtitles into the video (**Hardsub**). Drag in up to 50 video clips or audio files, arrange them in playback order and merge them.

#### Transcript timestamps and A/B clips

Click a timestamp in a transcript with a source URL to jump to that moment in HTML5 or start direct playback with `ffplay -ss`. Mark **A** and **B** to set the clip boundaries. **Download Clip** sends that range to Download. **Cut in Studio** uses a matching file from History or lets you choose one.

#### Smart auto-routing with one-click undo

In **Settings → Advanced**, order rules by priority. The first match selects a preset, an output folder or both. Site rules also apply when you add a single link from the clipboard or the Queue page. Channel, title and duration rules require video information. Click **Undo** in Download to restore your previous options.

#### Global command palette

Press `Ctrl+K` to find a page, open a Studio tool, run a quick action or apply a preset. Search recent downloads and loaded transcripts by title. Selecting a download opens the local file in Studio when available and supported. Otherwise, its URL opens in Download.

#### Portable JSON settings backup

Under **Settings → General → Portable Backup**, export saved settings without cookies, proxy credentials, custom tool paths or local folders. The backup also contains the channels and playlists you follow. **Import (Merge)** adds new presets, prompt recipes and rules. **Import (Replace)** overwrites portable settings immediately. Both add only the followed lists you do not have yet, and videos published before the first check on this computer do not count as new. Both modes keep local settings and discard unsaved edits. Rules that only set a folder need a destination already saved on this computer.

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
| v3.5 | FFmpeg Studio v2, transcript seeking and A/B clip selection, auto-routing rules with undo, command palette and portable JSON settings backups | Complete |
| v3.6 | Following channels and playlists, automatic retries of failed downloads, app update notice and optional start with Windows | Complete |
| v3.7 | Transcripts and SRT files from speech, removal of single history entries, followed lists in backups and a disk space limit for automatic downloads | Complete |

## Credits and license

Powered by [yt-dlp](https://github.com/yt-dlp/yt-dlp), [FFmpeg](https://ffmpeg.org/), [Deno](https://deno.com/) and [whisper.cpp](https://github.com/ggml-org/whisper.cpp). Transcript archiving draws on Ali Yasin Özyüksel's [yt-dlp-video-transcripts](https://github.com/aliyasinozyuksel/yt-dlp-video-transcripts).

The application uses the [MIT License](LICENSE). External tools retain their own licenses. Only download or archive content you have permission to use under applicable law and platform terms.
