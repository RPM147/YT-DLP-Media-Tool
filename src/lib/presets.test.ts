import { afterEach, describe, expect, it } from "vitest";
import { createDefaultDownloadOptions, createDefaultSettings, DEFAULT_OUTPUT_TEMPLATE, OUTPUT_TEMPLATE_PRESETS } from "./api/types";
import { setLanguage } from "./i18n/index.svelte";
import { applyPresetToOptions, builtinPresets, createPresetFromOptions, matchesPreset } from "./presets";

describe("download presets", () => {
  afterEach(() => setLanguage("en"));

  it("keeps the plain title available once alongside the new default", () => {
    expect(createDefaultSettings()).toMatchObject({
      output_template_revision: 1, output_template: "%(title)s [%(id)s].%(ext)s",
    });
    expect(OUTPUT_TEMPLATE_PRESETS[0]).toBe(DEFAULT_OUTPUT_TEMPLATE);
    expect(OUTPUT_TEMPLATE_PRESETS).toContain("%(title)s.%(ext)s");
    expect(new Set(OUTPUT_TEMPLATE_PRESETS).size).toBe(OUTPUT_TEMPLATE_PRESETS.length);
  });

  it("localizes the three built-ins without persisting them", () => {
    const [clean, podcast, archive] = builtinPresets();
    expect(Object.isFrozen(clean)).toBe(true);
    expect(Object.isFrozen(clean.subtitle_langs)).toBe(true);
    expect(Object.isFrozen(clean.sponsorblock_categories)).toBe(true);
    expect(clean).toMatchObject({
      id: "builtin-1080p-clean", quality: "1080p", format: "mp4", sponsorblock_mode: "remove",
      output_template: DEFAULT_OUTPUT_TEMPLATE, sponsorblock_categories: ["sponsor"],
    });
    expect(podcast).toMatchObject({
      id: "builtin-podcast-mp3", format: "mp3", quality: "Audio Only", audio_quality: "192",
      output_template: "%(uploader)s/%(title)s [%(id)s].%(ext)s",
    });
    expect(archive).toMatchObject({
      id: "builtin-archive-mkv", format: "mkv", use_download_archive: true, subtitles: true,
      subtitle_langs: ["en", "tr"], write_description: true, embed_chapters: true,
      output_template: "%(uploader)s/%(title)s [%(id)s].%(ext)s",
    });
    expect(createDefaultSettings().download_presets).toEqual([]);
    setLanguage("tr");
    expect(builtinPresets()[2].name).toContain("Altyazılı");
  });

  it("preserves per-job state, clears the selector and applies only usable folders and thumbnails", () => {
    const job = {
      url: "https://example.org/v", playlist_items: "1-2", start_time: "00:05", end_time: "01:10",
      cookie_source: { kind: "file" as const, path: "cookies.txt" }, proxy_url: "http://localhost",
      concurrent_fragments: 12, output_dir: "C:/out",
    };
    const current = { ...createDefaultDownloadOptions(), ...job, custom_format: "137+140" };
    const preset = { ...builtinPresets()[0], format: "webm", output_dir: "  " };
    const applied = applyPresetToOptions(current, preset);
    expect(applied).toMatchObject({ ...job, custom_format: null, embed_thumbnail: false });
    expect(matchesPreset(applied, preset)).toBe(true);
    applied.subtitle_langs.push("fr");
    expect(preset.subtitle_langs).toEqual(["en", "tr"]);
    expect(applyPresetToOptions(current, { ...preset, output_dir: " D:/new " }).output_dir).toBe("D:/new");
    expect(current.custom_format).toBe("137+140");
  });

  it("stores only reusable fields and matches optional folders independently of URL", () => {
    const current = { ...createDefaultDownloadOptions(), url: "https://example.org", output_dir: "C:/out",
      custom_format: "22", proxy_url: "http://secret", cookie_source: { kind: "file" as const, path: "private" } };
    const preset = createPresetFromOptions("  My preset ", current, false);
    expect(preset).toMatchObject({ name: "My preset", output_dir: null });
    expect(preset.id).not.toMatch(/^builtin-/);
    for (const key of ["proxy_url", "cookie_source", "url", "custom_format", "playlist_items", "download_id", "start_time"]) {
      expect(preset).not.toHaveProperty(key);
    }
    const withFolder = createPresetFromOptions("Saved", current, true);
    expect(withFolder.output_dir).toBe("C:/out");
    expect(withFolder.id).not.toBe(preset.id);
    const next = { ...current, custom_format: null, url: "https://other.org", output_dir: "D:/out" };
    expect(matchesPreset(next, preset)).toBe(true);
    expect(matchesPreset(next, withFolder)).toBe(false);
    expect(matchesPreset(current, preset)).toBe(false);
    next.sponsorblock_categories.push("intro");
    expect(matchesPreset(next, preset)).toBe(false);
  });
});
