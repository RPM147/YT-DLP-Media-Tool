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
  entries = $state<LogEntry[]>([]);
  levelFilter = $state<LogLevel | "all">("all");
  sourceFilter = $state<LogSource | "all">("all");
  searchQuery = $state<string>("");
  autoScroll = $state<boolean>(true);
  private nextId = 1;

  get errorCount(): number {
    return this.entries.reduce(
      (acc, entry) => acc + (entry.level === "error" ? 1 : 0),
      0
    );
  }

  get filteredEntries(): LogEntry[] {
    const q = this.searchQuery.trim().toLowerCase();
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

    const next = [...this.entries, entry];
    if (next.length > MAX_LOG_ENTRIES) {
      next.splice(0, next.length - MAX_LOG_ENTRIES);
    }
    this.entries = next;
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
  }

  reset(): void {
    this.entries = [];
    this.levelFilter = "all";
    this.sourceFilter = "all";
    this.searchQuery = "";
    this.autoScroll = true;
    this.nextId = 1;
  }
}

export const logsStore = new LogsStore();
