// 100% type-compatible mirror of Rust Tauri v2 backend models (`src-tauri/src/`).

export const DEFAULT_OUTPUT_TEMPLATE = "%(title)s [%(id)s].%(ext)s";
export const OUTPUT_TEMPLATE_PRESETS = [
  DEFAULT_OUTPUT_TEMPLATE,
  "%(title)s.%(ext)s",
  "%(uploader)s/%(title)s [%(id)s].%(ext)s",
] as const;

export const SPONSORBLOCK_MODES = ["off", "mark", "remove"] as const;
export type SponsorBlockMode = (typeof SPONSORBLOCK_MODES)[number];
export const SPONSORBLOCK_CATEGORIES = [
  "sponsor", "intro", "outro", "selfpromo", "interaction",
] as const;

export const SUBTITLE_FORMATS = ["srt", "vtt", "ass", "lrc"] as const;
export const SUBTITLE_EMBED_SUPPORTED = ["mp4", "mkv", "webm"] as const;
export const AUDIO_FORMATS = ["mp3", "aac", "flac", "wav", "opus", "m4a"] as const;
export const VIDEO_FORMATS = ["mp4", "webm", "mkv"] as const;
export const AUDIO_QUALITIES = ["best", "320", "256", "192", "128", "96"] as const;
export const VIDEO_QUALITIES = [
  "Best Quality",
  "2160p",
  "1440p",
  "1080p",
  "720p",
  "480p",
  "360p",
  "Audio Only",
] as const;

export const SUPPORTED_BROWSERS = [
  "brave",
  "chrome",
  "firefox",
  "edge",
  "opera",
  "chromium",
  "vivaldi",
  "safari",
] as const;

export const THUMBNAIL_EMBED_SUPPORTED = [
  "mp4",
  "mkv",
  "m4a",
  "mp3",
  "ogg",
  "opus",
  "flac",
] as const;

export const TRANSCRIPT_OUTPUT_FORMATS = ["both", "txt", "md"] as const;

export const ALL_TOOLS = ["yt-dlp", "ffmpeg", "ffprobe", "ffplay", "deno"] as const;

export const CATPPUCCIN_ACCENT_PRESETS = [
  { name: "Blue", hex: "#89b4fa" },
  { name: "Mauve", hex: "#cba6f7" },
  { name: "Sapphire", hex: "#74c7ec" },
  { name: "Teal", hex: "#94e2d5" },
  { name: "Green", hex: "#a6e3a1" },
  { name: "Peach", hex: "#fab387" },
  { name: "Pink", hex: "#f5c2e7" },
  { name: "Red", hex: "#f38ba8" },
  { name: "Lavender", hex: "#b4befe" },
] as const;

export interface AppInfo {
  name: string;
  version: string;
  app_id: string;
  platform: string;
}

export type AppErrorCode =
  | "COOKIE_DB_LOCKED"
  | "CANCELLED"
  | "SPEECH_NOT_INSTALLED"
  | "TOOL_MISSING"
  | "CHECKSUM_MISMATCH"
  | "VALIDATION_ERROR"
  | "NETWORK_ERROR"
  | "PROCESS_ERROR"
  | "ARCHIVE_ERROR"
  | "IO_ERROR"
  | "DB_ERROR"
  | "SERIALIZATION_ERROR"
  | "INTERNAL_ERROR"
  | "UNKNOWN";

export interface SerializedAppError {
  code: AppErrorCode | string;
  message: string;
  details?: Record<string, unknown>;
}

export type ToolKind = (typeof ALL_TOOLS)[number];
export type ToolSource = "custom" | "app_local" | "managed" | "system_path";

export interface ToolStatus {
  tool: ToolKind;
  available: boolean;
  path: string | null;
  source: ToolSource | null;
  version: string | null;
  error: string | null;
}

export interface ToolsStatusReport {
  managed_bin_dir: string;
  all_available: boolean;
  tools: ToolStatus[];
}

export interface AppUpdateCheckResult {
  current_version: string;
  latest_version: string;
  latest_tag: string;
  update_available: boolean;
  release_url: string;
  installer_name?: string | null;
  installer_url?: string | null;
  checksum_url?: string | null;
  installer_sha256?: string | null;
  published_at?: string | null;
}

export interface AppUpdateDownloadResult {
  version: string;
  latest_tag: string;
  installer_name: string;
  path: string;
  sha256: string;
  size_bytes: number;
}

export type AppUpdateDownloadEvent =
  | { event: "started"; version: string; installer_name: string; total_bytes: number | null }
  | { event: "progress"; downloaded_bytes: number; total_bytes: number | null; percent: number }
  | { event: "verifying" }
  | { event: "verified"; result: AppUpdateDownloadResult }
  | { event: "cancelled" }
  | { event: "error"; code: string; message: string };

export type ClipboardEvent =
  | { event: "status_changed"; enabled: boolean }
  | { event: "media_url_detected"; url: string; host: string };

export interface TranscriptMergeExportRequest {
  root_dir: string;
  output_path: string;
  channel_slug?: string | null;
  file_paths?: string[] | null;
  strip_timestamps?: boolean;
}

export interface TranscriptMergeExportResult {
  path: string;
  video_count: number;
  total_words: number;
  estimated_tokens: number;
  skipped_duplicates: number;
}

export interface ToolInstallResult {
  tool: ToolKind;
  path: string;
  version: string | null;
  release_tag: string | null;
  sha256: string;
  installed_binaries: string[];
}

export type ThemeMode = "dark" | "light";
export type AppLanguage = "en" | "tr";
export type TranscriptOutputFormat = (typeof TRANSCRIPT_OUTPUT_FORMATS)[number];

export interface AdvancedDownloadOptions {
  output_template: string;
  rate_limit?: string | null;
  proxy_url?: string | null;
  embed_chapters: boolean;
  sponsorblock_mode: SponsorBlockMode;
  sponsorblock_categories: string[];
}

export interface DownloadPreset extends Omit<AdvancedDownloadOptions, "proxy_url"> {
  id: string;
  name: string;
  quality: string;
  format: string;
  audio_quality: string;
  subtitles: boolean;
  subtitle_include_auto: boolean;
  subtitle_embed: boolean;
  subtitle_format?: string | null;
  subtitle_only: boolean;
  subtitle_langs: string[];
  embed_thumbnail: boolean;
  embed_metadata: boolean;
  write_description: boolean;
  output_dir?: string | null;
  use_download_archive: boolean;
}

export interface DownloadArchiveStatus {
  path: string;
  exists: boolean;
  entry_count: number;
  file_size_bytes: number;
}

export const MAX_ROUTING_RULES = 50;

export interface AutoRoutingRule {
  id: string;
  name: string;
  enabled: boolean;
  host_pattern?: string | null;
  channel_contains?: string | null;
  min_duration_secs?: number | null;
  max_duration_secs?: number | null;
  preset_id?: string | null;
  output_dir?: string | null;
}

export type SettingsImportMode = "merge" | "replace";

export interface SettingsBundleSummary {
  path: string;
  preset_count: number;
  recipe_count: number;
  routing_rule_count: number;
  watch_count: number;
}

export interface SettingsBundleImportResult {
  settings: AppSettings;
  mode: SettingsImportMode;
  presets_imported: number;
  recipes_imported: number;
  routing_rules_imported: number;
  watches_imported: number;
  watches_skipped: number;
}

export type SpeechModel = "large" | "small";

export interface SpeechStatus {
  engine_version: string;
  models: { id: SpeechModel; size_bytes: number; installed: boolean }[];
  runtime_missing: string[];
  installing: SpeechModel | null;
}

export interface SpeechProgress {
  file: string;
  received: number;
  total: number;
  verifying: boolean;
}

export interface AppSettings extends AdvancedDownloadOptions {
  output_template_revision: number;
  routing_rules: AutoRoutingRule[];
  llm_prompt_recipes: LlmPromptRecipe[];
  download_presets: DownloadPreset[];
  use_download_archive: boolean;
  download_archive_path?: string | null;
  prevent_sleep_while_active: boolean;
  download_path: string;
  default_quality: string;
  default_format: string;
  default_audio_quality: string;
  subtitle_include_auto: boolean;
  subtitle_embed: boolean;
  subtitle_format?: string | null;
  clipboard_watcher_enabled: boolean;
  embed_subtitles: boolean;
  embed_thumbnail: boolean;
  embed_metadata: boolean;
  write_description: boolean;
  max_history: number;
  theme_accent: string;
  concurrent_fragments: number;
  transcript_output_path: string;
  speech_model: SpeechModel;
  transcript_languages: string;
  transcript_output_format: string;
  transcript_timestamps: boolean;
  transcript_metadata_only: boolean;
  transcript_auto_fallback: boolean;
  transcript_speech_fallback: boolean;
  transcript_manual_only: boolean;
  transcript_keep_cues: boolean;
  transcript_retries: number;
  transcript_retry_delay: number;
  transcript_progress_interval: number;
  transcript_delay: number;
  theme_mode: ThemeMode;
  language: AppLanguage;
  max_concurrent_downloads: number;
  minimize_to_tray: boolean;
  notify_on_complete: boolean;
  check_ytdlp_updates: boolean;
  check_app_updates: boolean;
  auto_retry_downloads: boolean;
  watch_interval_hours: number;
  min_free_space_gb: number;
  cookie_source: CookieSource;
  custom_tool_paths: Partial<Record<ToolKind, string>>;
}

export type HistoryEntryId = string;

export interface HistoryEntry {
  id: HistoryEntryId;
  title: string;
  url: string;
  ext: string;
  size_mb: number;
  output_dir: string;
  file_path: string | null;
  created_at: string;
}

export type CookieSource =
  | { kind: "none" }
  | { kind: "browser"; browser: string; profile?: string | null }
  | { kind: "file"; path: string };

export interface BrowserProfileStatus {
  browser: string;
  detected: boolean;
  profile_path?: string | null;
  profiles: string[];
}

export interface FormatOption {
  language?: string | null;
  audio_channels?: number | null;
  dynamic_range?: string | null;
  format_id: string;
  ext: string;
  format_note?: string | null;
  resolution?: string | null;
  width?: number | null;
  height?: number | null;
  fps?: number | null;
  vcodec?: string | null;
  acodec?: string | null;
  protocol?: string | null;
  url?: string | null;
  filesize?: number | null;
  filesize_approx?: number | null;
  tbr?: number | null;
  abr?: number | null;
  vbr?: number | null;
}

export interface PlaylistEntry {
  index: number;
  id: string;
  title: string;
  url: string;
  duration?: number | null;
  uploader?: string | null;
  thumbnail?: string | null;
  upload_date?: string | null;
}

export interface SubtitleTrackInfo {
  lang: string;
  name?: string | null;
  is_auto: boolean;
  formats: string[];
}

export interface VideoInfo {
  chapters?: ChapterInfo[];
  id: string;
  title: string;
  webpage_url: string;
  uploader?: string | null;
  channel?: string | null;
  duration?: number | null;
  view_count?: number | null;
  upload_date?: string | null;
  description?: string | null;
  thumbnail?: string | null;
  ext?: string | null;
  stream_url?: string | null;
  filesize?: number | null;
  filesize_approx?: number | null;
  available_subtitles: SubtitleTrackInfo[];
  is_playlist: boolean;
  playlist_count?: number | null;
  formats: FormatOption[];
  entries: PlaylistEntry[];
}

export interface SearchResult {
  id: string;
  title: string;
  url: string;
  duration?: number | null;
  uploader: string;
  thumbnail?: string | null;
  thumbnails: string[];
  view_count?: number | null;
}

export interface DownloadOptions extends AdvancedDownloadOptions {
  custom_format?: string | null;
  use_download_archive: boolean;
  url: string;
  quality: string;
  format: string;
  output_dir: string;
  subtitles: boolean;
  subtitle_include_auto: boolean;
  subtitle_embed: boolean;
  subtitle_format?: string | null;
  subtitle_only: boolean;
  subtitle_langs: string[];
  audio_quality: string;
  playlist_items?: string | null;
  embed_thumbnail: boolean;
  write_description: boolean;
  concurrent_fragments: number;
  start_time?: string | null;
  end_time?: string | null;
  embed_metadata: boolean;
  cookie_source: CookieSource;
  download_id?: string | null;
}

export type PostProcessStage =
  | "merging"
  | "converting_audio"
  | "embedding_metadata"
  | "embedding_thumbnail"
  | "post_processing"
  | "finished";

export interface DownloadedFileInfo {
  title: string;
  url: string;
  ext: string;
  size_mb: number;
  output_dir: string;
  file_path?: string | null;
}

export interface DownloadResult {
  failed_count?: number;
  existing_file_count?: number;
  skipped_archive_count: number;
  download_id: string;
  items: DownloadedFileInfo[];
  history_entries: HistoryEntry[];
}

export type DownloadProgressEvent =
  | {
      event: "started";
      download_id: string;
      url: string;
    }
  | {
      event: "progress";
      download_id: string;
      percent: number;
      downloaded_bytes: number;
      total_bytes?: number | null;
      speed_bytes_per_sec?: number | null;
      speed_text: string;
      eta_seconds?: number | null;
      eta_text: string;
      fragment_index?: number | null;
      fragment_count?: number | null;
      filename?: string | null;
    }
  | {
      event: "post_process";
      download_id: string;
      stage: PostProcessStage;
      postprocessor?: string | null;
      message: string;
    }
  | {
      event: "log";
      download_id: string;
      stream: string;
      line: string;
    }
  | {
      event: "completed";
      download_id: string;
      result: DownloadResult;
    }
  | {
      event: "cancelled";
      download_id: string;
    }
  | {
      event: "error";
      download_id: string;
      code: string;
      message: string;
    };

export type QueueItemStatus = "queued" | "downloading" | "done" | "error" | "cancelled";

export interface QueueItem {
  id: string;
  url: string;
  title: string;
  options: DownloadOptions;
  status: QueueItemStatus;
  progress_pct: number;
  failed_count?: number;
  existing_file_count?: number;
  /** Automatic retries used so far. */
  retry_count?: number;
  /** Unix milliseconds of the next automatic attempt. */
  retry_at?: number | null;
  error_msg?: string | null;
  sort_order: number;
  created_at: string;
  updated_at: string;
}

export interface QueueAddRequest {
  url: string;
  title?: string | null;
  options?: DownloadOptions | null;
}

export interface QueueSummary {
  running: boolean;
  max_concurrent: number;
  total: number;
  queued: number;
  downloading: number;
  done: number;
  error: number;
  cancelled: number;
  overall_progress_pct: number;
}

export interface ScheduleStatus {
  active: boolean;
  schedule_id?: string | null;
  target_iso?: string | null;
  display_local?: string | null;
  raw_input?: string | null;
  remaining_seconds?: number | null;
}

export type PostQueueAction = "none" | "open_folder" | "quit_app" | "sleep_system";

export interface PostQueueCountdownStatus {
  waiting: boolean;
  active: boolean;
  action: PostQueueAction;
  remaining_seconds: number;
  total_seconds: number;
}

export interface QueueSnapshot {
  waiting_for_space: string[];
  post_queue_action: PostQueueAction;
  post_queue_countdown: PostQueueCountdownStatus;
  summary: QueueSummary;
  items: QueueItem[];
  schedule: ScheduleStatus;
}

export interface QueueExportResult {
  path: string;
  exported_count: number;
}

export interface BatchImportResponse {
  added_items: QueueItem[];
  duplicate_count: number;
  skipped_count: number;
  source_files: string[];
}

export type QueueEvent =
  | ({ event: "snapshot" } & QueueSnapshot)
  | { event: "waiting_for_space"; item_ids: string[] }
  | { event: "post_queue_action_updated"; action: PostQueueAction }
  | { event: "post_queue_countdown"; countdown: PostQueueCountdownStatus }
  | {
      event: "queue_started";
      max_concurrent: number;
      queued_count: number;
    }
  | {
      event: "queue_stopped";
      requeued_count: number;
    }
  | {
      event: "queue_completed";
      completed_count: number;
      failed_count: number;
      cancelled_count: number;
    }
  | {
      event: "item_added";
      item: QueueItem;
    }
  | {
      event: "item_removed";
      item_id: string;
    }
  | {
      event: "queue_reordered";
      ordered_ids: string[];
    }
  | {
      event: "queue_cleared";
      removed_count: number;
    }
  | {
      event: "item_status_changed";
      item_id: string;
      status: QueueItemStatus;
      progress_pct: number;
      failed_count?: number;
      existing_file_count?: number;
      title?: string | null;
      error_code?: string | null;
      error_msg?: string | null;
      overall_progress_pct: number;
    }
  | {
      event: "item_retry_scheduled";
      item_id: string;
      retry_count: number;
      retry_at: number;
      error_msg: string;
      overall_progress_pct: number;
    }
  | {
      event: "item_progress";
      item_id: string;
      percent: number;
      overall_progress_pct: number;
      downloaded_bytes: number;
      total_bytes?: number | null;
      speed_bytes_per_sec?: number | null;
      speed_text: string;
      eta_seconds?: number | null;
      eta_text: string;
      fragment_index?: number | null;
      fragment_count?: number | null;
      filename?: string | null;
    }
  | {
      event: "item_post_process";
      item_id: string;
      stage: PostProcessStage;
      postprocessor?: string | null;
      message: string;
    }
  | {
      event: "item_log";
      item_id: string;
      stream: string;
      line: string;
    }
  | {
      event: "schedule_updated";
      schedule: ScheduleStatus;
    }
  | {
      event: "schedule_triggered";
      schedule_id: string;
    };

export type WatchTab = "videos" | "shorts" | "streams";
export type WatchTarget = "video" | "transcript" | "both";
export type WatchAction = "notify" | "queue" | "download";

export interface WatchConfig {
  target: WatchTarget;
  action: WatchAction;
  options: DownloadOptions;
  transcript: TranscriptRequest;
}

/** A followed channel or playlist. */
export interface Watch {
  id: string;
  url: string;
  title: string;
  config: WatchConfig;
  enabled: boolean;
  created_at: string;
  /** Unix milliseconds. */
  last_checked_at?: number | null;
  last_error?: string | null;
  new_count: number;
}

export interface WatchVideo {
  watch_id: string;
  video_id: string;
  title: string;
  url: string;
  duration?: number | null;
  /** Unix milliseconds. */
  first_seen_at: number;
  wants_video: boolean;
  wants_transcript: boolean;
}

export interface WatchSnapshot {
  watches: Watch[];
  /** Newest first, limited to the first 500. */
  videos: WatchVideo[];
  checking_id?: string | null;
}

export interface WatchAddRequest {
  url: string;
  tab: WatchTab | null;
  config: WatchConfig;
}

export interface WatchCheckSummary {
  checked: number;
  new_count: number;
  failed: number;
}

export interface WatchVideoRef {
  watch_id: string;
  video_id: string;
}

export type WatchVideoAction = "download" | "transcript" | "dismiss";

export interface WatchVideoResult {
  added: number;
  /** The queue holds items that the user has not started, so it was left alone. */
  waiting: boolean;
}

export type PreviewStreamKind = "progressive" | "hls" | "audio_only";

export interface SelectedStream {
  url: string;
  kind: PreviewStreamKind;
  format_id?: string | null;
  ext?: string | null;
  mime_type?: string | null;
  width?: number | null;
  height?: number | null;
  vcodec?: string | null;
  acodec?: string | null;
  protocol?: string | null;
}

export interface PlayerPreviewResolution {
  title: string;
  webpage_url: string;
  thumbnail?: string | null;
  duration?: number | null;
  html5_compatible: boolean;
  preview_stream?: SelectedStream | null;
  ffplay_stream_url?: string | null;
  ffplay_audio_url?: string | null;
  recommend_ffplay: boolean;
  warning_code?: string | null;
  warning_message?: string | null;
}

export interface FfplayLaunchResult {
  pid?: number | null;
  program: string;
  args: string[];
  target: string;
  audio_target?: string | null;
  split_muxed?: boolean;
  window_title: string;
}

export type SubtitleType = "manual" | "auto" | "speech";
export type VideoAction = "skip" | "repair" | "process";
export type TranscriptQueueStatus = "queued" | "running" | "done" | "error" | "cancelled";

export interface TranscriptRequest {
  url: string;
  output_dir: string;
  languages: string[];
  manual_only: boolean;
  auto_fallback: boolean;
  speech_fallback: boolean;
  keep_cues: boolean;
  dry_run: boolean;
  force: boolean;
  delay: number;
  max_videos?: number | null;
  start_index?: number | null;
  end_index?: number | null;
  retries: number;
  retry_delay: number;
  output_format: TranscriptOutputFormat;
  timestamps: boolean;
  metadata_only: boolean;
  progress_interval: number;
  cookie_source: CookieSource;
  job_id?: string | null;
}

export interface MetadataVideoRow {
  index: number;
  id: string;
  title: string;
  url: string;
  upload_date: string;
}

export interface TranscriptProcessedItem {
  index: number;
  id: string;
  title: string;
  url: string;
  upload_date: string;
  basename: string;
  subtitle_lang: string;
  subtitle_type: SubtitleType;
  txt_file?: string | null;
  md_file?: string | null;
  partial_repaired?: boolean;
}

export interface TranscriptSkippedItem {
  index: number;
  id: string;
  title: string;
  url: string;
  reason: string;
  error?: string | null;
  basename?: string | null;
  txt_file?: string | null;
  md_file?: string | null;
}

export interface TranscriptPlannedItem {
  index: number;
  id: string;
  title: string;
  url: string;
  action: VideoAction;
  reason?: string | null;
  basename: string;
  forced?: boolean | null;
}

export interface TranscriptProgress {
  index: number;
  total: number;
  global_index: number;
  video_id: string;
  title: string;
  action: string;
  message: string;
}

export interface TranscriptReport {
  channel_url: string;
  channel_name: string;
  total_channel_videos: number;
  total_videos: number;
  start_index: number | null;
  end_index: number | null;
  max_videos: number | null;
  languages: string[];
  manual_only: boolean;
  auto_fallback: boolean;
  keep_cues: boolean;
  dry_run: boolean;
  forced: boolean;
  retries: number;
  output_format: TranscriptOutputFormat;
  timestamps: boolean;
  metadata_only: boolean;
  progress_interval: number;
  output_path: string;
  run_videos?: number | null;
  run_started_at?: string | null;
  run_finished_at?: string | null;
  processed_count?: number | null;
  skipped_count?: number | null;
  existing_count?: number | null;
  partial_repaired_count?: number | null;
  error_count?: number | null;
  other_skipped_count?: number | null;
  report_path?: string | null;
  last_run_report_path?: string | null;
  cumulative_report_path?: string | null;
  progress_path?: string | null;
  index_path?: string | null;
  chunk_report_path?: string | null;
  processed?: TranscriptProcessedItem[] | null;
  skipped?: TranscriptSkippedItem[] | null;
  would_process_count?: number | null;
  would_skip_existing_count?: number | null;
  would_repair_partial_count?: number | null;
  would_write_files?: boolean | null;
  planned?: TranscriptPlannedItem[] | null;
  selected_count?: number | null;
  generated_at?: string | null;
  videos_json_path?: string | null;
  videos_csv_path?: string | null;
  videos?: MetadataVideoRow[] | null;
  would_write_metadata_files?: boolean | null;
}

export interface TranscriptJobRecord {
  id: string;
  channel_name: string;
  url: string;
  output_dir: string;
  output_format: string;
  processed_count: number;
  skipped_count: number;
  status: string;
  report_path: string | null;
  index_path: string | null;
  videos_json_path: string | null;
  videos_csv_path: string | null;
  created_at: string;
  finished_at: string | null;
}

export interface TranscriptQueueItem {
  id: string;
  url: string;
  request: TranscriptRequest;
  status: TranscriptQueueStatus;
  error_msg?: string | null;
  sort_order: number;
  created_at: string;
  updated_at: string;
}

export interface TranscriptQueueAddRequest {
  url: string;
  request?: TranscriptRequest | null;
}

export interface TranscriptQueueSummary {
  running: boolean;
  active_item_id?: string | null;
  total: number;
  queued: number;
  running_count: number;
  done: number;
  error: number;
  cancelled: number;
}

export interface TranscriptQueueSnapshot {
  summary: TranscriptQueueSummary;
  items: TranscriptQueueItem[];
  recent_jobs: TranscriptJobRecord[];
}

export type TranscriptEvent =
  | {
      event: "snapshot";
      summary: TranscriptQueueSummary;
      items: TranscriptQueueItem[];
      recent_jobs: TranscriptJobRecord[];
    }
  | {
      event: "queue_started";
      queued_count: number;
    }
  | {
      event: "queue_stopped";
      requeued_count: number;
    }
  | {
      event: "queue_completed";
      completed_count: number;
      failed_count: number;
      cancelled_count: number;
    }
  | {
      event: "item_added";
      item: TranscriptQueueItem;
    }
  | {
      event: "item_removed";
      item_id: string;
    }
  | {
      event: "queue_reordered";
      ordered_ids: string[];
    }
  | {
      event: "queue_cleared";
      removed_count: number;
    }
  | {
      event: "item_status_changed";
      item_id: string;
      status: TranscriptQueueStatus;
      error_code?: string | null;
      error_msg?: string | null;
    }
  | {
      event: "item_progress";
      item_id?: string | null;
      progress: TranscriptProgress;
    }
  | {
      event: "item_log";
      item_id?: string | null;
      line: string;
    }
  | {
      event: "item_completed";
      item_id?: string | null;
      report: TranscriptReport;
      job?: TranscriptJobRecord | null;
    }
  | {
      event: "item_failed";
      item_id?: string | null;
      error_code: string;
      error_msg: string;
    }
  | {
      event: "item_cancelled";
      item_id?: string | null;
    };

export interface TranscriptPreviewFile {
  path: string;
  relative_path: string;
  file_name: string;
  basename: string;
  format: string;
  channel_slug?: string | null;
  index?: number | null;
  video_id?: string | null;
  title: string;
  url?: string | null;
  upload_date?: string | null;
  timestamps: boolean;
  size_bytes: number;
}

export interface TranscriptSearchMatch {
  line_number: number;
  column_start: number;
  column_end: number;
  line_text: string;
  snippet: string;
}

export interface TranscriptPreviewResult {
  file: TranscriptPreviewFile;
  content: string;
  body: string;
  frontmatter: Record<string, string>;
  line_count: number;
  word_count: number;
  truncated: boolean;
  query?: string | null;
  matches: TranscriptSearchMatch[];
  total_matches: number;
}

export interface TranscriptDirectorySearchHit {
  file: TranscriptPreviewFile;
  match_count: number;
  matches: TranscriptSearchMatch[];
}

export interface TranscriptDirectorySearchResult {
  root_dir: string;
  query: string;
  case_sensitive: boolean;
  files_scanned: number;
  total_matches: number;
  hits: TranscriptDirectorySearchHit[];
}

export function normalizeAdvancedOptions(
  source?: Partial<AdvancedDownloadOptions>
): AdvancedDownloadOptions {
  return {
    output_template: source?.output_template?.trim() || DEFAULT_OUTPUT_TEMPLATE,
    rate_limit: source?.rate_limit?.trim() || null,
    proxy_url: source?.proxy_url?.trim() || null,
    embed_chapters: source?.embed_chapters ?? false,
    sponsorblock_mode: source?.sponsorblock_mode ?? "off",
    sponsorblock_categories: [...(source?.sponsorblock_categories ?? ["sponsor"])],
  };
}

export function createDefaultSettings(): AppSettings {
  return {
    output_template_revision: 1,
    routing_rules: [],
    llm_prompt_recipes: [],
    download_presets: [],
    use_download_archive: false,
    download_archive_path: null,
    prevent_sleep_while_active: true,
    download_path: "",
    default_quality: "Best Quality",
    default_format: "mp4",
    default_audio_quality: "192",
    subtitle_include_auto: true,
    subtitle_embed: false,
    subtitle_format: null,
    clipboard_watcher_enabled: false,
    embed_subtitles: false,
    embed_thumbnail: false,
    ...normalizeAdvancedOptions(),
    embed_metadata: true,
    write_description: false,
    max_history: 50,
    theme_accent: "#89b4fa",
    concurrent_fragments: 4,
    transcript_output_path: "",
    speech_model: "large",
    transcript_languages: "en,en-US,en-GB,en-orig",
    transcript_output_format: "both",
    transcript_timestamps: false,
    transcript_metadata_only: false,
    transcript_auto_fallback: true,
    transcript_speech_fallback: false,
    transcript_manual_only: false,
    transcript_keep_cues: false,
    transcript_retries: 3,
    transcript_retry_delay: 2.0,
    transcript_progress_interval: 10,
    transcript_delay: 0.5,
    theme_mode: "dark",
    language: "en",
    max_concurrent_downloads: 2,
    minimize_to_tray: false,
    notify_on_complete: true,
    check_ytdlp_updates: true,
    check_app_updates: true,
    auto_retry_downloads: true,
    watch_interval_hours: 6,
    min_free_space_gb: 10,
    cookie_source: { kind: "none" },
    custom_tool_paths: {},
  };
}

export function createDefaultDownloadOptions(
  settings?: Partial<AppSettings>,
  cookieSource: CookieSource = { kind: "none" }
): DownloadOptions {
  return {
    url: "",
    custom_format: null,
    use_download_archive: settings?.use_download_archive ?? false,
    quality: settings?.default_quality || "Best Quality",
    format: settings?.default_format || "mp4",
    output_dir: settings?.download_path || "",
    subtitles: settings?.embed_subtitles ?? false,
    subtitle_include_auto: settings?.subtitle_include_auto ?? true,
    subtitle_embed: settings?.subtitle_embed ?? false,
    subtitle_format: settings?.subtitle_format ?? null,
    subtitle_only: false,
    subtitle_langs: ["en", "tr"],
    audio_quality: settings?.default_audio_quality || "192",
    playlist_items: null,
    embed_thumbnail: settings?.embed_thumbnail ?? false,
    write_description: settings?.write_description ?? false,
    concurrent_fragments: settings?.concurrent_fragments ?? 4,
    start_time: null,
    end_time: null,
    ...normalizeAdvancedOptions(settings),
    embed_metadata: settings?.embed_metadata ?? true,
    cookie_source: cookieSource,
    download_id: null,
  };
}

export function createDefaultTranscriptRequest(
  settings?: Partial<AppSettings>,
  cookieSource: CookieSource = { kind: "none" }
): TranscriptRequest {
  const langs = (settings?.transcript_languages || "en,en-US,en-GB,en-orig")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  const rawFmt = (settings?.transcript_output_format || "both").toLowerCase();
  const output_format: TranscriptOutputFormat =
    rawFmt === "txt" || rawFmt === "md" ? rawFmt : "both";

  return {
    url: "",
    output_dir: settings?.transcript_output_path || "",
    languages: langs.length > 0 ? langs : ["en", "en-US", "en-GB", "en-orig"],
    manual_only: settings?.transcript_manual_only ?? false,
    auto_fallback: settings?.transcript_auto_fallback ?? true,
    speech_fallback: settings?.transcript_speech_fallback ?? false,
    keep_cues: settings?.transcript_keep_cues ?? false,
    dry_run: false,
    force: false,
    delay: settings?.transcript_delay ?? 0.5,
    max_videos: null,
    start_index: null,
    end_index: null,
    retries: Math.max(1, settings?.transcript_retries ?? 3),
    retry_delay: settings?.transcript_retry_delay ?? 2.0,
    output_format,
    timestamps: settings?.transcript_timestamps ?? false,
    metadata_only: settings?.transcript_metadata_only ?? false,
    progress_interval: Math.max(1, settings?.transcript_progress_interval ?? 10),
    cookie_source: cookieSource,
    job_id: null,
  };
}

export function parseAppError(err: unknown): SerializedAppError {
  if (err && typeof err === "object") {
    const obj = err as Record<string, unknown>;
    if (typeof obj.code === "string" && typeof obj.message === "string") {
      return {
        code: obj.code,
        message: obj.message,
        details:
          obj.details && typeof obj.details === "object"
            ? (obj.details as Record<string, unknown>)
            : undefined,
      };
    }
    if (err instanceof Error) {
      if (err.message.includes("COOKIE_DB_LOCKED")) {
        return { code: "COOKIE_DB_LOCKED", message: err.message };
      }
      return { code: "UNKNOWN", message: err.message };
    }
  }
  const text = String(err ?? "Unknown error");
  if (text.includes("COOKIE_DB_LOCKED")) {
    return { code: "COOKIE_DB_LOCKED", message: text };
  }
  return { code: "UNKNOWN", message: text };
}

export function isCookieDbLockedError(err: unknown): boolean {
  return parseAppError(err).code === "COOKIE_DB_LOCKED";
}

export function isCancelledError(err: unknown): boolean {
  return parseAppError(err).code === "CANCELLED";
}

export function isToolMissingError(err: unknown): boolean {
  return parseAppError(err).code === "TOOL_MISSING";
}

export const STUDIO_MEDIA_EXTENSIONS = [
  "mp4", "mkv", "webm", "mov", "m4v", "avi", "ts", "m2ts", "flv",
  "mp3", "m4a", "mka", "aac", "flac", "wav", "opus", "ogg", "oga",
] as const;
export const MAX_CUSTOM_PROMPT_RECIPES = 30;

export interface LlmPromptRecipe {
  id: string;
  name: string;
  prompt: string;
  strip_timestamps: boolean;
}

export interface ChapterInfo {
  title: string;
  start_time: number;
  end_time: number;
}

export interface MediaProbeInfo {
  path: string;
  file_name: string;
  extension: string;
  size_bytes: number;
  duration_seconds: number;
  bit_rate?: number;
  has_video: boolean;
  has_audio: boolean;
  video_codec?: string;
  audio_codec?: string;
  width?: number;
  height?: number;
  rotation?: 0 | 90 | 180 | 270;
  video_duration_seconds?: number;
  video_time_base?: string;
  pixel_format?: string;
  audio_time_base?: string;
  audio_sample_rate?: number;
  audio_channels?: number;
  audio_bitrate?: number;
  chapters: ChapterInfo[];
}

export interface HardwareEncoderInfo {
  id: string;
  codec: string;
  label: string;
  is_hardware: boolean;
  two_pass: boolean;
}

export interface ChapterSplitRequest {
  input_path: string;
  output_dir?: string;
  chapter_indices: number[];
  job_id?: string;
}

export interface CompressTargetRequest {
  input_path: string;
  output_dir?: string;
  output_name?: string;
  target_mb: number;
  max_height?: number;
  audio_kbps?: number;
  encoder: string;
  job_id?: string;
}

export type TrimClipMode = "lossless" | "reencode" | "gif" | "webp" | "snapshot";

export interface TrimClipRequest {
  input_path: string;
  output_dir?: string;
  output_name?: string;
  start_seconds: number;
  end_seconds?: number;
  mode: TrimClipMode;
  gif_fps?: number;
  gif_width?: number;
  gif_loop?: number;
  snapshot_format?: string;
  job_id?: string;
}

export type AudioExtractFormat = "mp3" | "opus" | "flac" | "m4a" | "wav";

export interface AudioExtractRequest {
  input_path: string;
  output_dir?: string;
  output_name?: string;
  format: AudioExtractFormat;
  bitrate_kbps?: number;
  normalize_loudness: boolean;
  target_lufs?: number;
  start_seconds?: number;
  end_seconds?: number;
  job_id?: string;
}

export type SubtitleApplyMode = "soft" | "hard";

export interface SubtitleCreateRequest {
  input_path: string;
  language?: string;
  job_id?: string;
}

export interface SubtitleApplyRequest {
  input_path: string;
  subtitle_path: string;
  output_dir?: string;
  output_name?: string;
  mode: SubtitleApplyMode;
  language?: string;
  job_id?: string;
}

export type ConcatMode = "lossless" | "reencode";

export interface ConcatClipsRequest {
  input_paths: string[];
  output_dir?: string;
  output_name?: string;
  mode: ConcatMode;
  job_id?: string;
}

export type StudioJobKind =
  | "chapter_split"
  | "compress_target"
  | "trim_clip"
  | "audio_extract"
  | "subtitle_create"
  | "subtitle_apply"
  | "concat_clips";

export interface StudioOutputFile {
  path: string;
  file_name: string;
  size_bytes: number;
  title?: string;
}

export interface StudioJobResult {
  job_id: string;
  kind: StudioJobKind;
  input_path: string;
  input_size_bytes: number;
  output_dir: string;
  outputs: StudioOutputFile[];
  total_output_bytes: number;
  detected_language?: string;
  encoder_used?: string;
  video_kbps?: number;
  audio_kbps?: number;
}

export interface TargetBitratePlan {
  total_kbps: number;
  video_kbps: number;
  audio_kbps: number;
}

export type StudioEvent =
  | { event: "started"; job_id: string; kind: StudioJobKind; total_count: number }
  | { event: "progress"; job_id: string; percent: number; stage: string; speed_text?: string;
      current_index?: number; total_count?: number; current_label?: string }
  | { event: "completed"; job_id: string; result: StudioJobResult }
  | { event: "cancelled"; job_id: string }
  | { event: "error"; job_id: string; code: string; message: string; hardware_fallback_suggested: boolean };
