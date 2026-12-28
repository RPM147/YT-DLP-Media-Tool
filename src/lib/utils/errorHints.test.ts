import { afterEach, describe, expect, it } from "vitest";
import { setLanguage } from "../i18n/index.svelte";
import { errorAction, errorSummary, explainError, type ErrorKind } from "./errorHints";

const LOGIN_HINT = "Use --cookies-from-browser or --cookies for the authentication. See  https://github.com/yt-dlp/yt-dlp/wiki/FAQ#how-do-i-pass-cookies-to-yt-dlp  for how to manually pass cookies";
const REPORT = "please report this issue on  https://github.com/yt-dlp/yt-dlp/issues?q= , filling out the appropriate issue template. Confirm you are on the latest version using  yt-dlp -U";

// Texts follow yt-dlp's source, with the prefix the backend adds to process errors.
const CASES: [ErrorKind, string][] = [
  ["speech", "Process error: Speech recognition is not installed. Download a model in Settings."],
  ["diskFull", "ERROR: unable to write data: [Errno 28] No space left on device"],
  ["diskFull", "ERROR: [WinError 112] Diskte yeterli yer yok: 'C:\\Videolar\\Private video.mp4'"],
  ["writeDenied", "ERROR: unable to open for writing: [Errno 13] Permission denied: 'D:\\Media\\Sign in.mp4.part'"],
  ["writeDenied", "ERROR: Unable to create directory: [WinError 5] Erişim engellendi: 'C:\\Windows\\x'"],
  ["writeDenied", "ERROR: Unable to rename file: [WinError 32] Dosya başka bir işlem tarafından kullanılıyor"],
  ["unsupported", "ERROR: Unsupported URL: https://example.com/private-video/sign-in"],
  ["proxy", "ERROR: [youtube] abc: Unable to download API page: ('Unable to connect to proxy', NewConnectionError('Failed to establish a new connection: [WinError 10061]')) (caused by ProxyError('x'))"],
  ["proxy", "ERROR: [generic] Unable to download webpage: Tunnel connection failed: 403 Forbidden"],
  ["drm", "ERROR: [spotify] abc: This video is DRM protected"],
  ["geo", "ERROR: [youtube] abc: Video unavailable. The uploader has not made this video available in your country"],
  ["geo", "ERROR: [youtube] abc: Video unavailable. This video contains content from X, who has blocked it in your country on copyright grounds"],
  ["geo", "ERROR: [zdf] abc: This video is not available from your location due to geo restriction"],
  ["private", `ERROR: [youtube] abc: Private video. Sign in if you've been granted access to this video. ${LOGIN_HINT}`],
  ["private", "ERROR: [youtube] abc: Join this channel to get access to members-only content like this video, and other exclusive perks."],
  ["private", "ERROR: [youtube] abc: This video is available to this channel's members on level: Fan"],
  ["private", "ERROR: [twitter] 1: You are not authorized to view this protected tweet"],
  ["upcoming", "ERROR: [youtube] abc: This live event will begin in 3 hours."],
  ["upcoming", "ERROR: [youtube] abc: Premieres in 25 minutes"],
  ["upcoming", "ERROR: [twitch:stream] x: The channel is not currently live"],
  ["rateLimit", "ERROR: [vimeo] 1: Unable to download webpage: HTTP Error 429: Too Many Requests (caused by <HTTPError 429: Too Many Requests>)"],
  ["rateLimit", "ERROR: [youtube] abc: Video unavailable. This content isn't available, try again later. The current session has been rate-limited by YouTube for up to an hour."],
  ["login", `ERROR: [youtube] abc: Sign in to confirm you’re not a bot. ${LOGIN_HINT}`],
  ["login", `ERROR: [youtube] abc: Sign in to confirm your age. This video may be inappropriate for some users. ${LOGIN_HINT}`],
  ["login", `ERROR: [x] abc: This video is only available for registered users. ${LOGIN_HINT}`],
  ["login", "ERROR: [Instagram] abc: You need to log in to access this content"],
  ["removed", "ERROR: [youtube] abc: Video unavailable. This video is no longer available because the YouTube account associated with this video has been terminated."],
  ["removed", "ERROR: [generic] Unable to download webpage: HTTP Error 404: Not Found (caused by <HTTPError 404: Not Found>)"],
  ["removed", "ERROR: [youtube:tab] PL1: YouTube said: The playlist does not exist."],
  ["format", "ERROR: [youtube] abc: Requested format is not available. Use --list-formats for a list of available formats"],
  ["forbidden", "ERROR: unable to download video data: HTTP Error 403: Forbidden"],
  ["network", "ERROR: [youtube] abc: Unable to download API page: Failed to resolve 'www.youtube.com' ([Errno 11001] getaddrinfo failed)"],
  ["network", "ERROR: [generic] Unable to download webpage: The read operation timed out"],
  ["network", "ERROR: [download] Got error: [SSL: INVALID_SESSION_ID] invalid session id (_ssl.c:1087). Giving up after 10 retries"],
  ["network", "ERROR: Unable to download webpage: ('Connection aborted.', ConnectionResetError(10054, 'x', None, 10054, None))"],
  ["extractor", `ERROR: [tiktok] 1: Unable to extract webpage video data; ${REPORT}`],
  ["extractor", `ERROR: [youtube] abc: No video formats found!; ${REPORT}`],
];

describe("yt-dlp error explanations", () => {
  afterEach(() => setLanguage("en"));

  it.each(CASES)("recognizes %s in %s", (kind, message) => {
    expect(explainError(message)).toBe(kind);
    expect(explainError(`Process error: ${message}`)).toBe(kind);
  });

  it.each([
    "",
    "Operation cancelled",
    "Required tool missing: yt-dlp (yt-dlp.exe not found in custom paths, app directory, C:\\Users\\me\\bin, or system PATH)",
    "Validation error: Folder does not exist",
    "Process error: yt-dlp exited unsuccessfully (code Some(1))",
    "Process error: ERROR: Postprocessing: Conversion failed!",
    "Process error: ERROR: Could not copy Chrome cookie database.",
    "Process error: ERROR: ffmpeg could not read 'C:\\Videos\\Private video - HTTP Error 429.mp4'",
    "Process error: ERROR: Could not open https://example.com/login/sign-in?drm=private-video",
  ])("leaves an unknown message alone: %s", (message) => {
    expect(explainError(message)).toBeNull();
    expect(errorSummary(message)).toBe(message);
  });

  it("offers cookies or an update only where they can help, in both languages", () => {
    const actions = Object.fromEntries(CASES.map(([kind]) => [kind, errorAction(kind)]));
    expect(actions).toEqual({
      speech: null, diskFull: null, writeDenied: null, unsupported: null, proxy: null, drm: null, geo: null,
      private: "cookies", upcoming: null, rateLimit: null, login: "cookies", removed: null,
      format: "update", forbidden: "update", network: null, extractor: "update",
    });
    const drm = "ERROR: [x] 1: This video is DRM protected";
    expect(errorSummary(drm)).toBe("This video is DRM protected and cannot be downloaded.");
    setLanguage("tr");
    expect(errorSummary(drm)).toBe("Bu video DRM korumalı, indirilemez.");
  });
});
