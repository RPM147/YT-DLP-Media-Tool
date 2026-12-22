import { describe, expect, it } from "vitest";
import { createDefaultDownloadOptions, type AutoRoutingRule } from "../api";
import { builtinPresets } from "../presets";
import { applyRoutingRuleToOptions, matchRoutingRule } from "./routing";

const rule: AutoRoutingRule = {
  id: "1", enabled: true, name: "Shows", host_pattern: "*.WWW.YouTube.com, youtu.be\nvimeo.com",
  output_dir: " D:/Shows ",
};
const url = "https://youtube.com/a";

describe("routing", () => {
  it.each([url, "https://www.YOUTUBE.com", "http://a.b.youtube.com:80/x",
    "https://youtu.be/a", "https://vimeo.com"])("matches %s", url => {
    expect(matchRoutingRule([rule], { url })).toBe(rule);
  });

  it.each(["?", "file:///youtube.com", "ftp://youtube.com", "https://notyoutube.com",
    "https://youtube.com.evil.test", "https://youtube.com@evil.test", "https://evil.test/youtube.com"])
    ("rejects %s", url => expect(matchRoutingRule([rule], { url })).toBeNull());

  it.each([["İzmir", "izmir"], ["ISPARTA", "ısparta"], ["INDIE", "indie"], ["ışık", "IŞIK"]])
    ("defers %s until title or channel is available", (text, query) => {
      const r = { ...rule, channel_contains: query };
      expect(matchRoutingRule([r], { url, channel: " ", title: null })).toBeNull();
      expect(matchRoutingRule([r], { url, channel: "Demo " + text })).toBe(r);
      expect(matchRoutingRule([r], { url, channel: "other", title: text })).toBe(r);
      expect(matchRoutingRule([r], { url: "https://example.org", channel: text })).toBeNull();
    });

  it("requires finite nonnegative seconds, respecting inclusive and one-sided bounds", () => {
    const r = { ...rule, host_pattern: null, min_duration_secs: 3, max_duration_secs: 5 };
    for (const duration of [undefined, null, NaN, Infinity, -1, 2.99, 5.01]) {
      expect(matchRoutingRule([r], { url, duration })).toBeNull();
    }
    for (const duration of [3, 5]) expect(matchRoutingRule([r], { url, duration })).toBe(r);
    const zero = { ...r, min_duration_secs: null, max_duration_secs: 0 };
    expect(matchRoutingRule([zero], { url, duration: 0 })).toBe(zero);
    expect(matchRoutingRule([zero], { url, duration: -1 })).toBeNull();
    expect(matchRoutingRule([{ ...r, max_duration_secs: null }], { url })).toBeNull();
  });

  it("skips disabled and incomplete rules and takes the first eligible match", () => {
    expect(matchRoutingRule([{ ...rule, enabled: false }, { ...rule, host_pattern: " " },
      { ...rule, output_dir: " ", preset_id: "" }, rule, { ...rule, id: "2" }], { url })).toBe(rule);
  });

  it("applies a custom preset before folder override and leaves the source intact", () => {
    const options = { ...createDefaultDownloadOptions(), custom_format: "137", url };
    const preset = { ...builtinPresets()[1], id: "custom", output_dir: "D:/Other" };
    const presets = [...builtinPresets(), preset];
    const result = applyRoutingRuleToOptions(options, { ...rule, preset_id: preset.id }, presets);
    expect(result).toMatchObject({ url, format: "mp3", custom_format: null, output_dir: "D:/Shows" });
    expect(applyRoutingRuleToOptions(options, { ...rule, preset_id: "missing" }, presets))
      .toEqual({ ...options, output_dir: "D:/Shows" });
    expect(options.custom_format).toBe("137");
  });
});
