<script lang="ts">
  import { t } from "../i18n/index.svelte";
  import SpeechModelHint from "./SpeechModelHint.svelte";

  let { checked = $bindable(), disabled = false, watch = false, settings = false }: {
    checked: boolean;
    disabled?: boolean;
    watch?: boolean;
    settings?: boolean;
  } = $props();
</script>

<div class="space-y-1 text-xs" style="color: var(--text-secondary);">
  <label class="flex cursor-pointer items-center gap-2">
    <input type="checkbox" bind:checked {disabled} class="h-4 w-4 accent-[var(--accent)]" />
    {t("speech.fallback")}
  </label>
  <p style="color: var(--text-muted);">{t("speech.help")} {watch ? t("speech.waitDay") : ""}</p>
  {#if checked}
    <SpeechModelHint {settings} />
  {/if}
</div>
