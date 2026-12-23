import {
  cancelAppUpdateDownload,
  checkAppUpdate,
  downloadAppUpdate,
  getLatestYtdlpVersion,
  getToolsStatus,
  installOrUpdateTool,
  isTauriRuntime,
  isCancelledError,
  launchVerifiedAppUpdate,
  parseAppError,
  type AppUpdateCheckResult,
  type AppUpdateDownloadResult,
  type ToolInstallResult,
  type ToolKind,
  type ToolsStatusReport,
  type ToolStatus,
} from "../api";
import { t } from "../i18n/index.svelte";
import { isNewerYtdlpVersion } from "../utils/ytdlpVersion";
import { logsStore } from "./logs.svelte";
import { settingsStore } from "./settings.svelte";
import { toastStore } from "./toast.svelte";
import { uiStore } from "./ui.svelte";

const UPDATE_CHECK_MAX_AGE_MS = 24 * 60 * 60 * 1000;

class ToolsStore {
  appUpdate = $state<AppUpdateCheckResult | null>(null);
  checkingAppUpdate = $state(false);
  appUpdateError = $state<string | null>(null);
  downloadingAppUpdate = $state(false);
  appUpdateProgress = $state<{
    downloadedBytes: number;
    totalBytes: number | null;
    percent: number;
    verifying: boolean;
  } | null>(null);
  verifiedAppUpdate = $state<AppUpdateDownloadResult | null>(null);
  appUpdateDownloadError = $state<string | null>(null);
  launchingAppUpdate = $state(false);
  private updateRequest = 0;
  report = $state<ToolsStatusReport | null>(null);
  loading = $state<boolean>(false);
  installing = $state<Partial<Record<ToolKind, boolean>>>({});
  bannerDismissed = $state<boolean>(false);
  error = $state<string | null>(null);
  latestYtdlp = $state<string | null>(null);
  dismissedYtdlp = $state<string | null>(null);
  private checkingYtdlp = false;
  private ytdlpCheckedAt = 0;
  /** Newer app version found in the background, separate from the check in Settings. */
  latestApp = $state<{ latest: string; current: string } | null>(null);
  dismissedApp = $state<string | null>(null);
  private checkingApp = false;
  private appCheckedAt = 0;

  get tools(): ToolStatus[] {
    return this.report?.tools ?? [];
  }

  get missingTools(): ToolStatus[] {
    return this.tools.filter((item) => !item.available);
  }

  get allAvailable(): boolean {
    if (!this.report) return true;
    return this.report.all_available;
  }

  get isAnyInstalling(): boolean {
    return Object.values(this.installing).some(Boolean);
  }

  isInstalling(tool: ToolKind): boolean {
    return Boolean(this.installing[tool]);
  }

  /** Installs go to the managed folder, which custom and app-adjacent copies override. */
  get ytdlpUsesOwnCopy(): boolean {
    const source = this.tools.find((item) => item.tool === "yt-dlp")?.source;
    return source === "custom" || source === "app_local";
  }

  get ytdlpUpdate(): { current: string; latest: string; path: string } | null {
    const status = this.tools.find((item) => item.tool === "yt-dlp");
    const latest = this.latestYtdlp;
    if (
      !settingsStore.data.check_ytdlp_updates || !status?.available || !status.version || !latest ||
      !isNewerYtdlpVersion(status.version, latest)
    ) return null;
    return { current: status.version, latest, path: status.path ?? "" };
  }

  /** True only when the last check confirmed it. */
  get ytdlpIsLatest(): boolean {
    const version = this.tools.find((item) => item.tool === "yt-dlp")?.version;
    const latest = this.latestYtdlp;
    return Boolean(version && latest && (version === latest || isNewerYtdlpVersion(latest, version)));
  }

  /** Quiet background check. A failed check is retried on the next call. */
  async checkYtdlpUpdate(): Promise<void> {
    if (!isTauriRuntime() || this.checkingYtdlp ||
        Date.now() - this.ytdlpCheckedAt < UPDATE_CHECK_MAX_AGE_MS) return;
    this.checkingYtdlp = true;
    try {
      this.latestYtdlp = await getLatestYtdlpVersion();
      this.ytdlpCheckedAt = Date.now();
    } catch (err) {
      logsStore.append("tools", "warn", `yt-dlp update check failed: ${parseAppError(err).message}`);
    } finally {
      this.checkingYtdlp = false;
    }
  }

  /** Quiet background check that leaves the update section in Settings alone. */
  async checkAppUpdateQuietly(): Promise<void> {
    if (!isTauriRuntime() || this.checkingApp ||
        Date.now() - this.appCheckedAt < UPDATE_CHECK_MAX_AGE_MS) return;
    this.checkingApp = true;
    try {
      const { update_available, latest_version, current_version } = await checkAppUpdate();
      this.latestApp = update_available ? { latest: latest_version, current: current_version } : null;
      this.appCheckedAt = Date.now();
    } catch (err) {
      logsStore.append("tools", "warn", `App update check failed: ${parseAppError(err).message}`);
    } finally {
      this.checkingApp = false;
    }
  }

  openAppUpdate(): void {
    uiStore.openSettings("tools");
    // An earlier check in Settings may still say that the app is up to date.
    if (this.appUpdate?.latest_version !== this.latestApp?.latest && !this.checkingAppUpdate &&
        !this.downloadingAppUpdate && !this.launchingAppUpdate) void this.checkAppUpdate();
  }

  dismissAppUpdate(): void {
    this.dismissedApp = this.latestApp?.latest ?? null;
  }

  async updateYtdlp(): Promise<void> {
    if (this.ytdlpUsesOwnCopy) {
      uiStore.openSettings("tools");
      return;
    }
    await this.install("yt-dlp");
  }

  dismissYtdlpUpdate(): void {
    this.dismissedYtdlp = this.latestYtdlp;
  }

  async checkAppUpdate(): Promise<AppUpdateCheckResult | null> {
    if (this.checkingAppUpdate || this.downloadingAppUpdate || this.launchingAppUpdate) return null;
    this.verifiedAppUpdate = null;
    this.appUpdateDownloadError = null;
    this.checkingAppUpdate = true;
    this.appUpdateError = null;
    this.appUpdate = null;
    try {
      const result = await checkAppUpdate();
      this.appUpdate = result;
      return result;
    } catch (err) {
      this.appUpdateError = parseAppError(err).message;
      return null;
    } finally {
      this.checkingAppUpdate = false;
    }
  }

  private reportUpdateError(err: unknown): void {
    const { message } = parseAppError(err);
    this.appUpdateDownloadError = message;
    logsStore.append("tools", "error", message);
    toastStore.error(message);
  }

  async downloadAppUpdate(): Promise<AppUpdateDownloadResult | null> {
    if (this.downloadingAppUpdate || this.checkingAppUpdate || this.launchingAppUpdate) return null;
    const request = ++this.updateRequest;
    this.downloadingAppUpdate = true;
    this.verifiedAppUpdate = null;
    this.appUpdateDownloadError = null;
    this.appUpdateProgress = { downloadedBytes: 0, totalBytes: null, percent: 0, verifying: false };
    logsStore.append("tools", "info", t("tools.downloadingUpdate"));
    // Both the channel and the command can deliver the same terminal result.
    let finished = false;
    const finish = (result: AppUpdateDownloadResult | null, err?: unknown) => {
      if (finished || request !== this.updateRequest) return;
      finished = true;
      this.appUpdateProgress = null;
      if (result && this.appUpdate && result.version !== this.appUpdate.latest_version) {
        this.reportUpdateError(new Error(t("tools.releaseChanged")));
      } else if (result) {
        this.verifiedAppUpdate = result;
        const message = t("tools.updateVerified", { version: result.version });
        logsStore.append("tools", "success", message);
        toastStore.success(message);
      } else if (isCancelledError(err)) {
        const message = t("tools.updateCancelled");
        logsStore.append("tools", "info", message);
        toastStore.info(message);
      } else {
        this.reportUpdateError(err);
      }
    };
    try {
      const result = await downloadAppUpdate((event) => {
        if (finished || request !== this.updateRequest) return;
        switch (event.event) {
          case "started":
            this.appUpdateProgress = { downloadedBytes: 0, totalBytes: event.total_bytes, percent: 0, verifying: false };
            break;
          case "progress":
            this.appUpdateProgress = {
              downloadedBytes: event.downloaded_bytes, totalBytes: event.total_bytes,
              percent: event.percent, verifying: false,
            };
            break;
          case "verifying":
            if (this.appUpdateProgress) this.appUpdateProgress.verifying = true;
            logsStore.append("tools", "info", t("tools.verifyingUpdate"));
            break;
          case "verified":
            finish(event.result);
            break;
          case "cancelled":
            finish(null, { code: "CANCELLED", message: t("tools.updateCancelled") });
            break;
          case "error":
            finish(null, event);
        }
      });
      finish(result);
      return request === this.updateRequest ? this.verifiedAppUpdate : null;
    } catch (err) {
      finish(null, err);
      return null;
    } finally {
      if (request === this.updateRequest) this.downloadingAppUpdate = false;
    }
  }

  async cancelAppUpdateDownload(): Promise<boolean> {
    if (!this.downloadingAppUpdate) return false;
    try {
      return await cancelAppUpdateDownload();
    } catch (err) {
      this.reportUpdateError(err);
      return false;
    }
  }

  async launchVerifiedAppUpdate(): Promise<void> {
    if (this.launchingAppUpdate || this.downloadingAppUpdate || !this.verifiedAppUpdate ||
        !this.appUpdate?.update_available || this.verifiedAppUpdate.version !== this.appUpdate.latest_version) return;
    this.launchingAppUpdate = true;
    this.appUpdateDownloadError = null;
    try {
      await launchVerifiedAppUpdate();
    } catch (err) {
      this.reportUpdateError(err);
    } finally {
      this.launchingAppUpdate = false;
    }
  }

  async refresh(): Promise<ToolsStatusReport | null> {
    if (!isTauriRuntime()) {
      return this.report;
    }
    this.loading = true;
    this.error = null;
    try {
      const report = await getToolsStatus();
      this.report = report;
      if (report.all_available) {
        this.bannerDismissed = false;
      }
      logsStore.append(
        "tools",
        "info",
        `Tools inspected: ${report.tools.filter((x) => x.available).length}/${report.tools.length} available`
      );
      return report;
    } catch (err) {
      const parsed = parseAppError(err);
      this.error = parsed.message;
      logsStore.append("tools", "error", `Tool status inspection failed: ${parsed.message}`);
      return null;
    } finally {
      this.loading = false;
    }
  }

  async install(tool: ToolKind): Promise<ToolInstallResult | null> {
    if (this.installing[tool]) return null;
    this.installing = { ...this.installing, [tool]: true };
    logsStore.append("tools", "info", `Installing/updating ${tool} with SHA256 verification...`);

    try {
      const result = await installOrUpdateTool(tool);
      toastStore.success(
        t("tools.installedToast", {
          tool: result.tool,
          version: result.version ?? result.release_tag ?? "ok",
        })
      );
      logsStore.append(
        "tools",
        "success",
        `${tool} installed at ${result.path} (sha256: ${result.sha256.slice(0, 12)}...)`
      );
      await this.refresh();
      return result;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(t("tools.installFailed", { tool, error: parsed.message }));
      logsStore.append("tools", "error", `Install ${tool} failed: ${parsed.message}`);
      return null;
    } finally {
      const next = { ...this.installing };
      delete next[tool];
      this.installing = next;
    }
  }

  async installAllMissing(): Promise<void> {
    const missing = this.missingTools.map((m) => m.tool);
    // Installing ffmpeg also installs ffprobe and ffplay in one archive.
    const deduplicated: ToolKind[] = [];
    let hasFfmpegBundle = false;
    for (const tool of missing) {
      if (tool === "ffmpeg" || tool === "ffprobe" || tool === "ffplay") {
        if (!hasFfmpegBundle) {
          hasFfmpegBundle = true;
          deduplicated.push("ffmpeg");
        }
      } else {
        deduplicated.push(tool);
      }
    }
    for (const tool of deduplicated) {
      await this.install(tool);
    }
  }

  dismissBanner(): void {
    this.bannerDismissed = true;
  }

  reset(): void {
    this.updateRequest++;
    this.downloadingAppUpdate = false;
    this.appUpdateProgress = null;
    this.verifiedAppUpdate = null;
    this.appUpdateDownloadError = null;
    this.launchingAppUpdate = false;
    this.appUpdate = null;
    this.appUpdateError = null;
    this.checkingAppUpdate = false;
    this.report = null;
    this.loading = false;
    this.installing = {};
    this.bannerDismissed = false;
    this.error = null;
    this.latestYtdlp = null;
    this.dismissedYtdlp = null;
    this.checkingYtdlp = false;
    this.ytdlpCheckedAt = 0;
    this.latestApp = null;
    this.dismissedApp = null;
    this.checkingApp = false;
    this.appCheckedAt = 0;
  }
}

export const toolsStore = new ToolsStore();
