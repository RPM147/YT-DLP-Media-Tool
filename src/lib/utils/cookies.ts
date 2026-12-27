import type { CookieSource } from "../api";

export function cookieKey(source: CookieSource): string {
  if (source.kind === "browser") return `browser:${source.browser}:${source.profile ?? ""}`;
  return source.kind === "file" ? `file:${source.path}` : "none";
}
