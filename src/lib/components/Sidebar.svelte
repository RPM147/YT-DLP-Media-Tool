<script lang="ts">
  import { i18n, t, type TranslationKey } from "../i18n/index.svelte";
  import {
    clipboardStore,
    downloadsStore,
    logsStore,
    queueStore,
    settingsStore,
    studioStore,
    toolsStore,
    transcriptsStore,
    uiStore,
    watchesStore,
    type PageId,
  } from "../stores";
  import Icon, { type IconName } from "./Icon.svelte";

  interface NavItem {
    id: PageId;
    labelKey: TranslationKey;
    icon: IconName;
  }

  const navItems: NavItem[] = [
    { id: "download", labelKey: "nav.download", icon: "download" },
    { id: "queue", labelKey: "nav.queue", icon: "queue" },
    { id: "search", labelKey: "nav.search", icon: "search" },
    { id: "transcripts", labelKey: "nav.transcripts", icon: "transcripts" },
    { id: "watch", labelKey: "nav.watch", icon: "bell" },
    { id: "studio", labelKey: "nav.studio", icon: "scissors" },
    { id: "player", labelKey: "nav.player", icon: "play" },
    { id: "history", labelKey: "nav.history", icon: "history" },
    { id: "logs", labelKey: "nav.logs", icon: "logs" },
  ];

  function toggleLang() {
    const next = i18n.language === "en" ? "tr" : "en";
    void settingsStore.setAppLanguage(next);
  }

  function badgeFor(page: PageId): { text: string; active: boolean; tone?: "accent" | "red" } | null {
    if (page === "studio" && studioStore.isActive) {
      return { text: `${Math.round(studioStore.percent)}%`, active: true, tone: "accent" };
    }
    if (page === "download" && downloadsStore.isActive) {
      return { text: `${Math.round(downloadsStore.percent)}%`, active: true, tone: "accent" };
    }
    if (page === "queue" && queueStore.pendingCount > 0) {
      return { text: String(queueStore.pendingCount), active: queueStore.summary.running, tone: "accent" };
    }
    if (page === "transcripts") {
      if (transcriptsStore.runningSingle || transcriptsStore.summary.running) {
        return { text: "●", active: true, tone: "accent" };
      }
      if (transcriptsStore.pendingQueueCount > 0) {
        return { text: String(transcriptsStore.pendingQueueCount), active: false, tone: "accent" };
      }
    }
    if (page === "watch" && watchesStore.newCount > 0) {
      return { text: String(watchesStore.newCount), active: false, tone: "accent" };
    }
    if (page === "logs" && logsStore.errorCount > 0) {
      return { text: String(logsStore.errorCount), active: false, tone: "red" };
    }
    return null;
  }
</script>

<aside
  class="flex h-full w-58 shrink-0 flex-col border-r select-none"
  style="background-color: var(--bg-mantle); border-color: var(--surface-0);"
>
  <!-- Brand Header -->
  <div class="border-b px-4 py-4" style="border-color: var(--surface-0);">
    <div class="flex items-center gap-2.5">
      <div
        class="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl font-bold shadow-sm"
        style="background-color: var(--accent); color: var(--on-accent);"
      >
        <Icon name="download" size={18} />
      </div>
      <div class="min-w-0">
        <div class="truncate text-sm font-bold tracking-tight" style="color: var(--text-primary);">
          {t("app.name")}
        </div>
        <div class="flex items-center gap-1.5 text-[11px]" style="color: var(--text-muted);">
          <span>v{uiStore.appInfo?.version ?? "3.6.1"}</span>
          <span>•</span>
          <span>{t("app.subtitle")}</span>
        </div>
      </div>
    </div>
  </div>

  <button class="btn-secondary mx-3 mt-3 flex items-center gap-2 px-2 py-2 text-xs"
    onclick={() => uiStore.openCommandPalette()} aria-haspopup="dialog">
    <Icon name="search" size={14} />
    {t("palette.title")}
    <kbd class="ml-auto text-[10px] opacity-75">{t("palette.shortcut")}</kbd>
  </button>

  <!-- Primary Navigation -->
  <nav class="flex-1 space-y-1 overflow-y-auto px-2.5 py-3" aria-label="Primary">
    {#each navItems as item (item.id)}
      {@const isActive = uiStore.activePage === item.id}
      {@const badge = badgeFor(item.id)}
      <button
        type="button"
        onclick={() => uiStore.navigate(item.id)}
        aria-current={isActive ? "page" : undefined}
        class="group flex w-full cursor-pointer items-center justify-between rounded-xl px-3 py-2.5 text-left text-sm font-medium transition-colors"
        style={isActive
          ? "background-color: rgba(var(--accent-rgb), 0.16); color: var(--accent); border: 1px solid rgba(var(--accent-rgb), 0.28);"
          : "background-color: transparent; color: var(--text-secondary); border: 1px solid transparent;"}
      >
        <span class="flex items-center gap-2.5 truncate">
          <Icon name={item.icon} size={17} />
          <span class="truncate">{t(item.labelKey)}</span>
        </span>
        {#if badge}
          <span
            class="tabular-nums rounded-full px-1.5 py-0.5 text-[10px] font-semibold"
            style={badge.tone === "red"
              ? "background-color: rgba(var(--red-rgb), 0.2); color: var(--red);"
              : "background-color: rgba(var(--accent-rgb), 0.2); color: var(--accent);"}
          >
            {badge.text}
          </span>
        {/if}
      </button>
    {/each}
  </nav>

  <!-- Utility Footer -->
  <div class="space-y-2 border-t p-3" style="border-color: var(--surface-0);">
    {#if settingsStore.data.clipboard_watcher_enabled}
      <button type="button" class="badge-accent flex w-full cursor-pointer items-center justify-center gap-2 rounded-full px-2 py-1.5 text-xs"
        disabled={settingsStore.saving} title={t("clipboard.disable")} onclick={() => void clipboardStore.setEnabled(false)}>
        <Icon name="clipboard" size={13} />
        {t("clipboard.on")}
        <Icon name="x" size={12} />
      </button>
    {/if}
    <!-- Cookie Status Pill -->
    <button
      type="button"
      onclick={() => uiStore.openCookieModal()}
      class="flex w-full cursor-pointer items-center justify-between gap-2 rounded-xl border px-3 py-2 text-xs font-medium transition-colors"
      style={uiStore.hasActiveCookies
        ? "background-color: rgba(var(--green-rgb), 0.12); border-color: rgba(var(--green-rgb), 0.35); color: var(--green);"
        : "background-color: var(--bg-crust); border-color: var(--surface-0); color: var(--text-secondary);"}
    >
      <span class="flex min-w-0 items-center gap-2">
        <Icon name="cookie" size={14} />
        <span class="truncate">
          {uiStore.hasActiveCookies
            ? t("nav.cookiesActive", { label: uiStore.cookieLabel })
            : t("nav.cookiesNone")}
        </span>
      </span>
    </button>

    <!-- Theme + Language Quick Row -->
    <div class="grid grid-cols-2 gap-1.5">
      <button
        type="button"
        onclick={() => void settingsStore.toggleThemeMode()}
        title={t("nav.switchTheme")}
        class="btn-secondary flex items-center justify-center gap-1.5 px-2.5 py-1.5 text-xs"
      >
        <Icon name={settingsStore.data.theme_mode === "dark" ? "sun" : "moon"} size={14} />
        <span>{settingsStore.data.theme_mode === "dark" ? "Latte" : "Mocha"}</span>
      </button>

      <button
        type="button"
        onclick={toggleLang}
        title={t("nav.switchLanguage")}
        class="btn-secondary flex items-center justify-center gap-1.5 px-2.5 py-1.5 text-xs"
      >
        <Icon name="globe" size={14} />
        <span>{i18n.language.toUpperCase()}</span>
      </button>
    </div>

    <!-- Settings Button -->
    <button
      type="button"
      onclick={() => uiStore.openSettings("general")}
      class="btn-secondary flex w-full items-center justify-between px-3 py-2 text-xs"
    >
      <span class="flex items-center gap-2">
        <Icon name="settings" size={15} />
        <span>{t("nav.settings")}</span>
      </span>
      {#if !toolsStore.allAvailable}
        <span
          class="h-2 w-2 rounded-full"
          style="background-color: var(--yellow);"
          title={t("tools.missing")}
        ></span>
      {/if}
    </button>
  </div>
</aside>
