<script lang="ts">
  import { t } from "../i18n/index.svelte";
  import { downloadsStore, queueStore, toastStore, uiStore, watchesStore } from "../stores";
  import { formatDuration, formatPlaylistItemsRange } from "../utils/format";
  import ErrorNotice from "./ErrorNotice.svelte";
  import Icon from "./Icon.svelte";

  let modal = $derived(uiStore.playlistModal);
  let filterText = $state<string>("");
  let rangeInput = $state<string>("");
  let selectedIndices = $state<Set<number>>(new Set());

  $effect(() => {
    const current = uiStore.playlistModal;
    if (current && !current.loading) {
      selectedIndices = new Set(current.entries.map((entry) => entry.index));
      filterText = "";
      rangeInput = "";
    }
  });

  let filteredEntries = $derived.by(() => {
    if (!modal) return [];
    const q = filterText.trim().toLowerCase();
    if (!q) return modal.entries;
    return modal.entries.filter(
      (entry) =>
        entry.title.toLowerCase().includes(q) ||
        (entry.uploader?.toLowerCase().includes(q) ?? false) ||
        String(entry.index).includes(q)
    );
  });

  let selectedCount = $derived(selectedIndices.size);

  function toggleIndex(index: number) {
    const next = new Set(selectedIndices);
    if (next.has(index)) {
      next.delete(index);
    } else {
      next.add(index);
    }
    selectedIndices = next;
  }

  function selectAll() {
    if (!modal) return;
    selectedIndices = new Set(modal.entries.map((e) => e.index));
  }

  function deselectAll() {
    selectedIndices = new Set();
  }

  function invertSelection() {
    if (!modal) return;
    const next = new Set<number>();
    for (const entry of modal.entries) {
      if (!selectedIndices.has(entry.index)) {
        next.add(entry.index);
      }
    }
    selectedIndices = next;
  }

  function applyRange() {
    if (!modal || modal.entries.length === 0) return;
    const validIndices = new Set(modal.entries.map((entry) => entry.index));
    const maxIdx = modal.entries.reduce((m, entry) => Math.max(m, entry.index), 0);
    const next = new Set<number>();
    for (const rawPart of rangeInput.split(",")) {
      const part = rawPart.trim();
      if (!part) continue;
      if (part.includes("-")) {
        const segments = part.split("-");
        if (segments.length !== 2) continue;
        const a = Number.parseInt(segments[0].trim(), 10);
        const b = Number.parseInt(segments[1].trim(), 10);
        if (Number.isInteger(a) && Number.isInteger(b)) {
          const start = Math.max(1, Math.min(a, b));
          const end = Math.min(maxIdx, Math.max(a, b));
          for (let i = start; i <= end; i += 1) {
            if (validIndices.has(i)) {
              next.add(i);
            }
          }
        }
      } else {
        const n = Number.parseInt(part, 10);
        if (Number.isInteger(n) && validIndices.has(n)) {
          next.add(n);
        }
      }
    }
    if (next.size > 0) {
      selectedIndices = next;
    } else {
      toastStore.warning(t("playlist.invalidRange"));
    }
  }

  function applyToSingleDownload() {
    if (!modal || selectedIndices.size === 0) {
      toastStore.warning(t("playlist.noSelection"));
      return;
    }
    const expr = formatPlaylistItemsRange(Array.from(selectedIndices));
    downloadsStore.setUrl(modal.url);
    downloadsStore.setPlaylistItems(expr);
    uiStore.closePlaylistModal();
  }

  function followList() {
    if (!modal) return;
    watchesStore.openAdd(modal.url);
    uiStore.closePlaylistModal();
  }

  async function addSelectedToQueue() {
    if (!modal || selectedIndices.size === 0) {
      toastStore.warning(t("playlist.noSelection"));
      return;
    }
    const chosen = modal.entries.filter((entry) => selectedIndices.has(entry.index));
    await queueStore.addItems(
      chosen.map((entry) => ({
        url: entry.url,
        title: entry.title,
        options: {
          ...downloadsStore.buildCurrentOptions(entry.url),
          custom_format: null,
          playlist_items: null,
        },
      }))
    );
    uiStore.closePlaylistModal();
    uiStore.navigate("queue");
  }
</script>

{#if modal}
  <div
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-4 backdrop-blur-xs"
    role="dialog"
    aria-modal="true"
    aria-labelledby="playlist-modal-title"
  >
    <div
      class="flex max-h-[85vh] w-full max-w-3xl flex-col overflow-hidden rounded-2xl border"
      style="background-color: var(--bg-mantle); border-color: var(--surface-1); box-shadow: var(--shadow-modal);"
    >
      <!-- Header -->
      <div class="flex items-start justify-between gap-4 border-b px-5 py-4" style="border-color: var(--surface-0);">
        <div class="min-w-0">
          <h2 id="playlist-modal-title" class="truncate text-base font-bold" style="color: var(--text-primary);">
            {t("playlist.title")}
          </h2>
          <p class="mt-0.5 truncate text-xs" style="color: var(--text-muted);">
            {modal.title} • {t("playlist.subtitle", { count: modal.entries.length, selected: selectedCount })}
          </p>
        </div>
        <button
          type="button"
          onclick={() => uiStore.closePlaylistModal()}
          aria-label={t("common.close")}
          class="btn-ghost p-1.5"
        >
          <Icon name="x" size={16} />
        </button>
      </div>

      <!-- Toolbar -->
      <div class="flex flex-wrap items-center gap-2 border-b px-5 py-3" style="border-color: var(--surface-0); background-color: var(--bg-crust);">
        <input
          type="text"
          class="input-field min-w-44 flex-1 px-3 py-1.5 text-xs"
          placeholder={t("playlist.filterPlaceholder")}
          bind:value={filterText}
        />

        <div class="flex items-center gap-1.5">
          <input
            type="text"
            class="input-field w-28 px-2.5 py-1.5 text-xs"
            placeholder={t("playlist.rangePlaceholder")}
            bind:value={rangeInput}
            onkeydown={(e) => {
              if (e.key === "Enter") applyRange();
            }}
          />
          <button type="button" onclick={applyRange} class="btn-secondary px-2.5 py-1.5 text-xs">
            {t("playlist.applyRange")}
          </button>
        </div>

        <div class="flex items-center gap-1">
          <button type="button" onclick={selectAll} class="btn-ghost px-2 py-1 text-xs">
            {t("playlist.selectAll")}
          </button>
          <button type="button" onclick={deselectAll} class="btn-ghost px-2 py-1 text-xs">
            {t("playlist.deselectAll")}
          </button>
          <button type="button" onclick={invertSelection} class="btn-ghost px-2 py-1 text-xs">
            {t("playlist.invert")}
          </button>
        </div>
      </div>

      <!-- Body -->
      <div class="flex-1 overflow-y-auto p-3">
        {#if modal.loading}
          <div class="flex items-center justify-center gap-2 py-16 text-sm" style="color: var(--text-muted);">
            <Icon name="refresh" size={18} class="animate-spin-smooth" />
            <span>{t("common.loading")}</span>
          </div>
        {:else if modal.error}
          <ErrorNotice message={modal.error} />
        {:else}
          <div class="space-y-1.5">
            {#each filteredEntries as entry (entry.index)}
              {@const checked = selectedIndices.has(entry.index)}
              <label
                class="flex cursor-pointer items-center gap-3 rounded-xl border px-3 py-2 transition-colors"
                style={checked
                  ? "background-color: rgba(var(--accent-rgb), 0.1); border-color: rgba(var(--accent-rgb), 0.3);"
                  : "background-color: var(--bg-base); border-color: var(--surface-0);"}
              >
                <input
                  type="checkbox"
                  {checked}
                  onchange={() => toggleIndex(entry.index)}
                  class="h-4 w-4 shrink-0 accent-[var(--accent)]"
                />
                <span class="tabular-nums w-8 shrink-0 text-right text-xs font-semibold" style="color: var(--text-muted);">
                  #{entry.index}
                </span>
                {#if entry.thumbnail}
                  <img
                    src={entry.thumbnail}
                    alt=""
                    loading="lazy"
                    class="h-9 w-16 shrink-0 rounded object-cover"
                    style="background-color: var(--bg-crust);"
                  />
                {/if}
                <div class="min-w-0 flex-1">
                  <div class="truncate text-sm font-medium" style="color: var(--text-primary);">
                    {entry.title}
                  </div>
                  {#if entry.uploader}
                    <div class="truncate text-xs" style="color: var(--text-muted);">
                      {entry.uploader}
                    </div>
                  {/if}
                </div>
                <span class="tabular-nums shrink-0 text-xs" style="color: var(--text-muted);">
                  {formatDuration(entry.duration)}
                </span>
              </label>
            {/each}
          </div>
        {/if}
      </div>

      <!-- Footer -->
      <div class="flex flex-wrap items-center justify-between gap-2 border-t px-5 py-3.5" style="border-color: var(--surface-0);">
        <button
          type="button"
          onclick={() => uiStore.closePlaylistModal()}
          class="btn-secondary px-4 py-2 text-xs"
        >
          {t("common.cancel")}
        </button>

        <div class="flex items-center gap-2">
          <button
            type="button"
            disabled={modal.loading}
            onclick={followList}
            class="btn-secondary flex items-center gap-1.5 px-4 py-2 text-xs"
          >
            <Icon name="bell" size={13} />
            {t("watch.follow")}
          </button>
          <button
            type="button"
            disabled={modal.loading || selectedCount === 0}
            onclick={applyToSingleDownload}
            class="btn-secondary px-4 py-2 text-xs"
          >
            {t("playlist.applyToDownload", { count: selectedCount })}
          </button>
          <button
            type="button"
            disabled={modal.loading || selectedCount === 0}
            onclick={() => void addSelectedToQueue()}
            class="btn-primary px-4 py-2 text-xs"
          >
            {t("playlist.addSelectedToQueue", { count: selectedCount })}
          </button>
        </div>
      </div>
    </div>
  </div>
{/if}
