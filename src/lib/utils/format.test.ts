import { describe, expect, it } from "vitest";
import {
  computeAccentContrast,
  formatBytes,
  formatCountdown,
  formatDuration,
  formatPlaylistItemsRange,
  formatSizeMb,
  formatSpeed,
  formatUploadDate,
  formatViewCount,
  hexToRgbTriplet,
  isAudioFormat,
  isValidHexColor,
  looksLikePlaylistUrl,
  parseCsvList,
  supportsThumbnailEmbed,
} from "./format";

describe("format utilities", () => {
  it("formats durations including hours, minutes, zero, and invalid inputs", () => {
    expect(formatDuration(0)).toBe("0:00");
    expect(formatDuration(65)).toBe("1:05");
    expect(formatDuration(3661)).toBe("1:01:01");
    expect(formatDuration(null)).toBe("--:--");
    expect(formatDuration(Number.NaN)).toBe("--:--");
    expect(formatDuration(-5)).toBe("--:--");
  });

  it("formats bytes, speeds, and MB/GB sizes cleanly", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1024)).toBe("1.00 KiB");
    expect(formatBytes(1024 * 1024 * 2.5)).toBe("2.50 MiB");
    expect(formatSpeed(0)).toBe("0 B/s");
    expect(formatSpeed(1024 * 512)).toBe("512 KiB/s");
    expect(formatSizeMb(12.345)).toBe("12.35 MB");
    expect(formatSizeMb(2048)).toBe("2.00 GB");
  });

  it("formats view counts, upload dates, and countdowns", () => {
    expect(formatViewCount(950)).toBe("950");
    expect(formatViewCount(12_500)).toBe("12.5K");
    expect(formatViewCount(3_400_000)).toBe("3.4M");
    expect(formatUploadDate("20260715")).toBe("2026-07-15");
    expect(formatUploadDate("2026-07-15")).toBe("2026-07-15");
    expect(formatCountdown(90)).toBe("01:30");
    expect(formatCountdown(3665)).toBe("01:01:05");
    expect(formatCountdown(0)).toBe("00:00");
  });

  it("handles hex color validation, RGB triplets, and WCAG accent contrast", () => {
    expect(isValidHexColor("#89b4fa")).toBe(true);
    expect(isValidHexColor("#FFF")).toBe(false);
    expect(isValidHexColor("blue")).toBe(false);
    expect(hexToRgbTriplet("#89b4fa")).toBe("137, 180, 250");
    expect(computeAccentContrast("#89b4fa")).toBe("#11111b");
    expect(computeAccentContrast("#1e66f5")).toBe("#ffffff");
  });

  it("builds compact yt-dlp playlist-items range expressions", () => {
    expect(formatPlaylistItemsRange([])).toBe("");
    expect(formatPlaylistItemsRange([3, 1, 2, 2, 5, 7, 8, 9, 0, -1])).toBe("1-3,5,7-9");
    expect(formatPlaylistItemsRange([4])).toBe("4");
  });

  it("identifies audio formats, thumbnail embed support, CSV lists, and playlist URLs", () => {
    expect(isAudioFormat("mp3")).toBe(true);
    expect(isAudioFormat("MP4")).toBe(false);
    expect(supportsThumbnailEmbed("mp4")).toBe(true);
    expect(supportsThumbnailEmbed("webm")).toBe(false);
    expect(parseCsvList(" en, tr , , en-US ")).toEqual(["en", "tr", "en-US"]);
    expect(looksLikePlaylistUrl("https://www.youtube.com/watch?v=a&list=PL123")).toBe(true);
    expect(looksLikePlaylistUrl("https://www.youtube.com/watch?v=a")).toBe(false);
  });
});
