import {
  MAX_CUSTOM_PROMPT_RECIPES,
  type LlmPromptRecipe,
  addTranscriptEventListener,
  addTranscriptQueueItem,
  addTranscriptQueueItems,
  cancelTranscriptQueueItem,
  cancelTranscriptRun,
  clearTranscriptJobs,
  clearTranscriptQueue,
  createDefaultTranscriptRequest,
  deleteTranscriptJob,
  ensureTranscriptEventSubscription,
  exportMergedTranscripts,
  getTranscriptQueueSnapshot,
  isCancelledError,
  isCookieDbLockedError,
  isTauriRuntime,
  listTranscriptFiles,
  listTranscriptJobs,
  parseAppError,
  readTranscriptPreview,
  removeTranscriptQueueItem,
  reorderTranscriptQueue,
  retryFailedTranscriptQueueItems,
  retryTranscriptQueueItem,
  runTranscript,
  searchTranscripts,
  startTranscriptQueue,
  stopTranscriptQueue,
  type AppSettings,
  type TranscriptDirectorySearchResult,
  type TranscriptEvent,
  type TranscriptJobRecord,
  type TranscriptMergeExportResult,
  type TranscriptPreviewFile,
  type TranscriptPreviewResult,
  type TranscriptProgress,
  type TranscriptQueueItem,
  type TranscriptQueueSnapshot,
  type TranscriptQueueSummary,
  type TranscriptReport,
  type TranscriptRequest,
} from "../api";
import { t } from "../i18n/index.svelte";
import { errorSummary } from "../utils/errorHints";
import { BUILTIN_CLEAN_RECIPE_ID } from "../utils/transcriptLlm";
import { parseCsvList } from "../utils/format";
import { logsStore } from "./logs.svelte";
import { settingsStore } from "./settings.svelte";
import { toastStore } from "./toast.svelte";
import { uiStore } from "./ui.svelte";

export type TranscriptSubTab = "archive" | "queue" | "history" | "preview";

const EMPTY_SUMMARY: TranscriptQueueSummary = {
  running: false,
  active_item_id: null,
  total: 0,
  queued: 0,
  running_count: 0,
  done: 0,
  error: 0,
  cancelled: 0,
};

function generateJobId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `tr-${crypto.randomUUID()}`;
  }
  return `tr-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

function recomputeSummary(
  prev: TranscriptQueueSummary,
  items: TranscriptQueueItem[]
): TranscriptQueueSummary {
  let queued = 0;
  let running_count = 0;
  let done = 0;
  let error = 0;
  let cancelled = 0;
  let active_item_id = prev.active_item_id ?? null;

  for (const item of items) {
    switch (item.status) {
      case "queued":
        queued += 1;
        break;
      case "running":
        running_count += 1;
        active_item_id = item.id;
        break;
      case "done":
        done += 1;
        break;
      case "error":
        error += 1;
        break;
      case "cancelled":
        cancelled += 1;
        break;
    }
  }
  if (running_count === 0) {
    active_item_id = null;
  }

  return {
    ...prev,
    active_item_id,
    total: items.length,
    queued,
    running_count,
    done,
    error,
    cancelled,
  };
}

class TranscriptsStore {
  selectedPromptRecipeId = $state<string>(BUILTIN_CLEAN_RECIPE_ID);

  async saveCustomPromptRecipe(input: Omit<LlmPromptRecipe, "id">): Promise<LlmPromptRecipe | null> {
    const name = input.name.trim();
    const prompt = input.prompt.trim();
    const recipes = settingsStore.data.llm_prompt_recipes;
    if (settingsStore.saving || !name || !prompt || recipes.length >= MAX_CUSTOM_PROMPT_RECIPES) return null;
    const recipe = { id: generateJobId(), name, prompt, strip_timestamps: input.strip_timestamps };
    const saved = await settingsStore.updatePartial({ llm_prompt_recipes: [...recipes, recipe] });
    const persisted = saved?.llm_prompt_recipes.find((item) => item.id === recipe.id);
    if (!persisted) return null;
    this.selectedPromptRecipeId = persisted.id;
    return persisted;
  }

  async deleteCustomPromptRecipe(id: string): Promise<boolean> {
    const recipes = settingsStore.data.llm_prompt_recipes;
    if (settingsStore.saving || !recipes.some((item) => item.id === id)) return false;
    const saved = await settingsStore.updatePartial({ llm_prompt_recipes: recipes.filter((item) => item.id !== id) });
    if (!saved || saved.llm_prompt_recipes.some((item) => item.id === id)) return false;
    if (this.selectedPromptRecipeId === id) this.selectedPromptRecipeId = BUILTIN_CLEAN_RECIPE_ID;
    return true;
  }

  activeTab = $state<TranscriptSubTab>("archive");
  request = $state<TranscriptRequest>(createDefaultTranscriptRequest());
  languagesCsv = $state<string>("en,en-US,en-GB,en-orig");

  // Standalone execution state
  runningSingle = $state<boolean>(false);
  cancellingSingle = $state<boolean>(false);
  activeSingleJobId = $state<string | null>(null);
  singleProgress = $state<TranscriptProgress | null>(null);
  lastReport = $state<TranscriptReport | null>(null);
  recentLines = $state<string[]>([]);
  singleError = $state<string | null>(null);

  // Sequential queue state
  summary = $state<TranscriptQueueSummary>({ ...EMPTY_SUMMARY });
  queueItems = $state<TranscriptQueueItem[]>([]);
  queueProgress = $state<Record<string, TranscriptProgress>>({});
  initialized = $state<boolean>(false);

  // SQLite job history
  jobs = $state<TranscriptJobRecord[]>([]);
  jobSearchQuery = $state<string>("");
  loadingJobs = $state<boolean>(false);

  // In-app preview & folder search
  previewRootDir = $state<string>("");
  previewFiles = $state<TranscriptPreviewFile[]>([]);
  previewFileFilter = $state<string>("");
  previewChannelFilter = $state<string>("all");
  mergeStripTimestamps = $state(false);
  exportingMerge = $state(false);
  selectedFilePath = $state<string | null>(null);
  previewResult = $state<TranscriptPreviewResult | null>(null);
  previewQuery = $state<string>("");
  previewCaseSensitive = $state<boolean>(false);
  dirSearchQuery = $state<string>("");
  dirSearchFormatFilter = $state<string>("all");
  dirSearchResult = $state<TranscriptDirectorySearchResult | null>(null);
  loadingFiles = $state<boolean>(false);
  loadingPreview = $state<boolean>(false);
  searchingDir = $state<boolean>(false);
  previewError = $state<string | null>(null);

  private unsubscribeListener: (() => void) | null = null;
  private jobsReqSeq = 0;
  private filesReqSeq = 0;
  private previewReqSeq = 0;
  private dirSearchReqSeq = 0;

  get pendingQueueCount(): number {
    return this.summary.queued + this.summary.running_count;
  }

  get previewChannels(): string[] {
    const channels = this.previewFiles.map((f) => f.channel_slug)
      .filter((slug): slug is string => Boolean(slug?.trim()));
    return [...new Set(channels)].sort();
  }

  get filteredPreviewFiles(): TranscriptPreviewFile[] {
    const q = this.previewFileFilter.trim().toLowerCase();
    const channel = this.previewChannelFilter;
    if (!q && channel === "all") return this.previewFiles;
    return this.previewFiles.filter(
      (f) => (channel === "all" || f.channel_slug === channel) && (!q ||
        f.title.toLowerCase().includes(q) ||
        f.file_name.toLowerCase().includes(q) ||
        (f.channel_slug?.toLowerCase().includes(q) ?? false) ||
        (f.video_id?.toLowerCase().includes(q) ?? false))
    );
  }

  applySettingsDefaults(settings: AppSettings): void {
    if (this.runningSingle) return;
    const seeded = createDefaultTranscriptRequest(settings, uiStore.cookieSource);
    this.request = {
      ...seeded,
      url: this.request.url,
    };
    this.languagesCsv = settings.transcript_languages || "en,en-US,en-GB,en-orig";
    if (!this.previewRootDir) {
      this.previewRootDir = settings.transcript_output_path;
    }
  }

  setUrl(url: string): void {
    this.request.url = url;
    this.activeTab = "archive";
  }

  buildRequest(urlOverride?: string): TranscriptRequest {
    const parsedLangs = parseCsvList(this.languagesCsv);
    return {
      ...this.request,
      url: (urlOverride ?? this.request.url).trim(),
      output_dir:
        this.request.output_dir.trim() || settingsStore.data.transcript_output_path,
      languages:
        parsedLangs.length > 0 ? parsedLangs : ["en", "en-US", "en-GB", "en-orig"],
      cookie_source: uiStore.cookieSource,
      start_index:
        this.request.start_index != null && Number.isFinite(this.request.start_index)
          ? Math.max(1, Math.floor(this.request.start_index))
          : null,
      end_index:
        this.request.end_index != null && Number.isFinite(this.request.end_index)
          ? Math.max(1, Math.floor(this.request.end_index))
          : null,
      max_videos:
        this.request.max_videos != null && Number.isFinite(this.request.max_videos)
          ? Math.max(1, Math.floor(this.request.max_videos))
          : null,
      retries: Math.max(1, Math.floor(this.request.retries || 1)),
      retry_delay: Math.max(0, Number(this.request.retry_delay) || 0),
      delay: Math.max(0, Number(this.request.delay) || 0),
      progress_interval: Math.max(1, Math.floor(this.request.progress_interval || 10)),
      job_id: null,
    };
  }

  async init(): Promise<void> {
    if (!this.unsubscribeListener) {
      this.unsubscribeListener = addTranscriptEventListener((event) => {
        this.handleEvent(event);
      });
    }

    if (!isTauriRuntime()) {
      this.initialized = true;
      return;
    }

    try {
      const snapshot = await ensureTranscriptEventSubscription();
      this.applySnapshot(snapshot);
      this.initialized = true;
    } catch (err) {
      const parsed = parseAppError(err);
      logsStore.append(
        "transcript",
        "error",
        `Transcript subscription failed: ${parsed.message}`
      );
    }
  }

  async refreshSnapshot(): Promise<TranscriptQueueSnapshot | null> {
    if (!isTauriRuntime()) return null;
    try {
      const snap = await getTranscriptQueueSnapshot();
      this.applySnapshot(snap);
      return snap;
    } catch (err) {
      logsStore.append("transcript", "error", parseAppError(err).message);
      return null;
    }
  }

  applySnapshot(snapshot: TranscriptQueueSnapshot): void {
    this.summary = snapshot.summary;
    this.queueItems = snapshot.items;
    if (!this.jobSearchQuery.trim()) {
      this.jobs = snapshot.recent_jobs;
    }

    const runningIds = new Set(
      snapshot.items.filter((i) => i.status === "running").map((i) => i.id)
    );
    const nextProgress: Record<string, TranscriptProgress> = {};
    for (const [id, prog] of Object.entries(this.queueProgress)) {
      if (runningIds.has(id)) {
        nextProgress[id] = prog;
      }
    }
    this.queueProgress = nextProgress;
  }

  private removeQueueProgress(itemId: string): void {
    if (!(itemId in this.queueProgress)) return;
    const next = { ...this.queueProgress };
    delete next[itemId];
    this.queueProgress = next;
  }

  handleEvent(event: TranscriptEvent, source: "queue" | "single" = "queue"): void {
    const isSingle =
      source === "single" ||
      !event ||
      ("item_id" in event &&
        (!event.item_id ||
          (this.activeSingleJobId !== null && event.item_id === this.activeSingleJobId)));

    switch (event.event) {
      case "snapshot":
        this.applySnapshot({
          summary: event.summary,
          items: event.items,
          recent_jobs: event.recent_jobs,
        });
        break;

      case "queue_started":
        this.summary = { ...this.summary, running: true };
        logsStore.append(
          "transcript",
          "info",
          `Transcript queue started (${event.queued_count} queued)`
        );
        break;

      case "queue_stopped":
        this.summary = { ...this.summary, running: false, active_item_id: null };
        logsStore.append(
          "transcript",
          "warn",
          `Transcript queue stopped (${event.requeued_count} requeued)`
        );
        void this.refreshSnapshot();
        break;

      case "queue_completed":
        this.summary = { ...this.summary, running: false, active_item_id: null };
        toastStore.info(
          t("queue.completedToast", {
            done: event.completed_count,
            failed: event.failed_count,
          })
        );
        void this.refreshSnapshot();
        void this.loadJobs();
        break;

      case "item_added": {
        const exists = this.queueItems.some((item) => item.id === event.item.id);
        const nextItems = exists
          ? this.queueItems.map((i) => (i.id === event.item.id ? event.item : i))
          : [...this.queueItems, event.item];
        this.queueItems = nextItems;
        this.summary = recomputeSummary(this.summary, nextItems);
        break;
      }

      case "item_removed": {
        const nextItems = this.queueItems.filter((i) => i.id !== event.item_id);
        this.queueItems = nextItems;
        this.summary = recomputeSummary(this.summary, nextItems);
        this.removeQueueProgress(event.item_id);
        break;
      }

      case "queue_reordered": {
        const map = new Map(this.queueItems.map((i) => [i.id, i]));
        const next: TranscriptQueueItem[] = [];
        const seen = new Set<string>();
        for (const id of event.ordered_ids) {
          const item = map.get(id);
          if (item && !seen.has(id)) {
            next.push(item);
            seen.add(id);
          }
        }
        for (const item of this.queueItems) {
          if (!seen.has(item.id)) next.push(item);
        }
        this.queueItems = next;
        break;
      }

      case "queue_cleared":
        void this.refreshSnapshot();
        break;

      case "item_status_changed": {
        const nextItems = this.queueItems.map((item) =>
          item.id === event.item_id
            ? {
                ...item,
                status: event.status,
                error_msg: event.error_msg ?? null,
              }
            : item
        );
        this.queueItems = nextItems;
        this.summary = recomputeSummary(this.summary, nextItems);

        if (event.status !== "running") {
          this.removeQueueProgress(event.item_id);
        }

        if (event.status === "error" && event.error_code === "COOKIE_DB_LOCKED") {
          const target = nextItems.find((i) => i.id === event.item_id);
          const browser =
            target?.request.cookie_source.kind === "browser"
              ? target.request.cookie_source.browser
              : uiStore.cookieSource.kind === "browser"
                ? uiStore.cookieSource.browser
                : "browser";
          uiStore.openCookieLocked({
            browser,
            detail: event.error_msg || "Cookie database locked",
            onRetry: async (retryOpts) => {
              if (retryOpts?.withoutCookies && target) {
                try {
                  await this.removeQueueItem(event.item_id);
                  await addTranscriptQueueItem({
                    url: target.url,
                    request: {
                      ...target.request,
                      cookie_source: { kind: "none" },
                    },
                  });
                  await this.refreshSnapshot();
                } catch (err) {
                  toastStore.error(parseAppError(err).message);
                  return;
                }
              } else {
                await this.retryQueueItem(event.item_id);
              }
              await this.startQueue();
            },
          });
        }
        break;
      }

      case "item_progress":
        if (isSingle || !event.item_id) {
          this.singleProgress = event.progress;
        } else {
          this.queueProgress = {
            ...this.queueProgress,
            [event.item_id]: event.progress,
          };
        }
        break;

      case "item_log":
        logsStore.append("transcript", "info", event.line);
        if (isSingle || !event.item_id) {
          const next = [...this.recentLines, event.line];
          if (next.length > 80) next.splice(0, next.length - 80);
          this.recentLines = next;
        }
        break;

      case "item_completed":
        this.lastReport = event.report;
        if (event.item_id && !isSingle) {
          this.removeQueueProgress(event.item_id);
        }
        if (event.job) {
          const exists = this.jobs.some((j) => j.id === event.job?.id);
          this.jobs = exists
            ? this.jobs.map((j) => (j.id === event.job?.id ? event.job : j))
            : [event.job, ...this.jobs];
        }
        logsStore.append(
          "transcript",
          "success",
          `Transcript job finished (${event.report.channel_name})`
        );
        break;

      case "item_failed":
        if (event.item_id && !isSingle) {
          this.removeQueueProgress(event.item_id);
        }
        logsStore.append("transcript", "error", event.error_msg);
        break;

      case "item_cancelled":
        if (event.item_id && !isSingle) {
          this.removeQueueProgress(event.item_id);
        }
        logsStore.append("transcript", "warn", "Transcript item cancelled");
        break;
    }
  }

  async runSingle(): Promise<TranscriptReport | null> {
    if (this.runningSingle) return null;
    const req = this.buildRequest();
    if (!req.url) {
      toastStore.warning(t("download.enterUrlFirst"));
      return null;
    }

    const jobId = generateJobId();
    req.job_id = jobId;

    this.runningSingle = true;
    this.cancellingSingle = false;
    this.activeSingleJobId = jobId;
    this.singleProgress = null;
    this.singleError = null;
    this.recentLines = [];
    logsStore.append("transcript", "info", `Starting transcript archive: ${req.url}`);

    try {
      const report = await runTranscript(req, (event) => {
        this.handleEvent(event, "single");
      });
      this.lastReport = report;
      toastStore.success(
        t("transcripts.completedToast", { channel: report.channel_name })
      );
      void this.loadJobs();
      return report;
    } catch (err) {
      if (isCancelledError(err)) {
        toastStore.info(t("transcripts.cancelledToast"));
        return null;
      }
      const parsed = parseAppError(err);
      this.singleError = parsed.message;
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
            await this.runSingle();
          },
        });
      } else {
        toastStore.error(errorSummary(parsed.message));
      }
      logsStore.append("transcript", "error", `Transcript run failed: ${parsed.message}`);
      return null;
    } finally {
      this.runningSingle = false;
      this.cancellingSingle = false;
      this.activeSingleJobId = null;
    }
  }

  async cancelSingle(): Promise<boolean> {
    if (!this.activeSingleJobId || this.cancellingSingle) return false;
    this.cancellingSingle = true;
    try {
      const cancelled = await cancelTranscriptRun(this.activeSingleJobId);
      if (!cancelled) {
        this.cancellingSingle = false;
      }
      return cancelled;
    } catch (err) {
      this.cancellingSingle = false;
      toastStore.error(parseAppError(err).message);
      return false;
    }
  }

  async addCurrentToQueue(): Promise<TranscriptQueueItem | null> {
    const req = this.buildRequest();
    if (!req.url) {
      toastStore.warning(t("download.enterUrlFirst"));
      return null;
    }
    try {
      const item = await addTranscriptQueueItem({ url: req.url, request: req });
      if (!this.queueItems.some((i) => i.id === item.id)) {
        this.queueItems = [...this.queueItems, item];
        this.summary = recomputeSummary(this.summary, this.queueItems);
      }
      toastStore.success(t("transcripts.queueAddedToast", { count: 1 }));
      return item;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return null;
    }
  }

  async addBatchUrlsToQueue(rawLines: string): Promise<TranscriptQueueItem[]> {
    const urls = rawLines
      .split(/\r?\n/)
      .map((line) => line.trim())
      .filter((line) => line.length > 0 && !line.startsWith("#"));
    if (urls.length === 0) {
      toastStore.warning(t("drop.noValidUrls"));
      return [];
    }
    try {
      const requests = urls.map((url) => ({
        url,
        request: this.buildRequest(url),
      }));
      const added = await addTranscriptQueueItems(requests);
      await this.refreshSnapshot();
      toastStore.success(t("transcripts.queueAddedToast", { count: added.length }));
      return added;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return [];
    }
  }

  async removeQueueItem(itemId: string): Promise<boolean> {
    try {
      const removed = await removeTranscriptQueueItem(itemId);
      if (removed) {
        this.queueItems = this.queueItems.filter((i) => i.id !== itemId);
        this.summary = recomputeSummary(this.summary, this.queueItems);
      }
      return removed;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return false;
    }
  }

  async clearQueue(onlyFinished = false): Promise<number> {
    try {
      const count = await clearTranscriptQueue(onlyFinished);
      await this.refreshSnapshot();
      toastStore.info(t("queue.clearedToast", { count }));
      return count;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return 0;
    }
  }

  async moveQueueItem(itemId: string, direction: "up" | "down"): Promise<void> {
    const idx = this.queueItems.findIndex((item) => item.id === itemId);
    if (idx === -1) return;
    const targetIdx = direction === "up" ? idx - 1 : idx + 1;
    if (targetIdx < 0 || targetIdx >= this.queueItems.length) return;
    const ids = this.queueItems.map((i) => i.id);
    [ids[idx], ids[targetIdx]] = [ids[targetIdx], ids[idx]];
    try {
      this.queueItems = await reorderTranscriptQueue(ids);
    } catch (err) {
      toastStore.error(parseAppError(err).message);
    }
  }

  /** Items keep the cookies they were added with, so the new choice needs a new item. */
  async retryWithSelectedCookies(item: TranscriptQueueItem): Promise<void> {
    try {
      await addTranscriptQueueItem({
        url: item.url,
        request: { ...item.request, cookie_source: { ...uiStore.cookieSource } },
      });
      await this.removeQueueItem(item.id);
      await this.refreshSnapshot();
    } catch (err) {
      toastStore.error(parseAppError(err).message);
    }
  }

  async retryQueueItem(itemId: string): Promise<TranscriptQueueItem | null> {
    try {
      const updated = await retryTranscriptQueueItem(itemId);
      this.queueItems = this.queueItems.map((i) => (i.id === itemId ? updated : i));
      this.summary = recomputeSummary(this.summary, this.queueItems);
      return updated;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return null;
    }
  }

  async retryFailedQueue(): Promise<number> {
    try {
      const count = await retryFailedTranscriptQueueItems();
      await this.refreshSnapshot();
      toastStore.info(t("queue.retriedToast", { count }));
      return count;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return 0;
    }
  }

  async startQueue(): Promise<TranscriptQueueSummary | null> {
    try {
      const summary = await startTranscriptQueue();
      this.summary = summary;
      return summary;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return null;
    }
  }

  async stopQueue(): Promise<number> {
    try {
      const requeued = await stopTranscriptQueue();
      this.summary = { ...this.summary, running: false };
      await this.refreshSnapshot();
      return requeued;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return 0;
    }
  }

  async cancelQueueItem(itemId: string): Promise<boolean> {
    try {
      return await cancelTranscriptQueueItem(itemId);
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return false;
    }
  }

  async loadJobs(query?: string): Promise<TranscriptJobRecord[]> {
    if (query !== undefined) {
      this.jobSearchQuery = query;
    }
    if (!isTauriRuntime()) return this.jobs;
    const reqSeq = ++this.jobsReqSeq;
    this.loadingJobs = true;
    try {
      const rows = await listTranscriptJobs(this.jobSearchQuery.trim() || null, 200);
      if (reqSeq !== this.jobsReqSeq) {
        return this.jobs;
      }
      this.jobs = rows;
      return rows;
    } catch (err) {
      if (reqSeq === this.jobsReqSeq) {
        toastStore.error(parseAppError(err).message);
      }
      return this.jobs;
    } finally {
      if (reqSeq === this.jobsReqSeq) {
        this.loadingJobs = false;
      }
    }
  }

  async deleteJob(jobId: string): Promise<boolean> {
    try {
      const ok = await deleteTranscriptJob(jobId);
      if (ok) {
        this.jobs = this.jobs.filter((j) => j.id !== jobId);
      }
      return ok;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return false;
    }
  }

  async clearJobs(): Promise<number> {
    try {
      const count = await clearTranscriptJobs();
      this.jobs = [];
      toastStore.info(t("history.clearedToast", { count }));
      return count;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return 0;
    }
  }

  async loadPreviewFiles(rootDirOverride?: string): Promise<TranscriptPreviewFile[]> {
    const dir = (
      rootDirOverride ??
      this.previewRootDir ??
      settingsStore.data.transcript_output_path
    ).trim();
    if (!dir) return [];
    const reqSeq = ++this.filesReqSeq;
    this.previewRootDir = dir;
    this.loadingFiles = true;
    this.previewError = null;

    try {
      const files = await listTranscriptFiles(dir);
      if (reqSeq !== this.filesReqSeq || dir !== this.previewRootDir.trim()) return [];
      this.previewFiles = files;
      if (this.previewChannelFilter !== "all" && !this.previewChannels.includes(this.previewChannelFilter)) {
        this.previewChannelFilter = "all";
      }
      return files;
    } catch (err) {
      if (reqSeq !== this.filesReqSeq || dir !== this.previewRootDir.trim()) return [];
      const parsed = parseAppError(err);
      this.previewError = parsed.message;
      this.previewFiles = [];
      this.previewChannelFilter = "all";
      return [];
    } finally {
      if (reqSeq === this.filesReqSeq) this.loadingFiles = false;
    }
  }

  async exportMerged(outputPath: string, opts?: {
    rootDir?: string;
    channelSlug?: string | null;
    filePaths?: string[] | null;
    stripTimestamps?: boolean;
  }): Promise<TranscriptMergeExportResult | null> {
    if (this.exportingMerge) return null;
    this.exportingMerge = true;
    try {
      const res = await exportMergedTranscripts({
        output_path: outputPath,
        root_dir: (opts?.rootDir ?? this.previewRootDir).trim(),
        channel_slug: opts?.channelSlug ?? null,
        file_paths: opts?.filePaths ?? null,
        strip_timestamps: opts?.stripTimestamps ?? this.mergeStripTimestamps,
      });
      toastStore.success(t("transcripts.mergeSuccess", {
        videos: res.video_count, words: res.total_words, tokens: res.estimated_tokens,
      }), {
        action: { label: t("common.openFile"), onClick: () => void uiStore.openPath(res.path) },
      });
      return res;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return null;
    } finally {
      this.exportingMerge = false;
    }
  }

  async openPreviewFile(
    filePath: string,
    queryOverride?: string | null
  ): Promise<TranscriptPreviewResult | null> {
    this.selectedFilePath = filePath;
    if (queryOverride !== undefined) {
      this.previewQuery = queryOverride ?? "";
    }
    const reqSeq = ++this.previewReqSeq;
    this.loadingPreview = true;
    this.previewError = null;
    try {
      const res = await readTranscriptPreview({
        filePath,
        rootDir: this.previewRootDir.trim() || null,
        query: this.previewQuery.trim() || null,
        caseSensitive: this.previewCaseSensitive,
      });
      if (reqSeq !== this.previewReqSeq) {
        return this.previewResult;
      }
      this.previewResult = res;
      return res;
    } catch (err) {
      if (reqSeq === this.previewReqSeq) {
        const parsed = parseAppError(err);
        this.previewError = parsed.message;
        toastStore.error(parsed.message);
      }
      return null;
    } finally {
      if (reqSeq === this.previewReqSeq) {
        this.loadingPreview = false;
      }
    }
  }

  async searchDirectory(): Promise<TranscriptDirectorySearchResult | null> {
    const rootDir = this.previewRootDir.trim();
    const query = this.dirSearchQuery.trim();
    if (!rootDir || !query) {
      this.dirSearchResult = null;
      return null;
    }

    const reqSeq = ++this.dirSearchReqSeq;
    this.searchingDir = true;
    this.previewError = null;
    try {
      const result = await searchTranscripts({
        rootDir,
        query,
        caseSensitive: this.previewCaseSensitive,
        formatFilter:
          this.dirSearchFormatFilter === "all" ? null : this.dirSearchFormatFilter,
      });
      if (reqSeq !== this.dirSearchReqSeq) {
        return this.dirSearchResult;
      }
      this.dirSearchResult = result;
      return result;
    } catch (err) {
      if (reqSeq === this.dirSearchReqSeq) {
        const parsed = parseAppError(err);
        this.previewError = parsed.message;
        toastStore.error(parsed.message);
      }
      return null;
    } finally {
      if (reqSeq === this.dirSearchReqSeq) {
        this.searchingDir = false;
      }
    }
  }

  async jumpToPreviewFolder(dir: string): Promise<void> {
    this.previewRootDir = dir;
    this.activeTab = "preview";
    this.dirSearchResult = null;
    await this.loadPreviewFiles(dir);
  }

  reset(): void {
    this.selectedPromptRecipeId = BUILTIN_CLEAN_RECIPE_ID;
    if (this.unsubscribeListener) {
      this.unsubscribeListener();
      this.unsubscribeListener = null;
    }
    this.activeTab = "archive";
    this.request = createDefaultTranscriptRequest();
    this.languagesCsv = "en,en-US,en-GB,en-orig";
    this.runningSingle = false;
    this.cancellingSingle = false;
    this.activeSingleJobId = null;
    this.jobsReqSeq = 0;
    this.filesReqSeq++;
    this.previewReqSeq = 0;
    this.dirSearchReqSeq = 0;
    this.singleProgress = null;
    this.lastReport = null;
    this.recentLines = [];
    this.singleError = null;
    this.summary = { ...EMPTY_SUMMARY };
    this.queueItems = [];
    this.queueProgress = {};
    this.initialized = false;
    this.jobs = [];
    this.jobSearchQuery = "";
    this.loadingJobs = false;
    this.previewRootDir = "";
    this.previewFiles = [];
    this.previewFileFilter = "";
    this.previewChannelFilter = "all";
    this.mergeStripTimestamps = false;
    this.exportingMerge = false;
    this.selectedFilePath = null;
    this.previewResult = null;
    this.previewQuery = "";
    this.previewCaseSensitive = false;
    this.dirSearchQuery = "";
    this.dirSearchFormatFilter = "all";
    this.dirSearchResult = null;
    this.loadingFiles = false;
    this.loadingPreview = false;
    this.searchingDir = false;
    this.previewError = null;
  }
}

export const transcriptsStore = new TranscriptsStore();
