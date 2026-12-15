<script lang="ts">
  import { t } from "../i18n/index.svelte";
  import { queueStore } from "../stores";

  let countdown = $derived(queueStore.postQueueCountdown);

  function show(dialog: HTMLDialogElement) {
    if (dialog.showModal) dialog.showModal();
    else dialog.open = true;
    return { destroy: () => dialog.close?.() };
  }
</script>

{#if countdown.active}
  <dialog use:show role="alertdialog" aria-modal="true" aria-labelledby="post-queue-title"
    aria-describedby="post-queue-note" class="panel-card m-auto w-[min(90vw,24rem)] space-y-4 p-6 text-center backdrop:bg-black/60"
    style="color: var(--text-primary); box-shadow: var(--shadow-modal);"
    oncancel={(event) => {
      event.preventDefault();
      void queueStore.cancelPostQueueAction();
    }}>
    <h2 id="post-queue-title" class="text-lg font-bold">{t(`queue.action.${countdown.action}`)}</h2>
    <div class="tabular-nums text-4xl font-bold" style="color: var(--accent)" aria-live="polite" aria-atomic="true">
      {t("queue.seconds", { seconds: countdown.remaining_seconds })}
    </div>
    <progress class="h-2 w-full accent-[var(--accent)]" aria-label={t("queue.countdown")}
      value={countdown.remaining_seconds} max={Math.max(1, countdown.total_seconds)}></progress>
    <p id="post-queue-note" class="text-sm" style="color: var(--text-secondary)">{t("queue.cancelNote")}</p>
    {#if queueStore.postQueueCancelError}
      <p role="alert" class="break-words text-sm" style="color: var(--red)">{queueStore.postQueueCancelError}</p>
    {/if}
    <button type="button" class="btn-primary w-full px-4 py-3 text-sm" onclick={() => void queueStore.cancelPostQueueAction()}>
      {t("queue.cancelAction")}
    </button>
  </dialog>
{/if}
