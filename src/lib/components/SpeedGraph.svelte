<script lang="ts">
  import { t } from "../i18n/index.svelte";
  import { settingsStore, type SpeedSample } from "../stores";
  import { formatSpeed } from "../utils/format";

  interface Props {
    samples: SpeedSample[];
    active?: boolean;
    height?: number;
  }

  let { samples = [], active = false, height = 112 }: Props = $props();

  interface CachedThemeColors {
    accent: string;
    accentRgb: string;
    gridColor: string;
    mutedColor: string;
  }

  let canvasEl = $state<HTMLCanvasElement | null>(null);
  let containerEl = $state<HTMLDivElement | null>(null);
  let width = $state<number>(480);

  let cachedColors: CachedThemeColors | null = null;
  let frameScheduled = false;
  let pendingRafId = 0;

  let currentSpeed = $derived(
    samples.length > 0 ? samples[samples.length - 1].bytesPerSec : 0
  );
  const metrics = $derived.by(() => {
    let peak = 0;
    let sum = 0;
    for (const { bytesPerSec } of samples) {
      peak = Math.max(peak, bytesPerSec);
      sum += bytesPerSec;
    }
    return { peak, average: samples.length ? sum / samples.length : 0 };
  });

  function readThemeColors(): CachedThemeColors {
    const styles =
      typeof getComputedStyle === "function"
        ? getComputedStyle(document.documentElement)
        : null;
    return {
      accent: styles?.getPropertyValue("--accent").trim() || "#89b4fa",
      accentRgb: styles?.getPropertyValue("--accent-rgb").trim() || "137, 180, 250",
      gridColor: styles?.getPropertyValue("--surface-0").trim() || "#313244",
      mutedColor: styles?.getPropertyValue("--text-muted").trim() || "#9399b2",
    };
  }

  function drawCanvas(): void {
    const canvas = canvasEl;
    if (!canvas) return;
    const ctx = canvas.getContext?.("2d");
    if (!ctx) return;

    const currentSamples = samples;
    const w = width;
    const h = height;
    const isActive = active;
    const waitingLabel = t("speedGraph.waiting");
    const colors = cachedColors ?? (cachedColors = readThemeColors());

    const dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;
    const targetW = Math.max(1, Math.floor(w * dpr));
    const targetH = Math.max(1, Math.floor(h * dpr));
    if (canvas.width !== targetW || canvas.height !== targetH) {
      canvas.width = targetW;
      canvas.height = targetH;
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    const padTop = 10;
    const padBottom = 10;
    const padX = 4;
    const chartW = Math.max(10, w - padX * 2);
    const chartH = Math.max(10, h - padTop - padBottom);

    // Subtle horizontal gridlines
    ctx.strokeStyle = colors.gridColor;
    ctx.lineWidth = 1;
    ctx.setLineDash([3, 4]);
    for (let i = 0; i <= 2; i += 1) {
      const y = padTop + (chartH * i) / 2;
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(w, y);
      ctx.stroke();
    }
    ctx.setLineDash([]);

    if (currentSamples.length === 0) {
      ctx.fillStyle = colors.mutedColor;
      ctx.font = "12px 'Segoe UI', system-ui, sans-serif";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(waitingLabel, w / 2, h / 2);
      return;
    }

    const maxVal = Math.max(1024, metrics.peak * 1.15);
    const count = currentSamples.length;
    const stepX = count > 1 ? chartW / (count - 1) : chartW;

    const yAt = (i: number) =>
      padTop + chartH - (Math.min(maxVal, Math.max(0, currentSamples[i].bytesPerSec)) / maxVal) * chartH;

    // Trace the same smoothed path for the area and the stroke.
    const trace = () => {
      let x = padX;
      let y = yAt(0);
      ctx.beginPath();
      ctx.moveTo(x, y);
      for (let i = 1; i < count; i++) {
        const nextX = padX + i * stepX;
        const nextY = yAt(i);
        ctx.quadraticCurveTo(x, y, (x + nextX) / 2, (y + nextY) / 2);
        x = nextX;
        y = nextY;
      }
      ctx.lineTo(count === 1 ? w - padX : x, y);
    };

    // Area gradient
    const gradient = ctx.createLinearGradient(0, padTop, 0, h);
    gradient.addColorStop(0, `rgba(${colors.accentRgb}, 0.34)`);
    gradient.addColorStop(1, `rgba(${colors.accentRgb}, 0.02)`);

    trace();
    ctx.lineTo(w - padX, h - padBottom);
    ctx.lineTo(padX, h - padBottom);
    ctx.closePath();
    ctx.fillStyle = gradient;
    ctx.fill();

    // Stroke line
    trace();
    ctx.strokeStyle = colors.accent;
    ctx.lineWidth = 2;
    ctx.lineJoin = "round";
    ctx.lineCap = "round";
    ctx.stroke();

    // Active pulse indicator strictly inside canvas bounds
    if (isActive) {
      const tipX = count === 1 ? w - padX : Math.min(w - padX, padX + (count - 1) * stepX);
      ctx.beginPath();
      ctx.arc(tipX, yAt(count - 1), 4, 0, Math.PI * 2);
      ctx.fillStyle = colors.accent;
      ctx.fill();
    }
  }

  function scheduleDraw(): void {
    if (!canvasEl) return;
    if (typeof requestAnimationFrame === "function") {
      // Coalesce high-frequency (>60Hz) updates onto a single pending frame without
      // cancelling/starving the active rAF callback.
      if (frameScheduled) return;
      frameScheduled = true;
      const id = requestAnimationFrame(() => {
        frameScheduled = false;
        pendingRafId = 0;
        drawCanvas();
      });
      if (frameScheduled) {
        pendingRafId = id;
      }
    } else {
      drawCanvas();
    }
  }

  $effect(() => {
    if (!containerEl || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver((entries) => {
      for (const entry of entries) {
        if (entry.contentRect.width > 0) {
          width = Math.round(entry.contentRect.width);
        }
      }
    });
    observer.observe(containerEl);
    return () => observer.disconnect();
  });

  // Invalidate cached CSS custom properties whenever theme mode, accent, or live
  // SettingsModal theme preview (`applyThemeToDocument`) changes.
  $effect(() => {
    void settingsStore.data.theme_mode;
    void settingsStore.data.theme_accent;
    void settingsStore.themeRevision;
    cachedColors = readThemeColors();
    scheduleDraw();
  });

  // Schedule a coalesced canvas repaint whenever samples, dimensions, activity, or language change.
  $effect(() => {
    void canvasEl;
    void samples;
    void width;
    void height;
    void active;
    void t("speedGraph.waiting");
    scheduleDraw();
  });

  // Cancel any pending frame only when the component unmounts.
  $effect(() => {
    return () => {
      if (frameScheduled && pendingRafId !== 0 && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(pendingRafId);
      }
      frameScheduled = false;
      pendingRafId = 0;
    };
  });
</script>

<div class="panel-inset p-3">
  <div class="mb-2 flex flex-wrap items-center justify-between gap-2 text-xs">
    <span class="font-semibold" style="color: var(--text-secondary);">
      {t("speedGraph.title")}
    </span>
    <div class="tabular-nums flex items-center gap-4">
      <span style="color: var(--text-muted);">
        {t("speedGraph.current")}:
        <strong class="ml-1" style="color: var(--accent);">{formatSpeed(currentSpeed)}</strong>
      </span>
      <span style="color: var(--text-muted);">
        {t("speedGraph.peak")}:
        <strong class="ml-1" style="color: var(--text-primary);">{formatSpeed(metrics.peak)}</strong>
      </span>
      <span style="color: var(--text-muted);">
        {t("speedGraph.average")}:
        <strong class="ml-1" style="color: var(--text-secondary);">{formatSpeed(metrics.average)}</strong>
      </span>
    </div>
  </div>

  <div bind:this={containerEl} class="relative w-full overflow-hidden rounded-lg">
    <canvas
      bind:this={canvasEl}
      style={`width: 100%; height: ${height}px; display: block;`}
      aria-label={t("speedGraph.title")}
    ></canvas>
  </div>
</div>
