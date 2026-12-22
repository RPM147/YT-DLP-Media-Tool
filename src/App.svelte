<script lang="ts">
  import { onMount } from "svelte";
  import {
    getAppInfo,
    isTauriRuntime,
    listenNativeFileDrop,
    parseAppError,
  } from "./lib/api";
  import ClipboardBanner from "./lib/components/ClipboardBanner.svelte";
  import CommandPalette from "./lib/components/CommandPalette.svelte";
  import CookieLockedModal from "./lib/components/CookieLockedModal.svelte";
  import CookieModal from "./lib/components/CookieModal.svelte";
  import Icon from "./lib/components/Icon.svelte";
  import PlaylistModal from "./lib/components/PlaylistModal.svelte";
  import PostQueueCountdownModal from "./lib/components/PostQueueCountdownModal.svelte";
  import SettingsModal from "./lib/components/SettingsModal.svelte";
  import Sidebar from "./lib/components/Sidebar.svelte";
  import ToastHost from "./lib/components/ToastHost.svelte";
  import ToolStatusBanner from "./lib/components/ToolStatusBanner.svelte";
  import { t } from "./lib/i18n/index.svelte";
  import {
    clipboardStore,
    downloadsStore,
    historyStore,
    logsStore,
    queueStore,
    settingsStore,
    studioStore,
    toastStore,
    toolsStore,
    transcriptsStore,
    uiStore,
  } from "./lib/stores";
  import DownloadPage from "./pages/DownloadPage.svelte";
  import HistoryPage from "./pages/HistoryPage.svelte";
  import LogsPage from "./pages/LogsPage.svelte";
  import { isStudioMediaPath } from "./lib/utils/format";
  import PlayerPage from "./pages/PlayerPage.svelte";
  import QueuePage from "./pages/QueuePage.svelte";
  import SearchPage from "./pages/SearchPage.svelte";

  let domDragDepth = 0;

  function resetDomDrag() {
    domDragDepth = 0;
    uiStore.dragActive = false;
  }

  function hasImportableDragData(e: DragEvent): boolean {
    const types = e.dataTransfer?.types;
    if (!types || types.length === 0) {
      return true;
    }
    const list = Array.from(types);
    return (
      list.includes("Files") ||
      list.includes("text/uri-list") ||
      list.includes("text/plain")
    );
  }

  async function handleDroppedContent(paths: string[], text: string | null) {
    const cleanPaths = paths.map((p) => p.trim()).filter(Boolean);
    const cleanText = text?.trim() || null;

    if (cleanPaths.length === 0 && !cleanText) return;
    if (uiStore.activePage === "studio") {
      const mediaPaths = cleanPaths.filter(isStudioMediaPath);
      const subtitle = cleanPaths.length === 1 && /\.(srt|vtt|ass)$/i.test(cleanPaths[0]);
      if (subtitle || mediaPaths.length) {
        if (studioStore.isActive) {
          toastStore.warning(t("studio.busy"));
        } else if (subtitle) {
          studioStore.activeTab = "subtitles";
          studioStore.subtitlePath = cleanPaths[0];
        } else if (mediaPaths.length > 1 || studioStore.activeTab === "merge") {
          studioStore.activeTab = "merge";
          await studioStore.addMergeClips(mediaPaths);
        } else {
          await studioStore.loadFile(mediaPaths[0]);
        }
        return;
      }
    }

    // If a single URL was dropped directly onto Download, Player, or Transcripts, fill it smartly.
    const isSingleHttpUrl =
      cleanPaths.length === 0 &&
      cleanText !== null &&
      /^https?:\/\/\S+$/i.test(cleanText);

    if (isSingleHttpUrl && uiStore.activePage === "download") {
      downloadsStore.setUrl(cleanText, { autoFetch: true });
      toastStore.info(t("drop.urlFilled"));
      return;
    }
    if (isSingleHttpUrl && uiStore.activePage === "player") {
      uiStore.sendToPlayer(cleanText, true);
      toastStore.info(t("drop.urlFilled"));
      return;
    }
    if (isSingleHttpUrl && uiStore.activePage === "transcripts") {
      transcriptsStore.setUrl(cleanText);
      toastStore.info(t("drop.urlFilled"));
      return;
    }

    const opts = { ...downloadsStore.buildCurrentOptions(), custom_format: null };
    if (cleanPaths.length > 0) {
      await queueStore.importDrop(cleanPaths, cleanText, opts);
    } else if (cleanText) {
      await queueStore.importText(cleanText, opts);
    }
  }

  function onWindowDragEnter(e: DragEvent) {
    if (!hasImportableDragData(e)) return;
    e.preventDefault();
    domDragDepth += 1;
    uiStore.dragActive = true;
  }

  function onWindowDragOver(e: DragEvent) {
    if (!hasImportableDragData(e)) return;
    e.preventDefault();
    if (e.dataTransfer) {
      e.dataTransfer.dropEffect = "copy";
    }
  }

  function onWindowDragLeave(e: DragEvent) {
    if (!uiStore.dragActive) return;
    e.preventDefault();
    domDragDepth = Math.max(0, domDragDepth - 1);
    if (domDragDepth === 0) {
      uiStore.dragActive = false;
    }
  }

  async function onWindowDrop(e: DragEvent) {
    e.preventDefault();
    domDragDepth = 0;
    uiStore.dragActive = false;

    const dt = e.dataTransfer;
    if (!dt) return;

    // Native file drops inside Tauri are handled by onDragDropEvent (with real FS paths);
    // here we handle dragged browser links/text (preferring text/uri-list when populated to avoid
    // duplicating single links across text/uri-list + text/plain).
    const rawUriList = dt.getData("text/uri-list");
    const cleanedUriLines = rawUriList
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0 && !line.startsWith("#"));
    const plainText = dt.getData("text/plain").trim();
    const combinedText =
      cleanedUriLines.length > 0 ? cleanedUriLines.join("\n") : plainText;

    if (combinedText) {
      await handleDroppedContent([], combinedText);
    }
  }

  function onWindowKeyDown(e: KeyboardEvent) {
    if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "k") {
      e.preventDefault();
      if (!e.repeat) uiStore.toggleCommandPalette();
      return;
    }
    if (e.key === "Escape") {
      if (uiStore.commandPaletteOpen) {
        e.preventDefault();
        uiStore.closeTopmostModal();
        return;
      }
      if (queueStore.postQueueCountdown.active) {
        e.preventDefault();
        if (!e.repeat) void queueStore.cancelPostQueueAction();
        return;
      }
      uiStore.closeTopmostModal();
    }
  }

  onMount(() => {
    let disposed = false;
    let unlistenNativeDrop: (() => void) | null = null;

    const bootstrap = async () => {
      uiStore.isTauri = isTauriRuntime();

      const settings = await settingsStore.load();
      if (disposed) return;

      uiStore.applySettingsDefaults(settings);
      downloadsStore.applySettingsDefaults(settings);
      transcriptsStore.applySettingsDefaults(settings);

      if (uiStore.isTauri) {
        try {
          uiStore.appInfo = await getAppInfo();
        } catch (err) {
          logsStore.append("app", "warn", parseAppError(err).message);
        }

        // Single app-wide Channel subscriptions + background hydration
        await Promise.allSettled([
          toolsStore.refresh(),
          uiStore.refreshBrowserProfiles(),
          queueStore.init(),
          clipboardStore.init(),
          transcriptsStore.init(),
          historyStore.refresh(),
        ]);

        try {
          const unlisten = await listenNativeFileDrop((event) => {
            if (event.type === "enter") {
              uiStore.dragActive = true;
            } else if (event.type === "leave") {
              uiStore.dragActive = false;
            } else if (event.type === "drop") {
              uiStore.dragActive = false;
              void handleDroppedContent(event.paths, null);
            }
          });
          if (disposed) {
            unlisten();
          } else {
            unlistenNativeDrop = unlisten;
          }
        } catch (err) {
          logsStore.append("app", "warn", `File drop listener unavailable: ${parseAppError(err).message}`);
        }
      } else {
        await clipboardStore.init();
        logsStore.append("app", "info", t("app.browserPreviewNotice"));
      }
    };

    void bootstrap();

    return () => {
      disposed = true;
      unlistenNativeDrop?.();
    };
  });
</script>

<svelte:window
  ondragenter={onWindowDragEnter}
  ondragover={onWindowDragOver}
  ondragleave={onWindowDragLeave}
  ondragend={resetDomDrag}
  onblur={resetDomDrag}
  ondrop={(e) => void onWindowDrop(e)}
  onkeydown={onWindowKeyDown}
/>

<div class="flex h-full w-full overflow-hidden" style="background-color: var(--bg-base);">
  <!-- Persistent Navigation Sidebar -->
  <Sidebar />

  <!-- Main Workspace -->
  <div class="flex min-w-0 flex-1 flex-col overflow-hidden">
    <!-- Missing External Tools Banner -->
    <ToolStatusBanner />
    <ClipboardBanner />

    <!-- Subtle Browser Preview Banner when running outside Tauri -->
    {#if !uiStore.isTauri && settingsStore.loaded}
      <div
        class="border-b px-5 py-1.5 text-center text-[11px]"
        style="background-color: var(--bg-crust); border-color: var(--surface-0); color: var(--text-muted);"
      >
        {t("app.browserPreviewNotice")}
      </div>
    {/if}

    <!-- Active Page Viewport -->
    <main class="min-h-0 flex-1 overflow-y-auto">
      {#if uiStore.activePage === "download"}
        <DownloadPage />
      {:else if uiStore.activePage === "queue"}
        <QueuePage />
      {:else if uiStore.activePage === "search"}
        <SearchPage />
      {:else if uiStore.activePage === "transcripts"}
        {#await import("./pages/TranscriptPage.svelte")}
          <p role="status" class="p-5 text-sm">{t("common.loading")}</p>
        {:then { default: TranscriptPage }}
          <TranscriptPage />
        {:catch}
          <p role="alert" class="badge-red m-5 rounded-lg p-3">{t("transcripts.loadError")}</p>
        {/await}
      {:else if uiStore.activePage === "studio"}
        {#await import("./pages/StudioPage.svelte")}
          <p role="status" class="p-5 text-sm">{t("common.loading")}</p>
        {:then { default: StudioPage }}
          <StudioPage />
        {:catch}
          <p role="alert" class="badge-red m-5 rounded-lg p-3">{t("studio.loadError")}</p>
        {/await}
      {:else if uiStore.activePage === "player"}
        <PlayerPage />
      {:else if uiStore.activePage === "history"}
        <HistoryPage />
      {:else if uiStore.activePage === "logs"}
        <LogsPage />
      {/if}
    </main>
  </div>
</div>

<!-- Window-Wide Drag & Drop Overlay -->
{#if uiStore.dragActive}
  <div
    class="pointer-events-none fixed inset-0 z-40 flex items-center justify-center bg-black/55 p-6 backdrop-blur-xs"
    aria-hidden="true"
  >
    <div
      class="flex max-w-md flex-col items-center rounded-2xl border-2 border-dashed px-10 py-10 text-center"
      style="background-color: var(--bg-mantle); border-color: var(--accent); box-shadow: var(--shadow-modal);"
    >
      <div
        class="mb-3 flex h-14 w-14 items-center justify-center rounded-2xl"
        style="background-color: rgba(var(--accent-rgb), 0.16); color: var(--accent);"
      >
        <Icon name="upload" size={26} />
      </div>
      <div class="text-base font-bold" style="color: var(--text-primary);">
        {t(uiStore.activePage === "studio" ? "studio.title" : "drop.overlayTitle")}
      </div>
      <div class="mt-1 text-xs" style="color: var(--text-secondary);">
        {t(uiStore.activePage === "studio" ? "studio.drop" : "drop.overlaySubtitle")}
      </div>
    </div>
  </div>
{/if}

<!-- Modals & Toasts -->
<PlaylistModal />
<CookieModal />
<CookieLockedModal />
<SettingsModal />
<CommandPalette />
<ToastHost />
<PostQueueCountdownModal />
