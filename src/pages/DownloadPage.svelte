<script lang="ts">
  import { downloadNotice } from "../lib/utils/downloadWarnings";
  import { builtinPresets } from "../lib/presets";
  import { readClipboardText } from "../lib/api";
  import ErrorNotice from "../lib/components/ErrorNotice.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import OptionsCard from "../lib/components/OptionsCard.svelte";
  import PresetBar from "../lib/components/PresetBar.svelte";
  import TimelineTrimmer from "../lib/components/TimelineTrimmer.svelte";
  import StreamPicker from "../lib/components/StreamPicker.svelte";
  import SpeedGraph from "../lib/components/SpeedGraph.svelte";
  import { t, type TranslationKey } from "../lib/i18n/index.svelte";
  import {
    settingsStore,
    downloadsStore,
    queueStore,
    transcriptsStore,
    uiStore, watchesStore
  } from "../lib/stores";
  import {
    formatBytes,
    formatDuration,
    formatSizeMb,
    formatUploadDate,
    formatViewCount,
    isStudioMediaPath,
    looksLikePlaylistUrl,
  } from "../lib/utils/format";

  let resultNotice = $derived(downloadNotice(downloadsStore.lastResult));
  // Multiple playlist entries can resolve to the same file. Show its actions once.
  let resultFiles = $derived.by(() => {
    const seen = new Set<string>();
    return downloadsStore.lastResult?.items.filter(({ file_path }) => {
      if (!file_path) return true;
      if (seen.has(file_path)) return false;
      seen.add(file_path);
      return true;
    }) ?? [];
  });
  let chapters = $derived(downloadsStore.videoInfo?.chapters ?? []);
  let effectiveDuration = $derived(chapters.reduce((max, c) => Math.max(max, c.end_time),
    downloadsStore.videoInfo?.duration || 0));

  let isPlaylistCandidate = $derived(
    Boolean(downloadsStore.videoInfo?.is_playlist) ||
      looksLikePlaylistUrl(downloadsStore.options.url)
  );

  let statusLabel = $derived(
    t(`download.status.${downloadsStore.status}` as TranslationKey)
  );

  let postProcessLabel = $derived.by(() => {
    if (!downloadsStore.postProcessStage) return downloadsStore.postProcessMessage;
    const key = `download.stage.${downloadsStore.postProcessStage}` as TranslationKey;
    return t(key);
  });

  async function pasteUrl() {
    const clip = await readClipboardText();
    if (clip.trim()) {
      downloadsStore.setUrl(clip.trim());
    }
  }

  async function addCurrentToQueue() {
    const opts = downloadsStore.buildCurrentOptions();
    if (!downloadsStore.validateUrl(opts.url)) return;
    await queueStore.addItem({
      url: opts.url,
      title: downloadsStore.videoInfo?.title ?? null,
      options: opts,
    });
  }

  function openInPlayer() {
    const url = downloadsStore.videoInfo?.webpage_url || downloadsStore.options.url.trim();
    if (url) uiStore.sendToPlayer(url, true);
  }

  function openInTranscripts() {
    const url = downloadsStore.videoInfo?.webpage_url || downloadsStore.options.url.trim();
    if (url) {
      transcriptsStore.setUrl(url);
      uiStore.navigate("transcripts");
    }
  }
</script>

<div class="mx-auto flex max-w-5xl flex-col gap-4 p-5 pb-10">
  <!-- Page Header -->
  <header class="flex flex-wrap items-center justify-between gap-3">
    <div>
      <h1 class="text-xl font-bold tracking-tight" style="color: var(--text-primary);">
        {t("download.title")}
      </h1>
      <p class="mt-0.5 text-xs" style="color: var(--text-muted);">
        {t("download.subtitle")}
      </p>
    </div>
  </header>

  <!-- URL Bar & Primary Actions -->
  <section class="panel-card p-4">
    <form
      class="flex flex-col gap-3"
      onsubmit={(e) => {
        e.preventDefault();
        if (!downloadsStore.isActive) {
          void downloadsStore.startDownload();
        }
      }}
    >
      <div class="flex flex-wrap gap-2">
        <input
          type="url"
          class="input-field min-w-60 flex-1 px-3.5 py-2.5 text-sm"
          placeholder={t("download.urlPlaceholder")}
          value={downloadsStore.options.url}
          oninput={(event) => downloadsStore.setUrl(event.currentTarget.value)}
          disabled={downloadsStore.isActive}
        />

        <button
          type="button"
          onclick={() => void pasteUrl()}
          disabled={downloadsStore.isActive}
          class="btn-secondary flex items-center gap-1.5 px-3 py-2 text-xs"
          title={t("common.paste")}
        >
          <Icon name="clipboard" size={14} />
          <span>{t("common.paste")}</span>
        </button>

        <button
          type="button"
          onclick={() => void downloadsStore.fetchInfo()}
          disabled={downloadsStore.fetchingInfo || downloadsStore.isActive || !downloadsStore.options.url.trim()}
          class="btn-secondary flex items-center gap-1.5 px-3.5 py-2 text-xs"
        >
          <Icon
            name={downloadsStore.fetchingInfo ? "refresh" : "search"}
            size={14}
            class={downloadsStore.fetchingInfo ? "animate-spin-smooth" : ""}
          />
          <span>{downloadsStore.fetchingInfo ? t("download.fetching") : t("download.fetchInfo")}</span>
        </button>
      </div>

      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onclick={() => void downloadsStore.openPlaylistSelector()}
            disabled={downloadsStore.isActive || !downloadsStore.options.url.trim()}
            class={isPlaylistCandidate
              ? "badge-accent flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-2 text-xs font-semibold transition-opacity hover:opacity-90 disabled:opacity-45"
              : "btn-secondary flex items-center gap-1.5 px-3 py-2 text-xs"}
          >
            <Icon name="playlist" size={14} />
            <span>{t("download.selectPlaylist")}</span>
          </button>

          <button
            type="button"
            onclick={() => void addCurrentToQueue()}
            disabled={!downloadsStore.options.url.trim()}
            class="btn-secondary flex items-center gap-1.5 px-3 py-2 text-xs"
          >
            <Icon name="plus" size={14} />
            <span>{t("download.addToQueue")}</span>
          </button>
        </div>

        <div class="flex items-center gap-2">
          {#if downloadsStore.isActive}
            <button
              type="button"
              onclick={() => void downloadsStore.cancelActiveDownload()}
              disabled={downloadsStore.cancelling}
              class="btn-danger flex items-center gap-1.5 px-4 py-2 text-xs"
            >
              <Icon name="stop" size={14} />
              <span>
                {downloadsStore.cancelling
                  ? t("download.cancelling")
                  : t("download.cancelDownload")}
              </span>
            </button>
          {:else}
            <button
              type="submit"
              disabled={!downloadsStore.options.url.trim()}
              class="btn-primary flex items-center gap-2 px-5 py-2.5 text-sm"
            >
              <Icon name="download" size={16} />
              <span>{t("download.startDownload")}</span>
            </button>
          {/if}
        </div>
      </div>
    </form>

    {#if downloadsStore.fetchError}
      <ErrorNotice class="mt-3" message={downloadsStore.fetchError} />
    {/if}
  </section>

  <!-- Video Info Preview Card -->
  {#if downloadsStore.videoInfo}
    {@const info = downloadsStore.videoInfo}
    <section class="panel-card flex flex-col gap-4 p-4 sm:flex-row">
      <div
        class="relative aspect-video w-full shrink-0 overflow-hidden rounded-xl sm:w-56"
        style="background-color: var(--bg-crust);"
      >
        {#if info.thumbnail}
          <img
            src={info.thumbnail}
            alt={info.title}
            draggable="false"
            class="h-full w-full object-cover"
          />
        {:else}
          <div class="flex h-full w-full items-center justify-center" style="color: var(--text-muted);">
            <Icon name="play" size={28} />
          </div>
        {/if}
        {#if info.duration != null}
          <span
            class="tabular-nums absolute right-2 bottom-2 rounded-md bg-black/80 px-1.5 py-0.5 text-[11px] font-semibold text-white"
          >
            {formatDuration(info.duration)}
          </span>
        {/if}
      </div>

      <div class="flex min-w-0 flex-1 flex-col justify-between gap-2">
        <div>
          <h3 class="line-clamp-2 text-base font-bold leading-snug" style="color: var(--text-primary);">
            {info.title}
          </h3>
          <div class="mt-1.5 flex flex-wrap items-center gap-2 text-xs" style="color: var(--text-secondary);">
            {#if info.uploader || info.channel}
              <span>{info.uploader || info.channel}</span>
            {/if}
            {#if info.view_count != null}
              <span>•</span>
              <span>{t("search.views", { count: formatViewCount(info.view_count) })}</span>
            {/if}
            {#if info.upload_date}
              <span>•</span>
              <span>{formatUploadDate(info.upload_date)}</span>
            {/if}
          </div>

          <div class="mt-2.5 flex flex-wrap gap-1.5">
            {#if info.is_playlist}
              <span class="badge-accent rounded-full px-2.5 py-0.5 text-[11px] font-semibold">
                {t("download.playlistBadge", { count: info.playlist_count ?? info.entries.length })}
              </span>
            {/if}
            {#if info.formats.length > 0}
              <span class="badge-muted rounded-full px-2.5 py-0.5 text-[11px]">
                {t("download.formatsBadge", { count: info.formats.length })}
              </span>
            {/if}
            {#if info.ext}
              <span class="badge-muted rounded-full px-2.5 py-0.5 text-[11px] uppercase">
                {info.ext}
              </span>
            {/if}
          </div>
        </div>

        <div class="flex flex-wrap gap-2 pt-1">
          {#if !info.is_playlist}
            <button
              type="button"
              onclick={openInPlayer}
              class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
            >
              <Icon name="play" size={13} />
              <span>{t("download.openInPlayer")}</span>
            </button>
          {/if}
          <button
            type="button"
            onclick={openInTranscripts}
            class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
          >
            <Icon name="transcripts" size={13} />
            <span>{t("download.openInTranscripts")}</span>
          </button>
          {#if info.is_playlist}
            <button
              type="button"
              onclick={() => watchesStore.openAdd(downloadsStore.options.url)}
              class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
            >
              <Icon name="bell" size={13} />
              <span>{t("watch.follow")}</span>
            </button>
          {/if}
        </div>
      </div>
    </section>
  {/if}

  {#if !downloadsStore.options.subtitle_only && downloadsStore.videoInfo && !downloadsStore.videoInfo.is_playlist && effectiveDuration > 0}
    <TimelineTrimmer duration={effectiveDuration} {chapters}
      bind:startTime={downloadsStore.options.start_time} bind:endTime={downloadsStore.options.end_time}
      disabled={downloadsStore.isActive} />
  {/if}

  {#if !downloadsStore.options.subtitle_only && downloadsStore.videoInfo && !downloadsStore.videoInfo.is_playlist && downloadsStore.videoInfo.formats.length}
    <StreamPicker />
  {/if}

  <PresetBar />
  {#if downloadsStore.appliedRoutingRule}
    {@const rule = downloadsStore.appliedRoutingRule.rule}
    {@const preset = [...builtinPresets(), ...settingsStore.data.download_presets].find(p => p.id === rule.preset_id)}
    <div class="badge-accent flex items-center gap-3 rounded-xl px-4 py-2 text-xs">
      <span role="status" class="min-w-0 flex-1 break-all">
        {t("routing.applied", { name: rule.name })}
        {#if rule.preset_id} · {preset?.name ?? rule.preset_id}{/if}
        {#if rule.output_dir} · {rule.output_dir}{/if}
      </span>
      <button class="btn-secondary px-3 py-1" disabled={downloadsStore.isActive}
        onclick={() => downloadsStore.undoAppliedRoutingRule()}>{t("routing.undo")}</button>
    </div>
  {/if}

  <OptionsCard bind:options={downloadsStore.options} disabled={downloadsStore.isActive}
    availableSubtitles={downloadsStore.videoInfo?.available_subtitles ?? []} />

  <!-- Live Progress + High-FPS SpeedGraph -->
  <section class="panel-card space-y-3.5 p-4">
    <div class="flex flex-wrap items-center justify-between gap-2">
      <div class="flex min-w-0 items-center gap-2">
        <span
          class="rounded-full px-2.5 py-0.5 text-xs font-semibold"
          class:badge-accent={downloadsStore.status === "downloading" || downloadsStore.status === "starting"}
          class:badge-sapphire={downloadsStore.status === "post_processing"}
          class:badge-green={downloadsStore.status === "completed"}
          class:badge-yellow={downloadsStore.status === "cancelled"}
          class:badge-red={downloadsStore.status === "error"}
          class:badge-muted={downloadsStore.status === "idle"}
        >
          {statusLabel}
        </span>

        {#if downloadsStore.status === "post_processing" && postProcessLabel}
          <span class="text-xs font-medium" style="color: var(--sapphire);">
            {postProcessLabel}
          </span>
        {:else if downloadsStore.filename}
          <span class="max-w-md truncate text-xs" style="color: var(--text-muted);">
            {downloadsStore.filename}
          </span>
        {/if}
      </div>

      <div class="tabular-nums flex flex-wrap items-center gap-3 text-xs" style="color: var(--text-secondary);">
        {#if downloadsStore.downloadedBytes > 0}
          <span>
            {t("download.downloaded")}:
            <strong style="color: var(--text-primary);">
              {formatBytes(downloadsStore.downloadedBytes)}
              {#if downloadsStore.totalBytes}
                / {formatBytes(downloadsStore.totalBytes)}
              {/if}
            </strong>
          </span>
        {/if}
        {#if downloadsStore.etaText}
          <span>
            {t("download.eta")}: <strong style="color: var(--text-primary);">{downloadsStore.etaText}</strong>
          </span>
        {/if}
        {#if downloadsStore.fragmentIndex != null && downloadsStore.fragmentCount != null}
          <span>
            {t("download.fragments")}:
            <strong style="color: var(--text-primary);">
              {downloadsStore.fragmentIndex}/{downloadsStore.fragmentCount}
            </strong>
          </span>
        {/if}
        <span class="font-bold" style="color: var(--accent);">
          {downloadsStore.percent.toFixed(1)}%
        </span>
      </div>
    </div>

    <!-- Progress Bar -->
    <div class="h-2.5 w-full overflow-hidden rounded-full" style="background-color: var(--bg-crust);">
      {#if downloadsStore.status === "post_processing" || downloadsStore.status === "starting"}
        <div
          class="animate-indeterminate h-full w-1/3 rounded-full"
          style="background-color: var(--sapphire);"
        ></div>
      {:else}
        <div
          class="h-full rounded-full transition-[width] duration-150"
          style={`width: ${Math.min(100, Math.max(0, downloadsStore.percent))}%; background-color: ${downloadsStore.status === "error" ? "var(--red)" : downloadsStore.status === "completed" ? "var(--green)" : "var(--accent)"};`}
        ></div>
      {/if}
    </div>

    {#if downloadsStore.errorMessage}
      <ErrorNotice message={downloadsStore.errorMessage} />
    {/if}

    <SpeedGraph samples={downloadsStore.speedSamples} active={downloadsStore.status === "downloading"} />

    {#if resultNotice}
      <div class="panel-inset p-3 text-xs" role="status" style="color: var(--yellow);">{resultNotice}</div>
    {:else if downloadsStore.lastResult && !downloadsStore.lastResult.items.length && downloadsStore.lastResult.skipped_archive_count > 0}
      <div class="panel-inset p-3 text-xs" role="status" style="color: var(--sapphire);">
        {t("download.skippedArchiveNotice", { count: downloadsStore.lastResult.skipped_archive_count })}
      </div>
    {/if}
    {#if downloadsStore.lastResult && resultFiles.length > 0}
      <div class="panel-inset space-y-2 p-3">
        <div class="text-xs font-semibold" style="color: var(--green);">
          {t(downloadsStore.lastResult.existing_file_count ? "download.resultFiles" : "download.completedFiles")}
        </div>
        {#each resultFiles as file, i (`${file.file_path ?? file.title}-${i}`)}
          <div class="flex flex-wrap items-center justify-between gap-2 text-xs">
            <div class="min-w-0 flex-1">
              <div class="truncate font-medium" style="color: var(--text-primary);">
                {file.title}
              </div>
              <div class="truncate text-[11px]" style="color: var(--text-muted);">
                {file.ext.toUpperCase()} • {formatSizeMb(file.size_mb)} • {file.file_path ?? file.output_dir}
              </div>
            </div>
            <div class="flex items-center gap-1.5">
              {#if file.file_path && isStudioMediaPath(file.file_path)}
                <button type="button" class="btn-secondary flex items-center gap-1 px-2 py-1 text-xs"
                  onclick={() => uiStore.sendToStudio(file.file_path!)}>
                  <Icon name="scissors" size={13} /> {t("studio.open")}
                </button>
              {/if}
              {#if file.file_path}
                <button
                  type="button"
                  onclick={() => void uiStore.openPath(file.file_path!)}
                  class="btn-secondary flex items-center gap-1 px-2.5 py-1 text-xs"
                >
                  <Icon name="external" size={12} />
                  <span>{t("common.openFile")}</span>
                </button>
                <button
                  type="button"
                  onclick={() => void uiStore.revealPath(file.file_path!)}
                  class="btn-secondary flex items-center gap-1 px-2.5 py-1 text-xs"
                >
                  <Icon name="folder-open" size={12} />
                  <span>{t("common.revealInFolder")}</span>
                </button>
              {:else if file.output_dir}
                <button
                  type="button"
                  onclick={() => void uiStore.openPath(file.output_dir)}
                  class="btn-secondary flex items-center gap-1 px-2.5 py-1 text-xs"
                >
                  <Icon name="folder-open" size={12} />
                  <span>{t("common.openFolder")}</span>
                </button>
              {/if}
            </div>
          </div>
        {/each}
      </div>
    {/if}
  </section>
</div>
