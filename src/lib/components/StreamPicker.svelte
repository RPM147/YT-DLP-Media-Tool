<script lang="ts">
  import type { FormatOption } from "../api";
  import { t } from "../i18n/index.svelte";
  import { downloadsStore } from "../stores";
  import { formatBytes } from "../utils/format";
  import {
    audioLanguages, classifyStreams, codecFamily, composeSelector, containerHint,
    estimateStreamBytes, isStreamId, videoCodecs,
  } from "../utils/streams";
  import Icon from "./Icon.svelte";

  let expanded = $state(false);
  let codec = $state("");
  let language = $state("");
  let info = $derived(downloadsStore.videoInfo);
  let options = $derived(downloadsStore.options);
  let disabled = $derived(downloadsStore.isActive);
  let audioOnly = $derived(options.quality === "Audio Only");
  let groups = $derived(classifyStreams(info?.formats ?? []));
  let codecs = $derived(videoCodecs([...groups.videoOnly, ...groups.muxed]));
  let languages = $derived(audioLanguages(audioOnly ? groups.audioOnly : [...groups.audioOnly, ...groups.muxed]));

  // Derive selection from the actual options, including changes made outside this panel.
  let selector = $derived(options.custom_format ?? "");
  let ids = $derived(selector.split("+"));
  let video = $derived(groups.videoOnly.find((f) => !audioOnly && ids.length === 2 && f.format_id === ids[0]));
  let audio = $derived(groups.audioOnly.find((f) => f.format_id === (audioOnly ? selector : ids[1])));
  let muxed = $derived(groups.muxed.find((f) => !audioOnly && f.format_id === selector));
  let selected = $derived([muxed, video, audio].filter((f): f is FormatOption => !!f));
  let hint = $derived(containerHint(options.format, selected));
  let total = $derived.by(() => {
    if (!selected.length) return "";
    let sum = 0;
    let approximate = false;
    for (const stream of selected) {
      const size = estimateStreamBytes(stream, info?.duration);
      if (size.bytes == null) return t("streams.unknown");
      sum += size.bytes;
      approximate ||= size.approximate;
    }
    const size = sizeLabel(sum, approximate);
    return !audioOnly && !muxed && (!video || !audio) ? t("streams.partial", { size }) : size;
  });

  function sizeLabel(bytes: number | null, approximate: boolean) {
    if (bytes == null) return t("streams.unknown");
    const size = formatBytes(bytes);
    return approximate ? t("streams.approx", { size }) : size;
  }

  function details(f: FormatOption) {
    const hdr = f.dynamic_range && f.dynamic_range.trim().toUpperCase() !== "SDR"
      ? f.dynamic_range.trim() : null;
    return [
      f.height ? f.height + "p" : f.resolution,
      f.fps && t("streams.fps", { fps: f.fps }),
      hdr,
      codecFamily(f.vcodec), codecFamily(f.acodec), f.language, f.format_note,
      f.audio_channels && t("streams.channels", { count: f.audio_channels }),
    ].filter(Boolean).join(" · ");
  }

  type Kind = "video" | "audio" | "muxed";
  function choose(kind: Kind, id: string | null) {
    options.custom_format = composeSelector({
      audioOnly,
      muxed: kind === "muxed" ? id : null,
      video: kind === "video" ? id : video?.format_id,
      audio: kind === "audio" ? id : audio?.format_id,
    });
  }

  function matchesVideo(f: FormatOption) {
    return !codec || !codecs.includes(codec) || codecFamily(f.vcodec) === codec;
  }

  function matchesAudio(f: FormatOption) {
    return !language || languages.length < 2 || !languages.includes(language) || f.language?.trim() === language;
  }
</script>

{#snippet streamList(kind: Kind, formats: FormatOption[], current?: FormatOption)}
  <div class={["min-w-0 space-y-1.5", (kind === "muxed" || audioOnly) && "sm:col-span-2"]}>
    <h3 class="font-semibold">{t(`streams.${kind}`)}</h3>
    <div class="panel-inset max-h-56 space-y-1 overflow-y-auto p-1">
      {#if kind !== "muxed"}
        <button type="button" {disabled} class="stream-row" aria-pressed={!current && !muxed}
          onclick={() => choose(kind, null)}>{t("streams.auto")}</button>
      {/if}
      {#each formats as stream (stream.format_id)}
        {@const size = estimateStreamBytes(stream, info?.duration)}
        {@const rate = kind === "audio" ? stream.abr ?? stream.tbr : stream.tbr ?? stream.vbr}
        <button type="button" class="stream-row" disabled={disabled || !isStreamId(stream.format_id)}
          aria-pressed={current === stream} onclick={() => choose(kind, stream.format_id)}>
          <span class="min-w-0 break-words">
            <strong>{stream.format_id} · {stream.ext.toUpperCase()}</strong>
            <span class="block text-[11px]">{details(stream)}</span>
          </span>
          <span class="tabular-nums shrink-0 text-right text-[11px]">
            {sizeLabel(size.bytes, size.approximate)}
            {#if rate}<span class="block">{t("streams.bitrate", { rate: Math.round(rate) })}</span>{/if}
          </span>
        </button>
      {:else}
        <p class="p-2" style="color: var(--text-muted)">{t("streams.empty")}</p>
      {/each}
    </div>
  </div>
{/snippet}

<section class="panel-card p-3 text-xs">
  <button type="button" class="btn-ghost flex w-full flex-wrap items-center gap-2 p-1 font-semibold"
    aria-expanded={expanded} onclick={() => (expanded = !expanded)}>
    <Icon name={expanded ? "chevron-up" : "chevron-down"} size={14} />
    {t("streams.title")}
    <span class="ml-auto break-all rounded-full px-2.5 py-1" class:badge-accent={!!selector} class:badge-muted={!selector}>
      {selector ? [selector, total].filter(Boolean).join(" · ") : t("download.formatsBadge", { count: info?.formats.length ?? 0 })}
    </span>
  </button>
  {#if expanded}
    <div class="mt-3 space-y-3">
      <div class="panel-inset flex flex-wrap items-center gap-2 p-2">
        <span class="min-w-0 flex-1 break-words">
          {#if muxed}
            {t("streams.muxed")} · {details(muxed)}
          {:else}
            {#if !audioOnly}
              <span class="block">{t("streams.video")} · {video ? details(video) : t("streams.auto")}</span>
            {/if}
            {t("streams.audio")} · {audio ? details(audio) : t("streams.auto")}
          {/if}
        </span>
        <strong>{total}</strong>
        <button type="button" class="btn-secondary px-3 py-1.5" disabled={disabled || !selector}
          onclick={() => (options.custom_format = null)}>{t("streams.reset")}</button>
        {#if hint}<p class="w-full" style="color: var(--yellow)">{t(hint)}</p>{/if}
      </div>
      {#if !audioOnly && codecs.length}
        <div class="flex flex-wrap items-center gap-1.5">
          <span>{t("streams.codec")}</span>
          {#each ["", ...codecs] as family (family)}
            <button type="button" class="filter" aria-pressed={codec === family}
              onclick={() => (codec = family)}>{family || t("common.all")}</button>
          {/each}
        </div>
      {/if}
      {#if languages.length > 1}
        <div class="flex flex-wrap items-center gap-1.5">
          <span>{t("streams.language")}</span>
          {#each ["", ...languages] as lang (lang)}
            <button type="button" class="filter" aria-pressed={language === lang}
              onclick={() => (language = lang)}>{lang || t("common.all")}</button>
          {/each}
        </div>
      {/if}
      <div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
        {#if !audioOnly}
          {@render streamList("video", groups.videoOnly.filter(matchesVideo), video)}
        {/if}
        {@render streamList("audio", groups.audioOnly.filter(matchesAudio), audio)}
        {#if !audioOnly && groups.muxed.length}
          {@render streamList("muxed", groups.muxed.filter(matchesVideo).filter(matchesAudio), muxed)}
        {/if}
      </div>
    </div>
  {/if}
</section>

<style>
  .filter, .stream-row {
    cursor: pointer;
    border-radius: 0.5rem;
    padding: 0.35rem 0.6rem;
    color: var(--text-secondary);
    border: 1px solid var(--surface-0);
  }
  .stream-row {
    display: flex;
    width: 100%;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
    text-align: left;
    border-color: transparent;
  }
  button:hover:enabled, button[aria-pressed="true"] {
    color: var(--accent);
    background: rgba(var(--accent-rgb), 0.12);
    border-color: rgba(var(--accent-rgb), 0.35);
  }
  button:disabled {
    cursor: not-allowed;
    opacity: 0.55;
  }
</style>
