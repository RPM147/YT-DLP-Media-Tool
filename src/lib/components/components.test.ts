import { flushSync, mount, unmount } from "svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "../../App.svelte";
import {
  createDefaultSettings,
  resetApiTransport,
  resetNativeBridge,
  setApiTransport,
  setNativeBridge,
  type EventChannelLike,
  type ToolsStatusReport,
} from "../api";
import { setLanguage } from "../i18n/index.svelte";
import {
  downloadsStore,
  historyStore,
  logsStore,
  queueStore,
  settingsStore,
  toastStore,
  toolsStore,
  transcriptsStore,
  uiStore,
} from "../stores";
import CookieLockedModal from "./CookieLockedModal.svelte";
import OptionsCard from "./OptionsCard.svelte";
import PlaylistModal from "./PlaylistModal.svelte";
import SettingsModal from "./SettingsModal.svelte";
import SpeedGraph from "./SpeedGraph.svelte";
import ToolStatusBanner from "./ToolStatusBanner.svelte";

function resetAll() {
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

describe("Svelte 5 component rendering and user interactions", () => {
  beforeEach(() => {
    resetAll();
  });

  afterEach(() => {
    resetAll();
  });

  it("ToolStatusBanner displays missing tools and invokes SHA256 install on click", async () => {
    const installCalls: string[] = [];
    const report: ToolsStatusReport = {
      managed_bin_dir: "C:/AppData/bin",
      all_available: false,
      tools: [
        { tool: "yt-dlp", available: false, path: null, source: null, version: null, error: null },
        { tool: "ffmpeg", available: true, path: "C:/ffmpeg.exe", source: "app_local", version: "7.1", error: null },
        { tool: "ffprobe", available: true, path: "C:/ffprobe.exe", source: "app_local", version: "7.1", error: null },
        { tool: "ffplay", available: true, path: "C:/ffplay.exe", source: "app_local", version: "7.1", error: null },
        { tool: "deno", available: true, path: "C:/deno.exe", source: "system_path", version: "2.9", error: null },
      ],
    };

    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "install_or_update_tool") {
          installCalls.push(String(args?.tool));
          return {
            tool: "yt-dlp",
            path: "C:/AppData/bin/yt-dlp.exe",
            version: "2026.08.19",
            release_tag: "2026.08.19",
            sha256: "b".repeat(64),
            installed_binaries: ["C:/AppData/bin/yt-dlp.exe"],
          } as T;
        }
        if (cmd === "get_tools_status") {
          return { ...report, all_available: true, tools: report.tools.map((x) => ({ ...x, available: true })) } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    toolsStore.report = report;

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(ToolStatusBanner, { target });
    flushSync();

    expect(target.textContent).toContain("External tools required: yt-dlp");
    const installBtn = Array.from(target.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Install yt-dlp")
    );
    expect(installBtn).toBeDefined();
    installBtn?.click();

    await vi.waitFor(() => {
      expect(installCalls).toEqual(["yt-dlp"]);
    });

    unmount(comp);
  });

  it("OptionsCard switches format automatically when Audio Only is chosen and disables thumbnail on webm", () => {
    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(OptionsCard, { target, props: { options: downloadsStore.options } });
    flushSync();

    const selects = target.querySelectorAll("select");
    const qualitySelect = selects[0] as HTMLSelectElement;
    const formatSelect = selects[1] as HTMLSelectElement;

    qualitySelect.value = "Audio Only";
    qualitySelect.dispatchEvent(new Event("change", { bubbles: true }));
    flushSync();
    expect(formatSelect.value).toBe("mp3");

    formatSelect.value = "webm";
    formatSelect.dispatchEvent(new Event("change", { bubbles: true }));
    flushSync();
    expect(qualitySelect.value).toBe("Best Quality");

    const checkboxes = target.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
    // checkboxes: embed_metadata, embed_thumbnail, subtitles, write_description
    expect(checkboxes[1].disabled).toBe(true);

    unmount(comp);
  });

  it("SpeedGraph renders current, peak, and average transfer readouts", () => {
    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(SpeedGraph, {
      target,
      props: {
        active: true,
        samples: [
          { timestamp: 1, bytesPerSec: 1024 * 1024 },
          { timestamp: 2, bytesPerSec: 3 * 1024 * 1024 },
        ],
      },
    });
    flushSync();

    expect(target.textContent).toContain("Live Transfer Speed");
    expect(target.textContent).toContain("3.00 MiB/s");
    expect(target.textContent).toContain("2.00 MiB/s");
    expect(target.querySelector("canvas")).not.toBeNull();

    unmount(comp);
  });

  it("CookieLockedModal triggers Retry Now and Retry Without Cookies callbacks", async () => {
    const retrySpy = vi.fn();
    uiStore.setCookieSource({ kind: "browser", browser: "chrome" });
    uiStore.openCookieLocked({
      browser: "chrome",
      detail: "database is locked",
      onRetry: retrySpy,
    });

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(CookieLockedModal, { target });
    flushSync();

    expect(target.textContent).toContain("Browser Cookie Database Locked");
    expect(target.textContent).toContain("Chrome");

    const retryWithoutBtn = Array.from(target.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Retry Without Cookies")
    );
    expect(retryWithoutBtn).toBeDefined();
    retryWithoutBtn?.click();
    flushSync();

    expect(uiStore.cookieSource).toEqual({ kind: "none" });
    expect(uiStore.cookieLocked).toBeNull();
    expect(retrySpy).toHaveBeenCalledWith({ withoutCookies: true });

    unmount(comp);
  });

  it("PlaylistModal applies range selection into downloadsStore.options.playlist_items", () => {
    uiStore.openPlaylistModal({
      url: "https://youtube.com/playlist?list=PL1",
      title: "Rust Series",
      loading: false,
      error: null,
      entries: [
        { index: 1, id: "v1", title: "Part 1", url: "https://youtube.com/watch?v=v1", duration: 60 },
        { index: 2, id: "v2", title: "Part 2", url: "https://youtube.com/watch?v=v2", duration: 120 },
        { index: 3, id: "v3", title: "Part 3", url: "https://youtube.com/watch?v=v3", duration: 180 },
      ],
    });

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(PlaylistModal, { target });
    flushSync();

    const rangeInput = target.querySelector<HTMLInputElement>('input[placeholder*="1-10"]');
    expect(rangeInput).not.toBeNull();
    if (rangeInput) {
      rangeInput.value = "1-2";
      rangeInput.dispatchEvent(new Event("input", { bubbles: true }));
    }
    const selectRangeBtn = Array.from(target.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Select Range")
    );
    selectRangeBtn?.click();
    flushSync();

    const applyDownloadBtn = Array.from(target.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Use for Download (2)")
    );
    expect(applyDownloadBtn).toBeDefined();
    applyDownloadBtn?.click();
    flushSync();

    expect(downloadsStore.options.playlist_items).toBe("1-2");
    expect(uiStore.playlistModal).toBeNull();

    unmount(comp);
  });

  it("SettingsModal switches between all 4 tabs and persists updated settings", async () => {
    let savedPayload: unknown = null;
    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "save_settings") {
          savedPayload = args?.settings;
          return args?.settings as T;
        }
        if (cmd === "get_tools_status") {
          return { managed_bin_dir: "C:/bin", all_available: true, tools: [] } as T;
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    uiStore.openSettings("general");
    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(SettingsModal, { target });
    flushSync();

    const tabs = target.querySelectorAll<HTMLButtonElement>('[role="tab"]');
    expect(tabs).toHaveLength(4);

    // Switch through Advanced, Transcripts, Tools & Updates tabs
    tabs[1].click();
    flushSync();
    expect(target.textContent).toContain("Max Parallel Queue Downloads");

    tabs[2].click();
    flushSync();
    expect(target.textContent).toContain("Output Format");

    tabs[3].click();
    flushSync();
    expect(target.textContent).toContain("Managed Binaries Folder");

    // Save settings
    const saveBtn = Array.from(target.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Save"
    );
    saveBtn?.click();

    await vi.waitFor(() => {
      expect(savedPayload).not.toBeNull();
      expect(uiStore.settingsOpen).toBe(false);
    });

    unmount(comp);
  });

  it("App shell bootstraps, navigates across all 7 pages, and switches EN <-> TR live", async () => {
    const defaults = createDefaultSettings();
    setNativeBridge({
      listenNativeFileDrop: async () => () => {},
    });
    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        switch (cmd) {
          case "get_app_info":
            return {
              name: "RPM's Media Tool",
              version: "3.0.0",
              app_id: "rpms.mediatool.downloader.3.0",
              platform: "windows",
            } as T;
          case "get_settings":
            return defaults as T;
          case "save_settings":
            return (args?.settings ?? defaults) as T;
          case "get_tools_status":
            return { managed_bin_dir: "C:/bin", all_available: true, tools: [] } as T;
          case "detect_browser_profiles":
            return [] as T;
          case "subscribe_queue_events":
          case "get_queue_snapshot":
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
          case "subscribe_transcript_events":
          case "get_transcript_queue_snapshot":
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
          case "list_history":
          case "list_transcript_jobs":
            return [] as T;
          default:
            return {} as T;
        }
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
      expect(settingsStore.loaded).toBe(true);
    });

    const expectedPages: [string, string][] = [
      ["Download", "Media Downloader"],
      ["Queue", "Download Queue"],
      ["Search", "YouTube Search"],
      ["Transcripts", "Transcript Archiver"],
      ["Player", "Media Player"],
      ["History", "Download History"],
      ["Logs", "Live Logs"],
    ];

    for (const [navLabel, heading] of expectedPages) {
      const navBtn = Array.from(target.querySelectorAll<HTMLButtonElement>("aside nav button")).find((b) =>
        b.textContent?.includes(navLabel)
      );
      expect(navBtn, `sidebar nav button "${navLabel}"`).toBeDefined();
      navBtn?.click();
      flushSync();
      expect(target.querySelector("main h1")?.textContent).toContain(heading);
    }

    // Switch language to TR via Sidebar button and verify Turkish heading renders reactively
    const langBtn = Array.from(target.querySelectorAll<HTMLButtonElement>("aside button")).find(
      (b) => b.textContent?.trim() === "EN"
    );
    expect(langBtn).toBeDefined();
    langBtn?.click();

    await vi.waitFor(() => {
      expect(target.querySelector("main h1")?.textContent).toContain("Canlı Günlükler");
    });

    unmount(comp);
  });
});
