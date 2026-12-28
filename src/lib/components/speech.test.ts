import { flushSync, mount, unmount } from "svelte";
import { expect, it, vi } from "vitest";
import {
  resetApiTransport, resetNativeBridge, setApiTransport, setNativeBridge,
  type EventChannelLike, type SpeechProgress, type SpeechStatus, type TranscriptReport,
} from "../api";
import { setLanguage } from "../i18n/index.svelte";
import { settingsStore, toolsStore, transcriptsStore, uiStore } from "../stores";
import TranscriptPage from "../../pages/TranscriptPage.svelte";
import SettingsModal from "./SettingsModal.svelte";

it("keeps the download across settings sessions, cancels, installs, removes and saves the draft separately", async () => {
  setLanguage("en");
  settingsStore.reset();
  const status: SpeechStatus = {
    engine_version: "b5907", installing: null, runtime_missing: ["VCOMP140.dll"],
    models: [
      { id: "large", size_bytes: 574041195, installed: false },
      { id: "small", size_bytes: 190085487, installed: false },
    ],
  };
  const openExternalUrl = vi.fn();
  setNativeBridge({ openExternalUrl });
  let channel: EventChannelLike<SpeechProgress>;
  let finish: () => void;
  let cancel: () => void;
  const calls: string[] = [];
  setApiTransport({
    async invoke<T>(cmd: string, args = {} as Record<string, unknown>): Promise<T> {
      calls.push(cmd);
      switch (cmd) {
        case "get_speech_status": return structuredClone(status) as T;
        case "install_speech_model":
          expect(args.model).toBe("small");
          channel = args.channel as EventChannelLike<SpeechProgress>;
          status.installing = "small";
          return new Promise<T>((resolve, reject) => {
            finish = () => {
              status.installing = null;
              status.models[1].installed = true;
              resolve(undefined as T);
            };
            cancel = () => {
              status.installing = null;
              reject({ code: "CANCELLED", message: "cancelled" });
            };
          });
        case "cancel_speech_install": cancel(); return true as T;
        case "remove_speech_model":
          expect(args.model).toBe("small");
          status.models[1].installed = false;
          return undefined as T;
        case "save_settings": return args.settings as T;
        case "get_autostart": return false as T;
        case "get_tools_status": return { tools: [] } as T;
        default: return null as T;
      }
    },
    createChannel: (onmessage) => ({ onmessage }),
    isRuntimeAvailable: () => true,
  });
  const button = (label: string) => document.querySelector<HTMLButtonElement>('button[aria-label="' + label + '"]')!;
  const radio = (id: string) => document.querySelector<HTMLInputElement>('input[name="speech_model"][value="' + id + '"]')!;
  uiStore.openSettings("transcripts");
  const modal = mount(SettingsModal, { target: document.body });
  try {
    await vi.waitFor(() => expect(radio("large").checked).toBe(true));
    expect(document.body.textContent).toContain("VCOMP140.dll");
    document.querySelector<HTMLButtonElement>("fieldset [role=status] button")!.click();
    expect(openExternalUrl).toHaveBeenCalledWith("https://aka.ms/vs/17/release/vc_redist.x64.exe");
    radio("small").click();
    button("Download Fast").click();
    flushSync();
    expect(settingsStore.data.speech_model).toBe("large");
    expect(button("Download Accurate").disabled).toBe(true);
    const event = { file: "small.bin", received: 25, total: 100, verifying: false };
    channel!.onmessage!(event);
    flushSync();
    expect(document.querySelector("progress")?.position).toBe(0.25);
    uiStore.closeSettings();
    flushSync();
    channel!.onmessage!({ ...event, received: 100, verifying: true });
    uiStore.openSettings("transcripts");
    flushSync();
    expect(radio("large").checked).toBe(true);
    expect(document.body.textContent).toContain("Verifying SHA256");
    button("Cancel Fast").click();
    await vi.waitFor(() => expect(button("Download Fast").disabled).toBe(false));
    expect(calls).toContain("cancel_speech_install");
    expect(document.body.textContent).not.toContain("cancelled");
    status.runtime_missing = [];
    button("Download Fast").click();
    finish!();
    await vi.waitFor(() => expect(button("Remove Fast")).toBeTruthy());
    expect(document.body.textContent).toContain("Installed");
    expect(document.body.textContent).not.toContain("VCOMP140.dll");
    button("Remove Fast").click();
    await vi.waitFor(() => expect(button("Download Fast").disabled).toBe(false));
    expect(calls).not.toContain("save_settings");
    const fallback = speechCheckbox();
    expect(fallback.checked).toBe(false);
    fallback.click();
    flushSync();
    expect(document.body.textContent).toContain("Download a speech model");
    radio("small").click();
    flushSync();
    Array.from(document.querySelectorAll("button")).find(b => b.textContent?.trim() === "Save")!.click();
    await vi.waitFor(() => expect(settingsStore.data.speech_model).toBe("small"));
    expect(calls).toContain("save_settings");
    expect(settingsStore.data.transcript_speech_fallback).toBe(true);
    expect(transcriptsStore.buildRequest().speech_fallback).toBe(true);
  } finally {
    await unmount(modal);
    resetNativeBridge();
    resetApiTransport();
    uiStore.reset();
    toolsStore.reset();
    settingsStore.reset();
    transcriptsStore.reset();
  }
});

function speechCheckbox() {
  return Array.from(document.querySelectorAll("label"))
    .find(node => node.textContent?.includes("Create from speech if there are no subtitles"))!.querySelector("input")!;
}

it("allows speech before installation, links to model settings and localizes results", async () => {
  setLanguage("en");
  transcriptsStore.reset();
  setApiTransport({
    async invoke<T>(cmd: string): Promise<T> {
      expect(cmd).toBe("get_speech_status");
      return { models: [{ installed: false }] } as T;
    },
    createChannel: (onmessage) => ({ onmessage }),
    isRuntimeAvailable: () => true,
  });
  const page = mount(TranscriptPage, { target: document.body });
  try {
    flushSync();
    expect(speechCheckbox().checked).toBe(false);
    speechCheckbox().click();
    flushSync();
    expect(transcriptsStore.buildRequest().speech_fallback).toBe(true);
    await vi.waitFor(() => expect(document.body.textContent).toContain("Download a speech model"));
    Array.from(document.querySelectorAll("button")).find(b => b.textContent?.includes("Settings → Transcripts"))!.click();
    expect(uiStore.settingsTab).toBe("transcripts");
    transcriptsStore.singleProgress = {
      action: "speech", message: "42%", total: 2, index: 1, global_index: 1, title: "Test", video_id: "one",
    };
    transcriptsStore.lastReport = {
      processed: [{ index: 1, subtitle_type: "speech", subtitle_lang: "tr", title: "Test" }],
      skipped: [{ index: 2, reason: "no_speech", title: "Silent" }],
    } as TranscriptReport;
    flushSync();
    expect(document.body.textContent).toContain("Recognizing speech · 42%");
    expect(document.body.textContent).toContain("Created from speech (tr)");
    expect(document.body.textContent).toContain("No speech detected");
    setLanguage("tr");
    flushSync();
    expect(document.body.textContent).toContain("Altyazı yoksa konuşmadan oluştur");
    expect(document.body.textContent).toContain("Konuşma algılanmadı");
  } finally {
    await unmount(page);
    resetApiTransport();
    uiStore.reset();
    transcriptsStore.reset();
    setLanguage("en");
  }
});
