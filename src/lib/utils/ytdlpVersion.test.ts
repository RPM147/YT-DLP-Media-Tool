import { describe, expect, it } from "vitest";
import { isNewerYtdlpVersion } from "./ytdlpVersion";

describe("isNewerYtdlpVersion", () => {
  it.each([
    ["2026.09.30", "2026.10.01", true],
    ["2025.12.31", "2026.01.01", true],
    ["2026.10.01", "2026.10.01.1", true],
    ["2026.10.01", "2026.10.01", false],
    ["2026.10.01", "2026.10.1", false],
    ["2026.10.02", "2026.10.01", false],
    // A nightly build is newer than the stable release from the same or an earlier day.
    ["2026.10.05.232843", "2026.10.05", false],
    ["2026.10.05.232843", "2026.11.01", true],
    ["my-fork-1.0", "2026.10.01", false],
    ["2026.10.01", "latest", false],
    ["", "2026.10.01", false],
  ])("%s -> %s is %s", (current, candidate, expected) => {
    expect(isNewerYtdlpVersion(current, candidate)).toBe(expected);
  });
});
