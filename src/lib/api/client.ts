import { Channel, invoke, isTauri } from "@tauri-apps/api/core";
import type {
  ChapterSplitRequest,
  CompressTargetRequest,
  TrimClipRequest,
  AudioExtractRequest,
  SubtitleApplyRequest,
  SubtitleCreateRequest,
  ConcatClipsRequest,
  HardwareEncoderInfo,
  MediaProbeInfo,
  StudioEvent,
  StudioJobResult,
  AppInfo,
  AppSettings,
  SpeechStatus,
  SpeechModel,
  SpeechProgress,
  SettingsBundleSummary,
  SettingsBundleImportResult,
  SettingsImportMode,
  AppUpdateDownloadEvent,
  AppUpdateDownloadResult,
  ClipboardEvent,
  TranscriptMergeExportRequest,
  TranscriptMergeExportResult,
  AppUpdateCheckResult,
  BatchImportResponse,
  BrowserProfileStatus,
  CookieSource,
  DownloadArchiveStatus,
  PostQueueAction,
  DownloadOptions,
  DownloadProgressEvent,
  DownloadResult,
  FfplayLaunchResult,
  HistoryEntry,
  HistoryEntryId,
  PlayerPreviewResolution,
  PlaylistEntry,
  QueueAddRequest,
  QueueEvent,
  QueueItem,
  QueueExportResult,
  QueueSnapshot,
  QueueSummary,
  ScheduleStatus,
  SearchResult,
  ToolInstallResult,
  ToolKind,
  ToolsStatusReport,
  TranscriptDirectorySearchResult,
  TranscriptEvent,
  TranscriptJobRecord,
  TranscriptPreviewFile,
  TranscriptPreviewResult,
  TranscriptQueueAddRequest,
  TranscriptQueueItem,
  TranscriptQueueSnapshot,
  TranscriptQueueSummary,
  TranscriptReport,
  TranscriptRequest,
  VideoInfo,
  Watch,
  WatchAddRequest,
  WatchCheckSummary,
  WatchConfig,
  WatchSnapshot,
  WatchVideoAction,
  WatchVideoRef,
  WatchVideoResult,
} from "./types";

export interface EventChannelLike<T> {
  onmessage: ((message: T) => void) | null;
}

export interface ApiTransport {
  invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T>;
  createChannel<T>(onMessage: (event: T) => void): EventChannelLike<T>;
  isRuntimeAvailable(): boolean;
}

const defaultTransport: ApiTransport = {
  invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
    return invoke<T>(cmd, args);
  },
  createChannel<T>(onMessage: (event: T) => void): EventChannelLike<T> {
    const channel = new Channel<T>();
    channel.onmessage = onMessage;
    return channel;
  },
  isRuntimeAvailable(): boolean {
    return isTauri();
  },
};

let activeTransport: ApiTransport = defaultTransport;

export function setApiTransport(transport: ApiTransport): void {
  activeTransport = transport;
  resetSubscriptions();
}

export function resetApiTransport(): void {
  activeTransport = defaultTransport;
  resetSubscriptions();
}

export function isTauriRuntime(): boolean {
  return activeTransport.isRuntimeAvailable();
}

function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return activeTransport.invoke<T>(cmd, args);
}

// ---------------------------------------------------------------------------
// Core, Tools, Settings & History commands
// ---------------------------------------------------------------------------

export function getAppInfo(): Promise<AppInfo> {
  return call<AppInfo>("get_app_info");
}

export function getAutostart(): Promise<boolean> {
  return call("get_autostart");
}

export function setAutostart(enabled: boolean): Promise<void> {
  return call("set_autostart", { enabled });
}

export function openLocalOutput(path: string): Promise<void> {
  return call<void>("open_local_output", { path });
}

export function subscribeClipboardEvents(onEvent: (event: ClipboardEvent) => void): Promise<boolean> {
  return call<boolean>("subscribe_clipboard_events", { onEvent: activeTransport.createChannel(onEvent) });
}

export function exportMergedTranscripts(request: TranscriptMergeExportRequest): Promise<TranscriptMergeExportResult> {
  return call<TranscriptMergeExportResult>("export_merged_transcripts", { request });
}

export function downloadAppUpdate(onEvent: (event: AppUpdateDownloadEvent) => void): Promise<AppUpdateDownloadResult> {
  return call<AppUpdateDownloadResult>("download_app_update", { onEvent: activeTransport.createChannel(onEvent) });
}

export function cancelAppUpdateDownload(): Promise<boolean> {
  return call<boolean>("cancel_app_update_download");
}

export function launchVerifiedAppUpdate(): Promise<void> {
  return call<void>("launch_verified_app_update");
}

export function checkAppUpdate(): Promise<AppUpdateCheckResult> {
  return call<AppUpdateCheckResult>("check_app_update");
}

export function getLatestYtdlpVersion(): Promise<string> {
  return call<string>("get_latest_ytdlp_version");
}

export function getToolsStatus(): Promise<ToolsStatusReport> {
  return call<ToolsStatusReport>("get_tools_status");
}

export function installOrUpdateTool(tool: ToolKind): Promise<ToolInstallResult> {
  return call<ToolInstallResult>("install_or_update_tool", { tool });
}

export function getSpeechStatus(): Promise<SpeechStatus> {
  return call("get_speech_status");
}

export function installSpeechModel(model: SpeechModel, onProgress: (event: SpeechProgress) => void): Promise<void> {
  return call("install_speech_model", { model, channel: activeTransport.createChannel(onProgress) });
}

export function cancelSpeechInstall(): Promise<boolean> {
  return call("cancel_speech_install");
}

export function removeSpeechModel(model: SpeechModel): Promise<void> {
  return call("remove_speech_model", { model });
}

export function getSettings(): Promise<AppSettings> {
  return call<AppSettings>("get_settings");
}

export function exportSettingsBundle(path: string): Promise<SettingsBundleSummary> {
  return call<SettingsBundleSummary>("export_settings_bundle", { path });
}

export function importSettingsBundle(path: string, mode: SettingsImportMode): Promise<SettingsBundleImportResult> {
  return call<SettingsBundleImportResult>("import_settings_bundle", { path, mode });
}

export function saveSettings(settings: AppSettings): Promise<AppSettings> {
  return call<AppSettings>("save_settings", { settings });
}

export function listHistory(
  query?: string | null,
  limit?: number | null
): Promise<HistoryEntry[]> {
  return call<HistoryEntry[]>("list_history", {
    query: query ?? null,
    limit: limit ?? null,
  });
}

export function checkHistoryFiles(ids: HistoryEntryId[]): Promise<HistoryEntryId[]> {
  return call<HistoryEntryId[]>("check_history_files", { ids });
}

export function removeHistoryEntry(id: HistoryEntryId, trashFile: boolean): Promise<boolean> {
  return call<boolean>("remove_history_entry", { id, trashFile });
}

export function clearHistory(): Promise<number> {
  return call<number>("clear_history");
}

// ---------------------------------------------------------------------------
// yt-dlp Core commands
// ---------------------------------------------------------------------------

export function getInfo(
  url: string,
  cookieSource?: CookieSource | null
): Promise<VideoInfo> {
  return call<VideoInfo>("get_info", {
    url,
    cookieSource: cookieSource ?? null,
  });
}

export function getPlaylistEntries(
  url: string,
  cookieSource?: CookieSource | null
): Promise<PlaylistEntry[]> {
  return call<PlaylistEntry[]>("get_playlist_entries", {
    url,
    cookieSource: cookieSource ?? null,
  });
}

export function searchYoutube(
  query: string,
  limit?: number | null,
  cookieSource?: CookieSource | null
): Promise<SearchResult[]> {
  return call<SearchResult[]>("search_youtube", {
    query,
    limit: limit ?? null,
    cookieSource: cookieSource ?? null,
  });
}

export function downloadMedia(
  options: DownloadOptions,
  onEvent: (event: DownloadProgressEvent) => void
): Promise<DownloadResult> {
  const channel = activeTransport.createChannel<DownloadProgressEvent>(onEvent);
  return call<DownloadResult>("download_media", {
    options,
    onEvent: channel,
  });
}

export function cancelDownload(downloadId: string): Promise<boolean> {
  return call<boolean>("cancel_download", { downloadId });
}

export function detectBrowserProfiles(): Promise<BrowserProfileStatus[]> {
  return call<BrowserProfileStatus[]>("detect_browser_profiles");
}

// ---------------------------------------------------------------------------
// Parallel Media Queue & Scheduler commands
// ---------------------------------------------------------------------------

export function listQueue(): Promise<QueueItem[]> {
  return call<QueueItem[]>("list_queue");
}

export function getDownloadArchiveStatus(): Promise<DownloadArchiveStatus> {
  return call<DownloadArchiveStatus>("get_download_archive_status");
}

export function clearDownloadArchive(): Promise<number> {
  return call<number>("clear_download_archive");
}

export function setPostQueueAction(action: PostQueueAction): Promise<PostQueueAction> {
  return call<PostQueueAction>("set_post_queue_action", { action });
}

export function cancelPostQueueAction(): Promise<boolean> {
  return call<boolean>("cancel_post_queue_action");
}

export function getQueueSnapshot(): Promise<QueueSnapshot> {
  return call<QueueSnapshot>("get_queue_snapshot");
}

export function addQueueItem(request: QueueAddRequest): Promise<QueueItem> {
  return call<QueueItem>("add_queue_item", { request });
}

export function addQueueItems(requests: QueueAddRequest[]): Promise<QueueItem[]> {
  return call<QueueItem[]>("add_queue_items", { requests });
}

export function importQueueBatchText(
  text: string,
  options?: DownloadOptions | null
): Promise<BatchImportResponse> {
  return call<BatchImportResponse>("import_queue_batch_text", {
    text,
    options: options ?? null,
  });
}

export function importQueueBatchFile(
  path: string,
  options?: DownloadOptions | null
): Promise<BatchImportResponse> {
  return call<BatchImportResponse>("import_queue_batch_file", {
    path,
    options: options ?? null,
  });
}

export function exportQueueBatchFile(
  path: string,
  includeCompleted = false
): Promise<QueueExportResult> {
  return call<QueueExportResult>("export_queue_batch_file", { path, includeCompleted });
}

export function importQueueDrop(
  paths: string[],
  text?: string | null,
  options?: DownloadOptions | null
): Promise<BatchImportResponse> {
  return call<BatchImportResponse>("import_queue_drop", {
    paths,
    text: text ?? null,
    options: options ?? null,
  });
}

export function removeQueueItem(itemId: string): Promise<boolean> {
  return call<boolean>("remove_queue_item", { itemId });
}

export function clearQueue(onlyFinished = false): Promise<number> {
  return call<number>("clear_queue", { onlyFinished });
}

export function reorderQueue(orderedIds: string[]): Promise<QueueItem[]> {
  return call<QueueItem[]>("reorder_queue", { orderedIds });
}

/** True if the queue still needs a manual start. */
export function releaseQueueItem(itemId: string): Promise<boolean> {
  return call<boolean>("release_queue_item", { itemId });
}

export function retryQueueItem(itemId: string): Promise<QueueItem> {
  return call<QueueItem>("retry_queue_item", { itemId });
}

export function retryFailedQueueItems(): Promise<number> {
  return call<number>("retry_failed_queue_items");
}

export function startQueue(): Promise<QueueSummary> {
  return call<QueueSummary>("start_queue");
}

export function stopQueue(): Promise<number> {
  return call<number>("stop_queue");
}

export function cancelQueueItem(itemId: string): Promise<boolean> {
  return call<boolean>("cancel_queue_item", { itemId });
}

export function scheduleQueue(timeInput: string): Promise<ScheduleStatus> {
  return call<ScheduleStatus>("schedule_queue", { timeInput });
}

export function cancelQueueSchedule(): Promise<boolean> {
  return call<boolean>("cancel_queue_schedule");
}

export function getQueueSchedule(): Promise<ScheduleStatus> {
  return call<ScheduleStatus>("get_queue_schedule");
}

// ---------------------------------------------------------------------------
// Player commands
// ---------------------------------------------------------------------------

export function resolvePlayerPreview(
  url: string,
  cookieSource?: CookieSource | null
): Promise<PlayerPreviewResolution> {
  return call<PlayerPreviewResolution>("resolve_player_preview", {
    url,
    cookieSource: cookieSource ?? null,
  });
}

export function launchFfplay(params: {
  target: string;
  windowTitle?: string | null;
  cookieSource?: CookieSource | null;
  isDirectStream?: boolean | null;
  audioUrl?: string | null;
  startSeconds?: number | null;
}): Promise<FfplayLaunchResult> {
  return call<FfplayLaunchResult>("launch_ffplay", {
    target: params.target,
    windowTitle: params.windowTitle ?? null,
    cookieSource: params.cookieSource ?? null,
    isDirectStream: params.isDirectStream ?? false,
    audioUrl: params.audioUrl ?? null,
    startSeconds: params.startSeconds ?? null,
  });
}

// ---------------------------------------------------------------------------
// Transcript Engine, Queue, Jobs & Preview/Search commands
// ---------------------------------------------------------------------------

export function runTranscript(
  request: TranscriptRequest,
  onEvent: (event: TranscriptEvent) => void
): Promise<TranscriptReport> {
  const channel = activeTransport.createChannel<TranscriptEvent>(onEvent);
  return call<TranscriptReport>("run_transcript", {
    request,
    onEvent: channel,
  });
}

export function cancelTranscriptRun(jobId: string): Promise<boolean> {
  return call<boolean>("cancel_transcript_run", { jobId });
}

export function listTranscriptQueue(): Promise<TranscriptQueueItem[]> {
  return call<TranscriptQueueItem[]>("list_transcript_queue");
}

export function getTranscriptQueueSnapshot(): Promise<TranscriptQueueSnapshot> {
  return call<TranscriptQueueSnapshot>("get_transcript_queue_snapshot");
}

export function addTranscriptQueueItem(
  request: TranscriptQueueAddRequest
): Promise<TranscriptQueueItem> {
  return call<TranscriptQueueItem>("add_transcript_queue_item", { request });
}

export function addTranscriptQueueItems(
  requests: TranscriptQueueAddRequest[]
): Promise<TranscriptQueueItem[]> {
  return call<TranscriptQueueItem[]>("add_transcript_queue_items", { requests });
}

export function removeTranscriptQueueItem(itemId: string): Promise<boolean> {
  return call<boolean>("remove_transcript_queue_item", { itemId });
}

export function clearTranscriptQueue(onlyFinished = false): Promise<number> {
  return call<number>("clear_transcript_queue", { onlyFinished });
}

export function reorderTranscriptQueue(
  orderedIds: string[]
): Promise<TranscriptQueueItem[]> {
  return call<TranscriptQueueItem[]>("reorder_transcript_queue", { orderedIds });
}

export function retryTranscriptQueueItem(itemId: string): Promise<TranscriptQueueItem> {
  return call<TranscriptQueueItem>("retry_transcript_queue_item", { itemId });
}

export function retryFailedTranscriptQueueItems(): Promise<number> {
  return call<number>("retry_failed_transcript_queue_items");
}

export function startTranscriptQueue(): Promise<TranscriptQueueSummary> {
  return call<TranscriptQueueSummary>("start_transcript_queue");
}

export function stopTranscriptQueue(): Promise<number> {
  return call<number>("stop_transcript_queue");
}

export function cancelTranscriptQueueItem(itemId: string): Promise<boolean> {
  return call<boolean>("cancel_transcript_queue_item", { itemId });
}

export function listTranscriptJobs(
  query?: string | null,
  limit?: number | null
): Promise<TranscriptJobRecord[]> {
  return call<TranscriptJobRecord[]>("list_transcript_jobs", {
    query: query ?? null,
    limit: limit ?? null,
  });
}

export function deleteTranscriptJob(jobId: string): Promise<boolean> {
  return call<boolean>("delete_transcript_job", { jobId });
}

export function clearTranscriptJobs(): Promise<number> {
  return call<number>("clear_transcript_jobs");
}

export function listTranscriptFiles(rootDir: string): Promise<TranscriptPreviewFile[]> {
  return call<TranscriptPreviewFile[]>("list_transcript_files", { rootDir });
}

export function readTranscriptPreview(params: {
  filePath: string;
  rootDir?: string | null;
  query?: string | null;
  caseSensitive?: boolean | null;
  maxBytes?: number | null;
}): Promise<TranscriptPreviewResult> {
  return call<TranscriptPreviewResult>("read_transcript_preview", {
    filePath: params.filePath,
    rootDir: params.rootDir ?? null,
    query: params.query ?? null,
    caseSensitive: params.caseSensitive ?? false,
    maxBytes: params.maxBytes ?? null,
  });
}

export function searchTranscripts(params: {
  rootDir: string;
  query: string;
  caseSensitive?: boolean | null;
  formatFilter?: string | null;
  maxHits?: number | null;
}): Promise<TranscriptDirectorySearchResult> {
  return call<TranscriptDirectorySearchResult>("search_transcripts", {
    rootDir: params.rootDir,
    query: params.query,
    caseSensitive: params.caseSensitive ?? false,
    formatFilter: params.formatFilter ?? null,
    maxHits: params.maxHits ?? null,
  });
}

// ---------------------------------------------------------------------------
// Single App-Wide Channel Subscription Manager
// Ensures exactly ONE Rust broadcast->Channel forwarder per stream across app lifecycle.
// ---------------------------------------------------------------------------

type QueueListener = (event: QueueEvent) => void;
type TranscriptListener = (event: TranscriptEvent) => void;

const queueListeners = new Set<QueueListener>();
let queueSubscribed = false;
let queueSubscribePromise: Promise<QueueSnapshot> | null = null;
let queueChannel: EventChannelLike<QueueEvent> | null = null;

const transcriptListeners = new Set<TranscriptListener>();
let transcriptSubscribed = false;
let transcriptSubscribePromise: Promise<TranscriptQueueSnapshot> | null = null;
let transcriptChannel: EventChannelLike<TranscriptEvent> | null = null;

export function addQueueEventListener(listener: QueueListener): () => void {
  queueListeners.add(listener);
  return () => {
    queueListeners.delete(listener);
  };
}

export async function ensureQueueEventSubscription(): Promise<QueueSnapshot> {
  if (queueSubscribed) {
    return getQueueSnapshot();
  }
  if (queueSubscribePromise) {
    return queueSubscribePromise;
  }

  queueChannel = activeTransport.createChannel<QueueEvent>((event) => {
    for (const listener of queueListeners) {
      listener(event);
    }
  });

  const promise = call<QueueSnapshot>("subscribe_queue_events", {
    onEvent: queueChannel,
  })
    .then((snapshot) => {
      queueSubscribed = true;
      queueSubscribePromise = null;
      return snapshot;
    })
    .catch((err) => {
      queueChannel = null;
      queueSubscribePromise = null;
      throw err;
    });

  queueSubscribePromise = promise;
  return promise;
}

export function addTranscriptEventListener(listener: TranscriptListener): () => void {
  transcriptListeners.add(listener);
  return () => {
    transcriptListeners.delete(listener);
  };
}

export async function ensureTranscriptEventSubscription(): Promise<TranscriptQueueSnapshot> {
  if (transcriptSubscribed) {
    return getTranscriptQueueSnapshot();
  }
  if (transcriptSubscribePromise) {
    return transcriptSubscribePromise;
  }

  transcriptChannel = activeTransport.createChannel<TranscriptEvent>((event) => {
    for (const listener of transcriptListeners) {
      listener(event);
    }
  });

  const promise = call<TranscriptQueueSnapshot>("subscribe_transcript_events", {
    onEvent: transcriptChannel,
  })
    .then((snapshot) => {
      transcriptSubscribed = true;
      transcriptSubscribePromise = null;
      return snapshot;
    })
    .catch((err) => {
      transcriptChannel = null;
      transcriptSubscribePromise = null;
      throw err;
    });

  transcriptSubscribePromise = promise;
  return promise;
}

export function resetSubscriptions(): void {
  if (queueChannel) {
    queueChannel.onmessage = null;
  }
  if (transcriptChannel) {
    transcriptChannel.onmessage = null;
  }
  queueChannel = null;
  queueSubscribed = false;
  queueSubscribePromise = null;
  queueListeners.clear();

  transcriptChannel = null;
  transcriptSubscribed = false;
  transcriptSubscribePromise = null;
  transcriptListeners.clear();
}

export function studioMediaExists(path: string): Promise<boolean> {
  return call<boolean>("studio_media_exists", { path });
}

export function probeMediaFile(path: string): Promise<MediaProbeInfo> {
  return call("probe_media_file", { path });
}

export function listStudioEncoders(): Promise<HardwareEncoderInfo[]> {
  return call("list_studio_encoders");
}

export function runStudioChapterSplit(
  request: ChapterSplitRequest,
  onEvent: (event: StudioEvent) => void
): Promise<StudioJobResult> {
  return call("run_studio_chapter_split", { request, onEvent: activeTransport.createChannel(onEvent) });
}

export function runStudioCompress(
  request: CompressTargetRequest,
  onEvent: (event: StudioEvent) => void
): Promise<StudioJobResult> {
  return call("run_studio_compress", { request, onEvent: activeTransport.createChannel(onEvent) });
}

export function runStudioTrimClip(
  request: TrimClipRequest,
  onEvent: (event: StudioEvent) => void
): Promise<StudioJobResult> {
  return call("run_studio_trim_clip", { request, onEvent: activeTransport.createChannel(onEvent) });
}

export function runStudioAudioExtract(
  request: AudioExtractRequest,
  onEvent: (event: StudioEvent) => void
): Promise<StudioJobResult> {
  return call("run_studio_audio_extract", { request, onEvent: activeTransport.createChannel(onEvent) });
}

export function runStudioCreateSubtitles(
  request: SubtitleCreateRequest,
  onEvent: (event: StudioEvent) => void
): Promise<StudioJobResult> {
  return call("run_studio_create_subtitles", { request, onEvent: activeTransport.createChannel(onEvent) });
}

export function runStudioSubtitles(
  request: SubtitleApplyRequest,
  onEvent: (event: StudioEvent) => void
): Promise<StudioJobResult> {
  return call("run_studio_subtitles", { request, onEvent: activeTransport.createChannel(onEvent) });
}

export function runStudioConcat(
  request: ConcatClipsRequest,
  onEvent: (event: StudioEvent) => void
): Promise<StudioJobResult> {
  return call("run_studio_concat", { request, onEvent: activeTransport.createChannel(onEvent) });
}

export function cancelStudioJob(jobId: string): Promise<boolean> {
  return call("cancel_studio_job", { jobId });
}

export function subscribeWatchEvents(onEvent: (snapshot: WatchSnapshot) => void): Promise<WatchSnapshot> {
  return call("subscribe_watch_events", { onEvent: activeTransport.createChannel(onEvent) });
}

export function getWatchSnapshot(): Promise<WatchSnapshot> {
  return call("get_watch_snapshot");
}

export function addWatch(request: WatchAddRequest): Promise<Watch> {
  return call("add_watch", { request });
}

export function updateWatch(id: string, config: WatchConfig, enabled: boolean): Promise<void> {
  return call("update_watch", { id, config, enabled });
}

export function removeWatch(id: string): Promise<boolean> {
  return call("remove_watch", { id });
}

/** Checks one watch, or every active one. */
export function checkWatches(id: string | null = null): Promise<WatchCheckSummary> {
  return call("check_watches", { id });
}

export function handleWatchVideos(videos: WatchVideoRef[], action: WatchVideoAction): Promise<WatchVideoResult> {
  return call("handle_watch_videos", { videos, action });
}
