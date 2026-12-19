import { describe, expect, it } from "vitest";
import {
  parseTimestampToSeconds,
  formatSecondsTimestamp,
  isStudioMediaPath,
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

describe("Studio and trim formats", () => {
  it.each([
    ["  90.125 ", 90.125], ["1:02.5", 62.5], ["01:02:03.125", 3723.125],
    [".5", 0.5], ["2.", 2], ["60:00", 3600], ["8760:00:00", 31536000],
  ] as const)("parses %s", (raw, value) => expect(parseTimestampToSeconds(raw)).toBe(value));

  it.each([null, undefined, "", " ", ".", "-1", "+2", "1:-2", "0:60", "0:60:00",
    "1:2:60.5", "1:2:3:4", "2::1", "1: 2", "2.2:00", "1e2", "NaN", "Infinity",
    "9".repeat(400), "31536000.01", "8760:00:01"])("rejects %s", (raw) => {
    expect(parseTimestampToSeconds(raw)).toBeNull();
  });

  it("rounds sliders, preserves chapter milliseconds and caps at the Rust maximum", () => {
    expect(formatSecondsTimestamp(59.6)).toBe("01:00");
    expect(formatSecondsTimestamp(3599.5)).toBe("01:00:00");
    expect(formatSecondsTimestamp(3661)).toBe("01:01:01");
    expect(formatSecondsTimestamp(0.025, true)).toBe("00:00.025");
    expect(formatSecondsTimestamp(61.12, true)).toBe("01:01.12");
    for (const n of [-1, Infinity, NaN]) expect(formatSecondsTimestamp(n)).toBe("00:00");
    expect(parseTimestampToSeconds(formatSecondsTimestamp(99999999))).toBe(31536000);
  });

  it("only accepts supported file suffixes, case insensitively", () => {
    for (const path of ["movie.MP4", "C:/a.b/Clip.M2ts", "x.MKA", "y.flac ", "ü.ogg"])
      expect(isStudioMediaPath(path)).toBe(true);
    for (const path of [null, undefined, "", "mp4", "a.mp4.srt", "a.mp4/b", "x.txt", "a.mp4?x"])
      expect(isStudioMediaPath(path)).toBe(false);
  });
});
