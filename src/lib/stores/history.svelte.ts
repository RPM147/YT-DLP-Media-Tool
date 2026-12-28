import { SvelteSet } from "svelte/reactivity";
import {
  checkHistoryFiles,
  clearHistory,
  isTauriRuntime,
  listHistory,
  parseAppError,
  removeHistoryEntry,
  type HistoryEntry,
} from "../api";
import { t } from "../i18n/index.svelte";
import { logsStore } from "./logs.svelte";
import { toastStore } from "./toast.svelte";

class HistoryStore {
  entries = $state<HistoryEntry[]>([]);
  readonly missingIds = new SvelteSet<string>();
  readonly removingIds = new SvelteSet<string>();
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
      const ids = new Set(rows.filter((row) => row.file_path).map((row) => row.id));
      for (const id of this.missingIds) {
        if (!ids.has(id)) this.missingIds.delete(id);
      }
      if (ids.size) void this.checkFiles([...ids], seq);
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

  private async checkFiles(ids: string[], seq: number): Promise<void> {
    try {
      const missing = new Set(await checkHistoryFiles(ids));
      if (seq !== this.reqSeq) return;
      this.missingIds.clear();
      for (const { id } of this.entries) {
        if (missing.has(id)) this.missingIds.add(id);
      }
    } catch (err) {
      logsStore.append("app", "warn", `Failed to check history files: ${parseAppError(err).message}`);
    }
  }

  async remove(entry: HistoryEntry, trashFile: boolean): Promise<void> {
    const { id } = entry;
    if (this.removingIds.has(id)) return;
    this.removingIds.add(id);
    try {
      const removed = await removeHistoryEntry(id, trashFile);
      this.entries = this.entries.filter((row) => row.id !== id);
      this.missingIds.delete(id);
      if (removed) toastStore.success(t("history.removedToast"));
      // A pending list may predate the deletion. Other rows can also share this file.
      if (this.loading || (trashFile && this.entries.some((row) => row.file_path === entry.file_path))) {
        void this.refresh();
      }
    } catch (err) {
      const parsed = parseAppError(err);
      if (parsed.code !== "CANCELLED") toastStore.error(parsed.message);
    } finally {
      this.removingIds.delete(id);
    }
  }

  async clear(): Promise<number> {
    if (!isTauriRuntime()) {
      const count = this.entries.length;
      this.entries = [];
      this.missingIds.clear();
      return count;
    }
    try {
      const removed = await clearHistory();
      ++this.reqSeq;
      this.loading = false;
      this.entries = [];
      this.missingIds.clear();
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
    this.missingIds.clear();
    this.removingIds.clear();
    this.loading = false;
    this.searchQuery = "";
    this.extFilter = "all";
    this.error = null;
    ++this.reqSeq;
  }
}

export const historyStore = new HistoryStore();
