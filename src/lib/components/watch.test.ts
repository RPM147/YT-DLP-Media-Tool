import { flushSync, mount, unmount } from "svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "../../App.svelte";
import QueuePage from "../../pages/QueuePage.svelte";
import WatchPage from "../../pages/WatchPage.svelte";
import {
  createDefaultDownloadOptions, createDefaultSettings, createDefaultTranscriptRequest, resetApiTransport,
  resetNativeBridge, setApiTransport, setNativeBridge, type Watch, type WatchAddRequest, type WatchSnapshot,
  type WatchVideo,
} from "../api";
import { setLanguage } from "../i18n/index.svelte";
import {
  downloadsStore, logsStore, queueStore, settingsStore, toastStore, toolsStore, transcriptsStore, uiStore,
  watchesStore,
} from "../stores";
import { watchErrorText, youtubeChannelTab } from "../utils/watch";
import PlaylistModal from "./PlaylistModal.svelte";
import SettingsModal from "./SettingsModal.svelte";
import Sidebar from "./Sidebar.svelte";
import ToolStatusBanner from "./ToolStatusBanner.svelte";
import WatchModal from "./WatchModal.svelte";

const calls: [string, Record<string, unknown>][] = [];
let replies: Record<string, unknown>;
const sent = (name: string) => calls.filter(([cmd]) => cmd === name).map(([, args]) => args);

function watch(id: string, extra: Partial<Watch> = {}): Watch {
  return {
    id, url: `https://www.youtube.com/@${id}/videos`, title: `${id} - Videos`, enabled: true,
    created_at: "2026-12-23T08:00:00Z", last_checked_at: Date.now(), last_error: null, new_count: 0,
    config: {
      target: "video", action: "notify",
      options: { ...createDefaultDownloadOptions(), output_dir: "D:/old", quality: "720p" },
      transcript: { ...createDefaultTranscriptRequest(), output_dir: "D:/texts" },
    },
    ...extra,
  };
}
function video(id: string, wants_video = true, wants_transcript = false): WatchVideo {
  return {
    watch_id: "demo", video_id: id, title: `Title ${id}`, url: `https://youtu.be/${id}`, duration: 65,
    first_seen_at: 1, wants_video, wants_transcript,
  };
}
function button(text: string, root: ParentNode = document): HTMLButtonElement {
  const found = Array.from(root.querySelectorAll("button")).find((b) => b.textContent?.trim() === text);
  if (!found) throw new Error(`No button "${text}" in: ${root.textContent}`);
  return found;
}
function select(label: string): HTMLSelectElement {
  return Array.from(document.querySelectorAll("label"))
    .find((node) => node.querySelector("select") && node.textContent?.includes(label))!.querySelector("select")!;
}
function choose(label: string, value: string) {
  const el = select(label);
  el.value = value;
  el.dispatchEvent(new Event("change", { bubbles: true }));
  flushSync();
}
function reset() {
  for (const store of [
    toolsStore, uiStore, settingsStore, logsStore, queueStore, transcriptsStore, downloadsStore, watchesStore,
  ]) store.reset();
  toastStore.clear();
  resetApiTransport();
  resetNativeBridge();
  setLanguage("en");
  document.body.innerHTML = "";
}

beforeEach(() => {
  reset();
  calls.length = 0;
  replies = {
    get_settings: createDefaultSettings(),
    get_tools_status: { managed_bin_dir: "", all_available: true, tools: [] },
    subscribe_watch_events: { watches: [], videos: [] } satisfies WatchSnapshot,
    update_watch: null,
    remove_watch: true,
    get_autostart: false,
    set_autostart: null,
    check_watches: { checked: 1, new_count: 0, failed: 0 },
    handle_watch_videos: { added: 1, waiting: false },
  };
  setApiTransport({
    async invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
      calls.push([cmd, args]);
      if (cmd === "save_settings") return args.settings as T;
      const reply = replies[cmd];
      if (reply === undefined) throw { code: "INTERNAL_ERROR", message: `${cmd} is not mocked` };
      if (reply instanceof Error) throw { code: "VALIDATION_ERROR", message: reply.message };
      return reply as T;
    },
    createChannel: (onmessage) => ({ onmessage }),
    isRuntimeAvailable: () => true,
  });
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  reset();
});

describe("following channels and playlists", () => {
  it("recognizes channel tabs and explains backend codes", () => {
    expect(youtubeChannelTab("https://www.youtube.com/@demo")).toBe("videos");
    expect(youtubeChannelTab("https://m.youtube.com/channel/UC1/shorts?x=1")).toBe("shorts");
    expect(youtubeChannelTab("https://www.youtube.com/c/demo/streams/")).toBe("streams");
    expect(youtubeChannelTab("https://music.youtube.com/channel/UC1")).toBe("videos");
    for (const url of [
      "https://www.youtube.com/watch?v=a", "https://www.youtube.com/playlist?list=PL1",
      "https://www.youtube.com/@demo?list=PL1", "https://soundcloud.com/@demo", "not a url",
    ]) expect(youtubeChannelTab(url), url).toBeNull();
    expect(watchErrorText("Validation error: WATCH_DUPLICATE")).toBe("You already follow this address.");
    expect(watchErrorText("COOKIE_DB_LOCKED: chrome (locked)")).toContain("The browser is using its cookies");
    expect(watchErrorText("Validation error: WATCH_ONLY_LISTS")).toContain("only other lists");
    expect(watchErrorText("Validation error: WATCH_OTHER")).toBeNull();
    expect(watchErrorText("HTTP Error 500")).toBeNull();
  });

  it("follows a channel with the chosen section, preset, folder and cookies", async () => {
    uiStore.cookieSource = { kind: "browser", browser: "firefox", profile: null };
    downloadsStore.options.url = "https://example.org/unrelated";
    downloadsStore.options.output_dir = "D:/videos";
    downloadsStore.options.start_time = "00:10";
    transcriptsStore.request.metadata_only = true;
    settingsStore.data.transcript_speech_fallback = true;
    replies.get_speech_status = { models: [{ installed: false }] };
    setNativeBridge({ pickDirectory: vi.fn().mockResolvedValue("D:/picked") });
    replies.add_watch = watch("demo");
    watchesStore.openAdd(" https://www.youtube.com/@demo/shorts ");
    const modal = mount(WatchModal, { target: document.body, props: { editor: watchesStore.editor! } });
    flushSync();
    expect(select("Channel section").value).toBe("shorts");
    expect(select("When a new video appears").value).toBe("notify");
    choose("Channel section", "streams");
    choose("What to get", "both");
    const speech = Array.from(document.querySelectorAll("label"))
      .find(node => node.textContent?.includes("Create from speech"))!.querySelector("input")!;
    expect(speech.checked).toBe(true);
    expect(document.body.textContent).toContain("24 hours");
    speech.click();
    flushSync();
    choose("When a new video appears", "download");
    choose("Download settings", "builtin-podcast-mp3");
    button("Browse").click();
    await vi.waitFor(() => {
      flushSync();
      expect(document.querySelector<HTMLInputElement>("#watch-folder")!.value).toBe("D:/picked");
    });
    button("Follow").click();
    await vi.waitFor(() => expect(uiStore.activePage).toBe("watch"));
    expect(watchesStore.editor).toBeNull();
    const request = sent("add_watch")[0].request as WatchAddRequest;
    expect(request).toMatchObject({
      url: "https://www.youtube.com/@demo/shorts", tab: "streams",
      config: { target: "both", action: "download" },
    });
    const { options, transcript } = request.config;
    expect(options).toMatchObject({
      quality: "Audio Only", format: "mp3", output_dir: "D:/picked", start_time: null,
      cookie_source: { kind: "browser", browser: "firefox" },
    });
    expect(transcript).toMatchObject({ speech_fallback: false, metadata_only: false, cookie_source: { kind: "browser", browser: "firefox" } });
    await unmount(modal);
  });

  it("keeps the dialog open while the list loads and shows why it failed", async () => {
    let fail!: (reason: unknown) => void;
    replies.add_watch = new Promise((_, reject) => { fail = reject; });
    watchesStore.openAdd("https://example.org/list");
    const modal = mount(WatchModal, { target: document.body, props: { editor: watchesStore.editor! } });
    flushSync();
    expect(document.body.textContent).not.toContain("Channel section");
    button("Follow").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("Reading the list."));
    watchesStore.closeEditor();
    expect(watchesStore.editor).not.toBeNull();
    fail({ code: "VALIDATION_ERROR", message: "Validation error: WATCH_NOT_A_LIST" });
    await vi.waitFor(() => expect(document.querySelector('[role="alert"]')?.textContent).toContain("single video"));
    expect((sent("add_watch")[0].request as WatchAddRequest).tab).toBeNull();
    replies.add_watch = new Error("ERROR: Private video. Sign in if you have access");
    button("Follow").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("Technical detail"));
    watchesStore.closeEditor();
    expect(watchesStore.editor).toBeNull();
    await unmount(modal);
  });

  it("selects changed cookies while adding a list and respects subsequent choices", async () => {
    uiStore.cookieSource = { kind: "file", path: "D:/one/cookies.txt" };
    watchesStore.openAdd("https://example.org/list");
    const modal = mount(WatchModal, { target: document.body, props: { editor: watchesStore.editor! } });
    flushSync();
    const cookies = select("Cookies");
    expect(cookies.value).toBe("start");
    uiStore.cookieSource = { kind: "file", path: "D:/two/cookies.txt" };
    flushSync();
    expect(cookies.value).toBe("current");
    expect(Array.from(cookies.options, (option) => option.textContent).slice(1))
      .toEqual(["D:/one/cookies.txt", "D:/two/cookies.txt"]);
    choose("Cookies", "none");
    uiStore.cookieSource = { ...uiStore.cookieSource };
    flushSync();
    expect(cookies.value).toBe("none");
    uiStore.cookieSource = { kind: "browser", browser: "firefox", profile: null };
    flushSync();
    expect(cookies.value).toBe("current");
    uiStore.cookieSource = { kind: "none" };
    flushSync();
    expect(cookies.value).toBe("none");
    uiStore.cookieSource = { kind: "file", path: "D:/one/cookies.txt" };
    flushSync();
    expect(cookies.value).toBe("start");
    expect(cookies.options).toHaveLength(2);
    await unmount(modal);
  });

  it("shows when an imported list has not been checked yet", async () => {
    watchesStore.applySnapshot({ watches: [watch("new", { last_checked_at: undefined })], videos: [] });
    const page = mount(WatchPage, { target: document.body });
    flushSync();
    expect(document.body.textContent).toContain("Not checked yet");
    watchesStore.applySnapshot({ watches: [watch("new")], videos: [] });
    flushSync();
    expect(document.body.textContent).not.toContain("Not checked yet");
    expect(document.body.textContent).toContain("Last checked:");
    await unmount(page);
  });

  it("saves both cookie sources before checking a paused list and reports a failed save", async () => {
    const demo = watch("demo", { enabled: false, last_error: "ERROR: Private video. Sign in if you have access" });
    demo.config.options.cookie_source = { kind: "file", path: "D:/old/cookies.txt" };
    const cookie_source = { kind: "file" as const, path: "D:/new/cookies.txt" };
    uiStore.cookieSource = cookie_source;
    watchesStore.applySnapshot({ watches: [demo], videos: [] });
    const page = mount(WatchPage, { target: document.body });
    flushSync();
    const retry = button("Retry with cookies.txt cookies");
    replies.update_watch = new Error("save failed");
    retry.click();
    await vi.waitFor(() => expect(toastStore.items.at(-1)?.message).toContain("save failed"));
    expect(sent("check_watches")).toEqual([]);
    expect(sent("update_watch")).toEqual([{
      id: demo.id, enabled: false,
      config: {
        ...demo.config,
        options: { ...demo.config.options, cookie_source },
        transcript: { ...demo.config.transcript, cookie_source },
      },
    }]);
    let saved!: () => void;
    replies.update_watch = new Promise<void>((done) => { saved = done; });
    flushSync();
    retry.click();
    expect(sent("check_watches")).toEqual([]);
    // A check already in progress must not swallow the retry after the save.
    watchesStore.checking = true;
    saved();
    await vi.waitFor(() => expect(sent("check_watches")).toEqual([{ id: demo.id }]));
    expect(watchesStore.checking).toBe(true);
    expect(sent("update_watch")).toHaveLength(2);
    await unmount(page);
  });

  it("edits a watch without touching settings that were not changed", async () => {
    const demo = watch("demo");
    demo.config.options.cookie_source = { kind: "file", path: "D:/cookies.txt" };
    downloadsStore.options.quality = "1080p";
    watchesStore.openEdit(demo);
    const modal = mount(WatchModal, { target: document.body, props: { editor: watchesStore.editor! } });
    flushSync();
    expect(select("Cookies").selectedOptions[0].textContent).toBe("cookies.txt");
    choose("When a new video appears", "queue");
    button("Save").click();
    await vi.waitFor(() => expect(watchesStore.editor).toBeNull());
    expect(sent("update_watch")).toEqual([{
      id: "demo", enabled: true,
      config: {
        ...demo.config, action: "queue",
        transcript: { ...demo.config.transcript, metadata_only: false, cookie_source: demo.config.options.cookie_source },
      },
    }]);
    await unmount(modal);
  });

  it("lists new videos and hands over only what each one still needs", async () => {
    replies.subscribe_watch_events = {
      watches: [watch("demo", { new_count: 3 })],
      videos: [video("a"), video("b", true, true), video("c", false, true)],
    };
    await watchesStore.init();
    const page = mount(WatchPage, { target: document.body });
    const sidebar = mount(Sidebar, { target: document.body });
    flushSync();
    expect(document.querySelector("aside nav")!.textContent).toMatch(/Following\s*3/);
    const rows = document.querySelectorAll("li");
    expect(rows).toHaveLength(3);
    expect(rows[0].textContent).toContain("demo - Videos · 1:05");
    expect(rows[0].textContent).not.toContain("Get transcript");
    expect(rows[2].textContent).not.toContain("Download");

    button("Select All").click();
    flushSync();
    button("Download selected (2)").click();
    await vi.waitFor(() => expect(sent("handle_watch_videos")).toHaveLength(1));
    expect(sent("handle_watch_videos")[0]).toEqual({
      action: "download",
      videos: [{ watch_id: "demo", video_id: "a" }, { watch_id: "demo", video_id: "b" }],
    });
    await vi.waitFor(() => expect(watchesStore.busy).toBe(false));
    watchesStore.applySnapshot({ watches: [watch("demo", { new_count: 1 })], videos: [video("c", false, true)] });
    flushSync();
    replies.handle_watch_videos = { added: 1, waiting: true };
    button("Get transcripts (1)").click();
    await vi.waitFor(() => expect(toastStore.items.at(-1)?.message).toContain("The queue is stopped"));
    button("Dismiss").click();
    await vi.waitFor(() => expect(sent("handle_watch_videos")[2]?.action).toBe("dismiss"));
    await unmount(page);
    await unmount(sidebar);
  });

  it("checks, pauses and unfollows, and explains a failed check", async () => {
    watchesStore.applySnapshot({
      watches: [watch("demo", { last_error: "Validation error: WATCH_EMPTY" }), watch("other", { enabled: false })],
      videos: [], checking_id: null,
    });
    const page = mount(WatchPage, { target: document.body });
    flushSync();
    const [first, second] = document.querySelectorAll("article");
    expect(first.textContent).toContain("The site returned an empty list.");
    expect(second.textContent).toContain("Paused");
    button("Check now", first).click();
    await vi.waitFor(() => expect(toastStore.items.at(-1)?.message).toBe("No new videos"));
    replies.check_watches = { checked: 1, new_count: 2, failed: 1 };
    button("Check all now").click();
    await vi.waitFor(() => expect(toastStore.items.at(-1)?.message).toBe("Could not be checked: 1"));
    expect(sent("check_watches")).toEqual([{ id: "demo" }, { id: null }]);
    button("Resume", second).click();
    await vi.waitFor(() => expect(sent("update_watch")[0]).toMatchObject({ id: "other", enabled: true }));
    await vi.waitFor(() => expect(watchesStore.busy).toBe(false));
    flushSync();
    button("Unfollow", first).click();
    flushSync();
    expect(sent("remove_watch")).toEqual([]);
    button("Click again to confirm", first).click();
    await vi.waitFor(() => expect(sent("remove_watch")).toEqual([{ id: "demo" }]));
    choose("Check for new videos", "24");
    await vi.waitFor(() => expect(settingsStore.data.watch_interval_hours).toBe(24));
    await unmount(page);
  });

  it("says when a stopped queue holds up automatic downloads, and starts it", async () => {
    const demo = watch("demo");
    demo.config.action = "download";
    demo.config.target = "both";
    replies.subscribe_watch_events = { watches: [demo], videos: [] };
    replies.start_queue = { ...queueStore.summary, running: true, queued: 1 };
    mount(WatchPage, { target: document.body });
    await watchesStore.init();
    const waits = () => document.body.textContent!.match(/Items are waiting in the \w+ queue/g) ?? [];
    flushSync();
    expect(waits()).toEqual([]);

    queueStore.summary = { ...queueStore.summary, queued: 1 };
    transcriptsStore.summary = { ...transcriptsStore.summary, queued: 2 };
    flushSync();
    expect(waits()).toHaveLength(2);
    button("Start Queue").click();
    await vi.waitFor(() => { flushSync(); expect(waits()).toEqual(["Items are waiting in the transcript queue"]); });
    expect(sent("start_queue")).toHaveLength(1);

    // It is no surprise to someone who starts the queue anyway.
    watchesStore.watches = [{ ...demo, config: { ...demo.config, action: "queue" } }];
    flushSync();
    expect(waits()).toEqual([]);
  });

  it("opens from a playlist, and Escape closes only the topmost dialog", async () => {
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    uiStore.playlistModal = { url: "https://example.org/list", title: "List", entries: [], loading: false, error: null };
    const modal = mount(PlaylistModal, { target: document.body });
    flushSync();
    button("Follow").click();
    expect(uiStore.playlistModal).toBeNull();
    expect(watchesStore.editor?.url).toBe("https://example.org/list");
    await unmount(modal);
    const app = mount(App, { target: document.body });
    flushSync();
    const escape = () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
      flushSync();
    };
    uiStore.cookieModalOpen = true;
    escape();
    expect(uiStore.cookieModalOpen).toBe(false);
    expect(document.querySelector("#watch-modal-title")).not.toBeNull();
    escape();
    expect(document.querySelector("#watch-modal-title")).toBeNull();
    await unmount(app);
  });
});

describe("app update notice", () => {
  const update = { current_version: "3.6.3", latest_version: "3.7.0", latest_tag: "v3.7.0", update_available: true, release_url: "" };

  it("appears after the daily check without starting anything", async () => {
    vi.useFakeTimers({ now: new Date("2026-12-23T08:00:00Z") });
    replies.check_app_update = new Error("offline");
    await toolsStore.checkAppUpdateQuietly();
    expect(toastStore.items).toEqual([]);
    replies.check_app_update = update;
    await Promise.all([toolsStore.checkAppUpdateQuietly(), toolsStore.checkAppUpdateQuietly()]);
    await toolsStore.checkAppUpdateQuietly();
    expect(sent("check_app_update")).toHaveLength(2);
    expect(toolsStore.appUpdate).toBeNull();

    const comp = mount(ToolStatusBanner, { target: document.body });
    flushSync();
    expect(document.body.textContent).toContain("Version 3.7.0 is available. You have 3.6.3.");
    settingsStore.data = { ...createDefaultSettings(), check_app_updates: false };
    flushSync();
    expect(document.body.textContent).not.toContain("3.7.0");
    settingsStore.data = createDefaultSettings();
    flushSync();
    toolsStore.appUpdate = { ...update, latest_version: "3.6.3", update_available: false };
    button("Open update").click();
    expect(uiStore.settingsTab).toBe("tools");
    await vi.waitFor(() => expect(toolsStore.appUpdate?.latest_version).toBe("3.7.0"));
    expect(sent("check_app_update")).toHaveLength(3);
    toolsStore.openAppUpdate();
    expect(sent("check_app_update")).toHaveLength(3);
    expect(sent("download_app_update")).toEqual([]);
    document.querySelector<HTMLButtonElement>('button[aria-label="Close"]')!.click();
    flushSync();
    expect(document.body.textContent).not.toContain("3.7.0");
    vi.advanceTimersByTime(24 * 60 * 60 * 1000);
    replies.check_app_update = { ...update, latest_version: "3.8.0" };
    await toolsStore.checkAppUpdateQuietly();
    flushSync();
    expect(document.body.textContent).toContain("3.8.0");
    await unmount(comp);
  });

  it("is asked for at startup only while the setting is on", async () => {
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    replies.check_app_update = update;
    replies.get_settings = { ...createDefaultSettings(), check_app_updates: false };
    const app = mount(App, { target: document.body });
    await vi.waitFor(() => expect(sent("get_tools_status")).toHaveLength(1));
    flushSync();
    expect(sent("check_app_update")).toHaveLength(0);
    await settingsStore.updatePartial({ check_app_updates: true });
    flushSync();
    await vi.waitFor(() => expect(sent("check_app_update")).toHaveLength(1));
    await unmount(app);
  });
});

describe("free disk space", () => {
  it("shows held items in both views and releases only the selected item", async () => {
    settingsStore.data.min_free_space_gb = 25;
    const demo = watch("demo");
    demo.config.action = "download";
    watchesStore.watches = [demo];
    const item = {
      id: "one", url: "https://example.org/one", title: "One", options: createDefaultDownloadOptions(),
      status: "queued" as const, progress_pct: 0, sort_order: 0, created_at: "", updated_at: "",
    };
    queueStore.applySnapshot({
      summary: { ...queueStore.summary, queued: 1 }, items: [item], schedule: { active: false },
      post_queue_action: "none", post_queue_countdown: queueStore.postQueueCountdown, waiting_for_space: ["one"],
    });
    const following = mount(WatchPage, { target: document.body });
    flushSync();
    expect(document.body.textContent).toContain("at least 25 GiB");
    expect(document.body.textContent).not.toContain("Items are waiting in the download queue");
    queueStore.summary.queued = 2;
    flushSync();
    expect(document.body.textContent).toContain("Items are waiting in the download queue");
    await unmount(following);

    replies.release_queue_item = true;
    const page = mount(QueuePage, { target: document.body });
    flushSync();
    expect(document.body.textContent).toContain("at least 25 GiB");
    expect(document.body.textContent).toContain("Waiting for disk space");
    button("Download anyway").click();
    await vi.waitFor(() => expect(sent("release_queue_item")).toEqual([{ itemId: "one" }]));
    expect(sent("start_queue")).toEqual([]);
    queueStore.handleEvent({ event: "waiting_for_space", item_ids: [] });
    flushSync();
    expect(document.body.textContent).not.toMatch(/25 GiB|Download anyway|Waiting for disk space/);
    await unmount(page);
  });

  it("saves the General disk limit and accepts zero", async () => {
    uiStore.openSettings("general");
    const modal = mount(SettingsModal, { target: document.body });
    flushSync();
    const field = document.querySelector<HTMLInputElement>("#min-free-space")!;
    expect([field.type, field.min, field.max, field.value]).toEqual(["number", "0", "10000", "10"]);
    field.value = "0";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
    button("Save").click();
    await vi.waitFor(() => expect(settingsStore.data.min_free_space_gb).toBe(0));
    await unmount(modal);
  });
});

describe("automatic retries", () => {
  it("shows the next attempt while the queue runs and offers to skip the wait", async () => {
    const item = {
      id: "one", url: "https://example.org/one", title: "One", options: createDefaultDownloadOptions(),
      status: "downloading" as const, progress_pct: 40, sort_order: 0, created_at: "", updated_at: "",
    };
    queueStore.items = [item];
    queueStore.summary.running = true;
    queueStore.handleEvent({
      event: "item_retry_scheduled", item_id: "one", retry_count: 2,
      retry_at: new Date(2026, 11, 23, 14, 5).getTime(), error_msg: "HTTP Error 503", overall_progress_pct: 0,
    });
    const page = mount(QueuePage, { target: document.body });
    flushSync();
    expect(document.body.textContent).toMatch(/Next attempt: (14:05|02:05 PM) \(2\/3\)/);
    expect(queueStore.summary.queued).toBe(1);
    replies.retry_queue_item = { ...item, status: "queued", progress_pct: 0 };
    button("Retry now").click();
    await vi.waitFor(() => {
      flushSync();
      expect(document.body.textContent).not.toContain("Next attempt");
    });
    expect(sent("retry_queue_item")).toEqual([{ itemId: "one" }]);
    await unmount(page);
  });

  it.each([true, false])("resets startup from another tab (save before read: %s)", async (saveEarly) => {
    let resolve!: (enabled: boolean) => void;
    replies.get_autostart = new Promise<boolean>((done) => { resolve = done; });
    uiStore.openSettings("advanced");
    const comp = mount(SettingsModal, { target: document.body });
    flushSync();
    expect(sent("get_autostart")).toHaveLength(1);
    button("Reset Defaults").click();
    if (!saveEarly) {
      uiStore.openSettings("general");
      flushSync();
      resolve(true);
      const box = Array.from(document.querySelectorAll("label"))
        .find((node) => node.textContent?.includes("Start with Windows"))!.querySelector("input")!;
      await vi.waitFor(() => { flushSync(); expect(box.disabled).toBe(false); });
      expect(box.checked).toBe(false);
    }
    button("Save").click();
    if (saveEarly) resolve(true);
    await vi.waitFor(() => expect(uiStore.settingsOpen).toBe(false));
    expect(sent("get_autostart")).toHaveLength(1);
    expect(sent("set_autostart")).toEqual([{ enabled: false }]);
    await unmount(comp);
  });

  it("reads and changes the Windows startup entry", async () => {
    replies.set_autostart = new Error("denied");
    uiStore.openSettings();
    const comp = mount(SettingsModal, { target: document.body });
    const box = Array.from(document.querySelectorAll("label"))
      .find((node) => node.textContent?.includes("Start with Windows"))!.querySelector("input")!;
    expect(box.disabled).toBe(true);
    await vi.waitFor(() => { flushSync(); expect(box.disabled).toBe(false); });
    box.click();
    uiStore.openSettings("tools");
    flushSync();
    uiStore.openSettings();
    flushSync();
    button("Save").click();
    await vi.waitFor(() => expect(toastStore.items.at(-1)?.message).toContain("could not be changed"));
    expect(uiStore.settingsOpen).toBe(true);
    expect(sent("save_settings")).toEqual([]);
    replies.set_autostart = null;
    button("Save").click();
    await vi.waitFor(() => expect(uiStore.settingsOpen).toBe(false));
    expect(sent("set_autostart").at(-1)).toEqual({ enabled: true });
    expect(sent("save_settings")).toHaveLength(1);
    await unmount(comp);
  });

  it("can be switched off in Settings", async () => {
    uiStore.openSettings();
    const comp = mount(SettingsModal, { target: document.body });
    flushSync();
    const label = Array.from(document.querySelectorAll("label"))
      .find((node) => node.textContent?.includes("Retry failed downloads automatically"))!;
    expect(label.querySelector("input")!.checked).toBe(true);
    label.querySelector("input")!.click();
    button("Save").click();
    await vi.waitFor(() => expect(uiStore.settingsOpen).toBe(false));
    expect(settingsStore.data.auto_retry_downloads).toBe(false);
    await unmount(comp);
  });
});
