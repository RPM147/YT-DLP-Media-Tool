import { t } from "../i18n/index.svelte";

export type ErrorKind =
  | "speech" | "diskFull" | "writeDenied" | "unsupported" | "proxy" | "drm" | "private" | "geo" | "upcoming"
  | "rateLimit" | "login" | "removed" | "format" | "forbidden" | "network" | "extractor";

/**
 * Matched in order, so specific causes come before the generic texts that yt-dlp appends to them.
 * The patterns follow messages in yt-dlp's source. Leave a message unmatched when unsure.
 */
const RULES: [ErrorKind, RegExp][] = [
  ["speech", /speech recognition is not installed|SPEECH_NOT_INSTALLED/i],
  ["diskFull", /no space left on device|errno 28\b|(winerror|os error) 112\b/i],
  ["writeDenied", /errno 13\b|(winerror|os error) (5|32)\b|unable to create directory/i],
  ["unsupported", /unsupported url|no suitable extractor/i],
  ["proxy", /proxyerror|socks[45]error|tunnel connection failed|proxy connect aborted|(unable to|cannot) connect to proxy|connect tunnel failed/i],
  ["drm", /\bdrm\b/i],
  ["geo", /geo.?restrict|\b(in|from) your (country|region|location)\b/i],
  ["private", /private video|(video|playlist|account|post) is (likely either )?private|private subreddit|members.only|channel.s members|join this channel|protected tweet/i],
  ["upcoming", /premieres in|premiere will begin|live event will begin|not currently live/i],
  ["rateLimit", /http error 429|too many requests|rate.?limit/i],
  ["login", /\bsign in\b|\blog(ged)?[ -]?in(to)?\b|log into an account|--cookies|registered users|age.restricted|requires authentication|authentication is required|captcha/i],
  ["removed", /video unavailable|video is (unavailable|not available|no longer available)|has been removed|has been terminated|(video|playlist|channel|account|post) does not exist|tweet is unavailable|http error (404|410)\b/i],
  ["format", /requested format is not available/i],
  ["forbidden", /http error 403\b/i],
  ["network", /getaddrinfo failed|failed to resolve|could not resolve host|name resolution|connection (refused|reset|aborted|timed out)|remote end closed connection|timed out|network is unreachable|no route to host|(winerror|errno) (10051|10053|10054|10060|10061|10065|11001)\b|invalid_session_id/i],
  ["extractor", /unable to extract|no video formats found|please report this issue on/i],
];

const COOKIE_KINDS: ReadonlySet<ErrorKind> = new Set(["private", "login"]);
const UPDATE_KINDS: ReadonlySet<ErrorKind> = new Set(["format", "forbidden", "extractor"]);

/** Names the likely cause of a yt-dlp failure, or null when the text is not recognized. */
export function explainError(message: string): ErrorKind | null {
  // Links and file paths can contain any words, such as a video title.
  const text = message
    .replace(/https?:\/\/\S+/gi, "")
    .replace(/(["'])(?:[a-z]:|\\\\).*?\1/gi, "");
  return RULES.find(([, pattern]) => pattern.test(text))?.[0] ?? null;
}

export function errorAction(kind: ErrorKind): "cookies" | "update" | null {
  if (COOKIE_KINDS.has(kind)) return "cookies";
  return UPDATE_KINDS.has(kind) ? "update" : null;
}

/** Short localized cause for toasts, or the original message. */
export function errorSummary(message: string): string {
  const kind = explainError(message);
  return kind ? t(`errorHint.${kind}`) : message;
}
