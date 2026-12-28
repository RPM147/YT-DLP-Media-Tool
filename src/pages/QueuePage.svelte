<script lang="ts">
  import { DEFAULT_OUTPUT_TEMPLATE, copyToClipboard, parseAppError, pickFile, saveFile, type PostQueueAction, type QueueItemStatus } from "../lib/api";
  import ErrorNotice from "../lib/components/ErrorNotice.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import { t, type TranslationKey } from "../lib/i18n/index.svelte";
  import {
    downloadsStore,
    queueStore,
    settingsStore,
    toastStore,
    uiStore,
  } from "../lib/stores";
  import { downloadWarnings } from "../lib/utils/downloadWarnings";
  import { formatBytes, formatClock, formatCountdown, formatSpeed } from "../lib/utils/format";

  /** Same limit as `queue/retry.rs`. */
  const MAX_AUTO_RETRIES = 3;

  let quickUrl = $state<string>("");
  let updatingAction = $state(false);
  const actions: PostQueueAction[] = ["none", "open_folder", "quit_app", "sleep_system"];

  async function changeAction(select: HTMLSelectElement) {
    updatingAction = true;
    await queueStore.setPostQueueAction(select.value as PostQueueAction);
    select.value = queueStore.postQueueAction;
    updatingAction = false;
  }

  let batchText = $state<string>("");
  let scheduleInput = $state<string>("");
  let showBatchDrawer = $state<boolean>(false);
  let confirmClearAll = $state<boolean>(false);
  let clearConfirmTimer: ReturnType<typeof setTimeout> | null = null;

  $effect(() => {
    return () => {
      if (clearConfirmTimer) clearTimeout(clearConfirmTimer);
    };
  });

  async function enqueueSingle() {
    const trimmed = quickUrl.trim();
    if (!trimmed) return;
    const opts = downloadsStore.buildRoutedOptionsForUrl(trimmed);
    const added = await queueStore.addItem({ url: trimmed, options: opts });
    if (added) {
      quickUrl = "";
    }
  }

  async function importBatchText() {
    if (!batchText.trim()) return;
    const opts = downloadsStore.buildBatchOptions();
    const res = await queueStore.importText(batchText, opts);
    if (res && res.added_items.length > 0) {
      batchText = "";
    }
  }

  function textFilters() {
    return [{ name: t("queue.textList"), extensions: ["txt"] }];
  }

  async function exportBatchFile() {
    try {
      const path = await saveFile(t("queue.exportFile"), textFilters(), "queue-export.txt");
      if (path) await queueStore.exportPendingToFile(path);
    } catch (err) {
      toastStore.error(t("queue.exportFailed", { error: parseAppError(err).message }));
    }
  }

  async function importBatchFile() {
    const picked = await pickFile(t("queue.importFile"), textFilters());
    if (!picked) return;
    const opts = downloadsStore.buildBatchOptions();
    await queueStore.importFile(picked, opts);
  }

  async function applySchedule() {
    if (!scheduleInput.trim()) return;
    const res = await queueStore.scheduleAt(scheduleInput.trim());
    if (res?.active) {
      scheduleInput = "";
    }
  }

  function applyRelativePreset(minutesAhead: number) {
    const target = new Date(Date.now() + minutesAhead * 60_000);
    const yyyy = target.getFullYear();
    const mm = String(target.getMonth() + 1).padStart(2, "0");
    const dd = String(target.getDate()).padStart(2, "0");
    const hh = String(target.getHours()).padStart(2, "0");
    const min = String(target.getMinutes()).padStart(2, "0");
    scheduleInput = `${yyyy}-${mm}-${dd} ${hh}:${min}`;
  }

  async function updateMaxConcurrent(value: number) {
    const clamped = Math.min(4, Math.max(1, value));
    await settingsStore.updatePartial({ max_concurrent_downloads: clamped }, { silent: true });
    void queueStore.refresh();
  }

  async function handleClearAll() {
    if (!confirmClearAll) {
      confirmClearAll = true;
      if (clearConfirmTimer) clearTimeout(clearConfirmTimer);
      clearConfirmTimer = setTimeout(() => {
        confirmClearAll = false;
        clearConfirmTimer = null;
      }, 3000);
      return;
    }
    if (clearConfirmTimer) {
      clearTimeout(clearConfirmTimer);
      clearConfirmTimer = null;
    }
    confirmClearAll = false;
    await queueStore.clear(false);
  }

  async function copyUrl(url: string) {
    if (await copyToClipboard(url)) {
      toastStore.info(t("common.copied"));
    }
  }

  function statusBadgeClass(status: QueueItemStatus): string {
    switch (status) {
      case "downloading":
        return "badge-accent";
      case "done":
        return "badge-green";
      case "error":
        return "badge-red";
      case "cancelled":
        return "badge-yellow";
      default:
        return "badge-muted";
    }
  }
</script>

<div class="mx-auto flex max-w-6xl flex-col gap-4 p-5 pb-10">
  <!-- Header & Controls -->
  <header class="flex flex-wrap items-center justify-between gap-3">
    <div>
      <h1 class="text-xl font-bold tracking-tight" style="color: var(--text-primary);">
        {t("queue.title")}
      </h1>
      <p class="mt-0.5 text-xs" style="color: var(--text-muted);">
        {t("queue.subtitle")}
      </p>
    </div>

    <div class="flex flex-wrap items-center gap-2">
      <!-- Parallel Workers Selector (1..4) -->
      <label
        class="panel-inset flex items-center gap-2 px-2.5 py-1.5 text-xs"
        style="color: var(--text-secondary);"
      >
        <span>{t("queue.parallelWorkersLabel")}:</span>
        <select
          aria-label={t("queue.parallelWorkersLabel")}
          class="rounded bg-transparent font-semibold outline-none"
          style="color: var(--accent);"
          value={settingsStore.data.max_concurrent_downloads}
          onchange={(e) =>
            void updateMaxConcurrent(Number((e.currentTarget as HTMLSelectElement).value))}
        >
          {#each [1, 2, 3, 4] as workers (workers)}
            <option value={workers} style="background-color: var(--bg-mantle); color: var(--text-primary);">
              {workers}
            </option>
          {/each}
        </select>
      </label>

      {#if queueStore.summary.running}
        <button
          type="button"
          onclick={() => void queueStore.stop()}
          class="btn-danger flex items-center gap-1.5 px-4 py-2 text-xs"
        >
          <Icon name="stop" size={14} />
          <span>{t("queue.stop")}</span>
        </button>
      {:else}
        <button
          type="button"
          disabled={queueStore.summary.queued === 0}
          onclick={() => void queueStore.start()}
          class="btn-primary flex items-center gap-1.5 px-4 py-2 text-xs"
        >
          <Icon name="play" size={14} />
          <span>{t("queue.start")}</span>
        </button>
      {/if}

      <button
        type="button"
        disabled={queueStore.summary.error + queueStore.summary.cancelled === 0}
        onclick={() => void queueStore.retryFailed()}
        class="btn-secondary flex items-center gap-1.5 px-3 py-2 text-xs"
      >
        <Icon name="refresh" size={13} />
        <span>{t("queue.retryFailed")}</span>
      </button>

      <button
        type="button"
        disabled={queueStore.summary.done + queueStore.summary.error + queueStore.summary.cancelled === 0}
        onclick={() => void queueStore.clear(true)}
        class="btn-secondary px-3 py-2 text-xs"
      >
        {t("queue.clearFinished")}
      </button>

      <button
        type="button"
        disabled={queueStore.items.length === 0}
        onclick={() => void handleClearAll()}
        class={confirmClearAll ? "btn-danger px-3 py-2 text-xs" : "btn-ghost px-3 py-2 text-xs"}
      >
        {confirmClearAll ? t("common.confirmClear") : t("queue.clearAll")}
      </button>
    </div>
  </header>

  <!-- Summary Progress & Counters -->
  <section class="panel-card space-y-3 p-4">
    <div class="flex flex-wrap items-center justify-between gap-2 text-xs">
      <div class="flex flex-wrap items-center gap-2">
        <span class="font-semibold" style="color: var(--text-secondary);">
          {t("queue.overallProgress")}
        </span>
        {#if queueStore.aggregateSpeedBytesPerSec > 0}
          <span class="badge-accent tabular-nums rounded-full px-2 py-0.5 text-[11px] font-semibold">
            {formatSpeed(queueStore.aggregateSpeedBytesPerSec)}
          </span>
        {/if}
      </div>

      <div class="tabular-nums flex flex-wrap items-center gap-3">
        <span style="color: var(--text-muted);">{t("queue.statTotal")}: <strong style="color: var(--text-primary);">{queueStore.summary.total}</strong></span>
        <span style="color: var(--text-muted);">{t("queue.statQueued")}: <strong style="color: var(--text-primary);">{queueStore.summary.queued}</strong></span>
        <span style="color: var(--accent);">{t("queue.statDownloading")}: <strong>{queueStore.summary.downloading}</strong></span>
        <span style="color: var(--green);">{t("queue.statDone")}: <strong>{queueStore.summary.done}</strong></span>
        <span style="color: var(--red);">{t("queue.statError")}: <strong>{queueStore.summary.error}</strong></span>
        <span style="color: var(--yellow);">{t("queue.statCancelled")}: <strong>{queueStore.summary.cancelled}</strong></span>
        <span class="font-bold" style="color: var(--accent);">
          {queueStore.summary.overall_progress_pct.toFixed(1)}%
        </span>
      </div>
    </div>

    <div class="h-2 w-full overflow-hidden rounded-full" style="background-color: var(--bg-crust);">
      <div
        class="h-full rounded-full transition-[width] duration-200"
        style={`width: ${Math.min(100, Math.max(0, queueStore.summary.overall_progress_pct))}%; background-color: var(--accent);`}
      ></div>
    </div>
  </section>

  <!-- Quick Enqueue, Batch Import & Scheduler Row -->
  <div class="grid grid-cols-1 gap-4 lg:grid-cols-3">
    <!-- Quick Enqueue + Batch Import -->
    <section class="panel-card space-y-3 p-4 lg:col-span-2">
      <form
        class="flex gap-2"
        onsubmit={(e) => {
          e.preventDefault();
          void enqueueSingle();
        }}
      >
        <input
          type="url"
          class="input-field min-w-0 flex-1 px-3 py-2 text-sm"
          placeholder={t("queue.quickAddPlaceholder")}
          bind:value={quickUrl}
        />
        <button
          type="submit"
          disabled={!quickUrl.trim()}
          class="btn-primary flex shrink-0 items-center gap-1.5 px-3.5 py-2 text-xs"
        >
          <Icon name="plus" size={14} />
          <span>{t("queue.quickAdd")}</span>
        </button>
      </form>

      <div class="flex flex-wrap items-center justify-between gap-2 text-xs">
        <div class="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onclick={() => {
              showBatchDrawer = !showBatchDrawer;
            }}
            class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
          >
            <Icon name="upload" size={13} />
            <span>{t("queue.batchImportTitle")}</span>
          </button>

          <button
            type="button"
            onclick={() => void importBatchFile()}
            class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
          >
            <Icon name="file" size={13} />
            <span>{t("queue.importFile")}</span>
          </button>

          <button
            type="button"
            disabled={!queueStore.items.some((item) => item.status !== "done")}
            onclick={() => void exportBatchFile()}
            class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
          >
            <Icon name="download" size={13} />
            <span>{t("queue.exportFile")}</span>
          </button>
        </div>
        <span class="text-[11px]" style="color: var(--text-muted);">
          {t("queue.dropHint")}
        </span>
      </div>

      {#if showBatchDrawer}
        <div class="panel-inset space-y-2 p-3">
          <textarea
            rows="4"
            class="input-field w-full resize-y p-2.5 font-mono text-xs"
            placeholder={t("queue.batchTextareaPlaceholder")}
            bind:value={batchText}
          ></textarea>
          <div class="flex justify-end gap-2">
            <button
              type="button"
              onclick={() => {
                batchText = "";
                showBatchDrawer = false;
              }}
              class="btn-ghost px-3 py-1.5 text-xs"
            >
              {t("common.cancel")}
            </button>
            <button
              type="button"
              disabled={!batchText.trim()}
              onclick={() => void importBatchText()}
              class="btn-primary px-3.5 py-1.5 text-xs"
            >
              {t("queue.importText")}
            </button>
          </div>
        </div>
      {/if}
    </section>

    <!-- Scheduler Panel -->
    <section class="panel-card flex flex-col justify-between gap-3 p-4">
      <div class="flex items-center gap-2">
        <span style="color: var(--accent);">
          <Icon name="calendar" size={15} />
        </span>
        <h2 class="text-sm font-semibold" style="color: var(--text-primary);">
          {t("queue.schedulerTitle")}
        </h2>
      </div>

      {#if queueStore.schedule.active}
        <div class="panel-inset space-y-2 p-3 text-xs">
          <div class="font-semibold" style="color: var(--accent);">
            {t("queue.scheduledFor", {
              time: queueStore.schedule.display_local ?? queueStore.schedule.raw_input ?? "",
            })}
          </div>
          {#if queueStore.schedule.remaining_seconds != null}
            <div class="tabular-nums text-sm font-bold" style="color: var(--text-primary);">
              {t("queue.startsIn", {
                countdown: formatCountdown(queueStore.schedule.remaining_seconds),
              })}
            </div>
          {/if}
          <button
            type="button"
            onclick={() => void queueStore.cancelSchedule()}
            class="btn-danger w-full py-1.5 text-xs"
          >
            {t("queue.cancelSchedule")}
          </button>
        </div>
      {:else}
        <div class="space-y-2">
          <form
            class="flex gap-2"
            onsubmit={(e) => {
              e.preventDefault();
              void applySchedule();
            }}
          >
            <input
              type="text"
              class="input-field tabular-nums min-w-0 flex-1 px-2.5 py-1.5 text-xs"
              placeholder={t("queue.schedulerPlaceholder")}
              bind:value={scheduleInput}
            />
            <button
              type="submit"
              disabled={!scheduleInput.trim()}
              class="btn-primary shrink-0 px-3 py-1.5 text-xs"
            >
              {t("queue.scheduleStart")}
            </button>
          </form>

          <div class="flex flex-wrap gap-1.5 text-[11px]">
            <button
              type="button"
              onclick={() => applyRelativePreset(15)}
              class="btn-secondary px-2 py-0.5 text-[11px]"
            >
              +15m
            </button>
            <button
              type="button"
              onclick={() => applyRelativePreset(60)}
              class="btn-secondary px-2 py-0.5 text-[11px]"
            >
              +1h
            </button>
            <button
              type="button"
              onclick={() => {
                scheduleInput = "02:00";
              }}
              class="btn-secondary px-2 py-0.5 text-[11px]"
            >
              02:00
            </button>
          </div>
        </div>
      {/if}
      <div class="mt-3 space-y-1.5 border-t pt-3 text-xs" style="border-color: var(--surface-0)">
        <label class="flex flex-wrap items-center justify-between gap-2 font-semibold">
          {t("queue.whenFinished")}
          <select class="input-field min-w-0 px-2 py-1.5 font-normal" value={queueStore.postQueueAction}
            disabled={updatingAction || queueStore.postQueueCountdown.active}
            onchange={(event) => void changeAction(event.currentTarget)}>
            {#each actions as action (action)}
              <option value={action}>{t(`queue.action.${action}`)}</option>
            {/each}
          </select>
          {#if queueStore.postQueueCountdown.waiting}
            <span class="badge-yellow rounded-full px-2 py-1">{t("queue.waiting")}</span>
          {/if}
        </label>
        <p class="text-[11px]" style="color: var(--text-muted)">{t("queue.oneShot")}</p>
        {#if queueStore.postQueueCountdown.active}
          <span class="badge-yellow inline-block rounded-full px-2 py-1">
            {t("queue.countdown")} · {t("queue.seconds", { seconds: queueStore.postQueueCountdown.remaining_seconds })}
          </span>
        {/if}
      </div>
    </section>
  </div>

  {#if queueStore.waitingForSpace.size > 0}
    <div role="status" class="panel-card p-3.5 text-xs" style="color: var(--yellow);">
      {t("queue.spaceBanner", { limit: settingsStore.data.min_free_space_gb })}
    </div>
  {/if}

  <!-- Queue Items List -->
  <section class="space-y-2.5">
    {#if queueStore.items.length === 0}
      <div class="panel-card flex flex-col items-center justify-center px-6 py-14 text-center">
        <div
          class="mb-3 flex h-12 w-12 items-center justify-center rounded-2xl"
          style="background-color: var(--surface-0); color: var(--text-muted);"
        >
          <Icon name="queue" size={22} />
        </div>
        <h3 class="text-sm font-semibold" style="color: var(--text-primary);">
          {t("queue.emptyTitle")}
        </h3>
        <p class="mt-1 max-w-md text-xs" style="color: var(--text-muted);">
          {t("queue.emptyDesc")}
        </p>
      </div>
    {:else}
      {#each queueStore.items as item, idx (item.id)}
        {@const held = item.status === "queued" && queueStore.waitingForSpace.has(item.id)}
        {@const tel = queueStore.telemetry[item.id]}
        {@const opts = item.options}
        {@const action = item.status === "queued" ? t("common.pause")
          : item.status === "downloading" ? t("common.cancel")
          : item.status === "cancelled" ? t("common.resume") : t("common.retry")}
        <article
          class="panel-card space-y-2.5 p-3.5"
          style={item.status === "downloading"
            ? "border-color: rgba(var(--accent-rgb), 0.45);"
            : ""}
        >
          <div class="flex flex-wrap items-start justify-between gap-2">
            <div class="min-w-0 flex-1">
              <div class="flex flex-wrap items-center gap-2">
                <span class={`rounded-full px-2 py-0.5 text-[11px] font-semibold ${statusBadgeClass(item.status)}`}>
                  {held ? t("queue.waitingForSpace") : t(`queue.status.${item.status}` as TranslationKey)}
                </span>
                {#if opts.subtitle_only}
                  <span class="badge-accent rounded px-1.5 py-0.5 text-[10px]">{t("options.subtitleOnly")}</span>
                {:else}
                  <span class="badge-muted rounded px-1.5 py-0.5 text-[10px] uppercase">{opts.format}</span>
                  <span class="badge-muted rounded px-1.5 py-0.5 text-[10px]">{opts.quality}</span>
                {/if}
                {#if (opts.subtitles || opts.subtitle_only) && opts.subtitle_format}
                  <span class="badge-muted rounded px-1.5 py-0.5 text-[10px]">{opts.subtitle_format.toUpperCase()}</span>
                {/if}
                {#if !opts.subtitle_only && opts.subtitles && opts.subtitle_embed}
                  <span class="badge-accent rounded px-1.5 py-0.5 text-[10px]">{t("queue.embedSubs")}</span>
                {/if}
                <h3 class="min-w-0 max-w-full truncate text-sm font-semibold" style="color: var(--text-primary);">
                  {item.title || item.url}
                </h3>
              </div>
              <p class="mt-0.5 truncate text-xs" style="color: var(--text-muted);">
                {item.url}
              </p>
              <div class="mt-1.5 flex flex-wrap items-center gap-1.5 text-[11px]" style="color: var(--text-secondary);">
                <button
                  type="button"
                  class="flex min-w-0 max-w-full cursor-pointer items-center gap-1 hover:underline"
                  title={opts.output_dir}
                  onclick={() => void uiStore.openPath(opts.output_dir)}
                >
                  <Icon name="folder" size={13} />
                  <span class="truncate font-mono">{opts.output_dir}</span>
                </button>
                {#if !opts.subtitle_only && opts.quality === "Audio Only"}
                  <span class="badge-muted rounded px-1.5 py-0.5">
                    {opts.audio_quality === "best" ? t("options.audioBest") : `${opts.audio_quality} kbps`}
                  </span>
                {/if}
                {#if !opts.subtitle_only && opts.custom_format}
                  <span class="badge-accent break-all rounded px-1.5 py-0.5">{t("queue.stream", { selector: opts.custom_format })}</span>
                {/if}
                {#if opts.use_download_archive}
                  <span class="badge-muted rounded px-1.5 py-0.5">{t("queue.archive")}</span>
                {/if}
                {#if opts.output_template && opts.output_template !== DEFAULT_OUTPUT_TEMPLATE}
                  <span class="badge-muted rounded px-1.5 py-0.5" title={opts.output_template}>{t("queue.template")}</span>
                {/if}
                {#if opts.rate_limit}
                  <span class="badge-muted rounded px-1.5 py-0.5">{opts.rate_limit}/s</span>
                {/if}
                {#if opts.proxy_url}
                  <span class="badge-muted rounded px-1.5 py-0.5">{t("queue.proxy")}</span>
                {/if}
                {#if !opts.subtitle_only && opts.embed_chapters}
                  <span class="badge-muted rounded px-1.5 py-0.5">{t("queue.chapters")}</span>
                {/if}
                {#if opts.sponsorblock_mode === "mark" || opts.sponsorblock_mode === "remove"}
                  <span class="badge-muted rounded px-1.5 py-0.5">SponsorBlock · {t(`options.mode.${opts.sponsorblock_mode}`)}</span>
                {/if}
              </div>
            </div>

            <!-- Item Actions -->
            <div class="flex shrink-0 items-center gap-1">
              <button
                type="button"
                disabled={idx === 0}
                onclick={() => void queueStore.moveItem(item.id, "up")}
                title={t("common.moveUp")}
                aria-label={t("common.moveUp")}
                class="btn-ghost p-1.5"
              >
                <Icon name="chevron-up" size={14} />
              </button>
              <button
                type="button"
                disabled={idx === queueStore.items.length - 1}
                onclick={() => void queueStore.moveItem(item.id, "down")}
                title={t("common.moveDown")}
                aria-label={t("common.moveDown")}
                class="btn-ghost p-1.5"
              >
                <Icon name="chevron-down" size={14} />
              </button>

              {#if held}
                <button type="button" class="btn-secondary px-2.5 py-1 text-xs"
                  onclick={() => void queueStore.releaseItem(item.id)}>
                  {t("queue.downloadAnyway")}
                </button>
              {/if}
              {#if item.status === "downloading" || item.status === "queued"}
                <button
                  type="button"
                  onclick={() => void queueStore.cancelItem(item.id)}
                  title={action}
                  class={`${item.status === "queued" ? "btn-secondary" : "btn-danger"} flex items-center gap-1 px-2.5 py-1 text-xs`}
                >
                  <Icon name="stop" size={12} />
                  <span>{action}</span>
                </button>
              {:else}
                <button
                  type="button"
                  onclick={() => void queueStore.retryItem(item.id)}
                  title={action}
                  class="btn-secondary flex items-center gap-1 px-2.5 py-1 text-xs"
                >
                  <Icon name={item.status === "cancelled" ? "play" : "refresh"} size={12} />
                  <span>{action}</span>
                </button>
              {/if}

              <button
                type="button"
                onclick={() => void copyUrl(item.url)}
                title={t("common.copyUrl")}
                aria-label={t("common.copyUrl")}
                class="btn-ghost p-1.5"
              >
                <Icon name="copy" size={14} />
              </button>

              <button
                type="button"
                onclick={() => void queueStore.removeItem(item.id)}
                title={t("common.remove")}
                aria-label={t("common.remove")}
                class="btn-ghost p-1.5"
                style="color: var(--red);"
              >
                <Icon name="trash" size={14} />
              </button>
            </div>
          </div>

          <!-- Per-item progress bar & telemetry -->
          {#if item.status === "downloading" || item.progress_pct > 0}
            <div class="space-y-1">
              <div class="tabular-nums flex flex-wrap items-center justify-between gap-2 text-[11px]" style="color: var(--text-secondary);">
                <div class="flex flex-wrap items-center gap-3">
                  {#if tel?.postProcessMessage}
                    <span style="color: var(--sapphire);">{tel.postProcessMessage}</span>
                  {:else}
                    {#if tel?.speedText}
                      <span style="color: var(--accent);">{tel.speedText}</span>
                    {/if}
                    {#if tel?.etaText}
                      <span>{t("download.eta")}: {tel.etaText}</span>
                    {/if}
                    {#if tel && tel.downloadedBytes > 0}
                      <span>
                        {formatBytes(tel.downloadedBytes)}
                        {#if tel.totalBytes}
                          / {formatBytes(tel.totalBytes)}
                        {/if}
                      </span>
                    {/if}
                    {#if tel?.fragmentIndex != null && tel?.fragmentCount != null}
                      <span>{t("download.fragments")}: {tel.fragmentIndex}/{tel.fragmentCount}</span>
                    {/if}
                  {/if}
                </div>
                <span class="font-semibold" style="color: var(--text-primary);">
                  {item.progress_pct.toFixed(1)}%
                </span>
              </div>

              <div class="h-1.5 w-full overflow-hidden rounded-full" style="background-color: var(--bg-crust);">
                {#if tel?.postProcessStage}
                  <div
                    class="animate-indeterminate h-full w-1/3 rounded-full"
                    style="background-color: var(--sapphire);"
                  ></div>
                {:else}
                  <div
                    class="h-full rounded-full transition-[width] duration-150"
                    style={`width: ${Math.min(100, Math.max(0, item.progress_pct))}%; background-color: ${item.status === "done" ? "var(--green)" : item.status === "error" ? "var(--red)" : "var(--accent)"};`}
                  ></div>
                {/if}
              </div>
            </div>
          {/if}

          {#if item.status === "done" && (item.failed_count || item.existing_file_count)}
            <div class="text-xs" style="color: var(--yellow);">{downloadWarnings(item)}</div>
          {/if}
          {#if !held && item.retry_at && item.status === "queued" && queueStore.summary.running}
            <div class="flex flex-wrap items-center justify-between gap-2 text-xs" style="color: var(--yellow);">
              <span class="flex items-center gap-1.5">
                <Icon name="refresh" size={13} />
                {t("queue.retryAt", { time: formatClock(item.retry_at), attempt: item.retry_count ?? 1, total: MAX_AUTO_RETRIES })}
              </span>
              <button type="button" class="btn-secondary px-2.5 py-1 text-xs" onclick={() => void queueStore.retryItem(item.id)}>
                {t("queue.retryNow")}
              </button>
            </div>
          {/if}
          {#if item.error_msg}
            <ErrorNotice
              message={item.error_msg}
              itemCookies={item.options.cookie_source}
              onRetryWithCookies={() => queueStore.retryWithSelectedCookies(item)}
            />
          {/if}
        </article>
      {/each}
    {/if}
  </section>
</div>
