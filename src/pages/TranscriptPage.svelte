<script lang="ts">
  import { onMount } from "svelte";
  import SpeechFallback from "../lib/components/SpeechFallback.svelte";
  import { speechStore } from "../lib/stores/speech.svelte";
  import {
    MAX_CUSTOM_PROMPT_RECIPES,
    TRANSCRIPT_OUTPUT_FORMATS,
    copyToClipboard,
    parseAppError,
    pickDirectory,
    pickFile,
    STUDIO_MEDIA_EXTENSIONS,
    saveFile,
    type TranscriptProgress,
    type TranscriptPreviewResult,
    type TranscriptQueueStatus,
    type TranscriptSearchMatch,
  } from "../lib/api";
  import ErrorNotice from "../lib/components/ErrorNotice.svelte";
  import Icon, { type IconName } from "../lib/components/Icon.svelte";
  import { t, type TranslationKey } from "../lib/i18n/index.svelte";
  import {
    downloadsStore,
    historyStore,
    settingsStore,
    toastStore,
    transcriptsStore,
    uiStore,
    type TranscriptSubTab,
  } from "../lib/stores";
  import { errorSummary } from "../lib/utils/errorHints";
  import { formatBytes, formatSecondsTimestamp, formatIsoTimestamp } from "../lib/utils/format";
  import { parseTranscriptLineTimestamp, findMatchingLocalMediaForTranscript, estimateTokenCount, formatTranscriptForLlm, getBuiltinPromptRecipes } from "../lib/utils/transcriptLlm";

  onMount(() => { void speechStore.refresh(); });

  function progressText({ action, message }: TranscriptProgress): string {
    if (action === "speech_audio") return t("speech.audio");
    if (action === "speech_wait") return t("speech.wait");
    if (action === "speech") return t("speech.progress", { percent: message.replace("%", "") });
    if (action === "saved" && message.startsWith("speech, ")) return t("speech.source", { language: message.slice(8) });
    if (message === "no_speech") return t("speech.none");
    return action === "error" ? errorSummary(message) : message;
  }

  function progressPercent(progress: TranscriptProgress | null): number {
    if (!progress || progress.total <= 0) return 0;
    if (progress.action === "speech") return parseInt(progress.message, 10);
    if (progress.action.startsWith("speech_")) return 0;
    return Math.min(100, (progress.index / progress.total) * 100);
  }

  let queueBatchText = $state<string>("");
  let confirmClearJobs = $state<boolean>(false);
  let confirmClearQueue = $state<boolean>(false);
  let clearJobsTimer: ReturnType<typeof setTimeout> | null = null;
  let clearQueueTimer: ReturnType<typeof setTimeout> | null = null;

  $effect(() => {
    return () => {
      if (clearJobsTimer) clearTimeout(clearJobsTimer);
      if (clearQueueTimer) clearTimeout(clearQueueTimer);
    };
  });

  const subTabs: { id: TranscriptSubTab; labelKey: TranslationKey; icon: IconName }[] = [
    { id: "archive", labelKey: "transcripts.tabArchive", icon: "transcripts" },
    { id: "queue", labelKey: "transcripts.tabQueue", icon: "queue" },
    { id: "history", labelKey: "transcripts.tabHistory", icon: "history" },
    { id: "preview", labelKey: "transcripts.tabPreview", icon: "eye" },
  ];

  function switchTab(tab: TranscriptSubTab) {
    transcriptsStore.activeTab = tab;
    if (tab === "history") {
      void transcriptsStore.loadJobs();
    } else if (tab === "preview" && transcriptsStore.previewFiles.length === 0) {
      void transcriptsStore.loadPreviewFiles();
    }
  }

  async function browseOutputDir() {
    const picked = await pickDirectory(
      t("transcripts.outputDir"),
      transcriptsStore.request.output_dir
    );
    if (picked) {
      transcriptsStore.request.output_dir = picked;
    }
  }

  async function browsePreviewRootDir() {
    const picked = await pickDirectory(
      t("transcripts.previewRootDir"),
      transcriptsStore.previewRootDir
    );
    if (picked) {
      await transcriptsStore.loadPreviewFiles(picked);
    }
  }

  function parseOptionalPositiveInt(raw: string): number | null {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    const parsed = Number.parseInt(trimmed, 10);
    return Number.isInteger(parsed) && parsed >= 1 ? parsed : null;
  }

  async function addBatchToQueue() {
    if (!queueBatchText.trim()) return;
    const added = await transcriptsStore.addBatchUrlsToQueue(queueBatchText);
    if (added.length > 0) {
      queueBatchText = "";
    }
  }

  async function handleClearJobs() {
    if (!confirmClearJobs) {
      confirmClearJobs = true;
      if (clearJobsTimer) clearTimeout(clearJobsTimer);
      clearJobsTimer = setTimeout(() => {
        confirmClearJobs = false;
        clearJobsTimer = null;
      }, 3000);
      return;
    }
    if (clearJobsTimer) {
      clearTimeout(clearJobsTimer);
      clearJobsTimer = null;
    }
    confirmClearJobs = false;
    await transcriptsStore.clearJobs();
  }

  async function handleClearQueueAll() {
    if (!confirmClearQueue) {
      confirmClearQueue = true;
      if (clearQueueTimer) clearTimeout(clearQueueTimer);
      clearQueueTimer = setTimeout(() => {
        confirmClearQueue = false;
        clearQueueTimer = null;
      }, 3000);
      return;
    }
    if (clearQueueTimer) {
      clearTimeout(clearQueueTimer);
      clearQueueTimer = null;
    }
    confirmClearQueue = false;
    await transcriptsStore.clearQueue(false);
  }

  function statusLabel(rawStatus: string): string {
    const key = `transcripts.status.${rawStatus.toLowerCase()}` as TranslationKey;
    const translated = t(key);
    return translated === key ? rawStatus : translated;
  }

  function toggleCaseSensitive() {
    transcriptsStore.previewCaseSensitive = !transcriptsStore.previewCaseSensitive;
    if (transcriptsStore.previewResult && transcriptsStore.previewQuery.trim()) {
      void transcriptsStore.openPreviewFile(transcriptsStore.previewResult.file.path);
    }
    if (transcriptsStore.dirSearchResult && transcriptsStore.dirSearchQuery.trim()) {
      void transcriptsStore.searchDirectory();
    }
  }

  function queueStatusBadge(status: TranscriptQueueStatus): string {
    switch (status) {
      case "running":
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

  let previewSourceUrl = $derived(transcriptsStore.previewResult?.file.url?.trim()
    || transcriptsStore.previewResult?.frontmatter.url?.trim() || null);
  let clipStart = $state<number | null>(null);
  let clipEnd = $state<number | null>(null);
  let rangeStart = $derived(Math.min(clipStart ?? 0, clipEnd ?? Infinity));
  let rangeEnd = $derived(clipEnd == null ? null : Math.max(clipStart ?? 0, clipEnd));

  function clearClip() {
    clipStart = clipEnd = null;
  }

  $effect(() => {
    transcriptsStore.selectedFilePath;
    clearClip();
  });

  async function cutClip(preview: TranscriptPreviewResult) {
    const range = { startSeconds: rangeStart, endSeconds: rangeEnd ?? undefined };
    try {
      const path = findMatchingLocalMediaForTranscript(historyStore.entries, previewSourceUrl,
        preview.file.video_id ?? preview.frontmatter.video_id)
        ?? await pickFile(t("studio.media"), [{ name: t("studio.media"), extensions: [...STUDIO_MEDIA_EXTENSIONS] }]);
      if (path) uiStore.sendToStudio(path, "trim", range);
    } catch (err) {
      toastStore.error(parseAppError(err).message);
    }
  }

  interface LineSegment {
    text: string;
    highlighted: boolean;
  }

  let previewMatchesByLine = $derived.by(() => {
    const map = new Map<number, TranscriptSearchMatch[]>();
    const matches = transcriptsStore.previewResult?.matches ?? [];
    for (const m of matches) {
      let list = map.get(m.line_number);
      if (!list) {
        list = [];
        map.set(m.line_number, list);
      }
      list.push(m);
    }
    for (const list of map.values()) {
      if (list.length > 1) {
        list.sort((a, b) => a.column_start - b.column_start);
      }
    }
    return map;
  });

  function buildLineSegments(
    line: string,
    lineMatches: TranscriptSearchMatch[], prefixLength: number
  ): LineSegment[] {
    // Rust reports code points. Walk UTF-16 only up to the last highlight.
    const segments: LineSegment[] = [];
    let column = 0;
    let offset = 0;
    function appendUntil(target: number, highlighted: boolean) {
      const start = offset;
      while (column < target && offset < line.length) {
        offset += line.codePointAt(offset)! > 0xffff ? 2 : 1;
        column++;
      }
      if (offset > start) segments.push({ text: line.slice(start, offset), highlighted });
    }
    for (const m of lineMatches) {
      appendUntil(Math.max(0, Math.min(line.length, m.column_start - prefixLength)), false);
      appendUntil(Math.max(0, Math.min(line.length, m.column_end - prefixLength)), true);
    }
    if (offset < line.length) segments.push({ text: line.slice(offset), highlighted: false });
    return segments;
  }

  const pageSize = 400;
  // A new preview resets the override. Search results always expose every highlight.
  let lineLimit = $derived.by(() => {
    const preview = transcriptsStore.previewResult;
    return preview?.query || preview?.matches.length ? Infinity : pageSize;
  });
  const previewLines = $derived.by(() => {
    const body = transcriptsStore.previewResult?.body ?? "";
    const lines = body.split(/\r?\n/, Number.isFinite(lineLimit) ? lineLimit + 1 : undefined);
    const more = lines.length > lineLimit;
    if (more) lines.pop();
    return { lines, more };
  });

  let previewFrontmatterEntries = $derived(
    transcriptsStore.previewResult
      ? Object.entries(transcriptsStore.previewResult.frontmatter)
      : []
  );

  async function copyPreviewText() {
    if (!transcriptsStore.previewResult) return;
    if (await copyToClipboard(transcriptsStore.previewResult.content)) {
      toastStore.info(t("common.copied"));
    }
  }

  let builtinRecipes = $derived(getBuiltinPromptRecipes());
  let customRecipes = $derived(settingsStore.data.llm_prompt_recipes);
  let allPromptRecipes = $derived([...builtinRecipes, ...customRecipes]);
  let activePromptRecipe = $derived(allPromptRecipes.find((r) => r.id === transcriptsStore.selectedPromptRecipeId)
    ?? builtinRecipes[0]);
  let managingRecipes = $state(false);
  let recipeName = $state("");
  let recipePrompt = $state("");
  let stripTimestamps = $state(true);

  async function saveRecipe() {
    const saved = await transcriptsStore.saveCustomPromptRecipe({
      name: recipeName, prompt: recipePrompt, strip_timestamps: stripTimestamps,
    });
    if (saved) {
      recipeName = recipePrompt = "";
      stripTimestamps = true;
    }
  }

  async function copyForLlm(preview: TranscriptPreviewResult) {
    const { text, words, tokens } = formatTranscriptForLlm(preview, activePromptRecipe);
    if (await copyToClipboard(text)) {
      toastStore.success(t("transcripts.copiedForLlm", { words, tokens }), {
        detail: preview.truncated ? t("transcripts.previewTruncated") : undefined,
      });
    } else {
      toastStore.error(t("transcripts.copyFailed"));
    }
  }

  async function mergeMarkdown(jobDir?: string) {
    const { previewRootDir, previewChannelFilter, previewFileFilter, mergeStripTimestamps } = transcriptsStore;
    const selection = jobDir ? { rootDir: jobDir } : {
      rootDir: previewRootDir,
      channelSlug: previewChannelFilter === "all" ? null : previewChannelFilter,
      filePaths: previewFileFilter.trim() ? transcriptsStore.filteredPreviewFiles.map((f) => f.path) : null,
    };
    try {
      const path = await saveFile(t("transcripts.mergeExportTitle"), [
        { name: t("transcripts.markdown"), extensions: ["md"] },
      ], t("transcripts.mergeFilename"));
      if (path) await transcriptsStore.exportMerged(path, { ...selection, stripTimestamps: mergeStripTimestamps });
    } catch (err) {
      toastStore.error(parseAppError(err).message);
    }
  }
</script>

<div class="mx-auto flex max-w-6xl flex-col gap-4 p-5 pb-10">
  <!-- Header -->
  <header class="flex flex-wrap items-center justify-between gap-3">
    <div>
      <h1 class="text-xl font-bold tracking-tight" style="color: var(--text-primary);">
        {t("transcripts.title")}
      </h1>
      <p class="mt-0.5 text-xs" style="color: var(--text-muted);">
        {t("transcripts.subtitle")}
      </p>
    </div>

    <!-- Sub-tab switcher -->
    <div
      class="flex flex-wrap gap-1 rounded-xl border p-1"
      style="background-color: var(--bg-mantle); border-color: var(--surface-0);"
      role="tablist"
    >
      {#each subTabs as tab (tab.id)}
        {@const active = transcriptsStore.activeTab === tab.id}
        <button
          type="button"
          role="tab"
          aria-selected={active}
          onclick={() => switchTab(tab.id)}
          class="flex cursor-pointer items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold transition-colors"
          style={active
            ? "background-color: rgba(var(--accent-rgb), 0.18); color: var(--accent);"
            : "background-color: transparent; color: var(--text-secondary);"}
        >
          <Icon name={tab.icon} size={13} />
          <span>{t(tab.labelKey)}</span>
          {#if tab.id === "queue" && transcriptsStore.pendingQueueCount > 0}
            <span class="badge-accent tabular-nums rounded-full px-1.5 py-0.5 text-[10px]">
              {transcriptsStore.pendingQueueCount}
            </span>
          {/if}
        </button>
      {/each}
    </div>
  </header>

  <!-- TAB 1: Archive & Options -->
  {#if transcriptsStore.activeTab === "archive"}
    <section class="panel-card space-y-4 p-4">
      <form
        class="flex flex-wrap gap-2"
        onsubmit={(e) => {
          e.preventDefault();
          if (!transcriptsStore.runningSingle) {
            void transcriptsStore.runSingle();
          }
        }}
      >
        <input
          type="url"
          class="input-field min-w-64 flex-1 px-3.5 py-2.5 text-sm"
          placeholder={t("transcripts.urlPlaceholder")}
          bind:value={transcriptsStore.request.url}
          disabled={transcriptsStore.runningSingle}
        />

        <button
          type="button"
          onclick={() => void transcriptsStore.addCurrentToQueue()}
          disabled={!transcriptsStore.request.url.trim()}
          class="btn-secondary flex items-center gap-1.5 px-3.5 py-2 text-xs"
        >
          <Icon name="plus" size={14} />
          <span>{t("transcripts.addToQueue")}</span>
        </button>

        {#if transcriptsStore.runningSingle}
          <button
            type="button"
            disabled={transcriptsStore.cancellingSingle}
            onclick={() => void transcriptsStore.cancelSingle()}
            class="btn-danger flex items-center gap-1.5 px-4 py-2 text-xs"
          >
            <Icon name="stop" size={14} />
            <span>
              {transcriptsStore.cancellingSingle
                ? t("download.cancelling")
                : t("transcripts.cancelRun")}
            </span>
          </button>
        {:else}
          <button
            type="submit"
            disabled={!transcriptsStore.request.url.trim()}
            class="btn-primary flex items-center gap-1.5 px-5 py-2 text-xs"
          >
            <Icon name="transcripts" size={14} />
            <span>{t("transcripts.runNow")}</span>
          </button>
        {/if}
      </form>

      <!-- Output Dir, Languages, Format -->
      <div class="grid grid-cols-1 gap-3 lg:grid-cols-4">
        <div class="flex flex-col gap-1 text-xs lg:col-span-2">
          <span class="font-medium" style="color: var(--text-secondary);">
            {t("transcripts.outputDir")}
          </span>
          <div class="flex gap-2">
            <input
              type="text"
              class="input-field min-w-0 flex-1 px-3 py-2 text-sm"
              bind:value={transcriptsStore.request.output_dir}
              disabled={transcriptsStore.runningSingle}
            />
            <button
              type="button"
              onclick={() => void browseOutputDir()}
              disabled={transcriptsStore.runningSingle}
              class="btn-secondary flex shrink-0 items-center gap-1.5 px-3 py-2 text-xs"
            >
              <Icon name="folder" size={14} />
              <span>{t("common.browse")}</span>
            </button>
          </div>
        </div>

        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium" style="color: var(--text-secondary);">
            {t("transcripts.languages")}
          </span>
          <input
            type="text"
            class="input-field px-3 py-2 text-sm"
            placeholder="en,en-US,en-GB,en-orig"
            title={t("transcripts.languagesHint")}
            bind:value={transcriptsStore.languagesCsv}
            disabled={transcriptsStore.runningSingle}
          />
        </label>

        <label class="flex flex-col gap-1 text-xs">
          <span class="font-medium" style="color: var(--text-secondary);">
            {t("transcripts.outputFormat")}
          </span>
          <select
            class="input-field px-3 py-2 text-sm"
            bind:value={transcriptsStore.request.output_format}
            disabled={transcriptsStore.runningSingle}
          >
            {#each TRANSCRIPT_OUTPUT_FORMATS as fmt (fmt)}
              <option value={fmt}>
                {fmt === "both"
                  ? t("transcripts.formatBoth")
                  : fmt === "txt"
                    ? t("transcripts.formatTxt")
                    : t("transcripts.formatMd")}
              </option>
            {/each}
          </select>
        </label>
      </div>

      <!-- All v1.6.2 Boolean Flags -->
      <div class="panel-inset space-y-2.5 p-3.5">
        <div class="text-xs font-semibold" style="color: var(--text-primary);">
          {t("transcripts.flagsTitle")}
        </div>
        <div class="grid grid-cols-1 gap-2.5 text-xs sm:grid-cols-2 lg:grid-cols-3">
          <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
            <input
              type="checkbox"
              bind:checked={transcriptsStore.request.timestamps}
              disabled={transcriptsStore.runningSingle}
              class="h-4 w-4 accent-[var(--accent)]"
            />
            <span>{t("transcripts.timestamps")}</span>
          </label>
          <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
            <input
              type="checkbox"
              bind:checked={transcriptsStore.request.metadata_only}
              disabled={transcriptsStore.runningSingle}
              class="h-4 w-4 accent-[var(--accent)]"
            />
            <span>{t("transcripts.metadataOnly")}</span>
          </label>
          <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
            <input
              type="checkbox"
              bind:checked={transcriptsStore.request.dry_run}
              disabled={transcriptsStore.runningSingle}
              class="h-4 w-4 accent-[var(--accent)]"
            />
            <span>{t("transcripts.dryRun")}</span>
          </label>
          <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
            <input
              type="checkbox"
              bind:checked={transcriptsStore.request.force}
              disabled={transcriptsStore.runningSingle}
              class="h-4 w-4 accent-[var(--accent)]"
            />
            <span>{t("transcripts.force")}</span>
          </label>
          <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
            <input
              type="checkbox"
              bind:checked={transcriptsStore.request.manual_only}
              disabled={transcriptsStore.runningSingle}
              class="h-4 w-4 accent-[var(--accent)]"
            />
            <span>{t("transcripts.manualOnly")}</span>
          </label>
          <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
            <input
              type="checkbox"
              bind:checked={transcriptsStore.request.auto_fallback}
              disabled={transcriptsStore.runningSingle || transcriptsStore.request.manual_only}
              class="h-4 w-4 accent-[var(--accent)]"
            />
            <span>{t("transcripts.autoFallback")}</span>
          </label>
          <label class="flex cursor-pointer items-center gap-2" style="color: var(--text-secondary);">
            <input
              type="checkbox"
              bind:checked={transcriptsStore.request.keep_cues}
              disabled={transcriptsStore.runningSingle}
              class="h-4 w-4 accent-[var(--accent)]"
            />
            <span>{t("transcripts.keepCues")}</span>
          </label>
        </div>
        <SpeechFallback bind:checked={transcriptsStore.request.speech_fallback} disabled={transcriptsStore.runningSingle} />
      </div>

      <!-- Range & Throttling Controls -->
      <div class="panel-inset space-y-2.5 p-3.5">
        <div class="text-xs font-semibold" style="color: var(--text-primary);">
          {t("transcripts.rangeTitle")}
        </div>
        <div class="grid grid-cols-2 items-end gap-3 sm:grid-cols-4 lg:grid-cols-7">
          <label class="flex flex-col gap-1 text-xs">
            <span style="color: var(--text-muted);">{t("transcripts.startIndex")}</span>
            <input
              type="number"
              min="1"
              class="input-field tabular-nums px-2.5 py-1.5 text-xs"
              value={transcriptsStore.request.start_index ?? ""}
              oninput={(e) => {
                const val = parseOptionalPositiveInt(
                  (e.currentTarget as HTMLInputElement).value
                );
                transcriptsStore.request.start_index = val;
                if (val !== null) {
                  transcriptsStore.request.max_videos = null;
                }
              }}
              disabled={transcriptsStore.runningSingle}
            />
          </label>
          <label class="flex flex-col gap-1 text-xs">
            <span style="color: var(--text-muted);">{t("transcripts.endIndex")}</span>
            <input
              type="number"
              min="1"
              class="input-field tabular-nums px-2.5 py-1.5 text-xs"
              value={transcriptsStore.request.end_index ?? ""}
              oninput={(e) => {
                const val = parseOptionalPositiveInt(
                  (e.currentTarget as HTMLInputElement).value
                );
                transcriptsStore.request.end_index = val;
                if (val !== null) {
                  transcriptsStore.request.max_videos = null;
                }
              }}
              disabled={transcriptsStore.runningSingle}
            />
          </label>
          <label class="flex flex-col gap-1 text-xs">
            <span style="color: var(--text-muted);">{t("transcripts.maxVideos")}</span>
            <input
              type="number"
              min="1"
              class="input-field tabular-nums px-2.5 py-1.5 text-xs"
              value={transcriptsStore.request.max_videos ?? ""}
              oninput={(e) => {
                const val = parseOptionalPositiveInt(
                  (e.currentTarget as HTMLInputElement).value
                );
                transcriptsStore.request.max_videos = val;
                if (val !== null) {
                  transcriptsStore.request.start_index = null;
                  transcriptsStore.request.end_index = null;
                }
              }}
              disabled={transcriptsStore.runningSingle}
            />
          </label>
          <label class="flex flex-col gap-1 text-xs">
            <span style="color: var(--text-muted);">{t("transcripts.retries")}</span>
            <input
              type="number"
              min="1"
              max="20"
              class="input-field tabular-nums px-2.5 py-1.5 text-xs"
              bind:value={transcriptsStore.request.retries}
              disabled={transcriptsStore.runningSingle}
            />
          </label>
          <label class="flex flex-col gap-1 text-xs">
            <span style="color: var(--text-muted);">{t("transcripts.retryDelay")}</span>
            <input
              type="number"
              min="0"
              step="0.5"
              class="input-field tabular-nums px-2.5 py-1.5 text-xs"
              bind:value={transcriptsStore.request.retry_delay}
              disabled={transcriptsStore.runningSingle}
            />
          </label>
          <label class="flex flex-col gap-1 text-xs">
            <span style="color: var(--text-muted);">{t("transcripts.delay")}</span>
            <input
              type="number"
              min="0"
              step="0.1"
              class="input-field tabular-nums px-2.5 py-1.5 text-xs"
              bind:value={transcriptsStore.request.delay}
              disabled={transcriptsStore.runningSingle}
            />
          </label>
          <label class="flex flex-col gap-1 text-xs">
            <span style="color: var(--text-muted);">{t("transcripts.progressInterval")}</span>
            <input
              type="number"
              min="1"
              max="1000"
              class="input-field tabular-nums px-2.5 py-1.5 text-xs"
              bind:value={transcriptsStore.request.progress_interval}
              disabled={transcriptsStore.runningSingle}
            />
          </label>
        </div>
      </div>

      {#if transcriptsStore.singleError}
        <ErrorNotice message={transcriptsStore.singleError} />
      {/if}
    </section>

    <!-- Live Standalone Progress -->
    {#if transcriptsStore.runningSingle || transcriptsStore.singleProgress}
      {@const prog = transcriptsStore.singleProgress}
      {@const pct = progressPercent(prog)}
      <section class="panel-card space-y-2.5 p-4">
        <div class="flex flex-wrap items-center justify-between gap-2 text-xs">
          <div class="flex items-center gap-2">
            <span class="font-semibold" style="color: var(--text-primary);">
              {t("transcripts.liveProgress")}
            </span>
            {#if prog}
              <span class="badge-accent rounded-full px-2 py-0.5 text-[11px] font-semibold">
                {prog.action.startsWith("speech") ? t("speech.title") : prog.action}
              </span>
            {/if}
          </div>
          {#if prog}
            <span class="tabular-nums font-bold" style="color: var(--accent);">
              {prog.index} / {prog.total} ({pct.toFixed(0)}%)
            </span>
          {/if}
        </div>

        <div class="h-2 w-full overflow-hidden rounded-full" style="background-color: var(--bg-crust);">
          {#if transcriptsStore.runningSingle && !prog}
            <div class="animate-indeterminate h-full w-1/3 rounded-full" style="background-color: var(--accent);"></div>
          {:else}
            <div class="h-full rounded-full transition-[width] duration-150" style={`width: ${pct}%; background-color: var(--accent);`}></div>
          {/if}
        </div>

        {#if prog}
          <div class="text-xs" style="color: var(--text-secondary);">
            <strong style="color: var(--text-primary);">{prog.title}</strong> — {progressText(prog)}
          </div>
        {/if}

        {#if transcriptsStore.recentLines.length > 0}
          <div
            class="max-h-28 overflow-y-auto rounded-lg border p-2.5 font-mono text-[11px]"
            style="background-color: var(--bg-crust); border-color: var(--surface-0); color: var(--text-muted);"
          >
            {#each transcriptsStore.recentLines.slice(-6) as line, i (`${i}-${line}`)}
              <div class="truncate">{line}</div>
            {/each}
          </div>
        {/if}
      </section>
    {/if}

    <!-- Latest Transcript Report Card -->
    {#if transcriptsStore.lastReport}
      {@const rep = transcriptsStore.lastReport}
      <section class="panel-card space-y-3 p-4">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div>
            <span class="text-xs font-semibold uppercase tracking-wider" style="color: var(--accent);">
              {t("transcripts.lastReport")}
            </span>
            <h3 class="text-base font-bold" style="color: var(--text-primary);">
              {rep.channel_name}
            </h3>
          </div>
          <div class="flex flex-wrap gap-1.5 text-xs">
            <span class="badge-muted rounded-full px-2.5 py-0.5 uppercase">{rep.output_format}</span>
            {#if rep.dry_run}
              <span class="badge-yellow rounded-full px-2.5 py-0.5">{t("transcripts.badgeDryRun")}</span>
            {/if}
            {#if rep.metadata_only}
              <span class="badge-sapphire rounded-full px-2.5 py-0.5">{t("transcripts.badgeMetadataOnly")}</span>
            {/if}
            {#if rep.timestamps}
              <span class="badge-accent rounded-full px-2.5 py-0.5">[HH:MM:SS]</span>
            {/if}
          </div>
        </div>

        <div class="grid grid-cols-2 gap-2.5 text-xs sm:grid-cols-5">
          {#if rep.metadata_only}
            <div class="panel-inset p-2.5">
              <div style="color: var(--text-muted);">{t("transcripts.reportSelected")}</div>
              <div class="tabular-nums mt-0.5 text-lg font-bold" style="color: var(--accent);">
                {rep.selected_count ?? rep.total_videos}
              </div>
            </div>
          {:else if rep.dry_run}
            <div class="panel-inset p-2.5">
              <div style="color: var(--text-muted);">{t("transcripts.reportPlannedProcess")}</div>
              <div class="tabular-nums mt-0.5 text-lg font-bold" style="color: var(--green);">
                {rep.would_process_count ?? 0}
              </div>
            </div>
            <div class="panel-inset p-2.5">
              <div style="color: var(--text-muted);">{t("transcripts.reportPlannedSkip")}</div>
              <div class="tabular-nums mt-0.5 text-lg font-bold" style="color: var(--text-secondary);">
                {rep.would_skip_existing_count ?? 0}
              </div>
            </div>
            <div class="panel-inset p-2.5">
              <div style="color: var(--text-muted);">{t("transcripts.reportPlannedRepair")}</div>
              <div class="tabular-nums mt-0.5 text-lg font-bold" style="color: var(--yellow);">
                {rep.would_repair_partial_count ?? 0}
              </div>
            </div>
          {:else}
            <div class="panel-inset p-2.5">
              <div style="color: var(--text-muted);">{t("transcripts.reportProcessed")}</div>
              <div class="tabular-nums mt-0.5 text-lg font-bold" style="color: var(--green);">
                {rep.processed_count ?? 0}
              </div>
            </div>
            <div class="panel-inset p-2.5">
              <div style="color: var(--text-muted);">{t("transcripts.reportSkipped")}</div>
              <div class="tabular-nums mt-0.5 text-lg font-bold" style="color: var(--text-secondary);">
                {rep.skipped_count ?? 0}
              </div>
            </div>
            <div class="panel-inset p-2.5">
              <div style="color: var(--text-muted);">{t("transcripts.reportExisting")}</div>
              <div class="tabular-nums mt-0.5 text-lg font-bold" style="color: var(--sapphire);">
                {rep.existing_count ?? 0}
              </div>
            </div>
            <div class="panel-inset p-2.5">
              <div style="color: var(--text-muted);">{t("transcripts.reportRepaired")}</div>
              <div class="tabular-nums mt-0.5 text-lg font-bold" style="color: var(--yellow);">
                {rep.partial_repaired_count ?? 0}
              </div>
            </div>
            <div class="panel-inset p-2.5">
              <div style="color: var(--text-muted);">{t("transcripts.reportErrors")}</div>
              <div class="tabular-nums mt-0.5 text-lg font-bold" style="color: var(--red);">
                {rep.error_count ?? 0}
              </div>
            </div>
          {/if}
        </div>

        <div class="max-h-40 space-y-1 overflow-y-auto text-xs">
          {#each rep.processed?.filter(item => item.subtitle_type === "speech") ?? [] as item (item.index)}
            <p>{item.title} — {t("speech.source", { language: item.subtitle_lang })}</p>
          {/each}
          {#each rep.skipped?.filter(item => item.reason === "no_speech" || item.error) ?? [] as item (item.index)}
            {#if item.reason === "no_speech"}
              <p>{item.title} — {t("speech.none")}</p>
            {:else if item.error}
              <p style="color: var(--red);">{item.title} — {errorSummary(item.error)}</p>
            {/if}
          {/each}
        </div>
        <div class="flex flex-wrap gap-2 pt-1">
          {#if rep.output_path}
            <button
              type="button"
              onclick={() => void uiStore.openPath(rep.output_path)}
              class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
            >
              <Icon name="folder-open" size={13} />
              <span>{t("transcripts.openOutputDir")}</span>
            </button>
            <button
              type="button"
              onclick={() => void transcriptsStore.jumpToPreviewFolder(rep.output_path)}
              class="btn-primary flex items-center gap-1.5 px-3 py-1.5 text-xs"
            >
              <Icon name="eye" size={13} />
              <span>{t("transcripts.browsePreview")}</span>
            </button>
          {/if}
          {#if rep.report_path}
            <button
              type="button"
              onclick={() => void uiStore.openPath(rep.report_path!)}
              class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
            >
              <Icon name="file" size={13} />
              <span>{t("transcripts.openReport")}</span>
            </button>
          {/if}
          {#if rep.index_path}
            <button
              type="button"
              onclick={() => void uiStore.openPath(rep.index_path!)}
              class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
            >
              <Icon name="file" size={13} />
              <span>{t("transcripts.openIndex")}</span>
            </button>
          {/if}
          {#if rep.videos_json_path}
            <button
              type="button"
              onclick={() => void uiStore.openPath(rep.videos_json_path!)}
              class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
            >
              <Icon name="file" size={13} />
              <span>{t("transcripts.openVideosJson")}</span>
            </button>
          {/if}
          {#if rep.videos_csv_path}
            <button
              type="button"
              onclick={() => void uiStore.openPath(rep.videos_csv_path!)}
              class="btn-secondary flex items-center gap-1.5 px-3 py-1.5 text-xs"
            >
              <Icon name="file" size={13} />
              <span>{t("transcripts.openVideosCsv")}</span>
            </button>
          {/if}
        </div>
      </section>
    {/if}

  <!-- TAB 2: Sequential Multi-URL Transcript Queue -->
  {:else if transcriptsStore.activeTab === "queue"}
    <section class="panel-card space-y-3 p-4">
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="tabular-nums flex flex-wrap items-center gap-3 text-xs">
          <span style="color: var(--text-muted);">{t("queue.statTotal")}: <strong style="color: var(--text-primary);">{transcriptsStore.summary.total}</strong></span>
          <span style="color: var(--text-muted);">{t("queue.statQueued")}: <strong style="color: var(--text-primary);">{transcriptsStore.summary.queued}</strong></span>
          <span style="color: var(--accent);">{t("queue.statDownloading")}: <strong>{transcriptsStore.summary.running_count}</strong></span>
          <span style="color: var(--green);">{t("queue.statDone")}: <strong>{transcriptsStore.summary.done}</strong></span>
          <span style="color: var(--red);">{t("queue.statError")}: <strong>{transcriptsStore.summary.error}</strong></span>
        </div>

        <div class="flex flex-wrap items-center gap-2">
          {#if transcriptsStore.summary.running}
            <button
              type="button"
              onclick={() => void transcriptsStore.stopQueue()}
              class="btn-danger flex items-center gap-1.5 px-4 py-1.5 text-xs"
            >
              <Icon name="stop" size={13} />
              <span>{t("transcripts.queueStop")}</span>
            </button>
          {:else}
            <button
              type="button"
              disabled={transcriptsStore.summary.queued === 0}
              onclick={() => void transcriptsStore.startQueue()}
              class="btn-primary flex items-center gap-1.5 px-4 py-1.5 text-xs"
            >
              <Icon name="play" size={13} />
              <span>{t("transcripts.queueStart")}</span>
            </button>
          {/if}

          <button
            type="button"
            disabled={transcriptsStore.summary.error + transcriptsStore.summary.cancelled === 0}
            onclick={() => void transcriptsStore.retryFailedQueue()}
            class="btn-secondary px-3 py-1.5 text-xs"
          >
            {t("queue.retryFailed")}
          </button>

          <button
            type="button"
            disabled={transcriptsStore.summary.done + transcriptsStore.summary.error + transcriptsStore.summary.cancelled === 0}
            onclick={() => void transcriptsStore.clearQueue(true)}
            class="btn-secondary px-3 py-1.5 text-xs"
          >
            {t("queue.clearFinished")}
          </button>

          <button
            type="button"
            disabled={transcriptsStore.queueItems.length === 0}
            onclick={() => void handleClearQueueAll()}
            class={confirmClearQueue ? "btn-danger px-3 py-1.5 text-xs" : "btn-ghost px-3 py-1.5 text-xs"}
          >
            {confirmClearQueue ? t("common.confirmClear") : t("queue.clearAll")}
          </button>
        </div>
      </div>

      <!-- Multi-URL Sequential Enqueue Box -->
      <div class="panel-inset space-y-2 p-3">
        <textarea
          rows="3"
          class="input-field w-full resize-y p-2.5 font-mono text-xs"
          placeholder={t("transcripts.queueBatchPlaceholder")}
          bind:value={queueBatchText}
        ></textarea>
        <div class="flex justify-end">
          <button
            type="button"
            disabled={!queueBatchText.trim()}
            onclick={() => void addBatchToQueue()}
            class="btn-primary flex items-center gap-1.5 px-3.5 py-1.5 text-xs"
          >
            <Icon name="plus" size={13} />
            <span>{t("transcripts.queueAddMany")}</span>
          </button>
        </div>
      </div>
    </section>

    {#if transcriptsStore.queueItems.length === 0}
      <div class="panel-card flex flex-col items-center justify-center px-6 py-14 text-center">
        <h3 class="text-sm font-semibold" style="color: var(--text-primary);">
          {t("transcripts.queueEmpty")}
        </h3>
        <p class="mt-1 max-w-md text-xs" style="color: var(--text-muted);">
          {t("transcripts.queueEmptyDesc")}
        </p>
      </div>
    {:else}
      <div class="space-y-2.5">
        {#each transcriptsStore.queueItems as item, idx (item.id)}
          {@const itemProg = transcriptsStore.queueProgress[item.id]}
          <article class="panel-card space-y-2 p-3.5">
            <div class="flex flex-wrap items-start justify-between gap-2">
              <div class="min-w-0 flex-1">
                <div class="flex flex-wrap items-center gap-2">
                  <span class={`rounded-full px-2 py-0.5 text-[11px] font-semibold ${queueStatusBadge(item.status)}`}>
                    {statusLabel(item.status)}
                  </span>
                  <span class="badge-muted rounded px-1.5 py-0.5 text-[10px] uppercase">
                    {item.request.output_format}
                  </span>
                  {#if item.request.timestamps}
                    <span class="badge-muted rounded px-1.5 py-0.5 text-[10px]">[HH:MM:SS]</span>
                  {/if}
                  {#if item.request.metadata_only}
                    <span class="badge-sapphire rounded px-1.5 py-0.5 text-[10px]">
                      {t("transcripts.badgeMetadataOnly")}
                    </span>
                  {/if}
                  <span class="min-w-0 max-w-full truncate text-sm font-semibold" style="color: var(--text-primary);">
                    {item.url}
                  </span>
                </div>
                <div class="mt-0.5 truncate text-xs" style="color: var(--text-muted);">
                  {item.request.output_dir} • {item.request.languages.join(", ")}
                </div>
              </div>

              <div class="flex shrink-0 items-center gap-1">
                <button
                  type="button"
                  disabled={idx === 0}
                  onclick={() => void transcriptsStore.moveQueueItem(item.id, "up")}
                  aria-label={t("common.moveUp")}
                  class="btn-ghost p-1.5"
                >
                  <Icon name="chevron-up" size={14} />
                </button>
                <button
                  type="button"
                  disabled={idx === transcriptsStore.queueItems.length - 1}
                  onclick={() => void transcriptsStore.moveQueueItem(item.id, "down")}
                  aria-label={t("common.moveDown")}
                  class="btn-ghost p-1.5"
                >
                  <Icon name="chevron-down" size={14} />
                </button>

                {#if item.status === "running" || item.status === "queued"}
                  <button
                    type="button"
                    onclick={() => void transcriptsStore.cancelQueueItem(item.id)}
                    class="btn-danger px-2.5 py-1 text-xs"
                  >
                    {t("common.cancel")}
                  </button>
                {:else}
                  <button
                    type="button"
                    onclick={() => void transcriptsStore.retryQueueItem(item.id)}
                    class="btn-secondary px-2.5 py-1 text-xs"
                  >
                    {t("common.retry")}
                  </button>
                {/if}

                <button
                  type="button"
                  onclick={() => void transcriptsStore.removeQueueItem(item.id)}
                  aria-label={t("common.remove")}
                  class="btn-ghost p-1.5"
                  style="color: var(--red);"
                >
                  <Icon name="trash" size={14} />
                </button>
              </div>
            </div>

            {#if item.status === "running" && itemProg}
              <div class="space-y-1 text-xs">
                <div class="flex justify-between" style="color: var(--text-secondary);">
                  <span class="truncate">{itemProg.title} — {progressText(itemProg)}</span>
                  <span class="tabular-nums font-semibold" style="color: var(--accent);">
                    {itemProg.index}/{itemProg.total}
                  </span>
                </div>
                <div class="h-1.5 w-full overflow-hidden rounded-full" style="background-color: var(--bg-crust);">
                  <div
                    class="h-full rounded-full"
                    style={`width: ${progressPercent(itemProg)}%; background-color: var(--accent);`}
                  ></div>
                </div>
              </div>
            {/if}

            {#if item.error_msg}
              <ErrorNotice
                message={item.error_msg}
                itemCookies={item.request.cookie_source}
                onRetryWithCookies={() => transcriptsStore.retryWithSelectedCookies(item)}
              />
            {/if}
          </article>
        {/each}
      </div>
    {/if}

  <!-- TAB 3: SQLite Job History -->
  {:else if transcriptsStore.activeTab === "history"}
    <section class="panel-card flex flex-wrap items-center gap-2 p-3.5">
      <input
        type="search"
        class="input-field min-w-56 flex-1 px-3 py-2 text-xs"
        placeholder={t("transcripts.jobsSearchPlaceholder")}
        value={transcriptsStore.jobSearchQuery}
        oninput={(e) => {
          void transcriptsStore.loadJobs((e.currentTarget as HTMLInputElement).value);
        }}
      />
      <button
        type="button"
        onclick={() => void transcriptsStore.loadJobs()}
        class="btn-secondary flex items-center gap-1.5 px-3 py-2 text-xs"
      >
        <Icon name="refresh" size={13} class={transcriptsStore.loadingJobs ? "animate-spin-smooth" : ""} />
        <span>{t("common.refresh")}</span>
      </button>
      <button
        type="button"
        disabled={transcriptsStore.jobs.length === 0}
        onclick={() => void handleClearJobs()}
        class={confirmClearJobs ? "btn-danger px-3 py-2 text-xs" : "btn-ghost px-3 py-2 text-xs"}
      >
        {confirmClearJobs ? t("common.confirmClear") : t("common.clear")}
      </button>
    </section>

    {#if transcriptsStore.jobs.length === 0}
      <div class="panel-card py-14 text-center text-sm" style="color: var(--text-muted);">
        {t("transcripts.jobsEmpty")}
      </div>
    {:else}
      <div class="space-y-2.5">
        {#each transcriptsStore.jobs as job (job.id)}
          <article class="panel-card space-y-2.5 p-4">
            <div class="flex flex-wrap items-start justify-between gap-2">
              <div class="min-w-0 flex-1">
                <div class="flex flex-wrap items-center gap-2">
                  <span
                    class="rounded-full px-2 py-0.5 text-[11px] font-semibold"
                    class:badge-green={job.status === "completed"}
                    class:badge-red={job.status === "error" || job.status === "failed"}
                    class:badge-yellow={job.status === "cancelled"}
                    class:badge-muted={job.status !== "completed" && job.status !== "error" && job.status !== "failed" && job.status !== "cancelled"}
                  >
                    {statusLabel(job.status)}
                  </span>
                  <span class="badge-muted rounded px-1.5 py-0.5 text-[10px] uppercase">
                    {job.output_format}
                  </span>
                  <h3 class="min-w-0 max-w-full truncate text-sm font-bold" style="color: var(--text-primary);">
                    {job.channel_name}
                  </h3>
                </div>
                <div class="mt-1 flex flex-wrap items-center gap-3 text-xs" style="color: var(--text-muted);">
                  <span class="truncate">{job.url}</span>
                  <span>•</span>
                  <span class="tabular-nums">{t("transcripts.reportProcessed")}: <strong style="color: var(--green);">{job.processed_count}</strong></span>
                  <span class="tabular-nums">{t("transcripts.reportSkipped")}: <strong>{job.skipped_count}</strong></span>
                  <span>•</span>
                  <span class="tabular-nums">{formatIsoTimestamp(job.finished_at ?? job.created_at)}</span>
                </div>
              </div>

              <button
                type="button"
                onclick={() => void transcriptsStore.deleteJob(job.id)}
                aria-label={t("common.delete")}
                class="btn-ghost p-1.5"
                style="color: var(--red);"
              >
                <Icon name="trash" size={14} />
              </button>
            </div>

            <div class="flex flex-wrap gap-1.5">
              <button
                type="button"
                onclick={() => void uiStore.openPath(job.output_dir)}
                class="btn-secondary flex items-center gap-1 px-2.5 py-1 text-xs"
              >
                <Icon name="folder-open" size={12} />
                <span>{t("transcripts.openOutputDir")}</span>
              </button>
              <button
                type="button"
                onclick={() => void transcriptsStore.jumpToPreviewFolder(job.output_dir)}
                class="btn-primary flex items-center gap-1 px-2.5 py-1 text-xs"
              >
                <Icon name="eye" size={12} />
                <span>{t("transcripts.browsePreview")}</span>
              </button>
              {#if job.report_path}
                <button
                  type="button"
                  onclick={() => void uiStore.openPath(job.report_path!)}
                  class="btn-secondary px-2.5 py-1 text-xs"
                >
                  {t("transcripts.openReport")}
                </button>
              {/if}
              {#if job.index_path}
                <button
                  type="button"
                  onclick={() => void uiStore.openPath(job.index_path!)}
                  class="btn-secondary px-2.5 py-1 text-xs"
                >
                  {t("transcripts.openIndex")}
                </button>
              {/if}
              {#if job.processed_count > 0 && job.output_dir}
                <button type="button" class="btn-secondary px-2.5 py-1 text-xs"
                  disabled={transcriptsStore.exportingMerge} onclick={() => void mergeMarkdown(job.output_dir)}>
                  {t("transcripts.mergeJob")}
                </button>
              {/if}
              {#if job.videos_json_path}
                <button
                  type="button"
                  onclick={() => void uiStore.openPath(job.videos_json_path!)}
                  class="btn-secondary px-2.5 py-1 text-xs"
                >
                  {t("transcripts.openVideosJson")}
                </button>
              {/if}
              {#if job.videos_csv_path}
                <button
                  type="button"
                  onclick={() => void uiStore.openPath(job.videos_csv_path!)}
                  class="btn-secondary px-2.5 py-1 text-xs"
                >
                  {t("transcripts.openVideosCsv")}
                </button>
              {/if}
            </div>
          </article>
        {/each}
      </div>
    {/if}

  <!-- TAB 4: In-App Transcript Preview & Full-Text Search -->
  {:else if transcriptsStore.activeTab === "preview"}
    <!-- Root Dir & Folder-Wide Search Controls -->
    <section class="panel-card space-y-3 p-4">
      <div class="flex flex-wrap gap-2">
        <input
          type="text"
          class="input-field min-w-60 flex-1 px-3 py-2 text-xs"
          placeholder={t("transcripts.previewRootDir")}
          bind:value={transcriptsStore.previewRootDir}
          oninput={() => (transcriptsStore.previewFiles = [])}
        />
        <button
          type="button"
          onclick={() => void browsePreviewRootDir()}
          class="btn-secondary flex items-center gap-1.5 px-3 py-2 text-xs"
        >
          <Icon name="folder" size={13} />
          <span>{t("common.browse")}</span>
        </button>
        <button
          type="button"
          disabled={transcriptsStore.loadingFiles}
          onclick={() => void transcriptsStore.loadPreviewFiles()}
          class="btn-secondary flex items-center gap-1.5 px-3 py-2 text-xs"
        >
          <Icon name="refresh" size={13} class={transcriptsStore.loadingFiles ? "animate-spin-smooth" : ""} />
          <span>{t("transcripts.previewLoadFiles")}</span>
        </button>
      </div>

      <!-- Folder-wide full-text search -->
      <form
        class="flex flex-wrap gap-2"
        onsubmit={(e) => {
          e.preventDefault();
          void transcriptsStore.searchDirectory();
        }}
      >
        <input
          type="search"
          class="input-field min-w-56 flex-1 px-3 py-2 text-xs"
          placeholder={t("transcripts.previewDirSearchPlaceholder")}
          bind:value={transcriptsStore.dirSearchQuery}
        />

        <select
          class="input-field px-2.5 py-2 text-xs"
          bind:value={transcriptsStore.dirSearchFormatFilter}
        >
          <option value="all">{t("transcripts.previewFormatAll")}</option>
          <option value="md">.md</option>
          <option value="txt">.txt</option>
        </select>

        <button
          type="button"
          onclick={toggleCaseSensitive}
          class={transcriptsStore.previewCaseSensitive
            ? "badge-accent cursor-pointer rounded-lg px-2.5 py-1.5 font-mono text-xs font-bold"
            : "btn-secondary px-2.5 py-1.5 font-mono text-xs"}
          title={t("transcripts.previewCaseSensitiveTitle")}
          aria-pressed={transcriptsStore.previewCaseSensitive}
        >
          {t("transcripts.previewCaseSensitive")}
        </button>

        <button
          type="submit"
          disabled={transcriptsStore.searchingDir || !transcriptsStore.dirSearchQuery.trim()}
          class="btn-primary flex items-center gap-1.5 px-4 py-2 text-xs"
        >
          <Icon name="search" size={13} />
          <span>{t("transcripts.previewDirSearchBtn")}</span>
        </button>
      </form>

      {#if transcriptsStore.previewError}
        <div
          class="rounded-xl border px-3 py-2 text-xs"
          style="background-color: rgba(var(--red-rgb), 0.1); border-color: rgba(var(--red-rgb), 0.3); color: var(--red);"
        >
          {transcriptsStore.previewError}
        </div>
      {/if}

      <!-- Directory Search Hits Panel -->
      {#if transcriptsStore.dirSearchResult}
        {@const sr = transcriptsStore.dirSearchResult}
        <div class="panel-inset space-y-2 p-3">
          <div class="flex items-center justify-between text-xs">
            <span class="font-semibold" style="color: var(--accent);">
              {t("transcripts.previewFilesScanned", {
                files: sr.files_scanned,
                matches: sr.total_matches,
              })}
            </span>
            <button
              type="button"
              onclick={() => {
                transcriptsStore.dirSearchResult = null;
              }}
              class="btn-ghost px-2 py-0.5 text-xs"
            >
              {t("common.close")}
            </button>
          </div>

          {#if sr.hits.length > 0}
            <div class="max-h-48 space-y-1.5 overflow-y-auto">
              {#each sr.hits as hit (hit.file.path)}
                <button
                  type="button"
                  onclick={() =>
                    void transcriptsStore.openPreviewFile(hit.file.path, sr.query)}
                  class="flex w-full cursor-pointer flex-col items-start rounded-lg border px-3 py-2 text-left transition-colors"
                  style="background-color: var(--bg-mantle); border-color: var(--surface-0);"
                >
                  <div class="flex w-full items-center justify-between gap-2 text-xs">
                    <span class="truncate font-semibold" style="color: var(--text-primary);">
                      {hit.file.title}
                    </span>
                    <span class="badge-accent tabular-nums shrink-0 rounded-full px-2 py-0.5 text-[10px]">
                      {t("transcripts.previewMatches", { count: hit.match_count })}
                    </span>
                  </div>
                  {#if hit.matches[0]}
                    <div class="mt-1 line-clamp-1 font-mono text-[11px]" style="color: var(--text-muted);">
                      L{hit.matches[0].line_number}: {hit.matches[0].snippet}
                    </div>
                  {/if}
                </button>
              {/each}
            </div>
          {/if}
        </div>
      {/if}
    </section>

    <!-- Two-Pane File List + Reader -->
    <div class="grid grid-cols-1 gap-4 lg:grid-cols-12">
      <!-- Left File Browser -->
      <section class="panel-card flex max-h-[62vh] flex-col overflow-hidden lg:col-span-4">
        <div class="space-y-2 border-b p-2.5 text-xs" style="border-color: var(--surface-0);">
          {#if transcriptsStore.previewChannels.length > 1}
            <select class="input-field w-full px-2.5 py-1.5" aria-label={t("transcripts.channelFilter")}
              bind:value={transcriptsStore.previewChannelFilter}>
              <option value="all">{t("transcripts.allChannels")}</option>
              {#each transcriptsStore.previewChannels as channel (channel)}
                <option value={channel}>{channel}</option>
              {/each}
            </select>
          {/if}
          <input
            type="search"
            class="input-field w-full px-2.5 py-1.5 text-xs"
            placeholder={t("transcripts.previewFileFilter")}
            bind:value={transcriptsStore.previewFileFilter}
          />
          <label class="flex cursor-pointer items-center gap-2">
            <input type="checkbox" class="h-4 w-4 accent-[var(--accent)]" bind:checked={transcriptsStore.mergeStripTimestamps} />
            {t("transcripts.stripTimestamps")}
          </label>
          <button type="button" class="btn-primary w-full px-2.5 py-2"
            disabled={!transcriptsStore.filteredPreviewFiles.length || transcriptsStore.exportingMerge || transcriptsStore.loadingFiles}
            onclick={() => void mergeMarkdown()}>
            {t("transcripts.mergeExportTitle")}
          </button>
        </div>

        <div class="flex-1 space-y-1 overflow-y-auto p-2">
          {#if transcriptsStore.filteredPreviewFiles.length === 0}
            <p class="p-4 text-center text-xs" style="color: var(--text-muted);">
              {t("transcripts.previewNoFiles")}
            </p>
          {:else}
            {#each transcriptsStore.filteredPreviewFiles as file (file.path)}
              {@const selected = transcriptsStore.selectedFilePath === file.path}
              <button
                type="button"
                onclick={() => void transcriptsStore.openPreviewFile(file.path)}
                class="flex w-full cursor-pointer flex-col items-start rounded-xl border px-3 py-2 text-left transition-colors"
                style={selected
                  ? "background-color: rgba(var(--accent-rgb), 0.14); border-color: rgba(var(--accent-rgb), 0.4);"
                  : "background-color: var(--bg-base); border-color: transparent;"}
              >
                <div class="flex w-full items-center justify-between gap-2">
                  <span class="truncate text-xs font-semibold" style="color: var(--text-primary);">
                    {file.title}
                  </span>
                  <span class="badge-muted shrink-0 rounded px-1.5 py-0.5 text-[10px] uppercase">
                    {file.format}
                  </span>
                </div>
                <div class="mt-0.5 flex w-full items-center justify-between gap-2 text-[11px]" style="color: var(--text-muted);">
                  <span class="truncate">{file.channel_slug ?? file.file_name}</span>
                  <span class="tabular-nums shrink-0">{formatBytes(file.size_bytes)}</span>
                </div>
              </button>
            {/each}
          {/if}
        </div>
      </section>

      <!-- Right Transcript Reader -->
      <section class="panel-card flex max-h-[62vh] flex-col overflow-hidden lg:col-span-8">
        {#if transcriptsStore.previewResult}
          {@const preview = transcriptsStore.previewResult}
          <div class="space-y-2 border-b p-3.5" style="border-color: var(--surface-0);">
            <div class="flex flex-wrap items-center justify-between gap-2">
              <div class="min-w-0">
                <h3 class="truncate text-sm font-bold" style="color: var(--text-primary);">
                  {preview.file.title}
                </h3>
                <div class="mt-0.5 flex flex-wrap items-center gap-2 text-[11px]" style="color: var(--text-muted);">
                  <span>{t("transcripts.previewLinesWords", { lines: preview.line_count, words: preview.word_count })}</span>
                  <span class="badge-accent rounded px-1.5 py-0.5">
                    {t("transcripts.previewTokens", { tokens: activePromptRecipe.prompt.trim()
                      ? formatTranscriptForLlm(preview, activePromptRecipe).tokens
                      : estimateTokenCount(preview.word_count, preview.body.length) })}
                  </span>
                  {#if preview.truncated}
                    <span class="badge-yellow rounded px-1.5 py-0.5 text-[10px]">
                      {t("transcripts.previewTruncated")}
                    </span>
                  {/if}
                  {#if preview.query}
                    <span class="badge-accent rounded px-1.5 py-0.5 text-[10px]">
                      {t("transcripts.previewMatches", { count: preview.total_matches })}
                    </span>
                  {/if}
                </div>
              </div>

              <div class="flex flex-wrap items-center gap-1.5">
                <button
                  type="button"
                  onclick={() => void copyPreviewText()}
                  class="btn-secondary flex items-center gap-1 px-2.5 py-1 text-xs"
                >
                  <Icon name="copy" size={12} />
                  <span>{t("common.copy")}</span>
                </button>
                <select class="input-field max-w-48 px-2 py-1 text-xs" aria-label={t("transcripts.promptRecipe")}
                  bind:value={transcriptsStore.selectedPromptRecipeId}>
                  <optgroup label={t("recipes.builtin")}>
                    {#each builtinRecipes as recipe (recipe.id)}
                      <option value={recipe.id}>{recipe.name}</option>
                    {/each}
                  </optgroup>
                  {#if customRecipes.length > 0}
                    <optgroup label={t("recipes.custom")}>
                      {#each customRecipes as recipe (recipe.id)}
                        <option value={recipe.id}>{recipe.name}</option>
                      {/each}
                    </optgroup>
                  {/if}
                </select>
                <button type="button" class="btn-secondary px-2.5 py-1 text-xs" aria-expanded={managingRecipes}
                  onclick={() => managingRecipes = !managingRecipes}>{t("recipes.manage")}</button>
                <button type="button" class="btn-primary flex items-center gap-1 px-2.5 py-1 text-xs"
                  onclick={() => void copyForLlm(preview)}>
                  <Icon name="clipboard" size={12} />
                  {t("transcripts.copyForLlm")}
                </button>
                <button
                  type="button"
                  onclick={() => void uiStore.openPath(preview.file.path)}
                  class="btn-secondary flex items-center gap-1 px-2.5 py-1 text-xs"
                >
                  <Icon name="external" size={12} />
                  <span>{t("common.openFile")}</span>
                </button>
                <button
                  type="button"
                  onclick={() => void uiStore.revealPath(preview.file.path)}
                  class="btn-secondary flex items-center gap-1 px-2.5 py-1 text-xs"
                >
                  <Icon name="folder-open" size={12} />
                  <span>{t("common.revealInFolder")}</span>
                </button>
              </div>
            </div>

            {#if managingRecipes}
              <section class="panel-inset space-y-2 p-3 text-xs">
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <h4 class="font-semibold">{t("transcripts.promptRecipe")}</h4>
                  <span class="text-(--text-muted)">{t("recipes.limit", { count: customRecipes.length, max: MAX_CUSTOM_PROMPT_RECIPES })}</span>
                </div>
                <input class="input-field w-full px-3 py-2" maxlength="60" bind:value={recipeName}
                  aria-label={t("recipes.name")} placeholder={t("recipes.name")} />
                <textarea class="input-field w-full px-3 py-2" maxlength="4000" rows="3" bind:value={recipePrompt}
                  aria-label={t("recipes.prompt")} placeholder={t("recipes.prompt")}></textarea>
                <div class="flex items-center justify-between gap-2">
                  <label class="flex items-center gap-2"><input type="checkbox" bind:checked={stripTimestamps} />
                    {t("transcripts.stripTimestamps")}</label>
                  <button class="btn-primary px-3 py-1.5" type="button" onclick={() => void saveRecipe()}
                    disabled={settingsStore.saving || !recipeName.trim() || !recipePrompt.trim() || customRecipes.length >= MAX_CUSTOM_PROMPT_RECIPES}>
                    {t("common.save")}
                  </button>
                </div>
                {#each customRecipes as recipe (recipe.id)}
                  <div class="flex items-center justify-between gap-2">
                    <span class="truncate" title={recipe.prompt}>{recipe.name}</span>
                    <button type="button" class="btn-danger px-3 py-1" disabled={settingsStore.saving}
                      onclick={() => void transcriptsStore.deleteCustomPromptRecipe(recipe.id)}>{t("common.delete")}</button>
                  </div>
                {/each}
              </section>
            {/if}

            <!-- Frontmatter metadata badges (for .md transcripts) -->
            {#if previewFrontmatterEntries.length > 0}
              <div class="flex flex-wrap gap-1.5">
                {#each previewFrontmatterEntries as [k, v] (k)}
                  <span class="badge-muted max-w-xs truncate rounded px-2 py-0.5 text-[10px]" title={`${k}: ${v}`}>
                    <strong style="color: var(--text-primary);">{k}:</strong> {v}
                  </span>
                {/each}
              </div>
            {/if}

            <!-- In-file Search Bar -->
            <form
              class="flex gap-2"
              onsubmit={(e) => {
                e.preventDefault();
                void transcriptsStore.openPreviewFile(preview.file.path);
              }}
            >
              <input
                type="search"
                class="input-field min-w-0 flex-1 px-2.5 py-1.5 text-xs"
                placeholder={t("transcripts.previewInFileSearch")}
                bind:value={transcriptsStore.previewQuery}
              />
              <button
                type="button"
                onclick={toggleCaseSensitive}
                class={transcriptsStore.previewCaseSensitive
                  ? "badge-accent cursor-pointer rounded-lg px-2 py-1.5 font-mono text-xs font-bold"
                  : "btn-secondary px-2 py-1.5 font-mono text-xs"}
                title={t("transcripts.previewCaseSensitiveTitle")}
                aria-pressed={transcriptsStore.previewCaseSensitive}
              >
                {t("transcripts.previewCaseSensitive")}
              </button>
              <button
                type="submit"
                class="btn-secondary px-3 py-1.5 text-xs"
              >
                {t("search.button")}
              </button>
            </form>
          </div>

          <div class="flex-1 overflow-y-auto p-4 font-mono text-xs leading-relaxed" style="background-color: var(--bg-crust);">
            {#if clipStart != null || clipEnd != null}
              <div class="panel-card sticky top-0 z-10 mb-3 flex flex-wrap items-center gap-2 p-2 font-sans">
                <strong class="mr-auto tabular-nums">
                  {formatSecondsTimestamp(rangeStart)} → {rangeEnd == null ? t("clip.toEnd") : formatSecondsTimestamp(rangeEnd)}
                  {#if rangeEnd != null} ({formatSecondsTimestamp(rangeEnd - rangeStart)}){/if}
                </strong>
                <button class="btn-secondary px-2 py-1" disabled={!previewSourceUrl}
                  onclick={() => previewSourceUrl && uiStore.sendToPlayer(previewSourceUrl, true, rangeStart)}>{t("clip.play")}</button>
                <button class="btn-primary px-2 py-1" disabled={!previewSourceUrl || rangeStart === rangeEnd || downloadsStore.isActive}
                  onclick={() => {
                    if (!previewSourceUrl) return;
                    downloadsStore.setClipHandoff(previewSourceUrl, rangeStart, rangeEnd);
                    uiStore.navigate("download");
                  }}>{t("clip.download")}</button>
                <button class="btn-secondary px-2 py-1" disabled={rangeStart === rangeEnd}
                  onclick={() => void cutClip(preview)}>{t("clip.cut")}</button>
                <button class="btn-secondary px-2 py-1" onclick={clearClip}>{t("common.clear")}</button>
              </div>
            {/if}
            {#each previewLines.lines as line, idx (idx)}
              {@const lineNo = idx + 1}
              {@const hits = previewMatchesByLine.get(lineNo)}
              {@const ts = parseTranscriptLineTimestamp(line)}
              {@const body = ts?.text ?? line}
              <div class="flex gap-3 hover:bg-white/5">
                <span class="tabular-nums w-10 shrink-0 select-none text-right" style="color: var(--overlay-0);">
                  {lineNo}
                </span>
                {#if ts}
                  <span class="flex items-start gap-1">
                    <button class="text-(--accent) hover:underline disabled:opacity-60" disabled={!previewSourceUrl}
                      title={previewSourceUrl ? t("clip.seek") : t("clip.noSource")}
                      onclick={() => previewSourceUrl && uiStore.sendToPlayer(previewSourceUrl, true, ts.seconds)}>{ts.label}</button>
                    <button class="rounded px-1 hover:bg-white/10 aria-pressed:bg-(--accent) aria-pressed:text-(--on-accent)"
                      title={t("trim.start")} aria-pressed={clipStart === ts.seconds}
                      onclick={() => clipStart = ts.seconds}>{t("clip.a")}</button>
                    <button class="rounded px-1 hover:bg-white/10 aria-pressed:bg-(--accent) aria-pressed:text-(--on-accent)"
                      title={t("trim.end")} aria-pressed={clipEnd === ts.seconds}
                      onclick={() => clipEnd = ts.seconds}>{t("clip.b")}</button>
                  </span>
                {/if}
                <span class="min-w-0 flex-1 whitespace-pre-wrap break-words" style="color: var(--text-primary);">
                  {#if hits}
                    {#each buildLineSegments(body, hits, ts?.prefixLength ?? 0) as seg, sIdx (sIdx)}
                      {#if seg.highlighted}
                        <mark
                          class="rounded px-0.5"
                          style="background-color: rgba(var(--yellow-rgb), 0.35); color: var(--text-primary);"
                        >{seg.text}</mark>
                      {:else}
                        {seg.text}
                      {/if}
                    {/each}
                  {:else}
                    {body}
                  {/if}
                </span>
              </div>
            {/each}
            {#if previewLines.more}
              <div class="mt-3 flex justify-center gap-2">
                <button type="button" class="btn-secondary px-3 py-1.5 text-xs" onclick={() => (lineLimit += pageSize)}>
                  {t("transcripts.previewMore")}
                </button>
                <button type="button" class="btn-secondary px-3 py-1.5 text-xs" onclick={() => (lineLimit = Infinity)}>
                  {t("transcripts.previewAll")}
                </button>
              </div>
            {/if}
          </div>
        {:else}
          <div class="flex flex-1 items-center justify-center p-8 text-center text-xs" style="color: var(--text-muted);">
            {transcriptsStore.loadingPreview
              ? t("common.loading")
              : t("transcripts.previewSelectPrompt")}
          </div>
        {/if}
      </section>
    </div>
  {/if}
</div>
