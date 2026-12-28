import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_OUTPUT_TEMPLATE,
  createDefaultDownloadOptions,
  createDefaultSettings,
  resetApiTransport,
  setApiTransport,
  type AppSettings,
  type AppUpdateDownloadEvent,
  type ClipboardEvent,
  type DownloadProgressEvent,
  type EventChannelLike,
  type QueueEvent,
  type QueueItem,
  type QueueSnapshot,
  type ToolsStatusReport,
  type TranscriptEvent,
  type TranscriptQueueSnapshot,
} from "../api";
import { getLanguage, setLanguage, t } from "../i18n/index.svelte";
import {
  clipboardStore,
  downloadsStore,
  historyStore,
  logsStore,
  queueStore,
  studioStore,
  settingsStore,
  toastStore,
  toolsStore,
  transcriptsStore,
  uiStore,
} from "./index";

function resetAllStores() {
  clipboardStore.reset();
  downloadsStore.reset();
  queueStore.reset();
  transcriptsStore.reset();
  historyStore.reset();
  toolsStore.reset();
  studioStore.reset();
  settingsStore.reset();
  uiStore.reset();
  logsStore.reset();
  toastStore.clear();
  resetApiTransport();
}

describe("Svelte 5 Runes stores", () => {
  beforeEach(() => {
    resetAllStores();
  });

  afterEach(() => {
    resetAllStores();
  });

  it("clears the selection when switching URLs, including after undoing a route", () => {
    settingsStore.data.routing_rules = [
      { id: "site", name: "Site", enabled: true, host_pattern: "youtu.be", output_dir: "D:/Videos" },
    ];
    downloadsStore.setClipHandoff("https://youtu.be/a", 5, 31);
    downloadsStore.setPlaylistItems("2");
    expect(downloadsStore.appliedRoutingRule).not.toBeNull();
    downloadsStore.setUrl("https://example.org/b");
    expect(downloadsStore.options).toMatchObject({ playlist_items: null, start_time: null, end_time: null });
  });

  it("preserves the selection for the same URL through whitespace changes and metadata refresh", async () => {
    const url = "https://example.org/a";
    setApiTransport({ invoke: vi.fn().mockResolvedValue({ title: "A", webpage_url: url }),
      createChannel: onmessage => ({ onmessage }), isRuntimeAvailable: () => true });
    downloadsStore.setUrl(url);
    const selection = { playlist_items: "2", start_time: "00:05", end_time: "00:31" };
    Object.assign(downloadsStore.options, selection);
    downloadsStore.setUrl("  " + url + " ");
    expect(downloadsStore.buildCurrentOptions(url)).toMatchObject(selection);
    await downloadsStore.fetchInfo(url);
    expect(downloadsStore.options).toMatchObject(selection);
  });

  it("isolates overrides and batch imports without changing the current selection", () => {
    downloadsStore.setClipHandoff("https://example.org/a", 5, 31);
    downloadsStore.setPlaylistItems("2");
    const empty = { playlist_items: null, start_time: null, end_time: null };
    expect(downloadsStore.buildCurrentOptions("https://example.org/b")).toMatchObject(empty);
    expect(downloadsStore.buildBatchOptions()).toMatchObject(empty);
    expect(downloadsStore.buildCurrentOptions()).toMatchObject({ playlist_items: "2", start_time: "00:05", end_time: "00:31" });
  });

  it("applies the clip handoff after switching to its URL", () => {
    downloadsStore.setUrl("https://example.org/a");
    downloadsStore.setPlaylistItems("3");
    const url = "https://example.org/b";
    downloadsStore.setClipHandoff(url, 10, 30);
    expect(downloadsStore.buildCurrentOptions()).toMatchObject({ url, start_time: "00:10", end_time: "00:30", playlist_items: null });
  });

  it("routes by host then upgrades on metadata and undoes to the original options", async () => {
    const url = "https://youtu.be/demo";
    const info = { title: "Episode", uploader: "İzmir", duration: 20, webpage_url: "https://youtube.com/demo" };
    setApiTransport({ invoke: vi.fn().mockResolvedValue(info), createChannel: onmessage => ({ onmessage }),
      isRuntimeAvailable: () => true });
    settingsStore.data.routing_rules = [
      { id: "meta", name: "Metadata", enabled: true, host_pattern: "youtube.com", channel_contains: "izmir",
        min_duration_secs: 20, output_dir: "D:/Meta" },
      { id: "url", name: "Site", enabled: true, host_pattern: "youtu.be", preset_id: "builtin-podcast-mp3" },
    ];
    const before = { ...downloadsStore.options, url };
    downloadsStore.setClipHandoff(url, 5, 31);
    expect(downloadsStore.options.format).toBe("mp3");
    downloadsStore.setPlaylistItems("2");
    await downloadsStore.fetchInfo();
    expect(downloadsStore.appliedRoutingRule?.rule.id).toBe("meta");
    expect(downloadsStore.options).toMatchObject({ format: before.format, output_dir: "D:/Meta", url,
      start_time: "00:05", end_time: "00:31", playlist_items: "2" });
    downloadsStore.undoAppliedRoutingRule();
    await downloadsStore.fetchInfo();
    expect(downloadsStore.appliedRoutingRule).toBeNull();
    expect(downloadsStore.options).toEqual({ ...before, start_time: "00:05", end_time: "00:31", playlist_items: "2" });
    downloadsStore.setUrl(url + "2");
    expect(downloadsStore.appliedRoutingRule?.rule.id).toBe("url");
    downloadsStore.setUrl("https://example.com");
    expect(downloadsStore.appliedRoutingRule).toBeNull();
    expect(downloadsStore.options.format).toBe(before.format);
    downloadsStore.options.custom_format = "17";
    expect(downloadsStore.buildRoutedOptionsForUrl(url)).toMatchObject({ format: "mp3", custom_format: null });
    expect(downloadsStore.options.custom_format).toBe("17");
    downloadsStore.status = "downloading";
    downloadsStore.setUrl(url);
    expect(downloadsStore.appliedRoutingRule).toBeNull();
  });

  it("keeps URL-only queue routes independent of the current automatic preset", () => {
    settingsStore.data.routing_rules = [
      { id: "one", name: "Podcast", host_pattern: "one.test", enabled: true,
        preset_id: "builtin-podcast-mp3", output_dir: "D:/One" },
      { id: "two", name: "Shows", host_pattern: "two.test", enabled: true, output_dir: "D:/Two" },
    ];
    const original = downloadsStore.buildCurrentOptions();
    downloadsStore.setUrl("https://one.test");
    expect(downloadsStore.buildRoutedOptionsForUrl("https://two.test"))
      .toMatchObject({ output_dir: "D:/Two", format: original.format });
    expect(downloadsStore.buildRoutedOptionsForUrl("https://three.test"))
      .toMatchObject({ output_dir: original.output_dir, format: original.format });
    expect(downloadsStore.options).toMatchObject({ output_dir: "D:/One", format: "mp3" });
    downloadsStore.reset();
    expect(downloadsStore.appliedRoutingRule).toBeNull();
  });

  it("closes the palette first on Escape and resets it", () => {
    uiStore.openSettings();
    uiStore.toggleCommandPalette();
    expect(uiStore.closeTopmostModal()).toBe(true);
    expect(uiStore.commandPaletteOpen).toBe(false);
    expect(uiStore.settingsOpen).toBe(true);
    uiStore.openCommandPalette();
    uiStore.reset();
    expect(uiStore.commandPaletteOpen).toBe(false);
  });

  it("clears retry waits only on queued items when a run starts", () => {
    const item: QueueItem = {
      id: "a", status: "queued", url: "https://example.org", title: "A", options: createDefaultDownloadOptions(),
      progress_pct: 0, sort_order: 0, created_at: "", updated_at: "", error_msg: "old",
    };
    queueStore.items = [
      { ...item, retry_at: 123 }, { ...item, id: "b", retry_count: 1 },
      { ...item, id: "c", status: "error", retry_count: 2 }, { ...item, id: "d" },
    ];
    queueStore.handleEvent({ event: "queue_started", max_concurrent: 2, queued_count: 3 });
    for (const row of queueStore.items.slice(0, 2)) {
      expect(row).toMatchObject({ retry_count: 0, retry_at: null, error_msg: null });
    }
    expect(queueStore.items[2]).toMatchObject({ retry_count: 2, error_msg: "old" });
    expect(queueStore.items[3].error_msg).toBe("old");
  });

  it("indexes current queue items and re-sums only active speeds synchronously", () => {
    const item: QueueItem = {
      id: "a", status: "queued", url: "https://example.org", title: "A", options: createDefaultDownloadOptions(),
      progress_pct: 0, sort_order: 0, created_at: "", updated_at: "",
    };
    queueStore.items = [item, { ...item, id: "b" }];
    const progress = (id: string, speed: number) => queueStore.handleEvent({
      event: "item_progress", item_id: id, percent: 42, overall_progress_pct: 21,
      downloaded_bytes: 1, speed_bytes_per_sec: speed, speed_text: "", eta_text: "",
    });
    progress("b", 7);
    progress("a", 3);
    progress("unknown", 11);
    expect(queueStore.aggregateSpeedBytesPerSec).toBe(10);
    queueStore.handleEvent({ event: "queue_reordered", ordered_ids: ["b", "a"] });
    queueStore.items[1].status = "done";
    progress("b", 6);
    expect(queueStore.aggregateSpeedBytesPerSec).toBe(6);
    queueStore.items = [{ ...item, id: "b" }];
    expect(queueStore.aggregateSpeedBytesPerSec).toBe(0);
    progress("b", 5);
    expect(queueStore.items[0].progress_pct).toBe(42);
    expect(queueStore.aggregateSpeedBytesPerSec).toBe(5);
    queueStore.reset();
    expect(queueStore.aggregateSpeedBytesPerSec).toBe(0);
  });

  it("preserves ordered log snapshots through multiple wraps, filters and reset", () => {
    logsStore.append("queue", "error", "first");
    const first = logsStore.entries;
    logsStore.searchQuery = "LINE 400";
    for (let i = 1; i <= 4002; i++) logsStore.append("app", "stdout", "line " + i);
    expect(first.map(e => e.message)).toEqual(["first"]);
    expect(logsStore.entries[0].message).toBe("line 2003");
    expect(logsStore.entries.at(-1)?.message).toBe("line 4002");
    expect(logsStore.filteredEntries.map(e => e.message)).toEqual(["line 4000", "line 4001", "line 4002"]);
    expect(logsStore.errorCount).toBe(0);
    logsStore.reset();
    logsStore.append("app", "info", "fresh");
    expect(logsStore.filteredEntries.map(e => e.message)).toEqual(["fresh"]);
  });

  it("retains the latest 90 valid speeds in chronological order without mutating snapshots", () => {
    const sample = (speed: number) => downloadsStore.handleEvent({
      event: "progress", download_id: "d", percent: 1, downloaded_bytes: 1,
      speed_bytes_per_sec: speed, speed_text: "", eta_text: "",
    });
    sample(0);
    const first = downloadsStore.speedSamples;
    for (let i = 1; i <= 120; i++) sample(i);
    sample(NaN);
    sample(-1);
    expect(first.map(s => s.bytesPerSec)).toEqual([0]);
    expect(downloadsStore.speedSamples.map(s => s.bytesPerSec)).toEqual(Array.from({ length: 90 }, (_, i) => i + 31));
    downloadsStore.reset();
    expect(downloadsStore.speedSamples).toHaveLength(0);
  });

  const media = {
    path: "C:/demo.mkv", file_name: "demo.mkv", extension: "mkv", size_bytes: 1000,
    duration_seconds: 60, has_video: true, has_audio: true,
    chapters: [{ title: "Intro", start_time: 0, end_time: 20 }, { title: "Talk", start_time: 20, end_time: 60 }],
  };

  it("consumes Studio ranges and player offsets once and clears them on reset", () => {
    uiStore.sendToStudio(media.path, "trim", { startSeconds: 1.125, endSeconds: 50 });
    expect(uiStore.consumePendingStudioRequest()).toEqual({
      path: media.path, tab: "trim", startSeconds: 1.125, endSeconds: 50,
    });
    expect(uiStore.consumePendingStudioRequest()).toBeNull();
    uiStore.sendToPlayer(media.path, false, 9.25);
    expect(uiStore.consumePendingPlayerUrl()).toEqual({ url: media.path, autoResolve: false, startSeconds: 9.25 });
    expect(uiStore.consumePendingPlayerUrl()).toBeNull();
    uiStore.sendToPlayer(media.path);
    expect(uiStore.consumePendingPlayerUrl()).toEqual({ url: media.path, autoResolve: true, startSeconds: null });
    uiStore.sendToPlayer(media.path, true, 12);
    uiStore.reset();
    expect(uiStore.consumePendingPlayerUrl()).toBeNull();
  });

  it("builds mode-specific clip, audio and subtitle requests and resets every editor", async () => {
    const invoke = vi.fn().mockResolvedValue({ outputs: [] });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const s = studioStore;
    s.probeInfo = media;
    s.trimOutputDir = " out ";
    s.trimOutputName = " cut ";
    s.applyTrimRange(15, 4);
    await s.runTrimClip();
    expect(invoke).not.toHaveBeenCalled();
    s.applyTrimRange(1.25, 34);
    expect(s.trimStartTime).toBe("00:01.25");
    for (const mode of ["lossless", "reencode", "gif", "webp", "snapshot"] as const) {
      s.trimMode = mode;
      s.trimSnapshotFormat = "jpg";
      await s.runTrimClip();
      const [cmd, { request }] = invoke.mock.calls.at(-1)!;
      expect(cmd).toBe("run_studio_trim_clip");
      expect(request).toMatchObject({ input_path: media.path, output_dir: "out", output_name: "cut",
        start_seconds: 1.25, end_seconds: mode === "snapshot" ? undefined : 34, mode });
      expect(request.snapshot_format).toBe(mode === "snapshot" ? "jpg" : undefined);
      if (mode === "gif" || mode === "webp") {
        expect(request).toMatchObject({ gif_fps: 12, gif_width: 480, gif_loop: 0 });
      } else expect(request.gif_fps).toBeUndefined();
    }
    await s.runAudioExtract();
    const audio = invoke.mock.calls.at(-1)![1].request;
    expect(audio).toMatchObject({ format: "mp3", bitrate_kbps: 192, normalize_loudness: false });
    expect(audio.start_seconds).toBeUndefined();
    s.audioUseTrimRange = s.audioNormalizeLoudness = true;
    s.audioTargetLufs = -16;
    s.audioOutputName = " voice ";
    for (const format of ["flac", "wav", "opus", "m4a"] as const) {
      s.audioFormat = format;
      await s.runAudioExtract();
      expect(invoke.mock.calls.at(-1)![1].request).toMatchObject({
        format, output_name: "voice", start_seconds: 1.25, end_seconds: 34, target_lufs: -16,
        normalize_loudness: true, bitrate_kbps: ["flac", "wav"].includes(format) ? undefined : 192,
      });
    }
    s.subtitlePath = " captions.srt ";
    s.subtitleLanguage = "   ";
    await s.runSubtitles();
    expect(invoke.mock.calls.at(-1)![1].request).toMatchObject({
      subtitle_path: "captions.srt", language: undefined, mode: "soft",
    });
    s.subtitleMode = "hard";
    s.subtitleLanguage = " tur ";
    await s.runSubtitles();
    expect(invoke.mock.calls.at(-1)![1].request).toMatchObject({ language: "tur", mode: "hard" });
    s.reset();
    expect(s).toMatchObject({ trimMode: "lossless", trimStartTime: null, trimEndTime: null,
      trimOutputName: "", trimSnapshotFormat: "png", audioFormat: "mp3", audioUseTrimRange: false,
      audioNormalizeLoudness: false, audioTargetLufs: -14, subtitlePath: "", subtitleMode: "soft", subtitleLanguage: "" });
  });

  it("requires matching video and audio parameters for lossless merges", () => {
    const s = studioStore;
    const probe = { ...media, video_codec: "h264", audio_codec: "aac", width: 1280, height: 720,
      rotation: 0 as const, video_time_base: "1/90000", pixel_format: "yuv420p",
      audio_time_base: "1/48000", audio_sample_rate: 48000, audio_channels: 2 };
    s.mergeClips = [{ id: "1", probe }, { id: "2", probe: { ...probe } }];
    expect(s.mergeCompatibility).toBe("safe");
    for (const [key, value, status] of [
      ["rotation", 180, "videoParams"], ["video_time_base", "1/1000", "videoParams"],
      ["pixel_format", "yuv444p", "videoParams"], ["audio_time_base", "1/44100", "audioParams"],
      ["audio_sample_rate", 44100, "audioParams"], ["audio_channels", 1, "audioParams"],
    ] as const) {
      for (const candidate of [value, undefined]) {
        s.mergeClips[1].probe = { ...probe, [key]: candidate };
        expect(s.mergeCompatibility, key).toBe(status);
        expect(s.canConcat).toBe(false);
        s.mergeMode = "reencode";
        expect(s.canConcat).toBe(true);
        s.mergeMode = "lossless";
      }
      s.mergeClips[0].probe = { ...probe, [key]: undefined };
      expect(s.mergeCompatibility, key).toBe("safe");
      s.mergeClips[0].probe = probe;
    }
    s.mergeClips[1].probe = { ...probe, rotation: 90, audio_codec: "opus" };
    expect(s.mergeCompatibility).toBe("audioMismatch");
  });

  it("probes in order, checks stream compatibility, moves and removes clips by identity", async () => {
    const probe = { ...media, video_codec: "h264", audio_codec: "aac", width: 1280, height: 720 };
    const invoke = vi.fn().mockImplementation(async (cmd, { path }) => {
      if (path === "bad") throw new Error("bad probe");
      return cmd === "probe_media_file" ? { ...probe, path } : { outputs: [] };
    });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const s = studioStore;
    expect(s.mergeCompatibility).toBe("tooFew");
    const pending = s.addMergeClips(["first", "bad", "second"]);
    expect(s.mergeProbing).toBe(true);
    await pending;
    expect(s.mergeClips).toHaveLength(2);
    expect(s.mergeCompatibility).toBe("safe");
    const second = s.mergeClips[1];
    for (const [patch, expected] of [
      [{ has_video: false }, "mixed"], [{ video_codec: "vp9" }, "videoCodec"],
      [{ width: 640 }, "dimensions"], [{ height: 480 }, "dimensions"],
      [{ has_audio: false }, "audioMismatch"], [{ audio_codec: "opus" }, "audioMismatch"],
    ] as const) {
      second.probe = { ...probe, path: "second", ...patch };
      expect(s.mergeCompatibility).toBe(expected);
      expect(s.canConcat).toBe(false);
      s.mergeMode = "reencode";
      expect(s.canConcat).toBe(expected !== "mixed");
      s.mergeMode = "lossless";
    }
    await s.runConcat();
    expect(invoke).toHaveBeenCalledTimes(3);
    s.moveMergeClip(0, -1);
    s.moveMergeClip(1, -1);
    s.mergeMode = "reencode";
    s.mergeOutputDir = " merged ";
    await s.runConcat();
    expect(invoke.mock.calls.at(-1)).toEqual(["run_studio_concat", expect.objectContaining({
      request: expect.objectContaining({ mode: "reencode", input_paths: ["second", "first"], output_dir: "merged" }),
    })]);
    s.moveMergeClip(0, 1);
    s.removeMergeClip(second.id);
    expect(s.mergeClips[0].probe.path).toBe("first");
    expect(s.mergeCompatibility).toBe("tooFew");
    const late = s.addMergeClips(["third"]);
    s.clearMergeClips();
    await late;
    expect(s.mergeClips).toHaveLength(0);
    await s.addMergeClips(["one", "two"]);
    for (const clip of s.mergeClips) clip.probe.has_video = false;
    expect(s.mergeCompatibility).toBe("safe");
    s.reset();
    expect(s).toMatchObject({ mergeClips: [], mergeMode: "lossless", mergeOutputDir: "", mergeProbing: false });
  });

  it("ignores late probes, including stale failures and responses after reset", async () => {
    let finish!: (value: unknown) => void, fail!: (reason: unknown) => void;
    const invoke = vi.fn().mockReturnValueOnce(new Promise((resolve) => finish = resolve))
      .mockReturnValueOnce(new Promise((_, reject) => fail = reject)).mockResolvedValueOnce(media);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const first = studioStore.loadFile("old.mp4");
    const second = studioStore.loadFile("bad.mp4");
    await studioStore.loadFile(media.path, "compress");
    finish({ ...media, path: "old.mp4" });
    fail(new Error("late"));
    await Promise.all([first, second]);
    expect(studioStore.probeInfo).toEqual(media);
    expect(studioStore.activeTab).toBe("compress");
    expect(studioStore.probeError).toBeNull();
    expect(studioStore.probing).toBe(false);
    invoke.mockResolvedValueOnce(media);
    const pending = studioStore.loadFile(media.path);
    studioStore.reset();
    await pending;
    expect(studioStore.probeInfo).toBeNull();
  });

  it("splits only selected chapters and processes both terminal signals once", async () => {
    const invoke = vi.fn().mockResolvedValueOnce(media).mockImplementationOnce(async (_, { request, onEvent }) => {
      const job_id = request.job_id;
      onEvent.onmessage({ event: "started", job_id, kind: "chapter_split", total_count: 1 });
      onEvent.onmessage({ event: "progress", job_id, percent: 55, stage: "chapter_split",
        current_index: 1, current_label: "Talk", speed_text: "2x" });
      expect(studioStore).toMatchObject({ percent: 55, currentIndex: 1, currentLabel: "Talk", speedText: "2x", totalCount: 1 });
      const result = { job_id, kind: "chapter_split", outputs: [] };
      onEvent.onmessage({ event: "completed", job_id, result });
      return result;
    });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    await studioStore.loadFile(media.path);
    expect(studioStore.selectedChapterIndices).toEqual([0, 1]);
    studioStore.clearChapterSelection();
    await studioStore.runChapterSplit();
    expect(invoke).toHaveBeenCalledTimes(1);
    studioStore.selectAllChapters();
    studioStore.toggleChapter(0);
    studioStore.splitOutputDir = "C:/out";
    await studioStore.runChapterSplit();
    expect(invoke.mock.calls[1][1].request).toMatchObject({ chapter_indices: [1], output_dir: "C:/out", input_path: media.path });
    expect(studioStore).toMatchObject({ status: "completed", percent: 100, activeJobId: null, lastResult: { kind: "chapter_split" } });
    expect(toastStore.items).toHaveLength(1);
  });

  it("refreshes encoders, validates targets and preserves the hardware error through rejection", async () => {
    const gpu = { id: "nvenc", codec: "h264_nvenc", label: "NVIDIA NVENC", is_hardware: true, two_pass: false };
    const invoke = vi.fn().mockResolvedValueOnce([gpu]).mockResolvedValueOnce(media)
      .mockImplementationOnce(async (_, { request, onEvent }) => {
        onEvent.onmessage({ event: "error", job_id: request.job_id, code: "PROCESS", message: "GPU unavailable",
          hardware_fallback_suggested: true });
        throw new Error("failure");
      });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    await studioStore.refreshEncoders();
    expect(studioStore.encodersLoaded).toBe(true);
    expect(studioStore.encoders.map((e) => e.id)).toEqual(["software", "nvenc"]);
    await studioStore.loadFile(media.path);
    studioStore.targetMb = 0.5;
    await studioStore.runCompress();
    expect(invoke).toHaveBeenCalledTimes(2);
    studioStore.targetMb = 16;
    studioStore.encoder = "nvenc";
    studioStore.audioKbps = 96;
    studioStore.maxHeight = 720;
    studioStore.compressOutputName = " small.mp4 ";
    await studioStore.runCompress();
    expect(invoke.mock.calls[2][1].request).toMatchObject({
      encoder: "nvenc", audio_kbps: 96, max_height: 720, output_name: "small.mp4", target_mb: 16,
    });
    expect(studioStore.status).toBe("error");
    expect(studioStore.errorMessage).toContain("GPU unavailable");
    expect(studioStore.hardwareFallbackSuggested).toBe(true);
    studioStore.switchToSoftwareEncoder();
    expect(studioStore.encoder).toBe("software");
    expect(studioStore.hardwareFallbackSuggested).toBe(false);
    invoke.mockResolvedValueOnce({ kind: "compress_target", outputs: [] });
    await studioStore.runCompress();
    expect(studioStore.lastResult?.kind).toBe("compress_target");
  });

  it("cancels a running job once and ignores unrelated events or file changes", async () => {
    let rejectJob!: (reason: unknown) => void;
    const invoke = vi.fn().mockResolvedValueOnce(media)
      .mockReturnValueOnce(new Promise((_, reject) => rejectJob = reject)).mockResolvedValueOnce(true);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    await studioStore.loadFile(media.path);
    const pending = studioStore.runCompress();
    const job_id = studioStore.activeJobId!;
    studioStore.handleEvent({ event: "cancelled", job_id: "unrelated" });
    await studioStore.loadFile("other.mp4");
    expect(studioStore.sourcePath).toBe(media.path);
    expect(studioStore.isActive).toBe(true);
    await studioStore.cancelActiveJob();
    await studioStore.cancelActiveJob();
    expect(invoke).toHaveBeenCalledTimes(3);
    expect(invoke).toHaveBeenLastCalledWith("cancel_studio_job", { jobId: job_id });
    expect(studioStore.cancelling).toBe(true);
    studioStore.handleEvent({ event: "cancelled", job_id });
    rejectJob({ code: "CANCELLED", message: "cancelled" });
    await pending;
    expect(studioStore).toMatchObject({ status: "cancelled", cancelling: false, activeJobId: null });
  });

  it("persists custom recipes, handles missing response fields, caps at 30 and resets selection", async () => {
    const invoke = vi.fn().mockResolvedValue({ llm_prompt_recipes: undefined });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const input = { name: " Notes ", prompt: " Extract notes ", strip_timestamps: false };
    expect(await transcriptsStore.saveCustomPromptRecipe({ ...input, name: " " })).toBeNull();
    expect(await transcriptsStore.saveCustomPromptRecipe({ ...input, prompt: " " })).toBeNull();
    expect(invoke).not.toHaveBeenCalled();
    const saved = await transcriptsStore.saveCustomPromptRecipe(input);
    expect(saved).toMatchObject({ name: "Notes", prompt: "Extract notes", strip_timestamps: false });
    expect(transcriptsStore.selectedPromptRecipeId).toBe(saved!.id);
    await settingsStore.updatePartial({ language: "tr" });
    expect(settingsStore.data.llm_prompt_recipes).toEqual([saved]);
    expect(await transcriptsStore.deleteCustomPromptRecipe("builtin-clean")).toBe(false);
    expect(await transcriptsStore.deleteCustomPromptRecipe(saved!.id)).toBe(true);
    expect(transcriptsStore.selectedPromptRecipeId).toBe("builtin-clean");
    expect(settingsStore.data.llm_prompt_recipes).toEqual([]);
    settingsStore.data.llm_prompt_recipes = Array.from({ length: 29 }, (_, i) => ({ ...input, id: String(i) }));
    expect(await transcriptsStore.saveCustomPromptRecipe(input)).toBeTruthy();
    expect(await transcriptsStore.saveCustomPromptRecipe(input)).toBeNull();
    expect(settingsStore.data.llm_prompt_recipes).toHaveLength(30);
    transcriptsStore.reset();
    expect(transcriptsStore.selectedPromptRecipeId).toBe("builtin-clean");
  });

  it("initializes clipboard watching once, clears detections and ignores a reset subscription", async () => {
    await clipboardStore.init();
    expect(clipboardStore.initialized).toBe(true);
    expect(clipboardStore.enabled).toBe(false);
    clipboardStore.reset();
    const invoke = vi.fn().mockResolvedValueOnce(true).mockResolvedValueOnce(createDefaultSettings());
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    await Promise.all([clipboardStore.init(), clipboardStore.init()]);
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(clipboardStore.enabled).toBe(true);
    const channel: EventChannelLike<ClipboardEvent> = invoke.mock.calls[0][1].onEvent;
    const link = { event: "media_url_detected" as const, url: "https://youtu.be/abc", host: "youtu.be" };
    channel.onmessage!(link);
    expect(clipboardStore.detectedHost).toBe(link.host);
    channel.onmessage!({ event: "status_changed", enabled: false });
    expect(clipboardStore.detectedUrl).toBeNull();
    channel.onmessage!({ event: "status_changed", enabled: true });
    channel.onmessage!(link);
    await clipboardStore.setEnabled(false);
    expect(invoke).toHaveBeenCalledWith("save_settings", { settings: expect.objectContaining({ clipboard_watcher_enabled: false }) });
    expect(clipboardStore.detectedHost).toBeNull();
    expect(logsStore.formatPlainText()).not.toContain(link.url);
    clipboardStore.reset();
    channel.onmessage!(link);
    expect(clipboardStore.detectedUrl).toBeNull();
  });

  it("keeps the latest clipboard status when the initial subscription response arrives late", async () => {
    const invoke = vi.fn().mockResolvedValue(false);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const init = clipboardStore.init();
    invoke.mock.calls[0][1].onEvent.onmessage({ event: "status_changed", enabled: true });
    await init;
    expect(clipboardStore.enabled).toBe(true);
  });

  it("syncs subtitle defaults and normalizes conversion and subtitle-only options", async () => {
    const prefs = { subtitle_include_auto: false, subtitle_embed: true, subtitle_format: "vtt" };
    downloadsStore.applySettingsDefaults({ ...createDefaultSettings(), ...prefs });
    expect(downloadsStore.options).toMatchObject(prefs);
    downloadsStore.options.subtitle_only = true;
    downloadsStore.options.subtitle_format = " srt ";
    expect(downloadsStore.buildCurrentOptions()).toMatchObject({ ...prefs, subtitle_only: true, subtitle_format: "srt" });
    downloadsStore.options.subtitle_format = " ";
    expect(downloadsStore.buildCurrentOptions().subtitle_format).toBeNull();
    const invoke = vi.fn().mockResolvedValue({});
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    expect((await settingsStore.save({ ...createDefaultSettings(), ...prefs }))?.subtitle_format).toBeNull();
  });

  it("combines channel and text filters, resets missing channels and exports selected files", async () => {
    const files = ["z", "a", "a", ""].map((channel_slug, i) => ({
      channel_slug, path: "root/" + i, title: i === 2 ? "other" : "Sample", file_name: String(i),
    }));
    const result = { path: "out.md", video_count: 1, total_words: 3, estimated_tokens: 4, skipped_duplicates: 0 };
    const invoke = vi.fn().mockResolvedValueOnce(files).mockResolvedValueOnce(result)
      .mockResolvedValueOnce([files[0]]).mockRejectedValueOnce(new Error("Folder unavailable"));
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    await transcriptsStore.loadPreviewFiles("root");
    expect(transcriptsStore.previewChannels).toEqual(["a", "z"]);
    transcriptsStore.previewChannelFilter = "a";
    transcriptsStore.previewFileFilter = "sample";
    expect(transcriptsStore.filteredPreviewFiles).toEqual([files[1]]);
    transcriptsStore.mergeStripTimestamps = true;
    const pending = transcriptsStore.exportMerged("out.md", { channelSlug: "a", filePaths: ["root/1"] });
    expect(transcriptsStore.exportingMerge).toBe(true);
    expect(await pending).toEqual(result);
    expect(invoke).toHaveBeenCalledWith("export_merged_transcripts", { request: {
      root_dir: "root", output_path: "out.md", channel_slug: "a", file_paths: ["root/1"], strip_timestamps: true,
    } });
    expect(toastStore.items[0].action?.label).toBe(t("common.openFile"));
    await transcriptsStore.loadPreviewFiles();
    expect(transcriptsStore.previewChannelFilter).toBe("all");
    expect(await transcriptsStore.exportMerged("bad.md")).toBeNull();
    expect(toastStore.items.at(-1)?.message).toBe("Folder unavailable");
    expect(transcriptsStore.exportingMerge).toBe(false);
  });

  it("keeps the latest export selection when an older folder scan finishes late", async () => {
    let finish!: (files: unknown[]) => void;
    const invoke = vi.fn().mockReturnValueOnce(new Promise<unknown[]>((resolve) => (finish = resolve)))
      .mockResolvedValueOnce([{ path: "new/demo.md", channel_slug: "current" }]);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const oldScan = transcriptsStore.loadPreviewFiles("old");
    await transcriptsStore.loadPreviewFiles("new");
    finish([{ path: "old/demo.md", channel_slug: "old" }]);
    await oldScan;
    expect(transcriptsStore.previewChannels).toEqual(["current"]);
    expect(transcriptsStore.filteredPreviewFiles[0].path).toBe("new/demo.md");
  });

  it("tracks verification and launches only a matching installer, clearing it on a fresh check", async () => {
    const release = { current_version: "3.6.3", latest_version: "3.6.4", latest_tag: "v3.6.4",
      release_url: "https://example.org", update_available: true };
    const result = { version: "3.6.4", path: "C:/updates/setup.exe", latest_tag: release.latest_tag,
      installer_name: "setup.exe", sha256: "ab".repeat(32), size_bytes: 100 };
    let resolve!: (value: typeof result) => void;
    const invoke = vi.fn().mockReturnValueOnce(new Promise<typeof result>((done) => (resolve = done)))
      .mockRejectedValueOnce(new Error("Launch failed")).mockResolvedValueOnce(release);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    toolsStore.appUpdate = release;
    const pending = toolsStore.downloadAppUpdate();
    const channel: EventChannelLike<AppUpdateDownloadEvent> = invoke.mock.calls[0][1].onEvent;
    channel.onmessage!({ event: "started", version: result.version, installer_name: result.installer_name, total_bytes: 100 });
    channel.onmessage!({ event: "progress", downloaded_bytes: 50, total_bytes: 100, percent: 50 });
    expect(toolsStore.appUpdateProgress).toMatchObject({ downloadedBytes: 50, percent: 50 });
    channel.onmessage!({ event: "verifying" });
    expect(toolsStore.appUpdateProgress?.verifying).toBe(true);
    channel.onmessage!({ event: "verified", result });
    resolve(result);
    expect(await pending).toEqual(result);
    expect(toastStore.items).toHaveLength(1);
    expect(toolsStore.appUpdateProgress).toBeNull();
    toolsStore.appUpdate = { ...release, latest_version: "3.7.0" };
    await toolsStore.launchVerifiedAppUpdate();
    expect(invoke).toHaveBeenCalledTimes(1);
    toolsStore.appUpdate = release;
    const launch = toolsStore.launchVerifiedAppUpdate();
    expect(toolsStore.launchingAppUpdate).toBe(true);
    await launch;
    expect(toolsStore.appUpdateDownloadError).toBe("Launch failed");
    expect(toolsStore.launchingAppUpdate).toBe(false);
    await toolsStore.checkAppUpdate();
    expect(toolsStore.verifiedAppUpdate).toBeNull();
    expect(toolsStore.appUpdateDownloadError).toBeNull();
  });

  it("cancels an update without reporting failure and reports checksum errors just once", async () => {
    const error = { code: "CHECKSUM_MISMATCH", message: "Mismatch" };
    let reject!: (err: unknown) => void;
    const invoke = vi.fn().mockReturnValueOnce(new Promise((_, fail) => (reject = fail)))
      .mockResolvedValueOnce(true).mockRejectedValueOnce(error);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const pending = toolsStore.downloadAppUpdate();
    expect(await toolsStore.cancelAppUpdateDownload()).toBe(true);
    expect(invoke).toHaveBeenCalledWith("cancel_app_update_download", undefined);
    invoke.mock.calls[0][1].onEvent.onmessage({ event: "cancelled" });
    reject({ code: "CANCELLED", message: "Cancelled" });
    await pending;
    expect(toolsStore.appUpdateDownloadError).toBeNull();
    const retry = toolsStore.downloadAppUpdate();
    invoke.mock.calls[2][1].onEvent.onmessage({ event: "error", ...error });
    await retry;
    expect(toolsStore.appUpdateDownloadError).toBe("Mismatch");
    expect(toolsStore.downloadingAppUpdate).toBe(false);
    expect(toolsStore.verifiedAppUpdate).toBeNull();
    expect(toastStore.items.map((item) => item.variant)).toEqual(["info", "error"]);
  });

  it("keeps stream IDs scoped to the current URL and syncs the archive default", () => {
    downloadsStore.applySettingsDefaults({ ...createDefaultSettings(), use_download_archive: true });
    downloadsStore.setUrl("https://example.org/a");
    downloadsStore.options.custom_format = " 137+140 ";
    downloadsStore.setUrl("  https://example.org/a ");
    expect(downloadsStore.buildCurrentOptions()).toMatchObject({ custom_format: "137+140", use_download_archive: true });
    expect(downloadsStore.buildCurrentOptions("https://example.org/b").custom_format).toBeNull();
    downloadsStore.setUrl("https://example.org/b");
    expect(downloadsStore.options.custom_format).toBeNull();
  });

  it("warns on sanitized archive paths and preserves omitted presets", async () => {
    const invoke = vi.fn().mockResolvedValue({});
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const saved = await settingsStore.save({ ...createDefaultSettings(), download_archive_path: "bad.exe" });
    expect(saved).toMatchObject({ download_archive_path: null, download_presets: [] });
    expect(toastStore.items[0]).toMatchObject({ variant: "warning", message: t("settings.archivePathCleared") });
  });

  it.each([
    [2, 1, 3, 2, "Downloaded: 1. Already archived: 3. Some items failed: 2. File already existed, not downloaded again: 1."],
    [1, 0, 2, 0, "Downloaded: 0. Already archived: 2. Some items failed: 1."],
    [0, 1, 0, 1, "Downloaded: 0. File already existed, not downloaded again: 1."],
  ] as const)("warns for %i failures, %i existing files and %i skipped", async (failed, existing, skipped, total, message) => {
    setLanguage("en");
    const invoke = vi.fn().mockResolvedValueOnce({
      items: Array.from({ length: total }, () => ({ title: "Video" })),
      skipped_archive_count: skipped, failed_count: failed, existing_file_count: existing,
    }).mockResolvedValue([]);
    setApiTransport({ invoke, createChannel: onmessage => ({ onmessage }), isRuntimeAvailable: () => true });
    downloadsStore.setUrl("https://example.org/list");
    await downloadsStore.startDownload();
    expect(toastStore.items).toMatchObject([{ variant: "warning", message }]);
    expect(downloadsStore.status).toBe("completed");
  });

  it("distinguishes entirely archived downloads from partial skips in toasts and logs", async () => {
    const invoke = vi.fn().mockResolvedValueOnce({ items: [], skipped_archive_count: 2 })
      .mockResolvedValueOnce({ items: [{ title: "New" }], skipped_archive_count: 1 })
      .mockResolvedValue([]);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    downloadsStore.setUrl("https://example.org/list");
    await downloadsStore.startDownload();
    const message = t("download.skippedArchiveToast", { count: 2 });
    expect(toastStore.items).toMatchObject([{ variant: "info", message }]);
    expect(logsStore.entries.some((entry) => entry.message === message)).toBe(true);
    await downloadsStore.startDownload();
    expect(toastStore.items[1]).toMatchObject({
      variant: "success", message: t("download.completedWithSkippedToast", { downloaded: 1, skipped: 1 }),
    });
  });

  it.each(["queued", "downloading"] as const)("warns for a %s equivalent URL and lets Add Anyway bypass it", async (status) => {
    const item: QueueItem = {
      id: "q1", status, url: "https://youtu.be/abc/", title: "Already here", options: createDefaultDownloadOptions(),
      progress_pct: 0, sort_order: 0, created_at: "", updated_at: "",
    };
    queueStore.items = [item];
    const invoke = vi.fn().mockResolvedValue({ ...item, id: "q2" });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const url = "https://m.youtube.com/watch?v=abc&t=40";
    expect(await queueStore.addItem({ url }, true)).toBeNull();
    expect(invoke).not.toHaveBeenCalled();
    expect(toastStore.items[0]).toMatchObject({
      variant: "warning", detail: item.title, durationMs: 7000, action: { label: "Add Anyway" },
    });
    toastStore.items[0].action!.onClick();
    await vi.waitFor(() => expect(queueStore.items).toHaveLength(2));
    expect(invoke).toHaveBeenCalledWith("add_queue_item", { request: { url, title: null, options: null } });
    expect(toastStore.items).toHaveLength(1);
    queueStore.items = [{ ...item, status: "done" }];
    expect(queueStore.findPendingDuplicate(url)).toBeUndefined();
  });

  it("hydrates, updates and resets one-shot actions separately from the countdown", async () => {
    const countdown = { active: true, waiting: false, action: "quit_app" as const, remaining_seconds: 30, total_seconds: 30 };
    queueStore.applySnapshot({
      summary: queueStore.summary, items: [], schedule: { active: false },
      post_queue_action: "open_folder", waiting_for_space: [], post_queue_countdown: countdown,
    });
    expect(queueStore.postQueueAction).toBe("open_folder");
    expect(queueStore.postQueueCountdown).toEqual(countdown);
    queueStore.handleEvent({ event: "post_queue_action_updated", action: "none" });
    queueStore.handleEvent({ event: "post_queue_countdown", countdown: { ...countdown, remaining_seconds: 29 } });
    expect(queueStore.postQueueAction).toBe("none");
    expect(queueStore.postQueueCountdown.remaining_seconds).toBe(29);
    const invoke = vi.fn().mockRejectedValueOnce(new Error("Busy")).mockResolvedValueOnce(true);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    await queueStore.cancelPostQueueAction();
    expect(queueStore.postQueueCountdown.active).toBe(true);
    expect(toastStore.items[0].variant).toBe("error");
    await queueStore.cancelPostQueueAction();
    expect(queueStore.postQueueCountdown.active).toBe(false);
    queueStore.postQueueAction = "sleep_system";
    queueStore.postQueueCountdown = countdown;
    queueStore.reset();
    expect(queueStore.postQueueAction).toBe("none");
    expect(queueStore.postQueueCountdown.active).toBe(false);
  });

  it("copies advanced defaults and snapshots independent normalized download options", () => {
    const settings = createDefaultSettings();
    const advanced = {
      output_template: "%(id)s.%(ext)s",
      rate_limit: "500K",
      proxy_url: "socks5://localhost:1080",
      embed_chapters: true,
      sponsorblock_mode: "mark" as const,
      sponsorblock_categories: ["sponsor", "intro"],
    };
    Object.assign(settings, advanced);
    downloadsStore.applySettingsDefaults(settings);
    expect(downloadsStore.options).toMatchObject(advanced);
    expect(createDefaultDownloadOptions(settings)).toMatchObject(advanced);
    const snapshot = downloadsStore.buildCurrentOptions();
    expect(snapshot).toMatchObject(advanced);
    downloadsStore.options.sponsorblock_categories.push("outro");
    expect(settings.sponsorblock_categories).toEqual(["sponsor", "intro"]);
    expect(snapshot.sponsorblock_categories).toEqual(["sponsor", "intro"]);
    Object.assign(downloadsStore.options, { output_template: " ", rate_limit: " ", proxy_url: "" });
    expect(downloadsStore.buildCurrentOptions()).toMatchObject({
      output_template: DEFAULT_OUTPUT_TEMPLATE, rate_limit: null, proxy_url: null,
    });
  });

  it("does not restore invalid rate and proxy fields omitted from a sanitized save", async () => {
    const invoke = vi.fn().mockResolvedValue({ output_template: DEFAULT_OUTPUT_TEMPLATE });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const result = await settingsStore.save({
      ...createDefaultSettings(), rate_limit: "-1", proxy_url: "file:///tmp",
    });
    expect(result).toMatchObject({ rate_limit: null, proxy_url: null });
    expect(toastStore.items[0]?.message).toBe(t("settings.proxyCleared"));
  });

  it("checks updates only on request, prevents duplicate calls and clears stale results", async () => {
    const release = {
      current_version: "3.0.0", latest_version: "3.1.0", latest_tag: "v3.1.0",
      update_available: true, release_url: "https://example.com/release",
    };
    const invoke = vi.fn()
      .mockResolvedValueOnce({ all_available: true, tools: [] })
      .mockResolvedValueOnce(release)
      .mockRejectedValueOnce({ code: "NETWORK_ERROR", message: "Offline" })
      .mockResolvedValueOnce({ ...release, update_available: false });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    await toolsStore.refresh();
    expect(invoke.mock.calls).toEqual([["get_tools_status", undefined]]);
    const pending = toolsStore.checkAppUpdate();
    expect(toolsStore.checkingAppUpdate).toBe(true);
    await toolsStore.checkAppUpdate();
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(await pending).toEqual(release);
    expect(toolsStore.appUpdate).toEqual(release);
    expect(toolsStore.checkingAppUpdate).toBe(false);
    expect(await toolsStore.checkAppUpdate()).toBeNull();
    expect(toolsStore.appUpdateError).toBe("Offline");
    expect(toolsStore.appUpdate).toBeNull();
    expect(toolsStore.checkingAppUpdate).toBe(false);
    await toolsStore.checkAppUpdate();
    expect(toolsStore.appUpdateError).toBeNull();
    expect(toolsStore.appUpdate?.update_available).toBe(false);
  });

  it("rejects invalid media URLs locally in both interface languages", async () => {
    const invoke = vi.fn();
    setApiTransport({
      invoke,
      createChannel: (onmessage) => ({ onmessage }),
      isRuntimeAvailable: () => true,
    });
    try {
      for (const lang of ["tr", "en"] as const) {
        setLanguage(lang);
        for (const url of ["invalid-url", "https://", "http://bad host", "file:///movie"]) {
          await downloadsStore.fetchInfo(url);
          expect(downloadsStore.fetchError).toBe(t("download.invalidUrl"));
          await downloadsStore.openPlaylistSelector();
          await downloadsStore.startDownload();
        }
      }
      expect(invoke).not.toHaveBeenCalled();
      expect(downloadsStore.validateUrl("https://example.com/şarkı")).toBe(true);
      expect(downloadsStore.fetchError).toBeNull();
    } finally {
      setLanguage("en");
    }
  });

  it("ignores stale metadata and errors when the URL changes mid-request", async () => {
    const pending: Array<{ resolve: (value: unknown) => void; reject: (err: Error) => void }> = [];
    setApiTransport({
      invoke: <T>() => new Promise<T>((resolve, reject) => {
        pending.push({ resolve: (value) => resolve(value as T), reject });
      }),
      createChannel: (onmessage) => ({ onmessage }),
      isRuntimeAvailable: () => true,
    });
    const first = downloadsStore.fetchInfo("https://example.com/first");
    const second = downloadsStore.fetchInfo("https://example.com/second");
    const third = downloadsStore.fetchInfo("https://example.com/third");
    pending[0].reject(new Error("old failure"));
    await first;
    expect(downloadsStore.fetchError).toBeNull();
    expect(downloadsStore.fetchingInfo).toBe(true);
    pending[2].resolve({ title: "current" });
    await third;
    pending[1].resolve({ title: "stale" });
    await second;
    expect(downloadsStore.videoInfo?.title).toBe("current");
    downloadsStore.setUrl("https://example.com/new");
    expect(downloadsStore.videoInfo).toBeNull();
    expect(downloadsStore.fetchingInfo).toBe(false);
  });

  it("does not reopen a dismissed playlist when its request finishes", async () => {
    setApiTransport({
      invoke: async <T>() => [] as T,
      createChannel: (onmessage) => ({ onmessage }),
      isRuntimeAvailable: () => true,
    });
    const loading = downloadsStore.openPlaylistSelector("https://example.com/list");
    expect(uiStore.playlistModal?.loading).toBe(true);
    uiStore.closePlaylistModal();
    await loading;
    expect(uiStore.playlistModal).toBeNull();
  });

  it("waits for startup before saving a cloned cookie selection and merges partial responses", async () => {
    let resolveLoad!: (settings: AppSettings) => void;
    const invoke = vi.fn()
      .mockReturnValueOnce(new Promise<AppSettings>((resolve) => { resolveLoad = resolve; }))
      .mockResolvedValueOnce({ max_history: 30 })
      .mockResolvedValueOnce({});
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });

    const loaded = settingsStore.load().then((settings) => uiStore.applySettingsDefaults(settings));
    const source = { kind: "file" as const, path: "cookies.txt" };
    const saving = uiStore.setCookieSource(source);
    source.path = "changed.txt";
    expect(uiStore.cookieLabel).toBe("cookies.txt");
    expect(invoke).toHaveBeenCalledTimes(1);
    const settings = {
      ...createDefaultSettings(),
      download_path: "D:/Videos",
      custom_tool_paths: { ffmpeg: "D:/Tools/ffmpeg.exe" },
    };
    resolveLoad(settings);
    await loaded;
    expect(await saving).toBe(true);
    const expected = { ...settings, cookie_source: { kind: "file", path: "cookies.txt" } };
    expect(invoke).toHaveBeenCalledWith("save_settings", { settings: expected });
    expect(uiStore.cookieSource).toEqual(expected.cookie_source);
    expect(settingsStore.data).toEqual({ ...expected, max_history: 30 });

    await settingsStore.updatePartial({ language: "tr" });
    expect(settingsStore.data).toEqual({ ...expected, max_history: 30, language: "tr" });
    uiStore.applySettingsDefaults(settingsStore.data);
    expect(uiStore.cookieSource).not.toBe(settingsStore.data.cookie_source);
    expect(await uiStore.setCookieSource({ kind: "none" }, { persist: false })).toBe(true);
    expect(invoke).toHaveBeenCalledTimes(3);
  });

  it("settingsStore loads, saves, syncs theme/accent tokens and EN/TR language", async () => {
    const backendSettings: AppSettings = {
      ...createDefaultSettings(),
      download_path: "D:/Videos",
      theme_mode: "light",
      theme_accent: "#cba6f7",
      language: "tr",
    };

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "get_settings") return backendSettings as T;
        if (cmd === "save_settings") return (args?.settings as AppSettings) as T;
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    await settingsStore.load();
    expect(settingsStore.loaded).toBe(true);
    expect(settingsStore.data.download_path).toBe("D:/Videos");
    expect(document.documentElement.getAttribute("data-theme")).toBe("latte");
    expect(document.documentElement.style.getPropertyValue("--accent")).toBe("#cba6f7");
    expect(getLanguage()).toBe("tr");

    await settingsStore.toggleThemeMode();
    expect(settingsStore.data.theme_mode).toBe("dark");
    expect(document.documentElement.getAttribute("data-theme")).toBe("mocha");
  });

  it("toolsStore inspects tools and deduplicates ffmpeg suite installs in installAllMissing", async () => {
    const installedCalls: string[] = [];
    const report: ToolsStatusReport = {
      managed_bin_dir: "C:/AppData/RPMsMediaTool/bin",
      all_available: false,
      tools: [
        { tool: "yt-dlp", available: false, path: null, source: null, version: null, error: null },
        { tool: "ffmpeg", available: false, path: null, source: null, version: null, error: null },
        { tool: "ffprobe", available: false, path: null, source: null, version: null, error: null },
        { tool: "ffplay", available: false, path: null, source: null, version: null, error: null },
        { tool: "deno", available: true, path: "C:/deno.exe", source: "system_path", version: "2.9.8", error: null },
      ],
    };

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "get_tools_status") return report as T;
        if (cmd === "install_or_update_tool") {
          const tool = String(args?.tool);
          installedCalls.push(tool);
          return {
            tool,
            path: `C:/bin/${tool}.exe`,
            version: "1.0.0",
            release_tag: "v1.0.0",
            sha256: "a".repeat(64),
            installed_binaries: [`C:/bin/${tool}.exe`],
          } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    await toolsStore.refresh();
    expect(toolsStore.missingTools).toHaveLength(4);

    await toolsStore.installAllMissing();
    // ffmpeg, ffprobe, ffplay share a single archive download -> only yt-dlp and ffmpeg invoked!
    expect(installedCalls).toEqual(["yt-dlp", "ffmpeg"]);
  });

  it("downloadsStore streams progress, accumulates speed samples, and handles COOKIE_DB_LOCKED retry", async () => {
    let attempt = 0;

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "list_history") return [] as T;
        if (cmd === "download_media") {
          attempt += 1;
          if (attempt === 1) {
            throw {
              code: "COOKIE_DB_LOCKED",
              message: "COOKIE_DB_LOCKED: chrome (database is locked)",
              details: { browser: "chrome", detail: "database is locked" },
            };
          }
          const ch = args?.onEvent as EventChannelLike<DownloadProgressEvent>;
          ch.onmessage?.({ event: "started", download_id: "dl-1", url: "https://example.com/v" });
          ch.onmessage?.({
            event: "progress",
            download_id: "dl-1",
            percent: 55.5,
            downloaded_bytes: 550_000,
            total_bytes: 1_000_000,
            speed_bytes_per_sec: 512_000,
            speed_text: "500 KiB/s",
            eta_seconds: 1,
            eta_text: "00:01",
            fragment_index: 2,
            fragment_count: 4,
            filename: "clip.mp4",
          });
          ch.onmessage?.({
            event: "post_process",
            download_id: "dl-1",
            stage: "merging",
            postprocessor: "Merger",
            message: "Merging streams",
          });
          ch.onmessage?.({
            event: "log",
            download_id: "dl-1",
            stream: "stderr",
            line: "[Merger] Merging formats",
          });
          return {
            download_id: "dl-1",
            items: [
              {
                title: "Demo Clip",
                url: "https://example.com/v",
                ext: "mp4",
                size_mb: 1.0,
                output_dir: "C:/DL",
                file_path: "C:/DL/Demo Clip.mp4",
              },
            ],
            history_entries: [],
          } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    await uiStore.setCookieSource({ kind: "browser", browser: "chrome" }, { persist: false });
    downloadsStore.setUrl("https://example.com/v");

    // Attempt 1 fails with COOKIE_DB_LOCKED and opens CookieLockedModal with retry callback
    const first = await downloadsStore.startDownload();
    expect(first).toBeNull();
    expect(uiStore.cookieLocked).not.toBeNull();
    expect(uiStore.cookieLocked?.browser).toBe("chrome");

    // Clicking Retry invokes second attempt which succeeds
    await uiStore.cookieLocked?.onRetry?.();
    expect(downloadsStore.status).toBe("completed");
    expect(downloadsStore.percent).toBe(100);
    expect(downloadsStore.speedSamples.length).toBe(1);
    expect(downloadsStore.speedSamples[0].bytesPerSec).toBe(512_000);
    expect(downloadsStore.lastResult?.items[0].title).toBe("Demo Clip");
    expect(logsStore.entries.some((e) => e.message.includes("Merging formats"))).toBe(true);
  });

  it("queueStore handles live QueueEvent stream, reordering, and COOKIE_DB_LOCKED withoutCookies retry", async () => {
    let queueChannel: EventChannelLike<QueueEvent> | null = null;
    const itemA: QueueItem = {
      id: "q1",
      url: "https://example.com/1",
      title: "First",
      options: createDefaultDownloadOptions(undefined, { kind: "browser", browser: "edge" }),
      status: "queued",
      progress_pct: 0,
      sort_order: 0,
      created_at: "2026-07-01T00:00:00Z",
      updated_at: "2026-07-01T00:00:00Z",
    };
    const itemB: QueueItem = {
      ...itemA,
      id: "q2",
      url: "https://example.com/2",
      title: "Second",
      sort_order: 1,
    };

    const initialSnap: QueueSnapshot = {
      post_queue_action: "none",
      waiting_for_space: [], post_queue_countdown: { active: false, waiting: false, action: "none", remaining_seconds: 0, total_seconds: 0 },
      summary: {
        running: false,
        max_concurrent: 2,
        total: 2,
        queued: 2,
        downloading: 0,
        done: 0,
        error: 0,
        cancelled: 0,
        overall_progress_pct: 0,
      },
      items: [itemA, itemB],
      schedule: { active: false },
    };

    const addedRequests: unknown[] = [];
    const removedIds: string[] = [];
    const startSpy = vi.fn();

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "subscribe_queue_events") {
          queueChannel = args?.onEvent as EventChannelLike<QueueEvent>;
          return initialSnap as T;
        }
        if (cmd === "get_queue_snapshot") return initialSnap as T;
        if (cmd === "reorder_queue") return [itemB, itemA] as T;
        if (cmd === "remove_queue_item") {
          removedIds.push(String(args?.itemId));
          return true as T;
        }
        if (cmd === "add_queue_item") {
          addedRequests.push(args?.request);
          return { ...itemA, id: "q1-nocookie" } as T;
        }
        if (cmd === "start_queue") {
          startSpy();
          return { ...initialSnap.summary, running: true } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    await queueStore.init();
    expect(queueStore.items.map((i) => i.id)).toEqual(["q1", "q2"]);

    // Progress event updates telemetry and aggregate speed
    (queueChannel as EventChannelLike<QueueEvent> | null)?.onmessage?.({
      event: "item_progress",
      item_id: "q1",
      percent: 40,
      overall_progress_pct: 20,
      downloaded_bytes: 400_000,
      total_bytes: 1_000_000,
      speed_bytes_per_sec: 1_000_000,
      speed_text: "1.00 MiB/s",
      eta_text: "00:01",
    });
    expect(queueStore.items[0].progress_pct).toBe(40);
    expect(queueStore.aggregateSpeedBytesPerSec).toBe(1_000_000);

    // Move item down calls reorder_queue with swapped IDs
    await queueStore.moveItem("q1", "down");
    expect(queueStore.items.map((i) => i.id)).toEqual(["q2", "q1"]);

    // COOKIE_DB_LOCKED on queued item triggers CookieLockedModal; retrying without cookies replaces cookie_source with none
    (queueChannel as EventChannelLike<QueueEvent> | null)?.onmessage?.({
      event: "item_status_changed",
      item_id: "q1",
      status: "error",
      progress_pct: 0,
      error_code: "COOKIE_DB_LOCKED",
      error_msg: "Edge locked",
      overall_progress_pct: 0,
    });
    expect(uiStore.cookieLocked?.browser).toBe("edge");

    await uiStore.cookieLocked?.onRetry?.({ withoutCookies: true });
    expect(removedIds).toEqual(["q1"]);
    expect(addedRequests).toHaveLength(1);
    const reAdded = addedRequests[0] as { options: { cookie_source: { kind: string } } };
    expect(reAdded.options.cookie_source.kind).toBe("none");
    expect(startSpy).toHaveBeenCalledTimes(1);
  });

  it("transcriptsStore handles batch queueing, preview/search, and standalone transcript Channel events", async () => {
    const snap: TranscriptQueueSnapshot = {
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
    const batchSubmitted: unknown[] = [];

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "subscribe_transcript_events" || cmd === "get_transcript_queue_snapshot") {
          return snap as T;
        }
        if (cmd === "add_transcript_queue_items") {
          batchSubmitted.push(...(args?.requests as unknown[]));
          return [
            {
              id: "tq1",
              url: "https://youtube.com/@c1",
              request: (args?.requests as { request: unknown }[])[0].request,
              status: "queued",
              sort_order: 0,
              created_at: "",
              updated_at: "",
            },
          ] as T;
        }
        if (cmd === "run_transcript") {
          const req = args?.request as { job_id?: string | null };
          const ch = args?.onEvent as EventChannelLike<TranscriptEvent>;
          // Match real Rust TranscriptQueueManager::run_single, which ALWAYS tags events with Some(job_id).
          ch.onmessage?.({
            event: "item_progress",
            item_id: req.job_id ?? "tr-job",
            progress: {
              index: 1,
              total: 2,
              global_index: 1,
              video_id: "v1",
              title: "Episode 1",
              action: "process",
              message: "Saved",
            },
          });
          ch.onmessage?.({
            event: "item_log",
            item_id: req.job_id ?? "tr-job",
            line: "[1/2] #1 Episode 1: Saved",
          });
          return {
            channel_url: "https://youtube.com/@c1",
            channel_name: "C1",
            total_channel_videos: 2,
            total_videos: 2,
            start_index: null,
            end_index: null,
            max_videos: null,
            languages: ["en"],
            manual_only: false,
            auto_fallback: true,
            keep_cues: false,
            dry_run: false,
            forced: false,
            retries: 3,
            output_format: "both",
            timestamps: true,
            metadata_only: false,
            progress_interval: 10,
            output_path: "C:/Transcripts/c1",
            processed_count: 2,
            skipped_count: 0,
          } as T;
        }
        if (cmd === "list_transcript_jobs") return [] as T;
        if (cmd === "list_transcript_files") {
          return [
            {
              path: "C:/Transcripts/c1/md/001.md",
              relative_path: "c1/md/001.md",
              file_name: "001.md",
              basename: "001",
              format: "md",
              channel_slug: "c1",
              index: 1,
              video_id: "v1",
              title: "Episode 1",
              timestamps: true,
              size_bytes: 512,
            },
          ] as T;
        }
        if (cmd === "search_transcripts") {
          return {
            root_dir: "C:/Transcripts",
            query: "rust",
            case_sensitive: false,
            files_scanned: 1,
            total_matches: 1,
            hits: [],
          } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    await transcriptsStore.init();
    transcriptsStore.request.output_dir = "C:/Transcripts";
    transcriptsStore.request.url = "https://youtube.com/@c1";
    transcriptsStore.request.timestamps = true;

    const report = await transcriptsStore.runSingle();
    expect(report?.channel_name).toBe("C1");
    expect(transcriptsStore.singleProgress?.video_id).toBe("v1");
    expect(transcriptsStore.recentLines).toEqual(["[1/2] #1 Episode 1: Saved"]);
    expect(Object.keys(transcriptsStore.queueProgress)).toHaveLength(0);

    await transcriptsStore.addBatchUrlsToQueue("# comment\nhttps://youtube.com/@c1\n\nhttps://youtube.com/@c2");
    expect(batchSubmitted).toHaveLength(2);

    await transcriptsStore.jumpToPreviewFolder("C:/Transcripts");
    expect(transcriptsStore.activeTab).toBe("preview");
    expect(transcriptsStore.previewFiles).toHaveLength(1);

    transcriptsStore.dirSearchQuery = "rust";
    const searchRes = await transcriptsStore.searchDirectory();
    expect(searchRes?.files_scanned).toBe(1);
  });

  it("logsStore filters by level/source/search and toastStore evicts beyond max cap", () => {
    logsStore.append("download", "info", "Started mp4");
    logsStore.append("queue", "error", "Network timeout");
    logsStore.appendStreamLine("download", "stderr", "[ffmpeg] muxing");

    expect(logsStore.errorCount).toBe(1);
    logsStore.levelFilter = "error";
    expect(logsStore.filteredEntries).toHaveLength(1);
    logsStore.levelFilter = "all";
    logsStore.sourceFilter = "download";
    expect(logsStore.filteredEntries).toHaveLength(2);
    logsStore.searchQuery = "muxing";
    expect(logsStore.filteredEntries).toHaveLength(1);

    for (let i = 0; i < 8; i += 1) {
      toastStore.info(`Toast ${i}`, { durationMs: 0 });
    }
    expect(toastStore.items).toHaveLength(5);
    expect(toastStore.items[0].message).toBe("Toast 3");
  });

  it("transcriptsStore.runSingle opens CookieLockedModal when Rust emits item_failed with job_id + COOKIE_DB_LOCKED", async () => {
    let attempts = 0;
    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "list_transcript_jobs") return [] as T;
        if (cmd === "run_transcript") {
          attempts += 1;
          const req = args?.request as { job_id?: string | null };
          const ch = args?.onEvent as EventChannelLike<TranscriptEvent>;
          if (attempts === 1) {
            ch.onmessage?.({
              event: "item_failed",
              item_id: req.job_id ?? "job-1",
              error_code: "COOKIE_DB_LOCKED",
              error_msg: "COOKIE_DB_LOCKED: chrome (database is locked)",
            });
            throw {
              code: "COOKIE_DB_LOCKED",
              message: "COOKIE_DB_LOCKED: chrome (database is locked)",
              details: { browser: "chrome", detail: "database is locked" },
            };
          }
          return {
            channel_url: "https://youtube.com/@c1",
            channel_name: "RecoveredChannel",
            total_channel_videos: 1,
            total_videos: 1,
            start_index: null,
            end_index: null,
            max_videos: null,
            languages: ["en"],
            manual_only: false,
            auto_fallback: true,
            keep_cues: false,
            dry_run: false,
            forced: false,
            retries: 3,
            output_format: "both",
            timestamps: false,
            metadata_only: false,
            progress_interval: 10,
            output_path: "C:/Transcripts/c1",
            processed_count: 1,
            skipped_count: 0,
          } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    await uiStore.setCookieSource({ kind: "browser", browser: "chrome" }, { persist: false });
    transcriptsStore.request.output_dir = "C:/Transcripts";
    transcriptsStore.request.url = "https://youtube.com/@c1";

    const first = await transcriptsStore.runSingle();
    expect(first).toBeNull();
    expect(uiStore.cookieLocked).not.toBeNull();
    expect(uiStore.cookieLocked?.browser).toBe("chrome");

    await uiStore.cookieLocked?.onRetry?.();
    expect(attempts).toBe(2);
    expect(transcriptsStore.lastReport?.channel_name).toBe("RecoveredChannel");
  });

  it("downloadsStore does not lock Cancel button when cancel_download returns false during startup and retries on started", async () => {
    const cancelCalls: string[] = [];
    let emitEvent: ((e: DownloadProgressEvent) => void) | null = null;
    let rejectDownload!: (err: unknown) => void;

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "download_media") {
          const ch = args?.onEvent as EventChannelLike<DownloadProgressEvent>;
          emitEvent = ch.onmessage;
          return new Promise<T>((_resolve, reject) => {
            rejectDownload = reject;
          });
        }
        if (cmd === "cancel_download") {
          cancelCalls.push(String(args?.downloadId));
          return (cancelCalls.length > 1) as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    downloadsStore.setUrl("https://example.com/v1");
    const dlPromise = downloadsStore.startDownload();
    expect(downloadsStore.status).toBe("starting");

    // First cancel arrives before active_downloads registration -> returns false, must NOT lock cancelling=true
    const firstCancel = await downloadsStore.cancelActiveDownload();
    expect(firstCancel).toBe(false);
    expect(downloadsStore.cancelling).toBe(false);

    // When started arrives, deferred cancel triggers automatically
    (emitEvent as ((e: DownloadProgressEvent) => void) | null)?.({
      event: "started",
      download_id: downloadsStore.activeDownloadId ?? "dl-1",
      url: "https://example.com/v1",
    });

    await vi.waitFor(() => {
      expect(cancelCalls.length).toBe(2);
    });

    rejectDownload({ code: "CANCELLED", message: "Operation cancelled" });
    await dlPromise;
    expect(downloadsStore.status).toBe("cancelled");
    expect(downloadsStore.cancelling).toBe(false);
  });

  const historyRow = { id: "clip", title: "Clip", url: "https://example.org/clip", ext: "mp4",
    size_mb: 1, output_dir: "D:/", file_path: "D:/clip.mp4", created_at: "2026-01-01" };

  it("loads history without waiting for file checks and ignores an older check for the same id", async () => {
    let resolveOld!: (ids: string[]) => void;
    const old = new Promise<string[]>((resolve) => { resolveOld = resolve; });
    const invoke = vi.fn().mockResolvedValueOnce([historyRow]).mockReturnValueOnce(old)
      .mockResolvedValueOnce([historyRow]).mockResolvedValueOnce([historyRow.id])
      .mockResolvedValueOnce([historyRow]).mockRejectedValueOnce(new Error("check failed"));
    setApiTransport({ invoke, createChannel: onmessage => ({ onmessage }), isRuntimeAvailable: () => true });
    await historyStore.refresh();
    expect(historyStore.loading).toBe(false);
    expect(historyStore.entries).toEqual([historyRow]);
    expect(invoke).toHaveBeenCalledWith("check_history_files", { ids: [historyRow.id] });
    await historyStore.refresh("clip");
    await vi.waitFor(() => expect(historyStore.missingIds.has(historyRow.id)).toBe(true));
    resolveOld([]);
    await old;
    await historyStore.refresh();
    await vi.waitFor(() => expect(logsStore.entries.at(-1)?.message).toContain("check failed"));
    expect(historyStore.missingIds.has(historyRow.id)).toBe(true);
    expect(toastStore.items).toHaveLength(0);
    expect(historyStore.error).toBeNull();
  });

  it("keeps history on cancellation or error and removes a row once on success", async () => {
    const invoke = vi.fn().mockRejectedValueOnce({ code: "CANCELLED", message: "Cancelled" })
      .mockRejectedValueOnce({ code: "IO_ERROR", message: "File in use" }).mockResolvedValueOnce(true);
    setApiTransport({ invoke, createChannel: onmessage => ({ onmessage }), isRuntimeAvailable: () => true });
    historyStore.entries = [historyRow, { ...historyRow, id: "other", file_path: null }];
    await historyStore.remove(historyRow, true);
    expect(toastStore.items).toHaveLength(0);
    expect(historyStore.entries).toHaveLength(2);
    await historyStore.remove(historyRow, true);
    expect(toastStore.items[0]).toMatchObject({ variant: "error", message: "File in use" });
    expect(historyStore.entries).toHaveLength(2);
    historyStore.missingIds.add(historyRow.id);
    await Promise.all([historyStore.remove(historyRow, false), historyStore.remove(historyRow, false)]);
    expect(invoke).toHaveBeenCalledTimes(3);
    expect(invoke).toHaveBeenLastCalledWith("remove_history_entry", { id: historyRow.id, trashFile: false });
    expect(historyStore.entries.map(row => row.id)).toEqual(["other"]);
    expect(historyStore.missingIds.size).toBe(0);
    expect(toastStore.items.at(-1)?.variant).toBe("success");
  });

  it("historyStore discards stale out-of-order search responses", async () => {
    let resolveSlow!: (rows: unknown) => void;
    let resolveFast!: (rows: unknown) => void;

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "list_history") {
          if (args?.query === "a") {
            return new Promise<T>((resolve) => {
              resolveSlow = resolve as (rows: unknown) => void;
            });
          }
          return new Promise<T>((resolve) => {
            resolveFast = resolve as (rows: unknown) => void;
          });
        }
        return [] as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    const slowReq = historyStore.refresh("a");
    const fastReq = historyStore.refresh("abc");

    resolveFast([
      {
        id: "new",
        title: "ABC Result",
        url: "https://example.com/abc",
        ext: "mp4",
        size_mb: 1,
        output_dir: "C:/DL",
        file_path: null,
        created_at: "2026-07-01T00:00:00Z",
      },
    ]);
    await fastReq;
    expect(historyStore.entries.map((e) => e.id)).toEqual(["new"]);

    // Older slow response resolves later -> must NOT clobber newer results
    resolveSlow([
      {
        id: "old",
        title: "Stale A Result",
        url: "https://example.com/a",
        ext: "mp4",
        size_mb: 1,
        output_dir: "C:/DL",
        file_path: null,
        created_at: "2026-07-01T00:00:00Z",
      },
    ]);
    await slowReq;
    expect(historyStore.entries.map((e) => e.id)).toEqual(["new"]);
  });

  it("logsStore tracks errorCount incrementally across MAX_LOG_ENTRIES eviction and clear", () => {
    logsStore.append("download", "error", "early error 1");
    logsStore.append("queue", "error", "early error 2");
    expect(logsStore.errorCount).toBe(2);

    // Fill up to 2000 entries with non-error lines
    for (let i = 0; i < 1998; i += 1) {
      logsStore.append("download", "stdout", `line-${i}`);
    }
    expect(logsStore.entries).toHaveLength(2000);
    expect(logsStore.errorCount).toBe(2);

    // Pushing 1 more non-error evicts "early error 1"
    logsStore.append("download", "stdout", "overflow-1");
    expect(logsStore.entries).toHaveLength(2000);
    expect(logsStore.errorCount).toBe(1);

    // Pushing 1 error evicts "early error 2" and adds the new error -> net 1
    logsStore.append("transcript", "error", "late error");
    expect(logsStore.entries).toHaveLength(2000);
    expect(logsStore.errorCount).toBe(1);

    logsStore.clear();
    expect(logsStore.entries).toHaveLength(0);
    expect(logsStore.errorCount).toBe(0);
  });
});
