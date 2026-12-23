<script lang="ts">
  import { onMount, untrack } from "svelte";
  import {
    getAppInfo,
    isTauriRuntime,
    createFileDropBridge,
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
  import WatchModal from "./lib/components/WatchModal.svelte";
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
    watchesStore,
  } from "./lib/stores";
  import DownloadPage from "./pages/DownloadPage.svelte";
  import HistoryPage from "./pages/HistoryPage.svelte";
  import LogsPage from "./pages/LogsPage.svelte";
  import { isStudioMediaPath } from "./lib/utils/format";
  import PlayerPage from "./pages/PlayerPage.svelte";
  import QueuePage from "./pages/QueuePage.svelte";
  import SearchPage from "./pages/SearchPage.svelte";
  import WatchPage from "./pages/WatchPage.svelte";

  const internalType = "application/x-rpm-internal-drag";
  let dragSource: Node | null = null;
  let dragTarget: EventTarget | null = null;
  let fileBridge: ReturnType<typeof createFileDropBridge> | undefined;

  function resetDomDrag() {
    dragSource = null;
    dragTarget = null;
    uiStore.dragActive = false;
  }

  function onDragStart(e: DragEvent) {
    resetDomDrag();
    dragSource = e.target instanceof Node ? e.target : document;
    // A removed source may never bubble dragend. The marker survives even
    // then, but is absent from the next external drag.
    e.dataTransfer?.setData?.(internalType, "1");
    queueMicrotask(() => { if (e.defaultPrevented) resetDomDrag(); });
  }

  function internalDrag(e: DragEvent): boolean {
    if (dragSource && !dragSource.isConnected) dragSource = null;
    return !!dragSource || !!e.dataTransfer?.types?.includes(internalType);
  }

  function editable(e: DragEvent): boolean {
    const target = e.target;
    return target instanceof HTMLElement && (target.isContentEditable ||
      ((target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement)
        && !target.disabled && !target.readOnly && target.type !== "file"));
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

    const opts = downloadsStore.buildBatchOptions();
    if (cleanPaths.length > 0) {
      await queueStore.importDrop(cleanPaths, cleanText, opts);
    } else if (cleanText) {
      await queueStore.importText(cleanText, opts);
    }
  }

  function onWindowDrag(e: DragEvent) {
    const dt = e.dataTransfer;
    if (!dt) return;
    const types = Array.from(dt.types ?? []);
    const files = types.includes("Files") || !!dt.files?.length;
    if (internalDrag(e)) {
      if (files) e.preventDefault();
      return;
    }
    dragTarget = e.target;
    const text = types.includes("text/plain");
    const link = types.includes("text/uri-list");
    uiStore.dragActive = files || link || (text && !editable(e));
    if (!uiStore.dragActive) return;
    e.preventDefault();
    dt.dropEffect = "copy";
  }

  function onWindowDragLeave(e: DragEvent) {
    // Chromium enters the next child before leaving the previous one.
    if (e.relatedTarget || e.target !== dragTarget) return;
    dragTarget = null;
    uiStore.dragActive = false;
  }

  async function handleFiles(files: File[]) {
    if (!files.length || files.length > 200) {
      toastStore.error(t("drop.fileError"));
      return;
    }
    const paths = await fileBridge?.resolve(files).catch(() => null);
    if (!fileBridge) return;
    if (paths) {
      await handleDroppedContent(paths, null);
      return;
    }
    const chunks: string[] = [];
    let failed = false;
    for (const file of files) {
      if (!/\.txt$/i.test(file.name) || file.size > 2 * 1024 * 1024) {
        failed = true;
        continue;
      }
      try {
        chunks.push(await file.text());
      } catch {
        failed = true;
      }
    }
    if (!fileBridge) return;
    if (failed) toastStore.error(t("drop.fileError"));
    if (chunks.length) await handleDroppedContent([], chunks.join("\n"));
  }

  function onWindowDrop(e: DragEvent) {
    const internal = internalDrag(e);
    resetDomDrag();
    const dt = e.dataTransfer;
    if (!dt) return;
    const files = Array.from(dt.files ?? []);
    const hasFiles = files.length > 0 || dt.types?.includes("Files");
    if (hasFiles) e.preventDefault();
    if (internal) {
      if (!editable(e)) e.preventDefault();
      return;
    }
    const uri = dt.getData("text/uri-list").split(/\r?\n/)
      .map((line) => line.trim()).filter((line) => line && !line.startsWith("#")).join("\n");
    const plain = dt.getData("text/plain").trim();
    const link = [uri, plain].find((value) => /https?:\/\/\S+/i.test(value));
    if (!link && !hasFiles && editable(e)) return;
    e.preventDefault();
    // Read the data and post the File objects before yielding to the browser.
    if (link) void handleDroppedContent([], link);
    else if (hasFiles) void handleFiles(files);
    else if (uri || plain) void handleDroppedContent([], uri || plain);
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
      // Cookies and settings open on top of the dialog.
      if (!uiStore.closeTopmostModal()) watchesStore.closeEditor();
    }
  }

  // Derived so that saving unrelated settings does not restart the timer.
  let checkYtdlpUpdates = $derived(
    uiStore.isTauri && settingsStore.loaded && settingsStore.data.check_ytdlp_updates
  );
  $effect(() => {
    if (!checkYtdlpUpdates) return;
    untrack(() => void toolsStore.checkYtdlpUpdate());
    // The store asks at most once a day. The hourly tick only retries failed checks.
    const timer = setInterval(() => void toolsStore.checkYtdlpUpdate(), 60 * 60 * 1000);
    return () => clearInterval(timer);
  });

  let checkAppUpdates = $derived(
    uiStore.isTauri && settingsStore.loaded && settingsStore.data.check_app_updates
  );
  $effect(() => {
    if (!checkAppUpdates) return;
    untrack(() => void toolsStore.checkAppUpdateQuietly());
    const timer = setInterval(() => void toolsStore.checkAppUpdateQuietly(), 60 * 60 * 1000);
    return () => clearInterval(timer);
  });

  onMount(() => {
    let disposed = false;
    fileBridge = createFileDropBridge();
    // Capture drops before any child can stop propagation or navigate the webview.
    window.addEventListener("dragstart", onDragStart, true);
    window.addEventListener("dragenter", onWindowDrag, true);
    window.addEventListener("dragover", onWindowDrag, true);
    window.addEventListener("dragleave", onWindowDragLeave, true);
    window.addEventListener("drop", onWindowDrop, true);
    window.addEventListener("dragend", resetDomDrag, true);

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
          watchesStore.init(),
          historyStore.refresh(),
        ]);
      } else {
        await clipboardStore.init();
        logsStore.append("app", "info", t("app.browserPreviewNotice"));
      }
    };

    void bootstrap();

    return () => {
      disposed = true;
      window.removeEventListener("dragstart", onDragStart, true);
      window.removeEventListener("dragenter", onWindowDrag, true);
      window.removeEventListener("dragover", onWindowDrag, true);
      window.removeEventListener("dragleave", onWindowDragLeave, true);
      window.removeEventListener("drop", onWindowDrop, true);
      window.removeEventListener("dragend", resetDomDrag, true);
      resetDomDrag();
      fileBridge?.dispose();
      fileBridge = undefined;
    };
  });
</script>

<svelte:window
  onblur={resetDomDrag}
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
      {:else if uiStore.activePage === "watch"}
        <WatchPage />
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
{#if watchesStore.editor}
  <WatchModal editor={watchesStore.editor} />
{/if}
<CookieModal />
<CookieLockedModal />
<SettingsModal />
<CommandPalette />
<ToastHost />
<PostQueueCountdownModal />
