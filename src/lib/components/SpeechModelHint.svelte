<script lang="ts">
  import { t } from "../i18n/index.svelte";
  import { speechStore } from "../stores/speech.svelte";
  import { uiStore } from "../stores/ui.svelte";

  let { settings = false }: { settings?: boolean } = $props();
</script>

{#if speechStore.status && !speechStore.hasModel}
  <div class="flex flex-wrap items-center gap-2" style="color: var(--yellow);">
    {t("errorHint.speech")}
    {#if !settings}
      <button class="btn-secondary px-2 py-1" type="button" onclick={() => uiStore.openSettings("transcripts")}>
        {t("settings.title")} → {t("settings.tabTranscripts")}
      </button>
    {/if}
  </div>
{/if}
