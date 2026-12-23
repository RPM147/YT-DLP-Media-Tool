import {
  cancelDownload,
  createDefaultDownloadOptions,
  downloadMedia,
  getInfo,
  getPlaylistEntries,
  normalizeAdvancedOptions,
  isCancelledError,
  isCookieDbLockedError,
  parseAppError,
  type AppSettings,
  type AutoRoutingRule,
  type DownloadOptions,
  type DownloadPreset,
  type DownloadProgressEvent,
  type DownloadResult,
  type PostProcessStage,
  type VideoInfo,
} from "../api";
import { t } from "../i18n/index.svelte";
import { errorSummary } from "../utils/errorHints";
import { downloadNotice } from "../utils/downloadWarnings";
import { applyRoutingRuleToOptions, matchRoutingRule, type RoutingContext } from "../utils/routing";
import { applyPresetToOptions, builtinPresets } from "../presets";
import { formatSecondsTimestamp, supportsThumbnailEmbed } from "../utils/format";
import { historyStore } from "./history.svelte";
import { logsStore } from "./logs.svelte";
import { settingsStore } from "./settings.svelte";
import { toastStore } from "./toast.svelte";
import { uiStore } from "./ui.svelte";

export type DownloadLifecycleStatus =
  | "idle"
  | "starting"
  | "downloading"
  | "post_processing"
  | "completed"
  | "cancelled"
  | "error";

export interface SpeedSample {
  timestamp: number;
  bytesPerSec: number;
}

const MAX_SPEED_SAMPLES = 90;

function generateId(prefix: string): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return `${prefix}-${crypto.randomUUID()}`;
  }
  return `${prefix}-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

class DownloadsStore {
  options = $state<DownloadOptions>(createDefaultDownloadOptions());
  videoInfo = $state<VideoInfo | null>(null);
  fetchingInfo = $state<boolean>(false);
  fetchError = $state<string | null>(null);
  private infoRequest = 0;

  status = $state<DownloadLifecycleStatus>("idle");
  activeDownloadId = $state<string | null>(null);
  cancelling = $state<boolean>(false);
  private pendingCancelRequested = false;

  percent = $state<number>(0);
  downloadedBytes = $state<number>(0);
  totalBytes = $state<number | null>(null);
  speedBytesPerSec = $state<number | null>(null);
  speedText = $state<string>("");
  etaSeconds = $state<number | null>(null);
  etaText = $state<string>("");
  fragmentIndex = $state<number | null>(null);
  fragmentCount = $state<number | null>(null);
  filename = $state<string | null>(null);
  postProcessStage = $state<PostProcessStage | null>(null);
  postProcessMessage = $state<string>("");
  lastResult = $state<DownloadResult | null>(null);
  errorMessage = $state<string | null>(null);

  speedSamples = $state.raw<SpeedSample[]>([]);

  get isActive(): boolean {
    return (
      this.status === "starting" ||
      this.status === "downloading" ||
      this.status === "post_processing"
    );
  }

  applySettingsDefaults(settings: AppSettings): void {
    if (this.isActive) return;
    this.undoAppliedRoutingRule();
    this.options = {
      ...this.options,
      ...normalizeAdvancedOptions(settings),
      use_download_archive: settings.use_download_archive,
      custom_format: this.options.quality === settings.default_quality ? this.options.custom_format : null,
      quality: settings.default_quality,
      format: settings.default_format,
      output_dir: settings.download_path,
      audio_quality: settings.default_audio_quality,
      subtitles: settings.embed_subtitles,
      subtitle_include_auto: settings.subtitle_include_auto,
      subtitle_embed: settings.subtitle_embed,
      subtitle_format: settings.subtitle_format ?? null,
      embed_thumbnail: settings.embed_thumbnail,
      embed_metadata: settings.embed_metadata,
      write_description: settings.write_description,
      concurrent_fragments: settings.concurrent_fragments,
    };
  }

  applyPreset(preset: DownloadPreset): void {
    if (this.isActive) return;
    this.undoAppliedRoutingRule();
    this.options = applyPresetToOptions(this.options, preset);
  }

  appliedRoutingRule = $state<{ rule: AutoRoutingRule; previousOptions: DownloadOptions } | null>(null);
  private routingDismissedForUrl: string | null = null;

  private evaluateRouting(context: RoutingContext): void {
    const { url, start_time, end_time, playlist_items, cookie_source } = this.options;
    // Metadata may carry a canonical URL. Undo belongs to the URL in the input.
    if (this.isActive || this.routingDismissedForUrl === url.trim()) return;
    const rule = matchRoutingRule(settingsStore.data.routing_rules, context);
    if (!rule || rule.id === this.appliedRoutingRule?.rule.id) return;
    const previousOptions = this.appliedRoutingRule?.previousOptions ?? $state.snapshot(this.options);
    const presets = [...builtinPresets(), ...settingsStore.data.download_presets];
    this.options = {
      ...applyRoutingRuleToOptions(previousOptions, rule, presets),
      url, start_time, end_time, playlist_items, cookie_source,
    };
    this.appliedRoutingRule = { rule: { ...rule }, previousOptions };
    logsStore.append("download", "info", t("routing.applied", { name: rule.name }));
  }

  undoAppliedRoutingRule(): void {
    if (!this.appliedRoutingRule) return;
    const { url, start_time, end_time, playlist_items } = this.options;
    this.options = { ...this.appliedRoutingRule.previousOptions, url, start_time, end_time, playlist_items };
    this.routingDismissedForUrl = url.trim();
    this.appliedRoutingRule = null;
  }

  setClipHandoff(url: string, startSeconds: number, endSeconds?: number | null): void {
    this.setUrl(url);
    this.options.start_time = formatSecondsTimestamp(startSeconds);
    this.options.end_time = endSeconds == null ? null : formatSecondsTimestamp(endSeconds);
    this.options.playlist_items = null;
  }

  buildRoutedOptionsForUrl(url: string): DownloadOptions {
    const options = { ...this.buildCurrentOptions(url), custom_format: null };
    const { routing_rules, download_presets } = settingsStore.data;
    const rule = routing_rules.length && matchRoutingRule(routing_rules, { url });
    return rule ? applyRoutingRuleToOptions(options, rule, [...builtinPresets(), ...download_presets]) : options;
  }

  setUrl(url: string, options?: { autoFetch?: boolean }): void {
    const changed = url.trim() !== this.options.url.trim();
    if (changed) {
      this.undoAppliedRoutingRule();
      this.options.playlist_items = null;
      this.options.start_time = null;
      this.options.end_time = null;
      this.routingDismissedForUrl = null;
      this.infoRequest++;
      this.fetchingInfo = false;
      this.videoInfo = null;
      this.options.custom_format = null;
      if (this.lastResult && !this.lastResult.items.length) this.lastResult = null;
    }
    this.options.url = url;
    this.fetchError = null;
    if (changed && this.isValidUrl(url.trim())) this.evaluateRouting({ url });
    if (options?.autoFetch && url.trim()) {
      void this.fetchInfo(url);
    }
  }

  setPlaylistItems(expr: string | null): void {
    this.options.playlist_items = expr && expr.trim() ? expr.trim() : null;
  }

  private isValidUrl(url: string): boolean {
    return /^https?:\/\/[^/?#\s]/i.test(url) && !/\s/.test(url) && URL.canParse(url);
  }

  validateUrl(url: string): boolean {
    if (this.isValidUrl(url)) {
      this.fetchError = null;
      return true;
    }
    this.fetchError = t(url ? "download.invalidUrl" : "download.enterUrlFirst");
    toastStore.warning(this.fetchError);
    return false;
  }

  buildCurrentOptions(urlOverride?: string): DownloadOptions {
    const url = (urlOverride ?? this.options.url).trim();
    const sameUrl = url === this.options.url.trim();
    // A quick add for another URL must not inherit the current automatic route.
    const base = sameUrl ? this.options : this.appliedRoutingRule?.previousOptions ?? this.options;
    const cleanSubtitleLangs = base.subtitle_langs
      .map((l) => l.trim())
      .filter(Boolean);
    return {
      ...base,
      url,
      custom_format: sameUrl ? base.custom_format?.trim() || null : null,
      use_download_archive: Boolean(base.use_download_archive),
      output_dir: base.output_dir.trim() || settingsStore.data.download_path,
      ...normalizeAdvancedOptions(base),
      subtitle_langs: cleanSubtitleLangs.length > 0 ? cleanSubtitleLangs : ["en"],
      subtitle_include_auto: base.subtitle_include_auto,
      subtitle_embed: base.subtitle_embed,
      subtitle_format: base.subtitle_format?.trim() || null,
      subtitle_only: Boolean(base.subtitle_only),
      embed_thumbnail:
        base.embed_thumbnail && supportsThumbnailEmbed(base.format),
      cookie_source: uiStore.cookieSource,
      playlist_items: sameUrl ? base.playlist_items?.trim() || null : null,
      start_time: sameUrl ? base.start_time?.trim() || null : null,
      end_time: sameUrl ? base.end_time?.trim() || null : null,
      download_id: null,
    };
  }

  buildBatchOptions(): DownloadOptions {
    // The importer supplies each URL, so the form's selection never applies.
    return { ...this.buildCurrentOptions(), custom_format: null, playlist_items: null, start_time: null, end_time: null };
  }

  async fetchInfo(urlOverride?: string): Promise<VideoInfo | null> {
    const targetUrl = (urlOverride ?? this.options.url).trim();
    this.setUrl(targetUrl);
    if (!this.validateUrl(targetUrl)) return null;
    const request = ++this.infoRequest;
    this.fetchingInfo = true;
    logsStore.append("download", "info", `Fetching info for ${targetUrl}`);

    try {
      const info = await getInfo(targetUrl, uiStore.cookieSource);
      if (request !== this.infoRequest) return null;
      this.videoInfo = info;
      this.evaluateRouting({
        url: info.webpage_url || targetUrl, channel: info.channel || info.uploader,
        title: info.title, duration: info.duration,
      });
      logsStore.append("download", "success", `Loaded metadata: ${info.title}`);
      return info;
    } catch (err) {
      if (request !== this.infoRequest) return null;
      const parsed = parseAppError(err);
      this.fetchError = parsed.message;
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
            if (request === this.infoRequest) await this.fetchInfo(targetUrl);
          },
        });
      } else {
        toastStore.error(errorSummary(parsed.message));
        logsStore.append("download", "error", `Fetch info failed: ${parsed.message}`);
      }
      return null;
    } finally {
      if (request === this.infoRequest) this.fetchingInfo = false;
    }
  }

  async openPlaylistSelector(urlOverride?: string): Promise<void> {
    const targetUrl = (urlOverride ?? this.options.url).trim();
    if (!this.validateUrl(targetUrl)) return;

    uiStore.openPlaylistModal({
      url: targetUrl,
      title: this.videoInfo?.title || targetUrl,
      entries: this.videoInfo?.entries ?? [],
      loading: true,
      error: null,
    });
    const pendingModal = uiStore.playlistModal;

    try {
      const entries = await getPlaylistEntries(targetUrl, uiStore.cookieSource);
      if (uiStore.playlistModal !== pendingModal) return;
      uiStore.openPlaylistModal({
        url: targetUrl,
        title: this.videoInfo?.title || targetUrl,
        entries,
        loading: false,
        error: null,
      });
    } catch (err) {
      if (uiStore.playlistModal !== pendingModal) return;
      const parsed = parseAppError(err);
      if (isCookieDbLockedError(err)) {
        uiStore.closePlaylistModal();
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
            await this.openPlaylistSelector(targetUrl);
          },
        });
      } else {
        uiStore.openPlaylistModal({
          url: targetUrl,
          title: this.videoInfo?.title || targetUrl,
          entries: [],
          loading: false,
          error: parsed.message,
        });
      }
    }
  }

  async startDownload(): Promise<DownloadResult | null> {
    if (this.isActive) return null;
    const url = this.options.url.trim();
    if (!this.validateUrl(url)) return null;

    const downloadId = generateId("dl");
    const requestOptions: DownloadOptions = {
      ...this.buildCurrentOptions(url),
      download_id: downloadId,
    };

    this.activeDownloadId = downloadId;
    this.status = "starting";
    this.cancelling = false;
    this.pendingCancelRequested = false;
    this.percent = 0;
    this.downloadedBytes = 0;
    this.totalBytes = null;
    this.speedBytesPerSec = null;
    this.speedText = "";
    this.etaSeconds = null;
    this.etaText = "";
    this.fragmentIndex = null;
    this.fragmentCount = null;
    this.filename = null;
    this.postProcessStage = null;
    this.postProcessMessage = "";
    this.lastResult = null;
    this.errorMessage = null;
    this.speedSamples = [];

    logsStore.append("download", "info", `Starting download (${requestOptions.format} / ${requestOptions.quality}): ${url}`);

    try {
      const result = await downloadMedia(requestOptions, (event) => {
        this.handleEvent(event);
      });

      this.status = "completed";
      this.percent = 100;
      this.postProcessStage = "finished";
      this.lastResult = result;
      this.activeDownloadId = null;
      this.cancelling = false;
      this.pendingCancelRequested = false;

      const warning = downloadNotice(result);
      if (warning) {
        toastStore.warning(warning);
        logsStore.append("download", "warn", warning);
        if (result.items.length) void historyStore.refresh();
        return result;
      }
      const skipped = result.skipped_archive_count;
      if (skipped > 0 && !result.items.length) {
        const message = t("download.skippedArchiveToast", { count: skipped });
        toastStore.info(message);
        logsStore.append("download", "info", message);
        return result;
      }
      const message = skipped > 0
        ? t("download.completedWithSkippedToast", { downloaded: result.items.length, skipped })
        : t("download.completedToast", { title: result.items[0]?.title || this.videoInfo?.title || url });
      toastStore.success(message);
      logsStore.append("download", "success", message);
      void historyStore.refresh();
      return result;
    } catch (err) {
      this.activeDownloadId = null;
      this.cancelling = false;
      this.pendingCancelRequested = false;

      if (isCancelledError(err)) {
        this.status = "cancelled";
        toastStore.info(t("download.cancelledToast"));
        logsStore.append("download", "warn", `Download cancelled: ${url}`);
        return null;
      }

      const parsed = parseAppError(err);
      this.status = "error";
      this.errorMessage = parsed.message;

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
            await this.startDownload();
          },
        });
      } else {
        toastStore.error(errorSummary(parsed.message));
      }
      logsStore.append("download", "error", `Download failed: ${parsed.message}`);
      return null;
    }
  }

  async cancelActiveDownload(): Promise<boolean> {
    if (!this.activeDownloadId || this.cancelling) return false;
    this.cancelling = true;
    try {
      const cancelled = await cancelDownload(this.activeDownloadId);
      if (cancelled) {
        this.pendingCancelRequested = false;
        logsStore.append("download", "warn", `Cancel requested for ${this.activeDownloadId}`);
      } else {
        // Process may still be in early startup before active_downloads registration;
        // arm deferred cancel on `started` and keep button usable for retry.
        this.pendingCancelRequested = this.status === "starting";
        this.cancelling = false;
      }
      return cancelled;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(parsed.message);
      this.cancelling = false;
      this.pendingCancelRequested = false;
      return false;
    }
  }

  handleEvent(event: DownloadProgressEvent): void {
    switch (event.event) {
      case "started":
        this.activeDownloadId = event.download_id;
        this.status = "downloading";
        if (this.pendingCancelRequested) {
          this.pendingCancelRequested = false;
          void this.cancelActiveDownload();
        }
        break;
      case "progress": {
        this.status = "downloading";
        this.percent = Number.isFinite(event.percent)
          ? Math.min(100, Math.max(0, event.percent))
          : this.percent;
        this.downloadedBytes = event.downloaded_bytes;
        this.totalBytes = event.total_bytes ?? null;
        this.speedBytesPerSec = event.speed_bytes_per_sec ?? null;
        this.speedText = event.speed_text;
        this.etaSeconds = event.eta_seconds ?? null;
        this.etaText = event.eta_text;
        this.fragmentIndex = event.fragment_index ?? null;
        this.fragmentCount = event.fragment_count ?? null;
        if (event.filename) {
          this.filename = event.filename;
        }
        if (
          event.speed_bytes_per_sec != null &&
          Number.isFinite(event.speed_bytes_per_sec) &&
          event.speed_bytes_per_sec >= 0
        ) {
          const next = this.speedSamples.slice(1 - MAX_SPEED_SAMPLES);
          next.push({ timestamp: Date.now(), bytesPerSec: event.speed_bytes_per_sec });
          this.speedSamples = next;
        }
        break;
      }
      case "post_process":
        this.status = "post_processing";
        this.postProcessStage = event.stage;
        this.postProcessMessage = event.message;
        logsStore.append("download", "info", event.message);
        break;
      case "log":
        logsStore.appendStreamLine("download", event.stream, event.line);
        break;
      case "completed":
        this.status = "completed";
        this.percent = 100;
        this.lastResult = event.result;
        this.postProcessStage = "finished";
        break;
      case "cancelled":
        this.status = "cancelled";
        this.cancelling = false;
        break;
      case "error":
        this.status = "error";
        this.errorMessage = event.message;
        break;
    }
  }

  resetProgress(): void {
    this.status = "idle";
    this.activeDownloadId = null;
    this.cancelling = false;
    this.pendingCancelRequested = false;
    this.percent = 0;
    this.downloadedBytes = 0;
    this.totalBytes = null;
    this.speedBytesPerSec = null;
    this.speedText = "";
    this.etaSeconds = null;
    this.etaText = "";
    this.fragmentIndex = null;
    this.fragmentCount = null;
    this.filename = null;
    this.postProcessStage = null;
    this.postProcessMessage = "";
    this.lastResult = null;
    this.errorMessage = null;
    this.speedSamples = [];
  }

  reset(): void {
    this.appliedRoutingRule = null;
    this.routingDismissedForUrl = null;
    this.infoRequest++;
    this.options = createDefaultDownloadOptions();
    this.videoInfo = null;
    this.fetchingInfo = false;
    this.fetchError = null;
    this.resetProgress();
  }
}

export const downloadsStore = new DownloadsStore();
