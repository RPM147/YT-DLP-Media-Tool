import {
  addWatch,
  checkWatches,
  handleWatchVideos,
  isTauriRuntime,
  parseAppError,
  removeWatch,
  subscribeWatchEvents,
  updateWatch,
  type Watch,
  type WatchConfig,
  type WatchSnapshot,
  type WatchTab,
  type WatchVideo,
  type WatchVideoAction,
} from "../api";
import { t } from "../i18n/index.svelte";
import { errorSummary } from "../utils/errorHints";
import { watchErrorText } from "../utils/watch";
import { logsStore } from "./logs.svelte";
import { toastStore } from "./toast.svelte";
import { uiStore } from "./ui.svelte";

/** `watch` is set when an existing watch is edited. */
export type WatchEditor = { url: string; watch: Watch | null };

class WatchesStore {
  watches = $state.raw<Watch[]>([]);
  videos = $state.raw<WatchVideo[]>([]);
  checkingId = $state<string | null>(null);
  /** A check that the user asked for is running. */
  checking = $state(false);
  busy = $state(false);
  /** The dialog stays open until its request ends, because it shows the error. */
  saving = $state(false);
  editor = $state.raw<WatchEditor | null>(null);
  private subscribed = false;

  readonly newCount = $derived(this.watches.reduce((sum, watch) => sum + watch.new_count, 0));

  async init(): Promise<void> {
    if (this.subscribed || !isTauriRuntime()) return;
    this.subscribed = true;
    try {
      this.applySnapshot(await subscribeWatchEvents((snapshot) => this.applySnapshot(snapshot)));
    } catch (err) {
      this.subscribed = false;
      logsStore.append("app", "error", `Watch subscription failed: ${parseAppError(err).message}`);
    }
  }

  applySnapshot(snapshot: WatchSnapshot): void {
    this.watches = snapshot.watches;
    this.videos = snapshot.videos;
    this.checkingId = snapshot.checking_id ?? null;
  }

  openAdd(url: string): void {
    this.editor = { url: url.trim(), watch: null };
  }

  openEdit(watch: Watch): void {
    this.editor = { url: watch.url, watch };
  }

  closeEditor(): void {
    if (!this.saving) this.editor = null;
  }

  private async submit<T>(task: () => Promise<T>): Promise<T> {
    this.saving = true;
    try {
      const result = await task();
      this.editor = null;
      return result;
    } finally {
      this.saving = false;
    }
  }

  /** Throws on failure, so that the dialog can show the reason. */
  async add(url: string, tab: WatchTab | null, config: WatchConfig): Promise<void> {
    const watch = await this.submit(() => addWatch({ url, tab, config }));
    logsStore.append("app", "success", `Following ${watch.url}`);
    toastStore.success(t("watch.addedToast", { title: watch.title }));
  }

  async save(watch: Watch, config: WatchConfig): Promise<void> {
    await this.submit(() => updateWatch(watch.id, config, watch.enabled));
  }

  async setEnabled(watch: Watch, enabled: boolean): Promise<void> {
    await this.run(() => updateWatch(watch.id, watch.config, enabled));
  }

  async retryWithSelectedCookies(watch: Watch): Promise<void> {
    let saved = false;
    await this.run(async () => {
      const cookie_source = { ...uiStore.cookieSource };
      const config = {
        ...watch.config,
        options: { ...watch.config.options, cookie_source },
        transcript: { ...watch.config.transcript, cookie_source },
      };
      await updateWatch(watch.id, config, watch.enabled);
      saved = true;
    });
    if (!saved) return;
    // Not `check()`, which does nothing while another check runs. The page stays usable meanwhile.
    try {
      await this.checkAndReport(watch.id);
    } catch (err) {
      this.report(err);
    }
  }

  async remove(watch: Watch): Promise<void> {
    await this.run(() => removeWatch(watch.id));
  }

  async check(id: string | null = null): Promise<void> {
    if (this.checking) return;
    this.checking = true;
    try {
      await this.checkAndReport(id);
    } catch (err) {
      this.report(err);
    } finally {
      this.checking = false;
    }
  }

  private async checkAndReport(id: string | null): Promise<void> {
    const { new_count, failed } = await checkWatches(id);
    if (failed) toastStore.warning(t("watch.checkFailedToast", { count: failed }));
    else if (new_count) toastStore.success(t("watch.foundToast", { count: new_count }));
    else toastStore.info(t("watch.nothingNewToast"));
  }

  async handle(videos: WatchVideo[], action: WatchVideoAction): Promise<void> {
    if (!videos.length) return;
    await this.run(async () => {
      const refs = videos.map(({ watch_id, video_id }) => ({ watch_id, video_id }));
      const { added, waiting } = await handleWatchVideos(refs, action);
      if (action === "dismiss") return;
      if (waiting) toastStore.info(t("watch.waitingToast", { count: added }));
      else toastStore.success(t("watch.queuedToast", { count: added }));
    });
  }

  private async run(task: () => Promise<unknown>): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    try {
      await task();
    } catch (err) {
      this.report(err);
    } finally {
      this.busy = false;
    }
  }

  private report(err: unknown): void {
    const { message } = parseAppError(err);
    logsStore.append("app", "error", message);
    toastStore.error(watchErrorText(message) ?? errorSummary(message));
  }

  reset(): void {
    this.watches = [];
    this.videos = [];
    this.checkingId = null;
    this.checking = false;
    this.busy = false;
    this.saving = false;
    this.editor = null;
    this.subscribed = false;
  }
}

export const watchesStore = new WatchesStore();
