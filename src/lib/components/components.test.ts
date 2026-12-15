import { flushSync, mount, unmount } from "svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "../../App.svelte";
import DownloadPage from "../../pages/DownloadPage.svelte";
import {
  createDefaultSettings,
  OUTPUT_TEMPLATE_PRESETS,
  resetApiTransport,
  resetNativeBridge,
  setApiTransport,
  setNativeBridge,
  type EventChannelLike,
  type ToolsStatusReport,
} from "../api";
import { setLanguage } from "../i18n/index.svelte";
import {
  applyThemeToDocument,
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
import CookieModal from "./CookieModal.svelte";
import OptionsCard from "./OptionsCard.svelte";
import PlaylistModal from "./PlaylistModal.svelte";
import PostQueueCountdownModal from "./PostQueueCountdownModal.svelte";
import PresetBar from "./PresetBar.svelte";
import StreamPicker from "./StreamPicker.svelte";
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

function findButton(text: string) {
  const button = Array.from(document.querySelectorAll("button")).find((b) => b.textContent?.trim() === text);
  if (!button) throw new Error("Missing button " + text);
  return button;
}

describe("Svelte 5 component rendering and user interactions", () => {
  beforeEach(() => {
    resetAll();
  });

  afterEach(() => {
    resetAll();
  });

  it("PresetBar applies, saves and deletes only custom presets and locks during downloads", async () => {
    downloadsStore.options.output_dir = "C:/video";
    downloadsStore.options.custom_format = "18";
    const comp = mount(PresetBar, { target: document.body });
    flushSync();
    const clean = findButton("1080p MP4 + SponsorBlock");
    clean.click();
    flushSync();
    expect(clean.getAttribute("aria-pressed")).toBe("true");
    expect(downloadsStore.options).toMatchObject({ quality: "1080p", custom_format: null });
    findButton("+ Save Preset").click();
    flushSync();
    expect(findButton("Save").disabled).toBe(true);
    const name = document.querySelector<HTMLInputElement>('input[maxlength="60"]')!;
    name.value = "  Travel  ";
    name.dispatchEvent(new Event("input", { bubbles: true }));
    document.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
    flushSync();
    findButton("Save").click();
    await vi.waitFor(() => expect(settingsStore.data.download_presets).toMatchObject([{ name: "Travel", output_dir: "C:/video" }]));
    flushSync();
    downloadsStore.options.output_dir = "D:/change";
    findButton("Travel").click();
    expect(downloadsStore.options.output_dir).toBe("C:/video");
    downloadsStore.status = "downloading";
    flushSync();
    const remove = document.querySelector<HTMLButtonElement>('button[aria-label="Delete preset Travel"]')!;
    expect(remove.disabled && clean.disabled).toBe(true);
    downloadsStore.status = "idle";
    flushSync();
    remove.click();
    await vi.waitFor(() => expect(settingsStore.data.download_presets).toEqual([]));
    settingsStore.data.download_presets = Array.from({ length: 50 }, (_, i) => ({
      ...downloadsStore.options, id: "test" + i, name: "Saved " + i,
    }));
    flushSync();
    expect(findButton("+ Save Preset").disabled).toBe(true);
    await unmount(comp);
  });

  it("StreamPicker filters tracks, combines selections, resets and respects audio-only mode", async () => {
    downloadsStore.videoInfo = {
      id: "v", title: "Sample", webpage_url: "https://example.org", is_playlist: false, entries: [], duration: 10,
      formats: [
        { format_id: "137", ext: "mp4", vcodec: "avc1.2", height: 1080 },
        { format_id: "248", ext: "webm", vcodec: "vp9", height: 1080, dynamic_range: "HDR10", filesize: 1000000 },
        { format_id: "140", ext: "m4a", acodec: "mp4a", language: "en", format_note: "Original" },
        { format_id: "251", ext: "webm", acodec: "opus", language: "tr", format_note: "Dub", audio_channels: 2, abr: 128 },
        { format_id: "18", ext: "mp4", vcodec: "avc1", acodec: "mp4a" },
      ],
    };
    const comp = mount(StreamPicker, { target: document.body });
    flushSync();
    document.querySelector<HTMLButtonElement>("button[aria-expanded]")!.click();
    flushSync();
    const row = (id: string) => Array.from(document.querySelectorAll("button"))
      .find((b) => b.textContent?.trim().startsWith(id + " ·"));
    row("18")!.click();
    flushSync();
    expect(downloadsStore.options.custom_format).toBe("18");
    findButton("VP9").click();
    findButton("tr").click();
    flushSync();
    expect(row("137")).toBeUndefined();
    expect(row("140")).toBeUndefined();
    expect(row("251")!.textContent).toContain("Opus · tr · Dub · 2 ch");
    row("248")!.click();
    flushSync();
    expect(downloadsStore.options.custom_format).toBe("248+bestaudio");
    row("251")!.click();
    flushSync();
    expect(downloadsStore.options.custom_format).toBe("248+251");
    expect(row("248")!.textContent).toContain("HDR10");
    expect(document.body.textContent).toContain("~1.11 MiB");
    expect(document.body.textContent).toContain("Try MKV");
    findButton("Reset to Auto").click();
    flushSync();
    expect(downloadsStore.options.custom_format).toBeNull();
    downloadsStore.options.quality = "Audio Only";
    flushSync();
    expect(row("248")).toBeUndefined();
    row("251")!.click();
    expect(downloadsStore.options.custom_format).toBe("251");
    await unmount(comp);
  });

  it("PostQueueCountdownModal tracks live ticks and cancels the pending action", async () => {
    const invoke = vi.fn().mockRejectedValueOnce(new Error("Busy")).mockResolvedValue(true);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    const comp = mount(PostQueueCountdownModal, { target: document.body });
    flushSync();
    expect(document.querySelector("dialog")).toBeNull();
    queueStore.postQueueCountdown = { active: true, action: "sleep_system", remaining_seconds: 30, total_seconds: 30 };
    flushSync();
    const dialog = document.querySelector('[role="alertdialog"]')!;
    expect(dialog.textContent).toContain("Put PC to Sleep");
    queueStore.postQueueCountdown.remaining_seconds = 12;
    flushSync();
    expect(dialog.textContent).toContain("12s");
    expect(dialog.querySelector("progress")!.position).toBe(0.4);
    findButton("Cancel Action").click();
    await vi.waitFor(() => expect(dialog.querySelector('[role="alert"]')?.textContent).toContain("Busy"));
    findButton("Cancel Action").click();
    await vi.waitFor(() => expect(document.querySelector("dialog")).toBeNull());
    expect(invoke).toHaveBeenCalledWith("cancel_post_queue_action", undefined);
    expect(queueStore.postQueueCancelError).toBe("");
    await unmount(comp);
  });

  it("SettingsModal saves sleep and archive defaults and confirms clearing only the active file", async () => {
    const path = "C:/data/archive.txt";
    const openLocalPath = vi.fn().mockResolvedValue(undefined);
    const pickFile = vi.fn().mockResolvedValue("D:/other.txt");
    setNativeBridge({ openLocalPath, pickFile });
    let count = 3;
    const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "save_settings") return args?.settings;
      if (cmd === "get_tools_status") return { all_available: true, tools: [] };
      if (cmd === "get_download_archive_status") return { path, exists: !!count, entry_count: count, file_size_bytes: 32 };
      if (cmd === "clear_download_archive") {
        count = 0;
        return 3;
      }
      return {};
    });
    setApiTransport({ invoke: <T>(cmd: string, args?: Record<string, unknown>) => invoke(cmd, args) as Promise<T>,
      createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    uiStore.openSettings("general");
    const comp = mount(SettingsModal, { target: document.body });
    flushSync();
    const checkbox = (text: string) => Array.from(document.querySelectorAll("label"))
      .find((node) => node.textContent?.includes(text))!.querySelector("input")!;
    checkbox("Keep the PC awake").click();
    expect(settingsStore.data.prevent_sleep_while_active).toBe(true);
    findButton("Advanced").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("Recorded entries: 3"));
    checkbox("Skip archived videos by default").click();
    findButton("Open Folder").click();
    expect(openLocalPath).toHaveBeenCalledWith("C:/data/");
    findButton("Browse").click();
    await vi.waitFor(() => expect(findButton("Clear Archive").disabled).toBe(true));
    expect(pickFile).toHaveBeenCalledWith(expect.any(String), [{ name: "Text files", extensions: ["txt"] }], path);
    findButton("Use default path").click();
    flushSync();
    findButton("Clear Archive").click();
    flushSync();
    expect(document.querySelector('[role="alert"]')!.textContent).toContain(path);
    expect(count).toBe(3);
    findButton("Click again to confirm").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("Recorded entries: 0"));
    expect(count).toBe(0);
    findButton("Save").click();
    await vi.waitFor(() => expect(uiStore.settingsOpen).toBe(false));
    expect(settingsStore.data).toMatchObject({ prevent_sleep_while_active: false, use_download_archive: true });
    expect(downloadsStore.options.use_download_archive).toBe(true);
    await unmount(comp);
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

  it("OptionsCard toggles chapters and shows active advanced controls only outside compact mode", () => {
    const target = document.createElement("div");
    document.body.appendChild(target);
    const options = downloadsStore.options;
    const comp = mount(OptionsCard, { target, props: { options } });
    flushSync();
    const chapters = Array.from(target.querySelectorAll("label")).find((label) =>
      label.textContent?.includes("Embed Chapters")
    )!;
    chapters.querySelector("input")!.click();
    expect(options.embed_chapters).toBe(true);
    const advanced = target.querySelector<HTMLButtonElement>("button[aria-expanded]")!;
    expect(advanced.textContent).toContain("Advanced Controls");
    expect(target.textContent).not.toContain("Rate Limit");
    advanced.click();
    flushSync();
    const intro = target.querySelector<HTMLInputElement>('input[value="intro"]')!;
    expect(intro.disabled).toBe(true);
    const mode = target.querySelector<HTMLOptionElement>('option[value="mark"]')!.parentElement as HTMLSelectElement;
    mode.value = "mark";
    mode.dispatchEvent(new Event("change", { bubbles: true }));
    flushSync();
    expect(intro.disabled).toBe(false);
    intro.click();
    const rate = target.querySelector<HTMLInputElement>('input[placeholder*="500K"]')!;
    rate.value = "2M";
    rate.dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
    expect(options.sponsorblock_categories).toEqual(["sponsor", "intro"]);
    expect(options.rate_limit).toBe("2M");
    expect(advanced.querySelector(".badge-accent")?.textContent).toBe("2");
    advanced.click();
    flushSync();
    expect(target.textContent).not.toContain("Rate Limit");
    unmount(comp);
    const compact = mount(OptionsCard, { target, props: { options, compact: true } });
    flushSync();
    expect(target.textContent).not.toContain("Advanced Controls");
    unmount(compact);
  });

  it("SettingsModal edits advanced defaults in an isolated draft and applies them on save", async () => {
    const target = document.createElement("div");
    document.body.appendChild(target);
    uiStore.openSettings("advanced");
    const comp = mount(SettingsModal, { target });
    flushSync();
    const button = (text: string) => Array.from(target.querySelectorAll("button"))
      .find((b) => b.textContent?.trim() === text)!;
    const input = (label: string) => Array.from(target.querySelectorAll("label"))
      .find((el) => el.textContent?.includes(label))!.querySelector("input")!;
    button(OUTPUT_TEMPLATE_PRESETS[2]).click();
    input("Embed Chapters").click();
    expect(input("Proxy URL").type).toBe("password");
    for (const [label, value] of [["Rate Limit", "2M"], ["Proxy URL", "socks5://localhost:1080"]]) {
      const field = input(label);
      field.value = value;
      field.dispatchEvent(new Event("input", { bubbles: true }));
    }
    const mode = target.querySelector("select")!;
    mode.value = "remove";
    mode.dispatchEvent(new Event("change", { bubbles: true }));
    flushSync();
    input("Sponsors").click();
    flushSync();
    button("Save").click();
    flushSync();
    expect(uiStore.settingsOpen).toBe(true);
    expect(target.querySelector('[role="alert"]')?.textContent).toContain("Select at least one");
    input("Sponsors").click();
    input("Intro").click();
    flushSync();
    expect(input("Output Filename Template").value).toBe(OUTPUT_TEMPLATE_PRESETS[2]);
    expect(settingsStore.data.sponsorblock_categories).toEqual(["sponsor"]);
    button("Save").click();
    await vi.waitFor(() => expect(uiStore.settingsOpen).toBe(false));
    expect(downloadsStore.options).toMatchObject({
      output_template: OUTPUT_TEMPLATE_PRESETS[2], rate_limit: "2M", proxy_url: "socks5://localhost:1080",
      embed_chapters: true, sponsorblock_mode: "remove", sponsorblock_categories: ["sponsor", "intro"],
    });
    unmount(comp);
  });

  it("SettingsModal only checks on click and opens release links and copies the digest", async () => {
    const release = {
      current_version: "3.2.0", latest_version: "3.2.1", latest_tag: "v3.2.1",
      update_available: true, release_url: "https://example.com/release",
      installer_url: "https://example.com/setup.exe", checksum_url: "https://example.com/setup.sha256",
      installer_sha256: "ab".repeat(32),
    };
    const invoke = vi.fn().mockResolvedValueOnce(release)
      .mockResolvedValueOnce({ ...release, update_available: false })
      .mockRejectedValueOnce({ code: "NETWORK_ERROR", message: "Offline" });
    const openExternalUrl = vi.fn();
    const copyToClipboard = vi.fn().mockResolvedValue(true);
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    setNativeBridge({ openExternalUrl, copyToClipboard });
    toolsStore.report = { managed_bin_dir: "C:/bin", all_available: true, tools: [] };
    const target = document.createElement("div");
    document.body.appendChild(target);
    uiStore.openSettings("tools");
    const comp = mount(SettingsModal, { target });
    flushSync();
    const button = (text: string) => Array.from(target.querySelectorAll("button"))
      .find((b) => b.textContent?.trim() === text)!;
    expect(target.textContent).toContain("v3.2.0");
    expect(invoke).not.toHaveBeenCalled();
    button("Check for Updates").click();
    await vi.waitFor(() => expect(target.textContent).toContain(release.latest_tag));
    expect(invoke).toHaveBeenCalledWith("check_app_update", undefined);
    button("Open Release Page").click();
    button("Download Installer").click();
    button("SHA256 Checksum").click();
    expect(openExternalUrl.mock.calls).toEqual([[release.release_url], [release.installer_url], [release.checksum_url]]);
    target.querySelector<HTMLButtonElement>('button[aria-label="Copy"]')!.click();
    expect(copyToClipboard).toHaveBeenCalledWith(release.installer_sha256);
    button("Check for Updates").click();
    await vi.waitFor(() => expect(target.textContent).toContain("Up to date"));
    expect(target.textContent).not.toContain("Download Installer");
    button("Check for Updates").click();
    await vi.waitFor(() => expect(target.querySelector('[role="alert"]')?.textContent).toContain("Offline"));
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
    // checkboxes: embed_metadata, embed_thumbnail, subtitles, write_description, embed_chapters
    expect(checkboxes[1].disabled).toBe(true);
    expect(checkboxes[1].checked).toBe(false);

    // Clearing subtitle languages input must not snap "en" back mid-keystroke; defaults on blur
    checkboxes[2].click();
    flushSync();
    const subLangInput = target.querySelector<HTMLInputElement>('input[placeholder="en,tr"]');
    expect(subLangInput).not.toBeNull();
    if (subLangInput) {
      subLangInput.value = "";
      subLangInput.dispatchEvent(new Event("input", { bubbles: true }));
      flushSync();
      expect(subLangInput.value).toBe("");

      subLangInput.dispatchEvent(new Event("blur", { bubbles: true }));
      flushSync();
      expect(subLangInput.value).toBe("en");
    }

    unmount(comp);
  });

  it("SpeedGraph renders metrics and redraws canvas reactively on language/theme switch", () => {
    const fillTexts: string[] = [];
    const mockCtx = {
      setTransform: vi.fn(),
      clearRect: vi.fn(),
      setLineDash: vi.fn(),
      beginPath: vi.fn(),
      moveTo: vi.fn(),
      lineTo: vi.fn(),
      quadraticCurveTo: vi.fn(),
      closePath: vi.fn(),
      stroke: vi.fn(),
      fill: vi.fn(),
      arc: vi.fn(),
      createLinearGradient: vi.fn(() => ({ addColorStop: vi.fn() })),
      fillText: vi.fn((txt: string) => {
        fillTexts.push(txt);
      }),
    };
    const getCtxSpy = vi
      .spyOn(HTMLCanvasElement.prototype, "getContext")
      .mockReturnValue(mockCtx as unknown as CanvasRenderingContext2D);
    const rafSpy = vi
      .spyOn(window, "requestAnimationFrame")
      .mockImplementation((cb) => {
        cb(0);
        return 1;
      });

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(SpeedGraph, {
      target,
      props: {
        active: false,
        samples: [],
      },
    });
    flushSync();
    expect(fillTexts).toContain("Waiting for transfer telemetry...");

    // Switching language to TR must redraw the canvas with Turkish waiting string
    setLanguage("tr");
    flushSync();
    expect(fillTexts).toContain("Aktarım verisi bekleniyor...");

    unmount(comp);

    // Also verify numeric telemetry readouts with samples
    setLanguage("en");
    const target2 = document.createElement("div");
    document.body.appendChild(target2);
    const comp2 = mount(SpeedGraph, {
      target: target2,
      props: {
        active: true,
        samples: [
          { timestamp: 1, bytesPerSec: 1024 * 1024 },
          { timestamp: 2, bytesPerSec: 3 * 1024 * 1024 },
        ],
      },
    });
    flushSync();
    expect(target2.textContent).toContain("Live Transfer Speed");
    expect(target2.textContent).toContain("3.00 MiB/s");
    expect(target2.textContent).toContain("2.00 MiB/s");

    unmount(comp2);
    getCtxSpy.mockRestore();
    rafSpy.mockRestore();
  });

  it("SpeedGraph coalesces >60Hz bursts without rAF starvation, avoids canvas reallocation, and bounds tip arc", () => {
    const arcCalls: [number, number, number][] = [];
    const mockCtx = {
      setTransform: vi.fn(),
      clearRect: vi.fn(),
      setLineDash: vi.fn(),
      beginPath: vi.fn(),
      moveTo: vi.fn(),
      lineTo: vi.fn(),
      quadraticCurveTo: vi.fn(),
      closePath: vi.fn(),
      stroke: vi.fn(),
      fill: vi.fn(),
      arc: vi.fn((x: number, y: number, r: number) => {
        arcCalls.push([x, y, r]);
      }),
      createLinearGradient: vi.fn(() => ({ addColorStop: vi.fn() })),
      fillText: vi.fn(),
    };
    const getCtxSpy = vi
      .spyOn(HTMLCanvasElement.prototype, "getContext")
      .mockReturnValue(mockCtx as unknown as CanvasRenderingContext2D);

    const queuedFrames = new Map<number, FrameRequestCallback>();
    let nextRafId = 1;
    const rafSpy = vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextRafId++;
      queuedFrames.set(id, cb);
      return id;
    });
    const cancelSpy = vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      queuedFrames.delete(id);
    });

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(DownloadPage, { target });
    flushSync();

    // Flush initial mount frame so baseline canvas dimensions are established
    for (const [id, cb] of Array.from(queuedFrames.entries())) {
      queuedFrames.delete(id);
      cb(0);
    }

    const canvas = target.querySelector("canvas")!;
    let widthAssignments = 0;
    const widthDesc = Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype, "width")!;
    Object.defineProperty(canvas, "width", {
      get() {
        return widthDesc.get!.call(this);
      },
      set(v: number) {
        widthAssignments += 1;
        return widthDesc.set!.call(this, v);
      },
      configurable: true,
    });

    // Simulate a burst of 40 rapid (>60Hz) progress events via downloadsStore before next vsync
    for (let i = 1; i <= 40; i += 1) {
      downloadsStore.handleEvent({
        event: "progress",
        download_id: "burst-1",
        percent: i * 2,
        downloaded_bytes: i * 100_000,
        total_bytes: 5_000_000,
        speed_bytes_per_sec: i * 125_000,
        speed_text: "1.0 MiB/s",
        eta_seconds: 10,
        eta_text: "00:10",
      });
      flushSync();
    }

    // Pending rAF must NOT have been cancelled/starved during the burst!
    expect(cancelSpy).not.toHaveBeenCalled();
    expect(queuedFrames.size).toBe(1);

    // Flush the single coalesced animation frame
    for (const [id, cb] of Array.from(queuedFrames.entries())) {
      queuedFrames.delete(id);
      cb(16);
    }
    expect(widthAssignments).toBe(0);
    expect(mockCtx.stroke).toHaveBeenCalled();

    // Active pulse dot must stay strictly inside canvas bounds [4, width - 4]
    const lastArc = arcCalls.at(-1);
    expect(lastArc).toBeDefined();
    expect(lastArc![0]).toBeGreaterThanOrEqual(4);
    expect(lastArc![0]).toBeLessThanOrEqual(480 - 4);

    // Trigger another burst and flush: canvas backing buffer must still NOT reallocate
    downloadsStore.handleEvent({
      event: "progress",
      download_id: "burst-1",
      percent: 95,
      downloaded_bytes: 4_750_000,
      total_bytes: 5_000_000,
      speed_bytes_per_sec: 6_000_000,
      speed_text: "6.0 MiB/s",
      eta_seconds: 1,
      eta_text: "00:01",
    });
    flushSync();
    for (const [id, cb] of Array.from(queuedFrames.entries())) {
      queuedFrames.delete(id);
      cb(32);
    }
    expect(widthAssignments).toBe(0);

    // Direct live theme preview (e.g. SettingsModal previewVisuals without mutating settingsStore.data)
    // must invalidate SpeedGraph's color cache and repaint with the new --accent color.
    const strokeStyles: string[] = [];
    let currentStrokeStyle = "";
    Object.defineProperty(mockCtx, "strokeStyle", {
      get: () => currentStrokeStyle,
      set: (val: string) => {
        currentStrokeStyle = val;
        strokeStyles.push(val);
      },
      configurable: true,
    });
    applyThemeToDocument("light", "#a6e3a1");
    flushSync();
    for (const [id, cb] of Array.from(queuedFrames.entries())) {
      queuedFrames.delete(id);
      cb(48);
    }
    expect(strokeStyles).toContain("#a6e3a1");

    unmount(comp);
    getCtxSpy.mockRestore();
    rafSpy.mockRestore();
    cancelSpy.mockRestore();
  });

  it("CookieLockedModal triggers Retry Now and Retry Without Cookies callbacks", async () => {
    const retrySpy = vi.fn();
    const invoke = vi.fn().mockResolvedValue({});
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    settingsStore.data.cookie_source = { kind: "browser", browser: "chrome" };
    uiStore.applySettingsDefaults(settingsStore.data);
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
    expect(invoke).toHaveBeenCalledWith("save_settings", {
      settings: expect.objectContaining({ cookie_source: { kind: "none" } }),
    });
    await vi.waitFor(() => expect(retrySpy).toHaveBeenCalledWith({ withoutCookies: true }));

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
        { index: 4, id: "v4", title: "Part 4 (after gap)", url: "https://youtube.com/watch?v=v4", duration: 180 },
        { index: 5, id: "v5", title: "Part 5", url: "https://youtube.com/watch?v=v5", duration: 240 },
      ],
    });

    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(PlaylistModal, { target });
    flushSync();

    const rangeInput = target.querySelector<HTMLInputElement>('input[placeholder*="1-10"]');
    expect(rangeInput).not.toBeNull();
    if (rangeInput) {
      rangeInput.value = "1-5";
      rangeInput.dispatchEvent(new Event("input", { bubbles: true }));
    }
    const selectRangeBtn = Array.from(target.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Select Range")
    );
    selectRangeBtn?.click();
    flushSync();

    // Must select ONLY real entries {1,2,4,5} (4 items), NOT phantom index 3!
    const applyDownloadBtn = Array.from(target.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Use for Download (4)")
    );
    expect(applyDownloadBtn).toBeDefined();
    applyDownloadBtn?.click();
    flushSync();

    expect(downloadsStore.options.playlist_items).toBe("1-2,4-5");
    expect(uiStore.playlistModal).toBeNull();

    unmount(comp);
  });

  it("CookieModal preserves user selection when browser profile scan resolves asynchronously", async () => {
    let resolveProfiles!: (profiles: unknown) => void;
    const saved = vi.fn();
    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        if (cmd === "save_settings") {
          saved(args?.settings);
          return args?.settings as T;
        }
        if (cmd === "detect_browser_profiles") {
          return new Promise<T>((resolve) => {
            resolveProfiles = resolve as (profiles: unknown) => void;
          });
        }
        return {} as T;
      },
      createChannel<T>(onMessage: (e: T) => void): EventChannelLike<T> {
        return { onmessage: onMessage };
      },
      isRuntimeAvailable: () => true,
    });

    uiStore.openCookieModal();
    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(CookieModal, { target });
    flushSync();

    // User immediately chooses "From Browser" and clicks "firefox" before scan completes
    const fromBrowserBtn = Array.from(target.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.includes("From Browser")
    );
    fromBrowserBtn?.click();
    flushSync();

    const firefoxBtn = Array.from(target.querySelectorAll<HTMLButtonElement>("button")).find((b) =>
      b.textContent?.toLowerCase().includes("firefox")
    );
    firefoxBtn?.click();
    flushSync();

    // Now async scan finishes reporting Chrome as detected — must NOT reset mode or firefox!
    resolveProfiles([
      { browser: "chrome", detected: true, profile_path: "C:/Chrome", profiles: ["Default"] },
      { browser: "firefox", detected: true, profile_path: "C:/Firefox", profiles: ["default-release"] },
    ]);
    await vi.waitFor(() => {
      expect(uiStore.browserProfiles.length).toBe(2);
    });
    flushSync();

    const applyBtn = Array.from(target.querySelectorAll<HTMLButtonElement>("button")).find(
      (b) => b.textContent?.trim() === "Apply"
    );
    applyBtn?.click();
    flushSync();

    expect(uiStore.cookieSource).toEqual({
      kind: "browser",
      browser: "firefox",
      profile: null,
    });
    await vi.waitFor(() => expect(uiStore.cookieModalOpen).toBe(false));
    expect(saved).toHaveBeenCalledWith(expect.objectContaining({ cookie_source: uiStore.cookieSource }));
    expect(toastStore.items.map((item) => item.variant)).toEqual(["success"]);

    unmount(comp);
  });

  it("CookieModal does not report success if saving fails", async () => {
    const invoke = vi.fn().mockRejectedValue(new Error("Save failed"));
    setApiTransport({ invoke, createChannel: (onmessage) => ({ onmessage }), isRuntimeAvailable: () => true });
    uiStore.cookieModalOpen = true;
    const target = document.createElement("div");
    const comp = mount(CookieModal, { target });
    flushSync();
    Array.from(target.querySelectorAll("button")).find((b) => b.textContent?.trim() === "Apply")?.click();
    await vi.waitFor(() => expect(uiStore.cookieModalOpen).toBe(false));
    expect(toastStore.items.map((item) => item.variant)).toEqual(["error"]);
    unmount(comp);
  });

  it("SettingsModal reverts unsaved theme preview when closed via Escape/closeTopmostModal", () => {
    settingsStore.data = {
      ...createDefaultSettings(),
      theme_mode: "dark",
      theme_accent: "#89b4fa",
    };
    document.documentElement.setAttribute("data-theme", "mocha");
    document.documentElement.style.setProperty("--accent", "#89b4fa");

    uiStore.openSettings("general");
    const target = document.createElement("div");
    document.body.appendChild(target);
    const comp = mount(SettingsModal, { target });
    flushSync();

    // Preview Catppuccin Latte + Pink accent without saving
    const latteBtn = Array.from(target.querySelectorAll<HTMLButtonElement>("button")).find((b) =>
      b.textContent?.includes("Catppuccin Latte")
    );
    latteBtn?.click();
    const pinkSwatch = target.querySelector<HTMLButtonElement>('button[aria-label="Pink"]');
    pinkSwatch?.click();
    flushSync();

    expect(document.documentElement.getAttribute("data-theme")).toBe("latte");
    expect(document.documentElement.style.getPropertyValue("--accent")).toBe("#f5c2e7");

    // Simulate Escape closing topmost modal
    uiStore.closeTopmostModal();
    flushSync();

    expect(uiStore.settingsOpen).toBe(false);
    expect(document.documentElement.getAttribute("data-theme")).toBe("mocha");
    expect(document.documentElement.style.getPropertyValue("--accent")).toBe("#89b4fa");

    unmount(comp);
  });

  it("SettingsModal switches between all 4 tabs and persists updated settings", async () => {
    settingsStore.data.cookie_source = { kind: "file", path: "cookies.txt" };
    uiStore.applySettingsDefaults(settingsStore.data);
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

    Array.from(target.querySelectorAll("button")).find((b) => b.textContent?.includes("Reset Defaults"))?.click();
    flushSync();
    expect(uiStore.cookieSource.kind).toBe("file");
    const saveBtn = Array.from(target.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Save"
    );
    saveBtn?.click();

    await vi.waitFor(() => {
      expect(savedPayload).toMatchObject({ cookie_source: { kind: "none" } });
      expect(uiStore.cookieSource).toEqual({ kind: "none" });
      expect(uiStore.settingsOpen).toBe(false);
    });

    unmount(comp);
  });

  it("App shell bootstraps, navigates across all 7 pages, and switches EN <-> TR live", async () => {
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    const defaults = createDefaultSettings();
    defaults.cookie_source = { kind: "browser", browser: "edge", profile: "Work" };
    const saved = vi.fn();
    setNativeBridge({
      listenNativeFileDrop: async () => () => {},
    });
    setApiTransport({
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        switch (cmd) {
          case "get_app_info":
            return {
              name: "RPM's Media Tool",
              version: "3.2.0",
              app_id: "rpms.mediatool.downloader.3.0",
              platform: "windows",
            } as T;
          case "get_settings":
            return defaults as T;
          case "save_settings":
            saved();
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
      expect(uiStore.cookieSource).toEqual(defaults.cookie_source);
    });
    expect(saved).not.toHaveBeenCalled();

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
