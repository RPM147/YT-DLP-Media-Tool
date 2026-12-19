<script lang="ts">
  import type { ChapterInfo } from "../api";
  import { t } from "../i18n/index.svelte";
  import { formatSecondsTimestamp, parseTimestampToSeconds } from "../utils/format";
  import Icon from "./Icon.svelte";

  interface Props {
    duration: number;
    chapters: ChapterInfo[];
    startTime: string | null | undefined;
    endTime: string | null | undefined;
    disabled?: boolean;
  }

  let { duration, chapters, startTime = $bindable(), endTime = $bindable(), disabled = false }: Props = $props();
  type Thumb = "start" | "end";
  let track = $state<HTMLDivElement>()!;
  let drag: { id: number; thumb: Thumb } | null = null;
  let effectiveDuration = $derived(chapters.reduce((max, c) => Math.max(max, c.end_time), duration || 0));
  let active = $derived(Boolean(startTime?.trim() || endTime?.trim()));
  let expanded = $state(false);
  $effect(() => {
    // Keep the track mounted when dragging back to the full range.
    if (chapters.length || active) expanded = true;
  });
  let gap = $derived(effectiveDuration >= 1 ? 1 : Math.min(0.001, effectiveDuration));
  let parsedStart = $derived(parseTimestampToSeconds(startTime));
  let parsedEnd = $derived(parseTimestampToSeconds(endTime));
  let start = $derived(Math.min(parsedStart ?? 0, effectiveDuration - gap));
  let end = $derived(Math.min(effectiveDuration, Math.max(start + gap, parsedEnd ?? effectiveDuration)));
  const position = (value: number) => effectiveDuration ? 100 * value / effectiveDuration : 0;
  const timestamp = (value: number) => formatSecondsTimestamp(value, true);

  function clear() {
    startTime = null;
    endTime = null;
  }

  function normalizeFullRange() {
    if (disabled || !active || effectiveDuration <= 0) return;
    if ((!startTime?.trim() || parsedStart === 0) && (!endTime?.trim() || (parsedEnd ?? 0) >= effectiveDuration)) {
      clear();
    }
  }

  $effect(() => {
    // Don't erase the leading zero while the user types a timestamp in OptionsCard.
    const input = document.activeElement;
    if (active && input instanceof HTMLInputElement && input.type === "text") {
      input.addEventListener("blur", normalizeFullRange);
      return () => input.removeEventListener("blur", normalizeFullRange);
    }
    normalizeFullRange();
  });

  function select(from: number, to: number) {
    if (disabled) return;
    const left = Math.max(0, Math.min(from, effectiveDuration - gap));
    const right = Math.min(effectiveDuration, Math.max(left + gap, to));
    if (left <= 0 && right >= effectiveDuration) clear();
    else {
      startTime = timestamp(left);
      endTime = timestamp(right);
    }
  }

  function move(thumb: Thumb, value: number) {
    if (thumb === "start") select(Math.min(value, end - gap), end);
    else select(start, Math.max(start + gap, value));
  }

  function keydown(event: KeyboardEvent, thumb: Thumb) {
    if (disabled) return;
    const step = event.shiftKey ? 10 : 1;
    const current = thumb === "start" ? start : end;
    let next: number;
    switch (event.key) {
      case "Home": next = 0; break;
      case "End": next = effectiveDuration; break;
      case "ArrowLeft": next = current - step; break;
      case "ArrowRight": next = current + step; break;
      default: return;
    }
    event.preventDefault();
    move(thumb, next);
  }

  function pointerValue(event: PointerEvent) {
    const rect = track.getBoundingClientRect();
    const fraction = Math.max(0, Math.min(1, (event.clientX - rect.left) / (rect.width || 1)));
    return fraction === 1 || effectiveDuration < 1 ? fraction * effectiveDuration : Math.round(fraction * effectiveDuration);
  }

  function pointerDown(event: PointerEvent) {
    if (disabled || event.button !== 0 || drag) return;
    const value = pointerValue(event);
    const hit = (event.target as HTMLElement).dataset.thumb as Thumb | undefined;
    const thumb = hit ?? (Math.abs(value - start) <= Math.abs(value - end) ? "start" : "end");
    drag = { id: event.pointerId, thumb };
    track.setPointerCapture(event.pointerId);
    track.querySelector<HTMLElement>(`[data-thumb="${thumb}"]`)?.focus();
    if (!hit) move(thumb, value);
  }

  function pointerEnd(event: PointerEvent) {
    if (drag?.id === event.pointerId) drag = null;
  }
</script>

<section class="panel-card space-y-2 p-4 text-xs">
  <div class="flex items-center gap-2">
    <button type="button" class="btn-ghost flex items-center gap-2 px-2 py-1 text-sm font-semibold"
      aria-expanded={expanded} onclick={() => expanded = !expanded}>
      <Icon name="scissors" size={16} /> {t("trim.title")}
      <span aria-hidden="true">{expanded ? "−" : "+"}</span>
    </button>
    {#if expanded || active}
      <span class="badge-accent rounded-md px-2 py-1 tabular-nums">{timestamp(end - start)}</span>
      <button type="button" class="btn-secondary ml-auto px-3 py-1" disabled={disabled || !active}
        onclick={clear}>{t("common.clear")}</button>
    {/if}
  </div>
  {#if expanded && effectiveDuration > 0}
    <div class="flex justify-between px-2 font-mono">
      <span>{timestamp(start)}</span><span>{timestamp(end)}</span>
    </div>
    <div bind:this={track} class="relative mx-3 h-8 touch-none select-none" role="group" aria-label={t("trim.title")}
      class:opacity-50={disabled} onpointerdown={pointerDown}
      onpointermove={(e) => { if (drag?.id === e.pointerId) move(drag.thumb, pointerValue(e)); }}
      onpointerup={pointerEnd} onpointercancel={pointerEnd} onlostpointercapture={pointerEnd}>
      <div class="absolute inset-x-0 top-3 h-2 rounded-full bg-(--surface-0)"></div>
      <div class="absolute top-3 h-2 rounded-full bg-(--accent)" style:left={position(start) + "%"}
        style:width={position(end - start) + "%"}></div>
      {#each chapters as chapter, i (i)}
        <span class="absolute top-2 h-4 w-px bg-(--text-muted)" style:left={position(chapter.start_time) + "%"}></span>
      {/each}
      {#each ["start", "end"] as side (side)}
        {@const thumb = side as Thumb}
        {@const value = thumb === "start" ? start : end}
        <div role="slider" data-thumb={thumb} tabindex={disabled ? -1 : 0} aria-disabled={disabled}
          aria-label={t(thumb === "start" ? "trim.start" : "trim.end")}
          aria-valuemin={thumb === "start" ? 0 : start + gap}
          aria-valuemax={thumb === "start" ? end - gap : effectiveDuration}
          aria-valuenow={value} aria-valuetext={timestamp(value)}
          onkeydown={(event) => keydown(event, thumb)}
          class="absolute top-1 h-6 w-4 -translate-x-1/2 cursor-ew-resize rounded-md border-2 border-(--bg-crust) bg-(--accent) shadow-sm focus-visible:z-10 focus-visible:outline-2"
          style:left={position(value) + "%"}></div>
      {/each}
    </div>
    {#if chapters.length}
      <p class="text-(--text-muted)">{t("trim.hint")}</p>
      <div class="flex max-h-36 flex-wrap gap-1.5 overflow-y-auto">
        {#each chapters as chapter, i (i)}
          {@const selected = active && start <= chapter.start_time + 0.0006 && end >= chapter.end_time - 0.0006}
          <button type="button" {disabled} aria-pressed={selected}
            class={selected ? "btn-primary px-2 py-1" : "btn-secondary px-2 py-1"}
            onclick={(e) => {
              if (!e.shiftKey) select(chapter.start_time, chapter.end_time);
              else if (chapter.start_time < start) select(chapter.start_time, end);
              else select(start, chapter.end_time);
            }}>
            <span class="tabular-nums opacity-75">{timestamp(chapter.start_time)}</span> {chapter.title}
          </button>
        {/each}
      </div>
    {/if}
  {/if}
</section>
