import { afterEach, describe, expect, it, vi } from "vitest";
import {
  probeMediaFile,
  studioMediaExists,
  listStudioEncoders,
  runStudioChapterSplit,
  runStudioCompress,
  runStudioTrimClip,
  runStudioAudioExtract,
  runStudioSubtitles,
  runStudioConcat,
  cancelStudioJob,
  subscribeClipboardEvents,
  exportMergedTranscripts,
  downloadAppUpdate,
  cancelAppUpdateDownload,
  launchVerifiedAppUpdate,
  addQueueEventListener,
  addTranscriptEventListener,
  cancelDownload,
  getDownloadArchiveStatus,
  clearDownloadArchive,
  setPostQueueAction,
  cancelPostQueueAction,
  createDefaultSettings,
  cancelQueueItem,
  cancelTranscriptRun,
  checkAppUpdate,
  clearQueue,
  exportQueueBatchFile,
  createDefaultDownloadOptions,
  createDefaultTranscriptRequest,
  downloadMedia,
  ensureQueueEventSubscription,
  ensureTranscriptEventSubscription,
  getInfo,
  isCancelledError,
  isCookieDbLockedError,
  isToolMissingError,
  launchFfplay,
  exportSettingsBundle,
  importSettingsBundle,
  listTranscriptFiles,
  parseAppError,
  readTranscriptPreview,
  reorderQueue,
  resetApiTransport,
  runTranscript,
  scheduleQueue,
  searchTranscripts,
  setApiTransport,
  type EventChannelLike,
  type QueueEvent,
  type QueueSnapshot,
  type TranscriptEvent,
  type TranscriptQueueSnapshot,
} from "./index";

describe("typed IPC client & single app-wide Channel subscription manager", () => {
  afterEach(() => {
    resetApiTransport();
  });

  it("forwards portable backup paths, import modes and precise seek offsets", async () => {
    const invoke = vi.fn().mockResolvedValue({});
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const path = "C:/backup.json";
    await exportSettingsBundle(path);
    await importSettingsBundle(path, "merge");
    await importSettingsBundle(path, "replace");
    await launchFfplay({ target: "C:/clip.mp4", startSeconds: 12.5 });
    expect(invoke.mock.calls).toEqual([
      ["export_settings_bundle", { path }],
      ["import_settings_bundle", { path, mode: "merge" }],
      ["import_settings_bundle", { path, mode: "replace" }],
      ["launch_ffplay", expect.objectContaining({ startSeconds: 12.5 })],
    ]);
  });

  it("maps all Studio commands, request keys and independent job channels", async () => {
    const invoke = vi.fn().mockResolvedValueOnce({ path: "a.mp4" }).mockResolvedValueOnce(true).mockResolvedValueOnce([])
      .mockResolvedValueOnce({ job_id: "a" }).mockResolvedValueOnce({ job_id: "b" }).mockResolvedValueOnce(true);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const split = { input_path: "a.mp4", chapter_indices: [1, 2], output_dir: "out", job_id: "a" };
    const compress = { input_path: "a.mp4", target_mb: 25, encoder: "software", job_id: "b", max_height: 720 };
    const first = vi.fn(), second = vi.fn();
    expect(await probeMediaFile("a.mp4")).toEqual({ path: "a.mp4" });
    expect(await studioMediaExists("a.mp4")).toBe(true);
    expect(await listStudioEncoders()).toEqual([]);
    expect(await runStudioChapterSplit(split, first)).toEqual({ job_id: "a" });
    expect(await runStudioCompress(compress, second)).toEqual({ job_id: "b" });
    expect(await cancelStudioJob("b")).toBe(true);
    expect(invoke.mock.calls).toEqual([
      ["probe_media_file", { path: "a.mp4" }],
      ["studio_media_exists", { path: "a.mp4" }],
      ["list_studio_encoders", undefined],
      ["run_studio_chapter_split", { request: split, onEvent: { onmessage: first } }],
      ["run_studio_compress", { request: compress, onEvent: { onmessage: second } }],
      ["cancel_studio_job", { jobId: "b" }],
    ]);
    invoke.mock.calls[3][1].onEvent.onmessage({ event: "cancelled", job_id: "a" });
    invoke.mock.calls[4][1].onEvent.onmessage({ event: "progress", job_id: "b", percent: 40, stage: "compress_hw" });
    expect(first).toHaveBeenCalledWith({ event: "cancelled", job_id: "a" });
    expect(second).toHaveBeenCalledWith(expect.objectContaining({ percent: 40 }));
  });

  it("routes Studio editing requests and progress through separate channels", async () => {
    const invoke = vi.fn().mockResolvedValue({ outputs: [] });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const trim = { input_path: "a.mp4", start_seconds: 1, mode: "snapshot", snapshot_format: "jpg" } as const;
    const audio = { input_path: "a.mp4", format: "opus", normalize_loudness: true, target_lufs: -16 } as const;
    const subs = { input_path: "a.mp4", subtitle_path: "tr.ass", mode: "soft", language: "tur" } as const;
    const concat = { input_paths: ["a.mp4", "b.mp4"], mode: "reencode" as const, job_id: "join" };
    const handlers = [vi.fn(), vi.fn(), vi.fn(), vi.fn()];
    const results = await Promise.all([
      runStudioTrimClip(trim, handlers[0]),
      runStudioAudioExtract(audio, handlers[1]),
      runStudioSubtitles(subs, handlers[2]),
      runStudioConcat(concat, handlers[3]),
    ]);
    expect(results).toEqual(Array(4).fill({ outputs: [] }));
    expect(invoke.mock.calls).toEqual([
      ["run_studio_trim_clip", { request: trim, onEvent: { onmessage: handlers[0] } }],
      ["run_studio_audio_extract", { request: audio, onEvent: { onmessage: handlers[1] } }],
      ["run_studio_subtitles", { request: subs, onEvent: { onmessage: handlers[2] } }],
      ["run_studio_concat", { request: concat, onEvent: { onmessage: handlers[3] } }],
    ]);
    invoke.mock.calls.forEach(([, args], index) => {
      const event = { event: "cancelled", job_id: String(index) };
      args.onEvent.onmessage(event);
      expect(handlers[index]).toHaveBeenCalledWith(event);
    });
  });

  it("keeps clipboard opt-in and sends no installer path or digest over launch IPC", async () => {
    const settings = createDefaultSettings();
    expect(settings).toMatchObject({ clipboard_watcher_enabled: false, subtitle_include_auto: true, subtitle_embed: false });
    const prefs = { subtitle_format: "vtt", subtitle_embed: true, subtitle_include_auto: false };
    expect(createDefaultDownloadOptions(prefs)).toMatchObject({ ...prefs, subtitle_only: false });
    const invoke = vi.fn();
    const listener = vi.fn();
    const request = { root_dir: "archive", output_path: "merged.md", strip_timestamps: true };
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    await subscribeClipboardEvents(listener);
    await exportMergedTranscripts(request);
    await downloadAppUpdate(listener);
    await cancelAppUpdateDownload();
    await launchVerifiedAppUpdate();
    expect(invoke.mock.calls).toEqual([
      ["subscribe_clipboard_events", { onEvent: { onmessage: listener } }],
      ["export_merged_transcripts", { request }],
      ["download_app_update", { onEvent: { onmessage: listener } }],
      ["cancel_app_update_download", undefined],
      ["launch_verified_app_update", undefined],
    ]);
  });

  it("uses safe defaults and maps archive and post-queue commands", async () => {
    const settings = createDefaultSettings();
    expect(settings).toMatchObject({
      download_presets: [], prevent_sleep_while_active: true,
      use_download_archive: false, download_archive_path: null,
    });
    settings.use_download_archive = true;
    expect(createDefaultDownloadOptions(settings)).toMatchObject({
      use_download_archive: true, custom_format: null,
    });
    const invoke = vi.fn();
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    await getDownloadArchiveStatus();
    await clearDownloadArchive();
    await setPostQueueAction("sleep_system");
    await cancelPostQueueAction();
    expect(invoke.mock.calls).toEqual([
      ["get_download_archive_status", undefined],
      ["clear_download_archive", undefined],
      ["set_post_queue_action", { action: "sleep_system" }],
      ["cancel_post_queue_action", undefined],
    ]);
  });

  it("exports pending URLs by default and checks app updates without version input", async () => {
    const invoke = vi.fn();
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    await exportQueueBatchFile("pending.txt");
    await exportQueueBatchFile("all.txt", true);
    await checkAppUpdate();
    expect(invoke.mock.calls).toEqual([
      ["export_queue_batch_file", { path: "pending.txt", includeCompleted: false }],
      ["export_queue_batch_file", { path: "all.txt", includeCompleted: true }],
      ["check_app_update", undefined],
    ]);
  });

  it("maps all command arguments to exact Tauri v2 camelCase IPC keys", async () => {
    const calls: { cmd: string; args?: Record<string, unknown> }[] = [];

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        calls.push({ cmd, args });
        return {} as T;
      },
      createChannel<T>(onMessage: (event: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    await getInfo("https://example.com/v1", { kind: "browser", browser: "chrome", profile: "Default" });
    await cancelDownload("dl-42");
    await cancelQueueItem("q-1");
    await clearQueue(true);
    await reorderQueue(["a", "b"]);
    await scheduleQueue("23:30");
    await launchFfplay({
      target: "https://cdn.example/video.mp4",
      windowTitle: "Demo",
      cookieSource: { kind: "none" },
      isDirectStream: true,
      audioUrl: "https://cdn.example/audio.m4a",
    });
    await cancelTranscriptRun("tr-9");
    await listTranscriptFiles("C:/Transcripts");
    await readTranscriptPreview({
      filePath: "C:/Transcripts/ch/md/001.md",
      rootDir: "C:/Transcripts",
      query: "rust",
      caseSensitive: true,
      maxBytes: 2048,
    });
    await searchTranscripts({
      rootDir: "C:/Transcripts",
      query: "tauri",
      caseSensitive: false,
      formatFilter: "md",
      maxHits: 10,
    });

    expect(calls[0]).toEqual({
      cmd: "get_info",
      args: {
        url: "https://example.com/v1",
        cookieSource: { kind: "browser", browser: "chrome", profile: "Default" },
      },
    });
    expect(calls[1]).toEqual({ cmd: "cancel_download", args: { downloadId: "dl-42" } });
    expect(calls[2]).toEqual({ cmd: "cancel_queue_item", args: { itemId: "q-1" } });
    expect(calls[3]).toEqual({ cmd: "clear_queue", args: { onlyFinished: true } });
    expect(calls[4]).toEqual({ cmd: "reorder_queue", args: { orderedIds: ["a", "b"] } });
    expect(calls[5]).toEqual({ cmd: "schedule_queue", args: { timeInput: "23:30" } });
    expect(calls[6]).toEqual({
      cmd: "launch_ffplay",
      args: {
        target: "https://cdn.example/video.mp4",
        windowTitle: "Demo",
        cookieSource: { kind: "none" },
        isDirectStream: true,
        audioUrl: "https://cdn.example/audio.m4a",
        startSeconds: null,
      },
    });
    expect(calls[7]).toEqual({ cmd: "cancel_transcript_run", args: { jobId: "tr-9" } });
    expect(calls[8]).toEqual({
      cmd: "list_transcript_files",
      args: { rootDir: "C:/Transcripts" },
    });
    expect(calls[9]).toEqual({
      cmd: "read_transcript_preview",
      args: {
        filePath: "C:/Transcripts/ch/md/001.md",
        rootDir: "C:/Transcripts",
        query: "rust",
        caseSensitive: true,
        maxBytes: 2048,
      },
    });
    expect(calls[10]).toEqual({
      cmd: "search_transcripts",
      args: {
        rootDir: "C:/Transcripts",
        query: "tauri",
        caseSensitive: false,
        formatFilter: "md",
        maxHits: 10,
      },
    });
  });

  it("streams DownloadProgressEvent and TranscriptEvent over per-run Channels", async () => {
    const dlEvents: string[] = [];
    const trEvents: string[] = [];

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "download_media") {
          const ch = args?.onEvent as EventChannelLike<{ event: string }>;
          ch.onmessage?.({ event: "started" });
          ch.onmessage?.({ event: "completed" });
          return { download_id: "dl-1", items: [], history_entries: [] } as T;
        }
        if (cmd === "run_transcript") {
          const ch = args?.onEvent as EventChannelLike<TranscriptEvent>;
          ch.onmessage?.({ event: "item_log", line: "Fetching list..." });
          return { channel_name: "Demo" } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (event: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    await downloadMedia(createDefaultDownloadOptions(), (e) => dlEvents.push(e.event));
    await runTranscript(createDefaultTranscriptRequest(), (e) => trEvents.push(e.event));

    expect(dlEvents).toEqual(["started", "completed"]);
    expect(trEvents).toEqual(["item_log"]);
  });

  it("deduplicates app-wide Queue and Transcript Channel subscriptions to exactly one subscribe call", async () => {
    let queueSubCount = 0;
    let transcriptSubCount = 0;
    let queueCh: EventChannelLike<QueueEvent> | null = null;
    let transcriptCh: EventChannelLike<TranscriptEvent> | null = null;

    const mockQueueSnap: QueueSnapshot = {
      summary: {
        running: false,
        max_concurrent: 2,
        total: 0,
        queued: 0,
        downloading: 0,
        done: 0,
        error: 0,
        cancelled: 0,
        overall_progress_pct: 0,
      },
      items: [],
      schedule: { active: false },
      post_queue_action: "none",
      waiting_for_space: [], post_queue_countdown: { active: false, waiting: false, action: "none", remaining_seconds: 0, total_seconds: 0 },
    };

    const mockTranscriptSnap: TranscriptQueueSnapshot = {
      summary: {
        running: false,
        active_item_id: null,
        total: 0,
        queued: 0,
        running_count: 0,
        done: 0,
        error: 0,
        cancelled: 0,
      },
      items: [],
      recent_jobs: [],
    };

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "subscribe_queue_events") {
          queueSubCount += 1;
          queueCh = args?.onEvent as EventChannelLike<QueueEvent>;
          return mockQueueSnap as T;
        }
        if (cmd === "get_queue_snapshot") {
          return mockQueueSnap as T;
        }
        if (cmd === "subscribe_transcript_events") {
          transcriptSubCount += 1;
          transcriptCh = args?.onEvent as EventChannelLike<TranscriptEvent>;
          return mockTranscriptSnap as T;
        }
        if (cmd === "get_transcript_queue_snapshot") {
          return mockTranscriptSnap as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (event: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    const qSpy = vi.fn();
    const tSpy = vi.fn();
    const unsubQ = addQueueEventListener(qSpy);
    const unsubT = addTranscriptEventListener(tSpy);

    // Concurrent + sequential calls must still invoke subscribe_*_events only once!
    await Promise.all([ensureQueueEventSubscription(), ensureQueueEventSubscription()]);
    await ensureQueueEventSubscription();
    await Promise.all([ensureTranscriptEventSubscription(), ensureTranscriptEventSubscription()]);
    await ensureTranscriptEventSubscription();

    expect(queueSubCount).toBe(1);
    expect(transcriptSubCount).toBe(1);

    (queueCh as EventChannelLike<QueueEvent> | null)?.onmessage?.({
      event: "queue_started",
      max_concurrent: 3,
      queued_count: 2,
    });
    (transcriptCh as EventChannelLike<TranscriptEvent> | null)?.onmessage?.({
      event: "queue_started",
      queued_count: 1,
    });

    expect(qSpy).toHaveBeenCalledTimes(1);
    expect(tSpy).toHaveBeenCalledTimes(1);

    unsubQ();
    unsubT();
  });

  it("parses structured Rust SerializedAppError codes and helpers accurately", () => {
    const cookieErr = {
      code: "COOKIE_DB_LOCKED",
      message: "COOKIE_DB_LOCKED: chrome (database is locked)",
      details: { browser: "chrome", detail: "database is locked" },
    };
    expect(isCookieDbLockedError(cookieErr)).toBe(true);
    expect(parseAppError(cookieErr).details?.browser).toBe("chrome");

    expect(isCancelledError({ code: "CANCELLED", message: "Operation cancelled" })).toBe(true);
    expect(isToolMissingError({ code: "TOOL_MISSING", message: "Missing deno" })).toBe(true);
    expect(parseAppError(new Error("COOKIE_DB_LOCKED: edge")).code).toBe("COOKIE_DB_LOCKED");
    expect(parseAppError("plain string error")).toEqual({
      code: "UNKNOWN",
      message: "plain string error",
    });
  });
});
