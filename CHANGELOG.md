# Changelog

This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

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

[Unreleased]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.1.0...HEAD
[3.1.0]: https://github.com/RPM147/YT-DLP-Media-Tool/compare/v3.0.0...v3.1.0
[3.0.0]: https://github.com/RPM147/YT-DLP-Media-Tool/releases/tag/v3.0.0
[legacy-python-v2.3]: https://github.com/RPM147/YT-DLP-Media-Tool/tree/legacy-python-v2.3
