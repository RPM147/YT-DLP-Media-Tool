<script lang="ts">
  import { copyToClipboard } from "../lib/api";
  import Icon from "../lib/components/Icon.svelte";
  import { t, type TranslationKey } from "../lib/i18n/index.svelte";
  import {
    logsStore,
    toastStore,
    type LogLevel,
    type LogSource,
  } from "../lib/stores";

  const INITIAL_VISIBLE_ROWS = 300;
  const LOAD_OLDER_STEP = 300;

  let consoleEl = $state<HTMLDivElement | null>(null);
  let visibleTailLimit = $state<number>(INITIAL_VISIBLE_ROWS);

  let filteredEntries = $derived(logsStore.filteredEntries);
  let hiddenOlderCount = $derived(Math.max(0, filteredEntries.length - visibleTailLimit));
  let visibleEntries = $derived(
    hiddenOlderCount > 0 ? filteredEntries.slice(hiddenOlderCount) : filteredEntries
  );

  const levels: (LogLevel | "all")[] = [
    "all",
    "info",
    "success",
    "warn",
    "error",
    "stdout",
    "stderr",
  ];

  const sources: (LogSource | "all")[] = [
    "all",
    "app",
    "download",
    "queue",
    "transcript",
    "player",
    "tools",
  ];

  let isEmpty = $derived(logsStore.entries.length === 0);

  // Reset window size only when filters change or logs are cleared (never on Load Older).
  $effect(() => {
    void logsStore.levelFilter;
    void logsStore.sourceFilter;
    void logsStore.searchQuery;
    void isEmpty;
    visibleTailLimit = INITIAL_VISIBLE_ROWS;
  });

  $effect(() => {
    void logsStore.lastEntryId;
    const count = visibleEntries.length;
    if (logsStore.autoScroll && consoleEl && count >= 0) {
      consoleEl.scrollTop = consoleEl.scrollHeight;
    }
  });

  function loadOlderRows() {
    visibleTailLimit = Math.min(filteredEntries.length, visibleTailLimit + LOAD_OLDER_STEP);
  }

  function showAllRows() {
    visibleTailLimit = filteredEntries.length;
  }

  function levelColor(level: LogLevel): string {
    switch (level) {
      case "success":
        return "color: var(--green);";
      case "warn":
        return "color: var(--yellow);";
      case "error":
        return "color: var(--red);";
      case "stderr":
        return "color: var(--peach);";
      case "stdout":
        return "color: var(--sapphire);";
      default:
        return "color: var(--accent);";
    }
  }

  async function copyLogs() {
    const text = logsStore.formatPlainText();
    if (!text) return;
    if (await copyToClipboard(text)) {
      toastStore.info(t("common.copied"));
    }
  }
</script>

<div class="mx-auto flex h-full max-w-6xl flex-col gap-4 p-5">
  <header class="flex flex-wrap items-center justify-between gap-3">
    <div>
      <h1 class="text-xl font-bold tracking-tight" style="color: var(--text-primary);">
        {t("logs.title")}
      </h1>
      <p class="mt-0.5 text-xs" style="color: var(--text-muted);">
        {t("logs.subtitle")}
      </p>
    </div>

    <div class="flex flex-wrap items-center gap-2">
      <label class="flex cursor-pointer items-center gap-1.5 text-xs" style="color: var(--text-secondary);">
        <input
          type="checkbox"
          bind:checked={logsStore.autoScroll}
          class="h-4 w-4 accent-[var(--accent)]"
        />
        <span>{t("logs.autoScroll")}</span>
      </label>

      <button
        type="button"
        disabled={filteredEntries.length === 0}
        onclick={() => void copyLogs()}
        class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
      >
        <Icon name="copy" size={13} />
        <span>{t("logs.copyAll")}</span>
      </button>

      <button
        type="button"
        disabled={logsStore.entries.length === 0}
        onclick={() => logsStore.clear()}
        class="btn-ghost flex items-center gap-1.5 px-3 py-1.5 text-xs"
      >
        <Icon name="trash" size={13} />
        <span>{t("logs.clearLogs")}</span>
      </button>
    </div>
  </header>

  <!-- Filter Bar -->
  <section class="panel-card flex flex-wrap items-center gap-2 p-3">
    <input
      type="search"
      class="input-field min-w-48 flex-1 px-3 py-1.5 text-xs"
      placeholder={t("logs.searchPlaceholder")}
      bind:value={logsStore.searchQuery}
    />

    <select
      aria-label={t("logs.filterBySource")}
      class="input-field px-2.5 py-1.5 text-xs"
      bind:value={logsStore.sourceFilter}
    >
      {#each sources as src (src)}
        <option value={src}>{t(`logs.source.${src}` as TranslationKey)}</option>
      {/each}
    </select>

    <div class="flex flex-wrap items-center gap-1">
      {#each levels as lvl (lvl)}
        {@const active = logsStore.levelFilter === lvl}
        <button
          type="button"
          onclick={() => {
            logsStore.levelFilter = lvl;
          }}
          class={active
            ? "badge-accent cursor-pointer rounded-lg px-2 py-1 text-[11px] font-semibold"
            : "btn-ghost px-2 py-1 text-[11px]"}
        >
          {t(`logs.level.${lvl}` as TranslationKey)}
        </button>
      {/each}
    </div>
  </section>

  <!-- Monospace Live Log Console -->
  <div
    bind:this={consoleEl}
    class="panel-inset min-h-0 flex-1 overflow-y-auto p-3.5 font-mono text-xs leading-relaxed"
    role="log"
    aria-live="polite"
  >
    {#if filteredEntries.length === 0}
      <div class="flex h-full items-center justify-center text-xs" style="color: var(--text-muted);">
        {t("logs.empty")}
      </div>
    {:else}
      {#if hiddenOlderCount > 0}
        <div
          class="mb-2 flex flex-wrap items-center justify-between gap-2 rounded-lg border px-3 py-1.5 font-sans text-[11px]"
          style="background-color: var(--bg-mantle); border-color: var(--surface-0); color: var(--text-secondary);"
        >
          <span>
            {t("logs.showingLatest", {
              shown: visibleEntries.length,
              total: filteredEntries.length,
            })}
          </span>
          <div class="flex items-center gap-1.5">
            <button
              type="button"
              onclick={loadOlderRows}
              class="btn-secondary px-2 py-0.5 text-[11px]"
            >
              {t("logs.loadOlder", { count: Math.min(LOAD_OLDER_STEP, hiddenOlderCount) })}
            </button>
            <button
              type="button"
              onclick={showAllRows}
              class="btn-ghost px-2 py-0.5 text-[11px]"
            >
              {t("logs.showAll")}
            </button>
          </div>
        </div>
      {/if}
      {#each visibleEntries as entry (entry.id)}
        <div class="flex items-start gap-2.5 rounded px-1.5 py-0.5 hover:bg-white/5">
          <span class="tabular-nums shrink-0" style="color: var(--overlay-0);">
            {entry.timestamp}
          </span>
          <span
            class="w-20 shrink-0 truncate uppercase"
            style="color: var(--text-muted);"
          >
            [{entry.source}]
          </span>
          <span class="w-14 shrink-0 font-semibold uppercase" style={levelColor(entry.level)}>
            {entry.level}
          </span>
          <span class="min-w-0 flex-1 whitespace-pre-wrap break-all" style="color: var(--text-primary);">
            {entry.message}
          </span>
        </div>
      {/each}
    {/if}
  </div>
</div>
