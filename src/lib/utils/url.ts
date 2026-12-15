// Keep in sync with queue::normalize_queue_url.
export function normalizeQueueUrl(raw: string): string {
  const trimmed = raw.trim();
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    return trimmed;
  }
  url.hash = "";
  if (["http:", "https:"].includes(url.protocol) && !url.port && !url.searchParams.has("list")) {
    let id: string | null = null;
    if (url.hostname === "youtu.be") {
      id = url.pathname.slice(1).replace(/\/+$/, "");
    } else if (["www.youtube.com", "youtube.com", "m.youtube.com"].includes(url.hostname)
      && url.pathname === "/watch") {
      id = url.searchParams.get("v");
    }
    if (id && /^[a-zA-Z0-9_-]+$/.test(id)) return "https://www.youtube.com/watch?v=" + id;
  }
  return url.pathname === "/" && !url.href.includes("?") ? url.href.slice(0, -1) : url.href;
}
