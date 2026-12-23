import {
  detectBrowserProfiles,
  isTauriRuntime,
  openExternalUrl,
  openLocalPath,
  parseAppError,
  revealInFolder,
  type AppInfo,
  type AppSettings,
  type BrowserProfileStatus,
  type CookieSource,
  type PlaylistEntry,
} from "../api";
import { t } from "../i18n/index.svelte";
import { logsStore } from "./logs.svelte";
import { settingsStore } from "./settings.svelte";
import { toastStore } from "./toast.svelte";
import type { StudioSubTab } from "./studio.svelte";

export type PageId =
  | "studio"
  | "download"
  | "queue"
  | "search"
  | "transcripts"
  | "watch"
  | "player"
  | "history"
  | "logs";

export type SettingsTabId = "general" | "advanced" | "transcripts" | "tools";

export interface CookieLockedModalState {
  browser: string;
  detail: string;
  onRetry?: (opts?: { withoutCookies?: boolean }) => Promise<void> | void;
}

export interface PlaylistModalState {
  url: string;
  title: string;
  entries: PlaylistEntry[];
  loading: boolean;
  error: string | null;
}

function cloneCookieSource(source: CookieSource): CookieSource {
  return { ...source };
}

class UiStore {
  activePage = $state<PageId>("download");
  appInfo = $state<AppInfo | null>(null);
  isTauri = $state<boolean>(false);

  // Shared cookie configuration across Download / Queue / Search / Transcripts / Player
  cookieSource = $state<CookieSource>({ kind: "none" });
  browserProfiles = $state<BrowserProfileStatus[]>([]);
  loadingBrowsers = $state<boolean>(false);

  // Modals
  commandPaletteOpen = $state<boolean>(false);
  settingsSection = $state<"backup" | "routing" | null>(null);
  settingsOpen = $state<boolean>(false);
  settingsTab = $state<SettingsTabId>("general");
  cookieModalOpen = $state<boolean>(false);
  cookieLocked = $state<CookieLockedModalState | null>(null);
  playlistModal = $state<PlaylistModalState | null>(null);

  // Global drag-drop overlay state
  dragActive = $state<boolean>(false);

  // Cross-page handoff URLs (consumed reactively by target pages)
  pendingStudioRequest = $state<{
    path: string; tab?: StudioSubTab; startSeconds?: number; endSeconds?: number;
  } | null>(null);
  pendingPlayerStartSeconds = $state<number | null>(null);
  pendingPlayerUrl = $state<string | null>(null);
  pendingPlayerAutoResolve = $state<boolean>(false);

  get cookieLabel(): string {
    if (this.cookieSource.kind === "browser") {
      return this.cookieSource.profile
        ? `${this.cookieSource.browser} (${this.cookieSource.profile})`
        : this.cookieSource.browser;
    }
    if (this.cookieSource.kind === "file") {
      const parts = this.cookieSource.path.split(/[\\/]/);
      return parts[parts.length - 1] || this.cookieSource.path;
    }
    return "";
  }

  get hasActiveCookies(): boolean {
    return this.cookieSource.kind !== "none";
  }

  navigate(page: PageId): void {
    this.activePage = page;
  }

  openCommandPalette(): void {
    this.commandPaletteOpen = true;
  }

  closeCommandPalette(): void {
    this.commandPaletteOpen = false;
  }

  toggleCommandPalette(): void {
    this.commandPaletteOpen = !this.commandPaletteOpen;
  }

  openSettings(tab: SettingsTabId = "general", section: "backup" | "routing" | null = null): void {
    this.settingsSection = section;
    this.settingsTab = tab;
    this.settingsOpen = true;
  }

  closeSettings(): void {
    this.settingsOpen = false;
  }

  openCookieModal(): void {
    this.cookieModalOpen = true;
    if (this.browserProfiles.length === 0) {
      void this.refreshBrowserProfiles();
    }
  }

  closeCookieModal(): void {
    this.cookieModalOpen = false;
  }

  private pendingCookieSave: CookieSource | null = null;

  applySettingsDefaults(settings: Pick<AppSettings, "cookie_source">): void {
    // Startup hydration must not undo a selection made while settings were loading.
    if (!this.pendingCookieSave) {
      this.cookieSource = cloneCookieSource(settings.cookie_source ?? { kind: "none" });
    }
  }

  async setCookieSource(source: CookieSource, options?: { persist?: boolean }): Promise<boolean> {
    this.cookieSource = cloneCookieSource(source);
    logsStore.append(
      "app",
      "info",
      `Cookie source updated: ${source.kind === "none" ? "none" : this.cookieLabel}`
    );
    if (options?.persist === false) return true;

    const selected = cloneCookieSource(source);
    this.pendingCookieSave = selected;
    try {
      const saved = await settingsStore.updatePartial(
        { cookie_source: selected },
        { silent: true }
      );
      if (saved && this.pendingCookieSave === selected) {
        this.cookieSource = cloneCookieSource(saved.cookie_source ?? selected);
      }
      return Boolean(saved);
    } finally {
      if (this.pendingCookieSave === selected) this.pendingCookieSave = null;
    }
  }

  openCookieLocked(state: CookieLockedModalState): void {
    this.cookieLocked = state;
    logsStore.append(
      "app",
      "warn",
      `COOKIE_DB_LOCKED (${state.browser}): ${state.detail}`
    );
  }

  closeCookieLocked(): void {
    this.cookieLocked = null;
  }

  openPlaylistModal(state: PlaylistModalState): void {
    this.playlistModal = state;
  }

  closePlaylistModal(): void {
    this.playlistModal = null;
  }

  closeTopmostModal(): boolean {
    if (this.commandPaletteOpen) {
      this.closeCommandPalette();
      return true;
    }
    if (this.cookieLocked) {
      this.cookieLocked = null;
      return true;
    }
    if (this.playlistModal) {
      this.playlistModal = null;
      return true;
    }
    if (this.cookieModalOpen) {
      this.cookieModalOpen = false;
      return true;
    }
    if (this.settingsOpen) {
      this.settingsOpen = false;
      return true;
    }
    return false;
  }

  sendToStudio(path: string, tab?: StudioSubTab, range?: { startSeconds?: number; endSeconds?: number }): void {
    this.pendingStudioRequest = { path, tab, ...range };
    this.activePage = "studio";
  }

  consumePendingStudioRequest() {
    const request = this.pendingStudioRequest;
    if (request) this.pendingStudioRequest = null;
    return request;
  }

  sendToPlayer(url: string, autoResolve = true, startSeconds?: number | null): void {
    this.pendingPlayerStartSeconds = startSeconds ?? null;
    this.pendingPlayerUrl = url;
    this.pendingPlayerAutoResolve = autoResolve;
    this.activePage = "player";
  }

  consumePendingPlayerUrl(): { url: string; autoResolve: boolean; startSeconds: number | null } | null {
    if (!this.pendingPlayerUrl) return null;
    const payload = {
      url: this.pendingPlayerUrl,
      autoResolve: this.pendingPlayerAutoResolve,
      startSeconds: this.pendingPlayerStartSeconds,
    };
    this.pendingPlayerUrl = null;
    this.pendingPlayerStartSeconds = null;
    this.pendingPlayerAutoResolve = false;
    return payload;
  }

  async openPath(path: string): Promise<boolean> {
    const trimmed = path.trim();
    if (!trimmed) return false;
    try {
      await openLocalPath(trimmed);
      return true;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(t("common.openPathFailed", { error: parsed.message }));
      logsStore.append("app", "error", `Failed to open path "${trimmed}": ${parsed.message}`);
      return false;
    }
  }

  async revealPath(path: string): Promise<boolean> {
    const trimmed = path.trim();
    if (!trimmed) return false;
    try {
      await revealInFolder(trimmed);
      return true;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(t("common.openPathFailed", { error: parsed.message }));
      logsStore.append("app", "error", `Failed to reveal path "${trimmed}": ${parsed.message}`);
      return false;
    }
  }

  async openUrl(url: string): Promise<boolean> {
    const trimmed = url.trim();
    if (!trimmed) return false;
    try {
      await openExternalUrl(trimmed);
      return true;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(t("common.openPathFailed", { error: parsed.message }));
      logsStore.append("app", "error", `Failed to open URL "${trimmed}": ${parsed.message}`);
      return false;
    }
  }

  async refreshBrowserProfiles(): Promise<BrowserProfileStatus[]> {
    if (!isTauriRuntime()) {
      return this.browserProfiles;
    }
    this.loadingBrowsers = true;
    try {
      const profiles = await detectBrowserProfiles();
      this.browserProfiles = profiles;
      return profiles;
    } catch (err) {
      const parsed = parseAppError(err);
      logsStore.append("app", "warn", `Browser profile scan failed: ${parsed.message}`);
      return this.browserProfiles;
    } finally {
      this.loadingBrowsers = false;
    }
  }

  reset(): void {
    this.closeCommandPalette();
    this.settingsSection = null;
    this.pendingStudioRequest = null;
    this.pendingCookieSave = null;
    this.activePage = "download";
    this.appInfo = null;
    this.isTauri = false;
    this.cookieSource = { kind: "none" };
    this.browserProfiles = [];
    this.loadingBrowsers = false;
    this.settingsOpen = false;
    this.settingsTab = "general";
    this.cookieModalOpen = false;
    this.cookieLocked = null;
    this.playlistModal = null;
    this.dragActive = false;
    this.pendingPlayerUrl = null;
    this.pendingPlayerStartSeconds = null;
    this.pendingPlayerAutoResolve = false;
  }
}

export const uiStore = new UiStore();
