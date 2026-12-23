<script lang="ts">
  import type { CookieSource } from "../api";
  import { t } from "../i18n/index.svelte";
  import { toolsStore, uiStore } from "../stores";
  import { errorAction, explainError } from "../utils/errorHints";

  interface Props {
    message: string;
    class?: string;
    /** Queue items keep the cookies they were added with, so a plain retry ignores a new choice. */
    itemCookies?: CookieSource;
    onRetryWithCookies?: () => Promise<void>;
  }

  let { message, class: className = "", itemCookies, onRetryWithCookies }: Props = $props();

  let kind = $derived(explainError(message));
  let action = $derived(kind && errorAction(kind));
  let retrying = $state(false);
  let updating = $derived(toolsStore.isInstalling("yt-dlp"));

  function cookieKey(source: CookieSource): string {
    if (source.kind === "browser") return `browser:${source.browser}:${source.profile ?? ""}`;
    return source.kind === "file" ? `file:${source.path}` : "none";
  }

  async function retryWithCookies() {
    if (retrying) return;
    retrying = true;
    try {
      await onRetryWithCookies?.();
    } finally {
      retrying = false;
    }
  }

  let canRetryWithCookies = $derived(
    action === "cookies" && onRetryWithCookies !== undefined && itemCookies !== undefined &&
      uiStore.hasActiveCookies && cookieKey(uiStore.cookieSource) !== cookieKey(itemCookies)
  );
</script>

<div
  class="space-y-1.5 rounded-xl border px-3.5 py-2.5 text-xs {className}"
  style="background-color: rgba(var(--red-rgb), 0.1); border-color: rgba(var(--red-rgb), 0.3); color: var(--red);"
>
  {#if kind}
    <p class="font-semibold">{t(`errorHint.${kind}`)}</p>
    {#if action === "update"}
      <p style="color: var(--text-secondary);">
        {toolsStore.ytdlpIsLatest ? t("errorHint.alreadyLatest") : t("errorHint.updateFirst")}
      </p>
    {/if}
    {#if action === "cookies" || (action === "update" && !toolsStore.ytdlpIsLatest)}
      <div class="flex flex-wrap gap-2">
        {#if canRetryWithCookies}
          <button type="button" class="btn-primary px-2.5 py-1 text-xs" disabled={retrying} onclick={retryWithCookies}>
            {t("errorHint.retryWithCookies", { label: uiStore.cookieLabel })}
          </button>
        {/if}
        {#if action === "cookies"}
          <button type="button" class="btn-secondary px-2.5 py-1 text-xs" onclick={() => uiStore.openCookieModal()}>
            {t("errorHint.chooseCookies")}
          </button>
        {:else}
          <button
            type="button"
            class="btn-secondary px-2.5 py-1 text-xs"
            disabled={toolsStore.isAnyInstalling}
            onclick={() => void toolsStore.updateYtdlp()}
          >
            {updating
              ? t("tools.installing", { tool: "yt-dlp" })
              : toolsStore.ytdlpUsesOwnCopy ? t("tools.manageTools") : t("errorHint.updateYtdlp")}
          </button>
        {/if}
      </div>
    {/if}
    <details style="color: var(--text-muted);">
      <summary class="cursor-pointer">{t("cookieLocked.technicalDetail")}</summary>
      <p class="mt-1 select-text break-words font-mono text-[11px]">{message}</p>
    </details>
  {:else}
    <p class="select-text break-words">{message}</p>
  {/if}
</div>
