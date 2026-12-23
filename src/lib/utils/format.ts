import { STUDIO_MEDIA_EXTENSIONS, AUDIO_FORMATS, THUMBNAIL_EMBED_SUPPORTED } from "../api/types";

export function formatDuration(seconds: number | null | undefined): string {
  if (seconds == null || !Number.isFinite(seconds) || seconds < 0) {
    return "--:--";
  }
  const total = Math.floor(seconds);
  const hrs = Math.floor(total / 3600);
  const mins = Math.floor((total % 3600) / 60);
  const secs = total % 60;
  if (hrs > 0) {
    return `${hrs}:${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
  }
  return `${mins}:${String(secs).padStart(2, "0")}`;
}

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes < 0) {
    return "0 B";
  }
  if (bytes < 1024) {
    return `${Math.round(bytes)} B`;
  }
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let value = bytes / 1024;
  let unitIdx = 0;
  while (value >= 1024 && unitIdx < units.length - 1) {
    value /= 1024;
    unitIdx += 1;
  }
  return `${value.toFixed(value >= 100 ? 0 : value >= 10 ? 1 : 2)} ${units[unitIdx]}`;
}

export function formatSpeed(bytesPerSec: number | null | undefined): string {
  if (bytesPerSec == null || !Number.isFinite(bytesPerSec) || bytesPerSec <= 0) {
    return "0 B/s";
  }
  return `${formatBytes(bytesPerSec)}/s`;
}

export function formatSizeMb(sizeMb: number | null | undefined): string {
  if (sizeMb == null || !Number.isFinite(sizeMb) || sizeMb < 0) {
    return "0 MB";
  }
  if (sizeMb >= 1024) {
    return `${(sizeMb / 1024).toFixed(2)} GB`;
  }
  return `${sizeMb.toFixed(sizeMb >= 100 ? 1 : 2)} MB`;
}

export function formatViewCount(views: number | null | undefined): string {
  if (views == null || !Number.isFinite(views) || views < 0) {
    return "";
  }
  if (views >= 1_000_000_000) {
    return `${(views / 1_000_000_000).toFixed(1)}B`;
  }
  if (views >= 1_000_000) {
    return `${(views / 1_000_000).toFixed(1)}M`;
  }
  if (views >= 1_000) {
    return `${(views / 1_000).toFixed(1)}K`;
  }
  return String(Math.round(views));
}

export function formatUploadDate(raw: string | null | undefined): string {
  if (!raw) return "";
  const trimmed = raw.trim();
  if (/^\d{8}$/.test(trimmed)) {
    return `${trimmed.slice(0, 4)}-${trimmed.slice(4, 6)}-${trimmed.slice(6, 8)}`;
  }
  return trimmed;
}

export function formatIsoTimestamp(iso: string | null | undefined): string {
  if (!iso) return "";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return iso;
  }
  return date.toLocaleString(undefined, {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

/** Local time of day for a Unix timestamp in milliseconds. */
export function formatClock(ms: number): string {
  return new Date(ms).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

export function formatCountdown(remainingSeconds: number | null | undefined): string {
  if (remainingSeconds == null || !Number.isFinite(remainingSeconds) || remainingSeconds <= 0) {
    return "00:00";
  }
  const total = Math.floor(remainingSeconds);
  const hours = Math.floor(total / 3600);
  const mins = Math.floor((total % 3600) / 60);
  const secs = total % 60;
  if (hours > 0) {
    return `${String(hours).padStart(2, "0")}:${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
  }
  return `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}

export function isValidHexColor(hex: string): boolean {
  return /^#[0-9a-fA-F]{6}$/.test(hex.trim());
}

export function hexToRgbTriplet(hex: string): string {
  const clean = isValidHexColor(hex) ? hex.trim().slice(1) : "89b4fa";
  const r = parseInt(clean.slice(0, 2), 16);
  const g = parseInt(clean.slice(2, 4), 16);
  const b = parseInt(clean.slice(4, 6), 16);
  return `${r}, ${g}, ${b}`;
}

export function computeAccentContrast(hex: string): string {
  const clean = isValidHexColor(hex) ? hex.trim().slice(1) : "89b4fa";
  const r = parseInt(clean.slice(0, 2), 16) / 255;
  const g = parseInt(clean.slice(2, 4), 16) / 255;
  const b = parseInt(clean.slice(4, 6), 16) / 255;
  const toLinear = (c: number) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
  const luminance = 0.2126 * toLinear(r) + 0.7152 * toLinear(g) + 0.0722 * toLinear(b);
  return luminance > 0.38 ? "#11111b" : "#ffffff";
}

export function isAudioFormat(format: string): boolean {
  return (AUDIO_FORMATS as readonly string[]).includes(format.trim().toLowerCase());
}

export function supportsThumbnailEmbed(format: string): boolean {
  return (THUMBNAIL_EMBED_SUPPORTED as readonly string[]).includes(format.trim().toLowerCase());
}

export function parseCsvList(raw: string): string[] {
  return raw
    .split(",")
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

/**
 * Formats an array of 1-based playlist indices into a compact yt-dlp `--playlist-items`
 * expression (e.g. `[1, 2, 3, 5, 7, 8]` -> `"1-3,5,7-8"`).
 */
export function formatPlaylistItemsRange(indices: number[]): string {
  const unique = Array.from(
    new Set(indices.filter((n) => Number.isInteger(n) && n >= 1))
  ).sort((a, b) => a - b);

  if (unique.length === 0) return "";

  const ranges: string[] = [];
  let start = unique[0];
  let end = unique[0];

  for (let i = 1; i < unique.length; i += 1) {
    const current = unique[i];
    if (current === end + 1) {
      end = current;
    } else {
      ranges.push(start === end ? `${start}` : `${start}-${end}`);
      start = current;
      end = current;
    }
  }
  ranges.push(start === end ? `${start}` : `${start}-${end}`);
  return ranges.join(",");
}

export function looksLikePlaylistUrl(url: string): boolean {
  const trimmed = url.trim().toLowerCase();
  return (
    trimmed.includes("list=") ||
    trimmed.includes("/playlist") ||
    trimmed.includes("/sets/")
  );
}

const MAX_SECTION_SECONDS = 31_536_000;

export function parseTimestampToSeconds(raw: string | null | undefined): number | null {
  const match = /^(?:(?:(\d+):)?(\d+):)?(\d+(?:\.\d*)?|\.\d+)$/.exec(raw?.trim() ?? "");
  if (!match) return null;
  const [, hours, minutes, seconds] = match;
  // As in Rust, MM:SS permits total minutes. HH:MM:SS requires a clock minute.
  if ((minutes && +seconds >= 60) || (hours && +minutes >= 60)) return null;
  const total = Number(hours ?? 0) * 3600 + Number(minutes ?? 0) * 60 + Number(seconds);
  return total <= MAX_SECTION_SECONDS ? total : null;
}

export function formatSecondsTimestamp(seconds: number, precise = false): string {
  const value = Number.isFinite(seconds) ? Math.min(MAX_SECTION_SECONDS, Math.max(0, seconds)) : 0;
  const millis = precise ? Math.round(value * 1000) : Math.round(value) * 1000;
  const whole = Math.floor(millis / 1000);
  const hours = Math.floor(whole / 3600);
  const pad = (n: number) => String(n).padStart(2, "0");
  const fraction = millis % 1000 ? "." + String(millis % 1000).padStart(3, "0").replace(/0+$/, "") : "";
  return (hours ? pad(hours) + ":" : "") + pad(Math.floor(whole / 60) % 60) + ":" + pad(whole % 60) + fraction;
}

export function isStudioMediaPath(path: string | null | undefined): boolean {
  const ext = /\.([a-z0-9]+)$/i.exec(path?.trim() ?? "")?.[1].toLowerCase();
  return STUDIO_MEDIA_EXTENSIONS.some((candidate) => candidate === ext);
}
