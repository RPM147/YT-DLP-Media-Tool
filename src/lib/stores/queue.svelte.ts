import {
  addQueueEventListener,
  addQueueItem,
  addQueueItems,
  cancelQueueItem,
  cancelPostQueueAction,
  setPostQueueAction,
  cancelQueueSchedule,
  clearQueue,
  ensureQueueEventSubscription,
  getQueueSnapshot,
  exportQueueBatchFile,
  importQueueBatchFile,
  importQueueBatchText,
  importQueueDrop,
  isTauriRuntime,
  parseAppError,
  releaseQueueItem,
  removeQueueItem,
  reorderQueue,
  retryFailedQueueItems,
  retryQueueItem,
  scheduleQueue,
  startQueue,
  stopQueue,
  type BatchImportResponse,
  type DownloadOptions,
  type PostProcessStage,
  type PostQueueAction,
  type PostQueueCountdownStatus,
  type QueueAddRequest,
  type QueueEvent,
  type QueueExportResult,
  type QueueItem,
  type QueueSnapshot,
  type QueueSummary,
  type ScheduleStatus,
} from "../api";
import { t } from "../i18n/index.svelte";
import { normalizeQueueUrl } from "../utils/url";
import { historyStore } from "./history.svelte";
import { logsStore } from "./logs.svelte";
import { settingsStore } from "./settings.svelte";
import { toastStore } from "./toast.svelte";
import { uiStore } from "./ui.svelte";

export interface QueueItemTelemetry {
  downloadedBytes: number;
  totalBytes: number | null;
  speedBytesPerSec: number | null;
  speedText: string;
  etaSeconds: number | null;
  etaText: string;
  fragmentIndex: number | null;
  fragmentCount: number | null;
  filename: string | null;
  postProcessStage: PostProcessStage | null;
  postProcessMessage: string | null;
}

const EMPTY_SUMMARY: QueueSummary = {
  running: false,
  max_concurrent: 2,
  total: 0,
  queued: 0,
  downloading: 0,
  done: 0,
  error: 0,
  cancelled: 0,
  overall_progress_pct: 0,
};

const EMPTY_SCHEDULE: ScheduleStatus = {
  active: false,
};

function recomputeSummary(
  prev: QueueSummary,
  items: QueueItem[],
  overallOverride?: number
): QueueSummary {
  let queued = 0;
  let downloading = 0;
  let done = 0;
  let error = 0;
  let cancelled = 0;

  for (const item of items) {
    switch (item.status) {
      case "queued":
        queued += 1;
        break;
      case "downloading":
        downloading += 1;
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

  return {
    ...prev,
    total: items.length,
    queued,
    downloading,
    done,
    error,
    cancelled,
    overall_progress_pct:
      overallOverride !== undefined ? overallOverride : prev.overall_progress_pct,
  };
}

const EMPTY_COUNTDOWN: PostQueueCountdownStatus = {
  active: false, waiting: false, action: "none", remaining_seconds: 0, total_seconds: 0,
};

class QueueStore {
  postQueueAction = $state<PostQueueAction>("none");
  postQueueCountdown = $state<PostQueueCountdownStatus>({ ...EMPTY_COUNTDOWN });
  postQueueCancelError = $state("");
  private cancellingAction = false;
  summary = $state<QueueSummary>({ ...EMPTY_SUMMARY });
  items = $state<QueueItem[]>([]);
  waitingForSpace = $state.raw<ReadonlySet<string>>(new Set());
  // Track identity and status separately from high-frequency progress fields.
  private readonly byId = $derived.by(() => {
    const index = new Map<string, QueueItem>();
    for (const item of this.items) index.set(item.id, item);
    return index;
  });
  private readonly downloading = $derived(this.items.filter((item) => item.status === "downloading"));
  schedule = $state<ScheduleStatus>({ ...EMPTY_SCHEDULE });
  telemetry = $state<Record<string, QueueItemTelemetry>>({});
  loading = $state<boolean>(false);
  initialized = $state<boolean>(false);

  private unsubscribeListener: (() => void) | null = null;
  private countdownTimer: ReturnType<typeof setInterval> | null = null;

  get pendingCount(): number {
    return this.summary.queued + this.summary.downloading;
  }

  readonly aggregateSpeedBytesPerSec = $derived.by(() => {
    let total = 0;
    for (const item of this.downloading) {
      const speed = this.telemetry[item.id]?.speedBytesPerSec;
      if (speed && Number.isFinite(speed) && speed > 0) total += speed;
    }
    return total;
  });

  async init(): Promise<void> {
    if (!this.unsubscribeListener) {
      this.unsubscribeListener = addQueueEventListener((event) => {
        this.handleEvent(event);
      });
    }

    if (!isTauriRuntime()) {
      this.initialized = true;
      return;
    }

    this.loading = true;
    try {
      const snapshot = await ensureQueueEventSubscription();
      this.applySnapshot(snapshot);
      this.initialized = true;
    } catch (err) {
      const parsed = parseAppError(err);
      logsStore.append("queue", "error", `Queue subscription failed: ${parsed.message}`);
    } finally {
      this.loading = false;
    }
  }

  async refresh(): Promise<QueueSnapshot | null> {
    if (!isTauriRuntime()) return null;
    try {
      const snapshot = await getQueueSnapshot();
      this.applySnapshot(snapshot);
      return snapshot;
    } catch (err) {
      const parsed = parseAppError(err);
      logsStore.append("queue", "error", `Failed to refresh queue: ${parsed.message}`);
      return null;
    }
  }

  applySnapshot(snapshot: QueueSnapshot): void {
    this.summary = snapshot.summary;
    this.items = snapshot.items;
    this.waitingForSpace = new Set(snapshot.waiting_for_space);
    this.schedule = snapshot.schedule;
    this.postQueueAction = snapshot.post_queue_action ?? "none";
    this.postQueueCountdown = snapshot.post_queue_countdown ?? { ...EMPTY_COUNTDOWN };
    if (!this.postQueueCountdown.active) this.postQueueCancelError = "";
    this.syncCountdownTimer();

    // Clean telemetry for items no longer downloading
    const activeIds = new Set(
      snapshot.items.filter((i) => i.status === "downloading").map((i) => i.id)
    );
    const nextTelemetry: Record<string, QueueItemTelemetry> = {};
    for (const [id, data] of Object.entries(this.telemetry)) {
      if (activeIds.has(id)) {
        nextTelemetry[id] = data;
      }
    }
    this.telemetry = nextTelemetry;
  }

  handleEvent(event: QueueEvent): void {
    switch (event.event) {
      case "waiting_for_space":
        this.waitingForSpace = new Set(event.item_ids);
        break;

      case "snapshot":
        this.applySnapshot(event);
        break;

      case "post_queue_action_updated":
        this.postQueueAction = event.action;
        break;

      case "post_queue_countdown":
        this.postQueueCountdown = event.countdown;
        if (event.countdown.waiting) this.postQueueAction = event.countdown.action;
        if (!event.countdown.active) this.postQueueCancelError = "";
        break;

      case "queue_started":
        for (const item of this.items) {
          if (item.status === "queued" && (item.retry_at != null || item.retry_count)) {
            item.retry_count = 0;
            item.retry_at = null;
            item.error_msg = null;
          }
        }
        this.summary = {
          ...this.summary,
          running: true,
          max_concurrent: event.max_concurrent,
        };
        logsStore.append(
          "queue",
          "info",
          `Queue started (${event.queued_count} queued, max ${event.max_concurrent} parallel)`
        );
        break;

      case "queue_stopped":
        this.summary = { ...this.summary, running: false };
        logsStore.append("queue", "warn", `Queue stopped (${event.requeued_count} requeued)`);
        void this.refresh();
        break;

      case "queue_completed":
        this.summary = { ...this.summary, running: false };
        toastStore.info(
          t("queue.completedToast", {
            done: event.completed_count,
            failed: event.failed_count,
          })
        );
        logsStore.append(
          "queue",
          event.failed_count > 0 ? "warn" : "success",
          `Queue finished: ${event.completed_count} done, ${event.failed_count} failed, ${event.cancelled_count} cancelled`
        );
        void this.refresh();
        void historyStore.refresh();
        break;

      case "item_added": {
        const exists = this.items.some((item) => item.id === event.item.id);
        const nextItems = exists
          ? this.items.map((item) => (item.id === event.item.id ? event.item : item))
          : [...this.items, event.item];
        this.items = nextItems;
        this.summary = recomputeSummary(this.summary, nextItems);
        break;
      }

      case "item_removed": {
        const nextItems = this.items.filter((item) => item.id !== event.item_id);
        this.items = nextItems;
        this.summary = recomputeSummary(this.summary, nextItems);
        this.removeTelemetry(event.item_id);
        break;
      }

      case "queue_reordered": {
        const byId = this.byId;
        const reordered: QueueItem[] = [];
        const seen = new Set<string>();
        for (const id of event.ordered_ids) {
          const found = byId.get(id);
          if (found && !seen.has(id)) {
            reordered.push(found);
            seen.add(id);
          }
        }
        for (const item of this.items) {
          if (!seen.has(item.id)) {
            reordered.push(item);
          }
        }
        this.items = reordered;
        break;
      }

      case "queue_cleared":
        void this.refresh();
        break;

      case "item_status_changed": {
        const nextItems = this.items.map((item) => {
          if (item.id !== event.item_id) return item;
          return {
            ...item,
            status: event.status,
            progress_pct: event.progress_pct,
            failed_count: event.failed_count ?? 0,
            existing_file_count: event.existing_file_count ?? 0,
            title: event.title ?? item.title,
            error_msg: event.error_msg ?? null,
            retry_at: null,
          };
        });
        this.items = nextItems;
        this.summary = recomputeSummary(
          this.summary,
          nextItems,
          event.overall_progress_pct
        );

        if (event.status !== "downloading") {
          this.removeTelemetry(event.item_id);
        }
        if (event.status === "done") {
          void historyStore.refresh();
        }
        if (event.status === "error" && event.error_code === "COOKIE_DB_LOCKED") {
          const targetItem = nextItems.find((i) => i.id === event.item_id);
          const browser =
            targetItem?.options.cookie_source.kind === "browser"
              ? targetItem.options.cookie_source.browser
              : uiStore.cookieSource.kind === "browser"
                ? uiStore.cookieSource.browser
                : "browser";
          uiStore.openCookieLocked({
            browser,
            detail: event.error_msg || "Cookie database locked",
            onRetry: async (retryOpts) => {
              if (retryOpts?.withoutCookies && targetItem) {
                await this.removeItem(event.item_id);
                await this.addItem(
                  {
                    url: targetItem.url,
                    title: targetItem.title,
                    options: {
                      ...targetItem.options,
                      cookie_source: { kind: "none" },
                    },
                  },
                  true
                );
              } else {
                await this.retryItem(event.item_id);
              }
              await this.start();
            },
          });
        }
        break;
      }

      case "item_retry_scheduled": {
        const nextItems = this.items.map((item): QueueItem => item.id !== event.item_id ? item : {
          ...item,
          status: "queued",
          progress_pct: 0,
          retry_count: event.retry_count,
          retry_at: event.retry_at,
          error_msg: event.error_msg,
        });
        this.items = nextItems;
        this.summary = recomputeSummary(this.summary, nextItems, event.overall_progress_pct);
        this.removeTelemetry(event.item_id);
        logsStore.append("queue", "warn",
          `[${event.item_id.slice(0, 6)}] Retry ${event.retry_count} at ${new Date(event.retry_at).toLocaleTimeString()}: ${event.error_msg}`);
        break;
      }

      case "item_progress": {
        const target = this.byId.get(event.item_id);
        if (target) {
          target.status = "downloading";
          target.progress_pct = event.percent;
        }
        this.summary.overall_progress_pct = event.overall_progress_pct;
        const prev = this.telemetry[event.item_id];
        this.telemetry[event.item_id] = {
          downloadedBytes: event.downloaded_bytes,
          totalBytes: event.total_bytes ?? null,
          speedBytesPerSec: event.speed_bytes_per_sec ?? null,
          speedText: event.speed_text,
          etaSeconds: event.eta_seconds ?? null,
          etaText: event.eta_text,
          fragmentIndex: event.fragment_index ?? null,
          fragmentCount: event.fragment_count ?? null,
          filename: event.filename ?? prev?.filename ?? null,
          postProcessStage: null,
          postProcessMessage: null,
        };
        break;
      }

      case "item_post_process": {
        const prev = this.telemetry[event.item_id];
        this.telemetry = {
          ...this.telemetry,
          [event.item_id]: {
            downloadedBytes: prev?.downloadedBytes ?? 0,
            totalBytes: prev?.totalBytes ?? null,
            speedBytesPerSec: null,
            speedText: "",
            etaSeconds: null,
            etaText: "",
            fragmentIndex: prev?.fragmentIndex ?? null,
            fragmentCount: prev?.fragmentCount ?? null,
            filename: prev?.filename ?? null,
            postProcessStage: event.stage,
            postProcessMessage: event.message,
          },
        };
        logsStore.append("queue", "info", `[${event.item_id.slice(0, 6)}] ${event.message}`);
        break;
      }

      case "item_log":
        logsStore.appendStreamLine("queue", event.stream, event.line);
        break;

      case "schedule_updated":
        this.schedule = event.schedule;
        this.syncCountdownTimer();
        break;

      case "schedule_triggered":
        this.schedule = { active: false };
        this.syncCountdownTimer();
        logsStore.append("queue", "info", `Scheduled queue triggered (${event.schedule_id})`);
        break;
    }
  }

  async setPostQueueAction(action: PostQueueAction): Promise<void> {
    try {
      this.postQueueAction = await setPostQueueAction(action);
      const message = t("queue.actionSet", { action: t(`queue.action.${this.postQueueAction}`) });
      toastStore.info(message);
      logsStore.append("queue", "info", message);
    } catch (err) {
      const message = parseAppError(err).message;
      toastStore.error(message);
      logsStore.append("queue", "error", message);
    }
  }

  async cancelPostQueueAction(): Promise<void> {
    if (this.cancellingAction) return;
    this.cancellingAction = true;
    this.postQueueCancelError = "";
    try {
      const cancelled = await cancelPostQueueAction();
      this.postQueueAction = "none";
      this.postQueueCountdown = { ...EMPTY_COUNTDOWN };
      if (cancelled) {
        const message = t("queue.actionCancelled");
        toastStore.info(message);
        logsStore.append("queue", "info", message);
      }
    } catch (err) {
      const message = t("queue.cancelFailed", { error: parseAppError(err).message });
      if (this.postQueueCountdown.active) this.postQueueCancelError = message;
      toastStore.error(message);
      logsStore.append("queue", "error", message);
    } finally {
      this.cancellingAction = false;
    }
  }

  findPendingDuplicate(url: string): QueueItem | undefined {
    const key = normalizeQueueUrl(url);
    return this.items.find((item) =>
      (item.status === "queued" || item.status === "downloading") && normalizeQueueUrl(item.url) === key
    );
  }

  async addItem(
    request: QueueAddRequest,
    silentOrOpts: boolean | { silent?: boolean; allowDuplicate?: boolean } = false
  ): Promise<QueueItem | null> {
    const { silent, allowDuplicate } = typeof silentOrOpts === "boolean"
      ? { silent: silentOrOpts, allowDuplicate: false } : silentOrOpts;
    const existing = !allowDuplicate && this.findPendingDuplicate(request.url);
    if (existing) {
      toastStore.warning(t("queue.duplicateWarning"), {
        detail: existing.title || existing.url,
        durationMs: 7000,
        action: {
          label: t("queue.addAnyway"),
          onClick: () => void this.addItem(request, { silent, allowDuplicate: true }),
        },
      });
      return null;
    }
    try {
      const normalizedOptions = request.options
        ? {
            ...request.options,
            output_dir:
              request.options.output_dir.trim() || settingsStore.data.download_path,
            cookie_source: request.options.cookie_source ?? uiStore.cookieSource,
          }
        : null;

      const added = await addQueueItem({
        url: request.url.trim(),
        title: request.title ?? null,
        options: normalizedOptions,
      });

      if (!this.items.some((i) => i.id === added.id)) {
        const nextItems = [...this.items, added];
        this.items = nextItems;
        this.summary = recomputeSummary(this.summary, nextItems);
      }

      if (!silent) {
        toastStore.success(t("download.addedToQueueToast"));
      }
      return added;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(parsed.message);
      logsStore.append("queue", "error", `Failed to enqueue URL: ${parsed.message}`);
      return null;
    }
  }

  async addItems(requests: QueueAddRequest[]): Promise<QueueItem[]> {
    if (requests.length === 0) return [];
    try {
      const added = await addQueueItems(requests);
      await this.refresh();
      toastStore.success(t("drop.imported", { added: added.length }));
      return added;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(parsed.message);
      return [];
    }
  }

  async importText(
    text: string,
    options?: DownloadOptions | null
  ): Promise<BatchImportResponse | null> {
    try {
      const res = await importQueueBatchText(text, options ?? null);
      this.notifyBatchImport(res);
      await this.refresh();
      return res;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(parsed.message);
      return null;
    }
  }

  async importFile(
    path: string,
    options?: DownloadOptions | null
  ): Promise<BatchImportResponse | null> {
    try {
      const res = await importQueueBatchFile(path, options ?? null);
      this.notifyBatchImport(res);
      await this.refresh();
      return res;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(parsed.message);
      return null;
    }
  }

  async exportPendingToFile(
    path: string,
    includeCompleted = false
  ): Promise<QueueExportResult | null> {
    try {
      const result = await exportQueueBatchFile(path, includeCompleted);
      toastStore.success(t("queue.exportSuccess", { count: result.exported_count }));
      return result;
    } catch (err) {
      toastStore.error(t("queue.exportFailed", { error: parseAppError(err).message }));
      return null;
    }
  }

  async importDrop(
    paths: string[],
    text?: string | null,
    options?: DownloadOptions | null
  ): Promise<BatchImportResponse | null> {
    try {
      const res = await importQueueDrop(paths, text ?? null, options ?? null);
      this.notifyBatchImport(res);
      await this.refresh();
      return res;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(parsed.message);
      return null;
    }
  }

  async removeItem(itemId: string): Promise<boolean> {
    try {
      const removed = await removeQueueItem(itemId);
      if (removed) {
        const nextItems = this.items.filter((i) => i.id !== itemId);
        this.items = nextItems;
        this.summary = recomputeSummary(this.summary, nextItems);
        this.removeTelemetry(itemId);
      }
      return removed;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return false;
    }
  }

  async clear(onlyFinished = false): Promise<number> {
    try {
      const count = await clearQueue(onlyFinished);
      await this.refresh();
      toastStore.info(t("queue.clearedToast", { count }));
      return count;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return 0;
    }
  }

  async reorder(orderedIds: string[]): Promise<void> {
    try {
      const updated = await reorderQueue(orderedIds);
      this.items = updated;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
    }
  }

  async moveItem(itemId: string, direction: "up" | "down"): Promise<void> {
    const idx = this.items.findIndex((item) => item.id === itemId);
    if (idx === -1) return;
    const targetIdx = direction === "up" ? idx - 1 : idx + 1;
    if (targetIdx < 0 || targetIdx >= this.items.length) return;

    const ids = this.items.map((item) => item.id);
    [ids[idx], ids[targetIdx]] = [ids[targetIdx], ids[idx]];
    await this.reorder(ids);
  }

  async releaseItem(itemId: string): Promise<void> {
    try {
      if (await releaseQueueItem(itemId)) toastStore.info(t("queue.releaseWaiting"));
    } catch (err) {
      toastStore.error(parseAppError(err).message);
    }
  }

  async retryItem(itemId: string): Promise<QueueItem | null> {
    try {
      const updated = await retryQueueItem(itemId);
      const nextItems = this.items.map((item) => (item.id === itemId ? updated : item));
      this.items = nextItems;
      this.summary = recomputeSummary(this.summary, nextItems);
      return updated;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return null;
    }
  }

  /** Items keep the cookies they were added with, so the new choice needs a new item. */
  async retryWithSelectedCookies(item: QueueItem): Promise<void> {
    const added = await this.addItem(
      {
        url: item.url,
        title: item.title,
        options: { ...item.options, cookie_source: { ...uiStore.cookieSource } },
      },
      { silent: true, allowDuplicate: true }
    );
    if (added) await this.removeItem(item.id);
  }

  async retryFailed(): Promise<number> {
    try {
      const count = await retryFailedQueueItems();
      await this.refresh();
      toastStore.info(t("queue.retriedToast", { count }));
      return count;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return 0;
    }
  }

  async start(): Promise<QueueSummary | null> {
    try {
      const summary = await startQueue();
      this.summary = summary;
      toastStore.info(
        t("queue.startedToast", {
          count: summary.queued + summary.downloading,
          workers: summary.max_concurrent,
        })
      );
      return summary;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return null;
    }
  }

  async stop(): Promise<number> {
    try {
      const requeued = await stopQueue();
      this.summary = { ...this.summary, running: false };
      toastStore.info(t("queue.stoppedToast", { count: requeued }));
      await this.refresh();
      return requeued;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return 0;
    }
  }

  async cancelItem(itemId: string): Promise<boolean> {
    try {
      const cancelled = await cancelQueueItem(itemId);
      if (cancelled) {
        logsStore.append("queue", "warn", `Cancelled queue item ${itemId}`);
      }
      return cancelled;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return false;
    }
  }

  async scheduleAt(timeInput: string): Promise<ScheduleStatus | null> {
    try {
      const status = await scheduleQueue(timeInput);
      this.schedule = status;
      this.syncCountdownTimer();
      toastStore.success(
        t("queue.scheduleSetToast", { time: status.display_local ?? timeInput })
      );
      return status;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return null;
    }
  }

  async cancelSchedule(): Promise<boolean> {
    try {
      const cancelled = await cancelQueueSchedule();
      this.schedule = { active: false };
      this.syncCountdownTimer();
      if (cancelled) {
        toastStore.info(t("queue.scheduleCancelledToast"));
      }
      return cancelled;
    } catch (err) {
      toastStore.error(parseAppError(err).message);
      return false;
    }
  }

  private notifyBatchImport(res: BatchImportResponse): void {
    if (res.added_items.length === 0) {
      toastStore.warning(t("drop.noValidUrls"));
      return;
    }
    if (res.duplicate_count > 0 || res.skipped_count > 0) {
      toastStore.success(
        t("drop.importedDetails", {
          added: res.added_items.length,
          duplicates: res.duplicate_count,
          skipped: res.skipped_count,
        })
      );
    } else {
      toastStore.success(t("drop.imported", { added: res.added_items.length }));
    }
  }

  private removeTelemetry(itemId: string): void {
    if (!(itemId in this.telemetry)) return;
    const next = { ...this.telemetry };
    delete next[itemId];
    this.telemetry = next;
  }

  private syncCountdownTimer(): void {
    if (this.countdownTimer) {
      clearInterval(this.countdownTimer);
      this.countdownTimer = null;
    }
    if (!this.schedule.active || !this.schedule.target_iso) return;

    this.countdownTimer = setInterval(() => {
      if (!this.schedule.active || !this.schedule.target_iso) {
        this.syncCountdownTimer();
        return;
      }
      const targetMs = Date.parse(this.schedule.target_iso);
      if (Number.isNaN(targetMs)) return;
      const remaining = Math.max(0, Math.ceil((targetMs - Date.now()) / 1000));
      this.schedule = { ...this.schedule, remaining_seconds: remaining };
    }, 1000);
  }

  reset(): void {
    if (this.unsubscribeListener) {
      this.unsubscribeListener();
      this.unsubscribeListener = null;
    }
    if (this.countdownTimer) {
      clearInterval(this.countdownTimer);
      this.countdownTimer = null;
    }
    this.summary = { ...EMPTY_SUMMARY };
    this.items = [];
    this.waitingForSpace = new Set();
    this.schedule = { ...EMPTY_SCHEDULE };
    this.postQueueAction = "none";
    this.postQueueCountdown = { ...EMPTY_COUNTDOWN };
    this.postQueueCancelError = "";
    this.cancellingAction = false;
    this.telemetry = {};
    this.loading = false;
    this.initialized = false;
  }
}

export const queueStore = new QueueStore();
