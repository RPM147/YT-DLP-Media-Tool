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

  let canvasEl = $state<HTMLCanvasElement | null>(null);
  let containerEl = $state<HTMLDivElement | null>(null);
  let width = $state<number>(480);

  let currentSpeed = $derived(
    samples.length > 0 ? samples[samples.length - 1].bytesPerSec : 0
  );
  let peakSpeed = $derived(
    samples.reduce((max, item) => (item.bytesPerSec > max ? item.bytesPerSec : max), 0)
  );
  let avgSpeed = $derived(
    samples.length > 0
      ? samples.reduce((sum, item) => sum + item.bytesPerSec, 0) / samples.length
      : 0
  );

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

  $effect(() => {
    const canvas = canvasEl;
    const currentSamples = samples;
    const w = width;
    const h = height;
    const isActive = active;
    // Track reactive language, theme mode, and accent synchronously so canvas redraws immediately on switch.
    const waitingLabel = t("speedGraph.waiting");
    void settingsStore.data.theme_mode;
    void settingsStore.data.theme_accent;
    if (!canvas) return;

    let frameId = 0;
    const draw = () => {
      const ctx = canvas.getContext?.("2d");
      if (!ctx) return;

      const dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;
      canvas.width = Math.max(1, Math.floor(w * dpr));
      canvas.height = Math.max(1, Math.floor(h * dpr));
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

      ctx.clearRect(0, 0, w, h);

      const styles =
        typeof getComputedStyle === "function"
          ? getComputedStyle(document.documentElement)
          : null;
      const accent = styles?.getPropertyValue("--accent").trim() || "#89b4fa";
      const accentRgb = styles?.getPropertyValue("--accent-rgb").trim() || "137, 180, 250";
      const gridColor = styles?.getPropertyValue("--surface-0").trim() || "#313244";
      const mutedColor = styles?.getPropertyValue("--text-muted").trim() || "#9399b2";

      const padTop = 10;
      const padBottom = 10;
      const chartH = Math.max(10, h - padTop - padBottom);

      // Subtle horizontal gridlines
      ctx.strokeStyle = gridColor;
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
        ctx.fillStyle = mutedColor;
        ctx.font = "12px 'Segoe UI', system-ui, sans-serif";
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(waitingLabel, w / 2, h / 2);
        return;
      }

      const maxVal = Math.max(
        1024,
        currentSamples.reduce((m, s) => Math.max(m, s.bytesPerSec), 0) * 1.15
      );
      const count = currentSamples.length;
      const stepX = count > 1 ? w / (count - 1) : w;

      const points = currentSamples.map((s, idx) => ({
        x: count > 1 ? idx * stepX : w,
        y: padTop + chartH - (Math.min(maxVal, Math.max(0, s.bytesPerSec)) / maxVal) * chartH,
      }));

      // Area gradient
      const gradient = ctx.createLinearGradient(0, padTop, 0, h);
      gradient.addColorStop(0, `rgba(${accentRgb}, 0.34)`);
      gradient.addColorStop(1, `rgba(${accentRgb}, 0.02)`);

      ctx.beginPath();
      if (points.length === 1) {
        ctx.moveTo(0, points[0].y);
        ctx.lineTo(w, points[0].y);
      } else {
        ctx.moveTo(points[0].x, points[0].y);
        for (let i = 0; i < points.length - 1; i += 1) {
          const midX = (points[i].x + points[i + 1].x) / 2;
          const midY = (points[i].y + points[i + 1].y) / 2;
          ctx.quadraticCurveTo(points[i].x, points[i].y, midX, midY);
        }
        const last = points[points.length - 1];
        ctx.lineTo(last.x, last.y);
      }

      ctx.lineTo(w, h - padBottom);
      ctx.lineTo(0, h - padBottom);
      ctx.closePath();
      ctx.fillStyle = gradient;
      ctx.fill();

      // Stroke line
      ctx.beginPath();
      if (points.length === 1) {
        ctx.moveTo(0, points[0].y);
        ctx.lineTo(w, points[0].y);
      } else {
        ctx.moveTo(points[0].x, points[0].y);
        for (let i = 0; i < points.length - 1; i += 1) {
          const midX = (points[i].x + points[i + 1].x) / 2;
          const midY = (points[i].y + points[i + 1].y) / 2;
          ctx.quadraticCurveTo(points[i].x, points[i].y, midX, midY);
        }
        const last = points[points.length - 1];
        ctx.lineTo(last.x, last.y);
      }
      ctx.strokeStyle = accent;
      ctx.lineWidth = 2;
      ctx.lineJoin = "round";
      ctx.lineCap = "round";
      ctx.stroke();

      // Active pulse indicator on latest point
      const tip = points[points.length - 1];
      if (isActive && tip) {
        ctx.beginPath();
        ctx.arc(tip.x - 2, tip.y, 4, 0, Math.PI * 2);
        ctx.fillStyle = accent;
        ctx.fill();
      }
    };

    if (typeof requestAnimationFrame === "function") {
      frameId = requestAnimationFrame(draw);
      return () => cancelAnimationFrame(frameId);
    } else {
      draw();
    }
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
        <strong class="ml-1" style="color: var(--text-primary);">{formatSpeed(peakSpeed)}</strong>
      </span>
      <span style="color: var(--text-muted);">
        {t("speedGraph.average")}:
        <strong class="ml-1" style="color: var(--text-secondary);">{formatSpeed(avgSpeed)}</strong>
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
