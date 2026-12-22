import { afterEach, expect, it, vi } from "vitest";
import { createFileDropBridge } from "./native";

const listen = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/webview", () => ({ getCurrentWebview: () => ({ listen }) }));
vi.mock("./client", () => ({ isTauriRuntime: () => true }));

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  listen.mockReset();
});

it("posts File objects synchronously, correlates replies and expires pending requests", async () => {
  vi.useFakeTimers();
  const stop = vi.fn();
  listen.mockResolvedValue(stop);
  const post = vi.fn();
  vi.stubGlobal("chrome", { webview: { postMessageWithAdditionalObjects: post } });
  const bridge = createFileDropBridge();
  await Promise.resolve();
  const files = [new File([], "video.mp4")];
  const first = bridge.resolve(files);
  const second = bridge.resolve(files);
  expect(post).toHaveBeenCalledTimes(2);
  const [message, sent] = post.mock.calls[1];
  // wry only passes string messages on to the native drop handler.
  expect(typeof message).toBe("string");
  const { type, id } = JSON.parse(message);
  expect(type).toBe("rpm-file-drop");
  expect(sent[0]).toBe(files[0]);
  const reply = listen.mock.calls[0][1];
  reply({ payload: { id, paths: ["D:/video.mp4"] } });
  expect(await second).toEqual(["D:/video.mp4"]);
  await vi.advanceTimersByTimeAsync(5000);
  expect(await first).toBeNull();
  post.mockImplementationOnce(() => { throw new Error("unsupported"); });
  expect(await bridge.resolve(files)).toBeNull();
  const pending = bridge.resolve(files);
  bridge.dispose();
  expect(await pending).toBeNull();
  expect(stop).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(0);
});

it("falls back when WebView2 messaging or the event subscription is unavailable", async () => {
  const files = [new File([], "urls.txt")];
  const missing = createFileDropBridge();
  expect(await missing.resolve(files)).toBeNull();
  expect(listen).not.toHaveBeenCalled();
  missing.dispose();

  const post = vi.fn();
  vi.stubGlobal("chrome", { webview: { postMessageWithAdditionalObjects: post } });
  listen.mockRejectedValue(new Error("listener unavailable"));
  const failed = createFileDropBridge();
  await Promise.resolve();
  expect(await failed.resolve(files)).toBeNull();
  expect(post).not.toHaveBeenCalled();
  failed.dispose();
});
