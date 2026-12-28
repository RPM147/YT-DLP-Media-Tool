import { flushSync, mount, unmount } from "svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "../App.svelte";
import {
  createDefaultDownloadOptions,
  createDefaultSettings,
  resetApiTransport,
  resetNativeBridge,
  setApiTransport,
  setNativeBridge,
  type EventChannelLike,
} from "../lib/api";
import { setLanguage } from "../lib/i18n/index.svelte";
import { speechStore } from "../lib/stores/speech.svelte";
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
  watchesStore,
} from "../lib/stores";
import HistoryPage from "./HistoryPage.svelte";
import DownloadPage from "./DownloadPage.svelte";
import LogsPage from "./LogsPage.svelte";
import StudioPage from "./StudioPage.svelte";
import { formatTranscriptForLlm, getBuiltinPromptRecipes } from "../lib/utils/transcriptLlm";
import PlayerPage from "./PlayerPage.svelte";
import QueuePage from "./QueuePage.svelte";
import SearchPage from "./SearchPage.svelte";
import TranscriptPage from "./TranscriptPage.svelte";

function drag(type: string, target: EventTarget = window, files: File[] = [], plain = "", uri = "") {
  const event = new Event(type, { bubbles: true, cancelable: true });
  const types = [files.length && "Files", plain && "text/plain", uri && "text/uri-list"].filter(Boolean);
  Object.defineProperty(event, "dataTransfer", { value: {
    files, types, getData: (mime: string) => mime === "text/uri-list" ? uri : plain,
  } });
  target.dispatchEvent(event);
  return event;
}

function dropPaths(paths: string[]) {
  return drag("drop", window, paths.map((path) => new File([], path)));
}

function resetAll() {
  clipboardStore.reset();
  downloadsStore.reset();
  queueStore.reset();
  transcriptsStore.reset();
  watchesStore.reset();
  historyStore.reset();
  toolsStore.reset();
  studioStore.reset();
  speechStore.status = null;
  speechStore.error = "";
  settingsStore.reset();
  uiStore.reset();
  logsStore.reset();
  toastStore.clear();
  resetApiTransport();
  resetNativeBridge();
  setLanguage("en");
  document.body.innerHTML = "";
}

describe("7 Main Pages & Global Drag-and-Drop Workflows", () => {
  beforeEach(() => {
    resetAll();
    // jsdom has no canvas renderer. SpeedGraph drawing has separate component tests.
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  });

  afterEach(() => {
    resetAll();
  });

  it("pages long transcripts, resets per file and immediately highlights distant matches", async () => {
    const body = Array.from({ length: 805 }, (_, i) => i === 804 ? "🌎İzmir" : "row-" + (i + 1)).join("\r\n");
    const file = { path: "a.txt", file_name: "a.txt", basename: "a", title: "A",
      relative_path: "a.txt", format: "txt", timestamps: false, size_bytes: body.length };
    const preview = { file, content: body, body, frontmatter: {}, line_count: 805, word_count: 805,
      truncated: false, matches: [], total_matches: 0 };
    transcriptsStore.activeTab = "preview";
    transcriptsStore.previewResult = preview;
    const comp = mount(TranscriptPage, { target: document.body });
    flushSync();
    const lines = () => document.querySelectorAll(".whitespace-pre-wrap");
    expect(lines()).toHaveLength(400);
    expect(lines()[399].textContent?.trim()).toBe("row-400");
    action("Show more lines").click();
    flushSync();
    expect(lines()).toHaveLength(800);
    action("Show all lines").click();
    flushSync();
    expect(lines()).toHaveLength(805);
    transcriptsStore.previewResult = { ...preview, file: { ...file, path: "b.txt" } };
    flushSync();
    expect(lines()).toHaveLength(400);
    transcriptsStore.previewResult = { ...preview, query: "izmir", total_matches: 1, matches: [
      { line_number: 805, column_start: 1, column_end: 6, line_text: "🌎İzmir", snippet: "🌎İzmir" },
    ] };
    flushSync();
    expect(lines()).toHaveLength(805);
    expect(lines()[804].querySelector("mark")?.textContent).toBe("İzmir");
    transcriptsStore.previewResult = { ...preview, body: "a\n".repeat(399) + "b", line_count: 400 };
    flushSync();
    expect(lines()).toHaveLength(400);
    expect(document.body.textContent).not.toContain("Show more lines");
    await unmount(comp);
  });

  const media = {
    path: "C:/demo.mkv", file_name: "demo.mkv", extension: "mkv", size_bytes: 1000,
    duration_seconds: 600, has_video: true, has_audio: true, width: 1920, height: 1080,
    video_codec: "h264", audio_codec: "aac",
    chapters: [{ title: "Intro", start_time: 0, end_time: 20 }, { title: "Lecture", start_time: 20, end_time: 600 }],
  };
  const row = { id: "1", title: "Demo", url: "https://example.org", ext: "mkv", size_mb: 1,
    output_dir: "C:/", file_path: media.path, created_at: "2026-12-16T00:00:00Z" };

  function action(text: string) {
    const button = Array.from(document.querySelectorAll("button")).find((b) => b.textContent?.trim() === text);
    if (!button) throw new Error("Missing button " + text);
    return button;
  }

  function mountReader() {
    const body = "[00:10] 🎬 İzmir\n[00:30] Second";
    transcriptsStore.activeTab = "preview";
    transcriptsStore.selectedFilePath = "a.txt";
    transcriptsStore.previewResult = {
      file: { path: "a.txt", file_name: "a.txt", basename: "a", title: "A", relative_path: "a.txt",
        format: "txt", timestamps: true, size_bytes: body.length },
      content: body, body, frontmatter: { url: row.url }, line_count: 2, word_count: 3, truncated: false,
      query: "İzmir", total_matches: 1, matches: [
        { line_number: 1, column_start: 10, column_end: 15, line_text: body, snippet: "İzmir" },
      ],
    };
    const page = mount(TranscriptPage, { target: document.body });
    flushSync();
    return page;
  }

  it("opens a loaded transcript from the palette and carries its timestamp across page mounts", async () => {
    const file = { path: "demo.txt", file_name: "demo.txt", basename: "demo", title: "Demo lecture",
      relative_path: "demo.txt", format: "txt", timestamps: true, size_bytes: 42, url: row.url };
    const body = "[01:23] Intro";
    const invoke = vi.fn().mockResolvedValueOnce({ file, body, content: body, frontmatter: {},
      matches: [], total_matches: 0, truncated: false, word_count: 1, line_count: 1 })
      .mockResolvedValueOnce({ title: "Demo", webpage_url: row.url, html5_compatible: false });
    setApiTransport({ invoke, createChannel: onmessage => ({ onmessage }), isRuntimeAvailable: () => false });
    const app = mount(App, { target: document.body });
    transcriptsStore.previewFiles = [file];
    uiStore.openCommandPalette();
    flushSync();
    action("Demo lecture").click();
    await vi.waitFor(() => expect(action("[01:23]").disabled).toBe(false));
    action("[01:23]").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("Starts at 01:23"));
    expect(invoke).toHaveBeenCalledWith("resolve_player_preview", expect.objectContaining({ url: row.url }));
    await unmount(app);
  });

  it("shows the localized proxy warning without creating a media element or suggesting unsupported playback", async () => {
    const invoke = vi.fn().mockResolvedValue({
      title: "Demo", webpage_url: row.url, html5_compatible: false, preview_stream: null,
      ffplay_stream_url: "https://cdn.example/demo.mp4", recommend_ffplay: false,
      warning_code: "PROXY_PREVIEW_DISABLED", warning_message: "fallback",
    });
    setApiTransport({ invoke, createChannel: onmessage => ({ onmessage }), isRuntimeAvailable: () => true });
    uiStore.sendToPlayer(row.url, true, 10);
    const page = mount(PlayerPage, { target: document.body });
    await vi.waitFor(() => expect(document.querySelector('[role="alert"]')?.textContent)
      .toContain("Embedded preview is off while a proxy is set"));
    expect(document.querySelector("video,audio")).toBeNull();
    expect(document.querySelector('[role="alert"] button')).toBeNull();
    expect(invoke).toHaveBeenCalledTimes(1);
    await unmount(page);
  });

  it.each(["progressive", "audio_only"])("seeks %s from the reader and passes the offset to ffplay", async kind => {
    const reader = mountReader();
    expect(document.querySelector("mark")?.textContent).toBe("İzmir");
    action("[00:10]").click();
    expect(uiStore.activePage).toBe("player");
    await unmount(reader);
    const stream = "https://cdn.example/demo.mp4";
    const invoke = vi.fn().mockResolvedValue({ title: "Demo", webpage_url: row.url, html5_compatible: true,
      preview_stream: { kind, url: stream }, ffplay_stream_url: stream, window_title: "Demo" });
    setApiTransport({ invoke, createChannel: onmessage => ({ onmessage }), isRuntimeAvailable: () => true });
    const page = mount(PlayerPage, { target: document.body });
    await vi.waitFor(() => expect(document.querySelector("video,audio")).toBeTruthy());
    const el = document.querySelector<HTMLMediaElement>("video,audio")!;
    Object.defineProperty(el, "duration", { value: 60 });
    el.dispatchEvent(new Event("loadedmetadata"));
    expect(el.currentTime).toBe(10);
    expect(document.body.textContent).toContain("Starts at 00:10");
    uiStore.sendToPlayer(row.url, true, 70);
    flushSync();
    expect(el.currentTime).toBe(60);
    uiStore.sendToPlayer(row.url, true, 20);
    flushSync();
    expect(el.currentTime).toBe(20);
    expect(invoke).toHaveBeenCalledTimes(1);
    action("Open in ffplay").click();
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith("launch_ffplay",
      expect.objectContaining({ startSeconds: 20, target: stream })));
    document.querySelector<HTMLButtonElement>('button[aria-label="Clear"]')!.click();
    flushSync();
    expect(document.body.textContent).not.toContain("Starts at");
    expect(el.currentTime).toBe(0);
    await unmount(page);
  });

  it("normalizes reversed A/B markers, hands off to Download or Studio and resets on file change", async () => {
    const page = mountReader();
    const pickFile = vi.fn().mockResolvedValue("C:/picked.mp4");
    setNativeBridge({ pickFile });
    action("[00:30]").parentElement!.querySelectorAll("button")[1].click();
    action("B").click();
    flushSync();
    expect(document.body.textContent).toContain("00:10 → 00:30");
    action("Download Clip").click();
    expect(uiStore.activePage).toBe("download");
    expect(downloadsStore.options).toMatchObject({ url: row.url, start_time: "00:10", end_time: "00:30" });
    historyStore.entries = [row];
    action("Cut in Studio").click();
    expect(pickFile).not.toHaveBeenCalled();
    expect(uiStore.consumePendingStudioRequest()).toEqual({ path: row.file_path, tab: "trim", startSeconds: 10, endSeconds: 30 });
    historyStore.entries = [];
    action("Cut in Studio").click();
    await vi.waitFor(() => expect(uiStore.pendingStudioRequest?.path).toBe("C:/picked.mp4"));
    transcriptsStore.selectedFilePath = "b.txt";
    flushSync();
    expect(document.body.textContent).not.toContain("Download Clip");
    await unmount(page);
  });

  it("shows a routing banner with one-click undo", async () => {
    settingsStore.data.routing_rules = [{ id: "r", enabled: true, name: "Shows", host_pattern: "example.org",
      output_dir: "D:/Shows", preset_id: "builtin-podcast-mp3" }];
    const original = downloadsStore.options.output_dir;
    downloadsStore.setUrl(row.url);
    const page = mount(DownloadPage, { target: document.body });
    flushSync();
    const banner = action("Undo").parentElement!;
    expect(banner.textContent).toContain("Shows");
    expect(banner.textContent).toContain("D:/Shows");
    expect(banner.textContent).toContain("Podcast MP3");
    action("Undo").click();
    flushSync();
    expect(banner.isConnected).toBe(false);
    expect(downloadsStore.options.output_dir).toBe(original);
    await unmount(page);
  });

  function change(selector: string, value: string) {
    const el = document.querySelector<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>(selector)!;
    el.value = value;
    el.dispatchEvent(new Event(el.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
    flushSync();
  }

  it("refreshes speech settings on opening Subtitles and allows audio-only creation", async () => {
    const invoke = vi.fn().mockResolvedValueOnce({ models: [], runtime_missing: [] })
      .mockResolvedValue({ models: [{ installed: true }], runtime_missing: [] });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const page = mount(StudioPage, { target: document.body });
    const create = () => action("Create from speech");
    action("Subtitles").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("Download a speech model"));
    expect(create().disabled).toBe(true);
    action("Settings → Transcripts").click();
    expect(uiStore.settingsTab).toBe("transcripts");
    action("Chapter Splitter").click();
    flushSync();
    action("Subtitles").click();
    await vi.waitFor(() => expect(speechStore.hasModel).toBe(true));
    expect(invoke.mock.calls.map(([cmd]) => cmd)).toEqual(["get_speech_status", "get_speech_status"]);
    expect(create().disabled).toBe(true);
    studioStore.probeInfo = { ...media, has_audio: false };
    flushSync();
    expect(create().disabled).toBe(true);
    studioStore.probeInfo = { ...media, has_video: false };
    flushSync();
    expect(create().disabled).toBe(false);
    expect(action("Apply Subtitles").disabled).toBe(true);
    speechStore.status!.runtime_missing = ["VCOMP140.dll"];
    flushSync();
    expect(create().disabled).toBe(true);
    expect(document.body.textContent).toContain("VCOMP140.dll");
    await unmount(page);
  });

  it("selects the generated SRT for the same source, preserves edits and localizes silence", async () => {
    const output = { path: "C:/demo.tr (2).srt", file_name: "demo.tr (2).srt", size_bytes: 10 };
    const result = { kind: "subtitle_create", detected_language: "tr", input_path: media.path,
      outputs: [output], input_size_bytes: 1000, total_output_bytes: 10, output_dir: "C:/" };
    const invoke = vi.fn().mockResolvedValueOnce({ models: [{ installed: true }], runtime_missing: [] })
      .mockResolvedValue(result);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    studioStore.sourcePath = media.path;
    studioStore.probeInfo = media;
    studioStore.activeTab = "subtitles";
    studioStore.subtitleOutputName = "film";
    studioStore.subtitleMode = "hard";
    const page = mount(StudioPage, { target: document.body });
    await vi.waitFor(() => expect(action("Create from speech").disabled).toBe(false));
    action("Create from speech").click();
    flushSync();
    expect(action("Create from speech").disabled).toBe(true);
    const [cmd, { request, onEvent }] = invoke.mock.calls.at(-1)!;
    expect(cmd).toBe("run_studio_create_subtitles");
    expect(request).toEqual({ input_path: media.path, job_id: studioStore.activeJobId });
    for (const [stage, label] of [["subtitle_wait", "Waiting for another recognition"],
      ["subtitle_create", "Creating subtitles from speech"]]) {
      onEvent.onmessage({ event: "progress", job_id: request.job_id, stage, percent: 0 });
      flushSync();
      expect(document.body.textContent).toContain(label);
    }
    onEvent.onmessage({ event: "completed", job_id: request.job_id, result });
    flushSync();
    expect(studioStore.subtitlePath).toBe(output.path);
    expect(studioStore.subtitleLanguage).toBe("tr");
    expect(studioStore.subtitleMode).toBe("hard");
    expect(studioStore.subtitleOutputName).toBe("film");
    expect(action("Apply Subtitles").disabled).toBe(false);
    studioStore.subtitleLanguage = "eng";
    await studioStore.runCreateSubtitles();
    expect(studioStore.subtitleLanguage).toBe("eng");
    studioStore.subtitleLanguage = "";
    invoke.mockResolvedValueOnce({ ...result, detected_language: "tr-TR" });
    await studioStore.runCreateSubtitles();
    expect(studioStore.subtitleLanguage).toBe("");
    const pending = studioStore.runCreateSubtitles();
    studioStore.sourcePath = "C:/other.mp4";
    studioStore.subtitlePath = "other.srt";
    await pending;
    expect(studioStore.subtitlePath).toBe("other.srt");
    expect(studioStore.subtitleLanguage).toBe("");
    setLanguage("tr");
    invoke.mockRejectedValueOnce({ code: "VALIDATION_ERROR", message: "Validation error: No speech was detected" });
    await studioStore.runCreateSubtitles();
    flushSync();
    expect(document.querySelector('[role="alert"]')?.textContent).toContain("Konuşma algılanmadı");
    expect(document.body.textContent).not.toContain("No speech was detected");
    await unmount(page);
  });

  it("edits a handed-off range across the six Studio tabs and sends the chosen export options", async () => {
    const invoke = vi.fn().mockImplementation(async (cmd, args) => {
      if (cmd === "probe_media_file") return media;
      if (cmd === "get_speech_status") return { models: [], runtime_missing: [] };
      return { job_id: args.request.job_id, outputs: [], input_size_bytes: 100, total_output_bytes: 50 };
    });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const pickFile = vi.fn().mockResolvedValue("C:/captions.vtt");
    setNativeBridge({ pickFile });
    uiStore.sendToStudio(media.path, "trim", { startSeconds: 2.5, endSeconds: 17 });
    const comp = mount(StudioPage, { target: document.body });
    await vi.waitFor(() => expect(document.body.textContent).toContain("Visual Trimmer"));
    for (const tab of ["Chapter Splitter", "Trim / GIF / Frame", "Audio / Normalize",
      "Subtitles", "Target Size Compressor", "Merge"]) expect(action(tab)).toBeDefined();
    const click = (label: string) => { action(label).click(); flushSync(); };
    const run = async (label: string, command: string) => {
      expect(action(label).disabled).toBe(false);
      click(label);
      await vi.waitFor(() => expect(studioStore.isActive).toBe(false));
      flushSync();
      expect(invoke.mock.calls.at(-1)![0]).toBe(command);
      return invoke.mock.calls.at(-1)![1].request;
    };
    expect(studioStore.trimStartTime).toBe("00:02.5");
    click("GIF");
    change('input[min="5"]', "18");
    expect(await run("Export Clip", "run_studio_trim_clip")).toMatchObject({
      mode: "gif", start_seconds: 2.5, end_seconds: 17, gif_fps: 18,
    });
    click("WebP");
    expect(document.body.textContent).toContain("120 seconds");
    click("Snapshot");
    change("select", "jpg");
    expect(await run("Save Frame", "run_studio_trim_clip")).toMatchObject({
      mode: "snapshot", start_seconds: 2.5, snapshot_format: "jpg", end_seconds: undefined,
    });
    click("Audio / Normalize");
    expect(Array.from(document.querySelector("select")!.options, o => o.textContent?.trim()))
      .toEqual(["MP3", "Opus", "FLAC", "M4A", "WAV"]);
    change("select", "flac");
    expect(document.querySelectorAll("select")[1].disabled).toBe(true);
    for (const box of document.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')) box.click();
    flushSync();
    click("-16 LUFS");
    change('input[min="-24"]', "-19");
    expect(await run("Extract Audio", "run_studio_audio_extract")).toMatchObject({
      format: "flac", normalize_loudness: true, target_lufs: -19, start_seconds: 2.5, end_seconds: 17,
    });
    click("Subtitles");
    click("Choose Subtitles");
    await vi.waitFor(() => expect(document.body.textContent).toContain("C:/captions.vtt"));
    expect(pickFile.mock.calls[0][1][0].extensions).toEqual(["srt", "vtt", "ass"]);
    click("Hardsub");
    change('input[maxlength="3"]', "tur");
    expect(await run("Apply Subtitles", "run_studio_subtitles")).toMatchObject({
      mode: "hard", language: "tur", subtitle_path: "C:/captions.vtt",
    });
    click("Merge");
    click("Add Current File");
    await vi.waitFor(() => expect(studioStore.mergeClips).toHaveLength(1));
    await unmount(comp);
  });

  it("merges without a primary file, showing compatibility and switching to re-encode", async () => {
    const pickFiles = vi.fn().mockResolvedValue(["a.mp4", "b.mp4", "c.mp4"]);
    setNativeBridge({ pickFiles });
    const invoke = vi.fn().mockImplementation(async (cmd, { path }) => cmd === "probe_media_file"
      ? { ...media, path, file_name: path, width: path === "c.mp4" ? 1280 : 1920 }
      : { outputs: [], input_size_bytes: 100, total_output_bytes: 80 });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const comp = mount(StudioPage, { target: document.body });
    flushSync();
    action("Merge").click();
    flushSync();
    expect(action("Merge Clips").disabled).toBe(true);
    action("Add Clips").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("Re-encode Recommended"));
    expect(pickFiles.mock.calls[0][1][0].extensions).toContain("mp4");
    expect(studioStore.probeInfo).toBeNull();
    action("Move Down").click();
    action("Switch to Re-encode").click();
    flushSync();
    action("Merge Clips").click();
    await vi.waitFor(() => expect(studioStore.status).toBe("completed"));
    expect(invoke.mock.calls.at(-1)![1].request).toMatchObject({
      mode: "reencode", input_paths: ["b.mp4", "a.mp4", "c.mp4"],
    });
    const removes = Array.from(document.querySelectorAll<HTMLButtonElement>("ol button")).filter(b => b.textContent?.trim() === "Remove");
    removes[2].click();
    flushSync();
    expect(document.body.textContent).toContain("Lossless Safe");
    action("Clear").click();
    flushSync();
    expect(action("Merge Clips").disabled).toBe(true);
    await unmount(comp);
  });

  it("probes a file from Browse, splits selected chapters and opens the resulting files", async () => {
    const pickFile = vi.fn().mockResolvedValue(media.path);
    const openLocalPath = vi.fn(), revealInFolder = vi.fn();
    setNativeBridge({ pickFile, openLocalPath, revealInFolder, pickDirectory: async () => "C:/out" });
    let finish!: (result: unknown) => void;
    const invoke = vi.fn().mockResolvedValueOnce(media)
      .mockReturnValueOnce(new Promise((resolve) => finish = resolve));
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const comp = mount(StudioPage, { target: document.body });
    flushSync();
    action("Browse Media").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("1920×1080"));
    expect(invoke).toHaveBeenCalledWith("probe_media_file", { path: media.path });
    expect(pickFile.mock.calls[0][1][0].extensions).toContain("mkv");
    action("Clear").click();
    flushSync();
    expect(action("Split Selected Chapters").disabled).toBe(true);
    action("Select All").click();
    flushSync();
    document.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
    action("Browse").click();
    await vi.waitFor(() => expect(studioStore.splitOutputDir).toBe("C:/out"));
    action("Split Selected Chapters").click();
    const { request, onEvent } = invoke.mock.calls[1][1];
    expect(request).toMatchObject({ chapter_indices: [1], input_path: media.path, output_dir: "C:/out" });
    onEvent.onmessage({ event: "progress", job_id: request.job_id, stage: "chapter_split", percent: 33,
      current_index: 1, total_count: 1, current_label: "Lecture", speed_text: "3x" });
    flushSync();
    expect(document.querySelector("progress")?.value).toBe(33);
    expect(document.body.textContent).toContain("Splitting chapters");
    expect(document.body.textContent).toContain("3x");
    finish({ job_id: request.job_id, input_size_bytes: 1000, total_output_bytes: 800, output_dir: "C:/out",
      outputs: [{ file_name: "Lecture.mkv", size_bytes: 800, path: "C:/out/Lecture.mkv" }] });
    await vi.waitFor(() => expect(document.body.textContent).toContain("-20.0%"));
    action("Open File").click();
    action("Show in Folder").click();
    action("Open Output Folder").click();
    expect(openLocalPath.mock.calls).toEqual([["C:/out/Lecture.mkv"], ["C:/out"]]);
    expect(revealInFolder).toHaveBeenCalledWith("C:/out/Lecture.mkv");
    await unmount(comp);
  });

  it("consumes a compressor handoff, previews all presets and switches to software after hardware failure", async () => {
    const invoke = vi.fn().mockImplementation(async (cmd, args) => {
      if (cmd === "probe_media_file") return media;
      if (cmd === "list_studio_encoders") return [{ id: "nvenc", label: "NVIDIA NVENC", is_hardware: true }];
      if (cmd === "run_studio_compress") {
        args.onEvent.onmessage({ job_id: args.request.job_id, event: "error",
          code: "PROCESS", message: "GPU failed", hardware_fallback_suggested: true });
        throw new Error("GPU failed");
      }
    });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    uiStore.sendToStudio(media.path, "compress");
    const comp = mount(StudioPage, { target: document.body });
    await vi.waitFor(() => expect(document.body.textContent).toContain("NVIDIA NVENC"));
    expect(uiStore.pendingStudioRequest).toBeNull();
    for (const label of ["16 MB · WhatsApp", "25 MB · Email", "50 MB · Telegram", "10 MB · Discord"]) {
      action(label).click();
      flushSync();
      expect(studioStore.targetMb).toBe(parseInt(label));
    }
    expect(document.body.textContent).toContain("Video 84 kbps");
    change('input[type="number"]', "1");
    expect(document.querySelector('[role="alert"]')?.textContent).toContain("9.7 MB");
    expect(action("Compress Video").disabled).toBe(true);
    action("25 MB · Email").click();
    flushSync();
    change("label:has(option[value='nvenc']) select", "nvenc");
    action("Compress Video").click();
    await vi.waitFor(() => expect(studioStore.hardwareFallbackSuggested).toBe(true));
    expect(invoke).toHaveBeenCalledWith("run_studio_compress", expect.objectContaining({
      request: expect.objectContaining({ target_mb: 25, encoder: "nvenc" }),
    }));
    action("Switch to Software (2-Pass)").click();
    flushSync();
    expect(studioStore.encoder).toBe("software");
    expect(document.body.textContent).not.toContain("Switch to Software");
    await unmount(comp);
  });

  it("shows empty chapters and disables video compression for audio-only files", async () => {
    studioStore.probeInfo = { ...media, has_video: false, chapters: [] };
    studioStore.encodersLoaded = true;
    const comp = mount(StudioPage, { target: document.body });
    flushSync();
    expect(document.body.textContent).toContain("no embedded chapters");
    action("Target Size Compressor").click();
    flushSync();
    expect(action("Compress Video").disabled).toBe(true);
    expect(document.body.textContent).toContain("requires a video track");
    await unmount(comp);
  });

  it("binds chapter-only duration to download options and sends completed media to Studio", async () => {
    downloadsStore.videoInfo = { id: "a", title: "Demo", webpage_url: row.url, formats: [], entries: [],
      available_subtitles: [], is_playlist: false, chapters: media.chapters };
    downloadsStore.lastResult = { items: [row, { ...row, file_path: "sub.srt" }], history_entries: [],
      skipped_archive_count: 0, download_id: "a" };
    const comp = mount(DownloadPage, { target: document.body });
    flushSync();
    action("00:20 Lecture").click();
    flushSync();
    expect(downloadsStore.options).toMatchObject({ start_time: "00:20", end_time: "10:00" });
    downloadsStore.options.start_time = "00:00";
    flushSync();
    expect(downloadsStore.options).toMatchObject({ start_time: null, end_time: null });
    downloadsStore.options.end_time = "1:05.5";
    flushSync();
    expect(document.querySelector('[data-thumb="end"]')?.getAttribute("aria-valuenow")).toBe("65.5");
    downloadsStore.options.subtitle_only = true;
    flushSync();
    expect(document.body.textContent).not.toContain("Visual Trimmer");
    expect(document.body.textContent?.match(/Open in Studio/g)).toHaveLength(1);
    action("Open in Studio").click();
    expect(uiStore.activePage).toBe("studio");
    expect(uiStore.consumePendingStudioRequest()?.path).toBe(media.path);
    await unmount(comp);
  });

  it("marks missing files and offers one inline History confirmation at a time", async () => {
    const invoke = vi.fn().mockResolvedValue(true);
    setApiTransport({ invoke, createChannel: onmessage => ({ onmessage }), isRuntimeAvailable: () => true });
    historyStore.entries = [row, { ...row, id: "2", file_path: "C:/other.mp4" }];
    const comp = mount(HistoryPage, { target: document.body });
    flushSync();
    historyStore.missingIds.add(row.id);
    flushSync();
    const [missing, present] = document.querySelectorAll("article");
    expect(missing.textContent).toContain("File not found");
    expect(missing.textContent).toContain("Open Folder");
    for (const label of ["Studio", "Open File", "Show in Folder"]) {
      expect(missing.textContent).not.toContain(label);
      expect(present.textContent).toContain(label);
    }
    expect(missing.querySelector('[aria-label="Play in ffplay"]')).toBeNull();
    expect(missing.querySelector('[aria-label="Copy URL"]')).toBeTruthy();
    expect(missing.querySelector('[aria-label="Queue Again"]')).toBeTruthy();
    function open(article: Element) {
      article.querySelector<HTMLButtonElement>('[aria-label="Remove from history"]')!.click();
      flushSync();
    }
    open(missing);
    expect(missing.textContent).toContain("Remove from list");
    expect(missing.textContent).not.toContain("Recycle Bin");
    expect(missing.textContent).not.toContain("Subtitle and description");
    open(present);
    expect(missing.textContent).not.toContain("Remove from list");
    expect(present.textContent).toContain("Subtitle and description");
    expect(present.textContent).toContain("Remove and move the file to the Recycle Bin");
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    flushSync();
    expect(present.textContent).not.toContain("Remove from list");
    open(present);
    action("Cancel").click();
    flushSync();
    expect(present.textContent).not.toContain("Remove from list");
    expect(invoke).not.toHaveBeenCalled();
    open(present);
    action("Remove and move the file to the Recycle Bin").click();
    expect(invoke).toHaveBeenCalledWith("remove_history_entry", { id: "2", trashFile: true });
    await vi.waitFor(() => expect(document.querySelectorAll("article")).toHaveLength(1));
    open(missing);
    action("Remove from list").click();
    expect(invoke).toHaveBeenCalledWith("remove_history_entry", { id: row.id, trashFile: false });
    await vi.waitFor(() => expect(document.querySelectorAll("article")).toHaveLength(0));
    await unmount(comp);
  });

  it("opens supported History files in Studio", async () => {
    historyStore.entries = [row, { ...row, id: "2", file_path: "text.vtt" }];
    const comp = mount(HistoryPage, { target: document.body });
    flushSync();
    expect(document.body.textContent?.match(/Studio/g)).toHaveLength(1);
    action("Studio").click();
    expect(uiStore.activePage).toBe("studio");
    expect(uiStore.pendingStudioRequest?.path).toBe(media.path);
    await unmount(comp);
  });

  it("updates the preview token badge, copies a built-in prompt and manages custom recipes", async () => {
    const copyToClipboard = vi.fn().mockResolvedValue(true);
    setNativeBridge({ copyToClipboard });
    transcriptsStore.activeTab = "preview";
    const preview = transcriptsStore.previewResult = {
      file: { title: "Lesson", path: "a.md", relative_path: "a.md", file_name: "a.md",
        basename: "a", format: "md", timestamps: true, size_bytes: 10 },
      body: "[01:23] Intro", content: "Intro", frontmatter: {}, line_count: 1, word_count: 2,
      truncated: false, matches: [], total_matches: 0,
    };
    const comp = mount(TranscriptPage, { target: document.body });
    flushSync();
    const selector = 'select[aria-label="Prompt recipe"]';
    change(selector, "builtin-summary");
    const expected = formatTranscriptForLlm(preview, getBuiltinPromptRecipes()[1]);
    expect(document.body.textContent).toContain("≈ " + expected.tokens + " tokens");
    action("Copy for LLM").click();
    expect(copyToClipboard).toHaveBeenCalledWith(expected.text);
    action("Recipes").click();
    flushSync();
    change('input[aria-label="Recipe name"]', "Questions");
    change("textarea", "Ask me questions");
    document.querySelector<HTMLTextAreaElement>("textarea")!.parentElement!.querySelector("input[type=checkbox]")!
      .dispatchEvent(new MouseEvent("click", { bubbles: true }));
    action("Save").click();
    await vi.waitFor(() => expect(settingsStore.data.llm_prompt_recipes).toHaveLength(1));
    await vi.waitFor(() => expect(document.querySelector<HTMLSelectElement>(selector)?.value)
      .toBe(settingsStore.data.llm_prompt_recipes[0].id));
    action("Copy for LLM").click();
    expect(copyToClipboard).toHaveBeenLastCalledWith("Ask me questions\n\n---\n\n# Lesson\n\n[01:23] Intro");
    action("Delete").click();
    await vi.waitFor(() => expect(transcriptsStore.selectedPromptRecipeId).toBe("builtin-clean"));
    expect(settingsStore.data.llm_prompt_recipes).toHaveLength(0);
    expect(document.body.textContent).toContain("≈ 4 tokens");
    await unmount(comp);
  });

  it("routes native media drops on Studio directly to probing without a queue import", async () => {
    setNativeBridge({ createFileDropBridge: () => ({
      resolve: async (files) => files.map((file) => file.name), dispose: vi.fn(),
    }) });
    const invoke = vi.fn().mockImplementation(async (cmd) => {
      if (cmd === "get_settings") return createDefaultSettings();
      if (cmd === "get_tools_status") return { managed_bin_dir: "", all_available: true, tools: [] };
      if (cmd === "subscribe_queue_events" || cmd === "get_queue_snapshot")
        return { summary: { ...queueStore.summary }, items: [], schedule: { active: false } };
      if (cmd === "subscribe_transcript_events" || cmd === "get_transcript_queue_snapshot")
        return { summary: { ...transcriptsStore.summary }, items: [], recent_jobs: [] };
      if (cmd === "subscribe_watch_events") return { watches: [], videos: [] };
      if (cmd === "probe_media_file") return media;
      if (cmd === "get_speech_status") return { models: [], runtime_missing: [] };
      return [];
    });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    uiStore.navigate("studio");
    const comp = mount(App, { target: document.body });
    flushSync();
    dropPaths([media.path]);
    await vi.waitFor(() => expect(studioStore.probeInfo?.path).toBe(media.path));
    await vi.waitFor(() => expect(document.querySelector("main h1")?.textContent).toContain("FFmpeg Studio"));
    expect(invoke).toHaveBeenCalledWith("probe_media_file", { path: media.path });
    dropPaths(["a.mp4", "b.mkv"]);
    await vi.waitFor(() => expect(studioStore.mergeClips).toHaveLength(2));
    expect(studioStore.activeTab).toBe("merge");
    dropPaths(["c.mov"]);
    await vi.waitFor(() => expect(studioStore.mergeClips).toHaveLength(3));
    dropPaths(["tr.ASS"]);
    await vi.waitFor(() => expect(studioStore.activeTab).toBe("subtitles"));
    expect(studioStore.subtitlePath).toBe("tr.ASS");
    expect(invoke.mock.calls.some(([cmd]) => cmd === "import_queue_drop")).toBe(false);
    expect(uiStore.activePage).toBe("studio");
    await unmount(comp);
  });

  it("TranscriptPage copies cleaned previews, warns about truncation and merges only filtered files", async () => {
    const files = ["Alpha", "Beta", "Beta"].map((channel_slug, index) => ({
      channel_slug, title: index === 2 ? "News" : "Lesson", path: "root/" + index + ".md",
      relative_path: index + ".md", file_name: index + ".md", basename: String(index),
      format: "md", timestamps: true, size_bytes: 42,
    }));
    transcriptsStore.activeTab = "preview";
    transcriptsStore.previewRootDir = "root";
    transcriptsStore.previewFiles = files;
    transcriptsStore.previewResult = {
      file: files[1], body: "[01:23] Intro", content: "---\nmeta\n---\n[01:23] Intro",
      frontmatter: {}, line_count: 1, word_count: 2, truncated: true, matches: [], total_matches: 0,
    };
    const saveFile = vi.fn().mockResolvedValueOnce(null).mockResolvedValue("out.md");
    const copyToClipboard = vi.fn().mockResolvedValue(true);
    const openLocalPath = vi.fn();
    setNativeBridge({ saveFile, copyToClipboard, openLocalPath });
    const invoke = vi.fn()
      .mockResolvedValueOnce({ models: [] })
      .mockResolvedValue({ path: "out.md", video_count: 1, total_words: 1, estimated_tokens: 2 });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const comp = mount(TranscriptPage, { target: document.body });
    flushSync();
    const button = (text: string) => Array.from(document.querySelectorAll("button")).find((b) => b.textContent?.trim() === text)!;
    expect(document.body.textContent).toContain("≈ 4 tokens");
    button("Copy for LLM").click();
    await vi.waitFor(() => expect(toastStore.items[0]?.detail).toContain("truncated"));
    expect(copyToClipboard).toHaveBeenCalledWith("# Lesson\n- Channel: Beta\n\nIntro");
    const channels = document.querySelector<HTMLSelectElement>('select[aria-label="Filter by channel"]')!;
    channels.value = "Beta";
    channels.dispatchEvent(new Event("change", { bubbles: true }));
    const filter = document.querySelector<HTMLInputElement>('input[placeholder="Filter files..."]')!;
    filter.value = "zzz";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
    const merge = button("Export Combined Markdown");
    expect(merge.disabled).toBe(true);
    filter.value = "lesson";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    Array.from(document.querySelectorAll("label")).find((l) => l.textContent?.includes("Strip timestamps"))!
      .querySelector("input")!.click();
    flushSync();
    merge.click();
    await Promise.resolve();
    expect(invoke).toHaveBeenCalledExactlyOnceWith("get_speech_status", undefined);
    expect(saveFile).toHaveBeenCalledWith("Export Combined Markdown", [{ name: "Markdown", extensions: ["md"] }], "transcripts.md");
    merge.click();
    await vi.waitFor(() => expect(toastStore.items.at(-1)?.action).toBeDefined());
    expect(invoke).toHaveBeenCalledWith("export_merged_transcripts", { request: {
      output_path: "out.md", root_dir: "root", channel_slug: "Beta", file_paths: [files[1].path], strip_timestamps: true,
    } });
    toastStore.items.at(-1)?.action?.onClick();
    expect(openLocalPath).toHaveBeenCalledWith("out.md");

    transcriptsStore.activeTab = "history";
    transcriptsStore.jobs = [{
      id: "job", channel_name: "History", url: "https://example.org", output_dir: "other", output_format: "md",
      processed_count: 1, skipped_count: 0, status: "done", report_path: null, index_path: null,
      videos_json_path: null, videos_csv_path: null, created_at: "", finished_at: null,
    }];
    flushSync();
    button("Merge .md").click();
    await vi.waitFor(() => expect(invoke).toHaveBeenLastCalledWith("export_merged_transcripts", { request: {
      output_path: "out.md", root_dir: "other", channel_slug: null, file_paths: null, strip_timestamps: true,
    } }));
    await unmount(comp);
  });

  it("TranscriptPage enforces start_index/max_videos exclusivity and aligns .md frontmatter search highlights on body", async () => {
    setApiTransport({
      async invoke<T>(cmd: string): Promise<T> {
        if (cmd === "list_transcript_files") {
          return [
            {
              path: "C:/Transcripts/ch/md/001_demo.md",
              relative_path: "ch/md/001_demo.md",
              file_name: "001_demo.md",
              basename: "001_demo",
              format: "md",
              channel_slug: "ch",
              index: 1,
              video_id: "tv1",
              title: "Istanbul Demo",
              timestamps: true,
              size_bytes: 256,
            },
          ] as T;
        }
        if (cmd === "read_transcript_preview") {
          return {
            file: {
              path: "C:/Transcripts/ch/md/001_demo.md",
              relative_path: "ch/md/001_demo.md",
              file_name: "001_demo.md",
              basename: "001_demo",
              format: "md",
              channel_slug: "ch",
              index: 1,
              video_id: "tv1",
              title: "Istanbul Demo",
              timestamps: true,
              size_bytes: 256,
            },
            content: "---\ntitle: Istanbul Demo\nvideo_id: tv1\n---\n\n[00:00:01] Welcome\n[00:00:04] İstanbul searchable phrase\n",
            body: "[00:00:01] Welcome\n[00:00:04] İstanbul searchable phrase\n",
            frontmatter: { title: "Istanbul Demo", video_id: "tv1" },
            line_count: 2,
            word_count: 6,
            truncated: false,
            query: "istanbul",
            matches: [
              {
                line_number: 2,
                column_start: 11,
                column_end: 19,
                line_text: "[00:00:04] İstanbul searchable phrase",
                snippet: "[00:00:04] İstanbul searchable phrase",
              },
            ],
            total_matches: 1,
          } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    transcriptsStore.previewRootDir = "C:/Transcripts";

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(TranscriptPage, { target });
    flushSync();

    // Test start_index vs max_videos mutual exclusion in UI
    const numberInputs = target.querySelectorAll<HTMLInputElement>('input[type="number"]');
    // Order: start_index (0), end_index (1), max_videos (2)
    numberInputs[2].value = "10";
    numberInputs[2].dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
    expect(transcriptsStore.request.max_videos).toBe(10);

    numberInputs[0].value = "2";
    numberInputs[0].dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
    expect(transcriptsStore.request.start_index).toBe(2);
    expect(transcriptsStore.request.max_videos).toBeNull();

    // Switch to Preview & Search tab and open .md file
    const tabs = target.querySelectorAll<HTMLButtonElement>('[role="tab"]');
    tabs[3].click();
    flushSync();

    await vi.waitFor(() => {
      expect(target.textContent).toContain("Istanbul Demo");
    });

    const fileBtn = Array.from(target.querySelectorAll<HTMLButtonElement>("button")).find((b) =>
      b.textContent?.includes("Istanbul Demo")
    );
    fileBtn?.click();

    await vi.waitFor(() => {
      const mark = target.querySelector("mark");
      expect(mark?.textContent).toBe("İstanbul");
    });
    // Frontmatter metadata pills rendered cleanly
    expect(target.textContent).toContain("video_id:");
    expect(target.textContent).toContain("tv1");

    unmount(comp);
  });

  it("PlayerPage handles HTML5 preview error fallback and launches external ffplay on incompatible DASH stream", async () => {
    const ffplayCalls: unknown[] = [];
    let mode: "split" | "progressive" = "split";

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "resolve_player_preview") {
          if (mode === "split") {
            return {
              title: "4K DASH Video",
              webpage_url: "https://example.com/watch?v=dash4k",
              duration: 120,
              html5_compatible: false,
              preview_stream: null,
              ffplay_stream_url: "https://cdn.example/4k.mp4",
              recommend_ffplay: true,
              warning_code: "SPLIT_STREAMS_ONLY",
              warning_message: "Only separate video and audio streams",
            } as T;
          }
          return {
            title: "Progressive 720p",
            webpage_url: "https://example.com/watch?v=prog",
            duration: 60,
            html5_compatible: true,
            preview_stream: {
              url: "https://cdn.example/prog.mp4",
              kind: "progressive",
              height: 720,
              ext: "mp4",
            },
            ffplay_stream_url: "https://cdn.example/prog.mp4",
            recommend_ffplay: false,
          } as T;
        }
        if (cmd === "launch_ffplay") {
          ffplayCalls.push(args);
          return {
            pid: 4242,
            program: "ffplay.exe",
            args: [],
            target: String(args?.target),
            window_title: String(args?.windowTitle ?? "Player"),
          } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(PlayerPage, { target });
    flushSync();

    const urlInput = target.querySelector<HTMLInputElement>('input[type="url"]');
    if (urlInput) {
      urlInput.value = "https://example.com/watch?v=dash4k";
      urlInput.dispatchEvent(new Event("input", { bubbles: true }));
    }
    target.querySelector("form")?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));

    await vi.waitFor(() => {
      expect(target.textContent).toContain("4K DASH Video");
      expect(target.textContent).toContain("separate video and audio");
    });

    // Click Open in ffplay inside alert banner
    const ffplayBtn = Array.from(target.querySelectorAll<HTMLButtonElement>('[role="alert"] button')).find((b) =>
      b.textContent?.includes("Open in ffplay")
    );
    expect(ffplayBtn).toBeDefined();
    ffplayBtn?.click();

    await vi.waitFor(() => {
      expect(ffplayCalls).toHaveLength(1);
    });
    expect(ffplayCalls[0]).toMatchObject({
      target: "https://cdn.example/4k.mp4",
      isDirectStream: true,
    });

    // Now resolve progressive HTML5 video and simulate WebView playback error
    mode = "progressive";
    if (urlInput) {
      urlInput.value = "https://example.com/watch?v=prog";
      urlInput.dispatchEvent(new Event("input", { bubbles: true }));
    }
    target.querySelector("form")?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));

    await vi.waitFor(() => {
      expect(target.querySelector("video")).not.toBeNull();
    });
    target.querySelector("video")?.dispatchEvent(new Event("error"));
    flushSync();
    expect(target.textContent).toContain("could not play this stream");

    // Replacing the URL input with a NEW video and clicking topbar Open in ffplay must launch the NEW URL (not stale cached Video A)
    if (urlInput) {
      urlInput.value = "https://example.com/watch?v=brandnew";
      urlInput.dispatchEvent(new Event("input", { bubbles: true }));
      flushSync();
    }
    const topFfplayBtn = Array.from(
      target.querySelectorAll<HTMLButtonElement>("form button")
    ).find((b) => b.textContent?.includes("Open in ffplay"));
    expect(topFfplayBtn).toBeDefined();
    topFfplayBtn?.click();

    await vi.waitFor(() => {
      expect(ffplayCalls).toHaveLength(2);
    });
    expect(ffplayCalls[1]).toMatchObject({
      target: "https://example.com/watch?v=brandnew",
      isDirectStream: false,
      windowTitle: null,
    });

    unmount(comp);
  });

  it("DownloadPage integrates presets, stream overrides, archive skips and playlist visibility", async () => {
    downloadsStore.videoInfo = {
      id: "test", title: "Demo", webpage_url: "https://example.org", is_playlist: false, entries: [], available_subtitles: [],
      formats: [{ format_id: "18", ext: "mp4", vcodec: "avc1", acodec: "mp4a" }],
    };
    const comp = mount(DownloadPage, { target: document.body });
    flushSync();
    const button = (text: string) => Array.from(document.querySelectorAll("button")).find((b) => b.textContent?.includes(text));
    button("Archive MKV")!.click();
    flushSync();
    expect(downloadsStore.options.use_download_archive).toBe(true);
    downloadsStore.videoInfo.available_subtitles = [{ lang: "fr", name: "French", is_auto: false, formats: ["vtt"] }];
    downloadsStore.options.subtitle_only = true;
    flushSync();
    expect(button("Stream & Codec Selection")).toBeUndefined();
    expect(button("French")).toBeDefined();
    downloadsStore.options.subtitle_only = false;
    flushSync();
    button("Stream & Codec Selection")!.click();
    flushSync();
    button("18 · MP4")!.click();
    flushSync();
    expect(document.body.textContent).toContain("Custom stream: 18");
    button("Clear")!.click();
    flushSync();
    expect(downloadsStore.options.custom_format).toBeNull();
    const change = (value: string) => {
      const select = document.querySelector('option[value="' + value + '"]')!.closest("select")!;
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
      flushSync();
    };
    button("18 · MP4")!.click();
    flushSync();
    change("mp4");
    expect(downloadsStore.options.custom_format).toBe("18");
    change("720p");
    expect(downloadsStore.options.custom_format).toBeNull();
    button("18 · MP4")!.click();
    flushSync();
    change("mp3");
    expect(downloadsStore.options.custom_format).toBeNull();
    downloadsStore.lastResult = { download_id: "dl", items: [], history_entries: [], skipped_archive_count: 5 };
    downloadsStore.videoInfo.is_playlist = true;
    flushSync();
    expect(document.body.textContent).toContain("Videos already recorded in the download archive: 5");
    expect(button("Stream & Codec Selection")).toBeUndefined();
    await unmount(comp);
  });

  it("App prioritizes countdown cancellation over closing Settings outside Queue", async () => {
    const invoke = vi.fn().mockResolvedValue(true);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => false });
    const comp = mount(App, { target: document.body });
    flushSync();
    uiStore.openSettings("general");
    queueStore.postQueueCountdown = { active: true, waiting: false, action: "quit_app", remaining_seconds: 22, total_seconds: 30 };
    flushSync();
    expect(document.querySelector('[role="alertdialog"]')?.textContent).toContain("Quit App");
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    await vi.waitFor(() => expect(queueStore.postQueueCountdown.active).toBe(false));
    expect(invoke).toHaveBeenCalledWith("cancel_post_queue_action", undefined);
    expect(uiStore.settingsOpen).toBe(true);
    await unmount(comp);
  });

  it("DownloadPage combines warnings with archived counts and keeps the result list", async () => {
    downloadsStore.lastResult = {
      download_id: "mixed", history_entries: [], skipped_archive_count: 3, existing_file_count: 1, failed_count: 2,
      items: [{ title: "Already here", ext: "mp4", size_mb: 1, url: "https://example.org", output_dir: "D:/media" }],
    };
    const comp = mount(DownloadPage, { target: document.body });
    flushSync();
    expect(document.body.textContent).toContain("Downloaded: 0. Already archived: 3. Some items failed: 2. File already existed, not downloaded again: 1.");
    expect(document.body.textContent).toContain("Already here");
    const original = { ...downloadsStore.lastResult.items[0], file_path: "D:/media/one.mp4" };
    downloadsStore.lastResult = { ...downloadsStore.lastResult, items: [original, original] };
    flushSync();
    expect(document.body.textContent).toContain("Downloaded: 1.");
    expect(document.body.textContent?.match(/Already here/g)).toHaveLength(1);
    downloadsStore.lastResult = { ...downloadsStore.lastResult, items: [], existing_file_count: 0 };
    flushSync();
    expect(document.body.textContent).toContain("Downloaded: 0. Already archived: 3. Some items failed: 2.");
    await unmount(comp);
  });

  it("QueuePage shows Done warnings from status events and clears them on requeue", async () => {
    setLanguage("tr");
    queueStore.items = [{
      id: "q", title: "Video", url: "https://example.org", options: createDefaultDownloadOptions(),
      status: "downloading", progress_pct: 10, sort_order: 0, created_at: "", updated_at: "",
    }];
    const comp = mount(QueuePage, { target: document.body });
    queueStore.handleEvent({
      event: "item_status_changed", item_id: "q", status: "done", progress_pct: 100,
      failed_count: 2, existing_file_count: 1, overall_progress_pct: 100,
    });
    flushSync();
    expect(document.body.textContent).toContain("İndirilemeyen öğe: 2. Dosya zaten vardı, yeniden indirilmedi: 1.");
    queueStore.handleEvent({
      event: "item_status_changed", item_id: "q", status: "queued", progress_pct: 0,
      failed_count: 0, existing_file_count: 0, overall_progress_pct: 0,
    });
    flushSync();
    expect(document.body.textContent).not.toContain("İndirilemeyen öğe");
    expect(queueStore.items[0]).toMatchObject({ failed_count: 0, existing_file_count: 0 });
    await unmount(comp);
  });

  it("QueuePage keeps the waiting action selected and editable across snapshots and events", async () => {
    const countdown = { active: false, waiting: true, action: "sleep_system" as const, remaining_seconds: 0, total_seconds: 0 };
    queueStore.applySnapshot({ summary: queueStore.summary, items: [], schedule: { active: false },
      post_queue_action: "sleep_system", waiting_for_space: [], post_queue_countdown: countdown });
    const comp = mount(QueuePage, { target: document.body });
    flushSync();
    const select = document.querySelector('option[value="sleep_system"]')!.closest("select")!;
    expect(select.value).toBe("sleep_system");
    expect(select.disabled).toBe(false);
    expect(document.body.textContent).toContain("Waiting for other tasks to finish");
    queueStore.handleEvent({ event: "post_queue_countdown", countdown: { ...countdown, action: "quit_app" } });
    flushSync();
    expect(select.value).toBe("quit_app");
    await unmount(comp);
  });

  it("QueuePage selects a one-shot action and shows countdown events", async () => {
    const invoke = vi.fn().mockResolvedValue("sleep_system");
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const comp = mount(QueuePage, { target: document.body });
    flushSync();
    const select = document.querySelector('option[value="sleep_system"]')!.closest("select")!;
    expect(Array.from(select.options, (option) => option.value)).toEqual(["none", "open_folder", "quit_app", "sleep_system"]);
    select.value = "sleep_system";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await vi.waitFor(() => expect(queueStore.postQueueAction).toBe("sleep_system"));
    expect(invoke).toHaveBeenCalledWith("set_post_queue_action", { action: "sleep_system" });
    queueStore.postQueueCountdown = { active: true, waiting: false, action: "sleep_system", remaining_seconds: 23, total_seconds: 30 };
    flushSync();
    expect(document.body.textContent).toContain("23s");
    expect(select.disabled).toBe(true);
    await unmount(comp);
  });

  it("QueuePage shows only relevant subtitle badges for each card", async () => {
    queueStore.items = [
      { subtitle_only: true, subtitles: false }, { subtitle_only: false, subtitles: true },
      { subtitle_only: false, subtitles: false },
    ].map((flags, i) => ({
      id: String(i), title: "Media " + i, url: "https://example.org/" + i, status: "queued", progress_pct: 0,
      options: { ...createDefaultDownloadOptions(), ...flags, subtitle_embed: true, subtitle_format: "srt" },
      sort_order: i, created_at: "", updated_at: "",
    }));
    const comp = mount(QueuePage, { target: document.body });
    flushSync();
    const cards = document.querySelectorAll("article");
    expect(cards[0].textContent).toContain("Subtitles Only");
    expect(cards[0].textContent).toContain("SRT");
    expect(cards[0].textContent).not.toContain("Embed Subs");
    expect(cards[1].textContent).toContain("Embed Subs");
    expect(cards[1].textContent).toContain("SRT");
    expect(cards[2].textContent).not.toMatch(/SRT|Embed Subs|Subtitles Only/);
    await unmount(comp);
  });

  it("QueuePage summarizes each target without credentials and maps actions to item status", async () => {
    const options = {
      ...createDefaultDownloadOptions(), output_dir: "C:/Audio", quality: "Audio Only", format: "mp3",
      custom_format: "140", use_download_archive: true,
      output_template: "%(id)s.%(ext)s", rate_limit: "2M", proxy_url: "http://alice:secret@localhost",
      embed_chapters: true, sponsorblock_mode: "mark" as const,
    };
    queueStore.items = (["queued", "downloading", "cancelled", "done", "error"] as const).map((status, i) => ({
      id: status, url: "https://example.org/" + i, title: "Media " + i, options, status,
      progress_pct: 0, sort_order: i, created_at: "", updated_at: "",
    }));
    const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "retry_queue_item") {
        return { ...queueStore.items.find((item) => item.id === args?.itemId), status: "queued" };
      }
      return true;
    });
    setApiTransport({
      invoke: <T>(cmd: string, args?: Record<string, unknown>) => invoke(cmd, args) as Promise<T>,
      createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true,
    });
    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(QueuePage, { target });
    flushSync();
    const cards = target.querySelectorAll("article");
    expect(cards[0].textContent).toContain("Stream · 140");
    expect(cards[0].textContent).toContain("Archive");
    for (const text of ["C:/Audio", "192 kbps", "Custom template", "2M/s", "Proxy", "Chapters", "SponsorBlock", "Mark as Chapters"]) {
      expect(cards[0].textContent).toContain(text);
    }
    expect(cards[0].querySelector('[title="%(id)s.%(ext)s"]')).not.toBeNull();
    expect(target.innerHTML).not.toMatch(/alice|secret|localhost/);
    for (const [i, action] of ["Pause", "Cancel", "Resume", "Retry", "Retry"].entries()) {
      const button = Array.from(cards[i].querySelectorAll("button")).find((b) => b.textContent?.trim() === action)!;
      button.click();
      expect(invoke).toHaveBeenCalledWith(i < 2 ? "cancel_queue_item" : "retry_queue_item", { itemId: queueStore.items[i].id });
    }
    await vi.waitFor(() => expect(queueStore.items[2].status).toBe("queued"));
    unmount(comp);
  });

  it("QueuePage saves pending URLs via the native .txt dialog and respects cancellation", async () => {
    const path = "C:/Downloads/queue.txt";
    const saveFile = vi.fn().mockResolvedValueOnce(null).mockResolvedValue(path);
    const invoke = vi.fn().mockResolvedValueOnce({ path, exported_count: 1 })
      .mockRejectedValueOnce({ code: "IO_ERROR", message: "Access denied" });
    setNativeBridge({ saveFile });
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    queueStore.items = [{
      id: "one", url: "https://example.org", title: "Audio", options: createDefaultDownloadOptions(),
      status: "done", progress_pct: 100, sort_order: 0, created_at: "", updated_at: "",
    }];
    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(QueuePage, { target });
    flushSync();
    const button = Array.from(target.querySelectorAll("button")).find((b) => b.textContent?.includes("Export .txt"))!;
    expect(button.disabled).toBe(true);
    queueStore.items[0].status = "cancelled";
    flushSync();
    expect(button.disabled).toBe(false);
    button.click();
    await Promise.resolve();
    expect(saveFile).toHaveBeenCalledWith("Export .txt", [{ name: "Text URL List", extensions: ["txt"] }], "queue-export.txt");
    expect(invoke).not.toHaveBeenCalled();
    button.click();
    await vi.waitFor(() => expect(toastStore.items[0]?.variant).toBe("success"));
    expect(invoke).toHaveBeenCalledExactlyOnceWith("export_queue_batch_file", { path, includeCompleted: false });
    button.click();
    await vi.waitFor(() => expect(toastStore.items[1]?.message).toContain("Access denied"));
    unmount(comp);
  });

  it("QueuePage schedules queue runs and displays live countdown", async () => {
    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "schedule_queue") {
          return {
            active: true,
            schedule_id: "sched-1",
            target_iso: new Date(Date.now() + 300_000).toISOString(),
            display_local: "2026-12-10 23:59",
            raw_input: String(args?.timeInput),
            remaining_seconds: 300,
          } as T;
        }
        if (cmd === "cancel_queue_schedule") return true as T;
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(QueuePage, { target });
    flushSync();

    const schedInput = target.querySelector<HTMLInputElement>('input[placeholder*="HH:mm"]');
    expect(schedInput).not.toBeNull();
    if (schedInput) {
      schedInput.value = "23:59";
      schedInput.dispatchEvent(new Event("input", { bubbles: true }));
    }
    schedInput?.closest("form")?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));

    await vi.waitFor(() => {
      expect(target.textContent).toContain("Scheduled for 2026-12-10 23:59");
      expect(target.textContent).toContain("05:00");
    });

    const cancelBtn = Array.from(target.querySelectorAll<HTMLButtonElement>("button")).find((b) =>
      b.textContent?.includes("Cancel Schedule")
    );
    cancelBtn?.click();

    await vi.waitFor(() => {
      expect(queueStore.schedule.active).toBe(false);
    });

    unmount(comp);
  });

  it("SearchPage renders lazy-load thumbnails and hands off videos to Player", async () => {
    setApiTransport({
      async invoke<T>(cmd: string): Promise<T> {
        if (cmd === "search_youtube") {
          return [
            {
              id: "abc123",
              title: "Rust Tauri v2 Guide",
              url: "https://www.youtube.com/watch?v=abc123",
              duration: 310,
              uploader: "Rustacean",
              thumbnail: "https://i.ytimg.com/vi/abc123/hqdefault.jpg",
              thumbnails: [],
              view_count: 42_000,
            },
          ] as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(SearchPage, { target });
    flushSync();

    const searchInput = target.querySelector<HTMLInputElement>('input[type="search"]');
    if (searchInput) {
      searchInput.value = "rust tauri";
      searchInput.dispatchEvent(new Event("input", { bubbles: true }));
    }
    searchInput?.closest("form")?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));

    await vi.waitFor(() => {
      expect(target.textContent).toContain("Rust Tauri v2 Guide");
    });

    const img = target.querySelector("img");
    expect(img?.getAttribute("loading")).toBe("lazy");

    const playBtn = Array.from(target.querySelectorAll<HTMLButtonElement>("article button")).find((b) =>
      b.textContent?.includes("Player")
    );
    playBtn?.click();
    flushSync();

    expect(uiStore.activePage).toBe("player");
    expect(uiStore.pendingPlayerUrl).toBe("https://www.youtube.com/watch?v=abc123");

    unmount(comp);
  });

  it("HistoryPage filters by extension and requires two-click confirmation before clearing; LogsPage filters levels", async () => {
    let clearCalled = 0;
    setApiTransport({
      async invoke<T>(cmd: string): Promise<T> {
        if (cmd === "clear_history") {
          clearCalled += 1;
          return 2 as T;
        }
        return [] as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    historyStore.entries = [
      {
        id: "h1",
        title: "Clip MP4",
        url: "https://example.com/1",
        ext: "mp4",
        size_mb: 15.2,
        output_dir: "C:/DL",
        file_path: "C:/DL/Clip MP4.mp4",
        created_at: "2026-07-01T10:00:00Z",
      },
      {
        id: "h2",
        title: "Track MP3",
        url: "https://example.com/2",
        ext: "mp3",
        size_mb: 4.1,
        output_dir: "C:/DL",
        file_path: "C:/DL/Track MP3.mp3",
        created_at: "2026-07-01T11:00:00Z",
      },
    ];

    const hTarget = document.createElement("div");
    document.body.appendChild(hTarget);
    const hComp = mount(HistoryPage, { target: hTarget });
    flushSync();

    const mp3Pill = Array.from(hTarget.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.trim().toLowerCase() === "mp3"
    );
    mp3Pill?.click();
    flushSync();
    expect(hTarget.textContent).toContain("Track MP3");
    expect(hTarget.textContent).not.toContain("Clip MP4");

    const clearBtn = Array.from(hTarget.querySelectorAll<HTMLButtonElement>("header button")).find((b) =>
      b.textContent?.includes("Clear History")
    );
    // First click arms confirmation without clearing
    clearBtn?.click();
    flushSync();
    expect(clearCalled).toBe(0);
    // Second click confirms clear
    clearBtn?.click();
    await vi.waitFor(() => {
      expect(clearCalled).toBe(1);
    });
    unmount(hComp);

    // LogsPage smoke test
    logsStore.append("download", "info", "Normal message");
    logsStore.append("queue", "error", "Critical failure");
    const lTarget = document.createElement("div");
    document.body.appendChild(lTarget);
    const lComp = mount(LogsPage, { target: lTarget });
    flushSync();

    const errChip = Array.from(lTarget.querySelectorAll<HTMLButtonElement>("section button")).find(
      (b) => b.textContent?.trim() === "Error"
    );
    errChip?.click();
    flushSync();
    expect(lTarget.textContent).toContain("Critical failure");
    expect(lTarget.textContent).not.toContain("Normal message");
    unmount(lComp);
  });

  it("prioritizes browser URLs over virtual files and leaves editable text alone", async () => {
    const resolve = vi.fn();
    setNativeBridge({ createFileDropBridge: () => ({ resolve, dispose: vi.fn() }) });
    const comp = mount(App, { target: document.body });
    flushSync();
    const input = document.body.appendChild(document.createElement("input"));
    expect(drag("dragover", input, [], "hello").defaultPrevented).toBe(false);
    expect(drag("drop", input, [], "hello").defaultPrevented).toBe(false);
    const files = [new File([], "image.png")];
    for (const [plain, uri] of [["Title", "# comment\nhttps://example.com/a"], ["https://example.com/b", "file:///image.png"]]) {
      expect(drag("drop", input, files, plain, uri).defaultPrevented).toBe(true);
      expect(downloadsStore.options.url).toBe(plain.startsWith("https") ? plain : "https://example.com/a");
    }
    expect(resolve).not.toHaveBeenCalled();
    await unmount(comp);
  });

  it("ignores internal drags and resets the overlay across children, removal, leave and blur", async () => {
    const comp = mount(App, { target: document.body });
    flushSync();
    const input = document.body.appendChild(document.createElement("input"));
    const source = document.body.appendChild(document.createElement("a"));
    const url = "https://example.org/external";
    drag("dragstart", source);
    drag("dragenter", input, [], url);
    expect(uiStore.dragActive).toBe(false);
    expect(drag("drop", input, [], url).defaultPrevented).toBe(false);
    expect(downloadsStore.options.url).not.toBe(url);
    drag("dragstart", source);
    source.remove();
    drag("dragenter", document.body, [], url);
    expect(uiStore.dragActive).toBe(true);
    drag("dragenter", input, [], "", url);
    drag("dragleave", document.body);
    expect(uiStore.dragActive).toBe(true);
    drag("dragleave", input);
    expect(uiStore.dragActive).toBe(false);
    drag("dragenter", window, [], url);
    window.dispatchEvent(new Event("blur"));
    expect(uiStore.dragActive).toBe(false);
    drag("dragenter", window, [], url);
    drag("drop", window, [], url);
    expect(uiStore.dragActive).toBe(false);
    expect(downloadsStore.options.url).toBe(url);
    await unmount(comp);
  });

  it("falls back to bounded .txt reads and reports inaccessible media without WebView2", async () => {
    const comp = mount(App, { target: document.body });
    flushSync();
    const imported = vi.spyOn(queueStore, "importText").mockResolvedValue(null);
    const text = vi.fn().mockResolvedValue("https://example.org/a\nhttps://example.org/b");
    const small = Object.assign(new File([], "urls.TXT"), { text });
    const big = Object.assign(new File([new Uint8Array(2 * 1024 * 1024 + 1)], "big.txt"), { text });
    expect(drag("drop", document.body, [small, big]).defaultPrevented).toBe(true);
    await vi.waitFor(() => expect(imported).toHaveBeenCalledWith("https://example.org/a\nhttps://example.org/b", expect.anything()));
    expect(text).toHaveBeenCalledTimes(1);
    toastStore.clear();
    expect(dropPaths(["video.mp4"]).defaultPrevented).toBe(true);
    await vi.waitFor(() => expect(toastStore.items.some((item) => item.variant === "error" && item.message.includes("file picker"))).toBe(true));
    imported.mockRestore();
    await unmount(comp);
  });

  it("App window-wide drag & drop handles native .txt file drop and deduplicated browser link drop", async () => {
    const dropCalls: unknown[] = [];

    setNativeBridge({
      createFileDropBridge: () => ({ resolve: async () => ["C:/Temp/urls.txt"], dispose: vi.fn() }),
    });

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "get_settings") return createDefaultSettings() as T;
        if (cmd === "get_app_info") {
          return {
            name: "RPM's Media Tool",
            version: "3.7.0",
            app_id: "rpms.mediatool.downloader.3.0",
            platform: "windows",
          } as T;
        }
        if (cmd === "get_tools_status") return { managed_bin_dir: "C:/bin", all_available: true, tools: [] } as T;
        if (cmd === "detect_browser_profiles" || cmd === "list_history") return [] as T;
        if (cmd === "subscribe_watch_events") return { watches: [], videos: [] } as T;
        if (cmd === "subscribe_queue_events" || cmd === "get_queue_snapshot") {
          return {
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
          } as T;
        }
        if (cmd === "subscribe_transcript_events" || cmd === "get_transcript_queue_snapshot") {
          return {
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
          } as T;
        }
        if (cmd === "import_queue_drop") {
          dropCalls.push(args);
          return { added_items: [], duplicate_count: 0, skipped_count: 0, source_files: [] } as T;
        }
        if (cmd === "get_info") {
          return {
            id: "v9",
            title: "Dropped Video",
            webpage_url: "https://example.com/watch?v=v9",
            is_playlist: false,
            formats: [],
            entries: [],
          } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(App, { target });
    flushSync();

    // 1. Native .txt file drop -> triggers import_queue_drop with paths
    downloadsStore.options.custom_format = "137+140";
    expect(dropPaths(["urls.txt"]).defaultPrevented).toBe(true);
    await vi.waitFor(() => {
      expect(dropCalls).toHaveLength(1);
    });
    expect(dropCalls[0]).toMatchObject({ paths: ["C:/Temp/urls.txt"], options: { custom_format: null } });
    expect(downloadsStore.options.custom_format).toBe("137+140");

    // 2. Browser single-URL drop with duplicate text/uri-list + text/plain fills DownloadPage cleanly
    const dropEvent = new Event("drop", { bubbles: true, cancelable: true }) as Event & {
      dataTransfer: { getData: (mime: string) => string };
    };
    dropEvent.dataTransfer = {
      getData: (mime: string) =>
        mime === "text/uri-list"
          ? "# link\nhttps://example.com/watch?v=v9"
          : "https://example.com/watch?v=v9",
    };
    window.dispatchEvent(dropEvent);

    await vi.waitFor(() => {
      expect(downloadsStore.options.url).toBe("https://example.com/watch?v=v9");
    });

    unmount(comp);
  });

  it("uiStore.openPath catches opener rejections cleanly and emits an error toast + log entry", async () => {
    setNativeBridge({
      openLocalPath: async () => {
        throw new Error("Path forbidden by OS");
      },
    });

    const ok = await uiStore.openPath("C:/Missing/file.mp4");
    expect(ok).toBe(false);
    expect(toastStore.items.some((i) => i.variant === "error" && i.message.includes("Path forbidden"))).toBe(
      true
    );
    expect(logsStore.entries.some((e) => e.level === "error" && e.message.includes("C:/Missing/file.mp4"))).toBe(
      true
    );
  });

  it("TranscriptPage Aa case-sensitive toggle re-runs active directory search", async () => {
    const dirSearchCalls: { query: unknown; caseSensitive: unknown }[] = [];
    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "list_transcript_files") return [] as T;
        if (cmd === "search_transcripts") {
          dirSearchCalls.push({
            query: args?.query,
            caseSensitive: args?.caseSensitive,
          });
          return {
            root_dir: "C:/Transcripts",
            query: String(args?.query ?? ""),
            case_sensitive: Boolean(args?.caseSensitive),
            files_scanned: 1,
            total_matches: args?.caseSensitive ? 1 : 2,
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

    transcriptsStore.previewRootDir = "C:/Transcripts";
    transcriptsStore.activeTab = "preview";
    transcriptsStore.dirSearchQuery = "İstanbul";

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(TranscriptPage, { target });
    flushSync();

    await transcriptsStore.searchDirectory();
    flushSync();
    expect(dirSearchCalls).toEqual([{ query: "İstanbul", caseSensitive: false }]);

    const caseBtn = Array.from(target.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.trim() === "Aa"
    );
    expect(caseBtn).toBeDefined();
    caseBtn?.click();

    await vi.waitFor(() => {
      expect(dirSearchCalls).toHaveLength(2);
    });
    expect(dirSearchCalls[1]).toEqual({ query: "İstanbul", caseSensitive: true });

    unmount(comp);
  });

  it("PlayerPage forwards paired ffplay_audio_url when launching ffplay on split-DASH videos", async () => {
    const launchPayloads: Record<string, unknown>[] = [];
    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "resolve_player_preview") {
          return {
            title: "Split DASH 4K",
            webpage_url: "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
            html5_compatible: false,
            preview_stream: null,
            ffplay_stream_url: "https://cdn.example/video_av1.mp4",
            ffplay_audio_url: "https://cdn.example/audio_aac.m4a",
            recommend_ffplay: true,
            warning_code: "SPLIT_STREAMS_ONLY",
            warning_message: "Only separate video/audio streams available",
          } as T;
        }
        if (cmd === "launch_ffplay") {
          launchPayloads.push(args ?? {});
          return {
            pid: 4242,
            program: "ffplay.exe",
            args: ["-i", "pipe:0"],
            target: "https://cdn.example/video_av1.mp4",
            audio_target: "https://cdn.example/audio_aac.m4a",
            split_muxed: true,
            window_title: "Split DASH 4K",
          } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    uiStore.sendToPlayer("https://www.youtube.com/watch?v=aqz-KE-bpKQ", true, 19.5);

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(PlayerPage, { target });
    flushSync();

    await vi.waitFor(() => {
      expect(target.textContent).toContain("Split DASH 4K");
    });

    const ffplayBtn = Array.from(target.querySelectorAll<HTMLButtonElement>("button")).find((b) =>
      b.textContent?.includes("Open in ffplay")
    );
    expect(ffplayBtn).toBeDefined();
    ffplayBtn?.click();

    await vi.waitFor(() => {
      expect(launchPayloads).toHaveLength(1);
    });
    expect(launchPayloads[0]).toMatchObject({
      target: "https://cdn.example/video_av1.mp4",
      audioUrl: "https://cdn.example/audio_aac.m4a",
      startSeconds: 19.5,
      isDirectStream: true,
      windowTitle: "Split DASH 4K",
    });

    unmount(comp);
  });

  it("LogsPage bounds DOM rows under a 2,000-line burst and expands cleanly on Load Older / Show All", () => {
    for (let i = 1; i <= 2000; i += 1) {
      logsStore.append("download", i % 50 === 0 ? "error" : "stdout", `burst-line-${i}`);
    }
    expect(logsStore.entries).toHaveLength(2000);
    expect(logsStore.filteredEntries).toHaveLength(2000);
    expect(logsStore.errorCount).toBe(40);

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(LogsPage, { target });
    flushSync();

    const logContainer = target.querySelector<HTMLDivElement>('[role="log"]')!;
    // Initially bounded to 300 newest log rows (plus 1 banner header) instead of 2,000 rows
    expect(logContainer.textContent).toContain("Showing latest 300 of 2000 matching lines");
    expect(logContainer.textContent).toContain("burst-line-2000");
    expect(logContainer.textContent).toContain("burst-line-1701");
    expect(logContainer.textContent).not.toContain("burst-line-1700");

    // Clicking "Load 300 older" expands to 600 rows without snapping back
    const loadOlderBtn = Array.from(logContainer.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.includes("Load 300 older")
    );
    expect(loadOlderBtn).toBeDefined();
    loadOlderBtn?.click();
    flushSync();
    expect(logContainer.textContent).toContain("Showing latest 600 of 2000 matching lines");
    expect(logContainer.textContent).toContain("burst-line-1401");

    // Clicking "Show all" displays all 2,000 matching rows
    const showAllBtn = Array.from(logContainer.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.includes("Show all")
    );
    expect(showAllBtn).toBeDefined();
    showAllBtn?.click();
    flushSync();
    expect(logContainer.textContent).not.toContain("Showing latest");
    expect(logContainer.textContent).toContain("burst-line-1");
    expect(logContainer.textContent).toContain("burst-line-2000");

    // Copy plain text always exports all 2,000 filtered entries
    expect(logsStore.formatPlainText().split("\n")).toHaveLength(2000);

    unmount(comp);
  });
});
