import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { isTauriRuntime, openLocalOutput } from "./client";

export interface FileFilter {
  name: string;
  extensions: string[];
}

interface DropReply {
  id: number;
  paths: string[];
}

interface FileDropBridge {
  resolve(files: File[]): Promise<string[] | null>;
  dispose(): void;
}

interface WebViewMessaging {
  postMessageWithAdditionalObjects(message: string, files: File[]): void;
}

let nextDropId = 0;

// Subscribe before a drag starts. Waiting for listen() inside drop would
// outlive the browser's permission to access the drag data store.
function webviewFileDropBridge(): FileDropBridge {
  const pending = new Map<number, (paths: string[] | null) => void>();
  let disposed = false;
  let unlisten: (() => void) | undefined;
  const webview = (window as Window & { chrome?: { webview?: WebViewMessaging } }).chrome?.webview;
  async function subscribe() {
    if (!isTauriRuntime() || !webview?.postMessageWithAdditionalObjects) return;
    const stop = await getCurrentWebview().listen<DropReply>("rpm-file-paths", ({ payload }) => {
      pending.get(payload.id)?.(payload.paths);
    });
    if (disposed) stop();
    else unlisten = stop;
  }
  void subscribe().catch(() => { /* resolve() will use the DOM fallback */ });
  return {
    resolve(files) {
      if (!unlisten || !webview || disposed || files.length > 200) return Promise.resolve(null);
      return new Promise((resolve) => {
        const id = ++nextDropId;
        const timer = setTimeout(() => finish(null), 5000);
        function finish(paths: string[] | null) {
          clearTimeout(timer);
          pending.delete(id);
          const valid = Array.isArray(paths) && paths.length === files.length &&
            paths.every((path) => typeof path === "string" && path.trim());
          resolve(valid ? paths : null);
        }
        pending.set(id, finish);
        try {
          // A string is required: wry's handler rejects objects and WebView2 then skips ours.
          // Tauri logs one harmless console error because this is not an IPC call.
          webview.postMessageWithAdditionalObjects(JSON.stringify({ type: "rpm-file-drop", id }), files);
        } catch {
          finish(null);
        }
      });
    },
    dispose() {
      disposed = true;
      unlisten?.();
      for (const finish of pending.values()) finish(null);
    },
  };
}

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
  createFileDropBridge(): FileDropBridge;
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

  createFileDropBridge: webviewFileDropBridge,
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

export function createFileDropBridge(): FileDropBridge {
  return activeBridge.createFileDropBridge();
}
