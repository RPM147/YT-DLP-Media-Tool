import { DEFAULT_OUTPUT_TEMPLATE, type DownloadOptions, type DownloadPreset } from "./api/types";
import { t } from "./i18n/index.svelte";
import { supportsThumbnailEmbed } from "./utils/format";

export const MAX_CUSTOM_PRESETS = 50;

export function builtinPresets(): readonly DownloadPreset[] {
  const defaults = {
    audio_quality: "192",
    subtitle_include_auto: true,
    subtitle_embed: false,
    subtitle_format: null,
    subtitle_only: false,
    subtitles: false,
    embed_thumbnail: true,
    embed_metadata: true,
    embed_chapters: true,
    write_description: false,
    rate_limit: null,
    sponsorblock_mode: "off" as const,
    output_dir: null,
    use_download_archive: false,
  };
  const presets = [
    {
      ...defaults,
      id: "builtin-1080p-clean",
      name: t("presets.clean"),
      quality: "1080p",
      format: "mp4",
      output_template: DEFAULT_OUTPUT_TEMPLATE,
      sponsorblock_mode: "remove",
    },
    {
      ...defaults,
      id: "builtin-podcast-mp3",
      name: t("presets.podcast"),
      quality: "Audio Only",
      format: "mp3",
      output_template: "%(uploader)s/%(title)s [%(id)s].%(ext)s",
    },
    {
      ...defaults,
      id: "builtin-archive-mkv",
      name: t("presets.archive"),
      quality: "Best Quality",
      format: "mkv",
      subtitles: true,
      write_description: true,
      output_template: "%(uploader)s/%(title)s [%(id)s].%(ext)s",
      use_download_archive: true,
    },
  ] as const;
  return Object.freeze(presets.map((preset) => {
    const entry = { ...preset, subtitle_langs: ["en", "tr"], sponsorblock_categories: ["sponsor"] };
    Object.freeze(entry.subtitle_langs);
    Object.freeze(entry.sponsorblock_categories);
    return Object.freeze(entry);
  }));
}

// Allowlist shared fields so newly added per-job options never leak into settings.
function reusable(source: DownloadOptions | DownloadPreset) {
  return {
    quality: source.quality,
    format: source.format,
    audio_quality: source.audio_quality,
    subtitle_include_auto: source.subtitle_include_auto ?? true,
    subtitle_embed: source.subtitle_embed ?? false,
    subtitle_format: source.subtitle_format ?? null,
    subtitle_only: source.subtitle_only ?? false,
    subtitles: source.subtitles,
    subtitle_langs: [...source.subtitle_langs],
    embed_thumbnail: source.embed_thumbnail && supportsThumbnailEmbed(source.format),
    embed_metadata: source.embed_metadata,
    embed_chapters: source.embed_chapters,
    write_description: source.write_description,
    output_template: source.output_template.trim() || DEFAULT_OUTPUT_TEMPLATE,
    rate_limit: source.rate_limit?.trim() || null,
    sponsorblock_mode: source.sponsorblock_mode,
    sponsorblock_categories: [...source.sponsorblock_categories],
    use_download_archive: source.use_download_archive,
  };
}

export function applyPresetToOptions(current: DownloadOptions, preset: DownloadPreset): DownloadOptions {
  return {
    ...current,
    ...reusable(preset),
    output_dir: preset.output_dir?.trim() || current.output_dir,
    custom_format: null,
  };
}

export function createPresetFromOptions(
  name: string, options: DownloadOptions, includeOutputDir: boolean
): DownloadPreset {
  return {
    id: crypto.randomUUID(),
    name: name.trim(),
    ...reusable(options),
    output_dir: includeOutputDir ? options.output_dir.trim() || null : null,
  };
}

export function matchesPreset(options: DownloadOptions, preset: DownloadPreset): boolean {
  if (options.custom_format?.trim()) return false;
  if (preset.output_dir?.trim() && options.output_dir.trim() !== preset.output_dir.trim()) return false;
  // Both objects have the same ordered keys and contain only primitives and string arrays.
  return JSON.stringify(reusable(options)) === JSON.stringify(reusable(preset));
}
