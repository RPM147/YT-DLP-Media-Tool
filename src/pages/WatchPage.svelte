<script lang="ts">
  import type { Watch, WatchVideo, WatchVideoAction } from "../lib/api";
  import ErrorNotice from "../lib/components/ErrorNotice.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import { t } from "../lib/i18n/index.svelte";
  import { queueStore, settingsStore, transcriptsStore, watchesStore } from "../lib/stores";
  import { formatDuration, formatIsoTimestamp } from "../lib/utils/format";
  import { watchErrorText } from "../lib/utils/watch";

  const INTERVALS = [1, 3, 6, 12, 24];

  let url = $state("");
  let selected = $state.raw<ReadonlySet<string>>(new Set());
  let removingId = $state<string | null>(null);

  const key = (video: WatchVideo) => `${video.watch_id}/${video.video_id}`;
  let titles = $derived(new Map(watchesStore.watches.map((watch) => [watch.id, watch.title])));
  // Videos leave the list when they are handled, and the selection follows.
  let chosen = $derived(watchesStore.videos.filter((video) => selected.has(key(video))));
  let toDownload = $derived(chosen.filter((video) => video.wants_video));
  let toTranscribe = $derived(chosen.filter((video) => video.wants_transcript));
  let allSelected = $derived(chosen.length > 0 && chosen.length === watchesStore.videos.length);

  let automatic = $derived(
    watchesStore.watches.filter((watch) => watch.enabled && watch.config.action === "download")
  );
  let downloadsWait = $derived(automatic.some((watch) => watch.config.target !== "transcript") &&
    !queueStore.summary.running && queueStore.summary.queued > queueStore.waitingForSpace.size);
  let transcriptsWait = $derived(automatic.some((watch) => watch.config.target !== "video") &&
    !transcriptsStore.summary.running && transcriptsStore.summary.queued > 0);

  function follow(event: SubmitEvent) {
    event.preventDefault();
    if (!url.trim()) return;
    watchesStore.openAdd(url);
    url = "";
  }

  function toggle(video: WatchVideo) {
    const next = new Set(selected);
    if (!next.delete(key(video))) next.add(key(video));
    selected = next;
  }

  function handle(videos: WatchVideo[], action: WatchVideoAction) {
    void watchesStore.handle(videos, action);
  }

  function remove(watch: Watch) {
    if (removingId !== watch.id) {
      removingId = watch.id;
      return;
    }
    removingId = null;
    void watchesStore.remove(watch);
  }
</script>

<div class="mx-auto flex max-w-6xl flex-col gap-4 p-5 pb-10">
  <header>
    <h1 class="text-xl font-bold tracking-tight" style="color: var(--text-primary);">{t("watch.title")}</h1>
    <p class="mt-0.5 text-xs" style="color: var(--text-muted);">{t("watch.subtitle")}</p>
  </header>

  <section class="panel-card space-y-3 p-4">
    <form class="flex flex-wrap gap-2" onsubmit={follow}>
      <input type="url" class="input-field min-w-60 flex-1 px-3.5 py-2.5 text-sm" aria-label={t("watch.url")}
        placeholder={t("watch.urlPlaceholder")} bind:value={url} />
      <button type="submit" class="btn-primary flex items-center gap-2 px-5 py-2.5 text-sm" disabled={!url.trim()}>
        <Icon name="plus" size={15} />
        <span>{t("watch.follow")}</span>
      </button>
    </form>
    <div class="flex flex-wrap items-center justify-between gap-2 text-xs" style="color: var(--text-secondary);">
      <label class="flex flex-wrap items-center gap-2">
        <span>{t("watch.interval")}</span>
        <select class="input-field px-2 py-1.5" disabled={settingsStore.saving}
          value={settingsStore.data.watch_interval_hours}
          onchange={(event) => void settingsStore.updatePartial({ watch_interval_hours: Number(event.currentTarget.value) })}>
          {#each INTERVALS as hours (hours)}
            <option value={hours}>{t(hours === 1 ? "watch.everyHour" : "watch.everyHours", { hours })}</option>
          {/each}
        </select>
        <span style="color: var(--text-muted);">{t("watch.intervalDesc")}</span>
      </label>
      <button type="button" class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
        disabled={watchesStore.checking || !watchesStore.watches.some((watch) => watch.enabled)}
        onclick={() => void watchesStore.check()}>
        <Icon name="refresh" size={13} class={watchesStore.checking ? "animate-spin-smooth" : ""} />
        <span>{t("watch.checkAll")}</span>
      </button>
    </div>
  </section>

  {#if queueStore.waitingForSpace.size > 0}
    <div role="status" class="panel-card p-3.5 text-xs" style="color: var(--yellow);">
      {t("queue.spaceBanner", { limit: settingsStore.data.min_free_space_gb })}
    </div>
  {/if}

  {#each [
    { waits: downloadsWait, text: t("watch.downloadsWait"), start: () => queueStore.start() },
    { waits: transcriptsWait, text: t("watch.transcriptsWait"), start: () => transcriptsStore.startQueue() },
  ] as queue (queue.text)}
    {#if queue.waits}
      <div role="status" class="panel-card flex flex-wrap items-center justify-between gap-3 p-3.5 text-xs">
        <span class="min-w-0 flex-1" style="color: var(--yellow);">{queue.text}</span>
        <button type="button" class="btn-secondary px-3 py-1.5 text-xs" onclick={() => void queue.start()}>
          {t("queue.start")}
        </button>
      </div>
    {/if}
  {/each}

  {#if watchesStore.videos.length}
    <section class="panel-card space-y-3 p-4" aria-labelledby="watch-new-title">
      <div class="flex flex-wrap items-center gap-2 text-xs">
        <h2 id="watch-new-title" class="mr-auto text-sm font-semibold" style="color: var(--text-primary);">
          {t("watch.newVideos", { count: watchesStore.newCount })}
        </h2>
        <button type="button" class="btn-ghost px-2 py-1 text-xs"
          onclick={() => { selected = new Set(allSelected ? [] : watchesStore.videos.map(key)); }}>
          {t(allSelected ? "playlist.deselectAll" : "playlist.selectAll")}
        </button>
        {#if toDownload.length}
          <button type="button" class="btn-primary px-3 py-1.5 text-xs" disabled={watchesStore.busy}
            onclick={() => handle(toDownload, "download")}>{t("watch.downloadSelected", { count: toDownload.length })}</button>
        {/if}
        {#if toTranscribe.length}
          <button type="button" class="btn-secondary px-3 py-1.5 text-xs" disabled={watchesStore.busy}
            onclick={() => handle(toTranscribe, "transcript")}>{t("watch.transcriptSelected", { count: toTranscribe.length })}</button>
        {/if}
        {#if chosen.length}
          <button type="button" class="btn-secondary px-3 py-1.5 text-xs" disabled={watchesStore.busy}
            onclick={() => handle(chosen, "dismiss")}>{t("watch.dismissSelected", { count: chosen.length })}</button>
        {/if}
      </div>
      {#if watchesStore.newCount > watchesStore.videos.length}
        <p class="text-xs" style="color: var(--text-muted);">{t("watch.listLimited", { count: watchesStore.videos.length })}</p>
      {/if}
      <ul class="max-h-[28rem] space-y-1.5 overflow-y-auto">
        {#each watchesStore.videos as video (key(video))}
          <li class="flex items-center gap-3 rounded-xl border px-3 py-2"
            style="background-color: var(--bg-base); border-color: var(--surface-0);">
            <input type="checkbox" class="h-4 w-4 shrink-0 accent-[var(--accent)]" checked={selected.has(key(video))}
              aria-label={video.title} onchange={() => toggle(video)} />
            <div class="min-w-0 flex-1">
              <div class="truncate text-sm font-medium" style="color: var(--text-primary);" title={video.title}>{video.title}</div>
              <div class="truncate text-xs" style="color: var(--text-muted);">
                {titles.get(video.watch_id)}{video.duration ? ` · ${formatDuration(video.duration)}` : ""}
              </div>
            </div>
            {#if video.wants_video}
              <button type="button" class="btn-primary shrink-0 px-2.5 py-1 text-xs" disabled={watchesStore.busy}
                onclick={() => handle([video], "download")}>{t("watch.download")}</button>
            {/if}
            {#if video.wants_transcript}
              <button type="button" class="btn-secondary shrink-0 px-2.5 py-1 text-xs" disabled={watchesStore.busy}
                onclick={() => handle([video], "transcript")}>{t("watch.transcript")}</button>
            {/if}
            <button type="button" class="btn-ghost shrink-0 px-2 py-1 text-xs" disabled={watchesStore.busy}
              onclick={() => handle([video], "dismiss")}>{t("watch.dismiss")}</button>
          </li>
        {/each}
      </ul>
    </section>
  {/if}

  {#if watchesStore.watches.length}
    <section class="space-y-2.5" aria-label={t("watch.followed")}>
      <h2 class="text-sm font-semibold" style="color: var(--text-primary);">{t("watch.followed")}</h2>
      {#each watchesStore.watches as watch (watch.id)}
        {@const checking = watchesStore.checkingId === watch.id}
        <article class="panel-card space-y-2.5 p-3.5" class:opacity-70={!watch.enabled}>
          <div class="flex flex-wrap items-start justify-between gap-2">
            <div class="min-w-0 flex-1">
              <div class="flex flex-wrap items-center gap-2">
                <h3 class="min-w-0 max-w-full truncate text-sm font-semibold" style="color: var(--text-primary);">{watch.title}</h3>
                {#if watch.new_count}
                  <span class="badge-accent rounded-full px-2 py-0.5 text-[11px] font-semibold">{t("watch.newBadge", { count: watch.new_count })}</span>
                {/if}
                {#if !watch.enabled}
                  <span class="badge-muted rounded-full px-2 py-0.5 text-[11px]">{t("watch.paused")}</span>
                {/if}
              </div>
              <p class="mt-0.5 truncate text-xs" style="color: var(--text-muted);">{watch.url}</p>
              <div class="mt-1.5 flex flex-wrap items-center gap-1.5 text-[11px]" style="color: var(--text-secondary);">
                <span class="badge-muted rounded px-1.5 py-0.5">{t(`watch.target.${watch.config.target}`)}</span>
                <span class="badge-muted rounded px-1.5 py-0.5">{t(`watch.action.${watch.config.action}`)}</span>
                <span role="status">
                  {#if checking}
                    {t("watch.checking")}
                  {:else if watch.last_checked_at != null}
                    {t("watch.lastChecked", { time: formatIsoTimestamp(new Date(watch.last_checked_at).toISOString()) })}
                  {:else}
                    {t("watch.notChecked")}
                  {/if}
                </span>
              </div>
            </div>
            <div class="flex shrink-0 flex-wrap items-center gap-1">
              <button type="button" class="btn-secondary flex items-center gap-1 px-2.5 py-1 text-xs"
                disabled={watchesStore.checking} onclick={() => void watchesStore.check(watch.id)}>
                <Icon name="refresh" size={12} class={checking ? "animate-spin-smooth" : ""} />
                <span>{t("watch.checkNow")}</span>
              </button>
              <button type="button" class="btn-secondary px-2.5 py-1 text-xs" disabled={watchesStore.busy}
                onclick={() => void watchesStore.setEnabled(watch, !watch.enabled)}>
                {t(watch.enabled ? "common.pause" : "common.resume")}
              </button>
              <button type="button" class="btn-secondary px-2.5 py-1 text-xs" onclick={() => watchesStore.openEdit(watch)}>
                {t("watch.edit")}
              </button>
              <button type="button" class={`${removingId === watch.id ? "btn-danger" : "btn-ghost"} px-2.5 py-1 text-xs`}
                disabled={watchesStore.busy} onclick={() => remove(watch)}
                onblur={() => { if (removingId === watch.id) removingId = null; }}>
                {t(removingId === watch.id ? "common.confirmClear" : "watch.unfollow")}
              </button>
            </div>
          </div>
          {#if watch.last_error && !checking}
            {@const text = watchErrorText(watch.last_error)}
            {#if text}
              <p class="badge-red rounded-xl px-3.5 py-2.5 text-xs">{text}</p>
            {:else}
              <ErrorNotice
                message={watch.last_error}
                itemCookies={watch.config.options.cookie_source}
                onRetryWithCookies={() => watchesStore.retryWithSelectedCookies(watch)}
              />
            {/if}
          {/if}
        </article>
      {/each}
    </section>
  {:else}
    <div class="panel-card flex flex-col items-center justify-center px-6 py-14 text-center">
      <div class="mb-3 flex h-12 w-12 items-center justify-center rounded-2xl"
        style="background-color: var(--surface-0); color: var(--text-muted);">
        <Icon name="bell" size={22} />
      </div>
      <h3 class="text-sm font-semibold" style="color: var(--text-primary);">{t("watch.emptyTitle")}</h3>
      <p class="mt-1 max-w-md text-xs" style="color: var(--text-muted);">{t("watch.emptyDesc")}</p>
    </div>
  {/if}
</div>
