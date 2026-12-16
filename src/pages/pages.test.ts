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
  type NativeDropEvent,
} from "../lib/api";
import { setLanguage } from "../lib/i18n/index.svelte";
import {
  clipboardStore,
  downloadsStore,
  historyStore,
  logsStore,
  queueStore,
  settingsStore,
  toastStore,
  toolsStore,
  transcriptsStore,
  uiStore,
} from "../lib/stores";
import HistoryPage from "./HistoryPage.svelte";
import DownloadPage from "./DownloadPage.svelte";
import LogsPage from "./LogsPage.svelte";
import PlayerPage from "./PlayerPage.svelte";
import QueuePage from "./QueuePage.svelte";
import SearchPage from "./SearchPage.svelte";
import TranscriptPage from "./TranscriptPage.svelte";

function resetAll() {
  clipboardStore.reset();
  downloadsStore.reset();
  queueStore.reset();
  transcriptsStore.reset();
  historyStore.reset();
  toolsStore.reset();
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
    const invoke = vi.fn().mockResolvedValue({ path: "out.md", video_count: 1, total_words: 1, estimated_tokens: 2 });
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
    expect(invoke).not.toHaveBeenCalled();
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
    queueStore.postQueueCountdown = { active: true, action: "quit_app", remaining_seconds: 22, total_seconds: 30 };
    flushSync();
    expect(document.querySelector('[role="alertdialog"]')?.textContent).toContain("Quit App");
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    await vi.waitFor(() => expect(queueStore.postQueueCountdown.active).toBe(false));
    expect(invoke).toHaveBeenCalledWith("cancel_post_queue_action", undefined);
    expect(uiStore.settingsOpen).toBe(true);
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
    queueStore.postQueueCountdown = { active: true, action: "sleep_system", remaining_seconds: 23, total_seconds: 30 };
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

  it("App window-wide drag & drop handles native .txt file drop and deduplicated browser link drop", async () => {
    let nativeDropCb: ((event: NativeDropEvent) => void) | null = null;
    const dropCalls: unknown[] = [];

    setNativeBridge({
      listenNativeFileDrop: async (handler) => {
        nativeDropCb = handler;
        return () => {};
      },
    });

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "get_settings") return createDefaultSettings() as T;
        if (cmd === "get_app_info") {
          return {
            name: "RPM's Media Tool",
            version: "3.3.0",
            app_id: "rpms.mediatool.downloader.3.0",
            platform: "windows",
          } as T;
        }
        if (cmd === "get_tools_status") return { managed_bin_dir: "C:/bin", all_available: true, tools: [] } as T;
        if (cmd === "detect_browser_profiles" || cmd === "list_history") return [] as T;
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

    await vi.waitFor(() => {
      expect(nativeDropCb).not.toBeNull();
    });

    // 1. Native .txt file drop -> triggers import_queue_drop with paths
    downloadsStore.options.custom_format = "137+140";
    (nativeDropCb as ((e: NativeDropEvent) => void) | null)?.({
      type: "drop",
      paths: ["C:/Temp/urls.txt"],
    });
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

    uiStore.sendToPlayer("https://www.youtube.com/watch?v=aqz-KE-bpKQ", true);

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
