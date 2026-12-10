export type ToastVariant = "info" | "success" | "warning" | "error";

export interface ToastAction {
  label: string;
  onClick: () => void;
}

export interface ToastItem {
  id: string;
  variant: ToastVariant;
  message: string;
  detail?: string;
  durationMs: number;
  action?: ToastAction;
}

const DEFAULT_DURATION: Record<ToastVariant, number> = {
  info: 4000,
  success: 4000,
  warning: 5500,
  error: 7000,
};

const MAX_VISIBLE_TOASTS = 5;

class ToastStore {
  items = $state<ToastItem[]>([]);
  private timers = new Map<string, ReturnType<typeof setTimeout>>();
  private seq = 0;

  push(
    variant: ToastVariant,
    message: string,
    options?: {
      detail?: string;
      durationMs?: number;
      action?: ToastAction;
    }
  ): string {
    const id = `toast-${Date.now()}-${++this.seq}`;
    const durationMs = options?.durationMs ?? DEFAULT_DURATION[variant];
    const entry: ToastItem = {
      id,
      variant,
      message,
      detail: options?.detail,
      durationMs,
      action: options?.action,
    };

    const next = [...this.items, entry];
    while (next.length > MAX_VISIBLE_TOASTS) {
      const evicted = next.shift();
      if (evicted) {
        this.clearTimer(evicted.id);
      }
    }
    this.items = next;

    if (durationMs > 0) {
      const timer = setTimeout(() => {
        this.dismiss(id);
      }, durationMs);
      this.timers.set(id, timer);
    }

    return id;
  }

  info(message: string, options?: { detail?: string; durationMs?: number; action?: ToastAction }): string {
    return this.push("info", message, options);
  }

  success(message: string, options?: { detail?: string; durationMs?: number; action?: ToastAction }): string {
    return this.push("success", message, options);
  }

  warning(message: string, options?: { detail?: string; durationMs?: number; action?: ToastAction }): string {
    return this.push("warning", message, options);
  }

  error(message: string, options?: { detail?: string; durationMs?: number; action?: ToastAction }): string {
    return this.push("error", message, options);
  }

  dismiss(id: string): void {
    this.clearTimer(id);
    this.items = this.items.filter((item) => item.id !== id);
  }

  clear(): void {
    for (const timer of this.timers.values()) {
      clearTimeout(timer);
    }
    this.timers.clear();
    this.items = [];
  }

  private clearTimer(id: string): void {
    const timer = this.timers.get(id);
    if (timer) {
      clearTimeout(timer);
      this.timers.delete(id);
    }
  }
}

export const toastStore = new ToastStore();
