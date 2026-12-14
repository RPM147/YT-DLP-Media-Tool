<script lang="ts">
  import { t } from "../i18n/index.svelte";
  import { uiStore } from "../stores";
  import Icon from "./Icon.svelte";

  let locked = $derived(uiStore.cookieLocked);

  async function handleRetry() {
    const callback = locked?.onRetry;
    uiStore.closeCookieLocked();
    if (callback) {
      await callback();
    }
  }

  async function handleRetryWithoutCookies() {
    const callback = locked?.onRetry;
    const saving = uiStore.setCookieSource({ kind: "none" });
    uiStore.closeCookieLocked();
    await saving;
    if (callback) {
      await callback({ withoutCookies: true });
    }
  }

  function handleChangeCookieSource() {
    uiStore.closeCookieLocked();
    uiStore.openCookieModal();
  }
</script>

{#if locked}
  {@const browserLabel = locked.browser.charAt(0).toUpperCase() + locked.browser.slice(1)}
  <div
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/65 p-4 backdrop-blur-xs"
    role="dialog"
    aria-modal="true"
    aria-labelledby="cookie-locked-title"
  >
    <div
      class="w-full max-w-lg overflow-hidden rounded-2xl border"
      style="background-color: var(--bg-mantle); border-color: rgba(var(--yellow-rgb), 0.45); box-shadow: var(--shadow-modal);"
    >
      <div class="flex items-start gap-3 border-b px-5 py-4" style="border-color: var(--surface-0);">
        <div
          class="mt-0.5 flex h-10 w-10 shrink-0 items-center justify-center rounded-xl"
          style="background-color: rgba(var(--yellow-rgb), 0.18); color: var(--yellow);"
        >
          <Icon name="alert" size={20} />
        </div>
        <div class="min-w-0 flex-1">
          <h2 id="cookie-locked-title" class="text-base font-bold" style="color: var(--text-primary);">
            {t("cookieLocked.title")}
          </h2>
          <p class="mt-1 text-xs leading-relaxed" style="color: var(--text-secondary);">
            {t("cookieLocked.subtitle", { browser: browserLabel })}
          </p>
        </div>
        <button
          type="button"
          onclick={() => uiStore.closeCookieLocked()}
          aria-label={t("common.close")}
          class="btn-ghost p-1.5"
        >
          <Icon name="x" size={16} />
        </button>
      </div>

      <div class="space-y-3 p-5">
        <div class="panel-inset p-3.5 text-xs">
          <div class="font-semibold" style="color: var(--text-primary);">
            {t("cookieLocked.stepsTitle")}
          </div>
          <ol class="mt-2 list-decimal space-y-1.5 pl-4 leading-relaxed" style="color: var(--text-secondary);">
            <li>{t("cookieLocked.step1", { browser: browserLabel })}</li>
            <li>{t("cookieLocked.step2")}</li>
            <li>{t("cookieLocked.step3")}</li>
          </ol>
        </div>

        {#if locked.detail}
          <div class="rounded-lg border px-3 py-2 font-mono text-[11px] break-all" style="background-color: var(--bg-crust); border-color: var(--surface-0); color: var(--text-muted);">
            <span class="font-semibold" style="color: var(--text-secondary);">
              {t("cookieLocked.technicalDetail")}:
            </span>
            {locked.detail}
          </div>
        {/if}
      </div>

      <div class="flex flex-wrap items-center justify-between gap-2 border-t px-5 py-3.5" style="border-color: var(--surface-0);">
        <div class="flex flex-wrap items-center gap-2">
          <button
            type="button"
            onclick={handleChangeCookieSource}
            class="btn-secondary px-3 py-2 text-xs"
          >
            {t("cookieLocked.changeCookies")}
          </button>
          {#if locked.onRetry}
            <button
              type="button"
              onclick={() => void handleRetryWithoutCookies()}
              class="btn-ghost px-3 py-2 text-xs"
            >
              {t("cookieLocked.continueWithout")}
            </button>
          {/if}
        </div>

        <div class="flex items-center gap-2">
          <button
            type="button"
            onclick={() => uiStore.closeCookieLocked()}
            class="btn-secondary px-3.5 py-2 text-xs"
          >
            {t("common.close")}
          </button>
          {#if locked.onRetry}
            <button
              type="button"
              onclick={() => void handleRetry()}
              class="btn-primary flex items-center gap-1.5 px-4 py-2 text-xs"
            >
              <Icon name="refresh" size={14} />
              <span>{t("cookieLocked.retryNow")}</span>
            </button>
          {/if}
        </div>
      </div>
    </div>
  </div>
{/if}
