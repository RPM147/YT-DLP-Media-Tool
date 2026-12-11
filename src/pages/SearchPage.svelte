<script lang="ts">
  import {
    isCookieDbLockedError,
    parseAppError,
    searchYoutube,
    type SearchResult,
  } from "../lib/api";
  import Icon from "../lib/components/Icon.svelte";
  import { t } from "../lib/i18n/index.svelte";
  import {
    downloadsStore,
    logsStore,
    queueStore,
    toastStore,
    uiStore,
  } from "../lib/stores";
  import { formatDuration, formatViewCount } from "../lib/utils/format";

  let query = $state<string>("");
  let limit = $state<number>(12);
  let searching = $state<boolean>(false);
  let hasSearched = $state<boolean>(false);
  let lastQuery = $state<string>("");
  let results = $state<SearchResult[]>([]);
  let errorMsg = $state<string | null>(null);

  async function runSearch() {
    const trimmed = query.trim();
    if (!trimmed) return;
    searching = true;
    errorMsg = null;
    lastQuery = trimmed;
    logsStore.append("app", "info", `Searching YouTube: "${trimmed}" (limit ${limit})`);

    try {
      const items = await searchYoutube(trimmed, limit, uiStore.cookieSource);
      results = items;
      hasSearched = true;
    } catch (err) {
      const parsed = parseAppError(err);
      errorMsg = parsed.message;
      if (isCookieDbLockedError(err)) {
        const browser =
          typeof parsed.details?.browser === "string"
            ? parsed.details.browser
            : uiStore.cookieSource.kind === "browser"
              ? uiStore.cookieSource.browser
              : "browser";
        uiStore.openCookieLocked({
          browser,
          detail:
            typeof parsed.details?.detail === "string"
              ? parsed.details.detail
              : parsed.message,
          onRetry: async () => {
            await runSearch();
          },
        });
      } else {
        toastStore.error(parsed.message);
      }
      logsStore.append("app", "error", `YouTube search failed: ${parsed.message}`);
    } finally {
      searching = false;
    }
  }

  function sendToDownload(item: SearchResult) {
    downloadsStore.setUrl(item.url, { autoFetch: true });
    uiStore.navigate("download");
  }

  async function sendToQueue(item: SearchResult) {
    const opts = downloadsStore.buildCurrentOptions(item.url);
    await queueStore.addItem({
      url: item.url,
      title: item.title,
      options: opts,
    });
  }

  function openInPlayer(item: SearchResult) {
    uiStore.sendToPlayer(item.url, true);
  }
</script>

<div class="mx-auto flex max-w-6xl flex-col gap-4 p-5 pb-10">
  <header>
    <h1 class="text-xl font-bold tracking-tight" style="color: var(--text-primary);">
      {t("search.title")}
    </h1>
    <p class="mt-0.5 text-xs" style="color: var(--text-muted);">
      {t("search.subtitle")}
    </p>
  </header>

  <!-- Search Form -->
  <section class="panel-card p-4">
    <form
      class="flex flex-wrap gap-2"
      onsubmit={(e) => {
        e.preventDefault();
        void runSearch();
      }}
    >
      <input
        type="search"
        class="input-field min-w-60 flex-1 px-3.5 py-2.5 text-sm"
        placeholder={t("search.placeholder")}
        bind:value={query}
      />

      <label class="panel-inset flex items-center gap-2 px-3 py-1.5 text-xs" style="color: var(--text-secondary);">
        <span>{t("search.limitLabel")}</span>
        <select
          class="bg-transparent font-semibold outline-none"
          style="color: var(--accent);"
          bind:value={limit}
        >
          {#each [5, 10, 12, 15, 20] as n (n)}
            <option value={n} style="background-color: var(--bg-mantle); color: var(--text-primary);">
              {n}
            </option>
          {/each}
        </select>
      </label>

      <button
        type="submit"
        disabled={searching || !query.trim()}
        class="btn-primary flex items-center gap-2 px-5 py-2.5 text-sm"
      >
        <Icon name={searching ? "refresh" : "search"} size={15} class={searching ? "animate-spin-smooth" : ""} />
        <span>{searching ? t("search.searching") : t("search.button")}</span>
      </button>
    </form>

    {#if errorMsg}
      <div
        class="mt-3 rounded-xl border px-3.5 py-2.5 text-xs"
        style="background-color: rgba(var(--red-rgb), 0.1); border-color: rgba(var(--red-rgb), 0.3); color: var(--red);"
      >
        {errorMsg}
      </div>
    {/if}
  </section>

  <!-- Results Grid -->
  {#if searching}
    <div class="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-3">
      {#each [1, 2, 3, 4, 5, 6] as skeleton (skeleton)}
        <div class="panel-card animate-pulse space-y-3 p-3">
          <div class="aspect-video w-full rounded-lg" style="background-color: var(--surface-0);"></div>
          <div class="h-4 w-4/5 rounded" style="background-color: var(--surface-0);"></div>
          <div class="h-3 w-1/2 rounded" style="background-color: var(--surface-0);"></div>
        </div>
      {/each}
    </div>
  {:else if results.length > 0}
    <div class="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-3">
      {#each results as item (item.id || item.url)}
        {@const thumb = item.thumbnail || item.thumbnails[0] || null}
        <article class="panel-card flex flex-col overflow-hidden transition-transform hover:-translate-y-0.5">
          <div class="relative aspect-video w-full overflow-hidden" style="background-color: var(--bg-crust);">
            {#if thumb}
              <img
                src={thumb}
                alt={item.title}
                loading="lazy"
                draggable="false"
                class="h-full w-full object-cover"
              />
            {:else}
              <div class="flex h-full w-full items-center justify-center" style="color: var(--text-muted);">
                <Icon name="play" size={28} />
              </div>
            {/if}
            {#if item.duration != null}
              <span class="tabular-nums absolute right-2 bottom-2 rounded-md bg-black/80 px-1.5 py-0.5 text-[11px] font-semibold text-white">
                {formatDuration(item.duration)}
              </span>
            {/if}
          </div>

          <div class="flex flex-1 flex-col justify-between gap-3 p-3.5">
            <div>
              <h3
                class="line-clamp-2 text-sm font-semibold leading-snug"
                style="color: var(--text-primary);"
                title={item.title}
              >
                {item.title}
              </h3>
              <div class="mt-1.5 flex flex-wrap items-center gap-1.5 text-xs" style="color: var(--text-muted);">
                <span class="truncate">{item.uploader || "YouTube"}</span>
                {#if item.view_count != null}
                  <span>•</span>
                  <span>{t("search.views", { count: formatViewCount(item.view_count) })}</span>
                {/if}
              </div>
            </div>

            <div class="flex flex-wrap gap-1.5 pt-1">
              <button
                type="button"
                onclick={() => sendToDownload(item)}
                class="btn-primary flex min-w-fit flex-1 items-center justify-center gap-1 whitespace-nowrap px-2.5 py-1.5 text-xs"
              >
                <Icon name="download" size={12} />
                <span>{t("search.download")}</span>
              </button>
              <button
                type="button"
                onclick={() => void sendToQueue(item)}
                class="btn-secondary flex min-w-fit flex-1 items-center justify-center gap-1 whitespace-nowrap px-2.5 py-1.5 text-xs"
              >
                <Icon name="plus" size={12} />
                <span>{t("search.enqueue")}</span>
              </button>
              <button
                type="button"
                onclick={() => openInPlayer(item)}
                class="btn-secondary flex min-w-fit flex-1 items-center justify-center gap-1 whitespace-nowrap px-2.5 py-1.5 text-xs"
              >
                <Icon name="play" size={12} />
                <span>{t("search.play")}</span>
              </button>
            </div>
          </div>
        </article>
      {/each}
    </div>
  {:else if hasSearched}
    <div class="panel-card flex flex-col items-center justify-center px-6 py-16 text-center">
      <p class="text-sm font-medium" style="color: var(--text-secondary);">
        {t("search.noResults", { query: lastQuery })}
      </p>
    </div>
  {:else}
    <div class="panel-card flex flex-col items-center justify-center px-6 py-16 text-center">
      <div
        class="mb-3 flex h-12 w-12 items-center justify-center rounded-2xl"
        style="background-color: var(--surface-0); color: var(--text-muted);"
      >
        <Icon name="search" size={22} />
      </div>
      <h3 class="text-sm font-semibold" style="color: var(--text-primary);">
        {t("search.emptyTitle")}
      </h3>
      <p class="mt-1 max-w-md text-xs" style="color: var(--text-muted);">
        {t("search.emptyDesc")}
      </p>
    </div>
  {/if}
</div>
