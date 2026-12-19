<script lang="ts">
  import { untrack } from "svelte";
  import { pickDirectory, pickFile, STUDIO_MEDIA_EXTENSIONS } from "../lib/api";
  import Icon from "../lib/components/Icon.svelte";
  import { t, type TranslationKey } from "../lib/i18n/index.svelte";
  import { studioStore as studio, uiStore } from "../lib/stores";
  import { formatBytes, formatSecondsTimestamp } from "../lib/utils/format";
  import { TARGET_MB_PRESETS } from "../lib/utils/studio";

  const stages: Record<string, TranslationKey> = {
    chapter_split: "studio.splitting", compress_pass1: "studio.pass1",
    compress_pass2: "studio.pass2", compress_hw: "studio.hardware",
  };
  let info = $derived(studio.probeInfo);
  let busy = $derived(studio.isActive);
  let plan = $derived(studio.estimate);

  $effect(() => {
    const req = uiStore.consumePendingStudioRequest();
    if (req) untrack(() => void studio.loadFile(req.path, req.tab));
  });

  $effect(() => {
    if (studio.activeTab === "compress" && !studio.encodersLoaded) void studio.refreshEncoders();
  });

  async function browse() {
    const path = await pickFile(t("studio.browse"), [
      { name: t("studio.media"), extensions: [...STUDIO_MEDIA_EXTENSIONS] },
    ]);
    if (path) await studio.loadFile(path);
  }

  async function chooseFolder(field: "splitOutputDir" | "compressOutputDir") {
    const path = await pickDirectory(t("studio.folder"), studio[field]);
    if (path) studio[field] = path;
  }
</script>

{#snippet folder(field: "splitOutputDir" | "compressOutputDir")}
  <div class="flex items-end gap-2">
    <label class="min-w-0 flex-1">{t("studio.folder")}
      <input class="input-field mt-1 w-full px-3 py-2" bind:value={studio[field]}
        placeholder={t("studio.sameFolder")} disabled={busy} />
    </label>
    <button type="button" class="btn-secondary px-3 py-2" onclick={() => void chooseFolder(field)}
      disabled={busy}>{t("common.browse")}</button>
  </div>
{/snippet}

<div class="mx-auto flex max-w-5xl flex-col gap-4 p-5 pb-10 text-sm">
  <header>
    <h1 class="text-xl font-bold tracking-tight">{t("studio.title")}</h1>
    <p class="mt-1 text-xs text-(--text-muted)">{t("studio.drop")}</p>
  </header>

  <section class="panel-card space-y-3 p-4">
    <div class="flex flex-wrap items-center gap-2">
      <button type="button" class="btn-primary flex items-center gap-2 px-3 py-2" disabled={busy}
        onclick={() => void browse()}><Icon name="folder-open" size={15} /> {t("studio.browse")}</button>
      <span class="min-w-32 flex-1 truncate text-xs text-(--text-muted)" title={studio.sourcePath}>
        {studio.sourcePath || t("studio.noFile")}
      </span>
      <button type="button" class="btn-secondary px-3 py-2" disabled={busy || studio.probing || !studio.sourcePath}
        onclick={() => void studio.loadFile(studio.sourcePath)}>{t("studio.reload")}</button>
    </div>
    {#if studio.probing}
      <p role="status">{t("studio.probing")}</p>
    {:else if studio.probeError}
      <p class="badge-red rounded-lg p-3" role="alert">{studio.probeError}</p>
    {:else if info}
      <div class="panel-inset flex flex-wrap items-center gap-2 p-3 text-xs">
        <strong class="mr-auto truncate text-sm">{info.file_name}</strong>
        <span>{formatBytes(info.size_bytes)}</span>
        <span class="badge-muted rounded px-2 py-1">{formatSecondsTimestamp(info.duration_seconds)}</span>
        {#if info.has_video}
          <span class="badge-accent rounded px-2 py-1">
            {#if info.width && info.height}{info.width}×{info.height}{/if}
            {info.video_codec?.toUpperCase() ?? t("studio.video")}
          </span>
        {:else}
          <span class="badge-yellow rounded px-2 py-1">{t("studio.audioOnly")}</span>
        {/if}
        {#if info.audio_codec}<span class="badge-muted rounded px-2 py-1">{info.audio_codec.toUpperCase()}</span>{/if}
        <span>{t("studio.chapters", { count: info.chapters.length })}</span>
      </div>
    {/if}
  </section>

  <div class="flex flex-wrap gap-2">
    {#each ["split", "compress"] as tab}
      <button type="button" aria-pressed={studio.activeTab === tab} disabled={busy}
        class={studio.activeTab === tab ? "btn-primary px-4 py-2" : "btn-secondary px-4 py-2"}
        onclick={() => studio.activeTab = tab === "split" ? "split" : "compress"}>
        {t(tab === "split" ? "studio.split" : "studio.compress")}
      </button>
    {/each}
  </div>

  {#if info && studio.activeTab === "split"}
    <section class="panel-card space-y-3 p-4 text-xs">
      {#if info.chapters.length}
        <div class="flex flex-wrap items-center gap-2">
          <h2 class="mr-auto text-sm font-semibold">{t("studio.lossless")}</h2>
          <button type="button" class="btn-secondary px-3 py-1.5" disabled={busy}
            onclick={() => studio.selectAllChapters()}>{t("playlist.selectAll")}</button>
          <button type="button" class="btn-secondary px-3 py-1.5" disabled={busy}
            onclick={() => studio.clearChapterSelection()}>{t("common.clear")}</button>
        </div>
        <div class="panel-inset max-h-72 divide-y divide-(--surface-0) overflow-auto">
          {#each info.chapters as chapter, index (index)}
            <label class="flex cursor-pointer items-center gap-3 p-3 hover:bg-(--surface-0)">
              <input type="checkbox" disabled={busy} checked={studio.selectedChapterIndices.includes(index)}
                onchange={() => studio.toggleChapter(index)} />
              <span class="flex-1 truncate" title={chapter.title}>{chapter.title}</span>
              <span class="tabular-nums text-(--text-muted)">{formatSecondsTimestamp(chapter.start_time, true)} – {formatSecondsTimestamp(chapter.end_time, true)}</span>
              <span class="badge-muted rounded px-2 py-1 tabular-nums">{formatSecondsTimestamp(chapter.end_time - chapter.start_time, true)}</span>
            </label>
          {/each}
        </div>
        {@render folder("splitOutputDir")}
        <button type="button" class="btn-primary flex items-center gap-2 px-4 py-2 text-sm"
          disabled={busy || !studio.selectedChapterIndices.length} onclick={() => void studio.runChapterSplit()}>
          <Icon name="scissors" size={15} /> {t("studio.runSplit")}
        </button>
      {:else}
        <p class="panel-inset p-5 text-center text-(--text-muted)">{t("studio.empty")}</p>
      {/if}
    </section>
  {:else if info}
    <section class="panel-card space-y-3 p-4 text-xs">
      {#if !info.has_video}
        <p class="badge-yellow rounded-lg p-3" role="alert">{t("studio.noVideo")}</p>
      {:else}
        <div class="flex flex-wrap items-end gap-2">
          {#each TARGET_MB_PRESETS as preset}
            <button type="button" disabled={busy} aria-pressed={studio.targetMb === preset.mb}
              class={studio.targetMb === preset.mb ? "btn-primary px-3 py-2" : "btn-secondary px-3 py-2"}
              onclick={() => studio.targetMb = preset.mb}>{t(preset.key, { mb: preset.mb })}</button>
          {/each}
          <label class="min-w-32 flex-1">{t("studio.target")}
            <input type="number" class="input-field mt-1 w-full px-3 py-2" min="0.5" max="10240" step="any"
              disabled={busy} bind:value={studio.targetMb} />
          </label>
        </div>
        <div class="grid gap-3 sm:grid-cols-3">
          <label>{t("studio.height")}
            <select class="input-field mt-1 w-full px-2 py-2" bind:value={studio.maxHeight} disabled={busy}>
              <option value={null}>{t("studio.original")}</option>
              {#each [1080, 720, 480, 360] as height}
                <option value={height}>{t("studio.resolution", { height })}</option>
              {/each}
            </select>
          </label>
          <label>{t("studio.audio")}
            <select class="input-field mt-1 w-full px-2 py-2" bind:value={studio.audioKbps} disabled={busy || !info.has_audio}>
              <option value={null}>{t("studio.auto")}</option>
              {#each [192, 128, 96, 64, 48, 32] as rate}
                <option value={rate}>{t("studio.rate", { rate })}</option>
              {/each}
            </select>
          </label>
          <label>{t("studio.encoder")}
            <select class="input-field mt-1 w-full px-2 py-2" disabled={busy} bind:value={studio.encoder}>
              {#each studio.encoders as encoder (encoder.id)}
                <option value={encoder.id}>{encoder.is_hardware ? encoder.label : t("studio.software")}</option>
              {/each}
            </select>
          </label>
        </div>
        {#if plan.ok}
          <p class="badge-accent rounded-lg p-3" role="status">{t("studio.plan", { video: plan.videoKbps, audio: plan.audioKbps })}</p>
        {:else}
          <p class="badge-red rounded-lg p-3" role="alert">{plan.reason === "too_small"
            ? t("studio.tooSmall", { min: plan.minMb.toFixed(1) }) : t("studio.invalid")}</p>
        {/if}
        <div class="grid gap-3 sm:grid-cols-2">
          {@render folder("compressOutputDir")}
          <label>{t("studio.filename")}
            <input class="input-field mt-1 w-full px-3 py-2" bind:value={studio.compressOutputName}
              disabled={busy} placeholder={t("studio.auto")} />
          </label>
        </div>
      {/if}
      <button type="button" class="btn-primary px-4 py-2 text-sm" disabled={busy || !info.has_video || !plan.ok}
        onclick={() => void studio.runCompress()}>{t("studio.runCompress")}</button>
    </section>
  {/if}

  {#if studio.hardwareFallbackSuggested}
    <div role="alert" class="badge-yellow flex flex-wrap items-center justify-between gap-2 rounded-lg p-3">
      {t("studio.fallback")}
      <button type="button" class="btn-secondary px-3 py-2" onclick={() => studio.switchToSoftwareEncoder()}>
        {t("studio.switch")}
      </button>
    </div>
  {/if}
  {#if studio.errorMessage}
    <p class="badge-red rounded-lg p-3" role="alert">{studio.errorMessage}</p>
  {:else if studio.status === "cancelled"}
    <p role="status" class="badge-muted rounded-lg p-3">{t("studio.cancelled")}</p>
  {:else if busy}
    <section class="panel-card space-y-3 p-4">
      <div class="flex flex-wrap items-center gap-3">
        <span class="badge-accent rounded-md px-2 py-1">{t(stages[studio.stage] ?? "studio.started")}</span>
        <strong>{Math.round(studio.percent)}%</strong>
        <span>{studio.speedText}</span>
        {#if studio.currentIndex}
          <span>{studio.currentIndex} / {studio.totalCount} · {studio.currentLabel}</span>
        {/if}
        <button type="button" class="btn-danger ml-auto px-3 py-2" disabled={studio.cancelling}
          onclick={() => void studio.cancelActiveJob()}>{t("common.cancel")}</button>
      </div>
      <progress class="h-2 w-full accent-(--accent)" max="100" value={studio.percent} aria-label={t("studio.progress")}></progress>
    </section>
  {:else if studio.lastResult}
    {@const result = studio.lastResult}
    {@const delta = result.input_size_bytes ? (result.total_output_bytes / result.input_size_bytes - 1) * 100 : null}
    <section class="panel-card space-y-3 p-4">
      <div class="flex flex-wrap items-center gap-3">
        <strong>{t("studio.completed")}</strong>
        <span>{formatBytes(result.input_size_bytes)} → {formatBytes(result.total_output_bytes)}</span>
        {#if delta !== null}
          <span class="badge-green rounded-md px-2 py-1">{delta > 0 ? "+" : ""}{delta.toFixed(1)}%</span>
        {/if}
        <button class="btn-secondary ml-auto px-3 py-2 text-xs" type="button"
          onclick={() => void uiStore.openPath(result.output_dir)}>{t("studio.openFolder")}</button>
      </div>
      <div class="panel-inset max-h-72 divide-y divide-(--surface-0) overflow-y-auto">
        {#each result.outputs as file (file.path)}
          <div class="flex flex-wrap items-center gap-2 p-3 text-xs">
            <span class="min-w-24 flex-1 truncate" title={file.path}>{file.file_name}</span>
            <span>{formatBytes(file.size_bytes)}</span>
            <button class="btn-secondary px-2 py-1" type="button" onclick={() => void uiStore.openPath(file.path)}>{t("common.openFile")}</button>
            <button class="btn-secondary px-2 py-1" type="button" onclick={() => void uiStore.revealPath(file.path)}>{t("common.revealInFolder")}</button>
          </div>
        {/each}
      </div>
    </section>
  {/if}
</div>
