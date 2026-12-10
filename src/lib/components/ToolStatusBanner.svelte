<script lang="ts">
  import { t } from "../i18n/index.svelte";
  import { toolsStore, uiStore } from "../stores";
  import Icon from "./Icon.svelte";

  let missingList = $derived(toolsStore.missingTools);
  let visible = $derived(
    toolsStore.report !== null &&
      missingList.length > 0 &&
      !toolsStore.bannerDismissed
  );
  let missingNames = $derived(missingList.map((m) => m.tool).join(", "));
</script>

{#if visible}
  <div
    class="flex flex-wrap items-center justify-between gap-3 border-b px-5 py-2.5 text-xs"
    style="background-color: rgba(var(--yellow-rgb), 0.1); border-color: rgba(var(--yellow-rgb), 0.3);"
    role="alert"
  >
    <div class="flex min-w-0 items-center gap-2.5">
      <span class="shrink-0" style="color: var(--yellow);">
        <Icon name="alert" size={16} />
      </span>
      <div class="min-w-0">
        <span class="font-semibold" style="color: var(--text-primary);">
          {t("tools.missingBannerTitle", { tools: missingNames })}
        </span>
        <span class="ml-2 hidden sm:inline" style="color: var(--text-secondary);">
          {t("tools.missingBannerDesc")}
        </span>
      </div>
    </div>

    <div class="flex flex-wrap items-center gap-2">
      {#if missingList.length > 1}
        <button
          type="button"
          disabled={toolsStore.isAnyInstalling}
          onclick={() => void toolsStore.installAllMissing()}
          class="btn-primary flex items-center gap-1.5 px-2.5 py-1 text-xs"
        >
          <Icon name="shield" size={13} />
          <span>{t("tools.installAll")}</span>
        </button>
      {/if}

      {#each missingList as toolStatus (toolStatus.tool)}
        {@const busy = toolsStore.isInstalling(toolStatus.tool)}
        <button
          type="button"
          disabled={busy || toolsStore.isAnyInstalling}
          onclick={() => void toolsStore.install(toolStatus.tool)}
          class="btn-secondary flex items-center gap-1.5 px-2.5 py-1 text-xs"
        >
          <Icon name={busy ? "refresh" : "download"} size={13} class={busy ? "animate-spin-smooth" : ""} />
          <span>
            {busy
              ? t("tools.installing", { tool: toolStatus.tool })
              : t("tools.install", { tool: toolStatus.tool })}
          </span>
        </button>
      {/each}

      <button
        type="button"
        onclick={() => uiStore.openSettings("tools")}
        class="btn-ghost px-2 py-1 text-xs font-medium"
      >
        {t("tools.manageTools")}
      </button>

      <button
        type="button"
        onclick={() => toolsStore.dismissBanner()}
        aria-label={t("common.close")}
        class="btn-ghost p-1"
      >
        <Icon name="x" size={14} />
      </button>
    </div>
  </div>
{/if}
