import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { isTauriRuntime, openLocalOutput } from "./client";

export interface FileFilter {
  name: string;
  extensions: string[];
}

export type NativeDropEvent =
  | { type: "enter"; paths: string[] }
  | { type: "over" }
  | { type: "drop"; paths: string[] }
  | { type: "leave" };

export interface NativeBridge {
  pickDirectory(title?: string, defaultPath?: string): Promise<string | null>;
  pickFile(
    title?: string,
    filters?: FileFilter[],
    defaultPath?: string
  ): Promise<string | null>;
  pickFiles(title?: string, filters?: FileFilter[], defaultPath?: string): Promise<string[]>;
  saveFile(title?: string, filters?: FileFilter[], defaultPath?: string): Promise<string | null>;
  openLocalPath(path: string): Promise<void>;
  revealInFolder(path: string): Promise<void>;
  openExternalUrl(url: string): Promise<void>;
  copyToClipboard(text: string): Promise<boolean>;
  readClipboardText(): Promise<string>;
  listenNativeFileDrop(handler: (event: NativeDropEvent) => void): Promise<() => void>;
}

const defaultBridge: NativeBridge = {
  async pickDirectory(title?: string, defaultPath?: string): Promise<string | null> {
    if (!isTauriRuntime()) return null;
    const selected = await openDialog({
      title,
      defaultPath: defaultPath || undefined,
      directory: true,
      multiple: false,
    });
    return typeof selected === "string" ? selected : null;
  },

  async pickFile(
    title?: string,
    filters?: FileFilter[],
    defaultPath?: string
  ): Promise<string | null> {
    if (!isTauriRuntime()) return null;
    const selected = await openDialog({
      title,
      defaultPath: defaultPath || undefined,
      directory: false,
      multiple: false,
      filters,
    });
    return typeof selected === "string" ? selected : null;
  },

  async pickFiles(title, filters, defaultPath) {
    if (!isTauriRuntime()) return [];
    return await openDialog({ title, filters, defaultPath: defaultPath || undefined,
      directory: false, multiple: true }) ?? [];
  },

  async saveFile(title, filters, defaultPath) {
    if (!isTauriRuntime()) return null;
    return saveDialog({ title, filters, defaultPath });
  },

  async openLocalPath(path: string): Promise<void> {
    const trimmed = path.trim();
    if (!trimmed) return;
    if (!isTauriRuntime()) return;
    await openLocalOutput(trimmed);
  },

  async revealInFolder(path: string): Promise<void> {
    const trimmed = path.trim();
    if (!trimmed) return;
    if (!isTauriRuntime()) return;
    await revealItemInDir(trimmed);
  },

  async openExternalUrl(url: string): Promise<void> {
    const trimmed = url.trim();
    if (!trimmed) return;
    if (isTauriRuntime()) {
      await openUrl(trimmed);
    } else if (typeof window !== "undefined") {
      window.open(trimmed, "_blank", "noopener,noreferrer");
    }
  },

  async copyToClipboard(text: string): Promise<boolean> {
    try {
      if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        return true;
      }
      return false;
    } catch {
      return false;
    }
  },

  async readClipboardText(): Promise<string> {
    try {
      if (typeof navigator !== "undefined" && navigator.clipboard?.readText) {
        return await navigator.clipboard.readText();
      }
      return "";
    } catch {
      return "";
    }
  },

  async listenNativeFileDrop(
    handler: (event: NativeDropEvent) => void
  ): Promise<() => void> {
    if (!isTauriRuntime()) {
      return () => {};
    }
    const unlisten = await getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "enter") {
        handler({ type: "enter", paths: payload.paths });
      } else if (payload.type === "drop") {
        handler({ type: "drop", paths: payload.paths });
      } else if (payload.type === "over") {
        handler({ type: "over" });
      } else {
        handler({ type: "leave" });
      }
    });
    return unlisten;
  },
};

let activeBridge: NativeBridge = defaultBridge;

export function setNativeBridge(bridge: Partial<NativeBridge>): void {
  activeBridge = { ...defaultBridge, ...bridge };
}

export function resetNativeBridge(): void {
  activeBridge = defaultBridge;
}

export function pickDirectory(title?: string, defaultPath?: string): Promise<string | null> {
  return activeBridge.pickDirectory(title, defaultPath);
}

export function pickFile(
  title?: string,
  filters?: FileFilter[],
  defaultPath?: string
): Promise<string | null> {
  return activeBridge.pickFile(title, filters, defaultPath);
}

export function pickFiles(title?: string, filters?: FileFilter[], defaultPath?: string): Promise<string[]> {
  return activeBridge.pickFiles(title, filters, defaultPath);
}

export function saveFile(
  title?: string,
  filters?: FileFilter[],
  defaultPath?: string
): Promise<string | null> {
  return activeBridge.saveFile(title, filters, defaultPath);
}

export function openLocalPath(path: string): Promise<void> {
  return activeBridge.openLocalPath(path);
}

export function revealInFolder(path: string): Promise<void> {
  return activeBridge.revealInFolder(path);
}

export function openExternalUrl(url: string): Promise<void> {
  return activeBridge.openExternalUrl(url);
}

export function copyToClipboard(text: string): Promise<boolean> {
  return activeBridge.copyToClipboard(text);
}

export function readClipboardText(): Promise<string> {
  return activeBridge.readClipboardText();
}

export function listenNativeFileDrop(
  handler: (event: NativeDropEvent) => void
): Promise<() => void> {
  return activeBridge.listenNativeFileDrop(handler);
}
