# Changelog

This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

## [3.7.0] - 2026-12-28

### Added

- Videos without subtitles can get a transcript from their speech. Recognition runs on your computer after you download a model in Settings → Transcripts. Followed lists wait 24 hours for subtitles first.
- Studio can create an SRT subtitle file from the speech in a media file.
- Automatic downloads from followed lists wait when free disk space falls below a configurable limit (10 GiB by default). You can download them anyway from the queue.
- Portable backups now include followed channels and playlists. Import adds only missing lists and counts videos as new only after the first check.
- Download History now flags missing files and lets you remove individual entries, with the option to move the file to the Recycle Bin.

### Fixed

- Some download errors were shown only as "ERROR:". The full text now appears, and a dropped secure connection is retried automatically.
- Progress bars now use the accent color instead of green and grey.

## [3.6.3] - 2026-12-27

### Fixed

- Videos from followed lists no longer restart a queue you just stopped or start scheduled downloads early. Videos added at the same time no longer leave an empty queue waiting.
- When a video from a followed list cannot be downloaded because the queue fails to start, its transcript is still saved.
- Pausing or removing a list during a bulk check now leaves it out of the results, even if the check fails.

## [3.6.2] - 2026-12-27

### Fixed

- Checking followed lists now respects stopped queues and skips paused lists during bulk checks. The timer no longer repeats a check that just finished.
- Interrupted queues remember items added during a run. Transcript retries no longer duplicate pending jobs.
- Removing or cancelling a download during a retry no longer leaves a false failure or a stale retry notice. Restarting the queue clears old retry times and errors.
- You can retry a followed list with newly selected cookies and tell files with the same name apart.
- **Reset Defaults** turns off **Start with Windows** from any settings tab.

## [3.6.1] - 2026-12-23

### Fixed

- Updating the app no longer turns off **Start with Windows** when Setup removes the old version first. This also covers the update from 3.6.0.
- Closing the app during a download no longer keeps followed lists from downloading on their own. If a followed list downloads automatically, the interrupted queue goes on the next time the app opens. The **Following** page now tells you when a queue waits for you.
- A transcript that could not be downloaded, for example because of "too many requests", is shown as failed instead of completed. For followed lists it is tried again for 3 days.
- A Twitch stream or similar that is still running is no longer taken for a new video and saved without its beginning. It counts as new once it has ended.
- Old channel addresses such as `youtube.com/Name` and YouTube Music channels can be followed. Before, they were accepted but never showed a new video. If you followed one with 3.6.0, remove it and add it again.
- YouTube Music mixes can no longer be followed, because they bring different songs every time. Fixed YouTube Music lists that were mistaken for mixes can be followed now.

## [3.6.0] - 2026-12-23

### Added

- Follow channels and playlists on the new **Following** page. The app looks for new videos every 6 hours while it is open, also from the system tray, and shows a Windows notification. For each one you choose whether it only tells you, adds new videos to the queue or downloads them, and whether to get the video, the transcript or both.
- Downloads that fail because of a connection problem, a server error or "too many requests" are retried automatically, up to 3 times with growing waits. The rest of the queue carries on meanwhile. Turn this off in **Settings → General**.
- The app now tells you when a new version of itself is out. It asks GitHub once a day while open and installs nothing on its own. Turn this off in **Settings → Tools & Updates**.
- **Settings → General → Start with Windows** opens the app in the system tray when you sign in. It is off by default.

## [3.5.2] - 2026-12-23

### Added

- The app now tells you when a new yt-dlp version is out and updates it with one click. It asks GitHub once a day while open. Turn this off in **Settings → Tools & Updates**.
- Common download errors now come with a short explanation and, where it helps, a button to choose cookies or update yt-dlp. The original message stays under **Technical detail**.
- Failed queue items that need a sign-in can be retried with newly selected cookies.

### Fixed

- App updates and tool downloads now use your proxy, including SOCKS proxies.
- Starting ffplay at a timestamp and downloading a clip no longer hang with some FFmpeg builds.

## [3.5.1] - 2026-12-22

### Fixed

- Quitting or putting the PC to sleep after the queue now waits for other tasks and restarts the full countdown when they finish.
- Browser links can be dropped into the app on Windows again. File drops still work in Studio.
- ffplay now prefers higher-resolution streams and keeps audio when FFmpeg is missing and a combined stream is available.
- Trim times and playlist selections no longer carry over to other links or batch imports.
- Metadata, playlists, search, transcripts and player resolution now use your proxy. Embedded preview stays off while a proxy is set. External playback supports `http://` proxies.
- Launching the app again brings the existing window forward without requeuing active downloads.
- Timestamped YouTube auto-captions now show each rolling line once, at its first appearance.
- Non-Latin transcript titles keep their characters when no ASCII slug is available. Channels previously saved under `untitled` now get their own folders.
- Resuming a transcript archive now checks video IDs so new uploads and title collisions no longer cause the wrong video to be skipped or overwritten.
- New files include the video ID in their name by default to keep videos with the same title separate. Existing files are not renamed. Downloads now warn when a file already exists.
- MP4 downloads now prefer higher resolutions, including 1440p and 2160p, when available.
- Trimmed clips now include the time range in the default filename and no longer mark the full video as archived.
- Playlist downloads keep completed files in history and show how many entries failed, including in the queue.
- FFmpeg Studio keeps portrait phone clips upright in a portrait frame when merging.
- Lossless merges now flag incompatible video and audio settings that can change playback speed or pitch.
- Switchable and burned-in subtitles now support UTF-16 and legacy encodings such as Turkish Windows-1254.
- Opus and Ogg audio with cover art can now be split, trimmed and merged.
- FLAC files report the correct duration after splitting, trimming or merging.
- Opus extraction now handles 5.1 (side) audio and high bitrate settings for mono tracks.
- Snapshots near the end of a video now use the last available frame when needed.

## [3.5.0] - 2026-12-22

### Added

- **FFmpeg Studio v2** lets you trim local files on a timeline, export animated GIFs or WebP files, and save a frame as a PNG or JPG snapshot. Open exported images directly from Studio.
- Extract audio with optional two-pass EBU R128 loudness normalization. Add switchable subtitles (softsub), burn them into the video (hardsub), or merge up to 50 clips in playback order.
- Click a transcript timestamp to start playback there in HTML5 or `ffplay`. Mark A and B to download just that clip or trim a matching local file in Studio.
- Apply a preset or output folder automatically by site, channel, title or duration. The first matching rule wins. Undo it in **Download** with one click. Site rules also apply to single links added from the clipboard or the Queue page.
- Press `Ctrl+K` to open the **Command Palette**. Find pages, Studio tools, quick actions, presets, recent downloads and loaded transcripts.
- Back up portable settings to JSON. Merge new presets, prompt recipes and rules or replace portable settings. Cookies, proxy credentials, custom tool paths and local folders stay on your computer.

## [3.4.2] - 2026-12-19

### Changed

- Long transcript previews now open in 400-line chunks, with controls to show more or all lines. In-file searches still show the full text and highlight matches immediately.
- Faster transcript searches and queue lookups, lighter progress and log updates, and cached FFmpeg encoder detection when reopening Studio.

## [3.4.1] - 2026-12-19

### Fixed

- Ensure FFmpeg Studio compression always outputs even dimensions for `yuv420p` (fixing crashes on odd-width or odd-height videos across both `libx264` and hardware encoders) and selects the first non-cover-art video stream (`0:V:0`).
- Reject forward-slash/mixed-slash Windows device paths and relative output folders in FFmpeg Studio path validation.
- Support case-insensitive chapter title tags and Matroska/WebM stream `DURATION` tag fallbacks when probing media files in Studio.
- Preserve active selection state on Visual Trimmer chapter chips when chapter timestamps have sub-millisecond fractional digits.

## [3.4.0] - 2026-12-19

### Added

- Trim downloads on a visual timeline. Drag the handles, use the keyboard or Shift-click chapters to select a range.
- Open local media in FFmpeg Studio from Downloads, History or drag and drop. Inspect tracks and split selected chapters without re-encoding.
- Compress videos to a target size with sharing presets, a live bitrate estimate, hardware encoding and a two-pass software fallback. Track progress, cancel jobs and compare output sizes.
- Copy transcripts with five built-in prompt recipes or save up to 30 of your own. Choose whether to keep timestamps and preview the estimated token count.

## [3.3.0] - 2026-12-16

### Added

- Turn on clipboard watching in Settings to open supported media links in Download or add them to the queue. The watcher never logs or saves clipboard contents. Turn it off from the sidebar at any time.
- Pick subtitle languages from detected tracks or type language codes. Include automatic captions, keep the original format or convert to SRT, VTT, ASS or LRC. Embed subtitles in supported videos or download just the subtitles.
- Copy a transcript as clean Markdown for an LLM with a token estimate. Combine transcripts by channel, file filter or history job into one Markdown file, with the option to remove timestamps.
- Download app updates in Settings and verify the installer’s SHA256 checksum before launching it. If jobs are running, the app asks for confirmation before cancelling them and quitting for installation.

## [3.2.0] - 2026-12-16

### Added

- Start with a preset for 1080p video, MP3 podcasts or MKV archives. Save up to 50 of your own, optionally including the output folder.
- Choose video and audio streams by codec and language, compare estimated sizes and see container compatibility tips.
- Skip videos already recorded in a download archive. Choose a text file, check the entry count or clear the archive in Settings.
- Get a warning when you add a link that is already queued or downloading. Choose **Add Anyway** to keep both copies.
- Keep Windows awake during downloads, transcript jobs and scheduled queue waits while allowing the display to turn off.
- Choose a one-time action when the queue finishes. Open the output folder immediately, or quit the app or put the PC to sleep after a 30-second countdown. Cancel from any page with Escape or by starting a download.

### Changed

- Batch imports skip links already queued or downloading, including equivalent YouTube watch links.

## [3.1.0] - 2026-12-14

### Added

- Choose a filename template, limit download speed or use an HTTP or SOCKS proxy.
- Embed chapters and choose which SponsorBlock categories to mark as chapters or remove from a video.
- Inspect the destination, format and options for each queued download. Pause and resume individual jobs.
- Export unique URLs from unfinished jobs, including failed downloads, to a text file you can import later.
- Check for updates in **Settings → Tools & Updates**. Follow links to the release page, Windows installer and SHA256 checksum when available.

### Changed

- The app remembers your selected browser profile or cookies file between sessions.

### Fixed

- External playback now forwards cookies, the referrer and the user agent when required by a stream, including streams with separate audio and video tracks.

## [3.0.0] - 2026-12-12

### Added

- Install the Windows x64 app for your user account in English or Turkish. The app can download missing tools and verify their SHA256 checksums.
- Import v2 settings and download history on first launch. The original files stay intact.
- Preview compatible streams inside the app or use `ffplay` to play separate DASH video and audio tracks together.
- Monitor downloads from the Windows taskbar, control the queue from the system tray and receive completion notifications.

### Changed

- The redesigned desktop app runs without Python. Switch between English and Turkish, choose a light or dark theme and set an accent color.
- The queue survives restarts and recovers interrupted jobs. Schedule a batch and run up to four downloads at once.
- Search and preview archived TXT and Markdown transcripts. Search uses less memory while still ranking matches across the whole archive.

### Fixed

- Late responses no longer replace details for a newer URL or reopen a playlist you dismissed.
- Invalid download URLs now trigger an explanation in the selected language before a download starts.
- Failed tool updates can restore the previous installation and leave unrelated backups untouched.

### Security

- The app restricts which content its web view can load and checks output paths before opening files.
- Updated the bundled SQLite and ZIP libraries to address published security advisories.

---

For Python releases V1.0 through V2.3, see the [legacy-python-v2.3] tag.

[Unreleased]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.7.0...HEAD
[3.7.0]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.6.3...v3.7.0
[3.6.3]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.6.2...v3.6.3
[3.6.2]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.6.1...v3.6.2
[3.6.1]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.6.0...v3.6.1
[3.6.0]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.5.2...v3.6.0
[3.5.2]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.5.1...v3.5.2
[3.5.1]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.5.0...v3.5.1
[3.5.0]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.4.2...v3.5.0
[3.4.2]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.4.1...v3.4.2
[3.4.1]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.4.0...v3.4.1
[3.4.0]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.3.0...v3.4.0
[3.3.0]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.2.0...v3.3.0
[3.2.0]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.1.0...v3.2.0
[3.1.0]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.0.0...v3.1.0
[3.0.0]: https://github.com/RPM147/YT-DLP-Media-Tool/releases/tag/v3.0.0
[legacy-python-v2.3]: https://github.com/RPM147/YT-DLP-Media-Tool/tree/legacy-python-v2.3
