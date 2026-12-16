<script lang="ts">
  import { t } from "../i18n/index.svelte";
  import { clipboardStore, downloadsStore, queueStore, uiStore } from "../stores";
  import Icon from "./Icon.svelte";

  function load(url: string) {
    downloadsStore.setUrl(url, { autoFetch: true });
    uiStore.navigate("download");
    clipboardStore.dismiss();
  }

  function enqueue(url: string) {
    void queueStore.addItem({
      url,
      options: { ...downloadsStore.buildCurrentOptions(url), custom_format: null },
    });
    clipboardStore.dismiss();
  }
</script>

{#if clipboardStore.detectedUrl !== null}
  {@const url = clipboardStore.detectedUrl}
  <div class="flex flex-wrap items-center gap-2 border-b px-5 py-2 text-xs"
    style="border-color: var(--surface-0); background: var(--bg-mantle);">
    <div class="flex min-w-0 flex-1 items-center gap-2" aria-live="polite">
      <Icon name="clipboard" size={15} class="shrink-0" />
      <span class="badge-accent max-w-1/2 truncate rounded-full px-2 py-1">{clipboardStore.detectedHost}</span>
      <span class="truncate" title={url}>{url}</span>
    </div>
    <button type="button" class="btn-primary px-3 py-1.5" onclick={() => load(url)}>
      {t("clipboard.load")}
    </button>
    <button type="button" class="btn-secondary px-3 py-1.5" onclick={() => enqueue(url)}>
      {t("download.addToQueue")}
    </button>
    <button type="button" class="btn-ghost p-1.5" aria-label={t("common.close")} onclick={() => clipboardStore.dismiss()}>
      <Icon name="x" size={15} />
    </button>
  </div>
{/if}
