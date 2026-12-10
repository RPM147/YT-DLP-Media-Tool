import {
  getToolsStatus,
  installOrUpdateTool,
  isTauriRuntime,
  parseAppError,
  type ToolInstallResult,
  type ToolKind,
  type ToolsStatusReport,
  type ToolStatus,
} from "../api";
import { t } from "../i18n/index.svelte";
import { logsStore } from "./logs.svelte";
import { toastStore } from "./toast.svelte";

class ToolsStore {
  report = $state<ToolsStatusReport | null>(null);
  loading = $state<boolean>(false);
  installing = $state<Partial<Record<ToolKind, boolean>>>({});
  bannerDismissed = $state<boolean>(false);
  error = $state<string | null>(null);

  get tools(): ToolStatus[] {
    return this.report?.tools ?? [];
  }

  get missingTools(): ToolStatus[] {
    return this.tools.filter((item) => !item.available);
  }

  get allAvailable(): boolean {
    if (!this.report) return true;
    return this.report.all_available;
  }

  get isAnyInstalling(): boolean {
    return Object.values(this.installing).some(Boolean);
  }

  isInstalling(tool: ToolKind): boolean {
    return Boolean(this.installing[tool]);
  }

  async refresh(): Promise<ToolsStatusReport | null> {
    if (!isTauriRuntime()) {
      return this.report;
    }
    this.loading = true;
    this.error = null;
    try {
      const report = await getToolsStatus();
      this.report = report;
      if (report.all_available) {
        this.bannerDismissed = false;
      }
      logsStore.append(
        "tools",
        "info",
        `Tools inspected: ${report.tools.filter((x) => x.available).length}/${report.tools.length} available`
      );
      return report;
    } catch (err) {
      const parsed = parseAppError(err);
      this.error = parsed.message;
      logsStore.append("tools", "error", `Tool status inspection failed: ${parsed.message}`);
      return null;
    } finally {
      this.loading = false;
    }
  }

  async install(tool: ToolKind): Promise<ToolInstallResult | null> {
    if (this.installing[tool]) return null;
    this.installing = { ...this.installing, [tool]: true };
    logsStore.append("tools", "info", `Installing/updating ${tool} with SHA256 verification...`);

    try {
      const result = await installOrUpdateTool(tool);
      toastStore.success(
        t("tools.installedToast", {
          tool: result.tool,
          version: result.version ?? result.release_tag ?? "ok",
        })
      );
      logsStore.append(
        "tools",
        "success",
        `${tool} installed at ${result.path} (sha256: ${result.sha256.slice(0, 12)}...)`
      );
      await this.refresh();
      return result;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(t("tools.installFailed", { tool, error: parsed.message }));
      logsStore.append("tools", "error", `Install ${tool} failed: ${parsed.message}`);
      return null;
    } finally {
      const next = { ...this.installing };
      delete next[tool];
      this.installing = next;
    }
  }

  async installAllMissing(): Promise<void> {
    const missing = this.missingTools.map((m) => m.tool);
    // Installing ffmpeg also installs ffprobe and ffplay in one archive.
    const deduplicated: ToolKind[] = [];
    let hasFfmpegBundle = false;
    for (const tool of missing) {
      if (tool === "ffmpeg" || tool === "ffprobe" || tool === "ffplay") {
        if (!hasFfmpegBundle) {
          hasFfmpegBundle = true;
          deduplicated.push("ffmpeg");
        }
      } else {
        deduplicated.push(tool);
      }
    }
    for (const tool of deduplicated) {
      await this.install(tool);
    }
  }

  dismissBanner(): void {
    this.bannerDismissed = true;
  }

  reset(): void {
    this.report = null;
    this.loading = false;
    this.installing = {};
    this.bannerDismissed = false;
    this.error = null;
  }
}

export const toolsStore = new ToolsStore();
