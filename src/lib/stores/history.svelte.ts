import {
  clearHistory,
  isTauriRuntime,
  listHistory,
  parseAppError,
  type HistoryEntry,
} from "../api";
import { t } from "../i18n/index.svelte";
import { logsStore } from "./logs.svelte";
import { toastStore } from "./toast.svelte";

class HistoryStore {
  entries = $state<HistoryEntry[]>([]);
  loading = $state<boolean>(false);
  searchQuery = $state<string>("");
  extFilter = $state<string>("all");
  error = $state<string | null>(null);
  private reqSeq = 0;

  get availableExtensions(): string[] {
    const set = new Set<string>();
    for (const entry of this.entries) {
      const ext = entry.ext.trim().toLowerCase();
      if (ext) set.add(ext);
    }
    return Array.from(set).sort();
  }

  get filteredEntries(): HistoryEntry[] {
    if (this.extFilter === "all") return this.entries;
    const target = this.extFilter.toLowerCase();
    return this.entries.filter((entry) => entry.ext.trim().toLowerCase() === target);
  }

  async refresh(query?: string): Promise<HistoryEntry[]> {
    if (query !== undefined) {
      this.searchQuery = query;
    }
    if (!isTauriRuntime()) {
      return this.entries;
    }
    const seq = ++this.reqSeq;
    this.loading = true;
    this.error = null;
    try {
      const rows = await listHistory(this.searchQuery.trim() || null, 500);
      if (seq !== this.reqSeq) {
        return this.entries;
      }
      this.entries = rows;
      return rows;
    } catch (err) {
      if (seq === this.reqSeq) {
        const parsed = parseAppError(err);
        this.error = parsed.message;
        logsStore.append("app", "error", `Failed to load history: ${parsed.message}`);
      }
      return this.entries;
    } finally {
      if (seq === this.reqSeq) {
        this.loading = false;
      }
    }
  }

  async clear(): Promise<number> {
    if (!isTauriRuntime()) {
      const count = this.entries.length;
      this.entries = [];
      return count;
    }
    try {
      const removed = await clearHistory();
      this.entries = [];
      toastStore.success(t("history.clearedToast", { count: removed }));
      logsStore.append("app", "info", `Cleared ${removed} history entries`);
      return removed;
    } catch (err) {
      const parsed = parseAppError(err);
      toastStore.error(parsed.message);
      logsStore.append("app", "error", `Failed to clear history: ${parsed.message}`);
      return 0;
    }
  }

  reset(): void {
    this.entries = [];
    this.loading = false;
    this.searchQuery = "";
    this.extFilter = "all";
    this.error = null;
    this.reqSeq = 0;
  }
}

export const historyStore = new HistoryStore();
