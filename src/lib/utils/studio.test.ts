import { describe, expect, it } from "vitest";
import { computeTargetBitratesEstimate as plan } from "./studio";

describe("Studio target budget parity with Rust", () => {
  it("matches automatic audio tiers, overrides, silent video and video cap", () => {
    expect(plan(60, 10, true, null)).toEqual({ ok: true, totalKbps: 1328, videoKbps: 1200, audioKbps: 128 });
    expect(plan(300, 16, true, null)).toEqual({ ok: true, totalKbps: 425, videoKbps: 329, audioKbps: 96 });
    expect(plan(300, 10, true, null)).toMatchObject({ audioKbps: 64 });
    expect(plan(500, 10, true, null)).toMatchObject({ audioKbps: 48 });
    expect(plan(60, 10, false, 320)).toMatchObject({ videoKbps: 1328, audioKbps: 0 });
    expect(plan(60, 10, true, 192)).toMatchObject({ videoKbps: 1136 });
    expect(plan(1, 10240, true, 32)).toMatchObject({ videoKbps: 100000 });
    expect(plan(1, 0.5, false, null)).toMatchObject({ ok: true });
  });

  it("rounds the minimum up and rejects bad inputs", () => {
    expect(plan(600, 1, true, null)).toEqual({ ok: false, reason: "too_small", minMb: 9.7 });
    expect(plan(600, 1, false, null)).toEqual({ ok: false, reason: "too_small", minMb: 6.1 });
    for (const args of [[0, 1, null], [NaN, 1, null], [1, Infinity, null], [1, 0.49, null],
      [1, 10241, null], [1, 10, 31], [1, 10, 321], [1, 10, 32.5]] as const) {
      expect(plan(args[0], args[1], true, args[2])).toMatchObject({ ok: false, reason: "invalid" });
    }
  });
});
