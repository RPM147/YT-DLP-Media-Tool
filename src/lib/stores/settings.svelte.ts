import {
  createDefaultSettings,
  getSettings,
  isTauriRuntime,
  parseAppError,
  saveSettings,
  type AppLanguage,
  type AppSettings,
  type ThemeMode,
} from "../api";
import { setLanguage, t } from "../i18n/index.svelte";
import {
  computeAccentContrast,
  hexToRgbTriplet,
  isValidHexColor,
} from "../utils/format";
import { logsStore } from "./logs.svelte";
import { toastStore } from "./toast.svelte";

const themeSignal = $state({ revision: 0 });

export function applyThemeToDocument(themeMode: ThemeMode, accentHex: string): void {
  if (typeof document !== "undefined") {
    const root = document.documentElement;
    root.setAttribute("data-theme", themeMode === "light" ? "latte" : "mocha");

    const validAccent = isValidHexColor(accentHex)
      ? accentHex.trim().toLowerCase()
      : themeMode === "light"
        ? "#1e66f5"
        : "#89b4fa";

    root.style.setProperty("--accent", validAccent);
    root.style.setProperty("--accent-rgb", hexToRgbTriplet(validAccent));
    root.style.setProperty("--on-accent", computeAccentContrast(validAccent));
  }
  themeSignal.revision += 1;
}

class SettingsStore {
  data = $state<AppSettings>(createDefaultSettings());
  loaded = $state<boolean>(false);
  saving = $state<boolean>(false);
  error = $state<string | null>(null);

  get themeRevision(): number {
    return themeSignal.revision;
  }

  private loadPromise: Promise<AppSettings> | null = null;

  load(): Promise<AppSettings> {
    this.loadPromise ??= this.loadSettings().finally(() => {
      this.loadPromise = null;
    });
    return this.loadPromise;
  }

  private async loadSettings(): Promise<AppSettings> {
    if (!isTauriRuntime()) {
      this.applyVisuals(this.data);
      this.loaded = true;
      return this.data;
    }

    try {
      const fetched = await getSettings();
      fetched.routing_rules ??= [];
      this.data = fetched;
      this.error = null;
      this.loaded = true;
      this.applyVisuals(fetched);
      logsStore.append("app", "info", "Settings loaded");
      return fetched;
    } catch (err) {
      const parsed = parseAppError(err);
      this.error = parsed.message;
      this.applyVisuals(this.data);
      this.loaded = true;
      logsStore.append("app", "error", `Failed to load settings: ${parsed.message}`);
      return this.data;
    }
  }

  async save(next: AppSettings, options?: { silent?: boolean }): Promise<AppSettings | null> {
    this.saving = true;
    this.error = null;
    try {
      let persisted: AppSettings;
      if (isTauriRuntime()) {
        const saved = await saveSettings(next);
        persisted = {
          ...next,
          ...saved,
          // Rust omits optional values cleared by validation.
          rate_limit: saved.rate_limit ?? null,
          subtitle_format: saved.subtitle_format ?? null,
          proxy_url: saved.proxy_url ?? null,
          download_archive_path: saved.download_archive_path ?? null,
          routing_rules: saved.routing_rules ?? next.routing_rules ?? [],
          llm_prompt_recipes: saved.llm_prompt_recipes ?? next.llm_prompt_recipes,
          download_presets: saved.download_presets ?? next.download_presets,
          custom_tool_paths: saved?.custom_tool_paths ?? next.custom_tool_paths,
          cookie_source: saved?.cookie_source ?? next.cookie_source,
        };
      } else {
        persisted = {
          ...next,
          max_concurrent_downloads: Math.min(4, Math.max(1, next.max_concurrent_downloads)),
          concurrent_fragments: Math.min(32, Math.max(1, next.concurrent_fragments)),
        };
      }
      this.data = persisted;
      this.applyVisuals(persisted);
      if (!options?.silent) {
        const proxyCleared = next.proxy_url?.trim() && !persisted.proxy_url;
        const archiveCleared = next.download_archive_path?.trim() && !persisted.download_archive_path;
        if (proxyCleared) toastStore.warning(t("settings.proxyCleared"));
        if (archiveCleared) toastStore.warning(t("settings.archivePathCleared"));
        if (!proxyCleared && !archiveCleared) toastStore.success(t("settings.saveSuccess"));
      }
      logsStore.append("app", "info", "Settings saved");
      return persisted;
    } catch (err) {
      const parsed = parseAppError(err);
      this.error = parsed.message;
      toastStore.error(t("settings.saveFailed", { error: parsed.message }));
      logsStore.append("app", "error", `Settings save failed: ${parsed.message}`);
      return null;
    } finally {
      this.saving = false;
    }
  }

  async updatePartial(
    patch: Partial<AppSettings>,
    options?: { silent?: boolean }
  ): Promise<AppSettings | null> {
    if (this.loadPromise) await this.loadPromise;
    const merged: AppSettings = {
      ...this.data,
      ...patch,
      custom_tool_paths: patch.custom_tool_paths ?? { ...this.data.custom_tool_paths },
    };
    return this.save(merged, options);
  }

  async toggleThemeMode(): Promise<void> {
    const nextMode: ThemeMode = this.data.theme_mode === "dark" ? "light" : "dark";
    await this.updatePartial({ theme_mode: nextMode }, { silent: true });
  }

  async setAppLanguage(lang: AppLanguage): Promise<void> {
    setLanguage(lang);
    await this.updatePartial({ language: lang }, { silent: true });
  }

  private applyVisuals(settings: AppSettings): void {
    setLanguage(settings.language);
    applyThemeToDocument(settings.theme_mode, settings.theme_accent);
  }

  reset(): void {
    this.data = createDefaultSettings();
    this.loaded = false;
    this.saving = false;
    this.error = null;
    this.applyVisuals(this.data);
  }
}

export const settingsStore = new SettingsStore();
