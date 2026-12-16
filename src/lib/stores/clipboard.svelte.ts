import { isTauriRuntime, parseAppError, subscribeClipboardEvents, type ClipboardEvent } from "../api";
import { settingsStore } from "./settings.svelte";
import { toastStore } from "./toast.svelte";

class ClipboardStore {
  enabled = $state(false);
  detectedUrl = $state<string | null>(null);
  detectedHost = $state<string | null>(null);
  initialized = $state(false);
  private subscription: Promise<void> | null = null;
  private generation = 0;

  async init(): Promise<void> {
    if (!isTauriRuntime()) {
      this.initialized = true;
      return;
    }
    this.subscription ??= this.subscribe(++this.generation);
    return this.subscription;
  }

  private async subscribe(generation: number): Promise<void> {
    let receivedStatus = false;
    try {
      const enabled = await subscribeClipboardEvents((event) => {
        if (this.generation !== generation) return;
        if (event.event === "status_changed") receivedStatus = true;
        this.handleEvent(event);
      });
      if (this.generation !== generation) return;
      if (!receivedStatus) this.enabled = enabled;
      this.initialized = true;
    } catch (err) {
      if (this.generation !== generation) return;
      this.subscription = null;
      toastStore.error(parseAppError(err).message);
    }
  }

  handleEvent(event: ClipboardEvent): void {
    if (event.event === "status_changed") {
      this.enabled = event.enabled;
      if (!event.enabled) this.dismiss();
    } else {
      this.detectedUrl = event.url;
      this.detectedHost = event.host;
    }
  }

  dismiss(): void {
    this.detectedUrl = null;
    this.detectedHost = null;
  }

  async setEnabled(enabled: boolean): Promise<void> {
    const saved = await settingsStore.updatePartial({ clipboard_watcher_enabled: enabled });
    if (saved) this.handleEvent({ event: "status_changed", enabled: saved.clipboard_watcher_enabled });
  }

  reset(): void {
    this.generation++;
    this.subscription = null;
    this.initialized = false;
    this.enabled = false;
    this.dismiss();
  }
}

export const clipboardStore = new ClipboardStore();
