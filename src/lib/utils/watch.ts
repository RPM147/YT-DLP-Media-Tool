import type { WatchTab } from "../api";
import { t } from "../i18n/index.svelte";

const ERRORS = {
  WATCH_NOT_A_LIST: "watch.error.notAList",
  WATCH_MIX: "watch.error.mix",
  WATCH_EMPTY: "watch.error.empty",
  WATCH_ONLY_LISTS: "watch.error.onlyLists",
  WATCH_DUPLICATE: "watch.error.duplicate",
  COOKIE_DB_LOCKED: "watch.error.cookiesLocked",
} as const;

/** Text for the codes that the backend reports for a followed list, or null for other errors. */
export function watchErrorText(message: string): string | null {
  const code = message.match(/\b(?:WATCH_[A-Z_]+|COOKIE_DB_LOCKED)\b/)?.[0];
  return code && code in ERRORS ? t(ERRORS[code as keyof typeof ERRORS]) : null;
}

/** The channel tab that an address points to, or null when it is not a YouTube channel. */
export function youtubeChannelTab(raw: string): WatchTab | null {
  let url: URL;
  try {
    url = new URL(raw.trim());
  } catch {
    return null;
  }
  if (!/^(www\.|m\.|music\.)?youtube\.com$/i.test(url.hostname) || url.searchParams.has("list")) return null;
  const match = url.pathname.match(/^\/(?:@[^/]+|(?:channel|c|user)\/[^/]+)(?:\/([^/]+))?/);
  if (!match) return null;
  const tab = match[1]?.toLowerCase();
  return tab === "shorts" || tab === "streams" ? tab : "videos";
}
