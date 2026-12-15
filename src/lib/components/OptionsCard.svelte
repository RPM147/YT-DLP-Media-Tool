<script lang="ts">
  import {
    AUDIO_FORMATS,
    AUDIO_QUALITIES,
    DEFAULT_OUTPUT_TEMPLATE,
    VIDEO_FORMATS,
    VIDEO_QUALITIES,
    pickDirectory,
    type DownloadOptions,
  } from "../api";
  import { t } from "../i18n/index.svelte";
  import { uiStore } from "../stores";
  import { isAudioFormat, parseCsvList, supportsThumbnailEmbed } from "../utils/format";
  import AdvancedDownloadControls from "./AdvancedDownloadControls.svelte";
  import Icon from "./Icon.svelte";

  interface Props {
    options: DownloadOptions;
    disabled?: boolean;
    compact?: boolean;
  }

  let { options = $bindable(), disabled = false, compact = false }: Props = $props();

  let advancedOpen = $state(false);
  let activeCount = $derived([
    (options.output_template.trim() || DEFAULT_OUTPUT_TEMPLATE) !== DEFAULT_OUTPUT_TEMPLATE,
    options.rate_limit?.trim(),
    options.proxy_url?.trim(),
    options.sponsorblock_mode !== "off",
  ].filter(Boolean).length);

  let subtitleLangsText = $state<string>(options.subtitle_langs.join(","));
  let editingSubLangs = false;

  $effect(() => {
    const joined = options.subtitle_langs.join(",");
    if (!editingSubLangs && parseCsvList(subtitleLangsText).join(",") !== joined) {
      subtitleLangsText = joined;
    }
  });

  let isAudioMode = $derived(
    options.quality === "Audio Only" || isAudioFormat(options.format)
  );
  let thumbSupported = $derived(supportsThumbnailEmbed(options.format));

  function qualityLabel(q: string): string {
    if (q === "Best Quality") return t("options.qualityBest");
    if (q === "Audio Only") return t("options.qualityAudioOnly");
    return q;
  }

  function handleQualityChange(nextQuality: string) {
    let nextFormat = options.format;
    if (nextQuality === "Audio Only" && !isAudioFormat(nextFormat)) {
      nextFormat = "mp3";
    } else if (nextQuality !== "Audio Only" && isAudioFormat(nextFormat)) {
      nextFormat = "mp4";
    }
    options = {
      ...options,
      quality: nextQuality,
      format: nextFormat,
      custom_format: null,
      embed_thumbnail: options.embed_thumbnail && supportsThumbnailEmbed(nextFormat),
    };
  }

  function handleFormatChange(nextFormat: string) {
    let nextQuality = options.quality;
    if (isAudioFormat(nextFormat)) {
      nextQuality = "Audio Only";
    } else if (nextQuality === "Audio Only") {
      nextQuality = "Best Quality";
    }
    options = {
      ...options,
      format: nextFormat,
      quality: nextQuality,
      custom_format: nextQuality === options.quality ? options.custom_format : null,
      embed_thumbnail: options.embed_thumbnail && supportsThumbnailEmbed(nextFormat),
    };
  }

  function handleSubtitleLangsInput(raw: string) {
    editingSubLangs = true;
    subtitleLangsText = raw;
    const parsed = parseCsvList(raw);
    options = { ...options, subtitle_langs: parsed };
  }

  function handleSubtitleLangsBlur() {
    editingSubLangs = false;
    const parsed = parseCsvList(subtitleLangsText);
    const normalized = parsed.length > 0 ? parsed : ["en"];
    subtitleLangsText = normalized.join(",");
    options = { ...options, subtitle_langs: normalized };
  }

  async function browseOutputDir() {
    const picked = await pickDirectory(t("options.outputDir"), options.output_dir);
    if (picked) {
      options = { ...options, output_dir: picked };
    }
  }
</script>

<section class="panel-card p-4">
  <div class="mb-3.5 flex items-center justify-between gap-2">
    <div class="flex items-center gap-2">
      <span style="color: var(--accent);">
        <Icon name="sliders" size={16} />
      </span>
      <h2 class="text-sm font-semibold" style="color: var(--text-primary);">
        {t("options.title")}
      </h2>
    </div>

    <button
      type="button"
      onclick={() => uiStore.openCookieModal()}
      class="flex cursor-pointer items-center gap-1.5 rounded-lg border px-2.5 py-1 text-xs font-medium transition-colors"
      style={uiStore.hasActiveCookies
        ? "background-color: rgba(var(--green-rgb), 0.12); border-color: rgba(var(--green-rgb), 0.35); color: var(--green);"
        : "background-color: var(--bg-crust); border-color: var(--surface-0); color: var(--text-secondary);"}
    >
      <Icon name="cookie" size={13} />
      <span>
        {uiStore.hasActiveCookies
          ? t("nav.cookiesActive", { label: uiStore.cookieLabel })
          : t("options.configureCookies")}
      </span>
    </button>
  </div>

  {#if options.custom_format}
    <div class="badge-accent mb-3 flex w-fit max-w-full items-center gap-2 rounded-lg px-3 py-1 text-xs">
      <span class="break-all">{t("options.customStream", { selector: options.custom_format })}</span>
      <button type="button" class="btn-ghost px-2 py-1" {disabled} onclick={() => (options.custom_format = null)}>
        {t("common.clear")}
      </button>
    </div>
  {/if}

  <!-- Primary Grid: Quality / Format / Audio Bitrate / Concurrent Fragments -->
  <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
    <label class="flex flex-col gap-1 text-xs">
      <span class="font-medium" style="color: var(--text-secondary);">{t("options.quality")}</span>
      <select
        class="input-field px-2.5 py-2 text-sm"
        value={options.quality}
        {disabled}
        onchange={(e) => handleQualityChange((e.currentTarget as HTMLSelectElement).value)}
      >
        {#each VIDEO_QUALITIES as q (q)}
          <option value={q}>{qualityLabel(q)}</option>
        {/each}
      </select>
    </label>

    <label class="flex flex-col gap-1 text-xs">
      <span class="font-medium" style="color: var(--text-secondary);">{t("options.format")}</span>
      <select
        class="input-field px-2.5 py-2 text-sm"
        value={options.format}
        {disabled}
        onchange={(e) => handleFormatChange((e.currentTarget as HTMLSelectElement).value)}
      >
        <optgroup label={t("options.videoFormats")}>
          {#each VIDEO_FORMATS as fmt (fmt)}
            <option value={fmt}>{fmt.toUpperCase()}</option>
          {/each}
        </optgroup>
        <optgroup label={t("options.audioFormats")}>
          {#each AUDIO_FORMATS as fmt (fmt)}
            <option value={fmt}>{fmt.toUpperCase()}</option>
          {/each}
        </optgroup>
      </select>
    </label>

    <label class="flex flex-col gap-1 text-xs">
      <span class="font-medium" style="color: var(--text-secondary);">
        {t("options.audioBitrate")}
      </span>
      <select
        class="input-field px-2.5 py-2 text-sm"
        bind:value={options.audio_quality}
        disabled={disabled || !isAudioMode}
      >
        {#each AUDIO_QUALITIES as aq (aq)}
          <option value={aq}>{aq === "best" ? t("options.audioBest") : `${aq} kbps`}</option>
        {/each}
      </select>
    </label>

    <label class="flex flex-col gap-1 text-xs">
      <span class="font-medium" style="color: var(--text-secondary);">
        {t("options.concurrentFragments")}
      </span>
      <input
        type="number"
        min="1"
        max="32"
        class="input-field tabular-nums px-2.5 py-2 text-sm"
        bind:value={options.concurrent_fragments}
        {disabled}
      />
    </label>
  </div>

  <!-- Output Path & Playlist Items -->
  <div class="mt-3 grid grid-cols-1 gap-3 lg:grid-cols-3">
    <div class="flex flex-col gap-1 text-xs lg:col-span-2">
      <span class="font-medium" style="color: var(--text-secondary);">
        {t("options.outputDir")}
      </span>
      <div class="flex gap-2">
        <input
          type="text"
          class="input-field min-w-0 flex-1 px-3 py-2 text-sm"
          bind:value={options.output_dir}
          {disabled}
        />
        <button
          type="button"
          onclick={() => void browseOutputDir()}
          {disabled}
          class="btn-secondary flex shrink-0 items-center gap-1.5 px-3 py-2 text-xs"
        >
          <Icon name="folder" size={14} />
          <span>{t("common.browse")}</span>
        </button>
      </div>
    </div>

    <label class="flex flex-col gap-1 text-xs">
      <span class="font-medium" style="color: var(--text-secondary);">
        {t("options.playlistItems")}
      </span>
      <input
        type="text"
        class="input-field px-3 py-2 text-sm"
        placeholder={t("options.playlistItemsPlaceholder")}
        value={options.playlist_items ?? ""}
        oninput={(e) => {
          const val = (e.currentTarget as HTMLInputElement).value;
          options.playlist_items = val.trim() ? val : null;
        }}
        {disabled}
      />
    </label>
  </div>

  {#if !compact}
    <!-- Trim / Clip & Subtitle Languages -->
    <div class="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-3">
      <label class="flex flex-col gap-1 text-xs">
        <span class="flex items-center gap-1 font-medium" style="color: var(--text-secondary);">
          <Icon name="scissors" size={12} />
          <span>{t("options.startTime")}</span>
        </span>
        <input
          type="text"
          class="input-field tabular-nums px-3 py-2 text-sm"
          placeholder="00:00"
          value={options.start_time ?? ""}
          oninput={(e) => {
            const val = (e.currentTarget as HTMLInputElement).value;
            options.start_time = val.trim() ? val : null;
          }}
          {disabled}
        />
      </label>

      <label class="flex flex-col gap-1 text-xs">
        <span class="flex items-center gap-1 font-medium" style="color: var(--text-secondary);">
          <Icon name="scissors" size={12} />
          <span>{t("options.endTime")}</span>
        </span>
        <input
          type="text"
          class="input-field tabular-nums px-3 py-2 text-sm"
          placeholder="01:30"
          value={options.end_time ?? ""}
          oninput={(e) => {
            const val = (e.currentTarget as HTMLInputElement).value;
            options.end_time = val.trim() ? val : null;
          }}
          {disabled}
        />
      </label>

      <label class="flex flex-col gap-1 text-xs">
        <span class="font-medium" style="color: var(--text-secondary);">
          {t("options.subtitleLangs")}
        </span>
        <input
          type="text"
          class="input-field px-3 py-2 text-sm"
          placeholder="en,tr"
          value={subtitleLangsText}
          oninput={(e) => handleSubtitleLangsInput((e.currentTarget as HTMLInputElement).value)}
          onblur={handleSubtitleLangsBlur}
          disabled={disabled || !options.subtitles}
        />
      </label>
    </div>
  {/if}

  <!-- Post-processing Toggles -->
  <div class="mt-3.5 flex flex-wrap items-center gap-x-5 gap-y-2 border-t pt-3 text-xs" style="border-color: var(--surface-0);">
    <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
      <input
        type="checkbox"
        bind:checked={options.embed_metadata}
        {disabled}
        class="h-4 w-4 accent-[var(--accent)]"
      />
      <span>{t("options.embedMetadata")}</span>
    </label>

    <label
      class="flex cursor-pointer items-center gap-2"
      style={thumbSupported ? "color: var(--text-secondary);" : "color: var(--text-muted);"}
      title={thumbSupported ? "" : t("options.thumbnailUnsupported", { format: options.format })}
    >
      <input
        type="checkbox"
        bind:checked={options.embed_thumbnail}
        disabled={disabled || !thumbSupported}
        class="h-4 w-4 accent-[var(--accent)]"
      />
      <span>{t("options.embedThumbnail")}</span>
    </label>

    <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
      <input
        type="checkbox"
        bind:checked={options.subtitles}
        {disabled}
        class="h-4 w-4 accent-[var(--accent)]"
      />
      <span>{t("options.subtitles")}</span>
    </label>

    <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
      <input
        type="checkbox"
        bind:checked={options.write_description}
        {disabled}
        class="h-4 w-4 accent-[var(--accent)]"
      />
      <span>{t("options.writeDescription")}</span>
    </label>

    <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
      <input type="checkbox" bind:checked={options.embed_chapters} {disabled} class="h-4 w-4 accent-[var(--accent)]" />
      <span>{t("options.embedChapters")}</span>
    </label>
    <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
      <input type="checkbox" bind:checked={options.use_download_archive} {disabled} class="h-4 w-4 accent-[var(--accent)]" />
      <span>{t("options.skipArchived")}</span>
    </label>
  </div>

  {#if !compact}
    <div class="mt-3 border-t pt-2" style="border-color: var(--surface-0);">
      <button
        type="button"
        class="btn-ghost flex w-full items-center gap-2 py-1.5 text-xs font-semibold"
        aria-expanded={advancedOpen}
        onclick={() => (advancedOpen = !advancedOpen)}
      >
        <Icon name={advancedOpen ? "chevron-up" : "chevron-down"} size={14} />
        {t("options.advanced")}
        {#if activeCount}
          <span class="badge-accent rounded-full px-2 py-0.5 text-[11px]">{activeCount}</span>
        {/if}
      </button>
      {#if advancedOpen}
        <div class="pt-2">
          <AdvancedDownloadControls bind:options {disabled} />
        </div>
      {/if}
    </div>
  {/if}
</section>
