export type LogLevel = "info" | "success" | "warn" | "error" | "stdout" | "stderr";
export type LogSource = "app" | "download" | "queue" | "transcript" | "player" | "tools";

export interface LogEntry {
  id: number;
  timestamp: string;
  level: LogLevel;
  source: LogSource;
  message: string;
}

const MAX_LOG_ENTRIES = 2000;

function nowTimeLabel(): string {
  const now = new Date();
  return [
    String(now.getHours()).padStart(2, "0"),
    String(now.getMinutes()).padStart(2, "0"),
    String(now.getSeconds()).padStart(2, "0"),
  ].join(":");
}

class LogsStore {
  // Immutable log records stored via `$state.raw` to avoid creating 2,000 deep Svelte proxies.
  entries = $state.raw<LogEntry[]>([]);
  levelFilter = $state<LogLevel | "all">("all");
  sourceFilter = $state<LogSource | "all">("all");
  searchQuery = $state<string>("");
  autoScroll = $state<boolean>(true);
  lastEntryId = $state<number>(0);
  private _errorCount = $state<number>(0);
  private nextId = 1;

  readonly filteredEntries = $derived.by<LogEntry[]>(() => {
    const q = this.searchQuery.trim().toLowerCase();
    if (this.levelFilter === "all" && this.sourceFilter === "all" && !q) {
      return this.entries;
    }
    return this.entries.filter((entry) => {
      if (this.levelFilter !== "all" && entry.level !== this.levelFilter) {
        return false;
      }
      if (this.sourceFilter !== "all" && entry.source !== this.sourceFilter) {
        return false;
      }
      if (q && !entry.message.toLowerCase().includes(q) && !entry.source.includes(q)) {
        return false;
      }
      return true;
    });
  });

  get errorCount(): number {
    return this._errorCount;
  }

  append(source: LogSource, level: LogLevel, message: string): void {
    const trimmed = message.trimEnd();
    if (!trimmed) return;

    const entry: LogEntry = {
      id: this.nextId++,
      timestamp: nowTimeLabel(),
      level,
      source,
      message: trimmed,
    };

    let evictedErrors = 0;
    const prev = this.entries;
    if (prev.length >= MAX_LOG_ENTRIES) {
      const overflow = prev.length - MAX_LOG_ENTRIES + 1;
      for (let i = 0; i < overflow; i += 1) {
        if (prev[i].level === "error") {
          evictedErrors += 1;
        }
      }
      const next = prev.slice(overflow);
      next.push(entry);
      this.entries = next;
    } else {
      this.entries = [...prev, entry];
    }

    this.lastEntryId = entry.id;
    const delta = (level === "error" ? 1 : 0) - evictedErrors;
    if (delta !== 0) {
      this._errorCount = Math.max(0, this._errorCount + delta);
    }
  }

  appendStreamLine(source: LogSource, stream: string, line: string): void {
    const normalized = stream.trim().toLowerCase();
    const level: LogLevel = normalized === "stderr" ? "stderr" : "stdout";
    this.append(source, level, line);
  }

  formatPlainText(): string {
    return this.filteredEntries
      .map((e) => `[${e.timestamp}] [${e.source.toUpperCase()}] [${e.level.toUpperCase()}] ${e.message}`)
      .join("\n");
  }

  clear(): void {
    this.entries = [];
    this._errorCount = 0;
    this.lastEntryId = 0;
  }

  reset(): void {
    this.entries = [];
    this._errorCount = 0;
    this.lastEntryId = 0;
    this.levelFilter = "all";
    this.sourceFilter = "all";
    this.searchQuery = "";
    this.autoScroll = true;
    this.nextId = 1;
  }
}

export const logsStore = new LogsStore();
