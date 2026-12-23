import { flushSync, mount, unmount } from "svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "../../App.svelte";
import {
  createDefaultDownloadOptions, createDefaultSettings, createDefaultTranscriptRequest, resetApiTransport,
  setApiTransport, type CookieSource, type QueueItem, type ToolStatus, type TranscriptQueueItem,
} from "../api";
import { setLanguage } from "../i18n/index.svelte";
import { logsStore, queueStore, settingsStore, toastStore, toolsStore, transcriptsStore, uiStore } from "../stores";
import ErrorNotice from "./ErrorNotice.svelte";
import SettingsModal from "./SettingsModal.svelte";
import ToolStatusBanner from "./ToolStatusBanner.svelte";

const LOGIN = "Process error: ERROR: [youtube] abc: Sign in to confirm you’re not a bot.";
const FORBIDDEN = "Process error: ERROR: unable to download video data: HTTP Error 403: Forbidden";
const FIREFOX: CookieSource = { kind: "browser", browser: "firefox", profile: null };

let installed: string;
let latest: string | Error;
const calls: [string, Record<string, unknown> | undefined][] = [];
const count = (name: string) => calls.filter(([cmd]) => cmd === name).length;

function ytdlp(source: ToolStatus["source"] = "managed"): ToolStatus {
  return { tool: "yt-dlp", available: true, path: "D:/tools/yt-dlp.exe", source, version: installed, error: null };
}
function report(source?: ToolStatus["source"]) {
  return { managed_bin_dir: "C:/bin", all_available: true, tools: [ytdlp(source)] };
}
function button(text: string): HTMLButtonElement | undefined {
  return Array.from(document.querySelectorAll("button")).find((b) => b.textContent?.trim() === text);
}
function reset() {
  for (const store of [toolsStore, uiStore, settingsStore, logsStore, queueStore, transcriptsStore]) store.reset();
  toastStore.clear();
  resetApiTransport();
  setLanguage("en");
  document.body.innerHTML = "";
}

beforeEach(() => {
  reset();
  calls.length = 0;
  installed = "2026.09.01";
  latest = "2026.12.10";
  setApiTransport({
    async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
      calls.push([cmd, args]);
      switch (cmd) {
        case "get_latest_ytdlp_version":
          if (latest instanceof Error) throw latest;
          return latest as T;
        case "get_tools_status": return report() as T;
        case "get_settings": return settingsStore.data as T;
        case "save_settings": return args?.settings as T;
        case "install_or_update_tool":
          installed = "2026.12.10";
          return { tool: "yt-dlp", path: "C:/bin/yt-dlp.exe", version: installed, release_tag: installed,
            sha256: "a".repeat(64), installed_binaries: [] } as T;
        case "add_queue_item":
        case "add_transcript_queue_item":
          return { ...(args?.request as object), id: "new", status: "queued", progress_pct: 0, sort_order: 2 } as T;
        case "remove_queue_item":
        case "remove_transcript_queue_item": return true as T;
        default: throw { code: "INTERNAL_ERROR", message: `${cmd} is not mocked` };
      }
    },
    createChannel: (onmessage) => ({ onmessage }),
    isRuntimeAvailable: () => true,
  });
});
afterEach(() => {
  vi.useRealTimers();
  reset();
});

describe("ErrorNotice", () => {
  it("explains a known error, keeps the original text and opens the cookie dialog", async () => {
    const comp = mount(ErrorNotice, { target: document.body, props: { message: LOGIN } });
    flushSync();
    expect(document.body.textContent).toContain("The site wants you to sign in.");
    const details = document.querySelector("details")!;
    expect(details.open).toBe(false);
    expect(details.textContent).toContain(LOGIN);
    button("Choose Cookies")!.click();
    expect(uiStore.cookieModalOpen).toBe(true);
    await unmount(comp);
  });

  it("shows an unknown error unchanged and without buttons", async () => {
    const comp = mount(ErrorNotice, { target: document.body, props: { message: "Something odd" } });
    flushSync();
    expect(document.body.textContent?.trim()).toBe("Something odd");
    expect(document.querySelector("button, details")).toBeNull();
    await unmount(comp);
  });

  it("updates a managed yt-dlp, but not when it is current or runs from the user's own path", async () => {
    toolsStore.report = report();
    const comp = mount(ErrorNotice, { target: document.body, props: { message: FORBIDDEN } });
    flushSync();
    button("Update yt-dlp")!.click();
    await vi.waitFor(() => expect(toolsStore.isAnyInstalling).toBe(false));
    expect(calls).toContainEqual(["install_or_update_tool", { tool: "yt-dlp" }]);

    toolsStore.latestYtdlp = "2026.12.10";
    flushSync();
    expect(document.body.textContent).toContain("You already have the latest yt-dlp.");
    expect(document.querySelector("button")).toBeNull();

    installed = "my-fork";
    toolsStore.report = report("custom");
    flushSync();
    expect(document.body.textContent).not.toContain("You already have the latest");
    button("Manage Tools")!.click();
    expect(uiStore.settingsOpen).toBe(true);
    expect(count("install_or_update_tool")).toBe(1);
    await unmount(comp);
  });

  it("offers a queue retry only after different cookies are chosen", async () => {
    const onRetryWithCookies = vi.fn().mockResolvedValue(undefined);
    const props = { message: LOGIN, itemCookies: { ...FIREFOX, profile: undefined }, onRetryWithCookies };
    const comp = mount(ErrorNotice, { target: document.body, props });
    flushSync();
    const retry = () => Array.from(document.querySelectorAll("button")).find((b) => b.textContent?.includes("Retry with"));
    expect(retry()).toBeUndefined();
    uiStore.cookieSource = { ...FIREFOX };
    flushSync();
    expect(retry()).toBeUndefined();
    uiStore.cookieSource = { kind: "file", path: "C:/cookies.txt" };
    flushSync();
    expect(retry()!.textContent).toContain("Retry with cookies.txt cookies");
    retry()!.click();
    retry()!.click();
    expect(onRetryWithCookies).toHaveBeenCalledOnce();
    await unmount(comp);
  });

  it("requeues with the new cookies before removing the failed item", async () => {
    uiStore.cookieSource = { ...FIREFOX };
    const base = { id: "old", url: "https://example.com/v", status: "error" as const };
    const item = { ...base, title: "Clip", options: { ...createDefaultDownloadOptions(), output_dir: "D:/x" } } as unknown as QueueItem;
    queueStore.items = [item];
    await queueStore.retryWithSelectedCookies(item);
    const queueCalls = calls.filter(([cmd]) => cmd.endsWith("queue_item"));
    expect(queueCalls.map(([cmd]) => cmd)).toEqual(["add_queue_item", "remove_queue_item"]);
    expect(queueCalls[0][1]).toMatchObject({
      request: { url: base.url, title: "Clip", options: { output_dir: "D:/x", cookie_source: FIREFOX } },
    });
    expect(queueStore.items.map((i) => i.id)).toEqual(["new"]);

    calls.length = 0;
    const request = createDefaultTranscriptRequest();
    await transcriptsStore.retryWithSelectedCookies({ ...base, request } as unknown as TranscriptQueueItem);
    const transcriptCalls = calls.filter(([cmd]) => cmd.endsWith("queue_item"));
    expect(transcriptCalls.map(([cmd]) => cmd)).toEqual(["add_transcript_queue_item", "remove_transcript_queue_item"]);
    expect(transcriptCalls[0][1]).toMatchObject({ request: { url: base.url, request: { cookie_source: FIREFOX } } });
  });
});

describe("yt-dlp update notice", () => {
  const banner = () => document.body.textContent ?? "";

  it("appears for an older copy and disappears after the update", async () => {
    const comp = mount(ToolStatusBanner, { target: document.body });
    await toolsStore.refresh();
    flushSync();
    expect(banner()).not.toContain("is available");
    await toolsStore.checkYtdlpUpdate();
    flushSync();
    expect(banner()).toContain("yt-dlp 2026.12.10 is available. You have 2026.09.01.");
    button("Update")!.click();
    await vi.waitFor(() => expect(banner()).not.toContain("is available"));
    expect(calls).toContainEqual(["install_or_update_tool", { tool: "yt-dlp" }]);
    await unmount(comp);
  });

  it("stays closed for a dismissed version and returns for the next one", async () => {
    toolsStore.report = report();
    toolsStore.latestYtdlp = "2026.12.10";
    const comp = mount(ToolStatusBanner, { target: document.body });
    flushSync();
    document.querySelector<HTMLButtonElement>('button[aria-label="Close"]')!.click();
    flushSync();
    expect(banner()).not.toContain("is available");
    toolsStore.latestYtdlp = "2026.12.20";
    flushSync();
    expect(banner()).toContain("2026.12.20");
    settingsStore.data = { ...createDefaultSettings(), check_ytdlp_updates: false };
    flushSync();
    expect(banner()).not.toContain("is available");
    await unmount(comp);
  });

  it.each(["custom", "app_local"] as const)("points to settings for a %s copy", async (source) => {
    toolsStore.report = report(source);
    toolsStore.latestYtdlp = "2026.12.10";
    const comp = mount(ToolStatusBanner, { target: document.body });
    flushSync();
    expect(banner()).toContain("The app uses D:/tools/yt-dlp.exe.");
    expect(button("Update")).toBeUndefined();
    button("Manage Tools")!.click();
    expect(uiStore.settingsTab).toBe("tools");
    expect(count("install_or_update_tool")).toBe(0);
    await unmount(comp);
  });

  it("asks once a day and retries a failed check quietly", async () => {
    vi.useFakeTimers({ now: new Date("2026-12-23T08:00:00Z") });
    latest = new Error("offline");
    await toolsStore.checkYtdlpUpdate();
    expect(toolsStore.latestYtdlp).toBeNull();
    expect(toastStore.items).toEqual([]);
    latest = "2026.12.10";
    await Promise.all([toolsStore.checkYtdlpUpdate(), toolsStore.checkYtdlpUpdate()]);
    await toolsStore.checkYtdlpUpdate();
    expect(count("get_latest_ytdlp_version")).toBe(2);
    vi.advanceTimersByTime(24 * 60 * 60 * 1000);
    await toolsStore.checkYtdlpUpdate();
    expect(count("get_latest_ytdlp_version")).toBe(3);
  });

  it("checks at startup only while the setting is on", async () => {
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    settingsStore.data = { ...createDefaultSettings(), check_ytdlp_updates: false };
    const app = mount(App, { target: document.body });
    await vi.waitFor(() => expect(count("get_tools_status")).toBe(1));
    flushSync();
    expect(count("get_latest_ytdlp_version")).toBe(0);
    await settingsStore.updatePartial({ check_ytdlp_updates: true });
    flushSync();
    await vi.waitFor(() => expect(count("get_latest_ytdlp_version")).toBe(1));
    await settingsStore.updatePartial({ max_history: 60 });
    flushSync();
    expect(count("get_latest_ytdlp_version")).toBe(1);
    await unmount(app);
  });

  it("is switched off in Settings > Tools", async () => {
    uiStore.openSettings("tools");
    const comp = mount(SettingsModal, { target: document.body });
    flushSync();
    const label = Array.from(document.querySelectorAll("label"))
      .find((node) => node.textContent?.includes("Tell me when a new yt-dlp version is out"))!;
    expect(label.querySelector("input")!.checked).toBe(true);
    label.querySelector("input")!.click();
    button("Save")!.click();
    await vi.waitFor(() => expect(uiStore.settingsOpen).toBe(false));
    expect(settingsStore.data.check_ytdlp_updates).toBe(false);
    await unmount(comp);
  });
});
