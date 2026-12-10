<script lang="ts">
  import { t } from "../i18n/index.svelte";
  import { toastStore, type ToastVariant } from "../stores";
  import Icon, { type IconName } from "./Icon.svelte";

  function variantStyle(variant: ToastVariant): string {
    switch (variant) {
      case "success":
        return "border-left: 3px solid var(--green);";
      case "warning":
        return "border-left: 3px solid var(--yellow);";
      case "error":
        return "border-left: 3px solid var(--red);";
      default:
        return "border-left: 3px solid var(--accent);";
    }
  }

  function variantColor(variant: ToastVariant): string {
    switch (variant) {
      case "success":
        return "color: var(--green);";
      case "warning":
        return "color: var(--yellow);";
      case "error":
        return "color: var(--red);";
      default:
        return "color: var(--accent);";
    }
  }

  function variantIcon(variant: ToastVariant): IconName {
    switch (variant) {
      case "success":
        return "check";
      case "warning":
      case "error":
        return "alert";
      default:
        return "info";
    }
  }
</script>

{#if toastStore.items.length > 0}
  <div
    class="pointer-events-none fixed right-5 bottom-5 z-50 flex w-90 max-w-[calc(100vw-2rem)] flex-col gap-2.5"
    role="region"
    aria-live="polite"
    aria-label="Notifications"
  >
    {#each toastStore.items as item (item.id)}
      <div
        class="pointer-events-auto flex items-start gap-3 rounded-xl border p-3.5 shadow-xl backdrop-blur-sm"
        style={`background-color: var(--bg-mantle); border-color: var(--surface-1); ${variantStyle(item.variant)}`}
        role="status"
      >
        <div class="mt-0.5 shrink-0" style={variantColor(item.variant)}>
          <Icon name={variantIcon(item.variant)} size={16} />
        </div>

        <div class="min-w-0 flex-1">
          <p class="text-sm font-medium leading-snug" style="color: var(--text-primary);">
            {item.message}
          </p>
          {#if item.detail}
            <p class="mt-1 text-xs leading-relaxed" style="color: var(--text-muted);">
              {item.detail}
            </p>
          {/if}
          {#if item.action}
            <button
              type="button"
              onclick={() => {
                item.action?.onClick();
                toastStore.dismiss(item.id);
              }}
              class="mt-2 cursor-pointer text-xs font-semibold underline underline-offset-2"
              style="color: var(--accent);"
            >
              {item.action.label}
            </button>
          {/if}
        </div>

        <button
          type="button"
          onclick={() => toastStore.dismiss(item.id)}
          aria-label={t("common.close")}
          class="btn-ghost shrink-0 p-1"
        >
          <Icon name="x" size={14} />
        </button>
      </div>
    {/each}
  </div>
{/if}
