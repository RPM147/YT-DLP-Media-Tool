<script lang="ts">
  import {
    copyToClipboard,
    launchFfplay,
    parseAppError,
    type HistoryEntry,
  } from "../lib/api";
  import Icon from "../lib/components/Icon.svelte";
  import { t } from "../lib/i18n/index.svelte";
  import {
    downloadsStore,
    historyStore,
    queueStore,
    toastStore,
    uiStore,
  } from "../lib/stores";
  import { isStudioMediaPath, formatIsoTimestamp, formatSizeMb } from "../lib/utils/format";

  let confirmClear = $state<boolean>(false);
  let confirmRemoveId = $state<string | null>(null);
  let clearConfirmTimer: ReturnType<typeof setTimeout> | null = null;

  $effect(() => {
    return () => {
      if (clearConfirmTimer) clearTimeout(clearConfirmTimer);
    };
  });

  async function handleClear() {
    if (!confirmClear) {
      confirmClear = true;
      if (clearConfirmTimer) clearTimeout(clearConfirmTimer);
      clearConfirmTimer = setTimeout(() => {
        confirmClear = false;
        clearConfirmTimer = null;
      }, 3000);
      return;
    }
    if (clearConfirmTimer) {
      clearTimeout(clearConfirmTimer);
      clearConfirmTimer = null;
    }
    confirmClear = false;
    await historyStore.clear();
  }

  async function copyUrl(url: string) {
    if (await copyToClipboard(url)) {
      toastStore.info(t("common.copied"));
    }
  }

  async function queueAgain(entry: HistoryEntry) {
    const opts = downloadsStore.buildCurrentOptions(entry.url);
    await queueStore.addItem({
      url: entry.url,
      title: entry.title,
      options: opts,
    });
  }

  async function playLocalFile(entry: HistoryEntry) {
    const target = entry.file_path || entry.url;
    try {
      const launched = await launchFfplay({
        target,
        windowTitle: entry.title,
        isDirectStream: Boolean(entry.file_path),
      });
      toastStore.success(
        t("player.ffplayLaunchedToast", { title: launched.window_title })
      );
    } catch (err) {
      toastStore.error(parseAppError(err).message);
    }
  }
</script>

<svelte:window onkeydown={(event) => {
  if (event.key === "Escape") confirmRemoveId = null;
}} />

<div class="mx-auto flex max-w-6xl flex-col gap-4 p-5 pb-10">
  <header class="flex flex-wrap items-center justify-between gap-3">
    <div>
      <h1 class="text-xl font-bold tracking-tight" style="color: var(--text-primary);">
        {t("history.title")}
      </h1>
      <p class="mt-0.5 text-xs" style="color: var(--text-muted);">
        {t("history.subtitle")}
      </p>
    </div>

    <div class="flex items-center gap-2">
      <button
        type="button"
        onclick={() => void historyStore.refresh()}
        disabled={historyStore.loading}
        class="btn-secondary flex items-center gap-1.5 px-3 py-2 text-xs"
      >
        <Icon name="refresh" size={13} class={historyStore.loading ? "animate-spin-smooth" : ""} />
        <span>{t("common.refresh")}</span>
      </button>

      <button
        type="button"
        disabled={historyStore.entries.length === 0 || historyStore.removingIds.size > 0}
        onclick={() => void handleClear()}
        class={confirmClear ? "btn-danger px-3 py-2 text-xs" : "btn-ghost px-3 py-2 text-xs"}
      >
        {confirmClear ? t("common.confirmClear") : t("history.clearAll")}
      </button>
    </div>
  </header>

  <!-- Search & Format Filter Bar -->
  <section class="panel-card space-y-2.5 p-3.5">
    <input
      type="search"
      class="input-field w-full px-3.5 py-2 text-sm"
      placeholder={t("history.searchPlaceholder")}
      value={historyStore.searchQuery}
      oninput={(e) => {
        void historyStore.refresh((e.currentTarget as HTMLInputElement).value);
      }}
    />

    {#if historyStore.availableExtensions.length > 0}
      <div class="flex flex-wrap items-center gap-1.5 text-xs">
        <button
          type="button"
          onclick={() => {
            historyStore.extFilter = "all";
          }}
          class={historyStore.extFilter === "all"
            ? "badge-accent cursor-pointer rounded-full px-2.5 py-0.5 font-semibold"
            : "btn-ghost rounded-full px-2.5 py-0.5"}
        >
          {t("common.all")} ({historyStore.entries.length})
        </button>

        {#each historyStore.availableExtensions as ext (ext)}
          {@const selected = historyStore.extFilter === ext}
          <button
            type="button"
            onclick={() => {
              historyStore.extFilter = ext;
            }}
            class={selected
              ? "badge-accent cursor-pointer rounded-full px-2.5 py-0.5 font-semibold uppercase"
              : "btn-ghost rounded-full px-2.5 py-0.5 uppercase"}
          >
            {ext}
          </button>
        {/each}
      </div>
    {/if}
  </section>

  <!-- History List -->
  {#if historyStore.filteredEntries.length === 0}
    <div class="panel-card flex flex-col items-center justify-center px-6 py-16 text-center">
      <div
        class="mb-3 flex h-12 w-12 items-center justify-center rounded-2xl"
        style="background-color: var(--surface-0); color: var(--text-muted);"
      >
        <Icon name="history" size={22} />
      </div>
      <h3 class="text-sm font-semibold" style="color: var(--text-primary);">
        {t("history.emptyTitle")}
      </h3>
      <p class="mt-1 max-w-md text-xs" style="color: var(--text-muted);">
        {t("history.emptyDesc")}
      </p>
    </div>
  {:else}
    <div class="space-y-2">
      {#each historyStore.filteredEntries as entry (entry.id)}
        {@const missing = historyStore.missingIds.has(entry.id)}
        {@const hasFile = entry.file_path && !missing}
        {@const removing = historyStore.removingIds.has(entry.id)}
        <article class="panel-card flex flex-wrap items-center justify-between gap-3 p-3.5">
          <div class="min-w-0 flex-1">
            <div class="flex flex-wrap items-center gap-2">
              {#if entry.ext}
                <span class="badge-accent rounded px-1.5 py-0.5 text-[10px] font-bold uppercase">
                  {entry.ext}
                </span>
              {/if}
              <h3 class="min-w-0 max-w-full truncate text-sm font-semibold" style="color: var(--text-primary);">
                {entry.title}
              </h3>
              {#if missing}
                <span class="badge-muted rounded px-1.5 py-0.5 text-xs">{t("history.missing")}</span>
              {/if}
            </div>
            <div class="mt-1 flex flex-wrap items-center gap-2 text-xs" style="color: var(--text-muted);">
              <span class="tabular-nums">{formatSizeMb(entry.size_mb)}</span>
              <span>•</span>
              <span class="tabular-nums">{formatIsoTimestamp(entry.created_at)}</span>
              <span>•</span>
              <span class="min-w-0 max-w-full truncate">{entry.file_path ?? entry.output_dir}</span>
            </div>
          </div>

          <div class="flex flex-wrap items-center gap-1.5">
            {#if hasFile && isStudioMediaPath(entry.file_path)}
              <button type="button" class="btn-secondary flex items-center gap-1 px-2 py-1 text-xs"
                onclick={() => uiStore.sendToStudio(entry.file_path!)}>
                <Icon name="scissors" size={13} /> {t("nav.studio")}
              </button>
            {/if}
            {#if hasFile}
              <button
                type="button"
                onclick={() => void uiStore.openPath(entry.file_path!)}
                class="btn-secondary flex items-center gap-1 px-2.5 py-1.5 text-xs"
                title={t("common.openFile")}
              >
                <Icon name="external" size={12} />
                <span>{t("common.openFile")}</span>
              </button>
              <button
                type="button"
                onclick={() => void uiStore.revealPath(entry.file_path!)}
                class="btn-secondary flex items-center gap-1 px-2.5 py-1.5 text-xs"
                title={t("common.revealInFolder")}
              >
                <Icon name="folder-open" size={12} />
                <span>{t("common.revealInFolder")}</span>
              </button>
              <button
                type="button"
                onclick={() => void playLocalFile(entry)}
                class="btn-ghost p-1.5"
                title={t("history.playLocal")}
                aria-label={t("history.playLocal")}
              >
                <Icon name="play" size={14} />
              </button>
            {:else if entry.output_dir}
              <button
                type="button"
                onclick={() => void uiStore.openPath(entry.output_dir)}
                class="btn-secondary flex items-center gap-1 px-2.5 py-1.5 text-xs"
              >
                <Icon name="folder-open" size={12} />
                <span>{t("common.openFolder")}</span>
              </button>
            {/if}

            <button
              type="button"
              onclick={() => void copyUrl(entry.url)}
              class="btn-ghost p-1.5"
              title={t("common.copyUrl")}
              aria-label={t("common.copyUrl")}
            >
              <Icon name="copy" size={14} />
            </button>

            <button
              type="button"
              onclick={() => void queueAgain(entry)}
              class="btn-ghost p-1.5"
              title={t("history.downloadAgain")}
              aria-label={t("history.downloadAgain")}
            >
              <Icon name="plus" size={14} />
            </button>
            <button
              type="button"
              class="btn-ghost p-1.5"
              title={t("history.remove")}
              aria-label={t("history.remove")}
              aria-expanded={confirmRemoveId === entry.id}
              disabled={removing}
              onclick={() => confirmRemoveId = confirmRemoveId === entry.id ? null : entry.id}
            >
              <Icon name="trash" size={14} />
            </button>
          </div>

          {#if confirmRemoveId === entry.id}
            <div class="flex basis-full flex-wrap items-center justify-end gap-2 text-xs">
              <button type="button" class="btn-secondary px-2.5 py-1.5" disabled={removing}
                onclick={() => void historyStore.remove(entry, false)}>
                {t("history.removeOnly")}
              </button>
              {#if hasFile}
                <button type="button" class="btn-danger px-2.5 py-1.5" disabled={removing}
                  onclick={() => void historyStore.remove(entry, true)}>
                  {t("history.trashFile")}
                </button>
              {/if}
              <button type="button" class="btn-ghost px-2.5 py-1.5" disabled={removing}
                onclick={() => confirmRemoveId = null}>
                {t("common.cancel")}
              </button>
              {#if hasFile}
                <p class="basis-full text-right" style="color: var(--text-muted);">
                  {t("history.keepSidecars")}
                </p>
              {/if}
            </div>
          {/if}
        </article>
      {/each}
    </div>
  {/if}
</div>
